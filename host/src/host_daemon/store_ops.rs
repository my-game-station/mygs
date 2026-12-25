//! The neutral store operations (`store.*`). Each takes `store: <id>` and
//! is answered by that store through the registry; no operation here names a store.
//!
//! - `store.list`: every store's identity, capabilities, library `source` and `sync_failed`.
//! - `store.account`, `store.sign-in {input}`, `store.sign-out {clientPlaying?}`.
//! - `store.library`, `store.sync` (a signed-out store syncs nothing).
//! - `store.install|update|verify|repair|uninstall|import {game, location?, languages?,
//!   platform?, source?}`: the store plans the job, the host queues it.
//!
//! A reply is `{"ok":true,"result":...}`, or the typed failure of `errors`:
//! `{"ok":false,"message":"<sentence>","error":{"category","code","message"}}`. A failure no
//! store typed is `internal`/`store-failed`.
use super::Shared;
use super::store_registry::StoreRegistry;
use super::store_sync::Coalesce;
use crate::host_library::LibraryInputs;
use crate::operations::transfers::{Registry, WorkFuture, Worker, changes_game, integrity_fix};
use anyhow::{Context, Result, ensure};
use mygs_downloads::{JobError, JobKind, JobRecord, Progress};
use mygs_store_contract::{
    AccountState, Capability, ErrorCategory, InstallRequest, JobAction, JobProgress, ProgressSink,
    SignInInput, SignInStep, StopSignal, Store, StoreError, codes,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

type HostFuture<T> = Pin<Box<dyn Future<Output = Result<T>> + Send>>;
/// Reloads the library once a contract store's job ends. Holds no strong reference to the
/// host, whose job registry holds the worker.
pub(crate) type JobReload = Arc<dyn Fn() -> HostFuture<()> + Send + Sync>;

/// What the store operations need from the host. `Shared` is the real one; tests give a
/// registry with the test store and a job registry in a temporary folder.
pub(crate) trait StoreHost: Send + Sync + 'static {
    /// The registry; a typed error before the host registered its stores.
    fn stores(&self) -> Result<Arc<StoreRegistry>>;
    fn jobs(&self) -> Arc<Registry>;
    fn library_inputs(&self) -> &LibraryInputs;
    /// The new catalogue before the reply.
    fn reload_library(self: Arc<Self>, reason: &'static str) -> HostFuture<()>;
    /// Refuses a sign-out while a game runs or starts, or a host operation runs; the refusal
    /// names `store`.
    fn idle_for_sign_out(self: Arc<Self>, store: String) -> HostFuture<()>;
    /// The store's single-flight library sync.
    fn sync_slot(&self, store: &str) -> Coalesce;
    /// The library reload after a contract store's job (`ContractWorker`).
    fn job_reload(&self) -> JobReload;
    /// What the host does around a store's uninstall jobs (`uninstall_upload`).
    fn uninstall_worker(&self, worker: Arc<dyn Worker>) -> Arc<dyn Worker> {
        worker
    }
    /// The folder the store's downloaded content lives in (`store_content::folder`).
    fn content_folder(&self, store: &str) -> std::path::PathBuf;
}

/// The host side of the store operations.
pub(crate) struct HostStores(pub(crate) Arc<Shared>);

impl StoreHost for HostStores {
    fn stores(&self) -> Result<Arc<StoreRegistry>> {
        self.0.stores.store_registry()
    }
    fn jobs(&self) -> Arc<Registry> {
        self.0.stores.registry().clone()
    }
    fn library_inputs(&self) -> &LibraryInputs {
        &self.0.options.library
    }
    fn reload_library(self: Arc<Self>, reason: &'static str) -> HostFuture<()> {
        Box::pin(async move {
            super::stores::reload_library(&self.0, reason).await;
            Ok(())
        })
    }
    fn idle_for_sign_out(self: Arc<Self>, store: String) -> HostFuture<()> {
        Box::pin(async move { super::stores::idle_for_sign_out(&self.0, &store).await })
    }
    fn sync_slot(&self, store: &str) -> Coalesce {
        self.0.stores.sync_slot(store)
    }
    fn content_folder(&self, store: &str) -> std::path::PathBuf {
        super::store_content::folder(&self.0, store)
    }
    fn uninstall_worker(&self, inner: Arc<dyn Worker>) -> Arc<dyn Worker> {
        let shared = Arc::downgrade(&self.0);
        Arc::new(super::uninstall_upload::UploadFirst { shared, inner })
    }
    fn job_reload(&self) -> JobReload {
        let weak = Arc::downgrade(&self.0);
        Arc::new(move || {
            let weak = weak.clone();
            Box::pin(async move {
                if let Some(shared) = weak.upgrade()
                    && !shared
                        .shutting_down
                        .load(std::sync::atomic::Ordering::SeqCst)
                {
                    super::stores::reload_library(&shared, "store-job").await;
                }
                Ok(())
            })
        })
    }
}

/// One `store.*` control operation.
pub async fn handle(shared: &Arc<Shared>, kind: &str, request: &Map<String, Value>) -> Value {
    let mut payload = request.clone();
    payload.remove("type");
    let payload = Value::Object(payload);
    let host = Arc::new(HostStores(shared.clone()));
    if kind == "store.uninstall" {
        return uninstall(shared, &host, &payload, None).await;
    }
    if kind == "store.sync" && payload["automatic"] == true && shared.hosting.quiet.paused() {
        return reply(defer_sync(host, &payload));
    }
    reply(dispatch(&host, kind, &payload).await)
}

/// `store.uninstall`; `device` is the paired device that asked, `None` for this host's owner.
pub(super) async fn uninstall_for(
    shared: &Arc<Shared>,
    request: &Map<String, Value>,
    device: Option<String>,
) -> Value {
    let host = Arc::new(HostStores(shared.clone()));
    uninstall(shared, &host, &Value::Object(request.clone()), device).await
}

async fn uninstall(
    shared: &Arc<Shared>,
    host: &Arc<HostStores>,
    payload: &Value,
    device: Option<String>,
) -> Value {
    let kind = "store.uninstall";
    // shortcut: a launch between the check in `queue` and the queued job is not refused; holding
    // `local_start` here deadlocks extension jobs, which take it again (extension_jobs.rs).
    let copy = match uninstall_refusal(shared, payload).await {
        Ok(copy) => copy,
        Err(refused) => return reply(Err(refused)),
    };
    let id = copy.as_ref().map(|(id, ..)| id.clone());
    // With another copy of the game installed its Windows setup stays, and nothing is asked.
    let last = match &copy {
        Some((_, _, store, game)) => last_copy(shared, store, game).await,
        None => false,
    };
    let queue = async {
        // Looking for the saves can take a while: the game may have been started since.
        if let Some(id) = &id {
            refuse_running(shared, id)?;
        }
        dispatch(host, kind, payload).await
    };
    reply(asking(shared, copy.filter(|_| last), device, queue).await)
}

/// Whether at most one copy of the game is installed. What cannot be told keeps the setup.
async fn last_copy(shared: &Shared, store: &str, game: &str) -> bool {
    let Ok(stores) = shared.stores.store_registry() else {
        return false;
    };
    let games = with_store(stores, store.to_owned(), |store| store.library()).await;
    games.is_ok_and(|games| {
        let found = games.iter().find(|listed| listed.id == game);
        found.is_none_or(|found| found.installations.len() < 2)
    })
}

/// An ended uninstall again: the same job, so the same copy, whatever copy is listed by now. Its
/// answer about the saves went with it, so the question is asked again. Also for a copy that is
/// not listed any more: the store finishes what the first job left.
pub(super) async fn uninstall_again(shared: &Arc<Shared>, record: &JobRecord) -> Result<Value> {
    let refused = |why: &str| StoreError::new(ErrorCategory::Conflict, codes::CONFLICT, why);
    // Only Steam's jobs name their folder, so a job from before a new install would remove that.
    // The job of the Steam app's own copy removes the folder it names and no other.
    let client_copy = record.payload["request"]["clientCopy"] == true;
    // shortcut: a later job that was cleared from the list is not seen; needs the folder in every
    // store's uninstall job.
    let since = |later: &JobRecord| {
        later.id != record.id
            && (&later.store, &later.game_id) == (&record.store, &record.game_id)
            && later.phase == mygs_downloads::JobPhase::Completed
            && later.updated >= record.updated
            && matches!(
                later.kind,
                JobKind::Download | JobKind::Import | JobKind::Move | JobKind::Uninstall
            )
    };
    let id = record.game_id.as_deref();
    let id = id.and_then(|id| id.strip_prefix(&format!("{}:", record.store)));
    let game = match id {
        Some(game) => listed(shared, &record.store, game, false).await,
        None => None,
    };
    if let Some(game) = &game {
        refuse_running(shared, &game.id)?;
    }
    let copy = match (&game, id) {
        (Some(game), Some(id)) if only_copy(shared, record, id).await => Some((
            game.id.clone(),
            game.name.clone(),
            record.store.clone(),
            id.to_owned(),
        )),
        _ => None,
    };
    let running = game.as_ref().map(|game| game.id.clone());
    let queue = async {
        if let Some(id) = &running {
            refuse_running(shared, id)?;
        }
        // A new entry would take the place of one that still waits, with its question.
        if let Some(game) = game.map(|game| game.id)
            && super::uninstall_saves::waits(shared, game).await?
        {
            return Err(refused("Answer the question about this game's saves first").into());
        }
        if !client_copy && shared.stores.registry().list().iter().any(since) {
            return Err(refused("This game changed since. Uninstall it from its page").into());
        }
        let new = super::job_control::resubmit(shared.stores.registry(), record)?;
        Ok::<_, anyhow::Error>(json!({"id": new.id}))
    };
    let queued = asking(shared, copy, None, queue).await?;
    Ok(json!({"ok": true, "id": queued["id"]}))
}

/// Whether no other copy of the game than the one `record` removes is listed: only then does the
/// game's Windows setup go with it. What cannot be told keeps the setup.
async fn only_copy(shared: &Shared, record: &JobRecord, game: &str) -> bool {
    // Only a store with several copies of a game names the job's folder.
    let folder = ["/request/installDir", "/install_dir"]
        .iter()
        .find_map(|key| record.payload.pointer(key)?.as_str());
    let Some(folder) = folder.map(std::path::PathBuf::from) else {
        return true;
    };
    let Ok(stores) = shared.stores.store_registry() else {
        return false;
    };
    let games = with_store(stores, record.store.clone(), |store| store.library()).await;
    games.is_ok_and(|games| {
        let found = games.iter().find(|listed| listed.id == game);
        found.is_none_or(|found| {
            let mut copies = found.installations.iter();
            copies.all(|copy| same_folder(&copy.path, &folder))
        })
    })
}

fn same_folder(a: &std::path::Path, b: &std::path::Path) -> bool {
    a == b
        || a.canonicalize()
            .is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b))
}

/// The store's game in the host's catalogue.
async fn listed(
    shared: &Shared,
    store: &str,
    game: &str,
    installed: bool,
) -> Option<mygs_library::LibraryGame> {
    let stores = shared.stores.store_registry().ok()?;
    let source = stores.policy(store).ok()?.library_source.clone();
    let source = source.unwrap_or_else(|| store.to_owned());
    shared.library.ensure_loaded().await;
    let library = shared.library.0.lock().await;
    let mut games = library.games().into_iter();
    games.find(|g| g.source == source && g.source_id == game && (g.installed || !installed))
}

fn refuse_running(shared: &Shared, id: &str) -> Result<()> {
    if shared.running_game().as_deref() == Some(id) {
        return Err(StoreError::new(
            ErrorCategory::Conflict,
            codes::GAME_RUNNING,
            "Close the game before uninstalling it",
        )
        .into());
    }
    Ok(())
}

/// Queues an uninstall with `queue`, and with it the journal entry and the question about the
/// saves in the setup of `copy`.
async fn asking(
    shared: &Arc<Shared>,
    copy: Option<(String, String, String, String)>,
    device: Option<String>,
    queue: impl Future<Output = Result<Value>>,
) -> Result<Value> {
    // The saves question is read before the store's job can touch anything.
    let saves = match &copy {
        Some((id, _, store, game)) => {
            super::uninstall_saves::prepare(shared, id, store, game).await
        }
        None => None,
    };
    // The job looks for its entry before it removes anything.
    let _begun = super::uninstall_saves::BEGIN.lock().await;
    let mut result = queue.await;
    if let (Ok(queued), Some((id, title, store, game)), Some((environment, question, copies))) =
        (&mut result, copy, saves)
        && let Some(job) = queued["id"].as_str().map(str::to_owned)
    {
        if let Some(question) = question {
            queued["saves"] = json!({"game": id, "question": question});
        }
        let pending = super::uninstall_saves::Pending {
            title,
            store,
            game,
            job,
            environment,
            question,
            choice: None,
            removed: false,
            ended: false,
            device,
            uploaded: false,
            refused: None,
            lost: false,
            copies,
        };
        super::uninstall_saves::begin(shared, id, pending).await;
    }
    result
}

/// An uninstall needs an installed copy in the host's catalogue whose game does not run here.
/// A request without a valid store or game is left to `dispatch`, which refuses it. Answers
/// the copy's library id and title, the store and the store's game id.
async fn uninstall_refusal(
    shared: &Arc<Shared>,
    payload: &Value,
) -> Result<Option<(String, String, String, String)>> {
    let (Ok(store), Ok(Some(game))) = (store_id(payload), game(payload)) else {
        return Ok(None);
    };
    if shared
        .stores
        .store_registry()
        .and_then(|stores| stores.policy(&store))
        .is_err()
    {
        return Ok(None);
    }
    let copy = listed(shared, &store, &game, true).await;
    let Some(copy) = copy else {
        return Err(StoreError::new(
            ErrorCategory::Storage,
            codes::NOT_INSTALLED,
            "This game is not installed",
        )
        .into());
    };
    refuse_running(shared, &copy.id)?;
    Ok(Some((copy.id, copy.name, store, game)))
}

pub(super) fn defer_sync(host: Arc<HostStores>, payload: &Value) -> Result<Value> {
    ensure!(
        payload.get("hostId").is_none_or(|id| id == "local"),
        "Store accounts and downloads are managed on this device only"
    );
    let id = store_id(payload)?;
    host.stores()?.policy(&id)?;
    let queued = std::time::Instant::now();
    let slot = host.sync_slot(&id);
    slot.clone().defer(async move {
        host.0.hosting.quiet.wait().await;
        if host
            .0
            .shutting_down
            .load(std::sync::atomic::Ordering::SeqCst)
            || slot.finished().is_some_and(|at| at >= queued)
        {
            return;
        }
        if let Err(error) = dispatch(&host, "store.sync", &json!({"store": id})).await {
            super::stores::log_sync_failure(&id, &error);
        }
    });
    Ok(json!({"deferred": true}))
}

pub(crate) fn reply(result: Result<Value>) -> Value {
    match result {
        Ok(result) => json!({"ok": true, "result": result}),
        Err(error) => match error.downcast_ref::<StoreError>() {
            Some(store) => super::errors::typed_reply(store, &store.message, None),
            None => {
                let message = format!("{error:#}");
                super::errors::typed_reply(&super::errors::internal(&message), &message, None)
            }
        },
    }
}

fn store_id(p: &Value) -> Result<String> {
    let id = p
        .get("store")
        .and_then(Value::as_str)
        .context("Choose a store")?;
    mygs_store_contract::StoreId::new(id).map_err(anyhow::Error::from)?;
    Ok(id.to_owned())
}

fn game(p: &Value) -> Result<Option<String>> {
    match p.get("game") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(game))
            if !game.is_empty() && game.len() <= 256 && !game.chars().any(char::is_control) =>
        {
            Ok(Some(game.clone()))
        }
        Some(_) => anyhow::bail!("Choose a game"),
    }
}

/// Runs `call` on the store, on a blocking thread.
pub(crate) async fn with_store<T: Send + 'static>(
    stores: Arc<StoreRegistry>,
    id: String,
    call: impl FnOnce(&dyn Store) -> Result<T, StoreError> + Send + 'static,
) -> Result<T> {
    super::blocking(move || {
        let store = stores.get(&id)?;
        call(store.as_ref()).map_err(anyhow::Error::from)
    })
    .await
}

/// The store has no signed-in account, by `Store::account` (local state only while
/// signed out). A store without accounts, or whose account cannot be read, is not signed out.
pub(crate) fn signed_out(store: &dyn Store) -> bool {
    store.capabilities().supports(Capability::Account)
        && store.account().is_ok_and(|account| no_session(&account))
}

/// Signed out, or unavailable with no account (Amazon before nile is downloaded).
fn no_session(account: &mygs_store_contract::Account) -> bool {
    account.state == AccountState::SignedOut
        || (account.state == AccountState::Unavailable && account.name.is_none())
}

/// The host's one gate: whether the store's background work (account checks,
/// get-ready, sync, update checks) may run. False while it is signed out or unavailable.
pub(crate) async fn may_run(stores: Arc<StoreRegistry>, id: &str) -> bool {
    // A store the owner has not added stays dormant.
    if !stores.is_added(id) {
        return false;
    }
    with_store(stores, id.into(), |s| Ok(!signed_out(s)))
        .await
        .unwrap_or(false)
}

fn to_json<T: serde::Serialize>(value: T) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}

pub(crate) async fn dispatch<H: StoreHost>(host: &Arc<H>, op: &str, p: &Value) -> Result<Value> {
    ensure!(
        p.get("hostId").is_none_or(|id| id == "local"),
        "Store accounts and downloads are managed on this device only"
    );
    let stores = host.stores()?;
    if op == "store.list" {
        return list(host, stores).await;
    }
    let id = store_id(p)?;
    let policy = stores.policy(&id)?;
    if !stores.is_added(&id) {
        return Err(super::store_content::not_added().into());
    }
    match op {
        "store.account" => to_json(with_store(stores, id, |s| s.account()).await?),
        "store.sign-in" => {
            // The owner says yes to the download first; this refusal starts nothing.
            if super::store_content::tools_missing(&host.content_folder(&id), &policy.content) {
                return Err(super::store_content::support_required().into());
            }
            let input: SignInInput = serde_json::from_value(p["input"].clone())
                .map_err(|_| anyhow::anyhow!("Choose a sign-in step"))?;
            let hands_credentials = matches!(
                input,
                SignInInput::WebPage { .. }
                    | SignInInput::Password { .. }
                    | SignInInput::Code { .. }
            );
            // A poll that completes the sign-in (a device code approved on another device)
            // changes the account too: the jobs from before the poll stop once it reports the
            // new account. Jobs the after-sign-in sync queued during the poll are the new
            // account's and run.
            let polls = matches!(input, SignInInput::Continue);
            let mut before_poll = Vec::new();
            if policy.stop_jobs_on_account_change && (hands_credentials || polls) {
                let connected = with_store(stores.clone(), id.clone(), |s| s.account())
                    .await?
                    .state
                    == mygs_store_contract::AccountState::Connected;
                // A sign-in that the store would refuse (an account is connected) stops nothing.
                if hands_credentials && !connected {
                    stop_jobs(&host.jobs(), &id).await?;
                }
                if polls && !connected {
                    before_poll = host
                        .jobs()
                        .list()
                        .into_iter()
                        .filter(|r| r.store == id && !r.phase.finished())
                        .map(|r| r.id)
                        .collect();
                }
            }
            let step = with_store(stores, id.clone(), move |s| s.sign_in_step(input)).await?;
            if let SignInStep::Done { account } = &step
                && account.state == mygs_store_contract::AccountState::Connected
            {
                let jobs = host.jobs();
                for job in before_poll {
                    if jobs.get(&job).is_some_and(|r| !r.phase.finished()) {
                        jobs.cancel(&job, true).await?;
                    }
                }
                host.clone().reload_library("store-sign-in").await?;
            }
            to_json(step)
        }
        "store.sign-out" => {
            if policy.sign_out_needs_idle_host {
                let name =
                    with_store(stores.clone(), id.clone(), |s| Ok(s.identity().name)).await?;
                // The desktop app says whether it is starting or receiving a game.
                super::stores::sign_out_refusal(false, p["clientPlaying"] == true, &name)?;
                host.clone().idle_for_sign_out(name).await?;
            }
            if policy.stop_jobs_on_account_change {
                stop_jobs(&host.jobs(), &id).await?;
            }
            with_store(stores, id, |s| s.sign_out()).await?;
            host.clone().reload_library("store-sign-out").await?;
            Ok(json!({}))
        }
        "store.library" => to_json(with_store(stores, id, |s| s.library()).await?),
        "store.sync" => {
            if !may_run(stores.clone(), &id).await {
                return Ok(json!({}));
            }
            match &policy.sync {
                Some(sync) => {
                    sync().await?;
                }
                None => sync(host, stores, id).await?,
            }
            Ok(json!({}))
        }
        "store.install" | "store.update" | "store.verify" | "store.repair" | "store.move"
        | "store.uninstall" | "store.import" => {
            let action = match op {
                "store.install" => JobAction::Download,
                "store.update" => JobAction::Update,
                "store.verify" => JobAction::Verify,
                "store.repair" => JobAction::Repair,
                // `location` is the folder the install moves into.
                "store.move" => JobAction::Move,
                "store.uninstall" => JobAction::Uninstall,
                _ => JobAction::Import,
            };
            let mut request: InstallRequest =
                serde_json::from_value(json!({"game": "", "action": action}))?;
            request.game = game(p)?.context("Choose a game")?;
            for (key, slot) in [
                ("location", &mut request.location),
                ("source", &mut request.source),
            ] {
                if let Some(path) = p.get(key).filter(|v| !v.is_null()) {
                    let path = path.as_str().map(std::path::PathBuf::from);
                    ensure!(
                        path.as_ref().is_some_and(|path| path.is_absolute()),
                        "Choose an absolute folder"
                    );
                    *slot = path;
                }
            }
            if let Some(languages) = p.get("languages").filter(|v| !v.is_null()) {
                request.languages = serde_json::from_value(languages.clone())
                    .map_err(|_| anyhow::anyhow!("Choose languages"))?;
            }
            if let Some(platform) = p.get("platform").filter(|v| !v.is_null()) {
                request.platform = Some(
                    serde_json::from_value(platform.clone())
                        .map_err(|_| anyhow::anyhow!("Choose a platform"))?,
                );
            }
            let record = queue(
                &host.jobs(),
                stores,
                &id,
                request,
                Some(host.library_inputs()),
            )
            .await?;
            Ok(json!({
                "id": record.id,
                "kind": record.kind,
                "store": record.store,
                "game": record.game_id,
                "title": record.title,
                "phase": record.phase,
            }))
        }
        _ => anyhow::bail!("Unknown store action"),
    }
}

/// Every store: identity, capabilities, `source`, the library source of its games in the
/// host's catalogue (its id when it has no older one), and `sync_failed` when its last sync
/// failed.
async fn list<H: StoreHost>(host: &Arc<H>, stores: Arc<StoreRegistry>) -> Result<Value> {
    let mut list = vec![];
    for id in stores.ids() {
        let source = stores
            .policy(id.as_str())?
            .library_source
            .clone()
            .unwrap_or_else(|| id.to_string());
        let (identity, capabilities) = stores.declared(id.as_str())?;
        let mut entry = json!({"identity": identity, "capabilities": capabilities,
            "source": source});
        // A store that fails to build stays listed with its error, so its account card
        // shows it.
        if let Err(error) = with_store(stores.clone(), id.to_string(), |_| Ok(())).await {
            entry["error"] = json!(format!("{error:#}"));
        }
        // Whoever ran it, so a card clears a failure once a later sync succeeds.
        if host.sync_slot(id.as_str()).failed() {
            entry["sync_failed"] = json!(true);
        }
        list.push(entry);
    }
    Ok(json!({ "stores": list }))
}

/// A store's library sync without an older one of its own: one at a time, then the catalogue.
async fn sync<H: StoreHost>(host: &Arc<H>, stores: Arc<StoreRegistry>, id: String) -> Result<()> {
    let host = host.clone();
    host.sync_slot(&id)
        .clone()
        .run(move || async move {
            let started = std::time::Instant::now();
            with_store(stores, id.clone(), |s| s.sync()).await?;
            let synced = started.elapsed();
            host.reload_library("store-sync").await?;
            mygs_library::log::line(
                "stores",
                &format!(
                    "sync store={id} sync_ms={} elapsed_ms={}",
                    synced.as_millis(),
                    started.elapsed().as_millis()
                ),
            );
            Ok(Value::Null)
        })
        .await
        .map(|_| ())
}

/// Stops the store's unfinished jobs; their data stays for the next attempt.
pub(crate) async fn stop_jobs(jobs: &Registry, store: &str) -> Result<()> {
    for record in jobs.list() {
        if record.store == store && !record.phase.finished() {
            jobs.cancel(&record.id, true).await?;
        }
    }
    Ok(())
}

pub(crate) fn busy(message: &str) -> anyhow::Error {
    StoreError::new(ErrorCategory::Conflict, codes::BUSY, message).into()
}

/// The registry key of a store's game, as the store services always wrote it.
pub(super) fn job_game(store: &str, game: &str) -> String {
    format!("{store}:{game}")
}

/// The default game location, made when this download goes there.
pub(super) async fn prepare_folder(
    inputs: &LibraryInputs,
    stores: &Arc<StoreRegistry>,
    store: &str,
    wanted: Option<std::path::PathBuf>,
) -> Result<()> {
    let (inputs, stores, store) = (inputs.clone(), stores.clone(), store.to_owned());
    super::blocking(move || {
        let folder = super::game_folders::games_folder(&inputs.extensions, &store);
        super::storage_control::prepare_download(
            &inputs,
            &stores,
            &store,
            &folder,
            wanted.as_deref(),
        )
    })
    .await
    .map_err(|cause| {
        StoreError::new(
            ErrorCategory::Storage,
            codes::STORAGE,
            "The location is unavailable",
        )
        .with_detail(format!("{cause:#}"))
        .into()
    })
}

/// Plans the job with the store and queues it, by the store's `QueueRules`. One unfinished
/// job per game: an update asked while that game's update is unfinished resumes it when the
/// store allows. Repair and uninstall can take the place of a verify, an
/// update or a repair that found broken files.
/// Paired installs resolve their listed location before admission to return a location error.
pub(crate) async fn queue(
    jobs: &Registry,
    stores: Arc<StoreRegistry>,
    store: &str,
    mut request: InstallRequest,
    owner_locations: Option<&LibraryInputs>,
) -> Result<JobRecord> {
    // The duplicate check, the store's plan and the submit form one step, or two requests for
    // the same game could both pass the check while the first is still planning.
    static QUEUE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _turn = QUEUE.lock().await;
    let policy = stores.policy(store)?;
    let rules = policy.queue.clone();
    let action = request.action;
    let key = job_game(store, &request.game);
    let unfinished: Vec<JobRecord> = jobs
        .list()
        .into_iter()
        .filter(|r| r.store == store && !r.phase.finished())
        // An uninstall waits for the game's upload retries or ends them (`uninstall_upload`).
        .filter(|r| action != JobAction::Uninstall || r.kind != JobKind::CloudUpload)
        .collect();
    let mut same_game = unfinished
        .iter()
        .filter(|r| r.game_id.as_deref() == Some(&key));
    let mut resolves_verify = None;
    if let Some(record) = same_game.next() {
        if rules.resume_unfinished_update
            && action == JobAction::Update
            && record.kind == JobKind::Update
            // Two of a game's jobs can only be left from an older host.
            && !same_game.any(|other| changes_game(other.kind))
        {
            jobs.resume(&record.id)?;
            return jobs.get(&record.id).context("The update was not found");
        }
        ensure!(
            matches!(action, JobAction::Repair | JobAction::Uninstall)
                && integrity_fix(record).is_some()
                && same_game.next().is_none(),
            busy(&rules.duplicate)
        );
        resolves_verify = Some((record.id.as_str(), rules.duplicate.as_str()));
    }
    if let Some(limit) = rules.limit {
        ensure!(
            unfinished.len() - usize::from(resolves_verify.is_some()) < limit,
            busy(&rules.full)
        );
    }
    let places = matches!(
        action,
        JobAction::Download | JobAction::Move | JobAction::Import
    );
    if places && let Some(inputs) = owner_locations {
        prepare_folder(inputs, &stores, store, request.location.clone()).await?;
    }
    if places
        && let (Some(inputs), Some(wanted)) = (owner_locations, request.location.as_deref())
        && let Some(folder) = super::locations::listed_store_dir(&inputs.data_home, wanted, || {
            super::game_folders::games_folder(&inputs.extensions, store)
        })
        .map_err(|cause| {
            StoreError::new(
                ErrorCategory::Storage,
                codes::STORAGE,
                "The location is unavailable",
            )
            .with_detail(format!("{cause:#}"))
        })?
    {
        request.location = Some(folder);
    } else if request.location.is_none()
        && let Some(folder) = &policy.games_folder
    {
        request.location = folder();
    }
    let plan = with_store(stores, store.to_owned(), move |s| s.plan_install(&request)).await?;
    ensure!(
        plan.action == action,
        "The store planned another job than the one asked"
    );
    jobs.submit_store_plan(store, job_game(store, &plan.game), plan, resolves_verify)
}

/// Runs a store's install jobs through `Store::job_worker` (stores without their own worker),
/// then reloads the library however the job ended, as Steam's, Epic's and extension stores'
/// workers do.
pub(crate) struct ContractWorker {
    pub(crate) stores: Arc<StoreRegistry>,
    pub(crate) store: String,
    pub(crate) reload: JobReload,
}

struct Sink(Mutex<watch::Sender<Progress>>);
impl ProgressSink for Sink {
    fn report(&self, progress: JobProgress) {
        let _ = super::lock(&self.0).send(progress.into());
    }
}
struct Stop(watch::Receiver<bool>);
impl StopSignal for Stop {
    fn stopped(&self) -> bool {
        *self.0.borrow()
    }
}

impl Worker for ContractWorker {
    fn start(
        &self,
        record: &JobRecord,
        progress: watch::Sender<Progress>,
        stop: watch::Receiver<bool>,
    ) -> WorkFuture {
        let (stores, store, record) = (self.stores.clone(), self.store.clone(), record.clone());
        let reload = self.reload.clone();
        Box::pin(async move {
            let internal = |message: String| JobError {
                retry_after: None,
                category: ErrorCategory::Internal,
                code: None,
                cause: message.clone(),
                message,
                input: None,
            };
            let mut input = mygs_downloads::store_job_input(&record)
                .ok_or_else(|| internal("This job is not a store install job".into()))?;
            if let Some(game) = input.game.strip_prefix(&format!("{store}:")) {
                input.game = game.to_owned();
            }
            let result = tokio::task::spawn_blocking(move || {
                // The store went away (a removed extension): keep the code
                // `requeue_failed` resumes on when it comes back.
                let store = stores.get(&store).map_err(|error| JobError {
                    retry_after: None,
                    category: ErrorCategory::Temporary,
                    code: Some(codes::EXTENSION_UNAVAILABLE.into()),
                    message: "The extension of this store is not installed".into(),
                    cause: format!("{error:#}"),
                    input: None,
                })?;
                let worker = store.job_worker(input.action)?;
                Ok(worker
                    .run(&input, &Sink(Mutex::new(progress)), &Stop(stop))?
                    .into())
            })
            .await
            .map_err(|error| internal(format!("{error}")))?;
            if let Err(error) = reload().await {
                mygs_library::log::line(
                    "jobs",
                    &format!("MyGS job {}: reload: {error:#}", record.id),
                );
            }
            result
        })
    }
}

/// The job kinds a contract store's worker can be asked to run.
pub(crate) const STORE_JOB_KINDS: [JobKind; 7] = [
    JobKind::Download,
    JobKind::Update,
    JobKind::Verify,
    JobKind::Repair,
    JobKind::Move,
    JobKind::Uninstall,
    JobKind::Import,
];

/// Registers each store's job workers: its own transfer worker when it has one, else the
/// contract worker for the store's declared install job kinds.
pub(crate) fn register_workers(stores: &Arc<StoreRegistry>, jobs: &Registry, host: &dyn StoreHost) {
    for id in stores.all_ids() {
        register_workers_for(stores, jobs, id.as_str(), host);
    }
}

/// `register_workers` for one store.
pub(crate) fn register_workers_for(
    stores: &Arc<StoreRegistry>,
    jobs: &Registry,
    id: &str,
    host: &dyn StoreHost,
) {
    let Ok(policy) = stores.policy(id) else {
        return;
    };
    let register = |kind: JobKind, worker: &Arc<dyn Worker>| {
        let worker = match kind {
            JobKind::Uninstall => host.uninstall_worker(worker.clone()),
            _ => worker.clone(),
        };
        jobs.register_worker(id, kind, worker);
    };
    match policy.native_worker {
        Some((worker, kinds)) => {
            for kind in kinds {
                register(kind, &worker);
            }
        }
        None => {
            let worker: Arc<dyn Worker> = Arc::new(ContractWorker {
                stores: stores.clone(),
                store: id.to_owned(),
                reload: host.job_reload(),
            });
            let Ok((_, capabilities)) = stores.declared(id) else {
                return;
            };
            for kind in STORE_JOB_KINDS {
                if JobAction::try_from(kind)
                    .is_ok_and(|action| capabilities.supports(action.into()))
                {
                    register(kind, &worker);
                }
            }
        }
    }
}

/// Adds a store while the host runs (an extension store): its workers, the jobs that failed
/// when it went away, then the library.
pub(crate) async fn attach_store<H: StoreHost>(
    host: &Arc<H>,
    identity: mygs_store_contract::StoreIdentity,
    capabilities: mygs_store_contract::Capabilities,
    policy: super::store_registry::HostPolicy,
    build: super::store_registry::Build,
) -> Result<()> {
    let stores = host.stores()?;
    let id = identity.id.to_string();
    stores.register(identity, capabilities, policy, build)?;
    let jobs = host.jobs();
    register_workers_for(&stores, &jobs, &id, host.as_ref());
    jobs.requeue_failed(&id, codes::EXTENSION_UNAVAILABLE);
    host.clone().reload_library("store-added").await
}

/// Removes a store while the host runs. Its unfinished jobs stop and fail with
/// `extension-unavailable`, keeping their data; the library reloads; game files stay.
pub(crate) async fn detach_store<H: StoreHost>(host: &Arc<H>, id: &str) -> Result<()> {
    // First, so nothing new is queued for it meanwhile.
    host.stores()?.unregister(id)?;
    // Its workers stay registered: a job they start now fails with `extension-unavailable`
    // (`ContractWorker`), and `attach_store` replaces them.
    let message = "The extension of this store is not installed";
    host.jobs()
        .fail_store_jobs(
            id,
            &JobError {
                retry_after: None,
                category: ErrorCategory::Temporary,
                code: Some(codes::EXTENSION_UNAVAILABLE.into()),
                message: message.into(),
                cause: message.into(),
                input: None,
            },
        )
        .await;
    host.clone().reload_library("store-removed").await
}

/// Per-store single-flight syncs.
#[derive(Default)]
pub(crate) struct SyncSlots(Mutex<BTreeMap<String, Coalesce>>);
impl SyncSlots {
    pub(crate) fn slot(&self, store: &str) -> Coalesce {
        super::lock(&self.0)
            .entry(store.into())
            .or_default()
            .clone()
    }
}

#[cfg(test)]
#[path = "uninstall_again_tests.rs"]
mod uninstall_again_tests;
#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::host_daemon::store_registry::{HostPolicy, QueueRules};
    use crate::operations::transfers::SystemClock;
    use mygs_downloads::JobPhase;
    use mygs_store_contract::testing::TestStore;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// A host with only the test store registered: nothing else in the host knows it.
    pub(in crate::host_daemon) struct TestHost {
        stores: Arc<StoreRegistry>,
        jobs: Arc<Registry>,
        reloads: Arc<AtomicUsize>,
        busy: bool,
        syncs: SyncSlots,
        library: LibraryInputs,
        _dir: tempfile::TempDir,
    }

    impl StoreHost for TestHost {
        fn stores(&self) -> Result<Arc<StoreRegistry>> {
            Ok(self.stores.clone())
        }
        fn jobs(&self) -> Arc<Registry> {
            self.jobs.clone()
        }
        fn library_inputs(&self) -> &LibraryInputs {
            &self.library
        }
        fn reload_library(self: Arc<Self>, _reason: &'static str) -> HostFuture<()> {
            Box::pin(async move {
                self.reloads.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        }
        fn idle_for_sign_out(self: Arc<Self>, store: String) -> HostFuture<()> {
            Box::pin(
                async move { super::super::stores::sign_out_refusal(false, self.busy, &store) },
            )
        }
        fn sync_slot(&self, store: &str) -> Coalesce {
            self.syncs.slot(store)
        }
        fn content_folder(&self, store: &str) -> std::path::PathBuf {
            self._dir.path().join("store-content").join(store)
        }
        fn job_reload(&self) -> JobReload {
            let reloads = self.reloads.clone();
            Arc::new(move || {
                reloads.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(()) })
            })
        }
    }

    fn host(policy: HostPolicy, busy: bool) -> Arc<TestHost> {
        with_workers(policy, busy, true)
    }

    /// Without workers, queued jobs stay queued.
    pub(in crate::host_daemon) fn with_workers(
        policy: HostPolicy,
        busy: bool,
        workers: bool,
    ) -> Arc<TestHost> {
        registered_host(Box::new(TestStore::new()), policy, busy, workers)
    }

    pub(in crate::host_daemon) fn registered_host(
        store: Box<dyn Store>,
        policy: HostPolicy,
        busy: bool,
        workers: bool,
    ) -> Arc<TestHost> {
        let dir = tempfile::tempdir().unwrap();
        let jobs = Arc::new(
            Registry::open(
                dir.path().join("jobs"),
                Default::default(),
                Arc::new(SystemClock),
            )
            .unwrap(),
        );
        let stores = StoreRegistry::new();
        stores.register_store(store, policy);
        let host = Arc::new(TestHost {
            stores: Arc::new(stores),
            jobs,
            reloads: Arc::default(),
            busy,
            syncs: SyncSlots::default(),
            library: LibraryInputs {
                launcher_ini: dir.path().join("Kyty.ini"),
                local_games: dir.path().join("config/mygs/local-games.json"),
                extensions: dir.path().join("extensions"),
                data_home: dir.path().join("data"),
            },
            _dir: dir,
        });
        if workers {
            register_workers(&host.stores, &host.jobs, host.as_ref());
        }
        host
    }

    #[derive(Default)]
    struct PageCalls {
        selection: Mutex<Option<Value>>,
        actions: Mutex<Vec<Value>>,
        imports: Mutex<Vec<InstallRequest>>,
        worker: Mutex<Vec<Value>>,
        /// Runs once while a plan is made.
        planning: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    struct PageStore(TestStore, Arc<PageCalls>);

    impl Store for PageStore {
        fn identity(&self) -> mygs_store_contract::StoreIdentity {
            self.0.identity()
        }
        fn capabilities(&self) -> mygs_store_contract::Capabilities {
            self.0.capabilities()
        }
        fn account(&self) -> mygs_store_contract::StoreResult<mygs_store_contract::Account> {
            self.0.account()
        }
        fn sign_in_step(&self, input: SignInInput) -> mygs_store_contract::StoreResult<SignInStep> {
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
            request: &InstallRequest,
        ) -> mygs_store_contract::StoreResult<mygs_store_contract::InstallPlan> {
            self.1.imports.lock().unwrap().push(request.clone());
            let planning = self.1.planning.lock().unwrap().take();
            if let Some(planning) = planning {
                planning();
            }
            let mut plan = self.0.plan_install(&InstallRequest {
                action: JobAction::Download,
                ..request.clone()
            })?;
            plan.action = request.action;
            Ok(plan)
        }
        fn job_worker(
            &self,
            action: JobAction,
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
            _: &mygs_store_contract::LaunchRequest,
        ) -> mygs_store_contract::StoreResult<mygs_store_contract::LaunchRecipe> {
            panic!("The refused variant must never reach launch planning")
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
            use mygs_page::{Choice, Kind, Scope, Surface, Tab};
            use mygs_store_contract::page::{button, item, section, setting};

            let game_page = game.is_some();
            let mut page = self.0.extras(game)?;
            let choices = |values: &[&str]| -> Vec<Choice> {
                values
                    .iter()
                    .map(|&value| Choice {
                        value: value.into(),
                        label: value.into(),
                        ..Choice::default()
                    })
                    .collect()
            };
            if !game_page {
                page.sections[0].id = "test.tool".into();
                page.sections[0].items.push(
                    setting("language", false, Some(choices(&["english", "german"]))).unwrap(),
                );
                return Ok(page);
            }
            assert!(matches!(game, Some("alpha" | "beta" | "gamma")));
            let options = |values: &[&str]| Kind::Choice {
                options: choices(values),
                presentation: None,
            };
            let mut selected = item(
                "installations.selected",
                "Installation",
                options(&["mygs", "client"]),
            );
            selected.scope = Some(Scope::Game);
            selected.default = self
                .1
                .selection
                .lock()
                .unwrap()
                .clone()
                .unwrap_or(json!("mygs"));
            let mut numeric = item("hosting.fps", "Frame rate", options(&["60"]));
            numeric.scope = Some(Scope::Machine);
            numeric.default = json!("60");
            let machine = setting("downloads.pause_while_gaming", game_page, None).unwrap();
            let mut clear = button("clear_cache", "Clear cache", None, false);
            clear.remote = true;
            page.sections = vec![
                section(
                    "test.settings",
                    Surface::Panel,
                    Some(Tab::Advanced),
                    Some("Settings"),
                    vec![
                        selected,
                        setting("compatibility.environment", game_page, None).unwrap(),
                        setting("epic.legendary_executable", game_page, None).unwrap(),
                        numeric,
                        machine,
                    ],
                ),
                section(
                    "test.menu",
                    Surface::Menu,
                    None,
                    None,
                    vec![button("play-offline", "Play offline", None, true), clear],
                ),
            ];
            if game == Some("alpha") {
                page.sections[0]
                    .items
                    .push(button("store.import", "Resume import", None, false));
            }
            Ok(page)
        }

        fn extra_action(
            &self,
            game: Option<&str>,
            action: &str,
            input: Value,
        ) -> mygs_store_contract::StoreResult<Value> {
            self.1
                .actions
                .lock()
                .unwrap()
                .push(json!([game, action, input]));
            if action == "installations.selected" {
                *self.1.selection.lock().unwrap() = Some(input["value"].clone());
            }
            Ok(json!({}))
        }
    }

    struct ImportWorker(Arc<PageCalls>);

    impl Worker for ImportWorker {
        fn start(
            &self,
            record: &JobRecord,
            _: watch::Sender<Progress>,
            _: watch::Receiver<bool>,
        ) -> WorkFuture {
            self.0.worker.lock().unwrap().push(record.payload.clone());
            Box::pin(async { Ok(mygs_downloads::Outcome::Completed(Value::Null)) })
        }
    }

    const PAGE_PHONE: &str = "0f0e0d0c-0b0a-4908-8706-050403020100";

    async fn page_host() -> (Arc<TestHost>, Arc<Shared>, Arc<PageCalls>) {
        let calls = Arc::new(PageCalls::default());
        let fixture = registered_host(
            Box::new(PageStore(TestStore::new(), calls.clone())),
            HostPolicy {
                library_source: Some("testsource".into()),
                native_worker: Some((Arc::new(ImportWorker(calls.clone())), vec![JobKind::Import])),
                ..HostPolicy::default()
            },
            false,
            true,
        );
        let shared = page_host_for(&fixture).await;
        (fixture, shared, calls)
    }

    pub(in crate::host_daemon) async fn page_host_for(fixture: &TestHost) -> Arc<Shared> {
        use crate::host_daemon::{Options, supervise};
        use crate::host_library::{HostLibrary, InProcessLibrary};

        let root = fixture._dir.path();
        let config = root.join("config/mygs");
        let runtime = root.join("run");
        let profile = root.join("profile");
        for dir in [&config, &runtime, &profile] {
            mygs_runners::create_directory_no_symlinks(dir).unwrap();
        }
        let options = Options {
            profile,
            runtime,
            backend: root.join("unused-backend"),
            autostart: false,
            library: fixture.library.clone(),
            extension_timeouts: Default::default(),
            extension_secrets: Arc::new(
                crate::host_daemon::extension_secrets::MemorySecrets::default(),
            ),
            installer: Default::default(),
            source_keys: vec![],
            built_in_source: None,
            image_fetch: Arc::new(crate::host_daemon::extension_sources::CurlImages::default()),
            timing: Default::default(),
            legacy_process_prefix: None,
            steam_helper: None,
            network: false,
        };
        std::fs::write(
            &options.library.launcher_ini,
            format!(
                "[Launcher]\nsteam_roots={}\n",
                root.join("steam-library").display()
            ),
        )
        .unwrap();
        std::fs::write(root.join("game.exe"), b"fixture").unwrap();
        std::fs::write(&options.library.local_games, json!({"games": [{
            "key": "fixture", "name": "Local fixture", "executable": root.join("unused-game"), "cwd": root
        }, {
            "key": "windows", "name": "Windows fixture", "platform": "windows",
            "environment_id": "test", "executable": root.join("game.exe"), "cwd": root
        }]}).to_string()).unwrap();
        let library = InProcessLibrary::new(HostLibrary::new(
            options.library.clone(),
            Default::default(),
        ));
        let stores = fixture.stores.clone();
        library
            .set_store_catalogue(Arc::new(move || stores.catalogue()))
            .await;
        let mut stores =
            super::super::stores::Stores::new(config, &options.library.data_home, None).unwrap();
        stores.fixture_registry(fixture.stores.clone(), fixture.jobs.clone());
        let paths =
            supervise::Paths::new(&options.profile, &options.runtime, &options.backend).unwrap();
        let (hosting, task) = supervise::spawn(supervise::HostingContext {
            paths: paths.clone(),
            runtime: options.runtime.clone(),
            timing: options.timing.clone(),
            autostart: false,
            prefs: Box::new(Default::default),
            local_running: Box::new(|| false),
        });
        task.abort();
        let owner = super::super::local::local_identity(&options.profile).unwrap();
        let notifications =
            super::super::open_notifications(&options.library.data_home, &options.runtime);
        let metadata = crate::metadata::Metadata::new(stores.root());
        let controller_join =
            super::super::controller_join::ControllerJoin::installed(&options.backend);
        let admission = crate::admission::Admission::new(crate::admission::AdmissionConfig::new(
            &options.runtime,
        ))
        .unwrap();
        let storage_sweep =
            super::super::storage_sweep::Sweeper::for_host(&options.library.data_home);
        Arc::new(Shared {
            asks: crate::host_daemon::asks::Asks::new(&options.runtime.join("asks")),
            ask_sweep: Default::default(),
            sources: Arc::new(crate::host_daemon::sources_for(&options)),
            options,
            paths,
            library,
            hosting,
            stores,
            notifications,
            metadata,
            controller_join,
            usb_forward: Default::default(),
            now_playing: Default::default(),
            storage_sweep,
            admission: Arc::new(Mutex::new(admission)),
            local_owner: Arc::new(Mutex::new(Some(owner))),
            local_remote: Default::default(),
            shutdown: watch::channel(false).0,
            local: Default::default(),
            resolved: Default::default(),
            local_start: Default::default(),
            launch_checks: Default::default(),
            readiness: Default::default(),
            install_lock: Default::default(),
            asked_recomps: Default::default(),
            retype_lock: Default::default(),
            extension_job_contexts: Default::default(),
            prefs_write: Default::default(),
            last_config: Default::default(),
            spawned: Default::default(),
            reload: Default::default(),
            metrics: Default::default(),
            pad_tests: super::super::pad_test::Tests::installed(),
            shutting_down: Default::default(),
            stop_after_game: Default::default(),
            extension_changing: Default::default(),
            settings_events: Default::default(),
            local_live: Default::default(),
            hooks: Default::default(),
        })
    }

    async fn page_op(shared: &Arc<Shared>, request: Value) -> Value {
        super::super::control::handle(shared, request).await
    }

    async fn paired(shared: &Arc<Shared>, method: &str, path: &str, body: Value) -> (u16, Value) {
        let reply = super::super::api::handle(
            shared,
            &json!({
                "method": method, "path": path, "client": {"id": PAGE_PHONE}, "body": body
            }),
            None,
        )
        .await;
        (reply.status, serde_json::from_slice(&reply.body).unwrap())
    }

    fn page_game(key: &str) -> String {
        mygs_library::sha256_hex(&format!("testsource:{key}"))
    }

    fn page_item<'a>(page: &'a Value, id: &str) -> Option<&'a Value> {
        page["sections"]
            .as_array()?
            .iter()
            .flat_map(|s| s["items"].as_array().unwrap())
            .find(|i| i["id"] == id)
    }

    #[tokio::test]
    async fn owner_launch_action_checks_accept_unadvertised_store_recovery() {
        use crate::host_library::Viewer;
        use crate::resolver::{EPIC_SOURCE, STEAM_SOURCE};
        use mygs_library::sha256_hex;
        use std::os::unix::fs::PermissionsExt;

        let owner = Viewer {
            client: "",
            paired: false,
        };
        for source in [STEAM_SOURCE, EPIC_SOURCE] {
            let steam = source == STEAM_SOURCE;
            let fixture = registered_host(
                Box::new(TestStore::new()),
                HostPolicy {
                    library_source: Some(source.into()),
                    legacy_catalogue: steam,
                    ..HostPolicy::default()
                },
                false,
                false,
            );
            let shared = page_host_for(&fixture).await;
            let (ready, unavailable) = if steam {
                let root = fixture._dir.path();
                let apps = root.join("steam-library/steamapps");
                for app in ["620", "268910"] {
                    std::fs::create_dir_all(apps.join("common").join(app)).unwrap();
                    std::fs::write(
                        apps.join(format!("appmanifest_{app}.acf")),
                        format!(
                            "\"AppState\" {{ \"appid\" \"{app}\" \"name\" \"{app}\" \"installdir\" \"{app}\" \"StateFlags\" \"4\" }}"
                        ),
                    )
                    .unwrap();
                }
                let cwd = apps.join("common/620");
                let executable = cwd.join("unused-game");
                std::fs::write(&executable, "").unwrap();
                std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))
                    .unwrap();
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
                ("620", "268910")
            } else {
                ("beta", "alpha")
            };
            let game = sha256_hex(&format!("{source}:{ready}"));
            let page = page_op(&shared, json!({"type":"page.get", "game":game})).await;
            assert_eq!(page["ok"], true, "{page}");
            let mut actions = vec![
                "cloud-local",
                "cloud-retry",
                "cloud-use-local",
                "cloud-use-remote",
            ];
            if steam {
                actions.extend([
                    "cloud-steam",
                    "standalone",
                    "steam-client",
                    "standalone-cloud-local",
                    "standalone-cloud-retry",
                    "standalone-cloud-use-local",
                    "standalone-cloud-use-remote",
                ]);
            } else {
                actions.extend(["epic-play-offline", "epic-update-and-play"]);
            }
            for action in actions {
                assert!(page_item(&page["page"], action).is_none());
                shared
                    .check_launch_action(&game, action, owner)
                    .await
                    .unwrap_or_else(|error| panic!("{source} refused {action}: {}", error.code));
            }
            for action in ["unknown", "cloud-local-extra", "launch.cheats", "installer"] {
                assert_eq!(
                    shared
                        .check_launch_action(&game, action, owner)
                        .await
                        .unwrap_err()
                        .code,
                    "invalid-launch-action"
                );
            }
            for blocked in [
                sha256_hex(&format!("{source}:{unavailable}")),
                sha256_hex("local:fixture"),
                "ab".repeat(32),
            ] {
                assert!(
                    shared
                        .check_launch_action(&blocked, "cloud-local", owner)
                        .await
                        .is_err()
                );
            }
            // A paired device answers the Cloud and route question; the other owner
            // choices stay with the page's `remote` flag.
            let device = Viewer {
                client: PAGE_PHONE,
                paired: true,
            };
            for action in [
                "cloud-local",
                "cloud-retry",
                "cloud-use-local",
                "cloud-use-remote",
            ]
            .into_iter()
            .chain(
                ["steam-client", "cloud-steam"]
                    .into_iter()
                    .filter(|_| steam),
            ) {
                shared
                    .check_launch_action(&game, action, device)
                    .await
                    .unwrap_or_else(|error| panic!("{source} refused {action}: {}", error.code));
            }
            // The host asks a paired device no "Play with MyGS" question, so it takes no answer.
            for action in ["standalone", "standalone-cloud-local"] {
                assert_eq!(
                    shared
                        .check_launch_action(&game, action, device)
                        .await
                        .unwrap_err()
                        .code,
                    "owner-only",
                    "{source} {action}"
                );
            }
            for action in ["epic-play-offline", "epic-update-and-play", "nope"] {
                assert!(
                    shared
                        .check_launch_action(&game, action, device)
                        .await
                        .is_err(),
                    "{source} {action}"
                );
            }
            // An owner-only answer is refused by its typed code, whatever access switches an
            // older host stored for the device.
            let access = json!({"launch": false, "controllers_only": true});
            for (action, refused) in [
                ("standalone", "owner-only"),
                ("standalone-cloud-use-remote", "owner-only"),
            ] {
                let reply = super::super::api::handle(
                    &shared,
                    &json!({
                        "method": "POST", "path": "/mygs/internal/resolve-launch",
                        "client": {"id": PAGE_PHONE, "access": access},
                        "body": {"game": game, "launch_action": action}
                    }),
                    None,
                )
                .await;
                assert_eq!(
                    (
                        reply.status,
                        serde_json::from_slice::<Value>(&reply.body).unwrap()
                    ),
                    (403, json!({"error": refused})),
                    "{source} {action}"
                );
            }
        }
    }

    #[tokio::test]
    async fn store_and_local_game_pages_are_served_by_the_same_control_and_paired_routes() {
        use mygs_runners::standard::{Capture, Runner, support};

        let (_fixture, shared, _) = page_host().await;
        let game = page_game("beta");
        let owner = page_op(&shared, json!({"type": "page.get", "game": game})).await;
        let owner = &owner["page"];
        assert_eq!(owner["source"]["name"], "Test Store");
        assert_eq!(owner["source"]["id"], "test");
        assert_eq!(owner["source"]["kind"], "store");
        let (status, phone) = paired(
            &shared,
            "GET",
            &format!("/mygs/v1/games/{game}/page"),
            Value::Null,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(phone["source"], owner["source"]);
        assert_eq!(phone["game"], game);
        assert_eq!(owner["game"], game);
        for (index, id) in ["test.settings", "test.menu"].into_iter().enumerate() {
            assert_eq!(owner["sections"][index]["id"], id);
            assert_eq!(phone["sections"][index]["id"], id);
        }
        assert_ne!(phone["revision"], owner["revision"]);
        assert!(page_item(&phone, "play-offline").is_none());
        let store = page_op(&shared, json!({"type": "page.get", "store": "test"})).await;
        assert_eq!(store["page"]["source"], owner["source"]);
        assert_eq!(store["page"]["sections"][0]["id"], "test.tool");
        assert!(store["page"].get("standard").is_none());
        let local_id = mygs_library::sha256_hex("local:fixture");
        let local = page_op(&shared, json!({"type": "page.get", "game": local_id})).await;
        assert_eq!(local["page"]["source"]["kind"], "local");
        assert_eq!(local["page"]["source"]["id"], "local");
        assert_eq!(local["page"]["sections"], json!([]));
        assert_eq!(local["page"]["game"], local_id);
        let (status, remote_local) = paired(
            &shared,
            "GET",
            &format!("/mygs/v1/games/{local_id}/page"),
            Value::Null,
        )
        .await;
        assert_eq!(status, 200);
        for key in ["source", "game", "sections"] {
            assert_eq!(remote_local[key], local["page"][key], "{key}");
        }
        // m4: a store or local game's page carries its runner's standard support (sheet §0.3).
        assert!(
            owner["standard"]
                .as_object()
                .is_some_and(|map| !map.is_empty())
        );
        for (key, runner) in [("fixture", Runner::Native), ("windows", Runner::Proton)] {
            let id = mygs_library::sha256_hex(&format!("local:{key}"));
            let page = page_op(&shared, json!({"type": "page.get", "game": id})).await;
            let standard = page["page"]["standard"].as_object().unwrap();
            let rows = support(runner, Capture::None);
            assert_eq!(standard.len(), rows.len() + 1, "{key}");
            for (key, row) in rows {
                assert_eq!(standard[&key], serde_json::to_value(row).unwrap());
            }
            assert!(standard.contains_key("display.hdr"));
        }
        for kind in ["page.get", "page.set", "page.run"] {
            let reply = page_op(
                &shared,
                json!({"type": kind, "game": game, "store": "test"}),
            )
            .await;
            assert_eq!(reply["error"], "bad-body");
        }
        assert_eq!(
            paired(&shared, "GET", "/mygs/v1/stores/test/page", Value::Null)
                .await
                .0,
            404
        );
    }

    #[tokio::test]
    async fn store_page_writes_route_to_the_registry_or_store_and_reject_stale() {
        let (fixture, shared, calls) = page_host().await;
        let game = page_game("beta");
        let owner = page_op(&shared, json!({"type": "page.get", "game": game})).await;
        let page = &owner["page"];
        assert_eq!(page["sections"][0]["id"], "test.settings");
        assert!(page_item(page, "hosting.fps").is_none());
        let revision = &page["sections"][0]["revision"];
        let write = |revision: Value, values: Value| {
            json!({"type":"page.set", "game": game,
            "section": "test.settings", "revision": revision, "values": values})
        };
        let changed = page_op(
            &shared,
            write(
                revision.clone(),
                json!({
                    "compatibility.environment":"custom-env", "installations.selected":"client"
                }),
            ),
        )
        .await;
        assert_eq!(changed["ok"], true, "{changed}");
        let page = &changed["page"];
        assert_eq!(
            page_item(page, "compatibility.environment").unwrap()["from"],
            "game"
        );
        assert_eq!(
            page_item(page, "compatibility.environment").unwrap()["value"],
            "custom-env"
        );
        assert_eq!(
            page_item(page, "installations.selected").unwrap()["value"],
            "client"
        );
        let file = fixture
            ._dir
            .path()
            .join("config/mygs/compatibility-games.json");
        let stored = || serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(stored()[&game]["environmentId"], "custom-env");
        assert_eq!(
            *calls.actions.lock().unwrap(),
            [json!(["beta", "installations.selected", {"value":"client"}])]
        );
        let current = &page["sections"][0]["revision"];
        for (rev, values, code) in [
            (
                revision.clone(),
                json!({"installations.selected":"mygs"}),
                "page-stale",
            ),
            (
                current.clone(),
                json!({"compatibility.environment":"other", "installations.selected":"unknown"}),
                "value-invalid",
            ),
        ] {
            let refused = page_op(&shared, write(rev, values)).await;
            assert_eq!(refused["error"]["code"], code, "{refused}");
        }
        let (_, phone) = paired(
            &shared,
            "GET",
            &format!("/mygs/v1/games/{game}/page"),
            Value::Null,
        )
        .await;
        assert!(page_item(&phone, "epic.legendary_executable").is_none());
        assert!(page_item(page, "downloads.pause_while_gaming").is_some());
        assert!(page_item(&phone, "downloads.pause_while_gaming").is_none());
        let path = format!("/mygs/v1/games/{game}/values");
        for values in [
            json!({"epic.legendary_executable":"/tmp/fixture"}),
            json!({"compatibility.environment":"other", "downloads.pause_while_gaming":false}),
        ] {
            let denied = paired(
                &shared,
                "PUT",
                &path,
                json!({
                    "section":"test.settings", "revision":phone["sections"][0]["revision"],
                    "values":values
                }),
            )
            .await;
            assert_eq!(denied, (403, json!({"error": "owner-only"})));
        }
        shared
            .hosting
            .update(|view| view.native = json!({"running": game}));
        let refused = page_op(
            &shared,
            write(current.clone(), json!({"installations.selected":"mygs"})),
        )
        .await;
        assert_eq!(refused["error"]["code"], "game-running");
        shared.hosting.update(|view| view.native = json!({}));
        assert_eq!(calls.actions.lock().unwrap().len(), 1);
        assert_eq!(stored()[&game]["environmentId"], "custom-env");
        let unset = page_op(
            &shared,
            write(current.clone(), json!({"compatibility.environment":null})),
        )
        .await;
        assert_eq!(unset["ok"], true, "{unset}");
        assert!(page_item(&unset["page"], "compatibility.environment").unwrap()["value"].is_null());
        assert!(stored()[&game]["environmentId"].is_null());

        assert_eq!(
            shared.settings_events.since(0)["changes"][1]["value"],
            Value::Null
        );

        let store = page_op(&shared, json!({"type":"page.get", "store":"test"})).await;
        let revision = &store["page"]["sections"][0]["revision"];
        let write_store = |value| {
            json!({
                "type":"page.set", "store":"test", "section":"test.tool", "revision":revision,
                "values":{"language":value}
            })
        };
        let invalid = page_op(&shared, write_store("french")).await;
        assert_eq!(invalid["error"]["code"], "value-invalid");
        let stored = shared.stores.root().join("steam/content-settings.json");
        assert!(!stored.exists());
        // Steam's folder exists on a real host; this fixture has not created it yet.
        std::fs::create_dir_all(stored.parent().unwrap()).unwrap();
        let changed = page_op(&shared, write_store("german")).await;
        assert_eq!(changed["ok"], true, "{changed}");
        let setting = page_item(&changed["page"], "language").unwrap();
        assert_eq!(setting["value"], "german");
        assert_eq!(setting["from"], "machine");
        let saved: Value = serde_json::from_slice(&std::fs::read(stored).unwrap()).unwrap();
        assert_eq!(saved["language"], "german");
    }

    #[tokio::test]
    async fn store_menu_buttons_share_launch_eligibility_and_import_queue() {
        let (fixture, shared, calls) = page_host().await;
        let beta = page_game("beta");
        let viewer = crate::host_library::Viewer {
            client: "",
            paired: false,
        };
        assert!(
            shared
                .check_launch_action(&beta, "play-offline", viewer)
                .await
                .is_ok()
        );
        let alpha = page_game("alpha");
        assert!(
            shared
                .check_launch_action(&alpha, "play-offline", viewer)
                .await
                .is_err()
        );
        for (variant, status, code) in [
            ("forged", 400, "invalid-launch-action"),
            ("play-offline", 403, "owner-only"),
        ] {
            let refused = paired(
                &shared,
                "POST",
                "/mygs/internal/resolve-launch",
                json!({
                    "game":beta, "launch_action": variant
                }),
            )
            .await;
            assert_eq!(refused, (status, json!({"error":code})));
            assert!(!shared.resolved.lock().unwrap().contains_key(PAGE_PHONE));
        }
        let action = paired(
            &shared,
            "POST",
            &format!("/mygs/v1/games/{beta}/actions/clear_cache"),
            json!({}),
        )
        .await;
        assert_eq!(action.0, 200, "{action:?}");
        let imported = page_op(
            &shared,
            json!({"type":"page.run", "game":alpha, "item":"store.import"}),
        )
        .await;
        assert_eq!(imported["ok"], true, "{imported}");
        let jobs = fixture.jobs.list();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].kind, JobKind::Import);
        assert_eq!(jobs[0].game_id.as_deref(), Some("test:alpha"));
        finished(&fixture, &jobs[0].id).await;
        {
            let imports = calls.imports.lock().unwrap();
            assert_eq!(imports.len(), 1);
            assert_eq!(
                (imports[0].game.as_str(), imports[0].action),
                ("alpha", JobAction::Import)
            );
        }
        assert_eq!(calls.worker.lock().unwrap().len(), 1);
        assert_eq!(calls.worker.lock().unwrap()[0]["game"], "alpha");
        let store_action = page_op(
            &shared,
            json!({"type":"page.run", "store":"test", "item":"clear_cache"}),
        )
        .await;
        assert_eq!(store_action["ok"], true, "{store_action}");
        assert_eq!(
            *calls.actions.lock().unwrap(),
            [
                json!(["beta", "clear_cache", {}]),
                json!([null, "clear_cache", {}])
            ]
        );
    }

    async fn call(host: &Arc<TestHost>, op: &str, payload: Value) -> Result<Value> {
        dispatch(host, op, &payload).await
    }

    pub(in crate::host_daemon) async fn sign_in(host: &Arc<TestHost>) {
        let mut step = call(
            host,
            "store.sign-in",
            json!({"store":"test","input":{"input":"start"}}),
        )
        .await
        .unwrap();
        for input in [
            json!({"input":"accept","version":"1"}),
            json!({"input":"choose","method":"password"}),
            json!({"input":"password","username":"owner","password":"test-password"}),
            json!({"input":"code","code":"000000"}),
        ] {
            assert_ne!(step["step"], "done");
            step = call(host, "store.sign-in", json!({"store":"test","input":input}))
                .await
                .unwrap();
        }
        assert_eq!(step["step"], "done", "{step}");
        assert_eq!(step["account"]["state"], "connected");
    }

    /// A store whose pinned tools are missing refuses its sign-in with a typed code and
    /// queues nothing; once they are in place the same sign-in goes ahead.
    #[tokio::test(flavor = "multi_thread")]
    async fn sign_in_waits_for_the_store_support_download() {
        let tool = mygs_store_contract::PinnedTool {
            name: "tool",
            version: "1",
            url: "https://example.invalid/tool",
            sha256: "00",
            limit: 1,
        };
        let host = host(
            HostPolicy {
                content: mygs_store_contract::StoreContent::Tools(vec![tool]),
                ..HostPolicy::default()
            },
            false,
        );
        let error = call(
            &host,
            "store.sign-in",
            json!({"store":"test","input":{"input":"start"}}),
        )
        .await
        .unwrap_err();
        let error = error.downcast_ref::<StoreError>().expect("a typed refusal");
        assert_eq!(error.code, codes::STORE_SUPPORT_REQUIRED);
        assert!(
            host.jobs.list().is_empty(),
            "the refusal starts no download"
        );
        let folder = host.content_folder("test");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("tool"), b"x").unwrap();
        sign_in(&host).await;
    }

    async fn finished(host: &Arc<TestHost>, id: &str) -> JobRecord {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(record) = host.jobs.get(id).filter(|r| r.phase.finished()) {
                    return record;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the job finished")
    }

    /// GOG and Amazon run their jobs through `ContractWorker`: the library reloads when a
    /// job ends, completed or failed, so an installed game shows without a manual reload.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_contract_store_job_reloads_the_library_when_it_ends() {
        let host = host(HostPolicy::default(), false);
        sign_in(&host).await;
        let before = host.reloads.load(Ordering::SeqCst);
        let job = call(
            &host,
            "store.install",
            json!({"store":"test","game":"alpha","platform":"linux"}),
        )
        .await
        .unwrap();
        let record = finished(&host, job["id"].as_str().unwrap()).await;
        assert_eq!(record.phase, JobPhase::Completed, "{record:?}");
        assert_eq!(host.reloads.load(Ordering::SeqCst), before + 1);
        // A job that fails (its store went away before it started) reloads too.
        let host = with_workers(HostPolicy::default(), false, false);
        let job = call(
            &host,
            "store.install",
            json!({"store":"test","game":"alpha","platform":"linux"}),
        )
        .await
        .unwrap();
        host.stores.unregister("test").unwrap();
        let worker: Arc<dyn Worker> = Arc::new(ContractWorker {
            stores: host.stores.clone(),
            store: "test".into(),
            reload: host.job_reload(),
        });
        host.jobs.register_worker("test", JobKind::Download, worker);
        let record = finished(&host, job["id"].as_str().unwrap()).await;
        assert_eq!(record.phase, JobPhase::Failed, "{record:?}");
        assert_eq!(host.reloads.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_test_store_answers_every_store_operation() {
        let host = host(HostPolicy::default(), false);
        let list = call(&host, "store.list", json!({})).await.unwrap();
        assert_eq!(list["stores"][0]["identity"]["id"], "test");
        // The library source of the store's games, so the app finds a game's store.
        assert_eq!(list["stores"][0]["source"], "test");
        assert!(
            list["stores"][0]["capabilities"]["supported"]
                .as_array()
                .unwrap()
                .len()
                > 3
        );

        let account = call(&host, "store.account", json!({"store":"test"}))
            .await
            .unwrap();
        assert_eq!(account["state"], "signed_out");
        sign_in(&host).await;
        assert_eq!(
            host.reloads.load(Ordering::SeqCst),
            1,
            "sign-in reloads the catalogue"
        );
        let account = call(&host, "store.account", json!({"store":"test"}))
            .await
            .unwrap();
        assert_eq!(account["state"], "connected");

        let library = call(&host, "store.library", json!({"store":"test"}))
            .await
            .unwrap();
        let ids: Vec<_> = library
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["id"].clone())
            .collect();
        assert_eq!(ids, vec![json!("alpha"), json!("beta"), json!("gamma")]);

        call(&host, "store.sync", json!({"store":"test"}))
            .await
            .unwrap();
        assert_eq!(
            host.reloads.load(Ordering::SeqCst),
            2,
            "a sync reloads the catalogue"
        );

        let job = call(
            &host,
            "store.install",
            json!({"store":"test","game":"alpha","platform":"linux"}),
        )
        .await
        .unwrap();
        assert_eq!(
            (job["store"].clone(), job["game"].clone()),
            (json!("test"), json!("test:alpha"))
        );
        let record = finished(&host, job["id"].as_str().unwrap()).await;
        assert_eq!(record.phase, JobPhase::Completed, "{record:?}");
        assert_eq!(record.progress.done, Some(4096));
        let library = call(&host, "store.library", json!({"store":"test"}))
            .await
            .unwrap();
        assert_eq!(library[0]["install"], "installed");

        // A Move without a destination is refused before it queues.
        let refused = call(&host, "store.move", json!({"store":"test","game":"alpha"}))
            .await
            .unwrap_err();
        assert_eq!(
            refused.downcast_ref::<StoreError>().unwrap().code,
            codes::INVALID_REQUEST
        );
        for (op, game, location) in [
            ("store.update", "gamma", None),
            ("store.verify", "beta", None),
            ("store.repair", "alpha", None),
            ("store.move", "alpha", Some("/test-library-2")),
            ("store.uninstall", "alpha", None),
        ] {
            let job = call(
                &host,
                op,
                json!({"store":"test","game":game,"location":location}),
            )
            .await
            .unwrap();
            let record = finished(&host, job["id"].as_str().unwrap()).await;
            assert_eq!(record.phase, JobPhase::Completed, "{op}: {record:?}");
        }
        let library = call(&host, "store.library", json!({"store":"test"}))
            .await
            .unwrap();
        assert_eq!(library[0]["install"], "not_installed");
        assert_eq!(library[2]["install"], "installed");

        for legacy in ["store.extras", "store.extra-action"] {
            let error = call(&host, legacy, json!({"store": "test"}))
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "Unknown store action");
        }

        // A failure without a store code is still typed on this family.
        let untyped = super::reply(Err(anyhow::anyhow!("Choose a store")));
        assert_eq!(
            untyped,
            json!({"ok":false,"message":"Choose a store","error":{"category":"internal","code":"store-failed","message":"Choose a store"}})
        );

        call(&host, "store.sign-out", json!({"store":"test"}))
            .await
            .unwrap();
        let account = call(&host, "store.account", json!({"store":"test"}))
            .await
            .unwrap();
        assert_eq!(account["state"], "signed_out");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_without_a_folder_keeps_the_games_folder_it_was_queued_with() {
        for (location, expected) in [(None, "/games/Test"), (Some("/chosen"), "/chosen")] {
            let calls = Arc::new(PageCalls::default());
            let policy = HostPolicy {
                games_folder: Some(Arc::new(|| Some("/games/Test".into()))),
                ..HostPolicy::default()
            };
            let host = registered_host(
                Box::new(PageStore(TestStore::new(), calls.clone())),
                policy,
                false,
                false,
            );
            sign_in(&host).await;
            call(
                &host,
                "store.install",
                json!({"store":"test","game":"alpha","location":location}),
            )
            .await
            .unwrap();
            let imports = calls.imports.lock().unwrap();
            assert_eq!(imports[0].location, Some(expected.into()));
        }
    }

    #[tokio::test]
    async fn a_move_to_a_listed_location_queues_its_store_folder() {
        let host = with_workers(HostPolicy::default(), false, false);
        let root = host._dir.path().canonicalize().unwrap();
        let (default, other) = (root.join("Games"), root.join("Games/MyGS"));
        std::fs::create_dir_all(&other).unwrap();
        let data = mygs_library::layout::data(&host.library.data_home);
        std::fs::create_dir_all(&data).unwrap();
        super::super::locations::Locations {
            entries: vec![
                super::super::locations::Location {
                    path: default,
                    default: true,
                },
                super::super::locations::Location {
                    path: other.clone(),
                    default: false,
                },
            ],
            ..Default::default()
        }
        .save(&data.join("locations.json"))
        .unwrap();
        let job = call(
            &host,
            "store.move",
            json!({"store": "test", "game": "beta", "location": other}),
        )
        .await
        .unwrap();
        let record = host.jobs.get(job["id"].as_str().unwrap()).unwrap();
        assert_eq!(record.payload["location"], json!(other.join("test")));
    }
    #[tokio::test]
    async fn queued_store_jobs_use_the_store_folder_of_a_listed_location() {
        use crate::host_daemon::locations::{Location, Locations};

        for (store, op, location, expected) in [
            ("gog", "store.move", Some("Games/MyGS"), "Games/MyGS/GOG"),
            ("gog", "store.move", Some("Games"), "Games/GOG"),
            ("gog", "store.move", Some("Custom"), "Custom"),
            (
                "steam",
                "store.move",
                Some("Games/MyGS"),
                "Games/MyGS/Steam",
            ),
            ("steam", "store.install", None, "Games/Steam"),
            (
                "steam",
                "store.install",
                Some("Games/MyGS"),
                "Games/MyGS/Steam",
            ),
            (
                "steam",
                "store.import",
                Some("Games/MyGS"),
                "Games/MyGS/Steam",
            ),
        ] {
            let host = with_workers(HostPolicy::default(), false, false);
            let root = host._dir.path().canonicalize().unwrap();
            let default = root.join("Games");
            let other = default.join("MyGS");
            std::fs::create_dir_all(&other).unwrap();
            let data = mygs_library::layout::data(&host.library.data_home);
            std::fs::create_dir_all(&data).unwrap();
            Locations {
                entries: vec![
                    Location {
                        path: default,
                        default: true,
                    },
                    Location {
                        path: other,
                        default: false,
                    },
                ],
                ..Default::default()
            }
            .save(&data.join("locations.json"))
            .unwrap();
            // The mapping queue applies to a request that names a location.
            let resolved = location.and_then(|p| {
                super::super::locations::listed_store_dir(
                    &host.library.data_home,
                    &root.join(p),
                    || super::super::game_folders::games_folder(&host.library.extensions, store),
                )
                .unwrap()
            });
            let given = match location {
                Some(p) => resolved.unwrap_or_else(|| root.join(p)),
                None => root.join(expected),
            };
            assert_eq!(given, root.join(expected), "{op} {store}");
        }
    }

    #[tokio::test]
    async fn built_in_stores_register_the_job_kinds_they_run() {
        use JobKind::{Download, Import, Move, Repair, Uninstall, Update, Verify};

        let fixture = with_workers(HostPolicy::default(), false, false);
        let shared = page_host_for(&fixture).await;
        let stores = Arc::new(super::super::store_registry::host_stores(&shared).unwrap());
        register_workers(&stores, &fixture.jobs, fixture.as_ref());
        for (store, kinds) in [
            (
                "steam",
                &[Download, Update, Verify, Repair, Move, Uninstall, Import][..],
            ),
            (
                "epic",
                &[Download, Update, Verify, Repair, Move, Uninstall, Import][..],
            ),
            (
                "gog",
                &[Download, Update, Verify, Repair, Move, Uninstall, Import][..],
            ),
            ("amazon", &[Download, Update, Verify, Uninstall, Import][..]),
        ] {
            assert_eq!(
                fixture.jobs.worker_kinds(store),
                kinds
                    .iter()
                    .copied()
                    .collect::<std::collections::HashSet<_>>(),
                "{store}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn requests_name_a_registered_store_on_this_host() {
        let host = host(HostPolicy::default(), false);
        for payload in [
            json!({}),
            json!({"store":"Bad Id"}),
            json!({"store":"missing"}),
        ] {
            assert!(call(&host, "store.account", payload).await.is_err());
        }
        let remote = call(
            &host,
            "store.account",
            json!({"store":"test","hostId":"other"}),
        )
        .await
        .unwrap_err();
        assert!(remote.to_string().contains("this device only"));
        assert!(
            call(
                &host,
                "store.install",
                json!({"store":"test","game":"alpha","location":"relative"})
            )
            .await
            .is_err()
        );
        assert!(
            call(&host, "store.unknown", json!({"store":"test"}))
                .await
                .is_err()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_queue_keeps_one_job_per_game_and_resumes_an_unfinished_update() {
        let host = with_workers(HostPolicy::default(), false, false);
        let first = host
            .jobs
            .submit(
                JobKind::Update,
                "test",
                Some("test:gamma".into()),
                None,
                None,
                json!({}),
            )
            .unwrap();
        host.jobs.pause(&first.id).await.unwrap();
        let again = call(
            &host,
            "store.update",
            json!({"store":"test","game":"gamma"}),
        )
        .await
        .unwrap();
        assert_eq!(
            again["id"],
            json!(first.id),
            "the unfinished update is resumed"
        );
        assert_eq!(host.jobs.get(&first.id).unwrap().phase, JobPhase::Queued);
        let refused = call(
            &host,
            "store.verify",
            json!({"store":"test","game":"gamma"}),
        )
        .await
        .unwrap_err();
        assert_eq!(
            refused.downcast_ref::<StoreError>().unwrap().code,
            codes::BUSY
        );
    }

    const INTEGRITY_FIX: &str = "Some game files are damaged. Repair the game";

    fn integrity_host(found_by: JobKind) -> (Arc<TestHost>, String) {
        let mut host = with_workers(HostPolicy::default(), false, false);
        let mut verify = host
            .jobs
            .submit(
                found_by,
                "test",
                Some("test:gamma".into()),
                None,
                None,
                json!({"game": "gamma"}),
            )
            .unwrap();
        verify.phase = JobPhase::NeedsOwner {
            category: ErrorCategory::Integrity,
            fix: INTEGRITY_FIX.into(),
        };
        verify.last_error = Some(ErrorCategory::Integrity);
        verify.status = INTEGRITY_FIX.into();
        let root = host._dir.path().join("jobs");
        crate::operations::jobs::persist(&root.join(format!("{}.json", verify.id)), &verify)
            .unwrap();
        Arc::get_mut(&mut host).unwrap().jobs =
            Arc::new(Registry::open(root, Default::default(), Arc::new(SystemClock)).unwrap());
        (host, verify.id)
    }

    async fn takes_the_place_of(found_by: JobKind, op: &str, kind: JobKind) {
        use crate::host_daemon::{
            notification_control::on_job_event, notifications::Notifications,
        };
        use crate::operations::transfers::JobEvent;

        let (host, verify) = integrity_host(found_by);
        let notices = Notifications::open(&host._dir.path().join("notifications.json")).unwrap();
        let lookup = |id: &str| host.jobs.get(id);
        on_job_event(&notices, lookup, &JobEvent::NeedsOwner(verify.clone()));
        assert!(!notices.list()[0].resolved);
        let mut events = host.jobs.subscribe();

        let reply = call(&host, op, json!({"store":"test","game":"gamma"}))
            .await
            .unwrap();

        let jobs = host.jobs.list();
        // The list keeps only the newest job of a kind and game, so a new repair drops the ended
        // one. What the ended one was last is told by its event.
        let ended = match events.try_recv().unwrap() {
            JobEvent::Changed(ended) => ended,
            other => panic!("{other:?}"),
        };
        on_job_event(&notices, lookup, &JobEvent::Changed(ended.clone()));
        assert_eq!(jobs.len(), if found_by == kind { 1 } else { 2 });
        assert_eq!(ended.id, verify);
        // An update or repair that left broken files never reads as completed.
        let phase = match found_by {
            JobKind::Verify => JobPhase::Completed,
            _ => JobPhase::Cancelled,
        };
        assert_eq!(ended.phase, phase);
        assert_eq!(
            ended.payload["outcome"],
            json!({"category": "integrity", "fix": INTEGRITY_FIX})
        );
        let new = jobs.last().unwrap();
        assert_eq!(reply["id"], json!(new.id));
        assert_eq!(new.kind, kind);
        assert_eq!(new.phase, JobPhase::Queued);
        while let Ok(event) = events.try_recv() {
            on_job_event(&notices, lookup, &event);
        }
        assert!(notices.list()[0].resolved);
    }

    #[tokio::test]
    async fn repair_completes_an_integrity_verify_and_queues_repair() {
        takes_the_place_of(JobKind::Verify, "store.repair", JobKind::Repair).await;
    }

    #[tokio::test]
    async fn uninstall_completes_an_integrity_verify_and_queues_uninstall() {
        takes_the_place_of(JobKind::Verify, "store.uninstall", JobKind::Uninstall).await;
    }

    #[tokio::test]
    async fn repair_takes_the_place_of_an_update_that_left_broken_files() {
        takes_the_place_of(JobKind::Update, "store.repair", JobKind::Repair).await;
    }

    #[tokio::test]
    async fn uninstall_takes_the_place_of_an_update_that_left_broken_files() {
        takes_the_place_of(JobKind::Update, "store.uninstall", JobKind::Uninstall).await;
    }

    /// A save upload that waits for its next try blocks no uninstall, also not this one.
    #[tokio::test]
    async fn uninstall_takes_that_place_beside_a_waiting_save_upload() {
        let (host, update) = integrity_host(JobKind::Update);
        let game = Some("test:gamma".into());
        let upload = JobKind::CloudUpload;
        host.jobs
            .submit(upload, "test", game, None, None, json!({}))
            .unwrap();
        let request = json!({"store": "test", "game": "gamma"});
        call(&host, "store.uninstall", request).await.unwrap();
        assert_eq!(host.jobs.get(&update).unwrap().phase, JobPhase::Cancelled);
        let queued = |job: &JobRecord| job.kind == JobKind::Uninstall;
        assert_eq!(host.jobs.list().iter().filter(|job| queued(job)).count(), 1);
    }

    #[tokio::test]
    async fn repair_takes_the_place_of_a_failed_repair() {
        takes_the_place_of(JobKind::Repair, "store.repair", JobKind::Repair).await;
    }

    #[tokio::test]
    async fn uninstall_takes_the_place_of_a_failed_repair() {
        takes_the_place_of(JobKind::Repair, "store.uninstall", JobKind::Uninstall).await;
    }

    #[tokio::test]
    async fn a_running_download_still_blocks_repair() {
        struct Download;
        impl Worker for Download {
            fn start(
                &self,
                _: &JobRecord,
                _: watch::Sender<Progress>,
                mut stop: watch::Receiver<bool>,
            ) -> WorkFuture {
                Box::pin(async move {
                    let _ = stop.wait_for(|stopped| *stopped).await;
                    Ok(mygs_downloads::Outcome::Stopped)
                })
            }
        }

        let host = with_workers(HostPolicy::default(), false, false);
        host.jobs
            .register_worker("test", JobKind::Download, Arc::new(Download));
        let download = host
            .jobs
            .submit(
                JobKind::Download,
                "test",
                Some("test:gamma".into()),
                None,
                None,
                json!({}),
            )
            .unwrap();
        assert_eq!(
            host.jobs.get(&download.id).unwrap().phase,
            JobPhase::Running
        );
        let error = call(
            &host,
            "store.repair",
            json!({"store":"test","game":"gamma"}),
        )
        .await
        .unwrap_err();
        let error = error.downcast_ref::<StoreError>().unwrap();
        assert_eq!(error.category, ErrorCategory::Conflict);
        assert_eq!(error.code, codes::BUSY);
        assert_eq!(host.jobs.list().len(), 1);
        host.jobs.shutdown().await;
    }

    #[tokio::test]
    async fn an_integrity_verify_still_blocks_move() {
        let (host, verify) = integrity_host(JobKind::Verify);
        let error = call(&host, "store.move", json!({"store":"test","game":"gamma"}))
            .await
            .unwrap_err();
        let error = error.downcast_ref::<StoreError>().unwrap();
        assert_eq!(error.category, ErrorCategory::Conflict);
        assert_eq!(error.code, codes::BUSY);
        assert_eq!(host.jobs.list().len(), 1);
        assert_eq!(
            integrity_fix(&host.jobs.get(&verify).unwrap()),
            Some(INTEGRITY_FIX)
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn two_installs_of_one_game_at_once_queue_one_job() {
        let host = with_workers(HostPolicy::default(), false, false);
        let install = || {
            call(
                &host,
                "store.install",
                json!({"store":"test","game":"alpha","platform":"linux"}),
            )
        };
        // join polls the first until it awaits the store's plan, then starts the second.
        let (first, second) = tokio::join!(install(), install());
        first.unwrap();
        assert_eq!(
            second
                .unwrap_err()
                .downcast_ref::<StoreError>()
                .unwrap()
                .code,
            codes::BUSY
        );
        assert_eq!(host.jobs.list().len(), 1);
    }

    /// Two unfinished jobs of one game, as an older host could leave them.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_neither_replaces_nor_resumes_one_beside_a_third() {
        let submit = |host: &TestHost, kind| {
            let game = Some("test:gamma".to_owned());
            let job = host.jobs.submit(kind, "test", game, None, None, json!({}));
            job.unwrap().id
        };
        let (host, verify) = integrity_host(JobKind::Verify);
        submit(&host, JobKind::Move);
        let plan = mygs_store_contract::InstallPlan {
            game: "gamma".into(),
            action: JobAction::Repair,
            title: None,
            cover: None,
            locations: vec![],
            download_bytes: None,
            languages: vec![],
            transfer: None,
            payload: json!({}),
        };
        let replaced = Some((verify.as_str(), "busy"));
        let refused = host
            .jobs
            .submit_store_plan("test", "test:gamma".into(), plan, replaced)
            .unwrap_err();
        assert_eq!(
            refused.downcast_ref::<StoreError>().unwrap().code,
            codes::BUSY
        );
        assert_eq!(host.jobs.list().len(), 2);
        assert!(integrity_fix(&host.jobs.get(&verify).unwrap()).is_some());

        for (other, resumed) in [(JobKind::Repair, false), (JobKind::CloudUpload, true)] {
            let host = with_workers(HostPolicy::default(), false, false);
            let update = submit(&host, JobKind::Update);
            host.jobs.pause(&update).await.unwrap();
            submit(&host, other);
            let update_again = json!({"store":"test","game":"gamma"});
            let answer = call(&host, "store.update", update_again).await;
            assert_eq!(answer.is_ok(), resumed, "{other:?}: {answer:?}");
            let paused = host.jobs.get(&update).unwrap().phase == JobPhase::PausedByUser;
            assert_eq!(paused, !resumed, "{other:?}");
        }
    }

    /// The queue looked and waits for the store's plan; Retry of an ended job comes in between.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_retry_while_a_job_is_planned_leaves_one_job() {
        let calls = Arc::new(PageCalls::default());
        let store = Box::new(PageStore(TestStore::new(), calls.clone()));
        let host = registered_host(store, HostPolicy::default(), false, false);
        let game = || Some("test:alpha".to_owned());
        let ended = host
            .jobs
            .submit(JobKind::Repair, "test", game(), None, None, json!({}))
            .unwrap();
        host.jobs.cancel(&ended.id, true).await.unwrap();
        let ended = host.jobs.get(&ended.id).unwrap();
        assert_eq!(ended.phase, JobPhase::Cancelled);
        let retried = host.clone();
        *calls.planning.lock().unwrap() = Some(Box::new(move || {
            crate::host_daemon::job_control::resubmit(&retried.jobs, &ended).unwrap();
        }));
        let refused = call(
            &host,
            "store.install",
            json!({"store":"test","game":"alpha","platform":"linux"}),
        )
        .await
        .unwrap_err();
        let refused = refused.downcast_ref::<StoreError>().unwrap();
        assert_eq!(refused.code, codes::BUSY);
        let unfinished: Vec<_> = host
            .jobs
            .list()
            .into_iter()
            .filter(|job| !job.phase.finished())
            .collect();
        assert_eq!(unfinished.len(), 1, "{unfinished:?}");
        assert_eq!(unfinished[0].kind, JobKind::Repair);
    }

    /// Steam's older `steam.install`: no queue limit, a second update of a game is refused
    /// with Steam's own sentence (`busy`), never resumed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_store_without_update_resume_or_limit_keeps_its_older_refusals() {
        let policy = HostPolicy {
            queue: QueueRules {
                limit: None,
                resume_unfinished_update: false,
                duplicate: "This store game already has an active download operation".into(),
                full: String::new(),
            },
            ..HostPolicy::default()
        };
        let host = with_workers(policy, false, false);
        let update = host
            .jobs
            .submit(
                JobKind::Update,
                "test",
                Some("test:gamma".into()),
                None,
                None,
                json!({}),
            )
            .unwrap();
        host.jobs.pause(&update.id).await.unwrap();
        let refused = call(
            &host,
            "store.update",
            json!({"store":"test","game":"gamma"}),
        )
        .await
        .unwrap_err();
        let typed = refused.downcast_ref::<StoreError>().unwrap();
        assert_eq!(
            (typed.code.as_str(), typed.message.as_str()),
            (
                codes::BUSY,
                "This store game already has an active download operation"
            )
        );
        assert!(
            host.jobs.get(&update.id).unwrap().phase != JobPhase::Queued,
            "the paused update stays paused"
        );
        // Far more than 32 unfinished jobs of other games: no limit.
        for n in 0..40 {
            host.jobs
                .submit(
                    JobKind::Download,
                    "test",
                    Some(format!("test:other{n}")),
                    None,
                    None,
                    json!({}),
                )
                .unwrap();
        }
        call(
            &host,
            "store.install",
            json!({"store":"test","game":"alpha"}),
        )
        .await
        .expect("no queue limit");
    }

    /// Epic's older `epic.install`: 32 unfinished jobs at most, with Epic's sentence.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_full_queue_refuses_with_the_stores_sentence() {
        let policy = HostPolicy {
            queue: QueueRules {
                limit: Some(2),
                full: "This store's download queue is full".into(),
                ..QueueRules::default()
            },
            ..HostPolicy::default()
        };
        let host = with_workers(policy, false, false);
        for game in ["other1", "other2"] {
            host.jobs
                .submit(
                    JobKind::Download,
                    "test",
                    Some(format!("test:{game}")),
                    None,
                    None,
                    json!({}),
                )
                .unwrap();
        }
        let refused = call(
            &host,
            "store.install",
            json!({"store":"test","game":"alpha"}),
        )
        .await
        .unwrap_err();
        let typed = refused.downcast_ref::<StoreError>().unwrap();
        assert_eq!(
            (typed.code.as_str(), typed.message.as_str()),
            (codes::BUSY, "This store's download queue is full")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn account_changes_follow_the_store_policy() {
        let policy = HostPolicy {
            stop_jobs_on_account_change: true,
            sign_out_needs_idle_host: true,
            ..HostPolicy::default()
        };
        let busy = host(policy.clone(), true);
        let refused = call(&busy, "store.sign-out", json!({"store":"test"}))
            .await
            .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "Stop the game before signing out of Test Store"
        );
        // The desktop app starting or receiving a game counts too.
        let idle = host(policy.clone(), false);
        let refused = call(
            &idle,
            "store.sign-out",
            json!({"store":"test","clientPlaying":true}),
        )
        .await
        .unwrap_err();
        assert_eq!(
            refused.to_string(),
            "Stop the game before signing out of Test Store"
        );
        // A refusal is a typed conflict (`busy`), never `host-busy`, which opens the
        // desktop's launch dialog.
        let typed = refused.downcast_ref::<StoreError>().expect("typed refusal");
        assert_eq!(
            (typed.category, typed.code.as_str()),
            (ErrorCategory::Conflict, codes::BUSY)
        );
        let refusal = reply(Err(refused));
        assert_eq!(refusal["error"]["code"], codes::BUSY);
        assert_eq!(refusal["error"]["category"], "conflict");
        assert_eq!(
            refusal["message"],
            "Stop the game before signing out of Test Store"
        );
        // A store that does not need an idle host ignores it.
        let free = host(HostPolicy::default(), false);
        call(
            &free,
            "store.sign-out",
            json!({"store":"test","clientPlaying":true}),
        )
        .await
        .unwrap();

        let host = with_workers(policy, false, false);
        let job = host
            .jobs
            .submit(
                JobKind::Download,
                "test",
                Some("test:alpha".into()),
                None,
                None,
                json!({}),
            )
            .unwrap();
        sign_in(&host).await;
        assert_eq!(host.jobs.get(&job.id).unwrap().phase, JobPhase::Cancelled);
        call(&host, "store.sign-out", json!({"store":"test"}))
            .await
            .unwrap();

        // A QR sign-in completes on a poll: the jobs stop then, not on the earlier polls.
        let job = host
            .jobs
            .submit(
                JobKind::Download,
                "test",
                Some("test:alpha".into()),
                None,
                None,
                json!({}),
            )
            .unwrap();
        let mut step = Value::Null;
        for input in [
            // The notice was accepted by the first sign-in.
            json!({"input":"start"}),
            json!({"input":"choose","method":"qr"}),
            json!({"input":"continue"}),
        ] {
            step = call(
                &host,
                "store.sign-in",
                json!({"store":"test","input":input}),
            )
            .await
            .unwrap();
            assert!(!host.jobs.get(&job.id).unwrap().phase.finished());
        }
        assert_eq!(step["step"], "waiting", "{step}");
        let done = call(
            &host,
            "store.sign-in",
            json!({"store":"test","input":{"input":"continue"}}),
        )
        .await
        .unwrap();
        assert_eq!(done["account"]["state"], "connected", "{done}");
        assert_eq!(host.jobs.get(&job.id).unwrap().phase, JobPhase::Cancelled);
    }

    /// A store that fails to build stays listed with its identity and capabilities and the
    /// error, so its account card shows the error, and its operations answer it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_store_that_fails_to_build_stays_listed_with_its_error() {
        let host = host(HostPolicy::default(), false);
        let sample = TestStore::new();
        let stores = StoreRegistry::new();
        stores
            .register(
                sample.identity(),
                sample.capabilities(),
                HostPolicy {
                    library_source: Some("testsource".into()),
                    ..HostPolicy::default()
                },
                Box::new(|| anyhow::bail!("Download preferences are damaged")),
            )
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let broken = Arc::new(TestHost {
            stores: Arc::new(stores),
            jobs: host.jobs.clone(),
            reloads: Arc::default(),
            busy: false,
            syncs: SyncSlots::default(),
            library: LibraryInputs {
                launcher_ini: dir.path().join("Kyty.ini"),
                local_games: dir.path().join("config/mygs/local-games.json"),
                extensions: dir.path().join("extensions"),
                data_home: dir.path().join("data"),
            },
            _dir: dir,
        });
        let list = call(&broken, "store.list", json!({})).await.unwrap();
        let entry = &list["stores"][0];
        assert_eq!(entry["identity"]["id"], "test");
        assert_eq!(entry["identity"]["name"], "Test Store");
        assert_eq!(entry["source"], "testsource");
        assert_eq!(
            entry["capabilities"],
            serde_json::to_value(sample.capabilities()).unwrap()
        );
        assert_eq!(entry["error"], "Download preferences are damaged");
        let account = call(&broken, "store.account", json!({"store":"test"}))
            .await
            .unwrap_err();
        assert_eq!(account.to_string(), "Download preferences are damaged");
    }

    /// The app's store cards read how the host's last sync of each store went, so a failure
    /// goes once a later sync succeeds, whoever ran it.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_list_says_whether_the_last_sync_of_a_store_failed() {
        let host = host(HostPolicy::default(), false);
        let listed = |list: Value| list["stores"][0].get("sync_failed").cloned();
        assert_eq!(
            listed(call(&host, "store.list", json!({})).await.unwrap()),
            None
        );
        let slot = host.sync_slot("test");
        let _ = slot
            .run(|| async { anyhow::bail!("Unlock your keyring") })
            .await;
        assert_eq!(
            listed(call(&host, "store.list", json!({})).await.unwrap()),
            Some(json!(true))
        );
        sign_in(&host).await;
        call(&host, "store.sync", json!({"store":"test"}))
            .await
            .unwrap();
        assert_eq!(
            listed(call(&host, "store.list", json!({})).await.unwrap()),
            None
        );
    }

    /// A host whose test store went away, as an extension store does when it is removed.
    async fn without_its_store(workers: bool) -> Arc<TestHost> {
        let host = with_workers(HostPolicy::default(), false, workers);
        detach_store(&host, "test").await.unwrap();
        host
    }

    async fn attach_test_store(host: &Arc<TestHost>) {
        let sample = TestStore::new();
        attach_store(
            host,
            sample.identity(),
            sample.capabilities(),
            HostPolicy::default(),
            // Signed in, as a store that comes back keeps its account.
            Box::new(|| {
                let store = TestStore::new();
                store.sign_in_step(SignInInput::Start)?;
                for input in TestStore::password_sign_in() {
                    store.sign_in_step(input)?;
                }
                Ok(Box::new(store))
            }),
        )
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_store_registered_at_runtime_is_listed_and_installs() {
        let host = without_its_store(false).await;
        let list = call(&host, "store.list", json!({})).await.unwrap();
        assert_eq!(list["stores"], json!([]));
        let reloads = host.reloads.load(Ordering::SeqCst);
        attach_test_store(&host).await;
        assert_eq!(
            host.reloads.load(Ordering::SeqCst),
            reloads + 1,
            "adding a store reloads the library"
        );
        let list = call(&host, "store.list", json!({})).await.unwrap();
        assert_eq!(list["stores"][0]["identity"]["id"], "test");
        let job = call(
            &host,
            "store.install",
            json!({"store":"test","game":"alpha","platform":"linux"}),
        )
        .await
        .unwrap();
        // Its workers came with it: the job runs to its end.
        let record = finished(&host, job["id"].as_str().unwrap()).await;
        assert_eq!(record.phase, JobPhase::Completed, "{record:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unregistering_fails_its_jobs_with_extension_unavailable_and_keeps_files() {
        // Without workers the job stays queued, as one waiting its turn does.
        let host = with_workers(HostPolicy::default(), false, false);
        let job = call(
            &host,
            "store.install",
            json!({"store":"test","game":"alpha","platform":"linux"}),
        )
        .await
        .unwrap();
        let id = job["id"].as_str().unwrap().to_owned();
        let reloads = host.reloads.load(Ordering::SeqCst);
        detach_store(&host, "test").await.unwrap();
        assert_eq!(host.reloads.load(Ordering::SeqCst), reloads + 1);
        let record = host.jobs.get(&id).unwrap();
        assert_eq!(record.phase, JobPhase::Failed);
        assert_eq!(
            record.last_error_code.as_deref(),
            Some(codes::EXTENSION_UNAVAILABLE)
        );
        // Its data stays for the next attempt.
        assert!(crate::operations::transfers::holds_data(&record));
        // The store refuses new work with a typed answer.
        let refused = call(&host, "store.account", json!({"store":"test"}))
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("not available"), "{refused}");
        assert!(detach_store(&host, "test").await.is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_that_starts_after_its_store_went_away_keeps_extension_unavailable() {
        // Queued while no worker runs it, as one waiting for a free slot is.
        let host = with_workers(HostPolicy::default(), false, false);
        let job = call(
            &host,
            "store.install",
            json!({"store":"test","game":"alpha","platform":"linux"}),
        )
        .await
        .unwrap();
        let id = job["id"].as_str().unwrap().to_owned();
        // The store is gone but its worker is still registered when the slot frees.
        host.stores.unregister("test").unwrap();
        let worker: Arc<dyn Worker> = Arc::new(ContractWorker {
            stores: host.stores.clone(),
            store: "test".into(),
            reload: host.job_reload(),
        });
        host.jobs.register_worker("test", JobKind::Download, worker);
        let record = finished(&host, &id).await;
        assert_eq!(record.phase, JobPhase::Failed, "{record:?}");
        assert_eq!(
            record.last_error_code.as_deref(),
            Some(codes::EXTENSION_UNAVAILABLE)
        );
        attach_test_store(&host).await;
        let record = finished(&host, &id).await;
        assert_eq!(record.phase, JobPhase::Completed, "{record:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn registering_again_resumes_its_queued_jobs() {
        let host = with_workers(HostPolicy::default(), false, false);
        let job = call(
            &host,
            "store.install",
            json!({"store":"test","game":"alpha","platform":"linux"}),
        )
        .await
        .unwrap();
        let id = job["id"].as_str().unwrap().to_owned();
        detach_store(&host, "test").await.unwrap();
        assert_eq!(host.jobs.get(&id).unwrap().phase, JobPhase::Failed);
        attach_test_store(&host).await;
        let record = finished(&host, &id).await;
        assert_eq!(record.phase, JobPhase::Completed, "{record:?}");
        assert_eq!(record.last_error_code, None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stores_own_sync_is_used_when_it_has_one() {
        let calls = Arc::new(AtomicUsize::new(0));
        let policy = HostPolicy {
            sync: Some(Arc::new({
                let calls = calls.clone();
                move || {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Box::pin(async { Ok(json!({"old":"reply"})) })
                }
            })),
            ..HostPolicy::default()
        };
        let host = host(policy, false);
        // Signed out, nothing syncs.
        let reply = call(&host, "store.sync", json!({"store":"test"}))
            .await
            .unwrap();
        assert_eq!(reply, json!({}));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        sign_in(&host).await;
        let reloads = host.reloads.load(Ordering::SeqCst);
        let reply = call(&host, "store.sync", json!({"store":"test"}))
            .await
            .unwrap();
        assert_eq!(reply, json!({}));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(host.reloads.load(Ordering::SeqCst), reloads);
    }

    /// A store with no account whose support is missing (Amazon without nile) runs no
    /// background work; one whose keyring is locked keeps its account and still does.
    #[test]
    fn unavailable_without_an_account_is_no_session() {
        use mygs_store_contract::Account;
        let unavailable = Account {
            state: AccountState::Unavailable,
            ..Account::signed_out()
        };
        assert!(no_session(&Account::signed_out()));
        assert!(no_session(&unavailable));
        assert!(!no_session(&Account {
            name: Some("owner".into()),
            ..unavailable
        }));
        assert!(!no_session(&Account {
            state: AccountState::Connected,
            ..Account::signed_out()
        }));
    }

    /// A signed-out store's `store.sync` (the title-bar refresh) runs nothing, and a
    /// signed-out store is no store the host's background work may run for.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_signed_out_store_syncs_nothing() {
        let host = host(HostPolicy::default(), false);
        assert!(!may_run(host.stores.clone(), "test").await);
        call(&host, "store.sync", json!({"store":"test"}))
            .await
            .unwrap();
        assert_eq!(host.reloads.load(Ordering::SeqCst), 0, "nothing synced");
        sign_in(&host).await;
        assert!(may_run(host.stores.clone(), "test").await);
        call(&host, "store.sign-out", json!({"store":"test"}))
            .await
            .unwrap();
        assert!(!may_run(host.stores.clone(), "test").await);
    }
}
