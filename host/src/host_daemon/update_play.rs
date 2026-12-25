//! "Update and play": the update goes first in the queue and the game starts
//! once it has finished. A failed or cancelled update leaves its message for the launch strip.
//!
//! Epic asks first (its launch choice, with Play offline). Any other store's game whose store
//! reports an update starts this way on every local launch. A store whose own client applies
//! the update when the game starts through it (`update-by-client`) starts the launch at once;
//! the launch strip follows that update through `Store::client_update`.
use super::{Shared, lock};
use crate::operations::transfers::Registry;
use anyhow::{Context, Result};
use mygs_downloads::{JobPhase, JobRecord};
use mygs_store_contract::{Capability, InstallState, JobProgress};
use serde_json::{Value, json};
use std::sync::{Arc, Weak};
use std::time::Duration;

/// The update a launch waits for.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub game: String,
    /// Empty while the update is being queued.
    pub job: String,
    pub error: Option<String>,
    /// Where the game starts: the newest Update and play press decides.
    pub target: Option<crate::StreamTarget>,
    /// The update finished and the game is being started: that start is not a new press.
    pub starting: bool,
}

/// A local launch that started while the store's own client applies the update.
#[derive(Clone, Debug, PartialEq)]
pub struct ClientUpdate {
    /// The library game id.
    pub game: String,
    pub store: String,
    /// The game's id in its store.
    pub source_id: String,
    pub progress: Option<f64>,
}

/// The store left the update to its own client (`update-by-client`).
pub(super) fn by_client(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<mygs_store_contract::StoreError>()
        .is_some_and(|e| e.code == mygs_store_contract::codes::UPDATE_BY_CLIENT)
}

/// Moves job `id` before every other unfinished job.
pub(super) fn queue_first(registry: &Registry, id: &str) -> Result<()> {
    let first = registry
        .list()
        .into_iter()
        .find(|r| !r.phase.finished())
        .context("The update was not queued")?;
    if first.id != id {
        registry.reorder(id, Some(&first.id))?;
    }
    Ok(())
}

#[derive(Debug, PartialEq)]
pub(super) enum Step {
    Wait,
    Play,
    Failed(String),
}

pub(super) fn step(record: Option<&JobRecord>) -> Step {
    match record {
        None => Step::Failed("The update was removed".into()),
        // It stays resumable in Downloads, but only the owner can move it on.
        Some(JobRecord {
            phase: JobPhase::NeedsOwner { fix, .. },
            ..
        }) => Step::Failed(fix.clone()),
        Some(r) if !r.phase.finished() => Step::Wait,
        Some(r) if r.phase == JobPhase::Completed => Step::Play,
        Some(r) if r.phase == JobPhase::Cancelled => Step::Failed("Update cancelled".into()),
        Some(r) if r.status.is_empty() => Step::Failed("The update did not finish".into()),
        Some(r) => Step::Failed(r.status.clone()),
    }
}

/// `local_game_update` of the host status: the waiting launch, its update's progress, or
/// why the update ended. An update the store's client applies has no job.
pub(super) fn status(shared: &Shared) -> Value {
    let Some(pending) = lock(&shared.stores.update_play).clone() else {
        return match lock(&shared.stores.client_update).as_ref() {
            Some(client) => client_status(client),
            None => Value::Null,
        };
    };
    let progress = shared
        .stores
        .registry()
        .get(&pending.job)
        .and_then(|r| r.progress.fraction);
    json!({"game": pending.game, "job": pending.job, "progress": progress, "error": pending.error})
}

fn client_status(client: &ClientUpdate) -> Value {
    json!({"game": client.game, "job": null, "progress": client.progress, "error": null})
}

/// A new launch replaces an update that already ended.
pub(super) fn clear_ended(shared: &Shared) {
    let mut pending = lock(&shared.stores.update_play);
    if pending.as_ref().is_some_and(|p| p.error.is_some()) {
        *pending = None;
    }
}

/// Cancel on the launch strip while the update runs: the game will not start after it.
pub(super) fn cancel(shared: &Shared, game: &str) -> Value {
    let mut pending = lock(&shared.stores.update_play);
    if !pending.as_ref().is_some_and(|p| p.game == game) {
        return super::control::fail("Game preparation is no longer active");
    }
    *pending = None;
    json!({"ok": true})
}

/// The launch of `game` is the start that follows its finished update.
pub(super) fn restarting(shared: &Shared, game: &str) -> bool {
    lock(&shared.stores.update_play)
        .as_ref()
        .is_some_and(|p| p.game == game && p.starting)
}

/// One launch waits for its update at a time, so a second never silently drops the first.
/// Takes the slot for `game` before its update is queued; `Err` is the reply when a launch
/// already waits: the same game keeps its update and takes the new target, another is refused.
fn reserve(
    slot: &mut Option<Pending>,
    game: &str,
    target: Option<crate::StreamTarget>,
) -> Result<(), Value> {
    if let Some(pending) = slot.as_mut().filter(|p| p.error.is_none()) {
        if pending.game != game {
            return Err(super::control::fail(
                "Another game is waiting for its update",
            ));
        }
        pending.target = target;
        return Err(json!({"ok": true, "game": game, "phase": "updating", "job": pending.job}));
    }
    *slot = Some(Pending {
        game: game.into(),
        job: String::new(),
        error: None,
        target,
        starting: false,
    });
    Ok(())
}

/// Fills in the queued `job` when the reservation for `game` still stands, or frees the
/// slot on `None`. `false`: the launch was cancelled meanwhile.
fn queued(slot: &mut Option<Pending>, game: &str, job: Option<&str>) -> bool {
    let Some(pending) = slot
        .as_mut()
        .filter(|p| p.game == game && p.job.is_empty() && p.error.is_none())
    else {
        return false;
    };
    match job {
        Some(job) => pending.job = job.into(),
        None => *slot = None,
    }
    true
}

/// Reserves the slot, queues the update with `queue`, and follows its job. `None`: there is
/// no job to wait for (the store's client applies the update), and the launch starts now.
async fn wait_for_update(
    shared: &Arc<Shared>,
    game: &str,
    target: Option<crate::StreamTarget>,
    queue: impl std::future::Future<Output = Result<Option<String>>>,
) -> Option<Value> {
    if let Err(reply) = reserve(&mut lock(&shared.stores.update_play), game, target) {
        return Some(reply);
    }
    let job = match queue.await {
        Ok(Some(job)) => job,
        Ok(None) => {
            queued(&mut lock(&shared.stores.update_play), game, None);
            return None;
        }
        Err(error) => {
            queued(&mut lock(&shared.stores.update_play), game, None);
            return Some(super::control::fail(format!("{error:#}")));
        }
    };
    if !queued(&mut lock(&shared.stores.update_play), game, Some(&job)) {
        return Some(super::control::fail("Game preparation is no longer active"));
    }
    tokio::spawn(follow(Arc::downgrade(shared), game.to_owned(), job.clone()));
    Some(json!({"ok": true, "game": game, "phase": "updating", "job": job}))
}

pub(super) async fn update_and_play(
    shared: &Arc<Shared>,
    game: &str,
    target: Option<crate::StreamTarget>,
) -> Value {
    let app = shared
        .library
        .0
        .lock()
        .await
        .games()
        .into_iter()
        // Epic "Update and play" stays host code.
        .find(|g| g.id == game && g.source == crate::resolver::EPIC_SOURCE && g.installed)
        .map(|g| g.source_id);
    let Some(app) = app else {
        return super::control::fail("Unknown launch action.");
    };
    let queue = async { shared.stores.epic_update_first(&app).await.map(Some) };
    wait_for_update(shared, game, target, queue)
        .await
        .unwrap_or_else(|| super::control::fail("Epic did not queue the update"))
}

/// The store and store game id of `game` when its store reports an update for it and can
/// apply updates (`Capability::Update`): a local launch of it updates first.
pub(super) async fn store_update(shared: &Arc<Shared>, game: &str) -> Option<(String, String)> {
    let (source, id) = shared
        .library
        .0
        .lock()
        .await
        .games()
        .into_iter()
        .find(|g| g.id == game && g.installed)
        .map(|g| (g.source, g.source_id))?;
    // Epic keeps its own update choice with Play offline.
    if source == crate::resolver::EPIC_SOURCE {
        return None;
    }
    let stores = shared.stores.store_registry().ok()?;
    let store = stores.by_library_source(&source)?.to_string();
    let wanted = id.clone();
    let pending = super::store_ops::with_store(stores, store.clone(), move |s| {
        if !s.capabilities().supports(Capability::Update) {
            return Ok(false);
        }
        Ok(s.library()?
            .iter()
            .any(|g| g.id == wanted && g.install == InstallState::UpdateAvailable))
    })
    .await;
    match pending {
        Ok(true) => Some((store, id)),
        Ok(false) => None,
        Err(error) => {
            mygs_library::log::line(
                "launch",
                &format!(
                    "game={} update check skipped: {error:#}",
                    mygs_library::log::short_id(game)
                ),
            );
            None
        }
    }
}

/// The update `game`'s store client applies now (`Store::client_update`), for a streamed
/// launch that waits for it. `None` when there is none or it cannot be read.
pub(super) async fn client_progress(
    shared: &Arc<Shared>,
    game: &str,
) -> Result<Option<JobProgress>> {
    let Some((source, id)) = shared
        .library
        .0
        .lock()
        .await
        .games()
        .into_iter()
        .find(|g| g.id == game)
        .map(|g| (g.source, g.source_id))
    else {
        return Ok(None);
    };
    let stores = shared.stores.store_registry()?;
    let Some(store) = stores
        .by_library_source(&source)
        .map(|store| store.to_string())
    else {
        return Ok(None);
    };
    super::store_ops::with_store(stores, store, move |s| s.client_update(&id)).await
}

/// A local launch of a game with a store update: `Some` is the reply while the update runs
/// first, `None` starts the launch now because the store's own client applies the update.
pub(super) async fn store_update_and_play(
    shared: &Arc<Shared>,
    game: &str,
    store: &str,
    id: &str,
    target: Option<crate::StreamTarget>,
) -> Option<Value> {
    let queue = shared.stores.update_first(store, id);
    wait_for_update(shared, game, target, queue).await
}

/// The launch of `game` started while the store's client applies its update: the launch
/// strip shows that update's progress until it ends or the launch does.
pub(super) fn client_updating(shared: &Arc<Shared>, game: &str, store: &str, id: &str) {
    *lock(&shared.stores.client_update) = Some(ClientUpdate {
        game: game.into(),
        store: store.into(),
        source_id: id.into(),
        progress: None,
    });
    tokio::spawn(follow_client(Arc::downgrade(shared), game.to_owned()));
}

/// One look at the client's update. `false`: it ended (no update left, or the launch ended),
/// and the slot is free.
fn client_step(
    slot: &mut Option<ClientUpdate>,
    game: &str,
    launching: bool,
    update: Option<JobProgress>,
) -> bool {
    let Some(client) = slot.as_mut().filter(|c| c.game == game) else {
        return false;
    };
    match update.filter(|_| launching) {
        Some(progress) => {
            client.progress = progress.fraction;
            true
        }
        None => {
            *slot = None;
            false
        }
    }
}

async fn follow_client(shared: Weak<Shared>, game: String) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let Some((store, id)) = lock(&shared.stores.client_update)
            .as_ref()
            .filter(|c| c.game == game)
            .map(|c| (c.store.clone(), c.source_id.clone()))
        else {
            return;
        };
        let local = shared.local.snapshot();
        let launching = local.id == game && local.process_running;
        let update = match shared.stores.store_registry() {
            Ok(stores) if launching => {
                match super::store_ops::with_store(stores, store, move |s| s.client_update(&id))
                    .await
                {
                    Ok(update) => update,
                    // A manifest Steam is rewriting is no news, not the update's end.
                    Err(_) => continue,
                }
            }
            _ => None,
        };
        if !client_step(
            &mut lock(&shared.stores.client_update),
            &game,
            launching,
            update,
        ) {
            return;
        }
    }
}

/// A named future type: `start_local_game` reaches this module again, and an opaque
/// recursive future cannot be shown to be `Send`.
fn start(
    shared: Arc<Shared>,
    request: Value,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Value> + Send>> {
    Box::pin(async move {
        let request = request.as_object().cloned().unwrap_or_default();
        super::control::start_local_game(&shared, &request).await
    })
}

async fn follow(shared: Weak<Shared>, game: String, job: String) {
    let ours = |p: &Option<Pending>| p.as_ref().is_some_and(|p| p.job == job);
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let Some(target) = lock(&shared.stores.update_play)
            .as_ref()
            .filter(|p| p.job == job)
            .map(|p| p.target)
        else {
            return;
        };
        let failed = match step(shared.stores.registry().get(&job).as_ref()) {
            Step::Wait => continue,
            Step::Failed(error) => error,
            Step::Play => {
                let mut request =
                    json!({"type": "start-local-game", "game": game, "preparation_progress": true});
                if let Some(target) = target {
                    request["stream_target"] = json!(target);
                }
                if let Some(pending) = lock(&shared.stores.update_play)
                    .as_mut()
                    .filter(|p| p.job == job)
                {
                    pending.starting = true;
                }
                let reply = start(shared.clone(), request).await;
                if reply["ok"] == true {
                    let mut pending = lock(&shared.stores.update_play);
                    if ours(&pending) {
                        *pending = None;
                    }
                    return;
                }
                super::errors::reply_message(&reply)
                    .unwrap_or("Game did not start")
                    .to_owned()
            }
        };
        mygs_library::log::line(
            "launch",
            &format!(
                "game={} update-and-play ended: {failed}",
                mygs_library::log::short_id(&game)
            ),
        );
        let mut pending = lock(&shared.stores.update_play);
        if ours(&pending) {
            *pending = Some(Pending {
                game,
                job,
                error: Some(failed),
                target,
                starting: false,
            });
        }
        return;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operations::transfers::{SystemClock, WorkFuture, Worker};
    use mygs_downloads::{JobKind, Outcome, Progress};
    use tokio::sync::watch;

    struct Waits;
    impl Worker for Waits {
        fn start(
            &self,
            _: &JobRecord,
            _: watch::Sender<Progress>,
            mut stop: watch::Receiver<bool>,
        ) -> WorkFuture {
            Box::pin(async move {
                let _ = stop.wait_for(|s| *s).await;
                Ok(Outcome::Stopped)
            })
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_update_goes_before_every_waiting_job() {
        let temp = tempfile::tempdir().unwrap();
        let registry = Registry::open(
            temp.path().into(),
            mygs_downloads::Settings {
                max_parallel: 1,
                ..Default::default()
            },
            Arc::new(SystemClock),
        )
        .unwrap();
        registry.register_worker("epic", JobKind::Download, Arc::new(Waits));
        registry.register_worker("epic", JobKind::Update, Arc::new(Waits));
        let submit = |kind| {
            registry
                .submit(kind, "epic", None, None, None, json!({}))
                .unwrap()
                .id
        };
        let (a, b, update) = (
            submit(JobKind::Download),
            submit(JobKind::Download),
            submit(JobKind::Update),
        );
        queue_first(&registry, &update).unwrap();
        let order: Vec<String> = registry.list().into_iter().map(|r| r.id).collect();
        assert_eq!(order, [update.clone(), a, b]);
        queue_first(&registry, &update).unwrap();
        assert_eq!(registry.list()[0].id, update);
        registry.shutdown().await;
    }

    #[test]
    fn a_second_update_and_play_never_drops_the_waiting_launch() {
        let tv = Some(crate::StreamTarget {
            quality: None,
            aspect: None,
            fullscreen: None,
            hide_cursor: None,
            refresh_rate: None,
            vrr: None,
            follow_game: false,
            screen: None,
            width: 1920,
            height: 1080,
            fps: 60,
        });
        let mut slot = None;
        assert_eq!(reserve(&mut slot, "a", None), Ok(()));
        // Another game pressed while "a" is still being queued is refused, not queued too.
        assert_eq!(reserve(&mut slot, "b", None).unwrap_err()["ok"], false);
        assert!(queued(&mut slot, "a", Some("epic-1")));
        assert_eq!(reserve(&mut slot, "b", None).unwrap_err()["ok"], false);
        // The same game keeps its update and starts where the newest press asked.
        assert_eq!(
            reserve(&mut slot, "a", tv),
            Err(json!({"ok": true, "game": "a", "phase": "updating", "job": "epic-1"}))
        );
        assert_eq!(slot.as_ref().unwrap().target, tv);
        // An ended update gives the slot to the next press.
        slot.as_mut().unwrap().error = Some("failed".into());
        assert_eq!(reserve(&mut slot, "b", None), Ok(()));
        // A cancel while queueing wins; a failed queueing frees the slot.
        slot = None;
        assert!(!queued(&mut slot, "b", Some("epic-2")));
        assert_eq!(reserve(&mut slot, "b", None), Ok(()));
        assert!(queued(&mut slot, "b", None));
        assert_eq!(slot, None);
    }

    #[test]
    fn the_game_starts_only_after_a_completed_update() {
        let mut record = JobRecord {
            id: "epic-1".into(),
            kind: JobKind::Update,
            store: "epic".into(),
            game_id: None,
            title: None,
            cover: None,
            created: 0,
            updated: 0,
            order: 0,
            phase: JobPhase::Running,
            status: String::new(),
            progress: Progress::default(),
            last_error: None,
            last_error_code: None,
            last_error_input: None,
            history: vec![],
            payload: Value::Null,
            stage: None,
            extension: None,
            step: None,
        };
        assert_eq!(step(Some(&record)), Step::Wait);
        record.phase = JobPhase::NeedsOwner {
            category: ErrorCategory::Storage,
            fix: "Free some space".into(),
        };
        assert_eq!(step(Some(&record)), Step::Failed("Free some space".into()));
        record.phase = JobPhase::Completed;
        assert_eq!(step(Some(&record)), Step::Play);
        record.phase = JobPhase::Failed;
        record.status = "Not enough space".into();
        assert_eq!(step(Some(&record)), Step::Failed("Not enough space".into()));
        record.phase = JobPhase::Cancelled;
        assert_eq!(step(Some(&record)), Step::Failed("Update cancelled".into()));
        assert!(matches!(step(None), Step::Failed(_)));
    }

    use crate::host_daemon::store_ops::tests::{TestHost, page_host_for, registered_host};
    use mygs_store_contract::testing::TestStore;
    use mygs_store_contract::*;
    use std::sync::Mutex;

    async fn host(store: Box<dyn Store>) -> (Arc<TestHost>, Arc<Shared>) {
        let fixture = registered_host(store, Default::default(), false, false);
        let shared = page_host_for(&fixture).await;
        (fixture, shared)
    }

    async fn library_id(shared: &Shared, store_id: &str) -> String {
        shared.library.ensure_loaded().await;
        let games = shared.library.0.lock().await.games();
        games
            .into_iter()
            .find(|g| g.source_id == store_id)
            .unwrap()
            .id
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_store_update_goes_first_and_the_launch_waits_for_it() {
        let (_fixture, shared) = host(Box::new(TestStore::new())).await;
        // `beta` is up to date, `gamma` has an update.
        let beta = library_id(&shared, "beta").await;
        assert_eq!(store_update(&shared, &beta).await, None);
        let gamma = library_id(&shared, "gamma").await;
        let (store, id) = store_update(&shared, &gamma).await.unwrap();
        let reply = store_update_and_play(&shared, &gamma, &store, &id, None)
            .await
            .unwrap();
        assert_eq!(reply["phase"], "updating");
        let job = reply["job"].as_str().unwrap().to_owned();
        assert_eq!(shared.stores.registry().list()[0].id, job);
        assert_eq!(status(&shared)["job"], job);
        // Another press waits for the same update; its finished start is no new press.
        let again = store_update_and_play(&shared, &gamma, &store, &id, None).await;
        assert_eq!(again.unwrap()["job"], job);
        assert!(!restarting(&shared, &gamma));
        lock(&shared.stores.update_play).as_mut().unwrap().starting = true;
        assert!(restarting(&shared, &gamma));
    }

    /// Steam refuses a second update of a game (`resume_unfinished_update: false`).
    #[tokio::test(flavor = "multi_thread")]
    async fn play_waits_for_an_update_that_is_already_queued() {
        use crate::host_daemon::store_registry::{HostPolicy, QueueRules};
        let policy = HostPolicy {
            queue: QueueRules {
                resume_unfinished_update: false,
                ..QueueRules::default()
            },
            ..HostPolicy::default()
        };
        let fixture = registered_host(Box::new(TestStore::new()), policy, false, false);
        let shared = page_host_for(&fixture).await;
        let jobs = shared.stores.registry();
        let submit = |kind, game: &str| {
            jobs.submit(kind, "test", Some(game.into()), None, None, json!({}))
                .unwrap()
                .id
        };
        submit(JobKind::Download, "test:alpha");
        let update = submit(JobKind::Update, "test:gamma");
        assert_eq!(
            shared.stores.update_first("test", "gamma").await.unwrap(),
            Some(update.clone())
        );
        assert_eq!(jobs.list()[0].id, update);
        assert_eq!(jobs.list().len(), 2);
        // An update the owner paused stays paused, with the store's refusal.
        jobs.pause(&update).await.unwrap();
        assert!(shared.stores.update_first("test", "gamma").await.is_err());
        assert_eq!(jobs.get(&update).unwrap().phase, JobPhase::PausedByUser);
    }

    /// `TestStore`, except that its own client applies updates.
    struct ByClient(TestStore, Arc<Mutex<Option<JobProgress>>>);

    impl Store for ByClient {
        fn identity(&self) -> StoreIdentity {
            self.0.identity()
        }
        fn capabilities(&self) -> Capabilities {
            self.0.capabilities()
        }
        fn account(&self) -> StoreResult<Account> {
            self.0.account()
        }
        fn sign_in_step(&self, input: SignInInput) -> StoreResult<SignInStep> {
            self.0.sign_in_step(input)
        }
        fn sign_out(&self) -> StoreResult<()> {
            self.0.sign_out()
        }
        fn library(&self) -> StoreResult<Vec<StoreGame>> {
            self.0.library()
        }
        fn sync(&self) -> StoreResult<()> {
            self.0.sync()
        }
        fn plan_install(&self, request: &InstallRequest) -> StoreResult<InstallPlan> {
            if request.action == JobAction::Update {
                return Err(StoreError::new(
                    ErrorCategory::Conflict,
                    codes::UPDATE_BY_CLIENT,
                    "The client updates this game",
                ));
            }
            self.0.plan_install(request)
        }
        fn job_worker(&self, action: JobAction) -> StoreResult<Arc<dyn JobWorker>> {
            self.0.job_worker(action)
        }
        fn route_facts(&self, game: &str, evidence: &[EvidenceRecord]) -> StoreResult<RouteFacts> {
            self.0.route_facts(game, evidence)
        }
        fn readiness(&self, request: &LaunchRequest) -> StoreResult<Readiness> {
            self.0.readiness(request)
        }
        fn recipe(&self, request: &LaunchRequest) -> StoreResult<LaunchRecipe> {
            self.0.recipe(request)
        }
        fn client_update(&self, _: &str) -> StoreResult<Option<JobProgress>> {
            Ok(self.1.lock().unwrap().clone())
        }
        fn cloud(&self, game: &str, request: CloudRequest) -> StoreResult<CloudState> {
            self.0.cloud(game, request)
        }
        fn extras(&self, game: Option<&str>) -> StoreResult<mygs_page::Description> {
            self.0.extras(game)
        }
        fn extra_action(
            &self,
            game: Option<&str>,
            action: &str,
            input: Value,
        ) -> StoreResult<Value> {
            self.0.extra_action(game, action, input)
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_update_the_store_client_applies_starts_the_launch_and_shows_its_progress() {
        let quarter = JobProgress {
            done: Some(1),
            total: Some(4),
            fraction: Some(0.25),
            ..JobProgress::default()
        };
        let progress = Arc::new(Mutex::new(Some(quarter.clone())));
        let (_fixture, shared) = host(Box::new(ByClient(TestStore::new(), progress))).await;
        let gamma = library_id(&shared, "gamma").await;
        let (store, id) = store_update(&shared, &gamma).await.unwrap();
        // No job to wait for: the launch starts now, and the slot is free for others.
        assert_eq!(
            store_update_and_play(&shared, &gamma, &store, &id, None).await,
            None
        );
        assert!(lock(&shared.stores.update_play).is_none());
        assert!(shared.stores.registry().list().is_empty());
        assert_eq!(
            client_progress(&shared, &gamma).await.unwrap(),
            Some(quarter.clone())
        );
        // The launch strip shows the client's update without a job.
        let mut slot = Some(ClientUpdate {
            game: gamma.clone(),
            store,
            source_id: id,
            progress: None,
        });
        assert!(client_step(&mut slot, &gamma, true, Some(quarter.clone())));
        *lock(&shared.stores.client_update) = slot.clone();
        assert_eq!(
            status(&shared),
            json!({"game": gamma, "job": null, "progress": 0.25, "error": null})
        );
        // It ends with the update, or with the launch.
        assert!(!client_step(
            &mut slot.clone(),
            &gamma,
            false,
            Some(quarter)
        ));
        assert!(!client_step(&mut slot, &gamma, true, None));
        assert_eq!(slot, None);
    }
}
