//! This host's own controllers in the running game, as `Holder::Host`.
//! The relay (`controller_relay::host`) runs on its own thread outside the game's device view
//! and never opens this session's emulators (`SessionDevices::owns`). Its arrivals take seats
//! in the same allocator as the screen and attached devices; typed feedback goes back to the
//! same pad through the direct adapter. A DualSense that joined may hold the game's one raw
//! lane, planned and fed like an attached device's (`plan_for`, `native_input_for`); its raw
//! output and controller PCM reach the relay through a `DirectOutput`.
use super::*;
use crate::controller_relay::host::HostRelay;
use crate::controller_relay::{DirectHost, RelayEvent, RelayInput};
use std::sync::atomic::AtomicU64;

/// The relay and the handoff its raw lane reads, installed while it holds the lane.
pub struct HostPads {
    relay: HostRelay,
    output: DirectOutput,
}
/// The host relay's raw input is in-process: one fixed epoch, one rising sequence.
const RAW_EPOCH: u64 = 1;
static RAW_SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// Host arrivals reserved under the host lock; `build` makes their devices off it.
pub struct HostArrivals {
    late: LateArrivals,
    /// As the relay numbered them, for its reply.
    arrivals: Vec<ControllerArrival>,
}
pub struct BuiltHostArrivals {
    pub(super) built: BuiltArrivals,
    pub(super) arrivals: Vec<ControllerArrival>,
}
impl HostArrivals {
    pub async fn build(self) -> BuiltHostArrivals {
        BuiltHostArrivals {
            built: self.late.build().await,
            arrivals: self.arrivals,
        }
    }
}

/// The relay's events, applied: state and departures now, arrivals planned (seats reserved)
/// and returned for building. A refused arrival (every seat taken) is never seated, so
/// `reply` answers it with the rest.
pub(crate) fn events(
    controller: &mut Controllers,
    session: &str,
    relay: &DirectHost,
) -> (Vec<HostArrivals>, bool, bool) {
    let (mut planned, mut changed, mut input) = (vec![], false, false);
    let (taken, read_at) = relay.take_timed();
    for event in taken {
        match event {
            RelayEvent::Arrived(arrivals) => {
                // One raw lane per game, and none new once every seat got its device at
                // launch: such an offer is answered now and the relay announces the pad typed.
                let raw_free = controller.raw_holder().is_none() && !controller.reserved();
                let (arrivals, taken): (Vec<_>, Vec<_>) = arrivals
                    .into_iter()
                    .partition(|a| a.raw.is_none() || raw_free);
                if !taken.is_empty() {
                    relay.deliver(RelayInput::NotSeated(taken));
                }
                if arrivals.is_empty() {
                    continue;
                }
                let raw = arrivals.iter().find(|a| a.raw.is_some()).map(|a| a.slot);
                let (pending, _refused) =
                    controller.plan_for(&Holder::Host, session, arrivals.clone(), raw);
                planned.push(HostArrivals {
                    late: LateArrivals {
                        pending,
                        lane: None,
                    },
                    arrivals,
                });
            }
            RelayEvent::Departed { slot, generation } => {
                let _ = controller.depart(&Holder::Host, slot, generation);
                changed = true;
                input = true;
            }
            RelayEvent::State(snapshots) => {
                input = true;
                if let Err(error) = controller.pads(&Holder::Host, &snapshots, read_at) {
                    mygs_library::log::line("host", &format!("host controllers: {error:#}"));
                }
            }
            RelayEvent::RawInput(report) => {
                input = true;
                let frame = MediaFrame {
                    kind: MediaKind::HidInput,
                    epoch: RAW_EPOCH,
                    pts_ns: None,
                    frame_id: RAW_SEQUENCE.fetch_add(1, Ordering::Relaxed),
                    payload: report,
                };
                // A report after its Leave finds no relay: dropped.
                let _ = controller.native_input_for(&Holder::Host, &frame, RAW_EPOCH, None);
            }
        }
    }
    (planned, changed, input)
}

/// The relay's reply: the arrivals seated, with what they play as, and the rest refused.
pub(crate) fn reply(
    relay: &DirectHost,
    arrivals: Vec<ControllerArrival>,
    seated: &[(u8, EmulatorKind)],
) {
    let (yes, no): (Vec<_>, Vec<_>) = arrivals
        .into_iter()
        .partition(|a| seated.iter().any(|(slot, _)| *slot == a.slot));
    if !yes.is_empty() {
        relay.deliver(RelayInput::Seated {
            arrivals: yes,
            emulators: seated.to_vec(),
        });
    }
    if !no.is_empty() {
        relay.deliver(RelayInput::NotSeated(no));
    }
}

impl RunningGame {
    /// Starts this host's relay; a pad joins on a press after Join with controller.
    pub fn start_host_pads(&mut self) {
        let devices = self.controller.devices();
        let root = std::path::Path::new("/");
        let (output, receivers) = DirectOutput::bounded();
        match HostRelay::start(
            move |node| devices.owns(root, node),
            false,
            vec![],
            receivers.raw,
            receivers.pcm,
        ) {
            Ok(relay) => self.host_pads = Some(HostPads { relay, output }),
            Err(error) => {
                mygs_library::log::line("host", &format!("host controllers off: {error:#}"));
            }
        }
    }
    /// Every millisecond: the relay's events. Arrivals come back to `build` off the lock.
    /// A relay that stopped leaves its seats.
    pub fn host_pad_events(&mut self) -> Vec<HostArrivals> {
        let Some(pads) = &self.host_pads else {
            return vec![];
        };
        if !pads.relay.alive() {
            self.host_pads = None;
            let _ = self.controller.leave(&Holder::Host);
            self.set_direct_output(Holder::Host, None);
            return vec![];
        }
        // The raw lane's output and controller PCM follow the relay while it holds the lane.
        let holds = self.controller.raw_holder() == Some(Holder::Host);
        if holds != self.direct.is_some() {
            let output = holds.then(|| pads.output.clone());
            self.set_direct_output(Holder::Host, output);
        }
        let Some(relay) = self
            .host_pads
            .as_ref()
            .map(|pads| pads.relay.host().clone())
        else {
            return vec![];
        };
        // The game instance, like attached pads (`seat_pads`): a screen re-stream renews
        // `session_id` but not the host's own seats.
        let (planned, changed, input) = events(&mut self.controller, &self.instance_id, &relay);
        if changed {
            self.sync_output();
        }
        if input && let Err(error) = self.send_desktop() {
            mygs_library::log::line(
                "host",
                &format!("host controller layout input failed: {error:#}"),
            );
        }
        planned
    }
    /// Seats what was built; the relay hears which pads play.
    pub fn seat_host_pads(&mut self, built: BuiltHostArrivals) {
        let seated = self.seat_pads(built.built);
        let seated = seated.unwrap_or_else(|error| {
            mygs_library::log::line("host", &format!("host controllers refused: {error:#}"));
            vec![]
        });
        if let Some(pads) = &self.host_pads {
            reply(pads.relay.host(), built.arrivals, &seated);
        }
    }
    /// Leave on a host controller's row: its seat is free and its device neutral; the pad
    /// rejoins only by a fresh press after Join with controller.
    pub fn leave_host_pad(&mut self, seat: u8) {
        let Some(found) = self
            .controller
            .seat_record(seat)
            .filter(|s| s.holder == Holder::Host)
        else {
            return;
        };
        let _ = self
            .controller
            .depart(&Holder::Host, found.local, found.generation);
        if let Some(pads) = &self.host_pads {
            pads.relay.host().deliver(RelayInput::Leave {
                slot: found.local,
                generation: found.generation,
            });
        }
        self.sync_output();
    }
    /// Join with controller on this host: its pads join on a press for a while. False
    /// without a relay.
    pub fn join_host_pads(&mut self) -> bool {
        let Some(pads) = &self.host_pads else {
            return false;
        };
        pads.relay.host().deliver(RelayInput::Join)
    }
    pub(super) fn host_feedback(&mut self, slot: u8, generation: u64, feedback: Feedback) {
        if let Some(pads) = &self.host_pads {
            pads.relay
                .host()
                .deliver(RelayInput::Feedback((slot, Some(generation), feedback)));
        }
    }
    pub(super) async fn stop_host_pads(&mut self) {
        if let Some(thread) = self.host_pads.take().and_then(|pads| pads.relay.stop()) {
            let _ = tokio::task::spawn_blocking(move || thread.join()).await;
        }
        let _ = self.controller.leave(&Holder::Host);
        self.direct = None;
    }
}

#[cfg(test)]
#[path = "runtime_host_pads_tests.rs"]
mod tests;
