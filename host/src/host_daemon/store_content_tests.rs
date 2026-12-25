use super::*;
use crate::operations::transfers::SystemClock;
use std::os::unix::fs::PermissionsExt;

/// GOG and Amazon (always added) over a temporary folder, with a job registry and no
/// workers, so queued jobs stay queued.
fn added(dir: &Path) -> Added {
    let stores =
        super::super::store_registry::tests::gog_and_amazon(&dir.join("data"), &dir.join("ran"));
    let jobs = Arc::new(
        Registry::open(dir.join("jobs"), Default::default(), Arc::new(SystemClock)).unwrap(),
    );
    Added::new(Arc::new(stores), jobs, dir)
}

fn stored(added: &Added) -> Value {
    serde_json::from_slice(&std::fs::read(&added.state).unwrap()).unwrap()
}

fn write_state(added: &Added, text: &[u8]) {
    std::fs::create_dir_all(added.state.parent().unwrap()).unwrap();
    std::fs::write(&added.state, text).unwrap();
}

#[test]
fn a_fresh_install_adds_the_core_stores() {
    let dir = tempfile::tempdir().unwrap();
    let added = added(dir.path());
    added.load(&dir.path().join("environments"));
    assert!(added.stores.is_added("gog") && added.stores.is_added("amazon"));
    let ids: Vec<String> = added.stores.ids().iter().map(|id| id.to_string()).collect();
    assert_eq!(ids, ["gog", "amazon"]);
    assert_eq!(
        stored(&added),
        json!({"version": 1, "added": ["amazon", "gog"]})
    );
    let mode = std::fs::metadata(&added.state)
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(!dir.path().join("ran").exists());
}

/// GOG and Amazon are added whatever an older file says (studybook's
/// `["amazon","epic","steam"]` lacks GOG).
#[test]
fn the_core_stores_are_added_whatever_the_file_says() {
    let dir = tempfile::tempdir().unwrap();
    let added = added(dir.path());
    write_state(
        &added,
        br#"{"version":1,"added":["amazon","epic","steam"]}"#,
    );
    added.load(&dir.path().join("environments"));
    assert!(added.stores.is_added("gog") && added.stores.is_added("amazon"));
    let available = added.available().unwrap();
    let listed: Vec<_> = available["stores"]
        .as_array()
        .unwrap()
        .iter()
        .map(|store| (store["id"].as_str().unwrap(), store["added"] == true))
        .collect();
    assert_eq!(listed, [("gog", true), ("amazon", true)]);
}

/// An older `stores.json` that added Ubisoft, EA or Rockstar loses them once, its
/// other stores kept; the launcher environments stay on disk and a second start changes
/// nothing.
#[test]
fn removed_launcher_stores_leave_the_added_stores_once() {
    let dir = tempfile::tempdir().unwrap();
    let added = added(dir.path());
    let environments = dir.path().join("environments");
    let connect = environments.join("ext-ubisoft-connect/drive_c");
    std::fs::create_dir_all(&connect).unwrap();
    write_state(
        &added,
        br#"{"version":1,"added":["amazon","ea","epic","gog","rockstar","steam","ubisoft"]}"#,
    );
    added.load(&environments);
    let after = json!({"version": 1, "added": ["amazon", "epic", "gog", "steam"]});
    assert_eq!(stored(&added), after);
    assert!(connect.exists(), "the launcher environment is the owner's");
    let ids: Vec<String> = added.stores.ids().iter().map(|id| id.to_string()).collect();
    assert_eq!(ids, ["gog", "amazon"]);
    let listed = added.available().unwrap();
    assert_eq!(listed["stores"].as_array().unwrap().len(), 2);
    added.load(&environments);
    assert_eq!(stored(&added), after);
}

#[test]
fn an_unreadable_file_keeps_every_store() {
    let dir = tempfile::tempdir().unwrap();
    let added = added(dir.path());
    write_state(&added, br#"{"version":9,"added":[]}"#);
    added.load(&dir.path().join("environments"));
    assert!(["gog", "amazon"].iter().all(|id| added.stores.is_added(id)));
    // The file is the source: an unknown version is left as it was.
    assert_eq!(stored(&added), json!({"version": 9, "added": []}));
}

#[test]
fn ready_content_queues_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let added = added(dir.path());
    added.load(&dir.path().join("environments"));
    let content = added.content.join("amazon");
    std::fs::create_dir_all(&content).unwrap();
    std::fs::write(content.join("nile"), b"tool").unwrap();
    assert_eq!(added.queue_content("amazon", Reason::SignIn).unwrap(), None);
    assert_eq!(added.available().unwrap()["stores"][1]["content"], "ready");
    let job = added
        .queue_content("gog", Reason::SignIn)
        .unwrap()
        .expect("gogdl queued");
    assert_eq!(added.available().unwrap()["stores"][0]["job"], json!(job));
    assert_eq!(
        added.available().unwrap()["stores"][0]["content"],
        "downloading"
    );
    // A second ask follows the same job.
    assert_eq!(
        added.queue_content("gog", Reason::GameSetup).unwrap(),
        Some(job)
    );
    // Only a built-in store has a support step.
    assert!(added.setup_step("ubisoft", None, Reason::SignIn).is_err());
}

/// Host start downloads nothing. A support job without a reason, left by an older
/// build's start, is cancelled; one the owner asked for is kept. an unfinished support
/// job of a removed launcher store is cancelled too, reason or not.
#[tokio::test(flavor = "multi_thread")]
async fn host_start_downloads_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let added = added(dir.path());
    added.load(&dir.path().join("environments"));
    let submit = |store: &str, payload: Value| {
        added
            .jobs
            .submit(JobKind::ToolInstall, store, None, None, None, payload)
            .unwrap()
            .id
    };
    let old_tools = submit("gog", json!({}));
    let old_launcher = submit("ubisoft", json!({}));
    let asked_launcher = submit("ea", json!({ REASON: "add-store" }));
    let asked = submit("amazon", json!({ REASON: "sign-in", SIGN_IN: true }));
    added.cancel_unasked().await;
    for old in [&old_tools, &old_launcher, &asked_launcher] {
        assert_eq!(added.jobs.get(old).unwrap().phase, JobPhase::Cancelled);
    }
    let unfinished: Vec<String> = added
        .jobs
        .list()
        .into_iter()
        .filter(|job| !job.phase.finished())
        .map(|job| job.id)
        .collect();
    assert_eq!(unfinished, [asked]);
    // Idempotent: a second start finds nothing more to do.
    added.cancel_unasked().await;
    assert_eq!(
        added.jobs.get(&old_launcher).unwrap().phase,
        JobPhase::Cancelled
    );
}

/// Each queued support job says why.
#[test]
fn a_support_job_carries_its_reason() {
    let dir = tempfile::tempdir().unwrap();
    let added = added(dir.path());
    added.load(&dir.path().join("environments"));
    let job = added.queue_content("gog", Reason::SignIn).unwrap().unwrap();
    assert_eq!(
        added.jobs.get(&job).unwrap().payload,
        json!({ REASON: "sign-in", SIGN_IN: true })
    );
    let job = added
        .queue_content("amazon", Reason::GameSetup)
        .unwrap()
        .unwrap();
    assert_eq!(
        added.jobs.get(&job).unwrap().payload,
        json!({ REASON: "game-setup", SIGN_IN: true })
    );
}

/// Fails like curl does when the network is down.
struct Offline;
impl Fetch for Offline {
    fn bytes(&self, _: &str, _: u64) -> Result<Vec<u8>> {
        unreachable!()
    }
    fn file(&self, _: &str, _: &Path, _: u64) -> Result<()> {
        anyhow::bail!("curl: (6) Could not resolve host")
    }
}

/// The download the owner accepted at sign-in ends Failed on a network error or a
/// checksum mismatch (never retrying or waiting on the owner), so the sign-in step stops.
#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_download_that_fails_ends_failed() {
    let fetches: [Arc<dyn Fetch + Send + Sync>; 2] =
        [Arc::new(Offline), Arc::new(Bytes(b"not gogdl", false))];
    for fetch in fetches {
        let dir = tempfile::tempdir().unwrap();
        let added = added(dir.path());
        added.load(&dir.path().join("environments"));
        register_workers(&added, fetch);
        let job = added
            .queue_content("gog", Reason::SignIn)
            .unwrap()
            .expect("a support job");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let error = loop {
            match added.setup_step("gog", Some(&job), Reason::SignIn) {
                Err(error) => break error,
                Ok(step) => assert_eq!(step["done"], false, "{step}"),
            }
            assert!(std::time::Instant::now() < deadline, "the job never ended");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        assert_eq!(
            error.downcast_ref::<StoreError>().unwrap().code,
            codes::STORE_SUPPORT_FAILED
        );
        assert_eq!(added.jobs.get(&job).unwrap().phase, JobPhase::Failed);
        assert!(!added.content.join("gog/gogdl").exists());
    }
}

/// Writes fixed bytes, or stops at once.
struct Bytes(&'static [u8], bool);
impl Fetch for Bytes {
    fn bytes(&self, _: &str, _: u64) -> Result<Vec<u8>> {
        unreachable!()
    }
    fn file(&self, _: &str, dest: &Path, _: u64) -> Result<()> {
        if self.1 {
            return Err(Cancelled.into());
        }
        std::fs::write(dest, self.0)?;
        Ok(())
    }
}

fn pin(sha256: &'static str) -> PinnedTool {
    PinnedTool {
        name: "tool",
        version: "1",
        url: "https://example.invalid/tool",
        sha256,
        limit: 1024,
    }
}

/// Not the checksum of anything fetched here.
const WRONG_SHA: &str = "6c1c5fb8a5b2b8e8b2f9bdb1b5c2a77d3b84b7f0e3d4fde5b0c7a7a6f1b5d1c1";

#[test]
fn a_tool_is_kept_only_when_its_checksum_matches() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("content/gog");
    let (progress, _) = watch::channel(Progress::default());
    let real = sha256_hex(b"tool");
    let leaked: &'static str = Box::leak(real.into_boxed_str());

    let wrong = fetch_tools(
        &[pin(WRONG_SHA)],
        &folder,
        &Bytes(b"tool", false),
        &progress,
        &|| false,
    )
    .unwrap_err();
    assert_eq!(job_error(&wrong).category, ErrorCategory::Integrity);
    assert_eq!(
        std::fs::read_dir(&folder).unwrap().count(),
        0,
        "nothing kept"
    );

    assert!(
        !fetch_tools(
            &[pin(leaked)],
            &folder,
            &Bytes(b"tool", true),
            &progress,
            &|| false
        )
        .unwrap()
    );
    assert_eq!(
        std::fs::read_dir(&folder).unwrap().count(),
        0,
        "a stop keeps nothing"
    );

    assert!(
        fetch_tools(
            &[pin(leaked)],
            &folder,
            &Bytes(b"tool", false),
            &progress,
            &|| false
        )
        .unwrap()
    );
    let tool = folder.join("tool");
    assert_eq!(std::fs::read(&tool).unwrap(), b"tool");
    assert_eq!(
        std::fs::metadata(&tool).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert_eq!(progress.borrow().fraction, Some(1.0));
    // A tool already there is not fetched again.
    assert!(
        fetch_tools(
            &[pin(leaked)],
            &folder,
            &Bytes(b"other", false),
            &progress,
            &|| false
        )
        .unwrap()
    );
    assert_eq!(std::fs::read(&tool).unwrap(), b"tool");
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

#[test]
fn gog_and_amazon_declare_their_pinned_tools() {
    for (id, name) in [("gog", "gogdl"), ("amazon", "nile")] {
        let StoreContent::Tools(tools) = super::super::store_registry::builtin_content(id) else {
            panic!("{id} declares tools");
        };
        if std::env::consts::ARCH == "x86_64" || std::env::consts::ARCH == "aarch64" {
            assert_eq!(tools.len(), 1);
            assert_eq!(tools[0].name, name);
            assert!(tools[0].url.starts_with("https://github.com/"));
            assert_eq!(tools[0].sha256.len(), 64);
        }
    }
    for id in ["steam", "epic"] {
        assert!(matches!(
            super::super::store_registry::builtin_content(id),
            StoreContent::None
        ));
    }
}
