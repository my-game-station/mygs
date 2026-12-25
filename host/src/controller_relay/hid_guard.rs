//! The owner of one `myinputv-guard` child: the only writer to a physical DualSense. Reports
//! go to it over a pipe, state before audio, through bounded queues that never block the
//! sender. The child neutralizes the pad when the pipe closes, however this process ends.
use anyhow::{Context, Result, ensure};
use std::{
    path::Path,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    sync::mpsc,
    task::JoinHandle,
};
/// Thread-safe, nonblocking sender for an audio worker. False means a full queue.
#[derive(Clone)]
pub struct HidAudioSender {
    state: mpsc::Sender<Vec<u8>>,
    audio: mpsc::Sender<Vec<u8>>,
    closed: Arc<AtomicBool>,
}
impl HidAudioSender {
    pub fn try_send(&self, report: &[u8]) -> Result<bool> {
        myinput::dualsense_bt::validate_audio_report(report)?;
        self.queue(&self.audio, report)
    }
    /// Queue the speaker-on USB state without consuming audio capacity.
    pub fn try_send_state(&self, report: &[u8]) -> Result<bool> {
        myinput::rawhid::validate_raw_output(report)?;
        self.queue(&self.state, report)
    }
    fn queue(&self, sender: &mpsc::Sender<Vec<u8>>, report: &[u8]) -> Result<bool> {
        ensure!(
            !self.closed.load(Ordering::Acquire),
            "controller guard closed"
        );
        match sender.try_send(report.to_vec()) {
            Ok(()) => Ok(true),
            Err(mpsc::error::TrySendError::Full(_)) => Ok(false),
            Err(mpsc::error::TrySendError::Closed(_)) => {
                anyhow::bail!("controller guard queue closed")
            }
        }
    }
}
struct ReportQueues {
    state: mpsc::Receiver<Vec<u8>>,
    audio: mpsc::Receiver<Vec<u8>>,
}
const STATE_QUEUE_CAPACITY: usize = 32;
const AUDIO_QUEUE_CAPACITY: usize = 2;
fn report_queues() -> (HidAudioSender, ReportQueues) {
    let (state, state_rx) = mpsc::channel(STATE_QUEUE_CAPACITY);
    let (audio, audio_rx) = mpsc::channel(AUDIO_QUEUE_CAPACITY);
    (
        HidAudioSender {
            state,
            audio,
            closed: Arc::new(AtomicBool::new(false)),
        },
        ReportQueues {
            state: state_rx,
            audio: audio_rx,
        },
    )
}
impl ReportQueues {
    async fn next(&mut self) -> Option<Vec<u8>> {
        tokio::select! {
            biased;
            report = self.state.recv() => report,
            report = self.audio.recv() => report,
        }
    }
}
async fn write_reports(
    mut input: impl tokio::io::AsyncWrite + Unpin,
    mut messages: ReportQueues,
) -> Result<()> {
    while let Some(report) = messages.next().await {
        tokio::time::timeout(Duration::from_millis(100), async {
            input
                .write_all(&(report.len() as u16).to_be_bytes())
                .await?;
            input.write_all(&report).await
        })
        .await
        .context("controller guard pipe stalled")??;
    }
    Ok(())
}
/// This child intentionally has kill_on_drop disabled: EOF must reach it so it can
/// neutralize physical output even if its producer is killed abruptly.
pub struct HidGuard {
    sender: HidAudioSender,
    writer: JoinHandle<Result<()>>,
    child: Child,
}
impl HidGuard {
    pub async fn start(path: &Path, identity: &str) -> Result<Self> {
        let binary = mygs_library::programs::beside_self(mygs_library::programs::HID_GUARD)?;
        let mut child = Command::new(binary)
            .arg(path)
            .arg(identity)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(false)
            .process_group(0)
            .spawn()
            .context("start controller guard (build all MyGS binaries)")?;
        let input = child.stdin.take().context("guard input pipe missing")?;
        let stdout = child
            .stdout
            .take()
            .context("guard readiness pipe missing")?;
        let mut output = tokio::io::BufReader::new(stdout).take(33);
        let mut reply = String::new();
        let ready =
            tokio::time::timeout(Duration::from_secs(5), output.read_line(&mut reply)).await;
        if !matches!(ready, Ok(Ok(_))) || reply != "READY\n" {
            drop(input);
            if tokio::time::timeout(Duration::from_secs(1), child.wait())
                .await
                .is_err()
            {
                let _ = child.kill().await;
            }
            anyhow::bail!(
                "controller guard did not become ready; check identity, permissions, and exclusive ownership"
            );
        }
        let (sender, messages) = report_queues();
        let writer = tokio::spawn(write_reports(input, messages));
        Ok(Self {
            sender,
            writer,
            child,
        })
    }
    pub async fn stop(&mut self) -> Result<()> {
        self.sender.closed.store(true, Ordering::Release);
        self.writer.abort();
        let _ = (&mut self.writer).await;
        let status = tokio::time::timeout(Duration::from_secs(2), self.child.wait())
            .await
            .context("controller guard is still attempting neutral cleanup")??;
        ensure!(
            status.success(),
            "controller guard exited without confirmed cleanup"
        );
        Ok(())
    }
    /// Poll process and writer health even when a game sends no feedback.
    pub fn check_health(&mut self) -> Result<()> {
        ensure!(
            !self.sender.closed.load(Ordering::Acquire),
            "controller guard closed"
        );
        ensure!(
            !self.writer.is_finished(),
            "controller guard writer stopped"
        );
        if let Some(status) = self.child.try_wait()? {
            anyhow::bail!("controller guard exited ({status}); see guard error above");
        }
        Ok(())
    }
    pub fn audio_sender(&self) -> HidAudioSender {
        self.sender.clone()
    }
    pub fn send(&mut self, report: &[u8]) -> Result<()> {
        self.check_health()?;
        // Full state queues retain existing renewal/drop semantics.
        self.sender.try_send_state(report).map(|_| ())
    }
}
impl Drop for HidGuard {
    fn drop(&mut self) {
        self.sender.closed.store(true, Ordering::Release);
        self.writer.abort(); /* Child receives EOF, neutralizes, exits; Tokio reaps it. */
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn audio() -> Vec<u8> {
        myinput::dualsense_bt::audio_report(0, 0, &[1; 64], None).unwrap()
    }
    #[tokio::test]
    async fn audio_queue_is_bounded_and_state_has_independent_capacity_and_priority() {
        let (sender, mut queues) = report_queues();
        let audio = audio();
        for _ in 0..AUDIO_QUEUE_CAPACITY {
            assert!(sender.try_send(&audio).unwrap());
        }
        assert!(!sender.try_send(&audio).unwrap());
        let state = myinput::rawhid::neutral_output_report();
        assert!(sender.try_send_state(&state).unwrap());
        assert_eq!(queues.next().await, Some(state.clone()));
        for _ in 0..AUDIO_QUEUE_CAPACITY {
            assert_eq!(queues.next().await, Some(audio.clone()));
        }
        for _ in 0..STATE_QUEUE_CAPACITY {
            assert!(sender.try_send_state(&state).unwrap());
        }
        assert!(!sender.try_send_state(&state).unwrap());
        assert!(sender.try_send(&audio).unwrap());
    }
    #[test]
    fn audio_sender_validates_before_queueing_and_reports_a_closed_receiver() {
        let (sender, mut queues) = report_queues();
        let mut invalid = audio();
        invalid[10] ^= 1;
        assert!(sender.try_send(&invalid).is_err());
        assert!(
            sender
                .try_send(&myinput::rawhid::neutral_output_report())
                .is_err()
        );
        assert!(sender.try_send_state(&audio()).is_err());
        assert!(queues.audio.try_recv().is_err());
        assert!(queues.state.try_recv().is_err());
        let cloned = sender.clone();
        drop(queues);
        assert!(cloned.try_send(&audio()).is_err());
        assert!(
            cloned
                .try_send_state(&myinput::rawhid::neutral_output_report())
                .is_err()
        );
    }
    // A real child pipe, with no controller, exercises writer/child shutdown.
    async fn fixture() -> Result<HidGuard> {
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let input = child.stdin.take().unwrap();
        let (sender, messages) = report_queues();
        let writer = tokio::spawn(write_reports(input, messages));
        Ok(HidGuard {
            sender,
            writer,
            child,
        })
    }
    #[tokio::test]
    async fn stop_closes_cloned_producers_without_waiting_for_them() -> Result<()> {
        let mut guard = fixture().await?;
        let producer = guard.audio_sender();
        assert!(producer.try_send(&audio())?);
        guard.stop().await?;
        assert!(producer.try_send(&audio()).is_err());
        assert!(
            producer
                .try_send_state(&myinput::rawhid::neutral_output_report())
                .is_err()
        );
        assert!(guard.check_health().is_err());
        Ok(())
    }
    #[tokio::test]
    async fn drop_closes_old_producers_immediately() -> Result<()> {
        let guard = fixture().await?;
        let producer = guard.audio_sender();
        let writer_done = guard.writer.abort_handle();
        drop(guard);
        assert!(producer.try_send(&audio()).is_err());
        assert!(
            producer
                .try_send_state(&myinput::rawhid::neutral_output_report())
                .is_err()
        );
        tokio::time::timeout(Duration::from_secs(1), async {
            while !writer_done.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        Ok(())
    }
    #[tokio::test]
    async fn health_detects_child_exit_without_any_feedback_report() -> Result<()> {
        let mut guard = fixture().await?;
        assert!(guard.check_health().is_ok());
        guard.child.kill().await?;
        assert!(guard.check_health().is_err());
        Ok(())
    }
    #[tokio::test]
    async fn health_detects_writer_pipe_failure_without_any_later_report() -> Result<()> {
        let mut guard = fixture().await?;
        guard.writer.abort();
        let _ = (&mut guard.writer).await;
        let (writer, reader) = tokio::io::duplex(1);
        drop(reader);
        let (sender, messages) = report_queues();
        guard.sender = sender;
        guard.writer = tokio::spawn(write_reports(writer, messages));
        let producer = guard.audio_sender();
        assert!(producer.try_send(&audio())?);
        tokio::time::timeout(Duration::from_secs(1), async {
            while !guard.writer.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(guard.check_health().is_err());
        assert!(producer.try_send(&audio()).is_err());
        Ok(())
    }
}
