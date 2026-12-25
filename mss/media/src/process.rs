use super::*;

/// Bounded metadata-only cleanup diagnostics, mirrored to the opt-in recorder.
/// MYGS_CLEANUP_TRACE=1 or MYGS_LOG_LEVEL=detailed also enables stderr; no paths/arguments/secrets logged.
pub fn trace_cleanup_boundary(event: &str) {
    crate::diagnostics::lifecycle_event(
        || serde_json::json!({"stage":"cleanup_boundary","event":event,"pid":std::process::id()}),
    );
    use std::sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    };
    static ENABLED: OnceLock<bool> = OnceLock::new();
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    // `MYGS_LOG_LEVEL=detailed` (the host's `hosting.log_level`) turns every trace on.
    if !*ENABLED.get_or_init(|| {
        std::env::var("MYGS_CLEANUP_TRACE").as_deref() == Ok("1")
            || std::env::var("MYGS_LOG_LEVEL").is_ok_and(|v| v.trim() == "detailed")
    }) || COUNT.fetch_add(1, Ordering::Relaxed) >= 4096
    {
        return;
    }
    if let Some(mono) = crate::diagnostics::monotonic_ns() {
        eprintln!(
            "MYGS_CLEANUP {}",
            serde_json::json!({"event":event,"pid":std::process::id(),"mono_ns":mono})
        );
    }
}

#[derive(Debug, Clone)]
pub struct CommandPlan {
    pub program: String,
    pub args: Vec<String>,
    pub pipewire: Option<std::sync::Arc<PipeWireConnection>>,
}
impl CommandPlan {
    pub fn command(&self) -> Result<Command> {
        anyhow::ensure!(
            self.pipewire.is_none(),
            "owned PipeWire plans require supervised spawn()"
        );
        self.build_command()
    }
    fn build_command(&self) -> Result<Command> {
        let mut c = Command::new(&self.program);
        c.args(&self.args);
        if let Some(connection) = &self.pipewire {
            connection.claim()?;
            connection.configure_child(&mut c);
        }
        Ok(c)
    }
    pub fn spawn(&self) -> Result<OwnedProcess> {
        if let Some(connection) = &self.pipewire {
            connection.target().validate()?;
        }
        let mut c = tokio::process::Command::from(self.build_command()?);
        c.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut process = OwnedProcess::from(
            c.spawn()
                .with_context(|| format!("starting {}", self.program))?,
        );
        process.pipewire = self.pipewire.clone();
        crate::priority::raise_child(process.child.id(), "media process");
        process.guard_owned_source()?;
        Ok(process)
    }
}
/// Owns and kills the child on drop. Call shutdown().await for confirmed reaping.
pub struct OwnedProcess {
    pub(crate) child: Child,
    pub(crate) process_group: Option<i32>,
    pub(crate) auxiliaries: Vec<Child>,
    pub(crate) pipewire: Option<std::sync::Arc<PipeWireConnection>>,
    pub(crate) graph: Option<PrivateMediaGraph>,
    pub(crate) source_guard: Option<OwnedTargetGuard>,
}
/// A lone child: no group, helpers, graph or owned source.
impl From<Child> for OwnedProcess {
    fn from(child: Child) -> Self {
        Self {
            child,
            process_group: None,
            auxiliaries: vec![],
            graph: None,
            source_guard: None,
            pipewire: None,
        }
    }
}
/// An ffplay sink fed through `take_stdin()`.
pub(crate) fn spawn_ffplay(args: impl IntoIterator<Item = &'static str>) -> Result<OwnedProcess> {
    Ok(tokio::process::Command::new("ffplay")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?
        .into())
}
impl OwnedProcess {
    pub(crate) fn guard_owned_source(&mut self) -> Result<()> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        let Some(connection) = &self.pipewire else {
            return Ok(());
        };
        let mut processes = Vec::new();
        for child in std::iter::once(&self.child).chain(&self.auxiliaries) {
            if let Some(pid) = child.id() {
                let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
                if fd < 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
                processes.push(unsafe { OwnedFd::from_raw_fd(fd) });
            }
        }
        self.source_guard = Some(connection.watch_loss(move |_| {
            for process in processes {
                unsafe {
                    libc::syscall(
                        libc::SYS_pidfd_send_signal,
                        process.as_raw_fd(),
                        libc::SIGKILL,
                        std::ptr::null::<libc::siginfo_t>(),
                        0,
                    );
                }
            }
        })?);
        Ok(())
    }
    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }
    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }
    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }
    pub fn try_wait(&mut self) -> Result<Option<std::process::ExitStatus>> {
        if let Some(guard) = &self.source_guard {
            guard.check()?;
        }
        Ok(self.child.try_wait()?)
    }
    /// Signal the owned source group immediately without waiting for media drains.
    /// Idempotent for already-exited processes; shutdown().await still owns reaping
    /// and bounded escalation. This does not transfer child/group ownership.
    pub fn request_shutdown(&mut self) -> Result<()> {
        trace_cleanup_boundary("owned_process.term_requested");
        let signal = |target: i32| -> Result<()> {
            if unsafe { libc::kill(target, libc::SIGTERM) } != 0 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(error.into());
                }
            }
            Ok(())
        };
        if let Some(group) = self.process_group {
            signal(-group)?;
        } else if let Some(pid) = self.child.id() {
            signal(pid as i32)?;
        }
        for child in &self.auxiliaries {
            if let Some(pid) = child.id() {
                signal(pid as i32)?;
            }
        }
        Ok(())
    }
    pub async fn shutdown(&mut self) -> Result<()> {
        trace_cleanup_boundary("owned_process.shutdown_begin");
        self.request_shutdown()?;
        // Give ordinary source processes a chance to flush state. This is process
        // termination, not a substitute for a source-specific Save/Quit command.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let main_done = self.child.try_wait()?.is_some();
            let group_done = self.process_group.is_none_or(|g| {
                (unsafe { libc::kill(-g, 0) }) != 0
                    && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            });
            let mut auxiliaries_done = true;
            for child in &mut self.auxiliaries {
                if child.try_wait()?.is_none() {
                    auxiliaries_done = false;
                }
            }
            if group_done {
                self.process_group = None;
            }
            if main_done && group_done && auxiliaries_done {
                trace_cleanup_boundary("owned_process.shutdown_end");
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Drain a group's descendants even when the leader exited before them.
        if let Some(group) = self.process_group {
            if unsafe { libc::kill(-group, libc::SIGKILL) } != 0 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(error.into());
                }
            }
            self.process_group = None;
        }
        for child in &mut self.auxiliaries {
            if child.try_wait()?.is_none() {
                child.start_kill()?;
            }
            tokio::time::timeout(Duration::from_secs(2), child.wait())
                .await
                .context("auxiliary media process shutdown timed out")??;
        }
        if self.child.try_wait()?.is_none() {
            self.child.start_kill()?;
        }
        tokio::time::timeout(Duration::from_secs(2), self.child.wait())
            .await
            .context("media process shutdown timed out")??;
        trace_cleanup_boundary("owned_process.shutdown_end");
        Ok(())
    }
}
impl Drop for OwnedProcess {
    fn drop(&mut self) {
        self.source_guard.take();
        for child in &mut self.auxiliaries {
            let _ = child.start_kill();
        }
        if let Some(group) = self.process_group {
            unsafe {
                libc::kill(-group, libc::SIGKILL);
            }
        }
        let _ = self.child.start_kill();
        if self.pipewire.is_some() || self.graph.is_some() {
            // A graph/FD cannot be released while a killed child still references
            // it. SIGKILL precedes waitpid; Tokio may already have reaped it.
            for child in self
                .auxiliaries
                .iter_mut()
                .chain(std::iter::once(&mut self.child))
            {
                if let Some(pid) = child.id() {
                    loop {
                        let result = unsafe { libc::waitpid(pid as i32, std::ptr::null_mut(), 0) };
                        if result >= 0
                            || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR)
                        {
                            break;
                        }
                    }
                }
            }
        }
    }
}

/// A bounded step that ran out of time: it may have worked given longer, so it is not a
/// certain failure. Found with `anyhow::Error::is::<TimedOut>()` through any context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimedOut(pub &'static str);
impl std::fmt::Display for TimedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for TimedOut {}

#[cfg(test)]
#[test]
fn helper_drains_large_output_before_exit() {
    let mut command = Command::new("cat");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clients.json");
    let clients = format!("[{}{{}}]", r#"{"index":7,"properties":{}},"#.repeat(80000));
    std::fs::write(&path, &clients).unwrap();
    command
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let out = bounded_output(&mut command, Duration::from_secs(2)).unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, clients.as_bytes());
}

#[cfg(test)]
#[test]
fn draining_still_times_out_a_stalled_helper() {
    let mut command = Command::new("sleep");
    command
        .arg("5")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let error = bounded_output(&mut command, Duration::from_millis(50)).unwrap_err();
    assert!(error.is::<TimedOut>());
}

pub fn bounded_output(c: &mut Command, limit: Duration) -> Result<std::process::Output> {
    use std::os::fd::AsRawFd;
    // The name alone: this text can reach a paired device, which never gets host paths.
    let mut child = c.spawn().with_context(|| {
        let program = std::path::Path::new(c.get_program());
        format!(
            "cannot start {}",
            program.file_name().unwrap_or_default().to_string_lossy()
        )
    })?;
    let deadline = std::time::Instant::now() + limit;
    // A listing can fill either pipe before the helper exits. Drain both while
    // checking the same deadline, even if a helper writes continuously.
    let result = (|| {
        for fd in [
            child.stdout.as_ref().map(AsRawFd::as_raw_fd),
            child.stderr.as_ref().map(AsRawFd::as_raw_fd),
        ]
        .into_iter()
        .flatten()
        {
            // SAFETY: the child owns these pipe readers throughout the call.
            unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                if flags == -1 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) == -1 {
                    return Err(std::io::Error::last_os_error().into());
                }
            }
        }
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        loop {
            let status = child.try_wait()?;
            let read = drain_pipe(&mut child.stdout, &mut stdout)?
                + drain_pipe(&mut child.stderr, &mut stderr)?;
            if read == 0
                && let Some(status) = status
            {
                return Ok(std::process::Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            if std::time::Instant::now() >= deadline {
                return Err(TimedOut("media helper command timed out").into());
            }
            if read == 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn drain_pipe(
    pipe: &mut Option<impl std::io::Read>,
    output: &mut Vec<u8>,
) -> std::io::Result<usize> {
    use std::io::{ErrorKind, Read};
    let Some(pipe) = pipe else { return Ok(0) };
    let before = output.len();
    match pipe.take(1024 * 1024).read_to_end(output) {
        Err(e) if e.kind() != ErrorKind::WouldBlock => Err(e),
        _ => Ok(output.len() - before),
    }
}

#[cfg(test)]
#[test]
fn a_missing_helper_is_named_without_its_path() {
    let error = bounded_output(
        &mut Command::new("/nonexistent-mygs-dir/mygs-missing-tool"),
        Duration::from_secs(1),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "cannot start mygs-missing-tool");
    assert!(format!("{error:#}").contains("os error 2"));
}

#[cfg(test)]
mod shutdown_request_tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn cancelled_shutdown_preserves_process_group_ownership() {
        let mut command = tokio::process::Command::new("/bin/sh");
        command
            .args(["-c", "trap '' TERM; printf READY; exec sleep 30"])
            .process_group(0)
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        let child = command.spawn().unwrap();
        let group = child.id().unwrap() as i32;
        let mut owned = OwnedProcess::from(child);
        owned.process_group = Some(group);
        let mut ready = [0u8; 5];
        tokio::time::timeout(
            Duration::from_secs(2),
            owned.take_stdout().unwrap().read_exact(&mut ready),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(&ready, b"READY");

        let mut shutdown = Box::pin(owned.shutdown());
        std::future::poll_fn(|cx| {
            assert!(std::future::Future::poll(shutdown.as_mut(), cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        drop(shutdown);

        assert_eq!(owned.process_group, Some(group));
    }

    #[tokio::test]
    async fn immediate_request_signals_owned_group_preserves_reaping_and_other_processes() {
        let directory = tempfile::tempdir().unwrap();
        let flushed = directory.path().join("term-observed");
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args(["-c", "trap 'printf cleaned >\"$1\"; exit 0' TERM; printf READY; while :; do sleep 1; done", "mygs-test"])
            .arg(&flushed).process_group(0).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        let child = command.spawn().unwrap();
        let group = child.id().unwrap() as i32;
        let mut owned = OwnedProcess::from(child);
        owned.process_group = Some(group);
        let mut stdout = owned.take_stdout().unwrap();
        let mut ready = [0u8; 5];
        tokio::time::timeout(Duration::from_secs(2), stdout.read_exact(&mut ready))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&ready, b"READY");
        let mut sentinel = CommandPlan {
            pipewire: None,
            program: "/bin/sleep".into(),
            args: vec!["30".into()],
        }
        .spawn()
        .unwrap();
        let began = std::time::Instant::now();
        owned.request_shutdown().unwrap();
        owned.request_shutdown().unwrap();
        assert!(
            began.elapsed() < Duration::from_millis(100),
            "request unexpectedly waited for process exit"
        );
        assert_eq!(
            owned.process_group,
            Some(group),
            "request must retain ownership for later group cleanup"
        );
        tokio::time::timeout(Duration::from_secs(3), owned.shutdown())
            .await
            .unwrap()
            .unwrap();
        assert!(owned.try_wait().unwrap().is_some());
        assert_eq!(std::fs::read(flushed).unwrap(), b"cleaned");
        assert!(
            sentinel.try_wait().unwrap().is_none(),
            "unowned process must remain alive"
        );
        sentinel.shutdown().await.unwrap();
        owned.request_shutdown().unwrap(); // reaped/absent group is idempotent
    }
}
