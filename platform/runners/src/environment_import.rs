//! Checked folder snapshots for native saves, and the reviewed runner of an imported environment.
use super::*;
use crate::migration::{child, copy_prefix_snapshot, directory_entries, open_directory};
use std::{os::fd::AsRawFd, os::unix::fs::MetadataExt};
const MAX_ENTRIES: usize = 200_000;
const MAX_BYTES: u64 = 128 * 1024 * 1024 * 1024;
#[derive(Clone, PartialEq, Eq)]
enum Entry {
    Directory(u32),
    File { hash: String, bytes: u64, mode: u32 },
    Link(PathBuf),
}
fn inspect_file(file: &mut fs::File, cancelled: &dyn Fn() -> bool) -> Result<Entry> {
    let before = file.metadata()?;
    ensure!(
        before.is_file(),
        "Environment cannot contain devices, sockets or pipes"
    );
    ensure!(
        before.len() <= MAX_BYTES,
        "Environment file exceeds the import size limit"
    );
    let mut digest = Sha256::new();
    let mut buffer = [0; 65536];
    let mut count = 0;
    loop {
        ensure!(!cancelled(), "Environment import cancelled");
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        count += read as u64;
        ensure!(count <= before.len(), "Environment changed while reading");
        digest.update(&buffer[..read]);
    }
    let after = file.metadata()?;
    ensure!(
        count == before.len()
            && before.len() == after.len()
            && before.mtime() == after.mtime()
            && before.mtime_nsec() == after.mtime_nsec()
            && before.ctime() == after.ctime()
            && before.ctime_nsec() == after.ctime_nsec(),
        "Environment changed while reading"
    );
    Ok(Entry::File {
        hash: format!("{:x}", digest.finalize()),
        bytes: count,
        mode: before.mode() & 0o777,
    })
}
fn inspect_runtime_file(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<Entry> {
    let directory = open_directory(path.parent().context("Missing runtime file directory")?)?;
    inspect_file(
        &mut child(
            &directory,
            path.file_name().context("Missing runtime file name")?,
            false,
        )?,
        cancelled,
    )
}
impl RunnerProvenance {
    pub(crate) fn capture(binding: &RunnerBinding, cancelled: &dyn Fn() -> bool) -> Result<Self> {
        binding.ensure_available()?;
        let path = binding.path.canonicalize()?;
        ensure!(
            fs::metadata(&path)?.len() <= 64 * 1024 * 1024,
            "Runner executable exceeds the review limit"
        );
        let Entry::File { hash, .. } = inspect_runtime_file(&path, cancelled)? else {
            anyhow::bail!("Runner must be a regular executable");
        };
        Ok(Self {
            binding: binding.clone(),
            executable_sha256: hash,
        })
    }
    pub(crate) fn ensure_unchanged(&self, cancelled: &dyn Fn() -> bool) -> Result<()> {
        ensure!(
            Self::capture(&self.binding, cancelled)? == *self,
            "Reviewed runner executable changed; prepare a snapshot before launching"
        );
        Ok(())
    }
}
fn inside_root(link: &Path, target: &Path) -> bool {
    if target.is_absolute() {
        return false;
    }
    let mut depth = link.parent().map(|p| p.components().count()).unwrap_or(0);
    for part in target.components() {
        match part {
            Component::Normal(_) => depth += 1,
            Component::ParentDir => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            Component::CurDir => {}
            _ => return false,
        }
    }
    true
}
fn permitted_link(link: &Path, target: &Path) -> bool {
    inside_root(link, target)
        || (link.file_name().is_some_and(|v| v == "z:")
            && link
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|v| v == "dosdevices")
            && target == Path::new("/"))
}
fn inventory(
    root: &fs::File,
    cancelled: &dyn Fn() -> bool,
) -> Result<(BTreeMap<PathBuf, Entry>, u64)> {
    struct Rules<'a> {
        original_root: &'a Path,
        cancelled: &'a dyn Fn() -> bool,
    }
    fn walk(
        directory: &fs::File,
        relative: &Path,
        depth: usize,
        items: &mut BTreeMap<PathBuf, Entry>,
        bytes: &mut u64,
        rules: &Rules<'_>,
    ) -> Result<()> {
        ensure!(depth <= 64, "Environment import exceeds the depth limit");
        for entry in directory_entries(directory)? {
            ensure!(!(rules.cancelled)(), "Environment import cancelled");
            let entry = entry?;
            let path = relative.join(entry.file_name());
            ensure!(
                items.len() < MAX_ENTRIES && path.as_os_str().len() <= 4096,
                "Environment import exceeds the entry or path limit"
            );
            let kind = entry.file_type()?;
            let item = if kind.is_symlink() {
                let target = fs::read_link(entry.path())?;
                ensure!(
                    permitted_link(&path, &target),
                    "Environment contains an external or unsupported link: {}. Import requires an independent save mapping",
                    path.display()
                );
                if target != Path::new("/") {
                    let resolved = entry
                        .path()
                        .canonicalize()
                        .context("Environment contains a broken or cyclic link")?;
                    ensure!(
                        resolved.starts_with(rules.original_root),
                        "Environment link resolves outside the copied prefix: {}",
                        path.display()
                    );
                }
                Entry::Link(target)
            } else if kind.is_dir() {
                let next = child(directory, &entry.file_name(), true)?;
                let mode = next.metadata()?.mode() & 0o777;
                items.insert(path.clone(), Entry::Directory(mode));
                walk(&next, &path, depth + 1, items, bytes, rules)?;
                continue;
            } else {
                let mut file = child(directory, &entry.file_name(), false)?;
                ensure!(
                    bytes
                        .checked_add(file.metadata()?.len())
                        .is_some_and(|sum| sum <= MAX_BYTES),
                    "Environment import exceeds the size limit"
                );
                let item = inspect_file(&mut file, rules.cancelled)?;
                if let Entry::File { bytes: size, .. } = &item {
                    *bytes = bytes
                        .checked_add(*size)
                        .context("Environment is too large")?;
                    ensure!(
                        *bytes <= MAX_BYTES,
                        "Environment import exceeds the size limit"
                    );
                }
                item
            };
            items.insert(path, item);
        }
        Ok(())
    }
    let mut items = BTreeMap::new();
    let mut bytes = 0;
    let original_root =
        PathBuf::from(format!("/proc/self/fd/{}", root.as_raw_fd())).canonicalize()?;
    walk(
        root,
        Path::new(""),
        0,
        &mut items,
        &mut bytes,
        &Rules {
            original_root: &original_root,
            cancelled,
        },
    )?;
    Ok((items, bytes))
}
/// Bounded native-save snapshot using a descriptor-relative inventory. Native save mappings refuse every symbolic link.
#[derive(Clone)]
pub struct DirectorySnapshot {
    source: PathBuf,
    device: u64,
    inode: u64,
    entries: BTreeMap<PathBuf, Entry>,
    bytes: u64,
}
pub fn open_directory_no_symlinks(path: &Path) -> Result<fs::File> {
    open_directory(path)
}
pub fn create_directory_no_symlinks(path: &Path) -> Result<fs::File> {
    crate::migration::create_directory(path)
}
fn directory_still_at(path: &Path, file: &fs::File) -> Result<bool> {
    let expected = file.metadata()?;
    let current = open_directory(path)?.metadata()?;
    Ok(expected.dev() == current.dev() && expected.ino() == current.ino())
}
impl DirectorySnapshot {
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
    pub fn files(&self) -> Vec<PathBuf> {
        self.entries
            .iter()
            .filter_map(|(path, entry)| matches!(entry, Entry::File { .. }).then_some(path.clone()))
            .collect()
    }
    pub fn matches(&self, path: &Path, cancelled: &dyn Fn() -> bool) -> Result<bool> {
        let file = open_directory(path)?;
        Ok(inventory(&file, cancelled)?.0 == self.entries && directory_still_at(path, &file)?)
    }
    /// Existing native progress may have different owner permission bits or mtimes.
    /// Reuse it only when every directory and file content matches, without rewriting either.
    pub fn matches_contents(&self, path: &Path, cancelled: &dyn Fn() -> bool) -> Result<bool> {
        Ok(self.open_matching_contents(path, cancelled)?.is_some())
    }
    /// Keep the verified directory pinned through a later metadata commit.
    pub fn open_matching_contents(
        &self,
        path: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<fs::File>> {
        let file = open_directory(path)?;
        let existing = inventory(&file, cancelled)?.0;
        let matches = directory_still_at(path, &file)?
            && existing.len() == self.entries.len()
            && self
                .entries
                .iter()
                .all(|(path, entry)| match (entry, existing.get(path)) {
                    (Entry::Directory(_), Some(Entry::Directory(_))) => true,
                    (
                        Entry::File { hash, bytes, .. },
                        Some(Entry::File {
                            hash: other_hash,
                            bytes: other_bytes,
                            ..
                        }),
                    ) => hash == other_hash && bytes == other_bytes,
                    _ => false,
                });
        Ok(matches.then_some(file))
    }
    pub fn unchanged(&self, cancelled: &dyn Fn() -> bool) -> Result<bool> {
        let file = open_directory(&self.source)?;
        let meta = file.metadata()?;
        Ok(meta.dev() == self.device
            && meta.ino() == self.inode
            && inventory(&file, cancelled)?.0 == self.entries
            && directory_still_at(&self.source, &file)?)
    }
}
pub fn inspect_directory_snapshot(
    source: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<DirectorySnapshot> {
    safe_absolute(source)?;
    let file = open_directory(source)?;
    let meta = file.metadata()?;
    let (entries, bytes) = inventory(&file, cancelled)?;
    ensure!(
        directory_still_at(source, &file)?,
        "Snapshot directory changed during review"
    );
    ensure!(
        !entries
            .values()
            .any(|entry| matches!(entry, Entry::Link(_))),
        "Native save mapping contains a symbolic link; choose its actual save directory explicitly"
    );
    Ok(DirectorySnapshot {
        source: source.into(),
        device: meta.dev(),
        inode: meta.ino(),
        entries,
        bytes,
    })
}
/// Copy through the caller's pinned private staging descriptor. /proc/self/fd
/// is used only for this process-owned descriptor, never for a caller pathname.
pub fn copy_directory_snapshot_into(
    snapshot: &DirectorySnapshot,
    destination: &fs::File,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    ensure!(
        destination.metadata()?.is_dir() && directory_entries(destination)?.next().is_none(),
        "Snapshot destination must be a new empty directory"
    );
    ensure!(
        snapshot.unchanged(cancelled)?,
        "Save files changed after review"
    );
    let anchored = PathBuf::from(format!("/proc/self/fd/{}", destination.as_raw_fd()));
    copy_prefix_snapshot(&open_directory(&snapshot.source)?, &anchored, cancelled)?;
    ensure!(
        inventory(destination, cancelled)?.0 == snapshot.entries
            && snapshot.unchanged(cancelled)?,
        "Save files changed while copying; the original was preserved"
    );
    Ok(())
}
