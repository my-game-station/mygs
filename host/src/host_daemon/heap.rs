//! The host's heap: few malloc arenas, and the cold startup heap given back once. The startup
//! library load and store syncs left about 430 MB of freed but held heap in the host.
use std::future::Future;
use std::time::Duration;

/// After the library first loads, store syncs and covers still run for a while.
pub const SETTLE: Duration = Duration::from_secs(120);

/// At host start, before any thread: two arenas, not eight per core.
pub fn limit_arenas() {
    #[cfg(target_env = "gnu")]
    // SAFETY: mallopt only changes the allocator's tuning; called before other threads start.
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
}

fn trim() {
    #[cfg(target_env = "gnu")]
    // SAFETY: malloc_trim only returns free heap pages to the system.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// Gives the freed startup heap back once: `settle` after `loaded`.
pub(super) async fn trim_after_start(
    loaded: impl Future<Output = ()>,
    settle: Duration,
    trim: impl FnOnce(),
) {
    loaded.await;
    tokio::time::sleep(settle).await;
    trim();
}

pub(super) async fn trim_once(loaded: impl Future<Output = ()>) {
    trim_after_start(loaded, SETTLE, || {
        trim();
        mygs_library::log::line("host", "startup heap trimmed");
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[tokio::test(start_paused = true)]
    async fn the_startup_heap_is_trimmed_once_after_the_library_settles() {
        let trims = AtomicU32::new(0);
        let (loaded, wait) = tokio::sync::oneshot::channel::<()>();
        let task = trim_after_start(
            async {
                wait.await.ok();
            },
            SETTLE,
            || {
                trims.fetch_add(1, Ordering::SeqCst);
            },
        );
        tokio::pin!(task);
        // Not before the library loaded, however long that takes.
        assert!(tokio::time::timeout(SETTLE * 3, &mut task).await.is_err());
        assert_eq!(trims.load(Ordering::SeqCst), 0);
        loaded.send(()).unwrap();
        assert!(
            tokio::time::timeout(SETTLE - Duration::from_secs(1), &mut task)
                .await
                .is_err()
        );
        assert_eq!(trims.load(Ordering::SeqCst), 0);
        task.await;
        assert_eq!(trims.load(Ordering::SeqCst), 1);
        limit_arenas();
        super::trim();
    }
}
