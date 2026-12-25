//! Progress locations and save backups. A copy is published only after it is verified.
use anyhow::{Context as _, Result, bail, ensure};
use mygs_downloads::ErrorCategory;
use mygs_library::progress::{Established, HomeRoots, Location, OWNER, Store, user_data_subtree};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

#[path = "progress_bring.rs"]
pub mod bring;

const ENTRY_LIMIT: usize = 200_000;
/// The largest backup manifest: a larger one could be written but never read again.
const MANIFEST_LIMIT: u64 = 64 << 20;

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn valid_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 128
            && !name.starts_with('.')
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
        "Invalid save backup name"
    );
    Ok(())
}
fn private_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path)?;
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink() && meta.uid() == unsafe { libc::geteuid() },
        "Save backup directory is not private"
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

// ---- File trees: links are recorded, never followed ----

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
    #[serde(default)]
    pub modified: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkEntry {
    pub path: PathBuf,
    pub target: PathBuf,
}
#[derive(Clone, Debug, Default)]
struct Tree {
    files: Vec<FileEntry>,
    links: Vec<LinkEntry>,
}
impl Tree {
    fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
    fn content_hash(&self) -> String {
        let mut hash = Sha256::new();
        for f in &self.files {
            hash.update(f.path.as_os_str().as_encoded_bytes());
            hash.update(format!("\0{}\0{}\n", f.size, f.sha256));
        }
        for l in &self.links {
            hash.update(l.path.as_os_str().as_encoded_bytes());
            hash.update(b"\0");
            hash.update(l.target.as_os_str().as_encoded_bytes());
            hash.update(b"\n");
        }
        hex(&hash.finalize())
    }
    /// Same files by path, size and hash, and links at the same paths. Link targets may
    /// name each copy's own prefix, so they are not compared.
    fn same_content(&self, other: &Tree) -> bool {
        let key = |t: &Tree| {
            (
                t.files
                    .iter()
                    .map(|f| (f.path.clone(), f.size, f.sha256.clone()))
                    .collect::<Vec<_>>(),
                t.links.iter().map(|l| l.path.clone()).collect::<Vec<_>>(),
            )
        };
        key(self) == key(other)
    }
}
fn excluded(relative: &Path) -> bool {
    relative == Path::new("AppData/Local/Temp")
}
fn hash_file(path: &Path) -> Result<String> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(hex(&hash.finalize()))
}
fn file_entry(path: &Path, relative: PathBuf, meta: &fs::Metadata) -> Result<FileEntry> {
    Ok(FileEntry {
        path: relative,
        size: meta.len(),
        sha256: hash_file(path)?,
        modified: u64::try_from(meta.mtime()).unwrap_or(0),
    })
}
/// Walks `base` without following any link. A missing base is an empty tree.
fn scan(base: &Path, skip_top: &[&str], cancelled: &dyn Fn() -> bool) -> Result<Tree> {
    let mut tree = Tree::default();
    match fs::symlink_metadata(base) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(tree),
        Err(error) => return Err(error.into()),
        Ok(meta) => ensure!(
            meta.is_dir() && !meta.file_type().is_symlink(),
            "Save location is not a directory"
        ),
    }
    let mut stack = vec![PathBuf::new()];
    let mut entries = 0usize;
    while let Some(relative) = stack.pop() {
        ensure!(!cancelled(), "Progress copy cancelled");
        for entry in fs::read_dir(base.join(&relative))? {
            let entry = entry?;
            let name = entry.file_name();
            if relative.as_os_str().is_empty() && skip_top.iter().any(|skip| name == *skip) {
                continue;
            }
            let child = relative.join(&name);
            if excluded(&child) {
                continue;
            }
            entries += 1;
            ensure!(
                entries <= ENTRY_LIMIT,
                "Too many files in this save location"
            );
            let meta = fs::symlink_metadata(entry.path())?;
            if meta.file_type().is_symlink() {
                tree.links.push(LinkEntry {
                    path: child,
                    target: fs::read_link(entry.path())?,
                });
            } else if meta.is_dir() {
                stack.push(child);
            } else if meta.is_file() {
                tree.files.push(file_entry(&entry.path(), child, &meta)?);
            }
        }
    }
    tree.files.sort_by(|a, b| a.path.cmp(&b.path));
    tree.links.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(tree)
}
/// Bytes `scan` would back up, without hashing. A missing base is empty.
fn tree_bytes(base: &Path) -> Result<u64> {
    match fs::symlink_metadata(base) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.into()),
        Ok(meta) => ensure!(
            meta.is_dir() && !meta.file_type().is_symlink(),
            "Save location is not a directory"
        ),
    }
    let (mut stack, mut bytes, mut entries) = (vec![PathBuf::new()], 0u64, 0usize);
    while let Some(relative) = stack.pop() {
        for entry in fs::read_dir(base.join(&relative))? {
            let entry = entry?;
            let child = relative.join(entry.file_name());
            if excluded(&child) {
                continue;
            }
            entries += 1;
            ensure!(
                entries <= ENTRY_LIMIT,
                "Too many files in this save location"
            );
            // DirEntry metadata never follows a link.
            let meta = entry.metadata()?;
            if meta.is_dir() {
                stack.push(child);
            } else if meta.is_file() {
                bytes = bytes.saturating_add(meta.len());
            }
        }
    }
    Ok(bytes)
}
fn common_parent(paths: &[PathBuf]) -> Option<PathBuf> {
    let first = paths.first()?;
    let mut common: Vec<_> = first.components().collect();
    for path in &paths[1..] {
        let parts: Vec<_> = path.components().collect();
        let same = common
            .iter()
            .zip(parts.iter())
            .take_while(|(a, b)| a == b)
            .count();
        common.truncate(same);
    }
    let mut out = PathBuf::new();
    for part in common {
        out.push(part.as_os_str());
    }
    Some(out)
}

/// Walks `path` from `/` without following links. False when a part is missing; a symlink
/// anywhere is refused.
fn save_path_exists_without_links(path: &Path) -> Result<bool> {
    use std::path::Component;
    ensure!(path.is_absolute(), "Invalid save path");
    let components: Vec<_> = path.components().skip(1).collect();
    ensure!(!components.is_empty(), "Invalid save path");
    let mut current = PathBuf::from("/");
    for (index, component) in components.iter().enumerate() {
        let Component::Normal(name) = component else {
            bail!("Invalid save path");
        };
        current.push(name);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                ensure!(
                    !meta.file_type().is_symlink(),
                    "Save path traverses a symbolic link"
                );
                if index + 1 < components.len() {
                    ensure!(meta.is_dir(), "Save path parent is not a directory");
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(true)
}

/// One tree from the declared save paths that exist, relative to their common parent.
fn session_tree(
    saves: &[PathBuf],
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<(PathBuf, Tree)>> {
    use std::os::fd::AsRawFd;
    let mut existing = vec![];
    for save in saves {
        let Some(name) = save.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name.contains('*') {
            let parent = save.parent().context("Invalid save path")?;
            if !save_path_exists_without_links(parent)? {
                continue;
            }
            let directory = mygs_runners::open_directory_no_symlinks(parent)?;
            let anchored = PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()));
            let mut matched = vec![];
            for entry in fs::read_dir(&anchored)? {
                let entry = entry?;
                if entry.file_type()?.is_symlink() {
                    continue;
                }
                let file_name = entry.file_name();
                if let Some(text) = file_name.to_str()
                    && mygs_extension::protocol::wildcard_matches(name, text)
                {
                    matched.push(parent.join(file_name));
                }
            }
            matched.sort();
            existing.extend(matched);
        } else if save_path_exists_without_links(save)? {
            existing.push(save.clone());
        }
    }
    if existing.is_empty() {
        return Ok(None);
    }
    existing.sort();
    existing.dedup();
    let mut files: BTreeMap<PathBuf, FileEntry> = BTreeMap::new();
    let mut links: BTreeMap<PathBuf, LinkEntry> = BTreeMap::new();
    for path in &existing {
        ensure!(!cancelled(), "Progress copy cancelled");
        let meta = fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() {
            continue;
        } else if meta.is_dir() {
            mygs_runners::open_directory_no_symlinks(path)?;
            let scanned = scan(path, &[], cancelled)?;
            for mut entry in scanned.files {
                let absolute = path.join(&entry.path);
                entry.path = absolute.clone();
                files.insert(absolute, entry);
            }
            for mut link in scanned.links {
                let absolute = path.join(&link.path);
                link.path = absolute.clone();
                links.insert(absolute, link);
            }
        } else if meta.is_file() {
            let entry = file_entry(path, path.clone(), &meta)?;
            files.insert(path.clone(), entry);
        }
        ensure!(
            files.len() + links.len() <= ENTRY_LIMIT,
            "Too many files in this save location"
        );
    }
    let base = if files.is_empty() && links.is_empty() {
        common_parent(&existing).context("Invalid save path")?
    } else {
        let parents: Vec<PathBuf> = files
            .keys()
            .chain(links.keys())
            .filter_map(|path| path.parent().map(Path::to_path_buf))
            .collect();
        common_parent(&parents).context("Invalid save path")?
    };
    let mut tree = Tree::default();
    for (absolute, mut entry) in files {
        let relative = absolute
            .strip_prefix(&base)
            .context("Invalid save path")?
            .to_path_buf();
        ensure!(!relative.as_os_str().is_empty(), "Invalid save path");
        entry.path = relative;
        tree.files.push(entry);
    }
    for (absolute, mut link) in links {
        let relative = absolute
            .strip_prefix(&base)
            .context("Invalid save path")?
            .to_path_buf();
        ensure!(!relative.as_os_str().is_empty(), "Invalid save path");
        link.path = relative;
        tree.links.push(link);
    }
    tree.files.sort_by(|a, b| a.path.cmp(&b.path));
    tree.links.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Some((base, tree)))
}

/// Only the named regular files under `base`; missing ones are skipped.
fn scan_selected(base: &Path, files: &[PathBuf]) -> Result<Tree> {
    let mut tree = Tree::default();
    for relative in files {
        ensure!(
            relative
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
            "Invalid save file path"
        );
        let path = base.join(relative);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {
                tree.files.push(file_entry(&path, relative.clone(), &meta)?)
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    tree.files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(tree)
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Replace {
    Never,
    Always,
}
/// Copies one file through a private temporary beside its destination, verifies the copied
/// bytes against the entry and only then publishes it. No partial file is ever visible.
fn copy_file(source: &Path, destination: &Path, entry: &FileEntry, replace: Replace) -> Result<()> {
    let parent = destination
        .parent()
        .context("Save destination unavailable")?;
    fs::create_dir_all(parent)?;
    let mut input = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(source)?;
    let mode = input.metadata()?.permissions().mode() & 0o777;
    let mut output = tempfile::Builder::new()
        .prefix(".mygs-copy-")
        .tempfile_in(parent)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    let mut size = 0u64;
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
        output.write_all(&buffer[..read])?;
        size += read as u64;
    }
    ensure!(
        size == entry.size && hex(&hash.finalize()) == entry.sha256,
        "Save file changed while copying; nothing was replaced"
    );
    output
        .as_file()
        .set_permissions(fs::Permissions::from_mode(mode | 0o600))?;
    if entry.modified > 0 {
        let _ = output
            .as_file()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(entry.modified));
    }
    output.as_file().sync_all()?;
    match replace {
        Replace::Always => {
            output.persist(destination).map_err(|e| e.error)?;
        }
        Replace::Never => {
            if let Err(error) = output.persist_noclobber(destination) {
                ensure!(
                    error.error.kind() == std::io::ErrorKind::AlreadyExists
                        && hash_file(destination)? == entry.sha256,
                    "Save destination changed meanwhile; existing progress was kept"
                );
            }
        }
    }
    Ok(())
}
fn copy_tree(
    source: &Path,
    tree: &Tree,
    destination: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    fs::create_dir_all(destination)?;
    for file in &tree.files {
        ensure!(!cancelled(), "Progress copy cancelled");
        copy_file(
            &source.join(&file.path),
            &destination.join(&file.path),
            file,
            Replace::Never,
        )?;
    }
    for link in &tree.links {
        let path = destination.join(&link.path);
        fs::create_dir_all(path.parent().context("Invalid link path")?)?;
        match std::os::unix::fs::symlink(&link.target, &path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

// ---- Backups ----

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub keep: usize,
    pub per_game: u64,
    pub total: u64,
    pub spare: u64,
}
impl Default for Limits {
    /// Newest 5 per game, 2 GiB per game, 10 GiB in total.
    fn default() -> Self {
        Self {
            keep: 5,
            per_game: 2 << 30,
            total: 10 << 30,
            spare: 512 << 20,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupReason {
    FirstStandalone,
    ProtonChange,
    Move,
    WholePrefix,
    /// This host's saves before a Cloud download replaced them.
    CloudDownload,
    /// The copy a restore replaced.
    BeforeRestore,
    /// The declared saves after a game session ended.
    SessionEnd,
}
/// Session-end save backups kept per game, newest first.
pub const SESSION_END_KEEP: usize = 10;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupRef {
    pub game_id: String,
    pub id: String,
    pub content_hash: String,
    pub bytes: u64,
    pub created: u64,
    /// Kept whatever the count and size limits say, for `PINNED_DAYS`.
    #[serde(default)]
    pub pinned: bool,
    /// When it was last pinned: the `PINNED_DAYS` count from here, so content pinned
    /// again (a new losing side the same as an old backup) gets its full time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_at: Option<u64>,
    /// A half-written Cloud download set aside by a restore: kept apart, never counted
    /// against the game's other backups.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// One side of the Steam core's Cloud archive, blobs beside their manifest: kept for
    /// recovery by hand, never offered to restore.
    #[serde(skip)]
    pub archive: bool,
}
/// Whether a backup taken from `source` holds an archive folder of the Steam core
/// (`cloud-conflicts/conflict-<app>-*`), not files at their save paths, or names the private
/// folder Epic's copy was read into (`epic/cloud-backup/<app>[/<run>]`), as MyGS did before
///
fn is_archive(source: &Path) -> bool {
    let steam = source
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "cloud-conflicts");
    let mut above = source.ancestors().skip(1).take(2);
    let private = above.any(|folder| folder.ends_with("epic/cloud-backup"));
    steam || private
}
/// Half-written Cloud downloads kept per game, newest first.
pub const PARTIAL_KEEP: usize = 2;
/// A pinned backup (the losing side of an automatic Cloud decision, or progress MyGS never
/// uploaded) is removed only this many days after it was made.
pub const PINNED_DAYS: u64 = 90;
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    version: u32,
    game: String,
    reason: BackupReason,
    created: u64,
    source: Value,
    content_hash: String,
    bytes: u64,
    files: Vec<FileEntry>,
    links: Vec<LinkEntry>,
    #[serde(default)]
    pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pinned_at: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    partial: bool,
}
/// Deletes the folders an interrupted backup or restore left in `directory`: only plain
/// folders whose name `ours` recognises.
fn clear_leftovers(directory: &Path, ours: impl Fn(&str) -> bool) {
    for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
        if entry.file_name().to_str().is_some_and(&ours)
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && let Err(error) = fs::remove_dir_all(entry.path())
        {
            mygs_library::log::line(
                "progress",
                &format!("an interrupted save copy was not removed: {error}"),
            );
        }
    }
}
/// The stage name of `restore` and `restore_into`, never another writer's
/// `.mygs-restore-<pid>`.
fn is_restore_stage(name: &str) -> bool {
    name.strip_prefix(".mygs-restore-")
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}
type FreeSpace = fn(&Path) -> Result<u64>;
pub struct Backups {
    root: PathBuf,
    limits: Limits,
    free_space: FreeSpace,
}
impl Backups {
    pub fn at(root: PathBuf) -> Self {
        Self::with_limits(
            root,
            Limits::default(),
            crate::host_daemon::locations::free_space,
        )
    }
    pub fn with_limits(root: PathBuf, limits: Limits, free_space: FreeSpace) -> Self {
        Self {
            root,
            limits,
            free_space,
        }
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    /// `$XDG_DATA_HOME/mygs/progress-backups` (default `~/.local/share/mygs/progress-backups`),
    /// beside the progress records of `Store::from_home`.
    pub fn from_home() -> Result<Self> {
        Ok(Self::at(
            mygs_library::home::get()
                .data()?
                .join("mygs/progress-backups"),
        ))
    }
    /// Whether a backup of `source` fits the per-game cap and the free space plus 512 MiB,
    /// read without copying or hashing (a launch decides its route from it).
    pub fn fits(&self, source: &Path) -> Result<bool> {
        let bytes = tree_bytes(source)?;
        let mut existing = self.root.as_path();
        while !existing.is_dir() {
            existing = existing
                .parent()
                .context("Save backup location is unavailable")?;
        }
        Ok(bytes <= self.limits.per_game
            && (self.free_space)(existing)? >= bytes.saturating_add(self.limits.spare))
    }
    fn lock(&self) -> Result<mygs_library::exclusive_lock::ExclusiveLock> {
        ensure!(
            self.root.is_absolute(),
            "Save backup location must be absolute"
        );
        private_dir(&self.root)?;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(self.root.join(".lock"))?;
        mygs_library::exclusive_lock::ExclusiveLock::new(file).map_err(|_| {
            mygs_store_contract::StoreError::new(
                mygs_store_contract::ErrorCategory::Conflict,
                mygs_store_contract::codes::BUSY,
                "Save backups are busy",
            )
            .into()
        })
    }
    /// Backs up a whole directory (links recorded, never followed). Deduplicated by
    /// content, within the caps, refused without free space for it plus 512 MiB.
    pub fn create(
        &self,
        game_id: &str,
        reason: BackupReason,
        source: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<BackupRef> {
        let tree = scan(source, &[], cancelled)?;
        self.store(game_id, reason, source, tree, cancelled, false)
    }
    /// Backs up the declared save paths that exist (a last part may contain `*`) as one
    /// `SessionEnd` backup. Missing paths are skipped; no path at all makes no backup.
    pub fn create_session_end(
        &self,
        game_id: &str,
        saves: &[PathBuf],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<BackupRef>> {
        let Some((source, tree)) = session_tree(saves, cancelled)? else {
            return Ok(None);
        };
        self.store(
            game_id,
            BackupReason::SessionEnd,
            &source,
            tree,
            cancelled,
            false,
        )
        .map(Some)
    }
    /// Backs up only the named files under `source` (the files a copy will replace).
    /// [`Self::create`] without the named top-level entries (a Steam account home's own
    /// Steam files).
    pub fn create_skipping(
        &self,
        game_id: &str,
        reason: BackupReason,
        source: &Path,
        skip_top: &[&str],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<BackupRef> {
        let tree = scan(source, skip_top, cancelled)?;
        self.store(game_id, reason, source, tree, cancelled, false)
    }
    /// [`Self::create_selected`], pinned: kept for `PINNED_DAYS` whatever the limits. The
    /// same content already kept is pinned instead of copied again.
    pub fn create_pinned(
        &self,
        game_id: &str,
        reason: BackupReason,
        source: &Path,
        files: &[PathBuf],
    ) -> Result<BackupRef> {
        self.create_pinned_for(game_id, reason, source, source, files)
    }
    /// [`Self::create_pinned`] of a copy of the saves that belong in `place`: a restore puts
    /// them there.
    pub fn create_pinned_for(
        &self,
        game_id: &str,
        reason: BackupReason,
        source: &Path,
        place: &Path,
        files: &[PathBuf],
    ) -> Result<BackupRef> {
        let tree = scan_selected(source, files)?;
        self.store_as(
            game_id,
            reason,
            (source, place),
            tree,
            &|| false,
            true,
            false,
            None,
        )
    }
    /// The half-written Cloud download a restore replaces: kept apart (the newest
    /// `PARTIAL_KEEP` per game), so it never pushes the game's other backups out.
    pub fn create_partial(
        &self,
        game_id: &str,
        source: &Path,
        files: &[PathBuf],
    ) -> Result<BackupRef> {
        let tree = scan_selected(source, files)?;
        self.store_as(
            game_id,
            BackupReason::BeforeRestore,
            (source, source),
            tree,
            &|| false,
            false,
            true,
            None,
        )
    }
    pub fn create_selected(
        &self,
        game_id: &str,
        reason: BackupReason,
        source: &Path,
        files: &[PathBuf],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<BackupRef> {
        let tree = scan_selected(source, files)?;
        self.store(game_id, reason, source, tree, cancelled, false)
    }
    fn store(
        &self,
        game_id: &str,
        reason: BackupReason,
        source: &Path,
        tree: Tree,
        cancelled: &dyn Fn() -> bool,
        pinned: bool,
    ) -> Result<BackupRef> {
        self.store_as(
            game_id,
            reason,
            (source, source),
            tree,
            cancelled,
            pinned,
            false,
            None,
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn store_as(
        &self,
        game_id: &str,
        reason: BackupReason,
        (source, place): (&Path, &Path),
        tree: Tree,
        cancelled: &dyn Fn() -> bool,
        pinned: bool,
        partial: bool,
        restoring: Option<&str>,
    ) -> Result<BackupRef> {
        valid_name(game_id)?;
        let bytes = tree.bytes();
        ensure!(
            bytes <= self.limits.per_game,
            "This game's saves are larger than the save backup limit"
        );
        let content_hash = tree.content_hash();
        let _lock = self.lock()?;
        // Under the lock no other backup is being made or removed.
        clear_leftovers(&self.root.join(game_id), |name| {
            name.starts_with(".stage-b-")
        });
        if let Some(existing) = self.list(game_id)?.into_iter().find(|b| {
            // One that names another place would be restored there.
            b.content_hash == content_hash
                && self
                    .manifest(game_id, &b.id)
                    .is_ok_and(|m| m.source["path"] == json!(place))
                && self.read_back(b).is_ok()
        }) {
            if pinned {
                return self.pin(existing);
            }
            return Ok(existing);
        }
        ensure!(
            (self.free_space)(&self.root)? >= bytes.saturating_add(self.limits.spare),
            "Not enough free space for a save backup"
        );
        let directory = self.root.join(game_id);
        private_dir(&directory)?;
        let created = now();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        // Sorts by time as text; `created` alone ties within a second.
        let id = format!("b-{nanos:020}");
        let stage = directory.join(format!(".stage-{id}"));
        fs::create_dir(&stage)?;
        fs::set_permissions(&stage, fs::Permissions::from_mode(0o700))?;
        let result = (|| -> Result<()> {
            copy_tree(source, &tree, &stage.join("files"), cancelled)?;
            let manifest = Manifest {
                version: 1,
                game: game_id.into(),
                reason,
                created,
                source: json!({ "path": place }),
                content_hash: content_hash.clone(),
                bytes,
                files: tree.files.clone(),
                links: tree.links.clone(),
                pinned,
                pinned_at: pinned.then_some(created),
                partial,
            };
            let manifest = serde_json::to_vec_pretty(&manifest)?;
            ensure!(
                manifest.len() as u64 <= MANIFEST_LIMIT,
                "Too many files in this save location"
            );
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(stage.join("manifest.json"))?;
            file.write_all(&manifest)?;
            file.sync_all()?;
            fs::rename(&stage, directory.join(&id))?;
            fs::File::open(&directory)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&stage);
        }
        result?;
        let backup = BackupRef {
            game_id: game_id.into(),
            id,
            content_hash,
            bytes,
            created,
            pinned,
            pinned_at: pinned.then_some(created),
            partial,
            archive: is_archive(place),
        };
        if let Err(error) = self.read_back(&backup) {
            let _ = self.remove(&backup);
            return Err(error);
        }
        // The backup is made: a failed clean-up of older ones never fails it.
        if let Err(error) = self.prune(&backup, restoring) {
            mygs_library::log::line(
                "progress",
                &format!("older save backups not removed: {error:#}"),
            );
        }
        Ok(backup)
    }
    /// The backup's files are there and hold what its manifest says.
    fn read_back(&self, backup: &BackupRef) -> Result<()> {
        let manifest = self.manifest(&backup.game_id, &backup.id)?;
        let files = self
            .root
            .join(&backup.game_id)
            .join(&backup.id)
            .join("files");
        let held = |file: &FileEntry| {
            hash_file(&files.join(&file.path)).is_ok_and(|held| held == file.sha256)
        };
        let linked = |link: &LinkEntry| {
            fs::read_link(files.join(&link.path)).is_ok_and(|held| held == link.target)
        };
        ensure!(
            manifest.content_hash == backup.content_hash
                && manifest.files.iter().all(held)
                && manifest.links.iter().all(linked),
            "The save backup does not hold the saves"
        );
        Ok(())
    }
    /// Marks a kept backup pinned from now on, its `PINNED_DAYS` counted from now (its
    /// manifest is rewritten in place).
    fn pin(&self, mut backup: BackupRef) -> Result<BackupRef> {
        let mut manifest = self.manifest(&backup.game_id, &backup.id)?;
        manifest.pinned = true;
        manifest.pinned_at = Some(now());
        let path = self
            .root
            .join(&backup.game_id)
            .join(&backup.id)
            .join("manifest.json");
        let temporary = path.with_extension("json.tmp");
        // A temporary file a crash left is overwritten, never followed if it is a link.
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temporary)?;
        file.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
        file.sync_all()?;
        fs::rename(&temporary, &path)?;
        backup.pinned = true;
        backup.pinned_at = manifest.pinned_at;
        Ok(backup)
    }
    fn manifest(&self, game_id: &str, id: &str) -> Result<Manifest> {
        valid_name(game_id)?;
        valid_name(id)?;
        let path = self.root.join(game_id).join(id).join("manifest.json");
        let meta = fs::symlink_metadata(&path)?;
        ensure!(
            meta.is_file() && meta.len() <= MANIFEST_LIMIT,
            "Save backup manifest is invalid"
        );
        serde_json::from_slice(&fs::read(&path)?).context("Save backup manifest is invalid")
    }
    /// A game's backups, newest first. A folder without a readable manifest is left alone
    /// and logged: it never hides the others or stops a new backup.
    pub fn list(&self, game_id: &str) -> Result<Vec<BackupRef>> {
        valid_name(game_id)?;
        let mut result = vec![];
        let entries = match fs::read_dir(self.root.join(game_id)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(result),
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            let name = entry?.file_name();
            // `w-` folders are whole-prefix backups that mygs-runners' tool moves own.
            let Some(id) = name
                .to_str()
                .filter(|n| !n.starts_with('.') && !n.starts_with("w-"))
            else {
                continue;
            };
            let manifest = match self.manifest(game_id, id) {
                Ok(manifest) => manifest,
                Err(error) => {
                    mygs_library::log::line(
                        "progress",
                        &format!("save backup {id} of {game_id} skipped: {error:#}"),
                    );
                    continue;
                }
            };
            result.push(BackupRef {
                game_id: game_id.into(),
                id: id.into(),
                content_hash: manifest.content_hash,
                bytes: manifest.bytes,
                created: manifest.created,
                pinned: manifest.pinned,
                pinned_at: manifest.pinned_at,
                partial: manifest.partial,
                archive: manifest.source["path"]
                    .as_str()
                    .is_some_and(|path| is_archive(Path::new(path))),
            });
        }
        result.sort_by(|a, b| (b.created, &b.id).cmp(&(a.created, &a.id)));
        Ok(result)
    }
    fn games(&self) -> Result<Vec<String>> {
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(error) => return Err(error.into()),
        };
        let mut games = vec![];
        for entry in entries {
            let entry = entry?;
            if let Some(name) = entry.file_name().to_str().filter(|n| !n.starts_with('.'))
                && entry.file_type()?.is_dir()
            {
                games.push(name.to_owned());
            }
        }
        games.sort();
        Ok(games)
    }
    fn remove(&self, backup: &BackupRef) -> Result<()> {
        valid_name(&backup.game_id)?;
        valid_name(&backup.id)?;
        let directory = self.root.join(&backup.game_id);
        // Out of the list first: an interrupted removal never leaves half a backup there.
        let gone = directory.join(format!(".stage-{}", backup.id));
        fs::rename(directory.join(&backup.id), &gone)?;
        fs::remove_dir_all(gone)?;
        Ok(())
    }
    /// Newest `keep` per game within the per-game bytes, then the oldest go until the total
    /// fits. Session-end backups keep their own newest `SESSION_END_KEEP` and remove only
    /// older SessionEnd backups. The backup just made is never removed, nor the one
    /// `restoring`: until its files are in place it may be their only copy.
    fn prune(&self, kept: &BackupRef, restoring: Option<&str>) -> Result<()> {
        let spared = |backup: &BackupRef| backup == kept || restoring == Some(backup.id.as_str());
        let mut total = 0u64;
        let mut remaining = vec![];
        for game in self.games()? {
            let mut bytes = 0u64;
            let (session_end, normal): (Vec<_>, Vec<_>) =
                self.list(&game)?.into_iter().partition(|backup| {
                    // One pinned since goes only when its pin expires, below.
                    !backup.pinned
                        && matches!(self.reason(&game, &backup.id), Ok(BackupReason::SessionEnd))
                });
            for (index, backup) in session_end.into_iter().enumerate() {
                if index >= SESSION_END_KEEP && !spared(&backup) {
                    self.remove(&backup)?;
                }
            }
            // A partial backup pinned since (the same content kept as a losing side) is
            // pinned: it goes only when its pin expires.
            let (partial, others): (Vec<_>, Vec<_>) =
                normal.into_iter().partition(|b| b.partial && !b.pinned);
            for backup in partial.into_iter().skip(PARTIAL_KEEP) {
                if !spared(&backup) {
                    self.remove(&backup)?;
                }
            }
            let (pinned, counted): (Vec<_>, Vec<_>) = others.into_iter().partition(|b| b.pinned);
            // Pinned backups never count against the limits; they go only when expired.
            for backup in pinned {
                let since = backup.pinned_at.unwrap_or(backup.created);
                if now().saturating_sub(since) > PINNED_DAYS * 24 * 3600 && !spared(&backup) {
                    self.remove(&backup)?;
                    mygs_library::log::line(
                        "progress",
                        &format!(
                            "pinned save backup {} of {} removed after {PINNED_DAYS} days",
                            backup.id, backup.game_id
                        ),
                    );
                }
            }
            for (index, backup) in counted.into_iter().enumerate() {
                let fits = index < self.limits.keep
                    && bytes.saturating_add(backup.bytes) <= self.limits.per_game;
                if !spared(&backup) && !fits {
                    self.remove(&backup)?;
                } else {
                    bytes += backup.bytes;
                    remaining.push(backup);
                }
            }
            total += bytes;
        }
        remaining.sort_by(|a, b| (a.created, &a.id).cmp(&(b.created, &b.id)));
        for backup in remaining {
            if total <= self.limits.total {
                break;
            }
            if !spared(&backup) {
                total -= backup.bytes;
                self.remove(&backup)?;
            }
        }
        Ok(())
    }
    /// Why a backup was made.
    pub fn reason(&self, game_id: &str, id: &str) -> Result<BackupReason> {
        Ok(self.manifest(game_id, id)?.reason)
    }
    /// Puts a backup's files back where it was taken, after backing up the files it replaces
    /// (the returned backup). Files the backup does not hold stay. The backup is staged and
    /// verified first, so a failure leaves the saves as they were.
    pub fn restore(
        &self,
        game_id: &str,
        id: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<BackupRef>> {
        let manifest = self.manifest(game_id, id)?;
        let target = manifest.source["path"]
            .as_str()
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .context("This backup has no save location")?;
        ensure!(
            !is_archive(&target),
            "This Cloud archive copy can only be restored by hand"
        );
        let entries: Vec<(&Path, Option<&FileEntry>)> = manifest
            .files
            .iter()
            .map(|f| (f.path.as_path(), Some(f)))
            .chain(manifest.links.iter().map(|l| (l.path.as_path(), None)))
            .collect();
        ensure!(
            entries.iter().all(|(path, _)| path
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))),
            "Save backup manifest is invalid"
        );
        let backup = BackupRef {
            game_id: game_id.into(),
            id: id.into(),
            content_hash: manifest.content_hash.clone(),
            bytes: manifest.bytes,
            created: manifest.created,
            pinned: manifest.pinned,
            pinned_at: manifest.pinned_at,
            partial: manifest.partial,
            archive: false,
        };
        // Beside the saves. Several save folders can share only a wide parent (the home
        // folder, even `/`) whose own parent nobody may write: then inside it, or here.
        let name = format!(".mygs-restore-{}", uuid::Uuid::new_v4().simple());
        let own = self.root.join(game_id);
        let places = [target.parent(), Some(target.as_path()), Some(own.as_path())];
        // The caller holds host admission, so no other restore is running.
        for place in places.into_iter().flatten() {
            clear_leftovers(place, is_restore_stage);
        }
        let stage = places
            .into_iter()
            .flatten()
            .map(|place| place.join(&name))
            .find(|stage| fs::create_dir_all(stage).is_ok())
            .context("Restore destination unavailable")?;
        let result = (|| -> Result<Option<BackupRef>> {
            self.restore_into(&backup, &stage, cancelled)?;
            // Only what the restore replaces, never the rest of a wide parent.
            let paths: Vec<PathBuf> = entries.iter().map(|(path, _)| path.to_path_buf()).collect();
            let mut current = scan_selected(&target, &paths)?;
            for path in paths {
                if let Ok(link) = fs::read_link(target.join(&path)) {
                    current.links.push(LinkEntry { path, target: link });
                }
            }
            current.links.sort_by(|a, b| a.path.cmp(&b.path));
            let replaced = if current.files.is_empty() && current.links.is_empty() {
                None
            } else {
                Some(self.store_as(
                    game_id,
                    BackupReason::BeforeRestore,
                    (&target, &target),
                    current,
                    cancelled,
                    false,
                    false,
                    Some(id),
                )?)
            };
            for (path, file) in &entries {
                let (from, to) = (stage.join(path), target.join(path));
                fs::create_dir_all(to.parent().context("Invalid save path")?)?;
                if fs::symlink_metadata(&to).is_ok_and(|m| m.file_type().is_symlink()) {
                    fs::remove_file(&to)?;
                }
                match (fs::rename(&from, &to), file) {
                    (Ok(()), _) => {}
                    // These saves lie on another file system than the stage.
                    (Err(error), Some(file)) if error.raw_os_error() == Some(libc::EXDEV) => {
                        copy_file(&from, &to, file, Replace::Always)?;
                    }
                    (Err(error), None) if error.raw_os_error() == Some(libc::EXDEV) => {
                        let link = fs::read_link(&from)?;
                        // Unlike a rename, a new link replaces nothing. What is there was
                        // backed up above.
                        if fs::symlink_metadata(&to).is_ok_and(|m| !m.is_dir()) {
                            fs::remove_file(&to)?;
                        }
                        std::os::unix::fs::symlink(link, &to)?;
                    }
                    (Err(error), _) => return Err(error.into()),
                }
            }
            Ok(replaced)
        })();
        let _ = fs::remove_dir_all(&stage);
        result
    }
    /// Copies a backup into an absent or empty directory, verified, published by rename.
    pub fn restore_into(
        &self,
        backup: &BackupRef,
        empty_destination: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let manifest = self.manifest(&backup.game_id, &backup.id)?;
        ensure!(
            manifest.content_hash == backup.content_hash,
            "Save backup changed"
        );
        match fs::symlink_metadata(empty_destination) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
            Ok(meta) => ensure!(
                meta.is_dir()
                    && !meta.file_type().is_symlink()
                    && fs::read_dir(empty_destination)?.next().is_none(),
                "Restoring needs an empty destination; existing progress was kept"
            ),
        }
        let parent = empty_destination
            .parent()
            .context("Restore destination unavailable")?;
        fs::create_dir_all(parent)?;
        let stage = parent.join(format!(".mygs-restore-{}", uuid::Uuid::new_v4().simple()));
        let tree = Tree {
            files: manifest.files,
            links: manifest.links,
        };
        let source = self
            .root
            .join(&backup.game_id)
            .join(&backup.id)
            .join("files");
        let result = copy_tree(&source, &tree, &stage, cancelled).and_then(|()| {
            ensure!(
                scan(&stage, &[], cancelled)?.content_hash() == tree.content_hash(),
                "Restored saves do not match the backup"
            );
            if empty_destination.exists() {
                fs::remove_dir(empty_destination)?;
            }
            fs::rename(&stage, empty_destination)?;
            Ok(())
        });
        if result.is_err() {
            let _ = fs::remove_dir_all(&stage);
        }
        result
    }
}

/// Everything a progress operation reads or writes, passed in explicitly.
pub struct Context {
    pub progress: Store,
    pub backups: Backups,
    /// `~/.config/mygs`: `compatibility-games.json` and the environment registry.
    pub compatibility: PathBuf,
    pub environments: mygs_runners::EnvironmentStore,
    /// `~/.config/mygs/steam/cloud-journal`.
    pub cloud_journal: PathBuf,
    pub real: HomeRoots,
}
// ---- Control kinds ----

fn game_id_of(request: &Map<String, Value>) -> Result<String> {
    let id = request
        .get("gameId")
        .and_then(Value::as_str)
        .context("gameId is required")?;
    ensure!(
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
        "Invalid gameId"
    );
    Ok(id.into())
}
/// `progress.get`, `progress.backups.list`, `progress.backups.restore`. No paths leave the host. The caller refuses a restore while a
/// game runs.
pub fn handle(context: &Context, kind: &str, request: &Map<String, Value>) -> Result<Value> {
    match kind {
        "progress.get" => {
            let game_id = game_id_of(request)?;
            let record = context.progress.get(&game_id, OWNER)?;
            let backups = context.backups.list(&game_id)?;
            let backups = backups.iter().filter(|b| !b.archive).count();
            Ok(match record {
                None => json!({"ok": true, "location": null, "backups": backups}),
                Some(record) => json!({
                    "ok": true,
                    "location": record.location.kind(),
                    // The store whose own prefix holds the progress, for its name.
                    "store": match &record.location {
                        Location::StorePrefix { store, .. } => Some(store.as_str()),
                        _ => None,
                    },
                    "established": record.established,
                    "backups": backups,
                }),
            })
        }
        "progress.backups.list" => {
            let game_id = game_id_of(request)?;
            let backups = context
                .backups
                .list(&game_id)?
                .into_iter()
                .filter(|b| !b.archive)
                .map(|b| {
                    let reason = context.backups.reason(&game_id, &b.id)?;
                    Ok(json!({"id": b.id, "reason": reason, "created": b.created, "bytes": b.bytes}))
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(json!({"ok": true, "backups": backups}))
        }
        "progress.backups.restore" => {
            let game_id = game_id_of(request)?;
            let id = request
                .get("backupId")
                .and_then(Value::as_str)
                .context("Choose a backup")?;
            let replaced = context.backups.restore(&game_id, id, &|| false)?;
            mygs_library::log::line(
                "progress",
                &format!("MyGS progress: restored backup {id} of {game_id}"),
            );
            Ok(json!({"ok": true, "replaced": replaced.map(|b| b.id)}))
        }
        _ => bail!("unknown-request"),
    }
}

/// The host user's real HOME and XDG roots.
pub fn real_roots() -> Result<HomeRoots> {
    mygs_store_steam::native_saves::NativeRoots::current()
        .map(mygs_store_steam::native_saves::NativeRoots::into_progress)
}
// ---- Standalone play in Steam's prefix ----

fn version_text(bytes: &str) -> Option<String> {
    let version = bytes.trim().trim_matches('"');
    (!version.is_empty() && version.len() <= 64 && !version.chars().any(char::is_control))
        .then(|| version.to_owned())
}
/// The version a Proton script writes into a prefix it prepares (`CURRENT_PREFIX_VERSION`);
/// Proton upgrades a prefix whose `version` file differs.
pub fn proton_prefix_version(tool: &Path) -> Option<String> {
    let bytes = mygs_library::read_limited(tool)?;
    String::from_utf8_lossy(&bytes)
        .lines()
        .find_map(|line| line.trim().strip_prefix("CURRENT_PREFIX_VERSION="))
        .and_then(version_text)
}
fn prefix_version(prefix: &Path) -> Option<String> {
    version_text(&String::from_utf8_lossy(&mygs_library::read_limited(
        &prefix.join("version"),
    )?))
}
// The progress migration and the standalone backup know Steam's own prefix by the
// Steam store id until launch convergence.
/// Steam's own prefix of a game as a progress location.
pub fn steam_prefix_location(prefix: PathBuf) -> Location {
    Location::StorePrefix {
        store: crate::resolver::STEAM_SOURCE.into(),
        prefix,
    }
}

/// The backup a standalone launch in Steam's prefix makes first: one `first_standalone`,
/// later a `proton_change` whenever Steam's tool would upgrade the prefix.
pub fn steam_prefix_backup(
    record: Option<&mygs_library::progress::Record>,
    prefix: &Path,
    tool: &Path,
) -> Option<BackupReason> {
    if record.is_none_or(|record| record.first_standalone_backup.is_none()) {
        return Some(BackupReason::FirstStandalone);
    }
    match (prefix_version(prefix), proton_prefix_version(tool)) {
        (Some(prefix), Some(tool)) if prefix != tool => Some(BackupReason::ProtonChange),
        _ => None,
    }
}
/// Records Steam's prefix as the game's progress location and makes the backup it needs.
pub fn before_standalone_in_steam_prefix(
    store: &Store,
    backups: &Backups,
    game_id: &str,
    game: &str,
    prefix: &Path,
    tool: &Path,
) -> Result<Option<BackupRef>> {
    let location = steam_prefix_location(prefix.to_path_buf());
    let record = store.establish(
        game_id,
        game,
        OWNER,
        location.clone(),
        Established::FirstLaunch,
    )?;
    ensure!(
        record.location == location,
        "This game's progress is recorded elsewhere; refresh the library"
    );
    let Some(reason) = steam_prefix_backup(Some(&record), prefix, tool) else {
        return Ok(None);
    };
    let backup = backups.create(game_id, reason, &user_data_subtree(prefix), &|| false)?;
    store.annotate(
        game_id,
        OWNER,
        (reason == BackupReason::FirstStandalone).then(|| backup.id.clone()),
        proton_prefix_version(tool),
    )?;
    mygs_library::log::line(
        "progress",
        &format!("MyGS progress: backed up Steam's prefix before standalone play ({reason:?})"),
    );
    Ok(Some(backup))
}

#[cfg(test)]
#[path = "progress_tests.rs"]
mod tests;
