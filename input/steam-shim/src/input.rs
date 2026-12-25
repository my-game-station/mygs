//! `ISteamInput` (SteamInput001 to 006) answered from MyInput's virtual pads, over one core
//! that `ISteamController` (controller.rs) shares. Each version's vtable is a list of method
//! names in slot order, declared by us from Valve's public Steamworks docs (Itanium ABI: the
//! object's first word points at slot 0; no virtual destructor). Handles are `PadId.0`.

use crate::actions::{self, Actions, Kind, MAX_ACTIVE_LAYERS};
use crate::glyphs::{self, GlyphSize, GlyphStyle};
use crate::origins::{self, Control};
use crate::pads::{Pad, PadFamily, PadId, Pads};
use crate::seats::SeatFile;
use myinput::ControllerState;
use std::collections::HashMap;
use std::ffi::{CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// `STEAM_INPUT_MAX_COUNT`.
const MAX_COUNT: usize = 16;
/// How long a simple haptic event rumbles.
pub const HAPTIC_EVENT: Duration = Duration::from_millis(50);
/// How often a failed Steam Input marker write is tried again, and how many tries in all.
const MARKER_RETRY: Duration = Duration::from_secs(1);
const MARKER_TRIES: u32 = 30;
static MARKER_FAILED: AtomicBool = AtomicBool::new(false);
/// Slots every table has, so a miscounted tail answers zero instead of reading past it.
const TABLE_SLOTS: usize = 64;

/// A function's address for a vtable slot.
macro_rules! addr {
    ($f:ident) => {
        $f as *const () as usize
    };
}

/// What the core reads pads from: [`Pads`] in a game, a fake in tests.
pub trait PadSource: Send {
    fn list(&self) -> Vec<Pad>;
    /// The pad's slot and family while it is here; cheap, for per-call lookups.
    fn seat(&self, id: PadId) -> Option<(u8, PadFamily)>;
    fn poll(&mut self);
    fn state(&self, id: PadId) -> Option<ControllerState>;
    fn rumble(&self, id: PadId, strong: u16, weak: u16);
    fn pulse(&self, id: PadId, strong: u16, weak: u16, length: Duration);
    fn light(&self, id: PadId, rgb: [u8; 3]);
}

impl PadSource for Pads {
    fn list(&self) -> Vec<Pad> {
        Pads::list(self).cloned().collect()
    }
    fn seat(&self, id: PadId) -> Option<(u8, PadFamily)> {
        self.find(id).map(|l| (l.pad.slot, l.pad.family))
    }
    fn poll(&mut self) {
        Pads::poll(self);
    }
    fn state(&self, id: PadId) -> Option<ControllerState> {
        Pads::state(self, id)
    }
    fn rumble(&self, id: PadId, strong: u16, weak: u16) {
        Pads::rumble(self, id, strong, weak)
    }
    fn pulse(&self, id: PadId, strong: u16, weak: u16, length: Duration) {
        Pads::pulse(self, id, strong, weak, length)
    }
    fn light(&self, id: PadId, rgb: [u8; 3]) {
        Pads::light(self, id, rgb)
    }
}

/// `InputDigitalActionData_t`: two bytes, returned in rax.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DigitalData {
    pub state: bool,
    pub active: bool,
}

/// `InputAnalogActionData_t`, packed to 13 bytes as Valve declares it; returned in rax and rdx.
#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct AnalogData {
    pub mode: i32,
    pub x: f32,
    pub y: f32,
    pub active: bool,
}

/// `InputMotionData_t`: 40 bytes, returned through the caller's hidden buffer.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MotionData {
    /// x, y, z, w: rotation since the first sample.
    pub rot_quat: [f32; 4],
    /// -32767..32767 is -2..2 g.
    pub pos_accel: [f32; 3],
    /// -32767..32767 is -2000..2000 degrees per second.
    pub rot_vel: [f32; 3],
}

const GRAVITY: f32 = 9.80665;
/// MSC_TIMESTAMP is a u32 of microseconds, so `motion_timestamp_ns` wraps here.
const TIMESTAMP_WRAP_NS: u64 = (1 << 32) * 1000;

struct Orientation {
    quat: [f32; 4],
    last: Option<u64>,
}

struct Core {
    source: OnceLock<Mutex<Box<dyn PadSource>>>,
    open: fn() -> Box<dyn PadSource>,
    /// Where to tell the host the game uses Steam Input (`SeatFile::marker_path`).
    marker: OnceLock<PathBuf>,
    /// Written, or given up on: no more tries.
    marked: AtomicBool,
    /// Failed tries so far, and when the next one is due.
    marker_tries: Mutex<(u32, Option<Instant>)>,
    actions: Mutex<Actions>,
    motion: Mutex<HashMap<PadId, Orientation>>,
}

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Core {
    /// The game called `Init` or asked for controllers. The marker is written once; a write
    /// that fails (the host has not made the folder yet) is tried again at most once every
    /// `MARKER_RETRY`, `MARKER_TRIES` times in all, never on every frame.
    fn note_use(&self) {
        if self.marked.load(Ordering::Relaxed) {
            return;
        }
        let Some(path) = self.marker.get() else {
            return;
        };
        let mut tries = lock(&self.marker_tries);
        let now = Instant::now();
        if tries.1.is_some_and(|due| now < due) {
            return;
        }
        use std::os::unix::fs::OpenOptionsExt;
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
            .is_ok();
        tries.0 += u32::from(!written);
        tries.1 = Some(now + MARKER_RETRY);
        if !written && tries.0 >= MARKER_TRIES {
            crate::log_once(
                &MARKER_FAILED,
                "the Steam Input marker could not be written; the host will not learn this game uses it",
            );
        }
        self.marked
            .store(written || tries.0 >= MARKER_TRIES, Ordering::Relaxed);
    }

    fn pads(&self) -> MutexGuard<'_, Box<dyn PadSource>> {
        lock(self.source.get_or_init(|| Mutex::new((self.open)())))
    }

    fn seat(&self, handle: u64) -> Option<(u8, PadFamily)> {
        self.pads().seat(PadId(handle))
    }

    fn state(&self, handle: u64) -> Option<ControllerState> {
        self.pads().state(PadId(handle))
    }

    /// Present pads in slot order.
    fn connected(&self) -> Vec<Pad> {
        self.note_use();
        let mut pads = self.pads();
        pads.poll();
        let mut list = pads.list();
        list.sort_by_key(|p| p.slot);
        list
    }

    fn actions(&self) -> MutexGuard<'_, Actions> {
        lock(&self.actions)
    }

    fn digital(&self, handle: u64, action: u64) -> DigitalData {
        let Some(s) = self.state(handle) else {
            return DigitalData::default();
        };
        let (state, active) = self.actions().digital(handle, action, &s);
        DigitalData { state, active }
    }

    fn analog(&self, handle: u64, action: u64) -> AnalogData {
        let Some(s) = self.state(handle) else {
            return AnalogData::default();
        };
        self.actions().analog(handle, action, &s).map_or_else(
            Default::default,
            |(mode, x, y, active)| AnalogData { mode, x, y, active },
        )
    }

    /// Writes the origins of `action` on the pad's family; returns how many.
    fn origins(&self, handle: u64, action: u64, out: *mut u32) -> i32 {
        let Some((_, family)) = self.seat(handle) else {
            return 0;
        };
        if out.is_null() {
            return 0;
        }
        let controls = self.actions().controls(handle, action);
        for (i, control) in controls.iter().enumerate() {
            unsafe { *out.add(i) = control.origin(family) };
        }
        controls.len() as i32
    }

    fn motion(&self, handle: u64) -> MotionData {
        let Some(s) = self.state(handle) else {
            return MotionData::default();
        };
        if s.gyro.is_none() && s.acceleration.is_none() {
            return MotionData::default();
        }
        let gyro = s.gyro.unwrap_or_default();
        let accel = s.acceleration.unwrap_or_default();
        let mut motion = lock(&self.motion);
        let o = motion.entry(PadId(handle)).or_insert(Orientation {
            quat: [0., 0., 0., 1.],
            last: None,
        });
        if let Some(now) = s.motion_timestamp_ns {
            if let Some(last) = o.last {
                let ns = (now % TIMESTAMP_WRAP_NS + TIMESTAMP_WRAP_NS - last % TIMESTAMP_WRAP_NS)
                    % TIMESTAMP_WRAP_NS;
                // shortcut: integrates the latest sample over the whole gap, exact only when
                // the game reads every sample; integrate in the reader thread if drift shows.
                if ns > 0 && ns <= 1_000_000_000 {
                    o.quat = rotate(o.quat, gyro, ns as f32 / 1e9);
                }
            }
            o.last = Some(now);
        }
        MotionData {
            rot_quat: o.quat,
            pos_accel: accel.map(|a| a / GRAVITY / 2. * 32767.),
            rot_vel: gyro.map(|g| g.to_degrees() / 2000. * 32767.),
        }
    }

    fn rumble(&self, handle: u64, strong: u16, weak: u16, length: Option<Duration>) {
        let pads = self.pads();
        if pads.seat(PadId(handle)).is_none() {
            return;
        }
        match length {
            Some(length) => pads.pulse(PadId(handle), strong, weak, length),
            None => pads.rumble(PadId(handle), strong, weak),
        }
    }
}

/// `q` turned by `gyro` (rad/s) for `seconds`.
fn rotate(q: [f32; 4], gyro: [f32; 3], seconds: f32) -> [f32; 4] {
    let angle = gyro.map(|g| g * seconds);
    let theta = angle.iter().map(|a| a * a).sum::<f32>().sqrt();
    if theta == 0. {
        return q;
    }
    let s = (theta / 2.).sin() / theta;
    let [rx, ry, rz, rw] = [angle[0] * s, angle[1] * s, angle[2] * s, (theta / 2.).cos()];
    let [x, y, z, w] = q;
    let r = [
        w * rx + x * rw + y * rz - z * ry,
        w * ry - x * rz + y * rw + z * rx,
        w * rz + x * ry - y * rx + z * rw,
        w * rw - x * rx - y * ry - z * rz,
    ];
    let n = r.iter().map(|v| v * v).sum::<f32>().sqrt();
    r.map(|v| v / n)
}

/// Our object: the game holds its address and calls through its first word.
#[repr(C)]
pub(crate) struct Object {
    vtable: *const usize,
    core: &'static Core,
}

static FAILED: AtomicBool = AtomicBool::new(false);
static UNKNOWN_VERSION: AtomicBool = AtomicBool::new(false);

/// Runs a method on the object's core; a null object or a panic answers `fallback`, as Steam
/// Input with no controllers does.
fn with<R>(this: *mut Object, fallback: R, f: impl FnOnce(&Core) -> R) -> R {
    if this.is_null() {
        return fallback;
    }
    let core = unsafe { (*this).core };
    catch_unwind(AssertUnwindSafe(|| f(core))).unwrap_or_else(|_| {
        crate::log_once(
            &FAILED,
            "a Steam Input call failed and answered no controllers",
        );
        fallback
    })
}

/// Answers the Steam Input interfaces from one pad source.
pub struct ShimInput {
    core: &'static Core,
    /// (controller interface, version, object) for every object handed out.
    objects: Mutex<Vec<(bool, u32, usize)>>,
}

impl ShimInput {
    /// Steam's standard gamepad template answers its actions.
    pub fn new(source: Box<dyn PadSource>) -> ShimInput {
        Self::with_mode(source, actions::Mode::Template { loose: true })
    }

    pub fn with_mode(source: Box<dyn PadSource>, mode: actions::Mode) -> ShimInput {
        // The source is set at once, so the game's pads are never opened.
        let shim = Self::lazy(game_pads, Actions::with_mode(mode));
        let _ = shim.core.source.set(Mutex::new(source));
        shim
    }

    /// Opens the pads on the first call that needs them, not when the interface is handed out.
    fn lazy(open: fn() -> Box<dyn PadSource>, actions: Actions) -> ShimInput {
        ShimInput {
            core: Box::leak(Box::new(Core {
                source: OnceLock::new(),
                open,
                marker: OnceLock::new(),
                marked: AtomicBool::new(false),
                marker_tries: Mutex::default(),
                actions: Mutex::new(actions),
                motion: Mutex::default(),
            })),
            objects: Mutex::default(),
        }
    }

    /// The game's first use of Steam Input leaves the host this marker.
    pub fn mark_use_at(&self, marker: PathBuf) {
        let _ = self.core.marker.set(marker);
    }

    fn object(&self, controller: bool, version: u32) -> *mut c_void {
        let slots = if controller {
            crate::controller::controller_slots(version)
        } else {
            input_slots(version)
        };
        let Some(slots) = slots else {
            let kind = if controller { "Controller" } else { "Input" };
            let message =
                format!("Steam{kind}{version:03} not declared, passed to Valve's library");
            crate::log_once(&UNKNOWN_VERSION, &message);
            return std::ptr::null_mut();
        };
        let mut objects = lock(&self.objects);
        if let Some(&(_, _, o)) = objects
            .iter()
            .find(|(c, v, _)| *c == controller && *v == version)
        {
            return o as *mut c_void;
        }
        let mut table: Vec<usize> = slots
            .iter()
            .map(|s| method_address(s, controller).unwrap_or(addr!(nothing)))
            .collect();
        table.resize(TABLE_SLOTS.max(table.len()), addr!(nothing));
        let object = Box::leak(Box::new(Object {
            vtable: table.leak().as_ptr(),
            core: self.core,
        })) as *mut Object as *mut c_void;
        objects.push((controller, version, object as usize));
        object
    }

    /// `SteamInput` `version`: the number at the end of the requested name (`SteamInput006`
    /// is 6), or 0 when there is none. Null passes the request to Valve's library, which
    /// answers as Steam Input with no controllers.
    pub fn steam_input(&self, version: u32) -> *mut c_void {
        self.object(false, version)
    }
    /// `SteamController` `version`, as [`Self::steam_input`].
    pub fn steam_controller(&self, version: u32) -> *mut c_void {
        self.object(true, version)
    }
}

/// The game's pads: MyInput's virtual pads under `/`, seated by the host's seat file.
fn game_pads() -> Box<dyn PadSource> {
    let mut pads = Pads::scan(Path::new("/"), None);
    if let Some(path) = SeatFile::env_path() {
        pads.follow_seats(path);
    }
    Box::new(pads)
}

/// The stand-in's answer in a game.
pub fn process() -> &'static ShimInput {
    static SHIM: OnceLock<ShimInput> = OnceLock::new();
    SHIM.get_or_init(|| {
        let shim = ShimInput::lazy(game_pads, Actions::new(actions::load_from_env));
        if let Some(seats) = SeatFile::env_path() {
            shim.mark_use_at(SeatFile::marker_path(&seats));
        }
        shim
    })
}

// Method names and order checked against two public sources (Proton's lsteamclient vtables
// and gbe_fork's SDK headers, 19 Dec 2026). 001 and 002 are the same; 005 is 006 without
// its last slot; 007 is 006. Valve published no 003 or 004: those, and any version not
// declared here, go to Valve's library (client.rs), which has no pads since 0227.
const INPUT_001: &[&str] = &[
    "Init",                          // 0
    "Shutdown",                      // 1
    "RunFrame",                      // 2
    "GetConnectedControllers",       // 3
    "GetActionSetHandle",            // 4
    "ActivateActionSet",             // 5
    "GetCurrentActionSet",           // 6
    "ActivateActionSetLayer",        // 7
    "DeactivateActionSetLayer",      // 8
    "DeactivateAllActionSetLayers",  // 9
    "GetActiveActionSetLayers",      // 10
    "GetDigitalActionHandle",        // 11
    "GetDigitalActionData",          // 12
    "GetDigitalActionOrigins",       // 13
    "GetAnalogActionHandle",         // 14
    "GetAnalogActionData",           // 15
    "GetAnalogActionOrigins",        // 16
    "GetGlyphForActionOrigin",       // 17
    "GetStringForActionOrigin",      // 18
    "StopAnalogActionMomentum",      // 19
    "GetMotionData",                 // 20
    "TriggerVibration",              // 21
    "SetLEDColor",                   // 22
    "TriggerHapticPulse",            // 23
    "TriggerRepeatedHapticPulse",    // 24
    "ShowBindingPanel",              // 25
    "GetInputTypeForHandle",         // 26
    "GetControllerForGamepadIndex",  // 27
    "GetGamepadIndexForController",  // 28
    "GetStringForXboxOrigin",        // 29
    "GetGlyphForXboxOrigin",         // 30
    "GetActionOriginFromXboxOrigin", // 31
    "TranslateActionOrigin",         // 32
    "GetDeviceBindingRevision",      // 33
    "GetRemotePlaySessionID",        // 34
];

const INPUT_006: &[&str] = &[
    "Init",                                 // 0
    "Shutdown",                             // 1
    "SetInputActionManifestFilePath",       // 2
    "RunFrame",                             // 3
    "BWaitForData",                         // 4
    "BNewDataAvailable",                    // 5
    "GetConnectedControllers",              // 6
    "EnableDeviceCallbacks",                // 7
    "EnableActionEventCallbacks",           // 8
    "GetActionSetHandle",                   // 9
    "ActivateActionSet",                    // 10
    "GetCurrentActionSet",                  // 11
    "ActivateActionSetLayer",               // 12
    "DeactivateActionSetLayer",             // 13
    "DeactivateAllActionSetLayers",         // 14
    "GetActiveActionSetLayers",             // 15
    "GetDigitalActionHandle",               // 16
    "GetDigitalActionData",                 // 17
    "GetDigitalActionOrigins",              // 18
    "GetStringForDigitalActionName",        // 19
    "GetAnalogActionHandle",                // 20
    "GetAnalogActionData",                  // 21
    "GetAnalogActionOrigins",               // 22
    "GetGlyphPNGForActionOrigin",           // 23
    "GetGlyphSVGForActionOrigin",           // 24
    "GetGlyphForActionOrigin_Legacy",       // 25
    "GetStringForActionOrigin",             // 26
    "GetStringForAnalogActionName",         // 27
    "StopAnalogActionMomentum",             // 28
    "GetMotionData",                        // 29
    "TriggerVibration",                     // 30
    "TriggerVibrationExtended",             // 31
    "TriggerSimpleHapticEvent",             // 32
    "SetLEDColor",                          // 33
    "Legacy_TriggerHapticPulse",            // 34
    "Legacy_TriggerRepeatedHapticPulse",    // 35
    "ShowBindingPanel",                     // 36
    "GetInputTypeForHandle",                // 37
    "GetControllerForGamepadIndex",         // 38
    "GetGamepadIndexForController",         // 39
    "GetStringForXboxOrigin",               // 40
    "GetGlyphForXboxOrigin",                // 41
    "GetActionOriginFromXboxOrigin",        // 42
    "TranslateActionOrigin",                // 43
    "GetDeviceBindingRevision",             // 44
    "GetRemotePlaySessionID",               // 45
    "GetSessionInputConfigurationSettings", // 46
    "SetDualSenseTriggerEffect",            // 47
];

/// SteamInput `version`'s slots, or None for a version we do not declare.
pub fn input_slots(version: u32) -> Option<&'static [&'static str]> {
    match version {
        1 | 2 => Some(INPUT_001),
        5 => Some(&INPUT_006[..47]),
        // 007 has 006's methods with the same argument and return types.
        6 | 7 => Some(INPUT_006),
        _ => None,
    }
}

/// The function answering method `name`. `controller` methods take `EControllerActionOrigin`
/// numbers, which we do not map: they report no origins.
pub(crate) fn method_address(name: &str, controller: bool) -> Option<usize> {
    let origin_fns: [usize; 6] = if controller {
        [
            addr!(no_origins),
            addr!(no_origins),
            addr!(empty_string),
            addr!(empty_string),
            addr!(nothing),
            addr!(nothing),
        ]
    } else {
        [
            addr!(digital_origins),
            addr!(analog_origins),
            addr!(glyph_legacy),
            addr!(string_for_origin),
            addr!(origin_from_xbox),
            addr!(translate_origin),
        ]
    };
    Some(match name {
        "Init" => addr!(init),
        "Shutdown" | "BNewDataAvailable" => addr!(yes),
        "SetInputActionManifestFilePath" => addr!(set_manifest),
        "RunFrame" => addr!(run_frame),
        "BWaitForData" => addr!(wait_for_data),
        "GetConnectedControllers" => addr!(connected),
        "GetActionSetHandle" => addr!(set_handle),
        "GetDigitalActionHandle" => addr!(digital_handle),
        "GetAnalogActionHandle" => addr!(analog_handle),
        "ActivateActionSet" => addr!(activate_set),
        "GetCurrentActionSet" => addr!(current_set),
        "ActivateActionSetLayer" => addr!(activate_layer),
        "DeactivateActionSetLayer" => addr!(deactivate_layer),
        "DeactivateAllActionSetLayers" => addr!(deactivate_layers),
        "GetActiveActionSetLayers" => addr!(active_layers),
        "GetDigitalActionData" => addr!(digital_data),
        "GetAnalogActionData" => addr!(analog_data),
        "GetStringForDigitalActionName" | "GetStringForAnalogActionName" => {
            addr!(action_name)
        }
        "GetDigitalActionOrigins" => origin_fns[0],
        "GetAnalogActionOrigins" => origin_fns[1],
        "GetGlyphForActionOrigin" | "GetGlyphForActionOrigin_Legacy" => origin_fns[2],
        "GetStringForActionOrigin" => origin_fns[3],
        "GetActionOriginFromXboxOrigin" => origin_fns[4],
        "TranslateActionOrigin" => origin_fns[5],
        "GetGlyphPNGForActionOrigin" => addr!(glyph_png),
        "GetGlyphSVGForActionOrigin" => addr!(glyph_svg),
        "GetMotionData" => addr!(motion_data),
        "TriggerVibration" => addr!(vibrate),
        "TriggerVibrationExtended" => addr!(vibrate_extended),
        "TriggerSimpleHapticEvent" => addr!(haptic_event),
        "SetLEDColor" => addr!(led),
        "GetInputTypeForHandle" => addr!(input_type),
        "GetControllerForGamepadIndex" => addr!(controller_for_index),
        "GetGamepadIndexForController" => addr!(index_for_controller),
        "GetStringForXboxOrigin" => addr!(string_for_xbox),
        "GetGlyphForXboxOrigin" => addr!(glyph_for_xbox),
        "GetSessionInputConfigurationSettings" => addr!(configuration_types),
        // False, zero or nothing, without touching their arguments: a binding panel and a
        // binding revision are optional, and the rest have no MyInput counterpart yet.
        "ShowBindingPanel"
        | "ShowDigitalActionOrigins"
        | "ShowAnalogActionOrigins"
        | "EnableDeviceCallbacks"
        | "EnableActionEventCallbacks"
        | "StopAnalogActionMomentum"
        | "TriggerHapticPulse"
        | "TriggerRepeatedHapticPulse"
        | "Legacy_TriggerHapticPulse"
        | "Legacy_TriggerRepeatedHapticPulse"
        | "GetDeviceBindingRevision"
        | "GetControllerBindingRevision"
        | "GetRemotePlaySessionID"
        | "SetDualSenseTriggerEffect" => addr!(nothing),
        _ => return None,
    })
}

type This = *mut Object;

/// Zero in rax: false, no handle, no count, no origin, null, or nothing for a void method.
/// Never for a method returning a struct.
unsafe extern "C" fn nothing() -> u64 {
    0
}

unsafe extern "C" fn yes() -> bool {
    true
}

unsafe extern "C" fn init(this: This, _explicitly_call_run_frame: bool) -> bool {
    with(this, true, |c| {
        c.note_use();
        true
    })
}

unsafe extern "C" fn set_manifest(this: This, path: *const c_char) -> bool {
    with(this, true, |c| {
        c.actions().set_manifest_path(path);
        true
    })
}

unsafe extern "C" fn run_frame(this: This, _reserved: bool) {
    with(this, (), |c| {
        c.pads().poll();
        c.actions().new_frame();
    })
}

unsafe extern "C" fn wait_for_data(this: This, forever: bool, timeout_ms: u32) -> bool {
    // Pads are read live; one frame's wait stands in for "new data".
    let ms = if forever { 16 } else { timeout_ms.min(16) };
    with(this, false, |_| {
        std::thread::sleep(Duration::from_millis(ms.into()));
        true
    })
}

unsafe extern "C" fn connected(this: This, out: *mut u64) -> i32 {
    with(this, 0, |c| {
        let pads = c.connected();
        let n = pads.len().min(MAX_COUNT);
        if !out.is_null() {
            for (i, p) in pads.iter().take(n).enumerate() {
                unsafe { *out.add(i) = p.id.0 };
            }
        }
        n as i32
    })
}

unsafe extern "C" fn set_handle(this: This, name: *const c_char) -> u64 {
    with(this, 0, |c| c.actions().intern(Kind::Set, name))
}

unsafe extern "C" fn digital_handle(this: This, name: *const c_char) -> u64 {
    with(this, 0, |c| c.actions().intern(Kind::Digital, name))
}

unsafe extern "C" fn analog_handle(this: This, name: *const c_char) -> u64 {
    with(this, 0, |c| c.actions().intern(Kind::Analog, name))
}

unsafe extern "C" fn activate_set(this: This, pad: u64, set: u64) {
    with(this, (), |c| c.actions().activate_set(pad, set))
}

unsafe extern "C" fn current_set(this: This, pad: u64) -> u64 {
    with(this, 0, |c| c.actions().current_set(pad))
}

unsafe extern "C" fn activate_layer(this: This, pad: u64, layer: u64) {
    with(this, (), |c| c.actions().activate_layer(pad, layer))
}

unsafe extern "C" fn deactivate_layer(this: This, pad: u64, layer: u64) {
    with(this, (), |c| c.actions().deactivate_layer(pad, Some(layer)))
}

unsafe extern "C" fn deactivate_layers(this: This, pad: u64) {
    with(this, (), |c| c.actions().deactivate_layer(pad, None))
}

/// The pad's layers, those activated for every pad first; `out` holds `MAX_ACTIVE_LAYERS`.
unsafe extern "C" fn active_layers(this: This, pad: u64, out: *mut u64) -> i32 {
    with(this, 0, |c| {
        if out.is_null() {
            return 0;
        }
        let layers = c.actions().active_layers(pad);
        for (i, l) in layers.iter().take(MAX_ACTIVE_LAYERS).enumerate() {
            unsafe { *out.add(i) = *l };
        }
        layers.len().min(MAX_ACTIVE_LAYERS) as i32
    })
}

unsafe extern "C" fn digital_data(this: This, pad: u64, action: u64) -> DigitalData {
    with(this, DigitalData::default(), |c| c.digital(pad, action))
}

unsafe extern "C" fn analog_data(this: This, pad: u64, action: u64) -> AnalogData {
    with(this, AnalogData::default(), |c| c.analog(pad, action))
}

unsafe extern "C" fn action_name(this: This, action: u64) -> *const c_char {
    with(this, c"".as_ptr(), |c| c.actions().name(action))
}

unsafe extern "C" fn digital_origins(
    this: This,
    pad: u64,
    _set: u64,
    action: u64,
    out: *mut u32,
) -> i32 {
    with(this, 0, |c| c.origins(pad, action, out))
}

unsafe extern "C" fn analog_origins(
    this: This,
    pad: u64,
    _set: u64,
    action: u64,
    out: *mut u32,
) -> i32 {
    with(this, 0, |c| c.origins(pad, action, out))
}

unsafe extern "C" fn no_origins(_: This, _: u64, _: u64, _: u64, _: *mut u32) -> i32 {
    0
}

unsafe extern "C" fn empty_string() -> *const c_char {
    c"".as_ptr()
}

/// A C string that lives for the process; each distinct text is kept once.
fn keep(text: &[u8]) -> *const c_char {
    static KEPT: Mutex<Vec<CString>> = Mutex::new(Vec::new());
    let Ok(text) = CString::new(text) else {
        return c"".as_ptr();
    };
    let mut kept = lock(&KEPT);
    if let Some(k) = kept.iter().find(|k| **k == text) {
        return k.as_ptr();
    }
    kept.push(text);
    kept.last().map_or(c"".as_ptr(), |k| k.as_ptr())
}

fn path_string(path: Option<PathBuf>) -> *const c_char {
    path.map_or(c"".as_ptr(), |p| keep(p.as_os_str().as_encoded_bytes()))
}

unsafe extern "C" fn glyph_png(this: This, origin: u32, size: i32, flags: u32) -> *const c_char {
    let size = match size {
        0 => GlyphSize::Small,
        1 => GlyphSize::Medium,
        _ => GlyphSize::Large,
    };
    with(this, c"".as_ptr(), |_| {
        path_string(glyphs::glyph_path(
            origin,
            size,
            GlyphStyle::from_flags(flags),
        ))
    })
}

unsafe extern "C" fn glyph_svg(this: This, origin: u32, flags: u32) -> *const c_char {
    with(this, c"".as_ptr(), |_| {
        let png = glyphs::glyph_path(origin, GlyphSize::Large, GlyphStyle::from_flags(flags));
        path_string(png.map(|p| p.with_extension("svg")))
    })
}

unsafe extern "C" fn glyph_legacy(this: This, origin: u32) -> *const c_char {
    with(this, c"".as_ptr(), |_| {
        path_string(glyphs::glyph_path(
            origin,
            GlyphSize::Medium,
            GlyphStyle::LEGACY,
        ))
    })
}

unsafe extern "C" fn string_for_origin(this: This, origin: u32) -> *const c_char {
    with(this, c"".as_ptr(), |_| {
        keep(glyphs::origin_name(origin).as_bytes())
    })
}

fn xbox_origin(xbox: u32) -> Option<u32> {
    (xbox < 28).then(|| Control(xbox as u8).origin(PadFamily::Xbox))
}

unsafe extern "C" fn string_for_xbox(this: This, xbox: u32) -> *const c_char {
    with(this, c"".as_ptr(), |_| {
        keep(xbox_origin(xbox).map_or("", glyphs::origin_name).as_bytes())
    })
}

unsafe extern "C" fn glyph_for_xbox(this: This, xbox: u32) -> *const c_char {
    with(this, c"".as_ptr(), |_| {
        path_string(
            xbox_origin(xbox)
                .and_then(|o| glyphs::glyph_path(o, GlyphSize::Medium, GlyphStyle::LEGACY)),
        )
    })
}

unsafe extern "C" fn origin_from_xbox(this: This, pad: u64, xbox: u32) -> u32 {
    with(this, 0, |c| match (c.seat(pad), xbox < 28) {
        (Some((_, family)), true) => Control(xbox as u8).origin(family),
        _ => 0,
    })
}

unsafe extern "C" fn translate_origin(this: This, kind: i32, origin: u32) -> u32 {
    with(this, origin, |c| {
        // Unknown asks for the most recently used pad: the first seated one here.
        let family = origins::family_of_type(kind).or_else(|| {
            (kind == 0).then(|| c.connected().first().map_or(PadFamily::Xbox, |p| p.family))
        });
        match (family, Control::from_origin(origin)) {
            (Some(f), Some(control)) => control.origin(f),
            _ => origin,
        }
    })
}

unsafe extern "C" fn motion_data(this: This, pad: u64) -> MotionData {
    with(this, MotionData::default(), |c| c.motion(pad))
}

unsafe extern "C" fn vibrate(this: This, pad: u64, left: u16, right: u16) {
    with(this, (), |c| c.rumble(pad, left, right, None))
}

unsafe extern "C" fn vibrate_extended(this: This, pad: u64, left: u16, right: u16, _: u16, _: u16) {
    with(this, (), |c| c.rumble(pad, left, right, None))
}

/// `EControllerHapticLocation`: Left 1, Right 2, Both 3.
unsafe extern "C" fn haptic_event(
    this: This,
    pad: u64,
    location: i32,
    intensity: u8,
    _gain_db: i8,
    _other_intensity: u8,
    _other_gain_db: i8,
) {
    let level = u16::from(intensity) * 257;
    let strong = if location & 1 != 0 { level } else { 0 };
    let weak = if location & 2 != 0 { level } else { 0 };
    with(this, (), |c| {
        c.rumble(pad, strong, weak, Some(HAPTIC_EVENT))
    })
}

/// `ESteamControllerLEDFlag`: 1 restores the user's colour, which the pad keeps itself.
unsafe extern "C" fn led(this: This, pad: u64, r: u8, g: u8, b: u8, flags: u32) {
    if flags & 1 != 0 {
        return;
    }
    with(this, (), |c| {
        if c.seat(pad).is_some() {
            c.pads().light(PadId(pad), [r, g, b]);
        }
    })
}

unsafe extern "C" fn input_type(this: This, pad: u64) -> i32 {
    with(this, 0, |c| {
        c.seat(pad).map_or(0, |(_, f)| origins::input_type(f))
    })
}

unsafe extern "C" fn controller_for_index(this: This, index: i32) -> u64 {
    with(this, 0, |c| {
        c.connected()
            .iter()
            .find(|p| i32::from(p.slot) == index)
            .map_or(0, |p| p.id.0)
    })
}

unsafe extern "C" fn index_for_controller(this: This, pad: u64) -> i32 {
    with(this, -1, |c| {
        c.seat(pad).map_or(-1, |(slot, _)| i32::from(slot))
    })
}

/// `ESteamInputConfigurationEnableType`: PlayStation, Xbox, generic and Switch are all
/// answered here.
unsafe extern "C" fn configuration_types() -> u16 {
    1 | 2 | 4 | 8
}

#[cfg(test)]
#[path = "input_tests.rs"]
mod tests;
