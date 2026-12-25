use super::*;
use std::time::{Duration, Instant};

const MANIFEST: &str = include_str!("../tests/fixtures/steam_actions/manifest.vdf");
const CONFIG: &str = include_str!("../tests/fixtures/steam_actions/config.vdf");

fn layouts() -> GameLayouts {
    let manifest = parse_manifest(MANIFEST).unwrap();
    parse_config(CONFIG, &manifest).unwrap()
}

fn map(layout: Layout, input: &ControllerState) -> Mapped {
    let profile = Profile {
        layout,
        ..Profile::default()
    };
    crate::mapping::Mapper::default().apply(&profile, input, Instant::now(), true)
}

fn id(l: &GameLayouts, name: &str, analog: bool) -> u16 {
    l.manifest.action(name, analog).unwrap()
}

#[test]
fn parses_manifest_sets_layers_actions() {
    let m = parse_manifest(MANIFEST).unwrap();
    let names: Vec<_> = m.sets.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Play", "Menu"]);
    assert_eq!(m.layers.len(), 1);
    assert_eq!(m.layers[0].name, "Aim");
    assert_eq!(m.layers[0].parent.as_deref(), Some("Play"));
    let mv = m.def(m.action("Move", true).unwrap()).unwrap();
    assert_eq!(mv.mode, Some(AnalogMode::JoystickMove));
    let look = m.def(m.action("look", true).unwrap()).unwrap();
    assert_eq!(look.mode, Some(AnalogMode::AbsoluteMouse));
    let throttle = m.def(m.action("Throttle", true).unwrap()).unwrap();
    assert_eq!(throttle.mode, Some(AnalogMode::Trigger));
    // One id per name: Pause is in both sets.
    let pause = m.action("Pause", false).unwrap();
    assert!(m.sets[0].actions.contains(&pause) && m.sets[1].actions.contains(&pause));
    assert_eq!(m.actions.iter().filter(|a| a.name == "Pause").count(), 1);
    assert!(m.action("Jump", true).is_none(), "Jump is digital");
    assert_eq!(
        m.configurations,
        [("controller_xboxone".to_owned(), "config.vdf".to_owned())]
    );
}

#[test]
fn config_maps_button_to_digital_action() {
    let l = layouts();
    let play = l.compose(l.manifest.set("Play"), &[]);
    let jump = id(&l, "Jump", false);
    let pressed = ControllerState {
        buttons: 1,
        ..ControllerState::default()
    };
    assert_eq!(
        map(play.clone(), &pressed).game_actions.get(&jump),
        Some(&ActionValue::Digital(true))
    );
    assert_eq!(
        map(play.clone(), &ControllerState::default())
            .game_actions
            .get(&jump),
        None
    );
    // The switches group: Start (button_escape) is Pause.
    let start = ControllerState {
        buttons: 1 << 7,
        ..ControllerState::default()
    };
    let pause = id(&l, "Pause", false);
    assert!(map(play, &start).game_actions.contains_key(&pause));
}

#[test]
fn escape_is_start_and_menu_is_back() {
    for (name, bit) in [("button_escape", 7), ("button_menu", 6)] {
        assert_eq!(
            control_source("switch", name),
            Some(Source::Button { bit }),
            "{name}"
        );
        assert_eq!(button_bit(name), Some(bit), "{name}");
    }
}

#[test]
fn joystick_move_gives_analog_action() {
    let l = layouts();
    let play = l.compose(l.manifest.set("Play"), &[]);
    let input = ControllerState {
        left_stick: [0.5, -0.25],
        ..ControllerState::default()
    };
    assert_eq!(
        map(play, &input).game_actions.get(&id(&l, "Move", true)),
        Some(&ActionValue::Analog {
            x: 0.5,
            y: 0.25,
            mode: AnalogMode::JoystickMove
        })
    );
}

#[test]
fn trigger_mode_gives_analog_trigger() {
    let l = layouts();
    let play = l.compose(l.manifest.set("Play"), &[]);
    let input = ControllerState {
        triggers: [0., 0.75],
        ..ControllerState::default()
    };
    let out = map(play, &input);
    assert_eq!(
        out.game_actions.get(&id(&l, "Throttle", true)),
        Some(&ActionValue::Analog {
            x: 0.75,
            y: 0.,
            mode: AnalogMode::Trigger
        })
    );
    // The trigger's click is past half travel.
    assert!(out.game_actions.contains_key(&id(&l, "Fire", false)));
}

#[test]
fn layer_activation_changes_bindings() {
    let l = layouts();
    let (play, aim) = (l.manifest.set("Play"), l.manifest.layer("Aim").unwrap());
    let a = ControllerState {
        buttons: 1,
        ..ControllerState::default()
    };
    let (jump, steady) = (id(&l, "Jump", false), id(&l, "Steady", false));
    let base = map(l.compose(play, &[]), &a);
    assert!(base.game_actions.contains_key(&jump) && !base.game_actions.contains_key(&steady));
    let layered = map(l.compose(play, &[aim]), &a);
    assert!(layered.game_actions.contains_key(&steady));
    assert!(
        !layered.game_actions.contains_key(&jump),
        "the layer replaces A"
    );
    // The layer keeps the set's other bindings.
    assert!(
        l.compose(play, &[aim])
            .game_analog
            .iter()
            .any(|b| b.action == id(&l, "Move", true))
    );
    let menu = map(l.compose(l.manifest.set("Menu"), &[]), &a);
    assert!(menu.game_actions.contains_key(&id(&l, "Select", false)));
}

#[test]
fn long_press_activator_maps_to_existing_activator() {
    let l = layouts();
    let play = l.compose(l.manifest.set("Play"), &[]);
    let interact = id(&l, "Interact", false);
    let binding = play
        .base
        .bindings
        .iter()
        .find(|b| b.action == Action::GameAction { id: interact })
        .unwrap();
    assert_eq!(binding.source, Source::Button { bit: 2 });
    assert_eq!(binding.activator, Activator::LongPress { ms: 600 });
    // Held past the time, it fires.
    let profile = Profile {
        layout: play,
        ..Profile::default()
    };
    let mut mapper = crate::mapping::Mapper::default();
    let x = ControllerState {
        buttons: 1 << 2,
        ..ControllerState::default()
    };
    let start = Instant::now();
    assert!(
        !mapper
            .apply(&profile, &x, start, true)
            .game_actions
            .contains_key(&interact)
    );
    let later = start + Duration::from_millis(650);
    assert!(
        mapper
            .apply(&profile, &x, later, true)
            .game_actions
            .contains_key(&interact)
    );
}

#[test]
fn unknown_mode_is_skipped_not_fatal() {
    let l = layouts();
    for what in [
        "something_new groups",
        "radial_menu groups",
        "bindings other than game actions",
    ] {
        assert!(
            l.skipped.iter().any(|s| s == what),
            "{what}: {:?}",
            l.skipped
        );
    }
    // The rest of the set still parsed, and every layout is valid for the mapper.
    assert!(!l.sets[0].base.bindings.is_empty());
    for layout in l.sets.iter().chain(&l.layers) {
        Profile {
            layout: layout.clone(),
            ..Profile::default()
        }
        .validate()
        .unwrap();
    }
}

#[test]
fn malformed_text_is_an_error_not_a_panic() {
    for text in [
        "",
        "\"a\"",
        "\"a\" { \"b\"",
        "\"a\" { \"b\" \"unterminated",
        "\"a\" { }",
        &"\"a\" {".repeat(100),
    ] {
        assert!(parse_manifest(text).is_err(), "{text:?}");
    }
    let manifest = parse_manifest(MANIFEST).unwrap();
    assert!(parse_config("\"controller_mappings\" { }", &manifest).is_err());
}

#[test]
fn an_iga_config_carries_its_own_actions() {
    // Older configurations hold the actions block themselves.
    let text = MANIFEST.replace("\"Action Manifest\"", "\"controller_mappings\"");
    let own = parse_manifest(&text).unwrap();
    assert_eq!(own.sets.len(), 2);
}

#[test]
fn chord_activator_needs_the_chord_button() {
    let l = layouts();
    let play = l.compose(l.manifest.set("Play"), &[]);
    let dodge = id(&l, "Dodge", false);
    let binding = play
        .base
        .bindings
        .iter()
        .find(|b| b.action == Action::GameAction { id: dodge })
        .unwrap();
    assert_eq!(binding.source, Source::Button { bit: 1 });
    assert_eq!(binding.activator, Activator::Chord { buttons: 1 << 4 });
    assert!(
        !map(play.clone(), &pressed(1 << 1))
            .game_actions
            .contains_key(&dodge)
    );
    assert!(
        map(play, &pressed(1 << 1 | 1 << 4))
            .game_actions
            .contains_key(&dodge)
    );
}

#[test]
fn gyro_source_is_gyro_to_mouse_while_its_button_is_held() {
    let l = layouts();
    let profile = l.profile(l.manifest.set("Play"), &[]);
    assert_eq!(profile.gyro, GyroMode::Mouse { gain: GYRO_GAIN });
    assert_eq!(profile.layout.gyro_enable, GyroEnable::Button { bit: 5 });
    let look = id(&l, "Look", true);
    let turning = |buttons| ControllerState {
        buttons,
        gyro: Some([0., 1., 0.]),
        ..ControllerState::default()
    };
    let mut mapper = crate::mapping::Mapper::default();
    let start = Instant::now();
    mapper.apply(&profile, &turning(1 << 5), start, true);
    let held = mapper.apply(
        &profile,
        &turning(1 << 5),
        start + Duration::from_millis(16),
        true,
    );
    let Some(&ActionValue::Analog { x, mode, .. }) = held.game_actions.get(&look) else {
        panic!("no Look value");
    };
    assert_eq!(mode, AnalogMode::AbsoluteMouse);
    assert!(x != 0., "the gyro turned the camera");
    let released = mapper.apply(
        &profile,
        &turning(0),
        start + Duration::from_millis(32),
        true,
    );
    assert_eq!(
        released.game_actions.get(&look),
        Some(&ActionValue::Analog {
            x: 0.,
            y: 0.,
            mode: AnalogMode::AbsoluteMouse
        })
    );
    // A set without a gyro group keeps motion as it is.
    assert_eq!(
        l.profile(l.manifest.set("Menu"), &[]).gyro,
        GyroMode::Motion
    );
}

#[test]
fn a_file_cut_inside_a_block_is_an_error_and_a_bom_is_ignored() {
    let cut = &MANIFEST[..MANIFEST.rfind('}').unwrap()];
    assert!(parse_manifest(cut).is_err());
    assert!(parse_manifest(&format!("\u{feff}{MANIFEST}")).is_ok());
}

fn pressed(buttons: u32) -> ControllerState {
    ControllerState {
        buttons,
        ..ControllerState::default()
    }
}
