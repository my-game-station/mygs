//! Common supervised lifecycle primitives. Durable admission precedes live state.
use anyhow::{Context, Result};
use serde::Serialize;
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{Mutex, MutexGuard},
};
pub fn read(path: &Path) -> Result<Option<serde_json::Value>> {
    read_bounded(path, 64 * 1024)
}
pub fn read_bounded(path: &Path, max_bytes: u64) -> Result<Option<serde_json::Value>> {
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let parent = path
        .parent()
        .context("Missing operation journal directory")?;
    if !parent.try_exists()? {
        return Ok(None);
    }
    let directory = mygs_runners::open_directory_no_symlinks(parent)?;
    let anchored = std::path::PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()))
        .join(path.file_name().context("Missing operation journal name")?);
    let mut file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(anchored)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.is_file() && metadata.len() <= max_bytes,
        "Invalid operation journal"
    );
    let mut bytes = vec![];
    Read::by_ref(&mut file)
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= max_bytes,
        "Operation journal is too large"
    );
    Ok(Some(serde_json::from_slice(&bytes)?))
}
pub fn lock<T>(registry: &Mutex<T>) -> MutexGuard<'_, T> {
    registry
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
pub fn persist<T: Serialize>(path: &Path, state: &T) -> Result<()> {
    persist_bytes(path, &serde_json::to_vec(state)?)
}
/// Runs `work`, which waits for the disk. On an async worker thread the thread's other tasks go
/// on elsewhere meanwhile; the caller itself still waits, with whatever locks it holds.
pub(crate) fn on_disk<T>(work: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor::MultiThread};
    match Handle::try_current() {
        Ok(runtime) if runtime.runtime_flavor() == MultiThread => tokio::task::block_in_place(work),
        _ => work(),
    }
}
pub(crate) fn persist_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    on_disk(|| write_bytes(path, bytes))
}
fn write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
    let root = path
        .parent()
        .context("Missing operation journal directory")?;
    let directory = mygs_runners::create_directory_no_symlinks(root)?;
    directory.set_permissions(fs::Permissions::from_mode(0o700))?;
    let anchored = std::path::PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()));
    let mut file = tempfile::NamedTempFile::new_in(&anchored)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(anchored.join(path.file_name().context("Missing operation journal name")?))?;
    directory.sync_all()?;
    let current = mygs_runners::open_directory_no_symlinks(root)?.metadata()?;
    let expected = directory.metadata()?;
    anyhow::ensure!(
        current.dev() == expected.dev() && current.ino() == expected.ino(),
        "Operation journal directory changed during publication"
    );
    Ok(())
}
pub fn admit<T>(current: &mut T, proposed: T, write: impl FnOnce(&T) -> Result<()>) -> Result<()> {
    write(&proposed)?;
    *current = proposed;
    Ok(())
}
pub async fn supervise<T: Send + 'static>(
    worker: impl FnOnce() -> Result<T> + Send + 'static,
    failure: &'static str,
) -> Result<T> {
    observe(tokio::task::spawn_blocking(worker), failure).await
}
#[derive(Debug)]
pub struct WorkerStopped(&'static str);
impl std::fmt::Display for WorkerStopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for WorkerStopped {}
async fn observe<T>(
    worker: tokio::task::JoinHandle<Result<T>>,
    failure: &'static str,
) -> Result<T> {
    worker
        .await
        .map_err(|_| anyhow::Error::new(WorkerStopped(failure)))?
}
pub async fn supervise_async<T: Send + 'static>(
    worker: impl std::future::Future<Output = Result<T>> + Send + 'static,
    failure: &'static str,
) -> Result<T> {
    observe(tokio::spawn(worker), failure).await
}

#[cfg(test)]
mod tests {
    use super::*;
    /// With one worker thread, the second task runs only if the first gives the thread up.
    #[test]
    fn work_on_the_disk_leaves_the_other_tasks_running() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        let limit = std::time::Duration::from_secs(30);
        let disk = runtime.spawn(async move {
            let other = tokio::spawn(async move { send.send(()).unwrap() });
            let ran = on_disk(|| receive.recv_timeout(limit).is_ok());
            other.await.unwrap();
            ran
        });
        assert!(runtime.block_on(disk).unwrap());
        // Without a runtime, and on a test's single thread, it just runs.
        assert_eq!(on_disk(|| 1), 1);
        let single = tokio::runtime::Builder::new_current_thread().build();
        assert_eq!(single.unwrap().block_on(async { on_disk(|| 2) }), 2);
    }
    #[test]
    fn failed_durable_admission_keeps_the_review_cancellable() {
        let mut state = "ready";
        assert!(
            admit(&mut state, "copying", |_| anyhow::bail!(
                "fixture disk failure"
            ))
            .is_err()
        );
        assert_eq!(state, "ready");
    }
    #[tokio::test]
    async fn a_panicked_worker_has_one_observed_terminal_error() {
        let failure = supervise(
            || -> Result<()> { panic!("fixture worker panic") },
            "Worker stopped",
        )
        .await
        .unwrap_err();
        assert_eq!(failure.to_string(), "Worker stopped");
    }
    #[test]
    fn operation_journals_survive_registry_loss_and_refuse_symbolic_links() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("jobs/op.json");
        persist(
            &path,
            &serde_json::json!({"operationId":"op","state":"copying"}),
        )
        .unwrap();
        assert_eq!(read(&path).unwrap().unwrap()["state"], "copying");
        let link = temp.path().join("link.json");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(read(&link).is_err());
    }
    #[test]
    fn journal_publication_never_follows_a_swapped_parent_into_personal_files() {
        let temp = tempfile::tempdir().unwrap();
        let personal = temp.path().join("personal");
        fs::create_dir(&personal).unwrap();
        std::os::unix::fs::symlink(&personal, temp.path().join("jobs")).unwrap();
        assert!(
            persist(
                &temp.path().join("jobs/nested/op.json"),
                &serde_json::json!({"state":"copying"})
            )
            .is_err()
        );
        assert_eq!(fs::read_dir(personal).unwrap().count(), 0);
    }
}
