//! Backend choice is a preflight decision, never a response to a failed launch.
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

/// Safe launch prerequisites that the host can expose without leaking arbitrary errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchRequirement {
    SignIn,
    IndependentEnvironment,
    RuntimeSetup,
    /// The player chose standalone but the official client is running a game or downloading.
    CloseSteam,
    /// The route needs the official client and it is not installed.
    SteamClient,
    /// Standalone failed before the game was playable; offer the Steam client once.
    StandaloneFailed,
    /// Steam holds an update for its own copy and only the Steam app can apply it.
    UpdateRequired,
    /// Standalone in Steam's prefix backs the saves up first and the backup does not fit.
    BackupSpace,
}
impl LaunchRequirement {
    pub const ALL: [Self; 8] = [
        Self::SignIn,
        Self::IndependentEnvironment,
        Self::RuntimeSetup,
        Self::CloseSteam,
        Self::SteamClient,
        Self::StandaloneFailed,
        Self::UpdateRequired,
        Self::BackupSpace,
    ];
    pub fn code(self) -> &'static str {
        match self {
            Self::SignIn => "steam-signin-required",
            Self::IndependentEnvironment => "steam-environment-required",
            Self::RuntimeSetup => "steam-runtime-required",
            Self::CloseSteam => "steam-close-required",
            Self::SteamClient => "steam-client-required",
            Self::StandaloneFailed => "steam-standalone-failed",
            Self::UpdateRequired => "steam-update-required",
            Self::BackupSpace => "steam-backup-space",
        }
    }
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|value| value.code() == code)
    }
    /// Launch-time choices carried with the typed error (UI-LaunchStrip).
    pub fn choice(self) -> Option<serde_json::Value> {
        (self == Self::StandaloneFailed).then(|| {
            serde_json::json!({"choice":"route_fallback","actions":["play-steam","always-steam","cancel"]})
        })
    }
}
impl std::fmt::Display for LaunchRequirement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::SignIn => "Connect Steam in MyGS or sign in to the installed official Steam client before playing",
            Self::IndependentEnvironment => "Prepare an independent Windows environment to play with MyGS. Copy the existing Steam environment in Game options to preserve progress",
            Self::RuntimeSetup => "Set up Steam support in Accounts before standalone play",
            Self::CloseSteam => "Close Steam to play this game with MyGS, or choose Steam for this game",
            Self::SteamClient => "Install the official Steam client to play this game",
            Self::StandaloneFailed => "Didn't start with MyGS. Play through Steam?",
            Self::UpdateRequired => "Update this game in Steam before playing",
            Self::BackupSpace => "Free space for a save backup before playing",
        })
    }
}
impl std::error::Error for LaunchRequirement {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Preference {
    #[default]
    Auto,
    Hybrid,
    Standalone,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    Hybrid,
    Standalone,
}
impl Preference {
    /// The player's own choice; Auto is no choice.
    pub fn choice(self) -> Option<Backend> {
        match self {
            Self::Auto => None,
            Self::Hybrid => Some(Backend::Hybrid),
            Self::Standalone => Some(Backend::Standalone),
        }
    }
}
/// The MyGS Steam session: saved metadata, cached login, last sign-in outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Session {
    Usable,
    UsableOffline,
    Rejected,
    Missing,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Official {
    NotInstalled,
    Closed,
    Running,
}
/// Standalone launch evidence for the current build fingerprint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    Unknown,
    Working,
    Failed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolFact {
    NotWindows,
    SteamToolReady,
    SteamToolMissing,
    MygsEnvironment,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocker {
    PlayerChoice,
    GameRequirement,
    NoSession,
    ClientRunning,
    FailedBefore,
    SteamToolMissing,
    NoBackupSpace,
    /// Steam holds an update for its own copy; the Steam app applies it at launch.
    UpdatePending,
    /// The Steam app installed this copy, so the Steam app plays it.
    SteamAppCopy,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Standalone,
    /// Standalone after closing the idle Steam app, which MyGS starts again afterwards.
    StandaloneClosingSteam,
    SteamClient(Blocker),
}
impl Route {
    pub fn backend(self) -> Backend {
        match self {
            Self::Standalone | Self::StandaloneClosingSteam => Backend::Standalone,
            Self::SteamClient(_) => Backend::Hybrid,
        }
    }
}
#[derive(Clone, Debug)]
pub struct RouteFacts {
    pub choice: Option<Backend>,
    pub evidence: Evidence,
    /// Anti-cheat or a required launcher is marked unsupported.
    pub blocked_by_game: bool,
    pub session: Session,
    pub official: Official,
    /// The running Steam app plays no game of its own and downloads nothing.
    pub official_idle: bool,
    pub steam_tool: ToolFact,
    /// A standalone launch in Steam's prefix needs a backup first and it does not fit.
    pub no_backup_space: bool,
    /// The Steam app's own copy has an update pending: standalone would run the old build.
    pub update_pending: bool,
    /// The Steam app installed this copy (its installation manager is Steam).
    pub steam_app_copy: bool,
    /// `None` for a game in a shared environment, which has no progress location.
    pub location: Option<crate::progress::Location>,
}
/// The only route selector: the player's choice, then a known blocker,
/// then recorded evidence, otherwise standalone. Called once, before preparation.
/// A copy MyGS installed never plays through the Steam app: a blocker becomes the
/// reason shown on the game, and a Steam choice or an earlier standalone failure is ignored.
/// Only a game requirement (anti-cheat, a launcher that needs Steam) still routes to it.
pub fn route(facts: &RouteFacts) -> std::result::Result<Route, LaunchRequirement> {
    let no_session = matches!(facts.session, Session::Missing | Session::Rejected);
    let running = facts.official == Official::Running;
    // An idle Steam app is closed first; a busy one keeps the game on its route.
    let standalone = if running {
        Route::StandaloneClosingSteam
    } else {
        Route::Standalone
    };
    let client = |blocker| match facts.official {
        Official::NotInstalled if facts.update_pending => Err(LaunchRequirement::UpdateRequired),
        Official::NotInstalled if blocker == Blocker::NoSession => Err(LaunchRequirement::SignIn),
        Official::NotInstalled => Err(LaunchRequirement::SteamClient),
        _ => Ok(Route::SteamClient(blocker)),
    };
    let steam_app = facts.official != Official::NotInstalled;
    match facts.choice {
        Some(Backend::Hybrid) if steam_app && facts.steam_app_copy => {
            return client(Blocker::PlayerChoice);
        }
        Some(Backend::Hybrid) => {}
        Some(Backend::Standalone) if facts.update_pending => {
            return Err(LaunchRequirement::UpdateRequired);
        }
        Some(Backend::Standalone) if running && !facts.official_idle => {
            return Err(LaunchRequirement::CloseSteam);
        }
        Some(Backend::Standalone) if no_session => return Err(LaunchRequirement::SignIn),
        Some(Backend::Standalone) => return Ok(standalone),
        None => {}
    }
    // A Steam-app copy plays through the Steam app, even with it closed.
    if facts.steam_app_copy {
        return client(Blocker::SteamAppCopy);
    }
    if facts.blocked_by_game {
        return client(Blocker::GameRequirement);
    }
    // Signing in would not help: only the Steam app applies its update.
    if facts.update_pending {
        return Err(LaunchRequirement::UpdateRequired);
    }
    if no_session {
        return Err(LaunchRequirement::SignIn);
    }
    // An idle Steam app is closed first; only a busy one asks to close it.
    if running && !facts.official_idle {
        return Err(LaunchRequirement::CloseSteam);
    }
    if facts.steam_tool == ToolFact::SteamToolMissing {
        return Err(LaunchRequirement::IndependentEnvironment);
    }
    if facts.no_backup_space {
        return Err(LaunchRequirement::BackupSpace);
    }
    // Recorded standalone failures no longer pick Steam: the next launch tries again and a
    // real failure shows its error on the game.
    Ok(standalone)
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub backend: Preference,
}

/// The host-wide choice is always Automatic: only the test override changes it, and
/// an old `launch-policy.json` is no longer read.
pub fn preference() -> Result<Preference> {
    match std::env::var("MYGS_STEAM_BACKEND").as_deref() {
        Ok("auto") | Err(std::env::VarError::NotPresent) => Ok(Preference::Auto),
        Ok("hybrid") => Ok(Preference::Hybrid),
        Ok("standalone") => Ok(Preference::Standalone),
        _ => bail!("Unknown Steam backend. Choose Automatic, Steam or standalone"),
    }
}
pub fn game_preference(root: &Path, app: &str) -> Result<Option<Preference>> {
    crate::valid_app(app)?;
    let path = root.join("game-policies").join(format!("{app}.json"));
    Ok(
        crate::state_files::read_json::<Settings>(&path, 4096, false)?
            .map(|settings| settings.backend),
    )
}

pub fn save_game_preference(root: &Path, app: &str, preference: Option<Preference>) -> Result<()> {
    crate::valid_app(app)?;
    let directory = root.join("game-policies");
    fs::create_dir_all(&directory)?;
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
    let path = directory.join(format!("{app}.json"));
    ensure!(!path.is_symlink(), "Game policy cannot be a symbolic link");
    if let Some(backend) = preference {
        use std::io::Write;
        let mut temporary = tempfile::NamedTempFile::new_in(&directory)?;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        temporary.write_all(&serde_json::to_vec(&Settings { backend })?)?;
        temporary.as_file().sync_all()?;
        temporary.persist(path)?;
    } else {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}
pub fn effective_preference(app: &str) -> Result<Preference> {
    if std::env::var_os("MYGS_STEAM_BACKEND").is_some() {
        return preference();
    }
    Ok(game_preference(&crate::default_root()?, app)?.unwrap_or(preference()?))
}

#[derive(Clone, Debug)]
pub struct ClientCommand {
    pub executable: PathBuf,
    pub arguments: Vec<String>,
}
fn executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}
pub fn command_in(
    search: &[PathBuf],
    user_data: &Path,
    system_data: &Path,
) -> Option<ClientCommand> {
    if let Some(path) = search
        .iter()
        .map(|p| p.join("steam"))
        .find(|p| executable(p))
    {
        return Some(ClientCommand {
            executable: path,
            arguments: vec!["-silent".into()],
        });
    }
    let flatpak = search
        .iter()
        .map(|p| p.join("flatpak"))
        .find(|p| executable(p))?;
    let desktop = "flatpak/exports/share/applications/com.valvesoftware.Steam.desktop";
    if user_data.join(desktop).is_file() || system_data.join(desktop).is_file() {
        return Some(ClientCommand {
            executable: flatpak,
            arguments: vec![
                "run".into(),
                "com.valvesoftware.Steam".into(),
                "-silent".into(),
            ],
        });
    }
    None
}
pub fn installed_command() -> Option<ClientCommand> {
    // A pinned test only finds a fixture client inside its pin, never the owner's real one.
    let pin = mygs_library::home::base();
    let search = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute() && pin.is_none_or(|base| p.starts_with(base)))
        .collect::<Vec<_>>();
    let home = mygs_library::home::get().home.clone()?;
    let user_data = std::env::var_os("MYGS_SESSION_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && pin.is_none_or(|base| p.starts_with(base)))
        .unwrap_or_else(|| home.join(".local/share"));
    command_in(&search, &user_data, pin.unwrap_or(Path::new("/var/lib")))
}
