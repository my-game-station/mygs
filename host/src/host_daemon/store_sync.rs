//! Owned-library sync for Steam and Epic: every 15 minutes, after each sign-in, at host
//! start and when the title-bar refresh asks. One sync per store runs at a time; a request
//! while one runs joins it instead of starting another.
use anyhow::Result;
use serde_json::Value;
use std::{
    future::Future,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::watch;

/// How often both stores sync, whatever the Automatic updates setting.
pub const EVERY: Duration = Duration::from_secs(15 * 60);
/// A sign-in seen this soon after a finished sync does not sync again (the app's own
/// post-sign-in sync already ran).
pub const FRESH: Duration = Duration::from_secs(60);

type Outcome = std::result::Result<Value, String>;
const SYNC_STOPPED: &str = "Library sync stopped. Refresh the library to retry";

#[derive(Default)]
struct Inner {
    running: Option<watch::Receiver<Option<Outcome>>>,
    finished: Option<Instant>,
    /// The last sync that ended failed.
    failed: bool,
    deferred: bool,
}

/// One store's sync: concurrent requests share one run.
#[derive(Clone, Default)]
pub struct Coalesce(Arc<Mutex<Inner>>);

struct Deferred(Arc<Mutex<Inner>>);

impl Drop for Deferred {
    fn drop(&mut self) {
        super::lock(&self.0).deferred = false;
    }
}

impl Coalesce {
    /// Run `start`'s sync, or join the one already running. The sync runs in its own task,
    /// so a caller that goes away does not cancel it for the others.
    pub async fn run<F, Fut>(&self, start: F) -> Result<Value>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<Value>> + Send + 'static,
    {
        let mut receiver = {
            let mut inner = super::lock(&self.0);
            match &inner.running {
                Some(receiver) => receiver.clone(),
                None => {
                    let (sender, receiver) = watch::channel(None);
                    inner.running = Some(receiver.clone());
                    let this = self.0.clone();
                    tokio::spawn(async move {
                        let outcome = crate::operations::jobs::supervise_async(
                            async move { start().await },
                            SYNC_STOPPED,
                        )
                        .await
                        .map_err(|error| format!("{error:#}"));
                        {
                            let mut inner = super::lock(&this);
                            inner.running = None;
                            inner.failed = outcome.is_err();
                            if outcome.is_ok() {
                                inner.finished = Some(Instant::now());
                            }
                        }
                        let _ = sender.send(Some(outcome));
                    });
                    receiver
                }
            }
        };
        let outcome = receiver
            .wait_for(Option::is_some)
            .await
            .map_err(|_| anyhow::anyhow!(SYNC_STOPPED))?
            .clone();
        outcome
            .expect("waited for an outcome")
            .map_err(anyhow::Error::msg)
    }
    /// A pending automatic request per store, even if several clients ask after sign-in.
    pub fn defer(&self, work: impl Future<Output = ()> + Send + 'static) {
        {
            let mut inner = super::lock(&self.0);
            if inner.deferred {
                return;
            }
            inner.deferred = true;
        }
        let pending = Deferred(self.0.clone());
        tokio::spawn(async move {
            let _pending = pending;
            work.await;
        });
    }

    pub fn running(&self) -> bool {
        super::lock(&self.0).running.is_some()
    }
    /// The last sync that ended failed.
    pub fn failed(&self) -> bool {
        super::lock(&self.0).failed
    }
    /// When the last successful sync finished.
    pub fn finished(&self) -> Option<Instant> {
        super::lock(&self.0).finished
    }
}

/// Whether the account loop syncs a store now. `last_started`: when this loop last asked
/// for a periodic sync of it.
pub fn due(
    connected: bool,
    was_connected: bool,
    last_started: Option<Instant>,
    last_finished: Option<Instant>,
    now: Instant,
) -> bool {
    if !connected {
        return false;
    }
    let signed_in =
        !was_connected && last_finished.is_none_or(|at| now.saturating_duration_since(at) >= FRESH);
    let periodic = last_started
        .max(last_finished)
        .is_none_or(|at| now.saturating_duration_since(at) >= EVERY);
    signed_in || periodic
}

/// A store sync's reload waits this long for another sync to end, so syncs ending close
/// together share one reload.
pub const RELOAD_QUIET: Duration = Duration::from_millis(500);
/// A reload waits at most this long for the syncs ending after the first one.
pub const RELOAD_CAP: Duration = Duration::from_secs(3);

struct Pending {
    first: tokio::time::Instant,
    last: tokio::time::Instant,
    reasons: std::collections::BTreeSet<String>,
    done: watch::Receiver<bool>,
}

/// Library reloads asked for by store syncs: requests that arrive within `quiet` of each
/// other share one reload, which starts `quiet` after the last request or `cap` after the
/// first, whichever is sooner. A request that arrives while that reload runs gets the next
/// one, since its data may be newer than what the running reload read.
#[derive(Clone)]
pub struct ReloadBatch {
    pending: Arc<Mutex<Option<Pending>>>,
    quiet: Duration,
    cap: Duration,
}

impl Default for ReloadBatch {
    fn default() -> Self {
        Self::new(RELOAD_QUIET, RELOAD_CAP)
    }
}

impl ReloadBatch {
    pub fn new(quiet: Duration, cap: Duration) -> Self {
        Self {
            pending: Default::default(),
            quiet,
            cap,
        }
    }

    /// Waits until a reload that started after this request has finished. `reload` runs
    /// only for the request that opened the batch, with the batch's reasons joined by `+`.
    pub async fn request<F, Fut>(&self, reason: &str, reload: F)
    where
        F: FnOnce(String) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let now = tokio::time::Instant::now();
        let mut done = {
            let mut pending = super::lock(&self.pending);
            match pending.as_mut() {
                Some(batch) => {
                    batch.last = now;
                    batch.reasons.insert(reason.to_owned());
                    batch.done.clone()
                }
                None => {
                    let (sender, done) = watch::channel(false);
                    *pending = Some(Pending {
                        first: now,
                        last: now,
                        reasons: [reason.to_owned()].into(),
                        done: done.clone(),
                    });
                    let (shared, quiet, cap) = (self.pending.clone(), self.quiet, self.cap);
                    tokio::spawn(async move {
                        let reasons = loop {
                            let due = {
                                let pending = super::lock(&shared);
                                let batch = pending.as_ref().expect("a batch waits");
                                (batch.last + quiet).min(batch.first + cap)
                            };
                            tokio::time::sleep_until(due).await;
                            let mut pending = super::lock(&shared);
                            let batch = pending.as_ref().expect("a batch waits");
                            let due = (batch.last + quiet).min(batch.first + cap);
                            if tokio::time::Instant::now() >= due {
                                let batch = pending.take().expect("a batch waits");
                                break batch.reasons.into_iter().collect::<Vec<_>>().join("+");
                            }
                        };
                        reload(reasons).await;
                        let _ = sender.send(true);
                    });
                    done
                }
            }
        };
        let _ = done.wait_for(|finished| *finished).await;
    }
}

/// What a store's synced library file says, without when it was synced (`synced_at`):
/// equal before and after a sync that changed nothing the catalogue reads. `None` when the
/// file is missing or unreadable. Blocking.
pub fn library_mark(path: &std::path::Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let mut value: Value = serde_json::from_slice(&bytes).ok()?;
    if let Some(fields) = value.as_object_mut() {
        fields.remove("synced_at");
    }
    Some(mygs_library::sha256_hex(&value.to_string()))
}

/// Each store's library as the catalogue last reloaded it after a sync (`library_mark`).
#[derive(Default)]
pub struct LibraryMarks(Mutex<std::collections::BTreeMap<String, String>>);

impl LibraryMarks {
    /// The sync left the store's library as it was before it and as the last reload after
    /// a sync read it: no reload is needed.
    pub fn unchanged(&self, store: &str, before: &Option<String>, after: &Option<String>) -> bool {
        after.is_some() && before == after && super::lock(&self.0).get(store) == after.as_ref()
    }

    pub fn reloaded(&self, store: &str, mark: Option<String>) {
        let mut marks = super::lock(&self.0);
        match mark {
            Some(mark) => marks.insert(store.to_owned(), mark),
            None => marks.remove(store),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test(start_paused = true)]
    async fn panicking_deferred_sync_allows_another_request() {
        let sync = Coalesce::default();
        let (entered, preparing) = tokio::sync::oneshot::channel();
        sync.defer(async move {
            entered.send(()).unwrap();
            panic!("fixture deferred sync panic");
        });
        preparing.await.unwrap();
        assert!(!super::super::lock(&sync.0).deferred);
        let (done, finished) = tokio::sync::oneshot::channel();
        sync.defer(async move { done.send(()).unwrap() });
        finished.await.unwrap();
    }

    #[tokio::test]
    async fn deferred_requests_keep_one_pending_run_per_store() {
        let sync = Coalesce::default();
        let (release, released) = tokio::sync::oneshot::channel();
        let (done, finished) = tokio::sync::oneshot::channel();
        sync.defer(async move {
            released.await.unwrap();
            done.send(()).unwrap();
        });
        let duplicate = Arc::new(AtomicUsize::new(0));
        sync.defer({
            let duplicate = duplicate.clone();
            async move {
                duplicate.fetch_add(1, Ordering::SeqCst);
            }
        });
        release.send(()).unwrap();
        finished.await.unwrap();
        assert_eq!(duplicate.load(Ordering::SeqCst), 0);
        let (done, finished) = tokio::sync::oneshot::channel();
        sync.defer(async move { done.send(()).unwrap() });
        finished.await.unwrap();
    }

    #[tokio::test]
    async fn panicking_store_sync_releases_the_next_request() {
        let sync = Coalesce::default();

        let error = sync
            .run(|| async { panic!("fixture sync panic") })
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Library sync stopped. Refresh the library to retry"
        );
        assert!(!sync.running());
        assert!(sync.failed());
        assert_eq!(
            sync.run(|| async { Ok(json!({"games": 3})) })
                .await
                .unwrap(),
            json!({"games": 3})
        );
    }

    #[tokio::test]
    async fn a_request_while_a_sync_runs_joins_it() {
        let sync = Coalesce::default();
        let runs = Arc::new(AtomicUsize::new(0));
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let first = {
            let (sync, runs) = (sync.clone(), runs.clone());
            tokio::spawn(async move {
                sync.run(|| async move {
                    runs.fetch_add(1, Ordering::SeqCst);
                    released.await.ok();
                    Ok(json!({"games": 3}))
                })
                .await
            })
        };
        while !sync.running() {
            tokio::task::yield_now().await;
        }
        let joined = {
            let (sync, runs) = (sync.clone(), runs.clone());
            tokio::spawn(async move {
                sync.run(|| async move {
                    runs.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({"games": 99}))
                })
                .await
            })
        };
        tokio::task::yield_now().await;
        release.send(()).unwrap();
        assert_eq!(first.await.unwrap().unwrap(), json!({"games": 3}));
        assert_eq!(joined.await.unwrap().unwrap(), json!({"games": 3}));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert!(!sync.running());
        assert!(sync.finished().is_some());
    }

    #[tokio::test]
    async fn a_request_after_a_sync_finished_starts_a_new_one_and_errors_reach_every_caller() {
        let sync = Coalesce::default();
        assert_eq!(sync.run(|| async { Ok(json!(1)) }).await.unwrap(), json!(1));
        let error = sync
            .run(|| async { anyhow::bail!("Steam is offline") })
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Steam is offline");
        assert_eq!(sync.run(|| async { Ok(json!(2)) }).await.unwrap(), json!(2));
    }

    #[test]
    fn stores_sync_at_start_after_sign_in_and_every_15_minutes() {
        let t = Instant::now();
        let s = Duration::from_secs;
        assert!(
            !due(false, false, None, None, t),
            "a signed-out store never syncs"
        );
        assert!(due(true, false, None, None, t), "host start");
        assert!(!due(true, true, Some(t), Some(t), t + s(60)));
        assert!(!due(true, true, Some(t), Some(t), t + EVERY - s(1)));
        assert!(due(true, true, Some(t), Some(t), t + EVERY), "periodic");
        assert!(
            due(true, false, Some(t), Some(t), t + s(120)),
            "a new sign-in syncs at once"
        );
        assert!(
            !due(true, false, Some(t), Some(t), t + s(30)),
            "the app's post-sign-in sync just ran"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn syncs_ending_close_together_share_one_reload() {
        let batch = ReloadBatch::default();
        let runs = Arc::new(Mutex::new(Vec::new()));
        let request = |reason: &'static str| {
            let (batch, runs) = (batch.clone(), runs.clone());
            tokio::spawn(async move {
                batch
                    .request(reason, move |reasons| async move {
                        runs.lock().unwrap().push(reasons);
                    })
                    .await;
            })
        };
        let steam = request("steam-sync");
        tokio::time::sleep(Duration::from_millis(300)).await;
        let epic = request("epic-sync");
        steam.await.unwrap();
        epic.await.unwrap();
        assert_eq!(*runs.lock().unwrap(), ["epic-sync+steam-sync"]);
        // A later sync gets its own reload.
        request("steam-sync").await.unwrap();
        assert_eq!(runs.lock().unwrap().len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stream_of_requests_still_reloads_by_the_cap() {
        let batch = ReloadBatch::default();
        let started = tokio::time::Instant::now();
        let ran_at = Arc::new(Mutex::new(None));
        let first = {
            let (batch, ran_at) = (batch.clone(), ran_at.clone());
            tokio::spawn(async move {
                batch
                    .request("a", move |_| async move {
                        *ran_at.lock().unwrap() = Some(tokio::time::Instant::now());
                    })
                    .await
            })
        };
        // A request every 400 ms never leaves 500 ms quiet.
        for _ in 0..12 {
            tokio::time::sleep(Duration::from_millis(400)).await;
            let batch = batch.clone();
            tokio::spawn(async move { batch.request("b", |_| async {}).await });
        }
        first.await.unwrap();
        let ran = ran_at.lock().unwrap().expect("the reload ran");
        assert_eq!(ran - started, RELOAD_CAP);
    }

    #[test]
    fn an_unchanged_library_needs_no_reload_once_one_read_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.json");
        std::fs::write(&path, r#"{"games":[{"app_id":"1"}],"synced_at":1}"#).unwrap();
        let before = library_mark(&path);
        // Only the sync time changed.
        std::fs::write(&path, r#"{"games":[{"app_id":"1"}],"synced_at":2}"#).unwrap();
        let after = library_mark(&path);
        assert_eq!(before, after);
        let marks = LibraryMarks::default();
        // No reload has read it yet (host start): reload once.
        assert!(!marks.unchanged("steam", &before, &after));
        marks.reloaded("steam", after.clone());
        assert!(marks.unchanged("steam", &before, &after));
        // A new game is a change.
        std::fs::write(
            &path,
            r#"{"games":[{"app_id":"1"},{"app_id":"2"}],"synced_at":3}"#,
        )
        .unwrap();
        assert!(!marks.unchanged("steam", &after, &library_mark(&path)));
        // A missing file is never "unchanged".
        assert!(!marks.unchanged("epic", &None, &None));
    }
}
