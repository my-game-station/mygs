//! Which implemented virtual output a session presents per player.
use anyhow::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VirtualOutput {
    DualSense,
    Generic,
    SwitchPro,
}

impl VirtualOutput {
    /// Its ids must equal `mygs_extension::protocol::CONTROLLER_KINDS`.
    pub const ALL: [Self; 3] = [Self::DualSense, Self::Generic, Self::SwitchPro];

    pub fn id(self) -> &'static str {
        match self {
            Self::DualSense => "dualsense",
            Self::Generic => "generic",
            Self::SwitchPro => "switch_pro",
        }
    }
    pub fn parse(kind: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|o| o.id() == kind)
            .ok_or_else(|| {
                anyhow::anyhow!("no virtual controller output is implemented for kind {kind:?}")
            })
    }
}

/// The output for each player from the plan's `controllers`. An empty plan keeps today's
/// default (the plain uinput gamepad), so a launch that names nothing behaves as before.
/// STANDARD.md defines no fallback for a kind MyGS cannot present, so an unknown kind fails
/// the launch instead of silently presenting another device.
pub fn select(plan: &[String]) -> Result<Vec<VirtualOutput>> {
    plan.iter().map(|k| VirtualOutput::parse(k)).collect()
}

/// The output the session uses for every pad. The runtime shares one device type across
/// slots, so until per-player outputs exist a plan naming different kinds fails the launch
/// instead of silently presenting the first player's kind to everyone.
pub fn session_output(plan: &[String]) -> Result<VirtualOutput> {
    let outputs = select(plan)?;
    let first = outputs.first().copied().unwrap_or(VirtualOutput::Generic);
    anyhow::ensure!(
        outputs.iter().all(|o| *o == first),
        "launch.plan mixes controller kinds ({}); one kind per player set is supported",
        plan.join(", ")
    );
    Ok(first)
}

/// A game's controller type (`input.virtual_pad`, per game only): `xbox`,
/// `xbox_360`, `dualshock4` or `dualsense` forces that family; `auto`, a `plain` stored
/// from before this change, or anything else is None (Automatic).
pub fn virtual_pad(choice: &str) -> Option<crate::arrival::EmulatorKind> {
    use crate::arrival::EmulatorKind as E;
    match choice {
        "xbox" => Some(E::Xbox),
        "xbox_360" => Some(E::Xbox360),
        "dualsense" => Some(E::Dualsense),
        "dualshock4" => Some(E::Dualshock4),
        _ => None,
    }
}

/// The kind a game's list of accepted pads gives a pad whose own kind is
/// `held`: `held` when the list has it or is empty (any pad works), else the list's first.
pub fn supported_kind(
    supported: &[crate::arrival::EmulatorKind],
    held: crate::arrival::EmulatorKind,
) -> crate::arrival::EmulatorKind {
    use crate::arrival::EmulatorKind as E;
    let accepts_held = supported.contains(&held)
        || (held == E::DualsenseEdge && supported.contains(&E::Dualsense));
    if accepts_held {
        held
    } else {
        supported.first().copied().unwrap_or(held)
    }
}

/// The emulator one slot gets: the game's own controller type
/// (`forced`) wins, then the launcher emulator's plan, then the game's list of accepted pads
/// (`supported`, empty when any pad works), otherwise the controller that arrived decides,
/// so the game sees the same kind the player holds (a matching Sony, Switch Pro or Xbox family,
/// a DualSense for other motion pads, or Plain). An Edge matches a listed Edge or DualSense and
/// also gets its own identity when DualSense is selected. A plan naming an unknown kind fails.
pub fn emulator_for(
    plan: &[String],
    forced: Option<crate::arrival::EmulatorKind>,
    supported: &[crate::arrival::EmulatorKind],
    kind: crate::arrival::ControllerType,
    motion: bool,
) -> Result<crate::arrival::EmulatorKind> {
    use crate::arrival::{ControllerType as C, EmulatorKind as E};
    let planned = session_output(plan)?;
    let held = match kind {
        C::Dualsense => E::Dualsense,
        C::DualsenseEdge => E::DualsenseEdge,
        C::Dualshock4 => E::Dualshock4,
        C::Xbox => E::Xbox,
        C::SwitchPro => E::SwitchPro,
        _ if motion => E::Dualsense,
        _ => E::Plain,
    };
    let selected = forced.unwrap_or(match (plan.is_empty(), planned) {
        (false, VirtualOutput::DualSense) => E::Dualsense,
        (false, VirtualOutput::Generic) => E::Plain,
        (false, VirtualOutput::SwitchPro) => E::SwitchPro,
        (true, _) => supported_kind(supported, held),
    });
    Ok(if selected == E::Dualsense && kind == C::DualsenseEdge {
        E::DualsenseEdge
    } else {
        selected
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registry_matches_the_protocol_kinds() {
        let ids: Vec<_> = VirtualOutput::ALL.iter().map(|o| o.id()).collect();
        assert_eq!(ids, mygs_extension::protocol::CONTROLLER_KINDS);
    }

    #[test]
    fn the_emulator_follows_the_plan_then_the_controller() {
        use crate::arrival::{ControllerType as C, EmulatorKind as E};
        let p = |k: &str| vec![k.to_string()];
        assert_eq!(
            emulator_for(&p("dualsense"), None, &[], C::Xbox, false).unwrap(),
            E::Dualsense
        );
        assert_eq!(
            emulator_for(&p("generic"), None, &[], C::Dualsense, true).unwrap(),
            E::Plain
        );
        for (held, expected) in [
            (C::Dualsense, E::Dualsense),
            (C::DualsenseEdge, E::DualsenseEdge),
            (C::Dualshock4, E::Dualshock4),
        ] {
            assert_eq!(emulator_for(&[], None, &[], held, false).unwrap(), expected);
        }
        assert_eq!(
            emulator_for(&p("dualsense"), None, &[], C::DualsenseEdge, true).unwrap(),
            E::DualsenseEdge
        );
        assert_eq!(
            emulator_for(&[], virtual_pad("dualsense"), &[], C::DualsenseEdge, true).unwrap(),
            E::DualsenseEdge
        );
        assert_eq!(
            emulator_for(&[], virtual_pad("dualshock4"), &[], C::DualsenseEdge, true).unwrap(),
            E::Dualshock4
        );
        assert_eq!(
            emulator_for(&[], None, &[], C::Xbox, true).unwrap(),
            E::Xbox
        );
        assert_eq!(
            emulator_for(&[], None, &[], C::Xbox, true).unwrap(),
            E::Xbox
        );
        assert_eq!(
            emulator_for(&[], None, &[], C::Generic, true).unwrap(),
            E::Dualsense
        );
        assert_eq!(
            emulator_for(&[], None, &[], C::Generic, false).unwrap(),
            E::Plain
        );
        assert!(emulator_for(&p("xbox"), None, &[], C::Xbox, false).is_err());
    }

    #[test]
    fn switch_pro_can_be_held_supported_or_planned() {
        use crate::arrival::{ControllerType as C, EmulatorKind as E};
        assert!(E::SwitchPro.has_motion());
        assert_eq!(virtual_pad("switch_pro"), None);
        let plan = ["switch_pro".into()];
        for (plan, forced, supported, held, expected) in [
            (&[][..], None, &[][..], C::SwitchPro, E::SwitchPro),
            (
                &[],
                None,
                &[E::Xbox, E::SwitchPro],
                C::SwitchPro,
                E::SwitchPro,
            ),
            (&[], None, &[E::SwitchPro], C::Xbox, E::SwitchPro),
            (&[], None, &[E::Xbox], C::SwitchPro, E::Xbox),
            (&plan, None, &[E::Xbox], C::Xbox, E::SwitchPro),
            (&plan, Some(E::Xbox), &[], C::SwitchPro, E::Xbox),
        ] {
            assert_eq!(
                emulator_for(plan, forced, supported, held, false).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn the_owner_virtual_pad_overrides_the_automatic_choice_and_the_plan() {
        use crate::arrival::{ControllerType as C, EmulatorKind as E};
        let p = |k: &str| vec![k.to_string()];
        assert_eq!(virtual_pad("auto"), None);
        assert_eq!(
            virtual_pad("plain"),
            None,
            "a stored plain reads as Automatic"
        );
        for (choice, kind) in [
            ("xbox", E::Xbox),
            ("xbox_360", E::Xbox360),
            ("dualsense", E::Dualsense),
            ("dualshock4", E::Dualshock4),
        ] {
            assert_eq!(virtual_pad(choice), Some(kind));
            assert_eq!(
                emulator_for(&[], Some(kind), &[], C::Dualsense, true).unwrap(),
                kind
            );
            assert_eq!(
                emulator_for(&p("dualsense"), Some(kind), &[], C::Xbox, false).unwrap(),
                kind
            );
        }
        // Auto keeps today's choice; an unknown plan kind still fails.
        assert_eq!(
            emulator_for(&[], virtual_pad("auto"), &[], C::Xbox, false).unwrap(),
            E::Xbox
        );
        assert!(emulator_for(&p("xbox"), Some(E::Xbox), &[], C::Xbox, false).is_err());
    }

    #[test]
    fn automatic_takes_the_held_kind_when_listed_else_the_first() {
        use crate::arrival::{ControllerType as C, EmulatorKind as E};
        let list = [E::Xbox360, E::Xbox];
        // The pad held, when the game accepts it.
        assert_eq!(
            emulator_for(&[], None, &list, C::Xbox, false).unwrap(),
            E::Xbox
        );
        // A DualSense and a plain pad get the list's first.
        assert_eq!(
            emulator_for(&[], None, &list, C::Dualsense, true).unwrap(),
            E::Xbox360
        );
        assert_eq!(
            emulator_for(&[], None, &list, C::Generic, false).unwrap(),
            E::Xbox360
        );
        // An empty list: any pad works.
        assert_eq!(
            emulator_for(&[], None, &[], C::Dualsense, true).unwrap(),
            E::Dualsense
        );
        // The game's own type wins over the list; the plan comes before it.
        assert_eq!(
            emulator_for(&[], Some(E::Dualsense), &list, C::Xbox, false).unwrap(),
            E::Dualsense
        );
        let plan = vec!["dualsense".to_string()];
        assert_eq!(
            emulator_for(&plan, None, &list, C::Xbox, false).unwrap(),
            E::Dualsense
        );
    }

    #[test]
    fn automatic_prefers_a_listed_edge_over_dualsense_compatibility() {
        use crate::arrival::{ControllerType as C, EmulatorKind as E};
        for list in [
            [E::Xbox, E::DualsenseEdge],
            [E::Dualsense, E::DualsenseEdge],
        ] {
            assert_eq!(
                emulator_for(&[], None, &list, C::DualsenseEdge, true).unwrap(),
                E::DualsenseEdge
            );
        }
        assert_eq!(
            emulator_for(&[], None, &[E::Xbox, E::Dualsense], C::DualsenseEdge, true).unwrap(),
            E::DualsenseEdge
        );
    }

    #[test]
    fn selection_follows_the_plan_and_defaults_to_today() {
        let plan = |k: &[&str]| k.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            session_output(&plan(&["dualsense", "dualsense"])).unwrap(),
            VirtualOutput::DualSense
        );
        let mixed = session_output(&plan(&["dualsense", "generic"]))
            .unwrap_err()
            .to_string();
        assert!(mixed.contains("mixes"), "{mixed}");
        assert_eq!(
            session_output(&plan(&["generic"])).unwrap(),
            VirtualOutput::Generic
        );
        assert_eq!(session_output(&[]).unwrap(), VirtualOutput::Generic);
        let err = session_output(&plan(&["xbox"])).unwrap_err().to_string();
        assert!(err.contains("xbox"), "{err}");
    }
}
