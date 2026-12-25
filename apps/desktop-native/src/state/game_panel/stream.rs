//! Per-game receiver rows are the registry's desktop receiver bindings with client overrides.
use super::*;
use crate::i18n::{later, tr};
use std::sync::LazyLock;

struct Binding {
    key: String,
    field: String,
    scale: u64,
    definition: Value,
    section: &'static str,
}
fn binding(def: &Value) -> Option<Binding> {
    let stores = def["stores"].as_array()?;
    if def["scope"] != "game_on_device"
        || !stores.iter().any(|s| {
            s["scope"] == "game_on_device"
                && s["location"]
                    .as_str()
                    .is_some_and(|path| path.starts_with("<profile>/clients/"))
        })
    {
        return None;
    }
    let name = stores
        .iter()
        .filter(|s| s["scope"] == "device")
        .find_map(|s| {
            s["location"]
                .as_str()?
                .strip_prefix("mygs-desktop/desktop.json settings.receiver ")
        })?;
    let (field, scale) = name.split_once(" / ").unwrap_or((name, "1"));
    let key = def["key"].as_str()?;
    let section = match def["group"].as_str() {
        _ if def["advanced"] == true => later("Stream"),
        _ if key == "streaming.stats_overlay" => later("Info"),
        Some("audio") => later("Sound"),
        Some("controller") => later("Controls"),
        _ => later("Stream"),
    };
    Some(Binding {
        key: key.into(),
        field: field.into(),
        scale: scale.parse().ok()?,
        definition: def.clone(),
        section,
    })
}
static STREAM: LazyLock<Vec<Binding>> = LazyLock::new(|| {
    mygs_library::settings_registry::definitions_json()["definitions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(binding)
        .collect()
});

pub(super) fn add_values(values: &mut Value, receiver: &Value) {
    for b in STREAM.iter() {
        let raw = &receiver[&b.field];
        values[&b.key] = if raw.is_null() {
            b.definition["default"].clone()
        } else if b.scale == 1 {
            raw.clone()
        } else if let Some(n) = raw.as_u64().filter(|n| n % b.scale == 0) {
            json!(n / b.scale)
        } else {
            json!(raw.as_f64().unwrap_or_default() / b.scale as f64)
        }
    }
}

pub const AUTO: &str = "auto-bitrate";
pub const RATE: &str = "streaming.bitrate";

/// The group a setting stands in. It is compared too: `tr` is for the one who shows it.
pub fn section(key: &str) -> Option<&'static str> {
    if key == AUTO {
        return Some(later("Stream"));
    }
    STREAM.iter().find(|b| b.key == key).map(|b| b.section)
}
impl Panel {
    pub(super) fn add_stream(&mut self) {
        for b in STREAM.iter() {
            self.definitions.insert(b.key.clone(), b.definition.clone());
        }
        self.definitions.insert(AUTO.into(),json!({"key":AUTO,"label":tr("Automatic bitrate"),"kind":"switch","default":true,"scope":"game_on_device"}));
    }
    pub(super) fn automatic(&self) -> bool {
        self.values
            .get(RATE)
            .is_none_or(|v| v["value"].as_f64() == Some(0.))
    }
    pub(super) fn keys(&self) -> Vec<&'static str> {
        let mut keys = match self.tab {
            Tab::Advanced => vec![
                "compatibility.environment_variables",
                "input.reserve_controllers",
                "input.pad_mouse_hold",
            ],
            Tab::Compatibility => {
                return vec!["compatibility.runtime", "compatibility.launch_arguments"];
            }
            Tab::Display => DISPLAY_KEYS.to_vec(),
            _ => return vec![],
        };
        for group in ["Stream", "Sound", "Controls", "Info"] {
            if group == "Controls" && self.tab == Tab::Display {
                keys.push("input.virtual_pad");
                if self.layouts["layouts"].is_array() {
                    keys.push("game.layout")
                }
            }
            for b in STREAM.iter().filter(|b| {
                b.section == group
                    && (b.definition["advanced"] == true) == (self.tab == Tab::Advanced)
            }) {
                if b.key == RATE {
                    keys.push(AUTO);
                    if self.automatic() {
                        continue;
                    }
                }
                if b.key == "streaming.max_bitrate" && !self.automatic() {
                    continue;
                }
                keys.push(&b.key)
            }
        }
        keys
    }

    pub fn apply_play(&self, play: &mut Value) {
        let Some(fields) = play.as_object_mut() else {
            return;
        };
        for b in STREAM.iter() {
            let Some(v) = self.values.get(&b.key) else {
                continue;
            };
            if v["source"] == "game_on_device" {
                let value = if b.scale == 1 {
                    v["value"].clone()
                } else {
                    json!((v["value"].as_f64().unwrap_or_default() * b.scale as f64).round() as u64)
                };
                fields.insert(b.field.clone(), value);
            } else {
                fields.remove(&b.field);
            }
        }
        for (key, field) in [
            ("fps", "fps"),
            ("refresh_rate", "refreshRate"),
            ("hide_cursor", "hideCursor"),
            ("aspect", "aspect"),
            ("windowed", "windowed"),
            ("hdr", "hdr"),
            ("vrr", "vrr"),
        ] {
            if let Some(v) = self.values.get(&format!("display.{key}")) {
                if v["source"] == "game_on_device" {
                    fields.insert(field.into(), v["value"].clone());
                } else {
                    fields.remove(field);
                }
            }
        }
        if let Some(resolution) = self.values.get("display.resolution") {
            fields.remove("width");
            fields.remove("height");
            if resolution["source"] == "game_on_device"
                && let Some((w, h)) = resolution["value"].as_str().and_then(|s| s.split_once('x'))
                && let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>())
            {
                fields.insert("width".into(), json!(w));
                fields.insert("height".into(), json!(h));
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn game_stream_settings() {
        let game = Game {
            id: "g".into(),
            host_id: "local".into(),
            source: "local".into(),
            online: true,
            title: "G".into(),
            raw: json!({}),
        };
        let (mut p, _) = Panel::open(&game, &Value::Null);
        p.reply(
            PanelThen::Definitions,
            Ok(json!({"definitions":[]})),
            &Value::Null,
        );
        let keys = p.keys();
        for group in ["Stream", "Sound", "Controls", "Info"] {
            assert!(keys.iter().any(|k| section(k) == Some(group)))
        }
        assert!(
            keys.contains(&AUTO)
                && keys.contains(&"streaming.max_bitrate")
                && !keys.contains(&RATE)
        );
        assert_eq!(p.step(AUTO, 1).unwrap().2["value"], 20);
        assert_eq!(device_values(&json!({"bitrateKbps":20000}))[RATE], 20);
        let fec = "streaming.fec";
        assert!(!keys.contains(&fec));
        p.tab = Tab::Advanced;
        assert!(p.keys().contains(&fec));
        assert_eq!(
            p.step(fec, 1).unwrap().2,
            json!({"key":fec,"scope":"game_on_device","gameId":"g","value":"on"})
        );
        p.values
            .insert(fec.into(), json!({"value":"on","source":"game_on_device"}));
        assert_eq!(p.reset(fec).unwrap().2["value"], Value::Null);
        p.tab = Tab::Display;
        p.values
            .insert(RATE.into(), json!({"value":20,"source":"game_on_device"}));
        assert!(!p.keys().contains(&"streaming.max_bitrate") && p.keys().contains(&RATE));
        assert_eq!(p.step(AUTO, 1).unwrap().2["value"], 0);
        let mut play = json!({});
        p.values.insert(
            "display.resolution".into(),
            json!({"value":"1280x720","source":"game_on_device"}),
        );
        p.apply_play(&mut play);
        assert_eq!(play["width"], 1280);
        assert_eq!(play["bitrateKbps"], 20000);
    }
}
