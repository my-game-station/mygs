//! Certifications for executables produced by completed extension jobs.
use crate::operations::jobs;
use anyhow::{Context, Result, ensure};
use mygs_extension::install::{GENERATED_RECORD, lock_current_release};
use mygs_extension::manifest::safe_relative;
use mygs_extension::protocol::{Roots, generated_executable_digest};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::ErrorKind;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const MAX_FILES: usize = 4096;
const MAX_JOURNAL_BYTES: u64 = 4 << 20;
const VERSION: u32 = 1;

#[derive(Deserialize, Serialize)]
struct Journal {
    version: u32,
    files: BTreeMap<String, String>,
}

#[derive(Eq, Ord, PartialEq, PartialOrd, Clone, Copy)]
struct FileId(u64, u64);

impl FileId {
    fn of(metadata: &Metadata) -> Self {
        Self(metadata.dev(), metadata.ino())
    }
}

struct ScannedFile {
    id: FileId,
    modified: SystemTime,
    len: u64,
    digest: Option<String>,
}

type Inventory = BTreeMap<PathBuf, ScannedFile>;

/// Taken before a software-changing worker starts.
pub(crate) struct GeneratedSnapshot {
    release: [File; 2],
    files: BTreeMap<FileId, ScannedFile>,
}

fn checked_root(roots: &Roots) -> Result<PathBuf> {
    ensure!(
        roots.data
            == roots
                .install
                .parent()
                .context("missing extension directory")?
                .join("data"),
        "mismatched extension install and data folders"
    );
    Ok(roots.data.join("generated"))
}

fn read_files(path: &Path) -> Result<BTreeMap<String, String>> {
    let Some(value) = jobs::read_bounded(path, MAX_JOURNAL_BYTES)? else {
        return Ok(BTreeMap::new());
    };
    let journal: Journal = serde_json::from_value(value)?;
    ensure!(
        journal.version == VERSION && journal.files.len() <= MAX_FILES,
        "invalid generated record"
    );
    for (relative, digest) in &journal.files {
        safe_relative(relative)?;
        ensure!(
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "invalid generated record entry"
        );
    }
    Ok(journal.files)
}

pub(crate) fn read(roots: &Roots) -> BTreeMap<PathBuf, String> {
    let load = || -> Result<_> {
        let root = checked_root(roots)?;
        let (lock, _release) = lock_current_release(&roots.install)?;
        let path = roots
            .data
            .parent()
            .context("missing extension directory")?
            .join(GENERATED_RECORD);
        let files = read_files(&path)?;
        drop(lock);
        Ok(files
            .into_iter()
            .map(|(relative, digest)| (root.join(relative), digest))
            .collect())
    };
    load().unwrap_or_default()
}

fn scan(root: &Path) -> Result<Inventory> {
    scan_bounded(root, MAX_FILES)
}

/// A build folder holds a whole game: many files, of which only the executables are recorded.
const MAX_BUILD_FILES: usize = 1 << 20;

fn scan_bounded(root: &Path, max_files: usize) -> Result<Inventory> {
    let open_directory = mygs_runners::open_directory_no_symlinks;
    match open_directory(root) {
        Ok(_) => {}
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == ErrorKind::NotFound) =>
        {
            return Ok(BTreeMap::new());
        }
        Err(error) => return Err(error),
    }
    let mut files = BTreeMap::new();
    let mut pending = vec![PathBuf::new()];
    let mut entries = 0;
    while let Some(relative) = pending.pop() {
        let directory = open_directory(&root.join(&relative))?;
        let anchored = PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()));
        let initial = directory.metadata()?;
        for entry in fs::read_dir(&anchored)? {
            let entry = entry?;
            entries += 1;
            // Bound inspection even in a tree of empty directories, symlinks or special files.
            ensure!(
                entries <= 2 * max_files,
                "too many entries in generated folder"
            );
            let kind = entry.file_type()?;
            let relative = relative.join(entry.file_name());
            ensure!(
                relative.as_os_str().len() < libc::PATH_MAX as usize,
                "generated path is too long"
            );
            if kind.is_dir() {
                pending.push(relative);
            } else if kind.is_file() {
                ensure!(
                    files.len() < max_files,
                    "too many files in generated folder"
                );
                let file = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(entry.path())?;
                let metadata = file.metadata()?;
                ensure!(
                    metadata.is_file(),
                    "generated file type changed during scan"
                );
                let digest = (metadata.mode() & 0o111 != 0)
                    .then(|| generated_executable_digest(&file))
                    .transpose()?;
                files.insert(
                    relative,
                    ScannedFile {
                        id: FileId::of(&metadata),
                        modified: metadata.modified()?,
                        len: metadata.len(),
                        digest,
                    },
                );
            }
        }
        let end = open_directory(&root.join(relative))?.metadata()?;
        ensure!(
            FileId::of(&initial) == FileId::of(&end) && initial.modified()? == end.modified()?,
            "generated directory changed during scan"
        );
    }
    Ok(files)
}

/// Certify every executable of a build folder a job just completed (protocol 3). The folder
/// was made empty for the job, so everything in it is the job's work. The record sits beside
/// the folder (`game_builds::journal`).
pub(crate) fn record_build(dir: &Path) -> Result<()> {
    let files: BTreeMap<String, String> = scan_bounded(dir, MAX_BUILD_FILES)?
        .into_iter()
        .filter_map(|(relative, file)| Some((relative.to_str()?.to_owned(), file.digest?)))
        .collect();
    ensure!(
        files.len() <= MAX_FILES,
        "too many executables in the build"
    );
    jobs::persist(
        &crate::host_library::game_builds::journal(dir),
        &Journal {
            version: VERSION,
            files,
        },
    )
}

/// The certified executables of a build folder, by absolute path; empty when unreadable.
pub(crate) fn read_build(dir: &Path) -> BTreeMap<PathBuf, String> {
    read_files(&crate::host_library::game_builds::journal(dir))
        .unwrap_or_default()
        .into_iter()
        .map(|(relative, digest)| (dir.join(relative), digest))
        .collect()
}

pub(crate) fn snapshot(roots: &Roots) -> Result<GeneratedSnapshot> {
    let root = checked_root(roots)?;
    let (_lock, release) = lock_current_release(&roots.install)?;
    let files = scan(&root)?
        .into_values()
        .map(|file| (file.id, file))
        .collect();
    Ok(GeneratedSnapshot { release, files })
}

/// Call after the successful worker exit and process teardown, while holding its admission guard.
pub(crate) fn record(
    roots: &Roots,
    before: Option<&GeneratedSnapshot>,
    expected_release: Option<&[File; 2]>,
) -> Result<()> {
    let root = checked_root(roots)?;
    let (lock, release) = lock_current_release(&roots.install)?;
    for expected in expected_release
        .into_iter()
        .chain(before.map(|before| &before.release))
    {
        for (old, current) in expected.iter().zip(&release) {
            ensure!(
                FileId::of(&old.metadata()?) == FileId::of(&current.metadata()?),
                "the installed extension release was replaced during the job"
            );
        }
    }
    let path = roots
        .data
        .parent()
        .context("missing extension directory")?
        .join(GENERATED_RECORD);
    let certified = read_files(&path).unwrap_or_default();
    // Clear the previous map before a scan that could return an incomplete inventory.
    match fs::remove_file(format!(
        "/proc/self/fd/{}/{GENERATED_RECORD}",
        lock.as_raw_fd()
    )) {
        Ok(()) => lock.sync_all()?,
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("could not clear generated record"),
    }
    let mut files = BTreeMap::new();
    for (relative, file) in scan(&root)? {
        let Some(digest) = file.digest else { continue };
        let relative = relative
            .to_str()
            .context("generated file path is not UTF-8")?;
        let written = before.is_some_and(|before| {
            before
                .files
                .get(&file.id)
                .is_none_or(|old| match &old.digest {
                    Some(old) => old != &digest,
                    None => (old.modified, old.len) != (file.modified, file.len),
                })
        });
        if written || certified.get(relative) == Some(&digest) {
            files.insert(relative.to_owned(), digest);
        }
    }
    let journal = serde_json::to_value(Journal {
        version: VERSION,
        files,
    })?;
    ensure!(
        serde_json::to_vec(&journal)?.len() as u64 <= MAX_JOURNAL_BYTES,
        "generated record is too large"
    );
    jobs::persist(&path, &journal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operations::jobs;
    use mygs_extension::install::GENERATED_RECORD;
    use mygs_extension::protocol::Roots;
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;

    fn roots(base: &Path) -> Roots {
        let roots = Roots {
            install: base.join("1.0.0"),
            data: base.join("data"),
            user: Vec::new(),
            generated: Default::default(),
            builds: Vec::new(),
            games: Vec::new(),
        };
        fs::create_dir(&roots.install).unwrap();
        fs::create_dir(&roots.data).unwrap();
        fs::write(base.join(".current"), "1.0.0").unwrap();
        roots
    }

    fn write_exec(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn generated_record_scans_exec_files_without_following_links() {
        let temp = tempfile::tempdir().unwrap();
        let roots = roots(temp.path());
        let journal = temp.path().join(GENERATED_RECORD);
        let before = snapshot(&roots).unwrap();
        let tree = roots.data.join("generated");
        fs::create_dir_all(tree.join("astro")).unwrap();
        let exe = tree.join("astro/eboot.elf");
        write_exec(&exe, b"test");
        fs::write(tree.join("plain"), b"test").unwrap();
        symlink(&exe, tree.join("link")).unwrap();
        symlink(tree.join("astro"), tree.join("folder")).unwrap();
        record(&roots, Some(&before), None).unwrap();

        let digest = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
        let expected = json!({"version": 1, "files": {"astro/eboot.elf": digest}});
        assert_eq!(jobs::read(&journal).unwrap().unwrap(), expected);
        assert_eq!(read(&roots), [(exe, digest.to_owned())].into());
        assert_eq!(
            fs::metadata(&journal).unwrap().permissions().mode() & 0o777,
            0o600
        );

        for invalid in [
            json!({"version": 2, "files": {"astro/eboot.elf": digest}}),
            json!({"version": 1, "files": {"astro/eboot.elf": digest, "../elsewhere": digest}}),
            json!({"version": 1, "files": {"/elsewhere": digest}}),
            json!({"version": 1, "files": {"astro/eboot.elf": digest.to_uppercase()}}),
        ] {
            jobs::persist(&journal, &invalid).unwrap();
            assert!(read(&roots).is_empty());
        }
        fs::write(&journal, b"{").unwrap();
        assert!(read(&roots).is_empty());
        let oversized = OpenOptions::new().write(true).open(&journal).unwrap();
        oversized.set_len(MAX_JOURNAL_BYTES + 1).unwrap();
        assert!(read(&roots).is_empty());

        jobs::persist(&journal, &expected).unwrap();
        for index in 0..4096 {
            fs::write(tree.join(index.to_string()), b"test").unwrap();
        }
        assert!(record(&roots, Some(&before), None).is_err());
        assert!(
            read(&roots).is_empty(),
            "a failed scan authorized an old entry"
        );
    }

    #[test]
    fn generated_record_certifies_only_completed_software_changes() {
        let temp = tempfile::tempdir().unwrap();
        let roots = roots(temp.path());
        let tree = roots.data.join("generated");
        fs::create_dir(&tree).unwrap();
        let planted = tree.join("planted");
        let compiled = tree.join("compiled");
        write_exec(&planted, b"planted");
        let plain = tree.join("plain");
        fs::write(&plain, b"plain").unwrap();
        let before = snapshot(&roots).unwrap();
        fs::rename(&planted, tree.join("moved")).unwrap();
        fs::set_permissions(&plain, fs::Permissions::from_mode(0o700)).unwrap();
        write_exec(&compiled, b"completed");
        record(&roots, Some(&before), None).unwrap();
        assert_eq!(
            read(&roots).into_keys().collect::<Vec<_>>(),
            std::slice::from_ref(&compiled)
        );

        record(&roots, None, None).unwrap();
        assert!(read(&roots).contains_key(&compiled));

        // Cancellation skips publishing. Subsequent jobs cannot certify these bytes.
        write_exec(&compiled, b"cancelled replacement");
        record(&roots, None, None).unwrap();
        assert!(read(&roots).is_empty());
        let before = snapshot(&roots).unwrap();
        record(&roots, Some(&before), None).unwrap();
        assert!(read(&roots).is_empty());
    }

    #[test]
    fn generated_record_rejects_a_snapshot_from_a_replaced_release() {
        let temp = tempfile::tempdir().unwrap();
        let roots = roots(temp.path());
        let before = snapshot(&roots).unwrap();
        let tree = roots.data.join("generated");
        fs::create_dir(&tree).unwrap();
        write_exec(&tree.join("compiled"), b"completed");
        // A rollback can return to the same directory with a different current marker.
        fs::write(temp.path().join(".next"), "1.0.0").unwrap();
        fs::rename(temp.path().join(".next"), temp.path().join(".current")).unwrap();
        assert!(record(&roots, Some(&before), None).is_err());

        let before = snapshot(&roots).unwrap();
        fs::rename(&roots.install, temp.path().join("old")).unwrap();
        fs::create_dir(&roots.install).unwrap();
        assert!(record(&roots, Some(&before), None).is_err());
        assert!(read(&roots).is_empty());
        fs::write(temp.path().join(".current"), "2.0.0").unwrap();
        assert!(record(&roots, None, None).is_err());
        assert!(read(&roots).is_empty());
    }
}
