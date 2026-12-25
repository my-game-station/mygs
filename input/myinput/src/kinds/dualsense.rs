//! Sony USB input report 0x01 in. The DualSense decode is the inverse of
//! `virtual_dualsense::encode_input`, so the layout is the one already documented there.
use crate::{ControllerState, TouchContact};
use anyhow::Result;

const GYRO_COUNTS_PER_DEG_S: f32 = 16.;
const ACCEL_COUNTS_PER_G: f32 = 8192.;
const STANDARD_GRAVITY: f32 = 9.80665;
const TOUCH_MAX_X: f32 = 1919.;

fn stick(b: u8) -> f32 {
    (f32::from(b) / 127.5 - 1.).clamp(-1., 1.)
}
fn word(r: &[u8], at: usize) -> f32 {
    f32::from(i16::from_le_bytes([r[at], r[at + 1]]))
}
fn finger(r: &[u8], at: usize, id: u8, touch_y: f32) -> Option<TouchContact> {
    // Bit 7 of the first byte set means no contact.
    (r[at] & 0x80 == 0).then(|| {
        let x = u16::from(r[at + 1]) | u16::from(r[at + 2] & 0x0f) << 8;
        let y = u16::from(r[at + 2] >> 4) | u16::from(r[at + 3]) << 4;
        TouchContact {
            id,
            x: (f32::from(x) / TOUCH_MAX_X).min(1.),
            y: (f32::from(y) / touch_y).min(1.),
            pressure: 1.,
        }
    })
}

/// Canonical input for the Sony raw lane. The report has already been converted to USB
/// framing. The families place the same controls at different byte offsets.
pub fn decode_sony(
    layout: crate::raw_family::Layout,
    edge: bool,
    r: &[u8],
) -> Result<ControllerState> {
    use crate::raw_family::Layout;
    crate::rawhid::validate_raw_input(r)?;
    let (buttons, triggers, touch, touch_y) = match layout {
        Layout::DualSense => (8, 5, 33, 1079.),
        Layout::DualShock4 => (5, 8, 35, 941.),
    };
    let motion = sony_motion_offset(layout);
    let [a, b, c] = [r[buttons], r[buttons + 1], r[buttons + 2]];
    let bit = |byte: u8, n: u8| u32::from(byte >> n & 1);
    let dpad = match a & 0x0f {
        0 => [0, -1],
        1 => [1, -1],
        2 => [1, 0],
        3 => [1, 1],
        4 => [0, 1],
        5 => [-1, 1],
        6 => [-1, 0],
        7 => [-1, -1],
        _ => [0, 0],
    };
    let mut buttons = bit(a, 5)
        | bit(a, 6) << 1
        | bit(a, 4) << 2
        | bit(a, 7) << 3
        | bit(b, 0) << 4
        | bit(b, 1) << 5
        | bit(b, 4) << 6
        | bit(b, 5) << 7
        | bit(c, 0) << 8
        | bit(b, 6) << 9
        | bit(b, 7) << 10
        | bit(b, 2) << 11
        | bit(b, 3) << 12
        | bit(c, 1) << 13;
    if layout == Layout::DualSense {
        buttons |= bit(c, 2) << 14;
        if edge {
            for (canonical, hid) in [(16, 7), (17, 6), (18, 5), (19, 4)] {
                buttons |= bit(c, hid) << canonical;
            }
        }
    }
    let touchpad = if layout == Layout::DualSense || r[33] != 0 {
        (0..2)
            .filter_map(|id| finger(r, touch + usize::from(id) * 4, id, touch_y))
            .collect()
    } else {
        Vec::new()
    };
    Ok(ControllerState {
        buttons,
        left_stick: [stick(r[1]), stick(r[2])],
        right_stick: [stick(r[3]), stick(r[4])],
        triggers: [
            f32::from(r[triggers]) / 255.,
            f32::from(r[triggers + 1]) / 255.,
        ],
        dpad,
        gyro: Some(std::array::from_fn(|i| {
            (word(r, motion + 2 * i) / GYRO_COUNTS_PER_DEG_S)
                .to_radians()
                .clamp(-40., 40.)
        })),
        acceleration: Some(std::array::from_fn(|i| {
            word(r, motion + 6 + 2 * i) / ACCEL_COUNTS_PER_G * STANDARD_GRAVITY
        })),
        touchpad,
        ..Default::default()
    })
}

#[cfg(target_os = "linux")]
pub fn calibrated_sony_motion(
    layout: crate::raw_family::Layout,
    report: &[u8; 64],
    calibration: &crate::virtual_dualsense::MotionCalibration,
    state: &mut ControllerState,
) {
    let at = sony_motion_offset(layout);
    let sensors = std::array::from_fn(|i| report[at + i]);
    let (gyro, acceleration) = calibration.motion(&sensors);
    state.gyro = Some(gyro);
    state.acceleration = Some(acceleration);
}

fn sony_motion_offset(layout: crate::raw_family::Layout) -> usize {
    match layout {
        crate::raw_family::Layout::DualSense => 16,
        crate::raw_family::Layout::DualShock4 => 13,
    }
}

/// Rewrite the fields changed by a mapping, retaining the native packet's timestamps,
/// sequence, battery and unrelated fields. Unchanged reports stay byte-for-byte intact.
#[cfg(target_os = "linux")]
pub fn rewrite_sony(
    layout: crate::raw_family::Layout,
    edge: bool,
    r: &mut [u8; 64],
    input: &ControllerState,
    output: &ControllerState,
    calibration: Option<&crate::virtual_dualsense::MotionCalibration>,
) {
    use crate::{
        raw_family::Layout,
        virtual_dualsense::{axis, encode_motion, sony_buttons},
    };
    let (buttons, triggers, touch, touch_y) = match layout {
        Layout::DualSense => (8, 5, 33, 1079.),
        Layout::DualShock4 => (5, 8, 35, 941.),
    };
    let motion = sony_motion_offset(layout);
    if input.left_stick != output.left_stick {
        r[1..3].copy_from_slice(&output.left_stick.map(axis));
    }
    if input.right_stick != output.right_stick {
        r[3..5].copy_from_slice(&output.right_stick.map(axis));
    }
    if input.triggers != output.triggers {
        r[triggers..triggers + 2]
            .copy_from_slice(&output.triggers.map(|v| (v * 255.).round() as u8));
    }
    if input.buttons != output.buttons
        || input.dpad != output.dpad
        || input.triggers != output.triggers
    {
        let [a, mut b, mut c] = sony_buttons(output);
        // Digital-trigger bits come from the mapped buttons, never from reshaped travel:
        // every intended change (masking, remaps, trigger actions) sets them there.
        b = (b & !0x0c) | ((output.buttons >> 11) as u8 & 3) << 2;
        let c_mask = match layout {
            Layout::DualShock4 => 0x03,
            Layout::DualSense => {
                c |= ((output.buttons >> 14) as u8 & 1) << 2;
                if edge {
                    for (canonical, hid) in [(16, 7), (17, 6), (18, 5), (19, 4)] {
                        c |= ((output.buttons >> canonical) as u8 & 1) << hid;
                    }
                    0xf7
                } else {
                    0x07
                }
            }
        };
        r[buttons] = a;
        r[buttons + 1] = b;
        r[buttons + 2] = (r[buttons + 2] & !c_mask) | c;
    }
    if input.gyro != output.gyro || input.acceleration != output.acceleration {
        let mut encoded = [0; 12];
        encode_motion(output, &mut encoded);
        if input.gyro != output.gyro {
            if let Some(calibration) = calibration.filter(|_| output.gyro.is_none()) {
                r[motion..motion + 6].copy_from_slice(&calibration.neutral_gyro());
            } else {
                r[motion..motion + 6].copy_from_slice(&encoded[..6]);
            }
        }
        if input.acceleration != output.acceleration {
            r[motion + 6..motion + 12].copy_from_slice(&encoded[6..]);
        }
    }
    if input.touchpad != output.touchpad {
        if layout == Layout::DualShock4 {
            r[33] = 1;
        }
        r[touch..touch + 8].copy_from_slice(&[0x80, 0, 0, 0, 0x81, 0, 0, 0]);
        for contact in &output.touchpad {
            let x = (contact.x * TOUCH_MAX_X).round() as u16;
            let y = (contact.y * touch_y).round() as u16;
            let at = touch + usize::from(contact.id) * 4;
            r[at..at + 4].copy_from_slice(&[
                contact.id,
                x as u8,
                (x >> 8) as u8 | (y as u8) << 4,
                (y >> 4) as u8,
            ]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raw_family::Layout;
    use crate::rawhid::neutral_input_report;
    use crate::virtual_dualsense::encode_input;

    #[test]
    fn raw_layout_rewrite_preserves_native_metadata_and_changes_controls() {
        for (layout, face, motion, status) in [
            (Layout::DualSense, 8, 16, 53),
            (Layout::DualShock4, 5, 13, 30),
        ] {
            let mut report = layout.neutral_input();
            report[face] |= 1 << 5;
            report[motion..motion + 2].copy_from_slice(&512i16.to_le_bytes());
            report[status] = 9;
            let edge = layout == Layout::DualSense;
            if edge {
                report[face + 2] |= 0x80;
            }
            let original = report;
            let input = decode_sony(layout, edge, &report).unwrap();
            assert_eq!(input.buttons, 1 | if edge { 1 << 16 } else { 0 });
            rewrite_sony(layout, edge, &mut report, &input, &input, None);
            assert_eq!(report, original);
            let mut output = input.clone();
            output.buttons = 2;
            output.gyro = None;
            rewrite_sony(layout, edge, &mut report, &input, &output, None);
            assert_eq!(report[status], 9);
            let decoded = decode_sony(layout, edge, &report).unwrap();
            assert_eq!(decoded.buttons, 2);
            assert_eq!(decoded.gyro, Some([0.; 3]));
        }
    }

    #[test]
    fn pulling_one_trigger_keeps_the_other_raw_digital_bit() {
        let mut report = Layout::DualSense.neutral_input();
        // L2 half pulled with its bit down; R2 resting slightly without its bit.
        report[5] = 128;
        report[6] = 3;
        report[9] |= 0x04;
        let input = decode_sony(Layout::DualSense, false, &report).unwrap();
        assert_eq!(input.buttons & (3 << 11), 1 << 11);
        let mut output = input.clone();
        output.triggers[0] = 1.;
        rewrite_sony(Layout::DualSense, false, &mut report, &input, &output, None);
        let decoded = decode_sony(Layout::DualSense, false, &report).unwrap();
        assert_eq!(decoded.buttons & (3 << 11), 1 << 11);
        assert_eq!(decoded.triggers[0], 1.);
    }

    #[test]
    fn reshaped_trigger_travel_keeps_its_raw_digital_bit() {
        let mut report = Layout::DualSense.neutral_input();
        // L2 fully pulled with its bit down; R2 resting lightly without its bit.
        report[5] = 255;
        report[6] = 3;
        report[9] |= 0x04;
        let input = decode_sony(Layout::DualSense, false, &report).unwrap();
        let mut output = input.clone();
        // L2 is bound away (bit and travel cleared) while R2's travel is reshaped.
        output.buttons &= !(1 << 11);
        output.triggers = [0., 0.5];
        rewrite_sony(Layout::DualSense, false, &mut report, &input, &output, None);
        let decoded = decode_sony(Layout::DualSense, false, &report).unwrap();
        assert_eq!(decoded.buttons & (3 << 11), 0);
        assert_eq!(decoded.triggers, [0., 128. / 255.]);
    }

    #[test]
    fn neutral_report_decodes_to_a_resting_pad() {
        let s = decode_sony(Layout::DualSense, false, &neutral_input_report()).unwrap();
        assert_eq!(
            (s.buttons, s.dpad, s.triggers, s.touchpad.len()),
            (0, [0, 0], [0., 0.], 0)
        );
        assert!(s.left_stick.iter().all(|v| v.abs() < 0.01));
    }

    #[test]
    fn decode_inverts_the_virtual_encoder() {
        let state = ControllerState {
            buttons: 1 | 1 << 3 | 1 << 8 | 1 << 4 | 1 << 13,
            left_stick: [1., -1.],
            right_stick: [-1., 1.],
            triggers: [0., 1.],
            dpad: [1, -1],
            gyro: Some([1., 0., -1.]),
            acceleration: Some([0., -STANDARD_GRAVITY, 0.]),
            ..Default::default()
        };
        let d = decode_sony(Layout::DualSense, false, &encode_input(&state, 3, 9)).unwrap();
        // A pulled trigger also sets its digital bit.
        assert_eq!(
            (d.buttons, d.dpad, d.triggers),
            (state.buttons | 1 << 12, state.dpad, state.triggers)
        );
        for (a, b) in d
            .left_stick
            .iter()
            .chain(&d.right_stick)
            .zip(state.left_stick.iter().chain(&state.right_stick))
        {
            assert!((a - b).abs() < 0.01);
        }
        for (a, b) in d.gyro.unwrap().iter().zip(state.gyro.unwrap()) {
            assert!((a - b).abs() < 0.01);
        }
        assert!((d.acceleration.unwrap()[1] + STANDARD_GRAVITY).abs() < 0.01);
    }

    #[test]
    fn touch_fingers_and_bad_reports() {
        let mut r = neutral_input_report();
        r[33] = 5; // finger 1 down
        r[34] = 0xff;
        r[35] = 0x07 | 0x30; // x = 0x7ff, y low nibble 3
        r[36] = 0x10; // y = 0x103
        let s = decode_sony(Layout::DualSense, false, &r).unwrap();
        assert_eq!(s.touchpad.len(), 1);
        assert_eq!(s.touchpad[0].x, 1.);
        assert!((s.touchpad[0].y - 259. / 1079.).abs() < 1e-6);
        assert!(decode_sony(Layout::DualSense, false, &r[..63]).is_err());
        r[0] = 2;
        assert!(decode_sony(Layout::DualSense, false, &r).is_err());
    }
}
