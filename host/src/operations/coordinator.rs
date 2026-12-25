//! A host retains the passive source broker across desktop/guard lifetimes.
//! Start/join only owns a private listener; authentication remains an explicit
//! source operation. The source singleton and writer fence prevent takeover.
use anyhow::{Context, Result, ensure};
use mygs_store_steam::session_coordinator::SessionCoordinator;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};
type Handle = tokio::sync::Mutex<SessionCoordinator>;
static OWNERS: OnceLock<Mutex<BTreeMap<PathBuf, Weak<Handle>>>> = OnceLock::new();
fn owners() -> std::sync::MutexGuard<'static, BTreeMap<PathBuf, Weak<Handle>>> {
    super::jobs::lock(OWNERS.get_or_init(Default::default))
}
async fn verify_stopped(root: &Path, deadline: Duration) -> Result<()> {
    // A concurrent fork can temporarily retain a CLOEXEC lock descriptor until
    // exec. Wait for the kernel proof, never infer release from actor PID exit.
    tokio::time::timeout(deadline, async {
        loop {
            if mygs_store_steam::session_coordinator::cleanup_proven(root).await? {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .context("Steam session cleanup is unverified")?
}
async fn refresh(root: &Path, handle: &Handle) -> Result<()> {
    let mut current = handle.lock().await;
    if current.owns_listener() {
        return Ok(());
    }
    let next = SessionCoordinator::start_host(root).await?;
    ensure!(
        next.host_listener(),
        mygs_store_contract::StoreError::new(
            mygs_store_contract::ErrorCategory::Conflict,
            mygs_store_contract::codes::HOST_BUSY,
            "An existing desktop Steam session is busy; retry after it stops",
        )
    );
    current.shutdown().await;
    *current = next;
    Ok(())
}
/// Called before launching a source guard, so a disappearing desktop owner does
/// not leave a one-tick gap in the headless host's source broker availability.
pub async fn ensure(root: &Path) -> Result<()> {
    let handle = owners().get(root).and_then(Weak::upgrade);
    if let Some(handle) = handle {
        refresh(root, &handle).await
    } else {
        // Serve/guard children may verify the listener but must never become
        // short-lived broker owners. The long-lived host owns passive recovery.
        mygs_store_steam::session_coordinator::listener_ready(root).await
    }
}
pub struct CoordinatorLifetime {
    root: PathBuf,
    handle: Arc<Handle>,
    stop: tokio::sync::watch::Sender<bool>,
    watcher: Option<tokio::task::JoinHandle<()>>,
}
impl CoordinatorLifetime {
    pub async fn start(root: &Path) -> Result<Self> {
        ensure!(
            root.is_absolute(),
            "Host Steam source root must be absolute"
        );
        let directory = mygs_runners::create_directory_no_symlinks(root)?;
        ensure!(
            directory.metadata()?.uid() == unsafe { libc::geteuid() },
            "Host Steam source root is not owned by this user"
        );
        directory.set_permissions(std::fs::Permissions::from_mode(0o700))?;
        let coordinator = SessionCoordinator::start_host(root).await?;
        let handle = Arc::new(tokio::sync::Mutex::new(coordinator));
        owners().insert(root.into(), Arc::downgrade(&handle));
        let (stop, mut stopping) = tokio::sync::watch::channel(false);
        let owned = handle.clone();
        let source = root.to_owned();
        let watcher = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {_ = stopping.changed()=>break,_=tick.tick()=>{let _=refresh(&source,&owned).await;}}
            }
            // The caller signals this only after its owned game/preparation teardown.
            owned.lock().await.shutdown().await;
        });
        Ok(Self {
            root: root.into(),
            handle,
            stop,
            watcher: Some(watcher),
        })
    }
    pub async fn shutdown(mut self) -> Result<()> {
        let _ = self.stop.send(true);
        if let Some(watcher) = self.watcher.take() {
            tokio::time::timeout(Duration::from_secs(15), watcher)
                .await
                .context("Steam session broker cleanup is still running")?
                .context("Steam session broker supervisor stopped")?;
        }
        let key = Arc::downgrade(&self.handle);
        {
            let mut registry = owners();
            if registry
                .get(&self.root)
                .is_some_and(|current| current.ptr_eq(&key))
            {
                registry.remove(&self.root);
            }
        }
        verify_stopped(&self.root, Duration::from_secs(2)).await?;
        Ok(())
    }
}
impl Drop for CoordinatorLifetime {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn shutdown_waits_for_kernel_lease_release_and_never_clears_an_unproved_barrier() {
        use std::os::fd::AsRawFd;
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(temp.path().join("core-session.lock"))
            .unwrap();
        std::fs::set_permissions(
            temp.path().join("core-session.lock"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        assert_eq!(
            unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        let mut verification = Box::pin(verify_stopped(temp.path(), Duration::from_secs(1)));
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut verification)
                .await
                .is_err(),
            "Shutdown must remain pending while a kernel holder is alive"
        );
        drop(held);
        verification.await.unwrap();
        std::fs::write(
            temp.path().join("core-session-writers.json"),
            b"unreadable fence",
        )
        .unwrap();
        assert!(
            verify_stopped(temp.path(), Duration::from_millis(50))
                .await
                .is_err()
        );
        assert_eq!(
            std::fs::read(temp.path().join("core-session-writers.json")).unwrap(),
            b"unreadable fence"
        );
    }
    #[tokio::test]
    async fn a_child_readiness_probe_never_becomes_a_broker_owner() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("steam");
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut owner = SessionCoordinator::start(&root).await.unwrap();
        ensure(&root).await.unwrap();
        assert!(!owners().contains_key(&root));
        owner.shutdown().await;
        assert!(ensure(&root).await.is_err());
        assert!(!owners().contains_key(&root));
    }
    #[tokio::test]
    async fn passive_host_retains_the_broker_after_a_prior_desktop_owner_exits() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("steam");
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut desktop = SessionCoordinator::start(&root).await.unwrap();
        let host = CoordinatorLifetime::start(&root).await.unwrap();
        assert!(
            host.handle.lock().await.owns_listener(),
            "An idle desktop yields ownership before host play"
        );
        desktop.shutdown().await;
        ensure(&root).await.unwrap();
        assert!(host.handle.lock().await.owns_listener());
        let mut joined = SessionCoordinator::start(&root).await.unwrap();
        joined.shutdown().await;
        assert!(
            host.handle.lock().await.owns_listener(),
            "A joined desktop never stops the host's broker"
        );
        assert_eq!(
            mygs_store_steam::session_coordinator::verified_steam_account(&root)
                .await
                .unwrap(),
            None
        );
        host.shutdown().await.unwrap();
        assert!(!root.join("core-session.sock").exists());
    }
}
