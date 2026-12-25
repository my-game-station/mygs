//! Managed external Epic helper and compatibility runners. Independent MIT code.
//! Packages remain external runtimes under their upstream licenses.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256, Sha512};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    os::unix::process::CommandExt,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, OnceLock},
};
/// Whether an environment is shared by an extension's launcher (`ext-<extension>-<key>`). Its
/// games use the global default compatibility tool, with no own choice and no tool move.
/// The prefix is reserved: only `EnvironmentStore::ensure_shared` creates such an id.
pub fn shared_environment(id: &str) -> bool {
    id.starts_with("ext-")
}
static DOWNLOADERS: OnceLock<Mutex<BTreeMap<u32, (std::fs::File, PathBuf)>>> = OnceLock::new();
mod runtime_overlay;
mod runtime_use;
pub use runtime_use::RuntimeUseLeases;
mod dedupe;
mod storage;
mod sweep;
pub use dedupe::{DedupeLimits, Deduped, share_identical};
pub use storage::ToolStorageItem;
mod provider_references;
pub use provider_references::ProviderToolReferences;
mod compatibility;
pub use compatibility::*;
mod environment_import;
pub use environment_import::*;
mod environment;
pub use environment::*;
mod migration;
mod outside_saves;
mod removed_copies;
pub use removed_copies::RemovedSetupCopy;
mod uninstall;
pub use migration::*;
pub use uninstall::SavesRefused;
mod follow_tool;
pub use follow_tool::*;
mod anticheat;
pub use anticheat::*;
mod windows_launch;
mod windows_reset;
pub use windows_launch::*;
mod installer;
pub use installer::*;
mod components;
pub use components::*;
mod tool_jobs;
pub use tool_jobs::*;
mod tool_moves;
pub use tool_moves::*;
mod support_runtime;
pub use support_runtime::*;
mod runtime_retry;
pub use runtime_retry::*;
mod families;
pub mod standard;
pub use families::*;

const API: &str = "https://api.github.com/repos/";
const LIMIT: u64 = 2 * 1024 * 1024 * 1024;
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Release {
    pub kind: String,
    pub version: String,
    pub name: String,
    pub url: String,
    pub size: u64,
    pub digest: Option<String>,
    pub checksum_url: Option<String>,
    /// Upstream publication day (YYYY-MM-DD), when the release list gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Installed {
    pub id: String,
    pub kind: String,
    pub version: String,
    pub executable: PathBuf,
}
#[derive(Clone)]
pub struct RuntimeManager {
    root: PathBuf,
    settings_root: PathBuf,
    workers: Arc<tool_jobs::Workers>,
    scheduler: Arc<OnceLock<Arc<mygs_downloads::Scheduler>>>,
}
fn safe_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() < 100
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        && value != "."
        && value != ".."
}
fn repo(kind: &str) -> Result<&'static str> {
    if let Some(family) = family_for_kind(kind) {
        return Ok(&family.repo);
    }
    match kind {
        "legendary" => Ok("legendary-gl/legendary"),
        "wine" => Ok("GloriousEggroll/wine-ge-custom"),
        "umu" => Ok("Open-Wine-Components/umu-launcher"),
        "dxvk" => Ok("doitsujin/dxvk"),
        "vkd3d" => Ok("HansKristian-Work/vkd3d-proton"),
        _ => bail!("Unknown runtime kind"),
    }
}
/// The managed Proton kinds: one per family in `families.toml`.
pub fn is_proton_kind(kind: &str) -> bool {
    family_for_kind(kind).is_some()
}
/// The CPU level a Proton family build is picked for: `x86_64_v3` when it has every
/// x86-64-v3 feature.
fn cpu_level(arch: &str, v3: bool) -> &str {
    if arch == "x86_64" && v3 {
        "x86_64_v3"
    } else {
        arch
    }
}
#[cfg(target_arch = "x86_64")]
fn cpu_has_x86_64_v3() -> bool {
    std::arch::is_x86_feature_detected!("avx2")
        && std::arch::is_x86_feature_detected!("bmi1")
        && std::arch::is_x86_feature_detected!("bmi2")
        && std::arch::is_x86_feature_detected!("fma")
        && std::arch::is_x86_feature_detected!("f16c")
        && std::arch::is_x86_feature_detected!("lzcnt")
        && std::arch::is_x86_feature_detected!("movbe")
        && std::arch::is_x86_feature_detected!("xsave")
}
#[cfg(not(target_arch = "x86_64"))]
fn cpu_has_x86_64_v3() -> bool {
    false
}
fn valid_url(url: &str, repository: &str) -> bool {
    url.starts_with(&format!(
        "https://github.com/{repository}/releases/download/"
    )) && !url.contains(['\n', '\r', '\\'])
}
fn private_dir(path: &Path) -> Result<()> {
    if path.exists() {
        ensure!(
            !fs::symlink_metadata(path)?.file_type().is_symlink(),
            "Runtime directory is a symlink"
        )
    }
    fs::create_dir_all(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}
fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().context("No runtime directory")?)?;
    temp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    fs::File::open(path.parent().context("No runtime directory")?)?.sync_all()?;
    Ok(())
}
/// Renames a directory to a `.removing-*` sibling: from here on no reader finds it.
fn retire_directory(path: &Path) -> Result<PathBuf> {
    let parent = path.parent().context("Runtime directory has no parent")?;
    let retired = tempfile::Builder::new()
        .prefix(".removing-")
        .tempdir_in(parent)?
        .keep();
    // The destination is our empty same-filesystem directory. Stop publishing
    // this package before touching any of its immutable contents.
    fs::rename(path, &retired)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(retired)
}
/// Deletes a retired directory. No owner lock is needed: nothing reaches it any more.
fn remove_retired(retired: &Path, remove: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    make_retired_tree_writable(
        &migration::open_directory(&retired.canonicalize()?)?,
        0,
        &mut 0,
    )?;
    remove(retired)?;
    fs::File::open(
        retired
            .parent()
            .context("Runtime directory has no parent")?,
    )?
    .sync_all()?;
    Ok(())
}
fn retire_directory_using(path: &Path, remove: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    remove_retired(&retire_directory(path)?, remove)
}
fn make_retired_tree_writable(directory: &fs::File, depth: u32, entries: &mut usize) -> Result<()> {
    ensure!(
        depth <= 64,
        "Retired tool tree exceeds the cleanup depth limit"
    );
    directory.set_permissions(fs::Permissions::from_mode(
        directory.metadata()?.permissions().mode() | 0o700,
    ))?;
    for entry in migration::directory_entries(directory)? {
        let entry = entry?;
        *entries += 1;
        ensure!(
            *entries <= 200_000,
            "Retired tool tree exceeds the cleanup entry limit"
        );
        if entry.file_type()?.is_dir() {
            let child = migration::child(directory, &entry.file_name(), true)?;
            make_retired_tree_writable(&child, depth + 1, entries)?;
        }
    }
    Ok(())
}
fn curl(url: &str, dest: Option<&Path>, limit: u64, owner: &Path) -> Result<Vec<u8>> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-q",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--tlsv1.2",
        "--connect-timeout",
        "20",
        "--max-time",
        if dest.is_some() { "1800" } else { "45" },
        "--max-filesize",
        &limit.to_string(),
        "--user-agent",
        "MyGS-runtime-manager/1",
    ]);
    if let Some(p) = dest {
        cmd.arg("--output").arg(p);
    }
    cmd.arg(url).stdin(Stdio::null());
    // The runtime installer never leaves a downloader behind when MyGS exits.
    let parent = unsafe { libc::getpid() };
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "Parent exited",
                ));
            }
            Ok(())
        });
    }
    use std::os::fd::FromRawFd;
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .context("curl is required to download external runtimes")?;
    let pid = child.id();
    let descriptor = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if descriptor < 0 {
        let _ = child.kill();
        let _ = child.wait();
        bail!("Cannot safely supervise runtime download")
    }
    let descriptor = unsafe { std::fs::File::from_raw_fd(descriptor as i32) };
    DOWNLOADERS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .insert(pid, (descriptor, owner.to_path_buf()));
    let result = child.wait_with_output();
    DOWNLOADERS.get().unwrap().lock().unwrap().remove(&pid);
    let out = result.context("Runtime downloader failed")?;
    ensure!(
        out.status.success(),
        "Runtime download failed; check the connection and retry"
    );
    if let Some(p) = dest {
        ensure!(
            fs::metadata(p)?.len() <= limit,
            "Runtime archive is too large"
        );
        Ok(Vec::new())
    } else {
        ensure!(
            out.stdout.len() as u64 <= limit,
            "Runtime metadata is too large"
        );
        Ok(out.stdout)
    }
}
pub fn parse_releases(kind: &str, value: &Value, arch: &str) -> Result<Vec<Release>> {
    let repository = repo(kind)?;
    let entries = value
        .as_array()
        .cloned()
        .unwrap_or_else(|| vec![value.clone()]);
    let mut result = vec![];
    let family = family_for_kind(kind);
    for release in entries {
        if release["draft"] == true
            || (release["prerelease"] == true && family.is_none_or(|f| f.skip_prereleases))
        {
            continue;
        }
        let version = release["tag_name"].as_str().unwrap_or_default();
        if !safe_id(version) || family.is_some_and(|f| !version.starts_with(&f.tag_prefix)) {
            continue;
        }
        let published = release["published_at"]
            .as_str()
            .and_then(|at| at.get(..10))
            .filter(|day| {
                day.bytes().enumerate().all(|(i, b)| {
                    if i == 4 || i == 7 {
                        b == b'-'
                    } else {
                        b.is_ascii_digit()
                    }
                })
            })
            .map(str::to_owned);
        let assets = release["assets"].as_array().cloned().unwrap_or_default();
        // One Proton family build per release: the CPU level's own, else plain x86_64.
        let names: Vec<&str> = assets.iter().filter_map(|a| a["name"].as_str()).collect();
        let chosen = family.and_then(|f| f.asset(&names, arch));
        for a in &assets {
            let name = a["name"].as_str().unwrap_or_default();
            let selected = match kind {
                _ if family.is_some() => chosen == Some(name),
                "legendary" => {
                    name == format!(
                        "legendary_linux_{}",
                        if arch == "aarch64" { "arm64" } else { "x64" }
                    )
                }
                "wine" => arch == "x86_64" && name.contains("x86_64") && name.ends_with(".tar.xz"),
                "umu" => name.ends_with("-zipapp.tar"),
                "dxvk" => {
                    arch == "x86_64" && name.starts_with("dxvk-") && name.ends_with(".tar.gz")
                }
                "vkd3d" => {
                    arch == "x86_64"
                        && name.starts_with("vkd3d-proton-")
                        && name.ends_with(".tar.zst")
                }
                _ => false,
            };
            if !selected {
                continue;
            }
            let url = a["browser_download_url"].as_str().unwrap_or_default();
            if !valid_url(url, repository) {
                continue;
            }
            let digest = a["digest"]
                .as_str()
                .filter(|d| {
                    d.starts_with("sha256:")
                        && d.len() == 71
                        && d[7..].bytes().all(|c| c.is_ascii_hexdigit())
                })
                .map(str::to_owned);
            let stem = name.trim_end_matches(".tar.gz").trim_end_matches(".tar.xz");
            let checksum = assets
                .iter()
                .find(|c| c["name"].as_str() == Some(&format!("{stem}.sha512sum")))
                .and_then(|c| c["browser_download_url"].as_str())
                .filter(|u| valid_url(u, repository))
                .filter(|_| family.is_none_or(|f| f.checksum == Checksum::Sha512sum))
                .map(str::to_owned);
            if digest.is_none() && checksum.is_none() {
                continue;
            }
            result.push(Release {
                kind: kind.into(),
                version: version.into(),
                name: name.into(),
                url: url.into(),
                size: a["size"].as_u64().unwrap_or(0),
                digest,
                checksum_url: checksum,
                published: published.clone(),
            });
        }
    }
    Ok(result)
}
impl RuntimeManager {
    pub fn new(root: PathBuf) -> Self {
        let settings_root = root.join(".settings");
        Self::with_config_root(root, settings_root)
    }
    pub fn with_config_root(root: PathBuf, settings_root: PathBuf) -> Self {
        Self {
            root,
            settings_root,
            workers: Default::default(),
            scheduler: Default::default(),
        }
    }
    pub fn from_home() -> Result<Self> {
        let data = mygs_library::home::get()
            .data
            .as_deref()
            .context("HOME is unset")?;
        Ok(Self::with_config_root(
            mygs_library::layout::data(data).join("runtimes"),
            CompatibilityConfig::root_from_home()?,
        ))
    }
    pub fn shutdown(&self) {
        self.workers
            .stopping
            .store(true, std::sync::atomic::Ordering::Release);
        use std::os::fd::AsRawFd;
        if let Some(downloaders) = DOWNLOADERS.get() {
            for (file, owner) in downloaders.lock().unwrap().values() {
                if owner != &self.root {
                    continue;
                }
                unsafe {
                    libc::syscall(
                        libc::SYS_pidfd_send_signal,
                        file.as_raw_fd(),
                        libc::SIGKILL,
                        std::ptr::null::<libc::siginfo_t>(),
                        0,
                    );
                }
            }
        }
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn installed(&self) -> Result<Vec<Installed>> {
        let mut found = vec![];
        if !self.root.exists() {
            return Ok(found);
        }
        for entry in fs::read_dir(&self.root)? {
            let path = entry?.path();
            if !path.is_dir()
                || fs::symlink_metadata(&path)?.file_type().is_symlink()
                || path
                    .file_name()
                    .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
            {
                continue;
            }
            let manifest = path.join("mygs-runtime.json");
            let Ok(bytes) = fs::read(&manifest) else {
                continue;
            };
            if bytes.len() > 16384 {
                continue;
            }
            let Ok(item) = serde_json::from_slice::<Installed>(&bytes) else {
                continue;
            };
            if safe_id(&item.id)
                && item.executable.starts_with(&path)
                && item.executable.is_file()
                && item
                    .executable
                    .canonicalize()
                    .ok()
                    .zip(path.canonicalize().ok())
                    .is_some_and(|(executable, directory)| executable.starts_with(directory))
            {
                found.push(item)
            }
        }
        Ok(found)
    }
    pub async fn releases(&self, kind: &str) -> Result<Vec<Release>> {
        let found = self.releases_at(kind, "?per_page=20".into()).await?;
        self.workers.list(kind, &found, std::time::Instant::now());
        Ok(found)
    }
    /// The release `version`, also one older than `releases` lists. One just listed is not
    /// asked for again: its digest is checked against the archive all the same.
    pub(crate) async fn release(&self, kind: &str, version: &str) -> Result<Release> {
        ensure!(safe_id(version), "Invalid runtime version");
        let now = std::time::Instant::now();
        if let Some(release) = self.workers.take_listed(kind, version, now) {
            return Ok(release);
        }
        let of = |found: Vec<Release>| found.into_iter().find(|r| r.version == version);
        // Not kept as shown: another try asks again.
        if let Some(release) = of(self.releases_at(kind, "?per_page=20".into()).await?) {
            return Ok(release);
        }
        let missing = "That verified tool release is not available";
        ensure!(!support_runtime::is_support_kind(kind), missing);
        let found = self.releases_at(kind, format!("/tags/{version}")).await;
        of(found.context(missing)?).context(missing)
    }
    async fn releases_at(&self, kind: &str, which: String) -> Result<Vec<Release>> {
        let kind = kind.to_owned();
        let owner = self.root.clone();
        tokio::task::spawn_blocking(move || {
            if support_runtime::is_support_kind(&kind) {
                return support_runtime::support_releases(&kind, &owner);
            }
            let repository = repo(&kind)?;
            let data = curl(
                &format!("{API}{repository}/releases{which}"),
                None,
                4 * 1024 * 1024,
                &owner,
            )?;
            let arch = if is_proton_kind(&kind) {
                cpu_level(std::env::consts::ARCH, cpu_has_x86_64_v3())
            } else {
                std::env::consts::ARCH
            };
            // One release by its tag comes without a list around it.
            let data: Value = match serde_json::from_slice(&data)? {
                one @ Value::Object(_) => Value::Array(vec![one]),
                list => list,
            };
            parse_releases(&kind, &data, arch)
        })
        .await?
    }
    fn install_runtime_archive(
        &self,
        release: &Release,
        archive: &Path,
        can_publish: &dyn Fn() -> bool,
    ) -> Result<bool> {
        private_dir(&self.root)?;
        components::verify_archive(release, archive, &self.root)?;
        if !can_publish() {
            return Ok(false);
        }
        if support_runtime::is_support_kind(&release.kind) {
            return self.install_support_archive(release, archive, can_publish);
        }
        let staging = tempfile::Builder::new()
            .prefix(".runtime-")
            .tempdir_in(&self.root)?;
        let id = if release.kind == "legendary" {
            "legendary".to_owned()
        } else {
            format!("{}-{}", release.kind, release.version)
        };
        ensure!(safe_id(&id), "Invalid runtime id");
        let directory = self.root.join(&id);
        ensure!(!directory.is_symlink(), "Runtime directory is a symlink");
        let unpacked = staging.path().join("unpacked");
        private_dir(&unpacked)?;
        let relative = if release.kind == "legendary" {
            fs::copy(archive, unpacked.join("legendary"))?;
            fs::set_permissions(
                unpacked.join("legendary"),
                fs::Permissions::from_mode(0o755),
            )?;
            PathBuf::from("legendary")
        } else {
            let input: Box<dyn Read> = if release.name.ends_with(".tar.xz") {
                Box::new(xz2::read::XzDecoder::new(fs::File::open(archive)?))
            } else if release.name.ends_with(".tar.gz") {
                Box::new(flate2::read::GzDecoder::new(fs::File::open(archive)?))
            } else {
                Box::new(fs::File::open(archive)?)
            };
            let outside = families::family_for_kind(&release.kind)
                .map_or(OutsideLinks::Refuse, |family| family.outside_links);
            for link in extract_with(input, &unpacked, outside)? {
                mygs_library::log::line(
                    "runtimes",
                    &format!(
                        "{} {}: left out a link outside the tool: {}",
                        release.kind,
                        release.version,
                        link.display()
                    ),
                );
            }
            find_executable(
                &unpacked,
                if is_proton_kind(&release.kind) {
                    "proton"
                } else if release.kind == "umu" {
                    "umu-run"
                } else {
                    "bin/wine"
                },
            )?
            .strip_prefix(&unpacked)?
            .to_path_buf()
        };
        let installed = Installed {
            id: id.clone(),
            kind: release.kind.clone(),
            version: release.version.clone(),
            executable: directory.join(relative),
        };
        if release.kind == "umu" {
            let probe = staging.path().join("probe-home");
            private_dir(&probe)?;
            let binary = unpacked.join(installed.executable.strip_prefix(&directory)?);
            let mut command = Command::new(binary);
            command
                .arg("--help")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", &probe)
                .env("XDG_CONFIG_HOME", probe.join("config"))
                .env("XDG_DATA_HOME", probe.join("data"))
                .env("PYTHONNOUSERSITE", "1");
            if !tool_jobs::run_owned(
                &mut command,
                &self.root,
                can_publish,
                std::time::Duration::from_secs(15),
            )
            .context("UMU runtime dependencies are unavailable")?
            {
                return Ok(false);
            }
        }
        atomic(
            &unpacked.join("mygs-runtime.json"),
            &serde_json::to_vec_pretty(&installed)?,
        )?;
        // Never replace an existing runner: a game may still be using it. Legendary is
        // also immutable until explicitly removed; this avoids updating a running helper.
        ensure!(
            !directory.exists(),
            "Runtime is already installed; remove it before reinstalling"
        );
        if !can_publish() {
            return Ok(false);
        }
        fs::rename(unpacked, &directory)?;
        fs::File::open(&self.root)?.sync_all()?;
        Ok(true)
    }
    pub fn remove(&self, id: &str, settings_root: &Path) -> Result<()> {
        self.remove_as_owner(id, settings_root, false)
    }
    /// The owner's removal. With `unpin`, the games pinned to this version go back to
    /// Default first, a game that only followed it forgets its record, and a Windows setup
    /// bound to it is prepared for the new tool at its next Play. A running launch, a version
    /// change under way, environment maintenance and the default itself still refuse.
    pub fn remove_as_owner(&self, id: &str, settings_root: &Path, unpin: bool) -> Result<()> {
        let retired = self.retire_as(id, settings_root, false, unpin)?;
        remove_retired(&retired, |path| {
            fs::remove_dir_all(path).map_err(Into::into)
        })
    }
    /// Every check of a removal, then the rename out of the way (`dry`: the checks only,
    /// returning the tool's own folder). The locks are released on return; the contents of
    /// the returned `.removing-*` folder are deleted without them.
    pub(crate) fn retire(&self, id: &str, settings_root: &Path, dry: bool) -> Result<PathBuf> {
        self.retire_as(id, settings_root, dry, false)
    }
    fn retire_as(&self, id: &str, settings_root: &Path, dry: bool, unpin: bool) -> Result<PathBuf> {
        ensure!(safe_id(id), "Invalid runtime id");
        let _runtime_users = self.lock_runtime_removal(id)?;

        let (path, installed, canonical) = self.managed(id)?;
        let shared = shared_root(settings_root);
        let environments = EnvironmentStore::with_config_root(shared.to_path_buf())?;
        // Removal and environment admission share this lock. Keep it until the
        // package is gone so a new binding or lease cannot pass a stale check.
        let _environment_lock = environment::private_lock(&environments.root)?;
        // Shared defaults/overrides and provider registrations cannot change
        // between their final reference check and package retirement.
        let _configuration_lock = environment::private_lock(shared)?;
        // Every check sees the games already unpinned; the pins are written only once all pass.
        let unpinned = if unpin {
            self.ensure_not_running(&installed, &path, &canonical)?;
            unpin_games(shared, &path, &canonical)?
        } else {
            None
        };
        self.ensure_unreferenced_as(
            &installed,
            &path,
            &canonical,
            shared,
            &environments,
            unpin,
            unpinned.as_ref(),
        )?;
        self.ensure_not_running(&installed, &path, &canonical)?;
        if dry {
            return Ok(path);
        }
        if let Some(games) = &unpinned {
            atomic(
                &shared.join("compatibility-games.json"),
                &serde_json::to_vec_pretty(games)?,
            )?;
        }
        retire_directory(&path)
    }
    /// `retire` for the storage cleanup: a tool that a game, a setting or an environment
    /// still names is refused from a plain read first, before any lock or lease is taken,
    /// so a launch of that game never finds its tool's lease held by the cleanup.
    pub(crate) fn retire_unreferenced(
        &self,
        id: &str,
        settings_root: &Path,
        dry: bool,
    ) -> Result<PathBuf> {
        ensure!(safe_id(id), "Invalid runtime id");
        let (path, installed, canonical) = self.managed(id)?;
        let shared = shared_root(settings_root);
        let environments = EnvironmentStore::with_config_root(shared.to_path_buf())?;
        self.ensure_unreferenced(&installed, &path, &canonical, shared, &environments)?;
        self.retire(id, settings_root, dry)
    }
    fn managed(&self, id: &str) -> Result<(PathBuf, Installed, PathBuf)> {
        let path = self.root.join(id);
        ensure!(
            path.is_dir() && !path.is_symlink(),
            "Runtime is not managed by MyGS"
        );
        let installed = self
            .installed()?
            .into_iter()
            .find(|r| r.id == id)
            .context("Runtime manifest missing")?;
        let canonical = path.canonicalize()?;
        Ok((path, installed, canonical))
    }
    /// Every reference check of a removal. `retire` runs it under the registry locks.
    fn ensure_unreferenced(
        &self,
        installed: &Installed,
        path: &Path,
        canonical: &Path,
        shared: &Path,
        environments: &EnvironmentStore,
    ) -> Result<()> {
        self.ensure_unreferenced_as(
            installed,
            path,
            canonical,
            shared,
            environments,
            false,
            None,
        )
    }
    /// `owner`: the owner confirmed the removal, so a Windows setup bound to the version does
    /// not refuse it; it is prepared for the new tool at its next Play. `unpinned`: the game
    /// settings once its pins are cleared, checked instead of the file.
    #[allow(clippy::too_many_arguments)]
    fn ensure_unreferenced_as(
        &self,
        installed: &Installed,
        path: &Path,
        canonical: &Path,
        shared: &Path,
        environments: &EnvironmentStore,
        owner: bool,
        unpinned: Option<&BTreeMap<String, compatibility::GameSettings>>,
    ) -> Result<()> {
        let id = installed.id.as_str();
        let effective = CompatibilityConfig::load(shared)?;
        ensure!(
            !self
                .tool_jobs()?
                .iter()
                .any(|job| job.package_kind == installed.kind
                    && job.version == installed.version
                    && matches!(
                        job.state,
                        mygs_downloads::JobStatus::Running
                            | mygs_downloads::JobStatus::Queued
                            | mygs_downloads::JobStatus::Paused
                    )),
            "A tool installation is active"
        );
        for session in InstallerStore::new(shared.to_path_buf()).list()? {
            ensure!(
                session.state != InstallerState::Running || !session.runner.path.starts_with(path),
                "An installer still uses this runtime"
            );
        }
        for record in environments.list()? {
            ensure!(
                record
                    .lease
                    .as_ref()
                    .is_none_or(|lease| lease.operation == EnvironmentOperation::Game),
                "Wait for environment maintenance before removing runtimes"
            );
            ensure!(
                !components::retains_wine_runtime(&record.profile, path, canonical)?,
                "Graphics rollback still uses this runtime"
            );
            let bound = environments.references_runtime(&record, id, path, canonical)?;
            ensure!(
                !bound || (owner && record.lease.is_none()),
                "An environment still uses this runtime"
            );
            ensure!(
                !support_runtime::is_support_kind(&installed.kind) || record.lease.is_none(),
                "A Windows environment is using support runtimes"
            );
        }
        ensure!(
            !compatibility::references_selected(&serde_json::to_value(effective)?, self, path)?,
            "The effective default configuration still uses this runtime"
        );
        ensure!(
            !self.provider_references_runtime(shared, path, canonical)?,
            "A provider still uses this runtime"
        );
        for p in [
            shared.join("compatibility.json"),
            shared.join("compatibility-games.json"),
        ] {
            let read = match unpinned.filter(|_| p.ends_with("compatibility-games.json")) {
                Some(games) => serde_json::to_vec(games).map_err(std::io::Error::other),
                None => fs::read(&p),
            };
            match read {
                Ok(bytes) => {
                    ensure!(
                        bytes.len() <= 4 * 1024 * 1024,
                        "Runtime settings are too large to verify safely"
                    );
                    let settings: Value = serde_json::from_slice(&bytes).context(
                        "Repair unreadable compatibility settings before removing a runtime",
                    )?;
                    ensure!(
                        !references_path(&settings, path, canonical)
                            && !compatibility::references_selected(&settings, self, path)?,
                        "A game or the default configuration still uses this runtime"
                    )
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).context("Cannot verify compatibility settings"),
            }
        }
        Ok(())
    }
    fn ensure_not_running(
        &self,
        installed: &Installed,
        path: &Path,
        canonical: &Path,
    ) -> Result<()> {
        for entry in fs::read_dir("/proc")? {
            let p = entry?.path();
            if let Ok(exe) = fs::read_link(p.join("exe")) {
                ensure!(!exe.starts_with(canonical), "This runtime is running")
            }
            if support_runtime::is_support_kind(&installed.kind)
                && let Ok(file) = fs::File::open(p.join("environ"))
            {
                let mut values = Vec::new();
                if file.take(256 * 1024).read_to_end(&mut values).is_ok() {
                    ensure!(
                        !values.split(|b| *b == 0).any(|item| item
                            .strip_prefix(b"UMU_FOLDERS_PATH=")
                            .is_some_and(|value| {
                                use std::os::unix::ffi::OsStrExt;
                                resolved_within(
                                    Path::new(std::ffi::OsStr::from_bytes(value)),
                                    canonical,
                                )
                            })),
                        "This support runtime is running"
                    );
                }
            }
            // Proton and UMU are interpreter scripts. /proc/exe names Python
            // there, while cmdline carries the managed runtime's script path.
            if let Ok(file) = fs::File::open(p.join("cmdline")) {
                use std::os::unix::ffi::OsStrExt;
                let mut args = Vec::new();
                // A process can disappear between opening procfs and reading it.
                if file.take(256 * 1024).read_to_end(&mut args).is_ok() {
                    ensure!(
                        !args.split(|b| *b == 0).any(|arg| {
                            let arg = Path::new(std::ffi::OsStr::from_bytes(arg));
                            arg.starts_with(path) || resolved_within(arg, canonical)
                        }),
                        "This runtime is running"
                    );
                }
            }
        }
        Ok(())
    }
}
/// The shared compatibility root, also when a caller passes Epic's own settings folder.
fn shared_root(settings_root: &Path) -> &Path {
    if settings_root.file_name().is_some_and(|name| name == "epic") {
        settings_root.parent().unwrap_or(settings_root)
    } else {
        settings_root
    }
}
fn resolved_within(path: &Path, directory: &Path) -> bool {
    path.is_absolute() && path.canonicalize().is_ok_and(|p| p.starts_with(directory))
}
/// The owner's confirmed removal of a version: games pinned to it go back to Default,
/// and a game that followed it forgets the record so it follows the default's newest. A game in
/// the middle of a version change refuses. Returns the game settings with those changes (None:
/// nothing changes), for the caller to write once every other check passed.
fn unpin_games(
    shared: &Path,
    path: &Path,
    canonical: &Path,
) -> Result<Option<BTreeMap<String, compatibility::GameSettings>>> {
    let within = |p: &Path| {
        references_path(
            &Value::String(p.to_string_lossy().into_owned()),
            path,
            canonical,
        )
    };
    let mut all = compatibility::game_settings_unlocked(shared)?;
    let mut changed = false;
    for game in all.values_mut() {
        if let Some(state) = &game.proton {
            ensure!(
                state.trial.as_ref().is_none_or(|trial| !within(&trial.to)),
                "A game is changing to this version"
            );
        }
        if game
            .runtime
            .as_ref()
            .is_some_and(|runtime| within(Path::new(&runtime.version)))
        {
            game.runtime = None;
            changed = true;
        }
        if let Some(state) = &mut game.proton {
            if within(&state.current) {
                game.proton = None;
                changed = true;
            } else if state.previous.as_deref().is_some_and(within) {
                state.previous = None;
                changed = true;
            }
        }
    }
    Ok(changed.then_some(all))
}
fn references_path(value: &Value, path: &Path, canonical: &Path) -> bool {
    references_path_cached(value, path, canonical, &mut HashMap::new())
}
/// `references_path` for many tools at once: `resolved` keeps where each path leads, so one
/// listing asks the filesystem once per path.
fn references_path_cached(
    value: &Value,
    path: &Path,
    canonical: &Path,
    resolved: &mut HashMap<String, Option<PathBuf>>,
) -> bool {
    match value {
        Value::String(text) => {
            let path = path.to_string_lossy();
            // A longer version's folder starts with a shorter one's: GE-Proton10-2 and 10-25.
            text.match_indices(path.as_ref()).any(|(at, _)| {
                !text[at + path.len()..]
                    .starts_with(|c: char| c.is_ascii_alphanumeric() || "._-".contains(c))
            }) || Path::new(text).is_absolute() && {
                resolved
                    .entry(text.clone())
                    .or_insert_with(|| fs::canonicalize(text).ok())
                    .as_ref()
                    .is_some_and(|p| p.starts_with(canonical))
            }
        }
        Value::Array(values) => values
            .iter()
            .any(|v| references_path_cached(v, path, canonical, resolved)),
        Value::Object(values) => values
            .values()
            .any(|v| references_path_cached(v, path, canonical, resolved)),
        _ => false,
    }
}
fn hash_file<D: Digest + Default>(path: &Path) -> Result<String> {
    let mut f = fs::File::open(path)?;
    let mut hash = D::default();
    let mut buffer = [0; 65536];
    loop {
        let n = f.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}
fn find_executable(root: &Path, suffix: &str) -> Result<PathBuf> {
    for entry in fs::read_dir(root)? {
        let p = entry?.path();
        if p.join(suffix).is_file() {
            return Ok(p.join(suffix));
        }
    }
    bail!("Runtime archive has no {suffix}")
}
pub fn extract_checked<R: Read>(reader: R, directory: &Path) -> Result<()> {
    extract_with(reader, directory, OutsideLinks::Refuse).map(|_| ())
}

/// `extract_checked`, but a symbolic link pointing outside `directory` is left out and
/// returned when `outside` is `Skip`. Hard links and paths never escape either way.
pub fn extract_with<R: Read>(
    reader: R,
    directory: &Path,
    outside: OutsideLinks,
) -> Result<Vec<PathBuf>> {
    let mut skipped = Vec::new();
    let mut archive = tar::Archive::new(reader);
    let mut total = 0u64;
    let mut count = 0;
    for item in archive.entries()? {
        let mut entry = item?;
        count += 1;
        ensure!(count < 100000, "Runtime archive has too many files");
        total = total
            .checked_add(entry.size())
            .context("Runtime size overflow")?;
        ensure!(
            total <= 8 * 1024 * 1024 * 1024,
            "Unpacked runtime is too large"
        );
        let path = entry.path()?.into_owned();
        ensure!(
            path.components()
                .all(|c| matches!(c, Component::Normal(_) | Component::CurDir)),
            "Runtime path escapes its directory"
        ); // Never materialize entries through a directory alias from this archive.
        let mut parent = directory.to_path_buf();
        if let Some(parts) = path.parent() {
            for part in parts.components() {
                if let Component::Normal(name) = part {
                    parent.push(name);
                    if let Ok(meta) = fs::symlink_metadata(&parent) {
                        ensure!(
                            !meta.file_type().is_symlink(),
                            "Runtime entry traverses a symbolic link"
                        )
                    }
                }
            }
        }
        let kind = entry.header().entry_type();
        ensure!(
            kind.is_file() || kind.is_dir() || kind.is_symlink() || kind.is_hard_link(),
            "Runtime archive contains a special file"
        );
        if kind.is_symlink() || kind.is_hard_link() {
            let target = entry.link_name()?.context("Link target missing")?;
            if kind.is_symlink()
                && outside == OutsideLinks::Skip
                && !link_stays_inside(&path, &target)
            {
                skipped.push(path);
                continue;
            }
            ensure!(!target.is_absolute(), "Runtime link escapes its directory");
            if kind.is_hard_link() {
                // Linking a symlink inode at another depth changes the meaning
                // of its relative target. Only existing regular files qualify.
                let mut source = directory.to_path_buf();
                for part in target.components() {
                    match part {
                        Component::Normal(name) => {
                            source.push(name);
                            ensure!(
                                !fs::symlink_metadata(&source)?.file_type().is_symlink(),
                                "Runtime hardlink traverses a symbolic link"
                            );
                        }
                        Component::CurDir => {}
                        _ => bail!("Invalid runtime hardlink source"),
                    }
                }
                ensure!(
                    fs::symlink_metadata(source)?.is_file(),
                    "Runtime hardlink source is not a regular file"
                );
            }
            let base = if kind.is_symlink() {
                path.parent().unwrap_or(Path::new(""))
            } else {
                Path::new("")
            };
            let mut depth = base
                .components()
                .filter(|c| matches!(c, Component::Normal(_)))
                .count() as i32;
            let mut entered_name = false;
            for c in target.components() {
                match c {
                    Component::Normal(_) => {
                        depth += 1;
                        entered_name = true
                    }
                    Component::ParentDir => {
                        ensure!(!entered_name, "Runtime link has ambiguous parent traversal");
                        depth -= 1;
                        ensure!(depth >= 0, "Runtime link escapes its directory")
                    }
                    Component::CurDir => {}
                    _ => bail!("Invalid runtime link"),
                }
            }
        }
        ensure!(
            entry.unpack_in(directory)?,
            "Runtime path escapes its directory"
        );
    }
    Ok(skipped)
}

/// Whether a symbolic link at `path` to a relative `target` resolves inside the archive root.
fn link_stays_inside(path: &Path, target: &Path) -> bool {
    if target.is_absolute() {
        return false;
    }
    let mut depth = path.parent().map_or(0, |parent| {
        parent
            .components()
            .filter(|c| matches!(c, Component::Normal(_)))
            .count()
    }) as i64;
    for part in target.components() {
        match part {
            Component::Normal(_) => depth += 1,
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            Component::CurDir => {}
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    fn release(name: &str, url: &str, digest: Value) -> Value {
        json!({"tag_name":"GE-Proton11-12","assets":[{"name":name,"browser_download_url":url,"size":100,"digest":digest}]})
    }
    #[test]
    fn a_path_resolved_once_still_answers_for_every_tool() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let tools = ["proton-GE-Proton10-2", "proton-GE-Proton10-25"].map(|id| root.join(id));
        for tool in &tools {
            fs::create_dir(tool).unwrap();
            fs::write(tool.join("proton"), "").unwrap();
        }
        let link = root.join("chosen");
        std::os::unix::fs::symlink(&tools[1], &link).unwrap();
        let mut resolved = HashMap::new();
        for (text, expected) in [
            (tools[0].join("proton"), [true, false]),
            (tools[1].join("proton"), [false, true]),
            (link.join("proton"), [false, true]),
            (root.join("gone/proton"), [false, false]),
            ("proton-GE-Proton10-2".into(), [false, false]),
        ] {
            let value = json!({"runtime": {"version": text}});
            for _ in 0..2 {
                let found = [&tools[0], &tools[1]]
                    .map(|tool| references_path_cached(&value, tool, tool, &mut resolved));
                assert_eq!(found, expected, "{value}");
            }
        }
    }
    #[test]
    fn a_version_whose_name_starts_with_another_is_not_that_version() {
        let temp = tempfile::tempdir().unwrap();
        let tool = |version: &str| temp.path().join(format!("proton-GE-Proton{version}"));
        let (short, long) = (tool("10-2"), tool("10-25").join("proton"));
        let refers = |text: String| references_path(&json!([text]), &short, &short);
        assert!(!refers(long.display().to_string()));
        assert!(!refers(format!("{}-custom/proton", short.display())));
        for text in ["", "/proton", ":/usr/bin", "\" --flag"] {
            assert!(refers(format!("{}{text}", short.display())), "{text}");
        }
        assert!(refers(format!("{}:{}", long.display(), short.display())));

        // Removing 10-2 leaves the pin and the known good version of a game on 10-25.
        let game = "ab".repeat(32);
        update_game_settings(temp.path(), &game, |settings| {
            settings.runtime = Some(CompatibilityConfig {
                version: long.display().to_string(),
                ..Default::default()
            });
            settings.proton = Some(ProtonState {
                current: long.clone(),
                ..Default::default()
            });
            Ok(())
        })
        .unwrap();
        assert!(unpin_games(temp.path(), &short, &short).unwrap().is_none());
        let of_long = tool("10-25");
        assert!(
            unpin_games(temp.path(), &of_long, &of_long)
                .unwrap()
                .is_some()
        );
    }
    #[test]
    fn only_known_hosts_verified_assets_and_architectures_are_offered() {
        let good = release(
            "GE-Proton11-12-x86_64.tar.gz",
            "https://github.com/GloriousEggroll/proton-ge-custom/releases/download/GE-Proton11-12/GE-Proton11-12-x86_64.tar.gz",
            json!(format!("sha256:{}", "a".repeat(64))),
        );
        assert_eq!(parse_releases("proton", &good, "x86_64").unwrap().len(), 1);
        assert!(
            parse_releases("proton", &good, "aarch64")
                .unwrap()
                .is_empty()
        );
        let mut wrong = good.clone();
        wrong["assets"][0]["browser_download_url"] = json!("https://evil.example/runtime.tar.gz");
        assert!(
            parse_releases("proton", &wrong, "x86_64")
                .unwrap()
                .is_empty()
        );
        let mut unverified = good;
        unverified["assets"][0]["digest"] = Value::Null;
        assert!(
            parse_releases("proton", &unverified, "x86_64")
                .unwrap()
                .is_empty()
        );
        assert!(parse_releases("bogus", &json!([]), "x86_64").is_err());
    }
    #[test]
    fn proton_cachyos_offers_one_verified_build_per_release_for_the_cpu() {
        // Trimmed from the real CachyOS/proton-cachyos release list: a nightly (prerelease),
        // a full release, one with no digest and no checksum file, and one without a v3 build.
        let list: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/proton-cachyos-releases.json"
        ))
        .unwrap();
        let names = |arch| {
            parse_releases("proton-cachyos", &list, arch)
                .unwrap()
                .into_iter()
                .map(|r| {
                    assert!(r.digest.is_some() && r.checksum_url.is_some());
                    (r.version, r.name)
                })
                .collect::<Vec<_>>()
        };
        let pair = |v: &str, n: &str| (v.to_string(), n.to_string());
        assert_eq!(
            names("x86_64_v3"),
            [
                pair(
                    "cachyos-11.0-20261015-slr",
                    "proton-cachyos-11.0-20261015-slr-x86_64_v3.tar.xz"
                ),
                pair(
                    "cachyos-10.0-20260601-slr",
                    "proton-cachyos-10.0-20260601-slr-x86_64.tar.xz"
                ),
            ]
        );
        assert_eq!(
            names("x86_64"),
            [
                pair(
                    "cachyos-11.0-20261015-slr",
                    "proton-cachyos-11.0-20261015-slr-x86_64.tar.xz"
                ),
                pair(
                    "cachyos-10.0-20260601-slr",
                    "proton-cachyos-10.0-20260601-slr-x86_64.tar.xz"
                ),
            ]
        );
        assert_eq!(
            names("aarch64")[0].1,
            "proton-cachyos-11.0-20261015-slr-arm64.tar.xz"
        );
        assert_eq!(cpu_level("x86_64", true), "x86_64_v3");
        assert_eq!(cpu_level("x86_64", false), "x86_64");
        assert_eq!(cpu_level("aarch64", true), "aarch64");
        assert!(is_proton_kind("proton") && is_proton_kind("proton-cachyos"));
        assert!(!is_proton_kind("wine"));
    }
    #[test]
    fn releases_carry_their_publication_day_when_upstream_gives_one() {
        let mut v = release(
            "GE-Proton11-12-x86_64.tar.gz",
            "https://github.com/GloriousEggroll/proton-ge-custom/releases/download/GE-Proton11-12/GE-Proton11-12-x86_64.tar.gz",
            json!(format!("sha256:{}", "a".repeat(64))),
        );
        v["published_at"] = json!("2026-11-02T18:04:11Z");
        let found = parse_releases("proton", &v, "x86_64").unwrap();
        assert_eq!(found[0].published.as_deref(), Some("2026-11-02"));
        assert_eq!(
            serde_json::to_value(&found[0]).unwrap()["published"],
            "2026-11-02"
        );
        v["published_at"] = json!("yesterday");
        assert_eq!(
            parse_releases("proton", &v, "x86_64").unwrap()[0].published,
            None
        );
        // Job records written before the field existed still read.
        let old = json!({"kind":"proton","version":"v","name":"n","url":"u","size":0,"digest":null,"checksum_url":null});
        assert!(
            serde_json::from_value::<Release>(old)
                .unwrap()
                .published
                .is_none()
        );
    }
    #[test]
    fn old_wine_assets_require_the_matching_published_checksum() {
        let v = json!({"tag_name":"GE-Proton8-26","assets":[{"name":"wine-lutris-GE-Proton8-26-x86_64.tar.xz","browser_download_url":"https://github.com/GloriousEggroll/wine-ge-custom/releases/download/GE-Proton8-26/wine-lutris-GE-Proton8-26-x86_64.tar.xz"},{"name":"wine-lutris-GE-Proton8-26-x86_64.sha512sum","browser_download_url":"https://github.com/GloriousEggroll/wine-ge-custom/releases/download/GE-Proton8-26/wine-lutris-GE-Proton8-26-x86_64.sha512sum"}]});
        let found = parse_releases("wine", &v, "x86_64").unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].checksum_url.is_some());
    }
    fn archive(kind: tar::EntryType, path: &str, link: Option<&str>) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(kind);
        h.set_size(0);
        h.set_mode(0o755);
        if let Some(link) = link {
            h.set_link_name(link).unwrap()
        }
        h.set_cksum();
        builder.append_data(&mut h, path, std::io::empty()).unwrap();
        builder.into_inner().unwrap()
    }
    #[test]
    fn extraction_refuses_escape_links_and_special_files() {
        let out = tempfile::tempdir().unwrap();
        assert!(
            extract_checked(
                std::io::Cursor::new(archive(
                    tar::EntryType::Symlink,
                    "package/link",
                    Some("../../outside")
                )),
                out.path()
            )
            .is_err()
        );
        assert!(
            extract_checked(
                std::io::Cursor::new(archive(tar::EntryType::Char, "package/device", None)),
                out.path()
            )
            .is_err()
        );
        assert!(!out.path().join("package/device").exists());
    }
    #[test]
    fn a_family_may_skip_links_outside_the_tool_and_keep_the_rest() {
        let mut builder = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_size(3);
        h.set_mode(0o755);
        h.set_cksum();
        builder
            .append_data(&mut h, "tool/proton", &b"abc"[..])
            .unwrap();
        for (path, target) in [
            ("tool/share/system.conf", "/etc/drirc"),
            ("tool/share/up.conf", "../../../outside"),
            ("tool/share/inside", "../proton"),
        ] {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(tar::EntryType::Symlink);
            h.set_size(0);
            h.set_mode(0o777);
            h.set_link_name(target).unwrap();
            h.set_cksum();
            builder.append_data(&mut h, path, std::io::empty()).unwrap();
        }
        let data = builder.into_inner().unwrap();
        let refused = tempfile::tempdir().unwrap();
        assert!(extract_checked(std::io::Cursor::new(data.clone()), refused.path()).is_err());
        let out = tempfile::tempdir().unwrap();
        let skipped =
            extract_with(std::io::Cursor::new(data), out.path(), OutsideLinks::Skip).unwrap();
        assert_eq!(
            skipped,
            vec![
                PathBuf::from("tool/share/system.conf"),
                PathBuf::from("tool/share/up.conf")
            ]
        );
        assert!(fs::symlink_metadata(out.path().join("tool/share/system.conf")).is_err());
        assert!(fs::symlink_metadata(out.path().join("tool/share/up.conf")).is_err());
        assert_eq!(
            fs::read(out.path().join("tool/share/inside")).unwrap(),
            b"abc"
        );
        // Only the family that asks for it skips; the others refuse.
        assert_eq!(
            family_for_kind("proton-wineland").map(|f| f.outside_links),
            Some(OutsideLinks::Skip)
        );
        assert!(
            families()
                .iter()
                .filter(|f| f.kind != "proton-wineland")
                .all(|f| f.outside_links == OutsideLinks::Refuse)
        );
    }
    #[test]
    fn extraction_supports_normal_runner_files_and_internal_links() {
        let out = tempfile::tempdir().unwrap();
        let mut builder = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_size(3);
        h.set_mode(0o755);
        h.set_cksum();
        builder
            .append_data(&mut h, "runner/bin/wine", &b"abc"[..])
            .unwrap();
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Link);
        h.set_size(0);
        h.set_mode(0o755);
        h.set_link_name("runner/bin/wine").unwrap();
        h.set_cksum();
        builder
            .append_data(&mut h, "runner/bin/wine64", std::io::empty())
            .unwrap();
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Symlink);
        h.set_size(0);
        h.set_mode(0o755);
        h.set_link_name("../bin/wine").unwrap();
        h.set_cksum();
        builder
            .append_data(&mut h, "runner/lib/wine", std::io::empty())
            .unwrap();
        let data = builder.into_inner().unwrap();
        extract_checked(std::io::Cursor::new(data), out.path()).unwrap();
        assert_eq!(
            fs::read(out.path().join("runner/bin/wine")).unwrap(),
            b"abc"
        );
        assert_eq!(
            fs::read(out.path().join("runner/bin/wine64")).unwrap(),
            b"abc"
        );
        assert_eq!(
            fs::read(out.path().join("runner/lib/wine")).unwrap(),
            b"abc"
        );
    }
    #[test]
    fn removal_refuses_nonmanaged_and_configured_runners() {
        let out = tempfile::tempdir().unwrap();
        let m = RuntimeManager::new(out.path().join("runtimes\""));
        assert!(m.remove("../../elsewhere", out.path()).is_err());
        let dir = m.root.join("proton-test");
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("proton");
        fs::write(&exe, "runner").unwrap();
        let installed = Installed {
            id: "proton-test".into(),
            kind: "proton".into(),
            version: "test".into(),
            executable: exe.clone(),
        };
        fs::write(
            dir.join("mygs-runtime.json"),
            serde_json::to_vec(&installed).unwrap(),
        )
        .unwrap();
        fs::write(
            out.path().join("compatibility-games.json"),
            serde_json::to_vec(&json!({"game":{"runner_path":exe}})).unwrap(),
        )
        .unwrap();
        assert!(m.remove("proton-test", out.path()).is_err());
        assert!(dir.exists());
        fs::remove_file(out.path().join("compatibility-games.json")).unwrap();
        fs::create_dir(m.root.join("alias")).unwrap();
        fs::write(
            out.path().join("compatibility-games.json"),
            serde_json::to_vec(
                &json!({"game": {"runner_path": m.root.join("alias/../proton-test/proton")}}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(m.remove("proton-test", out.path()).is_err());
        fs::remove_file(out.path().join("compatibility-games.json")).unwrap();
        let linked = out.path().join("selected-proton");
        std::os::unix::fs::symlink(&exe, &linked).unwrap();
        fs::write(
            out.path().join("compatibility-games.json"),
            serde_json::to_vec(&json!({"customRunnerPaths": [linked]})).unwrap(),
        )
        .unwrap();
        assert!(m.remove("proton-test", out.path()).is_err());
        fs::write(
            out.path().join("compatibility-games.json"),
            b"invalid config",
        )
        .unwrap();
        assert!(m.remove("proton-test", out.path()).is_err());
        assert!(dir.exists());
        fs::remove_file(out.path().join("compatibility-games.json")).unwrap();
        CompatibilityConfig {
            default_runner: RunnerKind::Native,
            ..Default::default()
        }
        .save(out.path())
        .unwrap();
        m.remove("proton-test", out.path()).unwrap();
        assert!(!dir.exists());
    }
    #[test]
    fn removal_protects_shared_pins_and_effective_latest() {
        let out = tempfile::tempdir().unwrap();
        let manager = RuntimeManager::new(out.path().join("runtimes"));
        let dir = manager.root.join("proton-fixture");
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("proton");
        fs::write(&exe, "fixture").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        let item = Installed {
            id: "proton-fixture".into(),
            kind: "proton".into(),
            version: "GE-Proton10-2".into(),
            executable: exe.clone(),
        };
        fs::write(
            dir.join("mygs-runtime.json"),
            serde_json::to_vec(&item).unwrap(),
        )
        .unwrap();
        let settings_root = out.path().join("epic");
        fs::create_dir(&settings_root).unwrap();
        let config = CompatibilityConfig {
            default_runner: RunnerKind::Proton,
            family: "ge-proton".into(),
            ..Default::default()
        };
        config.save(out.path()).unwrap();
        assert!(manager.remove("proton-fixture", &settings_root).is_err());
        // With no file the default is Latest of the default family, not this one.
        fs::remove_file(out.path().join("compatibility.json")).unwrap();
        let mut pin = config;
        pin.version = exe.to_string_lossy().into_owned();
        save_game_settings(
            out.path(),
            &"ab".repeat(32),
            &GameSettings {
                runtime: Some(pin),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(manager.remove("proton-fixture", &settings_root).is_err());
        fs::remove_file(out.path().join("compatibility-games.json")).unwrap();
        CompatibilityConfig {
            default_runner: RunnerKind::Native,
            ..Default::default()
        }
        .save(out.path())
        .unwrap();
        manager.remove("proton-fixture", &settings_root).unwrap();
    }
    #[test]
    fn removal_refuses_a_runtime_used_as_an_interpreter_argument() {
        let out = tempfile::tempdir().unwrap();
        fs::create_dir(out.path().join("real-data")).unwrap();
        std::os::unix::fs::symlink(out.path().join("real-data"), out.path().join("data-link"))
            .unwrap();
        let m = RuntimeManager::new(out.path().join("data-link/runtimes"));
        let dir = m.root.join("umu-test");
        fs::create_dir_all(&dir).unwrap();
        let executable = dir.join("umu-run");
        fs::write(&executable, b"external runtime").unwrap();
        let installed = Installed {
            id: "umu-test".into(),
            kind: "umu".into(),
            version: "test".into(),
            executable: executable.clone(),
        };
        fs::write(
            dir.join("mygs-runtime.json"),
            serde_json::to_vec(&installed).unwrap(),
        )
        .unwrap();
        // A shell builtin blocks on our pipe, so no real runtime is executed and
        // parent death closes stdin. Its executable is /bin/sh, not umu-run.
        let mut child = Command::new("/bin/sh")
            .args(["-c", "read _"])
            .arg(executable.canonicalize().unwrap())
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let refused = m.remove("umu-test", out.path()).is_err();
        let _ = child.kill();
        child.wait().unwrap();
        assert!(refused, "a running interpreter runtime was removed");
        assert!(dir.exists());
        m.remove("umu-test", out.path()).unwrap();
    }
}

#[cfg(test)]
mod chained_link_tests {
    use super::*;
    fn link(builder: &mut tar::Builder<Vec<u8>>, path: &str, target: &str) {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Symlink);
        h.set_size(0);
        h.set_mode(0o777);
        h.set_link_name(target).unwrap();
        h.set_cksum();
        builder.append_data(&mut h, path, std::io::empty()).unwrap();
    }
    #[test]
    fn archive_links_cannot_change_the_effective_parent_of_a_later_link() {
        let mut tar = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Directory);
        h.set_mode(0o755);
        h.set_size(0);
        h.set_cksum();
        tar.append_data(&mut h, "package", std::io::empty())
            .unwrap();
        link(&mut tar, "package/parent", "..");
        link(&mut tar, "package/parent/escape", "../../outside");
        let out = tempfile::tempdir().unwrap();
        assert!(
            extract_checked(std::io::Cursor::new(tar.into_inner().unwrap()), out.path()).is_err()
        );
        assert!(!out.path().join("escape").is_symlink());
    }
    #[test]
    fn aliases_cannot_be_followed_by_parent_traversal_in_link_targets() {
        let mut tar = tar::Builder::new(Vec::new());
        link(&mut tar, "escape", "future/../outside");
        let out = tempfile::tempdir().unwrap();
        assert!(
            extract_checked(std::io::Cursor::new(tar.into_inner().unwrap()), out.path()).is_err()
        );
    }

    #[test]
    fn hardlinks_cannot_relocate_a_relative_symbolic_link() {
        let mut tar = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Directory);
        h.set_mode(0o755);
        h.set_size(0);
        h.set_cksum();
        tar.append_data(&mut h, "package", std::io::empty())
            .unwrap();
        link(&mut tar, "package/link", "..");
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Link);
        h.set_size(0);
        h.set_mode(0o755);
        h.set_link_name("package/link").unwrap();
        h.set_cksum();
        tar.append_data(&mut h, "escape", std::io::empty()).unwrap();
        let out = tempfile::tempdir().unwrap();
        assert!(
            extract_checked(std::io::Cursor::new(tar.into_inner().unwrap()), out.path()).is_err()
        );
        assert!(!out.path().join("escape").is_symlink());
    }
}

#[cfg(test)]
mod removal_publication_tests {
    use super::*;
    #[test]
    fn retired_read_only_directories_can_be_reclaimed_without_following_links() {
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let package = temp.path().join("package");
        let nested = package.join("read-only");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("owned"), b"package bytes").unwrap();
        let outside = temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("save"), b"newer progress").unwrap();
        std::os::unix::fs::symlink(&outside, nested.join("external-link")).unwrap();
        fs::set_permissions(&nested, fs::Permissions::from_mode(0o555)).unwrap();
        retire_directory_using(&package, |retired| {
            fs::remove_dir_all(retired).map_err(Into::into)
        })
        .unwrap();
        assert_eq!(fs::read(outside.join("save")).unwrap(), b"newer progress");
    }
    #[test]
    fn interrupted_deletion_never_leaves_a_published_partial_runtime() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("wine-1");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("wine"), b"runtime").unwrap();
        fs::set_permissions(path.join("wine"), fs::Permissions::from_mode(0o700)).unwrap();
        let item = Installed {
            id: "wine-1".into(),
            kind: "wine".into(),
            version: "1".into(),
            executable: path.join("wine"),
        };
        fs::write(
            path.join("mygs-runtime.json"),
            serde_json::to_vec(&item).unwrap(),
        )
        .unwrap();
        let manager = RuntimeManager::new(temp.path().to_path_buf());
        assert_eq!(manager.installed().unwrap().len(), 1);
        assert!(
            retire_directory_using(&path, |retired| {
                fs::remove_file(retired.join("wine"))?;
                bail!("simulated deletion failure")
            })
            .is_err()
        );
        assert!(
            !path.exists(),
            "The publication name must disappear before any recursive deletion"
        );
        assert!(manager.installed().unwrap().is_empty());
        let retired = fs::read_dir(temp.path())
            .unwrap()
            .filter_map(Result::ok)
            .find(|entry| {
                entry
                    .file_name()
                    .as_encoded_bytes()
                    .starts_with(b".removing-")
            })
            .unwrap();
        assert!(retired.path().join("mygs-runtime.json").is_file());
    }
}
