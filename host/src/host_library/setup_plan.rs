//! What an installed game still needs before Play, as steps MyGS can take itself:
//! set up a store's support, sign in to a store. Built from the early launch check's blockers, so every store gets the same plan.
use super::LaunchCheck;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    /// The store's own support download (Steam: the standalone core).
    Support,
    /// The store's sign-in dialog.
    SignIn,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SetupStep {
    pub kind: StepKind,
    pub store: String,
    pub label: String,
    /// Bytes, when known before the download starts.
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SetupPlan {
    pub steps: Vec<SetupStep>,
    /// False when something MyGS cannot do blocks the game (the Steam app is not installed).
    pub actionable: bool,
}

/// A blocker a sign-in clears, for any store.
fn sign_in(code: &str) -> bool {
    code == mygs_store_contract::codes::SIGNIN_REQUIRED
        || code == mygs_store_steam::policy::LaunchRequirement::SignIn.code()
}

/// `None` when the game can start now. Steps run in order: support, sign-in. `support`: the
/// store's support is not installed and the game's route uses it.
pub fn plan(store: &str, name: &str, check: &LaunchCheck, support: bool) -> Option<SetupPlan> {
    // A route that starts now only notes why it was chosen; its blockers stop nothing.
    let blockers: &[String] = if check.route.is_some() {
        &[]
    } else {
        &check.blockers
    };
    let step = |kind, label: String| SetupStep {
        kind,
        store: store.to_owned(),
        label,
        size: None,
    };
    let mut steps = vec![];
    if support {
        steps.push(step(StepKind::Support, format!("Set up {name} support")));
    }
    if blockers.iter().any(|code| sign_in(code)) {
        steps.push(step(StepKind::SignIn, format!("Sign in to {name}")));
    }
    let actionable = blockers.iter().all(|code| sign_in(code));
    (!steps.is_empty() || !actionable).then_some(SetupPlan { steps, actionable })
}

/// Steam's support is the standalone core: needed when the game plays standalone, or will
/// once signed in (with the Steam app installed a sign-in does not lead to standalone).
pub fn steam_needs_core(check: &LaunchCheck, core_installed: bool) -> bool {
    !core_installed
        && (check.route == Some("standalone")
            || (check.route.is_none() && check.blockers.iter().all(|code| sign_in(code))))
}

/// A Steam game with no launch details yet: on a machine without the core they need the core's
/// Steam client, so setting it up is the step that builds them (the library reloads after it).
pub fn steam_without_launch(core_installed: bool) -> Option<SetupPlan> {
    (!core_installed).then(|| SetupPlan {
        steps: vec![SetupStep {
            kind: StepKind::Support,
            store: crate::resolver::STEAM_STORE.to_owned(),
            label: "Set up Steam support".into(),
            size: None,
        }],
        actionable: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_library::route_check;
    use mygs_store_steam::policy::{
        self, Backend, Evidence, Official, RouteFacts, Session, ToolFact,
    };

    fn facts() -> RouteFacts {
        RouteFacts {
            choice: None,
            evidence: Evidence::Unknown,
            blocked_by_game: false,
            session: Session::Usable,
            official: Official::NotInstalled,
            official_idle: false,
            steam_tool: ToolFact::MygsEnvironment,
            no_backup_space: false,
            update_pending: false,
            steam_app_copy: false,
            location: None,
        }
    }

    /// Steam's plan for a Ubisoft game (Rayman Origins): it needs `SteamClient023`, which a
    /// missing core counts as having and an installed core has only when it exports it.
    fn steam(facts: &RouteFacts, core: Option<&[&str]>) -> Option<SetupPlan> {
        let mut facts = facts.clone();
        let clients: Vec<String> = core
            .unwrap_or(&[mygs_store_steam::required_launcher::STEAM_CLIENT])
            .iter()
            .map(|c| c.to_string())
            .collect();
        facts.blocked_by_game = !clients
            .iter()
            .any(|c| c == mygs_store_steam::required_launcher::STEAM_CLIENT);
        let check = route_check(policy::route(&facts), false);
        plan(
            "steam",
            "Steam",
            &check,
            steam_needs_core(&check, core.is_some()),
        )
    }

    fn kinds(plan: &SetupPlan) -> Vec<(StepKind, &str)> {
        plan.steps
            .iter()
            .map(|s| (s.kind, s.label.as_str()))
            .collect()
    }

    #[test]
    fn missing_launch_details_without_a_core_set_up_steam_support() {
        let plan = steam_without_launch(false).unwrap();
        assert!(plan.actionable);
        assert_eq!(kinds(&plan), [(StepKind::Support, "Set up Steam support")]);
        assert_eq!(steam_without_launch(true), None);
    }

    #[test]
    fn no_core_sets_up_steam_support_and_signs_in_when_needed() {
        let plan = steam(&facts(), None).unwrap();
        assert!(plan.actionable);
        assert_eq!(kinds(&plan), [(StepKind::Support, "Set up Steam support")]);
        let signed_out = RouteFacts {
            session: Session::Missing,
            ..facts()
        };
        let plan = steam(&signed_out, None).unwrap();
        assert!(plan.actionable);
        assert_eq!(
            kinds(&plan),
            [
                (StepKind::Support, "Set up Steam support"),
                (StepKind::SignIn, "Sign in to Steam")
            ]
        );
    }

    /// A Ubisoft Steam game (`-uplay_steam_mode` or Connect's install script marks it a
    /// game requirement) only ever plans Steam's own steps: no store is added and no
    /// launcher downloaded at Play, whatever the core and session.
    #[test]
    fn a_ubisoft_steam_game_plans_only_steam_steps() {
        let signed_out = RouteFacts {
            session: Session::Missing,
            ..facts()
        };
        for facts in [facts(), signed_out] {
            for core in [
                None,
                Some(&["SteamClient022"][..]),
                Some(&["SteamClient023"][..]),
            ] {
                let Some(plan) = steam(&facts, core) else {
                    continue;
                };
                for step in &plan.steps {
                    assert_eq!(step.store, "steam");
                    let kind = serde_json::to_value(step.kind).unwrap();
                    assert!(kind == "support" || kind == "sign_in", "{kind}");
                }
            }
        }
    }

    #[test]
    fn a_core_with_steam_client_023_needs_nothing() {
        assert_eq!(
            steam(&facts(), Some(&["SteamClient022", "SteamClient023"])),
            None
        );
        // The Steam app plays its own copy: no core is needed either (a MyGS copy never goes
        // through the Steam app).
        let client = RouteFacts {
            choice: Some(Backend::Hybrid),
            official: Official::Closed,
            steam_app_copy: true,
            ..facts()
        };
        assert_eq!(steam(&client, None), None);
    }

    #[test]
    fn the_steam_app_route_without_the_steam_app_is_not_actionable() {
        // An older core without SteamClient023: the game needs the Steam app, not installed.
        let plan = steam(&facts(), Some(&["SteamClient022"])).unwrap();
        assert!(!plan.actionable);
        assert!(plan.steps.is_empty());
        let chose_steam = RouteFacts {
            choice: Some(Backend::Hybrid),
            ..facts()
        };
        // Without the Steam app a Steam choice is ignored; the game plays with MyGS.
        assert_eq!(steam(&chose_steam, None), steam(&facts(), None));
        // With the Steam app installed the same game is ready.
        let installed = RouteFacts {
            official: Official::Closed,
            ..facts()
        };
        assert_eq!(steam(&installed, Some(&["SteamClient022"])), None);
    }

    /// A store game that is ready, or only signed out, needs no store added first: a
    /// ready one has no plan and a signed-out one only signs in. Any other blocker is not
    /// something MyGS can do.
    #[test]
    fn a_store_game_plans_only_a_sign_in() {
        let ready = LaunchCheck {
            route: Some("local"),
            ..LaunchCheck::default()
        };
        assert_eq!(plan("gog", "GOG", &ready, false), None);
        let signed_out = LaunchCheck {
            blockers: vec![mygs_store_contract::codes::SIGNIN_REQUIRED.into()],
            ..LaunchCheck::default()
        };
        let plan = super::plan("gog", "GOG", &signed_out, false).unwrap();
        assert!(plan.actionable);
        assert_eq!(kinds(&plan), [(StepKind::SignIn, "Sign in to GOG")]);
        let broken = LaunchCheck {
            blockers: vec!["installation_unavailable".into()],
            ..LaunchCheck::default()
        };
        assert!(
            !super::plan("gog", "GOG", &broken, false)
                .unwrap()
                .actionable
        );
    }
}
