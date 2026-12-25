use super::*;
use crate::pads::PadFamily;

/// The seat file Task 4's host writer must produce byte for byte (its test keeps the same string).
pub(crate) const SEAT_FILE_FIXTURE: &str = r#"{"version":1,"seats":[{"slot":0,"phys":"mygs-xb1-0123456789abcdef","family":"xbox"},{"slot":1,"phys":"mygs-ds-02abcdef01234567","family":"dualsense"}]}"#;

#[test]
fn the_shared_fixture_parses_with_myinput_family_names() {
    let seats = SeatFile::parse(SEAT_FILE_FIXTURE).expect("fixture parses");
    assert_eq!(
        seats.seats,
        vec![
            Seat {
                slot: 0,
                phys: "mygs-xb1-0123456789abcdef".into(),
                family: PadFamily::Xbox
            },
            Seat {
                slot: 1,
                phys: "mygs-ds-02abcdef01234567".into(),
                family: PadFamily::DualSense
            },
        ]
    );
}

#[test]
fn every_emulator_kind_maps_to_a_family() {
    for (name, family) in [
        ("dualsense", PadFamily::DualSense),
        ("dualsense_edge", PadFamily::DualSenseEdge),
        ("dualshock4", PadFamily::DualShock4),
        ("xbox", PadFamily::Xbox),
        ("xbox_360", PadFamily::Xbox360),
        ("switch_pro", PadFamily::SwitchPro),
        ("plain", PadFamily::Generic),
    ] {
        let text =
            format!(r#"{{"version":1,"seats":[{{"slot":2,"phys":"p","family":"{name}"}}]}}"#);
        assert_eq!(
            SeatFile::parse(&text).unwrap().seats[0].family,
            family,
            "{name}"
        );
    }
}

#[test]
fn malformed_or_other_version_seat_files_are_none() {
    for text in [
        "",
        "{not json",
        r#"{"version":2,"seats":[]}"#,
        r#"{"seats":[]}"#,
        r#"{"version":1,"seats":[{"slot":0,"phys":"p","family":"steam_deck"}]}"#,
        r#"{"version":1,"seats":[{"slot":300,"phys":"p","family":"xbox"}]}"#,
        r#"{"version":1,"seats":[{"slot":16,"phys":"p","family":"xbox"}]}"#,
    ] {
        assert!(SeatFile::parse(text).is_none(), "{text:?}");
    }
}

#[test]
fn a_missing_seat_file_is_none() {
    let dir = tempfile::tempdir().unwrap();
    assert!(SeatFile::read(&dir.path().join("absent.json")).is_none());
    let path = dir.path().join("seats.json");
    std::fs::write(&path, SEAT_FILE_FIXTURE).unwrap();
    assert_eq!(SeatFile::read(&path).unwrap().seats.len(), 2);
}

#[test]
fn only_a_small_regular_seat_file_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real.json");
    std::fs::write(&real, SEAT_FILE_FIXTURE).unwrap();
    let link = dir.path().join("link.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert!(SeatFile::read(&link).is_none(), "a link is refused");
    assert!(SeatFile::read(dir.path()).is_none(), "a folder is refused");
    let big = dir.path().join("big.json");
    let padded = SEAT_FILE_FIXTURE.replacen('{', &format!("{{{}", " ".repeat(64 * 1024)), 1);
    std::fs::write(&big, padded).unwrap();
    assert!(SeatFile::read(&big).is_none(), "over 64 KiB is refused");
    let top = SEAT_FILE_FIXTURE.replace("\"slot\":1", "\"slot\":15");
    assert_eq!(SeatFile::parse(&top).unwrap().seats[1].slot, 15);
}
