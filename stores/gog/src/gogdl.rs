//! gogdl as an owned child process, following Epic's Legendary handling: an argument array,
//! its own process group led by a guardian that kills the group when MyGS dies (even by
//! SIGKILL), umask 077, both pipes drained, the group
//! signalled INT, then TERM, then KILL on stop, and killed on drop. Credentials reach it only
//! as a 0600 auth file in a private run folder that is removed after the run (`AuthRun`).
use crate::files;
use crate::gog::{CLIENT_ID, error};
use mygs_store_contract::{StopSignal, StoreError, StoreResult, codes};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const STDOUT_LIMIT: u64 = 4 * 1024 * 1024;
const TAIL: usize = 20;
const LAST_LINES: usize = 5;
/// gogdl's own config folder (`GOGDL_CONFIG_PATH`) in the store's data folder, so its
/// per-game manifests are never Heroic's (`~/.config/heroic_gogdl`).
pub(crate) const CONFIG: &str = "gogdl-config";
const GRACE: Duration = Duration::from_secs(2);

/// What one gogdl run left: its status, stdout, the last error lines and the last stderr
/// lines of any kind, both redacted.
pub(crate) struct Ran {
    pub status: Option<ExitStatus>,
    pub stopped: bool,
    pub stdout: Vec<u8>,
    pub errors: Vec<String>,
    pub tail: Vec<String>,
    /// gogdl said that its writer failed. Kept apart, as only the last error lines are.
    pub writer_failed: bool,
    /// GOG gave no answer about a Linux game.
    pub no_answer: bool,
}

impl Ran {
    pub fn ok(&self) -> bool {
        !self.stopped && self.status.is_some_and(|s| s.success())
    }

    /// A job run that did what it was asked. gogdl ends with status 0 also after its writer
    /// failed, and after GOG gave no answer about a Linux game. Other ERROR lines, such as one
    /// about notes it cannot read, are followed by a normal run.
    pub fn finished(&self) -> bool {
        self.ok() && !self.writer_failed && !self.no_answer
    }
}

/// A stop after a deadline, for short calls such as `info`.
pub(crate) struct Deadline(pub Instant);

impl StopSignal for Deadline {
    fn stopped(&self) -> bool {
        Instant::now() >= self.0
    }
}

/// A process group led by a guardian that kills the group when the pipe to MyGS closes, so
/// gogdl and its workers end even when MyGS is killed.
// shortcut: this guardian is near-identical to stores/amazon/src/process.rs (and Epic's);
// move it to a shared crate when a third copy is needed.
struct Guardian {
    id: Option<i32>,
    keepalive: Option<OwnedFd>,
}

impl Guardian {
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
    fn workers_end_within(&self, child: &mut Child, grace: Duration) -> bool {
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

    /// Kills the whole group, guardian included, and reaps the guardian.
    fn terminate(&mut self) {
        if let Some(pid) = self.id.take() {
            unsafe { libc::kill(-pid, libc::SIGKILL) };
            self.keepalive.take();
            reap(pid);
        }
    }
}

impl Drop for Guardian {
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

/// Starts `command` in a new guardian's group; gogdl itself also dies with its parent.
fn spawn(command: &mut Command) -> std::io::Result<(Guardian, Child)> {
    let guardian = Guardian::new()?;
    command.process_group(guardian.id.expect("new guardian"));
    let parent = unsafe { libc::getpid() };
    unsafe {
        command.pre_exec(move || {
            libc::umask(0o077);
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            libc::signal(libc::SIGTERM, libc::SIG_DFL);
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 || libc::getppid() != parent
            {
                return Err(std::io::Error::other("gogdl owner exited"));
            }
            Ok(())
        });
    }
    let child = command.spawn()?;
    Ok((guardian, child))
}

/// The percentage in a gogdl progress line (`... Progress: 25.00 1/4, ...`).
pub(crate) fn percent(line: &str) -> Option<f64> {
    line.split_once("Progress: ")?
        .1
        .split_whitespace()
        .next()?
        .parse::<f64>()
        .ok()
        .filter(|p| p.is_finite())
        .map(|p| p.clamp(0.0, 100.0))
}

fn error_line(line: &str) -> bool {
    line.contains("ERROR") || line.contains("CRITICAL")
}

/// Where gogdl keeps its manifest of `game` under the `config` it runs with.
pub(crate) fn manifest(config: &Path, game: &str) -> PathBuf {
    config.join("heroic_gogdl/manifests").join(game)
}

/// Runs gogdl with `args` in `cwd` and its own private `config` folder, handing each stderr
/// line that is not an error to `line`, until it exits or `stop` asks.
pub(crate) fn run(
    program: &Path,
    args: &[OsString],
    cwd: &Path,
    config: &Path,
    stop: &dyn StopSignal,
    line: &mut dyn FnMut(&str),
) -> StoreResult<Ran> {
    files::private_dir(config)?;
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("PYTHONUNBUFFERED", "1")
        .env("GOGDL_CONFIG_PATH", config);
    let (mut guardian, mut child) = spawn(&mut command).map_err(|e| {
        error(
            codes::ENVIRONMENT_REQUIRED,
            "GOG support is missing. Reinstall MyGS",
        )
        .with_detail(format!("gogdl could not start: {e}"))
    })?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let stdout = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut out) = stdout {
            let _ = (&mut out).take(STDOUT_LIMIT).read_to_end(&mut bytes);
            let _ = std::io::copy(&mut out, &mut std::io::sink());
        }
        bytes
    });
    let (sender, lines) = mpsc::channel::<String>();
    let stderr = std::thread::spawn(move || {
        if let Some(err) = stderr {
            for text in BufReader::new(err).lines().map_while(Result::ok) {
                if sender.send(text).is_err() {
                    break;
                }
            }
        }
    });
    let mut errors = VecDeque::new();
    let mut tail = VecDeque::new();
    let (mut writer_failed, mut no_answer) = (false, false);
    let mut take = |text: String, errors: &mut VecDeque<String>| {
        if tail.len() == LAST_LINES {
            tail.pop_front();
        }
        tail.push_back(mygs_library::log::redact(&text).into_owned());
        if error_line(&text) {
            writer_failed |= text.contains("CRITICAL");
            no_answer |= text.contains("Could not fetch game data");
            if errors.len() == TAIL {
                errors.pop_front();
            }
            errors.push_back(mygs_library::log::redact(&text).into_owned());
        } else {
            line(&text);
        }
    };
    let mut stopped = false;
    loop {
        match lines.recv_timeout(Duration::from_millis(50)) {
            Ok(text) => take(text, &mut errors),
            // A worker left behind may hold stderr open; `finish` ends it, the lines left
            // are read after.
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(Duration::from_millis(50))
            }
        }
        if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
            break;
        }
        if stop.stopped() {
            stopped = true;
            // gogdl checkpoints on INT, as Legendary does.
            guardian.signal(libc::SIGINT);
            if !guardian.workers_end_within(&mut child, GRACE) {
                guardian.signal(libc::SIGTERM);
                guardian.workers_end_within(&mut child, GRACE);
            }
            break;
        }
    }
    // Download workers can outlive gogdl: the whole group ends here.
    guardian.terminate();
    let status = child.wait().ok();
    let _ = stderr.join();
    for text in lines.try_iter() {
        take(text, &mut errors);
    }
    let stdout = stdout.join().unwrap_or_default();
    Ok(Ran {
        status: status.filter(|_| !stopped),
        stopped,
        stdout,
        errors: errors.into(),
        tail: tail.into(),
        writer_failed,
        no_answer,
    })
}

pub(crate) const INCOMPLETE: &str = "Some of the game's files are missing or incomplete. Repair it";

/// The job error for a failed gogdl run, from its error lines.
pub(crate) fn failure(operation: &str, ran: &Ran) -> StoreError {
    // gogdl says these two on stdout only. Its other lines there may hold signed addresses.
    let stdout = String::from_utf8_lossy(&ran.stdout);
    let said = stdout
        .lines()
        .filter(|line| {
            line.starts_with("Writer exception") || line.starts_with("Unable to proceed")
        })
        .map(|line| mygs_library::log::redact(line).into_owned());
    let text = ran.errors.iter().cloned().chain(said);
    let text = text.collect::<Vec<_>>().join(" | ");
    let lower = text.to_ascii_lowercase();
    let any = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
    let failed = if any(&["no credentials", "[auth]", "unauthorized", "invalid_grant"]) {
        error(codes::SIGNIN_REQUIRED, "Sign in to GOG again")
    } else if any(&[
        "no space left",
        "errno 28",
        "not enough space",
        "not enough disk space",
    ]) {
        error(codes::STORAGE_FULL, "Free space or choose another folder")
    } else if any(&["permission denied", "errno 13", "read-only file system"]) {
        error(codes::STORAGE, "Check folder permissions")
    } else if ran.writer_failed {
        // Most likely a file that the player changed or removed and that the update patches.
        error(codes::INTEGRITY, INCOMPLETE)
    } else {
        error(
            codes::CONNECTION_REQUIRED,
            "GOG could not finish this. Try again",
        )
    };
    let status = ran
        .status
        .map_or_else(|| "none".into(), |status| status.to_string());
    mygs_library::log::line(
        "gogdl",
        &format!("{operation} failed status={status} cause={}", failed.code),
    );
    failed.with_detail(format!("status={status} {text}"))
}

static NEXT_RUN: AtomicU64 = AtomicU64::new(0);
pub(crate) const RUNS: &str = "runs";
const RUN_PREFIX: &str = "run-";

/// A private folder for one gogdl run holding gogdl's auth file. Removed when dropped.
pub(crate) struct AuthRun {
    dir: PathBuf,
}

impl AuthRun {
    /// With `token`, the auth file gogdl reads, stamped with the time it was issued.
    pub fn new(data: &Path, token: Option<&Value>) -> StoreResult<Self> {
        let runs = data.join(RUNS);
        files::private_dir(&runs)?;
        let dir = runs.join(format!(
            "{RUN_PREFIX}{}-{}",
            std::process::id(),
            NEXT_RUN.fetch_add(1, Ordering::Relaxed)
        ));
        files::remove_tree(&dir)?;
        files::private_dir(&dir)?;
        let run = Self { dir };
        if let Some(token) = token {
            files::write(&run.auth_file(), &json!({ CLIENT_ID: token }))?;
        }
        Ok(run)
    }

    pub fn auth_file(&self) -> PathBuf {
        self.dir.join("auth.json")
    }

    /// The credentials gogdl left, which may be refreshed.
    pub fn read_back(&self) -> Option<Value> {
        files::read::<Value>(&self.auth_file())
            .ok()
            .flatten()
            .map(|file| file[CLIENT_ID].clone())
            .filter(|c| c["refresh_token"].is_string())
    }
}

impl Drop for AuthRun {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Removes run folders of processes that are gone (a host that was killed mid-run).
pub(crate) fn remove_stale_runs(data: &Path) {
    for entry in std::fs::read_dir(data.join(RUNS))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        let dead = name
            .strip_prefix(RUN_PREFIX)
            .and_then(|rest| rest.split('-').next())
            .and_then(|pid| pid.parse::<u32>().ok())
            .is_some_and(|pid| {
                pid != std::process::id() && !Path::new("/proc").join(pid.to_string()).exists()
            });
        if dead {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The test binary runs again as a stand-in MyGS that starts a group and is SIGKILLed;
    /// the guardian must then end the group, including a worker without PDEATHSIG.
    #[test]
    fn the_group_dies_when_its_owner_is_killed() {
        const ROLE: &str = "MYGS_GOG_TEST_GUARDIAN_OWNER";
        if let Some(dir) = std::env::var_os(ROLE) {
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", "sleep 60 & echo $! > worker.pid; exec sleep 60"])
                .current_dir(dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let _owned = spawn(&mut command).unwrap();
            loop {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let mut owner = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "gogdl::tests::the_group_dies_when_its_owner_is_killed",
            ])
            .env(ROLE, dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid_file = dir.path().join("worker.pid");
        let deadline = Instant::now() + Duration::from_secs(20);
        let worker = loop {
            if let Ok(pid) = std::fs::read_to_string(&pid_file)
                && pid.ends_with('\n')
            {
                break pid.trim().to_owned();
            }
            assert!(Instant::now() < deadline, "the worker never started");
            std::thread::sleep(Duration::from_millis(20));
        };
        let stat = std::fs::read_to_string(format!("/proc/{worker}/stat")).unwrap();
        let group: i32 = stat
            .rsplit_once(')')
            .unwrap()
            .1
            .split_whitespace()
            .nth(2)
            .unwrap()
            .parse()
            .unwrap();
        assert_ne!(group, unsafe { libc::getpgrp() }, "gogdl has its own group");
        owner.kill().unwrap();
        owner.wait().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while (group_has_workers(group) || Path::new("/proc").join(group.to_string()).exists())
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !Path::new("/proc").join(&worker).exists(),
            "the worker outlived MyGS"
        );
        assert!(!group_has_workers(group), "the group outlived MyGS");
    }

    #[test]
    fn progress_lines_give_their_percentage() {
        let line = "[PROGRESS] INFO: = Progress: 25.00 1/4, Running for 00:00:01, ETA: 00:00:03";
        assert_eq!(percent(line), Some(25.0));
        assert_eq!(percent("[PROGRESS] INFO: = Progress: 140 4/4"), Some(100.0));
        assert_eq!(percent("[PROGRESS] INFO: = Downloaded: 0.50 MiB"), None);
        assert_eq!(percent("[PROGRESS] INFO: = Progress: nan 1/4"), None);
    }

    fn failed(lines: &[&str]) -> StoreError {
        let ran = Ran {
            status: None,
            stopped: false,
            stdout: vec![],
            errors: lines.iter().map(|l| l.to_string()).collect(),
            tail: vec![],
            writer_failed: lines.iter().any(|line| line.contains("CRITICAL")),
            no_answer: false,
        };
        failure("test", &ran)
    }

    #[test]
    fn gogdl_errors_map_to_job_categories() {
        assert_eq!(
            failed(&["[AUTH] ERROR: No credentials"]).code,
            codes::SIGNIN_REQUIRED
        );
        assert_eq!(
            failed(&["[DOWNLOAD] ERROR: OSError: [Errno 28] No space left on device"]).code,
            codes::STORAGE_FULL
        );
        assert_eq!(
            failed(&["[DOWNLOAD] ERROR: PermissionError: [Errno 13] Permission denied"]).code,
            codes::STORAGE
        );
        let reset = failed(&["[DOWNLOAD] ERROR: Connection reset"]);
        assert_eq!(reset.code, codes::CONNECTION_REQUIRED);
        assert!(reset.detail.contains("Connection reset"));
        // A writer that failed for no known reason fails again each time.
        let writer = "[TASK_EXEC] CRITICAL: Task writer failed";
        assert_eq!(failed(&[writer]).code, codes::INTEGRITY);
        let denied = "[X] ERROR: PermissionError: [Errno 13] Permission denied";
        assert_eq!(failed(&[denied, writer]).code, codes::STORAGE);
        for code in [codes::SIGNIN_REQUIRED, codes::STORAGE_FULL, codes::STORAGE] {
            assert!(codes::category(code).is_some());
        }
    }

    #[test]
    fn a_run_folder_is_private_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let token = json!({"access_token": "a", "refresh_token": "r"});
        let run = AuthRun::new(dir.path(), Some(&token)).unwrap();
        let file = run.auth_file();
        assert_eq!(run.read_back().unwrap()["refresh_token"], "r");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        drop(run);
        assert!(!file.exists() && !file.parent().unwrap().exists());
        let stale = dir.path().join(RUNS).join("run-4194303-0");
        std::fs::create_dir_all(&stale).unwrap();
        remove_stale_runs(dir.path());
        assert!(!stale.exists());
    }
}
