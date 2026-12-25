//! `("steam", CloudUpload)` and `("epic-cloud", CloudUpload)` jobs:
//! a post-game upload that failed is retried by the host and shows in Downloads.
//! The Cloud journal entry (Steam) or pending upload (Epic) stays the source of truth; a job
//! only drives its retry, so losing a job loses nothing.
use super::transfers::{Registry, WorkFuture, Worker};
use anyhow::Result;
use mygs_downloads::{ErrorCategory, JobError, JobKind, JobPhase, JobRecord, Outcome, Progress};
use mygs_store_contract::{StoreError, codes};
use mygs_store_steam::standalone::cloud::{CloudState, CloudSummary};
use serde_json::json;
use std::{future::Future, pin::Pin, sync::Arc};
use tokio::sync::watch;

// Cloud upload retry jobs are host-owned per store.
pub const STORE: &str = "steam";
/// Epic cloud uploads run as jobs of their own store, so Epic's download queue (one
/// operation per game) never waits on them.
pub const EPIC_CLOUD_STORE: &str = "epic-cloud";
/// Retries the journal entry with this recovery id until the job's stop turns true;
/// returns the state it ended in.
pub type Upload = Arc<
    dyn Fn(
            String,
            watch::Receiver<bool>,
        ) -> Pin<Box<dyn Future<Output = Result<CloudState>> + Send>>
        + Send
        + Sync,
>;

pub struct CloudUploadWorker {
    pub upload: Upload,
    /// A game owns the host: the upload waits (its game may be writing the same saves).
    pub playing: Arc<dyn Fn() -> bool + Send + Sync>,
}

/// A Cloud upload that failed for a while waits an hour between tries.
const CLOUD_RETRY_SECONDS: u32 = 3600;
fn temporary(message: &str, cause: String) -> JobError {
    JobError {
        retry_after: None,
        category: ErrorCategory::Temporary,
        code: None,
        message: message.into(),
        cause,
        input: None,
    }
}

/// The job outcome of one Steam retry, decided by the typed code Steam's adapter gives the
/// failure.
pub fn outcome(result: Result<CloudState>) -> Result<Outcome, JobError> {
    let error = match result {
        Ok(CloudState::UpToDate) => return Ok(Outcome::Completed(json!({"state": "up_to_date"}))),
        Ok(state) => {
            return Err(JobError {
                retry_after: Some(CLOUD_RETRY_SECONDS),
                ..temporary("Cloud upload did not finish", format!("state {state:?}"))
            });
        }
        Err(error) => error,
    };
    // A failed setup step on this host ends the job quietly: the journal counts it, and the
    // entry is queued again an hour later, at most three times until a launch or Retry.
    if mygs_store_steam::standalone::cloud::setup_failure(&error) {
        mygs_library::log::line("cloud", &format!("Steam Cloud setup failed: {error:#}"));
        return Ok(Outcome::Completed(json!({"state": "setup_failed"})));
    }
    decided(
        &mygs_store_steam::contract::store_error(&error),
        format!("{error:#}"),
        "Connect the original Steam account",
        Keyring::Waits,
    )
    .map_err(|error| match error.category {
        ErrorCategory::Temporary => JobError {
            retry_after: Some(CLOUD_RETRY_SECONDS),
            ..error
        },
        _ => error,
    })
    // A background retry never asks the owner: an account or progress problem ends
    // it quietly; the journal keeps the entry for the next launch or Retry.
    .or_else(|error| match error.category {
        ErrorCategory::Temporary => Err(error),
        _ => {
            mygs_library::log::line(
                "cloud",
                &format!("Steam Cloud upload waits for a launch: {}", error.cause),
            );
            Ok(Outcome::Completed(json!({"state": "waiting_for_launch"})))
        }
    })
}

/// What a locked desktop keyring means for a store's retry.
enum Keyring {
    /// Steam: the account loop already says "Unlock the keyring" on the account card, so
    /// the retry waits instead of asking the owner again.
    Waits,
    /// Epic: the retry asks the owner, like any other account problem.
    AsksOwner,
}

/// The job outcome of a failed retry from its store's code. `account` is the store's fix
/// for an account problem.
fn decided(
    typed: &StoreError,
    cause: String,
    account: &str,
    keyring: Keyring,
) -> Result<Outcome, JobError> {
    match typed.code.as_str() {
        codes::KEYRING_LOCKED if matches!(keyring, Keyring::Waits) => {
            Err(temporary("Cloud upload failed", cause))
        }
        // A launch of the game uploaded it first, or the owner chose a version meanwhile.
        codes::PROGRESS_UNKNOWN => Ok(Outcome::Completed(json!({"state": "done_elsewhere"}))),
        codes::SIGNIN_REQUIRED | codes::KEYRING_LOCKED => Err(JobError {
            retry_after: None,
            category: ErrorCategory::Account,
            code: Some(typed.code.clone()),
            message: account.into(),
            cause,
            input: None,
        }),
        codes::CLOUD_CONFLICT => Err(JobError {
            retry_after: None,
            category: ErrorCategory::Integrity,
            code: None,
            message: "Play the game to choose which progress to keep".into(),
            cause,
            input: None,
        }),
        codes::CLOSE_REQUIRED => Err(temporary("Waiting for Steam to close", cause)),
        _ => Err(temporary("Cloud upload failed", cause)),
    }
}

impl Worker for CloudUploadWorker {
    fn start(
        &self,
        record: &JobRecord,
        _progress: watch::Sender<Progress>,
        stop: watch::Receiver<bool>,
    ) -> WorkFuture {
        let (upload, playing, record) = (self.upload.clone(), self.playing.clone(), record.clone());
        Box::pin(async move {
            if record.phase == JobPhase::Cancelled {
                // Cancelling removes nothing: the journal entry keeps the progress.
                return Ok(Outcome::Completed(serde_json::Value::Null));
            }
            let id = record.payload["recoveryId"]
                .as_str()
                .filter(|id| id.len() == 64)
                .ok_or_else(|| JobError {
                    retry_after: None,
                    category: ErrorCategory::Internal,
                    code: None,
                    message: "Cloud upload job is invalid".into(),
                    cause: "missing recoveryId".into(),
                    input: None,
                })?
                .to_owned();
            if playing() {
                return Err(temporary(
                    "Waiting for the game to close",
                    "host busy".into(),
                ));
            }
            // A stop (a launch of the game, or Cancel) ends the retry once its core stopped:
            // the journal entry stays as it was, and Play restores an interrupted download
            outcome(upload(id, stop).await)
        })
    }
}

fn unfinished_upload(job: &JobRecord) -> bool {
    job.kind == JobKind::CloudUpload
        && (job.store == STORE || job.store == EPIC_CLOUD_STORE)
        && !job.phase.finished()
}

/// Uploads the pending cloud saves of this Epic app until the job's stop turns true.
pub type EpicUpload = Arc<
    dyn Fn(String, watch::Receiver<bool>) -> Pin<Box<dyn Future<Output = Result<()>> + Send>>
        + Send
        + Sync,
>;

pub struct EpicUploadWorker {
    pub upload: EpicUpload,
    pub playing: Arc<dyn Fn() -> bool + Send + Sync>,
}

/// The job outcome of one Epic retry, decided by the typed code Epic's adapter gives the
/// failure.
fn epic_outcome(result: Result<()>) -> Result<Outcome, JobError> {
    match result {
        Ok(()) => Ok(Outcome::Completed(json!({"state": "up_to_date"}))),
        Err(error) => decided(
            &mygs_store_epic::store_error_of(&error),
            format!("{error:#}"),
            "Reconnect Epic in Accounts",
            Keyring::AsksOwner,
        )
        .map_err(|failed| JobError {
            retry_after: mygs_store_epic::retry_after(&error),
            ..failed
        }),
    }
}

impl Worker for EpicUploadWorker {
    fn start(
        &self,
        record: &JobRecord,
        _progress: watch::Sender<Progress>,
        stop: watch::Receiver<bool>,
    ) -> WorkFuture {
        let (upload, playing, record) = (self.upload.clone(), self.playing.clone(), record.clone());
        Box::pin(async move {
            if record.phase == JobPhase::Cancelled {
                // Cancelling removes nothing: the pending upload stays for the next launch.
                return Ok(Outcome::Completed(serde_json::Value::Null));
            }
            let app = record.payload["appName"]
                .as_str()
                .filter(|app| !app.is_empty() && app.len() <= 256)
                .ok_or_else(|| JobError {
                    retry_after: None,
                    category: ErrorCategory::Internal,
                    code: None,
                    message: "Cloud upload job is invalid".into(),
                    cause: "missing appName".into(),
                    input: None,
                })?
                .to_owned();
            if playing() {
                return Err(temporary(
                    "Waiting for the game to close",
                    "host busy".into(),
                ));
            }
            // A stop ends the retry once Legendary stopped; the upload stays pending.
            epic_outcome(upload(app, stop).await)
        })
    }
}

/// An uninstall uploads the game's progress itself.
fn uninstalling(jobs: &[JobRecord], game: &str) -> bool {
    jobs.iter().any(|job| {
        job.kind == JobKind::Uninstall
            && !job.phase.finished()
            && job.game_id.as_deref() == Some(game)
    })
}

/// One job per Epic app whose upload after play is pending.
pub fn submit_missing_epic(
    registry: &Registry,
    pending: &[String],
    title: &dyn Fn(&str) -> Option<String>,
) -> Result<usize> {
    let jobs = registry.list();
    let mut submitted = 0;
    for app in pending {
        let game_id = mygs_store_epic::record_game_id(app);
        if jobs
            .iter()
            .any(|job| unfinished_upload(job) && job.payload["gameId"] == game_id)
            || uninstalling(&jobs, &format!("epic:{app}"))
        {
            continue;
        }
        registry.submit(
            JobKind::CloudUpload,
            EPIC_CLOUD_STORE,
            // Cloud upload retry jobs are host-owned per store.
            Some(format!("epic:{app}")),
            title(&game_id),
            None,
            json!({"appName": app, "gameId": game_id}),
        )?;
        submitted += 1;
    }
    Ok(submitted)
}

/// Failed uploads that have no unfinished job yet.
pub fn missing<'a>(failed: &'a [CloudSummary], jobs: &[JobRecord]) -> Vec<&'a CloudSummary> {
    failed
        .iter()
        .filter(|summary| {
            !uninstalling(jobs, &format!("steam:{}", summary.app_id))
                && !jobs.iter().any(|job| {
                    unfinished_upload(job) && job.payload["recoveryId"] == summary.recovery_id
                })
        })
        .collect()
}

/// One job per failed upload; `title` names the game for Downloads.
pub fn submit_missing(
    registry: &Registry,
    failed: &[CloudSummary],
    title: &dyn Fn(&str) -> Option<String>,
) -> Result<usize> {
    let jobs = registry.list();
    let mut submitted = 0;
    for summary in missing(failed, &jobs) {
        // Cloud upload retry jobs are host-owned per store.
        let game = format!("steam:{}", summary.app_id);
        let game_id = mygs_library::sha256_hex(&game);
        registry.submit(
            JobKind::CloudUpload,
            STORE,
            Some(game),
            title(&game_id),
            None,
            json!({"recoveryId": summary.recovery_id, "gameId": game_id, "appId": summary.app_id}),
        )?;
        submitted += 1;
    }
    Ok(submitted)
}

/// A launch of the game uploads its pending progress itself first (its Cloud decision sees
/// the same journal entry), so that game's jobs end here. Waits for a running retry.
pub async fn cancel_for_launch(registry: &Registry, game_id: &str) -> usize {
    let mut cancelled = 0;
    for job in registry.list() {
        if unfinished_upload(&job)
            && job.payload["gameId"] == game_id
            && registry.cancel(&job.id, true).await.is_ok()
        {
            cancelled += 1;
        }
    }
    cancelled
}

#[cfg(test)]
mod tests {
    use super::super::transfers::{Clock, JobEvent};
    use super::*;
    use std::sync::{
        Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    };
    use std::time::Duration;

    struct FakeClock(AtomicU64);
    impl Clock for FakeClock {
        fn now(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
        fn sleep(&self, wait: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            self.0.fetch_add(wait.as_secs(), Ordering::SeqCst);
            Box::pin(tokio::task::yield_now())
        }
        fn jitter(&self) -> f64 {
            0.0
        }
    }
    #[tokio::test]
    async fn a_cloud_upload_retry_gets_the_jobs_stop() {
        let worker = CloudUploadWorker {
            upload: Arc::new(|_, mut stop| {
                Box::pin(async move {
                    tokio::select! {
                        () = tokio::time::sleep(Duration::from_secs(60)) => Ok(CloudState::UpToDate),
                        _ = async { stop.wait_for(|stopped| *stopped).await.is_ok() } => {
                            anyhow::bail!("stopped")
                        }
                    }
                })
            }),
            playing: Arc::new(|| false),
        };
        let record = JobRecord {
            id: "j1".into(),
            kind: JobKind::CloudUpload,
            store: STORE.into(),
            game_id: None,
            title: None,
            cover: None,
            created: 1,
            updated: 1,
            order: 1,
            phase: JobPhase::Running,
            status: String::new(),
            progress: Progress::default(),
            last_error: None,
            last_error_code: None,
            last_error_input: None,
            history: vec![],
            payload: json!({"recoveryId": "a".repeat(64)}),
            stage: None,
            extension: None,
            step: None,
        };
        let (progress, _) = watch::channel(Progress::default());
        let (stop, stopped) = watch::channel(false);
        let started = std::time::Instant::now();
        let work = worker.start(&record, progress, stopped);
        stop.send(true).unwrap();
        assert!(work.await.is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
    }
    fn registry(root: &std::path::Path) -> Registry {
        Registry::open(
            root.to_path_buf(),
            mygs_downloads::Settings::default(),
            Arc::new(FakeClock(AtomicU64::new(1000))),
        )
        .unwrap()
    }
    fn summary(app: u32, id: char) -> CloudSummary {
        CloudSummary {
            recovery_id: id.to_string().repeat(64),
            account_label: "Steam account …0000".into(),
            backend: mygs_store_steam::standalone::cloud::CloudBackend::Standalone,
            app_id: app,
            state: CloudState::PendingUpload,
        }
    }
    fn worker(
        results: Vec<Result<CloudState>>,
        playing: bool,
    ) -> (Arc<CloudUploadWorker>, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let results = Arc::new(Mutex::new(results));
        let counted = calls.clone();
        let upload: Upload = Arc::new(move |_, _| {
            counted.fetch_add(1, Ordering::SeqCst);
            let next = results.lock().unwrap().remove(0);
            Box::pin(async move { next })
        });
        (
            Arc::new(CloudUploadWorker {
                upload,
                playing: Arc::new(move || playing),
            }),
            calls,
        )
    }
    async fn settle(registry: &Registry, id: &str, done: impl Fn(&JobPhase) -> bool) -> JobRecord {
        for _ in 0..500 {
            let record = registry.get(id).unwrap();
            if done(&record.phase) {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("job {id} did not settle: {:?}", registry.get(id));
    }

    /// The outcome follows the typed code of the failure, whatever its wording.
    #[test]
    fn retry_outcomes_follow_the_typed_code() {
        use mygs_store_steam::contract::{Recovery, recovery_error};
        let category = |r| outcome(r).err().map(|e: JobError| (e.category, e.message));
        assert!(matches!(
            outcome(Err(recovery_error(Recovery::Gone("gone")))),
            Ok(Outcome::Completed(_))
        ));
        // An account problem never asks from the background: it ends quietly.
        assert!(matches!(
            outcome(Err(recovery_error(Recovery::Account("other".into())))),
            Ok(Outcome::Completed(_))
        ));
        assert_eq!(
            category(Err(recovery_error(Recovery::CloseSteam))),
            Some((
                ErrorCategory::Temporary,
                "Waiting for Steam to close".into()
            ))
        );
        assert!(matches!(
            outcome(Err(anyhow::anyhow!(
                "cloud-action-required:{{\"state\":\"conflict\",\"actions\":[]}}"
            ))),
            Ok(Outcome::Completed(_))
        ));
        // A failed setup step on this host ends the job quietly; the journal re-queues it
        // an hour later at most three times.
        assert!(matches!(
            outcome(Err(anyhow::anyhow!(
                "cloud-action-required:{{\"actions\":[\"cloud-retry\",\"cloud-local\"],\"code\":\"cloud_setup_unavailable\",\"stage\":\"reference_mounts\",\"state\":\"unavailable\"}}"
            ))),
            Ok(Outcome::Completed(_))
        ));
        // A retry that ended still pending waits an hour too.
        assert_eq!(
            outcome(Ok(CloudState::PendingUpload))
                .err()
                .unwrap()
                .retry_after,
            Some(CLOUD_RETRY_SECONDS)
        );
        // Other failures wait an hour between tries.
        assert_eq!(
            outcome(Err(anyhow::anyhow!("sync failed")))
                .err()
                .unwrap()
                .retry_after,
            Some(CLOUD_RETRY_SECONDS)
        );
        assert_eq!(
            category(Err(anyhow::anyhow!(
                "cloud-action-required:{{\"actions\":[\"cloud-retry\",\"cloud-local\"],\"code\":\"cloud_unavailable\",\"state\":\"unavailable\"}}"
            )))
            .map(|(c, _)| c),
            Some(ErrorCategory::Temporary)
        );
        // A locked keyring keeps a Steam retry waiting: the account card already says so.
        assert_eq!(
            category(Err(mygs_store_steam::contract::helper_failure_for_tests(
                "credential_store_unavailable"
            ))),
            Some((ErrorCategory::Temporary, "Cloud upload failed".into()))
        );
        // Epic: its own adapter decides; a keyring that is locked asks for the account too.
        assert_eq!(
            epic_outcome(Err(anyhow::anyhow!("Connect Epic Games in Accounts first")))
                .err()
                .map(|e| (e.category, e.message)),
            Some((ErrorCategory::Account, "Reconnect Epic in Accounts".into()))
        );
        assert_eq!(
            epic_outcome(Err(anyhow::anyhow!(
                "cloud-action-required:{{\"state\":\"conflict\"}}"
            )))
            .err()
            .map(|e| e.category),
            Some(ErrorCategory::Integrity)
        );
        assert_eq!(
            epic_outcome(Err(anyhow::anyhow!(
                "Legendary timed out. Retry the operation"
            )))
            .err()
            .map(|e| (e.category, e.message)),
            Some((ErrorCategory::Temporary, "Cloud upload failed".into()))
        );
    }

    #[test]
    fn retry_results_map_to_one_job_outcome() {
        let completed = |r| matches!(outcome(r), Ok(Outcome::Completed(_)));
        let category = |r| outcome(r).err().map(|e: JobError| (e.category, e.message));
        assert!(completed(Ok(CloudState::UpToDate)));
        assert!(completed(Err(mygs_store_steam::contract::recovery_error(
            mygs_store_steam::contract::Recovery::Gone(
                "Cloud recovery entry not found; refresh pending progress"
            )
        ))));
        assert_eq!(
            category(Ok(CloudState::PendingUpload)).unwrap().0,
            ErrorCategory::Temporary
        );
        assert!(completed(Err(mygs_store_steam::contract::recovery_error(
            mygs_store_steam::contract::Recovery::Account(
                "Connect the original Steam account before retrying this progress".into()
            )
        ))));
        assert!(completed(Err(anyhow::anyhow!(
            "cloud-action-required:{{\"state\":\"conflict\",\"choice\":\"cloud_conflict\"}}"
        ))));
        assert_eq!(
            category(Err(anyhow::anyhow!("Steam runtime stopped unexpectedly")))
                .unwrap()
                .0,
            ErrorCategory::Temporary
        );
    }

    #[tokio::test]
    async fn a_failed_upload_becomes_one_job_that_is_resumed_at_host_start() {
        let dir = tempfile::tempdir().unwrap();
        let failed = vec![summary(123, 'a'), summary(456, 'b')];
        {
            let registry = registry(dir.path());
            assert_eq!(
                submit_missing(&registry, &failed, &|_| Some("Cuphead".into())).unwrap(),
                2
            );
            assert_eq!(submit_missing(&registry, &failed, &|_| None).unwrap(), 0);
            let jobs = registry.list();
            assert_eq!(jobs.len(), 2);
            assert_eq!(jobs[0].kind, JobKind::CloudUpload);
            assert_eq!(jobs[0].game_id.as_deref(), Some("steam:123"));
            assert_eq!(
                jobs[0].payload["gameId"],
                mygs_library::sha256_hex("steam:123")
            );
            assert_eq!(jobs[0].status, "Queued");
            registry.shutdown().await;
        }
        // Host restart: the queued jobs run once the worker is registered.
        let registry = registry(dir.path());
        let (worker, calls) = worker(
            vec![Ok(CloudState::UpToDate), Ok(CloudState::UpToDate)],
            false,
        );
        registry.register_worker(STORE, JobKind::CloudUpload, worker);
        for job in registry.list() {
            settle(&registry, &job.id, |p| *p == JobPhase::Completed).await;
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        // A finished job does not stop a later failure from getting a new one.
        assert_eq!(
            submit_missing(&registry, &failed[..1], &|_| None).unwrap(),
            1
        );
    }

    #[tokio::test]
    async fn a_temporary_failure_waits_and_retries() {
        let dir = tempfile::tempdir().unwrap();
        let registry = registry(dir.path());
        let (worker, calls) = worker(
            vec![
                Err(anyhow::anyhow!("Steam runtime stopped unexpectedly")),
                Ok(CloudState::UpToDate),
            ],
            false,
        );
        registry.register_worker(STORE, JobKind::CloudUpload, worker);
        submit_missing(&registry, &[summary(123, 'a')], &|_| None).unwrap();
        let id = registry.list()[0].id.clone();
        let done = settle(&registry, &id, |p| *p == JobPhase::Completed).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(
            done.history
                .iter()
                .any(|(_, s)| s.starts_with("Cloud upload failed, retrying"))
        );
    }

    /// An uninstall ends a waiting retry. The store still holds the progress as not uploaded, so
    /// the retry is there again once the uninstall is over without having removed the game.
    #[tokio::test]
    async fn a_retry_comes_again_after_an_uninstall_that_ended_it() {
        let dir = tempfile::tempdir().unwrap();
        let registry = registry(dir.path());
        let failed = [summary(123, 'a')];
        let submit = || {
            let steam = submit_missing(&registry, &failed, &|_| None).unwrap();
            let epic = submit_missing_epic(&registry, &["app".into()], &|_| None).unwrap();
            (steam, epic)
        };
        assert_eq!(submit(), (1, 1));
        for retry in registry.list() {
            registry.cancel(&retry.id, true).await.unwrap();
        }
        let uninstalls = [("steam", "steam:123"), ("epic", "epic:app")].map(|(store, game)| {
            let game = Some(game.to_owned());
            registry
                .submit(JobKind::Uninstall, store, game, None, None, json!({}))
                .unwrap()
        });
        assert_eq!(submit(), (0, 0), "not beside an uninstall");
        for uninstall in uninstalls {
            registry.cancel(&uninstall.id, true).await.unwrap();
        }
        assert_eq!(submit(), (1, 1));
    }

    #[tokio::test]
    async fn an_account_change_waits_quietly_for_a_launch() {
        let dir = tempfile::tempdir().unwrap();
        let registry = registry(dir.path());
        let mut events = registry.subscribe();
        let (worker, _) = worker(
            vec![Err(anyhow::anyhow!(
                "Steam account changed before Cloud retry"
            ))],
            false,
        );
        registry.register_worker(STORE, JobKind::CloudUpload, worker);
        submit_missing(&registry, &[summary(123, 'a')], &|_| None).unwrap();
        let id = registry.list()[0].id.clone();
        let record = settle(&registry, &id, |p| p.finished()).await;
        assert_eq!(record.phase, JobPhase::Completed);
        let mut needs_owner = 0;
        while let Ok(event) = events.try_recv() {
            needs_owner += usize::from(matches!(event, JobEvent::NeedsOwner(ref e) if *e == id));
        }
        assert_eq!(needs_owner, 0, "a background retry never asks");
    }

    #[tokio::test]
    async fn an_epic_launch_stops_its_running_upload_retry() {
        let dir = tempfile::tempdir().unwrap();
        let registry = registry(dir.path());
        let started = Arc::new(tokio::sync::Notify::new());
        let running = started.clone();
        registry.register_worker(
            EPIC_CLOUD_STORE,
            JobKind::CloudUpload,
            Arc::new(EpicUploadWorker {
                upload: Arc::new(move |_, mut stop| {
                    let running = running.clone();
                    Box::pin(async move {
                        running.notify_one();
                        let _ = stop.wait_for(|stopped| *stopped).await;
                        anyhow::bail!("Epic operation cancelled")
                    })
                }),
                playing: Arc::new(|| false),
            }),
        );
        submit_missing_epic(&registry, &["fixture".into()], &|_| None).unwrap();
        started.notified().await;
        let game = mygs_store_epic::record_game_id("fixture");
        let cancelled =
            tokio::time::timeout(Duration::from_secs(5), cancel_for_launch(&registry, &game));
        assert_eq!(cancelled.await.unwrap(), 1);
        registry.shutdown().await;
    }

    fn epic_worker(results: Vec<Result<()>>) -> (Arc<EpicUploadWorker>, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let results = Arc::new(Mutex::new(results));
        let counted = calls.clone();
        let upload: EpicUpload = Arc::new(move |app, _| {
            assert_eq!(app, "fixture");
            counted.fetch_add(1, Ordering::SeqCst);
            let next = results.lock().unwrap().remove(0);
            Box::pin(async move { next })
        });
        (
            Arc::new(EpicUploadWorker {
                upload,
                playing: Arc::new(|| false),
            }),
            calls,
        )
    }

    #[tokio::test]
    async fn a_failed_epic_upload_becomes_one_job_and_an_account_problem_needs_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        let registry = registry(dir.path());
        let mut events = registry.subscribe();
        let (worker, calls) = epic_worker(vec![
            Err(anyhow::anyhow!("Legendary timed out. Retry the operation")),
            Ok(()),
        ]);
        registry.register_worker(EPIC_CLOUD_STORE, JobKind::CloudUpload, worker);
        let pending = vec!["fixture".to_owned()];
        assert_eq!(
            submit_missing_epic(&registry, &pending, &|_| Some("Fixture".into())).unwrap(),
            1
        );
        assert_eq!(
            submit_missing_epic(&registry, &pending, &|_| None).unwrap(),
            0
        );
        let job = registry.list().remove(0);
        assert_eq!(
            (job.kind, job.store.as_str(), job.game_id.as_deref()),
            (JobKind::CloudUpload, EPIC_CLOUD_STORE, Some("epic:fixture"))
        );
        assert_eq!(job.title.as_deref(), Some("Fixture"));
        settle(&registry, &job.id, |p| *p == JobPhase::Completed).await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "a temporary failure retries"
        );
        // An account problem asks the owner once.
        let (worker, _) = epic_worker(vec![Err(anyhow::anyhow!(
            "Connect Epic Games in Accounts first"
        ))]);
        registry.register_worker(EPIC_CLOUD_STORE, JobKind::CloudUpload, worker);
        submit_missing_epic(&registry, &pending, &|_| None).unwrap();
        let id = registry
            .list()
            .into_iter()
            .find(|j| !j.phase.finished())
            .unwrap()
            .id;
        let record = settle(&registry, &id, |p| matches!(p, JobPhase::NeedsOwner { .. })).await;
        assert_eq!(
            record.phase,
            JobPhase::NeedsOwner {
                category: ErrorCategory::Account,
                fix: "Reconnect Epic in Accounts".into()
            }
        );
        let mut needs_owner = 0;
        while let Ok(event) = events.try_recv() {
            needs_owner += usize::from(matches!(event, JobEvent::NeedsOwner(ref e) if *e == id));
        }
        assert_eq!(needs_owner, 1, "one needs-you notification");
        registry.shutdown().await;
    }

    #[tokio::test]
    async fn a_launch_ends_the_epic_games_pending_upload_job() {
        let dir = tempfile::tempdir().unwrap();
        let registry = registry(dir.path());
        let upload: EpicUpload = Arc::new(|_, _| Box::pin(async { Ok(()) }));
        registry.register_worker(
            EPIC_CLOUD_STORE,
            JobKind::CloudUpload,
            Arc::new(EpicUploadWorker {
                upload,
                playing: Arc::new(|| true),
            }),
        );
        submit_missing_epic(&registry, &["fixture".into()], &|_| None).unwrap();
        let id = registry.list()[0].id.clone();
        settle(&registry, &id, |p| {
            matches!(p, JobPhase::WaitingRetry { .. })
        })
        .await;
        assert_eq!(
            cancel_for_launch(&registry, &mygs_store_epic::record_game_id("fixture")).await,
            1
        );
        assert_eq!(registry.get(&id).unwrap().phase, JobPhase::Cancelled);
        registry.shutdown().await;
    }

    #[tokio::test]
    async fn the_job_refuses_while_a_game_runs_and_a_launch_of_that_game_ends_it() {
        let dir = tempfile::tempdir().unwrap();
        let registry = registry(dir.path());
        let (worker, calls) = worker(vec![], true);
        registry.register_worker(STORE, JobKind::CloudUpload, worker);
        submit_missing(&registry, &[summary(123, 'a'), summary(456, 'b')], &|_| {
            None
        })
        .unwrap();
        let id = registry.list()[0].id.clone();
        let waiting = settle(&registry, &id, |p| {
            matches!(p, JobPhase::WaitingRetry { .. })
        })
        .await;
        assert!(waiting.status.starts_with("Waiting for the game to close"));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "no upload while a game runs"
        );
        assert_eq!(
            cancel_for_launch(&registry, &mygs_library::sha256_hex("steam:123")).await,
            1
        );
        let jobs = registry.list();
        assert_eq!(registry.get(&id).unwrap().phase, JobPhase::Cancelled);
        assert!(
            jobs.iter()
                .any(|j| j.game_id.as_deref() == Some("steam:456") && !j.phase.finished())
        );
        registry.shutdown().await;
    }
}
