//! The official client is an independent dependency, never an owned game child.
use crate::session_monitor::ClientSignInState;
use anyhow::{Context, Result, bail};
use std::{
    collections::BTreeMap, os::unix::fs::MetadataExt, path::Path, process::Stdio, time::Duration,
};
use tokio::process::Command;
fn running_in(root: &Path, uid: u32) -> bool {
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .bytes()
                .all(|b| b.is_ascii_digit())
                && entry.metadata().is_ok_and(|m| m.uid() == uid)
                && std::fs::read_link(entry.path().join("exe"))
                    .is_ok_and(|exe| exe.file_name().is_some_and(|name| name == "steam"))
        })
}
pub fn running() -> bool {
    // A pinned test never sees the owner's client, so it never waits on or hands it work.
    if mygs_library::home::pinned() {
        return false;
    }
    running_in(Path::new("/proc"), unsafe { libc::geteuid() })
}
/// Steam-installed Windows games run standalone in Steam's prefix with Steam's selected
/// Proton; without that tool installed they route to the Steam client.
pub fn steam_tool_fact(
    location: Option<&crate::progress::Location>,
    install: &crate::progress::Install,
) -> crate::policy::ToolFact {
    let Some(location) = location else {
        // Only a game in a shared environment has no location.
        return crate::policy::ToolFact::MygsEnvironment;
    };
    use crate::policy::ToolFact;
    use crate::progress::Location;
    use std::os::unix::fs::PermissionsExt;
    match location {
        Location::Home(_) => ToolFact::NotWindows,
        Location::MygsEnvironment { .. } => ToolFact::MygsEnvironment,
        Location::SteamPrefix { .. }
            if install.tool.as_deref().is_some_and(|tool| {
                tool.file_name().is_some_and(|name| name == "proton")
                    && tool
                        .metadata()
                        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            }) =>
        {
            ToolFact::SteamToolReady
        }
        Location::SteamPrefix { .. } => ToolFact::SteamToolMissing,
    }
}
/// Read-only routing facts, gathered once before preparation. Saved metadata is a
/// session candidate; the standalone prepare path still verifies its credential.
pub fn route_facts(
    root: &Path,
    app: &str,
    game_id: &str,
    install: &crate::progress::Install,
    records: &dyn crate::progress::ProgressLocations,
) -> Result<crate::policy::RouteFacts> {
    use crate::policy::{Official, Session};
    crate::valid_app(app)?;
    let core_steam_clients = crate::standalone::RuntimeConfig::from_env()
        .map(|config| crate::standalone::package::steam_client_versions(&config.root))
        .unwrap_or_default();
    let (evidence, blocked_by_game) =
        crate::capabilities::route_evidence(root, app, &core_steam_clients);
    let session = if crate::credentials::read_metadata(root)
        .ok()
        .flatten()
        .is_none()
    {
        Session::Missing
    } else if crate::core_auth_budget::session_rejected(root) {
        Session::Rejected
    } else {
        Session::Usable
    };
    let official = if running() {
        Official::Running
    } else if crate::policy::installed_command().is_some() {
        Official::Closed
    } else {
        Official::NotInstalled
    };
    let location = crate::progress::current(
        records,
        game_id,
        install,
        &crate::native_saves::NativeRoots::current()?,
    )?;
    let steam_tool = steam_tool_fact(location.as_ref(), install);
    let facts = crate::policy::RouteFacts {
        choice: crate::policy::effective_preference(app)?.choice(),
        evidence,
        blocked_by_game,
        session,
        official,
        official_idle: official == Official::Running && crate::steam_app::idle_now(),
        steam_tool,
        no_backup_space: false,
        update_pending: false,
        steam_app_copy: install.steam_installed,
        location,
    };
    mygs_library::log::stage(
        "resolve",
        &format!(
            "route_facts choice={:?} evidence={:?} blocked_by_game={} session={:?} official={:?} official_idle={} steam_tool={:?} steam_app_copy={}",
            facts.choice,
            facts.evidence,
            facts.blocked_by_game,
            facts.session,
            facts.official,
            facts.official_idle,
            facts.steam_tool,
            facts.steam_app_copy
        ),
    );
    Ok(facts)
}
/// Start a missing Steam client with minimal interruption, without changing its account.
/// The separate process group survives MyGS game/host cleanup; a client started here is
/// returned as a [`StartedClient`] that closes it when the session that needed it ends.
pub async fn ensure_running() -> Result<Option<StartedClient>> {
    let home = mygs_library::home::get().home()?.to_path_buf();
    let installed = crate::policy::installed_command();
    let started = ensure_running_with(
        running,
        || crate::session_monitor::connection_log_marks(&home),
        |since| crate::session_monitor::client_logged_on(&home, since),
        |since| crate::session_monitor::client_sign_in_state(&home, since),
        installed.clone(),
    )
    .await?;
    Ok(installed
        .zip(started)
        .map(|(command, pid)| StartedClient(command, pid)))
}
/// An official client MyGS started for one game's session. Dropping it asks the client to
/// shut down, so it does not outlive that session and turn every later Auto launch into a
/// Steam client launch (`Blocker::ClientRunning`). A client that was already running is
/// the owner's and is never wrapped (MyGS does not close the owner's Steam).
pub struct StartedClient(crate::policy::ClientCommand, u32);
impl StartedClient {
    /// The process MyGS spawned for the client. The launch guard keeps its tree out of the
    /// game's drain, so it can finish the Cloud upload and close with `-shutdown`.
    pub fn pid(&self) -> u32 {
        self.1
    }
}
impl Drop for StartedClient {
    fn drop(&mut self) {
        if !running() {
            return;
        }
        use std::os::unix::process::CommandExt;
        let (program, arguments) = shutdown_command(&self.0);
        match std::process::Command::new(program)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
        {
            Ok(mut child) => {
                mygs_library::log::line("steam-client", "closing the official client MyGS started");
                std::thread::spawn(move || child.wait());
            }
            Err(error) => mygs_library::log::line(
                "steam-client",
                &format!("official client shutdown could not start: {error}"),
            ),
        }
    }
}
/// The start command with `-shutdown` in place of `-silent`; Steam forwards it to the
/// running client, which closes after its own Cloud sync.
pub(crate) fn shutdown_command(
    start: &crate::policy::ClientCommand,
) -> (std::path::PathBuf, Vec<String>) {
    forward_command(start, "-shutdown")
}
/// The start command with `argument` in place of `-silent`: Steam forwards it to the running client.
fn forward_command(
    start: &crate::policy::ClientCommand,
    argument: &str,
) -> (std::path::PathBuf, Vec<String>) {
    let mut arguments: Vec<String> = start
        .arguments
        .iter()
        .filter(|argument| *argument != "-silent")
        .cloned()
        .collect();
    arguments.push(argument.into());
    (start.executable.clone(), arguments)
}
/// Hands a `steam://` URL to the running Steam app, as `-shutdown` is handed; it does not wait.
pub fn hand_over(url: &str) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let start =
        crate::policy::installed_command().ok_or_else(crate::contract::hand_over_no_client)?;
    // Checked again just before the start: a Steam that quits after this check is started
    // again by the URL and then asks the owner itself, which leaves nothing half done.
    if !running() {
        return Err(crate::contract::hand_over_client_closed());
    }
    let (program, arguments) = forward_command(&start, url);
    let mut child = std::process::Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .context("Steam could not be asked")?;
    std::thread::spawn(move || child.wait());
    Ok(())
}
/// How long a started client may take to sign in.
const CLIENT_LOGON_WAIT: Duration = Duration::from_secs(60);
/// How long to wait before offline play for a remembered account in the LoggedOff state.
const CLIENT_OFFLINE_GRACE: Duration = Duration::from_secs(10);
/// `logged_on` and `sign_in_state` get `None` for a client that was already running, and the
/// marks taken before the spawn for a client started here: Steam's log and registry still
/// say "Logged On" from the run before, so only what the new client writes counts.
/// Returns the pid of a client started here, `None` for one that was already running.
async fn ensure_running_with<Marks>(
    observed: impl Fn() -> bool,
    marks: impl Fn() -> Marks,
    logged_on: impl Fn(Option<&Marks>) -> bool,
    sign_in_state: impl Fn(Option<&Marks>) -> Option<ClientSignInState>,
    installed: Option<crate::policy::ClientCommand>,
) -> Result<Option<u32>> {
    if observed() && logged_on(None) {
        return Ok(None);
    }
    let mut since = None;
    let mut pid = None;
    if !observed() {
        since = Some(marks());
        let installed = installed.context(
            "Steam is not installed. Connect Steam in MyGS or install the official client",
        )?;
        let mut child = Command::new(installed.executable)
            .args(installed.arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .context("Steam could not start. Open the official client and retry")?;
        pid = child.id();
        mygs_library::log::stage("prepare.steam_client_start", "started");
        tokio::spawn(async move {
            if let Ok(status) = child.wait().await
                && !status.success()
            {
                mygs_library::log::line(
                    "steam-client",
                    &format!("official client exited {status}"),
                );
            }
        });
    }
    // A process alone is not a signed-in client; the game would meet a login window.
    let started = tokio::time::Instant::now();
    loop {
        let elapsed = started.elapsed();
        if observed() {
            if logged_on(since.as_ref()) {
                mygs_library::log::stage("prepare.steam_client_wait", "ready");
                return Ok(pid);
            }
            let offline = match sign_in_state(since.as_ref()) {
                Some(ClientSignInState::LoggedOff) if elapsed >= CLIENT_OFFLINE_GRACE => {
                    Some("offline state=logged_off")
                }
                // Steam can stay Connecting without a network: offline play at the sign-in deadline.
                Some(ClientSignInState::Connecting) if elapsed >= CLIENT_LOGON_WAIT => {
                    Some("offline state=connecting")
                }
                _ => None,
            };
            if let Some(details) = offline {
                mygs_library::log::stage("prepare.steam_client_wait", details);
                return Ok(pid);
            }
        }
        if elapsed >= CLIENT_LOGON_WAIT {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    mygs_library::log::stage("prepare.steam_client_wait", "timed out");
    bail!("Steam has not signed in. Open Steam, sign in and retry")
}
/// A standalone native game plays from its progress record's roots, the real HOME.
/// The core keeps its account home; the game reaches the core's Steam files through a
/// private mount of that home's `.steam` over `$HOME/.steam` (P2 design choice 2).
/// A record naming the account home itself is the owner's per-game fallback: no mount.
#[derive(Clone, Debug)]
pub struct NativeHome {
    pub roots: HomeRoots,
    pub core_home: std::path::PathBuf,
    pub bwrap: std::path::PathBuf,
}
pub use mygs_library::progress::HomeRoots;

/// Steam's own prefix of the game's installation, `<library>/steamapps/compatdata/<app>`
/// beside its `<library>/steamapps/common/<folder>`.
fn is_steam_prefix(app: &str, game: &BTreeMap<String, String>) -> bool {
    let install = game
        .get("MYGS_STEAM_INSTALL_PATH")
        .or_else(|| game.get("STEAM_COMPAT_INSTALL_PATH"))
        .map(Path::new);
    let apps = install
        .and_then(Path::parent)
        .filter(|common| common.file_name().is_some_and(|name| name == "common"))
        .and_then(Path::parent);
    match (apps, game.get("STEAM_COMPAT_DATA_PATH")) {
        (Some(apps), Some(prefix)) => {
            crate::valid_app(app).is_ok() && Path::new(prefix) == apps.join("compatdata").join(app)
        }
        _ => false,
    }
}

/// The record's native roots; the first launch establishes the real HOME.
pub fn native_progress_home(
    store: &mygs_library::progress::Store,
    app: &str,
    real: impl FnOnce() -> Result<HomeRoots>,
) -> Result<HomeRoots> {
    use mygs_library::progress::{Established, Location, OWNER};
    crate::valid_app(app)?;
    let game = format!("steam:{app}");
    let id = mygs_library::sha256_hex(&game);
    let record = match store.get(&id, OWNER)? {
        Some(record) => record,
        None => store.establish(
            &id,
            &game,
            OWNER,
            Location::Home(real()?),
            Established::FirstLaunch,
        )?,
    };
    match record.location {
        Location::Home(roots) => Ok(roots),
        _ => anyhow::bail!("This game's progress location is not a native home"),
    }
}
/// The native roots a progress record already holds. Never establishes one: only a launch
/// records where a game's progress lives.
pub(crate) fn recorded_native_home(
    store: &mygs_library::progress::Store,
    app: &str,
) -> Result<Option<HomeRoots>> {
    use mygs_library::progress::{Location, OWNER};
    crate::valid_app(app)?;
    let id = mygs_library::sha256_hex(&format!("steam:{app}"));
    Ok(match store.get(&id, OWNER)?.map(|record| record.location) {
        Some(Location::Home(roots)) => Some(roots),
        _ => None,
    })
}
/// A native launch's reference mapping carries the progress record's roots, so the
/// core's Cloud sync reads and writes the recorded location (the real HOME), never its
/// private home. A Proton mapping is unchanged: its prefix is the recorded location.
pub fn native_reference(
    mapping: &crate::core_reference::ReferenceMapping,
    store: &mygs_library::progress::Store,
    app: &str,
    real: impl FnOnce() -> Result<HomeRoots>,
) -> Result<crate::core_reference::ReferenceMapping> {
    let mut mapping = mapping.clone();
    if mapping.compat_data_path.is_none() && mapping.native_roots.is_none() {
        mapping.native_roots = Some(native_progress_home(store, app, real)?);
    }
    Ok(mapping)
}
fn real_roots() -> Result<HomeRoots> {
    crate::native_saves::NativeRoots::current().map(crate::native_saves::NativeRoots::into_progress)
}

/// One strategy boundary for both local and streamed launches. A standalone
/// failure never launches the official desktop client as a hidden fallback.
#[derive(Default)]
pub struct PreparedClient {
    pub environment: BTreeMap<String, String>,
    pub native_home: Option<NativeHome>,
    pub runtime: Option<crate::standalone::Runtime>,
    pub monitor: Option<crate::session_monitor::Monitor>,
    pub cloud_unavailable: Option<crate::standalone::cloud::CloudStatus>,
    pub installation: Option<crate::installation_lease::InstallationLease>,
    /// The official client this launch started; moved to the running session's owner.
    pub started_client: Option<StartedClient>,
    cleanup_failed: bool,
    official_installation: bool,
    /// `stop` asked a Steam app MyGS started to close; it may still be closing.
    closing_steam: bool,
}
impl PreparedClient {
    /// After `stop` closed a Steam app this launch started, waits until it is gone, up to
    /// `limit`, so a next preparation never takes it for the owner's running Steam app.
    /// `false` when it is still running then.
    pub async fn wait_for_closed_steam(&mut self, limit: std::time::Duration) -> bool {
        if !std::mem::take(&mut self.closing_steam) {
            return true;
        }
        let deadline = tokio::time::Instant::now() + limit;
        while running() {
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        true
    }
    /// Trusted recipe provenance, not a user supplied account assertion.
    pub fn use_official_installation(&mut self, owned: bool) {
        self.official_installation = owned;
    }
    pub fn ready(&self) -> Result<()> {
        self.monitor
            .as_ref()
            .map_or(Ok(()), |monitor| monitor.ready())
    }
    pub fn validate_environment(&self, app: &str, game: &BTreeMap<String, String>) -> Result<()> {
        let Some(runtime) = self.runtime.as_ref() else {
            return Ok(());
        };
        if runtime.is_attached() {
            return Ok(());
        }
        let Some(prefix) = game.get("STEAM_COMPAT_DATA_PATH") else {
            return Ok(());
        };
        let Some(environment) = game.get("MYGS_ENVIRONMENT_ID") else {
            // Steam's own prefix of this installation plays standalone with Steam's tool.
            anyhow::ensure!(
                is_steam_prefix(app, game),
                "Standalone play cannot use this Windows environment. Import an independent environment in Game options, or choose Steam client mode"
            );
            return Ok(());
        };
        let store = mygs_runners::EnvironmentStore::from_home()?;
        let profile = store.load(environment)?;
        anyhow::ensure!(
            profile.prefix.canonicalize()? == Path::new(prefix).canonicalize()?,
            "Steam environment selection changed; refresh the library"
        );
        crate::environment_account::validate_environment(
            &crate::default_root()?,
            environment,
            runtime
                .account_id()
                .context("Steam playing account is unavailable")?,
            app,
            &profile.prefix,
        )
    }
    pub fn apply_environment(&self, game: &mut BTreeMap<String, String>) {
        if self
            .runtime
            .as_ref()
            .is_some_and(|runtime| runtime.is_attached())
        {
            return;
        }
        let proton = game.contains_key("STEAM_COMPAT_DATA_PATH");
        game.extend(
            self.environment
                .iter()
                .filter(|(name, _)| !proton || name.as_str() != "LD_LIBRARY_PATH")
                .map(|(name, value)| (name.clone(), value.clone())),
        );
        if let Some(native) = self.native_home.as_ref().filter(|_| !proton) {
            let text = |path: &Path| path.to_string_lossy().into_owned();
            game.insert("HOME".into(), text(&native.roots.home));
            game.insert("XDG_CONFIG_HOME".into(), text(&native.roots.config));
            game.insert("XDG_DATA_HOME".into(), text(&native.roots.data));
            game.insert("XDG_CACHE_HOME".into(), text(&native.roots.cache));
        }
    }
    /// The game command inside its private mount namespace, or `None` when the game runs
    /// as it is (no native home, or a record naming the core's own home).
    pub fn wrap_game(
        &self,
        executable: &Path,
        args: &[String],
    ) -> Option<(std::path::PathBuf, Vec<String>)> {
        let native = self
            .native_home
            .as_ref()
            .filter(|native| native.roots.home != native.core_home)?;
        let bwrap = native.bwrap.clone();
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let sandbox: Vec<String> = vec![
            "--dev-bind".into(),
            "/".into(),
            "/".into(),
            "--bind".into(),
            text(&native.core_home.join(".steam")),
            text(&native.roots.home.join(".steam")),
            "--".into(),
        ];
        // gamescope stays outside the sandbox: its Xwayland refuses /tmp/.X11-unix inside an
        // unprivileged user namespace. Only the game after its `--` is wrapped.
        if executable
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("gamescope"))
            && let Some(split) = args.iter().position(|arg| arg == "--")
        {
            let mut wrapped = args[..=split].to_vec();
            wrapped.push(text(&bwrap));
            wrapped.extend(sandbox);
            wrapped.extend(args[split + 1..].iter().cloned());
            return Some((executable.to_path_buf(), wrapped));
        }
        let mut wrapped = sandbox;
        wrapped.push(text(executable));
        wrapped.extend(args.iter().cloned());
        Some((bwrap, wrapped))
    }
    pub async fn stop(&mut self) -> Result<()> {
        anyhow::ensure!(
            !self.cleanup_failed,
            "Steam cleanup is still quarantined. Check owned services before retrying"
        );
        self.monitor.take();
        if let Some(runtime) = self.runtime.as_mut()
            && !runtime.stop().await
        {
            self.cleanup_failed = true;
            anyhow::bail!(
                "Steam cleanup is unverified; admission and content ownership must remain quarantined"
            );
        }
        self.runtime.take();
        self.installation.take();
        self.closing_steam |= self.started_client.take().is_some();
        Ok(())
    }
    /// [`Self::stop`] after a try cut off mid-request: a core that will not stop is ended by
    /// pid, matched by start time, and confirmed gone, so nothing restores under it.
    pub async fn stop_or_kill(&mut self) -> Result<()> {
        if let Some(runtime) = self.runtime.as_mut() {
            runtime.stop_or_kill().await;
        }
        self.stop().await
    }
    /// This launch plays the Steam app's own copy through the Steam app.
    pub fn official_installation(&self) -> bool {
        self.official_installation
    }
    /// Legacy receivers cannot keep admission alive for a Cloud transfer. Only a
    /// verified disabled Cloud capability is safe without the progress protocol.
    pub async fn prepare_cloud_legacy(
        &mut self,
        app_id: &str,
        content: std::path::PathBuf,
        prefix: Option<std::path::PathBuf>,
    ) -> Result<Option<crate::standalone::cloud::CloudSession>> {
        if self.official_installation {
            crate::valid_app(app_id)?;
            return Ok(None);
        }
        let runtime = self
            .runtime
            .as_mut()
            .context("Update the MyGS receiver to prepare Steam services and Cloud progress")?;
        anyhow::ensure!(
            runtime.is_attached(),
            "Update the MyGS receiver before standalone Steam play"
        );
        let platform = if prefix.is_some() {
            crate::standalone::cloud::CloudPlatform::Proton
        } else {
            crate::standalone::cloud::CloudPlatform::LinuxNative
        };
        let binding = runtime.cloud_binding(app_id.parse()?, content, platform, prefix)?;
        let status = runtime.cloud_status(&binding).await?;
        legacy_cloud_status(&status)?;
        Ok(None)
    }
    /// Hybrid coordinates only the actual official core through a version-matched
    /// attachment. Without one a MyGS copy plays without MyGS Cloud.
    pub async fn prepare_cloud(
        &mut self,
        app_id: &str,
        content: std::path::PathBuf,
        prefix: Option<std::path::PathBuf>,
        action: crate::standalone::cloud::CloudAction,
        copy: crate::standalone::cloud::SaveCopy<'static>,
    ) -> Result<Option<crate::standalone::cloud::CloudSession>> {
        use crate::standalone::cloud::{CloudPlatform, CloudSession, SaveJournal};
        if self.official_installation {
            // `official_progress` answered MyGS's unfinished progress before Steam started.
            crate::valid_app(app_id)?;
            // Steam owns this installed copy's existing prefix and progress.
            // No verified attachment means no MyGS Cloud authority, not no play.
            return Ok(None);
        }
        if prefix.is_none() {
            if let Some(monitor) = self.monitor.as_ref() {
                monitor.ready()?;
            }
            let standalone = self
                .runtime
                .as_ref()
                .is_some_and(|runtime| !runtime.is_attached());
            if standalone {
                let roots =
                    native_progress_home(&crate::progress::host_store()?, app_id, real_roots)?;
                let core_home = self
                    .environment
                    .get("HOME")
                    .map(std::path::PathBuf::from)
                    .context("Standalone Steam home is unavailable")?;
                // The core's Cloud sync reaches the record's roots through the mounts
                // of its reference plan (`native_reference`), so no relocation guard.
                // The core's sandbox already needs bwrap; a fixed path keeps PATH out of it.
                let bwrap = std::path::PathBuf::from("/usr/bin/bwrap");
                anyhow::ensure!(
                    roots.home == core_home || bwrap.is_file(),
                    "Standalone native games need bwrap. Install bubblewrap, or choose Steam client mode"
                );
                self.native_home = Some(NativeHome {
                    roots,
                    core_home,
                    bwrap,
                });
            }
        }
        let Some(runtime) = self.runtime.as_mut() else {
            without_attachment(
                &crate::default_root()?,
                app_id.parse()?,
                self.cloud_unavailable.as_ref(),
                action,
                copy,
                &crate::standalone::cloud::host_places(app_id.parse()?),
            )?;
            return Ok(None);
        };
        let platform = if prefix.is_some() {
            CloudPlatform::Proton
        } else {
            CloudPlatform::LinuxNative
        };
        let binding = runtime.cloud_binding(app_id.parse()?, content, platform, prefix)?;
        let root = crate::default_root()?;
        let journal = SaveJournal::new(root.join("cloud-journal"));
        let records = crate::standalone::cloud::records_at(&root);
        CloudSession::prepare_with(runtime, binding, journal, records, action, copy)
            .await
            .map(Some)
            .map_err(|error| {
                if error.to_string().starts_with("cloud-action-required:") {
                    error
                } else {
                    crate::standalone::cloud::action_required(
                        &crate::standalone::cloud::CloudStatus {
                            state: crate::standalone::cloud::CloudState::Unavailable,
                            reason: Some("journal_unavailable".into()),
                        },
                    )
                }
            })
    }
}

/// A standalone launch that failed before the game was playable asks once to play
/// through Steam. A typed prerequisite or a Cloud choice keeps its own prompt, a sign-in
/// cooldown keeps its wait (it passes; the game would start with MyGS a moment later), and
/// no offer is made while a pre-launch Cloud download for the game is in flight.
/// Without the Steam app, or for a copy MyGS installed, nothing is offered: the failure
/// stays plain on the game, so the player can retry with MyGS.
pub fn standalone_fallback(
    root: &Path,
    app: &str,
    steam_app: bool,
    error: anyhow::Error,
) -> anyhow::Error {
    use crate::policy::LaunchRequirement;
    if !steam_app {
        mygs_library::log::line(
            "steam",
            &format!("standalone launch of {app} failed; no Steam app route: {error:#}"),
        );
        return error;
    }
    if error.downcast_ref::<LaunchRequirement>().is_some()
        || error.to_string().starts_with("cloud-action-required:")
        || error
            .downcast_ref::<crate::standalone::CoreFailure>()
            .is_some_and(|failure| failure.0 == "signin_rate_limited")
        || error.is::<crate::core_auth_budget::RetryAfter>()
    {
        return error;
    }
    let Ok(app_id) = app.parse::<u32>() else {
        return error;
    };
    match crate::standalone::cloud::SaveJournal::new(root.join("cloud-journal"))
        .download_in_flight(app_id)
    {
        Ok(false) => {
            mygs_library::log::line(
                "steam",
                &format!("standalone launch of {app} failed, offering Steam: {error:#}"),
            );
            LaunchRequirement::StandaloneFailed.into()
        }
        Ok(true) => error,
        Err(journal) => error.context(format!("Cloud journal unreadable: {journal}")),
    }
}

/// A MyGS copy on the Steam app route without an attachment to the running Steam app.
/// MyGS's next standalone launch compares the saves with its last-sync record. Unfinished
/// MyGS progress is backed up from its Cloud save roots and stays pending; when that
/// backup cannot be made, or the journal is unreadable, it asks as before. A half-restored
/// download is never played on; closing the Steam app sends the retry standalone.
fn without_attachment(
    root: &Path,
    app: u32,
    unavailable: Option<&crate::standalone::cloud::CloudStatus>,
    _action: crate::standalone::cloud::CloudAction,
    copy: crate::standalone::cloud::SaveCopy<'_>,
    places: &crate::standalone::cloud::HostPlaces,
) -> Result<()> {
    use crate::standalone::cloud::{CloudState, CloudStatus, SaveJournal};
    let journal = SaveJournal::new(root.join("cloud-journal"));
    if journal.download_in_flight(app).unwrap_or(false) {
        return Err(crate::standalone::cloud::action_required(&CloudStatus {
            state: CloudState::Failed,
            reason: Some("download_interrupted_close_steam".into()),
        }));
    }
    let Some(status) = unavailable else {
        return Ok(());
    };
    // Play without Cloud too: the Steam app runs, and its own sync may replace MyGS's
    // unfinished progress, so it is backed up first. An unreadable journal counts
    // as unfinished progress.
    if !crate::standalone::cloud::known_without_cloud(root, app)
        && journal.blocks_official_client(app).unwrap_or(true)
    {
        if let Err(error) = crate::standalone::cloud::back_up_unfinished(root, app, copy, places) {
            mygs_library::log::line(
                "steam",
                &format!("cloud backup app={app} failed, asking: {error:#}"),
            );
            return Err(crate::standalone::cloud::action_required(status));
        }
        mygs_library::log::line(
            "steam",
            &format!(
                "app {app} plays through the Steam app; MyGS progress backed up and kept pending"
            ),
        );
        return Ok(());
    }
    mygs_library::log::line(
        "steam",
        &format!(
            "app {app} plays through the Steam app without MyGS Cloud ({}); the next standalone launch compares its saves",
            status.reason.as_deref().unwrap_or("unavailable")
        ),
    );
    Ok(())
}

/// Answer a Steam-app copy's unfinished MyGS progress before the Steam app starts.
pub async fn official_progress(
    app_id: &str,
    action: crate::standalone::cloud::CloudAction,
    copy: crate::standalone::cloud::SaveCopy<'static>,
) -> Result<()> {
    let places = crate::standalone::cloud::host_places(app_id.parse()?);
    official_progress_answer(
        &crate::default_root()?,
        app_id,
        action,
        running(),
        copy,
        &places,
    )
    .await
}

/// The question a Steam-app copy with unfinished MyGS progress asks when its progress
/// cannot be synced or backed up: Retry Cloud only while the Steam app is closed, and Use
/// Steam's saves.
fn official_progress_question(steam_running: bool) -> anyhow::Error {
    crate::standalone::cloud::action_required(&crate::standalone::cloud::CloudStatus {
        state: crate::standalone::cloud::CloudState::Failed,
        reason: Some(
            if steam_running {
                "mygs_progress_close_steam"
            } else {
                "mygs_progress_unfinished"
            }
            .into(),
        ),
    })
}

/// A Steam-app copy never goes standalone again, so MyGS's unfinished progress for it
/// is answered before the Steam app starts, without a question. With the Steam app
/// closed the core alone syncs it; otherwise, or when that fails, its Cloud save roots are
/// backed up and it stays pending. Only when that backup fails, or the journal is
/// unreadable, does it ask as before. Use Steam's saves resolves each entry once its saves
/// are kept pinned and keeps MyGS's archive; an entry whose backup fails stays, and it asks
/// again.
async fn official_progress_answer(
    root: &Path,
    app: &str,
    action: crate::standalone::cloud::CloudAction,
    steam_running: bool,
    copy: crate::standalone::cloud::SaveCopy<'static>,
    places: &crate::standalone::cloud::HostPlaces,
) -> Result<()> {
    use crate::standalone::cloud::CloudAction;
    crate::valid_app(app)?;
    let app = app.parse::<u32>()?;
    let journal = crate::standalone::cloud::SaveJournal::new(root.join("cloud-journal"));
    if !journal.blocks_official_client(app)? {
        return Ok(());
    }
    if action == CloudAction::UseSteam {
        return if crate::standalone::cloud::resolve_for_steam_app(root, app, copy, places)? {
            Ok(())
        } else {
            Err(official_progress_question(steam_running))
        };
    }
    let mut core_alive = false;
    if !steam_running {
        let action = match action {
            CloudAction::UseLocal | CloudAction::UseRemote => action,
            _ => CloudAction::Retry,
        };
        match crate::standalone::cloud::sync_without_play(root, app, action, copy).await {
            Ok(()) if !journal.blocks_official_client(app)? => return Ok(()),
            Ok(()) => {}
            // The core may still be writing: nothing is restored over it. The game plays on
            // the saves as they are; the next restore keeps them pinned first.
            Err(error) if error.is::<crate::standalone::cloud::CoreStillRunning>() => {
                mygs_library::log::line(
                    "steam",
                    &format!(
                        "cloud core app={app} did not stop; playing local as it is, restore next launch"
                    ),
                );
                crate::standalone::cloud::play_on_interrupted_download(root, app)?;
                core_alive = true;
            }
            Err(error) => mygs_library::log::line(
                "steam",
                &format!(
                    "cloud unavailable app={app} reason={}, playing through the Steam app, upload later",
                    crate::standalone::cloud::action_reason(&error)
                        .unwrap_or_else(|| "sync_failed".into())
                ),
            ),
        }
    }
    // An interrupted MyGS download gets back exactly the saves from before it, never
    // while a Steam app this launch did not start runs: its own sync may write them.
    if !core_alive && journal.download_in_flight(app)? {
        if steam_running {
            mygs_library::log::line(
                "steam",
                &format!("cloud download app={app} not restored: the Steam app runs"),
            );
            return Err(official_progress_question(true));
        }
        if !crate::standalone::cloud::restore_interrupted(root, app, copy)? {
            mygs_library::log::line(
                "steam",
                &format!("cloud download app={app} has no backup to restore, asking"),
            );
            return Err(official_progress_question(false));
        }
    }
    if let Err(error) = crate::standalone::cloud::back_up_unfinished(root, app, copy, places) {
        mygs_library::log::line(
            "steam",
            &format!("cloud backup app={app} failed, asking: {error:#}"),
        );
        return Err(official_progress_question(steam_running));
    }
    Ok(())
}

fn legacy_cloud_status(status: &crate::standalone::cloud::CloudStatus) -> Result<()> {
    anyhow::ensure!(
        status.state == crate::standalone::cloud::CloudState::Disabled,
        "Update the MyGS receiver to synchronize Cloud progress before playing"
    );
    Ok(())
}

/// Populate the caller's cleanup owner before an await can be cancelled. The route was
/// chosen once by `policy::route` before preparation and is never re-evaluated here.
pub async fn prepare_into_with_route(
    app_id: &str,
    prepared: &mut PreparedClient,
    backend: crate::policy::Backend,
    mapping: Option<&crate::core_reference::ReferenceMapping>,
) -> Result<()> {
    crate::valid_app(app_id)?;
    anyhow::ensure!(
        prepared.runtime.is_none() && prepared.installation.is_none(),
        "Steam preparation already owns a session"
    );
    prepared.installation = Some(crate::installation_lease::InstallationLease::acquire(
        &crate::default_root()?,
        app_id,
    )?);
    match backend {
        crate::policy::Backend::Standalone => {
            let mapping = mapping
                .map(|mapping| {
                    native_reference(mapping, &crate::progress::host_store()?, app_id, real_roots)
                })
                .transpose()?;
            crate::standalone::prepare_into_for_mapping(
                app_id,
                &mut prepared.runtime,
                mapping.as_ref(),
            )
            .await?;
            let runtime = prepared
                .runtime
                .as_ref()
                .context("Steam core did not start")?;
            prepared.environment = runtime.environment().clone();
            prepared.monitor = Some(crate::session_monitor::Monitor::start(
                &crate::default_root()?,
                app_id,
                backend,
                runtime.id(),
            )?);
        }
        crate::policy::Backend::Hybrid => {
            // Retire only our idle account core before starting the official
            // client. An active lease is refused, never taken over.
            anyhow::ensure!(
                crate::session_coordinator::quiescent(&crate::default_root()?).await?,
                "Wait for owned Steam progress cleanup before using the official client"
            );
            prepared.started_client = ensure_running().await?;
            prepared.monitor = Some(crate::session_monitor::Monitor::start(
                &crate::default_root()?,
                app_id,
                backend,
                None,
            )?);
            match crate::standalone::Runtime::attach_official().await {
                Ok(runtime) => prepared.runtime = Some(runtime),
                Err(error) => {
                    prepared.cloud_unavailable = Some(crate::standalone::cloud::CloudStatus {
                        state: crate::standalone::cloud::CloudState::Unavailable,
                        reason: Some(
                            error
                                .to_string()
                                .strip_prefix("official-cloud-unavailable:")
                                .filter(|code| code.starts_with("official_client_"))
                                .unwrap_or("official_client_cloud_unavailable")
                                .to_owned(),
                        ),
                    })
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn standalone_accepts_only_steams_own_prefix_of_the_installation_without_an_environment() {
        let game = |prefix: &str| {
            BTreeMap::from([
                (
                    "MYGS_STEAM_INSTALL_PATH".to_owned(),
                    "/games/steamapps/common/Cuphead".to_owned(),
                ),
                ("STEAM_COMPAT_DATA_PATH".to_owned(), prefix.to_owned()),
            ])
        };
        assert!(is_steam_prefix(
            "268910",
            &game("/games/steamapps/compatdata/268910")
        ));
        for other in [
            "/games/steamapps/compatdata/620",
            "/other/steamapps/compatdata/268910",
            "/home/owner/.config/mygs/environments/x",
        ] {
            assert!(!is_steam_prefix("268910", &game(other)), "{other}");
        }
        let mut no_install = game("/games/steamapps/compatdata/268910");
        no_install.remove("MYGS_STEAM_INSTALL_PATH");
        assert!(!is_steam_prefix("268910", &no_install));
    }
    #[tokio::test]
    async fn a_running_signed_in_client_needs_nothing_else() {
        let started = ensure_running_with(|| true, || (), |_| true, |_| None, None)
            .await
            .unwrap();
        assert!(
            started.is_none(),
            "a client that was already running is the owner's"
        );
    }
    #[test]
    fn a_started_client_is_closed_with_the_command_that_started_it() {
        let command = |executable: &str, arguments: &[&str]| crate::policy::ClientCommand {
            executable: executable.into(),
            arguments: arguments.iter().map(|a| (*a).to_owned()).collect(),
        };
        assert_eq!(
            shutdown_command(&command("/usr/bin/steam", &["-silent"])),
            ("/usr/bin/steam".into(), vec!["-shutdown".to_owned()])
        );
        assert_eq!(
            shutdown_command(&command(
                "/usr/bin/flatpak",
                &["run", "com.valvesoftware.Steam", "-silent"]
            )),
            (
                "/usr/bin/flatpak".into(),
                ["run", "com.valvesoftware.Steam", "-shutdown"]
                    .map(str::to_owned)
                    .to_vec()
            )
        );
    }
    #[tokio::test(start_paused = true)]
    async fn a_started_client_is_ready_only_after_it_signs_in() {
        let checks = std::sync::atomic::AtomicU32::new(0);
        let started = tokio::time::Instant::now();
        ensure_running_with(
            || true,
            || (),
            |_| checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 20,
            |_| None,
            None,
        )
        .await
        .unwrap();
        assert!(started.elapsed() >= Duration::from_secs(4));
    }
    #[tokio::test(start_paused = true)]
    async fn a_client_started_here_is_not_ready_on_what_the_previous_run_left() {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
        // No client runs until the marks are taken, which happens right before the spawn.
        let spawned = AtomicBool::new(false);
        let fresh_checks = AtomicU32::new(0);
        let started = tokio::time::Instant::now();
        let owned = ensure_running_with(
            || spawned.load(SeqCst),
            || spawned.store(true, SeqCst),
            // The previous run left "Logged On" behind; the new client writes it after 5 s.
            |since| since.is_none() || fresh_checks.fetch_add(1, SeqCst) >= 20,
            |since| since.is_none().then_some(ClientSignInState::LoggedOff),
            Some(crate::policy::ClientCommand {
                executable: "/bin/true".into(),
                arguments: Vec::new(),
            }),
        )
        .await
        .unwrap();
        assert!(started.elapsed() >= Duration::from_secs(5));
        assert!(started.elapsed() < CLIENT_OFFLINE_GRACE);
        assert!(
            owned.is_some(),
            "a client started here is closed when its session ends"
        );
    }
    #[tokio::test(start_paused = true)]
    async fn a_client_that_never_signs_in_times_out() {
        let started = tokio::time::Instant::now();
        let error = ensure_running_with(|| true, || (), |_| false, |_| None, None)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Steam has not signed in. Open Steam, sign in and retry"
        );
        assert!(started.elapsed() >= CLIENT_LOGON_WAIT);
    }
    #[tokio::test(start_paused = true)]
    async fn an_offline_client_with_an_account_plays_after_a_short_grace() {
        let started = tokio::time::Instant::now();
        ensure_running_with(
            || true,
            || (),
            |_| false,
            |_| Some(ClientSignInState::LoggedOff),
            None,
        )
        .await
        .unwrap();
        assert_eq!(started.elapsed(), Duration::from_secs(10));
    }
    #[tokio::test(start_paused = true)]
    async fn a_connecting_client_is_still_waiting_after_fifteen_seconds() {
        let wait = ensure_running_with(
            || true,
            || (),
            |_| false,
            |_| Some(ClientSignInState::Connecting),
            None,
        );
        assert!(
            tokio::time::timeout(Duration::from_secs(15), wait)
                .await
                .is_err()
        );
    }
    #[tokio::test(start_paused = true)]
    async fn a_client_still_connecting_at_the_deadline_can_play_offline() {
        let started = tokio::time::Instant::now();
        ensure_running_with(
            || true,
            || (),
            |_| false,
            |_| Some(ClientSignInState::Connecting),
            None,
        )
        .await
        .unwrap();
        assert_eq!(started.elapsed(), Duration::from_secs(60));
    }
    #[tokio::test(start_paused = true)]
    async fn a_connecting_client_can_become_ready_after_the_short_grace() {
        let started = tokio::time::Instant::now();
        let logon_at = Duration::from_secs(25);
        ensure_running_with(
            || true,
            || (),
            |_| started.elapsed() >= logon_at,
            |_| Some(ClientSignInState::Connecting),
            None,
        )
        .await
        .unwrap();
        assert_eq!(started.elapsed(), logon_at);
    }
    #[test]
    fn the_fallback_is_offered_only_without_an_in_flight_download() {
        let root = tempfile::tempdir().unwrap();
        let failure = || anyhow::anyhow!("core start failed");
        let offered = standalone_fallback(root.path(), "620", true, failure());
        assert_eq!(
            offered.downcast_ref::<crate::policy::LaunchRequirement>(),
            Some(&crate::policy::LaunchRequirement::StandaloneFailed)
        );
        // A sign-in cooldown says how long to wait instead of offering Steam.
        let cooldown =
            anyhow::Error::new(crate::standalone::CoreFailure("signin_rate_limited".into()))
                .context("Steam is limiting sign-ins. Retry in 9 seconds");
        let waited = standalone_fallback(root.path(), "620", true, cooldown);
        assert!(
            waited
                .downcast_ref::<crate::policy::LaunchRequirement>()
                .is_none()
        );
        assert_eq!(
            waited.to_string(),
            "Steam is limiting sign-ins. Retry in 9 seconds"
        );
        // A typed prerequisite or a Cloud choice keeps its own prompt.
        let sign_in = standalone_fallback(
            root.path(),
            "620",
            true,
            crate::policy::LaunchRequirement::SignIn.into(),
        );
        assert_eq!(
            sign_in.downcast_ref::<crate::policy::LaunchRequirement>(),
            Some(&crate::policy::LaunchRequirement::SignIn)
        );
        let cloud =
            crate::standalone::cloud::action_required(&crate::standalone::cloud::CloudStatus {
                state: crate::standalone::cloud::CloudState::Unavailable,
                reason: None,
            });
        assert!(
            standalone_fallback(root.path(), "620", true, cloud)
                .downcast_ref::<crate::policy::LaunchRequirement>()
                .is_none()
        );
        let binding = crate::standalone::cloud::CloudBinding {
            backend: crate::standalone::cloud::CloudBackend::Standalone,
            app_id: 620,
            steam_id: "76561198000000000".into(),
            content_path: "/fixture/content".into(),
            home: "/fixture/home".into(),
            platform: crate::standalone::cloud::CloudPlatform::LinuxNative,
            compat_data_path: None,
        };
        crate::standalone::cloud::SaveJournal::new(root.path().join("cloud-journal"))
            .mark_download_for_fixture(&binding)
            .unwrap();
        let refused = standalone_fallback(root.path(), "620", true, failure());
        assert!(
            refused
                .downcast_ref::<crate::policy::LaunchRequirement>()
                .is_none()
        );
        assert_eq!(refused.to_string(), "core start failed");
        assert!(
            standalone_fallback(root.path(), "730", true, failure())
                .downcast_ref::<crate::policy::LaunchRequirement>()
                .is_some()
        );
    }
    #[test]
    fn without_the_steam_app_a_failure_stays_plain() {
        let root = tempfile::tempdir().unwrap();
        let failed = standalone_fallback(
            root.path(),
            "620",
            false,
            anyhow::anyhow!("core start failed"),
        );
        assert!(
            failed
                .downcast_ref::<crate::policy::LaunchRequirement>()
                .is_none()
        );
        assert_eq!(failed.to_string(), "core start failed");
    }
    fn fixture_binding(home: &Path) -> crate::standalone::cloud::CloudBinding {
        crate::standalone::cloud::CloudBinding {
            backend: crate::standalone::cloud::CloudBackend::Standalone,
            app_id: 620,
            steam_id: "76561198000000000".into(),
            content_path: "/fixture/content".into(),
            home: home.into(),
            platform: crate::standalone::cloud::CloudPlatform::LinuxNative,
            compat_data_path: None,
        }
    }
    fn journal(root: &Path) -> crate::standalone::cloud::SaveJournal {
        crate::standalone::cloud::SaveJournal::new(root.join("cloud-journal"))
    }
    fn question(error: anyhow::Error) -> serde_json::Value {
        let text = error.to_string();
        serde_json::from_str(text.strip_prefix("cloud-action-required:").expect(&text)).unwrap()
    }
    type Kept = Vec<(
        crate::standalone::cloud::CopyReason,
        Vec<std::path::PathBuf>,
    )>;
    thread_local! {
        static KEPT: std::cell::RefCell<Kept> = const { std::cell::RefCell::new(Vec::new()) };
    }
    /// A save copy that records, on this test's thread, the reasons and files it kept.
    fn counting(
        app: u32,
        reason: crate::standalone::cloud::CopyReason,
        _: &Path,
        files: &[std::path::PathBuf],
    ) -> Result<()> {
        assert_eq!(app, 620);
        KEPT.with(|kept| kept.borrow_mut().push((reason, files.to_vec())));
        Ok(())
    }
    fn kept() -> Kept {
        KEPT.with(|kept| kept.borrow().clone())
    }
    fn clear_kept() {
        KEPT.with(|kept| kept.borrow_mut().clear());
    }
    /// A pending entry whose Cloud save roots are known (from an earlier archive), and its
    /// saves.
    fn known_saves(root: &Path) -> std::path::PathBuf {
        let saves = root.join("home/saves");
        std::fs::create_dir_all(&saves).unwrap();
        std::fs::write(saves.join("slot.sav"), "mine").unwrap();
        let binding = fixture_binding(&root.join("home"));
        journal(root).mark_pending(&binding).unwrap();
        journal(root)
            .set_rules_for_fixture(&binding, &saves)
            .unwrap();
        saves
    }
    #[tokio::test]
    async fn a_next_try_waits_only_for_a_steam_app_this_launch_closed() {
        let mut client = PreparedClient::default();
        // Nothing closed: no wait.
        assert!(
            client
                .wait_for_closed_steam(std::time::Duration::ZERO)
                .await
        );
        client.closing_steam = true;
        let closed = client
            .wait_for_closed_steam(std::time::Duration::from_millis(10))
            .await;
        // Here the Steam app is not running, so it is gone at once; the flag is spent.
        assert_eq!(closed, !running());
        assert!(!client.closing_steam);
    }
    #[tokio::test]
    async fn use_steams_saves_clears_an_entry_only_after_its_saves_are_kept_pinned() {
        use crate::standalone::cloud::{CloudAction, CopyReason};
        let answer = async |root: &Path, copy: crate::standalone::cloud::SaveCopy<'static>| {
            official_progress_answer(
                root,
                "620",
                CloudAction::UseSteam,
                true,
                copy,
                &Default::default(),
            )
            .await
        };
        // Known roots: kept pinned, then the entry goes.
        let known = tempfile::tempdir().unwrap();
        known_saves(known.path());
        clear_kept();
        answer(known.path(), &counting).await.unwrap();
        assert_eq!(kept(), vec![(CopyReason::Pinned, vec!["slot.sav".into()])]);
        assert!(!journal(known.path()).blocks_official_client(620).unwrap());
        // A backup that fails keeps the entry and asks again: nothing MyGS-only goes without
        // a copy, and the Steam app, which starts right after an `Ok`, may replace it.
        let failing = tempfile::tempdir().unwrap();
        known_saves(failing.path());
        let refused = answer(failing.path(), &crate::standalone::cloud::no_copy).await;
        assert_eq!(
            question(refused.unwrap_err())["code"],
            "mygs_progress_close_steam"
        );
        assert!(journal(failing.path()).blocks_official_client(620).unwrap());
        // A native entry with no known roots cannot be kept: it stays, and MyGS's archive too.
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("cloud-conflicts/manifest.json");
        std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
        std::fs::write(&archive, "{}").unwrap();
        journal(root.path())
            .mark_download_for_fixture(&fixture_binding(&root.path().join("home")))
            .unwrap();
        answer(root.path(), &counting).await.unwrap_err();
        assert!(journal(root.path()).blocks_official_client(620).unwrap());
        assert!(archive.is_file());
        // A Steam-app (Hybrid) entry holds nothing MyGS-only: it goes.
        let hybrid = tempfile::tempdir().unwrap();
        let mut binding = fixture_binding(&hybrid.path().join("home"));
        binding.backend = crate::standalone::cloud::CloudBackend::Hybrid;
        journal(hybrid.path()).mark_pending(&binding).unwrap();
        answer(hybrid.path(), &counting).await.unwrap();
        assert!(!journal(hybrid.path()).blocks_official_client(620).unwrap());
    }
    #[tokio::test]
    async fn an_interrupted_mygs_download_on_the_steam_app_route_is_restored_and_plays() {
        use crate::standalone::cloud::CloudAction;
        let root = tempfile::tempdir().unwrap();
        let binding = fixture_binding(&root.path().join("home"));
        crate::standalone::cloud::tests::interrupted_with_archive(root.path(), &binding, "mine");
        // The download wrote part of Cloud's save.
        std::fs::write(root.path().join("home/saves/slot.sav"), "half").unwrap();
        clear_kept();
        // Never restored under a Steam app this launch did not start: it asks.
        let asked = question(
            official_progress_answer(
                root.path(),
                "620",
                CloudAction::Sync,
                true,
                &counting,
                &Default::default(),
            )
            .await
            .unwrap_err(),
        );
        assert_eq!(asked["code"], "mygs_progress_close_steam");
        assert_eq!(
            std::fs::read_to_string(root.path().join("home/saves/slot.sav")).unwrap(),
            "half"
        );
        assert!(journal(root.path()).download_in_flight(620).unwrap());
        official_progress_answer(
            root.path(),
            "620",
            CloudAction::Sync,
            false,
            &counting,
            &Default::default(),
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(root.path().join("home/saves/slot.sav")).unwrap(),
            "mine"
        );
        assert!(!journal(root.path()).download_in_flight(620).unwrap());
    }
    #[tokio::test]
    async fn the_steam_app_route_restores_a_mygs_download_whose_retry_failed_too() {
        use crate::standalone::cloud::CloudAction;
        let root = tempfile::tempdir().unwrap();
        let binding = fixture_binding(&root.path().join("home"));
        crate::standalone::cloud::tests::interrupted_with_archive(root.path(), &binding, "mine");
        // A retry re-enters the Download phase: the archive recorded first stays.
        journal(root.path())
            .mark_download_for_fixture(&binding)
            .unwrap();
        std::fs::write(root.path().join("home/saves/slot.sav"), "half").unwrap();
        clear_kept();
        official_progress_answer(
            root.path(),
            "620",
            CloudAction::Sync,
            false,
            &counting,
            &Default::default(),
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(root.path().join("home/saves/slot.sav")).unwrap(),
            "mine"
        );
    }
    #[tokio::test]
    async fn unfinished_progress_is_backed_up_from_its_cloud_roots_or_asks() {
        use crate::standalone::cloud::{CloudAction, CopyReason};
        clear_kept();
        // Nothing unfinished: no backup, no question.
        let clean = tempfile::tempdir().unwrap();
        official_progress_answer(
            clean.path(),
            "620",
            CloudAction::Sync,
            true,
            &counting,
            &Default::default(),
        )
        .await
        .unwrap();
        assert!(kept().is_empty());
        // Known Cloud roots: their saves are backed up and the entry stays pending.
        let known = tempfile::tempdir().unwrap();
        known_saves(known.path());
        official_progress_answer(
            known.path(),
            "620",
            CloudAction::Sync,
            true,
            &counting,
            &Default::default(),
        )
        .await
        .unwrap();
        assert_eq!(kept(), vec![(CopyReason::Pinned, vec!["slot.sav".into()])]);
        assert!(journal(known.path()).blocks_official_client(620).unwrap());
        // Roots not known yet: nothing can be backed up, so it asks as before.
        let unknown = tempfile::tempdir().unwrap();
        journal(unknown.path())
            .mark_pending(&fixture_binding(Path::new("/fixture/home")))
            .unwrap();
        let asked = question(
            official_progress_answer(
                unknown.path(),
                "620",
                CloudAction::Retry,
                true,
                &counting,
                &Default::default(),
            )
            .await
            .unwrap_err(),
        );
        assert_eq!(asked["code"], "mygs_progress_close_steam");
        // An interrupted download is never backed up as progress: it asks.
        let downloading = tempfile::tempdir().unwrap();
        known_saves(downloading.path());
        journal(downloading.path())
            .mark_download_for_fixture(&fixture_binding(Path::new("/fixture/home")))
            .unwrap();
        clear_kept();
        assert!(
            official_progress_answer(
                downloading.path(),
                "620",
                CloudAction::Sync,
                true,
                &counting,
                &Default::default()
            )
            .await
            .is_err()
        );
        assert!(kept().is_empty());
    }
    #[tokio::test]
    async fn a_local_play_entry_without_an_archive_is_backed_up_from_its_startup_rules() {
        use crate::standalone::cloud::{
            CloudAction, CloudBackend, CloudBinding, CloudPlatform, CloudState, CloudStatus,
            CopyReason,
        };
        // Slime Rancher 2 on 14 Dec 2026: Local play left `session_not_uploaded`, no archive
        // ever recorded the roots, and the Steam app is running.
        let root = tempfile::tempdir().unwrap();
        let prefix = root.path().join("environment");
        let saves =
            prefix.join("drive_c/users/steamuser/AppData/LocalLow/MonomiPark/SlimeRancher2");
        std::fs::create_dir_all(&saves).unwrap();
        std::fs::write(saves.join("slot.sav"), "mine").unwrap();
        let binding = CloudBinding {
            backend: CloudBackend::Standalone,
            app_id: 620,
            steam_id: "76561198000000000".into(),
            content_path: root.path().join("content"),
            home: root.path().join("home"),
            platform: CloudPlatform::Proton,
            compat_data_path: Some(prefix.clone()),
        };
        journal(root.path()).mark_pending(&binding).unwrap();
        let rules = |rule_root: &Path| serde_json::json!([{"Name":"0","Root":rule_root,"Pattern":"*.sav","Recursive":true}]);
        crate::standalone::cloud::save_startup_rules(
            root.path(),
            &binding,
            "plan",
            None,
            serde_json::json!({}),
            rules(&saves),
        )
        .unwrap();
        let status = CloudStatus {
            state: CloudState::Unavailable,
            reason: Some("official_client_not_running".into()),
        };
        clear_kept();
        without_attachment(
            root.path(),
            620,
            Some(&status),
            CloudAction::Sync,
            &counting,
            &Default::default(),
        )
        .unwrap();
        official_progress_answer(
            root.path(),
            "620",
            CloudAction::Sync,
            true,
            &counting,
            &Default::default(),
        )
        .await
        .unwrap();
        assert_eq!(
            kept(),
            vec![(CopyReason::Pinned, vec!["slot.sav".into()]); 2]
        );
        assert!(journal(root.path()).blocks_official_client(620).unwrap());
        // Startup rules that name a place outside this game's own are refused.
        let outside = root.path().join("elsewhere");
        std::fs::create_dir_all(&outside).unwrap();
        let other = tempfile::tempdir().unwrap();
        journal(other.path()).mark_pending(&binding).unwrap();
        crate::standalone::cloud::save_startup_rules(
            other.path(),
            &binding,
            "plan",
            None,
            serde_json::json!({}),
            rules(&outside),
        )
        .unwrap();
        clear_kept();
        // They are not used. Without Cloud rules known on this host the install folder may
        // hold saves, which the wide places leave out: it asks, nothing reported kept.
        assert!(
            without_attachment(
                other.path(),
                620,
                Some(&status),
                CloudAction::Sync,
                &counting,
                &Default::default(),
            )
            .is_err()
        );
        assert!(kept().is_empty());
        // Cached rules that name no install folder: the whole user folder of the prefix is
        // kept instead, so it plays without a question, and nothing outside the
        // game's places is read.
        let places = crate::standalone::cloud::HostPlaces {
            steam_root: Some(other.path().join("runtime")),
            native: None,
        };
        crate::core_reference::tests::write_ufs(
            &other.path().join("runtime"),
            620,
            serde_json::json!({"savefiles":{"0":{"root":"WinAppDataLocalLow","path":"MonomiPark","pattern":"*.sav"}}}),
        );
        without_attachment(
            other.path(),
            620,
            Some(&status),
            CloudAction::Sync,
            &counting,
            &places,
        )
        .unwrap();
        let kept = kept();
        assert_eq!(kept.len(), 1);
        assert!(kept[0].1.iter().all(|file| file.ends_with("slot.sav")));
    }
    #[test]
    fn a_mygs_copy_without_an_attachment_plays_without_mygs_cloud() {
        use crate::standalone::cloud::{CloudAction, CloudState, CloudStatus};
        let status = CloudStatus {
            state: CloudState::Unavailable,
            reason: Some("official_client_version_unsupported".into()),
        };
        clear_kept();
        let root = tempfile::tempdir().unwrap();
        // A clean journal plays.
        without_attachment(
            root.path(),
            620,
            Some(&status),
            CloudAction::Sync,
            &counting,
            &Default::default(),
        )
        .unwrap();
        // Unfinished progress whose roots are not known asks; Play without Cloud answers it.
        journal(root.path())
            .mark_pending(&fixture_binding(Path::new("/fixture/home")))
            .unwrap();
        let asked = question(
            without_attachment(
                root.path(),
                620,
                Some(&status),
                CloudAction::Sync,
                &counting,
                &Default::default(),
            )
            .unwrap_err(),
        );
        assert_eq!(asked["code"], "official_client_version_unsupported");
        // Play without Cloud too, now that the fallback chooses it by itself: the Steam app
        // could replace that progress, so it asks the same.
        assert!(
            without_attachment(
                root.path(),
                620,
                Some(&status),
                CloudAction::Local,
                &counting,
                &Default::default(),
            )
            .is_err()
        );
        assert!(kept().is_empty());
        // Known roots: backed up, kept pending, played, for Play without Cloud as well.
        let known = tempfile::tempdir().unwrap();
        known_saves(known.path());
        without_attachment(
            known.path(),
            620,
            Some(&status),
            CloudAction::Local,
            &counting,
            &Default::default(),
        )
        .unwrap();
        assert_eq!(kept().len(), 1);
        clear_kept();
        without_attachment(
            known.path(),
            620,
            Some(&status),
            CloudAction::Sync,
            &counting,
            &Default::default(),
        )
        .unwrap();
        assert_eq!(kept().len(), 1);
        assert!(journal(known.path()).blocks_official_client(620).unwrap());
        // An interrupted download refuses, Play without Cloud included.
        journal(root.path())
            .mark_download_for_fixture(&fixture_binding(Path::new("/fixture/home")))
            .unwrap();
        for action in [CloudAction::Sync, CloudAction::Retry, CloudAction::Local] {
            let asked = question(
                without_attachment(
                    root.path(),
                    620,
                    Some(&status),
                    action,
                    &counting,
                    &Default::default(),
                )
                .unwrap_err(),
            );
            assert_eq!(asked["code"], "download_interrupted_close_steam");
            assert_eq!(asked["actions"], serde_json::json!(["cloud-retry"]));
        }
        // An unreadable journal asks.
        use std::os::unix::fs::PermissionsExt;
        let unreadable = tempfile::tempdir().unwrap();
        std::fs::create_dir(unreadable.path().join("cloud-journal")).unwrap();
        std::fs::set_permissions(
            unreadable.path().join("cloud-journal"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let asked = question(
            without_attachment(
                unreadable.path(),
                620,
                Some(&status),
                CloudAction::Sync,
                &counting,
                &Default::default(),
            )
            .unwrap_err(),
        );
        assert_eq!(
            asked["actions"],
            serde_json::json!(["cloud-retry", "cloud-local"])
        );
    }
    #[test]
    fn native_games_receive_runtime_libraries_without_overriding_proton_libraries() {
        let client = PreparedClient {
            environment: BTreeMap::from([
                (
                    "LD_LIBRARY_PATH".into(),
                    "/managed/lib:/managed/runtime".into(),
                ),
                (
                    "STEAM_RUNTIME_LIBRARY_PATH".into(),
                    "/managed/lib:/managed/runtime".into(),
                ),
            ]),
            native_home: None,
            runtime: None,
            monitor: None,
            cloud_unavailable: None,
            installation: None,
            started_client: None,
            cleanup_failed: false,
            official_installation: false,
            closing_steam: false,
        };
        let mut native = BTreeMap::new();
        client.apply_environment(&mut native);
        assert_eq!(native["LD_LIBRARY_PATH"], "/managed/lib:/managed/runtime");
        let mut proton = BTreeMap::from([
            ("STEAM_COMPAT_DATA_PATH".into(), "/managed/prefix".into()),
            (
                "LD_LIBRARY_PATH".into(),
                "/proton/container-libraries".into(),
            ),
        ]);
        client.apply_environment(&mut proton);
        assert_eq!(proton["LD_LIBRARY_PATH"], "/proton/container-libraries");
        assert_eq!(
            proton["STEAM_RUNTIME_LIBRARY_PATH"],
            "/managed/lib:/managed/runtime"
        );
    }
    fn real(root: &Path) -> HomeRoots {
        HomeRoots {
            home: root.join("real"),
            config: root.join("real/.config"),
            data: root.join("xdg-data"),
            cache: root.join("real/.cache"),
        }
    }
    #[test]
    fn standalone_native_games_get_the_real_home_and_the_core_steam_bind() {
        let root = tempfile::tempdir().unwrap();
        let account = root.path().join("accounts/76561198000000000");
        let client = PreparedClient {
            environment: BTreeMap::from([
                ("HOME".into(), account.to_string_lossy().into_owned()),
                (
                    "XDG_DATA_HOME".into(),
                    account.join(".local/share").to_string_lossy().into_owned(),
                ),
                ("LD_LIBRARY_PATH".into(), "/managed/lib".into()),
            ]),
            native_home: Some(NativeHome {
                roots: real(root.path()),
                core_home: account.clone(),
                bwrap: "/usr/bin/bwrap".into(),
            }),
            ..Default::default()
        };
        let mut env = BTreeMap::new();
        client.apply_environment(&mut env);
        assert_eq!(env["HOME"], root.path().join("real").to_string_lossy());
        assert_eq!(
            env["XDG_DATA_HOME"],
            root.path().join("xdg-data").to_string_lossy()
        );
        assert_eq!(env["LD_LIBRARY_PATH"], "/managed/lib");
        let (executable, args) = client
            .wrap_game(Path::new("/games/3dSen/3dSen"), &["--fullscreen".into()])
            .unwrap();
        assert_eq!(executable, Path::new("/usr/bin/bwrap"));
        let real_steam = root
            .path()
            .join("real/.steam")
            .to_string_lossy()
            .into_owned();
        let core_steam = account.join(".steam").to_string_lossy().into_owned();
        assert!(
            args.windows(3)
                .any(|w| w == ["--bind", core_steam.as_str(), real_steam.as_str()])
        );
        assert_eq!(
            args[args.len() - 3..],
            ["--", "/games/3dSen/3dSen", "--fullscreen"]
        );
        // Under gamescope only the game is sandboxed.
        let (executable, args) = client
            .wrap_game(
                Path::new("/opt/gamescope-mygs"),
                &["-f".into(), "--".into(), "/games/3dSen/3dSen".into()],
            )
            .unwrap();
        assert_eq!(executable, Path::new("/opt/gamescope-mygs"));
        assert_eq!(args[..3], ["-f", "--", "/usr/bin/bwrap"]);
        assert_eq!(args[args.len() - 2..], ["--", "/games/3dSen/3dSen"]);
        // Proton games are unchanged in this task.
        let mut proton = BTreeMap::from([("STEAM_COMPAT_DATA_PATH".into(), "/p".into())]);
        client.apply_environment(&mut proton);
        assert_eq!(proton["HOME"], account.to_string_lossy());
    }
    #[test]
    fn a_game_recorded_at_its_account_home_plays_there_without_a_bind() {
        // Owner answer: the per-account HOME is a per-game fallback, chosen only when the
        // real HOME fails for that game; the record then names the account home.
        let root = tempfile::tempdir().unwrap();
        let account = root.path().join("account");
        let client = PreparedClient {
            environment: BTreeMap::from([("HOME".into(), account.to_string_lossy().into_owned())]),
            native_home: Some(NativeHome {
                roots: HomeRoots::for_home(account.clone()),
                core_home: account.clone(),
                bwrap: "/usr/bin/bwrap".into(),
            }),
            ..Default::default()
        };
        let mut env = BTreeMap::new();
        client.apply_environment(&mut env);
        assert_eq!(env["HOME"], account.to_string_lossy());
        assert_eq!(
            env["XDG_DATA_HOME"],
            account.join(".local/share").to_string_lossy()
        );
        assert!(client.wrap_game(Path::new("/g"), &[]).is_none());
    }
    #[test]
    fn every_route_reads_one_native_location_and_writes_no_mapping() {
        // R2-F1 regression: standalone, then the Steam client, then standalone again.
        use mygs_library::progress::{Established, Location, OWNER, Store};
        let root = tempfile::tempdir().unwrap();
        let store = Store::at(root.path().join("progress"));
        let first = native_progress_home(&store, "1147940", || Ok(real(root.path()))).unwrap();
        let other = native_progress_home(&store, "1147940", || {
            Ok(HomeRoots::for_home(root.path().join("elsewhere")))
        })
        .unwrap();
        assert_eq!(first, real(root.path()));
        assert_eq!(other, first);
        assert!(!root.path().join("native-save-mappings").exists());
        let record = store
            .get(&mygs_library::sha256_hex("steam:1147940"), OWNER)
            .unwrap()
            .unwrap();
        assert_eq!(record.established, Established::FirstLaunch);
        assert_eq!(record.game, "steam:1147940");
        // A record naming a prefix is not a native home.
        store
            .establish(
                &mygs_library::sha256_hex("steam:268910"),
                "steam:268910",
                OWNER,
                Location::StorePrefix {
                    store: "steam".into(),
                    prefix: "/p".into(),
                },
                Established::Install,
            )
            .unwrap();
        assert!(native_progress_home(&store, "268910", || Ok(real(root.path()))).is_err());
    }
    #[test]
    fn a_native_game_recorded_at_the_real_home_prepares_cloud_with_that_home() {
        // 3dSen regression: the record names the real HOME, so the core's Cloud roots
        // come from it instead of a refusal with native_progress_relocated.
        use mygs_library::progress::{Established, Location, OWNER, Store};
        let root = tempfile::tempdir().unwrap();
        let store = Store::at(root.path().join("progress"));
        let recorded = real(root.path());
        store
            .establish(
                &mygs_library::sha256_hex("steam:1147940"),
                "steam:1147940",
                OWNER,
                Location::Home(recorded.clone()),
                Established::Migration,
            )
            .unwrap();
        let native = crate::core_reference::ReferenceMapping {
            content_path: root.path().join("content"),
            compat_data_path: None,
            native_roots: None,
            compat_tool: None,
            shared: Vec::new(),
        };
        let mapped = native_reference(&native, &store, "1147940", || {
            panic!("an existing record is read, never re-established")
        })
        .unwrap();
        assert_eq!(mapped.native_roots, Some(recorded));
        assert_eq!(mapped.content_path, native.content_path);
        // The wire mapping carries the roots to the session coordinator.
        assert!(serde_json::to_value(&mapped).unwrap()["nativeRoots"]["config"].is_string());
        let proton = crate::core_reference::ReferenceMapping {
            compat_data_path: Some(root.path().join("prefix")),
            ..native
        };
        let unchanged = native_reference(&proton, &store, "268910", || unreachable!()).unwrap();
        assert!(unchanged.native_roots.is_none());
        assert!(
            serde_json::to_value(&unchanged)
                .unwrap()
                .get("nativeRoots")
                .is_none()
        );
    }
    #[test]
    fn the_game_sees_the_core_steam_files_under_its_real_home() {
        if !Path::new("/usr/bin/bwrap").is_file() {
            eprintln!("skipped: needs bwrap");
            return;
        }
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let runtime = root.path().join("runtime");
        std::fs::create_dir_all(runtime.join("native/sdk64")).unwrap();
        let account = root.path().join("accounts/76561198000000000");
        std::fs::create_dir_all(account.join(".steam")).unwrap();
        symlink(runtime.join("native/sdk64"), account.join(".steam/sdk64")).unwrap();
        let roots = real(root.path());
        std::fs::create_dir_all(roots.home.join(".steam")).unwrap();
        symlink("/official/linux64", roots.home.join(".steam/sdk64")).unwrap();
        let game = root.path().join("game.sh");
        std::fs::write(
            &game,
            "#!/bin/sh\nprintf '%s\\n%s\\n' \"$HOME\" \"$(readlink -f \"$HOME/.steam/sdk64\")\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&game, std::fs::Permissions::from_mode(0o755)).unwrap();
        let client = PreparedClient {
            environment: BTreeMap::from([("HOME".into(), account.to_string_lossy().into_owned())]),
            native_home: Some(NativeHome {
                roots: roots.clone(),
                core_home: account,
                bwrap: "/usr/bin/bwrap".into(),
            }),
            ..Default::default()
        };
        let mut env = BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
        client.apply_environment(&mut env);
        let (executable, args) = client.wrap_game(&game, &[]).unwrap();
        let output = std::process::Command::new(executable)
            .args(args)
            .env_clear()
            .envs(&env)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8(output.stdout).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines[0], roots.home.to_string_lossy());
        assert_eq!(lines[1], runtime.join("native/sdk64").to_string_lossy());
        assert_eq!(
            std::fs::read_link(roots.home.join(".steam/sdk64")).unwrap(),
            Path::new("/official/linux64")
        );
    }
    #[tokio::test]
    async fn installation_lease_survives_parent_handoff_and_cleanup_releases_it() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let writer = || {
            std::process::Command::new("flock")
                .args(["-n", "-E", "73"])
                .arg(root.path().join("app-620.lock"))
                .arg("true")
                .status()
                .unwrap()
                .success()
        };
        // Another test thread's forked child can hold a copy of a released lease until it execs.
        let freed = || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while !writer() {
                if std::time::Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            true
        };
        let mut prepared = PreparedClient {
            installation: Some(
                crate::installation_lease::InstallationLease::acquire(root.path(), "620").unwrap(),
            ),
            ..Default::default()
        };
        assert!(!writer());
        let running = prepared.installation.take();
        prepared.stop().await.unwrap();
        assert!(
            !writer(),
            "parent cleanup must not release a transferred running-game lease"
        );
        drop(running);
        assert!(freed());
        prepared.installation = Some(
            crate::installation_lease::InstallationLease::acquire(root.path(), "620").unwrap(),
        );
        prepared.stop().await.unwrap();
        assert!(freed(), "cancelled preparation must release its lease");
    }
    #[test]
    fn legacy_receivers_never_start_a_cloud_transfer_inside_the_guard_deadline() {
        use crate::standalone::cloud::{CloudState, CloudStatus};
        assert!(
            legacy_cloud_status(&CloudStatus {
                state: CloudState::Disabled,
                reason: None
            })
            .is_ok()
        );
        for state in [
            CloudState::UpToDate,
            CloudState::PendingUpload,
            CloudState::Syncing,
            CloudState::Unavailable,
        ] {
            assert!(
                legacy_cloud_status(&CloudStatus {
                    state,
                    reason: None
                })
                .unwrap_err()
                .to_string()
                .contains("Update the MyGS receiver")
            );
        }
    }
    #[test]
    fn only_live_same_user_steam_executables_count() {
        let d = tempfile::tempdir().unwrap();
        let process = d.path().join("123");
        std::fs::create_dir(&process).unwrap();
        std::os::unix::fs::symlink("/usr/lib/steam/steamwebhelper", process.join("exe")).unwrap();
        assert!(!running_in(d.path(), unsafe { libc::geteuid() }));
        std::fs::remove_file(process.join("exe")).unwrap();
        std::os::unix::fs::symlink("/usr/lib/steam/steam", process.join("exe")).unwrap();
        assert!(running_in(d.path(), unsafe { libc::geteuid() }));
        assert!(!running_in(d.path(), unsafe { libc::geteuid() } + 1));
    }
    #[tokio::test]
    async fn cleanup_failure_is_sticky_and_keeps_the_content_lease() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut runtime = crate::standalone::Runtime::spawn(&crate::standalone::RuntimeConfig {
            binary: "/bin/true".into(),
            root: root.path().join("core"),
            home: root.path().join("home"),
        })
        .await
        .unwrap();
        assert!(runtime.stop().await);
        runtime.fail_cleanup_proof_for_fixture();
        let mut prepared = PreparedClient {
            runtime: Some(runtime),
            installation: Some(
                crate::installation_lease::InstallationLease::acquire(root.path(), "620").unwrap(),
            ),
            ..Default::default()
        };
        assert!(prepared.stop().await.is_err());
        assert!(prepared.stop().await.is_err());
        assert!(prepared.runtime.is_some() && prepared.installation.is_some());
        let writer = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.path().join("app-620.lock"))
            .unwrap();
        assert_ne!(
            unsafe {
                libc::flock(
                    std::os::fd::AsRawFd::as_raw_fd(&writer),
                    libc::LOCK_EX | libc::LOCK_NB,
                )
            },
            0
        );
    }
}
