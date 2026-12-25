//! What an uninstall may take out of a game's folder: only the store's own files, unchanged.
//! Everything else (a save, a changed config, a mod) is the player's and stays, and so does
//! anything not proven either way. The three stores that remove files themselves share this.
use crate::{ErrorCategory, StopSignal, StoreError, StoreResult, codes};
use mygs_library::sweep::{Stop, Swept};
use serde::{Deserialize, Serialize};
use sha1::Digest;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CString, OsStr};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
use std::path::Path;

/// A checksum as a store lists it, hex in any case.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sum {
    Md5(String),
    Sha1(String),
    Sha256(String),
    Crc32(u32),
}

impl Sum {
    pub fn is_of(&self, bytes: &[u8]) -> bool {
        let mut hasher = Hasher::of(self);
        hasher.update(bytes);
        hasher.is(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Piece {
    pub size: u64,
    pub sum: Sum,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Content {
    /// The file's consecutive pieces; none is an empty file.
    File(Vec<Piece>),
    /// A link with exactly this target.
    Link(String),
}

/// One entry of a store's file list. A path may be listed more than once (two depots, or two
/// builds around an update): a file that matches any of them is the store's.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct StoreFile {
    /// Relative to the game's folder, with `/`.
    pub path: String,
    pub content: Content,
}

impl StoreFile {
    pub fn whole(path: impl Into<String>, size: u64, sum: Sum) -> Self {
        let pieces = if size == 0 {
            vec![]
        } else {
            vec![Piece { size, sum }]
        };
        Self {
            path: path.into(),
            content: Content::File(pieces),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Removed {
    pub removed: u64,
    /// Listed files that were gone already.
    pub missing: u64,
    /// Files and links still in the folder at the end; not counted when stopped.
    pub kept: u64,
    pub stopped: bool,
}

impl Removed {
    /// The job's finished message, as Epic words it when files stay.
    pub fn message(&self) -> String {
        if self.kept == 0 {
            return "Completed".into();
        }
        format!(
            "Removed {} original files; kept modified files, untracked files and Windows environments",
            self.removed
        )
    }
}

fn storage(cause: io::Error) -> StoreError {
    StoreError::new(
        ErrorCategory::Storage,
        codes::STORAGE,
        "The game's files could not be removed",
    )
    .with_detail(cause.to_string())
}

fn integrity(message: &str) -> StoreError {
    StoreError::new(ErrorCategory::Integrity, codes::INTEGRITY, message)
}

/// Removes the listed files that are still the store's, then every folder left empty, and the
/// game's folder when nothing is left in it. The whole list is checked before the first file
/// goes. No link is followed. Stopped or interrupted, the next call goes on from what is left.
///
/// `begin` runs before the first file goes; the store records there that this uninstall began
/// and passes it as `begun` to later calls, also after a restart. Without it, listed files that
/// are there but all differ mean a wrong list: nothing is removed and it is an error.
pub fn remove_own_files(
    root: &Path,
    files: &[StoreFile],
    begun: bool,
    begin: &mut dyn FnMut() -> StoreResult<()>,
    stop: &dyn StopSignal,
) -> StoreResult<Removed> {
    remove_with_hook(root, files, begun, begin, stop, &mut |_| Ok(()))
}

/// Removes the folders left empty, the game's own too, and counts the files that are left.
pub fn remove_empty_folders(root: &Path) -> StoreResult<u64> {
    let folder = match open_root(root) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        folder => folder.map_err(storage)?,
    };
    let kept = prune(&folder).map_err(storage)?;
    // Refused by the system unless it is empty.
    let _ = std::fs::remove_dir(root);
    Ok(kept)
}

/// Where `remove_one` is with a file.
enum Step {
    /// About to read it.
    Read,
    /// Checked, about to be removed.
    Remove,
}

/// `hook` runs at each step, for the tests.
fn remove_with_hook(
    root: &Path,
    files: &[StoreFile],
    begun: bool,
    begin: &mut dyn FnMut() -> StoreResult<()>,
    stop: &dyn StopSignal,
    hook: &mut dyn FnMut(Step) -> io::Result<()>,
) -> StoreResult<Removed> {
    let mut listed: BTreeMap<Vec<&str>, Vec<&Content>> = BTreeMap::new();
    for file in files {
        let parts = parts(&file.path).ok_or_else(|| {
            integrity("The store's file list is damaged")
                .with_detail("a path leaves the game's folder")
        })?;
        listed.entry(parts).or_default().push(&file.content);
    }
    let mut out = Removed::default();
    let folder = match open_root(root) {
        Ok(folder) => folder,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            out.missing = listed.len() as u64;
            return Ok(out);
        }
        Err(e) if link_or_other(&e) => {
            return Err(StoreError::new(
                ErrorCategory::Conflict,
                codes::INSTALLATION_CHANGED,
                "The game's folder is a link or not a folder",
            ));
        }
        Err(e) => return Err(storage(e)),
    };
    let (mut begun, mut differ) = (begun, false);
    let mut at = |step: Step| {
        if matches!(step, Step::Remove) && !std::mem::replace(&mut begun, true) {
            begin().map_err(|e| io::Error::other(format!("{} {}", e.message, e.detail)))?;
        }
        hook(step)
    };
    for (parts, contents) in &listed {
        match remove_one(&folder, parts, contents, stop, &mut at).map_err(storage)? {
            Outcome::Removed => out.removed += 1,
            Outcome::Missing => out.missing += 1,
            Outcome::Kept => differ = true,
            // One bad file is not proven and stays; a drive that went away ends the removal.
            Outcome::Unreadable(e) => {
                if !still_there(root, &folder) {
                    return Err(storage(e));
                }
                mygs_library::log::line("uninstall", &format!("a listed file is unreadable: {e}"));
                differ = true;
            }
            Outcome::Stopped => {
                out.stopped = true;
                return Ok(out);
            }
        }
    }
    // Never "uninstalled" with the whole game still there.
    if differ && !begun {
        return Err(integrity("The game's files do not match its store's list"));
    }
    out.kept = remove_empty_folders(root)?;
    Ok(out)
}

/// The path's names, or `None` when it could leave the folder.
fn parts(path: &str) -> Option<Vec<&str>> {
    if path.starts_with('/') || path.contains('\0') {
        return None;
    }
    let parts: Vec<_> = path
        .split('/')
        .filter(|part| !matches!(*part, "" | "."))
        .collect();
    (!parts.is_empty() && !parts.contains(&"..")).then_some(parts)
}

enum Outcome {
    Removed,
    Missing,
    Kept,
    Unreadable(io::Error),
    Stopped,
}

/// The errors of a bad sector or a damaged file, not of a shortage that passes.
fn unreadable(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::EIO | libc::EUCLEAN | libc::EBADMSG | libc::ENODATA)
    )
}

/// Whether `folder` is still the one at `root` and its drive answers, not just the cache.
fn still_there(root: &Path, folder: &File) -> bool {
    let same = || {
        let now = open_root(root)?;
        match now.sync_all() {
            // This file system has no such call.
            Err(e) if e.kind() == io::ErrorKind::InvalidInput => {}
            synced => synced?,
        }
        let (now, own) = (stat_open(&now)?, stat_open(folder)?);
        io::Result::Ok((now.st_dev, now.st_ino) == (own.st_dev, own.st_ino))
    };
    same().unwrap_or(false)
}

fn remove_one(
    root: &File,
    parts: &[&str],
    contents: &[&Content],
    stop: &dyn StopSignal,
    at: &mut dyn FnMut(Step) -> io::Result<()>,
) -> io::Result<Outcome> {
    if stop.stopped() {
        return Ok(Outcome::Stopped);
    }
    let (last, parents) = parts.split_last().expect("a checked path has a name");
    let mut folder = root.try_clone()?;
    for parent in parents {
        let Some(name) = resolve(&folder, parent)? else {
            return Ok(Outcome::Missing);
        };
        folder = match open_folder(&folder, &name) {
            Ok(next) => next,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Outcome::Missing),
            Err(e) if link_or_other(&e) || e.kind() == io::ErrorKind::PermissionDenied => {
                return Ok(Outcome::Kept);
            }
            Err(e) => return Err(e),
        };
    }
    // The name a file has between its check and its removal. One left by an interrupted run
    // gets its own name back first and is checked again like any other.
    let aside = cstring(OsStr::new(&format!(
        ".mygs-uninstall-{}",
        &mygs_library::sha256_hex(&last.to_lowercase())[..32]
    )))?;
    if stat(&folder, &aside)?.is_some() && resolve(&folder, last)?.is_none() {
        rename_new(&folder, &aside, &cstring(OsStr::new(last))?)?;
    }
    let Some(name) = resolve(&folder, last)? else {
        return Ok(Outcome::Missing);
    };
    let Some(before) = stat(&folder, &name)? else {
        return Ok(Outcome::Missing);
    };
    let is_link = before.st_mode & libc::S_IFMT == libc::S_IFLNK;
    let mut open = None;
    if is_link {
        if !own_link(&folder, &name, contents)? {
            return Ok(Outcome::Kept);
        }
    } else {
        // A second hard link means someone else counts on the file.
        if before.st_mode & libc::S_IFMT != libc::S_IFREG || before.st_nlink != 1 {
            return Ok(Outcome::Kept);
        }
        let mut file = match open_file(&folder, &name) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Outcome::Missing),
            Err(e) if link_or_other(&e) || e.kind() == io::ErrorKind::PermissionDenied => {
                return Ok(Outcome::Kept);
            }
            Err(e) if unreadable(&e) => return Ok(Outcome::Unreadable(e)),
            Err(e) => return Err(e),
        };
        let mut matches = false;
        for content in contents {
            if let Content::File(pieces) = content {
                match at(Step::Read).and_then(|()| holds(&mut file, pieces, stop)) {
                    Err(e) if unreadable(&e) => return Ok(Outcome::Unreadable(e)),
                    Err(e) => return Err(e),
                    Ok(None) => return Ok(Outcome::Stopped),
                    Ok(Some(true)) => {
                        matches = true;
                        break;
                    }
                    Ok(Some(false)) => {}
                }
            }
        }
        if !matches {
            return Ok(Outcome::Kept);
        }
        open = Some(file);
    }
    at(Step::Remove)?;
    match rename_new(&folder, &name, &aside) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Outcome::Missing),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(Outcome::Kept),
        renamed => renamed?,
    }
    // What was moved aside must be exactly what was checked.
    let same = match (stat(&folder, &aside)?, &open) {
        (Some(now), Some(file)) => {
            signature(&now) == signature(&before)
                && signature(&stat_open(file)?) == signature(&before)
        }
        (Some(now), None) => {
            signature(&now) == signature(&before) && own_link(&folder, &aside, contents)?
        }
        (None, _) => return Ok(Outcome::Missing),
    };
    if !same {
        // With a newer file under its name already, both stay.
        let _ = rename_new(&folder, &aside, &name);
        return Ok(Outcome::Kept);
    }
    // SAFETY: an open folder and a valid name; the call removes a name, never a folder.
    check(unsafe { libc::unlinkat(folder.as_raw_fd(), aside.as_ptr(), 0) })?;
    Ok(Outcome::Removed)
}

fn own_link(folder: &File, name: &CString, contents: &[&Content]) -> io::Result<bool> {
    let target = std::fs::read_link(through(folder).join(OsStr::from_bytes(name.as_bytes())))?;
    Ok(contents
        .iter()
        .any(|content| matches!(content, Content::Link(own) if Path::new(own) == target)))
}

/// Whether the file is these pieces and nothing more; `None` when stopped.
fn holds(file: &mut File, pieces: &[Piece], stop: &dyn StopSignal) -> io::Result<Option<bool>> {
    let size = pieces
        .iter()
        .try_fold(0u64, |total, piece| total.checked_add(piece.size));
    if size != Some(file.metadata()?.len()) {
        return Ok(Some(false));
    }
    file.rewind()?;
    let mut buffer = vec![0; 1024 * 1024];
    for piece in pieces {
        let mut hasher = Hasher::of(&piece.sum);
        let mut left = piece.size;
        while left > 0 {
            if stop.stopped() {
                return Ok(None);
            }
            let want = left.min(buffer.len() as u64) as usize;
            let read = file.read(&mut buffer[..want])?;
            if read == 0 {
                return Ok(Some(false));
            }
            hasher.update(&buffer[..read]);
            left -= read as u64;
        }
        if !hasher.is(&piece.sum) {
            return Ok(Some(false));
        }
    }
    Ok(Some(true))
}

enum Hasher {
    Md5(md5::Md5),
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    Crc32(crc32fast::Hasher),
}

impl Hasher {
    fn of(sum: &Sum) -> Self {
        match sum {
            Sum::Md5(_) => Self::Md5(Default::default()),
            Sum::Sha1(_) => Self::Sha1(Default::default()),
            Sum::Sha256(_) => Self::Sha256(Default::default()),
            Sum::Crc32(_) => Self::Crc32(Default::default()),
        }
    }
    fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Md5(h) => h.update(bytes),
            Self::Sha1(h) => h.update(bytes),
            Self::Sha256(h) => h.update(bytes),
            Self::Crc32(h) => h.update(bytes),
        }
    }
    fn is(self, sum: &Sum) -> bool {
        let (hex, own) = match (self, sum) {
            (Self::Md5(h), Sum::Md5(own)) => (format!("{:x}", h.finalize()), own),
            (Self::Sha1(h), Sum::Sha1(own)) => (format!("{:x}", h.finalize()), own),
            (Self::Sha256(h), Sum::Sha256(own)) => (format!("{:x}", h.finalize()), own),
            (Self::Crc32(h), Sum::Crc32(own)) => return h.finalize() == *own,
            _ => return false,
        };
        hex.eq_ignore_ascii_case(own)
    }
}

/// Removes every folder below `folder` that is empty, and counts the files that are left.
fn prune(folder: &File) -> io::Result<u64> {
    let mut files = 0;
    for entry in std::fs::read_dir(through(folder))? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            files += 1;
            continue;
        }
        let name = cstring(&entry.file_name())?;
        // A folder that cannot be read counts as something that stays.
        let below = open_folder(folder, &name).and_then(|child| prune(&child));
        files += below.unwrap_or(1);
        // SAFETY: an open folder and a valid name; the system refuses a folder that is not empty.
        unsafe { libc::unlinkat(folder.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) };
    }
    Ok(files)
}

/// What tells one folder from another at the same path (a drive that is mounted again, a
/// folder put back from elsewhere): its inode number and when it was made. A rename keeps both.
/// `None` for anything but a folder, and on a file system that keeps no creation time: a new
/// folder there may get the number of a removed one.
pub fn folder_identity(folder: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(folder).ok()?;
    let made = meta
        .created()
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|at| at.as_nanos());
    meta.is_dir().then(|| identity(meta.ino(), made)).flatten()
}

fn identity(inode: u64, made: Option<u128>) -> Option<String> {
    let made = made.filter(|made| *made > 0)?;
    Some(format!("{inode} made {made}"))
}

/// Makes the folder a download goes into, and answers the marker to save before the first
/// file: `path`, the folder's `identity` (null when it has none: a cancel then leaves it), and in
/// `kept` what was there already. Without `kept` the folder and all in it are the download's.
/// An empty folder is made anew, so a marker another store left for it no longer matches; one
/// that cannot go (a mount point) was there.
pub fn mark_folder(folder: &Path) -> StoreResult<serde_json::Value> {
    if let Some(parent) = folder.parent() {
        std::fs::create_dir_all(parent).map_err(storage)?;
    }
    let _ = std::fs::remove_dir(folder);
    let made = match std::fs::create_dir(folder) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
        made => made.map(|()| true).map_err(storage)?,
    };
    if !std::fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir()) {
        return Err(storage(io::Error::other(
            "the download's folder is not a folder",
        )));
    }
    let mut marker = serde_json::json!({"path": folder, "identity": folder_identity(folder)});
    // Asked only now: a drive may have been mounted here just before.
    if !made || !is_empty_folder(folder) {
        marker["kept"] = serde_json::json!(already_there(folder)?);
    }
    Ok(marker)
}

/// Whether `folder` is still the very folder `marker` was made for. Only then may a cancel or a
/// cleanup remove anything in it. Never for a marker without an identity.
pub fn is_marked(marker: &serde_json::Value, folder: &Path) -> bool {
    marker["identity"]
        .as_str()
        .is_some_and(|own| folder_identity(folder).as_deref() == Some(own))
}

/// Whether `folder` was made at the time in `identity`. Enough to fill it again, where nothing
/// goes: exFAT numbers its folders anew with each mount. Never enough to remove anything.
pub fn made_at(identity: &str, folder: &Path) -> bool {
    let time = |identity: &str| Some(identity.split_once(" made ")?.1.to_owned());
    let made = time(identity);
    made.is_some() && made == folder_identity(folder).as_deref().and_then(time)
}

/// After a download run that ended early: whether it brought no file, so that its marker must
/// go and claim nothing. The empty folders it made are removed here, its own folder too. Not
/// so when the folder is missing or another one: the download's may be on a drive that is away.
pub fn brought_nothing(marker: &serde_json::Value, folder: &Path) -> bool {
    let marked = is_marked(marker, folder);
    if !folder.is_dir() || !marked && !marker["identity"].is_null() {
        return false;
    }
    let kept = serde_json::from_value::<Option<BTreeSet<String>>>(marker["kept"].clone());
    let (Ok(kept), Ok(now)) = (kept, already_there(folder)) else {
        return false;
    };
    let new = kept.is_none();
    let added: Vec<_> = now
        .difference(&kept.unwrap_or_default())
        .map(|path| folder.join(path))
        .collect();
    if !added
        .iter()
        .all(|path| std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()))
    {
        return false;
    }
    if marked {
        // Children come after their parent; the system refuses a folder that is not empty.
        for path in added.iter().rev() {
            let _ = std::fs::remove_dir(path);
        }
        if new {
            let _ = std::fs::remove_dir(folder);
        }
    }
    true
}

/// A folder with nothing in it, such as one a download made just before it was cut short.
pub fn is_empty_folder(folder: &Path) -> bool {
    std::fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir())
        && std::fs::read_dir(folder).is_ok_and(|mut entries| entries.next().is_none())
}

/// What a folder holds before a download goes into it: the relative path of every file, link
/// and folder. None when there is no folder yet.
fn already_there(root: &Path) -> StoreResult<BTreeSet<String>> {
    fn walk(folder: &File, prefix: &str, out: &mut BTreeSet<String>) -> io::Result<()> {
        for entry in std::fs::read_dir(through(folder))? {
            let entry = entry?;
            // `remove_added` keeps a name that is not text without being told.
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let path = format!("{prefix}{name}");
            if entry.file_type()?.is_dir() {
                let child = open_folder(folder, &cstring(OsStr::new(&name))?)?;
                walk(&child, &format!("{path}/"), out)?;
            }
            out.insert(path);
        }
        Ok(())
    }
    let mut out = BTreeSet::new();
    match open_root(root) {
        Ok(folder) => walk(&folder, "", &mut out).map_err(storage)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(storage(e)),
    }
    Ok(out)
}

/// Takes a cancelled download out of a folder that held files before it: everything goes but
/// the paths `already_there` found.
pub fn remove_added(root: &Path, kept: &BTreeSet<String>, stop: &dyn Stop) -> StoreResult<Swept> {
    fn walk(
        folder: &File,
        prefix: &str,
        kept: &BTreeSet<String>,
        stop: &dyn Stop,
        out: &mut Swept,
    ) -> io::Result<()> {
        for entry in std::fs::read_dir(through(folder))? {
            if stop.stop() {
                out.stopped = true;
                return Ok(());
            }
            let entry = entry?;
            let Ok(text) = entry.file_name().into_string() else {
                continue;
            };
            let path = format!("{prefix}{text}");
            let name = cstring(OsStr::new(&text))?;
            let folder_entry = entry.file_type()?.is_dir();
            let bytes = entry.metadata().map_or(0, |meta| meta.len());
            if folder_entry {
                let child = open_folder(folder, &name)?;
                walk(&child, &format!("{path}/"), kept, stop, out)?;
                if out.stopped {
                    return Ok(());
                }
            }
            if kept.contains(&path) {
                continue;
            }
            let flags = if folder_entry { libc::AT_REMOVEDIR } else { 0 };
            // SAFETY: an open folder and a valid name.
            match check(unsafe { libc::unlinkat(folder.as_raw_fd(), name.as_ptr(), flags) }) {
                Ok(()) => {
                    out.removed += 1;
                    out.bytes += if folder_entry { 0 } else { bytes };
                }
                // It still holds something that stays.
                Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => {}
                Err(_) => out.failed += 1,
            }
        }
        Ok(())
    }
    let mut out = Swept::default();
    match open_root(root) {
        Ok(folder) => walk(&folder, "", kept, stop, &mut out).map_err(storage)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(storage(e)),
    }
    Ok(out)
}

/// The name in `folder`: `wanted` itself, else the only one that differs just in letter case
/// (a store may list `Data/a` and `data/b` for one folder).
fn resolve(folder: &File, wanted: &str) -> io::Result<Option<CString>> {
    let exact = cstring(OsStr::new(wanted))?;
    if stat(folder, &exact)?.is_some() {
        return Ok(Some(exact));
    }
    let folded = wanted.to_lowercase();
    let mut found = None;
    for entry in std::fs::read_dir(through(folder))? {
        let name = entry?.file_name();
        if name
            .to_str()
            .is_some_and(|name| name.to_lowercase() == folded)
        {
            if found.is_some() {
                return Ok(None);
            }
            found = Some(cstring(&name)?);
        }
    }
    Ok(found)
}

/// The open folder as a path, so nothing is looked up by name again above it.
fn through(folder: &File) -> std::path::PathBuf {
    format!("/proc/self/fd/{}", folder.as_raw_fd()).into()
}

fn cstring(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn check(result: libc::c_int) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn link_or_other(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR))
}

fn open_root(root: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(root)
}

fn open_at(folder: &File, name: &CString, flags: libc::c_int) -> io::Result<File> {
    let flags = flags | libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: an open folder and a valid name; a descriptor it returns is ours alone.
    let fd = unsafe { libc::openat(folder.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn open_folder(folder: &File, name: &CString) -> io::Result<File> {
    open_at(folder, name, libc::O_DIRECTORY)
}

fn open_file(folder: &File, name: &CString) -> io::Result<File> {
    open_at(folder, name, libc::O_NONBLOCK)
}

fn stat(folder: &File, name: &CString) -> io::Result<Option<libc::stat>> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: an open folder and a valid name; `stat` is read only after a successful call.
    let result = check(unsafe {
        libc::fstatat(
            folder.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    });
    match result {
        Ok(()) => Ok(Some(unsafe { stat.assume_init() })),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn stat_open(file: &File) -> io::Result<libc::stat> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: an open file; `stat` is read only after a successful call.
    check(unsafe { libc::fstat(file.as_raw_fd(), stat.as_mut_ptr()) })?;
    Ok(unsafe { stat.assume_init() })
}

/// What tells that a file is the same one and was not written to. Not the change time: the
/// rename sets it.
fn signature(stat: &libc::stat) -> [i128; 5] {
    [
        stat.st_dev.into(),
        stat.st_ino.into(),
        stat.st_size.into(),
        stat.st_mtime.into(),
        stat.st_mtime_nsec.into(),
    ]
}

/// Renames within `folder`, never over an existing name.
fn rename_new(folder: &File, from: &CString, to: &CString) -> io::Result<()> {
    let fd = folder.as_raw_fd();
    // SAFETY: an open folder and valid names.
    let renamed = check(unsafe {
        libc::renameat2(fd, from.as_ptr(), fd, to.as_ptr(), libc::RENAME_NOREPLACE)
    });
    match renamed {
        // Some file systems (NTFS and exFAT through FUSE) cannot refuse by themselves.
        Err(e) if matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS)) => {
            if stat(folder, to)?.is_some() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            // SAFETY: as above.
            check(unsafe { libc::renameat(fd, from.as_ptr(), fd, to.as_ptr()) })
        }
        other => other,
    }
}

#[cfg(test)]
#[path = "own_files_tests.rs"]
mod tests;
