//! Action sets, layers and action data. The game's own layouts (MyInput's `steam_actions`)
//! answer when there are any; else Steam's standard gamepad template does. Fallback order
//! (spec, "Calls made"): the cached official config, then the manifest's default config, then
//! the template. Nothing here waits: the files are read once, on the first handle asked for.

use crate::origins::{self, Control};
use myinput::ControllerState;
use myinput::mapping::{Action, Mapper, Profile, Source, StickSide};
use myinput::steam_actions::{
    ActionValue, AnalogInput, AnalogMode, GameLayouts, parse_config, parse_manifest,
};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{CStr, CString, c_char};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

/// `STEAM_INPUT_MAX_ACTIVE_LAYERS` and `STEAM_INPUT_MAX_ORIGINS`.
pub(crate) const MAX_ACTIVE_LAYERS: usize = 16;
const MAX_ORIGINS: usize = 8;
/// `STEAM_INPUT_HANDLE_ALL_CONTROLLERS`.
pub(crate) const ALL_CONTROLLERS: u64 = u64::MAX;
/// Handles a game may ask for; past this every name answers 0.
const MAX_NAMES: usize = 4096;
/// A game reads its actions in one burst per frame: a pad is mapped again once this passed.
const BURST: Duration = Duration::from_millis(2);
const MAX_FILE: u64 = 4 << 20;
pub const MANIFEST_ENV: &str = "MYGS_STEAM_INPUT_MANIFEST";
pub const CONFIG_ENV: &str = "MYGS_STEAM_INPUT_CONFIG";
/// Default configurations tried in this order; any other type after them.
const PREFERRED_TYPES: [&str; 6] = [
    "controller_xboxone",
    "controller_xbox360",
    "controller_generic",
    "controller_ps5",
    "controller_ps4",
    "controller_switch_pro",
];

/// What a handle was asked for as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Set,
    Digital,
    Analog,
}

#[derive(Clone, Copy, Debug)]
enum Bound {
    Unbound,
    Template(Control),
    Game(u16),
    Set(usize),
    Layer(usize),
}

/// Where action data comes from.
pub enum Mode {
    /// Steam's standard gamepad template. `loose` also takes short names such as `a`: only
    /// when no manifest names the game's actions.
    Template {
        loose: bool,
    },
    Game(Box<GameLayouts>),
}

/// One pad's mapping under its current set and layers.
struct PadMap {
    key: (usize, Vec<usize>),
    profile: Profile,
    /// Actions the current set and layers offer.
    members: Vec<u16>,
    mapper: Mapper,
    out: BTreeMap<u16, ActionValue>,
    at: Option<Instant>,
}

pub(crate) struct Actions {
    names: Vec<(Kind, CString, Bound)>,
    /// Per pad (or `ALL_CONTROLLERS`): its action set and active layers.
    sets: HashMap<u64, (u64, Vec<u64>)>,
    mode: Option<Mode>,
    load: fn(Option<PathBuf>) -> Mode,
    /// From `SetInputActionManifestFilePath`, before the first handle.
    manifest_path: Option<PathBuf>,
    pads: HashMap<u64, PadMap>,
}

impl Actions {
    pub(crate) fn new(load: fn(Option<PathBuf>) -> Mode) -> Self {
        Self {
            names: Vec::new(),
            sets: HashMap::new(),
            mode: None,
            load,
            manifest_path: None,
            pads: HashMap::new(),
        }
    }

    pub(crate) fn with_mode(mode: Mode) -> Self {
        let mut actions = Self::new(|_| Mode::Template { loose: true });
        actions.mode = Some(mode);
        actions
    }

    fn mode(&mut self) -> &Mode {
        let (load, path) = (self.load, self.manifest_path.take());
        self.mode.get_or_insert_with(|| load(path))
    }

    pub(crate) fn set_manifest_path(&mut self, path: *const c_char) {
        if self.mode.is_none() && !path.is_null() {
            let path = unsafe { CStr::from_ptr(path) }.to_string_lossy();
            self.manifest_path = Some(PathBuf::from(path.as_ref()));
        }
    }

    pub(crate) fn intern(&mut self, kind: Kind, name: *const c_char) -> u64 {
        if name.is_null() {
            return 0;
        }
        let name = unsafe { CStr::from_ptr(name) };
        if let Some(at) = self
            .names
            .iter()
            .position(|(k, n, _)| *k == kind && n.as_c_str() == name)
        {
            return at as u64 + 1;
        }
        if self.names.len() >= MAX_NAMES {
            return 0;
        }
        let text = name.to_string_lossy();
        let bound = match (self.mode(), kind) {
            (Mode::Game(l), Kind::Set) => (l.manifest.set(&text).map(Bound::Set))
                .or_else(|| l.manifest.layer(&text).map(Bound::Layer)),
            (Mode::Game(l), Kind::Digital) => l.manifest.action(&text, false).map(Bound::Game),
            (Mode::Game(l), Kind::Analog) => l.manifest.action(&text, true).map(Bound::Game),
            (Mode::Template { .. }, Kind::Set) => None,
            (&Mode::Template { loose }, _) => {
                origins::template_control(&text, loose).map(Bound::Template)
            }
        };
        self.names
            .push((kind, name.to_owned(), bound.unwrap_or(Bound::Unbound)));
        self.names.len() as u64
    }

    fn bound(&self, handle: u64) -> Bound {
        let found = handle
            .checked_sub(1)
            .and_then(|i| self.names.get(usize::try_from(i).ok()?));
        found.map_or(Bound::Unbound, |(_, _, b)| *b)
    }

    pub(crate) fn name(&self, handle: u64) -> *const c_char {
        let found = handle
            .checked_sub(1)
            .and_then(|i| self.names.get(usize::try_from(i).ok()?));
        found.map_or(c"".as_ptr(), |(_, n, _)| n.as_ptr())
    }

    pub(crate) fn activate_set(&mut self, pad: u64, set: u64) {
        if pad == ALL_CONTROLLERS {
            for s in self.sets.values_mut() {
                s.0 = set;
            }
        }
        self.sets.entry(pad).or_default().0 = set;
    }

    pub(crate) fn current_set(&self, pad: u64) -> u64 {
        let set = |h| self.sets.get(&h).map(|s| s.0).filter(|&s| s != 0);
        set(pad).or_else(|| set(ALL_CONTROLLERS)).unwrap_or(0)
    }

    pub(crate) fn activate_layer(&mut self, pad: u64, layer: u64) {
        let layers = &mut self.sets.entry(pad).or_default().1;
        if !layers.contains(&layer) && layers.len() < MAX_ACTIVE_LAYERS {
            layers.push(layer);
        }
    }

    /// For `ALL_CONTROLLERS`, on every pad.
    pub(crate) fn deactivate_layer(&mut self, pad: u64, layer: Option<u64>) {
        for (&p, s) in &mut self.sets {
            if p == pad || pad == ALL_CONTROLLERS {
                s.1.retain(|&l| layer.is_some_and(|layer| l != layer));
            }
        }
    }

    /// The pad's layers after those activated for every pad.
    pub(crate) fn active_layers(&self, pad: u64) -> Vec<u64> {
        let mut out: Vec<u64> = Vec::new();
        for h in [ALL_CONTROLLERS, pad] {
            for &l in self.sets.get(&h).map_or(&[][..], |s| &s.1[..]) {
                if !out.contains(&l) && out.len() < MAX_ACTIVE_LAYERS {
                    out.push(l);
                }
            }
        }
        out
    }

    /// The next read maps every pad again.
    pub(crate) fn new_frame(&mut self) {
        for p in self.pads.values_mut() {
            p.at = None;
        }
    }

    /// The pad's composed layout, rebuilt when its set or layers changed.
    fn pad_map(&mut self, pad: u64) -> Option<&mut PadMap> {
        let Some(Mode::Game(layouts)) = &self.mode else {
            return None;
        };
        let index = |h: u64| match self.bound(h) {
            Bound::Set(i) => Some(i),
            _ => None,
        };
        // Before the game picks a set, its first set plays.
        let set = index(self.current_set(pad)).unwrap_or(0);
        let layers: Vec<usize> = (self.active_layers(pad).into_iter())
            .filter_map(|h| match self.bound(h) {
                Bound::Layer(i) => Some(i),
                _ => None,
            })
            .collect();
        let key = (set, layers);
        if self.pads.get(&pad).is_none_or(|p| p.key != key) {
            let m = &layouts.manifest;
            let members = (m.sets.get(key.0).map(|s| &s.actions).into_iter())
                .chain(
                    key.1
                        .iter()
                        .filter_map(|&l| Some(&m.layers.get(l)?.actions)),
                )
                .flatten()
                .copied()
                .collect();
            let profile = layouts.profile(Some(key.0), &key.1);
            let map = PadMap {
                key,
                profile,
                members,
                mapper: Mapper::default(),
                out: BTreeMap::new(),
                at: None,
            };
            self.pads.insert(pad, map);
        }
        self.pads.get_mut(&pad)
    }

    /// The game action's value on the pad and whether its set offers it.
    fn game_value(
        &mut self,
        pad: u64,
        state: &ControllerState,
        id: u16,
    ) -> (Option<ActionValue>, bool) {
        let Some(map) = self.pad_map(pad) else {
            return (None, false);
        };
        let now = Instant::now();
        if map
            .at
            .is_none_or(|at| now.saturating_duration_since(at) >= BURST)
        {
            map.out = map
                .mapper
                .apply(&map.profile, state, now, true)
                .game_actions;
            map.at = Some(now);
        }
        (map.out.get(&id).copied(), map.members.contains(&id))
    }

    pub(crate) fn digital(
        &mut self,
        pad: u64,
        action: u64,
        state: &ControllerState,
    ) -> (bool, bool) {
        match self.bound(action) {
            Bound::Template(control) => (control.pressed(state), true),
            Bound::Game(id) => {
                let (value, active) = self.game_value(pad, state, id);
                (value == Some(ActionValue::Digital(true)), active)
            }
            _ => (false, false),
        }
    }

    /// `(EInputSourceMode, x, y, active)`.
    pub(crate) fn analog(
        &mut self,
        pad: u64,
        action: u64,
        state: &ControllerState,
    ) -> Option<(i32, f32, f32, bool)> {
        match self.bound(action) {
            Bound::Template(control) => control.analog(state).map(|(m, x, y)| (m, x, y, true)),
            Bound::Game(id) => {
                let (value, active) = self.game_value(pad, state, id);
                Some(match value {
                    Some(ActionValue::Analog { x, y, mode }) => (source_mode(mode), x, y, active),
                    _ => {
                        let mode = match &self.mode {
                            Some(Mode::Game(l)) => l.manifest.def(id).and_then(|d| d.mode),
                            _ => None,
                        };
                        (mode.map_or(0, source_mode), 0., 0., active)
                    }
                })
            }
            _ => None,
        }
    }

    /// The pad controls `action` is bound to now, at most `MAX_ORIGINS`.
    pub(crate) fn controls(&mut self, pad: u64, action: u64) -> Vec<Control> {
        match self.bound(action) {
            Bound::Template(control) => vec![control],
            Bound::Game(id) => {
                let Some(map) = self.pad_map(pad) else {
                    return Vec::new();
                };
                let layout = &map.profile.layout;
                let digital = (layout.base.bindings.iter())
                    .filter(|b| b.action == Action::GameAction { id })
                    .filter_map(|b| source_control(b.source));
                let analog = (layout.game_analog.iter())
                    .filter(|b| b.action == id)
                    .filter_map(|b| input_control(b.input));
                let mut out: Vec<Control> = Vec::new();
                for c in digital.chain(analog) {
                    if !out.contains(&c) && out.len() < MAX_ORIGINS {
                        out.push(c);
                    }
                }
                out
            }
            _ => Vec::new(),
        }
    }
}

/// `EInputSourceMode`.
fn source_mode(mode: AnalogMode) -> i32 {
    match mode {
        AnalogMode::Dpad => 1,
        AnalogMode::FourButtons => 3,
        AnalogMode::AbsoluteMouse => 4,
        AnalogMode::JoystickMove => 6,
        AnalogMode::JoystickMouse => 7,
        AnalogMode::Trigger => 10,
    }
}

fn source_control(source: Source) -> Option<Control> {
    use myinput::mapping::Direction::*;
    let way = |d| match d {
        Up => 0,
        Down => 1,
        Left => 2,
        Right => 3,
    };
    Some(match source {
        Source::Button { bit: bit @ 0..=3 } => Control(bit),
        Source::Button { bit: 4 } => Control::LEFT_BUMPER,
        Source::Button { bit: 5 } => Control::RIGHT_BUMPER,
        Source::Button { bit: 6 } => Control::VIEW,
        Source::Button { bit: 7 } => Control::MENU,
        Source::Button { bit: 9 } => Control::LEFT_STICK_CLICK,
        Source::Button { bit: 10 } => Control::RIGHT_STICK_CLICK,
        Source::Button { .. } => return None,
        // The trigger's click.
        Source::Trigger { index } => Control(9 + 2 * index.min(1)),
        Source::Dpad { direction } => Control(24 + way(direction)),
        Source::Stick { side, direction } => {
            let base = if side == StickSide::Left { 14 } else { 20 };
            Control(base + way(direction))
        }
    })
}

fn input_control(input: AnalogInput) -> Option<Control> {
    Some(match input {
        AnalogInput::Stick {
            side: StickSide::Left,
        } => Control::LEFT_STICK,
        AnalogInput::Stick {
            side: StickSide::Right,
        } => Control::RIGHT_STICK,
        AnalogInput::Trigger { index } => Control(8 + 2 * index.min(1)),
        AnalogInput::Dpad => Control::DPAD,
        AnalogInput::FaceButtons | AnalogInput::Gyro => return None,
    })
}

/// The file's text; one over `MAX_FILE` is refused whole, never cut.
fn read(path: &Path) -> Option<String> {
    let mut text = String::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(MAX_FILE + 1).read_to_string(&mut text).ok()?;
    if text.len() as u64 > MAX_FILE {
        crate::log("an action layout file is too large");
        return None;
    }
    Some(text)
}

/// The game's layouts from its manifest and cached official config, in the spec's order.
pub fn load(manifest_path: Option<&Path>, config_path: Option<&Path>) -> Mode {
    let manifest = manifest_path.and_then(read).and_then(|text| {
        parse_manifest(&text)
            .inspect_err(|_| crate::log("the game's action manifest could not be read"))
            .ok()
    });
    if let Some(text) = config_path.and_then(read) {
        // An older configuration carries its own actions.
        let own = || parse_manifest(&text).ok();
        if let Some(layouts) =
            (manifest.clone().or_else(own)).and_then(|m| parse_config(&text, &m).ok())
        {
            return game(layouts, "the official config");
        }
        crate::log("the official config could not be read");
    }
    if let (Some(m), Some(dir)) = (&manifest, manifest_path.and_then(Path::parent)) {
        let rank = |kind: &str| PREFERRED_TYPES.iter().position(|t| *t == kind);
        let mut defaults: Vec<_> = m.configurations.iter().collect();
        defaults.sort_by_key(|(kind, _)| rank(kind).unwrap_or(PREFERRED_TYPES.len()));
        for (_, path) in defaults {
            let path = Path::new(path);
            // Only a file beside the manifest or under its folder.
            if !path.components().all(|c| matches!(c, Component::Normal(_))) {
                continue;
            }
            if let Some(layouts) = read(&dir.join(path)).and_then(|t| parse_config(&t, m).ok()) {
                return game(layouts, "the manifest's default config");
            }
        }
    }
    crate::log("action layout: the standard gamepad template");
    Mode::Template {
        loose: manifest.is_none(),
    }
}

fn game(layouts: GameLayouts, from: &str) -> Mode {
    crate::log(&format!("action layout: {from}"));
    for what in &layouts.skipped {
        crate::log(&format!("action layout: {what} skipped"));
    }
    Mode::Game(Box::new(layouts))
}

/// In a game: the paths the host passed, else the one the game named.
pub(crate) fn load_from_env(game_manifest: Option<PathBuf>) -> Mode {
    let path = |name| std::env::var_os(name).map(PathBuf::from);
    let manifest = path(MANIFEST_ENV).or(game_manifest);
    load(manifest.as_deref(), path(CONFIG_ENV).as_deref())
}

#[cfg(test)]
#[path = "actions_tests.rs"]
mod tests;
