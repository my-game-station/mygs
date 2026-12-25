use super::*;

#[test]
fn keyboard_template_maps_wasd_clicks_and_mouse_look() {
    let profile = Profile::keyboard_and_mouse();
    profile.validate().unwrap();
    let now = Instant::now();
    let mut mapper = Mapper::default();
    let input = ControllerState {
        left_stick: [-1., -1.],
        right_stick: [1., 0.],
        triggers: [0., 1.],
        ..Default::default()
    };
    mapper.apply(&profile, &input, now, true);
    let mapped = mapper.apply(&profile, &input, now + Duration::from_millis(20), false);
    assert_eq!(mapped.keys, [17, 30].into());
    assert_eq!(mapped.mouse_buttons, 1);
    assert_eq!(mapped.mouse_delta, [30, 0]);
    assert_eq!(mapped.controller, ControllerState::default());
}

#[test]
fn gyro_uses_rate_gating_and_stillness_bias() {
    let mut profile = Profile {
        gyro: GyroMode::Mouse { gain: 2. },
        ..Default::default()
    };
    profile.layout.gyro_enable = GyroEnable::RightStickTouch;
    profile.layout.mouse_units_per_degree = Some(10.);
    let now = Instant::now();
    let mut mapper = Mapper::default();
    let mut state = ControllerState {
        gyro: Some([0., 0.02, 0.]),
        ..Default::default()
    };
    for i in 0..=100 {
        let out = mapper.apply(&profile, &state, now + Duration::from_millis(i * 20), true);
        assert_eq!(out.mouse_delta, [0, 0]);
    }
    state.right_stick_touched = true;
    state.gyro = Some([0., 50f32.to_radians() + 0.02, 0.]);
    let out = mapper.apply(&profile, &state, now + Duration::from_millis(2050), true);
    assert!((49..=50).contains(&out.mouse_delta[0]));
    assert_eq!(out.controller.gyro, None);
    profile.layout.gyro_enable = GyroEnable::Button { bit: 2 };
    assert_eq!(
        mapper
            .apply(&profile, &state, now + Duration::from_millis(2100), true)
            .mouse_delta,
        [0, 0]
    );
    state.buttons = 4;
    assert!(
        mapper
            .apply(&profile, &state, now + Duration::from_millis(2150), true)
            .mouse_delta[0]
            >= 49
    );
}

#[test]
fn gyro_calibrates_a_biased_sensor_and_keeps_slow_aim() {
    let mut gyro = Gyro::default();
    let now = Instant::now();
    let rest = [0., 0.06, 0.];
    let gravity = Some([0., 0., 9.81]);
    for i in 0..=30 {
        gyro.calibrate(rest, gravity, now + Duration::from_millis(i * 20), true);
    }
    assert_eq!(gyro.rate(rest), [0.; 2]);

    let slow_turn = [0., 0.075, 0.];
    for i in 31..=100 {
        gyro.calibrate(
            slow_turn,
            gravity,
            now + Duration::from_millis(i * 20),
            true,
        );
        assert!((gyro.rate(slow_turn)[0] - 0.015).abs() < 1e-6);
    }
}

#[test]
fn gyro_rejects_unstable_acceleration_and_stale_calibration_samples() {
    let profile = Profile {
        gyro: GyroMode::Mouse { gain: 1. },
        ..Default::default()
    };
    let mut mapper = Mapper::default();
    let now = Instant::now();
    let mut state = ControllerState {
        gyro: Some([0., 0.06, 0.]),
        ..Default::default()
    };
    for i in 0..=50 {
        state.acceleration = Some(if i % 2 == 0 {
            [0., 0., 9.81]
        } else {
            [9.81, 0., 0.]
        });
        mapper.apply(&profile, &state, now + Duration::from_millis(i * 20), true);
    }
    state.acceleration = Some([0., 0., 9.81]);
    for i in 51..=100 {
        mapper.apply(&profile, &state, now + Duration::from_millis(i * 20), false);
    }
    mapper.apply(&profile, &state, now + Duration::from_millis(2020), true);
    assert_eq!(mapper.gyro.bias, None);
}

fn key(bit: u8, code: u16, activator: Activator) -> Binding {
    Binding {
        source: Source::Button { bit },
        activator,
        action: Action::Key { code },
    }
}

#[test]
fn activators_and_held_layer_change_the_complete_key_set() {
    let profile = Profile {
        layout: Layout {
            base: BindingSet {
                bindings: vec![
                    key(0, 10, Activator::LongPress { ms: 300 }),
                    key(1, 11, Activator::DoublePress { ms: 250 }),
                    key(2, 12, Activator::Chord { buttons: 1 << 3 }),
                ],
                pointer: None,
            },
            layers: vec![Layer {
                hold_button: 4,
                bindings: BindingSet {
                    bindings: vec![
                        key(0, 13, Activator::Press),
                        Binding {
                            source: Source::Button { bit: 0 },
                            activator: Activator::Press,
                            action: Action::Wheel { rate: [0., 100.] },
                        },
                    ],
                    pointer: None,
                },
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    profile.validate().unwrap();
    let now = Instant::now();
    let mut mapper = Mapper::default();
    let mut at = |buttons, ms| {
        mapper.apply(
            &profile,
            &ControllerState {
                buttons,
                ..Default::default()
            },
            now + Duration::from_millis(ms),
            true,
        )
    };
    assert!(at(1, 0).keys.is_empty());
    assert_eq!(at(1, 300).keys, [10].into());
    assert!(at(2, 350).keys.is_empty());
    assert!(at(0, 400).keys.is_empty());
    assert_eq!(at(2 | 4 | 8, 450).keys, [11, 12].into());
    assert!(at(4, 460).keys.is_empty());
    let layer = at(1 | 16, 480);
    assert_eq!(layer.keys, [13].into());
    assert_eq!(layer.mouse_scroll, [0, 2]);
    assert!(at(1, 500).keys.is_empty());
}

#[test]
fn a_bound_control_does_its_binding_instead_of_itself() {
    let trigger = Binding {
        source: Source::Trigger { index: 1 },
        activator: Activator::Press,
        action: Action::MouseButton { button: 0 },
    };
    let mut profile = Profile {
        triggers: [TriggerProfile::default(), TriggerProfile { threshold: 0.2 }],
        right_stick: StickProfile {
            invert_x: true,
            ..Default::default()
        },
        layout: Layout {
            base: BindingSet {
                bindings: vec![key(0, 57, Activator::Press), trigger],
                pointer: Some(StickPointer {
                    side: StickSide::Right,
                    speed: 1500.,
                }),
            },
            layers: vec![Layer {
                hold_button: 4,
                bindings: BindingSet::default(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    profile.validate().unwrap();
    let now = Instant::now();
    let input = ControllerState {
        buttons: 1 | 2,
        triggers: [0., 0.3],
        right_stick: [1., 0.],
        ..Default::default()
    };
    let mut mapper = Mapper::default();
    mapper.apply(&profile, &input, now, true);
    let mapped = mapper.apply(&profile, &input, now + Duration::from_millis(20), false);
    // A is Space only, B stays B; the trigger clicks past its threshold and is released.
    assert_eq!(mapped.keys, [57].into());
    assert_eq!(mapped.controller.buttons, 2);
    assert_eq!(mapped.mouse_buttons, 1);
    assert_eq!(mapped.controller.triggers[1], 0.);
    // The pointer follows the stick's inversion.
    assert!(mapped.mouse_delta[0] < 0);
    // A layer without A's binding leaves A itself.
    let layer = ControllerState {
        buttons: 1 | 16,
        ..Default::default()
    };
    assert_eq!(
        mapper.apply(&profile, &layer, now, true).controller.buttons,
        1 | 16
    );
    profile.layout.mute_controller = true;
    assert_eq!(
        mapper.apply(&profile, &input, now, true).controller.buttons,
        0
    );
}

#[test]
fn masking_keeps_other_producers_of_the_same_output() {
    let bind = |source, action| Binding {
        source,
        activator: Activator::Press,
        action,
    };
    let mut profile = Profile {
        remap: [(1, 0)].into(),
        gyro: GyroMode::Stick {
            side: StickSide::Right,
            gain: 1.,
        },
        layout: Layout {
            base: BindingSet {
                bindings: vec![
                    key(0, 57, Activator::Press),
                    bind(Source::Button { bit: 2 }, Action::Button { bit: 11 }),
                    bind(Source::Button { bit: 12 }, Action::Key { code: 30 }),
                ],
                pointer: Some(StickPointer {
                    side: StickSide::Right,
                    speed: 1500.,
                }),
            },
            ..Default::default()
        },
        ..Default::default()
    };
    profile.validate().unwrap();
    let now = Instant::now();
    let mut mapper = Mapper::default();
    let input = ControllerState {
        buttons: 2 | 4 | 1 << 12,
        triggers: [0., 1.],
        gyro: Some([0., 0.5, 0.]),
        ..Default::default()
    };
    mapper.apply(&profile, &input, now, true);
    let mapped = mapper.apply(&profile, &input, now + Duration::from_millis(20), false);
    // B remapped to A still presses A while A itself is Space.
    assert_eq!(mapped.controller.buttons & 1, 1);
    // A trigger action pulls the analog trigger; a bound digital trigger bit releases it.
    assert_eq!(mapped.controller.triggers, [1., 0.]);
    assert_eq!(mapped.controller.buttons & (1 << 12), 0);
    assert_eq!(mapped.keys, [30].into());
    // Gyro to stick survives the pointer, which follows only the centered physical stick.
    assert_eq!(mapped.controller.right_stick, [0.5, 0.]);
    assert_eq!(mapped.mouse_delta, [0, 0]);
    // A muted controller keeps explicit virtual pad actions.
    profile.layout.mute_controller = true;
    let muted = mapper.apply(&profile, &input, now + Duration::from_millis(40), false);
    assert_eq!(muted.controller.buttons, 1 << 11);
    assert_eq!(muted.controller.triggers, [1., 0.]);
}

#[test]
fn trackpad_inertia_scroll_stick_and_regions() {
    let mut profile = Profile::default();
    profile.layout.trackpads = [
        Some(TrackpadMode::Scroll { span: 20. }),
        Some(TrackpadMode::Mouse {
            span: 1000.,
            inertia_ms: 100,
        }),
    ];
    let now = Instant::now();
    let mut mapper = Mapper::default();
    let touch = |x, y| ControllerState {
        trackpads: [0, 1]
            .map(|id| TouchContact {
                id,
                x,
                y,
                pressure: 1.,
            })
            .into(),
        ..Default::default()
    };
    assert_eq!(
        mapper
            .apply(&profile, &touch(0.25, 0.25), now, true)
            .mouse_delta,
        [0, 0]
    );
    let moved = mapper.apply(
        &profile,
        &touch(0.5, 0.5),
        now + Duration::from_millis(50),
        true,
    );
    assert_eq!(moved.mouse_delta, [250, 250]);
    assert_eq!(moved.mouse_scroll, [5, -5]);
    let lifted = ControllerState::default();
    mapper.apply(&profile, &lifted, now + Duration::from_millis(60), true);
    assert!(
        mapper
            .apply(&profile, &lifted, now + Duration::from_millis(80), false)
            .mouse_delta[0]
            > 0
    );
    assert_eq!(
        mapper
            .apply(&profile, &lifted, now + Duration::from_millis(200), false)
            .mouse_delta,
        [0; 2]
    );

    profile.layout.trackpads = [
        Some(TrackpadMode::Stick {
            side: StickSide::Left,
        }),
        Some(TrackpadMode::Regions {
            regions: vec![TrackpadRegion {
                rect: [0., 0., 0.5, 0.5],
                action: Action::Button { bit: 4 },
            }],
        }),
    ];
    let mut mapper = Mapper::default();
    let mapped = mapper.apply(&profile, &touch(0.25, 0.5), now, true);
    assert_eq!(mapped.controller.left_stick, [-0.5, 0.]);
    assert_eq!(mapped.controller.buttons, 16);
    assert_eq!(
        mapper.apply(&profile, &lifted, now, true).controller,
        lifted
    );
}

#[test]
fn trackpad_sticks_override_only_while_touched() {
    let mut profile = Profile::default();
    profile.layout.trackpads =
        [StickSide::Left, StickSide::Left].map(|side| Some(TrackpadMode::Stick { side }));
    let now = Instant::now();
    let mut mapper = Mapper::default();
    let pad = |ids: &[u8]| ControllerState {
        left_stick: [0.4, 0.],
        trackpads: ids
            .iter()
            .map(|&id| TouchContact {
                id,
                x: 0.75,
                y: 0.5,
                pressure: 1.,
            })
            .collect(),
        ..Default::default()
    };
    // No contact: the physical stick passes, as on a pad without trackpads.
    assert_eq!(
        mapper
            .apply(&profile, &pad(&[]), now, true)
            .controller
            .left_stick,
        [0.4, 0.]
    );
    // The left surface alone drives the stick; the untouched right one does not erase it.
    assert_eq!(
        mapper
            .apply(&profile, &pad(&[0]), now, true)
            .controller
            .left_stick,
        [0.5, 0.]
    );
    assert_eq!(
        mapper
            .apply(&profile, &pad(&[]), now, true)
            .controller
            .left_stick,
        [0.4, 0.]
    );
}

#[test]
fn pointer_speed_scales_the_shaped_stick_directly() {
    let mut profile = Profile::default();
    profile.layout.base.pointer = Some(StickPointer {
        side: StickSide::Right,
        speed: 1000.,
    });
    let now = Instant::now();
    let input = ControllerState {
        right_stick: [0.5, 0.],
        ..Default::default()
    };
    let mut mapper = Mapper::default();
    mapper.apply(&profile, &input, now, true);
    // A linear 0% dead zone stays linear: half travel for 20 ms at 1000 units per second.
    let mapped = mapper.apply(&profile, &input, now + Duration::from_millis(20), false);
    assert!(
        (9..=10).contains(&mapped.mouse_delta[0]),
        "{:?}",
        mapped.mouse_delta
    );
    // The template starts with its dead zone, which the editor shows.
    let template = Profile::keyboard_and_mouse();
    assert_eq!(template.right_stick.dead_zone, 0.15);
}

#[test]
fn mapping_cost_active_layout() {
    use std::hint::black_box;
    let mut profile = Profile::keyboard_and_mouse();
    profile.gyro = GyroMode::Mouse { gain: 2. };
    profile.layout.layers.push(Layer {
        hold_button: 1,
        bindings: profile.layout.base.clone(),
    });
    profile.layout.trackpads[1] = Some(TrackpadMode::Mouse {
        span: 1000.,
        inertia_ms: 150,
    });
    profile.validate().unwrap();
    let mut mapper = Mapper::default();
    let mut input = ControllerState {
        left_stick: [-1., -1.],
        right_stick: [0.9, 0.1],
        buttons: 3,
        gyro: Some([0.1, 0.2, 0.3]),
        trackpads: vec![TouchContact {
            id: 1,
            x: 0.1,
            y: 0.5,
            pressure: 1.,
        }],
        ..Default::default()
    };
    let start = Instant::now();
    let mut samples = Vec::with_capacity(20_000);
    for i in 0..20_000 {
        input.trackpads[0].x = if i % 2 == 0 { 0.1 } else { 0.11 };
        let before = Instant::now();
        black_box(mapper.apply(
            &profile,
            black_box(&input),
            start + Duration::from_millis(i),
            true,
        ));
        samples.push(before.elapsed());
    }
    samples.sort_unstable();
    eprintln!(
        "active layout p50 {:?}, p95 {:?}, max {:?}",
        samples[10_000], samples[19_000], samples[19_999]
    );
    assert!(samples[19_000] < Duration::from_micros(100));
}

#[test]
fn a_bound_stick_direction_keeps_the_other_axis_shaped_from_the_full_stick() {
    let profile = Profile {
        left_stick: StickProfile {
            dead_zone: 0.5,
            ..Default::default()
        },
        layout: Layout {
            base: BindingSet {
                bindings: vec![Binding {
                    source: Source::Stick {
                        side: StickSide::Left,
                        direction: Direction::Right,
                    },
                    activator: Activator::Press,
                    action: Action::Key { code: 32 },
                }],
                pointer: None,
            },
            ..Default::default()
        },
        ..Default::default()
    };
    profile.validate().unwrap();
    let input = ControllerState {
        left_stick: [0.6, 0.4],
        ..Default::default()
    };
    let mapped = Mapper::default().apply(&profile, &input, Instant::now(), true);
    assert_eq!(mapped.controller.left_stick[0], 0.);
    assert!(mapped.controller.left_stick[1] > 0.);
}

fn waiting(bindings: Vec<Binding>) -> Profile {
    let profile = Profile {
        layout: Layout {
            base: BindingSet {
                bindings,
                pointer: None,
            },
            layers: vec![Layer {
                hold_button: 4,
                bindings: BindingSet::default(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    profile.validate().unwrap();
    profile
}

/// Feeds `buttons` at `ms`; a tick repeats the last physical state without a new sample.
fn run(profile: &Profile) -> impl FnMut(u32, u64) -> Mapped {
    let (profile, now, mut mapper) = (profile.clone(), Instant::now(), Mapper::default());
    move |buttons, ms| {
        let state = ControllerState {
            buttons,
            ..Default::default()
        };
        mapper.apply(&profile, &state, now + Duration::from_millis(ms), false)
    }
}

const Y: u32 = 1 << 3;

#[test]
fn a_short_long_press_taps_the_control_and_a_held_one_does_not() {
    let profile = waiting(vec![key(3, 50, Activator::LongPress { ms: 300 })]);
    let mut at = run(&profile);
    assert_eq!(at(Y, 0).controller.buttons, 0);
    assert_eq!(at(Y, 100).controller.buttons, 0);
    // Released early: Y alone reaches the game for the pulse, then ends without a sample.
    let tap = at(0, 120);
    assert_eq!((tap.controller.buttons, tap.keys.len()), (Y, 0));
    assert_eq!(at(0, 160).controller.buttons, Y);
    assert_eq!(at(0, 170).controller.buttons, 0);
    // Held to the interval: the binding fires from ticks alone and Y never does.
    assert_eq!(at(Y, 200).controller.buttons, 0);
    let long = at(Y, 500);
    assert_eq!((long.controller.buttons, long.keys), (0, [50].into()));
    assert_eq!(at(0, 520).controller.buttons, 0);
    assert_eq!(at(0, 600).controller.buttons, 0);
}

#[test]
fn a_single_press_taps_after_the_double_window_and_a_double_never_does() {
    let profile = waiting(vec![key(3, 50, Activator::DoublePress { ms: 200 })]);
    let mut at = run(&profile);
    assert_eq!(at(Y, 0).controller.buttons, 0);
    assert_eq!(at(0, 50).controller.buttons, 0);
    assert_eq!(at(0, 240).controller.buttons, 0);
    // The window ends on a tick with no new sample.
    assert_eq!(at(0, 260).controller.buttons, Y);
    assert_eq!(at(0, 320).controller.buttons, 0);

    let mut at = run(&profile);
    at(Y, 0);
    at(0, 50);
    let double = at(Y, 150);
    assert_eq!((double.controller.buttons, double.keys), (0, [50].into()));
    for ms in [200, 300, 400, 600] {
        assert_eq!(at(0, ms).controller.buttons, 0);
    }
}

#[test]
fn long_and_double_on_one_control_tap_only_when_neither_fired() {
    let profile = waiting(vec![
        key(3, 50, Activator::LongPress { ms: 300 }),
        key(3, 51, Activator::DoublePress { ms: 200 }),
    ]);
    let mut at = run(&profile);
    at(Y, 0);
    assert_eq!(at(Y, 400).keys, [50].into());
    for ms in [450, 700, 900] {
        assert_eq!(at(0, ms).controller.buttons, 0);
    }
    let mut at = run(&profile);
    at(Y, 0);
    at(0, 50);
    assert_eq!(at(0, 251).controller.buttons, Y);
}

#[test]
fn a_chord_passes_the_control_until_complete_then_withholds_until_release() {
    const LB: u32 = 1 << 9;
    let profile = waiting(vec![key(3, 50, Activator::Chord { buttons: LB })]);
    let mut at = run(&profile);
    assert_eq!(at(Y, 0).controller.buttons, Y);
    let chord = at(Y | LB, 20);
    assert_eq!((chord.controller.buttons, chord.keys), (0, [50].into()));
    // The chord breaks: Y stays withheld until it is released, and LB comes back on release.
    assert_eq!(at(Y, 40).controller.buttons, 0);
    assert_eq!(at(0, 60).controller.buttons, 0);
    assert_eq!(at(Y, 80).controller.buttons, Y);
    at(Y | LB, 100);
    assert_eq!(at(LB, 120).controller.buttons, 0);
    assert_eq!(at(0, 140).controller.buttons, 0);
    assert_eq!(at(LB, 160).controller.buttons, LB);
}

#[test]
fn a_tapped_trigger_pulls_to_full_travel_with_its_bit() {
    let profile = waiting(vec![Binding {
        source: Source::Trigger { index: 1 },
        activator: Activator::LongPress { ms: 300 },
        action: Action::Key { code: 50 },
    }]);
    let (now, mut mapper) = (Instant::now(), Mapper::default());
    let mut at = |value, ms| {
        let state = ControllerState {
            triggers: [0., value],
            ..Default::default()
        };
        mapper.apply(&profile, &state, now + Duration::from_millis(ms), true)
    };
    assert_eq!(at(0.8, 0).controller.triggers, [0., 0.]);
    let tap = at(0., 100).controller;
    assert_eq!((tap.triggers, tap.buttons), ([0., 1.], 1 << 12));
    assert_eq!(at(0., 200).controller.triggers, [0., 0.]);
}

#[test]
fn a_plain_press_binding_still_replaces_the_control() {
    let profile = waiting(vec![
        key(3, 50, Activator::LongPress { ms: 300 }),
        key(3, 51, Activator::Press),
    ]);
    let mut at = run(&profile);
    assert_eq!(at(Y, 0).keys, [51].into());
    for ms in [100, 120, 200] {
        assert_eq!(at(0, ms).controller.buttons, 0);
    }
}

#[test]
fn a_layer_switch_drops_pending_taps_and_holds() {
    const LAYER: u32 = 1 << 4;
    let profile = waiting(vec![
        key(3, 50, Activator::DoublePress { ms: 200 }),
        key(1, 51, Activator::Chord { buttons: 1 << 2 }),
    ]);
    let mut at = run(&profile);
    at(Y, 0);
    at(0, 50);
    at(2 | 4, 60);
    // Into the layer: no pending tap and no chord hold survive; B and X are plain there.
    assert_eq!(at(2 | 4 | LAYER, 80).controller.buttons, 2 | 4 | LAYER);
    for ms in [300, 400] {
        assert_eq!(at(LAYER, ms).controller.buttons, LAYER);
    }
    assert_eq!(at(0, 500).controller.buttons, 0);
}

#[test]
fn a_waiting_trigger_leaks_no_travel_below_its_threshold() {
    let profile = waiting(vec![Binding {
        source: Source::Trigger { index: 0 },
        activator: Activator::LongPress { ms: 300 },
        action: Action::Key { code: 50 },
    }]);
    let (now, mut mapper) = (Instant::now(), Mapper::default());
    let mut at = |value, ms| {
        let state = ControllerState {
            triggers: [value, 0.],
            ..Default::default()
        };
        mapper.apply(&profile, &state, now + Duration::from_millis(ms), true)
    };
    assert_eq!(at(0.4, 0).controller.triggers, [0., 0.]);
    assert_eq!(at(0.9, 20).controller.triggers, [0., 0.]);
    assert_eq!(at(0.9, 400).keys, [50].into());
    // Easing back through partial travel after the long press stays withheld.
    assert_eq!(at(0.3, 420).controller.triggers, [0., 0.]);
    assert_eq!(at(0., 440).controller.triggers, [0., 0.]);
}

#[test]
fn a_release_seen_after_the_deadline_fires_the_long_press_and_no_tap() {
    let profile = waiting(vec![key(3, 50, Activator::LongPress { ms: 500 })]);
    let mut at = run(&profile);
    at(Y, 0);
    let late = at(0, 502);
    assert_eq!((late.controller.buttons, late.keys), (0, [50].into()));
    for ms in [520, 560, 700] {
        let out = at(0, ms);
        assert_eq!((out.controller.buttons, out.keys.len()), (0, 0));
    }
}

#[test]
fn a_chord_consumes_its_other_button_tap() {
    const LB: u32 = 1 << 9;
    let profile = waiting(vec![
        key(3, 50, Activator::Chord { buttons: LB }),
        key(9, 51, Activator::LongPress { ms: 300 }),
    ]);
    let mut at = run(&profile);
    assert_eq!(at(LB, 0).controller.buttons, 0);
    let chord = at(LB | Y, 20);
    assert_eq!((chord.controller.buttons, chord.keys), (0, [50].into()));
    for (buttons, ms) in [(LB, 40), (0, 60), (0, 100), (0, 200)] {
        assert_eq!(at(buttons, ms).controller.buttons, 0);
    }
}

#[test]
fn fast_taps_each_reach_the_game_with_a_release_between() {
    let profile = waiting(vec![key(3, 50, Activator::LongPress { ms: 300 })]);
    let mut at = run(&profile);
    at(Y, 0);
    assert_eq!(at(0, 10).controller.buttons, Y);
    at(Y, 20);
    assert_eq!(at(0, 30).controller.buttons, Y);
    assert_eq!(at(0, 60).controller.buttons, 0);
    assert_eq!(at(0, 100).controller.buttons, 0);
    assert_eq!(at(0, 110).controller.buttons, Y);
    assert_eq!(at(0, 160).controller.buttons, 0);
}

#[test]
fn a_replayed_dpad_tap_does_not_hide_a_held_direction() {
    let profile = waiting(vec![Binding {
        source: Source::Dpad {
            direction: Direction::Left,
        },
        activator: Activator::LongPress { ms: 300 },
        action: Action::Key { code: 50 },
    }]);
    let (now, mut mapper) = (Instant::now(), Mapper::default());
    let mut at = |x, ms| {
        let state = ControllerState {
            dpad: [x, 0],
            ..Default::default()
        };
        mapper.apply(&profile, &state, now + Duration::from_millis(ms), true)
    };
    assert_eq!(at(-1, 0).controller.dpad, [0, 0]);
    assert_eq!(at(1, 10).controller.dpad, [1, 0]);
    assert_eq!(at(0, 20).controller.dpad, [-1, 0]);
}

#[test]
fn a_hold_carried_into_a_layer_sends_no_tap() {
    const LAYER: u32 = 1 << 4;
    let long = vec![key(3, 50, Activator::LongPress { ms: 300 })];
    let mut profile = waiting(long.clone());
    profile.layout.layers[0].bindings.bindings = long;
    let mut at = run(&profile);
    at(Y, 0);
    assert_eq!(at(Y, 400).keys, [50].into());
    at(Y | LAYER, 420);
    for ms in [440, 480, 520] {
        assert_eq!(at(LAYER, ms).controller.buttons, LAYER);
    }
}
