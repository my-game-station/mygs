//! Review and copy only explicitly mapped native game saves on this device.
use anyhow::{Context, Result, bail, ensure};
use mygs_store_steam::native_saves::{
    self, MigrationPreview, NativeBackend, NativeBinding, SaveDirectory,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
struct Job {
    state: Value,
    worker_active: bool,
    review: Option<Arc<MigrationPreview>>,
    cancel: Arc<AtomicBool>,
    account: String,
    created: Instant,
}
static JOBS: OnceLock<Mutex<BTreeMap<String, Job>>> = OnceLock::new();
fn jobs() -> &'static Mutex<BTreeMap<String, Job>> {
    JOBS.get_or_init(Default::default)
}
fn lock_registry(
    map: &Mutex<BTreeMap<String, Job>>,
) -> std::sync::MutexGuard<'_, BTreeMap<String, Job>> {
    // Poison recovery is restricted to snapshot/cancellation bookkeeping. New I/O
    // approvals below reject a poisoned registry until the app restarts.
    super::jobs::lock(map)
}
fn lock_jobs() -> std::sync::MutexGuard<'static, BTreeMap<String, Job>> {
    lock_registry(jobs())
}
fn job_active(job: &Job) -> bool {
    job.worker_active
}

fn begin_copy(job: &mut Job, write: impl FnOnce(&Value) -> Result<()>) -> Result<()> {
    let mut proposed = job.state.clone();
    proposed["state"] = json!("copying");
    super::jobs::admit(&mut job.state, proposed, write)?;
    job.worker_active = true;
    Ok(())
}
pub(crate) fn active() -> bool {
    lock_jobs().values().any(job_active)
}

fn id(p: &Value, key: &str) -> Result<String> {
    let id = p[key].as_str().context("Missing native save operation")?;
    ensure!(
        !id.is_empty()
            && id.len() < 100
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "Invalid native save operation"
    );
    Ok(id.into())
}
fn path(id: &str) -> Result<std::path::PathBuf> {
    Ok(mygs_store_steam::default_root()?
        .join("native-save-jobs")
        .join(format!("{id}.json")))
}
fn persist(value: &Value) -> Result<()> {
    let path = path(
        value["operationId"]
            .as_str()
            .context("Missing job identity")?,
    )?;
    let parent = path.parent().unwrap();
    super::jobs::persist(&path, value)?;
    if value["state"] == "completed" && value["error"].is_null() {
        // History cleanup cannot turn a completed save copy into a failure.
        let _ = super::history::prune(parent);
    }
    Ok(())
}
fn finish_in(
    map: &Mutex<BTreeMap<String, Job>>,
    id: &str,
    result: Result<()>,
    write: impl Fn(&Value) -> Result<()>,
) {
    if let Some(job) = lock_registry(map).get_mut(id) {
        job.worker_active = false;
        job.review = None;
        let error = result.err().map(|error| format!("{error:#}"));
        let state = if error.is_none() {
            "completed"
        } else if job.cancel.load(Ordering::Acquire) {
            "cancelled"
        } else {
            "failed"
        };
        if !job.state.is_object() {
            job.state = json!({"operationId":id});
        }
        job.state["state"] = json!(state);
        job.state["error"] = json!(error);
        if write(&job.state).is_err() {
            job.state["error"] = json!(match error {
                Some(error) => format!(
                    "{error}; Save migration status could not be persisted. Existing progress was retained."
                ),
                None =>
                    "Save migration status could not be persisted. Existing progress was retained."
                        .into(),
            });
        }
    }
}
async fn supervise_preview(
    registry: &Mutex<BTreeMap<String, Job>>,
    id: &str,
    worker: impl FnOnce() -> Result<MigrationPreview> + Send + 'static,
    write: impl Fn(&Value) -> Result<()> + Send,
) {
    let result = super::jobs::supervise(
        worker,
        "Native save review stopped unexpectedly. Original progress was retained",
    )
    .await;
    let outcome = (|| -> Result<()> {
        let review = result?;
        ensure!(
            !registry.is_poisoned(),
            "Native save review state was interrupted. Restart MyGS before reviewing a new copy"
        );
        let summary =
            serde_json::to_value(&review.summary).context("Save review could not be encoded")?;
        let mut jobs = lock_registry(registry);
        if let Some(job) = jobs.get_mut(id) {
            job.worker_active = false;
            if job.cancel.load(Ordering::Acquire) {
                job.state["state"] = json!("cancelled");
            } else {
                job.state["summary"] = summary;
                job.state["reviewId"] = json!(id);
                job.state["state"] = json!("ready");
                job.review = Some(Arc::new(review));
            }
            write(&job.state)?;
        }
        Ok(())
    })();
    if let Err(error) = outcome {
        finish_in(registry, id, Err(error), write);
    }
}
async fn supervise_copy(
    registry: &Mutex<BTreeMap<String, Job>>,
    id: &str,
    worker: impl FnOnce() -> Result<()> + Send + 'static,
    write: impl Fn(&Value) -> Result<()> + Send,
) {
    // Awaiting the JoinHandle is essential: a panic is a finished worker, not live I/O.
    let outcome = super::jobs::supervise(
        worker,
        "Native save copy stopped unexpectedly. Review the existing mapping before retrying",
    )
    .await;
    finish_in(registry, id, outcome, write);
}

fn binding(backend: NativeBackend, account: &str) -> Result<NativeBinding> {
    Ok(NativeBinding {
        backend,
        roots: native_saves::target_roots(backend, account)?,
        directories: vec![],
        accepted_migration: false,
    })
}
pub async fn dispatch(
    context: Arc<dyn super::OwnerContext>,
    operation: &str,
    p: &Value,
) -> Result<Value> {
    ensure!(
        p.get("hostId").is_none_or(|host| host == "local"),
        "Manage native game saves on their host"
    );
    match operation {
        "steam.native-saves.inspect" => {
            let app = id(p, "appId")?;
            mygs_store_steam::valid_app(&app)?;
            let account = context.verified_steam_account().await?;
            let root = mygs_store_steam::default_root()?;
            let previous = native_saves::inspect(&root, &app, &account)?;
            Ok(
                json!({"appId":app,"steamId":account,"previous":previous,"targets":{"hybrid":native_saves::target_roots(NativeBackend::Hybrid,&account)?,"standalone":native_saves::target_roots(NativeBackend::Standalone,&account)?},"clientRunning":mygs_store_steam::client::running(),"scope":"Only explicitly selected game save directories are migrated."}),
            )
        }
        "steam.native-saves.preview" => {
            ensure!(
                !jobs().is_poisoned(),
                "Native save state was interrupted. Restart MyGS before reviewing another copy"
            );
            let app = id(p, "appId")?;
            mygs_store_steam::valid_app(&app)?;
            let target: NativeBackend = serde_json::from_value(p["targetBackend"].clone())
                .context("Choose Steam client or standalone mode")?;
            let directories: Vec<SaveDirectory> = serde_json::from_value(p["directories"].clone())
                .context("Choose relative game save directories")?;
            let account = context.verified_steam_account().await?;
            let root = mygs_store_steam::default_root()?;
            native_saves::ensure_copy_authority(&root, &account)?;
            let target = binding(target, &account)?;
            let operation_id = format!("native-save-{}", uuid::Uuid::new_v4());
            let cancel = Arc::new(AtomicBool::new(false));
            let state =
                json!({"operationId":operation_id,"state":"reviewing","summary":null,"error":null});
            {
                ensure!(
                    !jobs().is_poisoned(),
                    "Native save state was interrupted before review admission"
                );
                let mut jobs = lock_jobs();
                jobs.retain(|_, job| {
                    job.created.elapsed().as_secs() < 3600
                        || matches!(job.state["state"].as_str(), Some("reviewing" | "copying"))
                });
                ensure!(jobs.len() < 32, "Too many native save reviews");
                persist(&state)?;
                jobs.insert(
                    operation_id.clone(),
                    Job {
                        state,
                        worker_active: true,
                        review: None,
                        cancel: cancel.clone(),
                        account: account.clone(),
                        created: Instant::now(),
                    },
                );
            }
            let job_id = operation_id.clone();
            tokio::spawn(async move {
                supervise_preview(
                    jobs(),
                    &job_id,
                    move || {
                        native_saves::preview_migration(
                            &root,
                            &app,
                            &account,
                            target,
                            directories,
                            &|| cancel.load(Ordering::Acquire),
                        )
                    },
                    persist,
                )
                .await;
            });
            Ok(json!({"operationId":operation_id}))
        }
        "steam.native-saves.status" => {
            let id = id(p, "operationId")?;
            if let Some(job) = lock_jobs().get(&id) {
                return Ok(job.state.clone());
            }
            let file = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path(&id)?)?;
            ensure!(
                file.metadata()?.is_file() && file.metadata()?.len() <= 16 * 1024 * 1024,
                "Native save journal is invalid"
            );
            let mut bytes = vec![];
            file.take(16 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
            let mut state: Value = serde_json::from_slice(&bytes)?;
            ensure!(
                state["operationId"] == id,
                "Native save journal identity changed"
            );
            if matches!(
                state["state"].as_str(),
                Some("reviewing" | "ready" | "copying")
            ) {
                state["state"] = json!("failed");
                state["error"] = json!(
                    "Native save migration was interrupted. Original progress was retained. Review the source and destination again before continuing."
                );
                persist(&state)?;
            }
            Ok(state)
        }
        "steam.native-saves.cancel" => {
            let id = id(p, "operationId")?;
            let mut jobs = lock_jobs();
            let job = jobs
                .get_mut(&id)
                .context("Native save review is unavailable")?;
            job.cancel.store(true, Ordering::Release);
            if job.state["state"] == "ready" {
                job.state["state"] = json!("cancelled");
                job.review = None;
                persist(&job.state)?;
            }
            Ok(json!({"ok":true}))
        }
        "steam.native-saves.apply" => {
            ensure!(
                !jobs().is_poisoned(),
                "Native save state was interrupted. Restart MyGS before starting another copy"
            );
            ensure!(
                p["confirmed"] == true,
                "Review and confirm this native save migration"
            );
            let id = id(p, "reviewId")?;
            let (review, account, cancel) = {
                let jobs = lock_jobs();
                let job = jobs
                    .get(&id)
                    .context("Review the native save migration again")?;
                ensure!(
                    job.state["state"] == "ready"
                        && job.created.elapsed().as_secs() < 600
                        && !job.cancel.load(Ordering::Acquire),
                    "Review the native save migration again"
                );
                (
                    job.review
                        .clone()
                        .context("Native save review is unavailable")?,
                    job.account.clone(),
                    job.cancel.clone(),
                )
            };
            ensure!(
                context.verified_steam_account().await? == account,
                "Steam account changed; review the native saves again"
            );
            context.idle().await?;
            ensure!(
                context.steam_quiescent().await?,
                "Wait for Steam progress cleanup before migrating its saves"
            );
            let ownership = context.hold_admission()?;
            let root = mygs_store_steam::default_root()?;
            native_saves::ensure_copy_authority(&root, &account)?;
            {
                let mut jobs = lock_jobs();
                let job = jobs
                    .get_mut(&id)
                    .context("Native save review is unavailable")?;
                ensure!(
                    job.state["state"] == "ready" && !job.cancel.load(Ordering::Acquire),
                    "Native save review already used"
                );
                ensure!(
                    !JOBS.get().is_some_and(Mutex::is_poisoned),
                    "Native save state was interrupted before copy admission"
                );
                begin_copy(job, persist)?;
            }
            let job_id = id.clone();
            tokio::spawn(async move {
                let worker_id = job_id.clone();
                supervise_copy(jobs(),&job_id,move|| {
                    let _ownership=ownership;
                    native_saves::prepare_reviewed_destination(&review)?;
                    native_saves::apply_migration(
                        &root,
                        &review,
                        &|| cancel.load(Ordering::Acquire),
                        &|| native_saves::ensure_copy_authority(&root, &account),
                    )?;
                    {
                        let mut jobs=lock_jobs();
                        if let Some(job) = jobs.get_mut(&worker_id) {
                            job.state["mappingApplied"] = json!(true);
                            let _ = persist(&job.state);
                        }
                    }
                    let preference = match review.summary.target.backend {
                        NativeBackend::Hybrid => mygs_store_steam::policy::Preference::Hybrid,
                        NativeBackend::Standalone => {
                            mygs_store_steam::policy::Preference::Standalone
                        }
                    };
                    mygs_store_steam::policy::save_game_preference(&root,&review.summary.app_id,Some(preference)).context("Saves were migrated, but the game mode could not be saved. Choose the reviewed mode in Game options")?;
                    Ok(())
                },persist).await;
            });
            Ok(json!({"operationId":id}))
        }
        _ => bail!("Unknown native save migration action"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn paired_clients_cannot_request_native_save_migrations() {
        for operation in ["inspect", "preview", "status", "apply", "cancel"] {
            let result = dispatch(
                Arc::new(super::super::DeniedContext),
                &format!("steam.native-saves.{operation}"),
                &json!({"hostId":"remote","appId":"123","confirmed":true}),
            )
            .await;
            assert!(result.unwrap_err().to_string().contains("their host"));
        }
    }
    #[tokio::test]
    async fn copying_requires_an_explicit_review_confirmation() {
        assert!(
            dispatch(
                Arc::new(super::super::DeniedContext),
                "steam.native-saves.apply",
                &json!({"reviewId":"native-save-fixture"})
            )
            .await
            .unwrap_err()
            .to_string()
            .contains("Review and confirm")
        );
    }
    #[test]
    fn operation_ids_cannot_escape_the_private_journal() {
        for value in ["", "../escape", "/absolute", ".", "..", "id/file"] {
            assert!(id(&json!({"operationId":value}), "operationId").is_err());
        }
    }
    #[test]
    fn failed_copy_journal_write_does_not_leave_an_active_workerless_job() {
        let mut job = Job {
            worker_active: false,
            state: json!({"operationId":"native-save-test","state":"ready"}),
            review: None,
            cancel: Arc::new(AtomicBool::new(false)),
            account: "76561198000000000".into(),
            created: Instant::now(),
        };
        let mut worker_started = false;
        let result = begin_copy(&mut job, |_| {
            Err(anyhow::anyhow!("fixture journal failure"))
        });
        if result.is_ok() {
            worker_started = true;
        }
        assert!(result.is_err());
        assert!(!worker_started);
        assert!(!job_active(&job));
        assert_eq!(job.state["state"], "ready");
        job.cancel.store(true, Ordering::Release);
        job.state["state"] = json!("cancelled");
        assert!(
            !job_active(&job),
            "Cancelled review must not block exit or sign-out"
        );
    }
}

#[cfg(test)]
mod worker_supervision_tests {
    use super::*;
    fn job(id: &str, state: &str) -> Job {
        Job {
            worker_active: matches!(state, "reviewing" | "copying"),
            state: json!({"operationId":id,"state":state}),
            review: None,
            cancel: Arc::new(AtomicBool::new(false)),
            account: "76561198000000000".into(),
            created: Instant::now(),
        }
    }
    #[tokio::test]
    async fn panicking_copy_finishes_only_its_known_job_even_when_registry_is_poisoned() {
        let registry = Arc::new(Mutex::new(BTreeMap::from([
            ("failed".into(), job("failed", "copying")),
            ("other".into(), job("other", "reviewing")),
        ])));
        let poisoned = registry.clone();
        supervise_copy(
            &registry,
            "failed",
            move || {
                let _held = poisoned.lock().unwrap();
                panic!("fixture worker panic");
            },
            |_| Ok(()),
        )
        .await;
        assert!(registry.is_poisoned());
        let jobs = lock_registry(&registry);
        assert_eq!(jobs["failed"].state["state"], "failed");
        assert!(!job_active(&jobs["failed"]));
        assert!(job_active(&jobs["other"]));
        assert!(
            jobs["failed"].state["error"]
                .as_str()
                .unwrap()
                .contains("stopped unexpectedly")
        );
    }
    #[tokio::test]
    async fn panicking_preview_does_not_leave_a_workerless_active_review() {
        let registry = Mutex::new(BTreeMap::from([(
            "review".into(),
            job("review", "reviewing"),
        )]));
        supervise_preview(
            &registry,
            "review",
            || -> Result<MigrationPreview> {
                panic!("fixture review panic");
            },
            |_| Ok(()),
        )
        .await;
        let jobs = lock_registry(&registry);
        assert_eq!(jobs["review"].state["state"], "failed");
        assert!(!job_active(&jobs["review"]));
    }
    #[test]
    fn owner_error_keeps_the_operation_cause_when_status_persistence_also_fails() {
        let registry = Mutex::new(BTreeMap::from([("copy".into(), job("copy", "copying"))]));
        finish_in(
            &registry,
            "copy",
            Err(anyhow::anyhow!("source directory is unavailable")
                .context("Copy preparation failed")),
            |_| Err(anyhow::anyhow!("journal failure")),
        );
        let jobs = lock_registry(&registry);
        let error = jobs["copy"].state["error"].as_str().unwrap();
        assert!(error.contains("Copy preparation failed: source directory is unavailable"));
        assert!(error.contains("could not be persisted"));
        assert!(!job_active(&jobs["copy"]));
    }
}
