//! `/mygs/v1/games/<id>/device-values`: a paired device's own values for one game, the
//! play overlay's saved rows changed for that game only. GET returns the calling device's
//! values; PUT `{values:{key: value|null}}` checks every one against the settings registry at
//! `game_on_device` and stores them together (null puts the general setting back). Each device
//! sees and changes only its own values; the reply is the device's values after the change.
use super::Shared;
use super::wire::WireReply;
use crate::feature::TrustedClient;
use mygs_library::settings_registry::{self as registry, Scope};
use serde_json::{Map, Value, json};
use std::sync::Arc;

const SUFFIX: &str = "/device-values";

/// The game id of a `device-values` route.
fn game_of(path: &str) -> Option<&str> {
    path.strip_prefix("/mygs/v1/games/")?.strip_suffix(SUFFIX)
}

pub fn route(path: &str) -> bool {
    game_of(path).is_some()
}

/// Only values that still fit their definition are served (an older or hand-edited file).
fn fitting(values: Map<String, Value>) -> Map<String, Value> {
    values
        .into_iter()
        .filter_map(|(key, value)| {
            let def = registry::find(&key)?;
            (def.stored_at(Scope::GameOnDevice) && def.retire.is_none())
                .then(|| def.check(&value))
                .flatten()
                .map(|value| (key, value))
        })
        .collect()
}

/// The checked changes of a PUT body, or the refusal code of the first that does not fit.
pub(crate) fn checked(body: Option<&Value>) -> Result<Vec<(String, Value)>, &'static str> {
    let Some(Value::Object(values)) = body.and_then(|b| b.get("values")) else {
        return Err("bad-body");
    };
    if values.is_empty()
        || body
            .and_then(Value::as_object)
            .is_some_and(|b| b.len() != 1)
    {
        return Err("bad-body");
    }
    values
        .iter()
        .filter(|(key, _)| key.as_str() != "streaming.capture")
        .map(|(key, value)| {
            registry::check_write(key, Scope::GameOnDevice, true, value)
                .map(|(def, value)| (def.key.clone(), value))
                .map_err(|refusal| refusal.code())
        })
        .collect()
}

pub async fn handle(
    shared: &Arc<Shared>,
    method: &str,
    path: &str,
    client: Option<&TrustedClient>,
    body: Option<&Value>,
) -> WireReply {
    let Some(game) = game_of(path).map(str::to_owned) else {
        return WireReply::error(404, "not-found");
    };
    let Some(client) = client else {
        return WireReply::error(403, "not-paired");
    };
    shared.library.ensure_loaded().await;
    let known = shared
        .library
        .0
        .lock()
        .await
        .games()
        .iter()
        .any(|g| g.id == game);
    if !known {
        return WireReply::error(404, "not-found");
    }
    let changes = match method {
        "GET" => None,
        "PUT" => match checked(body) {
            Ok(changes) => Some(changes),
            Err(code) => return WireReply::error(400, code),
        },
        _ => return WireReply::error(405, "method-not-allowed"),
    };
    let clients = shared.options.profile.join("clients");
    let id = client.id.clone();
    let result = super::blocking(move || match changes {
        None => crate::host_library::read_game_values(&clients, &id, &game),
        Some(changes) if changes.is_empty() => {
            crate::host_library::read_game_values(&clients, &id, &game)
        }
        Some(changes) => crate::host_library::update_game_values(&clients, &id, &game, |values| {
            for (key, value) in changes {
                super::settings_control::set_value(values, &key, value);
            }
        }),
    })
    .await;
    match result {
        Ok(values) => WireReply::json(200, &json!({"values": fitting(values)})),
        Err(error) => {
            mygs_library::log::line(
                "settings",
                &format!(
                    "device game values failed: {}",
                    mygs_library::log::redact(&format!("{error:#}"))
                ),
            );
            WireReply::error(500, "profile-corrupt")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_put_is_checked_against_the_registry_at_game_on_device() {
        let ok = checked(Some(&json!({"values": {
            "streaming.capture": "direct", "streaming.bitrate": 30, "display.fps": null
        }})))
        .unwrap();
        assert_eq!(ok.len(), 2);
        assert!(
            checked(Some(&json!({"values": {"streaming.capture": "future"}})))
                .unwrap()
                .is_empty()
        );
        assert!(ok.contains(&("display.fps".into(), Value::Null)));
        for (body, code) in [
            (json!({"values": {"hosting.port": 5000}}), "out-of-scope"),
            (json!({"values": {"nope": 1}}), "unknown-setting"),
            (json!({"values": {}}), "bad-body"),
            (
                json!({"values": {"streaming.capture": "auto"}, "x": 1}),
                "bad-body",
            ),
            (json!({"streaming.capture": "auto"}), "bad-body"),
        ] {
            assert_eq!(checked(Some(&body)).unwrap_err(), code, "{body}");
        }
    }

    #[test]
    fn only_fitting_values_are_served() {
        let values = Map::from_iter([
            ("streaming.capture".into(), json!("direct")),
            ("streaming.latency".into(), json!("warp")),
            ("hosting.port".into(), json!(5000)),
        ]);
        assert!(fitting(values).is_empty());
    }

    #[test]
    fn old_device_game_values_ignore_the_controller_merge_choice() {
        let clients = tempfile::tempdir().unwrap();
        let device = "fbea1107-b8a1-9308-f214-9436ac325ac5";
        let game = "b".repeat(64);
        let directory = clients.path().join(device).join("game-values");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!("{game}.json"));
        for capture in ["auto", "compositor", "compositor_gpu", "direct", "future"] {
            let old = json!({"version":1,"values":{
                "input.separate_players":false, "input.deadzone":10, "streaming.capture":capture
            }})
            .to_string();
            std::fs::write(&path, &old).unwrap();
            let values =
                crate::host_library::read_game_values(clients.path(), device, &game).unwrap();
            assert!(!values.contains_key("streaming.capture"));
            assert_eq!(
                fitting(values),
                Map::from_iter([("input.deadzone".into(), json!(10))])
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), old);
        }
        assert_eq!(
            checked(Some(&json!({"values":{"input.separate_players":false}}))).unwrap_err(),
            "unknown-setting"
        );
    }

    #[test]
    fn the_route_names_one_game() {
        let id = "a".repeat(64);
        assert_eq!(
            game_of(&format!("/mygs/v1/games/{id}/device-values")),
            Some(id.as_str())
        );
        assert!(!route(&format!("/mygs/v1/games/{id}/values")));
    }
}
