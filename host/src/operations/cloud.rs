//! Cloud recovery uses source verification under the same host admission
//! barrier as local/streamed launches. No Cloud mapping or support is invented here.
use super::OwnerContext;
use anyhow::{Result, ensure};
use std::sync::atomic::{AtomicUsize, Ordering};
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
struct Active;
impl Drop for Active {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}
pub(crate) fn active() -> bool {
    ACTIVE.load(Ordering::Acquire) > 0
}
/// The host admission a Cloud recovery holds: the game is idle, the kernel barrier is
/// taken and `active()` reports a Cloud operation until this is dropped.
pub(crate) struct Admitted {
    _active: Active,
    _admission: Vec<mygs_library::exclusive_lock::ExclusiveLock>,
}
pub(crate) async fn admitted(context: &dyn OwnerContext) -> Result<Admitted> {
    context.idle().await?;
    let admission = context.hold_admission()?;
    ACTIVE.fetch_add(1, Ordering::AcqRel);
    Ok(Admitted {
        _active: Active,
        _admission: admission,
    })
}
pub(crate) async fn under_admission<T>(
    context: &dyn OwnerContext,
    operation: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let _admitted = admitted(context).await?;
    operation.await
}
/// The retry a `cloud_upload` job runs: a recovery of one journal entry under the host's
/// admission barrier. A launch or the job's `stop` ends it, its core stopped first.
pub async fn retry_by_id(
    context: &dyn OwnerContext,
    id: &str,
    stop: tokio::sync::watch::Receiver<bool>,
) -> Result<mygs_store_steam::standalone::cloud::CloudState> {
    let root = context.steam_root()?;
    // A background sign-in never leaves a launch short of sign-ins. A Steam-app
    // entry attaches to the Steam app and signs in through nothing of MyGS's.
    ensure!(
        sign_in_may_run(
            mygs_store_steam::standalone::cloud::recovery_signs_in(&root, id)?,
            || mygs_store_steam::standalone::cloud::background_sign_in_allowed(&root),
        ),
        "Steam sign-ins are saved for launches; the upload waits"
    );
    let at = &root;
    let launches = context.launches();
    let result = launches
        .unless_launched(|launched| {
            under_admission(context, async move {
                ensure!(
                    !*launched.borrow() && !*stop.borrow(),
                    "A launch took the host; the upload waits"
                );
                Ok(
                    mygs_store_steam::standalone::cloud::recover_pending_by_id_until(
                        at,
                        id,
                        mygs_store_steam::standalone::cloud::CloudAction::Retry,
                        &save_copy,
                        async move {
                            tokio::select! {
                                () = stopped(launched) => {}
                                () = stopped(stop) => {}
                            }
                        },
                    )
                    .await?
                    .state,
                )
            })
        })
        .await;
    parked(result, || {
        mygs_store_steam::standalone::cloud::waits_for_launch(&root, id)
    })
}
/// Ends when `stop` turns true; a stop that can no longer come never ends.
async fn stopped(mut stop: tokio::sync::watch::Receiver<bool>) {
    if stop.wait_for(|stopped| *stopped).await.is_err() {
        std::future::pending::<()>().await;
    }
}
/// A retry that left its entry waiting for a launch ends its job: it never repeats hourly
fn parked(
    result: Result<mygs_store_steam::standalone::cloud::CloudState>,
    waits: impl FnOnce() -> bool,
) -> Result<mygs_store_steam::standalone::cloud::CloudState> {
    use mygs_store_steam::contract::{Recovery, recovery_error};
    if matches!(
        result,
        Ok(mygs_store_steam::standalone::cloud::CloudState::UpToDate)
    ) || !waits()
    {
        return result;
    }
    Err(recovery_error(Recovery::Account(
        "This Cloud progress waits for a launch".into(),
    )))
}
/// Only a retry that signs in through MyGS is held to its sign-in budget.
fn sign_in_may_run(signs_in: bool, budget_allows: impl FnOnce() -> bool) -> bool {
    !signs_in || budget_allows()
}

/// The host's progress backup of chosen save files for Steam: the Cloud save roots
/// before the Steam app may replace them, or what an exact restore replaces.
pub fn save_copy(
    app: u32,
    reason: mygs_store_steam::standalone::cloud::CopyReason,
    root: &std::path::Path,
    files: &[std::path::PathBuf],
) -> Result<()> {
    copy_into(
        &super::progress::Backups::from_home()?,
        app,
        reason,
        root,
        files,
    )
}
fn copy_into(
    backups: &super::progress::Backups,
    app: u32,
    reason: mygs_store_steam::standalone::cloud::CopyReason,
    root: &std::path::Path,
    files: &[std::path::PathBuf],
) -> Result<()> {
    use mygs_store_steam::standalone::cloud::CopyReason;
    if files.is_empty() {
        return Ok(());
    }
    let game = mygs_store_steam::standalone::cloud::record_game_id(app);
    // A file that is gone would make the copy silently smaller than asked.
    ensure!(
        files.iter().all(|file| root.join(file).is_file()),
        "A save file to back up is gone"
    );
    let made = match reason {
        // The losing side or never-uploaded progress: kept whatever the limits.
        CopyReason::Pinned => backups.create_pinned(
            &game,
            super::progress::BackupReason::CloudDownload,
            root,
            files,
        )?,
        // A half-written download set aside: kept apart from the game's other backups.
        CopyReason::BeforeRestore => backups.create_partial(&game, root, files)?,
    };
    mygs_library::log::line(
        "steam",
        &format!(
            "cloud backup app={app} reason={reason:?} id={} pinned={} files={}",
            made.id,
            made.pinned,
            files.len()
        ),
    );
    Ok(())
}

/// Background Cloud work that holds one host's admission, and the launch that asks it to stop.
#[derive(Default)]
pub struct Launches {
    background: AtomicUsize,
    /// When a launch last asked for the host (milliseconds since the epoch).
    last: std::sync::atomic::AtomicU64,
    launch: tokio::sync::Notify,
}
/// How long a launch waits for a stopped background retry to end its core.
pub(crate) const LAUNCH_YIELD: std::time::Duration = std::time::Duration::from_secs(30);
/// A background retry does not start this soon after a launch asked for the host.
const LAUNCH_QUIET_MS: u64 = 60_000;
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
struct Background<'a>(&'a AtomicUsize);
impl Drop for Background<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}
impl Launches {
    /// A launch never waits on a whole background Cloud retry: the retry stops its core
    /// (its journal entry stays as it was) and the launch goes on once admission is released.
    pub(crate) async fn yield_to_launch(&self) {
        // Noted before the count is read, and the retry counts itself before it reads this:
        // one of the two always sees the other (SeqCst).
        self.last.store(now_ms(), Ordering::SeqCst);
        if self.background.load(Ordering::SeqCst) == 0 {
            return;
        }
        self.launch.notify_waiters();
        // Long enough for a stopped retry to end its core (a release, the output's end and
        // a kill); a retry still holding the host after it keeps the launch out by admission.
        let deadline = tokio::time::Instant::now() + LAUNCH_YIELD;
        while self.background.load(Ordering::Acquire) > 0 && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
    /// Runs `work` until a launch asks for the host; then its stop signal turns true and
    /// the launch waits for it to end, so it stops its core before it gives up the host.
    async fn unless_launched<T, F>(
        &self,
        work: impl FnOnce(tokio::sync::watch::Receiver<bool>) -> F,
    ) -> Result<T>
    where
        F: std::future::Future<Output = Result<T>>,
    {
        let launched = self.launch.notified();
        tokio::pin!(launched);
        launched.as_mut().enable();
        self.background.fetch_add(1, Ordering::SeqCst);
        let _background = Background(&self.background);
        ensure!(
            now_ms().saturating_sub(self.last.load(Ordering::SeqCst)) > LAUNCH_QUIET_MS,
            "A launch is taking the host; the upload waits"
        );
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let work = work(stopped);
        tokio::pin!(work);
        tokio::select! {
            result = &mut work => return result,
            () = launched => {}
        }
        let _ = stop.send(true);
        work.await
    }
    /// See [`retry_upload`].
    async fn retry_upload<T, F>(
        &self,
        context: &dyn OwnerContext,
        stop: tokio::sync::watch::Receiver<bool>,
        work: impl FnOnce(tokio::sync::watch::Receiver<bool>) -> F,
    ) -> Result<T>
    where
        F: std::future::Future<Output = Result<T>>,
    {
        self.unless_launched(|launched| {
            under_admission(context, async move {
                ensure!(
                    !*launched.borrow() && !*stop.borrow(),
                    "A launch took the host; the upload waits"
                );
                let (end, ended) = tokio::sync::watch::channel(false);
                let work = work(ended);
                tokio::pin!(work);
                tokio::select! {
                    result = &mut work => return result,
                    () = stopped(launched) => {}
                    () = stopped(stop) => {}
                }
                let _ = end.send(true);
                work.await
            })
        })
        .await
    }
}
/// Runs a store's background upload under host admission. A launch or the job's `stop`
/// turns the signal `work` gets true, and `work` ends its transfer before the host is
/// given up.
pub async fn retry_upload<T, F>(
    context: &dyn OwnerContext,
    stop: tokio::sync::watch::Receiver<bool>,
    work: impl FnOnce(tokio::sync::watch::Receiver<bool>) -> F,
) -> Result<T>
where
    F: std::future::Future<Output = Result<T>>,
{
    context.launches().retry_upload(context, stop, work).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operations::OwnerFuture;
    use std::sync::atomic::AtomicBool;
    struct Busy;
    impl OwnerContext for Busy {
        fn launches(&self) -> std::sync::Arc<Launches> {
            std::sync::Arc::default()
        }
        fn verified_steam_account(&self) -> OwnerFuture<'_, String> {
            Box::pin(async { anyhow::bail!("No fixture account") })
        }
        fn steam_quiescent(&self) -> OwnerFuture<'_, bool> {
            Box::pin(async { Ok(false) })
        }
        fn idle(&self) -> OwnerFuture<'_, ()> {
            Box::pin(async { Ok(()) })
        }
        fn hold_admission(&self) -> Result<Vec<mygs_library::exclusive_lock::ExclusiveLock>> {
            anyhow::bail!("A game already owns this host")
        }
    }
    struct Free;
    impl OwnerContext for Free {
        fn launches(&self) -> std::sync::Arc<Launches> {
            std::sync::Arc::default()
        }
        fn verified_steam_account(&self) -> OwnerFuture<'_, String> {
            Box::pin(async { anyhow::bail!("No fixture account") })
        }
        fn steam_quiescent(&self) -> OwnerFuture<'_, bool> {
            Box::pin(async { Ok(false) })
        }
        fn idle(&self) -> OwnerFuture<'_, ()> {
            Box::pin(async { Ok(()) })
        }
        fn hold_admission(&self) -> Result<Vec<mygs_library::exclusive_lock::ExclusiveLock>> {
            Ok(vec![])
        }
    }
    /// `active()` is one count for the process: tests that take or read it run one at a time.
    static ACTIVE_COUNT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    #[tokio::test]
    async fn a_launch_or_a_stopped_job_ends_an_upload_that_holds_the_host() {
        let _one = ACTIVE_COUNT.lock().await;
        for by_launch in [true, false] {
            let launches = std::sync::Arc::new(Launches::default());
            let running = launches.clone();
            let (stop, stopping) = tokio::sync::watch::channel(false);
            let started = std::sync::Arc::new(tokio::sync::Notify::new());
            let begun = started.clone();
            let work = tokio::spawn(async move {
                running
                    .retry_upload(&Free, stopping, |mut ended| async move {
                        begun.notify_one();
                        ended.wait_for(|ended| *ended).await?;
                        Ok("ended")
                    })
                    .await
            });
            started.notified().await;
            assert!(active());
            if by_launch {
                launches.yield_to_launch().await;
            } else {
                stop.send(true).unwrap();
            }
            let ended = tokio::time::timeout(std::time::Duration::from_secs(5), work);
            assert_eq!(ended.await.unwrap().unwrap().unwrap(), "ended");
            assert!(!active());
        }
    }
    #[tokio::test]
    async fn busy_host_never_starts_cloud_io_or_claims_an_active_job() {
        let _one = ACTIVE_COUNT.lock().await;
        let called = AtomicBool::new(false);
        let result = under_admission(&Busy, async {
            called.store(true, Ordering::Release);
            Ok(())
        })
        .await;
        assert!(result.is_err());
        assert!(!called.load(Ordering::Acquire));
        assert!(!active());
    }
    #[test]
    fn a_save_copy_holds_exactly_the_chosen_files() {
        use super::super::progress::{BackupReason, Backups};
        use mygs_store_steam::standalone::cloud::CopyReason;
        let temp = tempfile::tempdir().unwrap();
        let backups = Backups::with_limits(temp.path().join("backups"), Default::default(), |_| {
            Ok(u64::MAX)
        });
        let root = temp.path().join("userdata/1/7/remote");
        std::fs::create_dir_all(root.join("slots")).unwrap();
        std::fs::write(root.join("slots/a.sav"), "a").unwrap();
        std::fs::write(root.join("other.bin"), "not a save").unwrap();
        copy_into(
            &backups,
            7,
            CopyReason::BeforeRestore,
            &root,
            &["slots/a.sav".into()],
        )
        .unwrap();
        let game = mygs_store_steam::standalone::cloud::record_game_id(7);
        let made = backups.list(&game).unwrap();
        assert_eq!(made.len(), 1);
        assert_eq!(
            backups.reason(&game, &made[0].id).unwrap(),
            BackupReason::BeforeRestore
        );
        let restored = temp.path().join("restored");
        backups
            .restore_into(&made[0], &restored, &|| false)
            .unwrap();
        assert!(restored.join("slots/a.sav").is_file());
        assert!(!restored.join("other.bin").exists());
        // Nothing chosen, nothing made.
        copy_into(&backups, 8, CopyReason::Pinned, &root, &[]).unwrap();
        assert!(
            backups
                .list(&mygs_store_steam::standalone::cloud::record_game_id(8))
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn only_a_standalone_retry_waits_for_the_sign_in_budget() {
        assert!(sign_in_may_run(false, || false));
        assert!(!sign_in_may_run(true, || false));
        assert!(sign_in_may_run(true, || true));
    }
    #[tokio::test]
    async fn a_launch_stops_background_cloud_work_after_its_cleanup() {
        // Its own state: other tests' launches never touch it.
        let launches = std::sync::Arc::new(Launches::default());
        let running = launches.clone();
        let cleaned = std::sync::Arc::new(AtomicBool::new(false));
        let cleanup = cleaned.clone();
        let work = tokio::spawn(async move {
            running
                .unless_launched(|mut stop| async move {
                    tokio::select! {
                        () = tokio::time::sleep(std::time::Duration::from_secs(30)) => Ok(()),
                        _ = async { stop.wait_for(|stopped| *stopped).await.is_ok() } => {
                            // The core's stop: the host stays held until it ends.
                            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                            cleanup.store(true, Ordering::SeqCst);
                            anyhow::bail!("stopped")
                        }
                    }
                })
                .await
        });
        let wait = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while launches.background.load(Ordering::Acquire) == 0 {
            assert!(std::time::Instant::now() < wait, "the work never started");
            tokio::task::yield_now().await;
        }
        let started = std::time::Instant::now();
        launches.yield_to_launch().await;
        // The launch goes on only once the work's cleanup ended.
        assert!(cleaned.load(Ordering::SeqCst));
        assert!(work.await.unwrap().is_err());
        assert_eq!(launches.background.load(Ordering::Acquire), 0);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        // Right after a launch asked for the host, no retry starts (the race before the
        // launch takes admission).
        let ran = std::sync::atomic::AtomicBool::new(false);
        assert!(
            launches
                .unless_launched(|_| async {
                    ran.store(true, Ordering::SeqCst);
                    Ok(())
                })
                .await
                .is_err()
        );
        assert!(!ran.load(Ordering::SeqCst));
    }
    #[test]
    fn a_retry_that_parked_its_entry_ends_its_job() {
        use super::super::cloud_upload::outcome;
        use mygs_downloads::Outcome;
        use mygs_store_steam::standalone::cloud::CloudState;
        // Parked: the job completes, no hourly retry.
        assert!(matches!(
            outcome(parked(Ok(CloudState::PendingUpload), || true)),
            Ok(Outcome::Completed(_))
        ));
        assert!(matches!(
            outcome(parked(
                Err(anyhow::anyhow!("installation is in use")),
                || true
            )),
            Ok(Outcome::Completed(_))
        ));
        // Not parked: it waits and retries as before.
        assert!(outcome(parked(Ok(CloudState::PendingUpload), || false)).is_err());
        assert!(matches!(
            outcome(parked(Ok(CloudState::UpToDate), || true)),
            Ok(Outcome::Completed(_))
        ));
    }
}
