//! MyGS's own Settings as page descriptions (host-described UI, stage 1). Pure: the host
//! passes the resolved values (`settings.resolve` rows), the run-time choices of `values_from`
//! settings and, for a phone or TV, the device's facts; the same code builds the generated
//! fixtures and the parity tests. Writes are checked here against the page that was served.
use crate::settings_registry::{
    self as registry, Choice as RegistryChoice, Definition, Kind as RegistryKind, Scope,
};
use mygs_page::i18n::{Locale, text};
use mygs_page::reach::{self, RemoteViewer};
use mygs_page::{
    Choice, Description, Fact, Item, Kind, Reach, Section, Stop, Surface, TextFormat, ValueFrom,
    VisibleIf, revision,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// The app a page is drawn for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Form {
    Desktop,
    Phone,
    Tv,
}

impl Form {
    /// The `default_for` platform: `desktop`, `phone` or `tv` (the last two fall back to `android`).
    pub fn platform(self) -> &'static str {
        match self {
            Form::Desktop => "desktop",
            Form::Phone => "phone",
            Form::Tv => "tv",
        }
    }
}

/// What a phone or TV reports about itself; the desktop sends none. Only filters choices and
/// fills its own fact lines.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceFacts {
    /// The most frames a second the decoder shows.
    pub max_fps: Option<u32>,
    /// The screen's width and height.
    pub screen: Option<(u32, u32)>,
    /// Codecs the decoder plays (`h264`, `hevc`, `av1`); empty is unknown: all.
    pub codecs: Vec<String>,
    pub chroma444: bool,
    pub hdr: bool,
    /// Why HDR is not available, as the device words it.
    pub hdr_unavailable: Option<String>,
    /// The screen's refresh modes in Hz (the phone's frame rates).
    pub refresh_rates: Vec<f32>,
    /// MyGS Launcher flavor of the TV app: no Library layout row.
    pub launcher: bool,
    /// The codec the last stream played on Automatic ("Auto (HEVC)").
    pub last_codec: Option<String>,
}

impl DeviceFacts {
    fn known(&self) -> bool {
        self.screen.is_some() || self.max_fps.is_some() || !self.codecs.is_empty()
    }
}

/// Settings the desktop shows read-only in stage 1 (their choices are not listed there yet).
const DESKTOP_READ_ONLY: [&str; 3] = ["language", "hosting.adapter", "hosting.local_audio_sink"];

/// The pages of `form`, in order.
pub fn pages(form: Form) -> Vec<&'static str> {
    match layout(form) {
        Some(layout) => layout.iter().map(|(page, _)| *page).collect(),
        None => registry::DESKTOP_PAGES.to_vec(),
    }
}

fn layout(form: Form) -> Option<registry::Layout> {
    match form {
        Form::Desktop => None,
        Form::Phone => Some(registry::PHONE),
        Form::Tv => Some(registry::TV),
    }
}

/// The page's groups: each group id with its definitions in drawing order.
fn groups(page: &str, form: Form) -> Option<Vec<(&'static str, Vec<&'static Definition>)>> {
    let find = |key: &str| registry::find(key).expect("a placed key is defined");
    if let Some(layout) = layout(form) {
        let (_, groups) = layout.iter().find(|(id, _)| *id == page)?;
        return Some(
            groups
                .iter()
                .map(|(group, keys)| (*group, keys.iter().map(|k| find(k)).collect()))
                .collect(),
        );
    }
    if !registry::DESKTOP_PAGES.contains(&page) {
        return None;
    }
    let mut out: Vec<(&'static str, Vec<&'static Definition>)> = Vec::new();
    for def in registry::definitions()
        .iter()
        .filter(|d| d.category == page && d.forms.contains(&Form::Desktop))
    {
        match out.iter_mut().find(|(g, _)| *g == def.group) {
            Some((_, defs)) => defs.push(def),
            None => out.push((def.group.as_str(), vec![def])),
        }
    }
    Some(out)
}

/// One Settings page for `form`: a section per group, an item per row. `values` are the
/// `settings.resolve` rows (`{key: {value, source}}`); `options` the run-time choices of
/// `values_from` settings. `None` for a page `form` does not have.
pub fn describe(
    page: &str,
    form: Form,
    facts: &DeviceFacts,
    values: &Map<String, Value>,
    options: &BTreeMap<String, Vec<RegistryChoice>>,
) -> Option<Description> {
    let sections = groups(page, form)?
        .into_iter()
        .filter_map(|(group, defs)| {
            let items: Vec<Item> = defs
                .into_iter()
                .filter_map(|def| item(def, page, form, facts, values, options))
                .collect();
            (!items.is_empty()).then(|| Section {
                id: format!("{page}-{group}"),
                surface: Surface::Panel,
                tab: None,
                title: Some(english(&format!("group.{group}")).unwrap_or(group).into()),
                icon: None,
                translations: BTreeMap::new(),
                items,
                revision: String::new(),
            })
        })
        .collect();
    let mut d = Description {
        sections,
        ..Description::default()
    };
    reach::settle(&mut d);
    revision::stamp(&mut d);
    Some(d)
}

fn english(key: &str) -> Option<&'static str> {
    text(Locale::English, key)
}

/// A choice's value on a page: the string itself, else its JSON text (`60`, `false`, `null`).
pub fn option_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Where Settings writes this definition: this device first, else the host.
fn settings_scope(def: &Definition) -> Scope {
    if def.stored_at(Scope::Device) {
        Scope::Device
    } else {
        Scope::Host
    }
}

/// A value exactly as the definition keeps it in Settings (never a game-only choice), or one of
/// a form's own choices.
fn fits(def: &Definition, value: &Value) -> bool {
    (def.check(value).as_ref() == Some(value) && !def.game_values.iter().any(|c| c.value == *value))
        || def
            .form_values
            .iter()
            .any(|f| f.values.iter().any(|c| c.value == *value))
}

/// The value a row shows in a page's own terms: a choice's option text, else the value.
fn shown(def: &Definition, value: &Value) -> Value {
    if def.kind == RegistryKind::Choice {
        Value::String(option_value(value))
    } else {
        value.clone()
    }
}

fn from(source: &Value) -> ValueFrom {
    match source.as_str() {
        Some("game_on_device") => ValueFrom::GameOnDevice,
        Some("device") => ValueFrom::Device,
        Some("game") => ValueFrom::Game,
        Some("host") => ValueFrom::Machine,
        _ => ValueFrom::Default,
    }
}

/// Visibility rules the registry's one-pair `visible_if` cannot say (a negation).
fn visible_if(def: &Definition, page: &str, form: Form) -> Option<VisibleIf> {
    let negated = match def.key.as_str() {
        "streaming.bitrate" => Some(("streaming.bitrate", json!(0), true)),
        "streaming.max_bitrate" => Some(("streaming.bitrate", json!(0), false)),
        "input.haptic_strength" => Some(("input.haptics", json!("off"), true)),
        _ => None,
    };
    // The desktop's Picture page shows its rows whatever their visible_if (stage 1 keeps it).
    if form == Form::Desktop && page == "display" {
        return None;
    }
    let (key, equals, not) = negated.or_else(|| {
        let (key, equals) = def.visible_if.iter().next()?;
        Some((key.as_str(), equals.clone(), false))
    })?;
    let target = registry::find(key)?;
    Some(VisibleIf {
        key: key.into(),
        equals: shown(target, &equals),
        not,
    })
}

fn device_word(form: Form) -> &'static str {
    if form == Form::Tv { "TV" } else { "phone" }
}

/// The choices a row offers on `form`, trimmed to the device's facts.
fn choices(
    def: &Definition,
    form: Form,
    facts: &DeviceFacts,
    options: &BTreeMap<String, Vec<RegistryChoice>>,
) -> Vec<RegistryChoice> {
    let read_only = form == Form::Desktop && DESKTOP_READ_ONLY.contains(&def.key.as_str());
    let mut list = def.values_on(form).to_vec();
    if def.values_from.is_some() && !read_only {
        list.extend(options.get(&def.key).into_iter().flatten().cloned());
    }
    if form == Form::Desktop {
        return list;
    }
    let rate = |c: &RegistryChoice| c.value.as_i64().unwrap_or_default();
    match def.key.as_str() {
        "display.resolution" => {
            let Some((w, h)) = facts.screen else {
                list.push(RegistryChoice {
                    value: json!("current"),
                    label: "Current screen".into(),
                });
                return list;
            };
            let height = |c: &RegistryChoice| {
                c.value
                    .as_str()
                    .and_then(|t| t.split_once('x'))
                    .and_then(|(_, h)| h.parse::<u32>().ok())
            };
            list.retain(|c| height(c).is_some_and(|ch| ch < h));
            list.push(RegistryChoice {
                value: json!("current"),
                label: format!("{w} × {h} (current screen)"),
            });
        }
        "display.fps" if form == Form::Tv => {
            list.retain(|c| rate(c) <= 60 || facts.max_fps.unwrap_or(0) >= 120);
        }
        "display.fps" => list.retain(|c| {
            let r = rate(c);
            r <= 0
                || r == 30
                || r == 60
                || (facts.max_fps.unwrap_or(0) as i64 >= r
                    && facts
                        .refresh_rates
                        .iter()
                        .any(|hz| (hz - r as f32).abs() <= 1.0))
        }),
        "streaming.video_codec" => {
            list.retain(|c| {
                c.value == "auto"
                    || facts.codecs.is_empty()
                    || facts.codecs.contains(&option_value(&c.value))
            });
            let last = facts.last_codec.as_deref().filter(|c| *c != "auto");
            let named = last.and_then(|l| def.values.iter().find(|c| c.value == l));
            if let (Some(auto), Some(named)) = (list.iter_mut().find(|c| c.value == "auto"), named)
            {
                auto.label = format!("Auto ({})", named.label);
            }
        }
        _ => {}
    }
    list
}

/// The device's own fact lines of a row (Android's information column).
fn device_facts(def: &Definition, form: Form, facts: &DeviceFacts, value: &Value) -> Vec<Fact> {
    if form == Form::Desktop {
        return Vec::new();
    }
    let this = format!("This {}", device_word(form));
    let line = |label: &str, value: String| Fact {
        label: label.into(),
        value,
    };
    match def.key.as_str() {
        "display.resolution" => facts
            .screen
            .map(|(w, h)| line(&this, format!("{w} × {h}")))
            .into_iter()
            .collect(),
        "display.fps" => {
            let top = facts.refresh_rates.iter().copied().reduce(f32::max);
            let up_to = match (form, facts.max_fps, top) {
                (Form::Phone, Some(fps), Some(hz)) => Some(fps.min(hz.round() as u32)),
                (_, fps, _) => fps,
            };
            up_to
                .map(|n| line(&this, format!("Up to {n}")))
                .into_iter()
                .collect()
        }
        "display.hdr" if facts.known() => {
            let note = facts.hdr_unavailable.as_deref().filter(|t| {
                !t.is_empty() && t.chars().count() <= 80 && !t.chars().any(char::is_control)
            });
            let text = if facts.hdr {
                "HDR10"
            } else {
                note.unwrap_or("No HDR")
            };
            vec![line(&this, text.into())]
        }
        "streaming.video_codec" if !facts.codecs.is_empty() => {
            let names: Vec<String> = facts
                .codecs
                .iter()
                .map(|c| {
                    def.values
                        .iter()
                        .find(|v| v.value == c.as_str())
                        .map_or_else(|| c.clone(), |v| v.label.clone())
                })
                .collect();
            vec![line(&this, names.join(", "))]
        }
        "streaming.latency" => {
            let latency = value.as_str().unwrap_or_default();
            // Android's audio cushion per Latency choice (`LatencyProfile`); unknown is Balanced.
            let (base, max) = match latency {
                "low" => (15, 50),
                "quality" => (40, 120),
                _ => (20, 80),
            };
            vec![
                line("Sound held", format!("{base} to {max} ms")),
                line(
                    "Late packet window",
                    format!("{} ms", registry::late_window_ms(latency)),
                ),
            ]
        }
        _ => Vec::new(),
    }
}

/// The value a row shows, and where it came from. A stored value that does not fit reads as
/// the default. One the list does not name stays visible on the desktop; a phone or TV reads
/// it as its apps do today (`ClientSettings`).
fn resolved(
    def: &Definition,
    form: Form,
    facts: &DeviceFacts,
    values: &Map<String, Value>,
    offered: &mut Vec<RegistryChoice>,
) -> (Value, ValueFrom) {
    let default = def.default_for(form.platform()).clone();
    let (value, source) = match values.get(&def.key) {
        Some(row) if !row["value"].is_null() && fits(def, &row["value"]) => {
            (row["value"].clone(), from(&row["source"]))
        }
        _ => (default.clone(), ValueFrom::Default),
    };
    if def.kind != RegistryKind::Choice || offered.iter().any(|c| c.value == value) {
        return (value, source);
    }
    let keep = |offered: &mut Vec<RegistryChoice>| {
        offered.push(RegistryChoice {
            value: value.clone(),
            label: value
                .as_str()
                .map_or_else(|| value.to_string(), |s| s.replace('x', " × ")),
        });
    };
    if form == Form::Desktop {
        if !value.is_null() {
            keep(offered);
        }
        return (value, source);
    }
    let offered_value = |pick: &dyn Fn(&RegistryChoice) -> bool| {
        offered
            .iter()
            .rev()
            .find(|c| pick(c))
            .map(|c| c.value.clone())
    };
    let fallback = match def.key.as_str() {
        "display.fps" => {
            let rate = value.as_i64().unwrap_or_default();
            // A typed rate the decoder reaches stays (`ClientSettings.typed`).
            if (30..=240).contains(&rate)
                && ![30, 60, 90, 120].contains(&rate)
                && facts.max_fps.is_some_and(|m| rate <= i64::from(m))
            {
                keep(offered);
                return (value, source);
            }
            let most = (form == Form::Phone && rate > 60)
                .then(|| offered_value(&|c| c.value.as_i64().is_some_and(|v| v > 0 && v <= rate)))
                .flatten();
            most.unwrap_or(json!(60))
        }
        "display.resolution" => offered_value(&|c| c.value == "current")
            .or_else(|| offered.last().map(|c| c.value.clone()))
            .unwrap_or(default),
        _ => default,
    };
    (fallback, ValueFrom::Default)
}

fn item(
    def: &'static Definition,
    page: &str,
    form: Form,
    facts: &DeviceFacts,
    values: &Map<String, Value>,
    options: &BTreeMap<String, Vec<RegistryChoice>>,
) -> Option<Item> {
    let android = form != Form::Desktop;
    if android
        && ((def.key == "streaming.chroma" && !facts.chroma444)
            || (def.key == "appearance.library_layout" && form == Form::Tv && facts.launcher))
    {
        return None;
    }
    let place = def.places.iter().find(|p| p.form == form);
    let (label_key, help_key) = match place {
        Some(p) => (p.label.clone(), p.help.clone()),
        None => (
            Some(format!("{}@desktop", def.key)),
            Some(format!("{}.help", def.key)),
        ),
    };
    let label = label_key
        .as_deref()
        .and_then(english)
        .map_or_else(|| def.label.clone(), str::to_owned);
    let help = help_key.as_deref().and_then(english).map(str::to_owned);
    let mut offered = choices(def, form, facts, options);
    let (value, from) = resolved(def, form, facts, values, &mut offered);
    let range = def.range.unwrap_or(registry::Range {
        min: 0,
        max: 0,
        step: 1,
    });
    let kind = match def.kind {
        RegistryKind::Switch => Kind::Switch,
        RegistryKind::Choice => Kind::Choice {
            options: offered
                .iter()
                .map(|c| Choice {
                    value: option_value(&c.value),
                    label: c.label.clone(),
                    ..Choice::default()
                })
                .collect(),
            presentation: def.presentation.map(|p| match p {
                registry::Presentation::List => mygs_page::Presentation::List,
                registry::Presentation::Stepper => mygs_page::Presentation::Stepper,
                registry::Presentation::Segmented => mygs_page::Presentation::Segmented,
            }),
        },
        RegistryKind::Stepper => {
            // Android's fixed bitrate has no 0 stop: its Automatic bitrate switch owns 0.
            let fixed = android && def.key == "streaming.bitrate";
            let stops: Vec<Stop> = def
                .steps
                .iter()
                .filter(|s| !fixed || **s > 0)
                .map(|s| Stop {
                    value: *s,
                    label: (*s == 0 && def.key == "streaming.bitrate").then(|| "Automatic".into()),
                })
                .collect();
            Kind::Slider {
                min: if fixed {
                    stops.first().map_or(range.min, |s| s.value)
                } else {
                    range.min
                },
                max: range.max,
                step: Some(range.step),
                unit: def.unit.clone(),
                stops,
            }
        }
        RegistryKind::Number | RegistryKind::Port => Kind::Number {
            min: def.range.map(|r| r.min),
            max: def.range.map(|r| r.max),
            step: (def.kind == RegistryKind::Number).then_some(range.step),
            unit: def.unit.clone(),
            stops: Vec::new(),
        },
        RegistryKind::Text => Kind::Text {
            max_len: def.max_len.and_then(|n| u32::try_from(n).ok()),
            format: def.command_like.then_some(TextFormat::Command),
            nullable: def.default.is_null(),
            null_label: None,
        },
        // Paths, lists and colours have no Settings row in stage 1.
        _ => return None,
    };
    let scope = settings_scope(def);
    let read_only = form == Form::Desktop && DESKTOP_READ_ONLY.contains(&def.key.as_str());
    Some(Item {
        id: def.key.clone(),
        label,
        help,
        icon: None,
        visible_if: visible_if(def, page, form),
        disabled_reason: read_only
            .then(|| english("settings.read_only").unwrap_or("Read only").into()),
        translations: BTreeMap::new(),
        scope: Some(match scope {
            Scope::Host => mygs_page::Scope::Machine,
            _ => mygs_page::Scope::Device,
        }),
        restart: def.restart,
        default: shown(def, def.default_for(form.platform())),
        facts: device_facts(def, form, facts, &value),
        value: shown(def, &value),
        from: Some(from),
        remote: false,
        job_id: None,
        reach: Some(if scope == Scope::Host {
            Reach::Host
        } else {
            Reach::Anywhere
        }),
        locked: None,
        no_reset: false,
        advanced: def.advanced,
        kind,
    })
}

/// The registry value an answer names: one of the item's options decoded to its registry
/// value, or the answer itself for other kinds.
fn decode(def: &Definition, item: &Item, value: &Value) -> Option<Value> {
    let Kind::Choice { .. } = &item.kind else {
        return mygs_page::value::holds(item, value).then(|| value.clone());
    };
    let text = value.as_str()?;
    let listed = def
        .values
        .iter()
        .chain(def.form_values.iter().flat_map(|f| &f.values))
        .find(|c| option_value(&c.value) == text);
    if let Some(choice) = listed {
        return Some(choice.value.clone());
    }
    // A run-time or kept stored choice: the text itself, else its JSON.
    let plain = Value::String(text.into());
    if fits(def, &plain) {
        return Some(plain);
    }
    serde_json::from_str(text).ok().filter(|v| fits(def, v))
}

/// Checks one write against the page it was served on and the viewer (`None` is the local
/// owner). Returns the definition and the value to store, or a code: `page-stale`,
/// `item-unknown`, `owner-only` or `value-invalid`. A remote viewer never writes a host
/// setting, whatever the page says.
pub fn checked_write(
    page: &Description,
    section: &str,
    revision: &str,
    id: &str,
    value: &Value,
    viewer: Option<&RemoteViewer>,
) -> Result<(&'static Definition, Value), &'static str> {
    let section = page
        .sections
        .iter()
        .find(|s| s.id == section)
        .ok_or("item-unknown")?;
    if section.revision != revision {
        return Err("page-stale");
    }
    let item = section
        .items
        .iter()
        .find(|i| i.id == id)
        .ok_or("item-unknown")?;
    let def = registry::find(id).ok_or("item-unknown")?;
    let scope = settings_scope(def);
    let reach = item.reach.unwrap_or(Reach::Host);
    if item.locked.is_some()
        || !reach::allows(reach, viewer)
        || (viewer.is_some() && scope == Scope::Host)
    {
        return Err("owner-only");
    }
    if item.disabled_reason.is_some() {
        return Err("value-invalid");
    }
    if let (Kind::Choice { options, .. }, Some(text)) = (&item.kind, value.as_str()) {
        let option = options
            .iter()
            .find(|o| o.value == text)
            .ok_or("value-invalid")?;
        if option.locked || !reach::allows(option.reach.unwrap_or(reach).max(reach), viewer) {
            return Err("owner-only");
        }
    }
    let typed = decode(def, item, value).ok_or("value-invalid")?;
    match registry::check_write(id, scope, false, &typed) {
        Ok((def, stored)) => Ok((def, stored)),
        // A form's own choice (Display refresh) is not a registry value but was offered.
        Err(registry::Refusal::InvalidValue) if fits(def, &typed) => Ok((def, typed)),
        Err(_) => Err("value-invalid"),
    }
}

#[cfg(test)]
mod tests;
