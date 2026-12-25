//! The jobs of a store-type extension (download, update, verify, repair, move, uninstall,
//! import). Each run asks the adapter for a `job.plan` with typed protocol 3 parameters and
//! runs it like a page job: `myguardian` owns the worker, progress comes over its fd, and a
//! stop or cancel ends it. A worker that dies before it reports an outcome fails the job, so
//! no game is left installing.
use super::Shared;
use crate::host_library::PageOf;
use crate::operations::transfers::{WorkFuture, Worker};
use mygs_downloads::{ErrorCategory, JobError, JobRecord, Outcome, Progress};
use mygs_extension::adapter::AdapterError;
use mygs_extension::protocol::{JobPlan, JobPlanParams, JobResume};
use mygs_extension::protocol3::JobParamsV3;
use mygs_store_contract::codes;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use tokio::sync::watch;

pub(super) struct ExtensionStoreWorker(pub(super) Weak<Shared>);

fn error(category: ErrorCategory, code: &str, message: &str, cause: String) -> JobError {
    JobError {
        retry_after: None,
        category,
        code: Some(code.into()),
        message: message.into(),
        cause: cause.replace(['\r', '\n'], " "),
        input: None,
    }
}

fn unavailable(cause: String) -> JobError {
    error(
        ErrorCategory::Temporary,
        codes::EXTENSION_UNAVAILABLE,
        "The extension of this store is not installed",
        cause,
    )
}

fn failed(cause: String) -> JobError {
    error(
        ErrorCategory::Internal,
        codes::STORE_FAILED,
        "The store extension could not plan this job.",
        cause,
    )
}

impl Worker for ExtensionStoreWorker {
    fn start(
        &self,
        record: &JobRecord,
        progress: watch::Sender<Progress>,
        stop: watch::Receiver<bool>,
    ) -> WorkFuture {
        let (host, record) = (self.0.clone(), record.clone());
        Box::pin(async move {
            let Some(shared) = host.upgrade() else {
                return Ok(Outcome::Stopped);
            };
            let result = run(&shared, &record, progress, stop).await;
            let outcome = match &result {
                Ok(Outcome::Completed(_)) => "completed",
                Ok(Outcome::Stopped) => "stopped",
                Err(_) => "failed",
            };
            if !shared
                .shutting_down
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                finished(&shared, &record, outcome).await;
                shared.library.reload_because("store-job").await;
            }
            result
        })
    }
}

/// Tells the adapter how its job ended, so it can tidy its own records.
async fn finished(shared: &Arc<Shared>, record: &JobRecord, outcome: &str) {
    let Some(supervisor) = shared.library.0.lock().await.supervisor(&record.store) else {
        return;
    };
    let _hold = supervisor.hold();
    let game = record
        .game_id
        .as_deref()
        .map(|g| g.strip_prefix(&format!("{}:", record.store)).unwrap_or(g));
    let notice = json!({"job": record.kind, "game": game, "outcome": outcome});
    if let Err(e) = supervisor.call("job.finished", notice).await {
        mygs_library::log::line(
            "jobs",
            &format!("MyGS job {}: job.finished not delivered: {e:#}", record.id),
        );
    }
}

async fn run(
    shared: &Arc<Shared>,
    record: &JobRecord,
    progress: watch::Sender<Progress>,
    stop: watch::Receiver<bool>,
) -> Result<Outcome, JobError> {
    let ext = record.store.as_str();
    // The store went away (a removed extension): `requeue_failed` resumes on this code.
    shared
        .stores
        .store_registry()
        .and_then(|stores| stores.policy(ext))
        .map_err(|e| unavailable(format!("{e:#}")))?;
    let input = mygs_downloads::store_job_input(record)
        .ok_or_else(|| failed("not a store install job".into()))?;
    if input.cancelled && input.keep_data {
        return Ok(Outcome::Completed(Value::Null));
    }
    let game = input
        .game
        .strip_prefix(&format!("{ext}:"))
        .unwrap_or(&input.game)
        .to_owned();
    let target = shared
        .library
        .target(PageOf::Extension(ext))
        .await
        .map_err(|r| unavailable(r.message))?;
    // The folder saved when the job was queued; a job queued by an older host has none.
    let saved = input.payload["location"].as_str().map(PathBuf::from);
    let location = {
        let shared = shared.clone();
        let ext = ext.to_owned();
        super::blocking(move || -> anyhow::Result<Option<PathBuf>> {
            saved
                .or_else(|| super::game_folders::for_source(&shared, &ext))
                .map(|folder| super::game_folders::create(&folder))
                .transpose()
        })
        .await
        .map_err(|e| failed(format!("{e:#}")))?
    };
    let action = json!(input.action).as_str().unwrap_or_default().to_owned();
    let params = JobParamsV3 {
        action: action.clone(),
        location: location.clone(),
        version: None,
        channel: None,
        inputs: Default::default(),
        profile: None,
        payload: input.payload["store"].clone(),
        device: target.supervisor.device().cloned(),
    };
    let Value::Object(params) = json!(params) else {
        unreachable!("typed params are an object");
    };
    let request = JobPlanParams {
        job: action,
        game: Some(game),
        params,
        cleanup: input.cancelled,
        resume: record.stage.as_ref().map(|stage| JobResume {
            step: stage.index,
            done: record.progress.done,
            total: record.progress.total,
        }),
    };
    let _hold = target.supervisor.hold();
    // Planning is never retried: a crash here fails the job.
    let reply = target
        .supervisor
        .call("job.plan", json!(request))
        .await
        .map_err(|e| match e.downcast_ref::<AdapterError>() {
            Some(a) => match codes::category(&a.code) {
                Some(category) => error(
                    category,
                    &a.code,
                    "The store extension refused this job.",
                    a.message.clone(),
                ),
                None => failed(format!("{e:#}")),
            },
            None => unavailable(format!("{e:#}")),
        })?;
    let plan: JobPlan =
        serde_json::from_value(reply).map_err(|e| failed(format!("invalid job.plan: {e}")))?;
    let mut roots = target.roots;
    // The game location MyGS chose is the job's own folder.
    roots.user.extend(location);
    let (release, _current) = super::extension_jobs::enabled_release(roots.install.clone())
        .await
        .map_err(|r| unavailable(r.message))?;
    let plan = super::blocking(move || {
        plan.validate(&roots)?;
        crate::host_library::create_writable(&plan.writable, &roots)?;
        Ok::<_, anyhow::Error>(plan)
    })
    .await
    .map_err(|e| failed(format!("{e:#}")))?;
    let guardian = shared
        .options
        .backend
        .with_file_name(mygs_library::programs::GUARDIAN);
    super::extension_worker::run(
        &guardian,
        &plan,
        &record.id,
        input.cancelled,
        Some(release),
        stop,
        |_, p| {
            let _ = progress.send(p);
        },
    )
    .await
}
