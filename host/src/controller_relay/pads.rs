//! Every connected controller, found and read through a `PadSource` (SDL3: `pads_sdl`).
//! Main thread only. The source only reads into a `PadReading`; everything with a rule is
//! pure and tested (`pad_rules`). `pads_raw_join` is the raw lane of the host's own relay.
use crate::input_latency::{PadRead, PadReads};
use anyhow::Result;
use myinput::{
    ArrivalCapabilities, ControllerArrival, ControllerBattery, ControllerSnapshot, ControllerState,
    ControllerType, DualSenseHidOffer, EmulatorKind, Feedback, MAX_CONTROLLER_SLOTS, MotionFrame,
    TouchContact,
};
use sdl3::sys::everything::*;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// One read of a pad. `buttons` holds SDL buttons as `1 << SDL_GamepadButton`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PadReading {
    pub buttons: u32,
    pub sticks: [f32; 4],
    pub right_stick_touched: bool,
    pub triggers: [f32; 2],
    pub dpad: [i8; 2],
    pub gyro: Option<[f32; 3]>,
    pub accel: Option<[f32; 3]>,
    pub touches: Vec<TouchContact>,
    /// A two-trackpad pad's contacts instead of `touches`; `id` is the surface, 0 left.
    pub trackpads: Vec<TouchContact>,
    /// When the motion was read, nanoseconds since the reader started; above zero.
    pub timestamp_ns: u64,
    /// The pad's battery, when SDL knows its level.
    pub battery: Option<ControllerBattery>,
}

/// SDL button to canonical bit. 11 and 12 come from the trigger axes; 13 and 14 are what
/// `virtual_dualsense::encode_input` reads as touchpad click and mute (Xbox: Share).
const CANONICAL: [(SDL_GamepadButton, u32); 17] = [
    (SDL_GAMEPAD_BUTTON_SOUTH, 0),
    (SDL_GAMEPAD_BUTTON_EAST, 1),
    (SDL_GAMEPAD_BUTTON_WEST, 2),
    (SDL_GAMEPAD_BUTTON_NORTH, 3),
    (SDL_GAMEPAD_BUTTON_LEFT_SHOULDER, 4),
    (SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER, 5),
    (SDL_GAMEPAD_BUTTON_BACK, 6),
    (SDL_GAMEPAD_BUTTON_START, 7),
    (SDL_GAMEPAD_BUTTON_GUIDE, 8),
    (SDL_GAMEPAD_BUTTON_LEFT_STICK, 9),
    (SDL_GAMEPAD_BUTTON_RIGHT_STICK, 10),
    (SDL_GAMEPAD_BUTTON_TOUCHPAD, 13),
    (SDL_GAMEPAD_BUTTON_MISC1, 14),
    (SDL_GAMEPAD_BUTTON_RIGHT_PADDLE1, 16),
    (SDL_GAMEPAD_BUTTON_LEFT_PADDLE1, 17),
    (SDL_GAMEPAD_BUTTON_RIGHT_PADDLE2, 18),
    (SDL_GAMEPAD_BUTTON_LEFT_PADDLE2, 19),
];

pub fn to_state(reading: &PadReading) -> ControllerState {
    let mut buttons = CANONICAL
        .iter()
        .filter(|(sdl, _)| reading.buttons >> sdl.0 & 1 != 0)
        .fold(0, |bits, (_, canonical)| bits | 1 << canonical);
    let triggers = reading.triggers.map(|t| t.clamp(0., 1.));
    for (i, t) in triggers.iter().enumerate() {
        if *t > 0.125 {
            buttons |= 1 << (11 + i);
        }
    }
    let s = reading.sticks.map(|v| v.clamp(-1., 1.));
    let clamp = |v: Option<[f32; 3]>, limit: f32| v.map(|a| a.map(|n| n.clamp(-limit, limit)));
    let moving = reading.gyro.is_some() || reading.accel.is_some();
    ControllerState {
        buttons,
        // SDL and the canonical state both have +Y down, as evdev does.
        left_stick: [s[0], s[1]],
        right_stick: [s[2], s[3]],
        right_stick_touched: reading.right_stick_touched,
        triggers,
        dpad: reading.dpad,
        gyro: clamp(reading.gyro, 40.),
        acceleration: clamp(reading.accel, 160.),
        motion_frame: moving.then_some(MotionFrame::Controller),
        motion_timestamp_ns: moving.then_some(reading.timestamp_ns.max(1)),
        touchpad: contacts(&reading.touches),
        trackpads: contacts(&reading.trackpads),
        battery: reading.battery.map(|b| ControllerBattery {
            percent: b.percent.min(100),
            ..b
        }),
    }
}

/// At most two contacts, ids 0 and 1, in range.
fn contacts(touches: &[TouchContact]) -> Vec<TouchContact> {
    touches
        .iter()
        .filter(|t| t.id < 2)
        .take(2)
        .map(|t| TouchContact {
            id: t.id,
            x: t.x.clamp(0., 1.),
            y: t.y.clamp(0., 1.),
            pressure: t.pressure.clamp(0., 1.),
        })
        .collect()
}

/// D-pad from SDL's four d-pad buttons: -1 is left and up, as `linux.rs` reads ABS_HAT0.
pub fn dpad(sdl_buttons: u32) -> [i8; 2] {
    let on = |b: SDL_GamepadButton| i8::from(sdl_buttons >> b.0 & 1 != 0);
    [
        on(SDL_GAMEPAD_BUTTON_DPAD_RIGHT) - on(SDL_GAMEPAD_BUTTON_DPAD_LEFT),
        on(SDL_GAMEPAD_BUTTON_DPAD_DOWN) - on(SDL_GAMEPAD_BUTTON_DPAD_UP),
    ]
}

pub use super::pad_rules::*;
pub use sdl::SdlSource;

#[path = "pads_raw_join.rs"]
mod raw_join;
#[path = "pads_sdl.rs"]
mod sdl;

/// What `Pads` needs from SDL, by SDL id. `SdlSource` is SDL itself; tests use a fake.
/// Every call runs on the thread that made the source (SDL's main-thread rule).
pub trait PadSource {
    /// Refresh every open pad's state (`SDL_UpdateGamepads`).
    fn update(&mut self);
    /// The gamepads listed now, with what is known without opening them.
    fn list(&mut self) -> Vec<(u32, PadIdInfo)>;
    /// Open `id`; it stays open until `close`.
    fn open(&mut self, id: u32) -> Result<OpenedPad>;
    fn connected(&self, id: u32) -> bool;
    fn close(&mut self, id: u32);
    fn read(&mut self, id: u32, timestamp_ns: u64) -> PadReading;
    fn set_motion(&mut self, id: u32, on: bool);
    // Output: false when the pad does not take it.
    fn rumble(&mut self, id: u32, strong: u16, weak: u16, ms: u32) -> bool;
    fn trigger_rumble(&mut self, id: u32, left: u16, right: u16, ms: u32) -> bool;
    fn light(&mut self, id: u32, rgb: [u8; 3]) -> bool;
    fn player(&mut self, id: u32, index: i32) -> bool;
    fn effect(&mut self, id: u32, packet: &[u8]) -> bool;
    /// Why the last call failed, for the log.
    fn error(&self) -> String;
}
/// What an open pad says about itself.
pub struct OpenedPad {
    pub vendor: u16,
    pub product: u16,
    pub kind: ControllerType,
    /// Empty serials are None.
    pub serial: Option<String>,
    pub capabilities: ArrivalCapabilities,
}

/// One open pad as a `PadOutput`. A call the pad does not support is logged once per kind.
struct SdlOutput<'a> {
    pad: &'a mut Pad,
    source: &'a mut dyn PadSource,
}
impl SdlOutput<'_> {
    fn started(&mut self, strength: u32, name: &str) {
        if self.pad.rumble_log.starts(strength, Instant::now()) {
            let a = &self.pad.arrival;
            eprintln!("MyGS input: {name} on slot {} ({:?})", a.slot, a.kind);
        }
    }
    fn check(&mut self, kind: u8, name: &str, done: bool) {
        if !done && self.pad.unsupported & 1 << kind == 0 {
            self.pad.unsupported |= 1 << kind;
            eprintln!(
                "MyGS input: slot {} does not take {name}: {}",
                self.pad.arrival.slot,
                self.source.error()
            );
        }
    }
}
impl PadOutput for SdlOutput<'_> {
    fn rumble(&mut self, strong: u16, weak: u16, ms: u32) {
        self.started(u32::from(strong) + u32::from(weak), "rumble");
        let done = self.source.rumble(self.pad.id, strong, weak, ms);
        self.check(0, "rumble", done);
    }
    fn trigger_rumble(&mut self, left: u16, right: u16, ms: u32) {
        self.started(u32::from(left) + u32::from(right), "trigger rumble");
        let done = self.source.trigger_rumble(self.pad.id, left, right, ms);
        self.check(1, "trigger rumble", done);
    }
    fn light(&mut self, rgb: [u8; 3]) {
        let done = self.source.light(self.pad.id, rgb);
        self.check(2, "lights", done);
    }
    fn player(&mut self, mask: u8) {
        let done = self.source.player(self.pad.id, player_index(mask));
        self.check(3, "player lights", done);
    }
    fn triggers(&mut self, left: &[u8], right: &[u8]) {
        if !matches!(
            self.pad.arrival.kind,
            ControllerType::Dualsense | ControllerType::DualsenseEdge
        ) {
            return;
        }
        let packet = ds5_trigger_effect(left, right);
        let done = self.source.effect(self.pad.id, &packet);
        self.check(4, "trigger effects", done);
    }
}

/// The join press is replayed this long after the seat: the host has just made the game's
/// pad, and the game sees a new device only once it has opened it.
#[cfg(not(test))]
const JOIN_PRESS_DELAY: Duration = Duration::from_millis(300);
#[cfg(test)]
const JOIN_PRESS_DELAY: Duration = Duration::from_millis(40);
/// How long the replayed join press is held: the relay polls every millisecond, and a
/// game that samples once a frame misses a one-poll press (seen as a lost first press).
#[cfg(not(test))]
const JOIN_PRESS_HOLD: Duration = Duration::from_millis(150);
#[cfg(test)]
const JOIN_PRESS_HOLD: Duration = Duration::from_millis(60);
/// One join edge belongs to one seat generation. Start its delay on the first
/// seated read and suppress the live edge until the game can see the new pad.
struct JoinPress {
    buttons: u32,
    replay_at: Option<Instant>,
}

impl JoinPress {
    fn apply(pending: &mut Option<Self>, now: Instant, live: u32) -> u32 {
        let Some(press) = pending else { return live };
        let from = *press.replay_at.get_or_insert(now + JOIN_PRESS_DELAY);
        if now < from {
            live & !press.buttons
        } else if now < from + JOIN_PRESS_HOLD {
            live | press.buttons
        } else {
            *pending = None;
            live
        }
    }
}

struct Pad {
    id: u32,
    arrival: ControllerArrival,
    announced: bool,
    /// SDL's device node, for `JoinOnPress`.
    path: Option<String>,
    /// Waiting for a fresh press (`JoinOnPress`): the buttons held at the last read. Seated
    /// at open: `Some(0)` until its second gate check, `Some(u32::MAX)` after a Leave or a
    /// refusal (it waits to be plugged in again).
    waiting: Option<u32>,
    /// `Pads::due_scans` when it opened.
    opened_at: u64,
    press: Option<JoinPress>,
    /// `SdlOutput` kinds this pad refused, one bit each, so each is logged once.
    unsupported: u8,
    rumble_log: RumbleLog,
    /// Its trackpads, announced once the host takes them (`Pads::allow_trackpads`).
    trackpads: u8,
}
struct SeatedPad {
    generation: u64,
    emulator_motion: bool,
    layout_motion_until: Option<Instant>,
    motion_enabled: bool,
}

pub struct PadsUpdate {
    /// Not yet announced to the host: send each batch with its own `Action::Controllers`.
    pub arrived: Vec<Vec<ControllerArrival>>,
    /// Pads the host has seated, with motion where the emulator or layout needs it.
    pub snapshots: Vec<ControllerSnapshot>,
    /// When each of these snapshots was read on this machine.
    pub reads: PadReads,
    /// A raw-capable DualSense appeared for the raw lane: open it off the tick, then `raw_opened`.
    pub open_raw: bool,
    /// Announced pads (slot, generation) that left since the last poll, on either lane,
    /// seated or not. Send before `arrived`: a new pad may take the same slot.
    pub departed: Vec<(u8, u64)>,
    /// The host's relay: a DualSense joined by its press. Open this hidraw node off the
    /// tick, then `raw_joined`.
    pub raw_join: Option<PathBuf>,
}
/// A raw-capable DualSense plugged in during play.
#[derive(Clone, Copy, PartialEq)]
enum Hotplug {
    /// Raw lane switched off, already taken, or its open failed: SDL reads it typed.
    Off,
    Ready,
    /// Asked for; SDL leaves raw-capable DualSense pads alone until `raw_opened`.
    Opening,
}
/// The host's own relay: a pad waits, and is announced on a fresh button press (one not
/// already held when it was opened or when it left) made while Join with controller is armed
/// (`Pads::arm`). The function says whether a device node is this session's emulator:
/// Some(true) is never opened, None (unknown) is tried again on the next scan. Waiting pads
/// are only read; nothing is sent to them. `seat_at_open` (local takeover): every pad is
/// announced as it opens, with no press and no replayed join press; the gate still applies.
///
/// Seated at open, a pad is announced once the gate is checked again one scan later (an
/// emulator's grant can come after SDL listed its node), in udev order (event node number).
/// `native`: (vendor, product) pairs never opened, left to the game (a pad family that stays
/// native under local takeover).
pub struct JoinOnPress {
    pub emulator: Box<IsEmulator>,
    pub seat_at_open: bool,
    pub native: Vec<(u16, u16)>,
}
/// Whether a device node (None: SDL gave no path) is an emulator; None when unknown.
pub type IsEmulator = dyn Fn(Option<&str>) -> Option<bool>;
/// The SDL gamepad subsystem, the open pads and their slots.
pub struct Pads {
    pads: Vec<Pad>,
    raw: Option<RawLane>,
    /// SDL ids refused as the relayed DualSense: never opened, never asked again.
    refused: std::collections::HashSet<u32>,
    slots: SlotTable,
    /// Per slot: which generation can send, and what needs motion from it.
    seated: [Option<SeatedPad>; MAX_CONTROLLER_SLOTS],
    scanned: Option<Instant>,
    start: Instant,
    router: FeedbackRouter,
    retries: Retries,
    hotplug: Hotplug,
    open_raw: bool,
    departed: Vec<(u8, u64)>,
    /// The caller sends departures to the host (`report_departures`): a raw pad that left
    /// is seated afresh when it returns, since the host no longer holds its seat.
    reports_departures: bool,
    /// Another listed pad waits for its open: scan again next poll.
    pending: bool,
    /// SDL ids whose open failed: tried again on the next 250 ms scan.
    failed: std::collections::HashSet<u32>,
    /// Holds `sys/class/hidraw` and `dev`: `/` outside tests.
    root: PathBuf,
    source: Box<dyn PadSource>,
    join: Option<JoinOnPress>,
    /// Scans run on their 250 ms schedule.
    due_scans: u64,
    /// `JoinOnPress`: presses join only until then (`arm`).
    armed: Option<Instant>,
    raw_join: raw_join::RawJoin,
    /// The host lists `TRACKPADS_CAPABILITY`: trackpads are announced and sent.
    trackpads: bool,
    layouts: bool,
}
impl Pads {
    /// Main thread only. `raw` is the relayed DualSense and its hidraw node: it joins
    /// first (slot 0) and SDL never opens it; its input stays raw HID. `hotplug`: without
    /// one, a raw-capable DualSense plugged in later takes the raw lane.
    pub fn open(raw: Option<(DualSenseHidOffer, &Path)>, hotplug: bool) -> Result<Self> {
        Self::with_source(Box::new(SdlSource::open()?), raw, hotplug, Path::new("/"))
    }
    /// `open` over any `PadSource`, with sysfs and `/dev` under `root`.
    pub fn with_source(
        source: Box<dyn PadSource>,
        raw: Option<(DualSenseHidOffer, &Path)>,
        hotplug: bool,
        root: &Path,
    ) -> Result<Self> {
        Self::build(source, raw, hotplug, root, None)
    }
    /// The host's relay over `source`: pads join on a fresh press while armed (`arm`), and
    /// only then may a DualSense take the raw lane (`pads_raw_join`).
    pub fn join_on_press(
        source: Box<dyn PadSource>,
        root: &Path,
        join: JoinOnPress,
    ) -> Result<Self> {
        Self::build(source, None, false, root, Some(join))
    }
    fn build(
        source: Box<dyn PadSource>,
        raw: Option<(DualSenseHidOffer, &Path)>,
        hotplug: bool,
        root: &Path,
        join: Option<JoinOnPress>,
    ) -> Result<Self> {
        let mut slots = SlotTable::default();
        if join.is_some() {
            slots.set_limit(MAX_CONTROLLER_SLOTS); // the host's own relay: no older host to spare
        }
        let raw = match raw {
            Some((offer, hidraw)) => Some(raw_lane(&mut slots, root, offer, hidraw)?),
            None => None,
        };
        let mut pads = Self {
            pads: vec![],
            raw,
            refused: Default::default(),
            slots,
            seated: Default::default(),
            scanned: None,
            start: Instant::now(),
            router: FeedbackRouter::default(),
            retries: Retries::default(),
            hotplug: if hotplug {
                Hotplug::Ready
            } else {
                Hotplug::Off
            },
            open_raw: false,
            departed: vec![],
            reports_departures: join.is_some(),
            pending: false,
            failed: Default::default(),
            root: root.to_path_buf(),
            source,
            join,
            due_scans: 0,
            armed: None,
            raw_join: Default::default(),
            trackpads: false,
            layouts: false,
        };
        // Before play every pad present opens now, so the launch request names them all.
        while pads.scan() {}
        Ok(pads)
    }
    /// No pad waits for its second check before it plays (seated at open), and none waits to
    /// be opened: the host has every pad present.
    pub fn settled(&self) -> bool {
        !self.pending && self.pads.iter().all(|p| p.waiting != Some(0))
    }
    /// No pad plays, opens or may join by a press: this turn's reads reach nobody.
    pub fn idle(&self) -> bool {
        !self.pending
            && self.raw.is_none()
            && self.raw_join.pad.is_none()
            && self.join.as_ref().is_some_and(|join| !join.seat_at_open)
            && self.armed.is_none_or(|until| Instant::now() >= until)
            && self.pads.iter().all(|pad| pad.waiting.is_some())
    }
    /// The caller sends `PadsUpdate::departed` to the host (the controllers role).
    pub fn report_departures(&mut self) {
        self.reports_departures = true;
    }
    /// The host takes every wire slot (it lists input-v2): pads past four may join. Pads
    /// refused while four played join on the next scan.
    pub fn allow_all_slots(&mut self) {
        self.slots.set_limit(MAX_CONTROLLER_SLOTS);
    }
    pub fn allow_layouts(&mut self) {
        self.layouts = true;
    }

    /// The host takes trackpads (it lists `TRACKPADS_CAPABILITY`). Call before the launch
    /// request or the first poll: pads not yet announced announce theirs.
    pub fn allow_trackpads(&mut self) {
        self.trackpads = true;
        for pad in self.pads.iter_mut().filter(|p| !p.announced) {
            pad.arrival.capabilities.trackpads = pad.trackpads;
        }
    }
    /// Every controller, the raw-lane one included, for the launch request.
    pub fn arrivals(&self) -> Vec<ControllerArrival> {
        self.raw
            .iter()
            .filter(|r| r.present())
            .map(|r| r.arrival.clone())
            .chain(
                self.pads
                    .iter()
                    .filter(|p| p.waiting.is_none())
                    .map(|p| p.arrival.clone()),
            )
            .collect()
    }
    /// Poll the raw link every HID tick, reserving it during an alternate-form probe.
    /// On a successful open SDL lets go before any resumed raw feedback can be sent.
    pub fn raw_link(&mut self, connected: bool, reconnecting: bool, hidraw: &Path) {
        let Some(raw) = &mut self.raw else {
            return;
        };
        let returned = raw.link(connected, reconnecting, &mut self.refused, &mut self.slots);
        let departed = raw.take_departed();
        if departed.is_some() && self.reports_departures {
            raw.reseat();
        }
        self.departed.extend(departed);
        if returned {
            let identity = raw.arrival.identity.clone();
            let ids = close_identity(
                &mut self.pads,
                &mut self.router,
                &mut self.departed,
                self.source.as_mut(),
                &identity,
            );
            let paths = raw_paths(&self.root, hidraw);
            raw.returned(&mut self.refused, &mut self.slots, &ids, paths);
            eprintln!("MyGS input: controller back on raw lane");
        }
    }
    /// The open `PadsUpdate::open_raw` asked for. Some: that DualSense now holds the raw
    /// lane, in a slot by the rules, announced with its offer on the next poll. None (it
    /// failed): SDL reads raw-capable DualSense pads typed from now on.
    pub fn raw_opened(&mut self, opened: Option<(DualSenseHidOffer, &Path)>) -> Result<()> {
        self.hotplug = Hotplug::Off;
        let Some((offer, hidraw)) = opened else {
            return Ok(());
        };
        let raw = raw_lane(&mut self.slots, &self.root, offer, hidraw)?;
        // The same controller may have been playing typed (by Bluetooth) until now.
        let ids = close_identity(
            &mut self.pads,
            &mut self.router,
            &mut self.departed,
            self.source.as_mut(),
            &raw.arrival.identity,
        );
        self.refused.extend(ids);
        eprintln!(
            "MyGS input: DualSense in slot {} (raw lane)",
            raw.arrival.slot
        );
        self.raw = Some(raw);
        Ok(())
    }
    /// The host refused an `Action::Controllers` batch, or it was not delivered. A raw
    /// return in it falls back to the typed lane, so the pad still plays; the others are
    /// announced again (`Retries`).
    pub fn not_seated(&mut self, arrivals: &[ControllerArrival]) {
        if self.join.is_some() {
            self.raw_refused(arrivals);
            // Joined by a press and refused (every seat taken): it waits for another press.
            let refused = |p: &Pad| {
                arrivals
                    .iter()
                    .any(|a| (a.slot, a.generation) == (p.arrival.slot, p.arrival.generation))
            };
            for pad in self.pads.iter_mut().filter(|p| refused(p)) {
                (pad.announced, pad.waiting, pad.press) = (false, Some(u32::MAX), None);
            }
            return;
        }
        self.retries.refused(arrivals, Instant::now());
        if let Some(raw) = &mut self.raw
            && raw.return_refused(arrivals, &mut self.refused)
        {
            eprintln!("MyGS input: controller stays on SDL until it is plugged in again");
        }
    }
    /// The raw pad's slot and generation, including while it waits for seating.
    pub fn raw_slot(&self) -> Option<(u8, u64)> {
        self.raw
            .as_ref()
            .map(|raw| (raw.arrival.slot, raw.arrival.generation))
    }
    /// Raw HID input may go to the host (not while typed, nor before a return is seated).
    pub fn raw_ready(&self) -> bool {
        self.raw.as_ref().is_none_or(RawLane::ready)
    }
    /// (slot, generation) of every controller physically here, the raw-lane one first,
    /// whether or not the host has seated it or raw input may flow yet.
    pub fn present(&self) -> Vec<(u8, u64)> {
        self.raw
            .iter()
            .filter(|r| r.present())
            .map(|r| &r.arrival)
            .chain(self.pads.iter().map(|p| &p.arrival))
            .map(|a| (a.slot, a.generation))
            .collect()
    }
    /// The launch request carried `arrivals()`; the host seated them before the game.
    pub fn launched(&mut self, emulators: &[(u8, EmulatorKind)]) {
        for pad in &mut self.pads {
            pad.announced = true;
        }
        if let Some(raw) = self.raw.as_mut().filter(|raw| raw.present()) {
            raw.launched();
        }
        let arrivals = self.arrivals();
        self.seated_in(&arrivals, emulators);
    }
    /// The host seated `arrivals` (launch, or a reply to `Action::Controllers`).
    pub fn seated_in(&mut self, arrivals: &[ControllerArrival], emulators: &[(u8, EmulatorKind)]) {
        // A raw offer seated on another kind than DualSense was taken typed (the game's
        // controller type): raw reports there would be dropped, so it plays typed.
        let typed: Vec<ControllerArrival> = arrivals
            .iter()
            .filter(|a| {
                a.raw.is_some()
                    && emulators
                        .iter()
                        .any(|&(slot, kind)| slot == a.slot && kind != EmulatorKind::Dualsense)
            })
            .cloned()
            .collect();
        if self.join.is_some() {
            self.raw_refused(&typed);
        } else if let Some(raw) = &mut self.raw
            && typed
                .iter()
                .any(|a| raw.seated_typed(a.slot, a.generation, &mut self.refused))
        {
            eprintln!(
                "MyGS input: DualSense plays typed: the game's controller type is not DualSense"
            );
        }
        for a in arrivals.iter().filter(|a| !typed.contains(a)) {
            if let Some(raw) = &mut self.raw {
                raw.seated(a.slot, a.generation);
            }
            // A late reply for a pad that left must not replace a newer pad's seat.
            let held = |b: &ControllerArrival| (b.slot, b.generation) == (a.slot, a.generation);
            let Some(pad) = self.pads.iter_mut().find(|p| held(&p.arrival)) else {
                continue;
            };
            if self.raw_join.pad == Some(pad.id) {
                // Admitted raw: HID owns input. A later link failure must not
                // inject the old joining press or leave SDL motion enabled.
                pad.press = None;
                continue;
            }
            let kind = emulators
                .iter()
                .find(|(s, _)| *s == a.slot)
                .map(|(_, k)| *k);
            let seat = &mut self.seated[usize::from(a.slot)];
            let emulator_motion = kind.is_some_and(EmulatorKind::has_motion);
            let layout_motion_until = seat
                .as_ref()
                .filter(|seat| seat.generation == a.generation)
                .and_then(|seat| seat.layout_motion_until);
            let motion_enabled =
                emulator_motion || layout_motion_until.is_some_and(|until| Instant::now() < until);
            *seat = Some(SeatedPad {
                generation: a.generation,
                emulator_motion,
                layout_motion_until,
                motion_enabled,
            });
            // shortcut: a live emulator type change refreshes its motion flag at the next seat reply.
            self.source.set_motion(pad.id, motion_enabled);
        }
    }
    /// Typed feedback for `slot`, to the pad seated there. `generation` None (an old host)
    /// means that pad's. The raw-lane DualSense is not in `pads` (or, on the host's relay,
    /// skipped), so its slot drops it: its feedback travels as raw HID.
    pub fn feedback(&mut self, slot: u8, generation: Option<u64>, feedback: &Feedback) {
        if matches!(feedback, Feedback::LayoutMotion) {
            if self.layouts
                && let Some(seat) = self
                    .seated
                    .get_mut(usize::from(slot))
                    .and_then(Option::as_mut)
                && generation == Some(seat.generation)
            {
                seat.layout_motion_until = Some(Instant::now() + Duration::from_secs(1));
            }
            return;
        }
        let raw = self.raw_join.pad;
        let mut pads = self.pads.iter_mut().filter(|p| Some(p.id) != raw);
        let Some(pad) = pads.find(|p| p.arrival.slot == slot) else {
            return;
        };
        let current = pad.arrival.generation;
        let generation = generation.unwrap_or(current);
        self.router.route(
            slot,
            generation,
            feedback,
            Some(current),
            &mut SdlOutput {
                pad,
                source: self.source.as_mut(),
            },
        );
    }
    /// The host's Join with controller: for `window`, a waiting pad's fresh press joins it.
    /// Outside it presses are ignored, so using the launcher with a pad never joins a game.
    pub fn arm(&mut self, window: Duration) {
        self.armed = Some(Instant::now() + window);
    }
    /// One pad leaves (the host's Leave on its row): its departure is sent, its motors stop
    /// and it waits for every button to be released and a fresh press, under a new generation
    /// so a late seat reply for the old one cannot revive it.
    pub fn leave(&mut self, slot: u8, generation: u64) {
        let Some(pad) = self.pads.iter_mut().find(|p| {
            (p.arrival.slot, p.arrival.generation) == (slot, generation) && p.waiting.is_none()
        }) else {
            return;
        };
        if pad.announced {
            self.departed.push((slot, generation));
        }
        self.raw_join
            .release(pad.id, &mut self.raw, &mut self.slots);
        if let Some(seat) = self.seated[usize::from(slot)].take()
            && seat.motion_enabled
        {
            self.source.set_motion(pad.id, false);
        }
        self.router.forget(slot);
        self.source.rumble(pad.id, 0, 0, 0);
        self.source.trigger_rumble(pad.id, 0, 0, 0);
        (pad.announced, pad.waiting, pad.press) = (false, Some(u32::MAX), None);
        self.slots.leave(&pad.arrival.identity);
        if let Some((slot, generation)) = self.slots.join(&pad.arrival.identity) {
            (pad.arrival.slot, pad.arrival.generation) = (slot, generation);
        }
    }
    /// Focus loss and teardown: motors off on every pad; lights and trigger effects stay
    /// and the next state the host sends applies again.
    pub fn stop_feedback(&mut self) {
        for pad in &self.pads {
            self.source.rumble(pad.id, 0, 0, 0);
            self.source.trigger_rumble(pad.id, 0, 0, 0);
        }
        for slot in 0..MAX_CONTROLLER_SLOTS as u8 {
            self.router.forget(slot);
        }
    }
    /// After the window pumped events, or alone when there is no window.
    pub fn poll(&mut self) -> Result<PadsUpdate> {
        self.source.update();
        let due = self
            .scanned
            .is_none_or(|at| at.elapsed() >= Duration::from_millis(250));
        if due {
            self.failed.clear();
        }
        if due {
            self.due_scans += 1;
        }
        if due || self.pending {
            self.pending = self.scan();
        }
        let mut arrived: Vec<_> = self
            .raw
            .as_mut()
            .and_then(RawLane::announce)
            .into_iter()
            .collect();
        let mut snapshots = vec![];
        let mut reads = PadReads::default();
        let timestamp_ns = self.start.elapsed().as_nanos() as u64;
        let mut emulators = vec![];
        let now = Instant::now();
        let armed = self.armed.is_some_and(|until| now < until);
        for pad in &mut self.pads {
            if self.raw_join.pad == Some(pad.id) {
                continue; // opening or on the raw lane: `RawLane` announces it
            }
            let at_open = self.join.as_ref().is_some_and(|j| j.seat_at_open);
            if let Some(held) = pad.waiting {
                let now = if at_open {
                    if held == u32::MAX || self.due_scans <= pad.opened_at {
                        continue;
                    }
                    0
                } else {
                    let now = self.source.read(pad.id, timestamp_ns).buttons;
                    pad.waiting = Some(now);
                    if !armed || now & !held == 0 {
                        continue;
                    }
                    now
                };
                // Checked again: an emulator's grant can come after SDL listed its node.
                if self
                    .join
                    .as_ref()
                    .is_some_and(|j| (j.emulator)(pad.path.as_deref()) != Some(false))
                {
                    emulators.push(pad.id);
                    continue;
                }
                pad.waiting = None;
                pad.press = (!at_open).then_some(JoinPress {
                    buttons: now & !held,
                    replay_at: None,
                });
                if !at_open
                    && self.raw.is_none()
                    && self.raw_join.ask(&self.root, self.join.as_ref(), pad)
                {
                    continue;
                }
            }
            if !pad.announced {
                pad.announced = true;
                arrived.push(pad.arrival.clone());
            }
            let a = &pad.arrival;
            // Held back until seated: for an unknown slot the host builds its plan's emulator.
            let Some(seat) = self.seated[usize::from(a.slot)]
                .as_mut()
                .filter(|seat| seat.generation == a.generation)
            else {
                continue;
            };
            let generation = seat.generation;
            let motion =
                seat.emulator_motion || seat.layout_motion_until.is_some_and(|until| now < until);
            if seat.motion_enabled != motion {
                self.source.set_motion(pad.id, motion);
                seat.motion_enabled = motion;
            }
            let mut reading = self.source.read(pad.id, timestamp_ns);
            reads[usize::from(a.slot)] = Some(PadRead {
                at: Instant::now(),
                generation,
            });
            let buttons = JoinPress::apply(&mut pad.press, now, reading.buttons);
            if reading.buttons != buttons {
                reading.buttons = buttons;
                reading.dpad = dpad(buttons);
            }
            if !self.layouts {
                reading.right_stick_touched = false;
            }
            if !motion {
                (reading.gyro, reading.accel) = (None, None);
            }
            if !self.trackpads {
                reading.trackpads.clear(); // an older host refuses the field
            }
            snapshots.push(ControllerSnapshot {
                slot: a.slot,
                generation,
                state: to_state(&reading),
            });
        }
        for id in emulators {
            self.drop_pad(id);
        }
        let pads = &self.pads;
        let retried = self.retries.due(Instant::now(), |arrival| {
            pads.iter().any(|pad| pad.arrival == *arrival)
        });
        let arrived = (!arrived.is_empty())
            .then_some(arrived)
            .into_iter()
            .chain(retried)
            .collect();
        Ok(PadsUpdate {
            arrived,
            snapshots,
            reads,
            open_raw: std::mem::take(&mut self.open_raw),
            departed: std::mem::take(&mut self.departed),
            raw_join: self.raw_join.node.take(),
        })
    }
    /// At most one `SDL_OpenGamepad` per call: SDL's joystick lock is held through the open
    /// (HIDAPI detection can take ~10 ms), and every pad's sampling waits on it. True when
    /// another listed pad still waits to be opened.
    fn scan(&mut self) -> bool {
        self.scanned = Some(Instant::now());
        let mut opened = false;
        let mut i = 0;
        while i < self.pads.len() {
            if self.source.connected(self.pads[i].id) {
                i += 1;
                continue;
            }
            let pad = self.pads.remove(i);
            self.source.close(pad.id);
            self.raw_join
                .release(pad.id, &mut self.raw, &mut self.slots);
            self.slots.leave(&pad.arrival.identity);
            self.router.forget(pad.arrival.slot);
            if pad.announced {
                self.departed
                    .push((pad.arrival.slot, pad.arrival.generation));
            }
            eprintln!("MyGS input: controller left slot {}", pad.arrival.slot);
        }
        let mut listed = self.source.list();
        if self.join.as_ref().is_some_and(|j| j.seat_at_open) {
            listed.sort_by_key(|(_, info)| event_number(info.path.as_deref()));
        }
        for (id, info) in listed {
            if self.refused.contains(&id)
                || self.failed.contains(&id)
                || self.pads.iter().any(|p| p.id == id)
            {
                continue;
            }
            if self.hotplug == Hotplug::Opening && raw_capable_dualsense(&info) {
                continue;
            }
            if takes_raw_lane(&info, self.raw.as_ref(), self.hotplug == Hotplug::Ready) {
                (self.hotplug, self.open_raw) = (Hotplug::Opening, true);
                continue;
            }
            if refuse_as_raw(&info, self.raw.as_ref().and_then(RawLane::refusal).as_ref()) {
                self.refused.insert(id);
                continue;
            }
            if let Some(join) = &self.join {
                if join.native.contains(&(info.vendor, info.product)) {
                    self.refused.insert(id);
                    continue;
                }
                match (join.emulator)(info.path.as_deref()) {
                    Some(false) => {}
                    Some(true) => {
                        self.refused.insert(id);
                        continue;
                    }
                    None => {
                        self.failed.insert(id);
                        continue;
                    }
                }
            }
            if std::mem::replace(&mut opened, true) {
                return true;
            }
            let path = info.path;
            match self.open_pad(id, path) {
                Ok(Some(pad)) => {
                    eprintln!(
                        "MyGS input: {:?} controller in slot {}",
                        pad.arrival.kind, pad.arrival.slot
                    );
                    self.pads.push(pad);
                }
                Ok(None) => {}
                Err(error) => {
                    self.failed.insert(id);
                    eprintln!("MyGS input: controller not opened: {error:#}")
                }
            }
        }
        false
    }
    /// Closes a pad that turned out to be this session's emulator; it is never opened again.
    fn drop_pad(&mut self, id: u32) {
        if let Some(i) = self.pads.iter().position(|p| p.id == id) {
            let pad = self.pads.remove(i);
            self.source.close(id);
            self.slots.leave(&pad.arrival.identity);
            self.refused.insert(id);
        }
    }
    fn open_pad(&mut self, id: u32, path: Option<String>) -> Result<Option<Pad>> {
        let opened = self.source.open(id)?;
        let serial = match opened.serial {
            Some(serial) => sdl_serial(opened.kind, &serial),
            None => path.clone().unwrap_or_else(|| format!("sdl:{id}")),
        };
        let mut pad_identity = identity(opened.vendor, opened.product, &serial);
        if self
            .pads
            .iter()
            .any(|pad| pad.arrival.identity == pad_identity)
        {
            // Some devices report the same serial. SDL's live instance ID separates them.
            let instance = format!("{serial}\0sdl:{id}");
            pad_identity = identity(opened.vendor, opened.product, &instance);
        }
        let trackpads = opened.capabilities.trackpads;
        let mut capabilities = opened.capabilities;
        if !self.trackpads {
            capabilities.trackpads = 0;
        }
        let seated = seat_pad(
            &mut self.slots,
            self.raw.as_mut(),
            pad_identity,
            opened.kind,
            capabilities,
        );
        let arrival = match seated {
            Ok(Some(arrival)) => arrival,
            Ok(None) => {
                self.source.close(id);
                self.refused.insert(id);
                return Ok(None);
            }
            Err(error) => {
                self.source.close(id);
                return Err(error);
            }
        };
        if let Err(error) = arrival.validate() {
            self.slots.leave(&arrival.identity);
            self.source.close(id);
            return Err(error);
        }
        // Its state at open: a button held now is no press. Seated at open: its second check.
        let waiting = self.join.as_ref().map(|join| match join.seat_at_open {
            true => 0,
            false => self.source.read(id, 0).buttons,
        });
        Ok(Some(Pad {
            id,
            arrival,
            announced: false,
            path,
            waiting,
            opened_at: self.due_scans,
            press: None,
            unsupported: 0,
            rumble_log: RumbleLog::default(),
            trackpads,
        }))
    }
}
/// N of `/dev/input/eventN` (udev order); a pad without one sorts last.
fn event_number(path: Option<&str>) -> u32 {
    path.and_then(|p| p.strip_prefix("/dev/input/event"))
        .and_then(|n| n.parse().ok())
        .unwrap_or(u32::MAX)
}
fn raw_paths(root: &Path, hidraw: &Path) -> Vec<PathBuf> {
    skip_paths(&root.join("sys/class/hidraw"), &root.join("dev"), hidraw)
}
/// A raw lane for `offer`, in a slot by the rules. On an error no slot is kept.
fn raw_lane(
    slots: &mut SlotTable,
    root: &Path,
    offer: DualSenseHidOffer,
    hidraw: &Path,
) -> Result<RawLane> {
    let (arrival, pad) = raw_arrival(slots, offer, raw_paths(root, hidraw))
        .ok_or_else(|| anyhow::anyhow!("every controller slot is in use"))?;
    if let Err(error) = arrival.validate() {
        slots.leave(&arrival.identity);
        return Err(error);
    }
    Ok(RawLane::new(arrival, pad))
}
/// Closes the SDL pads of `identity`; their ids are returned, their departures recorded.
fn close_identity(
    pads: &mut Vec<Pad>,
    router: &mut FeedbackRouter,
    departed: &mut Vec<(u8, u64)>,
    source: &mut dyn PadSource,
    identity: &str,
) -> Vec<u32> {
    let mut ids = vec![];
    pads.retain(|pad| {
        if pad.arrival.identity != identity {
            return true;
        }
        source.close(pad.id);
        router.forget(pad.arrival.slot);
        if pad.announced {
            departed.push((pad.arrival.slot, pad.arrival.generation));
        }
        ids.push(pad.id);
        false
    });
    ids
}

#[cfg(test)]
#[path = "first_press_tests.rs"]
mod first_press_tests;
#[cfg(test)]
#[path = "pads_tests.rs"]
mod tests;
#[cfg(test)]
#[path = "pads_trace_tests.rs"]
pub(crate) mod trace_tests;
