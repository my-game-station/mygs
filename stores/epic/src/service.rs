use crate::contract::{installation_not_ready, not_installed};
use crate::{
    credentials::{self, Accounts, EpicVault},
    files::{private_dir, read_json, read_json_limited, write_json},
    process::{self, ProcessRequest},
    types::*,
};
use anyhow::{Context, Result, bail, ensure};
use mygs_downloads::{
    JobError, JobKind, JobPhase, JobRecord, JobSink, Outcome, Progress, Scheduler,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Mutex, mpsc, watch};

#[path = "service_jobs.rs"]
mod jobs;
#[path = "service_launch.rs"]
mod launch;
#[path = "service_library.rs"]
mod library;
#[path = "service_partial.rs"]
mod partial;
#[path = "service_requests.rs"]
mod requests;
pub use jobs::*;
use library::*;
pub(crate) use requests::pasted_code;

const SETUP_URL: &str = "https://github.com/derrod/legendary#installation";
const LOGIN_URL: &str = "https://legendary.gl/epiclogin";
// The store contract code signin-required depends on this text (contract.rs `classify`).
const SIGNED_OUT: &str = "Connect Epic Games in Accounts first";
static NEXT_JOB: AtomicU64 = AtomicU64::new(0);

struct Inner {
    root: PathBuf,
    legendary: PathBuf,
    bundled: bool,
    initialized: Mutex<bool>,
    /// The host job registry; downloads run as its jobs.
    jobs: OnceLock<Arc<dyn JobSink>>,
    account_operation: Mutex<()>,
    config_operation: Mutex<()>,
    /// The token in the Secret Service and Legendary's private run directories.
    accounts: Accounts,
    scheduler: OnceLock<Arc<Scheduler>>,
    stopping: AtomicBool,
    /// All cloud steps before a game starts together.
    cloud_limit: Duration,
}

/// A clone shares its queue, cancellation handles and configuration locks.
#[derive(Clone)]
pub struct EpicService(Arc<Inner>, Option<watch::Receiver<bool>>);

pub fn default_root() -> Result<PathBuf> {
    Ok(mygs_library::home::get()
        .config
        .as_deref()
        .context("The host home directory is unavailable")?
        .join("mygs/epic"))
}

pub fn discover_cached_library(root: &Path) -> Result<EpicLibrary> {
    Ok(read_json(&root.join("library.json"))?.unwrap_or_default())
}

/// Shared with game guards; transfer publication keeps an exclusive descriptor.
pub fn read_installation(
    root: &Path,
    app: &str,
) -> Result<mygs_library::content_lease::ContentLease> {
    valid_app(app)?;
    mygs_library::content_lease::ContentLease::read(
        &root.join("transfers").join(app).join("operation.lock"),
    )
}
pub fn validate_installation(root: &Path, app: &str, directory: &Path) -> Result<()> {
    valid_app(app)?;
    ensure!(
        crate::uninstall::UninstallPlan::load(&root.join("transfers").join(app), app)?.is_none(),
        // The store contract code busy depends on this text (contract.rs `classify`).
        "Finish the pending uninstall in Downloads before playing this game"
    );
    let game = discover_cached_library(root)?
        .games
        .into_iter()
        .find(|game| game.app_name == app)
        // The store contract code installation-changed depends on this text (contract.rs `classify`).
        .context("Epic installation is not registered")?;
    if !game.installed {
        return Err(not_installed().into());
    }
    if !directory.is_dir() {
        return Err(installation_not_ready().into());
    }
    ensure!(
        game.install_path
            .as_deref()
            .is_some_and(|path| path.canonicalize().ok() == directory.canonicalize().ok()),
        // The store contract code installation-changed depends on this text (contract.rs `classify`).
        "Epic installation changed. Refresh the library before playing"
    );
    Ok(())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn field<'a>(value: &'a Value, snake: &str, camel: &str) -> Option<&'a Value> {
    value.get(snake).or_else(|| value.get(camel))
}

fn app_name(value: &Value) -> Result<String> {
    let name = field(value, "app_name", "appName")
        .and_then(Value::as_str)
        .context("Select an Epic game")?;
    valid_app(name)?;
    Ok(name.to_owned())
}

pub(crate) fn valid_app(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name != "."
            && name != ".."
            && name.len() <= 256
            && !name.starts_with('-')
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
        // The store contract code game-unknown depends on this text (contract.rs `classify`).
        "Invalid Epic app name"
    );
    Ok(())
}

fn absolute(path: &Path, label: &str) -> Result<()> {
    ensure!(
        path.is_absolute() && !path.as_os_str().as_encoded_bytes().contains(&0),
        "{label} must be an absolute path"
    );
    Ok(())
}

/// The family of a runner choice: a Proton by its folders (no path is Automatic, one
/// no family claims is unknown), a Wine by its name.
fn runner_family(kind: RunnerKind, path: Option<&Path>) -> String {
    let name = path
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    match kind {
        RunnerKind::Proton => path
            .map_or(Some(mygs_runners::automatic_family()), |_| {
                mygs_runners::family_for_folder(&name)
            })
            .map_or("proton", |family| family.id.as_str())
            .into(),
        RunnerKind::Wine
            if name.to_ascii_lowercase().contains("wine-ge")
                || name.to_ascii_lowercase().contains("wine-lutris-ge") =>
        {
            "wine-ge".into()
        }
        _ => "wine".into(),
    }
}
fn chosen_runtime(kind: RunnerKind, path: Option<PathBuf>) -> mygs_runners::CompatibilityConfig {
    mygs_runners::CompatibilityConfig {
        default_runner: kind,
        family: runner_family(kind, path.as_deref()),
        version: path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|| "latest".into()),
        custom_runner_paths: path.into_iter().collect(),
        ..Default::default()
    }
}
impl EpicService {
    pub fn new(root: PathBuf, legendary: PathBuf) -> Self {
        Self::configured(root, legendary, false)
    }

    /// The app owns this helper; stale manual configuration must not replace it.
    pub fn with_bundled_helper(root: PathBuf, legendary: PathBuf) -> Self {
        Self::configured(root, legendary, true)
    }

    fn configured(root: PathBuf, legendary: PathBuf, bundled: bool) -> Self {
        let inner = Inner {
            accounts: Accounts::new(
                root.clone(),
                // On the state's filesystem, so Legendary's lock files can be hard links.
                root.join("runs"),
                Arc::new(credentials::SecretService),
            ),
            root,
            legendary,
            bundled,
            initialized: Mutex::new(false),
            jobs: OnceLock::new(),
            account_operation: Mutex::new(()),
            config_operation: Mutex::new(()),
            scheduler: OnceLock::new(),
            stopping: AtomicBool::new(false),
            cloud_limit: Duration::from_secs(300),
        };
        Self(Arc::new(inner), None)
    }

    /// The same service, whose cloud save runs end, as a cancelled download does, once
    /// `stop` turns true.
    pub fn ended_by(&self, stop: watch::Receiver<bool>) -> Self {
        Self(self.0.clone(), Some(stop))
    }
    pub(crate) fn stop(&self) -> Option<watch::Receiver<bool>> {
        self.1.clone()
    }
    /// The `stop` of `ended_by` is true.
    pub(crate) fn stopped(&self) -> bool {
        self.1.as_ref().is_some_and(|stop| *stop.borrow())
    }

    /// Another vault and run directory root (tests); before the service is shared.
    pub fn with_accounts(mut self, vault: Arc<dyn EpicVault>, runtime: PathBuf) -> Self {
        let inner = Arc::get_mut(&mut self.0).expect("Configure Epic accounts before sharing");
        inner.accounts = Accounts::new(inner.root.clone(), runtime, vault);
        self
    }

    /// Another limit for the cloud steps before play (tests); before the service is shared.
    pub fn with_cloud_limit(mut self, limit: Duration) -> Self {
        let inner = Arc::get_mut(&mut self.0).expect("Configure Epic before sharing");
        inner.cloud_limit = limit;
        self
    }
    pub(crate) fn cloud_limit(&self) -> Duration {
        self.0.cloud_limit
    }

    pub fn from_home() -> Result<Self> {
        Self::for_root(default_root()?)
    }

    pub fn for_root(root: PathBuf) -> Result<Self> {
        private_dir(&root)?;
        if let Some(helper) = std::env::var_os("MYGS_LEGENDARY_BINARY") {
            let helper = PathBuf::from(helper);
            absolute(&helper, "Packaged Epic support")?;
            return Ok(Self::with_bundled_helper(root, helper));
        }
        if let Ok(executable) = std::env::current_exe()
            && let Some(directory) = executable.parent()
        {
            let helper = directory.join("legendary");
            if process::is_executable(&helper) {
                return Ok(Self::with_bundled_helper(root, helper));
            }
        }
        Ok(Self::new(root, PathBuf::from("legendary")))
    }

    pub fn root(&self) -> &Path {
        &self.0.root
    }

    pub(crate) fn accounts(&self) -> &Accounts {
        &self.0.accounts
    }

    fn private_config(&self) -> Result<EpicConfig> {
        let mut config: EpicConfig =
            read_json(&self.0.root.join("config.json"))?.unwrap_or_default();
        if self.0.bundled {
            config.legendary_executable = None;
        }
        Ok(config)
    }
    fn config(&self) -> Result<EpicConfig> {
        let mut config = self.private_config()?;
        let shared = mygs_runners::CompatibilityConfig::load(self.shared_root())?;
        config.default_runner = shared.default_runner;
        config.custom_runner_paths = shared.custom_runner_paths;
        config.umu_executable = shared.umu_executable;
        Ok(config)
    }

    fn provider_references(
        &self,
        config: &EpicConfig,
        _settings: &BTreeMap<String, Value>,
    ) -> Result<mygs_runners::ProviderToolReferences> {
        let mut paths = vec![];
        if !self.0.bundled {
            paths.extend(config.legendary_executable.iter().cloned());
        }
        paths.sort();
        paths.dedup();
        Ok(mygs_runners::ProviderToolReferences {
            paths,
            configurations: vec![],
        })
    }
    fn publish_references<T>(
        &self,
        config: &EpicConfig,
        settings: &BTreeMap<String, Value>,
        persist: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        mygs_runners::RuntimeManager::from_home()?.save_provider_references(
            self.shared_root(),
            "epicgames",
            &self.provider_references(config, settings)?,
            persist,
        )
    }
    pub(crate) fn helper(&self) -> Result<PathBuf> {
        if self.0.bundled {
            return process::executable(&self.0.legendary)
                // The store contract code environment-required depends on this text (contract.rs `classify`).
                .map_err(|_| anyhow::anyhow!("Epic Games support is unavailable. Reinstall MyGS"));
        }
        let config = self.private_config()?;
        if let Some(selected) = config.legendary_executable.as_deref() {
            return process::executable(selected);
        }
        if self.0.legendary == Path::new("legendary")
            && let Some(managed) = runtimes_root()
                .map(|p| p.join("legendary/legendary"))
                .filter(|p| process::is_executable(p))
        {
            return Ok(managed);
        }
        process::executable(&self.0.legendary)
    }

    /// Uses the same host root as the other store adapters.
    pub fn scheduler(&self) -> Result<Arc<Scheduler>> {
        if let Some(queue) = self.0.scheduler.get() {
            return Ok(queue.clone());
        }
        let queue = Scheduler::for_root(self.shared_root().to_path_buf())?;
        let _ = self.0.scheduler.set(queue);
        Ok(self.0.scheduler.get().unwrap().clone())
    }

    fn prepare(&self) -> Result<()> {
        private_dir(&self.0.root)?;
        private_dir(&self.0.root.join("legendary"))
    }

    async fn initialize(&self) -> Result<()> {
        self.prepare()?;
        let mut initialized = self.0.initialized.lock().await;
        if *initialized {
            return Ok(());
        }
        let settings: BTreeMap<String, Value> =
            read_json(&self.0.root.join("settings.json"))?.unwrap_or_default();
        self.publish_references(&self.private_config()?, &settings, || Ok(()))?;
        // The host syncs the owned library every 15 minutes and after sign-in
        // (`stores::account_loop`); each sync queues automatic updates when they are on.
        *initialized = true;
        Ok(())
    }

    async fn command(
        &self,
        args: Vec<String>,
        stdin: Option<&str>,
        capture_json: bool,
    ) -> Result<Vec<u8>> {
        self.command_within(args, stdin, capture_json, Duration::from_secs(90))
            .await
    }

    pub(crate) async fn command_within(
        &self,
        args: Vec<String>,
        stdin: Option<&str>,
        capture_json: bool,
        timeout: Duration,
    ) -> Result<Vec<u8>> {
        let helper = self.helper()?;
        self.legendary(ProcessRequest {
            executable: &helper,
            config_dir: &self.0.root.join("legendary"),
            run_dir: None,
            args: &args,
            stdin,
            timeout,
            cancel: self.stop(),
            progress: None,
            capture_json,
        })
        .await
    }

    /// Every Legendary run that needs the account gets a private run directory with the
    /// account's `user.json`; a token that would refresh is refreshed first, one run at a
    /// time, and the token a run leaves is kept when newer.
    pub(crate) async fn legendary(&self, request: ProcessRequest<'_>) -> Result<Vec<u8>> {
        let needs_account = !matches!(
            request.args.first().map(String::as_str),
            Some("list-installed" | "uninstall")
        ) && !request.args.iter().any(|arg| arg == "--offline");
        let accounts = &self.0.accounts;
        let Some(mut user) = (if needs_account {
            accounts.session().await?
        } else {
            None
        }) else {
            if request.args.iter().any(|arg| arg == "--offline")
                && let Ok(Some(user)) = accounts.session().await
            {
                // An offline launch still names the player (`-epicuserid`); Legendary reads
                // only the account id and name, so no token goes into this run.
                let identity = serde_json::json!({
                    "account_id": user.get("account_id"),
                    "displayName": user.get("displayName"),
                });
                let run = accounts.run_config(request.config_dir, Some(&identity))?;
                return process::run(ProcessRequest {
                    run_dir: Some(run.path()),
                    ..request
                })
                .await;
            }
            return process::run(request).await;
        };
        user = match self
            .refreshed(
                user,
                request.executable,
                request.config_dir,
                // A stop waits for one that runs: Epic may have replaced the token already.
                request.cancel.clone().filter(|_| self.1.is_none()),
            )
            .await
        {
            Ok(user) => user,
            // A launch reports a failed refresh as its own launch class, so no connection
            // still plays offline and a refused session asks for sign-in.
            Err(error) if request.args.first().is_some_and(|arg| arg == "launch") => {
                return Err(process::launch_class(&error).map_or(error, Into::into));
            }
            Err(error) => return Err(error),
        };
        let run = accounts.run_config(request.config_dir, Some(&user))?;
        if request.args.first().is_some_and(|arg| arg == "sync-saves") {
            run.own_installed_list(request.config_dir)?;
        }
        let result = process::run(ProcessRequest {
            run_dir: Some(run.path()),
            ..request
        })
        .await;
        self.settle(&run, result).await
    }

    /// The session after the refresh Legendary would do in its next run, one at a time.
    async fn refreshed(
        &self,
        mut user: Value,
        executable: &Path,
        config_dir: &Path,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<Value> {
        let accounts = &self.0.accounts;
        if credentials::would_refresh(&user) {
            let _refresh = accounts.refresh.lock().await;
            user = accounts.session().await?.context(SIGNED_OUT)?;
            if credentials::would_refresh(&user) {
                ensure!(!self.stopped(), "Epic operation cancelled");
                let run = accounts.run_config(config_dir, Some(&user))?;
                let result = process::run(ProcessRequest {
                    executable,
                    config_dir,
                    run_dir: Some(run.path()),
                    args: &["status".into(), "--json".into()],
                    stdin: None,
                    timeout: Duration::from_secs(90),
                    cancel,
                    progress: None,
                    capture_json: false,
                })
                .await;
                self.settle(&run, result).await?;
                user = accounts.session().await?.context(SIGNED_OUT)?;
            }
        }
        Ok(user)
    }

    /// Renews a session that would refresh soon, ahead of the next run that needs it.
    /// A session that is not due makes no Legendary run; a refused one is marked expired.
    pub async fn renew_session(&self) -> Result<()> {
        let accounts = &self.0.accounts;
        // From the metadata, not `state()`: a keyring that was locked once must be read
        // again here, or `keyring_locked` never clears.
        if accounts.metadata()?.is_some_and(|meta| !meta.expired)
            && let Some(user) = accounts.session().await?
        {
            let helper = self.helper()?;
            self.refreshed(user, &helper, &self.0.root.join("legendary"), None)
                .await?;
        }
        Ok(())
    }

    /// After a run with the account: keep the token Legendary left, and note an expired
    /// account when Epic refused the session (Legendary then drops `user.json`).
    async fn settle(
        &self,
        run: &credentials::RunConfig,
        result: Result<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        let kept = self.0.accounts.finish(run).await;
        if matches!(kept, Ok(false)) || result.as_ref().is_err_and(process::session_rejected) {
            self.0.accounts.mark_expired()?;
        }
        let bytes = result?;
        kept?;
        Ok(bytes)
    }

    /// Installed games stay listed whichever Epic account owns them. With a fresh catalog of
    /// the signed-in account, a game outside it names the account that installed it.
    fn adopt_installed(&self, library: &mut EpicLibrary, installed: &Value) -> Result<()> {
        let path = self.0.root.join("owners.json");
        let mut owners: BTreeMap<String, String> = read_json(&path)?.unwrap_or_default();
        let current = self
            .0
            .accounts
            .metadata()?
            .and_then(|a| a.display_name)
            .unwrap_or_else(|| "this Epic account".into());
        for game in &mut library.games {
            game.owner = None;
            if game.installed {
                owners.insert(game.app_name.clone(), current.clone());
            }
        }
        for row in installed.as_array().into_iter().flatten() {
            let Some(app) = text(row, "app_name").filter(|app| valid_app(app).is_ok()) else {
                continue;
            };
            if library.games.iter().any(|g| g.app_name == app) {
                continue;
            }
            let catalog_id = crate::cloud::catalog_id(&self.0.root, &app);
            let mut game = EpicGame {
                title: text(row, "title").unwrap_or_else(|| app.clone()),
                owner: Some(
                    owners
                        .get(&app)
                        .cloned()
                        .unwrap_or_else(|| "another Epic account".into()),
                ),
                app_name: app,
                installed: true,
                install_path: None,
                executable: None,
                version: None,
                available_version: None,
                platform: "Windows".into(),
                install_size: 0,
                cover_url: None,
                description: None,
                can_run_offline: false,
                platforms: Vec::new(),
                update_size: None,
                cloud_saves: false,
                catalog_id,
            };
            apply_installed(std::slice::from_mut(&mut game), installed)?;
            library.games.push(game);
        }
        library.games.sort_by_cached_key(|g| g.title.to_lowercase());
        write_json(&path, &owners)
    }

    /// On an account change only the installed games stay, each naming its owner.
    fn keep_installed_only(&self) -> Result<()> {
        let owners: BTreeMap<String, String> =
            read_json(&self.0.root.join("owners.json"))?.unwrap_or_default();
        let current = self.0.accounts.metadata()?.and_then(|a| a.display_name);
        let mut library = discover_cached_library(&self.0.root)?;
        library.games.retain(|g| g.installed);
        for game in &mut library.games {
            if game.owner.is_none() {
                game.owner = owners
                    .get(&game.app_name)
                    .cloned()
                    .or_else(|| current.clone())
                    .or_else(|| Some("another Epic account".into()));
            }
        }
        library.synced_at = None;
        write_json(&self.0.root.join("library.json"), &library)
    }

    /// At host start: a token file left by a crash moves into the vault.
    pub async fn keep_leftover_tokens(&self) -> Result<()> {
        self.0.accounts.keep_leftovers().await
    }

    async fn json_command(&self, args: &[&str]) -> Result<Value> {
        let bytes = self
            .command(args.iter().map(|s| (*s).to_owned()).collect(), None, true)
            .await?;
        serde_json::from_slice(&bytes).map_err(|_| {
            anyhow::anyhow!("Epic Games returned an unsupported response. Update MyGS and retry")
        })
    }

    fn status(&self) -> Result<Value> {
        let helper = self.helper();
        let (account, state) = self.0.accounts.state()?;
        let authenticated = account.as_ref().is_some_and(|a| !a.expired);
        let display_name = account.and_then(|a| a.display_name);
        Ok(json!({
            "available": helper.is_ok(), "authenticated": authenticated, "display_name": display_name,
            "state": state,
            "helper_path": helper.as_ref().ok(), "setup_url": SETUP_URL,
            "error": helper.err().map(|e| e.to_string()),
        }))
    }
}

fn home() -> Result<PathBuf> {
    mygs_library::home::get()
        .home
        .clone()
        .context("The host home directory is unavailable")
}

fn runtimes_root() -> Option<PathBuf> {
    mygs_library::home::get()
        .data
        .as_ref()
        .map(|p| mygs_library::layout::data(p).join("runtimes"))
}

fn steam_client_path() -> Option<PathBuf> {
    let home = home().ok()?;
    [
        home.join(".steam/steam"),
        home.join(".local/share/Steam"),
        home.join(".var/app/com.valvesoftware.Steam/data/Steam"),
    ]
    .into_iter()
    .find(|path| path.is_dir())
}

#[cfg(test)]
fn managed_runtime_executables_in(root: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut runtimes = Vec::new();
    for entry in entries.take(256).flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_dir() || meta.file_type().is_symlink() {
            continue;
        }
        let Ok(Some(manifest)) = read_json_limited::<Value>(&path.join("mygs-runtime.json"), 16384)
        else {
            continue;
        };
        let Some(kind) = manifest["kind"]
            .as_str()
            .filter(|kind| matches!(*kind, "wine" | "proton" | "umu"))
        else {
            continue;
        };
        let Some(binary) = manifest["executable"].as_str().map(PathBuf::from) else {
            continue;
        };
        let (Ok(canonical_root), Ok(canonical_binary)) =
            (path.canonicalize(), binary.canonicalize())
        else {
            continue;
        };
        if canonical_binary.starts_with(&canonical_root) && process::is_executable(&binary) {
            runtimes.push((
                meta.modified().unwrap_or(UNIX_EPOCH),
                kind.to_owned(),
                binary,
            ));
        }
    }
    // Prefer the runtime the user installed most recently, independent of
    // directory iteration order or version naming conventions.
    runtimes.sort_by(|a, b| b.0.cmp(&a.0).then(a.2.cmp(&b.2)));
    runtimes
        .into_iter()
        .map(|(_, kind, binary)| (kind, binary))
        .collect()
}

fn validate_settings(settings: &RuntimeSettings) -> Result<()> {
    if let Some(path) = &settings.runner_path {
        absolute(path, "Runtime executable")?;
        process::executable(path)?;
        ensure!(
            settings.runner != RunnerKind::Wine
                || path.file_name().is_none_or(|name| name != "proton"),
            "Select the Proton runtime type for a Proton executable"
        );
        ensure!(
            settings.runner != RunnerKind::Proton
                || path
                    .file_name()
                    .is_none_or(|name| name != "wine" && name != "wine64"),
            "Select the Wine runtime type for a Wine executable"
        );
    }
    if let Some(path) = &settings.prefix {
        absolute(path, "Runtime prefix")?;
    }
    if let Some(path) = &settings.steam_client_path {
        absolute(path, "Steam client directory")?;
    }
    ensure!(
        settings.extra_args.len() <= 256
            && settings
                .extra_args
                .iter()
                .all(|s| s.len() <= 8192 && !s.contains('\0')),
        "Invalid game launch arguments"
    );
    if let Some(language) = &settings.language {
        ensure!(
            !language.is_empty()
                && language.len() <= 32
                && language
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)),
            "Invalid game language"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[tokio::test]
    async fn launch_never_initializes_jobs_or_scheduler_even_when_state_is_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("epic");
        private_dir(&root).unwrap();
        let game = root.join("game");
        private_dir(&game).unwrap();
        let library = merge_library(
            &json!([{"app_name":"fixture","app_title":"Fixture"}]),
            &json!([{"app_name":"fixture","install_path":game,"executable":"game","platform":"Linux"}]),
        ).unwrap();
        write_json(&root.join("library.json"), &library).unwrap();
        fs::write(root.join("jobs.json"), "must not be parsed").unwrap();
        private_dir(&dir.path().join("downloads")).unwrap();
        fs::write(
            dir.path().join("downloads/state.json"),
            "must not be parsed",
        )
        .unwrap();
        let script = dir.path().join("legendary");
        let output = json!({"game_directory":game,"game_executable":"game","launch_command":[],"game_parameters":[],"user_parameters":[],"egl_parameters":[]});
        fs::write(
            &script,
            format!("#!/bin/sh\ncat <<'JSON'\n{output}\nJSON\n"),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let service = EpicService::new(root, script);
        service.launch_recipe("fixture").await.unwrap();
        assert!(!*service.0.initialized.lock().await);
        assert!(service.0.scheduler.get().is_none());
        assert!(!dir.path().join("tool-references/epicgames.json").exists());
    }

    async fn signed_in(
        dir: &Path,
        script: &str,
        expires: &str,
    ) -> (EpicService, Arc<credentials::tests::Memory>) {
        let root = dir.join("epic");
        private_dir(&root.join("legendary")).unwrap();
        let legendary = dir.join("legendary");
        fs::write(&legendary, script).unwrap();
        fs::set_permissions(&legendary, fs::Permissions::from_mode(0o700)).unwrap();
        let vault = Arc::new(credentials::tests::Memory::default());
        let service =
            EpicService::new(root, legendary).with_accounts(vault.clone(), dir.join("runs"));
        let user = json!({"account_id":"acct","displayName":"Player","refresh_token":"t","access_token":"a","expires_at":expires});
        service.0.accounts.keep(&user).await.unwrap();
        (service, vault)
    }

    #[tokio::test]
    async fn a_launch_whose_refresh_fails_keeps_its_launch_class() {
        for (tail, class) in [
            (
                "[Core] ERROR: HTTP request for login failed: ConnectionError('x')",
                EpicLaunchError::Network,
            ),
            (
                "InvalidCredentialsError: errors.com.epicgames.account.oauth.invalid_grant",
                EpicLaunchError::SessionRequired,
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (service, _) = signed_in(
                dir.path(),
                &format!("#!/bin/sh\necho \"{tail}\" >&2\nexit 1\n"),
                "2000-01-01T00:00:00.000Z",
            )
            .await;
            let error = service
                .command(vec!["launch".into(), "fixture".into()], None, true)
                .await
                .unwrap_err();
            assert_eq!(error.downcast_ref::<EpicLaunchError>(), Some(&class));
            // Another run keeps its plain failure.
            let error = service
                .command(vec!["list".into()], None, true)
                .await
                .unwrap_err();
            assert!(error.downcast_ref::<EpicLaunchError>().is_none());
        }
    }

    #[tokio::test]
    async fn the_renewal_reads_the_keyring_again_after_a_locked_read() {
        let dir = tempfile::tempdir().unwrap();
        let (service, vault) = signed_in(
            dir.path(),
            "#!/bin/sh\nexit 1\n",
            "2999-01-01T00:00:00.000Z",
        )
        .await;
        vault
            .locked
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(service.renew_session().await.is_err());
        assert_eq!(service.0.accounts.state().unwrap().1, "keyring_locked");
        vault
            .locked
            .store(false, std::sync::atomic::Ordering::SeqCst);
        service.renew_session().await.unwrap();
        assert_eq!(service.0.accounts.state().unwrap().1, "signed_in");
    }

    #[test]
    fn games_keep_their_catalog_id_and_old_caches_still_load() {
        let catalog = "0123456789abcdef0123456789abcdef";
        let library = merge_library(
            &json!([
                {"app_name":"fixture","app_title":"Fixture","metadata":{"id":catalog,"namespace":"ns"}},
                {"app_name":"odd","app_title":"Odd","metadata":{"id":"Not-Hex"}},
            ]),
            &json!([]),
        )
        .unwrap();
        let ids =
            |app: &str| crate::game_ids(library.games.iter().find(|g| g.app_name == app).unwrap());
        assert_eq!(
            ids("fixture"),
            [mygs_store_contract::Identity {
                scheme: "epic-catalog".into(),
                value: catalog.into()
            }]
        );
        assert!(ids("odd").is_empty(), "a malformed id is not sent");

        // A cache written before the catalog id was kept.
        let old: EpicLibrary = serde_json::from_value(json!({"games":[{
            "app_name":"fixture","title":"Fixture","installed":false,"install_path":null,
            "executable":null,"version":null,"available_version":null,"platform":"Windows",
            "install_size":0,"cover_url":null,"description":null,"can_run_offline":false
        }],"synced_at":1}))
        .unwrap();
        assert_eq!(old.games[0].catalog_id, None);
        assert!(crate::game_ids(&old.games[0]).is_empty());
    }

    #[test]
    fn managed_manifest_discovery_supports_nested_umu_and_rejects_escape() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("runtimes");
        let entry = root.join("umu-1.4.4");
        let binary = entry.join("umu/umu-run");
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::write(&binary, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(
            entry.join("mygs-runtime.json"),
            serde_json::to_vec(&json!({"kind":"umu","executable":binary})).unwrap(),
        )
        .unwrap();
        let found = managed_runtime_executables_in(&root);
        assert_eq!(found, vec![("umu".into(), binary)]);
        let outside = dir.path().join("outside");
        fs::write(&outside, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o700)).unwrap();
        let escape = root.join("proton-escape");
        fs::create_dir(&escape).unwrap();
        let link = escape.join("proton");
        std::os::unix::fs::symlink(outside, &link).unwrap();
        fs::write(
            escape.join("mygs-runtime.json"),
            serde_json::to_vec(&json!({"kind":"proton","executable":link})).unwrap(),
        )
        .unwrap();
        assert_eq!(managed_runtime_executables_in(&root), found);
    }
}
