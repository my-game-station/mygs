//! The host's programs, installed together in one folder.
use std::path::{Path, PathBuf};

pub const HOST: &str = "myhost";
pub const GUARDIAN: &str = "myguardian";
pub const CAPTURE: &str = "capture-station";
pub const CLIENT: &str = "myclient";
pub const HID_GUARD: &str = "myinputv-guard";
pub const MYNAV: &str = "mynav.exe";

pub fn libexec() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.to_owned())
}

pub fn mynav_guardian(dir: &Path) -> Option<PathBuf> {
    let guardian = dir.join(GUARDIAN);
    (guardian.is_file() && guardian.to_str().is_some() && dir.join(MYNAV).is_file())
        .then_some(guardian)
}

pub fn mynav() -> Option<PathBuf> {
    let path = std::env::current_exe()
        .ok()?
        .with_file_name(MYNAV)
        .canonicalize()
        .ok()?;
    path.is_file().then_some(path)
}

/// The program beside this process's own executable (the host's partners live together).
pub fn beside_self(program: &str) -> std::io::Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name(program))
}
