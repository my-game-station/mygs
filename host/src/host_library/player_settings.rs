//! Player settings (STANDARD.md 6.1) live on the device that plays: per extension for every game
//! (`clients/<uuid>/emulators/<ext>.json`) and per game (`clients/<uuid>/games/<id>.json`).
//! A paired device writes them through the page routes.
use super::profiles;
use serde_json::{Map, Value};
use std::path::Path;

/// The device's stored values; an unreadable file is logged (never its contents) and counts as none.
pub(super) fn stored_player(clients: &Path, client: &str, ext: &str) -> Map<String, Value> {
    profiles::read_emulator(clients, client, ext).unwrap_or_else(|e| {
        mygs_library::log::line(
            "host",
            &format!(
                "myhost host: stored player settings of {ext} are unreadable and ignored: {e:#}"
            ),
        );
        Map::new()
    })
}
