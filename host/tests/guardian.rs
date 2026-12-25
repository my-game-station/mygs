use anyhow::{Context, Result};
use std::{
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
fn alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}
fn fixture(root: &Path, kill_worker: bool) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let pidfile = temp.path().join("owned-pids");
    // Worker, child and grandchild all ignore TERM; cleanup must escalate and reap.
    let script = r#"trap '' TERM
 echo $$ > "$1"
 sh -c 'trap "" TERM; sleep 1000 & echo $! >> "$1"; wait' fixture "$1" &
 echo $! >> "$1"
 wait"#;
    let mut guardian = Command::new(env!("CARGO_BIN_EXE_myguardian"))
        .args(["--monitor-fd", "0", "--resource-root"])
        .arg(root)
        .arg("--")
        .args(["/bin/sh", "-c", script, "fixture"])
        .arg(&pidfile)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let write = guardian.stdin.take().context("monitor write pipe")?;
    let began = Instant::now();
    let pids = loop {
        if let Ok(s) = std::fs::read_to_string(&pidfile) {
            let pids: Vec<i32> = s.lines().filter_map(|s| s.parse().ok()).collect();
            if pids.len() >= 3 {
                break pids;
            }
        }
        if began.elapsed() > Duration::from_secs(30) {
            let _ = guardian.kill();
            anyhow::bail!("fixture never started")
        };
        std::thread::sleep(Duration::from_millis(10));
    };
    std::fs::write(root.join("owned-resource"), "fixture")?;
    if kill_worker {
        assert_eq!(unsafe { libc::kill(pids[0], libc::SIGKILL) }, 0)
    } else {
        drop(write)
    }
    let began = Instant::now();
    let status = loop {
        if let Some(s) = guardian.try_wait()? {
            break s;
        }
        if began.elapsed() > Duration::from_secs(7) {
            let _ = guardian.kill();
            anyhow::bail!("guardian failed cleanup bound")
        };
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(if kill_worker { 137 } else { 0 }));
    for pid in pids {
        assert!(
            !alive(pid),
            "owned pid {pid} still exists (including zombie)"
        )
    }
    assert!(!root.exists());
    Ok(())
}
#[test]
fn eof_cleans_tree_and_private_resources() -> Result<()> {
    let t = tempfile::tempdir()?;
    fixture(&t.path().join("resources"), false)
}
#[test]
fn worker_sigkill_cleans_tree_and_private_resources() -> Result<()> {
    let t = tempfile::tempdir()?;
    fixture(&t.path().join("resources"), true)
}
#[test]
fn refuses_existing_resource_root_without_deleting_it() -> Result<()> {
    let t = tempfile::tempdir()?;
    let marker = t.path().join("keep");
    std::fs::write(&marker, b"keep")?;
    let result = Command::new(env!("CARGO_BIN_EXE_myguardian"))
        .args(["--monitor-fd", "0", "--resource-root"])
        .arg(t.path())
        .args(["--", "/bin/sleep", "1000"])
        .stdin(Stdio::null())
        .output()?;
    assert!(!result.status.success());
    assert_eq!(std::fs::read(marker)?, b"keep");
    Ok(())
}
