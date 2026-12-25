//! Running nile as an owned child, as `stores/epic/src/process.rs` runs Legendary: an
//! argument array, both pipes drained, umask 077, its own process group watched by a guardian
//! that kills the group when MyGS dies, a graceful then forced stop, and the group killed on
//! drop. nile is a PyInstaller program whose bootloader starts a second process, so the whole
//! group is ended, never just the first child. Nothing secret goes in argv or the environment.
use crate::files::Data;
use crate::nile;
use mygs_store_contract::{ErrorCategory, StopSignal, StoreError, codes};
use std::io::{BufRead, BufReader, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::{fs::PermissionsExt, process::CommandExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const STDOUT_LIMIT: u64 = 1024 * 1024;

pub(crate) fn missing_tool() -> StoreError {
    StoreError::new(
        ErrorCategory::Conflict,
        codes::ENVIRONMENT_REQUIRED,
        "Amazon Games support unavailable. Reinstall MyGS.",
    )
}

fn failed(detail: impl Into<String>) -> StoreError {
    StoreError::new(
        ErrorCategory::Internal,
        codes::STORE_FAILED,
        "Amazon Games could not run",
    )
    .with_detail(detail)
}

pub(crate) fn is_executable(path: &Path) -> bool {
    path.is_absolute()
        && path
            .metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// A process group led by a guardian that kills the group when the pipe to MyGS closes.
struct ProcessGroup {
    id: Option<i32>,
    keepalive: Option<OwnedFd>,
}

impl ProcessGroup {
    fn new() -> std::io::Result<Self> {
        let pipe = || -> std::io::Result<(OwnedFd, OwnedFd)> {
            let mut fds = [-1; 2];
            if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
        };
        let (read, write) = pipe()?;
        let (ready_read, ready_write) = pipe()?;
        let (read_fd, write_fd) = (read.as_raw_fd(), write.as_raw_fd());
        let (ready_read_fd, ready_write_fd) = (ready_read.as_raw_fd(), ready_write.as_raw_fd());
        let mut limit = std::mem::MaybeUninit::<libc::rlimit>::uninit();
        if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, limit.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let limit = unsafe { limit.assume_init() }
            .rlim_max
            .min(i32::MAX as libc::rlim_t) as i32;
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if pid == 0 {
            // After a fork from a multithreaded host only async-signal-safe calls are made
            // here: no allocation, locks or destructors; _exit is final.
            unsafe {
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
                // Keep no other file of the host, so the pipe's EOF is not delayed.
                let lower = if read_fd > 0 {
                    libc::syscall(libc::SYS_close_range, 0u32, (read_fd - 1) as u32, 0u32)
                } else {
                    0
                };
                let upper =
                    libc::syscall(libc::SYS_close_range, (read_fd + 1) as u32, u32::MAX, 0u32);
                if lower < 0 || upper < 0 {
                    for fd in 0..limit {
                        if fd != read_fd {
                            libc::close(fd);
                        }
                    }
                }
                let own = libc::getpid();
                let mut byte = 0u8;
                loop {
                    let result = libc::read(read_fd, (&mut byte as *mut u8).cast(), 1);
                    if result < 0 && *libc::__errno_location() == libc::EINTR {
                        continue;
                    }
                    if result <= 0 {
                        // MyGS has gone, even by SIGKILL: end the group.
                        libc::kill(-own, libc::SIGKILL);
                        libc::_exit(0);
                    }
                }
            }
        }
        drop(read);
        drop(ready_write);
        if unsafe { libc::setpgid(pid, pid) } != 0 {
            unsafe { libc::kill(pid, libc::SIGKILL) };
            reap(pid);
            return Err(std::io::Error::other("no guardian group"));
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
            unsafe { libc::kill(-pid, libc::SIGKILL) };
            reap(pid);
            return Err(std::io::Error::other("guardian not ready"));
        }
        Ok(Self {
            id: Some(pid),
            keepalive: Some(write),
        })
    }

    fn signal(&self, signal: i32) {
        if let Some(pid) = self.id {
            unsafe { libc::kill(-pid, signal) };
        }
    }

    /// Waits until no process but the guardian is left in the group.
    fn wait_for_workers(&self, child: &mut Child, grace: Duration) -> bool {
        let Some(group) = self.id else {
            return true;
        };
        let deadline = Instant::now() + grace;
        loop {
            let _ = child.try_wait();
            if !group_has_workers(group) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn terminate(&mut self) {
        if let Some(pid) = self.id.take() {
            unsafe { libc::kill(-pid, libc::SIGKILL) };
            self.keepalive.take();
            reap(pid);
        }
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.terminate();
    }
}

fn group_has_workers(group: i32) -> bool {
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return true;
    };
    processes.flatten().any(|process| {
        let Ok(pid) = process.file_name().to_string_lossy().parse::<i32>() else {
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
        fields.next();
        let pgrp = fields.next().and_then(|v| v.parse::<i32>().ok());
        !matches!(state, Some("Z" | "X")) && pgrp == Some(group)
    })
}

fn reap(pid: i32) {
    let mut status = 0;
    while unsafe { libc::waitpid(pid, &mut status, 0) } < 0 {
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            break;
        }
    }
}

pub(crate) enum Ended {
    /// nile exited; `clean` when it exited 0 and logged no error.
    Exited {
        clean: bool,
        stdout: String,
    },
    Stopped,
    TimedOut,
}

/// Runs nile with `args` in the data folder. Each stderr line goes to `each`.
pub(crate) fn run(
    program: &Path,
    data: &Data,
    args: &[&str],
    stop: Option<&dyn StopSignal>,
    timeout: Option<Duration>,
    each: &mut dyn FnMut(&str),
) -> Result<Ended, StoreError> {
    if !is_executable(program) {
        return Err(missing_tool());
    }
    crate::files::private_dir(&data.nile_dir()).map_err(|e| failed(format!("{e:#}")))?;
    let mut group = ProcessGroup::new().map_err(|e| failed(format!("guardian: {e}")))?;
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(data.root())
        .env("NILE_CONFIG_PATH", data.root())
        .env("PYTHONUNBUFFERED", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(group.id.expect("new group"));
    let parent = unsafe { libc::getpid() };
    unsafe {
        command.pre_exec(move || {
            libc::umask(0o077);
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            libc::signal(libc::SIGTERM, libc::SIG_DFL);
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(std::io::Error::other("MyGS exited"));
            }
            Ok(())
        });
    }
    let mut child = command
        .spawn()
        .map_err(|e| failed(format!("nile did not start: {e}")))?;
    let stdout = child.stdout.take().expect("piped");
    let stderr = child.stderr.take().expect("piped");
    let out = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut reader = stdout;
        let _ = Read::by_ref(&mut reader)
            .take(STDOUT_LIMIT)
            .read_to_end(&mut bytes);
        // Drain the rest so nile never blocks on a full pipe.
        let _ = std::io::copy(&mut reader, &mut std::io::sink());
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let (lines, received) = mpsc::channel::<String>();
    let err = std::thread::spawn(move || {
        for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
            // nile's progress bar ends its lines with \r.
            for part in String::from_utf8_lossy(&line).split('\r') {
                if !part.trim().is_empty() && lines.send(part.to_owned()).is_err() {
                    return;
                }
            }
        }
    });
    let started = Instant::now();
    let mut clean = true;
    let mut handle = |line: &str, clean: &mut bool| {
        *clean &= !nile::is_error(line);
        each(line);
    };
    let why = loop {
        match received.recv_timeout(Duration::from_millis(50)) {
            Ok(line) => {
                handle(&line, &mut clean);
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(Duration::from_millis(20))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        match child.try_wait() {
            Ok(Some(status)) => break Why::Exit(status.success()),
            Ok(None) => {}
            Err(e) => break Why::Lost(e.to_string()),
        }
        let why = if stop.is_some_and(|s| s.stopped()) {
            Why::Stop
        } else if timeout.is_some_and(|t| started.elapsed() >= t) {
            Why::Late
        } else {
            continue;
        };
        // nile ends a download at its checkpoint on SIGINT; the rest of the group gets a
        // moment, then the whole group is killed below.
        group.signal(libc::SIGINT);
        if !group.wait_for_workers(&mut child, Duration::from_secs(2)) {
            group.signal(libc::SIGTERM);
            group.wait_for_workers(&mut child, Duration::from_secs(2));
        }
        break why;
    };
    group.terminate();
    let _ = child.wait();
    for line in received.iter() {
        handle(&line, &mut clean);
    }
    let _ = err.join();
    let stdout = out.join().unwrap_or_default();
    data.secure_nile();
    match why {
        Why::Exit(success) => Ok(Ended::Exited {
            clean: clean && success,
            stdout,
        }),
        Why::Stop => Ok(Ended::Stopped),
        Why::Late => Ok(Ended::TimedOut),
        Why::Lost(e) => Err(failed(format!("nile could not be waited for: {e}"))),
    }
}

enum Why {
    Exit(bool),
    Stop,
    Late,
    Lost(String),
}
