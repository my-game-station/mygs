//! Seats shared by the screen and attached devices (`controller_seats`), through the devices.
use super::*;
use myinput::ControllerSnapshot;
use std::sync::Mutex;

#[path = "runtime_swap_tests.rs"]
mod swap_tests;

type Log = Arc<Mutex<Vec<String>>>;
struct Pad {
    log: Log,
    id: usize,
    kind: EmulatorKind,
    broken: Arc<std::sync::atomic::AtomicBool>,
}
impl Pad {
    fn note(&self, event: &str) {
        self.log
            .lock()
            .unwrap()
            .push(format!("{}:{event}", self.id));
    }
}
impl Emulator for Pad {
    fn kind(&self) -> EmulatorKind {
        self.kind
    }
    fn apply(&mut self, state: &ControllerState) -> Result<()> {
        ensure!(
            !self.broken.load(std::sync::atomic::Ordering::Relaxed),
            "device gone"
        );
        self.note(&format!("buttons:{}", state.buttons));
        Ok(())
    }
    fn release(&mut self) -> Result<()> {
        self.note("release");
        Ok(())
    }
    fn feedback(&mut self) -> Result<Vec<Feedback>> {
        ensure!(
            !self.broken.load(std::sync::atomic::Ordering::Relaxed),
            "device gone"
        );
        Ok(vec![Feedback::Rumble {
            strong: self.id as u16,
            weak: 0,
            duration_ms: 50,
        }])
    }
}
impl Drop for Pad {
    fn drop(&mut self) {
        self.note("drop");
    }
}
struct Rig {
    log: Log,
    broken: Arc<std::sync::atomic::AtomicBool>,
    c: Controllers,
}
impl Rig {
    fn new() -> Self {
        let log = Log::default();
        let broken = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (made, fail) = (log.clone(), broken.clone());
        let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let make: MakeEmulator = Arc::new(move |kind, slot| {
            let id = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            made.lock()
                .unwrap()
                .push(format!("{id}:make:{kind:?}:{slot}"));
            // The third device built breaks when `broken` is set.
            let broken = if id == 3 {
                fail.clone()
            } else {
                Arc::default()
            };
            Ok(Box::new(Pad {
                log: made.clone(),
                id,
                kind,
                broken,
            }))
        });
        Self {
            log,
            broken,
            c: Controllers::new("s", vec![], make),
        }
    }
    fn events(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.lock().unwrap())
    }
}
fn peer(device: &str) -> Holder {
    Holder::Attached {
        device: device.into(),
        epoch: 1,
    }
}
fn arrival(slot: u8, generation: u64, kind: ControllerType, who: &str) -> ControllerArrival {
    ControllerArrival {
        slot,
        generation,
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
fn pads(slots: &[(u8, u64, u32)]) -> Vec<ControllerSnapshot> {
    slots
        .iter()
        .map(|&(slot, generation, buttons)| ControllerSnapshot {
            slot,
            generation,
            state: ControllerState {
                buttons,
                ..Default::default()
            },
        })
        .collect()
}
async fn join(
    c: &mut Controllers,
    holder: &Holder,
    arrivals: Vec<ControllerArrival>,
) -> Result<Vec<(u8, EmulatorKind)>> {
    let (pending, refused) = c.plan_for(holder, "s", arrivals, None);
    if let Some((_, error)) = refused.into_iter().next() {
        return Err(error);
    }
    let built = pending.build().await;
    c.seat("s", built)
}
fn routed(c: &mut Controllers) -> Vec<(Holder, u8, u64)> {
    let (feedback, faults) = c.poll_routed(Instant::now());
    assert!(faults.is_empty());
    feedback.into_iter().map(|(h, l, g, _)| (h, l, g)).collect()
}

#[tokio::test]
async fn two_peers_on_slot_zero_and_generation_one_play_separate_seats() -> Result<()> {
    let mut rig = Rig::new();
    let (a, b) = (peer("a"), peer("b"));
    let same = || arrival(0, 1, ControllerType::Xbox, "aa");
    assert_eq!(
        join(&mut rig.c, &a, vec![same()]).await?,
        [(0, EmulatorKind::Xbox)]
    );
    assert_eq!(
        join(&mut rig.c, &b, vec![same()]).await?,
        [(0, EmulatorKind::Xbox)]
    );
    assert_eq!(rig.events(), ["1:make:Xbox:0", "2:make:Xbox:1"]);
    rig.c.pads(&a, &pads(&[(0, 1, 1)]), None)?;
    rig.c.pads(&b, &pads(&[(0, 1, 2)]), None)?;
    assert_eq!(rig.events(), ["1:buttons:1", "2:buttons:2"]);
    assert_eq!(routed(&mut rig.c), [(a.clone(), 0, 1), (b.clone(), 0, 1)]);
    // A leaves; B's slot zero, generation one, stays.
    rig.c.depart(&a, 0, 1)?;
    assert_eq!(rig.events(), ["1:release"]);
    rig.c.pads(&b, &pads(&[(0, 1, 4)]), None)?;
    rig.c.pads(&a, &pads(&[(0, 1, 8)]), None)?;
    assert_eq!(
        rig.events(),
        ["2:buttons:4"],
        "a departed pad sends nothing"
    );
    assert_eq!(routed(&mut rig.c), [(b, 0, 1)]);
    Ok(())
}

#[tokio::test]
async fn an_attached_packet_never_creates_a_pad_without_its_arrival() -> Result<()> {
    let mut rig = Rig::new();
    let a = peer("a");
    rig.c.pads(&a, &pads(&[(0, 1, 1)]), None)?;
    join(
        &mut rig.c,
        &a,
        vec![arrival(1, 1, ControllerType::Xbox, "aa")],
    )
    .await?;
    rig.c.pads(&a, &pads(&[(0, 1, 1), (1, 2, 1)]), None)?;
    assert_eq!(
        rig.events(),
        ["1:make:Xbox:0", "1:release"],
        "an unknown slot and a stale generation are ignored; the omitted pad is neutral"
    );
    Ok(())
}

#[tokio::test]
async fn a_pending_screen_arrival_survives_a_snapshot_and_another_join() -> Result<()> {
    let mut rig = Rig::new();
    rig.c.snapshot(&InputState {
        controllers: pads(&[(0, 1, 0)]),
        ..Default::default()
    })?;
    // The screen announces slot 1; its reply is delayed while the device is built.
    let (pending, refused) = rig.c.plan_for(
        &Holder::Screen,
        "s",
        vec![arrival(1, 1, ControllerType::Xbox, "bb")],
        None,
    );
    assert!(refused.is_empty());
    // Its client withholds slot 1 until acknowledged.
    rig.c.snapshot(&InputState {
        controllers: pads(&[(0, 1, 1)]),
        ..Default::default()
    })?;
    let a = peer("a");
    assert_eq!(
        join(
            &mut rig.c,
            &a,
            vec![arrival(0, 1, ControllerType::Xbox, "aa")]
        )
        .await?,
        [(0, EmulatorKind::Xbox)]
    );
    let built = pending.build().await;
    assert_eq!(rig.c.seat("s", built)?, [(1, EmulatorKind::Xbox)]);
    rig.c.snapshot(&InputState {
        controllers: pads(&[(0, 1, 1), (1, 1, 2)]),
        ..Default::default()
    })?;
    rig.c.pads(&a, &pads(&[(0, 1, 3)]), None)?;
    let made: Vec<_> = rig
        .events()
        .into_iter()
        .filter(|e| e.contains("make"))
        .collect();
    // Screen 0 on seat 0, the peer on seat 2, the screen's slot 1 on seat 1.
    assert_eq!(made, ["1:make:Plain:0", "2:make:Xbox:2", "3:make:Xbox:1"]);
    assert_eq!(
        routed(&mut rig.c),
        [(Holder::Screen, 0, 1), (Holder::Screen, 1, 1), (a, 0, 1)]
    );
    Ok(())
}

#[tokio::test]
async fn screen_resets_and_screen_snapshots_leave_attached_seats_alone() -> Result<()> {
    let mut rig = Rig::new();
    let a = peer("a");
    join(
        &mut rig.c,
        &a,
        vec![arrival(0, 1, ControllerType::Xbox, "aa")],
    )
    .await?;
    rig.c.pads(&a, &pads(&[(0, 1, 1)]), None)?;
    rig.events();
    // The screen's snapshots never name the peer's pad; a resume and a detach reset the screen.
    rig.c.snapshot(&InputState::default())?;
    rig.c.new_attachment()?;
    rig.c.release_screen()?;
    rig.c.pads(&a, &pads(&[(0, 1, 2)]), None)?;
    let peer_events: Vec<_> = rig
        .events()
        .into_iter()
        .filter(|e| e.starts_with("1:"))
        .collect();
    assert_eq!(peer_events, ["1:buttons:2"]);
    assert_eq!(routed(&mut rig.c), [(a, 0, 1)]);
    Ok(())
}

#[tokio::test]
async fn an_idle_device_of_the_same_kind_is_reused_and_another_kind_replaces_it() -> Result<()> {
    let mut rig = Rig::new();
    let (a, b, c) = (peer("a"), peer("b"), peer("c"));
    join(
        &mut rig.c,
        &a,
        vec![arrival(0, 1, ControllerType::Xbox, "aa")],
    )
    .await?;
    rig.c.depart(&a, 0, 1)?;
    rig.events();
    assert_eq!(
        join(
            &mut rig.c,
            &b,
            vec![arrival(0, 1, ControllerType::Xbox, "bb")]
        )
        .await?,
        [(0, EmulatorKind::Xbox)]
    );
    assert_eq!(rig.events(), ["1:release"], "the idle Xbox pad is reused");
    rig.c.leave(&b)?;
    rig.events();
    join(
        &mut rig.c,
        &c,
        vec![arrival(0, 1, ControllerType::Generic, "cc")],
    )
    .await?;
    assert_eq!(
        rig.events(),
        ["2:make:Plain:0", "1:release", "1:drop"],
        "another kind replaces it"
    );
    Ok(())
}

#[tokio::test]
async fn a_pad_past_the_last_seat_is_refused_and_keeps_the_others() -> Result<()> {
    let mut rig = Rig::new();
    // A fifth pad adds a seat; sixteen is the wire bound.
    for device in "abcdefghijklmnop".split("").filter(|d| !d.is_empty()) {
        join(
            &mut rig.c,
            &peer(device),
            vec![arrival(0, 1, ControllerType::Xbox, "aa")],
        )
        .await?;
    }
    let (pending, refused) = rig.c.plan_for(
        &peer("q"),
        "s",
        vec![arrival(0, 1, ControllerType::Xbox, "aa")],
        None,
    );
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].1.to_string(), crate::controller_seats::FULL);
    assert!(rig.c.seat("s", pending.build().await)?.is_empty());
    assert_eq!(routed(&mut rig.c).len(), 16);
    Ok(())
}

#[tokio::test]
async fn a_build_finishing_after_its_holder_left_is_discarded() -> Result<()> {
    let mut rig = Rig::new();
    let a = peer("a");
    let (pending, _) = rig.c.plan_for(
        &a,
        "s",
        vec![arrival(0, 1, ControllerType::Xbox, "aa")],
        None,
    );
    let built = pending.build().await;
    rig.c.leave(&a)?;
    assert!(rig.c.seat("s", built)?.is_empty());
    assert_eq!(rig.events(), ["1:make:Xbox:0", "1:drop"]);
    // The seat is free for the next device.
    join(
        &mut rig.c,
        &peer("b"),
        vec![arrival(0, 1, ControllerType::Xbox, "bb")],
    )
    .await?;
    assert_eq!(routed(&mut rig.c), [(peer("b"), 0, 1)]);
    Ok(())
}

#[tokio::test]
async fn a_failing_device_is_dropped_and_the_healthy_pads_keep_their_feedback() -> Result<()> {
    let mut rig = Rig::new();
    let (a, b) = (peer("a"), peer("b"));
    rig.c.snapshot(&InputState {
        controllers: pads(&[(0, 1, 0)]),
        ..Default::default()
    })?;
    join(
        &mut rig.c,
        &a,
        vec![arrival(0, 1, ControllerType::Xbox, "aa")],
    )
    .await?;
    join(
        &mut rig.c,
        &b,
        vec![arrival(0, 1, ControllerType::Xbox, "bb")],
    )
    .await?;
    rig.broken.store(true, std::sync::atomic::Ordering::Relaxed);
    rig.events();
    // A's apply fails: only A is neutralized.
    assert!(rig.c.pads(&b, &pads(&[(0, 1, 1)]), None).is_err());
    rig.c.pads(&a, &pads(&[(0, 1, 2)]), None)?;
    let (feedback, faults) = rig.c.poll_routed(Instant::now());
    let seats: Vec<_> = faults.iter().map(|(seat, _)| *seat).collect();
    assert_eq!(seats, [2]);
    let tags: Vec<_> = feedback.into_iter().map(|(h, l, _, _)| (h, l)).collect();
    assert_eq!(tags, [(Holder::Screen, 0), (a.clone(), 0)]);
    for (seat, _) in faults {
        rig.c.fault(seat);
    }
    assert_eq!(routed(&mut rig.c), [(Holder::Screen, 0, 1), (a, 0, 1)]);
    let events = rig.events();
    assert!(events.contains(&"3:drop".to_owned()), "{events:?}");
    assert!(
        !events.iter().any(|e| e.starts_with("1:release")),
        "{events:?}"
    );
    Ok(())
}

pub(crate) struct Raw(pub(crate) Arc<Mutex<Vec<String>>>);
impl Raw {
    fn note(&self, event: String) {
        self.0.lock().unwrap().push(event);
    }
}
impl Relay for Raw {
    fn capabilities(&self, _: bool) -> ControllerCapabilities {
        ControllerCapabilities::default()
    }
    fn input(&mut self, frame: &MediaFrame, epoch: u64) -> Result<Instant> {
        self.note(format!("raw:input:{epoch}:{}", frame.frame_id));
        Ok(Instant::now())
    }
    fn release(&mut self) -> Result<()> {
        self.note("raw:release".into());
        Ok(())
    }
    fn new_attachment(&mut self) -> Result<()> {
        self.note("raw:new".into());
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
}
/// The synthetic offer the wire tests use; no device is touched.
pub(crate) fn offer() -> myinput::DualSenseHidOffer {
    myinput::virtual_dualsense::synthetic_offer("ab".repeat(32), [2, 3, 4, 5, 6, 7])
}

#[tokio::test]
async fn input_latency_raw_counts_only_writes_to_its_holders_relay_on_its_epoch() -> Result<()> {
    let mut rig = Rig::new();
    let a = Holder::Attached {
        device: "a".into(),
        epoch: 5,
    };
    let mut pad = arrival(0, 1, ControllerType::Dualsense, "dd");
    pad.raw = Some(offer());
    let (pending, refused) = rig.c.plan_for(&a, "s", vec![pad], Some(0));
    assert!(refused.is_empty(), "{refused:?}");
    assert!(pending.wanted[0].2, "a new relay");
    // Built as `Pending::build` would, with a fake relay instead of UHID.
    let relay = Box::new(Raw(rig.log.clone())) as Box<dyn Relay>;
    let built = pending.build_with(relay);
    assert_eq!(rig.c.seat("s", built)?, [(0, EmulatorKind::Dualsense)]);
    assert_eq!(rig.c.raw_identity(), None, "not the screen's raw lane");
    let frame = |epoch, frame_id| MediaFrame {
        kind: MediaKind::HidInput,
        epoch,
        frame_id,
        pts_ns: None,
        payload: vec![],
    };
    let arrived = Some(Instant::now());
    rig.c.native_input_for(&a, &frame(5, 1), 5, arrived)?;
    assert_eq!(rig.c.input_latency.sample_count(0), 1);
    assert!(
        rig.c
            .native_input_for(&a, &frame(4, 2), 5, arrived)
            .is_err(),
        "an older epoch"
    );
    let b = peer("b");
    assert!(
        rig.c
            .native_input_for(&b, &frame(5, 3), 5, arrived)
            .is_err(),
        "another device"
    );
    assert!(
        rig.c.native_input(&frame(5, 4), 5, arrived).is_err(),
        "the screen holds no relay"
    );
    assert_eq!(rig.events(), ["raw:input:5:1"]);
    assert_eq!(rig.c.input_latency.sample_count(0), 1);
    // The seat changes hands: the relay starts a new raw epoch before another holder uses it.
    rig.c.leave(&a)?;
    join(
        &mut rig.c,
        &b,
        vec![arrival(0, 1, ControllerType::Dualsense, "ee")],
    )
    .await?;
    let events = rig.events();
    assert!(events.contains(&"raw:new".to_owned()), "{events:?}");
    assert!(
        rig.c
            .native_input_for(&a, &frame(5, 5), 5, arrived)
            .is_err(),
        "a left holder"
    );
    assert_eq!(rig.c.input_latency.sample_count(0), 0);
    Ok(())
}

#[tokio::test]
async fn the_raw_lane_output_belongs_to_its_holder_and_never_falls_back_to_the_screen() -> Result<()>
{
    let mut rig = Rig::new();
    let b = Holder::Attached {
        device: "b".into(),
        epoch: 5,
    };
    let mut pad = arrival(0, 1, ControllerType::Dualsense, "dd");
    pad.raw = Some(offer());
    let (pending, refused) = rig.c.plan_for(&b, "s", vec![pad], Some(0));
    assert!(refused.is_empty(), "{refused:?}");
    let relay = Box::new(Raw(rig.log.clone())) as Box<dyn Relay>;
    let built = pending.build_with(relay);
    rig.c.seat("s", built)?;
    assert_eq!(rig.c.raw_holder(), Some(b.clone()));
    assert_eq!(rig.c.raw_identity(), None, "the screen gets no raw output");
    // B leaves: its relay stays in the seat, but its output goes to nobody, not the screen.
    rig.c.leave(&b)?;
    assert_eq!(rig.c.raw_holder(), None);
    assert_eq!(
        rig.c.raw_identity(),
        None,
        "a former attached holder's relay"
    );
    Ok(())
}

#[tokio::test]
async fn the_roster_lists_seated_players_with_their_holders_and_kinds() -> Result<()> {
    let mut rig = Rig::new();
    let (a, b) = (peer("a"), peer("b"));
    assert!(rig.c.players().is_empty());
    join(
        &mut rig.c,
        &a,
        vec![arrival(0, 1, ControllerType::Xbox, "aa")],
    )
    .await?;
    join(
        &mut rig.c,
        &b,
        vec![arrival(0, 1, ControllerType::Xbox, "bb")],
    )
    .await?;
    // A reservation still being built is not a player yet.
    let (pending, _) = rig.c.plan_for(
        &a,
        "s",
        vec![arrival(1, 1, ControllerType::Xbox, "cc")],
        None,
    );
    assert_eq!(
        rig.c.players(),
        [
            (0, a.clone(), EmulatorKind::Xbox),
            (1, b.clone(), EmulatorKind::Xbox)
        ]
    );
    rig.c.abandon(pending);
    rig.c.depart(&a, 0, 1)?;
    assert_eq!(rig.c.players(), [(1, b, EmulatorKind::Xbox)]);
    Ok(())
}

#[tokio::test]
async fn input_latency_counts_only_successful_virtual_pad_writes() -> Result<()> {
    let mut rig = Rig::new();
    let (a, b) = (peer("a"), peer("b"));
    join(
        &mut rig.c,
        &a,
        vec![arrival(0, 1, ControllerType::Xbox, "aa")],
    )
    .await?;
    join(
        &mut rig.c,
        &b,
        vec![arrival(0, 1, ControllerType::Xbox, "bb")],
    )
    .await?;
    let arrived = Some(Instant::now());

    rig.c.pads(&a, &pads(&[(0, 1, 1)]), arrived)?;
    rig.c.pads(&b, &pads(&[(0, 1, 2)]), arrived)?;
    assert_eq!(rig.c.input_latency.sample_count(0), 1);
    assert_eq!(rig.c.input_latency.sample_count(1), 1);

    // The stale generation neutralizes the pad but never writes the supplied input.
    rig.c.pads(&a, &pads(&[(0, 0, 4)]), arrived)?;
    assert_eq!(rig.c.input_latency.sample_count(0), 1);

    rig.c.screen_input(
        &InputState {
            controller: ControllerState {
                buttons: 8,
                ..Default::default()
            },
            ..Default::default()
        },
        arrived,
    )?;
    assert_eq!(rig.c.input_latency.sample_count(2), 1);

    // The third fake drops the next write. No sample on that seat or any other.
    rig.broken.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(rig.c.screen_input(&InputState::default(), arrived).is_err());
    assert_eq!(rig.c.input_latency.sample_count(2), 1);
    assert_eq!(rig.c.input_latency.sample_count(1), 1);
    Ok(())
}

#[tokio::test]
async fn input_latency_starts_fresh_for_a_new_generation_or_seat_holder() -> Result<()> {
    let mut rig = Rig::new();
    let (a, b) = (peer("a"), peer("b"));
    let arrived = Some(Instant::now());
    for (holder, identity, generation) in [(&a, "aa", 1), (&a, "aa", 2)] {
        join(
            &mut rig.c,
            holder,
            vec![arrival(0, generation, ControllerType::Xbox, identity)],
        )
        .await?;
        rig.c.pads(holder, &pads(&[(0, generation, 1)]), arrived)?;
        assert_eq!(rig.c.input_latency.sample_count(0), 1);
    }

    rig.c.depart(&a, 0, 2)?;
    assert_eq!(rig.c.input_latency.sample_count(0), 0);
    join(
        &mut rig.c,
        &b,
        vec![arrival(0, 2, ControllerType::Xbox, "bb")],
    )
    .await?;
    rig.c.pads(&b, &pads(&[(0, 2, 1)]), arrived)?;
    assert_eq!(rig.c.input_latency.sample_count(0), 1);

    let screen_state = InputState {
        controllers: pads(&[(1, 1, 1)]),
        ..Default::default()
    };
    rig.c.screen_input(&screen_state, arrived)?;
    assert_eq!(rig.c.input_latency.sample_count(1), 1);
    rig.c.screen_input(&InputState::default(), arrived)?;
    assert_eq!(rig.c.input_latency.sample_count(1), 0);
    rig.c.screen_input(&screen_state, arrived)?;
    assert_eq!(rig.c.input_latency.sample_count(1), 1);
    assert_eq!(rig.c.input_latency.sample_count(0), 1);
    Ok(())
}
