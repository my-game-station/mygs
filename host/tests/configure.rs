//! Offline owner configuration: `init`, `configure` and the worker's profile lock.
#[path = "support/pinned_host.rs"]
mod pinned_host;
use anyhow::Result;
use mygs_host::{HostConfig, IntegrationConfig};
use pinned_host::*;
use std::{
    io::{BufRead, BufReader, Write},
    process::Stdio,
    time::Duration,
};

struct OwnedChild(std::process::Child);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn configure(dir: &std::path::Path, bytes: &[u8]) -> std::process::Output {
    let mut child = mygs_host()
        .arg("configure")
        .arg(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).ok();
    child.wait_with_output().unwrap()
}
#[test]
fn bootstrap_applies_configuration_and_invalid_input_cannot_mutate() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("profile");
    let init = mygs_host().arg("init").arg(&dir).output()?;
    assert!(init.status.success());
    let next = HostConfig {
        name: "Integrated fixture".into(),
        bind: "127.0.0.1:0".parse()?,
        integration: Some(IntegrationConfig {
            api_socket: root.path().join("api.sock"),
            management_socket: root.path().join("management.sock"),
            local_game_lock: root.path().join("game.lock"),
        }),
        encoder_probe: false,
        ..Default::default()
    };
    assert!(
        configure(&dir, &serde_json::to_vec(&next)?)
            .status
            .success()
    );
    let updated = HostConfig::load(&dir.join("host.json"))?;
    assert_eq!(updated.name, "Integrated fixture");
    let bytes = std::fs::read(dir.join("host.json"))?;
    for invalid in [b"not-json".to_vec(), vec![b' '; 65537], b"{}".to_vec()] {
        let output = configure(&dir, &invalid);
        assert!(!output.status.success());
        assert_eq!(std::fs::read(dir.join("host.json"))?, bytes);
    }
    Ok(())
}
#[test]
fn active_standalone_worker_refuses_offline_configuration_and_second_worker() -> Result<()> {
    let dir = tempfile::tempdir()?;
    mygs_host::private_file::initialize_profile(
        dir.path(),
        HostConfig {
            bind: "127.0.0.1:0".parse()?,
            encoder_probe: false,
            ..Default::default()
        },
    )?;
    let mut child = OwnedChild(
        mygs_host()
            .arg("worker")
            .arg(dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    let stderr = child.0.stderr.take().unwrap();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines() {
            let Ok(line) = line else { break };
            if line.contains("MyGS host listening on ") {
                let _ = ready_tx.send(());
            }
        }
    });
    let result = (|| -> Result<()> {
        // Wait for the bound listener so the baseline includes startup writes.
        ready_rx.recv_timeout(Duration::from_secs(5))?;
        let before = std::fs::read(dir.path().join("host.json"))?;
        let mut config = HostConfig::load(&dir.path().join("host.json"))?;
        config.name = "Must not apply".into();
        assert!(
            !configure(dir.path(), &serde_json::to_vec(&config)?)
                .status
                .success()
        );
        assert_eq!(std::fs::read(dir.path().join("host.json"))?, before);
        let mut second = mygs_host()
            .arg("worker")
            .arg(dir.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let mut exited = None;
        for _ in 0..100 {
            exited = second.try_wait()?;
            if exited.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if exited.is_none() {
            second.kill()?;
            second.wait()?;
        }
        assert!(exited.is_some_and(|status| !status.success()));
        Ok(())
    })();
    child.0.kill()?;
    child.0.wait()?;
    reader.join().expect("worker log reader panicked");
    result
}

#[test]
fn configure_input_deadline_does_not_leave_stdin_reader_alive() -> Result<()> {
    let dir = tempfile::tempdir()?;
    mygs_host::private_file::initialize_profile(dir.path(), HostConfig::default())?;
    let before = std::fs::read(dir.path().join("host.json"))?;
    let mut child = OwnedChild(
        mygs_host()
            .arg("configure")
            .arg(dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(7);
    let mut exited = None;
    while std::time::Instant::now() < deadline {
        exited = child.0.try_wait()?;
        if exited.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        exited.is_some_and(|status| !status.success()),
        "configure survived the input deadline"
    );
    assert_eq!(std::fs::read(dir.path().join("host.json"))?, before);
    Ok(())
}

/// The real encoder probe loads the GPU for up to 90 s, so every test file that starts a
/// real worker must turn it off in the `host.json` it writes.
#[test]
fn fixture_hosts_do_not_start_the_encoder_probe() -> Result<()> {
    assert!(HostConfig::default().encoder_probe, "real hosts probe");
    let tests = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    for entry in std::fs::read_dir(tests)? {
        let path = entry?.path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        // Split so this file's own check is not a worker start.
        let start = concat!(".arg(\"wor", "ker\")");
        assert!(
            !text.contains(start) || text.contains("encoder_probe: false"),
            "{} starts a worker with the encoder probe on",
            path.display()
        );
    }
    Ok(())
}

/// The daemon may make this device's key before the worker's first start: initialization
/// keeps that key and still refuses any other leftover.
#[test]
fn initialization_keeps_a_key_made_first_and_refuses_other_leftovers() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let profile = dir.path().join("native");
    let key = mss_transport::ServerIdentity::load_or_create(profile.join("identity"))?;
    mygs_host::private_file::initialize_profile(&profile, HostConfig::default())?;
    let kept = mss_transport::ServerIdentity::load_or_create(profile.join("identity"))?;
    assert_eq!(kept.fingerprint(), key.fingerprint());
    let other = dir.path().join("other");
    std::fs::create_dir_all(&other)?;
    std::fs::write(other.join("stray"), b"x")?;
    assert!(mygs_host::private_file::initialize_profile(&other, HostConfig::default()).is_err());
    Ok(())
}
