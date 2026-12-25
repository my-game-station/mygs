use super::*;
use std::ffi::CString;

const MANIFEST: &str = include_str!("../../myinput/tests/fixtures/steam_actions/manifest.vdf");
const CONFIG: &str = include_str!("../../myinput/tests/fixtures/steam_actions/config.vdf");

fn game() -> Actions {
    let manifest = parse_manifest(MANIFEST).unwrap();
    let layouts = parse_config(CONFIG, &manifest).unwrap();
    Actions::with_mode(Mode::Game(Box::new(layouts)))
}

fn handle(a: &mut Actions, kind: Kind, name: &str) -> u64 {
    let name = CString::new(name).unwrap();
    a.intern(kind, name.as_ptr())
}

fn pressed(bits: u32) -> ControllerState {
    ControllerState {
        buttons: bits,
        ..ControllerState::default()
    }
}

#[test]
fn get_digital_action_data_reads_mapper() {
    let mut a = game();
    let jump = handle(&mut a, Kind::Digital, "Jump");
    let select = handle(&mut a, Kind::Digital, "Select");
    assert_ne!(jump, 0);
    assert_eq!(a.digital(1, jump, &pressed(1)), (true, true));
    a.new_frame();
    assert_eq!(a.digital(1, jump, &pressed(0)), (false, true));
    // Menu's action is not in the first set, which plays before the game picks one.
    assert_eq!(a.digital(1, select, &pressed(1)), (false, false));
    let throttle = handle(&mut a, Kind::Analog, "Throttle");
    let trigger = ControllerState {
        triggers: [0., 0.5],
        ..ControllerState::default()
    };
    a.new_frame();
    assert_eq!(a.analog(1, throttle, &trigger), Some((10, 0.5, 0., true)));
    // Unpressed, an analog action still reports its mode.
    let look = handle(&mut a, Kind::Analog, "Look");
    assert_eq!(a.analog(1, look, &trigger), Some((4, 0., 0., true)));
    // The digital handle of an analog action's name is not that action.
    let wrong = handle(&mut a, Kind::Digital, "Throttle");
    assert_eq!(a.digital(1, wrong, &trigger), (false, false));
    // Origins come from the layout's bindings.
    assert_eq!(a.controls(1, jump), [Control::SOUTH]);
    assert_eq!(a.controls(1, throttle), [Control::RIGHT_TRIGGER]);
}

#[test]
fn activate_action_set_switches_layout() {
    let mut a = game();
    let (play, menu) = (
        handle(&mut a, Kind::Set, "Play"),
        handle(&mut a, Kind::Set, "Menu"),
    );
    let aim = handle(&mut a, Kind::Set, "Aim");
    let (jump, select, steady) = (
        handle(&mut a, Kind::Digital, "Jump"),
        handle(&mut a, Kind::Digital, "Select"),
        handle(&mut a, Kind::Digital, "Steady"),
    );
    a.activate_set(ALL_CONTROLLERS, menu);
    assert_eq!(a.current_set(1), menu);
    assert_eq!(a.digital(1, select, &pressed(1)), (true, true));
    assert_eq!(a.digital(1, jump, &pressed(1)), (false, false));
    a.activate_set(1, play);
    assert_eq!(a.digital(1, jump, &pressed(1)), (true, true));
    // A layer for every pad is reported on each pad and replaces A.
    a.activate_layer(ALL_CONTROLLERS, aim);
    assert_eq!(a.active_layers(1), [aim]);
    a.new_frame();
    assert_eq!(a.digital(1, steady, &pressed(1)), (true, true));
    assert_eq!(a.digital(1, jump, &pressed(1)), (false, true));
    a.deactivate_layer(ALL_CONTROLLERS, None);
    assert!(a.active_layers(1).is_empty());
    // Every pad follows a later set for every pad.
    a.activate_set(ALL_CONTROLLERS, menu);
    assert_eq!(a.current_set(1), menu);
}

#[test]
fn missing_config_uses_template() {
    let dir = tempfile::tempdir().unwrap();
    let none = load(Some(&dir.path().join("missing.vdf")), None);
    assert!(matches!(none, Mode::Template { loose: true }));
    // A manifest without a usable config: strict template names only.
    let manifest = dir.path().join("manifest.vdf");
    std::fs::write(&manifest, MANIFEST).unwrap();
    let defaults = load(Some(&manifest), None);
    assert!(matches!(defaults, Mode::Template { loose: false }));
    let mut a = Actions::with_mode(defaults);
    let short = handle(&mut a, Kind::Digital, "a");
    let full = handle(&mut a, Kind::Digital, "button_a");
    assert_eq!(a.digital(1, short, &pressed(1)), (false, false));
    assert_eq!(a.digital(1, full, &pressed(1)), (true, true));
    // The manifest's default config beside it.
    std::fs::write(dir.path().join("config.vdf"), CONFIG).unwrap();
    assert!(matches!(load(Some(&manifest), None), Mode::Game(_)));
    // A cached official config wins, and carries its own actions without a manifest.
    let official = dir.path().join("official.vdf");
    let own = CONFIG.replacen(
        "\"group\"",
        &format!(
            "{}\n\t\"group\"",
            &MANIFEST
                [MANIFEST.find("\"actions\"").unwrap()..MANIFEST.find("\"localization\"").unwrap()]
        ),
        1,
    );
    std::fs::write(&official, own).unwrap();
    assert!(matches!(load(None, Some(&official)), Mode::Game(_)));
    // A default config outside the manifest's folder is not read.
    let outside = MANIFEST.replace("\"config.vdf\"", "\"../config.vdf\"");
    std::fs::write(&manifest, outside).unwrap();
    assert!(matches!(load(Some(&manifest), None), Mode::Template { .. }));
}

#[test]
fn an_oversized_layout_file_is_refused_not_cut() {
    let dir = tempfile::tempdir().unwrap();
    let big = dir.path().join("big.vdf");
    let file = std::fs::File::create(&big).unwrap();
    file.set_len(MAX_FILE + 1).unwrap();
    assert!(read(&big).is_none());
    file.set_len(MAX_FILE).unwrap();
    assert!(read(&big).is_some());
}
