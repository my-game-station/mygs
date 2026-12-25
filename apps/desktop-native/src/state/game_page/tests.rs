use super::*;
use crate::state::launch::Step;

fn game(host: &str, raw: Value) -> Game {
    Game {
        id: raw["id"].as_str().unwrap_or("hades").into(),
        host_id: host.into(),
        title: "Hades".into(),
        source: raw["source"].as_str().unwrap_or("steam").into(),
        online: true,
        raw,
    }
}

fn stores() -> Value {
    json!({"stores": [{
        "source": "steam",
        "identity": {"id": "steam", "name": "Steam"},
        "capabilities": {"supported": ["download", "update", "verify", "uninstall"]},
    }]})
}

fn ops(requests: &[Request]) -> Vec<&'static str> {
    requests.iter().map(|r| r.op).collect()
}

fn launched(page: &mut GamePage, g: &Game) -> Request {
    let requests = page.play(g, json!({"fps": 60}), &["local:other".into()], None, None);
    assert_eq!(ops(&requests), ["receiver.start"]);
    requests.into_iter().next().unwrap()
}

#[test]
fn play_resumes_a_game_running_on_another_host_and_not_a_local_one() {
    let remote = game("den", json!({"id": "hades", "running": true}));
    assert_eq!(
        launched(&mut GamePage::default(), &remote).payload["resume"],
        true
    );
    let local = game("local", json!({"id": "hades", "running": true}));
    assert_eq!(
        launched(&mut GamePage::default(), &local).payload["resume"],
        false
    );
}

#[test]
fn opening_a_page_reads_the_stores_once_the_launch_check_and_the_record() {
    let mut page = GamePage::default();
    let g = game("local", json!({"id": "hades", "source_id": "1145360"}));
    let requests = page.open(&g);
    assert_eq!(ops(&requests), ["store.list", "launch.check", "feature"]);
    assert_eq!(
        requests[1].payload,
        json!({"hostId": "local", "gameId": "hades"})
    );
    assert_eq!(
        requests[2].payload,
        json!({"hostId": "local", "method": "GET", "path": "/mygs/v1/play/hades"})
    );
    page.reply(Then::Stores, Ok(stores()));
    page.reply(
        Then::Check("hades".into()),
        Ok(json!({"stages": ["checking", "syncing_saves", "starting_game", "playing"]})),
    );
    // A game on another host: no local check, the record from its own host.
    let remote = game("den", json!({"id": "celeste"}));
    let requests = page.open(&remote);
    assert_eq!(ops(&requests), ["feature"]);
    assert_eq!(requests[0].payload["hostId"], "den");
    assert_eq!(ops(&page.leave(&g)), ["launch.check.discard"]);
    assert!(page.leave(&remote).is_empty());
}

#[test]
fn a_local_launch_follows_the_hosts_stages_to_playing_and_saves_recent() {
    let mut page = GamePage::default();
    let g = game("local", json!({"id": "hades"}));
    page.checks.insert(
        "hades".into(),
        vec!["checking", "syncing_saves", "starting_game", "playing"],
    );
    let start = launched(&mut page, &g);
    assert_eq!(
        start.payload,
        json!({"hostId": "local", "gameId": "hades", "resume": false, "options": {"fps": 60}, "currentDisplay": null})
    );
    assert!(page.busy);
    assert_eq!(
        page.launch.as_ref().unwrap().stages.len(),
        4,
        "the check's stages"
    );
    assert_eq!(page.poll().unwrap().op, "control");
    let next = page.reply(
        start.then,
        Ok(json!({"phase": "preparing", "generation": 7})),
    );
    assert!(!page.busy);
    assert_eq!(page.launch.as_ref().unwrap().generation, Some(7));
    assert_eq!(
        page.launch.as_ref().unwrap().stage,
        "checking",
        "preparing stays"
    );
    assert_eq!(ops(&next), ["settings.save"]);
    assert_eq!(
        next[0].payload,
        json!({"settings": {"recent": ["local:hades", "local:other"]}})
    );
    assert_eq!(
        next[0].then,
        Then::Recent(vec!["local:hades".into(), "local:other".into()])
    );
    let poll = page.poll().unwrap();
    assert_eq!(poll.payload, json!({"type": "status"}));
    page.reply(
        Then::HostStatus,
        Ok(json!({"local_game_generation": 7, "local_game_id": "hades",
                      "local_game_stage": "syncing_saves"})),
    );
    let launch = page.launch.clone().unwrap();
    assert_eq!(launch.stage, "syncing_saves");
    assert_eq!(
        launch::steps(&launch.caught_up())[1],
        ("syncing_saves", Step::Current)
    );
    // Another generation's status is not this launch's.
    page.reply(
            Then::HostStatus,
            Ok(json!({"local_game_generation": 6, "local_game_id": "hades", "local_game_stage": "playing"})),
        );
    assert_eq!(page.launch.as_ref().unwrap().stage, "syncing_saves");
    page.reply(
            Then::HostStatus,
            Ok(json!({"local_game_generation": 7, "local_game_id": "hades", "local_game_spawned": true})),
        );
    assert_eq!(page.launch.as_ref().unwrap().stage, "playing");
    page.shown_playing("local:hades");
    assert_eq!(page.launch, None, "the strip returns into the button");
    assert_eq!(page.poll(), None, "a local game that plays needs no poll");
}

#[test]
fn a_remote_launch_follows_the_receiver_and_accepted_is_playing() {
    let mut page = GamePage::default();
    let g = game("den", json!({"id": "hades"}));
    let start = launched(&mut page, &g);
    page.reply(start.then, Ok(json!({"phase": "preparing"})));
    let poll = page.poll().unwrap();
    assert_eq!(
        (poll.op, poll.then.clone()),
        (
            "receiver.status",
            Then::ReceiverStatus(page.receiver_attempt)
        )
    );
    page.reply(
        Then::ReceiverStatus(page.receiver_attempt),
        Ok(json!({"phase": "starting", "stage": "starting_game"})),
    );
    assert_eq!(page.launch.as_ref().unwrap().stage, "starting_game");
    page.reply(
        Then::ReceiverStatus(page.receiver_attempt),
        Ok(json!({"phase": "accepted"})),
    );
    assert_eq!(page.launch.as_ref().unwrap().stage, "playing");
    // A reply without a phase was accepted at once.
    let mut page = GamePage::default();
    let start = launched(&mut page, &g);
    page.reply(start.then, Ok(json!({"ok": true})));
    assert_eq!(page.launch.as_ref().unwrap().stage, "playing");
}

#[test]
fn a_failure_offers_retry_and_back_and_retry_launches_again() {
    let mut page = GamePage::default();
    let g = game("local", json!({"id": "hades"}));
    let start = launched(&mut page, &g);
    page.reply(
        start.then,
        Err(json!({"message": "Proton is missing", "code": "runtime-missing"})),
    );
    let launch = page.launch.clone().unwrap();
    let choice = launch.choice.expect("a choice");
    assert_eq!(choice.title, "Proton is missing");
    let hero = page.hero(&g, 1);
    assert_eq!(hero[0], Hero::Choice("retry".into(), "Retry".into(), true));
    assert_eq!(hero[1], Hero::Choice("back".into(), "Back".into(), false));
    let again = page.choose("retry", None);
    assert_eq!(ops(&again), ["receiver.start"]);
    assert_eq!(again[0].payload["options"], json!({"fps": 60}));
    page.reply(again[0].then.clone(), Err(json!("Still missing")));
    assert!(page.choose("back", None).is_empty());
    assert_eq!(page.launch, None);
    // An error the host reports while preparing becomes the same choice.
    let start = launched(&mut page, &g);
    page.reply(
        start.then,
        Ok(json!({"phase": "preparing", "generation": 3})),
    );
    page.reply(
        Then::HostStatus,
        Ok(json!({"local_game_generation": 3, "local_game_error": "Steam is not signed in"})),
    );
    assert_eq!(
        page.launch.as_ref().unwrap().choice.as_ref().unwrap().title,
        "Steam is not signed in"
    );
}

#[test]
fn receiver_start_and_continue_here_carry_current_display() {
    let mut page = GamePage::default();
    let g = game("local", json!({"id":"hades"}));
    let start = page.play(&g, json!({}), &[], None, Some(([-900, 20], [1920, 1080])));
    assert_eq!(start[0].op, "receiver.start");
    assert_eq!(
        start[0].payload["currentDisplay"],
        json!([[-900, 20], [1920, 1080]])
    );
    page.reply(start[0].then.clone(),Err(json!({"message":"Running elsewhere","code":"game-running-elsewhere","takeOver":{"game":"Hades","device":"TV","gameId":"celeste","deviceId":"tv"}})));
    let here = page.answer(Answer::ContinueHere, Some(([80, 90], [2560, 1440])));
    assert_eq!(here[0].op, "receiver.continue_here");
    assert_eq!(
        here[0].payload["currentDisplay"],
        json!([[80, 90], [2560, 1440]])
    );
    let unknown = launched(&mut GamePage::default(), &g);
    assert_eq!(unknown.payload.get("currentDisplay"), Some(&Value::Null));
}

#[test]
fn a_take_over_refusal_for_another_game_asks_and_each_answer_sends_its_own_start() {
    let mut page = GamePage::default();
    let g = game("local", json!({"id": "hades"}));
    let start = launched(&mut page, &g);
    let refusal = json!({"message": "Running elsewhere", "code": "game-running-elsewhere",
            "takeOver": {"game": "Hades", "device": "TV", "gameId": "celeste", "deviceId": "tv"}});
    page.reply(start.then, Err(refusal.clone()));
    assert_eq!(page.launch, None);
    assert!(
        matches!(page.ask, Some(Ask::TakeOver { ref code, .. }) if code == "game-running-elsewhere")
    );
    let here = page.answer(Answer::ContinueHere, None);
    assert_eq!(ops(&here), ["receiver.continue_here"]);
    assert_eq!(
        here[0].payload,
        json!({"gameId": "hades", "currentDisplay": null, "options": {"fps": 60},
                   "takeOverFrom": {"game": "celeste", "device": "tv"}})
    );
    assert_eq!(page.ask, None);
    page.reply(here[0].then.clone(), Err(refusal));
    let take = page.answer(Answer::TakeOver, None);
    assert_eq!(ops(&take), ["receiver.start"]);
    assert_eq!(take[0].payload["takeOver"], true);
    assert_eq!(take[0].payload["resume"], false);
    assert_eq!(take[0].payload["takeOverFrom"]["device"], "tv");
    // Watch is offered only when the host would admit it.
    assert!(page.answer(Answer::Watch, None).is_empty());
}

#[test]
fn cancel_stops_a_local_preparation_or_disconnects_the_receiver() {
    let mut page = GamePage::default();
    let g = game("local", json!({"id": "hades"}));
    let start = launched(&mut page, &g);
    page.reply(
        start.then,
        Ok(json!({"phase": "preparing", "generation": 9})),
    );
    let cancel = page.cancel();
    assert_eq!(ops(&cancel), ["control"]);
    assert_eq!(
        cancel[0].payload,
        json!({"type": "cancel-local-preparation", "game": "hades", "generation": 9})
    );
    page.reply(Then::Cancelled, Ok(json!({})));
    assert_eq!(page.launch, None);
    let remote = game("den", json!({"id": "hades"}));
    let start = launched(&mut page, &remote);
    page.reply(start.then, Ok(json!({"phase": "preparing"})));
    assert_eq!(ops(&page.cancel()), ["receiver.disconnect"]);
}

#[test]
fn download_requires_a_declared_remote_copy_and_confirmation() {
    let mut page = GamePage::default();
    page.reply(Then::Stores, Ok(stores()));
    let g = game(
        "local",
        json!({"id": "steam:1145360", "source_id": 1145360, "installed": false}),
    );
    assert!(page.caps(&g).download);
    assert_eq!(page.hero(&g, 1)[0], Hero::Download { enabled: true });
    let requests = page.download(&g, "This host");
    assert_eq!(ops(&requests), ["store.install"]);
    assert_eq!(
        requests[0].payload,
        json!({"store": "steam", "game": "1145360"})
    );
    page.reply(requests[0].then.clone(), Ok(json!({"id": "j1"})));
    assert_eq!(page.notice, Some(("Hades: Download queued".into(), false)));
    let remote = game("den", json!({"id": "x", "installed": false}));
    assert!(page.download(&remote, "Den").is_empty());
    assert!(page.ask.is_none());
    let copy = game(
        "den",
        json!({"id":"remote","installed":false,"source_id":"42","store":"other","install_capabilities":["install"]}),
    );
    assert!(page.download(&copy, "Den").is_empty());
    assert_eq!(
        page.download_prompt.take(),
        Some((copy.key(), "Den".into()))
    );
    assert!(page.confirm_download(&remote).is_empty());
    let job = page.confirm_download(&copy);
    assert_eq!(job[0].op, "store.install");
    assert_eq!(
        job[0].payload,
        json!({"hostId":"den","store":"other","game":"42"})
    );
    assert!(page.confirm_download(&copy).is_empty());
    let unknown = game(
        "local",
        json!({"id": "y", "source": "local", "installed": false}),
    );
    assert!(page.download(&unknown, "This host").is_empty());
    assert!(page.notice.as_ref().unwrap().1, "a warning");
    // Verify becomes Repair for a store that only repairs; Repair needs Verify too.
    let installed = game("local", json!({"id": "z", "source_id": "9"}));
    let caps = page.caps(&installed);
    assert!(caps.update && caps.verify && caps.uninstall && !caps.repair && !caps.move_to);
    assert_eq!(ops(&page.maintain(&installed, "verify")), ["store.verify"]);
    assert_eq!(
        ops(&page.maintain(&installed, "uninstall")),
        ["store.uninstall"]
    );
}

#[test]
fn the_hero_row_follows_the_games_state() {
    let mut page = GamePage::default();
    let g = game("local", json!({"id": "hades"}));
    assert_eq!(
        page.hero(&g, 2),
        [
            Hero::Play {
                label: "Play",
                enabled: true,
                loading: false
            },
            Hero::Variants(2),
            Hero::More,
            Hero::Favorite
        ]
    );
    let running = game("local", json!({"id": "hades", "running": true}));
    let hero = page.hero(&running, 1);
    assert_eq!(hero[0], Hero::CloseGame { enabled: true });
    assert!(!hero.iter().any(|h| matches!(h, Hero::Play { .. })));
    let not_ready = game("local", json!({"id": "hades", "launch_ready": false}));
    assert!(matches!(
        page.hero(&not_ready, 1)[0],
        Hero::Play { enabled: false, .. }
    ));
    launched(&mut page, &g);
    let hero = page.hero(&g, 1);
    assert!(matches!(hero[0], Hero::Play { loading: true, .. }));
    assert_eq!(hero[1], Hero::Cancel);
}

#[test]
fn the_hero_row_names_a_missing_input() {
    let page = GamePage::default();
    let port = |extra: Value| {
        let mut raw = json!({"id": "port", "extension": "port", "installed": false});
        raw.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        game("local", raw)
    };
    let needs = port(json!({"install_state": "needs_input", "needs": "your game dump"}));
    assert_eq!(
        page.hero(&needs, 1)[0],
        Hero::Needs("Needs your game dump".into())
    );
    assert_eq!(state_word(&needs).as_deref(), Some("Needs your game dump"));
    let unbuilt = port(json!({"install_state": "not_built"}));
    assert_eq!(state_word(&unbuilt).as_deref(), Some("Setup needed"));
    assert_eq!(page.hero(&unbuilt, 1)[0], Hero::Setup("build"));
    let update = port(json!({"installed": true, "update_available": "2"}));
    assert_eq!(state_word(&update).as_deref(), Some("Update available"));
    assert_eq!(state_word(&port(json!({}))), None);
}

#[test]
fn the_play_record_changes_on_its_host_and_a_failed_read_leaves_the_rows_out() {
    let mut page = GamePage::default();
    let g = game("den", json!({"id": "hades"}));
    let record = json!({"total_secs": 600, "status": null, "rating": null, "screenshots": [
            {"id": "s1", "at": 1, "width": 4, "height": 3}]});
    let shots = page.reply(Then::Record("den:hades".into()), Ok(record));
    assert_eq!(ops(&shots), ["feature"]);
    assert_eq!(shots[0].payload["path"], "/mygs/v1/play/screenshots/s1");
    page.reply(
        shots[0].then.clone(),
        Ok(json!({"dataUrl": "data:image/png;base64,AA"})),
    );
    assert_eq!(page.records["den:hades"].shots.len(), 1);
    let change = page.set_status(&g, "beaten");
    assert_eq!(change[0].payload["method"], "PUT");
    assert_eq!(change[0].payload["path"], "/mygs/v1/play/hades/status");
    assert_eq!(change[0].payload["body"], json!({"status": "beaten"}));
    page.reply(
        change[0].then.clone(),
        Ok(json!({"total_secs": 600, "status": "beaten"})),
    );
    assert_eq!(
        page.records["den:hades"].record.as_ref().unwrap()["status"],
        "beaten"
    );
    let rating = page.set_rating(&g, None);
    assert_eq!(rating[0].payload["body"], json!({"rating": null}));
    page.reply(rating[0].then.clone(), Err(json!({"message": "Refused"})));
    assert_eq!(page.notice, Some(("Refused".into(), true)));
    let local = game("local", json!({"id": "hades"}));
    let shot = page.screenshot(&local);
    assert_eq!(
        (shot[0].op, shot[0].payload.clone()),
        ("play.screenshot", json!({"game": "hades"}))
    );
    let reread = page.reply(shot[0].then.clone(), Ok(json!({"id": "s2"})));
    assert_eq!(reread[0].then, Then::Record("local:hades".into()));
    page.reply(
        Then::Record("den:other".into()),
        Err(json!({"message": "404"})),
    );
    assert!(page.records["den:other"].failed);
}

#[test]
fn runtime_trials_validate_the_game_family_and_id_before_retry() {
    let id = "ab".repeat(32);
    let g = game("local", json!({"id":id}));
    let version =
        |id: &str| json!({"id":id,"name":"GE-Proton","version":"10-1","family":"ge-proton"});
    for (alt, valid) in [
        (version("other"), true),
        (version("one"), false),
        (version("/unsafe"), false),
        (
            json!({"id":"other","family":"unknown","version":"1","name":"Other"}),
            false,
        ),
    ] {
        let mut p = GamePage::default();
        let req = launched(&mut p, &g);
        let issue = json!({"gameId":id,"failed":version("one"),"alternative":alt,"observedFailure":"process-exit"});
        p.reply(
            req.then,
            Err(json!(format!("runtime-attempt-failed:{issue}"))),
        );
        let retry = p.choose("runtime-try", None);
        assert_eq!(!retry.is_empty(), valid);
        if valid {
            assert_eq!(retry[0].payload["runtimeRunnerId"], "other")
        }
    }
}
#[test]
fn cloud_questions_limit_actions_to_the_refusing_host() {
    for (host, typed) in [("local", false), ("deck", false), ("deck", true)] {
        let g = game(host, json!({"id":"g"}));
        let mut p = GamePage::default();
        let req = launched(&mut p, &g);
        let facts = json!({"choice":"cloud_conflict","state":"conflict","code":"conflict","actions":["unknown","cloud-local","cloud-retry","cloud-use-remote","cloud-use-local"],"local":{"bytes":1024},"remote":{"bytes":2048}});
        let error = if typed {
            json!({"code":"cloud-conflict","choice":facts})
        } else {
            json!(format!("cloud-action-required:{facts}"))
        };
        p.reply(req.then, Err(error));
        let choice = p.launch.as_ref().unwrap().choice.as_ref().unwrap();
        assert_eq!(choice.kind, "cloud");
        assert_eq!(
            choice.actions[0].id,
            if host == "local" || typed {
                "cloud-use-remote"
            } else {
                "cloud-retry"
            }
        );
        assert!(p.choose("unknown", None).is_empty());
        if !typed && host == "deck" {
            assert!(p.choose("cloud-use-local", None).is_empty());
            assert!(
                p.choose("cloud-retry", None)[0]
                    .payload
                    .get("launchAction")
                    .is_none()
            )
        } else {
            assert_eq!(
                p.choose("cloud-use-local", None)[0].payload["launchAction"],
                "cloud-use-local"
            )
        }
    }
}
/// A launch held up on this host: its answers with the filled one, and whether it says that the
/// other side is backed up.
fn held(facts: Value) -> (Vec<(String, bool)>, bool) {
    let g = game("local", json!({"id":"g"}));
    let mut p = GamePage::default();
    let req = launched(&mut p, &g);
    let error = json!(format!("cloud-action-required:{facts}"));
    p.reply(req.then, Err(error));
    let choice = p.launch.unwrap().choice.unwrap();
    let answers = choice.actions.into_iter();
    let answers = answers.map(|a| (a.id, a.primary)).collect();
    (answers, choice.backed_up)
}

#[test]
fn an_answer_that_replaces_progress_is_never_filled_with_one_or_with_several() {
    let (remote, local) = ("cloud-use-remote", "cloud-use-local");
    let conflict = |actions: &[&str], backup: Value| {
        held(
            json!({"choice":"cloud_conflict","state":"conflict","code":"versions_diverged",
            "actions":actions,"backup":backup,"local":{"bytes":1},"remote":{"bytes":2}}),
        )
    };
    let see = |list: &[(&str, bool)]| {
        let own = |(id, filled): &(&str, bool)| ((*id).to_owned(), *filled);
        list.iter().map(own).collect::<Vec<_>>()
    };
    let both = see(&[(remote, false), (local, false), ("back", true)]);
    for (backup, said) in [
        (Value::Null, false),
        (json!([remote, local]), true),
        // One line speaks for both answers, so it needs both.
        (json!([local]), false),
        (json!(["other"]), false),
    ] {
        assert_eq!(conflict(&[remote, local], backup), (both.clone(), said));
    }
    for one in [remote, local] {
        let answers = see(&[(one, false), ("back", true)]);
        assert_eq!(conflict(&[one], json!([one])), (answers, true));
    }
    // Steam's older question, and the one while Steam runs.
    let steam = json!({"state":"conflict","code":"conflict",
        "actions":[local, remote, "cloud-local"]});
    let filled = held(steam).0.into_iter().filter(|a| a.1);
    assert_eq!(filled.collect::<Vec<_>>(), see(&[("back", true)]));
    let closing = json!({"state":"failed","code":"mygs_progress_close_steam",
        "actions":["cloud-steam"],"backup":["cloud-steam"]});
    let answers = see(&[("cloud-steam", false), ("back", true)]);
    assert_eq!(held(closing), (answers, false), "no side of a conflict");
    // Retry and Play without Cloud replace nothing.
    let unfinished = json!({"state":"failed","code":"mygs_progress_unfinished",
        "actions":["cloud-retry","cloud-steam"]});
    assert_eq!(held(unfinished).0[0], ("cloud-retry".into(), true));
    let away = json!({"state":"unavailable","code":"cloud_unavailable","actions":["cloud-local"]});
    assert_eq!(held(away).0[0], ("cloud-local".into(), true));
}

#[test]
fn a_question_that_came_back_says_the_backup_failed_only_when_nothing_was_touched() {
    let asked = |host: &str, code: &str| {
        let g = game(host, json!({"id":"g"}));
        let mut p = GamePage::default();
        let req = launched(&mut p, &g);
        let mut facts = json!({"actions":["cloud-use-remote","cloud-use-local"],
            "local":{"bytes":1},"remote":{"bytes":2}});
        let error = if host == "local" {
            facts["choice"] = json!("cloud_conflict");
            facts["state"] = json!("conflict");
            facts["code"] = json!(code);
            json!(format!("cloud-action-required:{facts}"))
        } else {
            facts["reason"] = json!(code);
            json!({"code":"cloud-conflict","choice":facts})
        };
        p.reply(req.then, Err(error));
        p.launch.unwrap().choice.unwrap()
    };
    for host in ["local", "deck"] {
        let first = asked(host, "versions_diverged");
        for (code, said) in [
            ("conflict_preservation_failed", true),
            ("conflict_preservation_unavailable", true),
            ("conflict_preservation_timeout", true),
            ("versions_diverged", false),
            // The transfer had begun, or may have: something may have changed.
            ("sync_timeout", false),
            ("sync_failed", false),
            ("sync_not_confirmed", false),
            ("sync_interrupted", false),
            ("sync_outcome_unknown", false),
            ("sync_cancelled", false),
        ] {
            let again = asked(host, code);
            assert_eq!(again.backup_failed, said, "{host} {code}");
            assert_eq!(again.actions, first.actions);
            assert!(again.actions.last().unwrap().primary, "{host}");
        }
    }
}

#[test]
fn standalone_fallback_saves_only_after_the_explicit_local_choice() {
    let mut p = GamePage::default();
    let g = game("local", json!({"id":"g","source_id":"620"}));
    let req = launched(&mut p, &g);
    p.reply(req.then, Err(json!({"code":"standalone-failed"})));
    let save = p.choose("always-steam", None);
    assert_eq!(save[0].op, "steam.game-policy.save");
    assert_eq!(save[0].payload, json!({"appId":"620","backend":"hybrid"}));
    let start = p.reply(save[0].then.clone(), Ok(json!({})));
    assert_eq!(start[0].payload["steamBackend"], "hybrid");
}

#[test]
fn a_remote_game_on_another_screen_asks_to_play_here_instead_of_resuming() {
    let g = game("deck", json!({"id":"g","running":true}));
    let mut p = GamePage::default();
    p.reply(
        Then::Roster(g.key()),
        Ok(json!({"instance":"i","state":"running","screen":"Den","screen_yours":false})),
    );
    assert!(matches!(
        p.hero(&g, 1)[0],
        Hero::Play {
            label: "Play here",
            ..
        }
    ));
    assert_eq!(launched(&mut p, &g).payload["resume"], false);
}

#[test]
fn runtime_setup_then_retry_keeps_the_original_launch() {
    let mut page = GamePage::default();
    let g = game("local", json!({"id":"steam:10"}));
    let start = launched(&mut page, &g);
    page.reply(start.then, Err(json!({"code":"runtime-required"})));
    page.question_sought(false);
    assert_eq!(
        page.launch
            .as_ref()
            .unwrap()
            .choice
            .as_ref()
            .unwrap()
            .actions[0]
            .label,
        "Download Steam support"
    );
    let setup = page.choose("resolve", None);
    assert_eq!(setup[0].op, "steam.runtime.setup");
    page.reply(Then::RuntimeSetup, Ok(json!({"state":"ready"})));
    assert_eq!(page.runtime_setup, Some((g.key(), true)));
    let retry = page.retry_runtime(&g.key(), None);
    assert_eq!(retry[0].payload, start.payload);
}

#[test]
fn paired_copy_requires_an_explicit_offer_and_routes_by_store_id() {
    let mut page = GamePage::default();
    let mut g = game(
        "deck",
        json!({"id":"x","source_id":703,"installed":false,"store":"other","install_capabilities":["install","uninstall"]}),
    );
    assert!(page.download(&g, "Deck").is_empty());
    assert_eq!(page.download_prompt.take(), Some((g.key(), "Deck".into())));
    page.busy = true;
    let r = page.confirm_download(&g);
    page.busy = false;
    assert_eq!(r[0].op, "store.install", "also while another game is busy");
    assert_eq!(
        r[0].payload,
        json!({"game":"703","hostId":"deck","store":"other"})
    );
    g.raw["installed"] = json!(true);
    assert!(!page.caps(&g).download);
    let r = page.maintain(&g, "uninstall");
    assert_eq!(r[0].op, "store.uninstall");
    assert_eq!(r[0].payload["hostId"], "deck");
    g.online = false;
    assert!(!page.caps(&g).uninstall);
}

#[test]
fn downloaded_runtime_waits_for_a_trial_and_only_an_accepted_trial_can_be_kept() {
    let g = game("local", json!({"id":"a".repeat(64)}));
    let mut p = GamePage::default();
    let req = launched(&mut p, &g);
    let issue = json!({"gameId":g.id,"failed":{"id":"old","family":"ge-proton","version":"2","name":"Proton"},"observedFailure":"process-exit","alternative":null});
    p.reply(
        req.then,
        Err(json!(format!("runtime-attempt-failed:{issue}"))),
    );
    p.reply(
        Then::Suggestion(g.key()),
        Ok(json!({"alternative":{"name":"Proton","kind":"proton","version":"3"}})),
    );
    let poll = p.reply(Then::InstallTool(g.key()), Ok(json!({"id":"job"})));
    assert_eq!(poll[0].op, "compatibility.runtime-jobs");
    let read = p.reply(poll[0].then.clone(), Ok(json!({"jobs":[]})));
    assert_eq!(read[0].op, "compatibility.runners");
    let next=p.reply(read[0].then.clone(),Ok(json!({"runners":[{"id":"installed","name":"Proton","version":"3","kind":"proton","family":"ge-proton"}]})));
    assert!(next.is_empty());
    let trial = p.choose("runtime-try", None);
    assert_eq!(trial[0].payload["runtimeRunnerId"], "installed");
    assert!(p.keep_runtime(&g).is_empty());
    p.reply(trial[0].then.clone(), Ok(json!({"ok":true})));
    let keep = p.keep_runtime(&g);
    assert_eq!(keep[0].op, "compatibility.game.keep-runtime");
    assert_eq!(keep[0].payload["runnerId"], "installed");
    p.reply(keep[0].then.clone(), Ok(json!({})));
    assert!(p.keep_runtime(&g).is_empty());
}

#[test]
fn a_missing_tool_waits_for_its_question_and_without_one_shows_the_plain_failure() {
    let g = game("den", json!({"id": "a".repeat(64), "source": "Epic"}));
    let refused = || Err(json!({"code": "runtime-required", "message": "Proton is missing"}));
    let mut p = GamePage::default();
    let start = launched(&mut p, &g);
    assert!(p.reply(start.then.clone(), refused()).is_empty());
    assert!(p.launch.as_ref().unwrap().choice.is_none(), "nothing yet");
    assert_eq!(p.refused_launch(), Some(("den".into(), g.id.clone())));
    assert_eq!(p.refused_launch(), None, "looked for once");
    p.question_sought(false);
    let choice = p.launch.as_ref().unwrap().choice.as_ref().unwrap();
    assert_eq!(choice.title, "Proton is missing");
    assert_eq!(ops(&p.choose("retry", None)), ["receiver.start"]);
    p.reply(start.then, refused());
    assert!(p.refused_launch().is_some());
    p.question_sought(true);
    assert!(p.launch.is_none() && !p.busy, "Play is free again");
}

#[test]
fn a_missing_tool_reported_while_preparing_waits_for_its_question_too() {
    let g = game("local", json!({"id": "g", "source": "Local"}));
    let mut p = GamePage::default();
    let start = launched(&mut p, &g);
    p.reply(
        start.then,
        Ok(json!({"phase": "preparing", "generation": 3})),
    );
    let failed = json!({"local_game_generation": 3, "local_game_error": "No tool",
        "local_game_error_code": "runtime-required"});
    p.reply(Then::HostStatus, Ok(failed));
    assert_eq!(p.refused_launch(), Some(("local".into(), "g".into())));
}

#[test]
fn epic_recovery_follows_typed_options_and_retries_the_same_copy() {
    let epic = game(
        "local",
        json!({"source":"epicgames","id":"epic:game","source_id":"game"}),
    );
    let mut page = GamePage::default();
    for (code, facts, action_id, expected) in [
        (
            "update-required",
            json!({"choice":"epic_update","actions":["epic-play-offline"]}),
            "epic-play-offline",
            json!("epic-play-offline"),
        ),
        (
            "update-required",
            json!({"choice":"epic_update","actions":[]}),
            "epic-update-and-play",
            json!("epic-update-and-play"),
        ),
        (
            "connection-required",
            json!({"choice":"epic_connection"}),
            "retry",
            Value::Null,
        ),
    ] {
        let start = launched(&mut page, &epic);
        let next = page.reply(start.then, Err(json!({"code":code,"choice":facts})));
        if code == "update-required" {
            assert_eq!(next[0].op, "store.library");
            page.reply(
                next[0].then.clone(),
                Ok(json!([{
                    "id":"game","install":"update_available","update_size":1048576
                }])),
            );
            assert_eq!(
                page.launch
                    .as_ref()
                    .unwrap()
                    .choice
                    .as_ref()
                    .unwrap()
                    .actions[0]
                    .label,
                "Update and play (up to 1 MB)"
            );
        }
        let choices = &page
            .launch
            .as_ref()
            .unwrap()
            .choice
            .as_ref()
            .unwrap()
            .actions;
        assert_eq!(
            choices.iter().any(|c| c.id == "epic-play-offline"),
            action_id == "epic-play-offline"
        );
        let retry = page.choose(action_id, None);
        assert_eq!(retry[0].payload["gameId"], epic.id);
        assert_eq!(retry[0].payload["launchAction"], expected);
        page = GamePage::default();
    }
}

#[test]
fn a_listed_download_puts_its_controls_in_the_hero() {
    let page = GamePage::default();
    let job = |state: &str| {
        Job::from_value(&json!({"id": "d1", "kind": "download", "phase": {"state": state}}))
            .unwrap()
    };
    let key = |action: &str| format!("job:{}:{action}", job("running").key());
    let missing = game("local", json!({"installed": false}));
    let keys = |hero: Vec<Hero>| hero.iter().map(Hero::key).collect::<Vec<_>>();
    assert_eq!(
        page.hero_for(&missing, 1, Some(&job("running")))[0],
        Hero::Job {
            key: key("pause"),
            action: "pause",
            primary: true
        }
    );
    assert_eq!(
        keys(page.hero_for(&missing, 1, Some(&job("running"))))[..2],
        [key("pause"), key("cancel")]
    );
    assert_eq!(
        keys(page.hero_for(&missing, 1, Some(&job("paused_by_user"))))[..2],
        [key("resume"), key("cancel")]
    );
    let failed = keys(page.hero_for(&missing, 1, Some(&job("failed"))));
    assert_eq!(failed[0], key("retry"));
    assert!(!failed.contains(&key("cancel")));
    let installed = game("local", json!({"installed": true}));
    let update = page.hero_for(&installed, 1, Some(&job("running")));
    assert!(matches!(update[0], Hero::Play { .. }));
    assert_eq!(
        update[1],
        Hero::Job {
            key: key("pause"),
            action: "pause",
            primary: false
        }
    );
    assert!(matches!(
        page.hero_for(&missing, 1, None)[0],
        Hero::Download { .. }
    ));
}

#[test]
fn a_local_game_played_on_another_device_offers_play_here_and_close_game() {
    let g = game("local", json!({"id":"g","running":true}));
    let mut p = GamePage::default();
    p.reply(
        Then::Roster(g.key()),
        Ok(json!({"instance":"i","state":"running","screen":"Pixel 9","screen_yours":false})),
    );
    let hero = p.hero(&g, 1);
    assert!(matches!(
        hero[0],
        Hero::Play {
            label: "Play here",
            enabled: true,
            loading: false
        }
    ));
    assert!(hero.contains(&Hero::CloseGame { enabled: true }));
    // While it starts here: the spinner and Cancel only, no Close game.
    launched(&mut p, &g);
    let hero = p.hero(&g, 1);
    assert!(matches!(hero[0], Hero::Play { loading: true, .. }));
    assert_eq!(hero[1], Hero::Cancel);
    assert!(!hero.iter().any(|h| matches!(h, Hero::CloseGame { .. })));
}

#[test]
fn after_play_here_the_game_back_in_this_window_offers_close_game() {
    let g = game("local", json!({"id":"g","running":true}));
    let mut p = GamePage::default();
    p.reply(
        Then::Roster(g.key()),
        Ok(json!({"instance":"i","state":"running","screen":"Pixel 9","screen_yours":false})),
    );
    let start = launched(&mut p, &g);
    p.reply(
        start.then,
        Ok(json!({"ok":true,"window":true,"game":"g","phase":"accepted","generation":1})),
    );
    // The next read: the host's own window holds it, no other screen.
    p.reply(
        Then::Roster(g.key()),
        Ok(json!({"instance":"i","state":"running","local":true})),
    );
    p.shown_playing(&g.key());
    let hero = p.hero(&g, 1);
    assert_eq!(hero[0], Hero::CloseGame { enabled: true });
    assert!(
        !hero
            .iter()
            .any(|h| matches!(h, Hero::Cancel | Hero::Play { .. }))
    );
}

fn playing_on(g: &mut Game, device: &str, yours: bool) {
    let mut now = crate::state::now_playing::NowPlaying::default();
    now.apply(
        &json!({"playing": [{"hostId": g.host_id, "gameId": g.id, "device": device,
        "deviceId": "d", "yours": yours, "state": "playing"}]}),
    );
    now.mark(std::slice::from_mut(g));
}

#[test]
fn the_snapshot_decides_elsewhere_over_the_roster() {
    let mut g = game("den", json!({"id": "g"}));
    let mut p = GamePage::default();
    // The roster says this device, the snapshot says Pixel 9: the snapshot wins.
    p.reply(
        Then::Roster(g.key()),
        Ok(json!({"instance":"i","state":"running","screen":"Den","screen_yours":true})),
    );
    playing_on(&mut g, "Pixel 9", false);
    assert!(p.elsewhere(&g));
    let hero = p.hero(&g, 1);
    assert!(matches!(
        hero[0],
        Hero::Play {
            label: "Play here",
            ..
        }
    ));
    assert!(hero.contains(&Hero::CloseGame { enabled: true }));
    // Play here is a plain start: no take-over, no resume, no question.
    let start = launched(&mut p, &g);
    assert_eq!(start.payload["takeOver"], Value::Null);
    assert_eq!(start.payload["resume"], false);
    assert_eq!(p.ask, None);

    let mut mine = game("local", json!({"id": "g"}));
    playing_on(&mut mine, "GamingPc", true);
    let p = GamePage::default();
    assert!(!p.elsewhere(&mine));
    assert_eq!(p.hero(&mine, 1)[0], Hero::CloseGame { enabled: true });
}

#[test]
fn an_older_host_refusing_play_here_for_the_same_game_gets_the_start_again_without_a_question() {
    let mut g = game("den", json!({"id": "hades"}));
    playing_on(&mut g, "TV", false);
    let mut page = GamePage::default();
    let start = launched(&mut page, &g);
    let refusal = json!({"message": "Playing on TV", "code": "game-on-other-screen",
        "takeOver": {"game": "Hades", "device": "TV", "gameId": "hades", "deviceId": "tv"}});
    let again = page.reply(start.then, Err(refusal.clone()));
    assert_eq!(ops(&again), ["receiver.start"]);
    assert_eq!(again[0].payload["takeOver"], true);
    assert_eq!(
        again[0].payload["takeOverFrom"],
        json!({"game": "hades", "device": "tv"})
    );
    assert_eq!(page.ask, None, "no question");
    // Refused once more: it asks instead of looping.
    assert!(page.reply(again[0].then.clone(), Err(refusal)).is_empty());
    assert!(matches!(page.ask, Some(Ask::TakeOver { .. })));

    // A local game running for a device continues here, never restarts.
    let g = game("local", json!({"id": "hades", "running": true}));
    let mut page = GamePage::default();
    let start = launched(&mut page, &g);
    let refusal = json!({"message": "Running", "code": "game-running-elsewhere",
        "takeOver": {"game": "Hades", "device": "TV", "gameId": "hades", "deviceId": "tv"}});
    let again = page.reply(start.then, Err(refusal));
    assert_eq!(ops(&again), ["receiver.continue_here"]);
    assert_eq!(page.ask, None);

    // The same refusal reported by the receiver later is answered the same way.
    let g = game("den", json!({"id": "hades", "running": true}));
    let mut page = GamePage::default();
    let start = launched(&mut page, &g);
    page.reply(start.then, Ok(json!({"ok": true, "phase": "accepted"})));
    let again = page.reply(
        Then::ReceiverStatus(page.receiver_attempt),
        Ok(json!({"phase": "stopped", "error": "Playing on TV", "errorCode": "game-on-other-screen",
            "errorTakeOver": {"game": "Hades", "device": "TV", "gameId": "hades", "deviceId": "tv"}})),
    );
    assert_eq!(ops(&again), ["receiver.start"]);
    assert_eq!(again[0].payload["takeOver"], true);
}

#[test]
fn a_receiver_stopped_between_polls_finishes_the_launch() {
    let mut page = GamePage::default();
    let start = launched(&mut page, &game("den", json!({"id":"hades"})));
    let stopped = json!({"phase":"stopped","running":false,"endReason":"game-quit"});
    page.reply(
        Then::ReceiverStatus(page.receiver_attempt),
        Ok(stopped.clone()),
    );
    assert!(
        page.launch.is_some(),
        "the previous session is still reported"
    );
    assert!(page.notice.is_none());
    page.reply(start.then, Ok(json!({"phase":"preparing"})));
    page.reply(Then::ReceiverStatus(page.receiver_attempt), Ok(stopped));
    assert_eq!(page.notice.take(), Some(("Game ended".into(), false)));
    assert!(page.launch.is_none());
    assert!(page.poll().is_none());
    page.reply(
        Then::ReceiverStatus(page.receiver_attempt),
        Ok(json!({"phase":"accepted"})),
    );
    assert!(page.poll().is_none(), "a late poll cannot restart polling");
}

#[test]
fn receiver_failure_after_playing_ends_polling_and_keeps_the_error() {
    let mut page = GamePage::default();
    let start = launched(&mut page, &game("den", json!({"id":"hades"})));
    page.reply(start.then, Ok(json!({"phase":"accepted"})));
    page.shown_playing("den:hades");
    assert!(page.poll().is_some());
    page.reply(
        Then::ReceiverStatus(page.receiver_attempt),
        Ok(json!({"phase":"failed","running":false,"error":"Stream ended"})),
    );
    assert!(page.poll().is_none());
    assert!(page.notice.is_some_and(|(_, warning)| warning));
}

#[test]
fn playing_timeout_preserves_recovery_and_old_polls_cannot_stop_the_retry() {
    let mut page = GamePage::default();
    let start = launched(&mut page, &game("den", json!({"id":"hades"})));
    assert!(page.poll().is_none());
    page.reply(start.then, Ok(json!({"phase":"accepted"})));
    let stale = page.poll().unwrap().then;
    page.reply(
        stale.clone(),
        Ok(json!({"phase":"failed","error":"Stream ended"})),
    );
    page.shown_playing("den:hades");
    assert!(page.launch.as_ref().unwrap().choice.is_some());
    let again = page.choose("retry", None);
    assert_eq!(ops(&again), ["receiver.start"]);
    page.reply(again[0].then.clone(), Ok(json!({"phase":"preparing"})));
    let current = page.poll().unwrap();
    assert_ne!(current.then, stale);
    page.reply(stale, Ok(json!({"phase":"stopped","running":false})));
    assert!(page.launching());
    assert_eq!(page.poll(), Some(current));
}

#[test]
fn a_retry_ignores_the_launch_before_it_until_its_own_fails() {
    let g = game("local", json!({"id": "g", "source": "Local"}));
    let status = |generation: u64, error: &str| json!({"local_game_generation": generation, "local_game_error": error});
    let failure = |p: &GamePage| {
        let launch = p.launch.as_ref().unwrap();
        launch.choice.as_ref().map(|c| c.title.clone())
    };
    let mut p = GamePage::default();
    let retry = launched(&mut p, &g);
    p.reply(Then::HostStatus, Ok(status(6, "Old failure")));
    assert_eq!(failure(&p), None, "nothing of this launch has started");
    p.reply(
        retry.then,
        Ok(json!({"phase": "preparing", "generation": 7})),
    );
    p.reply(Then::HostStatus, Ok(status(6, "Old failure")));
    assert_eq!(failure(&p), None, "a poll sent before the answer");
    p.reply(Then::HostStatus, Ok(status(7, "New failure")));
    assert_eq!(failure(&p).as_deref(), Some("New failure"));

    // Update and play: the game it starts can fail between two polls.
    let mut p = GamePage::default();
    let start = launched(&mut p, &g);
    p.reply(start.then, Ok(json!({"phase": "updating"})));
    let mut updating = status(6, "Old failure");
    updating["local_game_update"] = json!({"game": "g", "job": "j", "progress": 0.5});
    p.reply(Then::HostStatus, Ok(updating));
    assert_eq!(failure(&p), None, "the update still runs");
    p.reply(Then::HostStatus, Ok(status(6, "Old failure")));
    assert_eq!(failure(&p), None, "the game has not started yet");
    p.reply(Then::HostStatus, Ok(status(7, "New failure")));
    assert_eq!(failure(&p).as_deref(), Some("New failure"));
}
