//! Owner-only files in a profile directory: one lock, atomic replace, 0600 in a 0700
//! directory, symlinks refused. Also the profile's first initialization.
use crate::{HostConfig, random_token};
use anyhow::{Context, Result, ensure};
use mss_transport::ServerIdentity;
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

fn now_ms() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}
pub(crate) fn profile_dir_exists(profile: &Path) -> Result<bool> {
    if profile.as_os_str().is_empty() {
        return Ok(false);
    }
    // Check ancestors before interpreting a missing component as an absent profile.
    let mut current = PathBuf::new();
    for component in profile.components() {
        ensure!(
            !matches!(component, std::path::Component::ParentDir),
            "parent traversal in profile"
        );
        current.push(component);
        let metadata = match std::fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        ensure!(
            !metadata.file_type().is_symlink(),
            "symlink in profile path"
        );
        ensure!(metadata.is_dir(), "invalid profile directory");
    }
    Ok(true)
}

pub(crate) fn profile_dir(profile: &Path) -> Result<()> {
    ensure!(profile_dir_exists(profile)?, "profile directory is missing");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(profile, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}
fn read_private(path: &Path) -> Result<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file() && !meta.file_type().is_symlink() && meta.len() <= 1024 * 1024,
        "invalid private file"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        ensure!(
            meta.uid() == unsafe { libc::geteuid() } && meta.permissions().mode() & 0o077 == 0,
            "private file accessible to other users"
        );
    }
    Ok(std::fs::read(path)?)
}
// Keep one stable lock inode. Kernel-held locks release on crash; filesystem
// marker directories do not. Never unlink this file while holding the lock.
pub(crate) struct Lock {
    _file: std::fs::File,
}
impl Drop for Lock {
    fn drop(&mut self) {
        // A concurrent fork can inherit this open-file description until exec. Closing our
        // descriptor alone would leave its lock held by that child after the operation ends.
        let _ = self._file.unlock();
    }
}
impl Lock {
    fn take(profile: &Path) -> Result<Self> {
        Self::take_named(profile, ".pairing.lockfile")
    }

    fn take_named(profile: &Path, lock_name: &str) -> Result<Self> {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let path = profile.join(lock_name);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file() && metadata.permissions().mode() & 0o077 == 0,
            "invalid profile lock permissions"
        );
        file.try_lock().context("profile write already active")?;
        Ok(Self { _file: file })
    }
    /// `take`, waiting up to a second for a short holder (a `last_seen` stamp) to finish.
    /// Owner writes use this so they never fail because a stamp was being written.
    pub(crate) fn wait(profile: &Path) -> Result<Self> {
        Self::wait_named(profile, ".pairing.lockfile")
    }

    pub(crate) fn wait_named(profile: &Path, lock_name: &str) -> Result<Self> {
        let deadline = std::time::Instant::now() + LOCK_WAIT;
        loop {
            match Self::take_named(profile, lock_name) {
                Ok(lock) => return Ok(lock),
                Err(_) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => return Err(error),
            }
        }
    }
}
/// How long an owner write waits for the profile lock.
const LOCK_WAIT: Duration = Duration::from_secs(1);
fn atomic_private(profile: &Path, name: &str, data: &[u8]) -> Result<()> {
    crate::operations::jobs::on_disk(|| write_private(profile, name, data))
}
fn write_private(profile: &Path, name: &str, data: &[u8]) -> Result<()> {
    let destination = profile.join(name);
    if destination.exists() {
        let _ = read_private(&destination)?;
    }
    let tmp = profile.join(format!(".pairing-write-{}", random_token()?));
    let result = (|| -> Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&tmp, &destination)?;
        std::fs::File::open(profile)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}
/// Read, change and write back one owner-only file in the profile under the profile
/// lock. `change` gets the file's bytes (`None` when there is no file) and returns the bytes
/// to write (`None` leaves the file as it is) with its result.
pub(crate) fn edit_private_file<T>(
    profile: &Path,
    name: &str,
    change: impl FnOnce(Option<&[u8]>) -> Result<(Option<Vec<u8>>, T)>,
) -> Result<T> {
    profile_dir(profile)?;
    let _lock = Lock::wait(profile)?;
    edit_private_file_locked(profile, name, change)
}

/// The caller holds the lock that protects this file.
pub(crate) fn edit_private_file_locked<T>(
    profile: &Path,
    name: &str,
    change: impl FnOnce(Option<&[u8]>) -> Result<(Option<Vec<u8>>, T)>,
) -> Result<T> {
    let path = profile.join(name);
    let current = read_private_if_present(&path)?;
    let (next, result) = change(current.as_deref())?;
    if let Some(bytes) = next {
        atomic_private(profile, name, &bytes)?;
    }
    Ok(result)
}

pub(crate) fn read_private_if_present(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(Some(read_private(path)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Initialize only an empty private profile: nothing but the lock, this device's
/// `identity`, and what a cut before `host.json` leaves (`host.der`, write temporaries).
/// `host.der` is rewritten from the existing identity and `host.json` is written last, so
/// any other file or a finished profile is refused and never replaced.
pub fn initialize_profile(profile: &Path, config: HostConfig) -> Result<()> {
    fn empty_profile(profile: &Path) -> Result<()> {
        for entry in std::fs::read_dir(profile)? {
            // The daemon may have made this device's key before the worker's first start.
            let name = entry?.file_name();
            // host.der and write temporaries are what a cut before host.json leaves.
            ensure!(
                name == ".pairing.lockfile"
                    || name == "identity"
                    || name == "host.der"
                    || name.to_string_lossy().starts_with(".pairing-write-"),
                "profile is not empty; choose a new empty directory or recover the existing profile"
            );
        }
        Ok(())
    }
    config.validate()?;
    std::fs::create_dir_all(profile)?;
    // Refuse unrelated directories before changing their permissions.
    empty_profile(profile)?;
    profile_dir(profile)?;
    let _lock = Lock::take(profile)?;
    // Another initialization may have completed while we acquired the lock.
    empty_profile(profile)?;
    let identity = ServerIdentity::load_or_create(profile.join("identity"))?;
    atomic_private(profile, "host.der", identity.certificate_der())?;
    // host.json last: the supervisor reruns `init` only while it is missing.
    atomic_private(profile, "host.json", &serde_json::to_vec_pretty(&config)?)
}

/// The current time in Unix milliseconds.
pub fn unix_ms() -> Result<u64> {
    now_ms()
}

/// The profile's `host.json`, replaced by `replacement` when given. Nothing is written
/// before the result validates, and an unchanged file is not rewritten.
pub fn reload_config(profile: &Path, replacement: Option<HostConfig>) -> Result<HostConfig> {
    profile_dir(profile)?;
    let _lock = Lock::wait(profile)?;
    let bytes = read_private(&profile.join("host.json"))?;
    let current: serde_json::Value = serde_json::from_slice(&bytes)?;
    let config = match replacement {
        Some(config) => config,
        None => serde_json::from_value(current.clone())?,
    };
    config.validate()?;
    if serde_json::to_value(&config)? != current {
        atomic_private(profile, "host.json", &serde_json::to_vec_pretty(&config)?)?;
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_first_initialization_leaves_no_host_json() {
        let profile = tempfile::tempdir().unwrap();
        // A directory where host.der goes makes the certificate write fail.
        std::fs::create_dir(profile.path().join("host.der")).unwrap();
        assert!(initialize_profile(profile.path(), HostConfig::default()).is_err());
        assert!(!profile.path().join("host.json").exists());
    }

    #[test]
    fn initialization_resumes_after_a_cut_before_host_json() {
        let profile = tempfile::tempdir().unwrap();
        for name in ["host.der", ".pairing-write-cut"] {
            atomic_private(profile.path(), name, b"partial").unwrap();
        }
        initialize_profile(profile.path(), HostConfig::default()).unwrap();
        HostConfig::load(&profile.path().join("host.json")).unwrap();
        assert_ne!(
            std::fs::read(profile.path().join("host.der")).unwrap(),
            b"partial"
        );
    }
}
