//! Up to four player seats per game, each with its own device (`device`). Arrivals are
//! planned, built and seated (`build`); the screen (`screen`), attached devices and this
//! host (`seats`) feed them; two players can swap (`swap`).
use super::controller::NativeController;
use crate::controller_seats::{Holder, Reserved, Seats};
use crate::input_latency::InputLatency;
use crate::stream_controller_devices::{Grant, SessionDevices};
use anyhow::{Context, Result, ensure};
use mss_transport::{MediaFrame, MediaKind};
use myinput::mapping::{Missing, Profile, Substitutes};
use myinput::output::emulator_for;
use myinput::virtual_dualsense::{HapticLevel, TypedDualSense, create_device, emulator_identity};
use myinput::virtual_dualshock4::VirtualDualShock4;
use myinput::virtual_switch_pro::VirtualSwitchPro;
use myinput::virtual_xbox::VirtualXbox;
use myinput::{
    ArrivalCapabilities, ControllerArrival, ControllerCapabilities, ControllerSnapshot,
    ControllerState, ControllerType, EmulatorKind, Feedback, InputState, LinuxInjector,
    MAX_CONTROLLER_SLOTS,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

const FULL: &str = crate::controller_seats::FULL;

pub struct Controllers {
    slots: BTreeMap<u8, Slot>,
    pub(super) input_latency: InputLatency,
    plan: Vec<String>,
    make: MakeEmulator,
    /// The extension profile, when present, wins for every seat.
    profile: Option<Profile>,
    layouts: crate::controller_layouts::Active,
    /// The game's controller type (`input.virtual_pad`); None is Automatic.
    virtual_pad: Option<EmulatorKind>,
    /// The pad kinds the game accepts, in order; empty when any works.
    supported: Vec<EmulatorKind>,
    /// Fixed button substitutions for pads that lack a button (`input.pad_substitutions`).
    substitutions: bool,
    /// Present when the plan gives every slot a DualSense: motion and HD haptics are offered.
    haptics: Option<Arc<HapticLevel>>,
    /// Relays built in this session, so each gets its own names and address on the host.
    relays: Arc<std::sync::atomic::AtomicU8>,
    /// What a streamed game may see: every device built here is authorized while it lives.
    devices: SessionDevices,
    /// Which source holds each slot (seat): the screen numbers its own pads, attached devices
    /// theirs; `slots` is keyed by seat and every holder entry point translates. Boxed: the
    /// launch future holding `Controllers` is near the test threads' 2 MB stack.
    seats: Box<Seats>,
    /// Every seat got its device before the game started (`reserve_seats`): later arrivals
    /// reuse those devices, whatever their kind, and never add one the game would see.
    reserved: bool,
    /// What each seat's pad did lately, for the check of an ignored pad (`pad_check`).
    uses: BTreeMap<u8, Use>,
    /// Screen seats whose device outlived the screen that held them (`release_screen`: a
    /// switch, a hand-over or a reconnect). The next pad seated there keeps the device and
    /// its kind unless the game's controller type or list asks for another: a game misses a
    /// pad that is unplugged and replugged mid-game.
    carried: std::collections::BTreeSet<u8>,
    /// The pads that held the carried seats: one coming back (a resume with its pads in
    /// another order) follows its controller as before.
    carried_pads: std::collections::BTreeSet<String>,
    /// The seat file a Steam game's shim reads (`steam_input_seats`); None in tests.
    seat_file: Option<crate::steam_input_seats::SeatWriter>,
}
/// A seat's last state was not neutral; the game sent it rumble or triggers since the
/// last `pad_uses`.
#[derive(Clone, Copy, Default)]
struct Use {
    active: bool,
    fed_back: bool,
}
impl Controllers {
    /// No seat has a virtual device.
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
    pub fn new(_session: &str, plan: Vec<String>, make: MakeEmulator) -> Self {
        Self {
            slots: BTreeMap::new(),
            input_latency: InputLatency::default(),
            plan,
            make,
            profile: None,
            layouts: Default::default(),
            virtual_pad: None,
            supported: Vec::new(),
            substitutions: true,
            haptics: None,
            relays: Arc::default(),
            devices: SessionDevices::default(),
            seats: Box::default(),
            reserved: false,
            uses: BTreeMap::new(),
            carried: Default::default(),
            carried_pads: Default::default(),
            seat_file: None,
        }
    }
    pub fn log_input_latency(&mut self, now: Instant, offset: u8) {
        self.input_latency.log_if_due(now, "host", "seat", offset);
    }
    /// The local takeover latency gate: the host's own seats are named
    /// `local takeover seat <n> <family>`, the rest `seat <n>`.
    pub fn log_takeover_latency(&mut self, now: Instant) {
        if !self.input_latency.due(now) {
            return;
        }
        let host: BTreeMap<u8, EmulatorKind> = self
            .players()
            .into_iter()
            .filter(|(_, holder, _)| *holder == Holder::Host)
            .map(|(n, _, kind)| (n, kind))
            .collect();
        self.input_latency
            .log_named_if_due(now, "host", 0, |seat| match host.get(&seat) {
                Some(kind) => (
                    "local takeover seat".to_owned(),
                    format!(
                        " {}",
                        serde_json::to_value(kind)
                            .ok()
                            .and_then(|v| v.as_str().map(str::to_owned))
                            .unwrap_or_default()
                    ),
                ),
                None => ("seat".to_owned(), String::new()),
            });
    }

    fn free_seat(&mut self, seat: u8) {
        self.seats.free(seat);
        self.input_latency.clear(seat);
    }
    /// For a game that numbers only the controllers present at its start
    /// (`startup_pads`): every seat without a device gets an idle Xbox emulator now, before
    /// the game starts. Called once, after the launch's own controllers are seated.
    pub fn reserve_seats(&mut self) -> Result<()> {
        for n in 0..self.seats.limit() as u8 {
            if self.slots.contains_key(&n) {
                continue;
            }
            let device = (self.make)(self.reserved_kind(), n)?;
            self.slots.insert(n, Slot::new(0, Device::Emulator(device)));
        }
        self.reserved = true;
        Ok(())
    }
    /// A launch without any controller: seat 0 gets the plan's emulator now, so the game
    /// has a controller at its start, but nobody holds the seat. The first controller that
    /// arrives, from any device, plays on it.
    pub fn placeholder(&mut self) -> Result<()> {
        if !self.slots.contains_key(&0) {
            let made = (self.make)(self.plan_kind(), 0)?;
            self.slots
                .insert(0, Slot::new(0, device(&self.haptics, made)));
        }
        Ok(())
    }
    /// Every seat's device was made at launch (`reserve_seats`).
    pub fn reserved(&self) -> bool {
        self.reserved
    }
    /// No new raw relay may arrive: the screen holds the raw lane, or the seats were
    /// reserved at launch (a joining raw pad would be a controller the game sees arrive).
    pub fn raw_held(&self) -> bool {
        self.raw_identity().is_some() || self.reserved
    }
    /// The session's allow list, which the game's device view attaches to.
    pub fn devices(&self) -> SessionDevices {
        self.devices.clone()
    }
    /// A raw relay built outside `Pending::build` (a legacy offer), authorized like the rest.
    pub fn show_relay(&self, relay: Box<dyn Relay>) -> Result<Box<dyn Relay>> {
        show_relay(&self.devices, relay)
    }
    /// The real devices: a virtual DualSense, Xbox pad or uinput pad per slot.
    pub fn for_session(
        session: &str,
        plan: Vec<String>,
        virtual_pad: Option<EmulatorKind>,
        supported: Vec<EmulatorKind>,
    ) -> Self {
        Self::for_session_with(
            session,
            plan,
            virtual_pad,
            supported,
            SessionDevices::default(),
        )
    }
    /// `for_session` with its emulators shown in `devices`: a device taking over a local
    /// takeover's game uses the game's own allow list.
    pub fn for_session_with(
        session: &str,
        plan: Vec<String>,
        virtual_pad: Option<EmulatorKind>,
        supported: Vec<EmulatorKind>,
        devices: SessionDevices,
    ) -> Self {
        // ponytail: one level for every DualSense; a game only plays haptics when a single
        // wired DualSense is present, so a second slot never receives any.
        let level = Arc::new(HapticLevel::default());
        let edge_haptics = level.clone();
        let owned = session.to_owned();
        // Counts creations, not slots: a replaced device briefly coexists with its successor.
        let counter = std::sync::atomic::AtomicU8::new(0);
        let shown = devices.clone();
        let make: MakeEmulator = Arc::new(move |kind, _slot| {
            let index = counter
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                .wrapping_add(1);
            show_emulator(
                &shown,
                match kind {
                    EmulatorKind::Dualsense => {
                        let (unique, mac) = emulator_identity(&owned, index);
                        let pad = create_device(unique, mac)?;
                        Box::new(KeptDualSense(Some(NativeController::kept(pad))))
                    }
                    EmulatorKind::DualsenseEdge => {
                        let (unique, mac) = emulator_identity(&owned, index);
                        Box::new(TypedEdge::create(unique, mac, edge_haptics.clone())?)
                    }
                    EmulatorKind::Dualshock4 => {
                        let (unique, mac) = emulator_identity(&owned, index);
                        Box::new(VirtualDualShock4::create(unique, mac)?)
                    }
                    EmulatorKind::SwitchPro => {
                        let (unique, mac) = emulator_identity(&owned, index);
                        Box::new(VirtualSwitchPro::create(unique, mac)?)
                    }
                    EmulatorKind::Xbox => Box::new(VirtualXbox::create(owned.clone(), index)?),
                    EmulatorKind::Plain => Box::new(LinuxInjector::new()?),
                    EmulatorKind::Xbox360 => Box::new(LinuxInjector::xbox_360()?),
                },
            )
        });
        let mut controllers = Self::new(session, plan, make);
        controllers.devices = devices;
        controllers.seat_file = crate::steam_input_seats::session_seat_file(session)
            .map(crate::steam_input_seats::SeatWriter::new);
        controllers.virtual_pad = virtual_pad;
        controllers.supported = supported;
        if controllers.plan_kind() == EmulatorKind::Dualsense {
            controllers.haptics = Some(level);
        }
        controllers
    }
    /// The emulator of a slot whose client sent no arrival. A plan the resolver rejected
    /// never reaches a session; like `SessionPlan::virtual_dualsense`, it means Plain.
    /// The game's controller type, or Automatic through the game's list, gives this raw
    /// offer's pad another kind: it plays typed.
    pub fn raw_refused(&self, offer: &myinput::DualSenseHidOffer) -> bool {
        myinput::raw_family::raw_refused(&self.plan, self.virtual_pad, &self.supported, offer)
    }
    fn plan_kind(&self) -> EmulatorKind {
        emulator_for(
            &self.plan,
            self.virtual_pad,
            &self.supported,
            ControllerType::Generic,
            false,
        )
        .unwrap_or(EmulatorKind::Plain)
    }
    /// What a seat made before any pad arrived gets (`reserve_seats`): what an Xbox pad would
    /// get (`emulator_for`: the game's type, the emulator's plan, the game's list).
    fn reserved_kind(&self) -> EmulatorKind {
        emulator_for(
            &self.plan,
            self.virtual_pad,
            &self.supported,
            ControllerType::Xbox,
            false,
        )
        .unwrap_or(EmulatorKind::Xbox)
    }
    /// Refuses an arrival that cannot take its slot.
    fn admit(&self, arrival: &ControllerArrival) -> Result<()> {
        let mine = |slot: &Slot| slot.identity.as_deref() == Some(arrival.identity.as_str());
        ensure!(usize::from(arrival.slot) < MAX_CONTROLLER_SLOTS, FULL);
        ensure!(
            !self
                .slots
                .iter()
                .any(|(n, slot)| *n != arrival.slot && slot.present && mine(slot)),
            "controller already playing"
        );
        // A slot without identity belongs to a client that sends no arrivals: claimable.
        let taken = |slot: &Slot| {
            slot.present && slot.identity.is_some() && !mine(slot) && !slot.device.idle()
        };
        ensure!(
            !(self.slots.len() >= MAX_CONTROLLER_SLOTS && self.slots.values().all(taken)),
            FULL
        );
        if let Some(slot) = self.slots.get(&arrival.slot) {
            ensure!(!taken(slot), "slot in use");
        }
        Ok(())
    }
    fn raw_free(&self, slot: u8) -> Result<()> {
        ensure!(
            self.slots
                .iter()
                .all(|(n, s)| *n == slot || !s.device.raw_lane()),
            "one raw controller per session"
        );
        Ok(())
    }
    /// The number of the next relay this session builds.
    pub fn next_relay(&self) -> u8 {
        // shortcut: wraps after 255 relays in one session; a reused number collides only
        // with a relay still alive, which a session never keeps that many of.
        next_relay(&self.relays)
    }
    /// The slot whose relay belongs to this controller; for a raw arrival also an absent
    /// slot whose relay was built for it, held by a controller that left.
    fn relay_slot(&self, arrival: &ControllerArrival, to_raw: bool) -> Option<u8> {
        let who = Some(arrival.identity.as_str());
        let relays = || {
            // Only a relay built for a controller follows it; a session DualSense stays
            // on its seat.
            self.slots.iter().filter(|(_, slot)| {
                matches!(slot.device, Device::Relay(..)) && slot.origin.is_some()
            })
        };
        relays()
            .find(|(_, slot)| slot.identity.as_deref() == who)
            .or_else(|| {
                relays().find(|(_, slot)| to_raw && !slot.present && slot.origin.as_deref() == who)
            })
            .map(|(&n, _)| n)
    }
    /// Some(to_raw) when a slot holds this controller's relay: it keeps its device and
    /// plays on the lane `to_raw` names. A replug or a resumed client on the raw lane too:
    /// rebuilding the device would show the game an unplug and lose its output state. A
    /// resumed client may number it differently: `arrive` moves the relay to its new slot.
    /// Any controller taking a seat whose device takes raw reports keeps that device: fed
    /// typed when the game gets a DualSense (or every seat was reserved), fed raw
    /// when it brings a raw offer and the session's one raw lane is free. An Edge also
    /// keeps a relay built for another controller so that controller can reclaim it. A raw offer that
    /// cannot have the lane is no lane change: it is refused and its controller comes
    /// again typed.
    /// `raw`: the vendor and product of the raw pad, None for a typed arrival.
    fn lane_change(&self, arrival: &ControllerArrival, raw: Option<(u16, u16)>) -> Option<bool> {
        let to_raw = raw.is_some();
        // A raw pad feeds only a device of its own family; typed state only a DualSense.
        let fits = |device: &Device| match raw {
            Some((vendor, product)) => device.takes_raw_from(vendor, product),
            None => device.takes_typed(false),
        };
        if let Some(own) = self.relay_slot(arrival, to_raw) {
            let device = &self.slots[&own].device;
            if !(fits(device) || !to_raw && device.takes_typed(true)) {
                return None;
            }
            // Its own relay too goes raw only while the session's one raw lane is free.
            return (!to_raw || self.raw_free(own).is_ok()).then_some(to_raw);
        }
        let slot = self.slots.get(&arrival.slot)?;
        if !matches!(slot.device, Device::Relay(..)) || !fits(&slot.device) {
            return None;
        }
        if to_raw {
            // Reserved seats play typed, as before (`want`).
            return (!self.reserved && self.raw_free(arrival.slot).is_ok()).then_some(true);
        }
        let keep_relay = match emulator_for(
            &self.plan,
            self.virtual_pad,
            &self.supported,
            arrival.kind,
            arrival.capabilities.motion,
        ) {
            Ok(EmulatorKind::Dualsense) => true,
            Ok(EmulatorKind::DualsenseEdge) => slot
                .origin
                .as_deref()
                .is_some_and(|origin| origin != arrival.identity.as_str()),
            _ => false,
        } || self.keeps_carried(arrival, slot.device.kind());
        (keep_relay || self.reserved).then_some(false)
    }
    /// The screen's arrival: the emulator the caller must build before `arrive`, or None when
    /// the seat's device fits.
    #[cfg(test)]
    pub fn needs(&self, arrival: &ControllerArrival) -> Result<Option<EmulatorKind>> {
        let seat = self
            .seats
            .peek(&Holder::Screen, arrival.slot, None)
            .context(FULL)?;
        self.needs_at(&ControllerArrival {
            slot: seat,
            ..arrival.clone()
        })
    }
    /// `needs` for an arrival already numbered by seat.
    fn needs_at(&self, arrival: &ControllerArrival) -> Result<Option<EmulatorKind>> {
        self.admit(arrival)?;
        if self.lane_change(arrival, raw_pad(arrival)).is_some() {
            return Ok(None);
        }
        let kind = emulator_for(
            &self.plan,
            self.virtual_pad,
            &self.supported,
            arrival.kind,
            arrival.capabilities.motion,
        )?;
        Ok(match self.slots.get(&arrival.slot) {
            // Reserved seats keep the device the game numbered at its start.
            Some(Slot {
                device: Device::Emulator(e),
                ..
            }) if e.requested_kind() == kind
                || self.reserved
                || self.keeps_carried(arrival, e.requested_kind()) =>
            {
                None
            }
            _ => Some(kind),
        })
    }
    /// Seats one of the screen's controllers. Never builds a device: `emulator` comes from
    /// `needs`, `raw` is the raw lane's relay. Returns the kind the game sees.
    pub fn arrive(
        &mut self,
        mut arrival: ControllerArrival,
        emulator: Option<Box<dyn Emulator>>,
        raw: Option<Box<dyn Relay>>,
    ) -> Result<EmulatorKind> {
        let reserved = self.seats.reserve(
            &Holder::Screen,
            arrival.slot,
            arrival.generation,
            None,
            false,
        )?;
        arrival.slot = reserved.seat;
        self.hand_over(&reserved)?;
        let seat = reserved.seat;
        match self.arrive_at(arrival, emulator, raw) {
            Ok(kind) => {
                self.seats.seated(seat);
                Ok(kind)
            }
            Err(error) => {
                self.seats.restore(reserved);
                Err(error)
            }
        }
    }
    /// `arrive` for an arrival already numbered by seat.
    fn arrive_at(
        &mut self,
        arrival: ControllerArrival,
        emulator: Option<Box<dyn Emulator>>,
        raw: Option<Box<dyn Relay>>,
    ) -> Result<EmulatorKind> {
        let lane = self.lane_change(
            &arrival,
            raw.as_ref().map(|r| r.identity()).or(raw_pad(&arrival)),
        );
        let mut origin = None;
        let device = if lane.is_some() {
            self.admit(&arrival)?;
            // The relay moves to the arrival's slot; that slot's device, if any, takes its place.
            let to_raw = lane == Some(true);
            if let Some(from) = self
                .relay_slot(&arrival, to_raw)
                .filter(|&n| n != arrival.slot)
            {
                let relay = self.slots.remove(&from).expect("relay_slot names a slot");
                if let Some(other) = self.slots.insert(arrival.slot, relay) {
                    self.slots.insert(from, other);
                }
                self.input_latency.clear(from);
                self.input_latency.clear(arrival.slot);
            }
            None // a relay built anyway is dropped: the game keeps the one it has
        } else if let Some(raw) = raw {
            self.admit(&arrival)?;
            self.raw_free(arrival.slot)?;
            origin = Some(arrival.identity.clone());
            Some(Device::Relay(raw, None))
        } else if let Some(kind) = self.needs_at(&arrival)? {
            let emulator = emulator.context("controller emulator missing")?;
            ensure!(
                emulator.requested_kind() == kind,
                "controller emulator kind mismatch"
            );
            Some(device(&self.haptics, emulator))
        } else {
            None
        };
        // Release while the slot is still in the map, so a failure keeps it and its device.
        if let Some(old) = self.slots.get_mut(&arrival.slot) {
            if device.is_some() {
                old.device.release()?; // dropped next: the game sees it unplugged
            } else if old.generation != arrival.generation || lane.is_some() {
                old.device.release()?;
                if !old.device.raw_lane() {
                    let _ = old.device.typed_feedback()?; // outputs belonging to the former controller
                }
            }
        }
        let mut slot = match (self.slots.remove(&arrival.slot), device) {
            (Some(old), None) => old,
            (_, Some(device)) => Slot {
                origin,
                present: true,
                ..Slot::new(arrival.generation, device)
            },
            (None, None) => unreachable!("needs asks for a device for an empty slot"),
        };
        if slot.generation != arrival.generation || lane.is_some() {
            slot.neutral_layout();
        }
        if let Some(to_raw) = lane {
            slot.feed(to_raw, &self.haptics);
            // The game read the device's calibration when it appeared: this pad's motion
            // is converted to it.
            if to_raw
                && let Device::Relay(relay, _) = &mut slot.device
                && let Some(calibration) = arrival.raw.as_ref().and_then(|o| o.features.get(&5))
            {
                relay.raw_source(calibration);
            }
        }
        slot.typed.wake();
        // The identity moved here from an absent slot: that slot is free, its device neutral.
        for other in self.slots.values_mut() {
            if other.identity.as_deref() == Some(arrival.identity.as_str()) {
                other.identity = None;
            }
        }
        slot.generation = arrival.generation;
        slot.subs = if self.substitutions {
            Substitutes::new(Missing::of(arrival.kind, &arrival.capabilities))
        } else {
            Substitutes::default()
        };
        slot.pad = Some((arrival.kind, arrival.capabilities.motion));
        if slot.identity.as_deref() != Some(arrival.identity.as_str()) {
            self.input_latency.clear(arrival.slot);
        }
        slot.identity = Some(arrival.identity);
        slot.present = true;
        let kind = slot.device.kind();
        self.carried.remove(&arrival.slot);
        if self.carried.is_empty() {
            self.carried_pads.clear();
        }
        self.slots.insert(arrival.slot, slot);
        Ok(kind)
    }
    /// A carried seat's device of kind `held` stays for a new screen's pad when the game asks
    /// for no kind itself: Automatic, no plan, and a list that is empty or accepts `held`.
    fn keeps_carried(&self, arrival: &ControllerArrival, held: EmulatorKind) -> bool {
        self.carried.contains(&arrival.slot)
            && !self.carried_pads.contains(&arrival.identity)
            && self.virtual_pad.is_none()
            && self.plan.is_empty()
            && myinput::output::supported_kind(&self.supported, held) == held
    }
    /// The session's controller plan (`emulator_for`).
    pub fn session_plan(&self) -> &[String] {
        &self.plan
    }
    /// The game's controller type (`emulator_for`); None is Automatic.
    pub fn virtual_pad(&self) -> Option<EmulatorKind> {
        self.virtual_pad
    }
    /// The pad kinds the game accepts (`emulator_for`); empty when any works.
    pub fn supported(&self) -> &[EmulatorKind] {
        &self.supported
    }
    /// For a test: force the virtual pad as `for_session` does.
    #[cfg(test)]
    pub fn set_virtual_pad(&mut self, kind: Option<EmulatorKind>) {
        self.virtual_pad = kind;
    }
    /// For a test: the game's list, as `for_session` sets it.
    #[cfg(test)]
    pub fn set_supported(&mut self, supported: Vec<EmulatorKind>) {
        self.supported = supported;
    }
    /// Each present seat for the ignored-pad check, typed or raw, with its device's path
    /// when `paths` (a scan is due). Clears what the game fed back since the last call.
    pub fn pad_uses(&mut self, paths: bool) -> Vec<crate::pad_check::SeatUse> {
        let mut seats = vec![];
        for (&n, slot) in &mut self.slots {
            if !slot.present
                || Self::layout_for(self.profile.as_ref(), &self.layouts, slot.pad)
                    .is_some_and(|p| p.layout.mute_controller)
            {
                continue;
            }
            let used = self.uses.entry(n).or_default();
            seats.push(crate::pad_check::SeatUse {
                seat: n,
                generation: slot.generation,
                kind: slot.device.kind(),
                active: used.active,
                fed_back: std::mem::take(&mut used.fed_back),
                device: if paths {
                    slot.device.sysfs_path()
                } else {
                    None
                },
            });
        }
        seats
    }
    /// The seats this session starts with. Set before anyone is seated.
    pub fn set_max_controllers(&mut self, n: u8) {
        self.seats.set_limit(usize::from(n));
    }
    /// The seats this session offers (the roster's `slots`).
    pub fn max_controllers(&self) -> usize {
        self.seats.limit()
    }
    /// `input.pad_substitutions`; takes effect for controllers that arrive after.
    pub fn set_substitutions(&mut self, on: bool) {
        self.substitutions = on;
    }
    /// The kind each of the screen's present controllers with an arrival plays as, by its
    /// own slot number.
    pub fn emulators(&self) -> Vec<(u8, EmulatorKind)> {
        let mut kinds: Vec<_> = self
            .seats
            .held(&Holder::Screen)
            .into_iter()
            .filter_map(|n| {
                let slot = self.slots.get(&n)?;
                let local = self.seats.get(n)?.local;
                (slot.present && slot.identity.is_some()).then(|| (local, slot.device.kind()))
            })
            .collect();
        kinds.sort_by_key(|(local, _)| *local);
        kinds
    }
    pub fn release(&mut self) -> Result<()> {
        let mut result = Ok(());
        for slot in self.slots.values_mut() {
            slot.neutral_layout();
            result = result.and(slot.device.release());
        }
        result
    }
    /// Every device is polled (a uinput force-feedback upload blocks until answered); only
    /// present slots' feedback is returned, tagged with the slot and its generation. A typed
    /// slot's lights and triggers are renewed (`Typed`); the raw lane renews its own.
    pub fn poll_tagged_feedback(&mut self, now: Instant) -> Result<Vec<(u8, u64, Feedback)>> {
        let (feedback, faults) = self.poll_routed(now);
        if let Some((_, error)) = faults.into_iter().next() {
            return Err(error);
        }
        Ok(feedback
            .into_iter()
            .filter(|(holder, ..)| *holder == Holder::Screen)
            .map(|(_, local, generation, f)| (local, generation, f))
            .collect())
    }
    /// The controller on the raw lane; None while its relay plays on the typed lane, so the
    /// session closes the raw feedback stream and its pad audio follows "no raw slot".
    /// Only the screen's: an attached device's raw lane has its own holder.
    pub fn raw_identity(&self) -> Option<String> {
        match self.raw_seat()? {
            (n, Holder::Screen) => self.slots.get(&n)?.identity.clone(),
            _ => None,
        }
    }
    /// The seat on the raw lane and who gets its raw output and pad audio: the seat's holder
    /// (an attached one or the host once seated), or the screen for a seat nobody holds
    /// unless an attached device or the host held it last (it left; nobody gets its output).
    fn raw_seat(&self) -> Option<(u8, Holder)> {
        self.slots.iter().find_map(|(&n, slot)| {
            let Device::Relay(_, None) = slot.device else {
                return None;
            };
            let holder = match self.seats.get(n) {
                Some(seat) if seat.holder == Holder::Screen => Holder::Screen,
                Some(seat) => (!seat.pending).then(|| seat.holder.clone())?,
                None if self
                    .seats
                    .last_holder(n)
                    .is_some_and(|last| *last != Holder::Screen) =>
                {
                    return None;
                }
                None => Holder::Screen,
            };
            Some((n, holder))
        })
    }
    /// Who holds the session's one raw lane, if anybody.
    pub fn raw_holder(&self) -> Option<Holder> {
        self.raw_seat().map(|(_, holder)| holder)
    }
    /// The raw seat is a standard DualSense: only then does the pad sink stream to its holder.
    pub fn raw_audio(&self) -> bool {
        self.raw_seat()
            .and_then(|(n, _)| self.slots.get(&n))
            .is_some_and(|slot| slot.device.audio())
    }
    /// `controller_audio`: the session streams the pad's speaker and haptics sink.
    pub fn capabilities(&self, controller_audio: bool) -> ControllerCapabilities {
        let raw = match self.raw_seat() {
            Some((n, Holder::Screen)) => match self.slots.get(&n).map(|slot| &slot.device) {
                Some(Device::Relay(raw, None)) => Some(raw),
                _ => None,
            },
            _ => None,
        };
        match raw {
            Some(raw) => raw.capabilities(controller_audio),
            None => ControllerCapabilities {
                rumble: true,
                motion: self.haptics.is_some(),
                ..ControllerCapabilities::generic_linux()
            },
        }
    }
    /// The extension plan chooses this before the first pad arrives.
    pub fn set_profile(&mut self, profile: Profile) -> Result<()> {
        crate::controller_layouts::validate_profile(&profile)?;
        self.profile = Some(profile);
        Ok(())
    }
    /// Haptics level fed from the pad audio sink, when the plan gives slots a DualSense.
    pub fn haptics(&self) -> Option<Arc<HapticLevel>> {
        let has_raw = self.slots.values().any(|slot| slot.device.raw_lane());
        self.haptics
            .clone()
            .filter(|_| haptics_offered(self.plan_kind(), has_raw))
    }
}

/// An attached device's controller identity, unique on the host: identities are only unique
/// within one device (two identical pads, or two devices both without serials).
fn scoped(device: &str, identity: &str) -> String {
    format!("{device}/{identity}")
}

fn next_relay(relays: &std::sync::atomic::AtomicU8) -> u8 {
    relays
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        .wrapping_add(1)
}

/// The level turns the pad sink into rumble; a raw relay streams that sink to the pad instead.
fn haptics_offered(plan_kind: EmulatorKind, has_raw: bool) -> bool {
    plan_kind == EmulatorKind::Dualsense && !has_raw
}

/// The one DualSense a launch request names in `controller`, seated as slot 0.
pub fn legacy_raw_arrival(identity: String) -> ControllerArrival {
    ControllerArrival {
        slot: 0,
        generation: 0,
        kind: ControllerType::Dualsense,
        identity,
        capabilities: ArrivalCapabilities {
            motion: true,
            touchpad: true,
            rumble: true,
            trigger_rumble: false,
            lights: true,
            battery: true,
            paddles: 0,
            trackpads: 0,
        },
        raw: None,
    }
}

#[path = "runtime_slots_build.rs"]
mod build;
#[path = "runtime_slots_device.rs"]
mod device;
#[path = "runtime_slots_layout.rs"]
mod layout;
#[path = "runtime_slots_retype.rs"]
mod retype;
#[path = "runtime_slots_screen.rs"]
mod screen;
#[path = "runtime_slots_seats.rs"]
mod seats;
#[cfg(test)]
#[path = "runtime_seats_tests.rs"]
pub(crate) mod seats_tests;
#[path = "runtime_slots_swap.rs"]
mod swap;
#[cfg(test)]
#[path = "runtime_slots_tests.rs"]
pub(super) mod tests;
pub use build::{Built, Pending};
use device::*;
pub use device::{Emulator, MakeEmulator, Relay};
pub use retype::{RetypeBuilt, RetypePending};
pub use seats::CarriedSeat;
pub use swap::{SwapBuilt, SwapPending};

/// The vendor and product of an arrival's raw offer.
pub(super) fn raw_pad(arrival: &ControllerArrival) -> Option<(u16, u16)> {
    arrival
        .raw
        .as_ref()
        .map(|offer| (offer.vendor, offer.product))
}
