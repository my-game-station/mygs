//! The pure rules of the SDL pads: identity and serial, the raw lane and its refusal, the
//! slot table, refused-batch retries, the feedback router and the trigger packet.
use anyhow::Result;
use myinput::{
    ArrivalCapabilities, ControllerArrival, ControllerType, DualSenseHidOffer, Feedback,
    LEGACY_CONTROLLER_SLOTS, MAX_CONTROLLER_SLOTS,
};
use sdl3::sys::everything::*;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The same controller on either lane and across reconnects: sha256 of vid:pid:serial.
pub fn identity(vendor: u16, product: u16, serial: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(format!("{vendor:04x}:{product:04x}:{serial}"))
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A pad's address as its feature report stores it (least significant byte first), in
/// the form SDL's HIDAPI PS4 and PS5 drivers give as the serial.
pub fn address_serial(address: &[u8]) -> String {
    address
        .iter()
        .rev()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join("-")
}

/// SDL's serial in the form `address_serial` gives, so a DualSense hashes the same
/// whichever SDL driver read it (evdev's `uniq` uses colons and may be upper case).
pub fn sdl_serial(kind: ControllerType, serial: &str) -> String {
    let digits: String = serial.chars().filter(|c| !matches!(c, ':' | '-')).collect();
    if !matches!(
        kind,
        ControllerType::Dualsense | ControllerType::DualsenseEdge | ControllerType::Dualshock4
    ) || digits.len() != 12
        || !digits.chars().all(|c| c.is_ascii_hexdigit())
    {
        return serial.into();
    }
    let digits = digits.to_ascii_lowercase();
    (0..6)
        .map(|i| &digits[2 * i..2 * i + 2])
        .collect::<Vec<_>>()
        .join("-")
}

/// A combined Joy-Con pair's serial, from the serials of the connected single Joy-Cons
/// (`(product, serial)`, left 0x2006, right 0x2007). SDL gives the pair none: its combined
/// driver reads each half's serial from the joystick, where the Switch driver never puts it.
/// None unless exactly one left and one right are connected.
// shortcut: two pairs at once fall back to SDL's shared path and live instance id, so their
// identities are not stable; upgrade when SDL reports the halves' serials on the pair.
pub fn joycon_pair_serial(halves: &[(u16, String)]) -> Option<String> {
    let side = |product| {
        let serials: std::collections::BTreeSet<_> = halves
            .iter()
            .filter(|(p, s)| *p == product && !s.is_empty())
            .map(|(_, s)| s.as_str())
            .collect();
        (serials.len() == 1).then(|| serials.into_iter().next().unwrap_or_default())
    };
    Some(format!("{},{}", side(0x2006)?, side(0x2007)?))
}

pub fn controller_type(sdl: SDL_GamepadType, product: u16) -> ControllerType {
    match sdl {
        SDL_GAMEPAD_TYPE_PS5 if product == 0x0df2 => ControllerType::DualsenseEdge,
        SDL_GAMEPAD_TYPE_PS5 => ControllerType::Dualsense,
        SDL_GAMEPAD_TYPE_PS4 => ControllerType::Dualshock4,
        SDL_GAMEPAD_TYPE_XBOX360 | SDL_GAMEPAD_TYPE_XBOXONE => ControllerType::Xbox,
        SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_PRO
        | SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_LEFT
        | SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_RIGHT
        | SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_PAIR => ControllerType::SwitchPro,
        SDL_GAMEPAD_TYPE_STEAM => ControllerType::Steam,
        _ => ControllerType::Generic,
    }
}

/// The raw-lane pad's hidraw node and its evdev nodes: SDL may reach it through either.
pub fn skip_paths(sys_hidraw: &Path, dev: &Path, hidraw: &Path) -> Vec<PathBuf> {
    let mut paths = vec![hidraw.to_path_buf()];
    let Some(name) = hidraw.file_name() else {
        return paths;
    };
    let inputs = std::fs::read_dir(sys_hidraw.join(name).join("device/input"));
    for input in inputs.into_iter().flatten().flatten() {
        for node in std::fs::read_dir(input.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            if node.file_name().to_string_lossy().starts_with("event") {
                paths.push(dev.join("input").join(node.file_name()));
            }
        }
    }
    paths
}

/// What SDL says about a gamepad id without opening it.
pub struct PadIdInfo {
    pub vendor: u16,
    pub product: u16,
    /// From SDL's GUID: 0x03 USB, 0x05 Bluetooth.
    pub bus: u16,
    pub path: Option<String>,
}
/// The relayed DualSense, as far as SDL ids are concerned.
#[derive(Clone)]
pub struct RawPad {
    pub paths: Vec<PathBuf>,
    /// False when report 9 was missing: SDL's serial cannot be matched after an open.
    pub identity_from_address: bool,
    /// Its vendor and product: only a pad of this identity can be it.
    pub identity: (u16, u16),
}
const BUS_USB: u16 = 0x03;
const BUS_BLUETOOTH: u16 = 0x05;
/// Decided before `SDL_OpenGamepad`, which on a DualSense may send output reports.
/// A raw-capable DualSense SDL cannot place is refused rather than opened.
pub fn refuse_as_raw(candidate: &PadIdInfo, raw: Option<&RawPad>) -> bool {
    let Some(raw) = raw else {
        return false;
    };
    let own = |p: &String| raw.paths.iter().any(|r| r.as_os_str() == p.as_str());
    if candidate.path.as_ref().is_some_and(own) {
        return true;
    }
    // With its address known, another pad of its identity is told apart after open; a pad
    // of another vendor or product is never it.
    raw_capable_dualsense(candidate)
        && (candidate.vendor, candidate.product) == raw.identity
        && (candidate.path.is_none() || !raw.identity_from_address)
}
/// A pad of a raw-lane family (`raw_family`: DualSense, DualSense Edge, DualShock 4).
pub fn raw_capable_dualsense(candidate: &PadIdInfo) -> bool {
    myinput::raw_family::family(candidate.vendor, candidate.product).is_some()
        && matches!(candidate.bus, BUS_USB | BUS_BLUETOOTH)
}
/// A raw-capable DualSense SDL lists while no controller holds the raw lane is opened raw instead,
/// as at launch. One raw-lane controller per session: its audio device is the session's one.
pub fn takes_raw_lane(candidate: &PadIdInfo, lane: Option<&RawLane>, hotplug: bool) -> bool {
    hotplug && lane.is_none() && raw_capable_dualsense(candidate)
}
/// SDL's bus type, the first little-endian word of a joystick GUID.
pub fn guid_bus(guid: &SDL_GUID) -> u16 {
    u16::from_le_bytes([guid.data[0], guid.data[1]])
}
/// The relayed DualSense joins the table first, so it keeps slot 0 as in 0.4.1.
/// `paths[0]` is its hidraw node, the rest its evdev nodes.
pub fn raw_arrival(
    slots: &mut SlotTable,
    offer: DualSenseHidOffer,
    paths: Vec<PathBuf>,
) -> Option<(ControllerArrival, RawPad)> {
    let serial = offer.address().map(address_serial);
    let kind = offer.family().ok()?.kind;
    let presented = (offer.vendor, offer.product);
    let identity_from_address = serial.is_some();
    let serial = serial.unwrap_or_else(|| paths[0].display().to_string());
    let identity = identity(offer.vendor, offer.product, &serial);
    let (slot, generation) = slots.join(&identity)?;
    let arrival = ControllerArrival {
        slot,
        generation,
        kind,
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
        raw: Some(offer),
    };
    let raw = RawPad {
        paths,
        identity_from_address,
        identity: presented,
    };
    Some((arrival, raw))
}

/// One relayed DualSense across USB and Bluetooth. SDL is the fallback only after
/// neither physical form can be opened raw.
pub struct RawLane {
    pub arrival: ControllerArrival,
    pad: RawPad,
    lane: Lane,
    announced: bool,
    /// Until the host seats the announced raw arrival: raw input waits.
    waiting: bool,
    /// Preserve the raw slot while the alternate physical form is being opened.
    probing: bool,
    /// The announced raw arrival left (seated or not); reported once.
    departed: Option<(u8, u64)>,
}
#[derive(Clone, Copy, PartialEq)]
enum Lane {
    /// Relayed raw on either physical form.
    Raw,
    /// Raw open failed; `joined`: SDL seated it typed since, so the host slot may be typed.
    Typed { joined: bool },
    /// The host did not take its raw return: SDL reads it until the next disconnect.
    Fallback,
}
impl RawLane {
    /// Unannounced: after a Resume the host may hold its slot typed, or not at all.
    pub fn new(arrival: ControllerArrival, pad: RawPad) -> Self {
        Self {
            arrival,
            pad,
            lane: Lane::Raw,
            announced: false,
            waiting: true,
            probing: false,
            departed: None,
        }
    }
    /// The launch request carried it and the host seated it.
    pub fn launched(&mut self) {
        (self.announced, self.waiting) = (true, false);
    }
    /// Poll physical link and the pending alternate-form probe. A probe reserves a raw
    /// slot but never promotes a typed slot. True: close SDL handles, then `returned`.
    pub fn link(
        &mut self,
        connected: bool,
        reconnecting: bool,
        refused: &mut std::collections::HashSet<u32>,
        slots: &mut SlotTable,
    ) -> bool {
        if connected {
            return (self.probing || matches!(self.lane, Lane::Typed { .. }))
                && slots.available_for(&self.arrival.identity).is_some();
        }
        // A host refusal lasts only until this physical link disconnects, including
        // a disconnect that immediately starts probing the alternate form.
        if self.lane == Lane::Fallback {
            self.lost(refused, slots);
        }
        if reconnecting {
            self.probing = self.lane == Lane::Raw;
            return false;
        }
        self.probing = false;
        if self.lane == Lane::Raw {
            self.lost(refused, slots);
        }
        false
    }
    /// A reply or error for a batch holding the raw return: play typed through SDL instead
    /// of leaving a pad that does nothing. True when it fell back.
    pub fn return_refused(
        &mut self,
        arrivals: &[ControllerArrival],
        refused: &mut std::collections::HashSet<u32>,
    ) -> bool {
        let mine = arrivals.iter().any(|a| {
            a.raw.is_some()
                && a.identity == self.arrival.identity
                && a.slot == self.arrival.slot
                && a.generation == self.arrival.generation
        });
        if !(self.waiting && mine) {
            return false;
        }
        (self.lane, self.waiting) = (Lane::Fallback, false);
        refused.clear();
        true
    }
    /// The active raw controller is excluded from SDL. Once raw probing fails, both
    /// physical buses may open through SDL so a failed raw lane cannot strand input.
    pub fn refusal(&self) -> Option<RawPad> {
        match self.lane {
            Lane::Raw => Some(self.pad.clone()),
            Lane::Typed { .. } | Lane::Fallback => None,
        }
    }
    /// Neither raw form opened: stop refusing it, so the next scan can open it another way.
    /// Its slot is free for another controller until it comes back.
    pub fn lost(&mut self, refused: &mut std::collections::HashSet<u32>, slots: &mut SlotTable) {
        if self.lane == Lane::Raw && self.announced {
            self.departed = Some((self.arrival.slot, self.arrival.generation));
        }
        let joined = self.lane != Lane::Raw || self.waiting;
        (self.lane, self.waiting, self.probing) = (Lane::Typed { joined }, false, false);
        refused.clear();
        slots.leave_arrival(&self.arrival);
    }
    /// Raw again at `paths`: the SDL ids it had are refused again. If it played typed
    /// meanwhile, or another controller took its slot, it is announced (in its slot if still
    /// free, else the lowest free one) with the next generation, carrying its offer;
    /// otherwise the host slot is still raw and input resumes at once, as in 0.4.1.
    pub fn returned(
        &mut self,
        refused: &mut std::collections::HashSet<u32>,
        slots: &mut SlotTable,
        sdl_ids: &[u32],
        paths: Vec<PathBuf>,
    ) {
        refused.extend(sdl_ids);
        if !paths.is_empty() {
            self.pad.paths = paths;
        }
        let joined = self.lane == Lane::Typed { joined: true };
        self.lane = Lane::Raw;
        self.probing = false;
        if !joined && slots.rejoin(&self.arrival.identity) {
            return;
        }
        if let Some((slot, generation)) = slots.join(&self.arrival.identity) {
            (self.arrival.slot, self.arrival.generation) = (slot, generation);
            (self.announced, self.waiting) = (false, true);
        }
    }
    /// The arrival to send with `Action::Controllers`, once.
    pub fn announce(&mut self) -> Option<ControllerArrival> {
        (self.present() && !std::mem::replace(&mut self.announced, true))
            .then(|| self.arrival.clone())
    }
    pub fn seated(&mut self, slot: u8, generation: u64) {
        if (slot, generation) == (self.arrival.slot, self.arrival.generation) {
            self.waiting = false;
        }
    }
    /// The host seated this raw offer on a typed pad (the game's controller type): it
    /// takes no raw input there, so the pad plays typed through SDL, as when refused. True
    /// when it fell back.
    pub fn seated_typed(
        &mut self,
        slot: u8,
        generation: u64,
        refused: &mut std::collections::HashSet<u32>,
    ) -> bool {
        if self.lane != Lane::Raw
            || (slot, generation) != (self.arrival.slot, self.arrival.generation)
        {
            return false;
        }
        (self.lane, self.waiting) = (Lane::Fallback, false);
        refused.clear();
        true
    }
    /// Raw HID input may be sent.
    pub fn ready(&self) -> bool {
        self.lane == Lane::Raw && !self.waiting && !self.probing
    }
    /// Physically here on the raw lane, ready or not (waiting for a seat, or probing).
    pub fn present(&self) -> bool {
        self.lane == Lane::Raw
    }
    /// The host was told it left: a return needs a fresh seat, not its old generation.
    pub fn reseat(&mut self) {
        if let Lane::Typed { .. } = self.lane {
            self.lane = Lane::Typed { joined: true };
        }
    }
    /// The departure `lost` recorded, once.
    pub fn take_departed(&mut self) -> Option<(u8, u64)> {
        self.departed.take()
    }
}
/// The arrival for a pad SDL opened. None: it is the relayed DualSense on the raw lane (refused).
pub fn seat_pad(
    slots: &mut SlotTable,
    raw: Option<&mut RawLane>,
    identity: String,
    kind: ControllerType,
    capabilities: ArrivalCapabilities,
) -> Result<Option<ControllerArrival>> {
    if let Some(raw) = raw.filter(|r| r.arrival.identity == identity) {
        match raw.lane {
            Lane::Raw => return Ok(None),
            Lane::Typed { .. } => raw.lane = Lane::Typed { joined: true },
            Lane::Fallback => {}
        }
    }
    let Some((slot, generation)) = slots.join(&identity) else {
        anyhow::bail!("every controller slot is in use");
    };
    Ok(Some(ControllerArrival {
        slot,
        generation,
        kind,
        identity,
        capabilities,
        raw: None,
    }))
}

struct Seat {
    identity: String,
    generation: u64,
    present: bool,
}
/// Slots for this device's controllers, numbered as a console numbers players.
pub struct SlotTable {
    seats: [Option<Seat>; MAX_CONTROLLER_SLOTS],
    /// Slots the host takes: four for an older host, every slot for one listing input-v2.
    limit: usize,
}
impl Default for SlotTable {
    fn default() -> Self {
        Self {
            seats: Default::default(),
            limit: LEGACY_CONTROLLER_SLOTS,
        }
    }
}
impl SlotTable {
    /// Lets controllers take slots up to `n` (at most `MAX_CONTROLLER_SLOTS`).
    pub fn set_limit(&mut self, n: usize) {
        self.limit = n.clamp(1, MAX_CONTROLLER_SLOTS);
    }
    /// A controller whose slot no other took since gets it back; any other the lowest slot
    /// whose controller is gone or that was never used. With nobody playing, the lowest
    /// slot, whatever its old one. None: all are in use.
    pub fn join(&mut self, identity: &str) -> Option<(u8, u64)> {
        let index = self.available_for(identity)?;
        // An old seat elsewhere is not its own any more.
        if let Some(old) = self.own(identity).filter(|&i| i != index)
            && let Some(seat) = &mut self.seats[old]
        {
            seat.identity.clear();
        }
        let generation = self.seats[index].as_ref().map_or(0, |s| s.generation) + 1;
        self.seats[index] = Some(Seat {
            identity: identity.into(),
            generation,
            present: true,
        });
        Some((index as u8, generation))
    }
    /// Back in its own slot with the same generation, if no other controller took it and,
    /// with nobody playing, that slot is the lowest.
    pub fn rejoin(&mut self, identity: &str) -> bool {
        let Some(index) = self.own(identity).filter(|&i| i == 0 || self.playing()) else {
            return false;
        };
        self.seats[index]
            .as_mut()
            .map(|s| s.present = true)
            .is_some()
    }
    fn available_for(&self, identity: &str) -> Option<usize> {
        let own = self.own(identity).filter(|_| self.playing());
        own.filter(|&i| i < self.limit).or_else(|| {
            self.seats[..self.limit]
                .iter()
                .position(|s| s.as_ref().is_none_or(|s| !s.present))
        })
    }
    fn own(&self, identity: &str) -> Option<usize> {
        self.seats
            .iter()
            .position(|s| s.as_ref().is_some_and(|s| s.identity == identity))
    }
    /// Some controller is present.
    fn playing(&self) -> bool {
        self.seats.iter().flatten().any(|s| s.present)
    }
    /// SDL may already own a newer generation of this same controller when
    /// its old raw link disconnects. Only release the seat the link owned.
    fn leave_arrival(&mut self, arrival: &ControllerArrival) {
        if let Some(seat) = &mut self.seats[usize::from(arrival.slot)]
            && seat.generation == arrival.generation
            && seat.identity == arrival.identity
        {
            seat.present = false;
        }
    }
    pub fn leave(&mut self, identity: &str) {
        if let Some(seat) = self
            .seats
            .iter_mut()
            .flatten()
            .find(|s| s.identity == identity)
        {
            seat.present = false;
        }
    }
}

/// A controller refused on its own waits this long before it is announced again.
const RETRY: Duration = Duration::from_secs(5);
/// The typed controllers of a refused `Action::Controllers` batch, announced again one per
/// request, so one refusal does not leave the others unannounced. A raw arrival is not
/// retried: its refusal falls back to the typed lane, which announces it anew.
#[derive(Default)]
pub struct Retries {
    waiting: Vec<(ControllerArrival, Instant)>,
}
impl Retries {
    pub fn refused(&mut self, batch: &[ControllerArrival], now: Instant) {
        let due = if batch.len() > 1 { now } else { now + RETRY };
        for arrival in batch.iter().filter(|a| a.raw.is_none()) {
            self.waiting.retain(|(a, _)| a.identity != arrival.identity);
            self.waiting.push((arrival.clone(), due));
        }
    }
    /// Each due arrival as its own batch; one no longer `current` (its pad left or
    /// rejoined) is forgotten.
    pub fn due(
        &mut self,
        now: Instant,
        current: impl Fn(&ControllerArrival) -> bool,
    ) -> Vec<Vec<ControllerArrival>> {
        let mut batches = vec![];
        self.waiting.retain(|(arrival, due)| {
            if current(arrival) && *due > now {
                return true;
            }
            if current(arrival) {
                batches.push(vec![arrival.clone()]);
            }
            false
        });
        batches
    }
}

/// What a physical pad can be told. `triggers` takes DualSense effect blocks (11 bytes or empty).
pub trait PadOutput {
    fn rumble(&mut self, strong: u16, weak: u16, ms: u32);
    fn trigger_rumble(&mut self, left: u16, right: u16, ms: u32);
    fn light(&mut self, rgb: [u8; 3]);
    fn player(&mut self, mask: u8);
    fn triggers(&mut self, left: &[u8], right: &[u8]);
}
/// Decides which typed feedback reaches a pad: the right generation, and no rewrite of
/// an unchanged state (rumble carries a lease, so it is always applied).
#[derive(Default)]
pub struct FeedbackRouter {
    last: std::collections::HashMap<(u8, std::mem::Discriminant<Feedback>), Feedback>,
}
impl FeedbackRouter {
    /// `current`: the generation of the pad seated in `slot`; None drops the feedback.
    pub fn route(
        &mut self,
        slot: u8,
        generation: u64,
        feedback: &Feedback,
        current: Option<u64>,
        out: &mut dyn PadOutput,
    ) {
        if current != Some(generation) {
            return;
        }
        match feedback {
            Feedback::Rumble {
                strong,
                weak,
                duration_ms,
            } => return out.rumble(*strong, *weak, (*duration_ms).into()),
            Feedback::TriggerRumble {
                left,
                right,
                duration_ms,
            } => return out.trigger_rumble(*left, *right, (*duration_ms).into()),
            Feedback::Light { .. }
            | Feedback::PlayerLeds { .. }
            | Feedback::AdaptiveTriggers { .. } => {}
            Feedback::HdHaptics { .. } | Feedback::RawHid { .. } | Feedback::LayoutMotion => return,
        }
        let key = (slot, std::mem::discriminant(feedback));
        if self.last.get(&key) == Some(feedback) {
            return;
        }
        match feedback {
            Feedback::Light { rgb } => out.light(*rgb),
            Feedback::PlayerLeds { mask } => out.player(*mask),
            Feedback::AdaptiveTriggers { left, right } => out.triggers(left, right),
            _ => unreachable!("handled above"),
        }
        self.last.insert(key, feedback.clone());
    }
    /// On leave, focus loss and disconnect: the next state for `slot` applies again.
    pub fn forget(&mut self, slot: u8) {
        self.last.retain(|(s, _), _| *s != slot);
    }
}
/// A pad's typed rumble, for the log: true when it starts after a quiet stretch, so the log
/// gets one line per stretch, not one per lease renewal.
#[derive(Default)]
pub struct RumbleLog {
    last: Option<Instant>,
}
impl RumbleLog {
    const QUIET: Duration = Duration::from_secs(2);
    pub fn starts(&mut self, strength: u32, now: Instant) -> bool {
        if strength == 0 {
            return false;
        }
        let quiet = self
            .last
            .is_none_or(|at| now.duration_since(at) >= Self::QUIET);
        self.last = Some(now);
        quiet
    }
}
/// DualSense player lights to an SDL player index: no light is -1, otherwise the number
/// of lit LEDs minus one, clamped to 0..=3 (PS5 lights 1, 2, 3 and 4 LEDs for players 1 to 4).
pub fn player_index(mask: u8) -> i32 {
    match (mask & 0x1f).count_ones() {
        0 => -1,
        lit => (lit as i32 - 1).min(3),
    }
}
/// SDL's PS5 effect packet (`DS5EffectsState_t`, the USB output report without its id):
/// byte 0 bit 0x04 enables the right trigger effect at 10..21, bit 0x08 the left at 21..32.
/// Each side is empty or 11 bytes (`Feedback::validate`).
pub fn ds5_trigger_effect(left: &[u8], right: &[u8]) -> [u8; 47] {
    let mut packet = [0; 47];
    if !right.is_empty() {
        packet[0] |= 0x04;
        packet[10..21].copy_from_slice(right);
    }
    if !left.is_empty() {
        packet[0] |= 0x08;
        packet[21..32].copy_from_slice(left);
    }
    packet
}
