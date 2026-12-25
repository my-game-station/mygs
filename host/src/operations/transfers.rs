//! Host job registry: one durable record per job, written
//! before its worker starts; supervised workers; retries; events.
use super::jobs;
use anyhow::{Context, Result, ensure};
use mygs_downloads::{
    ErrorCategory, ExtensionJob, JobError, JobKind, JobPhase, JobRecord, JobStage, Outcome,
    Progress, Settings,
};
use mygs_store_contract::{InstallPlan, StoreError, codes, steps};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Notify, broadcast, watch};

pub const FINISHED_LIMIT: usize = 200;
pub const HISTORY_LIMIT: usize = 32;
pub const STALL_SECONDS: u64 = 30 * 60;
const RATE_LIMIT_SECONDS: u64 = 300;
/// How often a running job writes progress that only counts bytes.
const PROGRESS_SAVE: Duration = Duration::from_secs(2);
/// The longest wait a store's own retry-after may ask for.
const RETRY_AFTER_LIMIT: u64 = 3600;
const CAPACITY_WAIT: &str = "Waiting for a free slot";
const PAYLOAD_LIMIT: usize = 16 * 1024;
const EXTENSION_RECORD_LIMIT: u64 = 2 * 1024 * 1024;

pub enum Prepare {
    Ready(Box<dyn Send>),
    Defer,
    /// A continuation replaced the plan. Release the old slot and admit the new flags.
    Requeue,
    Failed(JobError),
}
pub type PrepareFuture = Pin<Box<dyn Future<Output = Prepare> + Send>>;
pub type WorkFuture = Pin<Box<dyn Future<Output = Result<Outcome, JobError>> + Send>>;
/// Supplied per (store, kind). A worker resumes from `record.progress`, returns
/// `Outcome::Stopped` once `stop` turns true, and reports typed errors whose
/// `cause` is already redacted (it is logged, never stored). After a cancel
/// without keeping data it is started once more with phase `Cancelled` and
/// `payload.keep_data == false` to remove partial data.
pub trait Worker: Send + Sync {
    fn prepare(&self, _record: &JobRecord) -> PrepareFuture {
        Box::pin(async { Prepare::Ready(Box::new(())) })
    }

    fn start(
        &self,
        record: &JobRecord,
        progress: watch::Sender<Progress>,
        stop: watch::Receiver<bool>,
    ) -> WorkFuture;

    /// False for a worker whose stopped run leaves nothing to resume, so every cancel
    /// runs its Cancelled pass (a progress move clears its moving marker there).
    fn keeps_partial_data(&self) -> bool {
        true
    }
}
pub trait Clock: Send + Sync {
    /// Seconds since the Unix epoch.
    fn now(&self) -> u64;
    fn sleep(&self, wait: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>>;
    /// A value in [-0.25, 0.25].
    fn jitter(&self) -> f64;
}
pub struct SystemClock;
impl Clock for SystemClock {
    fn now(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }
    fn sleep(&self, wait: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(tokio::time::sleep(wait))
    }
    fn jitter(&self) -> f64 {
        (uuid::Uuid::new_v4().as_u128() % 10_001) as f64 / 20_000.0 - 0.25
    }
}
#[derive(Debug, Clone)]
pub enum JobEvent {
    Changed(JobRecord),
    /// An extension job explicitly removed through Clear or Clear finished.
    Cleared(JobRecord),
    Completed(String),
    NeedsOwner(String),
    Stalled(String),
}

/// Wait before retry `attempt` (0-based): min(300, 5 * 2^n) s with jitter.
pub fn retry_wait(attempt: u32, jitter: f64) -> u64 {
    let base = 5u64.saturating_mul(1 << attempt.min(16)).min(300) as f64;
    ((base * (1.0 + jitter.clamp(-0.25, 0.25))).round() as u64).min(300)
}
fn retry_reason(message: &str, wait: u64) -> String {
    if wait < 60 {
        format!("{message}, retrying in {wait} s")
    } else {
        format!("{message}, retrying in {} min", (wait + 30) / 60)
    }
}
/// The wait before the next try: the store's own retry-after first (a sign-in cooldown is
/// waited out, not retried every few seconds), then the rate limit, then backoff.
fn retry_delay(error: &JobError, attempt: u32, jitter: f64) -> u64 {
    match error.retry_after {
        Some(seconds) => u64::from(seconds).clamp(1, RETRY_AFTER_LIMIT),
        None if rate_limited(error) => RATE_LIMIT_SECONDS,
        None => retry_wait(attempt, jitter),
    }
}
/// The step a job shows while it waits to retry: Steam cooling down or reconnecting is
/// "Waiting for Steam"; any other wait keeps the step it had, or "Preparing".
fn retry_step(record: &JobRecord, error: &JobError) -> &'static str {
    let steam_wait = error.retry_after.is_some()
        || matches!(
            error.code.as_deref(),
            Some(codes::RECONNECTING | codes::RATE_LIMITED)
        );
    if record.store == crate::resolver::STEAM_STORE && steam_wait {
        return steps::WAITING_FOR_STEAM;
    }
    record
        .step
        .as_deref()
        .and_then(steps::known)
        .filter(|step| *step != steps::QUEUED)
        .unwrap_or(steps::PREPARING)
}
fn rate_limited(error: &JobError) -> bool {
    error.message.to_lowercase().contains("rate limit") || error.cause.contains("rate_limited")
}
fn transfer(kind: JobKind) -> bool {
    matches!(
        kind,
        JobKind::Download | JobKind::Update | JobKind::ToolInstall
    )
}
/// Exclusive plans need the host's extension change guard for work and cleanup.
pub(crate) fn extension_is_exclusive(job: &ExtensionJob) -> bool {
    job.changes_software
        || (!job.admission.runs_while_playing && !job.admission.pauses_while_playing)
}

/// Work MyGS started by itself (an automatic update), not the owner: `payload.automatic`.
pub(crate) fn automatic(record: &JobRecord) -> bool {
    record.payload["automatic"] == true
}

fn counts_as_download(record: &JobRecord) -> bool {
    match record.kind {
        JobKind::Extension => record
            .extension
            .as_ref()
            .is_some_and(|job| job.admission.counts_against_downloads),
        kind => transfer(kind),
    }
}

pub(crate) fn status(kind: JobKind, phase: &JobPhase, stage: Option<&JobStage>) -> String {
    match phase {
        JobPhase::Queued => "Queued",
        JobPhase::Running => match kind {
            JobKind::Download | JobKind::Update | JobKind::ToolInstall => "Downloading",
            JobKind::Verify | JobKind::Repair => "Verifying",
            JobKind::CloudUpload => "Uploading",
            JobKind::Import => "Importing",
            JobKind::Move => "Moving",
            JobKind::Uninstall => "Uninstalling",
            JobKind::ExtensionInstall => "Preparing",
            JobKind::Extension => stage.map_or("Running", |stage| stage.word.as_str()),
        },
        JobPhase::PausedByUser => "Paused",
        JobPhase::PausedWhilePlaying => "Paused while playing",
        JobPhase::WaitingRetry { reason, .. } => reason,
        JobPhase::NeedsOwner { fix, .. } => fix,
        JobPhase::Completed => "Completed",
        JobPhase::Failed => "Failed",
        JobPhase::Cancelled => "Cancelled",
    }
    .into()
}
fn set_phase(record: &mut JobRecord, phase: JobPhase) {
    record.status = status(record.kind, &phase, record.stage.as_ref());
    match phase {
        JobPhase::Queued => record.step = Some(steps::QUEUED.into()),
        // A retry keeps its waiting step until the worker reports its own or bytes move.
        JobPhase::Running | JobPhase::WaitingRetry { .. } => {
            if record.step.as_deref() == Some(steps::QUEUED) {
                record.step = None;
            }
        }
        _ => record.step = None,
    }
    record.phase = phase;
}
fn set_halt(record: &mut JobRecord, phase: JobPhase, keep_data: Option<bool>) {
    set_phase(record, phase);
    if let (Some(keep), Some(payload)) = (keep_data, record.payload.as_object_mut()) {
        payload.insert("keep_data".into(), keep.into());
    }
}

/// How a new job is admitted, decided under the registry's lock.
enum Admission<'a> {
    /// Beside anything.
    Free,
    /// Only when its game has no unfinished job that changes the game's files.
    OnePerGame,
    /// In the place of the job `id`, which found broken files; else `duplicate` is the refusal.
    Instead { id: &'a str, duplicate: &'a str },
}

/// The refusal of a second unfinished job of one game.
pub(crate) const GAME_BUSY: &str = "This game already has an active download operation";

/// Works on the files of a game. Two of these at once would work in one folder.
pub(crate) fn changes_game(kind: JobKind) -> bool {
    use JobKind::{Download, Import, Move, Repair, Uninstall, Update, Verify};
    matches!(
        kind,
        Download | Update | Verify | Repair | Move | Uninstall | Import
    )
}

/// What a verify, an update or a repair found broken and waits for: a repair or an uninstall of
/// the game takes its place.
pub(crate) fn integrity_fix(record: &JobRecord) -> Option<&str> {
    match (&record.kind, &record.phase) {
        (
            JobKind::Verify | JobKind::Update | JobKind::Repair,
            JobPhase::NeedsOwner {
                category: ErrorCategory::Integrity,
                fix,
            },
        ) => Some(fix),
        _ => None,
    }
}

/// What a waiting extension install asks the owner, in its payload: `{asked, changes}`. The payload
/// never leaves the host for a paired device.
pub(crate) const QUESTION: &str = "question";
/// The `asked` of the question the owner said yes to.
pub(crate) const ACCEPTED: &str = "accepted";

fn change_record(record: &mut JobRecord, now: u64, change: impl FnOnce(&mut JobRecord)) {
    let before = record.status.clone();
    change(record);
    if record.phase.finished() {
        record.step = None;
    }
    if record.kind == JobKind::ExtensionInstall
        && let Some(payload) = record.payload.as_object_mut()
    {
        let waits = matches!(record.phase, JobPhase::NeedsOwner { .. });
        // A question lasts until the job goes on, a yes until the run it was given for ends.
        if !waits && record.phase != JobPhase::Running {
            payload.remove(QUESTION);
        }
        if waits || record.phase.finished() {
            payload.remove(ACCEPTED);
        }
    }
    record.updated = now;
    if record.status != before {
        record.history.push((now, record.status.clone()));
        let excess = record.history.len().saturating_sub(HISTORY_LIMIT);
        record.history.drain(..excess);
    }
}

type JobKey<'a> = (&'a str, JobKind, Option<&'a str>, Option<&'a str>);

fn job_key(record: &JobRecord) -> Option<JobKey<'_>> {
    let (game, item) = if record.kind == JobKind::Extension {
        (
            record.game_id.as_deref(),
            Some(record.extension.as_ref()?.item.as_str()),
        )
    } else {
        (
            Some(record.game_id.as_deref().or(record.title.as_deref())?),
            None,
        )
    };
    Some((&record.store, record.kind, game, item))
}

/// Finished records superseded by a newer record of the same target, excluding live work.
fn superseded<'a>(
    records: impl Iterator<Item = &'a JobRecord>,
    runs: &HashMap<String, Run>,
) -> Vec<String> {
    let mut latest: HashMap<JobKey<'_>, &JobRecord> = HashMap::new();
    let mut older = Vec::new();
    let mut finished = std::collections::HashSet::new();
    for record in records {
        if record.phase.finished() {
            finished.insert(record.id.clone());
        }
        let Some(key) = job_key(record) else {
            continue;
        };
        match latest.get(&key) {
            Some(kept) if (kept.updated, kept.order) >= (record.updated, record.order) => {
                older.push(record.id.clone());
            }
            Some(kept) => {
                older.push(kept.id.clone());
                latest.insert(key, record);
            }
            None => {
                latest.insert(key, record);
            }
        }
    }
    older.retain(|id| finished.contains(id) && !runs.contains_key(id));
    older
}
/// A failed job, or one cancelled with its data kept, may have partial data on disk.
/// `keep_data` false records that the data is gone: discarded at the cancel, or expired by
/// the storage cleanup.
pub fn holds_data(record: &JobRecord) -> bool {
    matches!(record.phase, JobPhase::Failed | JobPhase::Cancelled)
        && record
            .payload
            .get("keep_data")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
}
/// A store transfer whose partial data the storage cleanup expires (`sweep_partial_data`).
/// Its record is never dropped by the cap while the data is there, so no data is left
/// without a record before its time.
fn holds_partial_download(record: &JobRecord) -> bool {
    matches!(
        record.kind,
        JobKind::Download | JobKind::Update | JobKind::Verify | JobKind::Repair
    ) && holds_data(record)
}
fn advanced(old: &Progress, new: &Progress) -> bool {
    new.done.unwrap_or(0) > old.done.unwrap_or(0)
        || new.fraction.unwrap_or(0.0) > old.fraction.unwrap_or(0.0)
}

struct Run {
    stop: watch::Sender<bool>,
    done: watch::Receiver<bool>,
    download_slot: bool,
    started: u64,
    capacity_pause: Option<u64>,
    /// When this run last wrote a progress report.
    progress_saved: Option<tokio::time::Instant>,
    /// The record shows progress its file does not have yet.
    unsaved: bool,
    /// Its progress is being written without the state's lock.
    saving: bool,
    extension: Option<ExtensionRun>,
}

impl Run {
    fn request_stop(&mut self, phase: JobPhase, keep_data: Option<bool>) {
        self.capacity_pause = None;
        if let Some(extension) = &mut self.extension {
            let priority = |phase: &JobPhase| match phase {
                JobPhase::Cancelled => 2,
                JobPhase::PausedByUser => 1,
                _ => 0,
            };
            if extension.halt.as_ref().is_none_or(|(pending, kept)| {
                priority(&phase) > priority(pending)
                    || (phase == JobPhase::Cancelled
                        && *pending == JobPhase::Cancelled
                        && keep_data == Some(false)
                        && *kept != Some(false))
            }) {
                extension.halt = Some((phase, keep_data));
            }
        }
        self.stop.send_replace(true);
    }
}

#[derive(Default)]
struct ExtensionRun {
    pending: Option<(JobStage, Progress)>,
    reported: Arc<Notify>,
    halt: Option<(JobPhase, Option<bool>)>,
}

struct State {
    records: BTreeMap<String, JobRecord>,
    workers: HashMap<(String, JobKind), Arc<dyn Worker>>,
    runs: HashMap<String, Run>,
    priority_starts: HashSet<String>,
    capacity_paused: HashMap<String, u64>,
    /// Record ids whose keys stay reserved through teardown and cleanup.
    cleanups: HashSet<String>,
    playing: bool,
    pause_transfers: bool,
    /// Reserved starts that must wait for another admission check.
    deferred: HashSet<String>,
    retry_scheduled: bool,
    /// The host is exiting: nothing new starts.
    closing: bool,
    sequence: u64,
    /// Unfinished records read from disk at open: work an earlier host process admitted.
    restored: std::collections::HashSet<String>,
}
impl State {
    fn reserved(&self, record: &JobRecord) -> bool {
        !record.phase.finished() || self.cleanups.contains(&record.id)
    }

    fn key_reserved(&self, key: JobKey<'_>) -> bool {
        self.records
            .values()
            .any(|record| self.reserved(record) && job_key(record) == Some(key))
    }

    fn pauses_for_play(&self, record: &JobRecord) -> bool {
        // Automatic work runs only while idle, whatever "Pause while gaming" says.
        if self.playing && automatic(record) {
            return true;
        }
        match record.kind {
            JobKind::Extension => {
                self.playing
                    && record.extension.as_ref().is_some_and(|job| {
                        !extension_is_exclusive(job) && job.admission.pauses_while_playing
                    })
            }
            kind => self.pause_transfers && transfer(kind),
        }
    }

    fn exclusive_during_play(&self, record: &JobRecord) -> bool {
        self.playing
            && record.kind == JobKind::Extension
            && record
                .extension
                .as_ref()
                .is_some_and(extension_is_exclusive)
    }
}

struct Shared {
    root: PathBuf,
    settings: Mutex<Settings>,
    clock: Arc<dyn Clock>,
    events: broadcast::Sender<JobEvent>,
    cleanup_done: watch::Sender<usize>,
    state: Mutex<State>,
    /// By record id; locked only for the lookup.
    files: Mutex<HashMap<String, Arc<files::RecordFile>>>,
    #[cfg(test)]
    writes: std::sync::atomic::AtomicUsize,
}
pub struct Registry(Arc<Shared>);

struct CleanupClaim {
    registry: Arc<Shared>,
    id: String,
}
impl Drop for CleanupClaim {
    fn drop(&mut self) {
        let mut state = jobs::lock(&self.registry.state);
        state.cleanups.remove(&self.id);
        self.registry
            .cleanup_done
            .send_replace(state.cleanups.len());
        self.registry.prune(&mut state);
    }
}

impl Registry {
    /// Loads every `<id>.json` under `root`. Interrupted Extension jobs fail with their
    /// checkpoint intact. Other interrupted workers can resume from stored progress.
    pub fn open(root: PathBuf, settings: Settings, clock: Arc<dyn Clock>) -> Result<Self> {
        ensure!(root.is_absolute(), "Jobs directory must be absolute");
        let mut records = BTreeMap::new();
        let mut capacity_paused = HashMap::new();
        match std::fs::read_dir(&root) {
            Ok(entries) => {
                for entry in entries {
                    let path = entry?.path();
                    let Some(stem) = path
                        .file_stem()
                        .filter(|_| path.extension().is_some_and(|x| x == "json"))
                        .and_then(|s| s.to_str())
                        .map(str::to_owned)
                    else {
                        continue;
                    };
                    let loaded =
                        jobs::read_bounded(&path, EXTENSION_RECORD_LIMIT).and_then(|value| {
                            let value = value.context("Job record disappeared")?;
                            let order = value["capacity_pause_order"].as_u64();
                            Ok((serde_json::from_value::<JobRecord>(value)?, order))
                        });
                    match loaded {
                        Ok((record, order)) if record.id == stem => {
                            if let Some(order) = order {
                                capacity_paused.insert(stem.clone(), order);
                            }
                            records.insert(stem, record);
                        }
                        Ok(_) => mygs_library::log::line(
                            "jobs",
                            &format!("MyGS jobs: skipped {stem}: record id differs"),
                        ),
                        Err(error) => mygs_library::log::line(
                            "jobs",
                            &format!("MyGS jobs: skipped {stem}: {error:#}"),
                        ),
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let restored = records
            .values()
            .filter(|r| !r.phase.finished())
            .map(|r| r.id.clone())
            .collect();
        let shared = Arc::new(Shared {
            root,
            settings: Mutex::new(settings),
            clock,
            events: broadcast::channel(1024).0,
            cleanup_done: watch::channel(0).0,
            state: Mutex::new(State {
                sequence: records
                    .values()
                    .map(|r| r.order)
                    .chain(capacity_paused.values().copied())
                    .max()
                    .unwrap_or(0),
                records,
                workers: HashMap::new(),
                runs: HashMap::new(),
                priority_starts: HashSet::new(),
                capacity_paused,
                cleanups: HashSet::new(),
                playing: false,
                pause_transfers: false,
                deferred: HashSet::new(),
                retry_scheduled: false,
                closing: false,
                restored,
            }),
            files: Default::default(),
            #[cfg(test)]
            writes: Default::default(),
        });
        {
            // An older host let an uninstall wait, and queued it again at its own restart.
            let waited = |r: &JobRecord| {
                r.kind == JobKind::Uninstall
                    && match r.phase {
                        JobPhase::WaitingRetry { .. } => true,
                        JobPhase::Queued => r.last_error == Some(ErrorCategory::Temporary),
                        _ => false,
                    }
            };
            let mut state = jobs::lock(&shared.state);
            let interrupted = state
                .records
                .values()
                .filter(|r| {
                    if r.kind == JobKind::Extension {
                        !r.phase.finished()
                    } else {
                        waited(r)
                            || matches!(r.phase, JobPhase::Running | JobPhase::WaitingRetry { .. })
                    }
                })
                .map(|r| (r.id.clone(), r.kind))
                .collect::<Vec<_>>();
            for (id, kind) in interrupted {
                if kind == JobKind::Extension {
                    shared
                        .update(&mut state, &id, |r| {
                            r.phase = JobPhase::Failed;
                            r.status = "MyGS restarted while this was running.".into();
                            r.last_error = Some(ErrorCategory::Temporary);
                            r.last_error_code = None;
                            r.last_error_input = None;
                        })
                        .with_context(|| {
                            format!("Could not record interrupted extension job {id}")
                        })?;
                } else if let Err(error) = shared.update(&mut state, &id, |r| {
                    // It must not begin by itself.
                    let failed = waited(r);
                    set_phase(
                        r,
                        if failed {
                            JobPhase::Failed
                        } else {
                            JobPhase::Queued
                        },
                    )
                }) {
                    mygs_library::log::line(
                        "jobs",
                        &format!("MyGS jobs: could not requeue {id}: {error:#}"),
                    );
                }
            }
            // Records written before finished rows were collapsed.
            shared.prune(&mut state);
        }
        Ok(Self(shared))
    }
    pub fn now(&self) -> u64 {
        self.0.clock.now()
    }
    pub fn register_worker(&self, store: &str, kind: JobKind, worker: Arc<dyn Worker>) {
        {
            let mut state = jobs::lock(&self.0.state);
            if kind == JobKind::Extension {
                state.workers.entry((store.into(), kind)).or_insert(worker);
            } else {
                state.workers.insert((store.into(), kind), worker);
            }
        }
        self.0.schedule();
    }
    #[cfg(test)]
    pub(crate) fn worker_kinds(&self, store: &str) -> HashSet<JobKind> {
        jobs::lock(&self.0.state)
            .workers
            .keys()
            .filter_map(|(id, kind)| (id == store).then_some(*kind))
            .collect()
    }

    pub fn submit(
        &self,
        kind: JobKind,
        store: &str,
        game_id: Option<String>,
        title: Option<String>,
        cover: Option<String>,
        payload: serde_json::Value,
    ) -> Result<JobRecord> {
        ensure!(kind != JobKind::Extension, "Extension jobs require a plan");
        let free = Admission::Free;
        self.insert((kind, None), (store, game_id), title, cover, payload, free)
    }
    /// `submit` for a store's or a retried job: refused while its game has an unfinished one,
    /// also one that came after the caller looked.
    pub(crate) fn submit_one_per_game(
        &self,
        kind: JobKind,
        store: &str,
        game_id: Option<String>,
        title: Option<String>,
        cover: Option<String>,
        payload: serde_json::Value,
    ) -> Result<JobRecord> {
        ensure!(kind != JobKind::Extension, "Extension jobs require a plan");
        let one = Admission::OnePerGame;
        self.insert((kind, None), (store, game_id), title, cover, payload, one)
    }
    pub(crate) fn submit_store_plan(
        &self,
        store: &str,
        game_id: String,
        plan: InstallPlan,
        resolves_verify: Option<(&str, &str)>,
    ) -> Result<JobRecord> {
        self.insert(
            (plan.action.into(), None),
            (store, Some(game_id)),
            plan.title.filter(|t| !t.is_empty()),
            plan.cover,
            plan.payload,
            match resolves_verify {
                Some((id, duplicate)) => Admission::Instead { id, duplicate },
                None => Admission::OnePerGame,
            },
        )
    }
    pub fn submit_extension(
        &self,
        store: &str,
        game_id: Option<String>,
        title: Option<String>,
        cover: Option<String>,
        extension: ExtensionJob,
        payload: serde_json::Value,
    ) -> Result<JobRecord> {
        self.insert(
            (JobKind::Extension, Some(extension)),
            (store, game_id),
            title,
            cover,
            payload,
            Admission::Free,
        )
    }
    pub(crate) fn extension_active(&self, store: &str, game: Option<&str>, item: &str) -> bool {
        jobs::lock(&self.0.state).key_reserved((store, JobKind::Extension, game, Some(item)))
    }

    pub(crate) fn replace_extension_plan(
        &self,
        id: &str,
        extension: ExtensionJob,
        payload: serde_json::Value,
    ) -> Result<()> {
        let mut state = jobs::lock(&self.0.state);
        ensure!(
            !state.closing && state.runs.get(id).is_some_and(|run| !*run.stop.borrow()),
            "The job is stopping"
        );
        let count = u32::try_from(extension.steps.len())?;
        ensure!(count > 0, "Extension job has no steps");
        self.0.update(&mut state, id, |record| {
            if let Some(stage) = &mut record.stage {
                stage.count = count;
                stage.index = stage.index.min(count - 1);
                stage
                    .word
                    .clone_from(&extension.steps[stage.index as usize]);
            }
            record.extension = Some(extension);
            record.payload = payload;
        })?;
        Ok(())
    }

    fn insert(
        &self,
        (kind, extension): (JobKind, Option<ExtensionJob>),
        (store, game_id): (&str, Option<String>),
        title: Option<String>,
        cover: Option<String>,
        payload: serde_json::Value,
        admission: Admission,
    ) -> Result<JobRecord> {
        ensure!(
            !store.is_empty()
                && store.len() <= 64
                && store
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "Invalid job store"
        );
        ensure!(
            [&game_id, &title, &cover]
                .iter()
                .all(|v| v.as_ref().is_none_or(|v| v.len() <= 1024)),
            "Job details are too long"
        );
        let stage = if let Some(extension) = &extension {
            Some(JobStage {
                index: 0,
                count: extension.steps.len().try_into()?,
                word: extension
                    .steps
                    .first()
                    .context("Extension job has no steps")?
                    .clone(),
                unit: None,
                message: None,
            })
        } else {
            ensure!(
                serde_json::to_vec(&payload)?.len() <= PAYLOAD_LIMIT,
                "Job details are too large"
            );
            None
        };
        let record = {
            let mut state = jobs::lock(&self.0.state);
            ensure!(
                state.workers.contains_key(&(store.to_owned(), kind))
                    || !state.workers.keys().any(|(id, _)| id == store),
                StoreError::new(
                    ErrorCategory::Unsupported,
                    codes::UNSUPPORTED,
                    "This store cannot run this job",
                )
            );
            let now = self.now();
            let order = state.sequence + 1;
            let status = status(kind, &JobPhase::Queued, stage.as_ref());
            let record = JobRecord {
                id: uuid::Uuid::new_v4().to_string(),
                kind,
                store: store.into(),
                game_id,
                title,
                cover,
                created: now,
                updated: now,
                order,
                phase: JobPhase::Queued,
                status: status.clone(),
                progress: Progress::default(),
                last_error: None,
                last_error_code: None,
                last_error_input: None,
                history: vec![(now, status)],
                payload,
                stage,
                extension,
                step: Some(steps::QUEUED.into()),
            };
            if matches!(kind, JobKind::Extension | JobKind::Move) {
                ensure!(!state.closing, "The host is shutting down");
                if job_key(&record).is_some_and(|key| state.key_reserved(key)) {
                    return Err(StoreError::new(
                        ErrorCategory::Conflict,
                        codes::JOB_ACTIVE,
                        "This job is already active.",
                    )
                    .into());
                }
            }
            if let Admission::Instead { id, duplicate } = admission {
                self.0
                    .admit_after_verify(&mut state, &record, id, duplicate)?;
            } else {
                if matches!(admission, Admission::OnePerGame)
                    && changes_game(kind)
                    && record.game_id.is_some()
                {
                    let busy = state.records.values().any(|other| {
                        !other.phase.finished()
                            && changes_game(other.kind)
                            && (&other.store, &other.game_id) == (&record.store, &record.game_id)
                    });
                    let refused = StoreError::new(ErrorCategory::Conflict, codes::BUSY, GAME_BUSY);
                    ensure!(!busy, refused);
                }
                self.0.persist(&record, None)?;
            }
            state.sequence = order;
            state.records.insert(record.id.clone(), record.clone());
            let _ = self.0.events.send(JobEvent::Changed(record.clone()));
            self.0.prune(&mut state);
            self.0.preempt_for_owner(&mut state, &record);
            record
        };
        self.0.schedule();
        Ok(record)
    }
    /// Host exit: stops every worker and waits until each returned. Records keep their phase
    /// so the next host can recover their checkpoints.
    pub async fn shutdown(&self) {
        let running = {
            let mut state = jobs::lock(&self.0.state);
            state.closing = true;
            state
                .runs
                .values()
                .map(|run| {
                    run.stop.send_replace(true);
                    run.done.clone()
                })
                .collect::<Vec<_>>()
        };
        for mut done in running {
            let _ = done.wait_for(|d| *d).await;
        }
        let _ = self
            .0
            .cleanup_done
            .subscribe()
            .wait_for(|count| *count == 0)
            .await;
    }
    /// New download preferences: the parallel limit applies to the next start, pause while
    /// gaming to the next gaming change.
    pub fn set_settings(&self, settings: Settings) {
        *jobs::lock(&self.0.settings) = settings;
        self.0.schedule();
    }
    pub fn get(&self, id: &str) -> Option<JobRecord> {
        self.0.record(id)
    }
    /// Whether the job was admitted by an earlier host process (read from disk at open, not
    /// finished then).
    pub fn restored(&self, id: &str) -> bool {
        jobs::lock(&self.0.state).restored.contains(id)
    }
    /// A running job's own word for its step (`Downloading`, `Checking`, `Installing`); the
    /// next phase change replaces it.
    pub fn set_status(&self, id: &str, status: &str) -> Result<()> {
        let mut state = jobs::lock(&self.0.state);
        let running = state
            .records
            .get(id)
            .is_some_and(|r| r.phase == JobPhase::Running);
        if running {
            self.0
                .update(&mut state, id, |r| r.status = status.into())?;
        }
        Ok(())
    }
    /// Keep what a running extension install is about to ask the owner.
    pub fn ask(&self, id: &str, question: serde_json::Value) -> Result<()> {
        let mut state = jobs::lock(&self.0.state);
        self.0
            .update(&mut state, id, |r| r.payload[QUESTION] = question)
            .map(drop)
    }
    /// Keep the latest checkpoint until the active run persists or folds it
    /// into its phase transition. The worker calls this before it returns.
    pub fn report_extension_progress(
        &self,
        id: &str,
        stage: JobStage,
        progress: Progress,
    ) -> Result<()> {
        let mut state = jobs::lock(&self.0.state);
        if state
            .records
            .get(id)
            .is_some_and(|r| r.phase == JobPhase::Running)
            && let Some(run) = state.runs.get_mut(id)
            && !*run.stop.borrow()
            && let Some(extension) = &mut run.extension
        {
            extension.pending = Some((stage, progress));
            extension.reported.notify_one();
        }
        Ok(())
    }

    /// All records in queue order.
    pub fn list(&self) -> Vec<JobRecord> {
        let mut records = jobs::lock(&self.0.state)
            .records
            .values()
            .cloned()
            .collect::<Vec<_>>();
        records.sort_by_key(|r| r.order);
        records
    }
    /// Stops a store's unfinished install jobs and records them failed with `error`, their
    /// data kept: the store went away. `requeue_failed` queues them again when it is back.
    pub async fn fail_store_jobs(&self, store: &str, error: &JobError) {
        for record in self.list() {
            if record.store != store
                || record.phase.finished()
                || matches!(record.kind, JobKind::Extension | JobKind::ExtensionInstall)
            {
                continue;
            }
            if let Err(stop) = self.cancel(&record.id, true).await {
                mygs_library::log::line(
                    "jobs",
                    &format!("MyGS job {}: could not stop: {stop:#}", record.id),
                );
                continue;
            }
            let mut state = jobs::lock(&self.0.state);
            if state
                .records
                .get(&record.id)
                .is_some_and(|r| r.phase == JobPhase::Cancelled)
                && let Err(failure) = self.0.update(&mut state, &record.id, |r| {
                    r.phase = JobPhase::Failed;
                    r.status = error.message.clone();
                    r.last_error = Some(error.category);
                    r.last_error_code.clone_from(&error.code);
                    r.last_error_input.clone_from(&error.input);
                })
            {
                mygs_library::log::line(
                    "jobs",
                    &format!(
                        "MyGS job {}: could not record the failure: {failure:#}",
                        record.id
                    ),
                );
            }
        }
    }

    /// Queues again a store's jobs that failed with `code`, unless newer work for the same
    /// game took their place. Never an uninstall: the game may have been installed again since.
    pub fn requeue_failed(&self, store: &str, code: &str) {
        {
            let mut state = jobs::lock(&self.0.state);
            let failed: Vec<JobRecord> = state
                .records
                .values()
                .filter(|r| {
                    r.store == store
                        && r.kind != JobKind::Uninstall
                        && r.phase == JobPhase::Failed
                        && r.last_error_code.as_deref() == Some(code)
                })
                .cloned()
                .collect();
            for record in failed {
                if job_key(&record).is_some_and(|key| state.key_reserved(key)) {
                    continue;
                }
                if let Err(error) = self.0.update(&mut state, &record.id, |r| {
                    r.last_error = None;
                    r.last_error_code = None;
                    r.last_error_input = None;
                    set_phase(r, JobPhase::Queued);
                }) {
                    mygs_library::log::line(
                        "jobs",
                        &format!("MyGS job {}: could not requeue: {error:#}", record.id),
                    );
                }
            }
        }
        self.0.schedule();
    }

    /// An extension change released the start gate. Retry queued preparations.
    pub(crate) fn retry_deferred(&self) {
        let had_deferred = {
            let mut state = jobs::lock(&self.0.state);
            !std::mem::take(&mut state.deferred).is_empty()
        };
        if had_deferred {
            self.0.schedule();
        }
    }

    /// The start gate serializes this lookup with extension job publication.
    pub fn blocks_launch(&self, game_id: &str) -> bool {
        jobs::lock(&self.0.state).records.values().any(|record| {
            record.kind == JobKind::Extension
                && !record.phase.finished()
                && record.extension.as_ref().is_some_and(|job| {
                    job.admission.blocks_launch
                        && job.game.as_deref().is_none_or(|game| game == game_id)
                })
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<JobEvent> {
        self.0.events.subscribe()
    }
    /// Stops the worker (waiting for it) and keeps the job paused until resumed.
    pub async fn pause(&self, id: &str) -> Result<()> {
        self.0
            .halt(id, JobPhase::PausedByUser, None)
            .await
            .map(drop)
    }
    pub fn resume(&self, id: &str) -> Result<()> {
        self.resume_with(id, None)
    }
    /// `resume`, with the owner's yes for the file `accept`. It counts when the job asked about
    /// that file; otherwise the job runs without it and asks again.
    pub fn resume_with(&self, id: &str, accept: Option<&str>) -> Result<()> {
        {
            let mut state = jobs::lock(&self.0.state);
            let record = state.records.get(id).context("Job was not found")?;
            ensure!(!record.phase.finished(), "This job has already ended");
            let waits = matches!(record.phase, JobPhase::NeedsOwner { .. });
            ensure!(
                accept.is_none() || (waits && record.kind == JobKind::ExtensionInstall),
                "Invalid request."
            );
            let accepted = accept.and_then(|file| {
                let asked = record.payload.get(QUESTION)?.get("asked")?;
                (asked["file"] == file).then(|| asked.clone())
            });
            // A pressed Resume makes automatic work the owner's: it runs now.
            let promote = automatic(record);
            let resumable = match record.phase {
                JobPhase::PausedByUser | JobPhase::NeedsOwner { .. } => true,
                JobPhase::PausedWhilePlaying => promote || !state.pauses_for_play(record),
                _ => false,
            };
            if promote {
                self.0
                    .update(&mut state, id, |r| r.payload["automatic"] = false.into())?;
            }
            if resumable {
                self.0.update(&mut state, id, |r| {
                    set_phase(r, JobPhase::Queued);
                    if let Some(payload) = r.payload.as_object_mut() {
                        payload.remove(ACCEPTED);
                        payload.extend(accepted.map(|asked| (ACCEPTED.into(), asked)));
                    }
                })?;
                // The owner answered in this run of the host, so the job starts over.
                if waits {
                    state.restored.remove(id);
                }
            }
        }
        self.0.schedule();
        Ok(())
    }
    /// Completes only after the worker returned. Without `keep_data` the
    /// worker is then asked to remove partial data.
    pub async fn cancel(&self, id: &str, keep_data: bool) -> Result<JobRecord> {
        let keep_data = keep_data && self.keeps_partial_data(id);
        if !keep_data && let Some(claim) = self.claim_cleanup(id, |r| !r.phase.finished())? {
            // The claim keeps Clear away from the journal until cleanup settles,
            // including when a caller disconnects.
            let registry = Self(self.0.clone());
            return jobs::supervise_async(
                async move {
                    let result = registry.cancel_inner(&claim.id, false).await;
                    drop(claim);
                    result
                },
                "Job cancellation stopped",
            )
            .await;
        }
        self.cancel_inner(id, keep_data).await
    }
    async fn cancel_inner(&self, id: &str, keep_data: bool) -> Result<JobRecord> {
        let record = self
            .0
            .halt(id, JobPhase::Cancelled, Some(keep_data))
            .await?;
        if record.phase == JobPhase::Cancelled
            && !keep_data
            && (record.kind != JobKind::Extension || !holds_data(&record))
            && let Err(error) = self.delete_data(&record).await
        {
            self.record_kept_data(id, true)?;
            return Err(error);
        }
        Ok(record)
    }
    fn keeps_partial_data(&self, id: &str) -> bool {
        let state = jobs::lock(&self.0.state);
        state
            .records
            .get(id)
            .and_then(|record| state.workers.get(&(record.store.clone(), record.kind)))
            .is_none_or(|worker| worker.keeps_partial_data())
    }
    fn claim_cleanup(
        &self,
        id: &str,
        eligible: impl FnOnce(&JobRecord) -> bool,
    ) -> Result<Option<CleanupClaim>> {
        let mut state = jobs::lock(&self.0.state);
        let Some(record) = state.records.get(id).filter(|record| {
            (record.kind != JobKind::Extension
                || record.extension.as_ref().is_some_and(|job| job.cleanup))
                && eligible(record)
        }) else {
            return Ok(None);
        };
        ensure!(!state.closing, "The host is shutting down");
        let key = job_key(record);
        ensure!(
            !matches!(record.kind, JobKind::Extension | JobKind::Move)
                || !state.records.values().any(|other| {
                    other.id != id
                        && (state.reserved(other) || other.order > record.order)
                        && job_key(other) == key
                }),
            "This job already has a newer attempt"
        );
        ensure!(
            state.cleanups.insert(id.into()),
            "This job is already being cleaned up"
        );
        self.0.cleanup_done.send_replace(state.cleanups.len());
        Ok(Some(CleanupClaim {
            registry: self.0.clone(),
            id: id.into(),
        }))
    }
    /// Runs a stopped job's worker once more as a cancel without kept data, so the store
    /// removes the partial data. Legacy store workers acknowledge cleanup with Stopped.
    async fn delete_data(&self, record: &JobRecord) -> Result<()> {
        if record.kind == JobKind::Extension
            && !record.extension.as_ref().is_some_and(|job| job.cleanup)
        {
            return Ok(());
        }
        let worker = jobs::lock(&self.0.state)
            .workers
            .get(&(record.store.clone(), record.kind))
            .cloned();
        let Some(worker) = worker else { return Ok(()) };
        let mut cleanup = record.clone();
        cleanup.phase = JobPhase::Cancelled;
        if let Some(payload) = cleanup.payload.as_object_mut() {
            payload.insert("keep_data".into(), false.into());
        }
        let (progress, _) = watch::channel(record.progress.clone());
        let (_stop, stopped) = watch::channel(false);
        let outcome = jobs::supervise_async(
            async move {
                worker
                    .start(&cleanup, progress, stopped)
                    .await
                    .map_err(anyhow::Error::new)
            },
            "Worker stopped",
        )
        .await
        .map(drop);
        outcome.map_err(|error| {
            let cause = error.downcast_ref::<JobError>().map(|e| e.cause.as_str());
            mygs_library::log::line(
                "jobs",
                &format!(
                    "MyGS job {}: partial data cleanup failed: {error:#} {}",
                    record.id,
                    cause.unwrap_or_default()
                ),
            );
            StoreError::new(
                ErrorCategory::Storage,
                codes::STORAGE,
                "Could not remove partial download data",
            )
            .into()
        })
    }

    /// Removes the partial data of the finished records `id` names (or all of `kinds`) that
    /// may still hold some: failed ones and those cancelled with their data kept.
    async fn delete_kept_data(&self, id: Option<&str>, kinds: Option<&[JobKind]>) -> Result<()> {
        let records = self
            .list()
            .into_iter()
            .filter(|r| id.is_none_or(|id| r.id == id))
            .filter(|r| kinds.is_none_or(|k| k.contains(&r.kind)))
            .filter(holds_data)
            .collect::<Vec<_>>();
        for record in records {
            if let Some(claim) = self.claim_cleanup(&record.id, holds_data)? {
                let registry = Self(self.0.clone());
                // The cleanup claim belongs to the worker, including after a disconnect.
                jobs::supervise_async(
                    async move {
                        let _claim = claim;
                        registry.delete_data(&record).await?;
                        registry.record_kept_data(&record.id, false)
                    },
                    "Partial data cleanup stopped",
                )
                .await?;
            }
        }
        Ok(())
    }

    fn record_kept_data(&self, id: &str, keep: bool) -> Result<()> {
        let mut state = jobs::lock(&self.0.state);
        self.0.update(&mut state, id, |record| {
            if let Some(payload) = record.payload.as_object_mut() {
                payload.insert("keep_data".into(), keep.into());
            }
        })?;
        Ok(())
    }

    /// Clears the selected finished jobs after asking their workers to remove partial data.
    pub async fn clear_with_data(
        &self,
        id: Option<&str>,
        kinds: Option<&[JobKind]>,
    ) -> Result<usize> {
        if let Some(id) = id {
            ensure!(
                self.get(id).is_some_and(|r| r.phase.finished()),
                "Only finished downloads can be cleared"
            );
        }
        self.delete_kept_data(id, kinds).await?;
        match id {
            Some(id) => self.clear_one(id).map(|()| 1),
            None => self.clear_finished(kinds),
        }
    }

    /// Moves an unfinished job before `before`, or to the end of the queue.
    pub fn reorder(&self, id: &str, before: Option<&str>) -> Result<()> {
        {
            let mut state = jobs::lock(&self.0.state);
            ensure!(before != Some(id), "Cannot move a job before itself");
            let mut queue = state
                .records
                .values()
                .filter(|r| !r.phase.finished())
                .map(|r| (r.order, r.id.clone()))
                .collect::<Vec<_>>();
            queue.sort();
            let orders = queue.iter().map(|(order, _)| *order).collect::<Vec<_>>();
            let mut ids = queue.into_iter().map(|(_, id)| id).collect::<Vec<_>>();
            let from = ids
                .iter()
                .position(|i| i == id)
                .context("Job was not found or has already ended")?;
            let moved = ids.remove(from);
            let to = match before {
                Some(before) => ids
                    .iter()
                    .position(|i| i == before)
                    .context("Job was not found or has already ended")?,
                None => ids.len(),
            };
            ids.insert(to, moved);
            for (order, id) in orders.into_iter().zip(ids) {
                if state.records[&id].order != order {
                    self.0.update(&mut state, &id, |r| r.order = order)?;
                }
            }
        }
        self.0.schedule();
        Ok(())
    }
    /// Removes completed, failed and cancelled records, only of `kinds` when given.
    /// Installs are untouched.
    pub fn clear_finished(&self, kinds: Option<&[JobKind]>) -> Result<usize> {
        let mut state = jobs::lock(&self.0.state);
        let finished = state
            .records
            .values()
            .filter(|r| {
                r.phase.finished()
                    && !state.cleanups.contains(&r.id)
                    && kinds.is_none_or(|k| k.contains(&r.kind))
            })
            .map(|r| r.id.clone())
            .collect::<Vec<_>>();
        for id in &finished {
            self.0.clear(&mut state, id)?;
        }
        Ok(finished.len())
    }
    /// Remove one finished record from the list; installs and saves are untouched.
    pub fn clear_one(&self, id: &str) -> Result<()> {
        let mut state = jobs::lock(&self.0.state);
        let record = state.records.get(id).context("Job was not found")?;
        ensure!(
            record.phase.finished(),
            "Only finished downloads can be cleared"
        );
        ensure!(
            !state.cleanups.contains(id),
            "This job is still being cleaned up"
        );
        self.0.clear(&mut state, id)
    }
    /// Stop jobs that pause for play and wait for their checkpoint before admitting a game.
    pub async fn set_gaming(&self, gaming: bool) {
        let pause_transfers = gaming && jobs::lock(&self.0.settings).pause_while_gaming;
        let (legacy, extensions) = {
            let mut state = jobs::lock(&self.0.state);
            state.playing = gaming;
            state.pause_transfers = pause_transfers;
            state.deferred.clear();
            let pausing = state
                .runs
                .keys()
                .filter(|id| {
                    // A finished run can outlive its record briefly when a clear lands first.
                    state
                        .records
                        .get(*id)
                        .is_some_and(|record| state.pauses_for_play(record))
                })
                .cloned()
                .collect::<Vec<_>>();
            let mut legacy = Vec::new();
            let mut extensions = Vec::new();
            for id in pausing {
                let run = state.runs.get_mut(&id).expect("active run");
                if run.extension.is_some() {
                    run.request_stop(JobPhase::PausedWhilePlaying, Some(true));
                    extensions.push(run.done.clone());
                } else {
                    legacy.push(id);
                }
            }
            let waiting = state
                .records
                .values()
                .filter(|r| r.phase == JobPhase::PausedWhilePlaying && !state.pauses_for_play(r))
                .map(|r| r.id.clone())
                .collect::<Vec<_>>();
            for id in waiting {
                if let Err(error) = self
                    .0
                    .update(&mut state, &id, |r| set_phase(r, JobPhase::Queued))
                {
                    mygs_library::log::line(
                        "jobs",
                        &format!("MyGS job {id}: could not resume after play: {error:#}"),
                    );
                }
            }
            (legacy, extensions)
        };
        for id in legacy {
            let _ = self.0.halt(&id, JobPhase::PausedWhilePlaying, None).await;
        }
        for mut done in extensions {
            let _ = done.wait_for(|d| *d).await;
        }
        self.0.schedule();
    }
}

impl mygs_downloads::JobSink for Registry {
    fn submit(
        &self,
        kind: JobKind,
        store: &str,
        game_id: Option<String>,
        title: Option<String>,
        cover: Option<String>,
        payload: serde_json::Value,
    ) -> Result<JobRecord> {
        self.submit_one_per_game(kind, store, game_id, title, cover, payload)
    }
    fn records(&self, store: &str) -> Vec<JobRecord> {
        let mut records = self.list();
        records.retain(|r| r.store == store);
        records
    }
    fn resume(&self, id: &str) -> Result<()> {
        Registry::resume(self, id)
    }
}

impl Shared {
    fn admit_after_verify(
        &self,
        state: &mut State,
        next: &JobRecord,
        id: &str,
        duplicate: &str,
    ) -> Result<()> {
        let busy = || StoreError::new(ErrorCategory::Conflict, codes::BUSY, duplicate);
        ensure!(!state.closing, "The host is shutting down");
        // A save upload touches no game file; an uninstall waits for it or ends it.
        let mut unfinished = state.records.values().filter(|record| {
            record.store == next.store
                && record.game_id == next.game_id
                && record.kind != JobKind::CloudUpload
                && !record.phase.finished()
        });
        let before = unfinished
            .next()
            .filter(|record| record.id == id)
            .ok_or_else(busy)?;
        let fix = integrity_fix(before).ok_or_else(busy)?;
        ensure!(unfinished.next().is_none(), busy());
        let outcome = serde_json::json!({"category": ErrorCategory::Integrity, "fix": fix});
        let mut completed = before.clone();
        change_record(&mut completed, next.created, |record| {
            if record.kind == JobKind::Verify {
                set_phase(record, JobPhase::Completed);
            } else {
                // It did not finish; what it left is as after a cancel that keeps it.
                set_halt(record, JobPhase::Cancelled, Some(true));
            }
            if let Some(payload) = record.payload.as_object_mut() {
                payload.insert("outcome".into(), outcome);
            } else {
                record.payload =
                    serde_json::json!({"outcome": outcome, "store_payload": record.payload});
            }
        });
        // Write the finished check first so a restart cannot recover two unfinished jobs.
        self.persist(&completed, None)?;
        let queued = self.persist(next, None);
        if queued.is_err() {
            match self
                .remove(state, &next.id)
                .and_then(|_| self.persist(&state.records[id], None))
            {
                Ok(()) => return queued,
                Err(error) => mygs_library::log::line(
                    "jobs",
                    &format!("MyGS job {id}: could not restore the finding: {error:#}"),
                ),
            }
        }
        state.records.insert(id.into(), completed.clone());
        let _ = self.events.send(JobEvent::Changed(completed));
        queued
    }

    fn path(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.json"))
    }
    fn record(&self, id: &str) -> Option<JobRecord> {
        jobs::lock(&self.state).records.get(id).cloned()
    }
    fn persist(&self, record: &JobRecord, capacity_pause_order: Option<u64>) -> Result<()> {
        #[derive(serde::Serialize)]
        struct Journal<'a> {
            #[serde(flatten)]
            record: &'a JobRecord,
            #[serde(skip_serializing_if = "Option::is_none")]
            capacity_pause_order: Option<u64>,
        }

        let bytes = serde_json::to_vec(&Journal {
            record,
            capacity_pause_order,
        })?;
        if record.kind == JobKind::Extension {
            ensure!(
                bytes.len() as u64 <= EXTENSION_RECORD_LIMIT,
                "Job details are too large"
            );
        }
        let file = self.file(&record.id);
        // It may first wait for a progress write.
        jobs::on_disk(|| file.write(file.turn(), || self.write(&record.id, &bytes))).map(drop)
    }
    fn write(&self, id: &str, bytes: &[u8]) -> Result<()> {
        #[cfg(test)]
        self.writes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        jobs::persist_bytes(&self.path(id), bytes)
    }
    /// Durably applies `change`, then publishes it. Nothing changes in memory
    /// when the write fails.
    fn update(
        &self,
        state: &mut State,
        id: &str,
        change: impl FnOnce(&mut JobRecord),
    ) -> Result<JobRecord> {
        self.update_with(state, id, true, change)
    }
    /// `update`; without `saved`, for what a run ended or waits with, the change shows even
    /// when it cannot be written (a full disk): no worker is left to record it later.
    fn update_with(
        &self,
        state: &mut State,
        id: &str,
        saved: bool,
        change: impl FnOnce(&mut JobRecord),
    ) -> Result<JobRecord> {
        let mut record = state.records.get(id).context("Job was not found")?.clone();
        change_record(&mut record, self.clock.now(), change);
        let capacity_pause_order = if matches!(
            record.phase,
            JobPhase::Queued | JobPhase::PausedWhilePlaying
        ) {
            state
                .capacity_paused
                .get(id)
                .copied()
                .or_else(|| state.runs.get(id).and_then(|run| run.capacity_pause))
        } else {
            None
        };
        let finished = record.phase.finished();
        if let Err(error) = self.persist(&record, capacity_pause_order) {
            if saved {
                return Err(error);
            }
            mygs_library::log::line(
                "jobs",
                &format!("MyGS job {id}: its state is shown but not saved: {error:#}"),
            );
            // The record on disk still says Running and would run again at the next start.
            // Done work, and an uninstall whatever its end, must not: the game may be back.
            if (record.phase == JobPhase::Completed
                || (finished && record.kind == JobKind::Uninstall))
                && let Err(error) = self.remove_file(id)
            {
                mygs_library::log::line(
                    "jobs",
                    &format!("MyGS job {id}: could not remove its old record: {error}"),
                );
            }
        }
        if record.phase != JobPhase::Queued {
            state.priority_starts.remove(id);
        }
        if let Some(order) = capacity_pause_order {
            state.capacity_paused.insert(id.into(), order);
        } else {
            state.capacity_paused.remove(id);
        }
        state.records.insert(id.into(), record.clone());
        if let Some(run) = state.runs.get_mut(id) {
            run.unsaved = false;
        }
        let _ = self.events.send(JobEvent::Changed(record.clone()));
        if finished {
            self.prune(state);
        }
        Ok(record)
    }
    fn update_checkpoint(
        &self,
        state: &mut State,
        id: &str,
        saved: bool,
        change: impl FnOnce(&mut JobRecord),
    ) -> Result<JobRecord> {
        let checkpoint = state
            .runs
            .get(id)
            .and_then(|run| run.extension.as_ref())
            .and_then(|extension| extension.pending.clone());
        let record = self.update_with(state, id, saved, |r| {
            if let Some((stage, progress)) = checkpoint {
                r.status.clone_from(&stage.word);
                r.stage = Some(stage);
                r.progress = progress;
            }
            change(r);
        })?;
        if let Some(extension) = state
            .runs
            .get_mut(id)
            .and_then(|run| run.extension.as_mut())
        {
            extension.pending = None;
        }
        Ok(record)
    }

    async fn flush_extension_progress(&self, id: &str) {
        let reported = jobs::lock(&self.state).runs[id]
            .extension
            .as_ref()
            .expect("active extension run")
            .reported
            .clone();
        loop {
            reported.notified().await;
            self.clock.sleep(Duration::from_secs(1)).await;
            {
                let mut state = jobs::lock(&self.state);
                let run = &state.runs[id];
                if !*run.stop.borrow()
                    && run
                        .extension
                        .as_ref()
                        .is_some_and(|extension| extension.pending.is_some())
                    && let Err(error) = self.update_checkpoint(&mut state, id, true, |_| {})
                {
                    mygs_library::log::line(
                        "jobs",
                        &format!("MyGS job {id}: could not record progress: {error:#}"),
                    );
                    reported.notify_one();
                }
            }
        }
    }

    fn clear(&self, state: &mut State, id: &str) -> Result<()> {
        if let Some(record) = self.remove(state, id)?
            && record.kind == JobKind::Extension
        {
            let _ = self.events.send(JobEvent::Cleared(record));
        }
        Ok(())
    }

    fn remove(&self, state: &mut State, id: &str) -> Result<Option<JobRecord>> {
        self.remove_file(id)?;
        jobs::lock(&self.files).remove(id);
        Ok(state.records.remove(id))
    }
    /// Keeps the latest finished record for each target, then caps the rest.
    fn prune(&self, state: &mut State) {
        for id in superseded(state.records.values(), &state.runs) {
            if state.cleanups.contains(&id) {
                continue;
            }
            if let Err(error) = self.remove(state, &id) {
                mygs_library::log::line(
                    "jobs",
                    &format!("MyGS job {id}: could not remove an older record: {error:#}"),
                );
            }
        }
        let mut finished = state
            .records
            .values()
            .filter(|r| {
                r.phase.finished() && !state.cleanups.contains(&r.id) && !holds_partial_download(r)
            })
            .map(|r| (r.updated, r.order, r.id.clone()))
            .collect::<Vec<_>>();
        let excess = finished.len().saturating_sub(FINISHED_LIMIT);
        finished.sort();
        for (_, _, id) in finished.into_iter().take(excess) {
            if let Err(error) = self.remove(state, &id) {
                mygs_library::log::line(
                    "jobs",
                    &format!("MyGS job {id}: could not remove old record: {error:#}"),
                );
            }
        }
    }
    fn preempt_for_owner(&self, state: &mut State, request: &JobRecord) {
        if state.closing
            || automatic(request)
            || !counts_as_download(request)
            || state.pauses_for_play(request)
            || state.exclusive_during_play(request)
            || !state
                .workers
                .contains_key(&(request.store.clone(), request.kind))
        {
            return;
        }

        let limit = jobs::lock(&self.settings).max_parallel.max(1);
        let active = state
            .runs
            .values()
            .filter(|run| run.download_slot && !*run.stop.borrow())
            .count();
        // An in-flight stop already makes room unless an earlier request claimed its slot.
        if active + state.priority_starts.len() < limit {
            return;
        }

        let records = &state.records;
        let victim = state
            .runs
            .iter_mut()
            .filter(|(id, run)| {
                run.download_slot
                    && !*run.stop.borrow()
                    && records.get(*id).is_some_and(|record| {
                        matches!(
                            record.phase,
                            JobPhase::Running | JobPhase::WaitingRetry { .. }
                        ) && record.extension.as_ref().is_none_or(|job| job.resumable)
                    })
            })
            .min_by_key(|(_, run)| run.started);
        if let Some((_, run)) = victim {
            state.priority_starts.insert(request.id.clone());
            run.capacity_pause = Some(request.order);
            run.stop.send_replace(true);
        }
    }

    /// Starts eligible jobs and reserves slots before preparing extension work.
    fn schedule(self: &Arc<Self>) {
        let mut state = jobs::lock(&self.state);
        if state.closing {
            return;
        }
        let mut queued = state
            .records
            .values()
            .filter(|r| r.phase == JobPhase::Queued && !state.runs.contains_key(&r.id))
            .map(|r| {
                let priority = if state.priority_starts.contains(&r.id) {
                    (0, r.order)
                } else if let Some(order) = state.capacity_paused.get(&r.id) {
                    (1, *order)
                } else {
                    (2, r.order)
                };
                (priority, r.id.clone())
            })
            .collect::<Vec<_>>();
        queued.sort_unstable();
        let mut downloads = state.runs.values().filter(|run| run.download_slot).count();
        let limit = jobs::lock(&self.settings).max_parallel.max(1);
        for (_, id) in queued {
            let record = &state.records[&id];
            let kind = record.kind;
            if state.pauses_for_play(record) {
                if kind == JobKind::Extension
                    && let Err(error) = self.update(&mut state, &id, |r| {
                        set_halt(r, JobPhase::PausedWhilePlaying, Some(true));
                    })
                {
                    mygs_library::log::line(
                        "jobs",
                        &format!("MyGS job {id}: could not pause for play: {error:#}"),
                    );
                }
                continue;
            }
            let download_slot = counts_as_download(record);
            if state.exclusive_during_play(record)
                || state.deferred.contains(&id)
                || (download_slot && downloads >= limit)
            {
                continue;
            }
            let Some(worker) = state.workers.get(&(record.store.clone(), kind)).cloned() else {
                continue;
            };
            if kind != JobKind::Extension && !self.mark_running(&mut state, &id) {
                continue;
            }
            let (stop, stopped) = watch::channel(false);
            let (done, finished) = watch::channel(false);
            state.priority_starts.remove(&id);
            state.sequence += 1;
            let started = state.sequence;
            state.runs.insert(
                id.clone(),
                Run {
                    stop,
                    done: finished,
                    download_slot,
                    started,
                    capacity_pause: None,
                    progress_saved: None,
                    unsaved: false,
                    saving: false,
                    extension: (kind == JobKind::Extension).then(ExtensionRun::default),
                },
            );
            downloads += usize::from(download_slot);
            tokio::spawn(self.clone().run(id, kind, worker, stopped, done));
        }
    }

    fn mark_running(&self, state: &mut State, id: &str) -> bool {
        if let Err(error) = self.update(state, id, |r| set_phase(r, JobPhase::Running)) {
            mygs_library::log::line(
                "jobs",
                &format!("MyGS job {id}: could not record its start: {error:#}"),
            );
            return false;
        }
        true
    }

    fn defer(self: &Arc<Self>, state: &mut State, id: &str) {
        state.deferred.insert(id.into());
        if !state.retry_scheduled {
            state.retry_scheduled = true;
            let registry = Arc::downgrade(self);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if let Some(registry) = registry.upgrade() {
                    {
                        let mut state = jobs::lock(&registry.state);
                        state.retry_scheduled = false;
                        state.deferred.clear();
                    }
                    registry.schedule();
                }
            });
        }
    }

    async fn prepare_extension(
        self: &Arc<Self>,
        id: &str,
        worker: Arc<dyn Worker>,
        mut stop: watch::Receiver<bool>,
    ) -> Option<Box<dyn Send>> {
        let record = self.record(id)?;
        if *stop.borrow() {
            return None;
        }
        let mut task = tokio::spawn({
            let record = record.clone();
            async move { worker.prepare(&record).await }
        });
        let prepared = tokio::select! {
            biased;
            () = async { let _ = stop.wait_for(|stopped| *stopped).await; } => {
                task.abort();
                let _ = task.await;
                return None;
            }
            prepared = &mut task => prepared.unwrap_or_else(|_| Prepare::Failed(JobError {
                retry_after: None,
                category: ErrorCategory::Internal,
                code: None,
                message: "Worker stopped".into(),
                cause: "preparation task stopped before reporting a result".into(),
            input: None,
            })),
        };
        let mut state = jobs::lock(&self.state);
        if *stop.borrow() || state.exclusive_during_play(&record) || state.pauses_for_play(&record)
        {
            return None;
        }
        match prepared {
            Prepare::Ready(permit) => {
                if self.mark_running(&mut state, id) {
                    state.sequence += 1;
                    let started = state.sequence;
                    state.runs.get_mut(id).expect("preparing run").started = started;
                    return Some(permit);
                }
                drop(state);
                drop(permit);
                self.defer(&mut jobs::lock(&self.state), id);
            }
            Prepare::Defer => self.defer(&mut state, id),
            Prepare::Requeue => {}
            Prepare::Failed(error) => {
                mygs_library::log::line("jobs", &format!("MyGS job {id}: {}", error.cause));
                if let Err(failure) = self.update(&mut state, id, |record| {
                    record.last_error = Some(error.category);
                    record.last_error_code = error.code;
                    record.last_error_input = error.input;
                    record.phase = JobPhase::Failed;
                    record.status = error.message;
                }) {
                    mygs_library::log::line(
                        "jobs",
                        &format!("MyGS job {id}: could not record the failure: {failure:#}"),
                    );
                    self.defer(&mut state, id);
                }
            }
        }
        None
    }

    /// Stops a job's worker if one runs, waits until it returned, then records
    /// `phase` unless the job finished meanwhile.
    async fn halt(&self, id: &str, phase: JobPhase, keep_data: Option<bool>) -> Result<JobRecord> {
        let mut stopped = false;
        loop {
            let (mut done, extension) = {
                let mut state = jobs::lock(&self.state);
                let record = state.records.get(id).context("Job was not found")?;
                if record.phase.finished() {
                    ensure!(stopped, "This job has already ended");
                    return Ok(record.clone());
                }
                let keep_data =
                    if record.kind == JobKind::Extension && phase == JobPhase::PausedByUser {
                        if !record.extension.as_ref().is_some_and(|job| job.resumable) {
                            return Err(StoreError::new(
                                ErrorCategory::Unsupported,
                                codes::UNSUPPORTED,
                                "This job cannot be paused.",
                            )
                            .into());
                        }
                        Some(true)
                    } else {
                        keep_data
                    };
                match state.runs.get_mut(id) {
                    Some(run) => {
                        run.request_stop(phase.clone(), keep_data);
                        (run.done.clone(), run.extension.is_some())
                    }
                    None => {
                        let record = &state.records[id];
                        // A play-time stop only pauses work that was going to run; it never
                        // replaces the owner's pause or another stop that already landed.
                        if phase == JobPhase::PausedWhilePlaying
                            && !matches!(
                                record.phase,
                                JobPhase::Queued
                                    | JobPhase::Running
                                    | JobPhase::WaitingRetry { .. }
                            )
                        {
                            return Ok(record.clone());
                        }
                        return self.update(&mut state, id, |r| {
                            set_halt(r, phase, keep_data);
                        });
                    }
                }
            };
            let _ = done.wait_for(|d| *d).await;
            if extension {
                let record = self.record(id).context("Job was not found")?;
                ensure!(
                    record.phase != JobPhase::Running,
                    "Could not record the job stop"
                );
                return Ok(record);
            }
            stopped = true;
        }
    }
    /// Records a worker's report. Its step (only one of `steps`) shows until bytes move.
    /// Every report shows at once; one that only counts bytes is written, and sends its
    /// event, at most every `PROGRESS_SAVE`.
    fn apply_progress(self: &Arc<Self>, id: &str, mut progress: Progress) -> bool {
        let mut guard = jobs::lock(&self.state);
        let state = &mut *guard;
        let moved = state
            .records
            .get(id)
            .is_some_and(|r| advanced(&r.progress, &progress));
        progress.step = progress
            .step
            .as_deref()
            .and_then(steps::known)
            .filter(|_| !moved)
            .map(Into::into);
        let only_bytes = state.records.get(id).is_some_and(|r| {
            let same_step = if moved {
                r.step.is_none()
            } else {
                progress.step.is_none() || r.step == progress.step
            };
            same_step && r.progress.total == progress.total
        });
        let change = |r: &mut JobRecord| {
            if moved {
                r.step = None;
            } else if progress.step.is_some() {
                r.step.clone_from(&progress.step);
            }
            r.progress = progress;
        };
        let now = tokio::time::Instant::now();
        if only_bytes
            && let Some(record) = state.records.get_mut(id)
            && let Some(run) = state.runs.get_mut(id)
            && let Some(saved) = run.progress_saved
        {
            change_record(record, self.clock.now(), change);
            run.unsaved = true;
            if now.duration_since(saved) >= PROGRESS_SAVE {
                let _ = self.events.send(JobEvent::Changed(record.clone()));
                self.save_progress_apart(state, id);
            }
            return moved;
        }
        match self.update(state, id, change) {
            Ok(_) => {
                if let Some(run) = state.runs.get_mut(id) {
                    run.progress_saved = Some(now);
                }
            }
            Err(error) => mygs_library::log::line(
                "jobs",
                &format!("MyGS job {id}: could not record progress: {error:#}"),
            ),
        }
        moved
    }
    /// Writes the progress `apply_progress` only showed, as the run ends: also what is still
    /// being written, so the file has it before anyone hears that the run is over.
    fn save_progress(&self, state: &mut State, id: &str) {
        let unsaved = |run: &&mut Run| run.unsaved || run.saving;
        let Some(run) = state.runs.get_mut(id).filter(unsaved) else {
            return;
        };
        let Some(record) = state.records.get(id) else {
            return;
        };
        let place = state.capacity_paused.get(id).copied();
        match self.persist(record, place) {
            Ok(()) => {
                run.unsaved = false;
                run.progress_saved = Some(tokio::time::Instant::now());
            }
            Err(error) => mygs_library::log::line(
                "jobs",
                &format!("MyGS job {id}: could not record progress: {error:#}"),
            ),
        }
    }
    fn record_extension_stop(&self, state: &mut State, id: &str) {
        let extension = state.runs[id]
            .extension
            .as_ref()
            .expect("active extension run");
        let halt = extension.halt.clone().map(|(phase, keep_data)| {
            if phase == JobPhase::PausedWhilePlaying && !state.playing {
                (JobPhase::Queued, keep_data)
            } else {
                (phase, keep_data)
            }
        });
        if (halt.is_some() || extension.pending.is_some())
            && let Err(error) = self.update_checkpoint(state, id, true, |record| {
                if let Some((phase, keep_data)) = halt {
                    set_halt(record, phase, keep_data);
                }
            })
        {
            mygs_library::log::line(
                "jobs",
                &format!("MyGS job {id}: could not record the stop: {error:#}"),
            );
        }
    }

    async fn run(
        self: Arc<Self>,
        id: String,
        kind: JobKind,
        worker: Arc<dyn Worker>,
        stop: watch::Receiver<bool>,
        done: watch::Sender<bool>,
    ) {
        let mut attempt = 0u32;
        let mut quiet_since = self.clock.now();
        let mut stalled = false;
        let mut permit = if kind == JobKind::Extension {
            self.prepare_extension(&id, worker.clone(), stop.clone())
                .await
        } else {
            None
        };
        let mut extension_stopped = kind == JobKind::Extension && permit.is_none();
        // ponytail: a waiting retry keeps its parallel slot; release it if
        // long waits hold back other downloads.
        while let Some(record) = self.record(&id).filter(|_| !extension_stopped) {
            if kind == JobKind::Extension && *stop.borrow() {
                extension_stopped = true;
                break;
            }
            let (progress, mut reports) = watch::channel(record.progress.clone());
            let (start, stopping) = (worker.clone(), stop.clone());
            let mut work = std::pin::pin!(jobs::supervise_async(
                async move {
                    start
                        .start(&record, progress, stopping)
                        .await
                        .map_err(anyhow::Error::new)
                },
                "Worker stopped",
            ));
            let mut watching = kind != JobKind::Extension;
            let mut checkpoints = std::pin::pin!(self.flush_extension_progress(&id));
            let result = loop {
                let unsaved = jobs::lock(&self.state).runs[&id].unsaved;
                tokio::select! {
                    biased;
                    result = &mut work => break result,
                    _ = &mut checkpoints, if kind == JobKind::Extension => unreachable!("checkpoint loop returned"),
                    changed = reports.changed(), if watching => {
                        if changed.is_err() {
                            watching = false;
                        } else if self.apply_progress(&id, reports.borrow_and_update().clone()) {
                            (quiet_since, stalled, attempt) = (self.clock.now(), false, 0);
                        }
                    }
                    // The reports went quiet: the last one is written too.
                    () = tokio::time::sleep(PROGRESS_SAVE), if unsaved => {
                        self.save_progress_apart(&mut jobs::lock(&self.state), &id);
                    }
                }
            };
            if kind != JobKind::Extension
                && reports.has_changed().unwrap_or(false)
                && self.apply_progress(&id, reports.borrow_and_update().clone())
            {
                (quiet_since, stalled, attempt) = (self.clock.now(), false, 0);
            }
            if *stop.borrow() {
                if kind == JobKind::Extension {
                    // The guarded worker resolves stop versus a terminal frame.
                    // A terminal result that won remains authoritative during reap.
                    if matches!(result, Ok(Outcome::Stopped)) {
                        extension_stopped = true;
                        break;
                    }
                } else if !matches!(result, Ok(Outcome::Completed(_))) {
                    // Finished work stays completed; the stop came too late.
                    break;
                }
            }
            // Only an extension job holds a permit, and from here its run ends: give back its
            // environment lease before the end is recorded, so a finished job holds nothing.
            drop(permit.take());
            let error = match result {
                Ok(Outcome::Completed(value)) => {
                    let mut state = jobs::lock(&self.state);
                    match self.update_checkpoint(&mut state, &id, false, |r| {
                        set_phase(r, JobPhase::Completed);
                        if let Some(payload) = r.payload.as_object_mut() {
                            payload.insert("outcome".into(), value);
                        }
                    }) {
                        Ok(_) => {
                            let _ = self.events.send(JobEvent::Completed(id.clone()));
                        }
                        Err(error) => mygs_library::log::line(
                            "jobs",
                            &format!("MyGS job {id}: could not record completion: {error:#}"),
                        ),
                    }
                    break;
                }
                Ok(Outcome::Stopped) => JobError {
                    retry_after: None,
                    category: ErrorCategory::Internal,
                    code: None,
                    message: "Worker stopped".into(),
                    cause: "worker returned stopped without a stop request".into(),
                    input: None,
                },
                Err(error) => error
                    .downcast::<JobError>()
                    .unwrap_or_else(|error| JobError {
                        retry_after: None,
                        category: ErrorCategory::Internal,
                        code: None,
                        message: error.to_string(),
                        cause: format!("{error:#}"),
                        input: None,
                    }),
            };
            mygs_library::log::line(
                "jobs",
                &format!(
                    "MyGS job {id}: {:?}: {}: {}",
                    error.category, error.message, error.cause
                ),
            );
            let now = self.clock.now();
            let recorded = match error.category {
                // A missing extension ends the job; `requeue_failed` resumes it on reinstall.
                ErrorCategory::Temporary
                    // Nor does an uninstall wait: it would go on by itself much later, perhaps
                    // under a running game.
                    if !matches!(kind, JobKind::Extension | JobKind::Uninstall)
                        && error.code.as_deref() != Some(codes::EXTENSION_UNAVAILABLE) =>
                {
                    if !stalled && now.saturating_sub(quiet_since) >= STALL_SECONDS {
                        stalled = true;
                        let _ = self.events.send(JobEvent::Stalled(id.clone()));
                    }
                    let wait = retry_delay(&error, attempt, self.clock.jitter());
                    attempt = attempt.saturating_add(1);
                    let reason = retry_reason(&error.message, wait);
                    let waiting = self.update_with(&mut jobs::lock(&self.state), &id, false, |r| {
                        r.last_error = Some(ErrorCategory::Temporary);
                        r.last_error_code.clone_from(&error.code);
                        r.last_error_input.clone_from(&error.input);
                        r.step = Some(retry_step(r, &error).into());
                        set_phase(
                            r,
                            JobPhase::WaitingRetry {
                                at: now + wait,
                                reason,
                            },
                        );
                    });
                    if let Err(failure) = waiting {
                        mygs_library::log::line(
                            "jobs",
                            &format!("MyGS job {id}: could not record the retry: {failure:#}"),
                        );
                        break;
                    }
                    let mut interrupted = stop.clone();
                    tokio::select! {
                        _ = self.clock.sleep(Duration::from_secs(wait)) => {}
                        _ = interrupted.wait_for(|s| *s) => {}
                    }
                    if *stop.borrow() {
                        break;
                    }
                    let running = self.update_with(&mut jobs::lock(&self.state), &id, false, |r| {
                        set_phase(r, JobPhase::Running)
                    });
                    if let Err(failure) = running {
                        mygs_library::log::line(
                            "jobs",
                            &format!("MyGS job {id}: could not record the retry: {failure:#}"),
                        );
                        break;
                    }
                    continue;
                }
                category @ (ErrorCategory::Account
                | ErrorCategory::Storage
                | ErrorCategory::Integrity)
                    // An uninstall fails with its code and is started again from the game:
                    // It never waits for the owner.
                    if !matches!(kind, JobKind::Extension | JobKind::Uninstall) =>
                {
                    self.update_with(&mut jobs::lock(&self.state), &id, false, |r| {
                        r.last_error = Some(category);
                        r.last_error_code.clone_from(&error.code);
                        r.last_error_input.clone_from(&error.input);
                        set_phase(
                            r,
                            JobPhase::NeedsOwner {
                                category,
                                fix: error.message.clone(),
                            },
                        );
                    })
                    .map(|_| {
                        let _ = self.events.send(JobEvent::NeedsOwner(id.clone()));
                    })
                }
                category => self
                    .update_checkpoint(&mut jobs::lock(&self.state), &id, false, |r| {
                        r.last_error = Some(category);
                        r.last_error_code.clone_from(&error.code);
                        r.last_error_input.clone_from(&error.input);
                        r.phase = JobPhase::Failed;
                        r.status = error.message.clone();
                    })
                    .map(drop),
            };
            if let Err(failure) = recorded {
                mygs_library::log::line(
                    "jobs",
                    &format!("MyGS job {id}: could not record the failure: {failure:#}"),
                );
            }
            break;
        }
        drop(permit);
        {
            let mut state = jobs::lock(&self.state);
            if state.runs[&id].capacity_pause.is_some()
                && state.records.get(&id).is_some_and(|r| {
                    matches!(r.phase, JobPhase::Running | JobPhase::WaitingRetry { .. })
                })
            {
                if let Err(error) = self.update_checkpoint(&mut state, &id, false, |r| {
                    set_halt(r, JobPhase::Queued, Some(true));
                    r.status = CAPACITY_WAIT.into();
                }) {
                    mygs_library::log::line(
                        "jobs",
                        &format!("MyGS job {id}: could not record the stop: {error:#}"),
                    );
                }
            } else if extension_stopped {
                // Record the final halt and remove the run under the same lock.
                self.record_extension_stop(&mut state, &id);
            }
            // A stop, also the host's exit, records no phase here.
            self.save_progress(&mut state, &id);
            state.runs.remove(&id);
            if state
                .records
                .get(&id)
                .is_some_and(|r| r.kind == JobKind::Extension && r.phase.finished())
            {
                self.prune(&mut state);
            }
        }
        let _ = done.send(true);
        self.schedule();
    }
}

#[path = "transfers_files.rs"]
mod files;
#[path = "transfers_sweep.rs"]
mod sweep;
#[cfg(test)]
#[path = "transfers_tests.rs"]
mod tests;
