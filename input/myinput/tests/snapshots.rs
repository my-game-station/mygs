use myinput::*;
use std::time::Instant;
fn packet(sequence: u64, generation: u64) -> InputEnvelope {
    InputEnvelope {
        session_id: "session".into(),
        sequence,
        state: InputState {
            controllers: vec![ControllerSnapshot {
                slot: 0,
                generation,
                state: ControllerState::default(),
            }],
            ..Default::default()
        },
    }
}
#[test]
fn slots_are_bounded_unique_and_do_not_mix_legacy_state() {
    let mut p = packet(1, 1);
    assert!(p.state.validate().is_ok());
    p.state.controllers.push(p.state.controllers[0].clone());
    assert!(p.state.validate().is_err());
    p.state.controllers[1].slot = 3;
    assert!(p.state.validate().is_ok());
    p.state.controllers[1].slot = 15;
    assert!(p.state.validate().is_ok());
    p.state.controllers[1].slot = 16;
    assert!(p.state.validate().is_err());
    p.state.controllers.pop();
    p.state.controller.buttons = 1;
    assert!(p.state.validate().is_err());
}
#[test]
fn removed_or_replaced_slot_rejects_old_generation_even_with_new_sequence() {
    let mut tracker = InputTracker::new("session".into());
    let now = Instant::now();
    tracker.accept(packet(1, 1), now).unwrap();
    tracker
        .accept(
            InputEnvelope {
                session_id: "session".into(),
                sequence: 2,
                state: InputState::default(),
            },
            now,
        )
        .unwrap();
    assert!(tracker.accept(packet(3, 1), now).is_err());
    tracker.accept(packet(3, 2), now).unwrap();
    assert!(tracker.accept(packet(4, 1), now).is_err());
}
#[test]
fn extended_buttons_and_motion_metadata_are_validated() {
    let mut state = InputState::default();
    state.controller.buttons = 0xf0000;
    state.controller.motion_timestamp_ns = Some(1234);
    state.controller.motion_frame = Some(MotionFrame::Controller);
    state.controller.gyro = Some([1., -2., 0.]);
    assert!(state.validate().is_ok());
    state.controller.buttons = 1 << 20;
    assert!(state.validate().is_err());
    state.controller.buttons = 0;
    state.controller.motion_timestamp_ns = Some(0);
    assert!(state.validate().is_err());
}

#[test]
fn full_snapshot_projects_distinct_slots_and_empty_set_releases_them() {
    let mut state = packet(1, 1).state;
    state.controllers[0].state.buttons = 1;
    state.controllers.push(ControllerSnapshot {
        slot: 2,
        generation: 9,
        state: ControllerState {
            buttons: 2,
            ..Default::default()
        },
    });
    let slots = state.controller_slots().unwrap();
    assert_eq!(slots[0].as_ref().unwrap().state.buttons, 1);
    assert!(slots[1].is_none());
    assert_eq!(slots[2].as_ref().unwrap().state.buttons, 2);
    assert!(slots[3].is_none());
    let empty = InputState::default().controller_slots().unwrap();
    assert!(empty[1..].iter().all(Option::is_none));
    assert_eq!(empty[0].as_ref().unwrap().state, ControllerState::default());
}
