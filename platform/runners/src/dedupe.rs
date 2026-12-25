//! Block sharing between game environments, a rule of the storage cleanup.
//! Identical files in different prefixes and snapshots are asked to share their extents with
//! FIDEDUPERANGE: the kernel compares the bytes itself under its own locks and shares only
//! identical ranges, and a later write by one game is copied on write, so environments stay
//! isolated. Never hard links or symbolic links. Files are grouped by size, then by their
//! extent map (files that already share every extent are not read again), then by a content
//! hash. Nothing is held while the kernel works: a game or a job stops the pass.
use crate::{EnvironmentState, EnvironmentStore};
use mygs_library::sweep::{IdleIo, Stop};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Smaller files are not worth a system call each.
const MIN_SIZE: u64 = 64 * 1024;
/// One FIDEDUPERANGE call and one stop question per this many bytes.
const CHUNK: u64 = 16 * 1024 * 1024;
const MAX_DEPTH: usize = 64;
const FIDEDUPERANGE: libc::c_ulong = 0xC018_9436;
const FS_IOC_FIEMAP: libc::c_ulong = 0xC020_660B;
const EXTENT_LAST: u32 = 0x1;
const EXTENT_UNKNOWN: u32 = 0x2;
const EXTENT_DELALLOC: u32 = 0x4;
const BATCH: usize = 128;
const MAX_EXTENTS: usize = 1 << 16;

/// The work one pass may do: bytes read (hashing and the kernel's compare) and time.
#[derive(Clone, Copy, Debug)]
pub struct DedupeLimits {
    pub read_bytes: u64,
    pub time: Duration,
}
impl Default for DedupeLimits {
    fn default() -> Self {
        Self {
            read_bytes: 64 << 30,
            time: Duration::from_secs(30 * 60),
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Deduped {
    /// Regular files of at least 64 KiB, each inode once.
    pub examined: u64,
    /// Bytes newly shared (dry: that would be), estimated from the extent maps: extents of a
    /// copy that its twin does not already use.
    pub bytes: u64,
    pub failed: u32,
    /// Asked to stop.
    pub stopped: bool,
    /// Every group was done: neither stopped nor over the limits.
    pub finished: bool,
    /// The filesystem cannot share extents; nothing was changed.
    pub unsupported: bool,
}

fn log(text: &str) {
    mygs_library::log::line("storage-sweep", text);
}

impl EnvironmentStore {
    /// The prefixes and snapshot folders of environments no game, installer or migration
    /// holds (`lease`, `state`), and only those inside this store's own data.
    pub fn dedupe_roots(&self) -> anyhow::Result<Vec<PathBuf>> {
        let mut roots = Vec::new();
        for record in self.list()? {
            if record.lease.is_some() || record.profile.state != EnvironmentState::Ready {
                continue;
            }
            if record.profile.prefix.starts_with(&self.prefixes) {
                roots.push(record.profile.prefix.clone());
            }
            if let Some(snapshots) = self
                .transaction_root(&record.profile.id, "inspection")?
                .parent()
            {
                roots.push(snapshots.to_path_buf());
            }
        }
        Ok(roots)
    }

    /// One dedupe pass with one summary line in the host log.
    pub fn share_identical(&self, dry: bool, limits: DedupeLimits, stop: &dyn Stop) -> Deduped {
        let out = match self.dedupe_roots() {
            Ok(roots) => share_identical(&roots, dry, limits, stop),
            Err(error) => {
                log(&format!(
                    "rule=environment-dedupe error={}",
                    mygs_library::log::redact(&format!("{error:#}"))
                ));
                Deduped {
                    failed: 1,
                    ..Default::default()
                }
            }
        };
        if out.unsupported {
            log("dedupe unsupported filesystem");
        }
        log(&format!(
            "dedupe dry={dry} examined={} shared_bytes={} failed={} finished={} stopped={}",
            out.examined, out.bytes, out.failed, out.finished, out.stopped
        ));
        out
    }
}

#[derive(Clone)]
struct Candidate {
    path: PathBuf,
    dev: u64,
    ino: u64,
}

/// (logical, physical, length) of every extent; `None` when the map is unknown, which makes
/// the file unlike every other.
type Extents = Option<Vec<(u64, u64, u64)>>;

struct Budget<'a> {
    stop: &'a dyn Stop,
    started: Instant,
    limits: DedupeLimits,
    read: u64,
    stopped: bool,
}
impl Budget<'_> {
    /// True when the pass has to end here: asked to stop, or over a limit.
    fn over(&mut self) -> bool {
        if self.stop.stop() {
            self.stopped = true;
        }
        self.stopped
            || self.read > self.limits.read_bytes
            || self.started.elapsed() > self.limits.time
    }
}

/// Walks `roots` without following links and shares identical files between and within
/// them. `dry` only reads: extent maps and hashes, no change.
pub fn share_identical(
    roots: &[PathBuf],
    dry: bool,
    limits: DedupeLimits,
    stop: &dyn Stop,
) -> Deduped {
    let _idle = IdleIo::enter();
    let mut out = Deduped::default();
    let mut seen = HashSet::new();
    let mut groups: BTreeMap<(u64, u64), Vec<Candidate>> = BTreeMap::new();
    for root in roots {
        // A root that is a link (or not a real folder) could lead outside MyGS's data.
        if !fs::symlink_metadata(root).is_ok_and(|m| m.file_type().is_dir()) {
            continue;
        }
        walk(root, 0, &mut |candidate, size| {
            if seen.insert((candidate.dev, candidate.ino)) {
                out.examined += 1;
                groups
                    .entry((candidate.dev, size))
                    .or_default()
                    .push(candidate);
            }
        });
    }
    let mut budget = Budget {
        stop,
        started: Instant::now(),
        limits,
        read: 0,
        stopped: false,
    };
    // Largest first: the most space for the work.
    for ((_, size), files) in groups.into_iter().rev() {
        if files.len() < 2 {
            continue;
        }
        if budget.over() {
            out.stopped = budget.stopped;
            return out;
        }
        match share_group(size, files, dry, &mut budget, &mut out) {
            Group::Done => {}
            Group::Over => {
                out.stopped = budget.stopped;
                return out;
            }
            Group::Unsupported => {
                out.unsupported = true;
                out.finished = true;
                return out;
            }
        }
    }
    out.finished = true;
    out
}

fn walk(path: &Path, depth: usize, found: &mut dyn FnMut(Candidate, u64)) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            walk(&entry.path(), depth + 1, found);
        } else if meta.is_file() && meta.len() >= MIN_SIZE {
            let candidate = Candidate {
                path: entry.path(),
                dev: meta.dev(),
                ino: meta.ino(),
            };
            found(candidate, meta.len());
        }
    }
}

enum Group {
    Done,
    Over,
    Unsupported,
}

/// Files of one size on one device: those already sharing every extent form one set; a set
/// is read once for its hash; sets of one hash are shared onto the set with most files.
fn share_group(
    size: u64,
    files: Vec<Candidate>,
    dry: bool,
    budget: &mut Budget,
    out: &mut Deduped,
) -> Group {
    // Files are open one or two at a time: a group can have more than the host may have open.
    let mut sets: Vec<(Extents, Vec<Candidate>)> = Vec::new();
    for candidate in files {
        // A file replaced or changed since the walk is left for the next pass.
        let Some(file) = open(&candidate, size) else {
            continue;
        };
        let extents = extents(&file);
        match sets
            .iter_mut()
            .find(|(known, _)| known.is_some() && *known == extents)
        {
            Some((_, set)) => set.push(candidate),
            None => sets.push((extents, vec![candidate])),
        }
    }
    if sets.len() < 2 {
        return Group::Done;
    }
    let mut by_hash: HashMap<[u8; 32], Vec<usize>> = HashMap::new();
    for (index, (_, set)) in sets.iter().enumerate() {
        match open(&set[0], size).and_then(|file| hash(&file, budget)) {
            Some(digest) => by_hash.entry(digest).or_default().push(index),
            None if budget.over() => return Group::Over,
            None => out.failed += 1,
        }
    }
    for indexes in by_hash.into_values().filter(|group| group.len() > 1) {
        let source = *indexes
            .iter()
            .max_by_key(|&&index| (sets[index].1.len(), usize::MAX - index))
            .unwrap();
        let Some(from) = open(&sets[source].1[0], size) else {
            out.failed += 1;
            continue;
        };
        for &index in indexes.iter().filter(|&&index| index != source) {
            let estimate = new_bytes(&sets[source].0, &sets[index].0, size);
            if dry {
                out.bytes += estimate;
                continue;
            }
            let mut all = true;
            for dest in &sets[index].1 {
                let Some(dest) = open(dest, size) else {
                    out.failed += 1;
                    all = false;
                    continue;
                };
                match share(&from, &dest, size, budget) {
                    Outcome::Same => {}
                    Outcome::Differs => all = false,
                    Outcome::Failed => {
                        out.failed += 1;
                        all = false;
                    }
                    Outcome::Unsupported => return Group::Unsupported,
                    Outcome::Over => return Group::Over,
                }
            }
            if all {
                out.bytes += estimate;
            }
        }
    }
    Group::Done
}

fn open(candidate: &Candidate, size: u64) -> Option<fs::File> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(&candidate.path)
        .ok()?;
    let meta = file.metadata().ok()?;
    (meta.is_file()
        && meta.dev() == candidate.dev
        && meta.ino() == candidate.ino
        && meta.len() == size)
        .then_some(file)
}

/// Bytes of `dest`'s extents that `source` does not use; the whole size when either map is
/// unknown.
fn new_bytes(source: &Extents, dest: &Extents, size: u64) -> u64 {
    match (source, dest) {
        (Some(source), Some(dest)) => {
            let used: HashSet<u64> = source.iter().map(|&(_, physical, _)| physical).collect();
            dest.iter()
                .filter(|(_, physical, _)| !used.contains(physical))
                .map(|&(_, _, length)| length)
                .sum::<u64>()
                .min(size)
        }
        _ => size,
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FiemapExtent {
    logical: u64,
    physical: u64,
    length: u64,
    reserved64: [u64; 2],
    flags: u32,
    reserved: [u32; 3],
}
#[repr(C)]
struct Fiemap {
    start: u64,
    length: u64,
    flags: u32,
    mapped: u32,
    count: u32,
    reserved: u32,
    extents: [FiemapExtent; BATCH],
}

/// The extent map from FS_IOC_FIEMAP, read only. Data not yet written out has no place on
/// disk and reads as unknown.
fn extents(file: &fs::File) -> Extents {
    let mut out = Vec::new();
    let mut start = 0u64;
    loop {
        let mut map = Box::new(Fiemap {
            start,
            length: u64::MAX - start,
            flags: 0,
            mapped: 0,
            count: BATCH as u32,
            reserved: 0,
            extents: [FiemapExtent::default(); BATCH],
        });
        // SAFETY: the kernel writes at most `count` extents into the boxed struct.
        if unsafe { libc::ioctl(file.as_raw_fd(), FS_IOC_FIEMAP, &mut *map) } != 0 {
            return None;
        }
        let mapped = &map.extents[..(map.mapped as usize).min(BATCH)];
        let Some(last) = mapped.last() else {
            return Some(out);
        };
        for extent in mapped {
            if extent.flags & (EXTENT_UNKNOWN | EXTENT_DELALLOC) != 0 || extent.physical == 0 {
                return None;
            }
            out.push((extent.logical, extent.physical, extent.length));
        }
        if last.flags & EXTENT_LAST != 0 {
            return Some(out);
        }
        if out.len() > MAX_EXTENTS {
            return None;
        }
        start = last.logical.saturating_add(last.length);
    }
}

fn hash(file: &fs::File, budget: &mut Budget) -> Option<[u8; 32]> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    let mut reader = file;
    let mut since = 0u64;
    loop {
        let count = reader.read(&mut buffer).ok()?;
        if count == 0 {
            return Some(hasher.finalize().into());
        }
        hasher.update(&buffer[..count]);
        budget.read += count as u64;
        since += count as u64;
        if since >= CHUNK {
            since = 0;
            if budget.over() {
                return None;
            }
        }
    }
}

#[repr(C)]
struct DedupeRange {
    src_offset: u64,
    src_length: u64,
    dest_count: u16,
    reserved1: u16,
    reserved2: u32,
    dest_fd: i64,
    dest_offset: u64,
    bytes_deduped: u64,
    status: i32,
    reserved: u32,
}

enum Outcome {
    Same,
    Differs,
    Failed,
    Unsupported,
    Over,
}

fn unsupported(errno: i32) -> bool {
    matches!(errno, libc::EOPNOTSUPP | libc::EINVAL | libc::ENOTTY)
}

/// Shares `dest`'s extents with `source`, a chunk per call. Both are open read-only: the
/// kernel allows that to the files' owner, and nothing is opened for writing.
fn share(source: &fs::File, dest: &fs::File, size: u64, budget: &mut Budget) -> Outcome {
    let mut offset = 0;
    while offset < size {
        if budget.over() {
            return Outcome::Over;
        }
        let length = CHUNK.min(size - offset);
        let mut range = DedupeRange {
            src_offset: offset,
            src_length: length,
            dest_count: 1,
            reserved1: 0,
            reserved2: 0,
            dest_fd: dest.as_raw_fd() as i64,
            dest_offset: offset,
            bytes_deduped: 0,
            status: 0,
            reserved: 0,
        };
        // SAFETY: one destination record follows the header, as `dest_count` says.
        let result = unsafe { libc::ioctl(source.as_raw_fd(), FIDEDUPERANGE, &mut range) };
        budget.read += 2 * length;
        if result != 0 {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            return if unsupported(errno) {
                Outcome::Unsupported
            } else {
                Outcome::Failed
            };
        }
        match range.status {
            0 if range.bytes_deduped > 0 => offset += range.bytes_deduped,
            1 => return Outcome::Differs,
            status if status < 0 && unsupported(-status) => return Outcome::Unsupported,
            _ => return Outcome::Failed,
        }
    }
    Outcome::Same
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    struct Never;
    impl Stop for Never {
        fn stop(&self) -> bool {
            false
        }
    }
    fn unlimited() -> DedupeLimits {
        DedupeLimits {
            read_bytes: u64::MAX,
            time: Duration::from_secs(3600),
        }
    }
    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = fs::File::create(path).unwrap();
        file.write_all(bytes).unwrap();
        // Written out, so the extent map is known.
        file.sync_all().unwrap();
    }
    fn data(seed: u8) -> Vec<u8> {
        (0..256 * 1024u32)
            .map(|i| (i as u8).wrapping_mul(31) ^ seed)
            .collect()
    }

    #[test]
    fn identical_files_group_across_roots_and_others_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        write(&a.join("drive_c/x.dll"), &data(1));
        write(&b.join("drive_c/y.dll"), &data(1));
        // Same size, other bytes.
        write(&b.join("other.dll"), &data(2));
        // Identical but under 64 KiB, a hard link (one inode) and a link: not candidates.
        write(&a.join("small"), &[7; 1000]);
        write(&b.join("small"), &[7; 1000]);
        fs::hard_link(a.join("drive_c/x.dll"), a.join("linked.dll")).unwrap();
        std::os::unix::fs::symlink(b.join("drive_c/y.dll"), a.join("link.dll")).unwrap();

        let dry = share_identical(&[a.clone(), b.clone()], true, unlimited(), &Never);
        assert_eq!(dry.examined, 3);
        assert!(dry.finished && !dry.stopped);
        assert_eq!(dry.failed, 0);
        // One copy of 256 KiB: separately written files share nothing yet.
        assert_eq!(dry.bytes, 256 * 1024);
        assert_eq!(fs::read(a.join("drive_c/x.dll")).unwrap(), data(1));
        assert!(a.join("link.dll").is_symlink());
    }

    #[test]
    fn links_out_of_a_prefix_are_never_read_or_shared() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, outside) = (
            dir.path().join("a"),
            dir.path().join("b"),
            dir.path().join("home"),
        );
        write(&a.join("drive_c/x.dll"), &data(1));
        write(&outside.join("Documents/x.dll"), &data(1));
        // Wine's z: drive and a Documents folder that point outside the prefix.
        fs::create_dir_all(a.join("dosdevices")).unwrap();
        std::os::unix::fs::symlink(&outside, a.join("dosdevices/z:")).unwrap();
        std::os::unix::fs::symlink(outside.join("Documents"), a.join("Documents")).unwrap();
        // A root that is itself a link to outside.
        std::os::unix::fs::symlink(&outside, &b).unwrap();

        let dry = share_identical(&[a.clone(), b], true, unlimited(), &Never);
        assert_eq!(dry.examined, 1, "only the prefix's own file");
        assert_eq!(dry.bytes, 0);
        assert_eq!(fs::read(outside.join("Documents/x.dll")).unwrap(), data(1));
    }

    #[test]
    fn extents_already_shared_are_not_counted() {
        let one = Some(vec![(0, 4096, 65536), (65536, 8192, 65536)]);
        let other = Some(vec![(0, 4096, 65536), (65536, 99999, 65536)]);
        assert_eq!(new_bytes(&one, &one, 131072), 0);
        assert_eq!(new_bytes(&one, &other, 131072), 65536);
        assert_eq!(new_bytes(&one, &None, 131072), 131072);
    }

    #[test]
    fn shared_copies_stay_separate_after_a_write() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a/game.pak"), dir.path().join("b/game.pak"));
        write(&a, &data(3));
        write(&b, &data(3));
        let roots = [dir.path().join("a"), dir.path().join("b")];
        let done = share_identical(&roots, false, unlimited(), &Never);
        if done.unsupported {
            eprintln!("skipped: the test filesystem has no FIDEDUPERANGE");
            return;
        }
        assert_eq!((done.examined, done.failed), (2, 0));
        assert!(done.finished);
        // Shared now: a second pass finds nothing new to share and reads nothing.
        let again = share_identical(&roots, true, unlimited(), &Never);
        assert_eq!(again.bytes, 0);
        let map = |path: &Path| extents(&fs::File::open(path).unwrap());
        if map(&a).is_some() {
            assert_eq!(map(&a), map(&b));
        }
        // Copy on write: a game writing its copy changes only its own.
        let mut file = fs::OpenOptions::new().write(true).open(&a).unwrap();
        file.write_all(b"changed").unwrap();
        file.sync_all().unwrap();
        assert_eq!(fs::read(&b).unwrap(), data(3));
        assert_eq!(&fs::read(&a).unwrap()[..7], b"changed");
    }

    #[test]
    fn a_stop_ends_the_pass_unfinished() {
        struct Always;
        impl Stop for Always {
            fn stop(&self) -> bool {
                true
            }
        }
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("a/x"), &data(4));
        write(&dir.path().join("b/x"), &data(4));
        let out = share_identical(&[dir.path().to_owned()], false, unlimited(), &Always);
        assert!(out.stopped && !out.finished);
        assert_eq!(out.bytes, 0);
    }

    #[test]
    fn an_environment_in_use_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(dir.path().join("config"), dir.path().join("data"));
        let free = store.create("free", crate::WindowsArch::Win64).unwrap();
        let playing = store.create("playing", crate::WindowsArch::Win64).unwrap();
        write(&free.prefix.join("drive_c/a.dll"), &data(5));
        write(&playing.prefix.join("drive_c/a.dll"), &data(5));
        let roots = store.dedupe_roots().unwrap();
        assert!(roots.contains(&free.prefix) && roots.contains(&playing.prefix));
        store
            .acquire("playing", "game", crate::EnvironmentOperation::Game)
            .unwrap();
        let roots = store.dedupe_roots().unwrap();
        assert!(roots.contains(&free.prefix) && !roots.contains(&playing.prefix));
        let out = store.share_identical(false, unlimited(), &Never);
        assert_eq!((out.examined, out.bytes, out.failed), (1, 0, 0));
        assert!(out.finished);
    }

    /// The before number: what a pass would share under `MYGS_DEDUPE_MEASURE`, read only.
    #[test]
    #[ignore = "reads a real environments folder named by MYGS_DEDUPE_MEASURE"]
    fn measure_what_a_pass_would_share() {
        let root = PathBuf::from(std::env::var_os("MYGS_DEDUPE_MEASURE").unwrap());
        let limits = DedupeLimits {
            read_bytes: u64::MAX,
            time: Duration::from_secs(4 * 3600),
        };
        let started = Instant::now();
        let out = share_identical(&[root], true, limits, &Never);
        println!(
            "examined={} would_share_bytes={} ({:.2} GiB) failed={} finished={} seconds={}",
            out.examined,
            out.bytes,
            out.bytes as f64 / (1u64 << 30) as f64,
            out.failed,
            out.finished,
            started.elapsed().as_secs()
        );
    }
}
