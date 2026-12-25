//! A game that ignores its virtual pad. The stream worker's status says,
//! once per game run, which kind a seat had when the game never opened it
//! (`pad_check`, status `pad_check.unused`). The daemon turns that into one Event:
//!
//! - key `controllers:unused:<game>`, title "Not using the controller", body the game's name;
//! - action `{kind: "try_controller", target: {game, kind}}`, the next kind to try
//!   (Xbox, Xbox 360, DualSense, in that turn), which the app sends to `controllers.try`.
//!
//! `controllers.try` sets the game's controller type to that kind (as `settings.set` does,
//! so a running game switches at once) and keeps it as a trial. When the game is later seen
//! holding a node of a pad of the tried kind open (`pad_check.opened`; rumble alone is not
//! enough), the tried kind is recorded as Learned for the game (`controller_support`).
//! Try DualSense can seat an Edge, which counts too and still learns DualSense. Any matching open node in the run
//! counts, whichever seat it was on. Nothing switches without the owner's press.
use super::notifications::{Action, Kind, Severity};
use super::settings_control::{self, GameRef, VIRTUAL_PAD};
use super::{Shared, blocking};
use crate::controller_support;
use mygs_library::settings_registry::Scope;
use myinput::EmulatorKind;
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// The action kind; the app sends it to `controllers.try`, a paired TV to
/// `POST /mygs/v1/notifications/<id>/try` (`device_notifications`).
pub const ACTION: &str = "try_controller";
const KEY_PREFIX: &str = "controllers:unused:";
const TITLE: &str = "Not using the controller";

/// The kind to try after `kind`: Xbox, Xbox 360, DualSense, then Xbox again.
pub fn next(kind: EmulatorKind) -> EmulatorKind {
    match kind {
        EmulatorKind::Xbox => EmulatorKind::Xbox360,
        EmulatorKind::Xbox360 => EmulatorKind::Dualsense,
        EmulatorKind::Dualsense
        | EmulatorKind::DualsenseEdge
        | EmulatorKind::Dualshock4
        | EmulatorKind::SwitchPro
        | EmulatorKind::Plain => EmulatorKind::Xbox,
    }
}

/// What one status means for the running game.
#[derive(Debug, PartialEq, Eq)]
enum Effect {
    /// Offer `try_kind` for `game`.
    Notify {
        game: String,
        try_kind: EmulatorKind,
    },
    /// The tried kind was opened: Learned.
    Learn { game: String, kind: EmulatorKind },
}

/// The last run seen, so each run notifies once.
#[derive(Default)]
struct Seen {
    instance: String,
    notified: bool,
}

/// `check` is the worker's `pad_check` status; `trial` the kind tried for `game`, if any.
fn effects(seen: &mut Seen, game: &str, check: &Value, trial: Option<EmulatorKind>) -> Vec<Effect> {
    let Some(instance) = check["instance"].as_str() else {
        return vec![];
    };
    if seen.instance != instance {
        *seen = Seen {
            instance: instance.into(),
            notified: false,
        };
    }
    let kind = |v: &Value| serde_json::from_value::<EmulatorKind>(v.clone()).ok();
    let opened: Vec<EmulatorKind> = check["opened"]
        .as_array()
        .map(|a| a.iter().filter_map(kind).collect())
        .unwrap_or_default();
    let mut out = vec![];
    if let Some(tried) = trial {
        // An Edge seated by Try DualSense learns DualSense: a listed DualSense also serves
        // a held Edge, while a list of only Edge would give every other pad an Edge.
        if opened.contains(&tried)
            || (tried == EmulatorKind::Dualsense && opened.contains(&EmulatorKind::DualsenseEdge))
        {
            out.push(Effect::Learn {
                game: game.into(),
                kind: tried,
            });
        }
    }
    if let Some(unused) = kind(&check["unused"])
        && !seen.notified
    {
        seen.notified = true;
        out.push(Effect::Notify {
            game: game.into(),
            try_kind: next(unused),
        });
    }
    out
}

fn learned_path(shared: &Shared) -> PathBuf {
    controller_support::path(&mygs_library::layout::data(
        &shared.options.library.data_home,
    ))
}

fn label(kind: EmulatorKind) -> &'static str {
    match kind {
        EmulatorKind::Xbox => "Xbox",
        EmulatorKind::Xbox360 => "Xbox 360",
        EmulatorKind::Dualsense => "DualSense",
        EmulatorKind::DualsenseEdge => "DualSense Edge",
        EmulatorKind::Dualshock4 => "DualShock 4",
        EmulatorKind::SwitchPro => "Switch Pro",
        EmulatorKind::Plain => "Plain",
    }
}

async fn game_name(shared: &Shared, game: &str) -> String {
    shared
        .library
        .0
        .lock()
        .await
        .games()
        .into_iter()
        .find(|g| g.id == game)
        .map(|g| g.name)
        .unwrap_or_default()
}

/// Watches the worker's status once a second while the daemon runs.
pub(super) async fn run(shared: Arc<Shared>) {
    let mut seen = Seen::default();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let native = shared.hosting.view().native;
        let (Some(game), check) = (native["running"].as_str(), &native["pad_check"]) else {
            continue;
        };
        if !check.is_object() {
            continue;
        }
        let path = learned_path(&shared);
        let read = path.clone();
        let learned = blocking(move || controller_support::read(&read)).await;
        for effect in effects(&mut seen, game, check, learned.trials.get(game).copied()) {
            match effect {
                Effect::Notify { game, try_kind } => {
                    let name = game_name(&shared, &game).await;
                    mygs_library::log::line(
                        "controllers",
                        &format!("game ignores its pad; offering {}", label(try_kind)),
                    );
                    shared.notifications.post(
                        &format!("{KEY_PREFIX}{game}"),
                        Kind::Event,
                        Severity::Info,
                        TITLE,
                        &name,
                        Some(Action {
                            kind: ACTION.into(),
                            target: json!({"game": game, "kind": try_kind}),
                        }),
                    );
                }
                Effect::Learn { game, kind } => {
                    let path = path.clone();
                    let written = blocking(move || {
                        controller_support::update(&path, |l| {
                            l.trials.remove(&game);
                            l.games.insert(game, vec![kind]);
                        })
                    })
                    .await;
                    match written {
                        Ok(()) => mygs_library::log::line(
                            "controllers",
                            &format!("learned the game uses {}", label(kind)),
                        ),
                        Err(error) => mygs_library::log::line(
                            "controllers",
                            &format!("controller support not saved: {error:#}"),
                        ),
                    }
                }
            }
        }
    }
}

/// `controllers.try {game, kind}`: the notification's action. Sets the game's controller
/// type to `kind` and keeps it as a trial; the notification is resolved.
pub(super) async fn try_kind(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    let fail = |code: &str| json!({"ok": false, "error": code});
    let (Some(game), Some(kind)) = (
        request.get("game").and_then(Value::as_str),
        request
            .get("kind")
            .and_then(|k| serde_json::from_value::<EmulatorKind>(k.clone()).ok())
            .filter(|k| *k != EmulatorKind::Plain),
    ) else {
        return fail("invalid-request");
    };
    shared.library.ensure_loaded().await;
    let games = shared.library.0.lock().await.games();
    if !games.iter().any(|g| g.id == game) {
        return fail("not-found");
    }
    let write = match settings_control::prepare_write(VIRTUAL_PAD, Scope::Game, true, &json!(kind))
    {
        Ok(write) => write,
        Err(code) => return fail(code),
    };
    let reply = write
        .apply(shared, Some(game), Some(GameRef::new(game, &games)))
        .await;
    if reply["ok"] != true {
        return reply;
    }
    let (path, owned) = (learned_path(shared), game.to_owned());
    if let Err(error) = blocking(move || {
        controller_support::update(&path, |l| {
            l.trials.insert(owned, kind);
        })
    })
    .await
    {
        mygs_library::log::line(
            "controllers",
            &format!("controller trial not saved: {error:#}"),
        );
    }
    shared
        .notifications
        .resolve_key(&format!("{KEY_PREFIX}{game}"));
    reply
}

#[cfg(test)]
mod tests {
    use super::*;
    use EmulatorKind as E;

    #[test]
    fn the_next_kind_goes_round() {
        assert_eq!(next(E::Dualsense), E::Xbox);
        assert_eq!(next(E::Xbox), E::Xbox360);
        assert_eq!(next(E::Xbox360), E::Dualsense);
        assert_eq!(next(E::Plain), E::Xbox);
    }

    #[test]
    fn an_ignored_pad_is_offered_once_per_run() {
        let mut seen = Seen::default();
        let check = json!({"instance": "i1", "unused": "dualsense", "opened": []});
        let offer = vec![Effect::Notify {
            game: "g".into(),
            try_kind: E::Xbox,
        }];
        assert_eq!(effects(&mut seen, "g", &check, None), offer);
        assert!(effects(&mut seen, "g", &check, None).is_empty(), "once");
        // The next run of the game may be offered again.
        let next_run = json!({"instance": "i2", "unused": "dualsense", "opened": []});
        assert_eq!(effects(&mut seen, "g", &next_run, None), offer);
        // No unused pad, no offer.
        let fine = json!({"instance": "i3", "unused": null, "opened": ["xbox"]});
        assert!(effects(&mut seen, "g", &fine, None).is_empty());
        assert!(effects(&mut seen, "g", &json!({}), None).is_empty());
    }

    #[test]
    fn trying_dualsense_learns_dualsense_when_an_edge_opens() {
        let mut seen = Seen::default();
        let unused = json!({"instance": "i1", "unused": "xbox_360", "opened": []});
        let [Effect::Notify { try_kind, .. }] = effects(&mut seen, "g", &unused, None)[..] else {
            panic!("expected a retry offer");
        };
        assert_eq!(try_kind, E::Dualsense);
        let opened = json!({"instance": "i1", "opened": ["dualsense_edge"]});
        assert_eq!(
            effects(&mut seen, "g", &opened, Some(try_kind)),
            vec![Effect::Learn {
                game: "g".into(),
                kind: E::Dualsense,
            }]
        );
        // The learned list then serves every held pad on Automatic: a DualSense its own
        // kind with raw admitted, an Edge the Edge (typed and raw), others a DualSense.
        use myinput::arrival::ControllerType as C;
        use myinput::raw_family::raw_refused;
        let list = [try_kind];
        let auto = |held| myinput::output::emulator_for(&[], None, &list, held, true).unwrap();
        assert_eq!(auto(C::Dualsense), E::Dualsense);
        assert_eq!(auto(C::DualsenseEdge), E::DualsenseEdge);
        assert_eq!(auto(C::Xbox), E::Dualsense);
        let offer = |product| {
            let mut offer = myinput::virtual_dualsense::synthetic_offer("ab".repeat(32), [1; 6]);
            offer.product = product;
            offer
        };
        assert!(!raw_refused(&[], None, &list, &offer(0x0ce6)));
        assert!(!raw_refused(&[], None, &list, &offer(0x0df2)));
    }

    #[test]
    fn a_tried_kind_the_game_opens_is_learned() {
        let mut seen = Seen::default();
        let check = json!({"instance": "i1", "unused": null, "opened": ["xbox"]});
        assert_eq!(
            effects(&mut seen, "g", &check, Some(E::Xbox)),
            vec![Effect::Learn {
                game: "g".into(),
                kind: E::Xbox
            }]
        );
        // Another kind opened is not the trial.
        assert!(effects(&mut seen, "g", &check, Some(E::Xbox360)).is_empty());
        // Rumble without an open node (the old `used`) teaches nothing.
        let fed = json!({"instance": "i1", "unused": null, "used": ["xbox"], "opened": []});
        assert!(effects(&mut seen, "g", &fed, Some(E::Xbox)).is_empty());
    }
}
