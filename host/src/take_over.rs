use mygs_store_contract::codes;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TakeOverFrom {
    pub game: String,
    pub device: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    pub code: &'static str,
    pub game: String,
    pub device: String,
    pub game_id: String,
    pub device_id: String,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.code == codes::VIEWERS_FULL {
            write!(f, "{} has no room for another screen.", self.game)
        } else if self.code == codes::VIEWER_FORMAT {
            write!(
                f,
                "This device cannot show {} as it is streamed.",
                self.game
            )
        } else if self.code == codes::DEVICE_NOT_ALLOWED {
            f.write_str("This device is not allowed to do that on this host.")
        } else if self.code == codes::GAME_WAITING {
            write!(f, "{} is still running.", self.game)
        } else {
            write!(f, "{} is playing on {}.", self.game, self.device)
        }
    }
}

impl std::error::Error for Refusal {}

impl Refusal {
    pub fn wire(&self) -> Value {
        json!({
            "code": self.code,
            "category": "conflict",
            "game": self.game,
            "device": self.device,
            "game_id": self.game_id,
            "device_id": self.device_id,
        })
    }

    /// `wire` for the device that asked. `watchable` is set when the game is on another
    /// screen and the host would admit this device to join it now (group member, room
    /// for a screen), so a device offers Join (or Watch on an older one) only where it works.
    pub fn wire_for(&self, watch: &WatchPlan) -> Value {
        let mut wire = self.wire();
        if self.code == codes::GAME_ON_OTHER_SCREEN && *watch == WatchPlan::Admit {
            wire["watchable"] = json!(true);
            // Join (`JOIN_CAPABILITY`): the device offers Join with the game and lead
            // it saw; an older one reads only `watchable` and offers Watch.
            wire["joinable"] = json!(true);
        }
        wire
    }
}

pub struct Running<'a> {
    pub game: &'a str,
    pub game_name: &'a str,
    pub owner: &'a str,
    pub owner_name: &'a str,
    pub owner_id: &'a str,
    pub watched: bool,
    /// Played on the host's own screen (`myhost local-launch`): its owner is the host
    /// itself, and nothing watches or follows it.
    pub local: bool,
}

impl Running<'_> {
    pub fn refusal(&self, code: &'static str) -> Refusal {
        Refusal {
            code,
            game: self.game_name.into(),
            device: self.owner_name.into(),
            game_id: self.game.into(),
            device_id: self.owner_id.into(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum LaunchPlan {
    Start,
    ResumeOwn,
    HandOver {
        close_screen: bool,
    },
    CloseThenStart,
    /// Play here, confirmed, for the game played on the host's own screen.
    TakeLocal,
    Refuse(Refusal),
}

#[derive(Debug, PartialEq, Eq)]
pub enum ResumePlan {
    NotRunning,
    Own,
    HandOver {
        close_screen: bool,
    },
    /// Play here for the game on the host's own screen.
    TakeLocal,
}

/// A Launch of the game the host runs is always Play here, whoever started it and wherever
/// it shows: no question. Another game still answers `host-busy`
/// or `game-waiting`.
pub fn plan_launch(
    running: Option<&Running>,
    device: &str,
    game: &str,
    take_over: bool,
    take_over_from: Option<&TakeOverFrom>,
) -> LaunchPlan {
    let Some(running) = running else {
        return LaunchPlan::Start;
    };
    let own = running.owner == device;
    if running.game == game {
        return if running.local {
            LaunchPlan::TakeLocal
        } else if own && !running.watched {
            LaunchPlan::ResumeOwn
        } else {
            LaunchPlan::HandOver {
                close_screen: running.watched,
            }
        };
    }
    if running.local {
        // A game played on the host's own screen is never closed or replaced from here.
        return LaunchPlan::Refuse(running.refusal(codes::HOST_BUSY));
    }
    let stale_confirmation = take_over
        && take_over_from
            .is_some_and(|from| from.game != running.game || from.device != running.owner_id);
    match running.watched {
        true => LaunchPlan::Refuse(running.refusal(codes::HOST_BUSY)),
        false if stale_confirmation => LaunchPlan::Refuse(running.refusal(codes::GAME_WAITING)),
        false if own || take_over => LaunchPlan::CloseThenStart,
        false => LaunchPlan::Refuse(running.refusal(codes::GAME_WAITING)),
    }
}

/// Resume follows `plan_launch`'s rule: the running game moves to the device asking.
pub fn plan_resume(running: Option<&Running>, device: &str) -> ResumePlan {
    match running {
        None => ResumePlan::NotRunning,
        Some(running) if running.local => ResumePlan::TakeLocal,
        Some(running) if running.owner == device => ResumePlan::Own,
        Some(running) => ResumePlan::HandOver {
            close_screen: running.watched,
        },
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum WatchPlan {
    NotRunning,
    Admit,
    Refuse(Refusal),
}

/// Screens per game, the lead included: fixed at 4, no setting.
pub const MAX_VIEWERS: usize = 4;

/// A device asking to join the running game beside its lead.
pub struct Joining<'a> {
    pub device: &'a str,
    /// A group member (not a self-stream grant), resolved from the authenticated connection.
    pub member: bool,
    /// The game and lead the device saw when it chose Join; None from an older device.
    pub expected: Option<&'a TakeOverFrom>,
}

/// `others` are the screens joined beside the lead, not counting this device's own earlier
/// one (joining again replaces it). `max_screens` counts the lead.
pub fn plan_watch(
    running: Option<&Running>,
    joining: &Joining,
    others: usize,
    max_screens: usize,
) -> WatchPlan {
    let Some(running) = running else {
        return WatchPlan::NotRunning;
    };
    let stale = joining
        .expected
        .is_some_and(|from| from.game != running.game || from.device != running.owner_id);
    let refuse = |code| WatchPlan::Refuse(running.refusal(code));
    if !joining.member {
        refuse(codes::DEVICE_NOT_ALLOWED)
    } else if running.local {
        // Watching the host's own screen is not offered.
        refuse(codes::GAME_ON_OTHER_SCREEN)
    } else if !running.watched {
        // Nothing to follow: the device resumes the game itself.
        refuse(codes::GAME_WAITING)
    } else if stale || running.owner == joining.device || max_screens <= 1 {
        refuse(codes::GAME_ON_OTHER_SCREEN)
    } else if others + 1 >= max_screens {
        refuse(codes::VIEWERS_FULL)
    } else {
        WatchPlan::Admit
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Joining, LaunchPlan, MAX_VIEWERS, Refusal, ResumePlan, Running, TakeOverFrom, WatchPlan,
        plan_launch, plan_resume, plan_watch,
    };
    use mygs_store_contract::codes;
    use serde_json::json;

    fn running(watched: bool) -> Running<'static> {
        Running {
            game: "cup",
            game_name: "Cuphead",
            owner: "tv",
            owner_name: "TV",
            owner_id: "tv",
            watched,
            local: false,
        }
    }

    fn local() -> Running<'static> {
        Running {
            owner: "host-id",
            owner_name: "Box",
            owner_id: "host-id",
            local: true,
            ..running(false)
        }
    }

    fn local_refusal(code: &'static str) -> Refusal {
        Refusal {
            device: "Box".into(),
            device_id: "host-id".into(),
            ..refusal(code)
        }
    }

    #[test]
    fn the_hosts_own_game_moves_on_play_here_without_a_question() {
        let from = |game: &str, device: &str| TakeOverFrom {
            game: game.into(),
            device: device.into(),
        };
        // Any confirmation, none, or one for another holder: the same game is Play here.
        for take_over in [false, true] {
            for from in [
                None,
                Some(from("cup", "host-id")),
                Some(from("hades", "tv")),
            ] {
                assert_eq!(
                    plan_launch(Some(&local()), "phone", "cup", take_over, from.as_ref()),
                    LaunchPlan::TakeLocal
                );
            }
        }
    }

    #[test]
    fn another_game_on_the_hosts_own_screen_keeps_the_host_busy() {
        for take_over in [false, true] {
            assert_eq!(
                plan_launch(Some(&local()), "phone", "hades", take_over, None),
                LaunchPlan::Refuse(local_refusal(codes::HOST_BUSY))
            );
        }
    }

    #[test]
    fn the_hosts_own_game_is_taken_on_resume_and_never_watched() {
        assert_eq!(plan_resume(Some(&local()), "phone"), ResumePlan::TakeLocal);
        let joining = Joining {
            device: "phone",
            member: true,
            expected: None,
        };
        let plan = plan_watch(Some(&local()), &joining, 0, MAX_VIEWERS);
        assert_eq!(
            plan,
            WatchPlan::Refuse(local_refusal(codes::GAME_ON_OTHER_SCREEN))
        );
        let WatchPlan::Refuse(refusal) = plan else {
            unreachable!()
        };
        assert!(
            refusal
                .wire_for(&WatchPlan::NotRunning)
                .get("watchable")
                .is_none()
        );
    }

    fn refusal(code: &'static str) -> Refusal {
        Refusal {
            code,
            game: "Cuphead".into(),
            device: "TV".into(),
            game_id: "cup".into(),
            device_id: "tv".into(),
        }
    }

    mod plan_launch_table {
        use super::*;

        #[test]
        fn no_running_game_starts() {
            for take_over in [false, true] {
                assert_eq!(
                    plan_launch(None, "phone", "cup", take_over, None),
                    LaunchPlan::Start
                );
            }
        }

        #[test]
        fn own_waiting_game_resumes() {
            for take_over in [false, true] {
                assert_eq!(
                    plan_launch(Some(&running(false)), "tv", "cup", take_over, None),
                    LaunchPlan::ResumeOwn
                );
            }
        }

        #[test]
        fn own_watched_game_closes_the_old_screen() {
            for take_over in [false, true] {
                assert_eq!(
                    plan_launch(Some(&running(true)), "tv", "cup", take_over, None),
                    LaunchPlan::HandOver { close_screen: true }
                );
            }
        }

        #[test]
        fn another_devices_waiting_game_hands_over() {
            for take_over in [false, true] {
                assert_eq!(
                    plan_launch(Some(&running(false)), "phone", "cup", take_over, None),
                    LaunchPlan::HandOver {
                        close_screen: false
                    }
                );
            }
        }

        #[test]
        fn another_devices_watched_game_moves_without_a_question() {
            for take_over in [false, true] {
                assert_eq!(
                    plan_launch(Some(&running(true)), "phone", "cup", take_over, None),
                    LaunchPlan::HandOver { close_screen: true }
                );
            }
        }

        #[test]
        fn a_stale_confirmation_still_moves_the_same_game() {
            let from = TakeOverFrom {
                game: "cup".into(),
                device: "living-room-tv".into(),
            };
            for watched in [false, true] {
                assert_eq!(
                    plan_launch(Some(&running(watched)), "phone", "cup", true, Some(&from)),
                    LaunchPlan::HandOver {
                        close_screen: watched
                    }
                );
            }
        }

        #[test]
        fn a_stale_confirmation_for_another_game_names_the_current_state() {
            for (watched, code) in [(false, codes::GAME_WAITING), (true, codes::HOST_BUSY)] {
                let from = TakeOverFrom {
                    game: "other-game".into(),
                    device: "tv".into(),
                };
                assert_eq!(
                    plan_launch(Some(&running(watched)), "phone", "hades", true, Some(&from)),
                    LaunchPlan::Refuse(refusal(code))
                );
            }
        }

        #[test]
        fn own_waiting_game_can_be_replaced() {
            for take_over in [false, true] {
                assert_eq!(
                    plan_launch(Some(&running(false)), "tv", "hades", take_over, None),
                    LaunchPlan::CloseThenStart
                );
            }
        }

        #[test]
        fn confirmed_take_over_replaces_another_devices_waiting_game() {
            assert_eq!(
                plan_launch(Some(&running(false)), "phone", "hades", true, None),
                LaunchPlan::CloseThenStart
            );
        }

        #[test]
        fn replacing_another_devices_waiting_game_requires_confirmation() {
            assert_eq!(
                plan_launch(Some(&running(false)), "phone", "hades", false, None),
                LaunchPlan::Refuse(refusal(codes::GAME_WAITING))
            );
        }

        #[test]
        fn a_watched_game_cannot_be_replaced() {
            for device in ["tv", "phone"] {
                for take_over in [false, true] {
                    assert_eq!(
                        plan_launch(Some(&running(true)), device, "hades", take_over, None),
                        LaunchPlan::Refuse(refusal(codes::HOST_BUSY))
                    );
                }
            }
        }
    }

    #[test]
    fn take_over_after_the_screen_left_hands_over_without_closing() {
        assert_eq!(
            plan_launch(
                Some(&running(false)),
                "phone",
                "cup",
                true,
                Some(&TakeOverFrom {
                    game: "cup".into(),
                    device: "tv".into(),
                })
            ),
            LaunchPlan::HandOver {
                close_screen: false
            }
        );
    }

    #[test]
    fn take_over_after_the_game_ended_starts() {
        assert_eq!(
            plan_launch(
                None,
                "phone",
                "cup",
                true,
                Some(&TakeOverFrom {
                    game: "cup".into(),
                    device: "tv".into(),
                })
            ),
            LaunchPlan::Start
        );
    }

    #[test]
    fn own_stale_screen_hands_over_silently() {
        assert_eq!(
            plan_launch(Some(&running(true)), "tv", "cup", false, None),
            LaunchPlan::HandOver { close_screen: true }
        );
    }

    #[test]
    fn plan_resume_table() {
        assert_eq!(plan_resume(None, "phone"), ResumePlan::NotRunning);
        for watched in [false, true] {
            assert_eq!(plan_resume(Some(&running(watched)), "tv"), ResumePlan::Own);
        }
        assert_eq!(
            plan_resume(Some(&running(false)), "phone"),
            ResumePlan::HandOver {
                close_screen: false
            }
        );
        assert_eq!(
            plan_resume(Some(&running(true)), "phone"),
            ResumePlan::HandOver { close_screen: true }
        );
    }

    fn joining(device: &str) -> Joining<'_> {
        Joining {
            device,
            member: true,
            expected: None,
        }
    }

    #[test]
    fn a_refusal_is_watchable_only_when_watch_would_be_admitted() {
        let other_screen = refusal(codes::GAME_ON_OTHER_SCREEN);
        let watch = |joining: &Joining, others| {
            plan_watch(Some(&running(true)), joining, others, MAX_VIEWERS)
        };
        let admitted = other_screen.wire_for(&watch(&joining("phone"), 0));
        assert_eq!(admitted["watchable"], true);
        assert_eq!(admitted["joinable"], true);
        // Not a group member, or a full game: no Join.
        for plan in [
            watch(
                &Joining {
                    member: false,
                    ..joining("phone")
                },
                0,
            ),
            watch(&joining("phone"), MAX_VIEWERS - 1),
        ] {
            assert_eq!(other_screen.wire_for(&plan), other_screen.wire());
        }
        // Only a game on another screen can be joined.
        let waiting = refusal(codes::GAME_WAITING);
        assert_eq!(waiting.wire_for(&WatchPlan::Admit), waiting.wire());
    }

    #[test]
    fn watch_admission_table() {
        let refuse = |code| WatchPlan::Refuse(refusal(code));
        assert_eq!(MAX_VIEWERS, 4);
        // (lead attached, device, joined others, screens per game) -> plan
        for (watched, device, others, max, expected) in [
            (true, "phone", 0, MAX_VIEWERS, WatchPlan::Admit),
            (true, "phone", 2, MAX_VIEWERS, WatchPlan::Admit),
            // A fifth screen: the lead and three joined fill the game.
            (true, "phone", 3, MAX_VIEWERS, refuse(codes::VIEWERS_FULL)),
            // One screen per game refuses as before.
            (true, "phone", 0, 1, refuse(codes::GAME_ON_OTHER_SCREEN)),
            // The lead's own device has the game already.
            (
                true,
                "tv",
                0,
                MAX_VIEWERS,
                refuse(codes::GAME_ON_OTHER_SCREEN),
            ),
            // No screen to follow: the device resumes the game instead.
            (false, "phone", 0, MAX_VIEWERS, refuse(codes::GAME_WAITING)),
        ] {
            assert_eq!(
                plan_watch(Some(&running(watched)), &joining(device), others, max),
                expected,
                "{watched} {device} {others} {max}"
            );
        }
        assert_eq!(
            plan_watch(None, &joining("phone"), 0, MAX_VIEWERS),
            WatchPlan::NotRunning
        );
        // A caller outside the group is refused with room to spare.
        let outsider = Joining {
            member: false,
            ..joining("phone")
        };
        assert_eq!(
            plan_watch(Some(&running(true)), &outsider, 0, MAX_VIEWERS),
            refuse(codes::DEVICE_NOT_ALLOWED)
        );
    }

    #[test]
    fn join_is_bound_to_the_game_and_lead_the_device_saw() {
        let plan = |game: &str, device: &str| {
            let from = TakeOverFrom {
                game: game.into(),
                device: device.into(),
            };
            plan_watch(
                Some(&running(true)),
                &Joining {
                    expected: Some(&from),
                    ..joining("phone")
                },
                0,
                MAX_VIEWERS,
            )
        };
        assert_eq!(plan("cup", "tv"), WatchPlan::Admit);
        // Another game, or the game moved to another lead since: the current state is named.
        for (game, device) in [("hades", "tv"), ("cup", "laptop")] {
            assert_eq!(
                plan(game, device),
                WatchPlan::Refuse(refusal(codes::GAME_ON_OTHER_SCREEN))
            );
        }
    }

    #[test]
    fn refusal_messages_and_wire() {
        let mut refusal = Refusal {
            code: codes::GAME_WAITING,
            game: "Cuphead".into(),
            device: "TV".into(),
            game_id: "cup".into(),
            device_id: "tv".into(),
        };
        assert_eq!(refusal.to_string(), "Cuphead is still running.");
        assert_eq!(
            refusal.wire(),
            json!({"code":"game-waiting","category":"conflict","game":"Cuphead","device":"TV","game_id":"cup","device_id":"tv"})
        );

        for code in [
            codes::GAME_ON_OTHER_SCREEN,
            codes::GAME_RUNNING_ELSEWHERE,
            codes::HOST_BUSY,
        ] {
            refusal.code = code;
            assert_eq!(refusal.to_string(), "Cuphead is playing on TV.");
        }
        refusal.code = codes::VIEWERS_FULL;
        assert_eq!(
            refusal.to_string(),
            "Cuphead has no room for another screen."
        );
        refusal.code = codes::VIEWER_FORMAT;
        assert_eq!(
            refusal.to_string(),
            "This device cannot show Cuphead as it is streamed."
        );
    }
}
