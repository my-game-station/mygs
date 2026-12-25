//! A store-type extension in the running host: installed from a folder, its
//! store joins the registry, sign-in keeps the token in the Secret Service only, and its jobs
//! run under the guardian. A worker that dies mid-job fails the job and leaves no game
//! installing.
use super::*;

const STORE: &str = "teststore";
const TOKEN: &str = "fixture-token-0f3a9c";

/// The package tree of the protocol 3 store test adapter, in `<base>/store-tree`.
fn store_tree(base: &Path) -> PathBuf {
    let tree = base.join("store-tree");
    let manifest = test_manifest(STORE, "1.0.0")
        .replace("protocol = 2", "protocol = 3")
        .replace("roles = [\"emulator\"]", "roles = [\"store\"]");
    put(&tree, "myextension.toml", manifest.as_bytes());
    put(&tree, "bin/adapter", &fs::read(store_adapter()).unwrap());
    chmod(&tree.join("bin/adapter"), "755");
    put(&tree, "i.png", PNG);
    put(&tree, "l.png", PNG);
    put(&tree, "b.svg", SVG);
    tree
}

/// `store_tree` whose manifest declares the shared environment `main`.
fn store_tree_with_environment(base: &Path) -> PathBuf {
    let tree = store_tree(base);
    let manifest = fs::read_to_string(tree.join("myextension.toml")).unwrap();
    // A top-level key must sit above the first table.
    let manifest = manifest.replace("[assets]", "environments = [\"main\"]\n[assets]");
    put(&tree, "myextension.toml", manifest.as_bytes());
    tree
}

/// The `hello` params the test adapter got last, once it wrote them.
async fn hello_params(data: &Path) -> Value {
    for _ in 0..200 {
        if let Ok(text) = fs::read_to_string(data.join("hello.json"))
            && let Ok(params) = serde_json::from_str(&text)
        {
            return params;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the adapter got no hello");
}

async fn install_tree(host: &Host, tree: &Path) {
    let installed = host
        .op(json!({"type": "extensions.install_local", "path": tree,
            "confirm_runs_as_user": true}))
        .await;
    assert_eq!(installed["ok"], true, "{installed}");
}

fn environments(host: &Host) -> mygs_runners::EnvironmentStore {
    mygs_runners::EnvironmentStore::new(
        host.f.base.clone(),
        mygs_library::layout::data(&host.f.inputs.data_home),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_the_extension_keeps_its_environment() {
    let f = jobs_fixture();
    let tree = store_tree_with_environment(&f.base);
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let data = host.f.inputs.extensions.join(STORE).join("data");
    install_tree(&host, &tree).await;
    let root = hello_params(&data).await["environments"]["main"].clone();
    let record = environments(&host).record("ext-teststore-main").unwrap();
    assert_eq!(root, json!(record.profile.prefix));
    assert_eq!(record.profile.name.as_deref(), Some("Test"));

    let removed = host
        .op(json!({"type": "extensions.remove", "id": STORE}))
        .await;
    assert_eq!(removed["ok"], true, "{removed}");
    let record = environments(&host).record("ext-teststore-main").unwrap();
    assert!(record.profile.prefix.is_dir());

    let _ = fs::remove_file(data.join("hello.json"));
    install_tree(&host, &tree).await;
    assert_eq!(hello_params(&data).await["environments"]["main"], root);
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_later_environment_restarts_the_adapter() {
    let f = jobs_fixture();
    let tree = store_tree_with_environment(&f.base);
    // A file where the environment's folder goes makes the first `ensure` fail.
    let blocker = f
        .inputs
        .data_home
        .join(mygs_library::layout::DATA) // where a fresh host puts its data
        .join("environments/ext-teststore-main");
    put(blocker.parent().unwrap(), "ext-teststore-main", b"");
    fs::set_permissions(blocker.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let data = host.f.inputs.extensions.join(STORE).join("data");
    install_tree(&host, &tree).await;
    let hello = hello_params(&data).await;
    assert!(hello.get("environments").is_none(), "{hello}");

    fs::remove_file(&blocker).unwrap();
    fs::remove_file(data.join("hello.json")).unwrap();
    let reloaded = host
        .op(json!({"type": "reload-library", "wait": true}))
        .await;
    assert_eq!(reloaded["ok"], true, "{reloaded}");
    let root = environments(&host)
        .record("ext-teststore-main")
        .unwrap()
        .profile
        .prefix;
    assert_eq!(
        hello_params(&data).await["environments"]["main"],
        json!(root)
    );

    // The store shares that adapter: its calls start none, and the old one is gone.
    let starts = || fs::read_to_string(data.join("starts")).unwrap();
    let before = starts();
    let library = store_op(&host, "store.library", json!({})).await;
    assert!(library["result"].is_array(), "{library}");
    assert_eq!(starts(), before);
    let pids: Vec<&str> = before.lines().collect();
    let alive = |pid: &str| {
        fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            !stat
                .rsplit(')')
                .next()
                .unwrap_or("")
                .trim()
                .starts_with('Z')
        })
    };
    assert!(alive(pids.last().unwrap()), "{before}");
    for pid in &pids[..pids.len() - 1] {
        assert!(!alive(pid), "adapter {pid} still runs: {before}");
    }
    host.shutdown().await.unwrap();
}

/// Plan Task 5 (Ubisoft): the setup job runs its worker with the environment's compatibility
/// command and may write into the environment; a plan that names a folder outside every root is
/// refused before any worker starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_setup_job_writes_into_its_environment() {
    let f = jobs_fixture();
    let tree = store_tree_with_environment(&f.base);
    // The shared default tool: a fixture Proton through a fixture umu-run (never run here).
    let tools = f.base.join("tools");
    let proton = tools.join("GE-Proton10/proton");
    put(proton.parent().unwrap(), "proton", b"fixture");
    put(
        proton.parent().unwrap(),
        "toolmanifest.vdf",
        br#""manifest" { "compatmanager_layer_name" "proton" }"#,
    );
    chmod(&proton, "700");
    let umu = tools.join("umu-run");
    put(&tools, "umu-run", b"fixture");
    chmod(&umu, "700");
    mygs_runners::CompatibilityConfig {
        family: "ge-proton".into(),
        version: proton.to_string_lossy().into_owned(),
        umu_executable: Some(umu.clone()),
        ..Default::default()
    }
    .save(f.inputs.local_games.parent().unwrap())
    .unwrap();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let data = host.f.inputs.extensions.join(STORE).join("data");
    install_tree(&host, &tree).await;
    let root = PathBuf::from(
        hello_params(&data).await["environments"]["main"]
            .as_str()
            .unwrap(),
    );
    // The setup the install queued runs first.
    let first = wait_setup_jobs(&host, 1).await;
    let job = finished_job(&host, first[0]["id"].as_str().unwrap()).await;
    assert_eq!(job["phase"]["state"], "completed", "{job}");
    fs::remove_file(root.join("setup-command")).unwrap();
    let setup = || host.op(json!({"type": "page.job", "extension": STORE, "item": "setup"}));

    // A game holding the environment keeps the setup job waiting: they never run together.
    let store = environments(&host);
    store
        .acquire(
            "ext-teststore-main",
            "game-1",
            mygs_runners::EnvironmentOperation::Game,
        )
        .unwrap();
    let queued = setup().await;
    let id = queued["job"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{queued}"));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let jobs = host.op(json!({"type": "jobs.list"})).await;
    let waiting = jobs["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|j| j["id"] == id)
        .unwrap_or_else(|| panic!("{jobs}"));
    assert_eq!(waiting["phase"]["state"], "queued", "{waiting}");
    assert!(!root.join("setup-command").exists());
    store.release("ext-teststore-main", "game-1").unwrap();
    let job = finished_job(&host, id).await;
    assert_eq!(job["phase"]["state"], "completed", "{job}");
    let command: Vec<String> =
        serde_json::from_str(&fs::read_to_string(root.join("setup-command")).unwrap()).unwrap();
    assert_eq!(command, vec![umu.to_string_lossy().into_owned()]);
    let record = environments(&host).record("ext-teststore-main").unwrap();
    assert!(record.lease.is_none());

    fs::remove_file(root.join("setup-command")).unwrap();
    fs::write(data.join("mode"), "setup-outside").unwrap();
    let refused = setup().await;
    assert_ne!(refused["ok"], true, "{refused}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!root.join("setup-command").exists());
    host.shutdown().await.unwrap();
}

/// The setup jobs of the test store, oldest first.
async fn setup_jobs(host: &Host) -> Vec<Value> {
    let jobs = host.op(json!({"type": "jobs.list"})).await;
    jobs["jobs"]
        .as_array()
        .unwrap_or_else(|| panic!("{jobs}"))
        .iter()
        .filter(|j| j["store"] == STORE && j["extension"]["item"] == "setup")
        .cloned()
        .collect()
}

/// Waits until the test store has `count` setup jobs; returns them.
async fn wait_setup_jobs(host: &Host, count: usize) -> Vec<Value> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let jobs = setup_jobs(host).await;
        if jobs.len() >= count {
            assert_eq!(jobs.len(), count, "{jobs:?}");
            return jobs;
        }
        assert!(
            Instant::now() < deadline,
            "{count} setup jobs never came: {jobs:?}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

/// Plan Task 6 (Ubisoft): installing a store extension that declares environments queues its
/// setup once, as MyGS's own job; one without environments queues none.
#[tokio::test(flavor = "multi_thread")]
async fn installing_an_extension_with_environments_queues_setup() {
    let f = jobs_fixture();
    let tree = store_tree_with_environment(&f.base);
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    install_tree(&host, &tree).await;
    let jobs = wait_setup_jobs(&host, 1).await;
    finished_job(&host, jobs[0]["id"].as_str().unwrap()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(setup_jobs(&host).await.len(), 1);
    host.shutdown().await.unwrap();

    let mut host = store_host().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(setup_jobs(&host).await.is_empty());
    host.shutdown().await.unwrap();
}

/// Plan Task 6 (Ubisoft): a start refused with `client-required` answers the typed sentence and
/// queues setup; a second refusal while that setup is still active queues none.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_required_refusal_queues_setup() {
    let f = jobs_fixture();
    let tree = store_tree_with_environment(&f.base);
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let data = host.f.inputs.extensions.join(STORE).join("data");
    install_tree(&host, &tree).await;
    let first = wait_setup_jobs(&host, 1).await;
    finished_job(&host, first[0]["id"].as_str().unwrap()).await;
    let location = host.f.base.join("library");
    fs::create_dir_all(&location).unwrap();
    install(&host, "alpha", &location).await;

    // A game holding the environment keeps the next setup waiting, so it stays active.
    let store = environments(&host);
    store
        .acquire(
            "ext-teststore-main",
            "game-1",
            mygs_runners::EnvironmentOperation::Game,
        )
        .unwrap();
    fs::write(data.join("client-missing"), "").unwrap();
    let game = sha256_hex(&format!("{STORE}:alpha"));
    let refused = || async {
        let error = launch_resolver::resolve(&host.api(), &phone(), &game)
            .await
            .unwrap_err();
        let typed = error
            .downcast_ref::<mygs_store_contract::StoreError>()
            .unwrap_or_else(|| panic!("{error:#}"));
        assert_eq!(typed.code, "client-required", "{error:#}");
        assert_eq!(
            typed.message,
            "The store's launcher is not installed on the host."
        );
    };
    refused().await;
    // The queued setup takes the finished one's place in the list.
    let deadline = Instant::now() + Duration::from_secs(20);
    let active = loop {
        let jobs = setup_jobs(&host).await;
        if let Some(job) = jobs.iter().find(|j| j["phase"]["state"] == "queued") {
            assert_eq!(jobs.len(), 1, "{jobs:?}");
            break job["id"].clone();
        }
        assert!(Instant::now() < deadline, "setup never queued: {jobs:?}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    };
    assert_ne!(active, first[0]["id"]);
    refused().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let jobs = setup_jobs(&host).await;
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0]["id"], active);
    assert_eq!(jobs[0]["phase"]["state"], "queued");

    store.release("ext-teststore-main", "game-1").unwrap();
    finished_job(&host, active.as_str().unwrap()).await;
    host.shutdown().await.unwrap();
}

/// Plan Task 6 (Ubisoft): setup is the owner's; a paired device cannot start it.
#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_cannot_start_setup() {
    let f = jobs_fixture();
    let tree = store_tree_with_environment(&f.base);
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    install_tree(&host, &tree).await;
    let first = wait_setup_jobs(&host, 1).await;
    finished_job(&host, first[0]["id"].as_str().unwrap()).await;
    let game = sha256_hex(&format!("{STORE}:alpha"));
    let (status, reply) = paired_job_request(
        &host,
        "POST",
        &format!("/mygs/v1/games/{game}/jobs/setup"),
        Value::Null,
    )
    .await;
    // A paired device reaches only a game's page, where setup is no item.
    assert_eq!((status, &reply["error"]), (404, &json!("item-unknown")));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(setup_jobs(&host).await.len(), 1);
    host.shutdown().await.unwrap();
}

async fn store_op(host: &Host, op: &str, extra: Value) -> Value {
    let mut request = json!({"type": op, "store": STORE});
    request
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    host.op(request).await
}

async fn alpha_install(host: &Host) -> Value {
    let library = store_op(host, "store.library", json!({})).await;
    library["result"]
        .as_array()
        .unwrap_or_else(|| panic!("{library}"))
        .iter()
        .find(|g| g["id"] == "alpha")
        .unwrap()["install"]
        .clone()
}

/// The running host with the test store installed from its folder and registered.
async fn store_host() -> Host {
    let f = jobs_fixture();
    let tree = store_tree(&f.base);
    let host = sockets_up(start_on(f, false, None, None)).await;
    let installed = host
        .op(json!({"type": "extensions.install_local", "path": tree,
            "confirm_runs_as_user": true}))
        .await;
    assert_eq!(installed["ok"], true, "{installed}");
    let list = host.op(json!({"type": "store.list"})).await;
    assert!(list.to_string().contains("Test Store"), "{list}");
    host
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_mid_job_leaves_the_game_not_installing() {
    let mut host = store_host().await;
    let data = host.f.inputs.extensions.join(STORE).join("data");
    let location = host.f.base.join("library");
    fs::create_dir_all(&location).unwrap();
    fs::write(data.join("mode"), "crash-mid-job").unwrap();
    let queued = store_op(
        &host,
        "store.install",
        json!({"game": "alpha", "location": location}),
    )
    .await;
    let id = queued["result"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{queued}"));
    let job = finished_job(&host, id).await;
    assert_eq!(job["phase"]["state"], "failed", "{job}");
    assert_eq!(alpha_install(&host).await, "not_installed");

    // The same job without the crash installs the game in the location MyGS gave it.
    fs::remove_file(data.join("mode")).unwrap();
    let queued = store_op(
        &host,
        "store.install",
        json!({"game": "alpha", "location": location}),
    )
    .await;
    let id = queued["result"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{queued}"));
    let job = finished_job(&host, id).await;
    assert_eq!(job["phase"]["state"], "completed", "{job}");
    assert_eq!(alpha_install(&host).await, "installed");
    assert!(location.join("alpha/run.sh").is_file());
    host.shutdown().await.unwrap();
}

/// Without a chosen location the job gets the store's games folder: the default location's
/// `<games folder>` (the id here), or the owner's own folder for this store when set.
#[tokio::test(flavor = "multi_thread")]
async fn a_store_job_without_a_location_installs_into_the_resolved_games_folder() {
    use mygs_host::host_daemon::locations::{Location, Locations};
    let mut host = store_host().await;
    fs::write(
        host.f
            .inputs
            .extensions
            .join(STORE)
            .join("data/fixture.json"),
        json!({"games": [{"id": "alpha", "title": "Alpha"}, {"id": "delta", "title": "Delta"}]})
            .to_string(),
    )
    .unwrap();
    let games = host.f.base.join("games");
    fs::create_dir_all(&games).unwrap();
    let file = mygs_library::layout::data(&host.f.inputs.data_home).join("locations.json");
    let mut locations = Locations {
        entries: vec![Location {
            path: games.clone(),
            default: true,
        }],
        ..Default::default()
    };
    locations.save(&file).unwrap();
    let queued = store_op(&host, "store.install", json!({"game": "alpha"})).await;
    let id = queued["result"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{queued}"));
    assert_eq!(finished_job(&host, id).await["phase"]["state"], "completed");
    assert!(games.join("teststore/alpha/run.sh").is_file());

    let custom = host.f.base.join("custom");
    locations.sources.insert(STORE.into(), custom.clone());
    locations.save(&file).unwrap();
    let queued = store_op(&host, "store.install", json!({"game": "delta"})).await;
    let id = queued["result"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{queued}"));
    assert_eq!(finished_job(&host, id).await["phase"]["state"], "completed");
    assert!(custom.join("delta/run.sh").is_file());
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn store_sign_in_keeps_the_token_out_of_host_files() {
    let mut host = store_host().await;
    let start = store_op(&host, "store.sign-in", json!({"input": {"input": "start"}})).await;
    assert_eq!(start["result"]["step"], "password", "{start}");
    let done = store_op(
        &host,
        "store.sign-in",
        json!({"input": {"input": "password", "username": "tester", "password": "fixture-password"}}),
    )
    .await;
    assert_eq!(done["result"]["account"]["state"], "connected", "{done}");
    let account = store_op(&host, "store.account", json!({})).await;
    assert_eq!(account["result"]["state"], "connected", "{account}");
    // The host profile and data (state files, the log) and the extension's data folder: no
    // token anywhere. The adapter's own program, which carries the fixture, is not scanned.
    fn scan(dir: &Path) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() && !path.is_symlink() {
                scan(&path);
            } else if let Ok(bytes) = fs::read(&path) {
                assert!(
                    !String::from_utf8_lossy(&bytes).contains(TOKEN),
                    "{} holds the token",
                    path.display()
                );
            }
        }
    }
    scan(&host.profile);
    scan(&host.f.inputs.data_home);
    scan(&host.f.inputs.extensions.join(STORE).join("data"));
    host.shutdown().await.unwrap();
}

async fn install(host: &Host, game: &str, location: &Path) {
    let queued = store_op(
        host,
        "store.install",
        json!({"game": game, "location": location}),
    )
    .await;
    let id = queued["result"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{queued}"));
    let job = finished_job(host, id).await;
    assert_eq!(job["phase"]["state"], "completed", "{job}");
}

/// An installed store game plays from the game location MyGS chose, not only from the
/// extension's own folder.
#[tokio::test(flavor = "multi_thread")]
async fn an_installed_store_game_launches_from_its_game_location() {
    let mut host = store_host().await;
    let location = host.f.base.join("library");
    fs::create_dir_all(&location).unwrap();
    install(&host, "alpha", &location).await;
    // Resolved for a paired device: the local route needs the desktop app as owner.
    let game = launch_resolver::resolve(
        &host.api(),
        &phone(),
        &sha256_hex(&format!("{STORE}:alpha")),
    )
    .await
    .unwrap();
    assert_eq!(
        game.executable,
        location.join("alpha/run.sh").canonicalize().unwrap()
    );
    host.shutdown().await.unwrap();
}

/// A native extension's launch resolves its plan even when an unrelated configured game folder
/// is gone; only a recomp checks every game folder before launching.
#[tokio::test(flavor = "multi_thread")]
async fn a_missing_unrelated_configured_games_folder_does_not_block_a_native_launch() {
    let mut host = store_host().await;
    let data = host.f.inputs.extensions.join(STORE).join("data");
    let location = host.f.base.join("library");
    fs::create_dir_all(&location).unwrap();
    install(&host, "alpha", &location).await;
    let missing = host.f.base.join("unplugged-alpha-copy");
    assert!(!missing.exists());
    fs::write(
        data.join("fixture.json"),
        json!({"games": [
            {"id": "alpha", "title": "Alpha", "extra_installation": missing}
        ]})
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        host.op(json!({"type": "reload-library", "wait": true}))
            .await,
        json!({"ok": true})
    );
    let game = launch_resolver::resolve(
        &host.api(),
        &phone(),
        &sha256_hex(&format!("{STORE}:alpha")),
    )
    .await
    .unwrap();
    assert_eq!(
        game.executable,
        location.join("alpha/run.sh").canonicalize().unwrap()
    );
    host.shutdown().await.unwrap();
}

const PROTON_TEST: &str =
    "extension_store::a_proton_store_game_launches_through_the_compatibility_tool";

/// A store game whose `launch.plan` asks for Proton runs through the compatibility tool MyGS
/// picks, in an environment made for it. That writes the game's settings and environment
/// under HOME, so the test runs again in a child with a HOME of its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_proton_store_game_launches_through_the_compatibility_tool() {
    use std::os::unix::fs::PermissionsExt;
    if std::env::var("MYGS_TEST_ISOLATED_CASE").ok().as_deref() != Some(PROTON_TEST) {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        fs::create_dir(&home).unwrap();
        fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
        let output = pinned_child(
            &mut std::process::Command::new(std::env::current_exe().unwrap()),
            temp.path(),
        )
        .args(["--exact", PROTON_TEST, "--nocapture", "--test-threads=1"])
        .env("MYGS_TEST_ISOLATED_CASE", PROTON_TEST)
        .env("MYGS_TEST_STORE_ADAPTER_BINARY", store_adapter())
        .env("MYGS_TEST_ADAPTER_BINARY", adapter())
        .output()
        .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let tools = home.join("tools");
    let proton = tools.join("GE-Proton10/proton");
    fs::create_dir_all(proton.parent().unwrap()).unwrap();
    fs::write(&proton, "fixture").unwrap();
    fs::write(
        proton.parent().unwrap().join("toolmanifest.vdf"),
        r#""manifest" { "compatmanager_layer_name" "proton" }"#,
    )
    .unwrap();
    chmod(&proton, "700");
    let umu = tools.join("umu-run");
    fs::write(&umu, "fixture").unwrap();
    chmod(&umu, "700");
    mygs_runners::CompatibilityConfig {
        family: "ge-proton".into(),
        version: proton.to_string_lossy().into_owned(),
        umu_executable: Some(umu.clone()),
        ..Default::default()
    }
    .save(&mygs_runners::CompatibilityConfig::root_from_home().unwrap())
    .unwrap();

    let mut host = store_host().await;
    let data = host.f.inputs.extensions.join(STORE).join("data");
    fs::write(
        data.join("fixture.json"),
        json!({"games": [{"id": "gamma", "title": "Gamma", "compat": "proton"}]}).to_string(),
    )
    .unwrap();
    let location = host.f.base.join("library");
    fs::create_dir_all(&location).unwrap();
    install(&host, "gamma", &location).await;
    let id = sha256_hex(&format!("{STORE}:gamma"));
    let game = launch_resolver::resolve(&host.api(), &phone(), &id)
        .await
        .unwrap();
    assert_eq!(game.executable, umu);
    let program = location.join("gamma/run.sh").canonicalize().unwrap();
    assert_eq!(
        game.args.first(),
        Some(&program.to_string_lossy().into_owned())
    );
    assert_eq!(
        game.env["MYGS_ENVIRONMENT_ID"],
        format!("game-{}", &id[..16])
    );
    // MyGS runs the store's Proton game itself, so Sony pads reach it through SDL.
    assert_eq!(game.env["PROTON_PREFER_SDL"], "1");
    host.shutdown().await.unwrap();
}

const REPO_TEST: &str = "extension_store::a_store_extension_repository_passes_the_store_contract";

/// A store extension from its own repository (`MYGS_STORE_EXTENSION_REPO`, for example
/// `~/projects/mygs-store-gog`): installed through `extensions.install_local`, then the store
/// contract suite over its adapter. The repository provides `scripts/test-package.sh <out>` (a
/// package tree with fake tools), `tests/fixtures/bin` (put first on PATH, for fakes of
/// programs such as curl) and `tests/fixtures/contract.json` (`{"sign_in": [SignInInput]}`).
/// No network: everything the adapter reaches is a recorded fixture. Skipped without the
/// variable.
#[tokio::test(flavor = "multi_thread")]
async fn a_store_extension_repository_passes_the_store_contract() {
    let Some(repo) = std::env::var_os("MYGS_STORE_EXTENSION_REPO").map(PathBuf::from) else {
        eprintln!("skipped: MYGS_STORE_EXTENSION_REPO is not set");
        return;
    };
    // The adapter finds its fake tools on PATH, so the case runs in a child of its own.
    if std::env::var("MYGS_TEST_ISOLATED_CASE").ok().as_deref() != Some(REPO_TEST) {
        let path = format!(
            "{}:{}",
            repo.join("tests/fixtures/bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let base = tempfile::tempdir().unwrap();
        let output = pinned_child(
            &mut std::process::Command::new(std::env::current_exe().unwrap()),
            &base.path().canonicalize().unwrap(),
        )
        .args(["--exact", REPO_TEST, "--nocapture", "--test-threads=1"])
        .env("MYGS_TEST_ISOLATED_CASE", REPO_TEST)
        .env("MYGS_TEST_STORE_ADAPTER_BINARY", store_adapter())
        .env("MYGS_TEST_ADAPTER_BINARY", adapter())
        .env("PATH", path)
        .output()
        .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    use mygs_host::host_daemon::extension_secrets::{ExtensionSecrets, MemorySecrets};
    use mygs_host::host_daemon::extension_store::{ExtensionStore, StoreTimeouts};
    use mygs_store_contract::testing::{ContractFixture, run_contract_suite};

    let f = jobs_fixture();
    let tree = f.base.join("repo-tree");
    let packaged = std::process::Command::new(repo.join("scripts/test-package.sh"))
        .arg(&tree)
        .status()
        .unwrap();
    assert!(packaged.success(), "test-package.sh failed");
    let manifest_text = fs::read_to_string(tree.join("myextension.toml")).unwrap();
    let manifest = mygs_extension::manifest::Manifest::parse(&manifest_text).unwrap();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let installed = host
        .op(json!({"type": "extensions.install_local", "path": tree,
            "confirm_runs_as_user": true}))
        .await;
    assert_eq!(installed["ok"], true, "{installed}");
    let id = manifest.id.clone();
    let list = host.op(json!({"type": "store.list"})).await;
    let entry = list["result"]["stores"]
        .as_array()
        .and_then(|stores| stores.iter().find(|s| s["identity"]["id"] == id.as_str()))
        .unwrap_or_else(|| panic!("{list}"));
    let has_accounts = entry["capabilities"]["supported"]
        .as_array()
        .unwrap_or_else(|| panic!("{entry}"))
        .contains(&json!("account"));
    let account = host.op(json!({"type": "store.account", "store": id})).await;
    // A store without the account capability answers `unsupported`, as the contract says.
    if has_accounts {
        assert_eq!(account["result"]["state"], "signed_out", "{account}");
    } else {
        assert_eq!(account["error"]["code"], "unsupported", "{account}");
    }

    let program = host
        .f
        .inputs
        .extensions
        .join(&id)
        .join(&manifest.version)
        .join(&manifest.adapter);
    let contract: Value =
        serde_json::from_slice(&fs::read(repo.join("tests/fixtures/contract.json")).unwrap())
            .unwrap();
    let base = host.f.base.join("contract");
    tokio::task::spawn_blocking(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let n = std::sync::atomic::AtomicUsize::new(0);
        run_contract_suite(&|| {
            let dir = base.join(
                n.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    .to_string(),
            );
            let data = dir.join("data");
            fs::create_dir_all(&data).unwrap();
            let spec = mygs_extension::adapter::AdapterSpec {
                program: program.clone(),
                data_dir: data,
                manifest: manifest.clone(),
            };
            let supervisor = mygs_extension::supervisor::Supervisor::new(
                spec,
                mygs_extension::supervisor::Timeouts {
                    call: Duration::from_secs(10),
                    library: Duration::from_secs(10),
                    describe: Duration::from_secs(10),
                    idle: Duration::ZERO,
                    backoff: Duration::ZERO,
                },
                std::sync::Arc::new(ExtensionSecrets::new(std::sync::Arc::new(
                    MemorySecrets::default(),
                ))),
            );
            let store = rt
                .block_on(ExtensionStore::connect(
                    &manifest.id,
                    "extension:".into(),
                    std::sync::Arc::new(supervisor),
                    StoreTimeouts::default(),
                ))
                .unwrap();
            ContractFixture {
                store: Box::new(store),
                sign_in: serde_json::from_value(contract["sign_in"].clone()).unwrap(),
                // Jobs run in the host queue under the guardian, not through
                // `Store::job_worker`; the repository's own tests run them.
                installable: None,
                launchable: None,
                location: dir.join("library"),
                import_source: None,
                move_to: None,
            }
        });
    })
    .await
    .unwrap();
    host.shutdown().await.unwrap();
}

/// A store adapter whose first starts fail is added once it answers, with no host restart.
#[tokio::test(flavor = "multi_thread")]
async fn a_store_whose_adapter_fails_its_first_hello_is_added_when_it_answers() {
    let f = jobs_fixture();
    let tree = store_tree(&f.base);
    let failing = f.base.join("adapter-fails");
    put(&f.base, "adapter-fails", b"1");
    fs::rename(tree.join("bin/adapter"), tree.join("bin/real")).unwrap();
    // The install's own adapter check passes; the starts after it fail while `failing` is
    // there.
    let checked = f.base.join("adapter-checked");
    let script = format!(
        "#!/bin/sh\nif [ -e '{checked}' ]; then [ -e '{failing}' ] && exit 1; else : > '{checked}'; fi\n\
         exec \"$(dirname \"$0\")/real\" \"$@\"\n",
        checked = checked.display(),
        failing = failing.display()
    );
    put(&tree, "bin/adapter", script.as_bytes());
    chmod(&tree.join("bin/adapter"), "755");
    let host = sockets_up(start_on(f, false, None, None)).await;
    let installed = host
        .op(json!({"type": "extensions.install_local", "path": tree,
            "confirm_runs_as_user": true}))
        .await;
    assert_eq!(installed["ok"], true, "{installed}");
    let list = host.op(json!({"type": "store.list"})).await;
    assert!(!list.to_string().contains("Test Store"), "{list}");
    fs::remove_file(&failing).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let list = host.op(json!({"type": "store.list"})).await;
        if list.to_string().contains("Test Store") {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{list}");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

/// An uninstall whose end was lost is asked about once the store of its game is there. Without
/// that store nobody knows whether the game is installed, so no answer is carried out.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_uninstall_end_waits_for_its_store() {
    let f = jobs_fixture();
    let tree = store_tree(&f.base);
    let data = mygs_library::layout::data(&f.inputs.data_home);
    let journal = data.join("uninstall-saves/journal.json");
    let game = sha256_hex(&format!("{STORE}:alpha"));
    let prefix = mygs_runners::EnvironmentStore::new(f.base.clone(), data)
        .create("game-alpha", mygs_runners::WindowsArch::Win64)
        .unwrap()
        .prefix;
    let save = "drive_c/users/steamuser/AppData/Roaming/Game/save.dat";
    put(&prefix, save, b"progress");
    mygs_host::operations::jobs::persist(
        &journal,
        &json!({"version": 1, "games": {&game: {"title": "Alpha", "store": STORE,
            "game": "alpha", "job": "gone", "environment": "game-alpha",
            "question": "no_cloud", "choice": "delete"}}}),
    )
    .unwrap();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    let entry = || {
        let journal: Value = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
        journal["games"][&game].clone()
    };
    let waiting = entry();
    assert_eq!(waiting["job"], "gone");
    assert_ne!(waiting["lost"], true, "its store is not there");
    let installed = host
        .op(json!({"type": "extensions.install_local", "path": tree,
            "confirm_runs_as_user": true}))
        .await;
    assert_eq!(installed["ok"], true, "{installed}");
    wait_for("the end is lost", async || entry()["lost"] == true).await;
    assert_eq!(entry()["choice"], Value::Null);
    wait_for("the question", async || {
        !super::asks::owner_asks(&host).await.is_empty()
    })
    .await;

    host.op(json!({"type": "extensions.set_enabled", "id": STORE, "enabled": false}))
        .await;
    let ask = super::asks::owner_asks(&host).await.remove(0);
    let reply = host
        .op(
            json!({"type": "ask.answer", "id": ask["id"], "revision": ask["revision"],
            "choice": "delete"}),
        )
        .await;
    assert_eq!(reply["ok"], false, "{reply}");
    assert_eq!(fs::read(prefix.join(save)).unwrap(), b"progress");
    assert_eq!(super::asks::owner_asks(&host).await.len(), 1);
    host.shutdown().await.unwrap();
}

/// A store extension installed from a release (a job, the way the apps install one) joins
/// the store list without a host restart.
#[tokio::test(flavor = "multi_thread")]
async fn a_store_extension_installed_from_a_release_joins_the_store_list() {
    let f = jobs_fixture();
    let gh = publish_store_release(&f.base, STORE, "1.0.0");
    let mut host = sockets_up(start_full(
        f,
        false,
        None,
        None,
        timing(),
        fixture_installer_config(gh),
    ))
    .await;
    let started = host
        .agreed_op(
            json!({"type": "extensions.install_release", "url": "https://github.com/o/r",
            "tag": "v1.0.0", "confirm_runs_as_user": true}),
        )
        .await;
    let job = finished_job(&host, started["job_id"].as_str().unwrap()).await;
    assert_eq!(job["phase"]["state"], "completed", "{job}");
    let list = host.op(json!({"type": "store.list"})).await;
    assert!(list.to_string().contains("Test Store"), "{list}");
    host.shutdown().await.unwrap();
}

/// Local play through a fake compositor that runs the game's command itself.
fn local_compositor(host: &Host) {
    let compositor = host.f.base.join("local-compositor");
    fs::write(
        &compositor,
        b"#!/bin/sh\nwhile [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n",
    )
    .unwrap();
    chmod(&compositor, "755");
    fs::create_dir_all(host.native()).unwrap();
    let config = mygs_host::HostConfig {
        compositor_binary: compositor,
        ..Default::default()
    };
    let path = host.native().join("host.json");
    fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    chmod(&path, "600");
}

async fn wait_for(what: &str, mut done: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done().await {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Plan Task 7 (Ubisoft): the extension page's launch button opens the store's launcher as a
/// session, through normal admission; it is no game, and the library reloads after it.
#[tokio::test(flavor = "multi_thread")]
async fn the_extension_page_launch_button_opens_a_session() {
    let mut host = store_host().await;
    let data = host.f.inputs.extensions.join(STORE).join("data");
    let launcher = mygs_host::host_library::launcher_game_id(STORE);
    let page = host
        .op(json!({"type": "page.get", "extension": STORE}))
        .await;
    assert_eq!(page["page"]["launcher_game"], launcher.as_str(), "{page}");
    // The launcher button belongs to the extension page only, not the store page.
    let store_page = host.op(json!({"type": "page.get", "store": STORE})).await;
    assert!(store_page["page"].is_object(), "{store_page}");
    assert!(
        !store_page.to_string().contains("Open Test Store"),
        "{store_page}"
    );

    let refused = host
        .op(json!({"type": "start-local-game", "game": launcher, "launch_action": "nope"}))
        .await;
    assert_eq!(refused["ok"], false, "{refused}");
    assert_eq!(
        refused["error"]["code"], "invalid-launch-action",
        "{refused}"
    );

    local_compositor(&host);
    // The launch runs only the test adapter's `--launcher`, which waits to be stopped.
    fs::remove_file(host.f.base.join("deny-fixture-launch")).unwrap();
    let started = host
        .op(json!({"type": "start-local-game", "game": launcher, "launch_action": "open"}))
        .await;
    assert_eq!(started, json!({"ok": true, "game": launcher}));
    let plan: Value =
        serde_json::from_str(&fs::read_to_string(data.join("launch-plan.json")).unwrap()).unwrap();
    assert_eq!(
        (&plan["game"], &plan["variant"]),
        (&json!(""), &json!("open"))
    );
    let status = host.op(json!({"type": "status"})).await;
    assert_eq!(status["local_game_running"], true, "{status}");
    assert_eq!(status["local_game_title"], "Test", "{status}");

    // While it runs, it holds the host like any game.
    let beta = sha256_hex(&format!("{STORE}:beta"));
    let busy = host
        .op(json!({"type": "start-local-game", "game": beta}))
        .await;
    assert_eq!(busy["error"]["code"], "host-busy", "{busy}");

    let (_, _, body) = host
        .api_call(json!({"method": "GET", "path": "/mygs/v1/library"}))
        .await;
    assert!(!String::from_utf8_lossy(&body).contains(&launcher));
    tokio::time::sleep(Duration::from_millis(2500)).await;

    let calls = || {
        fs::read_to_string(data.join("library-calls"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    let before = calls();
    assert_eq!(
        host.op(json!({"type": "stop-game"})).await,
        json!({"ok": true})
    );
    wait_for(
        "the library was not read again after the session",
        async || calls() > before,
    )
    .await;
    let record = fs::read_to_string(
        mygs_library::layout::data(&host.f.inputs.data_home).join("play-record.json"),
    )
    .unwrap_or_default();
    assert!(!record.contains(&launcher), "{record}");
    host.shutdown().await.unwrap();
}

/// A paired device opens the launcher through its stream session only when the button is
/// `remote`.
#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_opens_the_launcher_only_when_remote() {
    let mut host = store_host().await;
    let launcher = mygs_host::host_library::launcher_game_id(STORE);
    let game = launch_resolver::resolve_planned(
        &host.api(),
        &phone(),
        &launcher,
        None,
        None,
        Some("open"),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(game.args, ["--launcher"]);
    host.shutdown().await.unwrap();

    let f = jobs_fixture();
    let tree = store_tree(&f.base);
    // Before the install: the page is described and cached as it ends.
    let data = f.inputs.extensions.join(STORE).join("data");
    put(&data, "launcher-local", b"");
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    let mut host = sockets_up(start_on(f, false, None, None)).await;
    install_tree(&host, &tree).await;
    let (status, _, body) = host
        .api_call(
            json!({"method": "POST", "path": "/mygs/internal/resolve-launch",
            "body": {"game": launcher, "launch_action": "open"},
            "client": {"id": phone().id, "name": "Phone"}}),
        )
        .await;
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!((status, body), (403, json!({"error": "owner-only"})));
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disabled_extensions_launcher_is_refused() {
    let mut host = store_host().await;
    let launcher = mygs_host::host_library::launcher_game_id(STORE);
    let disabled = host
        .op(json!({"type": "extensions.set_enabled", "id": STORE, "enabled": false}))
        .await;
    assert_eq!(disabled["ok"], true, "{disabled}");
    let refused = host
        .op(json!({"type": "start-local-game", "game": launcher, "launch_action": "open"}))
        .await;
    assert_eq!(refused["error"], "extension-disabled", "{refused}");
    host.shutdown().await.unwrap();
}

/// A paired device uninstalls an installed store copy through `/mygs/v1/jobs/uninstall`.
/// A copy that is not installed, a running game, unknown keys and a store the host
/// does not have are refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_uninstalls_through_the_job_route() {
    let f = jobs_fixture();
    let tree = store_tree(&f.base);
    let port = free_udp_port();
    let mut host = sockets_up(start_on(f, true, Some(prefs_with_port(port)), None)).await;
    host.wait_state("Ready", Duration::from_secs(20)).await;
    install_tree(&host, &tree).await;
    let call = async |host: &Host, body: Value| {
        let request = json!({"method": "POST", "path": "/mygs/v1/jobs/uninstall", "body": body,
            "client": {"id": PHONE, "name": "Phone"}});
        let (status, _, reply) = host.api_call(request).await;
        (status, serde_json::from_slice::<Value>(&reply).unwrap())
    };
    for body in [
        json!({"store": STORE, "id": "beta", "extra": 1}),
        json!({"store": STORE, "id": "beta", "location": "/games"}),
        json!({"store": "nostore", "id": "beta"}),
        json!({"store": STORE}),
        json!({"store": STORE, "id": "b eta"}),
    ] {
        assert_eq!(call(&host, body.clone()).await.0, 400, "{body}");
    }
    let (status, reply) = call(&host, json!({"store": STORE, "id": "alpha"})).await;
    assert_eq!(
        (status, &reply["error"]),
        (409, &json!("not-installed")),
        "{reply}"
    );

    let location = host.f.base.join("library");
    fs::create_dir_all(&location).unwrap();
    install(&host, "alpha", &location).await;

    // The game runs on this host: refused, and nothing is queued.
    fs::write(
        host.profile.join("stub-running"),
        sha256_hex(&format!("{STORE}:alpha")),
    )
    .unwrap();
    wait_for("the stub reports the game", async || {
        host.op(json!({"type": "status"})).await["stream_game_running"] == true
    })
    .await;
    let (status, reply) = call(&host, json!({"store": STORE, "id": "alpha"})).await;
    assert_eq!(
        (status, &reply["error"]),
        (409, &json!("game-running")),
        "{reply}"
    );
    let jobs = host.op(json!({"type": "jobs.list"})).await;
    assert!(
        jobs["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|job| job["kind"] != "uninstall"),
        "{jobs}"
    );

    // Once it closed, the copy is uninstalled through a job, and the reply is its id.
    fs::remove_file(host.profile.join("stub-running")).unwrap();
    wait_for("the stub reports no game", async || {
        host.op(json!({"type": "status"})).await["stream_game_running"] == false
    })
    .await;
    let (status, reply) = call(&host, json!({"store": STORE, "id": "alpha"})).await;
    assert_eq!(status, 200, "{reply}");
    assert_eq!(
        reply.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["id"]
    );
    // The job is the owner's uninstall of this copy (the fixture adapter cannot run an
    // uninstall without a location, so only the queued job is checked).
    let jobs = host.op(json!({"type": "jobs.list"})).await;
    let job = jobs["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|job| job["id"] == reply["id"])
        .unwrap_or_else(|| panic!("{jobs}"));
    assert_eq!(
        (&job["kind"], &job["game_id"]),
        (&json!("uninstall"), &json!(format!("{STORE}:alpha")))
    );
    host.shutdown().await.unwrap();
}
