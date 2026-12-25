use myinput::*;
use std::time::{Duration, Instant};

#[test]
fn rejects_nonfinite_and_invalid_ranges() {
    let mut state = InputState::default();
    state.controller.left_stick[0] = f32::NAN;
    assert!(state.validate().is_err());
    state.controller.left_stick[0] = 1.1;
    assert!(state.validate().is_err());
    state.controller.left_stick[0] = 0.0;
    state.controller.triggers[0] = -0.1;
    assert!(state.validate().is_err());
}
#[test]
fn rejects_replay_wrong_session_and_expires_once() {
    let now = Instant::now();
    let mut tracker = InputTracker::new("session-a".into());
    let state = InputState {
        keyboard_keys: vec![30],
        ..Default::default()
    };
    let packet = InputEnvelope {
        session_id: "session-a".into(),
        sequence: 1,
        state: state.clone(),
    };
    assert_eq!(tracker.accept(packet.clone(), now).unwrap(), state);
    assert!(tracker.accept(packet, now).is_err());
    assert!(
        tracker
            .accept(
                InputEnvelope {
                    session_id: "session-b".into(),
                    sequence: 2,
                    state: state.clone()
                },
                now
            )
            .is_err()
    );
    assert!(
        tracker
            .expire(now + Duration::from_millis(200), Duration::from_millis(250))
            .is_none()
    );
    assert_eq!(
        tracker.expire(now + Duration::from_millis(251), Duration::from_millis(250)),
        Some(InputState::default())
    );
    assert!(
        tracker
            .expire(now + Duration::from_secs(1), Duration::from_millis(250))
            .is_none()
    );
}
#[test]
fn duplicates_and_oversized_touch_are_rejected() {
    let mut state = InputState {
        keyboard_keys: vec![30, 30],
        ..Default::default()
    };
    assert!(state.validate().is_err());
    state.keyboard_keys.clear();
    state.touches = vec![
        TouchContact {
            id: 0,
            x: 0.5,
            y: 0.5,
            pressure: 1.0
        };
        11
    ];
    assert!(state.validate().is_err());
}
#[test]
fn disconnect_neutralizes_and_replay_stays_rejected() {
    let now = Instant::now();
    let mut t = InputTracker::new("a".into());
    t.accept(
        InputEnvelope {
            session_id: "a".into(),
            sequence: 5,
            state: InputState::default(),
        },
        now,
    )
    .unwrap();
    assert_eq!(t.disconnect(), InputState::default());
    assert!(
        t.accept(
            InputEnvelope {
                session_id: "a".into(),
                sequence: 4,
                state: InputState::default()
            },
            now
        )
        .is_err()
    );
}
#[test]
fn generic_backend_does_not_claim_dualsense_output() {
    let c = ControllerCapabilities::generic_linux();
    assert!(!c.hd_haptics && !c.adaptive_triggers && !c.speaker && !c.microphone);
}
#[cfg(target_os = "linux")]
#[test]
fn planner_releases_keys_and_keeps_relative_events_one_shot() {
    let mut p = EventPlanner::default();
    let state = InputState {
        keyboard_keys: vec![30],
        mouse_delta: [12, -3],
        ..Default::default()
    };
    let frame = p.plan(&state).unwrap();
    assert!(
        frame
            .keyboard
            .iter()
            .any(|e| e.code() == 30 && e.value() == 1)
    );
    assert!(
        frame
            .mouse
            .iter()
            .any(|e| e.event_type().0 == 2 && e.code() == 0 && e.value() == 12)
    );
    let frame = p.plan(&InputState::default()).unwrap();
    assert!(
        frame
            .keyboard
            .iter()
            .any(|e| e.code() == 30 && e.value() == 0)
    );
    assert!(!frame.mouse.iter().any(|e| e.event_type().0 == 2));
}
#[test]
fn feedback_duration_is_bounded() {
    assert!(
        Feedback::Rumble {
            strong: 100,
            weak: 0,
            duration_ms: 1001
        }
        .validate()
        .is_err()
    );
    assert!(
        Feedback::HdHaptics {
            sample_rate: 48000,
            channels: 2,
            pcm: vec![0; 9601]
        }
        .validate()
        .is_err()
    );
}
#[cfg(target_os = "linux")]
#[test]
fn normalized_axis_respects_calibration() {
    assert_eq!(normalize_axis(128, 0, 255, true), 128.0 / 255.0);
    assert!(normalize_axis(0, -32768, 32767, false).abs() < 0.0001);
    assert_eq!(normalize_axis(100, 5, 5, false), 0.0);
    assert_eq!(normalize_axis(1000, 0, 255, true), 1.0);
}
#[cfg(target_os = "linux")]
#[test]
fn dualsense_usb_output_has_precise_independent_feature_flags() {
    let report = DualSenseUsbReport::default()
        .with_feedback(&Feedback::Light { rgb: [10, 20, 30] })
        .unwrap()
        .bytes();
    assert_eq!(report.len(), 48);
    assert_eq!(report[0], 2);
    assert_eq!(&report[45..48], &[10, 20, 30]);
    assert_eq!(report[2] & 4, 4);
    let r = DualSenseUsbReport::default()
        .with_feedback(&Feedback::Rumble {
            strong: 65535,
            weak: 32768,
            duration_ms: 200,
        })
        .unwrap()
        .bytes();
    assert_eq!(r[1] & 3, 3);
    assert_eq!(r[3], 128);
    assert_eq!(r[4], 255);
    assert!(
        DualSenseUsbReport::default()
            .with_feedback(&Feedback::AdaptiveTriggers {
                left: vec![1; 12],
                right: vec![]
            })
            .is_err()
    );
    assert!(
        DualSenseUsbReport::default()
            .with_feedback(&Feedback::HdHaptics {
                sample_rate: 48000,
                channels: 2,
                pcm: vec![0; 2]
            })
            .is_err()
    );
}
#[test]
fn packet_decoder_rejects_oversized_and_unknown_fields() {
    assert!(decode_input_packet(&vec![b' '; MAX_INPUT_PACKET_BYTES + 1]).is_err());
    assert!(
        decode_input_packet(br#"{"session_id":"a","sequence":1,"state":{},"extra":true}"#).is_err()
    );
    let packet = InputEnvelope {
        session_id: "session".into(),
        sequence: 0,
        state: InputState::default(),
    };
    let bytes = serde_json::to_vec(&packet).unwrap();
    assert_eq!(decode_input_packet(&bytes).unwrap().sequence, 0);
}

#[test]
fn motion_totals_recover_movement_from_lost_datagrams() {
    let now = Instant::now();
    let mut tracker = InputTracker::new("session-a".into());
    let packet = |sequence, delta: [i32; 2], total: [i64; 4]| InputEnvelope {
        session_id: "session-a".into(),
        sequence,
        state: InputState {
            mouse_delta: delta,
            motion_total: Some(total),
            ..Default::default()
        },
    };
    assert_eq!(
        tracker
            .accept(packet(1, [5, 0], [5, 0, 0, 0]), now)
            .unwrap()
            .mouse_delta,
        [5, 0]
    );
    // Sequence 2 (+7,+1) is lost; sequence 3 carries (+2,+2) and the totals.
    let state = tracker
        .accept(packet(3, [2, 2], [14, 3, 0, 1]), now)
        .unwrap();
    assert_eq!(state.mouse_delta, [9, 3]);
    assert_eq!(state.mouse_scroll, [0, 1]);
    // A keepalive with unchanged totals carries no movement.
    assert_eq!(
        tracker
            .accept(packet(4, [0, 0], [14, 3, 0, 1]), now)
            .unwrap()
            .mouse_delta,
        [0, 0]
    );
}

fn text_packet(sequence: u64, end: u64, chars: &str) -> InputEnvelope {
    InputEnvelope {
        session_id: "session-a".into(),
        sequence,
        state: InputState {
            text: Some(TextInput {
                end,
                chars: chars.into(),
            }),
            ..Default::default()
        },
    }
}
fn typed(state: InputState) -> String {
    state.text.map(|t| t.chars).unwrap_or_default()
}
#[test]
fn repeated_text_types_once_and_survives_a_lost_datagram() {
    let now = Instant::now();
    let mut tracker = InputTracker::new("session-a".into());
    assert_eq!(
        typed(tracker.accept(text_packet(1, 2, "hi"), now).unwrap()),
        "hi"
    );
    // The same window again: nothing new.
    assert_eq!(
        typed(tracker.accept(text_packet(2, 2, "hi"), now).unwrap()),
        ""
    );
    // Sequence 3 (" t") is lost; sequence 4 still carries it.
    assert_eq!(
        typed(tracker.accept(text_packet(4, 5, "hi to"), now).unwrap()),
        " to"
    );
    // A lease expiry does not make the window type again.
    tracker.expire(now + Duration::from_secs(1), Duration::from_millis(250));
    assert_eq!(
        typed(tracker.accept(text_packet(5, 5, "hi to"), now).unwrap()),
        ""
    );
}
#[test]
fn text_size_is_capped_and_old_json_has_no_text() {
    let mut state = InputState {
        text: Some(TextInput {
            end: 300,
            chars: "a".repeat(MAX_TEXT_CHARS + 1),
        }),
        ..Default::default()
    };
    assert!(state.validate().is_err());
    state.text = Some(TextInput {
        end: 1,
        chars: "ab".into(),
    });
    assert!(state.validate().is_err());
    // Without text the wire form is what an older host already reads.
    let json = serde_json::to_value(InputState::default()).unwrap();
    assert!(json.get("text").is_none());
}
#[cfg(target_os = "linux")]
#[test]
fn text_keys_follow_the_us_layout() {
    assert_eq!(text_key('a'), Some((30, false)));
    assert_eq!(text_key('A'), Some((30, true)));
    assert_eq!(text_key('1'), Some((2, false)));
    assert_eq!(text_key('!'), Some((2, true)));
    assert_eq!(text_key('0'), Some((11, false)));
    assert_eq!(text_key('@'), Some((3, true)));
    assert_eq!(text_key('m'), Some((50, false)));
    assert_eq!(text_key('?'), Some((53, true)));
    assert_eq!(text_key('~'), Some((41, true)));
    assert_eq!(text_key('"'), Some((40, true)));
    assert_eq!(text_key('|'), Some((43, true)));
    assert_eq!(text_key(' '), Some((57, false)));
    assert_eq!(text_key('\n'), Some((28, false)));
    assert_eq!(text_key('é'), None);
    assert_eq!(text_key('ع'), None);
}
#[cfg(target_os = "linux")]
#[test]
fn typing_is_rate_limited_and_skips_unknown_characters() {
    let now = Instant::now();
    let mut typer = TextTyper::default();
    typer.push(&"x".repeat(20));
    typer.push("é");
    assert_eq!(typer.skipped, 1);
    // A burst first, then about one key per 10 ms.
    assert_eq!(typer.due(now).len(), 8);
    assert_eq!(typer.due(now).len(), 0);
    assert_eq!(typer.due(now + Duration::from_millis(30)).len(), 3);
    assert_eq!(typer.due(now + Duration::from_secs(5)).len(), 8);
    assert_eq!(typer.due(now + Duration::from_secs(10)).len(), 1);
    typer.push(&"x".repeat(MAX_PENDING_KEYS + 5));
    assert_eq!(typer.dropped, 5);
}

#[test]
fn input_v2_fields_stay_off_the_wire_for_old_hosts_and_old_packets_still_decode() {
    // An old sender's packet (no new fields) decodes on a new host.
    let old = br#"{"session_id":"s","sequence":1,"state":{"controller":{"buttons":0,"left_stick":[0,0],"right_stick":[0,0],"triggers":[0,0],"dpad":[0,0],"gyro":null,"acceleration":null,"touchpad":[]},"keyboard_keys":[],"mouse_delta":[0,0],"mouse_scroll":[0,1],"mouse_buttons":0,"touches":[]}}"#;
    let packet = decode_input_packet(old).unwrap();
    assert_eq!(packet.state.mouse_scroll, [0, 1]);
    assert_eq!(packet.state.scroll_total, None);
    // A new sender without the fields set writes nothing an old host would refuse.
    let state = InputState {
        scroll_hi_res: Some([0, 60]),
        ..Default::default()
    };
    let json = serde_json::to_value(&state).unwrap();
    for name in ["scroll_total", "pointer", "scroll_hi_res"] {
        assert!(json.get(name).is_none(), "{name} on the wire");
    }
    // The new fields round-trip; the derived step never comes from the wire.
    let state = InputState {
        scroll_total: Some([0, 60]),
        pointer: Some([0.25, 1.0]),
        ..Default::default()
    };
    let bytes = serde_json::to_vec(&InputEnvelope {
        session_id: "s".into(),
        sequence: 2,
        state: state.clone(),
    })
    .unwrap();
    assert_eq!(decode_input_packet(&bytes).unwrap().state, state);
    let forged = br#"{"session_id":"s","sequence":1,"state":{"controller":{"buttons":0,"left_stick":[0,0],"right_stick":[0,0],"triggers":[0,0],"dpad":[0,0],"gyro":null,"acceleration":null,"touchpad":[]},"keyboard_keys":[],"mouse_delta":[0,0],"mouse_scroll":[0,0],"mouse_buttons":0,"touches":[],"scroll_hi_res":[0,1]}}"#;
    assert!(decode_input_packet(forged).is_err());
    let mut outside = state;
    outside.pointer = Some([1.5, 0.]);
    assert!(outside.validate().is_err());
}

#[test]
fn hi_res_scroll_totals_accumulate_and_survive_lost_datagrams() {
    let now = Instant::now();
    let mut tracker = InputTracker::new("s".into());
    let packet = |sequence, notches: [i32; 2], total: Option<[i64; 2]>| InputEnvelope {
        session_id: "s".into(),
        sequence,
        state: InputState {
            mouse_scroll: notches,
            scroll_total: total,
            ..Default::default()
        },
    };
    // The first total is the baseline: that packet keeps its notches.
    let first = tracker
        .accept(packet(1, [0, 1], Some([0, 120])), now)
        .unwrap();
    assert_eq!(first.scroll_hi_res, None);
    // Sequence 2 (+30) is lost; sequence 3 (+15) carries the totals.
    let third = tracker
        .accept(packet(3, [0, 0], Some([-8, 165])), now)
        .unwrap();
    assert_eq!(third.scroll_hi_res, Some([-8, 45]));
    let keepalive = tracker
        .accept(packet(4, [0, 0], Some([-8, 165])), now)
        .unwrap();
    assert_eq!(keepalive.scroll_hi_res, Some([0, 0]));
    // A sender that stops sending totals falls back to notches.
    assert_eq!(
        tracker
            .accept(packet(5, [0, 1], None), now)
            .unwrap()
            .scroll_hi_res,
        None
    );
}

#[cfg(target_os = "linux")]
#[test]
fn planner_sends_hi_res_scroll_in_place_of_notches() {
    let mut p = EventPlanner::default();
    let codes = |frame: EventFrame| {
        frame
            .mouse
            .iter()
            .filter(|e| e.event_type().0 == 2)
            .map(|e| (e.code(), e.value()))
            .collect::<Vec<_>>()
    };
    let notch = InputState {
        mouse_scroll: [1, -2],
        ..Default::default()
    };
    assert_eq!(codes(p.plan(&notch).unwrap()), vec![(6, 1), (8, -2)]);
    let fine = InputState {
        mouse_scroll: [1, -2],
        scroll_hi_res: Some([30, -250]),
        ..Default::default()
    };
    assert_eq!(codes(p.plan(&fine).unwrap()), vec![(12, 30), (11, -250)]);
}

fn pads(count: u8) -> InputState {
    InputState {
        controllers: (0..count)
            .map(|slot| ControllerSnapshot {
                slot,
                generation: 1,
                state: ControllerState::default(),
            })
            .collect(),
        ..Default::default()
    }
}
#[test]
fn sixteen_controller_slots_are_the_wire_bound() {
    assert!(pads(LEGACY_CONTROLLER_SLOTS as u8).validate().is_ok());
    assert!(pads(16).validate().is_ok());
    assert!(pads(17).validate().is_err());
    let slots = pads(16).controller_slots().unwrap();
    assert!(slots.iter().all(Option::is_some));
    let mut tracker = InputTracker::new("s".into());
    let packet = InputEnvelope {
        session_id: "s".into(),
        sequence: 1,
        state: pads(16),
    };
    assert_eq!(
        tracker
            .accept(packet, Instant::now())
            .unwrap()
            .controllers
            .len(),
        16
    );
}
#[test]
fn battery_is_optional_on_the_wire_and_bounded() {
    // An older client's controller state, with no battery, still parses.
    let old: ControllerState = serde_json::from_str(
        r#"{"buttons":1,"left_stick":[0,0],"right_stick":[0,0],"triggers":[0,0],"dpad":[0,0],
            "gyro":null,"acceleration":null,"touchpad":[]}"#,
    )
    .unwrap();
    assert_eq!(old.battery, None);
    // Without a battery nothing new is written, so an older host still takes it.
    assert!(!serde_json::to_string(&old).unwrap().contains("battery"));
    let mut state = old.clone();
    state.battery = Some(ControllerBattery {
        percent: 60,
        charging: true,
    });
    let text = serde_json::to_string(&state).unwrap();
    assert!(text.contains(r#""battery":{"percent":60,"charging":true}"#));
    assert_eq!(
        serde_json::from_str::<ControllerState>(&text).unwrap(),
        state
    );
    assert!(state.validate().is_ok());
    state.battery = Some(ControllerBattery {
        percent: 101,
        charging: false,
    });
    assert!(state.validate().is_err());
}
#[test]
fn trackpads_are_optional_on_the_wire_and_bounded() {
    let old: ControllerState = serde_json::from_str(
        r#"{"buttons":1,"left_stick":[0,0],"right_stick":[0,0],"triggers":[0,0],"dpad":[0,0],
            "gyro":null,"acceleration":null,"touchpad":[]}"#,
    )
    .unwrap();
    assert!(old.trackpads.is_empty());
    // Without trackpads nothing new is written, so an older host still takes the state.
    assert!(!serde_json::to_string(&old).unwrap().contains("trackpads"));
    let contact = |id, x| TouchContact {
        id,
        x,
        y: 0.5,
        pressure: 1.,
    };
    let mut state = old.clone();
    state.trackpads = vec![contact(0, 0.25), contact(1, 0.75)];
    let packet = InputEnvelope {
        session_id: "s".into(),
        sequence: 1,
        state: InputState {
            controllers: vec![ControllerSnapshot {
                slot: 0,
                generation: 1,
                state: state.clone(),
            }],
            ..Default::default()
        },
    };
    let bytes = serde_json::to_vec(&packet).unwrap();
    assert!(String::from_utf8_lossy(&bytes).contains(r#""trackpads":[{"id":0"#));
    let back = decode_input_packet(&bytes).unwrap();
    assert_eq!(back.state.controllers[0].state, state);
    // One contact per surface, surfaces 0 and 1 only.
    state.trackpads = vec![contact(1, 0.2), contact(1, 0.3)];
    assert!(state.validate().is_err());
    state.trackpads = vec![contact(2, 0.2)];
    assert!(state.validate().is_err());
}
