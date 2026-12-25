//! Store-type extensions in the host's store registry. Built-in stores register in
//! `store_registry::host_stores`; an extension store is added and removed here, from the
//! extension lifecycle (install, remove, rollback, enable and disable) and at host start.
//!
//! `ExtensionStore` is the `Store` contract over a store-type adapter: each method is one
//! adapter call (`account.get`, `store.library`, `launch.plan`, ...). The contract is
//! blocking, so each call blocks its thread on the host runtime; the host calls stores from
//! blocking threads only. Its jobs run in the host queue as guardian-owned workers
//! (`extension_store_worker`), never through `Store::job_worker`.
use super::Shared;
use super::store_ops::{HostStores, attach_store, detach_store};
use super::store_registry::HostPolicy;
use anyhow::Context;
use mygs_extension::adapter::AdapterError;
use mygs_extension::protocol::{Hello, LaunchPlan, STORE_READINESS, STORE_ROUTE_FACTS};
use mygs_extension::supervisor::Supervisor;
use mygs_store_contract::{
    Account, Capabilities, Capability, CloudCapability, CloudRequest, CloudState, ErrorCategory,
    InstallPlan, InstallRequest, JobAction, JobInput, JobOutcome, JobWorker, LaunchRecipe,
    LaunchRequest, ProgressSink, Readiness, RouteEvidence, RouteFacts, SignInInput, SignInStep,
    StopSignal, Store, StoreError, StoreGame, StoreId, StoreIdentity, StoreResult, codes,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

/// How long each kind of store call may take before it fails with `extension-unavailable`.
#[derive(Debug, Clone)]
pub struct StoreTimeouts {
    pub account: Duration,
    pub library: Duration,
    pub plan: Duration,
    pub sync: Duration,
    /// Everything else (routes, launch plans, cloud, page).
    pub call: Duration,
}

impl Default for StoreTimeouts {
    fn default() -> Self {
        Self {
            account: Duration::from_secs(10),
            library: Duration::from_secs(60),
            plan: Duration::from_secs(15),
            sync: Duration::from_secs(120),
            call: Duration::from_secs(5),
        }
    }
}

/// The `Store` contract forwarded to one store-type adapter.
#[derive(Clone)]
pub struct ExtensionStore {
    identity: StoreIdentity,
    capabilities: Capabilities,
    supervisor: Arc<Supervisor>,
    runtime: tokio::runtime::Handle,
    timeouts: StoreTimeouts,
    /// The adapter describes pages (`page.describe`, `action.run`): the store's extras.
    page: bool,
    /// The adapter declares `store.readiness`; otherwise a known route is ready.
    readiness: bool,
    /// The adapter declares `store.route_facts`; otherwise a game has no routes to choose.
    route_facts: bool,
}

/// The contract's capabilities from the adapter's `hello.store`; unknown words are ignored.
fn declared(hello: &Hello) -> anyhow::Result<(String, Capabilities)> {
    let store = hello.store.as_ref().context("not a store adapter")?;
    let supported: BTreeSet<Capability> = store
        .capabilities
        .iter()
        .filter_map(|word| serde_json::from_value(json!(word)).ok())
        .collect();
    let cloud = serde_json::from_value(store.cloud.clone()).unwrap_or(CloudCapability::None);
    Ok((store.name.clone(), Capabilities { supported, cloud }))
}

/// One line of at most 200 characters, for an adapter's sentence.
fn line(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(200).collect()
}

/// `SignInInput` as its contract JSON; the type only deserializes, so the host spells it out.
fn input_json(input: &SignInInput) -> Value {
    match input {
        SignInInput::Start => json!({"input": "start"}),
        SignInInput::Accept { version } => json!({"input": "accept", "version": version}),
        SignInInput::Choose { method } => json!({"input": "choose", "method": method}),
        SignInInput::WebPage { finish_url } => {
            json!({"input": "web_page", "finish_url": finish_url.expose()})
        }
        SignInInput::Continue => json!({"input": "continue"}),
        SignInInput::Password { username, password } => {
            json!({"input": "password", "username": username, "password": password.expose()})
        }
        SignInInput::Code { code } => json!({"input": "code", "code": code.expose()}),
        SignInInput::Cancel => json!({"input": "cancel"}),
    }
}

fn store_failed() -> StoreError {
    StoreError::new(
        ErrorCategory::Internal,
        codes::STORE_FAILED,
        "The store extension gave an answer MyGS cannot use.",
    )
}

/// `job_worker` of an extension store: its jobs run in the host queue under the guardian,
/// so this one is never asked to run.
struct QueueOnly;

impl JobWorker for QueueOnly {
    fn run(
        &self,
        _: &JobInput,
        _: &dyn ProgressSink,
        _: &dyn StopSignal,
    ) -> StoreResult<JobOutcome> {
        Err(StoreError::new(
            ErrorCategory::Internal,
            codes::STORE_FAILED,
            "This store's jobs run in the host's download queue.",
        ))
    }
}

impl ExtensionStore {
    /// Asks the adapter's `hello` for the store's name and capabilities. Call on the runtime.
    pub async fn connect(
        id: &str,
        icon: String,
        supervisor: Arc<Supervisor>,
        timeouts: StoreTimeouts,
    ) -> anyhow::Result<Self> {
        let id = StoreId::new(id)?;
        let hello = supervisor.hello().await.context(NoHello)?;
        let (name, capabilities) = declared(&hello)?;
        Ok(Self {
            identity: StoreIdentity { id, name, icon },
            capabilities,
            supervisor,
            runtime: tokio::runtime::Handle::current(),
            timeouts,
            page: hello.has("page"),
            readiness: hello.has(STORE_READINESS),
            route_facts: hello.has(STORE_ROUTE_FACTS),
        })
    }

    fn log(&self, method: &str, what: &str) {
        mygs_library::log::line(
            "stores",
            &format!("store {}: {method}: {what}", self.identity.id.as_str()),
        );
    }

    /// The typed error for a failed call: an adapter's contract code is kept, any other
    /// answer is `store-failed`, and no answer at all (hung, crashed, not started) is
    /// `extension-unavailable`. The original text is logged.
    fn failure(&self, method: &str, error: anyhow::Error) -> StoreError {
        self.log(method, &format!("{error:#}"));
        match error.downcast_ref::<AdapterError>() {
            Some(e) => match codes::category(&e.code) {
                Some(category) => StoreError::new(category, e.code.clone(), line(&e.message)),
                None => StoreError::new(
                    ErrorCategory::Internal,
                    codes::STORE_FAILED,
                    "The store extension failed.",
                ),
            },
            None => StoreError::new(
                ErrorCategory::Temporary,
                codes::EXTENSION_UNAVAILABLE,
                "The store extension did not answer.",
            ),
        }
    }

    fn call<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> StoreResult<T> {
        let reply =
            self.runtime
                .block_on(self.supervisor.call_within(method, params, Some(timeout)));
        let value = reply.map_err(|e| self.failure(method, e))?;
        serde_json::from_value(value).map_err(|e| {
            self.log(method, &format!("invalid reply: {e}"));
            store_failed()
        })
    }

    /// The request's route when it is one of the game's routes. An adapter without
    /// `store.route_facts` lists none, so any route stands and `launch.plan` judges the game.
    fn launch_route(&self, request: &LaunchRequest) -> StoreResult<String> {
        if !self.route_facts {
            self.capabilities.require(Capability::Launch)?;
            return Ok(request.route.clone());
        }
        self.route_facts(&request.game, &[])?
            .routes
            .into_iter()
            .find(|r| r.id == request.route)
            .map(|r| r.id)
            .ok_or_else(|| {
                StoreError::new(
                    ErrorCategory::Internal,
                    codes::ROUTE_UNKNOWN,
                    "This route is not one of the game's routes.",
                )
            })
    }
}

/// An adapter-supplied code outside the table becomes its category's general code.
fn coded(code: &str, category: ErrorCategory) -> String {
    match codes::category(code) {
        Some(c) if c == category => code.to_owned(),
        _ => codes::fallback(category).to_owned(),
    }
}

impl Store for ExtensionStore {
    fn identity(&self) -> StoreIdentity {
        self.identity.clone()
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }

    fn account(&self) -> StoreResult<Account> {
        self.capabilities.require(Capability::Account)?;
        let account: Account = self.call("account.get", json!({}), self.timeouts.account)?;
        // "Waiting for Steam" comes only from the built-in Steam store.
        Ok(Account {
            waiting: false,
            ..account
        })
    }

    fn sign_in_step(&self, input: SignInInput) -> StoreResult<SignInStep> {
        self.capabilities.require(Capability::Account)?;
        let params = json!({"input": input_json(&input)});
        self.call("account.sign_in_step", params, self.timeouts.account)
    }

    fn sign_out(&self) -> StoreResult<()> {
        self.capabilities.require(Capability::Account)?;
        self.call::<Value>("account.sign_out", json!({}), self.timeouts.account)
            .map(drop)
    }

    fn library(&self) -> StoreResult<Vec<StoreGame>> {
        #[derive(serde::Deserialize)]
        struct Games {
            games: Vec<StoreGame>,
        }
        let mut games = self
            .call::<Games>("store.library", json!({}), self.timeouts.library)?
            .games;
        // A bad game id is dropped, not the game: the library keeps working.
        let mut dropped = 0;
        for game in &mut games {
            let (kept, bad) = mygs_store_contract::keep_valid_ids(std::mem::take(&mut game.ids));
            game.ids = kept;
            dropped += bad;
        }
        if dropped > 0 {
            self.log(
                "store.library",
                &format!("dropped {dropped} invalid game ids"),
            );
        }
        let mut ids = BTreeSet::new();
        for game in &games {
            if game.id.is_empty()
                || game.title.trim().is_empty()
                || game.platforms.is_empty()
                || !ids.insert(&game.id)
            {
                self.log(
                    "store.library",
                    "a game without id, title or platform, or twice",
                );
                return Err(store_failed());
            }
        }
        Ok(games)
    }

    fn sync(&self) -> StoreResult<()> {
        self.call::<Value>("store.sync", json!({}), self.timeouts.sync)
            .map(drop)
    }

    fn plan_install(&self, request: &InstallRequest) -> StoreResult<InstallPlan> {
        self.capabilities.require(request.action.into())?;
        let mut plan: InstallPlan = self.call(
            "store.plan_install",
            json!({"request": request}),
            self.timeouts.plan,
        )?;
        if plan.game != request.game || plan.action != request.action {
            self.log(
                "store.plan_install",
                "the plan names another game or action",
            );
            return Err(store_failed());
        }
        // The host keeps the location it chose beside the adapter's own payload.
        plan.payload = json!({"location": request.location, "store": plan.payload});
        Ok(plan)
    }

    fn job_worker(&self, action: JobAction) -> StoreResult<Arc<dyn JobWorker>> {
        self.capabilities.require(action.into())?;
        Ok(Arc::new(QueueOnly))
    }

    fn select_installation(&self, game: &str, installation: Option<&str>) -> StoreResult<()> {
        self.capabilities.require(Capability::Installations)?;
        let params = json!({"game": game, "installation": installation});
        self.call::<Value>("store.select_installation", params, self.timeouts.call)
            .map(drop)
    }

    fn route_facts(
        &self,
        game: &str,
        evidence: &[mygs_store_contract::EvidenceRecord],
    ) -> StoreResult<RouteFacts> {
        self.capabilities.require(Capability::Launch)?;
        if !self.route_facts {
            return Ok(RouteFacts {
                game: game.to_owned(),
                build: None,
                routes: Vec::new(),
                preferred: None,
            });
        }
        let mut reply: Value = self.call(
            "store.route_facts",
            json!({"game": game}),
            self.timeouts.call,
        )?;
        // The host reads the evidence, so an adapter never sends it.
        for route in reply["routes"].as_array_mut().into_iter().flatten() {
            route["evidence"] = json!(RouteEvidence::default());
        }
        let mut facts: RouteFacts = serde_json::from_value(reply).map_err(|e| {
            self.log("store.route_facts", &format!("invalid reply: {e}"));
            store_failed()
        })?;
        if facts.game != game {
            self.log("store.route_facts", "the facts name another game");
            return Err(store_failed());
        }
        for route in &mut facts.routes {
            route.evidence =
                RouteEvidence::select(evidence, game, facts.build.as_deref(), &route.id);
            for blocker in &mut route.blockers {
                blocker.code = coded(&blocker.code, blocker.category);
            }
        }
        Ok(facts)
    }

    fn readiness(&self, request: &LaunchRequest) -> StoreResult<Readiness> {
        let route = self.launch_route(request)?;
        if !self.readiness {
            return Ok(Readiness {
                route,
                checks: Vec::new(),
                pending: Vec::new(),
            });
        }
        let params = json!({"game": request.game, "route": route, "offline": request.offline});
        let mut readiness: Readiness = self.call("store.readiness", params, self.timeouts.call)?;
        if readiness.route != route {
            self.log("store.readiness", "the readiness names another route");
            return Err(store_failed());
        }
        for check in &mut readiness.checks {
            check.message = line(&check.message);
            if codes::category(&check.code).is_none() {
                check.code = codes::STORE_FAILED.to_owned();
            }
        }
        Ok(readiness)
    }

    fn recipe(&self, request: &LaunchRequest) -> StoreResult<LaunchRecipe> {
        let route = self.launch_route(request)?;
        let mut params = json!({"game": request.game, "standard": {}, "values": {},
            "capture": "gamescope", "play": "local", "controllers": []});
        if let Some(device) = self.supervisor.device() {
            params["device"] = json!(device);
        }
        let plan: LaunchPlan = self.call("launch.plan", params, self.timeouts.call)?;
        let Some((program, arguments)) = plan
            .argv
            .split_first()
            .filter(|_| plan.validate_protocol(3).is_ok())
        else {
            self.log(
                "launch.plan",
                "no program, or an unknown compatibility tool",
            );
            return Err(store_failed());
        };
        Ok(LaunchRecipe {
            route,
            executable: program.into(),
            arguments: arguments.to_vec().into(),
            environment: plan.env,
            working_directory: Some(plan.cwd),
            compatibility_tool: plan.compat.map(|c| c.kind),
            progress_location: None,
            prepare: Vec::new(),
            played_offline: request.offline,
            prefix: None,
        })
    }

    fn cloud(&self, game: &str, request: CloudRequest) -> StoreResult<CloudState> {
        if self.capabilities.cloud == CloudCapability::None {
            return Err(StoreError::new(
                ErrorCategory::Unsupported,
                codes::UNSUPPORTED,
                "This store keeps no cloud progress",
            ));
        }
        let params = json!({"game": game, "request": request});
        self.call("store.cloud", params, self.timeouts.call)
    }

    fn extras(&self, game: Option<&str>) -> StoreResult<mygs_page::Description> {
        if !self.page {
            return Ok(mygs_page::Description::default());
        }
        self.call("page.describe", json!({"game": game}), self.timeouts.call)
    }

    fn extra_action(&self, game: Option<&str>, action: &str, input: Value) -> StoreResult<Value> {
        if !self.page {
            return Err(StoreError::new(
                ErrorCategory::Unsupported,
                codes::ACTION_UNKNOWN,
                "This store has no such action",
            ));
        }
        let params = json!({"game": game, "action": action, "input": input});
        self.call("action.run", params, self.timeouts.call)
    }
}

/// What the host does around an extension store: its games carry the extension id as their
/// library source, and its jobs run as guardian-owned extension workers.
pub(super) fn policy_for(shared: &Arc<Shared>, ext: &str) -> HostPolicy {
    let worker: Arc<dyn crate::operations::transfers::Worker> = Arc::new(
        super::extension_store_worker::ExtensionStoreWorker(Arc::downgrade(shared)),
    );
    HostPolicy {
        library_source: Some(ext.to_owned()),
        native_worker: Some((worker, super::store_ops::STORE_JOB_KINDS.to_vec())),
        games_folder: Some(super::store_registry::games_folder_hook(shared, ext)),
        ..Default::default()
    }
}

/// Adds the store of extension `id` when it is an enabled extension of the `store` type. An
/// adapter whose `hello` fails (a crash or a slow first start) is tried again in the
/// background until it answers, the extension goes, or the store is added another way.
pub(super) async fn attach(shared: &Arc<Shared>, id: &str) {
    if !try_attach(shared, id).await {
        retry_attach(shared, id);
    }
}

/// The first retry waits this long, each next one twice as long up to `RETRY_MAX`.
const RETRY_FIRST: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(300);

fn retry_attach(shared: &Arc<Shared>, id: &str) {
    // One retry loop per store, whoever asked for it.
    static RETRYING: std::sync::Mutex<BTreeSet<String>> = std::sync::Mutex::new(BTreeSet::new());
    let retrying = || RETRYING.lock().unwrap_or_else(|e| e.into_inner());
    if !retrying().insert(id.to_owned()) {
        return;
    }
    let (shared, id) = (Arc::downgrade(shared), id.to_owned());
    tokio::spawn(async move {
        let mut wait = RETRY_FIRST;
        loop {
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(RETRY_MAX);
            let Some(shared) = shared.upgrade() else {
                break;
            };
            let added = shared
                .stores
                .store_registry()
                .is_ok_and(|stores| stores.policy(&id).is_ok());
            if added || try_attach(&shared, &id).await {
                break;
            }
        }
        retrying().remove(&id);
    });
}

/// Why `connect` failed: the adapter did not answer `hello`, worth trying again. Any other
/// failure (an invalid id or hello) is the same on every try.
#[derive(Debug)]
struct NoHello;
impl std::fmt::Display for NoHello {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no hello")
    }
}

/// `false` only when the adapter did not answer `hello`, worth trying again.
async fn try_attach(shared: &Arc<Shared>, id: &str) -> bool {
    // An extension never replaces a built-in store.
    if let Err(refused) = super::store_registry::refuse_reserved(id) {
        mygs_library::log::line(
            "stores",
            &format!("store {id}: not added: {}", refused.code),
        );
        return true;
    }
    let Some((supervisor, badge)) = shared.library.0.lock().await.store_extension(id) else {
        return true;
    };
    // An icon of the extension's own, served by `extensions.icon` (the apps load it).
    let icon = format!("extension:{}", badge.unwrap_or_default());
    let store = match ExtensionStore::connect(id, icon, supervisor, StoreTimeouts::default()).await
    {
        Ok(store) => store,
        Err(error) => {
            let again = error.is::<NoHello>();
            let later = if again { ", tried again later" } else { "" };
            mygs_library::log::line(
                "stores",
                &format!("store {id}: not added{later}: {error:#}"),
            );
            return !again;
        }
    };
    let (identity, capabilities) = (store.identity(), store.capabilities());
    let build: super::store_registry::Build =
        Box::new(move || Ok(Box::new(store.clone()) as Box<dyn Store>));
    let host = Arc::new(HostStores(shared.clone()));
    if let Err(error) =
        attach_store(&host, identity, capabilities, policy_for(shared, id), build).await
    {
        mygs_library::log::line("stores", &format!("store {id}: not added: {error:#}"));
        return true;
    }
    // An uninstall whose end was lost waited for its store. Not awaited: it reads the library.
    let (shared, id) = (shared.clone(), id.to_owned());
    tokio::spawn(async move { super::uninstall_saves::resume(&shared, Some(&id)).await });
    true
}

/// At host start: the store of every installed store extension.
pub(super) async fn attach_all(shared: &Arc<Shared>) {
    shared.library.ensure_loaded().await;
    let ids = shared.library.0.lock().await.extension_ids();
    for id in ids {
        attach(shared, &id).await;
    }
}

/// Removes the store of extension `id`, if it has one: its unfinished jobs fail with
/// `extension-unavailable`, keeping their data, and its games' files stay.
pub(super) async fn detach(shared: &Arc<Shared>, id: &str) {
    // A store with a reserved id is the built-in one: an extension's removal leaves it.
    if super::store_registry::refuse_reserved(id).is_err() {
        return;
    }
    let Ok(stores) = shared.stores.store_registry() else {
        return;
    };
    if stores.policy(id).is_err() {
        return;
    }
    if let Err(error) = detach_store(&Arc::new(HostStores(shared.clone())), id).await {
        mygs_library::log::line(
            "stores",
            &format!("store {id}: could not remove: {error:#}"),
        );
    }
}

#[cfg(test)]
mod connect_tests {
    use super::*;

    /// Only a missing `hello` is retried; an id the store contract refuses never answers.
    #[tokio::test]
    async fn only_a_missing_hello_is_worth_trying_again() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = mygs_extension::manifest::Manifest::parse(
            "id = \"teststore\"\nname = \"Test\"\nversion = \"1.0.0\"\nlicense = \"MIT\"\n\
             protocol = 3\nroles = [\"store\"]\nadapter = \"bin/adapter\"\n\
             [assets]\nicon = \"i.png\"\nlogo = \"l.png\"\nbadge = \"b.svg\"\n\
             [install.release]\nasset = \"a.tar.zst\"\nsha256_asset = \"a.sha256\"\n",
        )
        .unwrap();
        let supervisor = Arc::new(Supervisor::new(
            mygs_extension::adapter::AdapterSpec {
                program: dir.path().join("missing-adapter"),
                data_dir: dir.path().to_owned(),
                manifest,
            },
            mygs_extension::supervisor::Timeouts::default(),
            Arc::new(super::super::extension_secrets::ExtensionSecrets::new(
                Arc::new(super::super::extension_secrets::MemorySecrets::default()),
            )),
        ));
        let connect = |id: &'static str| {
            ExtensionStore::connect(
                id,
                String::new(),
                supervisor.clone(),
                StoreTimeouts::default(),
            )
        };
        let Err(no_hello) = connect("teststore").await else {
            panic!("an adapter that cannot start is not added");
        };
        assert!(no_hello.is::<NoHello>(), "{no_hello:#}");
        let Err(bad_id) = connect("1store").await else {
            panic!("a digit-led store id is refused");
        };
        assert!(!bad_id.is::<NoHello>(), "{bad_id:#}");
    }
}
