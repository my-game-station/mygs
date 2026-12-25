//! Recognising, staging, updating and recovering a recomp: recomplauncher.json releases whose
//! launcher calls are answered by the built-in reader in `mygs-recomp`.
use crate::appimage::{self, LeftOut};
use crate::archive::{ArchiveKind, PackageRefused, unpack};
use crate::forge::{self, Forge};
use crate::install::{
    Fetch, Hooks, Installer, MAX_PACKAGE, MAX_UNPACKED, Method, RepoRef, Stage, Summary,
    check_tree, checksum_source, invalidate_release_records, lock_release, read_marker, swap_dirs,
    write_atomic,
};
use crate::manifest::{Manifest, safe_relative, valid_id};
use crate::protocol::open_directory_no_links;
use crate::recomp_changes::{RecompChanges, compare_launcher_files, file_hash};
use crate::recomp_reinstall::{self, Reinstall};
use crate::release_tree::{
    self, MAX_STATE, PHASE_DONE, PHASE_FAILED, PHASE_SWAPPING, SwapOptions, UpdateJournal,
    has_marker, remove_owned_tree, remove_tree_safe, sibling_path, write_journal,
    write_marker_file,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

pub const MARKER: &str = ".mygs-recomp";
const MAX_RECOMP_FILE: usize = 256 * 1024;
const LAUNCHER_FILE: &str = "recomplauncher.json";
const UNWRAP: &str = ".mygs-unwrap";

/// The programs a recomp's setup and launch will run, listed for the install confirmation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecompPrograms {
    pub prepare: Vec<String>,
    pub start: Vec<String>,
}

/// The extension id belongs to a built-in source or another repository.
#[derive(Debug)]
pub struct IdTaken;

impl std::fmt::Display for IdTaken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("extension-id-taken")
    }
}

impl std::error::Error for IdTaken {}

/// The release archive has no recomplauncher.json at its root.
#[derive(Debug)]
pub struct RecompFileMissing;

impl std::fmt::Display for RecompFileMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("recomp-file-missing")
    }
}

impl std::error::Error for RecompFileMissing {}

/// The game folder belongs to something other than this repository.
#[derive(Debug)]
pub struct RecompFolderTaken;

impl std::fmt::Display for RecompFolderTaken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("recomp-folder-taken")
    }
}

impl std::error::Error for RecompFolderTaken {}

/// A removed recomp's files are still there, so a new install could overwrite them.
#[derive(Debug)]
pub struct RecompFilesKept;

impl std::fmt::Display for RecompFilesKept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Files from an earlier install are still here.")
    }
}

impl std::error::Error for RecompFilesKept {}

/// The release's own recomplauncher.json differs from the one inspected.
#[derive(Debug, Default)]
pub struct RecompFileChanged {
    /// What the release changes, when the owner can accept its file.
    pub changes: Option<RecompChanges>,
}

impl std::fmt::Display for RecompFileChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("recomp-file-changed")
    }
}

impl std::error::Error for RecompFileChanged {}

/// Rollback is not supported for a recomp yet.
#[derive(Debug)]
pub struct RecompRollbackUnsupported;

impl std::fmt::Display for RecompRollbackUnsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("recomp-rollback-unsupported")
    }
}

impl std::error::Error for RecompRollbackUnsupported {}

/// The update must be finished by the next scan from the kept staging.
#[derive(Debug)]
pub struct UpdatePending {
    pub detail: String,
}

impl std::fmt::Display for UpdatePending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for UpdatePending {}

const RECOMP_SKIP_WORDS: [&str; 16] = [
    "symbols",
    "debug",
    "dbg",
    "debuginfo",
    "source",
    "sources",
    "src",
    "patch",
    "patches",
    "server",
    "patcher",
    "dumper",
    "extractor",
    // Builds for other devices.
    "arm64v8a",
    "rpi4",
    "switch",
];

fn recomp_words(lower: &str) -> impl Iterator<Item = &str> {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
}

fn recomp_asset_skipped(lower: &str) -> bool {
    lower.contains(".sha256")
        || lower.contains(".json")
        || lower.contains(".sig")
        || lower.contains("sha256sums")
        || lower.contains(char::is_control)
        || recomp_words(lower).any(|word| RECOMP_SKIP_WORDS.contains(&word))
}

/// A helper program shipped beside the game. The ending counts: names often join the words.
fn recomp_tool(lower: &str) -> bool {
    recomp_words(lower).any(|word| {
        ["tool", "tools", "relay", "converter"]
            .iter()
            .any(|tool| word.ends_with(tool))
    })
}

fn processor(word: &str) -> Option<&str> {
    match word {
        "x64" | "amd64" => Some("x86_64"),
        "arm64" | "aarch64" | "armv8" | "arm64v8" => Some("aarch64"),
        "x86" | "x32" | "i386" | "i486" | "i586" | "i686" | "ia32" | "32bit" => Some("x86"),
        "arm" | "arm32" | "armhf" | "armel" => Some("arm"),
        word if word.starts_with("armv") => Some("arm"),
        word if ["riscv", "ppc", "powerpc", "mips", "loong", "s390"]
            .iter()
            .any(|family| word.starts_with(family)) =>
        {
            Some(word)
        }
        _ => None,
    }
}

/// Whether the name states this processor, or `None` when it names another one.
fn states_processor(lower: &str, os: &str, arch: &str) -> Option<bool> {
    let spelled = |text: &str| text.replace("x86_64", "x64").replace("x86-64", "x64");
    let arch = spelled(&arch.to_ascii_lowercase());
    let wanted = processor(&arch).unwrap_or(&arch);
    let mut stated = false;
    let mut after_os = false;
    for word in recomp_words(&spelled(lower)) {
        // The OS word often carries the processor: `linux64`, `linuxarm64`.
        let named = match word.strip_prefix(os) {
            Some("64") => Some("x86_64"),
            Some("32") => Some("x86"),
            Some(rest) => processor(rest),
            None if after_os && word == "32" => Some("x86"),
            None => processor(word),
        };
        after_os = word == os;
        match named {
            Some(found) if found == wanted => stated = true,
            Some(_) => return None,
            None => {}
        }
    }
    Some(stated)
}

/// Whether the name shares a word with the repository's, which a bundled library does not.
fn fits_repository(lower: &str, os: &str, id: &str) -> bool {
    let id: String = recomp_words(id).collect();
    recomp_words(lower).any(|word| {
        word.len() >= 3
            && word.contains(|c: char| c.is_ascii_alphabetic())
            && !word.starts_with(os)
            && !["recomp", "port", "game", "launcher"].contains(&word)
            && id.contains(word)
    })
}

/// Pick the release asset of the recomp `id` for this machine's OS and processor. The order does not depend on
/// how the forge lists the assets.
pub fn pick_recomp_asset<'a>(
    assets: &'a [forge::Asset],
    os: &str,
    arch: &str,
    id: &str,
) -> Option<&'a forge::Asset> {
    let os = os.to_ascii_lowercase();
    assets
        .iter()
        .filter_map(|asset| {
            let lower = asset.name.to_ascii_lowercase();
            let appimage = appimage::named(&lower);
            let names_os = if appimage {
                os == "linux"
            } else {
                ArchiveKind::from_name(&lower).is_some()
                    && recomp_words(&lower).any(|word| word.starts_with(&os))
            };
            if !names_os || recomp_asset_skipped(&lower) {
                return None;
            }
            let stated = states_processor(&lower, &os, arch)?;
            let rank = (
                !lower.ends_with("-recomplauncher.zip"),
                recomp_tool(&lower),
                !fits_repository(&lower, &os, id),
                !stated,
                appimage,
                recomp_words(&lower).count(),
                &asset.name,
            );
            Some((rank, asset))
        })
        .min_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, asset)| asset)
}

fn windows_program(name: &str) -> bool {
    [".exe", ".cmd", ".bat"].iter().any(|ending| {
        name.len() >= ending.len() && name[name.len() - ending.len()..].eq_ignore_ascii_case(ending)
    })
}

fn program_list(value: Option<&Value>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(items) = value
        .and_then(|step| step.get("program"))
        .and_then(Value::as_array)
    {
        for item in items {
            let Some(name) = item.as_str().map(str::trim).filter(|name| !name.is_empty()) else {
                continue;
            };
            if !windows_program(name) && !out.iter().any(|seen| seen == name) {
                out.push(name.to_string());
            }
        }
    }
    out
}

struct RecompBlob {
    name: Option<String>,
    programs: RecompPrograms,
}

/// Parse the parts of recomplauncher.json the installer needs before the reader loads it.
fn parse_recomp_blob(bytes: &[u8]) -> Result<RecompBlob> {
    ensure!(
        bytes.len() <= MAX_RECOMP_FILE,
        "recomplauncher.json is larger than 256 KiB"
    );
    let value: Value = serde_json::from_slice(bytes).context("invalid recomplauncher.json")?;
    let object = value
        .as_object()
        .context("recomplauncher.json must be a JSON object")?;
    ensure!(
        object.get("format").and_then(Value::as_i64) == Some(1),
        "only recomplauncher.json format 1 is supported"
    );
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| name.chars().take(64).collect());
    Ok(RecompBlob {
        name,
        programs: RecompPrograms {
            prepare: program_list(object.get("prepare")),
            start: program_list(object.get("start")),
        },
    })
}

fn recomp_id(repo_name: &str) -> Option<String> {
    let mut out = String::new();
    for ch in repo_name.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || lower == '-' {
            out.push(lower);
        } else {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    let id: String = trimmed.chars().take(32).collect();
    let id = id.trim_end_matches('-');
    (valid_id(id) && !crate::manifest::reserved_id(id)).then(|| id.to_string())
}

fn toml_string(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn recomp_manifest_text(id: &str, name: &str, version: &str) -> String {
    format!(
        "id = {id}\nname = {name}\nversion = {version}\nlicense = \"Unknown\"\n\
protocol = 3\nroles = [\"launcher\"]\nrecomp = true\n\
[assets]\nicon = \"icon.png\"\nlogo = \"logo.png\"\nbadge = \"badge.svg\"\n\
[[channels]]\nid = \"stable\"\nname = \"Stable\"\nprerelease = false\ndefault = true\n\
[[channels]]\nid = \"beta\"\nname = \"Beta\"\nprerelease = true\n",
        id = toml_string(id),
        name = toml_string(name),
        version = toml_string(version),
    )
}

/// The manifest a recomp of `repo` would get: which release files are its packages.
pub(crate) fn recomp_manifest(repo: &RepoRef) -> Option<Manifest> {
    let id = recomp_id(&repo.repo)?;
    Manifest::parse(&recomp_manifest_text(&id, &id, "0")).ok()
}

pub fn repo_identity(repo: &RepoRef) -> String {
    format!("{}/{}/{}", repo.host, repo.owner, repo.repo).to_ascii_lowercase()
}

/// Whether `folder` carries the marker of the recomp from the repository `identity`.
pub fn recomp_folder_of(folder: &Path, identity: &str) -> bool {
    has_marker(folder, MARKER, identity)
}

pub(crate) fn prepare_recomp<F: Fetch>(
    installer: &Installer<F>,
    repo: RepoRef,
    forge: Forge,
    commit: String,
    release: Option<forge::Release>,
    bytes: &[u8],
) -> Result<Summary> {
    let blob = parse_recomp_blob(bytes)?;
    let id = recomp_id(&repo.repo).ok_or_else(|| {
        anyhow::Error::new(IdTaken).context(format!(
            "the repository name {:?} cannot be an extension id",
            repo.repo
        ))
    })?;
    let ext = installer.ext(&id)?;
    if read_marker(&ext.join(".current")).is_some() {
        let same_repository = installer.source(&id).is_some_and(|source| {
            crate::install::parse_repo_url(&source.url).is_ok_and(|old| {
                old.host.eq_ignore_ascii_case(&repo.host)
                    && old.owner.eq_ignore_ascii_case(&repo.owner)
                    && old.repo.eq_ignore_ascii_case(&repo.repo)
            })
        });
        if !same_repository {
            return Err(anyhow::Error::new(IdTaken).context(format!(
                "an extension with id {id} is already installed from another repository"
            )));
        }
    }
    let Some(release) = release else {
        return Err(
            anyhow::Error::new(crate::install::NoPackage { released: false })
                .context(format!("no release package for {}", installer.arch)),
        );
    };
    let Some(asset) =
        pick_recomp_asset(&release.assets, std::env::consts::OS, &installer.arch, &id)
    else {
        return Err(
            anyhow::Error::new(crate::install::NoPackage { released: true })
                .context(format!("no release package for {}", installer.arch)),
        );
    };
    let asset = asset.clone();
    ensure!(
        asset.url.starts_with(&installer.download_prefix),
        "release asset URL {:?} does not start with {}",
        asset.url,
        installer.download_prefix
    );
    if let Some(sum_asset) = checksum_source(&release, &asset, None).map(|s| s.asset()) {
        ensure!(
            sum_asset.url.starts_with(&installer.download_prefix),
            "release asset URL {:?} does not start with {}",
            sum_asset.url,
            installer.download_prefix
        );
    }
    let sha256 = crate::install::asset_sha256(&release, &asset, None, &installer.fetch)?;
    if forge == Forge::GitHub {
        ensure!(
            asset.size > 0 && asset.size <= MAX_PACKAGE,
            "invalid package size"
        );
    } else {
        ensure!(asset.size <= MAX_PACKAGE, "invalid package size");
    }
    let version = crate::channels::version_from_tag(&release.tag).to_string();
    let name = blob.name.unwrap_or_else(|| id.clone());
    let manifest = Manifest::parse(&recomp_manifest_text(&id, &name, &version))?;
    Ok(Summary {
        repo,
        commit,
        manifest,
        method: Method::Recomp {
            asset,
            sha256,
            tag: release.tag.clone(),
            file: bytes.to_vec(),
        },
        prerelease: release.prerelease,
        published_at: release.published_at,
        tag: Some(release.tag),
        recomp_programs: Some(blob.programs),
    })
}

pub(crate) fn stored_roots(version_dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let bytes = fs::read(version_dir.join("reader-state.json")).ok()?;
    if bytes.len() > MAX_STATE {
        return None;
    }
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let path = |key: &str| {
        let text = value.get(key)?.as_str()?;
        let path = PathBuf::from(text);
        path.is_absolute().then_some(path)
    };
    Some((path("install")?, path("data")?))
}

fn refuse_symlink(path: &Path, what: &str) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(anyhow::Error::new(RecompFolderTaken)
            .context(format!(
                "{what} {} is a link and is not followed",
                path.display()
            ))),
        Ok(meta) if !meta.is_dir() => Err(anyhow::Error::new(RecompFolderTaken)
            .context(format!("{what} {} is not a folder", path.display()))),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn check_existing_owned(path: &Path, identity: &str, what: &str) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.file_type().is_symlink() && meta.is_dir() && has_marker(path, MARKER, identity)
            {
                return Ok(true);
            }
            Err(anyhow::Error::new(RecompFolderTaken).context(format!(
                "{what} {} belongs to something else",
                path.display()
            )))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub(crate) struct Staged {
    pub install: PathBuf,
    pub data: PathBuf,
    pub staging: PathBuf,
    pub previous: PathBuf,
    pub old_version: Option<String>,
    pub old_state_file: Option<PathBuf>,
    pub old_files: Vec<String>,
    pub new_files: Vec<String>,
    /// Without an installed version: those of `old_files` that may be the player's.
    pub keep: Vec<String>,
    pub identity: String,
}

/// The places of a recomplauncher.json where the player's settings and saves live, relative to
/// `{install}`. The whole folder is no such place: the release's programs are in it.
fn player_places(launcher: &[u8]) -> Vec<PathBuf> {
    fn paths<'a>(place: &'a Value, out: &mut Vec<&'a str>) {
        match place {
            Value::String(path) => out.push(path),
            Value::Array(items) => items.iter().for_each(|item| paths(item, out)),
            Value::Object(map) => out.extend(map.get("path").and_then(Value::as_str)),
            _ => {}
        }
    }
    let Ok(file) = serde_json::from_slice::<Value>(launcher) else {
        return vec![];
    };
    let mut texts = vec![];
    if let Some(saves) = file.get("saves") {
        paths(saves, &mut texts);
    }
    for config in file
        .get("config")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(place) = config.get("file") {
            paths(place, &mut texts);
        }
    }
    let whole = |path: &PathBuf| path.to_string_lossy().chars().all(|c| c == '*');
    texts
        .into_iter()
        .filter_map(install_relative)
        .filter(|path| !whole(path))
        .collect()
}

/// A path of a recomplauncher.json below `{install}`; none for the folder itself or elsewhere.
fn install_relative(text: &str) -> Option<PathBuf> {
    // As the reader reads it (places.rs): `recompdata/` is the data folder only at the start,
    // which no release file reaches.
    let text = match text.strip_prefix("{install}/") {
        Some(below) => below.trim_start_matches('/'),
        None if text.starts_with("recompdata/") => return None,
        None => text,
    };
    if text.contains('{') {
        return None;
    }
    let path: PathBuf = Path::new(text)
        .components()
        .filter(|part| *part != Component::CurDir)
        .collect();
    let inside = path
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    (inside && path.components().next().is_some()).then_some(path)
}

/// What an update always takes from the new release, whatever its places say: the file the
/// owner accepted and the programs it runs, every link on the way to them included.
fn release_only(stage: &Path, programs: &RecompPrograms) -> Vec<PathBuf> {
    let mut only = vec![
        PathBuf::from(LAUNCHER_FILE),
        Path::new(appimage::FOLDER).join(appimage::MAIN),
    ];
    let named = programs.prepare.iter().chain(&programs.start);
    for path in named.filter_map(|name| install_relative(name)) {
        only.push(Path::new(appimage::FOLDER).join(&path));
        only.push(path);
    }
    let mut at = 0;
    // `check_tree` refused links that loop or lead outside; each step is added once.
    while let Some(path) = only.get(at).cloned() {
        at += 1;
        let real = |path: &Path| {
            let folder = stage.join(path.parent()?).canonicalize().ok()?;
            let root = stage.canonicalize().ok()?;
            Some(folder.strip_prefix(root).ok()?.join(path.file_name()?))
        };
        let mut next = vec![];
        next.extend(real(&path));
        if let Ok(target) = fs::read_link(stage.join(&path)) {
            next.extend(real(&path.with_file_name("").join(target)));
        }
        for path in next {
            if !only.contains(&path) {
                only.push(path);
            }
        }
    }
    only
}

/// Whether the release path `rel` is at `place` or below it. The last part of a save place may
/// hold `*`.
fn at_place(rel: &Path, place: &Path) -> bool {
    let (Some(folder), Some(last)) = (place.parent(), place.file_name()) else {
        return false;
    };
    rel.strip_prefix(folder)
        .ok()
        .and_then(|rest| rest.components().next())
        .is_some_and(|part| {
            crate::protocol::wildcard_matches(
                &last.to_string_lossy(),
                &part.as_os_str().to_string_lossy(),
            )
        })
}

/// The hash of each file in `files` that is at one of the `places` under `root` and not one of
/// `release_only`.
fn place_hashes(
    root: &Path,
    files: &[String],
    places: &[PathBuf],
    release_only: &[PathBuf],
) -> Result<BTreeMap<String, String>> {
    let mut hashes = BTreeMap::new();
    for rel in files {
        let path = Path::new(rel);
        if places.iter().any(|place| at_place(path, place))
            && !release_only.iter().any(|only| only == path)
            && is_file(&root.join(rel))
        {
            hashes.insert(rel.clone(), crate::install::sha256_file(&root.join(rel))?);
        }
    }
    Ok(hashes)
}

/// Takes the player's settings and saves out of the lists an update swaps. A file changed since
/// the old release shipped it, or never shipped by it, stays as it is. One the old release
/// shipped without a recorded hash leaves only `old_files`: whether it changed is unknown, so
/// the swap keeps it in `{data}/kept` where the new release ships it.
fn leave_player_files(
    old_files: &mut Vec<String>,
    new_files: &mut Vec<String>,
    shipped: &BTreeMap<String, String>,
    installed: &BTreeMap<String, String>,
) {
    let old: BTreeSet<String> = old_files.iter().cloned().collect();
    let changed = |rel: &String| {
        installed
            .get(rel)
            .is_some_and(|now| match shipped.get(rel) {
                Some(then) => then != now,
                None => !old.contains(rel),
            })
    };
    let unknown = |rel: &String| installed.contains_key(rel) && !shipped.contains_key(rel);
    old_files.retain(|rel| !changed(rel) && !unknown(rel));
    new_files.retain(|rel| !changed(rel));
}

fn read_state_value(path: &Path) -> Option<Value> {
    let bytes = fs::read(path).ok()?;
    if bytes.len() > MAX_STATE {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// The names in `dir`, without the installer's own marker.
fn release_entries(dir: &Path) -> Result<Vec<OsString>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if name != MARKER {
            names.push(name);
        }
    }
    Ok(names)
}

fn is_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
}

/// Move a release up when it is packed in one top folder that holds recomplauncher.json.
fn unwrap_top_folder(stage: &Path) -> Result<()> {
    let [name] = &release_entries(stage)?[..] else {
        return Ok(());
    };
    let folder = stage.join(name);
    if !fs::symlink_metadata(&folder)?.is_dir() || !is_file(&folder.join(LAUNCHER_FILE)) {
        return Ok(());
    }
    for reserved in [MARKER, UNWRAP] {
        ensure!(
            fs::symlink_metadata(folder.join(reserved)).is_err(),
            "the release holds the reserved name {reserved}"
        );
    }
    // Set aside first: the folder may hold an entry with its own name.
    let aside = stage.join(UNWRAP);
    fs::rename(&folder, &aside)?;
    for name in release_entries(&aside)? {
        fs::rename(aside.join(&name), stage.join(&name))
            .with_context(|| format!("cannot unwrap {}", name.to_string_lossy()))?;
    }
    fs::remove_dir(&aside)?;
    Ok(())
}

/// The checks run on the tree as packed and as it will be installed: a move can change
/// where a link leads.
fn settle_tree(stage: &Path) -> Result<()> {
    check_tree(stage)?;
    unwrap_top_folder(stage)?;
    check_tree(stage)
}

/// Unpack the only AppImage at the release root and drop the file. Returns its name. One that
/// the release's own launcher file has no use for stays a file.
fn unpack_top_appimage(
    stage: &Path,
    unpacked: u64,
    proceed: &dyn Fn() -> Result<()>,
) -> Result<Option<(String, LeftOut)>> {
    let mut names = release_entries(stage)?;
    names.retain(|name| name.to_str().is_some_and(appimage::named) && is_file(&stage.join(name)));
    let [name] = &names[..] else {
        return Ok(None);
    };
    if fs::symlink_metadata(stage.join(LAUNCHER_FILE)).is_ok() {
        let programs = release_file(stage)?.1.programs;
        let mut listed = programs.prepare.iter().chain(&programs.start);
        if !listed.any(|program| appimage::named(program)) {
            return Ok(None);
        }
    }
    let image = stage.join(name);
    let others = unpacked.saturating_sub(fs::symlink_metadata(&image)?.len());
    let left_out = appimage::unpack(
        &image,
        &stage.join(appimage::FOLDER),
        MAX_UNPACKED.saturating_sub(others),
        proceed,
    )?;
    fs::remove_file(&image)?;
    Ok(name.to_str().map(|name| (name.to_owned(), left_out)))
}

/// Give an AppImage release its launcher file: its own, then the one in the image, then the
/// inspected one.
fn add_launcher_file(stage: &Path, inspected: &[u8]) -> Result<()> {
    let root = stage.join(LAUNCHER_FILE);
    if fs::symlink_metadata(&root).is_ok() {
        return Ok(());
    }
    let inside = stage.join(appimage::FOLDER).join(LAUNCHER_FILE);
    if fs::symlink_metadata(&inside).is_err() {
        return write_atomic(&root, std::str::from_utf8(inspected)?);
    }
    if is_file(&inside) {
        fs::copy(&inside, &root)?;
    }
    Ok(())
}

/// `asset` without the release's version.
fn without_version(asset: &str, version: &str) -> Option<String> {
    const JOINS: [char; 4] = ['-', '_', '.', ' '];
    [format!("v{version}"), version.to_owned()]
        .iter()
        .find_map(|version| {
            asset.match_indices(version.as_str()).find_map(|(at, _)| {
                let before = asset[..at].strip_suffix(['-', '_', ' '])?;
                let after = &asset[at + version.len()..];
                // `1.0` is not the version in `1.0.1`.
                let longer = after
                    .strip_prefix('.')
                    .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
                (after.starts_with(JOINS) && !longer).then(|| format!("{before}{after}"))
            })
        })
}

/// The names a launcher file can give the AppImage a release is (its asset and version).
fn image_names(image: Option<(&str, &str)>) -> Vec<String> {
    image
        .into_iter()
        .flat_map(|(asset, version)| {
            std::iter::once(asset.to_owned()).chain(without_version(asset, version))
        })
        .collect()
}

/// The installed version's launcher file and the programs it starts.
pub(crate) fn installed_launcher(ext: &Path) -> Option<(Vec<u8>, RecompPrograms)> {
    let version = read_marker(&ext.join(".current"))?;
    let bytes = fs::read(ext.join(version).join(LAUNCHER_FILE)).ok()?;
    let programs = parse_recomp_blob(&bytes).ok()?.programs;
    Some((bytes, programs))
}

/// The programs with the AppImage of their release named alike, whatever its version.
fn without_image_names(programs: &RecompPrograms, names: &[String]) -> RecompPrograms {
    let plain = |list: &[String]| {
        let name = |program: &String| match names.contains(program) {
            true => String::new(),
            false => program.clone(),
        };
        list.iter().map(name).collect()
    };
    RecompPrograms {
        prepare: plain(&programs.prepare),
        start: plain(&programs.start),
    }
}

/// The launcher file to use: the release's own, when nothing that decides a run differs from the
/// inspected one or `accepted` is its hash. With `installed`, an update that starts other programs,
/// that file is what it is compared with. A step that names the AppImage the release is gets the
/// asset's name, which the reader takes as its main program, so a name from the file never picks
/// what runs.
fn own_launcher_file(
    own: Vec<u8>,
    inspected: &[u8],
    image: Option<(&str, &str)>,
    accepted: Option<&str>,
    installed: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let names = image_names(image);
    let mut found = compare_launcher_files(&own, inspected, &names)?;
    // Every difference with the installed version, the name of its AppImage too.
    if let Some(installed) = installed {
        found.changes = compare_launcher_files(&own, installed, &[])?.changes;
    }
    for difference in &found.accepted {
        eprintln!("recomp: the release's own file has {difference}");
    }
    if !found.changes.is_empty() {
        let hash = file_hash(&own);
        let mut changes = RecompChanges::new(hash, found.changes);
        if let Some(changes) = changes.as_mut().filter(|_| installed.is_some()) {
            changes.against = "installed";
        }
        // Changes that cannot be shown whole cannot be accepted either.
        let agreed = changes
            .as_ref()
            .is_some_and(|changes| Some(changes.file.as_str()) == accepted);
        if !agreed {
            return Err(anyhow::Error::new(RecompFileChanged { changes })
                .context("recomplauncher.json changed since it was inspected"));
        }
        eprintln!("recomp: the owner accepted the release's own file");
    }
    let Some((asset, _)) = image.filter(|_| !found.renamed.is_empty()) else {
        return Ok(own);
    };
    let mut file: Value = serde_json::from_slice(&own)?;
    for step in found.renamed {
        file[step]["program"] = json!([asset]);
    }
    Ok(serde_json::to_vec_pretty(&file)?)
}

/// Refuse an AppImage whose main program, launcher file or a file that one declares needs a link
/// that was left out.
fn check_left_out(left_out: &LeftOut, launcher: &[u8], from_image: bool) -> Result<()> {
    fn paths(value: &Value, declared: bool, out: &mut Vec<String>) {
        match value {
            Value::String(text) if declared => out.push(text.clone()),
            Value::Array(items) => items.iter().for_each(|item| paths(item, declared, out)),
            Value::Object(map) => {
                for (key, value) in map {
                    // An input's paths lie in the file the owner picks.
                    if !declared && matches!(key.as_str(), "inputs" | "game") {
                        continue;
                    }
                    let holds_paths = matches!(
                        key.as_str(),
                        "program"
                            | "args"
                            | "done"
                            | "file"
                            | "path"
                            | "if"
                            | "open"
                            | "env"
                            | "saves"
                            | "folders"
                    );
                    paths(value, declared || holds_paths, out);
                }
            }
            _ => {}
        }
    }
    let mut declared = vec![appimage::MAIN.to_owned()];
    if from_image {
        declared.push(LAUNCHER_FILE.into());
    }
    paths(&serde_json::from_slice(launcher)?, false, &mut declared);
    for text in &declared {
        // An argument or variable may hold paths: `--out={install}/x`, `{install}/a:{install}/b`.
        // `{data}` is never in the image.
        let inside = text.split("{install}/").skip(1).flat_map(|rest| {
            let end = rest.find([',', ':', ';', '"', '\'']).unwrap_or(rest.len());
            [rest, &rest[..end]]
        });
        for path in std::iter::once(text.as_str()).chain(inside) {
            let path = Path::new(path.trim());
            let path = path.strip_prefix(".").unwrap_or(path);
            left_out.check(path.strip_prefix(appimage::FOLDER).unwrap_or(path))?;
        }
    }
    Ok(())
}

/// The release's own file with the programs it names. One that cannot be read as the inspected
/// file was is a changed file.
fn release_file(stage: &Path) -> Result<(Vec<u8>, RecompBlob)> {
    let path = stage.join(LAUNCHER_FILE);
    if !is_file(&path) {
        return Err(anyhow::Error::new(RecompFileMissing)
            .context("the release archive has no regular recomplauncher.json at its root"));
    }
    let changed = |error: anyhow::Error| {
        let reason = format!("{error:#}").replace(char::is_control, " ");
        anyhow::Error::new(RecompFileChanged::default()).context(reason)
    };
    if fs::symlink_metadata(&path)?.len() > MAX_RECOMP_FILE as u64 {
        return Err(changed(anyhow::anyhow!(
            "the release's recomplauncher.json is larger than 256 KiB"
        )));
    }
    let bytes = fs::read(&path).context("cannot read recomplauncher.json")?;
    let blob = parse_recomp_blob(&bytes)
        .context("the release's recomplauncher.json cannot be read")
        .map_err(changed)?;
    Ok((bytes, blob))
}

pub(crate) fn stage<F: Fetch>(
    installer: &Installer<F>,
    s: &Summary,
    hooks: &Hooks,
    staging_root: &Path,
    tree: &Path,
) -> Result<Staged> {
    let Method::Recomp {
        asset,
        sha256,
        file,
        ..
    } = &s.method
    else {
        bail!("not a recomp install");
    };
    let id = &s.manifest.id;
    let ext = installer.ext(id)?;
    let installed = match installer.recomp_unseen {
        true => Some(installed_launcher(&ext).ok_or(crate::agreed::ReleaseChanged)?),
        false => None,
    };
    let identity = repo_identity(&s.repo);
    let install = installer
        .recomp_install
        .clone()
        .context("no game location for this recomp")?;
    let data = installer
        .recomp_data
        .clone()
        .context("no game data folder for this recomp")?;
    ensure!(
        install.is_absolute() && data.is_absolute(),
        "game folders must be absolute"
    );
    for (path, what) in [
        (&install, "the game folder"),
        (&data, "the game data folder"),
    ] {
        refuse_symlink(path, what)?;
    }
    if recomp_reinstall::pending(&ext) {
        let _release = lock_release(&ext, libc::LOCK_EX)?;
        recomp_reinstall::settle(&ext).context("a stopped install could not be undone")?;
    }
    let previous = sibling_path(&install, ".previous-release")?;
    let stage_path = sibling_path(&install, ".staging")?;
    for (path, what) in [
        (&stage_path, "the staging folder"),
        (&previous, "the previous release folder"),
    ] {
        refuse_symlink(path, what)?;
    }
    if fs::symlink_metadata(&install).is_ok() {
        let non_empty = fs::read_dir(&install)?.next().is_some();
        if non_empty && !has_marker(&install, MARKER, &identity) {
            return Err(anyhow::Error::new(RecompFolderTaken).context(format!(
                "the game folder {} already holds other files",
                install.display()
            )));
        }
    }
    if check_existing_owned(&stage_path, &identity, "the staging folder")? {
        remove_tree_safe(&stage_path)?;
    }
    check_existing_owned(&previous, &identity, "the previous release folder")?;

    let parent = install.parent().context("game folder has no parent")?;
    ensure!(
        fs::symlink_metadata(parent).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()),
        "The location is unavailable"
    );
    let folder = install.file_name().context("game folder has no name")?;
    let mut stage_name = folder.to_os_string();
    stage_name.push(".staging");
    release_tree::ensure_child_dir(parent, &stage_name, 0o700)?;
    write_marker_file(&stage_path, MARKER, &identity)?;
    let result = (|| -> Result<Staged> {
        let pkg = staging_root.join("package");
        hooks.stage(Stage::Downloading);
        let limit = if asset.size == 0 {
            MAX_PACKAGE
        } else {
            asset.size
        };
        let progress = |done: u64| {
            if let Some(p) = hooks.progress {
                let total = if asset.size == 0 {
                    MAX_PACKAGE
                } else {
                    asset.size
                };
                p(done.min(total), total);
            }
        };
        let cancelled = || hooks.cancelled.is_some_and(|c| c());
        installer
            .fetch
            .file_progress(&asset.url, &pkg, limit, &progress, &cancelled)?;
        hooks.stop_if_cancelled()?;
        hooks.stage(Stage::Checking);
        crate::install::check_sha256(&pkg, sha256)?;
        hooks.stop_if_cancelled()?;
        hooks.stage(Stage::Installing);
        let proceed = || hooks.stop_if_cancelled();
        let refused = if appimage::named(&asset.name) {
            PackageRefused::AppImage
        } else {
            PackageRefused::Archive
        };
        let image = if refused == PackageRefused::AppImage {
            let into = stage_path.join(appimage::FOLDER);
            let left_out = appimage::unpack(&pkg, &into, MAX_UNPACKED, &proceed)?;
            Some((asset.name.clone(), left_out))
        } else {
            let kind = ArchiveKind::from_name(&asset.name)
                .with_context(|| format!("unsupported archive type {}", asset.name))?;
            let unpacked = unpack(&pkg, kind, &stage_path, MAX_UNPACKED)?;
            settle_tree(&stage_path).map_err(|error| PackageRefused::Archive.wrap(error))?;
            unpack_top_appimage(&stage_path, unpacked, &proceed)?
        };
        let own_file = fs::symlink_metadata(stage_path.join(LAUNCHER_FILE)).is_ok();
        if image.is_some() {
            // A link of the archive may have led to the AppImage file.
            check_tree(&stage_path).map_err(|error| refused.wrap(error))?;
            add_launcher_file(&stage_path, file)?;
        }
        let (own_bytes, blob) = release_file(&stage_path)?;
        if let Some((_, left_out)) = &image {
            check_left_out(left_out, &own_bytes, !own_file)?;
        }
        write_marker_file(&stage_path, MARKER, &identity)?;
        let new_files: Vec<String> = release_tree::collect_release_files(&stage_path)
            .map_err(|error| refused.wrap(error))?
            .into_iter()
            .filter(|rel| rel != MARKER)
            .collect();
        // An update journal holds this list twice beside the installed one.
        if serde_json::to_vec(&new_files)?.len() > MAX_STATE / 4 {
            return Err(refused.wrap(anyhow::anyhow!("the release has too many files")));
        }
        // Last, so the owner is only asked about a release that is safe to install.
        let own_image = (refused == PackageRefused::AppImage)
            .then_some((asset.name.as_str(), s.manifest.version.as_str()));
        let others = installed.as_ref().filter(|(_, programs)| {
            let old = read_marker(&ext.join(".current")).unwrap_or_default();
            let state = read_state_value(&ext.join(&old).join("reader-state.json"));
            let old_image = state.as_ref().and_then(|s| s.get("appimage")?.as_str());
            let old_names = image_names(old_image.map(|name| (name, old.as_str())));
            let version = s.manifest.version.as_str();
            let new_names = image_names(image.as_ref().map(|(name, _)| (name.as_str(), version)));
            without_image_names(programs, &old_names)
                != without_image_names(&blob.programs, &new_names)
        });
        let recomp_bytes = own_launcher_file(
            own_bytes,
            file,
            own_image,
            installer.recomp_accepted.as_deref(),
            others.map(|(bytes, _)| bytes.as_slice()),
        )?;
        let old_version =
            read_marker(&ext.join(".current")).filter(|v| crate::install::valid_version_dir(v));
        let is_update = old_version.is_some();
        let old_state_path = old_version
            .as_ref()
            .map(|version| ext.join(version).join("reader-state.json"));
        let old_state = old_state_path.as_deref().and_then(read_state_value);
        let mut old_files: Vec<String> = old_state
            .as_ref()
            .and_then(|state| state.get("release_files"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|rel| safe_relative(rel).is_ok())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        // The player's files are named by the installed release or by the new one.
        let release_only = release_only(&stage_path, &blob.programs);
        let mut places = player_places(&recomp_bytes);
        if let Some(version) = &old_version {
            let launcher = fs::read(ext.join(version).join(LAUNCHER_FILE)).unwrap_or_default();
            places.extend(player_places(&launcher));
        }
        let old_shipped: BTreeMap<String, String> = old_state
            .as_ref()
            .and_then(|state| state.get("player_files"))
            .and_then(|files| serde_json::from_value(files.clone()).ok())
            .unwrap_or_default();
        let mut shipped = place_hashes(&stage_path, &new_files, &places, &release_only)?;
        // Beside the file lists in one state file; without them an update keeps copies.
        if serde_json::to_vec(&shipped)?.len() > MAX_STATE / 8 {
            shipped.clear();
        }
        // The state lists every shipped file; the swap leaves the player's alone.
        let mut swapped = new_files.clone();
        let both: Vec<String> = old_files.iter().chain(&new_files).cloned().collect();
        let installed = place_hashes(&install, &both, &places, &release_only)?;
        leave_player_files(&mut old_files, &mut swapped, &old_shipped, &installed);
        // A build made with other release files, before the recomp was removed, is out of date.
        let mut stale = is_update;
        let mut keep = vec![];
        if !is_update && fs::symlink_metadata(&install).is_ok() {
            let used = !release_entries(&install)?.is_empty();
            let now = open_directory_no_links(&install)?;
            let new = open_directory_no_links(&stage_path)?;
            let mut changed = vec![];
            for rel in swapped {
                match release_tree::same_as_release(&now, &new, &rel)? {
                    Some(true) => continue,
                    Some(false) => old_files.push(rel.clone()),
                    None => {}
                }
                changed.push(rel);
            }
            swapped = changed;
            stale = used && !swapped.is_empty();
            keep = old_files.clone();
            keep.retain(|rel| !release_only.iter().any(|only| only == Path::new(rel)));
        }
        let name = blob.name.unwrap_or_else(|| id.clone());
        write_atomic(
            &tree.join(crate::manifest::FILE),
            &recomp_manifest_text(id, &name, &s.manifest.version),
        )?;
        let recomp_text =
            String::from_utf8(recomp_bytes).context("recomplauncher.json is not valid UTF-8")?;
        write_atomic(&tree.join("recomplauncher.json"), &recomp_text)?;
        let mut state = match old_state {
            Some(Value::Object(map)) => Value::Object(map),
            _ => json!({}),
        };
        if let Some(object) = state.as_object_mut() {
            object.insert("release_files".into(), json!(new_files));
            object.insert("player_files".into(), json!(shipped));
            object.insert("stale".into(), Value::Bool(stale));
            object.insert(
                "install".into(),
                json!(install.to_string_lossy().into_owned()),
            );
            object.insert("data".into(), json!(data.to_string_lossy().into_owned()));
            object.insert("repository".into(), json!(identity));
            object.insert("appimage".into(), json!(image.map(|(name, _)| name)));
            object.remove("update");
        }
        write_atomic(
            &tree.join("reader-state.json"),
            &serde_json::to_string(&state)?,
        )?;
        let packaged = Manifest::parse(&fs::read_to_string(tree.join(crate::manifest::FILE))?)?;
        ensure!(
            packaged.recomp
                && packaged.usable()
                && packaged.id == *id
                && packaged.version == s.manifest.version,
            "package manifest does not match the repository"
        );
        Ok(Staged {
            install: install.clone(),
            data: data.clone(),
            staging: stage_path.clone(),
            previous: previous.clone(),
            old_version,
            old_state_file: old_state_path,
            old_files,
            new_files: swapped,
            keep,
            identity: identity.clone(),
        })
    })();
    if result.is_err() {
        let _ = remove_owned_tree(&stage_path, MARKER, &identity);
    }
    let staged = result?;

    // The game and data folders exist before the commit swaps files into them.
    if !fs::symlink_metadata(&staged.install).is_ok_and(|m| m.is_dir()) {
        let name = staged
            .install
            .file_name()
            .context("game folder has no name")?;
        release_tree::ensure_child_dir(parent, name, 0o755)?;
    }
    write_marker_file(&staged.install, MARKER, &staged.identity)?;
    if !fs::symlink_metadata(&staged.data).is_ok_and(|m| m.is_dir()) {
        let name = staged
            .data
            .file_name()
            .context("game data folder has no name")?;
        release_tree::ensure_child_dir(parent, name, 0o700)?;
    }
    fs::set_permissions(
        &staged.data,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )?;
    installer.ensure_data_dir(id)?;
    Ok(staged)
}

pub(crate) fn abandon(staged: &Staged) {
    let _ = remove_owned_tree(&staged.staging, MARKER, &staged.identity);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn commit<F: Fetch>(
    installer: &Installer<F>,
    s: &Summary,
    staged: &Staged,
    tree: &Path,
    target: &Path,
    ext: &Path,
    repair: bool,
    release: &fs::File,
    record: &str,
) -> Result<()> {
    let version_staging = tree.parent().map(Path::to_path_buf).unwrap_or_default();
    let journal_file = staged.old_state_file.as_deref();
    if let Some(state_file) = journal_file {
        let journal = UpdateJournal {
            old_files: staged.old_files.clone(),
            new_files: staged.new_files.clone(),
            staging_dir: staged.staging.clone(),
            phase: PHASE_SWAPPING.into(),
            new_version: s.manifest.version.clone(),
            version_staging: version_staging.clone(),
        };
        write_journal(state_file, &journal)?;
    } else {
        let journal = Reinstall {
            install: staged.install.clone(),
            data: staged.data.clone(),
            identity: staged.identity.clone(),
            new_version: s.manifest.version.clone(),
            old_files: staged.old_files.clone(),
            new_files: staged.new_files.clone(),
            keep: staged.keep.clone(),
        };
        journal.begin(ext)?;
    }
    let result = swap_and_record(
        installer, s, staged, tree, target, ext, repair, release, record,
    );
    if journal_file.is_some() {
        return result;
    }
    match result {
        // A stop, as a crash would be: the next look at the extension ends it.
        Err(e) if e.is::<UpdatePending>() && installer.stops_after_swap() => Err(e),
        result => {
            if recomp_reinstall::settle(ext)? {
                return Ok(());
            }
            // Undone, so nothing is pending.
            result.map_err(|e| match e.downcast::<UpdatePending>() {
                Ok(pending) => anyhow::anyhow!(pending.detail),
                Err(e) => e,
            })
        }
    }
}

/// Moves the staged files in and makes the version the installed one.
#[allow(clippy::too_many_arguments)]
fn swap_and_record<F: Fetch>(
    installer: &Installer<F>,
    s: &Summary,
    staged: &Staged,
    tree: &Path,
    target: &Path,
    ext: &Path,
    repair: bool,
    release: &fs::File,
    record: &str,
) -> Result<()> {
    let version_staging = tree.parent().map(Path::to_path_buf).unwrap_or_default();
    let journal_file = staged.old_state_file.as_deref();
    let swap = release_tree::apply(&SwapOptions {
        install: &staged.install,
        staging: &staged.staging,
        previous: (staged.old_version.is_some() || !staged.old_files.is_empty())
            .then_some(staged.previous.as_path()),
        data: &staged.data,
        kept_tag: &s.manifest.version,
        new_files: &staged.new_files,
        old_files: &staged.old_files,
        marker_name: MARKER,
        marker_content: &staged.identity,
        resume: false,
        log: installer.log,
    });
    if let Err(error) = swap {
        if let Some(state_file) = journal_file {
            let _ = release_tree::clear_journal(state_file);
            let _ = remove_owned_tree(&staged.staging, MARKER, &staged.identity);
        }
        return Err(error);
    }
    let pending = |error: anyhow::Error| {
        anyhow::Error::new(UpdatePending {
            detail: format!("{error:#}"),
        })
    };
    #[cfg(debug_assertions)]
    if let Some(hook) = &installer.crash_after_recomp_swap
        && hook()
    {
        return Err(UpdatePending {
            detail: "the update stopped partway".into(),
        }
        .into());
    }
    invalidate_release_records(release).map_err(pending)?;
    if repair {
        swap_dirs(tree, target, &s.manifest.version).map_err(pending)?;
    } else {
        fs::rename(tree, target).map_err(|e| pending(e.into()))?;
    }
    if let Some(old) = staged
        .old_version
        .as_ref()
        .filter(|old| *old != &s.manifest.version)
    {
        write_atomic(&ext.join(".previous"), old).map_err(pending)?;
    }
    write_atomic(&ext.join(".current"), &s.manifest.version).map_err(pending)?;
    write_atomic(&ext.join(".source.json"), record).map_err(pending)?;
    if let Some(state_file) = journal_file {
        let journal = UpdateJournal {
            old_files: staged.old_files.clone(),
            new_files: staged.new_files.clone(),
            staging_dir: staged.staging.clone(),
            phase: PHASE_DONE.into(),
            new_version: s.manifest.version.clone(),
            version_staging: version_staging.clone(),
        };
        write_journal(state_file, &journal).map_err(pending)?;
    }
    remove_owned_tree(&staged.staging, MARKER, &staged.identity)?;
    installer.forget_update(ext)?;
    installer.prune(ext)?;
    Ok(())
}

fn state_files(ext: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for marker in [".current", ".previous"] {
        if let Some(version) =
            read_marker(&ext.join(marker)).filter(|v| crate::install::valid_version_dir(v))
            && !files.contains(&ext.join(&version).join("reader-state.json"))
        {
            files.push(ext.join(version).join("reader-state.json"));
        }
    }
    files
}

/// Staging folders still named by a pending update journal, for cleaners to leave alone.
pub(crate) fn pending_staging_paths(ext: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for file in state_files(ext) {
        if let Some(journal) = release_tree::read_journal(&file)
            && journal.phase == PHASE_SWAPPING
        {
            paths.push(journal.staging_dir);
            paths.push(journal.version_staging);
        }
    }
    paths
}

fn journal_paths_valid(journal: &UpdateJournal, ext: &Path, install: &Path) -> Result<()> {
    ensure!(
        crate::install::valid_version_dir(&journal.new_version),
        "the update journal has an invalid version folder"
    );
    ensure!(
        journal.staging_dir == sibling_path(install, ".staging")?,
        "the update journal has an invalid staging folder"
    );
    for path in [&journal.staging_dir, &journal.version_staging] {
        ensure!(
            !path
                .components()
                .any(|component| matches!(component, Component::ParentDir)),
            "the update journal has a path with .."
        );
    }
    ensure!(
        journal.version_staging.parent() == Some(ext),
        "the update journal's version staging is outside the extension folder"
    );
    let name = journal
        .version_staging
        .file_name()
        .and_then(|name| name.to_str())
        .context("the update journal's version staging has no name")?;
    ensure!(
        name.starts_with(".staging-") && name.len() > ".staging-".len(),
        "the update journal's version staging has an invalid name"
    );
    for rel in journal.old_files.iter().chain(journal.new_files.iter()) {
        safe_relative(rel).context("the update journal has an invalid release path")?;
    }
    Ok(())
}

fn mark_state_stale(state_file: &Path) -> Result<()> {
    let mut state: Value = fs::read(state_file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| json!({}));
    let object = state
        .as_object_mut()
        .context("reader state is not a JSON object")?;
    object.insert("stale".into(), Value::Bool(true));
    write_atomic(state_file, &serde_json::to_string(&state)?)
}

fn log_update<F: Fetch>(installer: &Installer<F>, id: &str, reason: &str) {
    if let Some(log) = installer.log {
        log(&format!("extension {id}: {reason}"));
    }
}

fn fail_journal<F: Fetch>(
    installer: &Installer<F>,
    id: &str,
    journal_file: &Path,
    journal: &UpdateJournal,
    reason: &str,
    stale_file: Option<&Path>,
) -> bool {
    if let Some(state_file) = stale_file {
        let _ = mark_state_stale(state_file);
    }
    let mut failed = journal.clone();
    failed.phase = PHASE_FAILED.into();
    let reason = match write_journal(journal_file, &failed) {
        Ok(()) => reason.to_owned(),
        Err(e) => format!("{reason}; the journal could not be marked failed: {e:#}"),
    };
    log_update(installer, id, &reason);
    false
}

pub(crate) fn finish_pending_update<F: Fetch>(installer: &Installer<F>, id: &str) -> Result<bool> {
    let ext = match installer.ext(id) {
        Ok(ext) => ext,
        Err(_) => return Ok(false),
    };
    if fs::symlink_metadata(&ext).is_err() {
        return Ok(false);
    }
    if recomp_reinstall::pending(&ext) {
        let _release = lock_release(&ext, libc::LOCK_EX)?;
        return recomp_reinstall::settle(&ext);
    }
    let pending = || {
        for file in state_files(&ext) {
            if let Some(journal) = release_tree::read_journal(&file)
                && journal.phase == PHASE_SWAPPING
            {
                return Some((file, journal));
            }
        }
        None
    };
    if pending().is_none() {
        return Ok(false);
    }
    let release = lock_release(&ext, libc::LOCK_EX)?;
    let Some((journal_file, journal)) = pending() else {
        return Ok(false);
    };
    let version = read_marker(&ext.join(".current"))
        .filter(|v| crate::install::valid_version_dir(v))
        .context("the installed recomp version is missing")?;
    let mut roots = stored_roots(&ext.join(&version));
    if roots.is_none() {
        for file in state_files(&ext) {
            if let Some(dir) = file.parent()
                && let Some(found) = stored_roots(dir)
            {
                roots = Some(found);
                break;
            }
        }
    }
    let (install, data) = roots.context("the recomp's game folders are missing")?;
    if let Err(e) = journal_paths_valid(&journal, &ext, &install) {
        return Ok(fail_journal(
            installer,
            id,
            &journal_file,
            &journal,
            &format!("update journal refused: {e:#}"),
            None,
        ));
    }
    let target = ext.join(&journal.new_version);
    let plain_dir = |path: &Path| {
        fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
    };
    let staging_present = plain_dir(&journal.staging_dir);
    let target_present = fs::symlink_metadata(&target).is_ok();
    let tree_present = plain_dir(&journal.version_staging.join("tree"));
    if !staging_present || (!target_present && !tree_present) {
        let stale = ext.join(&version).join("reader-state.json");
        return Ok(fail_journal(
            installer,
            id,
            &journal_file,
            &journal,
            "the update staging folder is missing; the update was marked failed",
            Some(&stale),
        ));
    }
    let source = installer
        .source(id)
        .context("the recomp's source record is missing")?;
    let repo = source.repo()?;
    let identity = repo_identity(&repo);
    let previous = sibling_path(&install, ".previous-release")?;
    release_tree::apply(&SwapOptions {
        install: &install,
        staging: &journal.staging_dir,
        previous: Some(&previous),
        data: &data,
        kept_tag: &journal.new_version,
        new_files: &journal.new_files,
        old_files: &journal.old_files,
        marker_name: MARKER,
        marker_content: &identity,
        resume: true,
        log: installer.log,
    })?;
    if fs::symlink_metadata(&target).is_err() {
        let tree = journal.version_staging.join("tree");
        ensure!(
            fs::symlink_metadata(&tree)
                .is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink()),
            "the staged update is missing"
        );
        fs::rename(&tree, &target)?;
    }
    let packaged = Manifest::parse(
        &fs::read_to_string(target.join(crate::manifest::FILE))
            .context("the staged update has no manifest")?,
    )?;
    ensure!(
        packaged.recomp
            && packaged.usable()
            && packaged.id == id
            && packaged.version == journal.new_version,
        "the staged update is not this recomp"
    );
    let old = read_marker(&ext.join(".current"));
    if let Some(old) = old.filter(|old| *old != journal.new_version) {
        write_atomic(&ext.join(".previous"), &old)?;
    }
    write_atomic(&ext.join(".current"), &journal.new_version)?;
    if let Ok(text) = fs::read_to_string(target.join(".source.json")) {
        write_atomic(&ext.join(".source.json"), &text)?;
    }
    invalidate_release_records(&release)?;
    installer.forget_update(&ext)?;
    installer.prune(&ext)?;
    let mut done = journal.clone();
    done.phase = PHASE_DONE.into();
    write_journal(&journal_file, &done)?;
    let _ = remove_owned_tree(&journal.staging_dir, MARKER, &identity);
    if journal.version_staging.parent() == Some(ext.as_path())
        && journal
            .version_staging
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(".staging-"))
    {
        let _ = remove_tree_safe(&journal.version_staging);
    }
    Ok(true)
}

/// Whether this extension's current version was installed as a recomp, without reading its
/// manifest so a damaged current version can still be rolled back.
pub(crate) fn installed_version_is_recomp(ext: &Path) -> bool {
    read_marker(&ext.join(".current"))
        .filter(|v| crate::install::valid_version_dir(v))
        .is_some_and(|version| {
            let state = ext.join(version).join("reader-state.json");
            fs::symlink_metadata(state)
                .is_ok_and(|meta| meta.is_file() && !meta.file_type().is_symlink())
        })
}

#[cfg(test)]
mod tests;
