//! Shared types of the automatic storage cleanup. The host decides when a
//! pass runs; each rule lives in the crate that owns the data and reports with `Swept`.
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

/// What a file takes on disk: a sparse file counts by its written blocks, not its length.
pub fn disk_bytes(meta: &Metadata) -> u64 {
    meta.len().min(meta.blocks() * 512)
}

/// Asked between items and inside long removals. True means stop now, leave everything valid.
pub trait Stop: Sync {
    fn stop(&self) -> bool;
}

#[derive(Default, Debug, Clone, PartialEq)]
pub struct Swept {
    pub removed: u32,
    pub bytes: u64,
    pub failed: u32,
    pub stopped: bool,
}

impl Swept {
    /// Adds another result to this one; stopped stays once set.
    pub fn add(&mut self, other: &Swept) {
        self.removed = self.removed.saturating_add(other.removed);
        self.bytes = self.bytes.saturating_add(other.bytes);
        self.failed = self.failed.saturating_add(other.failed);
        self.stopped |= other.stopped;
    }
}

/// The calling thread's I/O priority (on Linux it is per thread), lowered to the idle class
/// and put back on drop.
pub struct IdleIo(libc::c_long);

impl IdleIo {
    const WHO_PROCESS: libc::c_int = 1;
    const IDLE: libc::c_int = 3 << 13;

    pub fn enter() -> Self {
        // SAFETY: plain system calls with integer arguments; 0 names the calling thread.
        unsafe {
            let before = libc::syscall(libc::SYS_ioprio_get, Self::WHO_PROCESS, 0);
            libc::syscall(libc::SYS_ioprio_set, Self::WHO_PROCESS, 0, Self::IDLE);
            Self(before)
        }
    }
}

impl Drop for IdleIo {
    fn drop(&mut self) {
        if self.0 >= 0 {
            // SAFETY: as above.
            unsafe { libc::syscall(libc::SYS_ioprio_set, Self::WHO_PROCESS, 0, self.0) };
        }
    }
}

const ASK_EVERY: u32 = 64;
const LARGE_FILE: u64 = 64 * 1024 * 1024;

/// Removes a directory tree so that it can stop at any file and continue later:
/// the caller has already made it unreachable (renamed to a `.removing-*` sibling under its
/// owner's lock); this deletes file by file, asks `stop` at least every 64 entries and before
/// every file over 64 MiB, never follows links, and reports what is left as stopped.
///
/// `removed` counts every entry removed (files, links and folders) and `bytes` the sizes of
/// the removed files. A missing `path` is an empty result. An entry that cannot be removed
/// is counted in `failed` and the rest goes on; a later call tries it again.
///
/// A folder that its owner cannot write or read is opened up just before it is emptied, and
/// the calling thread is in the idle I/O class while this runs and no longer: a caller that
/// holds a lock before or after is not kept waiting behind other disk use.
pub fn remove_tree(path: &Path, stop: &dyn Stop) -> io::Result<Swept> {
    let _idle = IdleIo::enter();
    let mut out = Swept::default();
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(out),
        Err(error) => return Err(error),
    };
    let mut seen = 0;
    remove_entry(path, &meta, stop, &mut seen, &mut out);
    Ok(out)
}

// `meta` never follows a link, so a link is unlinked as a file and its target is not entered.
// shortcut: paths are re-resolved by name, so a folder swapped for a link by another process
// of the same user between the check and the read is followed; use openat if the tree can
// ever be writable by someone else.
fn remove_entry(path: &Path, meta: &Metadata, stop: &dyn Stop, seen: &mut u32, out: &mut Swept) {
    let large = meta.is_file() && meta.len() > LARGE_FILE;
    if (seen.is_multiple_of(ASK_EVERY) || large) && stop.stop() {
        out.stopped = true;
        return;
    }
    *seen += 1;
    let removed = if meta.is_dir() {
        // Unpacked tools and build output can be read-only; `meta` is never a link's.
        let mode = meta.permissions().mode();
        if mode & 0o700 != 0o700 {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700));
        }
        match fs::read_dir(path) {
            Ok(children) => {
                for child in children {
                    // `DirEntry::metadata` does not follow links.
                    match child.and_then(|child| Ok((child.path(), child.metadata()?))) {
                        Ok((child, meta)) => remove_entry(&child, &meta, stop, seen, out),
                        Err(_) => out.failed += 1,
                    }
                    if out.stopped {
                        return;
                    }
                }
            }
            Err(_) => {
                out.failed += 1;
                return;
            }
        }
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    };
    match removed {
        Ok(()) => {
            out.removed += 1;
            if meta.is_file() {
                out.bytes += disk_bytes(meta);
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => out.failed += 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn a_sparse_file_counts_by_what_is_on_disk() {
        let dir = std::env::temp_dir().join(format!("mygs-sparse-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = fs::File::create(dir.join("pak")).unwrap();
        file.set_len(64 << 20).unwrap();
        drop(file);
        let small = dir.join("small");
        fs::write(&small, b"12345").unwrap();
        assert!(disk_bytes(&fs::metadata(dir.join("pak")).unwrap()) < 1 << 20);
        assert_eq!(disk_bytes(&fs::metadata(&small).unwrap()), 5);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Answers true from the given call on (1 = the first call) and counts the calls.
    struct StopAt(u32, AtomicU32);
    impl StopAt {
        fn never() -> Self {
            Self(u32::MAX, AtomicU32::new(0))
        }
        fn call(n: u32) -> Self {
            Self(n, AtomicU32::new(0))
        }
    }
    impl Stop for StopAt {
        fn stop(&self) -> bool {
            self.1.fetch_add(1, Ordering::SeqCst) + 1 >= self.0
        }
    }

    fn entries(path: &Path) -> usize {
        fs::read_dir(path).map_or(0, |dir| {
            dir.map(|entry| {
                let entry = entry.unwrap();
                1 + if entry.file_type().unwrap().is_dir() {
                    entries(&entry.path())
                } else {
                    0
                }
            })
            .sum()
        })
    }

    fn tree(root: &Path, files: usize) -> std::path::PathBuf {
        let tree = root.join(".removing-item");
        fs::create_dir_all(tree.join("a/b")).unwrap();
        for i in 0..files {
            let dir = if i % 2 == 0 { "a" } else { "a/b" };
            fs::write(tree.join(dir).join(format!("f{i}")), b"12345").unwrap();
        }
        tree
    }

    #[test]
    fn a_stop_is_seen_within_64_entries_and_a_later_call_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let tree = tree(dir.path(), 300);
        let before = entries(&tree);
        // The first question (before anything is removed) is answered no, the second yes.
        let first = remove_tree(&tree, &StopAt::call(2)).unwrap();
        assert!(first.stopped);
        assert!(first.removed > 0 && first.removed <= 64, "{first:?}");
        assert_eq!(entries(&tree), before - first.removed as usize);
        assert_eq!(first.failed, 0);

        let rest = remove_tree(&tree, &StopAt::never()).unwrap();
        assert!(!rest.stopped && rest.failed == 0);
        assert!(!tree.exists());
        // 300 files and the folders `.removing-item`, `a` and `b`.
        assert_eq!(first.removed + rest.removed, 303);
        assert_eq!(first.bytes + rest.bytes, 300 * 5);
    }

    #[test]
    fn a_stop_before_the_first_entry_removes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let tree = tree(dir.path(), 3);
        let swept = remove_tree(&tree, &StopAt::call(1)).unwrap();
        assert_eq!(
            swept,
            Swept {
                stopped: true,
                ..Default::default()
            }
        );
        assert_eq!(entries(&tree), 5);
    }

    #[test]
    fn a_link_is_removed_and_its_target_outside_the_tree_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("save"), b"keep").unwrap();
        let tree = tree(dir.path(), 2);
        std::os::unix::fs::symlink(&outside, tree.join("a/link-to-folder")).unwrap();
        std::os::unix::fs::symlink(outside.join("save"), tree.join("link-to-file")).unwrap();

        let swept = remove_tree(&tree, &StopAt::never()).unwrap();
        assert!(!swept.stopped && swept.failed == 0);
        assert!(!tree.exists());
        assert_eq!(fs::read(outside.join("save")).unwrap(), b"keep");
        // Links add no bytes.
        assert_eq!(swept.bytes, 10);

        // The tree itself being a link: only the link goes.
        let link = dir.path().join(".removing-link");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        remove_tree(&link, &StopAt::never()).unwrap();
        assert!(fs::symlink_metadata(&link).is_err());
        assert_eq!(fs::read(outside.join("save")).unwrap(), b"keep");
    }

    #[test]
    fn stop_is_asked_before_a_file_over_64_mib() {
        let dir = tempfile::tempdir().unwrap();
        for (len, kept) in [(LARGE_FILE + 1, true), (LARGE_FILE, false)] {
            let tree = dir.path().join(".removing-big");
            fs::create_dir(&tree).unwrap();
            // Sparse: no data is written.
            fs::File::create(tree.join("big"))
                .unwrap()
                .set_len(len)
                .unwrap();
            // Asked once for the folder (entry 0); only a large file asks again.
            let stop = StopAt::call(2);
            let swept = remove_tree(&tree, &stop).unwrap();
            assert_eq!(swept.stopped, kept, "{len}");
            assert_eq!(tree.join("big").exists(), kept, "{len}");
            assert_eq!(stop.1.load(Ordering::SeqCst), if kept { 2 } else { 1 });
            let _ = fs::remove_dir_all(&tree);
        }
    }

    #[test]
    fn a_missing_tree_is_an_empty_result() {
        let dir = tempfile::tempdir().unwrap();
        let swept = remove_tree(&dir.path().join("gone"), &StopAt::never()).unwrap();
        assert_eq!(swept, Swept::default());
    }

    fn io_class() -> libc::c_long {
        // SAFETY: a plain system call reading the calling thread's I/O priority.
        unsafe { libc::syscall(libc::SYS_ioprio_get, 1, 0) >> 13 }
    }

    #[test]
    fn read_only_folders_are_opened_one_at_a_time_and_only_the_removal_is_idle_io() {
        /// Stops at the given call and notes the I/O class it is asked in.
        struct Probe(StopAt, AtomicU32);
        impl Stop for Probe {
            fn stop(&self) -> bool {
                self.1.store(io_class() as u32, Ordering::SeqCst);
                self.0.stop()
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path().join(".removing-tool");
        for folder in 0..4 {
            let sealed = tree.join(format!("d{folder}"));
            fs::create_dir_all(&sealed).unwrap();
            for file in 0..40 {
                fs::write(sealed.join(format!("f{file}")), b"12345").unwrap();
            }
            fs::set_permissions(&sealed, fs::Permissions::from_mode(0o555)).unwrap();
        }
        let before = io_class();
        assert_ne!(before, 3);
        let probe = Probe(StopAt::call(2), AtomicU32::new(0));
        let first = remove_tree(&tree, &probe).unwrap();
        assert!(first.stopped && first.failed == 0 && first.removed > 0);
        assert_eq!(
            probe.1.load(Ordering::SeqCst),
            3,
            "idle class while removing"
        );
        assert_eq!(io_class(), before, "and put back after");
        // No walk over the whole tree first: a folder not reached yet is still sealed.
        let sealed = fs::read_dir(&tree)
            .unwrap()
            .filter(|entry| {
                let mode = entry.as_ref().unwrap().metadata().unwrap().permissions();
                mode.mode() & 0o200 == 0
            })
            .count();
        assert!(sealed >= 2, "{sealed}");
        let rest = remove_tree(&tree, &StopAt::never()).unwrap();
        assert!(!rest.stopped && rest.failed == 0 && !tree.exists());
        assert_eq!(first.bytes + rest.bytes, 4 * 40 * 5);
    }
}
