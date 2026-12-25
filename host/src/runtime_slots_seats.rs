//! The holder side of `Controllers`: seats shared by the screen and attached devices
//! (`controller_seats`), their pads, departures, faults and routed feedback.
use super::*;

impl Controllers {
    /// A seat changing holder: its device starts afresh for the new controller, whatever
    /// generation numbers the two holders use.
    pub(super) fn hand_over(&mut self, reserved: &Reserved) -> Result<()> {
        if !reserved.new_holder {
            return Ok(());
        }
        if let Some(slot) = self.slots.get_mut(&reserved.seat) {
            slot.neutral_layout();
            slot.generation = u64::MAX;
            slot.present = false;
            if let Device::Relay(raw, _) = &mut slot.device {
                raw.new_attachment()?; // a new raw epoch and sequence before any reuse
            }
        }
        self.input_latency.clear(reserved.seat);
        Ok(())
    }
    /// Under the host lock: reserves a seat for each of `holder`'s arrivals before anything
    /// is built, so simultaneous arrivals get distinct seats, and says what each needs. Only
    /// the arrival in local slot `raw` keeps its raw offer. A refused arrival is returned with
    /// its local slot and why; the others go on.
    pub fn plan_for(
        &mut self,
        holder: &Holder,
        session: &str,
        arrivals: Vec<ControllerArrival>,
        raw: Option<u8>,
    ) -> (Pending, Vec<(u8, anyhow::Error)>) {
        let mut pending = Pending {
            session: session.to_owned(),
            make: self.make.clone(),
            relays: self.relays.clone(),
            devices: self.devices.clone(),
            holder: holder.clone(),
            wanted: vec![],
            reserved: vec![],
        };
        let mut refused = vec![];
        for mut arrival in arrivals {
            let (local, generation) = (arrival.slot, arrival.generation);
            if Some(local) != raw {
                arrival.raw = None;
            }
            let reserved = arrival.validate().and_then(|()| {
                self.seats
                    .reserve(holder, local, generation, Some(&arrival.identity), true)
            });
            let reserved = match reserved {
                Ok(reserved) => reserved,
                Err(error) => {
                    refused.push((local, error));
                    continue;
                }
            };
            arrival.slot = reserved.seat;
            if let Holder::Attached { device, .. } = holder {
                arrival.identity = scoped(device, &arrival.identity);
            }
            match self.hand_over(&reserved).and_then(|()| self.want(arrival)) {
                Ok(wanted) => {
                    pending.wanted.push(wanted);
                    pending.reserved.push((local, generation, reserved));
                }
                Err(error) => {
                    self.seats.restore(reserved);
                    refused.push((local, error));
                }
            }
        }
        (pending, refused)
    }
    /// One arrival, numbered by seat: what it needs.
    fn want(
        &self,
        mut arrival: ControllerArrival,
    ) -> Result<(ControllerArrival, Option<EmulatorKind>, bool)> {
        if arrival
            .raw
            .as_ref()
            .is_some_and(|offer| self.raw_refused(offer))
        {
            arrival.raw = None;
        }
        if arrival.raw.is_some() && self.lane_change(&arrival, raw_pad(&arrival)).is_some() {
            self.admit(&arrival)?;
            return Ok((arrival, None, false)); // back on the cable: the device exists
        }
        if self.reserved {
            // A new raw relay would be a controller the game sees arrive: typed instead.
            arrival.raw = None;
        }
        if arrival.raw.is_some() {
            self.admit(&arrival)?;
            self.raw_free(arrival.slot)?;
            return Ok((arrival, None, true));
        }
        let kind = self.needs_at(&arrival)?;
        Ok((arrival, kind, false))
    }
    /// Gives back the seats a plan reserved; nothing was seated.
    pub fn abandon(&mut self, pending: Pending) {
        for (_, _, reserved) in pending.reserved.into_iter().rev() {
            if self.seats.building(&reserved) {
                self.seats.restore(reserved);
            }
        }
    }
    /// Raw input of an attached device: only into the relay on one of its own seats, with
    /// its attachment's epoch. Checked before anything reaches the kernel.
    pub fn native_input_for(
        &mut self,
        holder: &Holder,
        frame: &MediaFrame,
        epoch: u64,
        arrived: Option<Instant>,
    ) -> Result<()> {
        ensure!(
            frame.kind == MediaKind::HidInput && frame.epoch == epoch && epoch != 0,
            "wrong native controller epoch/kind"
        );
        let n = self
            .seats
            .held(holder)
            .into_iter()
            .filter(|&n| self.seats.get(n).is_some_and(|s| !s.pending))
            .find(|n| self.slots.get(n).is_some_and(|slot| slot.device.raw_lane()))
            .context("this device holds no raw controller")?;
        let slot = self.slots.get_mut(&n).expect("found above");
        let profile = Self::layout_for(self.profile.as_ref(), &self.layouts, slot.pad);
        if let Some((written, moved)) = slot.apply_raw_layout(frame, epoch, profile)? {
            if let Some(arrived) = arrived {
                self.input_latency
                    .record(n, slot.generation, arrived, written);
            }
            self.uses.entry(n).or_default().active = moved;
        }
        Ok(())
    }
    /// An attached device's whole pad state, by its own slot numbers. Only its seated pads
    /// play: an unknown slot or another generation is ignored (no pad without its arrival),
    /// an omitted pad is neutral and keeps its seat. A failure neutralizes this holder only.
    pub fn pads(
        &mut self,
        holder: &Holder,
        snapshots: &[ControllerSnapshot],
        arrived: Option<Instant>,
    ) -> Result<()> {
        let applied = self.apply_pads(holder, snapshots, arrived);
        if applied.is_err() {
            let _ = self.neutralize(holder);
        }
        applied
    }
    fn apply_pads(
        &mut self,
        holder: &Holder,
        snapshots: &[ControllerSnapshot],
        arrived: Option<Instant>,
    ) -> Result<()> {
        for n in self.seats.held(holder) {
            let Some(seat) = self.seats.get(n).filter(|s| !s.pending) else {
                continue;
            };
            let Some(slot) = self
                .slots
                .get_mut(&n)
                .filter(|s| s.generation == seat.generation)
            else {
                continue;
            };
            if slot.device.raw_lane() {
                continue; // driven by its raw input
            }
            let snapshot = snapshots
                .iter()
                .find(|s| s.slot == seat.local && s.generation == seat.generation);
            match snapshot {
                Some(snapshot) => {
                    if !slot.present {
                        slot.typed.wake();
                        slot.present = true;
                    }
                    let profile = Self::layout_for(self.profile.as_ref(), &self.layouts, slot.pad);
                    slot.apply_layout(profile, &snapshot.state, Instant::now())?;
                    if let Some(arrived) = arrived {
                        self.input_latency
                            .record(n, seat.generation, arrived, Instant::now());
                    }
                    self.uses.entry(n).or_default().active =
                        crate::pad_check::moved(&snapshot.state);
                }
                None if slot.present => {
                    slot.neutral_layout();
                    slot.present = false;
                    self.uses.remove(&n);
                    slot.device.release()?;
                }
                None => {}
            }
        }
        Ok(())
    }
    /// Releases what `holder`'s pads hold (a lost snapshot); they keep their seats.
    pub fn neutralize(&mut self, holder: &Holder) -> Result<()> {
        let mut result = Ok(());
        for n in self.seats.held(holder) {
            self.uses.remove(&n);
            if let Some(slot) = self.slots.get_mut(&n) {
                slot.neutral_layout();
                result = result.and(slot.device.release());
            }
        }
        result
    }
    /// A confirmed departure of `holder`'s pad: its seat is free, its device neutral. A
    /// departure of an older generation (the slot was reused since) changes nothing.
    pub fn depart(&mut self, holder: &Holder, local: u8, generation: u64) -> Result<()> {
        match self.seats.depart(holder, local, generation) {
            Some(n) => self.vacate(n),
            None => Ok(()),
        }
    }
    /// `holder` left: every seat it held is free, the devices neutral.
    pub fn leave(&mut self, holder: &Holder) -> Result<()> {
        let mut result = Ok(());
        for n in self.seats.release(holder) {
            result = result.and(self.vacate(n));
        }
        result
    }
    /// A freed seat's device is neutral and fed typed: the session's one raw lane is free
    /// for a DualSense arriving on any seat.
    fn vacate(&mut self, n: u8) -> Result<()> {
        self.input_latency.clear(n);
        self.uses.remove(&n);
        let Some(slot) = self.slots.get_mut(&n) else {
            return Ok(());
        };
        slot.neutral_layout();
        let released = match std::mem::take(&mut slot.present) {
            true => slot.device.release(),
            false => Ok(()),
        };
        if slot.device.raw_lane() {
            slot.feed(false, &self.haptics);
        }
        released
    }
    /// A device that failed: dropped (the game sees it unplugged) and its seat freed; the
    /// other pads, the screen and the game go on. The next arrival builds a new one.
    pub fn fault(&mut self, n: u8) {
        self.slots.remove(&n);
        self.uses.remove(&n);
        self.free_seat(n);
    }
    /// Seated players for the roster: seat, holder and the kind the game sees. A seat still
    /// being built is not listed.
    pub fn players(&self) -> Vec<(u8, Holder, EmulatorKind)> {
        self.slots
            .iter()
            .filter_map(|(&n, slot)| {
                let seat = self.seats.get(n).filter(|s| !s.pending)?;
                Some((n, seat.holder.clone(), slot.device.kind()))
            })
            .collect()
    }
    /// The seats `holder` holds.
    #[cfg(test)]
    pub fn seats_of(&self, holder: &Holder) -> Vec<u8> {
        self.seats.held(holder)
    }
    /// Who holds seat `n`, with their own number and generation for it.
    pub fn seat_record(&self, n: u8) -> Option<crate::controller_seats::Seat> {
        self.seats.get(n).cloned()
    }
    /// The holder of seat `n` (for logging a fault).
    pub fn holder(&self, n: u8) -> Option<Holder> {
        self.seats.get(n).map(|s| s.holder.clone())
    }
    /// Releases the screen's controllers (and unheld devices); attached devices play on.
    pub fn release_screen(&mut self) -> Result<()> {
        let mut result = Ok(());
        for (n, slot) in &mut self.slots {
            if self.seats.screen_side(*n) {
                self.uses.remove(n);
                slot.neutral_layout();
                result = result.and(slot.device.release());
                self.carried.insert(*n);
                self.carried_pads.extend(slot.identity.clone());
            }
        }
        result
    }
    /// Rewrites the seat file when a seat gained, lost or changed its device. `offset`: the
    /// players before the first seat (the host's own pads in local play).
    pub fn sync_seat_file(&mut self, offset: u8, now: Instant) {
        if let Some(file) = &mut self.seat_file {
            file.sync(
                self.slots.iter().filter_map(|(&n, slot)| {
                    Some((
                        n.saturating_add(offset),
                        slot.device.phys()?,
                        slot.device.kind(),
                    ))
                }),
                now,
            );
        }
    }
    /// Each seat with a device the seat file can name: (seat + `offset`, phys, kind).
    pub fn seat_entries(&self, offset: u8) -> Vec<(u8, String, EmulatorKind)> {
        self.slots
            .iter()
            .filter_map(|(&n, slot)| {
                Some((
                    n.saturating_add(offset),
                    slot.device.phys()?.to_owned(),
                    slot.device.kind(),
                ))
            })
            .collect()
    }
    /// `sync_seat_file` for a device's take-over of a taken-over local game: the host's own
    /// seats (`prefix`, from `LocalPads::host_seat_entries`) first, this session's after them.
    pub fn sync_seat_file_after(&mut self, prefix: &[(u8, String, EmulatorKind)], now: Instant) {
        if self.seat_file.is_none() {
            return;
        }
        let offset = prefix.iter().map(|(slot, ..)| slot + 1).max().unwrap_or(0);
        let own = self.seat_entries(offset);
        if let Some(file) = &mut self.seat_file {
            let seats = prefix.iter().chain(&own);
            file.sync(
                seats.map(|(slot, phys, kind)| (*slot, phys.as_str(), *kind)),
                now,
            );
        }
    }
    /// A take-over's session writes the local game's seat file (`session`: its instance id),
    /// but only once it is handed the path (`own_seat_file`).
    pub fn follow_seat_file(&mut self, session: &str) {
        self.seat_file = crate::steam_input_seats::session_seat_file(session).map(|path| {
            let mut writer = crate::steam_input_seats::SeatWriter::new(path);
            writer.stand_down();
            writer
        });
    }
    /// The session's game, by library id: a Steam Input marker at its end is recorded in
    /// `learned`, the host's Learned file (`SeatWriter::learn_into`).
    pub fn learn_steam_input(&mut self, learned: std::path::PathBuf, game: &str) {
        if let Some(file) = &mut self.seat_file {
            file.learn_into(learned, game.to_owned());
        }
    }
    /// Hands the seat file over: one writer owns it at a time (`SeatWriter::stand_down`).
    pub fn own_seat_file(&mut self, owned: bool) {
        if let Some(file) = &mut self.seat_file {
            match owned {
                true => file.resume(),
                false => file.stand_down(),
            }
        }
    }
    #[cfg(test)]
    pub fn set_seat_file(&mut self, path: std::path::PathBuf) {
        self.seat_file = Some(crate::steam_input_seats::SeatWriter::new(path));
    }
    /// `poll_tagged_feedback` for every holder: each present seat's feedback addressed to its
    /// holder's own slot and generation, and each device that failed (to `fault`).
    #[allow(clippy::type_complexity)]
    pub fn poll_routed(
        &mut self,
        now: Instant,
    ) -> (Vec<(Holder, u8, u64, Feedback)>, Vec<(u8, anyhow::Error)>) {
        let (mut out, mut faults) = (vec![], vec![]);
        for (&n, slot) in &mut self.slots {
            let feedback = match &mut slot.device {
                Device::Relay(raw, None) => raw.poll_feedback(now),
                device => device
                    .typed_feedback()
                    .map(|fresh| slot.typed.step(fresh, slot.present, now)),
            };
            let feedback = match feedback {
                Ok(feedback) => feedback,
                Err(error) => {
                    faults.push((n, error));
                    continue;
                }
            };
            if feedback.iter().any(crate::pad_check::from_game) {
                self.uses.entry(n).or_default().fed_back = true;
            }
            // A seat nobody holds, or an older generation's feedback, reaches nobody.
            let Some(seat) = self
                .seats
                .get(n)
                .filter(|s| slot.present && s.generation == slot.generation)
            else {
                continue;
            };
            if slot.renew_layout_motion(self.profile.as_ref(), &self.layouts, now) {
                out.push((
                    seat.holder.clone(),
                    seat.local,
                    seat.generation,
                    Feedback::LayoutMotion,
                ));
            }
            // A client that sends no arrivals never asked for more than rumble.
            let asked =
                |f: &Feedback| slot.identity.is_some() || matches!(f, Feedback::Rumble { .. });
            out.extend(
                feedback
                    .into_iter()
                    .filter(asked)
                    .map(|f| (seat.holder.clone(), seat.local, seat.generation, f)),
            );
        }
        (out, faults)
    }
}

/// A seat's device leaving one game's controllers for another's (`hand_off`, `carry_in`).
pub struct CarriedSeat(Slot);

impl Controllers {
    /// `device`'s seats, of any attachment, leave with their devices, each keyed by the
    /// device's own number for it: the game sees no unplug when they are carried in.
    pub fn hand_off(&mut self, device: &str) -> Vec<(u8, CarriedSeat)> {
        let mut carried = vec![];
        for n in 0..MAX_CONTROLLER_SLOTS as u8 {
            let Some(local) = self
                .seats
                .get(n)
                .filter(|s| matches!(&s.holder, Holder::Attached { device: d, .. } if d == device))
                .map(|s| s.local)
            else {
                continue;
            };
            self.uses.remove(&n);
            self.free_seat(n);
            let Some(mut slot) = self.slots.remove(&n) else {
                continue;
            };
            slot.neutral_layout();
            if let Err(error) = slot.device.release() {
                mygs_library::log::line(
                    "host",
                    &format!("handed off controller {n} kept its state: {error:#}"),
                );
            }
            if slot.device.raw_lane() {
                slot.feed(false, &self.haptics);
            }
            // As a seat changing holder: the next pad there starts afresh on the same device.
            slot.generation = u64::MAX;
            slot.present = false;
            carried.push((local, CarriedSeat(slot)));
        }
        carried
    }
    /// Seats handed off by another game's controllers, unheld and carried (`keeps_carried`):
    /// each at its own number when free, else the first free seat. A device the game may
    /// not be shown is dropped.
    pub fn carry_in(&mut self, seats: Vec<(u8, CarriedSeat)>) {
        for (local, CarriedSeat(mut slot)) in seats {
            let free = |n: &u8| self.seats.get(*n).is_none() && !self.slots.contains_key(n);
            let Some(n) = Some(local)
                .filter(|&n| usize::from(n) < self.seats.limit())
                .filter(free)
                .or_else(|| (0..self.seats.limit() as u8).find(free))
            else {
                continue;
            };
            let shown = match slot.device {
                Device::Emulator(e) => show_emulator(&self.devices, e).map(Device::Emulator),
                Device::Relay(r, feed) => {
                    show_relay(&self.devices, r).map(|r| Device::Relay(r, feed))
                }
            };
            match shown {
                Ok(device) => slot.device = device,
                Err(error) => {
                    mygs_library::log::line(
                        "host",
                        &format!("carried controller {n} not shown to the game: {error:#}"),
                    );
                    continue;
                }
            }
            self.slots.insert(n, slot);
            self.carried.insert(n);
        }
    }
}
