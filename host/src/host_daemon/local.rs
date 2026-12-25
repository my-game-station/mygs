//! Local play (legacy-host-contract 2.5): `start-local-game` spawns
//! `myhost local-launch <profile>/local <api.sock> <lock> <uuid> <game> <host pid> [target]`
//! and waits for the `spawned` runtime state; `stop-game` terminates that process.
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

const STDERR_TAIL: usize = 8192;

#[derive(Default)]
struct Inner {
    id: String,
    title: String,
    error: String,
    pid: Option<u32>,
    birth: Option<String>,
    pidfd: Option<OwnedFd>,
    stopping: bool,
    /// The game ended; its launcher still clears up.
    closing: bool,
    /// Bumped when the current launch's launcher exits.
    exits: u64,
    /// Bumped by every `spawn`; an exit handler only touches its own launch's state.
    generation: u64,
    /// The launcher's stage, announced stages and note (UI-LaunchStrip).
    tracker: crate::launch_progress::Tracker,
    /// The launcher prepared the game offline.
    offline: bool,
    controller_profile: Option<myinput::mapping::Profile>,
}

impl Inner {
    fn progress(&mut self, progress: mygs_library::log::LaunchProgress) {
        if progress == mygs_library::log::LaunchProgress::Offline {
            self.offline = true;
        }
        self.tracker.apply(progress, tokio::time::Instant::now());
    }
}

/// The local game the host launched, if any.
///
/// Lock order: `inner` is a leaf lock. Nothing else (in particular the admission mutex) is
/// taken while `inner` is held, and callers never take `inner` while holding admission.
#[derive(Default)]
pub struct LocalPlay {
    inner: Mutex<Inner>,
    exited: Notify,
}

pub struct Snapshot {
    pub generation: u64,
    pub id: String,
    pub title: String,
    pub error: String,
    pub process_running: bool,
    pub stage: Option<&'static str>,
    pub stages: Vec<&'static str>,
    /// `slow` or `repeat`, decided here from the launcher's stage lines.
    pub note: Option<&'static str>,
    pub offline: bool,
}

impl LocalPlay {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn snapshot(&self) -> Snapshot {
        let i = self.lock();
        Snapshot {
            generation: i.generation,
            id: i.id.clone(),
            title: i.title.clone(),
            error: i.error.clone(),
            process_running: i.pid.is_some(),
            stage: i.tracker.stage(),
            stages: i.tracker.stages().to_vec(),
            note: i
                .tracker
                .note(tokio::time::Instant::now())
                .map(crate::launch_progress::Note::code),
            offline: i.offline,
        }
    }

    /// Identify the resolving launcher using the PID from its Unix socket credentials.
    pub(super) fn generation_for(&self, game: &str, peer_pid: Option<u32>) -> Option<u64> {
        let inner = self.lock();
        (inner.pid.is_some() && inner.pid == peer_pid && inner.id == game)
            .then_some(inner.generation)
    }

    pub(super) fn set_controller_profile(
        &self,
        generation: u64,
        profile: Option<&myinput::mapping::Profile>,
    ) {
        let mut inner = self.lock();
        if inner.generation == generation && inner.pid.is_some() {
            inner.controller_profile = profile.cloned();
        }
    }

    pub(super) fn controller_profile(&self, game: &str) -> Option<myinput::mapping::Profile> {
        let inner = self.lock();
        if inner.pid.is_some() && inner.id == game {
            inner.controller_profile.clone()
        } else {
            None
        }
    }

    /// MyGS is stopping the local game (Close game), so its end is a close through MyGS.
    pub fn stopping(&self) -> bool {
        self.lock().stopping
    }

    /// The game ended, or MyGS closes it: what is left is its launcher clearing up.
    pub fn closing(&self) -> bool {
        self.lock().closing
    }

    pub(super) fn set_closing(&self, generation: u64, closing: bool) {
        let mut inner = self.lock();
        if inner.generation == generation {
            inner.closing = closing;
        }
    }

    pub fn process_running(&self) -> bool {
        self.lock().pid.is_some()
    }

    /// The launcher's pid while it runs `game` (a take-over looks below it).
    pub(super) fn launcher_for(&self, game: &str) -> Option<u32> {
        let inner = self.lock();
        inner.pid.filter(|_| inner.id == game && !inner.stopping)
    }

    /// Spawn the launcher and keep watching it. `blocked` tells the exit handler whether
    /// ownership cleanup is still incomplete (then id and title stay).
    pub fn spawn(
        self: &Arc<Self>,
        backend: &Path,
        runtime: &Path,
        args: Vec<std::ffi::OsString>,
        id: &str,
        title: &str,
        blocked: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<u64, String> {
        let mut command = std::process::Command::new(backend);
        command
            .args(&args)
            .current_dir("/")
            // A pinned test host's launcher stays pinned; empty otherwise.
            .envs(mygs_library::home::pinned_env())
            .env("XDG_RUNTIME_DIR", runtime)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        // The launcher gets SIGTERM when the host dies, so none outlives it (a graceful stop
        // terminates it first). Spawned from the long-lived spawner thread (`mygs_library::spawner`).
        unsafe {
            command.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = mygs_library::spawner::spawn(command).map_err(|e| e.to_string())?;
        // Open while Child is unreaped. The descriptor cannot target a later process
        // that reuses the launcher's PID after its wait thread has reaped it.
        let pidfd = process_fd(child.id());
        let birth = crate::launch_resolver::process_start(child.id()).ok();
        let (baseline, generation) = {
            let mut i = self.lock();
            let generation = i.generation + 1;
            *i = Inner {
                id: id.into(),
                title: title.into(),
                pid: Some(child.id()),
                birth,
                pidfd,
                exits: i.exits,
                generation,
                ..Inner::default()
            };
            (i.exits, generation)
        };
        let me = self.clone();
        let reader = self.clone();
        let stderr = child.stderr.take();
        // The wait and the stderr read block until the launcher (or a grandchild holding the
        // pipe) goes away. They run on detached threads, not the blocking pool, so dropping
        // the runtime at exit never waits for them.
        let (status_tx, status_rx) = tokio::sync::oneshot::channel();
        let (tail_tx, tail_rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let _ = status_tx.send(child.wait());
        });
        std::thread::spawn(move || {
            // The tail keeps the last STDERR_TAIL bytes.
            let mut tail = Vec::<u8>::new();
            let mut pending = Vec::<u8>::new();
            let mut log_failed = false;
            if let Some(mut stderr) = stderr {
                let mut chunk = [0u8; 4096];
                while let Ok(n) = std::io::Read::read(&mut stderr, &mut chunk) {
                    if n == 0 {
                        break;
                    }
                    for &byte in &chunk[..n] {
                        if byte != b'\n' && pending.len() < 4095 {
                            pending.push(byte);
                        }
                        if byte == b'\n' {
                            let text = String::from_utf8_lossy(&pending);
                            let diagnostic =
                                text.as_bytes().get(4) == Some(&b'-') && text.contains(" myhost[");
                            if diagnostic
                                && let Some(progress) =
                                    mygs_library::log::parse_launch_progress(&text)
                            {
                                let mut i = reader.lock();
                                if i.generation == generation {
                                    i.progress(progress);
                                }
                            }
                            if diagnostic {
                                use std::io::Write;
                                // The owned launcher already redacts and bounds its MyGS lines.
                                // Write the whole line once, preserving its stage timestamp.
                                let mut line = mygs_library::log::redact(&text).into_owned();
                                line.push('\n');
                                if !log_failed {
                                    log_failed = std::io::stderr()
                                        .lock()
                                        .write_all(line.as_bytes())
                                        .is_err();
                                }
                            } else {
                                mygs_library::log::line("local-launch", &text);
                            }
                            // Structured diagnostics are local logs, not user-facing failure text.
                            if !diagnostic {
                                tail.extend_from_slice(&pending);
                                tail.push(b'\n');
                                let excess = tail.len().saturating_sub(STDERR_TAIL);
                                tail.drain(..excess);
                            }
                            pending.clear();
                        }
                    }
                }
            }
            if !pending.is_empty() {
                mygs_library::log::line("local-launch", &String::from_utf8_lossy(&pending));
                tail.extend_from_slice(&pending);
                let excess = tail.len().saturating_sub(STDERR_TAIL);
                tail.drain(..excess);
            }
            let _ = tail_tx.send(tail);
        });
        tokio::spawn(async move {
            let (status, tail) = tokio::join!(status_rx, tail_rx);
            let status = status.ok().and_then(Result::ok);
            let tail = String::from_utf8_lossy(&tail.unwrap_or_default())
                .trim()
                .to_owned();
            let success = status.is_some_and(|s| s.success());
            // Before taking `inner`: `blocked` takes the admission lock (see the lock order).
            // It probes files, so it runs on the blocking pool.
            let blocked = tokio::task::spawn_blocking(move || blocked())
                .await
                .unwrap_or(false);
            {
                let mut i = me.lock();
                if i.generation != generation {
                    // A newer launch owns the state now.
                    return;
                }
                i.pid = None;
                i.pidfd = None;
                i.birth = None;
                i.tracker = Default::default();
                i.offline = false;
                let stopped_by_owner = i.stopping;
                i.stopping = false;
                i.closing = false;
                i.exits += 1;
                // A stop that outran its wait but then finished cleanly is no failure.
                if stopped_by_owner && success && i.error == DEADLINE {
                    i.error.clear();
                }
                if !success && !stopped_by_owner && i.error.is_empty() {
                    i.error = if tail.is_empty() {
                        "Local game exited unsuccessfully.".into()
                    } else {
                        tail
                    };
                }
                if blocked && i.error.is_empty() {
                    i.error = "Game ownership cleanup is not complete.".into();
                }
                if !blocked {
                    i.id.clear();
                    i.title.clear();
                }
            }
            me.exited.notify_waiters();
        });
        Ok(baseline)
    }

    /// Reply to a modern local launch as soon as the authenticated preparation phase
    /// begins. The host keeps monitoring it after this control request is complete.
    pub async fn wait_started_or_preparing(
        &self,
        exits: u64,
        deadline: Duration,
        spawned: impl Fn() -> bool,
        preparing: impl Fn() -> bool,
    ) -> Result<bool, String> {
        match tokio::time::timeout(deadline, async {
            loop {
                if spawned() {
                    return Ok(false);
                }
                if self.lock().exits != exits {
                    let error = self.lock().error.clone();
                    return Err(if error.is_empty() {
                        "Local preparation ended before launch.".into()
                    } else {
                        error
                    });
                }
                if preparing() {
                    return Ok(true);
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        {
            Ok(result) => result,
            Err(_) => Err(self.deadline_passed(exits)),
        }
    }
    /// Wait until `spawned` holds or the launcher (started at `exits`, from `spawn`) exits,
    /// at most `deadline`.
    pub async fn wait_spawned(
        &self,
        exits: u64,
        deadline: Duration,
        spawned: impl Fn() -> bool,
    ) -> Result<(), String> {
        let wait = async {
            loop {
                let notified = self.exited.notified();
                // `spawned` first: a game that already ran and ended still spawned.
                if spawned() {
                    return Ok(());
                }
                if self.lock().exits != exits {
                    let error = self.lock().error.clone();
                    return Err(if error.is_empty() {
                        "Local game exited unsuccessfully.".into()
                    } else {
                        error
                    });
                }
                tokio::select! {
                    _ = notified => {},
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {},
                }
            }
        };
        match tokio::time::timeout(deadline, wait).await {
            Ok(result) => result,
            Err(_) => Err(self.deadline_passed(exits)),
        }
    }

    fn deadline_passed(&self, exits: u64) -> String {
        let message = DEADLINE.to_string();
        let mut i = self.lock();
        // A newer launcher can start after the old one exits, even if this wait is still pending.
        if i.exits == exits {
            i.error = message.clone();
            // Never force-kill the ownership guard or clear unknown ownership.
            signal_owned(&i);
        }
        message
    }

    /// `stop-game` for a local game: SIGTERM the launcher and wait for its exit.
    /// `None` when no launcher runs.
    pub async fn stop(&self, deadline: Duration) -> Option<Result<(), String>> {
        self.stop_or_join(deadline, false).await
    }

    /// Stop the launcher; with `join`, a stop already in flight is waited for instead of
    /// refused.
    async fn stop_or_join(&self, deadline: Duration, join: bool) -> Option<Result<(), String>> {
        let exits = {
            let mut i = self.lock();
            i.pid?;
            if i.stopping && !join {
                return Some(Err("Local game is already stopping.".into()));
            }
            if !i.stopping {
                i.stopping = true;
                if !signal_owned(&i)
                    && i.birth.as_deref().is_some_and(|birth| {
                        crate::launch_resolver::process_start(i.pid.unwrap())
                            .ok()
                            .as_deref()
                            == Some(birth)
                    })
                {
                    i.stopping = false;
                    return Some(Err("Cannot signal the owned local launcher safely.".into()));
                }
            }
            i.exits
        };
        let wait = async {
            loop {
                let notified = self.exited.notified();
                if self.lock().exits != exits {
                    return;
                }
                tokio::select! {
                    _ = notified => {},
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {},
                }
            }
        };
        Some(match tokio::time::timeout(deadline, wait).await {
            Ok(()) => {
                let error = self.lock().error.clone();
                if error.is_empty() { Ok(()) } else { Err(error) }
            }
            Err(_) => Err(self.deadline_passed(exits)),
        })
    }

    /// Shutdown: terminate the launcher (if any), or join a `stop-game` in flight, and wait
    /// up to `deadline` for its exit.
    pub async fn terminate(&self, deadline: Duration) {
        let _ = self.stop_or_join(deadline, true).await;
    }
}

const DEADLINE: &str = "Local game did not finish its launch/cleanup before the deadline.";

fn process_fd(pid: u32) -> Option<OwnedFd> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd as i32) })
}
fn signal_owned(inner: &Inner) -> bool {
    let (Some(pid), Some(birth), Some(fd)) =
        (inner.pid, inner.birth.as_deref(), inner.pidfd.as_ref())
    else {
        return false;
    };
    if crate::launch_resolver::process_start(pid).ok().as_deref() != Some(birth) {
        return false;
    }
    // There is deliberately no numeric-PID fallback when pidfd is unavailable.
    unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd.as_raw_fd(),
            libc::SIGTERM,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        ) == 0
    }
}

/// Read `<profile>/local/identity`, creating it (a new lowercase UUID, 0600) when empty.
pub fn local_identity(profile: &Path) -> Result<String, String> {
    use std::io::{Read, Write};
    let dir = profile.join("local");
    super::wire::prepare_dir(&dir).map_err(|e| format!("{e:#}"))?;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join("identity"))
        .map_err(|_| "Cannot open local host identity.".to_string())?;
    let meta = file
        .metadata()
        .map_err(|_| "Unsafe local host identity.".to_string())?;
    if !meta.is_file()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o077 != 0
        || meta.len() > 36
    {
        return Err("Unsafe local host identity.".into());
    }
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|_| "Invalid local host identity.".to_string())?;
    if text.is_empty() {
        text = new_uuid().map_err(|e| e.to_string())?;
        file.write_all(text.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|_| "Invalid local host identity.".to_string())?;
    }
    if !crate::feature::is_uuid(&text) {
        return Err("Invalid local host identity.".into());
    }
    Ok(text)
}

fn new_uuid() -> std::io::Result<String> {
    use std::io::Read;
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    ))
}

/// The guard holds the lifetime lock exclusively while a game runs (a shared probe fails).
/// The probe itself holds a shared lock for an instant; a guard's `LOCK_EX | LOCK_NB` in that
/// window (after the caller's "no reservation" read) fails once, which surfaces as a
/// retryable `host-busy`. The Qt daemon probed the same way.
pub fn lifetime_lock_held(lock: &Path) -> bool {
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(lock)
    else {
        return false;
    };
    let held = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } != 0;
    if !held {
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
    }
    held
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn stale_process_identity_never_signals_a_replacement() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let mut inner = super::Inner {
            pid: Some(child.id()),
            birth: Some("not-the-owned-process".into()),
            pidfd: super::process_fd(child.id()),
            ..Default::default()
        };
        assert!(!super::signal_owned(&inner));
        assert!(child.try_wait().unwrap().is_none());
        inner.birth = crate::launch_resolver::process_start(child.id()).ok();
        assert!(super::signal_owned(&inner));
        child.wait().unwrap();
    }

    /// An older launcher's exit must not clear a newer launch's state.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_old_exit_leaves_a_newer_launch_tracked() {
        let local = Arc::new(super::LocalPlay::default());
        let never: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);
        let sh = std::path::Path::new("/bin/sh");
        let run = |cmd: &str| vec!["-c".into(), cmd.into()];
        local
            .spawn(
                sh,
                std::path::Path::new("/"),
                run("sleep 0.2"),
                "old",
                "Old",
                never.clone(),
            )
            .unwrap();
        local
            .spawn(
                sh,
                std::path::Path::new("/"),
                run("sleep 30"),
                "new",
                "New",
                never,
            )
            .unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        let s = local.snapshot();
        assert!(
            s.process_running && s.id == "new" && s.title == "New",
            "{} {}",
            s.id,
            s.process_running
        );
        assert_eq!(local.stop(Duration::from_secs(5)).await, Some(Ok(())));
    }

    /// The launcher's stage lines reach the status; a stage never moves backwards.
    #[tokio::test(flavor = "multi_thread")]
    async fn launcher_stage_lines_advance_the_snapshot_only_forwards() {
        let local = Arc::new(super::LocalPlay::default());
        let never: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);
        let line = |message: &str| {
            format!("echo '2026-11-12T00:00:00.000Z myhost[1] launch-progress {message}' >&2")
        };
        let script = [
            line("stages=checking,syncing_saves,starting_game,playing"),
            line("stage=checking"),
            line("stage=syncing_saves"),
            line("stage=checking"),
            // The note is decided here; one the launcher writes is not taken.
            line("note=slow"),
            line("offline"),
            "sleep 30".into(),
        ]
        .join("; ");
        local
            .spawn(
                std::path::Path::new("/bin/sh"),
                std::path::Path::new("/"),
                vec!["-c".into(), script.into()],
                "game",
                "Game",
                never,
            )
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while local.snapshot().stage != Some("syncing_saves") {
            assert!(std::time::Instant::now() < deadline, "stage never arrived");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        let s = local.snapshot();
        assert_eq!(s.stage, Some("syncing_saves"));
        assert_eq!(s.note, Some("repeat"), "an earlier stage again is a repeat");
        assert!(s.offline, "an offline Epic launch says so");
        assert_eq!(
            s.stages,
            vec!["checking", "syncing_saves", "starting_game", "playing"]
        );
        assert_eq!(local.stop(Duration::from_secs(5)).await, Some(Ok(())));
        let s = local.snapshot();
        assert_eq!((s.stage, s.note), (None, None), "a new launch starts clean");
    }

    /// A stop whose wait ran out does not leave an error once the launcher exits cleanly.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stop_that_outlives_its_deadline_clears_the_error_on_a_clean_exit() {
        let local = Arc::new(super::LocalPlay::default());
        let never: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);
        // Cleanup after TERM takes longer than the stop waits, then succeeds.
        local
            .spawn(
                std::path::Path::new("/bin/sh"),
                std::path::Path::new("/"),
                vec![
                    "-c".into(),
                    "trap 'sleep 0.5; exit 0' TERM; while :; do sleep 0.05; done".into(),
                ],
                "game",
                "Game",
                never,
            )
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            local.stop(Duration::from_millis(100)).await,
            Some(Err(super::DEADLINE.into()))
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while local.snapshot().process_running {
            assert!(
                std::time::Instant::now() < deadline,
                "launcher never exited"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(local.snapshot().error, "");
    }

    #[test]
    fn identity_is_created_once_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        let id = super::local_identity(dir.path()).unwrap();
        assert!(crate::feature::is_uuid(&id), "{id}");
        assert_eq!(super::local_identity(dir.path()).unwrap(), id);
        std::fs::write(dir.path().join("local/identity"), "NOT-A-UUID").unwrap();
        assert_eq!(
            super::local_identity(dir.path()).unwrap_err(),
            "Invalid local host identity."
        );
    }
}

#[cfg(test)]
#[test]
fn controller_layouts_local_profile_belongs_to_its_launch_generation() {
    let local = LocalPlay::default();
    *local.lock() = Inner {
        id: "game".into(),
        generation: 2,
        pid: Some(1),
        ..Inner::default()
    };
    let profile = myinput::mapping::Profile::keyboard_and_mouse();
    local.set_controller_profile(1, Some(&profile));
    assert_eq!(local.controller_profile("game"), None);
    local.set_controller_profile(2, Some(&profile));
    assert_eq!(local.controller_profile("game"), Some(profile));
    assert_eq!(local.controller_profile("other"), None);
    local.lock().pid = None;
    assert_eq!(local.controller_profile("game"), None);
}
