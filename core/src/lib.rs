//! The MyGS game library: the shared game model, local games and extension sources.
//! Store discovery lives in each store's `stores/<store>` crate.
pub mod cloud_record;
pub mod content_lease;
pub mod controllers;
pub mod exclusive_lock;
pub mod extension_source;
pub mod home;
pub mod inspect;
pub mod launch_link;
pub mod layout;
pub mod local;
pub mod log;
pub mod log_file;
pub mod machine_name;
pub mod programs;
pub mod progress;
pub mod secret_tool;
pub mod settings_page;
pub mod settings_registry;
pub mod spawner;
pub mod sweep;

use mygs_extension::protocol::Identity;
pub use mygs_extension::recomp_changes::hidden;
pub use mygs_extension::version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const READ_LIMIT: u64 = 1024 * 1024;

/// A regular file of at most 1 MiB, opened without following a final symlink.
pub fn read_limited(path: &Path) -> Option<Vec<u8>> {
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.len() > READ_LIMIT {
        return None;
    }
    let mut out = Vec::new();
    f.by_ref().take(READ_LIMIT + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 <= READ_LIMIT).then_some(out)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryGame {
    pub id: String,
    pub source: String,
    pub source_id: String,
    pub name: String,
    /// The legacy single id; `ids` lists it too.
    pub identity: Option<Identity>,
    /// Every id the source sent, in its order (STANDARD.md, game ids).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<Identity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controllers: Option<controllers::Controllers>,
    pub installed: bool,
    pub launch_ready: bool,
    pub readiness_reason: String,
}

pub fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Favorites and preferences saved before extensions used bare 64-hex ids: an extension's
/// game (id `<extension>/<game>`) is still found by its bare game id.
pub fn resolve_stored_id<'a>(stored: &str, games: &'a [LibraryGame]) -> Option<&'a LibraryGame> {
    if let Some(g) = games.iter().find(|g| g.id == stored) {
        return Some(g);
    }
    let bare = stored.len() == 64 && stored.bytes().all(|c| c.is_ascii_hexdigit());
    let extension_game = |g: &LibraryGame| {
        g.id.strip_prefix(g.source.as_str())
            .and_then(|rest| rest.strip_prefix('/'))
            == Some(g.source_id.as_str())
    };
    games
        .iter()
        .find(|g| bare && extension_game(g) && g.source_id == stored)
}
