//! The game panel (`views/game-panel/GamePanelTabs.svelte`, `gamePanel.ts`):
//! per-game values from the host settings registry (`settings.resolve`) with the scope they
//! came from, written with `settings.set` at the game's own scope; Default or Changed for
//! this game on each row and Reset; the installation's actions with Hide or Show; About.
use crate::i18n::{self, later, tr};
use crate::state::game_page::Caps;
use crate::state::titles::{self, Game};
use serde_json::{Value, json};
use std::collections::HashMap;

mod cloud;
pub mod controller;
pub mod environment;
pub mod fields;
pub mod installer;
pub mod live;
pub mod maintenance;
pub mod native_saves;
pub mod source;
pub mod stream;
pub mod writes;

const DISPLAY_KEYS: &[&str] = &[
    "display.resolution",
    "display.fps",
    "display.refresh_rate",
    "display.vrr",
    "display.hdr",
    "display.aspect",
    "display.windowed",
    "display.hide_cursor",
    "perf.upscaling",
    "perf.upscaler",
    "perf.render_scale",
    "perf.low_latency",
    "perf.frame_generation",
    "display.frame_generation_multiplier",
    "display.game_fps_multiple",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Display,
    Mods,
    Compatibility,
    Saves,
    Source,
    Maintenance,
    Advanced,
    About,
}
impl Tab {
    pub const ALL: [Tab; 8] = [
        Self::Display,
        Self::Mods,
        Self::Compatibility,
        Self::Saves,
        Self::Source,
        Self::Maintenance,
        Self::Advanced,
        Self::About,
    ];
    /// Its key and the host's sections are told by it: `tr` is for the one who shows it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Display => later("Display"),
            Self::Mods => later("Mods"),
            Self::Compatibility => later("Compatibility"),
            Self::Saves => later("Saves"),
            Self::Source => later("Source"),
            Self::Maintenance => later("Maintenance"),
            Self::Advanced => later("Advanced"),
            Self::About => later("About"),
        }
    }
    pub fn icon(self) -> &'static str {
        match self {
            Self::Display => "monitor",
            Self::Mods => "blocks",
            Self::Compatibility => "puzzle",
            Self::Saves => "save",
            Self::Source => "gamepad-2",
            Self::Maintenance => "wrench",
            Self::Advanced => "sliders-horizontal",
            Self::About => "info",
        }
    }
    pub fn key(self) -> String {
        format!("panel:tab:{}", self.label().to_lowercase())
    }
}

/// What a panel reply is for.
#[derive(Clone, Debug, PartialEq)]
pub enum PanelThen {
    Maintenance(u64, maintenance::Op),
    Live(live::Edit),
    Environment(environment::Op),
    Controller(controller::Op),
    Definitions,
    Page,
    SourceWrite(u64),
    Pending(writes::Ticket),
    SourceReload(u64),
    SourceAction {
        item: String,
        label: String,
        job: bool,
    },
    Progress,
    CloudLibrary,
    CloudPending,
    NativeSaves(native_saves::Op),
    Backups,
    Local,
    Layouts,
    RemotePad,
    Restore,
    Values,
    /// `settings.set` of this key.
    Set(String),
}

/// One setting row.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingRow {
    pub key: String,
    pub label: String,
    pub value: String,
    pub changed: bool,
}

/// One action row of Maintenance: the job (`update`, `verify`, `repair`) or `hide`/`show`.
#[derive(Clone, Debug, PartialEq)]
pub struct ActionRow {
    pub id: &'static str,
    pub label: &'static str,
}

/// One section of About.
#[derive(Clone, Debug, PartialEq)]
pub struct AboutSection {
    pub title: &'static str,
    /// Each name in English: `tr` where it is shown.
    pub rows: Vec<(&'static str, String)>,
}

#[derive(Default)]
pub struct CopyDraft {
    pub source: String,
    pub location: String,
    pub busy: bool,
    pub error: Option<&'static str>,
}

pub struct Panel {
    pub copy: Option<CopyDraft>,
    pub maintenance: maintenance::Maintenance,
    pub field: Option<fields::Draft>,
    pub running: bool,
    pub environment: environment::Environment,
    /// Last painted position and pending focus reveal in the current tab.
    pub offset: f32,
    pub reveal: Option<crate::ui::scroll::Scroll>,
    pub drag: Option<String>,
    pub editor: Option<controller::Editor>,
    pub instance: u64,
    pub return_focus: Option<String>,
    pub initial: bool,
    pub editors: HashMap<String, iced::widget::text_editor::Content>,
    pub dirty: HashMap<String, u64>,
    /// How many answers each saved setting waits for. It stays, at none, until the values are
    /// read back.
    saving: HashMap<String, u32>,
    pub host: String,
    pub own: bool,
    pub native: bool,
    pub page: Value,
    pub writes: writes::Writes,
    pub source_epoch: std::cell::Cell<u64>,
    pub progress: Value,
    pub cloud: cloud::Cloud,
    pub native_saves: native_saves::Migration,
    pub backups: Vec<Value>,
    pub layouts: Value,
    pub restoring: Option<Value>,
    pub busy: bool,
    remote_pad: Option<Value>,
    /// The game's key (`<hostId>:<id>`) and id.
    pub game: String,
    pub game_id: String,
    pub tab: Tab,
    pub definitions: HashMap<String, Value>,
    /// `{value, source}` by key.
    pub values: HashMap<String, Value>,
    pub error: Option<String>,
}

/// This device's own display values for `settings.resolve` (`deviceValues`), from the
/// receiver profile.
pub fn device_values(receiver: &Value) -> Value {
    let or = |field: &str, fallback: Value| match &receiver[field] {
        Value::Null => fallback,
        value => value.clone(),
    };
    let resolution = match (receiver["width"].as_u64(), receiver["height"].as_u64()) {
        (Some(w), Some(h)) => format!("{w}x{h}"),
        _ => "current".into(),
    };
    let mut values = json!({
        "display.resolution": resolution,
        "display.fps": or("fps", json!(60)),
        "display.refresh_rate": receiver["refreshRate"],
        "display.vrr": or("vrr", json!(false)),
        "display.windowed": or("windowed", json!(false)),
        "display.aspect": or("aspect", json!("fit")),
        "display.hide_cursor": or("hideCursor", json!(true)),
        "display.hdr": or("hdr", json!(false)),
    });
    stream::add_values(&mut values, receiver);
    values
}

/// A byte count in words, one decimal (`formatBytes` with `fixed`).
pub fn format_bytes(bytes: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let (mut value, mut unit) = (bytes, 0);
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{value} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// The About tab: what is known about the game; a row without a value is left out.
pub fn about(game: &Game, host: &str) -> Vec<AboutSection> {
    let text = |value: &Value| match value {
        Value::String(s) => s.trim().to_owned(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    let raw = &game.raw;
    let genres = raw["info"]["genres"]
        .as_array()
        .into_iter()
        .flatten()
        .map(text)
        .filter(|g| !g.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    let size = match &raw["size"] {
        Value::String(s) if !s.trim().chars().all(|c| c.is_ascii_digit()) => s.clone(),
        value => {
            let bytes = value
                .as_f64()
                .or_else(|| value.as_str()?.trim().parse().ok());
            bytes
                .filter(|b| *b > 0.0)
                .map(format_bytes)
                .unwrap_or_default()
        }
    };
    let status = text(&raw["status"]);
    let keep = |rows: Vec<(&'static str, String)>| {
        rows.into_iter()
            .filter(|(_, v)| !v.is_empty())
            .collect::<Vec<_>>()
    };
    // shortcut: Platform, Runs with, Update size and the store's Cloud facts need the store library and compatibility reads; they come with the Compatibility tab.
    vec![
        AboutSection {
            title: tr("Game"),
            rows: keep(vec![
                (later("Store"), game.source_name().to_owned()),
                (later("Version"), text(&raw["version"])),
                (later("Released"), text(&raw["info"]["year"])),
                (later("Genres"), genres),
                (later("Firmware"), text(&raw["firmware"])),
                (
                    later("Compatibility"),
                    Some(text(&raw["compatibility"]))
                        .filter(|c| !c.is_empty())
                        .unwrap_or(if status == "Unknown" {
                            String::new()
                        } else {
                            status
                        }),
                ),
            ]),
        },
        AboutSection {
            title: tr("Installation"),
            rows: keep(vec![
                (
                    later("Status"),
                    if game.installed() {
                        tr("Installed")
                    } else {
                        tr("Not installed")
                    }
                    .to_owned(),
                ),
                (later("Size"), size),
                (later("Host"), host.to_owned()),
            ]),
        },
    ]
}

/// The Maintenance rows: the installation's actions, Remove from library for a game the owner
/// added on this host (`removable`), then Hide or Show.
pub fn maintenance(caps: Caps, hidden: bool, removable: bool) -> Vec<ActionRow> {
    let row = |id, label| ActionRow { id, label };
    let mut rows = Vec::new();
    if caps.update {
        rows.push(row("update", tr("Update")));
    }
    if caps.verify {
        rows.push(row(
            "verify",
            if caps.repair {
                tr("Verify")
            } else {
                tr("Verify and repair")
            },
        ));
    }
    if caps.repair {
        rows.push(row("repair", tr("Repair")));
    }
    if caps.move_to {
        rows.push(row("move", tr("Move")));
    }
    if caps.uninstall {
        rows.push(row("uninstall", tr("Uninstall")));
    }
    if removable {
        rows.push(row("remove-local", tr("Remove from library")));
    }
    rows.push(if hidden {
        row("show", tr("Show"))
    } else {
        row("hide", tr("Hide"))
    });
    rows
}

/// What the registry calls a setting, or with `value` one of its values, in the app's language.
pub fn named(key: &str, value: Option<&Value>, english: &Value) -> String {
    let id = match value {
        Some(Value::String(value)) => format!("{key}={value}"),
        Some(value) => format!("{key}={value}"),
        None => key.to_owned(),
    };
    i18n::setting_text(i18n::current(), &id, english.as_str().unwrap_or_default())
}

/// A definition's choices: its values, then the ones only a game can take; a switch is Off
/// and On.
pub fn choices(def: &Value) -> Vec<(Value, String)> {
    if def["key"] == stream::RATE {
        return def["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|n| n.as_f64().is_some_and(|n| n > 0.))
            .map(|n| (n.clone(), format!("{n} Mbps")))
            .collect();
    }
    if def["kind"] == "switch" {
        return vec![
            (json!(false), tr("Off").into()),
            (json!(true), tr("On").into()),
        ];
    }
    let current = if def["key"] == "display.resolution" {
        Some((json!("current"), tr("Current screen").into()))
    } else {
        None
    };
    current
        .into_iter()
        .chain(
            def["values"]
                .as_array()
                .into_iter()
                .flatten()
                .chain(def["gameValues"].as_array().into_iter().flatten())
                .map(|v| {
                    let key = def["key"].as_str().unwrap_or_default();
                    let label = named(key, Some(&v["value"]), &v["label"]);
                    (v["value"].clone(), label)
                }),
        )
        .collect()
}

fn scope(def: &Value) -> &'static str {
    if def["scope"] == "game_on_device" {
        "game_on_device"
    } else {
        "game"
    }
}

fn is_native(platform: &Value) -> bool {
    matches!(
        platform
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "linux" | "native"
    )
}
impl Panel {
    fn base(game: Option<&Game>, own: bool) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self {
            maintenance: game.map(maintenance::Maintenance::new).unwrap_or_default(),
            field: None,
            running: game.is_some_and(Game::running),
            environment: Default::default(),
            copy: None,
            offset: 0.,
            reveal: None,
            drag: None,
            editor: None,
            instance: NEXT.fetch_add(1, Ordering::Relaxed),
            return_focus: None,
            initial: true,
            editors: HashMap::new(),
            dirty: HashMap::new(),
            saving: HashMap::new(),
            host: game.map_or_else(|| "local".into(), |g| g.host_id.clone()),
            own,
            native: game.is_some_and(|g| is_native(&g.raw["platform"])),
            page: Value::Null,
            writes: Default::default(),
            source_epoch: Default::default(),
            progress: Value::Null,
            cloud: game.map(cloud::Cloud::new).unwrap_or_default(),
            native_saves: game.map(native_saves::Migration::new).unwrap_or_default(),
            backups: vec![],
            layouts: Value::Null,
            remote_pad: None,
            restoring: None,
            busy: false,
            game: game.map(Game::key).unwrap_or_default(),
            game_id: game.map(|g| g.id.clone()).unwrap_or_default(),
            tab: Tab::Display,
            definitions: HashMap::new(),
            values: HashMap::new(),
            error: None,
        }
    }

    /// Opens the panel on Display and asks the definitions and the game's values.
    pub fn open(game: &Game, receiver: &Value) -> (Self, Vec<(PanelThen, &'static str, Value)>) {
        let own = game.host_id == "local"
            && game.raw["extension"].is_null()
            && (game.source.eq_ignore_ascii_case("local")
                || crate::state::game_page::store_game_id(game).is_some());
        let mut panel = Self::base(Some(game), own);
        let mut requests = vec![
            (PanelThen::Definitions, "settings.definitions", json!({})),
            panel.resolve(receiver),
        ];
        let args = json!({"game":game.id,"hostId":game.host_id});
        requests.push((PanelThen::Page, "page.get", args.clone()));
        requests.push((PanelThen::Layouts, "layouts.list", args));
        if own {
            requests.push((
                PanelThen::Progress,
                "progress.get",
                json!({"gameId":game.id}),
            ));
            requests.push(panel.list_backups());
            requests.extend(environment::Environment::reads(&game.id));
            requests.push((PanelThen::Local, "local.list", json!({})));
        }
        if game.host_id != "local" {
            requests.push(panel.read_pad())
        }
        requests.extend(panel.cloud.library());
        requests.extend(panel.cloud.poll());
        (panel, requests)
    }
    fn list_backups(&self) -> (PanelThen, &'static str, Value) {
        (
            PanelThen::Backups,
            "progress.backups.list",
            json!({"gameId":self.game_id}),
        )
    }
    fn read_pad(&self) -> (PanelThen, &'static str, Value) {
        (
            PanelThen::RemotePad,
            "feature",
            json!({"method":"GET","hostId":self.host,"path":format!("/mygs/v1/games/{}/game-values",self.game_id)}),
        )
    }

    fn resolve(&self, receiver: &Value) -> (PanelThen, &'static str, Value) {
        (
            PanelThen::Values,
            "settings.resolve",
            json!({"gameId": self.game_id, "deviceValues": device_values(receiver)}),
        )
    }

    pub fn options(&self, key: &str, def: &Value) -> Vec<(Value, String)> {
        if self.page["standard"][key]["level"] == "fixed" {
            return Vec::new();
        }
        if key == "compatibility.runtime" {
            self.environment.versions()
        } else {
            let mut options = choices(def);
            if let Some(values) = self.page["standard"][key]["values"].as_array() {
                options.retain(|(v, _)| values.contains(v));
            }
            options
        }
    }
    pub fn current(&self, key: &str, def: &Value) -> Value {
        if key == stream::AUTO {
            return json!(self.automatic());
        }
        self.values
            .get(key)
            .map_or_else(|| def["default"].clone(), |v| v["value"].clone())
    }

    /// The setting a row changes.
    fn stored(key: &str) -> &str {
        if key == stream::AUTO {
            stream::RATE
        } else {
            key
        }
    }

    fn changed(&self, key: &str, def: &Value) -> bool {
        self.values
            .get(Self::stored(key))
            .is_some_and(|v| v["source"] == scope(def))
    }

    /// The Display rows the host has a definition for.
    pub fn rows(&self) -> Vec<SettingRow> {
        let keys = self.keys();
        keys.iter()
            .filter_map(|key| {
                if *key == "game.layout" {
                    return Some(SettingRow {
                        key: key.to_string(),
                        label: tr("Layout").into(),
                        value: controller::active_name(&self.layouts, 0),
                        changed: false,
                    });
                }
                let def = self.definitions.get(*key)?;
                if (key.starts_with("perf.")
                    || matches!(
                        *key,
                        "display.resolution"
                            | "display.fps"
                            | "display.refresh_rate"
                            | "display.vrr"
                            | "display.hdr"
                    ))
                    && (self.page["standard"][*key].is_null()
                        || self.page["standard"][*key]["level"] == "unsupported")
                {
                    return None;
                }
                if *key == "input.virtual_pad" && self.host != "local" && self.remote_pad.is_none()
                {
                    return None;
                }
                if def["hidden"] == true || !def["retire"].is_null() {
                    return None;
                }
                if *key == "compatibility.runtime" {
                    let version = self.current(key, def);
                    let value = self
                        .environment
                        .versions()
                        .into_iter()
                        .find(|(v, _)| v["version"] == version["version"])
                        .map_or_else(|| tr("Custom").into(), |(_, label)| label);
                    return Some(SettingRow {
                        key: key.to_string(),
                        label: tr("Compatibility tool").into(),
                        value,
                        changed: self.changed(key, def),
                    });
                }
                let current = self.current(key, def);
                let value = self
                    .options(key, def)
                    .into_iter()
                    .find(|(v, _)| *v == current)
                    .map_or_else(
                        || {
                            if current.is_null() || current.as_array().is_some_and(Vec::is_empty) {
                                if *key == "compatibility.runtime" {
                                    tr("Automatic").into()
                                } else {
                                    tr("None").into()
                                }
                            } else {
                                current
                                    .as_str()
                                    .map_or_else(|| current.to_string(), str::to_owned)
                            }
                        },
                        |(_, label)| label,
                    );
                Some(SettingRow {
                    key: (*key).to_owned(),
                    label: named(key, None, &def["label"]),
                    value,
                    changed: self.changed(key, def),
                })
            })
            .collect()
    }

    pub fn set(&self, key: &str, value: Value) -> Option<(PanelThen, &'static str, Value)> {
        let def = self.definitions.get(key)?;
        let support = &self.page["standard"][key];
        if support["level"] == "fixed"
            || support["level"] == "unsupported"
            || (!value.is_null()
                && support["values"]
                    .as_array()
                    .is_some_and(|values| !values.contains(&value)))
        {
            return None;
        }
        if self.running && self.host == "local" && key.starts_with("display.") {
            return Some(live::begin(key, value, scope(def)));
        }
        if key == stream::AUTO {
            return self.set(
                stream::RATE,
                match value.as_bool() {
                    Some(true) => json!(0),
                    Some(false) => json!(20),
                    None => Value::Null,
                },
            );
        }
        if key == "input.virtual_pad" && self.host != "local" {
            let (_, op, mut args) = self.read_pad();
            args["method"] = json!("PUT");
            args["body"] = json!({"values":{(key):value}});
            return Some((PanelThen::Set(key.into()), op, args));
        }
        Some((
            PanelThen::Set(key.to_owned()),
            "settings.set",
            json!({"key": key, "scope": scope(def), "gameId": self.game_id, "value": value}),
        ))
    }

    /// The lines typed in this field as their write, or why they cannot be saved.
    pub fn typed(&self, key: &str) -> Result<Option<fields::Call>, &'static str> {
        let Some(draft) = self.editors.get(key).map(|editor| editor.text()) else {
            return Ok(None);
        };
        let lines = draft
            .lines()
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>();
        if key.ends_with("variables")
            && let Some(problem) = source::environment_problem(&lines)
        {
            return Err(problem);
        }
        let value = if lines.is_empty() {
            Value::Null
        } else {
            json!(lines)
        };
        Ok(self.set(key, value))
    }

    /// The writes of the typed fields whose save still waits; lines that cannot be saved stay.
    pub fn take_typed(&mut self) -> Vec<fields::Call> {
        let keys: Vec<String> = self.dirty.keys().cloned().collect();
        keys.into_iter()
            .filter_map(|key| {
                let call = self.typed(&key).ok()?;
                self.dirty.remove(&key);
                call
            })
            .collect()
    }

    /// Closing would lose typed lines: the last ones cannot be saved as they are.
    pub fn loses_lines(&self) -> bool {
        self.dirty.keys().any(|key| self.typed(key).is_err())
    }

    /// The next value of a row (A or a click: forward; Left and Right step).
    pub fn step(&self, key: &str, by: i32) -> Option<(PanelThen, &'static str, Value)> {
        let def = self.definitions.get(key)?;
        let options = self.options(key, def);
        if options.is_empty() {
            return None;
        }
        let current = self.current(key, def);
        let at = options.iter().position(|(v, _)| *v == current);
        let next = match at {
            Some(at) => (at as i32 + by).rem_euclid(options.len() as i32) as usize,
            None => 0,
        };
        self.set(key, options[next].0.clone())
    }

    /// Reset: the row's game value goes, the default shows again.
    pub fn reset(&self, key: &str) -> Option<(PanelThen, &'static str, Value)> {
        let def = self.definitions.get(key)?;
        if !self.changed(key, def) {
            return None;
        }
        self.set(key, Value::Null)
    }

    /// `reset` of a value that is not being typed or saved.
    pub fn can_reset(&self, key: &str) -> bool {
        !self.dirty.contains_key(key)
            && !self.saving.contains_key(Self::stored(key))
            && self.reset(key).is_some()
    }

    /// A write on its way to the host.
    pub fn sent(&mut self, call: Option<&fields::Call>) {
        if let Some((PanelThen::Set(key), ..)) = call {
            *self.saving.entry(key.clone()).or_default() += 1;
        }
    }

    fn answered(&mut self, then: &PanelThen, kept: bool) {
        match then {
            PanelThen::Set(key) => {
                if let Some(waits) = self.saving.get_mut(key) {
                    *waits = waits.saturating_sub(1);
                    // What was refused is not read back.
                    if *waits == 0 && !kept {
                        self.saving.remove(key);
                    }
                }
            }
            PanelThen::Values | PanelThen::RemotePad => self.saving.retain(|_, waits| *waits > 0),
            _ => {}
        }
    }

    pub fn reply(
        &mut self,
        then: PanelThen,
        result: Result<Value, Value>,
        receiver: &Value,
    ) -> Vec<(PanelThen, &'static str, Value)> {
        let kept = result.as_ref().is_ok_and(|v| v["ok"] != false);
        self.answered(&then, kept);
        let refused = |reply: &Value| {
            (reply["ok"] == false).then(|| {
                reply["error"]
                    .as_str()
                    .unwrap_or(tr("Could not save"))
                    .to_owned()
            })
        };
        match (then, result) {
            (PanelThen::NativeSaves(op), result) => {
                let completed = self.native_saves.job["state"] == "completed";
                let mut next: Vec<_> = self.native_saves.reply(op, result).into_iter().collect();
                if !completed && self.native_saves.job["state"] == "completed" {
                    next.extend([
                        self.resolve(receiver),
                        self.list_backups(),
                        (
                            PanelThen::Progress,
                            "progress.get",
                            json!({"gameId":self.game_id}),
                        ),
                    ]);
                }
                return next;
            }
            (PanelThen::CloudLibrary, result) => self.cloud.library_reply(result),
            (PanelThen::CloudPending, result) => self.cloud.pending_reply(result),

            (PanelThen::Pending(t), result) => {
                return self.reply(PanelThen::SourceWrite(t.epoch), result, receiver);
            }
            (PanelThen::SourceWrite(epoch) | PanelThen::SourceReload(epoch), _)
                if epoch != self.source_epoch.get() => {}
            (PanelThen::SourceWrite(epoch), result) => {
                if result.as_ref().is_ok_and(|v| v["ok"] != false) {
                    self.error = None;
                    return self.reply(PanelThen::Page, result, receiver);
                }
                self.error = Some(tr("Could not save").into());
                return vec![(
                    PanelThen::SourceReload(epoch),
                    "page.get",
                    json!({"game":self.game_id,"hostId":self.host}),
                )];
            }
            (PanelThen::SourceReload(_), result) => {
                return self.reply(PanelThen::Page, result, receiver);
            }
            (PanelThen::SourceAction { item, .. }, result) => {
                let confirmed = self.field.as_mut().filter(|f| f.id == item);
                if result.as_ref().is_ok_and(|v| v["ok"] != false) {
                    if confirmed.is_some() {
                        self.field = None
                    }
                    self.error = None;
                    return self.reply(PanelThen::Page, result, receiver);
                }
                let failure = match result {
                    Ok(e) | Err(e) => crate::state::launch::Failure::from_error(&e),
                };
                if let Some(f) = confirmed {
                    f.submitting = false;
                    f.error = Some(failure.message)
                } else {
                    self.error = Some(failure.message)
                }
            }
            (PanelThen::Maintenance(epoch, op), result) => {
                return self.maintenance.reply(epoch, op, result);
            }
            (PanelThen::Live(edit), Ok(v)) => return edit.reply(self, &v),
            (PanelThen::Controller(op), result) => return self.controller_reply(op, result),
            (PanelThen::Layouts, Err(_)) | (PanelThen::RemotePad, Err(_)) => {}
            (PanelThen::Restore, result) => {
                self.busy = false;
                match result {
                    Ok(v) if v["ok"] != false => {
                        self.restoring = None;
                        self.error = None;
                        return vec![self.list_backups()];
                    }
                    _ => self.error = Some(tr("Could not restore").into()),
                }
            }
            (kind, Ok(v))
                if v["ok"] == false && !matches!(kind, PanelThen::Set(_) | PanelThen::Values) =>
            {
                self.error = Some(tr("Could not load game options").into())
            }
            (PanelThen::Environment(op), Ok(v)) => {
                let refresh = op == environment::Op::Settings;
                self.environment.reply(op, v);
                if refresh && self.own && !self.native {
                    self.maintenance.refresh(&self.environment);
                }
            }
            (PanelThen::Local, Ok(v)) => {
                self.environment.local = v.clone();
                if let Some(row) = v["games"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|g| g["gameId"] == self.game_id)
                {
                    self.native = is_native(&row["game"]["platform"])
                }
                if self.own && !self.native {
                    // A local game's own setup is named in its record.
                    self.maintenance.refresh(&self.environment);
                }
            }
            (PanelThen::Page, Ok(v)) => {
                if v["sections"].is_array() {
                    self.page = v
                } else if v["page"].is_object() {
                    self.page = v["page"].clone()
                }
                self.writes.overlay(&mut self.page);
            }
            (PanelThen::Layouts, Ok(v)) => self.layouts = v,
            (PanelThen::Progress, Ok(v)) => self.progress = v,
            (PanelThen::Backups, Ok(v)) => {
                self.backups = v["backups"].as_array().cloned().unwrap_or_default();
                if self.progress.is_object() {
                    self.progress["backups"] = json!(self.backups.len())
                }
            }
            (PanelThen::RemotePad, Ok(v)) => {
                let pad = &v["values"]["input.virtual_pad"];
                if pad.is_string() {
                    // The host names no source. Only the game itself sets the pad, so
                    // Automatic is the default.
                    let source = if pad == "auto" { "default" } else { "game" };
                    let resolved =
                        json!({"value":pad,"source":source,"automatic":v["automatic_pad"]});
                    self.remote_pad = Some(resolved.clone());
                    self.values.insert("input.virtual_pad".into(), resolved);
                }
            }
            (PanelThen::Definitions, Ok(reply)) => {
                self.definitions = reply["definitions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|d| {
                        let key = d["key"].as_str()?;
                        Some((key.to_owned(), d.clone()))
                    })
                    .collect();
                self.add_stream();
            }
            (PanelThen::Values, Ok(reply)) => match refused(&reply) {
                Some(error) => self.error = Some(error),
                None => {
                    self.values = reply["values"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                    for key in [
                        "compatibility.environment_variables",
                        "compatibility.launch_arguments",
                    ] {
                        let lines = self
                            .values
                            .get(key)
                            .and_then(|v| v["value"].as_array())
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>();
                        // The answer to what was just saved leaves the box alone: an empty
                        // line in it, and the cursor, are still being typed at.
                        let same = self.editors.get(key).is_some_and(|editor| {
                            let text = editor.text();
                            text.lines()
                                .filter(|s| !s.trim().is_empty())
                                .eq(lines.iter().copied())
                        });
                        if !same && !self.dirty.contains_key(key) {
                            self.editors.insert(
                                key.into(),
                                iced::widget::text_editor::Content::with_text(&lines.join("\n")),
                            );
                        }
                    }
                    if self.host != "local" {
                        self.values.remove("input.virtual_pad");
                        if let Some(pad) = &self.remote_pad {
                            self.values.insert("input.virtual_pad".into(), pad.clone());
                        }
                    }
                }
            },
            (PanelThen::Set(key), Ok(reply)) => match refused(&reply) {
                Some(error) => self.error = Some(error),
                None => {
                    self.error = None;
                    if key == "input.virtual_pad" && self.host != "local" {
                        return vec![self.read_pad()];
                    }
                    return vec![self.resolve(receiver)];
                }
            },
            // Parts that fail leave their rows out and say why.
            (_, Err(error)) => {
                self.error = Some(crate::state::launch::Failure::from_error(&error).message);
            }
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests;
