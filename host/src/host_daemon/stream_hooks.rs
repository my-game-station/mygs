//! Stream notices: a notice on this host when a device starts or ends
//! a stream. The launch route arms them once a launch resolves; the admission transitions in
//! `sessions.rs` mark the start and the end.
use super::notifications::{Kind, Severity};
use super::settings_control::{self, GameRef};
use super::{Shared, blocking, lock};
use mygs_library::settings_registry as registry;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The launch the notices are about.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub game: String,
    /// The playing device's name; none for local play.
    pub device: Option<String>,
}

/// A launch that never reached its game is over after this long with the host idle.
const UNSTARTED: Duration = Duration::from_secs(60);
/// Stream notices are about the host's own screen, so they are presented while a game runs.
pub(super) const NOTICE_PREFIX: &str = "stream.";
const STARTED: &str = "stream.started";
const ENDED: &str = "stream.ended";

#[derive(Default)]
pub struct Hooks {
    armed: Mutex<Option<Armed>>,
}

struct Armed {
    facts: Facts,
    notices: bool,
    started: bool,
    at: Instant,
}

fn notices(layers: &registry::Layers) -> bool {
    let def = registry::find("hosting.stream_notices").expect("a registry definition");
    registry::resolve(def, layers).value == true
}

async fn read(shared: &Arc<Shared>, game: &str) -> bool {
    let roots = settings_control::roots(shared);
    let game = GameRef {
        id: game.into(),
        ..Default::default()
    };
    blocking(move || {
        notices(&settings_control::read_layers(
            &roots,
            Some(&game),
            false,
            None,
            &Default::default(),
        ))
    })
    .await
}

/// Whether the armed launch stays when `facts` resolves: a retry by the same device, or another
/// device's while the first one's game runs or is being prepared (`claimed`).
fn stays(armed: &Armed, facts: &Facts, claimed: bool) -> bool {
    armed.facts == *facts || (armed.facts.game == facts.game && (armed.started || claimed))
}

/// A launch resolved: arm its notices, in place of one that never came to its game.
pub(super) async fn before_launch(shared: &Arc<Shared>, facts: Facts) {
    // A launch takes the host after its own resolve, so this is never its own claim.
    let claimed = lock(&shared.admission)
        .active_game()
        .is_some_and(|(game, _)| game == facts.game);
    let stale = {
        let mut armed = lock(&shared.hooks.armed);
        if armed.as_ref().is_some_and(|a| stays(a, &facts, claimed)) {
            return;
        }
        armed.take()
    };
    if let Some(stale) = stale {
        finish(shared, stale);
    }
    let notices = read(shared, &facts.game).await;
    let running = lock(&shared.admission)
        .running()
        .is_some_and(|(_, game)| game == facts.game);
    let mut armed = Armed {
        facts,
        notices,
        started: false,
        at: Instant::now(),
    };
    if running {
        armed.started = true;
        tell_started(shared, armed.notices, armed.facts.device.as_deref());
    }
    *lock(&shared.hooks.armed) = Some(armed);
}

fn tell_started(shared: &Shared, notices: bool, device: Option<&str>) {
    if let (true, Some(device)) = (notices, device) {
        shared.notifications.resolve_key(ENDED);
        shared.notifications.post(
            STARTED,
            Kind::Event,
            Severity::Info,
            &format!("Stream started on {device}"),
            "",
            None,
        );
    }
}

/// The device playing `game`, when a stream of it was armed; `None` for play on this host.
pub(super) fn device(shared: &Shared, game: &str) -> Option<String> {
    let armed = lock(&shared.hooks.armed);
    armed
        .as_ref()
        .filter(|a| a.facts.game == game)
        .and_then(|a| a.facts.device.clone())
}

/// The admission saw `game` start.
pub(super) fn started(shared: &Shared, game: &str) {
    let (notices, device) = {
        let mut armed = lock(&shared.hooks.armed);
        let Some(armed) = armed
            .as_mut()
            .filter(|a| a.facts.game == game && !a.started)
        else {
            return;
        };
        armed.started = true;
        (armed.notices, armed.facts.device.clone())
    };
    // Written to disk, so not under the lock.
    tell_started(shared, notices, device.as_deref());
}

/// The admission saw `game` end, or the host stayed idle after a launch that never started.
pub(super) fn ended(shared: &Arc<Shared>, game: Option<&str>, host_busy: bool) {
    let over = {
        let mut armed = lock(&shared.hooks.armed);
        let done = armed.as_ref().is_some_and(|a| match game {
            Some(game) => a.facts.game == game,
            None => !a.started && !host_busy && a.at.elapsed() > UNSTARTED,
        });
        if done { armed.take() } else { None }
    };
    if let Some(over) = over {
        finish(shared, over);
    }
}

fn finish(shared: &Shared, armed: Armed) {
    if armed.started
        && armed.notices
        && let Some(device) = &armed.facts.device
    {
        shared.notifications.resolve_key(STARTED);
        shared.notifications.post(
            ENDED,
            Kind::Event,
            Severity::Info,
            "Stream ended",
            device,
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_daemon::store_ops::tests::{page_host_for, registered_host};
    use mygs_store_contract::testing::TestStore;
    use registry::Scope;
    use serde_json::json;

    #[test]
    fn notices_are_on_by_default_and_the_owner_can_turn_them_off() {
        let mut layers = registry::Layers::default();
        assert!(notices(&layers));
        layers
            .get_mut(Scope::Host)
            .insert("hosting.stream_notices".into(), json!(false));
        assert!(!notices(&layers));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_start_on_another_device_replaces_one_that_never_started() {
        let fixture = registered_host(Box::new(TestStore::new()), Default::default(), false, false);
        let shared = page_host_for(&fixture).await;
        let facts = |device: Option<&str>| Facts {
            game: "g".into(),
            device: device.map(Into::into),
        };
        // The TV's start failed before the game ran, then this host plays the game.
        before_launch(&shared, facts(Some("TV"))).await;
        assert_eq!(device(&shared, "g").as_deref(), Some("TV"));
        before_launch(&shared, facts(None)).await;
        assert_eq!(device(&shared, "g"), None);
        // The reverse order, and a game that runs keeps the device that started it.
        before_launch(&shared, facts(Some("Phone"))).await;
        started(&shared, "g");
        before_launch(&shared, facts(None)).await;
        assert_eq!(device(&shared, "g").as_deref(), Some("Phone"));
    }

    /// The TV presses Play while this host still prepares the same game: it is refused, and the
    /// game that starts is this host's.
    #[test]
    fn a_launch_being_prepared_keeps_its_device() {
        let facts = |device: Option<&str>| Facts {
            game: "g".into(),
            device: device.map(Into::into),
        };
        let armed = Armed {
            facts: facts(None),
            notices: Default::default(),
            started: false,
            at: Instant::now(),
        };
        assert!(stays(&armed, &facts(Some("TV")), true));
        assert!(!stays(&armed, &facts(Some("TV")), false));
        let other = Facts {
            game: "h".into(),
            device: None,
        };
        assert!(!stays(&armed, &other, true));
    }
}
