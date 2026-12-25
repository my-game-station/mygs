//! Store services and the download scheduler: Steam, Epic, the
//! compatibility tool manager and `mygs_downloads::Scheduler` live in the host, so downloads
//! keep running with no app window. The desktop forwards its Steam-specific,
//! `downloads.*` and `compatibility.*` operations over `control.sock` with the same payload.
//! A reply is `{"ok":true,"result":...}` (a store reply's own `ok` passes through untouched)
//! or the typed failure of `errors::store_failure`: the store's code and category, and the
//! sentence the desktop showed before.
//!
//! Every download, update and tool install is a job of the host's one registry
//! (`operations::transfers`, `<data>/mygs/jobs/`); the store services are its workers.
use super::{Shared, blocking, lock};
use crate::operations::transfers::{Clock, Registry, SystemClock, WorkFuture, Worker};
use anyhow::{Context, Result, bail, ensure};
use mygs_downloads::{ErrorCategory, JobError, JobKind, JobPhase, JobRecord, Outcome, Progress};
use mygs_store_epic::EpicService;
use mygs_store_steam::SteamService;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// How long a desktop's report that its receiver is playing holds downloads.
// ponytail: the app reports every 5 s; a crashed app's report expires instead of pausing
// downloads forever. A receiver event from the app would replace the poll.
const CLIENT_GAMING: Duration = Duration::from_secs(30);

/// The host's store services. Created lazily on first use, like the app did.
pub struct Stores {
    /// `<config>/mygs`: the scheduler root, with `steam/` and `epic/` below it.
    pub(super) root: PathBuf,
    steam_helper: Option<PathBuf>,
    scheduler: OnceLock<Arc<mygs_downloads::Scheduler>>,
    steam: tokio::sync::Mutex<Option<SteamService>>,
    /// Launches holding the gaming checkpoint open.
    pub(super) starting: AtomicUsize,
    /// The app's receiver last reported playing at this time.
    client_gaming: Mutex<Option<Instant>>,
    /// The gaming state last given to the scheduler and the registry.
    gaming: Mutex<Option<bool>>,
    /// One gaming change at a time: stopping transfers for a game must finish before the
    /// end of that game resumes them.
    gaming_change: tokio::sync::Mutex<()>,
    /// Every download, update and tool install.
    pub(super) registry: Arc<Registry>,
    /// The compatibility tool manager (`<data>/mygs/runtimes`, settings in `root`).
    pub(super) tools: mygs_runners::RuntimeManager,
    /// An "Update and play" waiting for its update.
    pub update_play: Mutex<Option<super::update_play::Pending>>,
    /// A local launch waiting while the store's own client applies the update.
    pub client_update: Mutex<Option<super::update_play::ClientUpdate>>,
    /// One owned-library sync per store at a time; a request while one runs joins it.
    syncs: super::store_ops::SyncSlots,
    /// Library reloads after store syncs: syncs ending close together share one.
    reloads: super::store_sync::ReloadBatch,
    /// Each store's library as the last reload after its sync read it.
    marks: super::store_sync::LibraryMarks,
    /// The host's stores, set once the host state exists (`start`).
    stores: OnceLock<Arc<super::store_registry::StoreRegistry>>,
    /// Set by `shutdown`: no store service starts again after it.
    closed: std::sync::atomic::AtomicBool,
}

static EPIC: OnceLock<Mutex<BTreeMap<PathBuf, EpicService>>> = OnceLock::new();

// One Epic service per root, shared with Epic launches.
/// The host's Epic service for `root`. Launches use it too, so a launch never builds a second
/// service that could restart or duplicate download jobs.
pub fn epic_service(root: &Path) -> Result<EpicService> {
    // Keep each service alive so its download process ownership survives requests.
    let services = EPIC.get_or_init(Default::default);
    let mut services = services
        .lock()
        .map_err(|_| anyhow::anyhow!("Epic service unavailable"))?;
    if let Some(service) = services.get(root) {
        return Ok(service.clone());
    }
    let service = EpicService::for_root(root.to_owned())?;
    services.insert(root.to_owned(), service.clone());
    Ok(service)
}

/// Makes `service` the host's Epic service for its root, for a caller that builds its own.
pub fn share_epic_service(service: EpicService) {
    let services = EPIC.get_or_init(Default::default);
    lock(services).insert(service.root().to_owned(), service);
}

/// Ends a launch's download hold when dropped.
pub struct LaunchHold<'a>(&'a Stores);
impl Drop for LaunchHold<'_> {
    fn drop(&mut self) {
        self.0.starting.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Stores {
    /// For the storage sweep: a launch holds the gaming checkpoint open.
    pub(super) fn launch_starting(&self) -> bool {
        self.starting.load(Ordering::SeqCst) > 0
    }

    /// For the storage sweep: the app's receiver reported playing a game from another host.
    pub(super) fn client_playing(&self) -> bool {
        lock(&self.client_gaming).is_some_and(|at| at.elapsed() < CLIENT_GAMING)
    }

    /// For the storage sweep: a download, tool or extension job runs or waits to run.
    pub(super) fn jobs_pending(&self) -> bool {
        self.registry.list().iter().any(|job| {
            matches!(
                job.phase,
                JobPhase::Running
                    | JobPhase::Queued
                    | JobPhase::WaitingRetry { .. }
                    | JobPhase::PausedWhilePlaying
            )
        }) || self.scheduler.get().is_some_and(|scheduler| {
            scheduler.snapshots().iter().any(|job| {
                matches!(
                    job.state,
                    mygs_downloads::JobStatus::Running | mygs_downloads::JobStatus::Queued
                )
            })
        })
    }

    // The job files Steam and Epic kept before the registry are imported once (M2).
    /// `root` is `<config>/mygs`; jobs live in `<data_home>/mygs/jobs`. The job stores the
    /// services kept before the registry are imported once first (M2).
    pub fn new(root: PathBuf, data_home: &Path, steam_helper: Option<PathBuf>) -> Result<Self> {
        let tools = mygs_runners::RuntimeManager::with_config_root(
            mygs_library::layout::data(data_home).join("runtimes"),
            root.clone(),
        );
        let jobs = mygs_library::layout::data(data_home).join("jobs");
        crate::operations::transfers_import::import(
            &jobs,
            &crate::operations::transfers_import::Sources {
                steam: root.join("steam/jobs.json"),
                epic: root.join("epic/jobs.json"),
                tools: mygs_library::layout::data(data_home).join("runtimes/.jobs"),
            },
            SystemClock.now(),
        );
        // The download preferences stay in the scheduler's file. A damaged one only fails the
        // download operations, as before; jobs then run with the default preferences.
        let scheduler = OnceLock::new();
        let settings = match mygs_downloads::Scheduler::for_root(root.clone()) {
            Ok(opened) => {
                let settings = opened.settings();
                let _ = scheduler.set(opened);
                settings
            }
            Err(error) => {
                mygs_library::log::line(
                    "jobs",
                    &format!("MyGS downloads: preferences unavailable: {error:#}"),
                );
                mygs_downloads::Settings::default()
            }
        };
        let registry = Arc::new(
            Registry::open(jobs, settings, Arc::new(SystemClock))
                .context("Could not open the host job registry")?,
        );
        tools.attach_jobs(registry.clone());
        Ok(Self {
            root,
            steam_helper,
            scheduler,
            steam: Default::default(),
            starting: AtomicUsize::new(0),
            client_gaming: Mutex::new(None),
            gaming: Mutex::new(None),
            gaming_change: Default::default(),
            registry,
            tools,
            syncs: Default::default(),
            reloads: Default::default(),
            marks: Default::default(),
            stores: OnceLock::new(),
            closed: Default::default(),
            update_play: Mutex::new(None),
            client_update: Mutex::new(None),
        })
    }

    /// Queues the store's update of `game` (its store id) before every other waiting job and
    /// returns its job id; `None` when the store's own client applies it (`update-by-client`).
    /// An update already under way is the one to wait for, whatever the store's queue rules say
    /// of a second one; only an update the owner paused is left to those rules.
    pub async fn update_first(&self, store: &str, game: &str) -> Result<Option<String>> {
        let key = super::store_ops::job_game(store, game);
        if let Some(record) = self.registry.list().into_iter().find(|r| {
            r.store == store
                && r.game_id.as_deref() == Some(key.as_str())
                && r.kind == JobKind::Update
                && !r.phase.finished()
                && r.phase != JobPhase::PausedByUser
        }) {
            self.registry.resume(&record.id)?;
            super::update_play::queue_first(&self.registry, &record.id)?;
            return Ok(Some(record.id));
        }
        let request = mygs_store_contract::InstallRequest {
            game: game.into(),
            action: mygs_store_contract::JobAction::Update,
            location: None,
            languages: vec![],
            platform: None,
            source: None,
        };
        match super::store_ops::queue(&self.registry, self.store_registry()?, store, request, None)
            .await
        {
            Ok(record) => {
                super::update_play::queue_first(&self.registry, &record.id)?;
                Ok(Some(record.id))
            }
            Err(error) if super::update_play::by_client(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    // Epic "Update and play".
    /// Queues the Epic update of `app` before every other waiting job; returns its job id.
    pub async fn epic_update_first(&self, app: &str) -> Result<String> {
        let reply = self
            .epic_service()?
            .request("update", json!({"app_name": app}))
            .await?;
        let job = reply["id"]
            .as_str()
            .context("Epic did not queue the update")?
            .to_owned();
        super::update_play::queue_first(&self.registry, &job)?;
        Ok(job)
    }

    pub fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }

    #[cfg(test)]
    pub(super) fn fixture_registry(
        &mut self,
        stores: Arc<super::store_registry::StoreRegistry>,
        jobs: Arc<Registry>,
    ) {
        self.stores.set(stores).ok().unwrap();
        self.registry = jobs;
    }

    /// The host's stores. Before `start` registered them (or when registration failed) this
    /// is a typed error, logged once, never an empty registry.
    pub fn store_registry(&self) -> Result<Arc<super::store_registry::StoreRegistry>> {
        if let Some(registry) = self.stores.get() {
            return Ok(registry.clone());
        }
        static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !LOGGED.swap(true, Ordering::SeqCst) {
            mygs_library::log::line("stores", "Stores asked for before they were registered");
        }
        Err(mygs_store_contract::StoreError::new(
            mygs_store_contract::ErrorCategory::Internal,
            mygs_store_contract::codes::STORE_FAILED,
            "Stores are not ready on this host. Retry",
        )
        .into())
    }

    /// One store's single-flight library sync.
    pub(super) fn sync_slot(&self, store: &str) -> super::store_sync::Coalesce {
        self.syncs.slot(store)
    }

    /// `<config>/mygs`.
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(super) fn download_scheduler(&self) -> Result<Arc<mygs_downloads::Scheduler>> {
        if let Some(scheduler) = self.scheduler.get() {
            return Ok(scheduler.clone());
        }
        let scheduler = mygs_downloads::Scheduler::for_root(self.root.clone())?;
        scheduler.set_gaming(lock(&self.gaming).unwrap_or(true))?;
        let _ = self.scheduler.set(scheduler.clone());
        Ok(scheduler)
    }

    /// Gives a changed gaming state to the scheduler (Steam support setup) and the registry,
    /// which stops running transfers and waits until they returned.
    async fn set_gaming(&self, gaming: bool) -> Result<()> {
        let _serial = self.gaming_change.lock().await;
        self.apply_gaming(gaming).await
    }

    /// Caller holds gaming_change, including while taking a refresh snapshot.
    async fn apply_gaming(&self, gaming: bool) -> Result<()> {
        let changed = lock(&self.gaming).replace(gaming) != Some(gaming);
        if changed {
            if let Some(scheduler) = self.scheduler.get()
                && let Err(error) = scheduler.set_gaming(gaming)
            {
                *lock(&self.gaming) = None;
                return Err(error);
            }
            self.registry.set_gaming(gaming).await;
        }
        Ok(())
    }

    // The Steam and Epic services are built here and handed to the registry's store builders.
    pub(crate) async fn steam_service(&self) -> Result<SteamService> {
        let _scheduler = self.download_scheduler()?;
        let mut slot = self.steam.lock().await;
        if let Some(service) = slot.as_ref() {
            return Ok(service.clone());
        }
        ensure!(
            !self.closed.load(Ordering::SeqCst),
            "Steam support is shutting down"
        );
        let root = self.root.join("steam");
        let service = match &self.steam_helper {
            Some(path) => SteamService::new(root, path.clone())?,
            None => SteamService::for_root(root)?,
        };
        service.attach_jobs(self.registry.clone());
        *slot = Some(service.clone());
        Ok(service)
    }

    fn epic_root(&self) -> PathBuf {
        // The Epic service's data folder.
        self.root.join("epic")
    }

    pub(crate) fn epic_service(&self) -> Result<EpicService> {
        // Like Steam: after shutdown removed the service, none starts again.
        let running = EPIC
            .get()
            .and_then(|services| {
                services
                    .lock()
                    .ok()
                    .map(|s| s.contains_key(&self.epic_root()))
            })
            .unwrap_or(false);
        ensure!(
            running || !self.closed.load(Ordering::SeqCst),
            "Epic Games support is shutting down"
        );
        let _scheduler = self.download_scheduler()?;
        let service = epic_service(&self.epic_root())?;
        service.attach_jobs(self.registry.clone());
        Ok(service)
    }

    /// Hold pausing jobs at their checkpoints until the launch is visible to gaming refresh.
    pub async fn hold_for_launch(&self) -> Result<LaunchHold<'_>> {
        self.starting.fetch_add(1, Ordering::SeqCst);
        let hold = LaunchHold(self);
        self.set_gaming(true).await?;
        if let Some(scheduler) = self.scheduler.get() {
            checkpoint(scheduler).await?;
        }
        Ok(hold)
    }

    // Exit MyGS stops the Steam and Epic services and the Steam runtime setup by name.
    /// Stop the services this host created (Exit MyGS); jobs resume at the next start.
    pub async fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(stores) = self.stores.get().cloned() {
            super::blocking(move || stores.shutdown()).await;
        }
        self.registry.shutdown().await;
        self.tools.shutdown();
        let epic = EPIC
            .get()
            .and_then(|services| services.lock().ok()?.remove(&self.epic_root()));
        if let Some(service) = epic {
            service.shutdown().await;
        }
        mygs_store_steam::standalone::package::shutdown().await;
        if let Some(service) = self.steam.lock().await.take() {
            service.shutdown().await;
        }
    }
}

async fn checkpoint(scheduler: &mygs_downloads::Scheduler) -> Result<()> {
    if scheduler.settings().pause_while_gaming {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while scheduler.snapshots().iter().any(|job| job.active) {
            ensure!(
                tokio::time::Instant::now() < deadline,
                "Downloads are finishing a checkpoint. Pause or finish the current installation, then retry"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    Ok(())
}

/// Give the scheduler the host's gaming state, including local and streamed reservations
/// while the launcher waits for the checkpoint.
async fn update_gaming(shared: &Arc<Shared>) -> Result<()> {
    let stores = &shared.stores;
    let _serial = stores.gaming_change.lock().await;
    let playing = blocking({
        let shared = shared.clone();
        move || shared.local_running() || super::control::streamed_game_running(&shared)
    })
    .await;
    let client = lock(&stores.client_gaming).is_some_and(|at| at.elapsed() < CLIENT_GAMING);
    let reserved = lock(&shared.admission).busy();
    stores
        .apply_gaming(stores.starting.load(Ordering::SeqCst) > 0 || client || reserved || playing)
        .await
}

/// Registers the store workers and publishes job notifications until the returned task is
/// aborted (it holds the host state). Jobs wait until the first gaming check, so a host
/// restarted during play does not resume them under the game.
pub async fn start(shared: &Arc<Shared>) -> tokio::task::JoinHandle<()> {
    let stores = &shared.stores;
    let _ = stores.set_gaming(true).await;
    // A token file left by a crash moves into the Secret Service before any Epic job resumes. Without a leftover file this reads no vault.
    if let Ok(epic) = stores.epic_service()
        && let Err(error) = epic.keep_leftover_tokens().await
    {
        mygs_library::log::line("epic", &format!("Leftover Epic token kept: {error}"));
    }
    match super::store_registry::host_stores(shared) {
        Ok(registry) => {
            let registry = Arc::new(registry);
            super::store_ops::register_workers(
                &registry,
                &stores.registry,
                &super::store_ops::HostStores(shared.clone()),
            );
            // Only the built-in stores the owner added are in use.
            super::store_content::start(shared, &registry).await;
            // The catalogue lists the games of every store without an older cache of its own.
            let catalogue = registry.clone();
            shared
                .library
                .set_store_catalogue(Arc::new(move || catalogue.catalogue()))
                .await;
            shared.library.set_store_registry(registry.clone()).await;
            let _ = stores.stores.set(registry);
            let shared = shared.clone();
            tokio::spawn(async move { super::extension_store::attach_all(&shared).await });
        }
        Err(error) => mygs_library::log::line("stores", &format!("Stores unavailable: {error:#}")),
    }
    stores.registry.register_worker(
        mygs_runners::TOOL_STORE,
        JobKind::ToolInstall,
        Arc::new(StoreWorker {
            shared: Arc::downgrade(shared),
            transfer: Arc::new(|shared, record, progress, stop| {
                Box::pin(async move {
                    let outcome = shared.stores.tools.transfer(&record, progress, stop).await;
                    if matches!(outcome, Ok(mygs_downloads::Outcome::Completed(_))) {
                        super::runtime_ask::tool_installed(&shared, &record.payload["release"]);
                        super::follow_tool::prepare_changed(&shared, "tool installed");
                    }
                    outcome
                })
            }),
            reloads_library: false,
        }),
    );
    super::cloud_control::start(shared);
    if shared.options.network {
        super::steam_core_update::start(shared);
    }
    // Stale native tools after a MyGS update are repaired before anyone presses Play.
    tokio::spawn(mygs_store_steam::standalone::package::repair_native(
        stores.root.join("steam"),
    ));
    super::follow_tool::prepare_changed(shared, "start");
    tokio::spawn({
        let shared = shared.clone();
        async move { super::uninstall_saves::resume(&shared, None).await }
    });
    super::notification_control::spawn_job_notifications(shared.clone(), stores.registry.clone())
}

/// Runs one registry job of a service (a store's own transfer or the tool manager).
pub(super) type Transfer = Arc<
    dyn Fn(Arc<Shared>, JobRecord, watch::Sender<Progress>, watch::Receiver<bool>) -> WorkFuture
        + Send
        + Sync,
>;

/// Runs a registry job through its service. A finished install or removal of a store's game
/// reloads the library, so the catalogue shows it.
pub(super) struct StoreWorker {
    pub(super) shared: Weak<Shared>,
    pub(super) transfer: Transfer,
    pub(super) reloads_library: bool,
}
impl Worker for StoreWorker {
    fn start(
        &self,
        record: &JobRecord,
        progress: watch::Sender<Progress>,
        stop: watch::Receiver<bool>,
    ) -> WorkFuture {
        let (shared, record) = (self.shared.clone(), record.clone());
        let (transfer, reloads_library) = (self.transfer.clone(), self.reloads_library);
        Box::pin(async move {
            let shared = shared.upgrade().ok_or_else(|| JobError {
                retry_after: None,
                category: ErrorCategory::Temporary,
                code: None,
                message: "The host is stopping".into(),
                cause: "host stopped".into(),
                input: None,
            })?;
            let result = transfer(shared.clone(), record.clone(), progress, stop).await;
            if reloads_library && library_may_have_changed(record.kind, &result) {
                reload_library(&shared, "store-job").await;
            }
            result
        })
    }
}

/// Whether a store job's end may have changed what is installed. A download, update or
/// repair that stopped or failed may still have finished first (Yu-Gi-Oh! Duel Links was
/// installed as its cancel arrived, 20 Dec 2026), so the catalogue reads the disk again; a
/// stopped uninstall removed nothing.
fn library_may_have_changed(kind: JobKind, result: &Result<Outcome, JobError>) -> bool {
    match result {
        Ok(Outcome::Completed(_)) | Err(_) => true,
        Ok(Outcome::Stopped) => kind != JobKind::Uninstall,
    }
}

/// A store service's own transfer worker: `service` gives the store's service.
pub(super) fn service_worker<S, F, Fut>(shared: &Arc<Shared>, service: F) -> Arc<dyn Worker>
where
    S: TransferService,
    F: Fn(Arc<Shared>) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<S>> + Send + 'static,
{
    let service = Arc::new(service);
    Arc::new(StoreWorker {
        shared: Arc::downgrade(shared),
        transfer: Arc::new(move |shared, record, progress, stop| {
            let service = service.clone();
            Box::pin(async move {
                let service = service(shared).await.map_err(|error| JobError {
                    retry_after: None,
                    category: ErrorCategory::Internal,
                    code: None,
                    message: format!("{error:#}"),
                    cause: format!("{error:#}"),
                    input: None,
                })?;
                service.transfer(&record, progress, stop).await
            })
        }),
        reloads_library: true,
    })
}

/// A store service that runs registry jobs.
pub(super) trait TransferService: Send + Sync + 'static {
    fn transfer(
        &self,
        record: &JobRecord,
        progress: watch::Sender<Progress>,
        stop: watch::Receiver<bool>,
    ) -> impl std::future::Future<Output = Result<Outcome, JobError>> + Send;
}
impl TransferService for SteamService {
    fn transfer(
        &self,
        record: &JobRecord,
        progress: watch::Sender<Progress>,
        stop: watch::Receiver<bool>,
    ) -> impl std::future::Future<Output = Result<Outcome, JobError>> + Send {
        SteamService::transfer(self, record, progress, stop)
    }
}
impl TransferService for EpicService {
    fn transfer(
        &self,
        record: &JobRecord,
        progress: watch::Sender<Progress>,
        stop: watch::Receiver<bool>,
    ) -> impl std::future::Future<Output = Result<Outcome, JobError>> + Send {
        EpicService::transfer(self, record, progress, stop)
    }
}

/// Follow the host's games once a second.
pub async fn gaming_loop(shared: Arc<Shared>) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tick.tick().await;
        let _ = update_gaming(&shared).await;
    }
}

// Steam games keep Steam's own Proton.
/// GE-Proton upkeep: once a day the newest release is queued whatever the automatic
/// update setting, the grace periods end and versions unused for 30 days are removed; once a
/// minute the "Kept <version> for <title>" events written by launches are posted.
pub async fn tool_maintenance_loop(shared: Arc<Shared>) {
    use super::notifications::{Kind, Severity};
    let root = shared.stores.root.clone();
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    tick.tick().await;
    let mut daily: Option<Instant> = None;
    loop {
        tick.tick().await;
        shared.hosting.quiet.wait().await;
        tick.reset();
        let notices = blocking({
            let root = root.clone();
            move || mygs_runners::take_move_notices(&root)
        })
        .await;
        for notice in notices.unwrap_or_default() {
            let key = format!("tool-move:{}", mygs_library::sha256_hex(&notice));
            shared
                .notifications
                .post(&key, Kind::Event, Severity::Info, &notice, "", None);
        }
        if daily.is_some_and(|last| last.elapsed() < Duration::from_secs(24 * 60 * 60)) {
            continue;
        }
        daily = Some(Instant::now());
        let manager = shared.stores.tools.clone();
        if shared.options.network {
            let _ = manager.queue_automatic_updates().await;
        }
        let root = root.clone();
        let cleaned = blocking(move || -> Result<Vec<String>> {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs();
            mygs_runners::expire_move_grace(&root, now)?;
            manager.remove_unused_proton(&root, now)
        })
        .await;
        match cleaned {
            Ok(removed) if removed.is_empty() => {}
            Ok(removed) => mygs_library::log::line(
                "tool-moves",
                &format!("removed_unused count={}", removed.len()),
            ),
            Err(error) => mygs_library::log::line(
                "tool-moves",
                &format!(
                    "maintenance error={}",
                    mygs_library::log::redact(&format!("{error:#}"))
                ),
            ),
        }
    }
}

/// The games a change of the default Proton pins first (`compatibility.default_runtime`):
/// installed library games with a store id. Steam games keep Steam's own Proton selection,
/// so they are never pinned; emulator titles have other ids.
// A store-declared "keeps its own tools" fact would replace the source name.
pub(super) async fn pinnable_games(shared: &Arc<Shared>) -> Vec<String> {
    shared
        .library
        .0
        .lock()
        .await
        .games()
        .into_iter()
        .filter(|game| game.installed && game.source != crate::resolver::STEAM_SOURCE)
        .map(|game| game.id)
        .filter(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        .collect()
}

// Steam's existing single-flight sync, shared by store.sync and the account loop.
/// Steam's owned-library sync, joined with one already running. The catalogue reloads
/// before the reply when the sync changed Steam's library (`reload_after_sync`).
pub(super) async fn sync_steam(shared: &Arc<Shared>) -> Result<Value> {
    let service = shared.stores.steam_service().await?;
    let reloader = shared.clone();
    shared
        .stores
        .sync_slot("steam")
        .run(move || async move {
            let started = Instant::now();
            let before = library_mark(&reloader, "steam").await;
            let reply = service.request("sync", json!({})).await?;
            let synced = started.elapsed();
            let reload = reload_after_sync(&reloader, "steam", before).await;
            log_sync("steam", synced, started.elapsed(), reload);
            Ok(reply)
        })
        .await
}

// Epic's existing single-flight sync, shared by store.sync, the account loop and the Epic sign-in hook.
/// Epic's owned-library sync, joined with one already running, reloaded like Steam's.
pub(super) async fn sync_epic(shared: &Arc<Shared>) -> Result<Value> {
    let service = shared.stores.epic_service()?;
    let reloader = shared.clone();
    shared
        .stores
        .sync_slot("epic")
        .run(move || async move {
            let started = Instant::now();
            let before = library_mark(&reloader, "epic").await;
            let reply = service.request("sync", json!({})).await?;
            let synced = started.elapsed();
            let reload = reload_after_sync(&reloader, "epic", before).await;
            log_sync("epic", synced, started.elapsed(), reload);
            Ok(reply)
        })
        .await
}

/// How often the account loop checks the accounts.
const ACCOUNT_TICK: Duration = Duration::from_secs(15);

/// One store in the account loop: connected at the last tick, and when the loop last asked
/// for its periodic sync.
#[derive(Default)]
struct Tracked {
    was: bool,
    started: Option<Instant>,
}

// The stores with the host's single-flight sync (Steam and Epic) are the loop's.
/// Keeps each signed-in built-in store's session connected and syncs its owned library: at
/// host start, after each sign-in and every 15 minutes, whatever the Automatic updates
/// setting. A signed-out store gets none of it.
pub async fn account_loop(shared: Arc<Shared>) {
    // Let the host finish starting before the first sign-in.
    tokio::time::sleep(Duration::from_secs(5)).await;
    // Each kind of reconnect-check failure is logged once, not every 15 seconds.
    let mut logged = std::collections::BTreeSet::new();
    let mut tracked = std::collections::BTreeMap::new();
    loop {
        if shared.shutting_down.load(Ordering::SeqCst) {
            break;
        }
        account_tick(&shared, &mut tracked, &mut logged).await;
        tokio::time::sleep(ACCOUNT_TICK).await;
    }
}

/// One turn of the account loop over the stores that have the host's sync. Returns the
/// syncs it started.
async fn account_tick(
    shared: &Arc<Shared>,
    tracked: &mut std::collections::BTreeMap<String, Tracked>,
    logged: &mut std::collections::BTreeSet<String>,
) -> Vec<tokio::task::JoinHandle<()>> {
    use super::store_sync::due;
    let Ok(stores) = shared.stores.store_registry() else {
        return vec![];
    };
    let mut syncs = vec![];
    for id in stores.ids() {
        let Some(sync) = stores.policy(id.as_str()).ok().and_then(|p| p.sync) else {
            continue;
        };
        let store = id.as_str();
        shared.hosting.quiet.wait().await;
        let connected = connected(shared, store, logged).await;
        shared.hosting.quiet.wait().await;
        let now = Instant::now();
        let state = tracked.entry(store.to_owned()).or_default();
        if due(
            connected,
            state.was,
            state.started,
            shared.stores.sync_slot(store).finished(),
            now,
        ) {
            state.started = Some(now);
            let name = store.to_owned();
            syncs.push(tokio::spawn(async move {
                if let Err(error) = sync().await {
                    log_sync_failure(&name, &error);
                }
            }));
        }
        state.was = connected;
    }
    syncs
}

/// One account check. A signed-out store starts nothing: its session check runs only
/// with an account. Failures that are not the store's own answer are logged once per kind;
/// `logged` re-arms once a check answers.
async fn connected(
    shared: &Arc<Shared>,
    store: &str,
    logged: &mut std::collections::BTreeSet<String>,
) -> bool {
    let Ok(stores) = shared.stores.store_registry() else {
        return false;
    };
    if !super::store_ops::may_run(stores, store).await {
        shared.readiness.account(store, false);
        return false;
    }
    // The store's own session check, which also renews a session about to run out.
    match super::readiness::account_ready(shared, store).await {
        Ok(()) => {
            logged.clear();
            true
        }
        // The store answered that the session is not usable now; its check logs why.
        Err(error) if error.is::<mygs_store_contract::StoreError>() => {
            logged.clear();
            false
        }
        Err(error) => {
            let message = mygs_library::log::redact(&format!("{error:#}")).into_owned();
            if logged.len() < 32 && logged.insert(message.clone()) {
                mygs_library::log::line(
                    "stores",
                    &format!("{store} support did not start: {message}"),
                );
            }
            false
        }
    }
}

/// One store sync's timing: the store's own sync, then with the library reload (or not).
fn log_sync(store: &str, synced: Duration, elapsed: Duration, reload: &str) {
    mygs_library::log::line(
        "stores",
        &format!(
            "sync store={store} sync_ms={} reload={reload} elapsed_ms={}",
            synced.as_millis(),
            elapsed.as_millis()
        ),
    );
}

/// The store's synced library file as it is now (`store_sync::library_mark`).
async fn library_mark(shared: &Shared, store: &str) -> Option<String> {
    let path = shared.stores.root.join(store).join("library.json");
    blocking(move || super::store_sync::library_mark(&path)).await
}

/// After a store sync: the catalogue reloads unless the sync left the store's library as
/// the last reload after a sync read it; syncs ending close together share one reload.
/// Says which ("skipped" or "done").
async fn reload_after_sync(
    shared: &Arc<Shared>,
    store: &'static str,
    before: Option<String>,
) -> &'static str {
    let after = library_mark(shared, store).await;
    if shared.stores.marks.unchanged(store, &before, &after) {
        return "skipped";
    }
    let reloader = shared.clone();
    shared
        .stores
        .reloads
        .request(&format!("{store}-sync"), move |reasons| async move {
            reload_library(&reloader, &reasons).await;
        })
        .await;
    shared.stores.marks.reloaded(store, after);
    "done"
}

pub(super) fn log_sync_failure(store: &str, error: &anyhow::Error) {
    mygs_library::log::line(
        "stores",
        &format!(
            "{store} library sync failed: {}",
            mygs_library::log::redact(&format!("{error:#}"))
        ),
    );
}

/// One forwarded store operation.
pub async fn handle(shared: &Arc<Shared>, kind: &str, request: &Map<String, Value>) -> Value {
    let mut payload = request.clone();
    payload.remove("type");
    match dispatch(shared, kind, &Value::Object(payload)).await {
        Ok(result) => json!({"ok": true, "result": result}),
        Err(error) => super::errors::store_failure(kind, &error),
    }
}

async fn dispatch(shared: &Arc<Shared>, op: &str, p: &Value) -> Result<Value> {
    match op {
        op if op.starts_with("downloads.") => downloads_dispatch(shared, op, p).await,
        op if op.starts_with("steam.") => super::steam_control::dispatch(shared, op, p).await,
        op if op.starts_with("compatibility.") => {
            super::tool_ops::compatibility_dispatch(shared, op, p).await
        }
        _ => bail!("unknown-request"),
    }
}

pub(super) fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control))
        .with_context(|| format!("missing or invalid {key}"))
}
pub(super) fn token<'a>(p: &'a Value, key: &str) -> Result<&'a str> {
    let v = text(p, key)?;
    ensure!(
        v.len() <= 128
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b)),
        "invalid {key}"
    );
    Ok(v)
}
pub(super) fn host(v: &Value) -> &str {
    v["hostId"].as_str().unwrap_or("local")
}

/// The new catalogue before the reply, as the app's `reload-library` with `wait` did.
pub(super) async fn reload_library(shared: &Shared, reason: &str) {
    shared.library.reload_because(reason).await;
    super::control::publish_catalog(shared).await;
}

fn download_preferences(settings: mygs_downloads::Settings) -> Value {
    json!({"parallelDownloads":settings.max_parallel,"pauseWhileGaming":settings.pause_while_gaming,"automaticUpdates":settings.automatic_updates})
}

async fn downloads_dispatch(shared: &Arc<Shared>, op: &str, p: &Value) -> Result<Value> {
    ensure!(host(p) == "local", "Manage downloads on their host");
    let stores = &shared.stores;
    let scheduler = stores.download_scheduler()?;
    match op {
        "downloads.preferences.get" => Ok(download_preferences(scheduler.settings())),
        "downloads.preferences.save" => {
            let preferences = &p["preferences"];
            let settings = mygs_downloads::Settings {
                max_parallel: preferences["parallelDownloads"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .context("Choose a parallel download count")?,
                pause_while_gaming: preferences["pauseWhileGaming"]
                    .as_bool()
                    .context("Choose pause while gaming")?,
                automatic_updates: preferences["automaticUpdates"]
                    .as_bool()
                    .context("Choose automatic updates")?,
            };
            let saved = scheduler.save_settings(settings)?;
            stores.registry.set_settings(saved.clone());
            if saved.automatic_updates {
                super::tool_ops::schedule_tool_updates(shared);
                let epic = stores.epic_service()?;
                let shared = shared.clone();
                tokio::spawn(async move {
                    shared.hosting.quiet.wait().await;
                    if shared
                        .stores
                        .download_scheduler()
                        .is_ok_and(|scheduler| scheduler.settings().automatic_updates)
                    {
                        // A store the owner has not added updates nothing.
                        if shared
                            .stores
                            .store_registry()
                            .is_ok_and(|registry| registry.is_added("epic"))
                        {
                            let _ = epic.queue_automatic_updates().await;
                        }
                        shared.hosting.quiet.wait().await;
                        // A signed-out Steam starts no helper for this.
                        if let Ok(registry) = shared.stores.store_registry()
                            && super::store_ops::may_run(registry, "steam").await
                        {
                            let _ = sync_steam(&shared).await;
                        }
                    }
                });
            }
            Ok(download_preferences(saved))
        }
        // The app's receiver state; the host adds its own games. With `wait`, a starting
        // receiver or Cloud action gets the launch checkpoint.
        "downloads.activity" => {
            let receiver = p["gaming"]
                .as_bool()
                .context("Gaming activity must be a boolean")?;
            *lock(&stores.client_gaming) = receiver.then(Instant::now);
            update_gaming(shared).await?;
            if receiver && p["wait"] == true {
                checkpoint(&scheduler).await?;
            }
            Ok(json!({"ok":true}))
        }
        _ => bail!("Unknown downloads action"),
    }
}

// The standalone Steam runtime setup is Steam-only (steam.runtime.* and the Steam store's runtime actions).
/// The standalone Steam runtime setup (`steam.runtime.*` and the Steam store's runtime
/// actions).
pub(super) async fn steam_runtime(shared: Weak<Shared>, operation: &str) -> Result<Value> {
    let shared = shared.upgrade().context("The host is stopping")?;
    let _ = shared.stores.download_scheduler()?;
    match operation {
        "runtime.status" => Ok(mygs_store_steam::standalone::package::status().await),
        "runtime.setup" => mygs_store_steam::standalone::package::setup().await,
        "runtime.pause" => mygs_store_steam::standalone::package::pause().await,
        "runtime.resume" => mygs_store_steam::standalone::package::resume().await,
        "runtime.cancel" => mygs_store_steam::standalone::package::cancel().await,
        _ => bail!("Unknown Steam support action"),
    }
}

/// A sign-out waits for the host: no host operation, no game running or starting. `store` is
/// the name the refusal shows.
pub(super) async fn idle_for_sign_out(shared: &Arc<Shared>, store: &str) -> Result<()> {
    sign_out_refusal(crate::operations::active(), false, store)?;
    // The app checks its own receiver and starting game before forwarding.
    let playing = blocking({
        let shared = shared.clone();
        move || shared.local_running() || super::control::streamed_game_running(&shared)
    })
    .await;
    sign_out_refusal(
        false,
        playing || shared.stores.starting.load(Ordering::SeqCst) != 0,
        store,
    )
}

/// The refusal of a sign-out while environment preparation runs or a game runs or starts:
/// a typed conflict (`busy`), not `host-busy`, which opens the desktop's launch dialog.
pub(super) fn sign_out_refusal(environment: bool, playing: bool, store: &str) -> Result<()> {
    if environment {
        return Err(super::store_ops::busy(
            "Finish or cancel environment preparation before signing out",
        ));
    }
    if playing {
        return Err(super::store_ops::busy(&format!(
            "Stop the game before signing out of {store}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_stopped_or_failed_download_reloads_the_library_a_stopped_uninstall_does_not() {
        use mygs_downloads::ErrorCategory;
        let failed = || {
            Err(JobError {
                retry_after: None,
                category: ErrorCategory::Temporary,
                code: None,
                message: "failed".into(),
                cause: "failed".into(),
                input: None,
            })
        };
        for kind in [JobKind::Download, JobKind::Update, JobKind::Repair] {
            assert!(
                super::library_may_have_changed(kind, &Ok(Outcome::Stopped)),
                "{kind:?}"
            );
            assert!(super::library_may_have_changed(kind, &failed()), "{kind:?}");
            assert!(super::library_may_have_changed(
                kind,
                &Ok(Outcome::Completed(Value::Null))
            ));
        }
        assert!(!super::library_may_have_changed(
            JobKind::Uninstall,
            &Ok(Outcome::Stopped)
        ));
        assert!(super::library_may_have_changed(
            JobKind::Uninstall,
            &failed()
        ));
    }
    use super::*;

    /// Before `start` registered the stores, callers get a typed error, not an empty registry.
    /// The sign-out refusals are typed conflicts (`busy`), never `host-busy`, which opens
    /// the desktop's launch dialog. Their sentences are unchanged.
    #[test]
    fn sign_out_refusals_are_typed_busy() {
        use mygs_store_contract::{ErrorCategory, StoreError, codes};
        for (environment, playing, sentence) in [
            (
                true,
                false,
                "Finish or cancel environment preparation before signing out",
            ),
            (false, true, "Stop the game before signing out of Steam"),
        ] {
            let error = sign_out_refusal(environment, playing, "Steam").unwrap_err();
            assert_eq!(error.to_string(), sentence);
            let typed = error.downcast_ref::<StoreError>().expect("typed refusal");
            assert_eq!(
                (typed.category, typed.code.as_str()),
                (ErrorCategory::Conflict, codes::BUSY)
            );
        }
        sign_out_refusal(false, false, "Steam").unwrap();
    }

    #[test]
    fn an_unregistered_registry_is_a_typed_error() {
        let dir = tempfile::tempdir().unwrap();
        let stores = Stores::new(
            dir.path().join("config/mygs"),
            &dir.path().join("data"),
            None,
        )
        .unwrap();
        let error = stores.store_registry().err().expect("no registry yet");
        let typed = error
            .downcast_ref::<mygs_store_contract::StoreError>()
            .unwrap();
        assert_eq!(
            (typed.category, typed.code.as_str()),
            (
                mygs_store_contract::ErrorCategory::Internal,
                mygs_store_contract::codes::STORE_FAILED
            )
        );
    }

    /// The registry's Steam worker without a host around it.
    struct Steam(SteamService);
    impl Worker for Steam {
        fn start(
            &self,
            record: &JobRecord,
            progress: watch::Sender<Progress>,
            stop: watch::Receiver<bool>,
        ) -> WorkFuture {
            let (service, record) = (self.0.clone(), record.clone());
            Box::pin(async move { service.transfer(&record, progress, stop).await })
        }
    }

    /// The helper dies halfway through a download and the host restarts; the job
    /// keeps its progress and resumes from the helper's staged data.
    #[tokio::test]
    async fn a_killed_helper_and_a_restarted_registry_lose_no_progress() {
        use crate::operations::transfers::Registry;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let helper = dir.path().join("helper.py");
        std::fs::write(
            &helper,
            r#"#!/usr/bin/env python3
import sys,json,os,time
root=os.environ['MYGS_STEAM_ROOT']
staged=os.path.join(root,'staged')
for line in sys.stdin:
 r=json.loads(line);op=r['operation'];p=r['payload']
 if op=='install':
  done=int(open(staged).read()) if os.path.exists(staged) else 0
  open(os.path.join(root,'starts'),'a').write(str(done)+'\n')
  while done<1000:
   done+=50
   open(staged,'w').write(str(done))
   print(json.dumps({'event':'progress','request_id':r['id'],'progress':done/1000,'message':'Downloading game files','downloaded_bytes':done,'total_bytes':1000,'bytes_per_second':500}),flush=True)
   if done==500 and not os.path.exists(os.path.join(root,'crashed')):
    open(os.path.join(root,'crashed'),'w').write('1')
    os._exit(9)
   time.sleep(0.01)
  out={'app_id':p['appId'],'title':'Fixture','installed':True,'install_path':p['installDir'],'platform':'linux','install_size':1000}
 elif op=='status': out={'available':True,'authenticated':False}
 else: out={}
 print(json.dumps({'id':r['id'],'ok':True,'result':out}),flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let steam_root = dir.path().join("config/mygs/steam");
        let jobs = dir.path().join("data/mygs/jobs");
        let open = || {
            let registry =
                Registry::open(jobs.clone(), Default::default(), Arc::new(SystemClock)).unwrap();
            let service = SteamService::new(steam_root.clone(), helper.clone()).unwrap();
            for kind in [JobKind::Download, JobKind::Update] {
                registry.register_worker("steam", kind, Arc::new(Steam(service.clone())));
            }
            (registry, service)
        };
        let until = |registry: &Registry, id: &str, done: &dyn Fn(&JobRecord) -> bool| {
            registry.get(id).filter(|r| done(r))
        };
        let (registry, service) = open();
        let install = dir.path().join("games/620");
        let id = registry
            .submit(
                JobKind::Download,
                "steam",
                Some("steam:620".into()),
                None,
                None,
                json!({"operation":"install","appId":"620","request":{"appId":"620","installDir":install}}),
            )
            .unwrap()
            .id;
        let crashed = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(record) = until(&registry, &id, &|r| {
                    matches!(r.phase, JobPhase::WaitingRetry { .. })
                }) {
                    break record;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the helper crash becomes a temporary failure");
        assert_eq!(crashed.last_error, Some(ErrorCategory::Temporary));
        assert_eq!(crashed.progress.done, Some(500));
        // Host exit while the job waits to retry, then a new host.
        registry.shutdown().await;
        service.shutdown().await;
        drop(registry);
        let (registry, service) = open();
        let resumed = registry.get(&id).unwrap();
        assert_eq!(resumed.progress.done, Some(500), "stored progress survives");
        let finished = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(record) = until(&registry, &id, &|r| r.phase.finished()) {
                    break record;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the job resumes and completes");
        assert_eq!(finished.phase, JobPhase::Completed);
        assert_eq!(finished.progress.done, Some(1000));
        // The second helper continued from the staged data, not from zero.
        assert_eq!(
            std::fs::read_to_string(steam_root.join("starts")).unwrap(),
            "0\n500\n"
        );
        service.shutdown().await;
    }

    /// Counts the store's session checks (`get_ready(None)`); everything else is the test
    /// store's.
    struct Counting(
        mygs_store_contract::testing::TestStore,
        Arc<std::sync::atomic::AtomicUsize>,
        /// Games asked to be got ready.
        Arc<Mutex<Vec<String>>>,
    );

    impl mygs_store_contract::Store for Counting {
        fn identity(&self) -> mygs_store_contract::StoreIdentity {
            self.0.identity()
        }
        fn capabilities(&self) -> mygs_store_contract::Capabilities {
            self.0.capabilities()
        }
        fn account(&self) -> mygs_store_contract::StoreResult<mygs_store_contract::Account> {
            self.0.account()
        }
        fn sign_in_step(
            &self,
            input: mygs_store_contract::SignInInput,
        ) -> mygs_store_contract::StoreResult<mygs_store_contract::SignInStep> {
            self.0.sign_in_step(input)
        }
        fn sign_out(&self) -> mygs_store_contract::StoreResult<()> {
            self.0.sign_out()
        }
        fn library(&self) -> mygs_store_contract::StoreResult<Vec<mygs_store_contract::StoreGame>> {
            self.0.library()
        }
        fn sync(&self) -> mygs_store_contract::StoreResult<()> {
            self.0.sync()
        }
        fn plan_install(
            &self,
            request: &mygs_store_contract::InstallRequest,
        ) -> mygs_store_contract::StoreResult<mygs_store_contract::InstallPlan> {
            self.0.plan_install(request)
        }
        fn job_worker(
            &self,
            action: mygs_store_contract::JobAction,
        ) -> mygs_store_contract::StoreResult<Arc<dyn mygs_store_contract::JobWorker>> {
            self.0.job_worker(action)
        }
        fn route_facts(
            &self,
            game: &str,
            evidence: &[mygs_store_contract::EvidenceRecord],
        ) -> mygs_store_contract::StoreResult<mygs_store_contract::RouteFacts> {
            self.0.route_facts(game, evidence)
        }
        fn readiness(
            &self,
            request: &mygs_store_contract::LaunchRequest,
        ) -> mygs_store_contract::StoreResult<mygs_store_contract::Readiness> {
            self.0.readiness(request)
        }
        fn recipe(
            &self,
            request: &mygs_store_contract::LaunchRequest,
        ) -> mygs_store_contract::StoreResult<mygs_store_contract::LaunchRecipe> {
            self.0.recipe(request)
        }
        fn get_ready(
            &self,
            game: Option<&str>,
            stop: &dyn mygs_store_contract::StopSignal,
        ) -> mygs_store_contract::StoreResult<()> {
            match game {
                None => {
                    self.1.fetch_add(1, Ordering::SeqCst);
                }
                Some(game) => lock(&self.2).push(game.into()),
            }
            self.0.get_ready(game, stop)
        }
        fn prepares(&self, _: &str) -> bool {
            true
        }
        fn cloud(
            &self,
            game: &str,
            request: mygs_store_contract::CloudRequest,
        ) -> mygs_store_contract::StoreResult<mygs_store_contract::CloudState> {
            self.0.cloud(game, request)
        }
        fn extras(
            &self,
            game: Option<&str>,
        ) -> mygs_store_contract::StoreResult<mygs_page::Description> {
            self.0.extras(game)
        }
        fn extra_action(
            &self,
            game: Option<&str>,
            action: &str,
            input: Value,
        ) -> mygs_store_contract::StoreResult<Value> {
            self.0.extra_action(game, action, input)
        }
    }

    /// A signed-out store gets no session check and no sync from the account loop,
    /// from a library reload or from `store.sync`; signing in starts both, signing out stops
    /// them again.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_account_loop_runs_nothing_for_a_signed_out_store() {
        use super::super::store_ops::dispatch as dispatch_store;
        use super::super::store_ops::tests::{page_host_for, registered_host, sign_in};
        use super::super::store_registry::HostPolicy;
        use std::sync::atomic::AtomicUsize;
        let (checks, syncs) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let ready = Arc::new(Mutex::new(Vec::new()));
        let policy = HostPolicy {
            sync: Some(Arc::new({
                let syncs = syncs.clone();
                move || {
                    syncs.fetch_add(1, Ordering::SeqCst);
                    Box::pin(async { Ok(json!({})) })
                }
            })),
            ..HostPolicy::default()
        };
        let store = Counting(
            mygs_store_contract::testing::TestStore::new(),
            checks.clone(),
            ready.clone(),
        );
        let fixture = registered_host(Box::new(store), policy, false, false);
        let shared = page_host_for(&fixture).await;
        let (mut tracked, mut logged) = Default::default();
        let mut tick = async || {
            for sync in account_tick(&shared, &mut tracked, &mut logged).await {
                sync.await.unwrap();
            }
        };
        let counts = || (checks.load(Ordering::SeqCst), syncs.load(Ordering::SeqCst));
        tick().await;
        tick().await;
        shared.library.reload_because("test").await;
        dispatch_store(&fixture, "store.sync", &json!({"store":"test"}))
            .await
            .unwrap();
        assert_eq!(counts(), (0, 0), "signed out: nothing runs");
        assert!(!shared.readiness.account_ready("test"));

        // The last played game that a store can prepare is got ready with the account, no
        // page opened. Of the two played after it one is no store's and one is not installed.
        shared.library.reload_because("test").await;
        let beta = mygs_library::sha256_hex("test:beta");
        let removed = mygs_library::sha256_hex("test:alpha");
        let other = {
            let games = shared.library.0.lock().await.games();
            let other = games.iter().find(|game| game.source == "local").unwrap();
            other.id.clone()
        };
        for (game, at) in [
            (beta.clone(), 1_800_000_000),
            (other, 1_800_001_000),
            (removed, 1_800_002_000),
        ] {
            shared
                .library
                .with_play(move |play| {
                    play.start(&game, at, None, "h").unwrap();
                    play.end(&game, at + 10).unwrap();
                })
                .await
                .unwrap();
        }
        assert!(lock(&ready).is_empty());
        sign_in(&fixture).await;
        tick().await;
        assert_eq!(counts(), (1, 1), "a sign-in checks the session and syncs");
        assert!(shared.readiness.account_ready("test"));
        let got_ready = async |games: &[&str]| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while lock(&ready).len() < games.len() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "nothing was got ready"
                );
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            assert_eq!(*lock(&ready), games);
        };
        got_ready(&["beta"]).await;

        // A paired device opens the game's page: the same as this host's own app.
        shared
            .library
            .set_store_registry(shared.stores.store_registry().unwrap())
            .await;
        shared.library.reload_because("test").await;
        let page = format!("/mygs/v1/games/{beta}/opened");
        let unknown = format!("/mygs/v1/games/{}/opened", "0f".repeat(32));
        let ask = async |method: &str, path: &str, paired: bool| {
            let mut request = json!({"method": method, "path": path});
            if paired {
                request["client"] =
                    json!({"id": "11111111-2222-4333-8444-555555555555", "name": "Phone"});
            }
            super::super::api::handle(&shared, &request, None)
                .await
                .status
        };
        assert_eq!(ask("POST", &page, false).await, 403);
        assert_eq!(ask("GET", &page, true).await, 405);
        assert_eq!(ask("POST", &unknown, true).await, 404);
        // Reading the library or the game's values opens no page.
        for path in ["/mygs/v1/library", &page.replace("opened", "device-values")] {
            assert_eq!(ask("GET", path, true).await, 200, "{path}");
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        got_ready(&["beta"]).await;
        assert_eq!(ask("POST", &page, true).await, 204);
        got_ready(&["beta", "beta"]).await;
        // It leaves the page again; only the page that is open can be left.
        assert_eq!(ask("DELETE", &page, true).await, 204);
        assert!(
            shared
                .readiness
                .left("test", "beta", std::time::Instant::now())
        );
        assert!(
            !shared
                .readiness
                .left("test", "alpha", std::time::Instant::now())
        );

        dispatch_store(&fixture, "store.sign-out", &json!({"store":"test"}))
            .await
            .unwrap();
        tick().await;
        assert_eq!(counts(), (1, 1), "signed out again: nothing runs");
        assert!(!shared.readiness.account_ready("test"));
    }

    /// With MyGS's Steam signed out, a game the Steam app installed is listed from
    /// local files and its launch through the Steam client is accepted; MyGS's Steam support
    /// (helper and core) is never built.
    #[tokio::test]
    async fn a_steam_app_game_stays_while_steam_is_signed_out() {
        use super::super::store_ops::tests::{page_host_for, registered_host};
        use super::super::store_registry::HostPolicy;
        use crate::host_library::Viewer;
        use crate::resolver::STEAM_SOURCE;
        use std::os::unix::fs::PermissionsExt;
        let fixture = registered_host(
            Box::new(mygs_store_contract::testing::TestStore::new()),
            HostPolicy {
                library_source: Some(STEAM_SOURCE.into()),
                legacy_catalogue: true,
                ..HostPolicy::default()
            },
            false,
            false,
        );
        let shared = page_host_for(&fixture).await;
        let root = shared
            .options
            .library
            .launcher_ini
            .parent()
            .unwrap()
            .to_path_buf();
        let apps = root.join("steam-library/steamapps");
        let cwd = apps.join("common/620");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(
            apps.join("appmanifest_620.acf"),
            r#""AppState" { "appid" "620" "name" "Portal 2" "installdir" "620" "StateFlags" "4" }"#,
        )
        .unwrap();
        let executable = cwd.join("game");
        std::fs::write(&executable, "").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let recipes = root.join("recipes.json");
        std::fs::write(
            &recipes,
            json!({"620": {"executable": executable, "cwd": cwd, "args": []}}).to_string(),
        )
        .unwrap();
        std::fs::write(
            &shared.options.library.launcher_ini,
            format!(
                "[Launcher]\nsteam_roots={}\nsteam_recipes={}\n",
                root.join("steam-library").display(),
                recipes.display()
            ),
        )
        .unwrap();
        assert!(!shared.stores.root.join("steam/session.json").exists());
        shared.library.reload_because("test").await;
        let game = mygs_library::sha256_hex(&format!("{STEAM_SOURCE}:620"));
        let listed = shared.library.0.lock().await.games();
        assert!(
            listed.iter().any(|g| g.id == game && g.installed),
            "the Steam app's game is listed"
        );
        let owner = Viewer {
            client: "",
            paired: false,
        };
        shared
            .check_launch_action(&game, "steam-client", owner)
            .await
            .unwrap_or_else(|error| panic!("refused: {}", error.code));
        assert!(
            shared.stores.steam.lock().await.is_none(),
            "no MyGS Steam support"
        );
    }
}
