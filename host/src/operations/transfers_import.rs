//! One-time import (M2): the job stores the Steam service, the Epic service and the tool
//! manager kept before the host registry become registry records once. Interrupted jobs are
//! queued again with their progress, paused ones stay paused, finished ones become history.
//! The original files stay untouched, so a rollback still reads them; a marker in the jobs
//! directory prevents a second import. A damaged store is logged once and skipped.
use super::jobs;
use super::transfers::{FINISHED_LIMIT, status};
use anyhow::{Result, ensure};
use mygs_downloads::{JobKind, JobPhase, JobRecord, Progress, RequestKind};
use serde::de::DeserializeOwned;
use serde_json::json;
use std::{
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

pub const MARKER: &str = "import.done";
const STORE_LIMIT: u64 = 32 * 1024 * 1024;

/// Where the old job stores live.
pub struct Sources {
    /// `<config>/mygs/steam/jobs.json`
    pub steam: PathBuf,
    /// `<config>/mygs/epic/jobs.json`
    pub epic: PathBuf,
    /// `<data>/mygs/runtimes/.jobs/` (one file per job)
    pub tools: PathBuf,
}

fn log(message: &str) {
    mygs_library::log::line("jobs", &format!("MyGS jobs import: {message}"));
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let file = match std::fs::OpenOptions::new()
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
        metadata.is_file() && metadata.len() <= STORE_LIMIT,
        "not a bounded regular file"
    );
    let mut bytes = Vec::new();
    file.take(STORE_LIMIT + 1).read_to_end(&mut bytes)?;
    Ok(Some(serde_json::from_slice(&bytes)?))
}

fn phase(state: &str) -> Option<JobPhase> {
    Some(match state {
        "queued" | "running" => JobPhase::Queued,
        "paused" => JobPhase::PausedByUser,
        "completed" => JobPhase::Completed,
        "failed" => JobPhase::Failed,
        "cancelled" => JobPhase::Cancelled,
        _ => return None,
    })
}

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id != MARKER
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && !id.starts_with('.')
}

fn fraction(percent: Option<f64>) -> Option<f64> {
    percent
        .filter(|p| p.is_finite())
        .map(|p| (p / 100.0).clamp(0.0, 1.0))
}

struct Old {
    id: String,
    kind: JobKind,
    store: &'static str,
    game_id: Option<String>,
    title: Option<String>,
    state: String,
    message: Option<String>,
    progress: Progress,
    payload: serde_json::Value,
}

fn record(old: Old, now: u64) -> Option<JobRecord> {
    let phase = phase(&old.state)?;
    let status = match (&phase, old.message) {
        (JobPhase::Failed, Some(message)) if !message.is_empty() => message,
        _ => status(old.kind, &phase, None),
    };
    Some(JobRecord {
        id: if safe_id(&old.id) {
            old.id
        } else {
            uuid::Uuid::new_v4().to_string()
        },
        kind: old.kind,
        store: old.store.into(),
        game_id: old.game_id,
        title: old.title,
        cover: None,
        created: now,
        updated: now,
        order: 0,
        phase,
        history: vec![(now, status.clone())],
        status,
        progress: old.progress,
        last_error: None,
        last_error_code: None,
        last_error_input: None,
        payload: old.payload,
        stage: None,
        extension: None,
        step: None,
    })
}

fn steam(stored: mygs_store_steam::StoredJob, now: u64) -> Option<JobRecord> {
    let job = stored.job;
    let kind = match job.kind.as_str() {
        "install" => JobKind::Download,
        "update" => JobKind::Update,
        "verify" => JobKind::Verify,
        "uninstall" => JobKind::Uninstall,
        "import" => JobKind::Import,
        _ => return None,
    };
    record(
        Old {
            id: job.id,
            kind,
            // One-time import of the job files Steam and Epic kept before the registry (M2).
            store: "steam",
            game_id: Some(format!("steam:{}", job.app_id)),
            title: Some(job.app_name).filter(|name| *name != job.app_id && !name.is_empty()),
            state: job.state,
            message: job.message,
            progress: Progress {
                done: job.downloaded_bytes,
                total: job.total_bytes,
                fraction: fraction(job.progress),
                ..Progress::default()
            },
            payload: json!({
                "operation": job.kind,
                "appId": job.app_id,
                "request": stored.payload,
                "automatic": stored.automatic,
            }),
        },
        now,
    )
}

fn epic(stored: mygs_store_epic::StoredJob, now: u64) -> Option<JobRecord> {
    let job = stored.job;
    let mut spec = stored.spec;
    spec.automatic |= stored.request_kind == RequestKind::Automatic;
    let kind = match spec.kind.as_str() {
        "install" => JobKind::Download,
        "update" => JobKind::Update,
        "repair" => JobKind::Repair,
        "uninstall" => JobKind::Uninstall,
        _ => return None,
    };
    record(
        Old {
            id: job.id,
            kind,
            // One-time import of the job files Steam and Epic kept before the registry (M2).
            store: "epic",
            game_id: Some(format!("epic:{}", spec.app_name)),
            title: None,
            state: job.state,
            message: job.message,
            progress: Progress {
                fraction: fraction(job.progress),
                ..Progress::default()
            },
            payload: serde_json::to_value(&spec).ok()?,
        },
        now,
    )
}

fn tool(stored: mygs_runners::StoredToolJob, now: u64) -> Option<JobRecord> {
    let job = stored.job;
    let state = serde_json::to_value(job.state).ok()?.as_str()?.to_owned();
    let size = stored.release.size;
    record(
        Old {
            id: job.id,
            kind: JobKind::ToolInstall,
            store: mygs_runners::TOOL_STORE,
            game_id: None,
            title: Some(job.app_name).filter(|name| !name.is_empty()),
            state,
            message: job.message,
            progress: Progress {
                done: (job.bytes_downloaded > 0).then_some(job.bytes_downloaded),
                total: (size > 0).then_some(size),
                fraction: fraction(job.progress),
                ..Progress::default()
            },
            payload: json!({
                "release": stored.release,
                "automatic": job.request_kind == RequestKind::Automatic,
            }),
        },
        now,
    )
}

/// The old records, unfinished ones first kept in full, then the newest finished ones up to
/// the registry's history limit. Each damaged store or file is logged once and skipped.
fn collect(sources: &Sources, now: u64) -> Vec<JobRecord> {
    let mut records = Vec::new();
    match read::<Vec<mygs_store_steam::StoredJob>>(&sources.steam) {
        Ok(jobs) => records.extend(jobs.into_iter().flatten().filter_map(|j| steam(j, now))),
        Err(error) => log(&format!("skipped the Steam job list: {error:#}")),
    }
    match read::<Vec<mygs_store_epic::StoredJob>>(&sources.epic) {
        Ok(jobs) => records.extend(jobs.into_iter().flatten().filter_map(|j| epic(j, now))),
        Err(error) => log(&format!("skipped the Epic job list: {error:#}")),
    }
    let mut files = match std::fs::read_dir(&sources.tools) {
        Ok(entries) => entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|x| x == "json"))
            .take(1024)
            .collect::<Vec<_>>(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(error) => {
            log(&format!("skipped the tool jobs: {error:#}"));
            vec![]
        }
    };
    files.sort();
    for path in files {
        match read::<mygs_runners::StoredToolJob>(&path) {
            Ok(Some(job)) => records.extend(tool(job, now)),
            Ok(None) => {}
            Err(error) => log(&format!(
                "skipped tool job {}: {error:#}",
                path.file_name().unwrap_or_default().to_string_lossy()
            )),
        }
    }
    let finished = records.iter().filter(|r| r.phase.finished()).count();
    let mut drop = finished.saturating_sub(FINISHED_LIMIT);
    records.retain(|r| {
        if drop > 0 && r.phase.finished() {
            drop -= 1;
            return false;
        }
        true
    });
    records
}

/// Imports once into the registry directory `root`; returns how many records it wrote.
/// Records whose id already exists are kept as they are. The marker is written only once
/// every record is, so an interrupted import completes at the next start.
pub fn import(root: &Path, sources: &Sources, now: u64) -> usize {
    let marker = root.join(MARKER);
    if std::fs::symlink_metadata(&marker).is_ok() {
        return 0;
    }
    let mut order = existing_order(root);
    let mut written = 0;
    let mut complete = true;
    for mut record in collect(sources, now) {
        let path = root.join(format!("{}.json", record.id));
        if std::fs::symlink_metadata(&path).is_ok() {
            continue;
        }
        order += 1;
        record.order = order;
        match jobs::persist(&path, &record) {
            Ok(()) => written += 1,
            Err(error) => {
                complete = false;
                log(&format!("could not write job {}: {error:#}", record.id));
            }
        }
    }
    if complete
        && let Err(error) = jobs::persist(
            &marker,
            &json!({"version": 1, "imported": written, "at": now}),
        )
    {
        log(&format!("could not record the import: {error:#}"));
    }
    if written > 0 {
        log(&format!("imported {written} jobs"));
    }
    written
}

fn existing_order(root: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| {
            jobs::read(&e.path())
                .ok()
                .flatten()
                .and_then(|v| v["order"].as_u64())
        })
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operations::transfers::{Registry, SystemClock};
    use mygs_downloads::{JobStatus, Settings};
    use std::{fs, sync::Arc};

    fn steam_job(id: &str, app: &str, kind: &str, state: &str) -> mygs_store_steam::StoredJob {
        mygs_store_steam::StoredJob {
            job: mygs_store_steam::DownloadJob {
                id: id.into(),
                app_id: app.into(),
                app_name: app.into(),
                source: "steam".into(),
                kind: kind.into(),
                state: state.into(),
                progress: Some(40.0),
                message: Some(if state == "failed" {
                    "Steam could not complete this operation".into()
                } else {
                    "Downloading game files".into()
                }),
                downloaded_bytes: Some(400),
                total_bytes: Some(1000),
                bytes_per_second: Some(10.0),
                eta_seconds: Some(60.0),
            },
            payload: json!({"appId": app, "installDir": "/games/Steam/common/x", "language": "english"}),
            automatic: false,
        }
    }

    fn epic_job(id: &str, app: &str, kind: &str, state: &str) -> mygs_store_epic::StoredJob {
        mygs_store_epic::StoredJob {
            job: mygs_store_epic::DownloadJob {
                id: id.into(),
                app_name: app.into(),
                kind: kind.into(),
                state: state.into(),
                progress: Some(25.0),
                message: None,
            },
            spec: mygs_store_epic::JobSpec {
                app_name: app.into(),
                kind: kind.into(),
                install_dir: Some("/games/Epic".into()),
                platform: Some("Windows".into()),
                target_version: None,
                automatic: false,
            },
            request_kind: RequestKind::User,
        }
    }

    fn tool_job(id: &str, state: JobStatus) -> mygs_runners::StoredToolJob {
        mygs_runners::StoredToolJob {
            job: mygs_runners::ToolJob {
                id: id.into(),
                app_name: "proton GE-Proton9-1".into(),
                kind: "runtime-install".into(),
                package_kind: "proton".into(),
                version: "GE-Proton9-1".into(),
                state,
                progress: Some(50.0),
                bytes_downloaded: 50,
                message: None,
                manual_paused: state == JobStatus::Paused,
                pause_reasons: vec![],
                active: false,
                request_kind: RequestKind::Automatic,
            },
            release: mygs_runners::Release {
                kind: "proton".into(),
                version: "GE-Proton9-1".into(),
                name: "GE-Proton9-1.tar.gz".into(),
                url: "https://github.com/GloriousEggroll/proton-ge-custom/releases/download/GE-Proton9-1/GE-Proton9-1.tar.gz".into(),
                size: 100,
                digest: None,
                checksum_url: None,
                published: None,
            },
        }
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        sources: Sources,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let sources = Sources {
            steam: dir.path().join("config/mygs/steam/jobs.json"),
            epic: dir.path().join("config/mygs/epic/jobs.json"),
            tools: dir.path().join("data/mygs/runtimes/.jobs"),
        };
        for path in [&sources.steam, &sources.epic] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        fs::create_dir_all(&sources.tools).unwrap();
        let steam = ["queued", "running", "paused", "failed", "completed"]
            .iter()
            .enumerate()
            .map(|(n, state)| {
                steam_job(
                    &format!("steam-{state}"),
                    &format!("{}", 10 + n),
                    "install",
                    state,
                )
            })
            .collect::<Vec<_>>();
        fs::write(&sources.steam, serde_json::to_vec(&steam).unwrap()).unwrap();
        let epic = ["queued", "running", "paused", "failed", "cancelled"]
            .iter()
            .map(|state| {
                epic_job(
                    &format!("epic-{state}"),
                    &format!("App{state}"),
                    "install",
                    state,
                )
            })
            .collect::<Vec<_>>();
        fs::write(&sources.epic, serde_json::to_vec(&epic).unwrap()).unwrap();
        for (id, state) in [
            ("tool-running", JobStatus::Running),
            ("tool-done", JobStatus::Completed),
        ] {
            fs::write(
                sources.tools.join(format!("{id}.json")),
                serde_json::to_vec_pretty(&tool_job(id, state)).unwrap(),
            )
            .unwrap();
        }
        Fixture {
            root: dir.path().join("data/mygs/jobs"),
            _dir: dir,
            sources,
        }
    }

    fn snapshot(sources: &Sources) -> Vec<Vec<u8>> {
        let mut files = vec![
            fs::read(&sources.steam).unwrap(),
            fs::read(&sources.epic).unwrap(),
        ];
        let mut tools = fs::read_dir(&sources.tools)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect::<Vec<_>>();
        tools.sort();
        files.extend(tools.iter().map(|p| fs::read(p).unwrap()));
        files
    }

    fn by_id(records: &[JobRecord], id: &str) -> JobRecord {
        records.iter().find(|r| r.id == id).cloned().unwrap()
    }

    #[test]
    fn every_store_becomes_registry_records_once_and_originals_stay() {
        let f = fixture();
        let before = snapshot(&f.sources);
        assert_eq!(import(&f.root, &f.sources, 500), 12);
        assert_eq!(snapshot(&f.sources), before, "originals untouched");
        let registry =
            Registry::open(f.root.clone(), Settings::default(), Arc::new(SystemClock)).unwrap();
        let records = registry.list();
        // The finished install of the tool gives way to its unfinished one.
        assert_eq!(records.len(), 11);
        // Running becomes queued and keeps its progress; paused stays paused by the owner.
        let running = by_id(&records, "steam-running");
        assert_eq!(running.phase, JobPhase::Queued);
        assert_eq!(running.kind, JobKind::Download);
        assert_eq!(running.game_id.as_deref(), Some("steam:11"));
        assert_eq!(
            (running.progress.done, running.progress.total),
            (Some(400), Some(1000))
        );
        assert_eq!(running.progress.fraction, Some(0.4));
        assert_eq!(running.payload["operation"], "install");
        assert_eq!(running.payload["appId"], "11");
        assert_eq!(
            running.payload["request"]["installDir"],
            "/games/Steam/common/x"
        );
        assert_eq!(
            by_id(&records, "steam-paused").phase,
            JobPhase::PausedByUser
        );
        assert_eq!(
            by_id(&records, "steam-completed").phase,
            JobPhase::Completed
        );
        let failed = by_id(&records, "steam-failed");
        assert_eq!(failed.phase, JobPhase::Failed);
        assert_eq!(failed.status, "Steam could not complete this operation");
        // Epic keeps its job spec as the payload the worker reads.
        let epic = by_id(&records, "epic-running");
        assert_eq!(epic.phase, JobPhase::Queued);
        assert_eq!(epic.game_id.as_deref(), Some("epic:Apprunning"));
        assert_eq!(epic.payload["app_name"], "Apprunning");
        assert_eq!(epic.payload["install_dir"], "/games/Epic");
        assert_eq!(epic.progress.fraction, Some(0.25));
        assert_eq!(by_id(&records, "epic-cancelled").phase, JobPhase::Cancelled);
        assert_eq!(by_id(&records, "epic-paused").phase, JobPhase::PausedByUser);
        // Tool jobs keep their release.
        let tool = by_id(&records, "tool-running");
        assert_eq!(tool.kind, JobKind::ToolInstall);
        assert_eq!(tool.store, mygs_runners::TOOL_STORE);
        assert_eq!(tool.phase, JobPhase::Queued);
        assert_eq!(tool.payload["release"]["version"], "GE-Proton9-1");
        assert_eq!(tool.payload["automatic"], true);
        assert_eq!(
            (tool.progress.done, tool.progress.total),
            (Some(50), Some(100))
        );
        assert!(!records.iter().any(|r| r.id == "tool-done"));
        // Queue order follows the old lists.
        let orders = records.iter().map(|r| r.order).collect::<Vec<_>>();
        assert!(
            orders.windows(2).all(|pair| pair[0] < pair[1]),
            "{orders:?}"
        );
        drop(registry);
        // The marker stops a second import, even of a job that is no longer in the registry.
        fs::remove_file(f.root.join("steam-queued.json")).unwrap();
        assert_eq!(import(&f.root, &f.sources, 600), 0);
        assert!(!f.root.join("steam-queued.json").exists());
    }

    #[test]
    fn a_damaged_store_is_skipped_and_the_others_import() {
        let f = fixture();
        fs::write(&f.sources.steam, b"{not json").unwrap();
        fs::write(f.sources.tools.join("tool-broken.json"), b"[]").unwrap();
        assert_eq!(import(&f.root, &f.sources, 1), 7);
        assert!(f.root.join(MARKER).exists(), "logged once, not every start");
        assert_eq!(import(&f.root, &f.sources, 2), 0);
        let records = Registry::open(f.root.clone(), Settings::default(), Arc::new(SystemClock))
            .unwrap()
            .list();
        assert!(records.iter().all(|r| r.store != "steam"));
        assert_eq!(fs::read(&f.sources.steam).unwrap(), b"{not json");
    }

    #[test]
    fn nothing_to_import_still_marks_the_import_done() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("jobs");
        let sources = Sources {
            steam: dir.path().join("missing/steam.json"),
            epic: dir.path().join("missing/epic.json"),
            tools: dir.path().join("missing/tools"),
        };
        assert_eq!(import(&root, &sources, 1), 0);
        assert!(root.join(MARKER).exists());
    }
}
