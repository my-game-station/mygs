//! Install extensions from GitHub: release package first, source build fallback.
//! Downloads use curl, sources use git, packages unpack safely with the archive module.
use crate::adapter::{AdapterSpec, hello_blocking};
use crate::agreed::{Agreed, AgreedFile};
use crate::archive::{ArchiveKind, unpack};
use crate::channels::{ChannelInfo, ChannelLookup, ReleaseList};
use crate::forge::{self, Forge, Latest};
use crate::manifest::{Manifest, expand, safe_relative, valid_id};
use crate::protocol::{anchored, open_child, open_directory_no_links};
use crate::version::{higher, newest_test, numbered};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

pub use crate::appimage::FOLDER as RECOMP_APPIMAGE_FOLDER;
pub use crate::archive::PackageRefused;
pub use crate::install_recomp::{
    IdTaken, MARKER as RECOMP_MARKER, RecompFileChanged, RecompFileMissing, RecompFilesKept,
    RecompFolderTaken, RecompPrograms, RecompRollbackUnsupported, pick_recomp_asset,
    recomp_folder_of, repo_identity,
};
pub use crate::release_tree::MAX_STATE as RECOMP_MAX_STATE;

pub(crate) const MAX_PACKAGE: u64 = 4 << 30;
pub(crate) const MAX_UNPACKED: u64 = 4 << 30;
const MAX_MANIFEST: u64 = 64 * 1024;
const MAX_BUILD_LOG: u64 = 1024 * 1024;
const MAX_SHA256_FILE: u64 = 1024;
const MAX_SHA256_SUMS: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRef {
    pub host: String,
    pub owner: String,
    pub repo: String,
    pub tag: Option<String>,
    pub forge: Option<Forge>,
}

impl RepoRef {
    /// The canonical repository URL, `https://<host>/<owner path>/<repo>`.
    pub fn canonical_url(&self) -> String {
        format!("https://{}/{}/{}", self.host, self.owner, self.repo)
    }
}

/// A version folder name: what `Manifest` allows, so `.previous` cannot point outside `<id>/`.
pub(crate) fn valid_version_dir(v: &str) -> bool {
    safe_relative(v).is_ok() && !v.contains('/') && v != "data"
}

pub(crate) fn name_ok(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 100
        && n != "."
        && n != ".."
        && n.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

fn tag_ok(t: &str) -> bool {
    name_ok(t) && !t.contains("..")
}

pub fn parse_repo_url(url: &str) -> Result<RepoRef> {
    let rest = url
        .trim()
        .strip_prefix("https://")
        .context("only https://<host>/<owner>/<repo> URLs are accepted")?;
    let (host, path) = rest
        .split_once('/')
        .context("use https://<host>/<owner>/<repo>")?;
    let host = crate::sources::canonical_host(host).context("invalid repository host")?;
    if host
        .rsplit('.')
        .next()
        .is_some_and(|last| last.chars().all(|c| c.is_ascii_digit()))
    {
        bail!("invalid repository host");
    }
    let path = path.trim_end_matches('/');
    if path.is_empty() {
        bail!("use https://<host>/<owner>/<repo>");
    }
    let mut parts: Vec<&str> = path.split('/').collect();
    if parts.iter().any(|p| p.is_empty()) {
        bail!("use https://<host>/<owner>/<repo>");
    }
    let forge = Forge::from_host(&host);
    let mut tag = None;
    let gitlab = forge == Some(Forge::GitLab);
    let unknown = forge.is_none();
    let has_tail = |parts: &[&str], prefix: &[&str]| -> bool {
        parts.len() > prefix.len() + 1
            && parts[parts.len() - 1 - prefix.len()..parts.len() - 1] == *prefix
    };
    if (gitlab || unknown)
        && (has_tail(&parts, &["-", "tree"]) || has_tail(&parts, &["-", "releases"]))
    {
        // GitLab and self-hosted GitLab format URLs before the host is probed.
        tag = Some(parts[parts.len() - 1]);
        parts.truncate(parts.len() - 3);
    } else if !gitlab && (forge == Some(Forge::GitHub) || unknown) {
        if has_tail(&parts, &["releases", "tag"]) {
            tag = Some(parts[parts.len() - 1]);
            parts.truncate(parts.len() - 3);
        } else if has_tail(&parts, &["tree"]) {
            tag = Some(parts[parts.len() - 1]);
            parts.truncate(parts.len() - 2);
        }
    }
    ensure!(
        parts.len() >= 2,
        "use https://<host>/<owner>/<repo>, optionally with /tree/<tag>"
    );
    let repo = parts.pop().unwrap();
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let owners = if host == "github.com" { 1..=1 } else { 1..=4 };
    ensure!(
        owners.contains(&parts.len()) && parts.iter().all(|s| name_ok(s)) && name_ok(repo),
        "invalid repository owner or name"
    );
    if let Some(t) = tag {
        ensure!(tag_ok(t), "invalid tag {t:?}");
    }
    Ok(RepoRef {
        host,
        owner: parts.join("/"),
        repo: repo.into(),
        tag: tag.map(Into::into),
        forge,
    })
}

/// Error a `Fetch` returns when the server says the resource does not exist.
#[derive(Debug)]
pub struct NotFound;

impl std::fmt::Display for NotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not found")
    }
}

impl std::error::Error for NotFound {}

/// Error a `Fetch` returns on HTTP 403 or 429: stop asking until `until` (Unix seconds), when
/// the server said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimited {
    pub until: Option<u64>,
    /// The refused request went to GitHub, so the message names GitHub's own limit.
    pub github: bool,
}

impl RateLimited {
    fn for_url(url: &str, until: Option<u64>) -> Self {
        Self {
            until,
            github: url_forge(url) == Forge::GitHub,
        }
    }
}

impl std::fmt::Display for RateLimited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.github {
            f.write_str("GitHub's request limit was reached; try again later")
        } else {
            f.write_str("The repository host refused the request; try again later")
        }
    }
}

impl std::error::Error for RateLimited {}

/// Error `prepare_release` returns when a tag has no release package of its own version.
#[derive(Debug, Clone, Copy)]
pub struct NoPackage {
    /// Whether a release was found at all.
    pub released: bool,
}

impl std::fmt::Display for NoPackage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("This release has no package MyGS can install.")
    }
}

impl std::error::Error for NoPackage {}

/// The ref has neither `myextension.toml` nor `recomplauncher.json`.
#[derive(Debug)]
pub struct ManifestMissing;

impl std::fmt::Display for ManifestMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the repository has no myextension.toml")
    }
}

impl std::error::Error for ManifestMissing {}

/// Error an install, rollback or release check returns when the manifest speaks a protocol this host does not.
#[derive(Debug)]
pub struct OldProtocol;

impl std::fmt::Display for OldProtocol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("This version was made for an older MyGS.")
    }
}

impl std::error::Error for OldProtocol {}

/// The cached page description, beside the data folder.
pub const PAGE_CACHE: &str = ".page-cache.json";

/// The certified executables of the current release, beside the data folder.
pub const GENERATED_RECORD: &str = ".generated.json";

pub(crate) fn lock_release(ext: &Path, mode: libc::c_int) -> Result<File> {
    let directory = open_directory_no_links(ext)?;
    loop {
        if unsafe { libc::flock(directory.as_raw_fd(), mode) } == 0 {
            return Ok(directory);
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != ErrorKind::Interrupted {
            return Err(error).context("could not lock extension release");
        }
    }
}

/// Lock the extension's release commit point and pin the current marker and version folder.
/// Both handles identify the release even across rollback or same-version repair.
pub fn lock_current_release(install: &Path) -> Result<(File, [File; 2])> {
    current_release(install, libc::LOCK_EX)
}

/// Allow concurrent workers and planners to pin the same installed release.
pub fn hold_current_release(install: &Path) -> Result<(File, [File; 2])> {
    current_release(install, libc::LOCK_SH)
}

fn current_release(install: &Path, mode: libc::c_int) -> Result<(File, [File; 2])> {
    let ext = install.parent().context("missing extension directory")?;
    let version = install.file_name().context("missing version directory")?;
    let directory = lock_release(ext, mode)?;
    let marker = open_child(&directory, ".current".as_ref(), 0)?;
    ensure!(
        marker.metadata()?.is_file(),
        "invalid extension version marker"
    );
    let mut text = String::new();
    (&marker).take(MAX_MANIFEST + 1).read_to_string(&mut text)?;
    ensure!(
        text.len() as u64 <= MAX_MANIFEST
            && version == text.trim()
            && valid_version_dir(text.trim()),
        "the installed extension version changed"
    );
    let folder = open_child(&directory, version, libc::O_DIRECTORY)?;
    Ok((directory, [marker, folder]))
}

pub(crate) fn invalidate_release_records(directory: &File) -> Result<()> {
    let ext = anchored(directory);
    match fs::remove_file(ext.join(GENERATED_RECORD)) {
        Ok(()) => directory
            .sync_all()
            .context("could not sync generated record invalidation")?,
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e).context("could not invalidate generated executable record"),
    }
    let _ = fs::remove_file(ext.join(PAGE_CACHE));
    Ok(())
}

/// Error an install returns when it was cancelled before the new version was put in place.
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cancelled; nothing was installed")
    }
}

impl std::error::Error for Cancelled {}

pub trait Fetch {
    /// A missing resource must be reported as `NotFound`, HTTP 403 and 429 as `RateLimited`
    /// (checked with `downcast_ref`).
    fn bytes(&self, url: &str, limit: u64) -> Result<Vec<u8>>;
    fn file(&self, url: &str, dest: &Path, limit: u64) -> Result<()>;
    /// `file` that reports the bytes written so far and stops (with `Cancelled`) once
    /// `cancelled` turns true. The default only checks before and after.
    fn file_progress(
        &self,
        url: &str,
        dest: &Path,
        limit: u64,
        progress: &dyn Fn(u64),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        if cancelled() {
            return Err(Cancelled.into());
        }
        self.file(url, dest, limit)?;
        progress(fs::metadata(dest).map_or(0, |m| m.len()));
        Ok(())
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// When a rate-limited response says to try again: `retry-after` (seconds) or
/// `x-ratelimit-reset` (Unix seconds), read from the last header block curl wrote.
pub fn retry_time(headers: &str, now: u64) -> Option<u64> {
    let block = headers
        .rsplit("\r\n\r\n")
        .find(|b| !b.trim().is_empty())
        .unwrap_or(headers);
    let value = |name: &str| {
        block.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case(name)
                .then(|| v.trim().parse::<u64>().ok())
                .flatten()
        })
    };
    // Never more than a day: a far or broken time must not stop checks for good.
    let cap = now.saturating_add(24 * 60 * 60);
    value("retry-after")
        .map(|s| now.saturating_add(s))
        .or_else(|| value("x-ratelimit-reset"))
        .map(|t| t.min(cap))
}

pub struct Curl;

fn url_forge(url: &str) -> Forge {
    let host = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .unwrap_or("");
    if host == "github.com"
        || host.ends_with(".github.com")
        || host == "githubusercontent.com"
        || host.ends_with(".githubusercontent.com")
    {
        Forge::GitHub
    } else {
        Forge::from_host(host).unwrap_or(Forge::Gitea)
    }
}

impl Curl {
    fn command(limit: u64, max_time: &str, forge: Forge) -> Command {
        let mut c = Command::new("curl");
        let accept = if forge == Forge::GitHub {
            "Accept: application/vnd.github+json"
        } else {
            "Accept: application/json"
        };
        // `-q` first: ignore ~/.curlrc.
        c.arg("-q")
            .args([
                "--fail",
                "--silent",
                "--show-error",
                "--globoff",
                "--location",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
            ])
            .args(["--max-time", max_time, "--max-filesize", &limit.to_string()])
            .args(["-H", accept, "-H", "User-Agent: mygs"]);
        c
    }
}

impl Fetch for Curl {
    fn bytes(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
        let headers = tempfile::NamedTempFile::new()?;
        let out = Self::command(limit, "60", url_forge(url))
            .arg("--dump-header")
            .arg(headers.path())
            .arg("--")
            .arg(url)
            .output()
            .context("curl is required")?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        // With --fail, an HTTP error status makes curl exit 22 and print "returned error: <status>".
        if out.status.code() == Some(22) && stderr.contains("returned error: 404") {
            return Err(NotFound.into());
        }
        if out.status.code() == Some(22)
            && (stderr.contains("returned error: 403") || stderr.contains("returned error: 429"))
        {
            let text = fs::read_to_string(headers.path()).unwrap_or_default();
            return Err(RateLimited::for_url(url, retry_time(&text, unix_now())).into());
        }
        ensure!(out.status.success(), "download failed: {}", stderr.trim());
        ensure!(out.stdout.len() as u64 <= limit, "response too large");
        Ok(out.stdout)
    }
    fn file(&self, url: &str, dest: &Path, limit: u64) -> Result<()> {
        // ponytail: `--max-filesize` caps a streaming download only on curl 8.4+; older
        // curl caps only when the server sends Content-Length. The size check after the
        // download is the backstop (the file can briefly exceed `limit` on old curl).
        let out = Self::command(limit, "3600", url_forge(url))
            .arg("-o")
            .arg(dest)
            .arg("--")
            .arg(url)
            .output()
            .context("curl is required")?;
        ensure!(
            out.status.success(),
            "download failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        ensure!(fs::metadata(dest)?.len() <= limit, "download too large");
        Ok(())
    }
    fn file_progress(
        &self,
        url: &str,
        dest: &Path,
        limit: u64,
        progress: &dyn Fn(u64),
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let mut child = Self::command(limit, "3600", url_forge(url))
            .arg("-o")
            .arg(dest)
            .arg("--")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("curl is required")?;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Cancelled.into());
            }
            progress(fs::metadata(dest).map_or(0, |m| m.len()));
            std::thread::sleep(Duration::from_millis(250));
        };
        let mut stderr = String::new();
        if let Some(mut e) = child.stderr.take() {
            use std::io::Read;
            let _ = e.read_to_string(&mut stderr);
        }
        ensure!(status.success(), "download failed: {}", stderr.trim());
        let size = fs::metadata(dest)?.len();
        ensure!(size <= limit, "download too large");
        progress(size);
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub enum Method {
    Release {
        url: String,
        name: String,
        size: u64,
        sha256: String,
    },
    Source {
        missing: Vec<String>,
    },
    /// A folder on this machine holding the package tree (`extensions.install_local`).
    Local {
        path: PathBuf,
    },
    Recomp {
        asset: forge::Asset,
        sha256: String,
        /// The release the asset is from.
        tag: String,
        /// The inspected `recomplauncher.json`: what the release's own file is compared with, and
        /// what an AppImage without its own gets.
        file: Vec<u8>,
    },
}

#[derive(Debug, Clone)]
pub struct Summary {
    pub repo: RepoRef,
    pub commit: String,
    pub manifest: Manifest,
    pub method: Method,
    /// The forge marks the release used as a pre-release (a source build at its tag too).
    pub prerelease: bool,
    /// When the release used was published; empty without one, or when the forge does not say.
    pub published_at: String,
    /// The tag of the release used, also when the address named none. `None` without a release
    /// (a build from source). Only shown and compared: `repo.tag` says what the install is pinned to.
    pub tag: Option<String>,
    pub recomp_programs: Option<RecompPrograms>,
}

/// `<id>/.source.json`: where the installed version came from (written on every install).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// The repository, `https://<host>/<owner path>/<repo>`; update checks read the latest release of it.
    pub url: String,
    pub owner: String,
    pub repo: String,
    /// The forge the host was probed as; old records without it were GitHub.
    #[serde(default)]
    pub forge: Forge,
    pub commit: String,
    /// The tag the install was pinned to: one the URL named, or the test release it picked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// `release` or `source`.
    pub method: String,
    pub version: String,
    /// The id of the channel the emulator followed when this version was installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// The release was a pre-release when it was installed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prerelease: bool,
    /// When the installed release was published: a tag can get a new release later. Empty in
    /// older records.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub published_at: String,
    /// The package it was installed from; missing for a source build and in older records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<AgreedFile>,
}

impl Source {
    /// The repository to request, with the forge this install recorded.
    pub fn repo(&self) -> Result<RepoRef> {
        let mut repo = parse_repo_url(&self.url)?;
        repo.forge = Some(self.forge);
        Ok(repo)
    }
}

/// Whether the installed release `source` records is a pre-release: the release list wins, since
/// a project can make the same release a stable one later.
fn on_test_release(list: Option<&ReleaseList>, source: &Source) -> bool {
    list.and_then(|l| l.prerelease(source.tag.as_deref(), &source.version))
        .unwrap_or(source.prerelease)
}

/// `<id>/.update.json`: the last update check. `version` and `tag` name the newest release of
/// the chosen `channel`; `available` is true when it is newer than the installed one and not
/// `skipped`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub available: bool,
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// The id of the offered release's own channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// The offered version is a pre-release.
    #[serde(default)]
    pub prerelease: bool,
    /// What the owner agrees to by taking the offer. `None` until a check read the release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agreed: Option<Agreed>,
    pub checked_at: Option<String>,
    /// A version the owner chose to skip; not offered until a newer one appears.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
}

/// What an install reports while it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Downloading,
    Checking,
    Installing,
}

/// Progress, cancel and channel of one install. `Default` is a plain install.
#[derive(Default)]
pub struct Hooks<'a> {
    pub stage: Option<&'a (dyn Fn(Stage) + Sync)>,
    /// `(done, total)` bytes of the package download.
    pub progress: Option<&'a (dyn Fn(u64, u64) + Sync)>,
    /// Checked during the download and before each step up to the swap; once true the install
    /// stops with `Cancelled` and leaves the installed version as it was.
    pub cancelled: Option<&'a (dyn Fn() -> bool + Sync)>,
    /// The channel id recorded in `.source.json`.
    pub channel: Option<String>,
}

impl Hooks<'_> {
    pub(crate) fn stage(&self, s: Stage) {
        if let Some(f) = self.stage {
            f(s);
        }
    }
    pub(crate) fn stop_if_cancelled(&self) -> Result<()> {
        if self.cancelled.is_some_and(|c| c()) {
            return Err(Cancelled.into());
        }
        Ok(())
    }
}

/// Now as `YYYY-MM-DDTHH:MM:SSZ`.
fn utc_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // Civil date from days since 1970-01-01 (Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// `YYYY-MM-DDTHH:MM:SSZ` (as `.update.json` stores it) as Unix seconds.
pub fn parse_utc(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() != 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'Z'
    {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (hh, mm, ss) = (n(11..13)?, n(14..16)?, n(17..19)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    // Days since 1970-01-01 (Hinnant's algorithm, the inverse of `utc_now`).
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86400 + hh * 3600 + mm * 60 + ss).ok()
}

pub struct Installer<F: Fetch> {
    pub root: PathBuf,
    pub api: String,
    pub raw: String,
    pub clone_base: String,
    pub arch: String,
    /// Release download URLs must start with this (production: `https://`).
    pub download_prefix: String,
    /// Value of `GIT_ALLOW_PROTOCOL` for git commands (production: `https`).
    pub git_protocols: String,
    /// The game folder a recomp installs into (`{install}`), created by the host.
    pub recomp_install: Option<PathBuf>,
    /// The recomp's data folder (`{data}`), created private by the host.
    pub recomp_data: Option<PathBuf>,
    /// The hash of the one release file whose changes the owner accepted for this install.
    pub recomp_accepted: Option<String>,
    /// The owner was not shown that this update starts other programs than the installed version,
    /// so the install asks.
    pub recomp_unseen: bool,
    /// Test hook: when true, the update stops after the game files are swapped and before
    /// the version marker moves, as a crash would.
    #[cfg(debug_assertions)]
    pub crash_after_recomp_swap: Option<std::sync::Arc<dyn Fn() -> bool + Send + Sync>>,
    /// Host logger, when the caller has one.
    pub log: Option<fn(&str)>,
    pub fetch: F,
}

fn json(bytes: &[u8]) -> Result<Value> {
    serde_json::from_slice(bytes).context("invalid JSON from the forge")
}

/// 64 lowercase hex characters, as STANDARD.md section 3 requires.
fn hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// Make every directory under `root` writable so it can be deleted (build output may be read-only).
pub(crate) fn make_writable(root: &Path) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(meta) = fs::symlink_metadata(&dir) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let _ = fs::set_permissions(
            &dir,
            fs::Permissions::from_mode(meta.permissions().mode() | 0o700),
        );
        if let Ok(rd) = fs::read_dir(&dir) {
            stack.extend(rd.flatten().map(|e| e.path()));
        }
    }
}

/// A staging directory that is made writable before it is deleted.
struct Staging(Option<tempfile::TempDir>);

impl Staging {
    fn path(&self) -> &Path {
        self.0.as_ref().expect("staging still held").path()
    }

    /// Leave the folder on disk for the next scan to finish from.
    fn keep(mut self) {
        if let Some(directory) = self.0.take() {
            let _ = directory.keep();
        }
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if let Some(directory) = &self.0 {
            make_writable(directory.path());
        }
    }
}

fn on_path(tool: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| {
        std::env::split_paths(&p).any(|d| {
            fs::metadata(d.join(tool))
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    })
}

fn private_dir(p: &Path) -> Result<()> {
    fs::create_dir_all(p)?;
    fs::set_permissions(p, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

pub(crate) fn write_atomic(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent() {
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// Prefix of the side folder a repair swap leaves behind if it is interrupted.
pub(crate) const REPAIR_OLD: &str = ".repair-old-";

/// Exchange two directories in one step; where the filesystem cannot, move the old one aside
/// and put the new one in place (undone if that fails). The old content ends up at `new`.
pub(crate) fn swap_dirs(new: &Path, target: &Path, version: &str) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    // A damaged install may have lost the folder altogether: nothing to exchange.
    if fs::symlink_metadata(target).is_err() {
        fs::rename(new, target)?;
        return Ok(());
    }
    let c =
        |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).context("path contains NUL");
    let (a, b) = (c(new)?, c(target)?);
    // RENAME_EXCHANGE = 2
    let r = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            2u32,
        )
    };
    if r == 0 {
        return Ok(());
    }
    // Dot-prefixed: `prune` skips it, the next install sweeps it.
    let aside = target.with_file_name(format!("{REPAIR_OLD}{version}"));
    let _ = fs::remove_dir_all(&aside);
    fs::rename(target, &aside)?;
    if let Err(e) = fs::rename(new, target) {
        let _ = fs::rename(&aside, target);
        return Err(e.into());
    }
    fs::rename(&aside, new)?;
    Ok(())
}

pub(crate) fn read_marker(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(crate) fn sha256_file(path: &Path) -> Result<String> {
    let mut f = fs::File::open(path)?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h)?;
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// A release asset has no checksum file, no SHA256SUMS entry and no forge digest.
#[derive(Debug)]
pub struct ChecksumMissing;

impl std::fmt::Display for ChecksumMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("release-checksum-missing")
    }
}

impl std::error::Error for ChecksumMissing {}

pub(crate) enum ChecksumSource<'a> {
    File(&'a forge::Asset),
    Sums(&'a forge::Asset),
}

impl<'a> ChecksumSource<'a> {
    pub(crate) fn asset(&self) -> &'a forge::Asset {
        match self {
            Self::File(asset) | Self::Sums(asset) => asset,
        }
    }
}

/// The checksum file to read: the manifest's named asset, then `<asset>.sha256`, then
/// `SHA256SUMS`.
pub(crate) fn checksum_source<'a>(
    release: &'a forge::Release,
    asset: &forge::Asset,
    manifest_sum: Option<&str>,
) -> Option<ChecksumSource<'a>> {
    let named = manifest_sum
        .filter(|name| *name != "SHA256SUMS")
        .and_then(|name| release.assets.iter().find(|a| a.name == name));
    let per_asset = format!("{}.sha256", asset.name);
    if let Some(found) = named.or_else(|| release.assets.iter().find(|a| a.name == per_asset)) {
        return Some(ChecksumSource::File(found));
    }
    release
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS")
        .map(ChecksumSource::Sums)
}

fn parse_sha256_sums(text: &str) -> Result<Vec<(String, String)>> {
    let mut entries = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.splitn(2, |c: char| c.is_whitespace());
        let hash = parts.next().unwrap_or("");
        let rest = parts.next().unwrap_or("");
        ensure!(
            hex64(hash),
            "invalid SHA256SUMS line: expected 64 lowercase hex characters"
        );
        let name = rest.trim_start_matches([' ', '\t']);
        let name = name.strip_prefix('*').unwrap_or(name);
        ensure!(
            !name.is_empty(),
            "invalid SHA256SUMS line without a file name"
        );
        entries.push((hash.to_owned(), name.to_owned()));
    }
    Ok(entries)
}

/// The SHA-256 of `asset`: the manifest's named checksum asset, then `<asset>.sha256`, then
/// the release's SHA256SUMS entry, then the forge's own asset digest.
pub fn asset_sha256(
    release: &forge::Release,
    asset: &forge::Asset,
    manifest_sum: Option<&str>,
    fetch: &(impl Fetch + ?Sized),
) -> Result<String> {
    match checksum_source(release, asset, manifest_sum) {
        Some(ChecksumSource::File(sum_asset)) => {
            let bytes = fetch.bytes(&sum_asset.url, MAX_SHA256_FILE)?;
            ensure!(
                bytes.len() as u64 <= MAX_SHA256_FILE,
                "checksum file {} is larger than 1 KiB",
                sum_asset.name
            );
            let text = String::from_utf8(bytes)
                .with_context(|| format!("checksum file {} is not valid UTF-8", sum_asset.name))?;
            let sum = text.split_whitespace().next().unwrap_or("").to_string();
            ensure!(
                hex64(&sum),
                "invalid checksum file {}: expected 64 lowercase hex characters",
                sum_asset.name
            );
            return Ok(sum);
        }
        Some(ChecksumSource::Sums(sums_asset)) => {
            let bytes = fetch.bytes(&sums_asset.url, MAX_SHA256_SUMS)?;
            ensure!(
                bytes.len() as u64 <= MAX_SHA256_SUMS,
                "SHA256SUMS is larger than 64 KiB"
            );
            let text = String::from_utf8(bytes).context("SHA256SUMS is not valid UTF-8")?;
            for (hash, name) in parse_sha256_sums(&text)? {
                if name == asset.name {
                    return Ok(hash);
                }
            }
        }
        None => {}
    }
    if let Some(digest) = &asset.digest {
        let hex = digest.strip_prefix("sha256:").with_context(|| {
            format!(
                "invalid checksum digest for {}: expected sha256:<64 lowercase hex characters>",
                asset.name
            )
        })?;
        ensure!(
            hex64(hex),
            "invalid checksum digest for {}: expected sha256:<64 lowercase hex characters>",
            asset.name
        );
        return Ok(hex.to_string());
    }
    let expected = manifest_sum
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{}.sha256", asset.name));
    Err(anyhow::Error::new(ChecksumMissing).context(format!(
        "release has {} but no {expected}, SHA256SUMS or digest",
        asset.name
    )))
}

/// The packaged manifest: a regular file (never a link), at most 64 KiB, opened without blocking.
fn read_manifest(path: &Path) -> Result<String> {
    use std::io::Read;
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) => return Err(e).context("package lacks myextension.toml"),
    };
    ensure!(
        meta.is_file(),
        "myextension.toml in the package is not a regular file"
    );
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let mut text = String::new();
    file.take(MAX_MANIFEST + 1)
        .read_to_string(&mut text)
        .context("myextension.toml is not valid UTF-8")?;
    ensure!(
        text.len() as u64 <= MAX_MANIFEST,
        "myextension.toml is larger than 64 KiB"
    );
    Ok(text)
}

/// Builds get the same minimal environment as adapters.
fn clean(mut c: Command) -> Command {
    c.env_clear();
    c.envs(crate::adapter::minimal_env());
    c
}

fn run(mut c: Command, log: &Path) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(log)?;
    let remaining = MAX_BUILD_LOG.saturating_sub(file.metadata()?.len());
    let (reader, writer) = UnixStream::pair()?;
    let mut drain = reader.try_clone()?;
    let program = c.get_program().to_owned();
    let mut child = c
        .stdin(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(writer.try_clone()?)))
        .stderr(Stdio::from(OwnedFd::from(writer)))
        .spawn()
        .with_context(|| format!("cannot run {program:?}"))?;
    drop(c); // Close the parent's copies of the writers.
    let status = std::thread::scope(|scope| -> Result<_> {
        let output = scope.spawn(|| {
            let saved = std::io::copy(&mut (&mut drain).take(remaining), &mut file);
            // Keep draining even when the file is full or writing the log failed.
            let discarded = std::io::copy(&mut drain, &mut std::io::sink());
            saved.and(discarded)
        });
        let status = child.wait();
        // On Linux, readers can finish consuming queued bytes after SHUT_RD.
        // An inherited fd in a background process cannot hold installation open.
        let shutdown = reader.shutdown(Shutdown::Read);
        output
            .join()
            .map_err(|_| anyhow::anyhow!("build log reader panicked"))??;
        shutdown?;
        Ok(status?)
    })?;
    ensure!(
        status.success(),
        "{program:?} failed ({status}); see {}",
        log.display()
    );
    Ok(())
}

pub(crate) fn check_sha256(package: &Path, sha256: &str) -> Result<()> {
    if sha256_file(package)? == sha256 {
        return Ok(());
    }
    Err(anyhow::Error::new(PackageRefused::Checksum)
        .context("checksum mismatch; nothing was installed"))
}

/// Only regular files, directories and links that stay inside the tree.
/// Every link is fully resolved (the whole chain) and must land inside `root`.
pub(crate) fn check_tree(root: &Path) -> Result<()> {
    let canon_root = fs::canonicalize(root)?;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_symlink() {
                ensure!(
                    fs::read_link(&path)?.is_relative(),
                    "absolute link {}",
                    path.display()
                );
                let real = fs::canonicalize(&path)
                    .with_context(|| format!("dangling or looping link {}", path.display()))?;
                ensure!(
                    real.starts_with(&canon_root),
                    "link escapes the package: {}",
                    path.display()
                );
            } else {
                ensure!(
                    kind.is_file(),
                    "special file in package: {}",
                    path.display()
                );
            }
        }
    }
    Ok(())
}

/// The absolute `{install}` and `{data}` paths stored in an installed recomp's reader state.
pub fn recomp_stored_roots(version_dir: &Path) -> Option<(PathBuf, PathBuf)> {
    crate::install_recomp::stored_roots(version_dir)
}

/// Check that a forge reply named a 40-hex commit sha.
fn commit_sha(sha: Option<&str>) -> Result<String> {
    let commit = sha.context("no commit")?.to_string();
    ensure!(
        commit.len() == 40 && commit.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid commit"
    );
    Ok(commit)
}

impl<F: Fetch> Installer<F> {
    pub fn new(root: PathBuf, fetch: F) -> Self {
        Self {
            root,
            api: "https://api.github.com".into(),
            raw: "https://raw.githubusercontent.com".into(),
            clone_base: "https://github.com".into(),
            arch: std::env::consts::ARCH.into(),
            download_prefix: "https://".into(),
            git_protocols: "https".into(),
            recomp_install: None,
            recomp_data: None,
            recomp_accepted: None,
            recomp_unseen: false,
            #[cfg(debug_assertions)]
            crash_after_recomp_swap: None,
            log: None,
            fetch,
        }
    }

    /// Kept for callers that only know the GitHub defaults.
    pub fn github(root: PathBuf, fetch: F) -> Self {
        Self::new(root, fetch)
    }

    /// Finish an update that stopped after swapping game files, from the kept staging.
    pub fn finish_pending_update(&self, id: &str) -> Result<bool> {
        crate::install_recomp::finish_pending_update(self, id)
    }

    /// Whether the installed version is a recomp, without reading its manifest.
    pub fn is_recomp(&self, id: &str) -> bool {
        self.ext(id)
            .is_ok_and(|ext| crate::install_recomp::installed_version_is_recomp(&ext))
    }

    pub(crate) fn ext(&self, id: &str) -> Result<PathBuf> {
        ensure!(valid_id(id), "invalid extension id");
        Ok(self.root.join(id))
    }

    /// git with no prompts, no user or system config, and only the allowed transports.
    fn git(&self) -> Command {
        let mut c = clean(Command::new("git"));
        c.env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ALLOW_PROTOCOL", &self.git_protocols);
        c
    }

    pub fn data_dir(&self, id: &str) -> PathBuf {
        self.root.join(id).join("data")
    }

    /// Create the extension's private data folder (`<root>/<id>/data`, mode 0700) when missing.
    pub fn ensure_data_dir(&self, id: &str) -> Result<()> {
        private_dir(&self.data_dir(id))
    }

    pub fn prepare(&self, url: &str) -> Result<Summary> {
        self.prepare_ref(parse_repo_url(url)?)
    }

    /// `prepare` as before test releases were offered: a project without a stable release has
    /// none (unless the URL names a tag).
    pub fn prepare_stable(&self, url: &str) -> Result<Summary> {
        self.prepare_with(parse_repo_url(url)?, false)
    }

    /// `prepare` for a package tree in a folder on this machine. The install runs the same
    /// checks as a release: the tree, the manifest, the adapter and its `hello`.
    pub fn prepare_local(&self, path: &Path) -> Result<Summary> {
        ensure!(path.is_absolute(), "choose a folder by its full path");
        ensure!(
            fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()),
            "{} is not a folder",
            path.display()
        );
        let manifest = Manifest::parse(&read_manifest(&path.join(crate::manifest::FILE))?)?;
        ensure!(manifest.usable(), OldProtocol);
        Ok(Summary {
            repo: RepoRef {
                host: String::new(),
                owner: String::new(),
                repo: String::new(),
                tag: None,
                forge: Some(Forge::GitHub),
            },
            commit: String::new(),
            manifest,
            method: Method::Local {
                path: path.to_path_buf(),
            },
            prerelease: false,
            published_at: String::new(),
            tag: None,
            recomp_programs: None,
        })
    }

    /// Resolve and remember the forge of a repository. Named hosts need no request.
    pub(crate) fn resolve_forge(&self, repo: &mut RepoRef) -> Result<Forge> {
        if let Some(forge) = repo.forge {
            return Ok(forge);
        }
        let forge = forge::detect(&self.fetch, &repo.host, &repo.owner, &repo.repo)?;
        repo.forge = Some(forge);
        Ok(forge)
    }

    /// The commit sha of a tag or branch on the repository's forge.
    pub(crate) fn commit_for(
        &self,
        repo: &RepoRef,
        forge: Forge,
        reference: &str,
    ) -> Result<String> {
        let url = forge::commit_url(forge, &self.api, repo, reference);
        let value = json(&self.fetch.bytes(&url, 4 << 20)?)?;
        let commit = match forge {
            Forge::GitHub => value["sha"].as_str(),
            Forge::GitLab => value["id"].as_str().or_else(|| value["sha"].as_str()),
            Forge::Bitbucket => value["hash"].as_str().or_else(|| value["sha"].as_str()),
            Forge::Gitea => value["sha"].as_str().or_else(|| {
                value
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(|first| first["sha"].as_str())
            }),
        };
        commit_sha(commit)
    }

    /// `prepare` for one release tag of the repository at `url` (any tag the URL names is
    /// replaced).
    pub fn prepare_tag(&self, url: &str, tag: &str) -> Result<Summary> {
        ensure!(tag_ok(tag), "invalid tag {tag:?}");
        self.prepare_tag_with(&parse_repo_url(url)?, tag)
    }

    /// `prepare_tag` for a repository already parsed, with its forge when known.
    pub fn prepare_tag_with(&self, repo: &RepoRef, tag: &str) -> Result<Summary> {
        ensure!(tag_ok(tag), "invalid tag {tag:?}");
        let mut repo = repo.clone();
        repo.tag = Some(tag.to_string());
        self.prepare_ref(repo)
    }

    /// `prepare_tag` for the release package only: the packaged manifest must name the tag's
    /// version and the release must carry its package. Anything else (a source build, a
    /// package named for another version) is `NoPackage`.
    pub fn prepare_release(&self, url: &str, tag: &str) -> Result<Summary> {
        let repo = parse_repo_url(url)?;
        self.prepare_release_with(&repo, tag)
    }

    /// `prepare_release` for a repository already parsed, with its forge when known.
    pub fn prepare_release_with(&self, repo: &RepoRef, tag: &str) -> Result<Summary> {
        if repo.forge == Some(Forge::Bitbucket) {
            return Err(forge::ReleasesUnavailable.into());
        }
        let summary = match self.prepare_tag_with(repo, tag) {
            // Without the context of the package asked for.
            Err(e) => match e.downcast_ref::<NoPackage>() {
                Some(&missing) => return Err(missing.into()),
                None => return Err(e),
            },
            Ok(summary) => summary,
        };
        if summary.manifest.version != crate::channels::version_from_tag(tag)
            || !matches!(
                summary.method,
                Method::Release { .. } | Method::Recomp { .. }
            )
        {
            return Err(NoPackage { released: true }.into());
        }
        if !summary.manifest.usable() {
            // Never offer this tag again.
            if self.current(&summary.manifest.id).ok().flatten().is_some() {
                self.refuse_release(&summary.manifest.id, tag)?;
            }
            return Err(OldProtocol.into());
        }
        Ok(summary)
    }

    fn default_branch_for(&self, repo: &RepoRef, forge: Forge) -> Result<String> {
        let url = forge::default_branch_url(forge, &self.api, repo);
        let value = json(&self.fetch.bytes(&url, 1 << 20)?)?;
        let branch = match forge {
            Forge::Bitbucket => value["mainbranch"]["name"]
                .as_str()
                .or_else(|| value["default_branch"].as_str()),
            _ => value["default_branch"].as_str(),
        }
        .context("no default branch")?;
        Ok(branch.to_string())
    }

    /// One release request; `None` on HTTP 404. Any other failure (rate limit, network) is
    /// reported, so it never passes for "no release".
    fn github_release(&self, repo: &RepoRef, which: &str) -> Result<Option<Value>> {
        let url = format!(
            "{}/repos/{}/{}/releases/{which}",
            self.api, repo.owner, repo.repo
        );
        match self.fetch.bytes(&url, 4 << 20) {
            Ok(b) => Ok(Some(json(&b)?)),
            Err(e) if e.downcast_ref::<NotFound>().is_some() => Ok(None),
            Err(e) => Err(e.context("release lookup failed")),
        }
    }

    /// The latest stable release, asked for directly.
    pub(crate) fn latest_stable(&self, repo: &RepoRef, forge: Forge) -> Result<Latest> {
        let value = match forge {
            Forge::GitHub => self.github_release(repo, "latest")?,
            Forge::Gitea | Forge::GitLab => forge::release_value(&self.fetch, forge, repo, None)
                .context("release lookup failed")?,
            Forge::Bitbucket => None,
        };
        Ok(value.map_or(Latest::None, |v| forge::latest_from_value(forge, &v)))
    }

    /// The release an install without a tag uses: the latest stable one, else (with `tests`)
    /// a test release of a project without any stable release.
    fn pick_release(
        &self,
        repo: &RepoRef,
        forge: Forge,
        tests: bool,
    ) -> Result<Option<forge::Release>> {
        match self.latest_stable(repo, forge)? {
            Latest::Release(stable) => return Ok(Some(stable.release)),
            Latest::Unusable(tag) if forge == Forge::GitHub => bail!("invalid tag {tag:?}"),
            Latest::Unusable(_) => return Ok(None),
            Latest::None if !tests || !forge.marks_prereleases() => return Ok(None),
            Latest::None => {}
        }
        let listing = forge::list_releases(&self.fetch, forge, &self.api, repo)
            .context("release lookup failed")?;
        // Newest first: a stable release published since the lookup above.
        if let Some(stable) = listing.releases.iter().find(|r| !r.release.prerelease) {
            return Ok(Some(stable.release.clone()));
        }
        if !listing.only_tests() {
            return Ok(None);
        }
        self.pick_test(repo, listing).map(Some)
    }

    /// The same choice an update check makes. When no test release can be installed, the first
    /// in order, whose refusal (or source build) is then the answer.
    fn pick_test(&self, repo: &RepoRef, listing: forge::Listing) -> Result<forge::Release> {
        let mut left = listing.releases.clone();
        let mut first = None;
        // Which files are packages is the project's to say: ask the first release that does.
        for _ in 0..crate::channels::LIST_LIMIT {
            let next = newest_test(left.iter(), |r| (&r.release.tag, &r.published_at));
            let Some(tag) = next.map(|r| r.release.tag.clone()) else {
                break;
            };
            left.retain(|r| r.release.tag != tag);
            first.get_or_insert(tag.clone());
            let manifest = match self.manifest_text_for(repo, &tag) {
                Ok(text) => Manifest::parse(&text).ok().filter(Manifest::usable),
                Err(e) if e.downcast_ref::<NotFound>().is_some() => {
                    match self.has_launcher(repo, &tag)? {
                        true => crate::install_recomp::recomp_manifest(repo),
                        false => None,
                    }
                }
                Err(e) => return Err(e.context(format!("cannot read myextension.toml at {tag}"))),
            };
            let Some(manifest) = manifest else {
                continue;
            };
            let list = self.sort_listing(repo, listing.clone(), &manifest, None)?;
            if let Some(picked) = list.newest_test() {
                first = Some(picked.tag.clone());
            }
            break;
        }
        let found = listing
            .releases
            .into_iter()
            .find(|r| Some(&r.release.tag) == first.as_ref());
        Ok(found.context("the release list is empty")?.release)
    }

    /// The release of `tag`, `None` when the tag has none.
    fn release_of_tag(
        &self,
        repo: &RepoRef,
        forge: Forge,
        tag: &str,
    ) -> Result<Option<forge::Release>> {
        Ok(match forge {
            Forge::GitHub => {
                self.github_release(repo, &format!("tags/{tag}"))?
                    .map(|r| forge::Release {
                        tag: tag.to_owned(),
                        prerelease: r["prerelease"] == true,
                        published_at: r["published_at"].as_str().unwrap_or_default().to_owned(),
                        assets: forge::release_assets(forge, &r),
                    })
            }
            Forge::Gitea | Forge::GitLab => {
                forge::find_release(&self.fetch, forge, repo, Some(tag))
                    .context("release lookup failed")?
                    .map(|r| r.release)
            }
            Forge::Bitbucket => None,
        })
    }

    fn prepare_ref(&self, repo: RepoRef) -> Result<Summary> {
        self.prepare_with(repo, true)
    }

    /// `tests` is false when test releases are not to be used, or the caller already read a
    /// release list without any release.
    fn prepare_with(&self, mut repo: RepoRef, tests: bool) -> Result<Summary> {
        let forge = self.resolve_forge(&mut repo)?;
        // The manifest, the commit and the package must all come from one ref. An explicit tag
        // is that ref. Without a tag it is the picked release's tag, so a default branch that is
        // ahead of its last release does not mix a newer manifest with an older package. Only a
        // repository with no release at all is read from the default branch HEAD (source build).
        let mut release = match &repo.tag {
            Some(tag) => self.release_of_tag(&repo, forge, tag)?,
            None => self.pick_release(&repo, forge, tests)?,
        };
        if let Some(release) = &mut release {
            release.prerelease &= forge.marks_prereleases();
            // From here on a picked test release is like one named by its tag.
            if release.prerelease {
                repo.tag = Some(release.tag.clone());
            }
        }
        let prerelease = release.as_ref().is_some_and(|r| r.prerelease);
        let tag = release.as_ref().map(|r| r.tag.clone());
        let published_at = release.as_ref().map(|r| r.published_at.clone());
        let published_at = published_at.unwrap_or_default();
        let git_ref = match (&release, &repo.tag) {
            (Some(release), _) => release.tag.clone(),
            (None, Some(tag)) => tag.clone(),
            (None, None) => self.default_branch_for(&repo, forge)?,
        };
        ensure!(name_ok(&git_ref), "invalid branch {git_ref:?}");
        let commit = self.commit_for(&repo, forge, &git_ref)?;
        let manifest_url = forge::raw_file_url(&self.raw, &repo, &commit, "myextension.toml");
        let text = match self.fetch.bytes(&manifest_url, 64 * 1024) {
            Ok(text) => text,
            Err(e) if e.downcast_ref::<NotFound>().is_some() => {
                let recomp_url =
                    forge::raw_file_url(&self.raw, &repo, &commit, "recomplauncher.json");
                let bytes = match self.fetch.bytes(&recomp_url, 256 * 1024) {
                    Ok(bytes) => bytes,
                    Err(e) if e.downcast_ref::<NotFound>().is_some() => {
                        return Err(ManifestMissing.into());
                    }
                    Err(e) => return Err(e.context("could not read recomplauncher.json")),
                };
                return crate::install_recomp::prepare_recomp(
                    self, repo, forge, commit, release, &bytes,
                );
            }
            Err(e) => return Err(e.context("could not read myextension.toml")),
        };
        let mut manifest = Manifest::parse(std::str::from_utf8(&text)?)?;
        ensure!(
            manifest.version != "data",
            "version name \"data\" is reserved"
        );
        // A pre-release tag of the committed version (`v0.8.0-testing.1` over `0.8.0`): the
        // project adds the suffix only when it builds the package, so the package and its
        // packaged manifest carry the tag's version. The install still checks the packaged one.
        if let Some(tag) = &repo.tag {
            let tagged = crate::channels::version_from_tag(tag);
            if tagged
                .strip_prefix(manifest.version.as_str())
                .is_some_and(|rest| rest.len() > 1 && rest.starts_with('-'))
            {
                manifest.version = tagged.to_string();
            }
        }

        let released = release.is_some();
        if let Some((asset_name, sum_asset_name)) = manifest.release_asset(&self.arch)
            && let Some(release) = &release
            && let Some(asset) = release.assets.iter().find(|a| a.name == asset_name)
        {
            ensure!(
                asset.url.starts_with(&self.download_prefix),
                "release asset URL {:?} does not start with {}",
                asset.url,
                self.download_prefix
            );
            if let Some(sum_asset) =
                checksum_source(release, asset, Some(&sum_asset_name)).map(|s| s.asset())
            {
                ensure!(
                    sum_asset.url.starts_with(&self.download_prefix),
                    "release asset URL {:?} does not start with {}",
                    sum_asset.url,
                    self.download_prefix
                );
            }
            let sha256 = asset_sha256(release, asset, Some(&sum_asset_name), &self.fetch)?;
            let (url, size, name) = (asset.url.clone(), asset.size, asset.name.clone());
            if forge == Forge::GitHub {
                ensure!(size > 0 && size <= MAX_PACKAGE, "invalid package size");
            } else {
                ensure!(size <= MAX_PACKAGE, "invalid package size");
            }
            return Ok(Summary {
                repo,
                commit,
                manifest,
                method: Method::Release {
                    url,
                    name,
                    size,
                    sha256,
                },
                prerelease,
                published_at,
                tag,
                recomp_programs: None,
            });
        }
        let Some(source) = manifest.install.source.as_ref() else {
            return Err(anyhow::Error::new(NoPackage { released }).context(format!(
                "no release package for {} and no source build",
                self.arch
            )));
        };
        let missing = source
            .depends
            .iter()
            .filter(|d| !on_path(d))
            .cloned()
            .collect();
        Ok(Summary {
            repo,
            commit,
            manifest,
            method: Method::Source { missing },
            prerelease,
            published_at,
            tag,
            recomp_programs: None,
        })
    }

    /// Install a prepared summary under `<root>/<id>/<version>/`.
    ///
    /// Not safe to run concurrently for one extension: the stale-staging sweep deletes the
    /// staging folder of another running install, and the markers are not locked. The caller
    /// must serialize installs, updates, rollbacks and removals of the same extension id.
    pub fn install(&self, s: &Summary) -> Result<PathBuf> {
        self.install_as(s, false, &Hooks::default())
    }

    /// `install` with progress, cancel and the channel to record.
    pub fn install_with(&self, s: &Summary, hooks: &Hooks) -> Result<PathBuf> {
        self.install_as(s, false, hooks)
    }

    /// Reinstall the installed version (a damaged folder, or the same version re-published):
    /// the current version folder is replaced in one swap, `.previous` stays, the source
    /// record is rewritten. Any other version is refused.
    pub fn repair(&self, s: &Summary) -> Result<PathBuf> {
        self.install_as(s, true, &Hooks::default())
    }

    /// Whether a test stops an install after its files were moved in, as a crash would.
    pub(crate) fn stops_after_swap(&self) -> bool {
        #[cfg(debug_assertions)]
        return self.crash_after_recomp_swap.is_some();
        #[cfg(not(debug_assertions))]
        false
    }

    fn install_as(&self, s: &Summary, repair: bool, hooks: &Hooks) -> Result<PathBuf> {
        ensure!(
            unsafe { libc::geteuid() } != 0,
            "extensions are never installed as root"
        );
        let id = &s.manifest.id;
        let ext = self.ext(id)?;
        private_dir(&self.root)?;
        private_dir(&ext)?;
        let target = ext.join(&s.manifest.version);
        let named = |m: &str| read_marker(&ext.join(m)).is_some_and(|v| v == s.manifest.version);
        // Another build of the kept version replaces it in one swap at the end, so a failed
        // install keeps it.
        let kept = !s.manifest.recomp && named(".previous") && !named(".current");
        if repair {
            ensure!(
                named(".current"),
                "repair reinstalls the installed version only"
            );
        } else if !kept && fs::symlink_metadata(&target).is_ok() {
            ensure!(
                !(named(".current") || named(".previous")),
                "version {} is already installed",
                s.manifest.version
            );
            // Left by an install that stopped between the rename and the marker write.
            make_writable(&target);
            fs::remove_dir_all(&target)?;
        }
        let log = ext.join(".last-build.log");
        let _ = fs::remove_file(&log);
        // Staging left by a crashed or interrupted install, except a pending update's.
        let pending = crate::install_recomp::pending_staging_paths(&ext);
        for entry in fs::read_dir(&ext)?.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let staging =
                name.starts_with(".staging-") && !pending.iter().any(|path| path == &entry.path());
            if staging || name.starts_with(REPAIR_OLD) {
                make_writable(&entry.path());
                fs::remove_dir_all(entry.path())?;
            }
        }
        let staging = Staging(Some(
            tempfile::Builder::new()
                .prefix(".staging-")
                .tempdir_in(&ext)?,
        ));
        let tree = staging.path().join("tree");
        fs::create_dir(&tree)?;

        let mut recomp_stage = None;
        match &s.method {
            Method::Release {
                url,
                name,
                size,
                sha256,
            } => {
                let kind = ArchiveKind::from_name(name)
                    .with_context(|| format!("unsupported archive type {name}"))?;
                let pkg = staging.path().join("package");
                hooks.stage(Stage::Downloading);
                // Some forges do not report an asset size; 0 means unknown.
                let limit = if *size == 0 { MAX_PACKAGE } else { *size };
                let progress = |done: u64| {
                    if let Some(p) = hooks.progress {
                        let total = if *size == 0 { MAX_PACKAGE } else { *size };
                        p(done.min(total), total);
                    }
                };
                let cancelled = || hooks.cancelled.is_some_and(|c| c());
                self.fetch
                    .file_progress(url, &pkg, limit, &progress, &cancelled)?;
                hooks.stop_if_cancelled()?;
                hooks.stage(Stage::Checking);
                check_sha256(&pkg, sha256)?;
                hooks.stop_if_cancelled()?;
                hooks.stage(Stage::Installing);
                unpack(&pkg, kind, &tree, MAX_UNPACKED)?;
            }
            Method::Source { missing } => {
                ensure!(missing.is_empty(), "missing tools: {}", missing.join(", "));
                hooks.stage(Stage::Installing);
                let source = s
                    .manifest
                    .install
                    .source
                    .as_ref()
                    .context("no source build")?;
                let src = staging.path().join("src");
                let mut clone = self.git();
                let clone_url = forge::clone_url(
                    s.repo.forge.unwrap_or(Forge::GitHub),
                    &self.clone_base,
                    &s.repo,
                );
                clone
                    .args(["clone", "--quiet", "--no-checkout"])
                    .arg(clone_url)
                    .arg(&src);
                run(clone, &log)?;
                let mut checkout = self.git();
                checkout
                    .arg("-C")
                    .arg(&src)
                    .args(["checkout", "--quiet", "--detach", &s.commit]);
                run(checkout, &log)?;
                if source.submodules {
                    let mut sub = self.git();
                    sub.arg("-C").arg(&src).args([
                        "submodule",
                        "update",
                        "--init",
                        "--recursive",
                        "--depth",
                        "1",
                    ]);
                    run(sub, &log)?;
                }
                let stage = tree.to_str().context("non-UTF-8 install path")?;
                for cmd in source.build.iter().chain(&source.stage) {
                    let argv: Vec<String> = cmd
                        .iter()
                        .map(|a| expand(a, &[("stage", stage)]))
                        .collect::<Result<_>>()?;
                    let mut c = clean(Command::new(&argv[0]));
                    c.args(&argv[1..]).current_dir(&src);
                    run(c, &log)?;
                }
                fs::copy(
                    src.join(crate::manifest::FILE),
                    tree.join(crate::manifest::FILE),
                )?;
            }
            Method::Local { path } => {
                hooks.stage(Stage::Installing);
                // Links are copied as links; `check_tree` below refuses any that escape.
                let mut copy = clean(Command::new("cp"));
                copy.args(["-R", "-P"]).arg(path.join(".")).arg(&tree);
                run(copy, &log)?;
            }
            Method::Recomp { .. } => {
                recomp_stage = Some(crate::install_recomp::stage(
                    self,
                    s,
                    hooks,
                    staging.path(),
                    &tree,
                )?);
            }
        }

        if recomp_stage.is_none() {
            // Walk the tree first: a FIFO or a link in place of the manifest must not be opened.
            check_tree(&tree).map_err(|error| match &s.method {
                Method::Release { .. } => PackageRefused::Archive.wrap(error),
                _ => error,
            })?;
            let packaged = Manifest::parse(&read_manifest(&tree.join(crate::manifest::FILE))?)?;
            ensure!(packaged.usable(), OldProtocol);
            ensure!(
                packaged.id == *id && packaged.version == s.manifest.version,
                "package manifest does not match the repository"
            );
            let adapter = tree.join(safe_relative(&packaged.adapter)?);
            ensure!(
                fs::metadata(&adapter)
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0),
                "adapter {} is not an executable file",
                packaged.adapter
            );
            let a = &packaged.assets;
            for asset in [&a.icon, &a.logo, &a.badge]
                .into_iter()
                .chain(a.background.as_ref())
            {
                let p = tree.join(safe_relative(asset)?);
                ensure!(
                    fs::symlink_metadata(&p)
                        .is_ok_and(|m| m.is_file() && m.len() <= 2 * 1024 * 1024),
                    "asset {asset} is missing or larger than 2 MiB"
                );
            }
            let data = self.data_dir(id);
            self.ensure_data_dir(id)?;
            hooks.stop_if_cancelled()?;
            hello_blocking(
                &AdapterSpec {
                    program: adapter,
                    data_dir: data,
                    manifest: packaged.clone(),
                },
                Duration::from_secs(10),
            )
            .context("adapter check failed; nothing was installed")?;
        }

        let local = matches!(s.method, Method::Local { .. });
        let source = Source {
            // A local install has no repository: `source` reads it as none, so no update check.
            url: if local {
                String::new()
            } else {
                s.repo.canonical_url()
            },
            owner: s.repo.owner.clone(),
            repo: s.repo.repo.clone(),
            forge: if local {
                Forge::GitHub
            } else {
                s.repo.forge.unwrap_or(Forge::GitHub)
            },
            commit: s.commit.clone(),
            tag: s.repo.tag.clone(),
            method: s.method.kind().into(),
            version: s.manifest.version.clone(),
            channel: hooks.channel.clone(),
            prerelease: s.prerelease,
            published_at: s.published_at.clone(),
            file: s.method.file(),
        };
        let record = serde_json::to_string(&source)?;
        // Kept with the version, so a rollback can describe the version it switches to.
        write_atomic(&tree.join(".source.json"), &record)?;
        // Abort before changing the release if its old certification cannot be removed.
        let abort_staged = |e: anyhow::Error| {
            if let Some(staged) = &recomp_stage {
                crate::install_recomp::abandon(staged);
            }
            e
        };
        let release = lock_release(&ext, libc::LOCK_EX).map_err(abort_staged)?;
        hooks.stop_if_cancelled().map_err(abort_staged)?;
        invalidate_release_records(&release).map_err(abort_staged)?;
        self.forget_repository_cache(&ext, self.source(id).as_ref(), Some(&source))
            .map_err(abort_staged)?;
        if let Some(staged) = recomp_stage {
            let result = crate::install_recomp::commit(
                self, s, &staged, &tree, &target, &ext, repair, &release, &record,
            );
            return match result {
                Ok(()) => Ok(target),
                Err(e)
                    if e.downcast_ref::<crate::install_recomp::UpdatePending>()
                        .is_some() =>
                {
                    staging.keep();
                    Err(e)
                }
                Err(e) => Err(e),
            };
        }
        if repair || kept {
            swap_dirs(&tree, &target, &s.manifest.version)?;
        } else {
            fs::rename(&tree, &target)?;
        }
        if let Some(old) = read_marker(&ext.join(".current")).filter(|v| *v != s.manifest.version) {
            write_atomic(&ext.join(".previous"), &old)?;
        }
        write_atomic(&ext.join(".current"), &s.manifest.version)?;
        write_atomic(&ext.join(".source.json"), &record)?;
        // The cached check described the version before this install.
        self.forget_update(&ext)?;
        self.prune(&ext)?;
        Ok(target)
    }

    pub fn current(&self, id: &str) -> Result<Option<(Manifest, PathBuf)>> {
        let ext = self.ext(id)?;
        let Some(version) = read_marker(&ext.join(".current")) else {
            return Ok(None);
        };
        let dir = ext.join(&version);
        let m = Manifest::parse(&fs::read_to_string(dir.join(crate::manifest::FILE))?)?;
        ensure!(
            m.id == id,
            "manifest id {:?} does not match folder {id:?}",
            m.id
        );
        Ok(Some((m, dir)))
    }

    pub fn rollback(&self, id: &str) -> Result<String> {
        let ext = self.ext(id)?;
        let release = lock_release(&ext, libc::LOCK_EX)?;
        if crate::install_recomp::installed_version_is_recomp(&ext) {
            return Err(crate::install_recomp::RecompRollbackUnsupported.into());
        }
        let previous =
            read_marker(&ext.join(".previous")).context("no previous version to roll back to")?;
        ensure!(
            ext.join(&previous).is_dir(),
            "previous version {previous} is missing"
        );
        let old = Manifest::parse(&fs::read_to_string(
            ext.join(&previous).join(crate::manifest::FILE),
        )?)?;
        ensure!(old.usable(), OldProtocol);
        let current = read_marker(&ext.join(".current")).context("not installed")?;
        let current_source = self.source(id);
        let previous_record = read_marker(&ext.join(&previous).join(".source.json"))
            .and_then(|text| serde_json::from_str::<Source>(&text).ok())
            .filter(|source| source.version == previous);
        invalidate_release_records(&release)?;
        self.forget_repository_cache(
            &ext,
            current_source.as_ref(),
            previous_record.as_ref().or(current_source.as_ref()),
        )?;
        write_atomic(&ext.join(".current"), &previous)?;
        write_atomic(&ext.join(".previous"), &current)?;
        // `.source.json` describes the version now in use.
        match (previous_record, current_source) {
            (Some(record), _) => {
                write_atomic(&ext.join(".source.json"), &serde_json::to_string(&record)?)?;
            }
            // Installed before per-version records: the repository is known, the build is not.
            (None, Some(mut source)) => {
                (source.commit, source.method, source.tag, source.version) =
                    (String::new(), String::new(), None, previous.clone());
                (source.prerelease, source.file) = (false, None);
                source.published_at.clear();
                write_atomic(&ext.join(".source.json"), &serde_json::to_string(&source)?)?;
            }
            (None, None) => {}
        }
        self.forget_update(&ext)?;
        Ok(previous)
    }

    /// Where the installed version came from; `None` for an install made before `.source.json`.
    pub fn source(&self, id: &str) -> Option<Source> {
        let ext = self.ext(id).ok()?;
        let version = read_marker(&ext.join(".current")).filter(|v| valid_version_dir(v))?;
        let for_version = |path: &Path| {
            read_marker(&path.join(".source.json"))
                .and_then(|text| serde_json::from_str::<Source>(&text).ok())
                .filter(|s| s.version == version)
        };
        for_version(&ext.join(&version))
            .or_else(|| for_version(&ext))
            .filter(|s| parse_repo_url(&s.url).is_ok())
    }

    /// Whether the installed version is a test release: what the last release list says, else
    /// what the install recorded.
    pub fn prerelease(&self, id: &str) -> bool {
        self.source(id)
            .is_some_and(|s| on_test_release(self.cached_releases(id).as_ref(), &s))
    }

    /// The record of the version `rollback` would switch to.
    pub fn previous_source(&self, id: &str) -> Option<Source> {
        let version = self.previous(id)?;
        let record = self.ext(id).ok()?.join(&version).join(".source.json");
        serde_json::from_str::<Source>(&read_marker(&record)?)
            .ok()
            .filter(|s| s.version == version)
    }

    /// Whether an installed version marker points at a version folder.
    pub fn installed(&self, id: &str) -> bool {
        self.ext(id).is_ok_and(|ext| {
            read_marker(&ext.join(".current"))
                .filter(|v| valid_version_dir(v))
                .is_some_and(|version| ext.join(version).is_dir())
        })
    }

    /// The version `rollback` would switch to, when its folder is still there.
    pub fn previous(&self, id: &str) -> Option<String> {
        let ext = self.ext(id).ok()?;
        read_marker(&ext.join(".previous")).filter(|v| valid_version_dir(v) && ext.join(v).is_dir())
    }

    /// The last update check, unless it names the version that is installed now or no version
    /// at all (an install or rollback since).
    pub fn update_info(&self, id: &str) -> Option<UpdateInfo> {
        let info = self.update_record(id)?;
        let current = read_marker(&self.ext(id).ok()?.join(".current"));
        (info.version.is_some() && (!info.available || info.version != current)).then_some(info)
    }

    /// `.update.json` as stored (its `checked_at` and `skipped` outlive installs).
    pub fn update_record(&self, id: &str) -> Option<UpdateInfo> {
        let mut info: UpdateInfo =
            serde_json::from_str(&read_marker(&self.ext(id).ok()?.join(".update.json"))?).ok()?;
        // An offer stored by an older host has no mark.
        if !info.prerelease
            && let Some(version) = &info.version
            && let Some(list) = self.cached_releases(id)
        {
            info.prerelease = list.prerelease(info.tag.as_deref(), version) == Some(true);
        }
        Some(info)
    }

    /// Drop the old repository's offers and refusals before publishing a release from another.
    fn forget_repository_cache(
        &self,
        ext: &Path,
        old: Option<&Source>,
        new: Option<&Source>,
    ) -> Result<()> {
        let repository = |source: Option<&Source>| {
            source.and_then(|s| {
                parse_repo_url(&s.url).ok().map(|r| {
                    (
                        r.host,
                        r.owner.to_ascii_lowercase(),
                        r.repo.to_ascii_lowercase(),
                        s.forge,
                    )
                })
            })
        };
        if repository(old) != repository(new) {
            for name in [".releases.json", ".update.json"] {
                match fs::remove_file(ext.join(name)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            File::open(ext)?.sync_all()?;
        }
        Ok(())
    }

    /// After an install or rollback: the check described the version before it. The time of
    /// the check and a skipped version are kept.
    pub(crate) fn forget_update(&self, ext: &Path) -> Result<()> {
        let id = ext.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        match self.update_record(id) {
            Some(old) if old.checked_at.is_some() || old.skipped.is_some() => {
                let kept = UpdateInfo {
                    checked_at: old.checked_at,
                    skipped: old.skipped,
                    ..Default::default()
                };
                write_atomic(&ext.join(".update.json"), &serde_json::to_string(&kept)?)
            }
            _ => {
                let _ = fs::remove_file(ext.join(".update.json"));
                Ok(())
            }
        }
    }

    /// The emulator's channels in order: those of the last release list, else those the
    /// installed manifest declares. Empty when nothing is installed.
    pub fn channels(&self, id: &str) -> Vec<ChannelInfo> {
        match self.cached_releases(id) {
            Some(list) if !list.channels.is_empty() => list.channels,
            _ => self
                .current(id)
                .ok()
                .flatten()
                .map(|(m, _)| ChannelInfo::of(&m))
                .unwrap_or_default(),
        }
    }

    /// The id stored in `.channel`, as written.
    pub fn stored_channel(&self, id: &str) -> Option<String> {
        self.ext(id)
            .ok()
            .and_then(|e| read_marker(&e.join(".channel")))
            .filter(|c| crate::manifest::valid_channel_id(c))
    }

    /// The channel the emulator follows: the stored one while it exists, else the default.
    pub fn channel(&self, id: &str) -> String {
        self.channels(id)
            .effective(self.stored_channel(id).as_deref())
    }

    /// The display name of a channel id (the id itself when no channel has it).
    pub fn channel_name(&self, id: &str, channel: &str) -> String {
        self.channels(id)
            .channel(channel)
            .map_or_else(|| channel.to_owned(), |c| c.name.clone())
    }

    /// Store the followed channel. Only the form of the id is checked here: the caller checks
    /// that the channel exists (a first install may follow a channel its manifest predates).
    pub fn set_channel(&self, id: &str, channel: &str) -> Result<()> {
        ensure!(
            crate::manifest::valid_channel_id(channel),
            "Unknown channel."
        );
        let ext = self.ext(id)?;
        ensure!(
            read_marker(&ext.join(".current")).is_some(),
            "not installed"
        );
        write_atomic(&ext.join(".channel"), channel)
    }

    /// The release list read by the last check (`.releases.json`). A list from an older host
    /// is sorted into the installed manifest's channels.
    pub fn cached_releases(&self, id: &str) -> Option<ReleaseList> {
        let mut list: ReleaseList =
            serde_json::from_str(&read_marker(&self.ext(id).ok()?.join(".releases.json"))?).ok()?;
        if list.channels.is_empty()
            && let Some((m, _)) = self.current(id).ok().flatten()
        {
            list.upgrade(&crate::channels::ChannelRules::of(&m));
        }
        Some(list)
    }

    /// A release whose package cannot be installed (its manifest names another version, or it
    /// has no package): never offered again.
    pub fn refuse_release(&self, id: &str, tag: &str) -> Result<()> {
        self.edit_releases(id, |list| list.refuse(tag))
    }

    fn edit_releases(&self, id: &str, edit: impl FnOnce(&mut ReleaseList)) -> Result<()> {
        let ext = self.ext(id)?;
        let _release = lock_release(&ext, libc::LOCK_EX)?;
        let mut list = self.cached_releases(id).unwrap_or_default();
        edit(&mut list);
        write_atomic(&ext.join(".releases.json"), &serde_json::to_string(&list)?)
    }

    /// Do not offer `version` again until a newer one appears.
    pub fn skip_update(&self, id: &str, version: &str) -> Result<UpdateInfo> {
        let ext = self.ext(id)?;
        let _release = lock_release(&ext, libc::LOCK_EX)?;
        ensure!(
            read_marker(&ext.join(".current")).is_some(),
            "not installed"
        );
        let mut info = self.update_record(id).unwrap_or_default();
        info.skipped = Some(version.to_string());
        if info.version.as_deref() == Some(version) {
            info.available = false;
        }
        write_atomic(&ext.join(".update.json"), &serde_json::to_string(&info)?)?;
        Ok(info)
    }

    /// The update the cached release list offers for the chosen channel, without a request.
    /// `None` when no list is cached.
    pub fn offer_from_cache(&self, id: &str) -> Result<Option<UpdateInfo>> {
        let ext = self.ext(id)?;
        if !ext.is_dir() {
            return Ok(None);
        }
        let _release = lock_release(&ext, libc::LOCK_EX)?;
        let Some(list) = self.cached_releases(id) else {
            return Ok(None);
        };
        let (current, _) = self.current(id)?.context("not installed")?;
        let old = self.update_record(id).unwrap_or_default();
        let mut info = self.offer(id, &current.version, &list, old.checked_at, old.skipped);
        info.agreed = old.agreed.filter(|a| a.tag == info.tag);
        write_atomic(&ext.join(".update.json"), &serde_json::to_string(&info)?)?;
        Ok(Some(info))
    }

    /// The newest release of the chosen channel (the default channel's when the chosen one is
    /// gone or offers nothing), and whether to offer it: newer than the installed release and
    /// not skipped. While the project has no stable release, an installed test release is
    /// offered a newer test release.
    fn offer(
        &self,
        id: &str,
        installed: &str,
        list: &ReleaseList,
        checked_at: Option<String>,
        skipped: Option<String>,
    ) -> UpdateInfo {
        let chosen = list.channels.effective(self.stored_channel(id).as_deref());
        let own = list
            .channels
            .channel(&chosen)
            .and_then(|c| c.newest.as_ref())
            .or_else(|| {
                list.channels
                    .channel(list.channels.default_id())
                    .and_then(|c| c.newest.as_ref())
            });
        let source = self.source(id).filter(|s| on_test_release(Some(list), s));
        let test_tag = source
            .as_ref()
            .map(|s| s.tag.as_deref().unwrap_or(installed));
        // Compared with every published release, also one no channel takes, so an installed
        // release outside the channels is never "updated" to an older one.
        // The list has the date of what the tag holds now; a nightly is made again under its tag.
        let recorded = source
            .as_ref()
            .filter(|s| !s.published_at.is_empty() && !test_tag.is_some_and(numbered))
            .map(|s| s.published_at.as_str());
        let listed = || {
            let mut published = list.published.iter();
            let mine = published.find(|r| Some(r.tag.as_str()) == test_tag);
            mine.map(|r| r.published_at.as_str())
        };
        let mine = recorded
            .or_else(listed)
            .or_else(|| list.published_at(installed));
        let found = match (own, test_tag) {
            // No stable release at all, and MyGS's order holds: no channels of the project's own.
            (own, Some(tag)) if !list.tests.is_empty() && (own.is_none() || list.recomp) => {
                list.next_test(tag, mine.filter(|date| !date.is_empty()))
            }
            (Some(newest), _) => {
                let newer = match mine {
                    Some(mine) => newest.published_at.as_str() > mine,
                    // Not published (deleted, or a source build): any other version is offered.
                    None => newest.version != installed,
                };
                // A stable release replaces a test release also by its version alone, or when
                // the dates cannot tell: a test release can be published again later.
                let replaces = |tag| {
                    !newest.prerelease
                        && (higher(&newest.tag, tag)
                            || newest.published_at.is_empty()
                            || mine.is_some_and(|mine| newest.published_at == mine))
                };
                Some((newest, newer || test_tag.is_some_and(replaces)))
            }
            (None, _) => None,
        };
        let Some((newest, newer)) = found else {
            return UpdateInfo {
                checked_at,
                skipped,
                ..Default::default()
            };
        };
        UpdateInfo {
            available: newer
                && newest.version != installed
                && skipped.as_deref() != Some(newest.version.as_str()),
            version: Some(newest.version.clone()),
            tag: Some(newest.tag.clone()),
            // The release's own channel (a Stable release offered through Testing says Stable).
            channel: Some(newest.channel.clone()).filter(|c| !c.is_empty()),
            prerelease: list.prerelease(Some(&newest.tag), &newest.version) == Some(true),
            agreed: None,
            checked_at,
            skipped,
        }
    }

    /// Read the recorded repository's releases once, store them in `.releases.json`, and
    /// cache what to offer in `.update.json`. Nothing is installed. `None` when the install has
    /// no `.source.json` (it is skipped until its next install). A repository with no release
    /// is asked for its latest version as before (source builds).
    pub fn check_update(&self, id: &str) -> Result<Option<UpdateInfo>> {
        let Some(source) = self.source(id) else {
            return Ok(None);
        };
        let repo = source.repo()?;
        let (current, _) = self.current(id)?.context("not installed")?;
        let ext = self.ext(id)?;
        let cached = self.cached_releases(id);
        let known = cached.as_ref().and_then(|c| {
            c.manifest_tag
                .as_deref()
                .map(|t| (t, c.manifest.as_deref()))
        });
        let mut list = match self.read_releases_for(&repo, &current, known) {
            Err(e)
                if e.downcast_ref::<NotFound>().is_some()
                    || e.downcast_ref::<forge::ReleasesUnavailable>().is_some() =>
            {
                ReleaseList::default()
            }
            r => r?,
        };
        // A nightly that is deleted and made again can be missing just now: it keeps its date.
        if let (Some(tag), Some(last)) = (&source.tag, &cached)
            && source.prerelease
            && !numbered(tag)
            && !list.published.is_empty()
            && list.published.iter().all(|r| r.tag != *tag)
        {
            let mine = last.published.iter().find(|r| r.tag == *tag);
            list.published.extend(mine.cloned());
        }
        // Releases an install refused stay refused.
        for tag in cached.map(|c| c.refused).unwrap_or_default() {
            list.refuse(&tag);
        }
        // Only a repository without any release is asked for its latest version (source
        // builds). Releases that no channel takes offer nothing.
        let latest = if list.published.is_empty() {
            Some(self.prepare_with(repo, false)?)
        } else {
            None
        };
        let _release = lock_release(&ext, libc::LOCK_EX)?;
        if self.source(id).as_ref() != Some(&source) {
            return Ok(None);
        }
        let old = self.update_record(id).unwrap_or_default();
        let info = if let Some(latest) = latest {
            ensure!(
                latest.manifest.id == id,
                "the repository now publishes another emulator ({})",
                latest.manifest.id
            );
            let _ = fs::remove_file(ext.join(".releases.json"));
            UpdateInfo {
                available: latest.manifest.version != current.version
                    && old.skipped.as_deref() != Some(latest.manifest.version.as_str()),
                version: Some(latest.manifest.version),
                prerelease: latest.prerelease,
                checked_at: Some(utc_now()),
                skipped: old.skipped,
                ..Default::default()
            }
        } else {
            write_atomic(&ext.join(".releases.json"), &serde_json::to_string(&list)?)?;
            self.offer(id, &current.version, &list, Some(utc_now()), old.skipped)
        };
        write_atomic(&ext.join(".update.json"), &serde_json::to_string(&info)?)?;
        Ok(Some(info))
    }

    /// `check_update`, and what the owner would agree to by taking the offer. It is read at every
    /// check: the list does not say which commit a tag names now. A release that has no package
    /// after all is passed over until the next check. One that cannot be read now is offered without `agreed`,
    /// so an app inspects it first.
    pub fn check_offer(&self, id: &str) -> Result<Option<UpdateInfo>> {
        let mut info = self.check_update(id)?;
        for _ in 0..crate::channels::LIST_LIMIT {
            let offered = info.as_ref().filter(|i| i.available);
            let (Some(tag), Some(source)) = (offered.and_then(|i| i.tag.clone()), self.source(id))
            else {
                break;
            };
            match self.prepare_release_with(&source.repo()?, &tag) {
                Ok(summary) => {
                    let mut agreed = summary.agreed();
                    if let (Some(agreed), Some(programs)) = (&mut agreed, &summary.recomp_programs)
                        && crate::install_recomp::installed_launcher(&self.ext(id)?)
                            .is_none_or(|(_, installed)| installed != *programs)
                    {
                        agreed.launcher = None;
                    }
                    return self.set_agreed(id, &tag, agreed);
                }
                Err(e) if e.is::<OldProtocol>() => {
                    self.refuse_release(id, &tag)?;
                    info = self.offer_from_cache(id)?;
                }
                // The project can still correct it: only until the next check.
                Err(e) if e.is::<NoPackage>() || e.is::<ManifestMissing>() => {
                    self.edit_releases(id, |list| list.skip(&tag))?;
                    info = self.offer_from_cache(id)?;
                }
                Err(e) => {
                    if let Some(log) = self.log {
                        log(&format!("{id}: cannot read the offered release: {e:#}"));
                    }
                    break;
                }
            }
        }
        Ok(info)
    }

    /// Keep `agreed` with the stored offer of `tag`; `None` when what was kept is out of date.
    pub fn set_agreed(
        &self,
        id: &str,
        tag: &str,
        agreed: Option<Agreed>,
    ) -> Result<Option<UpdateInfo>> {
        let ext = self.ext(id)?;
        let _release = lock_release(&ext, libc::LOCK_EX)?;
        let Some(mut info) = self.update_record(id) else {
            return Ok(None);
        };
        if info.tag.as_deref() == Some(tag) {
            info.agreed = agreed;
            write_atomic(&ext.join(".update.json"), &serde_json::to_string(&info)?)?;
        }
        Ok(Some(info))
    }

    pub fn is_disabled(&self, id: &str) -> bool {
        self.ext(id).is_ok_and(|ext| ext.join(".disabled").exists())
    }

    /// `/mygs/v1` game ids remembered in the `.disabled` marker (empty when enabled or none).
    pub fn disabled_games(&self, id: &str) -> Vec<String> {
        let Ok(ext) = self.ext(id) else {
            return Vec::new();
        };
        read_marker(&ext.join(".disabled"))
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    /// Keep the games of a disabled extension in its marker, so they are still known as its
    /// games after a restart. No effect when the extension is enabled.
    pub fn remember_games(&self, id: &str, games: &[String]) -> Result<()> {
        let ext = self.ext(id)?;
        if self.is_disabled(id) {
            write_atomic(&ext.join(".disabled"), &serde_json::to_string(games)?)?;
        }
        Ok(())
    }

    /// Writes or removes `<id>/.disabled`. The extension must be installed.
    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        let ext = self.ext(id)?;
        let _release = lock_release(&ext, libc::LOCK_EX)?;
        ensure!(
            read_marker(&ext.join(".current")).is_some(),
            "not installed"
        );
        if enabled {
            match fs::remove_file(ext.join(".disabled")) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            }
        } else {
            write_atomic(&ext.join(".disabled"), "1")
        }
    }

    pub fn remove(&self, id: &str, delete_data: bool) -> Result<()> {
        let ext = self.ext(id)?;
        if !ext.exists() {
            return Ok(());
        }
        let _release = lock_release(&ext, libc::LOCK_EX)?;
        crate::recomp_reinstall::settle(&ext).context("a stopped install could not be ended")?;
        // The host can save this extension's page meanwhile (a temporary file, then a rename): a
        // listed file is gone or a folder is not empty after all, so what is left is listed again.
        let mut tries = 0;
        loop {
            match remove_files(&ext, delete_data) {
                Err(e)
                    if tries < 50
                        && matches!(
                            e.kind(),
                            ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty
                        ) =>
                {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                result => return Ok(result?),
            }
        }
    }

    /// Whether `id` is certainly no longer installed: its version marker or that version's manifest
    /// is missing. A folder that cannot be read just now is no proof.
    pub fn gone(&self, id: &str) -> bool {
        let missing = |path: PathBuf| {
            fs::symlink_metadata(path).is_err_and(|e| e.kind() == ErrorKind::NotFound)
        };
        self.ext(id).is_ok_and(|ext| {
            missing(ext.join(".current"))
                || read_marker(&ext.join(".current"))
                    .is_some_and(|version| missing(ext.join(&version).join(crate::manifest::FILE)))
        })
    }

    /// Keep only the current and previous versions.
    pub(crate) fn prune(&self, ext: &Path) -> Result<()> {
        let keep = [
            read_marker(&ext.join(".current")),
            read_marker(&ext.join(".previous")),
        ];
        for entry in fs::read_dir(ext)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().to_string();
            if !entry.file_type()?.is_dir()
                || name == "data"
                || name.starts_with('.')
                || keep.iter().flatten().any(|k| *k == name)
            {
                continue;
            }
            make_writable(&entry.path());
            fs::remove_dir_all(entry.path())?;
        }
        Ok(())
    }
}

/// One pass over the extension folder `ext`; its `data` stays unless `delete_data`.
fn remove_files(ext: &Path, delete_data: bool) -> std::io::Result<()> {
    if delete_data {
        if !ext.exists() {
            return Ok(());
        }
        make_writable(ext);
        return fs::remove_dir_all(ext);
    }
    for entry in fs::read_dir(ext)? {
        let entry = entry?;
        if entry.file_name() == "data" {
            continue;
        }
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            make_writable(&path);
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The host saves an extension's page with a temporary file and a rename in the same folder.
    #[test]
    fn a_page_saved_during_a_removal_does_not_stop_it() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let root = tempfile::tempdir().unwrap();
        for round in 0..60 {
            let delete_data = round % 2 == 1;
            let ext = root.path().join("testemu");
            fs::create_dir_all(ext.join("1.0.0")).unwrap();
            fs::create_dir_all(ext.join("data")).unwrap();
            for n in 0..200 {
                fs::write(ext.join(format!("1.0.0/{n}")), "x").unwrap();
            }
            fs::write(ext.join(".current"), "1.0.0").unwrap();
            let done = AtomicBool::new(false);
            let removed = std::thread::scope(|scope| {
                scope.spawn(|| {
                    for n in 0.. {
                        let tmp = ext.join(format!(".tmp{n}"));
                        if done.load(Ordering::SeqCst) || fs::write(&tmp, "page").is_err() {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_micros(300));
                        let _ = fs::rename(&tmp, ext.join(PAGE_CACHE));
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                });
                let removed =
                    Installer::github(root.path().to_owned(), Curl).remove("testemu", delete_data);
                done.store(true, Ordering::SeqCst);
                removed
            });
            removed.unwrap_or_else(|e| panic!("round {round}: {e:#}"));
            assert!(!ext.join("1.0.0").exists() && !ext.join(".current").exists());
            assert_eq!(ext.join("data").exists(), !delete_data);
        }
    }

    #[test]
    fn the_accept_header_is_github_only_on_github() {
        let args = |url: &str| {
            Curl::command(1024, "60", url_forge(url))
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        for url in [
            "https://api.github.com/repos/o/r",
            "https://github.com/o/r/releases/download/v1/a.tar.zst",
            "https://raw.githubusercontent.com/o/r/main/myextension.toml",
        ] {
            assert!(
                args(url)
                    .iter()
                    .any(|a| a == "Accept: application/vnd.github+json"),
                "{url}"
            );
        }
        for url in [
            "https://gitlab.com/api/v4/projects/o%2Fr/releases?per_page=50",
            "https://bitbucket.org/o/r",
            "https://codeberg.org/api/v1/repos/o/r/releases?limit=50",
            "https://git.example.org/api/v1/version",
        ] {
            let args = args(url);
            assert!(
                args.iter().any(|a| a == "Accept: application/json"),
                "{url}"
            );
            assert!(!args.iter().any(|a| a.contains("vnd.github")), "{url}");
        }
    }

    struct BytesFetch(std::collections::HashMap<String, Vec<u8>>);

    impl Fetch for BytesFetch {
        fn bytes(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
            let b = self
                .0
                .get(url)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("unexpected fetch {url}"))?;
            ensure!(b.len() as u64 <= limit, "response too large");
            Ok(b)
        }
        fn file(&self, _: &str, _: &Path, _: u64) -> Result<()> {
            unreachable!()
        }
    }

    fn checksum_release(asset: &forge::Asset, extra: Vec<forge::Asset>) -> forge::Release {
        let mut assets = vec![asset.clone()];
        assets.extend(extra);
        forge::Release {
            tag: "v1.0.0".into(),
            prerelease: false,
            published_at: String::new(),
            assets,
        }
    }

    fn checksum_asset(digest: Option<String>) -> forge::Asset {
        forge::Asset {
            name: "app.zip".into(),
            url: "https://example.invalid/app.zip".into(),
            size: 4,
            digest,
        }
    }

    #[test]
    fn checksum_order_is_sha256_file_then_sums_then_digest() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let c = "c".repeat(64);
        let asset = checksum_asset(Some(format!("sha256:{c}")));
        let per_asset = forge::Asset {
            name: "app.zip.sha256".into(),
            url: "https://example.invalid/app.zip.sha256".into(),
            size: 70,
            digest: None,
        };
        let sums = forge::Asset {
            name: "SHA256SUMS".into(),
            url: "https://example.invalid/SHA256SUMS".into(),
            size: 70,
            digest: None,
        };
        let fetch = BytesFetch(std::collections::HashMap::from([
            (
                per_asset.url.clone(),
                format!("{a}  app.zip\n").into_bytes(),
            ),
            (sums.url.clone(), format!("{b}  app.zip\n").into_bytes()),
        ]));

        let release = checksum_release(&asset, vec![per_asset.clone(), sums.clone()]);
        assert_eq!(
            asset_sha256(&release, &asset, None, &fetch).unwrap(),
            a,
            "the per-asset file wins"
        );

        let release = checksum_release(&asset, vec![sums.clone()]);
        assert_eq!(
            asset_sha256(&release, &asset, None, &fetch).unwrap(),
            b,
            "SHA256SUMS is second"
        );

        let release = checksum_release(&asset, vec![]);
        assert_eq!(
            asset_sha256(&release, &asset, None, &fetch).unwrap(),
            c,
            "the asset digest is last"
        );
    }

    #[test]
    fn a_release_without_any_checksum_is_refused() {
        let asset = checksum_asset(None);
        let release = checksum_release(&asset, vec![]);
        let fetch = BytesFetch(Default::default());
        let e = asset_sha256(&release, &asset, None, &fetch).unwrap_err();
        assert!(
            format!("{e:#}").contains("release-checksum-missing"),
            "{e:#}"
        );
    }

    #[test]
    fn sums_lines_with_star_and_two_spaces_parse() {
        let first = "1".repeat(64);
        let second = "2".repeat(64);
        let one = forge::Asset {
            name: "one.tar.gz".into(),
            url: "https://example.invalid/one.tar.gz".into(),
            size: 1,
            digest: None,
        };
        let two = forge::Asset {
            name: "two.tar.xz".into(),
            url: "https://example.invalid/two.tar.xz".into(),
            size: 1,
            digest: None,
        };
        let sums = forge::Asset {
            name: "SHA256SUMS".into(),
            url: "https://example.invalid/SHA256SUMS".into(),
            size: 200,
            digest: None,
        };
        let release = checksum_release(&one, vec![two.clone(), sums.clone()]);
        let fetch = BytesFetch(std::collections::HashMap::from([(
            sums.url.clone(),
            format!("{first}  one.tar.gz\n{second} *two.tar.xz\n").into_bytes(),
        )]));
        assert_eq!(asset_sha256(&release, &one, None, &fetch).unwrap(), first);
        assert_eq!(asset_sha256(&release, &two, None, &fetch).unwrap(), second);
    }

    #[test]
    fn a_non_github_403_is_not_called_githubs_limit() {
        let refused = RateLimited::for_url(
            "https://codeberg.org/api/v1/repos/o/r/commits?sha=v1.0.0&limit=1",
            Some(42),
        );
        assert_eq!(
            refused.to_string(),
            "The repository host refused the request; try again later"
        );
        assert!(!refused.to_string().contains("GitHub"));
        assert_eq!(refused.until, Some(42));
        let error: anyhow::Error = refused.into();
        assert!(error.downcast_ref::<RateLimited>().is_some());
        let github =
            RateLimited::for_url("https://api.github.com/repos/o/r/releases/latest", Some(42));
        assert_eq!(
            github.to_string(),
            "GitHub's request limit was reached; try again later"
        );
    }

    #[test]
    fn an_annotated_tag_resolves_to_its_commit() {
        struct TagFetch {
            files: std::collections::HashMap<String, Vec<u8>>,
            seen: std::sync::Mutex<Vec<String>>,
        }
        impl Fetch for TagFetch {
            fn bytes(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
                self.seen.lock().unwrap().push(url.to_string());
                let bytes = self
                    .files
                    .get(url)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("unexpected fetch {url}"))?;
                ensure!(bytes.len() as u64 <= limit, "response too large");
                Ok(bytes)
            }
            fn file(&self, _: &str, _: &Path, _: u64) -> Result<()> {
                unreachable!()
            }
        }
        let commits_url = "https://git.example.org/api/v1/repos/o/r/commits?sha=v1.0.0&limit=1";
        let fetch = TagFetch {
            files: std::collections::HashMap::from([(
                commits_url.to_string(),
                include_bytes!("../tests/fixtures/gitea-tag-commits.json").to_vec(),
            )]),
            seen: Default::default(),
        };
        let t = tempfile::tempdir().unwrap();
        let i = Installer::new(t.path().join("ext"), fetch);
        let repo = RepoRef {
            host: "git.example.org".into(),
            owner: "o".into(),
            repo: "r".into(),
            tag: None,
            forge: Some(Forge::Gitea),
        };
        let commit = i.commit_for(&repo, Forge::Gitea, "v1.0.0").unwrap();
        assert_eq!(commit, "b".repeat(40));
        let seen = i.fetch.seen.lock().unwrap();
        assert_eq!(*seen, vec![commits_url.to_string()]);
    }

    #[test]
    fn a_gitea_branch_resolves_through_commits_and_never_refs() {
        struct BranchFetch {
            seen: std::sync::Mutex<Vec<String>>,
        }
        impl Fetch for BranchFetch {
            fn bytes(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
                self.seen.lock().unwrap().push(url.to_string());
                ensure!(
                    !url.contains("/git/refs"),
                    "git refs must not be requested: {url}"
                );
                if url == "https://git.example.org/api/v1/repos/o/r/commits?sha=main&limit=1" {
                    let bytes = format!(r#"[{{"sha":"{}"}}]"#, "c".repeat(40)).into_bytes();
                    ensure!(bytes.len() as u64 <= limit, "response too large");
                    return Ok(bytes);
                }
                Err(anyhow::anyhow!("unexpected fetch {url}"))
            }
            fn file(&self, _: &str, _: &Path, _: u64) -> Result<()> {
                unreachable!()
            }
        }
        let commits_url = "https://git.example.org/api/v1/repos/o/r/commits?sha=main&limit=1";
        let fetch = BranchFetch {
            seen: Default::default(),
        };
        let t = tempfile::tempdir().unwrap();
        let i = Installer::new(t.path().join("ext"), fetch);
        let repo = RepoRef {
            host: "git.example.org".into(),
            owner: "o".into(),
            repo: "r".into(),
            tag: None,
            forge: Some(Forge::Gitea),
        };
        let commit = i.commit_for(&repo, Forge::Gitea, "main").unwrap();
        assert_eq!(commit, "c".repeat(40));
        let seen = i.fetch.seen.lock().unwrap();
        assert_eq!(*seen, vec![commits_url.to_string()]);
    }

    #[test]
    fn a_gitea_commit_reply_must_be_40_hex() {
        let fetch = BytesFetch(std::collections::HashMap::from([(
            "https://git.example.org/api/v1/repos/o/r/commits?sha=main&limit=1".to_string(),
            br#"[{"sha":"bbbb"}]"#.to_vec(),
        )]));
        let t = tempfile::tempdir().unwrap();
        let i = Installer::new(t.path().join("ext"), fetch);
        let repo = RepoRef {
            host: "git.example.org".into(),
            owner: "o".into(),
            repo: "r".into(),
            tag: None,
            forge: Some(Forge::Gitea),
        };
        let err = i.commit_for(&repo, Forge::Gitea, "main").unwrap_err();
        assert!(err.to_string().contains("invalid commit"), "{err:#}");
    }

    #[test]
    fn verbose_commands_share_one_bounded_build_log() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("build.log");

        let mut note = Command::new("printf");
        note.arg("build started\n");
        run(note, &log).unwrap();
        let mut verbose = Command::new("head");
        verbose.args(["-c", "2097152", "/dev/zero"]);
        run(verbose, &log).unwrap();
        let mut another = Command::new("printf");
        another.arg("build finished\n");
        run(another, &log).unwrap();

        let bytes = fs::read(log).unwrap();
        assert!(bytes.starts_with(b"build started\n"));
        assert_eq!(bytes.len(), 1024 * 1024);
    }
}
