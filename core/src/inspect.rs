//! What a file the owner picked is, read from its header bytes: an ELF program, an AppImage,
//! a `#!` script, a Windows program or a `.desktop` shortcut. Nothing is ever run.
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::Read;
use std::os::unix::fs::{FileExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

/// The most read from a shortcut, and the first read of any file.
const HEAD: u64 = 64 * 1024;
/// The most read from a binary in all (its head and its version resource).
const BINARY_LIMIT: usize = 1024 * 1024;
/// The largest version resource read.
const VERSION_LIMIT: u32 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Inspection {
    /// "elf", "appimage", "script", "pe", "desktop" or "unknown".
    pub kind: &'static str,
    /// "native" or "windows".
    pub platform: Option<&'static str>,
    /// "x86_64", "x86" or "aarch64".
    pub arch: Option<&'static str>,
    /// The program to run (a shortcut's, for a shortcut).
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub title: String,
    /// False for a native file without the owner's exec bit.
    pub executable_bit: bool,
    /// "not-executable", "unknown-type", "shortcut-target-missing".
    pub notes: Vec<&'static str>,
}

/// Why a file was refused, for the caller's error code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Not an absolute path without `..`.
    Path,
    Missing,
    NotAFile,
    TooLarge,
    Unreadable,
    /// Not a Linux program (`fix_executable`).
    NotNative,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Path => "Choose an absolute path",
            Self::Missing => "The file is missing",
            Self::NotAFile => "Choose a regular file",
            Self::TooLarge => "The file is too large",
            Self::Unreadable => "The file cannot be read",
            Self::NotNative => "Only a Linux program can be made executable",
        })
    }
}

impl std::error::Error for Refusal {}

fn safe(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute()
            && path.as_os_str().len() <= 4096
            && path.to_str().is_some_and(|text| !text.contains('\0'))
            && !path.components().any(|c| matches!(c, Component::ParentDir)),
        Refusal::Path
    );
    Ok(())
}

/// `path` as the regular file to read: absolute, without `..`; a link is followed once and
/// its target checked the same way.
pub fn checked_file(path: &Path) -> Result<PathBuf> {
    safe(path)?;
    let meta = std::fs::symlink_metadata(path).map_err(|_| Refusal::Missing)?;
    let path = if meta.file_type().is_symlink() {
        let target = std::fs::read_link(path)?;
        let mut folded = PathBuf::new();
        for part in path
            .parent()
            .unwrap_or(Path::new("/"))
            .join(target)
            .components()
        {
            match part {
                Component::ParentDir => {
                    folded.pop();
                }
                Component::CurDir => {}
                other => folded.push(other),
            }
        }
        safe(&folded)?;
        folded
    } else {
        path.to_owned()
    };
    ensure!(
        std::fs::symlink_metadata(&path)
            .map_err(|_| Refusal::Missing)?
            .is_file(),
        Refusal::NotAFile
    );
    Ok(path)
}

fn open(path: &Path) -> Result<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .map_err(|_| Refusal::Unreadable)?;
    ensure!(file.metadata()?.is_file(), Refusal::NotAFile);
    Ok(file)
}

/// The bytes of the regular file at `path` (checked like `checked_file`), when it holds at
/// most `limit` of them.
pub fn read_file(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = open(&checked_file(path)?)?;
    ensure!(file.metadata()?.len() <= limit, Refusal::TooLarge);
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, Refusal::TooLarge);
    Ok(bytes)
}

fn le16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// The machine of a PE image: `MZ`, then a valid `PE\0\0` where the header says.
fn pe_machine(head: &[u8]) -> Option<u16> {
    let pe = le32(head.strip_prefix(b"MZ").map(|_| head)?, 0x3c)? as usize;
    (head.get(pe..pe.checked_add(4)?)? == b"PE\0\0").then(|| le16(head, pe + 4))?
}

/// `ProductName` from a PE image's version resource. `read(offset, length)` reads the file;
/// every offset and count comes from the file and is bounded here.
fn pe_product_name(
    head: &[u8],
    read: &mut dyn FnMut(u64, usize) -> Option<Vec<u8>>,
) -> Option<String> {
    let coff = le32(head, 0x3c)? as usize + 4;
    let sections = usize::from(le16(head, coff + 2)?).min(96);
    let optional = coff + 20;
    let directories = optional
        + match le16(head, optional)? {
            0x10b => 96,
            0x20b => 112,
            _ => return None,
        };
    if le32(head, directories - 4)? < 3 {
        return None;
    }
    let table = optional + usize::from(le16(head, coff + 16)?);
    let offset_of = |rva: u32| {
        (0..sections).find_map(|index| {
            let section = table + index * 40;
            let size = le32(head, section + 8)?.max(le32(head, section + 16)?);
            let start = le32(head, section + 12)?;
            (rva >= start && rva - start < size)
                .then(|| le32(head, section + 20))?
                .map(|raw| u64::from(raw) + u64::from(rva - start))
        })
    };
    // The resource directory is index 2.
    let base = offset_of(le32(head, directories + 16)?)?;
    // One directory level: the entry with id `want` (any entry when `None`).
    let mut entry = |at: u32, want: Option<u32>| {
        let at = base + u64::from(at & 0x7fff_ffff);
        let header = read(at, 16)?;
        let count = (usize::from(le16(&header, 12)?) + usize::from(le16(&header, 14)?)).min(64);
        let entries = read(at + 16, count * 8)?;
        (0..count).find_map(|index| {
            let id = le32(&entries, index * 8)?;
            want.is_none_or(|want| id == want)
                .then(|| le32(&entries, index * 8 + 4))?
        })
    };
    // Type RT_VERSION (16), then its first name, then its first language.
    let kind = entry(0, Some(16)).filter(|next| next >> 31 == 1)?;
    let name = entry(kind, None).filter(|next| next >> 31 == 1)?;
    let leaf = entry(name, None).filter(|next| next >> 31 == 0)?;
    let data = read(base + u64::from(leaf), 16)?;
    let size = le32(&data, 4)?.min(VERSION_LIMIT) as usize;
    let version = read(offset_of(le32(&data, 0)?)?, size)?;
    let key: Vec<u8> = "ProductName\0"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let found = version.windows(key.len()).position(|w| w == key)?;
    // The value follows its key, padded to four bytes.
    let start = (found + key.len() + 3) & !3;
    let units: Vec<u16> = version
        .get(start..)?
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|unit| *unit != 0)
        .take(200)
        .collect();
    let name = String::from_utf16(&units).ok()?;
    let name = name.trim();
    (!name.is_empty() && !name.chars().any(char::is_control)).then(|| name.to_owned())
}

/// What a file's bytes say it is.
struct Probe {
    kind: &'static str,
    platform: Option<&'static str>,
    arch: Option<&'static str>,
    executable_bit: bool,
    product: Option<String>,
    /// The entry of a shortcut.
    entry: Option<BTreeMap<String, String>>,
}

fn probe(path: &Path) -> Result<Probe> {
    probe_file(&open(path)?)
}

fn probe_file(file: &std::fs::File) -> Result<Probe> {
    let meta = file.metadata()?;
    let mut head = Vec::new();
    file.take(HEAD).read_to_end(&mut head)?;
    let owner_exec = meta.permissions().mode() & 0o100 != 0;
    let mut probe = Probe {
        kind: "unknown",
        platform: None,
        arch: None,
        executable_bit: owner_exec,
        product: None,
        entry: None,
    };
    let entry = (meta.len() <= HEAD)
        .then(|| std::str::from_utf8(&head).ok().and_then(desktop_entry))
        .flatten();
    if entry.is_some() {
        probe.kind = "desktop";
        probe.entry = entry;
    } else if head.starts_with(b"\x7fELF") {
        let appimage = matches!(head.get(8..11), Some(b"AI\x02" | b"AI\x01"));
        probe.kind = if appimage { "appimage" } else { "elf" };
        probe.platform = Some("native");
        let machine = head.get(18..20).map(|bytes| match head[5] {
            2 => u16::from_be_bytes([bytes[0], bytes[1]]),
            _ => u16::from_le_bytes([bytes[0], bytes[1]]),
        });
        probe.arch = match machine {
            Some(62) => Some("x86_64"),
            Some(3) => Some("x86"),
            Some(183) => Some("aarch64"),
            _ => None,
        };
    } else if head.starts_with(b"#!") {
        probe.kind = "script";
        probe.platform = Some("native");
    } else if let Some(machine) = pe_machine(&head) {
        probe.kind = "pe";
        probe.platform = Some("windows");
        probe.arch = match machine {
            0x8664 => Some("x86_64"),
            0x14c => Some("x86"),
            0xaa64 => Some("aarch64"),
            _ => None,
        };
        // Wine needs no exec bit.
        probe.executable_bit = true;
        let mut budget = BINARY_LIMIT - head.len();
        probe.product = pe_product_name(&head, &mut |offset, length| {
            budget = budget.checked_sub(length)?;
            let mut bytes = vec![0; length];
            file.read_exact_at(&mut bytes, offset).ok()?;
            Some(bytes)
        });
    }
    Ok(probe)
}

/// The keys of the `[Desktop Entry]` group, when the text's first group is that one.
fn desktop_entry(text: &str) -> Option<BTreeMap<String, String>> {
    let mut lines = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'));
    if lines.next()? != "[Desktop Entry]" {
        return None;
    }
    let mut keys = BTreeMap::new();
    for line in lines.take_while(|line| !line.starts_with('[')) {
        if let Some((key, value)) = line.split_once('=') {
            keys.entry(key.trim_end().to_owned())
                .or_insert_with(|| unescape(value.trim_start()));
        }
    }
    Some(keys)
}

/// A desktop entry string: `\s`, `\n`, `\t`, `\r` and `\\`.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => out.extend(['\\', other]),
            None => out.push('\\'),
        }
    }
    out
}

/// An `Exec` value as arguments by the desktop entry quoting rules, field codes (`%f`,
/// `%U` ...) dropped. `None` for an unclosed quote.
fn split_exec(exec: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut current = String::new();
    let (mut open, mut quoted, mut code) = (false, false, false);
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted => quoted = false,
            '"' => (quoted, open) = (true, true),
            '\\' if quoted => match chars.next_if(|next| matches!(next, '"' | '`' | '$' | '\\')) {
                Some(escaped) => current.push(escaped),
                None => current.push('\\'),
            },
            '%' if !quoted => {
                open = true;
                // A `%` before a space or at the end is a plain percent sign.
                match chars.next_if(|next| !next.is_whitespace()) {
                    Some('%') | None => current.push('%'),
                    Some(_) => code = true,
                }
            }
            c if c.is_whitespace() && !quoted => {
                // An argument that was only a field code is dropped, never passed empty.
                if open && !(code && current.is_empty()) {
                    args.push(std::mem::take(&mut current));
                }
                (open, code) = (false, false);
            }
            c => {
                open = true;
                current.push(c);
            }
        }
    }
    if quoted {
        return None;
    }
    if open && !(code && current.is_empty()) {
        args.push(current);
    }
    Some(args)
}

const EXTENSIONS: [&str; 10] = [
    "exe", "appimage", "sh", "x86_64", "x86", "bin", "desktop", "py", "run", "bat",
];
const ARCH_WORDS: [&str; 14] = [
    "x86", "x64", "amd64", "i386", "i686", "aarch64", "arm64", "win64", "win32", "linux",
    "linux64", "windows", "x8664", "64bit",
];
/// File and folder names that say nothing about the game.
const GENERIC: [&str; 18] = [
    "game", "start", "run", "launch", "launcher", "play", "main", "app", "apprun", "bin", "bin64",
    "binaries", "x64", "x86", "win64", "win32", "linux", "shipping",
];

fn version_like(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    let digit = |text: &str| text.starts_with(|c: char| c.is_ascii_digit());
    ARCH_WORDS.contains(&lower.as_str())
        || lower.strip_prefix('v').is_some_and(digit)
        || (digit(&lower) && lower.contains('.'))
}

/// A file or folder name as a title: without its extension, a trailing `(1)` and a
/// version-like tail (`-v1.0.0-rc.2-x86_64`, `_x64`), `CamelCase`, `-` and `_` as words.
pub fn clean_title(name: &str) -> String {
    let mut stem = name.trim();
    if let Some((rest, extension)) = stem.rsplit_once('.')
        && !rest.is_empty()
        && EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
    {
        stem = rest;
    }
    // "(1)", a download's copy mark.
    while let Some(rest) = stem.trim_end().strip_suffix(')')
        && let Some((rest, number)) = rest.rsplit_once('(')
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
    {
        stem = rest;
    }
    let words: Vec<&str> = stem
        .split(|c: char| matches!(c, '-' | '_') || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect();
    let kept = words
        .iter()
        .skip(1)
        .position(|word| version_like(word))
        .map_or(words.len(), |at| at + 1);
    let mut title = String::new();
    for word in &words[..kept] {
        if !title.is_empty() {
            title.push(' ');
        }
        let chars: Vec<char> = word.chars().collect();
        for (at, &c) in chars.iter().enumerate() {
            // "LongshotLauncher" and "HTMLParser" split before the capital that starts a word.
            let starts = at > 0
                && c.is_uppercase()
                && (chars[at - 1].is_lowercase()
                    || (chars[at - 1].is_uppercase()
                        && chars.get(at + 1).is_some_and(|next| next.is_lowercase())));
            if starts {
                title.push(' ');
            }
            title.push(c);
        }
    }
    if title.is_empty() {
        stem.trim().to_owned()
    } else {
        title
    }
}

/// The title guessed from a program's path: its file name, or the nearest folder's when
/// the names say nothing ("game.exe", "bin").
fn path_title(path: &Path) -> String {
    let names: Vec<String> = path
        .ancestors()
        .take(4)
        .filter_map(|part| part.file_name()?.to_str())
        .map(clean_title)
        .collect();
    names
        .iter()
        .find(|name| !GENERIC.contains(&name.replace(' ', "").to_lowercase().as_str()))
        .or(names.first())
        .cloned()
        .unwrap_or_default()
}

fn parent(path: &Path) -> PathBuf {
    path.parent().unwrap_or(Path::new("/")).to_owned()
}

/// Inspect `path`, looking a shortcut's bare program name up in `$PATH`.
pub fn inspect(path: &Path) -> Result<Inspection> {
    let dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    inspect_with(path, &dirs)
}

/// `inspect` with the folders a shortcut's bare program name is looked up in.
pub fn inspect_with(path: &Path, path_dirs: &[PathBuf]) -> Result<Inspection> {
    let found = probe(&checked_file(path)?)?;
    let mut inspection = Inspection {
        kind: found.kind,
        platform: found.platform,
        arch: found.arch,
        executable: path.to_owned(),
        args: Vec::new(),
        cwd: parent(path),
        title: found.product.unwrap_or_else(|| path_title(path)),
        executable_bit: found.executable_bit,
        notes: Vec::new(),
    };
    if let Some(entry) = found.entry {
        shortcut(&mut inspection, &entry, path_dirs);
    } else if found.kind == "unknown" {
        inspection.notes.push("unknown-type");
    }
    if inspection.platform == Some("native") && !inspection.executable_bit {
        inspection.notes.push("not-executable");
    }
    Ok(inspection)
}

/// Fill `inspection` (of the shortcut file itself) from its entry.
fn shortcut(inspection: &mut Inspection, entry: &BTreeMap<String, String>, dirs: &[PathBuf]) {
    let key = |name: &str| {
        entry
            .get(name)
            .map(|value| value.trim())
            .filter(|v| !v.is_empty())
    };
    let name = key("Name").map(str::to_owned);
    inspection.executable_bit = false;
    let argv = key("Exec").and_then(split_exec).unwrap_or_default();
    let Some((program, args)) = argv.split_first() else {
        inspection.notes.push("unknown-type");
        inspection.title = name.unwrap_or_else(|| inspection.title.clone());
        return;
    };
    let program = Path::new(program);
    // `env VAR=x program` (or a relative path) is not guessed at.
    let bare = program.components().count() == 1;
    if program.file_name().is_some_and(|name| name == "env") || (!bare && safe(program).is_err()) {
        inspection.notes.push("unknown-type");
        inspection.title = name.unwrap_or_else(|| inspection.title.clone());
        return;
    }
    let resolved = if bare {
        key("TryExec")
            .map(PathBuf::from)
            .filter(|path| safe(path).is_ok() && path.file_name() == program.file_name())
            .or_else(|| {
                dirs.iter()
                    .filter(|dir| dir.is_absolute())
                    .map(|dir| dir.join(program))
                    .find(|candidate| candidate.is_file())
            })
    } else {
        Some(program.to_owned())
    };
    inspection.args = args.to_vec();
    inspection.executable = resolved.clone().unwrap_or_else(|| program.to_owned());
    if let Some(target) = &resolved {
        inspection.cwd = parent(target);
    }
    if let Some(cwd) = key("Path")
        .map(PathBuf::from)
        .filter(|path| safe(path).is_ok())
    {
        inspection.cwd = cwd;
    }
    inspection.title = name.unwrap_or_else(|| path_title(&inspection.executable));
    let target = resolved
        .as_deref()
        .and_then(|target| checked_file(target).ok())
        .and_then(|target| probe(&target).ok());
    match target {
        None => inspection.notes.push("shortcut-target-missing"),
        // A shortcut to a shortcut, or to a file of no known type.
        Some(target) if target.platform.is_none() => inspection.notes.push("unknown-type"),
        Some(target) => {
            inspection.platform = target.platform;
            inspection.arch = target.arch;
            inspection.executable_bit = target.executable_bit;
        }
    }
}

/// Set the owner's exec bit on a native program (ELF, AppImage or script).
pub fn fix_executable(path: &Path) -> Result<()> {
    // One descriptor: the file probed is the file changed.
    let file = open(&checked_file(path)?)?;
    ensure!(
        probe_file(&file)?.platform == Some("native"),
        Refusal::NotNative
    );
    let mode = file.metadata()?.permissions().mode();
    file.set_permissions(std::fs::Permissions::from_mode(mode | 0o100))
        .context("The file cannot be made executable")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(path: &Path, bytes: &[u8], mode: u32) {
        fs::write(path, bytes).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn elf(machine: u16, appimage: bool) -> Vec<u8> {
        let mut bytes = vec![0x7f, b'E', b'L', b'F', 2, 1, 1, 0];
        bytes.extend(if appimage { *b"AI\x02" } else { [0; 3] });
        bytes.resize(18, 0);
        bytes.extend(machine.to_le_bytes());
        bytes.resize(64, 0);
        bytes
    }

    /// A PE32+ image with one `.rsrc` section holding a version resource with `product`.
    fn pe(machine: u16, product: Option<&str>) -> Vec<u8> {
        let mut image = vec![0u8; 0x400];
        image[..2].copy_from_slice(b"MZ");
        image[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        image[0x80..0x84].copy_from_slice(b"PE\0\0");
        let coff = 0x84;
        image[coff..coff + 2].copy_from_slice(&machine.to_le_bytes());
        image[coff + 2..coff + 4].copy_from_slice(&1u16.to_le_bytes());
        image[coff + 16..coff + 18].copy_from_slice(&240u16.to_le_bytes());
        let optional = coff + 20;
        image[optional..optional + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        image[optional + 108..optional + 112].copy_from_slice(&16u32.to_le_bytes());
        // Resource directory: RVA 0x2000.
        image[optional + 128..optional + 132].copy_from_slice(&0x2000u32.to_le_bytes());
        let section = optional + 240;
        image[section..section + 5].copy_from_slice(b".rsrc");
        for (at, value) in [(8, 0x1000u32), (12, 0x2000), (16, 0x400), (20, 0x400)] {
            image[section + at..section + at + 4].copy_from_slice(&value.to_le_bytes());
        }
        let Some(product) = product else {
            return image;
        };
        let mut rsrc = vec![0u8; 0x400];
        // Three directory levels of one id entry each, then the data entry.
        for (at, id, next) in [
            (0usize, 16u32, 0x8000_0020u32),
            (0x20, 1, 0x8000_0040),
            (0x40, 1033, 0x60),
        ] {
            rsrc[at + 14..at + 16].copy_from_slice(&1u16.to_le_bytes());
            rsrc[at + 16..at + 20].copy_from_slice(&id.to_le_bytes());
            rsrc[at + 20..at + 24].copy_from_slice(&next.to_le_bytes());
        }
        rsrc[0x60..0x64].copy_from_slice(&0x2100u32.to_le_bytes());
        rsrc[0x64..0x68].copy_from_slice(&0x200u32.to_le_bytes());
        let utf16 =
            |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        // One String entry: 6 bytes of lengths, the key, padding, the value.
        let mut entry = vec![0u8; 6];
        entry.extend(utf16("ProductName\0"));
        entry.extend([0, 0]);
        entry.extend(utf16(product));
        entry.extend([0, 0]);
        rsrc[0x100..0x100 + entry.len()].copy_from_slice(&entry);
        image.extend(rsrc);
        image
    }

    #[test]
    fn headers_decide_the_kind_platform_and_arch() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        write(&at("Celeste"), &elf(62, false), 0o755);
        write(&at("old-game.x86"), &elf(3, false), 0o644);
        write(&at("start.sh"), b"#!/bin/sh\nexec ./game\n", 0o755);
        write(&at("Hades.exe"), &pe(0x8664, Some("Hades II")), 0o644);
        write(&at("Tool_x64.exe"), &pe(0x14c, None), 0o644);
        write(&at("notes.txt"), b"MZ but not a program", 0o644);

        let celeste = inspect_with(&at("Celeste"), &[]).unwrap();
        assert_eq!(
            (celeste.kind, celeste.platform, celeste.arch),
            ("elf", Some("native"), Some("x86_64"))
        );
        assert_eq!(celeste.title, "Celeste");
        assert_eq!(celeste.executable, at("Celeste"));
        assert_eq!(celeste.cwd, dir.path());
        assert!(celeste.executable_bit && celeste.notes.is_empty() && celeste.args.is_empty());

        let old = inspect_with(&at("old-game.x86"), &[]).unwrap();
        assert_eq!((old.kind, old.arch), ("elf", Some("x86")));
        assert_eq!(old.title, "old game");
        assert!(!old.executable_bit);
        assert_eq!(old.notes, ["not-executable"]);

        let script = inspect_with(&at("start.sh"), &[]).unwrap();
        assert_eq!(
            (script.kind, script.platform, script.arch),
            ("script", Some("native"), None)
        );
        // "start" says nothing: the folder's name is the title.
        assert_eq!(
            script.title,
            clean_title(dir.path().file_name().unwrap().to_str().unwrap())
        );

        let hades = inspect_with(&at("Hades.exe"), &[]).unwrap();
        assert_eq!(
            (hades.kind, hades.platform, hades.arch),
            ("pe", Some("windows"), Some("x86_64"))
        );
        assert_eq!(hades.title, "Hades II");
        assert!(hades.executable_bit && hades.notes.is_empty());

        let tool = inspect_with(&at("Tool_x64.exe"), &[]).unwrap();
        assert_eq!(
            (tool.kind, tool.arch, tool.title.as_str()),
            ("pe", Some("x86"), "Tool")
        );

        let notes = inspect_with(&at("notes.txt"), &[]).unwrap();
        assert_eq!((notes.kind, notes.platform), ("unknown", None));
        assert_eq!(notes.notes, ["unknown-type"]);
    }

    #[test]
    fn a_shortcut_gives_its_program_arguments_folder_and_name() {
        let dir = tempfile::tempdir().unwrap();
        let games = dir.path().join("Games/longshot");
        fs::create_dir_all(&games).unwrap();
        let image = games.join("LongshotLauncher-v1.0.0-rc.2-x86_64.AppImage");
        write(&image, &elf(62, true), 0o755);
        let shortcut = dir.path().join("longshot.desktop");
        let entry = format!(
            "#!/usr/bin/env xdg-open\n[Desktop Entry]\nType=Application\nName=Longshot\n\
             Name[de]=Weitschuss\nExec=\"{}\" --play %U\nIcon=longshot\n\n[Desktop Action x]\n\
             Exec=other\n",
            image.display()
        );
        write(&shortcut, entry.as_bytes(), 0o644);
        let found = inspect_with(&shortcut, &[]).unwrap();
        assert_eq!(
            (found.kind, found.platform, found.arch),
            ("desktop", Some("native"), Some("x86_64"))
        );
        assert_eq!(found.executable, image);
        assert_eq!(found.args, ["--play"]);
        assert_eq!(found.cwd, games);
        assert_eq!(found.title, "Longshot");
        assert!(found.executable_bit && found.notes.is_empty());

        let direct = inspect_with(&image, &[]).unwrap();
        assert_eq!(
            (direct.kind, direct.title.as_str()),
            ("appimage", "Longshot Launcher")
        );

        // Path= is the folder; a bare name is found in the given folders; no Name: the file's.
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        write(&bin.join("supertux2"), &elf(183, false), 0o755);
        write(
            &shortcut,
            format!(
                "[Desktop Entry]\nExec=supertux2 --fullscreen %f\nPath={}\n",
                games.display()
            )
            .as_bytes(),
            0o644,
        );
        let found = inspect_with(&shortcut, std::slice::from_ref(&bin)).unwrap();
        assert_eq!(found.executable, bin.join("supertux2"));
        assert_eq!(
            (found.args.as_slice(), found.arch),
            (&["--fullscreen".to_owned()][..], Some("aarch64"))
        );
        assert_eq!(
            (found.cwd.as_path(), found.title.as_str()),
            (games.as_path(), "supertux2")
        );

        // Not found anywhere, an env prefix, no Exec, an unclosed quote.
        let missing = inspect_with(&shortcut, &[]).unwrap();
        assert_eq!(
            (missing.platform, missing.notes.as_slice()),
            (None, &["shortcut-target-missing"][..])
        );
        assert!(!missing.executable_bit);
        for exec in [
            "Exec=env WINEDEBUG=-all wine game.exe\n",
            "",
            "Exec=\"/bin/sh\n",
        ] {
            write(
                &shortcut,
                format!("[Desktop Entry]\nName=X\n{exec}").as_bytes(),
                0o644,
            );
            let refused = inspect_with(&shortcut, std::slice::from_ref(&bin)).unwrap();
            assert_eq!(refused.notes, ["unknown-type"], "{exec}");
            assert_eq!(
                (refused.kind, refused.platform, refused.title.as_str()),
                ("desktop", None, "X")
            );
            assert_eq!(refused.executable, shortcut);
        }
        // A Windows program behind a shortcut.
        write(&games.join("game.exe"), &pe(0x8664, None), 0o644);
        write(
            &shortcut,
            format!("[Desktop Entry]\nExec={}/game.exe\n", games.display()).as_bytes(),
            0o644,
        );
        let windows = inspect_with(&shortcut, &[]).unwrap();
        assert_eq!(
            (windows.kind, windows.platform),
            ("desktop", Some("windows"))
        );
        assert_eq!(windows.title, "longshot");
    }

    #[test]
    fn exec_quoting_and_field_codes() {
        let split = |exec: &str| split_exec(exec).unwrap();
        assert_eq!(split("game --play"), ["game", "--play"]);
        assert_eq!(
            split(r#""/opt/My Game/run" "a \"b\" \$c \\d" e"#),
            ["/opt/My Game/run", r#"a "b" $c \d"#, "e"]
        );
        assert_eq!(
            split("game %f %F %u %U %i %c %k --x=%%1 --file=%f \"\""),
            ["game", "--x=%1", "--file=", ""]
        );
        assert_eq!(split("game 100% done 5%"), ["game", "100%", "done", "5%"]);
        assert_eq!(split("  "), Vec::<String>::new());
        assert!(split_exec("game \"open").is_none());
        assert_eq!(unescape(r"a\sb\\c\n\q"), "a b\\c\n\\q");
    }

    #[test]
    fn titles_lose_versions_and_split_words() {
        for (name, title) in [
            (
                "LongshotLauncher-v1.0.0-rc.2-x86_64.AppImage",
                "Longshot Launcher",
            ),
            ("Hollow_Knight_x64.exe", "Hollow Knight"),
            ("setup (1).exe", "setup"),
            ("Half-Life-2", "Half Life 2"),
            ("HTMLQuest.x86_64", "HTML Quest"),
            ("stardew-valley-1.6.15-linux.sh", "stardew valley"),
            ("v2", "v2"),
            ("DOOM", "DOOM"),
            ("My Game (2)(3).bin", "My Game"),
            ("archive.tar", "archive.tar"),
        ] {
            assert_eq!(clean_title(name), title, "{name}");
        }
    }

    #[test]
    fn paths_must_be_safe_regular_files_and_links_are_followed_once() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        write(&real, &elf(62, false), 0o644);
        let why = |path: &Path| {
            inspect_with(path, &[])
                .unwrap_err()
                .downcast_ref::<Refusal>()
                .copied()
        };
        assert_eq!(why(Path::new("relative")), Some(Refusal::Path));
        assert_eq!(why(&dir.path().join("missing")), Some(Refusal::Missing));
        assert_eq!(why(dir.path()), Some(Refusal::NotAFile));
        assert_eq!(
            read_file(&real, 8).unwrap_err().downcast_ref::<Refusal>(),
            Some(&Refusal::TooLarge)
        );
        assert!(inspect_with(Path::new("relative"), &[]).is_err());
        assert!(inspect_with(&dir.path().join("sub/../real"), &[]).is_err());
        assert!(inspect_with(&dir.path().join("missing"), &[]).is_err());
        assert!(inspect_with(dir.path(), &[]).is_err());
        std::os::unix::fs::symlink("real", dir.path().join("one")).unwrap();
        std::os::unix::fs::symlink("one", dir.path().join("two")).unwrap();
        let linked = inspect_with(&dir.path().join("one"), &[]).unwrap();
        assert_eq!(
            (linked.kind, linked.executable),
            ("elf", dir.path().join("one"))
        );
        assert!(inspect_with(&dir.path().join("two"), &[]).is_err());
        // A pipe is never opened for reading.
        let pipe = dir.path().join("pipe");
        let name = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(inspect_with(&pipe, &[]).is_err());
    }

    #[test]
    fn only_a_native_program_gets_the_exec_bit() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("game");
        write(&game, &elf(62, false), 0o640);
        fix_executable(&game).unwrap();
        assert_eq!(
            fs::metadata(&game).unwrap().permissions().mode() & 0o777,
            0o740
        );
        assert!(inspect_with(&game, &[]).unwrap().executable_bit);
        let exe = dir.path().join("game.exe");
        write(&exe, &pe(0x8664, None), 0o644);
        assert!(fix_executable(&exe).is_err());
        let text = dir.path().join("readme");
        write(&text, b"hello", 0o644);
        assert!(fix_executable(&text).is_err());
        assert_eq!(
            fs::metadata(&text).unwrap().permissions().mode() & 0o777,
            0o644
        );
        assert!(fix_executable(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn a_hostile_pe_is_read_within_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.exe");
        // Every offset and count at its largest: nothing is read past the limits.
        let mut image = pe(0x8664, Some("Name"));
        for byte in &mut image[0x400..0x470] {
            *byte = 0xff;
        }
        write(&path, &image, 0o644);
        let found = inspect_with(&path, &[]).unwrap();
        assert_eq!((found.kind, found.title.as_str()), ("pe", "bad"));
        // A truncated header is not a PE.
        write(&path, &image[..0x82], 0o644);
        assert_eq!(inspect_with(&path, &[]).unwrap().kind, "unknown");
    }
}
