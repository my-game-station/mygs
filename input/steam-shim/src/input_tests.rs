use super::*;
use crate::pads::{Pad, PadFamily, PadId};
use myinput::ControllerState;
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// A pad source the test fills in; it records what the game sent back.
#[derive(Clone, Default)]
struct Fake {
    pads: Arc<Mutex<Vec<Pad>>>,
    states: Arc<Mutex<HashMap<PadId, ControllerState>>>,
    sent: Arc<Mutex<Vec<String>>>,
    polls: Arc<Mutex<u32>>,
}

impl PadSource for Fake {
    fn list(&self) -> Vec<Pad> {
        self.pads.lock().unwrap().clone()
    }
    fn seat(&self, id: PadId) -> Option<(u8, PadFamily)> {
        let pads = self.pads.lock().unwrap();
        pads.iter().find(|p| p.id == id).map(|p| (p.slot, p.family))
    }
    fn poll(&mut self) {
        *self.polls.lock().unwrap() += 1;
    }
    fn state(&self, id: PadId) -> Option<ControllerState> {
        let here = self.pads.lock().unwrap().iter().any(|p| p.id == id);
        here.then(|| {
            self.states
                .lock()
                .unwrap()
                .get(&id)
                .cloned()
                .unwrap_or_default()
        })
    }
    fn rumble(&self, id: PadId, strong: u16, weak: u16) {
        self.sent
            .lock()
            .unwrap()
            .push(format!("rumble {} {strong} {weak}", id.0));
    }
    fn pulse(&self, id: PadId, strong: u16, weak: u16, length: std::time::Duration) {
        self.sent.lock().unwrap().push(format!(
            "pulse {} {strong} {weak} {}",
            id.0,
            length.as_millis()
        ));
    }
    fn light(&self, id: PadId, rgb: [u8; 3]) {
        self.sent
            .lock()
            .unwrap()
            .push(format!("light {} {rgb:?}", id.0));
    }
}

fn pad(id: u64, slot: u8, family: PadFamily) -> Pad {
    Pad {
        id: PadId(id),
        slot,
        family,
        event: PathBuf::from(format!("/dev/input/event{id}")),
        motion: None,
        hidraw: None,
    }
}

fn shim(pads: Vec<Pad>) -> (Fake, &'static ShimInput) {
    let fake = Fake::default();
    *fake.pads.lock().unwrap() = pads;
    let shim = Box::leak(Box::new(ShimInput::new(Box::new(fake.clone()))));
    (fake, shim)
}

/// The method `name` of SteamInput `version` on `object`, as the game calls it.
fn method<F: Copy>(object: *mut c_void, slots: &[&str], name: &str) -> F {
    let slot = slots.iter().position(|s| *s == name).expect(name);
    assert_eq!(size_of::<F>(), size_of::<usize>());
    unsafe {
        let vtable = *object.cast::<*const usize>();
        std::mem::transmute_copy(&*vtable.add(slot))
    }
}

struct Game {
    object: *mut c_void,
    slots: &'static [&'static str],
}

impl Game {
    fn input(shim: &ShimInput, version: u32) -> Game {
        Game {
            object: shim.steam_input(version),
            slots: input_slots(version).unwrap(),
        }
    }
    fn get<F: Copy>(&self, name: &str) -> F {
        method(self.object, self.slots, name)
    }
    fn connected(&self) -> Vec<u64> {
        let f: extern "C" fn(*mut c_void, *mut u64) -> i32 = self.get("GetConnectedControllers");
        let mut out = [0u64; 16];
        let n = f(self.object, out.as_mut_ptr());
        out[..n as usize].to_vec()
    }
    fn handle(&self, name: &str, of: &CStr) -> u64 {
        let f: extern "C" fn(*mut c_void, *const c_char) -> u64 = self.get(name);
        f(self.object, of.as_ptr())
    }
    fn digital(&self, pad: u64, action: u64) -> DigitalData {
        let f: extern "C" fn(*mut c_void, u64, u64) -> DigitalData =
            self.get("GetDigitalActionData");
        f(self.object, pad, action)
    }
    fn analog(&self, pad: u64, action: u64) -> AnalogData {
        let f: extern "C" fn(*mut c_void, u64, u64) -> AnalogData = self.get("GetAnalogActionData");
        f(self.object, pad, action)
    }
    fn motion(&self, pad: u64) -> MotionData {
        let f: extern "C" fn(*mut c_void, u64) -> MotionData = self.get("GetMotionData");
        f(self.object, pad)
    }
    fn run_frame(&self) {
        let f: extern "C" fn(*mut c_void, bool) = self.get("RunFrame");
        f(self.object, true);
    }
}

#[test]
fn slot_tables_have_the_published_counts_and_every_name_answers() {
    for (version, count) in [(1, 35), (2, 35), (5, 47), (6, 48), (7, 48)] {
        let slots = input_slots(version).unwrap();
        assert_eq!(slots.len(), count, "SteamInput00{version}");
        assert!(slots.iter().all(|s| method_address(s, false).is_some()));
    }
    for (version, count) in [(3, 17), (4, 22), (5, 26), (6, 31), (7, 34), (8, 34)] {
        let slots = crate::controller::controller_slots(version).unwrap();
        assert_eq!(slots.len(), count, "SteamController00{version}");
        assert!(slots.iter().all(|s| method_address(s, true).is_some()));
    }
    // The slots that write the game's memory, where a wrong index would corrupt it.
    let at = |slots: &[&str], name: &str| slots.iter().position(|s| *s == name);
    let input = |v| input_slots(v).unwrap();
    let controller = |v| crate::controller::controller_slots(v).unwrap();
    assert_eq!(at(input(1), "GetMotionData"), Some(20));
    assert_eq!(at(input(6), "GetConnectedControllers"), Some(6));
    assert_eq!(at(input(6), "GetActiveActionSetLayers"), Some(15));
    assert_eq!(at(input(6), "GetDigitalActionOrigins"), Some(18));
    assert_eq!(at(input(6), "GetAnalogActionOrigins"), Some(22));
    assert_eq!(at(input(6), "GetMotionData"), Some(29));
    assert_eq!(input(7), input(6));
    assert_eq!(at(controller(4), "GetMotionData"), Some(19));
    assert_eq!(at(controller(5), "GetMotionData"), Some(21));
    assert_eq!(at(controller(6), "GetMotionData"), Some(25));
    assert_eq!(at(controller(8), "GetMotionData"), Some(20));
    for unpublished in [0, 3, 4, 8] {
        assert!(
            input_slots(unpublished).is_none(),
            "SteamInput00{unpublished}"
        );
    }
    assert!(crate::controller::controller_slots(2).is_none());
    let (_, shim) = shim(vec![]);
    assert!(
        shim.steam_input(8).is_null(),
        "null tells client.rs to ask Valve's library"
    );
    assert!(shim.steam_controller(9).is_null());
    assert_eq!(
        shim.steam_input(6),
        shim.steam_input(6),
        "one object per version"
    );
}

#[test]
fn connected_controllers_in_slot_order() {
    let (fake, shim) = shim(vec![
        pad(7, 1, PadFamily::Xbox),
        pad(3, 0, PadFamily::DualSense),
    ]);
    let game = Game::input(shim, 6);
    assert_eq!(game.connected(), vec![3, 7]);
    let polls = *fake.polls.lock().unwrap();
    game.run_frame();
    assert_eq!(
        *fake.polls.lock().unwrap(),
        polls + 1,
        "RunFrame polls the pads"
    );
    for version in [1, 2, 5, 6, 7] {
        assert_eq!(Game::input(shim, version).connected(), vec![3, 7]);
    }
}

#[test]
fn input_type_matches_family() {
    let families = [
        (PadFamily::DualSense, 13),
        (PadFamily::DualSenseEdge, 13),
        (PadFamily::DualShock4, 5),
        (PadFamily::Xbox, 3),
        (PadFamily::Xbox360, 2),
        (PadFamily::SwitchPro, 10),
        (PadFamily::Generic, 4),
    ];
    let pads = families
        .iter()
        .enumerate()
        .map(|(i, (f, _))| pad(i as u64 + 1, i as u8, *f))
        .collect();
    let (_, shim) = shim(pads);
    let game = Game::input(shim, 6);
    let kind: extern "C" fn(*mut c_void, u64) -> i32 = game.get("GetInputTypeForHandle");
    for (i, (_, expected)) in families.iter().enumerate() {
        assert_eq!(kind(game.object, i as u64 + 1), *expected);
    }
    assert_eq!(kind(game.object, 99), 0);
}

#[test]
fn gamepad_index_round_trips() {
    let (_, shim) = shim(vec![
        pad(4, 2, PadFamily::Xbox),
        pad(9, 0, PadFamily::DualShock4),
    ]);
    let game = Game::input(shim, 6);
    let index: extern "C" fn(*mut c_void, u64) -> i32 = game.get("GetGamepadIndexForController");
    let handle: extern "C" fn(*mut c_void, i32) -> u64 = game.get("GetControllerForGamepadIndex");
    for (id, slot) in [(4, 2), (9, 0)] {
        assert_eq!(index(game.object, id), slot);
        assert_eq!(handle(game.object, slot), id);
    }
    assert_eq!(index(game.object, 77), -1);
    assert_eq!(handle(game.object, 1), 0);
    assert_eq!(handle(game.object, -1), 0);
}

#[test]
fn template_actions_read_the_pad() {
    let (fake, shim) = shim(vec![pad(1, 0, PadFamily::DualSense)]);
    fake.states.lock().unwrap().insert(
        PadId(1),
        ControllerState {
            buttons: 1 << 2,
            left_stick: [0.5, -0.25],
            triggers: [0., 0.75],
            ..Default::default()
        },
    );
    let game = Game::input(shim, 6);
    let set = game.handle("GetActionSetHandle", c"InGameControls");
    assert_ne!(set, 0);
    assert_eq!(game.handle("GetActionSetHandle", c"InGameControls"), set);
    let square = game.handle("GetDigitalActionHandle", c"button_x");
    let cross = game.handle("GetDigitalActionHandle", c"button_a");
    let unknown = game.handle("GetDigitalActionHandle", c"jump");
    assert!(square != 0 && cross != 0 && unknown != 0 && square != cross);
    assert_eq!(
        game.digital(1, square),
        DigitalData {
            state: true,
            active: true
        }
    );
    assert_eq!(
        game.digital(1, cross),
        DigitalData {
            state: false,
            active: true
        }
    );
    assert_eq!(game.digital(1, unknown), DigitalData::default());
    let stick = game.handle("GetAnalogActionHandle", c"joystick");
    let a = game.analog(1, stick);
    assert_eq!({ a.mode }, 6);
    assert_eq!(({ a.x }, { a.y }, a.active), (0.5, 0.25, true));
    let trigger = game.analog(1, game.handle("GetAnalogActionHandle", c"right_trigger"));
    assert_eq!(({ trigger.mode }, { trigger.x }), (10, 0.75));

    let origins: extern "C" fn(*mut c_void, u64, u64, u64, *mut u32) -> i32 =
        game.get("GetDigitalActionOrigins");
    let mut out = [0u32; 8];
    assert_eq!(origins(game.object, 1, set, square, out.as_mut_ptr()), 1);
    assert_eq!(out[0], 261, "PS5 Square");
    assert_eq!(origins(game.object, 1, set, unknown, out.as_mut_ptr()), 0);

    let name: extern "C" fn(*mut c_void, u64) -> *const c_char =
        game.get("GetStringForDigitalActionName");
    assert_eq!(
        unsafe { CStr::from_ptr(name(game.object, square)) },
        c"button_x"
    );

    let activate: extern "C" fn(*mut c_void, u64, u64) = game.get("ActivateActionSet");
    let current: extern "C" fn(*mut c_void, u64) -> u64 = game.get("GetCurrentActionSet");
    activate(game.object, 1, set);
    assert_eq!(current(game.object, 1), set);
}

#[test]
fn a_gone_handle_returns_zeroed_data() {
    let (fake, shim) = shim(vec![pad(1, 0, PadFamily::Xbox)]);
    fake.states.lock().unwrap().insert(
        PadId(1),
        ControllerState {
            buttons: 1,
            left_stick: [1., 0.],
            gyro: Some([1., 0., 0.]),
            acceleration: Some([0., 9.8, 0.]),
            ..Default::default()
        },
    );
    let game = Game::input(shim, 6);
    let a = game.handle("GetDigitalActionHandle", c"button_a");
    let stick = game.handle("GetAnalogActionHandle", c"joystick");
    assert!(game.digital(1, a).state);
    fake.pads.lock().unwrap().clear();
    game.run_frame();
    assert_eq!(game.digital(1, a), DigitalData::default());
    let analog = game.analog(1, stick);
    assert_eq!(
        ({ analog.mode }, { analog.x }, { analog.y }, analog.active),
        (0, 0., 0., false)
    );
    assert_eq!(game.motion(1), MotionData::default());
    assert!(game.connected().is_empty());
    let kind: extern "C" fn(*mut c_void, u64) -> i32 = game.get("GetInputTypeForHandle");
    assert_eq!(kind(game.object, 1), 0);
}

#[test]
fn vibration_reaches_the_pad() {
    let (fake, shim) = shim(vec![pad(5, 0, PadFamily::DualSense)]);
    let game = Game::input(shim, 6);
    let vibrate: extern "C" fn(*mut c_void, u64, u16, u16) = game.get("TriggerVibration");
    let extended: extern "C" fn(*mut c_void, u64, u16, u16, u16, u16) =
        game.get("TriggerVibrationExtended");
    let haptic: extern "C" fn(*mut c_void, u64, i32, u8, i8, u8, i8) =
        game.get("TriggerSimpleHapticEvent");
    vibrate(game.object, 5, 1000, 2000);
    extended(game.object, 5, 3, 4, 9, 9);
    haptic(game.object, 5, 1, 255, 0, 0, 0);
    vibrate(game.object, 42, 1, 1); // a gone handle sends nothing
    assert_eq!(
        *fake.sent.lock().unwrap(),
        vec![
            "rumble 5 1000 2000",
            "rumble 5 3 4",
            &format!("pulse 5 65535 0 {}", HAPTIC_EVENT.as_millis()),
        ]
    );
}

#[test]
fn led_reaches_the_pad() {
    let (fake, shim) = shim(vec![pad(2, 0, PadFamily::DualShock4)]);
    let game = Game::input(shim, 6);
    let led: extern "C" fn(*mut c_void, u64, u8, u8, u8, u32) = game.get("SetLEDColor");
    led(game.object, 2, 10, 20, 30, 0);
    led(game.object, 2, 1, 1, 1, 1); // restore the user's colour: left to the pad
    assert_eq!(*fake.sent.lock().unwrap(), vec!["light 2 [10, 20, 30]"]);
}

#[test]
fn motion_zero_without_sensor() {
    let (fake, shim) = shim(vec![
        pad(1, 0, PadFamily::DualSense),
        pad(2, 1, PadFamily::Xbox),
    ]);
    fake.states.lock().unwrap().insert(
        PadId(1),
        ControllerState {
            gyro: Some([0., 0., 0.]),
            acceleration: Some([0., 9.80665, 0.]),
            motion_timestamp_ns: Some(1_000_000),
            ..Default::default()
        },
    );
    let game = Game::input(shim, 6);
    assert_eq!(game.motion(2), MotionData::default());
    let m = game.motion(1);
    assert_eq!(m.rot_quat, [0., 0., 0., 1.]);
    assert_eq!(m.pos_accel[1].round(), 16384., "1 g is half of +-2 g");
}

#[test]
fn motion_integrates_across_the_timestamp_wrap() {
    let (fake, shim) = shim(vec![pad(1, 0, PadFamily::DualSense)]);
    let game = Game::input(shim, 6);
    let wrap = u64::from(u32::MAX) * 1000;
    let set = |ts: u64| {
        fake.states.lock().unwrap().insert(
            PadId(1),
            ControllerState {
                gyro: Some([0., 0., std::f32::consts::PI]),
                acceleration: Some([0.; 3]),
                motion_timestamp_ns: Some(ts),
                ..Default::default()
            },
        );
    };
    set(wrap - 250_000_000);
    game.motion(1);
    // 0.5 s later, past the wrap: half a turn per second about z gives a quarter turn.
    set(250_000_000 - 1000);
    let q = game.motion(1).rot_quat;
    let half = std::f32::consts::FRAC_1_SQRT_2;
    assert!(
        (q[2] - half).abs() < 0.01 && (q[3] - half).abs() < 0.01,
        "{q:?}"
    );
    assert_eq!(
        game.motion(1).rot_quat,
        q,
        "the same sample is not counted twice"
    );
}

#[test]
fn binding_panel_is_false() {
    let (_, shim) = shim(vec![pad(1, 0, PadFamily::Xbox)]);
    let game = Game::input(shim, 6);
    let panel: extern "C" fn(*mut c_void, u64) -> bool = game.get("ShowBindingPanel");
    assert!(!panel(game.object, 1));
}

#[test]
fn the_first_use_leaves_the_host_a_marker() {
    let dir = tempfile::tempdir().unwrap();
    let seats = dir.path().join("s.json");
    let marker = SeatFile::marker_path(&seats);
    assert_eq!(marker, dir.path().join("s.uses-steam-input"));
    let (_, shim) = shim(vec![]);
    shim.mark_use_at(marker.clone());
    let game = Game::input(shim, 6);
    assert!(!marker.exists(), "not before the game uses Steam Input");
    game.connected();
    assert!(marker.exists());
    std::fs::remove_file(&marker).unwrap();
    game.connected();
    assert!(!marker.exists(), "written once");

    // A link in its place is never followed.
    let elsewhere = dir.path().join("elsewhere");
    let linked = dir.path().join("t.uses-steam-input");
    std::os::unix::fs::symlink(&elsewhere, &linked).unwrap();
    let (_, other) = self::shim(vec![]);
    other.mark_use_at(linked.clone());
    let game = Game::input(other, 6);
    let init: extern "C" fn(*mut c_void, bool) -> bool = game.get("Init");
    assert!(init(game.object, false));
    assert!(!elsewhere.exists());
    // A failed write is not tried again on the next frame.
    std::fs::remove_file(&linked).unwrap();
    game.connected();
    assert!(!linked.exists(), "no retry within a second");
}

#[test]
fn controller_adapters_answer_from_the_same_pads() {
    let (fake, shim) = shim(vec![pad(3, 0, PadFamily::DualSense)]);
    fake.states.lock().unwrap().insert(
        PadId(3),
        ControllerState {
            buttons: 1,
            ..Default::default()
        },
    );
    for version in 3..=8 {
        let slots = crate::controller::controller_slots(version).unwrap();
        let object = shim.steam_controller(version);
        let connected: extern "C" fn(*mut c_void, *mut u64) -> i32 =
            method(object, slots, "GetConnectedControllers");
        let mut out = [0u64; 16];
        assert_eq!(connected(object, out.as_mut_ptr()), 1);
        assert_eq!(out[0], 3);
        let handle: extern "C" fn(*mut c_void, *const c_char) -> u64 =
            method(object, slots, "GetDigitalActionHandle");
        let data: extern "C" fn(*mut c_void, u64, u64) -> DigitalData =
            method(object, slots, "GetDigitalActionData");
        let a = handle(object, c"button_a".as_ptr());
        assert!(data(object, 3, a).state, "SteamController00{version}");
        // Controller origins are another enum: none reported rather than wrong ones.
        let origins: extern "C" fn(*mut c_void, u64, u64, u64, *mut u32) -> i32 =
            method(object, slots, "GetDigitalActionOrigins");
        assert_eq!(origins(object, 3, 1, a, out.as_mut_ptr().cast()), 0);
    }
}

/// C callers compiled by the system compiler (`tests/fake_real/abi_probe.c`) read our
/// struct returns, so a hidden-pointer or register mismatch with C++ shows here.
#[test]
fn struct_returns_match_the_c_abi() {
    let path = std::ffi::CString::new(env!("MYGS_STEAM_SHIM_ABI_PROBE")).unwrap();
    let probe = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    assert!(!probe.is_null());
    let find = |name: &CStr| unsafe { libc::dlsym(probe, name.as_ptr()) };
    type Probe = unsafe extern "C" fn(*mut c_void, i32, u64, u64, *mut u8);

    let (fake, shim) = shim(vec![pad(1, 0, PadFamily::DualSense)]);
    fake.states.lock().unwrap().insert(
        PadId(1),
        ControllerState {
            buttons: 1,
            left_stick: [0.5, -1.],
            gyro: Some([0.; 3]),
            acceleration: Some([0., 0., 9.80665]),
            ..Default::default()
        },
    );
    let game = Game::input(shim, 6);
    let a = game.handle("GetDigitalActionHandle", c"button_a");
    let stick = game.handle("GetAnalogActionHandle", c"joystick");
    let slot = |name: &str| game.slots.iter().position(|s| *s == name).unwrap() as i32;

    let mut digital = [0u8; 2];
    let f: Probe = unsafe { std::mem::transmute(find(c"probe_digital")) };
    unsafe {
        f(
            game.object,
            slot("GetDigitalActionData"),
            1,
            a,
            digital.as_mut_ptr(),
        )
    };
    assert_eq!(digital, [1, 1]);

    let mut analog = [0u8; 13];
    let f: Probe = unsafe { std::mem::transmute(find(c"probe_analog")) };
    unsafe {
        f(
            game.object,
            slot("GetAnalogActionData"),
            1,
            stick,
            analog.as_mut_ptr(),
        )
    };
    let word = |i: usize| <[u8; 4]>::try_from(&analog[i..i + 4]).unwrap();
    assert_eq!(i32::from_ne_bytes(word(0)), 6);
    assert_eq!(f32::from_ne_bytes(word(4)), 0.5);
    assert_eq!(f32::from_ne_bytes(word(8)), 1.);
    assert_eq!(analog[12], 1);

    let mut motion = [0u8; 40];
    let f: Probe = unsafe { std::mem::transmute(find(c"probe_motion")) };
    unsafe {
        f(
            game.object,
            slot("GetMotionData"),
            1,
            0,
            motion.as_mut_ptr(),
        )
    };
    let float = |i: usize| f32::from_ne_bytes(motion[i * 4..i * 4 + 4].try_into().unwrap());
    assert_eq!(float(3), 1., "w of the quaternion");
    assert_eq!(float(6).round(), 16384., "z acceleration");
}

#[test]
fn without_pads_there_are_no_controllers() {
    let (_, shim) = shim(vec![]);
    let game = Game::input(shim, 6);
    assert!(game.connected().is_empty());
    assert_eq!(game.motion(1), MotionData::default());
    assert!(!shim.steam_controller(8).is_null());
}
