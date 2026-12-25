use super::*;
use std::io;

// Catch transport bypass, incorrect state framing/CRC and missing sequence wrap.
#[test]
fn bluetooth_physical_output_frames_state_with_incrementing_wrapping_sequence() {
    let mut output = PhysicalOutput::new(Vec::new(), DualSenseBus::Bluetooth);
    let mut report = vec![0; 64];
    report[0] = 2;
    for (index, byte) in report[1..48].iter_mut().enumerate() {
        *byte = (index + 1) as u8;
    }
    report[48..].fill(0xaa);
    for _ in 0..17 {
        output.write_report(&report).unwrap();
    }
    assert_eq!(output.writer.len(), 17 * 78);
    for (index, packet) in output.writer.as_chunks::<78>().0.iter().enumerate() {
        assert_eq!(&packet[..3], &[0x31, ((index % 16) as u8) << 4, 0x10]);
        assert_eq!(&packet[3..50], &report[1..48]);
        assert_eq!(&packet[50..74], &[0; 24]);
        assert_eq!(
            &packet[74..],
            &crate::dualsense_bt::crc(0xa2, &packet[..74]).to_le_bytes()
        );
    }
}

// Catch a release accidentally bypassing the Bluetooth conversion path.
#[test]
fn bluetooth_physical_output_converts_neutral_after_state() {
    let mut output = PhysicalOutput::new(Vec::new(), DualSenseBus::Bluetooth);
    let mut active = neutral_output_report();
    active[3] = 0xff;
    output.write_report(&active).unwrap();
    output.write_report(&neutral_output_report()).unwrap();
    assert_eq!(output.writer.len(), 156);
    let neutral = &output.writer[78..];
    assert_eq!(&neutral[..7], &[0x31, 0x10, 0x10, 0x0f, 0, 0, 0]);
    assert_eq!(neutral[13], 5);
    assert_eq!(neutral[24], 5);
    assert_eq!(
        &neutral[74..],
        &crate::dualsense_bt::crc(0xa2, &neutral[..74]).to_le_bytes()
    );
}

// Catch accidental conversion or truncation of cable transport padding.
#[test]
fn usb_physical_output_preserves_bytes() {
    let mut output = PhysicalOutput::new(Vec::new(), DualSenseBus::Usb);
    let mut report = vec![0xa5; 64];
    report[0] = 2;
    output.write_report(&report).unwrap();
    assert_eq!(output.writer, report);
}

// Catch validation occurring after a physical write or sequence allocation.
#[test]
fn malformed_physical_output_never_writes_or_consumes_sequence() {
    for bus in [DualSenseBus::Usb, DualSenseBus::Bluetooth] {
        let mut output = PhysicalOutput::new(Vec::new(), bus);
        for report in [vec![], vec![2; 47], vec![2; 65], vec![1; 48]] {
            assert!(output.write_report(&report).is_err());
        }
        assert!(output.writer.is_empty());
        output.write_report(&neutral_output_report()).unwrap();
        if bus == DualSenseBus::Bluetooth {
            assert_eq!(output.writer[1], 0);
        }
    }
}

#[derive(Default)]
struct FailOnce {
    failed: bool,
    bytes: Vec<u8>,
}
impl Write for FailOnce {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if !self.failed {
            self.failed = true;
            return Err(io::ErrorKind::WouldBlock.into());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// Catch sequence increment happening before the device accepts the report.
#[test]
fn failed_physical_output_preserves_sequence_for_retry() {
    let mut output = PhysicalOutput::new(FailOnce::default(), DualSenseBus::Bluetooth);
    let report = neutral_output_report();
    assert!(output.write_report(&report).is_err());
    output.write_report(&report).unwrap();
    output.write_report(&report).unwrap();
    assert_eq!(output.writer.bytes.len(), 156);
    assert_eq!(output.writer.bytes[1], 0);
    assert_eq!(output.writer.bytes[79], 0x10);
}

// State and both audio forms must share the fd owner's sequence and CRC domain.
#[test]
fn bluetooth_physical_output_interleaves_audio_and_state() {
    let mut output = PhysicalOutput::new(Vec::new(), DualSenseBus::Bluetooth);
    let state = neutral_output_report();
    let audio = crate::dualsense_bt::audio_report(14, 7, &[3; 64], None).unwrap();
    let speaker = crate::dualsense_bt::audio_report(15, 8, &[4; 64], Some(&[9; 200])).unwrap();
    for report in [&state, &audio, &audio, &speaker, &state] {
        output.write_report(report).unwrap();
    }
    let mut offset = 0;
    for (sequence, length) in [78, 142, 142, 398, 78].into_iter().enumerate() {
        let packet = &output.writer[offset..offset + length];
        assert_eq!(packet[1], (sequence as u8) << 4);
        assert_eq!(
            &packet[length - 4..],
            &crate::dualsense_bt::crc(0xa2, &packet[..length - 4]).to_le_bytes()
        );
        if matches!(length, 142 | 398) {
            crate::dualsense_bt::validate_audio_report(packet).unwrap();
        }
        offset += length;
    }
    assert_eq!(offset, output.writer.len());
}

#[test]
fn audio_validation_rejects_cable_forged_ids_and_bad_crc_before_writing() {
    let good = crate::dualsense_bt::audio_report(9, 7, &[3; 64], None).unwrap();
    let mut cable = PhysicalOutput::new(Vec::new(), DualSenseBus::Usb);
    assert!(cable.write_report(&good).is_err());
    assert!(cable.writer.is_empty());
    let mut bt = PhysicalOutput::new(Vec::new(), DualSenseBus::Bluetooth);
    let mut bad_crc = good.clone();
    bad_crc[10] ^= 1;
    let mut forged = good.clone();
    forged[0] = 2;
    for report in [bad_crc, forged, good[..141].to_vec()] {
        assert!(bt.write_report(&report).is_err());
    }
    assert!(bt.writer.is_empty());
    bt.write_report(&good).unwrap();
    assert_eq!(bt.writer[1], 0);
}

#[test]
fn short_hid_write_is_never_retried_as_a_second_report() {
    #[derive(Default)]
    struct ShortWriter(Vec<usize>);
    impl Write for ShortWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.push(bytes.len());
            Ok(bytes.len().min(32))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let audio = crate::dualsense_bt::audio_report(0, 0, &[0; 64], None).unwrap();
    for (bus, report, length) in [
        (DualSenseBus::Usb, neutral_output_report(), 48),
        (DualSenseBus::Bluetooth, neutral_output_report(), 78),
        (DualSenseBus::Bluetooth, audio, 142),
    ] {
        let mut output = PhysicalOutput::new(ShortWriter::default(), bus);
        assert!(output.write_report(&report).is_err());
        assert_eq!(output.writer.0, [length]);
        assert_eq!(output.sequence, 0);
    }
}
