//! Pure DualSense Bluetooth framing. No device or process I/O.
//!
//! Layout facts were observed by the diagnostic spikes and recorded owner fixtures;
//! DS5Dongle (MIT) and SAxense (MPL-2.0) were references for facts only, no code used.
use anyhow::{Result, ensure};

/// Zlib-compatible CRC32 over the HID transaction prefix followed by report bytes.
/// Prefixes: A1 input, A2 output and audio, A3 feature.
pub fn crc(prefix: u8, report: &[u8]) -> u32 {
    let mut value = !0u32;
    for byte in std::iter::once(&prefix).chain(report) {
        value ^= u32::from(*byte);
        for _ in 0..8 {
            value = (value >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(value & 1));
        }
    }
    !value
}

fn valid_crc(prefix: u8, report: &[u8]) -> bool {
    let Some(end) = report.len().checked_sub(4) else {
        return false;
    };
    report[end..] == crc(prefix, &report[..end]).to_le_bytes()
}

fn seal(report: &mut [u8]) {
    let end = report.len() - 4;
    let checksum = crc(0xa2, &report[..end]).to_le_bytes();
    report[end..].copy_from_slice(&checksum);
}

/// Convert a full, verified Bluetooth input to the virtual controller's USB layout.
/// Short Bluetooth 01 inputs have no full state and are deliberately dropped.
pub fn input_to_usb(report: &[u8]) -> Option<[u8; 64]> {
    if report.len() != 78 || report[0] != 0x31 || !valid_crc(0xa1, report) {
        return None;
    }
    let mut usb = [0; 64];
    usb[0] = 1;
    usb[1..].copy_from_slice(&report[2..65]);
    Some(usb)
}

/// Wrap the 47-byte USB output state. Optional USB transport padding is discarded.
/// The guard supplies its shared sequence; only its low four bits are transmitted.
pub fn output_to_bt(report: &[u8], seq: u8) -> Result<[u8; 78]> {
    ensure!(
        (48..=64).contains(&report.len()) && report[0] == 2,
        "invalid DualSense USB output report"
    );
    let mut bt = [0; 78];
    bt[..3].copy_from_slice(&[0x31, (seq & 15) << 4, 0x10]);
    bt[3..50].copy_from_slice(&report[1..48]);
    seal(&mut bt);
    Ok(bt)
}

/// Verify a known Bluetooth feature and restore the USB reserved trailing zeros.
/// The recorded buses have equal feature lengths: the CRC replaces four USB zeros.
pub fn feature_to_usb(id: u8, report: &[u8]) -> Result<Vec<u8>> {
    let expected = match id {
        0x05 => 41,
        0x09 => 20,
        0x20 => 64,
        _ => anyhow::bail!("unsupported DualSense feature report"),
    };
    ensure!(
        report.len() == expected && report[0] == id,
        "invalid DualSense Bluetooth feature report"
    );
    ensure!(valid_crc(0xa3, report), "invalid DualSense feature CRC");
    let mut usb = report.to_vec();
    usb[expected - 4..].fill(0);
    Ok(usb)
}

/// Pack one 32-frame signed 8-bit stereo haptics block and an optional Opus frame.
/// Speaker frames are 1..=200 bytes (48 kHz stereo, 10 ms CBR restricted low delay).
/// Short encoded frames are zero padded to the observed 200-byte speaker subpacket.
pub fn audio_report(
    seq: u8,
    counter: u8,
    haptics: &[i8; 64],
    speaker: Option<&[u8]>,
) -> Result<Vec<u8>> {
    if let Some(frame) = speaker {
        ensure!(
            (1..=200).contains(&frame.len()),
            "invalid DualSense speaker frame length"
        );
    }
    let mut report = vec![0; if speaker.is_some() { 398 } else { 142 }];
    report[..10].copy_from_slice(&[
        if speaker.is_some() { 0x36 } else { 0x32 },
        (seq & 15) << 4,
        0x91,
        4,
        0x66,
        0x30,
        0x30,
        counter,
        0x92,
        64,
    ]);
    for (byte, sample) in report[10..74].iter_mut().zip(haptics) {
        *byte = *sample as u8;
    }
    if let Some(frame) = speaker {
        report[74..76].copy_from_slice(&[0x93, 200]);
        report[76..76 + frame.len()].copy_from_slice(frame);
    }
    seal(&mut report);
    Ok(report)
}

/// Validate the complete bounded audio format before allowing a physical write.
/// Haptics, speaker data, sequence and counter may vary; commands and padding may not.
pub fn validate_audio_report(report: &[u8]) -> Result<()> {
    let speaker = match (report.first(), report.len()) {
        (Some(0x32), 142) => false,
        (Some(0x36), 398) => true,
        _ => anyhow::bail!("invalid DualSense audio report length or id"),
    };
    ensure!(
        report[1] & 15 == 0
            && report[2..7] == [0x91, 4, 0x66, 0x30, 0x30]
            && report[8..10] == [0x92, 64],
        "invalid DualSense audio subpacket"
    );
    let padding = if speaker {
        ensure!(
            report[74..76] == [0x93, 200],
            "invalid DualSense speaker subpacket"
        );
        276
    } else {
        74
    };
    ensure!(
        report[padding..report.len() - 4].iter().all(|b| *b == 0),
        "invalid DualSense audio padding"
    );
    ensure!(valid_crc(0xa2, report), "invalid DualSense audio CRC");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BT_INPUTS: [&[u8]; 20] = [
        include_bytes!("../tests/fixtures/dualsense/bt-input-00.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-01.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-02.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-03.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-04.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-05.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-06.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-07.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-08.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-09.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-10.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-11.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-12.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-13.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-14.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-15.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-16.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-17.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-18.bin"),
        include_bytes!("../tests/fixtures/dualsense/bt-input-19.bin"),
    ];

    // Fixture fields are independent recordings, not synchronized cable/BT moves.
    #[test]
    fn recorded_input_crc_uses_input_domain() {
        for report in BT_INPUTS {
            assert_eq!(crc(0xa1, &report[..74]).to_le_bytes(), report[74..]);
            assert_ne!(crc(0xa2, &report[..74]).to_le_bytes(), report[74..]);
        }
        assert_eq!(crc(0, b"123456789"), 0xce77_45fe);
    }

    #[test]
    fn recorded_inputs_keep_sticks_triggers_buttons_and_full_state() {
        let expected_sticks = [
            [131, 126, 115, 126],
            [131, 125, 115, 127],
            [131, 125, 115, 126],
            [131, 126, 115, 127],
            [131, 125, 115, 126],
            [131, 125, 115, 126],
            [131, 125, 115, 126],
            [131, 125, 115, 126],
            [131, 125, 115, 126],
            [131, 126, 115, 126],
            [131, 125, 115, 126],
            [131, 125, 115, 127],
            [131, 126, 115, 126],
            [131, 125, 115, 126],
            [131, 125, 115, 126],
            [131, 125, 115, 126],
            [131, 125, 115, 127],
            [131, 126, 115, 126],
            [131, 126, 115, 126],
            [131, 125, 115, 126],
        ];
        for (report, sticks) in BT_INPUTS.into_iter().zip(expected_sticks) {
            let usb = input_to_usb(report).expect("recorded full input");
            assert_eq!(usb[0], 1);
            assert_eq!(usb[1..5], sticks);
            assert_eq!(usb[5..7], [0, 0]); // triggers
            assert_eq!(usb[8..12], [8, 0, 0, 0]); // neutral hat, buttons
            assert_eq!(usb[1..], report[2..65]); // gyro, touch and timestamps too
        }
    }

    #[test]
    fn corrupt_short_and_wrong_input_reports_are_dropped() {
        let source = BT_INPUTS[0];
        let mut bad = source.to_vec();
        bad[20] ^= 1;
        assert!(input_to_usb(&bad).is_none());
        for length in 0..78 {
            assert!(input_to_usb(&source[..length]).is_none());
        }
        bad = source.to_vec();
        bad.push(0);
        assert!(input_to_usb(&bad).is_none());
        bad = source.to_vec();
        bad[0] = 1;
        let checksum = crc(0xa1, &bad[..74]).to_le_bytes();
        bad[74..].copy_from_slice(&checksum);
        assert!(input_to_usb(&bad).is_none());
        assert!(input_to_usb(&[1; 10]).is_none());
    }

    #[test]
    fn usb_output_keeps_state_wraps_sequence_and_seals_padding() {
        for length in 48..=64 {
            let mut usb: Vec<u8> = (0..length as u8).collect();
            usb[0] = 2;
            let bt = output_to_bt(&usb, 0xff).unwrap();
            assert_eq!(bt[..3], [0x31, 0xf0, 0x10]);
            assert_eq!(bt[3..50], (1..48).collect::<Vec<u8>>());
            assert!(bt[50..74].iter().all(|b| *b == 0));
            assert_eq!(bt[74..], 0xcdba_fd6cu32.to_le_bytes());
        }
        for length in [0, 1, 47, 65, 1024] {
            let mut report = vec![0; length];
            if length > 0 {
                report[0] = 2;
            }
            assert!(output_to_bt(&report, 0).is_err());
        }
        assert!(output_to_bt(&[1; 48], 0).is_err());
    }

    #[test]
    fn recorded_features_validate_crc_and_restore_usb_reserved_bytes() {
        for (id, bt, usb) in [
            (
                5,
                include_bytes!("../tests/fixtures/dualsense/bt-feature-05.bin").as_slice(),
                include_bytes!("../tests/fixtures/dualsense/usb-feature-05.bin").as_slice(),
            ),
            (
                9,
                include_bytes!("../tests/fixtures/dualsense/bt-feature-09.bin").as_slice(),
                include_bytes!("../tests/fixtures/dualsense/usb-feature-09.bin").as_slice(),
            ),
            (
                0x20,
                include_bytes!("../tests/fixtures/dualsense/bt-feature-20.bin").as_slice(),
                include_bytes!("../tests/fixtures/dualsense/usb-feature-20.bin").as_slice(),
            ),
        ] {
            assert_eq!(feature_to_usb(id, bt).unwrap(), usb);
            let mut bad = bt.to_vec();
            bad[1] ^= 1;
            assert!(feature_to_usb(id, &bad).is_err());
            assert!(feature_to_usb(id ^ 1, bt).is_err());
            assert!(feature_to_usb(id, &bt[..bt.len() - 1]).is_err());
            bad = bt.to_vec();
            bad.push(0);
            assert!(feature_to_usb(id, &bad).is_err());
        }
        assert!(feature_to_usb(1, &[1; 64]).is_err());
        assert!(feature_to_usb(5, &[]).is_err());
    }

    #[test]
    fn haptics_report_packs_signed_stereo_and_audio_control() {
        let haptics = std::array::from_fn(|i| i as i8 - 64);
        let report = audio_report(0x23, 0xa5, &haptics, None).unwrap();
        assert_eq!(report.len(), 142);
        assert_eq!(
            report[..10],
            [0x32, 0x30, 0x91, 4, 0x66, 0x30, 0x30, 0xa5, 0x92, 64]
        );
        assert_eq!(report[10..74], (0xc0..=0xff).collect::<Vec<u8>>());
        assert!(report[74..138].iter().all(|b| *b == 0));
        assert_eq!(report[138..], 0xb66b_814bu32.to_le_bytes());
        validate_audio_report(&report).unwrap();
    }

    #[test]
    fn speaker_report_bounds_opus_frame_and_zero_pads() {
        let haptics = std::array::from_fn(|i| i as i8 - 64);
        let speaker: Vec<u8> = (0..200).collect();
        let report = audio_report(0x23, 0xa5, &haptics, Some(&speaker)).unwrap();
        assert_eq!(report.len(), 398);
        assert_eq!(
            report[..10],
            [0x36, 0x30, 0x91, 4, 0x66, 0x30, 0x30, 0xa5, 0x92, 64]
        );
        assert_eq!(report[74..76], [0x93, 200]);
        assert_eq!(report[76..276], speaker);
        assert!(report[276..394].iter().all(|b| *b == 0));
        assert_eq!(report[394..], 0xc3d0_e66bu32.to_le_bytes());
        validate_audio_report(&report).unwrap();
        let short = audio_report(0, 0, &[0; 64], Some(&[0x5a])).unwrap();
        assert_eq!(short[76], 0x5a);
        assert!(short[77..394].iter().all(|b| *b == 0));
        assert!(audio_report(0, 0, &[0; 64], Some(&[])).is_err());
        assert!(audio_report(0, 0, &[0; 64], Some(&[0; 201])).is_err());
    }

    #[test]
    fn audio_validator_refuses_crc_layout_length_and_nonzero_padding() {
        for speaker in [None, Some([0x5a; 200].as_slice())] {
            let report = audio_report(0, 0, &[0; 64], speaker).unwrap();
            for length in 0..report.len() {
                assert!(validate_audio_report(&report[..length]).is_err());
            }
            let mut extended = report.clone();
            extended.push(0);
            assert!(validate_audio_report(&extended).is_err());
            for at in [0, 1, 2, 3, 4, 5, 6, 8, 9, report.len() - 5] {
                let mut bad = report.clone();
                bad[at] ^= 1;
                let end = bad.len() - 4;
                let checksum = crc(0xa2, &bad[..end]).to_le_bytes();
                bad[end..].copy_from_slice(&checksum);
                assert!(
                    validate_audio_report(&bad).is_err(),
                    "accepted bad byte {at}"
                );
            }
            let mut bad = report.clone();
            bad[10] ^= 1;
            assert!(validate_audio_report(&bad).is_err());
            if speaker.is_some() {
                for at in [74, 75] {
                    let mut bad = report.clone();
                    bad[at] ^= 1;
                    let checksum = crc(0xa2, &bad[..394]).to_le_bytes();
                    bad[394..].copy_from_slice(&checksum);
                    assert!(validate_audio_report(&bad).is_err());
                }
            }
        }
    }
}
