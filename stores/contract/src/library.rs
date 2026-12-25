//! Owned and installed games.
pub use mygs_library::controllers::{
    Controllers, Device as ControllerDevice, SupportLevel as ControllerSupportLevel,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallState {
    NotInstalled,
    Installing,
    Installed,
    UpdateAvailable,
    Broken,
}

/// Who owns an installed copy. A copy owned by another client is data, not a special case:
/// `read_only` says MyGS may launch it but must not change it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "owner", rename_all = "snake_case")]
pub enum InstallOwner {
    Mygs,
    Client { name: String, read_only: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Linux,
    Windows,
    Macos,
}

/// Artwork references (URLs or cache paths), each optional.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Artwork {
    pub cover: Option<String>,
    pub hero: Option<String>,
    pub logo: Option<String>,
    pub icon: Option<String>,
}

/// One installed copy. A game can have several (one MyGS installed, one another client
/// installed); the owner picks which one launches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installation {
    /// Stable within the game.
    pub id: String,
    pub path: std::path::PathBuf,
    pub owner: InstallOwner,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreGame {
    /// Stable within its store.
    pub id: String,
    pub title: String,
    pub artwork: Artwork,
    /// The platform of the installed or default build.
    pub platform: Platform,
    /// Every platform the store offers a build for; never empty.
    #[serde(default)]
    pub platforms: Vec<Platform>,
    pub install: InstallState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<InstallOwner>,
    /// Installed or download size in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_size: Option<u64>,
    /// The installed build, read by route evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub installations: Vec<Installation>,
    /// The installation the owner chose; `None` means the store picks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_installation: Option<String>,
    /// Whether the store keeps this game's saves in its cloud; `None` when it does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_saves: Option<bool>,
    /// Controller metadata supplied by the store, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controllers: Option<Controllers>,
    /// Every id this game is known by, most specific first (`crate::identity`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<crate::Identity>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn controller_metadata_round_trips_and_older_games_omit_it() {
        let older = json!({
            "id": "620", "title": "Portal 2", "artwork": {}, "platform": "linux",
            "platforms": ["linux"], "install": "not_installed"
        });
        let mut game: StoreGame = serde_json::from_value(older).unwrap();
        assert_eq!(game.controllers, None);
        assert!(
            serde_json::to_value(&game)
                .unwrap()
                .get("controllers")
                .is_none()
        );
        game.controllers = Some(Controllers {
            level: Some(ControllerSupportLevel::Full),
            devices: vec![ControllerDevice::Dualsense, ControllerDevice::Dualshock4],
            configured_devices: vec![ControllerDevice::SteamDeck],
            ..Default::default()
        });
        let wire = serde_json::to_value(&game).unwrap();
        assert_eq!(
            wire["controllers"],
            json!({"level": "full", "devices": ["dualsense", "dualshock4"], "configured_devices": ["steam_deck"]})
        );
        assert_eq!(serde_json::from_value::<StoreGame>(wire).unwrap(), game);
    }
}
