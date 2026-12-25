//! A seat's virtual DualSense is kept for the whole game: arrivals and lane changes feed
//! the device the game already has, typed or raw, and never build another.
use super::*;

/// A session DualSense as the real factory makes it: an emulator that hands its relay over.
struct Kept(Option<TypedRelay>);
impl Emulator for Kept {
    fn kind(&self) -> EmulatorKind {
        EmulatorKind::Dualsense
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
    fn relay(&mut self) -> Option<Box<dyn Relay>> {
        Some(Box::new(self.0.take()?))
    }
}
/// Logs `make` for every device; a relay logs `raw:typed:<buttons byte>`, `raw:frame`,
/// `raw:release` and `raw:drop`.
fn kept_factory(log: &Log) -> MakeEmulator {
    let log = log.clone();
    Arc::new(move |kind, slot| {
        assert_eq!(kind, EmulatorKind::Dualsense);
        log.lock().unwrap().push(format!("make:{slot}"));
        Ok(Box::new(Kept(Some(TypedRelay {
            product: 0x0ce6,
            log: log.clone(),
            outputs: Arc::default(),
            remembered: vec![],
            idle: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        }))))
    })
}
fn session(log: &Log) -> Result<Controllers> {
    let mut c = Controllers::new("s", vec!["dualsense".into()], kept_factory(log));
    c.placeholder()?;
    Ok(c)
}
fn frame(frame_id: u64) -> MediaFrame {
    MediaFrame {
        kind: MediaKind::HidInput,
        epoch: 1,
        frame_id,
        pts_ns: None,
        payload: vec![],
    }
}
fn count(log: &Log, what: &str) -> usize {
    events(log).iter().filter(|e| e.starts_with(what)).count()
}
/// Plans, builds (with the real `build`: a wanted relay would need UHID and fail) and seats.
async fn raw_join(c: &mut Controllers, holder: &Holder, who: &str) -> Result<()> {
    let (pending, refused) = c.plan_for(holder, "s", vec![raw_arrival(0, who)], Some(0));
    assert!(refused.is_empty(), "{refused:?}");
    assert!(
        pending
            .wanted
            .iter()
            .all(|(_, kind, relay)| kind.is_none() && !relay),
        "nothing is built for a seat that has its DualSense"
    );
    assert_eq!(
        c.seat("s", pending.build().await)?,
        [(0, EmulatorKind::Dualsense)]
    );
    Ok(())
}
fn attached() -> Holder {
    Holder::Attached {
        device: "denlaptop".into(),
        epoch: 1,
    }
}

#[tokio::test]
async fn a_raw_arrival_plays_on_the_placeholder_the_game_started_with() -> Result<()> {
    for holder in [Holder::Host, attached()] {
        let log = Log::default();
        let mut c = session(&log)?;
        assert!(c.players().is_empty());
        raw_join(&mut c, &holder, "dd").await?;
        assert_eq!(c.raw_holder(), Some(holder.clone()));
        c.native_input_for(&holder, &frame(1), 1, None)?;
        assert_eq!(count(&log, "raw:frame"), 1, "{:?}", events(&log));
        // Typed state for the raw seat is not applied over its raw input.
        c.pads(&holder, &[], None)?;
        assert_eq!(count(&log, "raw:typed"), 0);

        // It leaves; the device stays, neutral, and the next controller plays on it typed.
        c.leave(&holder)?;
        assert!(c.native_input_for(&holder, &frame(2), 1, None).is_err());
        let xbox = arrival(0, ControllerType::Xbox, "bb");
        assert_eq!(c.needs(&xbox)?, None);
        c.arrive(xbox, None, None)?;
        assert_eq!(c.raw_holder(), None);
        c.snapshot(&state(&[(0, 1, 1)]))?;
        assert_eq!(events(&log).last().unwrap(), "raw:typed:40"); // cross, hat centred

        // And raw again, on the same device.
        c.snapshot(&state(&[]))?;
        raw_join(&mut c, &holder, "dd").await?;
        c.native_input_for(&holder, &frame(3), 1, None)?;
        assert_eq!(count(&log, "raw:frame"), 2);
        assert_eq!(count(&log, "make"), 1, "{:?}", events(&log));
        assert_eq!(count(&log, "raw:drop"), 0, "{:?}", events(&log));
    }
    Ok(())
}

#[tokio::test]
async fn the_screens_own_input_feeds_the_placeholder_typed() -> Result<()> {
    let log = Log::default();
    let mut c = session(&log)?;
    let mut pressed = InputState::default();
    pressed.controller.buttons = 1;
    c.screen_input(&pressed, None)?;
    assert_eq!(events(&log).last().unwrap(), "raw:typed:40");
    assert_eq!(count(&log, "make"), 1);
    Ok(())
}

#[tokio::test]
async fn a_second_raw_controller_is_refused_the_lane_and_plays_typed() -> Result<()> {
    let log = Log::default();
    let mut c = session(&log)?;
    raw_join(&mut c, &Holder::Host, "dd").await?;
    let other = attached();
    let (pending, refused) = c.plan_for(&other, "s", vec![raw_arrival(0, "ee")], Some(0));
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].1.to_string(), "one raw controller per session");
    c.abandon(pending);
    // Typed, it takes the next seat; that seat's DualSense is new to the game and kept too.
    let (pending, refused) = c.plan_for(&other, "s", vec![raw_arrival(0, "ee")], None);
    assert!(refused.is_empty());
    assert_eq!(
        c.seat("s", pending.build().await)?,
        [(0, EmulatorKind::Dualsense)]
    );
    assert_eq!(c.raw_holder(), Some(Holder::Host));
    c.pads(
        &other,
        &[ControllerSnapshot {
            slot: 0,
            generation: 1,
            state: ControllerState {
                buttons: 1,
                ..Default::default()
            },
        }],
        None,
    )?;
    assert_eq!(events(&log).last().unwrap(), "raw:typed:40");
    assert_eq!(count(&log, "make"), 2, "one device per seat");
    assert_eq!(count(&log, "raw:drop"), 0);
    Ok(())
}

/// Two session DualSenses fed typed swap like any two emulators of one kind; the raw player
/// still cannot be swapped.
#[tokio::test]
async fn typed_session_dualsenses_swap_in_place() -> Result<()> {
    let log = Log::default();
    let mut c = session(&log)?;
    for (slot, who) in [(0, "aa"), (1, "bb")] {
        let a = arrival(slot, ControllerType::Xbox, who);
        let made = match c.needs(&a)? {
            Some(kind) => Some((c.make)(kind, slot)?),
            None => None,
        };
        c.arrive(a, made, None)?;
    }
    assert!(c.swap(0, 1, c.roster())?.is_none());
    assert_eq!(count(&log, "make"), 2);
    assert_eq!(count(&log, "raw:drop"), 0);
    Ok(())
}

/// The game read the kept device's calibration when it appeared: a raw pad taking the
/// device names its own, so its motion is converted (`NativeController::raw_source`).
#[tokio::test]
async fn a_raw_pad_taking_a_kept_device_names_its_own_calibration() -> Result<()> {
    let log = Log::default();
    let mut c = session(&log)?;
    let mut pad = raw_arrival(0, "dd");
    let calibration = pad.raw.as_mut().unwrap().features.get_mut(&5).unwrap();
    calibration[19..21].copy_from_slice(&540i16.to_le_bytes());
    let (pending, refused) = c.plan_for(&Holder::Host, "s", vec![pad], Some(0));
    assert!(refused.is_empty(), "{refused:?}");
    c.seat("s", pending.build().await)?;
    assert_eq!(count(&log, "raw:source:540"), 1, "{:?}", events(&log));
    Ok(())
}

/// The raw player leaves (Leave, unplug or its holder gone): its device is fed typed again
/// and the game's one raw lane is free for a DualSense on any seat.
#[tokio::test]
async fn the_raw_lane_is_free_for_another_seat_once_its_player_left() -> Result<()> {
    for leave in [0, 1] {
        let log = Log::default();
        let mut c = session(&log)?;
        raw_join(&mut c, &Holder::Host, "dd").await?;
        // Another device's DualSense plays typed on seat 1 meanwhile.
        let other = attached();
        let (pending, _) = c.plan_for(&other, "s", vec![raw_arrival(0, "ee")], None);
        c.seat("s", pending.build().await)?;
        assert_eq!(c.seats_of(&other), [1]);
        match leave {
            0 => c.depart(&Holder::Host, 0, 1)?,
            _ => c.leave(&Holder::Host)?,
        }
        assert_eq!(c.raw_holder(), None);
        // Its client offers the raw lane again (a new generation of the same controller).
        let mut again = raw_arrival(0, "ee");
        again.generation = 2;
        let (pending, refused) = c.plan_for(&other, "s", vec![again], Some(0));
        assert!(refused.is_empty(), "{refused:?}");
        assert_eq!(
            c.seat("s", pending.build().await)?,
            [(0, EmulatorKind::Dualsense)]
        );
        assert_eq!(c.seats_of(&other), [1]);
        assert_eq!(c.raw_holder(), Some(other.clone()));
        c.native_input_for(&other, &frame(1), 1, None)?;
        assert_eq!(count(&log, "raw:frame"), 1);
        // Seat 0's device plays typed for whoever comes next.
        let (pending, refused) = c.plan_for(&Holder::Host, "s", vec![raw_arrival(0, "dd")], None);
        assert!(refused.is_empty(), "{refused:?}");
        c.seat("s", pending.build().await)?;
        c.pads(&Holder::Host, &pads_of(1), None)?;
        assert_eq!(events(&log).last().unwrap(), "raw:typed:40");
        assert_eq!(count(&log, "make"), 2, "{:?}", events(&log));
        assert_eq!(count(&log, "raw:drop"), 0);
    }
    Ok(())
}
fn pads_of(buttons: u32) -> Vec<ControllerSnapshot> {
    vec![ControllerSnapshot {
        slot: 0,
        generation: 1,
        state: ControllerState {
            buttons,
            ..Default::default()
        },
    }]
}

/// A screen without arrivals plays on a seat again after the controller that joined it
/// left; untouched, it still takes none.
#[tokio::test]
async fn the_screens_own_controller_takes_a_seat_its_joined_controller_left() -> Result<()> {
    let log = Log::default();
    let mut c = session(&log)?;
    let joined = arrival(0, ControllerType::Xbox, "bb");
    let (pending, refused) = c.plan_for(&Holder::Host, "s", vec![joined], None);
    assert!(refused.is_empty(), "{refused:?}");
    c.seat("s", pending.build().await)?;
    let mut pressed = InputState::default();
    pressed.controller.buttons = 1;
    c.depart(&Holder::Host, 0, 1)?;
    c.screen_input(&InputState::default(), None)?;
    assert!(c.players().is_empty(), "{:?}", c.players());
    c.screen_input(&pressed, None)?;
    assert_eq!(c.players(), [(0, Holder::Screen, EmulatorKind::Dualsense)]);
    assert_eq!(events(&log).last().unwrap(), "raw:typed:40");
    assert_eq!(count(&log, "make"), 1);
    c.screen_input(&InputState::default(), None)?;
    assert_eq!(c.players().len(), 1, "it keeps the seat once it played");
    Ok(())
}

/// A raw DualShock 4 (input stage 2b), offered as its client offers it.
fn dualshock4_arrival(slot: u8, who: &str) -> ControllerArrival {
    use myinput::raw_family::Layout;
    let fixture = |name: &str| {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../input/myinput/tests/fixtures/dualshock4")
                .join(name),
        )
        .unwrap()
    };
    let features = [
        fixture("usb-feature-02.bin"),
        fixture("usb-feature-12.bin"),
        fixture("feature-a3.bin"),
    ]
    .into_iter()
    .map(|report| (report[0], report))
    .collect();
    ControllerArrival {
        raw: Some(myinput::DualSenseHidOffer {
            session_id: "ab".repeat(32),
            vendor: 0x054c,
            product: 0x09cc,
            usb_version: 0x100,
            descriptor: Layout::DualShock4.usb_descriptor().to_vec(),
            features,
        }),
        ..arrival(slot, ControllerType::Dualshock4, who)
    }
}

#[tokio::test]
#[ignore = "creates an owned UHID DualShock 4 relay; needs hid_playstation and /dev/uhid access"]
async fn a_dualshock4_relay_fed_typed_reaches_the_game_and_returns_its_rumble() -> Result<()> {
    use std::io::{Read, Write};
    use std::os::unix::fs::OpenOptionsExt;
    let offer = dualshock4_arrival(0, "dd").raw.context("raw offer")?;
    // Declared before the pad, so a failing test drops the pad first and its releases stay held too.
    let held;
    let relay = NativeController::create(offer, &crate::random_token()?, 201).await?;
    let typed = typed_feed(&None, relay.identity());
    let mut device = Device::Relay(Box::new(relay), Some(typed));
    let node = std::fs::read_dir(device.sysfs_path().context("relay")?.join("hidraw"))?
        .next()
        .context("hidraw node")??
        .file_name();
    let mut raw = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(std::path::Path::new("/dev").join(node))?;
    // Ours alone until the end: a desktop takes a pad's buttons as keys (KWin does).
    let pad = std::fs::read_dir(device.sysfs_path().context("relay")?.join("input"))?
        .flatten()
        .map(|input| input.path())
        .find(|input| {
            std::fs::read_to_string(input.join("name"))
                .is_ok_and(|name| !name.contains("Motion") && !name.contains("Touchpad"))
        })
        .context("the relay's gamepad")?;
    let event = std::fs::read_dir(pad)?
        .flatten()
        .map(|entry| entry.file_name())
        .find(|name| name.to_string_lossy().starts_with("event"))
        .context("the gamepad's event node")?;
    held = std::fs::File::open(std::path::Path::new("/dev/input").join(event))?;
    const EVIOCGRAB: libc::c_ulong = 0x4004_4590;
    let grabbed = unsafe { libc::ioctl(std::os::fd::AsRawFd::as_raw_fd(&held), EVIOCGRAB, 1) };
    anyhow::ensure!(grabbed == 0, "{}", std::io::Error::last_os_error());
    device.apply(&ControllerState {
        triggers: [0., 1.],
        ..Default::default()
    })?;
    let mut report = [0u8; 64];
    raw.read_exact(&mut report)?;
    assert_eq!((report[0], report[9]), (1, 255));

    let mut rumble = [0u8; 32];
    rumble[0] = 5;
    rumble[1] = 1; // motors only
    rumble[4..6].fill(0x80);
    raw.write_all(&rumble)?;
    let feedback = device.typed_feedback()?;
    assert!(
        feedback.iter().any(|f| matches!(
            f,
            Feedback::Rumble {
                strong: 1..,
                weak: 1..,
                ..
            }
        )),
        "{feedback:?}"
    );
    device.apply(&ControllerState::default())?;
    Ok(())
}

#[tokio::test]
async fn a_raw_dualshock4_gets_its_own_relay_never_the_kept_dualsense() -> Result<()> {
    let log = Log::default();
    let mut c = Controllers::new("s", vec![], kept_factory(&log));
    // A typed DualSense gives seat 0 a kept DualSense, then leaves.
    let (pending, refused) = c.plan_for(
        &Holder::Host,
        "s",
        vec![arrival(0, ControllerType::Dualsense, "cc")],
        None,
    );
    assert!(refused.is_empty(), "{refused:?}");
    c.seat("s", pending.build().await)?;
    c.leave(&Holder::Host)?;
    // A raw DualShock 4 there needs a relay of its own: its reports never reach a DualSense.
    let ds4 = dualshock4_arrival(0, "dd");
    let (pending, refused) = c.plan_for(&Holder::Host, "s", vec![ds4.clone()], Some(0));
    assert!(refused.is_empty(), "{refused:?}");
    assert!(
        pending
            .wanted
            .iter()
            .all(|(a, kind, relay)| *relay && kind.is_none() && a.raw.is_some())
    );
    c.abandon(pending);
    // A raw DualSense on the same seat plays on the kept device; nothing is built.
    raw_join(&mut c, &Holder::Host, "ee").await?;
    assert_eq!(count(&log, "make"), 1, "{:?}", events(&log));

    // A game whose plan or type names a DualSense keeps the DualShock 4 typed.
    let mut planned = session(&log)?;
    let (pending, refused) = planned.plan_for(&Holder::Host, "s", vec![ds4.clone()], Some(0));
    assert!(refused.is_empty(), "{refused:?}");
    assert!(
        pending
            .wanted
            .iter()
            .all(|(a, _, relay)| !relay && a.raw.is_none())
    );
    planned.abandon(pending);
    let mut forced = Controllers::new("s", vec![], kept_factory(&log));
    forced.set_virtual_pad(Some(EmulatorKind::Dualsense));
    let (pending, _) = forced.plan_for(&Holder::Host, "s", vec![ds4], Some(0));
    assert!(
        pending
            .wanted
            .iter()
            .all(|(a, _, relay)| !relay && a.raw.is_none())
    );
    forced.abandon(pending);
    Ok(())
}

/// A relay that presents another identity; only `identity` matters here.
struct Presented((u16, u16));
impl Relay for Presented {
    fn capabilities(&self, _: bool) -> ControllerCapabilities {
        ControllerCapabilities::default()
    }
    fn input(&mut self, _: &MediaFrame, _: u64) -> Result<Instant> {
        Ok(Instant::now())
    }
    fn release(&mut self) -> Result<()> {
        Ok(())
    }
    fn new_attachment(&mut self) -> Result<()> {
        Ok(())
    }
    fn poll_feedback(&mut self, _: Instant) -> Result<Vec<Feedback>> {
        Ok(vec![])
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
    fn identity(&self) -> (u16, u16) {
        self.0
    }
}

#[tokio::test]
async fn only_a_standard_dualsense_raw_seat_streams_pad_audio() -> Result<()> {
    let log = Log::default();
    let mut c = session(&log)?;
    raw_join(&mut c, &Holder::Screen, "ee").await?;
    assert!(c.raw_audio());
    for (identity, audio) in [
        ((0x054c, 0x0ce6), true),
        ((0x054c, 0x0df2), false),
        ((0x054c, 0x09cc), false),
    ] {
        let device = Device::Relay(Box::new(Presented(identity)), None);
        assert_eq!(device.audio(), audio, "{identity:04x?}");
    }
    Ok(())
}

#[test]
fn a_raw_relay_reports_its_own_family_to_the_roster() {
    for (identity, kind) in [
        ((0x054c, 0x0ce6), EmulatorKind::Dualsense),
        ((0x054c, 0x0df2), EmulatorKind::DualsenseEdge),
        ((0x054c, 0x09cc), EmulatorKind::Dualshock4),
        ((0x054c, 0x05c4), EmulatorKind::Dualshock4),
    ] {
        let device = Device::Relay(Box::new(Presented(identity)), None);
        assert_eq!(device.kind(), kind, "{identity:04x?}");
        assert_eq!(device.requested_kind(), kind, "{identity:04x?}");
    }
}
