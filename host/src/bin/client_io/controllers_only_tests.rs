use super::*;
const PS_BYTE: usize = 10;
const DS: Layout = Layout::DualSense;
use myinput::{ArrivalCapabilities, ControllerState, ControllerType, EmulatorKind};

fn pad(slot: u8, generation: u64, buttons: u32) -> ControllerSnapshot {
    ControllerSnapshot {
        slot,
        generation,
        state: ControllerState {
            buttons,
            ..Default::default()
        },
    }
}
fn ms(start: Instant, n: u64) -> Instant {
    start + Duration::from_millis(n)
}

#[test]
fn home_held_two_seconds_leaves_once_and_is_never_forwarded() {
    let t = Instant::now();
    let mut home = HomeHold::default();
    let mut held = [pad(0, 1, GUIDE | 1)];
    assert!(!home.typed(&mut held, t));
    assert_eq!(held[0].state.buttons, 1, "Guide cleared, South kept");
    assert!(!home.typed(&mut [pad(0, 1, GUIDE)], ms(t, 1999)));
    assert!(home.typed(&mut [pad(0, 1, GUIDE)], ms(t, 2000)));
    assert!(
        !home.typed(&mut [pad(0, 1, GUIDE)], ms(t, 4000)),
        "fires once"
    );
}

#[test]
fn release_loss_and_a_new_generation_restart_the_hold() {
    let t = Instant::now();
    let mut home = HomeHold::default();
    home.typed(&mut [pad(0, 1, GUIDE)], t);
    home.typed(&mut [pad(0, 1, 0)], ms(t, 1500));
    assert!(!home.typed(&mut [pad(0, 1, GUIDE)], ms(t, 2100)));
    assert!(!home.typed(&mut [pad(0, 1, GUIDE)], ms(t, 4099)));
    // The pad is gone for a poll: its hold ends.
    home.typed(&mut [], ms(t, 4100));
    assert!(!home.typed(&mut [pad(0, 1, GUIDE)], ms(t, 4200)));
    // Same slot, new controller.
    assert!(!home.typed(&mut [pad(0, 2, GUIDE)], ms(t, 6300)));
    assert!(home.typed(&mut [pad(0, 2, GUIDE)], ms(t, 8300)));
}

#[test]
fn a_second_pad_cannot_complete_the_first_pads_hold() {
    let t = Instant::now();
    let mut home = HomeHold::default();
    home.typed(&mut [pad(0, 1, GUIDE), pad(1, 1, 0)], t);
    // Pad 0 lets go as pad 1 presses: neither has held for 2 s.
    home.typed(&mut [pad(0, 1, 0), pad(1, 1, GUIDE)], ms(t, 1500));
    assert!(!home.typed(&mut [pad(0, 1, 0), pad(1, 1, GUIDE)], ms(t, 2500)));
    assert!(home.typed(&mut [pad(0, 1, 0), pad(1, 1, GUIDE)], ms(t, 3500)));
}

#[test]
fn ps_on_the_raw_lane_is_cleared_and_timed_like_guide() {
    let t = Instant::now();
    let mut report = vec![0u8; 64];
    report[0] = 1;
    report[PS_BYTE] = PS_BIT | 0b10; // PS and touchpad click
    report[8] = 0x28;
    let before = report.clone();
    let mut home = HomeHold::default();
    assert!(!home.raw(&mut report, DS, t));
    assert_eq!(report[PS_BYTE], 0b10);
    report[PS_BYTE] = before[PS_BYTE];
    let mut expected = before.clone();
    expected[PS_BYTE] = 0b10;
    assert!(!home.raw(&mut report, DS, ms(t, 1999)));
    assert_eq!(report, expected, "only the PS bit changes");
    myinput::rawhid::validate_raw_input(&report).unwrap();
    // The raw controller left the lane: start again.
    assert!(!home.raw_tick(None, DS, false, ms(t, 1999)));
    report[PS_BYTE] = PS_BIT;
    assert!(!home.raw(&mut report, DS, ms(t, 2000)));
    report[PS_BYTE] = PS_BIT;
    assert!(home.raw(&mut report, DS, ms(t, 4000)));
    // A raw hold and a typed hold are separate controllers.
    let mut both = HomeHold::default();
    report[PS_BYTE] = PS_BIT;
    both.raw(&mut report, DS, t);
    assert!(!both.typed(&mut [pad(1, 1, GUIDE)], ms(t, 2500)));
}

#[test]
fn ps_is_read_where_each_layout_has_it() {
    let t = Instant::now();
    for layout in [Layout::DualSense, Layout::DualShock4] {
        let mut report = layout.neutral_input().to_vec();
        report[layout.ps_byte()] |= PS_BIT | 0b10; // PS and touchpad click
        let mut home = HomeHold::default();
        assert!(!home.raw_tick(Some(&mut report), layout, true, t));
        assert_eq!(
            report[layout.ps_byte()] & 0b11,
            0b10,
            "{layout:?}: only PS cleared"
        );
        report[layout.ps_byte()] |= PS_BIT;
        assert!(home.raw_tick(Some(&mut report), layout, true, ms(t, 2000)));
    }
    // A DualShock 4 report's byte 10 is a trigger, never read as PS.
    let mut report = Layout::DualShock4.neutral_input().to_vec();
    report[10] = 0xff;
    let mut home = HomeHold::default();
    home.raw_tick(Some(&mut report), Layout::DualShock4, true, t);
    assert!(!home.raw_tick(Some(&mut report), Layout::DualShock4, true, ms(t, 2000)));
    assert_eq!(report[10], 0xff);
}

#[test]
fn a_tick_without_a_new_raw_report_keeps_the_hold_running() {
    // A USB DualSense reports every 4 ms and the HID tick is 1 ms: most ticks read nothing.
    let t = Instant::now();
    let mut home = HomeHold::default();
    let mut held = vec![0u8; 64];
    held[PS_BYTE] = PS_BIT;
    assert!(!home.raw_tick(Some(&mut held.clone()), DS, true, t));
    assert!(!home.raw_tick(None, DS, true, ms(t, 1000)));
    assert!(home.raw_tick(Some(&mut held.clone()), DS, true, ms(t, 2000)));
    // Not live (typed, unseated or unplugged): the report is left alone and the hold ends.
    let mut home = HomeHold::default();
    home.raw_tick(Some(&mut held.clone()), DS, true, t);
    assert!(!home.raw_tick(Some(&mut held), DS, false, ms(t, 1000)));
    assert_eq!(held[PS_BYTE], PS_BIT);
    assert!(!home.raw_tick(Some(&mut held.clone()), DS, true, ms(t, 2000)));
}

fn arrival(slot: u8, raw: bool) -> ControllerArrival {
    ControllerArrival {
        slot,
        generation: 1,
        kind: ControllerType::Xbox,
        identity: format!("{slot:x}").repeat(64),
        capabilities: ArrivalCapabilities {
            motion: false,
            touchpad: false,
            rumble: true,
            trigger_rumble: false,
            lights: false,
            battery: false,
            paddles: 0,
            trackpads: 0,
        },
        raw: raw.then(|| myinput::DualSenseHidOffer {
            session_id: "ab".repeat(32),
            vendor: 0x054c,
            product: 0x0ce6,
            usb_version: 0x0200,
            descriptor: vec![],
            features: Default::default(),
        }),
    }
}

#[test]
fn joining_only_ever_attaches_and_never_launches_or_streams() {
    let events = [
        RelayEvent::Arrived(vec![arrival(0, false)]),
        RelayEvent::State(vec![pad(0, 1, 0)]),
        RelayEvent::RawInput(vec![1; 64]),
        RelayEvent::Departed {
            slot: 0,
            generation: 1,
        },
    ];
    let actions: Vec<_> = events
        .iter()
        .filter_map(|e| attach_action("s1", e))
        .collect();
    assert_eq!(actions.len(), 2, "state and raw input are datagrams");
    assert!(
        matches!(&actions[0], Action::AttachControllers { session_id, arrivals }
        if session_id == "s1" && arrivals.len() == 1)
    );
    assert!(
        matches!(&actions[1], Action::DepartControllers { departures }
        if departures == &[(0, 1)])
    );
}

#[test]
fn replies_seat_admitted_pads_and_a_refused_raw_offer_plays_typed() {
    let batch = [arrival(0, true), arrival(1, false), arrival(2, false)];
    let reply = AttachReply {
        ok: true,
        epoch: Some(3),
        admitted: vec![(0, EmulatorKind::Dualsense), (1, EmulatorKind::Xbox)],
        raw: None,
        refused: vec![(2, controller_attachments::ArrivalRefusal::Unsupported)],
        ..Default::default()
    };
    let (seated, refused) = split(&batch, &reply);
    assert_eq!(seated.iter().map(|a| a.slot).collect::<Vec<_>>(), [1]);
    assert_eq!(refused.iter().map(|a| a.slot).collect::<Vec<_>>(), [0, 2]);
    let raw = AttachReply {
        raw: Some(0),
        ..reply.clone()
    };
    assert_eq!(split(&batch, &raw).0.len(), 2);
    let ended = AttachReply::refused(Refusal::StaleSession);
    assert_eq!(fatal(&ended), Some(Refusal::StaleSession));
    assert_eq!(code(Refusal::StaleSession), "stale_session");
    assert_eq!(fatal(&reply), None);
}

/// Only the relay: nothing that opens a window, plays the stream, captures, or reads a
/// keyboard or mouse is reachable from the controllers-only path.
#[test]
fn the_controllers_only_path_has_no_screen_factories() {
    let source = include_str!("controllers_only.rs");
    let code = source.split("#[cfg(test)]").next().unwrap();
    for factory in [
        "mss_window",
        "LivePlayer",
        "PlaybackOutput",
        "mss_capture",
        "PhysicalInput",
        "Action::Launch",
        "Action::Stream",
        "Action::Resume",
        "Action::Close",
        "keyboard_keys",
        "mouse_",
    ] {
        assert!(
            !code.contains(factory),
            "controllers-only path names {factory}"
        );
    }
}

#[test]
fn a_branch_failing_on_the_hosts_ended_close_is_a_normal_end() {
    let closed = |reason: &'static [u8]| {
        Some(quinn::ConnectionError::ApplicationClosed(
            quinn::ApplicationClose {
                error_code: 0u32.into(),
                reason: Bytes::from_static(reason),
            },
        ))
    };
    let lost = || Err(anyhow::anyhow!("controller feedback ended"));
    let ended = controller_attachments::ENDED;
    assert_eq!(settle(lost(), closed(ended), false).unwrap(), "ended");
    assert!(settle(lost(), closed(b"other"), false).is_err());
    assert!(settle(lost(), None, false).is_err());
    assert!(
        settle(lost(), closed(ended), true).is_err(),
        "a refusal stays failed"
    );
    assert_eq!(settle(Ok("home"), closed(ended), false).unwrap(), "home");
}
