use anyhow::{Context, Result, bail, ensure};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

pub(crate) const JSON_LIMIT: u64 = 32 * 1024 * 1024;
static TEMP_ID: AtomicU64 = AtomicU64::new(0);

pub(crate) fn private_dir(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute(),
        "Epic configuration directory must be absolute"
    );
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .context("Could not create the private Epic configuration directory")?;
    let meta =
        fs::symlink_metadata(path).context("Could not inspect Epic configuration directory")?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "Epic configuration directory must not be a symbolic link"
    );
    ensure!(
        std::os::unix::fs::MetadataExt::uid(&meta) == unsafe { libc::geteuid() },
        "Epic configuration directory has a different owner"
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

/// Legendary receives umask 077. This also fixes permissions of preexisting
/// files without following symlinks planted inside its private state directory.
pub(crate) fn secure_tree(path: &Path) -> Result<()> {
    private_dir(path)?;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        if meta.file_type().is_symlink() {
            bail!("Epic configuration contains a symbolic link; remove it before continuing");
        }
        if meta.is_dir() {
            secure_tree(&entry.path())?;
        } else if meta.is_file() {
            fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o600))?;
        } else {
            bail!("Epic configuration contains a non-regular file");
        }
    }
    Ok(())
}

/// The file was read, but does not hold what it should.
#[derive(Debug)]
pub(crate) struct InvalidJson;
impl std::fmt::Display for InvalidJson {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Epic configuration contains invalid JSON")
    }
}
impl std::error::Error for InvalidJson {}

pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    read_json_limited(path, JSON_LIMIT)
}

pub(crate) fn read_json_limited<T: DeserializeOwned>(path: &Path, limit: u64) -> Result<Option<T>> {
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => bail!("Could not safely read Epic configuration"),
    };
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= limit,
        "Epic configuration is not a regular bounded JSON file"
    );
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "Epic configuration exceeds its size limit"
    );
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| InvalidJson.into())
}

pub(crate) fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let parent = path.parent().context("Epic state file has no parent")?;
    private_dir(parent)?;
    let bytes = serde_json::to_vec(value)?;
    ensure!(
        bytes.len() as u64 <= JSON_LIMIT,
        "Epic state exceeds its size limit"
    );
    let tmp = parent.join(format!(
        ".mygs-{}-{}.tmp",
        std::process::id(),
        TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}
