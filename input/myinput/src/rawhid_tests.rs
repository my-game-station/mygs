use super::*;
use std::{collections::VecDeque, io, time::Instant};

fn physical_bus(sys: &Path, uevent: &str) -> Result<DualSenseBus> {
    Ok(physical_pad(sys, uevent)?.2)
}

const BT_INPUT: &[u8] = include_bytes!("../tests/fixtures/dualsense/bt-input-00.bin");

fn recorded_features(bluetooth: bool) -> BTreeMap<u8, Vec<u8>> {
    let reports: [&[u8]; 3] = if bluetooth {
        [
            include_bytes!("../tests/fixtures/dualsense/bt-feature-05.bin"),
            include_bytes!("../tests/fixtures/dualsense/bt-feature-09.bin"),
            include_bytes!("../tests/fixtures/dualsense/bt-feature-20.bin"),
        ]
    } else {
        [
            include_bytes!("../tests/fixtures/dualsense/usb-feature-05.bin"),
            include_bytes!("../tests/fixtures/dualsense/usb-feature-09.bin"),
            include_bytes!("../tests/fixtures/dualsense/usb-feature-20.bin"),
        ]
    };
    reports.into_iter().map(|r| (r[0], r.to_vec())).collect()
}

#[test]
fn bluetooth_offer_is_the_recorded_cable_controller() {
    let dualsense = raw_family::family(0x054c, 0x0ce6).unwrap();
    let usb = offer_from_physical(
        "ab".repeat(32),
        (dualsense, 0x0ce6, DualSenseBus::Usb),
        0x100,
        include_bytes!("../tests/fixtures/dualsense/usb-descriptor.bin").to_vec(),
        recorded_features(false),
        None,
    )
    .unwrap();
    let bt = offer_from_physical(
        "cd".repeat(32),
        (dualsense, 0x0ce6, DualSenseBus::Bluetooth),
        0,
        include_bytes!("../tests/fixtures/dualsense/bt-descriptor.bin").to_vec(),
        recorded_features(true),
        None,
    )
    .unwrap();
    assert_eq!(bt.usb_version, 0x100);
    assert_eq!(bt.descriptor, usb.descriptor);
    assert_eq!(bt.features, usb.features);
    assert_eq!(&bt.features[&9][1..7], &usb.features[&9][1..7]);
    assert_eq!(
        bt.identity_fingerprint().unwrap(),
        usb.identity_fingerprint().unwrap()
    );
}

#[test]
fn physical_bus_accepts_usb_and_bluetooth_but_refuses_virtual_or_other_hid() {
    let physical = Path::new("/sys/devices/pci0000:00/physical-controller");
    assert_eq!(
        physical_bus(
            physical,
            "DRIVER=playstation\nHID_ID=0003:0000054C:00000CE6\n"
        )
        .unwrap(),
        DualSenseBus::Usb
    );
    assert_eq!(
        physical_bus(physical, "HID_ID=0005:0000054c:00000ce6\n").unwrap(),
        DualSenseBus::Bluetooth
    );
    for bus in ["0003", "0005"] {
        assert!(
            physical_bus(
                Path::new("/sys/devices/virtual/misc/uhid/0005:054C:0CE6.0001"),
                &format!("HID_ID={bus}:0000054C:00000CE6\n")
            )
            .is_err()
        );
    }
    for id in [
        "0004:0000054C:00000CE6",
        "0005:0000054C:00000DF3",
        "0003:00001234:00000CE6",
    ] {
        assert!(physical_bus(physical, &format!("HID_ID={id}\n")).is_err());
    }
    // Every family of the table, by its own identity.
    for (id, product) in [
        ("0003:0000054C:00000DF2", 0x0df2),
        ("0005:0000054C:00000DF2", 0x0df2),
        ("0003:0000054C:000005C4", 0x05c4),
        ("0005:0000054C:000009CC", 0x09cc),
    ] {
        let (family, found, _) = physical_pad(physical, &format!("HID_ID={id}\n")).unwrap();
        assert_eq!(found, product);
        assert!(family.products.contains(&product));
    }
}

// One read consumes one complete packet, as hidraw does. In particular a 78-byte
// packet must never be split into a fake 64-byte read plus a 14-byte report.
#[derive(Default)]
struct Packets(VecDeque<Vec<u8>>);
impl Read for Packets {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let Some(packet) = self.0.pop_front() else {
            return Err(io::ErrorKind::WouldBlock.into());
        };
        let count = packet.len().min(buffer.len());
        buffer[..count].copy_from_slice(&packet[..count]);
        Ok(count)
    }
}
fn queue(packets: Vec<Vec<u8>>) -> UsbInputQueue<Packets> {
    UsbInputQueue::for_bus(Packets(packets.into()), DualSenseBus::Bluetooth)
}

#[test]
fn bluetooth_queue_converts_reports_drops_and_counts_invalid_packets() {
    let mut corrupt = BT_INPUT.to_vec();
    corrupt[20] ^= 1;
    let mut oversized = BT_INPUT.to_vec();
    oversized.push(0);
    let mut queue = queue(vec![corrupt, vec![1; 10], oversized, BT_INPUT.to_vec()]);
    let input = queue.latest().unwrap().unwrap();
    assert_eq!(input.len(), 64);
    assert_eq!(input[0], 1);
    assert_eq!(&input[1..], &BT_INPUT[2..65]);
    assert_eq!(queue.invalid_reports(), 3);
    assert!(queue.latest().unwrap().is_none());
}

#[test]
fn bluetooth_invalid_run_reports_lost_link_at_one_second_without_sleeping() {
    let start = Instant::now();
    let mut queue = queue(vec![vec![1; 10]]);
    assert!(queue.latest_with_clock(|| start).unwrap().is_none());
    queue.reader.0.push_back(vec![1; 10]);
    assert!(
        queue
            .latest_with_clock(|| start + Duration::from_millis(999))
            .unwrap()
            .is_none()
    );
    queue.reader.0.push_back(vec![1; 10]);
    let error = queue
        .latest_with_clock(|| start + Duration::from_secs(1))
        .unwrap_err();
    assert!(error.to_string().contains("lost link"));
    assert_eq!(queue.invalid_reports(), 3);
}

#[test]
fn valid_bluetooth_input_resets_the_invalid_run() {
    let start = Instant::now();
    let mut queue = queue(vec![vec![1; 10]]);
    assert!(queue.latest_with_clock(|| start).unwrap().is_none());
    queue.reader.0.push_back(BT_INPUT.to_vec());
    assert!(
        queue
            .latest_with_clock(|| start + Duration::from_millis(900))
            .unwrap()
            .is_some()
    );
    queue.reader.0.push_back(vec![1; 10]);
    assert!(
        queue
            .latest_with_clock(|| start + Duration::from_millis(1000))
            .unwrap()
            .is_none()
    );
    queue.reader.0.push_back(vec![1; 10]);
    assert!(
        queue
            .latest_with_clock(|| start + Duration::from_millis(1999))
            .unwrap()
            .is_none()
    );
    assert!(
        queue
            .latest_with_clock(|| start + Duration::from_millis(2000))
            .is_err()
    );
    assert_eq!(queue.invalid_reports(), 3);
}

#[test]
fn bluetooth_saturation_and_attachment_discard_keep_usb_queue_semantics() {
    let mut queue = queue(vec![BT_INPUT.to_vec(); MAX_USB_INPUT_DRAIN + 3]);
    assert!(queue.latest().unwrap().is_none());
    assert!(queue.latest().unwrap().is_none());
    queue.reader.0.push_back(BT_INPUT.to_vec());
    queue.discard_pending().unwrap();
    assert!(queue.latest().unwrap().is_none());
    queue.reader.0.push_back(BT_INPUT.to_vec());
    assert!(queue.latest().unwrap().is_some());
}

#[test]
fn input_latency_raw_queue_keeps_the_latest_valid_read_time() {
    let mut bad = BT_INPUT.to_vec();
    bad[20] ^= 1;
    let mut queue = queue(vec![BT_INPUT.to_vec(), BT_INPUT.to_vec(), bad]);
    let start = Instant::now();
    let mut calls = 0;
    let (_, read_at) = queue
        .latest_with_clock(|| {
            calls += 1;
            start + Duration::from_millis(calls)
        })
        .unwrap()
        .unwrap();
    assert_eq!(read_at, start + Duration::from_millis(2));
    assert!(queue.latest_with_clock(|| start).unwrap().is_none());
}

#[test]
fn the_guard_takes_family_and_bus_from_the_verified_pad_only() {
    let offer = crate::virtual_dualsense::synthetic_offer("ab".repeat(32), [1, 2, 3, 4, 5, 6]);
    let expected = offer.identity_fingerprint().unwrap();
    let dualsense = crate::raw_family::family(0x054c, 0x0ce6).unwrap();
    let ds4 = crate::raw_family::family(0x054c, 0x09cc).unwrap();
    let usb = DualSenseBus::Usb;
    assert_eq!(
        verified_pad(&expected, &offer, usb, (dualsense, usb)).unwrap(),
        (dualsense, usb)
    );
    // Another pad of the same family (another address) replaced the node: refused.
    let other = crate::virtual_dualsense::synthetic_offer("ab".repeat(32), [9, 2, 3, 4, 5, 6]);
    assert!(verified_pad(&expected, &other, usb, (dualsense, usb)).is_err());
    // Sysfs read before the open named another family or bus: refused.
    assert!(verified_pad(&expected, &offer, usb, (ds4, usb)).is_err());
    assert!(verified_pad(&expected, &offer, usb, (dualsense, DualSenseBus::Bluetooth)).is_err());
}
