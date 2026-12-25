//! GOG through the store contract: the shared suite and the adapter's behaviour, on a fake
//! gogdl, an in-memory vault, GOG replies in memory and a temporary data folder. No network,
//! account, keyring or game.
#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_store_contract::testing::{
    ContractFixture, RecordedProgress, StopSwitch, run_contract_suite,
};
use mygs_store_contract::*;
use mygs_store_gog::{GogConfig, GogStore, Vault, Web};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod finished;
mod uninstall;

const FIRST: &str = "1000000001";
const SECOND: &str = "1000000002";
const FINISH: &str = "https://embed.gog.com/on_login_success?origin=client&code=fixture-code";

fn fixture_file(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

/// GOG's replies from the fixtures; counts every request.
#[derive(Default)]
struct FakeWeb {
    calls: AtomicUsize,
    /// GOG's public build and file lists by address; any other one is answered with 404.
    lists: Mutex<HashMap<String, Value>>,
    offline: std::sync::atomic::AtomicBool,
}

impl Web for FakeWeb {
    fn get(&self, url: &str, bearer: Option<&str>, _: u32) -> Result<(u16, Value), String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if url.starts_with(uninstall::SYSTEM) || url.starts_with(uninstall::CDN) {
            assert!(bearer.is_none(), "a token went to a public list");
            if self.offline.load(Ordering::SeqCst) {
                return Err("no route to host".into());
            }
            let list = self.lists.lock().unwrap().get(url).cloned();
            return Ok(list.map_or((404, Value::Null), |list| (200, list)));
        }
        let reply = |name: &str| Ok((200, fixture_file(name)));
        let refused = Ok((400, json!({"error": "invalid_grant"})));
        if url.starts_with("https://auth.gog.com/token?") {
            assert!(bearer.is_none());
            let good = url.ends_with("code=fixture-code&redirect_uri=https%3A%2F%2Fembed.gog.com%2Fon_login_success%3Forigin%3Dclient")
                || url.contains("refresh_token=fixture-refresh");
            return if good { reply("token.json") } else { refused };
        }
        if let Some(id) = url.strip_prefix("https://api.gog.com/v2/games/") {
            assert!(bearer.is_none(), "a token went to the public API");
            return match id {
                FIRST | SECOND => reply(&format!("games-{id}.json")),
                _ => Ok((404, Value::Null)),
            };
        }
        if bearer != Some("fixture-access") {
            return Ok((401, Value::Null));
        }
        match url {
            "https://embed.gog.com/userData.json" => reply("userData.json"),
            "https://embed.gog.com/account/getFilteredProducts?mediaType=1&page=1" => {
                reply("products-1.json")
            }
            "https://embed.gog.com/account/getFilteredProducts?mediaType=1&page=2" => {
                reply("products-2.json")
            }
            _ => Err(format!("no fixture for {url}")),
        }
    }
}

/// The Secret Service in memory; counts every call.
#[derive(Default)]
struct Memory {
    items: Mutex<HashMap<String, String>>,
    calls: AtomicUsize,
    locked: std::sync::atomic::AtomicBool,
}

impl Vault for Memory {
    fn get(&self, account: &str) -> anyhow::Result<Option<String>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.items.lock().unwrap().get(account).cloned())
    }
    fn put(&self, account: &str, secret: &str) -> anyhow::Result<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.items
            .lock()
            .unwrap()
            .insert(account.into(), secret.into());
        Ok(())
    }
    fn remove(&self, account: &str) -> anyhow::Result<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.items.lock().unwrap().remove(account);
        Ok(())
    }
    fn remove_all(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.locked.load(Ordering::SeqCst), "locked");
        self.items.lock().unwrap().clear();
        Ok(())
    }
}

struct Fixture {
    dir: PathBuf,
    store: GogStore,
    web: Arc<FakeWeb>,
    vault: Arc<Memory>,
}

impl Fixture {
    fn data(&self) -> PathBuf {
        self.dir.join("data")
    }
    fn bin(&self) -> PathBuf {
        self.dir.join("bin")
    }
    fn gogdl_calls(&self) -> String {
        fs::read_to_string(self.bin().join("calls.log")).unwrap_or_default()
    }
    fn mark(&self, name: &str) {
        fs::write(self.bin().join(name), "").unwrap();
    }
    fn sign_in(&self) {
        self.store.sign_in_step(SignInInput::Start).unwrap();
        let done = self.store.sign_in_step(web_page()).unwrap();
        assert!(matches!(done, SignInStep::Done { .. }));
    }
}

fn web_page() -> SignInInput {
    serde_json::from_value(json!({"input": "web_page", "finish_url": FINISH})).unwrap()
}

/// A fresh data folder under `parent`: SECOND installed (Windows), and with `synced` the
/// owned games cached as a past sync left them.
fn fixture(parent: &Path, synced: bool) -> Fixture {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = parent.join(format!("f{}", NEXT.fetch_add(1, Ordering::SeqCst)));
    let data = dir.join("data");
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let gogdl = bin.join("gogdl");
    // Written by a process of its own: a parallel test's fork could inherit a writable file of
    // this one, and running it would fail with ETXTBSY.
    let written = std::process::Command::new("install")
        .args(["-m", "700"])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/gogdl"))
        .arg(&gogdl)
        .status()
        .unwrap();
    assert!(written.success());
    let game = dir.join("games/Second Fixture");
    fs::create_dir_all(game.join("bin")).unwrap();
    fs::write(game.join("bin/game.exe"), "").unwrap();
    fs::write(
        game.join(format!("goggame-{SECOND}.info")),
        json!({"gameId": SECOND, "playTasks": [{"isPrimary": true, "type": "FileTask",
            "path": "bin\\game.exe", "workingDir": "bin", "arguments": "-windowed"}]})
        .to_string(),
    )
    .unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::write(
        data.join("installed.json"),
        json!({"version": 1, "games": {SECOND: {"path": game, "platform": "windows",
            "lang": "en-US", "build": "1", "title": "Second Fixture", "bytes": 4}}})
        .to_string(),
    )
    .unwrap();
    if synced {
        fs::write(
            data.join("library.json"),
            json!({"version": 1, "synced_at": 1, "games": [
                {"id": FIRST, "title": "First Fixture", "linux": true, "windows": true},
                {"id": SECOND, "title": "Second Fixture", "windows": true}]})
            .to_string(),
        )
        .unwrap();
    }
    let web = Arc::new(FakeWeb::default());
    uninstall::serve_fixture_build(&web);
    let vault = Arc::new(Memory::default());
    let store = GogStore::new(
        GogConfig {
            data_dir: data,
            gogdl,
        },
        vault.clone(),
        web.clone(),
    );
    Fixture {
        dir,
        store,
        web,
        vault,
    }
}

#[test]
fn gog_passes_the_store_contract() {
    let parent = tempfile::tempdir().unwrap();
    run_contract_suite(&|| {
        let f = fixture(parent.path(), true);
        let import = f.dir.join("import/First Fixture");
        fs::create_dir_all(&import).unwrap();
        fs::write(
            import.join(format!("goggame-{FIRST}.info")),
            json!({"gameId": FIRST}).to_string(),
        )
        .unwrap();
        ContractFixture {
            sign_in: vec![web_page()],
            installable: Some(FIRST.into()),
            launchable: Some(SECOND.into()),
            location: f.dir.join("library"),
            import_source: Some(import),
            move_to: Some(f.dir.join("library2")),
            store: Box::new(f.store),
        }
    });
}

/// Signed out, nothing starts. The account and library come from files alone, and the
/// library holds the installed game only.
#[test]
fn signed_out_starts_nothing_and_lists_installed_games_only() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path(), false);
    assert_eq!(f.store.account().unwrap().state, AccountState::SignedOut);
    let ids = |store: &GogStore| -> Vec<String> {
        store.library().unwrap().into_iter().map(|g| g.id).collect()
    };
    assert_eq!(ids(&f.store), [SECOND]);
    f.store.sync().unwrap();
    let launch = LaunchRequest {
        game: SECOND.into(),
        route: mygs_store_gog::ROUTE.into(),
        offline: false,
        runtime_retry: None,
    };
    assert!(f.store.readiness(&launch).unwrap().ready());
    let recipe = f.store.recipe(&launch).unwrap();
    assert_eq!(recipe.compatibility_tool.as_deref(), Some("proton"));
    assert!(recipe.executable.ends_with("bin/game.exe"));
    assert!(recipe.arguments.contains("-windowed"));
    assert_eq!(f.web.calls.load(Ordering::SeqCst), 0, "no GOG request");
    assert_eq!(f.vault.calls.load(Ordering::SeqCst), 0, "no keyring call");
    assert_eq!(f.gogdl_calls(), "", "no gogdl");

    // After a sign-in and sync the owned games show; a sign-out takes them away again.
    f.sign_in();
    f.store.sync().unwrap();
    let synced = f.store.library().unwrap();
    assert_eq!(synced.len(), 2, "the Mac-only game is left out");
    let first = synced.iter().find(|g| g.id == FIRST).unwrap();
    assert!(first.artwork.cover.as_deref().unwrap().ends_with("box.jpg"));
    assert_eq!(first.ids[0].value, FIRST);
    f.store.sign_out().unwrap();
    assert!(f.vault.items.lock().unwrap().is_empty());
    assert_eq!(ids(&f.store), [SECOND]);
}

#[test]
fn signing_out_with_a_damaged_account_file_clears_the_keyring_first() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path(), true);
    f.sign_in();
    let file = f.data().join("account.json");
    fs::write(&file, "{\"account\":").unwrap();
    f.vault.locked.store(true, Ordering::SeqCst);
    assert!(f.store.sign_out().is_err());
    assert!(file.exists() && f.vault.items.lock().unwrap().len() == 1);
    f.vault.locked.store(false, Ordering::SeqCst);
    f.store.sign_out().unwrap();
    assert!(!file.exists() && f.vault.items.lock().unwrap().is_empty());
}

fn job(game: &str, action: JobAction, payload: Value, cancelled: bool) -> JobInput {
    JobInput {
        id: "job".into(),
        game: game.into(),
        action,
        payload,
        progress: JobProgress::default(),
        cancelled,
        keep_data: false,
    }
}

fn run(
    f: &Fixture,
    input: &JobInput,
    stop: &StopSwitch,
) -> (StoreResult<JobOutcome>, Vec<JobProgress>) {
    let progress = RecordedProgress::default();
    let worker = f.store.job_worker(input.action).unwrap();
    let result = worker.run(input, &progress, stop);
    (result, progress.0.into_inner().unwrap())
}

fn state(f: &Fixture, game: &str) -> InstallState {
    f.store
        .library()
        .unwrap()
        .into_iter()
        .find(|g| g.id == game)
        .unwrap()
        .install
}

/// Queued jobs of the extension keep their payload, `{"location", "store"}`, and run.
#[test]
fn the_extensions_queued_jobs_still_run() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path(), true);
    f.sign_in();
    let library = f.dir.join("library");
    let old = json!({"location": library, "store": {"title": "First Fixture",
        "platform": "windows", "folder": "First Fixture", "lang": "en-US", "bytes": 2097152,
        "build": "56321497218372158"}});
    // The crate's own plan has the same shape.
    let plan = f
        .store
        .plan_install(&InstallRequest {
            game: FIRST.into(),
            action: JobAction::Download,
            location: Some(library.clone()),
            languages: vec![],
            platform: Some(Platform::Windows),
            source: None,
        })
        .unwrap();
    assert_eq!(plan.payload, old);
    let (result, _) = run(
        &f,
        &job(FIRST, JobAction::Download, old, false),
        &StopSwitch::default(),
    );
    assert!(matches!(result, Ok(JobOutcome::Completed(_))));
    assert_eq!(state(&f, FIRST), InstallState::Installed);
    let uninstall = json!({"location": null, "store": {"title": "First Fixture"}});
    let (result, _) = run(
        &f,
        &job(FIRST, JobAction::Uninstall, uninstall, false),
        &StopSwitch::default(),
    );
    assert!(matches!(result, Ok(JobOutcome::Completed(_))));
    assert!(!library.join("First Fixture").exists());

    let source = f.dir.join("import/First Fixture");
    fs::create_dir_all(&source).unwrap();
    fs::write(
        source.join(format!("goggame-{FIRST}.info")),
        json!({"gameId": FIRST}).to_string(),
    )
    .unwrap();
    let import = json!({"location": null, "store": {"title": "First Fixture", "source": source}});
    let (result, _) = run(
        &f,
        &job(FIRST, JobAction::Import, import, false),
        &StopSwitch::default(),
    );
    assert!(matches!(result, Ok(JobOutcome::Completed(_))));
    assert_eq!(state(&f, FIRST), InstallState::Installed);

    let foreign = json!({"appId": "620"});
    let (result, _) = run(
        &f,
        &job(FIRST, JobAction::Verify, foreign, false),
        &StopSwitch::default(),
    );
    assert_eq!(result.unwrap_err().code, codes::JOB_MISMATCH);
}

fn download_payload(f: &Fixture) -> Value {
    plan_download(f).unwrap().payload
}

fn plan_download(f: &Fixture) -> StoreResult<InstallPlan> {
    f.store.plan_install(&InstallRequest {
        game: FIRST.into(),
        action: JobAction::Download,
        location: Some(f.dir.join("library")),
        languages: vec![],
        platform: None,
        source: None,
    })
}

#[test]
fn a_download_reports_gogdl_progress_and_keeps_a_refreshed_token() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path(), true);
    f.sign_in();
    f.mark("rotate");
    let payload = download_payload(&f);
    let (result, reported) = run(
        &f,
        &job(FIRST, JobAction::Download, payload, false),
        &StopSwitch::default(),
    );
    assert!(matches!(result, Ok(JobOutcome::Completed(_))));
    let fractions: Vec<_> = reported.iter().filter_map(|p| p.fraction).collect();
    assert_eq!(fractions, [0.0, 0.25, 1.0]);
    assert_eq!(reported.last().unwrap().total, Some(2097152));
    assert_eq!(reported.last().unwrap().done, Some(2097152));
    let game = f
        .store
        .library()
        .unwrap()
        .into_iter()
        .find(|g| g.id == FIRST)
        .unwrap();
    assert_eq!(game.platform, Platform::Linux);
    assert_eq!(game.owner, Some(InstallOwner::Mygs));
    assert!(f.gogdl_calls().contains("--lang en-US"));
    // job.finished: the token gogdl refreshed is the one kept.
    let kept: Vec<_> = f.vault.items.lock().unwrap().values().cloned().collect();
    assert_eq!(kept, ["fixture-refresh-2"]);
    // No token is left in any file.
    for path in walk(&f.data())
        .into_iter()
        .chain(walk(&f.dir.join("library")))
    {
        let text = fs::read(&path).unwrap();
        assert!(
            !String::from_utf8_lossy(&text).contains("fixture-refresh"),
            "{path:?}"
        );
    }
}

/// gogdl keeps its manifests in the store's own folder, never Heroic's `~/.config`. One left
/// for a game that is not installed (an earlier install) made gogdl find "Nothing to do".
#[test]
fn gogdl_has_its_own_config_and_a_stale_manifest_does_not_skip_a_download() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path(), true);
    f.sign_in();
    let config = f.data().join("gogdl-config");
    let manifest = config.join("heroic_gogdl/manifests").join(FIRST);
    fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    fs::write(&manifest, r#"{"version": 2, "stale": true}"#).unwrap();
    let payload = download_payload(&f);
    let (result, _) = run(
        &f,
        &job(FIRST, JobAction::Download, payload, false),
        &StopSwitch::default(),
    );
    assert!(matches!(result, Ok(JobOutcome::Completed(_))), "{result:?}");
    assert_eq!(state(&f, FIRST), InstallState::Installed);
    assert!(f.dir.join("library/First Fixture").is_dir());
    let written = fs::read_to_string(f.dir.join("library/First Fixture/.gogdl-linux-manifest"));
    assert!(written.unwrap().contains("start.sh"));
    assert!(!manifest.exists(), "the stale one is gone");
    let used = fs::read_to_string(f.bin().join("config.log")).unwrap();
    assert!(used.lines().count() >= 1);
    assert!(used.lines().all(|l| Path::new(l) == config), "{used}");
    assert_eq!(
        fs::metadata(&config).unwrap().permissions().mode() & 0o777,
        0o700
    );

    let uninstall = json!({"location": null, "store": {"title": "First Fixture"}});
    let (result, _) = run(
        &f,
        &job(FIRST, JobAction::Uninstall, uninstall, false),
        &StopSwitch::default(),
    );
    assert!(matches!(result, Ok(JobOutcome::Completed(_))));
    assert!(!manifest.exists(), "uninstall leaves gogdl's manifest");
}

#[test]
fn a_stopped_download_ends_gogdl_and_its_workers_and_cancel_removes_it() {
    stopped_download(true);
    stopped_download(false);
}

fn stopped_download(brought_a_file: bool) {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path(), true);
    fs::create_dir(f.bin().join("full")).unwrap();
    if brought_a_file {
        f.mark("full/part");
    }
    f.sign_in();
    f.mark("slow");
    let payload = download_payload(&f);
    let stop = Arc::new(StopSwitch::default());
    let flip = stop.clone();
    let pid_file = f.bin().join("worker.pid");
    let waiter = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !pid_file.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        flip.0.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let (result, reported) = run(
        &f,
        &job(FIRST, JobAction::Download, payload.clone(), false),
        &stop,
    );
    waiter.join().unwrap();
    assert!(matches!(result, Ok(JobOutcome::Stopped)));
    assert!(started.elapsed() < Duration::from_secs(15));
    assert!(reported.iter().any(|p| p.fraction == Some(0.1)));
    let worker = fs::read_to_string(f.bin().join("worker.pid")).unwrap();
    let alive = Path::new("/proc").join(worker.trim());
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!alive.exists(), "gogdl's worker outlived the stop");
    assert_eq!(state(&f, FIRST), InstallState::NotInstalled);
    let folder = f.dir.join("library/First Fixture");
    let marker = f.data().join("partial").join(FIRST);
    // Kept for a resume only with something in it.
    assert_eq!(
        (folder.exists(), marker.exists()),
        (brought_a_file, brought_a_file)
    );

    let (result, _) = run(
        &f,
        &job(FIRST, JobAction::Download, payload, true),
        &StopSwitch::default(),
    );
    assert!(matches!(result, Ok(JobOutcome::Completed(_))));
    assert!(!folder.exists());
    assert!(!marker.exists());
}

#[test]
fn a_failed_download_is_a_temporary_error_and_installs_nothing() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path(), true);
    f.sign_in();
    f.mark("fail");
    let payload = download_payload(&f);
    let (result, _) = run(
        &f,
        &job(FIRST, JobAction::Download, payload, false),
        &StopSwitch::default(),
    );
    let error = result.unwrap_err();
    assert_eq!(
        (error.category, error.code.as_str()),
        (ErrorCategory::Temporary, codes::CONNECTION_REQUIRED)
    );
    assert!(error.detail.contains("Connection reset"));
    assert_eq!(state(&f, FIRST), InstallState::NotInstalled);
}

#[test]
fn a_refused_session_asks_for_sign_in_again() {
    let parent = tempfile::tempdir().unwrap();
    let f = fixture(parent.path(), true);
    f.sign_in();
    // A host restart: the session in memory is gone and the kept token is refused.
    let account = f.vault.items.lock().unwrap().keys().next().unwrap().clone();
    f.vault
        .items
        .lock()
        .unwrap()
        .insert(account, "revoked".into());
    let store = GogStore::new(
        GogConfig {
            data_dir: f.data(),
            gogdl: f.bin().join("gogdl"),
        },
        f.vault.clone(),
        f.web.clone(),
    );
    let refused = store.sync().unwrap_err();
    assert_eq!(refused.code, codes::SIGNIN_REQUIRED);
    assert_eq!(store.account().unwrap().state, AccountState::Expired);
    // An expired account can sign in again.
    store.sign_in_step(SignInInput::Start).unwrap();
    store.sign_in_step(web_page()).unwrap();
    assert_eq!(store.account().unwrap().state, AccountState::Connected);
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let meta = fs::symlink_metadata(entry.path()).unwrap();
        if meta.is_dir() {
            out.extend(walk(&entry.path()));
        } else if meta.is_file() {
            out.push(entry.path());
        }
    }
    out
}
