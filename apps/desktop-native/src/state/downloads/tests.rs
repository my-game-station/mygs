use super::*;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// A record as the host sends it, with `over` on top (the web tests' `job`).
fn raw(over: Value) -> Value {
    let mut base = json!({
        "id": "j1", "kind": "download", "store": "steam", "game_id": "steam:10",
        "title": "Portal", "cover": null, "created": 1, "updated": 1, "order": 1,
        "phase": {"state": "running"}, "status": "",
        "progress": {"done": null, "total": null, "fraction": null,
                     "bytes_per_second": null, "eta_seconds": null},
        "last_error": null, "history": [], "payload": {},
    });
    for (k, v) in over.as_object().cloned().unwrap_or_default() {
        base[k] = v;
    }
    base
}
fn job(over: Value) -> Job {
    Job::from_value(&raw(over)).expect("well formed")
}
fn phase(state: &str) -> Job {
    job(json!({"phase": {"state": state}}))
}
fn ids(jobs: &[Job]) -> Vec<&str> {
    jobs.iter().map(|j| j.id.as_str()).collect()
}

#[test]
fn plain_state_words_name_every_phase() {
    for (state, word) in [
        ("running", "Downloading"),
        ("queued", "Queued"),
        ("paused_by_user", "Paused"),
        ("paused_while_playing", "Paused while playing"),
        ("completed", "Completed"),
        ("failed", "Failed"),
        ("cancelled", "Cancelled"),
    ] {
        assert_eq!(state_text(&phase(state), 0.0), word);
    }
    assert_eq!(
        state_text(&job(json!({"kind": "repair"})), 0.0),
        "Verifying"
    );
    assert_eq!(
        state_text(&job(json!({"status": "Verifying files"})), 0.0),
        "Verifying"
    );
    let retry = |at: f64, reason: &str| {
        job(json!({"phase": {"state": "waiting_retry", "at": at, "reason": reason}}))
    };
    assert_eq!(
        state_text(&retry(1000.0, "Network error, retrying in 2 min"), 0.0),
        "Network error, retrying in 2 min"
    );
    assert_eq!(
        state_text(&retry(1120.0, "Server busy"), 1000.0),
        "Retrying: Server busy in 2 min"
    );
    assert_eq!(state_text(&retry(0.0, ""), 1000.0), "Retrying");
    let owner = job(
        json!({"phase": {"state": "needs_owner", "category": "storage",
                                         "fix": "Free 2 GB on the games drive"}}),
    );
    assert_eq!(
        state_text(&owner, 0.0),
        "Needs you: Free 2 GB on the games drive"
    );
}

#[test]
fn sizes_speed_time_left_and_the_status_line() {
    assert_eq!(format_bytes(512.0), "512 B");
    assert_eq!(format_bytes(1536.0), "1.5 KB");
    assert_eq!(format_bytes(5.0 * GIB), "5 GB");
    assert_eq!(format_speed(Some(12.4 * 1024.0 * 1024.0)), "12.4 MB/s");
    assert_eq!(format_speed(Some(0.0)), "");
    assert_eq!(format_speed(None), "");
    assert_eq!(format_eta(Some(30.0)), "30 s left");
    assert_eq!(format_eta(Some(250.0)), "5 min left");
    assert_eq!(
        format_eta(Some(3.0 * 3600.0 + 25.0 * 60.0)),
        "3 h 25 min left"
    );
    assert_eq!(format_eta(None), "");
    let p = |done: Option<f64>, total: Option<f64>| Progress {
        done,
        total,
        ..Progress::default()
    };
    assert_eq!(size_text(&p(Some(GIB), Some(4.0 * GIB))), "1 GB of 4 GB");
    assert_eq!(size_text(&p(Some(2048.0), None)), "2 KB");
    assert_eq!(size_text(&p(None, None)), "");
    let f = |fraction: Option<f64>, done: Option<f64>, total: Option<f64>| Progress {
        fraction,
        done,
        total,
        ..Progress::default()
    };
    assert_eq!(progress_fraction(&f(Some(0.25), None, None)), Some(0.25));
    assert_eq!(
        progress_fraction(&f(None, Some(1.0), Some(4.0))),
        Some(0.25)
    );
    assert_eq!(progress_fraction(&f(Some(2.0), None, None)), Some(1.0));
    assert_eq!(progress_fraction(&f(None, None, None)), None);
    assert_eq!(
        status_line(&Summary {
            bytes_per_second: 2.0 * 1024.0 * 1024.0,
            active: 2.0,
            free_space: Some(100.0 * GIB),
        }),
        "2 MB/s · 2 active · 100 GB free"
    );
    assert_eq!(status_line(&Summary::default()), "No active downloads");
}

#[test]
fn groups_split_now_queued_and_finished_keeping_the_latest_finished_row() {
    let jobs = [
        job(json!({"id": "q2", "order": 5, "phase": {"state": "queued"}})),
        job(json!({"id": "run", "order": 3})),
        job(json!({"id": "q1", "order": 4, "phase": {"state": "queued"}})),
        job(json!({"id": "p", "order": 2, "phase": {"state": "paused_by_user"}})),
        job(
            json!({"id": "w", "order": 1, "phase": {"state": "waiting_retry", "at": 1, "reason": "x"}}),
        ),
        job(
            json!({"id": "n", "order": 0, "phase": {"state": "needs_owner", "category": "account", "fix": "Sign in"}}),
        ),
        job(json!({"id": "f1", "game_id": "steam:1", "updated": 10, "phase": {"state": "failed"}})),
        job(
            json!({"id": "c1", "game_id": "steam:2", "updated": 30, "phase": {"state": "completed"}}),
        ),
        job(
            json!({"id": "x1", "game_id": "steam:3", "updated": 20, "phase": {"state": "cancelled"}}),
        ),
    ];
    let g = group_jobs(&jobs);
    assert_eq!(ids(&g.now), ["n", "w", "p", "run"]);
    assert_eq!(ids(&g.queued), ["q1", "q2"]);
    assert_eq!(ids(&g.finished), ["c1", "x1", "f1"]);

    let done = |id: &str, over: Value| {
        let mut j = job(over);
        j.id = id.into();
        j
    };
    let g = group_jobs(&[
        done(
            "cancel",
            json!({"updated": 10, "phase": {"state": "cancelled"}}),
        ),
        done(
            "done",
            json!({"updated": 20, "phase": {"state": "completed"}}),
        ),
        done(
            "verify",
            json!({"kind": "verify", "updated": 5, "phase": {"state": "completed"}}),
        ),
        done(
            "epic",
            json!({"store": "epic", "updated": 1, "phase": {"state": "failed"}}),
        ),
        done(
            "tool-a",
            json!({"game_id": null, "title": "Proton", "updated": 1, "phase": {"state": "completed"}}),
        ),
        done(
            "tool-b",
            json!({"game_id": null, "title": "Proton", "updated": 2, "phase": {"state": "completed"}}),
        ),
        done(
            "anon",
            json!({"game_id": null, "title": null, "updated": 3, "phase": {"state": "completed"}}),
        ),
        done(
            "anon2",
            json!({"game_id": null, "title": null, "updated": 4, "phase": {"state": "completed"}}),
        ),
    ]);
    assert_eq!(
        ids(&g.finished),
        ["done", "verify", "anon2", "anon", "tool-b", "epic"]
    );
}

#[test]
fn downloads_lists_its_kinds_and_categories_only() {
    let kinds = [
        "download",
        "update",
        "tool_install",
        "cloud_upload",
        "import",
        "move",
        "verify",
        "repair",
        "uninstall",
        EXTENSION_INSTALL,
    ];
    let jobs: Vec<Job> = kinds
        .iter()
        .map(|k| job(json!({"id": k, "kind": k})))
        .collect();
    assert_eq!(
        ids(&download_jobs(&jobs)),
        [
            "download",
            "update",
            "tool_install",
            "verify",
            "repair",
            EXTENSION_INSTALL
        ]
    );
    for (kind, category) in [
        ("uninstall", "downloads"),
        ("move", "downloads"),
        ("import", "downloads"),
        ("cloud_upload", "background"),
    ] {
        let record = job(json!({"kind": kind, "category": category}));
        assert_eq!(job_category(&record), "game", "{kind}");
    }
    let ext = job(json!({"kind": "extension", "category": "background",
                             "extension": {"item": "build", "label": "Build"}}));
    assert_eq!(job_category(&ext), "background");
    assert_eq!(
        active_job_count(&download_jobs(&[
            job(json!({"id": "a"})),
            job(json!({"id": "b", "kind": "cloud_upload"})),
            job(json!({"id": "c", "kind": "move", "phase": {"state": "queued"}})),
        ])),
        1
    );
}

#[test]
fn a_game_uninstalled_afterwards_drops_its_finished_rows() {
    let done = |id: &str, over: Value| {
        let mut base = json!({"id": id, "game_id": "epic:tr", "phase": {"state": "completed"}});
        for (k, v) in over.as_object().cloned().unwrap_or_default() {
            base[k] = v;
        }
        job(base)
    };
    let jobs = [
        done("old", json!({"store": "epic", "updated": 10})),
        done(
            "gone",
            json!({"store": "epic", "kind": "uninstall", "updated": 20}),
        ),
        done("again", json!({"store": "epic", "updated": 30})),
        done("other-store", json!({"store": "steam", "updated": 10})),
        done(
            "other-game",
            json!({"store": "epic", "game_id": "epic:x", "updated": 10}),
        ),
        done(
            "active",
            json!({"store": "epic", "phase": {"state": "queued"}, "updated": 5}),
        ),
        done(
            "failed-removal",
            json!({"store": "epic", "kind": "uninstall", "game_id": "epic:x",
                                         "phase": {"state": "failed"}, "updated": 99}),
        ),
    ];
    let kept = without_removed(&jobs);
    assert_eq!(
        ids(&kept),
        [
            "gone",
            "again",
            "other-store",
            "other-game",
            "active",
            "failed-removal"
        ]
    );
    assert!(!ids(&download_jobs(&kept)).contains(&"gone"));
}

#[test]
fn finished_rows_say_what_happened_the_size_and_when() {
    let now = 100_000.0;
    let sized = |done: f64, total: Option<f64>| {
        json!({"done": done, "total": total, "fraction": total.map(|t| done / t),
                   "bytes_per_second": null, "eta_seconds": null})
    };
    let parts = |over: Value| {
        let mut j = job(over);
        if j.updated == 1.0 {
            j.updated = now;
        }
        finished_parts(Language::En, &j, now)
    };
    assert_eq!(
        parts(
            json!({"phase": {"state": "completed"}, "progress": sized(2.1 * GIB, Some(2.1 * GIB)),
                         "updated": now - 3.0 * 3600.0})
        ),
        Finished {
            outcome: "done",
            word: "Installed".into(),
            reason: String::new(),
            size: "2.1 GB".into(),
            when: "3 h ago".into()
        }
    );
    let update = parts(json!({"kind": "update", "phase": {"state": "completed"},
                                  "progress": sized(GIB, Some(GIB))}));
    assert_eq!(
        (update.word.as_str(), update.detail().as_str()),
        ("Updated", "1 GB")
    );
    let tool = parts(
        json!({"kind": "tool_install", "phase": {"state": "completed"},
                                "progress": sized(GIB, None)}),
    );
    assert_eq!(
        (tool.word.as_str(), tool.detail().as_str()),
        ("Installed", "1 GB")
    );
    for (kind, word) in [("verify", "Verified"), ("repair", "Repaired")] {
        let check = parts(json!({"kind": kind, "phase": {"state": "completed"},
                                     "progress": sized(GIB, Some(GIB))}));
        assert_eq!((check.word.as_str(), check.detail().as_str()), (word, ""));
    }
    let cancelled = parts(json!({"phase": {"state": "cancelled"}, "updated": now - 2.0 * 86400.0}));
    assert_eq!(
        (
            cancelled.outcome,
            cancelled.word.as_str(),
            cancelled.detail().as_str()
        ),
        ("cancelled", "Cancelled", "")
    );
    assert_eq!(
        cancelled.when,
        ago(crate::i18n::Language::En, now - 2.0 * 86400.0, now)
    );
    let failed = parts(
        json!({"phase": {"state": "failed"}, "status": "Not enough space",
                                  "progress": sized(GIB, Some(4.0 * GIB))}),
    );
    assert_eq!(
        (failed.outcome, failed.detail().as_str()),
        ("failed", "Not enough space · 1 GB of 4 GB")
    );
    assert_eq!(
        parts(json!({"phase": {"state": "failed"}, "status": "Failed"})).detail(),
        ""
    );
    // A protocol refusal reads from its code; a coded failure shows no host sentence.
    let refused = json!({"kind": EXTENSION_INSTALL, "phase": {"state": "failed"},
                             "status": "Conflicting journal sentence", "last_error_code": "update-required"});
    assert_eq!(parts(refused.clone()).detail(), "Update required");
    let mut uncoded = refused;
    uncoded["last_error_code"] = Value::Null;
    assert_eq!(parts(uncoded).detail(), "Conflicting journal sentence");
}

#[test]
fn reorder_moves_a_queued_row_one_place_and_refuses_the_ends() {
    let q: Vec<Job> = ["a", "b", "c"]
        .iter()
        .enumerate()
        .map(|(i, id)| job(json!({"id": id, "order": i})))
        .collect();
    assert_eq!(
        reorder_target(&q, "b", -1),
        Some(json!({"id": "b", "before": "a"}))
    );
    assert_eq!(
        reorder_target(&q, "c", -1),
        Some(json!({"id": "c", "before": "b"}))
    );
    assert_eq!(
        reorder_target(&q, "a", 1),
        Some(json!({"id": "a", "before": "c"}))
    );
    assert_eq!(
        reorder_target(&q, "b", 1),
        Some(json!({"id": "b", "before": null}))
    );
    assert_eq!(reorder_target(&q, "a", -1), None);
    assert_eq!(reorder_target(&q, "c", 1), None);
    assert_eq!(reorder_target(&q, "zz", 1), None);
}

#[test]
fn row_actions_follow_the_phase_and_the_kind() {
    let a = |toggle, cancel, clear| Actions {
        toggle,
        cancel,
        clear,
    };
    assert_eq!(
        job_actions(&phase("running")),
        a(Some("pause"), true, false)
    );
    assert_eq!(job_actions(&phase("queued")).toggle, Some("pause"));
    assert_eq!(job_actions(&phase("waiting_retry")).toggle, Some("pause"));
    assert_eq!(job_actions(&phase("paused_by_user")).toggle, Some("resume"));
    assert_eq!(
        job_actions(&phase("paused_while_playing")),
        a(None, true, false)
    );
    assert_eq!(
        job_actions(&phase("needs_owner")),
        a(Some("retry"), true, false)
    );
    assert_eq!(job_actions(&phase("completed")), a(None, false, true));
    for state in ["failed", "cancelled"] {
        assert_eq!(job_actions(&phase(state)), a(Some("retry"), false, true));
    }
    // An emulator install is short: cancelled, never paused.
    let install = job(json!({"kind": EXTENSION_INSTALL, "status": "checking"}));
    assert_eq!(job_actions(&install), a(None, true, false));
    assert_eq!(state_text(&install, 0.0), "Checking");
    let mut failed = install.clone();
    failed.state = "failed".into();
    assert_eq!(job_actions(&failed), a(None, false, true));
    // An extension job that cannot resume is only cancelled while it runs.
    let ext = job(json!({"kind": "extension", "status": "Wrong stage",
                             "extension": {"label": "Build game files", "resumable": false},
                             "stage": {"index": 1, "count": 3, "word": "Relinking", "unit": "files"},
                             "progress": {"done": 120, "total": 400}}));
    assert_eq!(job_actions(&ext), a(None, true, false));
    let view = row_view(&ext, 0.0);
    assert_eq!(view.title.as_deref(), Some("Build game files"));
    assert_eq!(
        (view.word.as_str(), view.size.as_str()),
        ("Relinking", "120 of 400 files")
    );
}

#[test]
fn files_left_on_disk_and_garbage_replies() {
    let at = |state: &str, payload: Value| {
        holds_data(&job(json!({"phase": {"state": state}, "payload": payload})))
    };
    assert!(at("failed", json!({})));
    assert!(at("cancelled", json!({"keep_data": true})));
    assert!(at("cancelled", json!({})));
    assert!(!at("cancelled", json!({"keep_data": false})));
    assert!(!at("completed", json!({})));
    let snap = normalize_snapshot(&json!({
        "jobs": [raw(json!({})), {"nope": 1}, null],
        "summary": {"bytes_per_second": 5, "active": 1, "free_space": null},
    }));
    assert_eq!(snap.jobs.len(), 1);
    assert_eq!(snap.summary.active, 1.0);
    assert_eq!(normalize_snapshot(&Value::Null), Snapshot::default());
}

#[test]
fn a_running_row_shows_its_figures_and_a_queued_row_none() {
    let running = job(
        json!({"progress": {"done": 512, "total": 1024, "fraction": 0.5,
                                              "bytes_per_second": 2048, "eta_seconds": 60}}),
    );
    let view = row_view(&running, 0.0);
    assert!(view.running && !view.finished);
    assert_eq!(view.percent, "50%");
    assert_eq!(view.speed, format_speed(Some(2048.0)));
    assert_eq!(view.eta, format_eta(Some(60.0)));
    assert_eq!(
        (view.state_icon, view.toggle_label, view.toggle_icon),
        ("download", "Pause", "pause")
    );
    let queued = job(json!({"phase": {"state": "queued"},
                                "progress": {"done": 0, "total": 10, "fraction": 0,
                                             "bytes_per_second": 9, "eta_seconds": 9}}));
    let view = row_view(&queued, 0.0);
    assert_eq!(
        (
            view.percent.as_str(),
            view.speed.as_str(),
            view.eta.as_str()
        ),
        ("", "", "")
    );
    assert_eq!(view.state_icon, "hourglass");
    let waits = job(json!({"phase": {"state": "needs_owner"}, "progress": {"fraction": 0.42}}));
    let waits = row_view(&waits, 0.0);
    assert!(waits.attention && waits.percent.is_empty());
    assert_eq!(row_view(&phase("paused_by_user"), 0.0).toggle_icon, "play");
}

#[test]
fn emulator_installs_and_tool_rows_name_themselves() {
    let host = job(
        json!({"kind": EXTENSION_INSTALL, "store": "extensions", "game_id": null,
                              "title": "KytyPS5 0.7.0",
                              "payload": {"extension": {"id": "kytyps5", "name": "KytyPS5", "version": "0.7.0"}}}),
    );
    assert_eq!(
        extension_job(&host),
        Some(("KytyPS5".into(), "0.7.0".into()))
    );
    let flat = job(json!({"kind": EXTENSION_INSTALL, "title": "KytyPS5 0.7.0",
                              "payload": {"id": "kytyps5", "version": "0.7.0"}}));
    assert_eq!(
        extension_job(&flat),
        Some(("KytyPS5".into(), "0.7.0".into()))
    );
    let bare =
        job(json!({"kind": EXTENSION_INSTALL, "title": null, "payload": {"extension": "kytyps5"}}));
    assert_eq!(
        extension_job(&bare),
        Some(("kytyps5".into(), String::new()))
    );
    assert_eq!(extension_job(&job(json!({}))), None);
    let tool = |kind: Option<&str>, title: &str| {
        let payload = kind.map_or(json!({}), |k| json!({"release": {"kind": k}}));
        tool_kind(&job(
            json!({"kind": "tool_install", "title": title, "payload": payload}),
        ))
    };
    assert_eq!(tool(Some("proton"), ""), Some("proton"));
    assert_eq!(tool(Some("umu"), ""), Some("umu"));
    assert_eq!(tool(Some("steamrt3"), ""), Some("runtime"));
    assert_eq!(tool(Some("wine"), ""), None);
    assert_eq!(tool(None, "GE-Proton10-25"), Some("proton"));
    assert_eq!(tool(None, "Something else"), None);
    assert_eq!(tool_kind(&job(json!({"title": "Proton game"}))), None);
}

fn game(host: &str, id: &str, source: &str) -> Game {
    Game {
        id: id.into(),
        host_id: host.into(),
        title: id.into(),
        source: source.into(),
        online: true,
        raw: json!({"source": source, "source_id": id.strip_prefix(&format!("{source}:")).unwrap_or(id)}),
    }
}

#[test]
fn a_job_finds_its_game_on_its_own_host() {
    let games = [
        game("local", "steam:10", "steam"),
        game("deck", "steam:10", "steam"),
    ];
    let source = |g: &Game| Some(g.source.clone());
    let local = job(json!({}));
    assert_eq!(
        game_for_job(&local, &games, &source)
            .map(Game::key)
            .as_deref(),
        Some("local:steam:10")
    );
    let mut remote = local.clone();
    remote.host_id = Some("deck".into());
    assert_eq!(
        game_for_job(&remote, &games, &source)
            .map(Game::key)
            .as_deref(),
        Some("deck:steam:10")
    );
    let tool = job(json!({"kind": "tool_install"}));
    assert!(game_for_job(&tool, &games, &source).is_none());
    // Downloading: unfinished or failed, not completed.
    let done = job(json!({"id": "d", "game_id": "steam:10", "phase": {"state": "completed"}}));
    assert!(downloading_games(&[done], &games, &source).is_empty());
    let failed = job(json!({"id": "f", "phase": {"state": "failed"}}));
    assert_eq!(
        downloading_games(&[failed], &games, &source),
        HashSet::from(["local:steam:10".to_owned()])
    );
}

/// The index for all jobs finds for each the game a search alone finds: the first with its key.
#[test]
fn downloading_games_are_those_each_job_finds_by_itself() {
    let mut games = vec![
        game("local", "steam:10", "steam"),
        game("local", "twin", "steam"),
        game("deck", "steam:10", "steam"),
        game("local", "ps5:1", "ps5"),
        game("local", "epic:x", "epic"),
        game("local", "nameless", "gog"),
    ];
    games[1].raw["source_id"] = json!(10);
    games[3].raw["store"] = json!("steam");
    let source = |g: &Game| (g.source != "gog").then(|| g.source.clone());
    let jobs = [
        json!({"id": "1", "game_id": "steam:10"}),
        json!({"id": "2", "game_id": "epic:x"}),
        json!({"id": "3", "game_id": "steam:1"}),
        json!({"id": "4", "game_id": "steam:ps5:1"}),
        json!({"id": "5", "kind": "extension", "game_id": "steam:10", "extension": {"game": "twin"}}),
        json!({"id": "6", "kind": "extension", "game_id": "steam:10"}),
        json!({"id": "7", "kind": "tool_install", "game_id": "epic:x"}),
        json!({"id": "8", "game_id": "gog:nameless"}),
        json!({"id": "9", "game_id": "steam:10", "phase": {"state": "failed"}}),
    ];
    for raw in jobs {
        for host in [None, Some("deck"), Some("away")] {
            let mut one = job(raw.clone());
            one.host_id = host.map(str::to_owned);
            let alone =
                game_for_job(&one, &games, &source).filter(|_| job_category(&one) != "background");
            assert_eq!(
                downloading_games(std::slice::from_ref(&one), &games, &source),
                alone.map(Game::key).into_iter().collect::<HashSet<_>>(),
                "{raw} on {host:?}"
            );
        }
    }
}

fn listed(jobs: Vec<Value>) -> Result<Value, Value> {
    Ok(json!({"jobs": jobs, "summary": {"bytes_per_second": 0, "active": 1, "free_space": null}}))
}

#[test]
fn reads_go_to_every_host_once_and_a_failed_read_says_unavailable() {
    let hosts = vec!["local".to_owned(), "deck".to_owned()];
    let mut page = Downloads::default();
    let requests = page.read(&hosts);
    assert_eq!(
        requests,
        vec![
            Request {
                then: Then::Listed("local".into()),
                op: "jobs.list",
                payload: json!({})
            },
            Request {
                then: Then::Listed("deck".into()),
                op: "jobs.list",
                payload: json!({"hostId": "deck", "categories": JOB_CATEGORIES}),
            },
        ]
    );
    assert!(
        page.read(&hosts).is_empty(),
        "reads still out are not sent twice"
    );
    page.reply(
        Then::Listed("deck".into()),
        listed(vec![raw(json!({"id": "r", "phase": {"state": "queued"}}))]),
        &hosts,
    );
    page.reply(
        Then::Listed("local".into()),
        listed(vec![raw(json!({}))]),
        &hosts,
    );
    assert!(page.loaded);
    let jobs = page.jobs();
    assert_eq!(
        jobs.iter().map(Job::key).collect::<Vec<_>>(),
        ["local:j1", "deck:r"]
    );
    assert_eq!(page.active(), 1, "the tab counts this host's jobs");
    let _ = page.read(&hosts);
    page.reply(
        Then::Listed("local".into()),
        Err(json!({"message": "Host is not running"})),
        &hosts,
    );
    assert_eq!(page.error.as_deref(), Some("Host is not running"));
    page.reply(Then::Listed("deck".into()), Err(json!("offline")), &hosts);
    assert_eq!(
        page.remote.len(),
        1,
        "a paired host that fails keeps its rows"
    );
}

#[test]
fn row_actions_send_the_web_apps_ops_one_at_a_time_then_read_again() {
    let hosts = vec!["local".to_owned()];
    let mut page = Downloads::default();
    let _ = page.read(&hosts);
    page.reply(
        Then::Listed("local".into()),
        listed(vec![
            raw(json!({"id": "a"})),
            raw(json!({"id": "e", "kind": EXTENSION_INSTALL})),
            raw(json!({"id": "p", "phase": {"state": "paused_by_user"}})),
        ]),
        &hosts,
    );
    let pause = page.act("local:a", RowAction::Pause);
    assert_eq!(
        pause,
        vec![Request {
            then: Then::Acted,
            op: "jobs.pause",
            payload: json!({"id": "a"})
        }]
    );
    assert!(
        page.act("local:p", RowAction::Resume).is_empty(),
        "one action at a time"
    );
    let again = page.reply(Then::Acted, Ok(json!({})), &hosts);
    assert_eq!(again.len(), 1, "the list is read again");
    assert_eq!(again[0].op, "jobs.list");
    let _ = page.reply(Then::Listed("local".into()), listed(vec![]), &hosts);
    // Retry resumes; Cancel keeps the files, except an emulator install's.
    page.local = normalize_snapshot(
        &listed(vec![
            raw(json!({"id": "a"})),
            raw(json!({"id": "e", "kind": EXTENSION_INSTALL})),
        ])
        .unwrap(),
    );
    assert_eq!(page.act("local:a", RowAction::Retry)[0].op, "jobs.resume");
    page.reply(
        Then::Acted,
        Err(json!({"message": "Job not found"})),
        &hosts,
    );
    assert_eq!(page.action_error.as_deref(), Some("Job not found"));
    let cancel = page.act("local:a", RowAction::Cancel);
    assert_eq!(cancel[0].payload, json!({"id": "a", "keepData": true}));
    assert!(
        page.action_error.is_none(),
        "a new action clears the old failure"
    );
    page.reply(Then::Acted, Ok(json!({})), &hosts);
    let cancel = page.act("local:e", RowAction::Cancel);
    assert_eq!(cancel[0].payload, json!({"id": "e", "keepData": false}));
    page.reply(Then::Acted, Ok(json!({})), &hosts);
    // A paired host's row names its host.
    page.remote = vec![Job {
        host_id: Some("deck".into()),
        ..job(json!({"id": "r"}))
    }];
    let remote = page.act("deck:r", RowAction::Pause);
    assert_eq!(remote[0].payload, json!({"id": "r", "hostId": "deck"}));
}

#[test]
fn clear_asks_before_it_deletes_files_and_clears_quietly_otherwise() {
    let hosts = vec!["local".to_owned()];
    let mut page = Downloads {
        local: normalize_snapshot(
            &listed(vec![
                raw(json!({"id": "done", "game_id": "steam:1", "phase": {"state": "completed"}})),
                raw(json!({"id": "bad", "game_id": "steam:2", "phase": {"state": "failed"}})),
            ])
            .unwrap(),
        ),
        ..Downloads::default()
    };
    let quiet = page.act("local:done", RowAction::Clear);
    assert_eq!(
        quiet,
        vec![Request {
            then: Then::Cleared,
            op: "jobs.clear",
            payload: json!({"id": "done", "deleteData": false})
        }]
    );
    page.reply(Then::Cleared, Ok(json!({})), &hosts);
    assert!(
        page.act("local:bad", RowAction::Clear).is_empty(),
        "the question comes first"
    );
    assert_eq!(page.clearing.as_ref().map(|c| c.len()), Some(1));
    let sent = page.confirm_clear();
    assert_eq!(sent[0].payload, json!({"id": "bad", "deleteData": true}));
    page.reply(Then::Cleared, Ok(json!({})), &hosts);
    assert!(
        page.clearing.is_none(),
        "the question closes once its rows are cleared"
    );
    // Clear on Finished takes every finished row of this host, asking when one holds files.
    let _ = page.clear_finished();
    assert_eq!(page.clearing.as_ref().map(|c| ids(c).len()), Some(2));
    let sent = page.confirm_clear();
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|r| r.payload["deleteData"] == true));
}

#[test]
fn lt_and_rt_move_a_queued_row_of_this_host() {
    let mut page = Downloads {
        local: normalize_snapshot(
            &listed(vec![
                raw(json!({"id": "a", "order": 1, "phase": {"state": "queued"}})),
                raw(json!({"id": "b", "order": 2, "phase": {"state": "queued"}})),
            ])
            .unwrap(),
        ),
        ..Downloads::default()
    };
    assert_eq!(
        page.reorder("local:b", -1, None),
        vec![Request {
            then: Then::Acted,
            op: "jobs.reorder",
            payload: json!({"id": "b", "before": "a"})
        }]
    );
    page.acting = 0;
    assert!(
        page.reorder("local:a", -1, None).is_empty(),
        "the first row stays"
    );
    assert!(
        page.reorder("deck:a", 1, None).is_empty(),
        "a paired host's queue is its own"
    );
}

#[test]
fn a_host_step_replaces_progress_only_while_work_is_live() {
    for (state, label) in [
        ("running", "Signing in to Steam"),
        ("waiting_retry", "Waiting for Steam"),
        ("queued", "Queued"),
    ] {
        let item = job(
            json!({"phase":{"state":state,"reason":"busy","at":120},"progress":{"fraction":0},"step":label}),
        );
        let row = row_view(&item, 0.);
        assert_eq!(row.word, label);
        assert!(row.busy && row.percent.is_empty());
    }
    let paused =
        job(json!({"phase":{"state":"paused_by_user"},"step":"Old","progress":{"fraction":0.3}}));
    let row = row_view(&paused, 0.);
    assert!(!row.busy);
    assert_eq!(row.word, "Paused");
    assert_eq!(row.percent, "30%");
}

#[test]
fn cover_tones_follow_cover_status() {
    for (state, want) in [
        ("running", Tone::Running),
        ("queued", Tone::Queued),
        ("waiting_retry", Tone::Queued),
        ("paused_by_user", Tone::Paused),
        ("paused_while_playing", Tone::Paused),
        ("failed", Tone::Failed),
        ("needs_owner", Tone::Failed),
    ] {
        assert_eq!(tone(&phase(state)), want, "{state}");
    }
}

#[test]
fn a_changed_release_is_worded_and_offers_a_check_but_no_retry() {
    use crate::i18n::Language;
    let of = |state: &str| {
        job(
            json!({"kind": EXTENSION_INSTALL, "status": "raw", "last_error_code": "release-changed",
                   "phase": {"state": state}}),
        )
    };
    let failed = of("failed");
    let check = Actions {
        toggle: Some("review"),
        cancel: false,
        clear: true,
    };
    assert_eq!(job_actions(&failed), check);
    for (language, words) in [
        (Language::En, "This version has changed. Check it again."),
        (Language::Ar, "تغيّر هذا الإصدار. تحقق منه مرة أخرى."),
    ] {
        let shown = finished_parts(language, &worded(failed.clone(), language), 0.);
        assert_eq!(shown.detail(), words);
    }
    for state in ["completed", "cancelled", "running", "queued", "needs_owner"] {
        assert_eq!(job_actions(&of(state)).toggle, None, "{state}");
    }
    let mut remote = failed;
    remote.host_id = Some("deck".into());
    assert_eq!(
        job_actions(&remote).toggle,
        None,
        "its own device checks it"
    );
}

#[test]
fn a_package_refused_after_the_download_is_worded_on_its_job() {
    use crate::i18n::Language;
    let refused = |state: &str, code: &str| {
        job(
            json!({"kind": EXTENSION_INSTALL, "status": "raw", "last_error_code": code,
                   "phase": {"state": state, "category": "integrity", "fix": "raw"}}),
        )
    };
    for (code, en) in [
        (
            "release-checksum-mismatch",
            "The downloaded file does not match its checksum. Nothing was installed.",
        ),
        (
            "release-archive-unsafe",
            "This release's archive is not safe to unpack. Nothing was installed.",
        ),
    ] {
        let waiting = worded(refused("needs_owner", code), Language::En);
        assert_eq!(state_text(&waiting, 0.), format!("Needs you: {en}"));
        let failed = worded(refused("failed", code), Language::En);
        assert_eq!(finished_parts(Language::En, &failed, 0.).detail(), en);
        let arabic = worded(refused("failed", code), Language::Ar);
        assert!(
            finished_parts(Language::Ar, &arabic, 0.)
                .detail()
                .contains("لم يُثبَّت شيء")
        );
    }
    for code in [
        "recomp-file-missing",
        "recomp-file-changed",
        "recomp-folder-taken",
        "extension-id-taken",
        "release-checksum-missing",
        "store-id-reserved",
        "recomp-rollback-unsupported",
    ] {
        let words = crate::i18n::t(Language::En, &format!("extstore.error.{code}"));
        let failed = worded(refused("failed", code), Language::En);
        assert_eq!(finished_parts(Language::En, &failed, 0.).detail(), words);
        assert!(!words.starts_with("extstore."), "{code} has words");
    }
    let short = worded(refused("failed", "update-required"), Language::En);
    assert_eq!(
        finished_parts(Language::En, &short, 0.).detail(),
        "Update required"
    );
    let mut other_kind = refused("failed", "recomp-file-missing");
    other_kind.kind = "download".into();
    assert_eq!(worded(other_kind, Language::En).status, "raw");
    // Installing again would be refused again, so the row offers no retry.
    for state in ["needs_owner", "failed"] {
        let kept = worded(refused(state, "recomp-files-kept"), Language::En);
        assert_eq!(kept.status, "Files from an earlier install are still here.");
        assert_eq!(job_actions(&kept).toggle, None);
    }
    // A code from before a resume says nothing about the job that runs now.
    let mut resumed = refused("running", "recomp-file-changed");
    resumed.status = "Checking".into();
    assert_eq!(state_text(&worded(resumed, Language::En), 0.), "Checking");
    let other = worded(refused("needs_owner", "busy"), Language::En);
    assert_eq!(state_text(&other, 0.), "Needs you: raw");
}

/// A paired host says which actions it takes from this device; a list without `may` is this
/// device's own, or an older host's, and allows all.
#[test]
fn a_paired_hosts_job_offers_only_what_the_host_takes() {
    let paired = |state: &str, may: Value| {
        job(json!({"kind": "verify", "phase": {"state": state}, "may": may}))
    };
    let toggle = |job: &Job| job_actions(job).toggle;
    let no = json!({"resume": false, "pause": false});
    for (state, action) in [
        ("running", "pause"),
        ("paused_by_user", "resume"),
        ("needs_owner", "retry"),
        ("failed", "retry"),
    ] {
        assert_eq!(toggle(&paired(state, no.clone())), None, "{state}");
        for all in [json!({"resume": true, "pause": true}), Value::Null] {
            assert_eq!(toggle(&paired(state, all)), Some(action), "{state}");
        }
    }
    let half = json!({"resume": false, "pause": true});
    assert_eq!(toggle(&paired("running", half.clone())), Some("pause"));
    assert_eq!(toggle(&paired("failed", half)), None);
    // Cancel and Clear stay as they are.
    assert!(job_actions(&paired("running", no.clone())).cancel);
    assert!(job_actions(&paired("failed", no)).clear);
}
