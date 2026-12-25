//! The game's controller type changed while it runs. Every seat whose device
//! is not the kind the new type gives is rebuilt as a swap of two kinds is
//! (`runtime_slots_swap`): the old devices go first, so the game sees each unplugged, then the
//! new ones are created in seat order. Players keep their seats; a failed build creates the
//! old kinds again.
use super::*;
use crate::controller_seats::Seat;

/// Under the host lock: the devices to build off it, in seat order.
pub struct RetypePending {
    /// Also names the `Controllers` it was planned on: another game's never takes it.
    make: MakeEmulator,
    seats: Vec<Bare>,
    /// The game's controller type before and after the change; a failed rebuild puts the
    /// earlier one back, so later arrivals match the devices the game kept.
    virtual_pad: (Option<EmulatorKind>, Option<EmulatorKind>),
}
/// A seat whose device was removed, waiting for its new one.
struct Bare {
    seat: u8,
    kind: EmulatorKind,
    before: EmulatorKind,
    /// The seat's record while it waits; None for a seat nobody holds.
    record: Option<Seat>,
    generation: u64,
    identity: Option<String>,
    subs: Substitutes,
    pad: Option<Pad>,
}
type Emulators = Vec<Box<dyn Emulator>>;
pub struct RetypeBuilt {
    pending: RetypePending,
    /// The new devices, or why they failed and the originals rebuilt in their place.
    built: Result<Emulators, (anyhow::Error, Option<Emulators>)>,
}

impl Controllers {
    /// The kind a seat's device should be now: what its pad gets (`emulator_for`), else what
    /// a seat without an arrival gets at launch (`reserve_seats`, `placeholder`).
    fn kind_for(&self, pad: Option<Pad>) -> EmulatorKind {
        match pad {
            Some((kind, motion)) => {
                emulator_for(&self.plan, self.virtual_pad, &self.supported, kind, motion)
                    .unwrap_or(EmulatorKind::Plain)
            }
            None if self.reserved => self.reserved_kind(),
            None => self.plan_kind(),
        }
    }
    /// Under the host lock: the game's controller type is now `kind` (None is Automatic);
    /// controllers that arrive later get it too.
    pub fn retype(&mut self, kind: Option<EmulatorKind>) -> Result<Option<RetypePending>> {
        let before = std::mem::replace(&mut self.virtual_pad, kind);
        match self.reconcile() {
            Ok(pending) => Ok(pending.map(|mut p| {
                p.virtual_pad.0 = before;
                p
            })),
            Err(error) => {
                self.virtual_pad = before;
                Err(error)
            }
        }
    }
    /// Under the host lock: removes every device that is not the kind its seat should have
    /// now; None when every one fits.
    pub fn reconcile(&mut self) -> Result<Option<RetypePending>> {
        let wrong: Vec<u8> = self
            .slots
            .iter()
            .filter(|(n, slot)| {
                // shortcut: a controller on the raw lane keeps its relay until it arrives
                // again and admission checks the current type (`want`). A relay fed typed
                // is rebuilt when the game has a type or a list of its own.
                !slot.device.raw_lane()
                    && (slot.origin.is_none()
                        || self.virtual_pad.is_some()
                        || !self.supported.is_empty())
                    && !self.seats.get(**n).is_some_and(|s| s.pending)
                    && slot.device.requested_kind() != self.kind_for(slot.pad)
            })
            .map(|(n, _)| *n)
            .collect();
        if wrong.is_empty() {
            return Ok(None);
        }
        // Released while still seated, so a failure keeps every device.
        for n in &wrong {
            self.slots
                .get_mut(n)
                .expect("listed above")
                .device
                .release()?;
        }
        let mut seats = Vec::with_capacity(wrong.len());
        for n in wrong {
            let slot = self.slots.remove(&n).expect("listed above");
            let kind = self.kind_for(slot.pad);
            self.seats.hold(n);
            seats.push(Bare {
                seat: n,
                kind,
                before: slot.device.requested_kind(),
                record: self.seats.get(n).cloned(),
                generation: slot.generation,
                identity: slot.identity,
                subs: slot.subs,
                pad: slot.pad,
            });
            // The slot and its device are dropped here: the game sees it unplugged.
        }
        Ok(Some(RetypePending {
            make: self.make.clone(),
            seats,
            virtual_pad: (self.virtual_pad, self.virtual_pad),
        }))
    }
    /// Under the host lock again: seats what `RetypePending::build` made. A seat whose
    /// holder left or that got a device meanwhile drops its new one. On a failure the
    /// originals are seated instead, or, when they failed too, the held seats are freed for
    /// their controllers' next arrival.
    pub fn finish_retype(&mut self, built: RetypeBuilt) -> Result<()> {
        let RetypeBuilt { pending, built } = built;
        ensure!(
            Arc::ptr_eq(&pending.make, &self.make),
            "the game changed while its controllers were rebuilt"
        );
        let (devices, error) = match built {
            Ok(devices) => (Some(devices), None),
            Err((error, originals)) => {
                if self.virtual_pad == pending.virtual_pad.1 {
                    self.virtual_pad = pending.virtual_pad.0;
                }
                (originals, Some(error))
            }
        };
        match devices {
            Some(devices) => {
                for (bare, device) in pending.seats.into_iter().zip(devices) {
                    self.install_retyped(bare, device);
                }
            }
            None => {
                for bare in pending.seats {
                    if bare.record.is_some() && self.seats.get(bare.seat) == bare.record.as_ref() {
                        self.free_seat(bare.seat);
                    }
                }
            }
        }
        error.map_or(Ok(()), Err)
    }
    fn install_retyped(&mut self, bare: Bare, device: Box<dyn Emulator>) {
        if self.slots.contains_key(&bare.seat) || self.seats.get(bare.seat) != bare.record.as_ref()
        {
            return; // dropped: the game never sees it
        }
        self.slots.insert(
            bare.seat,
            Slot {
                identity: bare.identity,
                subs: bare.subs,
                pad: bare.pad,
                ..Slot::new(bare.generation, super::device(&self.haptics, device))
            },
        );
        self.seats.seated(bare.seat);
    }
}

impl RetypePending {
    /// Off the host lock: the new devices in seat order; on a failure the originals again.
    pub async fn build(self) -> RetypeBuilt {
        let order = |before: bool| -> Vec<(u8, EmulatorKind)> {
            self.seats
                .iter()
                .map(|b| (b.seat, if before { b.before } else { b.kind }))
                .collect()
        };
        let built = match make_in_order(&self.make, order(false)).await {
            Ok(devices) => Ok(devices),
            Err(error) => Err((error, make_in_order(&self.make, order(true)).await.ok())),
        };
        RetypeBuilt {
            pending: self,
            built,
        }
    }
}

async fn make_in_order(make: &MakeEmulator, order: Vec<(u8, EmulatorKind)>) -> Result<Emulators> {
    let mut devices = Vec::with_capacity(order.len());
    for (slot, kind) in order {
        let make = make.clone();
        devices.push(
            tokio::task::spawn_blocking(move || make(kind, slot))
                .await
                .context("controller emulator setup stopped")??,
        );
    }
    Ok(devices)
}
