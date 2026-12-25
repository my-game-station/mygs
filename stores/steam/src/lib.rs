//! Steam discovery for the MyGS library.
pub(crate) mod appinfo;
#[cfg(test)]
#[path = "../../home_for_tests.rs"]
mod home_for_tests;
mod input_configs;
pub use appinfo::{LibraryAssets, VariantKind, library_assets, variant_kind};
mod avatar;
mod depot_files;
pub mod install_script;
mod partial;
pub mod playtime;
mod process;
mod service;
pub mod steam;
pub mod stream_display;
mod types;
pub mod vdf;
pub use process::OLDER_HELPER;
pub use service::{
    SteamService, default_root, discover_cached_library, download_job, ensure_installation_idle,
    valid_app, validate_installation, validate_installation_for,
};
pub use types::{DownloadJob, Launch, OwnedGame, SteamLibrary, StoredJob};

pub mod client;
pub mod consent;
pub mod policy;
pub mod progress;
pub mod required_launcher;
pub mod standalone;
pub mod steam_app;
pub mod steam_input_layouts;

pub mod installation;

pub mod environment;

pub mod environment_account;

pub mod session_monitor;

pub mod installation_lease;

pub mod native_saves;

mod core_auth_budget;

pub mod credentials;

mod core_process;
pub mod session_coordinator;

pub mod reconnect;

mod core_login_state;

pub mod content;

pub mod capabilities;

mod state_files;

pub mod core_reference;

pub mod contract;
mod page;
pub use contract::{HostFacts, ProgressFacts, RuntimeTools, SteamStore};

/// The folder this store's games install into inside a game location.
pub const GAMES_FOLDER: &str = "Steam";
