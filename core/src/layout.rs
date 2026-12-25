//! Folder, file, socket and unit names. The app and the host of one machine use the same ones.
use std::path::{Path, PathBuf};

/// Host settings, stores and environments under the config home.
pub const CONFIG: &str = "mygs";
/// The host profile under `~/.config` (pairing, devices, host identity).
pub const PROFILE: &str = "mygs-host";
/// The desktop app's state under the config home.
pub const DESKTOP_CONFIG: &str = "mygs-desktop";
/// Host data under the data home: library state, jobs, environments, runtimes, progress.
pub const DATA: &str = "mygs";
/// The desktop app's data under the data home: the host log and the sign-in browser.
pub const DESKTOP_DATA: &str = "mygs-desktop";
/// The control and API sockets' folder under `$XDG_RUNTIME_DIR`.
pub const SOCKETS: &str = "mygs-host";
/// The host's systemd user unit.
pub const UNIT: &str = "mygs-host.service";
/// The desktop app's login entry under the config home's autostart directory.
pub const AUTOSTART: &str = "mygs.desktop";

pub fn autostart(config_home: &Path) -> PathBuf {
    config_home.join("autostart").join(AUTOSTART)
}

/// GPU and compute caches belong to the host, which also runs without the desktop app.
pub fn host_cache(home: &Path) -> PathBuf {
    home.join(".local/opt/mygs/cache")
}

pub fn data(data_home: &Path) -> PathBuf {
    data_home.join(DATA)
}

pub fn config(config_home: &Path) -> PathBuf {
    config_home.join(CONFIG)
}

/// The default host profile, `<home>/.config/<profile>`.
pub fn profile(home: &Path) -> PathBuf {
    home.join(".config").join(PROFILE)
}
