//! The settings registry. Every MyGS setting is defined once here: key, type,
//! default, allowed values or range, the scopes it can be stored at (each with the store that
//! holds it today), Advanced, search terms and its place in Settings. The host serves the list
//! (`settings.definitions`) so every client renders the same rows.
//!
//! - Scopes, most specific first: `game_on_device`, `device`, `game`, `host`. A setting's
//!   `scope` is the most specific one it has; `stores` lists every scope it can be stored at.
//! - Resolution for a game on a device: the first stored value that fits the
//!   definition, in that order, then the definition default. A value that does not fit (an older
//!   or hand-edited file) is skipped, as `player_settings` does for extension fields.
//! - Standard settings rows come from this registry. Extensions describe their own fields
//!   on their pages, and `host_library::page` resolves them per device game,
//!   device, adapter game, adapter global, then item default (STANDARD.md 6.1).
//! - `retire` marks a duplicate or dead setting. It stays readable so its stored value is kept
//!   until the client stops showing it; writes to it are refused.
pub use crate::settings_page::Form;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::sync::OnceLock;

mod forms;
pub use forms::{DESKTOP_PAGES, Layout, PHONE, TV};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Switch,
    Choice,
    Stepper,
    Number,
    /// A typed network port: digits only, never stepped.
    Port,
    Text,
    Path,
    List,
    /// A colour as `#rrggbb` (lower case), or null when the default is null.
    Colour,
    /// A kind this build does not know (a newer host or store). Shown read-only; no value fits.
    #[serde(other)]
    Unknown,
}

/// How a client draws a `choice`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presentation {
    List,
    Stepper,
    Segmented,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    GameOnDevice,
    Device,
    Game,
    Host,
}

/// The order a game on a device reads its value in.
pub const ORDER: [Scope; 4] = [Scope::GameOnDevice, Scope::Device, Scope::Game, Scope::Host];

impl Scope {
    /// Whether a value at this scope belongs to one game.
    pub fn per_game(self) -> bool {
        matches!(self, Scope::GameOnDevice | Scope::Game)
    }
}

/// Where a resolved value came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    GameOnDevice,
    Device,
    Game,
    Host,
    Default,
}

impl From<Scope> for Source {
    fn from(scope: Scope) -> Self {
        match scope {
            Scope::GameOnDevice => Source::GameOnDevice,
            Scope::Device => Source::Device,
            Scope::Game => Source::Game,
            Scope::Host => Source::Host,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub value: Value,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Range {
    pub min: i64,
    pub max: i64,
    pub step: i64,
}

/// One scope a setting can be stored at and the store that holds it today.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Store {
    pub scope: Scope,
    pub location: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Definition {
    pub key: String,
    pub label: String,
    pub kind: Kind,
    pub default: Value,
    /// Defaults that differ on purpose on one platform (`desktop`, `android`); see `default_for`.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub platform_defaults: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<Choice>,
    /// Choices offered only for one game (the game page's More and the play overlay), never in
    /// Settings: `display.resolution`'s `auto`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub game_values: Vec<Choice>,
    /// Choices the host lists at run time (the op that lists them); any fitting value is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<Range>,
    /// The values a stepper stops at; any value in `range` is still accepted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// `choice` only: how a client draws it (a list when absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<Presentation>,
    /// One line of help shown with the setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// Text length, or the length of each list item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_len: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_items: Option<usize>,
    /// List items are `KEY=VALUE` environment entries (`environment_entry`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub environment: bool,
    /// The most specific scope in `stores`.
    pub scope: Scope,
    pub stores: Vec<Store>,
    pub advanced: bool,
    /// Defined and stored but not shown (HDR until streaming carries it).
    pub hidden: bool,
    pub search: Vec<String>,
    pub category: String,
    pub group: String,
    /// Why this setting goes; still readable, never written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retire: Option<String>,
    /// Shown only while the named row's current value equals this one (one pair).
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub visible_if: Map<String, Value>,
    /// When a change takes effect; absent is the next launch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart: Option<mygs_page::Restart>,
    /// The forms whose Settings draw it (`settings_page`); empty: no Settings row anywhere.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forms: Vec<Form>,
    /// Where a phone or the TV draws it; the desktop uses `category` and `group`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub places: Vec<Place>,
    /// The choices one form offers instead of `values`, in its order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub form_values: Vec<FormValues>,
    /// Text that runs as or inside a command: served with `format: command`, always `host`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub command_like: bool,
}

/// A row's place on one form: its page and group, and catalogue keys of the label and help
/// that form shows (`mygs_page::i18n`); no label key is the registry label.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub form: Form,
    pub category: String,
    pub group: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
}

/// The choices of `forms`, replacing `values` there (Android's Display refresh). A value only these list is still refused by `check`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FormValues {
    pub forms: Vec<Form>,
    pub values: Vec<Choice>,
}

/// Why a value was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    UnknownKey,
    Retired,
    OutOfScope,
    InvalidValue,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Refusal::UnknownKey => "unknown-setting",
            Refusal::Retired => "retired-setting",
            Refusal::OutOfScope => "out-of-scope",
            Refusal::InvalidValue => "invalid-value",
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for Refusal {}

const TEXT_MAX: usize = 4096;

fn plain_text(text: &str, max: usize) -> bool {
    text.chars().count() <= max && !text.chars().any(char::is_control)
}

/// A `KEY=VALUE` environment entry: the key is `[A-Z_][A-Z0-9_]*`; the value may be empty
/// and holds no NUL. `MYGS_` keys belong to MyGS. Shared by the registry check and the launches that apply it.
pub fn environment_entry(entry: &str) -> Option<(&str, &str)> {
    let (key, value) = entry.split_once('=')?;
    if key.starts_with("MYGS_") {
        return None;
    }
    let mut bytes = key.bytes();
    let first = bytes.next()?;
    ((first.is_ascii_uppercase() || first == b'_')
        && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && !value.contains('\0'))
    .then_some((key, value))
}

/// `#rrggbb` in lower case when `text` is exactly `#` and six hex digits (either case).
/// Short forms, names and alpha are refused.
pub fn colour(text: &str) -> Option<String> {
    let hex = text.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("#{}", hex.to_ascii_lowercase()))
}

/// The late packet window in milliseconds for a Latency choice. Only 80 is measured.
pub fn late_window_ms(latency: &str) -> u64 {
    match latency {
        "low" => 40,
        "quality" => 120,
        _ => 80,
    }
}

pub fn valid_play_dimension(dimension: u32) -> bool {
    (64..=8192).contains(&dimension) && dimension.is_multiple_of(2)
}

pub fn valid_play_fps(fps: u32) -> bool {
    (30..=360).contains(&fps)
}

fn valid_play_resolution(text: &str) -> bool {
    text.split_once('x').is_some_and(|(width, height)| {
        [width, height].into_iter().all(|part| {
            part.bytes().all(|b| b.is_ascii_digit())
                && part.parse::<u32>().is_ok_and(valid_play_dimension)
        })
    })
}

impl Definition {
    /// The default on `platform` (`desktop`, `android`, or `phone` and `tv`, which fall back to
    /// `android`): its own when one is set, else `default`.
    pub fn default_for(&self, platform: &str) -> &Value {
        let android = matches!(platform, "phone" | "tv")
            .then(|| self.platform_defaults.get("android"))
            .flatten();
        self.platform_defaults
            .get(platform)
            .or(android)
            .unwrap_or(&self.default)
    }

    /// The choices `form` offers: its `form_values`, else `values`.
    pub fn values_on(&self, form: Form) -> &[Choice] {
        self.form_values
            .iter()
            .find(|f| f.forms.contains(&form))
            .map_or(&self.values, |f| &f.values)
    }

    pub fn stored_at(&self, scope: Scope) -> bool {
        self.stores.iter().any(|s| s.scope == scope)
    }

    /// The value as stored, when it fits this definition. Integers given as integral floats
    /// are accepted (JSON from older clients).
    pub fn check(&self, value: &Value) -> Option<Value> {
        if self.key == "streaming.fec"
            && let Some(enabled) = value.as_bool()
        {
            return Some(json!(if enabled { "on" } else { "off" }));
        }
        let max_len = self.max_len.unwrap_or(TEXT_MAX);
        let in_range = |n: i64| self.range.is_none_or(|r| (r.min..=r.max).contains(&n));
        let integer = || {
            value.as_i64().or_else(|| {
                value
                    .as_f64()
                    .filter(|f| f.fract() == 0.0)
                    .map(|f| f as i64)
            })
        };
        let fits = match self.kind {
            Kind::Switch => value.is_boolean(),
            // Keep valid custom modes from older play records alongside the UI presets.
            Kind::Choice if self.key == "display.resolution" => {
                value.as_str().is_some_and(|text| {
                    text == "current"
                        || valid_play_resolution(text)
                        || self.game_values.iter().any(|c| c.value == *value)
                })
            }
            Kind::Choice if self.key == "perf.render_scale" => {
                return integer().filter(|n| (1..=200).contains(n)).map(Value::from);
            }
            Kind::Choice if self.key == "display.fps" => {
                return integer()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|&fps| valid_play_fps(fps))
                    .map(Value::from);
            }
            Kind::Choice if self.values.is_empty() => match value {
                Value::String(text) => plain_text(text, max_len),
                Value::Object(_) => value.to_string().len() <= TEXT_MAX,
                _ => false,
            },
            Kind::Choice => self.values.iter().any(|c| c.value == *value),
            Kind::Stepper | Kind::Number | Kind::Port => {
                return integer().filter(|n| in_range(*n)).map(Value::from);
            }
            Kind::Text => value.as_str().is_some_and(|t| plain_text(t, max_len)),
            Kind::Path => {
                (value.is_null() && self.default.is_null())
                    || value
                        .as_str()
                        .is_some_and(|p| p.starts_with('/') && plain_text(p, max_len))
            }
            Kind::List => value.as_array().is_some_and(|items| {
                items.len() <= self.max_items.unwrap_or(256)
                    && items.iter().all(|i| {
                        i.as_str().is_some_and(|t| {
                            plain_text(t, max_len)
                                && (!self.environment || environment_entry(t).is_some())
                        })
                    })
            }),
            Kind::Colour => {
                if value.is_null() && self.default.is_null() {
                    return Some(Value::Null);
                }
                return value.as_str().and_then(colour).map(Value::from);
            }
            Kind::Unknown => false,
        };
        fits.then(|| value.clone())
    }
}

/// The stored values of each scope, keyed by setting key. A null is unset.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layers {
    pub game_on_device: Map<String, Value>,
    pub device: Map<String, Value>,
    pub game: Map<String, Value>,
    pub host: Map<String, Value>,
}

impl Layers {
    pub fn get(&self, scope: Scope) -> &Map<String, Value> {
        match scope {
            Scope::GameOnDevice => &self.game_on_device,
            Scope::Device => &self.device,
            Scope::Game => &self.game,
            Scope::Host => &self.host,
        }
    }

    pub fn get_mut(&mut self, scope: Scope) -> &mut Map<String, Value> {
        match scope {
            Scope::GameOnDevice => &mut self.game_on_device,
            Scope::Device => &mut self.device,
            Scope::Game => &mut self.game,
            Scope::Host => &mut self.host,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Resolved {
    pub value: Value,
    pub source: Source,
}

/// One setting: the first stored value that fits, else the default.
pub fn resolve(def: &Definition, layers: &Layers) -> Resolved {
    for scope in ORDER.into_iter().filter(|s| def.stored_at(*s)) {
        let Some(value) = layers.get(scope).get(&def.key).filter(|v| !v.is_null()) else {
            continue;
        };
        if let Some(value) = def.check(value) {
            return Resolved {
                value,
                source: scope.into(),
            };
        }
    }
    Resolved {
        value: def.default.clone(),
        source: Source::Default,
    }
}

/// Every setting resolved: `{key: {value, source}}`.
pub fn resolve_all(layers: &Layers) -> Map<String, Value> {
    definitions()
        .iter()
        .map(|def| (def.key.clone(), json!(resolve(def, layers))))
        .collect()
}

/// A write checked against the definition: the value to store, or null to unset (reset to the
/// next scope). `per_game` says whether the write names a game.
pub fn check_write(
    key: &str,
    scope: Scope,
    per_game: bool,
    value: &Value,
) -> Result<(&'static Definition, Value), Refusal> {
    let def = find(key).ok_or(Refusal::UnknownKey)?;
    if def.retire.is_some() {
        return Err(Refusal::Retired);
    }
    if !def.stored_at(scope) || scope.per_game() != per_game {
        return Err(Refusal::OutOfScope);
    }
    if value.is_null() {
        return Ok((def, Value::Null));
    }
    if !per_game && def.game_values.iter().any(|c| c.value == *value) {
        return Err(Refusal::InvalidValue);
    }
    Ok((def, def.check(value).ok_or(Refusal::InvalidValue)?))
}

pub fn find(key: &str) -> Option<&'static Definition> {
    definitions().iter().find(|d| d.key == key)
}

/// The registry as served by `settings.definitions`.
pub fn definitions_json() -> Value {
    json!({"version": 1, "definitions": definitions()})
}

/// Android's defaults as Kotlin source (`RegistryDefaults.kt`). Android keeps its settings in
/// its own preferences, so it gets the registry's defaults as generated constants; the desktop
/// crate's generator test writes and checks the file.
pub fn android_defaults_kotlin() -> String {
    const KEYS: [(&str, &str); 28] = [
        ("FPS", "display.fps"),
        ("HDR", "display.hdr"),
        ("PICTURE_FIT", "display.aspect"),
        ("CODEC", "streaming.video_codec"),
        ("BITRATE_MBPS", "streaming.bitrate"),
        ("MAX_BITRATE_MBPS", "streaming.max_bitrate"),
        ("AUDIO_CODEC", "streaming.audio_codec"),
        ("AUDIO_CHANNELS", "streaming.audio_channels"),
        ("LATENCY", "streaming.latency"),
        ("FEC", "streaming.fec"),
        ("SYSTEM_AUDIO_EFFECTS", "streaming.system_audio_effects"),
        ("STATS_OVERLAY", "streaming.stats_overlay"),
        ("FRAME_PACING", "streaming.frame_pacing"),
        ("MATCH_REFRESH_MODE", "streaming.match_refresh"),
        ("CHROMA", "streaming.chroma"),
        ("STREAM_AUDIO", "streaming.audio"),
        ("AUDIO_FRAME", "streaming.audio_frame"),
        ("SOUNDS", "appearance.sounds"),
        ("VOLUME", "appearance.sound_volume"),
        ("REDUCED_MOTION", "appearance.reduced_motion"),
        ("CHECK_HOST_UPDATES", "updates.check_host"),
        ("SWAP_FACE_BUTTONS", "input.swap_face_buttons"),
        ("SWAP_MOUSE_BUTTONS", "streaming.swap_mouse_buttons"),
        ("REVERSE_SCROLL", "streaming.reverse_scroll"),
        ("XBOX_USB_DRIVER", "input.xbox_usb_driver"),
        ("TOUCH_MODE", "input.touch_mode"),
        ("TOUCH_SENSITIVITY", "input.touch_sensitivity"),
        ("MICROPHONE", "streaming.microphone"),
    ];
    let mut out = String::from(
        "// Generated from core/src/settings_registry.rs. Do not edit: regenerate with\n\
         // MYGS_WRITE_SETTINGS_DEFINITIONS=1 cargo test -p mygs-bridge --lib\n\
         package app.mygs.core.settings\n\n\
         /** The registry's defaults on Android: the one source of every default. */\n\
         object RegistryDefaults {\n",
    );
    for (name, key) in KEYS {
        let value = find(key)
            .expect("registered setting")
            .default_for("android");
        // JSON booleans, integers and plain strings are Kotlin literals as they stand.
        assert!(
            value.is_boolean() || value.is_i64() || value.is_string(),
            "{key}"
        );
        out.push_str(&format!(" const val {name}={value}\n"));
    }
    out.push_str("}\n");
    out
}

/// The existing picture choices that can also be inherited or set for a paired receiver.
pub fn device_stream_definitions() -> impl Iterator<Item = Definition> {
    [
        "display.resolution",
        "display.fps",
        "streaming.video_codec",
        "streaming.bitrate",
        "display.hdr",
    ]
    .into_iter()
    .map(|key| {
        let mut def = find(key).expect("registered device stream setting").clone();
        def.values.retain(|choice| match key {
            "display.fps" => choice.value != 360,
            _ => true,
        });
        def
    })
}

// Store locations, relative to the folder named first.
const DESKTOP: &str = "mygs-desktop/desktop.json settings";
const RECEIVER: &str = "mygs-desktop/desktop.json settings.receiver";
const PLAY: &str = "mygs/compatibility-games.json <game>.play (this host's own device)";
/// A device's own values for one game, kept by the host where the game is. Display keys
/// of this host's own device stay in `PLAY`; a paired device keeps them here too.
pub const DEVICE_GAME: &str = "<profile>/clients/<device>/game-values/<game>.json values";

/// The overlay's saved values a device can change for one game: every play overlay row
/// with a saved value, on the desktop, the TV and the phone. Display keys are listed too: a paired
/// device keeps them in `DEVICE_GAME`.
pub const DEVICE_GAME_KEYS: [&str; 27] = [
    "display.resolution",
    "display.fps",
    "display.hdr",
    "display.aspect",
    "streaming.frame_pacing",
    "streaming.match_refresh",
    "streaming.bitrate",
    "streaming.max_bitrate",
    "streaming.video_codec",
    "streaming.latency",
    "streaming.chroma",
    "streaming.fec",
    "streaming.audio",
    "streaming.audio_channels",
    "streaming.microphone",
    "streaming.audio_codec",
    "streaming.system_audio_effects",
    "streaming.audio_frame",
    "input.deadzone",
    "input.swap_face_buttons",
    "input.capture_mouse",
    "input.touch_mode",
    "input.touch_sensitivity",
    "streaming.stats_bar",
    "streaming.stats_position",
    "streaming.stats_overlay",
    "display.windowed",
];
const STREAMING: &str = "<profile>/streaming.ini";
const HOST_STREAM_RETIRED: &str =
    "Duplicates the streaming.* choices; read as a fallback when a client sends no value";
const DOWNLOADS: &str = "mygs/downloads/state.json settings";
const COMPAT: &str = "mygs/compatibility.json";
const COMPAT_GAMES: &str = "mygs/compatibility-games.json <game>";

struct Builder(Definition);

fn def(
    key: &str,
    label: &str,
    kind: Kind,
    default: Value,
    (category, group): (&str, &str),
    stores: &[(Scope, String)],
    search: &str,
) -> Builder {
    let mut stores: Vec<Store> = stores
        .iter()
        .map(|(scope, location)| Store {
            scope: *scope,
            location: location.clone(),
        })
        .collect();
    stores.sort_by_key(|s| s.scope);
    Builder(Definition {
        key: key.into(),
        label: label.into(),
        kind,
        default,
        platform_defaults: Map::new(),
        values: vec![],
        game_values: vec![],
        values_from: None,
        range: None,
        steps: vec![],
        unit: None,
        presentation: None,
        help: None,
        max_len: None,
        max_items: None,
        environment: false,
        scope: stores.first().map_or(Scope::Host, |s| s.scope),
        stores,
        advanced: false,
        hidden: false,
        search: search.split_whitespace().map(str::to_owned).collect(),
        category: category.into(),
        group: group.into(),
        retire: None,
        visible_if: Map::new(),
        restart: None,
        forms: vec![],
        places: vec![],
        form_values: vec![],
        command_like: false,
    })
}

impl Builder {
    fn game_values(mut self, values: &[(Value, &str)]) -> Self {
        self.0.game_values = values
            .iter()
            .map(|(value, label)| Choice {
                value: value.clone(),
                label: (*label).into(),
            })
            .collect();
        self
    }

    fn values(mut self, values: &[(Value, &str)]) -> Self {
        self.0.values = values
            .iter()
            .map(|(value, label)| Choice {
                value: value.clone(),
                label: (*label).into(),
            })
            .collect();
        self
    }
    fn values_from(mut self, op: &str) -> Self {
        self.0.values_from = Some(op.into());
        self
    }
    fn range(mut self, min: i64, max: i64, step: i64) -> Self {
        self.0.range = Some(Range { min, max, step });
        self
    }
    fn steps(mut self, steps: &[i64]) -> Self {
        self.0.steps = steps.to_vec();
        self
    }
    fn unit(mut self, unit: &str) -> Self {
        self.0.unit = Some(unit.into());
        self
    }
    fn max_len(mut self, n: usize) -> Self {
        self.0.max_len = Some(n);
        self
    }
    fn max_items(mut self, n: usize) -> Self {
        self.0.max_items = Some(n);
        self
    }
    fn environment(mut self) -> Self {
        self.0.environment = true;
        self
    }
    fn on(mut self, platform: &str, value: Value) -> Self {
        self.0.platform_defaults.insert(platform.into(), value);
        self
    }
    fn advanced(mut self) -> Self {
        self.0.advanced = true;
        self
    }
    fn hidden(mut self) -> Self {
        self.0.hidden = true;
        self
    }
    fn retire(mut self, why: &str) -> Self {
        self.0.retire = Some(why.into());
        self
    }
    fn segmented(mut self) -> Self {
        self.0.presentation = Some(Presentation::Segmented);
        self
    }
    fn command_like(mut self) -> Self {
        self.0.command_like = true;
        self
    }
    fn visible_if(mut self, key: &str, value: Value) -> Self {
        self.0.visible_if = Map::from_iter([(key.into(), value)]);
        self
    }
}

fn at(scope: Scope, store: &str, field: &str) -> (Scope, String) {
    (scope, format!("{store} {field}"))
}

const BITRATE_STEPS: [i64; 13] = [0, 5, 10, 15, 20, 30, 45, 60, 90, 120, 180, 240, 360];

pub fn definitions() -> &'static [Definition] {
    static ALL: OnceLock<Vec<Definition>> = OnceLock::new();
    ALL.get_or_init(build)
}

fn build() -> Vec<Definition> {
    use Kind::*;
    use Scope::{Device, Game, GameOnDevice, Host};
    let look = ("appearance", "look");
    let sounds = ("appearance", "sounds");
    let display = ("display", "display");
    let performance = ("display", "performance");
    let window = ("display", "window");
    let video = ("streaming", "video");
    let audio = ("streaming", "audio");
    let delivery = ("streaming", "delivery");
    let output = ("streaming", "host-output");
    let connection = ("hosting", "connection");
    let session = ("hosting", "session");
    let host_hardware = ("hosting", "host-hardware");
    let host_stream = ("hosting", "host-stream");
    let downloads = ("downloads", "downloads");
    let storage = ("downloads", "storage");
    let language = ("appearance", "language");
    let tools = ("compatibility", "tools");
    let proton = ("compatibility", "proton");
    let game_advanced = ("compatibility", "game");
    let store = ("compatibility", "store");
    let controller = ("input", "controller");
    let device = |field: &str| at(Device, DESKTOP, field);
    let receiver = |field: &str| at(Device, RECEIVER, field);
    let play = |field: &str| at(GameOnDevice, PLAY, field);
    let ini = |field: &str| at(Host, STREAMING, field);
    let queue = |field: &str| at(Host, DOWNLOADS, field);
    let compat = |field: &str| at(Host, COMPAT, field);
    let per_game = |field: &str| at(Game, COMPAT_GAMES, field);
    let all = vec![
        // Appearance: this device's app.
        // App language: this device's app text and host-drawn page labels.
        def("app.language", "App language", Choice, json!("system"), look,
            &[device("language")], "language app interface arabic english rtl")
            .values(&[(json!("system"), "System"), (json!("en"), "English"), (json!("ar"), "العربية")]),
        def("appearance.start_at_login", "Start at login", Switch, json!(false), look,
            &[(Device, "desktop autostart entry (app.autostart)".into())], "login autostart start"),
        def("appearance.reduced_motion", "Reduce motion", Switch, json!(false), look,
            &[device("reducedMotion")], "motion animation reduce"),
        def("appearance.library_layout", "Library layout", Choice, json!("grid"), look,
            &[device("view")], "library layout grid shelf")
            .values(&[(json!("grid"), "Grid"), (json!("shelf"), "Shelf")])
            .on("tv", json!("shelf")),
        def("appearance.sounds", "Navigation sounds", Switch, json!(true), sounds,
            &[device("sounds")], "sound navigation mute"),
        def("appearance.sound_volume", "Sound volume", Stepper, json!(70), sounds,
            &[device("soundVolume")], "sound volume")
            .range(0, 100, 5).unit("%").on("android", json!(80)),
        def("updates.check_host", "Check for updates", Switch, json!(true), ("appearance", "updates"),
            &[(Device, "Android tv_settings updates.check_host".into())], "android app update check host"),
        // Desktop app release check: in the app only, never during play.
        def("app.update_check", "Check for app updates", Switch, json!(true), ("appearance", "updates"),
            &[device("updateCheck")], "app update check release version"),
        def("app.update_channel", "Update channel", Choice, json!("stable"), ("appearance", "updates"),
            &[device("updateChannel")], "app update channel testing pre-release beta")
            .values(&[(json!("stable"), "Stable"), (json!("testing"), "Testing")])
            .visible_if("app.update_check", json!(true)),
        // Display: one set. The game options' Picture rows (Resolution, Frame rate,
        // Window, Aspect mode, Hide cursor, HDR) duplicated these; they are the
        // game_on_device store of the same keys, so the duplicate rows go (M7).
        // The default "current" is this device's screen: each client marks the size equal to
        // it "(current screen)", or lists the screen's own size when none is.
        def("display.resolution", "Resolution", Choice, json!("current"), display,
            &[play("width, height"), receiver("width, height")], "resolution width height")
            .values(&[
                (json!("1280x720"), "1280 × 720"),
                (json!("1920x1080"), "1920 × 1080"),
                (json!("2560x1440"), "2560 × 1440"),
                (json!("3840x2160"), "3840 × 2160"),
            ])
            .game_values(&[(json!("auto"), "Follow the game")]),
        def("display.fps", "Frame rate", Choice, json!(60), display,
            &[play("fps"), receiver("fps")], "frame rate fps refresh")
            .values(&[
                (json!(30), "30"), (json!(60), "60"), (json!(90), "90"), (json!(120), "120"),
                (json!(144), "144"), (json!(165), "165"), (json!(240), "240"), (json!(360), "360"),
            ]).unit("FPS")
            // The phone follows its screen until a rate is chosen: Display refresh.
            .on("phone", json!(-1)),
        def("display.refresh_rate", "Refresh rate", Choice, Value::Null, display,
            &[play("refreshRate"), receiver("refreshRate")], "display refresh rate hz")
            .values(&[
                (Value::Null, "Automatic"), (json!(60), "60"), (json!(120), "120"),
                (json!(144), "144"), (json!(165), "165"), (json!(240), "240"), (json!(360), "360"),
            ]).unit("Hz"),
        def("display.vrr", "Variable refresh rate", Switch, json!(false), display,
            &[play("vrr"), receiver("vrr")], "variable refresh rate vrr adaptive sync"),
        def("display.hdr", "HDR", Switch, json!(false), display,
            &[play("hdr"), receiver("hdr")], "hdr high dynamic range")
            // Android keeps HDR on until install detection decides it (smart defaults step 4).
            .on("android", json!(true)),
        // Upscaling: a switch, then the upscaler and the render quality while it is on.
        // Resolution stays the size of the whole chain; Off renders at 100 % of it.
        def("perf.upscaling", "Upscaling", Switch, json!(false), performance,
            &[per_game("perf.upscaling"), compat("perf.upscaling")], "upscaling upscaler dlss fsr xess"),
        // `none` is the stored and wire form of Off, never offered as a choice.
        def("perf.upscaler", "Upscaler", Choice, json!("none"), performance,
            &[per_game("perf.upscaler"), compat("perf.upscaler")], "upscaler fsr dlss xess")
            .values(&[(json!("none"), "Off"), (json!("dlss"), "DLSS"), (json!("fsr"), "FSR"), (json!("xess"), "XeSS")])
            .visible_if("perf.upscaling", json!(true)),
        // The fallback steps for a source that lists none; any integer 1 to 200 is accepted.
        // Above 100 is supersampling: Gamescope renders the game larger and scales it down
        // for a stream, and the source's own upscaler keeps its default.
        def("perf.render_scale", "Render quality", Choice, json!(100), performance,
            &[per_game("perf.renderScale"), compat("perf.renderScale")], "render quality scale resolution upscaling supersampling")
            .values(&[
                (json!(33), "Ultra performance"), (json!(50), "Performance"),
                (json!(59), "Balanced"), (json!(67), "Quality"),
                (json!(77), "Ultra quality"), (json!(100), "Native"),
                (json!(150), "Supersample 1.5×"), (json!(200), "Supersample 2×"),
            ]).unit("%")
            .visible_if("perf.upscaling", json!(true)),
        def("perf.low_latency", "Low latency", Choice, json!("off"), performance,
            &[per_game("perf.lowLatency"), compat("perf.lowLatency")], "low latency reflex boost")
            .values(&[(json!("off"), "Off"), (json!("on"), "On"), (json!("boost"), "On + boost")]),
        def("perf.frame_generation", "Frame generation", Choice, json!("off"), performance,
            &[per_game("perf.frameGeneration"), compat("perf.frameGeneration")], "frame generation lsfg")
            .values(&[(json!("off"), "Off"), (json!("2x"), "2×"), (json!("3x"), "3×"), (json!("4x"), "4×")]),
        // Frame generation MyGS does not run itself (lsfg-vk profiles, DLSS in the game): the
        // stream caps the game at its share so generated frames fill the stream rate.
        def("display.frame_generation_multiplier", "Frame generation in the game", Choice, json!(1), performance,
            &[per_game("frameGenerationMultiplier")], "frame generation multiplier lsfg dlss stream rate")
            .values(&[(json!(1), "None"), (json!(2), "2×"), (json!(3), "3×"), (json!(4), "4×")])
            .advanced(),
        // Gamescope runs the game at a whole multiple of the stream rate for fresher frames.
        def("display.game_fps_multiple", "Game frame rate", Choice, json!(1), performance,
            &[per_game("gameFpsMultiple")], "game frame rate multiple faster than stream latency")
            .values(&[(json!(1), "Stream rate"), (json!(2), "2× stream"), (json!(3), "3× stream"), (json!(4), "4× stream")])
            .advanced(),
        def("display.aspect", "Aspect ratio", Choice, json!("fit"), display,
            &[play("aspect"), receiver("aspect")], "aspect fit fill stretch")
            .values(&[(json!("fit"), "Fit"), (json!("fill"), "Fill"), (json!("stretch"), "Stretch")]),
        def("display.windowed", "Window", Choice, json!(false), window,
            &[play("windowed"), receiver("windowed")], "window fullscreen windowed")
            .values(&[(json!(false), "Fullscreen"), (json!(true), "Windowed")])
            .segmented(),
        def("display.hide_cursor", "Hide cursor", Switch, json!(true), window,
            &[play("hideCursor"), receiver("hideCursor")], "cursor mouse hide"),
        // Linux client playback window. Automatic leaves placement to the desktop.
        def("streaming.monitor", "Screen", Choice, json!("auto"), window,
            &[receiver("monitor")], "monitor screen display output second")
            .values(&[(json!("auto"), "Automatic"), (json!("1"), "Screen 1"), (json!("2"), "Screen 2"),
                (json!("3"), "Screen 3"), (json!("4"), "Screen 4")]),
        // Off keeps Alt+Tab and Super on this desktop, as before.
        def("streaming.capture_system_keys", "System shortcuts in the game", Choice, json!("off"), window,
            &[receiver("systemKeys")], "alt tab super system shortcuts keyboard grab")
            .values(&[(json!("off"), "Off"), (json!("fullscreen"), "In fullscreen"), (json!("always"), "Always")])
            .advanced(),
        // Ctrl+Alt+Shift with F, M, C and S stay fixed; these keys avoid them.
        def("streaming.quit_shortcut", "Quit shortcut", Choice, json!("ctrl+alt+shift+q"), window,
            &[receiver("quitShortcut")], "shortcut quit stream keyboard chord")
            .values(&[(json!("ctrl+alt+shift+q"), "Ctrl+Alt+Shift+Q"), (json!("ctrl+alt+shift+w"), "Ctrl+Alt+Shift+W"),
                (json!("ctrl+alt+shift+f4"), "Ctrl+Alt+Shift+F4")])
            .advanced(),
        def("streaming.release_shortcut", "Release input shortcut", Choice, json!("ctrl+alt+shift+z"), window,
            &[receiver("releaseShortcut")], "shortcut release mouse keyboard capture chord")
            .values(&[(json!("ctrl+alt+shift+z"), "Ctrl+Alt+Shift+Z"), (json!("ctrl+alt+shift+x"), "Ctrl+Alt+Shift+X"),
                (json!("ctrl+alt+shift+escape"), "Ctrl+Alt+Shift+Esc")])
            .advanced(),
        def("streaming.video_codec", "Video codec", Choice, json!("auto"), video,
            &[receiver("videoCodec")], "codec video h264 hevc av1 encoding")
            .values(&[(json!("auto"), "Auto"), (json!("h264"), "H.264"), (json!("hevc"), "HEVC"), (json!("av1"), "AV1")]),
        // Off until it is measured on the laptops; Auto falls back by itself.
        def("streaming.zero_copy", "Zero-copy video", Choice, json!("off"), video,
            &[receiver("zeroCopy")], "zero copy dmabuf gpu vaapi upload")
            .values(&[(json!("off"), "Off"), (json!("auto"), "Auto")])
            .advanced(),
        // Linux client presentation. Auto: off when the screen refreshes slower than the
        // stream, else on only for Smoothest. MYGS_VSYNC still overrides it.
        def("streaming.vsync", "V-Sync", Choice, json!("auto"), video,
            &[receiver("vsync")], "vsync v-sync tearing refresh")
            .values(&[(json!("auto"), "Auto"), (json!("on"), "On"), (json!("off"), "Off")])
            .advanced(),
        // This device's screen, not the host's `display.vrr`: frames show as they arrive.
        def("streaming.vrr", "Variable refresh rate", Switch, json!(false), video,
            &[receiver("adaptiveSync")], "vrr variable refresh g-sync adaptive sync")
            .advanced(),
        // Stored as `bitrateKbps`; 0 is Automatic. The "Automatic bitrate" switch is a view of
        // 0, not a second setting.
        def("streaming.bitrate", "Bitrate", Stepper, json!(0), video,
            &[receiver("bitrateKbps / 1000")], "bitrate automatic mbps quality")
            .range(0, 360, 1).steps(&BITRATE_STEPS).unit("Mbps"),
        // This device's own top for Automatic bitrate, sent with each stream request as
        // `max-mbps-<n>`; 0 leaves it to the host. A manual Bitrate ignores it. The host's
        // `hosting.max_bitrate` is the owner's ceiling over every device.
        def("streaming.max_bitrate", "Maximum bitrate", Choice, json!(0), video,
            &[receiver("maxBitrateMbps")], "maximum bitrate cap limit automatic mbps wifi")
            .values(&[(json!(0), "Automatic"), (json!(20), "20 Mbps"), (json!(30), "30 Mbps"),
                (json!(40), "40 Mbps"), (json!(50), "50 Mbps"), (json!(60), "60 Mbps"),
                (json!(80), "80 Mbps"), (json!(100), "100 Mbps"), (json!(150), "150 Mbps")]),
        def("streaming.audio_codec", "Audio codec", Choice, json!("opus"), audio,
            &[receiver("audioCodec")], "audio codec opus pcm dolby digital ac3 arc soundbar bitstream")
            // Dolby: an Android TV whose output passes AC3 or E-AC3 through and plays no
            // multichannel PCM (HDMI ARC); anywhere else it plays as Opus. Never automatic:
            // its 32 ms frames add latency.
            .values(&[(json!("opus"), "Opus"), (json!("pcm"), "PCM"),
                (json!("dolby"), "Dolby Digital (Android TV)")])
            .advanced(),
        // Surround needs a host and a device that both take it; anything else plays stereo.
        def("streaming.audio_channels", "Sound layout", Choice, json!("stereo"), audio,
            &[receiver("audioChannels")], "surround sound 5.1 7.1 stereo channels speakers")
            .values(&[(json!("stereo"), "Stereo"), (json!("5.1"), "5.1 surround"),
                (json!("7.1"), "7.1 surround")]),
        // Android only: a normal-latency AudioTrack with an effect session, so the system equalizer applies; Off keeps the low latency track.
        def("streaming.system_audio_effects", "System audio effects", Switch, json!(false), audio,
            &[(Device, "Android tv_settings system_audio_effects".into())], "android equalizer dolby audio effects sound processing")
            .advanced(),
        def("streaming.mute_unfocused", "Mute when not focused", Switch, json!(false), audio,
            &[receiver("muteUnfocused")], "mute sound audio focus background unfocused window"),
        // This device's microphone to the game on the host; nothing is captured while Off
        // (build list 150).
        def("streaming.microphone", "Microphone", Switch, json!(false), audio,
            &[receiver("microphone")], "microphone mic voice chat talk"),
        // Off keeps the sound on the host (or nowhere); a host without audio-off-v1 still sends it.
        def("streaming.audio", "Stream audio", Switch, json!(true), audio,
            &[receiver("streamAudio")], "audio sound off mute stream host speakers"),
        // 10 ms halves audio packets and decode calls for a slow device; 5 ms more delay.
        def("streaming.audio_frame", "Audio packet length", Choice, json!("5"), audio,
            &[receiver("audioFrame")], "audio packet length frame duration 5 10 ms slow device")
            .values(&[(json!("5"), "5 ms"), (json!("10"), "10 ms")])
            .advanced(),
        def("streaming.latency", "Picture & audio latency", Choice, json!("balanced"), delivery,
            &[receiver("latency")], "latency smooth delay")
            .values(&[(json!("low"), "Lowest latency"), (json!("balanced"), "Balanced"), (json!("quality"), "Smoothest")])
            // Auto replaces both (smart defaults step 5).
            .on("android", json!("low")),
        def("streaming.fec", "Forward error correction", Choice, json!("adaptive"), delivery,
            &[receiver("fec")], "fec error correction loss")
            .values(&[(json!("adaptive"), "Adaptive"), (json!("on"), "On"), (json!("off"), "Off")])
            .advanced(),
        def("streaming.stats_overlay", "Stream stats overlay", Switch, json!(false), delivery,
            &[receiver("statsOverlay")], "stream stats diagnostic overlay"),
        def("streaming.wifi_guard", "Wi-Fi tuning", Choice, json!("auto"), delivery,
            &[receiver("wifiGuard")], "wifi wi-fi power save scan drop")
            .values(&[(json!("auto"), "Auto"), (json!("off"), "Off")])
            .advanced(),
        // Android only: Auto shows one frame per screen refresh in every Latency choice; Off is the newest-frame path.
        def("streaming.frame_pacing", "Frame pacing", Choice, json!("auto"), display,
            &[(Device, "Android tv_settings frame_pacing".into())], "android frame pacing vsync refresh smooth")
            .values(&[(json!("auto"), "Auto"), (json!("off"), "Off")]),
        // Android only: the receiver switches its screen mode to fit the stream's frame rate.
        // One choice: Match never lowers the screen's rate; the last
        // value is the old "Allow refresh rate reduction".
        def("streaming.match_refresh", "Match refresh rate", Choice, json!("match"), display,
            &[(Device, "Android tv_settings match_refresh_mode".into())], "android refresh rate match screen hz lower reduction")
            .values(&[(json!("off"), "Off"), (json!("match"), "Match"), (json!("lower"), "Match and allow lower")]),
        // used only where the receiver's decoder plays 4:4:4 and the host encodes it.
        def("streaming.chroma", "Chroma", Choice, json!("420"), video,
            &[receiver("chroma")], "chroma 444 4:4:4 yuv sharp text colour edges desktop")
            .values(&[(json!("420"), "4:2:0"), (json!("444"), "4:4:4")])
            .advanced(),
        def("streaming.show_on_host", "Show game on host", Switch, json!(false), output,
            &[receiver("showHost")], "show host screen output"),
        def("streaming.host_audio", "Play sound on host", Switch, json!(false), output,
            &[receiver("hostAudio")], "sound audio host speakers"),
        def("input.controller", "Controller", Text, json!(""), controller,
            &[play("controller"), receiver("controller")], "")
            .max_len(256).hidden(),
        // Null: the host decides from the game's files (`startup_pads`).
        def("input.reserve_controllers", "Controllers at start", Choice, Value::Null, controller,
            &[per_game("reserveControllers")], "controllers start players gamepads reserve")
            .values(&[(Value::Null, "Automatic"), (json!(true), "Always four"),
                (json!(false), "Only connected")]),
        // Per game only. Automatic: the launcher emulator's plan, else the pad that
        // arrives (`myinput::output::emulator_for`). A stored "plain" no longer fits: Automatic.
        // Xbox 360: a wired Xbox 360 pad, for games that number buttons by position.
        def("input.virtual_pad", "Virtual controller", Choice, json!("auto"), controller,
            &[per_game("virtualPad")], "virtual controller type xbox 360 dualsense emulate")
            .values(&[(json!("auto"), "Automatic"), (json!("xbox"), "Xbox"),
                (json!("xbox_360"), "Xbox 360"), (json!("dualsense"), "DualSense"),
                (json!("dualshock4"), "DualShock 4")]),
        def("input.pad_substitutions", "Combos for missing buttons", Switch, json!(true), controller,
            &[compat("padSubstitutions")], "touchpad guide home combo select back start missing buttons"),
        // Off: many games use a held Start (`myinput::pad_mouse`).
        def("input.pad_mouse_hold", "Hold Start for mouse mode", Switch, json!(false), controller,
            &[per_game("padMouseHold"), compat("padMouseHold")], "gamepad mouse pointer cursor click start hold desktop launcher"),
        def("input.swap_face_buttons", "Swap face buttons", Switch, json!(false), controller,
            &[receiver("swapFaceButtons")], "swap face buttons a b x y nintendo flip"),
        // Controller shortcuts of the Linux client (`client_io::pad_combos`): one chord each,
        // from a fixed list, or Off.
        def("streaming.pad_leave", "Leave stream", Choice, json!("start+select+lb+rb"), controller,
            &[receiver("padLeave")], "controller gamepad combo shortcut quit leave stream start select")
            .values(&[(json!("start+select+lb+rb"), "Start+Select+LB+RB"),
                (json!("start+select+l3+r3"), "Start+Select+L3+R3"), (json!("off"), "Off")])
            .advanced(),
        def("streaming.pad_stats", "Stream stats", Choice, json!("select+lb+rb+x"), controller,
            &[receiver("padStats")], "controller gamepad combo shortcut stats overlay select")
            .values(&[(json!("select+lb+rb+x"), "Select+LB+RB+X"),
                (json!("select+lb+rb+y"), "Select+LB+RB+Y"), (json!("off"), "Off")])
            .advanced(),
        def("streaming.swap_mouse_buttons", "Swap mouse buttons", Switch, json!(false), controller,
            &[receiver("swapMouseButtons")], "swap mouse buttons left right left-handed"),
        def("streaming.reverse_scroll", "Reverse scroll", Switch, json!(false), controller,
            &[receiver("reverseScroll")], "reverse scroll wheel natural direction mouse"),
        // Android only: the receiver's own USB driver for a wired Xbox pad the device does not list as a controller.
        def("input.xbox_usb_driver", "Xbox USB driver", Choice, json!("auto"), controller,
            &[(Device, "Android tv_settings xbox_usb_driver".into())], "android xbox usb wired controller driver 360 one")
            .values(&[(json!("auto"), "Auto"), (json!("off"), "Off")]),
        // Android phone only: the screen as a trackpad, or direct touch with the absolute pointer of an input-v2 host.
        def("input.touch_mode", "Touch mode", Choice, json!("trackpad"), controller,
            &[(Device, "Android tv_settings touch_mode".into())], "android phone touch screen trackpad direct absolute pointer")
            .values(&[(json!("trackpad"), "Trackpad"), (json!("direct"), "Direct touch")]),
        def("input.touch_sensitivity", "Touch sensitivity", Stepper, json!(100), controller,
            &[(Device, "Android tv_settings touch_sensitivity".into())], "android phone touch trackpad pointer speed sensitivity")
            .range(50, 300, 25).unit("%"),
        // Android only: the overlay's Controls rows, now defined once so a game can keep its own.
        def("input.deadzone", "Stick deadzone", Stepper, json!(5), controller,
            &[(Device, "Android tv_settings deadzone".into())], "android stick deadzone drift")
            .range(0, 30, 5).unit("%"),
        def("input.capture_mouse", "Capture mouse", Switch, json!(true), controller,
            &[(Device, "Android tv_settings capture_mouse".into())], "android mouse capture lock raw pointer"),
        // Android only: the overlay's performance bar and where it sits.
        def("streaming.stats_bar", "Performance bar", Switch, json!(false), delivery,
            &[(Device, "Android tv_settings stats".into())], "android performance bar stats figures"),
        def("streaming.stats_position", "Bar position", Choice, json!("top_centre"), delivery,
            &[(Device, "Android tv_settings stats_position".into())], "android performance bar position place")
            .values(&[(json!("top_centre"), "Top centre"), (json!("top_left"), "Top left"),
                (json!("top_right"), "Top right"), (json!("bottom_centre"), "Bottom centre"),
                (json!("bottom_left"), "Bottom left"), (json!("bottom_right"), "Bottom right")])
            .visible_if("streaming.stats_bar", json!(true)),
        // Android phone only: the on-screen controller and where a game's rumble plays.
        def("input.on_screen", "On-screen controller", Choice, json!("auto"), controller,
            &[(Device, "Android tv_settings on_screen".into())], "android phone on-screen touch controller pad")
            .values(&[(json!("auto"), "Auto"), (json!("on"), "On"), (json!("off"), "Off"),
                (json!("both"), "With controller")]),
        def("input.haptics", "Vibration", Choice, json!("both"), controller,
            &[(Device, "Android tv_settings haptics".into())], "android phone vibration rumble haptics")
            .values(&[(json!("off"), "Off"), (json!("controller"), "Controller"), (json!("phone"), "Phone"),
                (json!("both"), "Both")]),
        def("input.haptic_strength", "Vibration strength", Choice, json!(2), controller,
            &[(Device, "Android tv_settings haptic_strength".into())], "android phone vibration rumble strength")
            .values(&[(json!(1), "Light"), (json!(2), "Medium"), (json!(3), "Strong")]),
        // Android phone only: stream the screen less its camera cutout.
        def("display.avoid_cutout", "Avoid cutout", Switch, json!(false), display,
            &[(Device, "Android tv_settings avoid_cutout".into())], "android phone cutout notch camera"),
        // Android phone only: on Home the stream keeps playing in a small window.
        def("app.picture_in_picture", "Picture in picture", Switch, json!(false), delivery,
            &[(Device, "Android tv_settings picture_in_picture".into())], "android phone picture in picture pip window home"),
        // Hosting: this host (streaming.ini, legacy-host-contract 2.3).
        def("hosting.name", "Host name", Text, json!(""), connection,
            &[ini("[host] name")], "name host")
            .max_len(40),
        def("hosting.port", "Port", Port, json!(48189), connection,
            &[ini("[host] port")], "port quic network")
            .range(1024, 65535, 1).advanced(),
        // The UDP media port a firewall must allow; the host takes a random one if it is busy.
        def("hosting.media_port", "Media port", Port, json!(48190), connection,
            &[ini("[host] media_port")], "port udp media firewall network")
            .range(1024, 65535, 1).advanced(),
        // Empty listens on every address (IPv4 and IPv6); else an address or interface name.
        def("hosting.bind", "Listen on", Text, json!(""), connection,
            &[ini("[host] bind")], "bind listen interface address network ipv6 ipv4 tailscale wired")
            .max_len(64).advanced(),
        def("host.quiet_while_streaming", "Quiet mode while streaming", Switch, json!(true), session,
            &[ini("[host] quiet_while_streaming")], "quiet background sync artwork"),
        // Auto marks media for the Wi-Fi video queue on home-network routes only. Off by
        // default: marked 4K video stalled the owner's Wi-Fi.
        def("streaming.qos", "Network priority marking", Choice, json!("off"), connection,
            &[ini("[host] qos")], "qos dscp priority marking wifi router")
            .values(&[(json!("auto"), "Auto (home network)"), (json!("off"), "Off")])
            .advanced(),
        // Auto lets a keyframe too big for half a frame time spread over up to a full one.
        def("streaming.keyframe_pacing", "Large frame pacing", Choice, json!("auto"), connection,
            &[ini("[host] keyframe_pacing")], "pacing keyframe burst large frame spread send")
            .values(&[(json!("auto"), "Auto (up to a frame)"), (json!("half_frame"), "Half a frame")])
            .advanced(),
        // Auto sends each pacing slot with one GSO or sendmmsg call; Off is today's loop
        // until measured (build list 66).
        def("hosting.udp_batching", "Batched sends", Choice, json!("off"), connection,
            &[ini("[host] udp_batching")], "udp batch gso sendmmsg syscall send cpu")
            .values(&[(json!("off"), "Off"), (json!("auto"), "Auto")])
            .advanced(),
        // Asks the router to open the QUIC and media ports. So it
        // ships Off and only the local control socket sets it (build list 149).
        def("hosting.internet_play", "Internet play", Switch, json!(false), connection,
            &[ini("[host] internet_play")], "internet remote outside port mapping upnp nat router public")
            .advanced(),
        // Empty learns the public address from the router.
        def("hosting.public_address", "Public address", Text, json!(""), connection,
            &[ini("[host] public_address")], "internet public address ip remote outside")
            .max_len(45).advanced(),
        // Owner-only (`port_mapping::owner_only`): other devices cannot change them.
        def("hosting.remote_install", "Allow other devices to install games here", Switch, json!(true), session,
            &[ini("[host] remote_install")], "remote install download other devices"),
        def("hosting.remote_uninstall", "Allow other devices to remove games here", Switch, json!(true), session,
            &[ini("[host] remote_uninstall")], "remote uninstall remove other devices"),
        // Controller input from a remote device is not desktop activity (build list 14).
        def("hosting.keep_awake", "Keep host awake", Switch, json!(true), session,
            &[ini("[host] keep_awake")], "sleep suspend idle lock awake"),
        // Build list row 129. On by default.
        def("hosting.stream_notices", "Stream notices", Switch, json!(true), session,
            &[compat("streamNotices")], "notification stream started ended device remote"),
        // `MYGS_LOG_LEVEL` in the host's environment wins over it.
        def("hosting.log_level", "Host logs", Choice, json!("normal"), session,
            &[ini("[host] log_level")], "log logs diagnostics detailed verbose quiet")
            .values(&[(json!("quiet"), "Quiet"), (json!("normal"), "Normal"), (json!("detailed"), "Detailed")])
            .advanced(),
        // The host's own stream defaults duplicated the streaming.* device choices. No row
        // shows or writes them, but the stored values stay the host's fallback whenever a
        // client sends no value (the desktop's Automatic bitrate sends none; codec, FEC and
        // host outputs are optional). They are kept on purpose: the owner's tuned values live
        // in streaming.ini (docs/streaming/README.md, Client options).
        def("hosting.capture_resolution", "Capture resolution", Choice, json!("Native"), host_stream,
            &[ini("[quality] resolution")], "capture resolution host")
            .values(&[(json!("Native"), "Native"), (json!("1080p"), "1080p"), (json!("1440p"), "1440p")])
            .retire(HOST_STREAM_RETIRED),
        def("hosting.fps", "Host frame rate", Choice, json!(60), host_stream,
            &[ini("[quality] fps")], "frame rate fps host")
            .values(&[(json!(30), "30"), (json!(60), "60"), (json!(90), "90"), (json!(120), "120")])
            .retire(HOST_STREAM_RETIRED),
        def("hosting.bitrate", "Host bitrate", Number, json!(30), host_stream,
            &[ini("[quality] bitrate")], "bitrate host mbps")
            .range(1, 360, 1).unit("Mbps").retire(HOST_STREAM_RETIRED),
        def("hosting.codec", "Host video codec", Choice, json!("HEVC"), host_stream,
            &[ini("[quality] codec")], "codec host hevc h264 av1")
            .values(&[(json!("HEVC"), "HEVC"), (json!("H264"), "H.264"), (json!("AV1"), "AV1")])
            .retire(HOST_STREAM_RETIRED),
        def("hosting.fec", "Host error correction", Switch, json!(false), host_stream,
            &[ini("[quality] fec")], "fec error correction host")
            .retire(HOST_STREAM_RETIRED),
        def("hosting.audio_codec", "Host audio codec", Choice, json!("opus"), host_stream,
            &[ini("[audio] codec")], "audio codec host opus pcm")
            .values(&[(json!("opus"), "Opus"), (json!("raw_pcm"), "PCM")])
            .retire(HOST_STREAM_RETIRED),
        def("hosting.local_audio", "Host audio monitor", Switch, json!(false), host_stream,
            &[ini("[audio] local_monitor")], "audio monitor host local")
            .retire(HOST_STREAM_RETIRED),
        def("hosting.show_local", "Host display", Switch, json!(false), host_stream,
            &[ini("[display] show_local")], "display show local host")
            .retire(HOST_STREAM_RETIRED),
        // Host hardware: what only the host can choose.
        def("hosting.encoder", "Encoder", Choice, json!("auto"), host_hardware,
            &[ini("[quality] encoder")], "encoder nvenc vaapi quick sync qsv amf vulkan software gpu")
            .values(&[(json!("auto"), "Automatic"), (json!("nvenc"), "NVENC"), (json!("vaapi"), "VA-API"),
                (json!("qsv"), "Quick Sync"), (json!("amf"), "AMF"), (json!("vulkan"), "Vulkan"),
                (json!("software"), "Software")])
            // Stays Automatic and off the screen until the streaming settings are revisited
            .hidden(),
        // Automatic (empty) or a device name; devices come from hosting.devices; the
        // client adds Automatic and any stored name the list lacks.
        def("hosting.adapter", "Graphics adapter", Choice, json!(""), host_hardware,
            &[ini("[quality] adapter")], "adapter gpu graphics")
            .values_from("hosting.devices").max_len(256).advanced(),
        def("hosting.local_audio_sink", "Host audio output", Choice, json!(""), host_hardware,
            &[ini("[audio] local_sink")], "audio sink output host")
            .values_from("hosting.devices").max_len(256),
        // Build list row 2: raise the stream processes through RTKit or nice.
        def("hosting.stream_priority", "Stream priority", Choice, json!("auto"), host_hardware,
            &[ini("[host] stream_priority")], "priority nice realtime rtkit gamescope")
            .values(&[(json!("off"), "Off"), (json!("auto"), "Automatic"),
                (json!("realtime"), "Automatic, realtime Gamescope")])
            .advanced(),
        // Build list row 49: a real test encode per encoder, codec and depth, kept per driver.
        def("hosting.encoder_probe", "Encoder probe", Choice, json!("auto"), host_hardware,
            &[ini("[quality] encoder_probe")], "encoder probe capability codec av1 hevc 10-bit")
            .values(&[(json!("auto"), "Automatic"), (json!("off"), "Off")])
            .advanced(),
        // Build list rows 73, 74 and 59: host encoder tuning, all off by default.
        def("hosting.vbv_allowance", "Rate buffer allowance", Choice, json!(0), host_hardware,
            &[ini("[quality] vbv_allowance")], "vbv buffer frame size cap allowance burst quality")
            .values(&[(json!(0), "One frame"), (json!(25), "+25%"), (json!(50), "+50%"),
                (json!(100), "+100%")])
            .advanced(),
        def("hosting.nvenc_spatial_aq", "NVENC spatial AQ", Switch, json!(false), host_hardware,
            &[ini("[quality] nvenc_spatial_aq")], "nvenc spatial adaptive quantization aq quality")
            .advanced(),
        def("hosting.nvenc_multipass", "NVENC two-pass", Switch, json!(false), host_hardware,
            &[ini("[quality] nvenc_multipass")], "nvenc multi pass two pass quarter resolution")
            .advanced(),
        // Direct NVENC (SDK) for GPU frames, and build list row 69: split-frame encoding on
        // GPUs with more than one encoder engine. GStreamer stays the default.
        def("hosting.nvenc_backend", "NVENC encoder", Choice, json!("gstreamer"), host_hardware,
            &[ini("[quality] nvenc_backend")], "nvenc backend direct sdk gstreamer encoder")
            .values(&[(json!("gstreamer"), "GStreamer"), (json!("direct"), "Direct")])
            .advanced(),
        def("hosting.nvenc_split_frame", "NVENC split-frame encoding", Choice, json!("auto"),
            host_hardware, &[ini("[quality] nvenc_split_frame")],
            "nvenc split frame encoding 4k 120 engines")
            .values(&[(json!("auto"), "Automatic"), (json!("off"), "Off")])
            .advanced(),
        // Build list rows 110 and 125: the owner's ceiling over every device's request, for a
        // weak upload link or a weak GPU. No limit by default.
        def("hosting.max_bitrate", "Maximum bitrate", Choice, json!(0), host_hardware,
            &[ini("[quality] max_bitrate")], "maximum bitrate limit cap upload mbps")
            .values(&[(json!(0), "No limit"), (json!(10), "10 Mbps"), (json!(20), "20 Mbps"),
                (json!(30), "30 Mbps"), (json!(50), "50 Mbps"), (json!(80), "80 Mbps"),
                (json!(120), "120 Mbps")])
            .advanced(),
        // A host preference, so it sits with the host's rates, not with this device's Bitrate.
        // Video is today's meaning; Total leaves room for parity, audio and packet overhead
        // inside a manual rate, so the picture gets less. Automatic is not affected.
        def("streaming.bitrate_meaning", "Manual bitrate counts", Choice, json!("video"),
            host_hardware,
            &[ini("[host] bitrate_meaning")], "bitrate budget total wire parity fec overhead manual")
            .values(&[(json!("video"), "Video"), (json!("total"), "Total on the wire")])
            .advanced(),
        def("hosting.max_resolution", "Maximum stream resolution", Choice, json!("none"),
            host_hardware, &[ini("[quality] max_resolution")],
            "maximum resolution limit cap size gpu 1080p 1440p 4k")
            .values(&[(json!("none"), "No limit"), (json!("1080p"), "1080p"),
                (json!("1440p"), "1440p"), (json!("2160p"), "4K")])
            .advanced(),
        def("hosting.min_frame_rate", "Minimum frame rate on still screens", Switch, json!(false),
            host_hardware, &[ini("[quality] min_frame_rate")],
            "minimum frame rate still static screen repeat freeze")
            .advanced(),
        // Downloads: the shared scheduler.
        def("downloads.parallel", "Parallel downloads", Number, json!(3), downloads,
            &[queue("maxParallel")], "parallel downloads queue concurrent")
            .range(1, 32, 1),
        def("downloads.pause_while_gaming", "Pause while gaming", Switch, json!(true), downloads,
            &[queue("pauseWhileGaming")], "pause gaming downloads"),
        // One rule for every source: the game panel may override it for one game.
        def("downloads.automatic_updates", "Automatic updates", Switch, json!(false), downloads,
            &[queue("automaticUpdates"), per_game("automaticUpdates")], "automatic updates"),
        // An extension game's update channel; the choices are the game's `channels` in
        // the library, and an unset or unknown value follows the first.
        def("game.channel", "Update channel", Choice, Value::Null, downloads,
            &[per_game("channel")], "update channel stable nightly version")
            .values_from("library.channels").max_len(32),
        // Storage: one list of game locations for every store, managed by the
        // `locations.*` ops (add, remove, default), not written here.
        def("storage.default_location", "Game locations", Path, Value::Null, storage,
            &[(Host, "<data>/mygs/locations.json default".into())], "location folder directory storage install")
            .values_from("locations.list"),
        // The per-store folders left the registry: the game locations replace
        // them, and each store still reads its own older folder file itself.
        // One language for every store with a per-game override. The per-store rows
        // (Steam content language, Steam game content, Epic game language) collapse here.
        // Choices come from the stores (`store.extra-action`, the store's `languages` place);
        // the global value lives in the store that keeps one.
        def("language", "Game language", Choice, json!("english"), language,
            &[
                (Host, "mygs/steam/content-settings.json language".into()),
                (Game, "mygs/steam/content-game-<app>.json language; mygs/epic/settings.json <app>.language".into()),
            ], "language game download audio text")
            .values_from("store.extra-action").max_len(32),
        // Compatibility tools. The default for new games is `latest:<family>` or an
        // installed Proton's path (`mygs_runners::default_runtime_value`); with nothing
        // stored the host reads Latest of the family families.toml marks default, so the
        // registry names none. Changing it pins the games that follow it first
        // (`mygs_runners::pin_then_set_default`).
        def("compatibility.default_runtime", "Default for new games", Choice, Value::Null, proton,
            &[compat("version")], "proton default version new games family")
            .values_from("compatibility.runners").max_len(1024),
        def("compatibility.runtime", "Compatibility tool", Choice, Value::Null, game_advanced,
            &[per_game("runtime")], "proton wine runtime version tool")
            .values_from("compatibility.runners").advanced(),
        def("compatibility.components", "Graphics components", Choice, Value::Null, game_advanced,
            &[per_game("components"), compat("components")], "dxvk vkd3d components")
            .values_from("compatibility.components").advanced(),
        // Epic's per-game `extraArgs` in mygs/epic/settings.json is the migrated legacy copy.
        def("compatibility.launch_arguments", "Launch arguments", List, json!([]), game_advanced,
            &[per_game("extraArgs")], "launch arguments args command line")
            .max_len(8192).max_items(256).advanced(),
        def("compatibility.environment_variables", "Environment variables", List, json!([]),
            game_advanced, &[per_game("env")], "environment variables env")
            .max_len(4096).max_items(64).environment().advanced(),
        def("compatibility.environment", "Windows environment", Text, Value::Null, game_advanced,
            &[per_game("environmentId")], "prefix environment wine bottle")
            .values_from("compatibility.environments.list").max_len(128).advanced()
            .command_like(),
        // Store-owned keys (group `store`): a store lists them in its extras and the client
        // shows them with that store; the keys keep their stored values.
        // Per game only: the host always routes as Automatic, with no default to choose.
        def("steam.launch_mode", "Launch mode", Choice, json!("auto"), store,
            &[(Game, "mygs/steam/game-policies/<app>.json backend".into())],
            "steam launch standalone client mode")
            .values(&[(json!("auto"), "Automatic"), (json!("hybrid"), "Steam client"), (json!("standalone"), "Standalone")])
            .advanced(),
        // Epic's own `umuExecutable`, `customRunnerPaths` and `defaultRunner` in
        // mygs/epic/config.json are migrated copies of these.
        def("compatibility.umu_executable", "UMU executable", Path, Value::Null, tools,
            &[compat("umuExecutable")], "umu launcher executable path")
            .advanced(),
        def("compatibility.custom_runtimes", "Custom runtime executables", List, json!([]), tools,
            &[compat("customRunnerPaths")], "custom runtime wine proton executable path")
            .max_items(64).advanced(),
        def("epic.legendary_executable", "Legendary executable", Path, Value::Null, store,
            &[(Host, "mygs/epic/config.json legendaryExecutable".into())], "legendary epic executable")
            .advanced(),
        // Esync and Fsync are always on since P2; Epic's per-game copies too.
        def("compatibility.esync", "Esync", Switch, json!(true), tools,
            &[compat("esync")], "esync sync")
            .retire("Always on; Proton falls back by itself"),
        def("compatibility.fsync", "Fsync", Switch, json!(true), tools,
            &[compat("fsync")], "fsync sync")
            .retire("Always on; Proton falls back by itself"),
    ];
    let mut all: Vec<Definition> = all
        .into_iter()
        .map(|b| {
            let mut def = b.0;
            if DEVICE_GAME_KEYS.contains(&def.key.as_str()) && !def.stored_at(GameOnDevice) {
                def.stores.insert(
                    0,
                    Store {
                        scope: GameOnDevice,
                        location: DEVICE_GAME.into(),
                    },
                );
                def.scope = GameOnDevice;
            }
            def
        })
        .collect();
    forms::apply(&mut all);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expert_rows_are_advanced() {
        // Smart defaults: the delivery knobs and host plumbing leave the
        // everyday pages.
        let expert = [
            "streaming.fec",
            "streaming.wifi_guard",
            "streaming.vsync",
            "streaming.vrr",
            "streaming.capture_system_keys",
            "streaming.quit_shortcut",
            "streaming.release_shortcut",
            "streaming.audio_codec",
            "streaming.audio_frame",
            "hosting.port",
            "hosting.media_port",
            "hosting.udp_batching",
            "hosting.internet_play",
            "hosting.public_address",
            "hosting.adapter",
            "hosting.stream_priority",
            "hosting.encoder_probe",
            "hosting.vbv_allowance",
            "hosting.nvenc_spatial_aq",
            "hosting.nvenc_multipass",
            "hosting.nvenc_backend",
            "hosting.nvenc_split_frame",
            "hosting.max_bitrate",
            "hosting.max_resolution",
            "hosting.min_frame_rate",
        ];
        for key in expert {
            assert!(find(key).unwrap().advanced, "{key}");
        }
        let everyday = [
            "display.resolution",
            "display.fps",
            "display.hdr",
            "streaming.video_codec",
            "streaming.bitrate",
            "streaming.latency",
            "streaming.stats_overlay",
            "hosting.name",
            "hosting.local_audio_sink",
        ];
        for key in everyday {
            assert!(!find(key).unwrap().advanced, "{key}");
        }
    }

    #[test]
    fn a_platform_default_wins_only_on_its_platform() {
        let on = |key: &str, platform: &str| find(key).unwrap().default_for(platform).clone();
        for platform in ["desktop", "android"] {
            assert_eq!(on("appearance.sounds", platform), json!(true));
            assert_eq!(on("streaming.stats_overlay", platform), json!(false));
        }
        assert_eq!(on("appearance.sound_volume", "desktop"), json!(70));
        assert_eq!(on("appearance.sound_volume", "android"), json!(80));
        assert_eq!(on("display.hdr", "desktop"), json!(false));
        assert_eq!(on("display.hdr", "android"), json!(true));
        assert_eq!(on("streaming.latency", "desktop"), json!("balanced"));
        assert_eq!(on("streaming.latency", "android"), json!("low"));
        assert_eq!(on("appearance.sound_volume", "console"), json!(70));
        // A phone or TV default falls back to Android's.
        assert_eq!(on("streaming.latency", "tv"), json!("low"));
        assert_eq!(on("display.fps", "tv"), json!(60));
        assert_eq!(on("display.fps", "phone"), json!(-1));
        assert_eq!(on("appearance.library_layout", "tv"), json!("shelf"));
        for def in definitions() {
            for (platform, value) in &def.platform_defaults {
                assert!(
                    ["desktop", "android", "phone", "tv"].contains(&platform.as_str()),
                    "{}",
                    def.key
                );
                // A form's own default is one of its own choices (Display refresh).
                let own = def.form_values.iter().any(|f| {
                    f.forms.iter().any(|form| form.platform() == platform)
                        && f.values.iter().any(|c| c.value == *value)
                });
                assert!(
                    own || def.check(value).as_ref() == Some(value),
                    "{}",
                    def.key
                );
            }
        }
    }

    /// Every Android store names a preference `ClientSettings.kt` keeps (`tv_settings`).
    #[test]
    fn android_stores_name_existing_prefs() {
        const PREFS: [&str; 40] = [
            "resolution",
            "fps",
            "codec",
            "bitrate_mbps",
            "max_bitrate_mbps",
            "avoid_cutout",
            "hdr",
            "updates.check_host",
            "sounds",
            "volume",
            "reduced_motion",
            "language",
            "stats",
            "stats_position",
            "audio_codec",
            "audio_channels",
            "latency",
            "fec",
            "capture_mouse",
            "xbox_usb_driver",
            "picture_in_picture",
            "stats_overlay",
            "frame_pacing",
            "match_refresh_mode",
            "system_audio_effects",
            "chroma",
            "stream_audio",
            "audio_frame",
            "library_layout",
            "on_screen",
            "haptics",
            "haptic_strength",
            "swap_face_buttons",
            "swap_mouse_buttons",
            "reverse_scroll",
            "touch_mode",
            "touch_sensitivity",
            "microphone",
            "deadzone",
            "picture_fit",
        ];
        let mut named = std::collections::BTreeSet::new();
        for def in definitions() {
            let android: Vec<_> = def
                .stores
                .iter()
                .filter_map(|s| s.location.strip_prefix("Android tv_settings "))
                .collect();
            for pref in &android {
                assert!(PREFS.contains(pref), "{}: {pref}", def.key);
                assert!(named.insert(*pref), "{pref} named twice");
            }
            // The desktop's own store stays the first one it finds.
            if let Some(first) = def.stores.iter().find(|s| s.scope == Scope::Device)
                && def.forms.contains(&Form::Desktop)
            {
                assert!(!first.location.starts_with("Android"), "{}", def.key);
            }
            // Every row a phone or TV draws is one Android keeps.
            if def.forms.iter().any(|f| *f != Form::Desktop) {
                assert_eq!(android.len(), 1, "{}", def.key);
            }
        }
        assert_eq!(named.len(), PREFS.len());
        assert!(find("input.xbox_usb_driver").unwrap().forms.is_empty());
    }

    #[test]
    fn standard_keys_are_unique_and_keep_their_pinned_stores() {
        use mygs_page::standard::KEYS;

        let rows: Vec<_> = definitions()
            .iter()
            .filter(|def| KEYS.contains(&def.key.as_str()))
            .map(|def| def.key.as_str())
            .collect();
        assert_eq!(rows, KEYS);

        for (key, default, choices) in [
            (
                "display.resolution",
                json!("current"),
                json!(["1280x720", "1920x1080", "2560x1440", "3840x2160"]),
            ),
            (
                "display.fps",
                json!(60),
                json!([30, 60, 90, 120, 144, 165, 240, 360]),
            ),
            (
                "display.refresh_rate",
                Value::Null,
                json!([null, 60, 120, 144, 165, 240, 360]),
            ),
            ("display.vrr", json!(false), json!([])),
            ("display.hdr", json!(false), json!([])),
            ("perf.upscaling", json!(false), json!([])),
            (
                "perf.upscaler",
                json!("none"),
                json!(["none", "dlss", "fsr", "xess"]),
            ),
            (
                "perf.render_scale",
                json!(100),
                json!([33, 50, 59, 67, 77, 100, 150, 200]),
            ),
            (
                "perf.low_latency",
                json!("off"),
                json!(["off", "on", "boost"]),
            ),
            (
                "perf.frame_generation",
                json!("off"),
                json!(["off", "2x", "3x", "4x"]),
            ),
        ] {
            let def = find(key).unwrap();
            assert_eq!(def.default, default, "{key}");
            let values: Vec<_> = def.values.iter().map(|choice| &choice.value).collect();
            assert_eq!(
                values,
                choices.as_array().unwrap().iter().collect::<Vec<_>>(),
                "{key}"
            );
        }

        for (key, field, pref) in [
            ("display.resolution", "width, height", "resolution"),
            ("display.fps", "fps", "fps"),
            ("display.hdr", "hdr", "hdr"),
        ] {
            let stores: Vec<_> = find(key)
                .unwrap()
                .stores
                .iter()
                .map(|store| (store.scope, store.location.clone()))
                .collect();
            assert_eq!(
                stores,
                [
                    (
                        Scope::GameOnDevice,
                        format!(
                            "mygs/compatibility-games.json <game>.play (this host's own device) {field}"
                        )
                    ),
                    (
                        Scope::Device,
                        format!("mygs-desktop/desktop.json settings.receiver {field}")
                    ),
                    (Scope::Device, format!("Android tv_settings {pref}")),
                ],
                "{key}"
            );
        }
        assert_eq!(
            check_write("perf.upscaler", Scope::Device, false, &json!("fsr")).unwrap_err(),
            Refusal::OutOfScope
        );
    }

    #[test]
    fn upscaling_rows_follow_hdr_and_hide_while_off() {
        let keys: Vec<_> = definitions().iter().map(|d| d.key.as_str()).collect();
        let at = |key| keys.iter().position(|k| *k == key).unwrap();
        assert!(
            at("display.hdr") < at("perf.upscaling")
                && at("perf.upscaling") + 1 == at("perf.upscaler")
                && at("perf.upscaler") + 1 == at("perf.render_scale")
                && at("perf.render_scale") < at("perf.low_latency")
        );
        let json = definitions_json();
        let rows = json["definitions"].as_array().unwrap();
        let row = |key: &str| rows.iter().find(|d| d["key"] == key).unwrap();
        for key in ["perf.upscaler", "perf.render_scale"] {
            assert_eq!(
                row(key)["visibleIf"],
                json!({"perf.upscaling": true}),
                "{key}"
            );
        }
        assert!(row("perf.upscaling").get("visibleIf").is_none());
        assert_eq!(row("perf.render_scale")["label"], "Render quality");

        let scale = find("perf.render_scale").unwrap();
        assert_eq!(scale.check(&json!(87)), Some(json!(87)));
        assert_eq!(scale.check(&json!(63.0)), Some(json!(63)));
        assert_eq!(scale.check(&json!(150)), Some(json!(150)), "supersampling");
        for value in [json!(0), json!(201), json!("63")] {
            assert_eq!(scale.check(&value), None, "{value}");
        }
        assert_eq!(
            check_write("perf.upscaling", Scope::Game, true, &json!(true))
                .unwrap()
                .1,
            json!(true)
        );
    }

    /// MyGS decides these; a stored value is never read and a write
    /// is an unknown setting, not a crash.
    #[test]
    fn removed_settings_are_gone_and_their_stored_values_are_ignored() {
        let gone = [
            "appearance.theme",
            "streaming.video_transport",
            "streaming.fec_scheme",
            "streaming.packet_size",
            "streaming.media_encryption",
            "streaming.audio_fec",
            "streaming.loss_recovery",
            "streaming.late_window",
            "streaming.early_loss",
            "streaming.frame_cap",
            "streaming.pacing",
            "streaming.game_mode",
            "streaming.video_decoder",
            "streaming.decoder_operating_rate",
            "streaming.refresh_reduction",
            "streaming.drift_guard",
            "streaming.ten_bit_sdr",
            "streaming.full_range",
            "streaming.pad_combos",
            "streaming.background_pads",
            "streaming.clipboard_sync",
            "input.separate_players",
            "input.max_controllers",
            "hosting.max_viewers",
            "hosting.usb_forwarding",
            "hosting.device_microphone",
            "hosting.run_before",
            "hosting.run_after",
            "hosting.desktop_streaming",
        ];
        let mut layers = Layers::default();
        for key in gone {
            assert!(find(key).is_none(), "{key}");
            assert_eq!(
                check_write(key, Scope::Host, false, &json!(true)).unwrap_err(),
                Refusal::UnknownKey
            );
            for scope in ORDER {
                layers.get_mut(scope).insert(key.into(), json!(false));
            }
        }
        let resolved = resolve_all(&layers);
        assert!(gone.iter().all(|key| !resolved.contains_key(*key)));
        assert_eq!(
            ["low", "balanced", "quality", "other"].map(late_window_ms),
            [40, 80, 120, 80]
        );
    }

    #[test]
    fn stream_notices_are_on_and_match_refresh_is_one_choice() {
        assert_eq!(find("hosting.stream_notices").unwrap().default, json!(true));
        let refresh = find("streaming.match_refresh").unwrap();
        assert_eq!(refresh.default, json!("match"));
        let values: Vec<_> = refresh.values.iter().map(|c| c.value.clone()).collect();
        assert_eq!(values, [json!("off"), json!("match"), json!("lower")]);
        // The old switch's stored `true` does not fit: the default applies.
        assert_eq!(refresh.check(&json!(true)), None);
        for key in ["streaming.match_refresh", "streaming.frame_pacing"] {
            assert_eq!(find(key).unwrap().group, "display", "{key}");
        }
    }

    #[test]
    fn controller_shortcuts_are_advanced_choices_with_off() {
        for (key, default) in [
            ("streaming.pad_leave", "start+select+lb+rb"),
            ("streaming.pad_stats", "select+lb+rb+x"),
        ] {
            let def = find(key).unwrap();
            assert_eq!(def.default, json!(default), "{key}");
            assert!(def.advanced && def.group == "controller", "{key}");
            assert_eq!(def.values.len(), 3, "{key}");
            assert!(def.check(&json!("off")).is_some(), "{key}");
            assert!(def.check(&json!("a+b")).is_none(), "{key}");
        }
    }

    #[test]
    fn standard_registry_preserves_valid_legacy_display_modes() {
        let resolution = find("display.resolution").unwrap();
        assert_eq!(
            resolution.check(&json!("1600x900")),
            Some(json!("1600x900"))
        );
        for value in ["1601x900", "0x0", "abc"] {
            assert_eq!(resolution.check(&json!(value)), None, "{value}");
        }

        let fps = find("display.fps").unwrap();
        assert_eq!(fps.check(&json!(75)), Some(json!(75)));
        for value in [25, 400] {
            assert_eq!(fps.check(&json!(value)), None, "{value}");
        }
    }

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    /// What Settings shows: not hidden, not retired, with a default to set.
    fn shown() -> Vec<&'static Definition> {
        definitions()
            .iter()
            .filter(|d| !d.hidden && d.retire.is_none())
            .collect()
    }

    #[test]
    fn no_key_is_shown_twice_and_no_hosting_key_shadows_a_streaming_key() {
        let mut places = std::collections::BTreeMap::new();
        let mut labels = std::collections::BTreeSet::new();
        for d in shown() {
            assert!(places.insert(&d.key, (&d.category, &d.group)).is_none());
            assert!(
                labels.insert((&d.category, &d.group, &d.label)),
                "{} repeats a label in its group",
                d.key
            );
        }
        // The host's own stream defaults duplicated the streaming.* device choices.
        for key in [
            "hosting.capture_resolution",
            "hosting.fps",
            "hosting.bitrate",
            "hosting.codec",
            "hosting.fec",
            "hosting.audio_codec",
            "hosting.local_audio",
            "hosting.show_local",
        ] {
            assert!(find(key).unwrap().retire.is_some(), "{key} is still shown");
        }
        let streaming: Vec<&str> = shown()
            .into_iter()
            .filter(|d| d.key.starts_with("streaming."))
            .map(|d| &d.key["streaming.".len()..])
            .collect();
        for d in shown()
            .into_iter()
            .filter(|d| d.key.starts_with("hosting."))
        {
            let name = &d.key["hosting.".len()..];
            // Two different ceilings on purpose: the host's over
            // every device, and each device's own for Automatic bitrate.
            assert!(
                !streaming.contains(&name) || name == "max_bitrate",
                "{} shadows streaming.{name}",
                d.key
            );
        }
        assert_eq!(find("language").unwrap().category, "appearance");
        assert_eq!(find("language").unwrap().label, "Game language");
        assert!(find("input.controller").unwrap().search.is_empty());
        assert_eq!(find("language").unwrap().group, "language");
        assert!(find("input.controller").unwrap().hidden);
        assert_eq!(find("hosting.port").unwrap().kind, Kind::Port);
        for (value, ok) in [
            (80, false),
            (1023, false),
            (1024, true),
            (65535, true),
            (65536, false),
        ] {
            assert_eq!(
                find("hosting.port").unwrap().check(&json!(value)).is_some(),
                ok,
                "{value}"
            );
        }
        assert!(
            find("hosting.port")
                .unwrap()
                .check(&json!("48189"))
                .is_none()
        );
        assert!(find("hosting.encoder").unwrap().hidden);
        for key in ["hosting.adapter", "hosting.local_audio_sink"] {
            assert_eq!(find(key).unwrap().group, "host-hardware", "{key}");
        }
        assert!(!find("hosting.local_audio_sink").unwrap().advanced);
    }

    #[test]
    fn maximum_bitrate_is_a_device_choice_that_is_automatic_on_every_platform() {
        let d = find("streaming.max_bitrate").unwrap();
        assert_eq!(
            (d.label.as_str(), d.kind, d.scope),
            ("Maximum bitrate", Kind::Choice, Scope::GameOnDevice)
        );
        assert!(d.stored_at(Scope::Device));
        // Stored per device, beside the bitrate it bounds.
        let scopes = |key: &str| -> Vec<Scope> {
            find(key).unwrap().stores.iter().map(|s| s.scope).collect()
        };
        assert_eq!(scopes("streaming.max_bitrate"), scopes("streaming.bitrate"));
        assert_eq!(
            (d.category.as_str(), d.group.as_str()),
            ("streaming", "video")
        );
        assert!(!d.advanced && !d.hidden && d.retire.is_none());
        for platform in ["desktop", "android"] {
            assert_eq!(d.default_for(platform), &json!(0), "{platform}");
        }
        let values: Vec<_> = d.values.iter().map(|c| c.value.clone()).collect();
        assert_eq!(json!(values), json!([0, 20, 30, 40, 50, 60, 80, 100, 150]));
        assert_eq!(d.values[0].label, "Automatic");
        assert_eq!(d.values[4].label, "50 Mbps");
        assert_eq!(d.check(&json!(50)), Some(json!(50)));
        for bad in [json!(45), json!(-1), json!("50"), json!(360)] {
            assert_eq!(d.check(&bad), None, "{bad}");
        }
        assert!(android_defaults_kotlin().contains(" const val MAX_BITRATE_MBPS=0\n"));
    }

    #[test]
    fn host_name_may_be_empty_to_follow_the_machine_name() {
        let d = find("hosting.name").unwrap();
        assert_eq!(d.check(&json!("")), Some(json!("")));
        assert_eq!(d.default, json!(""));
    }

    #[test]
    fn every_key_is_defined_once_with_its_stores() {
        let mut keys = std::collections::BTreeSet::new();
        for d in definitions() {
            assert!(keys.insert(d.key.as_str()), "{} defined twice", d.key);
            assert!(!d.stores.is_empty(), "{} has no store", d.key);
            // Android's own copy is a second `device` store after the desktop's.
            assert!(
                d.stores.windows(2).all(|w| w[0].scope < w[1].scope
                    || (w[1].scope == Scope::Device
                        && w[1].location.starts_with("Android tv_settings ")
                        && !w[0].location.starts_with("Android tv_settings "))),
                "{} lists a scope twice or out of order",
                d.key
            );
            assert_eq!(d.scope, d.stores[0].scope, "{}", d.key);
            assert!(
                d.default.is_null() || d.check(&d.default).is_some(),
                "{} default does not fit",
                d.key
            );
            assert!(!d.label.is_empty(), "{}", d.key);
            // A hidden row is never searched (the Input page is Coming soon).
            assert!(d.hidden || !d.search.is_empty(), "{}", d.key);
            assert!(!d.label.contains('\u{2014}'), "{}", d.key);
            if d.kind == Kind::Choice {
                assert!(
                    !d.values.is_empty() || d.values_from.is_some(),
                    "{} has no choices",
                    d.key
                );
            }
        }
        assert!(!find("display.hdr").unwrap().hidden);
        for key in ["compatibility.esync", "compatibility.fsync"] {
            assert!(find(key).unwrap().retire.is_some(), "{key}");
        }
        // The per-store folders left the registry; store-owned keys sit in the store group.
        for key in ["steam.library_folders", "epic.download_directory"] {
            assert!(find(key).is_none(), "{key}");
        }
        for key in ["steam.launch_mode", "epic.legendary_executable"] {
            assert_eq!(find(key).unwrap().group, "store", "{key}");
        }
        assert_eq!(
            find("language").unwrap().values_from.as_deref(),
            Some("store.extra-action")
        );
    }

    #[test]
    fn a_game_on_a_device_resolves_in_the_ss_set_2_order() {
        let def = find("display.fps").unwrap();
        let mut layers = Layers {
            game_on_device: map(json!({"display.fps": 120})),
            device: map(json!({"display.fps": 90})),
            // fps is not stored per game for every device: this layer is not read.
            game: map(json!({"display.fps": 30})),
            host: map(json!({})),
        };
        let at = |l: &Layers| resolve(def, l);
        assert_eq!(
            at(&layers),
            Resolved {
                value: json!(120),
                source: Source::GameOnDevice
            }
        );
        layers
            .game_on_device
            .insert("display.fps".into(), Value::Null);
        assert_eq!(
            at(&layers),
            Resolved {
                value: json!(90),
                source: Source::Device
            }
        );
        layers.device.clear();
        assert_eq!(
            at(&layers),
            Resolved {
                value: json!(60),
                source: Source::Default
            }
        );

        let language = find("language").unwrap();
        let layers = Layers {
            game: map(json!({"language": "german"})),
            host: map(json!({"language": "french"})),
            ..Default::default()
        };
        assert_eq!(resolve(language, &layers).source, Source::Game);
        let host_only = Layers {
            host: layers.host.clone(),
            ..Default::default()
        };
        assert_eq!(
            resolve(language, &host_only),
            Resolved {
                value: json!("french"),
                source: Source::Host
            }
        );

        let port = find("hosting.port").unwrap();
        let layers = Layers {
            device: map(json!({"hosting.port": 2000})),
            host: map(json!({"hosting.port": 50000})),
            ..Default::default()
        };
        assert_eq!(
            resolve(port, &layers).value,
            json!(50000),
            "a host setting reads only the host"
        );
    }

    #[test]
    fn a_stored_value_that_does_not_fit_falls_through() {
        let def = find("display.aspect").unwrap();
        let layers = Layers {
            game_on_device: map(json!({"display.aspect": "zoom"})),
            device: map(json!({"display.aspect": "fill"})),
            ..Default::default()
        };
        assert_eq!(
            resolve(def, &layers),
            Resolved {
                value: json!("fill"),
                source: Source::Device
            }
        );
        let port = find("hosting.port").unwrap();
        let layers = Layers {
            host: map(json!({"hosting.port": 80})),
            ..Default::default()
        };
        assert_eq!(resolve(port, &layers).source, Source::Default);
    }

    #[test]
    fn writes_are_checked_against_the_definition_and_its_scopes() {
        let refused =
            |key, scope, game, value: Value| check_write(key, scope, game, &value).unwrap_err();
        assert_eq!(
            refused("nope", Scope::Host, false, json!(1)),
            Refusal::UnknownKey
        );
        assert_eq!(
            refused("hosting.port", Scope::Host, false, json!(80)),
            Refusal::InvalidValue
        );
        assert_eq!(
            refused("hosting.port", Scope::Host, false, json!("48189")),
            Refusal::InvalidValue
        );
        assert_eq!(
            refused("hosting.port", Scope::Game, true, json!(48189)),
            Refusal::OutOfScope
        );
        assert_eq!(
            refused("display.fps", Scope::Game, true, json!(60)),
            Refusal::OutOfScope
        );
        assert_eq!(
            refused("display.fps", Scope::GameOnDevice, false, json!(60)),
            Refusal::OutOfScope
        );
        assert_eq!(
            refused("display.fps", Scope::Device, false, json!(25)),
            Refusal::InvalidValue
        );
        assert_eq!(
            refused("hosting.name", Scope::Host, false, json!("a\nb")),
            Refusal::InvalidValue
        );
        assert_eq!(
            refused("compatibility.esync", Scope::Host, false, json!(false)),
            Refusal::Retired
        );
        assert_eq!(
            refused(
                "compatibility.launch_arguments",
                Scope::Game,
                true,
                json!(["-x", 3])
            ),
            Refusal::InvalidValue
        );
        assert_eq!(
            refused(
                "compatibility.umu_executable",
                Scope::Host,
                false,
                json!("umu")
            ),
            Refusal::InvalidValue
        );

        let (_, value) = check_write("hosting.port", Scope::Host, false, &json!(50000.0)).unwrap();
        assert_eq!(value, json!(50000));
        let (_, value) =
            check_write("display.fps", Scope::GameOnDevice, true, &Value::Null).unwrap();
        assert!(value.is_null(), "null unsets");
    }

    #[test]
    fn environment_variables_are_checked_key_value_entries() {
        let key = "compatibility.environment_variables";
        let ok = |value: Value| check_write(key, Scope::Game, true, &value).map(|(_, v)| v);
        assert_eq!(
            ok(json!(["DXVK_HUD=fps", "PROTON_LOG=1", "EMPTY="])).unwrap(),
            json!(["DXVK_HUD=fps", "PROTON_LOG=1", "EMPTY="])
        );
        for bad in [
            json!(["dxvk_hud=1"]),
            json!(["1ABC=x"]),
            json!(["NOVALUE"]),
            json!(["=x"]),
            json!(["A-B=x"]),
            json!(["MYGS_ENVIRONMENT_ID=other"]),
            json!(["A=x\u{0}y"]),
            json!(["A=x\ny"]),
            json!([format!("A={}", "x".repeat(4096))]),
            json!((0..65).map(|n| format!("K{n}=1")).collect::<Vec<_>>()),
        ] {
            assert_eq!(ok(bad.clone()), Err(Refusal::InvalidValue), "{bad}");
        }
        assert_eq!(
            check_write(key, Scope::Host, false, &json!(["A=1"])).unwrap_err(),
            Refusal::OutOfScope
        );
        let def = find(key).unwrap();
        assert!(def.advanced && def.scope == Scope::Game);
        assert_eq!(
            environment_entry("WINEDEBUG=-all"),
            Some(("WINEDEBUG", "-all"))
        );
        assert_eq!(environment_entry("A=b=c"), Some(("A", "b=c")));
        assert_eq!(environment_entry("lower=1"), None);
    }

    #[test]
    fn definitions_round_trip_through_json() {
        let text = definitions_json().to_string();
        let back: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(back["version"], 1);
        let parsed: Vec<Definition> = serde_json::from_value(back["definitions"].clone()).unwrap();
        assert_eq!(parsed, definitions());
        assert_eq!(back["definitions"][0]["scope"], "device");
        assert!(
            back["definitions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["stores"][0]["scope"] == "game_on_device")
        );
    }

    fn sample(kind: Kind, default: Value) -> Definition {
        let mut d = definitions()[0].clone();
        d.kind = kind;
        d.default = default;
        d.values.clear();
        d.range = None;
        d
    }

    #[test]
    fn colour_values_are_lower_case_hex() {
        let d = sample(Kind::Colour, json!("#0030ff"));
        assert_eq!(d.check(&json!("#0030FF")), Some(json!("#0030ff")));
        assert_eq!(d.check(&json!("#a1b2c3")), Some(json!("#a1b2c3")));
        for bad in [
            json!("#fff"),
            json!("red"),
            json!("#80ff0000"),
            json!("0030ff"),
            json!(""),
            json!(null),
            json!(3),
            json!("#00 0ff"),
        ] {
            assert_eq!(d.check(&bad), None, "accepted {bad}");
        }
        let unset = sample(Kind::Colour, Value::Null);
        assert_eq!(unset.check(&Value::Null), Some(Value::Null));
        assert_eq!(unset.check(&json!("#123456")), Some(json!("#123456")));
    }

    #[test]
    fn an_unknown_kind_parses_and_never_fits() {
        let mut v = serde_json::to_value(&definitions()[0]).unwrap();
        v["kind"] = json!("hologram");
        let d: Definition = serde_json::from_value(v).unwrap();
        assert_eq!(d.kind, Kind::Unknown);
        for value in [json!(true), json!("x"), json!(1), json!(null), json!([])] {
            assert_eq!(d.check(&value), None);
        }
    }

    #[test]
    fn new_optional_fields_stay_out_of_the_json_until_set() {
        let mut d = definitions()[0].clone();
        let v = serde_json::to_value(&d).unwrap();
        assert!(v.get("presentation").is_none() && v.get("help").is_none());
        d.presentation = Some(Presentation::Segmented);
        d.help = Some("One line.".into());
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(
            (v["presentation"].clone(), v["help"].clone()),
            (json!("segmented"), json!("One line."))
        );
        assert_eq!(serde_json::from_value::<Definition>(v).unwrap(), d);
    }

    #[test]
    fn controller_type_combos_and_face_swap_have_their_scopes() {
        let pad = "input.virtual_pad";
        let def = find(pad).unwrap();
        assert_eq!(
            (def.default.clone(), def.scope),
            (json!("auto"), Scope::Game)
        );
        assert_eq!(
            def.stores.iter().map(|s| s.scope).collect::<Vec<_>>(),
            [Scope::Game]
        );
        let values: Vec<_> = def.values.iter().map(|c| c.value.clone()).collect();
        assert_eq!(
            values,
            [
                json!("auto"),
                json!("xbox"),
                json!("xbox_360"),
                json!("dualsense"),
                json!("dualshock4"),
            ]
        );
        for value in ["auto", "xbox", "xbox_360", "dualsense", "dualshock4"] {
            assert!(check_write(pad, Scope::Game, true, &json!(value)).is_ok());
            for scope in [Scope::Host, Scope::Device, Scope::GameOnDevice] {
                assert_eq!(
                    check_write(pad, scope, scope.per_game(), &json!(value)).unwrap_err(),
                    Refusal::OutOfScope
                );
            }
        }
        for value in ["plain", "switch"] {
            assert_eq!(
                check_write(pad, Scope::Game, true, &json!(value)).unwrap_err(),
                Refusal::InvalidValue
            );
        }
        // A stored "plain" (from before this change) or a host-wide value reads as Automatic.
        let layers = Layers {
            game: Map::from_iter([(pad.into(), json!("plain"))]),
            host: Map::from_iter([(pad.into(), json!("xbox"))]),
            ..Layers::default()
        };
        let resolved = resolve_all(&layers);
        assert_eq!(resolved[pad]["value"], json!("auto"));
        let combos = find("input.pad_substitutions").unwrap();
        assert_eq!(
            (combos.default.clone(), combos.scope),
            (json!(true), Scope::Host)
        );
        let swap = find("input.swap_face_buttons").unwrap();
        assert_eq!(
            (swap.default.clone(), swap.scope),
            (json!(false), Scope::GameOnDevice)
        );
        assert!(swap.stored_at(Scope::Device));
    }

    #[test]
    fn pad_mouse_hold_is_off_by_default_and_writable_for_a_game_or_host() {
        let key = "input.pad_mouse_hold";
        let hold = find(key).unwrap();
        assert_eq!(hold.default, json!(false));
        assert_eq!(hold.scope, Scope::Game);
        for value in [json!(false), json!(true), Value::Null] {
            assert!(check_write(key, Scope::Game, true, &value).is_ok());
            assert!(check_write(key, Scope::Host, false, &value).is_ok());
        }
        assert_eq!(
            check_write(key, Scope::Game, false, &json!(true)).unwrap_err(),
            Refusal::OutOfScope
        );
    }

    #[test]
    fn every_overlay_value_can_be_kept_for_one_game_on_one_device() {
        for key in DEVICE_GAME_KEYS {
            let def = find(key).unwrap_or_else(|| panic!("{key} is a registry setting"));
            assert!(def.retire.is_none(), "{key}");
            assert_eq!(def.scope, Scope::GameOnDevice, "{key}");
            let device_or_play = def.stores.iter().any(|s| {
                s.scope == Scope::Device
                    || (s.scope == Scope::GameOnDevice && s.location != DEVICE_GAME)
            });
            assert!(device_or_play, "{key} still has its general setting");
            assert!(
                check_write(key, Scope::GameOnDevice, true, &Value::Null).is_ok(),
                "{key}"
            );
            assert_eq!(
                check_write(key, Scope::GameOnDevice, false, &Value::Null).unwrap_err(),
                Refusal::OutOfScope,
                "{key} needs a game"
            );
        }
        for key in [
            "input.deadzone",
            "input.capture_mouse",
            "streaming.stats_bar",
            "streaming.stats_position",
        ] {
            assert!(
                find(key)
                    .unwrap()
                    .stores
                    .iter()
                    .any(|s| s.location.starts_with("Android tv_settings")),
                "{key}"
            );
        }
    }

    #[test]
    fn controllers_at_start_is_a_per_game_choice_with_automatic() {
        let key = "input.reserve_controllers";
        for value in [Value::Null, json!(true), json!(false)] {
            assert!(
                check_write(key, Scope::Game, true, &value).is_ok(),
                "{value}"
            );
        }
        assert_eq!(
            check_write(key, Scope::Game, true, &json!("four")).unwrap_err(),
            Refusal::InvalidValue
        );
        assert_eq!(
            check_write(key, Scope::Host, false, &json!(true)).unwrap_err(),
            Refusal::OutOfScope
        );
        assert_eq!(find(key).unwrap().default, Value::Null);
    }
}

#[cfg(test)]
mod fec_migration_tests {
    use super::*;

    #[test]
    fn explicit_legacy_choices_keep_their_meaning() {
        let fec = find("streaming.fec").unwrap();
        assert_eq!(fec.check(&json!(true)), Some(json!("on")));
        assert_eq!(fec.check(&json!(false)), Some(json!("off")));
        assert_eq!(resolve(fec, &Layers::default()).value, json!("adaptive"));
    }
}

#[cfg(test)]
mod game_value_tests {
    use super::*;

    #[test]
    fn follow_the_game_is_a_value_of_one_game_only() {
        let auto = json!("auto");
        assert!(check_write("display.resolution", Scope::GameOnDevice, true, &auto).is_ok());
        assert_eq!(
            check_write("display.resolution", Scope::Device, false, &auto).unwrap_err(),
            Refusal::InvalidValue
        );
        let def = find("display.resolution").unwrap();
        assert!(
            def.values.iter().all(|c| c.value != auto),
            "Settings never lists it"
        );
        assert_eq!(def.game_values[0].label, "Follow the game");
    }

    #[test]
    fn the_screen_size_is_the_default_and_not_a_separate_choice() {
        let def = find("display.resolution").unwrap();
        assert_eq!(def.default, json!("current"));
        assert!(def.values.iter().all(|c| c.value != "current"));
        // A stored "current" keeps meaning this device's screen.
        assert_eq!(def.check(&json!("current")), Some(json!("current")));
    }
}
