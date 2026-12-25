//! The host relay and the running game's seats, joined through the direct adapter with a fake
//! SDL source and fake emulators.
use super::super::slots::seats_tests::{Raw, offer};
use super::super::slots::{Emulator, MakeEmulator};
use super::*;
use crate::controller_relay::host::step;
use crate::controller_relay::pads::trace_tests::{Fake, rescan};
use crate::controller_relay::pads::{JoinOnPress, Pads};
use crate::controller_relay::{DirectRelay, RelayTransport, direct};
use sdl3::sys::everything::SDL_GAMEPAD_BUTTON_SOUTH;
use std::sync::Mutex;

const SOUTH: u32 = 1 << SDL_GAMEPAD_BUTTON_SOUTH.0;
type Log = Arc<Mutex<Vec<String>>>;
struct Pad(Log, usize, EmulatorKind);
impl Emulator for Pad {
    fn kind(&self) -> EmulatorKind {
        self.2
    }
    fn apply(&mut self, state: &ControllerState) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .push(format!("{}:{}", self.1, state.buttons));
        Ok(())
    }
    fn release(&mut self) -> Result<()> {
        self.0.lock().unwrap().push(format!("{}:release", self.1));
        Ok(())
    }
    fn feedback(&mut self) -> Result<Vec<Feedback>> {
        Ok(vec![Feedback::Rumble {
            strong: 7,
            weak: 0,
            duration_ms: 50,
        }])
    }
}
struct Rig {
    log: Log,
    c: Controllers,
    fake: Fake,
    pads: Pads,
    relay: DirectRelay,
    host: DirectHost,
    /// The hidraw node the relay last asked to have opened.
    ask: Option<std::path::PathBuf>,
    root: tempfile::TempDir,
}
impl Rig {
    fn new() -> Self {
        let log = Log::default();
        let made = log.clone();
        let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let make: MakeEmulator = Arc::new(move |kind, _| {
            let id = next.fetch_add(1, Ordering::Relaxed) + 1;
            Ok(Box::new(Pad(made.clone(), id, kind)))
        });
        let fake = Fake::default();
        fake.plug(
            10,
            0x1234,
            0x5678,
            ControllerType::Generic,
            "Gamepad_Controller",
        );
        let root = tempfile::tempdir().unwrap();
        let gate = JoinOnPress {
            emulator: Box::new(|_| Some(false)),
            seat_at_open: false,
            native: vec![],
        };
        let mut pads = Pads::join_on_press(Box::new(fake.clone()), root.path(), gate).unwrap();
        pads.arm(std::time::Duration::from_secs(3600));
        let (relay, host) = direct();
        Self {
            log,
            c: Controllers::new("s", vec![], make),
            fake,
            pads,
            relay,
            host,
            ask: None,
            root,
        }
    }
    /// One relay turn and one host turn; arrivals are built and seated, the reply delivered.
    async fn turn(&mut self) -> Result<()> {
        self.ask = step(&mut self.pads, &mut self.relay)?.or(self.ask.take());
        let (planned, _, _) = events(&mut self.c, "s", &self.host);
        for arrivals in planned {
            // A raw offer gets a fake relay instead of a UHID device.
            let seated = if arrivals.late.pending.has_raw() {
                let relay = Box::new(Raw(self.log.clone()));
                self.c.seat("s", arrivals.late.pending.build_with(relay))?
            } else {
                self.c.seat("s", arrivals.late.build().await.devices)?
            };
            reply(&self.host, arrivals.arrivals, &seated);
        }
        Ok(())
    }
    /// A USB DualSense as SDL pad 11 on hidraw5, pressed after Join with controller; the
    /// raw open the relay asks for is answered as opened.
    async fn dualsense_joins(&mut self) -> Result<()> {
        if !self.fake.0.borrow().listed.contains_key(&11) {
            let sys = self.root.path().join("sys/class");
            std::fs::create_dir_all(sys.join("input/event11/device/device/hidraw/hidraw5"))?;
            std::fs::create_dir_all(sys.join("hidraw/hidraw5/device"))?;
            std::fs::write(
                sys.join("hidraw/hidraw5/device/uevent"),
                "HID_ID=0003:0000054C:00000CE6\n",
            )?;
            let serial = "07:06:05:04:03:02";
            self.fake
                .plug(11, 0x054c, 0x0ce6, ControllerType::Dualsense, serial);
            rescan(&mut self.pads);
        }
        self.fake.press(11, 0);
        self.turn().await?;
        self.fake.press(11, SOUTH);
        self.turn().await?;
        let node = self.ask.take().context("no raw open asked for")?;
        assert!(self.pads.raw_joined(Some((offer(), &node))));
        self.turn().await?;
        self.turn().await
    }
    fn events(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.lock().unwrap())
    }
}

#[tokio::test]
async fn a_host_pad_joins_on_press_plays_gets_its_feedback_and_leaves() -> Result<()> {
    let mut rig = Rig::new();
    rig.turn().await?;
    rig.turn().await?;
    assert!(rig.events().is_empty(), "an idle pad builds nothing");
    // A quick tap: pressed and released before its seat is answered.
    rig.fake.press(10, SOUTH);
    rig.turn().await?;
    rig.fake.press(10, 0);
    // The join press is replayed after its delay and held (pads JOIN_PRESS_DELAY/HOLD), so
    // watch the seat's writes until it has been pressed and released again.
    let mut seen: Vec<String> = Vec::new();
    for _ in 0..50 {
        rig.turn().await?;
        for event in rig.events() {
            if seen.last() != Some(&event) {
                seen.push(event);
            }
        }
        if seen.iter().any(|e| e == "1:1") && seen.last().is_some_and(|e| e == "1:0") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        seen.iter().filter(|e| *e == "1:1").count(),
        1,
        "the press reaches the game once: {seen:?}"
    );
    assert_eq!(
        seen.last().map(String::as_str),
        Some("1:0"),
        "then it is released"
    );
    // The emulator's rumble goes back to the same physical pad.
    let (routed, faults) = rig.c.poll_routed(Instant::now());
    assert!(faults.is_empty());
    assert_eq!(routed.len(), 1);
    let (holder, slot, generation, feedback) = routed.into_iter().next().unwrap();
    assert_eq!(holder, Holder::Host);
    rig.host
        .deliver(RelayInput::Feedback((slot, Some(generation), feedback)));
    rig.turn().await?;
    assert_eq!(rig.fake.output(), ["10 rumble 7 0"]);
    // Leave with the button held: the emulator is neutral and the pad stays out.
    rig.fake.press(10, SOUTH);
    rig.turn().await?;
    rig.events();
    let seat = rig.c.seat_record(0).unwrap();
    rig.c.depart(&Holder::Host, seat.local, seat.generation)?;
    rig.host.deliver(RelayInput::Leave {
        slot: seat.local,
        generation: seat.generation,
    });
    rig.turn().await?;
    rig.turn().await?;
    assert_eq!(rig.events(), ["1:release"]);
    assert!(rig.c.seat_record(0).is_none());
    // Release and press again: it joins afresh.
    rig.fake.press(10, 0);
    rig.turn().await?;
    rig.fake.press(10, SOUTH);
    rig.turn().await?;
    rig.turn().await?;
    assert_eq!(rig.c.seat_record(0).map(|s| s.holder), Some(Holder::Host));
    Ok(())
}

#[tokio::test]
async fn a_host_pad_past_the_last_seat_is_refused_and_waits_for_another_press() -> Result<()> {
    let mut rig = Rig::new();
    // Sixteen seats is the wire bound: a fifth pad adds a seat, a seventeenth cannot.
    for device in "0123456789abcdef".split("").filter(|d| !d.is_empty()) {
        let holder = Holder::Attached {
            device: device.into(),
            epoch: 1,
        };
        let arrival = ControllerArrival {
            slot: 0,
            generation: 1,
            kind: ControllerType::Xbox,
            identity: device.repeat(64),
            capabilities: crate::controller_relay::pads::trace_tests::caps(),
            raw: None,
        };
        let (pending, refused) = rig.c.plan_for(&holder, "s", vec![arrival], None);
        assert!(refused.is_empty(), "{device}: {refused:?}");
        rig.c.seat("s", pending.build().await)?;
    }
    rig.turn().await?;
    rig.fake.press(10, SOUTH);
    rig.turn().await?;
    rig.turn().await?;
    assert!(rig.c.seats_of(&Holder::Host).is_empty());
    // A seat frees; the held button does not take it, a fresh press does.
    rig.c.depart(
        &Holder::Attached {
            device: "b".into(),
            epoch: 1,
        },
        0,
        1,
    )?;
    rig.turn().await?;
    rig.turn().await?;
    assert!(rig.c.seats_of(&Holder::Host).is_empty());
    rig.fake.press(10, 0);
    rig.turn().await?;
    rig.fake.press(10, SOUTH);
    rig.turn().await?;
    rig.turn().await?;
    assert_eq!(rig.c.seats_of(&Holder::Host), [11]);
    Ok(())
}

#[tokio::test]
async fn a_host_dualsense_holds_the_raw_lane_from_its_press_until_it_leaves() -> Result<()> {
    let mut rig = Rig::new();
    rig.turn().await?;
    assert!(rig.ask.is_none() && !rig.pads.raw_held());
    rig.dualsense_joins().await?;
    let seat = rig.c.seat_record(0).context("not seated")?;
    assert_eq!(seat.holder, Holder::Host);
    assert_eq!(rig.c.raw_holder(), Some(Holder::Host));
    assert_eq!(
        rig.c.players(),
        [(0, Holder::Host, EmulatorKind::Dualsense)]
    );
    assert!(rig.pads.raw_ready());
    // Its raw reports reach the game's relay, in order.
    rig.events();
    for _ in 0..2 {
        rig.relay.send(RelayEvent::RawInput(vec![1]))?;
        rig.turn().await?;
    }
    let inputs = rig.events();
    assert_eq!(inputs.len(), 2, "{inputs:?}");
    assert!(inputs.iter().all(|e| e.starts_with("raw:input:1:")));
    assert!(inputs[0] < inputs[1], "a rising sequence: {inputs:?}");
    // Leave: the seat is free, the relay neutral, and its output goes to nobody.
    rig.c.depart(&Holder::Host, seat.local, seat.generation)?;
    rig.host.deliver(RelayInput::Leave {
        slot: seat.local,
        generation: seat.generation,
    });
    rig.turn().await?;
    assert_eq!(rig.events(), ["raw:release"]);
    assert_eq!(rig.c.raw_holder(), None);
    assert!(!rig.pads.raw_held() && rig.c.seat_record(0).is_none());
    rig.relay.send(RelayEvent::RawInput(vec![1]))?;
    rig.turn().await?;
    assert!(rig.events().is_empty(), "a late report reaches no relay");
    // A fresh press joins again: a new generation on the relay the game already has.
    rig.dualsense_joins().await?;
    let again = rig.c.seat_record(0).context("not seated again")?;
    assert!(again.generation > seat.generation);
    assert_eq!(rig.c.raw_holder(), Some(Holder::Host));
    Ok(())
}

#[tokio::test]
async fn a_host_dualsense_plays_typed_while_another_holder_has_the_raw_lane() -> Result<()> {
    let mut rig = Rig::new();
    let other = Holder::Attached {
        device: "b".into(),
        epoch: 5,
    };
    let arrival = ControllerArrival {
        slot: 0,
        generation: 1,
        kind: ControllerType::Dualsense,
        identity: "d".repeat(64),
        capabilities: crate::controller_relay::pads::trace_tests::caps(),
        raw: Some(offer()),
    };
    let (pending, refused) = rig.c.plan_for(&other, "s", vec![arrival], Some(0));
    assert!(refused.is_empty(), "{refused:?}");
    let relay = Box::new(Raw(rig.log.clone()));
    rig.c.seat("s", pending.build_with(relay))?;
    rig.turn().await?;
    rig.dualsense_joins().await?;
    rig.turn().await?;
    assert_eq!(rig.c.raw_holder(), Some(other));
    assert!(!rig.pads.raw_held(), "the relay closes what it opened");
    let seat = rig.c.seat_record(1).context("not seated typed")?;
    assert_eq!(seat.holder, Holder::Host);
    assert!(
        rig.c
            .players()
            .iter()
            .any(|(n, holder, _)| *n == 1 && *holder == Holder::Host)
    );
    Ok(())
}
