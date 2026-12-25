//! The host relay (`Pads::join_on_press`): a pad joins on its first fresh button press,
//! never by being idle, held at start or moved, and never when it is this session's emulator.
use super::trace_tests::{Fake, rescan};
use super::*;
use std::cell::RefCell;
use std::rc::Rc;

const SOUTH: u32 = 1 << SDL_GAMEPAD_BUTTON_SOUTH.0;
const EAST: u32 = 1 << SDL_GAMEPAD_BUTTON_EAST.0;

/// Paths the fake exclusion calls emulators, and those it cannot resolve.
#[derive(Clone, Default)]
struct Emulators(Rc<RefCell<(Vec<String>, Vec<String>)>>);
impl Emulators {
    fn gate(&self) -> JoinOnPress {
        self.gate_with(false)
    }
    fn gate_with(&self, seat_at_open: bool) -> JoinOnPress {
        let known = self.0.clone();
        JoinOnPress {
            emulator: Box::new(move |path: Option<&str>| {
                let path = path?;
                let (emulators, unknown) = &*known.borrow();
                if unknown.iter().any(|p| p == path) {
                    return None;
                }
                Some(emulators.iter().any(|p| p == path))
            }),
            seat_at_open,
            native: vec![],
        }
    }
    fn add(&self, path: &str) {
        self.0.borrow_mut().0.push(path.into());
    }
}
fn host_pads(fake: &Fake, emulators: &Emulators, root: &Path) -> Pads {
    let mut pads = unarmed(fake, emulators, root);
    pads.arm(std::time::Duration::from_secs(3600));
    pads
}
fn unarmed(fake: &Fake, emulators: &Emulators, root: &Path) -> Pads {
    Pads::join_on_press(Box::new(fake.clone()), root, emulators.gate()).unwrap()
}

#[test]
fn a_press_joins_only_after_join_with_controller() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "a");
    let mut pads = unarmed(&fake, &Emulators::default(), root.path());
    pads.poll()?;
    fake.press(10, SOUTH);
    assert!(arrived(&pads.poll()?).is_empty(), "the launcher's presses");
    // Held while Join is chosen: no fresh press yet.
    pads.arm(std::time::Duration::from_secs(3600));
    assert!(arrived(&pads.poll()?).is_empty());
    fake.press(10, 0);
    pads.poll()?;
    fake.press(10, EAST);
    assert_eq!(arrived(&pads.poll()?).len(), 1);
    Ok(())
}
fn arrived(update: &PadsUpdate) -> Vec<(u8, u64)> {
    update
        .arrived
        .iter()
        .flatten()
        .map(|a| (a.slot, a.generation))
        .collect()
}
fn buttons(update: &PadsUpdate) -> Vec<(u8, u32)> {
    update
        .snapshots
        .iter()
        .map(|s| (s.slot, s.state.buttons))
        .collect()
}
fn seat(pads: &mut Pads, update: &PadsUpdate) {
    let arrivals: Vec<_> = update.arrived.iter().flatten().cloned().collect();
    let emulators: Vec<_> = arrivals
        .iter()
        .map(|a| (a.slot, EmulatorKind::Xbox))
        .collect();
    pads.seated_in(&arrivals, &emulators);
}

#[test]
fn an_idle_held_or_moved_pad_never_joins_and_a_fresh_press_joins_once() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    let emulators = Emulators::default();
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "idle");
    fake.plug(11, 0x045e, 0x0b13, ControllerType::Xbox, "held");
    fake.press(11, SOUTH);
    let mut pads = host_pads(&fake, &emulators, root.path());
    assert!(pads.arrivals().is_empty(), "nothing joins at start");
    // Stick noise and triggers are not presses; the held button is no fresh edge.
    fake.0
        .borrow_mut()
        .listed
        .get_mut(&10)
        .unwrap()
        .reading
        .sticks = [0.2, -0.1, 0., 0.];
    for _ in 0..3 {
        let update = pads.poll()?;
        assert!(update.arrived.is_empty() && update.snapshots.is_empty());
    }
    // The held pad releases, then presses East: it joins with that press.
    fake.press(11, 0);
    assert!(pads.poll()?.arrived.is_empty());
    fake.press(11, EAST);
    let update = pads.poll()?;
    assert_eq!(arrived(&update), [(1, 1)]);
    assert!(update.snapshots.is_empty(), "no state before its seat");
    // Released before the seat came back: the press still reaches the game, once, after
    // the game can see its new pad and held long enough for a once-a-frame poll.
    fake.press(11, 0);
    seat(&mut pads, &update);
    assert_eq!(
        buttons(&pads.poll()?),
        [(1, 0)],
        "not before the game sees its pad"
    );
    std::thread::sleep(JOIN_PRESS_DELAY + std::time::Duration::from_millis(5));
    assert_eq!(buttons(&pads.poll()?), [(1, 1 << 1)]);
    assert_eq!(buttons(&pads.poll()?), [(1, 1 << 1)], "held, not one poll");
    std::thread::sleep(JOIN_PRESS_HOLD);
    assert_eq!(buttons(&pads.poll()?), [(1, 0)]);
    assert_eq!(buttons(&pads.poll()?), [(1, 0)], "replayed once");
    assert!(pads.poll()?.arrived.is_empty(), "announced once");
    // Opening and waiting sent the pads nothing.
    assert!(fake.output().is_empty());
    Ok(())
}

#[test]
fn this_sessions_emulators_are_never_opened_even_when_granted_late() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    let emulators = Emulators::default();
    emulators.add("/dev/input/event20");
    fake.plug(20, 0x045e, 0x0b13, ControllerType::Xbox, "emulator");
    fake.plug(
        21,
        0x1234,
        0x5678,
        ControllerType::Generic,
        "Gamepad_Controller",
    );
    // An unresolvable node is not opened now, and is tried again on the next scan.
    emulators.0.borrow_mut().1.push("/dev/input/event22".into());
    fake.plug(22, 0x045e, 0x0b13, ControllerType::Xbox, "unknown");
    let mut pads = host_pads(&fake, &emulators, root.path());
    assert_eq!(
        fake.0.borrow().open.iter().copied().collect::<Vec<_>>(),
        [21]
    );
    // An emulator that appeared before its grant was opened; it is closed on its first
    // press, never announced, and never opened again.
    fake.plug(23, 0x045e, 0x0b13, ControllerType::Xbox, "late");
    rescan(&mut pads);
    pads.poll()?;
    assert!(fake.0.borrow().open.contains(&23));
    emulators.add("/dev/input/event23");
    fake.press(23, SOUTH);
    fake.press(20, SOUTH);
    let update = pads.poll()?;
    assert!(update.arrived.is_empty());
    assert!(!fake.0.borrow().open.contains(&23));
    rescan(&mut pads);
    pads.poll()?;
    assert!(!fake.0.borrow().open.contains(&23) && !fake.0.borrow().open.contains(&20));
    // The phone controller seen through evdev joins on its first press.
    fake.press(21, SOUTH);
    let update = pads.poll()?;
    assert_eq!(update.arrived.len(), 1);
    assert_eq!(update.arrived[0][0].kind, ControllerType::Generic);
    Ok(())
}

#[test]
fn leave_releases_one_pad_until_its_buttons_are_released_then_a_press_rejoins() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    let emulators = Emulators::default();
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "one");
    fake.plug(11, 0x045e, 0x0b13, ControllerType::Xbox, "two");
    let mut pads = host_pads(&fake, &emulators, root.path());
    pads.poll()?;
    fake.press(10, SOUTH);
    fake.press(11, SOUTH);
    let update = pads.poll()?;
    assert_eq!(arrived(&update), [(0, 1), (1, 1)]);
    let first = update.arrived.clone();
    seat(&mut pads, &update);
    pads.poll()?;
    // The second pad is playing past its join delay, still holding South.
    pads.pads[1].press.as_mut().unwrap().replay_at = Some(Instant::now());
    // Leave the first pad with its button still held.
    pads.leave(0, 1);
    let update = pads.poll()?;
    assert_eq!(update.departed, [(0, 1)]);
    assert_eq!(buttons(&update), [(1, 1)], "the other pad plays on");
    assert!(update.arrived.is_empty(), "a held button does not rejoin");
    // A late seat reply for the old generation cannot revive it.
    pads.seated_in(&first[0], &[(0, EmulatorKind::Xbox)]);
    assert_eq!(buttons(&pads.poll()?), [(1, 1)]);
    fake.press(10, 0);
    assert!(pads.poll()?.arrived.is_empty());
    fake.press(10, SOUTH);
    let update = pads.poll()?;
    assert_eq!(
        arrived(&update),
        [(0, 2)],
        "a fresh press, a new generation"
    );
    Ok(())
}

#[test]
fn a_refused_pad_waits_for_another_press_instead_of_retrying() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    let emulators = Emulators::default();
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "fifth");
    let mut pads = host_pads(&fake, &emulators, root.path());
    pads.poll()?;
    fake.press(10, SOUTH);
    let update = pads.poll()?;
    let arrivals: Vec<_> = update.arrived.into_iter().flatten().collect();
    assert_eq!(arrivals.len(), 1);
    pads.not_seated(&arrivals);
    for _ in 0..3 {
        assert!(pads.poll()?.arrived.is_empty(), "no retry while held");
    }
    fake.press(10, 0);
    pads.poll()?;
    fake.press(10, SOUTH);
    assert_eq!(arrived(&pads.poll()?), [(0, 1)]);
    Ok(())
}

#[test]
fn a_join_edge_held_past_seating_reaches_the_game_only_once() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "held");
    fake.press(10, SOUTH);
    let mut pads = host_pads(&fake, &Emulators::default(), root.path());
    pads.poll()?;
    fake.press(10, SOUTH | EAST);
    let update = pads.poll()?;
    let (slot, generation) = arrived(&update)[0];
    seat(&mut pads, &update);
    assert_eq!(buttons(&pads.poll()?), [(slot, SOUTH)]);
    let pending = &mut pads.pads[0].press;
    let from = pending.as_ref().unwrap().replay_at.unwrap();
    assert_eq!(JoinPress::apply(pending, from, 0), EAST);
    assert_eq!(JoinPress::apply(pending, from + JOIN_PRESS_HOLD, 0), 0);
    assert!(pending.is_none());
    pads.leave(slot, generation);
    Ok(())
}

#[test]
fn leaving_before_replay_cancels_the_old_seats_timer() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "pad");
    let mut pads = host_pads(&fake, &Emulators::default(), root.path());
    pads.poll()?;
    fake.press(10, EAST);
    let update = pads.poll()?;
    let (slot, generation) = arrived(&update)[0];
    seat(&mut pads, &update);
    pads.poll()?;
    assert!(pads.pads[0].press.as_ref().unwrap().replay_at.is_some());
    pads.leave(slot, generation);
    assert!(pads.pads[0].press.is_none());
    Ok(())
}

/// Leave before the replay, then rejoin with another press: the new seat replays its own
/// press once, never the old one.
#[test]
fn a_rejoin_after_leave_replays_its_own_press() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "pad");
    let mut pads = host_pads(&fake, &Emulators::default(), root.path());
    pads.poll()?;
    fake.press(10, EAST);
    let update = pads.poll()?;
    let (slot, generation) = arrived(&update)[0];
    seat(&mut pads, &update);
    pads.poll()?;
    pads.leave(slot, generation);
    fake.press(10, 0);
    pads.poll()?;
    fake.press(10, SOUTH);
    let update = pads.poll()?;
    let (slot, rejoined) = arrived(&update)[0];
    assert_ne!(rejoined, generation);
    fake.press(10, 0);
    seat(&mut pads, &update);
    assert_eq!(buttons(&pads.poll()?), [(slot, 0)], "not before the delay");
    std::thread::sleep(JOIN_PRESS_DELAY + std::time::Duration::from_millis(5));
    assert_eq!(buttons(&pads.poll()?), [(slot, SOUTH)], "its own press");
    std::thread::sleep(JOIN_PRESS_HOLD);
    assert_eq!(buttons(&pads.poll()?), [(slot, 0)], "once");
    Ok(())
}

fn at_open(fake: &Fake, emulators: &Emulators, root: &Path, native: Vec<(u16, u16)>) -> Pads {
    let mut gate = emulators.gate_with(true);
    gate.native = native;
    Pads::join_on_press(Box::new(fake.clone()), root, gate).unwrap()
}
/// The next 250 ms scan, then a poll.
fn next_scan(pads: &mut Pads) -> Result<PadsUpdate> {
    rescan(pads);
    pads.poll()
}

/// Local takeover: every connected pad is seated with no press and no replayed join press,
/// once the gate passed again a scan after its open; the session's emulator is never opened;
/// a pad plugged in during play is seated as it arrives.
#[test]
fn seat_at_open_seats_every_pad_without_a_press() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    let emulators = Emulators::default();
    emulators.add("/dev/input/event20");
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "one");
    fake.plug(11, 0x045e, 0x0b13, ControllerType::Xbox, "two");
    fake.press(11, SOUTH);
    fake.plug(20, 0x045e, 0x0b13, ControllerType::Xbox, "emulator");
    let mut pads = at_open(&fake, &emulators, root.path(), vec![]);
    assert!(
        arrived(&pads.poll()?).is_empty(),
        "not before the second check"
    );
    assert!(!pads.settled());
    let update = next_scan(&mut pads)?;
    assert_eq!(
        arrived(&update),
        [(0, 1), (1, 1)],
        "never armed, nothing pressed"
    );
    assert!(pads.settled());
    assert!(!fake.0.borrow().open.contains(&20));
    seat(&mut pads, &update);
    std::thread::sleep(JOIN_PRESS_DELAY + std::time::Duration::from_millis(5));
    assert_eq!(
        buttons(&pads.poll()?),
        [(0, 0), (1, 1)],
        "no join press replayed"
    );
    fake.plug(12, 0x045e, 0x0b13, ControllerType::Xbox, "three");
    next_scan(&mut pads)?;
    assert_eq!(arrived(&next_scan(&mut pads)?), [(2, 1)]);
    Ok(())
}

/// An emulator whose grant came after SDL listed it is opened, and caught by the second check:
/// it is closed and never announced, so the game never sees one pad twice.
#[test]
fn seat_at_open_catches_an_emulator_granted_after_the_first_scan() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    let emulators = Emulators::default();
    fake.plug(30, 0x045e, 0x0b13, ControllerType::Xbox, "late");
    let mut pads = at_open(&fake, &emulators, root.path(), vec![]);
    assert!(fake.0.borrow().open.contains(&30));
    emulators.add("/dev/input/event30");
    assert!(arrived(&next_scan(&mut pads)?).is_empty());
    assert!(!fake.0.borrow().open.contains(&30));
    assert!(arrived(&next_scan(&mut pads)?).is_empty(), "never again");
    Ok(())
}

/// Seats follow udev order (the event node), not SDL's, so they match the seat file; a native
/// family's pad is never opened.
#[test]
fn seat_at_open_seats_in_udev_order_and_leaves_native_families_alone() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "late-node");
    fake.plug(11, 0x045e, 0x0b13, ControllerType::Xbox, "early-node");
    fake.plug(12, 0x054c, 0x0ce6, ControllerType::Dualsense, "native");
    let path = |id: u32, node: &str| {
        fake.0.borrow_mut().listed.get_mut(&id).unwrap().info.path = Some(node.into());
    };
    path(10, "/dev/input/event31");
    path(11, "/dev/input/event7");
    let mut pads = at_open(
        &fake,
        &Emulators::default(),
        root.path(),
        vec![(0x054c, 0x0ce6)],
    );
    assert!(!fake.0.borrow().open.contains(&12));
    let update = next_scan(&mut pads)?;
    let order: Vec<_> = update
        .arrived
        .iter()
        .flatten()
        .map(|a| (a.slot, a.identity.clone()))
        .collect();
    assert_eq!(order.len(), 2);
    assert_eq!(order[0].0, 0);
    // Seat 0 went to event7's pad.
    let early = pads.pads.iter().find(|p| p.id == 11).unwrap();
    assert_eq!(early.arrival.slot, 0);
    Ok(())
}

/// Every seat a game can have is open to the host's own pads, pressed or taken over.
#[test]
fn a_fifth_host_pad_plays() -> Result<()> {
    let root = tempfile::tempdir()?;
    let five = || {
        let fake = Fake::default();
        for id in 10..15 {
            fake.plug(
                id,
                0x045e,
                0x0b13,
                ControllerType::Xbox,
                &format!("pad{id}"),
            );
        }
        fake
    };
    let slots = |update: &PadsUpdate| arrived(update).iter().map(|a| a.0).collect::<Vec<_>>();

    let fake = five();
    let mut pads = host_pads(&fake, &Emulators::default(), root.path());
    pads.poll()?;
    for id in 10..15 {
        fake.press(id, SOUTH);
    }
    assert_eq!(slots(&pads.poll()?), [0, 1, 2, 3, 4], "joined by a press");

    let fake = five();
    let mut pads = at_open(&fake, &Emulators::default(), root.path(), vec![]);
    assert_eq!(slots(&next_scan(&mut pads)?), [0, 1, 2, 3, 4], "at open");
    Ok(())
}

/// The relay slows down only while no pad can reach the game (`HostRelay`).
#[test]
fn the_relay_is_idle_until_join_is_armed_and_after_the_last_pad_leaves() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "a");
    let mut pads = unarmed(&fake, &Emulators::default(), root.path());
    pads.poll()?;
    assert!(pads.idle());
    pads.arm(std::time::Duration::from_secs(3600));
    assert!(!pads.idle(), "a press may join now");
    fake.press(10, SOUTH);
    let update = pads.poll()?;
    seat(&mut pads, &update);
    pads.arm(std::time::Duration::ZERO);
    assert!(!pads.idle(), "a pad plays");
    let (slot, generation) = arrived(&update)[0];
    pads.leave(slot, generation);
    assert!(pads.idle());
    // Local takeover plays every pad as it arrives: never idle.
    assert!(!at_open(&fake, &Emulators::default(), root.path(), vec![]).idle());
    Ok(())
}
