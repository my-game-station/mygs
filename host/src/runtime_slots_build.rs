//! Arrivals in three steps: planned under the host lock (seats reserved), their devices
//! built off it (`Pending::build`), seated under it again (`Controllers::seat`).
use super::*;

/// Arrivals admitted under the host lock, with the emulator kind each one needs.
pub struct Pending {
    pub(super) session: String,
    pub(super) make: MakeEmulator,
    pub(super) relays: Arc<std::sync::atomic::AtomicU8>,
    pub(super) devices: SessionDevices,
    pub(super) holder: Holder,
    /// The arrival (numbered by seat), the emulator it needs, and whether its offer becomes
    /// a new relay.
    pub(super) wanted: Vec<(ControllerArrival, Option<EmulatorKind>, bool)>,
    /// Beside each wanted entry: its local slot, generation and seat reservation.
    pub(super) reserved: Vec<(u8, u64, Reserved)>,
}
type BuiltDevice = (
    ControllerArrival,
    Option<Box<dyn Emulator>>,
    Option<Box<dyn Relay>>,
);
pub struct Built {
    pub(super) session: String,
    pub(super) holder: Holder,
    devices: Result<Vec<BuiltDevice>>,
    pub(super) reserved: Vec<(u8, u64, Reserved)>,
}
impl Built {
    pub fn succeeded(&self) -> bool {
        self.devices.is_ok()
    }
    pub fn error(&self) -> Option<&anyhow::Error> {
        self.devices.as_ref().err()
    }
}
impl Pending {
    pub fn has_raw(&self) -> bool {
        self.wanted.iter().any(|(a, _, _)| a.raw.is_some())
    }
    /// Off the host lock: each emulator on a blocking thread, a raw relay with its readiness wait.
    /// Carry failures back under the host lock too, so every reservation can be unwound.
    pub async fn build(mut self) -> Built {
        let devices = self.build_devices().await;
        Built {
            session: self.session,
            holder: self.holder,
            devices,
            reserved: self.reserved,
        }
    }
    async fn build_devices(&mut self) -> Result<Vec<BuiltDevice>> {
        let mut devices = Vec::with_capacity(self.wanted.len());
        for (mut arrival, kind, relay) in std::mem::take(&mut self.wanted) {
            let raw: Option<Box<dyn Relay>> = match relay.then(|| arrival.raw.take()).flatten() {
                Some(offer) => Some(show_relay(
                    &self.devices,
                    Box::new(
                        NativeController::create(offer, &self.session, next_relay(&self.relays))
                            .await?,
                    ),
                )?),
                None => None,
            };
            let emulator = match kind {
                Some(kind) => {
                    let (make, slot) = (self.make.clone(), arrival.slot);
                    Some(
                        tokio::task::spawn_blocking(move || make(kind, slot))
                            .await
                            .context("controller emulator setup stopped")??,
                    )
                }
                None => None,
            };
            devices.push((arrival, emulator, raw));
        }
        Ok(devices)
    }
    /// Arrivals that need a device built (an emulator or a new raw relay).
    #[cfg(test)]
    pub fn builds_anything(&self) -> bool {
        self.wanted
            .iter()
            .any(|(_, kind, relay)| kind.is_some() || *relay)
    }
    /// `build` for one new raw relay, with a fake relay instead of UHID.
    #[cfg(test)]
    pub fn build_with(mut self, relay: Box<dyn Relay>) -> Built {
        let (arrival, _, _) = self.wanted.remove(0);
        Built {
            session: self.session,
            holder: self.holder,
            devices: Ok(vec![(arrival, None, Some(relay))]),
            reserved: self.reserved,
        }
    }
}

impl Controllers {
    /// Under the host lock: what the screen's arrivals need, all or none. `Pending::build`
    /// makes the devices.
    pub fn plan(&mut self, session: &str, arrivals: Vec<ControllerArrival>) -> Result<Pending> {
        myinput::validate_arrivals(&arrivals)?;
        let mut raw = arrivals.iter().filter(|a| a.raw.is_some()).map(|a| a.slot);
        let first = raw.next();
        ensure!(raw.next().is_none(), "one raw controller per session");
        let (pending, refused) = self.plan_for(&Holder::Screen, session, arrivals, first);
        if let Some((_, error)) = refused.into_iter().next() {
            self.abandon(pending);
            return Err(error);
        }
        Ok(pending)
    }
    /// Seats built devices, unless the session they were built for has ended (they are
    /// dropped). A device whose reservation is gone (its holder left, or its slot came back
    /// with another generation meanwhile) is dropped too. Returns the holder's local slots
    /// and kinds. The screen's arrivals stop at the first refusal; an attached device's
    /// others still play.
    pub fn seat(&mut self, session: &str, built: Built) -> Result<Vec<(u8, EmulatorKind)>> {
        let Built {
            session: built_for,
            holder,
            devices,
            reserved,
        } = built;
        let ours = |seats: &Seats, (local, generation, reserved): &(u8, u64, Reserved)| {
            seats.building(reserved)
                && seats.get(reserved.seat).is_some_and(|s| {
                    s.holder == holder && s.local == *local && s.generation == *generation
                })
        };
        let devices = if built_for != session {
            Err(anyhow::anyhow!(
                "the session changed while the controller was set up"
            ))
        } else {
            devices
        };
        let devices = match devices {
            Ok(devices) => devices,
            Err(error) => {
                for entry in reserved.into_iter().rev() {
                    if ours(&self.seats, &entry) {
                        self.seats.restore(entry.2);
                    }
                }
                return Err(error);
            }
        };
        let mut seated = vec![];
        let mut failed = None;
        for ((arrival, emulator, raw), entry) in devices.into_iter().zip(reserved) {
            if !ours(&self.seats, &entry) {
                continue; // dropped: the game never sees it
            }
            let (local, _, reserved) = entry;
            if failed.is_some() {
                self.seats.restore(reserved);
                continue;
            }
            let seat = reserved.seat;
            match self.arrive_at(arrival, emulator, raw) {
                Ok(kind) => {
                    self.seats.seated(seat);
                    seated.push((local, kind));
                }
                Err(error) => {
                    self.seats.restore(reserved);
                    if holder == Holder::Screen {
                        failed = Some(error);
                    } else {
                        mygs_library::log::line(
                            "host",
                            &format!("attached controller refused: {error:#}"),
                        );
                    }
                }
            }
        }
        failed.map_or(Ok(seated), Err)
    }
}
