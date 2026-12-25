//! The screen's side of `Controllers`: its whole snapshots (with the legacy single
//! controller of a client without arrivals), its raw lane and a new screen client.
use super::*;

impl Controllers {
    /// `screen_input` where an untouched legacy single controller takes a seat too.
    #[cfg(test)]
    pub fn snapshot(&mut self, state: &InputState) -> Result<()> {
        self.snapshot_with(state, true, None)
    }
    /// The screen's whole snapshot during play, by its own slot numbers. Attached devices'
    /// seats are never touched; an omitted screen slot is unplugged (legacy semantics). A
    /// screen without a controller sends the legacy single controller untouched: that
    /// takes no seat (it would be a player nobody plays). Once real input gave it a seat,
    /// it keeps it.
    pub fn screen_input(&mut self, state: &InputState, arrived: Option<Instant>) -> Result<()> {
        self.snapshot_with(state, false, arrived)
    }
    fn snapshot_with(
        &mut self,
        state: &InputState,
        idle_takes_seat: bool,
        arrived: Option<Instant>,
    ) -> Result<()> {
        let screen = Holder::Screen;
        let mut snapshots = state.controller_slots()?;
        // The legacy single controller is a client without arrivals.
        let legacy = state.controllers.is_empty();
        if legacy {
            let arrived = |n: u8| self.slots.get(&n).is_some_and(|s| s.identity.is_some());
            let untouched = state.controller == ControllerState::default();
            let skip = match self.seats.find(&screen, 0) {
                // Never the seat one of the screen's arrivals holds.
                Some(held) => arrived(held),
                // A free seat is taken by real input only, when its last controller came
                // with an arrival (it left) or during play (`screen_input`).
                None => {
                    let last_arrived = self.seats.peek(&screen, 0, None).is_some_and(arrived);
                    untouched && (!idle_takes_seat || last_arrived)
                }
            };
            if skip {
                snapshots[0] = None;
            }
        }
        for n in self.seats.held(&screen) {
            let Some(seat) = self.seats.get(n).filter(|s| !s.pending) else {
                continue; // being built: its client withholds it until the reply
            };
            if snapshots[usize::from(seat.local)].is_some() {
                continue;
            }
            if let Some(slot) = self.slots.get_mut(&n) {
                // The relayed pad is never in `controllers[]`: its own input and arrivals govern it.
                if slot.device.raw_lane() {
                    continue;
                }
                if slot.present {
                    slot.neutral_layout();
                    slot.device.release()?; // kept in neutral: the game does not see it vanish
                    slot.present = false;
                }
            }
            self.free_seat(n);
        }
        let plan_kind = self.plan_kind();
        for mut snapshot in snapshots.into_iter().flatten() {
            if let Some(n) = self.seats.find(&screen, snapshot.slot)
                // Only the raw arrival can change the generation on a held raw
                // seat. A delayed typed snapshot must not reserve it again.
                && (self.seats.get(n).is_some_and(|s| s.pending)
                    || self.slots.get(&n).is_some_and(|slot| slot.device.raw_lane()))
            {
                continue;
            }
            // A screen slot with no seat left (attached devices hold the others) is dropped.
            let Ok(reserved) =
                self.seats
                    .reserve(&screen, snapshot.slot, snapshot.generation, None, false)
            else {
                continue;
            };
            self.hand_over(&reserved)?;
            snapshot.slot = reserved.seat;
            let taken_now = reserved.prior.is_none();
            let slot = match self.slots.entry(snapshot.slot) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let made = match (self.make)(plan_kind, snapshot.slot) {
                        Ok(made) => device(&self.haptics, made),
                        Err(error) => {
                            self.seats.restore(reserved);
                            return Err(error);
                        }
                    };
                    entry.insert(Slot {
                        present: true,
                        ..Slot::new(snapshot.generation, made)
                    })
                }
            };
            if legacy && taken_now {
                slot.pad = None;
                slot.identity = None; // the controller that arrived here left
            }
            if !slot.present {
                slot.typed.wake();
            }
            slot.present = true;
            // The raw lane is driven by `native_input`; a typed snapshot for its slot is
            // accepted and not applied.
            if slot.device.raw_lane() {
                continue;
            }
            if slot.generation != snapshot.generation {
                slot.neutral_layout();
                slot.device.release()?;
                let _ = slot.device.typed_feedback()?; // discard outputs belonging to the former attachment
                slot.generation = snapshot.generation;
                slot.typed.wake();
            }
            let profile = Self::layout_for(self.profile.as_ref(), &self.layouts, slot.pad);
            slot.apply_layout(profile, &snapshot.state, Instant::now())?;
            if let Some(arrived) = arrived {
                self.input_latency.record(
                    snapshot.slot,
                    snapshot.generation,
                    arrived,
                    Instant::now(),
                );
            }
            self.uses.entry(snapshot.slot).or_default().active =
                crate::pad_check::moved(&snapshot.state);
        }
        Ok(())
    }
    pub fn native_input(
        &mut self,
        frame: &MediaFrame,
        epoch: u64,
        arrived: Option<Instant>,
    ) -> Result<()> {
        ensure!(
            frame.kind == MediaKind::HidInput && frame.epoch == epoch && epoch != 0,
            "wrong native controller epoch/kind"
        );
        // The screen's raw-lane relay; else a typed one, whose late frames are ignored.
        let n = self
            .slots
            .iter()
            .filter(|(n, slot)| {
                self.seats.screen_side(**n) && matches!(slot.device, Device::Relay(..))
            })
            .min_by_key(|(_, slot)| !slot.device.raw_lane())
            .map(|(&n, _)| n)
            .context("session does not own a native controller")?;
        let slot = self.slots.get_mut(&n).expect("found above");
        let profile = Self::layout_for(self.profile.as_ref(), &self.layouts, slot.pad);
        if let Some((written, moved)) = slot.apply_raw_layout(frame, epoch, profile)? {
            if let Some(arrived) = arrived {
                self.input_latency
                    .record(n, slot.generation, arrived, written);
            }
            self.uses.entry(n).or_default().active = moved;
            // A legacy offer sends no arrival: its first frame after a resume brings it back.
            slot.present = true;
            if self.seats.get(n).is_none() && self.seats.find(&Holder::Screen, n).is_none() {
                self.seats
                    .reserve(&Holder::Screen, n, slot.generation, None, false)?;
            }
        }
        Ok(())
    }
    /// A new screen client numbers its controllers itself: each of the screen's slots is
    /// absent until its arrival, its snapshot, or (the raw lane) its first frame. Devices
    /// stay, neutral. Attached devices' seats are untouched.
    pub fn new_attachment(&mut self) -> Result<()> {
        self.release_screen()?;
        self.reset_screen_input_latency();
        for (n, slot) in &mut self.slots {
            if !self.seats.screen_side(*n) {
                continue;
            }
            slot.present = false;
            if let Device::Relay(raw, _) = &mut slot.device {
                raw.new_attachment()?;
            }
        }
        self.seats.release(&Holder::Screen);
        Ok(())
    }

    pub fn reset_screen_input_latency(&mut self) {
        for &n in self.slots.keys() {
            if self.seats.screen_side(n) {
                self.input_latency.clear(n);
            }
        }
    }
}
