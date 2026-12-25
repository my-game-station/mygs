//! Host-side virtual Xbox Series controller on Bluetooth, built from canonical controller
//! snapshots, for games that only know Xbox pads. The report descriptor and the input
//! report layout follow libvirtualhid's Xbox Bluetooth transport (MIT, LizardByte,
//! `src/platform/shared/xbox_bluetooth_transport.hpp`); the rumble output report is the
//! one the kernel's `hid-microsoft` driver writes (report 0x03). Code written for MyGS.
use crate::uhid::{NativeHidReadiness, readiness};
use crate::{ControllerState, Feedback};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::File,
    time::{Duration, Instant},
};
use uhid_virt::{Bus, CreateParams, OutputEvent, StreamError, UHIDDevice};

/// Microsoft Xbox Series X|S controller on Bluetooth.
pub const VIRTUAL_XBOX_ID: (u16, u16) = (0x045e, 0x0b13);
/// Bluetooth firmware version libvirtualhid reports for this pad.
const VERSION: u32 = 0x0513;
const INPUT_REPORT: u8 = 0x01;
const RUMBLE_REPORT: u8 = 0x03;
/// The client gets a bounded rumble lease, renewed while the game keeps the motors on.
const RUMBLE_LEASE_MS: u16 = 500;
const RUMBLE_RENEW: Duration = Duration::from_millis(250);

#[rustfmt::skip]
const DESCRIPTOR: &[u8] = &[
    0x05, 0x01, 0x09, 0x05, 0xa1, 0x01, // Generic Desktop, Game Pad, Application
    0x85, INPUT_REPORT,                 // Report ID 1
    0x09, 0x01, 0xa1, 0x00,             // Pointer, Physical
    0x09, 0x30, 0x09, 0x31,             // X, Y
    0x15, 0x00, 0x27, 0xff, 0xff, 0x00, 0x00, 0x95, 0x02, 0x75, 0x10, 0x81, 0x02, // 2 x u16
    0xc0,
    0x09, 0x01, 0xa1, 0x00,             // Pointer, Physical
    0x09, 0x33, 0x09, 0x34,             // Rx, Ry
    0x15, 0x00, 0x27, 0xff, 0xff, 0x00, 0x00, 0x95, 0x02, 0x75, 0x10, 0x81, 0x02, // 2 x u16
    0xc0,
    0x05, 0x01, 0x09, 0x32,             // Z (left trigger)
    0x15, 0x00, 0x26, 0xff, 0x03, 0x95, 0x01, 0x75, 0x0a, 0x81, 0x02, // 10 bits
    0x15, 0x00, 0x25, 0x00, 0x75, 0x06, 0x95, 0x01, 0x81, 0x03,       // 6 bits pad
    0x05, 0x01, 0x09, 0x35,             // Rz (right trigger)
    0x15, 0x00, 0x26, 0xff, 0x03, 0x95, 0x01, 0x75, 0x0a, 0x81, 0x02, // 10 bits
    0x15, 0x00, 0x25, 0x00, 0x75, 0x06, 0x95, 0x01, 0x81, 0x03,       // 6 bits pad
    0x05, 0x01, 0x09, 0x39,             // Hat switch 1..8, null 0
    0x15, 0x01, 0x25, 0x08, 0x35, 0x00, 0x46, 0x3b, 0x01, 0x66, 0x14, 0x00,
    0x75, 0x04, 0x95, 0x01, 0x81, 0x42,
    0x75, 0x04, 0x95, 0x01, 0x15, 0x00, 0x25, 0x00, 0x35, 0x00, 0x45, 0x00, 0x65, 0x00,
    0x81, 0x03,                         // 4 bits pad
    0x05, 0x09, 0x19, 0x01, 0x29, 0x0f, // Buttons 1..15
    0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x0f, 0x81, 0x02,
    0x15, 0x00, 0x25, 0x00, 0x75, 0x01, 0x95, 0x01, 0x81, 0x03,       // 1 bit pad
    0x05, 0x0c, 0x0a, 0xb2, 0x00,       // Consumer Record (Share)
    0x15, 0x00, 0x25, 0x01, 0x95, 0x01, 0x75, 0x01, 0x81, 0x02,
    0x15, 0x00, 0x25, 0x00, 0x75, 0x07, 0x95, 0x01, 0x81, 0x03,       // 7 bits pad
    0x05, 0x0f, 0x09, 0x21,             // PID Set Effect Report
    0x85, RUMBLE_REPORT,                // Report ID 3
    0xa1, 0x02,                         // Logical
    0x09, 0x97, 0x15, 0x00, 0x25, 0x01, 0x75, 0x04, 0x95, 0x01, 0x91, 0x02, // enable mask
    0x15, 0x00, 0x25, 0x00, 0x75, 0x04, 0x95, 0x01, 0x91, 0x03,             // 4 bits pad
    0x09, 0x70, 0x15, 0x00, 0x25, 0x64, 0x75, 0x08, 0x95, 0x04, 0x91, 0x02, // 4 magnitudes
    0x09, 0x50, 0x66, 0x01, 0x10, 0x55, 0x0e,                               // duration, 10 ms
    0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x01, 0x91, 0x02,
    0x09, 0xa7, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x01, 0x91, 0x02, // delay
    0x65, 0x00, 0x55, 0x00,
    0x09, 0x7c, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x01, 0x91, 0x02, // loop count
    0xc0,
    0xc0,
];

/// Bluetooth input report 0x01 (17 bytes with the id) for one canonical snapshot.
pub(crate) fn encode_input(state: &ControllerState) -> Vec<u8> {
    let axis = |v: f32| (((v.clamp(-1., 1.) + 1.) * 32767.5).round() as u16).to_le_bytes();
    let trigger = |v: f32| ((v.clamp(0., 1.) * 1023.).round() as u16).to_le_bytes();
    let b = |bit: u32, mask: u8| {
        if state.buttons >> bit & 1 != 0 {
            mask
        } else {
            0
        }
    };
    let mut r = vec![INPUT_REPORT];
    // Canonical +Y is down, like the report.
    for v in [state.left_stick, state.right_stick].concat() {
        r.extend(axis(v));
    }
    r.extend(trigger(state.triggers[0]));
    r.extend(trigger(state.triggers[1]));
    r.push(match (state.dpad[0], state.dpad[1]) {
        (0, -1) => 1,
        (1, -1) => 2,
        (1, 0) => 3,
        (1, 1) => 4,
        (0, 1) => 5,
        (-1, 1) => 6,
        (-1, 0) => 7,
        (-1, -1) => 8,
        _ => 0,
    });
    // Canonical bits: 0 South, 1 East, 2 West, 3 North, 4 LB, 5 RB, 6 Back, 7 Start,
    // 8 Guide, 9 LS, 10 RS, 14 misc (Share).
    r.push(b(0, 0x01) | b(1, 0x02) | b(2, 0x08) | b(3, 0x10) | b(4, 0x40) | b(5, 0x80));
    r.push(b(6, 0x04) | b(7, 0x08) | b(8, 0x10) | b(9, 0x20) | b(10, 0x40));
    r.push(b(14, 0x01));
    r
}

/// (Rumble, TriggerRumble) from a rumble output report 0x03: enable mask (weak 1,
/// strong 2, right trigger 4, left trigger 8), magnitudes 0..100 for left trigger,
/// right trigger, strong, weak, then duration, start delay and loop count.
pub(crate) fn decode_output(report: &[u8]) -> Option<(Feedback, Feedback)> {
    let &[RUMBLE_REPORT, enable, left, right, strong, weak, ..] = report else {
        return None;
    };
    if report.len() < 9 {
        return None;
    }
    let motor = |mask: u8, v: u8| {
        if enable & mask == 0 {
            0
        } else {
            (u32::from(v.min(100)) * 65535 / 100) as u16
        }
    };
    Some((
        Feedback::Rumble {
            strong: motor(0x02, strong),
            weak: motor(0x01, weak),
            duration_ms: RUMBLE_LEASE_MS,
        },
        Feedback::TriggerRumble {
            left: motor(0x08, left),
            right: motor(0x04, right),
            duration_ms: RUMBLE_LEASE_MS,
        },
    ))
}

/// The last rumble the game set, renewed for the client while it is not zero.
#[derive(Default)]
struct RumbleLease {
    last: Option<(Feedback, Feedback)>,
    renewed_at: Option<Instant>,
}
impl RumbleLease {
    fn step(
        &mut self,
        now: Instant,
        fresh: Option<(Feedback, Feedback)>,
    ) -> Option<(Feedback, Feedback)> {
        if let Some(fresh) = fresh
            && Some(&fresh) != self.last.as_ref()
        {
            let zero = matches!(
                fresh,
                (
                    Feedback::Rumble {
                        strong: 0,
                        weak: 0,
                        ..
                    },
                    Feedback::TriggerRumble {
                        left: 0,
                        right: 0,
                        ..
                    }
                )
            );
            if zero {
                // The stop goes out once, and only if something was running.
                self.renewed_at = None;
                return self.last.take().map(|_| fresh);
            }
            self.last = Some(fresh.clone());
            self.renewed_at = Some(now);
            return Some(fresh);
        }
        let due = self
            .renewed_at
            .is_some_and(|at| now.duration_since(at) >= RUMBLE_RENEW);
        if due {
            self.renewed_at = Some(now);
        }
        self.last.clone().filter(|_| due)
    }
}

pub struct VirtualXbox {
    device: UHIDDevice<File>,
    phys: String,
    lease: RumbleLease,
}
impl VirtualXbox {
    /// Creates the pad and waits up to 3 s until a driver binds it and its gamepad
    /// node opens (udev grants access slightly after binding).
    pub fn create(session_id: String, index: u8) -> Result<Self> {
        ensure!(
            session_id.len() >= 24 && session_id.bytes().all(|b| b.is_ascii_alphanumeric()),
            "invalid session id"
        );
        let phys = format!("mygs-xb{index}-{}", &session_id[..16]);
        let device = UHIDDevice::create(CreateParams {
            // "MyGS Remote" keeps the launcher off this pad (apps/desktop navigation.rs `host_made`).
            name: "MyGS Remote Xbox Controller".into(),
            phys: phys.clone(),
            uniq: format!("mygs-{}-{index}", &session_id[..24]),
            bus: Bus::BLUETOOTH,
            vendor: u32::from(VIRTUAL_XBOX_ID.0),
            product: u32::from(VIRTUAL_XBOX_ID.1),
            version: VERSION,
            country: 0,
            rd_data: DESCRIPTOR.to_vec(),
        })?;
        let mut pad = Self {
            device,
            phys,
            lease: RumbleLease::default(),
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            pad.poll_outputs()?;
            let ready = pad.readiness()?;
            let gamepad = ready
                .event_nodes
                .iter()
                .any(|p| crate::PhysicalInput::open(p).is_ok_and(|d| d.is_gamepad()));
            // hid-generic holds the pad only until udev loads hid-microsoft.
            if ready.driver.is_some_and(|d| d != "hid-generic") && gamepad {
                break;
            }
            ensure!(
                Instant::now() < deadline,
                "virtual Xbox driver readiness timed out"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        pad.release().context("neutral virtual Xbox report")?;
        Ok(pad)
    }
    pub fn readiness(&self) -> Result<NativeHidReadiness> {
        readiness(&self.phys)
    }
    pub fn apply(&mut self, state: &ControllerState) -> Result<()> {
        state.validate()?;
        self.device.write(&encode_input(state))?;
        Ok(())
    }
    pub fn release(&mut self) -> Result<()> {
        self.lease = RumbleLease::default();
        self.device
            .write(&encode_input(&ControllerState::default()))?;
        Ok(())
    }
    pub fn feedback(&mut self) -> Result<Vec<Feedback>> {
        // Only the newest output report matters; older ones are already replaced.
        let fresh = self
            .poll_outputs()?
            .iter()
            .rev()
            .find_map(|report| decode_output(report));
        Ok(self
            .lease
            .step(Instant::now(), fresh)
            .map_or(vec![], |(rumble, triggers)| vec![rumble, triggers]))
    }
    /// Output reports the driver wrote; report requests are refused explicitly.
    fn poll_outputs(&mut self) -> Result<Vec<Vec<u8>>> {
        let mut outputs = vec![];
        // The rest stays queued in the kernel for the next poll.
        for _ in 0..32 {
            let event = match self.device.read() {
                Ok(event) => event,
                Err(StreamError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    break;
                }
                Err(StreamError::Io(error)) => return Err(error.into()),
                Err(StreamError::UnknownEventType(kind)) => bail!("unknown UHID event {kind}"),
            };
            match event {
                OutputEvent::Output { data } => outputs.push(data),
                OutputEvent::GetReport { id, .. } => {
                    self.device.write_get_report_reply(id, 95, vec![])?;
                }
                OutputEvent::SetReport { id, .. } => {
                    self.device.write_set_report_reply(id, 95)?;
                }
                // Stop comes when hid-generic hands the pad to the Xbox driver
                // after udev loads it; a Start follows.
                _ => {}
            }
        }
        Ok(outputs)
    }
}
impl Drop for VirtualXbox {
    fn drop(&mut self) {
        let _ = self.release();
        let _ = self.device.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticks_triggers_hat_and_buttons_encode() {
        assert_eq!(
            encode_input(&ControllerState::default()),
            [
                1, 0, 0x80, 0, 0x80, 0, 0x80, 0, 0x80, 0, 0, 0, 0, 0, 0, 0, 0
            ]
        );
        let state = ControllerState {
            buttons: 1, // South
            left_stick: [1., 0.],
            triggers: [0., 1.],
            dpad: [0, -1],
            ..Default::default()
        };
        assert_eq!(
            encode_input(&state),
            [
                1, 0xff, 0xff, 0, 0x80, 0, 0x80, 0, 0x80, 0, 0, 0xff, 0x03, 1, 0x01, 0, 0
            ]
        );
        let state = ControllerState {
            // East, West, North, shoulders, back, start, guide, sticks, misc (Share)
            buttons: 0b111_1111_1110 | 1 << 14,
            left_stick: [-1., 1.], // canonical +Y is down, like the report
            dpad: [-1, -1],
            ..Default::default()
        };
        let r = encode_input(&state);
        assert_eq!((r[1], r[2], r[3], r[4]), (0, 0, 0xff, 0xff));
        assert_eq!(r[13], 8); // north-west
        assert_eq!((r[14], r[15], r[16]), (0xda, 0x7c, 0x01));
    }

    #[test]
    fn rumble_output_decodes_all_four_motors() {
        // enable all, left trigger 100, right trigger 0, strong 100, weak 50, 2.55 s, no delay, once
        let report = [3, 0x0f, 100, 0, 100, 50, 255, 0, 0];
        assert_eq!(
            decode_output(&report),
            Some((
                Feedback::Rumble {
                    strong: 65535,
                    weak: 32767,
                    duration_ms: 500
                },
                Feedback::TriggerRumble {
                    left: 65535,
                    right: 0,
                    duration_ms: 500
                }
            ))
        );
        // The kernel's FF_RUMBLE writes enable only the two body motors.
        let report = [3, 0x03, 100, 100, 40, 20, 255, 0, 0];
        assert_eq!(
            decode_output(&report).map(|(_, triggers)| triggers),
            Some(Feedback::TriggerRumble {
                left: 0,
                right: 0,
                duration_ms: 500
            })
        );
    }

    fn pair(strong: u16, left: u16) -> (Feedback, Feedback) {
        (
            Feedback::Rumble {
                strong,
                weak: 0,
                duration_ms: 500,
            },
            Feedback::TriggerRumble {
                left,
                right: 0,
                duration_ms: 500,
            },
        )
    }

    #[test]
    fn a_constant_rumble_is_renewed_every_250_ms() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut lease = RumbleLease::default();
        assert_eq!(lease.step(t, Some(pair(100, 0))), Some(pair(100, 0)));
        assert_eq!(lease.step(ms(100), None), None);
        // The game repeating the same report does not shorten the schedule.
        assert_eq!(lease.step(ms(200), Some(pair(100, 0))), None);
        assert_eq!(lease.step(ms(250), None), Some(pair(100, 0)));
        assert_eq!(lease.step(ms(400), None), None);
        assert_eq!(lease.step(ms(500), None), Some(pair(100, 0)));
        // Trigger rumble alone keeps the lease too.
        assert_eq!(lease.step(ms(510), Some(pair(0, 7))), Some(pair(0, 7)));
        assert_eq!(lease.step(ms(760), None), Some(pair(0, 7)));
    }

    #[test]
    fn a_zero_rumble_is_sent_once_and_not_renewed() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut lease = RumbleLease::default();
        assert_eq!(lease.step(t, Some(pair(0, 0))), None, "nothing to stop yet");
        lease.step(ms(10), Some(pair(100, 0)));
        assert_eq!(lease.step(ms(20), Some(pair(0, 0))), Some(pair(0, 0)));
        assert_eq!(lease.step(ms(1000), None), None);
        assert_eq!(lease.step(ms(1010), Some(pair(0, 0))), None);
    }

    #[test]
    fn release_forgets_the_lease() {
        let t = Instant::now();
        let mut lease = RumbleLease::default();
        lease.step(t, Some(pair(100, 0)));
        lease = RumbleLease::default(); // what release() does
        assert_eq!(lease.step(t + Duration::from_secs(1), None), None);
    }

    #[test]
    fn a_short_output_report_is_ignored() {
        assert_eq!(decode_output(&[3, 0x0f, 100, 0, 100, 50]), None);
        assert_eq!(decode_output(&[]), None);
        assert_eq!(decode_output(&[2, 0x0f, 100, 0, 100, 50, 255, 0, 0]), None);
    }
}
