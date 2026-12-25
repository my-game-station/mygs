//! In-process launch resolution: Steam recipes, Epic runner JSON, built-in store recipes
//! (`store_launch`) and extension `launch.plan`.
use super::extension::SharedSupervisor;
use super::files::read_beneath;
use super::page::{PageOf, PageTarget, Viewer, create_writable};
use super::page_standard::effective;
#[path = "launch_standard.rs"]
mod standard_launch;
use super::{Entry, HostLibrary, InProcessLibrary};
use crate::host_daemon::settings_control::Roots as SettingsRoots;
use crate::resolver::{LaunchRequest, ResolveError, ResolvedLaunch, SessionKind, SessionPlan};
use anyhow::{Context, Result, bail, ensure};
use mss_session::{Game, ProcessVisibility};
use mygs_extension::protocol::Roots;
use mygs_extension::protocol::{CONTROLLER_KINDS, LIVE, LaunchParams, LaunchPlan};
use mygs_page::Description;
use mygs_store_contract::{StoreError, codes};
use serde_json::{Map, Value, json};
use standard_launch::*;
use std::collections::BTreeMap;
use std::path::Path;

const PROFILE_LIMIT: u64 = 1 << 20;

/// A paired device asked for an answer only the owner gives (`owner-only`).
#[derive(Debug)]
pub struct OwnerOnly;

impl std::fmt::Display for OwnerOnly {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(mygs_store_contract::codes::OWNER_ONLY)
    }
}

impl std::error::Error for OwnerOnly {}

impl HostLibrary {
    pub(crate) fn launch_data_home(&self) -> &Path {
        &self.inputs.data_home
    }

    /// Owner-only preparation hint from the selected installed copy's trusted recipe.
    /// This reads paths and settings; it never prepares a core or changes progress.
    pub fn steam_environment(&self, id: &str, compatibility_root: &Path) -> Result<Value> {
        let Some(game) = self
            .steam
            .iter()
            .find(|game| game.id == id && game.installed)
        else {
            return Ok(Value::Null);
        };
        let Some(launch) = game.launch.as_ref() else {
            return Ok(Value::Null);
        };
        let Some(prefix) = launch.env.get("STEAM_COMPAT_DATA_PATH") else {
            return Ok(Value::Null);
        };
        let settings = mygs_runners::game_settings(compatibility_root, id)?;
        if settings.environment_id.is_some() || launch.env.contains_key("MYGS_ENVIRONMENT_ID") {
            return Ok(Value::Null);
        }
        ensure!(
            launch
                .executable
                .file_name()
                .is_some_and(|name| name == "proton"),
            "Steam Windows runtime is unavailable"
        );
        let source = Path::new(prefix);
        if !source.is_dir() {
            return Ok(Value::Null);
        }
        Ok(
            json!({"gameId":id,"sourceId":game.app_id,"sourceDir":source.canonicalize()?,
            "runnerPath":launch.executable,"runnerKind":"proton","runnerProvenance":"selected-installation-recipe","requiresCopy":true}),
        )
    }

    /// Resolve `request.game_id` (a `/mygs/v1` id) to a `Game` and its session needs.
    pub async fn resolve_launch(
        &self,
        request: LaunchRequest<'_>,
        clients: &Path,
    ) -> Result<ResolvedLaunch> {
        // shortcut: without the shared library an extension launch has no page cache and is
        // refused; only the daemon's `InProcessResolver` launches extension games.
        self.launch_target(&request)?
            .resolve(request, clients, &self.inputs.data_home, None)
            .await
    }

    /// The title of a game that can be played locally: a ready entry (the daemon's
    /// `start-local-game` rule). `None` otherwise.
    pub fn local_launch_title(&self, id: &str) -> Option<String> {
        // The launch button itself is checked with the page (`check_launch_action`).
        if let Some(ext) = self.launcher_ext(id) {
            let e = &self.extensions[ext];
            return (!e.meta.disabled && e.available).then(|| e.meta.name.clone());
        }
        let entry = self
            .entries
            .iter()
            .find(|e| e.game_id == id && e.game.launch_ready)?;
        Some(entry.game.name.clone())
    }

    pub fn local_installer_title(&self, id: &str) -> Option<String> {
        self.local
            .iter()
            .find(|g| g.library_game().id == id && g.installer_session.is_some())
            .map(|g| g.name.clone())
    }

    /// The part of a resolution that needs the library. It only looks the game up: what may take
    /// long (a Windows setup, an adapter's `launch.plan`) runs without the library lock.
    pub(crate) fn launch_target(&self, request: &LaunchRequest<'_>) -> Result<LaunchTarget> {
        let Some(entry) = self
            .entries
            .iter()
            .find(|e| e.game_id == request.game_id)
            .cloned()
        else {
            if self.is_disabled_game(request.game_id) {
                return Err(ResolveError::ExtensionDisabled.into());
            }
            if let Some(entry) = self.launcher_entry(request.game_id) {
                return self.launcher_target(entry, request);
            }
            bail!("invalid-launch");
        };
        if !request.local
            && request
                .launch_action
                .is_some_and(crate::launch_resolver::owner_route_action)
        {
            return Err(OwnerOnly.into());
        }
        ensure!(
            request.runtime_runner_id.is_none()
                || (request.local
                    // Launch runs through the host's own Steam/Epic code.
                    && matches!(
                    entry.game.source.as_str(),
                    crate::resolver::STEAM_SOURCE | "local" | crate::resolver::EPIC_SOURCE
                )),
            "Runtime retry is owner-local only for Windows games"
        );
        ensure!(
            request.runtime_runner_id.is_none() || request.launch_action != Some("installer"),
            "Installer sessions keep their selected runtime"
        );
        ensure!(
            request.launch_action.is_none()
                || match entry.game.source.as_str() {
                    // Launch runs through the host's own Steam/Epic code.
                    crate::resolver::STEAM_SOURCE => request
                        .launch_action
                        .is_some_and(crate::launch_resolver::recovery_action),
                    "local" => request.local && request.launch_action == Some("installer"),
                    // "Update and play" is the host's own step before a launch.
                    // Launch runs through the host's own Steam/Epic code.
                    crate::resolver::EPIC_SOURCE => request.launch_action.is_some_and(|action| {
                        action == mygs_store_epic::PLAY_OFFLINE
                            || crate::launch_resolver::epic_cloud_action(action)
                    }),
                    _ => true,
                },
            "invalid-launch-action"
        );
        let installer = entry.game.source == "local"
            && request.local
            && request.launch_action == Some("installer");
        if !entry.game.launch_ready
            && !installer
            && matches!(
                entry.game.readiness_reason.as_str(),
                codes::NOT_INSTALLED | codes::INSTALLATION_NOT_READY
            )
            && let Some(refusal) =
                crate::launch_resolver::launch_refusal(&entry.game.readiness_reason)
        {
            return Err(refusal.into());
        }
        ensure!(
            entry.game.launch_ready || installer,
            "invalid-launch: {}",
            entry.game.readiness_reason
        );
        // Launch runs through the host's own Steam/Epic code.
        if entry.game.source == crate::resolver::STEAM_SOURCE {
            let steam = self
                .steam
                .iter()
                .find(|s| s.id == entry.game_id)
                .context("unknown-game")?;
            return Ok(LaunchTarget::Steam {
                entry: Box::new(entry),
                steam: Box::new(steam.clone()),
                root: self.inputs.steam_root(),
            });
        }

        if entry.game.source == "local" {
            let local = self
                .local
                .iter()
                .find(|l| l.key == entry.game.source_id)
                .context("unknown-game")?;
            return Ok(LaunchTarget::Local {
                local: Box::new(local.clone()),
                entry: Box::new(entry),
                installer,
            });
        }
        // Launch runs through the host's own Steam/Epic code.
        if entry.game.source == crate::resolver::EPIC_SOURCE {
            if !entry.game.installed {
                return Err(StoreError::new(
                    mygs_store_contract::ErrorCategory::Storage,
                    codes::NOT_INSTALLED,
                    "Install this game first",
                )
                .into());
            }
            return Ok(LaunchTarget::Epic {
                entry: Box::new(entry),
                root: self.inputs.epic_root(),
            });
        }
        if !self.extensions.contains_key(&entry.game.source)
            && let Some((stores, store)) = self.contract_store(&entry.game.source)
        {
            // A launch action names one of the store's routes; the store's facts check it.
            return Ok(LaunchTarget::Store {
                entry: Box::new(entry),
                stores,
                store,
            });
        }
        let Some(ext) = self.extensions.get(&entry.game.source) else {
            bail!("unknown-game");
        };
        ensure!(ext.available, "extension-unavailable");
        let page = |of| self.page_target(of).map_err(|r| anyhow::anyhow!(r.code));
        let pages = Box::new((
            page(PageOf::Game(&entry.game_id))?,
            page(PageOf::Extension(&entry.game.source))?,
        ));
        let mut roots = ext.roots.clone();
        // A store-type extension's game lives in the game location MyGS chose for it.
        roots.games.extend(
            self.store_games
                .get(&entry.game.source)
                .into_iter()
                .flatten()
                .filter(|g| g.id == entry.game.source_id)
                .flat_map(|g| g.installations.iter().map(|i| i.path.clone())),
        );
        Ok(LaunchTarget::Extension {
            entry: Box::new(entry),
            supervisor: ext.supervisor.clone(),
            roots,
            recomp_folders: ext.roots_override.clone(),
            pages,
        })
    }
}

fn ensure_extension_folders(
    roots: &Roots,
    recomp_folders: Option<&(std::path::PathBuf, std::path::PathBuf)>,
) -> Result<()> {
    // Native extensions keep into_game's own checks; only a recomp requires every folder.
    let Some((install, data)) = recomp_folders else {
        return Ok(());
    };
    let missing = !roots.install.is_dir()
        || !roots.data.is_dir()
        || roots.games.iter().any(|folder| !folder.is_dir())
        || !install.is_dir()
        || !data.is_dir();
    if !missing {
        return Ok(());
    }
    Err(
        crate::launch_resolver::launch_refusal(codes::GAME_FOLDER_MISSING)
            .expect("known launch refusal")
            .into(),
    )
}

/// An adapter's `client-required` (its store's own launcher is missing) becomes the host's
/// typed refusal, keeping the adapter's error as the cause.
fn client_required(error: anyhow::Error) -> anyhow::Error {
    let missing = error
        .downcast_ref::<mygs_extension::adapter::AdapterError>()
        .is_some_and(|e| e.code == codes::CLIENT_REQUIRED);
    match crate::launch_resolver::launch_refusal(codes::CLIENT_REQUIRED).filter(|_| missing) {
        Some(refusal) => error.context(refusal),
        None => error,
    }
}

#[cfg(test)]
fn local_launch_recipe(
    local: &mygs_library::local::LocalGame,
    game_id: &str,
    root: &Path,
    environments: &mygs_runners::EnvironmentStore,
) -> Result<mygs_runners::LaunchRecipe> {
    local_launch_recipe_attempt(local, game_id, root, environments, None, &|| false)
}

/// How a local game (with `installer`, its installer) starts. Blocking: it may prepare or copy
/// the game's Windows setup for another compatibility tool, until `stopped`.
fn local_launch(
    local: &mygs_library::local::LocalGame,
    game_id: &str,
    installer: bool,
    root: &Path,
    runtime_runner_id: Option<&str>,
    stopped: &dyn Fn() -> bool,
) -> Result<ResolvedLaunch> {
    let environments = mygs_runners::EnvironmentStore::from_home()?;
    let recipe = if installer {
        local_installer_recipe(local, root, &environments)?
    } else {
        local_launch_recipe_attempt(
            local,
            game_id,
            root,
            &environments,
            runtime_runner_id,
            stopped,
        )?
    };
    let game = Game {
        process_visibility: ProcessVisibility::Private,
        id: game_id.to_owned(),
        name: local.name.clone(),
        executable: recipe.executable,
        args: recipe.args,
        cwd: Some(recipe.cwd),
        env: recipe.env,
    };
    let mut session = SessionPlan::local();
    if recipe.proton_without_steam_input && !installer {
        session
            .applied
            .insert(PROTON_WITHOUT_STEAM_INPUT.into(), json!(true));
    }
    Ok(ResolvedLaunch { game, session })
}

fn local_launch_recipe_attempt(
    local: &mygs_library::local::LocalGame,
    game_id: &str,
    root: &Path,
    environments: &mygs_runners::EnvironmentStore,
    runtime_runner_id: Option<&str>,
    stopped: &dyn Fn() -> bool,
) -> Result<mygs_runners::LaunchRecipe> {
    let options = mygs_runners::game_settings(root, game_id)?;
    let mut args = local.args.clone();
    args.extend(options.extra_args.clone());
    if local.platform == mygs_library::local::LocalPlatform::Native {
        ensure!(
            runtime_runner_id.is_none(),
            "Runtime retry requires a Windows game"
        );
        return Ok(mygs_runners::LaunchRecipe {
            executable: local.executable.clone(),
            args,
            cwd: local.cwd.clone(),
            env: options.environment().into_iter().collect(),
            proton_without_steam_input: false,
        });
    }
    let environment_id = options
        .environment_id
        .clone()
        .or(local.environment_id.clone())
        .context("Windows game requires an environment")?;
    let program = WindowsProgram {
        executable: &local.executable,
        args: &args,
        cwd: &local.cwd,
    };
    windows_recipe(
        program,
        game_id,
        &environment_id,
        root,
        environments,
        runtime_runner_id,
        Some(stopped),
    )
}

struct WindowsProgram<'a> {
    executable: &'a Path,
    args: &'a [String],
    cwd: &'a Path,
}

/// A Windows program through the game's compatibility tool (its own settings, else the
/// shared default), in its environment `environment_id`. With `prepare`, an environment bound
/// to another tool is prepared for this one first (`EnvironmentStore::prepare_for_launch`).
fn windows_recipe(
    program: WindowsProgram<'_>,
    game_id: &str,
    environment_id: &str,
    root: &Path,
    environments: &mygs_runners::EnvironmentStore,
    runtime_runner_id: Option<&str>,
    prepare: Option<&dyn Fn() -> bool>,
) -> Result<mygs_runners::LaunchRecipe> {
    if runtime_runner_id.is_none() {
        let stopped = prepare.unwrap_or(&|| false);
        mygs_runners::move_before_launch(root, environments, game_id, environment_id, stopped);
    }
    let options = mygs_runners::game_settings(root, game_id)?;
    let shared = options.effective_runtime(root)?;
    let shared = mygs_runners::with_attempt_runner(shared, runtime_runner_id)?;
    let runner = compat_runner(&shared)?;
    if let Some(stopped) = prepare {
        environments
            .prepare_for_launch(environment_id, &runner, &shared, stopped)
            .map_err(tool_missing)?;
    }
    environments
        .check_runner(environment_id, &runner)
        .map_err(tool_missing)?;
    if environments.record(environment_id)?.lease.is_some() {
        return Err(StoreError::new(
            mygs_store_contract::ErrorCategory::Conflict,
            codes::BUSY,
            "Windows environment is in use",
        )
        .into());
    }
    windows_program(
        program,
        &shared,
        &runner,
        environment_id,
        environments,
        options.components.clone(),
        options.environment(),
    )
}

/// The resolved tool of these settings; resolution never downloads.
fn compat_runner(shared: &mygs_runners::CompatibilityConfig) -> Result<mygs_runners::Runner> {
    shared
        .resolve(&shared.catalogue()?)
        .map_err(tool_missing)?
        .context("Windows games require Wine or Proton")
}

/// A selected tool that is not on disk becomes the typed refusal; the cause stays below it.
fn tool_missing(error: anyhow::Error) -> anyhow::Error {
    if error.downcast_ref::<mygs_runners::ToolMissing>().is_none() {
        return error;
    }
    error.context(StoreError::new(
        mygs_store_contract::ErrorCategory::Conflict,
        codes::RUNTIME_REQUIRED,
        "Compatibility tool missing",
    ))
}

/// The version `game` is pinned to when it is not installed, whatever store the game is
/// from. A pin is a path, so nothing is scanned for it.
pub(crate) fn missing_pin(
    root: &Path,
    game: &str,
) -> Result<Option<mygs_runners::CompatibilityConfig>> {
    let settings = mygs_runners::game_settings(root, game)?;
    let shared = settings
        .environment_id
        .as_deref()
        .is_some_and(mygs_runners::shared_environment);
    Ok(settings.runtime.filter(|pin| {
        !shared
            && pin.version != "latest"
            && pin
                .resolve(&[])
                .is_err_and(|e| e.is::<mygs_runners::ToolMissing>())
    }))
}

/// A launch any store refused because a tool is not installed carries the one code for it.
/// `recipe` is the program a Steam scan chose: Steam asks for a setup of its own when that is
/// gone, and here it is the game's pinned version that went.
fn tool_refusal(
    error: anyhow::Error,
    (root, game): (&Path, &str),
    recipe: Option<&Path>,
) -> anyhow::Error {
    use mygs_store_steam::policy::LaunchRequirement;
    let pin_gone = || {
        missing_pin(root, game)
            .ok()
            .flatten()
            .is_some_and(|pin| recipe == Some(Path::new(&pin.version)))
    };
    if error.is::<StoreError>() {
        error
    } else if error.downcast_ref() == Some(&LaunchRequirement::IndependentEnvironment) && pin_gone()
    {
        tool_missing(error.context(mygs_runners::ToolMissing))
    } else {
        tool_missing(error)
    }
}

/// Why a Steam game has no way to start, as the scan left it.
fn no_steam_recipe(steam: &mygs_store_steam::steam::SteamGame) -> anyhow::Error {
    let error = anyhow::anyhow!("owned-launch-recipe-required");
    if steam.reason == codes::RUNTIME_REQUIRED {
        return tool_missing(error.context(mygs_runners::ToolMissing));
    }
    error
}

/// The tool a compat job's programs run with: the shared default (a job belongs to no game).
pub(crate) fn job_runner(root: &Path) -> Result<mygs_runners::Runner> {
    compat_runner(&job_settings(root)?)
}

fn job_settings(root: &Path) -> Result<mygs_runners::CompatibilityConfig> {
    let mut shared = mygs_runners::CompatibilityConfig::load(root)?;
    (shared.esync, shared.fsync) = (true, true);
    Ok(shared)
}

/// A compat job's command prefix (the tool and its arguments before `placeholder`, the job's
/// program) and the variables that put it in environment `environment_id`. No lease check:
/// the job holds the environment's lease itself (`extension_environments::hold`).
pub(crate) fn compat_command(
    root: &Path,
    environments: &mygs_runners::EnvironmentStore,
    environment_id: &str,
    placeholder: &Path,
    cwd: &Path,
) -> Result<(Vec<String>, BTreeMap<String, String>)> {
    let shared = job_settings(root)?;
    let runner = compat_runner(&shared)?;
    environments.check_runner(environment_id, &runner)?;
    let recipe = windows_program(
        WindowsProgram {
            executable: placeholder,
            args: &[],
            cwd,
        },
        &shared,
        &runner,
        environment_id,
        environments,
        None,
        Vec::new(),
    )?;
    let mut command = vec![recipe.executable.to_string_lossy().into_owned()];
    command.extend(recipe.args);
    // Without arguments the program is the last word; what precedes it is the prefix.
    ensure!(
        command.pop().as_deref() == Some(&*placeholder.to_string_lossy()),
        "compatibility command does not end with the program"
    );
    Ok((command, recipe.env))
}

/// `program` through `runner` in environment `environment_id`, with the owner's variables.
fn windows_program(
    program: WindowsProgram<'_>,
    shared: &mygs_runners::CompatibilityConfig,
    runner: &mygs_runners::Runner,
    environment_id: &str,
    environments: &mygs_runners::EnvironmentStore,
    components: Option<mygs_runners::ComponentSettings>,
    owner_env: Vec<(String, String)>,
) -> Result<mygs_runners::LaunchRecipe> {
    use mygs_runners::{ProtonContext, RunnerKind, WindowsLaunchRequest};
    let mut environment = environments.load(environment_id)?;
    if let Some(components) = components {
        environment.components = components;
    }
    let umu = if runner.kind == RunnerKind::Proton {
        Some(mygs_runners::resolve_umu(shared)?)
    } else {
        None
    };
    let mut recipe = mygs_runners::resolve_windows_launch(WindowsLaunchRequest {
        libexec: mygs_library::programs::libexec(),
        overlays_root: environments.runtime_overlays(),
        executable: program.executable,
        args: program.args,
        cwd: program.cwd,
        runner,
        environment: &environment,
        proton: umu.as_deref().map(|executable| ProtonContext::Umu {
            executable,
            game_id: "umu-default",
            store: None,
        }),
        env: Default::default(),
        esync: shared.esync,
        fsync: shared.fsync,
    })?;
    recipe.env.extend(owner_env);
    recipe
        .env
        .insert("MYGS_ENVIRONMENT_ID".into(), environment.id);
    Ok(recipe)
}

/// The shared environment a `launch.plan` or `job.plan` names by `key`: its scoped id and root.
/// Refused when the manifest does not declare the key or the host has not made the environment.
pub(crate) fn shared_environment(
    manifest: &mygs_extension::manifest::Manifest,
    made: &BTreeMap<String, std::path::PathBuf>,
    key: &str,
) -> Result<(String, std::path::PathBuf)> {
    ensure!(
        manifest.declares_environment(key),
        "the plan names an undeclared environment {key:?}"
    );
    let root = made
        .get(key)
        .with_context(|| format!("environment {key:?} is not ready"))?;
    Ok((
        super::extension_environments::environment_id(&manifest.id, key),
        root.clone(),
    ))
}

/// An extension game whose `launch.plan` asked for a compatibility tool: MyGS picks the tool by
/// its normal rules and gives the game its own environment (prefix), made on first launch. A
/// game saved earlier with a shared one keeps it; no new game gets one.
pub(crate) fn compat_game(
    mut game: Game,
    root: &Path,
    environments: &mygs_runners::EnvironmentStore,
    stopped: &dyn Fn() -> bool,
) -> Result<(Game, bool)> {
    // One Windows setup per game: a new game gets its own, never an extension's
    // shared one; a game already saved with a shared one keeps it.
    let environment_id = match mygs_runners::game_settings(root, &game.id)?.environment_id {
        Some(id) => id,
        None => {
            let id = format!("game-{}", game.id.get(..16).unwrap_or(&game.id));
            if environments.record(&id).is_err() {
                environments.create(&id, mygs_runners::WindowsArch::Win64)?;
            }
            // Only this field: another setting may have changed since the read.
            mygs_runners::update_game_settings(root, &game.id, |settings| {
                settings.environment_id.get_or_insert(id);
                Ok(())
            })?
            .environment_id
            .context("the game's environment was not recorded")?
        }
    };
    let cwd = game.cwd.clone().context("launch plan without a folder")?;
    let program = WindowsProgram {
        executable: &game.executable,
        args: &game.args,
        cwd: &cwd,
    };
    let recipe = windows_recipe(
        program,
        &game.id,
        &environment_id,
        root,
        environments,
        None,
        Some(stopped),
    )?;
    game.executable = recipe.executable;
    game.args = recipe.args;
    game.cwd = Some(recipe.cwd);
    game.env.extend(recipe.env);
    game.validate_session_environment()?;
    Ok((game, recipe.proton_without_steam_input))
}

fn local_installer_recipe(
    local: &mygs_library::local::LocalGame,
    root: &Path,
    environments: &mygs_runners::EnvironmentStore,
) -> Result<mygs_runners::LaunchRecipe> {
    use mygs_runners::{CompatibilityConfig, InstallerStore, ProtonContext, RunnerKind};
    let id = local
        .installer_session
        .as_deref()
        .context("No installer session")?;
    let session = InstallerStore::new(root.to_owned()).load(id)?;
    environments.check_runner(&session.environment_id, &session.runner)?;
    let record = environments.record(&session.environment_id)?;
    ensure!(
        record
            .lease
            .as_ref()
            .is_some_and(|lease| lease.operation_id == id
                && lease.operation == mygs_runners::EnvironmentOperation::Installer),
        "Installer environment ownership was lost"
    );
    let shared = CompatibilityConfig::load(root)?;
    let umu = if session.runner.kind == RunnerKind::Proton {
        Some(mygs_runners::resolve_umu(&shared)?)
    } else {
        None
    };
    let mut recipe = mygs_runners::resolve_installer_launch(
        mygs_library::programs::libexec(),
        &session,
        &record.profile,
        umu.as_deref().map(|executable| ProtonContext::Umu {
            executable,
            game_id: "umu-default",
            store: None,
        }),
        &[],
        Default::default(),
        environments.runtime_overlays(),
        &shared,
    )?;
    recipe
        .env
        .insert("MYGS_ENVIRONMENT_ID".into(), session.environment_id);
    recipe
        .env
        .insert("MYGS_INSTALLER_SESSION".into(), session.id);
    Ok(recipe)
}

/// A launch action that fixes the route for one launch: `standalone[-cloud-*]` or
/// `steam-client` (the fallback prompt's "Play through Steam").
fn launch_action_route(action: Option<&str>) -> Option<mygs_store_steam::policy::Backend> {
    use mygs_store_steam::policy::Backend;
    match action? {
        "steam-client" => Some(Backend::Hybrid),
        action if action == "standalone" || action.starts_with("standalone-cloud-") => {
            Some(Backend::Standalone)
        }
        _ => None,
    }
}

/// Read-only Steam routing facts and the installation they were read from. Shared by
/// launch resolution and the early launch check, so both decide the same route.
fn steam_route_facts(
    entry: &Entry,
    steam: &mygs_store_steam::steam::SteamGame,
    root: &Path,
    compatibility_root: &Path,
) -> Result<(
    mygs_store_steam::policy::RouteFacts,
    mygs_store_steam::installation::Installation,
)> {
    let launch = steam
        .launch
        .as_ref()
        .ok_or_else(|| no_steam_recipe(steam))?;
    let installation = mygs_store_steam::installation::inspect_installation(
        root,
        &steam.app_id,
        &steam.directory,
    )?;
    let prefix = launch
        .env
        .get("STEAM_COMPAT_DATA_PATH")
        .map(std::path::PathBuf::from);
    let install = mygs_store_steam::progress::Install {
        steam_installed: installation.manager == mygs_store_steam::installation::Manager::Steam,
        tool: prefix.as_ref().map(|_| launch.executable.clone()),
        prefix,
        environment_id: mygs_runners::game_settings(compatibility_root, &entry.game_id)?
            .environment_id,
    };
    let store = mygs_library::progress::Store::from_home()?;
    let mut facts = mygs_store_steam::client::route_facts(
        root,
        &steam.app_id,
        &entry.game_id,
        &install,
        &store,
    )?;
    if no_backup_space(&store, &entry.game_id, facts.location.as_ref(), &install)? {
        facts.no_backup_space = true;
    }
    facts.update_pending = installation.update_pending();
    Ok((facts, installation))
}

/// Standalone in Steam's prefix backs it up first; without room the client plays it.
fn no_backup_space(
    store: &mygs_library::progress::Store,
    game_id: &str,
    location: Option<&mygs_store_steam::progress::Location>,
    install: &mygs_store_steam::progress::Install,
) -> Result<bool> {
    if mygs_store_steam::client::steam_tool_fact(location, install)
        == mygs_store_steam::policy::ToolFact::SteamToolReady
        && let Some(mygs_store_steam::progress::Location::SteamPrefix { prefix }) = location
        && let Some(tool) = &install.tool
        && crate::operations::progress::steam_prefix_backup(
            store.get(game_id, mygs_library::progress::OWNER)?.as_ref(),
            prefix,
            tool,
        )
        .is_some()
    {
        return Ok(!crate::operations::progress::Backups::from_home()
            .and_then(|backups| backups.fits(&mygs_library::progress::user_data_subtree(prefix)))
            .unwrap_or(false));
    }
    Ok(false)
}

/// The Steam store's progress facts (`ProgressReader`), read as the launch above reads them.
pub fn steam_progress_facts(
    game_id: &str,
    install: &mygs_store_steam::progress::Install,
) -> Result<mygs_store_steam::ProgressFacts> {
    let store = mygs_library::progress::Store::from_home()?;
    let location = mygs_store_steam::progress::current(
        &store,
        game_id,
        install,
        &mygs_store_steam::native_saves::NativeRoots::current()?,
    )?;
    Ok(mygs_store_steam::ProgressFacts {
        no_backup_space: no_backup_space(&store, game_id, location.as_ref(), install)?,
        location,
    })
}

/// What an early launch check found: local reads only. It never contacts a
/// store, starts a core, signs in or changes saves.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchCheck {
    pub route: Option<&'static str>,
    pub plan: Option<crate::launch_progress::Plan>,
    /// Stable codes: `not_installed`, `not_ready`, `installation_unavailable` (missing,
    /// changed or still downloading), a Steam route blocker or a launch requirement code.
    pub blockers: Vec<String>,
    pub update: bool,
    /// What MyGS can do before Play when the game cannot start yet.
    pub setup: Option<super::setup_plan::SetupPlan>,
    /// A Steam game whose install scripts have not run yet: Play runs them first.
    pub first_setup: bool,
}

/// The inputs of an early check, taken under the library lock and checked without it.
pub(crate) enum CheckTarget {
    Unknown,
    Plain(Box<Entry>),
    Steam {
        entry: Box<Entry>,
        steam: Box<mygs_store_steam::steam::SteamGame>,
        root: std::path::PathBuf,
    },
    /// A built-in store's game, checked through `Store::readiness`.
    Store {
        entry: Box<Entry>,
        stores: std::sync::Arc<crate::host_daemon::store_registry::StoreRegistry>,
        store: mygs_store_contract::StoreId,
    },
}

impl HostLibrary {
    /// The store game behind a library id: its library source and the store's own id.
    pub(crate) fn store_game(&self, id: &str) -> Option<(String, String)> {
        let entry = self.entries.iter().find(|e| e.game_id == id)?;
        Some((entry.game.source.clone(), entry.game.source_id.clone()))
    }

    /// Whether the library lists the game as installed on this host.
    pub(crate) fn installed(&self, id: &str) -> bool {
        self.entries
            .iter()
            .any(|e| e.game_id == id && e.game.installed)
    }

    pub(crate) fn check_target(&self, id: &str) -> CheckTarget {
        let Some(entry) = self.entries.iter().find(|e| e.game_id == id).cloned() else {
            return CheckTarget::Unknown;
        };
        if !self.extensions.contains_key(&entry.game.source)
            && let Some((stores, store)) = self.contract_store(&entry.game.source)
        {
            return CheckTarget::Store {
                entry: Box::new(entry),
                stores,
                store,
            };
        }
        match self.steam.iter().find(|s| s.id == id) {
            // Launch runs through the host's own Steam/Epic code.
            Some(steam) if entry.game.source == "steam" => CheckTarget::Steam {
                entry: Box::new(entry),
                steam: Box::new(steam.clone()),
                root: self.inputs.steam_root(),
            },
            _ => CheckTarget::Plain(Box::new(entry)),
        }
    }
}

/// Snake-case code of a Steam route blocker.
fn blocker_code(blocker: mygs_store_steam::policy::Blocker) -> &'static str {
    use mygs_store_steam::policy::Blocker;
    match blocker {
        Blocker::PlayerChoice => "player_choice",
        Blocker::GameRequirement => "game_requirement",
        Blocker::NoSession => "steam_session_rejected_or_missing",
        Blocker::ClientRunning => "steam_client_running",
        Blocker::FailedBefore => "standalone_failed_before",
        Blocker::SteamToolMissing => "steam_tool_missing",
        Blocker::NoBackupSpace => "no_backup_space",
        Blocker::UpdatePending => "update_pending",
        Blocker::SteamAppCopy => "steam_app_copy",
    }
}

/// The route a check reports, with its blockers. A route to the client is ready but
/// names why standalone was not chosen; a launch requirement is not ready.
pub fn route_check(
    route: std::result::Result<
        mygs_store_steam::policy::Route,
        mygs_store_steam::policy::LaunchRequirement,
    >,
    client_running: bool,
) -> LaunchCheck {
    use crate::launch_progress::Plan;
    use mygs_store_steam::policy::Route;
    match route {
        Ok(Route::Standalone | Route::StandaloneClosingSteam) => LaunchCheck {
            route: Some("standalone"),
            plan: Some(Plan::SteamStandalone),
            ..LaunchCheck::default()
        },
        Ok(Route::SteamClient(blocker)) => LaunchCheck {
            route: Some("steam_client"),
            plan: Some(Plan::SteamClient {
                running: client_running,
            }),
            blockers: vec![blocker_code(blocker).into()],
            ..LaunchCheck::default()
        },
        Err(requirement) => LaunchCheck {
            blockers: vec![requirement.code().into()],
            // Only a refused route waits for Steam's update; the client route applies it.
            update: requirement == mygs_store_steam::policy::LaunchRequirement::UpdateRequired,
            ..LaunchCheck::default()
        },
    }
}

pub(crate) fn check(target: CheckTarget) -> LaunchCheck {
    let entry = match &target {
        CheckTarget::Unknown => {
            return LaunchCheck {
                blockers: vec!["not_installed".into()],
                ..LaunchCheck::default()
            };
        }
        CheckTarget::Plain(entry)
        | CheckTarget::Steam { entry, .. }
        | CheckTarget::Store { entry, .. } => entry,
    };
    if !entry.game.installed {
        return LaunchCheck {
            blockers: vec!["not_installed".into()],
            ..LaunchCheck::default()
        };
    }
    if let CheckTarget::Store {
        entry,
        stores,
        store,
    } = &target
    {
        let blockers = super::store_launch::check_blockers(stores, store, &entry.game.source_id);
        let mut check = match (blockers.is_empty(), entry.game.launch_ready) {
            (true, true) => LaunchCheck {
                route: Some("local"),
                plan: Some(crate::launch_progress::Plan::Plain),
                ..LaunchCheck::default()
            },
            (true, false) => LaunchCheck {
                blockers: vec!["not_ready".into()],
                ..LaunchCheck::default()
            },
            (false, _) => LaunchCheck {
                blockers,
                ..LaunchCheck::default()
            },
        };
        let name = stores
            .declared(store.as_str())
            .map(|(identity, _)| identity.name)
            .unwrap_or_else(|_| store.to_string());
        check.setup = super::setup_plan::plan(store.as_str(), &name, &check, false);
        return check;
    }
    let CheckTarget::Steam { entry, steam, root } = &target else {
        return if entry.game.launch_ready {
            LaunchCheck {
                route: Some("local"),
                plan: Some(crate::launch_progress::Plan::Plain),
                ..LaunchCheck::default()
            }
        } else {
            LaunchCheck {
                blockers: vec!["not_ready".into()],
                ..LaunchCheck::default()
            }
        };
    };
    if steam.launch.is_none() {
        return LaunchCheck {
            blockers: vec!["not_ready".into()],
            setup: super::setup_plan::steam_without_launch(
                mygs_store_steam::standalone::package::core_installed(),
            ),
            ..LaunchCheck::default()
        };
    }
    let facts = mygs_store_steam::ensure_installation_idle(root, &steam.app_id, &steam.directory)
        .and_then(|()| mygs_runners::CompatibilityConfig::root_from_home())
        .and_then(|compatibility| steam_route_facts(entry, steam, root, &compatibility));
    let (facts, _installation) = match facts {
        Ok(found) => found,
        Err(error) => {
            mygs_library::log::line(
                "launch-check",
                &format!("steam facts unavailable: {error:#}"),
            );
            return LaunchCheck {
                blockers: vec!["installation_unavailable".into()],
                ..LaunchCheck::default()
            };
        }
    };
    let mut check = route_check(
        mygs_store_steam::policy::route(&facts),
        facts.official == mygs_store_steam::policy::Official::Running,
    );
    let support = super::setup_plan::steam_needs_core(
        &check,
        mygs_store_steam::standalone::package::core_installed(),
    );
    check.setup = super::setup_plan::plan(crate::resolver::STEAM_STORE, "Steam", &check, support);
    check.first_setup = check.route.is_some()
        && steam
            .launch
            .as_ref()
            .and_then(|launch| launch.setup.as_ref())
            .is_some_and(|setup| !setup.scripts.is_empty())
        && mygs_store_steam::install_script::pending(root, &steam.app_id);
    check
}

/// `supported`: the pad kinds the game accepts (`controller_support`).
fn apply_controller_settings(
    session: &mut SessionPlan,
    config: &Path,
    game_id: &str,
    supported: Vec<myinput::arrival::EmulatorKind>,
) {
    // The owner's controller choices. Unreadable settings fall back like unset values.
    let game = mygs_runners::game_settings(config, game_id).ok();
    let host = mygs_runners::CompatibilityConfig::load(config).ok();
    session.reserve_pads = game.as_ref().and_then(|s| s.reserve_controllers);
    // Per game only: a host-wide value stored before it is ignored.
    session.virtual_pad = game
        .as_ref()
        .and_then(|s| s.virtual_pad.as_deref())
        .and_then(myinput::output::virtual_pad);
    // Automatic: the list comes after the emulator's plan, before the pad held.
    session.supported_pads = supported;
    session.pad_substitutions = host.as_ref().and_then(|h| h.pad_substitutions) != Some(false);
    session.pad_mouse_hold = game
        .as_ref()
        .and_then(|s| s.pad_mouse_hold)
        .or_else(|| host.as_ref().and_then(|h| h.pad_mouse_hold))
        .unwrap_or_default();
}

/// The owner's controller choices, then Steam Input's (`follow_steam_input`) for a MyGS copy
/// of a Steam game: a Steam-app copy shares the library id but answers Steam Input itself.
fn controller_choices(
    session: &mut SessionPlan,
    roots: &SettingsRoots,
    game_id: &str,
    supported: Vec<myinput::arrival::EmulatorKind>,
) {
    apply_controller_settings(session, &roots.config, game_id, supported);
    let mygs_copy = session.applied.get("steam_client_owned") == Some(&json!(false));
    let learned = || {
        crate::controller_support::read(&crate::controller_support::path(
            &mygs_library::layout::data(&roots.data),
        ))
    };
    let steam_input = mygs_copy && crate::controller_support::uses_steam_input(&learned(), game_id);
    follow_steam_input(session, steam_input);
}

/// A game the stand-in saw use Steam Input is shown the player's own pad family (spec
/// "Calls made"): Automatic's list gives way. A type the owner or the pad notice chose
/// (`virtual_pad`) still wins. The held family is `emulator_for`'s: a pad MyInput has no
/// emulator for gets a DualSense when it has motion (a Steam Deck), else Plain.
fn follow_steam_input(session: &mut SessionPlan, steam_input: bool) {
    if steam_input {
        session.supported_pads.clear();
    }
}

/// The Steam stand-in's action layout files, for a MyGS copy only (the Steam app answers its
/// own). The config is picked for the first player's pad family. No player is seated while
/// the launch resolves (local pads are taken over and stream pads join after it), so the
/// family is the one this launch will present: the game's chosen virtual pad, else Automatic's
/// single kind for the game. Steam Input games are shown the player's own family, so a game
/// with several kinds gets the Xbox One config.
fn steam_input_layouts(
    resolved: &mut ResolvedLaunch,
    controllers: Option<&mygs_library::controllers::Controllers>,
    data_home: &Path,
) {
    use mygs_library::controllers::Device;
    use myinput::arrival::EmulatorKind as K;
    let applied = &resolved.session.applied;
    if applied.get("steam_client_owned") != Some(&json!(false)) {
        return;
    }
    let Some(install) = applied.get("steam_install_path").and_then(|v| v.as_str()) else {
        return;
    };
    let Ok(runtime) = mygs_store_steam::standalone::RuntimeConfig::runtime_root(data_home) else {
        return;
    };
    let kind = resolved
        .session
        .virtual_pad
        .or(match resolved.session.supported_pads[..] {
            [one] => Some(one),
            _ => None,
        });
    let family = kind.map(|kind| match kind {
        K::Dualsense | K::DualsenseEdge => Device::Dualsense,
        K::Dualshock4 => Device::Dualshock4,
        K::Xbox => Device::Xbox,
        K::Xbox360 => Device::Xbox360,
        K::SwitchPro => Device::SwitchPro,
        K::Plain => Device::Generic,
    });
    let env = mygs_store_steam::steam_input_layouts::environment(
        controllers,
        Path::new(install),
        &runtime,
        family,
    );
    resolved.game.env.extend(env);
}

/// `claimed`: the `steam_shared_app:<app>` requirements an installed extension maintains in
/// the game's shared environment. Steam neither fetches those apps nor runs their scripts.
fn record_steam_setup(
    session: &mut SessionPlan,
    launch: &mygs_store_steam::steam::SteamLaunch,
    manager: mygs_store_steam::installation::Manager,
) {
    let missing = &launch.missing_shared;
    if manager == mygs_store_steam::installation::Manager::Mygs && !missing.is_empty() {
        session
            .applied
            .insert(crate::resolver::STEAM_MISSING_SHARED.into(), json!(missing));
    }
    if let Some(setup) = &launch.setup {
        session
            .applied
            .insert(crate::resolver::STEAM_INSTALL_SCRIPTS.into(), json!(setup));
    }
}

/// A launch half resolved under the library lock.
pub(crate) enum LaunchTarget {
    Local {
        entry: Box<Entry>,
        local: Box<mygs_library::local::LocalGame>,
        installer: bool,
    },
    Steam {
        entry: Box<Entry>,
        steam: Box<mygs_store_steam::steam::SteamGame>,
        root: std::path::PathBuf,
    },
    Epic {
        entry: Box<Entry>,
        root: std::path::PathBuf,
    },
    /// A built-in store's game: its recipe comes from the store contract.
    Store {
        entry: Box<Entry>,
        stores: std::sync::Arc<crate::host_daemon::store_registry::StoreRegistry>,
        store: mygs_store_contract::StoreId,
    },
    Extension {
        entry: Box<Entry>,
        supervisor: SharedSupervisor,
        roots: Roots,
        /// The recomp's stored `{install}` and `{data}`, which stay unavailable when missing.
        recomp_folders: Option<(std::path::PathBuf, std::path::PathBuf)>,
        /// The game page and the extension page.
        pages: Box<(PageTarget, PageTarget)>,
    },
}

/// `session.applied` key: MyGS runs the Windows game through Proton itself, not through the
/// Steam client app, so it has no Steam Input (`mygs_runners::LaunchRecipe::proton_without_steam_input`).
/// `resolve` removes it before the session leaves the host.
const PROTON_WITHOUT_STEAM_INPUT: &str = "proton_without_steam_input";

impl LaunchTarget {
    /// Finish the resolution; for an extension this calls the adapter (no library lock held).
    /// Every streamed recipe gets one host-owned SDL allow list naming the emulators the host
    /// creates; local play keeps the recipe's own environment.
    /// `library` is the shared library the target came from: an extension launch reads its
    /// pages through it.
    pub(crate) async fn resolve(
        self,
        request: LaunchRequest<'_>,
        clients: &Path,
        data: &Path,
        library: Option<&InProcessLibrary>,
    ) -> Result<ResolvedLaunch> {
        let settings = SettingsRoots {
            profile: clients.parent().unwrap_or(clients).into(),
            config: mygs_runners::CompatibilityConfig::root_from_home()?,
            data: data.into(),
        };
        let entry = match &self {
            Self::Local { entry, .. }
            | Self::Steam { entry, .. }
            | Self::Epic { entry, .. }
            | Self::Store { entry, .. }
            | Self::Extension { entry, .. } => entry,
        };
        let supported = crate::controller_support::for_game(
            &mygs_library::layout::data(data),
            request.game_id,
            &entry.game,
        );
        let reported_controllers = entry.game.controllers.clone();
        let recipe = match &self {
            Self::Steam { steam, .. } => steam.launch.as_ref().map(|l| l.executable.clone()),
            _ => None,
        };
        let mut resolved = self
            .resolve_recipe(request, clients, &settings, library)
            .await
            .map_err(|error| {
                let game = (settings.config.as_path(), request.game_id);
                tool_refusal(error, game, recipe.as_deref())
            })?;
        // Host-only: never reaches the session.
        let proton = resolved
            .session
            .applied
            .remove(PROTON_WITHOUT_STEAM_INPUT)
            .is_some();
        // The guardian inherits the host's environment under the recipe's (launch_guard.rs).
        let inherited = std::env::var_os(crate::controller_support::PREFER_SDL).is_some();
        if crate::controller_support::prefer_sdl(
            &mut resolved.game.env,
            &supported,
            proton,
            inherited,
        ) {
            mygs_library::log::line(
                "launch",
                "PROTON_PREFER_SDL set: no PlayStation pad support",
            );
        }
        controller_choices(&mut resolved.session, &settings, request.game_id, supported);
        steam_input_layouts(&mut resolved, reported_controllers.as_ref(), &settings.data);
        resolved.session.controller_layouts =
            crate::controller_layouts::for_game(&mygs_library::layout::data(data), request.game_id);
        if !request.local {
            let list = resolved.game.env.entry(SDL_ALLOW_LIST.into()).or_default();
            *list = with_emulator_ids(list);
            let render = game_render(&settings, &request, &resolved.game.env);
            if !render.is_default() {
                resolved.session.applied.insert(
                    crate::resolver::GAME_RENDER.into(),
                    serde_json::to_value(render)?,
                );
            }
        }
        Ok(resolved)
    }
    async fn resolve_recipe(
        self,
        request: LaunchRequest<'_>,
        clients: &Path,
        settings: &SettingsRoots,
        library: Option<&InProcessLibrary>,
    ) -> Result<ResolvedLaunch> {
        let resolved_values = launch_values(settings, &request);
        let (entry, supervisor, mut roots, recomp_folders, pages) = match self {
            Self::Local {
                entry,
                local,
                installer,
            } => {
                let (root, runner) = (
                    settings.config.clone(),
                    request.runtime_runner_id.map(str::to_owned),
                );
                let stop = super::store_launch::PrepareStop::within(
                    crate::admission::PREPARATION_DEADLINE,
                );
                let _stop_on_drop = stop.stop_on_drop();
                let resolved = tokio::task::spawn_blocking(move || {
                    use mygs_store_contract::StopSignal;
                    let (id, stopped) = (&entry.game_id, || stop.stopped());
                    local_launch(&local, id, installer, &root, runner.as_deref(), &stopped)
                })
                .await
                .context("Launch preparation stopped")??;
                mygs_library::log::stage(
                    "resolve",
                    &format!("backend={:?}", resolved.session.kind),
                );
                return store_standard(resolved, settings, &request, &resolved_values);
            }
            Self::Steam { entry, steam, root } => {
                mygs_store_steam::ensure_installation_idle(&root, &steam.app_id, &steam.directory)?;
                let launch = steam
                    .launch
                    .as_ref()
                    .ok_or_else(|| no_steam_recipe(&steam))?;
                let compatibility_root = &settings.config;
                let (mut facts, installation) =
                    steam_route_facts(&entry, &steam, &root, compatibility_root)?;
                if let Some(choice) = launch_action_route(request.launch_action) {
                    facts.choice = Some(choice);
                }
                // The only route decision for this launch; preparation reads it frozen.
                let mut route = mygs_store_steam::policy::route(&facts)?;
                // Close the idle Steam app first. When it does not close in time this
                // launch is treated as beside a busy one: a MyGS copy asks to close Steam.
                if route == mygs_store_steam::policy::Route::StandaloneClosingSteam
                    && !mygs_store_steam::steam_app::close(
                        &mygs_store_steam::steam_app::System::host()?,
                    )
                    .await
                {
                    facts.official_idle = false;
                    route = mygs_store_steam::policy::route(&facts)?;
                }
                let backend = route.backend();
                mygs_library::log::stage(
                    "resolve",
                    &format!(
                        "store=steam app={} route={route:?} install_owner={:?}",
                        steam.app_id, installation.manager
                    ),
                );
                // Blocking: it may prepare the environment for a changed compatibility tool.
                let (recipe, root, game_id, runner) = (
                    launch.clone(),
                    compatibility_root.to_path_buf(),
                    entry.game_id.clone(),
                    request.runtime_runner_id.map(str::to_owned),
                );
                let stop = super::store_launch::PrepareStop::within(
                    crate::admission::PREPARATION_DEADLINE,
                );
                let _stop_on_drop = stop.stop_on_drop();
                let launch = tokio::task::spawn_blocking(move || {
                    use mygs_store_contract::StopSignal;
                    mygs_store_steam::steam::with_compatibility_for_launch(
                        &recipe,
                        &root,
                        &game_id,
                        runner.as_deref(),
                        backend,
                        &|| stop.stopped(),
                    )
                })
                .await
                .context("Launch preparation stopped")??;
                if backend == mygs_store_steam::policy::Backend::Standalone
                    && !launch.env.contains_key("MYGS_ENVIRONMENT_ID")
                    && let Some(mygs_store_steam::progress::Location::SteamPrefix { prefix }) =
                        facts.location.clone()
                {
                    let (game_id, game) =
                        // Launch runs through the host's own Steam/Epic code.
                        (entry.game_id.clone(), format!("steam:{}", steam.app_id));
                    let tool = launch.executable.clone();
                    tokio::task::spawn_blocking(move || {
                        crate::operations::progress::before_standalone_in_steam_prefix(
                            &mygs_library::progress::Store::from_home()?,
                            &crate::operations::progress::Backups::from_home()?,
                            &game_id,
                            &game,
                            &prefix,
                            &tool,
                        )
                    })
                    .await
                    .context("Save backup stopped")?
                    .context("Steam's progress could not be backed up before standalone play")?;
                }
                let client_owned = backend == mygs_store_steam::policy::Backend::Hybrid
                    && !launch.env.contains_key("MYGS_ENVIRONMENT_ID")
                    && installation.manager == mygs_store_steam::installation::Manager::Steam;
                let backend_name = match backend {
                    mygs_store_steam::policy::Backend::Hybrid => "hybrid",
                    mygs_store_steam::policy::Backend::Standalone => "standalone",
                };
                let mut env = launch.env.clone();
                env.insert(
                    "MYGS_STEAM_INSTALL_PATH".into(),
                    steam.directory.to_string_lossy().into_owned(),
                );
                env.insert("MYGS_STEAM_BACKEND".into(), backend_name.into());

                // Remote play adds the recipe's stream environment, as the daemon does.
                // `game.env` feeds both the direct and the guard launch; `resolve`
                // completes the SDL allow list.
                if !request.local {
                    env.extend(launch.stream_env.clone());
                }
                let game = Game {
                    process_visibility: launch.visibility,
                    id: steam.id.clone(),
                    name: steam.name.clone(),
                    executable: launch.executable.clone(),
                    args: launch.args.clone(),
                    cwd: Some(launch.cwd.clone()),
                    env,
                };
                // Launch runs through the host's own Steam/Epic code.
                let mut session = SessionPlan::steam();
                session
                    .applied
                    .insert("steam_install_path".into(), json!(steam.directory));
                session
                    .applied
                    .insert("steam_backend".into(), json!(backend_name));
                session
                    .applied
                    .insert("steam_client_owned".into(), json!(client_owned));
                record_steam_setup(&mut session, &launch, installation.manager);
                if mygs_store_steam::steam::proton_without_steam_input(&launch, backend) {
                    session
                        .applied
                        .insert(PROTON_WITHOUT_STEAM_INPUT.into(), json!(true));
                }
                if let Some(action) = request.launch_action
                    && !matches!(action, "standalone" | "steam-client")
                {
                    session.applied.insert(
                        "cloud_action".into(),
                        json!(action.strip_prefix("standalone-").unwrap_or(action)),
                    );
                }
                return store_standard(
                    ResolvedLaunch { game, session },
                    settings,
                    &request,
                    &resolved_values,
                );
            }
            Self::Epic { entry, root } => {
                mygs_library::log::stage("resolve", "store=epic backend=legendary");
                // Legendary only supplies JSON. MyGS starts the runner itself so its
                // guardian owns the game process and cleans up the complete session. The
                // host's own service resolves it, so no second service touches its jobs.
                let service = crate::host_daemon::stores::epic_service(&root)?;
                let recipe = service
                    .launch_recipe_for(
                        &entry.game.source_id,
                        request.runtime_runner_id,
                        request
                            .launch_action
                            .filter(|action| *action == mygs_store_epic::PLAY_OFFLINE),
                    )
                    .await?;
                // Launch runs through the host's own Steam/Epic code.
                let mut session = SessionPlan::epic();
                session
                    .applied
                    .insert("epic_app_name".into(), json!(entry.game.source_id));
                session
                    .applied
                    .insert("epic_state_root".into(), json!(service.root()));
                session
                    .applied
                    .insert("epic_install_path".into(), json!(recipe.install_path));
                if !recipe.requirements.is_empty() {
                    session.applied.insert(
                        "epic_requirements".into(),
                        serde_json::to_value(&recipe.requirements)?,
                    );
                }
                session
                    .applied
                    .insert("epic_offline".into(), json!(recipe.offline));
                if recipe.proton_without_steam_input {
                    session
                        .applied
                        .insert(PROTON_WITHOUT_STEAM_INPUT.into(), json!(true));
                }
                if let Some(prefix) = &recipe.prefix {
                    session.applied.insert("epic_prefix".into(), json!(prefix));
                }
                // Cloud saves of a Windows game sync before play; offline play keeps them here.
                if recipe.prefix.is_some()
                    && !recipe.offline
                    && mygs_store_epic::has_cloud_saves(service.root(), &entry.game.source_id)
                {
                    session.applied.insert("epic_cloud".into(), json!(true));
                    if let Some(action) = request
                        .launch_action
                        .filter(|action| crate::launch_resolver::epic_cloud_action(action))
                    {
                        session.applied.insert("cloud_action".into(), json!(action));
                    }
                }
                let game = Game {
                    process_visibility: ProcessVisibility::Private,
                    id: entry.game_id.clone(),
                    name: entry.game.name.clone(),
                    executable: recipe.executable,
                    args: recipe.args,
                    cwd: Some(recipe.cwd),
                    env: recipe.env,
                };
                game.validate_session_environment()?;
                return store_standard(
                    ResolvedLaunch { game, session },
                    settings,
                    &request,
                    &resolved_values,
                );
            }
            Self::Store {
                entry,
                stores,
                store,
            } => {
                let compat = super::store_launch::Compat {
                    config: settings.config.clone(),
                    environments: mygs_runners::EnvironmentStore::with_config_root(
                        settings.config.clone(),
                    )?,
                };
                // The host's launch preparation budget, as Cloud and Steam's first-run steps.
                let (game, proton) = super::store_launch::store_game(
                    stores,
                    store.clone(),
                    *entry,
                    request.launch_action.map(str::to_owned),
                    compat,
                    crate::admission::PREPARATION_DEADLINE,
                )
                .await?;
                let mut session = SessionPlan {
                    kind: SessionKind::Store(store),
                    ..SessionPlan::local()
                };
                if proton {
                    session
                        .applied
                        .insert(PROTON_WITHOUT_STEAM_INPUT.into(), json!(true));
                }
                return store_standard(
                    ResolvedLaunch { game, session },
                    settings,
                    &request,
                    &resolved_values,
                );
            }
            Self::Extension {
                entry,
                supervisor,
                roots,
                recomp_folders,
                pages,
            } => (entry, supervisor, roots, recomp_folders, pages),
        };
        mygs_library::log::stage(
            "resolve",
            &format!("backend=extension source={}", entry.game.source),
        );
        ensure_extension_folders(&roots, recomp_folders.as_ref())?;
        let profile = device_profile(clients, &request.client.id, &entry.game_id)?;
        let hello = supervisor.hello().await?;
        let mut legacy = BTreeMap::from_iter(display_standard(&request));
        if let Some(aspect) = request.target.and_then(|target| target.aspect) {
            legacy.insert("display.aspect".into(), serde_json::to_value(aspect)?);
        }
        for key in ["language", "player_name"] {
            if let Some(v) = profile
                .get(key)
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
            {
                legacy.insert(key.into(), json!(v));
            }
        }
        // The user's per-game controller pick, else the adapter's first preference.
        let controller = profile
            .get("controller")
            .and_then(Value::as_str)
            .filter(|k| CONTROLLER_KINDS.contains(k))
            .map(str::to_owned)
            .or_else(|| hello.controllers.first().map(|c| c.kind.clone()));
        if let Some(kind) = &controller {
            legacy.insert("input.controller".into(), json!(kind));
        }
        // Device-wide player settings come from the extension page, so they stay device-wide
        // (sheet 2.8); a variant is checked against the game page before `launch.plan`.
        let (values, page) = if hello.has("page") {
            let library = library.context("extension-unavailable")?;
            let viewer = Viewer {
                client: &request.client.id,
                paired: false,
            };
            library
                .launch_page_values(
                    &pages.0,
                    &pages.1,
                    viewer,
                    clients,
                    profile,
                    request.launch_action,
                )
                .await?
        } else {
            ensure!(request.launch_action.is_none(), ResolveError::LaunchAction);
            (BTreeMap::new(), Description::default())
        };
        let mut session = SessionPlan {
            kind: SessionKind::Extension,
            ..SessionPlan::local()
        };
        let context = standard_context(&request, &session, None);
        let mut resolved_values = resolved_values;
        let hdr_setting = resolved_values
            .get("display.hdr")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !request.local {
            // Source HDR is still an SDR offer until the capture route can carry it.
            resolved_values.insert("display.hdr".into(), Value::Bool(false));
        }
        let (mut source, mygs) = effective(&page, &resolved_values, &context);
        if !request.local {
            source.insert("display.hdr".into(), Value::Bool(false));
        }
        let mut standard = source.clone();
        standard.extend(legacy);
        let params = LaunchParams {
            game: entry.game.source_id.clone(),
            standard,
            values,
            capture: "gamescope".into(),
            play: if request.local { "local" } else { "stream" }.into(),
            controllers: controller.into_iter().collect(),
            variant: request.launch_action.map(str::to_owned),
        };
        let mut params = serde_json::to_value(params)?;
        if hello.protocol >= 3
            && let Some(device) = supervisor.device()
        {
            params["device"] = serde_json::to_value(device)?;
        }
        // Protocol 3: the owner's inputs and the build to run (a trial before the current one).
        let mut build = None;
        if hello.protocol >= 3
            && let Some(source) = pages.0.v3.clone()
        {
            let (config, game_id) = (pages.0.config.clone(), entry.game_id.clone());
            let settings = tokio::task::spawn_blocking(move || -> Result<_> {
                let settings = mygs_runners::game_settings(&config, &game_id)?;
                if super::game_inputs::first_missing(&source, &settings).is_some() {
                    return Err(StoreError::new(
                        mygs_store_contract::ErrorCategory::Storage,
                        codes::NOT_INSTALLED,
                        "Choose the required game input first",
                    )
                    .into());
                }
                Ok(settings)
            })
            .await??;
            params["inputs"] = serde_json::to_value(&settings.inputs)?;
            if let Some(profile) = super::game_profiles::applied(&pages.0)
                .await
                .map_err(|r| anyhow::anyhow!("{}: {}", r.code, r.message))?
            {
                params["profile"] = serde_json::to_value(profile)?;
            }
            if let Some(record) = &settings.builds
                && let Some(dir) = super::game_builds::active_dir(record)
            {
                params["build_dir"] = serde_json::to_value(&dir)?;
                build = Some((dir, record.trial.clone()));
            }
        }
        let reply = supervisor
            .call("launch.plan", params)
            .await
            .map_err(client_required)?;
        let plan: LaunchPlan =
            serde_json::from_value(reply).context("invalid launch.plan reply")?;
        plan.validate_protocol(hello.protocol)?;
        let (exit_codes, saves) = (plan.exit_codes.clone(), plan.saves.clone());
        // Every player's kind needs an implemented output; there is no silent fallback.
        myinput::output::session_output(&plan.controllers)
            .context("launch.plan asks for controllers MyGS cannot present")?;
        let kind = plan.controllers.first().map_or("generic", String::as_str);
        // A stored profile that cannot be read or is invalid is logged and skipped inside `effective`; the
        // identity default applies.
        let explicit = plan.controller_profile.is_some();
        let controller_profile = match plan.controller_profile.clone() {
            Some(value) => {
                let profile = serde_json::from_value::<myinput::mapping::Profile>(value)
                    .context("invalid extension controller profile")?;
                crate::controller_layouts::validate_profile(&profile)
                    .context("invalid extension controller profile")?;
                profile
            }
            None => super::controller_profiles::ControllerProfiles::new(clients).effective(
                &request.client.id,
                &entry.game_id,
                &entry.game.source,
                kind,
            ),
        };
        session.source_hdr = !request.local
            && crate::extension_hdr::source_hdr(
                plan.hdr,
                request
                    .target
                    .and_then(|target| target.quality)
                    .is_some_and(|offer| offer.hdr),
                hdr_setting,
            );
        session.live = hello.has(LIVE);
        session.standard_output = output(&source, &mygs, &plan.applied)?;
        session.source_output_locked = source_locks_mode(&page, &context, &source, &plan.applied);
        validate_source_mode(&session.standard_output, &request)?;
        let injection = launch_injection(settings, &mygs, &context)?;
        session.controllers = plan.controllers.clone();
        session.controller_profile = controller_profile;
        session.controller_profile_explicit = explicit;
        session.metrics = hello
            .metrics
            .iter()
            .map(|m| (m.key.clone(), m.min_interval_ms))
            .collect();
        let compatibility_root = settings.config.clone();
        let compat = plan.compat.is_some();
        // Captured before `into_game` consumes the plan.
        let shared = match plan.compat.as_ref().and_then(|c| c.environment.as_deref()) {
            Some(key) => Some(shared_environment(
                supervisor.manifest(),
                &supervisor.environments(),
                key,
            )?),
            None => None,
        };
        // A store extension's Proton game is a Proton launch MyGS runs itself; an emulator's
        // Proton keeps its pads as they are.
        let store = supervisor
            .manifest()
            .roles()
            .contains(&mygs_extension::manifest::Role::Store);
        let stop = super::store_launch::PrepareStop::within(crate::admission::PREPARATION_DEADLINE);
        let _stop_on_drop = stop.stop_on_drop();
        let (game, proton) = tokio::task::spawn_blocking(move || -> Result<(Game, bool)> {
            if let Some((dir, _)) = &build {
                roots.builds.push(dir.clone());
            }
            // A launcher installed in the shared environment runs as an installed program.
            if let Some((_, environment)) = &shared {
                roots.games.push(environment.clone());
            }
            create_writable(&plan.writable, &roots)?;
            let extra_args =
                mygs_runners::game_settings(&compatibility_root, &entry.game_id)?.extra_args;
            roots.generated = super::page_jobs::generated::read(&roots);
            if let Some((dir, _)) = &build {
                roots
                    .generated
                    .extend(super::page_jobs::generated::read_build(dir));
            }
            let mut game = plan.into_game(&entry.game_id, &entry.game.name, &roots)?;
            attach_declarations(&mut game, &exit_codes, &saves)?;
            game.args.extend(extra_args);
            // The launch guard finishes the trial from this launch's outcome.
            if let Some((_, Some(trial))) = build {
                game.env.insert(super::game_builds::TRIAL_ENV.into(), trial);
            }
            let mut proton = false;
            if compat {
                let environments =
                    mygs_runners::EnvironmentStore::with_config_root(compatibility_root.clone())?;
                (game, proton) = compat_game(game, &compatibility_root, &environments, &|| {
                    mygs_store_contract::StopSignal::stopped(&stop)
                })?;
            }
            Ok((game, proton && store))
        })
        .await??;
        if proton {
            session
                .applied
                .insert(PROTON_WITHOUT_STEAM_INPUT.into(), json!(true));
        }
        let mut launch = ResolvedLaunch { game, session };
        apply_injection(&mut launch, injection);
        Ok(launch)
    }
}

fn attach_declarations(
    game: &mut Game,
    exit_codes: &BTreeMap<i32, String>,
    saves: &[std::path::PathBuf],
) -> Result<()> {
    if !exit_codes.is_empty() {
        game.env.insert(
            crate::game_exit::EXIT_CODES_ENV.into(),
            serde_json::to_string(exit_codes)?,
        );
    }
    if !saves.is_empty() {
        game.env.insert(
            crate::game_exit::SAVES_ENV.into(),
            serde_json::to_string(saves)?,
        );
    }
    Ok(())
}

/// The display standard settings (STANDARD.md 6.1). A stream sends `display.hide_cursor: true`
/// (the capture must not show the host's pointer). It omits `fullscreen`: the
/// emulator keeps its own window. Local launches default to fullscreen.
fn display_standard(request: &LaunchRequest<'_>) -> Map<String, Value> {
    let mut map = Map::new();
    if request.local {
        let fullscreen = request.target.and_then(|t| t.fullscreen).unwrap_or(true);
        map.insert("fullscreen".into(), json!(fullscreen));
        if let Some(hide_cursor) = request.target.and_then(|t| t.hide_cursor) {
            map.insert("display.hide_cursor".into(), json!(hide_cursor));
        }
    } else {
        map.insert("display.hide_cursor".into(), json!(true));
    }
    map
}

/// `settings` of `clients/<uuid>/games/<id>.json` (`{version:1,settings{},cheats{}}`); empty
/// when the device has no profile for the game. Old profiles may use an upper-case uuid folder.
fn device_profile(clients: &Path, client: &str, game: &str) -> Result<Map<String, Value>> {
    ensure!(
        crate::feature::is_uuid_any_case(client),
        "invalid trusted client UUID"
    );
    // One shared rule for which folder is this device's, so the routes and the launch path
    // always read and write the same one (an existing upper-case folder is not shadowed).
    let folder = super::profiles::client_dir(clients, client);
    let folder = folder
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(client);
    let relative = format!("{folder}/games/{game}.json");
    let Some(bytes) = read_beneath(clients, &relative, PROFILE_LIMIT) else {
        // Absent is fine (no profile yet); a present file that cannot be read is not.
        ensure!(
            clients.join(&relative).symlink_metadata().is_err(),
            "profile-unreadable: {relative} is not a regular file of 1 to {PROFILE_LIMIT} bytes"
        );
        return Ok(Map::new());
    };
    let value: Value = serde_json::from_slice(&bytes).context("profile-corrupt")?;
    ensure!(value["version"] == 1, "profile-corrupt");
    Ok(match &value["settings"] {
        Value::Object(settings) => settings.clone(),
        Value::Null => Map::new(),
        _ => bail!("profile-corrupt"),
    })
}

const SDL_ALLOW_LIST: &str = "SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT";

/// The Plain emulator (`myinput::LinuxInjector`): evdev's default uinput id.
const PLAIN_ID: (u16, u16) = (0x1234, 0x5678);

/// Appends the emulated controller ids to a recipe's SDL allow list when
/// missing, so a game never hides the controllers the host creates for it. The ids only
/// steer SDL: a real pad with the same id stays out of the game's device view.
pub(crate) fn with_emulator_ids(value: &str) -> String {
    let missing: Vec<String> = [
        myinput::virtual_dualsense::DUALSENSE_ID,
        myinput::virtual_dualsense::DUALSENSE_EDGE_ID,
        myinput::virtual_dualshock4::DUALSHOCK4_ID,
        myinput::virtual_switch_pro::SWITCH_PRO_ID,
        myinput::virtual_xbox::VIRTUAL_XBOX_ID,
        myinput::XBOX_360_ID,
        PLAIN_ID,
    ]
    .map(|(vendor, product)| format!("0x{vendor:04x}/0x{product:04x}"))
    .into_iter()
    .filter(|id| !value.split(',').any(|e| e.trim().eq_ignore_ascii_case(id)))
    .collect();
    if missing.is_empty() {
        return value.to_owned();
    }
    let kept = value.trim().trim_end_matches(',').trim_end();
    let mut out = kept.to_owned();
    for id in missing {
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(&id);
    }
    out
}

#[cfg(test)]
#[path = "launch_tests.rs"]
mod tests;
