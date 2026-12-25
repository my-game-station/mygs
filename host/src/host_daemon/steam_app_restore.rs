//! Start the Steam app again once the standalone session that closed it has ended. The
//! admission is released only after the game, its Cloud upload and its core have stopped, so
//! that release is the restore's moment. A record left by an earlier host run (no live MyGS
//! game) is restored at host start.
use super::notifications::{Kind, Notifications, Severity};
use super::{Shared, lock};
use mygs_store_steam::steam_app::{self, Restore};
use std::{sync::Arc, time::Duration};

/// The notification code of a restore that failed; its key and text come from it.
pub(super) const RESTORE_FAILED: &str = "steam-app-restore-failed";
/// shortcut: a launch that ended before its admission started (the record is written while
/// the launch resolves) is restored after this wait; upgrade to a resolution handle if needed.
const UNADMITTED: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
struct Watch {
    started: bool,
    /// A game was live while the record was pending.
    armed: bool,
}

impl Watch {
    /// Whether a pending record (written `age` ago) is due for its restore now.
    fn due(&mut self, age: Option<Duration>, game_live: impl FnOnce() -> bool) -> bool {
        let first = !std::mem::replace(&mut self.started, true);
        let Some(age) = age else {
            self.armed = false;
            return false;
        };
        if game_live() {
            self.armed = true;
            return false;
        }
        let due = first || self.armed || age >= UNADMITTED;
        if due {
            self.armed = false;
        }
        due
    }
}

fn text(code: &str) -> Option<(Severity, &'static str)> {
    (code == RESTORE_FAILED).then_some((Severity::Warning, "Steam app could not be signed back in"))
}

fn report(notifications: &Notifications, outcome: Restore) {
    if outcome == Restore::Failed
        && let Some((severity, title)) = text(RESTORE_FAILED)
    {
        notifications.post(RESTORE_FAILED, Kind::Event, severity, title, "", None);
    }
}

pub(super) async fn run(shared: Arc<Shared>) {
    let system = match steam_app::System::for_root(&shared.stores.root().join("steam")) {
        Ok(system) => system,
        Err(error) => {
            mygs_library::log::line("steam-app", &format!("restore watch off: {error:#}"));
            return;
        }
    };
    let mut watch = Watch::default();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let live = || {
            let admission = lock(&shared.admission);
            admission.busy() || crate::admission::lock_held(&admission.lifetime_lock())
        };
        if watch.due(system.pending(), live) {
            report(&shared.notifications, steam_app::restore(&system).await);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEW: Option<Duration> = Some(Duration::from_secs(1));

    #[test]
    fn a_leftover_record_at_host_start_restores_at_once() {
        let mut watch = Watch::default();
        assert!(watch.due(NEW, || false));
    }

    #[test]
    fn a_leftover_record_waits_for_a_live_game_to_end() {
        let mut watch = Watch::default();
        assert!(!watch.due(NEW, || true));
        assert!(watch.due(NEW, || false));
    }

    #[test]
    fn the_restore_runs_after_the_session_that_closed_the_app_ends() {
        let mut watch = Watch::default();
        assert!(!watch.due(None, || false), "nothing pending at start");
        // Written while the launch resolves, before its admission: not yet.
        assert!(!watch.due(NEW, || false));
        // The game, its Cloud upload and the core run under the admission.
        assert!(!watch.due(NEW, || true));
        assert!(!watch.due(NEW, || true));
        // Released after all three stopped.
        assert!(watch.due(NEW, || false));
        assert!(!watch.due(None, || false));
    }

    #[test]
    fn a_launch_that_never_reached_its_admission_restores_after_a_wait() {
        let mut watch = Watch::default();
        assert!(!watch.due(None, || false));
        assert!(!watch.due(NEW, || false));
        assert!(watch.due(Some(UNADMITTED), || false));
    }

    #[test]
    fn a_failed_restore_posts_one_notification_and_others_none() {
        let temp = tempfile::tempdir().unwrap();
        let store = Notifications::open(&temp.path().join("notifications.json")).unwrap();
        for outcome in [Restore::Nothing, Restore::Restored, Restore::Skipped] {
            report(&store, outcome);
        }
        assert!(store.list().is_empty());
        report(&store, Restore::Failed);
        let list = store.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].key, RESTORE_FAILED);
        assert_eq!(list[0].title, "Steam app could not be signed back in");
        assert_eq!(list[0].severity, Severity::Warning);
    }
}
