use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, DirBuilder, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};
use tokio::sync::watch;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct JobKey {
    pub source: String,
    pub id: String,
}
impl JobKey {
    pub fn new(source: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            id: id.into(),
        }
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestKind {
    #[default]
    User,
    Automatic,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Paused,
    Cancelled,
    Completed,
    Failed,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobState {
    pub key: JobKey,
    pub state: JobStatus,
    pub kind: RequestKind,
    pub manual_paused: bool,
    pub pause_reasons: Vec<String>,
    pub active: bool,
}
impl JobState {
    pub fn should_run(&self) -> bool {
        self.state == JobStatus::Running
    }
}
/// Shared host job record. The registry lives in the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    Download,
    Update,
    ToolInstall,
    CloudUpload,
    Import,
    Move,
    Verify,
    Repair,
    Uninstall,
    /// An emulator release install, update or change of version (`extensions.install_release`).
    #[serde(rename = "extension-install")]
    ExtensionInstall,
    /// A job an extension planned (`job.plan`). JSON `"extension"`.
    Extension,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum JobPhase {
    Queued,
    Running,
    PausedByUser,
    PausedWhilePlaying,
    WaitingRetry {
        at: u64,
        reason: String,
    },
    NeedsOwner {
        category: ErrorCategory,
        fix: String,
    },
    Completed,
    Failed,
    Cancelled,
}
impl JobPhase {
    pub fn finished(&self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}
/// The state word of the store download lists and tool jobs that predate the registry. A job that needs the owner shows as paused, so the old
/// screens offer Resume.
pub fn legacy_state(phase: &JobPhase) -> &'static str {
    match phase {
        JobPhase::Queued => "queued",
        JobPhase::Running | JobPhase::WaitingRetry { .. } => "running",
        JobPhase::PausedByUser | JobPhase::PausedWhilePlaying | JobPhase::NeedsOwner { .. } => {
            "paused"
        }
        JobPhase::Completed => "completed",
        JobPhase::Failed => "failed",
        JobPhase::Cancelled => "cancelled",
    }
}
/// Owned by the store contract; re-exported so job records keep their type.
pub use mygs_store_contract::ErrorCategory;
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Progress {
    pub done: Option<u64>,
    pub total: Option<u64>,
    pub fraction: Option<f64>,
    pub bytes_per_second: Option<u64>,
    pub eta_seconds: Option<u64>,
    /// `mygs_store_contract::steps`: what the job does while it moves no data.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobCategory {
    Downloads,
    Game,
    Background,
}

/// The typed stage (design 7.2): which plan step runs, with its word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobStage {
    pub index: u32,
    pub count: u32,
    pub word: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Same fields and JSON as `mygs_extension::protocol::JobAdmission` / `JobNotify` (two copies:
/// mygs-extension cannot depend on mygs-downloads without a cycle through mygs-store-contract).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobAdmission {
    #[serde(default)]
    pub blocks_launch: bool,
    #[serde(default)]
    pub pauses_while_playing: bool,
    #[serde(default)]
    pub runs_while_playing: bool,
    #[serde(default)]
    pub counts_against_downloads: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobNotify {
    pub completed: bool,
    pub failed: bool,
}

impl Default for JobNotify {
    fn default() -> Self {
        Self {
            completed: true,
            failed: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtensionJob {
    /// The button item id that started it.
    pub item: String,
    pub label: String,
    pub steps: Vec<String>,
    pub admission: JobAdmission,
    pub notify: JobNotify,
    pub changes_software: bool,
    pub resumable: bool,
    pub cleanup: bool,
    /// The `/mygs/v1` id of the game (64 hex), when the job has a game. Clients match covers by
    /// it, because an extension game's `source` in `/mygs/v1/library` may be a platform word.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: String,
    pub kind: JobKind,
    pub store: String,
    pub game_id: Option<String>,
    pub title: Option<String>,
    pub cover: Option<String>,
    pub created: u64,
    pub updated: u64,
    pub order: u64,
    pub phase: JobPhase,
    pub status: String,
    pub progress: Progress,
    pub last_error: Option<ErrorCategory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_code: Option<String>,
    /// The input an extension job refused (a `Conflict` with code `input-invalid`). Older journals have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_input: Option<String>,
    pub history: Vec<(u64, String)>,
    pub payload: serde_json::Value,
    /// Kind `Extension`: the plan step that runs (milestone 3). Older journals have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<JobStage>,
    /// Kind `Extension`: what the plan said (milestone 3). Older journals have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension: Option<ExtensionJob>,
    /// One of `mygs_store_contract::steps` while the job is queued, moves no data yet or waits
    /// to retry; cleared once bytes move. Clients show it beside a spinner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
}
impl JobRecord {
    pub fn category(&self) -> JobCategory {
        match self.kind {
            JobKind::CloudUpload => JobCategory::Background,
            JobKind::Extension => {
                if self
                    .extension
                    .as_ref()
                    .is_some_and(|job| job.admission.counts_against_downloads)
                {
                    JobCategory::Downloads
                } else if self.game_id.is_some() {
                    JobCategory::Game
                } else {
                    JobCategory::Background
                }
            }
            _ => JobCategory::Downloads,
        }
    }
}
/// A typed worker failure. `message` is plain owner-facing text (the fix for
/// account, storage and integrity); `cause` is for the log only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobError {
    pub category: ErrorCategory,
    /// The input an extension job refused (a `Conflict` with code `input-invalid`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub message: String,
    #[serde(skip)]
    pub cause: String,
    /// A temporary failure's own wait in seconds before the next try; `None` lets the
    /// registry back off by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<u32>,
}
impl std::fmt::Display for JobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for JobError {}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Completed(serde_json::Value),
    Stopped,
}
impl From<mygs_store_contract::JobAction> for JobKind {
    fn from(action: mygs_store_contract::JobAction) -> Self {
        use mygs_store_contract::JobAction as A;
        match action {
            A::Download => Self::Download,
            A::Update => Self::Update,
            A::Verify => Self::Verify,
            A::Repair => Self::Repair,
            A::Move => Self::Move,
            A::Uninstall => Self::Uninstall,
            A::Import => Self::Import,
        }
    }
}
impl TryFrom<JobKind> for mygs_store_contract::JobAction {
    type Error = JobKind;
    fn try_from(kind: JobKind) -> std::result::Result<Self, JobKind> {
        Ok(match kind {
            JobKind::Download => Self::Download,
            JobKind::Update => Self::Update,
            JobKind::Verify => Self::Verify,
            JobKind::Repair => Self::Repair,
            JobKind::Move => Self::Move,
            JobKind::Uninstall => Self::Uninstall,
            JobKind::Import => Self::Import,
            JobKind::ToolInstall
            | JobKind::CloudUpload
            | JobKind::ExtensionInstall
            | JobKind::Extension => return Err(kind),
        })
    }
}
impl From<mygs_store_contract::StoreError> for JobError {
    fn from(error: mygs_store_contract::StoreError) -> Self {
        let cause = if error.detail.is_empty() {
            error.code.clone()
        } else {
            format!("{}: {}", error.code, error.detail)
        };
        Self {
            category: error.category,
            input: None,
            code: Some(error.code),
            message: error.message,
            cause,
            retry_after: error.retry_after,
        }
    }
}
impl From<mygs_store_contract::JobProgress> for Progress {
    fn from(p: mygs_store_contract::JobProgress) -> Self {
        Self {
            done: p.done,
            total: p.total,
            fraction: p.fraction,
            bytes_per_second: p.bytes_per_second,
            eta_seconds: p.eta_seconds,
            step: p.step,
        }
    }
}
impl From<Progress> for mygs_store_contract::JobProgress {
    fn from(p: Progress) -> Self {
        Self {
            done: p.done,
            total: p.total,
            fraction: p.fraction,
            bytes_per_second: p.bytes_per_second,
            eta_seconds: p.eta_seconds,
            step: p.step,
        }
    }
}
impl From<mygs_store_contract::JobOutcome> for Outcome {
    fn from(outcome: mygs_store_contract::JobOutcome) -> Self {
        match outcome {
            mygs_store_contract::JobOutcome::Completed(value) => Self::Completed(value),
            mygs_store_contract::JobOutcome::Stopped => Self::Stopped,
        }
    }
}
/// The store worker's view of a job record; `None` for jobs that are not store install jobs.
pub fn store_job_input(record: &JobRecord) -> Option<mygs_store_contract::JobInput> {
    Some(mygs_store_contract::JobInput {
        id: record.id.clone(),
        game: record.game_id.clone()?,
        action: record.kind.try_into().ok()?,
        payload: record.payload.clone(),
        progress: record.progress.clone().into(),
        cancelled: record.phase == JobPhase::Cancelled,
        keep_data: record
            .payload
            .get("keep_data")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
    })
}
/// The host job registry as a store service sees it: services submit their
/// downloads, updates and tool installs here and keep no job store of their own.
pub trait JobSink: Send + Sync {
    fn submit(
        &self,
        kind: JobKind,
        store: &str,
        game_id: Option<String>,
        title: Option<String>,
        cover: Option<String>,
        payload: serde_json::Value,
    ) -> Result<JobRecord>;
    /// Every record of `store`, in queue order.
    fn records(&self, store: &str) -> Vec<JobRecord>;
    /// Queues a paused or waiting job again.
    fn resume(&self, id: &str) -> Result<()>;
}
/// A `JobSink` that only keeps submitted records in memory, for store tests without a host.
/// It runs nothing; tests drive the worker and set phases through `records_mut`.
#[derive(Default)]
pub struct MemoryJobs(Mutex<Vec<JobRecord>>);
impl MemoryJobs {
    pub fn records_mut(&self) -> std::sync::MutexGuard<'_, Vec<JobRecord>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}
impl JobSink for MemoryJobs {
    fn submit(
        &self,
        kind: JobKind,
        store: &str,
        game_id: Option<String>,
        title: Option<String>,
        cover: Option<String>,
        payload: serde_json::Value,
    ) -> Result<JobRecord> {
        let mut records = self.records_mut();
        let record = JobRecord {
            id: format!("{store}-job-{}", records.len()),
            kind,
            store: store.into(),
            game_id,
            title,
            cover,
            created: 1,
            updated: 1,
            order: records.len() as u64 + 1,
            phase: JobPhase::Queued,
            status: "Queued".into(),
            progress: Progress::default(),
            last_error: None,
            last_error_code: None,
            last_error_input: None,
            history: vec![],
            payload,
            stage: None,
            extension: None,
            step: None,
        };
        records.push(record.clone());
        Ok(record)
    }
    fn records(&self, store: &str) -> Vec<JobRecord> {
        let mut records = self.records_mut().clone();
        records.retain(|r| r.store == store);
        records
    }
    fn resume(&self, id: &str) -> Result<()> {
        let mut records = self.records_mut();
        let record = records
            .iter_mut()
            .find(|r| r.id == id)
            .context("Job was not found")?;
        if !record.phase.finished() {
            record.phase = JobPhase::Queued;
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub max_parallel: usize,
    pub pause_while_gaming: bool,
    pub automatic_updates: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            max_parallel: 3,
            pause_while_gaming: true,
            automatic_updates: false,
        }
    }
}
/// One scheduler per host configuration root, shared by all store adapters.
/// A revoked grant keeps its slot until the provider acknowledges helper exit.
/// Providers must not call `finish` until all workers have exited and metadata
/// publication has completed. A paused helper must checkpoint and exit, rather
/// than retaining locks while suspended.
pub struct Scheduler {
    path: PathBuf,
    inner: Mutex<Inner>,
}
static SCHEDULERS: OnceLock<Mutex<BTreeMap<PathBuf, Weak<Scheduler>>>> = OnceLock::new();
const TERMINAL_HISTORY_LIMIT: usize = 256;

const fn downloads_state_version() -> u32 {
    1
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    key: JobKey,
    kind: RequestKind,
    manual: bool,
    terminal: Option<JobStatus>,
    #[serde(default)]
    terminal_order: Option<u64>,
    submitted: u64,
    started: u64,
    auto_order: Option<u64>,
    pending: Option<u64>,
    #[serde(skip)]
    attached: bool,
    #[serde(skip)]
    active: bool,
    #[serde(skip)]
    selected: bool,
}
#[derive(Clone, Serialize, Deserialize)]
struct Inner {
    // The original files had this layout without a version field.
    #[serde(default = "downloads_state_version")]
    version: u32,
    settings: Settings,
    entries: Vec<Entry>,
    sequence: u64,
    /// The state file is known to hold these contents: not before the first write, nor after
    /// a failed one, which may still have replaced the file.
    #[serde(skip)]
    saved: bool,
    #[serde(skip)]
    gaming: bool,
    #[serde(skip)]
    watches: BTreeMap<JobKey, watch::Sender<JobState>>,
}
impl Inner {
    fn prune_history(&mut self) {
        let mut settled = self
            .entries
            .iter()
            .filter(|e| e.terminal.is_some() && !e.active && !e.selected)
            .map(|e| (e.terminal_order.unwrap_or(e.submitted), e.key.clone()))
            .collect::<Vec<_>>();
        if settled.len() <= TERMINAL_HISTORY_LIMIT {
            return;
        }
        settled.sort_unstable();
        let remove = settled
            .iter()
            .take(settled.len() - TERMINAL_HISTORY_LIMIT)
            .map(|(_, key)| key.clone())
            .collect::<BTreeSet<_>>();
        self.entries.retain(|e| !remove.contains(&e.key));
        self.watches.retain(|key, _| !remove.contains(key));
    }
    fn next(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }
    fn index(&self, key: &JobKey) -> Result<usize> {
        self.entries
            .iter()
            .position(|e| &e.key == key)
            .context("Download was not found")
    }
    /// Automatic work waits while gaming whatever "Pause while gaming" says.
    fn gaming_holds(&self, e: &Entry) -> bool {
        self.gaming && (self.settings.pause_while_gaming || e.kind == RequestKind::Automatic)
    }
    fn held(&self, e: &Entry) -> bool {
        e.manual
            || self.gaming_holds(e)
            || (e.kind == RequestKind::Automatic && !self.settings.automatic_updates)
    }
    fn snapshot(&self, e: &Entry) -> JobState {
        let mut reasons = Vec::new();
        if e.manual {
            reasons.push("manual".into());
        }
        if self.gaming_holds(e) {
            reasons.push("gaming".into());
        }
        if e.kind == RequestKind::Automatic && !self.settings.automatic_updates {
            reasons.push("automatic_updates_disabled".into());
        }
        if e.auto_order.is_some() {
            reasons.push("capacity".into());
        }
        let state = e.terminal.unwrap_or({
            if e.selected {
                JobStatus::Running
            } else if !reasons.is_empty() {
                JobStatus::Paused
            } else {
                JobStatus::Queued
            }
        });
        JobState {
            key: e.key.clone(),
            kind: e.kind,
            state,
            manual_paused: e.manual,
            pause_reasons: reasons,
            active: e.active,
        }
    }
    fn revoke(&mut self, i: usize) {
        let order = self.next();
        let e = &mut self.entries[i];
        e.selected = false;
        if !e.manual && e.terminal.is_none() && e.auto_order.is_none() {
            e.auto_order = Some(order);
        }
    }
    fn preempt_for_user(&mut self, request: &JobKey) {
        if self.gaming && self.settings.pause_while_gaming {
            return;
        }
        if self
            .entries
            .iter()
            .filter(|e| {
                &e.key != request
                    && e.terminal.is_none()
                    && (e.selected || (e.attached && e.pending.is_some() && !self.held(e)))
            })
            .count()
            >= self.settings.max_parallel
            && let Some(i) = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.selected)
                .min_by_key(|(_, e)| e.started)
                .map(|(i, _)| i)
        {
            self.revoke(i);
        }
    }
    fn reconcile(&mut self) {
        for i in 0..self.entries.len() {
            if self.entries[i].selected
                && (self.entries[i].terminal.is_some() || self.held(&self.entries[i]))
            {
                self.revoke(i);
            }
        }
        while self.entries.iter().filter(|e| e.selected).count() > self.settings.max_parallel {
            let i = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.selected)
                .min_by_key(|(_, e)| e.started)
                .map(|(i, _)| i)
                .unwrap();
            self.revoke(i);
        }
        while self.entries.iter().filter(|e| e.active).count() < self.settings.max_parallel {
            let candidate = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| {
                    e.attached && !e.active && !e.selected && e.terminal.is_none() && !self.held(e)
                })
                .min_by_key(|(_, e)| {
                    if let Some(order) = e.pending {
                        (0, order)
                    } else if let Some(order) = e.auto_order {
                        (1, order)
                    } else if e.kind == RequestKind::User {
                        (2, e.submitted)
                    } else {
                        (3, e.submitted)
                    }
                })
                .map(|(i, _)| i);
            let Some(i) = candidate else {
                break;
            };
            let order = self.next();
            let e = &mut self.entries[i];
            e.selected = true;
            e.active = true;
            e.started = order;
            e.auto_order = None;
            e.pending = None;
        }
    }
}

impl Scheduler {
    pub fn for_root(root: PathBuf) -> Result<Arc<Self>> {
        ensure!(
            root.is_absolute(),
            "Downloads configuration directory must be absolute"
        );
        private_dir(&root)?;
        let root = fs::canonicalize(root)?;
        let registry = SCHEDULERS.get_or_init(|| Mutex::new(BTreeMap::new()));
        let mut registry = registry.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(queue) = registry.get(&root).and_then(Weak::upgrade) {
            return Ok(queue);
        }
        let directory = root.join("downloads");
        private_dir(&directory)?;
        let path = directory.join("state.json");
        let mut inner = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
        {
            Ok(file) => {
                ensure!(
                    file.metadata()?.is_file() && file.metadata()?.len() <= 4 * 1024 * 1024,
                    "Invalid downloads state file"
                );
                let mut bytes = Vec::new();
                file.take(4 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
                let mut inner = serde_json::from_slice::<Inner>(&bytes)
                    .context("Downloads state contains invalid JSON")?;
                // A file of an older layout is written again at the next change.
                inner.saved = serde_json::to_vec(&inner)? == bytes;
                inner
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Inner {
                version: downloads_state_version(),
                settings: Settings::default(),
                entries: vec![],
                sequence: 0,
                saved: false,
                gaming: false,
                watches: BTreeMap::new(),
            },
            Err(e) => return Err(e.into()),
        };
        ensure!(
            inner.version == downloads_state_version(),
            "Unsupported downloads state version"
        );
        validate_settings(&inner.settings)?;
        ensure!(inner.entries.len() <= 4096, "Downloads queue is too large");
        for e in &inner.entries {
            let (tx, _) = watch::channel(inner.snapshot(e));
            inner.watches.insert(e.key.clone(), tx);
        }
        let queue = Arc::new(Self {
            path,
            inner: Mutex::new(inner),
        });
        registry.insert(root, Arc::downgrade(&queue));
        Ok(queue)
    }
    fn change<T>(&self, update: impl FnOnce(&mut Inner) -> Result<T>) -> Result<T> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let previous = inner.clone();
        let result = match update(&mut inner) {
            Ok(value) => value,
            Err(e) => {
                *inner = previous;
                return Err(e);
            }
        };
        inner.reconcile();
        if let Err(e) = persist(&self.path, &inner, &previous) {
            *inner = previous;
            inner.saved = false;
            return Err(e);
        }
        inner.saved = true;
        for e in &inner.entries {
            if let Some(tx) = inner.watches.get(&e.key) {
                let snapshot = inner.snapshot(e);
                tx.send_if_modified(|current| {
                    if *current == snapshot {
                        false
                    } else {
                        *current = snapshot;
                        true
                    }
                });
            }
        }
        Ok(result)
    }
    /// Attach provider execution to durable intent. Reattaching after restart
    /// preserves manual pauses; automatic jobs never preempt other work.
    pub fn register(&self, key: JobKey, kind: RequestKind) -> Result<watch::Receiver<JobState>> {
        ensure!(
            !key.source.is_empty()
                && key.source.len() <= 64
                && !key.id.is_empty()
                && key.id.len() <= 512,
            "Invalid download identity"
        );
        self.change(|inner| {
            if let Ok(i) = inner.index(&key) {
                ensure!(
                    inner.entries[i].terminal.is_none(),
                    "This download has already ended"
                );
                let entry = &mut inner.entries[i];
                let resumed = !entry.attached && !entry.manual && entry.pending.is_some();
                entry.attached = true;
                if resumed {
                    inner.preempt_for_user(&key);
                }
            } else {
                inner.prune_history();
                ensure!(inner.entries.len() < 4096, "Downloads queue is full");
                let order = inner.next();
                if kind == RequestKind::User {
                    inner.preempt_for_user(&key);
                }
                inner.entries.push(Entry {
                    key: key.clone(),
                    kind,
                    manual: false,
                    terminal: None,
                    terminal_order: None,
                    submitted: order,
                    started: 0,
                    auto_order: None,
                    pending: (kind == RequestKind::User).then_some(order),
                    attached: true,
                    active: false,
                    selected: false,
                });
                let (tx, _) = watch::channel(inner.snapshot(inner.entries.last().unwrap()));
                inner.watches.insert(key.clone(), tx);
            }
            Ok(())
        })?;
        self.subscribe(&key)
    }
    pub fn subscribe(&self, key: &JobKey) -> Result<watch::Receiver<JobState>> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .watches
            .get(key)
            .map(watch::Sender::subscribe)
            .context("Download was not found")
    }
    pub fn settings(&self) -> Settings {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .settings
            .clone()
    }
    pub fn save_settings(&self, settings: Settings) -> Result<Settings> {
        validate_settings(&settings)?;
        self.change(|inner| {
            inner.settings = settings.clone();
            Ok(settings)
        })
    }
    /// Supply whether any owned local or streamed game is active. The caller
    /// combines sessions; ending one of several sessions must keep this true.
    pub fn set_gaming(&self, gaming: bool) -> Result<()> {
        self.change(|inner| {
            inner.gaming = gaming;
            Ok(())
        })
    }
    pub fn pause(&self, key: &JobKey) -> Result<()> {
        self.change(|inner| {
            let i = inner.index(key)?;
            ensure!(
                inner.entries[i].terminal.is_none(),
                "This download has already ended"
            );
            inner.entries[i].manual = true;
            Ok(())
        })
    }
    pub fn resume(&self, key: &JobKey) -> Result<()> {
        self.change(|inner| {
            let i = inner.index(key)?;
            ensure!(
                inner.entries[i].terminal.is_none(),
                "Retry this download from its store"
            );
            inner.entries[i].manual = false;
            inner.entries[i].kind = RequestKind::User;
            if inner.entries[i].selected {
                return Ok(());
            }
            let order = inner.next();
            inner.entries[i].pending = Some(order);
            if inner.entries[i].attached {
                inner.preempt_for_user(key);
            }
            Ok(())
        })
    }
    pub fn cancel(&self, key: &JobKey) -> Result<()> {
        self.change(|inner| {
            let i = inner.index(key)?;
            let order = inner.next();
            inner.entries[i].terminal = Some(JobStatus::Cancelled);
            inner.entries[i].terminal_order = Some(order);
            Ok(())
        })
    }
    pub fn finish(&self, key: &JobKey, success: bool) -> Result<()> {
        self.change(|inner| {
            let i = inner.index(key)?;
            if inner.entries[i].terminal != Some(JobStatus::Cancelled) {
                let order = inner.next();
                inner.entries[i].terminal = Some(if success {
                    JobStatus::Completed
                } else {
                    JobStatus::Failed
                });
                inner.entries[i].terminal_order = Some(order);
            }
            inner.entries[i].selected = false;
            inner.entries[i].active = false;
            inner.entries[i].attached = false;
            Ok(())
        })
    }
    pub fn acknowledge_stopped(&self, key: &JobKey) -> Result<()> {
        self.change(|inner| {
            let i = inner.index(key)?;
            ensure!(
                !inner.entries[i].selected,
                "Cannot release an active download grant"
            );
            inner.entries[i].active = false;
            Ok(())
        })
    }
    /// Detach a stopped provider during host shutdown, preserving queue intent.
    pub fn detach(&self, key: &JobKey) -> Result<()> {
        self.change(|inner| {
            let i = inner.index(key)?;
            inner.entries[i].selected = false;
            inner.entries[i].active = false;
            inner.entries[i].attached = false;
            Ok(())
        })
    }
    pub fn snapshots(&self) -> Vec<JobState> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.entries.iter().map(|e| inner.snapshot(e)).collect()
    }
}
fn validate_settings(settings: &Settings) -> Result<()> {
    ensure!(
        (1..=32).contains(&settings.max_parallel),
        "Parallel downloads must be between 1 and 32"
    );
    Ok(())
}
fn private_dir(path: &Path) -> Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "Downloads configuration directory must not be a symbolic link"
    );
    ensure!(
        std::os::unix::fs::MetadataExt::uid(&metadata) == unsafe { libc::geteuid() },
        "Downloads configuration directory has a different owner"
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}
fn persist(path: &Path, inner: &Inner, previous: &Inner) -> Result<()> {
    let bytes = serde_json::to_vec(inner)?;
    if previous.saved && bytes == serde_json::to_vec(previous)? {
        return Ok(());
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        fs::File::open(path.parent().unwrap())?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
