//! Protocol 3 extension games through the running host: inputs, builds in the default game
//! location, the free space check, `job.finished` and the last good build.
use super::*;

/// `jobs_fixture` on protocol 3: game `a` needs a dump folder and a build, and the host has a
/// default game location. Returns the fixture and that location.
pub(super) fn v3_fixture() -> (Fixture, PathBuf) {
    let f = jobs_fixture();
    let manifest = f.inputs.extensions.join("testemu/1.0.0/myextension.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(
        &manifest,
        text.replace("protocol = 2", "protocol = 3\ngames_folder = \"Test Emu\""),
    )
    .unwrap();
    put(&f.data, "protocol", b"3");
    put(
        &f.data,
        "games/a.json",
        json!({"installed": false,
            "inputs": [{"id": "dump", "label": "your game dump", "kind": "folder"}],
            "build": {"state": "missing", "version": "1.0"}})
        .to_string()
        .as_bytes(),
    );
    let location = f.base.join("games-location");
    fs::create_dir_all(&location).unwrap();
    fs::create_dir_all(f.base.join("dump")).unwrap();
    put(
        &mygs_library::layout::data(&f.inputs.data_home),
        "locations.json",
        json!({"version": 2, "entries": [{"path": location, "default": true}]})
            .to_string()
            .as_bytes(),
    );
    (f, location)
}

pub(super) async fn library_game(host: &Host, id: &str) -> Value {
    let (code, _, body) = host
        .api_call(json!({"method": "GET", "path": "/mygs/v1/library"}))
        .await;
    assert_eq!(code, 200);
    let library: Value = serde_json::from_slice(&body).unwrap();
    library["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("{id} is not listed: {library}"))
}

pub(super) async fn set_dump(host: &Host, path: &Path) -> Value {
    host.op(json!({"type": "game.input.set", "game": ext_id("a"), "input": "dump", "path": path}))
        .await
}

fn build_record(host: &Host) -> Value {
    let all: Value = serde_json::from_str(
        &fs::read_to_string(host.f.base.join("compatibility-games.json")).unwrap(),
    )
    .unwrap();
    all[ext_id("a")]["builds"].clone()
}

async fn build(host: &Host, action: &str) -> String {
    let reply = host
        .op(json!({"type": "game.build", "game": ext_id("a"), "action": action}))
        .await;
    assert_eq!(reply["ok"], true, "{reply}");
    reply["job"]["id"].as_str().unwrap().to_owned()
}

async fn wait_state(host: &Host, state: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let game = library_game(host, &ext_id("a")).await;
        if game["install_state"] == state {
            return game;
        }
        assert!(Instant::now() < deadline, "never {state}: {game}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_build_job_gets_a_versioned_folder_in_the_default_location() {
    let (f, location) = v3_fixture();
    job_config(&f, json!({"worker": "build"}));
    let dump = f.base.join("dump");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    assert_eq!(set_dump(&host, &dump).await["ok"], true);
    wait_state(&host, "not_built").await;
    let id = build(&host, "build").await;
    assert_eq!(
        finished_job(&host, &id).await["phase"]["state"],
        "completed"
    );
    let params = job_plans(&host.f).last().unwrap()["params"].clone();
    assert_eq!(params["action"], "build");
    assert_eq!(params["version"], "1.0");
    assert_eq!(params["inputs"]["dump"], json!(dump));
    assert!(params["device"].is_object(), "{params}");
    let dir = PathBuf::from(params["location"].as_str().unwrap());
    let folder = location.canonicalize().unwrap().join("Test Emu/a");
    assert_eq!(dir.parent(), Some(folder.as_path()));
    let name = dir.file_name().unwrap().to_str().unwrap().to_owned();
    assert!(name.starts_with("1.0-") && name.len() == 12, "{name}");
    assert!(dir.join("bin/game").is_file());
    // The first build is current at once; the game is built and launches the certified program.
    assert_eq!(build_record(&host)["current"], name.as_str());
    let game = wait_state(&host, "built").await;
    assert_eq!(game["launch_ready"], true);
    let exe = dir.join("bin/game");
    put(
        &host.f.data,
        "plan.json",
        json!({"argv": [exe]}).to_string().as_bytes(),
    );
    let launched = launch_resolver::resolve_with_target(&host.api(), &phone(), &ext_id("a"), None)
        .await
        .unwrap();
    assert_eq!(launched.executable, exe);
    let plan: Value = serde_json::from_str(
        &fs::read_to_string(host.f.data.join("last-plan-params.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(plan["build_dir"], json!(dir));
    assert_eq!(plan["inputs"]["dump"], json!(dump));
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_build_without_free_space_is_refused_before_it_starts() {
    let (f, location) = v3_fixture();
    job_config(&f, json!({"worker": "build", "space": 1u64 << 60}));
    let dump = f.base.join("dump");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    set_dump(&host, &dump).await;
    let reply = host
        .op(json!({"type": "game.build", "game": ext_id("a"), "action": "build"}))
        .await;
    assert_eq!(reply["ok"], false, "{reply}");
    assert_eq!(reply["error"]["code"], "storage-full");
    let jobs = host.op(json!({"type": "jobs.list"})).await;
    assert!(jobs["jobs"].as_array().unwrap().is_empty(), "{jobs}");
    assert!(!host.f.data.join("worker-starts").exists());
    let folder = location.join("Test Emu/a");
    assert_eq!(
        fs::read_dir(&folder).unwrap().count(),
        0,
        "the job's folder goes"
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn job_finished_reaches_the_adapter_then_the_library_reloads() {
    let (f, _) = v3_fixture();
    job_config(&f, json!({"worker": "build"}));
    let dump = f.base.join("dump");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    set_dump(&host, &dump).await;
    let id = build(&host, "build").await;
    finished_job(&host, &id).await;
    let notices = || {
        fs::read_to_string(host.f.data.join("job-finished.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .collect::<Vec<_>>()
    };
    wait_for("job.finished", || !notices().is_empty()).await;
    assert_eq!(
        notices(),
        [json!({"job": "build", "game": "a", "outcome": "completed"})]
    );
    // Then the reload: the game is listed built without a manual reload.
    wait_state(&host, "built").await;
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_cancelled_rebuild_keeps_the_current_build_launchable() {
    let (f, location) = v3_fixture();
    job_config(&f, json!({"worker": "build"}));
    let dump = f.base.join("dump");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    set_dump(&host, &dump).await;
    let first = build(&host, "build").await;
    finished_job(&host, &first).await;
    let current = build_record(&host)["current"].as_str().unwrap().to_owned();
    job_config(&host.f, json!({"worker": "wait"}));
    let rebuild = build(&host, "rebuild").await;
    job_in_phase(&host, &rebuild, "running", Some(12)).await;
    let params = job_plans(&host.f).last().unwrap()["params"].clone();
    let dir = PathBuf::from(params["location"].as_str().unwrap());
    assert_eq!(
        dir.file_name().unwrap().to_str().unwrap(),
        format!("{current}-2")
    );
    assert!(dir.is_dir());
    let cancel = host
        .op(json!({"type": "jobs.cancel", "id": rebuild, "keepData": false}))
        .await;
    assert_eq!(cancel["ok"], true, "{cancel}");
    assert_eq!(
        finished_job(&host, &rebuild).await["phase"]["state"],
        "cancelled"
    );
    wait_for("the cancelled build's folder goes", || !dir.exists()).await;
    let record = build_record(&host);
    assert_eq!(record["current"], current.as_str());
    assert!(record.get("trial").is_none_or(Value::is_null), "{record}");
    let game = wait_state(&host, "built").await;
    assert_eq!(game["launch_ready"], true);
    let kept = location
        .canonicalize()
        .unwrap()
        .join("Test Emu/a")
        .join(&current);
    assert!(kept.join("bin/game").is_file());
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_second_build_launches_on_trial_from_its_own_folder() {
    let (f, _) = v3_fixture();
    job_config(&f, json!({"worker": "build"}));
    let dump = f.base.join("dump");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    set_dump(&host, &dump).await;
    let first = build(&host, "build").await;
    finished_job(&host, &first).await;
    let rebuild = build(&host, "rebuild").await;
    assert_eq!(
        finished_job(&host, &rebuild).await["phase"]["state"],
        "completed"
    );
    let dir = PathBuf::from(
        job_plans(&host.f).last().unwrap()["params"]["location"]
            .as_str()
            .unwrap(),
    );
    let trial = dir.file_name().unwrap().to_str().unwrap().to_owned();
    let record = build_record(&host);
    assert_eq!(record["trial"], trial.as_str(), "{record}");
    assert_ne!(record["current"], trial.as_str());
    wait_state(&host, "built").await;
    let exe = dir.join("bin/game");
    put(
        &host.f.data,
        "plan.json",
        json!({"argv": [exe]}).to_string().as_bytes(),
    );
    let launched = launch_resolver::resolve_with_target(&host.api(), &phone(), &ext_id("a"), None)
        .await
        .unwrap();
    let plan: Value = serde_json::from_str(
        &fs::read_to_string(host.f.data.join("last-plan-params.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(plan["build_dir"], json!(dir));
    // The launch guard reads this to keep or roll back the trial.
    assert_eq!(
        launched.env.get("MYGS_BUILD_TRIAL").map(String::as_str),
        Some(trial.as_str())
    );
    host.shutdown().await.unwrap();
}

/// The jobs of one game's builds share its folder: a second one would clear what the first is
/// writing.
#[tokio::test]
async fn a_rebuild_while_the_build_runs_is_refused_and_keeps_its_folder() {
    let (f, _) = v3_fixture();
    job_config(&f, json!({"worker": "wait", "resumable": true}));
    let dump = f.base.join("dump");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    set_dump(&host, &dump).await;
    let id = build(&host, "build").await;
    job_in_phase(&host, &id, "running", Some(12)).await;
    let dir = PathBuf::from(
        job_plans(&host.f).last().unwrap()["params"]["location"]
            .as_str()
            .unwrap(),
    );
    put(&dir, "partial", b"work");
    let paused = host.op(json!({"type": "jobs.pause", "id": id})).await;
    assert_eq!(paused["ok"], true, "{paused}");
    for action in ["rebuild", "clean"] {
        let reply = host
            .op(json!({"type": "game.build", "game": ext_id("a"), "action": action}))
            .await;
        assert_eq!(reply["ok"], false, "{action}: {reply}");
        assert_eq!(reply["error"]["code"], "job-active", "{action}: {reply}");
    }
    assert_eq!(fs::read(dir.join("partial")).unwrap(), b"work");
    host.shutdown().await.unwrap();
}

fn plan_locations(host: &Host) -> Vec<Value> {
    job_plans(&host.f)
        .iter()
        .map(|plan| plan["params"]["location"].clone())
        .collect()
}

/// A failed build's folder is removed, so its retry starts over; a paused one keeps both.
#[tokio::test]
async fn a_build_resumes_only_while_its_folder_is_there() {
    let (f, _) = v3_fixture();
    job_config(&f, json!({"worker": "fail", "resumable": true}));
    let dump = f.base.join("dump");
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    set_dump(&host, &dump).await;
    let failed = build(&host, "build").await;
    assert_eq!(
        finished_job(&host, &failed).await["phase"]["state"],
        "failed"
    );
    job_config(&host.f, json!({"worker": "wait", "resumable": true}));
    let retry = host.op(json!({"type": "jobs.resume", "id": failed})).await;
    let retried = retry["id"].as_str().unwrap_or_else(|| panic!("{retry}"));
    job_in_phase(&host, retried, "running", Some(12)).await;
    let plan = job_plans(&host.f)[1].clone();
    assert!(plan["resume"].is_null(), "an empty folder: {plan}");

    let paused = host.op(json!({"type": "jobs.pause", "id": retried})).await;
    assert_eq!(paused["ok"], true, "{paused}");
    job_config(&host.f, json!({"worker": "build", "resumable": true}));
    host.op(json!({"type": "jobs.resume", "id": retried})).await;
    assert_eq!(
        finished_job(&host, retried).await["phase"]["state"],
        "completed"
    );
    let plan = job_plans(&host.f)[2].clone();
    assert_eq!(plan["resume"], json!({"step": 1, "done": 12, "total": 40}));
    let locations = plan_locations(&host);
    assert_eq!(locations[1], locations[2]);
    host.shutdown().await.unwrap();
}

/// Another input is another build: a paused one does not go on from its step in a new folder.
#[tokio::test]
async fn a_build_paused_before_an_input_changed_starts_over() {
    let (f, _) = v3_fixture();
    job_config(&f, json!({"worker": "wait", "resumable": true}));
    let (dump, other) = (f.base.join("dump"), f.base.join("other-dump"));
    fs::create_dir_all(&other).unwrap();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    set_dump(&host, &dump).await;
    let id = build(&host, "build").await;
    job_in_phase(&host, &id, "running", Some(12)).await;
    let paused = host.op(json!({"type": "jobs.pause", "id": id})).await;
    assert_eq!(paused["ok"], true, "{paused}");
    assert_eq!(set_dump(&host, &other).await["ok"], true);
    job_config(&host.f, json!({"worker": "build", "resumable": true}));
    host.op(json!({"type": "jobs.resume", "id": id})).await;
    assert_eq!(
        finished_job(&host, &id).await["phase"]["state"],
        "completed"
    );
    let locations = plan_locations(&host);
    assert_ne!(locations[0], locations[1]);
    let plan = job_plans(&host.f)[1].clone();
    assert!(plan["resume"].is_null(), "a new folder: {plan}");
    host.shutdown().await.unwrap();
}
