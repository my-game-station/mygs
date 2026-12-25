use super::*;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

struct FakeClock {
    now: AtomicU64,
    sleeps: Mutex<Vec<u64>>,
}
impl Clock for FakeClock {
    fn now(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
    fn sleep(&self, wait: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        jobs::lock(&self.sleeps).push(wait.as_secs());
        self.now.fetch_add(wait.as_secs(), Ordering::SeqCst);
        Box::pin(tokio::task::yield_now())
    }
    fn jitter(&self) -> f64 {
        0.0
    }
}
fn clock() -> Arc<FakeClock> {
    Arc::new(FakeClock {
        now: AtomicU64::new(1000),
        sleeps: Mutex::new(vec![]),
    })
}
type Start =
    dyn Fn(&JobRecord, watch::Sender<Progress>, watch::Receiver<bool>) -> WorkFuture + Send + Sync;
struct FnWorker(Box<Start>);
impl Worker for FnWorker {
    fn start(
        &self,
        record: &JobRecord,
        progress: watch::Sender<Progress>,
        stop: watch::Receiver<bool>,
    ) -> WorkFuture {
        (self.0)(record, progress, stop)
    }
}
fn worker(
    start: impl Fn(&JobRecord, watch::Sender<Progress>, watch::Receiver<bool>) -> WorkFuture
    + Send
    + Sync
    + 'static,
) -> Arc<dyn Worker> {
    Arc::new(FnWorker(Box::new(start)))
}
fn until_stopped() -> Arc<dyn Worker> {
    worker(|_, _, mut stop| {
        Box::pin(async move {
            let _ = stop.wait_for(|s| *s).await;
            Ok(Outcome::Stopped)
        })
    })
}
fn completes() -> Arc<dyn Worker> {
    worker(|_, _, _| Box::pin(async { Ok(Outcome::Completed(serde_json::Value::Null)) }))
}
fn error(category: ErrorCategory, message: &str) -> JobError {
    JobError {
        retry_after: None,
        category,
        code: None,
        message: message.into(),
        cause: "fixture cause".into(),
        input: None,
    }
}
fn open(root: &Path, max_parallel: usize, clock: Arc<FakeClock>) -> Registry {
    Registry::open(
        root.to_path_buf(),
        Settings {
            max_parallel,
            ..Settings::default()
        },
        clock,
    )
    .unwrap()
}
fn submit(registry: &Registry, store: &str) -> JobRecord {
    registry
        .submit(
            JobKind::Download,
            store,
            Some("440".into()),
            Some("Fixture".into()),
            None,
            serde_json::json!({}),
        )
        .unwrap()
}
fn submit_automatic(registry: &Registry, store: &str, kind: JobKind) -> JobRecord {
    registry
        .submit(
            kind,
            store,
            None,
            None,
            None,
            serde_json::json!({"automatic": true}),
        )
        .unwrap()
}
fn record(registry: &Registry, id: &str) -> JobRecord {
    registry.list().into_iter().find(|r| r.id == id).unwrap()
}
async fn until(registry: &Registry, id: &str, done: impl Fn(&JobRecord) -> bool) -> JobRecord {
    for _ in 0..2500 {
        if let Some(record) = registry.list().into_iter().find(|r| r.id == id)
            && done(&record)
        {
            return record;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    panic!(
        "job {id} never reached the expected state: {:?}",
        registry.list()
    );
}
fn on_disk(root: &Path, id: &str) -> JobRecord {
    serde_json::from_slice(&std::fs::read(root.join(format!("{id}.json"))).unwrap()).unwrap()
}

#[test]
fn retry_waits_double_from_five_seconds_and_stay_within_five_minutes() {
    assert_eq!(
        (0..8).map(|n| retry_wait(n, 0.0)).collect::<Vec<_>>(),
        [5, 10, 20, 40, 80, 160, 300, 300]
    );
    assert_eq!(retry_wait(2, 0.25), 25);
    assert_eq!(retry_wait(2, -0.25), 15);
    assert_eq!(retry_wait(30, 0.25), 300);
    assert_eq!(retry_wait(0, -0.25), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_record_is_written_before_the_worker_starts() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("jobs");
    let registry = open(&root, 3, clock());
    let seen = Arc::new(Mutex::new(None));
    let (dir, saw) = (root.clone(), seen.clone());
    registry.register_worker(
        "steam",
        JobKind::Download,
        worker(move |record, _, _| {
            *jobs::lock(&saw) = Some(on_disk(&dir, &record.id).phase);
            Box::pin(async { Ok(Outcome::Completed(serde_json::json!({"installed": true}))) })
        }),
    );
    let job = submit(&registry, "steam");
    let done = until(&registry, &job.id, |r| r.phase == JobPhase::Completed).await;
    assert_eq!(*jobs::lock(&seen), Some(JobPhase::Running));
    assert_eq!(on_disk(&root, &job.id), done);
    assert_eq!(done.payload["outcome"]["installed"], true);
}

#[test]
fn a_restart_resumes_a_running_record_with_its_id_and_progress() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("jobs");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let id = runtime.block_on(async {
        let registry = open(&root, 3, clock());
        registry.register_worker(
            "steam",
            JobKind::Download,
            worker(|_, progress, _| {
                progress.send_replace(Progress {
                    done: Some(50),
                    total: Some(100),
                    ..Progress::default()
                });
                Box::pin(std::future::pending())
            }),
        );
        let job = submit(&registry, "steam");
        until(&registry, &job.id, |r| r.progress.done == Some(50)).await;
        job.id
    });
    drop(runtime);
    let crashed = on_disk(&root, &id);
    assert_eq!(crashed.phase, JobPhase::Running);
    assert_eq!(crashed.progress.done, Some(50));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let registry = open(&root, 3, clock());
        assert_eq!(record(&registry, &id).phase, JobPhase::Queued);
        let seen = Arc::new(Mutex::new(None));
        let saw = seen.clone();
        registry.register_worker(
            "steam",
            JobKind::Download,
            worker(move |record, _, _| {
                *jobs::lock(&saw) = Some(record.clone());
                Box::pin(async { Ok(Outcome::Completed(serde_json::Value::Null)) })
            }),
        );
        until(&registry, &id, |r| r.phase == JobPhase::Completed).await;
        let resumed = jobs::lock(&seen).clone().unwrap();
        assert_eq!(resumed.id, id);
        assert_eq!(resumed.progress.done, Some(50));
        assert_eq!(resumed.progress.total, Some(100));
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panicking_worker_fails_only_its_own_job() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    registry.register_worker(
        "broken",
        JobKind::Download,
        worker(|_, _, _| Box::pin(async { panic!("fixture worker panic") })),
    );
    registry.register_worker(
        "eager",
        JobKind::Download,
        worker(|_, _, _| panic!("fixture start panic")),
    );
    registry.register_worker("steam", JobKind::Download, completes());
    let broken = submit(&registry, "broken");
    let eager = submit(&registry, "eager");
    let fine = submit(&registry, "steam");
    for id in [&broken.id, &eager.id] {
        let failed = until(&registry, id, |r| r.phase == JobPhase::Failed).await;
        assert_eq!(failed.last_error, Some(ErrorCategory::Internal));
    }
    until(&registry, &fine.id, |r| r.phase == JobPhase::Completed).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_completes_only_after_the_worker_returned() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    let returned = Arc::new(AtomicUsize::new(0));
    let cleaned = Arc::new(Mutex::new(vec![]));
    let (back, clean) = (returned.clone(), cleaned.clone());
    registry.register_worker(
        "steam",
        JobKind::Download,
        worker(move |record, _, mut stop| {
            let (back, clean) = (back.clone(), clean.clone());
            let record = record.clone();
            Box::pin(async move {
                if record.phase == JobPhase::Cancelled {
                    jobs::lock(&clean).push(record.payload["keep_data"].clone());
                    return Ok(Outcome::Stopped);
                }
                let _ = stop.wait_for(|s| *s).await;
                tokio::time::sleep(Duration::from_millis(50)).await;
                back.fetch_add(1, Ordering::SeqCst);
                Ok(Outcome::Stopped)
            })
        }),
    );
    let keep = submit(&registry, "steam");
    let delete = submit(&registry, "steam");
    until(&registry, &keep.id, |r| r.phase == JobPhase::Running).await;
    until(&registry, &delete.id, |r| r.phase == JobPhase::Running).await;
    let cancelled = registry.cancel(&keep.id, true).await.unwrap();
    assert_eq!(returned.load(Ordering::SeqCst), 1);
    assert_eq!(cancelled.phase, JobPhase::Cancelled);
    assert_eq!(cancelled.payload["keep_data"], true);
    assert!(jobs::lock(&cleaned).is_empty());
    registry.cancel(&delete.id, false).await.unwrap();
    assert_eq!(returned.load(Ordering::SeqCst), 2);
    assert_eq!(*jobs::lock(&cleaned), [serde_json::json!(false)]);
    assert!(registry.cancel(&keep.id, true).await.is_err());
    // Clear with deleteData removes what a kept cancel left, and only that (the first kept
    // cancel gave way to the later row of its game).
    let kept = submit_kind(&registry, JobKind::Download, "steam", Some("steam:441"));
    until(&registry, &kept.id, |r| r.phase == JobPhase::Running).await;
    registry.cancel(&kept.id, true).await.unwrap();
    registry.delete_kept_data(None, None).await.unwrap();
    assert_eq!(
        *jobs::lock(&cleaned),
        [serde_json::json!(false), serde_json::json!(false)]
    );
}

#[test]
fn failed_and_kept_cancelled_jobs_hold_data() {
    use serde_json::json;
    let temp = tempfile::tempdir().unwrap();
    let base = submit(&open(temp.path(), 3, clock()), "steam");
    let record = |phase: JobPhase, payload: serde_json::Value| JobRecord {
        phase,
        payload,
        ..base.clone()
    };
    assert!(holds_data(&record(JobPhase::Failed, json!({}))));
    assert!(holds_data(&record(
        JobPhase::Cancelled,
        json!({"keep_data": true})
    )));
    assert!(holds_data(&record(JobPhase::Cancelled, json!({}))));
    assert!(!holds_data(&record(
        JobPhase::Cancelled,
        json!({"keep_data": false})
    )));
    assert!(!holds_data(&record(JobPhase::Completed, json!({}))));
}

#[tokio::test(flavor = "multi_thread")]
async fn clear_finished_removes_only_finished_records() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    registry.register_worker("steam", JobKind::Download, completes());
    registry.register_worker("epic", JobKind::Download, until_stopped());
    registry.register_worker(
        "bad",
        JobKind::Download,
        worker(|_, _, _| {
            Box::pin(async { Err(error(ErrorCategory::Unsupported, "Not supported")) })
        }),
    );
    let done = submit(&registry, "steam");
    let failed = submit(&registry, "bad");
    let active = submit(&registry, "epic");
    let paused = submit(&registry, "epic");
    until(&registry, &done.id, |r| r.phase == JobPhase::Completed).await;
    until(&registry, &failed.id, |r| r.phase == JobPhase::Failed).await;
    registry.pause(&paused.id).await.unwrap();
    until(&registry, &active.id, |r| r.phase == JobPhase::Running).await;
    assert_eq!(registry.clear_finished(None).unwrap(), 2);
    let left = registry
        .list()
        .into_iter()
        .map(|r| r.id)
        .collect::<Vec<_>>();
    assert_eq!(left, [active.id.clone(), paused.id.clone()]);
    assert!(!temp.path().join(format!("{}.json", done.id)).exists());
    assert!(temp.path().join(format!("{}.json", active.id)).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn reorder_changes_which_queued_job_gets_the_next_slot() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 1, clock());
    registry.register_worker("steam", JobKind::Download, until_stopped());
    let first = submit(&registry, "steam");
    let second = submit_automatic(&registry, "steam", JobKind::Download);
    let third = submit_automatic(&registry, "steam", JobKind::Download);
    until(&registry, &first.id, |r| r.phase == JobPhase::Running).await;
    assert_eq!(record(&registry, &second.id).phase, JobPhase::Queued);
    registry
        .reorder(&third.id, Some(second.id.as_str()))
        .unwrap();
    assert!(record(&registry, &third.id).order < record(&registry, &second.id).order);
    registry.pause(&first.id).await.unwrap();
    until(&registry, &third.id, |r| r.phase == JobPhase::Running).await;
    assert_eq!(record(&registry, &second.id).phase, JobPhase::Queued);
    registry.reorder(&third.id, None).unwrap();
    assert!(record(&registry, &third.id).order > record(&registry, &second.id).order);
}

#[tokio::test]
async fn owner_download_yields_oldest_to_queued_step_then_resumes_its_checkpoint_first() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    let checkpoint = Arc::new(Notify::new());
    let (stopped, mut stops) = tokio::sync::mpsc::unbounded_channel();
    let (started, mut starts) = tokio::sync::mpsc::unbounded_channel();
    let gate = checkpoint.clone();
    registry.register_worker(
        "steam",
        JobKind::Download,
        worker(move |record, progress, mut stop| {
            let id = record.id.clone();
            let resumed = record.progress.done;
            started.send((id.clone(), resumed)).unwrap();
            let (stopped, gate) = (stopped.clone(), gate.clone());
            Box::pin(async move {
                let _ = stop.wait_for(|s| *s).await;
                if resumed.is_none() {
                    progress.send_replace(Progress {
                        done: Some(50),
                        total: Some(100),
                        ..Progress::default()
                    });
                    let _ = stopped.send(id);
                    gate.notified().await;
                }
                Ok(Outcome::Stopped)
            })
        }),
    );
    registry.register_worker("epic", JobKind::Download, until_stopped());
    registry.register_worker("epic", JobKind::Update, until_stopped());
    let oldest = submit(&registry, "steam");
    assert_eq!(starts.recv().await.unwrap(), (oldest.id.clone(), None));
    let second = submit(&registry, "epic");
    let third = submit(&registry, "epic");
    let queued = submit_automatic(&registry, "epic", JobKind::Update);
    registry.reorder(&queued.id, Some(&oldest.id)).unwrap();
    let newest = submit(&registry, "epic");

    let stopped = tokio::time::timeout(Duration::from_secs(5), stops.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stopped, oldest.id);
    until(&registry, &oldest.id, |r| r.progress.done == Some(50)).await;
    assert_eq!(record(&registry, &newest.id).phase, JobPhase::Queued);
    checkpoint.notify_one();
    until(&registry, &newest.id, |r| r.phase == JobPhase::Running).await;
    let paused = on_disk(temp.path(), &oldest.id);
    assert_eq!(paused.phase, JobPhase::Queued);
    assert_eq!(paused.step.as_deref(), Some(steps::QUEUED));
    assert_eq!(paused.status, CAPACITY_WAIT);
    assert_eq!(paused.progress.done, Some(50));
    assert_eq!(paused.payload["keep_data"], true);
    assert_eq!(record(&registry, &third.id).phase, JobPhase::Running);

    registry.cancel(&second.id, true).await.unwrap();
    let resumed = tokio::time::timeout(Duration::from_secs(5), starts.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resumed, (oldest.id, Some(50)));
    assert_eq!(record(&registry, &queued.id).phase, JobPhase::Queued);

    registry.pause(&third.id).await.unwrap();
    until(&registry, &queued.id, |r| r.phase == JobPhase::Running).await;
    registry.cancel(&newest.id, true).await.unwrap();
    assert_eq!(record(&registry, &third.id).phase, JobPhase::PausedByUser);
    registry.shutdown().await;
}

#[tokio::test]
async fn an_automatic_update_at_capacity_leaves_all_three_downloads_running() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    registry.register_worker("steam", JobKind::Download, until_stopped());
    registry.register_worker("epic", JobKind::Download, until_stopped());
    registry.register_worker("epic", JobKind::Update, until_stopped());
    let running = [
        submit(&registry, "steam"),
        submit(&registry, "steam"),
        submit(&registry, "epic"),
    ];
    let queued = submit_automatic(&registry, "epic", JobKind::Update);

    {
        let state = jobs::lock(&registry.0.state);
        for job in &running {
            assert_eq!(state.records[&job.id].phase, JobPhase::Running);
            assert!(!*state.runs[&job.id].stop.borrow());
        }
        assert_eq!(state.records[&queued.id].phase, JobPhase::Queued);
    }

    registry.cancel(&running[1].id, true).await.unwrap();
    until(&registry, &queued.id, |r| r.phase == JobPhase::Running).await;
    assert_eq!(record(&registry, &running[0].id).phase, JobPhase::Running);
    registry.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn finished_records_are_capped() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 32, clock());
    registry.register_worker("steam", JobKind::Download, completes());
    // Distinct games: finished rows of one game collapse to the latest.
    let jobs = (0..205)
        .map(|n| {
            submit_kind(
                &registry,
                JobKind::Download,
                "steam",
                Some(&format!("steam:{n}")),
            )
        })
        .collect::<Vec<_>>();
    until(&registry, &jobs[204].id, |r| r.phase.finished()).await;
    for _ in 0..2500 {
        if registry.list().iter().all(|r| r.phase.finished()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(registry.list().len(), FINISHED_LIMIT);
    let files = std::fs::read_dir(temp.path())
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "json")
        })
        .count();
    assert_eq!(files, FINISHED_LIMIT);
}

#[tokio::test(flavor = "multi_thread")]
async fn three_temporary_failures_then_success_wait_and_explain() {
    let temp = tempfile::tempdir().unwrap();
    let time = clock();
    let registry = open(temp.path(), 3, time.clone());
    let mut events = registry.subscribe();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    registry.register_worker(
        "steam",
        JobKind::Download,
        worker(move |_, _, _| {
            let attempt = count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if attempt < 3 {
                    Err(error(ErrorCategory::Temporary, "Network error"))
                } else {
                    Ok(Outcome::Completed(serde_json::Value::Null))
                }
            })
        }),
    );
    let job = submit(&registry, "steam");
    let done = until(&registry, &job.id, |r| r.phase == JobPhase::Completed).await;
    assert_eq!(*jobs::lock(&time.sleeps), [5, 10, 20]);
    assert_eq!(done.last_error, Some(ErrorCategory::Temporary));
    let mut reasons = vec![];
    let mut completed = 0;
    while let Ok(event) = events.try_recv() {
        match event {
            JobEvent::Changed(JobRecord {
                phase: JobPhase::WaitingRetry { reason, .. },
                status,
                ..
            }) => {
                assert_eq!(status, reason);
                reasons.push(reason);
            }
            JobEvent::Completed(id) => {
                assert_eq!(id, job.id);
                completed += 1;
            }
            _ => {}
        }
    }
    assert_eq!(
        reasons,
        [
            "Network error, retrying in 5 s",
            "Network error, retrying in 10 s",
            "Network error, retrying in 20 s"
        ]
    );
    assert_eq!(completed, 1);
    assert!(
        !std::fs::read_to_string(temp.path().join(format!("{}.json", job.id)))
            .unwrap()
            .contains("fixture cause")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rate_limit_waits_five_minutes() {
    let temp = tempfile::tempdir().unwrap();
    let time = clock();
    let registry = open(temp.path(), 3, time.clone());
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    registry.register_worker(
        "steam",
        JobKind::Download,
        worker(move |_, _, _| {
            let attempt = count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                match attempt {
                    0 => Err(error(ErrorCategory::Temporary, "Rate limited by Steam")),
                    1 => Err(JobError {
                        cause: "HTTP 429 rate_limited".into(),
                        ..error(ErrorCategory::Temporary, "Server busy")
                    }),
                    _ => Ok(Outcome::Completed(serde_json::Value::Null)),
                }
            })
        }),
    );
    let job = submit(&registry, "steam");
    until(&registry, &job.id, |r| r.phase == JobPhase::Completed).await;
    assert_eq!(*jobs::lock(&time.sleeps), [300, 300]);
}

#[test]
fn a_store_retry_after_replaces_the_backoff() {
    let mut cooldown = error(ErrorCategory::Temporary, "Steam is busy");
    assert_eq!(retry_delay(&cooldown, 0, 0.0), 5);
    cooldown.retry_after = Some(95);
    assert_eq!(retry_delay(&cooldown, 0, 0.0), 95);
    assert_eq!(retry_delay(&cooldown, 6, 0.25), 95);
    cooldown.retry_after = Some(0);
    assert_eq!(retry_delay(&cooldown, 0, 0.0), 1);
    cooldown.retry_after = Some(u32::MAX);
    assert_eq!(retry_delay(&cooldown, 0, 0.0), RETRY_AFTER_LIMIT);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_steam_cooldown_waits_it_out_as_waiting_for_steam() {
    let temp = tempfile::tempdir().unwrap();
    let time = clock();
    let registry = open(temp.path(), 3, time.clone());
    let mut events = registry.subscribe();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let failing = |code: &str, retry_after| JobError {
        code: Some(code.into()),
        retry_after,
        ..error(ErrorCategory::Temporary, "Steam is reconnecting")
    };
    let (cooldown, reconnecting) = (
        failing(codes::RATE_LIMITED, Some(120)),
        failing(codes::RECONNECTING, None),
    );
    for store in ["steam", "epic"] {
        let (cooldown, reconnecting, count) =
            (cooldown.clone(), reconnecting.clone(), count.clone());
        registry.register_worker(
            store,
            JobKind::Download,
            worker(move |_, _, _| {
                let result = match count.fetch_add(1, Ordering::SeqCst) % 3 {
                    0 => Err(cooldown.clone()),
                    1 => Err(reconnecting.clone()),
                    _ => Ok(Outcome::Completed(serde_json::Value::Null)),
                };
                Box::pin(async move { result })
            }),
        );
    }
    let mut waiting = |id: &str| {
        let mut steps = vec![];
        while let Ok(event) = events.try_recv() {
            if let JobEvent::Changed(record) = event
                && record.id == id
                && matches!(record.phase, JobPhase::WaitingRetry { .. })
            {
                steps.push(record.step);
            }
        }
        steps
    };
    let steam = submit(&registry, "steam");
    until(&registry, &steam.id, |r| r.phase == JobPhase::Completed).await;
    // The cooldown is waited out once; the reconnect backs off as before.
    assert_eq!(*jobs::lock(&time.sleeps), [120, 10]);
    assert_eq!(
        waiting(&steam.id),
        vec![Some(steps::WAITING_FOR_STEAM.to_owned()); 2]
    );
    assert_eq!(record(&registry, &steam.id).step, None);
    // Another store's wait never says Steam.
    let epic = submit(&registry, "epic");
    until(&registry, &epic.id, |r| r.phase == JobPhase::Completed).await;
    assert_eq!(
        waiting(&epic.id),
        vec![Some(steps::PREPARING.to_owned()); 2]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reported_step_shows_until_bytes_move() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 1, clock());
    let (ready_tx, mut ready) = tokio::sync::mpsc::unbounded_channel::<watch::Sender<Progress>>();
    let ready_tx = Arc::new(Mutex::new(Some(ready_tx)));
    registry.register_worker(
        "steam",
        JobKind::Download,
        worker(move |_, progress, mut stop| {
            if let Some(ready) = jobs::lock(&ready_tx).take() {
                let _ = ready.send(progress);
            }
            Box::pin(async move {
                let _ = stop.wait_for(|s| *s).await;
                Ok(Outcome::Stopped)
            })
        }),
    );
    let first = submit(&registry, "steam");
    // Automatic, so it queues behind the running job instead of taking its slot.
    let second = submit_automatic(&registry, "steam", JobKind::Download);
    assert_eq!(first.step.as_deref(), Some(steps::QUEUED));
    let running = until(&registry, &first.id, |r| r.phase == JobPhase::Running).await;
    assert_eq!(running.step, None);
    // Behind the running job, the second one says Queued.
    assert_eq!(
        record(&registry, &second.id).step.as_deref(),
        Some(steps::QUEUED)
    );
    let progress = ready.recv().await.unwrap();
    let step = |text: &str| Progress {
        step: Some(text.into()),
        ..Progress::default()
    };
    progress.send_replace(step(steps::SIGNING_IN_TO_STEAM));
    until(&registry, &first.id, |r| {
        r.step.as_deref() == Some(steps::SIGNING_IN_TO_STEAM)
    })
    .await;
    // Text outside the fixed set never reaches the record; the last step stays.
    progress.send_replace(step("Retrying in 30 s (error 84)"));
    progress.send_replace(step(steps::STARTING_DOWNLOAD));
    let starting = until(&registry, &first.id, |r| {
        r.step.as_deref() == Some(steps::STARTING_DOWNLOAD)
    })
    .await;
    assert_eq!(
        starting.progress.step.as_deref(),
        Some(steps::STARTING_DOWNLOAD)
    );
    // A zero report is not bytes moving: the step stays.
    progress.send_replace(Progress {
        done: Some(0),
        fraction: Some(0.0),
        ..Progress::default()
    });
    let zero = until(&registry, &first.id, |r| r.progress.done == Some(0)).await;
    assert_eq!(zero.step.as_deref(), Some(steps::STARTING_DOWNLOAD));
    // Bytes move: the step is cleared, even when the report still names one.
    progress.send_replace(Progress {
        done: Some(10),
        total: Some(100),
        ..step(steps::STARTING_DOWNLOAD)
    });
    let moving = until(&registry, &first.id, |r| r.progress.done == Some(10)).await;
    assert_eq!((moving.step, moving.progress.step), (None, None));
    // A finished job carries no step.
    assert_eq!(registry.cancel(&second.id, true).await.unwrap().step, None);
    registry.cancel(&first.id, true).await.unwrap();
}

/// A running download that reports what the returned sender gets, until it is stopped.
async fn reporting(registry: &Registry) -> (String, watch::Sender<Progress>) {
    let (ready_tx, mut ready) = tokio::sync::mpsc::unbounded_channel();
    registry.register_worker(
        "steam",
        JobKind::Download,
        worker(move |_, progress, mut stop| {
            let _ = ready_tx.send(progress);
            Box::pin(async move {
                let _ = stop.wait_for(|s| *s).await;
                Ok(Outcome::Stopped)
            })
        }),
    );
    let job = submit(registry, "steam");
    (job.id, ready.recv().await.unwrap())
}
fn bytes(done: u64) -> Progress {
    Progress {
        done: Some(done),
        total: Some(100),
        ..Progress::default()
    }
}

#[tokio::test(start_paused = true)]
async fn byte_progress_shows_at_once_and_is_written_at_most_every_two_seconds() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 1, clock());
    let (id, progress) = reporting(&registry).await;
    let before = registry.0.writes.load(Ordering::SeqCst);
    for done in 1..=40 {
        progress.send_replace(bytes(done));
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(record(&registry, &id).progress.done, Some(done));
    }
    let writes = registry.0.writes.load(Ordering::SeqCst) - before;
    assert!((1..=6).contains(&writes), "{writes} writes in 10 s");
    assert!(on_disk(temp.path(), &id).progress.done < Some(40));
    registry.pause(&id).await.unwrap();
    let paused = on_disk(temp.path(), &id);
    assert_eq!(paused.phase, JobPhase::PausedByUser);
    assert_eq!(paused.progress, bytes(40));
}

#[tokio::test(start_paused = true)]
async fn the_last_byte_progress_is_written_when_reports_stop_and_at_shutdown() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 1, clock());
    let (id, progress) = reporting(&registry).await;
    let saved = || on_disk(temp.path(), &id).progress.done;
    for done in [1, 2] {
        progress.send_replace(bytes(done));
        until(&registry, &id, |r| r.progress.done == Some(done)).await;
        assert_eq!(saved(), Some(1), "the first report is written at once");
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(saved(), Some(2));
    progress.send_replace(bytes(3));
    until(&registry, &id, |r| r.progress.done == Some(3)).await;
    assert_eq!(saved(), Some(2));
    registry.shutdown().await;
    assert_eq!(saved(), Some(3));
    assert_eq!(on_disk(temp.path(), &id).phase, JobPhase::Running);
}

#[tokio::test]
async fn jobs_are_read_while_a_progress_write_waits_for_the_disk() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 1, clock());
    let (id, progress) = reporting(&registry).await;
    for done in [1, 2] {
        progress.send_replace(bytes(done));
        until(&registry, &id, |r| r.progress.done == Some(done)).await;
    }
    let file = registry.0.file(&id);
    let disk = file.stall();
    let save = || {
        let mut state = jobs::lock(&registry.0.state);
        registry.0.save_progress_apart(&mut state, &id);
        (state.runs[&id].saving, state.runs[&id].unsaved)
    };
    assert_eq!(save(), (true, false));
    // Nobody waits for it, and a second write does not queue up behind it.
    assert_eq!(registry.list()[0].progress, bytes(2));
    assert!(!registry.blocks_launch("game"));
    assert_eq!(save(), (true, true));
    assert_eq!(on_disk(temp.path(), &id).progress, bytes(1));
    drop(disk);
    // The end of the run writes the rest before it is over.
    registry.shutdown().await;
    assert_eq!(on_disk(temp.path(), &id).progress, bytes(2));
}

/// A download that made room keeps its place in the queue across a restart, also when its run
/// ends while its progress is being written.
#[tokio::test(flavor = "multi_thread")]
async fn a_download_stopped_during_a_progress_write_keeps_its_place() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 1, clock());
    let (id, progress) = reporting(&registry).await;
    for done in [1, 2] {
        progress.send_replace(bytes(done));
        until(&registry, &id, |r| r.progress.done == Some(done)).await;
    }
    let file = registry.0.file(&id);
    let mut done = {
        let disk = file.stall();
        let before = file.turns();
        let done = {
            let mut state = jobs::lock(&registry.0.state);
            registry.0.save_progress_apart(&mut state, &id);
            // Nothing starts again after it.
            state.closing = true;
            let run = state.runs.get_mut(&id).unwrap();
            run.capacity_pause = Some(7);
            run.stop.send_replace(true);
            run.done.clone()
        };
        // The progress write took one turn; the run's end takes the next and waits for the disk.
        let limit = std::time::Instant::now() + Duration::from_secs(30);
        while file.turns() < before + 2 {
            assert!(std::time::Instant::now() < limit);
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(disk);
        done
    };
    done.wait_for(|done| *done).await.unwrap();
    let kept = std::fs::read(temp.path().join(format!("{id}.json"))).unwrap();
    let kept: serde_json::Value = serde_json::from_slice(&kept).unwrap();
    assert_eq!(kept["capacity_pause_order"], 7);
    assert_eq!(on_disk(temp.path(), &id).phase, JobPhase::Queued);
    assert_eq!(on_disk(temp.path(), &id).progress, bytes(2));
}

#[tokio::test(start_paused = true)]
async fn a_new_step_total_or_phase_is_written_and_sent_at_once() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 1, clock());
    let (id, progress) = reporting(&registry).await;
    for done in [1, 2] {
        progress.send_replace(bytes(done));
        until(&registry, &id, |r| r.progress.done == Some(done)).await;
    }
    let mut events = registry.subscribe();
    let mut sent = || match events.try_recv() {
        Ok(JobEvent::Changed(record)) => record,
        other => panic!("no change was sent: {other:?}"),
    };
    progress.send_replace(Progress {
        step: Some(steps::STARTING_DOWNLOAD.into()),
        ..bytes(2)
    });
    let starting = until(&registry, &id, |r| r.step.is_some()).await;
    assert_eq!(on_disk(temp.path(), &id), starting);
    assert_eq!(sent(), starting);
    progress.send_replace(Progress {
        total: Some(200),
        ..bytes(2)
    });
    let larger = until(&registry, &id, |r| r.progress.total == Some(200)).await;
    assert_eq!(on_disk(temp.path(), &id), larger);
    assert_eq!(sent(), larger);
    registry.pause(&id).await.unwrap();
    assert_eq!(on_disk(temp.path(), &id).phase, JobPhase::PausedByUser);
    assert_eq!(sent().phase, JobPhase::PausedByUser);
}

#[test]
fn an_unknown_step_is_dropped_from_a_report() {
    let temp = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let registry = open(temp.path(), 1, clock());
        let job = submit(&registry, "steam");
        registry.0.apply_progress(
            &job.id,
            Progress {
                step: Some("/home/owner/steamapps".into()),
                ..Progress::default()
            },
        );
        let kept = record(&registry, &job.id);
        assert_eq!(kept.step.as_deref(), Some(steps::QUEUED));
        assert_eq!(kept.progress.step, None);
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn thirty_minutes_without_progress_emit_one_stall() {
    let temp = tempfile::tempdir().unwrap();
    let time = clock();
    let registry = open(temp.path(), 3, time.clone());
    let mut events = registry.subscribe();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    registry.register_worker(
        "steam",
        JobKind::Download,
        worker(move |_, _, _| {
            let attempt = count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if attempt < 40 {
                    Err(error(ErrorCategory::Temporary, "Network error"))
                } else {
                    Ok(Outcome::Completed(serde_json::Value::Null))
                }
            })
        }),
    );
    let job = submit(&registry, "steam");
    let done = until(&registry, &job.id, |r| r.phase == JobPhase::Completed).await;
    assert!(jobs::lock(&time.sleeps).iter().sum::<u64>() > 2 * STALL_SECONDS);
    assert!(done.history.len() <= HISTORY_LIMIT);
    let mut stalls = 0;
    while let Ok(event) = events.try_recv() {
        if let JobEvent::Stalled(id) = event {
            assert_eq!(id, job.id);
            stalls += 1;
        }
    }
    assert_eq!(stalls, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn account_and_storage_failures_ask_the_owner_and_stop_retrying() {
    let temp = tempfile::tempdir().unwrap();
    let time = clock();
    let registry = open(temp.path(), 3, time.clone());
    let mut events = registry.subscribe();
    let calls = Arc::new(AtomicUsize::new(0));
    for (store, category, fix) in [
        (
            "account",
            ErrorCategory::Account,
            "Reconnect Steam in Accounts",
        ),
        (
            "storage",
            ErrorCategory::Storage,
            "Free space or choose another location",
        ),
    ] {
        let count = calls.clone();
        registry.register_worker(
            store,
            JobKind::Download,
            worker(move |_, _, _| {
                count.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move { Err(error(category, fix)) })
            }),
        );
    }
    let account = submit(&registry, "account");
    let storage = submit(&registry, "storage");
    for (job, category, fix) in [
        (
            &account,
            ErrorCategory::Account,
            "Reconnect Steam in Accounts",
        ),
        (
            &storage,
            ErrorCategory::Storage,
            "Free space or choose another location",
        ),
    ] {
        let stuck = until(&registry, &job.id, |r| {
            matches!(r.phase, JobPhase::NeedsOwner { .. })
        })
        .await;
        assert_eq!(
            stuck.phase,
            JobPhase::NeedsOwner {
                category,
                fix: fix.into()
            }
        );
        assert_eq!(stuck.status, fix);
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(jobs::lock(&time.sleeps).is_empty());
    let mut owners = vec![];
    while let Ok(event) = events.try_recv() {
        if let JobEvent::NeedsOwner(id) = event {
            owners.push(id);
        }
    }
    owners.sort();
    let mut expected = vec![account.id.clone(), storage.id.clone()];
    expected.sort();
    assert_eq!(owners, expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_whose_end_cannot_be_written_still_ends() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("jobs");
    let aside = temp.path().join("aside");
    let registry = open(&root, 3, clock());
    let runs = Arc::new(AtomicUsize::new(0));
    let (jobs_dir, moved, counted) = (root.clone(), aside.clone(), runs.clone());
    registry.register_worker(
        "steam",
        JobKind::Download,
        worker(move |_, _, _| {
            let result = match counted.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    // From here no record can be written.
                    std::fs::rename(&jobs_dir, &moved).unwrap();
                    std::fs::write(&jobs_dir, b"").unwrap();
                    Err(error(ErrorCategory::Temporary, "Network failed"))
                }
                1 => Err(error(ErrorCategory::Storage, "Not enough space")),
                _ => Ok(Outcome::Completed(serde_json::json!({}))),
            };
            Box::pin(async move { result })
        }),
    );
    let job = submit(&registry, "steam");
    // The retry still ran, and its end shows.
    let ended = until(&registry, &job.id, |r| {
        matches!(r.phase, JobPhase::NeedsOwner { .. })
    })
    .await;
    assert_eq!(ended.status, "Not enough space");
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    // With room again the older record is still there, and Resume runs the job.
    std::fs::remove_file(&root).unwrap();
    std::fs::rename(&aside, &root).unwrap();
    assert_eq!(on_disk(&root, &job.id).phase, JobPhase::Running);
    registry.resume(&job.id).unwrap();
    let done = until(&registry, &job.id, |r| r.phase == JobPhase::Completed).await;
    assert_eq!(on_disk(&root, &job.id), done);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_done_work_whose_end_cannot_be_written_loses_its_older_record() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    let starts = Arc::new(AtomicUsize::new(0));
    // Both ends are larger than a record may be: the write fails, a delete works.
    let ends = |starts: Arc<AtomicUsize>| {
        worker(move |row, _, _| {
            starts.fetch_add(1, Ordering::SeqCst);
            let large = "x".repeat(EXTENSION_RECORD_LIMIT as usize);
            let result = if row.extension.as_ref().unwrap().item == "done" {
                Ok(Outcome::Completed(serde_json::json!(large)))
            } else {
                Err(error(ErrorCategory::Unsupported, &large))
            };
            Box::pin(async move { result })
        })
    };
    registry.register_worker("testemu", JobKind::Extension, ends(starts.clone()));
    let submit = |item: &str| {
        registry
            .submit_extension(
                "testemu",
                None,
                None,
                None,
                extension_item(item),
                serde_json::json!({}),
            )
            .unwrap()
    };
    let (done, failed) = (submit("done"), submit("failed"));
    until(&registry, &done.id, |r| r.phase == JobPhase::Completed).await;
    until(&registry, &failed.id, |r| r.phase == JobPhase::Failed).await;
    registry.shutdown().await;
    assert!(!temp.path().join(format!("{}.json", done.id)).exists());
    assert_eq!(on_disk(temp.path(), &failed.id).phase, JobPhase::Running);
    assert_eq!(starts.load(Ordering::SeqCst), 2);
    drop(registry);
    let reopened = open(temp.path(), 3, clock());
    reopened.register_worker("testemu", JobKind::Extension, ends(starts.clone()));
    assert!(reopened.get(&done.id).is_none());
    assert!(reopened.get(&failed.id).is_some());
    reopened.shutdown().await;
    assert_eq!(starts.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn playing_stops_transfers_and_resumes_them_after() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    let starts = Arc::new(AtomicUsize::new(0));
    let count = starts.clone();
    registry.register_worker(
        "steam",
        JobKind::Download,
        worker(move |_, _, mut stop| {
            count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                let _ = stop.wait_for(|s| *s).await;
                Ok(Outcome::Stopped)
            })
        }),
    );
    let active = submit(&registry, "steam");
    let paused = submit(&registry, "steam");
    until(&registry, &active.id, |r| r.phase == JobPhase::Running).await;
    until(&registry, &paused.id, |r| r.phase == JobPhase::Running).await;
    registry.pause(&paused.id).await.unwrap();
    registry.set_gaming(true).await;
    assert_eq!(
        record(&registry, &active.id).phase,
        JobPhase::PausedWhilePlaying
    );
    let queued = submit(&registry, "steam");
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(record(&registry, &queued.id).phase, JobPhase::Queued);
    assert_eq!(starts.load(Ordering::SeqCst), 2);
    registry.set_gaming(false).await;
    until(&registry, &active.id, |r| r.phase == JobPhase::Running).await;
    until(&registry, &queued.id, |r| r.phase == JobPhase::Running).await;
    assert_eq!(record(&registry, &paused.id).phase, JobPhase::PausedByUser);
    for _ in 0..2500 {
        if starts.load(Ordering::SeqCst) >= 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(starts.load(Ordering::SeqCst), 4);
    registry.resume(&paused.id).unwrap();
    until(&registry, &paused.id, |r| r.phase == JobPhase::Running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_job_never_changes_another_jobs_record() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    registry.register_worker("steady", JobKind::Download, until_stopped());
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    registry.register_worker(
        "flaky",
        JobKind::Download,
        worker(move |_, _, _| {
            let attempt = count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                match attempt {
                    0..3 => Err(error(ErrorCategory::Temporary, "Network error")),
                    3 => panic!("fixture worker panic"),
                    _ => unreachable!(),
                }
            })
        }),
    );
    let steady = submit(&registry, "steady");
    let before = until(&registry, &steady.id, |r| r.phase == JobPhase::Running).await;
    let flaky = submit(&registry, "flaky");
    until(&registry, &flaky.id, |r| r.phase == JobPhase::Failed).await;
    assert_eq!(record(&registry, &steady.id), before);
    assert_eq!(on_disk(temp.path(), &steady.id), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_play_stop_never_replaces_the_owners_pause() {
    // Pause and the play-time stop can both be waiting for the same worker; whichever writes
    // last must not turn the owner's pause into "paused while playing".
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    registry.register_worker("steam", JobKind::Download, until_stopped());
    let job = submit(&registry, "steam");
    until(&registry, &job.id, |r| r.phase == JobPhase::Running).await;
    registry.pause(&job.id).await.unwrap();
    registry
        .0
        .halt(&job.id, JobPhase::PausedWhilePlaying, None)
        .await
        .unwrap();
    assert_eq!(record(&registry, &job.id).phase, JobPhase::PausedByUser);
}

#[tokio::test(flavor = "multi_thread")]
async fn clear_one_removes_a_finished_record_and_refuses_an_active_one() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    registry.register_worker("steam", JobKind::Download, completes());
    registry.register_worker("epic", JobKind::Download, until_stopped());
    let done = submit(&registry, "steam");
    let other = submit_kind(&registry, JobKind::Download, "steam", Some("570"));
    let active = submit(&registry, "epic");
    until(&registry, &done.id, |r| r.phase == JobPhase::Completed).await;
    until(&registry, &other.id, |r| r.phase == JobPhase::Completed).await;
    until(&registry, &active.id, |r| r.phase == JobPhase::Running).await;
    registry.clear_one(&done.id).unwrap();
    assert!(!temp.path().join(format!("{}.json", done.id)).exists());
    assert!(registry.clear_one(&active.id).is_err());
    assert!(registry.clear_one(&done.id).is_err());
    let left = registry
        .list()
        .into_iter()
        .map(|r| r.id)
        .collect::<Vec<_>>();
    assert_eq!(left, [other.id.clone(), active.id.clone()]);
}

fn submit_kind(registry: &Registry, kind: JobKind, store: &str, game: Option<&str>) -> JobRecord {
    registry
        .submit(
            kind,
            store,
            game.map(Into::into),
            Some("Fixture".into()),
            None,
            serde_json::json!({}),
        )
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newer_finished_job_replaces_older_finished_ones_of_the_same_game_and_kind() {
    let temp = tempfile::tempdir().unwrap();
    let time = clock();
    let registry = open(temp.path(), 3, time.clone());
    registry.register_worker("epic", JobKind::Download, until_stopped());
    registry.register_worker("epic", JobKind::Verify, completes());
    registry.register_worker("steam", JobKind::Download, completes());
    let cancelled = submit_kind(&registry, JobKind::Download, "epic", Some("epic:tr"));
    until(&registry, &cancelled.id, |r| r.phase == JobPhase::Running).await;
    registry.cancel(&cancelled.id, true).await.unwrap();
    // Another game, another kind and another store keep their own finished rows.
    let verify = submit_kind(&registry, JobKind::Verify, "epic", Some("epic:tr"));
    until(&registry, &verify.id, |r| r.phase == JobPhase::Completed).await;
    let steam = submit_kind(&registry, JobKind::Download, "steam", Some("steam:440"));
    until(&registry, &steam.id, |r| r.phase == JobPhase::Completed).await;
    time.now.fetch_add(10, Ordering::SeqCst);
    registry.register_worker("epic", JobKind::Download, completes());
    let done = submit_kind(&registry, JobKind::Download, "epic", Some("epic:tr"));
    until(&registry, &done.id, |r| r.phase == JobPhase::Completed).await;
    let mut left = registry
        .list()
        .into_iter()
        .map(|r| r.id)
        .collect::<Vec<_>>();
    left.sort();
    let mut expected = vec![verify.id, steam.id, done.id];
    expected.sort();
    assert_eq!(left, expected);
    assert!(!temp.path().join(format!("{}.json", cancelled.id)).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_job_replaces_the_finished_row_of_its_game_and_kind() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    registry.register_worker("steam", JobKind::Download, completes());
    registry.register_worker("steam", JobKind::Verify, completes());
    let done = submit_kind(&registry, JobKind::Download, "steam", Some("steam:440"));
    until(&registry, &done.id, |r| r.phase == JobPhase::Completed).await;
    let verify = submit_kind(&registry, JobKind::Verify, "steam", Some("steam:440"));
    until(&registry, &verify.id, |r| r.phase == JobPhase::Completed).await;
    registry.register_worker("steam", JobKind::Download, until_stopped());
    let running = submit_kind(&registry, JobKind::Download, "steam", Some("steam:440"));
    // One row per game and kind: the new download; another kind keeps its row.
    let mut left = registry
        .list()
        .into_iter()
        .map(|r| r.id)
        .collect::<Vec<_>>();
    left.sort();
    let mut expected = vec![verify.id, running.id];
    expected.sort();
    assert_eq!(left, expected);
    assert!(!temp.path().join(format!("{}.json", done.id)).exists());
}

#[test]
fn finished_records_without_a_game_are_kept_and_duplicates_on_disk_collapse_on_open() {
    let temp = tempfile::tempdir().unwrap();
    let record = |id: &str, game: Option<&str>, title: Option<&str>, updated: u64| JobRecord {
        id: id.into(),
        kind: JobKind::Download,
        store: "epic".into(),
        game_id: game.map(Into::into),
        title: title.map(Into::into),
        cover: None,
        created: updated,
        updated,
        order: updated,
        phase: JobPhase::Completed,
        status: "Completed".into(),
        progress: Progress::default(),
        last_error: None,
        last_error_code: None,
        last_error_input: None,
        history: vec![],
        payload: serde_json::json!({}),
        stage: None,
        extension: None,
        step: None,
    };
    for r in [
        record("old", Some("epic:tr"), Some("Tomb Raider"), 1),
        record("new", Some("epic:tr"), Some("Tomb Raider"), 2),
        record("anon-a", None, None, 3),
        record("anon-b", None, None, 4),
        record("titled-a", None, Some("Tool"), 5),
        record("titled-b", None, Some("Tool"), 6),
    ] {
        jobs::persist(&temp.path().join(format!("{}.json", r.id)), &r).unwrap();
    }
    let registry = open(temp.path(), 3, clock());
    let mut left = registry
        .list()
        .into_iter()
        .map(|r| r.id)
        .collect::<Vec<_>>();
    left.sort();
    assert_eq!(left, ["anon-a", "anon-b", "new", "titled-b"]);
    assert!(!temp.path().join("old.json").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn clear_finished_of_some_kinds_keeps_the_others() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    registry.register_worker("steam", JobKind::Download, completes());
    registry.register_worker("steam", JobKind::CloudUpload, completes());
    let download = submit_kind(&registry, JobKind::Download, "steam", Some("steam:440"));
    let upload = submit_kind(&registry, JobKind::CloudUpload, "steam", Some("steam:440"));
    until(&registry, &download.id, |r| r.phase.finished()).await;
    until(&registry, &upload.id, |r| r.phase.finished()).await;
    assert_eq!(
        registry
            .clear_finished(Some(&[JobKind::Download, JobKind::Update]))
            .unwrap(),
        1
    );
    assert_eq!(
        registry
            .list()
            .into_iter()
            .map(|r| r.id)
            .collect::<Vec<_>>(),
        [upload.id]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn work_that_finished_stays_completed_when_the_stop_comes_too_late() {
    for kind in [
        JobKind::ExtensionInstall,
        JobKind::Download,
        JobKind::Uninstall,
    ] {
        let temp = tempfile::tempdir().unwrap();
        let registry = open(&temp.path().join("jobs"), 3, clock());
        let gate = Arc::new(tokio::sync::Notify::new());
        let started = Arc::new(tokio::sync::Notify::new());
        let (wait, begun) = (gate.clone(), started.clone());
        registry.register_worker(
            "extensions",
            kind,
            worker(move |_, _, _| {
                let (wait, begun) = (wait.clone(), begun.clone());
                // Ignores the stop: the swap already happened.
                Box::pin(async move {
                    begun.notify_one();
                    wait.notified().await;
                    Ok(Outcome::Completed(serde_json::json!({"version": "1.1.0"})))
                })
            }),
        );
        let job = registry
            .submit(
                kind,
                "extensions",
                None,
                Some("Test 1.1.0".into()),
                None,
                serde_json::json!({}),
            )
            .unwrap();
        let mut events = registry.0.events.subscribe();
        started.notified().await;
        let cancel = {
            let id = job.id.clone();
            let registry = Registry(registry.0.clone());
            tokio::spawn(async move { registry.cancel(&id, true).await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        gate.notify_one();
        let after = cancel.await.unwrap().unwrap();
        assert_eq!(after.phase, JobPhase::Completed, "{kind:?}");
        assert_eq!(record(&registry, &job.id).phase, JobPhase::Completed);
        let mut completed = false;
        while let Ok(event) = events.try_recv() {
            completed |= matches!(event, JobEvent::Completed(id) if id == job.id);
        }
        assert!(completed, "{kind:?} reports its completion");
    }
}

#[test]
fn a_known_store_cannot_queue_a_job_without_a_worker() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 1, clock());
    registry.register_worker("fixture", JobKind::Download, completes());
    let error = registry
        .submit(
            JobKind::Verify,
            "fixture",
            None,
            None,
            None,
            serde_json::json!({}),
        )
        .unwrap_err();
    let error = error.downcast_ref::<StoreError>().unwrap();
    assert_eq!(error.category, ErrorCategory::Unsupported);
    assert_eq!(error.code, codes::UNSUPPORTED);
    assert!(registry.list().is_empty());
}

#[tokio::test]
async fn a_restored_job_waits_for_its_store_to_attach() {
    let temp = tempfile::tempdir().unwrap();
    let id = {
        let registry = open(temp.path(), 1, clock());
        submit(&registry, "extension-fixture").id
    };
    let registry = open(temp.path(), 1, clock());
    registry.register_worker("other", JobKind::Download, completes());
    assert!(registry.restored(&id));
    assert_eq!(record(&registry, &id).phase, JobPhase::Queued);

    registry.register_worker("extension-fixture", JobKind::Download, completes());
    assert_eq!(
        until(&registry, &id, |r| r.phase.finished()).await.phase,
        JobPhase::Completed
    );
}

#[test]
fn only_unfinished_records_read_at_open_are_restored() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("jobs");
    let (running, done) = {
        let registry = open(&root, 3, clock());
        let running = submit(&registry, "steam");
        let done = submit(&registry, "steam");
        let mut state = jobs::lock(&registry.0.state);
        registry
            .0
            .update(&mut state, &done.id, |r| set_phase(r, JobPhase::Completed))
            .unwrap();
        (running.id, done.id)
    };
    let registry = open(&root, 3, clock());
    assert!(registry.restored(&running));
    assert!(!registry.restored(&done));
    let fresh = submit(&registry, "other");
    assert!(!registry.restored(&fresh.id));
}

/// A yes counts for the file the waiting job asked about, in the one run it starts. A restart
/// ends that run, and the yes with it.
#[test]
fn a_yes_lasts_for_the_run_it_starts() {
    let temp = tempfile::tempdir().unwrap();
    let kind = JobKind::ExtensionInstall;
    let asked = serde_json::json!({"file": "aa", "tag": "1"});
    let wait = |registry: &Registry, id: &str| {
        let mut state = jobs::lock(&registry.0.state);
        let set = |r: &mut JobRecord| set_phase(r, JobPhase::Running);
        registry.0.update(&mut state, id, set).unwrap();
        drop(state);
        let question = serde_json::json!({"asked": asked, "changes": {}});
        registry.ask(id, question).unwrap();
        let mut state = jobs::lock(&registry.0.state);
        let set = |r: &mut JobRecord| {
            let fix = String::new();
            let category = ErrorCategory::Integrity;
            set_phase(r, JobPhase::NeedsOwner { category, fix });
        };
        registry.0.update(&mut state, id, set).unwrap();
    };
    let registry = open(temp.path(), 1, clock());
    let payload = serde_json::json!({"url": "u"});
    let submitted = registry.submit(kind, "extensions", None, Some("A".into()), None, payload);
    let id = submitted.unwrap().id;
    assert!(registry.resume_with(&id, Some("aa")).is_err());
    wait(&registry, &id);
    drop(registry);

    let registry = open(temp.path(), 1, clock());
    let kept = record(&registry, &id).payload;
    assert_eq!(kept[QUESTION]["asked"], asked);
    assert!(registry.restored(&id));
    registry.resume_with(&id, Some("bb")).unwrap();
    assert_eq!(
        record(&registry, &id).payload,
        serde_json::json!({"url": "u"})
    );
    assert!(!registry.restored(&id));
    wait(&registry, &id);
    registry.resume_with(&id, Some("aa")).unwrap();
    let accepted = record(&registry, &id).payload;
    assert_eq!(accepted, serde_json::json!({"url": "u", ACCEPTED: asked}));
    drop(registry);

    // The worker refuses a restored run, which ends the job.
    let registry = open(temp.path(), 1, clock());
    assert!(registry.restored(&id));
    let mut state = jobs::lock(&registry.0.state);
    let failed = registry
        .0
        .update(&mut state, &id, |r| set_phase(r, JobPhase::Failed))
        .unwrap();
    assert_eq!(failed.payload, serde_json::json!({"url": "u"}));
}

fn extension_item(item: &str) -> mygs_downloads::ExtensionJob {
    mygs_downloads::ExtensionJob {
        item: item.into(),
        label: "Build game files".into(),
        steps: vec!["Checking".into(), "Writing".into()],
        admission: Default::default(),
        notify: Default::default(),
        changes_software: true,
        resumable: true,
        cleanup: true,
        game: None,
    }
}

#[tokio::test]
async fn extension_deduplication_and_pruning_include_the_item() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    let submit = |game: Option<&str>, item: &str| {
        registry.submit_extension(
            "testemu",
            game.map(str::to_owned),
            Some("Test".into()),
            None,
            extension_item(item),
            serde_json::json!({"params": {"fixture": "x".repeat(1024 * 1024 - 1024)}}),
        )
    };
    let barrier = std::sync::Barrier::new(2);
    let (first, second) = std::thread::scope(|scope| {
        let race = || {
            barrier.wait();
            submit(Some("adapter-game"), "build")
        };
        let first = scope.spawn(race);
        let second = scope.spawn(race);
        (first.join().unwrap(), second.join().unwrap())
    });
    let (accepted, refused) = match (first, second) {
        (Ok(record), Err(error)) | (Err(error), Ok(record)) => (record, error),
        other => panic!(
            "expected one admission and one collision: {:?}",
            (other.0.is_ok(), other.1.is_ok())
        ),
    };
    let refused = refused
        .downcast_ref::<mygs_store_contract::StoreError>()
        .unwrap();
    assert_eq!(refused.category, ErrorCategory::Conflict);
    assert_eq!(refused.code, mygs_store_contract::codes::JOB_ACTIVE);
    let stage = accepted.stage.as_ref().unwrap();
    assert_eq!(
        (stage.index, stage.count, stage.word.as_str()),
        (0, 2, "Checking")
    );

    let other = submit(Some("adapter-game"), "verify").unwrap();
    let global = submit(None, "build").unwrap();
    registry.register_worker("testemu", JobKind::Extension, completes());
    for row in [&accepted, &other, &global] {
        until(&registry, &row.id, |r| r.phase == JobPhase::Completed).await;
    }
    let replacement = submit(Some("adapter-game"), "build").unwrap();
    until(&registry, &replacement.id, |r| {
        r.phase == JobPhase::Completed
    })
    .await;
    registry.shutdown().await;
    assert!(registry.get(&accepted.id).is_none());
    assert!(!temp.path().join(format!("{}.json", accepted.id)).exists());
    drop(registry);
    let reopened = open(temp.path(), 3, clock());
    assert_eq!(
        reopened
            .list()
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        [&other.id, &global.id, &replacement.id]
    );
    assert_eq!(
        record(&reopened, &replacement.id).payload["params"],
        replacement.payload["params"]
    );
}

#[tokio::test]
async fn unfinished_extension_records_fail_on_restart_without_starting_a_worker() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    let records = [JobPhase::Queued, JobPhase::Running, JobPhase::PausedByUser]
        .into_iter()
        .enumerate()
        .map(|(index, phase)| {
            // Write the previously persisted checkpoint, without starting a worker.
            let mut row = submit(&registry, "testemu");
            row.kind = JobKind::Extension;
            row.extension = Some(extension_item(&format!("item-{index}")));
            row.phase = phase;
            row.stage = Some(mygs_downloads::JobStage {
                index: 1,
                count: 2,
                word: "Writing".into(),
                unit: Some("files".into()),
                message: None,
            });
            row.progress.done = Some(3);
            row.progress.total = Some(5);
            row.last_error = Some(ErrorCategory::Conflict);
            row.last_error_code = Some(codes::JOB_ACTIVE.into());
            jobs::persist(&temp.path().join(format!("{}.json", row.id)), &row).unwrap();
            row
        })
        .collect::<Vec<_>>();
    drop(registry);

    let starts = Arc::new(AtomicUsize::new(0));
    let mut first_open = None;
    let time = clock();
    for _ in 0..2 {
        time.now.fetch_add(1, Ordering::SeqCst);
        let reopened = open(temp.path(), 3, time.clone());
        let count = starts.clone();
        reopened.register_worker(
            "testemu",
            JobKind::Extension,
            worker(move |_, _, _| {
                count.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(Outcome::Completed(serde_json::Value::Null)) })
            }),
        );
        for original in &records {
            let row = record(&reopened, &original.id);
            assert_eq!(row.phase, JobPhase::Failed);
            assert_eq!(row.last_error, Some(ErrorCategory::Temporary));
            assert!(row.last_error_code.is_none());
            assert_eq!(row.status, "MyGS restarted while this was running.");
            assert_eq!(row.stage, original.stage);
            assert_eq!(row.progress, original.progress);
            assert_eq!(on_disk(temp.path(), &row.id), row);
        }
        let rows = reopened.list();
        if let Some(first) = &first_open {
            assert_eq!(&rows, first);
        }
        first_open = Some(rows);
        reopened.shutdown().await;
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn extension_worker_errors_are_terminal() {
    let temp = tempfile::tempdir().unwrap();
    let time = clock();
    let registry = open(temp.path(), 3, time.clone());
    assert_eq!(registry.now(), 1000);
    for (store, category) in [
        ("retry-test", ErrorCategory::Temporary),
        ("integrity-test", ErrorCategory::Integrity),
    ] {
        let starts = Arc::new(AtomicUsize::new(0));
        let count = starts.clone();
        registry.register_worker(
            store,
            JobKind::Extension,
            worker(move |row, _, _| {
                assert_eq!(row.status, "Checking");
                count.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move { Err(error(category, "Fixture failure")) })
            }),
        );
        let row = registry
            .submit_extension(
                store,
                None,
                None,
                None,
                extension_item("build"),
                serde_json::Value::Null,
            )
            .unwrap();
        let failed = until(&registry, &row.id, |r| r.phase == JobPhase::Failed).await;
        assert_eq!(failed.last_error, Some(category));
        assert_eq!(failed.status, "Fixture failure");
        assert_eq!(starts.load(Ordering::SeqCst), 1);
    }
    assert!(jobs::lock(&time.sleeps).is_empty());
}

#[tokio::test]
async fn wrong_input_error_is_recorded_with_its_input() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    registry.register_worker(
        "testemu",
        JobKind::Extension,
        worker(|_, _, _| {
            Box::pin(async {
                Err(JobError {
                    retry_after: None,
                    category: ErrorCategory::Conflict,
                    input: Some("game".into()),
                    code: None,
                    message: "the dump belongs to another game".into(),
                    cause: "extension worker refused input game".into(),
                })
            })
        }),
    );
    let row = registry
        .submit_extension(
            "testemu",
            None,
            None,
            None,
            extension_item("build"),
            serde_json::Value::Null,
        )
        .unwrap();
    let failed = until(&registry, &row.id, |r| r.phase == JobPhase::Failed).await;
    assert_eq!(failed.last_error, Some(ErrorCategory::Conflict));
    assert_eq!(failed.last_error_input.as_deref(), Some("game"));
    let saved = on_disk(temp.path(), &failed.id);
    assert_eq!(saved.last_error_input.as_deref(), Some("game"));
    // A host from before this field set reads the record, so the category must be an old one.
    let category = serde_json::to_value(&saved).unwrap()["last_error"].clone();
    assert!(
        [
            "temporary",
            "account",
            "storage",
            "integrity",
            "unsupported",
            "conflict",
            "cancelled",
            "internal"
        ]
        .contains(&category.as_str().unwrap())
    );
    let mut old = serde_json::to_value(&saved).unwrap();
    old.as_object_mut().unwrap().remove("last_error_input");
    let loaded: JobRecord = serde_json::from_value(old).unwrap();
    assert_eq!(loaded.last_error_input, None);
}

#[tokio::test]
async fn extension_cancel_supersedes_a_pause_during_teardown() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    let tearing_down = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (started, finish) = (tearing_down.clone(), release.clone());
    registry.register_worker(
        "testemu",
        JobKind::Extension,
        worker(move |_, _, mut stop| {
            let (started, finish) = (started.clone(), finish.clone());
            Box::pin(async move {
                let _ = stop.wait_for(|s| *s).await;
                started.notify_one();
                finish.notified().await;
                Ok(Outcome::Stopped)
            })
        }),
    );
    let row = registry
        .submit_extension(
            "testemu",
            None,
            None,
            None,
            extension_item("build"),
            serde_json::json!({}),
        )
        .unwrap();

    until(&registry, &row.id, |r| r.phase == JobPhase::Running).await;
    let mut pause = std::pin::pin!(registry.pause(&row.id));
    tokio::select! {
        biased;
        result = &mut pause => panic!("pause returned during teardown: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(5), tearing_down.notified()) => result.unwrap(),
    }
    let mut cancel = std::pin::pin!(registry.cancel(&row.id, true));
    // Poll Cancel before releasing the worker so it sees the pending pause.
    tokio::select! {
        biased;
        result = &mut cancel => panic!("cancel returned during teardown: {result:?}"),
        _ = std::future::ready(()) => {}
    }
    release.notify_one();

    assert_eq!(cancel.await.unwrap().phase, JobPhase::Cancelled);
    pause.await.unwrap();
    let saved = on_disk(temp.path(), &row.id);
    assert_eq!(saved.phase, JobPhase::Cancelled);
    assert_eq!(saved.payload["keep_data"], true);
}

#[tokio::test]
async fn extension_cancel_reserves_the_key_until_cleanup_returns() {
    let temp = tempfile::tempdir().unwrap();
    let registry = Arc::new(open(temp.path(), 3, clock()));
    let cleaning = Arc::new(tokio::sync::Notify::new());
    let cleaned = Arc::new(tokio::sync::Notify::new());
    let (started, release) = (cleaning.clone(), cleaned.clone());
    registry.register_worker(
        "testemu",
        JobKind::Extension,
        worker(move |row, _, mut stop| {
            let cleanup = row.phase == JobPhase::Cancelled;
            let (started, release) = (started.clone(), release.clone());
            Box::pin(async move {
                if cleanup {
                    started.notify_one();
                    release.notified().await;
                } else {
                    let _ = stop.wait_for(|s| *s).await;
                }
                Ok(Outcome::Stopped)
            })
        }),
    );
    let submit = || {
        registry.submit_extension(
            "testemu",
            None,
            None,
            None,
            extension_item("build"),
            serde_json::json!({}),
        )
    };
    let row = submit().unwrap();
    let cancel = {
        let registry = registry.clone();
        let id = row.id.clone();
        tokio::spawn(async move { registry.cancel(&id, false).await })
    };
    tokio::time::timeout(Duration::from_secs(5), cleaning.notified())
        .await
        .unwrap();
    assert_eq!(record(&registry, &row.id).phase, JobPhase::Cancelled);
    assert!(registry.extension_active("testemu", None, "build"));
    assert!(!registry.extension_active("testemu", None, "another-item"));
    let collision = submit().unwrap_err();
    assert_eq!(
        collision
            .downcast_ref::<mygs_store_contract::StoreError>()
            .unwrap()
            .code,
        mygs_store_contract::codes::JOB_ACTIVE,
    );
    cleaned.notify_one();
    cancel.await.unwrap().unwrap();
    assert!(!registry.extension_active("testemu", None, "build"));
    assert_ne!(submit().unwrap().id, row.id);
    registry.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn extension_progress_coalesces_stage_and_counters() {
    struct ProgressClock;
    impl Clock for ProgressClock {
        fn now(&self) -> u64 {
            1000
        }
        fn sleep(&self, wait: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            Box::pin(tokio::time::sleep(wait))
        }
        fn jitter(&self) -> f64 {
            0.0
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let registry = Registry::open(
        temp.path().into(),
        Settings::default(),
        Arc::new(ProgressClock),
    )
    .unwrap();
    let finish = Arc::new(tokio::sync::Notify::new());
    let wait = finish.clone();
    registry.register_worker(
        "testemu",
        JobKind::Extension,
        worker(move |_, _, _| {
            let wait = wait.clone();
            Box::pin(async move {
                wait.notified().await;
                Ok(Outcome::Completed(serde_json::Value::Null))
            })
        }),
    );
    let mut events = registry.subscribe();
    let row = registry
        .submit_extension(
            "testemu",
            None,
            None,
            None,
            extension_item("build"),
            serde_json::json!({}),
        )
        .unwrap();
    for phase in [JobPhase::Queued, JobPhase::Running] {
        assert!(matches!(
            events.recv().await.unwrap(),
            JobEvent::Changed(r) if r.id == row.id && r.phase == phase
        ));
    }
    let report = |index, word: &str, count| {
        registry
            .report_extension_progress(
                &row.id,
                JobStage {
                    index,
                    count: 2,
                    word: word.into(),
                    unit: Some("files".into()),
                    message: None,
                },
                Progress {
                    done: Some(count),
                    total: Some(100),
                    ..Default::default()
                },
            )
            .unwrap()
    };
    report(0, "Checking", 10);
    assert!(
        matches!(events.recv().await.unwrap(), JobEvent::Changed(r) if r.progress.done == Some(10))
    );
    for count in 11..=20 {
        report(1, "Writing", count);
    }
    // Let the coalescer observe the pending burst before advancing the clock.
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_millis(999)).await;
    tokio::task::yield_now().await;
    assert!(events.try_recv().is_err());
    assert_eq!(on_disk(temp.path(), &row.id).progress.done, Some(10));
    tokio::time::advance(Duration::from_millis(1)).await;
    assert!(
        matches!(events.recv().await.unwrap(), JobEvent::Changed(r) if r.progress.done == Some(20))
    );
    let journal = on_disk(temp.path(), &row.id);
    assert_eq!(journal.stage.unwrap().index, 1);
    assert_eq!(journal.progress.done, Some(20));
    assert_eq!(journal.status, "Writing");
    report(1, "Writing", 99);
    finish.notify_one();
    assert!(
        matches!(events.recv().await.unwrap(), JobEvent::Changed(r) if r.phase == JobPhase::Completed && r.progress.done == Some(99))
    );
    registry.shutdown().await;
    drop(registry);

    let reopened = open(temp.path(), 3, clock());
    let stored = reopened.get(&row.id).unwrap();
    let stage = stored.stage.unwrap();
    assert_eq!(
        (stage.index, stage.word.as_str(), stage.unit.as_deref()),
        (1, "Writing", Some("files"))
    );
    assert_eq!(
        (stored.progress.done, stored.progress.total),
        (Some(99), Some(100))
    );
}

#[tokio::test]
async fn extension_progress_pause_keeps_the_last_frame_accepted_before_stop() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    let registry_ref = Arc::downgrade(&registry.0);
    registry.register_worker(
        "testemu",
        JobKind::Extension,
        worker(move |record, _, mut stop| {
            let registry_ref = registry_ref.clone();
            let id = record.id.clone();
            Box::pin(async move {
                stop.wait_for(|stopping| *stopping).await.unwrap();
                Registry(registry_ref.upgrade().unwrap())
                    .report_extension_progress(
                        &id,
                        JobStage {
                            index: 0,
                            count: 2,
                            word: "Checking".into(),
                            unit: None,
                            message: None,
                        },
                        Progress {
                            done: Some(99),
                            ..Progress::default()
                        },
                    )
                    .unwrap();
                Ok(Outcome::Stopped)
            })
        }),
    );
    let row = registry
        .submit_extension(
            "testemu",
            None,
            None,
            None,
            extension_item("build"),
            serde_json::json!({}),
        )
        .unwrap();
    until(&registry, &row.id, |r| r.phase == JobPhase::Running).await;
    registry
        .report_extension_progress(
            &row.id,
            JobStage {
                index: 1,
                count: 2,
                word: "Writing".into(),
                unit: Some("files".into()),
                message: None,
            },
            Progress {
                done: Some(23),
                total: Some(100),
                ..Progress::default()
            },
        )
        .unwrap();
    registry.pause(&row.id).await.unwrap();
    let journal = on_disk(temp.path(), &row.id);
    assert_eq!(journal.phase, JobPhase::PausedByUser);
    assert_eq!(journal.stage.unwrap().index, 1);
    assert_eq!(journal.progress.done, Some(23));
}

fn submit_admission(registry: &Registry, job: ExtensionJob) -> JobRecord {
    registry
        .submit_extension(
            "admission-fixture",
            Some("adapter-game".into()),
            None,
            None,
            job,
            serde_json::json!({}),
        )
        .unwrap()
}

fn watch_admission_starts(registry: &Registry) -> tokio::sync::mpsc::UnboundedReceiver<String> {
    let (started, starts) = tokio::sync::mpsc::unbounded_channel();
    registry.register_worker(
        "admission-fixture",
        JobKind::Extension,
        worker(move |row, _, mut stop| {
            started
                .send(row.extension.as_ref().unwrap().item.clone())
                .unwrap();
            Box::pin(async move {
                let _ = stop.wait_for(|stop| *stop).await;
                Ok(Outcome::Stopped)
            })
        }),
    );
    starts
}

async fn admission_started(starts: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> String {
    tokio::time::timeout(Duration::from_secs(5), starts.recv())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn extension_admission_matrix_is_independent_of_download_pause() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 1, clock());
    registry.set_settings(Settings {
        max_parallel: 1,
        pause_while_gaming: false,
        ..Settings::default()
    });
    let mut starts = watch_admission_starts(&registry);
    let make = |item, changes, runs, pauses| {
        let mut job = extension_item(item);
        job.changes_software = changes;
        job.admission.runs_while_playing = runs;
        job.admission.pauses_while_playing = pauses;
        submit_admission(&registry, job)
    };

    let pausing = make("pause", false, false, true);
    assert_eq!(admission_started(&mut starts).await, "pause");
    registry.set_gaming(true).await;
    let paused = on_disk(temp.path(), &pausing.id);
    assert_eq!(paused.phase, JobPhase::PausedWhilePlaying);
    assert_eq!(paused.payload["keep_data"], true);

    let exclusive = make("exclusive", false, false, false);
    let software = make("software", true, false, false);
    let software_runs = make("software-runs", true, true, false);
    let queued_pause = make("queued-pause", false, false, true);
    let running = make("runs", false, true, false);
    assert_eq!(admission_started(&mut starts).await, "runs");
    for job in [&exclusive, &software, &software_runs] {
        assert_eq!(on_disk(temp.path(), &job.id).phase, JobPhase::Queued);
    }
    assert_eq!(
        on_disk(temp.path(), &queued_pause.id).phase,
        JobPhase::PausedWhilePlaying
    );
    assert_eq!(on_disk(temp.path(), &running.id).phase, JobPhase::Running);

    registry.set_gaming(false).await;
    let mut resumed = HashSet::new();
    for _ in 0..5 {
        resumed.insert(admission_started(&mut starts).await);
    }
    assert_eq!(
        resumed,
        [
            "pause",
            "exclusive",
            "software",
            "software-runs",
            "queued-pause"
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    );
    registry.shutdown().await;
}

#[tokio::test]
async fn extension_play_start_skips_a_run_whose_record_was_cleared() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 1, clock());
    let mut starts = watch_admission_starts(&registry);
    let mut job = extension_item("finishing");
    job.changes_software = false;
    job.admission.pauses_while_playing = true;
    let record = submit_admission(&registry, job);
    assert_eq!(admission_started(&mut starts).await, "finishing");
    // A clear can land after the run finished its record but before the run is removed.
    jobs::lock(&registry.0.state).records.remove(&record.id);
    registry.set_gaming(true).await;
    registry.shutdown().await;
}

#[tokio::test]
async fn extension_download_slot_is_independent_of_play_policy() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 1, clock());
    let mut starts = watch_admission_starts(&registry);
    registry.set_gaming(true).await;
    let submit = |item, counted| {
        let mut job = extension_item(item);
        job.changes_software = false;
        job.admission.runs_while_playing = true;
        job.admission.counts_against_downloads = counted;
        submit_admission(&registry, job)
    };
    let first = submit("first", true);
    assert_eq!(admission_started(&mut starts).await, "first");
    let second = submit("second", true);
    assert_eq!(admission_started(&mut starts).await, "second");
    assert_eq!(on_disk(temp.path(), &first.id).phase, JobPhase::Queued);
    submit("uncounted", false);
    assert_eq!(admission_started(&mut starts).await, "uncounted");
    registry.pause(&second.id).await.unwrap();
    assert_eq!(admission_started(&mut starts).await, "first");
    registry.shutdown().await;
}

#[tokio::test]
async fn extension_launch_block_uses_served_game_id_and_unfinished_phase() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 1, clock());
    let game = "ab".repeat(32);
    let unrelated = "cd".repeat(32);
    let mut blocker = extension_item("game");
    blocker.admission.blocks_launch = true;
    blocker.game = Some(game.clone());
    let specific = submit_admission(&registry, blocker.clone());
    assert!(registry.blocks_launch(&game));
    assert!(!registry.blocks_launch(&unrelated));

    blocker.item = "extension".into();
    blocker.game = None;
    let wide = submit_admission(&registry, blocker);
    assert!(registry.blocks_launch(&unrelated));

    for phase in [JobPhase::Completed, JobPhase::Failed, JobPhase::Cancelled] {
        let mut state = jobs::lock(&registry.0.state);
        for job in [&specific, &wide] {
            registry
                .0
                .update(&mut state, &job.id, |row| set_phase(row, phase.clone()))
                .unwrap();
        }
        drop(state);
        assert!(!registry.blocks_launch(&game));
        assert!(!registry.blocks_launch(&unrelated));
    }
}

#[tokio::test(start_paused = true)]
async fn failed_partial_cleanup_keeps_the_finished_job_journal() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 1, clock());
    let cleanup_attempts = Arc::new(AtomicUsize::new(0));
    registry.register_worker(
        "fixture",
        JobKind::Download,
        worker({
            let cleanup_attempts = cleanup_attempts.clone();
            move |record, _, _| {
                let clean = record.phase == JobPhase::Cancelled;
                let succeeded = clean && cleanup_attempts.fetch_add(1, Ordering::SeqCst) > 0;
                Box::pin(async move {
                    if succeeded {
                        Ok(Outcome::Completed(serde_json::Value::Null))
                    } else {
                        Err(error(ErrorCategory::Internal, "fixture write failure"))
                    }
                })
            }
        }),
    );
    let job = submit(&registry, "fixture");
    until(&registry, &job.id, |job| job.phase == JobPhase::Failed).await;
    let first = registry.clear_with_data(Some(&job.id), None).await;
    assert_eq!(cleanup_attempts.load(Ordering::SeqCst), 1);
    assert!(
        registry.get(&job.id).is_some(),
        "cleared after failed cleanup"
    );
    assert!(first.is_err());
    assert!(holds_data(&on_disk(temp.path(), &job.id)));
    assert_eq!(
        registry.clear_with_data(Some(&job.id), None).await.unwrap(),
        1
    );
    assert!(registry.get(&job.id).is_none());
}

#[tokio::test(start_paused = true)]
async fn panicking_transfer_preparation_releases_its_slot() {
    struct PanickingWorker;

    impl Worker for PanickingWorker {
        fn prepare(&self, _: &JobRecord) -> PrepareFuture {
            Box::pin(async { panic!("fixture prepare panic") })
        }

        fn start(
            &self,
            _: &JobRecord,
            _: watch::Sender<Progress>,
            _: watch::Receiver<bool>,
        ) -> WorkFuture {
            unreachable!("a failed preparation must never start")
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 1, clock());
    registry.register_worker(
        "admission-fixture",
        JobKind::Extension,
        Arc::new(PanickingWorker),
    );
    registry.register_worker("ordinary-fixture", JobKind::Download, completes());
    let mut job = extension_item("panics-in-prepare");
    job.admission.counts_against_downloads = true;
    let failed = submit_admission(&registry, job);
    let next = submit(&registry, "ordinary-fixture");
    until(&registry, &failed.id, |job| job.phase == JobPhase::Failed).await;
    until(&registry, &next.id, |job| job.phase == JobPhase::Completed).await;
}

#[tokio::test]
async fn extension_worker_releases_a_deferred_slot_without_marking_running() {
    use std::sync::atomic::AtomicBool;
    use tokio::sync::oneshot;

    struct DeferringWorker {
        ready: AtomicBool,
        first_defer: Mutex<Option<oneshot::Receiver<()>>>,
        preparing: Notify,
        started: Notify,
        starts: AtomicUsize,
    }
    impl Worker for DeferringWorker {
        fn prepare(&self, _: &JobRecord) -> PrepareFuture {
            self.preparing.notify_one();
            let ready = self.ready.load(Ordering::SeqCst);
            let first_defer = jobs::lock(&self.first_defer).take();
            Box::pin(async move {
                if let Some(first_defer) = first_defer {
                    first_defer.await.unwrap();
                }
                if ready {
                    Prepare::Ready(Box::new(()))
                } else {
                    Prepare::Defer
                }
            })
        }
        fn start(
            &self,
            _: &JobRecord,
            _: watch::Sender<Progress>,
            mut stop: watch::Receiver<bool>,
        ) -> WorkFuture {
            self.starts.fetch_add(1, Ordering::SeqCst);
            self.started.notify_one();
            Box::pin(async move {
                let _ = stop.wait_for(|stop| *stop).await;
                Ok(Outcome::Stopped)
            })
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 1, clock());
    let (allow_defer, first_defer) = oneshot::channel();
    let worker = Arc::new(DeferringWorker {
        ready: AtomicBool::new(false),
        first_defer: Mutex::new(Some(first_defer)),
        preparing: Notify::new(),
        started: Notify::new(),
        starts: AtomicUsize::new(0),
    });
    registry.register_worker("admission-fixture", JobKind::Extension, worker.clone());
    registry.register_worker("ordinary-fixture", JobKind::Download, until_stopped());
    let mut job = extension_item("deferred");
    job.admission.counts_against_downloads = true;
    let job = submit_admission(&registry, job);
    tokio::time::timeout(Duration::from_secs(5), worker.preparing.notified())
        .await
        .unwrap();
    let ordinary = submit(&registry, "ordinary-fixture");
    assert_eq!(on_disk(temp.path(), &ordinary.id).phase, JobPhase::Queued);
    assert_eq!(on_disk(temp.path(), &job.id).phase, JobPhase::Queued);

    allow_defer.send(()).unwrap();
    until(&registry, &ordinary.id, |r| r.phase == JobPhase::Running).await;
    assert_eq!(worker.starts.load(Ordering::SeqCst), 0);
    assert_eq!(on_disk(temp.path(), &job.id).phase, JobPhase::Queued);

    worker.ready.store(true, Ordering::SeqCst);
    registry.pause(&ordinary.id).await.unwrap();
    registry.set_gaming(false).await;
    tokio::time::timeout(Duration::from_secs(5), worker.started.notified())
        .await
        .unwrap();
    assert_eq!(worker.starts.load(Ordering::SeqCst), 1);
    registry.shutdown().await;
}

/// Steam's and Epic's automatic jobs (`payload.automatic`) wait while a game
/// runs or streams, even with "Pause while gaming" off; the owner's own jobs run, and a
/// pressed Resume makes an automatic job the owner's.
#[tokio::test(flavor = "multi_thread")]
async fn steam_and_epic_automatic_jobs_wait_while_gaming() {
    let temp = tempfile::tempdir().unwrap();
    let registry = Registry::open(
        temp.path().to_path_buf(),
        Settings {
            pause_while_gaming: false,
            automatic_updates: true,
            ..Settings::default()
        },
        clock(),
    )
    .unwrap();
    for store in ["steam", "epic"] {
        registry.register_worker(store, JobKind::Update, until_stopped());
        registry.register_worker(store, JobKind::Download, until_stopped());
    }
    registry.set_gaming(true).await;
    let update = |store: &str, payload| {
        registry
            .submit(
                JobKind::Update,
                store,
                Some("g".into()),
                None,
                None,
                payload,
            )
            .unwrap()
    };
    let steam = update(
        "steam",
        serde_json::json!({"operation": "update", "appId": "440", "automatic": true}),
    );
    let epic = update(
        "epic",
        serde_json::json!({"app_name": "Fixture", "kind": "update", "automatic": true}),
    );
    let user = submit(&registry, "steam");
    until(&registry, &user.id, |r| r.phase == JobPhase::Running).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    for id in [&steam.id, &epic.id] {
        assert_ne!(record(&registry, id).phase, JobPhase::Running);
    }
    registry.resume(&epic.id).unwrap();
    until(&registry, &epic.id, |r| r.phase == JobPhase::Running).await;
    assert_ne!(record(&registry, &steam.id).phase, JobPhase::Running);
    registry.set_gaming(false).await;
    until(&registry, &steam.id, |r| r.phase == JobPhase::Running).await;
    // A game that starts stops it again.
    registry.set_gaming(true).await;
    until(&registry, &steam.id, |r| {
        r.phase == JobPhase::PausedWhilePlaying
    })
    .await;
    assert_eq!(record(&registry, &epic.id).phase, JobPhase::Running);
}

/// Plan Task 5 (Ubisoft): a job whose plan runs through a shared environment's compatibility
/// tool waits, queued, while a game holds the environment, runs once it is free, and gives the
/// environment back however it ends.
#[tokio::test]
async fn a_compat_job_waits_while_the_environment_is_leased() {
    use crate::host_library::extension_environments::{ensure, hold, proton_fixture};

    struct CompatWorker {
        root: std::path::PathBuf,
        store: mygs_runners::EnvironmentStore,
        preparing: Notify,
    }
    impl Worker for CompatWorker {
        // As `ExtensionWorker::prepare` does for a stored plan with `compat.environment`.
        fn prepare(&self, record: &JobRecord) -> PrepareFuture {
            self.preparing.notify_one();
            let held = hold(
                &self.store,
                &self.root,
                "teststore",
                ENVIRONMENT,
                &record.id,
            );
            Box::pin(async move {
                match held {
                    Ok(Some(held)) => Prepare::Ready(Box::new(held)),
                    Ok(None) => Prepare::Defer,
                    Err(e) => panic!("{e:#}"),
                }
            })
        }
        fn start(
            &self,
            record: &JobRecord,
            _: watch::Sender<Progress>,
            mut stop: watch::Receiver<bool>,
        ) -> WorkFuture {
            let (item, phase) = (
                record.extension.as_ref().unwrap().item.clone(),
                record.phase.clone(),
            );
            Box::pin(async move {
                match item.as_str() {
                    _ if phase == JobPhase::Cancelled => {
                        Ok(Outcome::Completed(serde_json::Value::Null))
                    }
                    "fail" => Err(JobError {
                        retry_after: None,
                        category: ErrorCategory::Internal,
                        code: None,
                        message: "failed".into(),
                        cause: "fixture".into(),
                        input: None,
                    }),
                    "wait" => {
                        let _ = stop.wait_for(|s| *s).await;
                        Ok(Outcome::Stopped)
                    }
                    _ => Ok(Outcome::Completed(serde_json::Value::Null)),
                }
            })
        }
    }
    const ENVIRONMENT: &str = "ext-teststore-main";

    let temp = tempfile::tempdir().unwrap();
    let (root, store, _, _) = proton_fixture(temp.path());
    ensure(&store, "teststore", "Test", &["main".to_owned()]).unwrap();
    let lease = || store.record(ENVIRONMENT).unwrap().lease;
    store
        .acquire(
            ENVIRONMENT,
            "playing",
            mygs_runners::EnvironmentOperation::Game,
        )
        .unwrap();

    let jobs = temp.path().join("jobs");
    let registry = open(&jobs, 1, clock());
    let worker = Arc::new(CompatWorker {
        root,
        store: store.clone(),
        preparing: Notify::new(),
    });
    registry.register_worker("admission-fixture", JobKind::Extension, worker.clone());
    let job = submit_admission(&registry, extension_item("setup"));
    tokio::time::timeout(Duration::from_secs(5), worker.preparing.notified())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(record(&registry, &job.id).phase, JobPhase::Queued);
    assert_eq!(lease().unwrap().operation_id, "playing");

    store.release(ENVIRONMENT, "playing").unwrap();
    until(&registry, &job.id, |r| r.phase == JobPhase::Completed).await;
    until(&registry, &job.id, |_| lease().is_none()).await;

    let failed = submit_admission(&registry, extension_item("fail"));
    until(&registry, &failed.id, |r| r.phase == JobPhase::Failed).await;
    until(&registry, &failed.id, |_| lease().is_none()).await;

    let cancelled = submit_admission(&registry, extension_item("wait"));
    until(&registry, &cancelled.id, |r| r.phase == JobPhase::Running).await;
    assert_eq!(lease().unwrap().operation_id, cancelled.id);
    registry.cancel(&cancelled.id, false).await.unwrap();
    until(&registry, &cancelled.id, |r| {
        r.phase == JobPhase::Cancelled && lease().is_none()
    })
    .await;
    registry.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_uninstall_fails_with_its_code_and_never_waits_for_the_owner() {
    let temp = tempfile::tempdir().unwrap();
    let registry = open(temp.path(), 3, clock());
    registry.register_worker(
        "steam",
        JobKind::Uninstall,
        worker(|_, _, _| {
            Box::pin(async {
                Err(JobError {
                    code: Some("not-installed".into()),
                    ..error(ErrorCategory::Storage, "Not installed")
                })
            })
        }),
    );
    let job = registry
        .submit(
            JobKind::Uninstall,
            "steam",
            Some("steam:440".into()),
            Some("Fixture".into()),
            None,
            serde_json::json!({}),
        )
        .unwrap();
    let failed = until(&registry, &job.id, |r| r.phase.finished()).await;
    assert_eq!(failed.phase, JobPhase::Failed);
    assert_eq!(failed.last_error, Some(ErrorCategory::Storage));
    assert_eq!(failed.last_error_code.as_deref(), Some("not-installed"));
}

/// It would go on by itself when the connection is back, perhaps hours later and under a running
/// game: a passing failure ends it too, and so does a restart of a host that still made it wait.
#[tokio::test(flavor = "multi_thread")]
async fn an_uninstall_never_waits_for_a_retry() {
    let temp = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let offline = worker(move |_, _, _| {
        count.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Err(JobError {
                code: Some(codes::CONNECTION_REQUIRED.into()),
                ..error(ErrorCategory::Temporary, "GOG could not be reached")
            })
        })
    });
    let ended = |record: &JobRecord| {
        assert_eq!(record.phase, JobPhase::Failed);
        assert_eq!(record.last_error, Some(ErrorCategory::Temporary));
        let code = record.last_error_code.as_deref();
        assert_eq!(code, Some(codes::CONNECTION_REQUIRED));
        assert!(!record.status.contains("retrying"), "{}", record.status);
    };
    let registry = open(temp.path(), 3, clock());
    registry.register_worker("gog", JobKind::Uninstall, offline.clone());
    let job = submit_kind(&registry, JobKind::Uninstall, "gog", Some("gog:440"));
    ended(&until(&registry, &job.id, |r| r.last_error.is_some()).await);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_uninstall_that_waited_for_a_retry_ends_as_failed_after_a_restart() {
    let temp = tempfile::tempdir().unwrap();
    let id = {
        let registry = open(temp.path(), 3, clock());
        let job = submit_kind(&registry, JobKind::Uninstall, "gog", Some("gog:440"));
        let mut state = jobs::lock(&registry.0.state);
        let update = |r: &mut JobRecord| {
            r.last_error = Some(ErrorCategory::Temporary);
            r.last_error_code = Some(codes::CONNECTION_REQUIRED.into());
            let reason = "GOG could not be reached, retrying in 5 s".into();
            set_phase(r, JobPhase::WaitingRetry { at: 1, reason });
        };
        registry.0.update(&mut state, &job.id, update).unwrap();
        job.id
    };
    let registry = open(temp.path(), 3, clock());
    registry.register_worker("gog", JobKind::Uninstall, completes());
    tokio::time::sleep(Duration::from_millis(50)).await;
    for record in [record(&registry, &id), on_disk(temp.path(), &id)] {
        assert_eq!(record.phase, JobPhase::Failed);
        assert_eq!(record.last_error, Some(ErrorCategory::Temporary));
        let code = record.last_error_code.as_deref();
        assert_eq!(code, Some(codes::CONNECTION_REQUIRED));
        assert!(!record.status.contains("retrying"), "{}", record.status);
    }
}

/// The extension went away during the uninstall. The game was downloaded again since, so the old
/// uninstall must not run when the store is back; the owner can start it again from the game.
#[tokio::test(flavor = "multi_thread")]
async fn an_uninstall_does_not_go_on_when_its_extension_is_back() {
    let temp = tempfile::tempdir().unwrap();
    let game = Some("extension-fixture:440");
    let kinds = [JobKind::Uninstall, JobKind::Verify];
    let failed = {
        let registry = open(temp.path(), 3, clock());
        for kind in kinds {
            registry.register_worker(
                "extension-fixture",
                kind,
                worker(|_, _, _| {
                    Box::pin(async {
                        Err(JobError {
                            code: Some(codes::EXTENSION_UNAVAILABLE.into()),
                            ..error(ErrorCategory::Temporary, "Not installed")
                        })
                    })
                }),
            );
        }
        registry.register_worker("extension-fixture", JobKind::Download, completes());
        let [uninstall, verify] =
            kinds.map(|kind| submit_kind(&registry, kind, "extension-fixture", game).id);
        for id in [&uninstall, &verify] {
            let ended = until(&registry, id, |r| r.phase.finished()).await;
            assert_eq!(ended.phase, JobPhase::Failed);
        }
        let again = submit_kind(&registry, JobKind::Download, "extension-fixture", game);
        until(&registry, &again.id, |r| r.phase == JobPhase::Completed).await;
        (uninstall, verify)
    };
    // As `attach_store` does.
    let registry = open(temp.path(), 3, clock());
    for kind in kinds {
        registry.register_worker("extension-fixture", kind, completes());
    }
    registry.requeue_failed("extension-fixture", codes::EXTENSION_UNAVAILABLE);
    until(&registry, &failed.1, |r| r.phase == JobPhase::Completed).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(record(&registry, &failed.0).phase, JobPhase::Failed);
    let new = submit_kind(&registry, JobKind::Uninstall, "extension-fixture", game);
    until(&registry, &new.id, |r| r.phase == JobPhase::Completed).await;
}

/// An older host could store an uninstall that waited as a retry, as queued again after its own
/// restart, or as failed without its extension. None may begin by itself; one that was really
/// running or queued goes on.
#[tokio::test(flavor = "multi_thread")]
async fn after_an_update_only_an_uninstall_that_was_running_or_queued_goes_on() {
    let waiting = JobPhase::WaitingRetry {
        at: 1,
        reason: "Not reached, retrying in 5 s".into(),
    };
    let offline = Some(codes::CONNECTION_REQUIRED);
    let gone = Some(codes::EXTENSION_UNAVAILABLE);
    for (phase, code, goes_on) in [
        (waiting, offline, false),
        (JobPhase::Queued, offline, false),
        (JobPhase::Failed, gone, false),
        (JobPhase::Queued, None, true),
        (JobPhase::Running, None, true),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let id = {
            let registry = open(temp.path(), 3, clock());
            let job = submit_kind(&registry, JobKind::Uninstall, "extension-fixture", None);
            let mut state = jobs::lock(&registry.0.state);
            let update = |r: &mut JobRecord| {
                r.last_error = code.map(|_| ErrorCategory::Temporary);
                r.last_error_code = code.map(Into::into);
                set_phase(r, phase.clone());
            };
            registry.0.update(&mut state, &job.id, update).unwrap();
            job.id
        };
        let registry = open(temp.path(), 3, clock());
        registry.register_worker("extension-fixture", JobKind::Uninstall, completes());
        registry.requeue_failed("extension-fixture", codes::EXTENSION_UNAVAILABLE);
        let ended = until(&registry, &id, |r| r.phase.finished()).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let expected = if goes_on {
            JobPhase::Completed
        } else {
            JobPhase::Failed
        };
        assert_eq!(
            record(&registry, &id).phase,
            expected,
            "{phase:?} {ended:?}"
        );
        assert_eq!(on_disk(temp.path(), &id).phase, expected, "{phase:?}");
    }
}
