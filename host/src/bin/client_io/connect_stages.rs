//! Reports the stream start as named stages on stderr, which the app reads.
use mss_transport::{ConnectStage, quinn};
use std::sync::atomic::{AtomicU8, Ordering};

/// The stage under way; `DONE` once the first frame showed, `NONE` before any began.
static STAGE: AtomicU8 = AtomicU8::new(NONE);
const NONE: u8 = u8::MAX;
const DONE: u8 = u8::MAX - 1;

pub fn begin(stage: ConnectStage) {
    STAGE.store(stage as u8, Ordering::Relaxed);
    eprintln!("MyGS connect stage: {}", stage.id());
}
/// The first frame showed: later failures are not start failures.
pub fn finished() {
    if STAGE.swap(DONE, Ordering::Relaxed) != DONE {
        eprintln!("MyGS connect stage: done");
    }
}
fn current() -> Option<ConnectStage> {
    ConnectStage::ALL
        .into_iter()
        .find(|s| *s as u8 == STAGE.load(Ordering::Relaxed))
}
/// A connect that timed out never heard the host; any other failure did.
pub fn connect_failure(error: &anyhow::Error) -> ConnectStage {
    let timed_out = error.chain().any(|e| {
        e.is::<tokio::time::error::Elapsed>()
            || matches!(
                e.downcast_ref::<quinn::ConnectionError>(),
                Some(quinn::ConnectionError::TimedOut)
            )
    });
    if timed_out {
        ConnectStage::ReachHost
    } else {
        ConnectStage::QuicHandshake
    }
}
/// The stage a failed start stopped at, printed for the app and the person.
pub fn report_failure() {
    if let Some(stage) = current() {
        eprintln!("MyGS connect failed: {}", stage.id());
        eprintln!("{}", stage.failure());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn a_timeout_is_reach_host_and_a_refusal_is_the_handshake() {
        let elapsed = tokio::time::timeout(std::time::Duration::ZERO, std::future::pending::<()>())
            .await
            .unwrap_err();
        let error = anyhow::Error::from(elapsed).context("host connection timed out");
        assert_eq!(connect_failure(&error), ConnectStage::ReachHost);
        let error = anyhow::Error::from(quinn::ConnectionError::TimedOut);
        assert_eq!(connect_failure(&error), ConnectStage::ReachHost);
        let error = anyhow::Error::from(quinn::ConnectionError::VersionMismatch);
        assert_eq!(connect_failure(&error), ConnectStage::QuicHandshake);
    }
    #[test]
    fn the_tracker_keeps_the_last_stage_until_done() {
        begin(ConnectStage::Launch);
        assert_eq!(current(), Some(ConnectStage::Launch));
        finished();
        assert_eq!(current(), None);
    }
}
