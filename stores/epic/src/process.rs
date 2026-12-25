use crate::{
    files::{JSON_LIMIT, secure_tree},
    progress::{Reading, parse_progress},
    types::EpicLaunchError,
};
use anyhow::{Context, Result, bail, ensure};
use mygs_library::log::{CaptureLimits, CaptureLog};
use std::{
    collections::VecDeque,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::{mpsc, watch},
};

pub(crate) fn executable(path: &Path) -> Result<PathBuf> {
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        ensure!(
            path.components().count() == 1,
            "Executable path must be absolute or a command name"
        );
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(path))
            .find(|p| is_executable(p))
            // The store contract code environment-required depends on this text (contract.rs `classify`).
            .context("Legendary is not installed. Install Legendary separately and select its executable in Epic settings")?
    };
    ensure!(
        is_executable(&candidate),
        "The selected executable is missing or cannot be executed"
    );
    Ok(candidate)
}

pub(crate) fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

struct ProcessGroup {
    id: Option<u32>,
    keepalive: Option<OwnedFd>,
}

impl ProcessGroup {
    fn new() -> Result<Self> {
        let mut fds = [-1; 2];
        ensure!(
            unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } == 0,
            "Could not create the Epic process ownership pipe"
        );
        let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        let read_fd = read.as_raw_fd();
        let write_fd = write.as_raw_fd();
        let mut ready_fds = [-1; 2];
        ensure!(
            unsafe { libc::pipe2(ready_fds.as_mut_ptr(), libc::O_CLOEXEC) } == 0,
            "Could not create the Epic guardian readiness pipe"
        );
        let ready_read = unsafe { OwnedFd::from_raw_fd(ready_fds[0]) };
        let ready_write = unsafe { OwnedFd::from_raw_fd(ready_fds[1]) };
        let ready_read_fd = ready_read.as_raw_fd();
        let ready_write_fd = ready_write.as_raw_fd();
        let mut limit = std::mem::MaybeUninit::<libc::rlimit>::uninit();
        ensure!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, limit.as_mut_ptr()) } == 0,
            "Could not inspect the Epic process file descriptor limit"
        );
        let limit = unsafe { limit.assume_init() }
            .rlim_max
            .min(i32::MAX as libc::rlim_t) as i32;
        let pid = unsafe { libc::fork() };
        ensure!(pid >= 0, "Could not create the Epic process guardian");
        if pid == 0 {
            // After fork from a multithreaded host, this child must not touch
            // Rust allocation, locks, destructors or the Tokio runtime. All
            // operations below are async-signal-safe syscalls; _exit is final.
            unsafe {
                // Graceful signals address the whole owned process group.
                // Its guardian must keep watching MyGS until final KILL/EOF.
                libc::signal(libc::SIGINT, libc::SIG_IGN);
                libc::signal(libc::SIGTERM, libc::SIG_IGN);
                libc::close(write_fd);
                libc::close(ready_read_fd);
                if libc::setpgid(0, 0) != 0 {
                    libc::_exit(127);
                }
                let ready = 1u8;
                if libc::write(ready_write_fd, (&ready as *const u8).cast(), 1) != 1 {
                    libc::_exit(127);
                }
                libc::close(ready_write_fd);
                // Do not retain the host's files or other guardians' pipe
                // writers. Such inherited writers delay EOF after owner death.
                let lower = if read_fd > 0 {
                    libc::syscall(libc::SYS_close_range, 0u32, (read_fd - 1) as u32, 0u32)
                } else {
                    0
                };
                let upper =
                    libc::syscall(libc::SYS_close_range, (read_fd + 1) as u32, u32::MAX, 0u32);
                if lower < 0 || upper < 0 {
                    // Older kernels lack close_range. No allocation or library
                    // enumeration is allowed after this multithreaded fork.
                    for fd in 0..limit {
                        if fd != read_fd {
                            libc::close(fd);
                        }
                    }
                }
                let own_pid = libc::getpid();
                let mut byte = 0u8;
                loop {
                    let result = libc::read(read_fd, (&mut byte as *mut u8).cast(), 1);
                    if result < 0 && *libc::__errno_location() == libc::EINTR {
                        continue;
                    }
                    if result <= 0 {
                        // EOF means the owning MyGS process has exited, including
                        // SIGKILL. Kill this group: guardian, helper and workers.
                        libc::kill(-own_pid, libc::SIGKILL);
                        libc::_exit(0);
                    }
                }
            }
        }
        drop(read);
        drop(ready_write);
        // Establish the group synchronously, before a helper can join it.
        if unsafe { libc::setpgid(pid, pid) } != 0 {
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
            reap_watchdog(pid);
            bail!("Could not establish the Epic process guardian group");
        }
        let mut ready = 0u8;
        loop {
            let received = unsafe { libc::read(ready_read_fd, (&mut ready as *mut u8).cast(), 1) };
            if received == 1 && ready == 1 {
                break;
            }
            if received < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
            reap_watchdog(pid);
            bail!("Epic process guardian did not become ready");
        }
        Ok(Self {
            id: Some(pid as u32),
            keepalive: Some(write),
        })
    }

    fn signal(&self, signal: i32) {
        if let Some(pid) = self.id {
            unsafe {
                libc::kill(-(pid as i32), signal);
            }
        }
    }

    async fn wait_for_workers(&self, child: &mut tokio::process::Child, grace: Duration) -> bool {
        let Some(group) = self.id else {
            return true;
        };
        let deadline = tokio::time::Instant::now() + grace;
        loop {
            let _ = child.try_wait();
            if !group_has_workers(group) {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn terminate(&mut self) -> Option<i32> {
        let pid = self.id.take()? as i32;
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
        self.keepalive.take();
        Some(pid)
    }
}

fn group_has_workers(group: u32) -> bool {
    // A downloader manager may outlive its top-level helper while checkpointing.
    // Check the owned group rather than releasing its slot after only that
    // helper exits. Ignore the guardian itself and already stopped zombies.
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return true;
    };
    processes.flatten().any(|process| {
        let Ok(pid) = process.file_name().to_string_lossy().parse::<u32>() else {
            return false;
        };
        if pid == group {
            return false;
        }
        let Ok(stat) = std::fs::read_to_string(process.path().join("stat")) else {
            return false;
        };
        let Some((_, fields)) = stat.rsplit_once(')') else {
            return false;
        };
        let mut fields = fields.split_whitespace();
        let state = fields.next();
        fields.next(); // parent PID
        let process_group = fields.next().and_then(|value| value.parse::<u32>().ok());
        !matches!(state, Some("Z" | "X")) && process_group == Some(group)
    })
}

fn reap_watchdog(pid: i32) {
    let mut status = 0;
    while unsafe { libc::waitpid(pid, &mut status, 0) } < 0 {
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            break;
        }
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if let Some(pid) = self.terminate() {
            // Drop also runs when a request future is aborted. A tiny detached
            // reaper prevents zombies without blocking the runtime's shutdown.
            if std::thread::Builder::new()
                .name("mygs-epic-reap".into())
                .spawn(move || reap_watchdog(pid))
                .is_err()
            {
                // The guardian is blocked only on its pipe and has received
                // SIGKILL, so this fallback cannot wait on helper I/O.
                reap_watchdog(pid);
            }
        }
    }
}

/// Which versions `download-saves` gave whole. It names each one before it, goes on after a
/// broken one and ends well, so its error lines count for the version they follow.
#[derive(Default)]
struct SavesGiven {
    current: Option<String>,
    whole: std::collections::BTreeSet<String>,
    finished: bool,
}
impl SavesGiven {
    fn observe(&mut self, text: &str) {
        let version = text
            .strip_prefix("[Core] INFO: Downloading \"")
            .and_then(|rest| rest.strip_suffix("\"..."))
            .and_then(|path| path.rsplit_once("/manifests/"));
        if let Some((_, version)) = version {
            self.whole.insert(version.into());
            self.current = Some(version.into());
        } else if text.contains("Successfully completed savegame download") {
            self.finished = true;
        } else if let Some(current) = &self.current
            && (diagnostic_failure(text) || text.contains("] WARNING:"))
        {
            self.whole.remove(current);
        }
    }
}

#[derive(Default)]
struct Drained {
    saves: SavesGiven,
    bytes: Vec<u8>,
    overflow: bool,
    failed: bool,
    verification_failed: bool,
    installation_finished: bool,
    third_party_store_required: bool,
    memory_required: Option<SharedMemoryRetry>,
    tail: VecDeque<String>,
}
impl Drained {
    async fn observe(
        &mut self,
        bytes: &[u8],
        retain: bool,
        progress: Option<&mpsc::Sender<Reading>>,
        capture: &mut Option<CaptureLog>,
    ) {
        if bytes.is_empty() || (retain && progress.is_none()) {
            return;
        }
        if let Some(reading) = parse_progress(bytes) {
            if let Some(progress) = progress
                && reading != Reading::Other
            {
                let _ = progress.send(reading).await;
            }
            return;
        }
        if retain {
            return;
        }
        if let Ok(text) = std::str::from_utf8(bytes) {
            self.saves.observe(text);
            let diagnostic = text
                .strip_prefix('[')
                .and_then(|line| line.split_once("] "))
                .map_or(text, |(_, message)| message);
            let finding = diagnostic.strip_prefix("ERROR: ").is_some_and(|message| {
                message.starts_with("File is missing:")
                    || message.starts_with("File does not match hash:")
                    || message.starts_with("Verification failed, ")
            });
            self.verification_failed |= finding;
            self.failed |= diagnostic_failure(text) && !finding;
            self.installation_finished |=
                text.starts_with("[cli] INFO: Finished installation process");
            self.third_party_store_required |=
                text.contains("has to be installed via a third-party store");
        }
        if let Some(capture) = capture {
            let text = String::from_utf8_lossy(bytes);
            if let Some(retry) = SharedMemoryRetry::parse(&text) {
                self.memory_required = Some(retry);
            }
            capture.push(&text);
            // Store only redacted diagnostics, and bound even a child's last line.
            let text = mygs_library::log::redact(&text);
            let mut end = text.len().min(300);
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            if self.tail.len() == 50 {
                self.tail.pop_front();
            }
            self.tail.push_back(text[..end].to_owned());
        }
    }
}

/// Pipes are always drained; only bounded stdout and a redacted stderr tail survive.
async fn drain<R: AsyncRead + Unpin>(
    mut reader: R,
    retain: bool,
    progress: Option<mpsc::Sender<Reading>>,
    mut capture: Option<CaptureLog>,
) -> Drained {
    let mut output = Drained::default();
    let mut total = 0usize;
    let mut block = [0u8; 8192];
    let mut line = Vec::new();
    loop {
        let n = match reader.read(&mut block).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        total = total.saturating_add(n);
        if retain && output.bytes.len() < JSON_LIMIT as usize {
            let keep = n.min(JSON_LIMIT as usize - output.bytes.len());
            output.bytes.extend_from_slice(&block[..keep]);
        }
        for &byte in &block[..n] {
            if byte == b'\n' || byte == b'\r' {
                output
                    .observe(&line, retain, progress.as_ref(), &mut capture)
                    .await;
                line.clear();
            } else if line.len() < 4096 {
                line.push(byte);
            }
        }
    }
    output
        .observe(&line, retain, progress.as_ref(), &mut capture)
        .await;
    if let Some(capture) = &mut capture {
        capture.finish();
    }
    output.overflow = total > JSON_LIMIT as usize;
    output
}

// Messages are matched against the pinned Legendary 0.21.1 CLI/core interface;
// see the pinned source references in this crate's README. No upstream code is used.
fn launch_error(tail: &VecDeque<String>) -> EpicLaunchError {
    let text = tail
        .iter()
        .map(|line| line.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("\n");
    if text.contains("game is out of date") {
        EpicLaunchError::UpdateRequired
    } else if text.contains("http request for login failed")
        || text.contains("connectionerror")
        || text.contains("connection error")
        || text.contains("connecttimeout")
        || text.contains("readtimeout")
        || text.contains("failed to establish a new connection")
        || text.contains("name resolution")
    {
        // Login emits a generic failure after a network error, so this goes first.
        EpicLaunchError::Network
    } else if text.contains("no saved credentials")
        || text.contains("stored credentials are no longer valid")
        || text.contains("invalidcredentialserror")
        || text.contains("invalid_grant")
        || text.contains("login failed, cannot continue")
    {
        EpicLaunchError::SessionRequired
    } else {
        EpicLaunchError::Other
    }
}

#[derive(Debug)]
struct SharedMemoryRetry(Option<u64>);

impl SharedMemoryRetry {
    fn parse(line: &str) -> Option<Self> {
        let sizes = line
            .trim_start()
            .strip_prefix("MemoryError: Current shared memory cache is smaller than required: ")?;
        let (available, rest) = sizes.split_once(" MiB < ")?;
        let (required, hint) = rest.split_once(" MiB")?;
        if !hint.is_empty() && !hint.starts_with(['.', ' ']) {
            return None;
        }
        let mib = |value: &str| {
            if !value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b'.')
            {
                return None;
            }
            value.parse::<f64>().ok().filter(|size| size.is_finite())
        };
        mib(available)?;
        let required = mib(required)?;
        let limit = hint
            .split_once("--max-shared-memory ")
            .and_then(|(_, value)| value.split(['"', '\'', ' ']).next())
            .filter(|value| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
            .map(|value| value.parse::<u64>().unwrap_or(u64::MAX))
            .unwrap_or_else(|| ((required / 32.0).ceil() * 32.0) as u64);
        Some(Self((1..=6144).contains(&limit).then_some(limit)))
    }

    fn append_args(&self, args: &mut Vec<String>) {
        if let Some(limit) = self.0 {
            args.extend(["--max-shared-memory".into(), limit.to_string()]);
        } else {
            args.push("--enable-reordering".into());
        }
    }
}

impl std::fmt::Display for SharedMemoryRetry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(EpicLaunchError::MemoryRequired.message())
    }
}

impl std::error::Error for SharedMemoryRetry {}

#[derive(Debug)]
struct CommandFailure {
    diagnostic: String,
}
impl std::fmt::Display for CommandFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(EpicLaunchError::Other.message())
    }
}
impl std::error::Error for CommandFailure {}

/// The launch class of a failed Legendary run, whether it was the launch itself or another
/// run (such as the token refresh before it).
pub(crate) fn launch_class(error: &anyhow::Error) -> Option<EpicLaunchError> {
    match (
        error.downcast_ref::<EpicLaunchError>(),
        error.downcast_ref::<CommandFailure>(),
    ) {
        (Some(class), _) => Some(*class),
        (None, Some(failure)) => Some(launch_error(&VecDeque::from([failure.diagnostic.clone()]))),
        (None, None) => None,
    }
}

/// Epic refused the session Legendary was given (invalid grant, login failed), as opposed to a
/// network failure during login.
pub(crate) fn session_rejected(error: &anyhow::Error) -> bool {
    launch_class(error) == Some(EpicLaunchError::SessionRequired)
}

pub(crate) fn failure_diagnostic(error: &anyhow::Error) -> String {
    error
        .downcast_ref::<CommandFailure>()
        .map(|failure| failure.diagnostic.clone())
        .unwrap_or_else(|| format!("{error:#}"))
}

fn operation_context(args: &[String]) -> String {
    // Never log all arguments: auth input and future CLI options may be secrets.
    let operation = args.first().map(String::as_str).unwrap_or("unknown");
    match operation {
        "launch" | "install" | "uninstall" | "list-files" | "verify" | "move" | "import" => {
            format!(
                "operation={operation} app={}",
                args.get(1).map(String::as_str).unwrap_or("unknown")
            )
        }
        _ => format!("operation={operation}"),
    }
}

fn diagnostic_failure(text: &str) -> bool {
    // Some Legendary commands report a failure with exit status zero.
    text.starts_with("ERROR:")
        || text.starts_with("CRITICAL:")
        || text.contains("] ERROR:")
        || text.contains("] CRITICAL:")
}

#[derive(Clone)]
pub(crate) struct ProcessRequest<'a> {
    pub executable: &'a Path,
    /// The Legendary state; checked before and after the run.
    pub config_dir: &'a Path,
    /// A private run directory linking `config_dir` (with the account's `user.json`).
    pub run_dir: Option<&'a Path>,
    pub args: &'a [String],
    pub stdin: Option<&'a str>,
    pub timeout: Duration,
    pub cancel: Option<watch::Receiver<bool>>,
    pub progress: Option<mpsc::Sender<Reading>>,
    pub capture_json: bool,
}

pub(crate) async fn run(request: ProcessRequest<'_>) -> Result<Vec<u8>> {
    if request.args.first().is_none_or(|arg| arg != "install") {
        return run_once(request).await;
    }

    let error = match run_once(request.clone()).await {
        Ok(output) => return Ok(output),
        Err(error) => error,
    };
    let Some(retry) = error.downcast_ref::<SharedMemoryRetry>() else {
        return Err(error);
    };
    if request.cancel.as_ref().is_some_and(|stop| *stop.borrow()) {
        return Err(anyhow::anyhow!("Epic operation cancelled"));
    }
    let mut args = request.args.to_vec();
    retry.append_args(&mut args);
    run_once(ProcessRequest {
        args: &args,
        ..request
    })
    .await
    .map_err(|error| {
        if error.is::<SharedMemoryRetry>() {
            EpicLaunchError::MemoryRequired.into()
        } else {
            error
        }
    })
}

async fn run_once(request: ProcessRequest<'_>) -> Result<Vec<u8>> {
    ensure!(
        !request.cancel.as_ref().is_some_and(|stop| *stop.borrow()),
        "Epic operation cancelled"
    );
    secure_tree(request.config_dir)?;
    if let Some(dir) = request.run_dir {
        crate::files::private_dir(dir)?;
    }
    let executable = executable(request.executable)?;
    let mut group = ProcessGroup::new()?;
    let mut cmd = Command::new(executable);
    cmd.args(request.args)
        .env(
            "LEGENDARY_CONFIG_PATH",
            request.run_dir.unwrap_or(request.config_dir),
        )
        .env("BROWSER", "/bin/true")
        .env("PYTHONUNBUFFERED", "1")
        .env_remove("LGDRY_WRAPPER")
        .env_remove("LGDRY_WINE_BINARY")
        .env_remove("LGDRY_WINE_PREFIX")
        .env_remove("LGDRY_NO_WINE")
        // Legendary names a save with today's offset to UTC, whatever season the file is from.
        .envs(
            request
                .args
                .first()
                .is_some_and(|arg| arg == "sync-saves" || arg == "download-saves")
                .then_some(("TZ", "UTC")),
        )
        .stdin(if request.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd.as_std_mut().process_group(group.id.unwrap() as i32);
    // Changes only the child process, before exec, so every Legendary state
    // file starts private without changing the multithreaded host's umask.
    let parent = unsafe { libc::getpid() };
    unsafe {
        cmd.pre_exec(move || {
            libc::umask(0o077);
            // An app started from a background shell can inherit ignored INT.
            // Preserve Legendary's normal KeyboardInterrupt checkpoint path.
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            libc::signal(libc::SIGTERM, libc::SIG_DFL);
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "Epic owner exited",
                ));
            }
            Ok(())
        });
    }
    let mut child = cmd
        .spawn()
        // The store contract code environment-required depends on this text (contract.rs `classify`).
        .context("Could not start Legendary. Check the selected executable")?;
    let operation = operation_context(request.args);
    let stdout = tokio::spawn(drain(
        child.stdout.take().unwrap(),
        request.capture_json,
        request.progress.clone(),
        None,
    ));
    let stderr = tokio::spawn(drain(
        child.stderr.take().unwrap(),
        false,
        request.progress,
        Some(CaptureLog::new(
            "legendary",
            operation.clone(),
            CaptureLimits::short_lived(),
        )),
    ));
    if let Some(input) = request.stdin {
        let mut stdin = child
            .stdin
            .take()
            .context("Legendary login input is unavailable")?;
        stdin
            .write_all(input.as_bytes())
            .await
            .context("Could not send the login code to Legendary")?;
        stdin
            .write_all(b"\n")
            .await
            .context("Could not finish Legendary login input")?;
        drop(stdin);
    }
    let cancel_wait = async {
        match request.cancel {
            Some(mut rx) => {
                while !*rx.borrow_and_update() {
                    if rx.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                }
            }
            None => std::future::pending::<()>().await,
        }
    };
    let outcome = tokio::select! {
        status = child.wait() => status.map_err(|_| anyhow::anyhow!("Could not wait for Legendary")),
        _ = tokio::time::sleep(request.timeout) => Err(anyhow::anyhow!("Legendary timed out. Retry the operation")),
        _ = cancel_wait => Err(anyhow::anyhow!("Epic operation cancelled")),
    };
    if outcome.is_err() {
        // Legendary's multiprocessing DLManager handles KeyboardInterrupt in
        // its own process. Signal every owned worker, keeping the guardian alive.
        group.signal(libc::SIGINT);
        if !group
            .wait_for_workers(&mut child, Duration::from_secs(2))
            .await
        {
            group.signal(libc::SIGTERM);
            let _ = group
                .wait_for_workers(&mut child, Duration::from_secs(2))
                .await;
        }
    }
    // Downloader workers can outlive the top-level process. Terminate only the
    // process group created for this invocation, then drain the closed pipes.
    let watchdog = group.terminate();
    let _ = child.wait().await;
    if let Some(pid) = watchdog {
        let _ = tokio::task::spawn_blocking(move || reap_watchdog(pid)).await;
    }
    let stdout = stdout.await.context("Could not read Legendary output")?;
    let stderr = stderr
        .await
        .context("Could not read Legendary diagnostics")?;
    secure_tree(request.config_dir)?;
    let status = outcome?;
    let third_party_store_required =
        stdout.third_party_store_required || stderr.third_party_store_required;
    let verification_failed = stdout.verification_failed || stderr.verification_failed;
    let failed = stdout.failed || stderr.failed || third_party_store_required;
    let operation_name = request.args.first().map(String::as_str);
    if operation_name == Some("download-saves") && status.success() && stderr.saves.finished {
        let whole: Vec<String> = stderr.saves.whole.into_iter().collect();
        return Ok(whole.join("\n").into_bytes());
    }
    let install = operation_name == Some("install");
    // Repair logs the damage before downloading replacement files.
    let repair_finished = install
        && request.args.iter().skip(2).any(|arg| arg == "--repair")
        && (stdout.installation_finished || stderr.installation_finished);
    if status.success() && !failed && verification_failed && operation_name == Some("verify") {
        bail!(DAMAGED_GAME_FILES);
    }
    if !status.success() || failed || (verification_failed && !repair_finished) {
        let memory_required = stderr
            .memory_required
            .filter(|_| !status.success() && install);
        let class = if third_party_store_required {
            EpicLaunchError::ThirdPartyStoreRequired
        } else if memory_required.is_some() {
            EpicLaunchError::MemoryRequired
        } else {
            launch_error(&stderr.tail)
        };
        mygs_library::log::line(
            "legendary",
            &format!("{operation} status={status} cause={}", class.code()),
        );
        if third_party_store_required || request.args.first().is_some_and(|arg| arg == "launch") {
            return Err(class.into());
        }
        if let Some(retry) = memory_required {
            return Err(retry.into());
        }
        return Err(CommandFailure {
            diagnostic: format!(
                "status={status} {}",
                stderr.tail.into_iter().collect::<Vec<_>>().join(" | ")
            ),
        }
        .into());
    }
    ensure!(
        !request.capture_json || !stdout.overflow,
        "Legendary returned too much data"
    );
    Ok(stdout.bytes)
}

// The store contract code signin-required depends on this text (contract.rs `classify`).
pub(crate) const ACCOUNT_FIX: &str = "Reconnect Epic in Accounts";
pub(crate) const DAMAGED_GAME_FILES: &str = "Some game files are damaged. Repair the game";
const SPACE_FIX: &str = "Free space or choose another location";
const PERMISSION_FIX: &str = "Check folder permissions";
/// Maps a Legendary failure to its job category: network and HTTP failures retry,
/// sign-in problems ask for the account, disk problems for storage.
pub(crate) fn job_error(error: &anyhow::Error) -> mygs_downloads::JobError {
    use mygs_downloads::ErrorCategory as C;
    if matches!(
        error.downcast_ref::<EpicLaunchError>(),
        Some(EpicLaunchError::ThirdPartyStoreRequired | EpicLaunchError::MemoryRequired)
    ) {
        return crate::store_error_of(error).into();
    }
    let cause = failure_diagnostic(error);
    let text = format!("{error:#} {cause}").to_ascii_lowercase();
    let any = |needles: &[&str]| needles.iter().any(|n| text.contains(n));
    let (category, message) = if any(&["epic operation cancelled"]) {
        (C::Cancelled, "Cancelled".to_owned())
    } else if any(&["game files are damaged"]) {
        (C::Integrity, DAMAGED_GAME_FILES.to_owned())
    } else if any(&[
        "no space left",
        "errno 28",
        "enospc",
        "not enough available disk space",
        "not enough disk space",
    ]) {
        (C::Storage, SPACE_FIX.into())
    } else if any(&[
        "permission denied",
        "errno 13",
        "read-only file system",
        "errno 30",
    ]) {
        (C::Storage, PERMISSION_FIX.into())
    } else if any(&[
        "no saved credentials",
        "stored credentials are no longer valid",
        "invalidcredentialserror",
        "invalid_grant",
        "login failed",
        "not logged in",
        "refresh token",
        "unable to refresh",
    ]) {
        (C::Account, ACCOUNT_FIX.into())
    } else if any(&[
        "connectionerror",
        "connection error",
        "connecttimeout",
        "readtimeout",
        "failed to establish a new connection",
        "name resolution",
        "max retries exceeded",
        "connection reset",
        "connection aborted",
        "httperror",
        "http request",
        "status code: 5",
        "legendary timed out",
        "timed out",
    ]) {
        (C::Temporary, "Network error".into())
    } else {
        (C::Internal, error.to_string())
    };
    mygs_downloads::JobError {
        retry_after: None,
        category,
        code: None,
        message,
        cause: mygs_library::log::redact(&cause).into_owned(),
        input: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_downloads::ErrorCategory;
    use std::fs;

    #[tokio::test]
    async fn repair_accepts_verification_findings_only_after_successful_installation() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("legendary");
        let config = dir.path().join("config");
        let findings = r#"[cli] ERROR: File is missing: "PlateUp_Data/Managed/System.Security.dll"
[cli] ERROR: Verification failed, 1 file(s) corrupted, 1 file(s) are missing."#;
        let finished = "[cli] INFO: Finished installation process in 2.29 seconds.";
        let repair = &["install", "fixture", "--repair"][..];
        let verify = &["verify", "fixture"][..];
        let failure = Some(ErrorCategory::Internal);
        for (args, extra, completion, status, expected) in [
            (repair, "", finished, 0, None),
            (repair, "[cli] ERROR: something else", finished, 0, failure),
            (repair, "", "", 0, failure),
            (repair, "", finished, 1, failure),
            (
                verify,
                "[cli] ERROR: File does not match hash: fixture",
                "",
                0,
                Some(ErrorCategory::Integrity),
            ),
        ] {
            fs::write(
                &script,
                format!(
                    "#!/bin/sh\ncat >&2 <<'DIAGNOSTIC'\n{findings}\n\
                     [DLM] WARNING: 1 existing file(s) have been changed and will be redownloaded.\n\
                     [DLManager] INFO: All done! Download manager quitting...\n\
                     {completion}\n{extra}\nDIAGNOSTIC\nexit {status}\n"
                ),
            )
            .unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
            let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
            let result = run(ProcessRequest {
                executable: &script,
                config_dir: &config,
                run_dir: None,
                args: &args,
                stdin: None,
                timeout: Duration::from_secs(5),
                cancel: None,
                progress: None,
                capture_json: false,
            })
            .await;
            assert_eq!(
                result.err().map(|error| job_error(&error).category),
                expected,
                "{args:?}, exit {status}, completion {completion:?}, extra {extra:?}"
            );
        }
    }

    #[test]
    fn legendary_failures_map_to_job_categories() {
        use mygs_downloads::ErrorCategory as C;
        let failed = |tail: &str| -> anyhow::Error {
            CommandFailure {
                diagnostic: format!("status=exit status: 1 {tail}"),
            }
            .into()
        };
        let cases: &[(anyhow::Error, C, Option<&str>)] = &[
            (
                failed("requests.exceptions.ConnectionError: Max retries exceeded"),
                C::Temporary,
                None,
            ),
            (
                failed("[DLManager] ERROR: HTTPError 503 Service Unavailable"),
                C::Temporary,
                None,
            ),
            (
                failed("ReadTimeout: HTTPSConnectionPool"),
                C::Temporary,
                None,
            ),
            (
                anyhow::anyhow!("Legendary timed out. Retry the operation"),
                C::Temporary,
                None,
            ),
            (
                failed("[cli] ERROR: Login failed, cannot continue!"),
                C::Account,
                Some(ACCOUNT_FIX),
            ),
            (
                failed("InvalidCredentialsError: refresh token expired"),
                C::Account,
                Some(ACCOUNT_FIX),
            ),
            (
                failed("OSError: [Errno 28] No space left on device"),
                C::Storage,
                Some(SPACE_FIX),
            ),
            (
                failed("[cli] ERROR: Not enough available disk space!"),
                C::Storage,
                Some(SPACE_FIX),
            ),
            (
                failed("PermissionError: [Errno 13] Permission denied: '/games'"),
                C::Storage,
                Some(PERMISSION_FIX),
            ),
            (
                failed("OSError: [Errno 30] Read-only file system"),
                C::Storage,
                Some(PERMISSION_FIX),
            ),
            (
                anyhow::anyhow!("Epic operation cancelled"),
                C::Cancelled,
                None,
            ),
            (
                failed("[cli] ERROR: Game is not installed"),
                C::Internal,
                None,
            ),
        ];
        for (error, category, fix) in cases {
            let mapped = job_error(error);
            assert_eq!(mapped.category, *category, "{error:#}");
            if let Some(fix) = fix {
                assert_eq!(mapped.message, *fix);
            }
        }
        let leaked = job_error(&failed("refresh_token=canary-secret ConnectionError"));
        assert!(!leaked.cause.contains("canary-secret"), "{}", leaked.cause);
    }

    #[test]
    fn refused_sessions_are_expired_but_network_failures_during_login_are_not() {
        let failed = |tail: &str| -> anyhow::Error {
            CommandFailure {
                diagnostic: format!("status=exit status: 1 {tail}"),
            }
            .into()
        };
        for refused in [
            "[Core] ERROR: Stored credentials are no longer valid! Please login again.",
            "InvalidCredentialsError: errors.com.epicgames.account.oauth.invalid_grant",
            "[cli] ERROR: Login failed, cannot continue!",
        ] {
            assert!(session_rejected(&failed(refused)), "{refused}");
        }
        assert!(session_rejected(&EpicLaunchError::SessionRequired.into()));
        assert!(!session_rejected(&failed(
            "[Core] ERROR: HTTP request for login failed: ConnectionError('x'), please try again later.\n[cli] ERROR: Login failed, cannot continue!"
        )));
        assert!(!session_rejected(&EpicLaunchError::Network.into()));
        assert!(!session_rejected(&anyhow::anyhow!(
            "Epic operation cancelled"
        )));
        // A failed refresh before a launch keeps its launch class (offline retry, sign-in).
        assert_eq!(
            launch_class(&failed(
                "[Core] ERROR: HTTP request for login failed: ConnectionError('x')"
            )),
            Some(EpicLaunchError::Network)
        );
        assert_eq!(
            launch_class(&failed("errors.com.epicgames.account.oauth.invalid_grant")),
            Some(EpicLaunchError::SessionRequired)
        );
        assert_eq!(launch_class(&anyhow::anyhow!("cancelled")), None);
    }

    #[tokio::test]
    async fn launch_failures_have_distinct_messages_and_log_causes() {
        const CHILD: &str = "MYGS_EPIC_FAILURE_FIXTURE";
        if let Ok(case) = std::env::var(CHILD) {
            let (diagnostic, expected, status) = match case.as_str() {
                "update" => (
                    "[cli] ERROR: Game is out of date, please update or launch with update check skipping!",
                    EpicLaunchError::UpdateRequired,
                    1,
                ),
                "missing" => (
                    "ValueError: No saved credentials",
                    EpicLaunchError::SessionRequired,
                    1,
                ),
                "expired" => (
                    "[Core] ERROR: Stored credentials are no longer valid! Please login again.",
                    EpicLaunchError::SessionRequired,
                    1,
                ),
                "network" => (
                    "[Core] ERROR: HTTP request for login failed: ConnectionError('fixture'), please try again later.\n[cli] ERROR: Login failed, cannot continue!",
                    EpicLaunchError::Network,
                    1,
                ),
                _ => (
                    "[cli] ERROR: unknown failure token=fixture-secret",
                    EpicLaunchError::Other,
                    0,
                ),
            };
            let dir = tempfile::tempdir().unwrap();
            let script = dir.path().join("helper");
            fs::write(
                &script,
                format!(
                    "#!/bin/sh\ncat >&2 <<'DIAGNOSTIC'\n{diagnostic}\nDIAGNOSTIC\nexit {status}\n"
                ),
            )
            .unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
            let error = run(ProcessRequest {
                executable: &script,
                config_dir: &dir.path().join("config"),
                run_dir: None,
                args: &["launch".into(), "fixture".into(), "--json".into()],
                stdin: None,
                timeout: Duration::from_secs(5),
                cancel: None,
                progress: None,
                capture_json: true,
            })
            .await
            .unwrap_err();
            assert_eq!(error.downcast_ref::<EpicLaunchError>(), Some(&expected));
            assert_eq!(error.to_string(), expected.message());
            return;
        }
        let mut messages = std::collections::BTreeSet::new();
        for (case, class) in [
            ("update", EpicLaunchError::UpdateRequired),
            ("missing", EpicLaunchError::SessionRequired),
            ("expired", EpicLaunchError::SessionRequired),
            ("network", EpicLaunchError::Network),
            ("other", EpicLaunchError::Other),
        ] {
            let result = tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "process::tests::launch_failures_have_distinct_messages_and_log_causes",
                    "--nocapture",
                ])
                .env(CHILD, case)
                .output()
                .await
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stdout)
            );
            let log = String::from_utf8_lossy(&result.stderr);
            assert!(log.contains(&format!("cause={}", class.code())), "{log}");
            assert!(!log.contains("fixture-secret"), "{log}");
            messages.insert(class.message());
        }
        assert_eq!(messages.len(), 4);
    }

    #[tokio::test]
    async fn stderr_flood_is_bounded_redacted_and_drained_without_delaying_exit() {
        const CHILD: &str = "MYGS_EPIC_FLOOD_FIXTURE";
        if std::env::var_os(CHILD).is_some() {
            let dir = tempfile::tempdir().unwrap();
            let script = dir.path().join("helper");
            fs::write(
                &script,
                r#"#!/usr/bin/python3
import sys
print('[cli] INFO: Install size: 7565.46 MiB', file=sys.stderr)
print('[cli] INFO: Download size: 6457.70 MiB (Compression savings: 14.5%)', file=sys.stderr)
print('[DLManager] INFO: = Progress: 12.34% (1234/10000), Running for 00:00:10, ETA: 00:01:00', file=sys.stderr)
print('[DLManager] INFO:  - Downloaded: 2057.57 MiB, Written: 2525.39 MiB', file=sys.stderr)
print('[DLManager] INFO:  + Download\t- 110.24 MiB/s (raw) / 130.95 MiB/s (decompressed)', file=sys.stderr)
print('[DLManager] INFO:  + Disk\t- 157.94 MiB/s (write) / 0.00 MiB/s (read)', file=sys.stderr)
for i in range(10000):
    print('diagnostic token=fixture-secret', file=sys.stderr)
print('{}')
"#,
            )
            .unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
            let start = std::time::Instant::now();
            let (tx, rx) = mpsc::channel(16);
            let (progress, report) = watch::channel(mygs_downloads::Progress::default());
            let forward = tokio::spawn(crate::progress::forward(progress, rx));
            run(ProcessRequest {
                executable: &script,
                config_dir: &dir.path().join("config"),
                run_dir: None,
                args: &["install".into(), "fixture".into()],
                stdin: None,
                timeout: Duration::from_secs(5),
                cancel: None,
                progress: Some(tx),
                capture_json: true,
            })
            .await
            .unwrap();
            assert!(start.elapsed() < Duration::from_secs(1));
            forward.await.unwrap();
            let report = report.borrow();
            assert_eq!(report.total, Some(7_932_959_785));
            assert_eq!(report.done, Some(978_927_237));
            assert_eq!(report.bytes_per_second, Some(115_595_018));
            assert_eq!(report.eta_seconds, Some(60));
            return;
        }
        let result = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact","process::tests::stderr_flood_is_bounded_redacted_and_drained_without_delaying_exit","--nocapture"])
            .env(CHILD,"1").output().await.unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        let log = String::from_utf8_lossy(&result.stderr);
        let lines: Vec<_> = log
            .lines()
            .filter(|line| line.contains(" legendary "))
            .collect();
        assert!(!lines.is_empty());
        assert!(lines.len() <= 201, "{} lines", lines.len());
        assert!(!log.contains("fixture-secret"));
        for progress_text in [
            "Install size:",
            "Download size:",
            "Progress:",
            "Downloaded:",
            "+ Download",
            "+ Disk",
        ] {
            assert!(
                !log.contains(progress_text),
                "{progress_text} reached the log"
            );
        }
        assert!(log.contains("suppressed"), "{log}");
    }

    #[tokio::test]
    async fn stderr_tail_keeps_only_fifty_redacted_utf8_lines() {
        let input = (0..75)
            .map(|n| format!("line{n}: token=fixture-secret {}\n", "語".repeat(150)))
            .collect::<String>();
        let result = drain(
            input.as_bytes(),
            false,
            None,
            Some(CaptureLog::new(
                "legendary",
                "tail-fixture",
                CaptureLimits::short_lived(),
            )),
        )
        .await;
        assert_eq!(result.tail.len(), 50);
        assert!(result.tail.front().unwrap().starts_with("line25:"));
        for line in result.tail {
            assert!(line.len() <= 300);
            assert!(!line.contains("fixture-secret"));
        }
    }

    #[tokio::test]
    async fn timeout_reaps_owned_helper_and_its_worker() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fixture");
        fs::write(&script,r#"#!/usr/bin/python3
import os,signal,subprocess,sys,time
from pathlib import Path
signal.signal(signal.SIGTERM,signal.SIG_IGN)
child=subprocess.Popen([sys.executable,'-c','import signal,time; signal.signal(signal.SIGTERM,signal.SIG_IGN); time.sleep(30)'])
Path(os.environ['LEGENDARY_CONFIG_PATH'],'pids').write_text(str(os.getpid())+' '+str(child.pid))
time.sleep(30)
"#).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let config = dir.path().join("config");
        let result = run(ProcessRequest {
            executable: &script,
            config_dir: &config,
            run_dir: None,
            args: &[],
            stdin: None,
            timeout: Duration::from_millis(200),
            cancel: None,
            progress: None,
            capture_json: false,
        })
        .await;
        assert!(result.unwrap_err().to_string().contains("timed out"));
        let pids = fs::read_to_string(config.join("pids")).unwrap();
        for pid in pids.split_whitespace() {
            let status = fs::read_to_string(format!("/proc/{pid}/stat"));
            // A killed orphan can briefly remain a zombie until init reaps it.
            assert!(
                status.is_err()
                    || status
                        .unwrap()
                        .split(')')
                        .nth(1)
                        .unwrap()
                        .trim_start()
                        .starts_with('Z')
            );
        }
    }

    #[tokio::test]
    async fn pause_interrupts_downloader_child_and_waits_for_its_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fixture");
        fs::write(
            &script,
            r##"#!/usr/bin/python3
import os,signal,subprocess,sys
from pathlib import Path
root=Path(os.environ['LEGENDARY_CONFIG_PATH'])
# Legendary's parent waits for a separate multiprocessing download manager.
signal.signal(signal.SIGINT,lambda *_:None)
child=subprocess.Popen([sys.executable,'-c', '''
import os,signal,time
from pathlib import Path
root=Path(os.environ['LEGENDARY_CONFIG_PATH'])
def checkpoint(sig,frame):
 with open(root/'checkpoint','w') as f:
  f.write('verified partial data');f.flush();os.fsync(f.fileno())
 raise SystemExit(0)
signal.signal(signal.SIGINT,checkpoint)
(root/'child-ready').write_text(str(os.getpid()))
while True:time.sleep(.01)
'''])
child.wait()
(root/'joined-child').write_text('complete')
"##,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let config = dir.path().join("config");
        let (cancel, receiver) = watch::channel(false);
        let task_config = config.clone();
        let task = tokio::spawn(async move {
            run(ProcessRequest {
                executable: &script,
                config_dir: &task_config,
                run_dir: None,
                args: &[],
                stdin: None,
                timeout: Duration::from_secs(10),
                cancel: Some(receiver),
                progress: None,
                capture_json: false,
            })
            .await
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while !config.join("child-ready").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        cancel.send(true).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(6), task)
            .await
            .unwrap()
            .unwrap();
        assert!(result.unwrap_err().to_string().contains("cancelled"));
        assert_eq!(
            fs::read_to_string(config.join("checkpoint")).unwrap(),
            "verified partial data"
        );
        assert!(config.join("joined-child").exists());
    }

    // Run in a subprocess only. The parent test kills this owner abruptly to
    // exercise cleanup when Rust destructors cannot execute.
    #[tokio::test]
    async fn watchdog_owner_fixture() {
        let Some(root) = std::env::var_os("MYGS_EPIC_OWNER_FIXTURE").map(PathBuf::from) else {
            return;
        };
        let (cancel, receiver) = watch::channel(false);
        let marker = root.join("cancel");
        tokio::spawn(async move {
            loop {
                if marker.exists() {
                    let _ = cancel.send(true);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        let _ = run(ProcessRequest {
            executable: &root.join("fixture"),
            config_dir: &root.join("config"),
            run_dir: None,
            args: &[],
            stdin: None,
            timeout: Duration::from_secs(15),
            cancel: Some(receiver),
            progress: None,
            capture_json: false,
        })
        .await;
    }

    #[tokio::test]
    async fn abrupt_owner_death_stops_helper_and_descendant() {
        kill_owner_fixture(false).await;
    }

    #[tokio::test]
    async fn owner_death_during_graceful_cancel_stops_ignored_term_workers() {
        kill_owner_fixture(true).await;
    }

    async fn kill_owner_fixture(cancel_first: bool) {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fixture");
        fs::write(&script,r#"#!/usr/bin/python3
import os,signal,subprocess,sys,time
from pathlib import Path
signal.signal(signal.SIGTERM,signal.SIG_IGN)
signal.signal(signal.SIGINT,signal.SIG_IGN)
child=subprocess.Popen([sys.executable,'-c','import signal,time; signal.signal(signal.SIGTERM,signal.SIG_IGN); signal.signal(signal.SIGINT,signal.SIG_IGN); time.sleep(15)'])
Path(os.environ['LEGENDARY_CONFIG_PATH'],'pids').write_text(str(os.getpid())+' '+str(child.pid)+' '+str(os.getpgrp()))
time.sleep(15)
"#).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let mut owner = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "process::tests::watchdog_owner_fixture",
                "--nocapture",
            ])
            .env("MYGS_EPIC_OWNER_FIXTURE", dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let path = dir.path().join("config/pids");
        for _ in 0..200 {
            if path.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let recorded = fs::read_to_string(path);
        if cancel_first && recorded.is_ok() {
            fs::write(dir.path().join("cancel"), "").unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let _ = owner.kill();
        let _ = owner.wait();
        let recorded = recorded.expect("owned helper fixture did not start within its test limit");
        let pids = recorded
            .split_whitespace()
            .map(|s| s.parse::<i32>().unwrap())
            .collect::<Vec<_>>();
        let stopped = |pid: i32| {
            fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |status| {
                status
                    .split(')')
                    .nth(1)
                    .unwrap()
                    .trim_start()
                    .starts_with('Z')
            })
        };
        for _ in 0..200 {
            if pids[..2].iter().all(|pid| stopped(*pid)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Bound failure cleanup to exactly the fixture's owned process group.
        unsafe {
            libc::kill(-pids[2], libc::SIGKILL);
        }
        panic!("Legendary and its worker survived abrupt owner death");
    }
}
