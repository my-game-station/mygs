//! One app and one tray per user: the primary-liveness lock, forwarding a second start to the
//! running process over D-Bus, and `--quit`.
//!
//! The primary holds an exclusive advisory lock (flock) on a file under XDG_RUNTIME_DIR for its
//! whole lifetime; the OS releases it when the process exits. `--quit` uses the lock as the
//! liveness signal: it can only take the lock once the primary has really gone. This never
//! kills by name and never touches another user's process. D-Bus only carries the command.
use crate::Instance;
use crate::cli::{Command, Role};
use crate::lifecycle::Failure;
use std::io::Write;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

const OBJECT_PATH: &str = "/app/mygs/Instance";
const INTERFACE: &str = "app.mygs.Instance1";

/// Set on the Tauri child that only forwards `--quit` through its single-instance plugin.
pub const QUIT_FORWARDER: &str = "MYGS_QUIT_FORWARDER";

fn log(message: &str) {
    mygs_library::log::line("desktop", message);
}

/// The one XDG_RUNTIME_DIR read; only an absolute path counts.
pub fn runtime_dir() -> Option<PathBuf> {
    mygs_library::home::get().runtime.clone()
}

pub fn lock_path(runtime: &Path, instance: &Instance, role: Role) -> PathBuf {
    runtime.join(match role {
        Role::App => instance.lock_name,
        Role::Tray => instance.tray_lock,
    })
}

/// This user's lock for `role` of the running instance, when the runtime dir is known.
pub fn current_lock(role: Role) -> Option<PathBuf> {
    Some(lock_path(&runtime_dir()?, &crate::instance().ok()?, role))
}

pub fn bus_name(instance: &Instance, role: Role) -> String {
    match role {
        Role::App => format!("{}.Instance", instance.app_id),
        Role::Tray => format!("{}.Instance", instance.tray_id),
    }
}

/// How long `--quit` waits: the tray's Exit MyGS also closes the app and stops the host.
pub fn quit_wait(role: Role) -> Duration {
    match role {
        Role::App => Duration::from_secs(45),
        Role::Tray => {
            Duration::from_secs(45) + crate::bridge::BACKEND_STOP + Duration::from_secs(15)
        }
    }
}

/// Open the lock file, private to this user (0600). Links are refused.
pub fn open_lock_with_create(path: &Path, create: bool) -> std::io::Result<OwnedFd> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let flags =
        libc::O_RDWR | libc::O_CLOEXEC | libc::O_NOFOLLOW | if create { libc::O_CREAT } else { 0 };
    let fd = unsafe { libc::open(c.as_ptr(), flags, 0o600) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `fd` was just opened and nothing else owns it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Try to take the exclusive lock without blocking. `Ok(true)` means acquired
/// (no live primary); `Ok(false)` means another process holds it (primary live).
pub fn try_lock(fd: impl AsFd) -> std::io::Result<bool> {
    flock(fd, libc::LOCK_EX)
}

pub(crate) fn shared_probe(fd: impl AsFd) -> std::io::Result<bool> {
    if !flock(&fd, libc::LOCK_SH)? {
        return Ok(false);
    }
    // A concurrent fork may retain a descriptor until exec. Unlock the
    // shared file description now so that it cannot prolong a probe.
    flock(fd, libc::LOCK_UN)
}

fn flock(fd: impl AsFd, kind: i32) -> std::io::Result<bool> {
    let r = unsafe { libc::flock(fd.as_fd().as_raw_fd(), kind | libc::LOCK_NB) };
    if r == 0 {
        return Ok(true);
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EWOULDBLOCK) => Ok(false),
        _ => Err(err),
    }
}

/// Another process holds the lock at `path` (a missing file means nobody does).
pub fn lock_held(path: &Path) -> bool {
    checked_lock_held(path).unwrap_or(false)
}

pub(crate) fn checked_lock_held(path: &Path) -> Result<bool, Failure> {
    match open_lock_with_create(path, false) {
        Ok(fd) => shared_probe(&fd)
            .map(|free| !free)
            .map_err(|e| Failure::Lock.cause(e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(Failure::Lock.cause(e)),
    }
}

/// Take the lock at `path` for `Primary` or the caller's lifetime.
fn take_lock(path: Option<&Path>) -> std::io::Result<Option<OwnedFd>> {
    let path = path.ok_or_else(|| std::io::Error::other("XDG_RUNTIME_DIR unavailable"))?;
    let fd = open_lock_with_create(path, true)?;
    claim_fd(fd, || std::thread::sleep(Duration::from_millis(5)))
}

// Probes share the lock. Only another exclusive holder can block a shared
// check. Retry a racing probe, and never misreport a long probe as a primary.
fn claim_fd(fd: OwnedFd, mut retry: impl FnMut()) -> std::io::Result<Option<OwnedFd>> {
    for _ in 0..20 {
        if try_lock(&fd)? {
            return Ok(Some(fd));
        }
        retry();
        if try_lock(&fd)? {
            return Ok(Some(fd));
        }
        if !shared_probe(&fd)? {
            return Ok(None);
        }
    }
    Err(std::io::Error::other("instance probes did not finish"))
}

fn admission(app: &Path, kind: i32) -> std::io::Result<OwnedFd> {
    let fd = open_lock_with_create(&app.with_extension("admission"), true)?;
    if !flock(&fd, kind)? {
        return Err(std::io::Error::other(
            "launcher startup or Exit MyGS in progress",
        ));
    }
    Ok(fd)
}

/// Held across the app lock check, checked quit and host stop. On success
/// keep the descriptor through tray teardown until process exit.
pub(crate) fn shutdown_guard(app: &Path) -> Result<OwnedFd, Failure> {
    admission(app, libc::LOCK_EX).map_err(|e| Failure::Lock.cause(e))
}

fn take_role(path: Option<&Path>, role: Role) -> std::io::Result<Option<OwnedFd>> {
    let _startup = match (path, role) {
        (Some(path), Role::App) => Some(admission(path, libc::LOCK_SH)?),
        _ => None,
    };
    take_lock(path)
}

pub fn hold_role_lock(path: Option<&Path>, role: Role) -> std::io::Result<bool> {
    let Some(fd) = take_role(path, role)? else {
        return Ok(false);
    };
    let _ = fd.into_raw_fd();
    Ok(true)
}

/// Wait up to `timeout` for the primary to release its lock. Returns true once the
/// existing lock is acquirable (primary gone), false on timeout or unavailable lock.
pub fn wait_for_primary_exit_at(path: Option<&Path>, timeout: Duration) -> bool {
    wait_until(path, Instant::now() + timeout)
}

fn wait_until(path: Option<&Path>, deadline: Instant) -> bool {
    let Some(Ok(fd)) = path.map(|path| open_lock_with_create(path, false)) else {
        return false;
    };
    loop {
        match shared_probe(&fd) {
            Ok(true) => return true,
            Ok(false) => {}
            Err(_) => return false,
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(
            Duration::from_millis(100).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

/// Start the tray process unless one holds `lock` or this app already started one.
pub fn start_tray_with(
    started: &AtomicBool,
    lock: &Path,
    spawn: impl FnOnce() -> std::io::Result<()>,
) -> std::io::Result<bool> {
    if lock_held(lock) || started.swap(true, Ordering::SeqCst) {
        return Ok(false);
    }
    spawn().inspect_err(|_| started.store(false, Ordering::SeqCst))?;
    Ok(true)
}

pub enum Claim {
    Primary(Primary),
    Running,
}

/// The running primary: its lock and, when the session bus allowed it, its bus name.
pub struct Primary {
    _lock: OwnedFd,
    _bus: Option<zbus::blocking::Connection>,
}

struct Forwarder {
    tx: UnboundedSender<Command>,
}

#[zbus::interface(name = "app.mygs.Instance1")]
impl Forwarder {
    fn forward(&self, command: String) -> zbus::fdo::Result<()> {
        let command = Command::from_wire(&command)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs("unknown command".into()))?;
        self.tx
            .send(command)
            .map_err(|_| zbus::fdo::Error::Failed("instance closing".into()))
    }
}

/// Take the role's flock; on success own the bus name and serve `Forward`, sending into `tx`.
/// Lock contention means `Running`; no runtime dir or an unopenable lock is an error.
pub fn claim(
    runtime: Option<&Path>,
    instance: &Instance,
    role: Role,
    tx: UnboundedSender<Command>,
) -> std::io::Result<Claim> {
    let path = runtime.map(|runtime| lock_path(runtime, instance, role));
    let Some(lock) = take_role(path.as_deref(), role)? else {
        return Ok(Claim::Running);
    };
    let name = bus_name(instance, role);
    let bus = zbus::blocking::connection::Builder::session()
        .and_then(|builder| builder.name(name.as_str()))
        .and_then(|builder| builder.serve_at(OBJECT_PATH, Forwarder { tx }))
        .and_then(|builder| builder.build())
        // The app still runs; only a second start can no longer reach it.
        .inspect_err(|error| log(&format!("instance bus name {name} unavailable: {error}")))
        .ok();
    Ok(Claim::Primary(Primary {
        _lock: lock,
        _bus: bus,
    }))
}

const METHOD_TIMEOUT: Duration = Duration::from_secs(5);

pub fn forward(instance: &Instance, role: Role, command: &Command) -> Result<(), Failure> {
    forward_until(
        Instant::now() + METHOD_TIMEOUT,
        send_command(instance, role, command),
    )
}

fn forward_until(
    deadline: Instant,
    send: impl Future<Output = zbus::Result<()>>,
) -> Result<(), Failure> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::Forward.cause(e))?;
    runtime.block_on(bounded_forward(deadline.into(), send))
}

async fn bounded_forward(
    deadline: tokio::time::Instant,
    send: impl Future<Output = zbus::Result<()>>,
) -> Result<(), Failure> {
    let limit = deadline.min(tokio::time::Instant::now() + METHOD_TIMEOUT);
    tokio::time::timeout_at(limit, send)
        .await
        .map_err(|e| Failure::Forward.cause(e))?
        .map_err(|e| Failure::Forward.cause(e))
}

// The primary may have taken its lock before owning its bus name.
async fn send_command(instance: &Instance, role: Role, command: &Command) -> zbus::Result<()> {
    let connection = zbus::connection::Builder::session()?
        .method_timeout(METHOD_TIMEOUT)
        .build()
        .await?;
    let name = bus_name(instance, role);
    let wire = command.wire();
    let mut attempts = 0;
    loop {
        attempts += 1;
        match connection
            .call_method(
                Some(name.as_str()),
                OBJECT_PATH,
                Some(INTERFACE),
                "Forward",
                &(wire.as_str(),),
            )
            .await
        {
            Ok(_) => return Ok(()),
            Err(zbus::Error::MethodError(error, _, _))
                if attempts < 20
                    && error.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown" =>
            {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(error) => return Err(error),
        }
    }
}

/// The whole `--quit`: returns the process exit code.
pub fn quit(runtime: Option<&Path>, instance: &Instance, role: Role) -> i32 {
    quit_with(
        runtime,
        instance,
        role,
        &mut std::io::stdout(),
        |deadline| {
            Ok(forward_until(
                deadline,
                send_command(instance, role, &Command::Quit),
            )?)
        },
    )
}

/// `quit` with its output and forwarding handed in (Tauri forwards through its own plugin).
pub fn quit_with(
    runtime: Option<&Path>,
    instance: &Instance,
    role: Role,
    out: &mut impl Write,
    forward: impl FnOnce(Instant) -> anyhow::Result<()>,
) -> i32 {
    let deadline = Instant::now() + quit_wait(role);
    let path = runtime.map(|runtime| lock_path(runtime, instance, role));
    let state = path
        .as_deref()
        .ok_or_else(|| std::io::Error::other("XDG_RUNTIME_DIR unavailable"))
        .and_then(|path| shared_probe(open_lock_with_create(path, false)?));
    match state {
        Ok(true) => {
            let _ = writeln!(out, "No running MyGS instance.");
            return 0;
        }
        Ok(false) => {}
        Err(error) => {
            return Failure::Lock.cause(error).exit_code();
        }
    }
    if let Err(error) = forward(deadline) {
        return error
            .downcast_ref::<Failure>()
            .copied()
            .unwrap_or(Failure::Forward)
            .cause(error)
            .exit_code();
    }
    if Instant::now() < deadline && wait_until(path.as_deref(), deadline) {
        let _ = writeln!(out, "MyGS shutdown confirmed.");
        return 0;
    }
    Failure::Unconfirmed
        .cause("shutdown deadline expired or lock inaccessible")
        .exit_code()
}

/// The session advertises a tray watcher, so a tray icon is visible.
pub fn tray_watcher() -> bool {
    let has_owner = || -> zbus::Result<bool> {
        let connection = zbus::blocking::Connection::session()?;
        let proxy = zbus::blocking::fdo::DBusProxy::new(&connection)?;
        Ok(proxy.name_has_owner("org.kde.StatusNotifierWatcher".try_into()?)?)
    };
    has_owner().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance_for;

    fn hybrid() -> Instance {
        instance_for(None).unwrap()
    }

    fn held(path: &Path) -> OwnedFd {
        let fd = open_lock_with_create(path, true).unwrap();
        assert!(try_lock(&fd).unwrap());
        fd
    }

    #[tokio::test]
    async fn startup_is_refused_between_app_check_and_host_stop() {
        let dir = tempfile::tempdir().unwrap();
        let path = lock_path(dir.path(), &hybrid(), Role::App);
        let exiting = AtomicBool::new(false);
        let guard = crate::tray_service::shutdown_at(
            &exiting,
            &path,
            async { Ok(()) },
            || async { panic!("no launcher") },
            || async {
                assert!(take_role(Some(&path), Role::App).is_err());
                Ok(())
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert!(take_role(Some(&path), Role::App).is_err());
        assert!(flock(guard, libc::LOCK_UN).unwrap());
        assert!(take_role(Some(&path), Role::App).unwrap().is_some());
    }

    #[tokio::test]
    async fn inaccessible_held_launcher_refuses_tray_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.lock");
        assert_eq!(checked_lock_held(&path), Ok(false));
        let fd = open_lock_with_create(&path, true).unwrap();
        assert_eq!(checked_lock_held(&path), Ok(false));
        assert!(try_lock(&fd).unwrap());
        assert_eq!(checked_lock_held(&path), Ok(true));
        let original = dir.path().join("original");
        std::fs::rename(&path, &original).unwrap();
        std::os::unix::fs::symlink(&original, &path).unwrap();
        let error = crate::tray_service::shutdown_at(
            &AtomicBool::new(false),
            &path,
            async { Ok(()) },
            || async { panic!("must refuse") },
            || async { panic!("must not stop") },
        )
        .await
        .unwrap_err();
        assert_eq!(error.downcast_ref::<Failure>(), Some(&Failure::Lock));
        assert!(lock_held(&original));
    }

    #[test]
    fn concurrent_probes_cannot_suppress_app_or_tray_startup() {
        let dir = tempfile::tempdir().unwrap();
        for role in [Role::App, Role::Tray] {
            let path = lock_path(dir.path(), &hybrid(), role);
            let probe = open_lock_with_create(&path, true).unwrap();
            assert!(flock(&probe, libc::LOCK_SH).unwrap());
            assert!(!lock_held(&path));
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::scope(|scope| {
                let release = scope.spawn(move || {
                    rx.recv().unwrap();
                    assert!(flock(probe, libc::LOCK_UN).unwrap());
                });
                let mut release = Some(release);
                let primary = claim_fd(open_lock_with_create(&path, false).unwrap(), || {
                    if let Some(release) = release.take() {
                        tx.send(()).unwrap();
                        release.join().unwrap();
                    } else {
                        std::thread::yield_now();
                    }
                })
                .unwrap()
                .unwrap();
                assert!(take_role(Some(&path), role).unwrap().is_none());
                drop(primary);
            });
        }
    }

    #[test]
    fn the_tray_is_never_started_twice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mygs-desktop-tray.lock");
        let started = std::sync::atomic::AtomicUsize::new(0);
        let spawn = || {
            started.fetch_add(1, Ordering::SeqCst);
            Ok(())
        };
        // A running tray holds its lock: nothing is started.
        let holder = held(&path);
        assert!(lock_held(&path));
        let guard = AtomicBool::new(false);
        assert!(!start_tray_with(&guard, &path, spawn).unwrap());
        assert_eq!(started.load(Ordering::SeqCst), 0);
        assert!(flock(holder, libc::LOCK_UN).unwrap());
        assert!(!lock_held(&path));
        // Not running: started once, and a second request before it takes its lock is ignored.
        assert!(start_tray_with(&guard, &path, spawn).unwrap());
        assert!(!start_tray_with(&guard, &path, spawn).unwrap());
        assert_eq!(started.load(Ordering::SeqCst), 1);
        // A missing lock file means no tray.
        assert!(!lock_held(&dir.path().join("missing")));
    }

    #[test]
    fn wait_confirms_only_after_fixture_holder_releases_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        let holder = held(&path);
        assert!(!wait_for_primary_exit_at(Some(&path), Duration::ZERO));
        assert!(flock(holder, libc::LOCK_UN).unwrap());
        assert!(wait_for_primary_exit_at(Some(&path), Duration::ZERO));
    }

    #[test]
    fn missing_lock_file_cannot_confirm_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing");
        assert!(!wait_for_primary_exit_at(Some(&path), Duration::ZERO));
        assert!(!path.exists(), "waiting must not create a replacement lock");
    }

    #[test]
    fn missing_runtime_cannot_confirm_shutdown_or_start_unguarded() {
        assert!(!wait_for_primary_exit_at(None, Duration::ZERO));
        assert!(hold_role_lock(None, Role::App).is_err());
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(claim(None, &hybrid(), Role::App, tx).is_err());
    }

    #[test]
    fn unavailable_lock_cannot_confirm_shutdown_or_start_unguarded() {
        let dir = tempfile::tempdir().unwrap();
        // Opening a directory read/write deterministically fails even as root.
        let path = dir.path();
        assert!(!wait_for_primary_exit_at(Some(path), Duration::ZERO));
        assert!(hold_role_lock(Some(path), Role::App).is_err());
    }

    #[test]
    fn denied_lock_cannot_confirm_shutdown_or_start_unguarded() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        std::fs::write(&path, "").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o0)).unwrap();
        assert!(!wait_for_primary_exit_at(Some(&path), Duration::ZERO));
        assert!(hold_role_lock(Some(&path), Role::App).is_err());
    }

    #[test]
    fn primary_lock_is_exclusive_and_released() {
        // A second non-blocking attempt on a held lock reports contention, and
        // once the holder's fd closes the lock becomes acquirable again.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mygs-desktop.lock");
        let first = held(&path);
        let second = open_lock_with_create(&path, true).unwrap();
        assert!(
            !try_lock(&second).unwrap(),
            "second attempt must see contention"
        );
        assert!(flock(first, libc::LOCK_UN).unwrap());
        assert!(try_lock(&second).unwrap(), "lock should free after close");
    }

    #[test]
    fn a_symlinked_lock_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let instance = hybrid();
        let target = dir.path().join("elsewhere");
        let _holder = held(&target);
        let link = lock_path(dir.path(), &instance, Role::App);
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(open_lock_with_create(&link, true).is_err());
        assert!(!lock_held(&link), "a link never counts as a running app");
        assert!(hold_role_lock(Some(&link), Role::App).is_err());
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(claim(Some(dir.path()), &instance, Role::App, tx).is_err());
        let code = quit_with(
            Some(dir.path()),
            &instance,
            Role::App,
            &mut Vec::new(),
            |_| panic!("forwarded through a link"),
        );
        assert_eq!(code, 1);
    }

    #[test]
    fn quit_with_a_free_lock_reports_no_instance_and_exit_0() {
        let dir = tempfile::tempdir().unwrap();
        let instance = hybrid();
        drop(held(&lock_path(dir.path(), &instance, Role::App)));
        let mut out = Vec::new();
        let code = quit_with(Some(dir.path()), &instance, Role::App, &mut out, |_| {
            panic!("nothing to forward to")
        });
        assert_eq!(
            (code, out.as_slice()),
            (0, &b"No running MyGS instance.\n"[..])
        );
        // A missing lock file or runtime dir cannot tell, so it fails (API.md).
        let mut out = Vec::new();
        let empty = tempfile::tempdir().unwrap();
        for runtime in [Some(empty.path()), None] {
            let code = quit_with(runtime, &instance, Role::Tray, &mut out, |_| {
                panic!("nothing to forward to")
            });
            assert_eq!(code, 1);
        }
        assert!(out.is_empty());
    }

    #[test]
    fn quit_waits_for_release_then_confirms() {
        let dir = tempfile::tempdir().unwrap();
        let instance = hybrid();
        let holder =
            std::cell::RefCell::new(Some(held(&lock_path(dir.path(), &instance, Role::Tray))));
        let mut out = Vec::new();
        let code = quit_with(Some(dir.path()), &instance, Role::Tray, &mut out, |_| {
            // The running tray receives Quit and exits, releasing its lock.
            holder.borrow_mut().take();
            Ok(())
        });
        assert_eq!(
            (code, out.as_slice()),
            (0, &b"MyGS shutdown confirmed.\n"[..])
        );
        assert!(holder.borrow().is_none(), "forwarded exactly once");
    }

    #[test]
    fn forwarding_runtime_bounds_a_stalled_method() {
        let send = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(())
        };
        assert_eq!(
            forward_until(Instant::now() + Duration::from_millis(10), send),
            Err(Failure::Forward)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn owned_name_that_never_replies_obeys_both_deadlines() {
        for budget in [Duration::from_secs(1), quit_wait(Role::App)] {
            let now = tokio::time::Instant::now();
            let reply = bounded_forward(now + budget, std::future::pending()).await;
            assert_eq!(reply, Err(Failure::Forward));
            assert_eq!(now.elapsed(), budget.min(METHOD_TIMEOUT));
        }
    }

    #[test]
    fn quit_fails_when_forward_fails() {
        let dir = tempfile::tempdir().unwrap();
        let instance = hybrid();
        let _holder = held(&lock_path(dir.path(), &instance, Role::App));
        let mut out = Vec::new();
        let code = quit_with(Some(dir.path()), &instance, Role::App, &mut out, |_| {
            anyhow::bail!("no session bus")
        });
        assert_eq!(code, 1);
        assert!(out.is_empty(), "never confirms a shutdown it did not see");
    }

    #[test]
    fn standalone_and_hybrid_bus_names_differ() {
        let standalone = instance_for(Some(std::ffi::OsStr::new("steam-standalone"))).unwrap();
        assert_eq!(bus_name(&hybrid(), Role::App), "app.mygs.desktop.Instance");
        assert_eq!(
            bus_name(&hybrid(), Role::Tray),
            "app.mygs.desktop.tray.Instance"
        );
        let names = [
            bus_name(&hybrid(), Role::App),
            bus_name(&hybrid(), Role::Tray),
            bus_name(&standalone, Role::App),
            bus_name(&standalone, Role::Tray),
        ];
        for (i, a) in names.iter().enumerate() {
            for b in &names[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert!(quit_wait(Role::Tray) > quit_wait(Role::App));
    }

    #[test]
    #[ignore = "session bus"]
    fn a_second_start_reaches_the_primary_over_the_session_bus() {
        let dir = tempfile::tempdir().unwrap();
        let unique: &'static str =
            Box::leak(format!("app.mygs.test{}", std::process::id()).into_boxed_str());
        let instance = Instance {
            app_id: unique,
            tray_id: unique,
            ..hybrid()
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let Claim::Primary(primary) = claim(Some(dir.path()), &instance, Role::App, tx).unwrap()
        else {
            panic!("no primary")
        };
        assert!(primary._bus.is_some(), "bus name not owned");
        let (tx2, _rx2) = tokio::sync::mpsc::unbounded_channel();
        assert!(matches!(
            claim(Some(dir.path()), &instance, Role::App, tx2).unwrap(),
            Claim::Running
        ));
        let command = Command::Notification("n-1".into());
        forward(&instance, Role::App, &command).unwrap();
        assert_eq!(rx.blocking_recv(), Some(command));
        // An unparseable command is refused and not acted on.
        let connection = zbus::blocking::Connection::session().unwrap();
        assert!(
            connection
                .call_method(
                    Some(bus_name(&instance, Role::App).as_str()),
                    OBJECT_PATH,
                    Some(INTERFACE),
                    "Forward",
                    &("notification:--quit",),
                )
                .is_err()
        );
        assert!(rx.try_recv().is_err());
    }
}
