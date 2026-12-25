//! The physical controller relay: finds and reads this device's controllers (SDL3 for the
//! typed lane, `myinputv-guard` for a raw-HID DualSense) and drives their output. Shared by
//! `myclient` and the host. Pairing, display focus, decode and media stay in the client.
//!
//! Slot and generation in every event are the relay's own numbering (`SlotTable`); the host
//! seat is informational here and the host translates both ways. A `RelayTransport` carries
//! events out and inputs back: `direct` inside one process, `QuicRelay` over a connection.
//! SDL detection, opens and sampling stay on the thread that made `Pads` (one SDL lock), at
//! most one open per poll; hidraw and guard work runs in `native_client` tasks, off SDL.
//! The host's relay (`host`) only reads its pads until one joins by a press after Join with
//! controller; `host_raw` is its raw lane. Controller PCM never goes through a transport:
//! each relay owner feeds its own `bt_audio::ControllerAudioOutput`.
pub mod bt_audio;
pub mod hid_guard;
pub mod host;
pub mod host_raw;
pub mod native_client;
pub mod pad_rules;
pub mod pad_test;
pub mod pads;

use anyhow::{Context, Result, ensure};
use mss_transport::{MediaKind, bytes::Bytes, fragment_epoch};
use myinput::{
    ControllerArrival, ControllerSnapshot, EmulatorKind, Feedback, InputEnvelope, InputState,
};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// Typed feedback for (relay slot, generation; None from an old host).
pub type TaggedFeedback = (u8, Option<u64>, Feedback);

/// What the relay reports.
#[derive(Clone, Debug, PartialEq)]
pub enum RelayEvent {
    /// Reliable and in order: one `Action::Controllers` batch.
    Arrived(Vec<ControllerArrival>),
    /// Reliable and in order: an announced controller left, acknowledged or not. A
    /// departure for an older generation never releases a newer one in the same slot.
    Departed { slot: u8, generation: u64 },
    /// Newest wins: every seated typed pad.
    State(Vec<ControllerSnapshot>),
    /// Newest wins: one raw DualSense input report.
    RawInput(Vec<u8>),
}
/// What the host side sends the relay.
#[derive(Clone, Debug, PartialEq)]
pub enum RelayInput {
    Seated {
        arrivals: Vec<ControllerArrival>,
        emulators: Vec<(u8, EmulatorKind)>,
    },
    NotSeated(Vec<ControllerArrival>),
    Feedback(TaggedFeedback),
    /// The host's Leave on one of its own pads (relay slot, generation): it waits for a
    /// fresh press (`pads::JoinOnPress`).
    Leave {
        slot: u8,
        generation: u64,
    },
    /// The host's Join with controller: its waiting pads join on a press for `JOIN_WINDOW`.
    Join,
}

impl pads::PadsUpdate {
    /// Departures, then arrivals, then state: a new pad may take a departed pad's slot.
    /// `open_raw` stays for the caller.
    pub fn events(&mut self) -> Vec<RelayEvent> {
        let departed = self.departed.drain(..);
        let departed = departed.map(|(slot, generation)| RelayEvent::Departed { slot, generation });
        let arrived = self.arrived.drain(..).map(RelayEvent::Arrived);
        departed
            .chain(arrived)
            .chain([RelayEvent::State(std::mem::take(&mut self.snapshots))])
            .collect()
    }
}
/// How long after Join with controller a press on one of the host's pads joins it.
pub const JOIN_WINDOW: std::time::Duration = std::time::Duration::from_secs(20);
/// Applies one host input to the pads.
pub fn apply(pads: &mut pads::Pads, input: RelayInput) {
    match input {
        RelayInput::Seated {
            arrivals,
            emulators,
        } => pads.seated_in(&arrivals, &emulators),
        RelayInput::NotSeated(arrivals) => pads.not_seated(&arrivals),
        RelayInput::Feedback((slot, generation, feedback)) => {
            pads.feedback(slot, generation, &feedback)
        }
        RelayInput::Leave { slot, generation } => pads.leave(slot, generation),
        RelayInput::Join => pads.arm(JOIN_WINDOW),
    }
}

pub trait RelayTransport {
    /// Never blocks: reliable events queue in order, state and raw input keep the newest.
    fn send(&mut self, event: RelayEvent) -> Result<()>;
    /// When the next state's earliest pad was read (the in-process relay's latency start).
    fn read_at(&mut self, _at: Option<std::time::Instant>) {}
    /// Whether every pad present is announced (`Pads::settled`).
    fn settled(&mut self, _settled: bool) {}
    /// The host's next input, oldest first. Reports overload after accepted inputs drain.
    fn recv(&mut self) -> Result<Option<RelayInput>>;
}

/// Reliable events a reader may leave unread before the relay fails loudly.
const MAX_RELIABLE: usize = 64;
/// Inputs kept for the relay; typed feedback yields to reliable transitions.
const MAX_INPUTS: usize = 64;
#[derive(Default)]
struct Lanes {
    reliable: VecDeque<RelayEvent>,
    state: Option<Vec<ControllerSnapshot>>,
    /// When `state`'s earliest pad was read, else when the relay sent it.
    state_at: Option<std::time::Instant>,
    read_at: Option<std::time::Instant>,
    settled: bool,
    raw: Option<Vec<u8>>,
    inputs: VecDeque<RelayInput>,
    overloaded: bool,
}
impl Lanes {
    fn input(&mut self, input: RelayInput) -> bool {
        if self.overloaded {
            return false;
        }
        if self.inputs.len() == MAX_INPUTS {
            if let Some(old) = self
                .inputs
                .iter()
                .position(|i| matches!(i, RelayInput::Feedback(_)))
            {
                self.inputs.remove(old);
            } else {
                // Keep the accepted seat and leave transitions. If another reliable
                // transition cannot fit, end the relay so the host releases its seats.
                self.overloaded = !matches!(input, RelayInput::Feedback(_));
                return false;
            }
        }
        self.inputs.push_back(input);
        true
    }
    fn next(&mut self) -> Result<Option<RelayInput>> {
        let input = self.inputs.pop_front();
        ensure!(
            input.is_some() || !self.overloaded,
            "controller input queue overloaded"
        );
        Ok(input)
    }
}
/// The relay's end of an in-process transport.
pub struct DirectRelay(Arc<Mutex<Lanes>>);
/// The host's end: `take` the relay's events, `deliver` inputs to it.
#[derive(Clone)]
pub struct DirectHost(Arc<Mutex<Lanes>>);
pub fn direct() -> (DirectRelay, DirectHost) {
    let lanes = Arc::new(Mutex::new(Lanes::default()));
    (DirectRelay(lanes.clone()), DirectHost(lanes))
}
fn lock(lanes: &Mutex<Lanes>) -> std::sync::MutexGuard<'_, Lanes> {
    // The lanes stay consistent even if a holder panicked: every update is one push or swap.
    lanes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
impl RelayTransport for DirectRelay {
    fn send(&mut self, event: RelayEvent) -> Result<()> {
        let mut lanes = lock(&self.0);
        match event {
            RelayEvent::State(state) => {
                let at = lanes.read_at.take().unwrap_or_else(std::time::Instant::now);
                (lanes.state, lanes.state_at) = (Some(state), Some(at))
            }
            RelayEvent::RawInput(report) => lanes.raw = Some(report),
            event => {
                ensure!(
                    lanes.reliable.len() < MAX_RELIABLE,
                    "controller events are not being read"
                );
                lanes.reliable.push_back(event);
            }
        }
        Ok(())
    }
    fn recv(&mut self) -> Result<Option<RelayInput>> {
        lock(&self.0).next()
    }
    fn read_at(&mut self, at: Option<std::time::Instant>) {
        lock(&self.0).read_at = at;
    }
    fn settled(&mut self, settled: bool) {
        lock(&self.0).settled = settled;
    }
}
impl DirectHost {
    /// Reliable events in order, then the newest raw report and state.
    pub fn take(&self) -> Vec<RelayEvent> {
        self.take_timed().0
    }
    /// `take`, with when its state was read: the start of the `Input seat` latency.
    pub fn take_timed(&self) -> (Vec<RelayEvent>, Option<std::time::Instant>) {
        let mut lanes = lock(&self.0);
        let mut events: Vec<_> = lanes.reliable.drain(..).collect();
        events.extend(lanes.raw.take().map(RelayEvent::RawInput));
        events.extend(lanes.state.take().map(RelayEvent::State));
        (events, lanes.state_at.take())
    }
    /// Returns false if the input could not be queued.
    pub fn deliver(&self, input: RelayInput) -> bool {
        lock(&self.0).input(input)
    }
    /// The relay has announced every pad present (none waits for its second check).
    pub fn settled(&self) -> bool {
        lock(&self.0).settled
    }
}

/// Where `QuicRelay` puts its output: the connection's reliable stream and its datagrams.
pub trait Wire {
    /// `Arrived` and `Departed`, in order; the attachment protocol frames them.
    fn reliable(&mut self, event: RelayEvent) -> Result<()>;
    fn datagram(&mut self, packet: Bytes) -> Result<()>;
}
/// The relay over a connection: state as `MediaKind::Input` envelopes and raw reports as
/// `MediaKind::HidInput`, framed exactly as the screen client sends them.
pub struct QuicRelay<W> {
    wire: W,
    session: String,
    epoch: u64,
    mtu: usize,
    sequence: u64,
    hid_sequence: u64,
    inputs: Lanes,
}
impl<W: Wire> QuicRelay<W> {
    pub fn new(wire: W, session: &str, epoch: u64, mtu: usize) -> Self {
        Self {
            wire,
            session: session.into(),
            epoch,
            mtu: mtu.min(1200),
            sequence: 0,
            hid_sequence: 0,
            inputs: Lanes::default(),
        }
    }
    /// A reply or feedback the connection's reader received.
    pub fn deliver(&mut self, input: RelayInput) -> bool {
        self.inputs.input(input)
    }
}
impl<W: Wire> RelayTransport for QuicRelay<W> {
    fn send(&mut self, event: RelayEvent) -> Result<()> {
        match event {
            RelayEvent::State(controllers) => {
                let state = InputState {
                    controllers,
                    ..Default::default()
                };
                state.validate()?;
                let bytes = serde_json::to_vec(&InputEnvelope {
                    session_id: self.session.clone(),
                    sequence: self.sequence,
                    state,
                })?;
                ensure!(
                    bytes.len() <= myinput::MAX_INPUT_PACKET_BYTES,
                    "input exceeds packet budget"
                );
                // The attachment's epoch, like raw input: the host's pad lane refuses epoch 0.
                for part in fragment_epoch(
                    MediaKind::Input,
                    self.epoch,
                    self.sequence,
                    &bytes,
                    self.mtu,
                )? {
                    self.wire.datagram(part)?;
                }
                self.sequence = self
                    .sequence
                    .checked_add(1)
                    .context("input sequence exhausted")?;
            }
            RelayEvent::RawInput(report) => {
                myinput::rawhid::validate_raw_input(&report)?;
                let parts = fragment_epoch(
                    MediaKind::HidInput,
                    self.epoch,
                    self.hid_sequence,
                    &report,
                    self.mtu,
                )?;
                for part in parts {
                    self.wire.datagram(part)?;
                }
                self.hid_sequence = self
                    .hid_sequence
                    .checked_add(1)
                    .context("native input sequence exhausted")?;
            }
            event => self.wire.reliable(event)?,
        }
        Ok(())
    }
    fn recv(&mut self) -> Result<Option<RelayInput>> {
        self.inputs.next()
    }
}

#[cfg(test)]
#[path = "relay_tests.rs"]
mod tests;
