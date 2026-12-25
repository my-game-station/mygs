//! Safe process-death proof. The separate fixture can write regular files only.
use anyhow::{Context, Result, ensure};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
fn fixture() -> Result<PathBuf> {
    // The test binary's depth under target/ depends on cargo's build layout.
    let exe = std::env::current_exe()?;
    let path = exe
        .ancestors()
        .map(|dir| dir.join("examples/guard_fixture"))
        .find(|path| path.is_file())
        .unwrap_or_default();
    ensure!(
        path.is_file(),
        "build safe helper first: cargo build -p myinput --example guard_fixture"
    );
    Ok(path)
}
fn logs(path: &Path) -> Result<Vec<Vec<u8>>> {
    Ok(std::fs::read_to_string(path)?
        .lines()
        .map(serde_json::from_str)
        .collect::<std::result::Result<_, _>>()?)
}
#[tokio::test]
#[ignore = "requires separately built regular-file guard_fixture; no physical devices"]
async fn killing_producer_neutralizes_surviving_guard_and_releases_its_lock() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let log = temp.path().join("output.log");
    let lock = temp.path().join("ownership.lock");
    let mut report = myinput::rawhid::neutral_output_report();
    report[11] = 1;
    report[12] = 40;
    report[13] = 100;
    let script = r#"import subprocess,sys,time
p=subprocess.Popen([sys.argv[1],sys.argv[2],sys.argv[3]],stdin=subprocess.PIPE,stdout=subprocess.PIPE,start_new_session=True)
assert p.stdout.readline()==b'READY\n'
report=bytes.fromhex(sys.argv[4]);packet=len(report).to_bytes(2,'big')+report
p.stdin.write(packet);p.stdin.flush()
print(p.pid,flush=True)
while True:
 time.sleep(.05);p.stdin.write(packet);p.stdin.flush()
"#;
    let hex = report
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let mut producer = tokio::process::Command::new("python3")
        .args(["-c", script])
        .arg(fixture()?)
        .arg(&log)
        .arg(&lock)
        .arg(hex)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdout =
        tokio::io::BufReader::new(producer.stdout.take().context("producer output missing")?);
    let mut child_pid = String::new();
    tokio::time::timeout(Duration::from_secs(3), stdout.read_line(&mut child_pid)).await??;
    ensure!(
        child_pid.trim().parse::<u32>().is_ok(),
        "fixture child did not start"
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if logs(&log).is_ok_and(|data| data.last() == Some(&report)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    let ownership = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock)?;
    ensure!(
        ownership.try_lock().is_err(),
        "guard did not own its lock before producer death"
    );
    drop(ownership);
    producer.kill().await?;
    let _ = producer.wait().await?;
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let neutral = logs(&log)
                .is_ok_and(|data| data.last() == Some(&myinput::rawhid::neutral_output_report()));
            let lock_free = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&lock)
                .is_ok_and(|file| file.try_lock().is_ok());
            if neutral && lock_free {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .context("guard did not neutralize after producer SIGKILL")?;
    ensure!(
        logs(&log)?.first() == Some(&report),
        "test never actuated its regular-file fixture"
    );
    Ok(())
}
#[tokio::test]
#[ignore = "requires regular-file guard_fixture; no physical devices"]
async fn malformed_and_partial_commands_fail_neutral_without_reopening_output() -> Result<()> {
    for payload in [vec![0, 1, 2], vec![0, 64, 2, 0, 0]] {
        let temp = tempfile::tempdir()?;
        let log = temp.path().join("out.log");
        let lock = temp.path().join("lock");
        let mut guard = tokio::process::Command::new(fixture()?)
            .arg(&log)
            .arg(&lock)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        guard
            .stdin
            .take()
            .context("fixture input missing")?
            .write_all(&payload)
            .await?;
        let output =
            tokio::time::timeout(Duration::from_secs(2), guard.wait_with_output()).await??;
        ensure!(!output.status.success(), "invalid report was accepted");
        ensure!(
            logs(&log)? == vec![myinput::rawhid::neutral_output_report()],
            "invalid command did not fail neutral"
        );
    }
    Ok(())
}
#[tokio::test]
#[ignore = "requires regular-file guard_fixture; no physical devices"]
async fn output_lease_expires_even_when_the_producer_pipe_stays_open() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let log = temp.path().join("out.log");
    let lock = temp.path().join("lock");
    let mut guard = tokio::process::Command::new(fixture()?)
        .arg(&log)
        .arg(&lock)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = guard.stdin.take().context("fixture input missing")?;
    let mut report = myinput::rawhid::neutral_output_report();
    report[11] = 1;
    report[12] = 40;
    report[13] = 100;
    let mut packet = (report.len() as u16).to_be_bytes().to_vec();
    packet.extend_from_slice(&report);
    input.write_all(&packet).await?;
    let start = Instant::now();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if logs(&log).is_ok_and(|r| r.len() >= 2) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    ensure!(
        start.elapsed() >= Duration::from_millis(200),
        "lease expired early"
    );
    ensure!(
        logs(&log)? == vec![report.clone(), myinput::rawhid::neutral_output_report()],
        "quiet output did not neutralize"
    );
    ensure!(
        guard.try_wait()?.is_none(),
        "quiet feedback killed the live guard"
    );
    // A fresh identical command must be applied again after expiry, not deduplicated.
    input.write_all(&packet).await?;
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if logs(&log).is_ok_and(|r| r.len() >= 3 && r.last() == Some(&report)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    drop(input);
    let output = tokio::time::timeout(Duration::from_secs(2), guard.wait_with_output()).await??;
    ensure!(output.status.success(), "guard failed on producer EOF");
    ensure!(
        logs(&log)?.last() == Some(&myinput::rawhid::neutral_output_report()),
        "EOF did not neutralize"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires regular-file guard_fixture; no physical devices"]
async fn incomplete_report_still_expires_with_open_producer() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let log = temp.path().join("out.log");
    let mut guard = tokio::process::Command::new(fixture()?)
        .arg(&log)
        .arg(temp.path().join("lock"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = guard.stdin.take().context("fixture input missing")?;
    input.write_all(&[0, 48, 2]).await?;
    let output = tokio::time::timeout(Duration::from_secs(2), guard.wait_with_output()).await??;
    ensure!(!output.status.success(), "partial report kept guard alive");
    ensure!(
        logs(&log)? == vec![myinput::rawhid::neutral_output_report()],
        "partial report did not neutralize"
    );
    drop(input);
    Ok(())
}
