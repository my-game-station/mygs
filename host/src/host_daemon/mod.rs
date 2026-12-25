//! `myhost host`: the MIT replacement for the Qt host daemon. One long-lived process that
//! serves `$XDG_RUNTIME_DIR/mygs-host/control.sock` and `api.sock` with the daemon's wire
//! formats and supervises hosting
//! (`myhost serve`). The worker keeps calling `api.sock` unchanged.
//!
//! - `wire`: socket directory, singleton lock, request/reply framing.
//! - `prefs`: `streaming.ini`.
//! - `supervise`: init/configure/serve, readiness, backoff, reload/restart, shutdown.
//! - `local`: local play (`start-local-game`, `stop-game`).
//! - `control`: `control.sock` ops.
//! - `locations`: shared game locations.
//! - `storage_control`: `locations.*` control ops over `locations`.
//! - `api`: `api.sock` routes (launch resolution, session runtime, library).
//! - `stores`: Steam, Epic, compatibility tools and the download scheduler.
//! - `store_registry`: the host's stores by id; `store_ops`: the neutral `store.*` operations.
//!
//! Lock order: the admission mutex and `LocalPlay`'s state mutex are never held together.
//! Code that needs both reads one, drops it, then takes the other. No blocking IO runs while
//! admission is held, apart from the short /proc and flock probes inside a reservation step
//! (the legacy /proc scan and the reaper run outside it).
pub mod api;
mod ask_control;
pub mod asks;
mod client_updates;
pub mod cloud_control;
pub mod control;
pub mod controller_invites;
pub mod controller_join;
pub mod controller_roster;
pub mod controllers;
pub mod device_facts;
pub mod device_game_values;
pub mod device_notifications;
pub mod devices;
pub mod errors;
mod extension_asks;
pub mod extension_jobs;
pub mod extension_secrets;
mod extension_setup;
pub mod extension_sources;
pub mod extension_store;
mod extension_store_worker;
pub mod extension_updates;
mod extension_worker;
pub mod extensions;
mod follow_tool;
mod game_control;
pub mod game_folders;
mod game_jobs;
pub mod game_updates;
pub mod game_values;
mod group_control;
pub mod heap;
pub mod identity_control;
pub mod job_control;
mod layout_control;
mod listen;
mod live_settings;
pub mod local;
pub mod local_management;
pub mod local_remote;
pub mod locations;
mod log_report;
pub mod metadata_control;
pub mod metrics;
pub mod notification_control;
pub mod notifications;
pub mod now_playing;
pub mod operations;
mod pad_notice;
pub mod pad_test;
mod page_control;
pub mod play_control;
mod playing;
pub mod port_mapping;
pub mod prefs;
pub mod progress_control;
pub(crate) mod quiet;
pub mod reach_names;
mod readiness;
mod recomp_changes;
pub mod remote_jobs;
mod runtime_ask;
mod sessions;
pub mod settings_control;
mod settings_pages;
mod setup_control;
mod setup_copies;
mod steam_app_restore;
mod steam_control;
mod steam_core_update;
pub mod storage_control;
mod storage_rules;
pub(crate) mod storage_sweep;
pub mod store_content;
pub mod store_ops;
pub mod store_registry;
pub mod store_sync;
pub mod stores;
mod stream_hooks;
pub mod stream_update;
pub mod supervise;
pub mod tool_ops;
pub(crate) mod uninstall_saves;
mod uninstall_upload;
pub mod update_play;
pub mod usb_forward;
pub mod wire;

use crate::admission::{Admission, AdmissionConfig, LocalOwner};
use crate::host_library::{HostLibrary, InProcessLibrary, LibraryInputs, RunState};
use anyhow::{Context, Result, ensure};
use mygs_extension::supervisor::Timeouts;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Where and how the host runs.
#[derive(Clone)]
pub struct Options {
    /// The streaming profile (`streaming.ini`, `native/`, `clients/`, `local/`).
    pub profile: PathBuf,
    /// `$XDG_RUNTIME_DIR`
    pub runtime: PathBuf,
    /// The `myhost` binary for `init`, `configure`, `serve` and `local-launch`.
    pub backend: PathBuf,
    /// Start hosting at startup and retry after failures (off with `MYGS_HOST_NO_AUTOSTART`).
    pub autostart: bool,
    pub library: LibraryInputs,
    pub extension_timeouts: Timeouts,
    /// Where extensions' `secret.set` values go (the Secret Service; tests use `MemorySecrets`).
    pub extension_secrets: Arc<dyn extension_secrets::SecretStore>,
    /// Where emulator installs are read from (GitHub; tests use a fixture).
    pub installer: extensions::InstallerConfig,
    /// Keys whose certificates make an extension source certified (`MYGS_SOURCE_KEYS`; tests
    /// set a test key).
    pub source_keys: Vec<String>,
    /// The source that ships with MyGS (`sources::built_in`; tests use `None`).
    pub built_in_source: Option<mygs_extension::sources::BuiltIn>,
    /// Store images (`CurlImages`; tests use a fake).
    pub image_fetch: Arc<dyn extension_sources::ImageFetch + Send + Sync>,
    pub timing: supervise::Timing,
    /// Admission's legacy emulator process prefix (tests override it).
    pub legacy_process_prefix: Option<String>,
    /// The Steam helper; `None` uses `MYGS_STEAM_HELPER_BINARY` or the one beside `myhost`.
    pub steam_helper: Option<PathBuf>,
    /// Background network use: covers, PCGamingWiki, compatibility tool and Steam core
    /// updates (tests: off).
    pub network: bool,
}

impl Options {
    /// From the process environment: profile from the argument, else
    /// `MYGS_PROFILE_DIR`, else the default profile (`mygs_library::layout::profile`; the
    /// daemon's upper-case default tree is never created).
    pub fn from_env(profile: Option<PathBuf>) -> Result<Self> {
        let dirs = mygs_library::home::get();
        let runtime = dirs
            .runtime
            .clone()
            .context("XDG_RUNTIME_DIR is not set.")?;
        let home = dirs.home.clone().context("HOME is not set")?;
        let profile = normalize(&std::path::absolute(resolve_profile(
            profile,
            std::env::var_os("MYGS_PROFILE_DIR"),
            &home,
        ))?);
        Ok(Self {
            profile,
            runtime,
            backend: std::env::current_exe()?,
            autostart: std::env::var_os("MYGS_HOST_NO_AUTOSTART").is_none(),
            library: LibraryInputs::from_home(),
            extension_timeouts: Timeouts::default(),
            extension_secrets: Arc::new(extension_secrets::SecretService),
            installer: Default::default(),
            source_keys: mygs_extension::sources::MYGS_SOURCE_KEYS
                .iter()
                .map(|k| k.to_string())
                .collect(),
            built_in_source: mygs_extension::sources::built_in(),
            image_fetch: Arc::new(extension_sources::CurlImages::default()),
            timing: Default::default(),
            legacy_process_prefix: None,
            steam_helper: None,
            // A test host (pinned, also through its parent) never uses the network.
            network: !mygs_library::home::pinned(),
        })
    }
}

/// Fold `.` and `..` lexically, like `realpath -ms` in `install_host.sh`, so both hash the
/// same profile string for the management socket directory (symlinks are not resolved).
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// The profile directory: the argument, else a non-empty `MYGS_PROFILE_DIR`, else
/// `<home>/.config/mygs-host` (`mygs_library::layout::profile`), so the app, `install_host.sh` and a unit agree without env.
pub fn resolve_profile(
    arg: Option<PathBuf>,
    env: Option<std::ffi::OsString>,
    home: &Path,
) -> PathBuf {
    arg.or_else(|| env.filter(|v| !v.is_empty()).map(PathBuf::from))
        .unwrap_or_else(|| mygs_library::layout::profile(home))
}

/// Remove the inherited variables a game must not see from this process (the daemon exported a
/// preset; games get their environment from the plan). Call before any thread starts.
pub fn scrub_environment() {
    for name in crate::resolver::inherited_scrub_names() {
        // SAFETY: called at the start of main, before other threads exist.
        unsafe { std::env::remove_var(name) };
    }
}

pub struct Shared {
    pub options: Options,
    pub paths: supervise::Paths,
    pub library: InProcessLibrary,
    pub admission: Arc<Mutex<Admission>>,
    pub hosting: supervise::Hosting,
    pub local: Arc<local::LocalPlay>,
    local_live: Mutex<live_settings::LocalLive>,
    /// The owner's before and after commands around the current game.
    hooks: stream_hooks::Hooks,
    /// The local owner identity once known (`<profile>/local/identity`).
    pub local_owner: Arc<Mutex<Option<String>>>,
    /// The game on this host's own screen that a device plays now.
    pub local_remote: Mutex<Option<local_remote::Held>>,
    /// Private bootstrap registration, persisted only on first proven contact.
    /// The last resolution per client, `(game, cwd)`, for the `starting` check.
    pub resolved: Mutex<HashMap<String, (String, PathBuf)>>,
    /// Held across the busy check and the spawn of `start-local-game`.
    pub local_start: tokio::sync::Mutex<()>,
    /// Early launch checks of open game pages (`launch.check`).
    pub launch_checks: crate::operations::launch_checks::Cache,
    /// One emulator install or removal at a time.
    pub install_lock: tokio::sync::Mutex<()>,
    asked_recomps: recomp_changes::AskedRecomps,
    /// Extension sources and the store listing (`extensions.sources.*`, `extensions.store.*`).
    pub sources: Arc<extension_sources::Sources>,
    /// One live controller type change at a time, each sending the value saved last.
    pub retype_lock: tokio::sync::Mutex<()>,
    extension_job_contexts: extension_jobs::JobContexts,
    /// Serializes `set-preferences` read-modify-write.
    pub prefs_write: tokio::sync::Mutex<()>,
    /// The last configuration the worker accepted; an unchanged one is not sent again, so a
    /// library reload during a stream never takes the worker's host mutex (input first).
    pub last_config: Mutex<Option<(u64, Value)>>,
    /// The local game whose runtime reported `spawned` last.
    pub spawned: Mutex<Option<String>>,
    pub reload: tokio::sync::Notify,
    /// The newest host sample and game fps for `host/metrics`.
    pub metrics: metrics::SharedCache,
    /// The controller tests running now, one per tested controller.
    pub pad_tests: pad_test::Tests,
    pub shutdown: tokio::sync::watch::Sender<bool>,
    pub shutting_down: AtomicBool,
    /// Stop only when the current game and all ownership cleanup have finished.
    pub stop_after_game: AtomicBool,
    /// An extension install or removal is running; `host_busy` refuses starts meanwhile.
    pub extension_changing: AtomicBool,
    /// Host notifications (`<data_home>/mygs/notifications.json`, next to the other MyGS host data).
    pub notifications: notifications::Notifications,
    /// The host's questions, and the lock that keeps a question and its notification
    /// together.
    pub asks: asks::Asks,
    ask_sweep: Mutex<()>,
    pub stores: stores::Stores,
    /// Warm-ups ahead of a launch.
    pub readiness: Arc<crate::operations::readiness::Readiness>,
    /// Settings changes for `settings.changes`.
    pub settings_events: settings_control::SettingsEvents,
    /// Game information sources (`<config>/mygs/metadata.json`, keys in the keyring).
    pub metadata: crate::metadata::Metadata,
    /// This device's controllers in a game on another host (`controllers.join`).
    pub controller_join: Arc<controller_join::ControllerJoin>,
    /// The answers to USB forwarding asks.
    pub usb_forward: usb_forward::Decisions,
    /// The automatic storage cleanup: its last completed pass and the one-pass-at-a-time flag.
    pub(crate) storage_sweep: storage_sweep::Sweeper,
    /// What every host of the group plays now.
    pub now_playing: now_playing::Watch,
}

impl Shared {
    /// Desktop streaming has no switch any more and stays off;
    /// the Desktop entry and its launch path are kept behind it.
    pub(crate) async fn desktop_enabled(&self) -> bool {
        false
    }

    /// This device's identity (`<profile>/identity/identity.json`, owned by the worker, which
    /// replaces it when the device leaves its group): read at each use, never copied.
    /// This device's one key: the worker's (`native/identity`), made here if the daemon asks
    /// before the worker's first start.
    pub fn identity(&self) -> Result<mss_transport::ServerIdentity> {
        mss_transport::ServerIdentity::load_or_create(self.paths.native.join("identity"))
    }

    pub fn prefs_path(&self) -> PathBuf {
        self.options.profile.join(prefs::FILE)
    }

    /// The daemon's `LocalGameRunning`: the launcher runs, a local reservation exists, or the
    /// lifetime lock is held with no reservation and no streamed game. Blocking (flock probe).
    pub fn local_running(&self) -> bool {
        // Admission is released before `LocalPlay` is asked (see the lock order).
        let active = lock(&self.admission).active_game().map(|(_, local)| local);
        self.local.process_running()
            || active == Some(true)
            || (active.is_none()
                && !self.hosting.view().stream_game_running()
                && local::lifetime_lock_held(&self.paths.lifetime_lock))
    }

    /// The host Steam marker is present (admission is blocked until it is cleared).
    pub fn ownership_blocked(&self) -> bool {
        crate::launch_resolver::host_steam_ownership_blocked(&self.paths.lifetime_lock)
    }

    /// The marker is present and its guard is gone: recovery is needed.
    pub fn recovery_required(&self) -> bool {
        self.ownership_blocked()
            && !crate::launch_resolver::host_steam_guard_alive(&self.paths.lifetime_lock)
    }

    /// The `/mygs/v1` id of the game running now, admitted or streamed; not blocking.
    pub fn running_game(&self) -> Option<String> {
        let admitted = lock(&self.admission)
            .active_game()
            .map(|(g, _)| g.to_owned());
        admitted.or_else(|| {
            let view = self.hosting.view();
            view.native["running"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
    }

    /// A local game is played here: not one that ended while its launcher still clears up, which
    /// holds the host all the same (`local_running`). Blocking.
    pub fn local_played(&self) -> bool {
        !self.local.closing() && self.local_running()
    }

    /// Running state for the library routes. Blocking (see `local_running`).
    pub fn run_state(&self) -> RunState {
        let (active, closing) = {
            let admission = lock(&self.admission);
            let active = admission.active_game().map(|(g, l)| {
                (
                    g.to_owned(),
                    l,
                    admission.active_client().map(str::to_owned),
                )
            });
            (active, admission.closing())
        };
        let pc_busy = self.local_running();
        match active {
            Some((game, local, owner)) => RunState {
                // The game on this host's own screen that a device plays reads as played by
                // that device: `running`, not `local_running`.
                local: local && local_remote::held(self).is_none_or(|held| held.game != game),
                game: Some(game),
                pc_busy,
                owner,
                desktop: false,
                closing,
            },
            None => {
                let view = self.hosting.view();
                let game = view.native["running"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                RunState {
                    game,
                    local: false,
                    pc_busy,
                    owner: None,
                    desktop: false,
                    closing: false,
                }
            }
        }
    }

    pub fn begin_shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        *lock(&self.local_live) = Default::default();
        let _ = self.shutdown.send(true);
    }
}

/// `Shared::local_running` without the streamed-game term (the supervisor uses it only while
/// its worker is down or restarting, when no streamed game can be running through it).
fn local_running(
    local: &local::LocalPlay,
    admission: &Mutex<Admission>,
    lifetime_lock: &Path,
) -> bool {
    let active = lock(admission).active_game().map(|(_, l)| l);
    local.process_running()
        || active == Some(true)
        || (active.is_none() && local::lifetime_lock_held(lifetime_lock))
}

pub(crate) fn sources_for(options: &Options) -> extension_sources::Sources {
    extension_sources::Sources::new(
        &mygs_library::layout::data(&options.library.data_home),
        options.installer.fetch.clone(),
        options.image_fetch.clone(),
        options.source_keys.clone(),
        options.built_in_source.clone(),
    )
}

/// Opens the notification file. A file that cannot be read (damaged, too large, a symlinked
/// folder) must not stop the host, so it is logged and the host keeps this run's notifications in
/// its private runtime folder instead; the data file is left untouched.
fn open_notifications(data_home: &Path, runtime_dir: &Path) -> notifications::Notifications {
    notifications::Notifications::open(
        &mygs_library::layout::data(data_home).join("notifications.json"),
    )
    .unwrap_or_else(|error| {
        mygs_library::log::line(
            "host",
            &format!("MyGS notifications: using a temporary list: {error:#}"),
        );
        let fallback = runtime_dir.join("notifications.json");
        let _ = std::fs::remove_file(&fallback);
        notifications::Notifications::open(&fallback)
            .expect("the private runtime folder holds a notification list")
    })
}

/// Run blocking work on the blocking pool.
pub(crate) async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f)
        .await
        .expect("blocking task panicked")
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// This machine's facts for extensions, on the GPU games render on (as the stream encoder picks it).
fn host_device_facts(profile: &Path) -> mygs_extension::protocol3::DeviceFacts {
    let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
    let gpus = devices::gpus(&devices::Roots::system());
    let adapter = prefs::Preferences::read(&profile.join(prefs::FILE))
        .unwrap_or_default()
        .adapter;
    let gpu = devices::choose(&gpus, &adapter).or(gpus.first());
    device_facts::device_facts(
        Path::new("/sys"),
        &read("/proc/cpuinfo"),
        &read("/etc/os-release"),
        gpu,
    )
}

/// Run the host until `shutdown` (control op or SIGTERM/SIGINT). Errors before serving
/// (another host running, unsafe runtime folder) are returned.
/// The shared launcher setups of the removed Ubisoft, EA and Rockstar extensions: a
/// launcher a game needs now lives in that game's own setup. Each is deleted once, at start,
/// when no game uses it; one a game still names stays and keeps working.
const LEFTOVER_LAUNCHER_SETUPS: [&str; 3] =
    ["ext-ubisoft-connect", "ext-ea-app", "ext-rockstar-launcher"];

fn remove_leftover_launcher_setups(local_games: &std::path::Path) -> Result<()> {
    let root = mygs_runners::CompatibilityConfig::root_from_home()?;
    let store = mygs_runners::EnvironmentStore::with_config_root(root.clone())?;
    remove_leftover_launcher_setups_in(&root, &store, local_games)
}

fn remove_leftover_launcher_setups_in(
    root: &std::path::Path,
    store: &mygs_runners::EnvironmentStore,
    local_games: &std::path::Path,
) -> Result<()> {
    let mut used: std::collections::BTreeSet<String> = mygs_runners::all_game_settings(root)?
        .into_values()
        .filter_map(|game| game.environment_id)
        .collect();
    used.extend(
        mygs_library::local::load(local_games)?
            .into_iter()
            .filter_map(|game| game.environment_id),
    );
    for id in LEFTOVER_LAUNCHER_SETUPS
        .iter()
        .filter(|id| !used.contains(**id))
    {
        if store.delete_unused(id)? {
            mygs_library::log::line("environments", &format!("removed leftover setup {id}"));
        }
    }
    Ok(())
}

pub async fn run(options: Options) -> Result<()> {
    let dir = options.runtime.join(wire::directory_name()?);
    wire::prepare_dir(&dir)?;
    let _singleton = wire::Singleton::take(&dir)?;
    crate::steam_input_seats::sweep(&options.runtime);
    // Derive the provider root from this host's library inputs. Test/custom
    // libraries must never initialize broker files in the owner's real profile.
    let source_root = options
        .library
        .local_games
        .parent()
        .filter(|path| path.is_absolute())
        .context("Host Steam source root is unavailable")?
        // The Steam session coordinator (Steam's process broker) starts with the host; no store contract part covers it.
        .join("steam");
    let coordinator =
        crate::operations::coordinator::CoordinatorLifetime::start(&source_root).await?;
    let stores = stores::Stores::new(
        source_root
            .parent()
            .context("Host store root is unavailable")?
            .to_owned(),
        &options.library.data_home,
        options.steam_helper.clone(),
    )?;
    let mut library = HostLibrary::new(options.library.clone(), options.extension_timeouts.clone());
    library.attach_page_jobs(stores.registry().clone());
    library.set_device(host_device_facts(&options.profile));
    library.set_host_calls(Arc::new(extension_secrets::ExtensionSecrets::new(
        options.extension_secrets.clone(),
    )));
    let library = InProcessLibrary::new(library);
    let control_endpoint = wire::Endpoint::bind(&dir.join("control.sock"))?;
    let api_endpoint = wire::Endpoint::bind(&dir.join("api.sock"))?;
    let paths = supervise::Paths::new(&options.profile, &options.runtime, &options.backend)?;
    let mut admission_config = AdmissionConfig::new(&options.runtime);
    if let Some(prefix) = &options.legacy_process_prefix {
        admission_config.legacy_process_prefix = prefix.clone();
    }
    let owner = crate::host_library::local_owner(&options.profile);
    admission_config.local_owner = owner.clone().map(|id| LocalOwner {
        id,
        pid: std::process::id(),
    });
    let admission = Arc::new(Mutex::new(Admission::new(admission_config)?));
    let _reaper = crate::admission::spawn_reaper(&admission);
    library.set_cover_fetch(options.network).await;
    let local = Arc::new(local::LocalPlay::default());
    let prefs_path = options.profile.join(prefs::FILE);
    let context = supervise::HostingContext {
        paths: paths.clone(),
        runtime: options.runtime.clone(),
        timing: options.timing.clone(),
        autostart: options.autostart,
        prefs: Box::new(move || prefs::Preferences::read(&prefs_path).unwrap_or_default()),
        local_running: Box::new({
            let (local, admission, lock) = (
                local.clone(),
                admission.clone(),
                paths.lifetime_lock.clone(),
            );
            move || local_running(&local, &admission, &lock)
        }),
    };
    let (hosting, hosting_task) = supervise::spawn(context);
    let (shutdown, mut stopping) = tokio::sync::watch::channel(false);
    let notifications = open_notifications(&options.library.data_home, &dir);
    let metadata = crate::metadata::Metadata::new(stores.root());
    library
        .set_matching(metadata.matching(Arc::new(crate::metadata::SecretService)))
        .await;
    let options_backend = options.backend.clone();
    let storage_sweep = storage_sweep::Sweeper::for_host(&options.library.data_home);
    let sources = Arc::new(sources_for(&options));
    let asks =
        asks::Asks::new(&mygs_library::layout::data(&options.library.data_home).join("asks"));
    let shared = Arc::new(Shared {
        asks,
        ask_sweep: Default::default(),
        sources,
        storage_sweep,
        options,
        paths,
        library,
        admission,
        hosting,
        local,
        local_live: Default::default(),
        hooks: Default::default(),
        local_owner: Arc::new(Mutex::new(owner)),
        local_remote: Default::default(),
        resolved: Default::default(),
        local_start: Default::default(),
        launch_checks: Default::default(),
        prefs_write: Default::default(),
        last_config: Default::default(),
        install_lock: Default::default(),
        asked_recomps: Default::default(),
        retype_lock: Default::default(),
        extension_job_contexts: Default::default(),
        spawned: Default::default(),
        reload: Default::default(),
        metrics: Default::default(),
        pad_tests: pad_test::Tests::installed(),
        shutdown,
        shutting_down: AtomicBool::new(false),
        stop_after_game: AtomicBool::new(false),
        extension_changing: AtomicBool::new(false),
        notifications,
        stores,
        readiness: Default::default(),
        settings_events: Default::default(),
        metadata,
        controller_join: controller_join::ControllerJoin::installed(&options_backend),
        usb_forward: Default::default(),
        now_playing: Default::default(),
    });
    ask_control::start(&shared).await;
    let mut quiet = shared.hosting.quiet.subscribe();
    shared.library.0.lock().await.follow_quiet(quiet.clone());
    let quiet_artwork = tokio::spawn({
        let library = shared.library.clone();
        async move {
            while quiet.changed().await.is_ok() {
                library.0.lock().await.follow_quiet(quiet.clone());
            }
        }
    });
    tokio::spawn({
        let library = shared.library.clone();
        heap::trim_once(async move { library.ensure_loaded().await })
    });
    // Size-based rotation of the host log, so a long run or a systemd unit (which appends
    // forever) keeps a few bounded files. The worker follows the new file on its own tick.
    tokio::spawn(async {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            tick.tick().await;
            blocking(|| mygs_library::log_file::follow(true)).await;
        }
    });
    {
        let local_games = shared.options.library.local_games.clone();
        tokio::spawn(blocking(move || {
            if let Err(error) = remove_leftover_launcher_setups(&local_games) {
                mygs_library::log::line(
                    "environments",
                    &format!(
                        "leftover launcher setups kept: {}",
                        mygs_library::log::redact(&format!("{error:#}"))
                    ),
                );
            }
        }));
    }
    tokio::spawn({
        let shared = shared.clone();
        async move { operations::recover_dead_game_leases(&shared).await }
    });
    let reloader = tokio::spawn(reload_loop(shared.clone()));
    tokio::spawn(played_loop(shared.clone()));
    let updater = tokio::spawn(extension_updates::update_loop(shared.clone()));
    let sampler = tokio::spawn(pad_test::run(shared.clone()));
    tokio::spawn(metrics::run(shared.clone()));
    tokio::spawn(sessions::run(shared.clone()));
    tokio::spawn(steam_app_restore::run(shared.clone()));
    let playing_watch = tokio::spawn(playing::watch(shared.clone()));
    controller_invites::resolve_left(&shared.notifications);
    tokio::spawn(pad_notice::run(shared.clone()));
    if shared.options.network {
        tokio::spawn(crate::metadata::pcgamingwiki::run(
            shared.library.clone(),
            mygs_library::layout::data(&shared.options.library.data_home),
        ));
    }
    let job_notifications = stores::start(&shared).await;
    extension_jobs::register(&shared);
    let gaming = tokio::spawn(stores::gaming_loop(shared.clone()));
    let tool_maintenance = tokio::spawn(stores::tool_maintenance_loop(shared.clone()));
    tokio::spawn(game_updates::run(shared.clone()));
    let storage_sweep = tokio::spawn(storage_sweep::run(shared.clone()));
    let accounts = tokio::spawn(stores::account_loop(shared.clone()));
    tokio::spawn(readiness::idle_loop(shared.clone()));
    shared.reload.notify_one();
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let mut connections = tokio::task::JoinSet::new();
    let mut drain_poll = tokio::time::interval(shared.options.timing.poll);
    loop {
        tokio::select! {
            _ = terminate.recv() => shared.begin_shutdown(),
            _ = interrupt.recv() => shared.begin_shutdown(),
            _ = stopping.changed() => {}
            _ = drain_poll.tick(), if shared.stop_after_game.load(Ordering::SeqCst) => {
                // Serialize with local launch; remote admission checks the same flag while
                // reserving. A queued stop never calls stop-game or closes a live session.
                // try_lock: a launch in progress skips this tick rather than
                // suspending control/API accepts and signals behind it.
                let Ok(_starting) = shared.local_start.try_lock() else { continue };
                // An extension install/remove never waits for shutdown, so wait for it.
                let idle = blocking({
                    let shared = shared.clone();
                    move || {
                        lock(&shared.admission).reap();
                        !shared.extension_changing.load(Ordering::SeqCst) && !control::game_owns_host(&shared)
                    }
                }).await;
                if idle && shared.stop_after_game.load(Ordering::SeqCst) {
                    shared.begin_shutdown();
                }
            }
            stream = control_endpoint.accept() => if let Ok(stream) = stream {
                if connections.len() < MAX_CONNECTIONS {
                    connections.spawn(control::serve(shared.clone(), stream));
                } else {
                    overloaded(stream);
                }
            },
            stream = api_endpoint.accept() => if let Ok(stream) = stream {
                if connections.len() < MAX_CONNECTIONS {
                    connections.spawn(api::serve(shared.clone(), stream));
                } else {
                    overloaded(stream);
                }
            },
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
        if *stopping.borrow() {
            break;
        }
    }
    // Shutdown: local game first, then hosting, inside the whole-process cap. The api
    // socket stays up meanwhile so guards can report `closed`.
    let cap = shared.options.timing.shutdown_cap;
    let api_during_shutdown = {
        let shared = shared.clone();
        tokio::spawn(async move {
            let mut set = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    stream = api_endpoint.accept() => if let Ok(stream) = stream {
                        if set.len() < MAX_CONNECTIONS {
                            set.spawn(api::serve(shared.clone(), stream));
                        } else {
                            overloaded(stream);
                        }
                    },
                    Some(_) = set.join_next(), if !set.is_empty() => {}
                }
            }
        })
    };
    drop(control_endpoint);
    // The cover-by-name pass ends after its current request, and a reload still in flight
    // starts no new one.
    shared.library.set_cover_fetch(false).await;
    let sequence = async {
        // A start that is past its busy check finishes spawning first (it holds this lock);
        // later ones see `shutting_down` and refuse. So no launcher is born after `terminate`.
        let _no_new_launcher = shared.local_start.lock().await;
        // Our controllers leave the other host's game before this daemon goes.
        shared.controller_join.leave().await;
        shared
            .local
            .terminate(shared.options.timing.local_stop_deadline)
            .await;
        let (done, stopped) = tokio::sync::oneshot::channel();
        shared.hosting.send(supervise::Command::Stop(done));
        let _ = stopped.await;
        shared.stores.shutdown().await;
        // Extension adapters end with the host, also while another holder keeps their
        // supervisor alive.
        let supervisors = shared.library.0.lock().await.supervisors();
        for s in supervisors {
            s.stop().await;
        }
    };
    let finished = tokio::time::timeout(cap, sequence).await.is_ok();
    // No SDK owner is stopped until local/streamed owned game teardown finishes.
    let source_stopped = coordinator.shutdown().await;
    api_during_shutdown.abort();
    // Wait for the task to be dropped, so api.sock is removed before `run` returns.
    let _ = api_during_shutdown.await;
    reloader.abort();
    quiet_artwork.abort();
    updater.abort();
    if !finished {
        shared.hosting.kill_worker();
    }
    hosting_task.abort();
    sampler.abort();
    playing_watch.abort();
    gaming.abort();
    tool_maintenance.abort();
    storage_sweep.abort();
    accounts.abort();
    job_notifications.abort();
    connections.abort_all();
    ensure!(finished, "MyGS host shutdown exceeded its deadline");
    source_stopped.context("Host Steam session cleanup did not finish")?;
    Ok(())
}

/// Connections served at once; past this a connection gets `503 too-many-connections`.
const MAX_CONNECTIONS: usize = 64;

/// Reply 503 to a connection past the limit without reading it (bounded by a short timeout).
fn overloaded(mut stream: tokio::net::UnixStream) {
    tokio::spawn(async move {
        let reply = wire::WireReply::error(503, "too-many-connections");
        let _ = tokio::time::timeout(
            Duration::from_secs(1),
            wire::write_reply(&mut stream, &reply),
        )
        .await;
    });
}

/// Keeps the play record: when the running game (admitted or streamed) changes, the old
/// session ends and the new one starts with the device playing it; while it runs, a heartbeat
/// every minute, so a host that is killed keeps the session up to the last one.
async fn played_loop(shared: Arc<Shared>) {
    use crate::host_library::play_record::{HEARTBEAT_SECS, now};
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut last: Option<String> = None;
    let mut beat = 0u64;
    loop {
        tick.tick().await;
        let mut running = shared.running_game();
        // A launcher session is not a game: it is never played.
        if let Some(game) = &running
            && shared.library.0.lock().await.launcher_ext(game).is_some()
        {
            running = None;
        }
        let at = now();
        if running.is_some() != last.is_some() {
            // The host stays awake while a game runs, including one waiting for Resume.
            shared
                .hosting
                .keep_awake
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .game_running(running.is_some());
        }
        if running != last {
            let started = match &running {
                Some(game) => {
                    let device = stream_hooks::device(&shared, game);
                    let host = playing::host_name(&shared).await;
                    Some((game.clone(), device, host))
                }
                None => None,
            };
            shared.library.play_changed(last.take(), started, at).await;
            beat = at;
        } else if running.is_some() && at >= beat + HEARTBEAT_SECS {
            shared.library.play_heartbeat(at).await;
            beat = at;
        }
        last = running;
    }
}

/// Library reloads: on `reload-library` (debounced) and on an extension's `library.changed`
/// (or machine `settings.changed`); each reload then republishes the hosting configuration.
async fn reload_loop(shared: Arc<Shared>) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut first = true;
    let mut ticks = 0u32;
    loop {
        let requested = tokio::select! {
            _ = shared.reload.notified() => true,
            _ = tick.tick() => false,
        };
        ticks = ticks.wrapping_add(1);
        if ticks.is_multiple_of(30) {
            shared.library.reap_idle().await;
        }
        let notified = shared.library.0.lock().await.take_events();
        if !(requested || notified) {
            continue;
        }
        if !first {
            tokio::time::sleep(shared.options.timing.reload_debounce).await;
            // Coalesce: requests and changes inside the debounce are served by this reload.
            let _ = tokio::time::timeout(Duration::ZERO, shared.reload.notified()).await;
        }
        first = false;
        let reason = if notified {
            "extension-notice"
        } else {
            "request"
        };
        shared.library.reload_because(reason).await;
        control::publish_catalog(&shared).await;
    }
}

#[cfg(test)]
mod leftover_setup_tests {
    /// The three leftover launcher setups go once, unless a game still uses one.
    #[test]
    fn unused_leftover_launcher_setups_are_removed_once() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config");
        let store = mygs_runners::EnvironmentStore::new(config.clone(), temp.path().join("data"));
        for (id, owner) in [
            ("ext-ubisoft-connect", "ubisoft-connect"),
            ("ext-ea-app", "ea-app"),
            ("ext-other-main", "other"),
        ] {
            store.ensure_shared(id, owner).unwrap();
        }
        let game = "ab".repeat(32);
        mygs_runners::update_game_settings(&config, &game, |settings| {
            settings.environment_id = Some("ext-ea-app".into());
            Ok(())
        })
        .unwrap();
        let local = temp.path().join("local-games.json");
        for _ in 0..2 {
            super::remove_leftover_launcher_setups_in(&config, &store, &local).unwrap();
            let left: Vec<String> = store
                .list()
                .unwrap()
                .into_iter()
                .map(|r| r.profile.id)
                .collect();
            assert_eq!(left, ["ext-ea-app", "ext-other-main"]);
        }
    }
}

#[cfg(test)]
mod profile_tests {
    use super::resolve_profile;
    use std::path::{Path, PathBuf};

    #[test]
    fn profile_resolution_order() {
        let home = Path::new("/h");
        let live = PathBuf::from("/h/.config/mygs-host");
        assert_eq!(resolve_profile(None, None, home), live);
        assert_eq!(resolve_profile(None, Some("".into()), home), live);
        assert_eq!(
            resolve_profile(None, Some("/e".into()), home),
            PathBuf::from("/e")
        );
        assert_eq!(
            resolve_profile(Some("/a".into()), Some("/e".into()), home),
            PathBuf::from("/a")
        );
        assert_eq!(
            super::normalize(Path::new("/a/./b/../c//d/..")),
            PathBuf::from("/a/c")
        );
        assert_eq!(super::normalize(Path::new("/..")), PathBuf::from("/"));
    }
}
