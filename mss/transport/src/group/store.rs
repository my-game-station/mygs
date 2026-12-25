use super::*;
use anyhow::{bail, ensure};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const FILE: &str = "group.json";
const VERSION: u32 = 1;
const MAX_FILE: u64 = 32 * 1024 * 1024;

/// `group.json`: this device's copy of the group record.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct GroupFile {
    pub version: u32,
    pub group: Option<GroupInfo>,
    pub me: DeviceId,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct GroupInfo {
    pub id: GroupId,
    pub name: String,
}

pub fn refuse_link(path: &Path) -> Result<()> {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        bail!("{} must not be a symlink", path.display());
    }
    Ok(())
}

/// Atomic owner-only write of `directory/file` (0600 in a 0700 directory, links refused).
/// Expects a dedicated directory: it sets that directory to 0700.
pub fn save_private(directory: &Path, file: &str, bytes: &[u8]) -> Result<()> {
    refuse_link(directory)?;
    std::fs::create_dir_all(directory)?;
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(directory.join(file)).map_err(|e| e.error)?;
    Ok(())
}

/// `directory/file` as `T`, or `None` when it is missing. Links, files over `max` bytes and
/// files other users can read are refused; `what` names the file in the error.
pub fn load_private<T: serde::de::DeserializeOwned>(
    directory: &Path,
    file: &str,
    max: u64,
    what: &str,
) -> Result<Option<T>> {
    refuse_link(directory)?;
    let path = directory.join(file);
    let meta = match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    ensure!(meta.is_file() && meta.len() <= max, "invalid {what}");
    ensure!(
        meta.permissions().mode() & 0o077 == 0,
        "{what} is accessible to other users"
    );
    Ok(Some(serde_json::from_slice(&std::fs::read(&path)?)?))
}

impl GroupFile {
    pub fn alone(me: DeviceId) -> GroupFile {
        GroupFile {
            version: VERSION,
            group: None,
            me,
            entries: Vec::new(),
        }
    }
    /// A missing file is `alone`.
    pub fn load(directory: &Path, me: &DeviceId) -> Result<GroupFile> {
        let Some(file) = load_private::<GroupFile>(directory, FILE, MAX_FILE, "group file")? else {
            return Ok(GroupFile::alone(me.clone()));
        };
        ensure!(file.version == VERSION, "unsupported group file version");
        ensure!(&file.me == me, "group file belongs to another device key");
        Ok(file)
    }
    /// Atomic owner-only write (0600 in a 0700 directory). Expects a dedicated directory: it
    /// sets that directory to 0700.
    pub fn save(&self, directory: &Path) -> Result<()> {
        save_private(directory, FILE, &serde_json::to_vec(self)?)
    }
}
