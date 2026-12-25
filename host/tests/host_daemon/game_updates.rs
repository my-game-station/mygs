//! Updates of extension games decided by MyGS: the owner's
//! `game.update`, the pinned version, and the check loop that queues automatic updates.
use super::game_builds::library_game;
use super::*;

/// `jobs_fixture` on protocol 3: game `a` is installed at 1.0 with channels stable and nightly,
/// and its extension reports 1.1.
fn updates_fixture() -> Fixture {
    let f = jobs_fixture();
    let manifest = f.inputs.extensions.join("testemu/1.0.0/myextension.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, text.replace("protocol = 2", "protocol = 3")).unwrap();
    put(&f.data, "protocol", b"3");
    put(
        &f.data,
        "games/a.json",
        json!({"installed": true, "version": "1.0", "channels": ["stable", "nightly"]})
            .to_string()
            .as_bytes(),
    );
    put(&f.data, "update-version", b"1.1");
    put(
        &f.data,
        "versions.json",
        json!([{"id": "0.9", "name": "0.9", "channel": "stable", "installed": false}])
            .to_string()
            .as_bytes(),
    );
    job_config(&f, json!({"worker": "complete"}));
    f
}

fn game_settings(host: &Host, value: Value) {
    put(
        &host.f.base,
        "compatibility-games.json",
        json!({ext_id("a"): value}).to_string().as_bytes(),
    );
}

async fn jobs(host: &Host) -> Vec<Value> {
    host.op(json!({"type": "jobs.list"})).await["jobs"]
        .as_array()
        .unwrap()
        .clone()
}

fn update_plans(f: &Fixture) -> Vec<Value> {
    job_plans(f)
        .into_iter()
        .filter(|p| p["job"] == "update")
        .collect()
}

#[tokio::test]
async fn pressing_update_queues_a_user_job() {
    let f = updates_fixture();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    game_settings(&host, json!({"channel": "nightly"}));
    let reply = host
        .op(json!({"type": "game.update", "game": ext_id("a")}))
        .await;
    assert_eq!(reply["ok"], true, "{reply}");
    let id = reply["job"]["id"].as_str().unwrap();
    let job = finished_job(&host, id).await;
    assert_eq!(job["phase"]["state"], "completed");
    assert_ne!(job["payload"]["automatic"], true, "{job}");
    let params = update_plans(&host.f).last().unwrap()["params"].clone();
    assert_eq!(params["action"], "update");
    assert_eq!(params["version"], "1.1");
    assert_eq!(params["channel"], "nightly");
    assert!(params.get("location").is_none(), "no build, no folder");
    let checks = fs::read_to_string(host.f.data.join("update-checks.jsonl")).unwrap();
    assert!(checks.contains("nightly"), "{checks}");
    // Nothing newer: refused, nothing queued.
    fs::remove_file(host.f.data.join("update-version")).unwrap();
    let reply = host
        .op(json!({"type": "game.update", "game": ext_id("a")}))
        .await;
    assert_eq!(reply["ok"], false, "{reply}");
    assert_eq!(update_plans(&host.f).len(), 1);
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_pin_takes_only_a_listed_version_and_update_goes_to_it() {
    let f = updates_fixture();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let pin = async |version: &str| {
        let page = host
            .op(json!({"type": "page.get", "game": ext_id("a")}))
            .await;
        let section = page["page"]["sections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|section| section["id"] == "mygs.versions")
            .unwrap_or_else(|| panic!("no versions: {page}"));
        host.op(
            json!({"type": "page.set", "game": ext_id("a"), "section": "mygs.versions",
            "revision": section["revision"], "values": {"mygs.version": version}}),
        )
        .await
    };
    let refused = pin("7.0").await;
    assert_eq!(refused["error"]["code"], "value-invalid", "{refused}");
    // A version the page still offered but the extension no longer lists when it is stored.
    let version = |id: &str| {
        json!([{"id": id, "name": id, "channel": "stable", "installed": false}]).to_string()
    };
    let page = host
        .op(json!({"type": "page.get", "game": ext_id("a")}))
        .await;
    let sections = page["page"]["sections"].as_array().unwrap();
    let section = sections
        .iter()
        .find(|s| s["id"] == "mygs.versions")
        .unwrap();
    put(
        &host.f.data,
        "versions-next.json",
        version("1.0").as_bytes(),
    );
    let refused = host
        .op(
            json!({"type": "page.set", "game": ext_id("a"), "section": "mygs.versions",
            "revision": section["revision"], "values": {"mygs.version": "0.9"}}),
        )
        .await;
    assert_eq!(
        refused["error"]["message"], "The extension does not list this version.",
        "{refused}"
    );
    let settings = host.f.base.join("compatibility-games.json");
    let stored = fs::read_to_string(settings).unwrap_or_default();
    assert!(!stored.contains("0.9"), "{stored}");
    put(&host.f.data, "versions.json", version("0.9").as_bytes());
    let pinned = pin("0.9").await;
    assert_eq!(pinned["ok"], true, "{pinned}");
    let all: Value = serde_json::from_str(
        &fs::read_to_string(host.f.base.join("compatibility-games.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(all[ext_id("a")]["pinned"], "0.9");
    let reply = host
        .op(json!({"type": "game.update", "game": ext_id("a")}))
        .await;
    finished_job(&host, reply["job"]["id"].as_str().unwrap()).await;
    assert_eq!(
        update_plans(&host.f).last().unwrap()["params"]["version"],
        "0.9"
    );
    assert_eq!(pin("").await["ok"], true);
    host.shutdown().await.unwrap();
}

/// The pin holds the game while no newer version is on its way: a refused update keeps it, an
/// accepted one past it ends it.
#[tokio::test]
async fn a_refused_update_keeps_the_pin_and_an_accepted_one_ends_it() {
    let f = updates_fixture();
    job_config(&f, json!({"fail_plan": true}));
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    game_settings(&host, json!({"pinned": "1.0"}));
    let pinned = || {
        let all: Value = serde_json::from_str(
            &fs::read_to_string(host.f.base.join("compatibility-games.json")).unwrap(),
        )
        .unwrap();
        all[ext_id("a")]["pinned"].clone()
    };
    let update = json!({"type": "game.update", "game": ext_id("a")});
    let reply = host.op(update.clone()).await;
    assert_eq!(reply["ok"], false, "{reply}");
    assert_eq!(pinned(), "1.0");
    job_config(&host.f, json!({"worker": "complete"}));
    let reply = host.op(update).await;
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(pinned(), Value::Null);
    finished_job(&host, reply["job"]["id"].as_str().unwrap()).await;
    host.shutdown().await.unwrap();
}

fn quick_checks() -> host_daemon::extensions::InstallerConfig {
    host_daemon::extensions::InstallerConfig {
        game_checks: host_daemon::extension_updates::CheckTiming {
            first: Duration::from_millis(100),
            every: Duration::from_millis(200),
            retry: Duration::from_millis(100),
        },
        ..Default::default()
    }
}

/// With automatic updates off the game is only marked; a pinned game is never updated
/// automatically; the game's own switch turns it on even with the host's off, and the job is
/// MyGS's (automatic).
#[tokio::test(flavor = "multi_thread")]
async fn an_available_update_is_queued_automatically_only_when_allowed() {
    let f = updates_fixture();
    let mut host = sockets_up(start_full(f, false, None, None, timing(), quick_checks())).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let game = library_game(&host, &ext_id("a")).await;
        if game["update_available"] == "1.1" {
            assert_eq!(game["channels"], json!(["stable", "nightly"]));
            break;
        }
        assert!(Instant::now() < deadline, "never marked: {game}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    game_settings(&host, json!({"automaticUpdates": true, "pinned": "1.0"}));
    let checks = || {
        fs::read_to_string(host.f.data.join("update-checks.jsonl"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    let seen = checks();
    wait_for("no further check", || checks() >= seen + 2).await;
    assert!(update_plans(&host.f).is_empty(), "a pinned game waits");
    game_settings(&host, json!({"automaticUpdates": true}));
    wait_for("never queued", || !update_plans(&host.f).is_empty()).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    let job = loop {
        if let Some(job) = jobs(&host)
            .await
            .into_iter()
            .find(|j| j["extension"]["item"] == "update")
        {
            break job;
        }
        assert!(Instant::now() < deadline, "no update job");
        tokio::time::sleep(Duration::from_millis(30)).await;
    };
    assert_eq!(job["payload"]["automatic"], true, "{job}");
    host.shutdown().await.unwrap();
}
