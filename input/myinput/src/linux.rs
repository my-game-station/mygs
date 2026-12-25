use crate::virtual_dualsense::RumbleLease;
use crate::*;
use evdev::{
    AbsInfo, AbsoluteAxisCode as Abs, AttributeSet, BusType, Device, FFEffectData, FFEffectKind,
    InputEvent, InputId, KeyCode, PropType, UinputAbsSetup, uinput::VirtualDevice,
};
use std::{fs::OpenOptions, path::Path};

const PAD_KEYS: [u16; 20] = [
    304, 305, 307, 308, 310, 311, 314, 315, 316, 317, 318, 312, 313, 306, 309, 319, 704, 705, 706,
    707,
];
/// The Xbox 360 emulator: a wired Xbox 360 pad as the kernel's xpad driver
/// presents it, which is also what a store client's input layer presents. Libraries that number
/// buttons by position (OIS, jinput) find its eleven buttons where an Xbox 360 layout expects
/// them; the Xbox Series pad's Share key and unused button codes shift those numbers. "MyGS
/// Remote" keeps the launcher off it (bridge navigation.rs `host_made`); "360" is how
/// such games recognise the layout.
pub const XBOX_360_NAME: &str = "MyGS Remote X-Box 360 pad";
/// Microsoft's wired Xbox 360 pad.
pub const XBOX_360_ID: (u16, u16) = (0x045e, 0x028e);
const XBOX_360_VERSION: u16 = 0x0114;
/// xpad's buttons for that pad: A, B, X, Y, LB, RB, Back, Start, Guide, LS, RS. The planner's
/// other codes (digital triggers, touchpad, misc, paddles) are not declared, so the kernel
/// drops them; the triggers and d-pad arrive as axes, as on the real pad.
pub const XBOX_360_KEYS: [u16; 11] = [304, 305, 307, 308, 310, 311, 314, 315, 316, 317, 318];
const MOUSE_KEYS: [u16; 5] = [272, 273, 274, 275, 276];
fn ev(t: u16, c: u16, v: i32) -> InputEvent {
    InputEvent::new(t, c, v)
}
fn abs_axis(c: Abs, min: i32, max: i32) -> UinputAbsSetup {
    UinputAbsSetup::new(c, AbsInfo::new(0, min, max, 0, 0, 0))
}
#[derive(Clone, Default)]
pub struct EventPlanner {
    previous: InputState,
}
pub struct EventFrame {
    pub controller: Vec<InputEvent>,
    pub keyboard: Vec<InputEvent>,
    pub mouse: Vec<InputEvent>,
}
impl EventPlanner {
    pub fn plan(&mut self, state: &InputState) -> Result<EventFrame> {
        state.validate()?;
        let mut f = EventFrame {
            controller: vec![],
            keyboard: vec![],
            mouse: vec![],
        };
        for (i, &key) in PAD_KEYS.iter().enumerate() {
            let old = (self.previous.controller.buttons >> i) & 1;
            let new = (state.controller.buttons >> i) & 1;
            if old != new {
                f.controller.push(ev(1, key, new as i32));
            }
        }
        let c = &state.controller;
        for (code, value) in [
            (0, c.left_stick[0]),
            (1, c.left_stick[1]),
            (3, c.right_stick[0]),
            (4, c.right_stick[1]),
        ] {
            f.controller
                .push(ev(3, code, (value * 32767.).round() as i32));
        }
        for (i, &value) in c.triggers.iter().enumerate() {
            f.controller.push(ev(
                3,
                if i == 0 { 2 } else { 5 },
                (value * 255.).round() as i32,
            ));
        }
        for (i, &value) in c.dpad.iter().enumerate() {
            f.controller.push(ev(3, 16 + i as u16, value as i32));
        }
        for &key in &self.previous.keyboard_keys {
            if !state.keyboard_keys.contains(&key) {
                f.keyboard.push(ev(1, key, 0));
            }
        }
        for &key in &state.keyboard_keys {
            if !self.previous.keyboard_keys.contains(&key) {
                f.keyboard.push(ev(1, key, 1));
            }
        }
        for (i, &key) in MOUSE_KEYS.iter().enumerate() {
            let old = (self.previous.mouse_buttons >> i) & 1;
            let new = (state.mouse_buttons >> i) & 1;
            if old != new {
                f.mouse.push(ev(1, key, new as i32));
            }
        }
        // REL_HWHEEL_HI_RES (12) and REL_WHEEL_HI_RES (11) replace the notch codes when the
        // step carries 1/120 units, so a scroll is never applied twice.
        let scroll = match state.scroll_hi_res {
            Some([x, y]) => [(12, x), (11, y)],
            None => [(6, state.mouse_scroll[0]), (8, state.mouse_scroll[1])],
        };
        for (code, value) in [(0, state.mouse_delta[0]), (1, state.mouse_delta[1])]
            .into_iter()
            .chain(scroll)
        {
            if value != 0 {
                f.mouse.push(ev(2, code, value));
            }
        }
        self.previous = state.clone();
        Ok(f)
    }
}
/// The force feedback effect the game plays, renewed for the client until it ends.
// shortcut: the last effect played wins and its play count is ignored; keep every playing
// effect here if a game is found to overlap or repeat them.
#[derive(Default)]
struct PlayingRumble {
    /// Its id, its strong and weak level, and its end (none until stopped).
    effect: Option<(u16, (u16, u16), Option<Instant>)>,
    lease: RumbleLease,
}
impl PlayingRumble {
    fn play(&mut self, id: u16, data: &FFEffectData, now: Instant) {
        if let FFEffectKind::Rumble {
            strong_magnitude,
            weak_magnitude,
        } = data.kind
        {
            let length = data.replay.length;
            let end = (length != 0).then(|| now + Duration::from_millis(length.into()));
            self.effect = Some((id, (strong_magnitude, weak_magnitude), end));
        }
    }
    /// As the kernel does, an effect changed while it plays starts again with its new values.
    fn update(&mut self, id: u16, data: &FFEffectData, now: Instant) {
        if self.plays(id) {
            self.play(id, data, now);
        }
    }
    fn stop(&mut self, id: u16) {
        if self.plays(id) {
            self.effect = None;
        }
    }
    fn plays(&self, id: u16) -> bool {
        self.effect.is_some_and(|(playing, ..)| playing == id)
    }
    fn step(&mut self, now: Instant) -> Option<Feedback> {
        self.effect = self
            .effect
            .filter(|(.., end)| end.is_none_or(|end| now < end));
        self.lease
            .step(self.effect.map_or((0, 0), |(_, level, _)| level))
    }
}
/// All devices are owned by this handle and destroyed on drop. Never changes permissions.
pub struct LinuxInjector {
    pad: VirtualDevice,
    planner: EventPlanner,
    effects: std::collections::HashMap<u16, FFEffectData>,
    rumble: PlayingRumble,
    kind: crate::arrival::EmulatorKind,
}
impl LinuxInjector {
    /// The Plain emulator: every button the planner knows.
    pub fn new() -> Result<Self> {
        let pad_keys: AttributeSet<KeyCode> = PAD_KEYS.into_iter().map(KeyCode::new).collect();
        let b = VirtualDevice::builder()?
            // "MyGS Remote" keeps the launcher off this pad (bridge navigation.rs `host_made`).
            .name("MyGS Remote Gamepad")
            .with_keys(&pad_keys)?;
        Self::build(b, crate::arrival::EmulatorKind::Plain)
    }
    /// The Xbox 360 emulator: xpad's identity, buttons and stick range.
    pub fn xbox_360() -> Result<Self> {
        let pad_keys: AttributeSet<KeyCode> = XBOX_360_KEYS.into_iter().map(KeyCode::new).collect();
        let b = VirtualDevice::builder()?
            .name(XBOX_360_NAME)
            .input_id(InputId::new(
                BusType::BUS_USB,
                XBOX_360_ID.0,
                XBOX_360_ID.1,
                XBOX_360_VERSION,
            ))
            .with_keys(&pad_keys)?;
        Self::build(b, crate::arrival::EmulatorKind::Xbox360)
    }
    pub fn kind(&self) -> crate::arrival::EmulatorKind {
        self.kind
    }
    fn build(
        mut b: evdev::uinput::VirtualDeviceBuilder<'_>,
        kind: crate::arrival::EmulatorKind,
    ) -> Result<Self> {
        for c in [Abs::ABS_X, Abs::ABS_Y, Abs::ABS_RX, Abs::ABS_RY] {
            let stick = if kind == crate::arrival::EmulatorKind::Xbox360 {
                // xpad's range, fuzz and flat.
                UinputAbsSetup::new(c, AbsInfo::new(0, -32768, 32767, 16, 128, 0))
            } else {
                abs_axis(c, -32767, 32767)
            };
            b = b.with_absolute_axis(&stick)?;
        }
        for c in [Abs::ABS_Z, Abs::ABS_RZ] {
            b = b.with_absolute_axis(&abs_axis(c, 0, 255))?;
        }
        for c in [Abs::ABS_HAT0X, Abs::ABS_HAT0Y] {
            b = b.with_absolute_axis(&abs_axis(c, -1, 1))?;
        }
        let ff: AttributeSet<evdev::FFEffectCode> =
            [evdev::FFEffectCode::FF_RUMBLE].into_iter().collect();
        let pad = b.with_ff(&ff)?.with_ff_effects_max(16).build()?;
        use nix::fcntl::{FcntlArg, OFlag, fcntl};
        use std::os::fd::AsRawFd;
        let flags = fcntl(pad.as_raw_fd(), FcntlArg::F_GETFL)?;
        fcntl(
            pad.as_raw_fd(),
            FcntlArg::F_SETFL(OFlag::from_bits_truncate(flags) | OFlag::O_NONBLOCK),
        )?;
        Ok(Self {
            pad,
            planner: EventPlanner::default(),
            effects: Default::default(),
            rumble: Default::default(),
            kind,
        })
    }
    pub fn apply_gamepad(&mut self, state: &InputState) -> Result<()> {
        state.validate()?;
        self.apply(&InputState {
            controller: state.controller.clone(),
            ..Default::default()
        })
    }
    pub fn apply(&mut self, state: &InputState) -> Result<()> {
        // Only a gamepad is globally registered. Desktop-capable input must use
        // the session-owned compositor EIS connection, never uinput fallback.
        ensure!(
            state.controllers.is_empty()
                && state.keyboard_keys.is_empty()
                && state.mouse_buttons == 0
                && state.mouse_delta == [0, 0]
                && state.mouse_scroll == [0, 0]
                && state.scroll_hi_res.is_none_or(|s| s == [0, 0])
                && state.pointer.is_none()
                && state.touches.is_empty(),
            "desktop input requires an isolated compositor connection"
        );
        let f = self.planner.plan(state)?;
        self.pad.emit(&f.controller)?;
        Ok(())
    }
    /// Event nodes belonging to this exact owned gamepad, never a global name lookup.
    /// Node creation/udev ACLs may lag behind construction; callers can retry boundedly.
    pub fn event_nodes(&mut self) -> Result<Vec<std::path::PathBuf>> {
        let path = self.pad.get_syspath()?;
        let mut nodes = vec![];
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name
                .strip_prefix("event")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            {
                nodes.push(std::path::Path::new("/dev/input").join(name.as_ref()));
            }
        }
        nodes.sort();
        Ok(nodes)
    }
    pub fn release(&mut self) -> Result<()> {
        self.apply(&InputState::default())
    }
    /// The kernel input device this emulator created (`/sys/devices/virtual/input/inputN`).
    pub fn sysfs_path(&mut self) -> Option<std::path::PathBuf> {
        self.pad.get_syspath().ok()
    }
    /// Service Linux force-feedback upload/erase handshakes and return effects to send to client.
    /// Call frequently, even when no input packets arrive: games may block awaiting uploads.
    pub fn poll_feedback(&mut self) -> Result<Vec<Feedback>> {
        use evdev::{EventSummary, UInputCode};
        let events: Vec<_> = match self.pad.fetch_events() {
            Ok(events) => events.take(256).collect(),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => vec![],
            Err(e) => return Err(e.into()),
        };
        let now = Instant::now();
        for event in events {
            match event.destructure() {
                EventSummary::UInput(event, UInputCode::UI_FF_UPLOAD, _) => {
                    let mut upload = self.pad.process_ff_upload(event)?;
                    let requested = upload.effect_id();
                    let id = if requested < 0 {
                        (0..16u16).find(|id| !self.effects.contains_key(id))
                    } else {
                        Some(requested as u16).filter(|id| *id < 16)
                    };
                    if let (Some(id), FFEffectKind::Rumble { .. }) = (id, upload.effect().kind) {
                        upload.set_effect_id(id as i16);
                        self.effects.insert(id, upload.effect());
                        self.rumble.update(id, &upload.effect(), now);
                    } else {
                        upload.set_retval(-22);
                    }
                }
                EventSummary::UInput(event, UInputCode::UI_FF_ERASE, _) => {
                    let erase = self.pad.process_ff_erase(event)?;
                    let id = erase.effect_id() as u16;
                    self.effects.remove(&id);
                    self.rumble.stop(id);
                }
                EventSummary::ForceFeedback(_, code, value) => {
                    if value <= 0 {
                        self.rumble.stop(code.0);
                    } else if let Some(data) = self.effects.get(&code.0) {
                        self.rumble.play(code.0, data, now);
                    }
                }
                _ => {}
            }
        }
        Ok(self.rumble.step(now).into_iter().collect())
    }
}
impl Drop for LinuxInjector {
    fn drop(&mut self) {
        let _ = self.release();
    }
}
/// Opens uinput read/write without creating a device or injecting any events.
pub fn probe_uinput() -> Result<()> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/uinput")?;
    Ok(())
}

/// Explicitly selected physical evdev device. Nonblocking; never grabs the device.
pub struct PhysicalInput {
    device: Device,
    sony_native_face_layout: bool,
}
impl PhysicalInput {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let device = Device::open(path)?;
        device.set_nonblocking(true)?;
        let id = device.input_id();
        let sony_native_face_layout = id.vendor() == 0x054c
            && id.product() == 0x0ce6
            && matches!(
                id.bus_type(),
                evdev::BusType::BUS_USB | evdev::BusType::BUS_BLUETOOTH
            )
            && native_playstation_driver(path);
        Ok(Self {
            device,
            sony_native_face_layout,
        })
    }
    pub fn name(&self) -> Option<&str> {
        self.device.name()
    }
    pub fn is_gamepad(&self) -> bool {
        self.device
            .supported_keys()
            .is_some_and(|keys| keys.contains(KeyCode::BTN_SOUTH))
    }
    pub fn absolute_range(&self, code: u16) -> Option<(i32, i32)> {
        self.device
            .get_absinfo()
            .ok()?
            .find_map(|(axis, info)| (axis.0 == code).then_some((info.minimum(), info.maximum())))
    }
    pub fn is_touchscreen(&self) -> bool {
        self.device.properties().contains(PropType::DIRECT)
    }
    /// Bound each read. A caller may translate raw events to normalized snapshots.
    pub fn poll(&mut self, max_events: usize) -> Result<Vec<InputEvent>> {
        ensure!(
            (1..=4096).contains(&max_events),
            "invalid event batch limit"
        );
        match self.device.fetch_events() {
            Ok(events) => Ok(events.take(max_events).collect()),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(vec![]),
            Err(e) => Err(e.into()),
        }
    }
}

/// Normalize using actual device calibration, retaining asymmetric signed ranges.
pub fn normalize_axis(value: i32, min: i32, max: i32, unsigned: bool) -> f32 {
    if max <= min {
        return 0.;
    }
    let v = ((value as f64 - min as f64) / (max as f64 - min as f64)).clamp(0., 1.) as f32;
    if unsigned { v } else { v * 2. - 1. }
}
impl PhysicalInput {
    /// Current kernel state. This does not replay relative movement; use poll() for that.
    pub fn snapshot(&self) -> Result<InputState> {
        let mut state = InputState::default();
        let keys = self.device.get_key_state()?;
        let mut source_buttons = PAD_KEYS;
        // hid_playstation uses physical cardinal labels for Square/Triangle;
        // canonical streaming bits2/3 are logical X/Y. The generic host keeps its
        // independently verified SDL mapping; normalize only this known source.
        if self.sony_native_face_layout {
            source_buttons.swap(2, 3);
        }
        for (i, &key) in source_buttons.iter().enumerate() {
            if keys.contains(KeyCode::new(key)) {
                state.controller.buttons |= 1 << i;
            }
        }
        state.keyboard_keys = keys
            .iter()
            .filter_map(|key| (key.0 >= 1 && key.0 <= 255).then_some(key.0))
            .take(128)
            .collect();
        for (i, &key) in MOUSE_KEYS.iter().enumerate() {
            if keys.contains(KeyCode::new(key)) {
                state.mouse_buttons |= 1 << i;
            }
        }
        if self.is_gamepad() && self.device.supported_absolute_axes().is_some() {
            for (axis, info) in self.device.get_absinfo()? {
                let signed = normalize_axis(info.value(), info.minimum(), info.maximum(), false);
                let unsigned = normalize_axis(info.value(), info.minimum(), info.maximum(), true);
                match axis {
                    Abs::ABS_X => state.controller.left_stick[0] = signed,
                    Abs::ABS_Y => state.controller.left_stick[1] = signed,
                    Abs::ABS_RX => state.controller.right_stick[0] = signed,
                    Abs::ABS_RY => state.controller.right_stick[1] = signed,
                    Abs::ABS_Z => state.controller.triggers[0] = unsigned,
                    Abs::ABS_RZ => state.controller.triggers[1] = unsigned,
                    Abs::ABS_HAT0X => state.controller.dpad[0] = info.value().clamp(-1, 1) as i8,
                    Abs::ABS_HAT0Y => state.controller.dpad[1] = info.value().clamp(-1, 1) as i8,
                    _ => {}
                }
            }
        }
        Ok(state)
    }
}
/// A physical device output handle; effects automatically expire in the kernel and
/// are stopped/destroyed when the owning session drops this handle.
pub struct PhysicalRumble {
    device: Device,
    effect: Option<evdev::FFEffect>,
}
impl PhysicalRumble {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let device = Device::open(path)?;
        ensure!(
            device
                .supported_ff()
                .is_some_and(|set| set.contains(evdev::FFEffectCode::FF_RUMBLE)),
            "device has no rumble output"
        );
        Ok(Self {
            device,
            effect: None,
        })
    }
    pub fn apply(&mut self, feedback: &Feedback) -> Result<()> {
        feedback.validate()?;
        let Feedback::Rumble {
            strong,
            weak,
            duration_ms,
        } = feedback
        else {
            bail!("physical evdev output supports only rumble");
        };
        if *duration_ms == 0 || (*strong == 0 && *weak == 0) {
            return self.stop();
        }
        let data = FFEffectData {
            direction: 0,
            trigger: evdev::FFTrigger {
                button: 0,
                interval: 0,
            },
            replay: evdev::FFReplay {
                length: *duration_ms,
                delay: 0,
            },
            kind: FFEffectKind::Rumble {
                strong_magnitude: *strong,
                weak_magnitude: *weak,
            },
        };
        if let Some(effect) = self.effect.as_mut() {
            effect.stop()?;
            effect.update(data)?;
            effect.play(1)?;
        } else {
            let mut effect = self.device.upload_ff_effect(data)?;
            effect.play(1)?;
            self.effect = Some(effect);
        }
        Ok(())
    }
    pub fn stop(&mut self) -> Result<()> {
        if let Some(effect) = self.effect.as_mut() {
            effect.stop()?;
        }
        Ok(())
    }
}
impl Drop for PhysicalRumble {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn native_playstation_driver(path: &Path) -> bool {
    let Ok(node) = std::fs::canonicalize(path) else {
        return false;
    };
    let Some(event) = node.file_name() else {
        return false;
    };
    let Ok(input) = std::fs::canonicalize(Path::new("/sys/class/input").join(event).join("device"))
    else {
        return false;
    };
    input
        .ancestors()
        .find_map(|ancestor| std::fs::read_link(ancestor.join("driver")).ok())
        .is_some_and(|driver| driver.file_name() == Some(std::ffi::OsStr::new("playstation")))
}

/// US layout rows: unshifted and shifted characters from the row's first evdev key.
const TEXT_ROWS: [(&str, &str, u16); 4] = [
    ("1234567890-=", "!@#$%^&*()_+", 2),
    ("qwertyuiop[]", "QWERTYUIOP{}", 16),
    ("asdfghjkl;'`", "ASDFGHJKL:\"~", 30),
    ("zxcvbnm,./", "ZXCVBNM<>?", 44),
];
pub const KEY_LEFTSHIFT: u16 = 42;
/// The evdev key that types `c` on a US layout, and whether Shift is held. None outside the table.
pub fn text_key(c: char) -> Option<(u16, bool)> {
    match c {
        ' ' => return Some((57, false)),
        '\n' => return Some((28, false)),
        '\t' => return Some((15, false)),
        '\u{8}' => return Some((14, false)),
        '\\' => return Some((43, false)),
        '|' => return Some((43, true)),
        _ => {}
    }
    TEXT_ROWS.iter().find_map(|(plain, shifted, first)| {
        let at = |row: &str| row.chars().position(|r| r == c).map(|i| first + i as u16);
        at(plain)
            .map(|k| (k, false))
            .or_else(|| at(shifted).map(|k| (k, true)))
    })
}
/// Keys per second typed at most; a burst up to [`TYPE_BURST`] goes at once.
const TYPE_RATE: f64 = 100.0;
const TYPE_BURST: f64 = 8.0;
/// Keys waiting at most; more are dropped and counted.
pub const MAX_PENDING_KEYS: usize = 1024;
/// Text waiting to be typed as key sequences, released at a bounded rate.
#[derive(Default)]
pub struct TextTyper {
    pending: std::collections::VecDeque<(u16, bool)>,
    budget: f64,
    last: Option<std::time::Instant>,
    /// Characters outside the US layout table, skipped.
    pub skipped: u64,
    /// Characters past [`MAX_PENDING_KEYS`], dropped.
    pub dropped: u64,
}
impl TextTyper {
    pub fn push(&mut self, text: &str) {
        for c in text.chars() {
            match text_key(c) {
                Some(key) if self.pending.len() < MAX_PENDING_KEYS => self.pending.push_back(key),
                Some(_) => self.dropped += 1,
                None => self.skipped += 1,
            }
        }
    }
    /// The keys to type now.
    pub fn due(&mut self, now: std::time::Instant) -> Vec<(u16, bool)> {
        self.budget = match self.last {
            Some(last) => (self.budget
                + now.saturating_duration_since(last).as_secs_f64() * TYPE_RATE)
                .min(TYPE_BURST),
            None => TYPE_BURST,
        };
        self.last = Some(now);
        let n = (self.budget as usize).min(self.pending.len());
        self.budget -= n as f64;
        self.pending.drain(..n).collect()
    }
    pub fn clear(&mut self) {
        self.pending.clear();
    }
}

#[cfg(test)]
mod playing_rumble_tests {
    use super::*;
    fn effect(length: u16, strong: u16) -> FFEffectData {
        FFEffectData {
            direction: 0,
            trigger: evdev::FFTrigger {
                button: 0,
                interval: 0,
            },
            replay: evdev::FFReplay { length, delay: 0 },
            kind: FFEffectKind::Rumble {
                strong_magnitude: strong,
                weak_magnitude: 7,
            },
        }
    }
    fn held(strong: u16) -> Option<Feedback> {
        Some(Feedback::Rumble {
            strong,
            weak: 7,
            duration_ms: 500,
        })
    }
    const STOPPED: Option<Feedback> = Some(Feedback::Rumble {
        strong: 0,
        weak: 0,
        duration_ms: 0,
    });
    #[test]
    fn an_effect_without_a_length_is_renewed_until_it_is_stopped() {
        let mut rumble = PlayingRumble::default();
        let now = Instant::now();
        rumble.play(3, &effect(0, 900), now);
        assert_eq!(rumble.step(now), held(900));
        assert_eq!(rumble.step(now), None, "not before a renewal is due");
        std::thread::sleep(Duration::from_millis(260));
        let hour = now + Duration::from_secs(3600);
        assert_eq!(rumble.step(hour), held(900));
        rumble.stop(4);
        assert_eq!(rumble.step(hour), None, "another effect's stop");
        rumble.stop(3);
        assert_eq!(rumble.step(hour), STOPPED);
        assert_eq!(rumble.step(hour), None, "the stop goes out once");
    }
    #[test]
    fn a_long_effect_is_renewed_until_its_own_end() {
        let mut rumble = PlayingRumble::default();
        let now = Instant::now();
        rumble.play(0, &effect(u16::MAX, 900), now);
        assert_eq!(rumble.step(now), held(900));
        std::thread::sleep(Duration::from_millis(260));
        assert_eq!(rumble.step(now + Duration::from_secs(65)), held(900));
        assert_eq!(rumble.step(now + Duration::from_millis(65_535)), STOPPED);
    }
    #[test]
    fn an_effect_changed_while_it_plays_starts_again() {
        let mut rumble = PlayingRumble::default();
        let now = Instant::now();
        rumble.update(0, &effect(100, 900), now);
        assert_eq!(rumble.step(now), None, "uploaded, not played");
        rumble.play(0, &effect(100, 900), now);
        assert_eq!(rumble.step(now), held(900));
        let later = now + Duration::from_millis(80);
        rumble.update(0, &effect(100, 300), later);
        assert_eq!(rumble.step(now + Duration::from_millis(150)), held(300));
        assert_eq!(rumble.step(now + Duration::from_millis(180)), STOPPED);
    }
}
#[cfg(test)]
mod xbox_360_identity_tests {
    use super::*;
    #[test]
    fn the_xbox_360_pad_has_xpads_identity_and_button_order() {
        // The launcher never navigates with it; Slay the Spire picks its Xbox 360 layout
        // from "360" in the name.
        assert!(XBOX_360_NAME.starts_with("MyGS Remote"));
        assert!(XBOX_360_NAME.contains("360"));
        assert_eq!(XBOX_360_ID, (0x045e, 0x028e));
        // A library that numbers buttons by position finds A, B, X, Y, LB, RB, Back, Start,
        // Guide, LS and RS at 0 to 10, where the planner's bits 0 to 10 put them.
        assert_eq!(XBOX_360_KEYS, PAD_KEYS[..11]);
        let mut sorted = XBOX_360_KEYS;
        sorted.sort();
        assert_eq!(sorted, XBOX_360_KEYS, "declared in kernel code order");
        // Nothing below the gamepad range (the Series pad's Share key is KEY_RECORD, 167).
        assert!(XBOX_360_KEYS.iter().all(|&k| k >= 0x130));
    }
}
