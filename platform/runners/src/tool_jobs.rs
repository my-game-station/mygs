//! Tool installs run as host registry jobs (store `tools`); this module is their worker.
use super::*;
use crate::environment::private_lock;
use mygs_downloads::{
    ErrorCategory, JobError, JobKind, JobPhase, JobRecord, JobSink, JobStatus, Outcome, Progress,
    RequestKind, Scheduler,
};
use std::{
    collections::BTreeSet,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::OpenOptionsExt,
    },
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use tokio::sync::watch;

/// The registry store of tool installs (MyGS itself provides the tools).
pub const TOOL_STORE: &str = "mygs";
#[derive(Default)]
pub(crate) struct Workers {
    pub(crate) stopping: AtomicBool,
    /// The host job registry; tool installs run as its jobs.
    pub(crate) jobs: OnceLock<Arc<dyn JobSink>>,
    /// The releases last listed of each kind, for the download that follows.
    listed: Mutex<BTreeMap<String, (Instant, Vec<Release>)>>,
}
/// How long after a list was shown a download uses it in place of asking again.
const LISTED_FOR: Duration = Duration::from_secs(300);
impl Workers {
    pub(crate) fn list(&self, kind: &str, releases: &[Release], now: Instant) {
        let mut listed = self.listed.lock().unwrap_or_else(|e| e.into_inner());
        listed.insert(kind.into(), (now, releases.to_vec()));
    }
    /// Taken out of the list: a second try, after a download that failed its check, asks again.
    pub(crate) fn take_listed(&self, kind: &str, version: &str, now: Instant) -> Option<Release> {
        let mut listed = self.listed.lock().unwrap_or_else(|e| e.into_inner());
        let (at, releases) = listed.get_mut(kind)?;
        if now.saturating_duration_since(*at) >= LISTED_FOR {
            return None;
        }
        // A version can have more files than one; the first is the one every caller means.
        let found = releases.iter().find(|r| r.version == version).cloned()?;
        releases.retain(|r| r.version != version);
        Some(found)
    }
}

/// A tool job in the shape of the old `runtime-jobs` list.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolJob {
    pub id: String,
    pub app_name: String,
    pub kind: String,
    pub package_kind: String,
    pub version: String,
    pub state: JobStatus,
    pub progress: Option<f64>,
    pub bytes_downloaded: u64,
    pub message: Option<String>,
    pub manual_paused: bool,
    pub pause_reasons: Vec<String>,
    pub active: bool,
    pub request_kind: RequestKind,
}
/// One job file the tool manager kept before the host job registry. Read once by the
/// host's import; nothing writes it any more.
#[derive(Clone, Serialize, Deserialize)]
pub struct StoredToolJob {
    pub job: ToolJob,
    pub release: Release,
}
fn discard_invalid_archive<T>(path: &Path, result: Result<T>) -> Result<T> {
    // Only verified corrupt bytes are discarded. A checksum endpoint,
    // metadata or local I/O failure can be retried against the same payload.
    if result
        .as_ref()
        .is_err_and(|error| error.is::<components::InvalidArchive>())
    {
        let _ = fs::remove_file(path);
    }
    result
}
/// Maps a tool install failure to its job category.
fn job_error(error: &anyhow::Error) -> JobError {
    let text = format!("{error:#}");
    let io = error
        .chain()
        .find_map(|e| e.downcast_ref::<std::io::Error>())
        .and_then(std::io::Error::raw_os_error);
    let (category, message) = if error.downcast_ref::<components::InvalidArchive>().is_some()
        || text.contains("checksum")
    {
        (ErrorCategory::Integrity, "Retry the download")
    } else if io == Some(libc::ENOSPC) {
        (
            ErrorCategory::Storage,
            "Free space or choose another location",
        )
    } else if matches!(io, Some(libc::EACCES | libc::EROFS)) {
        (ErrorCategory::Storage, "Check folder permissions")
    } else if text.contains("UMU runtime dependencies") {
        (
            ErrorCategory::Unsupported,
            "UMU could not run with the host's Python runtime; check its dependencies",
        )
    } else if text.contains("Tool download failed") || text.contains("timed out") {
        (ErrorCategory::Temporary, "Network error")
    } else {
        (
            ErrorCategory::Internal,
            "Tool installation failed; check available space and the connection, then retry",
        )
    };
    JobError {
        retry_after: None,
        category,
        code: None,
        message: message.into(),
        cause: mygs_library::log::redact(&text).into_owned(),
        input: None,
    }
}
/// The tool kinds an automatic update pass checks.
pub(crate) fn automatic_kinds(
    automatic: bool,
    installed: &BTreeSet<String>,
    followed: &BTreeSet<String>,
) -> BTreeSet<String> {
    // Only the family the default follows ("Latest <family>") stays current, even with
    // nothing of it installed. Other Proton versions are pins and never update. Other tools
    // follow the automatic update setting. An unknown Proton is not managed.
    let proton = |kind: &str| kind.starts_with("proton") || crate::is_proton_kind(kind);
    let mut kinds: BTreeSet<String> = if automatic {
        installed.iter().filter(|k| !proton(k)).cloned().collect()
    } else {
        BTreeSet::new()
    };
    for family in families() {
        if followed.contains(&family.id) {
            kinds.insert(family.kind.clone());
        }
    }
    kinds
}
/// A followed family (a "Latest <family>" choice) with no version of it installed: its newest
/// is downloaded again even after an earlier download of it completed and was removed by hand.
/// A failed attempt still waits.
fn main_missing(followed: &BTreeSet<String>, kind: &str, installed: &[Installed]) -> bool {
    families()
        .iter()
        .any(|f| f.kind == kind && followed.contains(&f.id))
        && !installed.iter().any(|p| p.kind == kind)
}
fn release_of(record: &JobRecord) -> Result<Release> {
    let release: Release = serde_json::from_value(record.payload["release"].clone())
        .context("Invalid tool job record")?;
    ensure!(
        support_runtime::trusted_release(&release)?,
        "Invalid tool job record"
    );
    Ok(release)
}
/// A registry record in the shape of the old `runtime-jobs` list.
pub fn tool_job(record: &JobRecord) -> ToolJob {
    let release: Option<Release> = serde_json::from_value(record.payload["release"].clone()).ok();
    let (kind, version) = release
        .as_ref()
        .map(|r| (r.kind.clone(), r.version.clone()))
        .unwrap_or_default();
    let state = match mygs_downloads::legacy_state(&record.phase) {
        "queued" => JobStatus::Queued,
        "running" => JobStatus::Running,
        "paused" => JobStatus::Paused,
        "completed" => JobStatus::Completed,
        "cancelled" => JobStatus::Cancelled,
        _ => JobStatus::Failed,
    };
    ToolJob {
        id: record.id.clone(),
        app_name: record
            .title
            .clone()
            .unwrap_or_else(|| format!("{kind} {version}")),
        kind: "runtime-install".into(),
        package_kind: kind,
        version,
        state,
        progress: if state == JobStatus::Completed {
            Some(100.0)
        } else {
            // Unknown while the size is (support runtimes): the row shows activity, not 0 %.
            record.progress.fraction.map(|f| (f * 100.0).min(99.0))
        },
        bytes_downloaded: record.progress.done.unwrap_or(0),
        message: Some(if state == JobStatus::Completed {
            "Tool ready".into()
        } else {
            record.status.clone()
        }),
        manual_paused: record.phase == JobPhase::PausedByUser,
        pause_reasons: match record.phase {
            JobPhase::PausedByUser => vec!["manual".into()],
            JobPhase::PausedWhilePlaying => vec!["gaming".into()],
            _ => vec![],
        },
        active: record.phase == JobPhase::Running,
        request_kind: if record.payload["automatic"] == true {
            RequestKind::Automatic
        } else {
            RequestKind::User
        },
    }
}

impl RuntimeManager {
    fn queue(&self) -> Result<Arc<Scheduler>> {
        if let Some(queue) = self.scheduler.get() {
            return Ok(queue.clone());
        }
        let queue = Scheduler::for_root(self.settings_root.clone())?;
        let _ = self.scheduler.set(queue.clone());
        Ok(self.scheduler.get().cloned().unwrap_or(queue))
    }
    /// Tool installs run as jobs of the host registry from here on.
    pub fn attach_jobs(&self, jobs: Arc<dyn JobSink>) {
        let _ = self.workers.jobs.set(jobs);
    }
    fn records(&self) -> Vec<JobRecord> {
        self.workers.jobs.get().map_or_else(Vec::new, |sink| {
            let mut records = sink.records(TOOL_STORE);
            records.retain(|r| r.kind == JobKind::ToolInstall);
            records
        })
    }
    pub(crate) fn protected_payloads(&self) -> Result<BTreeMap<PathBuf, bool>> {
        let mut paths = BTreeMap::new();
        for record in self.records() {
            let Ok(release) = release_of(&record) else {
                continue;
            };
            // A failed install keeps its payload for an explicit retry.
            let keep = !matches!(record.phase, JobPhase::Completed | JobPhase::Cancelled);
            let path = self.archive_path(&release).parent().unwrap().to_owned();
            paths
                .entry(path)
                .and_modify(|previous| *previous |= keep)
                .or_insert(keep);
        }
        Ok(paths)
    }
    fn archive_path(&self, release: &Release) -> PathBuf {
        let identity = format!(
            "{}:{}:{}",
            release.url,
            release.digest.as_deref().unwrap_or_default(),
            release.checksum_url.as_deref().unwrap_or_default()
        );
        let id: String = Sha256::digest(identity.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        self.root.join(".downloads").join(id).join("package.part")
    }
    pub fn tool_jobs(&self) -> Result<Vec<ToolJob>> {
        Ok(self.records().iter().map(tool_job).collect())
    }
    pub async fn initialize(&self) -> Result<()> {
        ensure!(
            !self.workers.stopping.load(Ordering::Acquire),
            "Tool manager is stopping"
        );
        Ok(())
    }
    pub async fn start_install(&self, kind: &str, version: &str) -> Result<Value> {
        self.initialize().await?;
        let release = self.release(kind, version).await?;
        Ok(serde_json::to_value(
            self.enqueue(release, RequestKind::User)?,
        )?)
    }
    /// The Automatic Proton family is always kept current, so
    /// is the main family a "Latest <family>" default names, and every other family once
    /// a version of it is installed; other installed
    /// tools follow the automatic update setting. Failed automatic attempts require an
    /// explicit user retry.
    pub async fn queue_automatic_updates(&self) -> Result<Vec<ToolJob>> {
        self.initialize().await?;
        if self.workers.jobs.get().is_none() {
            return Ok(vec![]);
        }
        let automatic = self.queue()?.settings().automatic_updates;
        let installed = self.installed()?;
        let components = self.installed_components()?;
        let mut kinds: BTreeSet<String> = installed
            .iter()
            .filter(|p| p.kind != "legendary")
            .map(|p| p.kind.clone())
            .collect();
        kinds.extend(components.iter().map(|p| match p.kind {
            ComponentKind::Dxvk => "dxvk".into(),
            ComponentKind::Vkd3d => "vkd3d".into(),
        }));
        let followed = crate::compatibility::latest_families(&self.settings_root)?;
        let kinds = automatic_kinds(automatic, &kinds, &followed);
        let prior = self
            .records()
            .iter()
            .filter_map(|record| {
                release_of(record)
                    .ok()
                    .map(|r| (r, record.phase == JobPhase::Completed))
            })
            .collect::<Vec<_>>();
        let mut queued = vec![];
        for kind in kinds {
            let Some(release) = self.releases(&kind).await?.into_iter().max_by_key(|r| {
                r.version
                    .split(|c: char| !c.is_ascii_digit())
                    .filter(|v| !v.is_empty())
                    .map(|v| v.parse::<u64>().unwrap_or(0))
                    .collect::<Vec<_>>()
            }) else {
                continue;
            };
            if installed
                .iter()
                .any(|p| p.kind == kind && p.version == release.version)
                || components
                    .iter()
                    .any(|p| p.id == format!("{}-{}", kind, release.version))
                || prior.iter().any(|(p, completed)| {
                    p.kind == kind
                        && p.version == release.version
                        && !(*completed && main_missing(&followed, &kind, &installed))
                })
            {
                continue;
            }
            queued.push(self.enqueue(release, RequestKind::Automatic)?);
        }
        Ok(queued)
    }
    fn enqueue(&self, release: Release, request_kind: RequestKind) -> Result<ToolJob> {
        ensure!(
            support_runtime::trusted_release(&release)?,
            "Invalid tool release"
        );
        let sink = self
            .workers
            .jobs
            .get()
            .context("Tool installs start once the host is ready. Retry")?;
        // Storage cleanup holds this barrier from its protection check to the rename, so a
        // new job never claims a download cache that cleanup is about to move away.
        let _jobs = private_lock(&self.root.join(".jobs"))?;
        ensure!(
            !self.records().iter().any(|record| {
                !record.phase.finished()
                    && release_of(record)
                        .is_ok_and(|r| r.kind == release.kind && r.version == release.version)
            }),
            "This tool release is already queued"
        );
        let record = sink.submit(
            JobKind::ToolInstall,
            TOOL_STORE,
            None,
            Some(format!("{} {}", release.kind, release.version)),
            None,
            json!({"release": release, "automatic": request_kind == RequestKind::Automatic}),
        )?;
        Ok(tool_job(&record))
    }
    /// Runs one registry job: downloads (resuming the partial archive), verifies and
    /// publishes the tool. Returns `Stopped` once `stop` turns true. A cancelled job
    /// (phase `Cancelled`) only removes its partial download.
    pub async fn transfer(
        &self,
        record: &JobRecord,
        progress: watch::Sender<Progress>,
        stop: watch::Receiver<bool>,
    ) -> Result<Outcome, JobError> {
        let release = release_of(record).map_err(|e| job_error(&e))?;
        let archive = self.archive_path(&release);
        if record.phase == JobPhase::Cancelled {
            let removed = (|| {
                let _lock = private_lock(archive.parent().unwrap())?;
                match fs::remove_file(&archive) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                    _ => Ok(()),
                }
            })();
            removed.map_err(|e: anyhow::Error| job_error(&e))?;
            return Ok(Outcome::Stopped);
        }
        let size = release.size;
        let watched = archive.clone();
        let mut ticking = stop.clone();
        let reporter = tokio::spawn(async move {
            loop {
                if let Ok(metadata) = fs::metadata(&watched) {
                    let done = metadata.len();
                    progress.send_if_modified(|current| {
                        let changed = current.done != Some(done);
                        current.done = Some(done);
                        current.total = (size > 0).then_some(size);
                        current.fraction = (size > 0).then(|| (done as f64 / size as f64).min(1.));
                        changed
                    });
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                    _ = ticking.changed() => {}
                }
            }
        });
        let manager = self.clone();
        let stopped = stop.clone();
        let (kind, version) = (release.kind.clone(), release.version.clone());
        let outcome =
            tokio::task::spawn_blocking(move || manager.perform_transfer(&release, &stopped)).await;
        reporter.abort();
        match outcome {
            Ok(Ok(true)) => {
                if record.payload["automatic"] != true {
                    self.note_chosen(&kind, &version);
                }
                Ok(Outcome::Completed(json!({"message": "Tool ready"})))
            }
            Ok(Ok(false)) if *stop.borrow() => Ok(Outcome::Stopped),
            Ok(Ok(false)) => Err(JobError {
                retry_after: None,
                category: ErrorCategory::Temporary,
                code: None,
                message: "Tool manager restarted".into(),
                cause: "tool manager stopping".into(),
                input: None,
            }),
            Ok(Err(error)) => Err(job_error(&error)),
            Err(error) => Err(job_error(&anyhow::Error::new(error))),
        }
    }
    /// A tool the owner downloaded on purpose counts as used from now: the storage cleanup
    /// keeps it 30 days like a launched one, also when a newer version arrives meanwhile.
    fn note_chosen(&self, kind: &str, version: &str) {
        let installed = self.installed().unwrap_or_default();
        if let Some(item) = installed
            .iter()
            .find(|item| item.kind == kind && item.version == version)
            && let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        {
            let _ = self.record_use(&item.id, now.as_secs());
        }
    }
    fn perform_transfer(&self, release: &Release, stop: &watch::Receiver<bool>) -> Result<bool> {
        let can_run = || !self.workers.stopping.load(Ordering::Acquire) && !*stop.borrow();
        if !can_run() {
            return Ok(false);
        }
        // Recover the publication/terminal-record crash window without reinstalling a package.
        let already_published = if matches!(release.kind.as_str(), "dxvk" | "vkd3d") {
            self.installed_components()?.iter().any(|p| {
                p.id == format!("{}-{}", release.kind, release.version)
                    && p.source_url == release.url
            })
        } else {
            self.installed()?
                .iter()
                .any(|p| p.kind == release.kind && p.version == release.version)
        };
        if already_published {
            return Ok(true);
        }
        let archive = self.archive_path(release);
        let root = archive.parent().unwrap();
        let _lock = private_lock(root)?;
        if archive.exists() {
            ensure!(
                !archive.is_symlink() && fs::metadata(&archive)?.is_file(),
                "Invalid partial download"
            );
        }
        let ready =
            archive.exists() && release.size > 0 && fs::metadata(&archive)?.len() == release.size;
        if !ready && !download_partial(release, &archive, &can_run, &self.root)? {
            return Ok(false);
        }
        if !can_run() {
            return Ok(false);
        }
        let install = if matches!(release.kind.as_str(), "dxvk" | "vkd3d") {
            self.install_component_archive_checked(release, &archive, &can_run)
                .map(|component| component.is_some())
        } else {
            self.install_runtime_archive(release, &archive, &can_run)
        };
        let published = discard_invalid_archive(&archive, install)?;
        if published {
            let _ = fs::remove_file(archive);
        }
        Ok(published)
    }
}

fn download_partial(
    release: &Release,
    path: &Path,
    can_run: &dyn Fn() -> bool,
    owner: &Path,
) -> Result<bool> {
    download_partial_using(release, path, can_run, Path::new("curl"), owner)
}
fn download_partial_using(
    release: &Release,
    path: &Path,
    can_run: &dyn Fn() -> bool,
    downloader: &Path,
    owner: &Path,
) -> Result<bool> {
    ensure!(
        release.size <= LIMIT && support_runtime::trusted_release(release)?,
        "Invalid tool release"
    );
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let size = file.metadata()?.len();
    if size > LIMIT || (release.size != 0 && size > release.size) {
        file.set_len(0)
            .context("Could not reset oversized partial download")?;
    }
    drop(file);
    let mut command = Command::new(downloader);
    command
        .args([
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
            "1800",
            "--max-filesize",
            &LIMIT.to_string(),
            "--continue-at",
            "-",
            "--output",
        ])
        .arg(path)
        .arg("--url")
        .arg(&release.url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    run_owned(&mut command, owner, can_run, Duration::from_secs(1805)).map_err(|error| {
        // curl's 23 is a failed write to `path`: a full disk, not the network.
        match error.downcast_ref() {
            Some(HelperFailed(Some(23))) => {
                anyhow::Error::new(std::io::Error::from_raw_os_error(libc::ENOSPC)).context(error)
            }
            _ => error,
        }
    })
}

/// A helper program that ended with an error, with its exit code.
#[derive(Debug)]
struct HelperFailed(Option<i32>);
impl std::fmt::Display for HelperFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tool download failed")
    }
}
impl std::error::Error for HelperFailed {}

pub(crate) fn run_owned(
    command: &mut Command,
    owner: &Path,
    can_run: &dyn Fn() -> bool,
    timeout: Duration,
) -> Result<bool> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let started = std::time::Instant::now();
    let parent = unsafe { libc::getpid() };
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 || libc::getppid() != parent
            {
                return Err(std::io::Error::other("Downloader parent unavailable"));
            }
            Ok(())
        });
    }
    let Some(mut child) = spawn_when_ready(|| command.spawn(), can_run)? else {
        return Ok(false);
    };
    let pid = child.id();
    let descriptor = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if descriptor < 0 {
        let _ = child.kill();
        let _ = child.wait();
        bail!("Cannot supervise tool transfer");
    }
    let descriptor = unsafe { fs::File::from_raw_fd(descriptor as i32) };
    // DOWNLOADERS keeps the descriptor open until the loop below has ended.
    let mut exited = libc::pollfd {
        fd: descriptor.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    DOWNLOADERS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .insert(pid, (descriptor, owner.to_path_buf()));
    let outcome = loop {
        if !can_run() {
            let _ = child.kill();
            let _ = child.wait();
            break Ok(false);
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            break Err(anyhow::anyhow!("Tool helper timed out"));
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                break if !can_run() {
                    Ok(false)
                } else if status.success() {
                    Ok(true)
                } else {
                    Err(HelperFailed(status.code()).into())
                };
            }
            // Returns as soon as the helper ends; `can_run` is still asked every 100 ms.
            Ok(None) => {
                unsafe { libc::poll(&mut exited, 1, 100) };
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(error.into());
            }
        }
    };
    DOWNLOADERS.get().unwrap().lock().unwrap().remove(&pid);
    outcome
}
fn spawn_when_ready(
    mut spawn: impl FnMut() -> std::io::Result<std::process::Child>,
    can_run: &dyn Fn() -> bool,
) -> Result<Option<std::process::Child>> {
    let deadline = std::time::Instant::now() + Duration::from_millis(750);
    loop {
        if !can_run() {
            return Ok(None);
        }
        match spawn() {
            Ok(child) => return Ok(Some(child)),
            Err(error)
                if error.raw_os_error() == Some(libc::ETXTBSY)
                    && std::time::Instant::now() < deadline =>
            {
                // Another concurrent fork can briefly retain an extractor's
                // CLOEXEC writer. No helper ran, so retrying exec cannot repeat work.
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error).context("Required tool helper could not start"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_download_of_unknown_size_has_no_progress_value() {
        let mut record = JobRecord {
            id: "job-1".into(),
            kind: JobKind::ToolInstall,
            store: "tools".into(),
            game_id: None,
            title: Some("runtime latest".into()),
            cover: None,
            created: 1,
            updated: 2,
            order: 3,
            phase: JobPhase::Running,
            status: "Downloading".into(),
            progress: mygs_downloads::Progress {
                done: Some(10),
                ..Default::default()
            },
            last_error: None,
            last_error_code: None,
            last_error_input: None,
            history: vec![],
            payload: serde_json::json!({}),
            stage: None,
            extension: None,
            step: None,
        };
        assert_eq!(tool_job(&record).progress, None);
        record.progress.fraction = Some(0.5);
        assert_eq!(tool_job(&record).progress, Some(50.0));
        record.phase = JobPhase::Completed;
        assert_eq!(tool_job(&record).progress, Some(100.0));
    }
    #[tokio::test]
    async fn a_download_uses_the_list_it_was_chosen_from_for_a_while() {
        let temp = tempfile::tempdir().unwrap();
        let manager = RuntimeManager::with_config_root(temp.path().into(), temp.path().into());
        let shown = release(b"tool", "GE-Proton11-1");
        let mut other = shown.clone();
        other.url.push_str("-native");
        let now = Instant::now();
        manager.workers.list("proton", &[shown.clone(), other], now);
        // No network here: the answer is the list's own.
        let found = manager.clone().release("proton", "GE-Proton11-1").await;
        assert_eq!(found.unwrap().url, shown.url);
        let take = |kind, version, at| manager.workers.take_listed(kind, version, at).is_some();
        assert!(!take("proton", "GE-Proton11-1", now), "used once");
        manager
            .workers
            .list("proton", std::slice::from_ref(&shown), now);
        assert!(!take("proton", "GE-Proton11-2", now), "not in the list");
        assert!(!take("wine", "GE-Proton11-1", now), "another tool");
        assert!(!take("proton", "GE-Proton11-1", now + LISTED_FOR), "old");
        assert!(take("proton", "GE-Proton11-1", now));
    }
    #[test]
    fn only_the_default_family_stays_current_and_other_tools_follow_the_setting() {
        let none = BTreeSet::new();
        assert_eq!(automatic_kinds(false, &none, &none), none);
        let installed = BTreeSet::from(["wine".to_string(), "dxvk".to_string()]);
        assert_eq!(automatic_kinds(false, &installed, &none), none);
        assert_eq!(
            automatic_kinds(true, &installed, &none),
            BTreeSet::from(["dxvk".to_string(), "wine".to_string()])
        );
    }
    #[test]
    fn the_main_family_downloads_its_newest_with_nothing_of_it_installed() {
        let none = BTreeSet::new();
        let family = families().iter().find(|f| !f.automatic).unwrap();
        assert_eq!(
            automatic_kinds(false, &none, &BTreeSet::from([family.id.clone()])),
            BTreeSet::from([family.kind.clone()])
        );
        assert_eq!(
            automatic_kinds(
                false,
                &none,
                &BTreeSet::from(["proton-mystery".to_string()])
            ),
            none
        );
    }
    #[test]
    fn a_main_family_removed_by_hand_downloads_again() {
        let family = families().iter().find(|f| !f.automatic).unwrap();
        let main = BTreeSet::from([family.id.clone()]);
        assert!(main_missing(&main, &family.kind, &[]));
        assert!(!main_missing(&BTreeSet::new(), &family.kind, &[]));
        assert!(!main_missing(&main, "proton-mystery", &[]));
        let installed: Installed = serde_json::from_value(serde_json::json!({
            "id": "x", "kind": family.kind, "version": "1", "executable": "/x"
        }))
        .unwrap();
        assert!(!main_missing(&main, &family.kind, &[installed]));
    }
    #[test]
    fn an_installed_family_that_is_not_the_default_never_updates() {
        let installed: BTreeSet<String> = families().iter().map(|f| f.kind.clone()).collect();
        assert_eq!(
            automatic_kinds(false, &installed, &BTreeSet::new()),
            BTreeSet::new()
        );
        assert_eq!(
            automatic_kinds(true, &installed, &BTreeSet::new()),
            BTreeSet::new()
        );
    }
    #[test]
    fn checksum_service_failure_keeps_the_complete_download_for_explicit_retry() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("complete.part");
        fs::write(&archive, b"complete download").unwrap();
        assert!(
            discard_invalid_archive::<()>(
                &archive,
                Err(anyhow::anyhow!("checksum host temporarily unavailable"))
            )
            .is_err()
        );
        assert_eq!(fs::read(&archive).unwrap(), b"complete download");
    }
    #[test]
    fn transient_busy_executable_is_retried_only_before_a_helper_exists() {
        let temp = tempfile::tempdir().unwrap();
        let executable = temp.path().join("verify");
        fs::write(&executable, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let mut writer = Some(
            fs::OpenOptions::new()
                .write(true)
                .open(&executable)
                .unwrap(),
        );
        let mut command = Command::new(&executable);
        let mut attempts = 0;
        let mut child = spawn_when_ready(
            || {
                attempts += 1;
                let result = command.spawn();
                if result
                    .as_ref()
                    .err()
                    .is_some_and(|error| error.raw_os_error() == Some(libc::ETXTBSY))
                {
                    drop(writer.take());
                }
                result
            },
            &|| true,
        )
        .unwrap()
        .unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(attempts, 2);
    }
    #[test]
    fn cancellation_during_busy_exec_never_starts_the_waiting_helper() {
        let running = AtomicBool::new(true);
        let mut attempts = 0;
        let result = spawn_when_ready(
            || {
                attempts += 1;
                running.store(false, Ordering::Release);
                Err(std::io::Error::from_raw_os_error(libc::ETXTBSY))
            },
            &|| running.load(Ordering::Acquire),
        )
        .unwrap();
        assert!(result.is_none());
        assert_eq!(attempts, 1);
    }
    fn release(bytes: &[u8], version: &str) -> Release {
        Release {
            kind: "legendary".into(),
            version: version.into(),
            name: "legendary_linux_x64".into(),
            url: format!(
                "https://github.com/legendary-gl/legendary/releases/download/{version}/legendary_linux_x64"
            ),
            size: bytes.len() as u64,
            digest: Some(format!("sha256:{:x}", Sha256::digest(bytes))),
            checksum_url: None,
            published: None,
        }
    }
    fn cache(manager: &RuntimeManager, release: &Release, bytes: &[u8]) {
        let path = manager.archive_path(release);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    fn attached(manager: &RuntimeManager) -> Arc<mygs_downloads::MemoryJobs> {
        let sink = Arc::new(mygs_downloads::MemoryJobs::default());
        manager.attach_jobs(sink.clone());
        sink
    }
    async fn run(
        manager: &RuntimeManager,
        record: &JobRecord,
        stopped: bool,
    ) -> (Result<Outcome, JobError>, Progress) {
        let (progress, reports) = watch::channel(Progress::default());
        let (_stop, stop) = watch::channel(stopped);
        let result = manager.transfer(record, progress, stop).await;
        let last = reports.borrow().clone();
        (result, last)
    }
    #[test]
    fn publishing_a_cached_tool_hashes_the_archive_once() {
        let bytes = vec![b'x'; 4 * 1024 * 1024];
        let temp = tempfile::tempdir().unwrap();
        let manager = RuntimeManager::new(temp.path().join("runtimes"));
        let release = release(&bytes, "v1");
        cache(&manager, &release, &bytes);

        // Read accounting on this worker thread excludes concurrent test activity.
        let read_bytes = || {
            fs::read_to_string("/proc/thread-self/io")
                .unwrap()
                .lines()
                .find_map(|line| line.strip_prefix("rchar: "))
                .unwrap()
                .parse::<usize>()
                .unwrap()
        };
        let before = read_bytes();
        let (_run, stop) = watch::channel(false);
        assert!(manager.perform_transfer(&release, &stop).unwrap());
        let read = read_bytes() - before;
        // Allow one checksum pass and the copy to the staging directory.
        assert!(read < bytes.len() * 2 + 65536, "read {read} bytes");
    }

    #[tokio::test]
    async fn a_verified_cached_archive_publishes_and_the_install_is_one_registry_job() {
        let temp = tempfile::tempdir().unwrap();
        let manager = RuntimeManager::with_config_root(
            temp.path().join("runtimes"),
            temp.path().join("config"),
        );
        let sink = attached(&manager);
        let release = release(b"fixture executable", "v1");
        cache(&manager, &release, b"fixture executable");
        let job = manager.enqueue(release.clone(), RequestKind::User).unwrap();
        assert_eq!(job.state, JobStatus::Queued);
        assert!(
            manager.enqueue(release, RequestKind::User).is_err(),
            "one job per release"
        );
        let record = sink.records(TOOL_STORE).remove(0);
        assert_eq!(record.kind, JobKind::ToolInstall);
        let (result, _) = run(&manager, &record, false).await;
        assert!(matches!(result, Ok(Outcome::Completed(_))), "{result:?}");
        assert_eq!(
            fs::read(manager.installed().unwrap()[0].executable.clone()).unwrap(),
            b"fixture executable"
        );
        // The owner asked for it: kept like a launched tool. The daily update's is not.
        let chosen = manager.installed().unwrap().remove(0).id;
        assert!(manager.used_mark(&chosen).is_some());
        let daily = RuntimeManager::with_config_root(
            temp.path().join("daily"),
            temp.path().join("daily-config"),
        );
        let sink = attached(&daily);
        let release = self::release(b"fixture executable", "v2");
        cache(&daily, &release, b"fixture executable");
        daily.enqueue(release, RequestKind::Automatic).unwrap();
        let record = sink.records(TOOL_STORE).remove(0);
        assert_eq!(record.payload["automatic"], true);
        let (result, _) = run(&daily, &record, false).await;
        assert!(matches!(result, Ok(Outcome::Completed(_))), "{result:?}");
        assert!(!daily.use_marked(&daily.installed().unwrap()[0].id));
    }
    #[test]
    fn enqueue_waits_for_a_storage_cleanup_in_progress() {
        let temp = tempfile::tempdir().unwrap();
        let manager = Arc::new(RuntimeManager::with_config_root(
            temp.path().join("runtimes"),
            temp.path().join("config"),
        ));
        let sink = attached(&manager);
        let cleanup = private_lock(&manager.root.join(".jobs")).unwrap();
        let queued = std::thread::spawn({
            let manager = manager.clone();
            move || manager.enqueue(release(b"fixture", "v1"), RequestKind::User)
        });
        std::thread::sleep(Duration::from_millis(100));
        assert!(sink.records(TOOL_STORE).is_empty());
        drop(cleanup);
        queued.join().unwrap().unwrap();
        assert_eq!(sink.records(TOOL_STORE).len(), 1);
    }
    #[tokio::test]
    async fn a_stopped_job_keeps_its_partial_and_a_cancel_without_data_removes_it() {
        let temp = tempfile::tempdir().unwrap();
        let manager = RuntimeManager::new(temp.path().join("runtimes"));
        let sink = attached(&manager);
        let release = release(b"partial payload", "v2");
        cache(&manager, &release, b"partial");
        manager.enqueue(release.clone(), RequestKind::User).unwrap();
        let mut record = sink.records(TOOL_STORE).remove(0);
        let (result, _) = run(&manager, &record, true).await;
        assert!(matches!(result, Ok(Outcome::Stopped)), "{result:?}");
        assert!(manager.archive_path(&release).exists());
        assert!(manager.installed().unwrap().is_empty());
        record.phase = JobPhase::Cancelled;
        let (result, _) = run(&manager, &record, false).await;
        assert!(matches!(result, Ok(Outcome::Stopped)), "{result:?}");
        assert!(!manager.archive_path(&release).exists());
    }
    #[tokio::test]
    async fn corrupted_partial_needs_the_owner_without_publication() {
        let temp = tempfile::tempdir().unwrap();
        let manager = RuntimeManager::new(temp.path().join("runtimes"));
        let sink = attached(&manager);
        let release = release(b"correct", "v3");
        cache(&manager, &release, b"invalid");
        manager.enqueue(release.clone(), RequestKind::User).unwrap();
        let record = sink.records(TOOL_STORE).remove(0);
        let (result, _) = run(&manager, &record, false).await;
        assert_eq!(result.unwrap_err().category, ErrorCategory::Integrity);
        assert!(manager.installed().unwrap().is_empty());
        assert!(!manager.archive_path(&release).exists());
    }
    #[test]
    fn tool_failures_map_to_job_categories() {
        let cases = [
            (
                anyhow::anyhow!("Tool download failed"),
                ErrorCategory::Temporary,
            ),
            (
                anyhow::anyhow!("Tool helper timed out"),
                ErrorCategory::Temporary,
            ),
            (
                anyhow::Error::new(std::io::Error::from_raw_os_error(libc::ENOSPC)),
                ErrorCategory::Storage,
            ),
            (
                anyhow::Error::new(std::io::Error::from_raw_os_error(libc::EROFS)),
                ErrorCategory::Storage,
            ),
            (
                anyhow::anyhow!("checksum mismatch"),
                ErrorCategory::Integrity,
            ),
            (
                anyhow::anyhow!("UMU runtime dependencies are missing"),
                ErrorCategory::Unsupported,
            ),
            (
                anyhow::anyhow!("Unexpected archive layout"),
                ErrorCategory::Internal,
            ),
        ];
        for (error, category) in cases {
            assert_eq!(job_error(&error).category, category, "{error:#}");
        }
    }
    #[test]
    fn a_download_that_cannot_be_written_asks_for_space_and_other_failures_retry() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("tool.part");
        let downloader = temp.path().join("curl");
        for (code, category) in [(23, ErrorCategory::Storage), (22, ErrorCategory::Temporary)] {
            fs::write(&downloader, format!("#!/bin/sh\nexit {code}\n")).unwrap();
            fs::set_permissions(&downloader, fs::Permissions::from_mode(0o700)).unwrap();
            let release = release(b"tool", "1");
            let error = download_partial_using(&release, &path, &|| true, &downloader, temp.path())
                .unwrap_err();
            assert_eq!(job_error(&error).category, category, "{error:#}");
        }
    }
    #[test]
    fn a_helper_that_ends_at_once_is_not_waited_for_and_a_stuck_one_times_out() {
        let temp = tempfile::tempdir().unwrap();
        let run = |script: &str, timeout| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]);
            let started = std::time::Instant::now();
            let result = run_owned(&mut command, temp.path(), &|| true, timeout);
            (result, started.elapsed())
        };
        // The fastest of ten, so a busy machine does not fail this.
        let fastest = (0..10)
            .map(|_| {
                let (result, took) = run("sleep 0.01", Duration::from_secs(10));
                assert!(result.unwrap());
                took
            })
            .min()
            .unwrap();
        assert!(fastest < Duration::from_millis(90), "{fastest:?}");
        let (result, took) = run("exec sleep 30", Duration::from_millis(150));
        assert_eq!(result.unwrap_err().to_string(), "Tool helper timed out");
        assert!(took >= Duration::from_millis(150));
    }
    #[test]
    fn oversized_partial_is_restarted_from_zero() {
        let temp = tempfile::tempdir().unwrap();
        let downloader = temp.path().join("fixture-downloader");
        fs::write(
            &downloader,
            "#!/bin/sh\nwhile [ \"$1\" != --output ]; do shift; done\ntest ! -s \"$2\" || exit 1\nprintf good > \"$2\"\n",
        )
        .unwrap();
        fs::set_permissions(&downloader, fs::Permissions::from_mode(0o700)).unwrap();
        let release = release(b"good", "v4");
        let path = temp.path().join("package.part");
        fs::write(&path, b"oversized data").unwrap();

        assert!(
            download_partial_using(&release, &path, &|| true, &downloader, temp.path()).unwrap()
        );
        assert_eq!(fs::read(path).unwrap(), b"good");
    }

    #[test]
    fn paused_downloader_exits_and_retains_resumable_partial() {
        let temp = tempfile::tempdir().unwrap();
        let downloader = temp.path().join("fixture-downloader");
        fs::write(&downloader, "#!/usr/bin/python3\nimport sys,time\np=sys.argv[sys.argv.index('--output')+1]\nwith open(p,'ab',buffering=0) as f:\n while f.tell()<20:\n  f.write(b'x');time.sleep(.04)\n").unwrap();
        fs::set_permissions(&downloader, fs::Permissions::from_mode(0o700)).unwrap();
        let release = release(&[b'x'; 20], "v4");
        let path = temp.path().join("package.part");
        let start = std::time::Instant::now();
        assert!(
            !download_partial_using(
                &release,
                &path,
                &|| start.elapsed() < Duration::from_millis(200),
                &downloader,
                temp.path()
            )
            .unwrap()
        );
        let partial = fs::metadata(&path).unwrap().len();
        assert!(partial > 0 && partial < 20);
        assert!(
            download_partial_using(&release, &path, &|| true, &downloader, temp.path()).unwrap()
        );
        assert_eq!(fs::read(path).unwrap(), vec![b'x'; 20]);
    }
    #[test]
    fn storage_cleanup_retains_failed_payloads_and_removes_only_reviewed_unused_data() {
        let temp = tempfile::tempdir().unwrap();
        let manager = RuntimeManager::with_config_root(
            temp.path().join("runtimes"),
            temp.path().join("config"),
        );
        let release = release(b"retryable payload", "fixture-cache");
        cache(&manager, &release, b"retryable payload");
        let sink = attached(&manager);
        manager.enqueue(release.clone(), RequestKind::User).unwrap();
        sink.records_mut()[0].phase = JobPhase::Failed;
        let item = manager
            .storage_inventory()
            .unwrap()
            .into_iter()
            .find(|item| item.kind == "download-cache")
            .unwrap();
        assert!(!item.can_remove);
        assert!(manager.remove_storage(&item.id).is_err());
        assert!(manager.archive_path(&release).exists());
        sink.records_mut()[0].phase = JobPhase::Cancelled;
        let save = temp.path().join("newer-save");
        fs::write(&save, b"owner progress").unwrap();
        manager.remove_storage(&item.id).unwrap();
        assert!(!manager.archive_path(&release).exists());
        assert_eq!(fs::read(save).unwrap(), b"owner progress");
        let retired = manager.root.join(".removing-fixture");
        fs::create_dir(&retired).unwrap();
        fs::write(retired.join("payload"), b"old").unwrap();
        let item = manager
            .storage_inventory()
            .unwrap()
            .into_iter()
            .find(|item| item.kind == "removal-leftovers")
            .unwrap();
        assert!(item.can_remove);
        manager.remove_storage(&item.id).unwrap();
        assert!(!retired.exists());
    }
}
