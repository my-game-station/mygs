//! Tells an extension's adapter when a game of its own starts and ends (`session.started`,
//! `session.ended`), from the admission transitions, and keeps the adapter alive meanwhile.
use super::{Shared, lock};
use mygs_extension::protocol::{SessionEnded, SessionStarted};
use serde_json::to_value;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Change {
    Started { session: String, game: String },
    Ended { session: String, game: String },
}

/// What happened between two looks at `Admission::running` (an `Ended` before a `Started`).
pub(super) fn changes(before: Option<(&str, &str)>, now: Option<(&str, &str)>) -> Vec<Change> {
    if before == now {
        return Vec::new();
    }
    let own = |(session, game): (&str, &str)| (session.to_owned(), game.to_owned());
    let ended = before
        .map(own)
        .map(|(session, game)| Change::Ended { session, game });
    let started = now
        .map(own)
        .map(|(session, game)| Change::Started { session, game });
    ended.into_iter().chain(started).collect()
}

#[derive(Default)]
pub(super) struct Lifecycle {
    current: Option<(String, String, oneshot::Sender<()>)>,
}

impl Lifecycle {
    pub(super) async fn tick(&mut self, shared: &Arc<Shared>) {
        // A cancelled launcher may never have reached `running`. Reconcile against its
        // generation as well as the reservation, before notifying the adapter of changes.
        let local = shared.local.snapshot();
        let now = {
            let admission = lock(&shared.admission);
            let active = admission
                .active()
                .filter(|(_, local)| *local)
                .map(|(session, _)| session);
            lock(&shared.local_live).reconcile(local.generation, local.process_running, active);
            admission
                .running()
                .map(|(s, g)| (s.to_owned(), g.to_owned()))
        };
        let before = self
            .current
            .as_ref()
            .map(|(s, g, _)| (s.as_str(), g.as_str()));
        let list = changes(before, now.as_ref().map(|(s, g)| (s.as_str(), g.as_str())));
        if list.is_empty() {
            let busy = lock(&shared.admission).busy();
            super::stream_hooks::ended(shared, None, busy);
        }
        for change in &list {
            match change {
                Change::Ended { game, .. } => super::stream_hooks::ended(shared, Some(game), true),
                Change::Started { game, .. } => super::stream_hooks::started(shared, game),
            }
        }
        for change in list {
            match change {
                Change::Ended { .. } => {
                    if let Some((_, _, end)) = self.current.take() {
                        let _ = end.send(());
                    }
                }
                Change::Started { session, game } => {
                    let (end, ended) = oneshot::channel();
                    // A game with no adapter drops its receiver: nothing is sent.
                    if let Some((supervisor, adapter_game)) =
                        shared.library.session_target(&game).await
                    {
                        let hold = supervisor.hold();
                        let session = session.clone();
                        // A launcher session may have installed or removed games.
                        let launcher = shared.library.0.lock().await.launcher_ext(&game).is_some();
                        let shared = shared.clone();
                        tokio::spawn(async move {
                            let started = to_value(SessionStarted {
                                game: adapter_game.clone(),
                                session: session.clone(),
                            });
                            call(&supervisor, "session.started", started).await;
                            let _ = ended.await;
                            let over = to_value(SessionEnded {
                                game: adapter_game,
                                session,
                                exit_code: None,
                            });
                            call(&supervisor, "session.ended", over).await;
                            drop(hold);
                            if launcher {
                                super::stores::reload_library(&shared, "launcher session").await;
                            }
                        });
                    }
                    self.current = Some((session, game, end));
                }
            }
        }
    }
}

async fn call(
    supervisor: &mygs_extension::supervisor::Supervisor,
    method: &str,
    params: serde_json::Result<serde_json::Value>,
) {
    let Ok(params) = params else { return };
    if let Err(e) = supervisor.call(method, params).await {
        // An adapter without the method is fine; any failure is only logged.
        let text = format!("{e:#}");
        if !text.contains("unknown-method") {
            mygs_library::log::line(
                "host",
                &format!("{method} failed: {}", text.lines().next().unwrap_or("")),
            );
        }
    }
}

pub(super) async fn run(shared: Arc<Shared>) {
    let mut lifecycle = Lifecycle::default();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        lifecycle.tick(&shared).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(s: &str, g: &str) -> Change {
        Change::Started {
            session: s.into(),
            game: g.into(),
        }
    }
    fn ended(s: &str, g: &str) -> Change {
        Change::Ended {
            session: s.into(),
            game: g.into(),
        }
    }

    #[test]
    fn changes_order_an_end_before_a_start() {
        assert_eq!(changes(None, Some(("s1", "g"))), [started("s1", "g")]);
        assert_eq!(changes(Some(("s1", "g")), Some(("s1", "g"))), []);
        assert_eq!(
            changes(Some(("s1", "g")), Some(("s2", "h"))),
            [ended("s1", "g"), started("s2", "h")]
        );
        assert_eq!(changes(Some(("s1", "g")), None), [ended("s1", "g")]);
    }
}
