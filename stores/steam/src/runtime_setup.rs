//! Durable provider for the shared downloads scheduler. Only explicit setup
//! creates work; initialization reattaches previously authorized unfinished work.
use super::{
    EXIT_BUSY, EXIT_NATIVE_STALE, RuntimeConfig, package_available, provision, require_payload,
    response,
};
use anyhow::{Context, Result, ensure};
use mygs_downloads::{JobKey, JobState, JobStatus, RequestKind, Scheduler};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::os::unix::process::ExitStatusExt;
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{Mutex as AsyncMutex, watch},
    task::JoinHandle,
};

const SOURCE: &str = "steam-support";
/// How long a native repair waits after finding the core or a setup holding the lock.
const REPAIR_RETRY: Duration = Duration::from_secs(30);
static SERVICES: OnceLock<Mutex<BTreeMap<PathBuf, Arc<Service>>>> = OnceLock::new();

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Job {
    id: String,
    root: PathBuf,
    home: PathBuf,
    state: String,
    phase: String,
    progress: Option<f64>,
    message: String,
}
impl Job {
    fn key(&self) -> JobKey {
        JobKey::new(SOURCE, &self.id)
    }
    fn terminal(&self) -> bool {
        matches!(self.state.as_str(), "completed" | "failed" | "cancelled")
    }
}

struct Service {
    config: RuntimeConfig,
    record: PathBuf,
    scheduler: Arc<Scheduler>,
    job: Mutex<Option<Job>>,
    initialized: AsyncMutex<bool>,
    actions: AsyncMutex<()>,
    worker: Mutex<Option<JoinHandle<()>>>,
    verification: AsyncMutex<Option<Verification>>,
    /// The automatic native-tools repair ran in this host process.
    native_repaired: AtomicBool,
    stopping: watch::Sender<bool>,
    _owner: mygs_library::exclusive_lock::ExclusiveLock,
}

#[derive(PartialEq)]
struct Stamp {
    path: PathBuf,
    metadata: Option<(u64, u64, u64, u32, u32, i64, i64)>,
    link: Option<PathBuf>,
}
impl Stamp {
    fn read(path: PathBuf) -> Self {
        let metadata = fs::symlink_metadata(&path).ok().map(|metadata| {
            // Every core run writes its own files into the core's folders, which moves a
            // folder's time. The check looks at a folder's kind, owner and mode only, and
            // every verified file in it has a stamp of its own.
            let (len, mtime, nsec) = if metadata.is_dir() {
                (0, 0, 0)
            } else {
                (metadata.len(), metadata.mtime(), metadata.mtime_nsec())
            };
            (
                metadata.dev(),
                metadata.ino(),
                len,
                metadata.mode(),
                metadata.uid(),
                mtime,
                nsec,
            )
        });
        let link = fs::read_link(&path).ok();
        Self {
            path,
            metadata,
            link,
        }
    }
    fn unchanged(&self) -> bool {
        *self == Self::read(self.path.clone())
    }
}

struct Verification {
    ready: bool,
    last_verified_at: Option<u64>,
    files: Vec<Stamp>,
    /// Native tools are stale and their repair waits for the runtime lock.
    repair_after: Option<Instant>,
}

fn verification_files(config: &RuntimeConfig) -> Vec<Stamp> {
    let bundle = config.binary.parent().unwrap();
    let mut files = vec![
        config.binary.clone(),
        config.root.clone(),
        config.home.clone(),
        config.root.join(".mygs-steam-runtime.json"),
        config.root.join(".mygs-steam-native.json"),
        config.home.join(".mygs-steam-home.json"),
        config.home.join(".steam"),
        bundle.join("SHA256SUMS.json"),
    ];
    for name in ["root", "steam", "sdk32", "sdk64"] {
        files.push(config.home.join(".steam").join(name));
    }
    for name in [
        "steamserviced",
        "libmygs-steam-bootstrap64.so",
        "libmygs-steam-bootstrap32.so",
        "sdk64/steamclient.so",
    ] {
        files.push(config.root.join("native").join(name));
    }
    // Hashes are checked on first use and after metadata changes. Polling only
    // stats the exact verified inventories, rather than rereading hundreds of MB.
    for (manifest, base, field) in [
        (bundle.join("SHA256SUMS.json"), bundle, None),
        (
            config.root.join(".mygs-steam-runtime.json"),
            config.root.as_path(),
            Some("files"),
        ),
    ] {
        if fs::symlink_metadata(&manifest)
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= 8 * 1024 * 1024)
            && let Ok(bytes) = fs::read(&manifest)
            && let Ok(value) = serde_json::from_slice::<Value>(&bytes)
        {
            let inventory = field.map_or(&value, |field| &value[field]);
            if let Some(inventory) = inventory.as_object() {
                for name in inventory.keys().take(20_000) {
                    if !Path::new(name).is_absolute()
                        && Path::new(name)
                            .components()
                            .all(|part| matches!(part, std::path::Component::Normal(_)))
                    {
                        files.push(base.join(name));
                    }
                }
            }
            if field.is_some()
                && let Some(links) = value["symlinks"].as_object()
            {
                for name in links.keys().take(20_000) {
                    if !Path::new(name).is_absolute()
                        && Path::new(name)
                            .components()
                            .all(|part| matches!(part, std::path::Component::Normal(_)))
                    {
                        files.push(base.join(name));
                    }
                }
            }
        }
    }
    files.sort();
    files.dedup();
    files.into_iter().map(Stamp::read).collect()
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn private_directory(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute(),
        "Steam setup configuration must be absolute"
    );
    for ancestor in path.ancestors() {
        ensure!(
            !ancestor.is_symlink(),
            "Steam setup configuration must not contain symbolic links"
        );
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & 0o077 == 0,
        "Steam setup configuration must be private and owned by this user"
    );
    Ok(())
}

fn read_record(path: &Path) -> Result<Option<Job>> {
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & 0o077 == 0
            && metadata.len() <= 64 * 1024,
        "Steam setup state must be a private regular file"
    );
    let mut bytes = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take(64 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    let job: Job = serde_json::from_slice(&bytes).context("Steam setup state is invalid")?;
    ensure!(
        job.id.starts_with("steam-core-")
            && job.id.len() <= 80
            && job
                .id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && job.root.is_absolute()
            && job.home.is_absolute()
            && matches!(
                job.state.as_str(),
                "queued" | "running" | "paused" | "completed" | "failed" | "cancelled"
            ),
        "Steam setup state is invalid"
    );
    Ok(Some(job))
}

impl Service {
    fn new(config: RuntimeConfig, root: PathBuf) -> Result<Arc<Self>> {
        private_directory(&root)?;
        let owner = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(root.join("runtime-setup-owner.lock"))?;
        ensure!(
            owner.metadata()?.is_file() && owner.metadata()?.uid() == unsafe { libc::geteuid() },
            "Invalid Steam setup owner lock"
        );
        let owner = mygs_library::exclusive_lock::ExclusiveLock::try_new(owner)
            .ok()
            .context("Steam setup is managed by another MyGS instance")?;
        let record = root.join("runtime-setup.json");
        let job = read_record(&record)?;
        let scheduler = Scheduler::for_root(
            root.parent()
                .context("Steam configuration parent unavailable")?
                .to_path_buf(),
        )?;
        let (stopping, _) = watch::channel(false);
        Ok(Arc::new(Self {
            config,
            record,
            scheduler,
            job: Mutex::new(job),
            initialized: AsyncMutex::new(false),
            actions: AsyncMutex::new(()),
            worker: Mutex::new(None),
            verification: AsyncMutex::new(None),
            native_repaired: AtomicBool::new(false),
            stopping,
            _owner: owner,
        }))
    }

    fn current(&self) -> Option<Job> {
        self.job.lock().unwrap().clone()
    }

    fn observed_job(&self) -> Option<Job> {
        let mut job = self.current()?;
        if !job.terminal()
            && let Some(state) = self.scheduler.snapshots().into_iter().find(|state| {
                state.key == job.key()
                    && matches!(
                        state.state,
                        JobStatus::Failed | JobStatus::Cancelled | JobStatus::Completed
                    )
            })
        {
            job.state = state_name(state.state).into();
            job.phase = job.state.clone();
            job.message = terminal_message(state.state).into();
        }
        Some(job)
    }

    async fn ready(&self, force: bool) -> Result<bool> {
        let mut cached = self.verification.lock().await;
        let unchanged = cached
            .as_ref()
            .is_some_and(|cached| cached.files.iter().all(Stamp::unchanged));
        let retry = cached.as_ref().and_then(|cached| cached.repair_after);
        if !force && unchanged && retry.is_none_or(|at| Instant::now() < at) {
            return Ok(cached.as_ref().unwrap().ready);
        }
        // A repair that waited for the lock retries without hashing the core again.
        let mut code = if !force && unchanged && retry.is_some() {
            Some(EXIT_NATIVE_STALE)
        } else {
            provision(&self.config, "--check").await?
        };
        let mut repair_after = None;
        // The core is installed and only its native tools are from another MyGS
        // build: copy this build's tools, once per process, never downloading.
        if code == Some(EXIT_NATIVE_STALE) && !self.native_repaired.load(Ordering::Relaxed) {
            match provision(&self.config, "--native-only").await {
                Ok(Some(EXIT_BUSY)) => repair_after = Some(Instant::now() + REPAIR_RETRY),
                result => {
                    self.native_repaired.store(true, Ordering::Relaxed);
                    if matches!(result, Ok(Some(0))) {
                        mygs_library::log::line(
                            "steam-runtime",
                            "repaired native helper for this MyGS build",
                        );
                        code = provision(&self.config, "--check").await?;
                    } else {
                        mygs_library::log::line(
                            "steam-runtime",
                            &format!("native helper repair failed: {result:?}"),
                        );
                    }
                }
            }
        }
        let ready = code == Some(0);
        let last_verified_at = if ready {
            Some(timestamp())
        } else {
            cached.as_ref().and_then(|cached| cached.last_verified_at)
        };
        *cached = Some(Verification {
            ready,
            last_verified_at,
            files: verification_files(&self.config),
            repair_after,
        });
        Ok(ready)
    }

    /// The once-per-process native-tools repair, for host start and before a core starts.
    /// Never with no core (setup downloads) or while a setup job is unfinished.
    async fn repair_native(&self) {
        if !self.native_repaired.load(Ordering::Relaxed)
            && package_available(&self.config)
            && require_payload(&self.config).is_ok()
            && !self.current().is_some_and(|job| !job.terminal())
        {
            let _ = self.ready(false).await;
        }
    }

    async fn record_verified(&self) {
        *self.verification.lock().await = Some(Verification {
            ready: true,
            last_verified_at: Some(timestamp()),
            files: verification_files(&self.config),
            repair_after: None,
        });
    }

    fn save(&self, job: Job) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(self.record.parent().unwrap())?;
        serde_json::to_writer(&mut file, &job)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(&self.record).map_err(|error| error.error)?;
        File::open(self.record.parent().unwrap())?.sync_all()?;
        *self.job.lock().unwrap() = Some(job);
        Ok(())
    }

    fn update(
        &self,
        id: &str,
        state: &str,
        phase: &str,
        progress: Option<f64>,
        message: &str,
    ) -> Result<()> {
        let mut job = self.current().context("Steam setup job unavailable")?;
        ensure!(job.id == id, "Steam setup job changed");
        if state == "failed" && job.state != "failed" {
            mygs_library::log::line(
                "download",
                &format!(
                    "job={} store=steam app=runtime progress={} raw_error={} message={message}",
                    mygs_library::log::short_id(id),
                    progress.or(job.progress).unwrap_or(0.),
                    message
                ),
            );
        }
        job.state = state.into();
        job.phase = phase.into();
        job.progress = progress;
        job.message = message.into();
        self.save(job)
    }

    async fn initialize(self: &Arc<Self>) -> Result<()> {
        let mut initialized = self.initialized.lock().await;
        if *initialized {
            return Ok(());
        }
        if let Some(mut job) = self.current() {
            let queue = self
                .scheduler
                .snapshots()
                .into_iter()
                .find(|state| state.key == job.key());
            if !job.terminal() && (job.root != self.config.root || job.home != self.config.home) {
                self.update(
                    &job.id,
                    "failed",
                    "failed",
                    None,
                    "Steam runtime paths changed. Retry setup",
                )?;
                if queue.is_some() {
                    self.scheduler.finish(&job.key(), false)?;
                }
            } else if !job.terminal() {
                if let Some(state) = queue.filter(|state| {
                    matches!(
                        state.state,
                        JobStatus::Failed | JobStatus::Cancelled | JobStatus::Completed
                    )
                }) {
                    job.state = state_name(state.state).into();
                    job.phase = job.state.clone();
                    job.message = terminal_message(state.state).into();
                    self.save(job)?;
                } else {
                    self.spawn(job)?;
                }
            } else if queue.is_some_and(|state| {
                !matches!(
                    state.state,
                    JobStatus::Failed | JobStatus::Cancelled | JobStatus::Completed
                )
            }) {
                self.scheduler
                    .finish(&job.key(), job.state == "completed")?;
            }
        }
        *initialized = true;
        Ok(())
    }

    fn spawn(self: &Arc<Self>, job: Job) -> Result<()> {
        let admission = self.scheduler.register(job.key(), RequestKind::User)?;
        let service = self.clone();
        let worker = tokio::spawn(async move {
            if service.execute(job.clone(), admission).await.is_err() {
                let _ = service.update(
                    &job.id,
                    "failed",
                    "failed",
                    None,
                    "Steam setup failed. Check the connection, then retry setup",
                );
                let _ = service.scheduler.finish(&job.key(), false);
            }
        });
        *self.worker.lock().unwrap() = Some(worker);
        Ok(())
    }

    async fn snapshot(&self) -> Value {
        let job = self.observed_job();
        let available = package_available(&self.config);
        let pending = job.as_ref().is_some_and(|job| !job.terminal());
        let mut result = if !available {
            response(
                "unavailable",
                false,
                "Reinstall MyGS to restore Steam support",
            )
        } else if pending {
            response(
                "setting_up",
                true,
                "Steam support setup is in the downloads queue",
            )
        } else {
            match self.ready(false).await {
                Ok(true) => response("ready", true, "Steam support is ready"),
                Ok(false) => response(
                    "setup_required",
                    true,
                    "Set up Steam support to play through MyGS",
                ),
                Err(_) => {
                    let mut unavailable = response(
                        "unavailable",
                        true,
                        "Steam support could not be verified. Check Python and retry",
                    );
                    unavailable["errorCode"] = json!("runtime_verification_failed");
                    unavailable
                }
            }
        };
        result["lastVerifiedAt"] = json!(
            self.verification
                .lock()
                .await
                .as_ref()
                .and_then(|cached| cached.last_verified_at)
        );
        result["job"] = job.map(|job| {
            let state = self.scheduler.snapshots().into_iter().find(|state| state.key == job.key());
            let (active, reasons) = state.map_or((false, Vec::new()), |state| (state.active, state.pause_reasons));
            json!({"id":job.id,"source":SOURCE,"name":"Steam support","state":job.state,"phase":job.phase,
                "progress":job.progress,"message":job.message,"active":active,"pauseReasons":reasons})
        }).unwrap_or(Value::Null);
        result
    }

    async fn enqueue(self: &Arc<Self>) -> Result<Value> {
        let _action = self.actions.lock().await;
        self.initialize().await?;
        ensure!(!*self.stopping.borrow(), "MyGS is shutting down");
        ensure!(
            package_available(&self.config),
            "Reinstall MyGS to restore Steam support"
        );
        if let Some(observed) = self.observed_job().filter(|job| job.terminal())
            && self.current().is_some_and(|job| !job.terminal())
        {
            self.save(observed)?;
        }
        if self.current().is_some_and(|job| !job.terminal()) || self.ready(false).await? {
            return Ok(self.snapshot().await);
        }
        let job = Job {
            id: format!(
                "steam-core-{}",
                SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
            ),
            root: self.config.root.clone(),
            home: self.config.home.clone(),
            state: "queued".into(),
            phase: "queued".into(),
            progress: None,
            message: "Waiting for a download slot".into(),
        };
        self.save(job.clone())?;
        if let Err(error) = self.spawn(job.clone()) {
            self.update(
                &job.id,
                "failed",
                "failed",
                None,
                "Steam setup could not join the downloads queue",
            )?;
            return Err(error);
        }
        Ok(self.snapshot().await)
    }

    async fn control(self: &Arc<Self>, action: &str) -> Result<Value> {
        let _action = self.actions.lock().await;
        self.initialize().await?;
        let job = self.current().context("No Steam setup job is available")?;
        ensure!(!job.terminal(), "Retry Steam setup to start a new download");
        let key = job.key();
        match action {
            "pause" => self.scheduler.pause(&key)?,
            "resume" => self.scheduler.resume(&key)?,
            "cancel" => self.scheduler.cancel(&key)?,
            _ => anyhow::bail!("Unknown Steam setup action"),
        }
        if action != "resume" {
            let mut admission = self.scheduler.subscribe(&key)?;
            // Publication is a short atomic finish. Its active grant is retained
            // until the owned child exits; never claim a pause before that ACK.
            loop {
                let recorded = self.current().context("Steam setup job unavailable")?;
                if !admission.borrow().active
                    && (recorded.terminal() || (action == "pause" && recorded.state == "paused"))
                {
                    break;
                }
                if (!admission.borrow().active && admission.borrow().state == JobStatus::Failed)
                    || self
                        .worker
                        .lock()
                        .unwrap()
                        .as_ref()
                        .is_some_and(JoinHandle::is_finished)
                {
                    anyhow::bail!(
                        "Steam setup stopped, but its status could not be saved. Check available storage and retry"
                    );
                }
                tokio::select! {
                    changed = admission.changed() => { changed.context("Steam setup acknowledgement is unavailable")?; },
                    _ = tokio::time::sleep(Duration::from_millis(10)) => {},
                }
            }
        }
        Ok(self.snapshot().await)
    }

    async fn execute(
        self: &Arc<Self>,
        job: Job,
        mut admission: watch::Receiver<JobState>,
    ) -> Result<()> {
        let key = job.key();
        let mut stopping = self.stopping.subscribe();
        loop {
            if *stopping.borrow() {
                self.scheduler.detach(&key)?;
                return Ok(());
            }
            let state = admission.borrow().clone();
            if state.state == JobStatus::Cancelled {
                self.update(
                    &job.id,
                    "cancelled",
                    "cancelled",
                    None,
                    "Cancelled; verified partials were retained",
                )?;
                self.scheduler.finish(&key, false)?;
                return Ok(());
            }
            if !state.should_run() {
                let message = if state.pause_reasons.iter().any(|reason| reason == "gaming") {
                    "Paused while a game is running"
                } else if state.manual_paused {
                    "Paused"
                } else {
                    "Waiting for a download slot"
                };
                self.update(
                    &job.id,
                    state_name(state.state),
                    "waiting",
                    self.current().and_then(|job| job.progress),
                    message,
                )?;
                if state.active
                    && let Err(error) = self.scheduler.acknowledge_stopped(&key)
                {
                    if admission.borrow().should_run() {
                        continue;
                    }
                    return Err(error);
                }
                tokio::select! { _ = admission.changed() => {}, _ = stopping.changed() => {} }
                continue;
            }
            self.update(
                &job.id,
                "running",
                "checking",
                None,
                "Checking Steam support",
            )?;
            match self
                .run_child(&job.id, &mut admission, &mut stopping)
                .await?
            {
                Outcome::Complete => {
                    self.record_verified().await;
                    if admission.borrow().state == JobStatus::Cancelled {
                        self.update(
                            &job.id,
                            "cancelled",
                            "complete",
                            Some(100.),
                            "Installation finished before cancellation",
                        )?;
                    } else {
                        self.update(
                            &job.id,
                            "completed",
                            "complete",
                            Some(100.),
                            "Steam support is ready",
                        )?;
                    }
                    self.scheduler.finish(&key, true)?;
                    return Ok(());
                }
                Outcome::Stopped => {
                    if *stopping.borrow() {
                        self.scheduler.detach(&key)?;
                        return Ok(());
                    }
                }
            }
        }
    }

    async fn run_child(
        &self,
        id: &str,
        admission: &mut watch::Receiver<JobState>,
        stopping: &mut watch::Receiver<bool>,
    ) -> Result<Outcome> {
        let bundle = self
            .config
            .binary
            .parent()
            .context("Steam runtime package unavailable")?;
        let cache = self
            .config
            .root
            .parent()
            .context("Steam runtime directory unavailable")?
            .join("runtime-downloads");
        let mut command = Command::new("python3");
        command
            .arg(bundle.join("package_steam_runtime.py"))
            .arg("--root")
            .arg(&self.config.root)
            .arg("--home")
            .arg(&self.config.home)
            .arg("--bundle")
            .arg(bundle)
            .arg("--cache")
            .arg(cache)
            .arg("--controlled")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        unsafe {
            command.pre_exec(|| {
                libc::umask(0o077);
                Ok(())
            });
        }
        let mut child = command
            .spawn()
            .context("Steam setup requires Python 3.10 or newer")?;
        if let Some(stderr) = child.stderr.take() {
            let context = format!("setup job={}", mygs_library::log::short_id(id));
            tokio::spawn(async move {
                mygs_library::log::capture(
                    stderr,
                    "steam-runtime",
                    &context,
                    mygs_library::log::CaptureLimits::short_lived(),
                )
                .await;
            });
        }
        let mut input = child
            .stdin
            .take()
            .context("Steam setup input unavailable")?;
        let mut output = BufReader::new(
            child
                .stdout
                .take()
                .context("Steam setup output unavailable")?,
        )
        .lines();
        let mut publishing = false;
        let mut stop_sent = false;
        let mut output_open = true;
        let mut timeout_expired = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
        let mut stop_deadline = deadline;
        let result = async {
          loop {
            if (!admission.borrow().should_run() || *stopping.borrow() || timeout_expired) && !publishing && !stop_sent {
                if let Some(pid) = child.id() { unsafe { libc::kill(pid as i32, libc::SIGTERM); } }
                stop_sent = true;
                stop_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            }
            tokio::select! {
                result = child.wait() => {
                    let result = result?;
                    if result.success() { return Ok(Outcome::Complete); }
                    if stop_sent && !timeout_expired && (result.code() == Some(75)
                        || matches!(result.signal(), Some(libc::SIGTERM | libc::SIGKILL))) {
                        return Ok(Outcome::Stopped);
                    }
                    anyhow::bail!("Steam setup could not finish");
                }
                line = output.next_line(), if output_open => {
                    let Some(line) = line? else { output_open = false; continue; };
                    ensure!(line.len() <= 4096, "Invalid Steam setup progress");
                    let event: Value = serde_json::from_str(&line).context("Invalid Steam setup progress")?;
                    match event["phase"].as_str() {
                        Some("publication_ready") => {
                            if !stop_sent && admission.borrow().should_run() && !*stopping.borrow() {
                                // From this point only verified, staged files are
                                // renamed. No further download is allowed.
                                publishing = true;
                                self.update(id, "running", "publishing", None, "Finishing Steam support installation")?;
                                input.write_all(b"commit\n").await?;
                                input.flush().await?;
                            }
                        }
                        Some("downloading") => {
                            let progress = event["downloaded"].as_u64().zip(event["total"].as_u64())
                                .filter(|(done, total)| *total > 0 && done <= total)
                                .map(|(done, total)| done as f64 * 100. / total as f64);
                            self.update(id, "running", "downloading", progress, "Downloading Steam support")?;
                        }
                        Some("extracting") => { self.update(id, "running", "extracting", None, "Verifying and unpacking Steam support")?; }
                        Some("publishing" | "complete") => {},
                        _ => anyhow::bail!("Invalid Steam setup phase"),
                    }
                }
                _ = admission.changed() => {},
                _ = stopping.changed() => {},
                _ = tokio::time::sleep_until(deadline), if !timeout_expired => { timeout_expired = true; },
                _ = tokio::time::sleep_until(stop_deadline), if stop_sent => {
                    child.kill().await?;
                    if timeout_expired { anyhow::bail!("Steam setup timed out"); }
                    return Ok(Outcome::Stopped);
                }
            }
          }
        }.await;
        // An error must not hand its slot to another provider while this child
        // still owns a connection or installation lock.
        if result.is_err() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        result
    }

    async fn shutdown(&self) {
        self.stopping.send_replace(true);
        let worker = self.worker.lock().unwrap().take();
        if let Some(worker) = worker {
            let _ = worker.await;
        }
    }
}

enum Outcome {
    Complete,
    Stopped,
}

fn state_name(state: JobStatus) -> &'static str {
    match state {
        JobStatus::Queued => "queued",
        JobStatus::Running => "running",
        JobStatus::Paused => "paused",
        JobStatus::Cancelled => "cancelled",
        JobStatus::Completed => "completed",
        JobStatus::Failed => "failed",
    }
}

fn terminal_message(state: JobStatus) -> &'static str {
    match state {
        JobStatus::Completed => "Steam support is ready",
        JobStatus::Cancelled => "Cancelled; verified partials were retained",
        _ => "Steam setup failed. Retry setup to continue",
    }
}

fn service() -> Result<Arc<Service>> {
    service_at(crate::default_root()?)
}

fn service_at(root: PathBuf) -> Result<Arc<Service>> {
    let registry = SERVICES.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut registry = registry.lock().unwrap();
    if let Some(service) = registry.get(&root) {
        return Ok(service.clone());
    }
    let service = Service::new(RuntimeConfig::from_env()?, root.clone())?;
    registry.insert(root, service.clone());
    Ok(service)
}

pub async fn status(recover: bool) -> Value {
    match service() {
        Ok(service) if !recover || service.initialize().await.is_ok() => service.snapshot().await,
        _ => response(
            "unavailable",
            false,
            "Steam setup state is unavailable. Close other MyGS instances and retry",
        ),
    }
}
pub async fn setup() -> Result<Value> {
    service()?.enqueue().await
}
pub async fn initialize() -> Result<()> {
    service()?.initialize().await
}
pub async fn repair_native(root: PathBuf) {
    if let Ok(service) = service_at(root) {
        service.repair_native().await;
    }
}
pub async fn control(action: &str) -> Result<Value> {
    service()?.control(action).await
}
pub async fn shutdown() {
    let services = SERVICES
        .get()
        .map(|registry| {
            registry
                .lock()
                .unwrap()
                .values()
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for service in services {
        service.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn fixture(mode: &str) -> (tempfile::TempDir, Arc<Service>) {
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("bundle");
        fs::create_dir(&bundle).unwrap();
        fs::write(bundle.join("mode"), mode).unwrap();
        fs::write(bundle.join("mygs-steam-runtime"), "fixture").unwrap();
        fs::set_permissions(
            bundle.join("mygs-steam-runtime"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        for name in ["valve-runtime.json", "SHA256SUMS.json"] {
            fs::write(bundle.join(name), "{}").unwrap();
        }
        fs::write(
            bundle.join("package_steam_runtime.py"),
            r#"import json,os,pathlib,signal,sys,time
base=pathlib.Path(__file__).parent
if '--check' in sys.argv:
    checks=int((base/'checks').read_text()) if (base/'checks').exists() else 0
    (base/'checks').write_text(str(checks+1))
    sys.exit(0 if (base/'ready').exists() else 3 if (base/'stale').exists() else 1)
if '--native-only' in sys.argv:
    repairs=int((base/'repairs').read_text()) if (base/'repairs').exists() else 0
    (base/'repairs').write_text(str(repairs+1))
    if (base/'mode').read_text()=='busy': sys.exit(4)
    (base/'stale').unlink()
    (base/'ready').write_text('native tools refreshed')
    sys.exit(0)
count=int((base/'starts').read_text()) if (base/'starts').exists() else 0
(base/'starts').write_text(str(count+1))
(base/'pid').write_text(str(os.getpid()))
def stop(sig,frame):
    (base/'stopping').write_text('requested')
    time.sleep(0.2)
    (base/'ack').write_text('stopped')
    sys.exit(1 if (base/'mode').read_text()=='fail-stop' else 75)
signal.signal(signal.SIGTERM,stop)
mode=(base/'mode').read_text()
print(json.dumps({'phase':'downloading','downloaded':8 if mode=='wait' else 4,'total':8}),flush=True)
if mode=='fail': sys.exit(1)
if mode in ('wait','fail-stop'):
    while True: time.sleep(0.01)
print(json.dumps({'phase':'publication_ready'}),flush=True)
if input()!='commit': sys.exit(75)
signal.signal(signal.SIGTERM,signal.SIG_IGN)
print(json.dumps({'phase':'publishing'}),flush=True)
time.sleep(0.3)
(base/'ready').write_text('verified fixture')
print(json.dumps({'phase':'complete'}),flush=True)
"#,
        )
        .unwrap();
        let config = RuntimeConfig {
            binary: bundle.join("mygs-steam-runtime"),
            root: directory.path().join("data/runtime"),
            home: directory.path().join("data/home"),
        };
        let service = Service::new(config, directory.path().join("config/mygs/steam")).unwrap();
        (directory, service)
    }

    async fn wait_for(mut ready: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !ready() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("fixture condition timed out");
    }

    fn key(service: &Service) -> JobKey {
        service.current().unwrap().key()
    }
    fn active(service: &Service) -> bool {
        service
            .scheduler
            .snapshots()
            .into_iter()
            .find(|state| state.key == key(service))
            .unwrap()
            .active
    }

    #[test]
    fn verification_process_error_is_not_a_request_to_download_again() {
        const CHILD: &str = "MYGS_TEST_CORE_VERIFICATION_ERROR";
        if std::env::var_os(CHILD).is_none() {
            let result=std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact","standalone::package::queue::tests::verification_process_error_is_not_a_request_to_download_again","--nocapture"]).env(CHILD,"1").env("PATH","/mygs-no-python").output().unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let (_directory, service) = fixture("complete");
                assert_eq!(service.snapshot().await["state"], "unavailable");
                assert!(service.enqueue().await.is_err());
                assert!(service.current().is_none());
            });
    }
    #[tokio::test]
    async fn gaming_holds_setup_and_manual_pause_waits_for_child_exit() {
        let (directory, service) = fixture("wait");
        assert_eq!(service.scheduler.settings().max_parallel, 3);
        service.scheduler.set_gaming(true).unwrap();
        let queued = service.enqueue().await.unwrap();
        assert_eq!(queued["state"], "setting_up");
        wait_for(|| service.current().unwrap().state == "paused").await;
        assert!(!directory.path().join("bundle/starts").exists());
        service.scheduler.set_gaming(false).unwrap();
        wait_for(|| service.current().unwrap().phase == "downloading").await;
        let pause = {
            let service = service.clone();
            tokio::spawn(async move { service.control("pause").await.unwrap() })
        };
        wait_for(|| directory.path().join("bundle/stopping").exists()).await;
        assert!(
            active(&service),
            "slot released before owned child acknowledged stop"
        );
        assert!(!directory.path().join("bundle/ack").exists());
        let paused = pause.await.unwrap();
        assert_eq!(paused["job"]["state"], "paused");
        assert_eq!(paused["job"]["active"], false);
        assert!(directory.path().join("bundle/ack").exists());
        service.shutdown().await;
    }

    #[tokio::test]
    async fn another_store_receives_the_slot_only_after_runtime_stop_ack() {
        let (directory, service) = fixture("wait");
        service
            .scheduler
            .save_settings(mygs_downloads::Settings {
                max_parallel: 1,
                ..Default::default()
            })
            .unwrap();
        service.enqueue().await.unwrap();
        wait_for(|| service.current().unwrap().phase == "downloading").await;
        assert_eq!(service.current().unwrap().progress, Some(100.));
        let other = JobKey::new("epic", "fixture-download");
        let grant = service
            .scheduler
            .register(other.clone(), RequestKind::User)
            .unwrap();
        wait_for(|| directory.path().join("bundle/stopping").exists()).await;
        assert!(active(&service));
        assert!(!grant.borrow().active);
        wait_for(|| grant.borrow().should_run()).await;
        assert!(directory.path().join("bundle/ack").exists());
        service.control("cancel").await.unwrap();
        service.scheduler.finish(&other, true).unwrap();
        service.shutdown().await;
    }

    #[tokio::test]
    async fn restart_preserves_manual_pause_until_explicit_resume() {
        let (directory, service) = fixture("wait");
        service.enqueue().await.unwrap();
        wait_for(|| service.current().unwrap().phase == "downloading").await;
        service.control("pause").await.unwrap();
        let config = service.config.clone();
        let root = service.record.parent().unwrap().to_path_buf();
        let id = service.current().unwrap().id;
        service.shutdown().await;
        drop(service);
        let resumed = Service::new(config, root).unwrap();
        resumed.initialize().await.unwrap();
        wait_for(|| resumed.current().unwrap().state == "paused").await;
        assert_eq!(resumed.current().unwrap().id, id);
        assert_eq!(
            fs::read_to_string(directory.path().join("bundle/starts")).unwrap(),
            "1"
        );
        fs::write(directory.path().join("bundle/mode"), "complete").unwrap();
        resumed.control("resume").await.unwrap();
        wait_for(|| resumed.current().unwrap().state == "completed").await;
        assert_eq!(
            fs::read_to_string(directory.path().join("bundle/starts")).unwrap(),
            "2"
        );
        resumed.shutdown().await;
    }

    #[tokio::test]
    async fn terminal_failure_never_restarts_without_an_explicit_retry() {
        let (directory, service) = fixture("fail");
        service.enqueue().await.unwrap();
        wait_for(|| service.current().unwrap().state == "failed").await;
        let config = service.config.clone();
        let root = service.record.parent().unwrap().to_path_buf();
        let old_id = service.current().unwrap().id;
        service.shutdown().await;
        drop(service);
        let resumed = Service::new(config, root).unwrap();
        resumed.initialize().await.unwrap();
        assert_eq!(resumed.snapshot().await["job"]["state"], "failed");
        assert_eq!(
            fs::read_to_string(directory.path().join("bundle/starts")).unwrap(),
            "1"
        );
        assert!(resumed.control("resume").await.is_err());
        fs::write(directory.path().join("bundle/mode"), "complete").unwrap();
        resumed.enqueue().await.unwrap();
        wait_for(|| resumed.current().unwrap().state == "completed").await;
        assert_ne!(resumed.current().unwrap().id, old_id);
        resumed.shutdown().await;
    }

    #[tokio::test]
    async fn publication_finishes_before_pause_returns_and_ready_setup_does_not_restart() {
        let (directory, service) = fixture("complete");
        service.enqueue().await.unwrap();
        wait_for(|| service.current().unwrap().phase == "publishing").await;
        let pause = {
            let service = service.clone();
            tokio::spawn(async move { service.control("pause").await.unwrap() })
        };
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(active(&service));
        assert!(!directory.path().join("bundle/stopping").exists());
        let completed = pause.await.unwrap();
        assert_eq!(completed["state"], "ready");
        assert_eq!(completed["job"]["state"], "completed");
        assert_eq!(service.enqueue().await.unwrap()["state"], "ready");
        assert_eq!(
            fs::read_to_string(directory.path().join("bundle/starts")).unwrap(),
            "1"
        );
        service.shutdown().await;
    }

    #[tokio::test]
    async fn cancellation_waits_for_exit_and_duplicate_owner_is_refused() {
        let (directory, service) = fixture("wait");
        assert!(
            Service::new(
                service.config.clone(),
                service.record.parent().unwrap().to_path_buf()
            )
            .is_err()
        );
        service.enqueue().await.unwrap();
        wait_for(|| service.current().unwrap().phase == "downloading").await;
        let result = service.control("cancel").await.unwrap();
        assert_eq!(result["job"]["state"], "cancelled");
        assert_eq!(result["job"]["active"], false);
        assert!(directory.path().join("bundle/ack").exists());
        service.initialize().await.unwrap();
        assert_eq!(
            fs::read_to_string(directory.path().join("bundle/starts")).unwrap(),
            "1"
        );
        service.shutdown().await;
    }

    #[tokio::test]
    async fn status_reuses_verified_inventory_until_file_metadata_changes() {
        let (directory, service) = fixture("complete");
        let bundle = directory.path().join("bundle");
        fs::write(bundle.join("ready"), "ready").unwrap();
        fs::write(bundle.join("dependency.dll"), "verified fixture").unwrap();
        fs::write(
            bundle.join("SHA256SUMS.json"),
            r#"{"dependency.dll":"fixture hash"}"#,
        )
        .unwrap();
        assert_eq!(service.snapshot().await["state"], "ready");
        assert!(service.snapshot().await["lastVerifiedAt"].is_u64());
        assert_eq!(service.snapshot().await["state"], "ready");
        assert_eq!(fs::read_to_string(bundle.join("checks")).unwrap(), "1");
        fs::write(bundle.join("dependency.dll"), "modified fixture").unwrap();
        assert_eq!(service.snapshot().await["state"], "ready");
        assert_eq!(fs::read_to_string(bundle.join("checks")).unwrap(), "2");
        service.shutdown().await;
    }

    /// Every core run writes its own files beside the verified ones. That proves nothing about
    /// those, and hashing them all again held each cold launch up.
    #[tokio::test]
    async fn a_core_run_does_not_make_the_next_start_verify_every_file_again() {
        let (directory, service) = fixture("complete");
        let bundle = directory.path().join("bundle");
        fs::write(bundle.join("ready"), "ready").unwrap();
        fs::create_dir_all(service.config.root.join("native")).unwrap();
        fs::create_dir_all(service.config.home.join(".steam")).unwrap();
        fs::write(service.config.root.join("verified.so"), "as installed").unwrap();
        fs::write(
            service.config.root.join(".mygs-steam-runtime.json"),
            r#"{"files":{"verified.so":"fixture hash"}}"#,
        )
        .unwrap();
        let checks = || fs::read_to_string(bundle.join("checks")).unwrap();
        assert!(service.ready(false).await.unwrap());
        for folder in [
            service.config.root.clone(),
            service.config.home.clone(),
            service.config.home.join(".steam"),
        ] {
            tokio::time::sleep(Duration::from_millis(20)).await;
            fs::write(folder.join("local.vdf"), "written by the core").unwrap();
            assert!(service.ready(false).await.unwrap());
            assert_eq!(checks(), "1", "{}", folder.display());
        }
        // A verified file that changed, and a folder others may read, are still looked at.
        fs::write(service.config.root.join("verified.so"), "changed").unwrap();
        service.ready(false).await.unwrap();
        assert_eq!(checks(), "2");
        fs::set_permissions(&service.config.root, fs::Permissions::from_mode(0o711)).unwrap();
        service.ready(false).await.unwrap();
        assert_eq!(checks(), "3");
        service.shutdown().await;
    }

    #[tokio::test]
    async fn stale_native_tools_are_repaired_once_without_setup() {
        let (directory, service) = fixture("complete");
        let bundle = directory.path().join("bundle");
        fs::write(
            bundle.join("stale"),
            "core installed, native tools from another build",
        )
        .unwrap();
        assert_eq!(service.snapshot().await["state"], "ready");
        assert_eq!(fs::read_to_string(bundle.join("repairs")).unwrap(), "1");
        assert_eq!(fs::read_to_string(bundle.join("checks")).unwrap(), "2");
        // A later mismatch in the same process is left for the owner.
        fs::remove_file(bundle.join("ready")).unwrap();
        fs::write(bundle.join("stale"), "stale again").unwrap();
        assert!(!service.ready(true).await.unwrap());
        assert_eq!(service.snapshot().await["state"], "setup_required");
        assert_eq!(fs::read_to_string(bundle.join("repairs")).unwrap(), "1");
        assert!(service.current().is_none() && !bundle.join("starts").exists());
        service.shutdown().await;
    }

    #[tokio::test]
    async fn busy_repair_waits_and_is_not_spent() {
        let (directory, service) = fixture("busy");
        let bundle = directory.path().join("bundle");
        fs::write(bundle.join("stale"), "core running").unwrap();
        assert_eq!(service.snapshot().await["state"], "setup_required");
        assert_eq!(service.snapshot().await["state"], "setup_required");
        assert_eq!(fs::read_to_string(bundle.join("repairs")).unwrap(), "1");
        assert_eq!(fs::read_to_string(bundle.join("checks")).unwrap(), "1");
        assert!(!service.native_repaired.load(Ordering::Relaxed));
        // The core stopped: the retry after the wait repairs without hashing again.
        fs::write(bundle.join("mode"), "complete").unwrap();
        service
            .verification
            .lock()
            .await
            .as_mut()
            .unwrap()
            .repair_after = Some(Instant::now());
        assert_eq!(service.snapshot().await["state"], "ready");
        assert_eq!(fs::read_to_string(bundle.join("repairs")).unwrap(), "2");
        assert_eq!(fs::read_to_string(bundle.join("checks")).unwrap(), "2");
        service.shutdown().await;
    }

    #[tokio::test]
    async fn a_core_start_repairs_stale_native_tools_first() {
        let (directory, service) = fixture("complete");
        let bundle = directory.path().join("bundle");
        for file in [
            "linux64/steamclient.so",
            "linux32/steamclient.so",
            "ubuntu12_32/steamservice.so",
            "ubuntu12_32/steam-runtime/run.sh",
            "native/steamserviced",
            "native/libmygs-steam-bootstrap64.so",
            "native/libmygs-steam-bootstrap32.so",
            "native/sdk64/steamclient.so",
            "package/steam_client_ubuntu12.manifest",
        ] {
            let path = service.config.root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "payload fixture").unwrap();
        }
        fs::write(bundle.join("stale"), "tools from the previous MyGS build").unwrap();
        service.repair_native().await;
        assert_eq!(fs::read_to_string(bundle.join("repairs")).unwrap(), "1");
        service.repair_native().await;
        assert_eq!(fs::read_to_string(bundle.join("checks")).unwrap(), "2");
        assert_eq!(service.snapshot().await["state"], "ready");
        assert!(service.current().is_none() && !bundle.join("starts").exists());
        service.shutdown().await;
    }

    #[tokio::test]
    async fn a_missing_core_is_never_set_up_automatically() {
        let (directory, service) = fixture("complete");
        let bundle = directory.path().join("bundle");
        assert_eq!(service.snapshot().await["state"], "setup_required");
        service.initialize().await.unwrap();
        assert_eq!(service.snapshot().await["state"], "setup_required");
        service.repair_native().await;
        assert!(!bundle.join("repairs").exists() && !bundle.join("starts").exists());
        assert!(service.current().is_none());
        service.shutdown().await;
    }

    #[tokio::test]
    async fn a_status_write_failure_does_not_leave_pause_waiting_forever() {
        let (directory, service) = fixture("wait");
        service.enqueue().await.unwrap();
        wait_for(|| service.current().unwrap().phase == "downloading").await;
        let root = service.record.parent().unwrap();
        let moved = root.with_file_name("temporarily-unavailable");
        fs::rename(root, &moved).unwrap();
        let error = tokio::time::timeout(Duration::from_secs(3), service.control("pause"))
            .await
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("could not be saved"));
        assert!(!active(&service));
        assert_eq!(service.snapshot().await["job"]["state"], "failed");
        fs::rename(moved, root).unwrap();
        fs::write(directory.path().join("bundle/mode"), "complete").unwrap();
        service.enqueue().await.unwrap();
        wait_for(|| service.current().unwrap().state == "completed").await;
        service.shutdown().await;
    }

    #[tokio::test]
    async fn genuine_failure_racing_a_pause_is_terminal_and_never_auto_retries() {
        let (directory, service) = fixture("fail-stop");
        service.enqueue().await.unwrap();
        wait_for(|| service.current().unwrap().phase == "downloading").await;
        assert_eq!(
            service.control("pause").await.unwrap()["job"]["state"],
            "failed"
        );
        service.scheduler.set_gaming(false).unwrap();
        service.initialize().await.unwrap();
        assert!(service.control("resume").await.is_err());
        assert_eq!(
            fs::read_to_string(directory.path().join("bundle/starts")).unwrap(),
            "1"
        );
        service.shutdown().await;
    }

    #[test]
    fn verification_lists_the_shim() {
        let config = RuntimeConfig {
            binary: "/bundle/mygs-steam-runtime".into(),
            root: "/data/runtime".into(),
            home: "/data/home".into(),
        };
        let files: Vec<_> = verification_files(&config)
            .into_iter()
            .map(|stamp| stamp.path)
            .collect();
        assert!(files.contains(&config.root.join("native/sdk64/steamclient.so")));
        assert!(files.contains(&config.home.join(".steam/sdk64")));
    }
}
