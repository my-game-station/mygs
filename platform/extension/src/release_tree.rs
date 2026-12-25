//! Moving release files into place: shipped file list, staging, previous release, kept files
//! and the update journal.
use crate::manifest::safe_relative;
use crate::protocol::open_directory_no_links;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub(crate) fn sibling_path(path: &Path, suffix: &str) -> Result<PathBuf> {
    let name = path.file_name().context("folder has no name")?;
    let mut sibling = name.to_os_string();
    sibling.push(suffix);
    Ok(path.with_file_name(sibling))
}

pub(crate) fn remove_tree_safe(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                !meta.file_type().is_symlink(),
                "{} is a link and is not followed",
                path.display()
            );
            ensure!(meta.is_dir(), "{} is not a folder", path.display());
            crate::install::make_writable(path);
            fs::remove_dir_all(path)?;
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

fn c_name_os(name: &OsStr) -> Result<CString> {
    CString::new(name.as_bytes()).context("folder name contains NUL")
}

pub(crate) fn open_dir_at(parent: &File, name: &OsStr) -> Result<Option<File>> {
    let c = c_name_os(name)?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ENOENT) {
            return Ok(None);
        }
        return Err(error)
            .with_context(|| format!("cannot open folder {}", name.to_string_lossy()));
    }
    Ok(Some(unsafe { File::from_raw_fd(fd) }))
}

pub(crate) fn ensure_dir_at(parent: &File, name: &OsStr, mode: u32) -> Result<File> {
    if let Some(directory) = open_dir_at(parent, name)? {
        return Ok(directory);
    }
    let c = c_name_os(name)?;
    let made = unsafe { libc::mkdirat(parent.as_raw_fd(), c.as_ptr(), mode as libc::mode_t) };
    if made != 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::EEXIST) {
            return Err(error)
                .with_context(|| format!("cannot make folder {}", name.to_string_lossy()));
        }
    }
    open_dir_at(parent, name)?
        .with_context(|| format!("cannot open folder {}", name.to_string_lossy()))
}

pub(crate) fn open_rel_parent(
    root: &File,
    dirs: &[OsString],
    create: bool,
    mode: u32,
) -> Result<Option<File>> {
    let mut current = root.try_clone()?;
    for dir in dirs {
        let next = if create {
            Some(ensure_dir_at(&current, dir.as_os_str(), mode)?)
        } else {
            open_dir_at(&current, dir.as_os_str())?
        };
        let Some(next) = next else {
            return Ok(None);
        };
        current = next;
    }
    Ok(Some(current))
}

fn split_rel(rel: &str) -> Result<(Vec<OsString>, OsString)> {
    let path = safe_relative(rel)?;
    let mut parts: Vec<OsString> = path
        .components()
        .map(|component| component.as_os_str().to_os_string())
        .collect();
    let file = parts.pop().context("release path has no file name")?;
    Ok((parts, file))
}

fn stat_kind(parent: &File, name: &OsStr) -> Result<Option<u32>> {
    let c = c_name_os(name)?;
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            c.as_ptr(),
            &mut stat,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ENOENT) {
            return Ok(None);
        }
        return Err(error)
            .with_context(|| format!("cannot read release path {}", name.to_string_lossy()));
    }
    Ok(Some(stat.st_mode & libc::S_IFMT))
}

fn rename_at(old: &File, old_name: &OsStr, new: &File, new_name: &OsStr) -> Result<()> {
    let old_c = c_name_os(old_name)?;
    let new_c = c_name_os(new_name)?;
    let rc = unsafe {
        libc::renameat(
            old.as_raw_fd(),
            old_c.as_ptr(),
            new.as_raw_fd(),
            new_c.as_ptr(),
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error()).with_context(|| {
            format!(
                "cannot move {} to {}",
                old_name.to_string_lossy(),
                new_name.to_string_lossy()
            )
        });
    }
    Ok(())
}

/// Move `rel` from `from` to `to`. Returns false when `from` has no such file.
pub(crate) fn move_rel(from: &File, rel: &str, to: &File, create_parents: bool) -> Result<bool> {
    let (dirs, file) = split_rel(rel)?;
    let Some(source_parent) = open_rel_parent(from, &dirs, false, 0o755)? else {
        return Ok(false);
    };
    match stat_kind(&source_parent, &file)? {
        None => return Ok(false),
        Some(kind) if kind == libc::S_IFDIR => {
            bail!("release path {rel} is a folder")
        }
        Some(_) => {}
    }
    let target_parent = if create_parents {
        open_rel_parent(to, &dirs, true, 0o755)?
    } else {
        open_rel_parent(to, &dirs, false, 0o755)?
    }
    .with_context(|| format!("the folder for {rel} is missing"))?;
    if stat_kind(&target_parent, &file)? == Some(libc::S_IFDIR) {
        bail!("release file {rel} conflicts with a folder");
    }
    rename_at(&source_parent, &file, &target_parent, &file)
        .with_context(|| format!("cannot replace {rel}"))?;
    Ok(true)
}

pub(crate) fn rel_exists(root: &File, rel: &str) -> Result<bool> {
    let (dirs, file) = split_rel(rel)?;
    let Some(parent) = open_rel_parent(root, &dirs, false, 0o755)? else {
        return Ok(false);
    };
    match stat_kind(&parent, &file)? {
        None => Ok(false),
        Some(kind) if kind == libc::S_IFDIR => bail!("release path {rel} is a folder"),
        Some(_) => Ok(true),
    }
}

/// How `rel` in `root` compares with the release's own in `release`: `None` when nothing is there,
/// `true` for the same kind, mode and content. No link is followed; a folder in its place or a
/// link on the way is an error.
pub(crate) fn same_as_release(root: &File, release: &File, rel: &str) -> Result<Option<bool>> {
    if !rel_exists(root, rel)? {
        return Ok(None);
    }
    let (dirs, file) = split_rel(rel)?;
    let open = |root: &File| -> Result<Option<File>> {
        let parent = open_rel_parent(root, &dirs, false, 0o755)?
            .with_context(|| format!("the folder for {rel} is missing"))?;
        Ok(file
            .to_str()
            .and_then(|name| open_marker_file(&parent, name)))
    };
    let (Some(mut now), Some(mut new)) = (open(root)?, open(release)?) else {
        let link = |root: &File| -> Result<Option<PathBuf>> {
            let parent = open_rel_parent(root, &dirs, false, 0o755)?;
            Ok(parent.and_then(|parent| {
                let folder = PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd()));
                fs::read_link(folder.join(&file)).ok()
            }))
        };
        let (now, new) = (link(root)?, link(release)?);
        return Ok(Some(now.is_some() && now == new));
    };
    let (a, b) = (now.metadata()?, new.metadata()?);
    if a.len() != b.len() || a.permissions().mode() != b.permissions().mode() {
        return Ok(Some(false));
    }
    let (mut left, mut right) = (vec![0; 1 << 16], vec![0; 1 << 16]);
    loop {
        let n = now.read(&mut left)?;
        if n == 0 {
            return Ok(Some(true));
        }
        if new.read_exact(&mut right[..n]).is_err() || left[..n] != right[..n] {
            return Ok(Some(false));
        }
    }
}

pub(crate) fn collect_release_files(root: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("non-UTF-8 file name in the release"))?;
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let kind = entry.file_type()?;
            if kind.is_dir() {
                stack.push((entry.path(), rel));
            } else if kind.is_file() || kind.is_symlink() {
                out.push(rel);
            } else {
                bail!("special file in the release: {rel}");
            }
        }
    }
    out.sort();
    Ok(out)
}

fn open_marker_file(directory: &File, name: &str) -> Option<File> {
    let c = CString::new(name.as_bytes()).ok()?;
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            c.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return None;
    }
    let file = unsafe { File::from_raw_fd(fd) };
    file.metadata().ok()?.is_file().then_some(file)
}

pub(crate) fn read_marker_file(dir: &Path, name: &str) -> Option<String> {
    let directory = open_directory_no_links(dir).ok()?;
    let file = open_marker_file(&directory, name)?;
    let mut text = String::new();
    file.take(64 * 1024 + 1).read_to_string(&mut text).ok()?;
    (text.len() <= 64 * 1024).then(|| text.trim().to_string())
}

pub(crate) fn write_marker_file(dir: &Path, name: &str, content: &str) -> Result<()> {
    let directory = open_directory_no_links(dir)?;
    let c = c_name_os(OsStr::new(name))?;
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            c.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o644 as libc::mode_t,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("cannot write marker {name} in {}", dir.display()));
    }
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

pub(crate) fn has_marker(dir: &Path, name: &str, content: &str) -> bool {
    read_marker_file(dir, name).is_some_and(|marker| marker == content)
}

pub(crate) fn remove_owned_tree(path: &Path, name: &str, content: &str) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                !meta.file_type().is_symlink(),
                "{} is a link and is not followed",
                path.display()
            );
            ensure!(meta.is_dir(), "{} is not a folder", path.display());
            ensure!(
                has_marker(path, name, content),
                "{} was not made by this program",
                path.display()
            );
            remove_tree_safe(path)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Make or open a named directory below `parent`, never following links.
pub(crate) fn ensure_child_dir(parent: &Path, name: &OsStr, mode: u32) -> Result<()> {
    let parent_fd = open_directory_no_links(parent)?;
    ensure_dir_at(&parent_fd, name, mode)?;
    let path = parent.join(name);
    fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

const JOURNAL_FIELD: &str = "update";
/// The most a recomp's reader state may hold, file lists included.
pub const MAX_STATE: usize = 32 * 1024 * 1024;
pub(crate) const PHASE_SWAPPING: &str = "swapping";
pub(crate) const PHASE_DONE: &str = "done";
pub(crate) const PHASE_FAILED: &str = "failed";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UpdateJournal {
    pub old_files: Vec<String>,
    pub new_files: Vec<String>,
    pub staging_dir: PathBuf,
    pub phase: String,
    #[serde(default)]
    pub new_version: String,
    #[serde(default)]
    pub version_staging: PathBuf,
}

pub(crate) fn write_journal(state_file: &Path, journal: &UpdateJournal) -> Result<()> {
    let mut state: Value = fs::read(state_file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    let object = state
        .as_object_mut()
        .context("reader state is not a JSON object")?;
    object.insert(JOURNAL_FIELD.into(), serde_json::to_value(journal)?);
    crate::install::write_atomic(state_file, &serde_json::to_string(&state)?)
}

pub(crate) fn read_journal(state_file: &Path) -> Option<UpdateJournal> {
    let bytes = fs::read(state_file).ok()?;
    if bytes.len() > MAX_STATE {
        return None;
    }
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    serde_json::from_value(value.get(JOURNAL_FIELD)?.clone()).ok()
}

pub(crate) fn clear_journal(state_file: &Path) -> Result<()> {
    let mut state: Value = fs::read(state_file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if let Some(object) = state.as_object_mut()
        && object.remove(JOURNAL_FIELD).is_some()
    {
        crate::install::write_atomic(state_file, &serde_json::to_string(&state)?)?;
    }
    Ok(())
}

pub(crate) struct SwapOptions<'a> {
    pub install: &'a Path,
    pub staging: &'a Path,
    pub previous: Option<&'a Path>,
    pub data: &'a Path,
    pub kept_tag: &'a str,
    pub new_files: &'a [String],
    pub old_files: &'a [String],
    pub marker_name: &'a str,
    pub marker_content: &'a str,
    pub resume: bool,
    pub log: Option<fn(&str)>,
}

fn open_kept_tag(data: &Path, tag: &str, create: bool) -> Result<Option<File>> {
    ensure!(
        safe_relative(tag).is_ok() && !tag.contains('/'),
        "invalid kept folder name"
    );
    if create {
        ensure_child_dir(data, OsStr::new("kept"), 0o700)?;
    }
    let data_root = open_directory_no_links(data)?;
    let Some(kept) = open_dir_at(&data_root, OsStr::new("kept"))? else {
        return Ok(None);
    };
    let tag_root = if create {
        Some(ensure_dir_at(&kept, OsStr::new(tag), 0o700)?)
    } else {
        open_dir_at(&kept, OsStr::new(tag))?
    };
    Ok(tag_root)
}

fn prepare_previous(
    path: &Path,
    marker_name: &str,
    marker_content: &str,
    resume: bool,
) -> Result<File> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                !meta.file_type().is_symlink() && meta.is_dir(),
                "previous release folder {} is not a plain folder",
                path.display()
            );
            ensure!(
                has_marker(path, marker_name, marker_content),
                "previous release folder {} belongs to another program",
                path.display()
            );
            if !resume {
                remove_tree_safe(path)?;
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    if fs::symlink_metadata(path).is_err() {
        let parent = path
            .parent()
            .context("previous release folder has no parent")?;
        let name = path
            .file_name()
            .context("previous release folder has no name")?;
        let parent_fd = open_directory_no_links(parent)?;
        ensure_dir_at(&parent_fd, name, 0o700)?;
        write_marker_file(path, marker_name, marker_content)?;
    }
    open_directory_no_links(path)
}

/// The first folder of `data/kept` for `tag` (`<tag>`, `<tag>-2`, ...) that does not hold `rel`
/// yet: an update tried again never replaces the copy kept before.
pub(crate) fn free_kept_tag(data: &Path, tag: &str, rel: &str) -> Result<(String, File)> {
    for n in 1..=1000 {
        let name = if n == 1 {
            tag.to_owned()
        } else {
            format!("{tag}-{n}")
        };
        let root = open_kept_tag(data, &name, true)?.context("could not make the kept folder")?;
        if !rel_exists(&root, rel)? {
            return Ok((name, root));
        }
    }
    bail!("too many kept copies of {rel}")
}

/// Replace the release files in `install`, keeping files the game made. On an update the old
/// release files move to the previous folder; a conflict with a made file moves that file to
/// `data/kept/<tag>/` first. A failure restores everything unless resuming after a crash.
pub(crate) fn apply(opts: &SwapOptions) -> Result<()> {
    let install_root = open_directory_no_links(opts.install)?;
    let staging_root = open_directory_no_links(opts.staging)?;
    let previous_root = match opts.previous {
        Some(path) => Some(prepare_previous(
            path,
            opts.marker_name,
            opts.marker_content,
            opts.resume,
        )?),
        None => None,
    };
    let old: std::collections::BTreeSet<&str> = opts.old_files.iter().map(String::as_str).collect();
    let mut moved_out: Vec<String> = Vec::new();
    let mut moved_in: Vec<String> = Vec::new();
    let mut kept: Vec<(String, String)> = Vec::new();
    let result = (|| -> Result<()> {
        if let Some(previous_root) = &previous_root {
            for rel in opts.old_files {
                if opts.resume && rel_exists(previous_root, rel)? {
                    continue;
                }
                if move_rel(&install_root, rel, previous_root, true)? {
                    moved_out.push(rel.clone());
                }
            }
        }
        for rel in opts.new_files {
            let in_staging = rel_exists(&staging_root, rel)?;
            if !in_staging {
                if opts.resume && rel_exists(&install_root, rel)? {
                    continue;
                }
                bail!("the new release file {rel} is missing after unpacking");
            }
            if !old.contains(rel.as_str()) && rel_exists(&install_root, rel)? {
                let (tag, tag_root) = free_kept_tag(opts.data, opts.kept_tag, rel)?;
                ensure!(
                    move_rel(&install_root, rel, &tag_root, true)?,
                    "the made file {rel} could not be kept"
                );
                if let Some(log) = opts.log {
                    log(&format!(
                        "kept game-made file {rel} under {}/kept/{}",
                        opts.data.display(),
                        tag
                    ));
                }
                kept.push((tag, rel.clone()));
            }
            ensure!(
                move_rel(&staging_root, rel, &install_root, true)?,
                "the new release file {rel} is missing after unpacking"
            );
            moved_in.push(rel.clone());
        }
        Ok(())
    })();
    if let Err(error) = result {
        if opts.resume {
            return Err(error);
        }
        for rel in moved_in.iter().rev() {
            let _ = move_rel(&install_root, rel, &staging_root, true);
        }
        for (tag, rel) in kept.iter().rev() {
            if let Ok(Some(tag_root)) = open_kept_tag(opts.data, tag, false) {
                let _ = move_rel(&tag_root, rel, &install_root, true);
            }
        }
        if let Some(previous_root) = &previous_root {
            let mut restored = true;
            for rel in moved_out.iter().rev() {
                restored &= move_rel(previous_root, rel, &install_root, true).is_ok();
            }
            // What could not be put back stays there: it may be the only copy.
            if let Some(path) = opts.previous.filter(|_| restored) {
                let _ = remove_tree_safe(path);
            }
        }
        return Err(error);
    }
    Ok(())
}
