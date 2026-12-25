//! Steam Input action layouts in MyInput's layout model: a game's action manifest (its action
//! sets, layers, and digital and analog actions) and an In-Game Actions configuration (Valve's
//! KeyValues text) become one [`Layout`] per action set and layer, whose bindings send
//! [`Action::GameAction`]s. Behaviour from Valve's public Steamworks docs only.

use crate::ControllerState;
use crate::mapping::{
    Action, Activator, Binding, Direction, GyroEnable, GyroMode, Layout, Mapped, Profile, Source,
    StickSide,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The most actions a manifest may name; ids are `1..=MAX_ACTIONS`.
const MAX_ACTIONS: usize = 1024;
const MAX_BINDINGS: usize = 32;
const MAX_ANALOG: usize = 16;
const MAX_DEPTH: usize = 32;
/// Pointer units per second at full deflection for a stick in a mouse mode.
const MOUSE_SPEED: f32 = 1500.;
/// Gyro to mouse: pointer units per degree of controller rotation.
// shortcut: Steam's own gyro sensitivity settings are not read; tune with the live test game.
const GYRO_GAIN: f32 = 4.;

/// How an analog action reads its source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalogMode {
    JoystickMove,
    Trigger,
    Dpad,
    FourButtons,
    JoystickMouse,
    AbsoluteMouse,
}

impl AnalogMode {
    fn named(mode: &str) -> Option<Self> {
        Some(match mode {
            "joystick_move" => Self::JoystickMove,
            "trigger" => Self::Trigger,
            "dpad" => Self::Dpad,
            "four_buttons" => Self::FourButtons,
            "joystick_mouse" => Self::JoystickMouse,
            "absolute_mouse" => Self::AbsoluteMouse,
            _ => return None,
        })
    }

    fn mouse(self) -> bool {
        matches!(self, Self::JoystickMouse | Self::AbsoluteMouse)
    }
}

/// A game action's value for one mapped frame. A digital action that is absent is released.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ActionValue {
    Digital(bool),
    /// y is up. Mouse modes give this frame's movement, the others the position.
    Analog {
        x: f32,
        y: f32,
        mode: AnalogMode,
    },
}

/// The pad part an analog action reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AnalogInput {
    Stick {
        side: StickSide,
    },
    Trigger {
        index: u8,
    },
    Dpad,
    /// The four face buttons as two axes: east minus west, north minus south.
    FaceButtons,
    /// Gyro to mouse (`GyroMode::Mouse`): the frame's pointer movement.
    Gyro,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalogBinding {
    pub input: AnalogInput,
    pub action: u16,
    pub mode: AnalogMode,
}

impl AnalogBinding {
    pub(crate) fn validate(bindings: &[Self]) -> Result<()> {
        ensure!(bindings.len() <= MAX_ANALOG, "too many analog actions");
        for b in bindings {
            ensure!(
                b.action != 0 && !matches!(b.input, AnalogInput::Trigger { index } if index > 1),
                "invalid analog action"
            );
        }
        Ok(())
    }
}

/// Writes each analog binding's value into `output`, after the mapper filled its mouse
/// movement; `dt` is the frame's length in seconds. Mouse modes are mouse-like: y down.
pub(crate) fn apply_analog(
    bindings: &[AnalogBinding],
    profile: &Profile,
    input: &ControllerState,
    dt: f32,
    output: &mut Mapped,
) {
    let bit = |b: u32| f32::from(u8::from(input.buttons & (1 << b) != 0));
    for b in bindings {
        let [x, y] = match b.input {
            AnalogInput::Stick { side } => {
                let [x, y] = match side {
                    StickSide::Left => profile.left_stick.apply(input.left_stick),
                    StickSide::Right => profile.right_stick.apply(input.right_stick),
                };
                if b.mode.mouse() { [x, y] } else { [x, -y] }
            }
            AnalogInput::Trigger { index } => [input.triggers[usize::from(index.min(1))], 0.],
            AnalogInput::Dpad => [f32::from(input.dpad[0]), -f32::from(input.dpad[1])],
            AnalogInput::FaceButtons => [bit(1) - bit(2), bit(3) - bit(0)],
            AnalogInput::Gyro => output.mouse_delta.map(|v| v as f32),
        };
        let stick_mouse = b.mode.mouse() && matches!(b.input, AnalogInput::Stick { .. });
        let scale = if stick_mouse { MOUSE_SPEED * dt } else { 1. };
        output.game_actions.insert(
            b.action,
            ActionValue::Analog {
                x: x * scale,
                y: y * scale,
                mode: b.mode,
            },
        );
    }
}

/// One action the game can ask a handle for. Its id is its index plus one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionDef {
    pub name: String,
    pub analog: bool,
    /// The manifest's input mode for an analog action, when it names one we read.
    pub mode: Option<AnalogMode>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActionSet {
    pub name: String,
    /// Ids of the actions it offers.
    pub actions: Vec<u16>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActionLayer {
    pub name: String,
    pub parent: Option<String>,
    pub actions: Vec<u16>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActionManifest {
    pub actions: Vec<ActionDef>,
    pub sets: Vec<ActionSet>,
    pub layers: Vec<ActionLayer>,
    /// The manifest's default configurations: (controller type, path beside the manifest).
    pub configurations: Vec<(String, String)>,
}

impl ActionManifest {
    pub fn action(&self, name: &str, analog: bool) -> Option<u16> {
        let at = self
            .actions
            .iter()
            .position(|a| a.analog == analog && a.name.eq_ignore_ascii_case(name))?;
        u16::try_from(at + 1).ok()
    }

    pub fn set(&self, name: &str) -> Option<usize> {
        self.sets
            .iter()
            .position(|s| s.name.eq_ignore_ascii_case(name))
    }

    pub fn layer(&self, name: &str) -> Option<usize> {
        self.layers
            .iter()
            .position(|l| l.name.eq_ignore_ascii_case(name))
    }

    pub fn def(&self, id: u16) -> Option<&ActionDef> {
        self.actions.get(usize::from(id).checked_sub(1)?)
    }

    /// Adds the actions of one set or layer block; returns their ids.
    fn read_actions(&mut self, block: &Kv) -> Vec<u16> {
        let mut ids = Vec::new();
        for (group, items) in block.entries() {
            let analog = match group.to_ascii_lowercase().as_str() {
                "button" => false,
                "stickpadgyro" | "analogtrigger" => true,
                _ => continue,
            };
            for (name, item) in items.entries() {
                let mode = if group.eq_ignore_ascii_case("analogtrigger") {
                    Some(AnalogMode::Trigger)
                } else {
                    item.text("input_mode").and_then(AnalogMode::named)
                };
                let id = match self.action(name, analog) {
                    Some(id) => id,
                    None if self.actions.len() < MAX_ACTIONS => {
                        self.actions.push(ActionDef {
                            name: name.clone(),
                            analog,
                            mode: mode.filter(|_| analog),
                        });
                        self.actions.len() as u16
                    }
                    None => continue,
                };
                ids.push(id);
            }
        }
        ids
    }
}

/// A game's layouts: one per manifest action set and layer, in manifest order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GameLayouts {
    pub manifest: ActionManifest,
    pub sets: Vec<Layout>,
    pub layers: Vec<Layout>,
    /// What the configuration had that MyInput does not play yet, once each.
    pub skipped: Vec<String>,
}

impl GameLayouts {
    /// The set's layout with `layers` laid over it in order: a layer's binding replaces the
    /// set's bindings of the same control.
    pub fn compose(&self, set: Option<usize>, layers: &[usize]) -> Layout {
        let mut out = set
            .and_then(|s| self.sets.get(s))
            .cloned()
            .unwrap_or_default();
        for layer in layers.iter().filter_map(|&l| self.layers.get(l)) {
            out.base
                .bindings
                .retain(|b| !layer.base.bindings.iter().any(|l| l.source == b.source));
            out.base
                .bindings
                .extend(layer.base.bindings.iter().copied());
            out.game_analog
                .retain(|a| !layer.game_analog.iter().any(|l| l.input == a.input));
            out.game_analog.extend(layer.game_analog.iter().copied());
            if layer.gyro_enable != GyroEnable::Always {
                out.gyro_enable = layer.gyro_enable;
            }
        }
        out.base.bindings.truncate(MAX_BINDINGS);
        out.game_analog.truncate(MAX_ANALOG);
        out
    }

    /// [`compose`](Self::compose) as a profile: gyro to mouse when the layout reads the gyro.
    pub fn profile(&self, set: Option<usize>, layers: &[usize]) -> Profile {
        let layout = self.compose(set, layers);
        let gyro = if layout
            .game_analog
            .iter()
            .any(|b| b.input == AnalogInput::Gyro)
        {
            GyroMode::Mouse { gain: GYRO_GAIN }
        } else {
            GyroMode::Motion
        };
        Profile {
            layout,
            gyro,
            ..Profile::default()
        }
    }

    fn skip(&mut self, what: String) {
        if !self.skipped.contains(&what) {
            self.skipped.push(what);
        }
    }
}

/// The action manifest, or an IGA configuration that carries its own `actions` block.
pub fn parse_manifest(text: &str) -> Result<ActionManifest> {
    let root = parse_root(text)?;
    let actions = root.get("actions").context("no action sets")?;
    let mut manifest = ActionManifest::default();
    for (name, block) in actions.entries() {
        let actions = manifest.read_actions(block);
        manifest.sets.push(ActionSet {
            name: name.clone(),
            actions,
        });
    }
    if let Some(layers) = root.get("action_layers") {
        for (name, block) in layers.entries() {
            let actions = manifest.read_actions(block);
            manifest.layers.push(ActionLayer {
                name: name.clone(),
                parent: block.text("parent_set_name").map(str::to_owned),
                actions,
            });
        }
    }
    for (kind, list) in root.get("configurations").map_or(&[][..], Kv::entries) {
        for (_, entry) in list.entries() {
            if let Some(path) = entry.text("path") {
                manifest
                    .configurations
                    .push((kind.clone(), path.to_owned()));
            }
        }
    }
    ensure!(!manifest.sets.is_empty(), "no action sets");
    Ok(manifest)
}

/// A configuration's presets as layouts of `manifest`'s sets and layers.
pub fn parse_config(text: &str, manifest: &ActionManifest) -> Result<GameLayouts> {
    let root = parse_root(text)?;
    let mut out = GameLayouts {
        manifest: manifest.clone(),
        sets: vec![Layout::default(); manifest.sets.len()],
        layers: vec![Layout::default(); manifest.layers.len()],
        skipped: Vec::new(),
    };
    let groups: HashMap<&str, &Kv> = (root.all("group"))
        .filter_map(|g| Some((g.text("id")?, g)))
        .collect();
    let mut presets = 0;
    for preset in root.all("preset") {
        let name = preset.text("name").unwrap_or_default();
        let layout = match (manifest.set(name), manifest.layer(name)) {
            (Some(s), _) => &mut out.sets[s],
            (None, Some(l)) => &mut out.layers[l],
            (None, None) => continue,
        };
        presets += 1;
        let mut skipped = Vec::new();
        let sources = preset.get("group_source_bindings");
        for (id, binding) in sources.map_or(&[][..], Kv::entries) {
            let Kv::Text(binding) = binding else { continue };
            let mut words = binding.split_whitespace();
            let (Some(source), Some("active")) = (words.next(), words.next()) else {
                continue;
            };
            if words.next() == Some("modeshift") {
                skipped.push("mode shifts".to_owned());
                continue;
            }
            let Some(group) = groups.get(id.as_str()) else {
                continue;
            };
            read_group(group, source, manifest, layout, &mut skipped);
        }
        for what in skipped {
            out.skip(what);
        }
    }
    ensure!(presets > 0, "no presets for the manifest's action sets");
    Ok(out)
}

/// One group bound to `source` (a pad part name such as `button_diamond` or `joystick`).
fn read_group(
    group: &Kv,
    source: &str,
    manifest: &ActionManifest,
    layout: &mut Layout,
    skipped: &mut Vec<String>,
) {
    let mode = group.text("mode").unwrap_or_default().to_ascii_lowercase();
    let digital_only = matches!(mode.as_str(), "switches" | "single_button");
    let analog_mode = AnalogMode::named(&mode);
    if analog_mode.is_none() && !digital_only {
        skipped.push(format!("{mode} groups"));
        return;
    }
    if source == "gyro" {
        if analog_mode != Some(AnalogMode::AbsoluteMouse) {
            skipped.push(format!("gyro as {mode}"));
            return;
        }
        // Gyro to mouse, while the gyro button is held when one is set.
        let button = group.get("settings").and_then(|s| s.text("gyro_button"));
        match button.map(str::to_ascii_lowercase).as_deref() {
            None | Some("" | "always_on" | "always") => {}
            Some(name) => match button_bit(name) {
                Some(bit) => layout.gyro_enable = GyroEnable::Button { bit },
                None => skipped.push(format!("gyro button {name}")),
            },
        }
    }
    if let (Some(mode), Some(actions)) = (analog_mode, group.get("gameactions")) {
        for (_, action) in actions.entries() {
            let (Kv::Text(name), Some(input)) = (action, analog_input(source)) else {
                continue;
            };
            if let Some(action) = manifest.action(name, true)
                && layout.game_analog.len() < MAX_ANALOG
            {
                layout.game_analog.push(AnalogBinding {
                    input,
                    action,
                    mode,
                });
            }
        }
    }
    for (input, block) in group.get("inputs").map_or(&[][..], Kv::entries) {
        let Some(control) = control_source(source, input) else {
            skipped.push(format!("{source} {input}"));
            continue;
        };
        for (kind, activator) in block.get("activators").map_or(&[][..], Kv::entries) {
            let (settings, bindings) = (activator.get("settings"), activator.get("bindings"));
            let ms = |key: &str, default: u16| {
                settings
                    .and_then(|s| s.text(key))
                    .and_then(|v| v.parse::<u16>().ok())
                    .unwrap_or(default)
                    .clamp(50, 2000)
            };
            let activator = match kind.to_ascii_lowercase().as_str() {
                "full_press" => Activator::Press,
                "long_press" => Activator::LongPress {
                    ms: ms("long_press_time", 400),
                },
                "double_press" => Activator::DoublePress {
                    ms: ms("double_tap_time", 250),
                },
                // Fires while the chord button is held too.
                "chord" => {
                    let name = settings.and_then(|s| s.text("chord_button"));
                    match name
                        .map(str::to_ascii_lowercase)
                        .as_deref()
                        .and_then(button_bit)
                    {
                        Some(bit) => Activator::Chord { buttons: 1 << bit },
                        None => {
                            skipped.push("chords without a named button".to_owned());
                            continue;
                        }
                    }
                }
                // shortcut: release, start and soft press need their Steam settings read;
                // add them when a test game uses one.
                other => {
                    skipped.push(format!("{other} activators"));
                    continue;
                }
            };
            for binding in bindings.into_iter().flat_map(|b| b.all_text("binding")) {
                let Some(name) = game_action(binding) else {
                    skipped.push("bindings other than game actions".to_owned());
                    continue;
                };
                let Some(id) = manifest.action(name, false) else {
                    continue;
                };
                if layout.base.bindings.len() >= MAX_BINDINGS {
                    skipped.push(format!("bindings past {MAX_BINDINGS}"));
                    continue;
                }
                layout.base.bindings.push(Binding {
                    source: control,
                    activator,
                    action: Action::GameAction { id },
                });
            }
        }
    }
}

/// `game_action <set> <action>, <label>, <icon>`: the action's name.
fn game_action(binding: &str) -> Option<&str> {
    let rest = binding.trim().strip_prefix("game_action ")?;
    let head = rest.split(',').next()?;
    let mut words = head.split_whitespace();
    let (_set, action) = (words.next()?, words.next()?);
    Some(action)
}

/// A position on a four-way control: north, south, west, east.
fn position(input: &str) -> Option<Direction> {
    Some(match input {
        "dpad_north" | "button_y" => Direction::Up,
        "dpad_south" | "button_a" => Direction::Down,
        "dpad_west" | "button_x" => Direction::Left,
        "dpad_east" | "button_b" => Direction::Right,
        _ => return None,
    })
}

/// The MyInput control for `input` of the pad part `source`.
fn control_source(source: &str, input: &str) -> Option<Source> {
    let button = |bit| Some(Source::Button { bit });
    let side = |source| match source {
        "joystick" => Some(StickSide::Left),
        "right_joystick" => Some(StickSide::Right),
        _ => None,
    };
    match (source, input) {
        ("button_diamond", _) => button(match position(input)? {
            Direction::Down => 0,
            Direction::Right => 1,
            Direction::Left => 2,
            Direction::Up => 3,
        }),
        ("dpad", _) => Some(Source::Dpad {
            direction: position(input)?,
        }),
        ("joystick", "click") => button(9),
        ("right_joystick", "click") => button(10),
        ("joystick" | "right_joystick", _) => Some(Source::Stick {
            side: side(source)?,
            direction: position(input)?,
        }),
        ("left_trigger", "click") => Some(Source::Trigger { index: 0 }),
        ("right_trigger", "click") => Some(Source::Trigger { index: 1 }),
        ("switch", "left_bumper") => button(4),
        ("switch", "right_bumper") => button(5),
        // Valve's names: escape is Start, menu is Back.
        ("switch", "button_menu") => button(6),
        ("switch", "button_escape") => button(7),
        _ => None,
    }
}

/// The canonical button bit of a Steam button name, for chords and the gyro button.
fn button_bit(name: &str) -> Option<u8> {
    Some(match name {
        "button_a" => 0,
        "button_b" => 1,
        "button_x" => 2,
        "button_y" => 3,
        "left_bumper" => 4,
        "right_bumper" => 5,
        "button_menu" => 6,
        "button_escape" => 7,
        "left_stick_click" | "left_click" => 9,
        "right_stick_click" | "right_click" => 10,
        "left_trigger" => 11,
        "right_trigger" => 12,
        _ => return None,
    })
}

fn analog_input(source: &str) -> Option<AnalogInput> {
    Some(match source {
        "joystick" => AnalogInput::Stick {
            side: StickSide::Left,
        },
        "right_joystick" => AnalogInput::Stick {
            side: StickSide::Right,
        },
        "left_trigger" => AnalogInput::Trigger { index: 0 },
        "right_trigger" => AnalogInput::Trigger { index: 1 },
        "dpad" => AnalogInput::Dpad,
        "button_diamond" => AnalogInput::FaceButtons,
        "gyro" => AnalogInput::Gyro,
        // shortcut: trackpad sources need their own reader; add with a pad that has them.
        _ => return None,
    })
}

/// A KeyValues value: text, or a block of entries in file order. Keys repeat.
#[derive(Debug)]
enum Kv {
    Text(String),
    Block(Vec<(String, Kv)>),
}

impl Kv {
    fn entries(&self) -> &[(String, Kv)] {
        match self {
            Self::Block(entries) => entries,
            Self::Text(_) => &[],
        }
    }

    fn all<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a Kv> {
        self.entries()
            .iter()
            .filter(move |(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v)
    }

    fn get(&self, key: &str) -> Option<&Kv> {
        let mut found = self
            .entries()
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(key));
        found.next().map(|(_, v)| v)
    }

    fn all_text<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> {
        self.all(key).filter_map(|v| match v {
            Self::Text(t) => Some(t.as_str()),
            Self::Block(_) => None,
        })
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.entries().iter().find_map(|(k, v)| match v {
            Self::Text(t) if k.eq_ignore_ascii_case(key) => Some(t.as_str()),
            _ => None,
        })
    }
}

/// The block under the file's one root key.
fn parse_root(text: &str) -> Result<Kv> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut tokens = Tokens { text, at: 0 };
    let Some(Token::Word(_)) = tokens.next()? else {
        bail!("not a KeyValues file");
    };
    let Some(Token::Open) = tokens.next()? else {
        bail!("not a KeyValues file");
    };
    parse_block(&mut tokens, 1)
}

fn parse_block(tokens: &mut Tokens<'_>, depth: usize) -> Result<Kv> {
    ensure!(depth <= MAX_DEPTH, "KeyValues nested too deep");
    let mut entries = Vec::new();
    loop {
        let key = match tokens.next()? {
            Some(Token::Close) => return Ok(Kv::Block(entries)),
            None => bail!("the file ends inside a block"),
            Some(Token::Word(key)) => key,
            Some(Token::Open) => bail!("a block without a key"),
        };
        let value = match tokens.next()? {
            Some(Token::Word(value)) => Kv::Text(value),
            Some(Token::Open) => parse_block(tokens, depth + 1)?,
            _ => bail!("a key without a value"),
        };
        entries.push((key, value));
    }
}

enum Token {
    Word(String),
    Open,
    Close,
}

struct Tokens<'a> {
    text: &'a str,
    at: usize,
}

impl Tokens<'_> {
    fn next(&mut self) -> Result<Option<Token>> {
        let bytes = self.text.as_bytes();
        loop {
            while self.at < bytes.len() && bytes[self.at].is_ascii_whitespace() {
                self.at += 1;
            }
            let rest = &self.text[self.at..];
            if rest.starts_with("//") {
                self.at += rest.find('\n').unwrap_or(rest.len());
            } else if rest.starts_with('[') {
                // A platform condition such as [$WIN32] applies to the entry before it.
                self.at += rest.find(']').map_or(rest.len(), |i| i + 1);
            } else {
                break;
            }
        }
        let Some(&first) = bytes.get(self.at) else {
            return Ok(None);
        };
        self.at += 1;
        Ok(Some(match first {
            b'{' => Token::Open,
            b'}' => Token::Close,
            b'"' => {
                let mut word = String::new();
                let mut chars = self.text[self.at..].char_indices();
                loop {
                    let Some((i, c)) = chars.next() else {
                        bail!("unterminated text");
                    };
                    match c {
                        '"' => {
                            self.at += i + 1;
                            break;
                        }
                        '\\' => match chars.next().map(|(_, c)| c) {
                            Some('n') => word.push('\n'),
                            Some('t') => word.push('\t'),
                            Some(other) => word.push(other),
                            None => bail!("unterminated text"),
                        },
                        c => word.push(c),
                    }
                }
                Token::Word(word)
            }
            _ => {
                let start = self.at - 1;
                while self.at < bytes.len()
                    && !bytes[self.at].is_ascii_whitespace()
                    && !matches!(bytes[self.at], b'{' | b'}' | b'"')
                {
                    self.at += 1;
                }
                Token::Word(self.text[start..self.at].to_owned())
            }
        }))
    }
}

#[cfg(test)]
#[path = "steam_actions_tests.rs"]
mod tests;
