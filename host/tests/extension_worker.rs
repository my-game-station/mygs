use anyhow::{Context, Result, ensure};
use std::{
    fs::File,
    io::Read,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

fn pipe() -> Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1; 2];
    ensure!(
        unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } == 0,
        "fixture pipe failed"
    );
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

struct Fixture {
    child: Child,
    monitor: Option<OwnedFd>,
    progress: File,
}

impl Fixture {
    fn start(dir: &Path, script: &str, args: &[&str], nested: bool) -> Result<Self> {
        let (read, monitor) = pipe()?;
        let (progress, write) = pipe()?;
        let (read_fd, write_fd) = (read.as_raw_fd(), write.as_raw_fd());
        // An unrelated inherited descriptor must stop at the job guardian.
        let extra_fd = unsafe { libc::fcntl(read_fd, libc::F_DUPFD_CLOEXEC, 64) };
        ensure!(extra_fd >= 64, "fixture duplicate descriptor failed");
        let extra = unsafe { OwnedFd::from_raw_fd(extra_fd) };
        let binary = env!("CARGO_BIN_EXE_myguardian");
        let mut command = Command::new(binary);
        command
            .env_clear()
            .env("FIXTURE_ALLOWED", "a value")
            .env("MYGS_JOB_PROGRESS_FD", write_fd.to_string())
            .env("MYGS_JOB_LIBRARY_PATH", "/fixture/lib")
            .current_dir(dir);
        if !nested {
            command.arg("--job");
        }
        command.args(["--monitor-fd", &read_fd.to_string()]);
        if !nested {
            command.args(["--progress-fd", &write_fd.to_string()]);
        }
        command
            .arg("--resource-root")
            .arg(dir.join("resources"))
            .arg("--");
        if nested {
            // This shell remains alive until the outer guardian signals it. Its
            // pipe keeps the nested monitor open until teardown starts. The shell picks a
            // free number for it: a fixed one can be the progress pipe's.
            command.args(["/bin/bash", "-c", r#"
                exec {monitor}< <(/bin/sleep 60)
                "$1" --job --monitor-fd "$monitor" --progress-fd "$2" --resource-root inner -- /bin/bash -c "$3" fixture "${@:4}" &
                wait
            "#, "outer-fixture", binary, &write_fd.to_string(), script]);
        } else {
            command.args(["/bin/bash", "-c", script, "fixture"]);
        }
        command.args(args);
        if !nested {
            command.args([read_fd.to_string(), extra_fd.to_string()]);
        }
        command.stdin(Stdio::null()).stdout(Stdio::null());
        unsafe {
            command.pre_exec(move || {
                for fd in [read_fd, write_fd, extra_fd] {
                    if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }

        let child = command.spawn()?;
        drop(extra);
        Ok(Self {
            child,
            monitor: Some(monitor),
            progress: progress.into(),
        })
    }

    fn wait(&mut self, limit: Duration) -> Result<ExitStatus> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            ensure!(
                Instant::now() < deadline,
                "guardian did not exit before fixture deadline"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.monitor.take();
        // Let the fixture guardian shut down even if an assertion failed.
        if self.wait(Duration::from_secs(17)).is_err() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn guarded_extension_worker_passes_only_its_environment_and_progress_fd() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut fixture = Fixture::start(
        temp.path(),
        r#"
        [[ "$PWD" == "$1" && "$2" == 'a b' && "$3" == '*;' ]] || exit 81
        [[ "$FIXTURE_ALLOWED" == 'a value' && ! -v PATH_SENTINEL && ! -v MYGS_RESOURCE_ROOT ]] || exit 82
        [[ "$LD_LIBRARY_PATH" == /fixture/lib && ! -v MYGS_JOB_LIBRARY_PATH ]] || exit 85
        [[ "$MYGS_JOB_PROGRESS_FD" -ge 3 && -p "/proc/$$/fd/$MYGS_JOB_PROGRESS_FD" ]] || exit 83
        [[ ! -e "/proc/$$/fd/$4" && ! -e "/proc/$$/fd/$5" ]] || exit 84
        printf 'fixture\n' >&"$MYGS_JOB_PROGRESS_FD"
    "#,
        &[temp.path().to_str().unwrap(), "a b", "*;"],
        false,
    )?;
    ensure!(
        fixture.wait(Duration::from_secs(30))?.success(),
        "fixture worker failed"
    );
    let mut progress = String::new();
    fixture.progress.read_to_string(&mut progress)?;
    assert_eq!(progress, "fixture\n");
    assert!(!temp.path().join("resources").exists());
    Ok(())
}

fn fixture_pids(file: PathBuf, count: usize) -> Result<Vec<i32>> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(text) = std::fs::read_to_string(&file) {
            let pids: Vec<_> = text
                .lines()
                .filter_map(|line| line.parse::<i32>().ok())
                .collect();
            if pids.len() == count {
                return Ok(pids);
            }
        }
        ensure!(Instant::now() < deadline, "fixture worker did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn guarded_extension_worker_reaps_children_after_cancel_or_monitor_close() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("pids");
    let mut fixture = Fixture::start(
        temp.path(),
        r#"
        trap 'echo term > "$1.term"; exit 0' TERM
        echo "$$" > "$1"
        while :; do /bin/sleep 0.05; done
    "#,
        &[file.to_str().context("non-UTF-8 fixture path")?],
        false,
    )?;
    let pids = fixture_pids(file.clone(), 1)?;
    assert_eq!(
        unsafe { libc::kill(fixture.child.id() as i32, libc::SIGTERM) },
        0
    );
    assert!(fixture.wait(Duration::from_secs(30))?.success());
    assert!(file.with_extension("term").exists());
    assert_reaped(pids);

    // Ordinary outer guardian shutdown must give the nested job guardian its
    // production grace even if the stubborn descendant changes process group.
    let mut fixture = Fixture::start(
        temp.path(),
        r#"
        echo "$$" > "$1"
        /usr/bin/setsid /bin/bash -c 'trap "" TERM; echo "$$" >> "$1"; exec /bin/sleep 60' descendant "$1" &
        wait
    "#,
        &[file.to_str().unwrap()],
        true,
    )?;
    let pids = fixture_pids(file, 2)?;
    let stopped = Instant::now();
    fixture.monitor.take();
    assert!(fixture.wait(Duration::from_secs(17))?.success());
    assert!(stopped.elapsed() >= Duration::from_secs(10));
    assert_reaped(pids);
    Ok(())
}

fn assert_reaped(pids: Vec<i32>) {
    for pid in pids {
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "owned PID {pid} is still present"
        );
    }
}

#[test]
fn guarded_job_lines_pass_stdout_and_return_the_worker_exit_code() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (monitor_read, monitor_write) = pipe()?;
    let (progress_read, progress_write) = pipe()?;
    let (monitor_read_fd, monitor_write_fd) = (monitor_read.as_raw_fd(), monitor_write.as_raw_fd());
    let (progress_read_fd, progress_write_fd) =
        (progress_read.as_raw_fd(), progress_write.as_raw_fd());
    let mut command = Command::new(env!("CARGO_BIN_EXE_myguardian"));
    command
        .env_clear()
        .args([
            "--job-lines",
            "--monitor-fd",
            &monitor_read_fd.to_string(),
            "--progress-fd",
            &progress_write_fd.to_string(),
            "--resource-root",
        ])
        .arg(temp.path().join("resources"))
        .args([
            "--",
            "/bin/bash",
            "-c",
            "printf 'progress 0.5 Working\\n'; printf 'plain\\n'; printf 'err\\n' >&2; exit 7",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    unsafe {
        command.pre_exec(move || {
            for fd in [
                monitor_read_fd,
                monitor_write_fd,
                progress_read_fd,
                progress_write_fd,
            ] {
                if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    drop(monitor_read);
    drop(progress_read);
    drop(progress_write);
    let mut stdout = child.stdout.take().context("no guarded stdout")?;
    let status = child.wait()?;
    drop(monitor_write);
    let mut output = String::new();
    stdout.read_to_string(&mut output)?;
    assert_eq!(status.code(), Some(7));
    assert_eq!(output, "progress 0.5 Working\nplain\n");
    Ok(())
}

#[test]
fn outer_guardian_sweeps_reparented_workers_when_job_guardian_dies() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("pids");
    let mut fixture = Fixture::start(
        temp.path(),
        r#"
        printf '%s\n' "$PPID" "$$" > "$1"
        /usr/bin/setsid /bin/bash -c 'trap "" TERM; echo "$$" >> "$1"; exec /bin/sleep 60' descendant "$1" &
        wait
    "#,
        &[file.to_str().unwrap()],
        true,
    )?;
    let pids = fixture_pids(file, 3)?;
    assert_eq!(unsafe { libc::kill(pids[0], libc::SIGKILL) }, 0);
    fixture.monitor.take();
    assert!(fixture.wait(Duration::from_secs(5))?.success());
    assert_reaped(pids);
    Ok(())
}
