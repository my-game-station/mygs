//! `/mygs/v1/games/<id>/game-values`: the game's own values on this host that a paired
//! device may read and set, today only its controller type (`input.virtual_pad`). GET returns
//! each value resolved; PUT `{values:{key: value|null}}` checks every one against the
//! settings registry at `game` scope and writes them through `settings.set`'s path (null puts
//! Automatic back), so the owner's app and the running game follow at once. The reply is the
//! values after the change; a failure is a code, never the cause.
use super::Shared;
use super::settings_control::{self, GameRef, VIRTUAL_PAD};
use super::wire::WireReply;
use crate::feature::TrustedClient;
use mygs_library::settings_registry::{self as registry, Scope};
use serde_json::{Map, Value, json};
use std::sync::Arc;

const SUFFIX: &str = "/game-values";
/// The keys a paired device may set for a game on this host.
const KEYS: [&str; 1] = [VIRTUAL_PAD];

fn game_of(path: &str) -> Option<&str> {
    path.strip_prefix("/mygs/v1/games/")?.strip_suffix(SUFFIX)
}

pub fn route(path: &str) -> bool {
    game_of(path).is_some()
}

/// The checked changes of a PUT body, or the refusal code of the first that does not fit.
fn checked(body: Option<&Value>) -> Result<Vec<settings_control::PreparedWrite>, &'static str> {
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
        .map(|(key, value)| {
            if registry::find(key).is_some() && !KEYS.contains(&key.as_str()) {
                return Err("out-of-scope");
            }
            let write = settings_control::prepare_write(key, Scope::Game, true, value)?;
            write.check_device(false)?;
            Ok(write)
        })
        .collect()
}

/// Each key's value for `game`: stored and fitting, else the default.
async fn values(shared: &Arc<Shared>, game: GameRef) -> Map<String, Value> {
    let roots = settings_control::roots(shared);
    super::blocking(move || {
        let layers = settings_control::read_layers(&roots, Some(&game), false, None, &Map::new());
        KEYS.iter()
            .filter_map(|key| {
                let def = registry::find(key)?;
                Some(((*key).to_owned(), registry::resolve(def, &layers).value))
            })
            .collect()
    })
    .await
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
    if client.is_none() {
        return WireReply::error(403, "not-paired");
    }
    shared.library.ensure_loaded().await;
    let games = shared.library.0.lock().await.games();
    if !games.iter().any(|g| g.id == game) {
        return WireReply::error(404, "not-found");
    }
    let target = GameRef::new(&game, &games);
    match method {
        "GET" => {}
        "PUT" => {
            let writes = match checked(body) {
                Ok(writes) => writes,
                Err(code) => return WireReply::error(400, code),
            };
            for write in writes {
                // The cause is logged by `apply`; the device gets a code.
                if write.apply(shared, Some(&game), Some(target.clone())).await["ok"] != true {
                    return WireReply::error(500, "write-failed");
                }
            }
        }
        _ => return WireReply::error(405, "method-not-allowed"),
    }
    // What Automatic picks for this game when its list decides.
    let data = mygs_library::layout::data(&shared.options.library.data_home);
    let automatic = super::blocking(move || {
        games
            .iter()
            .find(|g| g.id == game)
            .and_then(|g| crate::controller_support::automatic(&data, g))
    })
    .await;
    let mut reply = json!({"values": values(shared, target).await});
    if let Some(kind) = automatic {
        reply["automatic_pad"] = json!(kind);
    }
    WireReply::json(200, &reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_put_sets_only_the_controller_type_at_game_scope() {
        for value in [
            json!("auto"),
            json!("xbox"),
            json!("dualsense"),
            Value::Null,
        ] {
            let body = json!({"values": {VIRTUAL_PAD: value}});
            assert_eq!(checked(Some(&body)).map(|w| w.len()), Ok(1), "{body}");
        }
        for (body, code) in [
            (json!({"values": {VIRTUAL_PAD: "plain"}}), "invalid-value"),
            (
                json!({"values": {"input.pad_mouse_hold": true}}),
                "out-of-scope",
            ),
            (json!({"values": {"hosting.port": 5000}}), "out-of-scope"),
            (json!({"values": {"nope": 1}}), "unknown-setting"),
            (json!({"values": {}}), "bad-body"),
            (json!({"values": {VIRTUAL_PAD: "xbox"}, "x": 1}), "bad-body"),
            (json!({VIRTUAL_PAD: "xbox"}), "bad-body"),
        ] {
            assert_eq!(checked(Some(&body)).err(), Some(code), "{body}");
        }
    }

    #[test]
    fn the_route_names_one_game() {
        let id = "a".repeat(64);
        assert_eq!(
            game_of(&format!("/mygs/v1/games/{id}/game-values")),
            Some(id.as_str())
        );
        assert!(!route(&format!("/mygs/v1/games/{id}/device-values")));
    }
}
