//! Host player numbers across every source of one game's controllers: the
//! screen's own controllers and each attached device's. A source numbers its pads itself
//! (local slot and generation); the host gives each one a seat, the player number the game
//! sees, and translates both ways. Pure: the devices behind the seats are `runtime_slots`.
//!
//! Player-number rules: a returning controller gets its
//! own number back while it is free, a new one takes the lowest free number, numbering
//! starts again when nobody plays. A game starts with room for four; a controller that
//! finds every seat taken adds one, up to the wire bound.
use anyhow::{Result, bail, ensure};
use myinput::{
    ControllerSnapshot, InputEnvelope, InputState, LEGACY_CONTROLLER_SLOTS, MAX_CONTROLLER_SLOTS,
};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

pub const FULL: &str = "every controller seat is taken";
/// Swap refusals, stable codes: the roster changed since it was read, a named player has no
/// seated controller, or one is the relayed DualSense.
pub const STALE_ROSTER: &str = "stale_roster";
pub const ABSENT_PLAYER: &str = "absent_player";
pub const RAW_PLAYER: &str = "raw_player";

/// Who brought a seat's controller.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Holder {
    /// The connection showing the game: its controllers come with Launch and Controllers.
    Screen,
    /// An attached device's controllers, for one attachment epoch.
    Attached { device: String, epoch: u64 },
    /// This host's own controllers (`runtime_host_pads`), each joined by a press after Join
    /// with controller.
    Host,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seat {
    pub holder: Holder,
    /// The holder's own number for the controller.
    pub local: u8,
    pub generation: u64,
    /// Reserved for a device still being built: an omitted snapshot entry does not free it.
    pub pending: bool,
    /// A new screen may start counting at generation one again in the same game.
    /// Identify the actual off-lock build, not just its client-supplied numbers.
    reservation: u64,
}

#[derive(Debug)]
pub struct Seats {
    seats: [Option<Seat>; MAX_CONTROLLER_SLOTS],
    /// Seats this session offers now: four at the start, one more for each controller that
    /// finds them all taken.
    limit: usize,
    /// The seat each attached device's controller last had, by device and identity: an
    /// identity is only unique within its device (identical or serial-less pads).
    history: BTreeMap<(String, String), u8>,
    /// The holder each seat last had: a seat changing hands starts its device afresh.
    last: [Option<Holder>; MAX_CONTROLLER_SLOTS],
    /// Changes whenever a seat changes hands: a swap names the roster it was chosen from.
    revision: u64,
}
impl Default for Seats {
    fn default() -> Self {
        Self {
            seats: Default::default(),
            limit: LEGACY_CONTROLLER_SLOTS,
            history: BTreeMap::new(),
            last: Default::default(),
            revision: 0,
        }
    }
}

/// A reservation, with what to restore if the work it was made for fails.
#[derive(Debug, PartialEq, Eq)]
pub struct Reserved {
    reservation: u64,
    pub seat: u8,
    /// The record before this reservation; None when the reservation is new.
    pub prior: Option<Seat>,
    /// Another holder had the seat last.
    pub new_holder: bool,
}

/// Whose identity history a holder's controllers use: an attached device's own, the host's
/// own (keyed by the empty name, which no device id is), none for the screen.
fn history_scope(holder: &Holder) -> Option<&str> {
    match holder {
        Holder::Screen => None,
        Holder::Attached { device, .. } => Some(device),
        Holder::Host => Some(""),
    }
}

impl Seats {
    /// Offers `n` seats (1 to `MAX_CONTROLLER_SLOTS`); set before anyone is seated.
    pub fn set_limit(&mut self, n: usize) {
        self.limit = n.clamp(1, MAX_CONTROLLER_SLOTS);
    }
    pub fn limit(&self) -> usize {
        self.limit
    }
    /// The seat `holder`'s controller `local` would get, without reserving it.
    pub fn peek(&self, holder: &Holder, local: u8, identity: Option<&str>) -> Option<u8> {
        if let Some(seat) = self.find(holder, local) {
            return Some(seat);
        }
        let free = |n: u8| self.seats[usize::from(n)].is_none();
        // The screen's client numbers its pads by these same rules: keep its number.
        let own = match history_scope(holder) {
            None => Some(local).filter(|&n| usize::from(n) < self.limit),
            Some(scope) => identity
                .and_then(|identity| self.history.get(&(scope.to_owned(), identity.to_owned())))
                .copied(),
        };
        own.filter(|&n| usize::from(n) < self.limit && free(n))
            .or_else(|| (0..self.limit as u8).find(|&n| free(n)))
            // Every seat is taken: the next one, while the wire has room for it.
            .or_else(|| (self.limit < MAX_CONTROLLER_SLOTS).then_some(self.limit as u8))
    }
    /// Reserves a seat for `holder`'s controller `local` (the same seat while it holds one).
    pub fn reserve(
        &mut self,
        holder: &Holder,
        local: u8,
        generation: u64,
        identity: Option<&str>,
        pending: bool,
    ) -> Result<Reserved> {
        ensure!(
            usize::from(local) < MAX_CONTROLLER_SLOTS,
            "invalid controller slot"
        );
        let Some(seat) = self.peek(holder, local, identity) else {
            bail!(FULL);
        };
        let at = usize::from(seat);
        // A replug may supersede an unfinished build. A duplicate or older
        // arrival cannot take ownership of its reservation.
        if pending && let Some(current) = self.seats[at].as_ref().filter(|s| s.pending) {
            ensure!(
                generation > current.generation,
                "controller setup already in progress"
            );
        }
        self.limit = self.limit.max(at + 1);
        let prior = self.seats[at].take();
        if prior
            .as_ref()
            .is_none_or(|p| p.holder != *holder || p.local != local)
        {
            self.revision += 1;
        }
        let new_holder = self.last[at].as_ref() != Some(holder);
        self.last[at] = Some(holder.clone());
        if let (Some(scope), Some(identity)) = (history_scope(holder), identity) {
            self.history
                .insert((scope.to_owned(), identity.to_owned()), seat);
        }
        // Process-wide so a completion for an ended session cannot roll back
        // a matching reservation in its successor. Snapshots need no token.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let reservation = if pending {
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        } else {
            prior.as_ref().map_or(0, |seat| seat.reservation)
        };
        self.seats[at] = Some(Seat {
            reservation,
            holder: holder.clone(),
            local,
            generation,
            pending: pending || prior.as_ref().is_some_and(|p| p.pending),
        });
        Ok(Reserved {
            reservation,
            seat,
            prior,
            new_holder,
        })
    }
    pub fn building(&self, reserved: &Reserved) -> bool {
        self.get(reserved.seat)
            .is_some_and(|seat| seat.pending && seat.reservation == reserved.reservation)
    }
    /// Undoes a reservation whose work failed.
    pub fn restore(&mut self, reserved: Reserved) {
        self.revision += 1;
        // A superseded build may already have completed and been discarded.
        // Rolling back to its pending record would strand this seat forever.
        match reserved.prior.filter(|prior| !prior.pending) {
            Some(prior) => self.seats[usize::from(reserved.seat)] = Some(prior),
            None => self.free(reserved.seat),
        }
    }
    /// The device was built and seated.
    pub fn seated(&mut self, seat: u8) {
        if let Some(record) = &mut self.seats[usize::from(seat)] {
            record.pending = false;
            record.reservation = 0;
        }
    }
    pub fn get(&self, seat: u8) -> Option<&Seat> {
        self.seats.get(usize::from(seat))?.as_ref()
    }
    pub fn find(&self, holder: &Holder, local: u8) -> Option<u8> {
        (0..MAX_CONTROLLER_SLOTS as u8).find(|&n| {
            self.get(n)
                .is_some_and(|s| s.holder == *holder && s.local == local)
        })
    }
    /// The seats `holder` holds.
    pub fn held(&self, holder: &Holder) -> Vec<u8> {
        (0..MAX_CONTROLLER_SLOTS as u8)
            .filter(|&n| self.get(n).is_some_and(|s| s.holder == *holder))
            .collect()
    }
    /// Who held the seat last, held now or not.
    pub fn last_holder(&self, seat: u8) -> Option<&Holder> {
        self.last.get(usize::from(seat))?.as_ref()
    }
    /// The seat is the screen's or nobody's: never an attached device's or the host's.
    pub fn screen_side(&self, seat: u8) -> bool {
        self.get(seat).is_none_or(|s| s.holder == Holder::Screen)
    }
    pub fn free(&mut self, seat: u8) {
        if let Some(record) = self.seats.get_mut(usize::from(seat))
            && record.take().is_some()
        {
            self.revision += 1;
        }
        // Nobody plays: numbering starts again from player 1.
        if self.seats.iter().all(Option::is_none) {
            self.history.clear();
        }
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Seats `a` and `b` exchange holders (Swap players): each holder's controller now plays
    /// the other's number, and comes back to it after a drop.
    pub fn swap(&mut self, a: u8, b: u8) {
        let (a, b) = (usize::from(a), usize::from(b));
        self.seats.swap(a, b);
        self.last.swap(a, b);
        for seat in self.history.values_mut() {
            *seat = match usize::from(*seat) {
                n if n == a => b as u8,
                n if n == b => a as u8,
                _ => *seat,
            };
        }
        self.revision += 1;
    }
    /// The seat waits for its device again (a swap rebuilding it).
    pub fn hold(&mut self, seat: u8) {
        if let Some(record) = &mut self.seats[usize::from(seat)] {
            record.pending = true;
        }
    }
    /// A confirmed departure: frees the seat only while it still holds that generation.
    pub fn depart(&mut self, holder: &Holder, local: u8, generation: u64) -> Option<u8> {
        let seat = self
            .find(holder, local)
            .filter(|&n| self.get(n).is_some_and(|s| s.generation == generation))?;
        self.free(seat);
        Some(seat)
    }
    /// Frees every seat of `holder`.
    pub fn release(&mut self, holder: &Holder) -> Vec<u8> {
        let held = self.held(holder);
        for &seat in &held {
            self.free(seat);
        }
        held
    }
}

/// An attached device's pad input lane: sequence, epoch and lease, separate from the
/// screen's tracker. Generations are checked against the seats, not here: a pad omitted
/// from one snapshot keeps its generation.
#[derive(Debug)]
pub struct PadLane {
    pub epoch: u64,
    session: String,
    last_sequence: Option<u64>,
    last_received: Option<Instant>,
}
impl PadLane {
    pub fn new(epoch: u64, session: String) -> Self {
        Self {
            epoch,
            session,
            last_sequence: None,
            last_received: None,
        }
    }
    /// Checks one packet; returns its pads. Anything but pads refuses the whole packet.
    pub fn accept<'a>(
        &mut self,
        epoch: u64,
        packet: &'a InputEnvelope,
        now: Instant,
    ) -> Result<&'a [ControllerSnapshot]> {
        ensure!(epoch == self.epoch && epoch != 0, "wrong controller epoch");
        ensure!(packet.session_id == self.session, "wrong input session");
        ensure!(
            self.last_sequence.is_none_or(|s| packet.sequence > s),
            "stale input sequence"
        );
        pads_only(&packet.state)?;
        packet.state.validate()?;
        self.last_sequence = Some(packet.sequence);
        self.last_received = Some(now);
        Ok(&packet.state.controllers)
    }
    /// True once when no packet arrived for `lease`: the lane's held input must be released.
    pub fn expire(&mut self, now: Instant, lease: Duration) -> bool {
        let expired = self
            .last_received
            .is_some_and(|t| now.saturating_duration_since(t) >= lease);
        if expired {
            self.last_received = None;
        }
        expired
    }
}

/// An attached connection sends pads only: no keyboard, mouse, touch or legacy singleton.
pub fn pads_only(state: &InputState) -> Result<()> {
    let pads = InputState {
        controllers: state.controllers.clone(),
        ..InputState::default()
    };
    ensure!(
        *state == pads,
        "attached controllers send only controller input"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(device: &str) -> Holder {
        Holder::Attached {
            device: device.into(),
            epoch: 1,
        }
    }
    fn seat(seats: &mut Seats, holder: &Holder, local: u8, who: &str) -> Result<u8> {
        Ok(seats.reserve(holder, local, 1, Some(who), false)?.seat)
    }

    #[test]
    fn a_fifth_controller_adds_a_seat_up_to_sixteen() -> Result<()> {
        let mut seats = Seats::default();
        let a = peer("a");
        for local in 0..4 {
            assert_eq!(seat(&mut seats, &a, local, &format!("p{local}"))?, local);
        }
        assert_eq!(seats.limit(), 4);
        // The screen's fifth: every seat is taken, so the room grows by one.
        assert_eq!(seats.reserve(&Holder::Screen, 4, 1, None, false)?.seat, 4);
        assert_eq!(seats.limit(), 5);
        // A free seat is used before another is added.
        seats.release(&Holder::Screen);
        assert_eq!(seat(&mut seats, &peer("b"), 0, "q")?, 4);
        assert_eq!(seats.limit(), 5);
        for n in 5..16 {
            assert_eq!(seat(&mut seats, &peer("b"), n, &format!("q{n}"))?, n);
        }
        assert_eq!(
            seat(&mut seats, &peer("c"), 0, "late")
                .unwrap_err()
                .to_string(),
            FULL
        );
        // Past the wire bound is never a seat.
        assert!(seats.reserve(&Holder::Screen, 16, 1, None, false).is_err());
        Ok(())
    }
    #[test]
    fn host_pads_race_attached_pads_for_seats_and_a_fifth_adds_a_seat() -> Result<()> {
        let mut seats = Seats::default();
        let (screen, a) = (Holder::Screen, peer("a"));
        assert_eq!(seat(&mut seats, &a, 0, "x")?, 0);
        // The host's own relay numbers its pads too; its slot 2 is not a player number.
        assert_eq!(seat(&mut seats, &Holder::Host, 2, "phone")?, 1);
        assert_eq!(seat(&mut seats, &screen, 3, "s")?, 3);
        assert_eq!(
            seat(&mut seats, &Holder::Host, 0, "x")?,
            2,
            "same identity, other source"
        );
        for (holder, added) in [(&Holder::Host, 4), (&a, 5), (&screen, 6)] {
            let seat = seats.reserve(holder, 1, 1, Some("fifth"), false)?.seat;
            assert_eq!(seat, added);
        }
        // Host seats are no screen seats; a host pad that comes back gets its number.
        assert!(!seats.screen_side(1) && seats.screen_side(3));
        assert_eq!(seats.depart(&a, 0, 1), Some(0));
        assert_eq!(seats.depart(&Holder::Host, 2, 1), Some(1));
        assert_eq!(seat(&mut seats, &Holder::Host, 3, "phone")?, 1);
        assert_eq!(seats.release(&Holder::Host), [1, 2, 4]);
        assert_eq!(seats.find(&screen, 3), Some(3));
        Ok(())
    }

    #[test]
    fn two_peers_both_using_slot_zero_get_distinct_seats() -> Result<()> {
        let mut seats = Seats::default();
        let (a, b) = (peer("a"), peer("b"));
        assert_eq!(seat(&mut seats, &a, 0, "x")?, 0);
        assert_eq!(
            seat(&mut seats, &b, 0, "x")?,
            1,
            "the same identity on another device"
        );
        assert_eq!(seats.find(&a, 0), Some(0));
        assert_eq!(seats.find(&b, 0), Some(1));
        // One leaving does not release the other's slot zero.
        assert_eq!(seats.depart(&a, 0, 1), Some(0));
        assert_eq!(seats.find(&b, 0), Some(1));
        Ok(())
    }

    #[test]
    fn a_friend_who_drops_and_returns_gets_player_two_again() -> Result<()> {
        let mut seats = Seats::default();
        let (me, friend) = (peer("me"), peer("friend"));
        seat(&mut seats, &me, 0, "mine")?;
        assert_eq!(seat(&mut seats, &friend, 0, "theirs")?, 1);
        seats.depart(&friend, 0, 1);
        let back = Holder::Attached {
            device: "friend".into(),
            epoch: 2,
        };
        assert_eq!(seat(&mut seats, &back, 0, "theirs")?, 1);
        assert_eq!(seats.find(&me, 0), Some(0));
        Ok(())
    }

    #[test]
    fn a_new_controller_takes_player_one_when_player_one_ran_out() -> Result<()> {
        let mut seats = Seats::default();
        let (me, friend) = (peer("me"), peer("friend"));
        seat(&mut seats, &me, 0, "flat")?;
        seat(&mut seats, &friend, 0, "theirs")?;
        seats.depart(&me, 0, 1);
        assert_eq!(seat(&mut seats, &me, 1, "spare")?, 0);
        assert_eq!(seats.find(&friend, 0), Some(1));
        Ok(())
    }

    #[test]
    fn a_third_controller_takes_an_away_friends_number() -> Result<()> {
        let mut seats = Seats::default();
        let (me, friend, third) = (peer("me"), peer("friend"), peer("third"));
        seat(&mut seats, &me, 0, "mine")?;
        seat(&mut seats, &friend, 0, "theirs")?;
        seats.depart(&friend, 0, 1);
        assert_eq!(seat(&mut seats, &third, 0, "new")?, 1);
        assert_eq!(
            seat(&mut seats, &friend, 0, "theirs")?,
            2,
            "the next free one"
        );
        Ok(())
    }

    #[test]
    fn numbering_starts_again_when_everyone_left() -> Result<()> {
        let mut seats = Seats::default();
        let (me, friend) = (peer("me"), peer("friend"));
        seat(&mut seats, &me, 0, "mine")?;
        seat(&mut seats, &friend, 0, "theirs")?;
        seats.release(&me);
        seats.release(&friend);
        assert_eq!(seat(&mut seats, &friend, 0, "theirs")?, 0, "player 1");
        Ok(())
    }

    #[test]
    fn simultaneous_arrivals_differ_and_a_fifth_adds_a_seat() -> Result<()> {
        let mut seats = Seats::default();
        let mut got = vec![];
        for (n, device) in ["a", "b", "c", "d"].iter().enumerate() {
            // Each pending: reserved before any device is built.
            got.push(seats.reserve(&peer(device), 0, 1, Some("x"), true)?.seat);
            assert!(seats.get(got[n]).unwrap().pending);
        }
        assert_eq!(got, [0, 1, 2, 3]);
        assert_eq!(seats.reserve(&peer("e"), 0, 1, Some("x"), true)?.seat, 4);
        Ok(())
    }

    #[test]
    fn the_screen_keeps_its_own_numbers_while_they_are_free() -> Result<()> {
        let mut seats = Seats::default();
        assert_eq!(seats.reserve(&Holder::Screen, 2, 1, None, false)?.seat, 2);
        assert_eq!(seat(&mut seats, &peer("a"), 0, "x")?, 0);
        // The screen's slot zero is taken by a joined device: the lowest free seat.
        assert_eq!(seats.reserve(&Holder::Screen, 0, 1, None, false)?.seat, 1);
        Ok(())
    }

    #[test]
    fn a_stale_departure_after_reuse_is_ignored() -> Result<()> {
        let mut seats = Seats::default();
        let a = peer("a");
        seats.reserve(&a, 0, 1, Some("x"), false)?;
        seats.reserve(&a, 0, 2, Some("y"), false)?; // replugged: same seat, new generation
        assert_eq!(seats.depart(&a, 0, 1), None);
        assert_eq!(seats.find(&a, 0), Some(0));
        assert_eq!(seats.depart(&a, 0, 2), Some(0));
        Ok(())
    }

    #[test]
    fn a_failed_reservation_is_undone_and_a_new_holder_is_reported() -> Result<()> {
        let mut seats = Seats::default();
        let reserved = seats.reserve(&peer("a"), 0, 1, Some("x"), true)?;
        assert!(reserved.new_holder && reserved.prior.is_none());
        seats.restore(reserved);
        assert_eq!(seats.get(0), None);
        let again = seats.reserve(&peer("a"), 0, 1, Some("x"), true)?;
        assert!(!again.new_holder, "the same holder had it last");
        seats.release(&peer("a"));
        assert!(seats.reserve(&peer("b"), 0, 1, None, false)?.new_holder);
        Ok(())
    }

    #[test]
    fn a_swap_exchanges_holders_numbers_on_return_and_the_roster() -> Result<()> {
        let mut seats = Seats::default();
        let (me, friend) = (peer("me"), peer("friend"));
        seat(&mut seats, &me, 0, "mine")?;
        seat(&mut seats, &friend, 0, "theirs")?;
        let before = seats.revision();
        // Input every millisecond re-reserves the same seats: the roster stays.
        seats.reserve(&me, 0, 1, Some("mine"), false)?;
        assert_eq!(seats.revision(), before);
        seats.swap(0, 1);
        assert_ne!(seats.revision(), before);
        assert_eq!(
            (seats.find(&me, 0), seats.find(&friend, 0)),
            (Some(1), Some(0))
        );
        // The friend drops and comes back: player 1 again, the swapped number.
        seats.depart(&friend, 0, 1);
        let back = Holder::Attached {
            device: "friend".into(),
            epoch: 2,
        };
        assert_eq!(seat(&mut seats, &back, 0, "theirs")?, 0);
        Ok(())
    }

    fn envelope(sequence: u64, state: InputState) -> InputEnvelope {
        InputEnvelope {
            session_id: "s1".into(),
            sequence,
            state,
        }
    }
    fn pads(slot: u8) -> InputState {
        InputState {
            controllers: vec![ControllerSnapshot {
                slot,
                generation: 1,
                state: Default::default(),
            }],
            ..Default::default()
        }
    }

    #[test]
    fn a_pad_lane_takes_pads_only_in_order_and_on_its_epoch() {
        let now = Instant::now();
        let mut lane = PadLane::new(3, "s1".into());
        assert_eq!(lane.accept(3, &envelope(1, pads(0)), now).unwrap().len(), 1);
        assert!(
            lane.accept(3, &envelope(1, pads(0)), now).is_err(),
            "replayed"
        );
        assert!(
            lane.accept(2, &envelope(2, pads(0)), now).is_err(),
            "old epoch"
        );
        let mut keys = pads(0);
        keys.keyboard_keys = vec![30];
        assert!(lane.accept(3, &envelope(3, keys), now).is_err());
        let mut mouse = pads(0);
        mouse.mouse_buttons = 1;
        assert!(lane.accept(3, &envelope(4, mouse), now).is_err());
        let mut legacy = InputState::default();
        legacy.controller.buttons = 1;
        assert!(lane.accept(3, &envelope(5, legacy), now).is_err());
        let mut other = envelope(6, pads(0));
        other.session_id = "s0".into();
        assert!(lane.accept(3, &other, now).is_err());
        assert!(lane.accept(3, &envelope(7, pads(1)), now).is_ok());
        let lease = Duration::from_millis(250);
        assert!(!lane.expire(now + Duration::from_millis(249), lease));
        assert!(lane.expire(now + lease, lease));
        assert!(!lane.expire(now + lease * 2, lease), "once");
    }
}
