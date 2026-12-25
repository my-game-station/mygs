//! Reliable opaque native HID feedback. One stream belongs to exactly one epoch.
use anyhow::{Context, Result, ensure};
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    sync::{mpsc, watch},
    task::JoinHandle,
};

pub const NATIVE_HID_QUEUE: usize = 32;
pub const NATIVE_HID_FRAME_TIMEOUT: Duration = Duration::from_secs(2);
const HEADER_PREFIX: &[u8; 8] = b"AGHF\0\x01\0\0";
const MAX_REPORT: usize = 64;
fn validate_report(report: &[u8]) -> Result<()> {
    ensure!(
        (2..=MAX_REPORT).contains(&report.len()),
        "invalid native HID report length"
    );
    // DualSense and Edge output report 0x02, DualShock 4 output report 0x05.
    ensure!(
        matches!(report[0], 2 | 5),
        "native HID feedback must be an output report 02 or 05"
    );
    Ok(())
}
/// A full queue drops the report and keeps the stream: the host re-sends its
/// whole remembered output state every 50 ms, so the next renewal corrects it.
/// The caller must close the controller lease on any error. Dropping/closing
/// the sender stops its worker.
pub struct NativeHidSender {
    reports: mpsc::Sender<Vec<u8>>,
    stop: watch::Sender<bool>,
}
impl NativeHidSender {
    /// `Ok(false)` means the queue was full and this report was dropped.
    pub fn try_send(&self, report: &[u8]) -> Result<bool> {
        validate_report(report)?;
        ensure!(!*self.stop.borrow(), "native HID stream is closed");
        match self.reports.try_send(report.to_vec()) {
            Ok(()) => Ok(true),
            Err(mpsc::error::TrySendError::Full(_)) => Ok(false),
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.close();
                anyhow::bail!("native HID feedback stream closed; lease must stop")
            }
        }
    }
    pub fn close(&self) {
        let _ = self.stop.send(true);
    }
}
/// Open a high-priority reliable stream on an already authenticated connection.
/// Application authorization and selecting the active native-controller owner
/// remain the caller's responsibility. Idle periods impose no lease deadline.
pub async fn open_native_hid(
    connection: &quinn::Connection,
    epoch: u64,
    mut cancel: watch::Receiver<bool>,
) -> Result<(NativeHidSender, JoinHandle<Result<()>>)> {
    ensure!(!*cancel.borrow(), "native HID stream already cancelled");
    let mut stream = tokio::time::timeout(NATIVE_HID_FRAME_TIMEOUT, connection.open_uni())
        .await
        .context("native HID stream open timed out")??;
    stream.set_priority(100)?;
    let mut header = HEADER_PREFIX.to_vec();
    header.extend_from_slice(&epoch.to_be_bytes());
    tokio::time::timeout(NATIVE_HID_FRAME_TIMEOUT, stream.write_all(&header))
        .await
        .context("native HID header write timed out")??;
    let (reports, mut receive) = mpsc::channel::<Vec<u8>>(NATIVE_HID_QUEUE);
    let (stop, mut stopping) = watch::channel(false);
    let task = tokio::spawn(async move {
        let stopped = stream.stopped();
        let sending = async {
            let mut sequence = 0u64;
            while let Some(report) = receive.recv().await {
                let mut frame = [0u8; 9 + MAX_REPORT];
                frame[..8].copy_from_slice(&sequence.to_be_bytes());
                frame[8] = report.len() as u8;
                frame[9..9 + report.len()].copy_from_slice(&report);
                tokio::time::timeout(
                    NATIVE_HID_FRAME_TIMEOUT,
                    stream.write_all(&frame[..9 + report.len()]),
                )
                .await
                .context("native HID report write stalled")??;
                sequence = sequence
                    .checked_add(1)
                    .context("native HID sequence exhausted")?;
            }
            Ok(())
        };
        let result = tokio::select! {
            biased;
            _=wait_stop(&mut stopping)=>Ok(()),
            _=wait_stop(&mut cancel)=>Ok(()),
            _=stopped=>Err(anyhow::anyhow!("native HID receiver ended; lease must stop")),
            result=sending=>result,
        };
        // EOF/reset is a lease termination, never an invitation to replay an old
        // latest report. No reliable traffic shares a media datagram queue.
        let _ = stream.reset(0u32.into());
        result
    });
    Ok((NativeHidSender { reports, stop }, task))
}
async fn wait_stop(signal: &mut watch::Receiver<bool>) {
    loop {
        if *signal.borrow() || signal.changed().await.is_err() {
            return;
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub struct NativeHidReport {
    pub sequence: u64,
    pub report: Vec<u8>,
}
/// Bounded reader; construct with the epoch from the newest successful Stream
/// response. On EOF/error/cancellation discard this reader and stop the lease.
/// Do not cancel `next` part-way through a frame and then reuse the reader.
pub struct NativeHidReader<R> {
    stream: R,
    sequence: u64,
    terminal: bool,
}
async fn started_frame<R: AsyncRead + Unpin, const N: usize>(
    stream: &mut R,
) -> Result<Option<[u8; N]>> {
    let mut bytes = [0u8; N];
    // Waiting for the first byte is deliberately unlimited. Once it arrives,
    // an incomplete header/report cannot retain a task indefinitely.
    if stream.read(&mut bytes[..1]).await? == 0 {
        return Ok(None);
    }
    tokio::time::timeout(NATIVE_HID_FRAME_TIMEOUT, stream.read_exact(&mut bytes[1..]))
        .await
        .context("native HID partial frame timed out")??;
    Ok(Some(bytes))
}
impl<R: AsyncRead + Unpin> NativeHidReader<R> {
    pub async fn new(mut stream: R, expected_epoch: u64) -> Result<Self> {
        let header = started_frame::<_, 16>(&mut stream)
            .await?
            .context("native HID stream missing header")?;
        ensure!(
            &header[..8] == HEADER_PREFIX,
            "unknown native HID stream header"
        );
        ensure!(
            u64::from_be_bytes(header[8..].try_into()?) == expected_epoch,
            "stale native HID stream epoch"
        );
        Ok(Self {
            stream,
            sequence: 0,
            terminal: false,
        })
    }
    pub async fn next(&mut self) -> Result<Option<NativeHidReport>> {
        ensure!(!self.terminal, "native HID stream already ended");
        let result = self.read_report().await;
        if !matches!(result, Ok(Some(_))) {
            self.terminal = true;
        }
        result
    }
    async fn read_report(&mut self) -> Result<Option<NativeHidReport>> {
        // The completion deadline covers sequence, length AND payload, rather
        // than restarting after each byte a slow peer chooses to send.
        let mut first = [0u8; 1];
        if self.stream.read(&mut first).await? == 0 {
            return Ok(None);
        }
        tokio::time::timeout(NATIVE_HID_FRAME_TIMEOUT, async {
            let mut tail = [0u8; 8];
            self.stream.read_exact(&mut tail).await?;
            let mut sequence = [0u8; 8];
            sequence[0] = first[0];
            sequence[1..].copy_from_slice(&tail[..7]);
            let sequence = u64::from_be_bytes(sequence);
            ensure!(
                sequence == self.sequence,
                "native HID sequence gap or replay"
            );
            let size = tail[7] as usize;
            ensure!(
                (2..=MAX_REPORT).contains(&size),
                "invalid native HID frame size"
            );
            let mut report = vec![0; size];
            self.stream.read_exact(&mut report).await?;
            validate_report(&report)?;
            self.sequence = self
                .sequence
                .checked_add(1)
                .context("native HID sequence exhausted")?;
            Ok(Some(NativeHidReport { sequence, report }))
        })
        .await
        .context("native HID partial report timed out")?
    }
}
