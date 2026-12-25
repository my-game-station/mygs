use super::*;
use std::path::PathBuf;

fn bit(b: SDL_GamepadButton) -> u32 {
    1 << b.0
}

#[test]
fn sdl_buttons_map_to_the_canonical_bits() {
    let table = [
        (SDL_GAMEPAD_BUTTON_SOUTH, 0),
        (SDL_GAMEPAD_BUTTON_EAST, 1),
        (SDL_GAMEPAD_BUTTON_WEST, 2),
        (SDL_GAMEPAD_BUTTON_NORTH, 3),
        (SDL_GAMEPAD_BUTTON_LEFT_SHOULDER, 4),
        (SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER, 5),
        (SDL_GAMEPAD_BUTTON_BACK, 6),
        (SDL_GAMEPAD_BUTTON_START, 7),
        (SDL_GAMEPAD_BUTTON_GUIDE, 8),
        (SDL_GAMEPAD_BUTTON_LEFT_STICK, 9),
        (SDL_GAMEPAD_BUTTON_RIGHT_STICK, 10),
        (SDL_GAMEPAD_BUTTON_TOUCHPAD, 13),
        (SDL_GAMEPAD_BUTTON_MISC1, 14),
        (SDL_GAMEPAD_BUTTON_RIGHT_PADDLE1, 16),
        (SDL_GAMEPAD_BUTTON_LEFT_PADDLE1, 17),
        (SDL_GAMEPAD_BUTTON_RIGHT_PADDLE2, 18),
        (SDL_GAMEPAD_BUTTON_LEFT_PADDLE2, 19),
    ];
    for (sdl, canonical) in table {
        let state = to_state(&PadReading {
            buttons: bit(sdl),
            ..Default::default()
        });
        assert_eq!(state.buttons, 1 << canonical, "{sdl:?}");
    }
    // D-pad buttons travel only as `dpad`; the trigger bits come from the axes.
    let pad = bit(SDL_GAMEPAD_BUTTON_DPAD_UP) | bit(SDL_GAMEPAD_BUTTON_DPAD_LEFT);
    assert_eq!(dpad(pad), [-1, -1]);
    assert_eq!(
        dpad(bit(SDL_GAMEPAD_BUTTON_DPAD_DOWN) | bit(SDL_GAMEPAD_BUTTON_DPAD_RIGHT)),
        [1, 1]
    );
    let state = to_state(&PadReading {
        buttons: pad,
        dpad: dpad(pad),
        triggers: [0.13, 0.12],
        ..Default::default()
    });
    assert_eq!(state.buttons, 1 << 11);
    assert_eq!(state.dpad, [-1, -1]);
    assert_eq!(state.triggers, [0.13, 0.12]);
    state.validate().unwrap();
}

#[test]
fn sticks_motion_and_touch_reach_the_state_in_range() {
    let state = to_state(&PadReading {
        sticks: [-1.2, 0.5, 0.25, 1.0],
        gyro: Some([1., -2., 99.]),
        accel: Some([0., 9.8, 0.]),
        touches: vec![TouchContact {
            id: 0,
            x: 1.5,
            y: 0.5,
            pressure: 1.,
        }],
        timestamp_ns: 7,
        ..Default::default()
    });
    assert_eq!(state.left_stick, [-1., 0.5]);
    assert_eq!(state.right_stick, [0.25, 1.]);
    assert_eq!(state.gyro, Some([1., -2., 40.]));
    assert_eq!(state.acceleration, Some([0., 9.8, 0.]));
    assert_eq!(state.motion_frame, Some(myinput::MotionFrame::Controller));
    assert_eq!(state.motion_timestamp_ns, Some(7));
    assert_eq!(state.touchpad[0].x, 1.);
    state.validate().unwrap();
    let still = to_state(&PadReading::default());
    assert_eq!(
        (still.motion_frame, still.motion_timestamp_ns),
        (None, None)
    );
}

#[test]
fn a_fifth_controller_gets_no_slot() {
    let mut t = SlotTable::default();
    for id in ["a", "b", "c", "d"] {
        assert!(t.join(id).is_some());
    }
    assert_eq!(t.join("e"), None);
    t.leave("c");
    assert_eq!(t.join("e"), Some((2, 2)));
}

#[test]
fn both_lanes_hash_the_same_dualsense_serial() {
    // Feature report 9: id, then the address least significant byte first.
    let report = [
        9, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    let serial = address_serial(&report[1..7]);
    assert_eq!(serial, "11-22-33-44-55-66"); // what SDL's HIDAPI PS5 driver reports
    let id = identity(0x054c, 0x0ce6, &serial);
    assert_eq!(id.len(), 64);
    assert!(
        id.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    assert_eq!(id, identity(0x054c, 0x0ce6, "11-22-33-44-55-66"));
    assert_ne!(id, identity(0x054c, 0x0df2, &serial));
    // sha256("054c:0ce6:11-22-33-44-55-66")
    assert_eq!(
        id,
        "ac6b8334db8765329cb45d3b9c9617bced0d1375a84d030a3dc6b1864f73cd56"
    );
}

#[test]
fn sdl_types_become_controller_types() {
    use ControllerType::*;
    for (sdl, product, kind) in [
        (SDL_GAMEPAD_TYPE_PS5, 0x0ce6, Dualsense),
        (SDL_GAMEPAD_TYPE_PS5, 0x0df2, DualsenseEdge),
        (SDL_GAMEPAD_TYPE_PS4, 0x09cc, Dualshock4),
        (SDL_GAMEPAD_TYPE_XBOX360, 0, Xbox),
        (SDL_GAMEPAD_TYPE_XBOXONE, 0, Xbox),
        (SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_PRO, 0, SwitchPro),
        (SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_PAIR, 0, SwitchPro),
        (
            SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_LEFT,
            0x2006,
            SwitchPro,
        ),
        (
            SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_RIGHT,
            0x2007,
            SwitchPro,
        ),
        (SDL_GAMEPAD_TYPE_STEAM, 0, Steam),
        (SDL_GAMEPAD_TYPE_PS3, 0, Generic),
        (SDL_GAMEPAD_TYPE_STANDARD, 0, Generic),
    ] {
        assert_eq!(controller_type(sdl, product), kind, "{sdl:?}");
    }
}

#[test]
fn a_joy_con_pair_is_named_by_both_halves() {
    let half = |product, serial: &str| (product, serial.to_owned());
    let (l, r, l2, r2) = ("aa-01", "aa-02", "bb-01", "bb-02");
    let pair = |halves: &[(u16, String)]| joycon_pair_serial(halves);
    let same = pair(&[half(0x2006, l), half(0x2007, r)]);
    assert_eq!(same.as_deref(), Some("aa-01,aa-02"));
    // Reconnected, listed in another order or twice: the same pair.
    let again = pair(&[half(0x2007, r), half(0x2006, l), half(0x2006, l)]);
    assert_eq!(again, same);
    // Either half replaced: another controller.
    let left_replaced = pair(&[half(0x2006, l2), half(0x2007, r)]);
    let right_replaced = pair(&[half(0x2006, l), half(0x2007, r2)]);
    assert!(left_replaced.is_some() && left_replaced != same);
    assert!(right_replaced.is_some() && right_replaced != same && right_replaced != left_replaced);
    // Ambiguous or incomplete: no name from the halves.
    assert_eq!(
        pair(&[half(0x2006, l), half(0x2006, l2), half(0x2007, r)]),
        None
    );
    assert_eq!(pair(&[half(0x2006, l), half(0x2009, r)]), None);
    assert_eq!(pair(&[half(0x2006, l), half(0x2007, "")]), None);
}

#[test]
fn sdl_serial_matches_the_hidapi_form() {
    for given in [
        "11:22:33:44:55:AA",
        "11-22-33-44-55-aa",
        "112233445566"[..0].into(),
        "1122334455aa",
    ] {
        if given.is_empty() {
            continue;
        }
        assert_eq!(
            sdl_serial(ControllerType::Dualsense, given),
            "11-22-33-44-55-aa"
        );
    }
    assert_eq!(sdl_serial(ControllerType::Xbox, "AB:CD"), "AB:CD");
    assert_eq!(sdl_serial(ControllerType::Dualsense, "odd"), "odd");
}

#[test]
fn the_raw_pad_is_skipped_on_its_evdev_nodes_too() {
    let root = std::env::temp_dir().join(format!("mygs-pads-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for node in [
        "input/input7/event12",
        "input/input8/event13",
        "input/input8/mouse2",
    ] {
        std::fs::create_dir_all(root.join("hidraw3/device").join(node)).unwrap();
    }
    let mut found = skip_paths(
        &root,
        std::path::Path::new("/dev"),
        std::path::Path::new("/dev/hidraw3"),
    );
    found.sort();
    assert_eq!(
        found,
        ["/dev/hidraw3", "/dev/input/event12", "/dev/input/event13"].map(std::path::PathBuf::from)
    );
    std::fs::remove_dir_all(root).unwrap();
}

fn pad(vendor: u16, product: u16, bus: u16, path: Option<&str>) -> PadIdInfo {
    PadIdInfo {
        vendor,
        product,
        bus,
        path: path.map(Into::into),
    }
}
fn relayed(identity_from_address: bool) -> RawPad {
    RawPad {
        paths: vec!["/dev/hidraw3".into(), "/dev/input/event12".into()],
        identity_from_address,
        identity: (0x054c, 0x0ce6),
    }
}

#[test]
fn the_relayed_dualsense_is_refused_before_sdl_opens_it() {
    let raw = relayed(true);
    // Its own nodes, whichever SDL driver lists it.
    assert!(refuse_as_raw(
        &pad(0x054c, 0x0ce6, 3, Some("/dev/hidraw3")),
        Some(&raw)
    ));
    assert!(refuse_as_raw(
        &pad(0x054c, 0x0ce6, 3, Some("/dev/input/event12")),
        Some(&raw)
    ));
    // A wired DualSense without a path could be it: refused, never opened.
    assert!(refuse_as_raw(&pad(0x054c, 0x0ce6, 3, None), Some(&raw)));
    // Another wired DualSense on its own node is told apart after open by its address.
    assert!(!refuse_as_raw(
        &pad(0x054c, 0x0ce6, 3, Some("/dev/hidraw7")),
        Some(&raw)
    ));
    // Without the address it cannot be told apart: refused.
    assert!(refuse_as_raw(
        &pad(0x054c, 0x0ce6, 3, Some("/dev/hidraw7")),
        Some(&relayed(false))
    ));
    // A Bluetooth DualSense without an address may also be the relayed one.
    assert!(refuse_as_raw(
        &pad(0x054c, 0x0ce6, 5, None),
        Some(&relayed(false))
    ));
    // A pathless pad of another raw family is never the relayed DualSense; the other way
    // round, a raw DualShock 4 never hides a pathless DualSense or Edge.
    for (vendor, product) in [(0x054c, 0x0df2), (0x054c, 0x05c4), (0x054c, 0x09cc)] {
        assert!(!refuse_as_raw(
            &pad(vendor, product, 3, None),
            Some(&relayed(false))
        ));
    }
    let ds4 = RawPad {
        identity: (0x054c, 0x09cc),
        ..relayed(false)
    };
    assert!(refuse_as_raw(&pad(0x054c, 0x09cc, 5, None), Some(&ds4)));
    assert!(!refuse_as_raw(&pad(0x054c, 0x0ce6, 3, None), Some(&ds4)));
    assert!(!refuse_as_raw(&pad(0x054c, 0x0df2, 5, None), Some(&ds4)));
    // An Xbox pad is never refused; nothing is refused without a relayed pad.
    assert!(!refuse_as_raw(
        &pad(0x045e, 0x0b13, 3, None),
        Some(&relayed(false))
    ));
    assert!(!refuse_as_raw(
        &pad(0x054c, 0x0ce6, 3, Some("/dev/hidraw3")),
        None
    ));
}

#[test]
fn a_dualsense_on_either_bus_connected_during_play_goes_raw() {
    let wired = pad(0x054c, 0x0ce6, 3, Some("/dev/hidraw7"));
    assert!(takes_raw_lane(&wired, None, true));
    assert!(takes_raw_lane(&pad(0x054c, 0x0ce6, 3, None), None, true));
    // Not when the raw lane is switched off (MYGS_NATIVE_DUALSENSE=0, a failed open).
    assert!(!takes_raw_lane(&wired, None, false));
    assert!(takes_raw_lane(
        &pad(0x054c, 0x0ce6, 5, Some("/dev/hidraw8")),
        None,
        true
    ));
    // Every raw family takes it too, on either bus (`raw_family`).
    for (product, bus) in [(0x0df2, 3), (0x0df2, 5), (0x05c4, 3), (0x09cc, 5)] {
        assert!(takes_raw_lane(&pad(0x054c, product, bus, None), None, true));
    }
    // Other pads, the DualShock 4 dongle and other buses stay on the typed lane.
    for other in [
        pad(0x054c, 0x0ba0, 3, Some("/dev/hidraw7")),
        pad(0x054c, 0x0ce6, 4, None),
        pad(0x045e, 0x0b13, 3, None),
    ] {
        assert!(!takes_raw_lane(&other, None, true));
    }
    // Opened raw, it takes a slot by the rules and is announced with its offer.
    let (mut slots, mut raw, _) = relayed_lane();
    assert_eq!(raw.arrival.slot, 0);
    let announced = raw.announce().expect("announced");
    assert!(announced.raw.is_some() && !raw.ready());
    raw.seated(announced.slot, announced.generation);
    assert!(raw.ready());
    assert!(refuse_as_raw(
        &pad(0x054c, 0x0ce6, 3, Some("/dev/hidraw3")),
        raw.refusal().as_ref()
    ));
    assert_eq!(slots.join("xbox"), Some((1, 1)));
}

#[test]
fn a_second_dualsense_on_either_bus_stays_typed() -> Result<()> {
    use anyhow::Context;
    let (mut slots, mut raw, caps) = relayed_lane();
    raw.launched();
    for bus in [3, 5] {
        let second = pad(0x054c, 0x0ce6, bus, Some("/dev/hidraw7"));
        assert!(!takes_raw_lane(&second, Some(&raw), true));
        assert!(!refuse_as_raw(&second, raw.refusal().as_ref()));
    }
    // Its distinct address is seated typed in the next slot on either bus.
    let typed = seat_pad(
        &mut slots,
        Some(&mut raw),
        identity(0x054c, 0x0ce6, "aa-bb-cc-dd-ee-ff"),
        ControllerType::Dualsense,
        caps,
    )?
    .context("seated")?;
    assert_eq!((typed.slot, typed.raw.is_none()), (1, true));
    Ok(())
}

fn offer(features: &[(u8, Vec<u8>)]) -> DualSenseHidOffer {
    DualSenseHidOffer {
        session_id: String::new(),
        vendor: 0x054c,
        product: 0x0ce6,
        usb_version: 0x100,
        descriptor: vec![],
        features: features.iter().cloned().collect(),
    }
}

#[test]
fn the_relayed_dualsense_joins_first_and_keeps_slot_zero() {
    let mut slots = SlotTable::default();
    let mut report = vec![0u8; 20];
    report[..7].copy_from_slice(&[9, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
    let (arrival, raw) = raw_arrival(
        &mut slots,
        offer(&[(9, report)]),
        vec!["/dev/hidraw3".into()],
    )
    .unwrap();
    assert_eq!((arrival.slot, arrival.generation), (0, 1));
    assert_eq!(
        arrival.identity,
        identity(0x054c, 0x0ce6, "11-22-33-44-55-66")
    );
    assert!(arrival.raw.is_some() && raw.identity_from_address);
    assert_eq!(raw.paths[0], PathBuf::from("/dev/hidraw3"));
    assert_eq!(slots.join("next pad"), Some((1, 1)));
    let (_, raw) = raw_arrival(
        &mut SlotTable::default(),
        offer(&[]),
        vec!["/dev/hidraw3".into()],
    )
    .unwrap();
    assert!(!raw.identity_from_address);
}

#[test]
fn a_lost_raw_controller_returns_on_the_typed_lane_in_its_slot() -> Result<()> {
    use anyhow::Context;
    let (mut slots, mut raw, caps) = relayed_lane();
    raw.launched();
    assert!(
        raw.ready() && raw.announce().is_none(),
        "the launch announced it"
    );
    // The same controller as SDL names it on Bluetooth (both lanes hash the address).
    let me = identity(0x054c, 0x0ce6, "11-22-33-44-55-66");
    let wired = pad(0x054c, 0x0ce6, 3, Some("/dev/hidraw3"));
    let mut refused = std::collections::HashSet::from([7]);
    // On USB SDL never seats it.
    assert!(refuse_as_raw(&wired, raw.refusal().as_ref()));
    let seat = |slots: &mut SlotTable, raw: &mut RawLane| {
        seat_pad(
            slots,
            Some(raw),
            me.clone(),
            ControllerType::Dualsense,
            caps.clone(),
        )
    };
    assert_eq!(seat(&mut slots, &mut raw)?, None);
    // Neither raw form opened: SDL may open either bus as the typed fallback.
    assert!(!raw.link(false, false, &mut refused, &mut slots));
    assert!(refused.is_empty() && !raw.ready());
    let bluetooth = pad(0x054c, 0x0ce6, 5, Some("/dev/hidraw8"));
    assert!(!refuse_as_raw(&bluetooth, raw.refusal().as_ref()));
    for node in [Some("/dev/hidraw5"), None] {
        assert!(!refuse_as_raw(
            &pad(0x054c, 0x0ce6, 3, node),
            raw.refusal().as_ref()
        ));
    }
    let typed = seat(&mut slots, &mut raw)?.context("seated")?;
    assert_eq!((typed.slot, typed.generation), (0, 2));
    assert_eq!(typed.kind, ControllerType::Dualsense);
    assert!(typed.raw.is_none() && raw.announce().is_none());
    // Back on USB at another node: the SDL pad's id is refused again and the same slot
    // is announced once more, raw; raw input waits for the host's reply.
    assert!(raw.link(true, false, &mut refused, &mut slots));
    raw.returned(&mut refused, &mut slots, &[9], vec!["/dev/hidraw5".into()]);
    assert!(refused.contains(&9));
    let new_node = pad(0x054c, 0x0ce6, 3, Some("/dev/hidraw5"));
    assert!(refuse_as_raw(&new_node, raw.refusal().as_ref()));
    let back = raw.announce().context("announced")?;
    assert_eq!((back.slot, back.generation), (0, 3));
    assert!(back.raw.is_some() && raw.announce().is_none());
    assert!(!raw.ready());
    raw.seated(0, 2);
    assert!(!raw.ready(), "an older seat");
    raw.seated(0, 3);
    assert!(raw.ready());
    assert_eq!(seat(&mut slots, &mut raw)?, None, "refused again on USB");
    Ok(())
}

fn relayed_lane() -> (SlotTable, RawLane, ArrivalCapabilities) {
    let mut slots = SlotTable::default();
    let mut report = vec![0u8; 20];
    report[..7].copy_from_slice(&[9, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
    let (arrival, relayed) = raw_arrival(
        &mut slots,
        offer(&[(9, report)]),
        vec!["/dev/hidraw3".into()],
    )
    .unwrap();
    let caps = arrival.capabilities.clone();
    (slots, RawLane::new(arrival, relayed), caps)
}

#[test]
fn changing_the_physical_bus_stays_raw_in_the_same_slot_and_generation() {
    for (old_bus, new_bus) in [(3, 5), (5, 3)] {
        let (mut slots, mut raw, _) = relayed_lane();
        raw.launched();
        let mut refused = std::collections::HashSet::from([7]);
        assert!(!raw.link(false, true, &mut refused, &mut slots));
        assert!(!raw.ready(), "no raw input while the new form opens");
        assert!(raw.announce().is_none());
        assert!(refuse_as_raw(
            &pad(0x054c, 0x0ce6, old_bus, Some("/dev/hidraw3")),
            raw.refusal().as_ref()
        ));
        assert!(raw.link(true, false, &mut refused, &mut slots));
        raw.returned(&mut refused, &mut slots, &[], vec!["/dev/hidraw8".into()]);
        assert!(raw.ready() && raw.announce().is_none());
        assert_eq!((raw.arrival.slot, raw.arrival.generation), (0, 1));
        assert!(refuse_as_raw(
            &pad(0x054c, 0x0ce6, new_bus, Some("/dev/hidraw8")),
            raw.refusal().as_ref()
        ));
        assert_eq!(slots.join("next pad"), Some((1, 1)));
    }
}

#[test]
fn only_an_exhausted_raw_probe_allows_either_bus_to_play_typed() -> Result<()> {
    let (mut slots, mut raw, caps) = relayed_lane();
    raw.launched();
    let mut refused = std::collections::HashSet::from([7]);
    raw.link(false, true, &mut refused, &mut slots);
    // A pending open holds player one; another controller is still player two.
    assert_eq!(slots.join("second"), Some((1, 1)));
    raw.link(false, false, &mut refused, &mut slots);
    assert!(refused.is_empty() && !raw.ready());
    for bus in [3, 5] {
        assert!(!refuse_as_raw(
            &pad(0x054c, 0x0ce6, bus, None),
            raw.refusal().as_ref()
        ));
    }
    let who = raw.arrival.identity.clone();
    let typed = seat_pad(
        &mut slots,
        Some(&mut raw),
        who,
        ControllerType::Dualsense,
        caps,
    )?
    .unwrap();
    assert_eq!((typed.slot, typed.generation), (0, 2));
    // Retrying in the background must not close/promote the still-playing SDL pad.
    assert!(!raw.link(false, true, &mut refused, &mut slots));
    assert!(!raw.ready() && raw.announce().is_none() && raw.refusal().is_none());
    assert!(raw.link(true, false, &mut refused, &mut slots));
    raw.returned(&mut refused, &mut slots, &[9], vec!["/dev/hidraw8".into()]);
    let back = raw.announce().unwrap();
    assert_eq!((back.slot, back.generation), (0, 3));
    assert!(back.raw.is_some() && refused.contains(&9) && !raw.ready());
    Ok(())
}

#[test]
fn a_lone_wired_replug_keeps_slot_zero_without_announcing() {
    let (mut slots, mut raw, _) = relayed_lane();
    raw.launched();
    let mut refused = Default::default();
    assert!(!raw.link(false, false, &mut refused, &mut slots));
    assert!(raw.link(true, false, &mut refused, &mut slots));
    raw.returned(&mut refused, &mut slots, &[], vec!["/dev/hidraw5".into()]);
    // As in 0.4.1: no announcement, no hold-back, the same generation.
    assert!(raw.announce().is_none());
    assert!(raw.ready());
    assert_eq!((raw.arrival.slot, raw.arrival.generation), (0, 1));
    assert!(
        !raw.link(true, false, &mut refused, &mut slots),
        "nothing changes while it stays"
    );
    assert_eq!(
        slots.join("next pad"),
        Some((1, 1)),
        "slot 0 is its own again"
    );
}

/// Player numbers follow the console rule: a new controller takes the lowest slot whose
/// controller is gone, before a slot never used.
#[test]
fn a_new_controller_takes_the_lowest_free_slot() -> Result<()> {
    use anyhow::Context;
    let (mut slots, mut raw, caps) = relayed_lane();
    raw.launched();
    let mut refused = Default::default();
    // The DualSense playing raw in slot 0 is unplugged; an Xbox pad is plugged in alone.
    assert!(!raw.link(false, false, &mut refused, &mut slots));
    let xbox = seat_pad(
        &mut slots,
        Some(&mut raw),
        "xbox".into(),
        ControllerType::Xbox,
        caps,
    )?
    .context("seated")?;
    assert_eq!((xbox.slot, xbox.generation), (0, 2));
    let mut t = SlotTable::default();
    for id in ["a", "b", "c"] {
        t.join(id);
    }
    t.leave("b");
    t.leave("a");
    assert_eq!(t.join("d"), Some((0, 2)));
    assert_eq!(t.join("e"), Some((1, 2)));
    assert_eq!(t.join("f"), Some((3, 1)));
    assert_eq!(t.join("a"), None, "a's slot went to d");
    Ok(())
}

#[test]
fn with_nobody_playing_the_first_controller_is_player_one() {
    let mut t = SlotTable::default();
    assert_eq!(t.join("xbox"), Some((0, 1)));
    assert_eq!(t.join("dualsense"), Some((1, 1)));
    t.leave("xbox");
    t.leave("dualsense");
    assert_eq!(t.join("dualsense"), Some((0, 2)));
    // Its old seat is not its own any more: the Xbox pad comes back as player 2.
    assert_eq!(t.join("xbox"), Some((1, 2)));
    t.leave("dualsense");
    assert_eq!(t.join("dualsense"), Some((0, 3)), "player 1 again");
    // The same on the raw lane: a relayed DualSense in slot 1 replugged alone is player 1,
    // announced again.
    let (mut slots, mut raw, _) = relayed_lane();
    slots.leave(&raw.arrival.identity);
    slots.join("xbox");
    let mut refused = Default::default();
    raw.returned(&mut refused, &mut slots, &[], vec![]);
    raw.announce();
    raw.seated(raw.arrival.slot, raw.arrival.generation);
    assert_eq!(raw.arrival.slot, 1);
    slots.leave("xbox");
    assert!(!raw.link(false, false, &mut refused, &mut slots));
    assert!(raw.link(true, false, &mut refused, &mut slots));
    raw.returned(&mut refused, &mut slots, &[], vec![]);
    let back = raw.announce().expect("announced");
    assert_eq!(back.slot, 0);
    assert!(back.raw.is_some() && !raw.ready());
}

#[test]
fn the_player_number_examples_hold() {
    // A friend's controller (player 2) drops and reconnects while you keep playing.
    let mut t = SlotTable::default();
    t.join("you");
    t.join("friend");
    t.leave("friend");
    assert_eq!(t.join("friend").map(|s| s.0), Some(1));
    assert_eq!(t.join("you").map(|s| s.0), Some(0));
    // Your controller (player 1) runs out of battery and you pick up another one.
    let mut t = SlotTable::default();
    t.join("you");
    t.join("friend");
    t.leave("you");
    assert_eq!(t.join("another").map(|s| s.0), Some(0));
    assert_eq!(t.join("friend").map(|s| s.0), Some(1));
    // While the friend's controller is away, a third controller is plugged in.
    let mut t = SlotTable::default();
    t.join("you");
    t.join("friend");
    t.leave("friend");
    assert_eq!(t.join("third").map(|s| s.0), Some(1));
    assert_eq!(t.join("friend").map(|s| s.0), Some(2));
    // Everyone unplugs, then one controller is plugged in.
    let mut t = SlotTable::default();
    for who in ["you", "friend", "third"] {
        t.join(who);
    }
    for who in ["you", "friend", "third"] {
        t.leave(who);
    }
    assert_eq!(t.join("third").map(|s| s.0), Some(0));
    // A wired DualSense is unplugged and replugged with nothing else in between.
    let (mut slots, mut raw, _) = relayed_lane();
    raw.launched();
    let mut refused = Default::default();
    raw.link(false, false, &mut refused, &mut slots);
    raw.link(true, false, &mut refused, &mut slots);
    raw.returned(&mut refused, &mut slots, &[], vec![]);
    assert!(raw.announce().is_none() && raw.ready());
    assert_eq!((raw.arrival.slot, raw.arrival.generation), (0, 1));
    // A fifth controller is refused (rule 4).
    let mut t = SlotTable::default();
    for who in ["a", "b", "c", "d"] {
        t.join(who);
    }
    assert_eq!(t.join("e"), None);
}

#[test]
fn a_returning_controller_gets_its_old_slot_only_if_still_free() -> Result<()> {
    use anyhow::Context;
    let me = identity(0x054c, 0x0ce6, "11-22-33-44-55-66");
    let mut refused = Default::default();
    let seat = |slots: &mut SlotTable, raw: &mut RawLane, who: &str, kind, caps| {
        seat_pad(slots, Some(raw), who.into(), kind, caps)
    };
    // Unplugged, back by Bluetooth with nothing in between: its own slot.
    let (mut slots, mut raw, caps) = relayed_lane();
    raw.launched();
    raw.link(false, false, &mut refused, &mut slots);
    let back = seat(
        &mut slots,
        &mut raw,
        &me,
        ControllerType::Dualsense,
        caps.clone(),
    )?
    .context("seated")?;
    assert_eq!((back.slot, back.generation), (0, 2));
    // An Xbox pad took slot 0 meanwhile: the DualSense takes the lowest free slot.
    let (mut slots, mut raw, caps) = relayed_lane();
    raw.launched();
    raw.link(false, false, &mut refused, &mut slots);
    seat(
        &mut slots,
        &mut raw,
        "xbox",
        ControllerType::Xbox,
        caps.clone(),
    )?;
    let back = seat(
        &mut slots,
        &mut raw,
        &me,
        ControllerType::Dualsense,
        caps.clone(),
    )?
    .context("seated")?;
    assert_eq!((back.slot, back.generation), (1, 1));
    // The same, back on USB: announced raw in slot 1; raw input waits for the host.
    let (mut slots, mut raw, caps) = relayed_lane();
    raw.launched();
    raw.link(false, false, &mut refused, &mut slots);
    seat(&mut slots, &mut raw, "xbox", ControllerType::Xbox, caps)?;
    assert!(raw.link(true, false, &mut refused, &mut slots));
    raw.returned(&mut refused, &mut slots, &[], vec![]);
    let back = raw.announce().context("announced")?;
    assert_eq!((back.slot, back.generation), (1, 1));
    assert!(back.raw.is_some() && !raw.ready());
    Ok(())
}

#[test]
fn a_refused_return_falls_back_to_the_typed_lane() -> Result<()> {
    let (mut slots, mut raw, caps) = relayed_lane();
    raw.launched();
    let mut refused = Default::default();
    raw.link(false, false, &mut refused, &mut slots);
    let me = raw.arrival.identity.clone();
    seat_pad(
        &mut slots,
        Some(&mut raw),
        me.clone(),
        ControllerType::Dualsense,
        caps.clone(),
    )?;
    raw.link(true, false, &mut refused, &mut slots);
    raw.returned(&mut refused, &mut slots, &[9], vec![]);
    let back = raw.announce().unwrap();
    // A reply for another batch changes nothing.
    let mut other = back.clone();
    other.generation = 1;
    assert!(!raw.return_refused(&[other], &mut refused));
    // Generations count per slot. A delayed refusal for another slot is stale.
    let mut previous_slot = back.clone();
    previous_slot.slot += 1;
    assert!(!raw.return_refused(&[previous_slot], &mut refused));
    // The host refused it, or the request failed: SDL may open it, even on USB.
    assert!(raw.return_refused(&[back], &mut refused));
    assert!(refused.is_empty() && !raw.ready());
    let wired = pad(0x054c, 0x0ce6, 3, Some("/dev/hidraw5"));
    assert!(!refuse_as_raw(&wired, raw.refusal().as_ref()));
    let typed = seat_pad(
        &mut slots,
        Some(&mut raw),
        me,
        ControllerType::Dualsense,
        caps,
    )?;
    assert_eq!(typed.map(|a| (a.slot, a.generation)), Some((0, 4)));
    // No retry while it stays on the cable; the next replug tries raw again.
    assert!(!raw.link(true, false, &mut refused, &mut slots));
    assert!(!raw.link(false, false, &mut refused, &mut slots));
    assert!(raw.link(true, false, &mut refused, &mut slots));
    raw.returned(&mut refused, &mut slots, &[], vec![]);
    assert!(raw.announce().is_some_and(|a| a.raw.is_some()));
    Ok(())
}

#[test]
fn a_refused_raw_lane_retries_after_disconnect_even_while_another_form_is_probing() -> Result<()> {
    let (mut slots, mut raw, caps) = relayed_lane();
    let mut refused = std::collections::HashSet::from([7]);
    let waiting = raw.announce().unwrap();
    assert!(raw.return_refused(&[waiting], &mut refused));
    assert!(!raw.ready() && raw.refusal().is_none());
    assert!(
        !raw.link(true, false, &mut refused, &mut slots),
        "refusal lasts while this physical link stays"
    );
    let me = raw.arrival.identity.clone();
    let typed = seat_pad(
        &mut slots,
        Some(&mut raw),
        me,
        ControllerType::Dualsense,
        caps,
    )?
    .unwrap();
    assert!(!raw.link(false, true, &mut refused, &mut slots));
    assert!(
        !raw.ready() && raw.announce().is_none() && raw.refusal().is_none(),
        "a pending probe does not promote typed SDL"
    );
    let (other_slot, _) = slots.join("another pad").unwrap();
    assert_ne!(other_slot, typed.slot, "SDL still owns its typed slot");
    assert!(
        raw.link(true, false, &mut refused, &mut slots),
        "successful alternate form must reclaim SDL"
    );
    raw.returned(&mut refused, &mut slots, &[9], vec!["/dev/hidraw8".into()]);
    assert!(refused.contains(&9));
    assert!(raw.refusal().is_some());
    let back = raw
        .announce()
        .expect("raw arrival is reannounced after the old refusal");
    assert!(back.raw.is_some());
    assert!(back.generation > typed.generation);
    assert!(!raw.ready(), "wait for the fresh raw admission");
    raw.seated(back.slot, back.generation);
    assert!(raw.ready());
    Ok(())
}

#[test]
fn a_resumed_client_announces_its_raw_controller_and_waits() {
    // Without a launch carrying `controllers`, the host may hold the slot typed or not
    // at all: the raw pad is announced with its offer, raw input waits for the reply.
    let (_, mut raw, _) = relayed_lane();
    let first = raw.announce().unwrap();
    assert!(first.raw.is_some() && raw.announce().is_none());
    assert!(!raw.ready());
    raw.seated(first.slot, first.generation);
    assert!(raw.ready());
    // A launch that carried it has nothing to announce.
    let (_, mut launched, _) = relayed_lane();
    launched.launched();
    assert!(launched.announce().is_none() && launched.ready());
}

#[derive(Default)]
struct Record(Vec<String>);
impl PadOutput for Record {
    fn rumble(&mut self, strong: u16, weak: u16, ms: u32) {
        self.0.push(format!("rumble {strong} {weak} {ms}"));
    }
    fn trigger_rumble(&mut self, left: u16, right: u16, ms: u32) {
        self.0.push(format!("trigger_rumble {left} {right} {ms}"));
    }
    fn light(&mut self, rgb: [u8; 3]) {
        self.0.push(format!("light {rgb:?}"));
    }
    fn player(&mut self, mask: u8) {
        self.0.push(format!("player {mask}"));
    }
    fn triggers(&mut self, left: &[u8], right: &[u8]) {
        self.0.push(format!("triggers {left:?} {right:?}"));
    }
}
fn effect(mode: u8) -> Feedback {
    let block = |m| [m, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10].to_vec();
    Feedback::AdaptiveTriggers {
        left: block(mode),
        right: block(mode + 1),
    }
}

#[test]
fn feedback_goes_to_its_own_slot_only() {
    let mut router = FeedbackRouter::default();
    let (mut zero, mut one) = (Record::default(), Record::default());
    let light = Feedback::Light { rgb: [1, 2, 3] };
    router.route(0, 1, &light, Some(1), &mut zero);
    router.route(1, 4, &light, Some(4), &mut one);
    // No pad seated in slot 2: dropped.
    router.route(2, 1, &light, None, &mut one);
    assert_eq!(zero.0, ["light [1, 2, 3]"]);
    assert_eq!(one.0, ["light [1, 2, 3]"]);
    // Forgetting slot 0 leaves slot 1's state alone.
    router.forget(0);
    router.route(0, 1, &light, Some(1), &mut zero);
    router.route(1, 4, &light, Some(4), &mut one);
    assert_eq!(zero.0.len(), 2);
    assert_eq!(one.0.len(), 1);
    router.route(
        1,
        4,
        &Feedback::PlayerLeds { mask: 0x0a },
        Some(4),
        &mut one,
    );
    assert_eq!(one.0[1], "player 10");
}

#[test]
fn an_unchanged_trigger_effect_is_not_rewritten() {
    let mut router = FeedbackRouter::default();
    let mut out = Record::default();
    router.route(0, 1, &effect(1), Some(1), &mut out);
    router.route(0, 1, &effect(1), Some(1), &mut out);
    assert_eq!(out.0.len(), 1);
    router.route(0, 1, &effect(2), Some(1), &mut out);
    assert_eq!(out.0.len(), 2);
    router.forget(0);
    router.route(0, 1, &effect(2), Some(1), &mut out);
    assert_eq!(out.0.len(), 3, "forget makes the next state apply");
}

#[test]
fn rumble_is_always_applied() {
    let mut router = FeedbackRouter::default();
    let mut out = Record::default();
    let rumble = Feedback::Rumble {
        strong: 9,
        weak: 8,
        duration_ms: 500,
    };
    let triggers = Feedback::TriggerRumble {
        left: 7,
        right: 6,
        duration_ms: 500,
    };
    for _ in 0..2 {
        router.route(0, 1, &rumble, Some(1), &mut out);
        router.route(0, 1, &triggers, Some(1), &mut out);
    }
    assert_eq!(
        out.0,
        [
            "rumble 9 8 500",
            "trigger_rumble 7 6 500",
            "rumble 9 8 500",
            "trigger_rumble 7 6 500"
        ]
    );
}

#[test]
fn feedback_for_an_old_generation_is_dropped() {
    let mut router = FeedbackRouter::default();
    let mut out = Record::default();
    let light = Feedback::Light { rgb: [9, 9, 9] };
    router.route(0, 1, &light, Some(2), &mut out);
    assert!(out.0.is_empty());
    // The dropped one is not remembered: the current pad still gets it.
    router.route(0, 2, &light, Some(2), &mut out);
    assert_eq!(out.0, ["light [9, 9, 9]"]);
}

#[test]
fn player_lights_become_an_sdl_player_index() {
    for (mask, index) in [
        (0, -1),
        (0x04, 0),
        (0x0a, 1),
        (0x15, 2),
        (0x1b, 3),
        (0x1f, 3),
    ] {
        assert_eq!(player_index(mask), index, "{mask:#x}");
    }
}

#[test]
fn the_trigger_packet_matches_the_usb_output_report() {
    let Feedback::AdaptiveTriggers { left, right } = effect(0x21) else {
        unreachable!()
    };
    let report = myinput::DualSenseUsbReport::default()
        .with_feedback(&effect(0x21))
        .unwrap()
        .bytes();
    let packet = ds5_trigger_effect(&left, &right);
    // `with_feedback` sets no other byte for triggers, so the whole body must match.
    assert_eq!(packet[..], report[1..48]);
    assert_eq!(packet[0], 0x0c);
    let only_right = ds5_trigger_effect(&[], &right);
    assert_eq!(only_right[0], 0x04);
    assert_eq!(only_right[10..21], right[..]);
    assert!(only_right[21..32].iter().all(|b| *b == 0));
    let only_left = ds5_trigger_effect(&left, &[]);
    assert_eq!(only_left[0], 0x08);
    assert_eq!(only_left[21..32], left[..]);
}

#[test]
fn a_refused_batch_is_announced_again_one_controller_at_a_time() {
    let pad = |slot: u8, who: &str| ControllerArrival {
        slot,
        generation: 1,
        kind: ControllerType::Xbox,
        identity: who.repeat(32),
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
        raw: None,
    };
    let raw = ControllerArrival {
        raw: Some(myinput::virtual_dualsense::synthetic_offer(
            "ab".repeat(32),
            [2, 0, 0, 0, 0, 1],
        )),
        ..pad(0, "dd")
    };
    let (a, b) = (pad(1, "aa"), pad(2, "bb"));
    let t0 = Instant::now();
    let at = |ms| t0 + Duration::from_millis(ms);
    let mut retries = Retries::default();
    retries.refused(&[raw, a.clone(), b.clone()], t0);
    // At once, one request each; the raw one falls back to the typed lane instead.
    assert_eq!(
        retries.due(t0, |_| true),
        [vec![a.clone()], vec![b.clone()]]
    );
    assert!(retries.due(at(10), |_| true).is_empty());
    // Refused on its own: again after 5 s, not before.
    retries.refused(std::slice::from_ref(&a), at(10));
    assert!(retries.due(at(5009), |_| true).is_empty());
    assert_eq!(retries.due(at(5010), |_| true), [vec![a.clone()]]);
    retries.refused(std::slice::from_ref(&a), at(5010));
    assert!(retries.due(at(6000), |_| true).is_empty());
    // A pad that left is not announced again.
    assert!(retries.due(at(20_000), |_| false).is_empty());
    assert!(retries.due(at(20_000), |_| true).is_empty());
}

#[test]
fn rumble_is_logged_once_when_it_starts_after_silence() {
    let t0 = Instant::now();
    let at = |ms| t0 + Duration::from_millis(ms);
    let mut log = RumbleLog::default();
    assert!(!log.starts(0, t0), "a stop is not a start");
    assert!(log.starts(9, at(10)));
    // Renewals every 100 ms while it plays: no more lines.
    for ms in (110..3000).step_by(100) {
        assert!(!log.starts(9, at(ms)));
    }
    assert!(!log.starts(0, at(3000)));
    assert!(log.starts(5, at(5000)), "again after two quiet seconds");
}

#[test]
fn returning_raw_controller_waits_until_a_player_slot_is_free() {
    let (mut slots, mut raw, _) = relayed_lane();
    raw.launched();
    let mut refused = Default::default();
    raw.link(false, false, &mut refused, &mut slots);
    for player in ["one", "two", "three", "four"] {
        slots.join(player).unwrap();
    }
    assert!(!raw.link(true, false, &mut refused, &mut slots));
    assert!(!raw.ready());
    slots.leave("three");
    assert!(raw.link(true, false, &mut refused, &mut slots));
    raw.returned(&mut refused, &mut slots, &[], vec![]);
    let arrival = raw.announce().unwrap();
    assert_eq!(arrival.slot, 2);
    assert!(!raw.ready());
    raw.seated(arrival.slot, arrival.generation);
    assert!(raw.ready());
}
