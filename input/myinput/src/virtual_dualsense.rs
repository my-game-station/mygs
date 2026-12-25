//! Host-side virtual DualSense built from canonical controller snapshots, so a client
//! without a DualSense (a phone with a generic pad or touch controls) can still give the
//! game motion. Report layout from the public DualSense USB report documentation; the
//! descriptor and calibration are independently authored, not hardware dumps.
use crate::rawhid::DualSenseHidOffer;
use crate::uhid::UhidDualSense;
use crate::{ControllerState, Feedback};
use anyhow::{Context, Result};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Raw gyro counts per degree/second with the calibration below (speed_2x / range).
pub(crate) const GYRO_COUNTS_PER_DEG_S: f32 = 16.;
/// Raw accelerometer counts per g with the calibration below.
pub(crate) const ACCEL_COUNTS_PER_G: f32 = 8192.;
pub(crate) const STANDARD_GRAVITY: f32 = 9.80665;
/// Rumble is level-triggered on a DualSense; the client needs a bounded lease.
const RUMBLE_LEASE_MS: u16 = 500;
const RUMBLE_RENEW: Duration = Duration::from_millis(250);

pub const DUALSENSE_ID: (u16, u16) = (0x054c, 0x0ce6);
pub const DUALSENSE_EDGE_ID: (u16, u16) = (0x054c, 0x0df2);

/// Emulator `index` of a session: the session id its device names come from, and its
/// locally administered address (the driver rejects duplicate addresses).
pub fn emulator_identity(session: &str, index: u8) -> (String, [u8; 6]) {
    let id = u32::from_str_radix(session.get(8..16).unwrap_or(""), 16)
        .unwrap_or(0)
        .to_be_bytes();
    let mut unique = session.to_owned();
    unique.replace_range(0..2, &format!("{index:02x}")); // a relay's names use the prefix
    (unique, [0x02, id[0], id[1], id[2], id[3], index])
}
pub fn synthetic_offer(session_id: String, mac: [u8; 6]) -> DualSenseHidOffer {
    let mut descriptor = vec![0x05, 1, 0x09, 5, 0xa1, 1, 0x06, 0, 0xff, 0x75, 8];
    for (id, count, main) in [
        (1u8, 63u8, 0x81u8),
        (2, 47, 0x91),
        (5, 40, 0xb1),
        (9, 19, 0xb1),
        (0x20, 63, 0xb1),
    ] {
        descriptor.extend([0x85, id, 0x95, count, 0x09, 1, main, 2]);
    }
    descriptor.push(0xc0);
    let mut calibration = vec![0; 41];
    calibration[0] = 5;
    calibrate_motion(&mut calibration);
    let mut pairing = vec![0; 20];
    pairing[0] = 9;
    pairing[1..7].copy_from_slice(&mac);
    let mut firmware = vec![0; 64];
    firmware[0] = 0x20;
    DualSenseHidOffer {
        session_id,
        vendor: DUALSENSE_ID.0,
        product: DUALSENSE_ID.1,
        usb_version: 0x100,
        descriptor,
        features: std::collections::BTreeMap::from([
            (5, calibration),
            (9, pairing),
            (0x20, firmware),
        ]),
    }
}

pub(crate) fn calibrate_motion(calibration: &mut [u8]) {
    // Zero biases; gyro +-8192 over speed 512+512 (16 counts per deg/s); accel +-8192 per g.
    for (at, value) in [
        (7, 8192i16),
        (9, -8192),
        (11, 8192),
        (13, -8192),
        (15, 8192),
        (17, -8192),
        (19, 512),
        (21, 512),
        (23, 8192),
        (25, -8192),
        (27, 8192),
        (29, -8192),
        (31, 8192),
        (33, -8192),
    ] {
        calibration[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
}

/// A DualSense's motion calibration (feature report 0x05): what a reader applies to the
/// sensor fields of input report 0x01. Readers fetch it once, when the device appears (the
/// kernel driver at probe, SDL when it opens the pad), so a device that changes its source
/// controller cannot change the report: the input is converted instead (`convert`).
/// Field layout and formulas follow the public report documentation and the behaviour of
/// the kernel's hid-playstation driver (reference only, no code taken).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionCalibration {
    /// Per gyro axis: rest bias, range (plus - minus) and speed (plus + minus).
    gyro: [(f64, f64); 3],
    gyro_speed: f64,
    /// Per accelerometer axis: zero bias and range (plus - minus, 2 g).
    accel: [(f64, f64); 3],
}
impl MotionCalibration {
    /// None for a report that is too short or has an empty or inverted range.
    pub fn parse(report: &[u8]) -> Option<Self> {
        Self::parse_sony(crate::raw_family::Layout::DualSense, report)
    }

    pub fn parse_sony(layout: crate::raw_family::Layout, report: &[u8]) -> Option<Self> {
        if report.len() < 35 || report[0] != layout.calibration_id() {
            return None;
        }
        let word = |at: usize| f64::from(i16::from_le_bytes([report[at], report[at + 1]]));
        let gyro = [0, 1, 2].map(|i| (word(1 + 2 * i), word(7 + 4 * i) - word(9 + 4 * i)));
        let accel = [0, 1, 2].map(|i| {
            let (plus, minus) = (word(23 + 4 * i), word(25 + 4 * i));
            ((plus + minus) / 2., plus - minus)
        });
        let gyro_speed = word(19) + word(21);
        let valid = gyro_speed > 0. && gyro.iter().chain(&accel).all(|(_, range)| *range > 0.);
        valid.then_some(Self {
            gyro,
            gyro_speed,
            accel,
        })
    }
    /// Calibrated gyro and acceleration, in the same units as a typed controller.
    pub fn motion(&self, sensors: &[u8; 12]) -> ([f32; 3], [f32; 3]) {
        let word = |i: usize| f64::from(i16::from_le_bytes([sensors[i], sensors[i + 1]]));
        let gyro = std::array::from_fn(|i| {
            let (bias, range) = self.gyro[i];
            (((word(i * 2) - bias) * self.gyro_speed / range).to_radians() as f32).clamp(-40., 40.)
        });
        let accel = std::array::from_fn(|i| {
            let (bias, range) = self.accel[i];
            (((word(6 + i * 2) - bias) * 2. / range) as f32 * STANDARD_GRAVITY).clamp(-160., 160.)
        });
        (gyro, accel)
    }

    pub fn neutral_gyro(&self) -> [u8; 6] {
        std::array::from_fn(|i| counts(self.gyro[i / 2].0 as f32)[i % 2])
    }

    /// Rewrites the sensor fields of a USB input report 0x01 from a pad calibrated as
    /// `self`, so a reader holding `device`'s calibration gets the motion the pad measured.
    /// The pad's rest bias is removed; a reader that ignores the bias (the kernel driver)
    /// therefore sees none either.
    pub fn convert(&self, device: &Self, report: &mut [u8]) {
        if self == device || report.len() < 28 {
            return;
        }
        let mut field = |at: usize, value: &dyn Fn(f64) -> f64| {
            let raw = f64::from(i16::from_le_bytes([report[at], report[at + 1]]));
            report[at..at + 2].copy_from_slice(&counts(value(raw) as f32));
        };
        for i in 0..3 {
            let ((bias, range), (to_bias, to_range)) = (self.gyro[i], device.gyro[i]);
            let scale = (self.gyro_speed / range) / (device.gyro_speed / to_range);
            field(16 + 2 * i, &|raw| (raw - bias) * scale + to_bias);
            let ((bias, range), (to_bias, to_range)) = (self.accel[i], device.accel[i]);
            field(22 + 2 * i, &|raw| {
                (raw - bias) * (to_range / range) + to_bias
            });
        }
    }
}

pub(crate) fn axis(v: f32) -> u8 {
    ((v.clamp(-1., 1.) + 1.) * 127.5).round() as u8
}
pub(crate) fn counts(v: f32) -> [u8; 2] {
    (v.round().clamp(-32768., 32767.) as i16).to_le_bytes()
}

pub(crate) fn sony_buttons(state: &ControllerState) -> [u8; 3] {
    let b = |bit: u32| state.buttons >> bit & 1 != 0;
    let hat = match (state.dpad[0], state.dpad[1]) {
        (0, -1) => 0,
        (1, -1) => 1,
        (1, 0) => 2,
        (1, 1) => 3,
        (0, 1) => 4,
        (-1, 1) => 5,
        (-1, 0) => 6,
        (-1, -1) => 7,
        _ => 8,
    };
    // Canonical bits: 0 South, 1 East, 2 West, 3 North, 4 L1, 5 R1, 6 Select,
    // 7 Start, 8 Guide, 9 L3, 10 R3, 13 touchpad click.
    let face = hat | (b(2) as u8) << 4 | (b(0) as u8) << 5 | (b(1) as u8) << 6 | (b(3) as u8) << 7;
    let middle = b(4) as u8
        | (b(5) as u8) << 1
        | ((state.triggers[0] > 0.) as u8) << 2
        | ((state.triggers[1] > 0.) as u8) << 3
        | (b(6) as u8) << 4
        | (b(7) as u8) << 5
        | (b(9) as u8) << 6
        | (b(10) as u8) << 7;
    [face, middle, b(8) as u8 | (b(13) as u8) << 1]
}

pub(crate) fn encode_motion(state: &ControllerState, r: &mut [u8]) {
    r.fill(0);
    if let Some(g) = state.gyro {
        for (i, v) in g.iter().enumerate() {
            r[2 * i..2 * i + 2].copy_from_slice(&counts(v.to_degrees() * GYRO_COUNTS_PER_DEG_S));
        }
    }
    // Without a sensor the pad rests flat: 1 g along the report's +Y.
    let a = state.acceleration.unwrap_or([0., STANDARD_GRAVITY, 0.]);
    for (i, v) in a.iter().enumerate() {
        r[6 + 2 * i..8 + 2 * i].copy_from_slice(&counts(v / STANDARD_GRAVITY * ACCEL_COUNTS_PER_G));
    }
}

/// USB input report 0x01 for one canonical snapshot.
pub fn encode_input(state: &ControllerState, sequence: u8, timestamp: u32) -> [u8; 64] {
    let mut r = crate::rawhid::neutral_input_report();
    r[1] = axis(state.left_stick[0]);
    r[2] = axis(state.left_stick[1]); // canonical +Y is down, like evdev and the report
    r[3] = axis(state.right_stick[0]);
    r[4] = axis(state.right_stick[1]);
    r[5] = (state.triggers[0].clamp(0., 1.) * 255.).round() as u8;
    r[6] = (state.triggers[1].clamp(0., 1.) * 255.).round() as u8;
    r[7] = sequence;
    r[8..11].copy_from_slice(&sony_buttons(state));
    r[10] |= (((state.buttons >> 14) & 1) as u8) << 2; // mute
    encode_motion(state, &mut r[16..28]);
    r[28..32].copy_from_slice(&timestamp.to_le_bytes());
    // Status byte as hid-playstation reads it: level in tenths (low nibble), then
    // 0 discharging, 1 charging, 2 full (high nibble).
    if let Some(battery) = state.battery {
        let level = (battery.percent / 10).min(10);
        let charge = match (battery.charging, battery.percent >= 100) {
            (true, true) => 2,
            (true, false) => 1,
            (false, _) => 0,
        };
        r[53] = charge << 4 | level;
    }
    r
}

/// Rumble motors from a USB output report 0x02, when it carries a rumble update.
pub fn decode_rumble(report: &[u8]) -> Option<(u16, u16)> {
    (report.len() >= 5 && report[0] == 2 && report[1] & 3 != 0)
        .then(|| (u16::from(report[4]) * 257, u16::from(report[3]) * 257))
}

/// Every update one USB output report 0x02 carries; the inverse of
/// `DualSenseUsbReport::with_feedback`. Games send partial updates: a field without its
/// flag is stale. Rumble carries no lease here (`duration_ms` 0); the caller sets it.
pub(crate) fn decode_output(report: &[u8]) -> Vec<Feedback> {
    let mut out = vec![];
    if let Some((strong, weak)) = decode_rumble(report) {
        out.push(Feedback::Rumble {
            strong,
            weak,
            duration_ms: 0,
        });
    }
    if report.len() < 48 || report[0] != 2 {
        return out;
    }
    let side = |flag: u8, at: usize| match report[1] & flag {
        0 => vec![],
        _ => report[at..at + 11].to_vec(),
    };
    let (left, right) = (side(0x08, 22), side(0x04, 11));
    if !(left.is_empty() && right.is_empty()) {
        out.push(Feedback::AdaptiveTriggers { left, right });
    }
    if report[2] & 0x04 != 0 {
        out.push(Feedback::Light {
            rgb: [report[45], report[46], report[47]],
        });
    }
    if report[2] & 0x10 != 0 {
        out.push(Feedback::PlayerLeds {
            mask: report[44] & 0x1f,
        });
    }
    out
}

/// HD-haptics actuator level, set by the host's capture of the pad's 4-channel audio sink.
/// A game drives a wired DualSense's haptics as audio, not motor rumble; the client gets
/// the actuator envelope as rumble (the same conversion the emulator uses for other pads).
#[derive(Default)]
pub struct HapticLevel(Mutex<Option<(u16, u16, Instant)>>);
impl HapticLevel {
    /// One block of S16LE, 4 channels (speaker FL/FR, actuators RL/RR).
    pub fn set_from_pcm(&self, pcm: &[u8]) {
        let mut peak = [0f32; 2];
        for frame in pcm.as_chunks::<8>().0 {
            for (ch, at) in [(0, 4), (1, 6)] {
                let v = f32::from(i16::from_le_bytes([frame[at], frame[at + 1]])).abs() / 32768.;
                peak[ch] = peak[ch].max(v);
            }
        }
        let motor = |v: f32| ((v * 2.).clamp(0., 1.) * 65535.) as u16;
        *self.0.lock().unwrap() = Some((motor(peak[0]), motor(peak[1]), Instant::now()));
    }
    fn current(&self) -> (u16, u16) {
        match *self.0.lock().unwrap() {
            Some((strong, weak, at)) if at.elapsed() < Duration::from_millis(100) => (strong, weak),
            _ => (0, 0),
        }
    }
}

/// The typed side of a USB DualSense device: snapshots become input reports, the game's
/// output reports become typed feedback with a bounded rumble lease. The caller owns the
/// device (an emulator's own, or a raw relay's while its controller plays on the typed lane).
pub struct TypedDualSense {
    sequence: u8,
    start: Instant,
    rumble: (u16, u16),
    lease: RumbleLease,
    haptics: Arc<HapticLevel>,
}
impl TypedDualSense {
    pub fn new(haptics: Arc<HapticLevel>) -> Self {
        Self {
            sequence: 0,
            start: Instant::now(),
            rumble: (0, 0),
            lease: RumbleLease::default(),
            haptics,
        }
    }
    pub fn input(&mut self, state: &ControllerState) -> Result<[u8; 64]> {
        self.input_for(state, false)
    }
    pub fn input_for(&mut self, state: &ControllerState, edge: bool) -> Result<[u8; 64]> {
        state.validate()?;
        self.sequence = self.sequence.wrapping_add(1);
        // Sensor timestamp unit is 1/3 microsecond; it wraps like the hardware's.
        let timestamp = (self.start.elapsed().as_nanos() * 3 / 1000) as u32;
        let mut report = encode_input(state, self.sequence, timestamp);
        if edge {
            // SDL paddle1 is the back paddle, paddle2 is the function button.
            // Canonical: right back, left back, right Fn, left Fn.
            for (canonical, hid) in [(16, 7), (17, 6), (18, 5), (19, 4)] {
                report[10] |= (((state.buttons >> canonical) & 1) as u8) << hid;
            }
        }
        Ok(report)
    }
    /// Rumble (with its lease) first, then the typed updates the game's reports carried.
    pub fn feedback(&mut self, reports: Vec<Vec<u8>>) -> Vec<Feedback> {
        let mut typed = vec![];
        for report in reports {
            for feedback in decode_output(&report) {
                match feedback {
                    Feedback::Rumble { strong, weak, .. } => self.rumble = (strong, weak),
                    other => typed.push(other),
                }
            }
        }
        let mut out = self.rumble_feedback();
        out.extend(typed);
        out
    }
    fn rumble_feedback(&mut self) -> Vec<Feedback> {
        // Motor rumble and haptics envelope combined; 8-bit steps keep the update rate sane.
        let (hs, hw) = self.haptics.current();
        let step = |v: u16| (v >> 8) * 257;
        let (strong, weak) = (step(self.rumble.0.max(hs)), step(self.rumble.1.max(hw)));
        self.lease.step((strong, weak)).into_iter().collect()
    }
}

#[derive(Default)]
pub(crate) struct RumbleLease {
    sent: (u16, u16),
    rumble_sent: Option<Instant>,
}

impl RumbleLease {
    pub(crate) fn step(&mut self, (strong, weak): (u16, u16)) -> Option<Feedback> {
        let changed = (strong, weak) != self.sent;
        let renew = (strong, weak) != (0, 0)
            && self
                .rumble_sent
                .is_none_or(|sent| sent.elapsed() >= RUMBLE_RENEW);
        if !changed && !renew {
            return None;
        }
        self.sent = (strong, weak);
        self.rumble_sent = Some(Instant::now());
        let duration_ms = if (strong, weak) == (0, 0) {
            0
        } else {
            RUMBLE_LEASE_MS
        };
        Some(Feedback::Rumble {
            strong,
            weak,
            duration_ms,
        })
    }
}

/// The kernel device of a virtual DualSense, bound and neutral. Its owner feeds it typed
/// (`TypedDualSense`) or raw reports (the host's kept DualSense).
pub fn create_device(session_id: String, mac: [u8; 6]) -> Result<UhidDualSense> {
    create_device_for(session_id, mac, false)
}

// Only cache a negative result from a fully bound PlayStation driver.
static EDGE_KEYS_UNSUPPORTED: OnceLock<()> = OnceLock::new();

/// Create an Edge only if the native driver exposes its four extra keys.
pub fn create_device_for(session_id: String, mac: [u8; 6], edge: bool) -> Result<UhidDualSense> {
    if edge {
        anyhow::ensure!(
            EDGE_KEYS_UNSUPPORTED.get().is_none(),
            "virtual DualSense Edge keys are unsupported by the PlayStation driver"
        );
    }
    let mut relay = UhidDualSense::create_typed(synthetic_offer(session_id, mac), edge)?;
    // The kernel driver reads calibration during probe: serve it until bound.
    // Allow more time for the first Edge probe, including a cold driver bind.
    let deadline = Instant::now() + Duration::from_secs(if edge { 6 } else { 3 });
    loop {
        relay.poll_probe()?;
        let ready = relay.readiness()?;
        // udev grants the session's access to the new nodes slightly after binding;
        // the game opens hidraw (SDL's DualSense driver) and the gamepad node.
        let raw = ready.hidraw_nodes.iter().any(|p| {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(p)
                .is_ok()
        });
        let pad = ready.event_nodes.iter().find_map(|p| {
            let device = evdev::Device::open(p).ok()?;
            let keys = device.supported_keys()?;
            use evdev::KeyCode as K;
            keys.contains(K::BTN_SOUTH).then(|| {
                [
                    K::BTN_TRIGGER_HAPPY1,
                    K::BTN_TRIGGER_HAPPY2,
                    K::BTN_TRIGGER_HAPPY3,
                    K::BTN_TRIGGER_HAPPY4,
                ]
                .into_iter()
                .all(|key| keys.contains(key))
            })
        });
        if ready.driver.as_deref() == Some("playstation")
            && raw
            && let Some(extra_keys) = pad
        {
            if edge && !extra_keys {
                EDGE_KEYS_UNSUPPORTED.get_or_init(|| ());
                anyhow::bail!(
                    "virtual DualSense Edge keys are unsupported by the PlayStation driver"
                );
            }
            break;
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "virtual DualSense driver readiness timed out (driver {:?}, hidraw {raw}, gamepad {}, Edge keys {})",
            ready.driver,
            pad.is_some(),
            pad == Some(true),
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    relay
        .neutralize()
        .context("neutral virtual DualSense report")?;
    Ok(relay)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn report_maps_buttons_sticks_and_motion() {
        let state = ControllerState {
            buttons: 1 | 1 << 3 | 1 << 8,
            left_stick: [1., 1.],
            triggers: [0., 1.],
            dpad: [1, -1],
            gyro: Some([1., 0., -1.]),
            acceleration: Some([0., -STANDARD_GRAVITY, 0.]),
            ..Default::default()
        };
        let r = encode_input(&state, 7, 42);
        assert_eq!((r[0], r[1], r[2], r[6], r[7]), (1, 255, 255, 255, 7));
        assert_eq!(r[8], 1 | 1 << 5 | 1 << 7); // NE hat, cross, triangle
        assert_eq!(r[9], 1 << 3); // R2 pressed
        assert_eq!(r[10], 1); // PS
        let word = |at: usize| i16::from_le_bytes([r[at], r[at + 1]]);
        assert_eq!(word(16), (1f32.to_degrees() * 16.).round() as i16);
        assert_eq!(word(20), -(1f32.to_degrees() * 16.).round() as i16);
        assert_eq!(word(24), -8192);
        assert_eq!(u32::from_le_bytes([r[28], r[29], r[30], r[31]]), 42);
        assert!(crate::rawhid::validate_raw_input(&r).is_ok());
    }
    #[test]
    fn edge_back_paddles_and_function_buttons_keep_their_side() -> Result<()> {
        let mut pad = TypedDualSense::new(Arc::default());
        for (bit, edge_mask) in [(16, 0x80), (17, 0x40), (18, 0x20), (19, 0x10)] {
            let state = ControllerState {
                buttons: (1 << bit) | (1 << 8),
                ..Default::default()
            };
            assert_eq!(pad.input_for(&state, true)?[10], edge_mask | 1);
            assert_eq!(pad.input(&state)?[10], 1);
        }
        Ok(())
    }

    #[test]
    fn report_carries_the_pad_battery_in_the_status_byte() {
        let with = |percent, charging| {
            encode_input(
                &ControllerState {
                    battery: Some(crate::ControllerBattery { percent, charging }),
                    ..Default::default()
                },
                0,
                0,
            )[53]
        };
        assert_eq!(with(85, false), 0x08);
        assert_eq!(with(42, true), 0x14);
        assert_eq!(with(100, true), 0x2a);
        assert_eq!(with(100, false), 0x0a);
        // No battery from the client: the byte stays as before.
        assert_eq!(encode_input(&ControllerState::default(), 0, 0)[53], 0);
    }
    #[test]
    #[ignore = "creates an owned virtual DualSense; needs hid_playstation and /dev/uhid access"]
    fn kernel_binds_virtual_pad_with_readable_hidraw_reports() -> Result<()> {
        use std::io::Read;
        let mut pad = create_device("9e".repeat(32), [2, 0x9e, 0, 0, 0, 1])?;
        let hidraw = pad
            .readiness()?
            .hidraw_nodes
            .first()
            .cloned()
            .context("hidraw node")?;
        // SDL's HIDAPI DualSense driver reads motion from these raw reports.
        let mut raw = std::fs::File::open(&hidraw)?;
        let report = TypedDualSense::new(Arc::default()).input(&ControllerState {
            gyro: Some([1., 0., 0.]),
            ..Default::default()
        })?;
        pad.send_input(&report)?;
        let mut report = [0u8; 64];
        raw.read_exact(&mut report)?;
        assert_eq!(
            i16::from_le_bytes([report[16], report[17]]),
            (1f32.to_degrees() * 16.).round() as i16
        );
        Ok(())
    }
    #[test]
    fn haptics_channels_become_motor_levels() {
        let level = HapticLevel::default();
        let mut pcm = vec![0u8; 8 * 4];
        pcm[0..2].copy_from_slice(&i16::MAX.to_le_bytes()); // speaker is ignored
        pcm[12..14].copy_from_slice(&8192i16.to_le_bytes()); // RL quarter scale
        pcm[30..32].copy_from_slice(&(-32768i16).to_le_bytes()); // RR full scale
        level.set_from_pcm(&pcm);
        assert_eq!(level.current(), (32767, 65535));
    }
    fn effect(mode: u8) -> Vec<u8> {
        // Distinct bytes, so an order or offset error inside a block shows.
        let mut e: Vec<u8> = (0..11).collect();
        e[0] = mode;
        e
    }
    fn encode(feedback: &Feedback) -> [u8; 48] {
        crate::DualSenseUsbReport::default()
            .with_feedback(feedback)
            .unwrap()
            .bytes()
    }
    #[test]
    fn output_reports_decode_to_what_with_feedback_encodes() {
        for feedback in [
            Feedback::Rumble {
                strong: 0xab * 257,
                weak: 0x12 * 257,
                duration_ms: 0,
            },
            Feedback::AdaptiveTriggers {
                left: effect(0x21),
                right: effect(0x26),
            },
            Feedback::AdaptiveTriggers {
                left: effect(1),
                right: vec![],
            },
            Feedback::AdaptiveTriggers {
                left: vec![],
                right: effect(2),
            },
            Feedback::Light { rgb: [10, 20, 30] },
            Feedback::PlayerLeds { mask: 0x15 },
        ] {
            assert_eq!(decode_output(&encode(&feedback)), [feedback]);
        }
        // One report carrying every kind decodes to all of them.
        let all = [
            Feedback::Rumble {
                strong: 0x40 * 257,
                weak: 0x80 * 257,
                duration_ms: 0,
            },
            Feedback::AdaptiveTriggers {
                left: effect(0x25),
                right: effect(5),
            },
            Feedback::Light { rgb: [7, 8, 9] },
            Feedback::PlayerLeds { mask: 0x0a },
        ];
        let mut report = crate::DualSenseUsbReport::default();
        for feedback in &all {
            report = report.with_feedback(feedback).unwrap();
        }
        assert_eq!(decode_output(&report.bytes()), all);
    }
    #[test]
    fn only_flagged_fields_are_reported() {
        // Bytes without their flag are stale fields of a partial update, not new state.
        let mut report = [0u8; 48];
        report[0] = 2;
        report[3..5].fill(0xff);
        report[11..33].fill(1);
        report[44] = 0x1f;
        report[45..48].fill(0xff);
        assert_eq!(decode_output(&report), []);
        report[2] = 0x10;
        assert_eq!(
            decode_output(&report),
            [Feedback::PlayerLeds { mask: 0x1f }]
        );
        report[44] = 0xff; // only the low five bits are LEDs
        assert_eq!(
            decode_output(&report),
            [Feedback::PlayerLeds { mask: 0x1f }]
        );
        report[2] = 0;
        report[1] = 0x08;
        assert_eq!(
            decode_output(&report),
            [Feedback::AdaptiveTriggers {
                left: vec![1; 11],
                right: vec![],
            }]
        );
        report[0] = 5;
        assert_eq!(decode_output(&report), []);
        assert_eq!(decode_output(&[2, 0x0f]), []);
    }
    #[test]
    fn raw_motion_is_converted_from_the_pads_calibration_to_the_devices() {
        let synthetic = synthetic_offer("ab".repeat(32), [2, 0, 0, 0, 0, 1]);
        let device = MotionCalibration::parse(&synthetic.features[&5]).unwrap();
        // A pad with its own biases and ranges: gyro 1080 deg/s over 17600 counts, rest
        // bias 10; accelerometer 2 g over 16400 counts around 100.
        let mut own = synthetic.features[&5].clone();
        for (at, value) in [(1, 10i16), (7, 8810), (9, -8790), (19, 540), (21, 540)] {
            own[at..at + 2].copy_from_slice(&value.to_le_bytes());
        }
        for (at, value) in [(23, 8300i16), (25, -8100)] {
            own[at..at + 2].copy_from_slice(&value.to_le_bytes());
        }
        let pad = MotionCalibration::parse(&own).unwrap();
        let mut report = crate::rawhid::neutral_input_report();
        let word = |r: &[u8], at: usize| i16::from_le_bytes([r[at], r[at + 1]]);
        report[16..18].copy_from_slice(&1770i16.to_le_bytes()); // 108 deg/s above its rest bias
        report[18..20].copy_from_slice(&160i16.to_le_bytes()); // an axis calibrated like the device
        report[22..24].copy_from_slice(&8300i16.to_le_bytes()); // +1 g
        report[24..26].copy_from_slice(&8192i16.to_le_bytes());
        let buttons = report[8];
        pad.convert(&device, &mut report);
        assert_eq!(word(&report, 16), 108 * 16);
        // Same range, but the pad's speed is 1080 against the device's 1024.
        assert_eq!(word(&report, 18), (160. * 1080. / 1024f64).round() as i16);
        assert_eq!(word(&report, 22), 8192);
        assert_eq!(word(&report, 24), 8192);
        assert_eq!(report[8], buttons);
        // At rest the pad reads its biases: the device's reader sees zero.
        report[16..18].copy_from_slice(&10i16.to_le_bytes());
        report[22..24].copy_from_slice(&100i16.to_le_bytes());
        pad.convert(&device, &mut report);
        assert_eq!((word(&report, 16), word(&report, 22)), (0, 0));
        // The device's own calibration changes nothing; a broken one is no calibration.
        let before = report;
        device.convert(&device, &mut report);
        assert_eq!(report, before);
        own[19..23].fill(0);
        assert!(MotionCalibration::parse(&own).is_none());
        assert!(MotionCalibration::parse(&own[..20]).is_none());
    }
    #[test]
    fn offer_passes_validation_and_rumble_decodes() {
        let offer = synthetic_offer("ab".repeat(32), [2, 0, 0, 0, 0, 1]);
        offer.validate().unwrap();
        let mut out = vec![0; 48];
        out[0] = 2;
        out[1] = 3;
        out[3] = 0x10;
        out[4] = 0xff;
        assert_eq!(decode_rumble(&out), Some((65535, 0x1010)));
        out[1] = 0;
        assert_eq!(decode_rumble(&out), None);
    }
}
