//! The tray process's work, toolkit-free: opening the app, Exit MyGS, the
//! desktop notifications shown while the app is closed. Each app keeps only its
//! menu and icon.
use crate::cli::{NOTIFICATION_ARG, Role, valid_notification_id};
use crate::desktop_notifications as notify;
use crate::lifecycle::Failure;
use crate::single_instance::{QUIT_FORWARDER, current_lock, lock_held};
use anyhow::Result;
use serde_json::{Value, json};
use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

fn log(message: &str) {
    mygs_library::log::line("tray", message);
}

fn held(lock: Option<std::path::PathBuf>) -> bool {
    lock.is_some_and(|path| lock_held(&path))
}

/// Start the app through its launcher; a running app is raised by its single instance.
pub fn open_app() -> std::io::Result<()> {
    let exec = crate::app::launcher_exec().map_err(std::io::Error::other)?;
    crate::app::spawn_detached(&exec, &[])
}

/// Start or raise the app at one host notification (a desktop notification was clicked).
pub fn open_app_at(notification: &str) -> std::io::Result<()> {
    if !valid_notification_id(notification) {
        return Err(std::io::Error::other("invalid notification id"));
    }
    let exec = crate::app::launcher_exec().map_err(std::io::Error::other)?;
    crate::app::spawn_detached(&exec, &[NOTIFICATION_ARG, notification])
}

/// Run `mygs --quit` against the app and wait for its confirmation.
pub async fn quit_app() -> Result<()> {
    let mut command =
        tokio::process::Command::new(crate::app::own_exe().map_err(|e| Failure::Forward.cause(e))?);
    command.arg("--quit").env_remove(QUIT_FORWARDER);
    let deadline = std::time::Instant::now()
        + crate::single_instance::quit_wait(Role::App)
        + std::time::Duration::from_secs(1);
    crate::lifecycle::managed_quit(command, deadline).await?;
    Ok(())
}

/// Both trays keep admission until the process exits, including icon teardown.
pub async fn shutdown(exiting: &AtomicBool) -> Result<Option<std::os::fd::OwnedFd>> {
    let path = current_lock(Role::App).ok_or(Failure::Lock)?;
    shutdown_at(
        exiting,
        &path,
        crate::bridge::require_idle_host(),
        quit_app,
        crate::bridge::stop_for_exit,
    )
    .await
}

pub(crate) async fn shutdown_at<A, H>(
    exiting: &AtomicBool,
    path: &Path,
    prepare: impl Future<Output = Result<()>>,
    quit: impl FnOnce() -> A,
    stop: impl FnOnce() -> H,
) -> Result<Option<std::os::fd::OwnedFd>>
where
    A: Future<Output = Result<()>>,
    H: Future<Output = Result<()>>,
{
    let guard = crate::single_instance::shutdown_guard(path)?;
    let running = crate::single_instance::checked_lock_held(path)?;
    prepare.await?;
    Ok(exit_sequence(exiting, running, quit, stop)
        .await?
        .then_some(guard))
}

/// The Exit MyGS order: the app first (its own exit checks run there), then the host. Runs
/// once at a time; `Ok(false)` when another Exit MyGS is already in progress.
pub async fn exit_sequence<A, H>(
    guard: &AtomicBool,
    app_running: bool,
    quit_app: impl FnOnce() -> A,
    stop_host: impl FnOnce() -> H,
) -> Result<bool>
where
    A: Future<Output = Result<()>>,
    H: Future<Output = Result<()>>,
{
    if guard.swap(true, Ordering::SeqCst) {
        return Ok(false);
    }
    let result = async {
        if app_running {
            quit_app().await?;
        }
        stop_host().await
    }
    .await;
    if result.is_err() {
        guard.store(false, Ordering::SeqCst);
    }
    result.map(|()| true)
}

/// One 5 s poll: status, then notifications while the app is closed. Returns the status for
/// the menu and tooltip; `None` when the host is offline.
pub async fn tick(exiting: &AtomicBool) -> Option<Value> {
    let status = crate::bridge::dispatch("control".into(), json!({"type":"status"}))
        .await
        .ok()?;
    after_status(
        exiting,
        held(current_lock(Role::App)),
        deliver_notifications,
    )
    .await;
    Some(status)
}

async fn after_status<F: Future<Output = ()>>(
    exiting: &AtomicBool,
    app_open: bool,
    deliver: impl FnOnce() -> F,
) {
    // An open app shows notifications itself.
    if app_open || exiting.load(Ordering::SeqCst) {
        return;
    }
    deliver().await;
}

// ---- Desktop notifications ----
//
// While the app is closed the tray shows the host's pending notifications over D-Bus
// (`org.freedesktop.Notifications`), then tells the host they were presented. Each has a
// "default" action, so clicking it opens the app at that notification. While the app is
// open it shows them itself, so the tray stays out of the way.

/// A clicked notification opens the app at it.
fn open_from_notification(host_id: &str) {
    if let Err(error) = open_app_at(host_id) {
        log(&format!("Open MyGS from a notification failed: {error}"));
    }
}

/// Set after a failed attempt so a missing notification daemon is logged once, not every poll.
static NOTIFY_FAILED: AtomicBool = AtomicBool::new(false);

async fn deliver_notifications() {
    let Ok(reply) = crate::bridge::control(json!({}), "notifications.pending").await else {
        return;
    };
    let pending = reply["notifications"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if pending.is_empty() {
        return;
    }
    let count = pending.len();
    notify::on_click(open_from_notification);
    let shown = notify::show_all(pending).await;
    if shown.len() < count && !NOTIFY_FAILED.swap(true, Ordering::SeqCst) {
        log("desktop notification failed; notifications wait for the app");
    }
    if shown.len() == count {
        NOTIFY_FAILED.store(false, Ordering::SeqCst);
    }
    if !shown.is_empty()
        && let Err(error) =
            crate::bridge::control(json!({"ids": shown}), "notifications.presented").await
    {
        log(&format!("notifications.presented failed: {error:#}"));
    }
}

/// The app shows host notifications on the desktop itself while its window is not focused;
/// returns the ids shown. A click comes back through `--notification`, like the tray's.
pub async fn show_from_app(notes: Vec<Value>) -> Vec<String> {
    let count = notes.len();
    notify::on_click(open_from_notification);
    let shown = notify::show_all(notes).await;
    if shown.len() < count && !NOTIFY_FAILED.swap(true, Ordering::SeqCst) {
        log("desktop notification failed");
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::single_instance::{open_lock_with_create, try_lock};
    use anyhow::bail;
    use std::sync::{Arc, Mutex};

    fn recorder() -> Arc<Mutex<Vec<&'static str>>> {
        Arc::new(Mutex::new(Vec::new()))
    }

    #[tokio::test]
    async fn exit_closes_the_app_before_stopping_the_host_once() {
        let guard = AtomicBool::new(false);
        let calls = recorder();
        let (a, h) = (calls.clone(), calls.clone());
        let done = exit_sequence(
            &guard,
            true,
            || async move {
                a.lock().unwrap().push("quit app");
                Ok(())
            },
            || async move {
                h.lock().unwrap().push("stop host");
                Ok(())
            },
        )
        .await
        .unwrap();
        assert!(done);
        assert_eq!(*calls.lock().unwrap(), ["quit app", "stop host"]);
        // A second Exit MyGS (menu again, or a forwarded --quit) does not stop the host again.
        let again = exit_sequence(
            &guard,
            true,
            || async { panic!("app quit twice") },
            || async { panic!("host stopped twice") },
        )
        .await
        .unwrap();
        assert!(!again);
    }

    #[tokio::test]
    async fn exit_without_the_app_only_stops_the_host() {
        let guard = AtomicBool::new(false);
        let calls = recorder();
        let h = calls.clone();
        exit_sequence(
            &guard,
            false,
            || async { panic!("no app to quit") },
            || async move {
                h.lock().unwrap().push("stop host");
                Ok(())
            },
        )
        .await
        .unwrap();
        assert_eq!(*calls.lock().unwrap(), ["stop host"]);
    }

    #[tokio::test]
    async fn an_app_that_stays_open_keeps_the_host_and_allows_a_retry() {
        let guard = AtomicBool::new(false);
        let result = exit_sequence(
            &guard,
            true,
            || async { bail!("unsaved changes") },
            || async { panic!("host stopped while the app stayed open") },
        )
        .await;
        assert!(result.is_err());
        assert!(
            !guard.load(Ordering::SeqCst),
            "a failed exit must allow a retry"
        );
    }

    // ---- The 5 s tick ----

    #[tokio::test]
    async fn tick_delivers_notifications_only_while_the_app_is_closed() {
        let exiting = AtomicBool::new(false);
        let delivered = std::cell::Cell::new(0);
        let deliver = || async { delivered.set(delivered.get() + 1) };
        after_status(&exiting, true, deliver).await;
        assert_eq!(delivered.get(), 0, "the open app shows its own");
        after_status(&exiting, false, deliver).await;
        assert_eq!(delivered.get(), 1);
        exiting.store(true, Ordering::SeqCst);
        after_status(&exiting, false, deliver).await;
        assert_eq!(delivered.get(), 1, "nothing while MyGS exits");
    }

    #[tokio::test]
    async fn no_notifications_while_app_lock_held() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("mygs-desktop.lock");
        let holder = open_lock_with_create(&lock, true).unwrap();
        assert!(try_lock(&holder).unwrap());
        let exiting = AtomicBool::new(false);
        after_status(&exiting, held(Some(lock.clone())), || async {
            panic!("the open app shows its own notifications")
        })
        .await;
        drop(holder);
        let delivered = std::cell::Cell::new(false);
        after_status(&exiting, held(Some(lock)), || async { delivered.set(true) }).await;
        assert!(
            delivered.get(),
            "a closed app leaves notifications to the tray"
        );
        assert!(!held(None));
    }
}
