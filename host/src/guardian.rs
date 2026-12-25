//! Linux host lifetime guardian. An independent subreaper owns the worker subtree
//! and removes its exclusively created resource directory after bounded cleanup.
//!
//! This protects frontend/worker crashes, including SIGKILL of either. It cannot
//! catch SIGKILL of the guardian itself or promise cleanup after kernel failure.
//! A service-manager/cgroup boundary is needed for that outer failure domain.
//! Linux pidfd support is required; unsupported kernels fail before worker launch.
//! Cleanup escalates TERM to KILL and retains resources if an uninterruptible
//! owned process remains alive after the cleanup deadline.
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{
            fs::{DirBuilderExt, MetadataExt},
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// The `LD_LIBRARY_PATH` of a job's program, which the guardian itself must not use.
pub(crate) const JOB_LIBRARIES: &str = "MYGS_JOB_LIBRARY_PATH";

const WORKER_GRACE: Duration = Duration::from_millis(800);
const WORKER_CLEANUP_LIMIT: Duration = Duration::from_secs(5);
const JOB_GRACE: Duration = Duration::from_secs(10);
pub(crate) const KILL_REAP_LIMIT: Duration = Duration::from_secs(5);
const JOB_CLEANUP_LIMIT: Duration = JOB_GRACE.saturating_add(KILL_REAP_LIMIT);
pub(crate) const JOB_WAIT: Duration = JOB_CLEANUP_LIMIT.saturating_add(Duration::from_secs(2));
const OUTER_WAIT: Duration = JOB_WAIT.saturating_add(WORKER_CLEANUP_LIMIT.saturating_mul(2));

pub(crate) fn pipe() -> Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1; 2];
    ensure!(
        unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } == 0,
        "create guardian pipe: {}",
        std::io::Error::last_os_error()
    );
    let read = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    // Closed standard streams can make pipe2 return a descriptor < 3.
    fn nonstandard(fd: OwnedFd) -> std::io::Result<OwnedFd> {
        if fd.as_raw_fd() >= 3 {
            return Ok(fd);
        }
        let raw = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
        if raw < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(unsafe { OwnedFd::from_raw_fd(raw) })
    }
    Ok((nonstandard(read)?, nonstandard(write)?))
}

/// Called in a job child's pre-exec hook. Keep stdio and the named pipes.
pub(crate) fn inherit_job_fds(fds: &[i32]) -> std::io::Result<()> {
    if unsafe {
        libc::syscall(
            libc::SYS_close_range,
            3u32,
            u32::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        )
    } == -1
    {
        return Err(std::io::Error::last_os_error());
    }
    for &fd in fds {
        if unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } == -1 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Run a worker under the sibling `myguardian` binary. SIGINT/SIGTERM close the
/// monitoring pipe, request cleanup, and return a normal successful shutdown.
pub async fn supervise(program: &Path, args: &[OsString]) -> Result<i32> {
    let guardian = program.with_file_name(mygs_library::programs::GUARDIAN);
    ensure!(
        guardian.is_file(),
        "build the sibling myguardian binary before serving"
    );
    let (read, write) = pipe()?;
    let monitor = read.as_raw_fd();
    let resource =
        std::env::temp_dir().join(format!("mygs-guard-{}", &crate::random_token()?[..32]));
    let mut command = tokio::process::Command::new(guardian);
    command
        .arg("--monitor-fd")
        .arg(monitor.to_string())
        .arg("--resource-root")
        .arg(&resource)
        .arg("--")
        .arg(program)
        .args(args);
    command.process_group(0);
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(monitor, libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().context("start independent guardian")?;
    drop(read);
    let mut termination =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let status = tokio::select! {
     result=child.wait()=>{drop(write);result?},
     _=tokio::signal::ctrl_c()=>{drop(write);tokio::time::timeout(OUTER_WAIT,child.wait()).await.context("guardian shutdown exceeded deadline")??},
     _=termination.recv()=>{drop(write);tokio::time::timeout(OUTER_WAIT,child.wait()).await.context("guardian shutdown exceeded deadline")??},
    };
    Ok(status.code().unwrap_or(1))
}

#[derive(Clone, Copy, Debug)]
struct Process {
    pid: i32,
    parent: i32,
    start: u64,
}
fn process(pid: i32) -> Option<Process> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = text
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .collect::<Vec<_>>();
    Some(Process {
        pid,
        parent: rest.get(1)?.parse().ok()?,
        start: rest.get(19)?.parse().ok()?,
    })
}
fn descendants() -> Result<Vec<Process>> {
    let mut all = Vec::new();
    for item in std::fs::read_dir("/proc")? {
        let item = item?;
        if let Ok(pid) = item.file_name().to_string_lossy().parse()
            && let Some(p) = process(pid)
        {
            all.push(p)
        }
    }
    let mut parents = BTreeSet::from([std::process::id() as i32]);
    let mut owned = Vec::new();
    loop {
        let mut added = false;
        for p in &all {
            if parents.contains(&p.parent) && !parents.contains(&p.pid) {
                parents.insert(p.pid);
                owned.push(*p);
                added = true
            }
        }
        if !added {
            break;
        }
    }
    Ok(owned)
}
fn currently_owned(pid: i32) -> bool {
    let me = std::process::id() as i32;
    let mut next = pid;
    for _ in 0..256 {
        if next == me {
            return true;
        }
        let Some(p) = process(next) else { return false };
        if p.parent <= 1 || p.parent == next {
            return false;
        }
        next = p.parent;
    }
    false
}
struct PidFd {
    fd: OwnedFd,
}
impl PidFd {
    fn open(p: Process) -> Option<Self> {
        let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, p.pid, 0) } as i32;
        if raw < 0 {
            return None;
        }
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        if process(p.pid).is_none_or(|now| now.start != p.start) || !currently_owned(p.pid) {
            return None;
        }
        Some(Self { fd })
    }
    fn signal(&self, signal: i32) -> Result<()> {
        let result = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.fd.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        };
        if result < 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::ESRCH) {
                return Err(e.into());
            }
        }
        Ok(())
    }
}
/// Confirm teardown with waitpid, since a /proc scan can miss a process
/// as its parent exits and the kernel reparents it to this subreaper.
fn reaped_all() -> std::io::Result<bool> {
    loop {
        match unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } {
            0 => return Ok(false),
            -1 => {
                let error = std::io::Error::last_os_error();
                match error.raw_os_error() {
                    Some(libc::ECHILD) => return Ok(true),
                    Some(libc::EINTR) => continue,
                    _ => return Err(error),
                }
            }
            _ => {}
        }
    }
}
/// Reap exited orphans reparented to this subreaper (gamescope's reaper,
/// Xwayland), leaving the worker's status for `try_wait`.
fn reap_orphans(worker: i32) {
    loop {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        if unsafe { libc::waitid(libc::P_ALL, 0, &mut info, flags) } != 0 {
            return;
        }
        let pid = unsafe { info.si_pid() };
        if pid == 0 || pid == worker {
            return;
        }
        unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
    }
}
/// The outer guardian delegates only to this executable running in job mode,
/// with a verified birth time and ancestry from the same process snapshot.
fn is_job_guardian(p: Process, executable: &std::fs::Metadata) -> bool {
    let proc = PathBuf::from(format!("/proc/{}", p.pid));
    std::fs::metadata(proc.join("exe"))
        .is_ok_and(|file| file.dev() == executable.dev() && file.ino() == executable.ino())
        && std::fs::read(proc.join("cmdline"))
            .is_ok_and(|args| args.split(|&byte| byte == 0).nth(1) == Some(b"--job"))
        && process(p.pid).is_some_and(|now| now.start == p.start)
}

/// Kill only descendants discovered under this dedicated subreaper; pidfds and
/// birth-time verification prevent a recycled PID from becoming a kill target.
fn cleanup(grace: Duration, job: bool) -> Result<()> {
    let mut handles: BTreeMap<(i32, u64), PidFd> = BTreeMap::new();
    let mut job_guardians = BTreeMap::new();
    let executable = std::fs::metadata("/proc/self/exe")?;
    let mut deadline = if job {
        grace + KILL_REAP_LIMIT
    } else {
        WORKER_CLEANUP_LIMIT
    };
    let began = Instant::now();
    loop {
        if reaped_all()? {
            return Ok(());
        }
        let processes = descendants()?;
        let elapsed = began.elapsed();
        let mut protected = BTreeSet::new();
        // descendants() visits parents first. A reparented child falls outside
        // the protected set on the next scan and is swept by this subreaper.
        for p in processes {
            if protected.contains(&p.parent) {
                protected.insert(p.pid);
                continue;
            }
            let key = (p.pid, p.start);
            let mut first_signal = false;
            if let std::collections::btree_map::Entry::Vacant(slot) = handles.entry(key) {
                let Some(handle) = PidFd::open(p) else {
                    continue;
                };
                slot.insert(handle);
                first_signal = true;
            }
            if !job {
                if elapsed < WORKER_CLEANUP_LIMIT
                    && !job_guardians.contains_key(&key)
                    && is_job_guardian(p, &executable)
                {
                    let until = elapsed + JOB_CLEANUP_LIMIT;
                    job_guardians.insert(key, until);
                    deadline = deadline.max(until + WORKER_CLEANUP_LIMIT);
                    handles[&key].signal(libc::SIGTERM)?;
                }
                if job_guardians
                    .get(&key)
                    .is_some_and(|&until| elapsed < until)
                {
                    protected.insert(p.pid);
                    continue;
                }
            }
            if first_signal {
                handles[&key].signal(libc::SIGTERM)?;
            }
            if elapsed >= grace {
                handles[&key].signal(libc::SIGKILL)?;
            }
        }
        if elapsed >= deadline {
            bail!("owned processes failed to exit before cleanup deadline")
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
pub const MAX_RESOURCE_ROOT_BYTES: usize = 48;

struct ResourceRoot {
    path: PathBuf,
    device: u64,
    inode: u64,
}
impl ResourceRoot {
    fn create(path: &Path) -> Result<Self> {
        use std::os::unix::ffi::OsStrExt;
        ensure!(
            path.as_os_str().as_bytes().len() <= MAX_RESOURCE_ROOT_BYTES,
            "guardian resource root exceeds 48 bytes; use a short TMPDIR such as /tmp (Unix socket path limit)"
        );
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(path)
            .context("resource root must not already exist")?;
        let m = std::fs::symlink_metadata(path)?;
        Ok(Self {
            path: path.to_owned(),
            device: m.dev(),
            inode: m.ino(),
        })
    }
    fn remove(&self) -> Result<()> {
        let m = std::fs::symlink_metadata(&self.path)?;
        ensure!(
            m.is_dir()
                && !m.file_type().is_symlink()
                && m.dev() == self.device
                && m.ino() == self.inode,
            "owned resource root was replaced; refusing cleanup"
        );
        std::fs::remove_dir_all(&self.path)?;
        Ok(())
    }
}
static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
extern "C" fn stop_signal(_: i32) {
    STOP.store(true, std::sync::atomic::Ordering::Relaxed)
}
/// Synchronous entry point for the separate guardian process. `monitor_fd` must
/// be a pipe read end, held open solely by the frontend parent on its write side.
pub fn run(
    monitor_fd: i32,
    resource_root: &Path,
    program: &Path,
    args: &[OsString],
) -> Result<i32> {
    run_guarded(
        monitor_fd,
        resource_root,
        program,
        args,
        None,
        WORKER_GRACE,
        None,
        None,
        false,
    )
}

/// Job mode passes the dedicated progress writer through to the worker.
/// A `cleanup` job has its own deadline even when the controlling task goes away.
/// A `lines` job's worker reports plain stdout lines: stdout passes through and the
/// guardian returns the worker's exit code.
pub fn run_job(
    monitor_fd: i32,
    progress_fd: i32,
    resource_root: &Path,
    program: &Path,
    args: &[OsString],
    cleanup: bool,
    lines: bool,
) -> Result<i32> {
    ensure!(
        progress_fd >= 3 && progress_fd != monitor_fd,
        "invalid progress descriptor"
    );
    let limit = cleanup.then_some(Duration::from_secs(60));
    protect_fd(progress_fd)?;
    let progress = unsafe { OwnedFd::from_raw_fd(progress_fd) };
    // Hold the installed release stable until the guardian has spawned its worker.
    let release = std::env::var("MYGS_JOB_RELEASE_FD")
        .ok()
        .map(|fd| -> Result<OwnedFd> {
            let fd: i32 = fd.parse()?;
            ensure!(
                fd >= 3 && fd != monitor_fd && fd != progress_fd,
                "invalid release descriptor"
            );
            protect_fd(fd)?;
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        })
        .transpose()?;
    run_guarded(
        monitor_fd,
        resource_root,
        program,
        args,
        Some(progress),
        JOB_GRACE,
        limit,
        release,
        lines,
    )
}

fn protect_fd(fd: i32) -> Result<()> {
    ensure!(
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == 0,
        "protect guardian descriptor"
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_guarded(
    monitor_fd: i32,
    resource_root: &Path,
    program: &Path,
    args: &[OsString],
    progress: Option<OwnedFd>,
    grace: Duration,
    limit: Option<Duration>,
    release: Option<OwnedFd>,
    lines: bool,
) -> Result<i32> {
    protect_fd(monitor_fd)?;
    let monitor = unsafe { OwnedFd::from_raw_fd(monitor_fd) };
    ensure!(
        unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } == 0,
        "enable child subreaper"
    );
    let me = process(std::process::id() as i32).context("read guardian identity")?;
    let probe =
        PidFd::open(me).context("Linux pidfd support is required for safe guardian cleanup")?;
    probe.signal(0)?;
    drop(probe);
    unsafe {
        libc::signal(
            libc::SIGTERM,
            stop_signal as *const () as libc::sighandler_t,
        );
        libc::signal(libc::SIGINT, stop_signal as *const () as libc::sighandler_t);
    }
    let root = ResourceRoot::create(resource_root)?;
    let parent = std::process::id() as i32;
    let mut command = std::process::Command::new(program);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .process_group(0);
    let progress_fd = progress.as_ref().map(AsRawFd::as_raw_fd);
    let job = progress_fd.is_some();
    if job {
        if !lines {
            command.stdout(std::process::Stdio::null());
        }
        command
            .env_remove("MYGS_JOB_RELEASE_FD")
            .env_remove(JOB_LIBRARIES);
        if let Some(libraries) = std::env::var_os(JOB_LIBRARIES) {
            command.env("LD_LIBRARY_PATH", libraries);
        }
    } else {
        command.env("MYGS_RESOURCE_ROOT", resource_root);
    }
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(std::io::Error::other("guardian disappeared before spawn"));
            }
            if let Some(fd) = progress_fd {
                inherit_job_fds(&[fd])?;
            }
            Ok(())
        });
    }
    let deadline = limit.map(|limit| std::time::Instant::now() + limit);
    let mut expired = false;
    let result = (|| -> Result<i32> {
        let worker = command.spawn();
        drop(release);
        drop(progress);
        let mut worker = worker.context("spawn guarded worker")?;
        loop {
            if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
                expired = true;
                anyhow::bail!("extension job cleanup exceeded its deadline");
            }
            if STOP.load(std::sync::atomic::Ordering::Relaxed) {
                return Ok(0);
            }
            reap_orphans(worker.id() as i32);
            if let Some(status) = worker.try_wait()? {
                // The job's progress pipe carries the outcome. In frames job mode the
                // exit status says whether the guardian itself finished safely; in
                // lines mode it carries the worker's exit code.
                if job && !lines {
                    return Ok(0);
                }
                return Ok(status
                    .code()
                    .unwrap_or_else(|| 128 + status.signal().unwrap_or(1)));
            }
            let mut poll = libc::pollfd {
                fd: monitor.as_raw_fd(),
                events: libc::POLLIN | libc::POLLHUP,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut poll, 1, 20) };
            if rc < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e.into());
            }
            if poll.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                return Ok(0);
            }
            if poll.revents & libc::POLLIN != 0 {
                let mut bytes = [0u8; 32];
                if unsafe {
                    libc::read(monitor.as_raw_fd(), bytes.as_mut_ptr().cast(), bytes.len())
                } == 0
                {
                    return Ok(0);
                }
            }
        }
    })();
    let grace = deadline.map_or(grace, |deadline| {
        grace.min(deadline.saturating_duration_since(std::time::Instant::now()))
    });
    let cleanup_result = cleanup(if expired { Duration::ZERO } else { grace }, job);
    // Never unlink active socket paths while a surviving owned process still uses them.
    if cleanup_result.is_ok() {
        root.remove()?;
    }
    cleanup_result?;
    result
}

#[cfg(test)]
mod path_tests {
    use super::*;
    #[test]
    fn short_nonce_leaves_room_for_pulse_socket() {
        let root = Path::new("/tmp").join(format!(
            "mygs-guard-{}",
            &crate::random_token().unwrap()[..32]
        ));
        assert!(root.as_os_str().len() <= MAX_RESOURCE_ROOT_BYTES);
        let pulse = root.join("mygs-audio-4294967295-18446744073709551615/pulse/native");
        assert!(pulse.as_os_str().len() < 108);
    }
    #[test]
    fn refuses_long_root_before_creating_it() {
        let root = Path::new("/tmp").join("a".repeat(64));
        assert!(ResourceRoot::create(&root).is_err());
        assert!(!root.exists());
    }
    #[test]
    fn reaps_orphans_reparented_while_worker_runs() -> Result<()> {
        use std::process::{Command, Stdio};
        const FIXTURE: &str = "MYGS_TEST_ORPHAN_REAP";
        if let Some(dir) = std::env::var_os(FIXTURE) {
            let dir = Path::new(&dir);
            run_guarded(
                0,
                &dir.join("resources"),
                Path::new("/bin/sh"),
                &[
                    "-c".into(),
                    "(/bin/sleep 0.2 & echo $! > \"$1\"); exec /bin/sleep 60".into(),
                    "fixture".into(),
                    dir.join("orphan.pid").into_os_string(),
                ],
                None,
                WORKER_GRACE,
                None,
                None,
                false,
            )?;
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let mut guardian = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "guardian::path_tests::reaps_orphans_reparented_while_worker_runs",
            ])
            .env(FIXTURE, dir.path())
            .stdin(Stdio::piped())
            .spawn()?;
        let monitoring = guardian.stdin.take();
        let until = Instant::now() + Duration::from_secs(3);
        let mut orphan = None;
        let reaped = loop {
            if orphan.is_none() {
                orphan = std::fs::read_to_string(dir.path().join("orphan.pid"))
                    .ok()
                    .and_then(|pid| pid.trim().parse::<i32>().ok());
            }
            if let Some(pid) = orphan
                && process(pid).is_none()
            {
                break true;
            }
            if Instant::now() >= until {
                break false;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let running = guardian.try_wait()?.is_none();
        drop(monitoring);
        let status = guardian.wait()?;
        assert!(orphan.is_some(), "fixture orphan did not start");
        assert!(running, "guardian exited before the orphan check");
        assert!(reaped, "exited orphan stayed a zombie under the guardian");
        assert!(status.success());
        Ok(())
    }
    #[test]
    fn extension_progress_job_guardian_uses_injected_grace() -> Result<()> {
        use std::process::{Command, Stdio};
        const FIXTURE: &str = "MYGS_TEST_SHORT_JOB_GRACE";
        let grace = Duration::from_millis(80);
        if let Some(dir) = std::env::var_os(FIXTURE) {
            let dir = Path::new(&dir);
            let (_read, write) = pipe()?;
            run_guarded(
                0,
                &dir.join("resources"),
                Path::new("/bin/sh"),
                &[
                    "-c".into(),
                    "trap '' TERM; echo $$ > \"$1\"; exec /bin/sleep 60".into(),
                    "fixture".into(),
                    dir.join("worker.pid").into_os_string(),
                ],
                Some(write),
                grace,
                None,
                None,
                false,
            )?;
            return Ok(());
        }

        let dir = tempfile::tempdir()?;
        let mut guardian = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "guardian::path_tests::extension_progress_job_guardian_uses_injected_grace",
            ])
            .env(FIXTURE, dir.path())
            .stdin(Stdio::piped())
            .spawn()?;
        let monitoring = guardian.stdin.take();
        let ready = Instant::now() + Duration::from_secs(3);
        let worker = loop {
            if let Ok(pid) = std::fs::read_to_string(dir.path().join("worker.pid"))
                && let Ok(pid) = pid.trim().parse::<i32>()
            {
                break Some(pid);
            }
            if Instant::now() >= ready {
                break None;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let stopped = Instant::now();
        drop(monitoring);
        let status = loop {
            if let Some(status) = guardian.try_wait()? {
                break status;
            }
            if stopped.elapsed() >= Duration::from_secs(3) {
                let _ = guardian.kill();
                let _ = guardian.wait();
                bail!("guardian exceeded the short fixture deadline");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(status.success());
        assert!(stopped.elapsed() >= grace);
        assert!(stopped.elapsed() < Duration::from_secs(2));
        assert!(process(worker.context("fixture worker did not start")?).is_none());
        Ok(())
    }
}
