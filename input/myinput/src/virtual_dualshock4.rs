//! A USB DualShock 4 v2 made from typed snapshots. USB layout from PSDevWiki's
//! DS4-USB page and SDL's zlib-licensed HIDAPI PS4 driver. Linux hid-sony and
//! hid-playstation were consulted for probe behaviour only.
use crate::uhid::{NativeHidReadiness, TouchpadIsolation, readiness};
use crate::virtual_dualsense::{RumbleLease, axis, calibrate_motion, encode_motion, sony_buttons};
use crate::{ControllerState, Feedback, PhysicalInput};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::BTreeMap,
    fs::File,
    time::{Duration, Instant},
};
use uhid_virt::{Bus, CreateParams, OutputEvent, ReportType, StreamError, UHIDDevice};

pub const DUALSHOCK4_ID: (u16, u16) = (0x054c, 0x09cc);
const INPUT: u8 = 1;
const OUTPUT: u8 = 5;
const FEATURE_SIZES: [(u8, u8); 4] = [(2, 37), (0x12, 16), (0x81, 7), (0xa3, 49)];

fn descriptor() -> Vec<u8> {
    let mut bytes = vec![
        0x05, 1, 0x09, 5, 0xa1, 1, 0x85, INPUT, // Generic Desktop Game Pad
        0x15, 0, 0x26, 0xff, 0, 0x75, 8, 0x95, 4, // Four byte-sized stick axes
        0x09, 0x30, 0x09, 0x31, 0x09, 0x32, 0x09, 0x35, 0x81, 2, 0x09, 0x39, 0x25, 7, 0x75, 4,
        0x95, 1, 0x81, 0x42, // Hat with null state
        0x05, 9, 0x19, 1, 0x29, 14, 0x25, 1, 0x75, 1, 0x95, 14, 0x81, 2, // Buttons
        0x75, 6, 0x95, 1, 0x81, 3, // Packet counter
        0x05, 1, 0x09, 0x33, 0x09, 0x34, 0x26, 0xff, 0, 0x75, 8, 0x95, 2, 0x81,
        2, // Analog triggers
        0x06, 0, 0xff, 0x09, 1, 0x95, 54, 0x81, 2, // Sensors, status and touch
        0x85, OUTPUT, 0x09, 2, 0x95, 31, 0x91, 2, // Motors and light bar
    ];
    for (id, size) in FEATURE_SIZES {
        bytes.extend([0x85, id, 0x09, 3, 0x95, size - 1, 0xb1, 2]);
    }
    bytes.push(0xc0);
    bytes
}

fn features(mac: [u8; 6]) -> BTreeMap<u8, Vec<u8>> {
    FEATURE_SIZES
        .into_iter()
        .map(|(id, size)| {
            let mut report = vec![0; usize::from(size)];
            report[0] = id;
            match id {
                2 => calibrate_motion(&mut report),
                0x12 | 0x81 => report[1..7].copy_from_slice(&mac),
                _ => {} // Zero is a valid synthetic hardware/firmware revision.
            }
            (id, report)
        })
        .collect()
}

/// USB input report 0x01, including one touch sample containing both contact slots.
fn encode_input(state: &ControllerState, sequence: u8, timestamp: u16) -> [u8; 64] {
    let mut report = [0; 64];
    report[0] = INPUT;
    report[1..3].copy_from_slice(&state.left_stick.map(axis));
    report[3..5].copy_from_slice(&state.right_stick.map(axis));
    report[5..8].copy_from_slice(&sony_buttons(state));
    report[6] |= ((state.buttons >> 11) as u8 & 3) << 2; // Digital L2 and R2.
    report[7] |= sequence << 2;
    report[8..10].copy_from_slice(&state.triggers.map(|v| (v * 255.).round() as u8));
    report[10..12].copy_from_slice(&timestamp.to_le_bytes());
    encode_motion(state, &mut report[13..25]);
    if let Some(battery) = state.battery {
        report[30] = if battery.charging && battery.percent >= 100 {
            0x1b // Cable attached, full.
        } else {
            (u8::from(battery.charging) << 4) | (battery.percent / 10).min(10)
        };
    }

    report[33] = 1;
    report[34] = sequence;
    report[35] = 0x80;
    report[39] = 0x81;
    for contact in &state.touchpad {
        let x = (contact.x * 1919.).round() as u16;
        let y = (contact.y * 941.).round() as u16;
        let at = 35 + usize::from(contact.id) * 4;
        report[at..at + 4].copy_from_slice(&[
            contact.id,
            x as u8,
            (x >> 8) as u8 | (y as u8) << 4,
            (y >> 4) as u8,
        ]);
    }
    report
}

fn suppress_touch(report: &mut [u8; 64]) {
    report[7] &= !2; // Touchpad click.
    report[35..43].copy_from_slice(&[0x80, 0, 0, 0, 0x81, 0, 0, 0]);
}

fn decode_output(report: &[u8]) -> Option<(u8, [u8; 2], [u8; 3])> {
    let &[OUTPUT, flags, _, _, weak, strong, r, g, b, ..] = report else {
        return None;
    };
    (report.len() == 32).then_some((flags, [strong, weak], [r, g, b]))
}

#[derive(Default)]
struct Effects {
    rumble: (u16, u16),
    lease: RumbleLease,
    light: Option<[u8; 3]>,
}

impl Effects {
    fn receive(&mut self, (flags, motors, rgb): (u8, [u8; 2], [u8; 3])) {
        if flags & 1 != 0 {
            let [strong, weak] = motors.map(|v| u16::from(v) * 257);
            self.rumble = (strong, weak);
        }
        if flags & 2 != 0 {
            self.light = Some(rgb);
        }
    }

    fn feedback(&mut self) -> Vec<Feedback> {
        self.lease
            .step(self.rumble)
            .into_iter()
            .chain(self.light.take().map(|rgb| Feedback::Light { rgb }))
            .collect()
    }
}

/// A DualShock 4 relay fed typed snapshots (its controller came back on the typed lane):
/// the relay keeps its device, so the game sees no unplug.
pub struct TypedDualShock4 {
    effects: Effects,
    sequence: u8,
    start: Instant,
}

impl Default for TypedDualShock4 {
    fn default() -> Self {
        Self {
            effects: Effects::default(),
            sequence: 0,
            start: Instant::now(),
        }
    }
}

impl TypedDualShock4 {
    /// A USB input report 0x01 the relay forwards as is.
    pub fn input(&mut self, state: &ControllerState) -> Result<[u8; 64]> {
        state.validate()?;
        self.sequence = self.sequence.wrapping_add(1);
        let timestamp = (self.start.elapsed().as_nanos() * 3 / 16_000) as u16;
        Ok(encode_input(state, self.sequence, timestamp))
    }
    /// Rumble and light from the game's output reports.
    pub fn feedback(&mut self, reports: Vec<Vec<u8>>) -> Vec<Feedback> {
        for report in reports {
            if let Some(output) = decode_output(&report) {
                self.effects.receive(output);
            }
        }
        self.effects.feedback()
    }
}

pub struct VirtualDualShock4 {
    device: UHIDDevice<File>,
    phys: String,
    touchpad: TouchpadIsolation,
    features: BTreeMap<u8, Vec<u8>>,
    effects: Effects,
    sequence: u8,
    start: Instant,
}

impl VirtualDualShock4 {
    pub fn create(session_id: String, mac: [u8; 6]) -> Result<Self> {
        ensure!(
            session_id.len() == 64 && session_id.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid virtual DualShock 4 session"
        );
        let phys = format!("mygs-ds4-{}", &session_id[..16]);
        let device = UHIDDevice::create(CreateParams {
            name: "MyGS Remote DualShock 4 USB".into(),
            phys: phys.clone(),
            uniq: format!("mygs-ds4-{}", &session_id[..24]),
            bus: Bus::USB,
            vendor: u32::from(DUALSHOCK4_ID.0),
            product: u32::from(DUALSHOCK4_ID.1),
            version: 0x100,
            country: 0,
            rd_data: descriptor(),
        })?;
        let mut pad = Self {
            device,
            phys,
            touchpad: TouchpadIsolation::default(),
            features: features(mac),
            effects: Effects::default(),
            sequence: 0,
            start: Instant::now(),
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            pad.poll()?;
            let ready = pad.readiness()?;
            if matches!(ready.driver.as_deref(), Some("playstation" | "sony"))
                && ready
                    .hidraw_nodes
                    .iter()
                    .any(|p| File::options().read(true).write(true).open(p).is_ok())
                && ready
                    .event_nodes
                    .iter()
                    .any(|p| PhysicalInput::open(p).is_ok_and(|d| d.is_gamepad()))
            {
                break;
            }
            ensure!(
                Instant::now() < deadline,
                "virtual DualShock 4 driver readiness timed out"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        pad.release()
            .context("neutral virtual DualShock 4 report")?;
        Ok(pad)
    }

    pub fn readiness(&self) -> Result<NativeHidReadiness> {
        let mut ready = readiness(&self.phys)?;
        ready.touch_isolated = self.touchpad.isolated;
        Ok(ready)
    }

    pub fn apply(&mut self, state: &ControllerState) -> Result<()> {
        state.validate()?;
        self.touchpad.update(&self.phys)?;
        self.sequence = self.sequence.wrapping_add(1);
        // The sensor clock ticks every 16/3 microseconds.
        let timestamp = (self.start.elapsed().as_nanos() * 3 / 16_000) as u16;
        let mut report = encode_input(state, self.sequence, timestamp);
        if !self.touchpad.isolated {
            suppress_touch(&mut report);
        }
        self.device.write(&report)?;
        Ok(())
    }

    pub fn release(&mut self) -> Result<()> {
        self.effects.rumble = (0, 0);
        self.apply(&ControllerState::default())
    }

    pub fn feedback(&mut self) -> Result<Vec<Feedback>> {
        self.poll()?;
        Ok(self.effects.feedback())
    }

    fn poll(&mut self) -> Result<()> {
        for _ in 0..64 {
            match self.device.read() {
                Err(StreamError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    break;
                }
                Err(StreamError::Io(error)) => return Err(error.into()),
                Err(StreamError::UnknownEventType(kind)) => bail!("unknown UHID event {kind}"),
                Ok(OutputEvent::GetReport {
                    id,
                    report_number,
                    report_type,
                }) => {
                    let feature = self
                        .features
                        .get(&report_number)
                        .filter(|_| report_type == ReportType::Feature);
                    let (error, data) = feature.map_or((95, vec![]), |report| (0, report.clone()));
                    self.device.write_get_report_reply(id, error, data)?;
                }
                Ok(OutputEvent::SetReport {
                    id,
                    report_number,
                    report_type,
                    data,
                }) => {
                    let output = decode_output(&data)
                        .filter(|_| report_number == OUTPUT && report_type == ReportType::Output);
                    self.device
                        .write_set_report_reply(id, if output.is_some() { 0 } else { 95 })?;
                    if let Some(output) = output {
                        self.effects.receive(output);
                    }
                }
                Ok(OutputEvent::Output { data }) => {
                    if let Some(output) = decode_output(&data) {
                        self.effects.receive(output);
                    }
                }
                // hid-generic can stop before the native driver takes over.
                Ok(_) => {}
            }
        }
        self.touchpad.update(&self.phys)
    }
}

impl Drop for VirtualDualShock4 {
    fn drop(&mut self) {
        let _ = self.release();
        let _ = self.device.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ControllerBattery, TouchContact};

    #[test]
    fn a_typed_relay_feed_encodes_input_and_reads_rumble_and_light() -> Result<()> {
        let mut typed = TypedDualShock4::default();
        let report = typed.input(&ControllerState {
            triggers: [0., 1.],
            ..Default::default()
        })?;
        assert_eq!((report[0], report[9]), (INPUT, 255));
        let mut output = vec![0; 32];
        output[..9].copy_from_slice(&[OUTPUT, 3, 0, 0, 0x10, 0x20, 1, 2, 3]);
        let feedback = typed.feedback(vec![output]);
        assert!(feedback.contains(&Feedback::Light { rgb: [1, 2, 3] }));
        assert!(
            feedback
                .iter()
                .any(|f| matches!(f, Feedback::Rumble { .. }))
        );
        Ok(())
    }

    #[test]
    fn usb_controller_fields_follow_the_snapshot() {
        let state = ControllerState {
            buttons: 0b111_1111_1111 | 1 << 11 | 1 << 13 | 1 << 14,
            left_stick: [-1., 1.],
            right_stick: [0., -0.5],
            dpad: [-1, 1],
            triggers: [0., 0.5],
            gyro: Some([1f32.to_radians(), 0., -2f32.to_radians()]),
            acceleration: Some([0., -crate::virtual_dualsense::STANDARD_GRAVITY, 0.]),
            battery: Some(ControllerBattery {
                percent: 85,
                charging: true,
            }),
            ..Default::default()
        };
        let report = encode_input(&state, 7, 0x4321);
        assert_eq!(
            &report[..13],
            &[1, 0, 255, 128, 64, 0xf5, 0xff, 31, 0, 128, 0x21, 0x43, 0]
        );
        let word = |at| i16::from_le_bytes([report[at], report[at + 1]]);
        assert_eq!([word(13), word(15), word(17)], [16, 0, -32]);
        assert_eq!([word(19), word(21), word(23)], [0, -8192, 0]);
        assert_eq!(report[30], 0x18);
        for (percent, charging, encoded) in [(40, false, 4), (100, true, 0x1b), (100, false, 10)] {
            let state = ControllerState {
                battery: Some(ControllerBattery { percent, charging }),
                ..Default::default()
            };
            assert_eq!(encode_input(&state, 0, 0)[30], encoded);
        }
        assert_eq!(encode_input(&ControllerState::default(), 0, 0)[5], 8);
    }

    #[test]
    fn unisolated_touchpad_suppresses_contacts_and_click() {
        let mut report = encode_input(
            &ControllerState {
                buttons: 1 | 1 << 8 | 1 << 13,
                touchpad: vec![TouchContact {
                    id: 0,
                    x: 0.5,
                    y: 0.5,
                    pressure: 1.,
                }],
                ..Default::default()
            },
            3,
            42,
        );
        assert_eq!(report[35], 0);
        assert_eq!(report[7] & 3, 3);
        suppress_touch(&mut report);
        assert_eq!(report[7], 3 << 2 | 1);
        assert_eq!((report[35], report[39]), (0x80, 0x81));
        assert_ne!(report[5] & (1 << 5), 0);
    }

    #[test]
    fn touch_contacts_keep_their_slots_until_released() {
        let state = ControllerState {
            touchpad: vec![
                TouchContact {
                    id: 1,
                    x: 1.,
                    y: 1.,
                    pressure: 1.,
                },
                TouchContact {
                    id: 0,
                    x: 0.5,
                    y: 0.5,
                    pressure: 1.,
                },
            ],
            ..Default::default()
        };
        let report = encode_input(&state, 4, 0);
        assert_eq!(
            &report[33..43],
            &[1, 4, 0, 0xc0, 0x73, 0x1d, 1, 0x7f, 0xd7, 0x3a]
        );
        let state = ControllerState {
            touchpad: vec![state.touchpad[0].clone()],
            ..state
        };
        assert_eq!(
            &encode_input(&state, 5, 0)[35..43],
            &[0x80, 0, 0, 0, 1, 0x7f, 0xd7, 0x3a]
        );
        assert_eq!(encode_input(&ControllerState::default(), 6, 0)[39], 0x81);
    }

    #[test]
    fn descriptor_sizes_and_calibration_match_the_probe_reports() {
        let reports = features([2, 1, 2, 3, 4, 5]);
        assert_eq!(reports[&0x12][..7], [0x12, 2, 1, 2, 3, 4, 5]);
        assert_eq!(reports[&0x81], [0x81, 2, 1, 2, 3, 4, 5]);
        assert_eq!(reports[&0xa3].len(), 49);
        let calibration = &reports[&2];
        let word = |at| i16::from_le_bytes([calibration[at], calibration[at + 1]]);
        for at in [7, 11, 15] {
            assert_eq!(word(at) - word(at + 2), 16 * (word(19) + word(21)));
        }
        for at in [23, 27, 31] {
            assert_eq!((word(at), word(at + 2)), (8192, -8192));
        }
        // Match report IDs and count items independently of the payload builder.
        let desc = descriptor();
        for (id, report) in reports {
            assert!(
                desc.windows(8)
                    .any(|item| item == [0x85, id, 0x09, 3, 0x95, report.len() as u8 - 1, 0xb1, 2])
            );
        }
    }

    #[test]
    fn usb_output_keeps_flagged_updates_and_stops_rumble() {
        let mut effects = Effects::default();
        let mut packet = [0; 32];
        packet[..9].copy_from_slice(&[5, 1, 0, 0, 80, 120, 10, 20, 30]);
        effects.receive(decode_output(&packet).unwrap());
        assert_eq!(
            effects.feedback(),
            [Feedback::Rumble {
                strong: 30840,
                weak: 20560,
                duration_ms: 500
            }]
        );
        assert!(effects.feedback().is_empty());

        packet[1] = 2;
        packet[4..6].fill(0);
        effects.receive(decode_output(&packet).unwrap());
        assert_eq!(effects.feedback(), [Feedback::Light { rgb: [10, 20, 30] }]);
        assert_eq!(effects.rumble, (30840, 20560));

        packet[1] = 3;
        packet[6..9].fill(0);
        effects.receive(decode_output(&packet).unwrap());
        assert_eq!(
            effects.feedback(),
            [
                Feedback::Rumble {
                    strong: 0,
                    weak: 0,
                    duration_ms: 0
                },
                Feedback::Light { rgb: [0, 0, 0] },
            ]
        );
        assert!(decode_output(&packet[..9]).is_none());
        packet[0] = 2;
        assert!(decode_output(&packet).is_none());
    }
}
