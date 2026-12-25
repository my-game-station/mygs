//! Typed snapshots as a USB Switch Pro. Report layout follows SDL's zlib-licensed
//! SDL_hidapi_switch.c. Linux hid-nintendo was consulted for probe behaviour only.
use crate::uhid::{NativeHidReadiness, readiness};
use crate::virtual_dualsense::RumbleLease;
use crate::{ControllerState, Feedback, PhysicalInput};
use anyhow::{Result, bail, ensure};
use std::{
    fs::File,
    time::{Duration, Instant},
};
use uhid_virt::{Bus, CreateParams, OutputEvent, ReportType, StreamError, UHIDDevice};

pub const SWITCH_PRO_ID: (u16, u16) = (0x057e, 0x2009);
pub const SWITCH_PRO_NAME: &str = "MyGS Remote Nintendo Switch Pro Controller";
const USB_COMMAND: u8 = 0x80;
const USB_REPLY: u8 = 0x81;
const SUBCOMMAND: u8 = 0x01;
const SUBCOMMAND_REPLY: u8 = 0x21;
const RUMBLE: u8 = 0x10;
const FULL_INPUT: u8 = 0x30;
const REPORT_SIZE: usize = 64;
const PRO_TYPE: u8 = 3;

const STICK_CENTRE: u16 = 2048;
const STICK_TRAVEL: u16 = 1600;
const ACCEL_CAL: i16 = 16384;
const GYRO_CAL: i16 = 13371;
const GRAVITY: f32 = 9.80665;
// The driver paces LED and rumble output against incoming controller reports.
const REPORT_INTERVAL: Duration = Duration::from_millis(10);

type Report = [u8; REPORT_SIZE];

fn descriptor() -> Vec<u8> {
    let mut bytes = vec![
        0x05, 1, 0x09, 5, 0xa1, 1, // Generic Desktop Game Pad
        0x06, 0, 0xff, 0x15, 0, 0x26, 0xff, 0, 0x75, 8, 0x95, 63,
    ];
    // The Nintendo driver interprets these vendor reports and creates the input nodes.
    for id in [SUBCOMMAND_REPLY, FULL_INPUT, USB_REPLY] {
        bytes.extend([0x85, id, 0x09, id, 0x81, 2]);
    }
    for id in [SUBCOMMAND, RUMBLE, USB_COMMAND] {
        bytes.extend([0x85, id, 0x09, id, 0x91, 2]);
    }
    bytes.push(0xc0);
    bytes
}

fn pack_stick([x, y]: [u16; 2]) -> [u8; 3] {
    [x as u8, (x >> 8) as u8 | (y as u8) << 4, (y >> 4) as u8]
}

fn stick([x, y]: [f32; 2]) -> [u8; 3] {
    pack_stick(
        [x, -y].map(|v| (f32::from(STICK_CENTRE) + v * f32::from(STICK_TRAVEL)).round() as u16),
    )
}

fn header(report: &mut Report, state: &ControllerState, timer: u8, rumble_enabled: bool) {
    report[1] = timer;
    let level = state.battery.map_or(8, |b| {
        2 * ((u16::from(b.percent) + 12) / 25) as u8 + u8::from(b.charging)
    });
    report[2] = level << 4 | 1; // Wired connection.
    // Canonical position to Nintendo bit, with Capture on canonical Misc1.
    let positions = [
        (0, 2),
        (1, 3),
        (2, 0),
        (3, 1), // South B, East A, West Y, North X
        (4, 22),
        (5, 6),
        (6, 8),
        (7, 9), // Shoulders, Minus, Plus
        (8, 12),
        (9, 11),
        (10, 10),
        (14, 13), // Home, stick clicks, Capture
    ];
    let mut buttons = positions.iter().fold(0u32, |bits, &(source, target)| {
        bits | (u32::from(state.buttons & (1 << source) != 0) << target)
    });
    for (index, target) in [23, 7].into_iter().enumerate() {
        let pressed = state.buttons & (1 << (11 + index)) != 0 || state.triggers[index] > 0.125;
        buttons |= u32::from(pressed) << target;
    }
    report[3..6].copy_from_slice(&buttons.to_le_bytes()[..3]);
    report[5] |= u8::from(state.dpad[1] > 0)
        | u8::from(state.dpad[1] < 0) << 1
        | u8::from(state.dpad[0] > 0) << 2
        | u8::from(state.dpad[0] < 0) << 3;
    report[6..9].copy_from_slice(&stick(state.left_stick));
    report[9..12].copy_from_slice(&stick(state.right_stick));
    report[12] = if rumble_enabled { 0x80 } else { 0 };
}

fn encode_input(state: &ControllerState, timer: u8, imu: bool, rumble: bool) -> Report {
    let mut report = [0; REPORT_SIZE];
    report[0] = FULL_INPUT;
    header(&mut report, state, timer, rumble);
    if imu {
        // Invert SDL's rotation to the shared PlayStation-style sensor frame.
        let sensor =
            |[x, y, z]: [f32; 3], scale: f32| [-z, -x, y].map(|v| (v * scale).round() as i16);
        let accel = sensor(
            state.acceleration.unwrap_or([0., GRAVITY, 0.]),
            f32::from(ACCEL_CAL) / (4. * GRAVITY),
        );
        let gyro = sensor(
            state.gyro.unwrap_or_default(),
            f32::from(GYRO_CAL) / 936f32.to_radians(),
        );
        // One MyGS snapshot supplies the latest sample for all three positions.
        for sample in report[13..49].as_chunks_mut::<12>().0 {
            for (bytes, value) in sample
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(accel.into_iter().chain(gyro))
            {
                bytes.copy_from_slice(&value.to_le_bytes());
            }
        }
    }
    report
}

fn factory_flash() -> [u8; 0x5c] {
    let mut flash = [0xff; 0x5c];
    for (at, value) in [(0x20, 0i16), (0x26, ACCEL_CAL), (0x2c, 0), (0x32, GYRO_CAL)] {
        for slot in flash[at..at + 6].as_chunks_mut::<2>().0 {
            slot.copy_from_slice(&value.to_le_bytes());
        }
    }
    let centre = pack_stick([STICK_CENTRE; 2]);
    let travel = pack_stick([STICK_TRAVEL; 2]);
    for (slot, value) in flash[0x3d..0x4f]
        .as_chunks_mut::<3>()
        .0
        .iter_mut()
        .zip([travel, centre, travel, centre, travel, travel])
    {
        slot.copy_from_slice(&value);
    }
    // Body, buttons, left grip, right grip; 0x601b says colours are in SPI.
    flash[0x1b] = 1;
    flash[0x50..0x5c].copy_from_slice(&[
        0x32, 0x32, 0x32, 0x18, 0x18, 0x18, 0x24, 0x24, 0x24, 0x24, 0x24, 0x24,
    ]);
    flash
}

static FACTORY_FLASH: std::sync::LazyLock<[u8; 0x5c]> = std::sync::LazyLock::new(factory_flash);

fn read_spi(request: &[u8], data: &mut [u8]) -> bool {
    let Some((&[a, b, c, d, len], _)) = request.split_first_chunk::<5>() else {
        return false;
    };
    // The subcommand reply has room for 35 data bytes, including the echoed request.
    if len > 30 {
        return false;
    }
    let address = u32::from_le_bytes([a, b, c, d]);
    data[..5].copy_from_slice(&[a, b, c, d, len]);
    for (offset, byte) in data[5..5 + usize::from(len)].iter_mut().enumerate() {
        let at = address
            .checked_add(offset as u32)
            .and_then(|at| at.checked_sub(0x6000));
        // Empty flash includes the user calibration magic locations at 0x8010..0x8027.
        *byte = at
            .and_then(|at| FACTORY_FLASH.get(at as usize))
            .copied()
            .unwrap_or(0xff);
    }
    true
}

/// Convert the stronger of the two frequency bands to the typed motor envelope.
/// Switch amplitude codes use three logarithmic ranges. Typed feedback carries amplitude.
fn motor([_, high, low_freq, low]: [u8; 4]) -> u16 {
    if [high, low_freq, low] == [0, 0, 0] {
        return 0; // Uninitialised motor fields in early kernel subcommands.
    }
    let low = low.saturating_sub(0x40).saturating_mul(2) | (low_freq >> 7);
    let step = f32::from((high >> 1).max(low));
    let amplitude = match step {
        0. => 0.,
        1. => 0.008,
        s if s < 16. => 0.112 * 2f32.powf((s - 15.) / 4.),
        s if s < 32. => 0.230 * 2f32.powf((s - 32.) / 16.),
        s => 2f32.powf((s - 100.) / 32.),
    };
    (amplitude * f32::from(u16::MAX)).round() as u16
}

#[derive(Default)]
struct Protocol {
    usb_mac: [u8; 6],
    full_input: bool,
    imu_enabled: bool,
    rumble_enabled: bool,
    motors: (u16, u16),
    player_lights: u8,
    lights_changed: bool,
}

impl Protocol {
    fn reply(&mut self, output: &[u8], state: &ControllerState, timer: u8) -> Option<Report> {
        match output {
            [USB_COMMAND, command @ (1..=3), ..] => {
                let mut reply = [0; REPORT_SIZE];
                reply[..2].copy_from_slice(&[USB_REPLY, *command]);
                if *command == 1 {
                    reply[3] = PRO_TYPE;
                    for (byte, mac) in reply[4..10].iter_mut().zip(self.usb_mac.iter().rev()) {
                        *byte = *mac;
                    }
                }
                Some(reply)
            }
            // Force USB (0x04) and enable timeout (0x05) have no response.
            [SUBCOMMAND | RUMBLE, _, motors @ ..] if motors.len() >= 8 => {
                if self.rumble_enabled {
                    let left = motor(motors[..4].try_into().unwrap());
                    let right = motor(motors[4..8].try_into().unwrap());
                    self.motors = (left, right);
                }
                if output[0] != SUBCOMMAND {
                    return None;
                }
                let [command, args @ ..] = &motors[8..] else {
                    return None;
                };
                let mut reply = [0; REPORT_SIZE];
                reply[0] = SUBCOMMAND_REPLY;
                header(&mut reply, state, timer, self.rumble_enabled);
                reply[14] = *command;
                reply[13] = self.subcommand(*command, args, &mut reply[15..]);
                Some(reply)
            }
            _ => None,
        }
    }

    fn subcommand(&mut self, command: u8, args: &[u8], data: &mut [u8]) -> u8 {
        match (command, args) {
            (0x02, _) => {
                data[..4].copy_from_slice(&[4, 0, PRO_TYPE, 2]);
                data[4..10].copy_from_slice(&self.usb_mac);
                data[10] = 1; // Fixed byte in the device info reply.
                data[11] = 1; // Colour data is in SPI.
                return 0x82;
            }
            (0x03, [FULL_INPUT, ..]) => self.full_input = true,
            (0x10, _) if read_spi(args, data) => return 0x90,
            (0x30, [lights, ..]) => {
                self.player_lights = *lights;
                self.lights_changed = true;
            }
            (0x31, _) => {
                data[0] = self.player_lights;
                return 0xb0;
            }
            (0x38, [_, ..]) | (0x41, [_, _, _, _, ..]) => {} // Home LED and default IMU range.
            (0x40, [enabled @ (0 | 1), ..]) => self.imu_enabled = *enabled == 1,
            (0x48, [enabled @ (0 | 1), ..]) => {
                self.rumble_enabled = *enabled == 1;
                if !self.rumble_enabled {
                    self.motors = (0, 0);
                }
            }
            _ => return 0, // NACK an unsupported or short command.
        }
        0x80
    }

    fn feedback(&mut self, lease: &mut RumbleLease) -> Vec<Feedback> {
        let leds = std::mem::take(&mut self.lights_changed).then_some(Feedback::PlayerLeds {
            // The typed mask sets a bit for both lit and flashing LEDs.
            mask: (self.player_lights | self.player_lights >> 4) & 0xf,
        });
        lease.step(self.motors).into_iter().chain(leds).collect()
    }
}

pub struct VirtualSwitchPro {
    device: UHIDDevice<File>,
    phys: String,
    protocol: Protocol,
    state: ControllerState,
    lease: RumbleLease,
    start: Instant,
    last_report: Option<Instant>,
}

impl VirtualSwitchPro {
    pub fn create(session_id: String, mac: [u8; 6]) -> Result<Self> {
        ensure!(
            session_id.len() == 64 && session_id.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid virtual Switch Pro session"
        );
        let phys = format!("mygs-sw-{}", &session_id[..16]);
        let device = UHIDDevice::create(CreateParams {
            name: SWITCH_PRO_NAME.into(),
            phys: phys.clone(),
            uniq: format!("mygs-sw-{}", &session_id[..24]),
            bus: Bus::USB,
            vendor: u32::from(SWITCH_PRO_ID.0),
            product: u32::from(SWITCH_PRO_ID.1),
            version: 0x100,
            country: 0,
            rd_data: descriptor(),
        })?;
        let mut pad = Self {
            device,
            phys,
            protocol: Protocol {
                usb_mac: mac,
                ..Protocol::default()
            },
            state: ControllerState::default(),
            lease: RumbleLease::default(),
            start: Instant::now(),
            last_report: None,
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            pad.poll()?;
            let ready = pad.readiness()?;
            if ready.driver.as_deref() == Some("nintendo")
                && ready.event_nodes.len() >= 2
                && ready
                    .event_nodes
                    .iter()
                    .any(|p| PhysicalInput::open(p).is_ok_and(|d| d.is_gamepad()))
            {
                break;
            }
            ensure!(
                Instant::now() < deadline,
                "virtual Switch Pro did not bind to hid-nintendo with gamepad and IMU nodes"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        pad.release()?;
        Ok(pad)
    }

    pub fn readiness(&self) -> Result<NativeHidReadiness> {
        readiness(&self.phys)
    }

    pub fn apply(&mut self, state: &ControllerState) -> Result<()> {
        state.validate()?;
        let changed = (self.state.buttons, self.state.dpad) != (state.buttons, state.dpad);
        self.state.clone_from(state);
        self.send_input(changed)
    }

    pub fn release(&mut self) -> Result<()> {
        self.protocol.motors = (0, 0);
        self.state = ControllerState::default();
        self.send_input(true)
    }

    pub fn feedback(&mut self) -> Result<Vec<Feedback>> {
        // Keep input flowing when there are no new snapshots, including on a vacant seat.
        self.send_input(false)?;
        self.poll()?;
        Ok(self.protocol.feedback(&mut self.lease))
    }

    fn timer(&self) -> u8 {
        self.start.elapsed().as_millis() as u8
    }

    fn send_input(&mut self, immediate: bool) -> Result<()> {
        let now = Instant::now();
        if self.protocol.full_input
            && (immediate
                || self
                    .last_report
                    .is_none_or(|last| now - last >= REPORT_INTERVAL))
        {
            self.device.write(&encode_input(
                &self.state,
                self.timer(),
                self.protocol.imu_enabled,
                self.protocol.rumble_enabled,
            ))?;
            self.last_report = Some(now);
        }
        Ok(())
    }

    fn poll(&mut self) -> Result<()> {
        for _ in 0..64 {
            let output = match self.device.read() {
                Err(StreamError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    break;
                }
                Err(StreamError::Io(error)) => return Err(error.into()),
                Err(StreamError::UnknownEventType(kind)) => bail!("unknown UHID event {kind}"),
                Ok(OutputEvent::GetReport { id, .. }) => {
                    self.device.write_get_report_reply(id, 95, vec![])?;
                    continue;
                }
                Ok(OutputEvent::SetReport {
                    id,
                    report_number,
                    report_type,
                    data,
                }) => {
                    let valid = report_type == ReportType::Output
                        && matches!(report_number, USB_COMMAND | SUBCOMMAND | RUMBLE)
                        && data.first() == Some(&report_number);
                    self.device
                        .write_set_report_reply(id, if valid { 0 } else { 95 })?;
                    if !valid {
                        continue;
                    }
                    data
                }
                Ok(OutputEvent::Output { data }) => data,
                Ok(_) => continue,
            };
            if let Some(reply) = self.protocol.reply(&output, &self.state, self.timer()) {
                self.device.write(&reply)?;
            }
        }
        Ok(())
    }
}

impl Drop for VirtualSwitchPro {
    fn drop(&mut self) {
        let _ = self.release();
        let _ = self.device.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ControllerBattery;

    fn command(pad: &mut Protocol, id: u8, data: &[u8]) -> Report {
        let mut command = vec![0; 11];
        command[0] = 1;
        command[10] = id;
        command.extend(data);
        let reply = pad
            .reply(&command, &ControllerState::default(), 42)
            .unwrap();
        assert_eq!((reply[0], reply[1], reply[14]), (0x21, 42, id));
        reply
    }

    #[test]
    fn switch_pro_usb_probe_and_device_info() {
        let mac = [2, 1, 2, 3, 4, 5];
        let mut pad = Protocol {
            usb_mac: mac,
            ..Protocol::default()
        };
        let state = ControllerState::default();
        let reply = pad.reply(&[0x80, 1], &state, 0).unwrap();
        assert_eq!(&reply[..10], &[0x81, 1, 0, 3, 5, 4, 3, 2, 1, 2]);
        for id in [2, 3, 2] {
            let reply = pad.reply(&[0x80, id], &state, 0).unwrap();
            assert_eq!(&reply[..2], &[0x81, id]);
            assert!(reply[2..].iter().all(|b| *b == 0));
        }
        for id in [4, 5, 0xff] {
            assert!(pad.reply(&[0x80, id], &state, 0).is_none());
        }
        let info = command(&mut pad, 2, &[]);
        assert_eq!(info[13], 0x82);
        assert_eq!(&info[15..27], &[4, 0, 3, 2, 2, 1, 2, 3, 4, 5, 1, 1]);
    }

    #[test]
    fn switch_pro_spi_reads_echo_the_range_and_return_calibrated_values() {
        let mut pad = Protocol::default();
        let mut read = |address: u32, len| {
            let mut args = address.to_le_bytes().to_vec();
            args.push(len);
            let reply = command(&mut pad, 0x10, &args);
            assert_eq!(reply[13], 0x90);
            assert_eq!(&reply[15..20], args);
            reply[20..20 + usize::from(len)].to_vec()
        };
        assert_eq!(read(0x8010, 24), [0xff; 24]);
        assert_eq!(
            read(0x6020, 24),
            [
                0, 0, 0, 0, 0, 0, 0, 0x40, 0, 0x40, 0, 0x40, 0, 0, 0, 0, 0, 0, 0x3b, 0x34, 0x3b,
                0x34, 0x3b, 0x34,
            ]
        );
        assert_eq!(
            read(0x603d, 18),
            [
                0x40, 0x06, 0x64, 0, 0x08, 0x80, 0x40, 0x06, 0x64, 0, 0x08, 0x80, 0x40, 0x06, 0x64,
                0x40, 0x06, 0x64,
            ]
        );
        assert_eq!(
            read(0x6050, 12),
            [
                0x32, 0x32, 0x32, 0x18, 0x18, 0x18, 0x24, 0x24, 0x24, 0x24, 0x24, 0x24,
            ]
        );
        assert_eq!(read(u32::MAX, 2), [0xff; 2]);
        assert_eq!(command(&mut pad, 0x10, &[0, 0x60, 0, 0, 31])[13], 0);
        assert_eq!(command(&mut pad, 0x10, &[0, 0x60])[13], 0);
    }

    #[test]
    fn switch_pro_subcommands_update_mode_imu_lights_and_motors() {
        let mut pad = Protocol::default();
        let mut lease = RumbleLease::default();
        assert_eq!(command(&mut pad, 3, &[0x3f])[13], 0);
        assert!(!pad.full_input);
        assert_eq!(command(&mut pad, 3, &[0x30])[13], 0x80);
        assert!(pad.full_input);
        assert_eq!(command(&mut pad, 0x40, &[1])[13], 0x80);
        assert!(pad.imu_enabled);
        assert_eq!(command(&mut pad, 0x40, &[0])[13], 0x80);
        assert!(!pad.imu_enabled);
        assert_eq!(
            command(&mut pad, 0x38, &[1, 0xf0, 0xf0, 0x11, 0x11])[13],
            0x80
        );
        assert_eq!(command(&mut pad, 0x30, &[0x21])[13], 0x80);
        assert_eq!(&command(&mut pad, 0x31, &[])[13..16], &[0xb0, 0x31, 0x21]);
        assert_eq!(pad.feedback(&mut lease), [Feedback::PlayerLeds { mask: 3 }]);
        let rumble = [0x10, 0, 0, 0xc9, 0x40, 0x72, 0, 1, 0x40, 0x40];
        assert!(pad.reply(&rumble, &ControllerState::default(), 0).is_none());
        assert!(pad.feedback(&mut lease).is_empty());
        assert_eq!(command(&mut pad, 0x48, &[1])[13], 0x80);
        assert!(pad.rumble_enabled);
        pad.reply(&rumble, &ControllerState::default(), 0);
        assert!(matches!(
            pad.feedback(&mut lease).as_slice(),
            [Feedback::Rumble {
                strong: u16::MAX,
                weak: 0,
                duration_ms: 500
            }]
        ));
        assert_eq!(command(&mut pad, 0x48, &[0])[13], 0x80);
        assert_eq!(
            pad.feedback(&mut lease),
            [Feedback::Rumble {
                strong: 0,
                weak: 0,
                duration_ms: 0,
            }]
        );
    }

    #[test]
    fn switch_pro_missing_motion_reports_a_stationary_pad() {
        let report = encode_input(&ControllerState::default(), 0, true, false);
        for sample in report[13..49].as_chunks::<12>().0 {
            assert_eq!(sample, &[0, 0, 0, 0, 0, 0x10, 0, 0, 0, 0, 0, 0]);
        }
    }

    #[test]
    fn switch_pro_report_preserves_positions_and_encodes_calibrated_motion() {
        for (canonical, nintendo) in [(0, 2), (1, 3), (2, 0), (3, 1), (8, 12), (14, 13)] {
            let report = encode_input(
                &ControllerState {
                    buttons: 1 << canonical,
                    ..Default::default()
                },
                0,
                false,
                false,
            );
            assert_eq!(
                u32::from_le_bytes([report[3], report[4], report[5], 0]),
                1 << nintendo
            );
        }

        let state = ControllerState {
            left_stick: [-1., 1.],
            right_stick: [1., -1.],
            dpad: [-1, 1],
            triggers: [0.5, 0.],
            gyro: Some([0., 1., 0.]),
            acceleration: Some([0., GRAVITY, 0.]),
            battery: Some(ControllerBattery {
                percent: 75,
                charging: true,
            }),
            ..ControllerState::default()
        };
        let report = encode_input(&state, 0xfe, true, true);
        assert_eq!(
            &report[..13],
            &[
                0x30, 0xfe, 0x71, 0, 0, 0x89, 0xc0, 0x01, 0x1c, 0x40, 0x0e, 0xe4, 0x80
            ]
        );
        for sample in report[13..49].as_chunks::<12>().0 {
            assert_eq!(sample, &[0, 0, 0, 0, 0, 0x10, 0, 0, 0, 0, 0x32, 0x03]);
        }
        assert_eq!(&encode_input(&state, 0, false, false)[12..49], &[0; 37]);
    }
}
