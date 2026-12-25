//! Retry on an ended uninstall, through the host's queue: the same copy, and its own question.
use super::super::uninstall_saves::{self, uninstalls};
use super::tests::{TestHost, page_host_for, registered_host};
use super::*;
use crate::host_daemon::store_registry::HostPolicy;
use mygs_downloads::JobPhase;
use mygs_store_contract as contract;
use mygs_store_contract::testing::TestStore;
use mygs_store_contract::{
    CloudRequest, CloudSide, CloudState, InstallOwner, Installation, StoreResult,
};
use std::path::PathBuf;
use std::time::Duration;

const GAME: &str = "beta";

/// The copies the store has now, the listed one first, and how its uninstalls go.
#[derive(Default)]
struct Copies {
    folders: Vec<PathBuf>,
    fails: bool,
    /// Its jobs name no folder: they remove the first copy.
    unnamed: bool,
    /// They are the ones of the Steam app's own copy.
    client: bool,
    /// Only this host has the latest progress, and an upload waits while this is set.
    uploads: bool,
    uploading: bool,
    /// Both sides changed; whether the store was told to take one of them.
    conflict: bool,
    decided: bool,
    /// The host's data: the player starts the game as the last thing an upload sees.
    play: Option<PathBuf>,
    /// The first removal is refused for an upload that is over by the time the refusal arrives.
    ends_upload: bool,
    /// How often an uninstall was asked to remove a copy.
    removals: usize,
}
type State = Arc<Mutex<Copies>>;
/// A store whose uninstall removes the folder its job names.
struct CopyStore(TestStore, State);
struct Remover(State);

impl contract::JobWorker for Remover {
    fn run(
        &self,
        job: &contract::JobInput,
        _: &dyn ProgressSink,
        _: &dyn StopSignal,
    ) -> StoreResult<contract::JobOutcome> {
        let failed = |why: &str| StoreError::new(ErrorCategory::Storage, codes::STORAGE, why);
        if job.action != JobAction::Uninstall {
            return Ok(contract::JobOutcome::Completed(Value::Null));
        }
        let mut copies = self.0.lock().unwrap();
        copies.removals += 1;
        if std::mem::take(&mut copies.ends_upload) {
            copies.uploads = false;
            drop(copies);
            // The host's upload holds the gate to its end; its task ends right after.
            let gate = super::super::uninstall_upload::gate(&library_id());
            drop(gate.lock().unwrap());
            std::thread::sleep(Duration::from_millis(200));
            return Err(failed("Its files are in use"));
        }
        let folder = match job.payload["request"]["installDir"].as_str() {
            Some(folder) => PathBuf::from(folder),
            None => copies.folders[0].clone(),
        };
        if copies.fails {
            return Err(failed("The disk is full"));
        }
        std::fs::remove_dir_all(&folder).map_err(|_| failed("Nothing there"))?;
        copies.folders.retain(|copy| *copy != folder);
        Ok(contract::JobOutcome::Completed(Value::Null))
    }
}

impl Store for CopyStore {
    fn identity(&self) -> contract::StoreIdentity {
        self.0.identity()
    }
    fn capabilities(&self) -> contract::Capabilities {
        self.0.capabilities()
    }
    fn account(&self) -> StoreResult<contract::Account> {
        self.0.account()
    }
    fn sign_in_step(&self, input: SignInInput) -> StoreResult<SignInStep> {
        self.0.sign_in_step(input)
    }
    fn sign_out(&self) -> StoreResult<()> {
        self.0.sign_out()
    }
    fn library(&self) -> StoreResult<Vec<contract::StoreGame>> {
        let copies = self.1.lock().unwrap();
        let mut games = self.0.library()?;
        for game in games.iter_mut().filter(|game| game.id == GAME) {
            game.installations = copies
                .folders
                .iter()
                .map(|path| Installation {
                    id: path.display().to_string(),
                    path: path.clone(),
                    owner: InstallOwner::Mygs,
                    build: None,
                })
                .collect();
            if copies.folders.is_empty() {
                game.install = contract::InstallState::NotInstalled;
            }
        }
        Ok(games)
    }
    fn sync(&self) -> StoreResult<()> {
        self.0.sync()
    }
    fn plan_install(&self, request: &InstallRequest) -> StoreResult<contract::InstallPlan> {
        let mut plan = self.0.plan_install(request)?;
        let copies = self.1.lock().unwrap();
        let folder = copies.folders.first().filter(|_| !copies.unnamed);
        plan.payload = json!({"request": {"installDir": folder, "clientCopy": copies.client}});
        Ok(plan)
    }
    fn job_worker(&self, _: JobAction) -> StoreResult<Arc<dyn contract::JobWorker>> {
        Ok(Arc::new(Remover(self.1.clone())))
    }
    fn route_facts(
        &self,
        game: &str,
        evidence: &[contract::EvidenceRecord],
    ) -> StoreResult<contract::RouteFacts> {
        self.0.route_facts(game, evidence)
    }
    fn readiness(&self, request: &contract::LaunchRequest) -> StoreResult<contract::Readiness> {
        self.0.readiness(request)
    }
    fn recipe(&self, request: &contract::LaunchRequest) -> StoreResult<contract::LaunchRecipe> {
        self.0.recipe(request)
    }
    fn extras(&self, game: Option<&str>) -> StoreResult<mygs_page::Description> {
        self.0.extras(game)
    }
    fn extra_action(&self, game: Option<&str>, action: &str, input: Value) -> StoreResult<Value> {
        self.0.extra_action(game, action, input)
    }
    fn cloud(&self, _: &str, request: CloudRequest) -> StoreResult<CloudState> {
        if self.1.lock().unwrap().conflict {
            let side = CloudSide {
                modified: None,
                bytes: None,
                device: None,
            };
            if matches!(request, CloudRequest::Resolve(_)) {
                self.1.lock().unwrap().decided = true;
                return Ok(CloudState::Synced { at: None });
            }
            return Ok(CloudState::Conflict {
                local: side.clone(),
                remote: side,
                other_account: None,
            });
        }
        if let Some(data) = self.1.lock().unwrap().play.clone() {
            if request == CloudRequest::UploadAfterExit {
                assert!(uninstall_saves::played_again(&data, &library_id()).unwrap());
            }
            return Ok(CloudState::LocalNewer);
        }
        let uploads = || self.1.lock().unwrap().uploads;
        if !uploads() {
            return Ok(CloudState::NotTracked);
        }
        if request == CloudRequest::UploadAfterExit {
            self.1.lock().unwrap().uploading = true;
            // A failed test must not wait for it for ever.
            let until = std::time::Instant::now() + Duration::from_secs(30);
            while uploads() && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        Ok(CloudState::LocalNewer)
    }
}

fn library_id() -> String {
    mygs_library::sha256_hex(&format!("testsource:{GAME}"))
}

struct Host {
    shared: Arc<Shared>,
    state: State,
    /// The game's own Windows setup, with a save.
    prefix: PathBuf,
    games: PathBuf,
    _dirs: (tempfile::TempDir, Arc<TestHost>),
}

impl Host {
    /// The game is installed in `first`.
    async fn installed() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let state = State::default();
        let store = CopyStore(TestStore::new(), state.clone());
        let policy = HostPolicy {
            library_source: Some("testsource".into()),
            ..HostPolicy::default()
        };
        let fixture = registered_host(Box::new(store), policy, false, false);
        let shared = page_host_for(&fixture).await;
        // Every uninstall runs as on a real host, behind the upload step.
        let stores = shared.stores.store_registry().unwrap();
        let around = HostStores(shared.clone());
        register_workers(&stores, shared.stores.registry(), &around);
        let uninstalls = uninstalls(&shared);
        let made = uninstalls
            .environments
            .create("game-beta", mygs_runners::WindowsArch::Win64)
            .unwrap();
        let game = library_id();
        mygs_runners::update_game_settings(&uninstalls.settings, &game, |settings| {
            settings.environment_id = Some("game-beta".into());
            Ok(())
        })
        .unwrap();
        let save = made.prefix.join("drive_c/users/steamuser/Documents/G/slot");
        std::fs::create_dir_all(save.parent().unwrap()).unwrap();
        std::fs::write(save, "progress").unwrap();
        let host = Self {
            shared,
            state,
            prefix: made.prefix,
            games: dir.path().to_path_buf(),
            _dirs: (dir, fixture),
        };
        let first = host.copy("first");
        host.state.lock().unwrap().folders = vec![first];
        host.reload().await;
        host
    }
    async fn uninstall(&self) -> String {
        let request = json!({"type": "store.uninstall", "store": "test", "game": GAME});
        let reply = self.op(request).await;
        assert_eq!(reply["ok"], true, "{reply}");
        reply["result"]["id"].as_str().unwrap().to_owned()
    }
    /// The game is installed in `first`, with an uninstall of it that failed.
    async fn after_a_failed_uninstall(unnamed: bool, client: bool) -> (Self, String) {
        let host = Self::installed().await;
        host.state.lock().unwrap().fails = true;
        host.state.lock().unwrap().unnamed = unnamed;
        host.state.lock().unwrap().client = client;
        let job = host.uninstall().await;
        assert_eq!(host.ended(&job).await, JobPhase::Failed);
        // The failed job took its question with it.
        host.until(|| uninstalls_of(&host.shared).is_empty()).await;
        host.state.lock().unwrap().fails = false;
        (host, job)
    }
    fn saves(&self) -> bool {
        let slot = "drive_c/users/steamuser/Documents/G/slot";
        self.prefix.join(slot).is_file()
    }
    fn copy(&self, name: &str) -> PathBuf {
        let folder = self.games.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("game.exe"), name).unwrap();
        folder
    }
    async fn op(&self, request: Value) -> Value {
        super::super::control::handle(&self.shared, request).await
    }
    async fn reload(&self) {
        super::super::stores::reload_library(&self.shared, "test").await;
    }
    async fn until(&self, met: impl Fn() -> bool) {
        let limit = Duration::from_secs(20);
        tokio::time::timeout(limit, async {
            while !met() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("in time");
    }
    async fn ended(&self, job: &str) -> JobPhase {
        let phase = || self.shared.stores.registry().get(job).unwrap().phase;
        self.until(|| phase().finished()).await;
        let completed = phase() == JobPhase::Completed;
        // The daemon passes the end on; this host has no event loop.
        super::super::uninstall_saves::job_ended(&self.shared, job.into(), completed).await;
        phase()
    }
    /// Retry in Downloads; answers how the new job ended.
    async fn retry(&self, job: &str) -> JobPhase {
        let reply = self.op(json!({"type": "jobs.resume", "id": job})).await;
        assert_eq!(reply["ok"], true, "{reply}");
        let new = reply["id"].as_str().unwrap();
        assert_ne!(new, job);
        self.ended(new).await
    }
}

fn uninstalls_of(shared: &Shared) -> Vec<uninstall_saves::Pending> {
    let games = uninstalls(shared).pending().unwrap();
    games.into_values().collect()
}

/// Of two installed copies one goes: the setup stays for the other, and nothing is asked. The
/// last one asks.
#[tokio::test(flavor = "multi_thread")]
async fn an_uninstall_of_one_of_two_copies_keeps_the_setup() {
    let host = Host::installed().await;
    let (first, other) = (host.copy("first"), host.copy("other"));
    host.state.lock().unwrap().folders = vec![first.clone(), other.clone()];
    host.reload().await;
    let job = host.uninstall().await;
    assert_eq!(host.ended(&job).await, JobPhase::Completed);
    assert!(!first.exists() && other.exists());
    assert!(uninstalls_of(&host.shared).is_empty(), "nothing is asked");
    assert!(host.saves());

    host.reload().await;
    let job = host.uninstall().await;
    assert_eq!(host.ended(&job).await, JobPhase::Completed);
    let asked = uninstalls_of(&host.shared);
    assert!(asked.len() == 1 && asked[0].open().is_some());
}

/// Another copy is the listed one by now: it and the setup, which is its now, stay whole.
#[tokio::test(flavor = "multi_thread")]
async fn retry_removes_the_copy_of_the_first_job_and_never_another_one() {
    let (host, job) = Host::after_a_failed_uninstall(false, false).await;
    let (first, other) = (host.copy("first"), host.copy("other"));
    host.state.lock().unwrap().folders = vec![other.clone()];
    host.reload().await;
    assert_eq!(host.retry(&job).await, JobPhase::Completed);
    assert!(!first.exists());
    assert_eq!(std::fs::read(other.join("game.exe")).unwrap(), b"other");
    assert!(uninstalls_of(&host.shared).is_empty(), "nothing is asked");
    assert!(host.saves());

    // Both listed, the other one first: still the first job's, and the setup stays for the other.
    let (host, job) = Host::after_a_failed_uninstall(false, false).await;
    let (first, other) = (host.copy("first"), host.copy("other"));
    host.state.lock().unwrap().folders = vec![other.clone(), first.clone()];
    host.reload().await;
    assert_eq!(host.retry(&job).await, JobPhase::Completed);
    assert!(!first.exists());
    assert_eq!(std::fs::read(other.join("game.exe")).unwrap(), b"other");
    assert!(uninstalls_of(&host.shared).is_empty(), "nothing is asked");
    assert!(host.saves());

    // The only one: its question about the saves is asked again.
    let (host, job) = Host::after_a_failed_uninstall(false, false).await;
    let old = host.shared.stores.registry().get(&job).unwrap();
    assert_eq!(host.retry(&job).await, JobPhase::Completed);
    let asked = uninstalls_of(&host.shared);
    assert!(asked.len() == 1 && asked[0].open().is_some());

    // The old card once more, while that question is open: it stays as it is.
    let again = uninstall_again(&host.shared, &old).await.unwrap_err();
    assert_eq!(
        again.to_string(),
        "Answer the question about this game's saves first"
    );
    assert_eq!(uninstalls_of(&host.shared), asked);
    assert!(host.saves());
}

/// Its store's jobs name no folder, so an old one would remove the new installation.
#[tokio::test(flavor = "multi_thread")]
async fn retry_never_removes_a_later_installation() {
    for kind in [JobKind::Download, JobKind::Import, JobKind::Move] {
        let (host, job) = Host::after_a_failed_uninstall(true, false).await;
        let new = host.copy("new");
        host.state.lock().unwrap().folders = vec![new.clone()];
        host.reload().await;
        let jobs = host.shared.stores.registry();
        let id = Some(format!("test:{GAME}"));
        let install = jobs
            .submit(kind, "test", id, None, None, json!({}))
            .unwrap();
        assert_eq!(host.ended(&install.id).await, JobPhase::Completed);
        let count = jobs.list().len();
        let reply = host.op(json!({"type": "jobs.resume", "id": job})).await;
        assert_eq!(reply["ok"], false, "{kind:?}: {reply}");
        assert_eq!(reply["error"]["code"], "conflict", "{reply}");
        let sentence = "This game changed since. Uninstall it from its page";
        assert_eq!(reply["message"], sentence);
        assert_eq!(jobs.list().len(), count, "nothing is queued");
        assert_eq!(std::fs::read(new.join("game.exe")).unwrap(), b"new");
        assert!(host.saves() && uninstalls_of(&host.shared).is_empty());
    }
}

/// The job of the Steam app's own copy names its folder, so a later installation is no reason to
/// refuse it: that one stays whole.
#[tokio::test(flavor = "multi_thread")]
async fn retry_of_the_client_copy_goes_on_after_a_new_install() {
    let (host, job) = Host::after_a_failed_uninstall(false, true).await;
    let old = host.shared.stores.registry().get(&job).unwrap();
    assert_eq!(old.payload["request"]["clientCopy"], true);
    let new = host.copy("new");
    host.state.lock().unwrap().folders.insert(0, new.clone());
    host.reload().await;
    let id = Some(format!("test:{GAME}"));
    let jobs = host.shared.stores.registry();
    let install = jobs.submit(JobKind::Download, "test", id, None, None, json!({}));
    host.ended(&install.unwrap().id).await;
    assert_eq!(host.retry(&job).await, JobPhase::Completed);
    assert!(!host.games.join("first").exists());
    assert_eq!(std::fs::read(new.join("game.exe")).unwrap(), b"new");
    assert!(host.saves() && uninstalls_of(&host.shared).is_empty());
}

/// What a Play's admission does to the journal (`session_environment` tests that it does), while
/// the upload before the removal runs. The player may have quit again long before it ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_play_during_the_upload_cancels_the_uninstall() {
    let host = Host::installed().await;
    host.state.lock().unwrap().uploads = true;
    let job = host.uninstall().await;
    host.until(|| host.state.lock().unwrap().uploading).await;
    let now = super::super::ask_control::now();
    assert_eq!(host.shared.asks.list(now).unwrap().len(), 1);
    let data = mygs_library::layout::data(&host.shared.options.library.data_home);
    let game = library_id();
    assert!(uninstall_saves::played_again(&data, &game).unwrap());
    assert_eq!(host.ended(&job).await, JobPhase::Cancelled);
    host.state.lock().unwrap().uploads = false;
    assert!(host.games.join("first/game.exe").is_file() && host.saves());
    let left = host.shared.asks.list(now).unwrap();
    assert!(left.is_empty(), "its question ends with it");
}

/// The Play falls between a look for it and the look at the entry, which is gone by then: that
/// is no "Delete saves".
#[tokio::test(flavor = "multi_thread")]
async fn a_play_between_two_looks_cancels_the_uninstall() {
    let host = Host::installed().await;
    host.state.lock().unwrap().uploads = true;
    let data = mygs_library::layout::data(&host.shared.options.library.data_home);
    let play = move || assert!(uninstall_saves::played_again(&data, &library_id()).unwrap());
    let this = Arc::as_ptr(&host.shared) as usize;
    let between = &super::super::uninstall_upload::BETWEEN_LOOKS;
    between.lock().unwrap().push((this, Box::new(play)));
    let job = host.uninstall().await;
    let phase = host.ended(&job).await;
    host.state.lock().unwrap().uploads = false;
    assert_eq!(phase, JobPhase::Cancelled);
    assert_eq!(host.state.lock().unwrap().removals, 0);
    assert!(host.games.join("first/game.exe").is_file() && host.saves());
}

/// The Play falls after the last look during the upload, so only the look after it is left.
#[tokio::test(flavor = "multi_thread")]
async fn a_play_as_the_upload_ends_cancels_the_uninstall() {
    let host = Host::installed().await;
    let data = mygs_library::layout::data(&host.shared.options.library.data_home);
    host.state.lock().unwrap().play = Some(data);
    let job = host.uninstall().await;
    assert_eq!(host.ended(&job).await, JobPhase::Cancelled);
    assert_eq!(host.state.lock().unwrap().removals, 0);
    assert!(host.games.join("first/game.exe").is_file() && host.saves());
    assert!(uninstalls_of(&host.shared).is_empty(), "the Play came");
}

/// The uninstall went on beside the upload and the store refused it for that. A Play before the
/// second try stops it like one before the first.
#[tokio::test(flavor = "multi_thread")]
async fn a_play_before_the_second_try_cancels_the_uninstall() {
    let host = Host::installed().await;
    host.state.lock().unwrap().uploads = true;
    host.state.lock().unwrap().fails = true;
    let job = host.uninstall().await;
    host.until(|| host.state.lock().unwrap().uploading).await;
    let game = library_id();
    let never = |_: &mut uninstall_saves::Pending| panic!("the job still runs");
    let answered = uninstalls(&host.shared).answer(&game, uninstall_saves::Choice::Delete, &never);
    answered.unwrap().unwrap();
    host.until(|| host.state.lock().unwrap().removals == 1)
        .await;
    let data = mygs_library::layout::data(&host.shared.options.library.data_home);
    assert!(uninstall_saves::played_again(&data, &game).unwrap());
    host.state.lock().unwrap().fails = false;
    host.state.lock().unwrap().uploads = false;
    assert_eq!(host.ended(&job).await, JobPhase::Cancelled);
    assert!(host.games.join("first/game.exe").is_file() && host.saves());
}

/// The store refused the removal because of its own upload, which was over before the host looked
/// at the refusal: there is a second try all the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_for_an_upload_that_just_ended_is_tried_again() {
    let host = Host::installed().await;
    host.state.lock().unwrap().uploads = true;
    host.state.lock().unwrap().ends_upload = true;
    let job = host.uninstall().await;
    host.until(|| host.state.lock().unwrap().uploading).await;
    let never = |_: &mut uninstall_saves::Pending| panic!("the job still runs");
    let delete = uninstall_saves::Choice::Delete;
    let answered = uninstalls(&host.shared).answer(&library_id(), delete, &never);
    answered.unwrap().unwrap();
    assert_eq!(host.ended(&job).await, JobPhase::Completed);
    assert_eq!(host.state.lock().unwrap().removals, 2);
    assert!(!host.games.join("first").exists() && !host.saves());
}

/// In a conflict nothing goes up before the removal: the store is not told to take a side.
#[tokio::test(flavor = "multi_thread")]
async fn an_uninstall_never_settles_a_conflict() {
    let host = Host::installed().await;
    host.state.lock().unwrap().conflict = true;
    let job = host.uninstall().await;
    assert_eq!(host.ended(&job).await, JobPhase::Completed);
    assert!(!host.state.lock().unwrap().decided);
    let left = uninstalls_of(&host.shared);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].open(), Some(uninstall_saves::Question::NotUploaded));
    assert!(host.saves());
}

/// The record went before the files did: the game is not listed as installed, and Retry
/// finishes the rest and asks about the saves.
#[tokio::test(flavor = "multi_thread")]
async fn retry_finishes_a_copy_that_is_not_listed_any_more() {
    let (host, job) = Host::after_a_failed_uninstall(false, false).await;
    host.state.lock().unwrap().folders.clear();
    host.reload().await;
    let first = host.games.join("first");
    assert!(first.is_dir());
    assert_eq!(host.retry(&job).await, JobPhase::Completed);
    assert!(!first.exists());
    let left = uninstalls_of(&host.shared);
    assert_eq!(left.len(), 1);
    assert!(left[0].open().is_some(), "the saves are asked about");
    assert!(host.saves());
}
