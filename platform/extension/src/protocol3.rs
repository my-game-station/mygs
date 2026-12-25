//! Adapter protocol 3: the shared game features (inputs, builds, versions, mods, profiles,
//! device facts, compatibility tools) and the store type. Every type an adapter or the host
//! sends has a `validate` method; error codes stay plain strings here (checked in the host).
use crate::manifest::valid_channel_id;
use crate::protocol::{GameEntry, LaunchParams, Roots, key_like, quoted, valid_game_id};
use anyhow::{Result, ensure};
use mygs_page::validate::short_line;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

pub const GPU_VENDORS: [&str; 4] = ["nvidia", "amd", "intel", "other"];
pub const CPU_LEVELS: [&str; 2] = ["x86_64_v3", "x86_64"];
pub const INPUT_KINDS: [&str; 3] = ["file", "folder", "any"];
pub const INPUT_ROLES: [&str; 6] = ["game", "disc", "dlc", "update", "key", "other"];
pub const INPUT_STATES: [&str; 3] = ["missing", "ok", "unsupported"];
pub const BUILD_STATES: [&str; 4] = ["not_needed", "missing", "stale", "built"];
pub const JOB_ACTIONS: [&str; 11] = [
    "build",
    "rebuild",
    "clean",
    "update",
    "download",
    "verify",
    "repair",
    "move",
    "uninstall",
    "import",
    "setup",
];
pub const COMPAT_KINDS: [&str; 1] = ["proton"];
/// The `Store` contract's capabilities by their wire names (`mygs_store_contract::Capability`).
pub const STORE_CAPABILITIES: [&str; 10] = [
    "account",
    "download",
    "update",
    "verify",
    "repair",
    "move",
    "uninstall",
    "import",
    "installations",
    "launch",
];
/// Most inputs one game may declare.
pub const MAX_INPUTS: usize = 32;
/// Most file extensions one input may list.
pub const MAX_INPUT_EXTENSIONS: usize = 16;
/// Longest input help text, in characters.
pub const MAX_INPUT_HELP: usize = 512;

fn version_text(v: &Option<String>) -> bool {
    v.as_deref().is_none_or(|v| short_line(v, 32))
}

/// Absolute, with no `.` or `..` parts.
fn absolute(p: &Path) -> bool {
    p.is_absolute()
        && p.components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
}

fn input_id(id: &str) -> bool {
    key_like(id, 32, b"-")
}

fn check_inputs(inputs: &BTreeMap<String, PathBuf>) -> Result<()> {
    ensure!(inputs.len() <= MAX_INPUTS, "too many inputs");
    for (id, path) in inputs {
        ensure!(input_id(id), "invalid input id {}", quoted(id));
        ensure!(absolute(path), "input {id} must be an absolute path");
    }
    Ok(())
}

/// What the host tells an adapter about this machine, so adapters never probe it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceFacts {
    pub gpu_vendor: String,
    /// Empty when unknown.
    pub gpu_name: String,
    #[serde(default)]
    pub vram_mib: Option<u32>,
    pub cpu_vendor: String,
    pub cpu_level: String,
    pub os: String,
    /// Width and height in pixels.
    #[serde(default)]
    pub screen: Option<(u32, u32)>,
}

impl DeviceFacts {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            GPU_VENDORS.contains(&self.gpu_vendor.as_str()),
            "unknown GPU vendor"
        );
        ensure!(
            self.gpu_name.is_empty() || short_line(&self.gpu_name, 128),
            "invalid GPU name"
        );
        ensure!(
            self.cpu_vendor.is_empty() || short_line(&self.cpu_vendor, 32),
            "invalid CPU vendor"
        );
        ensure!(
            CPU_LEVELS.contains(&self.cpu_level.as_str()),
            "unknown CPU level"
        );
        ensure!(short_line(&self.os, 64), "invalid OS name");
        if let Some((w, h)) = self.screen {
            ensure!(
                (1..=16384).contains(&w) && (1..=16384).contains(&h),
                "invalid screen size"
            );
        }
        Ok(())
    }
}

/// Something the owner must supply, such as a game dump.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputSpec {
    pub id: String,
    /// Shown as "Needs <label>".
    pub label: String,
    /// `file`, `folder`, or `any` (a file or a folder); `extensions` checks files only.
    pub kind: String,
    /// One of [`INPUT_ROLES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The game works without this input.
    #[serde(default)]
    pub optional: bool,
    /// One line under the label, at most [`MAX_INPUT_HELP`] characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// File extensions without the dot, lowercase; empty accepts any file.
    #[serde(default)]
    pub extensions: Vec<String>,
}

impl InputSpec {
    pub fn validate(&self) -> Result<()> {
        ensure!(input_id(&self.id), "invalid input id {}", quoted(&self.id));
        ensure!(short_line(&self.label, 64), "invalid input label");
        ensure!(
            INPUT_KINDS.contains(&self.kind.as_str()),
            "unknown input kind"
        );
        if let Some(role) = &self.role {
            ensure!(
                INPUT_ROLES.contains(&role.as_str()),
                "unknown input role {}",
                quoted(role)
            );
        }
        ensure!(
            self.help
                .as_deref()
                .is_none_or(|h| short_line(h, MAX_INPUT_HELP)),
            "invalid input help"
        );
        ensure!(
            self.extensions.len() <= MAX_INPUT_EXTENSIONS,
            "too many input extensions"
        );
        for extension in &self.extensions {
            ensure!(
                (1..=16).contains(&extension.len())
                    && extension
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
                "invalid input extension {}",
                quoted(extension)
            );
        }
        Ok(())
    }
}

/// The `inputs.check` reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputState {
    pub id: String,
    pub state: String,
    /// One line for the owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The version found in the input, such as the dump's game version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl InputState {
    pub fn validate(&self) -> Result<()> {
        ensure!(input_id(&self.id), "invalid input id {}", quoted(&self.id));
        ensure!(
            INPUT_STATES.contains(&self.state.as_str()),
            "unknown input state"
        );
        ensure!(
            self.message.as_deref().is_none_or(|m| short_line(m, 200)),
            "invalid input message"
        );
        ensure!(version_text(&self.version), "invalid input version");
        Ok(())
    }
}

/// Whether a game must be built before it runs, apart from installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildState {
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl BuildState {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            BUILD_STATES.contains(&self.state.as_str()),
            "unknown build state"
        );
        ensure!(version_text(&self.version), "invalid build version");
        Ok(())
    }
}

/// A protocol 3 `library.list` entry: a protocol 2 entry plus the shared features.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameEntryV3 {
    #[serde(flatten)]
    pub base: GameEntry,
    #[serde(default)]
    pub inputs: Vec<InputSpec>,
    #[serde(default)]
    pub build: Option<BuildState>,
    /// Update channel ids, in order; empty when the game has none.
    #[serde(default)]
    pub channels: Vec<String>,
    /// The game offers mods (`mods.list`).
    #[serde(default)]
    pub mods: bool,
}

impl GameEntryV3 {
    pub fn validate(&self, roots: &Roots) -> Result<()> {
        self.base.validate(roots)?;
        ensure!(self.inputs.len() <= MAX_INPUTS, "too many inputs");
        let mut ids = BTreeSet::new();
        for i in &self.inputs {
            i.validate()?;
            ensure!(ids.insert(&i.id), "duplicate input {}", i.id);
        }
        if let Some(b) = &self.build {
            b.validate()?;
        }
        ensure!(
            self.channels.len() <= crate::manifest::MAX_CHANNELS,
            "too many channels"
        );
        let mut seen = BTreeSet::new();
        for c in &self.channels {
            ensure!(valid_channel_id(c), "invalid channel {}", quoted(c));
            ensure!(seen.insert(c), "duplicate channel {c}");
        }
        Ok(())
    }
}

/// One `versions.list` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionInfo {
    pub id: String,
    pub name: String,
    pub channel: String,
    pub installed: bool,
}

impl VersionInfo {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            valid_game_id(&self.id),
            "invalid version id {}",
            quoted(&self.id)
        );
        ensure!(short_line(&self.name, 64), "invalid version name");
        ensure!(valid_channel_id(&self.channel), "invalid channel");
        Ok(())
    }
}

/// One `mods.list` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModInfo {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Where it comes from, in words.
    pub source: String,
    pub default_on: bool,
}

impl ModInfo {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            valid_game_id(&self.id),
            "invalid mod id {}",
            quoted(&self.id)
        );
        ensure!(short_line(&self.title, 128), "invalid mod title");
        ensure!(version_text(&self.version), "invalid mod version");
        ensure!(short_line(&self.source, 200), "invalid mod source");
        Ok(())
    }
}

/// A mod's switch in a profile; the list order is the load order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModChoice {
    pub id: String,
    pub on: bool,
}

/// The active profile as the host applies it to a job or a launch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileApplied {
    pub id: String,
    #[serde(default)]
    pub values: Map<String, Value>,
    #[serde(default)]
    pub mods: Vec<ModChoice>,
}

impl ProfileApplied {
    pub fn validate(&self) -> Result<()> {
        ensure!(valid_game_id(&self.id), "invalid profile id");
        let mut seen = BTreeSet::new();
        for m in &self.mods {
            ensure!(valid_game_id(&m.id), "invalid mod id {}", quoted(&m.id));
            ensure!(seen.insert(&m.id), "duplicate mod {}", m.id);
        }
        Ok(())
    }
}

/// Typed job parameters, carried in `JobPlanParams.params` for protocol 3.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobParamsV3 {
    pub action: String,
    /// The game location MyGS chose; the worker writes only there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(default)]
    pub inputs: BTreeMap<String, PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileApplied>,
    /// The store's own data, such as an install plan's payload.
    #[serde(default)]
    pub payload: Value,
    /// This host's facts; the host always sends them to a protocol 3 adapter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceFacts>,
}

impl JobParamsV3 {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            JOB_ACTIONS.contains(&self.action.as_str()),
            "unknown job action {}",
            quoted(&self.action)
        );
        if let Some(l) = &self.location {
            ensure!(absolute(l), "job location must be an absolute path");
        }
        ensure!(version_text(&self.version), "invalid job version");
        ensure!(
            self.channel.as_deref().is_none_or(valid_channel_id),
            "invalid job channel"
        );
        check_inputs(&self.inputs)?;
        if let Some(p) = &self.profile {
            p.validate()?;
        }
        if let Some(d) = &self.device {
            d.validate()?;
        }
        Ok(())
    }
}

/// Protocol 3 `launch.plan` params: protocol 2's plus the shared features.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaunchParamsV3 {
    #[serde(flatten)]
    pub base: LaunchParams,
    pub device: DeviceFacts,
    #[serde(default)]
    pub inputs: BTreeMap<String, PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_dir: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileApplied>,
}

impl LaunchParamsV3 {
    pub fn validate(&self) -> Result<()> {
        self.device.validate()?;
        check_inputs(&self.inputs)?;
        if let Some(b) = &self.build_dir {
            ensure!(absolute(b), "build_dir must be an absolute path");
        }
        if let Some(p) = &self.profile {
            p.validate()?;
        }
        Ok(())
    }
}

/// A launch plan's request for a compatibility tool; MyGS picks the version and the prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Compat {
    pub kind: String,
    /// A shared environment the extension declares in its manifest's `environments`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
}

impl Compat {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            COMPAT_KINDS.contains(&self.kind.as_str()),
            "unknown compatibility tool {}",
            quoted(&self.kind)
        );
        ensure!(
            self.environment
                .as_deref()
                .is_none_or(|k| key_like(k, 32, b"-")),
            "invalid environment key"
        );
        Ok(())
    }
}

/// The `hello` block of a store-type adapter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreHello {
    /// The store's name as the apps show it.
    pub name: String,
    /// [`STORE_CAPABILITIES`] words.
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// The contract's cloud capability, as its JSON.
    #[serde(default)]
    pub cloud: Value,
}

impl StoreHello {
    /// Returns warnings: unknown capability words are ignored so a newer adapter works.
    pub fn validate(&self) -> Result<Vec<String>> {
        ensure!(short_line(&self.name, 64), "invalid store name");
        Ok(self
            .capabilities
            .iter()
            .filter(|c| !STORE_CAPABILITIES.contains(&c.as_str()))
            .map(|c| format!("store capability {} is unknown", quoted(c)))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn roots() -> Roots {
        Roots {
            install: PathBuf::from("/install"),
            data: PathBuf::from("/data"),
            user: Vec::new(),
            generated: BTreeMap::new(),
            builds: Vec::new(),
            games: Vec::new(),
        }
    }

    fn entry(inputs: serde_json::Value) -> GameEntryV3 {
        serde_json::from_value(json!({
            "id": "game",
            "title": "Game",
            "platform": "ps5",
            "installed": false,
            "inputs": inputs,
        }))
        .unwrap()
    }

    #[test]
    fn thirty_two_inputs_are_accepted_and_thirty_three_refused() {
        let r = roots();
        let inputs = |count: usize| -> serde_json::Value {
            (0..count)
                .map(|i| json!({"id": format!("i{i}"), "label": format!("Input {i}"), "kind": "file"}))
                .collect()
        };
        entry(inputs(32)).validate(&r).unwrap();
        assert!(entry(inputs(33)).validate(&r).is_err());
    }

    #[test]
    fn kind_any_is_accepted_and_other_kinds_are_refused() {
        let r = roots();
        entry(json!([{"id": "game", "label": "Your game", "kind": "any"}]))
            .validate(&r)
            .unwrap();
        assert!(
            entry(json!([{"id": "game", "label": "Your game", "kind": "other"}]))
                .validate(&r)
                .is_err()
        );
    }

    #[test]
    fn role_and_help_reach_the_library_entry() {
        let r = roots();
        let full = entry(json!([{
            "id": "game",
            "label": "Your game",
            "kind": "file",
            "role": "game",
            "optional": true,
            "help": "Pick the copy you own",
            "extensions": ["nup", "xci"],
        }]));
        full.validate(&r).unwrap();
        let input = serde_json::to_value(&full.inputs[0]).unwrap();
        assert_eq!(input["role"], "game");
        assert_eq!(input["optional"], true);
        assert_eq!(input["help"], "Pick the copy you own");
        assert_eq!(input["extensions"], json!(["nup", "xci"]));

        let bad = |extra: serde_json::Value| -> GameEntryV3 {
            let mut input = json!({"id": "game", "label": "Your game", "kind": "file"});
            input
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            entry(json!([input]))
        };
        for invalid in [
            json!({"role": "runtime"}),
            json!({"help": "x".repeat(MAX_INPUT_HELP + 1)}),
            json!({"extensions": ["NUP"]}),
            json!({"extensions": [".nup"]}),
            json!({"extensions": (0..17).map(|i| format!("e{i}")).collect::<Vec<_>>()}),
        ] {
            assert!(
                bad(invalid.clone()).validate(&r).is_err(),
                "accepted {invalid}"
            );
        }
    }
}
