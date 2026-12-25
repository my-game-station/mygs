//! What the game sends back to a pad: rumble as evdev force feedback on its event node,
//! the light bar as the pad's own output report on its hidraw node. MyInput turns both
//! into `Feedback` for the player's physical pad.

use crate::pads::{PadFamily, PadId, Pads};
use crate::rumble::{Motor, Motors, Open, Rumbler};
use myinput::{DualSenseUsbReport, Feedback};
use std::{
    fs::{File, OpenOptions},
    io::Write,
    os::fd::AsRawFd,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, atomic::AtomicBool},
    time::Duration,
};

const EV_FF: u16 = 0x15;
const FF_RUMBLE: u16 = 0x50;

/// `struct ff_effect` on 64-bit Linux: 48 bytes, the effect union at offset 16.
#[repr(C)]
struct FfEffect {
    kind: u16,
    id: i16,
    direction: u16,
    trigger: [u16; 2],
    replay: [u16; 2],
    effect: [u64; 4],
}

/// EVIOCSFF: `_IOW('E', 0x80, struct ff_effect)`.
const EVIOCSFF: u64 =
    (1 << 30) | ((size_of::<FfEffect>() as u64) << 16) | ((b'E' as u64) << 8) | 0x80;

/// A pad's output: its rumble worker, and its open hidraw node.
#[derive(Default)]
pub(crate) struct Output {
    rumble: OnceLock<Rumbler>,
    /// The open hidraw node and the colour last written to it.
    light: Mutex<Option<(File, [u8; 3])>>,
}

static LIGHT_FAILED: AtomicBool = AtomicBool::new(false);

impl Pads {
    /// Sets both motors until the next call; zero stops them. A pad that has left, or
    /// has no rumble, is ignored.
    pub fn rumble(&self, id: PadId, strong: u16, weak: u16) {
        self.send_rumble(
            id,
            Motors {
                strong,
                weak,
                length: None,
            },
        );
    }

    /// Sets both motors for `length`, then stops them unless another call came first.
    pub fn pulse(&self, id: PadId, strong: u16, weak: u16, length: Duration) {
        let length = Some(length);
        self.send_rumble(
            id,
            Motors {
                strong,
                weak,
                length,
            },
        );
    }

    fn send_rumble(&self, id: PadId, motors: Motors) {
        let Some(live) = self.find(id) else { return };
        let event = &live.pad.event;
        live.output
            .rumble
            .get_or_init(|| Rumbler::new(force_feedback(event.clone())))
            .set(motors);
    }

    /// Sets the light bar of a pad that has one (DualSense, DualSense Edge, DualShock 4).
    pub fn light(&self, id: PadId, rgb: [u8; 3]) {
        let Some(live) = self.find(id) else { return };
        let Some(hidraw) = &live.pad.hidraw else {
            return;
        };
        let Some(report) = light_report(live.pad.family, rgb) else {
            return;
        };
        let mut held = live.output.light.lock().unwrap_or_else(|e| e.into_inner());
        if held.as_ref().is_some_and(|(_, last)| *last == rgb) {
            return;
        }
        let file = match held.take() {
            Some((file, _)) => Ok(file),
            None => OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open(hidraw),
        };
        match file.and_then(|mut f| f.write_all(&report).map(|()| f)) {
            Ok(f) => *held = Some((f, rgb)),
            Err(_) => crate::log_once(&LIGHT_FAILED, "a pad refused its light bar report"),
        }
    }
}

/// The output report each kind's virtual device reads its light from: the DualSense USB
/// report (myinput `dualsense.rs`) or the DualShock 4 report 5 (`virtual_dualshock4.rs`).
pub(crate) fn light_report(family: PadFamily, rgb: [u8; 3]) -> Option<Vec<u8>> {
    match family {
        PadFamily::DualSense | PadFamily::DualSenseEdge => DualSenseUsbReport::default()
            .with_feedback(&Feedback::Light { rgb })
            .ok()
            .map(|r| r.bytes().to_vec()),
        PadFamily::DualShock4 => {
            let mut report = vec![0; 32];
            report[0] = 5;
            report[1] = 2; // the light flag
            report[6..9].copy_from_slice(&rgb);
            Some(report)
        }
        _ => None,
    }
}

/// The pad's force feedback node with its uploaded effect.
struct ForceFeedback {
    file: File,
    effect: i16,
}

impl Motor for ForceFeedback {
    fn play(&mut self, strong: u16, weak: u16) -> bool {
        play(&mut self.file, &mut self.effect, strong, weak)
    }
}

fn force_feedback(event: PathBuf) -> Open {
    Box::new(move || {
        open_rumble(&event).map(|(file, effect)| Box::new(ForceFeedback { file, effect }) as _)
    })
}

fn open_rumble(event: &Path) -> Option<(File, i16)> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(event)
        .ok()
        .map(|f| (f, -1))
}

/// Uploads (or updates) the effect and starts it, or stops it at zero.
fn play(file: &mut File, effect: &mut i16, strong: u16, weak: u16) -> bool {
    let mut ff = FfEffect {
        kind: FF_RUMBLE,
        id: *effect,
        direction: 0,
        trigger: [0; 2],
        replay: [0; 2], // length 0 plays until stopped
        effect: [u64::from(strong) | (u64::from(weak) << 16), 0, 0, 0],
    };
    if unsafe { libc::ioctl(file.as_raw_fd(), EVIOCSFF as _, &mut ff) } < 0 {
        return false;
    }
    *effect = ff.id;
    let mut record = [0u8; 24];
    record[16..18].copy_from_slice(&EV_FF.to_ne_bytes());
    record[18..20].copy_from_slice(&(ff.id as u16).to_ne_bytes());
    record[20..24].copy_from_slice(&i32::from(strong != 0 || weak != 0).to_ne_bytes());
    file.write_all(&record).is_ok()
}
