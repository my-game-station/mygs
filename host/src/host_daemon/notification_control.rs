//! `notifications.*` control kinds and the job-event mapping.
//!
//! - `notifications.list`: every stored notification, newest first.
//! - `notifications.pending`: unresolved, unpresented ones; none while a game is played.
//! - `notifications.presented {ids}`: marks them presented (the only way they stop being pending).
//! - `notifications.resolve {id}` / `notifications.dismiss {id}`.
use super::notifications::{Action, Kind, Notifications, Severity};
use super::{Shared, blocking};
use crate::operations::transfers::{JobEvent, Registry};
use mygs_downloads::{JobKind, JobPhase, JobRecord};
use serde_json::{Map, Value, json};
use std::{collections::HashSet, sync::Arc};

fn fail(error: impl Into<String>) -> Value {
    json!({"ok": false, "error": error.into()})
}

pub async fn handle(shared: &Arc<Shared>, kind: &str, request: &Map<String, Value>) -> Value {
    // Only `pending` depends on the run state, which probes /proc and flock (blocking).
    let gaming = if kind == "notifications.pending" {
        let shared = shared.clone();
        blocking(move || {
            let state = shared.run_state();
            state.game.is_some() || state.pc_busy
        })
        .await
    } else {
        false
    };
    dispatch(&shared.notifications, gaming, kind, request)
}

fn dispatch(
    store: &Notifications,
    gaming: bool,
    kind: &str,
    request: &Map<String, Value>,
) -> Value {
    let id = || {
        request
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    match kind {
        "notifications.list" => json!({"notifications": store.list()}),
        "notifications.pending" => json!({"notifications": store.pending_presentation(gaming)}),
        "notifications.presented" => {
            let ids: Vec<String> = request
                .get("ids")
                .and_then(Value::as_array)
                .map(|ids| {
                    ids.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            store.mark_presented(&ids);
            json!({"ok": true})
        }
        "notifications.resolve" => json!({"ok": true, "resolved": store.resolve(id())}),
        "notifications.dismiss" => match store.dismiss(id()) {
            Ok(()) => json!({"ok": true}),
            Err(error) => fail(error.to_string()),
        },
        _ => fail("unknown-request"),
    }
}

fn needs_owner_key(job: &str) -> String {
    format!("job:{job}:needs_owner")
}

/// One per store, kind and game: a retry of the failed job is a new job.
fn failed_key(record: &JobRecord) -> String {
    let game = record.game_id.as_deref().unwrap_or(&record.id);
    format!("job:{}:{:?}:{game}:failed", record.store, record.kind)
}

/// A store's support download the owner accepted at sign-in.
fn sign_in_support(record: &JobRecord) -> bool {
    record.kind == JobKind::ToolInstall && record.payload[super::store_content::SIGN_IN] == true
}

fn support_failed_key(record: &JobRecord) -> String {
    format!("store:{}:support-failed", record.store)
}

fn name(record: &JobRecord) -> &str {
    record
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or("Download")
}

fn open(record: &JobRecord) -> Action {
    match &record.game_id {
        Some(game) => Action {
            kind: "open_game".into(),
            target: game.clone().into(),
        },
        None => Action {
            kind: "open_job".into(),
            target: record.id.clone().into(),
        },
    }
}

fn open_job(record: &JobRecord) -> Action {
    Action {
        kind: "open_job".into(),
        target: record.id.clone().into(),
    }
}

fn extension_notice(store: &Notifications, record: &JobRecord) {
    let Some(job) = &record.extension else { return };
    let (suffix, title, severity, body) = match record.phase {
        JobPhase::Completed if job.notify.completed => ("done", "finished", Severity::Info, ""),
        JobPhase::Failed if job.notify.failed => (
            "failed",
            "failed",
            Severity::Warning,
            record.status.as_str(),
        ),
        _ => return,
    };
    store.post_categorized(
        &format!("job:{}:{suffix}", record.id),
        Some("Extensions"),
        (Kind::Event, severity),
        &format!("{} {title}", job.label),
        body,
        Some(open_job(record)),
    );
}

/// Turns a registry event into notifications. The subscriber forwards extension changes only at
/// lifecycle edges. For id-only events, `lookup` finds the current record. A needs-owner notice is
/// resolved when the job reports any other phase.
pub fn on_job_event(
    store: &Notifications,
    lookup: impl Fn(&str) -> Option<JobRecord>,
    event: &JobEvent,
) {
    match event {
        JobEvent::Changed(record) if record.kind == JobKind::Extension => {
            extension_notice(store, record);
        }
        JobEvent::Cleared(record) => on_jobs_cleared(store, std::slice::from_ref(record)),
        JobEvent::Changed(record) => {
            if !matches!(record.phase, JobPhase::NeedsOwner { .. }) {
                store.resolve_key(&needs_owner_key(&record.id));
            }
            // A failed or cancelled job no longer retries.
            if record.phase.finished() {
                store.resolve_key(&format!("job:{}:stalled", record.id));
            }
            // A store's support download the owner accepted at sign-in; its sign-in stops.
            // One per store, gone when a new attempt of it runs.
            if sign_in_support(record) {
                let key = support_failed_key(record);
                if record.phase == JobPhase::Failed {
                    store.post(
                        &key,
                        Kind::Event,
                        Severity::Error,
                        &format!("{} failed", name(record)),
                        &record.status,
                        Some(open_job(record)),
                    );
                } else {
                    store.resolve_key(&key);
                }
            }
            // Downloads does not list save uploads and moves, so a failed one asks the owner
            // here until a retry (a new job of the same game and kind) starts.
            if matches!(record.kind, JobKind::CloudUpload | JobKind::Move) {
                let key = failed_key(record);
                if record.phase == JobPhase::Failed {
                    store.post(
                        &key,
                        Kind::NeedsOwner,
                        Severity::Warning,
                        &match record.title.as_deref().map(str::trim) {
                            Some(title) if !title.is_empty() => {
                                format!("{title} needs attention")
                            }
                            _ if record.kind == JobKind::CloudUpload => "Save upload failed".into(),
                            _ => "Save move failed".into(),
                        },
                        &record.status,
                        Some(open_job(record)),
                    );
                } else {
                    store.resolve_key(&key);
                }
            }
        }
        JobEvent::Completed(id) => {
            store.resolve_key(&needs_owner_key(id));
            store.resolve_key(&format!("job:{id}:stalled"));
            // Only what the owner waits for. Cloud uploads, verifies, uninstalls and automatic
            // tool updates finish quietly.
            let Some(record) = lookup(id).filter(|r| {
                matches!(
                    r.kind,
                    JobKind::Download | JobKind::Update | JobKind::ToolInstall | JobKind::Import
                ) && r.payload["automatic"] != true
            }) else {
                return;
            };
            store.post(
                &format!("job:{id}:done"),
                Kind::Event,
                Severity::Info,
                &format!("{} is ready", name(&record)),
                "",
                Some(open(&record)),
            );
        }
        JobEvent::NeedsOwner(id) => {
            let Some(record) = lookup(id) else { return };
            let JobPhase::NeedsOwner { fix, .. } = &record.phase else {
                return;
            };
            store.post(
                &needs_owner_key(id),
                Kind::NeedsOwner,
                Severity::Warning,
                &format!("{} needs attention", name(&record)),
                fix,
                Some(open_job(&record)),
            );
        }
        JobEvent::Stalled(id) => {
            let Some(record) = lookup(id) else { return };
            // Steam Cloud retries are quiet: the entry uploads by itself later.
            if record.kind == JobKind::CloudUpload
                && record.store == crate::operations::cloud_upload::STORE
            {
                return;
            }
            store.post(
                &format!("job:{id}:stalled"),
                Kind::Event,
                Severity::Warning,
                &format!("Still retrying {}", name(&record)),
                &record.status,
                Some(open_job(&record)),
            );
        }
    }
}

/// Finished jobs cleared from Downloads: what their notifications were about is dealt with.
pub fn on_jobs_cleared(store: &Notifications, cleared: &[JobRecord]) {
    for record in cleared {
        for suffix in ["needs_owner", "stalled", "done"] {
            store.resolve_key(&format!("job:{}:{suffix}", record.id));
        }
        if record.kind == JobKind::Extension {
            store.resolve_key(&format!("job:{}:failed", record.id));
        } else if record.phase == JobPhase::Failed && sign_in_support(record) {
            store.resolve_key(&support_failed_key(record));
        } else if record.phase == JobPhase::Failed
            && matches!(record.kind, JobKind::CloudUpload | JobKind::Move)
        {
            store.resolve_key(&failed_key(record));
        }
    }
}

/// The library `source` and source game id whose "New" mark a completed job sets (download or
/// update, `true`) or clears (uninstall, `false`); `None` for any other kind or phase.
/// `library_source` is the store's library source, if not its id.
fn new_mark_target(
    record: &JobRecord,
    library_source: impl Fn(&str) -> Option<String>,
) -> Option<(String, String, bool)> {
    let mark = match record.kind {
        JobKind::Download | JobKind::Update => true,
        JobKind::Uninstall => false,
        _ => return None,
    };
    if record.phase != JobPhase::Completed {
        return None;
    }
    let game = record
        .game_id
        .as_deref()?
        .strip_prefix(&format!("{}:", record.store))?;
    let source = library_source(&record.store).unwrap_or_else(|| record.store.clone());
    Some((source, game.to_owned(), mark))
}

/// Publishes the registry's events as notifications until the registry is dropped. The services
/// step that opens the job registry calls this once with it.
pub fn spawn_job_notifications(
    shared: Arc<Shared>,
    registry: Arc<Registry>,
) -> tokio::task::JoinHandle<()> {
    use tokio::sync::broadcast::error::RecvError;
    let mut events = registry.subscribe();
    let active_extensions = |registry: &Registry| {
        registry
            .list()
            .into_iter()
            .filter(|r| r.kind == JobKind::Extension && !r.phase.finished())
            .map(|r| r.id)
            .collect::<HashSet<_>>()
    };
    let mut active = active_extensions(&registry);
    tokio::spawn(async move {
        loop {
            let event = match events.recv().await {
                Ok(event) => event,
                Err(RecvError::Lagged(_)) => {
                    // Forget vanished jobs and refresh clients that missed lifecycle edges.
                    active = active_extensions(&registry);
                    shared.library.0.lock().await.changes().library_changed();
                    // A missed uninstall end; not awaited, or more events are lost meanwhile.
                    let host = shared.clone();
                    tokio::spawn(async move { super::uninstall_saves::resume(&host, None).await });
                    continue;
                }
                Err(RecvError::Closed) => break,
            };
            let changed_page = match &event {
                JobEvent::Changed(record) if record.kind == JobKind::Extension => {
                    let edge = if record.phase.finished() {
                        active.remove(&record.id)
                    } else {
                        active.insert(record.id.clone())
                    };
                    if !edge {
                        continue;
                    }
                    Some(record)
                }
                JobEvent::Cleared(record) => {
                    active.remove(&record.id);
                    Some(record)
                }
                _ => None,
            };
            on_job_event(&shared.notifications, |id| registry.get(id), &event);
            // An uninstall's end removes the game's own environment, or asks about its saves.
            let ended = match &event {
                JobEvent::Changed(record) => super::uninstall_saves::ended_uninstall(record)
                    .map(|completed| (record.id.clone(), completed)),
                JobEvent::Completed(id) => registry
                    .get(id)
                    .and_then(|record| super::uninstall_saves::ended_uninstall(&record))
                    .map(|completed| (id.clone(), completed)),
                _ => None,
            };
            if let Some((job, completed)) = ended {
                super::uninstall_saves::job_ended(&shared, job, completed).await;
            }
            // Installing the game again ends its open saves question: nothing more is removed.
            if let JobEvent::Changed(record) = &event
                && !record.phase.finished()
            {
                super::uninstall_saves::install_started(&shared, record).await;
            }
            if let JobEvent::Completed(id) = &event
                && let Some(record) = registry.get(id)
            {
                super::extension_asks::after_job(&shared, &record);
            }
            if let JobEvent::Completed(id) = &event
                && let Some((source, game, mark)) = registry.get(id).and_then(|record| {
                    new_mark_target(&record, |store| {
                        shared
                            .stores
                            .store_registry()
                            .and_then(|stores| stores.policy(store))
                            .ok()
                            .and_then(|policy| policy.library_source)
                    })
                })
            {
                shared.library.job_completed(source, game, mark).await;
            }
            if let Some(record) = changed_page {
                shared.library.0.lock().await.job_page_changed(record);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_downloads::{ErrorCategory, Progress};

    fn record(id: &str, kind: JobKind, phase: JobPhase) -> JobRecord {
        JobRecord {
            id: id.into(),
            kind,
            store: "steam".into(),
            game_id: Some("steam:10".into()),
            title: Some("Half-Life".into()),
            cover: None,
            created: 1,
            updated: 1,
            order: 1,
            phase,
            status: "Waiting for network".into(),
            progress: Progress::default(),
            last_error: None,
            last_error_code: None,
            last_error_input: None,
            history: vec![],
            payload: json!({}),
            stage: None,
            extension: None,
            step: None,
        }
    }

    fn needs_owner(id: &str) -> JobRecord {
        record(
            id,
            JobKind::Download,
            JobPhase::NeedsOwner {
                category: ErrorCategory::Storage,
                fix: "Free space on /games and resume".into(),
            },
        )
    }

    fn store() -> (tempfile::TempDir, Notifications) {
        let dir = tempfile::tempdir().unwrap();
        let store = Notifications::open(&dir.path().join("mygs/notifications.json")).unwrap();
        (dir, store)
    }

    fn feed(store: &Notifications, jobs: &[JobRecord], event: JobEvent) {
        on_job_event(
            store,
            |id| jobs.iter().find(|r| r.id == id).cloned(),
            &event,
        );
    }

    #[test]
    fn only_a_completed_download_or_update_marks_its_game_new() {
        let epic = |_: &str| Some("epicgames".to_owned());
        let done = record("1", JobKind::Download, JobPhase::Completed);
        assert_eq!(
            new_mark_target(&done, |_| None),
            Some(("steam".into(), "10".into(), true))
        );
        let mut update = record("2", JobKind::Update, JobPhase::Completed);
        update.store = "epic".into();
        update.game_id = Some("epic:Fortnite".into());
        assert_eq!(
            new_mark_target(&update, epic),
            Some(("epicgames".into(), "Fortnite".into(), true))
        );
        // An uninstall clears the mark, so a not-installed game is not New.
        assert_eq!(
            new_mark_target(
                &record("7", JobKind::Uninstall, JobPhase::Completed),
                |_| None
            ),
            Some(("steam".into(), "10".into(), false))
        );
        for job in [
            record("3", JobKind::Download, JobPhase::Failed),
            record("4", JobKind::Download, JobPhase::Cancelled),
            record("5", JobKind::Download, JobPhase::Running),
            record("6", JobKind::Verify, JobPhase::Completed),
            record("7", JobKind::Uninstall, JobPhase::Failed),
            record("8", JobKind::CloudUpload, JobPhase::Completed),
        ] {
            assert_eq!(new_mark_target(&job, |_| None), None, "{:?}", job.kind);
        }
        let mut gameless = record("9", JobKind::Download, JobPhase::Completed);
        gameless.game_id = None;
        assert_eq!(new_mark_target(&gameless, |_| None), None);
    }

    #[test]
    fn extension_notifications_follow_the_plan_and_use_job_words() {
        use mygs_downloads::{ExtensionJob, JobNotify};

        let id = "0b9c2f8e-2d5c-4a43-9d0e-6f1b2c3d4e5f";
        let mut job = record(id, JobKind::Extension, JobPhase::Completed);
        job.status = "The game files could not be built.".into();
        job.extension = Some(ExtensionJob {
            item: "build".into(),
            label: "Build game files".into(),
            steps: vec!["Writing".into()],
            admission: Default::default(),
            notify: JobNotify::default(),
            changes_software: true,
            resumable: false,
            cleanup: false,
            game: None,
        });
        for (phase, wanted, body) in [
            (JobPhase::Completed, Some("Build game files finished"), ""),
            (
                JobPhase::Failed,
                Some("Build game files failed"),
                job.status.as_str(),
            ),
            (JobPhase::Cancelled, None, ""),
        ] {
            for enabled in [true, false] {
                let (_d, s) = store();
                let mut row = job.clone();
                row.phase = phase.clone();
                let notify = &mut row.extension.as_mut().unwrap().notify;
                match phase {
                    JobPhase::Completed => notify.completed = enabled,
                    _ => notify.failed = enabled,
                }
                let before = JobRecord {
                    phase: JobPhase::Running,
                    ..row.clone()
                };
                feed(&s, &[], JobEvent::Changed(before));
                assert!(s.list().is_empty());
                feed(&s, &[], JobEvent::Changed(row.clone()));
                if phase == JobPhase::Completed {
                    feed(
                        &s,
                        std::slice::from_ref(&row),
                        JobEvent::Completed(id.into()),
                    );
                }
                let notices = s.list();
                if let Some(title) = wanted.filter(|_| enabled) {
                    assert_eq!(notices.len(), 1);
                    let notice = &notices[0];
                    assert_eq!(notice.title, title);
                    assert_eq!(notice.body, body);
                    assert_eq!(
                        serde_json::to_value(notice).unwrap()["category"],
                        "Extensions"
                    );
                    assert_eq!(notice.action, Some(open_job(&row)));
                    assert_eq!(notice.count, 1);
                    feed(&s, &[], JobEvent::Cleared(row));
                    assert!(s.list()[0].resolved);
                } else {
                    assert!(notices.is_empty());
                }
            }
        }
    }

    #[test]
    fn completed_download_posts_one_ready_event_with_open_game() {
        let (_d, s) = store();
        let job = record("j1", JobKind::Download, JobPhase::Completed);
        feed(
            &s,
            std::slice::from_ref(&job),
            JobEvent::Completed("j1".into()),
        );
        let list = s.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Half-Life is ready");
        assert_eq!(
            (list[0].kind, list[0].severity),
            (Kind::Event, Severity::Info)
        );
        assert_eq!(
            list[0].action,
            Some(Action {
                kind: "open_game".into(),
                target: "steam:10".into()
            })
        );
    }

    #[test]
    fn completed_job_without_a_game_opens_the_job_and_quiet_kinds_post_nothing() {
        let (_d, s) = store();
        let mut tool = record("t1", JobKind::ToolInstall, JobPhase::Completed);
        tool.game_id = None;
        tool.title = None;
        feed(&s, &[tool], JobEvent::Completed("t1".into()));
        let list = s.list();
        assert_eq!(list[0].title, "Download is ready");
        assert_eq!(list[0].action.as_ref().unwrap().kind, "open_job");
        assert_eq!(list[0].action.as_ref().unwrap().target, "t1");
        for kind in [JobKind::CloudUpload, JobKind::Verify, JobKind::Uninstall] {
            let job = record("q", kind, JobPhase::Completed);
            feed(&s, &[job], JobEvent::Completed("q".into()));
        }
        let mut automatic = record("a", JobKind::ToolInstall, JobPhase::Completed);
        automatic.payload = serde_json::json!({"automatic": true});
        feed(&s, &[automatic], JobEvent::Completed("a".into()));
        assert_eq!(s.list().len(), 1);
        // An unknown job posts nothing.
        feed(&s, &[], JobEvent::Completed("gone".into()));
        assert_eq!(s.list().len(), 1);
    }

    #[test]
    fn a_failed_store_support_download_posts_an_error() {
        let (_d, s) = store();
        let mut support = record("s1", JobKind::ToolInstall, JobPhase::Failed);
        (support.store, support.game_id) = ("gog".into(), None);
        support.title = Some("GOG support".into());
        support.status = "Network error".into();
        support.payload = json!({"signIn": true});
        feed(&s, &[], JobEvent::Changed(support.clone()));
        let list = s.list();
        assert_eq!(list.len(), 1);
        assert_eq!(
            (list[0].title.as_str(), list[0].body.as_str()),
            ("GOG support failed", "Network error")
        );
        assert_eq!(list[0].severity, Severity::Error);
        // A compatibility tool's or a launcher store's failed install stays in Downloads only.
        for (id, store) in [("t1", mygs_runners::TOOL_STORE), ("e1", "ea")] {
            let mut other = support.clone();
            (other.id, other.store, other.payload) = (id.into(), store.into(), json!({}));
            feed(&s, &[], JobEvent::Changed(other));
        }
        assert_eq!(s.list().len(), 1);
        // A second failure of the same store merges; the next attempt resolves it.
        let mut again = support.clone();
        again.id = "s2".into();
        feed(&s, &[], JobEvent::Changed(again.clone()));
        assert_eq!(s.list().len(), 1);
        again.phase = JobPhase::Queued;
        feed(&s, &[], JobEvent::Changed(again));
        assert!(s.list()[0].resolved);
    }

    #[test]
    fn needs_owner_posts_the_fix_with_open_job_and_repeats_merge() {
        let (_d, s) = store();
        let job = needs_owner("j1");
        feed(
            &s,
            std::slice::from_ref(&job),
            JobEvent::NeedsOwner("j1".into()),
        );
        feed(
            &s,
            std::slice::from_ref(&job),
            JobEvent::NeedsOwner("j1".into()),
        );
        let list = s.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].kind, Kind::NeedsOwner);
        assert_eq!(list[0].body, "Free space on /games and resume");
        assert_eq!(list[0].count, 2);
        assert_eq!(
            list[0].action,
            Some(Action {
                kind: "open_job".into(),
                target: "j1".into()
            })
        );
        // Another job has its own entry.
        feed(&s, &[needs_owner("j2")], JobEvent::NeedsOwner("j2".into()));
        assert_eq!(s.list().len(), 2);
    }

    #[test]
    fn needs_owner_resolves_when_the_job_runs_again_or_ends() {
        for phase in [
            JobPhase::Queued,
            JobPhase::Running,
            JobPhase::Completed,
            JobPhase::Cancelled,
        ] {
            let (_d, s) = store();
            let job = needs_owner("j1");
            feed(
                &s,
                std::slice::from_ref(&job),
                JobEvent::NeedsOwner("j1".into()),
            );
            // The phase change that carries the needs-owner state itself resolves nothing.
            feed(
                &s,
                std::slice::from_ref(&job),
                JobEvent::Changed(job.clone()),
            );
            assert!(!s.list()[0].resolved);
            let next = record("j1", JobKind::Download, phase.clone());
            feed(
                &s,
                std::slice::from_ref(&next),
                JobEvent::Changed(next.clone()),
            );
            assert!(s.list()[0].resolved, "{phase:?}");
        }
    }

    #[test]
    fn a_failed_save_upload_or_move_asks_the_owner_until_a_retry_starts() {
        for kind in [JobKind::CloudUpload, JobKind::Move] {
            let (_d, s) = store();
            let mut failed = record("j1", kind, JobPhase::Failed);
            failed.status = "The Epic Games service refused the upload".into();
            feed(&s, &[], JobEvent::Changed(failed.clone()));
            let list = s.list();
            assert_eq!(list.len(), 1, "{kind:?}");
            assert_eq!(
                (list[0].kind, list[0].severity),
                (Kind::NeedsOwner, Severity::Warning)
            );
            assert_eq!(list[0].title, "Half-Life needs attention");
            assert_eq!(list[0].body, "The Epic Games service refused the upload");
            assert_eq!(
                list[0].action,
                Some(Action {
                    kind: "open_job".into(),
                    target: "j1".into()
                })
            );
            // Another game's job changes nothing; the retry (a new job of the same game) resolves it.
            let mut other = record("j2", kind, JobPhase::Queued);
            other.game_id = Some("steam:20".into());
            feed(&s, &[], JobEvent::Changed(other));
            assert!(!s.list()[0].resolved);
            feed(
                &s,
                &[],
                JobEvent::Changed(record("j3", kind, JobPhase::Queued)),
            );
            assert!(s.list()[0].resolved, "{kind:?}");
        }
        // A failed download is shown in Downloads and posts nothing here.
        let (_d, s) = store();
        feed(
            &s,
            &[],
            JobEvent::Changed(record("d", JobKind::Download, JobPhase::Failed)),
        );
        assert!(s.list().is_empty());
    }

    #[test]
    fn completion_alone_resolves_needs_owner_and_stalled() {
        let (_d, s) = store();
        let waiting = record("j1", JobKind::Download, JobPhase::Running);
        feed(&s, &[needs_owner("j1")], JobEvent::NeedsOwner("j1".into()));
        feed(
            &s,
            std::slice::from_ref(&waiting),
            JobEvent::Stalled("j1".into()),
        );
        let done = record("j1", JobKind::Download, JobPhase::Completed);
        feed(&s, &[done], JobEvent::Completed("j1".into()));
        let open: Vec<_> = s.list().into_iter().filter(|n| !n.resolved).collect();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].title, "Half-Life is ready");
    }

    #[test]
    fn clearing_finished_jobs_resolves_their_notifications() {
        let (_d, s) = store();
        let done = record("j1", JobKind::Download, JobPhase::Completed);
        let running = record("j2", JobKind::Download, JobPhase::Running);
        let mut upload = record("j3", JobKind::CloudUpload, JobPhase::Failed);
        upload.game_id = Some("steam:30".into());
        feed(
            &s,
            std::slice::from_ref(&done),
            JobEvent::Completed("j1".into()),
        );
        feed(
            &s,
            std::slice::from_ref(&done),
            JobEvent::Stalled("j1".into()),
        );
        feed(
            &s,
            std::slice::from_ref(&running),
            JobEvent::Stalled("j2".into()),
        );
        feed(&s, &[], JobEvent::Changed(upload.clone()));
        on_jobs_cleared(&s, &[done, upload]);
        let open: Vec<_> = s.list().into_iter().filter(|n| !n.resolved).collect();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].key, "job:j2:stalled");
    }

    #[test]
    fn a_cancelled_or_failed_job_resolves_its_stalled_event() {
        for phase in [JobPhase::Cancelled, JobPhase::Failed] {
            let (_d, s) = store();
            let job = record("j1", JobKind::Download, JobPhase::Running);
            feed(
                &s,
                std::slice::from_ref(&job),
                JobEvent::Stalled("j1".into()),
            );
            feed(&s, &[], JobEvent::Changed(job));
            assert!(!s.list()[0].resolved);
            feed(
                &s,
                &[],
                JobEvent::Changed(record("j1", JobKind::Download, phase.clone())),
            );
            assert!(s.list()[0].resolved, "{phase:?}");
        }
    }

    #[test]
    fn a_quiet_steam_cloud_retry_never_posts_still_retrying() {
        let (_d, s) = store();
        let mut job = record("j1", JobKind::CloudUpload, JobPhase::Running);
        job.store = crate::operations::cloud_upload::STORE.into();
        feed(
            &s,
            std::slice::from_ref(&job),
            JobEvent::Stalled("j1".into()),
        );
        assert!(s.list().is_empty());
    }

    #[test]
    fn stalled_posts_one_event_that_merges() {
        let (_d, s) = store();
        let job = record("j1", JobKind::Download, JobPhase::Running);
        for _ in 0..3 {
            feed(
                &s,
                std::slice::from_ref(&job),
                JobEvent::Stalled("j1".into()),
            );
        }
        let list = s.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Still retrying Half-Life");
        assert_eq!(
            (list[0].kind, list[0].severity),
            (Kind::Event, Severity::Warning)
        );
        assert_eq!(list[0].count, 3);
        assert_eq!(list[0].body, "Waiting for network");
    }

    #[test]
    fn no_notification_text_contains_a_token() {
        let (_d, s) = store();
        let mut job = needs_owner("j1");
        job.title = Some("token=canary-secret-9".into());
        job.phase = JobPhase::NeedsOwner {
            category: ErrorCategory::Account,
            fix: "Sign in again. refresh_token=canary-secret-9".into(),
        };
        feed(
            &s,
            std::slice::from_ref(&job),
            JobEvent::NeedsOwner("j1".into()),
        );
        job.status = "Authorization: Bearer canary-secret-9".into();
        feed(&s, &[job], JobEvent::Stalled("j1".into()));
        let all = serde_json::to_string(&s.list()).unwrap();
        assert!(!all.contains("canary-secret-9"), "{all}");
    }

    fn call(s: &Notifications, gaming: bool, kind: &str, request: Value) -> Value {
        dispatch(s, gaming, kind, request.as_object().unwrap())
    }

    #[test]
    fn pending_is_empty_while_gaming_and_presented_marks_them() {
        let (_d, s) = store();
        let a = s.post("a", Kind::Event, Severity::Info, "A", "", None);
        let b = s.post("b", Kind::NeedsOwner, Severity::Warning, "B", "", None);
        let ids = |v: &Value| -> Vec<String> {
            v["notifications"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n["id"].as_str().unwrap().to_owned())
                .collect()
        };
        assert!(ids(&call(&s, true, "notifications.pending", json!({}))).is_empty());
        // Listing still shows everything while a game runs.
        assert_eq!(
            ids(&call(&s, true, "notifications.list", json!({}))).len(),
            2
        );
        // Asking does not mark: the same two are pending again.
        let pending = call(&s, false, "notifications.pending", json!({}));
        assert_eq!(ids(&pending), [a.id.clone(), b.id.clone()]);
        assert_eq!(pending["notifications"][1]["kind"], "needs_owner");
        assert_eq!(
            ids(&call(&s, false, "notifications.pending", json!({}))).len(),
            2
        );
        let reply = call(&s, false, "notifications.presented", json!({"ids": [a.id]}));
        assert_eq!(reply["ok"], true);
        assert_eq!(
            ids(&call(&s, false, "notifications.pending", json!({}))),
            std::slice::from_ref(&b.id)
        );
        call(&s, false, "notifications.presented", json!({"ids": [b.id]}));
        assert!(ids(&call(&s, false, "notifications.pending", json!({}))).is_empty());
        assert_eq!(
            ids(&call(&s, false, "notifications.list", json!({}))).len(),
            2
        );
    }

    #[test]
    fn resolve_and_dismiss_follow_the_store_rules() {
        let (_d, s) = store();
        let event = s.post("e", Kind::Event, Severity::Info, "E", "", None);
        let owner = s.post("o", Kind::NeedsOwner, Severity::Warning, "O", "", None);
        let dismissed = call(&s, false, "notifications.dismiss", json!({"id": owner.id}));
        assert_eq!(dismissed["ok"], false);
        assert_eq!(
            call(&s, false, "notifications.dismiss", json!({"id": "missing"}))["ok"],
            false
        );
        assert_eq!(
            call(&s, false, "notifications.dismiss", json!({"id": event.id}))["ok"],
            true
        );
        let resolved = call(&s, false, "notifications.resolve", json!({"id": owner.id}));
        assert_eq!(
            (resolved["ok"].clone(), resolved["resolved"].clone()),
            (json!(true), json!(true))
        );
        assert_eq!(
            call(&s, false, "notifications.resolve", json!({"id": owner.id}))["resolved"],
            false
        );
        assert_eq!(
            call(&s, false, "notifications.nope", json!({}))["ok"],
            false
        );
    }
}
