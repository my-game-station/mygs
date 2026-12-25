// SPDX-License-Identifier: MIT

use serde::{Deserialize, Serialize};

/// Controller support reported by a game's metadata source.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Controllers {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<SupportLevel>,
    /// Families reported as supported by the game itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<Device>,
    /// Families named by a remapping configuration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub configured_devices: Vec<Device>,
    /// The game's input action manifest, relative to its installation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_manifest: Option<String>,
    /// The standard input template the game names instead of its own actions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_index: Option<u32>,
    /// The game's official layout files, by the family each was made for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub official_configs: Vec<OfficialConfig>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfficialConfig {
    pub device: Device,
    /// The file's id at its source, digits only.
    pub id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportLevel {
    Full,
    Partial,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Device {
    Xbox,
    #[serde(rename = "xbox_360")]
    Xbox360,
    Dualshock4,
    Dualsense,
    DualsenseEdge,
    SwitchPro,
    Generic,
    SteamController,
    SteamDeck,
}
