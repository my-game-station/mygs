//! The overlay uses the same registry, display choices and receiver bindings as More.
use super::*;
use crate::i18n::setting_text;
use crate::state::game_panel::{choices, fields, stream};
use std::sync::LazyLock;

pub const PAD: &str = "input.virtual_pad";
static DEFINITIONS: LazyLock<Value> =
    LazyLock::new(mygs_library::settings_registry::definitions_json);
type Options = Vec<(Value, String)>;
#[derive(Debug, Clone)]
pub struct Row {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub value: Value,
    pub options: Options,
    pub reason: String,
    pub help: String,
    /// Whether this game has a value of its own; None for a row without a default to go back to.
    pub own: Option<bool>,
    pub item: Value,
}
impl Row {
    pub fn changed(&self) -> bool {
        self.own == Some(true)
    }
    pub fn selected(&self) -> Option<usize> {
        self.options.iter().position(|o| o.0 == self.value)
    }
    pub fn display(&self) -> String {
        if let Some(i) = self.selected() {
            return self.options[i].1.clone();
        }
        if self.item["id"].is_string() {
            return fields::display(&self.item);
        }
        if self.value.is_null() {
            return String::new();
        }
        if self.id == "display.resolution"
            && let Some((w, h)) = dimensions(&self.value)
        {
            return format!("{w} × {h}");
        }
        self.value
            .as_str()
            .map_or_else(|| self.value.to_string(), String::from)
    }
    pub fn write(&self, game: &str, next: Value) -> Write {
        if self.item["kind"] == "toggle_list" {
            let key = &self.item["id"];
            let held = fields::value(&self.item).as_array();
            let enabled = self.item["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|entry| {
                    let name = entry["id"].as_str()?;
                    let on = if self.id == format!("{}.{}", key.as_str()?, name) {
                        next == true
                    } else {
                        held.is_some_and(|v| v.contains(&entry["id"]))
                    };
                    on.then_some(name)
                })
                .collect::<Vec<_>>();
            Write {
                op: Op::Apply,
                args: json!({"hostId":"local","values":{(key.as_str().unwrap_or_default()):enabled}}),
            }
        } else if self.own.is_none() {
            Write {
                op: Op::Apply,
                args: json!({"hostId":"local","values":{(self.id.clone()):next}}),
            }
        } else {
            let auto = self.id == stream::AUTO;
            let key = if auto { stream::RATE } else { &self.id };
            let scope = if key == PAD { "game" } else { "game_on_device" };
            let value = if auto && !next.is_null() {
                json!(if next == true { 0 } else { 20 })
            } else {
                next
            };
            Write {
                op: Op::Set,
                args: json!({"key":key,"scope":scope,"gameId":game,"value":value}),
            }
        }
    }
}
#[derive(Default, Debug)]
pub struct Group {
    pub title: String,
    pub rows: Vec<Row>,
}
/// A registry setting's choices in `language`, each found as Settings finds it.
fn named(language: Language, id: &str, mut choices: Options) -> Options {
    for (value, label) in &mut choices {
        if *value == "current" {
            *label = t(language, "overlay.currentScreen");
            continue;
        }
        let value = value
            .as_str()
            .map_or_else(|| value.to_string(), String::from);
        *label = setting_text(language, &format!("{id}={value}"), label);
    }
    choices
}
fn dimensions(v: &Value) -> Option<(u32, u32)> {
    let (w, h) = v.as_str()?.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}
fn pixels(v: &Value) -> Option<u64> {
    let (w, h) = dimensions(v)?;
    Some(u64::from(w) * u64::from(h))
}
fn standard(row: &mut Row, s: &Value, screen: Option<&str>, language: Language) {
    let resolution = row.id == "display.resolution";
    let screen = json!(screen);
    if resolution && let Some(area) = pixels(&screen) {
        row.options.retain(|(v, _)| v != "current" && *v != screen);
        let i = row
            .options
            .iter()
            .position(|(v, _)| pixels(v).is_none_or(|n| n > area))
            .unwrap_or(row.options.len());
        let (w, h) = dimensions(&screen).unwrap();
        let size = size(language, format!("{w} × {h}"));
        let label = t_with(language, "overlay.thisScreen", &[("size", &size)]);
        row.options.insert(i, (json!("current"), label));
    }
    let allowed = s["values"].as_array().filter(|a| !a.is_empty());
    let min = s["min"].as_f64().unwrap_or(f64::MIN);
    let max = s["max"].as_f64().unwrap_or(f64::MAX);
    let within = |v: &Value| v.as_f64().is_none_or(|n| n >= min && n <= max);
    let permits = |v: &Value| {
        let v = if resolution && v == "current" {
            &screen
        } else {
            v
        };
        within(v) && allowed.is_none_or(|a| a.contains(v))
    };
    let game = |v: &Value| resolution && v == "auto";
    if s["level"] == "fixed" {
        row.value = s["values"][0].clone()
    } else if !permits(&row.value)
        && !game(&row.value)
        && !(row.id == "display.refresh_rate" && row.value.is_null())
    {
        if let Some(a) = allowed {
            let mut items: Vec<_> = a.iter().filter(|v| within(v)).collect();
            if resolution || row.value.is_number() {
                let rank = |v: &Value| pixels(v).or_else(|| v.as_u64()).unwrap_or(0);
                items.sort_by_key(|v| rank(v));
                let target = rank(if resolution && row.value == "current" {
                    &screen
                } else {
                    &row.value
                });
                row.value = items
                    .iter()
                    .rev()
                    .find(|v| rank(v) <= target)
                    .or(items.first())
                    .copied()
                    .cloned()
                    .unwrap_or_default();
            } else {
                row.value = items.first().copied().cloned().unwrap_or_default()
            }
        } else if let Some(n) = row.value.as_f64() {
            row.value = json!(if n < min { min } else { max } as i64)
        }
    }
    if resolution && screen.is_string() && row.value == screen {
        row.value = json!("current")
    }
    let editable = row
        .options
        .iter()
        .filter(|(v, _)| permits(v) && !game(v))
        .count()
        > usize::from(row.kind == "switch");
    if !row.id.starts_with("display.")
        || !editable
        || s["applier"] != "source"
        || s["level"] != "honoured"
        || s["live"] != "live"
    {
        let key = if s["live"] == "reconnect" {
            "overlay.onReconnect"
        } else {
            "overlay.afterRestart"
        };
        row.reason = t(language, key)
    }
    if s["level"] != "fixed" {
        row.options.retain(|(v, _)| permits(v) || game(v))
    }
}

impl Content {
    pub fn groups(&self, language: Language, screen: Option<&str>, resolution: &str) -> Vec<Group> {
        let defs = DEFINITIONS["definitions"].as_array().unwrap();
        let mut out = Vec::new();
        let mut shown = json!({});
        for (title, key) in [
            ("Display", "group.display"),
            ("Stream", "overlay.stream"),
            ("Sound", "overlay.sound"),
            ("Controls", "layout.controls"),
            ("Info", "overlay.info"),
            ("Advanced", "common.advanced"),
        ] {
            let mut group = Group {
                title: t(language, key),
                rows: vec![],
            };
            for def in defs {
                let Some(id) = def["key"].as_str() else {
                    continue;
                };
                if def["hidden"] == true || def["retire"].is_string() {
                    continue;
                }
                let support = &self.page["standard"][id];
                let display = title == "Display";
                if display {
                    if def["category"] != "display"
                        || !matches!(def["scope"].as_str(), Some("game" | "game_on_device"))
                        || support.is_null()
                        || support["level"] == "unsupported"
                        || def["visibleIf"]
                            .as_object()
                            .is_some_and(|m| m.iter().any(|(k, v)| shown[k] != *v))
                    {
                        continue;
                    }
                } else if id == PAD {
                    if title != "Controls" {
                        continue;
                    }
                } else if let Some(section) = stream::section(id) {
                    if title
                        != if def["advanced"] == true {
                            "Advanced"
                        } else {
                            section
                        }
                    {
                        continue;
                    }
                } else {
                    continue;
                }
                let resolved = &self.values[id];
                let changed =
                    resolved["source"] == if id == PAD { "game" } else { "game_on_device" };
                let mut row = Row {
                    id: id.into(),
                    label: setting_text(language, id, def["label"].as_str().unwrap_or_default()),
                    kind: def["kind"].as_str().unwrap_or_default().into(),
                    value: resolved.get("value").unwrap_or(&def["default"]).clone(),
                    options: named(language, id, choices(def)),
                    reason: String::new(),
                    help: match id {
                        "display.resolution" => resolution.into(),
                        _ if display || id == PAD => {
                            def["help"].as_str().unwrap_or_default().into()
                        }
                        _ => t(language, "overlay.afterRestart"),
                    },
                    own: (!display).then_some(changed),
                    item: Value::Null,
                };
                if display {
                    if id == "perf.low_latency"
                        && (resolved.is_null() || resolved["source"] == "default")
                        && support.get("default").is_some()
                    {
                        row.value = support["default"].clone()
                    }
                    standard(&mut row, support, screen, language);
                    if id.starts_with("perf.") && self.page["standard"]["perf.upscaler"].is_object()
                    {
                        let mut resolution = shown["display.resolution"].clone();
                        if resolution == "current" {
                            resolution = json!(screen)
                        }
                        performance(
                            language,
                            &mut row,
                            &self.values,
                            &self.page["standard"],
                            &resolution,
                        )
                    }
                    shown[id] = row.value.clone();
                }
                if id == PAD {
                    let auto = &resolved["automatic"];
                    let name = if auto == "switch_pro" {
                        Some("Switch Pro".into())
                    } else {
                        row.options
                            .iter()
                            .find(|o| o.0 != "auto" && o.0 == *auto)
                            .map(|o| o.1.clone())
                    };
                    if let Some(name) = name
                        && let Some(o) = row.options.iter_mut().find(|o| o.0 == "auto")
                    {
                        o.1 = format!("{} ({name})", o.1)
                    }
                    group.rows.insert(0, row);
                    continue;
                }
                if id == stream::RATE {
                    let automatic = row.value == 0;
                    group.rows.push(Row {
                        id: stream::AUTO.into(),
                        label: t(language, "overlay.autoBitrate"),
                        kind: "switch".into(),
                        value: json!(automatic),
                        options: vec![],
                        ..row.clone()
                    });
                    if automatic {
                        continue;
                    }
                }
                if id == "streaming.max_bitrate"
                    && self.values[stream::RATE]["value"]
                        .as_f64()
                        .is_some_and(|n| n != 0.)
                {
                    continue;
                }
                group.rows.push(row)
            }
            if !group.rows.is_empty() {
                out.push(group)
            }
        }
        out.extend(page_groups(language, &self.page));
        out
    }
}

pub fn page_groups(language: Language, page: &Value) -> Vec<Group> {
    let mut out = vec![];
    for section in page["sections"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["surface"] == "overlay")
    {
        let mut group = Group {
            title: section["title"].as_str().unwrap_or_default().into(),
            rows: vec![],
        };
        for item in fields::items(section) {
            let Some(kind) = item["kind"].as_str() else {
                continue;
            };
            let is_value = matches!(
                kind,
                "switch"
                    | "choice"
                    | "multi"
                    | "slider"
                    | "number"
                    | "text"
                    | "secret"
                    | "path"
                    | "list"
                    | "colour"
                    | "range"
                    | "toggle_list"
            );
            if !fields::visible(page, item) || kind == "progress" {
                continue;
            }
            let reason = if kind == "button" || is_value && item["restart"] != "live" {
                "overlay.afterRestart"
            } else {
                ""
            };
            let mut reason = item["disabled_reason"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(reason);
            if item["disabled"] == true && reason.is_empty() {
                reason = "overlay.unavailable"
            }
            let Some(id) = item["id"].as_str() else {
                continue;
            };
            let rows = &mut group.rows;
            let mut row = Row {
                id: id.into(),
                label: item["label"].as_str().unwrap_or_default().into(),
                kind: kind.into(),
                value: fields::value(item).clone(),
                options: fields::options(item),
                // The host's own reason is no key and stays as it is.
                reason: t(language, reason),
                help: item["help"].as_str().unwrap_or_default().into(),
                own: None,
                item: item.clone(),
            };
            match kind {
                "toggle_list" | "rows" => {
                    let list = if kind == "rows" { "rows" } else { "entries" };
                    let entries = item[list].as_array().filter(|a| !a.is_empty());
                    if let Some(entries) = entries {
                        for (n, entry) in entries.iter().enumerate() {
                            let mut child = row.clone();
                            child.label = entry["label"].as_str().unwrap_or_default().into();
                            child.help = entry["description"].as_str().unwrap_or_default().into();
                            if kind == "rows" {
                                child.id = format!("{id}.{n}");
                                child.kind = "info".into();
                                child.item =
                                    json!({"id":child.id,"kind":"info","text":entry["value"]});
                            } else if let Some(name) = entry["id"].as_str() {
                                child.id = format!("{id}.{name}");
                                child.kind = "switch".into();
                                child.value = json!(
                                    row.value
                                        .as_array()
                                        .is_some_and(|v| v.contains(&entry["id"]))
                                );
                            } else {
                                continue;
                            }
                            rows.push(child)
                        }
                    } else {
                        row.kind = "info".into();
                        row.item = json!({"id":id,"kind":"info","text":"None"});
                        rows.push(row)
                    }
                }
                _ => rows.push(row),
            }
        }
        if !group.rows.is_empty() {
            out.push(group)
        }
    }
    out
}

// Read-only source performance choices. Prefer the source's label and render
// sizes. Where it supplies no sizes, round each scaled edge to an even pixel.
fn quality(language: Language, p: f64, label: &str, screen: &Value, support: &Value) -> String {
    let mut text = if label.is_empty() {
        format!("{p}%")
    } else {
        format!("{label} · {p}%")
    };
    if let Some((w, h)) = dimensions(screen) {
        let target = f64::from(h) * p / 100.;
        let sizes = support["render_sizes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(dimensions);
        let distance = |y: u32| (f64::from(y) - target).abs();
        let scaled = |n: u32| ((f64::from(n) * p / 200.).round() * 2.) as u32;
        let (w, h) = sizes
            .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)).then(b.1.cmp(&a.1)))
            .unwrap_or_else(|| (scaled(w), scaled(h)));
        text.push_str(&format!(" ({})", size(language, format!("{w}x{h}"))));
    }
    text
}

fn performance(
    language: Language,
    row: &mut Row,
    values: &Value,
    standard: &Value,
    resolution: &Value,
) {
    let key = row.id.as_str();
    let s = &standard[key];
    let held = |key: &str| {
        values
            .get(key)
            .filter(|v| v["source"] != "default")
            .and_then(|v| v.get("value"))
    };
    if key == "perf.upscaling" {
        row.value = json!(held(key).and_then(Value::as_bool).unwrap_or_else(|| {
            held("perf.upscaler").is_some_and(|v| v.is_string() && v != "none")
                || s["default"] == true
        }));
        return;
    }
    let scale = key == "perf.render_scale";
    if !scale && key != "perf.upscaler" {
        return;
    }
    let listed = s["choices"].as_array().filter(|a| !a.is_empty());
    let values = s["values"].as_array().filter(|a| !a.is_empty());
    if let Some(items) = listed.or(values) {
        row.options = items
            .iter()
            .map(|item| {
                let v = item.get("value").unwrap_or(item);
                let label = item["label"].as_str().map(String::from).unwrap_or_else(|| {
                    if scale {
                        return String::new();
                    }
                    row.options.iter().find(|o| o.0 == *v).map_or_else(
                        || v.as_str().unwrap_or_default().to_owned(),
                        |o| o.1.clone(),
                    )
                });
                (v.clone(), label)
            })
            .collect();
    } else if scale {
        row.options
            .retain(|o| o.0.as_f64().is_some_and(|p| p < 100.))
    }
    if scale {
        for (value, label) in &mut row.options {
            if let Some(p) = value.as_f64() {
                *label = quality(language, p, label, resolution, s)
            }
        }
    } else {
        row.options.retain(|o| o.0 != "none")
    }
    let options: Vec<_> = row.options.iter().map(|o| o.0.clone()).collect();
    let index = if scale {
        options.len().saturating_sub(1) / 2
    } else {
        0
    };
    row.value = held(key)
        .filter(|v| options.contains(v) || scale && v.is_number() && **v != 100)
        .or_else(|| s.get("default"))
        .or_else(|| options.get(index))
        .cloned()
        .unwrap_or_default();
    if !options.is_empty() && !options.contains(&row.value) {
        row.value = options
            .iter()
            .rev()
            .find(|v| {
                v.as_f64()
                    .zip(row.value.as_f64())
                    .is_some_and(|(a, b)| a <= b)
            })
            .unwrap_or(&options[0])
            .clone()
    }
}
