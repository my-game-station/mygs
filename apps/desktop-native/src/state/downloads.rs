//! Downloads: host job records as the Downloads section shows them (`lib/jobs.ts`), the
//! game a job belongs to (`installation.ts` `gameForJob`, `downloadLookup`) and the page's
//! logic (`views/downloads/DownloadsPage.svelte`, `state/notices.ts` `readJobs`): reads,
//! row actions, the Clear question and reordering. Every call is a [`Request`] with the web
//! app's op name; the view runs it and hands the reply back to [`Downloads::reply`]. No
//! iced types.
mod activity;
pub use activity::activity;
mod drag;
pub mod finishes;
mod reorder_motion;
use crate::i18n::{Language, tr, tr_with};
use crate::state::game_page::store_game_id;
use crate::state::launch::Failure;
use crate::state::play_record::ago;
use crate::state::recomp_changes::Changes;
use crate::state::titles::Game;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// The kind of an emulator release install (`extensions.install_release`).
pub const EXTENSION_INSTALL: &str = "extension-install";
/// The Downloads kinds before hosts served categories.
pub const DOWNLOAD_KINDS: [&str; 6] = [
    "download",
    "update",
    "verify",
    "repair",
    "tool_install",
    EXTENSION_INSTALL,
];
/// What the Downloads page lists.
pub const DOWNLOAD_CATEGORIES: [&str; 2] = ["downloads", "background"];
/// Every category, for a paired host's whole list.
pub const JOB_CATEGORIES: [&str; 3] = ["downloads", "game", "background"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    pub done: Option<f64>,
    pub total: Option<f64>,
    pub fraction: Option<f64>,
    pub bytes_per_second: Option<f64>,
    pub eta_seconds: Option<f64>,
}

/// One host job record (`JobRecord`), kept only as far as it is well formed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Job {
    pub id: String,
    pub kind: String,
    pub store: String,
    pub game_id: Option<String>,
    pub title: Option<String>,
    pub updated: f64,
    pub order: f64,
    /// `phase.state`.
    pub state: String,
    /// `waiting_retry`: when, and why.
    pub retry_at: f64,
    pub reason: String,
    /// `needs_owner`: what the owner should do.
    pub fix: String,
    pub status: String,
    pub progress: Progress,
    pub last_error_code: Option<String>,
    /// The input an extension job refused (`input-invalid`).
    pub last_error_input: Option<String>,
    pub category: Option<String>,
    /// `stage.word` and `stage.unit` of an extension job.
    pub stage_word: Option<String>,
    pub step: Option<String>,
    pub stage_unit: Option<String>,
    /// The extension job's description (`ExtensionJob`), as the host sent it.
    pub extension: Option<Value>,
    pub payload: Value,
    /// What the owner is asked about: only while the job waits, for a finished one keeps its
    /// old code.
    pub changes: Option<Changes>,
    /// The paired host that lists the job; `None` on this device's host.
    pub host_id: Option<String>,
    /// The host refuses these from this device (`may`, only in a paired host's list).
    pub no_resume: bool,
    pub no_pause: bool,
}

fn num(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite() && *v >= 0.0)
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

impl Job {
    /// A host record, or `None` without an id and a phase.
    pub fn from_value(raw: &Value) -> Option<Job> {
        let id = raw["id"].as_str()?.to_owned();
        let state = raw["phase"]["state"].as_str()?.to_owned();
        let p = &raw["progress"];
        let changes = (state == "needs_owner").then(|| Changes::read(&raw["changes"]));
        Some(Job {
            id,
            kind: raw["kind"].as_str().unwrap_or_default().to_owned(),
            store: raw["store"].as_str().unwrap_or_default().to_owned(),
            game_id: text(&raw["game_id"]),
            title: text(&raw["title"]),
            updated: raw["updated"].as_f64().unwrap_or(0.0),
            order: raw["order"].as_f64().unwrap_or(0.0),
            state,
            retry_at: raw["phase"]["at"].as_f64().unwrap_or(0.0),
            reason: raw["phase"]["reason"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            fix: raw["phase"]["fix"].as_str().unwrap_or_default().to_owned(),
            status: raw["status"].as_str().unwrap_or_default().to_owned(),
            progress: Progress {
                done: num(&p["done"]),
                total: num(&p["total"]),
                fraction: num(&p["fraction"]),
                bytes_per_second: num(&p["bytes_per_second"]),
                eta_seconds: num(&p["eta_seconds"]),
            },
            last_error_code: text(&raw["last_error_code"]),
            last_error_input: text(&raw["last_error_input"]),
            category: text(&raw["category"]),
            stage_word: text(&raw["stage"]["word"]),
            step: text(&raw["step"]).filter(|s| !s.is_empty()),
            stage_unit: text(&raw["stage"]["unit"]),
            extension: raw["extension"]
                .is_object()
                .then(|| raw["extension"].clone()),
            payload: raw["payload"].clone(),
            changes: changes.flatten(),
            host_id: None,
            no_resume: raw["may"]["resume"] == false,
            no_pause: raw["may"]["pause"] == false,
        })
    }

    /// Whether the host takes this action from this device. Resume, Retry and a yes to a changed
    /// release all resume the job; Cancel is always taken.
    pub fn allows(&self, action: &str) -> bool {
        match action {
            "resume" | "retry" | "review" => !self.no_resume,
            "pause" => !self.no_pause,
            _ => true,
        }
    }

    /// `jobHost`: the host that lists the job.
    pub fn host(&self) -> &str {
        self.host_id.as_deref().unwrap_or("local")
    }

    /// The row's identity across hosts (`rowKey`).
    pub fn key(&self) -> String {
        format!("{}:{}", self.host(), self.id)
    }

    pub fn step(&self) -> Option<&str> {
        match self.state.as_str() {
            "running" | "queued" | "waiting_retry" => self.step.as_deref(),
            _ => None,
        }
    }

    pub fn finished(&self) -> bool {
        matches!(self.state.as_str(), "completed" | "failed" | "cancelled")
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub bytes_per_second: f64,
    pub active: f64,
    pub free_space: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub jobs: Vec<Job>,
    pub summary: Summary,
}

/// `normalizeSnapshot`: a host reply, kept only as far as it is well formed.
pub fn normalize_snapshot(raw: &Value) -> Snapshot {
    let s = &raw["summary"];
    Snapshot {
        jobs: raw["jobs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Job::from_value)
            .collect(),
        summary: Summary {
            bytes_per_second: num(&s["bytes_per_second"]).unwrap_or(0.0),
            active: num(&s["active"]).unwrap_or(0.0),
            free_space: num(&s["free_space"]),
        },
    }
}

/// `formatBytes` (the short form): "512 B", "1.5 KB", "5 GB".
pub fn format_bytes(bytes: f64) -> String {
    size_label(bytes, false)
}
pub fn size_label(bytes: f64, fixed: bool) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let (mut value, mut unit) = (bytes, 0);
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let amount = if unit == 0 {
        value.round()
    } else {
        (value * 10.0).round() / 10.0
    };
    if fixed && unit != 0 {
        format!("{amount:.1} {}", UNITS[unit])
    } else {
        format!("{amount} {}", UNITS[unit])
    }
}

pub fn format_speed(value: Option<f64>) -> String {
    match value {
        Some(v) if v > 0.0 => format!("{}/s", format_bytes(v)),
        _ => String::new(),
    }
}

pub fn format_eta(seconds: Option<f64>) -> String {
    let Some(seconds) = seconds.filter(|s| s.is_finite() && *s >= 0.0) else {
        return String::new();
    };
    if seconds < 60.0 {
        return tr_with("{n} s left", &[("n", &seconds.ceil())]);
    }
    let minutes = (seconds / 60.0).ceil() as u64;
    if minutes < 60 {
        tr_with("{n} min left", &[("n", &minutes)])
    } else if minutes.is_multiple_of(60) {
        tr_with("{n} h left", &[("n", &(minutes / 60))])
    } else {
        tr_with(
            "{h} h {m} min left",
            &[("h", &(minutes / 60)), ("m", &(minutes % 60))],
        )
    }
}

pub fn size_text(p: &Progress) -> String {
    let Some(done) = p.done else {
        return String::new();
    };
    match p.total {
        Some(total) if total > 0.0 => tr_with(
            "{done} of {total}",
            &[
                ("done", &format_bytes(done)),
                ("total", &format_bytes(total)),
            ],
        ),
        _ => format_bytes(done),
    }
}

pub fn quantity_text(job: &Job) -> String {
    let unit = job.stage_unit.as_deref();
    if unit == Some("bytes") || (job.kind != "extension" && unit.is_none()) {
        return size_text(&job.progress);
    }
    // A setup counts in parts of its whole: the percentage says it.
    if unit.is_none() && is_setup(job) {
        return String::new();
    }
    let Some(done) = job.progress.done else {
        return String::new();
    };
    let count = match job.progress.total {
        Some(total) if total > 0.0 => {
            tr_with("{done} of {total}", &[("done", &done), ("total", &total)])
        }
        _ => done.to_string(),
    };
    match unit {
        Some(unit) => format!("{count} {unit}"),
        None => count,
    }
}

/// 0 to 1, or `None` when the host cannot tell (an indeterminate bar).
pub fn progress_fraction(p: &Progress) -> Option<f64> {
    let value = p.fraction.or(match (p.done, p.total) {
        (Some(done), Some(total)) if total != 0.0 => Some(done / total),
        _ => None,
    })?;
    value.is_finite().then(|| value.clamp(0.0, 1.0))
}

pub fn status_line(summary: &Summary) -> String {
    let mut parts = Vec::new();
    if summary.active > 0.0 {
        if summary.bytes_per_second > 0.0 {
            parts.push(format_speed(Some(summary.bytes_per_second)));
        }
        parts.push(tr_with("{n} active", &[("n", &summary.active)]));
    } else {
        parts.push(tr("No active downloads").to_owned());
    }
    if let Some(free) = summary.free_space {
        parts.push(tr_with("{size} free", &[("size", &format_bytes(free))]));
    }
    parts.join(" · ")
}

/// A game's setup (`game.build`).
pub fn is_setup(job: &Job) -> bool {
    job.kind == "extension"
        && job
            .extension
            .as_ref()
            .is_some_and(|e| matches!(e["item"].as_str(), Some("build" | "rebuild")))
}

/// `jobCategory`: game maintenance stays on the game even when the host assigns a category.
pub fn job_category(job: &Job) -> &'static str {
    if matches!(
        job.kind.as_str(),
        "uninstall" | "move" | "import" | "cloud_upload"
    ) {
        return "game";
    }
    if let Some(category) = JOB_CATEGORIES
        .iter()
        .find(|c| job.category.as_deref() == Some(**c))
    {
        return category;
    }
    if DOWNLOAD_KINDS.contains(&job.kind.as_str()) {
        "downloads"
    } else {
        "game"
    }
}

pub fn download_jobs(jobs: &[Job]) -> Vec<Job> {
    jobs.iter()
        .filter(|job| DOWNLOAD_CATEGORIES.contains(&job_category(job)))
        .cloned()
        .collect()
}

/// `downloadSummary`: earlier hosts ignored category filters when they counted running jobs.
pub fn download_summary(snapshot: &Snapshot) -> Summary {
    let listed = download_jobs(&snapshot.jobs);
    if listed.len() == snapshot.jobs.len() {
        return snapshot.summary.clone();
    }
    let running: Vec<&Job> = listed.iter().filter(|j| j.state == "running").collect();
    Summary {
        active: running.len() as f64,
        bytes_per_second: running
            .iter()
            .map(|j| j.progress.bytes_per_second.unwrap_or(0.0))
            .sum(),
        free_space: snapshot.summary.free_space,
    }
}

/// `withoutRemoved`: without the finished rows of a game that was uninstalled afterwards, so
/// "Installed" never stands beside a game that is no longer there.
pub fn without_removed(jobs: &[Job]) -> Vec<Job> {
    let mut removed: HashMap<(String, String, String), f64> = HashMap::new();
    for job in jobs {
        let Some(game) = &job.game_id else { continue };
        if job.kind == "uninstall" && job.state == "completed" {
            let at = removed
                .entry((job.host().to_owned(), job.store.clone(), game.clone()))
                .or_insert(job.updated);
            *at = at.max(job.updated);
        }
    }
    jobs.iter()
        .filter(|job| {
            let Some(game) = &job.game_id else {
                return true;
            };
            if !job.finished() || job.kind == "uninstall" {
                return true;
            }
            removed
                .get(&(job.host().to_owned(), job.store.clone(), game.clone()))
                .is_none_or(|at| job.updated > *at)
        })
        .cloned()
        .collect()
}

fn wait(seconds: f64) -> String {
    if seconds < 60.0 {
        return tr_with("{n} s", &[("n", &seconds.ceil())]);
    }
    let minutes = (seconds / 60.0).ceil();
    if minutes < 60.0 {
        tr_with("{m} min", &[("m", &minutes)])
    } else {
        tr_with("{h} h", &[("h", &(minutes / 60.0).round())])
    }
}

/// `stateText`: the state in plain words. `now` is epoch seconds.
pub fn state_text(job: &Job, now: f64) -> String {
    if let Some(step) = job.step() {
        return step.to_owned();
    }
    match job.state.as_str() {
        "queued" => tr("Queued").into(),
        "running" => {
            if job.kind == "extension" {
                return job.stage_word.clone().unwrap_or_else(|| job.status.clone());
            }
            // An emulator install downloads, checks the package, then swaps it in.
            if job.kind == EXTENSION_INSTALL {
                let status = job.status.to_lowercase();
                for step in ["checking", "installing"] {
                    if status.starts_with(step) {
                        return format!("{}{}", step[..1].to_uppercase(), &step[1..]);
                    }
                }
            }
            match job.kind.as_str() {
                "verify" | "repair" => tr("Verifying"),
                "cloud_upload" => tr("Uploading"),
                "import" => tr("Importing"),
                "move" => tr("Moving"),
                "uninstall" => tr("Uninstalling"),
                _ if job.status.to_lowercase().starts_with("verif") => tr("Verifying"),
                _ => tr("Downloading"),
            }
            .into()
        }
        "paused_by_user" => tr("Paused").into(),
        "paused_while_playing" => tr("Paused while playing").into(),
        "waiting_retry" => {
            // The host's reason may already carry the time ("..., retrying in 2 min").
            if job.reason.to_lowercase().contains("retrying") {
                return job.reason.clone();
            }
            let time = (job.retry_at > now).then(|| wait(job.retry_at - now));
            let reason = &job.reason;
            match (reason.is_empty(), time) {
                (true, None) => tr("Retrying").into(),
                (true, Some(time)) => tr_with("Retrying in {time}", &[("time", &time)]),
                (false, None) => tr_with("Retrying: {reason}", &[("reason", reason)]),
                (false, Some(time)) => tr_with(
                    "Retrying: {reason} in {time}",
                    &[("reason", reason), ("time", &time)],
                ),
            }
        }
        "needs_owner" if job.fix.is_empty() => tr("Needs you").into(),
        "needs_owner" => tr_with("Needs you: {what}", &[("what", &job.fix)]),
        "completed" => tr("Completed").into(),
        "failed" => tr("Failed").into(),
        "cancelled" => tr("Cancelled").into(),
        _ => job.status.clone(),
    }
}

/// Jobs that are not finished: queued, running, paused, retrying or waiting for the owner.
pub fn active_job_count(jobs: &[Job]) -> usize {
    jobs.iter().filter(|job| !job.finished()).count()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Groups {
    pub now: Vec<Job>,
    pub queued: Vec<Job>,
    pub finished: Vec<Job>,
}

/// The latest finished record per host, store, kind and game (its id, else its title).
fn latest_finished(jobs: &[Job]) -> Vec<Job> {
    let mut kept = Vec::new();
    let mut latest: Vec<(Value, Job)> = Vec::new();
    for job in jobs.iter().filter(|j| j.finished()) {
        let game = job.game_id.clone().or_else(|| {
            (job.kind != "extension")
                .then(|| job.title.clone())
                .flatten()
        });
        if game.is_none() && job.extension.is_none() {
            kept.push(job.clone());
            continue;
        }
        let item = job
            .extension
            .as_ref()
            .map_or(Value::Null, |e| e["item"].clone());
        let key = json!([job.host(), job.store, job.kind, game, item]);
        match latest.iter_mut().find(|(k, _)| *k == key) {
            Some((_, other)) => {
                if job.updated > other.updated
                    || (job.updated == other.updated && job.order > other.order)
                {
                    *other = job.clone();
                }
            }
            None => latest.push((key, job.clone())),
        }
    }
    kept.extend(latest.into_iter().map(|(_, job)| job));
    kept
}

/// `groupJobs`: Downloading now (started and not done), Queued, Finished (newest first, the
/// latest per store, kind and game).
pub fn group_jobs(jobs: &[Job]) -> Groups {
    let by_order = |a: &Job, b: &Job| a.order.total_cmp(&b.order);
    let mut now: Vec<Job> = jobs
        .iter()
        .filter(|j| !j.finished() && j.state != "queued")
        .cloned()
        .collect();
    now.sort_by(by_order);
    let mut queued: Vec<Job> = jobs
        .iter()
        .filter(|j| j.state == "queued")
        .cloned()
        .collect();
    queued.sort_by(by_order);
    let mut finished = latest_finished(jobs);
    finished.sort_by(|a, b| b.updated.total_cmp(&a.updated));
    Groups {
        now,
        queued,
        finished,
    }
}

/// `reorderTarget`: the `jobs.reorder` request that moves a queued row one place.
pub fn reorder_target(queued: &[Job], id: &str, delta: i32) -> Option<Value> {
    let index = queued.iter().position(|j| j.id == id)? as i64;
    let target = index + i64::from(delta);
    if target < 0 || target >= queued.len() as i64 {
        return None;
    }
    let before = if delta < 0 { target } else { target + 1 };
    let before = queued.get(before as usize).map(|j| j.id.clone());
    Some(json!({"id": id, "before": before}))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Actions {
    /// `pause`, `resume`, `retry` or `review`.
    pub toggle: Option<&'static str>,
    pub cancel: bool,
    /// Finished rows can be removed from the list one at a time.
    pub clear: bool,
}

pub fn job_actions(job: &Job) -> Actions {
    let a = |toggle: Option<&'static str>, cancel, clear| Actions {
        toggle: toggle.filter(|action| job.allows(action)),
        cancel,
        clear,
    };
    let resumable = job
        .extension
        .as_ref()
        .is_some_and(|e| e["resumable"] == true);
    if job.kind == "extension" && !resumable && !job.finished() {
        return a(None, true, false);
    }
    // An emulator install is short: it is cancelled (before the swap), never paused.
    if job.kind == EXTENSION_INSTALL || job.kind == "uninstall" {
        return if job.finished() {
            a(release_changed(job).then_some("review"), false, true)
        } else {
            a(job.changes.is_some().then_some("review"), true, false)
        };
    }
    match job.state.as_str() {
        "queued" | "running" | "waiting_retry" => a(Some("pause"), true, false),
        "paused_by_user" => a(Some("resume"), true, false),
        "needs_owner" => a(Some("retry"), true, false),
        "paused_while_playing" => a(None, true, false),
        // The host starts a failed or cancelled job again, from what it kept when it can.
        "failed" | "cancelled" => a(Some("retry"), false, true),
        _ => a(None, false, true),
    }
}

/// `coverStatus`'s tone: how a cover and the game page colour a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Running,
    Queued,
    Paused,
    Failed,
}

pub fn tone(job: &Job) -> Tone {
    match job.state.as_str() {
        "failed" | "needs_owner" => Tone::Failed,
        "queued" | "waiting_retry" => Tone::Queued,
        "paused_by_user" | "paused_while_playing" => Tone::Paused,
        _ => Tone::Running,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finished {
    /// `done`, `failed` or `cancelled`.
    pub outcome: &'static str,
    pub word: String,
    /// Why it failed.
    pub reason: String,
    /// How much was downloaded.
    pub size: String,
    pub when: String,
}

impl Finished {
    pub fn detail(&self) -> String {
        let parts = [&*self.reason, &*self.size];
        let parts: Vec<&str> = parts.into_iter().filter(|s| !s.is_empty()).collect();
        parts.join(" · ")
    }
}

/// A typed code (`errors.ts` `word`).
fn code_of(job: &Job) -> Option<&str> {
    job.last_error_code.as_deref().filter(|code| {
        let mut chars = code.chars();
        code.len() <= 64
            && chars.next().is_some_and(|c| c.is_ascii_lowercase())
            && chars.all(|c| c.is_ascii_lowercase() || c == '_' || c == '-')
    })
}

/// A package the host refused after the download, in the app's own words: the row shows these
/// where it would show the host's sentence.
pub fn worded(mut job: Job, language: crate::i18n::Language) -> Job {
    // `update-required` keeps its own short word.
    let install =
        job.kind == EXTENSION_INSTALL && matches!(job.state.as_str(), "failed" | "needs_owner");
    let words = |code: &&str| *code != "update-required" && super::ext_store::known(code);
    if let Some(code) = code_of(&job).filter(|code| install && words(code)) {
        let words = match &job.changes {
            // Exactly the release that was agreed to; it is the installed one that differs.
            Some(changes) if changes.installed => crate::i18n::t(language, "recomp.runs"),
            Some(_) => crate::i18n::t(language, "recomp.changed"),
            None => crate::i18n::t(language, &super::ext_store::code_key(code)),
        };
        job.fix.clone_from(&words);
        job.status = words;
        job.last_error_code = None;
    }
    job
}

/// This device's install that found another release than the one shown: the owner checks it
/// again. A finished or resumed job can keep the code, so the phase counts too.
pub fn release_changed(job: &Job) -> bool {
    job.kind == EXTENSION_INSTALL
        && job.host_id.is_none()
        && job.state == "failed"
        && job.last_error_code.as_deref() == Some(super::ext_store::RELEASE_CHANGED)
}

/// `finishedParts`: how a finished row ended, the word for it, a detail and when.
pub fn finished_parts(language: Language, job: &Job, now: f64) -> Finished {
    let when = ago(crate::i18n::current(), job.updated, now);
    match job.state.as_str() {
        "failed" => {
            let code = code_of(job);
            let reason = if job.kind == "uninstall" {
                finishes::reason(language, job)
            } else if code == Some("update-required") {
                tr("Update required").to_owned()
            } else if code.is_none() && job.status != "Failed" {
                job.status.clone()
            } else {
                String::new()
            };
            let size = if job.progress.done.is_some_and(|d| d > 0.0) {
                quantity_text(job)
            } else {
                String::new()
            };
            Finished {
                outcome: "failed",
                word: tr("Failed").into(),
                reason,
                size,
                when,
            }
        }
        "cancelled" => Finished {
            outcome: "cancelled",
            word: tr("Cancelled").into(),
            reason: String::new(),
            size: String::new(),
            when,
        },
        _ => {
            let bytes = job.progress.total.or(job.progress.done).unwrap_or(0.0);
            let sized =
                matches!(job.kind.as_str(), "download" | "update" | "tool_install") && bytes > 0.0;
            let word = match job.kind.as_str() {
                "download" | "tool_install" | EXTENSION_INSTALL => tr("Installed"),
                "update" => tr("Updated"),
                "verify" => tr("Verified"),
                "repair" => tr("Repaired"),
                _ => tr("Completed"),
            };
            Finished {
                outcome: "done",
                word: word.into(),
                reason: String::new(),
                size: if sized {
                    format_bytes(bytes)
                } else {
                    String::new()
                },
                when,
            }
        }
    }
}

/// A failed job, or one cancelled with its files kept, may still have files on disk; Clear
/// asks before it deletes them.
pub fn holds_data(job: &Job) -> bool {
    match job.state.as_str() {
        "failed" => true,
        "cancelled" => job.payload["keep_data"] != false,
        _ => false,
    }
}

/// `jobRowView`: what a download row shows, apart from what moves with the clock.
#[derive(Clone, Debug, PartialEq)]
pub struct RowView {
    pub running: bool,
    pub busy: bool,
    pub attention: bool,
    pub finished: bool,
    pub fraction: Option<f64>,
    pub percent: String,
    pub title: Option<String>,
    pub word: String,
    pub size: String,
    pub speed: String,
    pub eta: String,
    pub actions: Actions,
    pub toggle_label: &'static str,
    pub state_icon: &'static str,
    pub toggle_icon: &'static str,
}

pub fn row_view(job: &Job, now: f64) -> RowView {
    let state = job.state.as_str();
    let running = state == "running";
    let attention = state == "needs_owner";
    let fraction = progress_fraction(&job.progress);
    let actions = job_actions(job);
    let state_icon = match state {
        "running" => "download",
        "needs_owner" => "circle-alert",
        "queued" => "hourglass",
        "waiting_retry" => "rotate-cw",
        _ => "pause",
    };
    let (toggle_label, toggle_icon) = match actions.toggle {
        Some("resume") => (tr("Resume"), "play"),
        Some("retry") => (tr("Retry"), "rotate-cw"),
        Some("review") => (tr("Review"), "eye"),
        _ => (tr("Pause"), "pause"),
    };
    RowView {
        running,
        busy: job.step().is_some(),
        attention,
        finished: job.finished(),
        fraction,
        percent: match fraction {
            Some(f)
                if matches!(state, "running" | "paused_by_user" | "paused_while_playing")
                    && job.step().is_none() =>
            {
                format!("{}%", (f * 100.0).round())
            }
            _ => String::new(),
        },
        title: job
            .extension
            .as_ref()
            .and_then(|e| e["label"].as_str().map(str::to_owned))
            .or_else(|| job.title.clone()),
        word: state_text(job, now),
        size: quantity_text(job),
        speed: if running {
            format_speed(job.progress.bytes_per_second)
        } else {
            String::new()
        },
        eta: if running {
            format_eta(job.progress.eta_seconds)
        } else {
            String::new()
        },
        actions,
        toggle_label,
        state_icon,
        toggle_icon,
    }
}

/// The emulator and version an install job names (`extensionJob`, without the installed
/// emulators list, which comes with the settings group).
pub fn extension_job(job: &Job) -> Option<(String, String)> {
    if job.kind != EXTENSION_INSTALL {
        return None;
    }
    // The host's record: `payload.extension` is `{id, name, version, tag, channel}`.
    let p = &job.payload;
    let e = if p["extension"].is_object() {
        &p["extension"]
    } else {
        p
    };
    let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let id = Some(s(&e["id"]))
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| s(&p["extension"]));
    let version = s(&e["version"]);
    let title = job.title.clone().unwrap_or_default();
    let bare = (!version.is_empty())
        .then(|| {
            title
                .strip_suffix(&format!(" {version}"))
                .map(str::to_owned)
        })
        .flatten()
        .unwrap_or(title);
    let name = [s(&e["name"]), bare, id]
        .into_iter()
        .find(|n| !n.is_empty())
        .unwrap_or_else(|| tr("Emulator").into());
    Some((name, version))
}

/// The compatibility tool a tool job installs: `proton`, `umu` or `runtime`.
pub fn tool_kind(job: &Job) -> Option<&'static str> {
    if job.kind != "tool_install" {
        return None;
    }
    let kind = job.payload["release"]["kind"].as_str().unwrap_or_default();
    let title = job.title.clone().unwrap_or_default().to_lowercase();
    if kind == "umu" || title.starts_with("umu") {
        Some("umu")
    } else if kind == "proton" || title.contains("proton") {
        Some("proton")
    } else if (!kind.is_empty() && kind != "wine") || title.contains("runtime") {
        // The other kinds the host installs are the Linux runtimes (and Wine, with no cover).
        Some("runtime")
    } else {
        None
    }
}

/// `jobKey`: which game of its host a job names: an emulator game by its id, another by its
/// store and the store's id (`steam:620`). A tool belongs to no game.
fn job_key(job: &Job) -> Option<(bool, &str)> {
    match job.kind.as_str() {
        "extension" => Some((true, job.extension.as_ref()?["game"].as_str()?)),
        "tool_install" => None,
        _ => Some((false, job.game_id.as_deref()?)),
    }
}

/// `jobGameId`: a library game's store and the store's id; `store_id` names its store.
fn game_key(game: &Game, store_id: &dyn Fn(&Game) -> Option<String>) -> Option<String> {
    let id = store_game_id(game)?;
    match game.raw["store"].as_str() {
        Some(store) => Some(format!("{store}:{id}")),
        None => Some(format!("{}:{id}", store_id(game)?)),
    }
}

/// `gameForJob`: the library game a job belongs to (its cover and title).
pub fn game_for_job<'a>(
    job: &Job,
    games: &'a [Game],
    store_id: &dyn Fn(&Game) -> Option<String>,
) -> Option<&'a Game> {
    let (extension, id) = job_key(job)?;
    games.iter().find(|game| {
        game.host_id == job.host()
            && if extension {
                game.id == id
            } else {
                game_key(game, store_id).as_deref() == Some(id)
            }
    })
}

/// `downloadLookup`: the keys of games with a download job that has not finished, or whose
/// newest job failed (it waits for the owner's retry).
pub fn downloading_games(
    jobs: &[Job],
    games: &[Game],
    store_id: &dyn Fn(&Game) -> Option<String>,
) -> HashSet<String> {
    let named: Vec<_> = jobs
        .iter()
        .filter(|job| job_category(job) != "background")
        .filter_map(|job| Some((job, job_key(job)?)))
        .collect();
    if named.is_empty() {
        return HashSet::new();
    }
    // One look at each game for all jobs. The first game with a key has it, as in `game_for_job`.
    let mut found: HashMap<(&str, bool, String), &Game> = HashMap::new();
    for game in games {
        let mut add = |extension, id| {
            found
                .entry((game.host_id.as_str(), extension, id))
                .or_insert(game);
        };
        add(true, game.id.clone());
        if let Some(id) = game_key(game, store_id) {
            add(false, id);
        }
    }
    let mut newest: HashMap<String, &Job> = HashMap::new();
    for (job, (extension, id)) in named {
        let Some(game) = found.get(&(job.host(), extension, id.to_owned())) else {
            continue;
        };
        let slot = newest.entry(game.key()).or_insert(job);
        // An unfinished job wins; else the newest.
        let rank = |j: &Job| (!j.finished(), j.updated, j.order);
        if rank(job).partial_cmp(&rank(slot)) == Some(std::cmp::Ordering::Greater) {
            *slot = job;
        }
    }
    newest
        .into_iter()
        .filter(|(_, job)| !job.finished() || (job.state == "failed" && job.kind != "uninstall"))
        .map(|(key, _)| key)
        .collect()
}

/// What a reply is for.
#[derive(Clone, Debug, PartialEq)]
pub enum Then {
    /// `jobs.list` of this host.
    Listed(String),
    /// A row action or a reorder.
    Acted,
    /// One `jobs.clear`.
    Cleared,
}

/// One bridge call.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub then: Then,
    pub op: &'static str,
    pub payload: Value,
}

/// A row's action (`RowAction`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowAction {
    Pause,
    Resume,
    Retry,
    Cancel,
    Clear,
}

impl RowAction {
    pub fn of(toggle: &str) -> Self {
        match toggle {
            "resume" => RowAction::Resume,
            "retry" => RowAction::Retry,
            _ => RowAction::Pause,
        }
    }
}

/// The page's state: this host's list, the paired hosts' lists and what waits.
#[derive(Clone, Debug, Default)]
pub struct Downloads {
    /// The last job control on this page, for settleFocus after re-entry.
    pub last_control: Option<String>,
    pub finishes: finishes::Finishes,
    pub runtime: Option<(String, bool)>,
    pub polling_runtime: bool,
    pub drag: Option<drag::Drag>,
    pub reorder_motion: reorder_motion::ReorderMotion,
    pending_reorder: Option<Vec<String>>,
    pub local: Snapshot,
    /// Paired hosts' jobs, each with its `host_id`.
    pub remote: Vec<Job>,
    /// This host answered once.
    pub loaded: bool,
    /// The last read of this host failed: "Downloads unavailable".
    pub error: Option<String>,
    pub action_error: Option<String>,
    /// Actions in flight; the rows' buttons wait.
    pub acting: usize,
    /// Clear waits for the owner: these rows may hold files.
    pub clearing: Option<Vec<Job>>,
    /// The Clear question was answered; it closes when its replies are in.
    clearing_sent: bool,
    reading: HashSet<String>,
}

fn message(error: &Value) -> String {
    Failure::from_error(error).message
}

impl Downloads {
    /// Every host's jobs.
    pub fn jobs(&self) -> Vec<Job> {
        self.local
            .jobs
            .iter()
            .chain(&self.remote)
            .cloned()
            .collect()
    }

    /// The page's sections.
    pub fn groups(&self) -> Groups {
        group_jobs(&download_jobs(&without_removed(&self.jobs())))
    }

    pub fn summary(&self) -> Summary {
        download_summary(&self.local)
    }

    /// The Downloads tab's count: this host's unfinished download jobs.
    pub fn active(&self) -> usize {
        active_job_count(&download_jobs(&self.local.jobs))
    }

    /// One read per host, skipping a host whose read is still out: this host's whole list,
    /// a paired host's list of every category. A host no longer listed leaves with its jobs.
    pub fn read(&mut self, hosts: &[String]) -> Vec<Request> {
        self.remote
            .retain(|job| hosts.iter().any(|h| h == job.host()));
        hosts
            .iter()
            .filter(|host| self.reading.insert((*host).clone()))
            .map(|host| Request {
                then: Then::Listed(host.clone()),
                op: "jobs.list",
                payload: if host == "local" {
                    json!({})
                } else {
                    json!({"hostId": host, "categories": JOB_CATEGORIES})
                },
            })
            .collect()
    }

    /// An uninstall of this game was asked of its host, which queued it as job `id`.
    pub fn uninstalling(&mut self, game: String, host: &str, id: &str) {
        let reading = self.reading.contains(host);
        self.finishes.queue(game, host, id, reading);
    }

    fn find(&self, key: &str) -> Option<Job> {
        self.jobs().into_iter().find(|job| job.key() == key)
    }

    fn clear(&mut self, targets: &[Job], delete_data: bool) -> Vec<Request> {
        self.acting += targets.len();
        targets
            .iter()
            .map(|job| Request {
                then: Then::Cleared,
                op: "jobs.clear",
                payload: json!({"id": job.id, "deleteData": delete_data}),
            })
            .collect()
    }

    /// A row's action; nothing while another action runs.
    pub fn act(&mut self, key: &str, action: RowAction) -> Vec<Request> {
        if self.acting > 0 || self.clearing.is_some() {
            return Vec::new();
        }
        let Some(job) = self.find(key) else {
            return Vec::new();
        };
        self.action_error = None;
        let op = match action {
            RowAction::Clear if job.host_id.is_some() => return Vec::new(),
            RowAction::Clear if holds_data(&job) => {
                self.clearing = Some(vec![job]);
                return Vec::new();
            }
            RowAction::Clear => return self.clear(&[job], false),
            RowAction::Pause => "jobs.pause",
            RowAction::Resume | RowAction::Retry => "jobs.resume",
            RowAction::Cancel => "jobs.cancel",
        };
        let mut payload = json!({"id": job.id});
        // At once, keeping the files; an emulator install keeps nothing (the installed
        // version stays as it was).
        if action == RowAction::Cancel {
            payload["keepData"] = json!(job.kind != EXTENSION_INSTALL);
        }
        if let Some(host) = &job.host_id {
            payload["hostId"] = json!(host);
        }
        self.acting += 1;
        vec![Request {
            then: Then::Acted,
            op,
            payload,
        }]
    }

    /// The row that waits for the owner's answer, with what it asks about.
    pub fn changes(&self, key: &str) -> Option<(Job, Changes)> {
        let job = self.find(key)?;
        let changes = job.changes.clone()?;
        Some((job, changes))
    }

    /// The owner's yes for the file shown; nothing when the row no longer waits with it. The
    /// row stops asking at once: until the next list it would ask what was just answered.
    pub fn accept(&mut self, key: &str, file: &str) -> Vec<Request> {
        if self.changes(key).is_none_or(|(_, c)| c.file != file) {
            return Vec::new();
        }
        let mut sent = self.act(key, RowAction::Resume);
        for request in &mut sent {
            request.payload["accept_file"] = json!(file);
            let id = &request.payload["id"];
            for job in self.local.jobs.iter_mut().filter(|j| *id == j.id) {
                job.changes = None;
                job.last_error_code = None;
                job.fix.clear();
            }
        }
        sent
    }

    /// Clear on the Finished section: this host's finished rows, asking first when one may
    /// hold files.
    pub fn clear_finished(&mut self) -> Vec<Request> {
        if self.acting > 0 || self.clearing.is_some() {
            return Vec::new();
        }
        let finished: Vec<Job> = self
            .groups()
            .finished
            .into_iter()
            .filter(|job| job.host_id.is_none())
            .collect();
        if finished.iter().any(holds_data) {
            self.clearing = Some(finished);
            return Vec::new();
        }
        self.action_error = None;
        self.clear(&finished, false)
    }

    /// The downloads whose files Clear would delete, and how many bytes they hold.
    pub fn at_stake(&self) -> (Vec<&Job>, f64) {
        let asked = self.clearing.iter().flatten();
        let jobs: Vec<&Job> = asked.filter(|job| holds_data(job)).collect();
        let bytes = jobs.iter().filter_map(|job| job.progress.done).sum();
        (jobs, bytes)
    }

    /// Whether LT and RT move the row `key`: it waits in this device's queue with others.
    pub fn moves(&self, key: &str) -> bool {
        let queued = self.groups().queued;
        let own = || queued.iter().filter(|job| job.host_id.is_none());
        own().count() > 1 && own().any(|job| job.key() == key)
    }

    /// The Clear question's Delete files: a row never goes with its files kept.
    pub fn confirm_clear(&mut self) -> Vec<Request> {
        if self.acting > 0 || self.clearing_sent {
            return Vec::new();
        }
        let Some(targets) = self.clearing.clone() else {
            return Vec::new();
        };
        self.clearing_sent = true;
        self.action_error = None;
        self.clear(&targets, true)
    }

    /// The Clear question's Back; a question whose files are being deleted stays.
    pub fn close_clear(&mut self) {
        if !self.clearing_sent {
            self.clearing = None;
        }
    }

    /// LT or RT on a queued row of this host: one place up or down.
    pub fn reorder(
        &mut self,
        key: &str,
        delta: i32,
        motion_at: Option<std::time::Instant>,
    ) -> Vec<Request> {
        if self.acting > 0 {
            return Vec::new();
        }
        let queued: Vec<Job> = self
            .groups()
            .queued
            .into_iter()
            .filter(|job| job.host_id.is_none())
            .collect();
        let Some(from) = queued.iter().position(|job| job.key() == key) else {
            return Vec::new();
        };
        let Some(payload) = reorder_target(&queued, &queued[from].id, delta) else {
            return Vec::new();
        };
        if let Some(at) = motion_at {
            let mut order: Vec<_> = queued.into_iter().map(|job| job.id).collect();
            let to = from.saturating_add_signed(delta as isize);
            self.reorder_motion.reorder(&order, from, to, at, false);
            let id = order.remove(from);
            order.insert(to, id);
            self.pending_reorder = Some(order);
        }
        self.acting += 1;
        vec![Request {
            then: Then::Acted,
            op: "jobs.reorder",
            payload,
        }]
    }

    /// A reply; an action's last reply reads the lists again.
    pub fn reply(
        &mut self,
        then: Then,
        result: Result<Value, Value>,
        hosts: &[String],
    ) -> Vec<Request> {
        if matches!(&then, Then::Listed(host) if host == "local" && self.acting == 0)
            || then == Then::Acted
                && (result.is_err()
                    || self
                        .pending_reorder
                        .as_ref()
                        .is_some_and(|order| *order == self.local_order()))
        {
            self.pending_reorder = None;
        }
        match then {
            Then::Listed(host) => {
                self.reading.remove(&host);
                match (host == "local", result) {
                    (true, Ok(reply)) => {
                        self.local = normalize_snapshot(&reply);
                        self.error = None;
                        self.loaded = true;
                    }
                    (true, Err(error)) => {
                        self.error = Some(message(&error));
                        self.loaded = true;
                    }
                    (false, Ok(reply)) => {
                        self.remote.retain(|job| job.host() != host);
                        self.remote
                            .extend(normalize_snapshot(&reply).jobs.into_iter().map(|job| Job {
                                host_id: Some(host.clone()),
                                // Only its own device can answer.
                                changes: None,
                                ..job
                            }));
                    }
                    // A slow or offline peer keeps the rows it last listed.
                    (false, Err(_)) => {}
                }
                Vec::new()
            }
            Then::Acted | Then::Cleared => {
                self.acting = self.acting.saturating_sub(1);
                if let Err(error) = result {
                    self.action_error.get_or_insert_with(|| message(&error));
                }
                if self.acting > 0 {
                    return Vec::new();
                }
                if then == Then::Cleared && self.clearing_sent {
                    self.clearing = None;
                    self.clearing_sent = false;
                }
                self.read(hosts)
            }
        }
    }
}

#[cfg(test)]
mod tests;
