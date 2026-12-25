//! One row per route cell, pure over `RouteFacts` and the default progress location.
#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_store_steam::policy::{
    Backend, Blocker, Evidence, LaunchRequirement, Official, Route, RouteFacts, Session, ToolFact,
    route,
};
use mygs_store_steam::progress::{HomeRoots, Install, Location, default_location};
use std::path::PathBuf;

fn real() -> HomeRoots {
    HomeRoots::for_home("/home/owner".into())
}
fn native(steam_installed: bool) -> Install {
    Install {
        steam_installed,
        prefix: None,
        environment_id: None,
        tool: None,
    }
}
fn windows(steam_installed: bool, environment: Option<&str>) -> Install {
    Install {
        steam_installed,
        prefix: Some("/steam/steamapps/compatdata/620".into()),
        environment_id: environment.map(str::to_owned),
        tool: None,
    }
}
fn facts(install: &Install, session: Session, official: Official, tool: ToolFact) -> RouteFacts {
    RouteFacts {
        choice: None,
        evidence: Evidence::Unknown,
        blocked_by_game: false,
        session,
        official,
        // A running Steam app is busy unless a row says otherwise.
        official_idle: false,
        steam_tool: tool,
        no_backup_space: false,
        update_pending: false,
        // The cells check the MyGS-copy rows and locations; Steam-app copies have their own test.
        steam_app_copy: false,
        location: default_location(install, &real()),
    }
}
fn home() -> Location {
    Location::Home(real())
}
fn prefix() -> Location {
    Location::SteamPrefix {
        prefix: PathBuf::from("/steam/steamapps/compatdata/620"),
    }
}

#[test]
fn ss_ac_1_route_matrix() {
    use Official::*;
    use Session::*;
    use ToolFact::*;
    let cells: Vec<(&str, RouteFacts, Result<Route, LaunchRequirement>, Location)> = vec![
        (
            "A",
            facts(&native(false), Usable, Closed, NotWindows),
            Ok(Route::Standalone),
            home(),
        ),
        (
            "B",
            facts(&native(false), Missing, Closed, NotWindows),
            Err(LaunchRequirement::SignIn),
            home(),
        ),
        (
            "C",
            facts(&native(true), Usable, Closed, NotWindows),
            Ok(Route::Standalone),
            home(),
        ),
        (
            "D",
            facts(&native(true), Usable, Running, NotWindows),
            Err(LaunchRequirement::CloseSteam),
            home(),
        ),
        (
            "E",
            facts(&windows(true, None), Usable, Closed, SteamToolReady),
            Ok(Route::Standalone),
            prefix(),
        ),
        (
            "F",
            facts(&windows(true, None), Usable, Closed, SteamToolMissing),
            Err(LaunchRequirement::IndependentEnvironment),
            prefix(),
        ),
        // Migrated: Task 1 cleared environment_id, so the record names compatdata.
        (
            "G",
            facts(&windows(true, None), Usable, Closed, SteamToolReady),
            Ok(Route::Standalone),
            prefix(),
        ),
        (
            "H",
            facts(
                &windows(false, Some("steam-account-1-620")),
                Usable,
                NotInstalled,
                MygsEnvironment,
            ),
            Ok(Route::Standalone),
            Location::MygsEnvironment {
                environment_id: "steam-account-1-620".into(),
            },
        ),
        (
            "I",
            facts(&native(true), Rejected, Closed, NotWindows),
            Err(LaunchRequirement::SignIn),
            home(),
        ),
        (
            "J",
            facts(&native(true), UsableOffline, NotInstalled, NotWindows),
            Ok(Route::Standalone),
            home(),
        ),
        // Another account: same facts and the same location as A; Cloud owns the difference.
        (
            "K",
            facts(&native(true), Usable, Closed, NotWindows),
            Ok(Route::Standalone),
            home(),
        ),
        (
            "L",
            RouteFacts {
                evidence: Evidence::Failed,
                ..facts(&windows(true, None), Usable, Closed, SteamToolReady)
            },
            Ok(Route::Standalone),
            prefix(),
        ),
        (
            "M choice",
            RouteFacts {
                choice: Some(Backend::Hybrid),
                ..facts(&native(true), Usable, Closed, NotWindows)
            },
            Ok(Route::Standalone),
            home(),
        ),
        (
            "M requirement",
            RouteFacts {
                blocked_by_game: true,
                ..facts(&native(true), Usable, Closed, NotWindows)
            },
            Ok(Route::SteamClient(Blocker::GameRequirement)),
            home(),
        ),
    ];
    for (cell, facts, expected, location) in cells {
        assert_eq!(route(&facts), expected, "cell {cell}");
        assert_eq!(facts.location, Some(location), "cell {cell} location");
    }
    // L, M choice: a MyGS copy plays standalone after a recorded failure or a Steam choice.
    let reset = RouteFacts {
        evidence: Evidence::Unknown,
        ..facts(&windows(true, None), Usable, Closed, SteamToolReady)
    };
    assert_eq!(route(&reset), Ok(Route::Standalone));
}

#[test]
fn no_session_and_no_client_needs_sign_in() {
    for session in [Session::Missing, Session::Rejected] {
        let facts = facts(
            &native(false),
            session,
            Official::NotInstalled,
            ToolFact::NotWindows,
        );
        assert_eq!(route(&facts), Err(LaunchRequirement::SignIn));
    }
}

#[test]
fn choosing_standalone_with_the_client_running_asks_to_close_steam() {
    let facts = RouteFacts {
        choice: Some(Backend::Standalone),
        ..facts(
            &native(true),
            Session::Usable,
            Official::Running,
            ToolFact::NotWindows,
        )
    };
    assert_eq!(route(&facts), Err(LaunchRequirement::CloseSteam));
}

#[test]
fn choice_beats_every_blocker() {
    let blocked = RouteFacts {
        evidence: Evidence::Failed,
        blocked_by_game: true,
        ..facts(
            &windows(true, None),
            Session::Usable,
            Official::Closed,
            ToolFact::SteamToolMissing,
        )
    };
    assert_eq!(
        route(&RouteFacts {
            choice: Some(Backend::Standalone),
            ..blocked.clone()
        }),
        Ok(Route::Standalone)
    );
    assert_eq!(
        route(&RouteFacts {
            choice: Some(Backend::Hybrid),
            ..blocked.clone()
        }),
        Ok(Route::SteamClient(Blocker::GameRequirement))
    );
    // A Steam choice is the player's only on the Steam app's own copy.
    assert_eq!(
        route(&RouteFacts {
            choice: Some(Backend::Hybrid),
            steam_app_copy: true,
            ..blocked
        }),
        Ok(Route::SteamClient(Blocker::PlayerChoice))
    );
}

#[test]
fn a_blocker_beats_evidence_and_unknown_evidence_is_standalone() {
    let base = facts(
        &native(true),
        Session::Usable,
        Official::Closed,
        ToolFact::NotWindows,
    );
    assert_eq!(route(&base), Ok(Route::Standalone));
    assert_eq!(
        route(&RouteFacts {
            evidence: Evidence::Working,
            ..base.clone()
        }),
        Ok(Route::Standalone)
    );
    assert_eq!(
        route(&RouteFacts {
            evidence: Evidence::Working,
            official: Official::Running,
            ..base.clone()
        }),
        Err(LaunchRequirement::CloseSteam)
    );
    assert_eq!(
        route(&RouteFacts {
            evidence: Evidence::Failed,
            session: Session::Rejected,
            ..base
        }),
        Err(LaunchRequirement::SignIn)
    );
}

#[test]
fn the_client_route_needs_an_installed_client() {
    let base = facts(
        &native(true),
        Session::Usable,
        Official::NotInstalled,
        ToolFact::NotWindows,
    );
    assert_eq!(
        route(&RouteFacts {
            blocked_by_game: true,
            ..base.clone()
        }),
        Err(LaunchRequirement::SteamClient)
    );
    // Without the Steam app, a Steam choice or an earlier failure still plays with MyGS.
    for facts in [
        RouteFacts {
            choice: Some(Backend::Hybrid),
            ..base.clone()
        },
        RouteFacts {
            evidence: Evidence::Failed,
            ..base
        },
    ] {
        assert_eq!(route(&facts), Ok(Route::Standalone));
    }
}

#[test]
fn no_space_for_the_first_backup_is_shown_on_the_game() {
    let ready = facts(
        &windows(true, None),
        Session::Usable,
        Official::Closed,
        ToolFact::SteamToolReady,
    );
    assert_eq!(route(&ready), Ok(Route::Standalone));
    assert_eq!(
        route(&RouteFacts {
            no_backup_space: true,
            ..ready
        }),
        Err(LaunchRequirement::BackupSpace)
    );
}

#[test]
fn steams_prefix_is_ready_only_with_an_installed_steam_tool() {
    use mygs_store_steam::client::steam_tool_fact;
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let tool = temp.path().join("Proton - Experimental/proton");
    std::fs::create_dir_all(tool.parent().unwrap()).unwrap();
    std::fs::write(&tool, "fixture").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let install = |tool: Option<PathBuf>| Install {
        tool,
        ..windows(true, None)
    };
    assert_eq!(
        steam_tool_fact(Some(&prefix()), &install(Some(tool.clone()))),
        ToolFact::SteamToolReady
    );
    for missing in [
        None,
        Some(temp.path().join("removed/proton")),
        Some(tool.parent().unwrap().to_path_buf()),
    ] {
        assert_eq!(
            steam_tool_fact(Some(&prefix()), &install(missing)),
            ToolFact::SteamToolMissing
        );
    }
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        steam_tool_fact(Some(&prefix()), &install(Some(tool.clone()))),
        ToolFact::SteamToolMissing
    );
    assert_eq!(
        steam_tool_fact(Some(&home()), &install(Some(tool))),
        ToolFact::NotWindows
    );
}

#[test]
fn a_pending_update_is_shown_on_a_mygs_copy() {
    let pending = RouteFacts {
        update_pending: true,
        ..facts(
            &native(true),
            Session::Usable,
            Official::Closed,
            ToolFact::NotWindows,
        )
    };
    // Steam applies the update itself; standalone would run the old build. A MyGS copy
    // never goes to the Steam app for it: the reason shows on the game.
    for choice in [None, Some(Backend::Hybrid)] {
        assert_eq!(
            route(&RouteFacts {
                choice,
                ..pending.clone()
            }),
            Err(LaunchRequirement::UpdateRequired)
        );
    }
    assert_eq!(
        route(&RouteFacts {
            choice: Some(Backend::Standalone),
            ..pending.clone()
        }),
        Err(LaunchRequirement::UpdateRequired)
    );
    // Without the Steam app nothing can apply the update: not a sign-in or install-Steam ask.
    for session in [Session::Usable, Session::Missing] {
        for choice in [None, Some(Backend::Hybrid)] {
            assert_eq!(
                route(&RouteFacts {
                    choice,
                    session,
                    official: Official::NotInstalled,
                    ..pending.clone()
                }),
                Err(LaunchRequirement::UpdateRequired)
            );
        }
    }
}

#[test]
fn a_steam_app_copy_plays_through_the_steam_app() {
    // A MyGS copy with the Steam app closed and MyGS signed in plays standalone.
    let mygs = facts(
        &native(false),
        Session::Usable,
        Official::Closed,
        ToolFact::NotWindows,
    );
    assert_eq!(route(&mygs), Ok(Route::Standalone));
    let steam = RouteFacts {
        steam_app_copy: true,
        ..mygs.clone()
    };
    assert_eq!(route(&steam), Ok(Route::SteamClient(Blocker::SteamAppCopy)));
    // The per-game choice still wins, and standalone beside a running Steam app is refused.
    assert_eq!(
        route(&RouteFacts {
            choice: Some(Backend::Standalone),
            ..steam.clone()
        }),
        Ok(Route::Standalone)
    );
    assert_eq!(
        route(&RouteFacts {
            choice: Some(Backend::Standalone),
            official: Official::Running,
            ..steam.clone()
        }),
        Err(LaunchRequirement::CloseSteam)
    );
    assert_eq!(
        route(&RouteFacts {
            choice: Some(Backend::Hybrid),
            ..steam.clone()
        }),
        Ok(Route::SteamClient(Blocker::PlayerChoice))
    );
    // It still needs the Steam app installed.
    assert_eq!(
        route(&RouteFacts {
            official: Official::NotInstalled,
            ..steam.clone()
        }),
        Err(LaunchRequirement::SteamClient)
    );
}

#[test]
fn an_idle_running_steam_app_is_closed_first_and_a_busy_one_keeps_the_game() {
    // A MyGS copy beside an idle Steam app plays standalone after closing it.
    let mygs = facts(
        &native(false),
        Session::Usable,
        Official::Running,
        ToolFact::NotWindows,
    );
    let idle = RouteFacts {
        official_idle: true,
        ..mygs.clone()
    };
    assert_eq!(route(&idle), Ok(Route::StandaloneClosingSteam));
    assert_eq!(Route::StandaloneClosingSteam.backend(), Backend::Standalone);
    // Running a game of its own or downloading: asks to close Steam, never plays through it.
    assert_eq!(route(&mygs), Err(LaunchRequirement::CloseSteam));
    // A closed Steam app needs no close step.
    assert_eq!(
        route(&RouteFacts {
            official: Official::Closed,
            ..idle.clone()
        }),
        Ok(Route::Standalone)
    );
    // Steam-app copies are unchanged.
    assert_eq!(
        route(&RouteFacts {
            steam_app_copy: true,
            ..idle.clone()
        }),
        Ok(Route::SteamClient(Blocker::SteamAppCopy))
    );
    // Beside an idle Steam app every other blocker is a reason on the game, a recorded
    // failure plays standalone, and only a game requirement keeps the Steam app.
    let blocked: [(RouteFacts, Result<Route, LaunchRequirement>); 6] = [
        (
            RouteFacts {
                session: Session::Missing,
                ..idle.clone()
            },
            Err(LaunchRequirement::SignIn),
        ),
        (
            RouteFacts {
                blocked_by_game: true,
                ..idle.clone()
            },
            Ok(Route::SteamClient(Blocker::GameRequirement)),
        ),
        (
            RouteFacts {
                evidence: Evidence::Failed,
                ..idle.clone()
            },
            Ok(Route::StandaloneClosingSteam),
        ),
        (
            RouteFacts {
                steam_tool: ToolFact::SteamToolMissing,
                ..idle.clone()
            },
            Err(LaunchRequirement::IndependentEnvironment),
        ),
        (
            RouteFacts {
                no_backup_space: true,
                ..idle.clone()
            },
            Err(LaunchRequirement::BackupSpace),
        ),
        (
            RouteFacts {
                update_pending: true,
                ..idle.clone()
            },
            Err(LaunchRequirement::UpdateRequired),
        ),
    ];
    for (facts, expected) in blocked {
        assert_eq!(route(&facts), expected);
    }
}

#[test]
fn a_per_game_standalone_choice_closes_an_idle_steam_app_and_refuses_beside_a_busy_one() {
    let chosen = RouteFacts {
        choice: Some(Backend::Standalone),
        ..facts(
            &native(false),
            Session::Usable,
            Official::Running,
            ToolFact::NotWindows,
        )
    };
    assert_eq!(route(&chosen), Err(LaunchRequirement::CloseSteam));
    let idle = RouteFacts {
        official_idle: true,
        ..chosen
    };
    assert_eq!(route(&idle), Ok(Route::StandaloneClosingSteam));
    // Signed out of MyGS: asks to sign in before anything is closed.
    assert_eq!(
        route(&RouteFacts {
            session: Session::Missing,
            ..idle
        }),
        Err(LaunchRequirement::SignIn)
    );
}

#[test]
fn a_mygs_copy_never_plays_through_steam_after_a_failure_and_a_steam_app_copy_still_does() {
    // Slime Rancher on GamingPc, a MyGS copy with a failed record and Steam installed.
    let failed = RouteFacts {
        evidence: Evidence::Failed,
        ..facts(
            &native(false),
            Session::Usable,
            Official::Closed,
            ToolFact::NotWindows,
        )
    };
    assert_eq!(route(&failed), Ok(Route::Standalone));
    // An idle Steam app open is still closed first and the copy plays standalone.
    assert_eq!(
        route(&RouteFacts {
            official: Official::Running,
            official_idle: true,
            ..failed.clone()
        }),
        Ok(Route::StandaloneClosingSteam)
    );
    assert_eq!(
        route(&RouteFacts {
            official: Official::Running,
            official_idle: true,
            evidence: Evidence::Unknown,
            ..failed.clone()
        }),
        Ok(Route::StandaloneClosingSteam)
    );
    // The Steam app's own copy still plays through the Steam app.
    assert_eq!(
        route(&RouteFacts {
            steam_app_copy: true,
            ..failed
        }),
        Ok(Route::SteamClient(Blocker::SteamAppCopy))
    );
}
