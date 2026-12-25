//! `jobs.*` control kinds: the Downloads section's view of the host job registry.
//!
//! - `jobs.list {kinds?, categories?}` -> `{"jobs":[JobRecord],"summary":{"bytes_per_second","active","free_space"}}`,
//!   only jobs selected by both filters (and their speed and count)
//! - `jobs.pause {id}`, `jobs.resume {id, accept_file?}` (also a job that needs the owner; a
//!   failed or cancelled one starts again as a new job), `jobs.cancel {id, keepData}`,
//!   `jobs.reorder {id, before}`, `jobs.clear {id, deleteData?}` (a finished job).
use super::notification_control::on_jobs_cleared;
use super::{Shared, blocking};
use crate::operations::transfers::{QUESTION, Registry};
use anyhow::{Context, Result, bail, ensure};
use mygs_downloads::{JobCategory, JobKind, JobPhase, JobRecord};
use mygs_store_contract::StoreError;
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::Arc;

pub async fn handle(shared: &Arc<Shared>, kind: &str, request: &Map<String, Value>) -> Value {
    match dispatch(shared, kind, request).await {
        Ok(reply) => reply,
        Err(error) => match error.downcast_ref::<StoreError>() {
            Some(typed) => super::errors::typed_reply(typed, &typed.message, None),
            None => json!({"ok": false, "error": format!("{error:#}")}),
        },
    }
}

fn id(request: &Map<String, Value>, key: &str) -> Result<Option<String>> {
    match request.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(id))
            if !id.is_empty()
                && id.len() <= 128
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b)) =>
        {
            Ok(Some(id.clone()))
        }
        Some(_) => bail!("invalid {key}"),
    }
}

async fn dispatch(shared: &Arc<Shared>, kind: &str, request: &Map<String, Value>) -> Result<Value> {
    let registry = shared.stores.registry();
    let job = || id(request, "id")?.context("missing id");
    match kind {
        "jobs.list" => view(shared, request, false).await,
        "jobs.pause" => {
            registry.pause(&job()?).await?;
            Ok(json!({"ok": true}))
        }
        "jobs.resume" => {
            let id = job()?;
            let accept = super::recomp_changes::accept_file(request).map_err(anyhow::Error::msg)?;
            let record = registry.get(&id).context("Job was not found")?;
            if matches!(record.phase, JobPhase::Failed | JobPhase::Cancelled) {
                ensure!(accept.is_none(), "Invalid request.");
                if record.kind == JobKind::Extension {
                    return Ok(
                        match super::extension_jobs::retry_job(
                            shared,
                            &record,
                            crate::host_library::Viewer {
                                client: "",
                                paired: false,
                            },
                        )
                        .await
                        {
                            Ok(new) => json!({"ok": true, "id": new.id}),
                            Err(error) => super::page_control::refused(error),
                        },
                    );
                }
                if record.kind == JobKind::Uninstall {
                    return super::store_ops::uninstall_again(shared, &record).await;
                }
                let new = resubmit(registry, &record)?;
                return Ok(json!({"ok": true, "id": new.id}));
            }
            registry.resume_with(&id, accept)?;
            Ok(json!({"ok": true}))
        }
        "jobs.cancel" => {
            let keep = flag(request, "keepData", true)?;
            registry.cancel(&job()?, keep).await?;
            Ok(json!({"ok": true}))
        }
        "jobs.reorder" => {
            registry.reorder(&job()?, id(request, "before")?.as_deref())?;
            Ok(json!({"ok": true}))
        }
        "jobs.clear" => {
            let id = job()?;
            // Extension clears are published by the registry in lifecycle order.
            let record = registry.get(&id);
            if flag(request, "deleteData", false)? {
                if let Some(record) = record.as_ref().filter(|r| r.kind == JobKind::Extension) {
                    super::extension_jobs::register_job_worker(shared, &record.store);
                }
                registry.clear_with_data(Some(&id), None).await?;
            } else {
                registry.clear_one(&id)?;
            }
            let record = record.filter(|r| r.kind != JobKind::Extension);
            on_jobs_cleared(
                &shared.notifications,
                &record.into_iter().collect::<Vec<_>>(),
            );
            Ok(json!({"ok": true}))
        }
        _ => bail!("unknown-request"),
    }
}

fn flag(request: &Map<String, Value>, name: &str, default: bool) -> Result<bool> {
    match request.get(name) {
        None => Ok(default),
        Some(value) => value
            .as_bool()
            .with_context(|| format!("{name} must be a boolean")),
    }
}

/// The optional `kinds` filter: job kind names (`download`, `tool_install`, ...). A name this
/// host does not know matches no job, so a newer client still gets its known kinds.
fn kinds(request: &Map<String, Value>) -> Result<Option<Vec<JobKind>>> {
    match request.get("kinds") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(names)) => names
            .iter()
            .map(|name| {
                let name = name.as_str().context("kinds must be job kind names")?;
                Ok(serde_json::from_value::<JobKind>(Value::String(name.into())).ok())
            })
            .collect::<Result<Vec<_>>>()
            .map(|kinds| Some(kinds.into_iter().flatten().collect())),
        Some(_) => bail!("kinds must be a list"),
    }
}
fn categories(request: &Map<String, Value>) -> Result<Option<Vec<JobCategory>>> {
    match request.get("categories") {
        None => Ok(None),
        Some(Value::Array(names)) if names.len() <= 16 => names
            .iter()
            .map(|name| serde_json::from_value(name.clone()).context("invalid job category"))
            .collect::<Result<Vec<_>>>()
            .map(Some),
        Some(_) => bail!("categories must be a list of up to 16 job categories"),
    }
}

pub(super) async fn view(
    shared: &Arc<Shared>,
    request: &Map<String, Value>,
    paired: bool,
) -> Result<Value> {
    let kinds = kinds(request)?;
    let categories = categories(request)?;
    let data_home = shared.options.library.data_home.clone();
    let free_space = blocking(move || default_free_space(&data_home)).await;
    let jobs = filter(
        shared.stores.registry().list(),
        kinds.as_deref(),
        categories.as_deref(),
    );
    let may: Vec<_> = jobs
        .iter()
        .filter(|_| paired)
        .map(|job| {
            let started = super::extension_jobs::started_by_paired(shared, job);
            super::remote_jobs::paired_actions(job, started)
        })
        .collect();
    let mut reply = list(jobs, free_space, paired);
    let rows = reply["jobs"].as_array_mut().into_iter().flatten();
    for (row, may) in rows.zip(may) {
        row["may"] = may;
    }
    Ok(reply)
}

fn filter(
    mut jobs: Vec<JobRecord>,
    kinds: Option<&[JobKind]>,
    categories: Option<&[JobCategory]>,
) -> Vec<JobRecord> {
    jobs.retain(|record| {
        kinds.is_none_or(|k| k.contains(&record.kind))
            && categories.is_none_or(|c| c.contains(&record.category()))
    });
    jobs
}

/// Every selected record and the status line: total speed and count of running jobs, free space.
fn list(jobs: Vec<JobRecord>, free_space: Option<u64>, paired: bool) -> Value {
    let running = jobs.iter().filter(|r| r.phase == JobPhase::Running);
    let bytes_per_second: u64 = running
        .clone()
        .filter_map(|r| r.progress.bytes_per_second)
        .sum();
    let active = running.count();
    let rows: Vec<_> = jobs
        .into_iter()
        .map(|mut job| {
            let category = job.category();
            if paired {
                paired_record(&mut job);
            }
            let question = job
                .payload
                .as_object_mut()
                .and_then(|payload| payload.remove(QUESTION));
            let mut row = json!(job);
            row["category"] = json!(category);
            // Only the owner's local app is asked: a paired device sees the code alone.
            if !paired
                && matches!(job.phase, JobPhase::NeedsOwner { .. })
                && let Some(changes) = question.and_then(|q| q.get("changes").cloned())
            {
                row["changes"] = changes;
            }
            if paired {
                row.as_object_mut()
                    .expect("job record is an object")
                    .remove("payload");
            }
            row
        })
        .collect();
    json!({
        "summary": {"bytes_per_second": bytes_per_second, "active": active, "free_space": free_space},
        "jobs": rows,
    })
}

fn paired_record(job: &mut JobRecord) {
    use crate::host_library::page_jobs::safe_job_text;

    const RESTARTED: &str = "MyGS restarted while this was running.";
    job.payload = Value::Null;
    // Steps come from the fixed set, so a paired device gets them; anything else is dropped.
    let known = |step: &String| mygs_store_contract::steps::known(step).is_some();
    job.step = job.step.take().filter(known);
    job.progress.step = job.progress.step.take().filter(known);
    job.title = job.title.take().filter(|text| safe_job_text(text));
    // Error codes are stable identifiers, safe to share; anything else is dropped.
    job.last_error_code = job.last_error_code.take().filter(|code| {
        code.len() <= 64
            && code.starts_with(|c: char| c.is_ascii_lowercase())
            && code
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    });
    job.game_id = job.game_id.take().filter(|text| safe_job_text(text));
    // The store can supply a web cover. Local paths and file URLs are owner data.
    job.cover = job.cover.take().filter(|url| {
        url.strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
            .is_some_and(|rest| {
                let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
                !authority.is_empty()
                    && !authority.contains('@')
                    && !rest.contains('\\')
                    && !rest.chars().any(char::is_control)
            })
    });
    if let Some(extension) = &mut job.extension {
        if !safe_job_text(&extension.label) {
            extension.label = "Extension job".into();
        }
        for step in &mut extension.steps {
            if !safe_job_text(step) {
                *step = "Working".into();
            }
        }
    }
    if let Some(stage) = &mut job.stage {
        if !safe_job_text(&stage.word) {
            stage.word = "Working".into();
        }
        stage.unit = stage.unit.take().filter(|text| safe_job_text(text));
        stage.message = stage.message.take().filter(|text| safe_job_text(text));
    }
    job.status = match &mut job.phase {
        // Worker error text and fixes can include diagnostics even without paths.
        JobPhase::Failed if job.kind == JobKind::Extension && job.status == RESTARTED => {
            std::mem::take(&mut job.status)
        }
        JobPhase::Failed => "Failed".into(),
        JobPhase::WaitingRetry { reason, .. } => {
            *reason = "Waiting to retry".into();
            reason.clone()
        }
        JobPhase::NeedsOwner { fix, .. } => {
            *fix = "Needs attention".into();
            fix.clone()
        }
        JobPhase::Running if job.kind == JobKind::Extension => {
            crate::operations::transfers::status(job.kind, &job.phase, job.stage.as_ref())
        }
        _ if !safe_job_text(&job.status) => {
            crate::operations::transfers::status(job.kind, &job.phase, job.stage.as_ref())
        }
        _ => std::mem::take(&mut job.status),
    };
    // History stores prior status text with no phase or error metadata. Keep the known
    // lifecycle words and declared steps, since a diagnostic can survive a retry here.
    let lifecycle = [
        JobPhase::Queued,
        JobPhase::Running,
        JobPhase::PausedByUser,
        JobPhase::PausedWhilePlaying,
        JobPhase::Completed,
        JobPhase::Failed,
        JobPhase::Cancelled,
    ]
    .map(|phase| crate::operations::transfers::status(job.kind, &phase, None));
    job.history.retain(|(_, text)| {
        safe_job_text(text)
            && (lifecycle.contains(text)
                || (job.kind == JobKind::Extension && text == RESTARTED)
                || (job.kind == JobKind::ExtensionInstall
                    && matches!(text.as_str(), "Downloading" | "Checking" | "Installing"))
                || job
                    .extension
                    .as_ref()
                    .is_some_and(|ext| ext.steps.contains(text)))
    });
}

/// Free space of the default game location, when one is set.
fn default_free_space(data_home: &Path) -> Option<u64> {
    let locations = super::locations::Locations::load(
        &mygs_library::layout::data(data_home).join("locations.json"),
    )
    .ok()
    .flatten()?;
    super::locations::free_space(locations.default_path()?).ok()
}

/// A failed or cancelled job again, as a new job with the same details.
pub(super) fn resubmit(registry: &Registry, record: &JobRecord) -> Result<JobRecord> {
    ensure!(
        record.phase.finished(),
        "This job is still active. Resume it instead"
    );
    // A job of a store MyGS no longer has would wait forever: no worker takes it.
    ensure!(
        !super::store_content::REMOVED
            .iter()
            .any(|(gone, _)| *gone == record.store),
        "This store is no longer part of MyGS"
    );
    // One unfinished job per game, as `store_ops::queue` has it: two would work in one folder. A
    // save upload touches no game file, so it neither blocks nor waits; Steam's has the game's id.
    let upload = |job: &JobRecord| job.kind == JobKind::CloudUpload;
    ensure!(
        !registry.list().iter().any(|other| {
            !other.phase.finished()
                && other.store == record.store
                && if record.game_id.is_some() {
                    other.game_id == record.game_id && upload(other) == upload(record)
                } else {
                    other.kind == record.kind && other.title == record.title
                }
        }),
        "{}",
        crate::operations::transfers::GAME_BUSY
    );
    let mut payload = record.payload.clone();
    if let Some(details) = payload.as_object_mut() {
        details.remove("outcome");
        details.remove("keep_data");
    }
    registry.submit_one_per_game(
        record.kind,
        &record.store,
        record.game_id.clone(),
        record.title.clone(),
        record.cover.clone(),
        payload,
    )
}

/// Changes a compatibility tool job. Cancel keeps partial data for a retry.
pub(super) async fn manage_tool_job(registry: &Registry, operation: &str, id: &str) -> Result<()> {
    let record = registry
        .get(id)
        .filter(|r| r.store == mygs_runners::TOOL_STORE)
        .context("Download was not found")?;
    match operation {
        "pause" => registry.pause(id).await?,
        "cancel" => {
            registry.cancel(id, true).await?;
        }
        "resume" if record.phase.finished() => {
            resubmit(registry, &record)?;
        }
        "resume" => registry.resume(id)?,
        _ => bail!("Unknown download action"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_downloads::{JobKind, Progress, Settings};

    fn record(id: &str, phase: JobPhase, rate: Option<u64>) -> JobRecord {
        JobRecord {
            id: id.into(),
            kind: JobKind::Download,
            store: "steam".into(),
            game_id: Some("steam:620".into()),
            title: Some("Portal 2".into()),
            cover: None,
            created: 1,
            updated: 1,
            order: 1,
            phase,
            status: String::new(),
            progress: Progress {
                bytes_per_second: rate,
                ..Progress::default()
            },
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

    #[test]
    fn list_sums_running_speed_and_counts_running_jobs() {
        let reply = list(
            vec![
                record("a", JobPhase::Running, Some(100)),
                record("b", JobPhase::Running, None),
                record("c", JobPhase::PausedByUser, Some(7)),
                record("d", JobPhase::Completed, Some(9)),
            ],
            Some(42),
            false,
        );
        assert_eq!(
            reply["summary"],
            json!({"bytes_per_second": 100, "active": 2, "free_space": 42})
        );
        assert_eq!(reply["jobs"].as_array().unwrap().len(), 4);
        assert_eq!(
            reply["jobs"][2]["phase"],
            json!({"state": "paused_by_user"})
        );
        assert_eq!(
            list(vec![], None, false)["summary"]["free_space"],
            Value::Null
        );
    }

    #[test]
    fn list_filters_by_kind_and_counts_only_the_listed_jobs() {
        let mut upload = record("u", JobPhase::Running, Some(50));
        upload.kind = JobKind::CloudUpload;
        let mut tool = record("t", JobPhase::Completed, None);
        tool.kind = JobKind::ToolInstall;
        let jobs = vec![record("a", JobPhase::Running, Some(100)), upload, tool];
        let request = |value: Value| {
            let mut map = Map::new();
            map.insert("kinds".into(), value);
            map
        };
        let wanted = kinds(&request(json!(["download", "tool_install", "later_kind"])))
            .unwrap()
            .unwrap();
        let reply = list(filter(jobs.clone(), Some(&wanted), None), None, false);
        let ids = reply["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|j| j["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["a", "t"]);
        assert_eq!(reply["summary"]["bytes_per_second"], 100);
        assert_eq!(reply["summary"]["active"], 1);
        // Without `kinds` every job is listed, as before.
        assert_eq!(kinds(&Map::new()).unwrap(), None);
        assert_eq!(filter(jobs, None, None).len(), 3);
        assert!(kinds(&request(json!("download"))).is_err());
        assert!(kinds(&request(json!([1]))).is_err());
    }

    #[test]
    fn paired_stage_keeps_its_word_and_unit_when_the_message_names_a_path() {
        let mut job = record("a", JobPhase::Running, None);
        job.kind = JobKind::Extension;
        job.status = "/home/owner/private.dat".into();
        job.stage = Some(mygs_downloads::JobStage {
            index: 0,
            count: 1,
            word: "Writing".into(),
            unit: Some("files".into()),
            message: Some("/home/owner/private.dat".into()),
        });
        let reply = list(vec![job], None, true);
        assert_eq!(reply["jobs"][0]["status"], "Writing");
        assert_eq!(
            reply["jobs"][0]["stage"],
            json!({"index":0,"count":1,"word":"Writing","unit":"files"})
        );
    }

    #[test]
    fn paired_record_carries_a_known_step_only() {
        let mut waiting = record("a", JobPhase::Running, None);
        waiting.step = Some("Waiting for Steam".into());
        waiting.progress.step = Some("Waiting for Steam".into());
        let mut odd = record("b", JobPhase::Running, None);
        odd.step = Some("/home/owner/steamapps".into());
        let reply = list(vec![waiting, odd], None, true);
        assert_eq!(reply["jobs"][0]["step"], "Waiting for Steam");
        assert_eq!(reply["jobs"][0]["progress"]["step"], "Waiting for Steam");
        assert!(reply["jobs"][1].get("step").is_none());
        // The owner's list carries it as well.
        let mut owner = record("c", JobPhase::Queued, None);
        owner.step = Some("Queued".into());
        assert_eq!(list(vec![owner], None, false)["jobs"][0]["step"], "Queued");
    }

    #[test]
    fn owner_and_paired_lists_carry_a_failed_uninstall_code() {
        let mut failed = record("a", JobPhase::Failed, None);
        failed.kind = JobKind::Uninstall;
        failed.status = "This Steam installation is not managed by MyGS".into();
        failed.last_error_code = Some("uninstall-by-client".into());
        let mut odd = failed.clone();
        odd.id = "b".into();
        odd.last_error_code = Some("/home/owner/steamapps".into());
        let owner = list(vec![failed.clone(), odd.clone()], None, false);
        assert_eq!(owner["jobs"][0]["last_error_code"], "uninstall-by-client");
        let paired = list(vec![failed, odd], None, true);
        assert_eq!(paired["jobs"][0]["last_error_code"], "uninstall-by-client");
        assert_eq!(paired["jobs"][0]["status"], "Failed");
        assert!(paired["jobs"][1].get("last_error_code").is_none());
    }

    #[test]
    fn paired_failure_keeps_the_host_restart_status() {
        let mut job = record("a", JobPhase::Failed, None);
        job.kind = JobKind::Extension;
        job.status = "MyGS restarted while this was running.".into();
        job.history = vec![(1, job.status.clone())];
        let reply = list(vec![job], None, true);
        assert_eq!(
            reply["jobs"][0]["status"],
            "MyGS restarted while this was running."
        );
        assert_eq!(
            reply["jobs"][0]["history"],
            json!([[1, "MyGS restarted while this was running."]])
        );
    }

    #[test]
    fn a_job_of_a_removed_store_is_not_submitted_again() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::open(
            dir.path().join("jobs"),
            Settings::default(),
            Arc::new(crate::operations::transfers::SystemClock),
        )
        .unwrap();
        let mut cancelled = record("previous", JobPhase::Cancelled, None);
        cancelled.kind = JobKind::ToolInstall;
        cancelled.store = "ubisoft".into();
        assert!(resubmit(&registry, &cancelled).is_err());
        assert!(registry.list().is_empty(), "nothing queued");
    }

    #[test]
    fn a_game_with_an_unfinished_job_of_any_kind_gets_no_second_one() {
        use JobKind::{CloudUpload, Download, Move, Repair, Uninstall, Update};
        for (ended, waits, allowed) in [
            (Update, Repair, false),
            (Update, Update, false),
            (Uninstall, Download, false),
            (Download, Move, false),
            (Download, CloudUpload, true),
            (CloudUpload, Download, true),
            (CloudUpload, CloudUpload, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let registry = Registry::open(
                dir.path().join("jobs"),
                Settings::default(),
                Arc::new(crate::operations::transfers::SystemClock),
            )
            .unwrap();
            let submit = |game: &str| {
                let game = Some(game.to_owned());
                registry
                    .submit(waits, "steam", game, None, None, json!({}))
                    .unwrap()
            };
            let mut again = record("ended", JobPhase::Cancelled, None);
            again.kind = ended;
            submit("steam:400");
            submit("steam:620");
            let queued = resubmit(&registry, &again);
            assert_eq!(queued.is_ok(), allowed, "{ended:?} beside {waits:?}");
        }
    }

    #[tokio::test]
    async fn resuming_a_cancelled_tool_job_submits_it_again_once() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::open(
            dir.path().join("jobs"),
            Settings::default(),
            Arc::new(crate::operations::transfers::SystemClock),
        )
        .unwrap();
        let game = registry
            .submit(
                JobKind::Download,
                "steam",
                Some("steam:620".into()),
                None,
                None,
                json!({}),
            )
            .unwrap();
        let payload = json!({"kind": "proton", "version": "test"});
        let first = registry
            .submit(
                JobKind::ToolInstall,
                mygs_runners::TOOL_STORE,
                Some("proton:test".into()),
                None,
                None,
                payload.clone(),
            )
            .unwrap();
        assert!(manage_tool_job(&registry, "pause", &game.id).await.is_err());
        assert!(
            manage_tool_job(&registry, "pause", "missing")
                .await
                .is_err()
        );
        manage_tool_job(&registry, "cancel", &first.id)
            .await
            .unwrap();
        let cancelled = registry.get(&first.id).unwrap();
        assert_eq!(cancelled.phase, JobPhase::Cancelled);
        assert_eq!(cancelled.payload["keep_data"], true);

        manage_tool_job(&registry, "resume", &first.id)
            .await
            .unwrap();
        let again = registry
            .list()
            .into_iter()
            .find(|job| job.store == mygs_runners::TOOL_STORE && job.id != first.id)
            .expect("new tool job");
        assert_eq!(again.payload, payload);
        assert_eq!(again.phase, JobPhase::Queued);
        assert!(
            manage_tool_job(&registry, "resume", &first.id)
                .await
                .is_err(),
            "one active job per tool"
        );
    }
}
