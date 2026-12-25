use super::*;
use myinput::ControllerSnapshot;
use std::sync::Mutex;

type Log = Arc<Mutex<Vec<String>>>;
struct Fake {
    log: Log,
    id: usize,
    kind: EmulatorKind,
    requested: Option<EmulatorKind>,
}
impl Fake {
    fn note(&self, event: String) {
        self.log
            .lock()
            .unwrap()
            .push(format!("{}:{event}", self.id));
    }
}
impl Emulator for Fake {
    fn kind(&self) -> EmulatorKind {
        self.kind
    }
    fn requested_kind(&self) -> EmulatorKind {
        self.requested.unwrap_or(self.kind)
    }
    fn apply(&mut self, state: &ControllerState) -> Result<()> {
        self.note(format!("buttons:{}", state.buttons));
        Ok(())
    }
    fn release(&mut self) -> Result<()> {
        self.note("release".into());
        Ok(())
    }
    fn feedback(&mut self) -> Result<Vec<Feedback>> {
        Ok(vec![Feedback::Rumble {
            strong: self.id as u16,
            weak: 0,
            duration_ms: 50,
        }])
    }
}
impl Drop for Fake {
    fn drop(&mut self) {
        self.note("drop".into());
    }
}
/// A `make` that builds numbered fakes (from 1) and records each request.
fn factory(log: &Log) -> MakeEmulator {
    let log = log.clone();
    let next = std::sync::atomic::AtomicUsize::new(0);
    Arc::new(move |kind, slot| {
        let id = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        log.lock()
            .unwrap()
            .push(format!("{id}:make:{kind:?}:{slot}"));
        Ok(Box::new(Fake {
            log: log.clone(),
            id,
            kind,
            requested: None,
        }))
    })
}
fn fake(log: &Log, id: usize, kind: EmulatorKind) -> Box<dyn Emulator> {
    Box::new(Fake {
        log: log.clone(),
        id,
        kind,
        requested: None,
    })
}
fn arrival(slot: u8, kind: ControllerType, who: &str) -> ControllerArrival {
    ControllerArrival {
        slot,
        generation: 1,
        kind,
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
    }
}
/// Asks `needs`, builds the fake as the caller would off the lock, then arrives.
fn join(c: &mut Controllers, log: &Log, id: usize, a: ControllerArrival) -> Result<EmulatorKind> {
    let emulator = c.needs(&a)?.map(|kind| fake(log, id, kind));
    c.arrive(a, emulator, None)
}
fn state(slots: &[(u8, u64, u32)]) -> InputState {
    InputState {
        controllers: slots
            .iter()
            .map(|&(slot, generation, buttons)| ControllerSnapshot {
                slot,
                generation,
                state: ControllerState {
                    buttons,
                    ..Default::default()
                },
            })
            .collect(),
        ..Default::default()
    }
}
fn events(log: &Log) -> Vec<String> {
    log.lock().unwrap().clone()
}
fn tags(feedback: &[(u8, u64, Feedback)]) -> Vec<(u8, u64)> {
    feedback.iter().map(|(s, g, _)| (*s, *g)).collect()
}

#[tokio::test]
async fn sony_seats_follow_the_held_pad_and_retype_in_place() -> Result<()> {
    use ControllerType as C;
    use EmulatorKind as E;
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    let arrivals = vec![
        arrival(0, C::Dualshock4, "aa"),
        arrival(1, C::DualsenseEdge, "bb"),
    ];
    let pending = c.plan("s", arrivals)?;
    assert_eq!(
        c.seat("s", pending.build().await)?,
        [(0, E::Dualshock4), (1, E::DualsenseEdge)]
    );
    c.snapshot(&state(&[(0, 1, 1), (1, 1, 1 << 16)]))?;
    assert!(events(&log).iter().any(|event| event == "2:buttons:65536"));
    assert!(!c.raw_refused(&dualsense_offer()));

    // Forcing DualShock 4 changes the Edge's virtual device on the same seat.
    let pending = c
        .retype(Some(E::Dualshock4))?
        .context("controller rebuild")?;
    c.finish_retype(pending.build().await)?;
    c.snapshot(&state(&[(0, 1, 1), (1, 1, 1 << 16)]))?;
    assert_eq!(c.emulators(), [(0, E::Dualshock4), (1, E::Dualshock4)]);
    assert!(c.raw_refused(&dualsense_offer()));

    let pending = c.retype(None)?.context("return to Automatic")?;
    c.finish_retype(pending.build().await)?;
    c.snapshot(&state(&[(0, 1, 1), (1, 1, 1 << 16)]))?;
    assert_eq!(c.emulators(), [(0, E::Dualshock4), (1, E::DualsenseEdge)]);
    Ok(())
}

#[tokio::test]
async fn switch_pro_seats_build_the_automatic_and_planned_emulator() -> Result<()> {
    for (plan, held) in [
        (vec![], ControllerType::SwitchPro),
        (vec!["switch_pro".into()], ControllerType::Xbox),
    ] {
        let log = Log::default();
        let mut c = Controllers::new("s", plan, factory(&log));
        let pending = c.plan("s", vec![arrival(0, held, "aa")])?;
        assert_eq!(
            c.seat("s", pending.build().await)?,
            [(0, EmulatorKind::SwitchPro)]
        );
        assert!(
            events(&log)
                .iter()
                .any(|event| event == "1:make:SwitchPro:0")
        );
        assert_eq!(c.emulators(), [(0, EmulatorKind::SwitchPro)]);
        c.snapshot(&state(&[(0, 1, 2)]))?;
        assert!(events(&log).iter().any(|event| event == "1:buttons:2"));
    }
    Ok(())
}

#[test]
fn edge_fallback_reports_the_dualsense_and_keeps_it_on_reconnect() -> Result<()> {
    use EmulatorKind as E;
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    let edge = arrival(0, ControllerType::DualsenseEdge, "aa");
    assert_eq!(c.needs(&edge)?, Some(E::DualsenseEdge));
    let fallback = Box::new(Fake {
        log,
        id: 1,
        kind: E::Dualsense,
        requested: Some(E::DualsenseEdge),
    });
    assert_eq!(c.arrive(edge.clone(), Some(fallback), None)?, E::Dualsense);
    assert_eq!(c.emulators(), [(0, E::Dualsense)]);
    assert!(c.reconcile()?.is_none());
    c.new_attachment()?;
    assert!(c.needs(&edge)?.is_none());
    assert_eq!(c.arrive(edge, None, None)?, E::Dualsense);
    Ok(())
}

#[test]
fn mixed_kinds_play_together() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    assert_eq!(
        join(&mut c, &log, 10, arrival(0, ControllerType::Xbox, "aa"))?,
        EmulatorKind::Xbox
    );
    assert_eq!(
        join(
            &mut c,
            &log,
            20,
            arrival(1, ControllerType::Dualsense, "bb")
        )?,
        EmulatorKind::Dualsense
    );
    c.snapshot(&state(&[(0, 1, 1), (1, 1, 2)]))?;
    assert_eq!(events(&log), ["10:buttons:1", "20:buttons:2"]);
    let feedback = c.poll_tagged_feedback(Instant::now())?;
    assert_eq!(tags(&feedback), [(0, 1), (1, 1)]);
    assert!(matches!(feedback[1].2, Feedback::Rumble { strong: 20, .. }));
    Ok(())
}

#[test]
fn an_absent_slot_keeps_its_device_in_neutral() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    join(&mut c, &log, 10, arrival(0, ControllerType::Xbox, "aa"))?;
    join(&mut c, &log, 20, arrival(1, ControllerType::Xbox, "bb"))?;
    c.snapshot(&state(&[(0, 1, 1), (1, 1, 2)]))?;
    c.snapshot(&state(&[(0, 1, 1)]))?;
    c.snapshot(&state(&[(0, 1, 1)]))?;
    let released = events(&log).iter().filter(|e| *e == "20:release").count();
    assert_eq!(released, 1);
    assert!(!events(&log).iter().any(|e| e.contains("drop")));
    // An absent slot's device answers the game, but its feedback goes nowhere.
    assert_eq!(tags(&c.poll_tagged_feedback(Instant::now())?), [(0, 1)]);
    let back = arrival(1, ControllerType::Xbox, "bb");
    assert_eq!(c.needs(&back)?, None);
    c.arrive(back, None, None)?;
    c.snapshot(&state(&[(0, 1, 1), (1, 1, 3)]))?;
    assert_eq!(events(&log).last().unwrap(), "20:buttons:3");
    assert!(!events(&log).iter().any(|e| e.contains("make")));
    Ok(())
}

#[test]
fn another_kind_replaces_the_device_of_a_freed_slot() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    join(&mut c, &log, 10, arrival(0, ControllerType::Xbox, "aa"))?;
    c.snapshot(&state(&[(0, 1, 1)]))?;
    c.snapshot(&state(&[(1, 1, 0)]))?; // slot 0 left
    // Another identity with the same kind keeps the device.
    let same = arrival(0, ControllerType::Xbox, "cc");
    assert_eq!(c.needs(&same)?, None);
    c.arrive(same, None, None)?;
    c.snapshot(&state(&[(1, 1, 0)]))?;
    // Another kind replaces it.
    let other = arrival(0, ControllerType::Dualsense, "dd");
    assert_eq!(c.needs(&other)?, Some(EmulatorKind::Dualsense));
    assert_eq!(join(&mut c, &log, 30, other)?, EmulatorKind::Dualsense);
    assert!(events(&log).contains(&"10:drop".into()));
    c.snapshot(&state(&[(0, 1, 7)]))?;
    assert_eq!(events(&log).last().unwrap(), "30:buttons:7");
    Ok(())
}

/// A game starts with room for four; the fifth controller adds a seat. The seventeenth is refused in `sixteen_controllers_play_when_the_session_allows_them`.
#[test]
fn a_fifth_controller_gets_a_fifth_seat() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    join(&mut c, &log, 10, arrival(0, ControllerType::Xbox, "aa"))?;
    let taken = c
        .needs(&arrival(0, ControllerType::Xbox, "ee"))
        .unwrap_err();
    assert_eq!(taken.to_string(), "slot in use");
    for (slot, who) in [(1, "bb"), (2, "cc"), (3, "dd")] {
        join(
            &mut c,
            &log,
            10 + usize::from(slot),
            arrival(slot, ControllerType::Xbox, who),
        )?;
    }
    assert_eq!(c.max_controllers(), 4);
    join(&mut c, &log, 14, arrival(4, ControllerType::Xbox, "ee"))?;
    assert_eq!(c.seats_of(&Holder::Screen).len(), 5);
    assert_eq!(c.max_controllers(), 5);
    Ok(())
}

#[test]
fn a_client_without_arrivals_gets_the_plan_emulator() -> Result<()> {
    for (plan, kind) in [
        (vec![], "Plain"),
        (vec!["generic".to_string()], "Plain"),
        (vec!["dualsense".to_string()], "Dualsense"),
    ] {
        let log = Log::default();
        let mut c = Controllers::new("s", plan, factory(&log));
        c.snapshot(&InputState::default())?;
        c.snapshot(&state(&[(0, 1, 1), (2, 1, 4)]))?;
        assert_eq!(
            events(&log),
            [
                format!("1:make:{kind}:0"),
                "1:buttons:0".into(),
                "1:release".into(),
                "1:buttons:1".into(),
                format!("2:make:{kind}:2"),
                "2:buttons:4".into(),
            ]
        );
    }
    Ok(())
}

#[test]
fn a_screen_without_a_controller_is_no_player_until_it_plays() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec!["dualsense".to_string()], factory(&log));
    // The game still gets its controller at the start; nobody holds the seat.
    c.placeholder()?;
    c.screen_input(&InputState::default(), None)?;
    assert_eq!(events(&log), ["1:make:Dualsense:0"]);
    assert!(c.players().is_empty(), "{:?}", c.players());
    // Real input from the legacy single controller takes the seat and keeps it.
    let mut pressed = InputState::default();
    pressed.controller.buttons = 1;
    c.screen_input(&pressed, None)?;
    c.screen_input(&InputState::default(), None)?;
    assert_eq!(c.players().len(), 1);
    assert_eq!(
        events(&log)[1..],
        [
            "1:release".to_string(),
            "1:buttons:1".into(),
            "1:buttons:0".into()
        ]
    );
    Ok(())
}

#[test]
fn arrive_never_creates_a_device_itself() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new(
        "s",
        vec![],
        Arc::new(|_, _| panic!("arrive built a device")),
    );
    let a = arrival(2, ControllerType::Xbox, "aa");
    assert!(c.arrive(a.clone(), None, None).is_err());
    assert_eq!(
        c.arrive(a, Some(fake(&log, 1, EmulatorKind::Xbox)), None)?,
        EmulatorKind::Xbox
    );
    Ok(())
}

#[test]
fn a_raw_dualsense_keeps_its_controller_audio() {
    // The haptics level turns the pad sink into rumble; a raw relay streams it instead.
    assert!(haptics_offered(EmulatorKind::Dualsense, false));
    assert!(!haptics_offered(EmulatorKind::Dualsense, true));
    assert!(!haptics_offered(EmulatorKind::Plain, false));
    assert!(!haptics_offered(EmulatorKind::Plain, true));
}

struct Stuck(Arc<std::sync::atomic::AtomicBool>);
impl Emulator for Stuck {
    fn kind(&self) -> EmulatorKind {
        EmulatorKind::Xbox
    }
    fn apply(&mut self, _: &ControllerState) -> Result<()> {
        Ok(())
    }
    fn release(&mut self) -> Result<()> {
        ensure!(
            !self.0.load(std::sync::atomic::Ordering::Relaxed),
            "release failed"
        );
        Ok(())
    }
    fn feedback(&mut self) -> Result<Vec<Feedback>> {
        Ok(vec![])
    }
}

#[test]
fn a_failed_release_keeps_the_slot_and_its_device() -> Result<()> {
    let log = Log::default();
    let fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut c = Controllers::new("s", vec![], factory(&log));
    c.arrive(
        arrival(0, ControllerType::Xbox, "aa"),
        Some(Box::new(Stuck(fail.clone()))),
        None,
    )?;
    c.snapshot(&state(&[(1, 1, 0)]))?; // slot 0 left
    fail.store(true, std::sync::atomic::Ordering::Relaxed);
    let other = arrival(0, ControllerType::Dualsense, "bb");
    let replace = c.arrive(other, Some(fake(&log, 30, EmulatorKind::Dualsense)), None);
    assert_eq!(replace.unwrap_err().to_string(), "release failed");
    let mut again = arrival(0, ControllerType::Xbox, "aa");
    again.generation = 2;
    assert!(c.arrive(again.clone(), None, None).is_err());
    // Both failures left the absent slot with its Xbox device in place.
    fail.store(false, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(c.needs(&again)?, None);
    assert_eq!(c.arrive(again, None, None)?, EmulatorKind::Xbox);
    Ok(())
}

#[test]
fn generic_slots_keep_distinct_devices_and_tag_feedback_and_keep_removed_slots() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    c.snapshot(&InputState::default())?; // the launch creates slot 0 before the game starts
    let mut input = state(&[(0, 3, 1), (2, 8, 2)]);
    c.snapshot(&input)?;
    assert_eq!(
        events(&log),
        [
            "1:make:Plain:0",
            "1:buttons:0",
            "1:release",
            "1:buttons:1",
            "2:make:Plain:2",
            "2:buttons:2"
        ]
    );
    assert_eq!(
        tags(&c.poll_tagged_feedback(Instant::now())?),
        [(0, 3), (2, 8)]
    );
    input.controllers.pop();
    c.snapshot(&input)?;
    assert_eq!(events(&log)[6..], ["2:release", "1:buttons:1"]);
    input.controllers[0].generation = 4;
    c.snapshot(&input)?;
    assert_eq!(c.poll_tagged_feedback(Instant::now())?[0].1, 4);
    let before = events(&log).len();
    input.controllers[0].slot = 16; // past the wire bound
    assert!(c.snapshot(&input).is_err());
    assert_eq!(events(&log).len(), before);
    c.release()?;
    assert_eq!(events(&log)[before..], ["1:release", "2:release"]);
    Ok(())
}

/// A raw relay without UHID: counts releases and reports one output per poll; on the
/// typed lane it logs each input report's button byte and hands back `outputs`.
struct FakeRelay(Log);
struct TypedRelay {
    product: u16,
    log: Log,
    outputs: Arc<Mutex<Vec<Vec<u8>>>>,
    remembered: Vec<Vec<u8>>,
    /// Its controller sends no raw input (unplugged on the client).
    idle: Arc<std::sync::atomic::AtomicBool>,
}
impl Relay for TypedRelay {
    fn capabilities(&self, controller_audio: bool) -> ControllerCapabilities {
        FakeRelay(self.log.clone()).capabilities(controller_audio)
    }
    fn input(&mut self, _: &MediaFrame, _: u64) -> Result<Instant> {
        self.log.lock().unwrap().push("raw:frame".into());
        Ok(Instant::now())
    }
    fn release(&mut self) -> Result<()> {
        self.log.lock().unwrap().push("raw:release".into());
        Ok(())
    }
    fn new_attachment(&mut self) -> Result<()> {
        Ok(())
    }
    fn poll_feedback(&mut self, now: Instant) -> Result<Vec<Feedback>> {
        FakeRelay(self.log.clone()).poll_feedback(now)
    }
    fn send_input(&mut self, report: &[u8]) -> Result<()> {
        self.log
            .lock()
            .unwrap()
            .push(format!("raw:typed:{}", report[8]));
        if self.product == 0x0df2 {
            self.log
                .lock()
                .unwrap()
                .push(format!("edge:extras:{}", report[10] & 0xf0));
        }
        Ok(())
    }
    fn identity(&self) -> (u16, u16) {
        (0x054c, self.product)
    }
    fn outputs(&mut self) -> Result<Vec<Vec<u8>>> {
        Ok(std::mem::take(&mut *self.outputs.lock().unwrap()))
    }
    fn remembered(&self) -> Vec<Vec<u8>> {
        self.remembered.clone()
    }
    fn idle(&self) -> bool {
        self.idle.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn raw_source(&mut self, calibration: &[u8]) {
        let speed = i16::from_le_bytes([calibration[19], calibration[20]]);
        self.log.lock().unwrap().push(format!("raw:source:{speed}"));
    }
}
impl Drop for TypedRelay {
    fn drop(&mut self) {
        self.log.lock().unwrap().push("raw:drop".into());
    }
}
fn report(feedback: &Feedback) -> Vec<u8> {
    myinput::DualSenseUsbReport::default()
        .with_feedback(feedback)
        .unwrap()
        .bytes()
        .to_vec()
}

#[test]
fn an_edge_keeps_its_extra_buttons_after_switching_to_typed() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    let cable = arrival(0, ControllerType::DualsenseEdge, "dd");
    let relay = TypedRelay {
        product: 0x0df2,
        log: log.clone(),
        outputs: Arc::default(),
        remembered: vec![],
        idle: Arc::default(),
    };
    assert_eq!(
        c.arrive(cable.clone(), None, Some(Box::new(relay)))?,
        EmulatorKind::DualsenseEdge
    );
    assert!(c.raw_identity().is_some());

    let typed = ControllerArrival {
        generation: 2,
        ..cable
    };
    assert_eq!(c.needs(&typed)?, None);
    assert_eq!(c.arrive(typed, None, None)?, EmulatorKind::DualsenseEdge);
    assert!(c.raw_identity().is_none());
    for (bit, mask) in [(16, 128), (17, 64), (18, 32), (19, 16)] {
        c.snapshot(&state(&[(0, 2, 1 << bit)]))?;
        assert_eq!(events(&log).last().unwrap(), &format!("edge:extras:{mask}"));
    }
    assert!(!events(&log).contains(&"raw:drop".into()));
    Ok(())
}

#[test]
fn both_raw_receive_paths_track_dualshock_4_activity_and_latency() -> Result<()> {
    use myinput::raw_family::Layout;

    let mut states = vec![];
    for holder in [
        Holder::Screen,
        Holder::Attached {
            device: "peer".into(),
            epoch: 7,
        },
    ] {
        let log = Log::default();
        let mut c = Controllers::new("s", vec![], factory(&log));
        let mut pad = arrival(0, ControllerType::Dualshock4, "dd");
        pad.raw = Some(myinput::DualSenseHidOffer {
            session_id: "ab".repeat(32),
            vendor: 0x054c,
            product: 0x09cc,
            usb_version: 0x100,
            descriptor: Layout::DualShock4.usb_descriptor().to_vec(),
            features: [
                (
                    0x02,
                    include_bytes!(
                        "../../input/myinput/tests/fixtures/dualshock4/usb-feature-02.bin"
                    )
                    .to_vec(),
                ),
                (
                    0x12,
                    include_bytes!(
                        "../../input/myinput/tests/fixtures/dualshock4/usb-feature-12.bin"
                    )
                    .to_vec(),
                ),
                (
                    0xa3,
                    include_bytes!("../../input/myinput/tests/fixtures/dualshock4/feature-a3.bin")
                        .to_vec(),
                ),
            ]
            .into(),
        });
        let (pending, refused) = c.plan_for(&holder, "s", vec![pad], Some(0));
        assert!(refused.is_empty());
        let relay = TypedRelay {
            product: 0x09cc,
            log,
            outputs: Arc::default(),
            remembered: vec![],
            idle: Arc::default(),
        };
        assert_eq!(
            c.seat("s", pending.build_with(Box::new(relay)))?,
            [(0, EmulatorKind::Dualshock4)]
        );
        let seat = c.seats.find(&holder, 0).unwrap();
        let mut neutral = Layout::DualShock4.neutral_input();
        neutral[7] = 0xfc; // sequence, with no PS or touchpad button
        neutral[10..24].fill(0x55); // timestamp, battery and motion
        let mut pressed = neutral;
        pressed[7] |= 2; // touchpad click
        for (i, payload) in [neutral, pressed, neutral].into_iter().enumerate() {
            let frame = MediaFrame {
                kind: MediaKind::HidInput,
                epoch: 7,
                frame_id: i as u64,
                pts_ns: None,
                payload: payload.to_vec(),
            };
            let arrived = Some(Instant::now());
            match holder {
                Holder::Screen => c.native_input(&frame, 7, arrived)?,
                _ => c.native_input_for(&holder, &frame, 7, arrived)?,
            }
            assert_eq!(c.input_latency.sample_count(seat), i + 1);
            states.push(c.pad_uses(false)[0].active);
        }
    }
    assert_eq!(states, [false, true, false, false, true, false]);
    Ok(())
}

#[tokio::test]
async fn the_raw_slot_keeps_its_device_across_a_lane_change() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec!["dualsense".into()], factory(&log));
    c.haptics = Some(Arc::default());
    let outputs = Arc::new(Mutex::new(vec![]));
    let light = Feedback::Light { rgb: [1, 2, 3] };
    let relay = TypedRelay {
        product: 0x0ce6,
        log: log.clone(),
        outputs: outputs.clone(),
        remembered: vec![report(&light)],
        idle: Arc::default(),
    };
    let mut cable = arrival(0, ControllerType::Dualsense, "dd");
    cable.generation = 1;
    c.arrive(cable.clone(), None, Some(Box::new(relay)))?;
    assert!(c.raw_identity().is_some() && c.haptics().is_none());
    // Cable pulled, back on Bluetooth: the same controller, typed, one generation on.
    let mut bluetooth = cable.clone();
    bluetooth.generation = 2;
    assert_eq!(c.needs(&bluetooth)?, None);
    let pending = c.plan("s", vec![bluetooth])?;
    assert!(
        pending
            .wanted
            .iter()
            .all(|(_, kind, relay)| kind.is_none() && !relay)
    );
    assert_eq!(
        c.seat("s", pending.build().await)?,
        [(0, EmulatorKind::Dualsense)]
    );
    // No raw slot now: the feedback stream closes and haptics become rumble.
    assert_eq!(c.raw_identity(), None);
    assert!(c.haptics().is_some());
    // Snapshots feed the same device; raw frames are ignored.
    c.snapshot(&state(&[(0, 2, 1)]))?; // cross
    assert_eq!(events(&log).last().unwrap(), "raw:typed:40");
    let frame = MediaFrame {
        kind: MediaKind::HidInput,
        epoch: 7,
        frame_id: 0,
        pts_ns: None,
        payload: vec![],
    };
    c.native_input(&frame, 7, None)?;
    assert!(!events(&log).contains(&"raw:frame".into()));
    // The game's outputs come back typed, with the rumble lease; the remembered light too.
    *outputs.lock().unwrap() = vec![report(&Feedback::Rumble {
        strong: 0x40 * 257,
        weak: 0,
        duration_ms: 0,
    })];
    let feedback = c.poll_tagged_feedback(Instant::now())?;
    assert!(
        feedback
            .iter()
            .all(|(slot, generation, f)| (*slot, *generation) == (0, 2)
                && !matches!(f, Feedback::RawHid { .. }))
    );
    let kinds: Vec<_> = feedback.into_iter().map(|(_, _, f)| f).collect();
    assert!(kinds.contains(&light));
    assert!(kinds.contains(&Feedback::Rumble {
        strong: 0x40 * 257,
        weak: 0,
        duration_ms: 500
    }));
    // Presence follows snapshots on the typed lane; the device stays.
    c.snapshot(&state(&[(1, 1, 0)]))?; // slot 1 gets the plan's emulator
    assert!(events(&log).ends_with(&[
        "raw:release".into(),
        "1:make:Dualsense:1".into(),
        "1:buttons:0".into()
    ]));
    let feedback = c.poll_tagged_feedback(Instant::now())?;
    assert!(feedback.iter().all(|(slot, _, _)| *slot == 1));
    // Another controller may not take the slot while it is present again.
    c.snapshot(&state(&[(0, 2, 0)]))?;
    let stranger = arrival(0, ControllerType::Dualsense, "ee");
    assert_eq!(c.needs(&stranger).unwrap_err().to_string(), "slot in use");
    // Back on the cable: the raw lane again, still the same device (no relay built).
    let mut back = cable.clone();
    back.generation = 3;
    back.raw = Some(myinput::virtual_dualsense::synthetic_offer(
        "ab".repeat(32),
        [2, 0, 0, 0, 0, 1],
    ));
    let pending = c.plan("s", vec![back])?;
    assert!(
        pending.has_raw(),
        "the feedback stream is opened off the lock"
    );
    assert!(
        pending
            .wanted
            .iter()
            .all(|(_, kind, relay)| kind.is_none() && !relay)
    );
    assert_eq!(
        c.seat("s", pending.build().await)?,
        [(0, EmulatorKind::Dualsense)]
    );
    assert!(c.raw_identity().is_some() && c.haptics().is_none());
    let typed = events(&log)
        .iter()
        .filter(|e| e.starts_with("raw:typed"))
        .count();
    c.snapshot(&state(&[(0, 3, 1)]))?;
    // The last typed packet and departure can arrive after the cable is back.
    c.screen_input(&state(&[(0, 2, 1)]), None)?;
    assert_eq!(c.seats.get(0).unwrap().generation, 3);
    c.depart(&Holder::Screen, 0, 2)?;
    assert!(c.raw_identity().is_some());
    c.native_input(&frame, 7, None)?;
    assert!(events(&log).contains(&"raw:frame".into()));
    let after = events(&log)
        .iter()
        .filter(|e| e.starts_with("raw:typed"))
        .count();
    assert_eq!(after, typed, "the raw lane is not fed from snapshots");
    let feedback = c.poll_tagged_feedback(Instant::now())?;
    assert!(
        feedback
            .iter()
            .any(|(_, _, f)| matches!(f, Feedback::RawHid { .. }))
    );
    assert!(!events(&log).iter().any(|e| e.contains("drop")));
    assert!(!events(&log).iter().any(|e| e.contains("make:Dualsense:0")));
    Ok(())
}

/// A plain USB replug (or a resumed client) announces the relayed pad again on the raw
/// lane: the game keeps its device, only the generation moves on.
#[tokio::test]
async fn a_replug_on_the_raw_lane_keeps_the_device() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    let relay = TypedRelay {
        product: 0x0ce6,
        log: log.clone(),
        outputs: Arc::default(),
        remembered: vec![],
        idle: Arc::default(),
    };
    let cable = arrival(0, ControllerType::Dualsense, "dd");
    c.arrive(cable.clone(), None, Some(Box::new(relay)))?;
    let mut again = cable;
    again.generation = 2;
    again.raw = Some(myinput::virtual_dualsense::synthetic_offer(
        "ab".repeat(32),
        [2, 0, 0, 0, 0, 1],
    ));
    assert_eq!(c.needs(&again)?, None);
    let pending = c.plan("s", vec![again])?;
    assert!(
        pending
            .wanted
            .iter()
            .all(|(_, kind, relay)| kind.is_none() && !relay)
    );
    assert_eq!(
        c.seat("s", pending.build().await)?,
        [(0, EmulatorKind::Dualsense)]
    );
    assert!(c.raw_identity().is_some());
    // Released, so the first raw input restores the remembered outputs.
    assert!(events(&log).contains(&"raw:release".into()));
    assert!(!events(&log).contains(&"raw:drop".into()));
    let feedback = c.poll_tagged_feedback(Instant::now())?;
    assert!(feedback.iter().all(|(_, generation, _)| *generation == 2));
    Ok(())
}

/// A bus change can alter the normalized offer fingerprint; arrival identity owns
/// the existing game device, including after the controller briefly played typed.
#[tokio::test]
async fn a_changed_bus_offer_keeps_the_relay_by_arrival_identity() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    let mut cable = arrival(0, ControllerType::Dualsense, "dd");
    cable.raw = Some(myinput::virtual_dualsense::synthetic_offer(
        "ab".repeat(32),
        [2, 0, 0, 0, 0, 1],
    ));
    let relay = TypedRelay {
        product: 0x0ce6,
        log: log.clone(),
        outputs: Arc::default(),
        remembered: vec![],
        idle: Arc::default(),
    };
    c.arrive(cable.clone(), None, Some(Box::new(relay)))?;
    let mut typed = cable.clone();
    typed.generation = 2;
    typed.raw = None;
    assert_eq!(c.needs(&typed)?, None);
    c.arrive(typed, None, None)?;
    let mut bluetooth = cable.clone();
    bluetooth.generation = 3;
    bluetooth.raw.as_mut().unwrap().usb_version ^= 1;
    assert_ne!(
        cable.raw.unwrap().identity_fingerprint()?,
        bluetooth.raw.as_ref().unwrap().identity_fingerprint()?
    );
    assert_eq!(c.needs(&bluetooth)?, None);
    let pending = c.plan("s", vec![bluetooth])?;
    assert!(
        pending
            .wanted
            .iter()
            .all(|(_, kind, relay)| kind.is_none() && !relay)
    );
    assert_eq!(
        c.seat("s", pending.build().await)?,
        [(0, EmulatorKind::Dualsense)]
    );
    assert!(c.raw_identity().is_some());
    assert!(
        !events(&log)
            .iter()
            .any(|e| e.contains("drop") || e.contains("make"))
    );
    assert!(
        c.poll_tagged_feedback(Instant::now())?
            .iter()
            .all(|(_, generation, _)| *generation == 3)
    );
    Ok(())
}

impl Relay for FakeRelay {
    fn capabilities(&self, controller_audio: bool) -> ControllerCapabilities {
        ControllerCapabilities {
            speaker: controller_audio,
            ..ControllerCapabilities::generic_linux()
        }
    }
    fn input(&mut self, _: &MediaFrame, _: u64) -> Result<Instant> {
        Ok(Instant::now())
    }
    fn release(&mut self) -> Result<()> {
        self.0.lock().unwrap().push("raw:release".into());
        Ok(())
    }
    fn new_attachment(&mut self) -> Result<()> {
        Ok(())
    }
    fn poll_feedback(&mut self, _: Instant) -> Result<Vec<Feedback>> {
        Ok(vec![Feedback::RawHid { report: vec![2] }])
    }
    fn send_input(&mut self, _: &[u8]) -> Result<()> {
        Ok(())
    }
    fn outputs(&mut self) -> Result<Vec<Vec<u8>>> {
        Ok(vec![])
    }
    fn remembered(&self) -> Vec<Vec<u8>> {
        vec![]
    }
    fn idle(&self) -> bool {
        false
    }
}
fn relay(log: &Log) -> Option<Box<dyn Relay>> {
    Some(Box::new(FakeRelay(log.clone())))
}

pub(in crate::runtime) fn live_restart_controllers(
    session: &str,
    raw_identity: &str,
    log: &Log,
) -> Result<Controllers> {
    let mut controllers = Controllers::new(session, vec![], factory(log));
    controllers.arrive(legacy_raw_arrival(raw_identity.into()), None, relay(log))?;
    join(
        &mut controllers,
        log,
        10,
        arrival(1, ControllerType::Xbox, "bb"),
    )?;
    Ok(controllers)
}

#[test]
fn a_raw_slot_is_not_released_when_snapshots_omit_it() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    c.arrive(
        arrival(0, ControllerType::Dualsense, "aa"),
        None,
        relay(&log),
    )?;
    join(&mut c, &log, 10, arrival(1, ControllerType::Xbox, "bb"))?;
    c.snapshot(&state(&[(1, 1, 1)]))?; // the relayed pad is never named in controllers[]
    c.snapshot(&state(&[(1, 1, 2)]))?;
    assert!(!events(&log).contains(&"raw:release".into()));
    let feedback = c.poll_tagged_feedback(Instant::now())?;
    assert!(
        feedback
            .iter()
            .any(|(slot, _, f)| *slot == 0 && matches!(f, Feedback::RawHid { .. }))
    );
    assert!(feedback.iter().any(|(slot, _, _)| *slot == 1));
    Ok(())
}

#[test]
fn an_arrival_claims_the_slot_of_a_client_without_arrivals() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    c.snapshot(&InputState::default())?; // eager slot 0: Plain, no identity
    // The same kind keeps the device; another kind replaces it.
    let same = arrival(0, ControllerType::Generic, "aa");
    assert_eq!(c.needs(&same)?, None);
    assert_eq!(c.arrive(same, None, None)?, EmulatorKind::Plain);
    assert!(!events(&log).iter().any(|e| e.contains("drop")));
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    c.snapshot(&InputState::default())?;
    let xbox = arrival(0, ControllerType::Xbox, "bb");
    assert_eq!(join(&mut c, &log, 30, xbox)?, EmulatorKind::Xbox);
    assert!(events(&log).contains(&"1:drop".into()));
    Ok(())
}

#[test]
fn a_controller_already_playing_is_refused() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    join(&mut c, &log, 10, arrival(0, ControllerType::Xbox, "aa"))?;
    let twice = arrival(1, ControllerType::Xbox, "aa");
    assert_eq!(
        c.needs(&twice).unwrap_err().to_string(),
        "controller already playing"
    );
    let refused = c.arrive(twice, Some(fake(&log, 20, EmulatorKind::Xbox)), None);
    assert_eq!(
        refused.unwrap_err().to_string(),
        "controller already playing"
    );
    Ok(())
}

#[test]
fn a_controller_moves_from_its_absent_slot() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    join(&mut c, &log, 10, arrival(0, ControllerType::Xbox, "aa"))?;
    c.snapshot(&state(&[(1, 1, 0)]))?; // slot 0 left; slot 1 gets the plan emulator
    let moved = arrival(1, ControllerType::Xbox, "aa");
    assert_eq!(join(&mut c, &log, 20, moved)?, EmulatorKind::Xbox);
    // The old slot is freed: its device stays (neutral) and the identity plays in slot 1 only.
    assert!(!events(&log).contains(&"10:drop".into()));
    assert_eq!(
        c.needs(&arrival(0, ControllerType::Xbox, "aa"))
            .unwrap_err()
            .to_string(),
        "controller already playing"
    );
    assert_eq!(c.needs(&arrival(0, ControllerType::Xbox, "cc"))?, None);
    Ok(())
}

#[test]
fn a_late_dualsense_gets_the_raw_lane() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec!["dualsense".into()], factory(&log));
    c.haptics = Some(Arc::default());
    c.snapshot(&InputState::default())?; // launched by a client without a DualSense
    assert_eq!(c.raw_identity(), None);
    assert!(c.haptics().is_some());
    let late = arrival(0, ControllerType::Dualsense, "dd");
    assert_eq!(c.arrive(late, None, relay(&log))?, EmulatorKind::Dualsense);
    assert_eq!(c.raw_identity(), Some("dd".repeat(32)));
    assert!(c.haptics().is_none(), "the relay streams the pad sink");
    assert!(events(&log).contains(&"1:drop".into()));
    Ok(())
}

#[test]
fn resume_without_the_launch_controller_keeps_keyboard_and_mouse() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    c.arrive(slots_legacy(), None, relay(&log))?; // launched with a DualSense
    let keys = InputState {
        keyboard_keys: vec![30],
        mouse_buttons: 1,
        ..Default::default()
    };
    c.snapshot(&keys)?; // another client: keys, no controllers
    assert!(c.raw_identity().is_some());
    assert!(!events(&log).iter().any(|e| e.contains("make")));
    Ok(())
}
fn slots_legacy() -> ControllerArrival {
    legacy_raw_arrival("ee".repeat(32))
}

#[tokio::test]
async fn a_failed_emulator_build_returns_every_reserved_seat() -> Result<()> {
    let log = Log::default();
    let make = factory(&log);
    let mut c = Controllers::new(
        "s",
        vec![],
        Arc::new(move |kind, slot| {
            anyhow::ensure!(slot != 1, "fake setup failure");
            make(kind, slot)
        }),
    );
    let first = arrival(0, ControllerType::Xbox, "aa");
    let second = arrival(1, ControllerType::Xbox, "bb");
    let pending = c.plan("s", vec![first.clone(), second])?;
    let built = pending.build().await;
    assert!(!built.succeeded());
    assert_eq!(
        c.seat("s", built).unwrap_err().to_string(),
        "fake setup failure"
    );
    assert!(c.seats_of(&Holder::Screen).is_empty());
    assert!(events(&log).contains(&"1:drop".into()));
    let retry = c.plan("s", vec![first])?.build().await;
    assert_eq!(c.seat("s", retry)?, [(0, EmulatorKind::Xbox)]);
    Ok(())
}

#[tokio::test]
async fn duplicate_arrival_cannot_replace_a_build_in_progress() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    let pad = arrival(0, ControllerType::Xbox, "aa");
    let first = c.plan("s", vec![pad.clone()])?;
    assert!(c.plan("s", vec![pad]).is_err());
    assert_eq!(c.seat("s", first.build().await)?, [(0, EmulatorKind::Xbox)]);
    assert!(!c.seats.get(0).unwrap().pending);
    Ok(())
}

#[tokio::test]
async fn abandoning_a_replug_never_restores_a_superseded_build() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    let mut pad = arrival(0, ControllerType::Xbox, "aa");
    let first = c.plan("s", vec![pad.clone()])?;
    pad.generation += 1;
    let second = c.plan("s", vec![pad])?;
    assert!(c.seat("s", first.build().await)?.is_empty());
    c.abandon(second);
    assert!(c.seats_of(&Holder::Screen).is_empty());
    Ok(())
}

#[test]
fn abandoning_an_old_plan_does_not_cancel_the_new_screens_pad() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    let old = c.plan("s", vec![arrival(0, ControllerType::Xbox, "aa")])?;
    c.new_attachment()?;
    let new = c.plan("s", vec![arrival(0, ControllerType::Xbox, "bb")])?;
    c.abandon(old);
    assert_eq!(c.seats_of(&Holder::Screen), [0]);
    c.abandon(new);
    assert!(c.seats_of(&Holder::Screen).is_empty());
    Ok(())
}

#[tokio::test]
async fn a_screen_reusing_the_same_numbers_keeps_its_own_pending_build() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    let old = c.plan("s", vec![arrival(0, ControllerType::Xbox, "aa")])?;
    c.new_attachment()?;
    let new = c.plan("s", vec![arrival(0, ControllerType::Xbox, "bb")])?;
    assert!(c.seat("s", old.build().await)?.is_empty());
    assert!(c.seats.get(0).unwrap().pending);
    assert_eq!(c.seat("s", new.build().await)?, [(0, EmulatorKind::Xbox)]);
    assert!(!c.seats.get(0).unwrap().pending);
    Ok(())
}

#[tokio::test]
async fn devices_built_for_an_ended_session_are_not_seated() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    let pending = c.plan("one", vec![arrival(2, ControllerType::Xbox, "aa")])?;
    let built = pending.build().await;
    assert_eq!(
        c.seat("two", built).unwrap_err().to_string(),
        "the session changed while the controller was set up"
    );
    assert!(events(&log).contains(&"1:drop".into()));
    let built = c
        .plan("one", vec![arrival(2, ControllerType::Xbox, "aa")])?
        .build()
        .await;
    assert_eq!(c.seat("one", built)?, [(2, EmulatorKind::Xbox)]);
    Ok(())
}

/// An emulator that hands out whatever the test queued, as the game's outputs.
struct Canned(EmulatorKind, Arc<Mutex<Vec<Feedback>>>);
impl Emulator for Canned {
    fn kind(&self) -> EmulatorKind {
        self.0
    }
    fn apply(&mut self, _: &ControllerState) -> Result<()> {
        Ok(())
    }
    fn release(&mut self) -> Result<()> {
        Ok(())
    }
    fn feedback(&mut self) -> Result<Vec<Feedback>> {
        Ok(std::mem::take(&mut *self.1.lock().unwrap()))
    }
}

#[test]
fn remembered_typed_state_is_renewed_every_100_ms_and_on_return() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    let game = Arc::new(Mutex::new(vec![]));
    let silent = Arc::new(Mutex::new(vec![]));
    for (slot, who, queue) in [(0, "aa", &game), (1, "bb", &silent)] {
        let canned = Canned(EmulatorKind::Dualsense, queue.clone());
        c.arrive(
            arrival(slot, ControllerType::Dualsense, who),
            Some(Box::new(canned)),
            None,
        )?;
    }
    c.snapshot(&state(&[(0, 1, 0), (1, 1, 0)]))?;
    let t0 = Instant::now();
    let at = |ms| t0 + std::time::Duration::from_millis(ms);
    let (l, r) = (vec![1; 11], vec![2; 11]);
    let set = |items: Vec<Feedback>| *game.lock().unwrap() = items;
    let poll = |c: &mut Controllers, ms| -> Result<Vec<Feedback>> {
        let out = c.poll_tagged_feedback(at(ms))?;
        assert!(
            out.iter().all(|(slot, _, _)| *slot == 0),
            "nothing set on slot 1"
        );
        Ok(out.into_iter().map(|(_, _, f)| f).collect())
    };
    let triggers = |left: &Vec<u8>, right: &Vec<u8>| Feedback::AdaptiveTriggers {
        left: left.clone(),
        right: right.clone(),
    };
    let rumble = Feedback::Rumble {
        strong: 1,
        weak: 0,
        duration_ms: 500,
    };
    assert_eq!(poll(&mut c, 0)?, []);
    set(vec![
        rumble.clone(),
        triggers(&l, &vec![]),
        Feedback::Light { rgb: [1, 2, 3] },
    ]);
    assert_eq!(
        poll(&mut c, 10)?,
        [
            rumble.clone(),
            triggers(&l, &vec![]),
            Feedback::Light { rgb: [1, 2, 3] }
        ]
    );
    // A fresh partial update is forwarded as it came; the renewal merges both sides.
    set(vec![triggers(&vec![], &r)]);
    assert_eq!(poll(&mut c, 50)?, [triggers(&vec![], &r)]);
    assert_eq!(poll(&mut c, 60)?, []);
    assert_eq!(
        poll(&mut c, 110)?,
        [triggers(&l, &r), Feedback::Light { rgb: [1, 2, 3] }]
    );
    set(vec![Feedback::PlayerLeds { mask: 1 }]);
    assert_eq!(poll(&mut c, 150)?, [Feedback::PlayerLeds { mask: 1 }]);
    let all = |rgb| {
        vec![
            triggers(&l, &r),
            Feedback::Light { rgb },
            Feedback::PlayerLeds { mask: 1 },
        ]
    };
    assert_eq!(poll(&mut c, 210)?, all([1, 2, 3]));
    assert_eq!(poll(&mut c, 250)?, []);
    // Absent: the game's change is remembered, not sent; on return everything goes at once.
    c.snapshot(&state(&[(1, 1, 0)]))?;
    set(vec![Feedback::Light { rgb: [9, 9, 9] }]);
    assert_eq!(poll(&mut c, 260)?, []);
    assert_eq!(
        poll(&mut c, 330)?,
        [],
        "absent stays silent past its due time"
    );
    c.snapshot(&state(&[(0, 1, 0), (1, 1, 0)]))?;
    assert_eq!(poll(&mut c, 340)?, all([9, 9, 9]));
    // A new generation of the same controller gets the state at once too.
    c.snapshot(&state(&[(0, 2, 0), (1, 1, 0)]))?;
    assert_eq!(poll(&mut c, 350)?, all([9, 9, 9]));
    assert_eq!(poll(&mut c, 360)?, []);
    // Another kind replaces the device: the former game state is forgotten.
    c.snapshot(&state(&[(1, 1, 0)]))?;
    let xbox = Canned(EmulatorKind::Xbox, game.clone());
    c.arrive(
        arrival(0, ControllerType::Xbox, "cc"),
        Some(Box::new(xbox)),
        None,
    )?;
    let typed = &c.slots[&0].typed;
    assert!(typed.left.is_empty() && typed.light.is_none() && typed.leds.is_none());
    c.snapshot(&state(&[(0, 1, 0), (1, 1, 0)]))?;
    assert_eq!(poll(&mut c, 400)?, []);
    Ok(())
}

#[test]
fn a_repeated_identical_light_between_renewals_emits_nothing() {
    let t0 = Instant::now();
    let at = |ms| t0 + Duration::from_millis(ms);
    let mut typed = Typed::default();
    let light = |v| Feedback::Light { rgb: [v; 3] };
    assert_eq!(typed.step(vec![light(1)], true, at(0)), [light(1)]);
    assert_eq!(typed.step(vec![light(1)], true, at(40)), []);
    assert_eq!(typed.step(vec![light(2)], true, at(50)), [light(2)]);
    assert_eq!(typed.step(vec![light(2)], true, at(60)), []);
    assert_eq!(
        typed.step(vec![light(2)], true, at(100)),
        [light(2)],
        "renewal"
    );
}

#[test]
fn an_unchanged_trigger_side_is_not_sent_again_between_renewals() {
    let t0 = Instant::now();
    let at = |ms| t0 + Duration::from_millis(ms);
    let mut typed = Typed::default();
    let triggers = |left: u8, right: u8| Feedback::AdaptiveTriggers {
        left: if left == 0 { vec![] } else { vec![left; 11] },
        right: if right == 0 { vec![] } else { vec![right; 11] },
    };
    assert_eq!(
        typed.step(vec![triggers(1, 2)], true, at(0)),
        [triggers(1, 2)]
    );
    // Only the right side changed: only it goes, once.
    assert_eq!(
        typed.step(vec![triggers(1, 3)], true, at(30)),
        [triggers(0, 3)]
    );
    assert_eq!(typed.step(vec![triggers(1, 3)], true, at(40)), []);
    assert_eq!(
        typed.step(vec![triggers(1, 3)], true, at(100)),
        [triggers(1, 3)]
    );
}

#[test]
fn profile_is_applied_before_the_virtual_output() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    c.set_profile(Profile {
        swap_face_buttons: true,
        ..Default::default()
    })?;
    c.snapshot(&InputState {
        controller: ControllerState {
            buttons: 1,
            ..Default::default()
        },
        ..Default::default()
    })?;
    assert_eq!(events(&log).last().unwrap(), "1:buttons:2");
    Ok(())
}

/// A raw arrival as a resumed client sends it (the offer is never opened by `plan`).
fn raw_arrival(slot: u8, who: &str) -> ControllerArrival {
    ControllerArrival {
        raw: Some(myinput::virtual_dualsense::synthetic_offer(
            "ab".repeat(32),
            [2, 0, 0, 0, 0, 1],
        )),
        ..arrival(slot, ControllerType::Dualsense, who)
    }
}

#[test]
fn new_screen_after_hand_over_takes_free_seats_on_kept_devices() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    join(&mut c, &log, 10, arrival(0, ControllerType::Xbox, "bb"))?;
    c.new_attachment()?;
    assert!(c.seat_record(0).is_none());
    join(&mut c, &log, 20, arrival(0, ControllerType::Xbox, "cc"))?;
    assert_eq!(c.emulators(), [(0, EmulatorKind::Xbox)]);
    c.snapshot(&state(&[(0, 1, 5)]))?;
    let events = events(&log);
    assert!(!events.iter().any(|event| event == "10:drop"));
    assert_eq!(events.last().unwrap(), "10:buttons:5");
    Ok(())
}

/// Play here (a cut-over, a hand-over, or D to R on a window game): the old screen's pad is
/// released strictly before the new screen's first state, on the same device, and the new
/// screen's DualSense keeps the Xbox pad the game already has.
#[test]
fn a_new_screen_keeps_each_seats_device_and_kind() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    join(&mut c, &log, 10, arrival(0, ControllerType::Xbox, "dd"))?;
    c.snapshot(&state(&[(0, 1, 1)]))?;
    c.release_screen()?;
    c.new_attachment()?;
    let next = arrival(0, ControllerType::Dualsense, "rr");
    assert_eq!(c.needs(&next)?, None, "the game's pad kind stays");
    assert_eq!(join(&mut c, &log, 20, next)?, EmulatorKind::Xbox);
    c.snapshot(&state(&[(0, 1, 9)]))?;
    let events = events(&log);
    assert!(
        !events
            .iter()
            .any(|e| e.contains("make") || e.contains("drop"))
    );
    let neutral = events.iter().position(|e| e == "10:release").unwrap();
    let first = events.iter().position(|e| e == "10:buttons:9").unwrap();
    assert!(neutral < first, "{events:?}");
    // Once seated, a pad swapped on the same screen follows the controller as before.
    c.snapshot(&state(&[(1, 1, 0)]))?;
    let other = arrival(0, ControllerType::Dualshock4, "ss");
    assert_eq!(c.needs(&other)?, Some(EmulatorKind::Dualshock4));
    Ok(())
}

/// The game's own controller type or list still retypes a carried seat.
#[test]
fn a_new_screen_retypes_only_when_the_game_asks() -> Result<()> {
    for asks in [
        |c: &mut Controllers| c.set_virtual_pad(Some(EmulatorKind::Dualsense)),
        |c: &mut Controllers| c.set_supported(vec![EmulatorKind::Dualsense]),
    ] {
        let log = Log::default();
        let mut c = Controllers::new("s", vec![], factory(&log));
        join(&mut c, &log, 10, arrival(0, ControllerType::Xbox, "dd"))?;
        c.new_attachment()?;
        asks(&mut c);
        let next = arrival(0, ControllerType::Dualsense, "rr");
        assert_eq!(c.needs(&next)?, Some(EmulatorKind::Dualsense));
    }
    Ok(())
}

/// A carried seat on a raw-lane DualSense keeps that device for a new screen's typed pad,
/// fed typed, unless the game asks for another kind.
#[test]
fn a_carried_raw_dualsense_keeps_its_device_for_a_typed_pad() -> Result<()> {
    for asks in [false, true] {
        let log = Log::default();
        let mut c = Controllers::new("s", vec![], factory(&log));
        c.arrive(raw_arrival(0, "dd"), None, relay(&log))?;
        c.release_screen()?;
        c.new_attachment()?;
        if asks {
            c.set_virtual_pad(Some(EmulatorKind::Xbox));
        }
        let next = arrival(0, ControllerType::Xbox, "rr");
        if asks {
            assert_eq!(c.needs(&next)?, Some(EmulatorKind::Xbox));
            continue;
        }
        assert_eq!(c.needs(&next)?, None, "the game's DualSense stays");
        assert_eq!(join(&mut c, &log, 20, next)?, EmulatorKind::Dualsense);
        assert!(
            !events(&log)
                .iter()
                .any(|e| e.contains("make") || e.contains("drop"))
        );
    }
    Ok(())
}

/// A phone joined a window game with an Xbox pad, then took the game over: its seat is
/// carried into the stream session's controllers.
async fn taken_over(log: &Log) -> Result<Controllers> {
    let mut window = Controllers::new("w", vec![], factory(log));
    let phone = Holder::Attached {
        device: "phone".into(),
        epoch: 3,
    };
    let pad = arrival(0, ControllerType::Xbox, "dd");
    let (pending, refused) = window.plan_for(&phone, "w", vec![pad], None);
    assert!(refused.is_empty());
    window.seat("w", pending.build().await)?;
    window.pads(&phone, &state(&[(0, 1, 1)]).controllers, None)?;
    let carried = window.hand_off("phone");
    assert_eq!(carried.len(), 1);
    assert!(
        window.players().is_empty(),
        "the phone left the window game"
    );
    let mut stream = Controllers::new("s", vec![], factory(log));
    stream.carry_in(carried);
    Ok(stream)
}

/// Play here from a device that joined the window game: its screen pad keeps the very same
/// device, written neutral before the pad's first state.
#[tokio::test]
async fn a_joined_device_taking_the_game_keeps_its_pad() -> Result<()> {
    let log = Log::default();
    let mut stream = taken_over(&log).await?;
    let next = arrival(0, ControllerType::Xbox, "rr");
    assert_eq!(stream.needs(&next)?, None);
    assert_eq!(stream.arrive(next, None, None)?, EmulatorKind::Xbox);
    stream.snapshot(&state(&[(0, 1, 9)]))?;
    let events = events(&log);
    assert_eq!(events.iter().filter(|e| e.contains(":make:")).count(), 1);
    assert!(!events.iter().any(|e| e.contains("drop")), "{events:?}");
    let neutral = events.iter().position(|e| e == "1:release").unwrap();
    let first = events.iter().position(|e| e == "1:buttons:9").unwrap();
    assert!(neutral < first, "{events:?}");
    Ok(())
}

/// Another pad kind keeps the carried device and kind unless the game asks for a kind.
#[tokio::test]
async fn a_taken_over_seat_retypes_only_when_the_game_asks() -> Result<()> {
    let log = Log::default();
    let mut stream = taken_over(&log).await?;
    let next = arrival(0, ControllerType::Dualsense, "rr");
    assert_eq!(stream.needs(&next)?, None);
    assert_eq!(stream.arrive(next.clone(), None, None)?, EmulatorKind::Xbox);

    let mut stream = taken_over(&log).await?;
    stream.set_virtual_pad(Some(EmulatorKind::Dualsense));
    assert_eq!(stream.needs(&next)?, Some(EmulatorKind::Dualsense));
    Ok(())
}

/// Launched with the Xbox pad (slot 0); a wired DualSense joined typed (slot 1). The
/// resumed client finds the DualSense first: raw in slot 0, the Xbox pad in slot 1.
#[test]
fn a_resume_with_swapped_slots_seats_both_controllers() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    join(&mut c, &log, 10, arrival(0, ControllerType::Xbox, "bb"))?;
    join(
        &mut c,
        &log,
        20,
        arrival(1, ControllerType::Dualsense, "dd"),
    )?;
    c.snapshot(&state(&[(0, 1, 1), (1, 1, 2)]))?;
    c.new_attachment()?;
    // Before its pads are seated the new client sends the legacy form.
    c.snapshot(&InputState::default())?;
    assert!(!events(&log).iter().any(|e| e.contains("make")));
    let raw = raw_arrival(0, "dd");
    let xbox = arrival(1, ControllerType::Xbox, "bb");
    let pending = c.plan("s", vec![raw.clone(), xbox.clone()])?;
    assert!(pending.has_raw());
    // Seated as `Pending::build` would: a new relay for the raw offer, an Xbox device.
    c.arrive(raw, None, relay(&log))?;
    assert_eq!(join(&mut c, &log, 30, xbox)?, EmulatorKind::Xbox);
    assert_eq!(
        c.emulators(),
        [(0, EmulatorKind::Dualsense), (1, EmulatorKind::Xbox)]
    );
    assert_eq!(c.raw_identity(), Some("dd".repeat(32)));
    c.snapshot(&state(&[(1, 1, 5)]))?;
    assert_eq!(events(&log).last().unwrap(), "30:buttons:5");
    Ok(())
}

/// A game set to Xbox gets an Xbox device for a DualSense's raw offer too.
#[test]
fn a_game_set_to_xbox_plays_a_raw_offer_typed() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    assert!(c.retype(Some(EmulatorKind::Xbox))?.is_none());
    let pending = c.plan("s", vec![raw_arrival(0, "dd")])?;
    assert!(!pending.has_raw());
    assert_eq!(pending.wanted[0].1, Some(EmulatorKind::Xbox));
    assert!(!pending.wanted[0].2, "no relay");
    Ok(())
}

/// A launch whose plan carries Xbox (the game's own type, or Automatic for a listed game):
/// the TV's launch has no pad, so seat 0 is made Xbox before the game; the first DualSense
/// (typed, or with a raw offer), and one that joins later, play on Xbox pads with no raw
/// lane, and the same type again rebuilds nothing.
#[tokio::test]
async fn a_launch_set_to_xbox_gives_every_pad_the_xbox_pad_from_the_first() -> Result<()> {
    for first in [
        arrival(0, ControllerType::Dualsense, "dd"),
        raw_arrival(0, "dd"),
    ] {
        let log = Log::default();
        let mut c = Controllers::new("s", vec![], factory(&log));
        c.set_virtual_pad(Some(EmulatorKind::Xbox));
        // `launch_planned` for a launch without controllers.
        let built = c.plan("s", vec![])?.build().await;
        c.seat("s", built)?;
        c.placeholder()?;
        assert_eq!(events(&log), ["1:make:Xbox:0"]);
        let pending = c.plan("s", vec![first])?;
        assert!(!pending.has_raw(), "the raw lane is refused");
        assert_eq!(
            c.seat("s", pending.build().await)?,
            [(0, EmulatorKind::Xbox)]
        );
        assert_eq!(c.raw_identity(), None);
        let pending = c.plan("s", vec![raw_arrival(1, "ee")])?;
        assert!(!pending.has_raw());
        assert_eq!(
            c.seat("s", pending.build().await)?,
            [(1, EmulatorKind::Xbox)]
        );
        assert!(c.retype(Some(EmulatorKind::Xbox))?.is_none());
        let made = events(&log);
        assert_eq!(
            made.iter()
                .filter(|e| e.contains(":make:"))
                .collect::<Vec<_>>(),
            ["1:make:Xbox:0", "2:make:Xbox:1"]
        );
    }
    Ok(())
}

/// The DualSense played typed in slot 0; the resumed client relays it raw there.
#[test]
fn raw_at_slot_0_after_typed_at_slot_0_keeps_one_device() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    join(
        &mut c,
        &log,
        10,
        arrival(0, ControllerType::Dualsense, "dd"),
    )?;
    c.snapshot(&state(&[(0, 1, 1)]))?;
    c.new_attachment()?;
    c.snapshot(&InputState::default())?;
    let raw = raw_arrival(0, "dd");
    assert!(c.plan("s", vec![raw.clone()])?.has_raw());
    c.arrive(raw, None, relay(&log))?;
    // The typed emulator is gone; the relay is the slot's one device.
    assert!(events(&log).contains(&"10:drop".into()));
    assert_eq!(c.emulators(), [(0, EmulatorKind::Dualsense)]);
    c.snapshot(&state(&[(0, 1, 3)]))?;
    c.snapshot(&InputState::default())?;
    assert!(!events(&log).iter().any(|e| e.contains("make")));
    assert_eq!(c.raw_identity(), Some("dd".repeat(32)));
    // Typed again in slot 0 (off the cable): the same relay, no new device.
    let mut typed = arrival(0, ControllerType::Dualsense, "dd");
    typed.generation = 2;
    assert_eq!(c.needs(&typed)?, None);
    c.arrive(typed, None, None)?;
    assert_eq!(c.raw_identity(), None);
    assert_eq!(c.emulators(), [(0, EmulatorKind::Dualsense)]);
    assert!(!events(&log).iter().any(|e| e.contains("make")));
    Ok(())
}

/// The relayed DualSense comes back raw in another slot: the game keeps its relay.
#[test]
fn the_relay_moves_to_the_slot_a_resumed_client_gives_it() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    c.arrive(
        arrival(0, ControllerType::Dualsense, "dd"),
        None,
        relay(&log),
    )?;
    join(&mut c, &log, 10, arrival(1, ControllerType::Xbox, "bb"))?;
    c.new_attachment()?;
    let raw = raw_arrival(1, "dd");
    let xbox = arrival(0, ControllerType::Xbox, "bb");
    let pending = c.plan("s", vec![raw.clone(), xbox.clone()])?;
    // No new relay. The plan cannot know the Xbox pad's device will be swapped into
    // slot 0, so it asks for one; seating keeps the existing device and drops it.
    assert!(pending.wanted.iter().all(|(_, _, relay)| !relay));
    let spare = pending.wanted[1].1.map(|kind| fake(&log, 99, kind));
    c.arrive(raw, None, None)?;
    c.arrive(xbox, spare, None)?;
    assert_eq!(
        c.emulators(),
        [(0, EmulatorKind::Xbox), (1, EmulatorKind::Dualsense)]
    );
    assert!(
        !events(&log)
            .iter()
            .any(|e| e.contains("make") || e.starts_with("10:drop"))
    );
    c.snapshot(&state(&[(0, 1, 4)]))?;
    assert_eq!(events(&log).last().unwrap(), "10:buttons:4");
    let feedback = c.poll_tagged_feedback(Instant::now())?;
    assert!(
        feedback
            .iter()
            .any(|(slot, _, f)| *slot == 1 && matches!(f, Feedback::RawHid { .. }))
    );
    Ok(())
}

/// A phone (no arrivals) resumes: its plain snapshots still drive slot 0's device.
#[test]
fn a_legacy_client_keeps_slot_0_after_resume() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec!["dualsense".into()], factory(&log));
    let plain = |buttons| InputState {
        controller: ControllerState {
            buttons,
            ..Default::default()
        },
        ..Default::default()
    };
    c.snapshot(&plain(1))?;
    c.new_attachment()?;
    assert_eq!(tags(&c.poll_tagged_feedback(Instant::now())?), []);
    c.snapshot(&plain(5))?;
    assert_eq!(events(&log).last().unwrap(), "1:buttons:5");
    assert_eq!(
        events(&log).iter().filter(|e| e.contains("make")).count(),
        1
    );
    assert_eq!(tags(&c.poll_tagged_feedback(Instant::now())?), [(0, 0)]);
    Ok(())
}

/// A legacy offer (launched with `controller`) sends no arrival: its first raw frame
/// after a resume makes its slot present again.
#[test]
fn a_legacy_raw_slot_returns_with_its_first_frame() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    c.arrive(slots_legacy(), None, relay(&log))?;
    c.new_attachment()?;
    c.snapshot(&InputState::default())?;
    assert_eq!(tags(&c.poll_tagged_feedback(Instant::now())?), []);
    let frame = MediaFrame {
        kind: MediaKind::HidInput,
        epoch: 7,
        frame_id: 0,
        pts_ns: None,
        payload: vec![],
    };
    c.native_input(&frame, 7, None)?;
    assert_eq!(tags(&c.poll_tagged_feedback(Instant::now())?), [(0, 0)]);
    assert!(!events(&log).iter().any(|e| e.contains("make")));
    Ok(())
}

#[test]
fn a_slot_without_an_arrival_gets_rumble_only() -> Result<()> {
    let game = Arc::new(Mutex::new(vec![]));
    let queue = game.clone();
    let make: MakeEmulator = Arc::new(move |kind, _| Ok(Box::new(Canned(kind, queue.clone()))));
    let mut c = Controllers::new("s", vec!["dualsense".into()], make);
    c.snapshot(&InputState::default())?; // a phone: slot 0 without identity
    let mine = Arc::new(Mutex::new(vec![]));
    let canned = Canned(EmulatorKind::Dualsense, mine.clone());
    c.arrive(
        arrival(1, ControllerType::Dualsense, "aa"),
        Some(Box::new(canned)),
        None,
    )?;
    c.snapshot(&state(&[(0, 1, 0), (1, 1, 0)]))?;
    let rumble = Feedback::Rumble {
        strong: 1,
        weak: 0,
        duration_ms: 500,
    };
    let all = vec![
        rumble.clone(),
        Feedback::AdaptiveTriggers {
            left: vec![1; 11],
            right: vec![],
        },
        Feedback::Light { rgb: [1, 2, 3] },
        Feedback::PlayerLeds { mask: 1 },
    ];
    *game.lock().unwrap() = all.clone();
    *mine.lock().unwrap() = all.clone();
    let t0 = Instant::now();
    let slot = |c: &mut Controllers, ms, n| -> Result<Vec<Feedback>> {
        let out = c.poll_tagged_feedback(t0 + Duration::from_millis(ms))?;
        Ok(out
            .into_iter()
            .filter(|(s, _, _)| *s == n)
            .map(|(_, _, f)| f)
            .collect())
    };
    let first = c.poll_tagged_feedback(t0)?;
    let of = |n| -> Vec<Feedback> {
        first
            .iter()
            .filter(|(s, _, _)| *s == n)
            .map(|(_, _, f)| f.clone())
            .collect()
    };
    assert_eq!(of(0), std::slice::from_ref(&rumble));
    assert_eq!(of(1), all);
    // Renewals too: lights and triggers never reach a client that sent no arrival.
    assert_eq!(slot(&mut c, 100, 0)?, []);
    Ok(())
}

/// Astro Bot on hardware: the DualSense playing raw in slot 0 is unplugged and an Xbox pad
/// is plugged in alone. The client seats it in slot 0; the game, asking for DualSense pads,
/// keeps the relay's device, now fed from the Xbox pad's snapshots.
#[tokio::test]
async fn another_controller_takes_over_an_absent_raw_slot_on_the_typed_lane() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec!["dualsense".into()], factory(&log));
    c.haptics = Some(Arc::default());
    let light = Feedback::Light { rgb: [1, 2, 3] };
    let idle = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let relay = TypedRelay {
        product: 0x0ce6,
        log: log.clone(),
        outputs: Arc::default(),
        remembered: vec![report(&light)],
        idle: idle.clone(),
    };
    c.arrive(
        arrival(0, ControllerType::Dualsense, "dd"),
        None,
        Some(Box::new(relay)),
    )?;
    let mut xbox = arrival(0, ControllerType::Xbox, "bb");
    xbox.generation = 2;
    assert_eq!(c.needs(&xbox).unwrap_err().to_string(), "slot in use");
    // No raw input any more: the DualSense is gone and its slot is free.
    idle.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(c.needs(&xbox)?, None);
    let pending = c.plan("s", vec![xbox])?;
    assert!(!pending.has_raw());
    assert!(
        pending
            .wanted
            .iter()
            .all(|(_, kind, relay)| kind.is_none() && !relay)
    );
    assert_eq!(
        c.seat("s", pending.build().await)?,
        [(0, EmulatorKind::Dualsense)]
    );
    assert!(
        !events(&log)
            .iter()
            .any(|e| e.contains("make") || e.contains("drop"))
    );
    // No raw slot: the raw feedback stream closes and haptics become rumble.
    assert_eq!(c.raw_identity(), None);
    assert!(c.haptics().is_some());
    c.snapshot(&state(&[(0, 2, 1)]))?; // cross
    assert_eq!(events(&log).last().unwrap(), "raw:typed:40");
    let frame = MediaFrame {
        kind: MediaKind::HidInput,
        epoch: 7,
        frame_id: 0,
        pts_ns: None,
        payload: vec![],
    };
    c.native_input(&frame, 7, None)?;
    assert!(!events(&log).contains(&"raw:frame".into()));
    let feedback = c.poll_tagged_feedback(Instant::now())?;
    assert!(feedback.contains(&(0, 2, light)));
    assert!(
        feedback
            .iter()
            .all(|(slot, generation, f)| (*slot, *generation) == (0, 2)
                && !matches!(f, Feedback::RawHid { .. }))
    );
    // The DualSense comes back on the cable; slot 0 is taken, so it is relayed in slot 1.
    let raw = raw_arrival(1, "dd");
    let pending = c.plan("s", vec![raw.clone()])?;
    assert!(pending.has_raw() && pending.wanted[0].2, "a new relay");
    let second = TypedRelay {
        product: 0x0ce6,
        log: log.clone(),
        outputs: Arc::default(),
        remembered: vec![],
        idle: Arc::default(),
    };
    c.arrive(raw, None, Some(Box::new(second)))?;
    assert_eq!(c.raw_identity(), Some("dd".repeat(32)));
    c.native_input(&frame, 7, None)?;
    assert!(events(&log).contains(&"raw:frame".into()));
    assert_eq!(
        c.emulators(),
        [(0, EmulatorKind::Dualsense), (1, EmulatorKind::Dualsense)]
    );
    Ok(())
}

/// The plan gives an Xbox pad its own kind: the absent relay is replaced, as for any slot.
#[test]
fn a_non_dualsense_kind_replaces_an_absent_raw_slot() -> Result<()> {
    for plan in [vec![], vec!["generic".to_string()]] {
        let log = Log::default();
        let mut c = Controllers::new("s", plan, factory(&log));
        let relay = TypedRelay {
            product: 0x0ce6,
            log: log.clone(),
            outputs: Arc::default(),
            remembered: vec![],
            idle: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        };
        c.arrive(
            arrival(0, ControllerType::Dualsense, "dd"),
            None,
            Some(Box::new(relay)),
        )?;
        let mut xbox = arrival(0, ControllerType::Xbox, "bb");
        xbox.generation = 2;
        let kind = join(&mut c, &log, 10, xbox)?;
        assert_ne!(kind, EmulatorKind::Dualsense);
        assert!(events(&log).contains(&"raw:drop".into()));
        assert_eq!(c.raw_identity(), None);
        assert_eq!(c.emulators(), [(0, kind)]);
    }
    Ok(())
}

#[test]
fn edge_uses_the_departed_raw_dualsense_relay_until_it_returns() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    let relay = TypedRelay {
        product: 0x0ce6,
        log: log.clone(),
        outputs: Arc::default(),
        remembered: vec![],
        idle: Arc::new(std::sync::atomic::AtomicBool::new(true)),
    };
    c.arrive(
        arrival(0, ControllerType::Dualsense, "dd"),
        None,
        Some(Box::new(relay)),
    )?;
    c.depart(&Holder::Screen, 0, 1)?;

    let mut edge = arrival(0, ControllerType::DualsenseEdge, "ee");
    edge.generation = 2;
    assert_eq!(c.needs(&edge)?, None);
    assert_eq!(c.arrive(edge, None, None)?, EmulatorKind::Dualsense);
    c.snapshot(&state(&[(0, 2, 1)]))?;
    assert_eq!(events(&log).last().unwrap(), "raw:typed:40");
    c.depart(&Holder::Screen, 0, 2)?;

    let mut back = raw_arrival(0, "dd");
    back.generation = 3;
    assert_eq!(c.needs(&back)?, None);
    c.arrive(back, None, None)?;
    assert!(c.raw_identity().is_some());
    assert!(!events(&log).contains(&"raw:drop".into()));
    Ok(())
}

/// The Xbox pad took the DualSense's relay in slot 0 and then left. The DualSense, back on
/// the cable, is seated in slot 0 and gets the relay that was built for it: no unplug.
#[tokio::test]
async fn the_original_dualsense_gets_its_relay_back_after_another_controller_left() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec!["dualsense".into()], factory(&log));
    c.haptics = Some(Arc::default());
    let relay = TypedRelay {
        product: 0x0ce6,
        log: log.clone(),
        outputs: Arc::default(),
        remembered: vec![],
        idle: Arc::new(std::sync::atomic::AtomicBool::new(true)),
    };
    c.arrive(
        arrival(0, ControllerType::Dualsense, "dd"),
        None,
        Some(Box::new(relay)),
    )?;
    let mut xbox = arrival(0, ControllerType::Xbox, "bb");
    xbox.generation = 2;
    assert_eq!(c.needs(&xbox)?, None);
    c.arrive(xbox, None, None)?;
    c.snapshot(&state(&[(0, 2, 1)]))?;
    c.snapshot(&InputState::default())?; // the Xbox pad left
    // Another raw controller keeps the seat's device too: no relay of its own is built.
    let stranger = c.plan("s", vec![raw_arrival(0, "ee")])?;
    assert!(!stranger.wanted[0].2);
    let mut back = raw_arrival(0, "dd");
    back.generation = 3;
    assert_eq!(c.needs(&back)?, None);
    let pending = c.plan("s", vec![back])?;
    assert!(
        pending.has_raw(),
        "the feedback stream is opened off the lock"
    );
    assert!(
        pending
            .wanted
            .iter()
            .all(|(_, kind, relay)| kind.is_none() && !relay)
    );
    assert_eq!(
        c.seat("s", pending.build().await)?,
        [(0, EmulatorKind::Dualsense)]
    );
    assert_eq!(c.raw_identity(), Some("dd".repeat(32)));
    assert!(c.haptics().is_none());
    let frame = MediaFrame {
        kind: MediaKind::HidInput,
        epoch: 7,
        frame_id: 0,
        pts_ns: None,
        payload: vec![],
    };
    c.native_input(&frame, 7, None)?;
    assert!(events(&log).contains(&"raw:frame".into()));
    let feedback = c.poll_tagged_feedback(Instant::now())?;
    assert!(
        feedback
            .iter()
            .any(|(slot, generation, f)| (*slot, *generation) == (0, 3)
                && matches!(f, Feedback::RawHid { .. }))
    );
    assert!(
        !events(&log)
            .iter()
            .any(|e| e.contains("make") || e.contains("drop"))
    );
    Ok(())
}

/// `input.max_controllers` at 16: sixteen screen controllers play, the seventeenth is
/// refused, and reserved seats cover all sixteen.
#[test]
fn sixteen_controllers_play_when_the_session_allows_them() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    c.set_max_controllers(16);
    for slot in 0..16u8 {
        join(
            &mut c,
            &log,
            10 + usize::from(slot),
            arrival(slot, ControllerType::Xbox, &format!("{slot:02x}")),
        )?;
    }
    assert_eq!(c.seats_of(&Holder::Screen).len(), 16);
    let late = arrival(0, ControllerType::Xbox, "ff");
    assert_eq!(
        c.needs(&late).unwrap_err().to_string(),
        crate::controller_seats::FULL
    );

    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    c.set_max_controllers(16);
    c.reserve_seats()?;
    let made = events(&log).iter().filter(|e| e.contains(":make:")).count();
    assert_eq!(made, 16, "{:?}", events(&log));
    Ok(())
}

/// A game that numbers only the pads present at its start (`reserve_seats`): every seat has
/// its device before the game starts, and a later arrival of any kind, even one offering
/// the raw lane, plays on that device instead of adding one the game would see arrive.
#[tokio::test]
async fn reserved_seats_take_late_controllers_without_new_devices() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    join(&mut c, &log, 100, arrival(0, ControllerType::Xbox, "aa"))?;
    c.reserve_seats()?;
    let made = |log: &Log| events(log).iter().filter(|e| e.contains(":make:")).count();
    assert_eq!(
        made(&log),
        3,
        "seats 2 to 4 made at launch: {:?}",
        events(&log)
    );
    assert!(c.reserved());

    let holder = Holder::Attached {
        device: "denlaptop".into(),
        epoch: 1,
    };
    let mut late = arrival(0, ControllerType::Dualsense, "bb");
    late.raw = Some(myinput::virtual_dualsense::synthetic_offer(
        "cd".repeat(32),
        [2, 0, 0, 0, 0, 2],
    ));
    let (pending, refused) = c.plan_for(&holder, "s", vec![late], Some(0));
    assert!(refused.is_empty());
    assert!(
        pending
            .wanted
            .iter()
            .all(|(arrival, kind, relay)| kind.is_none() && !relay && arrival.raw.is_none()),
        "reuses a reserved device, typed"
    );
    // Player 2, as the reserved Xbox emulator the game numbered at start.
    assert_eq!(
        c.seat("s", pending.build().await)?,
        [(0, EmulatorKind::Xbox)]
    );
    assert_eq!(c.seats.find(&holder, 0), Some(1));
    assert_eq!(made(&log), 3, "no device made after launch");
    Ok(())
}

#[path = "runtime_kept_tests.rs"]
mod kept;

#[test]
fn a_forced_virtual_pad_replaces_the_automatic_choice() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    c.set_virtual_pad(Some(EmulatorKind::Xbox));
    assert_eq!(
        join(
            &mut c,
            &log,
            10,
            arrival(0, ControllerType::Dualsense, "aa")
        )?,
        EmulatorKind::Xbox
    );
    c.set_virtual_pad(None);
    assert_eq!(
        join(
            &mut c,
            &log,
            11,
            arrival(1, ControllerType::Dualsense, "bb")
        )?,
        EmulatorKind::Dualsense
    );
    Ok(())
}

#[test]
fn automatic_follows_the_games_list_after_its_own_type() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    c.set_supported(vec![EmulatorKind::Xbox360, EmulatorKind::Xbox]);
    // A DualSense is not on the list: the list's first, and no raw lane.
    assert!(c.raw_refused(&dualsense_offer()));
    assert_eq!(
        join(
            &mut c,
            &log,
            10,
            arrival(0, ControllerType::Dualsense, "aa")
        )?,
        EmulatorKind::Xbox360
    );
    // An Xbox pad is on it: the kind held.
    assert_eq!(
        join(&mut c, &log, 11, arrival(1, ControllerType::Xbox, "bb"))?,
        EmulatorKind::Xbox
    );
    // The game's own type still wins.
    c.set_virtual_pad(Some(EmulatorKind::Dualsense));
    assert_eq!(
        join(&mut c, &log, 12, arrival(2, ControllerType::Xbox, "cc"))?,
        EmulatorKind::Dualsense
    );
    Ok(())
}

#[test]
fn pad_uses_report_input_and_game_feedback() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    join(&mut c, &log, 10, arrival(0, ControllerType::Xbox, "aa"))?;
    c.snapshot(&state(&[(0, 1, 1)]))?;
    let _ = c.poll_tagged_feedback(Instant::now())?;
    let uses = c.pad_uses(false);
    assert_eq!(uses.len(), 1);
    assert!(uses[0].active && uses[0].fed_back, "{uses:?}");
    assert_eq!(
        (uses[0].kind, uses[0].device.clone()),
        (EmulatorKind::Xbox, None)
    );
    // Rest, and feedback is reported once.
    c.snapshot(&state(&[(0, 1, 0)]))?;
    let uses = c.pad_uses(true);
    assert!(!uses[0].active && !uses[0].fed_back, "{uses:?}");
    Ok(())
}

#[test]
fn substitutions_follow_the_pad_and_the_setting() -> Result<()> {
    const SELECT_L1: u32 = 1 << 6 | 1 << 4;
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    // An Xbox pad has no touchpad: Select+L1 clicks it, before the profile.
    join(&mut c, &log, 10, arrival(0, ControllerType::Xbox, "aa"))?;
    c.snapshot(&state(&[(0, 1, SELECT_L1)]))?;
    assert_eq!(events(&log).last().unwrap(), "10:buttons:8192");
    // Off keeps today's buttons for a pad that arrives after.
    c.set_substitutions(false);
    join(&mut c, &log, 11, arrival(1, ControllerType::Xbox, "bb"))?;
    c.snapshot(&state(&[(1, 1, SELECT_L1)]))?;
    assert_eq!(events(&log).last().unwrap(), "11:buttons:80");
    Ok(())
}

fn dualsense_offer() -> myinput::DualSenseHidOffer {
    myinput::virtual_dualsense::synthetic_offer("ab".repeat(32), [1; 6])
}

/// A DualShock 4 relay: the typed relay with the DualShock 4's identity.
struct Ds4Relay(TypedRelay);
impl Relay for Ds4Relay {
    fn capabilities(&self, controller_audio: bool) -> ControllerCapabilities {
        self.0.capabilities(controller_audio)
    }
    fn input(&mut self, frame: &MediaFrame, epoch: u64) -> Result<Instant> {
        self.0.input(frame, epoch)
    }
    fn release(&mut self) -> Result<()> {
        self.0.release()
    }
    fn new_attachment(&mut self) -> Result<()> {
        self.0.new_attachment()
    }
    fn poll_feedback(&mut self, now: Instant) -> Result<Vec<Feedback>> {
        self.0.poll_feedback(now)
    }
    fn send_input(&mut self, report: &[u8]) -> Result<()> {
        self.0.send_input(report)
    }
    fn outputs(&mut self) -> Result<Vec<Vec<u8>>> {
        self.0.outputs()
    }
    fn remembered(&self) -> Vec<Vec<u8>> {
        self.0.remembered()
    }
    fn idle(&self) -> bool {
        self.0.idle()
    }
    fn identity(&self) -> (u16, u16) {
        myinput::virtual_dualshock4::DUALSHOCK4_ID
    }
}

/// A DualShock 4 whose raw return failed plays typed on its own relay, and takes it raw
/// again later: the game never sees it unplugged.
#[test]
fn a_dualshock4_falling_back_to_typed_keeps_its_relay() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], factory(&log));
    let ds4 = |log: &Log| {
        Box::new(Ds4Relay(TypedRelay {
            product: 0x09cc,
            log: log.clone(),
            outputs: Arc::default(),
            remembered: vec![],
            idle: Arc::default(),
        }))
    };
    let raw = arrival(0, ControllerType::Dualshock4, "d4");
    assert_eq!(
        c.arrive(raw.clone(), None, Some(ds4(&log)))?,
        EmulatorKind::Dualshock4
    );
    let mut typed = raw.clone();
    typed.generation = 2;
    assert_eq!(c.needs(&typed)?, None, "no emulator is built");
    assert_eq!(c.arrive(typed, None, None)?, EmulatorKind::Dualshock4);
    c.snapshot(&state(&[(0, 2, 1)]))?;
    assert!(events(&log).last().unwrap().starts_with("raw:typed"));
    assert!(c.raw_identity().is_none());
    let mut back = raw;
    back.generation = 3;
    let spare = Log::default();
    assert_eq!(
        c.arrive(back, None, Some(ds4(&spare)))?,
        EmulatorKind::Dualshock4
    );
    assert!(c.raw_identity().is_some());
    assert!(
        !events(&log).contains(&"raw:drop".into()),
        "the first relay stays"
    );
    Ok(())
}

#[tokio::test]
async fn controller_layouts_live_update_every_typed_seat_and_merge_desktop_holds() -> Result<()> {
    use myinput::mapping::{Action, Activator, Binding, Source};
    let log = Log::default();
    let mut c = Controllers::new("session", vec![], factory(&log));
    join(&mut c, &log, 10, arrival(0, ControllerType::Xbox, "aa"))?;
    let holder = Holder::Attached {
        device: "peer".into(),
        epoch: 7,
    };
    let (pending, refused) = c.plan_for(
        &holder,
        "session",
        vec![arrival(6, ControllerType::SwitchPro, "bb")],
        None,
    );
    assert!(refused.is_empty());
    c.seat("session", pending.build().await)?;
    let input = state(&[(0, 1, 3)]);
    let joined = state(&[(6, 1, 3)]);
    c.snapshot(&input)?;
    c.pads(&holder, &joined.controllers, None)?;
    let layout = |code, bit| {
        let mut p = Profile {
            remap: [(1, bit)].into(),
            ..Default::default()
        };
        p.layout.base.bindings.push(Binding {
            source: Source::Button { bit: 0 },
            activator: Activator::Press,
            action: Action::Key { code },
        });
        p
    };
    let now = Instant::now();
    let active = |code| {
        serde_json::from_value(serde_json::json!({
            "xbox": layout(code, 2),
            "default": layout(30, 3),
        }))
        .unwrap()
    };
    c.set_layouts(active(30), now)?;
    assert_eq!(
        &events(&log)[events(&log).len() - 2..],
        ["10:buttons:4", "1:buttons:8"]
    );
    assert_eq!(c.layout_desktop(&InputState::default()).keyboard_keys, [30]);

    c.release_screen()?;
    assert_eq!(c.layout_desktop(&InputState::default()).keyboard_keys, [30]);
    c.set_layouts(Default::default(), now)?;
    assert_eq!(events(&log).last().unwrap(), "1:buttons:3");
    let physical = InputState {
        keyboard_keys: vec![30, 31],
        ..Default::default()
    };
    assert_eq!(c.layout_desktop(&physical).keyboard_keys, [30, 31]);

    // An explicit identity in the extension's launch plan wins over game layouts.
    c.set_profile(Profile::default())?;
    c.set_layouts(active(31), now)?;
    c.snapshot(&input)?;
    assert!(
        c.layout_desktop(&InputState::default())
            .keyboard_keys
            .is_empty()
    );
    Ok(())
}

#[test]
fn controller_layouts_renew_motion_only_for_the_active_gyro_profile() -> Result<()> {
    use myinput::mapping::GyroMode;

    let log = Log::default();
    let mut c = Controllers::new("session", vec![], factory(&log));
    let mut sony = arrival(0, ControllerType::Dualshock4, "aa");
    sony.capabilities.motion = true;
    join(&mut c, &log, 10, sony)?;
    join(&mut c, &log, 11, arrival(1, ControllerType::Xbox, "bb"))?;
    let now = Instant::now();
    let leases = |c: &mut Controllers, ms| {
        c.poll_routed(now + Duration::from_millis(ms))
            .0
            .into_iter()
            .filter_map(|(holder, slot, generation, effect)| {
                matches!(effect, Feedback::LayoutMotion).then_some((holder, slot, generation))
            })
            .collect::<Vec<_>>()
    };
    assert!(leases(&mut c, 0).is_empty());
    let profile = Profile {
        gyro: GyroMode::Mouse { gain: 1. },
        ..Profile::default()
    };
    c.set_layouts(
        serde_json::from_value(serde_json::json!({ "default": profile }))?,
        now,
    )?;
    assert_eq!(leases(&mut c, 1), [(Holder::Screen, 0, 1)]);
    assert!(leases(&mut c, 2).is_empty());
    assert_eq!(leases(&mut c, 251), [(Holder::Screen, 0, 1)]);
    c.set_layouts(Default::default(), now + Duration::from_millis(252))?;
    assert!(leases(&mut c, 1000).is_empty());
    Ok(())
}

#[test]
fn controller_layouts_steam_trackpad_moves_once_and_releases_on_seat_loss() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("session", vec![], factory(&log));
    join(&mut c, &log, 10, arrival(0, ControllerType::Steam, "aa"))?;
    let touch = |x| InputState {
        controllers: vec![ControllerSnapshot {
            slot: 0,
            generation: 1,
            state: ControllerState {
                trackpads: vec![myinput::TouchContact {
                    id: 1,
                    x,
                    y: 0.5,
                    pressure: 1.,
                }],
                ..Default::default()
            },
        }],
        ..Default::default()
    };
    c.snapshot(&touch(0.25))?;
    assert_eq!(c.layout_desktop(&InputState::default()).mouse_delta, [0; 2]);
    c.snapshot(&touch(0.5))?;
    assert_eq!(
        c.layout_desktop(&InputState::default()).mouse_delta,
        [300, 0]
    );
    assert_eq!(c.layout_desktop(&InputState::default()).mouse_delta, [0; 2]);
    c.release_screen()?;
    c.snapshot(&touch(0.75))?;
    assert_eq!(c.layout_desktop(&InputState::default()).mouse_delta, [0; 2]);
    Ok(())
}

#[test]
fn controller_layouts_live_update_an_existing_raw_relay() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("session", vec![], factory(&log));
    let a = raw_arrival(0, "ab");
    let raw = TypedRelay {
        product: 0x0ce6,
        log: log.clone(),
        outputs: Arc::default(),
        remembered: vec![],
        idle: Arc::default(),
    };
    c.arrive(a, None, Some(Box::new(raw)))?;
    let state = ControllerState {
        buttons: 1,
        ..Default::default()
    };
    let payload = myinput::virtual_dualsense::encode_input(&state, 1, 123).to_vec();
    let frame = MediaFrame {
        kind: MediaKind::HidInput,
        epoch: 2,
        pts_ns: None,
        frame_id: 1,
        payload,
    };
    c.native_input(&frame, 2, None)?;
    let mut p = Profile::keyboard_and_mouse();
    c.set_layouts(
        serde_json::from_value(serde_json::json!({"playstation": p}))?,
        Instant::now(),
    )?;
    assert_eq!(c.layout_desktop(&InputState::default()).keyboard_keys, [57]);
    assert_eq!(events(&log).last().unwrap(), "raw:typed:8");
    assert!(c.pad_uses(false).is_empty());

    // Unbound and unmuted, the pad's own Cross reaches the game swapped.
    p.layout.mute_controller = false;
    p.layout.base.bindings.clear();
    p.swap_face_buttons = true;
    c.set_layouts(
        serde_json::from_value(serde_json::json!({"playstation": p}))?,
        Instant::now(),
    )?;
    assert_eq!(events(&log).last().unwrap(), "raw:typed:72");
    c.set_layouts(Default::default(), Instant::now())?;
    assert_eq!(events(&log).last().unwrap(), "raw:typed:40");
    assert!(
        c.layout_desktop(&InputState::default())
            .keyboard_keys
            .is_empty()
    );
    assert!(c.raw_identity().is_some());
    Ok(())
}

#[tokio::test]
async fn the_seat_file_follows_the_seated_devices() -> Result<()> {
    struct Named(EmulatorKind, String);
    impl Emulator for Named {
        fn kind(&self) -> EmulatorKind {
            self.0
        }
        fn apply(&mut self, _: &ControllerState) -> Result<()> {
            Ok(())
        }
        fn release(&mut self) -> Result<()> {
            Ok(())
        }
        fn feedback(&mut self) -> Result<Vec<Feedback>> {
            Ok(vec![])
        }
        fn phys(&self) -> Option<&str> {
            Some(&self.1)
        }
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let make: MakeEmulator = Arc::new(move |kind, _| {
        let n = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        Ok(Box::new(Named(kind, format!("mygs-test-{n}"))))
    });
    let root = tempfile::tempdir()?;
    let path = root.path().join("steam-input/s.json");
    let read = || std::fs::read_to_string(&path).unwrap();
    let mut c = Controllers::new("s", vec![], make);
    c.set_seat_file(path.clone());
    c.sync_seat_file(0, Instant::now());
    assert_eq!(read(), r#"{"version":1,"seats":[]}"#);
    let arrivals = vec![
        arrival(0, ControllerType::Xbox, "aa"),
        arrival(1, ControllerType::Dualsense, "bb"),
    ];
    let pending = c.plan("s", arrivals)?;
    let seated = c.seat("s", pending.build().await)?;
    let family = |kind: EmulatorKind| serde_json::to_string(&kind).unwrap();
    // Local play: the host's own two pads come first.
    c.sync_seat_file(2, Instant::now());
    assert_eq!(
        read(),
        format!(
            r#"{{"version":1,"seats":[{{"slot":2,"phys":"mygs-test-1","family":{}}},{{"slot":3,"phys":"mygs-test-2","family":{}}}]}}"#,
            family(seated[0].1),
            family(seated[1].1)
        )
    );
    c.fault(0);
    c.sync_seat_file(2, Instant::now());
    assert_eq!(
        read(),
        format!(
            r#"{{"version":1,"seats":[{{"slot":3,"phys":"mygs-test-2","family":{}}}]}}"#,
            family(seated[1].1)
        )
    );
    // A device's take-over of a taken-over local game: the host's own seats lead.
    let host = [(0, "mygs-host-1".to_owned(), EmulatorKind::Xbox)];
    c.sync_seat_file_after(&host, Instant::now());
    assert_eq!(
        read(),
        format!(
            r#"{{"version":1,"seats":[{{"slot":0,"phys":"mygs-host-1","family":{}}},{{"slot":2,"phys":"mygs-test-2","family":{}}}]}}"#,
            family(EmulatorKind::Xbox),
            family(seated[1].1)
        )
    );
    c.sync_seat_file(2, Instant::now());
    // Handed to a take-over's session: no writes, and its drop leaves the file.
    c.own_seat_file(false);
    c.fault(1);
    c.sync_seat_file(2, Instant::now());
    assert!(read().contains(r#""slot":3"#));
    c.own_seat_file(true);
    c.sync_seat_file(2, Instant::now());
    assert_eq!(read(), r#"{"version":1,"seats":[]}"#);
    c.own_seat_file(false);
    drop(c);
    assert!(path.exists());
    Ok(())
}
