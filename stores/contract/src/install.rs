//! Install plans and job workers. A plan becomes one record on the host's shared
//! job queue: `action` maps to the job kind, `payload` is stored in the record, and the
//! worker the store supplies for that action runs it. This crate does not depend on the
//! host: the host wraps a `JobWorker` in its own async worker (see `mygs_downloads`'s
//! conversions for the shared shapes).
use crate::error::StoreResult;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The install jobs a store can run. The serde names equal the job kinds they map to. There
/// is no cloud upload here: the host owns that job and calls `Store::cloud` (see `cloud`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobAction {
    Download,
    Update,
    Verify,
    Repair,
    Move,
    Uninstall,
    /// Adopt game files already on disk (`InstallRequest::source`).
    Import,
}

impl JobAction {
    pub const ALL: [JobAction; 7] = [
        JobAction::Download,
        JobAction::Update,
        JobAction::Verify,
        JobAction::Repair,
        JobAction::Move,
        JobAction::Uninstall,
        JobAction::Import,
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallRequest {
    pub game: String,
    pub action: JobAction,
    /// The library folder chosen by the owner; `None` means the store's default.
    #[serde(default)]
    pub location: Option<PathBuf>,
    /// Languages resolved by the host from the global and per-game setting.
    #[serde(default)]
    pub languages: Vec<String>,
    /// The build platform to install; `None` lets the store choose from `StoreGame::platforms`.
    #[serde(default)]
    pub platform: Option<crate::Platform>,
    /// For `Import`: the folder holding the game files to adopt.
    #[serde(default)]
    pub source: Option<PathBuf>,
}

/// Bytes a plan needs at one location.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocationNeed {
    pub path: PathBuf,
    pub bytes: u64,
    #[serde(default)]
    pub free: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstallPlan {
    pub game: String,
    pub action: JobAction,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub cover: Option<String>,
    pub locations: Vec<LocationNeed>,
    #[serde(default)]
    pub download_bytes: Option<u64>,
    pub languages: Vec<String>,
    /// The program that moves the bytes, when the owner should see it.
    #[serde(default)]
    pub transfer: Option<String>,
    /// Store-owned job payload, stored in the job record as is.
    pub payload: serde_json::Value,
}

/// Same fields and serde shape as the job record's progress.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct JobProgress {
    pub done: Option<u64>,
    pub total: Option<u64>,
    pub fraction: Option<f64>,
    pub bytes_per_second: Option<u64>,
    pub eta_seconds: Option<u64>,
    /// What the job does while it moves no data: one of `crate::steps`, else dropped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
}

/// One run of a job, built by the host from its job record.
#[derive(Debug, Clone, PartialEq)]
pub struct JobInput {
    pub id: String,
    pub game: String,
    pub action: JobAction,
    pub payload: serde_json::Value,
    /// Where an earlier run stopped; a worker resumes from here.
    pub progress: JobProgress,
    /// The run after a cancel: remove partial data unless `keep_data`.
    pub cancelled: bool,
    pub keep_data: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobOutcome {
    Completed(serde_json::Value),
    /// Returned once the stop signal turned true.
    Stopped,
}

pub trait ProgressSink: Send + Sync {
    fn report(&self, progress: JobProgress);
}

pub trait StopSignal: Send + Sync {
    fn stopped(&self) -> bool;
}

/// Runs one kind of install job. Blocking: the host calls it on a blocking thread. Errors carry
/// an already redacted `detail`.
pub trait JobWorker: Send + Sync {
    fn run(
        &self,
        job: &JobInput,
        progress: &dyn ProgressSink,
        stop: &dyn StopSignal,
    ) -> StoreResult<JobOutcome>;
}

/// A game's partial install data on disk: staged downloads and what an unfinished install
/// created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialData {
    pub game: String,
    pub bytes: u64,
    /// The newest write to it. Data an earlier discard already took away but did not finish
    /// deleting, and a record with no data left, answer the Unix epoch.
    pub written: SystemTime,
}

/// The file bytes under `path` and its newest change time, never following a link. A missing
/// path is `(0, None)`; an entry that cannot be read is skipped.
pub fn measure_tree(path: &Path) -> (u64, Option<SystemTime>) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return (0, None);
    };
    let (mut bytes, mut newest) = (0, meta.modified().ok());
    if meta.is_file() {
        bytes = mygs_library::sweep::disk_bytes(&meta);
    } else if meta.is_dir() {
        for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
            let (size, changed) = measure_tree(&entry.path());
            bytes += size;
            newest = newest.max(changed);
        }
    }
    (bytes, newest)
}

/// Where a Move puts an install, checked before any byte moves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveTarget {
    /// The install's new folder: `parent` joined with the install's folder name.
    pub target: PathBuf,
    /// The new folder is on the install's disk, so a rename moves it without copying.
    pub same_disk: bool,
    /// What the copy needs at the destination; 0 on the same disk.
    pub bytes: u64,
}

fn refused(message: &str) -> crate::StoreError {
    crate::StoreError::new(
        crate::ErrorCategory::Internal,
        crate::codes::INVALID_REQUEST,
        message,
    )
}

/// Checks a Move of the install at `current` into `parent` (which may not exist yet): an
/// absolute folder outside the install, writable, where no folder of that name exists, with
/// room for a copy when it is on another disk. Refusals are `invalid-request` or
/// `storage-full`; nothing is written except a probe file that is removed at once.
pub fn move_target(current: &Path, parent: &Path) -> StoreResult<MoveTarget> {
    use std::os::unix::fs::MetadataExt;
    if !parent.is_absolute() {
        return Err(refused("Choose an absolute folder"));
    }
    let current = current
        .canonicalize()
        .ok()
        .filter(|path| path.is_dir())
        .ok_or_else(|| {
            crate::StoreError::new(
                crate::ErrorCategory::Storage,
                crate::codes::NOT_INSTALLED,
                "The game's folder is missing",
            )
        })?;
    let ancestor = parent
        .ancestors()
        .find(|path| path.is_dir())
        .ok_or_else(|| refused("That folder cannot be reached"))?;
    let rest = parent
        .strip_prefix(ancestor)
        .map_err(|_| refused("That folder cannot be reached"))?;
    if rest
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(refused("Choose a folder without . or .."));
    }
    let base = ancestor
        .canonicalize()
        .map_err(|_| refused("That folder cannot be reached"))?;
    let parent = base.join(rest);
    let name = current
        .file_name()
        .ok_or_else(|| refused("The game's folder has no name"))?;
    let target = parent.join(name);
    if parent.starts_with(&current) {
        return Err(refused("Choose a folder outside the game's folder"));
    }
    if target == current {
        return Err(refused("The game is in that folder already"));
    }
    if std::fs::symlink_metadata(&target).is_ok() {
        return Err(refused("That folder already holds a folder with this name"));
    }
    if !writable(&base) {
        return Err(refused("MyGS cannot write to that folder"));
    }
    let same_disk = std::fs::metadata(&base).map(|m| m.dev()).ok()
        == std::fs::metadata(&current).map(|m| m.dev()).ok();
    let bytes = if same_disk {
        0
    } else {
        measure_tree(&current).0
    };
    fits(bytes, free_bytes(&base))?;
    Ok(MoveTarget {
        target,
        same_disk,
        bytes,
    })
}

/// A probe file can be created and removed in `dir`.
pub(crate) fn writable(dir: &Path) -> bool {
    tempfile::Builder::new()
        .prefix(".mygs-move-check-")
        .tempfile_in(dir)
        .and_then(tempfile::NamedTempFile::close)
        .is_ok()
}

/// Free bytes for this user on the disk of `dir`; `None` when it cannot be read.
fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is a valid C string and `stat` is written by a successful call.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    let stat = unsafe { stat.assume_init() };
    Some(stat.f_bavail.saturating_mul(stat.f_frsize))
}

/// A copy of `bytes` fits in `free`; an unreadable free space refuses a copy.
fn fits(bytes: u64, free: Option<u64>) -> StoreResult<()> {
    match free {
        _ if bytes == 0 => Ok(()),
        Some(free) if bytes <= free => Ok(()),
        _ => Err(crate::StoreError::new(
            crate::ErrorCategory::Storage,
            crate::codes::STORAGE_FULL,
            "That folder has not enough free space",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codes;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn writable_probe_ignores_another_probes_filename() {
        let dir = tempfile::tempdir().unwrap();
        let occupied = dir
            .path()
            .join(format!(".mygs-move-check-{}", std::process::id()));
        std::fs::write(&occupied, b"keep").unwrap();
        assert!(writable(dir.path()));
        assert_eq!(std::fs::read(&occupied).unwrap(), b"keep");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    fn install(root: &Path) -> PathBuf {
        let game = root.join("library/Game");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(game.join("game.bin"), "game").unwrap();
        game
    }

    fn code(result: StoreResult<MoveTarget>) -> String {
        result.unwrap_err().code
    }

    #[test]
    fn a_move_on_the_same_disk_names_the_new_folder_and_needs_no_space() {
        let dir = tempfile::tempdir().unwrap();
        let game = install(dir.path());
        let checked = move_target(&game, &dir.path().join("other/deeper")).unwrap();
        let root = dir.path().canonicalize().unwrap();
        assert_eq!(checked.target, root.join("other/deeper/Game"));
        assert!(checked.same_disk);
        assert_eq!(checked.bytes, 0);
        assert!(!dir.path().join("other").exists(), "nothing is created");
    }

    #[test]
    fn bad_destinations_are_refused_and_the_install_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let game = install(dir.path());
        assert_eq!(code(move_target(&game, &game)), codes::INVALID_REQUEST);
        assert_eq!(
            code(move_target(&game, &game.join("inside"))),
            codes::INVALID_REQUEST
        );
        assert_eq!(
            code(move_target(&game, &dir.path().join("library"))),
            codes::INVALID_REQUEST
        );
        assert_eq!(
            code(move_target(&game, Path::new("relative"))),
            codes::INVALID_REQUEST
        );
        let taken = dir.path().join("taken");
        std::fs::create_dir_all(taken.join("Game")).unwrap();
        assert_eq!(code(move_target(&game, &taken)), codes::INVALID_REQUEST);
        let locked = dir.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
        let result = move_target(&game, &locked.join("below"));
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(code(result), codes::INVALID_REQUEST);
        assert_eq!(
            code(move_target(&dir.path().join("missing"), &taken)),
            codes::NOT_INSTALLED
        );
        assert_eq!(std::fs::read(game.join("game.bin")).unwrap(), b"game");
    }

    #[test]
    fn a_copy_needs_its_bytes_free() {
        assert!(fits(0, None).is_ok());
        assert!(fits(10, Some(10)).is_ok());
        let full = fits(11, Some(10)).unwrap_err();
        assert_eq!(
            (full.category, full.code.as_str()),
            (crate::ErrorCategory::Storage, codes::STORAGE_FULL)
        );
        assert_eq!(fits(1, None).unwrap_err().code, codes::STORAGE_FULL);
    }
}
