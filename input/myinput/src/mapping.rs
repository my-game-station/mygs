//! Controller mapping layer: a `Profile` turns the decoded canonical state into the state
//! the virtual output receives. The default profile is the identity, which is today's
//! behaviour (no remap, no dead zone, no curve, no inversion, no thresholds, gyro and
//! touchpad passed through). Independently authored; no fork code.
use crate::arrival::{ArrivalCapabilities, ControllerType};
use crate::{ControllerState, TouchContact};
use anyhow::{Result, ensure};
#[path = "mapping_layout.rs"]
mod layout;
pub use layout::*;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
use std::{borrow::Cow, collections::BTreeMap};

/// Canonical button bits are 0..20 (see `ControllerState::validate`).
const BUTTON_BITS: u8 = 20;
const BUTTONS: u32 = (1 << BUTTON_BITS) - 1;
const L1: u32 = 1 << 4;
const SELECT: u32 = 1 << 6;
const START: u32 = 1 << 7;
const GUIDE: u32 = 1 << 8;
const TOUCHPAD: u32 = 1 << 13;
/// How long Back (Select) alone is held before it reads as Guide on a pad without one.
pub const HELD_BACK: Duration = Duration::from_millis(800);

/// Buttons the physical pad does not have, so fixed combinations stand in for them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Missing {
    pub touchpad: bool,
    pub guide: bool,
}
impl Missing {
    /// From the pad's arrival. Only a generic pad is assumed to lack Guide: every named
    /// family has a home button.
    pub fn of(kind: ControllerType, capabilities: &ArrivalCapabilities) -> Self {
        Self {
            touchpad: !capabilities.touchpad,
            guide: kind == ControllerType::Generic,
        }
    }
}

/// Fixed substitutions for one pad (input.pad_substitutions): Select+L1 is the touchpad
/// click, Start+Select is Guide, Back held alone for `HELD_BACK` is Guide. Each applies only
/// when the pad lacks that button. Applied before the profile, to the pad's own buttons.
#[derive(Clone, Copy, Debug, Default)]
pub struct Substitutes {
    missing: Missing,
    back_since: Option<Instant>,
}
impl Substitutes {
    pub fn new(missing: Missing) -> Self {
        Self {
            missing,
            back_since: None,
        }
    }
    /// Borrows the input when nothing is substituted.
    pub fn apply<'a>(
        &mut self,
        input: &'a ControllerState,
        now: Instant,
    ) -> Cow<'a, ControllerState> {
        let buttons = self.buttons(input.buttons, now);
        if buttons == input.buttons {
            return Cow::Borrowed(input);
        }
        let mut out = input.clone();
        out.buttons = buttons;
        Cow::Owned(out)
    }
    fn buttons(&mut self, b: u32, now: Instant) -> u32 {
        let Missing { touchpad, guide } = self.missing;
        let held = |combo: u32| b & combo == combo;
        if guide && b & BUTTONS == SELECT {
            let since = *self.back_since.get_or_insert(now);
            if now.duration_since(since) >= HELD_BACK {
                return b & !SELECT | GUIDE;
            }
            return b;
        }
        self.back_since = None;
        if touchpad && held(SELECT | L1) {
            b & !(SELECT | L1) | TOUCHPAD
        } else if guide && held(SELECT | START) {
            b & !(SELECT | START) | GUIDE
        } else {
            b
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Curve {
    /// Output equals input.
    #[default]
    Linear,
    /// `|v|^exponent` keeping the sign; above 1 softens the centre, below 1 sharpens it.
    Power { exponent: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct StickProfile {
    /// Radial dead zone in 0..1; the live range is rescaled so the edge stays at 1.
    pub dead_zone: f32,
    pub curve: Curve,
    pub invert_x: bool,
    pub invert_y: bool,
}
impl Default for StickProfile {
    fn default() -> Self {
        Self {
            dead_zone: 0.,
            curve: Curve::Linear,
            invert_x: false,
            invert_y: false,
        }
    }
}
impl StickProfile {
    fn is_identity(&self) -> bool {
        *self == Self::default()
    }
    pub(crate) fn apply(&self, v: [f32; 2]) -> [f32; 2] {
        if self.is_identity() {
            return v;
        }
        let mag = (v[0] * v[0] + v[1] * v[1]).sqrt();
        let mut out = v;
        if mag > 0. {
            let live = if mag <= self.dead_zone {
                0.
            } else {
                ((mag - self.dead_zone) / (1. - self.dead_zone)).min(1.)
            };
            let shaped = match self.curve {
                Curve::Linear => live,
                Curve::Power { exponent } => live.powf(exponent),
            };
            let scale = shaped / mag;
            out = [v[0] * scale, v[1] * scale];
        }
        if self.invert_x {
            out[0] = -out[0];
        }
        if self.invert_y {
            out[1] = -out[1];
        }
        [out[0].clamp(-1., 1.), out[1].clamp(-1., 1.)]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TriggerProfile {
    /// Values at or below this read as released; the rest is rescaled to 0..1.
    pub threshold: f32,
}
impl TriggerProfile {
    fn apply(&self, v: f32) -> f32 {
        if self.threshold <= 0. {
            v
        } else if v <= self.threshold {
            0.
        } else {
            ((v - self.threshold) / (1. - self.threshold)).min(1.)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StickSide {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "mode")]
pub enum GyroMode {
    /// Motion reaches the output unchanged.
    #[default]
    Motion,
    /// Yaw (gyro Y) drives stick X and pitch (gyro X) drives stick Y; motion is cleared.
    Stick { side: StickSide, gain: f32 },
    /// Degrees of camera turn per degree of controller rotation; motion is cleared.
    Mouse { gain: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "action")]
pub enum RegionAction {
    /// Contacts inside the region are dropped.
    Ignore,
    /// A contact inside the region holds this canonical button bit.
    Button { bit: u8 },
}

/// No `deny_unknown_fields` here: serde cannot combine it with the flattened action. The
/// outer `Profile` still rejects unknown keys.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TouchRegion {
    /// Normalized touchpad rectangle `[x0, y0, x1, y1]`.
    pub rect: [f32; 4],
    #[serde(flatten)]
    pub action: RegionAction,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Profile {
    pub version: u32,
    /// Swap South/East and West/North (A/B and X/Y).
    pub swap_face_buttons: bool,
    /// Source canonical bit to the bit it reports as; applied after the face swap.
    pub remap: BTreeMap<u8, u8>,
    pub left_stick: StickProfile,
    pub right_stick: StickProfile,
    pub triggers: [TriggerProfile; 2],
    pub gyro: GyroMode,
    pub touch_regions: Vec<TouchRegion>,
    #[serde(skip_serializing_if = "layout_is_default")]
    pub layout: Layout,
}
fn layout_is_default(layout: &Layout) -> bool {
    *layout == Layout::default()
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            version: 1,
            swap_face_buttons: false,
            remap: BTreeMap::new(),
            left_stick: StickProfile::default(),
            right_stick: StickProfile::default(),
            triggers: [TriggerProfile::default(); 2],
            gyro: GyroMode::Motion,
            touch_regions: Vec::new(),
            layout: Layout::default(),
        }
    }
}

/// The mapped state plus movement that has no place in `ControllerState`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mapped {
    pub controller: ControllerState,
    pub mouse_delta: [i32; 2],
    pub mouse_scroll: [i32; 2],
    pub mouse_buttons: u8,
    pub keys: std::collections::BTreeSet<u16>,
    /// Game actions a Steam Input layout sends, by id.
    pub game_actions: BTreeMap<u16, crate::steam_actions::ActionValue>,
}

impl Profile {
    pub fn is_identity(&self) -> bool {
        *self == Self::default()
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(self.version == 1, "unsupported controller profile version");
        for (src, dst) in &self.remap {
            ensure!(
                *src < BUTTON_BITS && *dst < BUTTON_BITS,
                "remap bit out of range"
            );
        }
        for s in [&self.left_stick, &self.right_stick] {
            ensure!(
                s.dead_zone.is_finite() && (0. ..1.).contains(&s.dead_zone),
                "invalid dead zone"
            );
            if let Curve::Power { exponent } = s.curve {
                ensure!(
                    exponent.is_finite() && (0.1..=10.).contains(&exponent),
                    "invalid curve exponent"
                );
            }
        }
        for t in &self.triggers {
            ensure!(
                t.threshold.is_finite() && (0. ..1.).contains(&t.threshold),
                "invalid trigger threshold"
            );
        }
        match self.gyro {
            GyroMode::Motion => {}
            GyroMode::Mouse { gain } => {
                ensure!((0. ..=20.).contains(&gain), "invalid gyro sensitivity");
            }
            GyroMode::Stick { gain, .. } => {
                ensure!(gain.is_finite() && gain.abs() <= 1000., "invalid gyro gain")
            }
        }
        ensure!(self.touch_regions.len() <= 16, "too many touch regions");
        for r in &self.touch_regions {
            ensure!(valid_rect(r.rect), "invalid touch region");
            if let RegionAction::Button { bit } = r.action {
                ensure!(bit < BUTTON_BITS, "touch region button out of range");
            }
        }
        self.layout.validate()
    }

    fn button_table(&self) -> [u8; BUTTON_BITS as usize] {
        let mut table: [u8; BUTTON_BITS as usize] = std::array::from_fn(|i| i as u8);
        if self.swap_face_buttons {
            table[..4].copy_from_slice(&[1, 0, 3, 2]);
        }
        for (src, dst) in &self.remap {
            table[usize::from(*src)] = *dst;
        }
        table
    }

    /// Stateless legacy transformations of one state, cloning it. Live layouts use [`Mapper`]
    /// for bindings and timing.
    pub(crate) fn apply(&self, input: &ControllerState) -> Mapped {
        self.apply_clearing(input, [[false; 2]; 2])
    }

    /// `clear[stick][axis]` zeroes that stick component after shaping and before gyro to
    /// stick, so a bound direction leaves the other axis shaped from the full stick.
    pub(crate) fn apply_clearing(&self, input: &ControllerState, clear: [[bool; 2]; 2]) -> Mapped {
        let mut c = input.clone();
        let table = self.button_table();
        let shaped = [0, 1].map(|i| self.triggers[i].apply(input.triggers[i]));
        // A thresholded trigger's digital bit reads released while its shaped travel does.
        let mut buttons = input.buttons;
        for (i, v) in shaped.into_iter().enumerate() {
            if self.triggers[i].threshold > 0. && v <= 0. {
                buttons &= !(1 << (11 + i));
            }
        }
        c.buttons = (0..BUTTON_BITS)
            .filter(|i| buttons >> i & 1 != 0)
            .fold(buttons & !((1 << BUTTON_BITS) - 1), |acc, i| {
                acc | 1 << table[usize::from(i)]
            });
        c.left_stick = self.left_stick.apply(input.left_stick);
        c.right_stick = self.right_stick.apply(input.right_stick);
        for (stick, clear) in [&mut c.left_stick, &mut c.right_stick]
            .into_iter()
            .zip(clear)
        {
            for (v, clear) in stick.iter_mut().zip(clear) {
                if clear {
                    *v = 0.;
                }
            }
        }
        c.triggers = shaped;
        match (self.gyro, input.gyro) {
            (GyroMode::Stick { side, gain }, Some(g)) => {
                let stick = match side {
                    StickSide::Left => &mut c.left_stick,
                    StickSide::Right => &mut c.right_stick,
                };
                stick[0] = (stick[0] + g[1] * gain).clamp(-1., 1.);
                stick[1] = (stick[1] + g[0] * gain).clamp(-1., 1.);
                c.gyro = None;
            }
            (GyroMode::Mouse { .. }, _) => c.gyro = None,
            _ => {}
        }
        if !self.touch_regions.is_empty() {
            c.touchpad = input
                .touchpad
                .iter()
                .filter(|t| !self.region_hit(t, |a| matches!(a, RegionAction::Ignore)))
                .cloned()
                .collect();
            for t in &input.touchpad {
                for r in &self.touch_regions {
                    if let RegionAction::Button { bit } = r.action
                        && inside(r, t)
                    {
                        c.buttons |= 1 << bit;
                    }
                }
            }
        }
        Mapped {
            controller: c,
            ..Mapped::default()
        }
    }

    fn region_hit(&self, t: &TouchContact, want: impl Fn(&RegionAction) -> bool) -> bool {
        self.touch_regions
            .iter()
            .any(|r| want(&r.action) && inside(r, t))
    }
}
/// A/B and X/Y swapped (South with East, West with North); the other bits are kept. The
/// device-side Swap face buttons (input.swap_face_buttons) uses the same pairs as the profile.
pub fn swap_face(buttons: u32) -> u32 {
    let pairs = |b: u32| (b & 0b0101) << 1 | (b & 0b1010) >> 1;
    buttons & !0b1111 | pairs(buttons)
}
fn valid_rect([x0, y0, x1, y1]: [f32; 4]) -> bool {
    (0. ..=x1).contains(&x0) && (0. ..=y1).contains(&y0) && x1 <= 1. && y1 <= 1.
}

fn inside(r: &TouchRegion, t: &TouchContact) -> bool {
    t.x >= r.rect[0] && t.x <= r.rect[2] && t.y >= r.rect[1] && t.y <= r.rect[3]
}
#[cfg(test)]
mod tests {
    use super::*;

    fn states() -> Vec<ControllerState> {
        vec![
            ControllerState::default(),
            ControllerState {
                buttons: 0b1111 | 1 << 8 | 1 << 14,
                left_stick: [0.03, -0.02],
                right_stick: [1., -1.],
                triggers: [0.01, 1.],
                dpad: [1, -1],
                gyro: Some([0.5, -0.25, 2.]),
                acceleration: Some([0., 9.8, 0.]),
                touchpad: vec![TouchContact {
                    id: 0,
                    x: 0.5,
                    y: 0.5,
                    pressure: 1.,
                }],
                ..Default::default()
            },
            ControllerState {
                left_stick: [-0.7, 0.7],
                triggers: [0.5, 0.25],
                ..Default::default()
            },
        ]
    }

    #[test]
    fn default_profile_is_identity_over_states() {
        let p = Profile::default();
        assert!(p.is_identity());
        p.validate().unwrap();
        for s in states() {
            assert_eq!(
                p.apply(&s),
                Mapped {
                    controller: s.clone(),
                    ..Mapped::default()
                }
            );
        }
        // The default also survives a JSON round trip, so an empty stored file means identity.
        assert_eq!(serde_json::from_str::<Profile>("{}").unwrap(), p);
    }

    #[test]
    fn face_swap_and_remap_move_buttons_and_leave_others() {
        let p = Profile {
            swap_face_buttons: true,
            remap: BTreeMap::from([(4, 5)]),
            ..Default::default()
        };
        let s = ControllerState {
            buttons: 1 | 1 << 2 | 1 << 4 | 1 << 8,
            ..Default::default()
        };
        // A->B, X->Y, L1->R1; Guide untouched.
        assert_eq!(
            p.apply(&s).controller.buttons,
            1 << 1 | 1 << 3 | 1 << 5 | 1 << 8
        );
    }

    #[test]
    fn trigger_threshold_gates_the_digital_bit_before_remap() {
        let p = Profile {
            triggers: [TriggerProfile { threshold: 0.3 }, TriggerProfile::default()],
            remap: BTreeMap::from([(11, 0)]),
            ..Default::default()
        };
        let light = ControllerState {
            buttons: 3 << 11,
            triggers: [0.2, 0.1],
            ..Default::default()
        };
        // L2 below its threshold is released (and its remap target too); R2 keeps its bit.
        assert_eq!(p.apply(&light).controller.buttons, 1 << 12);
        let pulled = ControllerState {
            triggers: [0.6, 0.1],
            ..light
        };
        assert_eq!(p.apply(&pulled).controller.buttons, 1 | 1 << 12);
    }

    #[test]
    fn sticks_triggers_and_inversion() {
        let p = Profile {
            left_stick: StickProfile {
                dead_zone: 0.1,
                invert_y: true,
                ..Default::default()
            },
            triggers: [TriggerProfile { threshold: 0.2 }, TriggerProfile::default()],
            ..Default::default()
        };
        let s = ControllerState {
            left_stick: [0.05, 0.05],
            triggers: [0.6, 0.6],
            ..Default::default()
        };
        let m = p.apply(&s).controller;
        assert_eq!(m.left_stick, [0., 0.]);
        assert!((m.triggers[0] - 0.5).abs() < 1e-6 && m.triggers[1] == 0.6);
        let full = p
            .apply(&ControllerState {
                left_stick: [0., 1.],
                ..Default::default()
            })
            .controller;
        assert!(full.left_stick[0].abs() < 1e-6 && (full.left_stick[1] + 1.).abs() < 1e-6);
        let curved = Profile {
            right_stick: StickProfile {
                curve: Curve::Power { exponent: 2. },
                ..Default::default()
            },
            ..Default::default()
        };
        let c = curved
            .apply(&ControllerState {
                right_stick: [0.5, 0.],
                ..Default::default()
            })
            .controller;
        assert!((c.right_stick[0] - 0.25).abs() < 1e-6);
    }

    #[test]
    fn gyro_modes_and_touch_regions() {
        let s = ControllerState {
            gyro: Some([1., 2., 0.]),
            touchpad: vec![
                TouchContact {
                    id: 0,
                    x: 0.1,
                    y: 0.1,
                    pressure: 1.,
                },
                TouchContact {
                    id: 1,
                    x: 0.9,
                    y: 0.9,
                    pressure: 1.,
                },
            ],
            ..Default::default()
        };
        let stick = Profile {
            gyro: GyroMode::Stick {
                side: StickSide::Right,
                gain: 0.25,
            },
            ..Default::default()
        };
        let m = stick.apply(&s).controller;
        assert_eq!((m.right_stick, m.gyro), ([0.5, 0.25], None));
        let mouse = Profile {
            gyro: GyroMode::Mouse { gain: 10. },
            ..Default::default()
        };
        assert_eq!(mouse.apply(&s).controller.gyro, None);
        let regions = Profile {
            touch_regions: vec![
                TouchRegion {
                    rect: [0., 0., 0.2, 0.2],
                    action: RegionAction::Ignore,
                },
                TouchRegion {
                    rect: [0.8, 0.8, 1., 1.],
                    action: RegionAction::Button { bit: 13 },
                },
            ],
            ..Default::default()
        };
        let m = regions.apply(&s).controller;
        assert_eq!(
            (m.touchpad.len(), m.touchpad[0].id, m.buttons),
            (1, 1, 1 << 13)
        );
    }

    #[test]
    fn every_field_round_trips_through_json_and_identity_borrows() {
        let p = Profile {
            swap_face_buttons: true,
            remap: BTreeMap::from([(4, 5)]),
            left_stick: StickProfile {
                dead_zone: 0.1,
                curve: Curve::Power { exponent: 2. },
                invert_x: true,
                invert_y: true,
            },
            right_stick: StickProfile {
                dead_zone: 0.2,
                ..Default::default()
            },
            triggers: [
                TriggerProfile { threshold: 0.1 },
                TriggerProfile { threshold: 0.3 },
            ],
            gyro: GyroMode::Stick {
                side: StickSide::Left,
                gain: 2.,
            },
            touch_regions: vec![
                TouchRegion {
                    rect: [0., 0., 0.2, 0.2],
                    action: RegionAction::Ignore,
                },
                TouchRegion {
                    rect: [0.8, 0.8, 1., 1.],
                    action: RegionAction::Button { bit: 13 },
                },
            ],
            ..Default::default()
        };
        p.validate().unwrap();
        let back: Profile = serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn gyro_mouse_rejects_invalid_sensitivity() {
        let err = Profile {
            gyro: GyroMode::Mouse { gain: 21. },
            ..Default::default()
        }
        .validate()
        .unwrap_err()
        .to_string();
        assert!(err.contains("sensitivity"), "{err}");
    }

    #[test]
    fn validation_rejects_bad_profiles() {
        assert!(
            Profile {
                remap: BTreeMap::from([(20, 1)]),
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            Profile {
                left_stick: StickProfile {
                    dead_zone: 1.,
                    ..Default::default()
                },
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        assert!(serde_json::from_str::<Profile>(r#"{"bogus":1}"#).is_err());
    }

    fn caps(touchpad: bool) -> ArrivalCapabilities {
        ArrivalCapabilities {
            motion: false,
            touchpad,
            rumble: true,
            trigger_rumble: false,
            lights: false,
            battery: false,
            paddles: 0,
            trackpads: 0,
        }
    }
    fn pressed(buttons: u32) -> ControllerState {
        ControllerState {
            buttons,
            ..Default::default()
        }
    }

    #[test]
    fn select_and_l1_click_the_touchpad_only_on_a_pad_without_one() {
        let t = Instant::now();
        let mut xbox = Substitutes::new(Missing::of(ControllerType::Xbox, &caps(false)));
        assert_eq!(xbox.apply(&pressed(SELECT | L1), t).buttons, TOUCHPAD);
        // Start+Select stays as it is: an Xbox pad has Guide.
        assert_eq!(
            xbox.apply(&pressed(SELECT | START), t).buttons,
            SELECT | START
        );
        let mut sony = Substitutes::new(Missing::of(ControllerType::Dualsense, &caps(true)));
        assert!(matches!(
            sony.apply(&pressed(SELECT | L1), t),
            Cow::Borrowed(s) if s.buttons == SELECT | L1
        ));
    }

    #[test]
    fn start_and_select_or_held_back_are_guide_only_on_a_pad_without_one() {
        let t = Instant::now();
        let mut generic = Substitutes::new(Missing::of(ControllerType::Generic, &caps(false)));
        assert_eq!(generic.apply(&pressed(SELECT | START), t).buttons, GUIDE);
        // Back alone is Back until it has been held long enough, then Guide until released.
        assert_eq!(generic.apply(&pressed(SELECT), t).buttons, SELECT);
        assert_eq!(
            generic.apply(&pressed(SELECT), t + HELD_BACK / 2).buttons,
            SELECT
        );
        assert_eq!(
            generic.apply(&pressed(SELECT), t + HELD_BACK).buttons,
            GUIDE
        );
        assert_eq!(generic.apply(&pressed(0), t + HELD_BACK).buttons, 0);
        assert_eq!(
            generic.apply(&pressed(SELECT), t + HELD_BACK * 2).buttons,
            SELECT
        );
        // A pad with Guide keeps Back and Start+Select as they are.
        let mut switch = Substitutes::new(Missing::of(ControllerType::SwitchPro, &caps(false)));
        assert_eq!(switch.apply(&pressed(SELECT), t).buttons, SELECT);
        assert_eq!(
            switch.apply(&pressed(SELECT), t + HELD_BACK).buttons,
            SELECT
        );
        assert_eq!(
            switch.apply(&pressed(SELECT | START), t).buttons,
            SELECT | START
        );
        // Off (no substitutions) is today's behaviour.
        let mut off = Substitutes::default();
        assert_eq!(off.apply(&pressed(SELECT | L1), t).buttons, SELECT | L1);
        assert_eq!(off.apply(&pressed(SELECT), t + HELD_BACK).buttons, SELECT);
    }

    #[test]
    fn face_swap_covers_both_pairs() {
        let p = Profile {
            swap_face_buttons: true,
            ..Default::default()
        };
        assert_eq!(p.apply(&pressed(0b0101)).controller.buttons, 0b1010);
        assert_eq!(p.apply(&pressed(0b1010)).controller.buttons, 0b0101);
        assert_eq!(swap_face(0b0101), 0b1010);
        assert_eq!(swap_face(1 << 8 | 1), 1 << 8 | 2);
    }
}
