//! The relay driven through a fake `PadSource`: arrival, seat reply, typed state, raw lane,
//! refusal, typed feedback, unplug, guard EOF and return, as the screen client drives it.
use super::*;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

pub(crate) struct FakePad {
    pub info: PadIdInfo,
    pub kind: ControllerType,
    pub serial: String,
    pub connected: bool,
    pub reading: PadReading,
    pub capabilities: ArrivalCapabilities,
}
#[derive(Default)]
pub(crate) struct FakeState {
    pub listed: BTreeMap<u32, FakePad>,
    pub open: std::collections::BTreeSet<u32>,
    pub opens: usize,
    pub output: Vec<String>,
    pub motion: BTreeMap<u32, bool>,
}
#[derive(Clone, Default)]
pub(crate) struct Fake(pub Rc<RefCell<FakeState>>);
impl Fake {
    pub fn plug(&self, id: u32, vendor: u16, product: u16, kind: ControllerType, serial: &str) {
        self.0.borrow_mut().listed.insert(
            id,
            FakePad {
                info: PadIdInfo {
                    vendor,
                    product,
                    bus: 3,
                    path: Some(format!("/dev/input/event{id}")),
                },
                kind,
                serial: serial.into(),
                connected: true,
                reading: PadReading::default(),
                capabilities: caps(),
            },
        );
    }
    pub fn unplug(&self, id: u32) {
        let mut state = self.0.borrow_mut();
        if let Some(pad) = state.listed.get_mut(&id) {
            pad.connected = false;
        }
        state.listed.remove(&id);
    }
    pub fn press(&self, id: u32, buttons: u32) {
        if let Some(pad) = self.0.borrow_mut().listed.get_mut(&id) {
            pad.reading.buttons = buttons;
        }
    }
    pub fn output(&self) -> Vec<String> {
        std::mem::take(&mut self.0.borrow_mut().output)
    }
}
impl PadSource for Fake {
    fn update(&mut self) {}
    fn list(&mut self) -> Vec<(u32, PadIdInfo)> {
        let state = self.0.borrow();
        state
            .listed
            .iter()
            .map(|(id, pad)| {
                (
                    *id,
                    PadIdInfo {
                        vendor: pad.info.vendor,
                        product: pad.info.product,
                        bus: pad.info.bus,
                        path: pad.info.path.clone(),
                    },
                )
            })
            .collect()
    }
    fn open(&mut self, id: u32) -> Result<OpenedPad> {
        let mut state = self.0.borrow_mut();
        state.opens += 1;
        let pad = state.listed.get(&id).context("not listed")?;
        let opened = OpenedPad {
            vendor: pad.info.vendor,
            product: pad.info.product,
            kind: pad.kind,
            serial: Some(pad.serial.clone()),
            capabilities: pad.capabilities.clone(),
        };
        state.open.insert(id);
        Ok(opened)
    }
    fn connected(&self, id: u32) -> bool {
        self.0.borrow().listed.get(&id).is_some_and(|p| p.connected)
    }
    fn close(&mut self, id: u32) {
        self.0.borrow_mut().open.remove(&id);
    }
    fn read(&mut self, id: u32, timestamp_ns: u64) -> PadReading {
        let state = self.0.borrow();
        let mut reading = state
            .listed
            .get(&id)
            .map(|p| p.reading.clone())
            .unwrap_or_default();
        reading.timestamp_ns = timestamp_ns;
        reading
    }
    fn set_motion(&mut self, id: u32, on: bool) {
        self.0.borrow_mut().motion.insert(id, on);
    }
    fn rumble(&mut self, id: u32, strong: u16, weak: u16, _: u32) -> bool {
        self.0
            .borrow_mut()
            .output
            .push(format!("{id} rumble {strong} {weak}"));
        true
    }
    fn trigger_rumble(&mut self, id: u32, left: u16, right: u16, _: u32) -> bool {
        self.0
            .borrow_mut()
            .output
            .push(format!("{id} triggers {left} {right}"));
        true
    }
    fn light(&mut self, id: u32, rgb: [u8; 3]) -> bool {
        self.0
            .borrow_mut()
            .output
            .push(format!("{id} light {rgb:?}"));
        true
    }
    fn player(&mut self, id: u32, index: i32) -> bool {
        self.0
            .borrow_mut()
            .output
            .push(format!("{id} player {index}"));
        true
    }
    fn effect(&mut self, id: u32, _: &[u8]) -> bool {
        self.0.borrow_mut().output.push(format!("{id} effect"));
        true
    }
    fn error(&self) -> String {
        "fake".into()
    }
}
use anyhow::Context;

pub(crate) fn caps() -> ArrivalCapabilities {
    ArrivalCapabilities {
        motion: false,
        touchpad: false,
        rumble: true,
        trigger_rumble: false,
        lights: false,
        battery: true,
        paddles: 0,
        trackpads: 0,
    }
}
/// The recorded USB DualSense (input/myinput/tests/fixtures/dualsense).
pub(crate) fn dualsense_offer() -> DualSenseHidOffer {
    const FIXTURES: [&[u8]; 3] = [
        include_bytes!("../../../input/myinput/tests/fixtures/dualsense/usb-feature-05.bin"),
        include_bytes!("../../../input/myinput/tests/fixtures/dualsense/usb-feature-09.bin"),
        include_bytes!("../../../input/myinput/tests/fixtures/dualsense/usb-feature-20.bin"),
    ];
    DualSenseHidOffer {
        session_id: "ab".repeat(32),
        vendor: 0x054c,
        product: 0x0ce6,
        usb_version: 0x100,
        descriptor: include_bytes!(
            "../../../input/myinput/tests/fixtures/dualsense/usb-descriptor.bin"
        )
        .to_vec(),
        features: FIXTURES.into_iter().map(|r| (r[0], r.to_vec())).collect(),
    }
}
/// Its address as SDL's evdev driver reads it.
const DUALSENSE_SERIAL: &str = "01:00:00:00:00:02";
pub(crate) fn pads(fake: &Fake, raw: bool, root: &Path) -> Pads {
    let offer = dualsense_offer();
    let hidraw = Path::new("/dev/hidraw3");
    Pads::with_source(
        Box::new(fake.clone()),
        raw.then_some((offer, hidraw)),
        false,
        root,
    )
    .unwrap()
}
/// The next poll scans again (the 250 ms scan clock, without waiting for it).
pub(crate) fn rescan(pads: &mut Pads) {
    pads.scanned = None;
}
fn slots(update: &PadsUpdate) -> Vec<(u8, u64, u32)> {
    update
        .snapshots
        .iter()
        .map(|s| (s.slot, s.generation, s.state.buttons))
        .collect()
}
const SOUTH: u32 = 1 << SDL_GAMEPAD_BUTTON_SOUTH.0;

#[test]
fn motion_emulators_receive_motion_after_seating() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    fake.plug(10, 0x054c, 0x09cc, ControllerType::Dualshock4, "ds4");
    fake.plug(11, 0x054c, 0x0df2, ControllerType::DualsenseEdge, "edge");
    fake.plug(12, 0x045e, 0x0b13, ControllerType::Xbox, "xbox");
    fake.plug(13, 0x057e, 0x2009, ControllerType::SwitchPro, "switch");
    for pad in fake.0.borrow_mut().listed.values_mut() {
        pad.reading.gyro = Some([1., 2., 3.]);
        pad.reading.accel = Some([4., 5., 6.]);
    }
    let mut pads = pads(&fake, false, root.path());
    pads.launched(&[
        (0, EmulatorKind::Dualshock4),
        (1, EmulatorKind::DualsenseEdge),
        (2, EmulatorKind::Xbox),
        (3, EmulatorKind::SwitchPro),
    ]);
    assert_eq!(
        fake.0.borrow().motion,
        BTreeMap::from([(10, true), (11, true), (12, false), (13, true)])
    );
    let snapshots = pads.poll()?.snapshots;
    assert_eq!(snapshots.len(), 4);
    for snapshot in [&snapshots[0], &snapshots[1], &snapshots[3]] {
        assert_eq!(snapshot.state.gyro, Some([1., 2., 3.]));
        assert_eq!(snapshot.state.acceleration, Some([4., 5., 6.]));
    }
    assert_eq!(snapshots[2].state.gyro, None);
    Ok(())
}

#[test]
fn motion_leases_only_enable_the_seated_generation_and_expire() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    fake.plug(10, 0x054c, 0x09cc, ControllerType::Dualshock4, "ds4");
    fake.plug(11, 0x054c, 0x0df2, ControllerType::DualsenseEdge, "edge");
    for pad in fake.0.borrow_mut().listed.values_mut() {
        pad.reading.gyro = Some([1., 2., 3.]);
    }
    let mut pads = pads(&fake, false, root.path());
    pads.allow_layouts();
    pads.launched(&[(0, EmulatorKind::Xbox), (1, EmulatorKind::Dualsense)]);
    assert_eq!(pads.poll()?.snapshots[0].state.gyro, None);
    assert_eq!(fake.0.borrow().motion.get(&10), Some(&false));

    let generation = pads.arrivals()[0].generation;
    pads.feedback(0, Some(generation + 1), &Feedback::LayoutMotion);
    assert_eq!(pads.poll()?.snapshots[0].state.gyro, None);
    pads.feedback(0, Some(generation), &Feedback::LayoutMotion);
    assert_eq!(pads.poll()?.snapshots[0].state.gyro, Some([1., 2., 3.]));
    assert_eq!(fake.0.borrow().motion.get(&10), Some(&true));

    pads.seated[0].as_mut().unwrap().layout_motion_until = Some(Instant::now());
    let snapshots = pads.poll()?.snapshots;
    assert_eq!(snapshots[0].state.gyro, None);
    assert_eq!(snapshots[1].state.gyro, Some([1., 2., 3.]));
    assert_eq!(fake.0.borrow().motion.get(&10), Some(&false));
    Ok(())
}

#[test]
fn the_screen_trace_holds_through_a_fake_source() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "xbox-1");
    // Launch: the relayed DualSense in slot 0, the Xbox pad in slot 1.
    let mut pads = pads(&fake, true, root.path());
    let launch = pads.arrivals();
    assert_eq!(
        launch
            .iter()
            .map(|a| (a.slot, a.generation, a.raw.is_some()))
            .collect::<Vec<_>>(),
        vec![(0, 1, true), (1, 1, false)]
    );
    assert!(!pads.raw_ready(), "raw input waits for the seat");
    pads.launched(&[(0, EmulatorKind::Dualsense), (1, EmulatorKind::Xbox)]);
    assert!(pads.raw_ready());
    // Typed state from the seated Xbox pad.
    fake.press(10, SOUTH);
    let update = pads.poll()?;
    assert!(update.arrived.is_empty() && !update.open_raw);
    assert_eq!(slots(&update), vec![(1, 1, 1)]);
    // Typed feedback reaches it only with its generation.
    let rumble = Feedback::Rumble {
        strong: 9,
        weak: 3,
        duration_ms: 100,
    };
    pads.feedback(1, Some(1), &rumble);
    pads.feedback(1, Some(7), &rumble);
    pads.feedback(0, Some(1), &rumble);
    assert_eq!(fake.output(), vec!["10 rumble 9 3"]);
    // Focus loss: motors off.
    pads.stop_feedback();
    assert_eq!(fake.output(), vec!["10 rumble 0 0", "10 triggers 0 0"]);
    // A hotplugged pad is announced, then held back until its seat reply.
    fake.plug(11, 0x045e, 0x0b12, ControllerType::Xbox, "xbox-2");
    rescan(&mut pads);
    let update = pads.poll()?;
    assert_eq!(update.arrived.len(), 1);
    let second = update.arrived[0].clone();
    assert_eq!((second[0].slot, second[0].generation), (2, 1));
    assert_eq!(slots(&update), vec![(1, 1, 1)]);
    pads.seated_in(&second, &[(2, EmulatorKind::Xbox)]);
    assert_eq!(slots(&pads.poll()?), vec![(1, 1, 1), (2, 1, 0)]);
    // Guard EOF: the raw lane is lost and its slot freed; raw input stops.
    pads.raw_link(false, false, Path::new("/dev/hidraw3"));
    assert!(!pads.raw_ready());
    // Back on USB: announced again raw in slot 0, held until seated.
    pads.raw_link(true, false, Path::new("/dev/hidraw5"));
    let update = pads.poll()?;
    assert!(update.arrived.is_empty(), "lone replug keeps its seat");
    assert!(pads.raw_ready());
    // Unplug the first Xbox pad: it leaves its slot and its snapshot.
    fake.unplug(10);
    rescan(&mut pads);
    assert_eq!(slots(&pads.poll()?), vec![(2, 1, 0)]);
    pads.feedback(1, Some(1), &rumble);
    assert!(fake.output().is_empty(), "no pad in slot 1");
    Ok(())
}

#[test]
fn a_refused_raw_return_plays_typed_and_no_raw_reader_is_always_ready() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    // Without a raw reader the raw gate never blocks typed play.
    let mut plain = pads(&fake, false, root.path());
    assert!(plain.raw_ready() && plain.arrivals().is_empty());
    assert!(plain.poll()?.arrived.is_empty());
    let mut pads = pads(&fake, true, root.path());
    pads.launched(&[(0, EmulatorKind::Dualsense)]);
    // Lost, then played typed by Bluetooth through SDL, then back raw: announced again.
    pads.raw_link(false, false, Path::new("/dev/hidraw3"));
    fake.plug(
        20,
        0x054c,
        0x0ce6,
        ControllerType::Dualsense,
        DUALSENSE_SERIAL,
    );
    rescan(&mut pads);
    let typed = pads.poll()?.arrived;
    assert_eq!(typed.len(), 1);
    assert_eq!((typed[0][0].slot, typed[0][0].generation), (0, 2));
    pads.seated_in(&typed[0], &[(0, EmulatorKind::Dualsense)]);
    assert_eq!(fake.0.borrow().motion.get(&20), Some(&true));
    pads.raw_link(true, false, Path::new("/dev/hidraw5"));
    assert!(!fake.0.borrow().open.contains(&20), "SDL let go of it");
    let back = pads.poll()?.arrived;
    assert_eq!((back[0][0].generation, back[0][0].raw.is_some()), (3, true));
    assert!(!pads.raw_ready());
    // The host refuses the raw return: typed fallback, raw input stays off.
    pads.not_seated(&back[0]);
    assert!(!pads.raw_ready());
    rescan(&mut pads);
    let fallback = pads.poll()?.arrived;
    assert_eq!(fallback.len(), 1, "SDL opens it typed again");
    assert!(fallback[0][0].raw.is_none());
    Ok(())
}

/// A game set to Xbox seats the launch's raw DualSense on an Xbox pad: the relay
/// sends no raw input the host would drop, and SDL plays the pad typed from the first.
#[test]
fn a_raw_offer_seated_on_an_xbox_pad_plays_typed_from_launch() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    let mut pads = pads(&fake, true, root.path());
    assert!(pads.arrivals()[0].raw.is_some());
    pads.launched(&[(0, EmulatorKind::Xbox)]);
    assert!(!pads.raw_ready(), "no raw input to a typed pad");
    // SDL sees the same DualSense and opens it typed.
    fake.plug(
        20,
        0x054c,
        0x0ce6,
        ControllerType::Dualsense,
        DUALSENSE_SERIAL,
    );
    rescan(&mut pads);
    let typed = pads.poll()?.arrived;
    assert_eq!(typed.len(), 1);
    assert!(typed[0][0].raw.is_none());
    assert_eq!(typed[0][0].slot, 0);
    pads.seated_in(&typed[0], &[(0, EmulatorKind::Xbox)]);
    fake.press(20, SOUTH);
    assert_eq!(
        slots(&pads.poll()?),
        vec![(0, typed[0][0].generation, SOUTH)]
    );
    assert!(!pads.raw_ready());
    Ok(())
}

#[test]
fn a_late_seat_reply_cannot_revive_a_departed_pad() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    let mut pads = pads(&fake, false, root.path());
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "a");
    rescan(&mut pads);
    let first = pads.poll()?.arrived.remove(0);
    // Unplugged before the host answered: its departure goes out anyway.
    fake.unplug(10);
    rescan(&mut pads);
    let update = pads.poll()?;
    assert_eq!(update.departed, vec![(0, 1)]);
    // Another pad takes slot 0, and a third joins while both replies are delayed.
    fake.plug(11, 0x045e, 0x0b12, ControllerType::Xbox, "b");
    fake.plug(12, 0x045e, 0x0b12, ControllerType::Xbox, "c");
    rescan(&mut pads);
    let second = pads.poll()?.arrived.remove(0);
    rescan(&mut pads);
    let third = pads.poll()?.arrived.remove(0);
    assert_eq!((second[0].slot, second[0].generation), (0, 2));
    assert_eq!((third[0].slot, third[0].generation), (1, 1));
    pads.seated_in(&third, &[(1, EmulatorKind::Xbox)]);
    pads.seated_in(&second, &[(0, EmulatorKind::Xbox)]);
    pads.seated_in(&first, &[(0, EmulatorKind::Xbox)]);
    assert_eq!(slots(&pads.poll()?), vec![(0, 2, 0), (1, 1, 0)]);
    Ok(())
}

#[test]
fn both_lanes_report_a_tagged_departure_before_acknowledgement() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    let mut pads = pads(&fake, true, root.path());
    let raw = pads.poll()?.arrived.remove(0);
    assert!(raw[0].raw.is_some() && !pads.raw_ready());
    // An alternate-form probe keeps the seat: no departure.
    pads.raw_link(false, true, Path::new("/dev/hidraw3"));
    assert!(pads.poll()?.departed.is_empty());
    pads.raw_link(false, false, Path::new("/dev/hidraw3"));
    assert_eq!(pads.poll()?.departed, vec![(0, 1)]);
    assert!(pads.poll()?.departed.is_empty(), "reported once");
    // The late reply does not make it ready again.
    pads.seated_in(&raw, &[(0, EmulatorKind::Dualsense)]);
    assert!(!pads.raw_ready());
    Ok(())
}

#[test]
fn presence_is_tracked_apart_from_raw_readiness_and_seating() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "a");
    let mut pads = pads(&fake, true, root.path());
    let update = pads.poll()?;
    assert!(update.snapshots.is_empty() && !pads.raw_ready());
    assert_eq!(pads.present(), vec![(0, 1), (1, 1)]);
    pads.raw_link(false, false, Path::new("/dev/hidraw3"));
    assert_eq!(pads.present(), vec![(1, 1)]);
    Ok(())
}

#[test]
fn at_most_one_pad_opens_per_poll_during_play() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "a");
    fake.plug(11, 0x045e, 0x0b13, ControllerType::Xbox, "b");
    // At launch every pad present is opened, so the launch names them all.
    let mut pads = pads(&fake, false, root.path());
    assert_eq!(pads.arrivals().len(), 2);
    fake.plug(12, 0x045e, 0x0b13, ControllerType::Xbox, "c");
    fake.plug(13, 0x045e, 0x0b13, ControllerType::Xbox, "d");
    let opens = || fake.0.borrow().opens;
    rescan(&mut pads);
    pads.poll()?;
    assert_eq!(opens(), 3);
    // The next one opens on the next tick, not after the 250 ms scan clock.
    pads.poll()?;
    assert_eq!(opens(), 4);
    pads.poll()?;
    assert_eq!(opens(), 4);
    Ok(())
}

#[test]
fn pads_reporting_the_same_serial_keep_separate_slots() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "shared-serial");
    fake.plug(11, 0x045e, 0x0b13, ControllerType::Xbox, "shared-serial");
    let mut pads = pads(&fake, false, root.path());
    let arrivals = pads.arrivals();
    assert_ne!(arrivals[0].identity, arrivals[1].identity);
    assert_eq!((arrivals[0].slot, arrivals[1].slot), (0, 1));
    pads.launched(&[]);
    fake.press(10, SOUTH);
    assert_eq!(slots(&pads.poll()?), vec![(0, 1, SOUTH), (1, 1, 0)]);

    fake.unplug(10);
    rescan(&mut pads);
    let update = pads.poll()?;
    assert_eq!(update.departed, vec![(0, 1)]);
    assert_eq!(slots(&update), vec![(1, 1, 0)]);
    Ok(())
}

#[test]
fn input_latency_counts_only_sent_pad_reads() -> Result<()> {
    use crate::input_latency::{InputLatency, forwarded_pad_reads};

    let fake = Fake::default();
    fake.plug(1, 0x045e, 0x0b13, ControllerType::Xbox, "xbox");
    let root = tempfile::tempdir()?;
    let mut pads = pads(&fake, false, root.path());
    let mut latency = InputLatency::default();
    let first = pads.poll()?;
    assert!(
        first.reads.iter().all(Option::is_none),
        "waiting for a seat"
    );
    pads.launched(&[(0, EmulatorKind::Xbox)]);

    fake.press(1, SOUTH);
    let sent = pads.poll()?;
    assert_eq!(sent.snapshots.len(), 1);
    assert_eq!(sent.snapshots[0].state.buttons, 1);
    for (gameplay_pads, selftest) in [(false, false), (true, true)] {
        let reads = forwarded_pad_reads(&sent.reads, gameplay_pads, selftest);
        let forwarded = latency.send(reads, || Ok::<_, anyhow::Error>("neutral or synthetic"))?;
        assert_eq!(forwarded, "neutral or synthetic");
        assert_eq!(latency.sample_count(0), 0);
    }
    let reads = forwarded_pad_reads(&sent.reads, true, false);
    latency.send(reads, || Ok::<_, anyhow::Error>(()))?;
    assert_eq!(latency.sample_count(0), 1);

    fake.press(1, 0);
    let dropped = pads.poll()?;
    assert!(
        latency
            .send(&dropped.reads, || -> Result<()> {
                anyhow::bail!("transport refused input")
            })
            .is_err()
    );
    assert_eq!(latency.sample_count(0), 1);

    latency.send(&pads.poll()?.reads, || Ok::<_, anyhow::Error>(()))?;
    assert_eq!(latency.sample_count(0), 2);
    fake.unplug(1);
    rescan(&mut pads);
    let unplugged = pads.poll()?;
    latency.send(&unplugged.reads, || Ok::<_, anyhow::Error>(()))?;
    assert_eq!(latency.sample_count(0), 2);
    Ok(())
}

/// `myclient controllers`: a raw-family pad plugged in while the device
/// is joined asks for the raw lane, is announced with its offer once opened, holds input
/// back until seated, and keeps its player across a bus switch.
#[test]
fn a_raw_pad_plugged_in_while_joined_takes_the_raw_lane() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "xbox");
    let mut pads = Pads::with_source(Box::new(fake.clone()), None, true, root.path())?;
    // Joined: the Xbox pad is announced and seated.
    let mut update = pads.poll()?;
    let events = update.events();
    let Some(crate::controller_relay::RelayEvent::Arrived(xbox)) = events.first() else {
        panic!("{events:?}");
    };
    pads.seated_in(xbox, &[(0, EmulatorKind::Xbox)]);
    // A DualSense is plugged in: SDL never opens it, the raw open is asked for once.
    fake.plug(
        11,
        0x054c,
        0x0ce6,
        ControllerType::Dualsense,
        DUALSENSE_SERIAL,
    );
    rescan(&mut pads);
    let update = pads.poll()?;
    assert!(update.open_raw && update.arrived.is_empty());
    rescan(&mut pads);
    assert!(!pads.poll()?.open_raw, "asked for once");
    assert!(!fake.0.borrow().open.contains(&11));
    // Opened (`NativeClient::adopt_plugged_in`): announced raw in the next slot, held back.
    pads.raw_opened(Some((dualsense_offer(), Path::new("/dev/hidraw3"))))?;
    let mut update = pads.poll()?;
    let events = update.events();
    let Some(crate::controller_relay::RelayEvent::Arrived(raw)) = events.first() else {
        panic!("{events:?}");
    };
    assert_eq!(
        raw.iter()
            .map(|a| (a.slot, a.generation, a.raw.is_some()))
            .collect::<Vec<_>>(),
        [(1, 1, true)]
    );
    assert!(!pads.raw_ready(), "raw input waits for the seat");
    pads.seated_in(raw, &[(1, EmulatorKind::Dualsense)]);
    assert!(pads.raw_ready());
    assert_eq!(pads.raw_slot(), Some((1, 1)));
    // USB to Bluetooth: the lane is held while the other form opens, then the same player.
    pads.raw_link(false, true, Path::new("/dev/hidraw3"));
    assert!(!pads.raw_ready());
    pads.raw_link(true, false, Path::new("/dev/hidraw8"));
    let update = pads.poll()?;
    assert!(update.arrived.is_empty() && update.departed.is_empty());
    assert!(pads.raw_ready());
    assert_eq!(pads.raw_slot(), Some((1, 1)));
    Ok(())
}

/// A failed open leaves the pad to SDL: it plays typed, and the raw lane is not asked again.
#[test]
fn a_raw_pad_whose_open_failed_while_joined_plays_typed() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    let mut pads = Pads::with_source(Box::new(fake.clone()), None, true, root.path())?;
    fake.plug(
        11,
        0x054c,
        0x0ce6,
        ControllerType::Dualsense,
        DUALSENSE_SERIAL,
    );
    rescan(&mut pads);
    assert!(pads.poll()?.open_raw);
    pads.raw_opened(None)?;
    rescan(&mut pads);
    let update = pads.poll()?;
    assert!(!update.open_raw);
    assert_eq!(update.arrived.len(), 1);
    assert!(update.arrived[0][0].raw.is_none());
    Ok(())
}

/// A cable pulled for Bluetooth whose alternate-form probe fails: the client tells the host
/// the pad left, so when it comes back raw it is announced afresh, under a new generation,
/// and raw input waits for that seat (the host dropped the old one).
#[test]
fn a_raw_pad_back_after_a_reported_departure_is_seated_afresh() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    let mut pads = pads(&fake, true, root.path());
    pads.report_departures();
    pads.launched(&[(0, EmulatorKind::Dualsense)]);
    assert!(pads.raw_ready());
    pads.raw_link(false, true, Path::new("/dev/hidraw3"));
    pads.raw_link(false, false, Path::new("/dev/hidraw3"));
    assert_eq!(pads.poll()?.departed, vec![(0, 1)]);
    pads.raw_link(true, false, Path::new("/dev/hidraw5"));
    let back = pads.poll()?.arrived;
    assert_eq!(back.len(), 1);
    assert_eq!((back[0][0].slot, back[0][0].generation), (0, 2));
    assert!(back[0][0].raw.is_some());
    assert!(
        !pads.raw_ready(),
        "no raw input under the departed generation"
    );
    pads.seated_in(&back[0], &[(0, EmulatorKind::Dualsense)]);
    assert!(pads.raw_ready());
    Ok(())
}

const NINTENDO: u16 = 0x057e;

#[test]
fn single_joy_cons_each_get_a_seat_of_their_own() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    fake.plug(
        10,
        NINTENDO,
        0x2006,
        ControllerType::SwitchPro,
        "aa-aa-aa-aa-aa-01",
    );
    fake.plug(
        11,
        NINTENDO,
        0x2007,
        ControllerType::SwitchPro,
        "aa-aa-aa-aa-aa-02",
    );
    let pads = pads(&fake, false, root.path());
    let arrivals = pads.arrivals();
    assert_eq!(arrivals.len(), 2);
    assert_eq!((arrivals[0].slot, arrivals[1].slot), (0, 1));
    assert_eq!(
        arrivals[0].identity,
        identity(NINTENDO, 0x2006, "aa-aa-aa-aa-aa-01")
    );
    assert_ne!(arrivals[0].identity, arrivals[1].identity);
    assert!(arrivals.iter().all(|a| a.kind == ControllerType::SwitchPro));
    Ok(())
}

#[test]
fn a_joy_con_pair_is_one_controller_with_an_identity_from_both() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    fake.plug(10, NINTENDO, 0x2006, ControllerType::SwitchPro, "aa-01");
    let mut pads = pads(&fake, false, root.path());
    pads.launched(&[]);
    // The right one connects: SDL combines both into one pad (product 0x2008) and the single
    // left one leaves. The pair's serial is built from both halves (`joycon_pair_serial`).
    let pair = &joycon_pair_serial(&[(0x2006, "aa-01".into()), (0x2007, "aa-02".into())]).unwrap();
    fake.unplug(10);
    fake.plug(12, NINTENDO, 0x2008, ControllerType::SwitchPro, pair);
    rescan(&mut pads);
    let update = pads.poll()?;
    assert_eq!(update.departed, vec![(0, 1)]);
    let arrived: Vec<_> = update.arrived.concat();
    assert_eq!(arrived.len(), 1, "one controller for the pair");
    let joined = identity(NINTENDO, 0x2008, pair);
    assert_eq!(arrived[0].identity, joined);
    assert_ne!(joined, identity(NINTENDO, 0x2006, "aa-01"));
    // The same pair again keeps its identity.
    fake.unplug(12);
    rescan(&mut pads);
    pads.poll()?;
    fake.plug(13, NINTENDO, 0x2008, ControllerType::SwitchPro, pair);
    rescan(&mut pads);
    let again: Vec<_> = pads.poll()?.arrived.concat();
    assert_eq!(again[0].identity, joined);
    Ok(())
}

fn steam_deck(fake: &Fake) {
    fake.plug(10, 0x28de, 0x1205, ControllerType::Steam, "deck");
    let mut listed = fake.0.borrow_mut();
    let pad = listed.listed.get_mut(&10).unwrap();
    pad.capabilities.trackpads = 2;
    pad.capabilities.paddles = 4;
    pad.reading.trackpads = vec![TouchContact {
        id: 1,
        x: 0.25,
        y: 0.75,
        pressure: 1.,
    }];
    pad.reading.buttons = [
        SDL_GAMEPAD_BUTTON_RIGHT_PADDLE1,
        SDL_GAMEPAD_BUTTON_LEFT_PADDLE1,
        SDL_GAMEPAD_BUTTON_RIGHT_PADDLE2,
        SDL_GAMEPAD_BUTTON_LEFT_PADDLE2,
    ]
    .iter()
    .fold(0, |bits, b| bits | 1 << b.0);
}

#[test]
fn steam_trackpads_reach_only_a_host_that_takes_them() -> Result<()> {
    for allowed in [false, true] {
        let root = tempfile::tempdir()?;
        let fake = Fake::default();
        steam_deck(&fake);
        let mut pads = pads(&fake, false, root.path());
        if allowed {
            pads.allow_trackpads();
        }
        let arrival = &pads.arrivals()[0];
        assert_eq!(arrival.capabilities.trackpads, if allowed { 2 } else { 0 });
        let json = serde_json::to_string(arrival)?;
        assert_eq!(json.contains("trackpads"), allowed);
        pads.launched(&[]);
        let state = &pads.poll()?.snapshots[0].state;
        // L4, L5, R4 and R5 as the canonical paddle bits 16 to 19.
        assert_eq!(state.buttons, 0xf << 16);
        assert_eq!(state.trackpads.len(), usize::from(allowed));
        assert_eq!(serde_json::to_string(state)?.contains("trackpads"), allowed);
        state.validate()?;
    }
    Ok(())
}
