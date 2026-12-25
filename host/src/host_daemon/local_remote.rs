//! The daemon's record of the game on this host's own screen that a device plays.
//! The worker asks here before it captures the game, and tells when it gave it back. The
//! record is checked against the local game each time it is read, so a launch that ended
//! leaves nothing behind.
use super::wire::WireReply;
use super::{Shared, lock};
use crate::feature::TrustedClient;
use mygs_store_contract::codes;
use serde_json::{Map, Value, json};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub game: String,
    pub instance: String,
    pub device: String,
    /// The device's name, for the desktop's Devices page.
    pub name: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
enum Op {
    Take,
    Release,
    Stop,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    op: Op,
    game: String,
    instance: String,
}

/// What the route does, given the local game `(game, instance)` now and its record.
#[derive(Debug, PartialEq, Eq)]
enum Decision {
    Take,
    Release,
    Stop,
    /// The local game the device asked for is not the one playing now.
    Stale,
}

fn decide(op: &Op, asked: (&str, &str), local: Option<(&str, &str)>, held: bool) -> Decision {
    match op {
        _ if local != Some(asked) => match op {
            // Giving back a game that already ended is done.
            Op::Release => Decision::Release,
            _ => Decision::Stale,
        },
        Op::Take => Decision::Take,
        Op::Release => Decision::Release,
        Op::Stop if held => Decision::Stop,
        Op::Stop => Decision::Stale,
    }
}

/// `/mygs/internal/local-remote` `{op, game, instance}` from the worker, for the device
/// `client` (the worker checked it is a group member).
pub(super) fn internal(
    shared: &Arc<Shared>,
    client: TrustedClient,
    body: &Map<String, Value>,
) -> WireReply {
    let Ok(body) = serde_json::from_value::<Body>(Value::Object(body.clone())) else {
        return WireReply::error(400, "bad-body");
    };
    let local = super::playing::local_game(shared);
    let local = local.as_ref().map(|(g, i)| (g.as_str(), i.as_str()));
    let held = held(shared).is_some_and(|held| held.device == client.id);
    match decide(&body.op, (&body.game, &body.instance), local, held) {
        Decision::Stale => WireReply::error(409, codes::TAKEOVER_FAILED),
        Decision::Take => {
            let Some(pid) = shared.local.launcher_for(&body.game) else {
                return WireReply::error(409, codes::TAKEOVER_FAILED);
            };
            *lock(&shared.local_remote) = Some(Held {
                game: body.game,
                instance: body.instance,
                device: client.id,
                name: client.name,
            });
            WireReply::json(200, &json!({"pid": pid}))
        }
        Decision::Release => {
            lock(&shared.local_remote).take();
            WireReply::json(200, &json!({"ok": true}))
        }
        Decision::Stop => {
            // Close game from the device: the local launch ends as Close game on the host
            // does. Not waited for: the worker holds its host lock while it asks.
            let owner = shared.clone();
            tokio::spawn(async move {
                if let Some(Err(error)) = owner
                    .local
                    .stop(owner.options.timing.local_stop_deadline)
                    .await
                {
                    mygs_library::log::line("host", &format!("local stop from a device: {error}"));
                }
            });
            WireReply::json(200, &json!({"ok": true}))
        }
    }
}

/// The record, while the game it names is still the local game.
pub fn held(shared: &Shared) -> Option<Held> {
    let held = lock(&shared.local_remote).clone()?;
    let local = super::playing::local_game(shared);
    if local.as_ref() == Some(&(held.game.clone(), held.instance.clone())) {
        Some(held)
    } else {
        lock(&shared.local_remote).take();
        None
    }
}

/// Whether a Play of `game` on this host answers as the game a device plays (Continue here):
/// only while the worker reports it running. A take-over still installing, or a worker that
/// died in one, leaves the host busy, so a second local launch never starts.
pub fn played_remotely(held: Option<&Held>, game: &str, running: Option<&str>) -> bool {
    held.is_some_and(|held| held.game == game) && running == Some(game)
}

/// Whether a Play here of `game` continues the stream a device started on this host's own
/// player (Continue here) instead of launching: the worker streams that game to a
/// device, not to this host, and no local launch owns the host. Checked before the busy
/// check, since a device's Steam game holds the host Steam marker. Only an explicit Restart
/// here (`restart`: the confirmed `take_over_from`) still closes and restarts it.
pub fn continues_stream_here(
    native: &Value,
    game: &str,
    local_running: bool,
    restart: bool,
) -> bool {
    !restart
        && !local_running
        && native["self_stream"] != true
        && native["running"].as_str() == Some(game)
}

pub fn clear(shared: &Shared) {
    lock(&shared.local_remote).take();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_take_over_the_worker_does_not_report_keeps_the_host_busy() {
        let held = Held {
            game: "hades".into(),
            instance: "i1".into(),
            device: "phone".into(),
            name: "Phone".into(),
        };
        assert!(played_remotely(Some(&held), "hades", Some("hades")));
        // Held is recorded at `take`; the worker reports the game only once installed.
        assert!(!played_remotely(Some(&held), "hades", None));
        assert!(!played_remotely(Some(&held), "cup", Some("hades")));
        assert!(!played_remotely(None, "hades", Some("hades")));
    }

    #[test]
    fn play_here_continues_only_the_same_game_a_device_streams() {
        let native = json!({"running": "hades", "owner_uuid": "phone"});
        assert!(continues_stream_here(&native, "hades", false, false));
        // A different game keeps the host busy.
        assert!(!continues_stream_here(&native, "cup", false, false));
        // Restart here, confirmed, restarts.
        assert!(!continues_stream_here(&native, "hades", false, true));
        // A game launched on this host's screen is not a device's stream.
        assert!(!continues_stream_here(&native, "hades", true, false));
        // This host already plays it through its own player.
        let own = json!({"running": "hades", "self_stream": true});
        assert!(!continues_stream_here(&own, "hades", false, false));
        assert!(!continues_stream_here(&json!({}), "hades", false, false));
    }

    #[test]
    fn only_the_local_game_playing_now_is_taken_and_stopped() {
        let now = Some(("hades", "i1"));
        assert_eq!(
            decide(&Op::Take, ("hades", "i1"), now, false),
            Decision::Take
        );
        assert_eq!(
            decide(&Op::Take, ("hades", "i0"), now, false),
            Decision::Stale
        );
        assert_eq!(
            decide(&Op::Take, ("cup", "i1"), now, false),
            Decision::Stale
        );
        assert_eq!(
            decide(&Op::Take, ("hades", "i1"), None, false),
            Decision::Stale
        );
        assert_eq!(
            decide(&Op::Stop, ("hades", "i1"), now, true),
            Decision::Stop
        );
        assert_eq!(
            decide(&Op::Stop, ("hades", "i1"), now, false),
            Decision::Stale
        );
        assert_eq!(
            decide(&Op::Release, ("hades", "i1"), None, true),
            Decision::Release
        );
        assert_eq!(
            decide(&Op::Release, ("hades", "i1"), now, true),
            Decision::Release
        );
    }
}
