//! Shared bounded state I/O. Secret token transport keeps its dedicated zeroing paths.
use anyhow::{Context, Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};
pub(crate) fn read_bytes(path: &Path, limit: u64, private: bool) -> Result<Option<Vec<u8>>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.len() <= limit
            && (!private || meta.mode() & 0o077 == 0),
        "Invalid private Steam state"
    );
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "Steam state exceeds its size limit"
    );
    Ok(Some(bytes))
}
pub(crate) fn read_json<T: DeserializeOwned>(
    path: &Path,
    limit: u64,
    private: bool,
) -> Result<Option<T>> {
    read_bytes(path, limit, private)?
        .map(|bytes| serde_json::from_slice(&bytes).context("Invalid Steam state"))
        .transpose()
}
pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("Steam state parent is unavailable")?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    serde_json::to_writer(&mut file, value)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_owner_reads_reject_links_and_nonprivate_or_oversized_state() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("state");
        write_json(&file, &serde_json::json!({"value":1})).unwrap();
        assert!(
            read_json::<serde_json::Value>(&file, 1024, true)
                .unwrap()
                .is_some()
        );
        assert!(read_bytes(&file, 2, true).is_err());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_bytes(&file, 1024, true).is_err());
        assert!(read_bytes(&file, 1024, false).is_ok());
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(file, &link).unwrap();
        assert!(read_bytes(&link, 1024, false).is_err());
    }
    #[test]
    fn atomic_publication_replaces_a_complete_record_with_private_mode() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("state");
        write_json(&file, &vec![1; 100]).unwrap();
        write_json(&file, &vec![2; 2]).unwrap();
        assert_eq!(
            read_json::<Vec<i32>>(&file, 1024, true).unwrap().unwrap(),
            vec![2, 2]
        );
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}
