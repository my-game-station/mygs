//! Opt-in metadata-only marker trace. No file I/O on streaming callbacks.
use anyhow::{Context, Result, bail};
use gst::prelude::*;
use std::{
    io::Write,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, SyncSender, TrySendError},
    },
    time::Duration,
};
const MAX_ROWS: usize = 20_000;
const MAX_BYTES: usize = 8 * 1024 * 1024;
pub struct MarkerTrace {
    send: SyncSender<serde_json::Value>,
    state: Arc<State>,
    writer: Mutex<Option<std::thread::JoinHandle<()>>>,
    video: AtomicU64,
    audio: AtomicU64,
}
struct State {
    stop: AtomicBool,
    error: Mutex<Option<String>>,
}
impl State {
    fn fail(&self, error: impl ToString) {
        let mut e = self.error.lock().unwrap();
        if e.is_none() {
            *e = Some(error.to_string());
        }
    }
}
impl MarkerTrace {
    pub fn optional() -> Result<Option<Arc<Self>>> {
        let Some(path) = std::env::var_os("MYGS_CAPTURE_MARKER_TRACE") else {
            return Ok(None);
        };
        Ok(Some(Self::create(path)?))
    }
    fn create(path: impl AsRef<std::path::Path>) -> Result<Arc<Self>> {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .context("create unique owner-only marker trace")?;
        let (send, recv) = mpsc::sync_channel::<serde_json::Value>(512);
        let state = Arc::new(State {
            stop: AtomicBool::new(false),
            error: Mutex::new(None),
        });
        let status = state.clone();
        let writer = std::thread::spawn(move || {
            let mut rows = 0usize;
            let mut bytes = 0usize;
            loop {
                match recv.recv_timeout(Duration::from_millis(10)) {
                    Ok(value) => {
                        let mut line = value.to_string();
                        line.push('\n');
                        rows += 1;
                        bytes += line.len();
                        if rows > MAX_ROWS || bytes > MAX_BYTES {
                            status.fail("marker trace exceeded bounded row/byte budget");
                            continue;
                        }
                        if let Err(error) = file.write_all(line.as_bytes()) {
                            status.fail(format!("marker trace write failed: {error}"));
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if status.stop.load(Ordering::Acquire) {
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            let error = status.error.lock().unwrap().clone();
            let footer = serde_json::json!({"event":"trace_finished","valid":error.is_none(),"error":error,"rows":rows});
            let _ = writeln!(file, "{footer}");
            let _ = file.flush();
        });
        let trace = Arc::new(Self {
            send,
            state,
            writer: Mutex::new(Some(writer)),
            video: AtomicU64::new(0),
            audio: AtomicU64::new(0),
        });
        trace.push(serde_json::json!({"event":"trace_started","clock":"GstSystemClock/CLOCK_MONOTONIC","metadata_only":true}));
        Ok(trace)
    }
    fn push(&self, value: serde_json::Value) {
        if self.state.stop.load(Ordering::Acquire) {
            return;
        }
        match self.send.try_send(value) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => self
                .state
                .fail("marker trace queue overflow; diagnostic invalid"),
            Err(TrySendError::Disconnected(_)) => self
                .state
                .fail("marker trace writer ended; diagnostic invalid"),
        }
    }
    pub fn check(&self) -> Result<()> {
        if let Some(error) = self.state.error.lock().unwrap().as_ref() {
            bail!("{error}");
        }
        Ok(())
    }
    pub fn finish(&self) {
        self.state.stop.store(true, Ordering::Release);
        if let Some(writer) = self.writer.lock().unwrap().take() {
            let _ = writer.join();
        }
    }
    pub fn video(&self, pts: u64, mean: f64, base: Option<u64>) {
        self.push(serde_json::json!({"event":"raw_video","index":self.video.fetch_add(1,Ordering::Relaxed),"pts_ns":pts,"pipeline_base_ns":base,"monotonic_ns":gst::SystemClock::obtain().time().nseconds(),"mean_luma":mean}));
    }
    pub fn audio(&self, pts: u64, bytes: &[u8], base: Option<u64>) {
        let samples = bytes.as_chunks::<2>().0;
        let power = samples
            .iter()
            .map(|b| {
                let n = i16::from_le_bytes(*b) as i64;
                (n * n) as u64
            })
            .sum::<u64>();
        let rms = (power as f64 / samples.len().max(1) as f64).sqrt();
        self.push(serde_json::json!({"event":"raw_audio","index":self.audio.fetch_add(1,Ordering::Relaxed),"pts_ns":pts,"pipeline_base_ns":base,"monotonic_ns":gst::SystemClock::obtain().time().nseconds(),"rms":rms,"pcm_bytes":bytes.len()}));
    }
}
impl Drop for MarkerTrace {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trace_is_unique_private_metadata_and_has_valid_footer() {
        gst::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("trace.jsonl");
        let trace = MarkerTrace::create(&path).unwrap();
        trace.video(30_000_000, 235.0, Some(1));
        trace.audio(35_000_000, &[1; 960], Some(1));
        trace.finish();
        trace.check().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let rows = text
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert!(
            rows.iter()
                .any(|row| row["event"] == "raw_video" && row["mean_luma"] == 235.0)
        );
        assert!(
            rows.iter()
                .any(|row| row["event"] == "raw_audio" && row["pcm_bytes"] == 960)
        );
        assert_eq!(rows.last().unwrap()["valid"], true);
        assert!(!text.contains("payload"));
        assert!(MarkerTrace::create(&path).is_err());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o077,
            0
        );
    }
    #[test]
    fn full_trace_queue_explicitly_invalidates_diagnostic() {
        gst::init().unwrap();
        let (send, _stalled) = mpsc::sync_channel(1);
        let trace = MarkerTrace {
            send,
            state: Arc::new(State {
                stop: AtomicBool::new(false),
                error: Mutex::new(None),
            }),
            writer: Mutex::new(None),
            video: AtomicU64::new(0),
            audio: AtomicU64::new(0),
        };
        trace.video(1, 0.0, None);
        trace.video(2, 0.0, None);
        assert!(trace.check().unwrap_err().to_string().contains("overflow"));
    }
}
