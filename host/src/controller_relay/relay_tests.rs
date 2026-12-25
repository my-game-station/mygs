//! The fake-source trace through the direct and QUIC adapters: the host side must see the
//! same events, and inputs must come back the same way.
use super::pads::trace_tests::{Fake, pads, rescan};
use super::*;
use myinput::ControllerType;
use std::path::Path;
use std::time::Instant;

trait Fixture {
    fn relay(&mut self) -> &mut dyn RelayTransport;
    fn host_events(&mut self) -> Result<Vec<RelayEvent>>;
    fn deliver(&mut self, input: RelayInput);
}
struct Direct(DirectRelay, DirectHost);
impl Fixture for Direct {
    fn relay(&mut self) -> &mut dyn RelayTransport {
        &mut self.0
    }
    fn host_events(&mut self) -> Result<Vec<RelayEvent>> {
        Ok(self.1.take())
    }
    fn deliver(&mut self, input: RelayInput) {
        self.1.deliver(input);
    }
}
#[derive(Default)]
struct Recorder {
    packets: Vec<Result<RelayEvent, Bytes>>,
    refuse_datagrams: bool,
}
impl Wire for Recorder {
    fn reliable(&mut self, event: RelayEvent) -> Result<()> {
        self.packets.push(Ok(event));
        Ok(())
    }
    fn datagram(&mut self, packet: Bytes) -> Result<()> {
        ensure!(!self.refuse_datagrams, "transport refused input");
        self.packets.push(Err(packet));
        Ok(())
    }
}

#[test]
fn input_latency_counts_only_successful_raw_reports_with_a_slot() -> Result<()> {
    use crate::input_latency::{InputLatency, PadRead, PadReads};

    let mut relay = QuicRelay::new(Recorder::default(), &"s".repeat(64), 7, 1200);
    let mut latency = InputLatency::default();
    let read_raw = || {
        (
            myinput::rawhid::neutral_input_report().to_vec(),
            Instant::now(),
        )
    };
    let mut typed = PadReads::default();
    typed[0] = Some(PadRead {
        at: Instant::now(),
        generation: 1,
    });
    latency.send(&typed, || Ok::<_, anyhow::Error>(()))?;

    let (report, at) = read_raw();
    latency.send_raw(None, at, || relay.send(RelayEvent::RawInput(report)))?;
    assert_eq!(relay.wire.packets.len(), 1);
    assert_eq!(latency.sample_count(0), 1);

    let (report, at) = read_raw();
    latency.send_raw(Some((1, 0)), at, || {
        relay.send(RelayEvent::RawInput(report))
    })?;
    assert_eq!(relay.wire.packets.len(), 2);
    assert_eq!(latency.sample_count(1), 1);

    relay.wire.refuse_datagrams = true;
    let (report, at) = read_raw();
    assert!(
        latency
            .send_raw(Some((1, 0)), at, || relay
                .send(RelayEvent::RawInput(report)))
            .is_err()
    );
    assert_eq!(relay.wire.packets.len(), 2);
    assert_eq!(latency.sample_count(1), 1);

    latency.send(&typed, || Ok::<_, anyhow::Error>(()))?;
    assert_eq!(latency.sample_count(0), 2);
    Ok(())
}
struct Quic(QuicRelay<Recorder>, mss_transport::Reassembler);
impl Fixture for Quic {
    fn relay(&mut self) -> &mut dyn RelayTransport {
        &mut self.0
    }
    /// Decodes the datagrams as the host's input reader does.
    fn host_events(&mut self) -> Result<Vec<RelayEvent>> {
        let mut events = vec![];
        for item in std::mem::take(&mut self.0.wire.packets) {
            let packet = match item {
                Ok(event) => {
                    events.push(event);
                    continue;
                }
                Err(packet) => packet,
            };
            let frame = self
                .1
                .push(&packet, Instant::now())?
                .context("one fragment")?;
            // The host's pad lane refuses any other epoch, typed or raw.
            assert_eq!(frame.epoch, 7);
            events.push(match frame.kind {
                MediaKind::Input => {
                    let envelope: InputEnvelope = serde_json::from_slice(&frame.payload)?;
                    assert_eq!(envelope.session_id, "s".repeat(64));
                    RelayEvent::State(envelope.state.controllers)
                }
                MediaKind::HidInput => RelayEvent::RawInput(frame.payload),
                other => anyhow::bail!("unexpected {other:?}"),
            });
        }
        Ok(events)
    }
    fn deliver(&mut self, input: RelayInput) {
        self.0.deliver(input);
    }
}

#[derive(Debug, PartialEq)]
enum Seen {
    Arrived(Vec<(u8, u64, bool)>),
    Departed(u8, u64),
    State(Vec<(u8, u64, u32)>),
    Raw,
}
fn seen(events: Vec<RelayEvent>) -> Vec<Seen> {
    events
        .into_iter()
        .map(|event| match event {
            RelayEvent::Arrived(batch) => Seen::Arrived(
                batch
                    .iter()
                    .map(|a| (a.slot, a.generation, a.raw.is_some()))
                    .collect(),
            ),
            RelayEvent::Departed { slot, generation } => Seen::Departed(slot, generation),
            RelayEvent::State(pads) => Seen::State(
                pads.iter()
                    .map(|s| (s.slot, s.generation, s.state.buttons))
                    .collect(),
            ),
            RelayEvent::RawInput(_) => Seen::Raw,
        })
        .collect()
}

/// One poll as the relay sends it: its events, then raw input if the raw gate allows.
fn tick(pads: &mut pads::Pads, fixture: &mut dyn Fixture) -> Result<Vec<Seen>> {
    while let Some(input) = fixture.relay().recv()? {
        apply(pads, input);
    }
    let mut update = pads.poll()?;
    for event in update.events() {
        fixture.relay().send(event)?;
    }
    let mut seen_now = seen(fixture.host_events()?);
    // The raw lane runs on its own HID tick.
    if pads.raw_ready() && pads.present().contains(&(0, 1)) {
        let report = myinput::rawhid::neutral_input_report();
        fixture
            .relay()
            .send(RelayEvent::RawInput(report.to_vec()))?;
    }
    seen_now.extend(seen(fixture.host_events()?));
    Ok(seen_now)
}

fn trace(fixture: &mut dyn Fixture) -> Result<(Vec<Vec<Seen>>, Vec<String>)> {
    let root = tempfile::tempdir()?;
    let fake = Fake::default();
    fake.plug(10, 0x045e, 0x0b13, ControllerType::Xbox, "xbox");
    let mut pads = pads(&fake, true, root.path());
    let mut steps = vec![tick(&mut pads, fixture)?];
    let arrivals = pads.arrivals();
    fixture.deliver(RelayInput::Seated {
        arrivals,
        emulators: vec![(0, EmulatorKind::Dualsense), (1, EmulatorKind::Xbox)],
    });
    fixture.deliver(RelayInput::Feedback((
        1,
        Some(1),
        Feedback::Rumble {
            strong: 5,
            weak: 6,
            duration_ms: 50,
        },
    )));
    fake.press(10, 1);
    steps.push(tick(&mut pads, fixture)?);
    fake.unplug(10);
    rescan(&mut pads);
    steps.push(tick(&mut pads, fixture)?);
    pads.raw_link(false, false, Path::new("/dev/hidraw3"));
    steps.push(tick(&mut pads, fixture)?);
    Ok((steps, fake.output()))
}

#[test]
fn both_adapters_carry_the_same_trace() -> Result<()> {
    let (tx, rx) = direct();
    let direct = trace(&mut Direct(tx, rx))?;
    let quic = QuicRelay::new(Recorder::default(), &"s".repeat(64), 7, 1400);
    let quic = trace(&mut Quic(quic, Default::default()))?;
    assert_eq!(direct, quic);
    let (steps, output) = direct;
    assert_eq!(
        steps,
        vec![
            vec![
                Seen::Arrived(vec![(0, 1, true), (1, 1, false)]),
                Seen::State(vec![])
            ],
            vec![Seen::State(vec![(1, 1, 1)]), Seen::Raw],
            vec![Seen::Departed(1, 1), Seen::State(vec![]), Seen::Raw],
            vec![Seen::Departed(0, 1), Seen::State(vec![])],
        ]
    );
    assert_eq!(output, vec!["10 rumble 5 6"]);
    Ok(())
}

#[test]
fn the_direct_adapter_coalesces_state_keeps_order_and_bounds_its_queues() -> Result<()> {
    let (mut relay, host) = direct();
    relay.send(RelayEvent::State(vec![]))?;
    relay.send(RelayEvent::Departed {
        slot: 0,
        generation: 1,
    })?;
    relay.send(RelayEvent::Arrived(vec![]))?;
    relay.send(RelayEvent::RawInput(vec![1]))?;
    relay.send(RelayEvent::RawInput(vec![2]))?;
    assert_eq!(
        host.take(),
        vec![
            RelayEvent::Departed {
                slot: 0,
                generation: 1
            },
            RelayEvent::Arrived(vec![]),
            RelayEvent::RawInput(vec![2]),
            RelayEvent::State(vec![]),
        ]
    );
    // Typed feedback is newest wins: beyond the bound the oldest goes, never a reply.
    let rumble = |strong| {
        RelayInput::Feedback((
            0,
            Some(1),
            Feedback::Rumble {
                strong,
                weak: 0,
                duration_ms: 1,
            },
        ))
    };
    host.deliver(RelayInput::NotSeated(vec![]));
    for strong in 0..=MAX_INPUTS as u16 {
        host.deliver(rumble(strong));
    }
    assert_eq!(relay.recv()?, Some(RelayInput::NotSeated(vec![])));
    let kept: Vec<_> = std::iter::from_fn(|| relay.recv().unwrap()).collect();
    assert_eq!(kept.len(), MAX_INPUTS - 1);
    assert_eq!(kept[0], rumble(2), "the oldest went first");
    // A reader that stopped reading fails the relay instead of growing without bound.
    for _ in 0..MAX_RELIABLE {
        relay.send(RelayEvent::Arrived(vec![]))?;
    }
    assert!(relay.send(RelayEvent::Arrived(vec![])).is_err());
    Ok(())
}

#[test]
fn reliable_input_overload_preserves_queued_transitions_and_stops_the_relay() -> Result<()> {
    let (mut relay, host) = direct();
    let seated = RelayInput::Seated {
        arrivals: vec![],
        emulators: vec![],
    };
    assert!(host.deliver(seated.clone()));
    for generation in 1..MAX_INPUTS as u64 {
        host.deliver(RelayInput::Leave {
            slot: 0,
            generation,
        });
    }
    host.deliver(RelayInput::Feedback((
        0,
        Some(1),
        Feedback::Rumble {
            strong: 1,
            weak: 0,
            duration_ms: 1,
        },
    )));
    assert_eq!(relay.recv()?, Some(seated));
    for generation in 1..MAX_INPUTS as u64 {
        assert_eq!(
            relay.recv()?,
            Some(RelayInput::Leave {
                slot: 0,
                generation
            })
        );
    }
    assert_eq!(
        relay.recv()?,
        None,
        "feedback must leave reliable inputs intact"
    );
    assert!(relay.send(RelayEvent::State(vec![])).is_ok());

    for generation in 0..=MAX_INPUTS as u64 {
        host.deliver(RelayInput::Leave {
            slot: 0,
            generation,
        });
    }
    let drained: Vec<_> = (0..MAX_INPUTS)
        .map(|_| relay.recv().unwrap().unwrap())
        .collect();
    let expected: Vec<_> = (0..MAX_INPUTS as u64)
        .map(|generation| RelayInput::Leave {
            slot: 0,
            generation,
        })
        .collect();
    assert_eq!(drained, expected);
    assert!(relay.recv().is_err());
    Ok(())
}

#[test]
fn the_quic_adapter_refuses_what_the_host_would_refuse() {
    let mut relay = QuicRelay::new(Recorder::default(), &"s".repeat(64), 7, 1400);
    assert!(relay.send(RelayEvent::RawInput(vec![2; 64])).is_err());
    assert!(relay.wire.packets.is_empty());
}
