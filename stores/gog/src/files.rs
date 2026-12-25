//! The store's files in its data folder: `library.json`, `installed.json`, `account.json` and
//! the `partial/<game>` markers. 0600 files in 0700 folders, written atomically, links
//! refused, each with a version field. No token is ever kept here (the Secret Service holds
//! the refresh token); gogdl sees one only in a run folder while it runs (`gogdl::AuthRun`).
use mygs_store_contract::{ErrorCategory, StoreError, StoreResult, codes};
use serde::{Serialize, de::DeserializeOwned};
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const VERSION: u32 = 1;
const LIMIT: u64 = 32 * 1024 * 1024;
static TEMP_ID: AtomicU64 = AtomicU64::new(0);

pub(crate) fn storage(cause: impl std::fmt::Display) -> StoreError {
    StoreError::new(
        ErrorCategory::Storage,
        codes::STORAGE,
        "GOG could not use its data folder",
    )
    .with_detail(mygs_library::log::redact(&cause.to_string()).into_owned())
}

/// Creates `path` 0700 and refuses a link or a folder of another user.
pub(crate) fn private_dir(path: &Path) -> StoreResult<()> {
    if !path.is_absolute() {
        return Err(storage("data folder is not absolute"));
    }
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(storage)?;
    let meta = fs::symlink_metadata(path).map_err(storage)?;
    if !meta.is_dir() || meta.file_type().is_symlink() || meta.uid() != unsafe { libc::geteuid() } {
        return Err(storage("data folder is a link or not ours"));
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(storage)
}

/// The file's JSON, `None` when it is missing. A link, a huge file or bad JSON is an error.
pub(crate) fn read<T: DeserializeOwned>(path: &Path) -> StoreResult<Option<T>> {
    let Some(bytes) = read_bytes(path)? else {
        return Ok(None);
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| storage("invalid JSON"))
}

/// The file can be read, but does not hold a `T`.
pub(crate) fn damaged<T: DeserializeOwned>(path: &Path) -> StoreResult<bool> {
    Ok(read_bytes(path)?.is_some_and(|bytes| serde_json::from_slice::<T>(&bytes).is_err()))
}

fn read_bytes(path: &Path) -> StoreResult<Option<Vec<u8>>> {
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(storage(e)),
    };
    let meta = file.metadata().map_err(storage)?;
    if !meta.is_file() || meta.len() > LIMIT {
        return Err(storage("not a bounded regular file"));
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(storage)?;
    Ok(Some(bytes))
}

pub(crate) fn write<T: Serialize>(path: &Path, value: &T) -> StoreResult<()> {
    let parent = path.parent().ok_or_else(|| storage("no parent folder"))?;
    private_dir(parent)?;
    let bytes = serde_json::to_vec(value).map_err(storage)?;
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
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(storage)
}

/// Removes a file; a missing one is not an error.
pub(crate) fn remove(path: &Path) -> StoreResult<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(storage(e)),
        _ => Ok(()),
    }
}

/// Removes a folder tree; a missing one is not an error.
pub(crate) fn remove_tree(path: &Path) -> StoreResult<()> {
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(storage(e)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_private_atomic_and_refuse_links() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data/one.json");
        write(&path, &serde_json::json!({"version": VERSION})).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let read_back: serde_json::Value = read(&path).unwrap().unwrap();
        assert_eq!(read_back["version"], VERSION);
        assert!(
            read::<serde_json::Value>(&dir.path().join("none"))
                .unwrap()
                .is_none()
        );
        let link = dir.path().join("data/link.json");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(read::<serde_json::Value>(&link).is_err());
        assert_eq!(fs::read_dir(dir.path().join("data")).unwrap().count(), 2);
    }
}
