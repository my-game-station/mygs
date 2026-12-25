use super::*;
use crate::seats::SeatFile;
use std::{fs, path::Path, time::Duration};

/// One input device in a fixture sysfs and /dev: `root/sys/class/input/event<n>/device/`
/// with name, phys and uniq, `root/dev/input/event<n>` holding `events`, and an optional
/// hidraw sibling on the same HID device.
fn device(root: &Path, n: u32, name: &str, phys: &str, hidraw: Option<u32>, events: &[u8]) {
    let input = root.join(format!("sys/class/input/event{n}/device"));
    fs::create_dir_all(&input).unwrap();
    fs::write(input.join("name"), format!("{name}\n")).unwrap();
    fs::write(input.join("phys"), format!("{phys}\n")).unwrap();
    fs::write(input.join("uniq"), "\n").unwrap();
    if let Some(h) = hidraw {
        fs::create_dir_all(input.join(format!("device/hidraw/hidraw{h}"))).unwrap();
        fs::write(root.join(format!("dev/hidraw{h}")), b"").unwrap();
    }
    fs::create_dir_all(root.join("dev/input")).unwrap();
    fs::write(root.join(format!("dev/input/event{n}")), events).unwrap();
}

fn remove(root: &Path, n: u32) {
    fs::remove_dir_all(root.join(format!("sys/class/input/event{n}"))).unwrap();
    fs::remove_file(root.join(format!("dev/input/event{n}"))).unwrap();
}

fn tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("sys/class/input")).unwrap();
    fs::create_dir_all(dir.path().join("dev/input")).unwrap();
    dir
}

const DS: &str = "MyGS Remote DualSense USB";
const XBOX: &str = "MyGS Remote Xbox Controller";
const SWITCH: &str = "MyGS Remote Nintendo Switch Pro Controller";

fn by_slot(pads: &Pads) -> Vec<(u8, PadFamily, String)> {
    let mut list: Vec<_> = pads
        .list()
        .map(|p| {
            (
                p.slot,
                p.family,
                p.event.file_name().unwrap().to_string_lossy().into_owned(),
            )
        })
        .collect();
    list.sort();
    list
}

#[test]
fn finds_only_mygs_remote_pads() {
    let root = tree();
    let r = root.path();
    device(
        r,
        3,
        "Sony Interactive Entertainment DualSense Wireless Controller",
        "usb-0000:00:14.0-1/input0",
        Some(0),
        b"",
    );
    device(
        r,
        4,
        "Sony Interactive Entertainment DualSense Wireless Controller Motion Sensors",
        "usb-0000:00:14.0-1/input0",
        None,
        b"",
    );
    device(r, 5, DS, "mygs-ds-02abcdef01234567", Some(1), b"");
    device(
        r,
        6,
        &format!("{DS} Motion Sensors"),
        "mygs-ds-02abcdef01234567",
        None,
        b"",
    );
    device(
        r,
        7,
        &format!("{DS} Touchpad"),
        "mygs-ds-02abcdef01234567",
        None,
        b"",
    );
    device(r, 8, XBOX, "mygs-xb1-0123456789abcdef", Some(2), b"");
    device(r, 9, "MyGS Remote Keyboard", "", None, b"");
    let pads = Pads::scan(r, None);
    assert_eq!(
        by_slot(&pads),
        vec![
            (0, PadFamily::Xbox, "event8".into()),
            (1, PadFamily::DualSense, "event5".into()),
        ]
    );
}

#[test]
fn slots_follow_the_seat_file() {
    let root = tree();
    let r = root.path();
    device(r, 5, DS, "mygs-ds-02abcdef01234567", None, b"");
    device(r, 8, XBOX, "mygs-xb1-0123456789abcdef", None, b"");
    device(r, 9, "MyGS Remote Gamepad", "", None, b"");
    let seats = SeatFile::parse(
        r#"{"version":1,"seats":[{"slot":0,"phys":"mygs-ds-02abcdef01234567","family":"dualsense_edge"},{"slot":2,"phys":"mygs-xb1-0123456789abcdef","family":"xbox"},{"slot":1,"phys":"mygs-gone","family":"xbox"}]}"#,
    )
    .unwrap();
    let pads = Pads::scan(r, Some(&seats));
    assert_eq!(
        by_slot(&pads),
        vec![
            (0, PadFamily::DualSenseEdge, "event5".into()),
            // A pad with no seat takes the lowest free slot; a stale seat holds none.
            (1, PadFamily::Generic, "event9".into()),
            (2, PadFamily::Xbox, "event8".into()),
        ]
    );
}

#[test]
fn no_seat_file_orders_by_creation_index() {
    let root = tree();
    let r = root.path();
    device(r, 5, DS, "mygs-ds-03abcdef01234567", None, b"");
    device(r, 9, XBOX, "mygs-xb2-0123456789abcdef", None, b"");
    device(
        r,
        12,
        "MyGS Remote DualShock 4 USB",
        "mygs-ds4-01abcdef01234567",
        None,
        b"",
    );
    device(r, 2, "MyGS Remote X-Box 360 pad", "", None, b"");
    device(
        r,
        3,
        "MyGS Remote Nintendo Switch Pro Controller",
        "mygs-sw-0aabcdef01234567",
        None,
        b"",
    );
    let pads = Pads::scan(r, None);
    assert_eq!(
        by_slot(&pads),
        vec![
            (0, PadFamily::DualShock4, "event12".into()),
            (1, PadFamily::Xbox, "event9".into()),
            (2, PadFamily::DualSense, "event5".into()),
            (3, PadFamily::SwitchPro, "event3".into()),
            // No index in its names: after every indexed pad.
            (4, PadFamily::Xbox360, "event2".into()),
        ]
    );
}

#[test]
fn malformed_seat_file_is_ignored_not_fatal() {
    let root = tree();
    let r = root.path();
    device(r, 5, DS, "mygs-ds-03abcdef01234567", None, b"");
    device(r, 9, XBOX, "mygs-xb2-0123456789abcdef", None, b"");
    let path = r.join("seats.json");
    fs::write(&path, "{\"version\":1,\"seats\":[{\"slot\":").unwrap();
    let seats = SeatFile::read(&path);
    assert!(seats.is_none());
    let pads = Pads::scan(r, seats.as_ref());
    assert_eq!(
        by_slot(&pads),
        vec![
            (0, PadFamily::Xbox, "event9".into()),
            (1, PadFamily::DualSense, "event5".into())
        ]
    );
}

#[test]
fn motion_node_is_paired_by_phys() {
    let root = tree();
    let r = root.path();
    device(r, 5, DS, "mygs-ds-01abcdef01234567", Some(4), b"");
    device(r, 6, DS, "mygs-ds-02abcdef01234567", Some(7), b"");
    device(
        r,
        10,
        &format!("{DS} Motion Sensors"),
        "mygs-ds-02abcdef01234567",
        None,
        b"",
    );
    device(
        r,
        11,
        &format!("{DS} Motion Sensors"),
        "mygs-ds-01abcdef01234567",
        None,
        b"",
    );
    device(
        r,
        12,
        "MyGS Remote Nintendo Switch Pro Controller",
        "mygs-sw-03abcdef01234567",
        None,
        b"",
    );
    device(
        r,
        13,
        "MyGS Remote Nintendo Switch Pro Controller (IMU)",
        "mygs-sw-03abcdef01234567",
        None,
        b"",
    );
    device(r, 14, "MyGS Remote Gamepad", "", None, b"");
    let pads = Pads::scan(r, None);
    let mut list: Vec<_> = pads.list().collect();
    list.sort_by_key(|p| p.slot);
    let names =
        |p: Option<&PathBuf>| p.map(|p| p.file_name().unwrap().to_string_lossy().into_owned());
    assert_eq!(list.len(), 4);
    assert_eq!(names(Some(&list[0].event)).as_deref(), Some("event5"));
    assert_eq!(names(list[0].motion.as_ref()).as_deref(), Some("event11"));
    assert_eq!(list[0].hidraw, Some(r.join("dev/hidraw4")));
    assert_eq!(names(list[1].motion.as_ref()).as_deref(), Some("event10"));
    assert_eq!(list[1].hidraw, Some(r.join("dev/hidraw7")));
    assert_eq!(names(list[2].motion.as_ref()).as_deref(), Some("event13"));
    // A uinput pad has no phys, so no motion node pairs with it.
    assert_eq!(list[3].motion, None);
    assert_eq!(list[3].hidraw, None);
}

#[test]
fn a_pad_added_later_raises_connected() {
    let root = tree();
    let r = root.path();
    let mut pads = Pads::scan(r, None);
    assert_eq!(pads.list().count(), 0);
    assert!(pads.poll().is_empty());
    device(r, 5, DS, "mygs-ds-01abcdef01234567", None, b"");
    let events = pads.poll();
    let [PadEvent::Connected(first)] = events[..] else {
        panic!("{events:?}")
    };
    assert_eq!(pads.list().next().unwrap().id, first);
    assert!(pads.poll().is_empty(), "no change, no event");
    remove(r, 5);
    assert_eq!(pads.poll(), vec![PadEvent::Disconnected(first)]);
    assert!(pads.state(first).is_none());
    device(r, 5, DS, "mygs-ds-01abcdef01234567", None, b"");
    let events = pads.poll();
    let [PadEvent::Connected(second)] = events[..] else {
        panic!("{events:?}")
    };
    assert_ne!(first, second, "a handle is never reused");
}

fn record(kind: u16, code: u16, value: i32) -> [u8; 24] {
    let mut bytes = [0; 24];
    bytes[16..18].copy_from_slice(&kind.to_ne_bytes());
    bytes[18..20].copy_from_slice(&code.to_ne_bytes());
    bytes[20..24].copy_from_slice(&value.to_ne_bytes());
    bytes
}

fn wait_for(pads: &Pads, id: PadId, done: impl Fn(&ControllerState) -> bool) -> ControllerState {
    for _ in 0..200 {
        if let Some(state) = pads.state(id).filter(|s| done(s)) {
            return state;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("state never arrived: {:?}", pads.state(id));
}

#[test]
fn evdev_events_build_state() {
    let root = tree();
    let r = root.path();
    let stream: Vec<u8> = [
        record(EV_KEY, 304, 1),   // BTN_SOUTH
        record(EV_ABS, 0, 32767), // ABS_X, full right
        record(EV_ABS, 5, 255),   // ABS_RZ, right trigger full
        record(EV_ABS, 0x10, -1), // ABS_HAT0X
        record(EV_SYN, 0, 0),
    ]
    .concat();
    device(r, 5, XBOX, "mygs-xb1-0123456789abcdef", None, &stream);
    let pads = Pads::scan(r, None);
    let id = pads.list().next().unwrap().id;
    let state = wait_for(&pads, id, |s| s.buttons != 0);
    assert_eq!(state.buttons & 1, 1);
    assert!(
        (state.left_stick[0] - 1.0).abs() < 1e-4,
        "{:?}",
        state.left_stick
    );
    assert!((state.triggers[1] - 1.0).abs() < 1e-4);
    assert_eq!(state.dpad, [-1, 0]);
}

#[test]
fn playstation_face_buttons_follow_canonical_bits_and_motion_is_read() {
    let root = tree();
    let r = root.path();
    // hid_playstation reports Square as BTN_WEST (308): canonical bit 2.
    let pad: Vec<u8> = [record(EV_KEY, 308, 1), record(EV_SYN, 0, 0)].concat();
    let motion: Vec<u8> = [
        record(EV_ABS, 1, 8192), // ABS_Y: 1 g at the fallback resolution
        record(EV_ABS, 3, 1024), // ABS_RX: 1 degree per second
        record(EV_MSC, 5, 1500), // MSC_TIMESTAMP, microseconds
        record(EV_SYN, 0, 0),
    ]
    .concat();
    device(r, 5, DS, "mygs-ds-01abcdef01234567", None, &pad);
    device(
        r,
        6,
        &format!("{DS} Motion Sensors"),
        "mygs-ds-01abcdef01234567",
        None,
        &motion,
    );
    let pads = Pads::scan(r, None);
    let id = pads.list().next().unwrap().id;
    let state = wait_for(&pads, id, |s| s.buttons != 0 && s.gyro.is_some());
    assert_eq!(state.buttons, 1 << 2);
    let gyro = state.gyro.unwrap();
    assert!((gyro[0] - 1f32.to_radians()).abs() < 1e-5, "{gyro:?}");
    let accel = state.acceleration.unwrap();
    assert!((accel[1] - 9.80665).abs() < 1e-3, "{accel:?}");
    assert_eq!(state.motion_timestamp_ns, Some(1_500_000));
}

#[test]
fn switch_pro_face_buttons_follow_canonical_bits() {
    // hid-nintendo reports Y as BTN_WEST (308) and X as BTN_NORTH (307).
    for (key, bit) in [(308, 2), (307, 3)] {
        let root = tree();
        let r = root.path();
        let stream: Vec<u8> = [record(EV_KEY, key, 1), record(EV_SYN, 0, 0)].concat();
        device(r, 5, SWITCH, "mygs-sw-01abcdef01234567", None, &stream);
        let pads = Pads::scan(r, None);
        let id = pads.list().next().unwrap().id;
        let state = wait_for(&pads, id, |s| s.buttons != 0);
        assert_eq!(state.buttons, 1 << bit, "key {key}");
    }
}

#[test]
fn a_trigger_without_an_axis_follows_its_key() {
    let root = tree();
    let r = root.path();
    // BTN_TR2 (ZR) pressed; ABS_X marks the frame.
    let stream: Vec<u8> = [
        record(EV_KEY, 313, 1),
        record(EV_ABS, 0, 32767),
        record(EV_SYN, 0, 0),
    ]
    .concat();
    device(r, 5, SWITCH, "mygs-sw-01abcdef01234567", None, &stream);
    let pads = Pads::scan(r, None);
    let id = pads.list().next().unwrap().id;
    let state = wait_for(&pads, id, |s| s.left_stick[0] > 0.9);
    assert_eq!((state.buttons, state.triggers), (1 << 12, [0., 1.]));

    let node = File::open(r.join("dev/input/event5")).unwrap();
    let mut decoder = Decoder::new(&node, None, PadFamily::SwitchPro);
    let mut state = ControllerState::default();
    decoder.pad(EV_KEY, 312, 1, &mut state);
    assert_eq!(state.triggers, [1., 0.]);
    decoder.pad(EV_KEY, 312, 0, &mut state);
    assert_eq!(state.triggers, [0., 0.]);
    // Held when the pad is opened.
    state.buttons = 1 << 11;
    decoder.initial(&node, &mut state);
    assert_eq!(state.triggers, [1., 0.]);
    // A pad with trigger axes keeps their values, whatever its trigger keys say.
    decoder.digital_triggers = [false; 2];
    state.triggers = [0.25, 0.5];
    decoder.pad(EV_KEY, 313, 1, &mut state);
    decoder.initial(&node, &mut state);
    assert_eq!(state.triggers, [0.25, 0.5]);
}

#[test]
fn dropped_events_never_leave_a_button_held() {
    let root = tree();
    let r = root.path();
    let stream: Vec<u8> = [
        record(EV_KEY, 304, 1),
        record(EV_KEY, 313, 1),
        record(EV_ABS, 0, 32767),
        record(EV_SYN, 0, 0),
        record(EV_SYN, 3, 0), // SYN_DROPPED: both releases are lost
        record(EV_KEY, 305, 1),
        record(EV_ABS, 0, -32767),
        record(EV_SYN, 0, 0),
    ]
    .concat();
    device(r, 5, SWITCH, "mygs-sw-01abcdef01234567", None, &stream);
    let pads = Pads::scan(r, None);
    let id = pads.list().next().unwrap().id;
    // The fixture node answers no state request, so nothing is held after the resync.
    let state = wait_for(&pads, id, |s| s.left_stick[0] > 0.9 && s.buttons == 0);
    assert_eq!(state.triggers, [0., 0.]);
}

#[test]
fn events_after_a_resync_count_again() {
    let root = tree();
    let r = root.path();
    // The dropped span ends in the first read of 64 records; the press is in the next.
    let mut stream: Vec<u8> = record(EV_SYN, 3, 0).to_vec();
    for _ in 0..63 {
        stream.extend(record(EV_SYN, 0, 0));
    }
    stream.extend(record(EV_KEY, 304, 1));
    stream.extend(record(EV_SYN, 0, 0));
    device(r, 5, XBOX, "mygs-xb1-0123456789abcdef", None, &stream);
    let pads = Pads::scan(r, None);
    let id = pads.list().next().unwrap().id;
    assert_eq!(wait_for(&pads, id, |s| s.buttons != 0).buttons, 1);
}

#[test]
fn light_writes_the_pads_own_output_report() {
    let root = tree();
    let r = root.path();
    device(r, 5, DS, "mygs-ds-01abcdef01234567", Some(1), b"");
    device(
        r,
        6,
        "MyGS Remote DualShock 4 USB",
        "mygs-ds4-02abcdef01234567",
        Some(2),
        b"",
    );
    device(r, 7, XBOX, "mygs-xb3-0123456789abcdef", Some(3), b"");
    let pads = Pads::scan(r, None);
    for pad in pads.list() {
        pads.light(pad.id, [1, 2, 3]);
        pads.light(pad.id, [1, 2, 3]); // unchanged: not written again
    }
    let ds = fs::read(r.join("dev/hidraw1")).unwrap();
    assert_eq!(
        (ds.len(), ds[0], ds[2] & 4, &ds[45..48]),
        (48, 2, 4, &[1, 2, 3][..])
    );
    let ds4 = fs::read(r.join("dev/hidraw2")).unwrap();
    assert_eq!(
        (ds4.len(), &ds4[..9]),
        (32, &[5, 2, 0, 0, 0, 0, 1, 2, 3][..])
    );
    let ds_id = pads
        .list()
        .find(|p| p.family == PadFamily::DualSense)
        .unwrap()
        .id;
    pads.light(ds_id, [4, 5, 6]);
    let ds = fs::read(r.join("dev/hidraw1")).unwrap();
    assert_eq!(
        (ds.len(), &ds[93..96]),
        (96, &[4, 5, 6][..]),
        "the held node takes the new colour"
    );
    assert!(
        fs::read(r.join("dev/hidraw3")).unwrap().is_empty(),
        "an Xbox pad has no light bar"
    );
}

#[test]
fn rumble_on_a_node_without_force_feedback_or_a_gone_pad_is_quiet() {
    let root = tree();
    let r = root.path();
    device(r, 5, XBOX, "mygs-xb1-0123456789abcdef", None, b"");
    let pads = Pads::scan(r, None);
    let id = pads.list().next().unwrap().id;
    pads.rumble(id, 0xffff, 0x8000);
    pads.rumble(PadId(999), 1, 1);
    pads.light(PadId(999), [1, 1, 1]);
    assert!(fs::read(r.join("dev/input/event5")).unwrap().is_empty());
}

#[test]
fn a_rewritten_seat_file_reseats_the_pads() {
    let root = tree();
    let r = root.path();
    device(r, 5, DS, "mygs-ds-02abcdef01234567", None, b"");
    device(r, 8, XBOX, "mygs-xb1-0123456789abcdef", None, b"");
    let seats = r.join("run/seats.json");
    fs::create_dir_all(seats.parent().unwrap()).unwrap();
    fs::write(&seats, crate::seats::tests::SEAT_FILE_FIXTURE).unwrap();
    let mut pads = Pads::scan(r, None);
    pads.follow_seats(seats.clone());
    assert_eq!(by_slot(&pads)[0].2, "event8");
    let swapped = crate::seats::tests::SEAT_FILE_FIXTURE.replace("\"slot\":0", "\"slot\":9");
    fs::write(&seats, swapped).unwrap();
    assert!(pads.poll().is_empty(), "reseating is not a connect");
    assert_eq!(
        by_slot(&pads),
        vec![
            (1, PadFamily::DualSense, "event5".into()),
            (9, PadFamily::Xbox, "event8".into())
        ]
    );
}

#[test]
fn a_motion_node_readable_only_later_still_gives_motion() {
    use std::os::unix::fs::PermissionsExt;
    let root = tree();
    let r = root.path();
    let pad: Vec<u8> = [record(EV_KEY, 304, 1), record(EV_SYN, 0, 0)].concat();
    let motion: Vec<u8> = [record(EV_ABS, 3, 1024), record(EV_SYN, 0, 0)].concat();
    device(r, 5, DS, "mygs-ds-01abcdef01234567", None, &pad);
    device(
        r,
        6,
        &format!("{DS} Motion Sensors"),
        "mygs-ds-01abcdef01234567",
        None,
        &motion,
    );
    let sensors = r.join("dev/input/event6");
    fs::set_permissions(&sensors, fs::Permissions::from_mode(0o000)).unwrap();
    if File::open(&sensors).is_ok() {
        return; // running as root: modes do not stop the open
    }
    let mut pads = Pads::scan(r, None);
    let id = pads.list().next().unwrap().id;
    assert_eq!(
        pads.list().next().unwrap().motion,
        None,
        "not opened, not claimed"
    );
    assert!(pads.poll().is_empty());
    fs::set_permissions(&sensors, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(pads.poll().is_empty(), "the same pad, not a new one");
    assert_eq!(pads.list().next().unwrap().motion, Some(sensors));
    let state = wait_for(&pads, id, |s| s.gyro.is_some());
    assert!((state.gyro.unwrap()[0] - 1f32.to_radians()).abs() < 1e-5);
}

#[test]
fn a_missing_seat_folder_keeps_the_device_watch_and_retries_once_a_second() {
    let root = tree();
    let r = root.path();
    let mut pads = Pads::scan(r, None);
    pads.follow_seats(r.join("missing/seats.json"));
    let start = std::time::Instant::now();
    // `/dev/input` is still watched: a new pad shows at once.
    device(r, 8, XBOX, "mygs-xb1-0123456789abcdef", None, b"");
    assert_eq!(pads.poll_at(start).len(), 1);
    // Nothing changed and the retry is not due: no rescan, however often the game polls.
    fs::create_dir_all(r.join("missing")).unwrap();
    let seats = crate::seats::tests::SEAT_FILE_FIXTURE.replace("\"slot\":0", "\"slot\":7");
    fs::write(r.join("missing/seats.json"), &seats).unwrap();
    assert!(pads.poll_at(start).is_empty());
    assert_eq!(
        by_slot(&pads)[0].0,
        0,
        "the seat file is not read before the retry"
    );
    // The retry a second later watches the folder and reads the seat file.
    assert!(
        pads.poll_at(start + std::time::Duration::from_millis(1100))
            .is_empty()
    );
    assert_eq!(
        by_slot(&pads)[0].0,
        7,
        "the seat file was read on the retry"
    );
    // Watched now: a rewrite reseats at once.
    fs::write(
        r.join("missing/seats.json"),
        seats.replace("\"slot\":7", "\"slot\":3"),
    )
    .unwrap();
    pads.poll_at(start + std::time::Duration::from_millis(1200));
    assert_eq!(by_slot(&pads)[0].0, 3);
}
