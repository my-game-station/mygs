use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EpicLibrary {
    pub games: Vec<EpicGame>,
    pub synced_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpicGame {
    pub app_name: String,
    pub title: String,
    pub installed: bool,
    pub install_path: Option<PathBuf>,
    pub executable: Option<String>,
    pub version: Option<String>,
    pub available_version: Option<String>,
    pub platform: String,
    pub install_size: u64,
    pub cover_url: Option<String>,
    pub description: Option<String>,
    pub can_run_offline: bool,
    /// Platforms the game has a build for (Epic's `asset_infos`); empty until the next sync.
    #[serde(default)]
    pub platforms: Vec<String>,
    /// Installed by another Epic account (its display name); absent for this account's games.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// Download size of the pending update's build, when Legendary reported it at sync.
    #[serde(default)]
    pub update_size: Option<u64>,
    /// Epic cloud saves (`CloudSaveFolder`); without them saves stay on this host.
    #[serde(default)]
    pub cloud_saves: bool,
    /// Epic's catalog item id (Legendary's `metadata.id`), sent as the `epic-catalog` game id.
    /// Absent in caches written before it was kept, until the next sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_id: Option<String>,
}

pub use mygs_runners::{Runner, RunnerKind};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct EpicConfig {
    pub legendary_executable: Option<PathBuf>,
    pub umu_executable: Option<PathBuf>,
    pub download_directory: Option<PathBuf>,
    pub default_runner: RunnerKind,
    pub custom_runner_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeSettings {
    pub runner: RunnerKind,
    pub runner_path: Option<PathBuf>,
    pub prefix: Option<PathBuf>,
    pub extra_args: Vec<String>,
    pub language: Option<String>,
    pub esync: bool,
    pub fsync: bool,
    pub steam_client_path: Option<PathBuf>,
}

impl Default for RuntimeSettings {
    fn default() -> Self {
        Self {
            runner: RunnerKind::Wine,
            runner_path: None,
            prefix: None,
            extra_args: Vec::new(),
            language: None,
            esync: true,
            fsync: true,
            steam_client_path: None,
        }
    }
}

/// Contains short lived Epic authentication arguments. Do not log or serialize
/// this recipe into an API response or a persistent file.
#[derive(Clone)]
pub struct LaunchRecipe {
    pub install_path: PathBuf,
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    /// Prerequisite installers this launch must run first (empty once installed). Run them
    /// with [`crate::install_requirements`] under the launch strip's "Installing requirements".
    pub requirements: Vec<Requirement>,
    /// Legendary prepared the launch offline (no connection, or the owner's choice).
    pub offline: bool,
    /// The Wine prefix of a Windows game (its MyGS environment's or its own); none for native.
    pub prefix: Option<PathBuf>,
    /// Proton started by MyGS without the Steam client app
    /// (`mygs_runners::LaunchRecipe::proton_without_steam_input`).
    pub proton_without_steam_input: bool,
}

/// One prerequisite installer, ready to run with the game's runner and prefix. Like the
/// launch recipe it carries the launch environment: never log it.
#[derive(Clone, Serialize, Deserialize)]
pub struct Requirement {
    pub name: String,
    /// Prerequisite ids; the prefix records them once installed.
    pub keys: Vec<String>,
    pub prefix: PathBuf,
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadJob {
    pub id: String,
    pub app_name: String,
    pub kind: String,
    pub state: String,
    pub progress: Option<f64>,
    pub message: Option<String>,
}

/// What an Epic job does; the payload of its registry record.
#[derive(Clone, Serialize, Deserialize)]
pub struct JobSpec {
    pub app_name: String,
    pub kind: String,
    pub install_dir: Option<PathBuf>,
    pub platform: Option<String>,
    #[serde(default)]
    pub target_version: Option<String>,
    /// Queued by MyGS, not the owner: the host holds it while a game runs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub automatic: bool,
}

/// One entry of the `jobs.json` the Epic service kept before the host job registry.
/// Read once by the host's import; nothing writes it any more.
#[derive(Clone, Serialize, Deserialize)]
pub struct StoredJob {
    pub job: DownloadJob,
    pub spec: JobSpec,
    #[serde(default)]
    pub request_kind: mygs_downloads::RequestKind,
}

/// Safe launch failure categories; external helper diagnostics stay in the local log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EpicLaunchError {
    UpdateRequired,
    /// An update is pending and the game can also be played offline.
    UpdateOrOffline,
    /// No connection and the game cannot be played offline.
    ConnectionRequired,
    SessionRequired,
    Network,
    /// A Steam anti-cheat runtime the game needs is not installed.
    RuntimeRequired,
    ThirdPartyStoreRequired,
    MemoryRequired,
    Other,
}
impl EpicLaunchError {
    pub fn code(self) -> &'static str {
        match self {
            Self::UpdateRequired => "epic-update-required",
            Self::UpdateOrOffline => "epic-update-or-offline",
            Self::ConnectionRequired => "epic-connection-required",
            Self::SessionRequired => "epic-session-required",
            Self::Network => "epic-network",
            Self::RuntimeRequired => "epic-runtime-required",
            Self::ThirdPartyStoreRequired => mygs_store_contract::codes::THIRD_PARTY_STORE_REQUIRED,
            Self::MemoryRequired => mygs_store_contract::codes::MEMORY_REQUIRED,
            Self::Other => "epic-launch-failed",
        }
    }
    pub fn message(self) -> &'static str {
        match self {
            Self::UpdateRequired => {
                "This Epic game needs an update before it can be played online."
            }
            Self::UpdateOrOffline => "Update available. Update the game or play offline.",
            Self::ConnectionRequired => "This game needs a connection",
            Self::SessionRequired => "Connect Epic Games again before playing this game.",
            Self::Network => "Epic Games could not be reached. Check your connection and retry.",
            Self::RuntimeRequired => {
                "This game needs Steam's Proton anti-cheat runtime. Install it in Steam, then retry."
            }
            Self::ThirdPartyStoreRequired => "Use the other store's launcher to install this game.",
            Self::MemoryRequired => "This game needs more memory than Epic downloads can use here.",
            Self::Other => {
                "Legendary could not complete this operation. Check your Epic connection, account session and selected paths, then retry"
            }
        }
    }
}
impl EpicLaunchError {
    pub const ALL: [Self; 9] = [
        Self::UpdateRequired,
        Self::UpdateOrOffline,
        Self::ConnectionRequired,
        Self::SessionRequired,
        Self::Network,
        Self::RuntimeRequired,
        Self::ThirdPartyStoreRequired,
        Self::MemoryRequired,
        Self::Other,
    ];
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|value| value.code() == code)
    }
    /// The choice that replaces Play: update first, or play offline when the game can.
    /// A game that cannot be played offline asks to retry with a connection.
    pub fn choice(self) -> Option<serde_json::Value> {
        if self == Self::ConnectionRequired {
            return Some(
                serde_json::json!({"choice": "epic_connection", "actions": ["retry", "back"]}),
            );
        }
        let actions = match self {
            Self::UpdateRequired => vec![crate::play::UPDATE_AND_PLAY, "cancel"],
            Self::UpdateOrOffline => {
                vec![
                    crate::play::UPDATE_AND_PLAY,
                    crate::play::PLAY_OFFLINE,
                    "cancel",
                ]
            }
            _ => return None,
        };
        Some(serde_json::json!({"choice": "epic_update", "actions": actions}))
    }
}
impl std::fmt::Display for EpicLaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for EpicLaunchError {}

/// The game was installed by another Epic account; playing online needs that account.
#[derive(Debug, Clone)]
pub struct EpicAccountRequired {
    pub owner: String,
}
impl EpicAccountRequired {
    pub fn code(&self) -> &'static str {
        "epic-account-required"
    }
}
impl std::fmt::Display for EpicAccountRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            // The store contract code signin-required (with the EpicAccountRequired type) depends on this text (contract.rs `classify`).
            "Owned by {}. Sign in with that Epic account to play",
            self.owner
        )
    }
}
impl std::error::Error for EpicAccountRequired {}
