//! Independently authored MyGS input protocol and Linux backend.
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
pub mod arrival;
#[cfg(target_os = "linux")]
mod dualsense;
pub mod dualsense_bt;
#[cfg(target_os = "linux")]
mod isolated;
#[cfg(target_os = "linux")]
pub mod kinds;
#[cfg(target_os = "linux")]
mod linux;
pub mod mapping;
pub mod output;
pub mod pad_mouse;
#[cfg(target_os = "linux")]
pub mod raw_family;
#[cfg(target_os = "linux")]
pub mod rawhid;
#[cfg(target_os = "linux")]
pub mod report_guard;
pub mod steam_actions;
#[cfg(target_os = "linux")]
pub use arrival::*;
#[cfg(target_os = "linux")]
pub use rawhid::DualSenseHidOffer;
#[cfg(target_os = "linux")]
pub mod uhid;
#[cfg(target_os = "linux")]
pub mod virtual_dualsense;
#[cfg(target_os = "linux")]
pub mod virtual_dualshock4;
#[cfg(target_os = "linux")]
pub mod virtual_switch_pro;
#[cfg(target_os = "linux")]
pub mod virtual_xbox;
#[cfg(target_os = "linux")]
pub use dualsense::*;
#[cfg(target_os = "linux")]
pub use isolated::*;
#[cfg(target_os = "linux")]
pub use linux::*;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControllerState {
    /// Canonical bits0..3: South(A/Cross), East(B/Circle), West(X/Square), North(Y/Triangle).
    pub buttons: u32,
    pub left_stick: [f32; 2],
    pub right_stick: [f32; 2],
    /// Capacitive contact reported by the source. Absent on older clients and most pads.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub right_stick_touched: bool,
    pub triggers: [f32; 2],
    pub dpad: [i8; 2],
    /// Radians/second in the declared frame.
    pub gyro: Option<[f32; 3]>,
    #[serde(default)]
    pub motion_timestamp_ns: Option<u64>,
    #[serde(default)]
    pub motion_frame: Option<MotionFrame>,
    pub acceleration: Option<[f32; 3]>,
    pub touchpad: Vec<TouchContact>,
    /// The pad's own battery, when it reports one. Sent only to a host listing
    /// [`INPUT_V2_CAPABILITY`]: an older host refuses the unknown field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery: Option<ControllerBattery>,
    /// The two trackpads of a Steam Deck or Steam Controller, at most one contact each; `id`
    /// is the surface: 0 left, 1 right. Sent only to a host listing [`TRACKPADS_CAPABILITY`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trackpads: Vec<TouchContact>,
}
/// Battery level and charging state of a client's pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControllerBattery {
    /// 0..=100.
    pub percent: u8,
    pub charging: bool,
}
/// Canonical motion frame after platform-specific orientation correction.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotionFrame {
    Controller,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControllerSnapshot {
    pub slot: u8,
    pub generation: u64,
    pub state: ControllerState,
}
/// Wire bound on controller slots: a game starts with four seats and adds one per extra pad.
pub const MAX_CONTROLLER_SLOTS: usize = 16;
/// The slots an older host (one without [`INPUT_V2_CAPABILITY`]) accepts: a client sends at
/// most this many to it.
pub const LEGACY_CONTROLLER_SLOTS: usize = 4;
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TouchContact {
    pub id: u8,
    pub x: f32,
    pub y: f32,
    pub pressure: f32,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputState {
    pub controller: ControllerState,
    /// Full active set; absent slots are released. Empty uses the legacy singleton.
    #[serde(default)]
    pub controllers: Vec<ControllerSnapshot>,
    /// Linux evdev keyboard codes (1..=255), not platform-dependent text.
    pub keyboard_keys: Vec<u16>,
    /// Relative movement/scroll since prior accepted sequence, never replayed.
    pub mouse_delta: [i32; 2],
    pub mouse_scroll: [i32; 2],
    pub mouse_buttons: u8,
    /// Up to ten normalized direct touchscreen contacts.
    pub touches: Vec<TouchContact>,
    /// Running totals of relative motion and scroll (dx, dy, sx, sy) since the
    /// sender started. When present the receiver derives each step's movement
    /// from the totals, so a lost datagram delays motion instead of losing it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion_total: Option<[i64; 4]>,
    /// Typed text, sent only to a host listing [`TEXT_INPUT_CAPABILITY`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<TextInput>,
    /// Running totals of scroll (horizontal, vertical) in 1/120 notch units, signed like
    /// `mouse_scroll`. Sent only to a host listing [`INPUT_V2_CAPABILITY`]; `mouse_scroll`
    /// and `motion_total` still carry whole notches for older hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scroll_total: Option<[i64; 2]>,
    /// Absolute pointer position, normalized 0..1 over the video picture. Sent only to a
    /// host listing [`INPUT_V2_CAPABILITY`]; absent means the relative mouse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<[f32; 2]>,
    /// This step's scroll in 1/120 notch units, never on the wire. A sender fills it from its
    /// source; [`InputTracker::accept`] derives it from `scroll_total`. When set it replaces
    /// `mouse_scroll` on the host.
    #[serde(skip)]
    pub scroll_hi_res: Option<[i32; 2]>,
}
/// Listed in `server_capabilities` by a host that takes [`InputState::scroll_total`],
/// [`InputState::pointer`], [`ControllerState::battery`] and controller slots up to
/// [`MAX_CONTROLLER_SLOTS`].
pub const INPUT_V2_CAPABILITY: &str = "input-v2";
/// Listed by a host that takes [`ControllerState::trackpads`] and
/// [`ArrivalCapabilities::trackpads`](crate::ArrivalCapabilities).
pub const TRACKPADS_CAPABILITY: &str = "input-trackpads-v1";
/// The host accepts capacitive stick state and can use motion on any virtual pad.
pub const LAYOUTS_CAPABILITY: &str = "controller-layouts-v1";
/// Largest scroll step in 1/120 units: the notch limit times 120.
pub const MAX_HI_RES_SCROLL: i32 = 32767 * 120;
/// Listed in the Status reply's `server_capabilities` by a host that types [`InputState::text`].
pub const TEXT_INPUT_CAPABILITY: &str = "text-input-v1";
/// Most characters one packet may carry.
pub const MAX_TEXT_CHARS: usize = 256;
/// The sender's last committed characters, ending at its running count `end`. Each is repeated
/// for a moment, so a lost datagram delays text instead of losing it; the receiver types only
/// the characters past the count it already typed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextInput {
    pub end: u64,
    pub chars: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputEnvelope {
    pub session_id: String,
    pub sequence: u64,
    pub state: InputState,
}

fn bounded(v: f32, min: f32, max: f32) -> bool {
    v.is_finite() && (min..=max).contains(&v)
}
fn validate_contacts(v: &[TouchContact], limit: usize) -> Result<()> {
    ensure!(v.len() <= limit, "too many contacts");
    let mut ids = BTreeSet::new();
    for c in v {
        ensure!(
            usize::from(c.id) < limit && ids.insert(c.id),
            "invalid or duplicate contact id"
        );
        ensure!(
            bounded(c.x, 0., 1.) && bounded(c.y, 0., 1.) && bounded(c.pressure, 0., 1.),
            "invalid contact coordinates"
        );
    }
    Ok(())
}
impl InputState {
    pub fn controller_slots(&self) -> Result<[Option<ControllerSnapshot>; MAX_CONTROLLER_SLOTS]> {
        self.validate()?;
        let mut slots = std::array::from_fn(|_| None);
        if self.controllers.is_empty() {
            slots[0] = Some(ControllerSnapshot {
                slot: 0,
                generation: 0,
                state: self.controller.clone(),
            });
        } else {
            for c in &self.controllers {
                slots[usize::from(c.slot)] = Some(c.clone());
            }
        }
        Ok(slots)
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.controllers.len() <= MAX_CONTROLLER_SLOTS,
            "too many controllers"
        );
        ensure!(
            self.controllers.is_empty() || self.controller == ControllerState::default(),
            "mixed controller schemas"
        );
        let mut slots = BTreeSet::new();
        for c in &self.controllers {
            ensure!(
                usize::from(c.slot) < MAX_CONTROLLER_SLOTS
                    && slots.insert(c.slot)
                    && c.generation > 0,
                "invalid controller slot/generation"
            );
            c.state.validate()?;
        }
        self.controller.validate()?;
        validate_contacts(&self.touches, 10)?;
        ensure!(self.keyboard_keys.len() <= 128, "too many keys");
        let mut keys = BTreeSet::new();
        ensure!(
            self.keyboard_keys
                .iter()
                .all(|&k| (1..=255).contains(&k) && keys.insert(k)),
            "invalid or duplicate key"
        );
        ensure!(
            self.mouse_delta
                .iter()
                .chain(&self.mouse_scroll)
                .all(|&v| (-32767..=32767).contains(&v)),
            "invalid relative movement"
        );
        ensure!(self.mouse_buttons & !0x1f == 0, "unknown mouse button bits");
        ensure!(
            self.pointer
                .is_none_or(|p| p.iter().all(|&v| bounded(v, 0., 1.))),
            "invalid absolute pointer"
        );
        ensure!(
            self.scroll_hi_res
                .is_none_or(|s| s.iter().all(|v| v.abs() <= MAX_HI_RES_SCROLL)),
            "invalid scroll"
        );
        if let Some(text) = &self.text {
            let count = text.chars.chars().count();
            ensure!(
                count <= MAX_TEXT_CHARS && count as u64 <= text.end,
                "invalid text"
            );
        }
        Ok(())
    }
}
impl ControllerState {
    pub fn validate(&self) -> Result<()> {
        let c = self;
        ensure!(c.buttons & !0xfffff == 0, "unknown controller button bits");
        ensure!(
            c.motion_timestamp_ns.is_none_or(|t| t > 0),
            "invalid motion timestamp"
        );
        ensure!(
            c.motion_timestamp_ns.is_some() == c.motion_frame.is_some(),
            "incomplete motion metadata"
        );
        ensure!(
            c.left_stick
                .iter()
                .chain(&c.right_stick)
                .all(|&v| bounded(v, -1., 1.)),
            "invalid stick"
        );
        ensure!(
            c.triggers.iter().all(|&v| bounded(v, 0., 1.)),
            "invalid trigger"
        );
        ensure!(
            c.dpad.iter().all(|&v| (-1..=1).contains(&v)),
            "invalid dpad"
        );
        for (v, limit) in [(c.gyro, 40.), (c.acceleration, 160.)] {
            ensure!(
                v.is_none_or(|a| a.iter().all(|&n| bounded(n, -limit, limit))),
                "invalid motion"
            );
        }
        validate_contacts(&c.touchpad, 2)?;
        validate_contacts(&c.trackpads, 2)?;
        ensure!(
            c.battery.is_none_or(|b| b.percent <= 100),
            "invalid battery"
        );
        Ok(())
    }
}
/// Lease and replay checks are independent of the OS backend. Only accepted packets renew lease.
#[derive(Clone)]
pub struct InputTracker {
    session_id: String,
    last_sequence: Option<u64>,
    last_received: Option<Instant>,
    active: bool,
    controller_generations: [u64; MAX_CONTROLLER_SLOTS],
    controller_active: [bool; MAX_CONTROLLER_SLOTS],
    last_motion_total: Option<[i64; 4]>,
    last_scroll_total: Option<[i64; 2]>,
    /// The sender's text count already typed; kept across a lease expiry so nothing types twice.
    typed_end: Option<u64>,
}
impl InputTracker {
    pub fn new(session_id: String) -> Self {
        Self {
            session_id,
            last_sequence: None,
            last_received: None,
            active: false,
            controller_generations: [0; MAX_CONTROLLER_SLOTS],
            controller_active: [false; MAX_CONTROLLER_SLOTS],
            last_motion_total: None,
            last_scroll_total: None,
            typed_end: None,
        }
    }
    pub fn accept(&mut self, packet: InputEnvelope, now: Instant) -> Result<InputState> {
        ensure!(
            !self.session_id.is_empty() && self.session_id.len() <= 128,
            "invalid session id"
        );
        ensure!(packet.session_id == self.session_id, "wrong input session");
        ensure!(
            self.last_sequence.is_none_or(|s| packet.sequence > s),
            "stale input sequence"
        );
        packet.state.validate()?;
        let mut active = [false; MAX_CONTROLLER_SLOTS];
        for c in &packet.state.controllers {
            let slot = usize::from(c.slot);
            ensure!(
                c.generation > self.controller_generations[slot]
                    || (self.controller_active[slot]
                        && c.generation == self.controller_generations[slot]),
                "stale controller generation"
            );
            active[slot] = true;
        }
        for c in &packet.state.controllers {
            self.controller_generations[usize::from(c.slot)] = c.generation;
        }
        self.controller_active = active;
        self.last_sequence = Some(packet.sequence);
        self.last_received = Some(now);
        self.active = true;
        let mut state = packet.state;
        if let Some(total) = state.motion_total {
            if let Some(last) = self.last_motion_total {
                let step = |i: usize| total[i].saturating_sub(last[i]).clamp(-32767, 32767) as i32;
                state.mouse_delta = [step(0), step(1)];
                state.mouse_scroll = [step(2), step(3)];
            }
            self.last_motion_total = Some(total);
        }
        // The first total only sets the baseline: that packet scrolls by its whole notches.
        state.scroll_hi_res = None;
        if let Some(total) = state.scroll_total {
            if let Some(last) = self.last_scroll_total {
                let step = |i: usize| {
                    total[i]
                        .saturating_sub(last[i])
                        .clamp(-i64::from(MAX_HI_RES_SCROLL), i64::from(MAX_HI_RES_SCROLL))
                        as i32
                };
                state.scroll_hi_res = Some([step(0), step(1)]);
            }
            self.last_scroll_total = Some(total);
        }
        if let Some(text) = state.text.take() {
            let count = text.chars.chars().count() as u64;
            let fresh = match self.typed_end {
                Some(typed) => text.end.saturating_sub(typed).min(count),
                None => count,
            };
            self.typed_end = Some(text.end);
            if fresh > 0 {
                state.text = Some(TextInput {
                    end: text.end,
                    chars: text.chars.chars().skip((count - fresh) as usize).collect(),
                });
            }
        }
        Ok(state)
    }
    pub fn expire(&mut self, now: Instant, lease: Duration) -> Option<InputState> {
        if self.active
            && self
                .last_received
                .is_some_and(|t| now.saturating_duration_since(t) >= lease)
        {
            Some(self.disconnect())
        } else {
            None
        }
    }
    pub fn disconnect(&mut self) -> InputState {
        self.active = false;
        self.last_received = None;
        self.last_motion_total = None;
        self.last_scroll_total = None;
        InputState::default()
    }
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ControllerCapabilities {
    pub buttons: bool,
    pub sticks: bool,
    pub motion: bool,
    pub touchpad: bool,
    pub rumble: bool,
    pub hd_haptics: bool,
    pub adaptive_triggers: bool,
    pub speaker: bool,
    pub microphone: bool,
    pub lights: bool,
}
impl ControllerCapabilities {
    /// Injection features implemented by the generic backend, not desired device identity.
    pub fn generic_linux() -> Self {
        Self {
            buttons: true,
            sticks: true,
            ..Self::default()
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Feedback {
    Rumble {
        strong: u16,
        weak: u16,
        duration_ms: u16,
    },
    AdaptiveTriggers {
        left: Vec<u8>,
        right: Vec<u8>,
    },
    HdHaptics {
        sample_rate: u32,
        channels: u8,
        pcm: Vec<i16>,
    },
    RawHid {
        report: Vec<u8>,
    },
    Light {
        rgb: [u8; 3],
    },
    TriggerRumble {
        left: u16,
        right: u16,
        duration_ms: u16,
    },
    PlayerLeds {
        mask: u8,
    },
    /// Renews SDL motion sampling for a seat whose current layout reads gyro.
    #[serde(skip)]
    LayoutMotion,
}
impl Feedback {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Rumble { duration_ms, .. } => {
                ensure!(*duration_ms <= 1000, "rumble lease exceeds one second")
            }
            Self::AdaptiveTriggers { left, right } => ensure!(
                [left.len(), right.len()]
                    .iter()
                    .all(|n| matches!(n, 0 | 11)),
                "trigger effect must be 11 bytes or empty"
            ),
            Self::HdHaptics {
                sample_rate,
                channels,
                pcm,
            } => ensure!(
                (8000..=48000).contains(sample_rate)
                    && (1..=2).contains(channels)
                    && pcm.len() <= 9600,
                "invalid haptic PCM"
            ),
            Self::RawHid { report } => ensure!(
                raw_family::Layout::of_output(report).is_some(),
                "invalid native USB output report"
            ),
            Self::Light { .. } | Self::LayoutMotion => {}
            Self::TriggerRumble { duration_ms, .. } => {
                ensure!(*duration_ms <= 1000, "rumble lease exceeds one second")
            }
            Self::PlayerLeds { mask } => ensure!(*mask <= 0x1f, "invalid player LED mask"),
        }
        Ok(())
    }
}

/// Maximum serialized full-state packet, enforced before allocating JSON arrays.
pub const MAX_INPUT_PACKET_BYTES: usize = 16 * 1024;
/// Decode network input with an aggregate budget and semantic validation before use.
pub fn decode_input_packet(bytes: &[u8]) -> Result<InputEnvelope> {
    ensure!(
        bytes.len() <= MAX_INPUT_PACKET_BYTES,
        "input packet exceeds budget"
    );
    let packet: InputEnvelope = serde_json::from_slice(bytes)?;
    ensure!(
        !packet.session_id.is_empty() && packet.session_id.len() <= 128,
        "invalid input generation"
    );
    packet.state.validate()?;
    Ok(packet)
}
