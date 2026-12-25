//! Owner-local registration and installer sessions. Every installer uses LocalPlay's
//! guardian/admission path; this module never starts Wine or a setup process itself.
use super::{Shared, control, lock};
use anyhow::{Context, Result, bail, ensure};
use mygs_library::local::{self, LocalGame, LocalPlatform};
use mygs_runners::{
    EnvironmentStore, InstallerKind, InstallerSession, InstallerState, InstallerStore, RunnerKind,
    WindowsArch,
};
use mygs_store_contract::{ErrorCategory, StoreError, codes};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

fn operations() -> &'static tokio::sync::Mutex<()> {
    static OPS: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    OPS.get_or_init(Default::default)
}
fn text<'a>(request: &'a Map<String, Value>, key: &str) -> Result<&'a str> {
    request
        .get(key)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .with_context(|| format!("{key} is required"))
}
fn optional<'a>(request: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>> {
    match request.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(v)) if !v.is_empty() => Ok(Some(v)),
        _ => bail!("Invalid {key}"),
    }
}
fn path(request: &Map<String, Value>, key: &str) -> Result<PathBuf> {
    let path = PathBuf::from(text(request, key)?);
    ensure!(
        path.is_absolute()
            && path.as_os_str().len() <= 4096
            && !path
                .components()
                .any(|v| matches!(v, std::path::Component::ParentDir)),
        "Choose an absolute path"
    );
    Ok(path)
}
fn args(request: &Map<String, Value>) -> Result<Vec<String>> {
    Ok(match request.get("args") {
        Some(v) => serde_json::from_value(v.clone()).context("Arguments must be a list")?,
        None => vec![],
    })
}
fn new_id() -> Result<String> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
struct Registry {
    games: PathBuf,
    root: PathBuf,
    environments: EnvironmentStore,
    installers: InstallerStore,
}
impl Registry {
    fn for_shared(shared: &Shared) -> Result<Self> {
        let games = shared.options.library.local_games.clone();
        let root = games
            .parent()
            .context("Local library has no directory")?
            .to_owned();
        Ok(Self {
            games,
            environments: EnvironmentStore::with_config_root(root.clone())?,
            installers: InstallerStore::new(root.clone()),
            root,
        })
    }
    fn game(&self, id: &str) -> Result<LocalGame> {
        local::load(&self.games)?
            .into_iter()
            .find(|g| g.library_game().id == id && g.installer_session.is_none())
            .context("Local game is not registered")
    }
    fn pending(&self, id: &str) -> Result<LocalGame> {
        local::load(&self.games)?
            .into_iter()
            .find(|g| g.installer_session.as_deref() == Some(id))
            .context("Installer registration is missing")
    }
    /// One Windows setup per game: a new game never takes another game's.
    fn ensure_unshared(&self, environment: &str) -> Result<()> {
        ensure!(
            !mygs_runners::shared_environment(environment)
                && !local::load(&self.games)?
                    .iter()
                    .any(|game| game.environment_id.as_deref() == Some(environment)),
            "Another game uses this Windows setup"
        );
        Ok(())
    }
    fn add(&self, request: &Map<String, Value>) -> Result<LocalGame> {
        let platform: LocalPlatform =
            serde_json::from_value(request.get("platform").cloned().unwrap_or(json!("native")))?;
        let mut game = LocalGame {
            key: new_id()?,
            name: text(request, "name")?.trim().into(),
            executable: path(request, "executable")?,
            cwd: path(request, "cwd")?,
            args: args(request)?,
            platform,
            environment_id: optional(request, "environmentId")?.map(str::to_owned),
            installer_session: None,
        };
        game.validate()?;
        ensure!(
            game.executable.is_file() && game.cwd.is_dir(),
            "Executable or working directory is missing"
        );
        if platform == LocalPlatform::Windows {
            if let Some(id) = &game.environment_id {
                self.ensure_unshared(id)?;
                self.environments.load(id)?.ensure_ready()?;
            } else {
                let env = self
                    .environments
                    .create(&format!("local-{}", game.key), WindowsArch::Win64)?;
                game.environment_id = Some(env.id);
            }
        }
        ensure!(
            game.library_game().launch_ready,
            "Native games must be executable"
        );
        local::add(&self.games, game.clone())?;
        Ok(game)
    }
    /// `game` with the fields `request` names changed, under `add`'s validation. The key
    /// (and so the library id) stays.
    fn update(&self, mut game: LocalGame, request: &Map<String, Value>) -> Result<LocalGame> {
        if let Some(name) = optional(request, "name")? {
            game.name = name.trim().into();
        }
        for (key, field) in [("executable", &mut game.executable), ("cwd", &mut game.cwd)] {
            if request.get(key).is_some_and(|value| !value.is_null()) {
                *field = path(request, key)?;
            }
        }
        if request.contains_key("args") {
            game.args = args(request)?;
        }
        if let Some(platform) = request.get("platform").filter(|value| !value.is_null()) {
            game.platform = serde_json::from_value(platform.clone())?;
        }
        if let Some(id) = optional(request, "environmentId")? {
            if game.environment_id.as_deref() != Some(id) {
                self.ensure_unshared(id)?;
            }
            game.environment_id = Some(id.to_owned());
        }
        // An explicit null: a new environment (a Windows game), or none.
        let fresh = request.get("environmentId").is_some_and(Value::is_null);
        if fresh {
            game.environment_id = None;
        }
        game.validate()?;
        ensure!(
            game.executable.is_file() && game.cwd.is_dir(),
            storage("Executable or working directory is missing")
        );
        if game.platform == LocalPlatform::Windows {
            let own = format!("local-{}", game.key);
            match &game.environment_id {
                None if fresh => {
                    let id = format!("local-{}", new_id()?);
                    game.environment_id =
                        Some(self.environments.create(&id, WindowsArch::Win64)?.id);
                }
                Some(id) => self.environments.load(id)?.ensure_ready()?,
                // The game's own environment, made when it first became a Windows game.
                None if self.environments.load(&own).is_ok() => game.environment_id = Some(own),
                None => {
                    game.environment_id =
                        Some(self.environments.create(&own, WindowsArch::Win64)?.id);
                }
            }
        }
        ensure!(
            game.library_game().launch_ready,
            "Native games must be executable"
        );
        local::update(&self.games, game.clone())?;
        Ok(game)
    }
    fn begin(&self, request: &Map<String, Value>) -> Result<(InstallerSession, LocalGame)> {
        let source = path(request, "source")?;
        ensure!(source.is_file(), "Installer media is missing");
        let kind = match source
            .extension()
            .and_then(|v| v.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("exe") => InstallerKind::Exe,
            Some("msi") => InstallerKind::Msi,
            _ => bail!("Choose an EXE or MSI from a folder or mounted disc"),
        };
        let target = optional(request, "gameId")?
            .map(|id| self.game(id))
            .transpose()?;
        ensure!(
            target
                .as_ref()
                .is_none_or(|g| g.platform == LocalPlatform::Windows),
            "Patches require a Windows game"
        );
        let settings = target
            .as_ref()
            .map(|g| mygs_runners::game_settings(&self.root, &g.library_game().id))
            .transpose()?
            .unwrap_or_default();
        let config = settings.effective_runtime(&self.root)?;
        let runners = config.catalogue()?;
        let runner = match optional(request, "runnerId")? {
            Some(id) => runners
                .into_iter()
                .find(|r| r.id.as_deref() == Some(id))
                .context("Selected runner is not installed")?,
            None => config
                .resolve(&runners)?
                .context("Install Wine or Proton in Compatibility first")?,
        };
        ensure!(
            runner.kind != RunnerKind::Native,
            "Installers require Wine or Proton"
        );
        let id = new_id()?;
        let target_env = settings
            .environment_id
            .as_deref()
            .or_else(|| target.as_ref().and_then(|g| g.environment_id.as_deref()));
        let selected_env = optional(request, "environmentId")?;
        ensure!(
            target.is_none() || target_env.is_some(),
            "The game needs its original Windows environment before patching"
        );
        ensure!(
            target.is_none() || selected_env.is_none() || selected_env == target_env,
            "A patch must use the game's environment"
        );
        if target.is_none()
            && let Some(id) = selected_env
        {
            self.ensure_unshared(id)?;
        }
        let environment_id = match target_env.or(selected_env) {
            Some(id) => {
                self.environments.load(id)?.ensure_ready()?;
                id.to_owned()
            }
            None => {
                self.environments
                    .create(&format!("local-{id}"), WindowsArch::Win64)?
                    .id
            }
        };
        let pending = LocalGame {
            key: format!("installer-{id}"),
            name: match &target {
                Some(g) => g.name.clone(),
                None => text(request, "name")?.trim().to_owned(),
            },
            executable: source.clone(),
            cwd: source
                .parent()
                .context("Installer has no directory")?
                .to_owned(),
            args: vec![],
            platform: LocalPlatform::Windows,
            environment_id: Some(environment_id.clone()),
            installer_session: Some(id.clone()),
        };
        pending.validate()?;
        let session = InstallerSession {
            id,
            game_id: target.map(|g| g.library_game().id),
            environment_id,
            source,
            kind,
            runner,
            state: InstallerState::Running,
            selected_executable: None,
        };
        let session = self.installers.begin(session, &self.environments)?;
        if let Err(error) = local::add(&self.games, pending.clone()) {
            let _ = self
                .installers
                .finish(&session.id, InstallerState::Failed, &self.environments);
            return Err(error);
        }
        Ok((session, pending))
    }
    fn finish(&self, request: &Map<String, Value>) -> Result<(InstallerSession, LocalGame)> {
        let id = text(request, "sessionId")?;
        let session = self.installers.load(id)?;
        ensure!(
            matches!(
                session.state,
                InstallerState::AwaitingExecutable
                    | InstallerState::Succeeded
                    | InstallerState::Failed
                    | InstallerState::Interrupted
            ),
            "Wait for the installer to finish before choosing the game"
        );
        let pending = self.pending(id)?;
        let executable = path(request, "executable")?;
        ensure!(
            executable.is_file()
                && executable != session.source
                && executable.canonicalize()?
                    != session
                        .source
                        .canonicalize()
                        .unwrap_or(session.source.clone()),
            "Select the installed game executable, not the installer"
        );
        ensure!(
            executable
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exe")),
            "Select a Windows game EXE"
        );
        let cwd = optional(request, "cwd")?
            .map(PathBuf::from)
            .unwrap_or_else(|| executable.parent().unwrap().to_owned());
        let mut game = match &session.game_id {
            Some(id) => self.game(id)?,
            None => pending.clone(),
        };
        game.name = optional(request, "name")?
            .unwrap_or(&game.name)
            .trim()
            .to_owned();
        game.executable = executable.clone();
        game.cwd = cwd;
        if request.contains_key("args") {
            game.args = args(request)?;
        }
        game.environment_id = Some(session.environment_id.clone());
        game.installer_session = None;
        game.validate()?;
        ensure!(
            game.library_game().launch_ready,
            "Selected executable or directory is missing"
        );
        ensure!(
            session.state != InstallerState::Succeeded
                || session.selected_executable.as_ref() == Some(&executable),
            "Installer already registered a different executable"
        );
        // Keep the complete explicit selection in the pending entry before advancing
        // the journal. A restart can finish registration without guessing an EXE.
        let mut intent = game.clone();
        intent.key = pending.key;
        intent.installer_session = Some(id.to_owned());
        local::update(&self.games, intent)?;
        let session = if matches!(
            session.state,
            InstallerState::AwaitingExecutable
                | InstallerState::Failed
                | InstallerState::Interrupted
        ) {
            self.installers.select_executable(id, executable)?
        } else {
            ensure!(
                session.selected_executable.as_ref() == Some(&executable),
                "Installer already registered a different executable"
            );
            session
        };
        let game = self
            .complete_registration(&session)?
            .context("Installer registration is missing")?;
        Ok((session, game))
    }
    fn complete_registration(&self, session: &InstallerSession) -> Result<Option<LocalGame>> {
        let Some(mut game) = local::load(&self.games)?
            .into_iter()
            .find(|game| game.installer_session.as_deref() == Some(&session.id))
        else {
            return Ok(None);
        };
        ensure!(
            session.state == InstallerState::Succeeded
                && session.selected_executable.as_ref() == Some(&game.executable),
            "Installer registration requires recovery"
        );
        let pending_key = game.key.clone();
        if let Some(id) = &session.game_id {
            game.key = self.game(id)?.key;
        }
        game.installer_session = None;
        local::update(&self.games, game.clone())?;
        if pending_key != game.key {
            local::remove(&self.games, &pending_key)?;
        }
        Ok(Some(game))
    }
    fn media_path(&self, id: &str) -> PathBuf {
        self.root.join("installer-media").join(format!("{id}.json"))
    }
    fn release_media(&self, id: &str) -> Result<()> {
        let path = self.media_path(id);
        if !path.exists() {
            return Ok(());
        }
        let media: Media = serde_json::from_slice(&std::fs::read(&path)?)?;
        let target = std::fs::read_link(&media.link).ok();
        if target.as_ref() == Some(&media.target)
            || (target.is_some() && target == media.previous_target)
        {
            std::fs::remove_file(&media.link)?;
        }
        std::fs::remove_file(path)?;
        Ok(())
    }
    fn media(&self, id: &str, target: PathBuf) -> Result<Media> {
        let session = self.installers.load(id)?;
        ensure!(
            session.state == InstallerState::Running,
            "The installer is not running"
        );
        ensure!(
            target.is_absolute() && target.is_dir(),
            "Choose a mounted media folder"
        );
        let target = target.canonicalize()?;
        let record = self.environments.record(&session.environment_id)?;
        ensure!(
            record.lease.is_some_and(|lease| lease.operation_id == id),
            "Installer no longer owns its environment"
        );
        let devices = record.profile.prefix.join("dosdevices");
        std::fs::create_dir_all(&devices)?;
        let devices = devices.canonicalize()?;
        ensure!(
            devices.starts_with(record.profile.prefix.canonicalize()?),
            "Unsafe Wine drive directory"
        );
        let journal = self.media_path(id);
        let media = if journal.exists() {
            let previous: Media = serde_json::from_slice(&std::fs::read(&journal)?)?;
            ensure!(
                std::fs::read_link(&previous.link).ok().as_ref() == Some(&previous.target),
                "Media drive was changed outside this session"
            );
            Media {
                previous_target: Some(previous.target),
                target,
                ..previous
            }
        } else {
            let drive = (b'd'..=b'z')
                .find(|c| {
                    std::fs::symlink_metadata(devices.join(format!("{}:", *c as char))).is_err()
                })
                .context("No free Wine drive letter")? as char;
            Media {
                drive: drive.to_ascii_uppercase().to_string(),
                link: devices.join(format!("{drive}:")),
                target,
                previous_target: None,
            }
        };
        std::fs::create_dir_all(journal.parent().unwrap())?;
        std::fs::set_permissions(
            journal.parent().unwrap(),
            std::fs::Permissions::from_mode(0o700),
        )?;
        let mut file = tempfile::NamedTempFile::new_in(journal.parent().unwrap())?;
        file.write_all(&serde_json::to_vec(&media)?)?;
        file.as_file().sync_all()?;
        // Persist intent before replacing only this operation's drive mapping.
        file.persist(&journal).map_err(|e| e.error)?;
        let temporary = devices.join(format!(".mygs-media-{id}"));
        symlink(&media.target, &temporary)?;
        std::fs::rename(&temporary, &media.link)?;
        Ok(media)
    }
}
#[derive(Serialize, Deserialize)]
struct Media {
    drive: String,
    link: PathBuf,
    target: PathBuf,
    #[serde(default)]
    previous_target: Option<PathBuf>,
}

/// A file or folder that is missing, unreadable or too large (`storage`).
fn storage(message: impl Into<String>) -> StoreError {
    StoreError::new(ErrorCategory::Storage, codes::STORAGE, message)
}
/// A request the host will not carry out as asked: `storage` for a missing or unreadable
/// file, `unsupported` for a bad path or a file of the wrong kind. A typed error stays.
fn refused(error: anyhow::Error) -> anyhow::Error {
    use mygs_library::inspect::Refusal;
    if super::errors::typed(&error).is_some() {
        return error;
    }
    let message = format!("{error:#}");
    match error.downcast_ref::<Refusal>() {
        Some(Refusal::Missing | Refusal::Unreadable | Refusal::TooLarge) => storage(message).into(),
        _ => StoreError::new(ErrorCategory::Unsupported, codes::UNSUPPORTED, message).into(),
    }
}
fn owns_process(shared: &Shared, game: &str) -> bool {
    let snapshot = shared.local.snapshot();
    (snapshot.process_running && snapshot.id == game)
        || lock(&shared.admission)
            .active_game()
            .is_some_and(|(id, _)| id == game)
}
fn reconcile(shared: &Shared, registry: &Registry, id: &str) -> Result<InstallerSession> {
    let session = registry.installers.load(id)?;
    if session.state == InstallerState::Succeeded
        && registry.complete_registration(&session)?.is_some()
    {
        shared.reload.notify_one();
    }
    if session.state != InstallerState::Running {
        return Ok(session);
    }
    let pending = registry.pending(id)?;
    let game = pending.library_game().id;
    if owns_process(shared, &game)
        || super::local::lifetime_lock_held(&shared.paths.lifetime_lock)
        || shared.ownership_blocked()
    {
        return Ok(session);
    }
    let state = if lock(&shared.spawned).as_deref() == Some(&game)
        && shared.local.snapshot().error.is_empty()
    {
        InstallerState::AwaitingExecutable
    } else if lock(&shared.spawned).as_deref() == Some(&game) {
        InstallerState::Failed
    } else {
        InstallerState::Interrupted
    };
    registry.release_media(id)?;
    let session = registry
        .installers
        .finish(id, state, &registry.environments)?;
    // Keep the provisional entry after failure or a daemon restart. The owner
    // can inspect installed files and explicitly select an executable or cancel.
    Ok(session)
}
fn watch(shared: &Arc<Shared>, id: String) {
    let shared = Arc::downgrade(shared);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let Some(shared) = shared.upgrade() else {
                return;
            };
            let _operations = operations().lock().await;
            let Ok(registry) = Registry::for_shared(&shared) else {
                return;
            };
            match reconcile(&shared, &registry, &id) {
                Ok(session) if session.state == InstallerState::Running => {}
                _ => {
                    shared.reload.notify_one();
                    return;
                }
            }
        }
    });
}

pub async fn handle(shared: &Arc<Shared>, op: &str, request: &Map<String, Value>) -> Value {
    let _operations = operations().lock().await;
    let result = dispatch(shared, op, request).await;
    match result {
        Ok(reply) => reply,
        Err(error) => match super::errors::typed(&error) {
            Some(typed) => super::errors::typed_reply(typed, &error.to_string(), None),
            None => json!({"ok":false,"error":error.to_string()}),
        },
    }
}
async fn dispatch(shared: &Arc<Shared>, op: &str, request: &Map<String, Value>) -> Result<Value> {
    ensure!(
        request.get("hostId").is_none_or(|v| v == "local"),
        "Manage local games on their host"
    );
    let registry = Registry::for_shared(shared)?;
    match op {
        "local.disc.list" => {
            let root = registry.root.clone();
            let mounts = super::blocking(move || crate::operations::discs::list(&root)).await?;
            Ok(json!({"ok":true,"mounts":mounts}))
        }
        "local.disc.mount" => {
            ensure!(
                request.get("confirmed") == Some(&Value::Bool(true)),
                "Review and confirm the read-only disc mount"
            );
            let image = path(request, "image")?;
            let _ownership = super::operations::hold_admission(shared)?;
            let root = registry.root.clone();
            let mut mounted =
                super::blocking(move || crate::operations::discs::mount(&root, &image)).await?;
            mounted["ok"] = json!(true);
            Ok(mounted)
        }
        "local.disc.unmount" => {
            ensure!(
                request.get("confirmed") == Some(&Value::Bool(true)),
                "Review and confirm disc unmount"
            );
            let _ownership = super::operations::hold_admission(shared)?;
            let mount = text(request, "mountId")?.to_owned();
            let root = registry.root.clone();
            let mut result =
                super::blocking(move || crate::operations::discs::unmount(&root, &mount)).await?;
            result["ok"] = json!(true);
            Ok(result)
        }
        "local.list" => {
            let mut sessions = vec![];
            for session in registry.installers.list()? {
                let session = reconcile(shared, &registry, &session.id)?;
                if !matches!(
                    session.state,
                    InstallerState::Failed | InstallerState::Interrupted
                ) || registry.pending(&session.id).is_ok()
                {
                    sessions.push(session);
                }
            }
            let games: Vec<_> = local::load(&registry.games)?
                .into_iter()
                .filter(|g| g.installer_session.is_none())
                .map(|g| json!({"gameId":g.library_game().id,"game":g}))
                .collect();
            Ok(
                json!({"ok":true,"games":games,"sessions":sessions,"environments":registry.environments.list()?}),
            )
        }
        "local.add" => {
            let game = registry.add(request)?;
            shared.library.reload_because("local-game").await;
            Ok(json!({"ok":true,"gameId":game.library_game().id,"game":game}))
        }
        // Reads headers only; the file is never run.
        "local.inspect" => {
            let file = path(request, "path").map_err(refused)?;
            let inspection = super::blocking(move || mygs_library::inspect::inspect(&file))
                .await
                .map_err(refused)?;
            Ok(json!({"ok":true,"inspection":inspection}))
        }
        "local.fix_executable" => {
            let file = path(request, "path").map_err(refused)?;
            super::blocking(move || mygs_library::inspect::fix_executable(&file))
                .await
                .map_err(refused)?;
            Ok(json!({"ok":true}))
        }
        "local.update" => {
            let id = text(request, "gameId").map_err(|error| {
                StoreError::new(
                    ErrorCategory::Internal,
                    codes::GAME_REQUIRED,
                    error.to_string(),
                )
            })?;
            let game = registry.game(id).map_err(|error| {
                StoreError::new(
                    ErrorCategory::Internal,
                    codes::GAME_UNKNOWN,
                    error.to_string(),
                )
            })?;
            let _start = shared.local_start.lock().await;
            ensure!(
                !owns_process(shared, &game.library_game().id),
                StoreError::new(
                    ErrorCategory::Conflict,
                    codes::CONFLICT,
                    "Close the game before changing it"
                )
            );
            let game = registry.update(game, request).map_err(refused)?;
            shared.library.reload_because("local-game").await;
            Ok(json!({"ok":true,"gameId":game.library_game().id,"game":game}))
        }
        "local.remove" => {
            let game = registry.game(text(request, "gameId")?)?;
            let _start = shared.local_start.lock().await;
            ensure!(
                !owns_process(shared, &game.library_game().id),
                "Close the game before removing its registration"
            );
            if let Some(id) = &game.environment_id {
                ensure!(
                    registry.environments.record(id)?.lease.is_none(),
                    "Environment is in use"
                );
            }
            local::remove(&registry.games, &game.key)?;
            shared.library.reload_because("local-game").await;
            Ok(json!({"ok":true}))
        }
        "local.installer.begin" => {
            ensure!(
                !control::host_busy(shared),
                super::errors::host_busy("A game already owns this host")
            );
            let (session, pending) = registry.begin(request)?;
            let media = match registry.media(&session.id, pending.cwd.clone()) {
                Ok(media) => media,
                Err(error) => {
                    let _ = registry.installers.finish(
                        &session.id,
                        InstallerState::Failed,
                        &registry.environments,
                    );
                    let _ = local::remove(&registry.games, &pending.key);
                    return Err(error);
                }
            };
            shared.library.reload_because("local-game").await;
            let request = json!({"type":"start-local-game","game":pending.library_game().id,"launch_action":"installer"});
            let result = control::start_local_game(shared, request.as_object().unwrap()).await;
            watch(shared, session.id.clone());
            if result["ok"] == false {
                let _ = reconcile(shared, &registry, &session.id);
                bail!(
                    "{}",
                    super::errors::reply_message(&result).unwrap_or("Installer could not start")
                );
            }
            Ok(json!({"ok":true,"session":session,"media":media}))
        }
        "local.installer.status" => {
            Ok(json!({"ok":true,"session":reconcile(shared,&registry,text(request,"sessionId")?)?}))
        }
        "local.installer.cancel" => {
            let id = text(request, "sessionId")?;
            let session = registry.installers.load(id)?;
            ensure!(
                matches!(
                    session.state,
                    InstallerState::Running
                        | InstallerState::AwaitingExecutable
                        | InstallerState::Failed
                        | InstallerState::Interrupted
                ),
                "Installer has already stopped"
            );
            let pending = registry.pending(id)?;
            let game = pending.library_game().id;
            let _starting = shared.local_start.lock().await;
            let snapshot = shared.local.snapshot();
            if snapshot.process_running && snapshot.id == game {
                let _ = shared
                    .local
                    .stop(shared.options.timing.local_stop_deadline)
                    .await;
            }
            ensure!(
                !owns_process(shared, &game)
                    && !super::local::lifetime_lock_held(&shared.paths.lifetime_lock)
                    && !shared.ownership_blocked(),
                "Installer cleanup is still in progress"
            );
            registry.release_media(id)?;
            let session = registry.installers.cancel(id, &registry.environments)?;
            local::remove(&registry.games, &pending.key)?;
            shared.library.reload_because("local-game").await;
            Ok(json!({"ok":true,"session":session}))
        }
        "local.installer.finish" => {
            let (session, game) = registry.finish(request)?;
            shared.library.reload_because("local-game").await;
            Ok(json!({"ok":true,"session":session,"gameId":game.library_game().id}))
        }
        "local.installer.media" => Ok(
            json!({"ok":true,"media":registry.media(text(request,"sessionId")?,path(request,"path")?)?}),
        ),
        _ => bail!("Unknown local game action"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn registry(temp: &tempfile::TempDir) -> Registry {
        let root = temp.path().join("config");
        Registry {
            games: root.join("local-games.json"),
            environments: EnvironmentStore::new(root.clone(), temp.path().join("data")),
            installers: InstallerStore::new(root.clone()),
            root,
        }
    }
    fn request(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }
    #[test]
    fn registration_validates_native_and_windows_and_keeps_duplicate_ids_out() {
        let temp = tempfile::tempdir().unwrap();
        let registry = registry(&temp);
        let exe = temp.path().join("game.exe");
        std::fs::write(&exe, b"fixture").unwrap();
        assert!(
            registry
                .add(&request(
                    json!({"name":"Native","executable":exe,"cwd":temp.path()})
                ))
                .is_err()
        );
        let game = registry
            .add(&request(
                json!({"name":"Windows","executable":exe,"cwd":temp.path(),"platform":"windows"}),
            ))
            .unwrap();
        assert!(game.library_game().launch_ready);
        assert!(game.environment_id.is_some());
        assert!(local::add(&registry.games, game).is_err());
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            registry
                .add(&request(
                    json!({"name":"Native","executable":exe,"cwd":temp.path()})
                ))
                .unwrap()
                .library_game()
                .launch_ready
        );
    }
    #[test]
    fn update_changes_named_fields_and_keeps_the_key() {
        let temp = tempfile::tempdir().unwrap();
        let registry = registry(&temp);
        let exe = temp.path().join("game");
        std::fs::write(&exe, b"fixture").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let game = registry
            .add(&request(
                json!({"name":"Game","executable":exe,"cwd":temp.path(),"args":["-a"]}),
            ))
            .unwrap();
        // Only the named fields change.
        let renamed = registry
            .update(
                game.clone(),
                &request(json!({"gameId":"x","name":" Better "})),
            )
            .unwrap();
        assert_eq!(
            (renamed.name.as_str(), &renamed.args, &renamed.key),
            ("Better", &game.args, &game.key)
        );
        assert_eq!(renamed.library_game().id, game.library_game().id);
        // Invalid changes are refused and nothing is written.
        for bad in [
            json!({"executable": temp.path().join("missing")}),
            json!({"executable": "relative"}),
            json!({"cwd": temp.path().join("a/../b")}),
            json!({"name": ""}),
            json!({"platform": "amiga"}),
            json!({"environmentId": "no-such-environment", "platform": "windows"}),
        ] {
            assert!(
                registry
                    .update(renamed.clone(), &request(bad.clone()))
                    .is_err(),
                "{bad}"
            );
        }
        assert_eq!(
            registry.game(&game.library_game().id).unwrap().name,
            "Better"
        );
        // Windows takes the game's own environment, and takes it again after a spell as native.
        let windows = registry
            .update(renamed, &request(json!({"platform":"windows","args":[]})))
            .unwrap();
        let environment = windows.environment_id.clone().unwrap();
        assert!(windows.args.is_empty() && environment == format!("local-{}", game.key));
        let mut native = windows.clone();
        native.environment_id = None;
        let again = registry
            .update(native, &request(json!({"platform":"windows"})))
            .unwrap();
        assert_eq!(again.environment_id, Some(environment.clone()));
        assert_eq!(local::load(&registry.games).unwrap().len(), 1);
        // An explicit null is a new environment; an absent key keeps the current one.
        let kept = registry
            .update(again.clone(), &request(json!({"name":"Kept"})))
            .unwrap();
        assert_eq!(kept.environment_id, Some(environment.clone()));
        let renewed = registry
            .update(kept, &request(json!({"environmentId": null})))
            .unwrap();
        let new = renewed.environment_id.clone().unwrap();
        assert!(new != environment && registry.environments.load(&new).is_ok());
        // For a native game null clears it.
        let native = registry
            .update(
                renewed,
                &request(json!({"platform":"native","environmentId": null})),
            )
            .unwrap();
        assert_eq!(native.environment_id, None);
        // A missing file is a storage refusal.
        let error = registry
            .update(
                native,
                &request(json!({"executable": temp.path().join("gone")})),
            )
            .unwrap_err();
        assert_eq!(super::super::errors::typed(&error).unwrap().code, "storage");
    }
    #[test]
    fn a_game_never_takes_another_games_windows_setup() {
        let temp = tempfile::tempdir().unwrap();
        let registry = registry(&temp);
        let exe = temp.path().join("game");
        std::fs::write(&exe, b"fixture").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let add = |name: &str| {
            registry.add(&request(
                json!({"name":name,"executable":exe,"cwd":temp.path(),"platform":"windows"}),
            ))
        };
        let first = add("One").unwrap();
        let taken = first.environment_id.clone().unwrap();
        let second = add("Two").unwrap();
        assert_ne!(second.environment_id.as_deref(), Some(taken.as_str()));
        let shared = json!({"name":"Three","executable":exe,"cwd":temp.path(),
            "platform":"windows","environmentId":taken});
        assert!(registry.add(&request(shared)).is_err());
        let take = request(json!({"environmentId": taken}));
        assert!(registry.update(second, &take).is_err());
        // Its own stays its own.
        assert!(registry.update(first, &take).is_ok());
    }
    #[test]
    fn pending_setups_cannot_play_or_be_selected_as_final_game() {
        let temp = tempfile::tempdir().unwrap();
        let registry = registry(&temp);
        let source = temp.path().join("setup.exe");
        std::fs::write(&source, b"fixture").unwrap();
        let environment = registry
            .environments
            .create("env", WindowsArch::Win64)
            .unwrap();
        let pending = LocalGame {
            key: "pending".into(),
            name: "Game".into(),
            executable: source.clone(),
            cwd: temp.path().into(),
            args: vec![],
            platform: LocalPlatform::Windows,
            environment_id: Some(environment.id.clone()),
            installer_session: Some("session".into()),
        };
        local::add(&registry.games, pending.clone()).unwrap();
        assert!(!pending.library_game().launch_ready);
        let session = InstallerSession {
            id: "session".into(),
            game_id: None,
            environment_id: environment.id,
            source: source.clone(),
            kind: InstallerKind::Exe,
            runner: mygs_runners::Runner {
                name: "fixture".into(),
                path: "/bin/true".into(),
                kind: RunnerKind::Wine,
                family: "wine".into(),
                version: "fixture".into(),
                managed: false,
                id: None,
            },
            state: InstallerState::Running,
            selected_executable: None,
        };
        registry
            .installers
            .begin(session, &registry.environments)
            .unwrap();
        let selection = request(json!({"sessionId":"session","executable":source}));
        assert!(registry.finish(&selection).is_err());
        registry
            .installers
            .finish(
                "session",
                InstallerState::AwaitingExecutable,
                &registry.environments,
            )
            .unwrap();
        assert!(registry.finish(&selection).is_err());
        let final_exe = temp.path().join("game.exe");
        std::fs::write(&final_exe, b"fixture").unwrap();
        // Simulate a restart after explicit selection was journalled but before the
        // pending catalogue row was published as Play-ready.
        let mut intent = pending;
        intent.executable = final_exe.clone();
        intent.args = vec!["saved argument".into()];
        local::update(&registry.games, intent).unwrap();
        let selected = registry
            .installers
            .select_executable("session", final_exe)
            .unwrap();
        let game = registry.complete_registration(&selected).unwrap().unwrap();
        assert!(game.library_game().launch_ready);
        assert_eq!(game.environment_id.as_deref(), Some("env"));
        assert_eq!(game.args, ["saved argument"]);
        assert!(registry.complete_registration(&selected).unwrap().is_none());
    }
    #[test]
    fn missing_media_is_rejected_before_creating_a_session() {
        let temp = tempfile::tempdir().unwrap();
        let registry = registry(&temp);
        assert!(
            registry
                .begin(&request(
                    json!({"name":"Missing","source":temp.path().join("missing.exe")})
                ))
                .unwrap_err()
                .to_string()
                .contains("missing")
        );
        assert!(registry.installers.list().unwrap().is_empty());
    }
}
