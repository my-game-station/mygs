//! MyGS Epic library and external Legendary adapter.
//!
//! This MIT adapter invokes an independently installed Legendary executable. It
//! does not embed Legendary or Heroic code. See the crate README for the external
//! command and JSON format references.
mod cloud;
mod cloud_copy;
mod cloud_filter;
mod cloud_place;
mod cloud_read;
mod contract;
mod credentials;
mod device_code;
mod files;
#[cfg(test)]
#[path = "../../home_for_tests.rs"]
mod home_for_tests;
mod language;
mod page;
mod play;
mod prerequisites;
mod process;
mod progress;
mod relocate;
mod service;
mod types;
mod umu;
pub mod uninstall;

pub use cloud::{
    CloudChoice, RECORD_STORE, SaveFolder, has_cloud_saves, record_game_id, retry_after,
};
pub use contract::{
    AfterSignIn, BROWSER_LOGIN_URL, CloudHost, EpicStore, FINISH_PREFIX, LOGIN_URL, ROUTE,
    SaveBackup, SaveUser, game_ids, launch_failure, store_error, store_error_of,
};
pub use credentials::{EpicVault, KEYRING_MESSAGE, VaultFuture};
pub use device_code::{Auth, CLIENT_FILE, EpicHttp, HttpFuture, HttpRequest, HttpResponse, OAUTH};
pub use language::{language_code, language_name};
pub use play::{PLAY_OFFLINE, UPDATE_AND_PLAY};
pub use prerequisites::install as install_requirements;
pub use service::{
    EpicService, default_root, discover_cached_library, download_job, read_installation,
    validate_installation,
};
pub use types::*;

/// The folder this store's games install into inside a game location.
pub const GAMES_FOLDER: &str = "Epic Games";
