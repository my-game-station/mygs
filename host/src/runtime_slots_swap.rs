//! Swap players: two occupied seats exchange their controllers. Two emulators of one
//! kind stay and the sources move between them, so the game sees nothing. Different kinds
//! are removed and created again in the new order: Unity gives a freed joystick number to
//! the next pad that arrives, so the lower seat's device is created first.
use super::*;
use crate::controller_seats::{ABSENT_PLAYER, RAW_PLAYER, STALE_ROSTER, Seat};

/// Under the host lock: two emulators to build off it, in seat order.
pub struct SwapPending {
    /// Also names the `Controllers` it was planned on: another game's never takes it.
    make: MakeEmulator,
    /// The lower seat first.
    seats: [u8; 2],
    /// Each seat's kind, controller identity and pad before the swap.
    before: [(EmulatorKind, Option<String>, Option<Pad>); 2],
    /// Each seat's record after the swap, still waiting for its device.
    records: [Seat; 2],
}
type Emulators = Vec<Box<dyn Emulator>>;
pub struct SwapBuilt {
    pending: SwapPending,
    /// The swapped devices, or why they failed and the originals rebuilt in their place.
    swapped: Result<Emulators, (anyhow::Error, Option<Emulators>)>,
}

impl Controllers {
    /// What a swap names: the roster it was chosen from.
    pub fn roster(&self) -> u64 {
        self.seats.revision()
    }
    /// Under the host lock: swaps seats `a` and `b`. Done at once for one kind; for two kinds
    /// the old devices are gone and the new ones still to be built (`SwapPending::build`),
    /// their seats reserved meanwhile. Both are neutral and their queued feedback dropped;
    /// what the game set on each device reaches its new holder.
    pub fn swap(&mut self, a: u8, b: u8, roster: u64) -> Result<Option<SwapPending>> {
        ensure!(roster == self.seats.revision(), STALE_ROSTER);
        ensure!(a != b, ABSENT_PLAYER);
        let seats = [a.min(b), a.max(b)];
        for n in seats {
            let seat = self.seats.get(n).filter(|s| !s.pending);
            let slot = seat.and_then(|seat| {
                self.slots
                    .get(&n)
                    .filter(|slot| slot.generation == seat.generation)
            });
            let slot = slot.context(ABSENT_PLAYER)?;
            // shortcut: a relayed DualSense cannot be rebuilt without its offer; swap typed
            // pads only until the relay can follow its controller.
            // A session DualSense fed typed is an emulator like any other.
            ensure!(!slot.device.raw_lane() && slot.origin.is_none(), RAW_PLAYER);
        }
        let now = Instant::now();
        for n in seats {
            let slot = self.slots.get_mut(&n).expect("checked above");
            slot.neutral_layout();
            slot.device.release()?;
            // Rumble queued for the old holder is dropped; lights and triggers are kept.
            let queued = slot.device.typed_feedback()?;
            slot.typed.step(queued, false, now);
            slot.present = false;
        }
        let [low, high] = seats;
        self.input_latency.clear(low);
        self.input_latency.clear(high);
        let kinds = seats.map(|n| self.slots[&n].device.requested_kind());
        if kinds[0] == kinds[1] {
            let (mut first, mut second) = (
                self.slots.remove(&low).expect("checked"),
                self.slots.remove(&high).expect("checked"),
            );
            std::mem::swap(&mut first.generation, &mut second.generation);
            std::mem::swap(&mut first.identity, &mut second.identity);
            // Substitutions belong to the physical pad, so they follow its holder.
            std::mem::swap(&mut first.subs, &mut second.subs);
            std::mem::swap(&mut first.pad, &mut second.pad);
            self.slots.insert(low, first);
            self.slots.insert(high, second);
            self.seats.swap(low, high);
            return Ok(None);
        }
        // The game sees both unplugged before either new one arrives.
        let before = seats.map(|n| {
            let slot = self.slots.remove(&n).expect("checked");
            (slot.device.requested_kind(), slot.identity, slot.pad)
        });
        self.seats.swap(low, high);
        for n in seats {
            self.seats.hold(n);
        }
        let records = seats.map(|n| self.seats.get(n).expect("swapped").clone());
        Ok(Some(SwapPending {
            make: self.make.clone(),
            seats,
            before,
            records,
        }))
    }
    /// Under the host lock again: seats what `SwapPending::build` made. A failure puts both
    /// players back on their own seats with the originals rebuilt; a seat whose holder left
    /// meanwhile drops its device.
    pub fn finish_swap(&mut self, built: SwapBuilt) -> Result<()> {
        let SwapBuilt { pending, swapped } = built;
        ensure!(
            Arc::ptr_eq(&pending.make, &self.make),
            "the game changed while the players were swapped"
        );
        let [low, high] = pending.seats;
        let still = [0, 1].map(|i| self.seats.get(pending.seats[i]) == Some(&pending.records[i]));
        let [(_, first, first_pad), (_, second, second_pad)] = pending.before;
        match swapped {
            Ok(devices) => {
                for ((n, device), held) in pending
                    .seats
                    .into_iter()
                    .zip(devices)
                    .zip([(second, second_pad), (first, first_pad)])
                {
                    if still[usize::from(n != low)] {
                        self.install(n, device, held);
                    } // else the holder left meanwhile: the device is dropped
                }
                Ok(())
            }
            Err((error, originals)) => {
                match originals.filter(|_| still == [true, true]) {
                    Some(originals) => {
                        self.seats.swap(low, high);
                        for ((n, device), held) in pending
                            .seats
                            .into_iter()
                            .zip(originals)
                            .zip([(first, first_pad), (second, second_pad)])
                        {
                            self.install(n, device, held);
                        }
                    }
                    // Nothing to play on: the seat is free for the controller's next arrival.
                    None => {
                        for (n, kept) in pending.seats.into_iter().zip(still) {
                            if kept {
                                self.free_seat(n);
                            }
                        }
                    }
                }
                Err(error)
            }
        }
    }
    fn install(
        &mut self,
        n: u8,
        device: Box<dyn Emulator>,
        (identity, pad): (Option<String>, Option<Pad>),
    ) {
        let Some(generation) = self.seats.get(n).map(|s| s.generation) else {
            return;
        };
        self.slots.insert(
            n,
            // shortcut: a swap drops the pads' substitutions until they arrive again.
            Slot {
                identity,
                pad,
                ..Slot::new(generation, super::device(&self.haptics, device))
            },
        );
        self.seats.seated(n);
    }
}

impl SwapPending {
    /// Off the host lock: the new devices in seat order; on a failure the originals again.
    pub async fn build(self) -> SwapBuilt {
        let [low, high] = self.seats;
        let [(first, ..), (second, ..)] = &self.before;
        let swapped = match make_in_order(&self.make, [(low, *second), (high, *first)]).await {
            Ok(devices) => Ok(devices),
            Err(error) => {
                let originals = make_in_order(&self.make, [(low, *first), (high, *second)]).await;
                Err((error, originals.ok()))
            }
        };
        SwapBuilt {
            pending: self,
            swapped,
        }
    }
}

async fn make_in_order(make: &MakeEmulator, order: [(u8, EmulatorKind); 2]) -> Result<Emulators> {
    let mut devices = Vec::with_capacity(2);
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
