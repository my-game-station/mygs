//! `GET /mygs/v1/controller-session` for paired devices: who plays the game running here,
//! and its instance id, which `AttachControllers::session_id` names. Read from the worker's
//! management view (`controller_roster`, by paired-device id); a device gets names only,
//! never paths, controller identities, kernel nodes or connection ids.
use super::wire::WireReply;
use super::{Shared, blocking};
use crate::feature::TrustedClient;
use serde_json::{Value, json};
use std::sync::Arc;

pub const PATH: &str = "/mygs/v1/controller-session";

pub(super) async fn route(
    shared: &Arc<Shared>,
    method: &str,
    client: Option<&TrustedClient>,
) -> WireReply {
    if method != "GET" {
        return WireReply::error(405, "method-not-allowed");
    }
    // No client is this host's own app (the local api.sock): the owner sees every player
    // for Swap players, none of them as its own.
    let caller = client.map_or("", |c| c.id.as_str());
    let native = shared.paths.native.clone();
    let devices = blocking(move || crate::group::read_clients(&native).unwrap_or_default()).await;
    if client.is_some() && !devices.iter().any(|d| d.id.eq_ignore_ascii_case(caller)) {
        return WireReply::error(403, "not-paired");
    }
    let roster = shared.hosting.view().native["controller_roster"].clone();
    let title = match roster["game"].as_str() {
        Some(id) => shared.library.metrics_game(id).await.map(|(_, name)| name),
        None => None,
    };
    let path = shared.prefs_path();
    let host = blocking(move || {
        super::prefs::Preferences::read(&path)
            .unwrap_or_default()
            .effective_host_name()
    })
    .await;
    WireReply::json(
        200,
        &present(&roster, &devices, caller, title.as_deref(), &host),
    )
}

/// What `caller` sees of the worker's roster. Idle without a running game.
pub fn present(
    roster: &Value,
    devices: &[TrustedClient],
    caller: &str,
    title: Option<&str>,
    host: &str,
) -> Value {
    let Some(instance) = roster["instance"]
        .as_str()
        .filter(|id| crate::host_daemon::controller_join::valid_session(id))
    else {
        return json!({"state": "idle"});
    };
    let same = |id: &str| id.eq_ignore_ascii_case(caller);
    let name = |id: &Value| {
        let id = id.as_str()?;
        devices
            .iter()
            .find(|d| d.id.eq_ignore_ascii_case(id))
            .map(|d| d.name.clone())
    };
    let players: Vec<_> = roster["players"]
        .as_array()
        .into_iter()
        .flatten()
        .take(myinput::MAX_CONTROLLER_SLOTS)
        .map(|p| {
            // The host's own pads are named after the host and flagged for its Leave.
            let own = p["host"].as_bool() == Some(true);
            let device = if own {
                Some(host.to_owned())
            } else {
                name(&p["device"])
            };
            json!({"player": p["player"].as_u64(), "family": p["family"].as_str(),
                "device": device, "yours": p["device"].as_str().is_some_and(same),
                "host": own})
        })
        .collect();
    let joined = roster["attached"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|id| id.as_str().is_some_and(same));
    let mut shown = json!({"state": "running", "instance": instance, "game": title, "host": host,
        "screen": name(&roster["screen"]),
        "screen_yours": roster["screen"].as_str().is_some_and(same),
        "joined": joined, "players": players,
        "roster": roster["revision"].as_u64()});
    // Played on the host's own screen: its own pads already play, so its panel offers no
    // Join or Leave for them.
    if roster["local"] == true {
        shown["local"] = json!(true);
    }
    // The seats the game offers; absent from an older host, whose clients show four.
    if let Some(slots) = roster["slots"].as_u64() {
        shown["slots"] = json!(slots.clamp(1, myinput::MAX_CONTROLLER_SLOTS as u64));
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "00000000-0000-4000-8000-00000000000a";
    const SCREEN: &str = "00000000-0000-4000-8000-00000000000b";
    const GONE: &str = "00000000-0000-4000-8000-00000000000c";

    fn device(id: &str, name: &str) -> TrustedClient {
        TrustedClient {
            paired_at: None,
            last_seen: None,
            console: false,
            kind: None,
            method: None,
            approved_by: None,
            id: id.into(),
            name: name.into(),
        }
    }
    fn devices() -> Vec<TrustedClient> {
        vec![device(ME, "studybook"), device(SCREEN, "TV")]
    }

    #[test]
    fn no_game_is_idle() {
        for roster in [Value::Null, json!({}), json!({"instance": "../x"})] {
            assert_eq!(
                present(&roster, &devices(), ME, None, "GamingPc"),
                json!({"state": "idle"})
            );
        }
    }

    #[test]
    fn players_are_named_by_device_and_the_caller_sees_its_own() {
        let roster = json!({"instance": "ab12", "game": "a".repeat(64), "screen": SCREEN,
            "players": [
                {"player": 1, "family": "xbox", "device": SCREEN},
                {"player": 2, "family": "dualsense", "device": ME.to_uppercase()},
                {"player": 3, "family": "plain", "device": GONE},
                {"player": 4, "family": "xbox", "device": null, "host": true},
            ],
            "attached": [ME, GONE], "revision": 7});
        assert_eq!(
            present(&roster, &devices(), ME, Some("Tricky Towers"), "GamingPc"),
            json!({"state": "running", "instance": "ab12", "game": "Tricky Towers",
            "host": "GamingPc", "screen": "TV", "screen_yours": false, "joined": true, "roster": 7,
            "players": [
                {"player": 1, "family": "xbox", "device": "TV", "yours": false, "host": false},
                {"player": 2, "family": "dualsense", "device": "studybook", "yours": true,
                    "host": false},
                {"player": 3, "family": "plain", "device": null, "yours": false, "host": false},
                {"player": 4, "family": "xbox", "device": "GamingPc", "yours": false,
                    "host": true},
            ]})
        );
        let other = present(&roster, &devices(), SCREEN, None, "GamingPc");
        assert_eq!(other["joined"], false);
        let mut sixteen = roster.clone();
        sixteen["slots"] = json!(16);
        assert_eq!(present(&sixteen, &devices(), ME, None, "")["slots"], 16);
        sixteen["slots"] = json!(99);
        assert_eq!(present(&sixteen, &devices(), ME, None, "")["slots"], 16);
        assert_eq!(other["screen_yours"], true);
        assert_eq!(other["game"], Value::Null);
    }

    #[test]
    fn a_game_on_the_hosts_own_screen_is_marked_local() {
        let roster = json!({"instance": "ab12", "screen": null, "local": true, "attached": [],
            "players": [{"player": 1, "family": "plain", "device": null, "host": true}]});
        let shown = present(&roster, &devices(), ME, None, "GamingPc");
        assert_eq!(shown["local"], true);
        assert_eq!(shown["screen"], Value::Null);
        assert_eq!(shown["players"][0]["device"], "GamingPc");
        let streamed = present(&json!({"instance": "ab12"}), &devices(), ME, None, "");
        assert_eq!(streamed.get("local"), None);
    }

    #[test]
    fn the_hosts_own_app_sees_the_device_that_plays_its_game() {
        // The worker's roster while a device plays the game on the host's own screen:
        // The device holds the screen, and the game is no longer local.
        let roster = json!({"instance": "ab12", "game": "a".repeat(64), "screen": SCREEN,
            "local": false, "attached": [], "revision": 3, "slots": 4,
            "players": [{"player": 1, "family": "plain", "device": null, "host": true}]});
        let shown = present(&roster, &devices(), "", Some("Cuphead"), "GamingPc");
        assert_eq!(shown["state"], "running");
        assert_eq!(shown["instance"], "ab12");
        assert_eq!(shown["screen"], "TV");
        assert_eq!(shown["screen_yours"], false);
        assert_eq!(shown.get("local"), None);
    }

    #[test]
    fn the_snapshot_is_bounded_and_carries_no_identity() {
        let player = json!({"player": 1, "family": "xbox", "device": ME,
            "identity": "secret-serial", "node": "/dev/input/event9", "connection": 7});
        let roster = json!({"instance": "ab12", "screen": null, "attached": [],
            "players": vec![player; 17], "runtime_directory": "/run/user/1000/x"});
        let shown = present(&roster, &devices(), ME, None, "GamingPc");
        assert_eq!(shown["players"].as_array().unwrap().len(), 16);
        let text = shown.to_string();
        for leak in ["secret-serial", "/dev/", "/run/", "connection", ME] {
            assert!(!text.contains(leak), "{leak} in {text}");
        }
    }
}
