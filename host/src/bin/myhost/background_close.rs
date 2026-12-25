//! A session close off the daemon's main loop. The loop keeps accepting management requests
//! while the game tears down: a close awaited inline (a disconnect grace that ran out, a
//! failed tick) left the coordinator's 5 s status check unanswered, and the coordinator then
//! stopped the worker in the middle of the close (Rise of the Tomb Raider, 28 Nov 2026).
use super::{Host, close_owned_session};
use std::{future::Future, sync::Arc};
use tokio::{sync::Mutex, task::JoinHandle};

#[derive(Default)]
pub(super) struct BackgroundClose(Option<JoinHandle<()>>);

impl BackgroundClose {
    /// A close is still running: the ticks leave the session to it.
    pub(super) fn busy(&self) -> bool {
        self.0.as_ref().is_some_and(|task| !task.is_finished())
    }

    /// Close the owned session in its own task, unless a close is already running. A session
    /// another close or a new launch replaced meanwhile is left alone.
    pub(super) fn close(
        &mut self,
        host: &Arc<Mutex<Host>>,
        mut h: tokio::sync::MutexGuard<'_, Host>,
        end: impl Into<mygs_host::game_exit::EndReason>,
    ) {
        let end = end.into();
        let instance = h.running.as_ref().map(|r| r.instance_id.clone());
        // Said under this hold, with the failure the caller recorded: a status request queued
        // on the lock never sees the session error without its end (the close says it again).
        if let Some(running) = &h.running {
            h.management.session_end = Some(mygs_host::SessionEnd {
                session_id: running.session_id.clone(),
                reason: end.reason,
                message: end.message.clone(),
            });
        }
        drop(h);
        let host = host.clone();
        self.start(async move {
            let mut h = host.lock().await;
            if h.running.as_ref().map(|r| &r.instance_id) != instance.as_ref() {
                return;
            }
            if let Err(e) = close_owned_session(&mut h, end).await {
                mygs_library::log::line("host", &format!("session cleanup: {e}"));
            }
        });
    }

    fn start(&mut self, close: impl Future<Output = ()> + Send + 'static) -> bool {
        if self.busy() {
            return false;
        }
        self.0 = Some(tokio::spawn(close));
        true
    }

    /// Wait for a running close before the daemon exits.
    pub(super) async fn finish(&mut self) {
        if let Some(task) = self.0.take() {
            let _ = task.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A status request waiting on the lock is answered as soon as `close` releases it, before
    /// the close task runs: the end must already be said, or the reply shows the failure with
    /// no reason and the receiver words it as a lost connection, not the real end.
    #[test]
    fn the_end_is_said_before_the_lock_is_released() {
        let source = include_str!("background_close.rs");
        let close = &source[source.find("pub(super) fn close(").unwrap()..];
        let close = &close[..close.find("fn start(").unwrap()];
        let said = close.find("h.management.session_end = Some(").unwrap();
        let released = close.find("drop(h);").unwrap();
        assert!(
            said < released,
            "the end is said after the lock is released"
        );
    }

    /// Leaving the group while a member's game runs: the registry tick closed it inline, so
    /// the coordinator's status check went unanswered and a failed close skipped shutdown.
    #[test]
    fn the_registry_tick_closes_an_unpaired_session_off_the_loop() {
        let source = include_str!("../myhost.rs");
        let tick = &source[source.find("_=registry_tick.tick()=>{").unwrap()..];
        let tick = &tick[..tick
            .find("_=pace.feedback.tick(), if pace.feeds()=>{")
            .unwrap()];
        assert!(!tick.contains(".await?"), "the tick awaits a close inline");
        assert!(tick.contains("closing.close(&host, h, CloseReason::DeviceRevoked)"));
    }

    #[tokio::test]
    async fn a_slow_close_runs_beside_the_loop_and_only_once() {
        let mut closing = BackgroundClose::default();
        let (release, wait) = tokio::sync::oneshot::channel::<()>();
        assert!(closing.start(async move {
            let _ = wait.await;
        }));
        // The caller is not held, and a second close while the first runs is not started.
        assert!(closing.busy());
        assert!(!closing.start(async {}));
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), closing.finish())
            .await
            .unwrap();
        assert!(!closing.busy());
        assert!(closing.start(async {}));
    }
}
