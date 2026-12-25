//! The host's stores: one `Box<dyn Store>` per store id. `host_stores`
//! is the one place that names a store; everything else asks the registry by id.
//!
//! A store is built on its first use, on a blocking thread, as the host started Steam and
//! Epic support lazily before. What the host does around a store's own operations is data
//! in its `HostPolicy`, set at registration.
use super::Shared;
use crate::operations::transfers::Worker;
use anyhow::{Context, Result};
use mygs_downloads::JobKind;
use mygs_store_contract::{Capabilities, Store, StoreId, StoreIdentity};
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock, Weak};

pub type HostFuture<T> = Pin<Box<dyn Future<Output = Result<T>> + Send>>;
/// Builds a store. Runs on a blocking thread.
pub type Build = Box<dyn Fn() -> Result<Box<dyn Store>> + Send + Sync>;
/// A store's single-flight library sync.
pub type SyncHook = Arc<dyn Fn() -> HostFuture<Value> + Send + Sync>;

/// What the host does around one store's operations.
#[derive(Clone, Default)]
pub struct HostPolicy {
    /// The library `source` of this store's games (`HostLibrary`, session plans).
    pub library_source: Option<String>,
    /// The host catalogue reads this store's games from the store's own older cache, not
    /// from `Store::library`.
    pub legacy_catalogue: bool,
    /// Stop the store's unfinished jobs, keeping their data, before a sign-in or sign-out.
    pub stop_jobs_on_account_change: bool,
    /// Refuse sign-out while a game runs or starts, or a host operation runs.
    pub sign_out_needs_idle_host: bool,
    /// The store's own transfer worker and the job kinds it runs. Without it the host runs
    /// the declared install job kinds through `Store::job_worker`.
    pub native_worker: Option<(Arc<dyn Worker>, Vec<JobKind>)>,
    /// The store's existing library sync; without it the host runs `Store::sync` itself.
    pub sync: Option<SyncHook>,
    /// How the host queue admits this store's install jobs.
    pub queue: QueueRules,
    /// The store's games folder for a job the owner chose no folder for; it is saved in the
    /// job when it is queued, so every run and a cancel's cleanup use the same folder.
    pub games_folder: Option<GamesFolder>,
    /// What adding the store downloads.
    pub content: mygs_store_contract::StoreContent,
}

/// A store's games folder, asked when a job is queued.
pub type GamesFolder = Arc<dyn Fn() -> Option<std::path::PathBuf> + Send + Sync>;

/// How the host queue admits a store's install jobs, so a store keeps the limits and
/// refusals its older operations had.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueRules {
    /// Unfinished jobs the store may have queued; `None` has no limit.
    pub limit: Option<usize>,
    /// An update asked while that game's update is unfinished resumes it; without this the
    /// second update is refused like any other duplicate.
    pub resume_unfinished_update: bool,
    /// The refusal of a second unfinished job for one game (`busy`).
    pub duplicate: String,
    /// The refusal once `limit` is reached (`busy`).
    pub full: String,
}

impl Default for QueueRules {
    fn default() -> Self {
        Self {
            limit: Some(32),
            resume_unfinished_update: true,
            duplicate: "An operation for this game is already queued".into(),
            full: "The download queue is full".into(),
        }
    }
}

struct Entry {
    id: StoreId,
    /// How the store presents itself, known without building it.
    identity: StoreIdentity,
    capabilities: Capabilities,
    policy: HostPolicy,
    build: Build,
    built: Mutex<Option<Arc<dyn Store>>>,
    page_write: Arc<tokio::sync::Mutex<()>>,
}

/// The host's stores. Stores are added and removed while the host runs (extension stores),
/// so every holder of the one `Arc<StoreRegistry>` sees the change.
#[derive(Default)]
pub struct StoreRegistry {
    entries: RwLock<Vec<Arc<Entry>>>,
    /// Built-in stores the owner has not added: registered but dormant, so they are
    /// left out of `ids`, the catalogue and `may_run`.
    dormant: RwLock<std::collections::BTreeSet<String>>,
}

impl StoreRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn insert(&self, entry: Entry) {
        let mut entries = self.entries.write().unwrap_or_else(|e| e.into_inner());
        entries.retain(|old| old.id != entry.id);
        entries.push(Arc::new(entry));
    }

    /// Adds a store built on first use, with the identity and capabilities it declares, so
    /// a store that fails to build is still listed. A second registration of an id replaces
    /// the first.
    pub fn register(
        &self,
        identity: StoreIdentity,
        capabilities: Capabilities,
        policy: HostPolicy,
        build: Build,
    ) -> Result<()> {
        self.insert(Entry {
            id: identity.id.clone(),
            identity,
            capabilities,
            policy,
            build,
            built: Mutex::new(None),
            page_write: Default::default(),
        });
        Ok(())
    }

    /// Adds a store that already exists (tests, stores without host services).
    pub fn register_store(&self, store: Box<dyn Store>, policy: HostPolicy) {
        let identity = store.identity();
        let capabilities = store.capabilities();
        let store: Arc<dyn Store> = Arc::from(store);
        self.insert(Entry {
            id: identity.id.clone(),
            identity,
            capabilities,
            policy,
            build: Box::new(|| anyhow::bail!("Store is already built")),
            built: Mutex::new(Some(store)),
            page_write: Default::default(),
        });
    }

    /// Removes a store. Calls already holding it finish; new ones are refused.
    pub fn unregister(&self, id: &str) -> Result<()> {
        let mut entries = self.entries.write().unwrap_or_else(|e| e.into_inner());
        let before = entries.len();
        entries.retain(|entry| entry.id.as_str() != id);
        anyhow::ensure!(
            entries.len() < before,
            "This store is not available on this host"
        );
        Ok(())
    }

    fn entries(&self) -> Vec<Arc<Entry>> {
        self.entries
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The ids of the stores in use, in registration order: every store but a dormant one.
    pub fn ids(&self) -> Vec<StoreId> {
        self.all_ids()
            .into_iter()
            .filter(|id| self.is_added(id.as_str()))
            .collect()
    }

    /// Every registered store id, dormant ones included.
    pub fn all_ids(&self) -> Vec<StoreId> {
        self.entries()
            .iter()
            .map(|entry| entry.id.clone())
            .collect()
    }

    /// False for a built-in store the owner has not added.
    pub fn is_added(&self, id: &str) -> bool {
        !self
            .dormant
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(id)
    }

    /// Marks a store added or dormant.
    pub fn set_added(&self, id: &str, added: bool) {
        let mut dormant = self.dormant.write().unwrap_or_else(|e| e.into_inner());
        if added {
            dormant.remove(id);
        } else {
            dormant.insert(id.to_owned());
        }
    }

    fn entry(&self, id: &str) -> Result<Arc<Entry>> {
        self.entries()
            .into_iter()
            .find(|entry| entry.id.as_str() == id)
            .context("This store is not available on this host")
    }

    pub fn policy(&self, id: &str) -> Result<HostPolicy> {
        Ok(self.entry(id)?.policy.clone())
    }

    /// The identity and capabilities the store declared at registration (no build).
    pub fn declared(&self, id: &str) -> Result<(StoreIdentity, Capabilities)> {
        let entry = self.entry(id)?;
        Ok((entry.identity.clone(), entry.capabilities.clone()))
    }

    /// The store, built now if needed. Blocking: call it from a blocking thread.
    pub fn get(&self, id: &str) -> Result<Arc<dyn Store>> {
        let entry = self.entry(id)?;
        let mut built = entry.built.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(store) = built.as_ref() {
            return Ok(store.clone());
        }
        let store: Arc<dyn Store> = Arc::from((entry.build)()?);
        anyhow::ensure!(
            store.identity() == entry.identity && store.capabilities() == entry.capabilities,
            "Store {} registered under another identity or capabilities",
            entry.id
        );
        *built = Some(store.clone());
        Ok(store)
    }

    /// `Store::shutdown` on every store built so far; none is built for it. Blocking.
    pub fn shutdown(&self) {
        for entry in self.entries() {
            let built = entry
                .built
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(store) = built {
                store.shutdown();
            }
        }
    }

    /// The games of every store through `Store::library`, by its library `source` (its id
    /// when it has none). A `legacy_catalogue` store gives only its pending updates.
    /// Blocking: builds a store on first use. A store that fails answers its error, so the
    /// catalogue keeps that store's last good games.
    /// A dormant store is listed without its games and is not built.
    pub fn catalogue(&self) -> Vec<crate::host_library::StoreLibrary> {
        self.entries()
            .iter()
            .map(|entry| crate::host_library::StoreLibrary {
                dormant: !self.is_added(entry.id.as_str()),
                legacy: entry.policy.legacy_catalogue,
                store: entry.id.to_string(),
                source: entry
                    .policy
                    .library_source
                    .clone()
                    .unwrap_or_else(|| entry.id.to_string()),
                games: if self.is_added(entry.id.as_str()) {
                    self.get(entry.id.as_str())
                        .and_then(|store| store.library().map_err(anyhow::Error::from))
                        .map_err(|error| format!("{error:#}"))
                } else {
                    Ok(vec![])
                },
            })
            .collect()
    }

    /// Serialize page mutations across the store-wide page and all its games.
    pub(crate) async fn lock_page(&self, id: &str) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        Ok(self.entry(id)?.page_write.clone().lock_owned().await)
    }

    /// The store whose games carry this library `source`.
    pub fn by_library_source(&self, source: &str) -> Option<StoreId> {
        self.entries()
            .iter()
            .find(|entry| {
                entry
                    .policy
                    .library_source
                    .as_deref()
                    .unwrap_or(entry.id.as_str())
                    == source
            })
            .map(|entry| entry.id.clone())
    }
}

/// The ids of the stores built into MyGS. No extension may use one: an extension with
/// such an id is neither installed nor attached, so it never replaces a built-in store.
pub const RESERVED_IDS: [&str; 4] = ["steam", "epic", "gog", "amazon"];

/// `store-id-reserved` when `id` belongs to a built-in store.
pub fn refuse_reserved(id: &str) -> Result<(), mygs_store_contract::StoreError> {
    if !RESERVED_IDS.contains(&id) {
        return Ok(());
    }
    Err(mygs_store_contract::StoreError::new(
        mygs_store_contract::ErrorCategory::Conflict,
        mygs_store_contract::codes::STORE_ID_RESERVED,
        "This store is built into MyGS, so it cannot be added as an extension",
    )
    .with_detail(format!("extension id {id}")))
}

/// The folder a built-in store's games install into inside a game location; `None` for any
/// other source (an extension names its own in its manifest).
pub fn builtin_games_folder(store: &str) -> Option<&'static str> {
    builtin_games_folders()
        .into_iter()
        .find(|(id, _)| *id == store)
        .map(|(_, folder)| folder)
}

/// Every built-in store's id and games folder.
pub fn builtin_games_folders() -> [(&'static str, &'static str); 4] {
    [
        ("steam", mygs_store_steam::GAMES_FOLDER),
        ("epic", mygs_store_epic::GAMES_FOLDER),
        ("gog", mygs_store_gog::GAMES_FOLDER),
        ("amazon", mygs_store_amazon::GAMES_FOLDER),
    ]
}

/// The folder for a job of `source` the owner chose no folder for: the owner's folder for
/// it, else `<default location>/<its games folder>`.
pub(super) fn games_folder_hook(shared: &Arc<Shared>, source: &str) -> GamesFolder {
    let (inputs, id) = (shared.options.library.clone(), source.to_owned());
    Arc::new(move || {
        super::game_folders::resolve(
            &mygs_library::layout::data(&inputs.data_home).join("locations.json"),
            &inputs.extensions,
            &id,
        )
    })
}

/// A pinned store tool: `var` when set (a developer's own build), else the copy adding the
/// store downloaded. The policy goes with it: an own build is content in place.
fn tool(
    var: &str,
    shared: &Arc<Shared>,
    store: &str,
    name: &str,
) -> (std::path::PathBuf, HostPolicy) {
    let own = std::env::var_os(var).map(std::path::PathBuf::from);
    let policy = tool_policy(store, own.is_some(), Some(games_folder_hook(shared, store)));
    let path = own.unwrap_or_else(|| super::store_content::folder(shared, store).join(name));
    (path, policy)
}

/// GOG's or Amazon's policy; with the developer's own tool there is nothing to download.
fn tool_policy(store: &str, own_tool: bool, games_folder: Option<GamesFolder>) -> HostPolicy {
    let mut policy = contract_store_policy(store, games_folder);
    if own_tool {
        policy.content = mygs_store_contract::StoreContent::None;
    }
    policy
}

/// What the host does around GOG and Amazon: their own ids as library sources (so the game
/// ids of the extension era stay), their jobs through `Store::job_worker`, and Epic's rule
/// of stopping their jobs on an account change.
pub(super) fn contract_store_policy(id: &str, games_folder: Option<GamesFolder>) -> HostPolicy {
    HostPolicy {
        library_source: Some(id.into()),
        stop_jobs_on_account_change: true,
        games_folder,
        content: builtin_content(id),
        ..HostPolicy::default()
    }
}

/// What adding a built-in store downloads, as its crate declares it.
pub fn builtin_content(id: &str) -> mygs_store_contract::StoreContent {
    match id {
        "gog" => mygs_store_gog::content(),
        "amazon" => mygs_store_amazon::content(),
        _ => mygs_store_contract::StoreContent::None,
    }
}

/// The host's stores. The only place in the host that names one.
pub(super) fn host_stores(shared: &Arc<Shared>) -> Result<StoreRegistry> {
    let handle = tokio::runtime::Handle::current();
    let registry = StoreRegistry::new();
    let (identity, capabilities) = mygs_store_steam::SteamStore::declared();
    registry.register(
        identity,
        capabilities,
        HostPolicy {
            library_source: Some(crate::resolver::STEAM_SOURCE.into()),
            // The catalogue reads Steam's own caches.
            legacy_catalogue: true,
            stop_jobs_on_account_change: false,
            sign_out_needs_idle_host: true,
            native_worker: Some((
                super::stores::service_worker(shared, |shared| async move {
                    shared.stores.steam_service().await
                }),
                super::store_ops::STORE_JOB_KINDS.to_vec(),
            )),
            sync: Some(sync_hook(shared, |shared| async move {
                super::stores::sync_steam(&shared).await
            })),
            // Steam refuses a second update of a game and has no queue limit.
            queue: QueueRules {
                limit: None,
                resume_unfinished_update: false,
                duplicate: "This Steam game already has an active download operation".into(),
                full: String::new(),
            },
            games_folder: None,
            content: builtin_content("steam"),
        },
        Box::new({
            let (weak, handle) = (Arc::downgrade(shared), handle.clone());
            move || {
                let shared = weak.upgrade().context("The host is stopping")?;
                let service = handle.block_on(shared.stores.steam_service())?;
                let state = shared.stores.root().join("steam");
                let mut facts = mygs_store_steam::HostFacts::with_state(Some(&state));
                facts.progress = Some(Arc::new(crate::host_library::steam_progress_facts));
                facts.cloud_admission = Some(cloud_admission(&weak, &handle));
                facts.runtime_tools = Some(Arc::new(HostRuntime(weak.clone())));
                Ok(Box::new(mygs_store_steam::SteamStore::new(
                    service,
                    handle.clone(),
                    facts,
                )))
            }
        }),
    )?;
    let (identity, capabilities) = mygs_store_epic::EpicStore::declared();
    registry.register(
        identity,
        capabilities,
        HostPolicy {
            library_source: Some(crate::resolver::EPIC_SOURCE.into()),
            // The catalogue reads Epic's own cache.
            legacy_catalogue: true,
            stop_jobs_on_account_change: true,
            sign_out_needs_idle_host: false,
            native_worker: Some((
                super::stores::service_worker(shared, |shared| async move {
                    shared.stores.epic_service()
                }),
                super::store_ops::STORE_JOB_KINDS.to_vec(),
            )),
            sync: Some(sync_hook(shared, |shared| async move {
                super::stores::sync_epic(&shared).await
            })),
            // Epic allows 32 unfinished jobs and resumes an unfinished update.
            queue: QueueRules {
                limit: Some(32),
                resume_unfinished_update: true,
                duplicate: "An operation for this Epic game is already queued".into(),
                full: "Epic download queue is full".into(),
            },
            games_folder: None,
            content: builtin_content("epic"),
        },
        Box::new({
            let (weak, handle) = (Arc::downgrade(shared), handle.clone());
            move || {
                let shared = weak.upgrade().context("The host is stopping")?;
                let service = shared.stores.epic_service()?;
                Ok(Box::new(mygs_store_epic::EpicStore::new(
                    service,
                    handle.clone(),
                    crate::epic_cloud::cloud_host()?,
                    Some(after_sign_in(&handle, {
                        let weak = weak.clone();
                        move || {
                            let weak = weak.clone();
                            async move {
                                let Some(shared) = weak.upgrade() else { return };
                                let host = Arc::new(super::store_ops::HostStores(shared));
                                if let Err(error) = super::store_ops::defer_sync(
                                    host,
                                    &serde_json::json!({"store": "epic"}),
                                ) {
                                    super::stores::log_sync_failure("Epic Games", &error);
                                }
                            }
                        }
                    })),
                )))
            }
        }),
    )?;
    let root = shared.stores.root().to_owned();
    let (identity, capabilities) = mygs_store_gog::GogStore::declared();
    let (gogdl, policy) = tool("MYGS_GOGDL_BINARY", shared, "gog", "gogdl");
    let config = mygs_store_gog::GogConfig {
        data_dir: root.join("gog"),
        gogdl,
    };
    registry.register(
        identity,
        capabilities,
        policy,
        Box::new(move || {
            Ok(Box::new(mygs_store_gog::GogStore::production(
                config.clone(),
            )))
        }),
    )?;
    let (nile, policy) = tool("MYGS_NILE_BINARY", shared, "amazon", "nile");
    let data = root.join("amazon");
    let amazon = move || {
        mygs_store_amazon::AmazonStore::new(
            data.clone(),
            nile.clone(),
            Arc::new(mygs_store_amazon::SecretService),
        )
    };
    // Building it reads nothing and starts nothing; it only states its identity here.
    let declared = amazon();
    registry.register(
        declared.identity(),
        declared.capabilities(),
        policy,
        Box::new(move || Ok(Box::new(amazon()))),
    )?;
    Ok(registry)
}

fn sync_hook<F, Fut>(shared: &Arc<Shared>, sync: F) -> SyncHook
where
    F: Fn(Arc<Shared>) -> Fut + Send + Sync + Copy + 'static,
    Fut: Future<Output = Result<Value>> + Send + 'static,
{
    let weak = Arc::downgrade(shared);
    Arc::new(move || {
        let weak = weak.clone();
        Box::pin(async move {
            let shared = weak.upgrade().context("The host is stopping")?;
            sync(shared).await
        })
    })
}

/// The hook a store runs after a sign-in: it starts `sync` on the host runtime and returns
/// at once, so `Done` never waits for the library (never `block_on`).
pub(crate) fn after_sign_in<F, Fut>(
    handle: &tokio::runtime::Handle,
    sync: F,
) -> mygs_store_epic::AfterSignIn
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let handle = handle.clone();
    Arc::new(move || {
        handle.spawn(sync());
        Ok(())
    })
}

/// Cloud recovery runs under the host's admission (`operations::cloud::admitted`).
fn cloud_admission(
    weak: &Weak<Shared>,
    handle: &tokio::runtime::Handle,
) -> mygs_store_steam::contract::CloudAdmission {
    let (weak, handle) = (weak.clone(), handle.clone());
    Arc::new(move || {
        let shared = weak.upgrade().context("The host is stopping")?;
        let context = super::operations::HeadlessContext(shared);
        let admitted = handle.block_on(crate::operations::cloud::admitted(&context))?;
        Ok(Box::new(admitted) as Box<dyn std::any::Any + Send>)
    })
}

/// The standalone runtime setup, as the old `steam.runtime.*` operations run it.
struct HostRuntime(Weak<Shared>);

type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

impl mygs_store_steam::RuntimeTools for HostRuntime {
    fn status(&self) -> Boxed<'_, Value> {
        let weak = self.0.clone();
        Box::pin(async move {
            super::stores::steam_runtime(weak, "runtime.status")
                .await
                .unwrap_or_else(|error| serde_json::json!({"error": format!("{error:#}")}))
        })
    }
    fn page_status(&self) -> Boxed<'_, Value> {
        Box::pin(mygs_store_steam::standalone::package::page_status())
    }
    fn setup(&self) -> Boxed<'_, Result<Value>> {
        Box::pin(super::stores::steam_runtime(
            self.0.clone(),
            "runtime.setup",
        ))
    }
    fn pause(&self) -> Boxed<'_, Result<Value>> {
        Box::pin(super::stores::steam_runtime(
            self.0.clone(),
            "runtime.pause",
        ))
    }
    fn resume(&self) -> Boxed<'_, Result<Value>> {
        Box::pin(super::stores::steam_runtime(
            self.0.clone(),
            "runtime.resume",
        ))
    }
    fn cancel(&self) -> Boxed<'_, Result<Value>> {
        Box::pin(super::stores::steam_runtime(
            self.0.clone(),
            "runtime.cancel",
        ))
    }
}

#[cfg(test)]
pub(in crate::host_daemon) mod tests {
    use super::*;
    use mygs_store_contract::testing::TestStore;
    use std::time::{Duration, Instant};

    /// With `MYGS_GOGDL_BINARY` or `MYGS_NILE_BINARY` set there is nothing to download, so
    /// a sign-in is never asked to download support.
    #[test]
    fn an_own_tool_build_downloads_nothing() {
        for store in ["gog", "amazon"] {
            assert!(matches!(
                tool_policy(store, false, None).content,
                mygs_store_contract::StoreContent::Tools(_)
            ));
            assert!(matches!(
                tool_policy(store, true, None).content,
                mygs_store_contract::StoreContent::None
            ));
        }
    }

    #[test]
    fn stores_are_found_by_id_and_library_source() {
        let registry = StoreRegistry::new();
        registry.register_store(
            Box::new(TestStore::new()),
            HostPolicy {
                library_source: Some("testsource".into()),
                ..HostPolicy::default()
            },
        );
        assert_eq!(registry.ids(), vec![StoreId::new("test").unwrap()]);
        assert_eq!(registry.get("test").unwrap().identity().name, "Test Store");
        assert_eq!(
            registry.by_library_source("testsource"),
            Some(StoreId::new("test").unwrap())
        );
        assert!(registry.get("other").is_err());
        assert!(registry.by_library_source("other").is_none());
    }

    #[test]
    fn lazy_stores_are_built_once_and_must_keep_their_declaration() {
        let builds = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let sample = TestStore::new();
        let registry = StoreRegistry::new();
        registry
            .register(
                sample.identity(),
                sample.capabilities(),
                HostPolicy::default(),
                Box::new({
                    let builds = builds.clone();
                    move || {
                        builds.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Ok(Box::new(TestStore::new()))
                    }
                }),
            )
            .unwrap();
        let wrong = mygs_store_contract::StoreIdentity {
            id: StoreId::new("wrong").unwrap(),
            ..sample.identity()
        };
        registry
            .register(
                wrong,
                sample.capabilities(),
                HostPolicy::default(),
                Box::new(|| Ok(Box::new(TestStore::new()))),
            )
            .unwrap();
        assert_eq!(builds.load(std::sync::atomic::Ordering::SeqCst), 0);
        // Its declaration is known without a build.
        assert_eq!(registry.declared("test").unwrap().0.name, "Test Store");
        assert_eq!(builds.load(std::sync::atomic::Ordering::SeqCst), 0);
        registry.get("test").unwrap();
        registry.get("test").unwrap();
        assert_eq!(builds.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(registry.get("wrong").is_err());
        // A store whose capabilities differ from its declaration is refused too.
        let mut fewer = sample.capabilities();
        fewer.supported.clear();
        registry
            .register(
                sample.identity(),
                fewer,
                HostPolicy::default(),
                Box::new(|| Ok(Box::new(TestStore::new()))),
            )
            .unwrap();
        assert!(registry.get("test").is_err());
    }

    /// The registration place declares what the adapters answer once built.
    #[test]
    fn steam_and_epic_declare_what_they_answer() {
        let (identity, capabilities) = mygs_store_steam::SteamStore::declared();
        assert_eq!(identity.id.as_str(), "steam");
        assert!(capabilities.supports(mygs_store_contract::Capability::Account));
        let (identity, capabilities) = mygs_store_epic::EpicStore::declared();
        assert_eq!(identity.id.as_str(), "epic");
        assert!(capabilities.supports(mygs_store_contract::Capability::Account));
    }

    /// A Secret Service and web that fail the test when used.
    pub(in crate::host_daemon) struct Untouched;
    impl mygs_store_gog::Vault for Untouched {
        fn get(&self, _: &str) -> Result<Option<String>> {
            panic!("the GOG vault was read")
        }
        fn put(&self, _: &str, _: &str) -> Result<()> {
            panic!("the GOG vault was written")
        }
        fn remove(&self, _: &str) -> Result<()> {
            panic!("the GOG vault was changed")
        }
        fn remove_all(&self) -> Result<()> {
            panic!("the GOG vault was changed")
        }
    }
    impl mygs_store_gog::Web for Untouched {
        fn get(&self, _: &str, _: Option<&str>, _: u32) -> Result<(u16, Value), String> {
            panic!("GOG was called")
        }
    }
    impl mygs_store_amazon::SessionVault for Untouched {
        fn get(&self, _: &str) -> Result<Option<String>> {
            panic!("the Amazon vault was read")
        }
        fn put(&self, _: &str, _: &str) -> Result<()> {
            panic!("the Amazon vault was written")
        }
        fn remove(&self, _: &str) -> Result<()> {
            panic!("the Amazon vault was changed")
        }
        fn remove_all(&self) -> Result<()> {
            panic!("the Amazon vault was changed")
        }
    }

    /// GOG and Amazon over `data` with the host's policy; their tools leave `ran` behind.
    pub(in crate::host_daemon) fn gog_and_amazon(
        data: &std::path::Path,
        ran: &std::path::Path,
    ) -> StoreRegistry {
        use std::os::unix::fs::PermissionsExt;
        let tool = data.join("tool.sh");
        std::fs::create_dir_all(data).unwrap();
        std::fs::write(&tool, format!("#!/bin/sh\ntouch '{}'\n", ran.display())).unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let registry = StoreRegistry::new();
        let config = mygs_store_gog::GogConfig {
            data_dir: data.join("gog"),
            gogdl: tool.clone(),
        };
        registry.register_store(
            Box::new(mygs_store_gog::GogStore::new(
                config,
                Arc::new(Untouched),
                Arc::new(Untouched),
            )),
            contract_store_policy("gog", None),
        );
        registry.register_store(
            Box::new(mygs_store_amazon::AmazonStore::new(
                data.join("amazon"),
                tool,
                Arc::new(Untouched),
            )),
            contract_store_policy("amazon", None),
        );
        registry
    }

    /// What the host does with GOG and Amazon at start (the catalogue, the account
    /// check that gates sync and get-ready) starts no gogdl or nile while signed out.
    #[tokio::test(flavor = "multi_thread")]
    async fn signed_out_gog_and_amazon_start_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let ran = tmp.path().join("ran");
        let registry = Arc::new(gog_and_amazon(&tmp.path().join("data"), &ran));
        let catalogue = {
            let registry = registry.clone();
            tokio::task::spawn_blocking(move || registry.catalogue())
                .await
                .unwrap()
        };
        for store in &catalogue {
            assert_eq!(store.source, store.store);
            assert_eq!(store.games.as_ref().map(Vec::len), Ok(0), "{}", store.store);
        }
        for id in ["gog", "amazon"] {
            assert!(!super::super::store_ops::may_run(registry.clone(), id).await);
        }
        assert!(!ran.exists(), "a store tool ran while signed out");
    }

    #[test]
    fn built_in_store_ids_are_reserved() {
        for id in ["steam", "epic", "gog", "amazon"] {
            let refused = refuse_reserved(id).unwrap_err();
            assert_eq!(refused.code, mygs_store_contract::codes::STORE_ID_RESERVED);
            assert_eq!(
                Some(refused.category),
                mygs_store_contract::codes::category(&refused.code)
            );
        }
        // Ubisoft, EA and Rockstar are no longer built in; an extension may use them.
        for id in ["uplay", "ubisoft", "ea", "rockstar"] {
            refuse_reserved(id).unwrap();
        }
        assert_eq!(builtin_games_folder("gog"), Some("GOG"));
        assert_eq!(builtin_games_folder("amazon"), Some("Amazon Games"));
        assert_eq!(builtin_games_folder("ubisoft"), None);
    }

    /// The Epic sign-in hook starts the host's sync and returns while it runs.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_sign_in_hook_returns_while_a_slow_sync_runs() {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let sender = Arc::new(Mutex::new(Some(sender)));
        let hook = after_sign_in(&tokio::runtime::Handle::current(), move || {
            let sender = sender.clone();
            async move {
                tokio::time::sleep(Duration::from_millis(500)).await;
                if let Some(sender) = sender.lock().unwrap().take() {
                    let _ = sender.send(());
                }
            }
        });
        let started = Instant::now();
        // A store calls the hook from a blocking thread before it answers `Done`.
        tokio::task::spawn_blocking(move || hook().unwrap())
            .await
            .unwrap();
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "the hook waited for the sync"
        );
        tokio::time::timeout(Duration::from_secs(5), receiver)
            .await
            .expect("the sync ran to its end")
            .unwrap();
    }
}
