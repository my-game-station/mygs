//! Store cloud: sync before launch, after exit, and conflict facts for the shared
//! prompt.
//!
//! A failed upload after exit is retried by the host, not by a store job: the host owns the
//! `cloud_upload` job and its worker calls `Store::cloud(game, UploadAfterExit)`.
//! That is why `JobAction` has no cloud upload.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudCapability {
    #[default]
    None,
    StoreCloud,
}

/// The owner's answer to a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudChoice {
    /// Keep this host's progress and upload it.
    Local,
    /// Take the cloud's progress and download it.
    Remote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudRequest {
    /// Read the state only.
    State,
    DownloadBeforeLaunch,
    UploadAfterExit,
    /// Apply the owner's answer to the shared conflict prompt.
    Resolve(CloudChoice),
}

/// One side of a conflict.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudSide {
    /// Unix seconds.
    pub modified: Option<u64>,
    pub device: Option<String>,
    pub bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CloudState {
    /// The store keeps no cloud progress for this game.
    NotTracked,
    Synced {
        at: Option<u64>,
    },
    LocalNewer,
    RemoteNewer,
    /// The owner must choose; the facts feed the shared prompt.
    Conflict {
        local: CloudSide,
        remote: CloudSide,
        /// Set when the cloud copy belongs to another store account; the prompt
        /// names it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        other_account: Option<String>,
    },
}
