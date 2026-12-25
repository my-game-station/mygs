use super::lock;
use std::sync::Mutex;
use tokio::sync::watch;

/// Shared admission for scheduled work. A waiter represents one due run.
pub(crate) struct Quiet {
    state: Mutex<(bool, bool)>,
    paused: watch::Sender<bool>,
}

impl Quiet {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            state: Mutex::new((enabled, false)),
            paused: watch::channel(false).0,
        }
    }

    pub(crate) fn enabled(&self, enabled: bool) {
        self.update(|state| state.0 = enabled);
    }

    pub(crate) fn streaming(&self, live: bool) {
        self.update(|state| state.1 = live);
    }

    fn update(&self, change: impl FnOnce(&mut (bool, bool))) {
        let mut state = lock(&self.state);
        change(&mut state);
        let paused = state.0 && state.1;
        if self.paused.send_if_modified(|current| {
            let changed = *current != paused;
            *current = paused;
            changed
        }) {
            mygs_library::log::line(
                "host",
                if paused {
                    "Quiet mode started: automatic library sync, store polling, artwork and metadata, compatibility tool and emulator maintenance paused"
                } else {
                    "Quiet mode ended: scheduled work resumed"
                },
            );
        }
    }

    pub(crate) fn paused(&self) -> bool {
        *self.paused.borrow()
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<bool> {
        self.paused.subscribe()
    }

    pub(crate) async fn wait(&self) {
        let _ = self.subscribe().wait_for(|paused| !paused).await;
    }
}

#[cfg(test)]
mod tests {
    use super::super::store_sync::{EVERY, due};
    use super::*;
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    #[tokio::test]
    async fn automatic_sync_due_during_a_stream_runs_once_when_allowed() {
        for enabled in [true, false] {
            let gate = Arc::new(Quiet::new(enabled));
            gate.streaming(true);
            let task = tokio::spawn({
                let gate = gate.clone();
                async move {
                    let last = Instant::now();
                    let now = last + 3 * EVERY;
                    let mut runs = 0;
                    let mut last_started = Some(last);
                    for now in [now, now + Duration::from_secs(15)] {
                        gate.wait().await;
                        if due(true, true, last_started, Some(last), now) {
                            runs += 1;
                            last_started = Some(now);
                        }
                    }
                    runs
                }
            });
            tokio::task::yield_now().await;
            assert_eq!(task.is_finished(), !enabled);
            gate.streaming(false);
            assert_eq!(task.await.unwrap(), 1);
        }
    }
}
