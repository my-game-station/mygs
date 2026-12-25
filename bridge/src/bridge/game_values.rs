//! A game's own stream values on this device: the host keeps them per game
//! (`settings.resolve`, source `game_on_device`), and a stream of that game uses them over the
//! general receiver values in desktop.json.
use mygs_library::settings_registry::{self as registry, Scope};
use serde_json::{Value, json};

const RECEIVER: &str = "mygs-desktop/desktop.json settings.receiver ";

/// Lays each resolved value the game keeps itself over its receiver field. Display values are
/// left out: the app sends this host's own display values for the game in `options`.
pub(super) fn apply_game_values(options: &mut Value, resolved: &Value) {
    let Some(values) = resolved.as_object() else {
        return;
    };
    for (key, entry) in values {
        if entry["source"] != "game_on_device" {
            continue;
        }
        let Some(def) = registry::find(key) else {
            continue;
        };
        let per_game = def
            .stores
            .iter()
            .any(|s| s.scope == Scope::GameOnDevice && s.location == registry::DEVICE_GAME);
        let field = def
            .stores
            .iter()
            .find(|s| s.scope == Scope::Device)
            .and_then(|s| s.location.strip_prefix(RECEIVER));
        let (Some(field), true) = (field, per_game) else {
            continue;
        };
        // `bitrateKbps / 1000`: the registry value is the field divided by the scale.
        let (field, value) = match field.split_once(" / ") {
            Some((field, scale)) => {
                let (Some(value), Ok(scale)) = (entry["value"].as_u64(), scale.parse::<u64>())
                else {
                    continue;
                };
                (field, json!(value * scale))
            }
            None => (field, entry["value"].clone()),
        };
        options[field] = value;
    }
}

/// The receiver options for this game use its saved values from the host when available.
pub(super) async fn with_game_values(options: &mut Value, p: &Value) {
    let Some(game) = p["gameId"].as_str() else {
        return;
    };
    match super::control(json!({"gameId": game}), "settings.resolve").await {
        Ok(reply) => apply_game_values(options, &reply["values"]),
        Err(error) => mygs_library::log::line(
            "launch",
            &format!(
                "game={} game values ignored: {error}",
                mygs_library::log::short_id(game)
            ),
        ),
    }
}
