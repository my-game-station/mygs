//! Controller arrival record: what a client says about a controller once, instead of per state packet.
use crate::{DualSenseHidOffer, MAX_CONTROLLER_SLOTS};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControllerType {
    Dualsense,
    DualsenseEdge,
    Dualshock4,
    Xbox,
    SwitchPro,
    Steam,
    Generic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmulatorKind {
    Dualsense,
    DualsenseEdge,
    Dualshock4,
    Xbox,
    Plain,
    /// A wired Xbox 360 pad as the kernel's xpad driver presents it, for
    /// games that number buttons by position. `xbox_360`, the name clients give that family.
    #[serde(rename = "xbox_360")]
    Xbox360,
    SwitchPro,
}

impl EmulatorKind {
    /// These USB emulators carry the typed motion snapshots to the game.
    pub fn has_motion(self) -> bool {
        matches!(
            self,
            Self::Dualsense | Self::DualsenseEdge | Self::Dualshock4 | Self::SwitchPro
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArrivalCapabilities {
    pub motion: bool,
    pub touchpad: bool,
    pub rumble: bool,
    pub trigger_rumble: bool,
    pub lights: bool,
    pub battery: bool,
    pub paddles: u8,
    /// Trackpads sent in `ControllerState::trackpads` (two on a Steam Deck). Sent only to a
    /// host listing `TRACKPADS_CAPABILITY`: an older host refuses the unknown field.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub trackpads: u8,
}
fn is_zero(n: &u8) -> bool {
    *n == 0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControllerArrival {
    pub slot: u8,
    pub generation: u64,
    #[serde(rename = "type")]
    pub kind: ControllerType,
    pub identity: String,
    pub capabilities: ArrivalCapabilities,
    #[serde(default)]
    pub raw: Option<DualSenseHidOffer>,
}

impl ControllerArrival {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            usize::from(self.slot) < MAX_CONTROLLER_SLOTS,
            "controller slot out of range"
        );
        ensure!(self.generation > 0, "controller generation is zero");
        ensure!(
            self.identity.len() == 64
                && self
                    .identity
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "controller identity must be 64 lowercase hex digits"
        );
        ensure!(self.capabilities.paddles <= 4, "too many paddles");
        ensure!(self.capabilities.trackpads <= 2, "too many trackpads");
        if let Some(raw) = &self.raw {
            raw.validate()?;
            ensure!(
                raw.family()?.kind == self.kind,
                "a raw offer arrives as its own controller type"
            );
        }
        Ok(())
    }
}

/// A launch request carries at most `MAX_CONTROLLER_SLOTS` arrivals, one per slot.
pub fn validate_arrivals(arrivals: &[ControllerArrival]) -> Result<()> {
    ensure!(
        arrivals.len() <= MAX_CONTROLLER_SLOTS,
        "too many controller arrivals"
    );
    for (i, a) in arrivals.iter().enumerate() {
        a.validate()?;
        ensure!(
            arrivals[..i].iter().all(|o| o.slot != a.slot),
            "duplicate controller slot"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Feedback;

    const DOC: &str = r#"{"slot":0,"generation":3,"type":"xbox","identity":"<hash>",
 "capabilities":{"motion":false,"touchpad":false,"rumble":true,"trigger_rumble":true,
                 "lights":false,"battery":true,"paddles":0},
 "raw":null}"#;

    fn doc(identity: &str) -> ControllerArrival {
        serde_json::from_str(&DOC.replace("<hash>", identity)).unwrap()
    }

    #[test]
    fn emulator_identities_have_the_roster_wire_names() {
        for (kind, wire) in [
            (EmulatorKind::Dualshock4, "dualshock4"),
            (EmulatorKind::SwitchPro, "switch_pro"),
            (EmulatorKind::DualsenseEdge, "dualsense_edge"),
        ] {
            let json = serde_json::json!(wire);
            assert_eq!(serde_json::to_value(kind).unwrap(), json);
            assert_eq!(serde_json::from_value::<EmulatorKind>(json).unwrap(), kind);
        }
    }

    #[test]
    fn arrival_round_trips_as_the_documented_json() {
        let a = doc(&"ab".repeat(32));
        a.validate().unwrap();
        assert_eq!(a.kind, ControllerType::Xbox);
        assert!(a.raw.is_none());
        let json = serde_json::to_string(&a).unwrap();
        assert!(json.contains(r#""type":"xbox""#));
        assert_eq!(a, serde_json::from_str::<ControllerArrival>(&json).unwrap());
    }

    #[test]
    fn trackpads_are_written_only_when_the_pad_has_them() {
        let mut a = doc(&"ab".repeat(32));
        // An arrival without trackpads is the shape an older host takes.
        assert!(!serde_json::to_string(&a).unwrap().contains("trackpads"));
        a.kind = ControllerType::Steam;
        a.capabilities.trackpads = 2;
        a.validate().unwrap();
        let json = serde_json::to_string(&a).unwrap();
        assert!(json.contains(r#""trackpads":2"#));
        assert_eq!(a, serde_json::from_str::<ControllerArrival>(&json).unwrap());
        a.capabilities.trackpads = 3;
        assert!(a.validate().is_err());
    }

    #[test]
    fn arrival_limits_are_enforced() {
        let ok = doc(&"ab".repeat(32));
        let bad = |f: &dyn Fn(&mut ControllerArrival)| {
            let mut a = ok.clone();
            f(&mut a);
            assert!(a.validate().is_err());
        };
        bad(&|a| a.slot = 16);
        bad(&|a| a.generation = 0);
        bad(&|a| a.identity = "ab".repeat(32)[..63].into());
        bad(&|a| a.identity = "AB".repeat(32));
        bad(&|a| a.capabilities.paddles = 5);
        bad(&|a| {
            a.raw = Some(
                serde_json::from_str(
                    r#"{"session_id":"","vendor":0,"product":0,"usb_version":0,"descriptor":[],"features":{}}"#,
                )
                .unwrap(),
            )
        });
        let mut twice = vec![ok.clone(), ok.clone()];
        assert!(validate_arrivals(&twice).is_err());
        twice[1].slot = 1;
        validate_arrivals(&twice).unwrap();
        let sixteen: Vec<_> = (0..16)
            .map(|slot| ControllerArrival { slot, ..ok.clone() })
            .collect();
        validate_arrivals(&sixteen).unwrap();
        assert!(validate_arrivals(&vec![ok; 17]).is_err());
    }

    fn valid_offer() -> DualSenseHidOffer {
        crate::virtual_dualsense::synthetic_offer("ab".repeat(32), [2, 3, 4, 5, 6, 7])
    }

    #[test]
    fn valid_raw_is_accepted_only_on_a_dualsense() {
        let mut a = doc(&"ab".repeat(32));
        a.raw = Some(valid_offer());
        assert!(a.validate().is_err(), "xbox with raw");
        a.kind = ControllerType::Dualsense;
        a.validate().unwrap();
    }

    #[test]
    fn trigger_rumble_and_player_leds_validate() {
        let t = |d| Feedback::TriggerRumble {
            left: 1,
            right: 2,
            duration_ms: d,
        };
        t(1000).validate().unwrap();
        assert!(t(1001).validate().is_err());
        Feedback::PlayerLeds { mask: 0x1f }.validate().unwrap();
        assert!(Feedback::PlayerLeds { mask: 0x20 }.validate().is_err());
        let a = |n| Feedback::AdaptiveTriggers {
            left: vec![0; n],
            right: vec![],
        };
        a(11).validate().unwrap();
        a(0).validate().unwrap();
        assert!(a(10).validate().is_err());
        assert!(a(12).validate().is_err());
    }
}
