//! Epic's copy of a save, read from outside Legendary. Legendary 0.21.1 does not
//! check the answers to its uploads, so only a copy MyGS downloaded and compared proves what
//! Epic holds. Copies live in a private folder of one run and go with it.
use crate::{
    cloud::{SaveFolder, hash, local_files, manifest_time},
    files::{JSON_LIMIT, private_dir, read_json_limited, write_json},
};
use anyhow::{Result, ensure};
use mygs_library::{
    cloud_record::{CloudFile, same},
    exclusive_lock::ExclusiveLock,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// `<root>/cloud-backup/<app>/<run>`, 0700 and locked while in use; removed on drop.
pub(crate) struct PrivateFolder {
    pub path: PathBuf,
    _lock: ExclusiveLock,
}
impl PrivateFolder {
    /// A new empty folder. What a stopped host left for this game goes first; a folder of
    /// another run that still works holds its lock and stays.
    pub fn new(root: &Path, app: &str) -> Result<Self> {
        static RUN: AtomicU64 = AtomicU64::new(0);
        crate::service::valid_app(app)?;
        let parent = root.join("cloud-backup");
        private_dir(&parent)?;
        let parent = parent.join(app);
        private_dir(&parent)?;
        for entry in fs::read_dir(&parent)? {
            let path = entry?.path();
            if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                let _ = fs::remove_file(&path);
            } else if let Ok(_left) = File::open(&path).and_then(ExclusiveLock::try_new) {
                let _ = fs::remove_dir_all(&path);
            }
        }
        let path = parent.join(format!(
            "{}-{}-{}",
            std::process::id(),
            RUN.fetch_add(1, Ordering::Relaxed),
            now()
        ));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        let _lock = ExclusiveLock::try_new(File::open(&path)?)?;
        Ok(Self { path, _lock })
    }
}
impl Drop for PrivateFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// One version of Epic's saves, downloaded and read whole.
pub(crate) struct RemoteCopy {
    _folder: Arc<PrivateFolder>,
    pub path: PathBuf,
    /// The version all its files are from.
    pub version: String,
    /// Every file it holds.
    pub all: Vec<CloudFile>,
    /// Those the game's filters name, as this host's side is listed.
    pub files: Vec<CloudFile>,
}
impl RemoteCopy {
    /// What Legendary put into `inside` of a private folder. Files of no single version are none.
    pub fn open(private: Arc<PrivateFolder>, inside: &str, saves: &SaveFolder) -> Result<Self> {
        let path = private.path.join(inside);
        let all = local_files(&saves.unfiltered(&path))?.0;
        ensure!(!all.is_empty(), "Epic's copy holds no files");
        let mut times = Vec::new();
        for file in &all {
            times.push(fs::symlink_metadata(path.join(&file.name))?.mtime());
        }
        times.dedup();
        ensure!(times.len() == 1, "Epic's copy is of no single version");
        let files = all.iter().filter(|f| saves.synced(&f.name)).cloned();
        Ok(Self {
            version: manifest_name(u64::try_from(times[0])?)?,
            files: files.collect(),
            path,
            all,
            _folder: private,
        })
    }
    pub fn bytes(&self) -> u64 {
        self.all.iter().map(|file| file.size).sum()
    }
    /// A file the game's filters leave out differs in this host's folder or is not there. Such
    /// files are in no list and no upload of this host, so nothing else would notice them.
    pub fn differs_outside(&self, saves: &SaveFolder) -> bool {
        self.all.iter().any(|file| {
            let path = saves.path.join(&file.name);
            !saves.synced(&file.name)
                && !(fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() == file.size)
                    && hash(&path).is_ok_and(|sha1| sha1 == file.sha1))
        })
    }
}

/// The bytes under `path`; what cannot be read counts as nothing.
pub(crate) fn folder_bytes(path: &Path) -> u64 {
    let entries = fs::read_dir(path).into_iter().flatten().flatten();
    entries
        .map(|entry| match fs::symlink_metadata(entry.path()) {
            Ok(meta) if meta.is_dir() => folder_bytes(&entry.path()),
            Ok(meta) => meta.len(),
            Err(_) => 0,
        })
        .sum()
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The name Legendary gives a save whose newest file is from `seconds`.
pub(crate) fn manifest_name(seconds: u64) -> Result<String> {
    let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
    let time = libc::time_t::try_from(seconds)?;
    ensure!(
        !unsafe { libc::gmtime_r(&time, tm.as_mut_ptr()) }.is_null(),
        "Invalid save time"
    );
    let tm = unsafe { tm.assume_init() };
    let name = format!(
        "{:04}.{:02}.{:02}-{:02}.{:02}.{:02}.manifest",
        i64::from(tm.tm_year) + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    );
    ensure!(manifest_time(&name) == Some(seconds), "Invalid save time");
    Ok(name)
}

/// The time an upload is named by: its newest save's, or a later one of MyGS's own when that is
/// in the future or Epic's list already reaches that far. A new name is always the newest one.
/// `spread` keeps two hosts that make up a name at once from making up the same: the later
/// upload would replace the other's.
fn upload_time(saved: Option<u64>, latest: Option<u64>, now: u64, spread: u64) -> u64 {
    match saved {
        Some(saved) if saved <= now && latest.is_none_or(|latest| saved > latest) => saved,
        _ => now.max(latest.map_or(0, |latest| latest + 1)) + spread,
    }
}
/// By chance, up to 15 minutes when Epic's newest name is not behind the clock. Else up to one:
/// a name further ahead would hide a save another launcher uploads meanwhile.
fn spread(listed: Option<u64>, now: u64) -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let chance = std::collections::hash_map::RandomState::new();
    let ahead = listed.is_some_and(|listed| listed >= now);
    chance.build_hasher().finish() % if ahead { 900 } else { 61 }
}

pub(crate) fn copy_file(from: &Path, to: &Path) -> Result<File> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut source = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(from)?;
    let mut target = OpenOptions::new().write(true).create_new(true).open(to)?;
    std::io::copy(&mut source, &mut target)?;
    target.set_modified(source.metadata()?.modified()?)?;
    Ok(target)
}

/// Copies `files` of `source` into `target` as one save from `seconds`: Legendary names an
/// upload by its newest file, and the game may write while it runs.
pub(crate) fn stage(
    source: &SaveFolder,
    files: &[CloudFile],
    target: &Path,
    seconds: u64,
) -> Result<()> {
    let time = UNIX_EPOCH + Duration::from_secs(seconds);
    for file in files {
        // A link counts by the file it leads to.
        let from = source.path.join(&file.name).canonicalize()?;
        copy_file(&from, &target.join(&file.name))?.set_modified(time)?;
    }
    let (staged, _) = local_files(&source.unfiltered(target))?;
    ensure!(
        same(&staged, files),
        "The saves changed while they were read"
    );
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Attempt {
    pub version: String,
    pub files: Vec<CloudFile>,
}

/// The uploads of this host nothing has proven yet, written before each one starts
/// (`<root>/cloud-attempts/<account>/<app>.json`). Their names tell this host's own broken
/// upload from a save of another device.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Attempts {
    version: u32,
    /// Every version Epic listed before the last upload.
    known: Vec<String>,
    uploads: Vec<Attempt>,
}
impl Attempts {
    fn path(root: &Path, account: &str, app: &str) -> Result<PathBuf> {
        crate::service::valid_app(account)?;
        crate::service::valid_app(app)?;
        Ok(root
            .join("cloud-attempts")
            .join(account)
            .join(format!("{app}.json")))
    }
    pub fn load(root: &Path, account: &str, app: &str) -> Result<Self> {
        let found: Option<Self> = read_json_limited(&Self::path(root, account, app)?, JSON_LIMIT)?;
        let found = found.unwrap_or(Self {
            version: 1,
            ..Self::default()
        });
        ensure!(found.version == 1, "Unknown upload record version");
        Ok(found)
    }
    pub fn clear(root: &Path, account: &str, app: &str) -> Result<()> {
        match fs::remove_file(Self::path(root, account, app)?) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }
    pub fn find(&self, version: &str) -> Option<&Attempt> {
        self.uploads.iter().find(|a| a.version == version)
    }
    /// Another device uploaded `version`, under an older or a newer name, after this host last
    /// looked.
    pub fn foreign(&self, version: &str) -> bool {
        !self.known.iter().any(|known| known == version) && self.find(version).is_none()
    }
    /// Notes an upload of `files` over `listed`, what Epic holds, before it starts. Answers its
    /// version and time. `answered` is a save under an upload of this host that the player was
    /// asked about: others there stay new, so they are asked about next.
    pub fn begin(
        &mut self,
        root: &Path,
        (account, app): (&str, &str),
        (listed, answered): (&[String], Option<&str>),
        files: &[CloudFile],
        saved: Option<u64>,
    ) -> Result<(String, u64)> {
        let earlier = self.uploads.iter().map(|a| a.version.as_str());
        let newest = listed.last().map_or("", String::as_str);
        let latest = earlier.chain([newest]).filter_map(manifest_time).max();
        let now = now();
        let seconds = upload_time(saved, latest, now, spread(manifest_time(newest), now));
        let version = manifest_name(seconds)?;
        let seen = |v: &&String| answered.is_none_or(|a| a == *v) || !self.foreign(v);
        self.known = listed.iter().filter(seen).cloned().collect();
        self.uploads.retain(|a| a.version.as_str() >= newest);
        // shortcut: only the last eight unproven uploads are known as this host's; raise it if
        // Epic ever lists uploads much later than it takes them.
        let old = self.uploads.len().saturating_sub(7);
        self.uploads.drain(..old);
        self.uploads.push(Attempt {
            version: version.clone(),
            files: files.to_vec(),
        });
        private_dir(&root.join("cloud-attempts"))?;
        write_json(&Self::path(root, account, app)?, self)?;
        Ok((version, seconds))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upload_is_named_by_its_newest_save_and_always_after_what_epic_lists() {
        assert_eq!(upload_time(Some(50), None, 100, 7), 50);
        assert_eq!(upload_time(Some(50), Some(40), 100, 7), 50);
        // An older or equal save, a clock ahead and a cloud ahead of the clock: a time of its
        // own, never the same on two hosts.
        assert_eq!(upload_time(Some(50), Some(50), 100, 7), 107);
        assert_eq!(upload_time(Some(500), Some(40), 100, 7), 107);
        assert_eq!(upload_time(Some(50), Some(300), 100, 7), 308);
        assert_eq!(upload_time(None, None, 100, 7), 107);
        for (listed, most) in [
            (None, 60),
            (Some(99), 60),
            (Some(100), 899),
            (Some(500), 899),
        ] {
            let drawn = (0..5000).map(|_| spread(listed, 100));
            let drawn: std::collections::BTreeSet<u64> = drawn.collect();
            assert!(drawn.len() > 32 && *drawn.last().unwrap() <= most);
            assert_eq!(*drawn.last().unwrap() > 60, most > 60, "{listed:?}");
        }
        assert_eq!(
            manifest_name(1_794_477_600).unwrap(),
            "2026.11.12-10.00.00.manifest"
        );
        assert!(manifest_name(u64::MAX).is_err());
    }

    /// Of several saves under this host's upload the player was asked about one.
    #[test]
    fn a_covered_save_nobody_was_asked_about_stays_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let names = |all: &[&str]| all.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let mut attempts = Attempts::load(dir.path(), "me", "game").unwrap();
        let mut upload = |listed: &[&str], answered: Option<&str>| {
            let listed = names(listed);
            let account = ("me", "game");
            let new = (&listed[..], answered);
            attempts.begin(dir.path(), account, new, &[], None).unwrap();
            Attempts::load(dir.path(), "me", "game").unwrap()
        };
        // What was there before this host's first upload is not news.
        let first = upload(&["1", "2"], None);
        assert!(!first.foreign("1") && !first.foreign("2") && first.foreign("3"));
        let second = upload(&["1", "2", "3", "4"], Some("4"));
        assert!(!second.foreign("4") && second.foreign("3") && !second.foreign("2"));
        let third = upload(&["1", "2", "3", "4"], Some("3"));
        assert!(!third.foreign("4") && !third.foreign("3"));
    }

    /// Files of two versions in one folder are no save of either.
    #[test]
    fn a_copy_of_mixed_versions_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let saves = SaveFolder::all_of("game", dir.path());
        for (second, whole) in [(1_794_477_600, true), (1_794_477_601, false)] {
            let private = Arc::new(PrivateFolder::new(dir.path(), "game").unwrap());
            for (name, seconds) in [("a.sav", 1_794_477_600), ("b.sav", second)] {
                let file = File::create(private.path.join(name)).unwrap();
                let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
                file.set_modified(time).unwrap();
            }
            assert_eq!(RemoteCopy::open(private, "", &saves).is_ok(), whole);
        }
    }

    #[test]
    fn saves_written_while_they_are_read_are_not_staged() {
        let dir = tempfile::tempdir().unwrap();
        let [saves, first, second] = ["s", "1", "2"].map(|name| dir.path().join(name));
        for folder in [&saves, &first, &second] {
            fs::create_dir(folder).unwrap();
        }
        fs::write(saves.join("slot.sav"), "read").unwrap();
        let folder = SaveFolder::all_of("game", &saves);
        let files = local_files(&folder).unwrap().0;
        stage(&folder, &files, &first, 1_794_477_600).unwrap();
        let staged = local_files(&folder.unfiltered(&first)).unwrap();
        assert_eq!(staged, (files.clone(), Some(1_794_477_600)));
        fs::write(saves.join("slot.sav"), "more").unwrap();
        assert!(stage(&folder, &files, &second, 1_794_477_600).is_err());
    }

    #[test]
    fn a_private_folder_goes_with_its_run_and_a_leftover_goes_before_the_next() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let games = dir.path().join("cloud-backup/game");
        // Left by a crash, in this format and in the one before.
        fs::create_dir_all(games.join("1-0-0/deep")).unwrap();
        fs::write(games.join("1-0-0/deep/slot.sav"), "x").unwrap();
        fs::write(games.join("slot.sav"), "x").unwrap();
        let first = PrivateFolder::new(dir.path(), "game").unwrap();
        assert_eq!(fs::read_dir(&games).unwrap().count(), 1);
        let mode = fs::metadata(&first.path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        // One still in use stays.
        let second = PrivateFolder::new(dir.path(), "game").unwrap();
        assert!(first.path.is_dir());
        let (a, b) = (first.path.clone(), second.path.clone());
        drop((first, second));
        assert!(!a.exists() && !b.exists());
        assert!(PrivateFolder::new(dir.path(), "../game").is_err());
    }
}
