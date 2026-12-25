//! The raw lane of a host DualSense through a fake SDL source and a sysfs tree in a
//! temporary directory. No device is opened: the test answers `raw_join` itself.
use super::super::trace_tests::{Fake, dualsense_offer, rescan};
use super::*;
use std::cell::RefCell;
use std::rc::Rc;

const SOUTH: u32 = 1 << SDL_GAMEPAD_BUTTON_SOUTH.0;
const PAD: u32 = 10;

/// SDL pad `PAD` is a USB DualSense on hidraw5; hidraw nodes in `emulators` are the game's.
struct Rig {
    fake: Fake,
    pads: Pads,
    node: PathBuf,
    emulators: Rc<RefCell<Vec<PathBuf>>>,
    _root: tempfile::TempDir,
}
fn rig() -> Result<Rig> {
    let root = tempfile::tempdir()?;
    let sys = root.path().join("sys/class");
    std::fs::create_dir_all(sys.join("input/event10/device/device/hidraw/hidraw5"))?;
    std::fs::create_dir_all(sys.join("hidraw/hidraw5/device"))?;
    std::fs::write(
        sys.join("hidraw/hidraw5/device/uevent"),
        "DRIVER=playstation\nHID_ID=0003:0000054C:00000CE6\n",
    )?;
    let fake = Fake::default();
    let serial = "01:00:00:00:00:02";
    fake.plug(PAD, 0x054c, 0x0ce6, ControllerType::Dualsense, serial);
    let emulators = Rc::new(RefCell::new(vec![]));
    let known = emulators.clone();
    let gate = JoinOnPress {
        emulator: Box::new(move |path: Option<&str>| {
            Some(known.borrow().iter().any(|e: &PathBuf| e.to_str() == path))
        }),
        seat_at_open: false,
        native: vec![],
    };
    let pads = Pads::join_on_press(Box::new(fake.clone()), root.path(), gate)?;
    Ok(Rig {
        fake,
        pads,
        node: root.path().join("dev/hidraw5"),
        emulators,
        _root: root,
    })
}
impl Rig {
    fn arm(&mut self) {
        self.pads.arm(Duration::from_secs(3600));
    }
    /// A fresh press: released, then South.
    fn press(&mut self) -> Result<PadsUpdate> {
        self.fake.press(PAD, 0);
        self.pads.poll()?;
        self.fake.press(PAD, SOUTH);
        self.pads.poll()
    }
    fn opened(&mut self) -> bool {
        let node = self.node.clone();
        self.pads.raw_joined(Some((dualsense_offer(), &node)))
    }
}
fn arrived(update: &PadsUpdate) -> Vec<(u8, u64, bool)> {
    let all = update.arrived.iter().flatten();
    all.map(|a| (a.slot, a.generation, a.raw.is_some()))
        .collect()
}
fn seat(pads: &mut Pads, update: &PadsUpdate) {
    let arrivals: Vec<_> = update.arrived.iter().flatten().cloned().collect();
    pads.seated_in(&arrivals, &[(0, EmulatorKind::Dualsense)]);
}

#[test]
fn a_waiting_dualsense_asks_for_no_raw_lane_and_is_sent_nothing() -> Result<()> {
    let mut rig = rig()?;
    let update = rig.press()?;
    assert!(update.raw_join.is_none() && update.arrived.is_empty());
    assert!(!rig.pads.raw_held());
    assert!(rig.fake.output().is_empty());
    Ok(())
}

#[test]
fn a_joining_press_opens_the_raw_lane_and_announces_the_offer() -> Result<()> {
    let mut rig = rig()?;
    rig.arm();
    let update = rig.press()?;
    assert_eq!(update.raw_join.as_deref(), Some(rig.node.as_path()));
    assert!(update.arrived.is_empty(), "nothing typed while it opens");
    let update = rig.pads.poll()?;
    assert!(update.raw_join.is_none() && update.arrived.is_empty());
    assert!(rig.opened() && rig.pads.raw_held());
    let update = rig.pads.poll()?;
    assert_eq!(arrived(&update), [(0, 2, true)]);
    assert!(!rig.pads.raw_ready(), "raw input waits for the seat");
    seat(&mut rig.pads, &update);
    assert!(rig.pads.raw_ready());
    assert!(
        rig.pads.pads[0].press.is_none(),
        "no replay after raw admission"
    );
    assert!(rig.pads.seated[0].is_none(), "raw HID owns input");
    let update = rig.pads.poll()?;
    assert!(update.snapshots.is_empty(), "its input is raw, not typed");
    // Typed feedback for its slot never reaches the pad through SDL.
    rig.pads
        .feedback(0, Some(2), &Feedback::Light { rgb: [1, 2, 3] });
    assert!(rig.fake.output().is_empty());
    Ok(())
}

#[test]
fn leave_closes_the_lane_and_a_later_join_opens_it_under_a_new_generation() -> Result<()> {
    let mut rig = rig()?;
    rig.arm();
    rig.press()?;
    rig.opened();
    let update = rig.pads.poll()?;
    seat(&mut rig.pads, &update);
    rig.pads.leave(0, 2);
    assert!(!rig.pads.raw_held());
    let update = rig.pads.poll()?;
    assert_eq!(update.departed, [(0, 2)]);
    assert!(update.raw_join.is_none(), "a held button does not rejoin");
    assert!(arrived(&update).is_empty());
    let update = rig.press()?;
    assert_eq!(update.raw_join.as_deref(), Some(rig.node.as_path()));
    assert!(rig.opened());
    assert_eq!(arrived(&rig.pads.poll()?), [(0, 4, true)]);
    Ok(())
}

#[test]
fn a_refused_offer_plays_typed_without_another_press() -> Result<()> {
    let mut rig = rig()?;
    rig.arm();
    rig.press()?;
    rig.opened();
    let offered: Vec<_> = rig.pads.poll()?.arrived.into_iter().flatten().collect();
    rig.fake.press(PAD, 0); // released while the raw offer was pending
    rig.pads.not_seated(&offered);
    assert!(!rig.pads.raw_held(), "the caller closes what it opened");
    let update = rig.pads.poll()?;
    assert_eq!(update.departed, [(0, 2)]);
    assert_eq!(arrived(&update), [(0, 3, false)]);
    seat(&mut rig.pads, &update);
    assert_eq!(rig.pads.poll()?.snapshots[0].state.buttons, 0);
    let pending = &mut rig.pads.pads[0].press;
    let from = pending.as_ref().unwrap().replay_at.unwrap();
    assert_eq!(JoinPress::apply(pending, from, 0), SOUTH);
    Ok(())
}

/// The game is set to Xbox: the host seats the offer on an Xbox pad, and the pad
/// plays typed at once instead of sending raw reports the host drops.
#[test]
fn an_offer_seated_on_an_xbox_pad_plays_typed_without_another_press() -> Result<()> {
    let mut rig = rig()?;
    rig.arm();
    rig.press()?;
    rig.opened();
    let offered: Vec<_> = rig.pads.poll()?.arrived.into_iter().flatten().collect();
    assert!(offered[0].raw.is_some());
    rig.pads
        .seated_in(&offered, &[(offered[0].slot, EmulatorKind::Xbox)]);
    assert!(!rig.pads.raw_held());
    let update = rig.pads.poll()?;
    assert_eq!(arrived(&update), [(0, 3, false)]);
    Ok(())
}

#[test]
fn a_failed_open_plays_typed_and_is_not_tried_again() -> Result<()> {
    let mut rig = rig()?;
    rig.arm();
    rig.press()?;
    assert!(!rig.pads.raw_joined(None));
    let update = rig.pads.poll()?;
    assert_eq!(arrived(&update), [(0, 2, false)]);
    seat(&mut rig.pads, &update);
    let update = rig.pads.poll()?;
    assert_eq!(
        update.snapshots[0].state.buttons, 0,
        "wait for the typed seat"
    );
    let pending = &mut rig.pads.pads[0].press;
    let from = pending.as_ref().unwrap().replay_at.unwrap();
    assert_eq!(
        JoinPress::apply(pending, from, 0),
        SOUTH,
        "the joining press"
    );
    rig.pads.leave(0, 2);
    let update = rig.press()?;
    assert!(update.raw_join.is_none());
    assert_eq!(arrived(&update), [(0, 3, false)]);
    Ok(())
}

#[test]
fn the_games_own_dualsense_node_is_never_asked_for() -> Result<()> {
    let mut rig = rig()?;
    rig.emulators.borrow_mut().push(rig.node.clone());
    rig.arm();
    let update = rig.press()?;
    assert!(update.raw_join.is_none());
    assert_eq!(arrived(&update), [(0, 1, false)]);
    Ok(())
}

#[test]
fn unplugging_the_raw_pad_or_leaving_while_it_opens_closes_the_lane() -> Result<()> {
    let mut rig = rig()?;
    rig.arm();
    rig.press()?;
    rig.opened();
    rig.pads.poll()?;
    rig.fake.unplug(PAD);
    rescan(&mut rig.pads);
    let update = rig.pads.poll()?;
    assert_eq!(update.departed, [(0, 2)]);
    assert!(!rig.pads.raw_held());
    // Plugged back in: waiting again; unplugged while its open is in flight.
    let serial = "01:00:00:00:00:02";
    rig.fake
        .plug(PAD, 0x054c, 0x0ce6, ControllerType::Dualsense, serial);
    rescan(&mut rig.pads);
    assert!(rig.press()?.raw_join.is_some());
    rig.fake.unplug(PAD);
    rescan(&mut rig.pads);
    rig.pads.poll()?;
    assert!(!rig.opened(), "nothing holds the lane: the open is closed");
    assert!(!rig.pads.raw_held());
    Ok(())
}

#[test]
fn disconnected_raw_pad_is_not_announced_before_its_first_poll() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    let mut pads = super::super::trace_tests::pads(&fake, true, root.path());
    pads.raw_link(false, false, Path::new("/dev/hidraw3"));
    assert!(pads.poll()?.arrived.is_empty());
    assert!(pads.arrivals().is_empty());
    Ok(())
}
