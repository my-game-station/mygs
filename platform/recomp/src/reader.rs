//! The built-in backend answering adapter calls from `recomplauncher.json`.
use crate::format::{Config, ConfigFormat, PrepareOption, Recomp, Setting};
use crate::ini;
use crate::nup::{self, Check};
use crate::places::{PlaceError, Places};
use anyhow::Result;
use mygs_extension::adapter::AdapterError;
use mygs_extension::install::{RECOMP_APPIMAGE_FOLDER, RECOMP_MAX_STATE};
use mygs_extension::protocol::Hello;
use mygs_extension::protocol3::{DeviceFacts, INPUT_ROLES, MAX_INPUT_HELP};
use mygs_extension::supervisor::{BoxFuture, Builtin};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

const STATE_NAME: &str = "reader-state.json";
const MAX_CONFIG_BYTES: u64 = 4 * 1024 * 1024;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub struct Reader {
    id: String,
    version: String,
    recomp: Recomp,
    places: Places,
    state_dir: PathBuf,
    device: Mutex<Option<DeviceFacts>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct State {
    #[serde(default)]
    stale: bool,
    #[serde(default)]
    options: BTreeMap<String, bool>,
    #[serde(default)]
    values: BTreeMap<String, String>,
    /// The files the current release shipped, relative to `{install}`.
    #[serde(default)]
    release_files: Vec<String>,
    /// The installer's: the hashes of shipped files in the places of settings and saves.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    player_files: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    install: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<String>,
    /// The repository identity this recomp was installed from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    update: Option<Value>,
    /// The file name of the AppImage the current release was unpacked from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    appimage: Option<String>,
}

pub fn state_path(state_dir: &Path) -> PathBuf {
    state_dir.join(STATE_NAME)
}

pub fn mark_stale(state_dir: &Path) -> Result<()> {
    let mut state = read_state(state_dir);
    if !state.stale {
        state.stale = true;
        save_state(state_dir, &state)?;
    }
    Ok(())
}

fn adapter_error(code: &str, message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(AdapterError {
        code: code.to_string(),
        message: message.into(),
    })
}

fn invalid(message: impl Into<String>) -> anyhow::Error {
    adapter_error("invalid-params", message)
}

fn place_error(error: PlaceError) -> anyhow::Error {
    adapter_error(error.code(), error.to_string())
}

fn temp_name(stem: &str) -> String {
    let sequence = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!(".{stem}.{}.{}.tmp", std::process::id(), sequence)
}

fn temp_file(dir: &Path, stem: &str) -> PathBuf {
    dir.join(temp_name(stem))
}

fn read_state(state_dir: &Path) -> State {
    let path = state_path(state_dir);
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return State::default(),
        Err(error) => {
            mygs_library::log::line(
                "recomp",
                &format!("recomp state could not be read: {}", error.kind()),
            );
            return State::default();
        }
    };
    let mut bytes = Vec::new();
    if let Err(error) = file
        .take(RECOMP_MAX_STATE as u64 + 1)
        .read_to_end(&mut bytes)
    {
        mygs_library::log::line(
            "recomp",
            &format!("recomp state could not be read: {error}"),
        );
        return State::default();
    }
    if bytes.len() > RECOMP_MAX_STATE {
        mygs_library::log::line("recomp", "recomp state is too large and is ignored");
        return State::default();
    }
    match serde_json::from_slice(&bytes) {
        Ok(state) => state,
        Err(_) => {
            mygs_library::log::line("recomp", "recomp state is malformed and is ignored");
            State::default()
        }
    }
}

fn save_state(state_dir: &Path, state: &State) -> Result<()> {
    match fs::symlink_metadata(state_dir) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            anyhow::bail!("the state folder is not a folder");
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(state_dir)?;
        }
        Err(error) => return Err(error.into()),
    }
    let bytes = serde_json::to_vec(state)?;
    let target = state_path(state_dir);
    let temp = temp_file(state_dir, STATE_NAME);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&temp)?;
    let result = (|| -> Result<()> {
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))?;
        fs::rename(&temp, &target)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn last_errno() -> i32 {
    io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or(libc::EIO)
}

fn io_kind(errno: i32) -> io::ErrorKind {
    io::Error::from_raw_os_error(errno).kind()
}

fn c_name(name: &OsStr, code: &str) -> Result<CString> {
    CString::new(name.as_bytes())
        .map_err(|_| adapter_error(code, "The settings path has an invalid name."))
}

fn folder_link_error() -> anyhow::Error {
    adapter_error(
        "recomp-config-link",
        "The settings folder is a link and is not followed.",
    )
}

fn file_link_error() -> anyhow::Error {
    adapter_error(
        "recomp-config-link",
        "The settings file is a link and is not followed.",
    )
}

struct ConfigPath {
    root: PathBuf,
    mode: u32,
    dirs: Vec<OsString>,
    file: OsString,
}

fn config_path(places: &Places, path: &Path, code: &str) -> Result<ConfigPath> {
    let (root, mode) = if path.starts_with(&places.data) {
        (&places.data, 0o700)
    } else if path.starts_with(&places.install) {
        (&places.install, 0o755)
    } else {
        return Err(adapter_error(
            code,
            "The settings file is outside the recomp's folders.",
        ));
    };
    let relative = path
        .strip_prefix(root)
        .map_err(|_| adapter_error(code, "The settings file is outside the recomp's folders."))?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_os_string()),
            Component::CurDir => {}
            _ => {
                return Err(adapter_error(
                    code,
                    "The settings folder has an invalid path.",
                ));
            }
        }
    }
    let Some(file) = parts.pop() else {
        return Err(adapter_error(code, "The settings file has no name."));
    };
    Ok(ConfigPath {
        root: root.clone(),
        mode,
        dirs: parts,
        file,
    })
}

fn root_dir_error(root: &Path, errno: i32, code: &str) -> anyhow::Error {
    if errno == libc::ELOOP
        || fs::symlink_metadata(root).is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return folder_link_error();
    }
    if errno == libc::ENOTDIR {
        return adapter_error(code, "The settings folder is not a folder.");
    }
    adapter_error(
        code,
        format!("The settings folder could not be read ({})", io_kind(errno)),
    )
}

fn open_config_root(root: &Path, mode: u32, create: bool, code: &str) -> Result<Option<OwnedFd>> {
    let name = c_name(root.as_os_str(), code)?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let mut fd = unsafe { libc::open(name.as_ptr(), flags) };
    if fd < 0 {
        let errno = last_errno();
        if errno == libc::ENOENT {
            if !create {
                return Ok(None);
            }
            let made = unsafe { libc::mkdir(name.as_ptr(), mode as libc::mode_t) };
            if made != 0 {
                let mkerr = last_errno();
                if mkerr != libc::EEXIST {
                    return Err(adapter_error(
                        code,
                        format!("The settings folder could not be made ({})", io_kind(mkerr)),
                    ));
                }
            }
            fd = unsafe { libc::open(name.as_ptr(), flags) };
            if fd < 0 {
                let errno = last_errno();
                if errno == libc::ENOENT {
                    return Err(adapter_error(
                        code,
                        format!("The settings folder could not be made ({})", io_kind(errno)),
                    ));
                }
                return Err(root_dir_error(root, errno, code));
            }
        } else {
            return Err(root_dir_error(root, errno, code));
        }
    }
    Ok(Some(unsafe { OwnedFd::from_raw_fd(fd) }))
}

fn child_dir_error(parent: &OwnedFd, name: &CString, errno: i32, code: &str) -> anyhow::Error {
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            &mut stat,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if errno == libc::ELOOP || (rc == 0 && (stat.st_mode & libc::S_IFMT) == libc::S_IFLNK) {
        return folder_link_error();
    }
    if errno == libc::ENOTDIR {
        return adapter_error(code, "The settings folder is not a folder.");
    }
    adapter_error(
        code,
        format!("The settings folder could not be read ({})", io_kind(errno)),
    )
}

fn open_config_dir(
    parent: &OwnedFd,
    name: &OsStr,
    mode: u32,
    create: bool,
    code: &str,
) -> Result<Option<OwnedFd>> {
    let name = c_name(name, code)?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let mut fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        let errno = last_errno();
        if errno == libc::ENOENT {
            if !create {
                return Ok(None);
            }
            let made =
                unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), mode as libc::mode_t) };
            if made != 0 {
                let mkerr = last_errno();
                if mkerr != libc::EEXIST {
                    return Err(adapter_error(
                        code,
                        format!("The settings folder could not be made ({})", io_kind(mkerr)),
                    ));
                }
            }
            fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
            if fd < 0 {
                let errno = last_errno();
                if errno == libc::ENOENT {
                    return Err(adapter_error(
                        code,
                        format!("The settings folder could not be made ({})", io_kind(errno)),
                    ));
                }
                return Err(child_dir_error(parent, &name, errno, code));
            }
        } else {
            return Err(child_dir_error(parent, &name, errno, code));
        }
    }
    Ok(Some(unsafe { OwnedFd::from_raw_fd(fd) }))
}

fn config_parent_fd(
    places: &Places,
    path: &Path,
    create: bool,
    code: &str,
) -> Result<Option<(OwnedFd, ConfigPath)>> {
    let spec = config_path(places, path, code)?;
    let Some(mut fd) = open_config_root(&spec.root, spec.mode, create, code)? else {
        return Ok(None);
    };
    for dir in &spec.dirs {
        let Some(next) = open_config_dir(&fd, dir, spec.mode, create, code)? else {
            return Ok(None);
        };
        fd = next;
    }
    Ok(Some((fd, spec)))
}

fn read_config_file(places: &Places, path: &Path) -> Result<Option<String>> {
    let code = "recomp-config-unreadable";
    let Some((parent, spec)) = config_parent_fd(places, path, false, code)? else {
        return Ok(None);
    };
    let file_name = c_name(&spec.file, code)?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            file_name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        let errno = last_errno();
        if errno == libc::ENOENT {
            return Ok(None);
        }
        if errno == libc::ELOOP {
            return Err(file_link_error());
        }
        return Err(adapter_error(
            code,
            format!("The settings file could not be opened ({})", io_kind(errno)),
        ));
    }
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(owned.as_raw_fd(), &mut stat) } != 0 {
        let errno = last_errno();
        return Err(adapter_error(
            code,
            format!("The settings file could not be read ({})", io_kind(errno)),
        ));
    }
    if (stat.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(adapter_error(
            code,
            "The settings file is not a regular file.",
        ));
    }
    if stat.st_size as u64 > MAX_CONFIG_BYTES {
        return Err(adapter_error(
            "recomp-config-too-large",
            "The settings file is too large.",
        ));
    }
    let mut file = File::from(owned).take(MAX_CONFIG_BYTES + 1);
    let mut text = String::new();
    file.read_to_string(&mut text).map_err(|error| {
        adapter_error(
            code,
            format!("The settings file could not be read ({})", error.kind()),
        )
    })?;
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Err(adapter_error(
            "recomp-config-too-large",
            "The settings file is too large.",
        ));
    }
    Ok(Some(text))
}

fn check_ini_value(key: &str, value: &str) -> Result<()> {
    if key.contains(['\r', '\n']) {
        mygs_library::log::line(
            "recomp",
            &format!("refused INI key {key:?}: it contains a line break"),
        );
        return Err(adapter_error(
            "recomp-config-write",
            "A settings key has a line break.",
        ));
    }
    if value.contains(['\r', '\n']) {
        mygs_library::log::line(
            "recomp",
            &format!("refused INI value for {key:?}: it contains a line break"),
        );
        return Err(adapter_error(
            "recomp-config-write",
            "A settings value has a line break.",
        ));
    }
    Ok(())
}

fn write_place_or_drop(places: &Places, template: &str, what: &str) -> Result<Option<PathBuf>> {
    match places.resolve_write(template) {
        Ok(path) => Ok(Some(path)),
        Err(PlaceError::Outside(_)) => {
            mygs_library::log::line(
                "recomp",
                &format!("dropped {what} path {template:?}: it is not inside install or data"),
            );
            Ok(None)
        }
        Err(error) => Err(place_error(error)),
    }
}

fn write_config_file(places: &Places, path: &Path, text: &str) -> Result<()> {
    write_config_file_with(places, path, text, |_| Ok(()))
}

fn write_config_file_with<F>(places: &Places, path: &Path, text: &str, after_walk: F) -> Result<()>
where
    F: FnOnce(&Path) -> Result<()>,
{
    let code = "recomp-config-write";
    let Some((parent, spec)) = config_parent_fd(places, path, true, code)? else {
        return Err(adapter_error(
            code,
            "The settings folder could not be made.",
        ));
    };
    after_walk(path)?;
    let file_name = c_name(&spec.file, code)?;
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            file_name.as_ptr(),
            &mut stat,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    let mode = if rc == 0 {
        let kind = stat.st_mode & libc::S_IFMT;
        if kind == libc::S_IFLNK {
            return Err(file_link_error());
        }
        if kind != libc::S_IFREG {
            return Err(adapter_error(
                code,
                "The settings file is not a regular file.",
            ));
        }
        stat.st_mode & 0o777
    } else {
        let errno = last_errno();
        if errno == libc::ENOENT {
            0o644
        } else {
            return Err(adapter_error(
                code,
                format!("The settings file could not be read ({})", io_kind(errno)),
            ));
        }
    };
    let stem = spec.file.to_str().unwrap_or("settings");
    let temp_name = c_name(OsStr::new(&temp_name(stem)), code)?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            temp_name.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600 as libc::mode_t,
        )
    };
    if fd < 0 {
        let errno = last_errno();
        return Err(adapter_error(
            code,
            format!(
                "The settings file could not be written ({})",
                io_kind(errno)
            ),
        ));
    }
    let mut file = File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    let written = (|| -> Result<()> {
        file.write_all(text.as_bytes()).map_err(|error| {
            adapter_error(
                code,
                format!("The settings file could not be written ({})", error.kind()),
            )
        })?;
        file.sync_all().map_err(|error| {
            adapter_error(
                code,
                format!("The settings file could not be written ({})", error.kind()),
            )
        })?;
        file.set_permissions(fs::Permissions::from_mode(mode))
            .map_err(|error| {
                adapter_error(
                    code,
                    format!("The settings file could not be written ({})", error.kind()),
                )
            })?;
        Ok(())
    })();
    drop(file);
    let result = written.and_then(|()| {
        let rc = unsafe {
            libc::renameat(
                parent.as_raw_fd(),
                temp_name.as_ptr(),
                parent.as_raw_fd(),
                file_name.as_ptr(),
            )
        };
        if rc != 0 {
            let errno = last_errno();
            return Err(adapter_error(
                code,
                format!("The settings file could not be saved ({})", io_kind(errno)),
            ));
        }
        Ok(())
    });
    if result.is_err() {
        unsafe {
            libc::unlinkat(parent.as_raw_fd(), temp_name.as_ptr(), 0);
        }
    }
    result
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// `text` within `max` characters, ended where a part of it ends: before a bracket or at a
/// punctuation mark outside brackets and quotes. Without one, after a whole word.
fn short_label(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max {
        return text.to_owned();
    }
    let (mut depth, mut quoted, mut end) = (0u32, false, 0);
    for (i, &c) in chars.iter().enumerate().take(max + 1) {
        let after_space = i > 0 && chars[i - 1] == ' ';
        let before_space = chars.get(i + 1) == Some(&' ');
        let outside = depth == 0 && !quoted;
        match c {
            '(' | '[' => {
                if outside && after_space {
                    end = i;
                }
                depth += 1;
            }
            ')' | ']' => depth = depth.saturating_sub(1),
            '"' => {
                if outside && after_space {
                    end = i;
                }
                quoted = !quoted;
            }
            '.' if chars[..i].ends_with(&['e', '.', 'g']) => {}
            ':' | ';' | ',' | '.' if outside && before_space => end = i,
            '-' | '\u{2013}' | '\u{2014}' if outside && after_space && before_space => end = i,
            _ => {}
        }
    }
    let part: String = chars[..end].iter().collect();
    let part = part.trim_end_matches([' ', ':', ';', ',', '-', '\u{2013}', '\u{2014}']);
    if !part.is_empty() {
        return part.to_owned();
    }
    let words: String = chars[..max - 1].iter().collect();
    let whole = words
        .rsplit_once(' ')
        .map_or(words.as_str(), |(whole, _)| whole);
    format!("{}\u{2026}", whole.trim_end())
}

fn slug(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').to_string();
    if out.is_empty() {
        "section".to_string()
    } else {
        truncate_chars(&out, 40)
    }
}

fn unique_id(base: &str, used: &mut BTreeSet<String>) -> String {
    let mut candidate = truncate_chars(base, 64);
    let mut n = 2;
    while used.contains(&candidate) {
        let suffix = format!("-{n}");
        candidate = format!(
            "{}{suffix}",
            truncate_chars(base, 64usize.saturating_sub(suffix.len()))
        );
        n += 1;
    }
    used.insert(candidate.clone());
    candidate
}

fn os_matches(device_os: &str, wanted: &str) -> bool {
    let os = device_os.trim().to_ascii_lowercase();
    let wanted = wanted.trim().to_ascii_lowercase();
    if wanted.is_empty() {
        return false;
    }
    let tokens: Vec<&str> = os
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    if os == wanted || tokens.iter().any(|token| *token == wanted) {
        return true;
    }
    // A distro's name may omit the platform family (for example "CachyOS").
    wanted == "linux"
        && !tokens.iter().any(|token| {
            token.starts_with("win") || matches!(*token, "macos" | "mac" | "darwin" | "osx")
        })
}

fn option_visible(option: &PrepareOption, device: &DeviceFacts) -> bool {
    let os_ok = option.os.is_empty()
        || option
            .os
            .iter()
            .any(|wanted| os_matches(&device.os, wanted));
    let gpu_ok = option
        .gpu
        .as_deref()
        .is_none_or(|gpu| gpu.eq_ignore_ascii_case(&device.gpu_vendor));
    os_ok && gpu_ok
}

fn option_locked(option: &PrepareOption) -> bool {
    option.license.is_none() && option.required
}

fn option_default(option: &PrepareOption) -> bool {
    if option.license.is_some() {
        false
    } else if option.required {
        true
    } else {
        option.default.unwrap_or(true)
    }
}

fn option_ticked(option: &PrepareOption, state: &State) -> bool {
    if option_locked(option) {
        true
    } else {
        state
            .options
            .get(&option.id)
            .copied()
            .unwrap_or_else(|| option_default(option))
    }
}

fn option_help(option: &PrepareOption) -> Option<String> {
    let note = option
        .note
        .as_deref()
        .map(one_line)
        .filter(|note| !note.is_empty());
    let mut text = match (&note, &option.license) {
        (Some(note), Some(license)) => format!(
            "{note} Accepts the {} licence: {}",
            license.name, license.url
        ),
        (None, Some(license)) => {
            format!("Accepts the {} licence: {}", license.name, license.url)
        }
        (Some(note), None) => note.clone(),
        (None, None) => return None,
    };
    if text.chars().count() > 200 {
        if let Some(license) = &option.license {
            let tail = format!("Accepts the {} licence: {}", license.name, license.url);
            if let Some(note) = note {
                let budget = 200usize.saturating_sub(tail.chars().count() + 1);
                if budget > 0 {
                    text = format!("{} {tail}", truncate_chars(&note, budget));
                } else {
                    text = truncate_chars(&tail, 200);
                }
            } else {
                text = truncate_chars(&tail, 200);
            }
        } else {
            text = truncate_chars(&text, 200);
        }
    }
    Some(text)
}

fn choice_values(setting: &Setting) -> Vec<String> {
    let mut used = BTreeSet::new();
    let mut out = Vec::with_capacity(setting.choices.len());
    for (index, choice) in setting.choices.iter().enumerate() {
        let base = if choice.label.trim().is_empty() {
            format!("choice-{index}")
        } else {
            choice.label.clone()
        };
        let mut value = base.clone();
        let mut n = 1;
        while used.contains(&value) {
            n += 1;
            value = format!("{base} #{n}");
        }
        used.insert(value.clone());
        out.push(value);
    }
    out
}

fn primary_key(setting: &Setting) -> Option<String> {
    setting
        .defaults
        .keys()
        .next()
        .or_else(|| setting.choices.iter().find_map(|c| c.set.keys().next()))
        .cloned()
}

fn parse_inputs(value: Option<&Value>) -> BTreeMap<String, PathBuf> {
    let mut out = BTreeMap::new();
    if let Some(Value::Object(map)) = value {
        for (id, path) in map {
            if let Some(path) = path.as_str() {
                out.insert(id.clone(), PathBuf::from(path));
            }
        }
    }
    out
}

const APP_RUN: &str = "AppRun";

/// A program to run, with the variables its AppImage's runtime would set.
struct Program {
    path: String,
    env: BTreeMap<String, String>,
}

struct AppImage {
    name: String,
    root: PathBuf,
}

fn name_words(name: &str) -> Vec<String> {
    name.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

impl AppImage {
    fn unpacked(places: &Places, name: Option<String>) -> Option<Self> {
        let root = places.install.join(RECOMP_APPIMAGE_FOLDER);
        let real = fs::symlink_metadata(&root).is_ok_and(|meta| meta.is_dir());
        name.filter(|_| real).map(|name| Self { name, root })
    }

    /// Whether `entry` names this AppImage, give or take the version, OS and processor words
    /// a release adds to its file name.
    fn is_named(&self, entry: &str) -> bool {
        let wanted = name_words(entry);
        let mut wanted = wanted.iter().peekable();
        name_words(&self.name).iter().all(|word| {
            wanted.next_if_eq(&word).is_some()
                || word == "linux"
                || word.contains(|c: char| c.is_ascii_digit())
        }) && wanted.next().is_none()
    }

    /// A program inside the unpacked AppImage. A link is followed only to a file inside it.
    fn program(&self, relative: &Path, places: &Places) -> Option<Program> {
        let path = self.root.join(relative);
        let real = path.canonicalize().ok()?;
        if !real.is_file() || !real.starts_with(self.root.canonicalize().ok()?) {
            return None;
        }
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let mut env = BTreeMap::from([
            ("APPDIR".to_owned(), text(&self.root)),
            ("OWD".to_owned(), text(&places.install)),
            ("ARGV0".to_owned(), text(&places.install.join(&self.name))),
        ]);
        // AppRun finds its own libraries; a program started without it needs them named.
        if relative != Path::new(APP_RUN) {
            let multiarch = format!("lib/{}-linux-gnu", std::env::consts::ARCH);
            let libraries: Vec<String> = ["usr", ""]
                .iter()
                .flat_map(|base| ["lib", &multiarch, "lib64"].map(|lib| Path::new(base).join(lib)))
                .map(|lib| self.root.join(lib))
                .filter(|lib| lib.is_dir())
                .map(|lib| text(&lib))
                .collect();
            if !libraries.is_empty() {
                env.insert("LD_LIBRARY_PATH".to_owned(), libraries.join(":"));
            }
        }
        Some(Program {
            path: text(&path),
            env,
        })
    }
}

fn default_device() -> DeviceFacts {
    DeviceFacts {
        gpu_vendor: "other".into(),
        gpu_name: String::new(),
        vram_mib: None,
        cpu_vendor: String::new(),
        cpu_level: "x86_64".into(),
        os: "linux".into(),
        screen: None,
    }
}

impl Reader {
    pub fn new(
        id: impl Into<String>,
        version: impl Into<String>,
        recomp: Recomp,
        places: Places,
        state_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            id: id.into(),
            version: version.into(),
            recomp,
            places,
            state_dir: state_dir.into(),
            device: Mutex::new(None),
        }
    }

    fn stored_device(&self) -> DeviceFacts {
        self.device
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(default_device)
    }

    fn device_from_params(&self, params: &Value) -> DeviceFacts {
        let value = params
            .get("device")
            .or_else(|| params.pointer("/params/device"));
        if let Some(value) = value
            && let Ok(device) = serde_json::from_value::<DeviceFacts>(value.clone())
            && device.validate().is_ok()
        {
            return device;
        }
        self.stored_device()
    }

    fn option_page_id(&self, option: &PrepareOption) -> String {
        if self
            .recomp
            .settings
            .iter()
            .any(|setting| setting.id == option.id)
        {
            format!("setup.{}", option.id)
        } else {
            option.id.clone()
        }
    }

    fn config_text_for(&self, config_id: &str, places: &Places) -> Option<String> {
        let config = self
            .recomp
            .config
            .iter()
            .find(|c| c.id == config_id && c.format == ConfigFormat::Ini)?;
        let path = match places.resolve_list_write(&config.file) {
            Ok(path) => path,
            Err(error) => {
                mygs_library::log::line("recomp", &format!("config path ignored: {error}"));
                return None;
            }
        };
        match read_config_file(places, &path) {
            Ok(text) => text,
            Err(error) => {
                mygs_library::log::line("recomp", &format!("config file ignored: {error}"));
                None
            }
        }
    }

    fn setting_matching(
        &self,
        setting: &Setting,
        places: &Places,
        state: &State,
    ) -> (Vec<Value>, String) {
        let values = choice_values(setting);
        let options: Vec<Value> = setting
            .choices
            .iter()
            .zip(values.iter())
            .map(|(choice, value)| json!({"value": value, "label": choice.label}))
            .collect();
        if setting.in_file == "args" {
            let current = state
                .values
                .get(&setting.id)
                .filter(|value| values.contains(value))
                .cloned()
                .unwrap_or_else(|| values.first().cloned().unwrap_or_default());
            return (options, current);
        }
        let text = self
            .config_text_for(&setting.in_file, places)
            .unwrap_or_default();
        for (index, choice) in setting.choices.iter().enumerate() {
            let mut matches = true;
            for (key, wanted) in &choice.set {
                let actual = ini::get(&text, key).or_else(|| setting.defaults.get(key).cloned());
                if actual.as_deref() != Some(wanted.as_str()) {
                    matches = false;
                    break;
                }
            }
            if matches {
                return (options, values[index].clone());
            }
        }
        let raw = primary_key(setting)
            .and_then(|key| ini::get(&text, &key).or_else(|| setting.defaults.get(&key).cloned()))
            .unwrap_or_default();
        let raw_value = if values.contains(&raw) {
            format!("raw:{raw}")
        } else {
            raw.clone()
        };
        let label = if raw.is_empty() {
            "Not set".to_string()
        } else {
            raw.clone()
        };
        let mut options = options;
        options.push(json!({"value": raw_value, "label": label}));
        (options, raw_value)
    }

    fn current_values(&self, places: &Places, state: &State) -> BTreeMap<String, Value> {
        let mut values = BTreeMap::new();
        for setting in &self.recomp.settings {
            let (_, current) = self.setting_matching(setting, places, state);
            values.insert(setting.id.clone(), json!(current));
        }
        let device = self.stored_device();
        if let Some(prepare) = &self.recomp.prepare {
            for option in &prepare.options {
                if option_visible(option, &device) {
                    values.insert(
                        self.option_page_id(option),
                        json!(option_ticked(option, state)),
                    );
                }
            }
        }
        values
    }

    fn base_env(&self, places: &Places) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        env.insert("RECOMPLAUNCHER".into(), "1".into());
        env.insert(
            "RECOMPLAUNCHER_VERSION".into(),
            env!("CARGO_PKG_VERSION").into(),
        );
        env.insert(
            "RECOMPLAUNCHER_DATA".into(),
            places.data.to_string_lossy().into_owned(),
        );
        env.insert("HOME".into(), places.home.to_string_lossy().into_owned());
        env.insert(
            "XDG_CONFIG_HOME".into(),
            places.config.to_string_lossy().into_owned(),
        );
        env.insert(
            "XDG_DATA_HOME".into(),
            places.local.to_string_lossy().into_owned(),
        );
        env.insert(
            "XDG_CACHE_HOME".into(),
            places.data.join("cache").to_string_lossy().into_owned(),
        );
        env
    }

    fn resolve_template(
        &self,
        template: &str,
        places: &Places,
        pad: &str,
    ) -> Result<Option<String>> {
        let started = template
            .replace("{pad}", pad)
            .replace("{game}", "{input:game}");
        let mut rest: &str = &started;
        while let Some(start) = rest.find("{input:") {
            let after = &rest[start + "{input:".len()..];
            let Some(end) = after.find('}') else {
                break;
            };
            let id = &after[..end];
            if !places.inputs.contains_key(id) {
                match self.recomp.inputs.iter().find(|input| input.id == id) {
                    Some(input) if input.optional => return Ok(None),
                    Some(input) => {
                        return Err(adapter_error(
                            "recomp-missing-input",
                            format!("Choose {}.", input.label),
                        ));
                    }
                    None => {
                        return Err(adapter_error(
                            "recomp-unknown-input",
                            format!("Unknown input placeholder {id}."),
                        ));
                    }
                }
            }
            rest = &after[end + 1..];
        }
        match places.substitute(&started) {
            Ok(text) => Ok(Some(text)),
            Err(error) => Err(place_error(error)),
        }
    }

    fn select_program(&self, programs: &[String], places: &Places) -> Result<Option<Program>> {
        let image = AppImage::unpacked(places, read_state(&self.state_dir).appimage);
        for entry in programs {
            let path = places.resolve_read(entry).map_err(place_error)?;
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(entry);
            let windows = [".exe", ".cmd", ".bat"].iter().any(|ending| {
                name.len() >= ending.len()
                    && name[name.len() - ending.len()..].eq_ignore_ascii_case(ending)
            });
            if windows {
                continue;
            }
            // First, so a file the game made under that name never runs in its place.
            if let Some(image) = image.as_ref().filter(|image| image.is_named(name)) {
                if let Some(program) = image.program(Path::new(APP_RUN), places) {
                    return Ok(Some(program));
                }
                continue;
            }
            if fs::metadata(&path).is_ok_and(|meta| meta.is_file()) {
                return Ok(Some(Program {
                    path: path.to_string_lossy().into_owned(),
                    env: BTreeMap::new(),
                }));
            }
            if let Some(program) = image
                .as_ref()
                .and_then(|image| image.program(path.strip_prefix(&places.install).ok()?, places))
            {
                return Ok(Some(program));
            }
        }
        // No listed program is there: a listed AppImage means the one the release came with.
        let listed = programs.iter().any(|entry| {
            name_words(entry)
                .last()
                .is_some_and(|word| word == "appimage")
        });
        Ok(image
            .filter(|_| listed)
            .and_then(|image| image.program(Path::new(APP_RUN), places)))
    }

    fn library_list(&self) -> Result<Value> {
        let mut inputs = Vec::new();
        for input in &self.recomp.inputs {
            let has_file = input.formats.iter().any(|format| format.kind == "file");
            let has_folder = input.formats.iter().any(|format| format.kind == "folder");
            let kind = match (has_file, has_folder) {
                (true, true) => "any",
                (false, true) => "folder",
                _ => "file",
            };
            let role = match input.role.as_deref() {
                None | Some("") => "game",
                Some(role) if INPUT_ROLES.contains(&role) => role,
                Some(_) => "other",
            };
            let mut extensions = BTreeSet::new();
            let nup_build_id = input
                .check
                .as_ref()
                .and_then(|check| check.nup_build_id.as_deref())
                .is_some();
            let mut implied_nup = false;
            for format in &input.formats {
                if format.kind != "file" {
                    continue;
                }
                if nup_build_id && format.extensions.is_empty() {
                    implied_nup = true;
                }
                for extension in &format.extensions {
                    let extension = extension
                        .trim()
                        .trim_start_matches('.')
                        .to_ascii_lowercase();
                    if !extension.is_empty()
                        && extension.len() <= 16
                        && extension.bytes().all(|b| b.is_ascii_alphanumeric())
                    {
                        extensions.insert(extension);
                    }
                }
            }
            if implied_nup {
                extensions.insert("nup".into());
            }
            let extensions: Vec<String> = extensions.into_iter().take(16).collect();
            let full_label = one_line(&input.label);
            let label_cut = full_label.chars().count() > 64;
            let label = short_label(&full_label, 64);
            let mut help_parts = Vec::new();
            if label_cut {
                help_parts.push(full_label);
            }
            if let Some(help) = input.help.as_deref().map(one_line)
                && !help.is_empty()
            {
                help_parts.push(help);
            }
            let help = one_line(&help_parts.join(" "));
            let mut spec = Map::new();
            spec.insert("id".into(), json!(input.id));
            spec.insert(
                "label".into(),
                json!(if label.is_empty() {
                    input.id.clone()
                } else {
                    label
                }),
            );
            spec.insert("kind".into(), json!(kind));
            spec.insert("role".into(), json!(role));
            spec.insert("optional".into(), json!(input.optional));
            if !help.is_empty() {
                spec.insert("help".into(), json!(truncate_chars(&help, MAX_INPUT_HELP)));
            }
            spec.insert("extensions".into(), json!(extensions));
            inputs.push(Value::Object(spec));
        }
        let title = self
            .recomp
            .name
            .as_deref()
            .map(one_line)
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.id.clone());
        let mut game = Map::new();
        game.insert("id".into(), json!(self.id));
        game.insert("title".into(), json!(truncate_chars(&title, 200)));
        game.insert("platform".into(), json!("pc"));
        game.insert("installed".into(), json!(true));
        game.insert("inputs".into(), json!(inputs));
        if let Some(prepare) = &self.recomp.prepare {
            let state = read_state(&self.state_dir);
            let state_word = if state.stale {
                "stale"
            } else {
                let all_done = prepare.done.iter().all(|done| {
                    write_place_or_drop(&self.places, done, "done file")
                        .ok()
                        .flatten()
                        .is_some_and(|path| fs::symlink_metadata(path).is_ok())
                });
                if all_done { "built" } else { "missing" }
            };
            game.insert("build".into(), json!({"state": state_word}));
        }
        Ok(json!({"games": [Value::Object(game)]}))
    }

    fn inputs_check(&self, params: &Value) -> Result<Value> {
        let id = params
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("id is required."))?;
        let path = params
            .get("path")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .ok_or_else(|| invalid("path is required."))?;
        let input = self
            .recomp
            .inputs
            .iter()
            .find(|input| input.id == id)
            .ok_or_else(|| adapter_error("not-found", "Unknown input."))?;
        if let Some(build) = input
            .check
            .as_ref()
            .and_then(|check| check.nup_build_id.as_deref())
        {
            match nup::check(&path, build) {
                Ok(Check::Matches(_)) => {}
                Ok(Check::Unverified) => {
                    return Ok(json!({
                        "id": id,
                        "state": "unsupported",
                        "message": "The game copy is checked when the game is built."
                    }));
                }
                Err(error) => return Err(adapter_error(error.code(), error.to_string())),
            }
        }
        if let Some(file) = input.check.as_ref().and_then(|check| check.file.as_deref()) {
            let present = if path.is_dir() {
                fs::symlink_metadata(path.join(file)).is_ok_and(|meta| meta.file_type().is_file())
            } else {
                false
            };
            if !present {
                return Ok(json!({
                    "id": id,
                    "state": "missing",
                    "message": format!("The folder does not contain {file}.")
                }));
            }
        }
        Ok(json!({"id": id, "state": "ok"}))
    }

    fn page_describe(&self, params: &Value) -> Result<Value> {
        let game = params.get("game").and_then(Value::as_str);
        if let Some(game) = game {
            if game != self.id {
                return Err(adapter_error("not-found", "Unknown game."));
            }
        } else if params.get("game").is_some_and(|value| !value.is_null()) {
            return Err(invalid("game must be a string."));
        } else {
            return Ok(json!({"sections": []}));
        }
        let state = read_state(&self.state_dir);
        let device = self.stored_device();
        let mut used_ids = BTreeSet::new();
        for setting in &self.recomp.settings {
            used_ids.insert(setting.id.clone());
        }
        struct Group {
            key: (String, bool),
            id: String,
            title: String,
            advanced: bool,
            items: Vec<Value>,
        }
        let mut groups: Vec<Group> = Vec::new();
        for setting in &self.recomp.settings {
            let (options, current) = self.setting_matching(setting, &self.places, &state);
            let mut item = Map::new();
            item.insert("id".into(), json!(setting.id));
            item.insert("kind".into(), json!("choice"));
            item.insert(
                "label".into(),
                json!(truncate_chars(&one_line(&setting.label), 80)),
            );
            if let Some(help) = setting.help.as_deref().map(one_line)
                && !help.is_empty()
            {
                item.insert("help".into(), json!(truncate_chars(&help, 200)));
            }
            item.insert("scope".into(), json!("game"));
            item.insert("options".into(), json!(options));
            item.insert("default".into(), json!(current));
            let title = setting
                .group
                .as_deref()
                .map(one_line)
                .filter(|group| !group.is_empty())
                .unwrap_or_else(|| "Settings".into());
            let key = (title.clone(), setting.advanced);
            let index = match groups.iter().position(|group| group.key == key) {
                Some(index) => index,
                None => {
                    let id = unique_id(&format!("recomp.settings.{}", slug(&title)), &mut used_ids);
                    let title = truncate_chars(&title, 40);
                    groups.push(Group {
                        key,
                        id,
                        title,
                        advanced: setting.advanced,
                        items: Vec::new(),
                    });
                    groups.len() - 1
                }
            };
            groups[index].items.push(Value::Object(item));
        }
        let mut sections: Vec<Value> = groups
            .into_iter()
            .map(|group| {
                json!({
                    "id": group.id,
                    "surface": "panel",
                    "tab": if group.advanced { "advanced" } else { "source" },
                    "title": group.title,
                    "items": group.items
                })
            })
            .collect();
        if let Some(prepare) = &self.recomp.prepare {
            let mut items = Vec::new();
            for option in &prepare.options {
                if !option_visible(option, &device) {
                    continue;
                }
                let id = self.option_page_id(option);
                if !used_ids.insert(id.clone()) {
                    continue;
                }
                let mut item = Map::new();
                item.insert("id".into(), json!(id));
                item.insert("kind".into(), json!("switch"));
                item.insert(
                    "label".into(),
                    json!(truncate_chars(&one_line(&option.label), 80)),
                );
                if let Some(help) = option_help(option) {
                    item.insert("help".into(), json!(help));
                }
                item.insert("scope".into(), json!("game"));
                item.insert("default".into(), json!(option_default(option)));
                if option_locked(option) {
                    item.insert("disabled_reason".into(), json!("Required"));
                }
                items.push(Value::Object(item));
            }
            if !items.is_empty() {
                let id = unique_id("recomp.setup", &mut used_ids);
                sections.push(json!({
                    "id": id,
                    "surface": "panel",
                    "tab": "source",
                    "title": "Setup",
                    "items": items
                }));
            }
        }
        Ok(json!({"sections": sections}))
    }

    fn values_get(&self, params: &Value) -> Result<Value> {
        match params.get("scope").and_then(Value::as_str) {
            Some("game") => {
                let state = read_state(&self.state_dir);
                let values = self.current_values(&self.places, &state);
                Ok(json!({"values": values}))
            }
            Some("machine") => Ok(json!({"values": {}})),
            _ => Err(invalid("scope must be game or machine.")),
        }
    }

    fn setting_configs(&self, config_id: &str) -> Vec<&Config> {
        self.recomp
            .config
            .iter()
            .filter(|config| config.id == config_id && config.format == ConfigFormat::Ini)
            .collect()
    }

    fn write_setting_keys(
        &self,
        setting: &Setting,
        keys: &BTreeMap<String, String>,
        places: &Places,
    ) -> Result<()> {
        let configs = self.setting_configs(&setting.in_file);
        if configs.is_empty() {
            return Err(invalid(format!(
                "No applied settings file is named {}.",
                setting.in_file
            )));
        }
        for (key, value) in keys {
            check_ini_value(key, value)?;
        }
        for config in configs {
            let path = places
                .resolve_list_write(&config.file)
                .map_err(place_error)?;
            let old = read_config_file(places, &path)?;
            let mut text = old.clone().unwrap_or_default();
            for (key, value) in keys {
                text = ini::set(&text, key, value);
            }
            let changed = old.as_deref() != Some(text.as_str());
            if changed && (!text.is_empty() || old.is_some()) {
                write_config_file(places, &path, &text)?;
            }
        }
        Ok(())
    }

    fn values_set(&self, params: &Value) -> Result<Value> {
        if params.get("scope").and_then(Value::as_str) != Some("game") {
            return Err(invalid("scope must be game."));
        }
        let changes = params
            .get("values")
            .and_then(Value::as_object)
            .ok_or_else(|| invalid("values must be an object."))?;
        let mut state = read_state(&self.state_dir);
        let device = self.stored_device();

        enum FileChange {
            Choice(usize),
            Raw,
            ResetDefaults,
        }
        let mut option_changes: Vec<(String, Option<bool>)> = Vec::new();
        let mut args_changes: Vec<(String, Option<String>)> = Vec::new();
        let mut file_changes: Vec<(&Setting, FileChange)> = Vec::new();

        for (key, raw) in changes {
            if let Some(option) = self.recomp.prepare.as_ref().and_then(|prepare| {
                prepare
                    .options
                    .iter()
                    .filter(|option| option_visible(option, &device))
                    .find(|option| self.option_page_id(option) == *key)
            }) {
                if raw.is_null() {
                    option_changes.push((option.id.clone(), None));
                } else if let Some(value) = raw.as_bool() {
                    if option_locked(option) && !value {
                        return Err(invalid("This setup option is required."));
                    }
                    option_changes.push((option.id.clone(), Some(value)));
                } else {
                    return Err(invalid(format!("Invalid value for {key}.")));
                }
                continue;
            }
            let setting = self
                .recomp
                .settings
                .iter()
                .find(|setting| setting.id == *key)
                .ok_or_else(|| invalid(format!("Unknown item {key}.")))?;
            if setting.in_file == "args" {
                if raw.is_null() {
                    args_changes.push((setting.id.clone(), None));
                } else if let Some(value) = raw.as_str() {
                    let values = choice_values(setting);
                    if !values.iter().any(|candidate| candidate == value) {
                        return Err(invalid(format!("Invalid value for {key}.")));
                    }
                    args_changes.push((setting.id.clone(), Some(value.to_string())));
                } else {
                    return Err(invalid(format!("Invalid value for {key}.")));
                }
            } else if raw.is_null() {
                file_changes.push((setting, FileChange::ResetDefaults));
            } else if let Some(value) = raw.as_str() {
                let values = choice_values(setting);
                if let Some(index) = values.iter().position(|candidate| candidate == value) {
                    file_changes.push((setting, FileChange::Choice(index)));
                } else {
                    let (_, current) = self.setting_matching(setting, &self.places, &state);
                    if current == value {
                        file_changes.push((setting, FileChange::Raw));
                    } else {
                        return Err(invalid(format!("Invalid value for {key}.")));
                    }
                }
            } else {
                return Err(invalid(format!("Invalid value for {key}.")));
            }
        }

        let mut state_changed = false;
        for (id, value) in option_changes {
            match value {
                Some(value) => {
                    state.options.insert(id, value);
                }
                None => {
                    state.options.remove(&id);
                }
            }
            state_changed = true;
        }
        for (id, value) in args_changes {
            match value {
                Some(value) => {
                    state.values.insert(id, value);
                }
                None => {
                    state.values.remove(&id);
                }
            }
            state_changed = true;
        }
        for (setting, change) in file_changes {
            let keys = match change {
                FileChange::Choice(index) => &setting.choices[index].set,
                FileChange::Raw => continue,
                FileChange::ResetDefaults => &setting.defaults,
            };
            self.write_setting_keys(setting, keys, &self.places)?;
        }
        if state_changed {
            save_state(&self.state_dir, &state).map_err(|error| {
                adapter_error(
                    "recomp-state-write",
                    format!("The recomp state could not be saved: {error}"),
                )
            })?;
        }
        let values = self.current_values(&self.places, &state);
        Ok(json!({"values": values}))
    }

    fn apply_configs(&self, places: &Places) -> Result<()> {
        for config in &self.recomp.config {
            if config.format != ConfigFormat::Ini {
                continue;
            }
            let path = places
                .resolve_list_write(&config.file)
                .map_err(place_error)?;
            let old = read_config_file(places, &path)?;
            let existed = old.is_some();
            let mut text = old.clone().unwrap_or_default();
            if !existed {
                for (key, value) in &config.new {
                    check_ini_value(key, value)?;
                    text = ini::set(&text, key, value);
                }
            }
            for (key, value) in &config.ensure {
                let current = ini::get(&text, key);
                if current
                    .as_deref()
                    .is_none_or(|value| value.trim().is_empty())
                {
                    check_ini_value(key, value)?;
                    text = ini::set(&text, key, value);
                }
            }
            for (key, value) in &config.always {
                check_ini_value(key, value)?;
                text = ini::set(&text, key, value);
            }
            if let Some(key) = &config.game_path
                && let Some(input) = places.inputs.get("game")
            {
                let value = input.to_string_lossy();
                check_ini_value(key, &value)?;
                text = ini::set(&text, key, &value);
            }
            let changed = old.as_deref() != Some(text.as_str());
            if changed && (!text.is_empty() || existed) {
                write_config_file(places, &path, &text)?;
            }
        }
        Ok(())
    }

    fn job_plan(&self, params: &Value) -> Result<Value> {
        let action = params
            .pointer("/params/action")
            .and_then(Value::as_str)
            .or_else(|| params.get("job").and_then(Value::as_str));
        if !matches!(action, Some("build" | "rebuild")) {
            return Err(invalid("Only the build action is planned for a recomp."));
        }
        let prepare = self.recomp.prepare.as_ref().ok_or_else(|| {
            adapter_error(
                "recomp-no-linux-build",
                "This recomp has no Linux build program.",
            )
        })?;
        let mut places = self.places.clone();
        places.inputs = parse_inputs(params.pointer("/params/inputs"));
        let device = self.device_from_params(params);
        let program = self
            .select_program(&prepare.program, &places)?
            .ok_or_else(|| {
                adapter_error(
                    "recomp-no-linux-build",
                    "No Linux build program is in this recomp release.",
                )
            })?;
        let state = read_state(&self.state_dir);
        let mut argv = vec![program.path];
        for arg in &prepare.args {
            if let Some(value) = self.resolve_template(arg, &places, "xbox")? {
                argv.push(value);
            }
        }
        for option in &prepare.options {
            if !option_visible(option, &device) {
                continue;
            }
            if option.required && option.license.is_some() && !option_ticked(option, &state) {
                return Err(adapter_error(
                    "recomp-required-option",
                    format!("{} is required before setup can run.", option.label),
                ));
            }
            if !option_ticked(option, &state) {
                continue;
            }
            for arg in &option.args {
                if let Some(value) = self.resolve_template(arg, &places, "xbox")? {
                    argv.push(value);
                }
            }
        }
        let mut env = BTreeMap::new();
        for (key, value) in &prepare.env {
            if key.starts_with("RECOMPLAUNCHER_") {
                continue;
            }
            if let Some(value) = self.resolve_template(value, &places, "xbox")? {
                env.insert(key.clone(), value);
            }
        }
        env.extend(program.env);
        for (key, value) in self.base_env(&places) {
            env.insert(key, value);
        }
        let mut done = Vec::new();
        for entry in &prepare.done {
            if let Some(path) = write_place_or_drop(&places, entry, "done file")? {
                done.push(path.to_string_lossy().into_owned());
            }
        }
        let label = prepare
            .label
            .as_deref()
            .map(one_line)
            .filter(|label| !label.is_empty())
            .map(|label| truncate_chars(&label, 80))
            .unwrap_or_else(|| "Build the game files".to_string());
        let install = places.install.to_string_lossy().into_owned();
        let data = places.data.to_string_lossy().into_owned();
        Ok(json!({
            "label": label,
            "steps": ["Building"],
            "argv": argv,
            "env": env,
            "cwd": install,
            "writable": [install.clone(), data],
            "admission": {
                "blocks_launch": true,
                "pauses_while_playing": false,
                "runs_while_playing": false,
                "counts_against_downloads": false
            },
            "notify": {"completed": true, "failed": true},
            "changes_software": true,
            "resumable": false,
            "cleanup": false,
            "progress": "lines",
            "done": done
        }))
    }

    fn launch_plan(&self, params: &Value) -> Result<Value> {
        let mut places = self.places.clone();
        places.inputs = parse_inputs(params.get("inputs"));
        self.apply_configs(&places)?;
        let start = self.recomp.start.as_ref().ok_or_else(|| {
            adapter_error(
                "recomp-no-linux-build",
                "This recomp has no Linux game program.",
            )
        })?;
        let program = self
            .select_program(&start.program, &places)?
            .ok_or_else(|| {
                adapter_error(
                    "recomp-no-linux-build",
                    "No Linux game program is in this recomp release.",
                )
            })?;
        let dualsense = params
            .get("controllers")
            .and_then(Value::as_array)
            .is_some_and(|list| {
                list.iter()
                    .any(|controller| controller.as_str() == Some("dualsense"))
            });
        let pad = if dualsense { "playstation" } else { "xbox" };
        // LaunchParams has no TV flag yet; a TV flag would refine this for a local TV play.
        let mode = if params.get("play").and_then(Value::as_str) == Some("stream") {
            "bigpicture"
        } else {
            "desktop"
        };
        let state = read_state(&self.state_dir);
        let mut argv = vec![program.path];
        for arg in &start.args {
            if let Some(value) = self.resolve_template(arg, &places, pad)? {
                argv.push(value);
            }
        }
        for setting in &self.recomp.settings {
            if setting.in_file != "args" {
                continue;
            }
            let values = choice_values(setting);
            let current = state
                .values
                .get(&setting.id)
                .filter(|value| values.contains(value))
                .cloned()
                .unwrap_or_else(|| values.first().cloned().unwrap_or_default());
            if let Some(index) = values.iter().position(|value| *value == current)
                && let Some(choice) = setting.choices.get(index)
            {
                for arg in &choice.args {
                    if let Some(value) = self.resolve_template(arg, &places, pad)? {
                        argv.push(value);
                    }
                }
            }
        }
        let mut env = BTreeMap::new();
        for (key, value) in &start.env {
            if key.starts_with("RECOMPLAUNCHER_") {
                continue;
            }
            if let Some(value) = self.resolve_template(value, &places, pad)? {
                env.insert(key.clone(), value);
            }
        }
        env.extend(program.env);
        for (key, value) in self.base_env(&places) {
            env.insert(key, value);
        }
        env.insert("RECOMPLAUNCHER_MODE".into(), mode.into());
        env.insert("RECOMPLAUNCHER_PAD".into(), pad.into());
        let mut exit_codes = Map::new();
        for (code, message) in self.recomp.exit_codes.iter().take(32) {
            exit_codes.insert(code.to_string(), json!(message));
        }
        let mut saves = Vec::new();
        for save in self.recomp.saves.iter().take(16) {
            if let Some(path) = write_place_or_drop(&places, &save.path, "save")? {
                saves.push(path.to_string_lossy().into_owned());
            }
        }
        let install = places.install.to_string_lossy().into_owned();
        let data = places.data.to_string_lossy().into_owned();
        Ok(json!({
            "argv": argv,
            "env": env,
            "cwd": install,
            "writable": [install, data],
            "exit_codes": exit_codes,
            "saves": saves
        }))
    }

    fn job_finished(&self, params: &Value) -> Result<Value> {
        if params.get("outcome").and_then(Value::as_str) == Some("completed") {
            let mut state = read_state(&self.state_dir);
            if state.stale {
                state.stale = false;
                save_state(&self.state_dir, &state).map_err(|error| {
                    adapter_error(
                        "recomp-state-write",
                        format!("The recomp state could not be saved: {error}"),
                    )
                })?;
            }
        }
        Ok(json!({}))
    }

    fn session_started(&self) -> Result<Value> {
        let Some(name) = self.places.install.file_name() else {
            return Ok(json!({}));
        };
        let mut sibling = name.to_os_string();
        sibling.push(".previous-release");
        let previous = self.places.install.with_file_name(sibling);
        let marker = previous.join(".mygs-recomp");
        let expected = read_state(&self.state_dir).repository;
        let owned = expected.as_deref().is_some_and(|identity| {
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&marker)
                .ok()
                .filter(|file| file.metadata().is_ok_and(|meta| meta.is_file()))
                .is_some_and(|file| {
                    let mut text = String::new();
                    file.take(1024).read_to_string(&mut text).is_ok() && text.trim() == identity
                })
        });
        match fs::symlink_metadata(&previous) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() && owned => {
                if let Err(error) = fs::remove_dir_all(&previous) {
                    mygs_library::log::line(
                        "recomp",
                        &format!("previous release could not be removed: {error}"),
                    );
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => mygs_library::log::line(
                "recomp",
                &format!("previous release could not be read: {}", error.kind()),
            ),
        }
        Ok(json!({}))
    }
}

fn refused_device_text(value: &Value) -> String {
    let field = |name: &str| value.get(name).and_then(Value::as_str).unwrap_or("-");
    format!(
        "device facts refused: vendor={} os={} cpu_level={}",
        field("gpu_vendor"),
        field("os"),
        field("cpu_level")
    )
}

fn log_refused_device(value: &Value) {
    mygs_library::log::line("recomp", &refused_device_text(value));
}

impl Builtin for Reader {
    fn hello(&self, params: &Value) -> Hello {
        if let Some(value) = params.get("device") {
            match serde_json::from_value::<DeviceFacts>(value.clone()) {
                Ok(device) if device.validate().is_ok() => {
                    *self.device.lock().unwrap_or_else(|e| e.into_inner()) = Some(device);
                }
                _ => log_refused_device(value),
            }
        }
        Hello {
            protocol: 3,
            version: self.version.clone(),
            roles: vec!["launcher".into()],
            features: ["library", "page", "values", "jobs"]
                .iter()
                .map(|feature| feature.to_string())
                .collect(),
            controllers: Vec::new(),
            metrics: Vec::new(),
            store: None,
        }
    }

    fn call(&self, method: &str, params: Value) -> BoxFuture<'_, Result<Value>> {
        let result = match method {
            "library.list" => self.library_list(),
            "inputs.check" => self.inputs_check(&params),
            "page.describe" => self.page_describe(&params),
            "values.get" => self.values_get(&params),
            "values.set" => self.values_set(&params),
            "job.plan" => self.job_plan(&params),
            "launch.plan" => self.launch_plan(&params),
            "job.finished" => self.job_finished(&params),
            "session.started" => self.session_started(),
            other => Err(adapter_error(
                "unknown-method",
                format!("unknown method {other}"),
            )),
        };
        Box::pin(async move { result })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn a_fifo_at_a_settings_path_is_refused_without_hanging() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let install = root.join("game");
        let data = root.join("game.data");
        fs::create_dir_all(&install).unwrap();
        let target = data.join("home/.config/example/settings.ini");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        let fifo = CString::new(target.as_os_str().as_bytes()).unwrap();
        let made = unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) };
        assert_eq!(made, 0, "mkfifo failed: {}", io::Error::last_os_error());
        let places = Places::new(&install, &data).unwrap();
        let (tx, rx) = mpsc::channel();
        let path = target.clone();
        std::thread::spawn(move || {
            let result = read_config_file(&places, &path);
            let _ = tx.send(result);
        });
        let result = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("reading a FIFO at a settings path hung");
        let error = result.expect_err("a FIFO settings file must be refused");
        let code = error
            .downcast_ref::<AdapterError>()
            .map(|error| error.code.as_str());
        assert_eq!(code, Some("recomp-config-unreadable"));
    }

    #[test]
    fn a_long_label_ends_where_a_part_of_it_ends() {
        for (text, label) in [
            (
                "Your game dump for Example Console 2, version 131072 (build a1b2c3d4): one .nup file, or the folder that holds it.",
                "Your game dump for Example Console 2, version 131072",
            ),
            (
                "Your Example Bros. Party disc image, NTSC 1.02 (USA): .iso, .rvz, .ciso or .gcz.",
                "Your Example Bros. Party disc image, NTSC 1.02 (USA): .iso, .rvz",
            ),
            (
                "Your Example Red ROM (.gb, or a .zip / .7z that holds it). The US English release.",
                "Your Example Red ROM (.gb, or a .zip / .7z that holds it)",
            ),
            (
                "Example Violet DLC (.nsp or .xci), e.g. The Hidden Example of Area Zero, if you own it.",
                "Example Violet DLC (.nsp or .xci)",
            ),
            (
                "Your Example ST game: the disk image \"Dogs of Example (1989)(Elite)[cr]\" of the release.",
                "Your Example ST game: the disk image",
            ),
            (
                "Your decrypted Example Mask 3D USA or European Rev 1 cartridge dump (.3ds or .cci).",
                "Your decrypted Example Mask 3D USA or European Rev 1 cartridge\u{2026}",
            ),
        ] {
            let short = short_label(text, 64);
            assert_eq!(short, label);
            assert!(short.chars().count() <= 64);
        }
        let fits = "x".repeat(64);
        assert_eq!(short_label(&fits, 64), fits);
        assert_eq!(short_label(&"\u{e9}".repeat(70), 64).chars().count(), 64);
    }

    #[test]
    fn refused_device_log_names_only_vendor_os_and_cpu_level() {
        let value = json!({
            "gpu_vendor": "voodoo",
            "gpu_name": "Secret GPU",
            "vram_mib": 8192,
            "cpu_vendor": "AuthenticAMD",
            "cpu_level": "x86_64_v3",
            "os": "CachyOS",
            "screen": [1920, 1080]
        });
        assert_eq!(
            refused_device_text(&value),
            "device facts refused: vendor=voodoo os=CachyOS cpu_level=x86_64_v3"
        );
    }

    #[test]
    fn a_linux_option_matches_a_distro_name_without_linux_in_it() {
        assert!(os_matches("CachyOS", "linux"));
        assert!(os_matches("Fedora Linux 45", "linux"));
        assert!(os_matches("Linux", "linux"));
        assert!(!os_matches("Windows 11", "linux"));
        assert!(!os_matches("macOS 15", "linux"));
        assert!(os_matches("macOS 15", "macos"));
        assert!(os_matches("Windows 11", "windows"));
        assert!(!os_matches("CachyOS", "windows"));
        assert!(!os_matches("CachyOS", ""));
    }

    #[test]
    fn a_folder_swapped_for_a_link_mid_write_cannot_redirect_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let install = root.join("game");
        let data = root.join("game.data");
        let profile = install.join("profile");
        let moved = install.join("moved");
        let outside = root.join("outside");
        fs::create_dir_all(&profile).unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let places = Places::new(&install, &data).unwrap();
        let target = profile.join("settings.ini");
        let result = write_config_file_with(&places, &target, "version=1\n", |_| {
            fs::rename(&profile, &moved).unwrap();
            symlink(&outside, &profile).unwrap();
            Ok(())
        });
        assert!(result.is_ok(), "{result:?}");
        assert!(fs::read_dir(&outside).unwrap().next().is_none());
        assert!(!outside.join("settings.ini").exists());
        assert_eq!(
            fs::read_to_string(moved.join("settings.ini")).unwrap(),
            "version=1\n"
        );
    }
}
