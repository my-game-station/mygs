use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::PathBuf};
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SteamLibrary {
    #[serde(default)]
    pub games: Vec<OwnedGame>,
    pub synced_at: Option<u64>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OwnedGame {
    pub app_id: String,
    pub title: String,
    pub installed: bool,
    pub managed: bool,
    pub install_path: Option<PathBuf>,
    pub executable: Option<String>,
    pub platform: String,
    pub version: Option<String>,
    pub available_version: Option<String>,
    pub install_size: u64,
    pub cover_url: Option<String>,
    pub background_url: Option<String>,
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub controllers: Option<mygs_store_contract::Controllers>,
    pub launch: Option<Launch>,
    pub required_runtime: Option<String>,
    pub required_prerequisites: Vec<String>,
    /// Install scripts to run before the first launch, relative to the installation.
    pub install_scripts: Vec<String>,
    pub launch_readiness: String,
    pub launch_configs: Vec<Value>,
    pub language: Option<String>,
    pub available_languages: Vec<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Launch {
    pub executable: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: PathBuf,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DownloadJob {
    pub id: String,
    pub app_id: String,
    pub app_name: String,
    pub source: String,
    pub kind: String,
    pub state: String,
    pub progress: Option<f64>,
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downloaded_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_per_second: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eta_seconds: Option<f64>,
}
/// One entry of the `jobs.json` the Steam service kept before the host job registry.
/// Read once by the host's import; nothing writes it any more.
#[derive(Clone, Serialize, Deserialize)]
pub struct StoredJob {
    pub job: DownloadJob,
    pub payload: Value,
    pub automatic: bool,
}
