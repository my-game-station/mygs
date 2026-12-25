use crate::contract::installation_not_ready;
use crate::{
    process::{Helper, Transfer},
    types::*,
};
use anyhow::{Context, Result, bail, ensure};
use mygs_downloads::{
    JobError, JobKind, JobPhase, JobRecord, JobSink, Outcome, Progress, Scheduler,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};
use tokio::sync::watch;
fn status_backend(
    active: Option<crate::policy::Backend>,
    facts: &crate::policy::RouteFacts,
) -> Option<crate::policy::Backend> {
    active.or_else(|| {
        crate::policy::route(facts)
            .ok()
            .map(|route| route.backend())
    })
}
/// The card's message for a failed account check that retrying will not fix; `None` for a
/// failure the next check may clear (shutdown, a cooling-down or offline helper).
fn check_error(error: &anyhow::Error) -> Option<String> {
    if format!("{error:#}").contains(crate::process::OLDER_HELPER) {
        return Some("Steam support needs updating. Reinstall MyGS.".to_owned());
    }
    let retryable = crate::process::retry_after(error).is_some()
        || matches!(
            crate::process::error_code(error),
            Some("request_failed" | "rate_limited" | "credential_store_unavailable")
        )
        || error.to_string().contains("shutting down");
    if retryable {
        return None;
    }
    // A short message is already written for the owner; anything else (paths, chains) is not.
    let message = error.to_string();
    let message = message.trim().trim_end_matches('.');
    let plain = !message.is_empty() && message.len() <= 100 && !message.contains(['/', ':', '\n']);
    Some(if plain {
        format!("{message}.")
    } else {
        "Steam account check failed. Restart MyGS.".to_owned()
    })
}
/// Account-level route facts for the status view; no game, so no evidence or location.
fn status_facts(
    preference: crate::policy::Preference,
    mygs_session: bool,
    running: bool,
    installed: bool,
) -> crate::policy::RouteFacts {
    use crate::policy::{Evidence, Official, Session, ToolFact};
    crate::policy::RouteFacts {
        choice: preference.choice(),
        evidence: Evidence::Unknown,
        blocked_by_game: false,
        session: if mygs_session {
            Session::Usable
        } else {
            Session::Missing
        },
        official: match (running, installed) {
            (true, _) => Official::Running,
            (false, true) => Official::Closed,
            (false, false) => Official::NotInstalled,
        },
        // The account view does not read the Steam app's activity.
        official_idle: false,
        steam_tool: ToolFact::NotWindows,
        no_backup_space: false,
        update_pending: false,
        steam_app_copy: false,
        location: Some(crate::progress::Location::Home(
            crate::native_saves::NativeRoots::for_home(PathBuf::from("/")),
        )),
    }
}
struct Inner {
    root: PathBuf,
    helper: Helper,
    scheduler: Arc<Scheduler>,
    /// The host job registry; downloads run as its jobs.
    jobs: OnceLock<Arc<dyn JobSink>>,
    /// Jobs whose last attempt failed file verification.
    integrity: Mutex<BTreeSet<String>>,
    initialized: tokio::sync::Mutex<bool>,
    coordinator: tokio::sync::Mutex<Option<crate::session_coordinator::SessionCoordinator>>,
    catalogue_status: tokio::sync::Mutex<Option<crate::session_coordinator::CatalogueRegistration>>,
    stopping: watch::Sender<bool>,
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    installed_cache: Mutex<()>,
    /// Steam app facts for uninstalling its own copies; unset reads this machine.
    client_copy: OnceLock<ClientCopyFacts>,
    /// The saved account's automatic reconnect; held across one attempt, so attempts never
    /// overlap.
    reconnect: tokio::sync::Mutex<crate::reconnect::ReconnectPolicy>,
    /// The last attempts failed on a locked or missing keyring.
    keyring_locked: std::sync::atomic::AtomicBool,
    /// Kinds of account-check failure already logged; a kind is logged again after the
    /// check has succeeded once.
    check_failures: Mutex<BTreeSet<String>>,
    /// What the account card says about the last failed account check that retrying will
    /// not fix (an older helper, a broken install). Cleared by a successful check.
    check_error: Mutex<Option<String>>,
}
#[derive(Clone)]
pub struct SteamService(Arc<Inner>);
/// Whether the Steam app runs, and how to hand it a `steam://` URL.
pub type ClientCopyFacts = (
    Arc<dyn Fn() -> crate::policy::Official + Send + Sync>,
    crate::contract::HandToClient,
);
pub fn default_root() -> Result<PathBuf> {
    Ok(mygs_library::layout::config(mygs_library::home::get().config()?).join("steam"))
}
pub fn discover_cached_library(root: &Path) -> Result<SteamLibrary> {
    let mut library: SteamLibrary = read_json(&root.join("library.json"))?.unwrap_or_default();
    let retained: SteamLibrary =
        read_json(&root.join("installed-library.json"))?.unwrap_or_default();
    for game in retained.games.into_iter().filter(registered_install) {
        if !library.games.iter().any(|g| g.app_id == game.app_id) {
            library.games.push(game);
        }
    }
    for game in &mut library.games {
        crate::steam::refresh_native_launch_readiness(game);
    }
    Ok(library)
}
fn registered_install(game: &OwnedGame) -> bool {
    valid_app(&game.app_id).is_ok()
        && game.installed
        && game.install_path.as_ref().is_some_and(|path| {
            path.is_dir()
                && path.parent().and_then(Path::parent).is_some_and(|apps| {
                    apps.join(format!("appmanifest_{}.acf", game.app_id))
                        .is_file()
                })
        })
}
/// Validate the selected installed copy. Call under a retained installation lease at launch.
pub fn validate_installation(root: &Path, app: &str, directory: &Path) -> Result<()> {
    validate_installation_for(root, app, directory, crate::policy::Backend::Standalone)
}
/// As `validate_installation`, for one route: the Steam client takes its own copy with a
/// pending update, because Steam applies the update when it starts the game.
pub fn validate_installation_for(
    root: &Path,
    app: &str,
    directory: &Path,
    backend: crate::policy::Backend,
) -> Result<()> {
    valid_app(app)?;
    if directory.join(".mygs-publish.json").exists() {
        return Err(installation_not_ready(
            "Finish or verify this Steam installation before playing",
        )
        .into());
    }
    crate::installation::revalidate_installation_for(root, app, directory, backend)?;
    if let Some(game) = discover_cached_library(root)?
        .games
        .into_iter()
        .find(|game| {
            game.app_id == app && game.managed && game.install_path.as_deref() == Some(directory)
        })
        && (!game.installed || game.launch_readiness == "publishing")
    {
        return Err(installation_not_ready(
            "Finish or verify this Steam installation before playing",
        )
        .into());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn publishing_installation_refuses_launch_with_a_contract_code() {
    let root = tempfile::tempdir().unwrap();
    let install = root.path().join("steamapps/common/fixture");
    std::fs::create_dir_all(&install).unwrap();
    std::fs::write(
        root.path().join("steamapps/appmanifest_42.acf"),
        r#""AppState" { "appid" "42" "installdir" "fixture" "StateFlags" "4" }"#,
    )
    .unwrap();
    std::fs::write(install.join(".mygs-publish.json"), "{}").unwrap();
    let error = validate_installation(root.path(), "42", &install).unwrap_err();
    let typed = error
        .downcast_ref::<mygs_store_contract::StoreError>()
        .unwrap();
    assert_eq!(typed.code, "installation-not-ready");
    mygs_store_contract::codes::check(typed).unwrap();
}

#[cfg(test)]
#[test]
fn selected_steam_client_copy_revalidation_uses_its_own_readiness() {
    let root = tempfile::tempdir().unwrap();
    let library = root.path().join("official/steamapps");
    let install = library.join("common/fixture");
    std::fs::create_dir_all(&install).unwrap();
    let acf = library.join("appmanifest_42.acf");
    let manifest = |flags| {
        format!(r#""AppState" {{ "appid" "42" "installdir" "fixture" "StateFlags" "{flags}" }}"#)
    };
    std::fs::write(&acf, manifest(4)).unwrap();
    let stale = root.path().join("managed/steamapps/common/fixture");
    std::fs::write(
        root.path().join("library.json"),
        json!({"games": [{"app_id": "42", "managed": true,
            "installed": false, "install_path": stale}]})
        .to_string(),
    )
    .unwrap();
    let complete = validate_installation(root.path(), "42", &install);
    std::fs::remove_file(root.path().join("library.json")).unwrap();
    std::fs::write(&acf, manifest(2)).unwrap();
    let incomplete = validate_installation(root.path(), "42", &install);
    assert!(
        complete.is_ok(),
        "the stale MyGS copy blocked the selected copy: {complete:?}"
    );
    let error = incomplete.unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<mygs_store_contract::StoreError>()
            .unwrap()
            .code,
        "installation-not-ready"
    );
}

/// Readiness hint only. Actual game admission retains a shared installation lease.
/// A pending update on the Steam app's copy passes: it is a route fact (`policy::route`).
pub fn ensure_installation_idle(root: &Path, app: &str, directory: &Path) -> Result<()> {
    validate_installation_for(root, app, directory, crate::policy::Backend::Hybrid)?;
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(root.join(format!("app-{app}.lock")))
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    // A playing game holds this lock shared, an installation exclusive: only the latter is busy.
    let fd = std::os::fd::AsRawFd::as_raw_fd(&file);
    if unsafe { libc::flock(fd, libc::LOCK_SH | libc::LOCK_NB) } != 0 {
        return Err(installation_not_ready(
            "Pause or finish this game's installation before playing",
        )
        .into());
    }
    // A child forked on another thread keeps a copy of the descriptor until its exec, so closing
    // alone could leave the game busy for the next writer.
    unsafe { libc::flock(fd, libc::LOCK_UN) };
    Ok(())
}

#[cfg(test)]
#[test]
fn a_playing_game_is_not_a_busy_installation() {
    let root = tempfile::tempdir().unwrap();
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let install = root.path().join("steamapps/common/fixture");
    std::fs::create_dir_all(&install).unwrap();
    std::fs::write(
        root.path().join("steamapps/appmanifest_42.acf"),
        r#""AppState" { "appid" "42" "installdir" "fixture" "StateFlags" "4" }"#,
    )
    .unwrap();
    let lock = root.path().join("app-42.lock");
    let playing = mygs_library::content_lease::ContentLease::read(&lock).unwrap();
    ensure_installation_idle(root.path(), "42", &install).unwrap();
    // The reader's lease outlives its value on purpose (it passes to the game): unlock it, or a
    // child another test forks could still hold it.
    // SAFETY: the descriptor is the lease's own, open for this call.
    unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&playing), libc::LOCK_UN) };
    drop(playing);
    let _installing = mygs_library::content_lease::ContentLease::write(&lock).unwrap();
    let error = ensure_installation_idle(root.path(), "42", &install).unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<mygs_store_contract::StoreError>()
            .unwrap()
            .code,
        "installation-not-ready"
    );
}
pub fn valid_app(app: &str) -> Result<()> {
    ensure!(
        !app.is_empty()
            && app.len() <= 10
            && app.bytes().all(|b| b.is_ascii_digit())
            && app.parse::<u32>().is_ok_and(|n| n > 0),
        "Invalid Steam app ID"
    );
    Ok(())
}
fn private_dir(root: &Path) -> Result<()> {
    ensure!(
        root.is_absolute(),
        "Steam configuration path must be absolute"
    );
    if let Ok(m) = fs::symlink_metadata(root) {
        ensure!(
            m.is_dir() && !m.file_type().is_symlink() && m.uid() == unsafe { libc::geteuid() },
            "Steam configuration is not a private directory"
        );
    }
    fs::create_dir_all(root)?;
    fs::set_permissions(root, fs::Permissions::from_mode(0o700))?;
    Ok(())
}
pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    crate::state_files::read_json(path, 32 * 1024 * 1024, false)
}
pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    crate::state_files::write_json(path, value)
}
impl SteamService {
    /// Steam app facts for client-copy uninstalls; only the first call counts (tests).
    pub fn set_client_copy_facts(&self, facts: ClientCopyFacts) {
        let _ = self.0.client_copy.set(facts);
    }
    pub fn new(root: PathBuf, helper: PathBuf) -> Result<Self> {
        private_dir(&root)?;
        let scheduler = Scheduler::for_root(
            root.parent()
                .context("Steam parent unavailable")?
                .to_path_buf(),
        )?;
        let (stop, _) = watch::channel(false);
        Ok(Self(Arc::new(Inner {
            helper: Helper::new(root.clone(), helper),
            root,
            scheduler,
            jobs: OnceLock::new(),
            integrity: Default::default(),
            initialized: tokio::sync::Mutex::new(false),
            coordinator: tokio::sync::Mutex::new(None),
            catalogue_status: tokio::sync::Mutex::new(None),
            stopping: stop,
            tasks: Default::default(),
            installed_cache: Default::default(),
            client_copy: OnceLock::new(),
            reconnect: Default::default(),
            keyring_locked: Default::default(),
            check_failures: Default::default(),
            check_error: Default::default(),
        })))
    }
    pub fn for_root(root: PathBuf) -> Result<Self> {
        let helper = if let Some(p) = std::env::var_os("MYGS_STEAM_HELPER_BINARY") {
            PathBuf::from(p)
        } else {
            let exe = std::env::current_exe()?;
            let directory = exe
                .parent()
                .context("Steam support directory unavailable")?;
            [
                directory.join("mygs-steam-helper"),
                directory.join("libexec/mygs-steam-helper"),
                directory.join("steam/mygs-steam-helper"),
                directory.join("resources/steam/mygs-steam-helper"),
            ]
            .into_iter()
            .find(|path| path.is_file())
            .unwrap_or_else(|| directory.join("mygs-steam-helper"))
        };
        Self::new(root, helper)
    }
    pub fn root(&self) -> &Path {
        &self.0.root
    }
    async fn initialize(&self) -> Result<()> {
        let mut done = self.0.initialized.lock().await;
        if *done {
            return Ok(());
        }
        crate::core_login_state::cleanup_leftover_for_profile(&self.0.root).await?;
        if self.0.coordinator.lock().await.is_none() {
            let coordinator =
                crate::session_coordinator::SessionCoordinator::start(&self.0.root).await?;
            *self.0.coordinator.lock().await = Some(coordinator);
        }
        if self.0.catalogue_status.lock().await.is_none() {
            let helper = self.0.helper.clone();
            let provider: crate::session_coordinator::StatusProvider = Arc::new(move || {
                let helper = helper.clone();
                Box::pin(async move { helper.call("account.identity", json!({})).await })
            });
            let registration =
                crate::session_coordinator::register_catalogue_status(&self.0.root, provider)
                    .await?;
            *self.0.catalogue_status.lock().await = Some(registration);
        }
        // The host syncs the owned library every 15 minutes and after each sign-in
        // (`stores::account_loop`); a sync queues automatic updates when they are on.
        *done = true;
        Ok(())
    }
    /// One reconnect check for the saved account: the host calls it every few seconds, and
    /// catalogue work (sync, downloads) calls it first instead of letting the helper sign in.
    /// Resumes a saved session that is not connected, at most one attempt at a time, with
    /// backoff, and never while the native core may be busy with a game. Returns whether the
    /// account is connected after the check.
    pub async fn keep_connected(&self) -> Result<bool> {
        let result = self.keep_connected_once().await;
        *self.0.check_error.lock().unwrap() = match &result {
            Ok(_) => None,
            Err(error) => check_error(error),
        };
        result
    }
    async fn keep_connected_once(&self) -> Result<bool> {
        use crate::reconnect::{Account, KEYRING_RETRY, account, jitter};
        use std::sync::atomic::Ordering;
        use std::time::Instant;
        ensure!(!*self.0.stopping.borrow(), "Steam support is shutting down");
        self.initialize().await?;
        let mut policy = self.0.reconnect.lock().await;
        let state = self
            .0
            .helper
            .call("account.state", json!({}))
            .await
            .map_err(crate::process::older_helper)?;
        let mut current = account(&state);
        if current == Account::Disconnected
            && crate::core_auth_budget::session_rejected(&self.0.root)
        {
            current = Account::NeedsSignIn;
        }
        let now = Instant::now();
        policy.observe(current, now, jitter());
        let report = |policy: &crate::reconnect::ReconnectPolicy| {
            self.0
                .keyring_locked
                .store(policy.keyring_locked(), Ordering::Relaxed)
        };
        report(&policy);
        if state["login_active"] == true || state["connecting"] == true {
            return Ok(false);
        }
        if !policy.due(now, false) {
            return Ok(current == Account::Connected);
        }
        if self.core_busy().await {
            return Ok(false);
        }
        policy.begin();
        let result = self.0.helper.call("account.resume", json!({})).await;
        let now = Instant::now();
        let connected = match result {
            Ok(state) => {
                let resumed = account(&state);
                if resumed == Account::Connected {
                    policy.succeeded(resumed, now, jitter());
                } else {
                    policy.failed(now, None, jitter());
                    policy.observe(resumed, now, jitter());
                }
                resumed == Account::Connected
            }
            Err(error) => {
                if crate::process::error_code(&error) == Some("credential_store_unavailable") {
                    policy.failed_capped(now, KEYRING_RETRY, jitter());
                } else {
                    policy.failed(now, crate::process::retry_after(&error), jitter());
                }
                mygs_library::log::line(
                    "steam",
                    &format!(
                        "Steam account reconnect will retry: {}",
                        mygs_library::log::redact(&format!("{error:#}"))
                    ),
                );
                false
            }
        };
        report(&policy);
        Ok(connected)
    }
    /// When the next automatic reconnect attempt may start, for tests and diagnostics.
    pub async fn next_reconnect(&self) -> Option<std::time::Instant> {
        self.0.reconnect.lock().await.next_attempt()
    }
    /// Make the next reconnect check attempt at once, after an explicit owner retry.
    pub async fn reconnect_now(&self) {
        self.0.reconnect.lock().await.retry_now();
    }
    /// Whether the native core may be busy with a game being prepared or played. Fails
    /// closed: a coordinator that errors, times out or reports a stale observation counts
    /// as busy; only a missing coordinator socket counts as idle.
    async fn core_busy(&self) -> bool {
        let game = crate::session_monitor::status(&self.0.root).is_some();
        let socket = self.0.root.join("core-session.sock").exists();
        let status = if game || !socket {
            Err(anyhow::anyhow!("not asked"))
        } else {
            crate::session_coordinator::status(&self.0.root).await
        };
        crate::reconnect::core_busy(game, socket, status)
    }
    /// Before catalogue work: give a disconnected saved session its reconnect check. The
    /// helper never signs in for catalogue work itself; it waits for this or fails with a
    /// retryable error.
    async fn reconnect_first(&self) {
        self.check_connection().await;
    }
    /// `keep_connected` for callers that only need the answer. Each kind of failure is
    /// logged once (redacted); a successful check re-arms every kind, so a recurrence
    /// after recovery is logged again.
    pub async fn check_connection(&self) -> bool {
        match self.keep_connected().await {
            Ok(connected) => {
                self.0.check_failures.lock().unwrap().clear();
                connected
            }
            Err(error) => {
                let message = mygs_library::log::redact(&format!("{error:#}")).into_owned();
                let kind = if message.contains(crate::process::OLDER_HELPER) {
                    crate::process::OLDER_HELPER.to_owned()
                } else {
                    message.clone()
                };
                let first = {
                    let mut logged = self.0.check_failures.lock().unwrap();
                    logged.len() < 32 && logged.insert(kind)
                };
                if first {
                    mygs_library::log::line(
                        "steam",
                        &format!("Steam account check failed: {message}"),
                    );
                }
                false
            }
        }
    }
    fn retain_installed(&self, completed: Option<OwnedGame>, remove: Option<&str>) -> Result<()> {
        let _guard = self.0.installed_cache.lock().unwrap();
        let mut retained: SteamLibrary =
            read_json(&self.0.root.join("installed-library.json"))?.unwrap_or_default();
        if let Some(remove) = remove {
            retained.games.retain(|g| g.app_id != remove);
        }
        if let Some(game) = completed {
            retained.games.retain(|g| g.app_id != game.app_id);
            retained.games.push(game);
        } else if remove.is_none() {
            let current: SteamLibrary =
                read_json(&self.0.root.join("library.json"))?.unwrap_or_default();
            for game in current.games.into_iter().filter(registered_install) {
                retained.games.retain(|g| g.app_id != game.app_id);
                retained.games.push(game);
            }
        }
        retained.games.retain(registered_install);
        write_json(&self.0.root.join("installed-library.json"), &retained)
    }
    /// Downloads run as jobs of the host registry from here on.
    pub fn attach_jobs(&self, jobs: Arc<dyn JobSink>) {
        let _ = self.0.jobs.set(jobs);
    }
    fn sink(&self) -> Result<&Arc<dyn JobSink>> {
        self.0
            .jobs
            .get()
            .context("Steam downloads start once the host is ready. Retry")
    }
    /// Unfinished jobs, optionally only those of one game.
    fn active_jobs(&self, app: Option<&str>) -> Vec<JobRecord> {
        let game = app.map(|app| format!("steam:{app}"));
        self.0.jobs.get().map_or_else(Vec::new, |sink| {
            sink.records("steam")
                .into_iter()
                .filter(|r| !r.phase.finished())
                .filter(|r| game.is_none() || r.game_id == game)
                .collect()
        })
    }
    pub async fn request(&self, operation: &str, mut payload: Value) -> Result<Value> {
        ensure!(!*self.0.stopping.borrow(), "Steam support is shutting down");
        self.initialize().await?;
        match operation {
            "game-policy.get" => {
                let app = payload["appId"].as_str().context("Choose a Steam game")?;
                Ok(json!({"backend":crate::policy::game_preference(&self.0.root,app)?}))
            }
            "game-policy.save" => {
                let app = payload["appId"].as_str().context("Choose a Steam game")?;
                let backend: Option<crate::policy::Preference> =
                    serde_json::from_value(payload["backend"].clone())?;
                crate::policy::save_game_preference(&self.0.root, app, backend)?;
                Ok(json!({"backend":backend}))
            }
            "capabilities.get" => crate::capabilities::view(
                &self.0.root,
                payload["appId"].as_str().context("Choose a Steam game")?,
            ),
            "route.report" => {
                let app = payload["appId"].as_str().context("Choose a Steam game")?;
                crate::capabilities::report_problem(&self.0.root, app)?;
                crate::capabilities::view(&self.0.root, app)
            }
            "content.get" => crate::content::view(&self.0.root),
            "content.save" => crate::content::save(&self.0.root, payload["settings"].clone()),
            "game-content.get" => crate::content::game_view(
                &self.0.root,
                payload["appId"].as_str().context("Choose a Steam game")?,
            ),
            "game-content.save" => crate::content::save_game(
                &self.0.root,
                payload["appId"].as_str().context("Choose a Steam game")?,
                payload["language"].clone(),
            ),
            "reconnect" => {
                self.reconnect_now().await;
                self.0.helper.call("reconnect", json!({})).await
            }
            "installations.list" => {
                let app = payload["appId"].as_str().context("Choose a Steam game")?;
                let items = crate::installation::installation_references(
                    &self.0.root,
                    app,
                    &crate::steam::default_roots(),
                )?;
                Ok(
                    json!({"installations":items,"selected":crate::installation::preferred_installation(&self.0.root,app)?,"recovery":crate::installation::import_recovery(&self.0.root,app)?}),
                )
            }
            "installations.select" => {
                let app = payload["appId"].as_str().context("Choose a Steam game")?;
                let items = crate::installation::installation_references(
                    &self.0.root,
                    app,
                    &crate::steam::default_roots(),
                )?;
                crate::installation::set_preferred(
                    &self.0.root,
                    app,
                    payload["installationId"].as_str(),
                    &items,
                )?;
                Ok(json!({"ok":true}))
            }
            "import.discard" => {
                let app = payload["appId"].as_str().context("Choose a Steam game")?;
                valid_app(app)?;
                ensure!(
                    self.active_jobs(Some(app)).is_empty(),
                    "Cancel the active import and wait for it to stop before restarting"
                );
                // The helper rechecks the durable writer fence after taking that lock.
                crate::session_coordinator::prepare_content_mutation(&self.0.root, app).await?;
                self.0
                    .helper
                    .call("import.discard", json!({"appId":app}))
                    .await
            }
            "import" => {
                let (app, payload) = self.plan_import(payload)?;
                self.submit("import", app, payload, false)
            }
            "cloud.pending" => Ok(
                json!({"pending":crate::standalone::cloud::pending_for_current_account(&self.0.root)?}),
            ),
            "consent.status" => self.0.helper.call(operation, json!({})).await,
            "consent.accept" => {
                ensure!(
                    payload["version"] == crate::consent::POLICY_VERSION,
                    "Steam account notice changed. Review it again"
                );
                self.0
                    .helper
                    .call(operation, json!({"version":crate::consent::POLICY_VERSION}))
                    .await
            }
            "status" => {
                // Signed out, an unstarted helper stays unstarted.
                let signed_out =
                    !self.0.root.join("session.json").is_file() && !self.0.helper.running().await;
                let mut status = if signed_out {
                    json!({"available":self.0.helper.available(),"authenticated":false,"steam_id":null,"display_name":null,"session_saved":false,"error":null})
                } else {
                    self.0.helper.call("status",payload).await.unwrap_or_else(|_|json!({"available":self.0.helper.available(),"authenticated":false,"steam_id":null,"display_name":null,"session_saved":self.0.root.join("session.json").is_file(),"error":"Steam did not respond. Check the connection and retry"}))
                };
                self.attach_avatar(&mut status);
                let libraries = crate::steam::library_roots(&crate::steam::default_roots())
                    .into_iter()
                    .filter(|p| p.join("steamapps").is_dir())
                    .filter_map(|p| p.canonicalize().ok())
                    .collect::<std::collections::BTreeSet<_>>();
                status["library_paths"] = json!(libraries);
                let preference = crate::policy::preference()?;
                status["backend_preference"] = json!(preference);
                let client_installed = crate::policy::installed_command().is_some();
                let client_running = crate::client::running();
                status["client_installed"] = json!(client_installed);
                status["client_running"] = json!(client_running);
                let active = crate::session_monitor::status(&self.0.root);
                let mygs_session = status["authenticated"] == true
                    || (active.is_none()
                        && crate::credentials::read_metadata(&self.0.root)
                            .ok()
                            .flatten()
                            .is_some());
                status["backend"] = json!(status_backend(
                    active.as_ref().map(|session| session.backend),
                    &status_facts(
                        preference,
                        mygs_session && !crate::core_auth_budget::session_rejected(&self.0.root),
                        client_running,
                        client_installed
                    ),
                ));
                status["active_session"] = serde_json::to_value(active)?;
                if status["authenticated"] == true {
                    self.0
                        .keyring_locked
                        .store(false, std::sync::atomic::Ordering::Relaxed);
                }
                // A locked keyring keeps Connecting but names the cause.
                if status["authenticated"] != true
                    && status["error"].is_null()
                    && self
                        .0
                        .keyring_locked
                        .load(std::sync::atomic::Ordering::Relaxed)
                {
                    status["error"] = json!("Unlock the keyring");
                }
                if status["authenticated"] != true
                    && status["error"].is_null()
                    && let Some(error) = self.0.check_error.lock().unwrap().clone()
                {
                    status["error"] = json!(error);
                }
                // Only a revoked or expired sign-in needs the owner; other drops reconnect.
                status["needs_sign_in"] = json!(
                    status["session_saved"] == true
                        && (status["needs_sign_in"] == true
                            || crate::core_auth_budget::session_rejected(&self.0.root))
                );
                Ok(status)
            }
            "library" => Ok(serde_json::to_value(discover_cached_library(
                &self.0.root,
            )?)?),
            "sync" => {
                self.reconnect_first().await;
                let value = self.0.helper.call("sync", payload).await?;
                let library: SteamLibrary = serde_json::from_value(value.clone())?;
                self.queue_updates()?;
                crate::input_configs::spawn_refresh(self.0.helper.clone(), &library);
                Ok(value)
            }
            "login.start" | "login.status" | "login.submit" | "login.cancel" => {
                if operation == "login.start" {
                    if payload.get("username").is_none() {
                        payload["username"] = payload["accountName"].clone();
                    }
                    ensure!(
                        payload["method"] == "qr" || payload["method"] == "password",
                        "Choose a Steam sign-in method"
                    );
                } else {
                    let id = payload["id"].as_str().context("Steam sign-in not found")?;
                    ensure!(
                        !id.is_empty() && id.len() <= 256,
                        "Invalid Steam sign-in session"
                    );
                }
                let mut result = self.0.helper.call(operation, payload).await?;
                if let Some(state) = result["state"].as_str() {
                    result["state"] = json!(match state {
                        "pending" => "waiting",
                        "authenticated" => "connected",
                        "error" => "failed",
                        other => other,
                    });
                }
                Ok(result)
            }
            "logout" => {
                ensure!(
                    self.active_jobs(None).is_empty(),
                    "Finish or cancel Steam downloads before signing out"
                );
                self.retain_installed(None, None)?;
                match crate::credentials::read_metadata(&self.0.root) {
                    Ok(Some(account)) => {
                        crate::session_coordinator::stop_account(&self.0.root, &account.steam_id)
                            .await?;
                        crate::standalone::cleanup_core_login_state_for_profile(
                            &self.0.root,
                            &account.steam_id,
                        )
                        .await?;
                    }
                    Ok(None) => {}
                    // The file names no account: what runs is stopped and every account of our
                    // own runtime is signed out; the helper then clears the keyring and the file.
                    Err(error) => {
                        mygs_library::log::line(
                            "steam",
                            &format!("sign-out without a readable session: {error:#}"),
                        );
                        crate::session_coordinator::stop_running(&self.0.root).await?;
                        crate::core_login_state::cleanup_every_account(&self.0.root).await?;
                    }
                }
                self.0.helper.call("logout", payload).await?;
                crate::avatar::forget(&self.0.root);
                let mut status = self.0.helper.call("status", json!({})).await?;
                if let Some(fields) = status.as_object_mut() {
                    fields.remove("avatar_hash");
                }
                Ok(status)
            }
            "install" | "update" | "verify" | "uninstall" => {
                self.enqueue(operation, payload, false)
            }
            // The list, pause, resume and cancel act on the host's job registry.
            _ => bail!("Unknown Steam action"),
        }
    }
    /// The helper names the avatar; the app gets the picture, never a remote URL.
    fn attach_avatar(&self, status: &mut Value) {
        let hash = status
            .as_object_mut()
            .and_then(|fields| fields.remove("avatar_hash"))
            .and_then(|hash| hash.as_str().map(str::to_owned));
        status["avatar"] = match hash {
            // Never waits for the download; the next status finds it cached.
            Some(hash) if status["authenticated"] == true => {
                let url = crate::avatar::status_url(
                    &self.0.root,
                    &hash,
                    crate::avatar::download,
                    |job| {
                        tokio::task::spawn_blocking(job);
                    },
                );
                if let (Some(_), Some(id)) = (&url, status["steam_id"].as_str()) {
                    crate::avatar::claim(&self.0.root, &mygs_library::log::account(id));
                }
                url.map_or(Value::Null, Value::from)
            }
            _ => Value::Null,
        };
    }
    /// Whether the helper program is installed (a file check; nothing starts).
    pub(crate) fn helper_available(&self) -> bool {
        self.0.helper.available()
    }
    /// After a sign-out, the helper stops unless a Steam job still needs it; the next
    /// call that needs it starts it again.
    pub(crate) async fn release_helper(&self) {
        if self.active_jobs(None).is_empty() {
            self.0.helper.release().await;
        }
    }
    /// The helper's account status with the avatar, without the host-wide facts that
    /// `request("status")` adds (official client, default launch mode, library paths).
    pub(crate) async fn account_status(&self) -> Result<Value> {
        ensure!(!*self.0.stopping.borrow(), "Steam support is shutting down");
        self.initialize().await?;
        let mut status = self.0.helper.call("status", json!({})).await?;
        self.attach_avatar(&mut status);
        Ok(status)
    }
    /// What `request` checks before any install, update, verify, uninstall or import: Steam
    /// support is not shutting down and is initialized. The store contract plans after it.
    pub(crate) async fn ready_for_jobs(&self) -> Result<()> {
        ensure!(!*self.0.stopping.borrow(), "Steam support is shutting down");
        self.initialize().await
    }
    fn enqueue(&self, kind: &str, payload: Value, automatic: bool) -> Result<Value> {
        let (app, payload) = self.plan_request(kind, payload)?;
        self.submit(kind, app, payload, automatic)
    }
    /// The checked request of an install, update, verify or uninstall, as `enqueue`
    /// submits it, without submitting it. The store contract plans with it.
    pub(crate) fn plan_request(&self, kind: &str, mut payload: Value) -> Result<(String, Value)> {
        let app = payload["appId"]
            .as_str()
            .context("Select a Steam game")?
            .to_owned();
        valid_app(&app)?;
        let library = discover_cached_library(&self.0.root)?;
        let game = library.games.iter().find(|g| g.app_id == app);
        if kind == "install" {
            let selected = payload["installDir"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .map(Ok)
                .unwrap_or_else(|| {
                    Ok::<_, anyhow::Error>(crate::content::load(&self.0.root)?.default_library)
                })?;
            ensure!(
                selected.is_absolute(),
                "Installation directory must be absolute"
            );
            ensure!(
                !selected.as_os_str().as_encoded_bytes().contains(&0),
                "Invalid installation directory"
            );
            ensure!(
                !selected
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir)),
                "Installation directory cannot contain parent traversal"
            );
            let ancestor = selected
                .ancestors()
                .find(|p| p.exists())
                .context("Installation storage is unavailable")?;
            let selected = ancestor
                .canonicalize()?
                .join(selected.strip_prefix(ancestor)?);
            let path = crate::content::installation_directory(
                &selected,
                &app,
                &crate::steam::library_roots(&crate::steam::default_client_roots()),
            )?;
            payload["installDir"] = json!(path);
        } else {
            let game = game.context("Sync this Steam game before managing its installation")?;
            ensure!(game.installed, "Install this game first");
            payload["installDir"] = json!(game.install_path);
            payload["platform"] = json!(game.platform);
        }
        ensure!(
            payload.get("platform").is_none()
                || payload["platform"].is_null()
                || matches!(payload["platform"].as_str(), Some("linux" | "windows")),
            "Unsupported Steam game platform"
        );
        if matches!(kind, "install" | "update" | "verify" | "repair")
            && payload["language"].is_null()
        {
            payload["language"] =
                crate::content::game_view(&self.0.root, &app)?["effectiveLanguage"].clone();
        }
        Ok((app, payload))
    }
    /// The checked request of an import, as `request("import")` submits it.
    pub(crate) fn plan_import(&self, mut payload: Value) -> Result<(String, Value)> {
        let app = payload["appId"]
            .as_str()
            .context("Choose a Steam game")?
            .to_owned();
        valid_app(&app)?;
        let source = payload["sourceDir"]
            .as_str()
            .context("Choose the existing game folder")?;
        ensure!(
            Path::new(source).is_absolute() && !source.contains('\0'),
            "Choose an absolute game folder"
        );
        if payload["destinationLibrary"]
            .as_str()
            .is_none_or(|p| p.is_empty())
        {
            payload["destinationLibrary"] =
                json!(crate::content::load(&self.0.root)?.default_library);
        }
        let destination = payload["destinationLibrary"]
            .as_str()
            .context("Choose a MyGS Steam folder")?;
        payload["destinationLibrary"] = json!(crate::content::validate_destination(Path::new(
            destination
        ))?);
        Ok((app, payload))
    }
    /// The registry record payload of one job; `transfer` reads it back.
    pub(crate) fn job_payload(kind: &str, app: &str, payload: Value, automatic: bool) -> Value {
        json!({"operation": kind, "appId": app, "request": payload, "automatic": automatic})
    }

    /// Resolve current shared installations for this launch's own Steam library.
    pub async fn load_shared_scripts(&self, game: &str, launch: &mut crate::steam::SteamLaunch) {
        let Some(setup) = &mut launch.setup else {
            return;
        };
        if launch.shared_apps.is_empty() {
            return;
        }
        (setup.shared, launch.missing_shared) = self
            .shared_launch_scripts(game, &setup.install, &launch.shared_apps)
            .await;
    }

    pub async fn shared_launch_scripts(
        &self,
        game: &str,
        install: &Path,
        apps: &[String],
    ) -> (Vec<crate::install_script::SharedScripts>, Vec<String>) {
        self.reconnect_first().await;
        crate::steam::resolve_shared_scripts(install, apps, |app| async move {
            let reply = self
                .0
                .helper
                .call("shared_status", json!({"app": app, "game": game}))
                .await?;
            Ok(serde_json::from_value(reply)?)
        })
        .await
    }

    pub(crate) async fn fetch_shared(&self, app: &str, game: &OwnedGame) -> Result<()> {
        self.fetch_shared_until(app, game, &mut self.0.stopping.subscribe())
            .await
    }

    pub(crate) async fn fetch_shared_until(
        &self,
        app: &str,
        game: &OwnedGame,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<()> {
        tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => bail!("Steam shared app download stopped"),
            ready = async {
                ensure!(!*self.0.stopping.borrow(), "Steam support is shutting down");
                self.initialize().await?;
                self.reconnect_first().await;
                Ok(())
            } => ready?,
        }
        let (reports, _) = watch::channel(json!({}));
        match self.transfer_shared(app, game, reports, stop).await? {
            Transfer::Complete(_) => Ok(()),
            Transfer::Paused => bail!("Steam shared app download stopped"),
        }
    }

    async fn transfer_shared(
        &self,
        app: &str,
        game: &OwnedGame,
        reports: watch::Sender<Value>,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<Transfer> {
        valid_app(app)?;
        valid_app(&game.app_id)?;
        ensure!(
            game.installed && game.managed && game.platform == "windows",
            "Install the Windows Steam game through MyGS first"
        );
        let path = game
            .install_path
            .as_deref()
            .and_then(crate::steam::game_library)
            .context("Steam library unavailable")?;
        let path = crate::content::validate_destination(&path)?.canonicalize()?;
        if *stop.borrow() || stop.has_changed().is_err() {
            return Ok(Transfer::Paused);
        }
        self.0
            .helper
            .transfer(
                "install_shared",
                json!({"app": app, "game": game.app_id, "path": path}),
                reports,
                stop,
            )
            .await
    }

    fn submit(&self, kind: &str, app: String, payload: Value, automatic: bool) -> Result<Value> {
        valid_app(&app)?;
        let job_kind = match kind {
            "install" => JobKind::Download,
            "update" => JobKind::Update,
            "verify" => JobKind::Verify,
            "repair" => JobKind::Repair,
            "move" => JobKind::Move,
            "uninstall" => JobKind::Uninstall,
            "import" => JobKind::Import,
            _ => bail!("Unknown Steam transfer kind"),
        };
        let sink = self.sink()?;
        ensure!(
            self.active_jobs(Some(&app)).is_empty(),
            "This Steam game already has an active download operation"
        );
        let game = discover_cached_library(&self.0.root)?
            .games
            .into_iter()
            .find(|game| game.app_id == app);
        let record = sink.submit(
            job_kind,
            "steam",
            Some(format!("steam:{app}")),
            game.as_ref()
                .map(|g| g.title.clone())
                .filter(|t| !t.is_empty()),
            game.and_then(|g| g.cover_url),
            Self::job_payload(kind, &app, payload, automatic),
        )?;
        Ok(serde_json::to_value(download_job(&record))?)
    }
    fn queue_updates(&self) -> Result<()> {
        if !self.0.scheduler.settings().automatic_updates {
            return Ok(());
        }
        for game in discover_cached_library(&self.0.root)?.games {
            if game.installed
                && game.version.is_some()
                && game.available_version.is_some()
                && game.version != game.available_version
            {
                let _ = self.enqueue("update", json!({"appId":game.app_id}), true);
            }
        }
        Ok(())
    }
    /// Runs one registry job: an install, update, verify, uninstall or import through the
    /// helper. Resumes from the helper's verified staged files; returns `Stopped` once `stop`
    /// turns true. A cancelled job (phase `Cancelled`) only removes its partial data.
    pub async fn transfer(
        &self,
        record: &JobRecord,
        progress: watch::Sender<Progress>,
        mut stop: watch::Receiver<bool>,
    ) -> Result<Outcome, JobError> {
        let fail = |error: anyhow::Error| crate::process::job_error(&error, false);
        let operation = record.payload["operation"]
            .as_str()
            .context("Steam job has no operation")
            .map_err(fail)?
            .to_owned();
        let app = record.payload["appId"]
            .as_str()
            .context("Steam job has no game")
            .map_err(fail)?
            .to_owned();
        valid_app(&app).map_err(fail)?;
        let payload = record.payload["request"].clone();
        // The Steam app's own copy never reaches the helper, which owns only MyGS copies.
        if operation == "uninstall" && payload["clientCopy"] == true {
            if record.phase == JobPhase::Cancelled || *stop.borrow() {
                return Ok(Outcome::Stopped);
            }
            let directory = payload["installDir"]
                .as_str()
                .map(PathBuf::from)
                .context("Steam's copy of this game has no folder")
                .map_err(fail)?;
            let (official, hand) = self.0.client_copy.get_or_init(|| {
                let facts = crate::contract::HostFacts::from_host();
                (facts.official, facts.hand_to_client)
            });
            return crate::contract::uninstall_client_copy(
                &self.0.root,
                &app,
                &directory,
                official,
                &**hand,
                stop,
            )
            .await
            .map(|done| {
                done.map_or(Outcome::Stopped, |message| {
                    Outcome::Completed(json!({ "message": message }))
                })
            })
            .map_err(|error| JobError {
                retry_after: error.retry_after,
                category: error.category,
                code: Some(error.code.clone()),
                message: error.message.clone(),
                cause: error.detail.clone(),
                input: None,
            });
        }
        if record.phase == JobPhase::Cancelled {
            self.discard_partial(&operation, &app, &payload)
                .map_err(fail)?;
            return Ok(Outcome::Stopped);
        }
        if *stop.borrow() {
            return Ok(Outcome::Stopped);
        }
        if *self.0.stopping.borrow() {
            return Err(fail(anyhow::anyhow!("Steam support is shutting down")));
        }
        use mygs_store_contract::steps;
        let show = |label: &str| progress.send_modify(|p| p.step = Some(label.to_owned()));
        let signs_in = !matches!(operation.as_str(), "uninstall" | "move");
        show(if signs_in {
            steps::SIGNING_IN_TO_STEAM
        } else {
            steps::PREPARING
        });
        self.initialize().await.map_err(fail)?;
        // Not connected: the helper waits for the reconnect before its first request.
        if signs_in && !self.check_connection().await {
            show(steps::WAITING_FOR_STEAM);
        } else {
            show(steps::PREPARING);
        }
        crate::session_coordinator::prepare_content_mutation(&self.0.root, &app)
            .await
            .map_err(fail)?;
        let _cloud_move = if operation == "move" {
            let directory = payload["installDir"]
                .as_str()
                .map(Path::new)
                .context("Steam Move has no source installation")
                .map_err(fail)?;
            Some(
                crate::standalone::cloud::SaveJournal::new(self.0.root.join("cloud-journal"))
                    .guard_content_move(
                        app.parse().map_err(anyhow::Error::from).map_err(fail)?,
                        directory,
                    )
                    .map_err(fail)?,
            )
        } else {
            None
        };
        // The helper drops its record before returning a successful uninstall.
        let removed_copy = if operation == "uninstall" {
            let records = crate::installation::registry(&self.0.root).map_err(fail)?;
            let current = records[app.as_str()]["installDir"].as_str();
            // The helper knows only the game: a job for a folder MyGS's copy is no longer in
            // would remove the copy it has now.
            // Two names of one folder are the same only when both can be resolved.
            let resolved = |path: &str| Path::new(path).canonicalize().ok();
            if let (Some(now), Some(asked)) = (current, payload["installDir"].as_str())
                && now != asked
                && (resolved(now).is_none() || resolved(now) != resolved(asked))
            {
                return Err(crate::contract::folder_left());
            }
            current
                .map(|path| crate::installation::installation_id(&app, Path::new(path)))
                .transpose()
                .map_err(fail)?
        } else {
            None
        };
        let (reports, mut changes) = watch::channel(json!({}));
        let reporter = tokio::spawn(async move {
            while changes.changed().await.is_ok() {
                let report = changes.borrow_and_update().clone();
                progress.send_modify(|current| *current = advance(current, &report));
            }
        });
        let result = self
            .0
            .helper
            .transfer(&operation, payload, reports.clone(), &mut stop)
            .await;
        let result = match result {
            Ok(Transfer::Paused) => return Ok(Outcome::Stopped),
            Err(_) if *stop.borrow() => return Ok(Outcome::Stopped),
            Err(error) => {
                let integrity = error
                    .downcast_ref::<crate::process::HelperFailure>()
                    .is_some_and(|f| f.code.as_deref() == Some("integrity_failed"));
                let repeated = {
                    let mut failed = self.0.integrity.lock().unwrap();
                    let repeated = failed.contains(&record.id);
                    if integrity {
                        failed.insert(record.id.clone());
                    } else {
                        failed.remove(&record.id);
                    }
                    repeated
                };
                let mut failed = crate::process::job_error(&error, integrity && repeated);
                // A reconnecting session retries when the next reconnect may start, not
                // on the job's short backoff.
                if failed.retry_after.is_none()
                    && crate::process::error_code(&error) == Some("steam_reconnecting")
                {
                    failed.retry_after = self.next_reconnect().await.and_then(|at| {
                        let wait = at.saturating_duration_since(std::time::Instant::now());
                        u32::try_from(wait.as_secs()).ok().filter(|secs| *secs > 0)
                    });
                }
                return Err(failed);
            }
            Ok(Transfer::Complete(result)) => result,
        };
        self.0.integrity.lock().unwrap().remove(&record.id);
        if let Some(id) = removed_copy {
            crate::installation::clear_removed_preference(&self.0.root, &app, &id).map_err(fail)?;
        }
        let outcome = self
            .complete(&operation, &app, result, reports, &mut stop)
            .await;
        reporter.abort();
        outcome.map_err(fail)
    }
    async fn complete(
        &self,
        operation: &str,
        app: &str,
        result: Value,
        reports: watch::Sender<Value>,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<Outcome> {
        let mut completion_message = "Completed".to_owned();
        if let Some(reported) = result["app_id"].as_str() {
            ensure!(reported == app, "Steam support returned a different game");
        }
        if operation == "repair" {
            // The helper completed Repair. Running scripts again is now warranted.
            crate::install_script::forget(&self.0.root, app);
        }
        if operation == "uninstall" {
            self.retain_installed(None, Some(app))?;
        } else if result["app_id"].is_string() {
            let game: OwnedGame = serde_json::from_value(result)?;
            self.retain_installed(Some(game.clone()), None)?;
            if matches!(operation, "install" | "update" | "repair") {
                for shared in crate::steam::required_shared_apps(&game) {
                    match self
                        .transfer_shared(&shared, &game, reports.clone(), stop)
                        .await
                    {
                        Ok(Transfer::Paused) => return Ok(Outcome::Stopped),
                        Ok(Transfer::Complete(_)) => {}
                        Err(_) if *stop.borrow() => return Ok(Outcome::Stopped),
                        Err(error) => mygs_library::log::line(
                            "steam",
                            &format!(
                                "shared app {shared} for game {app} could not be installed: {}",
                                mygs_library::log::redact(&format!("{error:#}")),
                            ),
                        ),
                    }
                }
            }
            if matches!(operation, "install" | "import")
                && game.managed
                && game.platform == "windows"
            {
                // Sign-out is refused while this job is unfinished. Verify the
                // helper's authenticated account before assigning private progress.
                let preparation: Result<()> = async {
                    let status = self.0.helper.call("status", json!({})).await?;
                    ensure!(
                        status["authenticated"] == true,
                        "Reconnect Steam before preparing this game's environment"
                    );
                    let account = status["steam_id"]
                        .as_str()
                        .context("Verified Steam account is unavailable")?;
                    let settings = self
                        .0
                        .root
                        .parent()
                        .context("Compatibility directory is unavailable")?;
                    crate::environment::prepare_managed_install(
                        &self.0.root,
                        &mygs_runners::EnvironmentStore::with_config_root(settings.into())?,
                        settings,
                        &game,
                        account,
                    )?;
                    Ok(())
                }
                .await;
                if let Err(error) = preparation {
                    // Downloaded content remains installed and verified. No implicit
                    // new environment replaces an existing selection or saved progress.
                    completion_message =
                        format!("Installed. Environment needs attention in Game options: {error}");
                }
            }
        }
        Ok(Outcome::Completed(json!({"message": completion_message})))
    }
    /// Cancel without keeping data: drop the helper's staged files, and the empty folder a
    /// new install created. Installed files and the helper's install record stay.
    fn discard_partial(&self, operation: &str, app: &str, payload: &Value) -> Result<()> {
        let Some(directory) = payload["installDir"].as_str().map(PathBuf::from) else {
            return Ok(());
        };
        ensure!(
            directory.is_absolute(),
            "Installation directory must be absolute"
        );
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.0.root.join(format!("app-{app}.lock")))?;
        let _lock = mygs_library::exclusive_lock::ExclusiveLock::try_new(lock)
            .ok()
            .context("This game's installation is in use. Retry once it stops")?;
        if operation == "move" {
            // A stopped move leaves only the helper's half copy beside the new folder.
            let Some(target) = payload["targetDir"].as_str().map(Path::new) else {
                return Ok(());
            };
            let copy = target
                .parent()
                .context("Move destination is invalid")?
                .join(format!(".mygs-move-{app}"));
            if fs::symlink_metadata(&copy).is_ok_and(|m| m.is_dir()) {
                fs::remove_dir_all(&copy)?;
            }
            return Ok(());
        }
        let staged = directory.join(".mygs-partial");
        match fs::symlink_metadata(&staged) {
            Ok(m) if m.is_dir() && !m.file_type().is_symlink() => fs::remove_dir_all(&staged)?,
            Ok(_) => bail!("Steam staging folder is not a directory"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        if operation == "install" {
            // Only an empty folder goes; anything else in it is kept.
            let _ = fs::remove_dir(&directory);
        }
        Ok(())
    }
    /// The partial downloads of games not in `busy`.
    pub fn partial_data(
        &self,
        busy: &BTreeSet<String>,
    ) -> Result<Vec<mygs_store_contract::PartialData>> {
        crate::partial::list(&self.0.root, busy)
    }
    /// Removes a game's staged files as `discard_partial` does, able to stop at any file,
    /// then lets the helper drop the record and empty folder of an install that never
    /// finished, so a new install elsewhere is not refused.
    pub async fn discard_partial_data(
        &self,
        app: &str,
        stop: &dyn mygs_library::sweep::Stop,
    ) -> Result<mygs_library::sweep::Swept> {
        if valid_app(app).is_err() || !self.active_jobs(Some(app)).is_empty() {
            return Ok(Default::default());
        }
        let mut swept = crate::partial::discard(&self.0.root, app, stop)?;
        if !swept.stopped && crate::partial::only_record(&self.0.root, app)? {
            match self
                .0
                .helper
                .call("install.forget", json!({"appId": app}))
                .await
            {
                Ok(reply) if reply["forgotten"] == true => swept.removed += 1,
                Ok(_) => {}
                // An older helper does not know the operation; the next pass asks again.
                Err(error) => mygs_library::log::line(
                    "steam",
                    &format!(
                        "MyGS Steam: pending install record of {app} was kept: {}",
                        mygs_library::log::redact(&format!("{error:#}"))
                    ),
                ),
            }
        }
        Ok(swept)
    }
    pub async fn shutdown(&self) {
        self.0.stopping.send_replace(true);
        self.0.catalogue_status.lock().await.take();
        if let Some(mut coordinator) = self.0.coordinator.lock().await.take() {
            coordinator.shutdown().await;
        }
        self.0.helper.shutdown().await;
        let tasks = std::mem::take(&mut *self.0.tasks.lock().unwrap());
        for mut task in tasks {
            if tokio::time::timeout(std::time::Duration::from_secs(5), &mut task)
                .await
                .is_err()
            {
                task.abort();
            }
        }
    }
}
/// Progress from a helper report. Within one job it never moves back, so a resumed
/// transfer that first rechecks its staged files keeps the progress it had. A zero report
/// leaves the values unset: the host counts any value above an unset one as data moving.
fn advance(current: &Progress, report: &Value) -> Progress {
    let fraction = report["progress"]
        .as_f64()
        .map(|p| (p / 100.).clamp(0., 1.))
        .filter(|f| *f > 0.);
    let rate = report["bytes_per_second"].as_f64().map(|r| r as u64);
    let message = report["message"].as_str();
    // The helper's ownership check waits out Steam's reconnect: the job keeps waiting.
    let waiting = current.step.as_deref() == Some(mygs_store_contract::steps::WAITING_FOR_STEAM)
        && message == Some("Checking game ownership");
    Progress {
        done: current
            .done
            .max(report["downloaded_bytes"].as_u64().filter(|b| *b > 0)),
        total: report["total_bytes"].as_u64().or(current.total),
        fraction: match (current.fraction, fraction) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => b.or(a),
        },
        eta_seconds: rate.and(report["eta_seconds"].as_f64().map(|e| e as u64)),
        bytes_per_second: rate,
        step: if waiting {
            current.step.clone()
        } else {
            message.and_then(step).map(str::to_owned)
        },
    }
}
/// The plain step for a helper message (`process::safe_progress` allows only these); `None`
/// for a message about moving data, which keeps the current step until bytes move.
fn step(message: &str) -> Option<&'static str> {
    use mygs_store_contract::steps;
    match message {
        "Checking game ownership" | "Fetching game metadata" | "Fetching depot manifests" => {
            Some(steps::PREPARING)
        }
        "Checking storage and existing files" | "Verifying files" => Some(steps::CHECKING_FILES),
        "Publishing installation" => Some(steps::FINISHING),
        _ => None,
    }
}
/// A registry record in the shape of the old `steam.downloads` list.
pub fn download_job(record: &JobRecord) -> DownloadJob {
    let app = record.payload["appId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let running = record.phase == JobPhase::Running;
    let completed = record.phase == JobPhase::Completed;
    DownloadJob {
        id: record.id.clone(),
        app_name: record.title.clone().unwrap_or_else(|| app.clone()),
        app_id: app,
        source: "steam".into(),
        kind: record.payload["operation"]
            .as_str()
            .unwrap_or("install")
            .into(),
        state: mygs_downloads::legacy_state(&record.phase).into(),
        progress: if completed {
            Some(100.)
        } else {
            record.progress.fraction.map(|f| f * 100.)
        },
        message: Some(
            record.payload["outcome"]["message"]
                .as_str()
                .filter(|_| completed)
                .unwrap_or(&record.status)
                .to_owned(),
        ),
        downloaded_bytes: if completed {
            record.progress.total.or(record.progress.done)
        } else {
            record.progress.done
        },
        total_bytes: record.progress.total,
        bytes_per_second: record
            .progress
            .bytes_per_second
            .filter(|_| running)
            .map(|r| r as f64),
        eta_seconds: record
            .progress
            .eta_seconds
            .filter(|_| running)
            .map(|e| e as f64),
    }
}
#[cfg(test)]
mod status_routing_tests {
    use super::*;
    use crate::policy::{Backend, Preference};
    #[test]
    fn helper_messages_become_plain_steps_until_bytes_move() {
        let at = |message: &str| advance(&Progress::default(), &json!({"message": message})).step;
        assert_eq!(at("Checking game ownership").as_deref(), Some("Preparing"));
        assert_eq!(at("Fetching depot manifests").as_deref(), Some("Preparing"));
        assert_eq!(
            at("Checking storage and existing files").as_deref(),
            Some("Checking files")
        );
        assert_eq!(at("Publishing installation").as_deref(), Some("Finishing"));
        assert_eq!(at("Downloading game files"), None);
        for step in [at("Checking game ownership"), at("Verifying files")] {
            assert!(mygs_store_contract::steps::known(&step.unwrap()).is_some());
        }
        // A zero report is not data moving: the host keeps the step until bytes move.
        let start = json!({"message": "Checking storage and existing files", "progress": 0,
            "downloaded_bytes": 0, "total_bytes": 4096});
        let checking = advance(&Progress::default(), &start);
        assert_eq!((checking.done, checking.fraction), (None, None));
        assert_eq!(checking.total, Some(4096));
        let moved = advance(
            &checking,
            &json!({"progress": 25, "downloaded_bytes": 1024}),
        );
        assert_eq!((moved.done, moved.fraction), (Some(1024), Some(0.25)));
        // A resumed job keeps what it had when the helper rechecks from zero.
        assert_eq!(advance(&moved, &start).done, Some(1024));
        // While Steam reconnects, the ownership check (which waits for it) stays waiting.
        let waiting = Progress {
            step: Some("Waiting for Steam".into()),
            ..Progress::default()
        };
        let owns = json!({"message": "Checking game ownership", "progress": 0});
        assert_eq!(
            advance(&waiting, &owns).step.as_deref(),
            Some("Waiting for Steam")
        );
        let metadata = json!({"message": "Fetching game metadata", "progress": 0});
        assert_eq!(
            advance(&waiting, &metadata).step.as_deref(),
            Some("Preparing")
        );
    }
    #[test]
    fn a_check_error_is_plain_and_only_for_failures_retrying_will_not_fix() {
        let older = anyhow::anyhow!("Unsupported Steam operation").context(crate::OLDER_HELPER);
        assert_eq!(
            check_error(&older).as_deref(),
            Some("Steam support needs updating. Reinstall MyGS.")
        );
        assert_eq!(
            check_error(&anyhow::anyhow!("Steam support is shutting down")),
            None
        );
        assert_eq!(
            check_error(&anyhow::anyhow!(
                "Steam support is unavailable. Reinstall MyGS"
            ))
            .as_deref(),
            Some("Steam support is unavailable. Reinstall MyGS.")
        );
        assert_eq!(
            check_error(&anyhow::anyhow!(
                "Could not open /home/owner/.config/mygs/steam"
            ))
            .as_deref(),
            Some("Steam account check failed. Restart MyGS.")
        );
    }
    #[test]
    fn idle_status_uses_route_facts_but_an_active_backend_is_authoritative() {
        let facts = status_facts(Preference::Auto, true, false, true);
        assert_eq!(status_backend(None, &facts), Some(Backend::Standalone));
        assert_eq!(
            status_backend(Some(Backend::Hybrid), &facts),
            Some(Backend::Hybrid)
        );
        // Signed out beside a running Steam app: a MyGS copy asks to sign in.
        let official = status_facts(Preference::Auto, false, true, true);
        assert_eq!(status_backend(None, &official), None);
        assert_eq!(
            status_backend(Some(Backend::Standalone), &official),
            Some(Backend::Standalone)
        );
        assert_eq!(
            status_backend(None, &status_facts(Preference::Auto, false, false, false)),
            None
        );
    }
}
