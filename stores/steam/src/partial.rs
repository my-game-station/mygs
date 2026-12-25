//! Partial Steam downloads no job owns: the helper's staged files (`.mygs-partial` in
//! the game folder) and the pending record of an install that never finished. The install
//! records name every folder MyGS ever staged into, in every library, so no library is
//! scanned. Import staging is the owner's to discard and is not touched here.
use anyhow::{Result, bail};
use mygs_library::sweep::{Stop, Swept, remove_tree};
use mygs_store_contract::{PartialData, measure_tree};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

const STAGED: &str = ".mygs-partial";
/// Staged files a discard took away under the game's lock; no reader looks here.
const RETIRED: &str = ".removing-mygs-partial";

struct Record {
    directory: PathBuf,
    /// A new install that never published: the record itself is partial.
    unpublished: bool,
}

fn record(records: &serde_json::Value, app: &str) -> Option<Record> {
    let record = records.get(app)?;
    if record["shared"] == true {
        return None;
    }
    let directory = PathBuf::from(record["installDir"].as_str()?);
    directory.is_absolute().then(|| Record {
        directory,
        unpublished: record["pending"] == true
            && record["uninstalling"] != true
            && record.get("manifestHash").is_none_or(|hash| hash.is_null()),
    })
}

// `symlink_metadata` does not follow a link, so a link is never a folder here.
fn folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

fn gone_or_empty(path: &Path) -> bool {
    match fs::read_dir(path) {
        Ok(mut entries) => entries.next().is_none(),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

impl Record {
    /// Nothing of the install is left but its record and perhaps the empty folder. A game
    /// folder whose library folder is missing too (a drive that is not mounted) is unknown,
    /// not gone: its staged files may come back with the drive.
    fn only_record(&self) -> bool {
        self.unpublished
            && self.directory.parent().is_some_and(folder)
            && gone_or_empty(&self.directory)
    }

    fn entry(&self, app: &str) -> Option<PartialData> {
        let (staged, retired) = (self.directory.join(STAGED), self.directory.join(RETIRED));
        let left = if folder(&retired) {
            Some(measure_tree(&retired).0)
        } else {
            None
        };
        let (bytes, written) = if folder(&staged) {
            let (bytes, written) = measure_tree(&staged);
            (bytes + left.unwrap_or(0), written)
        } else if let Some(left) = left {
            (left, None)
        } else if self.only_record() {
            let folder = fs::symlink_metadata(&self.directory).ok();
            (0, folder.and_then(|meta| meta.modified().ok()))
        } else {
            return None;
        };
        Some(PartialData {
            game: app.to_owned(),
            bytes,
            written: written.unwrap_or(UNIX_EPOCH),
        })
    }
}

pub(crate) fn list(root: &Path, busy: &BTreeSet<String>) -> Result<Vec<PartialData>> {
    let records = crate::installation::registry(root)?;
    Ok(records
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(app, _)| crate::valid_app(app).is_ok() && !busy.contains(*app))
        .filter_map(|(app, _)| record(&records, app)?.entry(app))
        .collect())
}

/// Takes the staged files out of the game folder under the game's lock. False when there
/// are none or the installation is in use.
fn retire(root: &Path, app: &str) -> Result<bool> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(root.join(format!("app-{app}.lock")))?;
    let Ok(_lock) = mygs_library::exclusive_lock::ExclusiveLock::try_new(lock) else {
        return Ok(false);
    };
    // Read again under the lock: an install that ran meanwhile may have moved the record.
    let Some(record) = record(&crate::installation::registry(root)?, app) else {
        return Ok(false);
    };
    let staged = record.directory.join(STAGED);
    match fs::symlink_metadata(&staged) {
        Ok(meta) if meta.is_dir() => {
            fs::rename(&staged, record.directory.join(RETIRED))?;
            Ok(true)
        }
        Ok(_) => bail!("Steam staging folder is not a directory"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Removes the game's staged files. The lock is held for the rename only; the files are
/// deleted after, and a stop leaves the rest for the next call.
pub(crate) fn discard(root: &Path, app: &str, stop: &dyn Stop) -> Result<Swept> {
    let mut swept = Swept::default();
    let Some(found) = record(&crate::installation::registry(root)?, app) else {
        return Ok(swept);
    };
    let retired = found.directory.join(RETIRED);
    // Once for what an earlier stopped call left, once for what this call retires.
    for _ in 0..2 {
        if folder(&retired) {
            swept.add(&remove_tree(&retired, stop)?);
            if swept.stopped || folder(&retired) {
                return Ok(swept);
            }
        }
        if !retire(root, app)? {
            break;
        }
    }
    Ok(swept)
}

/// Whether the helper should now drop the game's record (and its empty folder).
pub(crate) fn only_record(root: &Path, app: &str) -> Result<bool> {
    Ok(record(&crate::installation::registry(root)?, app).is_some_and(|r| r.only_record()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Never;
    impl Stop for Never {
        fn stop(&self) -> bool {
            false
        }
    }
    /// Stops from the second time it is asked.
    #[derive(Default)]
    struct Second(AtomicU32);
    impl Stop for Second {
        fn stop(&self) -> bool {
            self.0.fetch_add(1, Ordering::SeqCst) > 0
        }
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        game: PathBuf,
    }

    /// App 620 with a pending record and `files` staged files; app 730 installed.
    fn fixture(files: usize) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("steam");
        let common = dir.path().join("library/steamapps/common");
        let (game, installed) = (common.join("620"), common.join("730"));
        fs::create_dir_all(game.join(STAGED).join("bin")).unwrap();
        fs::create_dir_all(installed.join("bin")).unwrap();
        fs::create_dir_all(&root).unwrap();
        for index in 0..files {
            fs::write(game.join(STAGED).join(format!("bin/{index}")), [0u8; 10]).unwrap();
        }
        fs::write(installed.join("bin/game"), b"game").unwrap();
        fs::write(
            root.join("installs.json"),
            serde_json::to_vec(&serde_json::json!({
                "620": {"appId": "620", "installDir": game, "pending": true, "files": []},
                "730": {"appId": "730", "installDir": installed, "manifestHash": "a",
                    "pending": false},
            }))
            .unwrap(),
        )
        .unwrap();
        Fixture {
            _dir: dir,
            root,
            game,
        }
    }

    fn games(root: &Path, busy: &[&str]) -> Vec<(String, u64)> {
        let busy = busy.iter().map(|app| app.to_string()).collect();
        list(root, &busy)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.game, entry.bytes))
            .collect()
    }

    #[test]
    fn staged_files_are_listed_unless_the_game_is_busy_or_installed() {
        let f = fixture(3);
        assert_eq!(games(&f.root, &[]), [("620".to_owned(), 30)]);
        assert!(games(&f.root, &["620"]).is_empty());
        assert!(list(&f.root, &BTreeSet::new()).unwrap()[0].written > UNIX_EPOCH);
    }

    #[test]
    fn shared_staging_is_owned_by_the_helper_and_hidden_from_game_cleanup() {
        let f = fixture(1);
        let mut records = crate::installation::registry(&f.root).unwrap();
        records["620"]["shared"] = true.into();
        fs::write(f.root.join("installs.json"), records.to_string()).unwrap();
        assert!(games(&f.root, &[]).is_empty());
        assert_eq!(discard(&f.root, "620", &Never).unwrap(), Swept::default());
        assert!(f.game.join(STAGED).join("bin/0").exists());
    }

    #[test]
    fn a_discard_removes_the_staged_files_and_keeps_installed_games() {
        let f = fixture(3);
        let swept = discard(&f.root, "620", &Never).unwrap();
        assert_eq!((swept.bytes, swept.failed, swept.stopped), (30, 0, false));
        assert!(!f.game.join(STAGED).exists() && !f.game.join(RETIRED).exists());
        // The empty game folder and the record are the helper's to drop.
        assert!(only_record(&f.root, "620").unwrap());
        assert_eq!(games(&f.root, &[]), [("620".to_owned(), 0)]);
        assert_eq!(discard(&f.root, "730", &Never).unwrap(), Swept::default());
        assert!(f.game.parent().unwrap().join("730/bin/game").exists());
        assert!(!only_record(&f.root, "730").unwrap());
    }

    #[test]
    fn a_stopped_discard_leaves_nothing_staged_and_the_next_one_finishes() {
        let f = fixture(200);
        let first = discard(&f.root, "620", &Second::default()).unwrap();
        assert!(first.stopped && first.bytes < 2000);
        // Gone for the helper at once: a new install stages from nothing.
        assert!(!f.game.join(STAGED).exists() && f.game.join(RETIRED).exists());
        let listed = list(&f.root, &BTreeSet::new()).unwrap();
        assert_eq!(listed[0].written, UNIX_EPOCH);
        // A new install staged again meanwhile: both go.
        fs::create_dir_all(f.game.join(STAGED)).unwrap();
        fs::write(f.game.join(STAGED).join("new"), [0u8; 5]).unwrap();
        let second = discard(&f.root, "620", &Never).unwrap();
        assert_eq!(first.bytes + second.bytes, 2005);
        assert!(!second.stopped && gone_or_empty(&f.game));
    }

    #[test]
    fn a_game_whose_installation_is_in_use_is_left_alone() {
        let f = fixture(1);
        let held = fs::File::create(f.root.join("app-620.lock")).unwrap();
        assert_eq!(
            unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&held), libc::LOCK_EX) },
            0
        );
        assert_eq!(discard(&f.root, "620", &Never).unwrap(), Swept::default());
        assert!(f.game.join(STAGED).join("bin/0").exists());
    }

    #[test]
    fn a_linked_staging_folder_is_never_followed() {
        let f = fixture(0);
        let outside = f.root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep"), b"keep").unwrap();
        fs::remove_dir_all(f.game.join(STAGED)).unwrap();
        std::os::unix::fs::symlink(&outside, f.game.join(STAGED)).unwrap();
        assert!(games(&f.root, &[]).is_empty());
        assert!(discard(&f.root, "620", &Never).is_err());
        assert!(outside.join("keep").exists());
    }

    #[test]
    fn a_library_that_is_not_mounted_keeps_the_pending_record() {
        let f = fixture(3);
        let library = f.game.parent().unwrap().parent().unwrap().parent().unwrap();
        let away = library.with_file_name("unplugged");
        fs::rename(library, &away).unwrap();
        assert!(games(&f.root, &[]).is_empty());
        assert_eq!(discard(&f.root, "620", &Never).unwrap(), Swept::default());
        assert!(!only_record(&f.root, "620").unwrap());
        // The drive is back: the staged files are still named by the record.
        fs::rename(&away, library).unwrap();
        assert_eq!(games(&f.root, &[]), [("620".to_owned(), 30)]);
    }
}
