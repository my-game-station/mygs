//! Owner-only launch contract tests using harmless temporary executables. Every test pins this
//! process's home first (`hermetic_home`): a context's clear reads the Steam session under the
//! config directory, and the owner's real one holds a lease while a Steam game runs.
mod support;
use mygs_host::{
    feature::{self, TrustedClient},
    launch_resolver,
};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use support::library_fixture::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const ID: &str = "0000000000000000000000000000000000000000000000000000000000000001";
fn client() -> TrustedClient {
    TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: "00000000-0000-4000-8000-000000000001".into(),
        name: "Fixture".into(),
    }
}
async fn owner(
    path: &std::path::Path,
    response: serde_json::Value,
) -> tokio::task::JoinHandle<serde_json::Value> {
    owner_reply(path, 200, response).await
}
async fn owner_reply(
    path: &std::path::Path,
    status: u16,
    response: serde_json::Value,
) -> tokio::task::JoinHandle<serde_json::Value> {
    let listener = tokio::net::UnixListener::bind(path).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        let bytes = serde_json::to_vec(&response).unwrap();
        let header =
            json!({"status":status,"content_type":"application/json","length":bytes.len()});
        stream
            .write_all(format!("{header}\n").as_bytes())
            .await
            .unwrap();
        stream.write_all(&bytes).await.unwrap();
        stream.shutdown().await.unwrap();
        serde_json::from_str(&line).unwrap()
    })
}
#[tokio::test]
async fn steam_launch_requirements_survive_owner_ipc_without_trusting_raw_messages()
-> anyhow::Result<()> {
    hermetic_home();
    use mygs_store_steam::policy::LaunchRequirement;
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let socket = dir.path().join("api.sock");
    for requirement in [
        LaunchRequirement::SignIn,
        LaunchRequirement::IndependentEnvironment,
        LaunchRequirement::RuntimeSetup,
    ] {
        let task = owner_reply(
            &socket,
            409,
            json!({"error":requirement.code(),"message":"private /home/owner/path token=secret"}),
        )
        .await;
        let error = launch_resolver::resolve(&socket, &client(), ID)
            .await
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<LaunchRequirement>(),
            Some(&requirement)
        );
        assert_eq!(error.to_string(), requirement.to_string());
        assert!(!format!("{error:#}").contains("secret"));
        task.await?;
        std::fs::remove_file(&socket)?;
    }
    for (status, code) in [(409, "unknown-error"), (404, "steam-signin-required")] {
        let task = owner_reply(
            &socket,
            status,
            json!({"error":code,"message":"private token=secret"}),
        )
        .await;
        let error = launch_resolver::resolve(&socket, &client(), ID)
            .await
            .unwrap_err();
        assert!(error.downcast_ref::<LaunchRequirement>().is_none());
        assert!(!format!("{error:#}").contains("secret"));
        task.await?;
        std::fs::remove_file(&socket)?;
    }
    Ok(())
}
#[tokio::test]
async fn local_launch_prerequisite_failures_keep_their_recovery_code() -> anyhow::Result<()> {
    hermetic_home();
    use mygs_store_steam::policy::LaunchRequirement;
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let socket = dir.path().join("api.sock");
    for requirement in [
        LaunchRequirement::SignIn,
        LaunchRequirement::IndependentEnvironment,
        LaunchRequirement::RuntimeSetup,
    ] {
        let task = owner_reply(&socket, 409, json!({"error":requirement.code()})).await;
        let error = launch_resolver::launch_local_attempt(
            dir.path(),
            &socket,
            &dir.path().join("game.lock"),
            &client().id,
            ID,
            std::process::id(),
            None,
            None,
            None,
            launch_resolver::LocalPlayPath::Wayland,
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.downcast_ref::<LaunchRequirement>(),
            Some(&requirement)
        );
        assert_eq!(
            format!("{error:#}"),
            format!("{}: {}", requirement.code(), requirement)
        );
        task.await?;
        std::fs::remove_file(&socket)?;
    }
    Ok(())
}

#[tokio::test]
async fn resolves_complete_argv_and_injects_trusted_identity() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let socket = dir.path().join("api.sock");
    let args = ["--game", "/fixture path/game.bin", "--custom", "two words"];
    let task = owner(&socket, json!({"id":ID,"name":"Fixture", "executable":"/usr/bin/true","args":args,"cwd":dir.path(),"env":{}})).await;
    let game = launch_resolver::resolve(&socket, &client(), ID).await?;
    assert_eq!(game.args, args);
    let sent = task.await?;
    assert_eq!(sent["client"], json!(client()));
    assert_eq!(sent["body"], json!({"game":ID}));
    assert_eq!(sent["path"], "/mygs/internal/resolve-launch");
    Ok(())
}
#[tokio::test]
async fn runtime_retry_keeps_the_explicit_cloud_choice_on_the_owner_wire() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let socket = dir.path().join("api.sock");
    let task = owner(&socket,json!({"id":ID,"name":"Fixture","executable":"/usr/bin/true","args":[],"cwd":dir.path(),"env":{}})).await;
    launch_resolver::resolve_local_planned_attempt(
        &socket,
        &client(),
        ID,
        None,
        Some("cloud-local"),
        Some("installed-fixture"),
    )
    .await?;
    let sent = task.await?;
    assert_eq!(
        sent["body"],
        json!({"game":ID,"launch_action":"cloud-local","runtime_runner_id":"installed-fixture"})
    );
    assert_eq!(sent["path"], "/mygs/internal/resolve-local-launch");
    Ok(())
}

#[tokio::test]
async fn rejects_invalid_owner_launch_paths_and_environment() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    for patch in [
        json!({"executable":"relative"}),
        json!({"cwd":"relative"}),
        json!({"env":{"DISPLAY":":0"}}),
        json!({"env":{"MSS_SESSION_RUNTIME":"/tmp"}}),
        json!({"args":["--streaming-only"]}),
        json!({"args":["--streaming-socket=bad"]}),
        json!({"id":"wrong"}),
    ] {
        let socket = dir.path().join("api.sock");
        let mut response = json!({"id":ID,"name":"Fixture","executable":"/usr/bin/true","args":[],"cwd":dir.path(),"env":{}});
        response
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let task = owner(&socket, response).await;
        assert!(
            launch_resolver::resolve(&socket, &client(), ID)
                .await
                .is_err()
        );
        task.await?;
        std::fs::remove_file(&socket)?;
    }
    Ok(())
}
#[test]
fn internal_routes_cannot_be_forwarded_remotely() {
    hermetic_home();
    for path in [
        "/mygs/internal/resolve-launch",
        "/mygs/internal/resolve-local-launch",
        "/mygs/internal/session-runtime",
    ] {
        let request = feature::FeatureRequest {
            request_id: 1,
            method: "POST".into(),
            path: path.into(),
            body: Some(json!({"game":ID})),
            if_none_match: None,
        };
        assert!(request.validate().is_err());
    }
}

fn integration(dir: &std::path::Path) -> mygs_host::IntegrationConfig {
    mygs_host::IntegrationConfig {
        api_socket: dir.join("api.sock"),
        management_socket: dir.join("management.sock"),
        local_game_lock: dir.join("emulator.lock"),
    }
}
fn fixture_game(dir: &std::path::Path, executable: &str, args: Vec<String>) -> mss_session::Game {
    mss_session::Game {
        process_visibility: Default::default(),
        id: ID.into(),
        name: "Fixture".into(),
        executable: executable.into(),
        args,
        cwd: Some(dir.into()),
        env: Default::default(),
    }
}
async fn runtime_owner(
    dir: &std::path::Path,
) -> anyhow::Result<(
    tokio::task::JoinHandle<()>,
    tokio::sync::mpsc::UnboundedReceiver<String>,
)> {
    let config = integration(dir);
    let listener = tokio::net::UnixListener::bind(&config.api_socket)?;
    std::fs::set_permissions(&config.api_socket, std::fs::Permissions::from_mode(0o600))?;
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let mut token = None;
        let mut claimed = false;
        let mut active = false;
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            let request: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["client"], json!(client()));
            let body = &request["body"];
            let state = body["state"].as_str().unwrap();
            assert_eq!(body["game"], ID);
            if state == "starting" {
                token = Some(body["reservation_token"].clone());
                claimed = false;
                active = true;
            }
            if state == "closed" {
                active = false;
            }
            assert_eq!(Some(body["reservation_token"].clone()), token);
            let status = if state == "claim" && (claimed || !active) {
                409
            } else {
                200
            };
            if state == "claim" {
                claimed = true;
            }
            tx.send(state.into()).unwrap();
            let bytes = serde_json::to_vec(
                &json!({"ok":status==200,"local_game_lock":config.local_game_lock,"acquired":true}),
            )
            .unwrap();
            let header =
                json!({"status":status,"content_type":"application/json","length":bytes.len()});
            stream
                .write_all(format!("{header}\n").as_bytes())
                .await
                .unwrap();
            stream.write_all(&bytes).await.unwrap();
            stream.shutdown().await.unwrap();
        }
    });
    Ok((task, rx))
}
fn lock_free(path: &std::path::Path) -> bool {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .unwrap();
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

/// A game that touches `started`, then waits for `release` (30 s at most) in its directory.
const HELD_GAME: &str = "import time;from pathlib import Path;Path('started').touch();deadline=time.monotonic()+30\nwhile not Path('release').exists() and time.monotonic()<deadline: time.sleep(.01)";

/// Runs the launch guard of `request` on [`HELD_GAME`] in `dir`: `while_running` runs once the
/// game has started, then the game is released and the guard must end successfully. The limits
/// only bound a hang, so a busy PC does not fail the test.
async fn run_held_game<T>(
    dir: &Path,
    request: &Path,
    envs: &[(&str, &Path)],
    owner: tokio::task::JoinHandle<()>,
    while_running: impl FnOnce() -> T,
) -> anyhow::Result<T> {
    let limit = std::time::Duration::from_secs(30);
    let child = mygs_host_async_in(dir)
        .arg("launch-guard")
        .arg(request)
        .envs(envs.iter().copied())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let appeared = tokio::time::timeout(limit, async {
        while !dir.join("started").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await;
    let seen = while_running();
    std::fs::write(dir.join("release"), b"finish")?;
    let output = tokio::time::timeout(limit, child.wait_with_output()).await??;
    owner.abort();
    let _ = owner.await;
    appeared?;
    assert!(
        output.status.success(),
        "guard failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(seen)
}
#[tokio::test]
async fn guard_isolates_only_game_while_preserving_host_identity_and_lock() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let host_namespace = std::fs::read_link("/proc/self/ns/pid")?;
    let script = r#"import os,sys,fcntl
from pathlib import Path
fd = int(os.environ['MYGS_EMULATOR_LOCK_FD'])
assert os.fstat(fd) == os.stat(os.environ['MYGS_EMULATOR_LOCK_PATH'])
with open(os.environ['MYGS_EMULATOR_LOCK_PATH'], 'r+') as competing:
    try:
        fcntl.flock(competing, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        pass
    else:
        raise AssertionError('lifetime lock not held')
assert os.readlink('/proc/self/ns/pid') != sys.argv[1], 'game shares host PID namespace'
assert not Path('/proc', sys.argv[2], 'stat').exists(), 'game can inspect host owner'
assert os.listdir('/dev/snd') == []
Path('started').write_text('owned')
"#;
    let game = fixture_game(
        dir.path(),
        "/usr/bin/python3",
        vec![
            "-c".into(),
            script.into(),
            host_namespace.to_string_lossy().into_owned(),
            std::process::id().to_string(),
        ],
    );
    let (owner, _events) = runtime_owner(dir.path()).await?;
    let context = launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?;
    context.prepare().await?;
    let file = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, false)?;
    let mut command = mygs_host_async();
    command
        .arg("launch-guard")
        .arg(file.path())
        .kill_on_drop(true);
    let output =
        tokio::time::timeout(std::time::Duration::from_secs(5), command.output()).await??;
    owner.abort();
    owner.await.ok();
    assert!(
        output.status.success(),
        "audio-isolated guard failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("started"))?,
        "owned"
    );
    assert!(
        !file.path().exists(),
        "guard must consume its one-use request"
    );
    assert!(lock_free(&integration(dir.path()).local_game_lock));
    Ok(())
}
#[tokio::test]
async fn direct_elf_guard_inherits_lifetime_lock_and_consumes_request_once() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let script = "import os,fcntl,time,sys,json; from pathlib import Path; fd=int(os.environ['MYGS_EMULATOR_LOCK_FD']); os.fstat(fd); Path('started.json').write_text(json.dumps(sys.argv[1:])); time.sleep(60)";
    let game = fixture_game(
        dir.path(),
        "/usr/bin/python3",
        vec!["-c".into(), script.into(), "argument with spaces".into()],
    );
    let (owner, mut events) = runtime_owner(dir.path()).await?;
    let context = launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?;
    context.prepare().await?;
    let file = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, false)?;
    let mut child = mygs_host_async()
        .arg("launch-guard")
        .arg(file.path())
        .kill_on_drop(true)
        .spawn()?;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !dir.path().join("started.json").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert_eq!(
        std::fs::read_to_string(dir.path().join("started.json"))?,
        "[\"argument with spaces\"]"
    );
    assert!(!lock_free(&integration(dir.path()).local_game_lock));
    assert!(!file.path().exists());
    assert!(
        !mygs_host_async()
            .arg("launch-guard")
            .arg(file.path())
            .output()
            .await?
            .status
            .success()
    );
    child.kill().await?;
    child.wait().await?;
    // PID namespace teardown runs after the killed guard is reaped. Wait for
    // its kernel-owned descendants to release their inherited lock as well.
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !lock_free(&integration(dir.path()).local_game_lock) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await?;
    context.clear().await?;
    let mut states = Vec::new();
    while let Ok(state) = events.try_recv() {
        states.push(state);
    }
    assert_eq!(states, ["starting", "claim", "acquired", "closed"]);
    owner.abort();
    owner.await.ok();
    Ok(())
}
#[tokio::test]
async fn failed_exec_clears_context_and_releases_lifetime_lock() -> anyhow::Result<()> {
    hermetic_home();
    for local in [false, true] {
        let dir = tempfile::tempdir()?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        let executable = dir.path().join("broken-fixture");
        std::fs::write(&executable, b"#!/does/not/exist\n")?;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))?;
        let game = fixture_game(dir.path(), executable.to_str().unwrap(), vec![]);
        let (owner, mut events) = runtime_owner(dir.path()).await?;
        let context =
            launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?;
        context.prepare().await?;
        let file = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, local)?;
        let result = mygs_host_async()
            .arg("launch-guard")
            .arg(file.path())
            .output()
            .await?;
        assert!(!result.status.success());
        assert!(!file.path().exists());
        assert!(lock_free(&integration(dir.path()).local_game_lock));
        let mut states = Vec::new();
        while let Ok(state) = events.try_recv() {
            states.push(state);
        }
        assert_eq!(states, ["starting", "claim", "acquired", "closed"]);
        owner.abort();
        owner.await.ok();
    }
    Ok(())
}
#[tokio::test]
async fn guard_refuses_dead_owner_before_claim_or_exec() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let game = fixture_game(dir.path(), "/usr/bin/true", vec![]);
    let context = launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?;
    let file = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, false)?;
    let mut owner = tokio::process::Command::new("/usr/bin/sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()?;
    let pid = owner.id().unwrap();
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let start = stat
        .rsplit_once(") ")
        .unwrap()
        .1
        .split_whitespace()
        .nth(19)
        .unwrap();
    let mut data: serde_json::Value = serde_json::from_slice(&std::fs::read(file.path())?)?;
    data["context"]["owner_pid"] = json!(pid);
    data["context"]["owner_start"] = json!(start);
    std::fs::write(file.path(), serde_json::to_vec(&data)?)?;
    owner.kill().await?;
    owner.wait().await?;
    let result = mygs_host_async()
        .arg("launch-guard")
        .arg(file.path())
        .output()
        .await?;
    assert!(!result.status.success());
    assert!(!file.path().exists());
    assert!(!integration(dir.path()).local_game_lock.exists());
    Ok(())
}

async fn wait_file(path: &std::path::Path) -> anyhow::Result<()> {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !path.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

async fn wait_pid(path: &Path) -> anyhow::Result<u32> {
    let pid = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Ok(contents) = std::fs::read_to_string(path)
                && let Ok(pid) = contents.trim().parse()
            {
                return pid;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(pid)
}

struct Reap(PathBuf);

impl Drop for Reap {
    fn drop(&mut self) {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        use std::time::{Duration, Instant};

        let Ok(contents) = std::fs::read_to_string(&self.0) else {
            return;
        };
        let Ok(pid) = contents.trim().parse::<u32>() else {
            return;
        };
        let Some(fixture_dir) = self.0.parent().and_then(|dir| dir.canonicalize().ok()) else {
            return;
        };

        // Pin the process before checking its identity so PID reuse cannot redirect the signal.
        // The fixture must run in the pid file's directory: a child elsewhere is not killed.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
        if fd < 0 {
            return;
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        if !std::fs::read_link(format!("/proc/{pid}/cwd")).is_ok_and(|cwd| cwd == fixture_dir)
            || !std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|cmdline| {
                cmdline
                    .windows(b"python".len())
                    .any(|part| part == b"python")
            })
        {
            return;
        }
        unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                fd.as_raw_fd(),
                libc::SIGKILL,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            );
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while !gone(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// How long a guard may take to drain fixtures that ignore SIGTERM: the full TERM grace,
/// the SIGKILL and some slack.
fn drain_limit() -> std::time::Duration {
    launch_resolver::GAME_TERM_GRACE + std::time::Duration::from_secs(7)
}

fn gone(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat
            .rsplit_once(") ")
            .is_some_and(|(_, fields)| fields.starts_with("Z ")),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

#[tokio::test]
async fn wait_pid_ignores_an_empty_file_until_the_pid_is_written() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("escaped");
    std::fs::write(&path, "")?;
    let writer = {
        let p = path.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            std::fs::write(p, "4242").unwrap();
        })
    };
    assert_eq!(wait_pid(&path).await?, 4242);
    writer.await?;
    Ok(())
}

#[tokio::test]
async fn setsid_fixture_is_reaped_when_the_test_fails_early() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    let pidfile = dir.path().join("escaped");
    let script = "import os,time\nif os.fork()==0:\n os.setsid()\n open('escaped.tmp','w').write(str(os.getpid()))\n os.rename('escaped.tmp','escaped')\n time.sleep(30)\n";
    std::process::Command::new("/usr/bin/python3")
        .args(["-c", script])
        .current_dir(dir.path())
        .status()?;
    let reap = Reap(pidfile.clone());
    let pid = wait_pid(&pidfile).await?;
    drop(reap);
    assert!(gone(pid));
    Ok(())
}

fn with_owner(
    context: launch_resolver::RuntimeContext,
    pid: u32,
) -> anyhow::Result<launch_resolver::RuntimeContext> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let start = stat
        .rsplit_once(") ")
        .unwrap()
        .1
        .split_whitespace()
        .nth(19)
        .unwrap();
    let mut value = serde_json::to_value(context)?;
    value["owner_pid"] = json!(pid);
    value["owner_start"] = json!(start);
    Ok(serde_json::from_value(value)?)
}
// The game records namespace-local PIDs. Observe the trusted guard's actual
// descendants from the host namespace so cleanup assertions cover real processes.
fn host_descendants(parent: u32) -> anyhow::Result<Vec<u32>> {
    let mut result = Vec::new();
    let mut pending = vec![parent];
    while let Some(pid) = pending.pop() {
        for thread in std::fs::read_dir(format!("/proc/{pid}/task"))? {
            let children = std::fs::read_to_string(thread?.path().join("children"))?;
            for child in children.split_whitespace() {
                let child = child.parse()?;
                if !result.contains(&child) {
                    result.push(child);
                    pending.push(child);
                }
            }
        }
    }
    Ok(result)
}
/// A launcher-style wrapper: runs `libexec/game-native` beside it as a child and waits.
const WRAPPER: &str = "#!/usr/bin/python3\nimport os,subprocess,sys\nsys.exit(subprocess.call([os.path.join(os.path.dirname(os.path.realpath(__file__)),'libexec','game-native'),*sys.argv[1:]]))\n";

#[tokio::test]
async fn owner_death_drains_term_ignoring_direct_and_wrapper_process_groups() -> anyhow::Result<()>
{
    hermetic_home();
    for wrapper in [false, true] {
        let dir = tempfile::tempdir()?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        let mut host = tokio::process::Command::new("/usr/bin/sleep")
            .arg("60")
            .kill_on_drop(true)
            .spawn()?;
        let script = "import os,signal,subprocess,time,json; from pathlib import Path; signal.signal(signal.SIGTERM,signal.SIG_IGN); child=subprocess.Popen(['/usr/bin/python3','-c','import signal,time; signal.signal(signal.SIGTERM,signal.SIG_IGN); time.sleep(20)']); Path('pids.json').write_text(json.dumps([os.getpid(),child.pid])); time.sleep(20)";
        let game = if wrapper {
            let prefix = dir.path().join("installation");
            std::fs::create_dir_all(prefix.join("libexec"))?;
            let guard = prefix.join("game-wrapper");
            std::fs::write(&guard, WRAPPER)?;
            std::fs::set_permissions(&guard, std::fs::Permissions::from_mode(0o700))?;
            let native = prefix.join("libexec/game-native");
            std::fs::write(&native, format!("#!/usr/bin/python3\n{script}\n"))?;
            std::fs::set_permissions(&native, std::fs::Permissions::from_mode(0o700))?;
            fixture_game(
                dir.path(),
                guard.to_str().unwrap(),
                vec!["--game".into(), "harmless fixture".into()],
            )
        } else {
            fixture_game(
                dir.path(),
                "/usr/bin/python3",
                vec!["-c".into(), script.into()],
            )
        };
        let (owner, _events) = runtime_owner(dir.path()).await?;
        let context = with_owner(
            launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?,
            host.id().unwrap(),
        )?;
        context.prepare().await?;
        let file = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, false)?;
        let mut guard = mygs_host_async()
            .arg("launch-guard")
            .arg(file.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        wait_file(&dir.path().join("pids.json")).await?;
        let pids = host_descendants(guard.id().unwrap())?;
        assert!(pids.len() >= 2, "fixture must have a child and grandchild");
        assert!(!lock_free(&integration(dir.path()).local_game_lock));
        host.kill().await?;
        host.wait().await?;
        tokio::time::timeout(drain_limit(), guard.wait()).await??;
        for pid in pids {
            assert!(
                !std::path::Path::new(&format!("/proc/{pid}")).exists(),
                "owned child {pid} was not reaped"
            );
        }
        assert!(lock_free(&integration(dir.path()).local_game_lock));
        if wrapper {
            assert!(!dir.path().join("installation/_CrashCapture").exists());
        }
        owner.abort();
        owner.await.ok();
    }
    Ok(())
}
#[tokio::test]
async fn cancelled_guard_drains_its_child_without_waiting_for_owner_death() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let script = "import signal,time; from pathlib import Path; signal.signal(signal.SIGTERM,signal.SIG_IGN); Path('started').touch(); time.sleep(20)";
    let game = fixture_game(
        dir.path(),
        "/usr/bin/python3",
        vec!["-c".into(), script.into()],
    );
    let (owner, _events) = runtime_owner(dir.path()).await?;
    let context = launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?;
    context.prepare().await?;
    let file = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, false)?;
    let mut guard = mygs_host_async()
        .arg("launch-guard")
        .arg(file.path())
        .kill_on_drop(true)
        .spawn()?;
    wait_file(&dir.path().join("started")).await?;
    unsafe {
        libc::kill(guard.id().unwrap() as i32, libc::SIGTERM);
    }
    tokio::time::timeout(drain_limit(), guard.wait()).await??;
    assert!(lock_free(&integration(dir.path()).local_game_lock));
    owner.abort();
    owner.await.ok();
    Ok(())
}

#[tokio::test]
async fn abrupt_supervisor_death_kills_wrapper_and_its_native_child() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let prefix = dir.path().join("installation");
    std::fs::create_dir_all(prefix.join("libexec"))?;
    let wrapper = prefix.join("game-wrapper");
    std::fs::write(&wrapper, WRAPPER)?;
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700))?;
    let native = prefix.join("libexec/game-native");
    std::fs::write(
        &native,
        "#!/usr/bin/python3\nimport os,time,signal\nfrom pathlib import Path\nsignal.signal(signal.SIGTERM,signal.SIG_IGN)\nPath('native-pid').write_text(str(os.getpid()))\ntime.sleep(20)\n",
    )?;
    std::fs::set_permissions(&native, std::fs::Permissions::from_mode(0o700))?;
    let game = fixture_game(
        dir.path(),
        wrapper.to_str().unwrap(),
        vec!["--game".into(), "fixture".into()],
    );
    let (owner, _events) = runtime_owner(dir.path()).await?;
    let context = launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?;
    context.prepare().await?;
    let file = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, false)?;
    let mut guard = mygs_host_async()
        .arg("launch-guard")
        .arg(file.path())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    wait_file(&dir.path().join("native-pid")).await?;
    let pids = host_descendants(guard.id().unwrap())?;
    assert!(
        pids.len() >= 2,
        "fixture must have wrapper and native child"
    );
    assert!(!lock_free(&integration(dir.path()).local_game_lock));
    guard.kill().await?;
    guard.wait().await?;
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let ended = pids.iter().all(|pid| {
                std::fs::read_to_string(format!("/proc/{pid}/stat"))
                    .map(|s| s.rsplit_once(") ").unwrap().1.starts_with('Z'))
                    .unwrap_or(true)
            });
            if ended && lock_free(&integration(dir.path()).local_game_lock) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await?;
    context.clear().await?;
    owner.abort();
    owner.await.ok();
    Ok(())
}

#[tokio::test]
async fn crash_recovery_removes_only_dead_owner_request_files() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let game = fixture_game(dir.path(), "/usr/bin/true", vec![]);
    let context = launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?;
    let live = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, false)?;
    let mut owner = tokio::process::Command::new("/usr/bin/sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()?;
    let stale_context = with_owner(context, owner.id().unwrap())?;
    let stale =
        launch_resolver::GuardRequestFile::create(dir.path(), &stale_context, &game, false)?;
    owner.kill().await?;
    owner.wait().await?;
    let unrelated = dir.path().join("owner-data.json");
    std::fs::write(&unrelated, b"fixture")?;
    // An outcome no worker read is left by a worker that died.
    mygs_host::game_exit::write(
        live.path(),
        mss_transport::CloseReason::GameQuit,
        Some(0),
        None,
    )?;
    let outcome = mygs_host::game_exit::outcome_path(live.path());
    launch_resolver::cleanup_requests(dir.path())?;
    assert!(live.path().exists());
    assert!(!stale.path().exists());
    assert!(unrelated.exists());
    assert!(!outcome.exists());
    Ok(())
}

#[tokio::test]
async fn departure_after_prepare_cancels_blocked_startup_and_invalidates_late_guard()
-> anyhow::Result<()> {
    hermetic_home();
    use mss_transport::{ServerIdentity, bind_server, connect};
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let marker = dir.path().join("late-child");
    let game = fixture_game(
        dir.path(),
        "/usr/bin/python3",
        vec![
            "-c".into(),
            "from pathlib import Path; Path('late-child').touch()".into(),
        ],
    );
    let (owner, mut events) = runtime_owner(dir.path()).await?;
    let context = launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?;
    context.prepare().await?;
    let request = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, false)?;
    let request_path = request.path().to_owned();
    let copied_request = std::fs::read(&request_path)?;
    let identity = ServerIdentity::load_or_create(dir.path().join("identity"))?;
    let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let endpoint = server.clone();
    let accepting = tokio::spawn(async move { endpoint.accept().await.unwrap().await });
    let (client_endpoint, peer) = connect(server.local_addr()?, identity.certificate_der()).await?;
    let server_peer = accepting.await??;
    let (release, blocked) = tokio::sync::oneshot::channel::<()>();
    let (entered, started) = tokio::sync::oneshot::channel();
    let operation = tokio::spawn(async move {
        launch_resolver::await_startup(&server_peer, Some(&context), Some(&request), async {
            let startup_process = tokio::process::Command::new("/usr/bin/sleep")
                .arg("30")
                .kill_on_drop(true)
                .spawn()?;
            let _ = entered.send(startup_process.id().unwrap());
            let _owned_startup_process = startup_process;
            blocked.await?;
            // This represents delayed controller/compositor readiness. If resumed after
            // departure it would execute the real guard and create an owned child marker.
            let status = mygs_host_async()
                .arg("launch-guard")
                .arg(request.path())
                .status()
                .await?;
            anyhow::ensure!(status.success(), "fixture child failed");
            Ok(())
        })
        .await
    });
    let startup_pid = started.await?;
    peer.close(0u32.into(), b"requester departed after prepare");
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), operation).await??;
    assert!(result.is_err());
    assert!(
        release.send(()).is_err(),
        "cancelled startup future remained runnable"
    );
    assert!(!request_path.exists());
    assert!(!marker.exists());
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while std::path::Path::new(&format!("/proc/{startup_pid}")).exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await?;
    assert_eq!(events.recv().await.as_deref(), Some("starting"));
    assert_eq!(events.recv().await.as_deref(), Some("closed"));
    // A delayed helper that already had a copy cannot claim the invalidated reservation.
    let late = dir.path().join("late-request.json");
    std::fs::write(&late, copied_request)?;
    std::fs::set_permissions(&late, std::fs::Permissions::from_mode(0o600))?;
    let status = mygs_host_async()
        .arg("launch-guard")
        .arg(&late)
        .output()
        .await?
        .status;
    assert!(!status.success());
    assert!(!marker.exists());
    owner.abort();
    owner.await.ok();
    client_endpoint.close(0u32.into(), b"done");
    server.close(0u32.into(), b"done");
    Ok(())
}

#[test]
fn diagnostic_directories_and_existing_targets_cannot_be_symlinks() -> anyhow::Result<()> {
    hermetic_home();
    let runtime = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let sentinel = outside.path().join("sentinel");
    std::fs::write(&sentinel, b"unchanged")?;
    for target in [
        "_ShaderLogs",
        "_CommandBuffers",
        "_TempData/printf.log",
        "_ShaderLogs/nested",
    ] {
        let path = runtime.path().join(target);
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::os::unix::fs::symlink(
            if target.ends_with(".log") {
                sentinel.as_path()
            } else {
                outside.path()
            },
            &path,
        )?;
        assert!(
            launch_resolver::validate_runtime(runtime.path()).is_err(),
            "accepted {target}"
        );
        assert_eq!(std::fs::read(&sentinel)?, b"unchanged");
        std::fs::remove_file(path)?;
    }
    Ok(())
}

#[tokio::test]
async fn handshake_departure_stops_owned_runtime_before_stalled_closed_reply() -> anyhow::Result<()>
{
    hermetic_home();
    use mss_transport::{ServerIdentity, bind_server, connect};
    use std::time::Duration;
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let config = integration(dir.path());
    let owner = tokio::net::UnixListener::bind(&config.api_socket)?;
    std::fs::set_permissions(&config.api_socket, std::fs::Permissions::from_mode(0o600))?;
    let game = fixture_game(dir.path(), "/usr/bin/true", vec![]);
    let context = launch_resolver::RuntimeContext::new(&config, client(), &game)?;
    let prepare = context.prepare();
    let respond = async {
        let (stream, _) = owner.accept().await?;
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        stream.read_line(&mut line).await?;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line)?["body"]["state"],
            "starting"
        );
        stream.write_all(b"{\"status\":200,\"content_type\":\"application/json\",\"length\":11}\n{\"ok\":true}").await?;
        stream.shutdown().await?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::try_join!(prepare, respond)?;
    let request = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, false)?;
    let request_path = request.path().to_owned();
    let script = "from pathlib import Path\nimport time\nPath('runtime-ready').touch()\nwhile not Path('release-exec').exists(): time.sleep(0.01)\nPath('late-child').touch()\ntime.sleep(20)";
    // This process exists BEFORE the handshake future, matching an already-created
    // RunningGame whose guard is waiting before child execution.
    let running = tokio::process::Command::new("/usr/bin/python3")
        .args(["-c", script])
        .current_dir(dir.path())
        .spawn()?;
    let pid = running.id().unwrap();
    wait_file(&dir.path().join("runtime-ready")).await?;
    let identity = ServerIdentity::load_or_create(dir.path().join("identity"))?;
    let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let endpoint = server.clone();
    let accepting = tokio::spawn(async move { endpoint.accept().await.unwrap().await });
    let (client_endpoint, peer) = connect(server.local_addr()?, identity.certificate_der()).await?;
    let server_peer = accepting.await??;
    let operation = tokio::spawn(async move {
        launch_resolver::await_guard_handshake(
            &server_peer,
            &context,
            Some(&request),
            running,
            context.wait_acquired(),
            // Not killed on drop: the stop seen before the closed reply is this close.
            |mut running| async move {
                let _ = running.kill().await;
            },
        )
        .await
    });
    let (stream, _) = owner.accept().await?;
    let mut handshake = BufReader::new(stream);
    let mut line = String::new();
    handshake.read_line(&mut line).await?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line)?["body"]["state"],
        "ready"
    );
    // Leave the ownership handshake pending, then also stall the cleanup reply.
    peer.close(0u32.into(), b"departure during ownership handshake");
    let (stream, _) = tokio::time::timeout(Duration::from_secs(2), owner.accept()).await??;
    let mut closing = BufReader::new(stream);
    line.clear();
    closing.read_line(&mut line).await?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&line)?["body"]["state"],
        "closed"
    );
    assert!(
        !operation.is_finished(),
        "closed reply was not held pending"
    );
    assert!(!request_path.exists(), "one-use request was not revoked");
    let stopped_before_reply = tokio::time::timeout(Duration::from_millis(500), async {
        while std::path::Path::new(&format!("/proc/{pid}")).exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok();
    // Releasing delayed startup while closed is STILL blocked must not run a child.
    std::fs::write(dir.path().join("release-exec"), b"release")?;
    let marker_before_reply = tokio::time::timeout(Duration::from_millis(200), async {
        while !dir.path().join("late-child").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok();
    assert!(
        !operation.is_finished(),
        "cleanup finished before its owner reply"
    );
    closing
        .write_all(
            b"{\"status\":200,\"content_type\":\"application/json\",\"length\":11}\n{\"ok\":true}",
        )
        .await?;
    closing.shutdown().await?;
    let result = tokio::time::timeout(Duration::from_secs(2), operation).await??;
    assert!(result.is_err());
    client_endpoint.close(0u32.into(), b"done");
    server.close(0u32.into(), b"done");
    assert!(
        stopped_before_reply && !marker_before_reply,
        "owned runtime stayed alive during blocked cleanup: stopped={stopped_before_reply}, late_child={marker_before_reply}"
    );
    assert!(!dir.path().join("late-child").exists());
    Ok(())
}

/// A refused handshake ends the runtime through its close, not a drop: only a close releases
/// the Steam owner marker the guard handed over, so a drop blocked every later game (B1).
#[tokio::test]
async fn refused_handshake_closes_the_runtime_it_was_handed() -> anyhow::Result<()> {
    use mss_transport::{ServerIdentity, bind_server, connect};
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let config = integration(dir.path());
    let game = fixture_game(dir.path(), "/usr/bin/true", vec![]);
    let context = launch_resolver::RuntimeContext::new(&config, client(), &game)?;
    let identity = ServerIdentity::load_or_create(dir.path().join("identity"))?;
    let server = bind_server("127.0.0.1:0".parse()?, &identity)?;
    let endpoint = server.clone();
    let accepting = tokio::spawn(async move { endpoint.accept().await.unwrap().await });
    let (client_endpoint, _peer) =
        connect(server.local_addr()?, identity.certificate_der()).await?;
    let server_peer = accepting.await??;
    // Not killed on drop: only the close ends it.
    let running = tokio::process::Command::new("/usr/bin/sleep")
        .arg("20")
        .spawn()?;
    let pid = running.id().unwrap();
    let result = launch_resolver::await_guard_handshake(
        &server_peer,
        &context,
        None,
        running,
        async { Err::<(), _>(anyhow::anyhow!("owner refused the handshake")) },
        |mut running| async move {
            let _ = running.kill().await;
        },
    )
    .await;
    client_endpoint.close(0u32.into(), b"done");
    server.close(0u32.into(), b"done");
    assert!(result.is_err());
    assert!(
        !std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "a refused handshake dropped the runtime without closing it"
    );
    Ok(())
}

#[tokio::test]
async fn host_visible_guard_drains_setsid_orphans_and_preserves_unrelated_processes()
-> anyhow::Result<()> {
    hermetic_home();
    for variant in 0..6 {
        let local = variant >= 3;
        let mode = variant % 3;
        let natural = mode == 0;
        let dir = tempfile::tempdir()?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        let script = r#"import os,signal,time
from pathlib import Path
pid=os.fork()
if pid == 0:
 os.setsid()
 signal.signal(signal.SIGTERM, signal.SIG_IGN)
 Path('escaped.tmp').write_text(str(os.getpid()))
 Path('escaped.tmp').rename('escaped')
 time.sleep(30)
else:
 while not Path('escaped').exists(): time.sleep(.01)
 if os.environ['NATURAL'] == 'yes': os._exit(0)
 time.sleep(30)
"#;
        let mut unrelated = tokio::process::Command::new("/bin/sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()?;
        let mut game = fixture_game(
            dir.path(),
            "/usr/bin/python3",
            vec!["-c".into(), script.into()],
        );
        if !local {
            game.process_visibility = mss_session::ProcessVisibility::HostSteam;
        }
        game.env
            .insert("NATURAL".into(), if natural { "yes" } else { "no" }.into());
        let (owner, _events) = runtime_owner(dir.path()).await?;
        let mut host = tokio::process::Command::new("/bin/sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()?;
        let context = with_owner(
            launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?,
            host.id().unwrap(),
        )?;
        context.prepare().await?;
        let file = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, local)?;
        let mut guard = mygs_host_async()
            .arg("launch-guard")
            .arg(file.path())
            .kill_on_drop(true)
            .spawn()?;
        wait_file(&dir.path().join("escaped")).await?;
        let escaped: u32 = std::fs::read_to_string(dir.path().join("escaped"))?.parse()?;
        if mode == 1 {
            unsafe {
                libc::kill(guard.id().unwrap() as i32, libc::SIGTERM);
            }
        }
        if mode == 2 {
            host.kill().await?;
            host.wait().await?;
        }
        let status = tokio::time::timeout(drain_limit(), guard.wait()).await??;
        assert!(status.success(), "guard status {status}, natural={natural}");
        assert!(
            !launch_resolver::host_steam_marker(&integration(dir.path()).local_game_lock).exists(),
            "successful cleanup retained barrier"
        );
        assert!(
            !std::path::Path::new(&format!("/proc/{escaped}")).exists(),
            "setsid descendant survived"
        );
        assert!(
            unrelated.try_wait()?.is_none(),
            "unrelated host process was killed"
        );
        assert!(lock_free(&integration(dir.path()).local_game_lock));
        unrelated.kill().await?;
        unrelated.wait().await?;
        if host.try_wait()?.is_none() {
            host.kill().await?;
            host.wait().await?;
        }
        owner.abort();
        owner.await.ok();
    }
    Ok(())
}

#[tokio::test]
async fn in_game_quit_drains_helpers_and_admits_the_next_guard() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let (owner, mut events) = runtime_owner(dir.path()).await?;
    // Model a game waiting for its Quit command and an owned compatibility helper
    // that survives the game's normal exit. Readiness is published atomically.
    let script = r#"import os,signal,time
from pathlib import Path
if os.fork() == 0:
 os.setsid()
 signal.signal(signal.SIGTERM, signal.SIG_IGN)
 Path('helper.tmp').write_text(str(os.getpid()))
 Path('helper.tmp').rename('helper')
 time.sleep(10)
 os._exit(0)
while not Path('helper').exists(): time.sleep(.01)
Path('game-ready').touch()
while not Path('quit').exists(): time.sleep(.01)
os._exit(0)
"#;
    for attempt in 0..2 {
        let mut game = fixture_game(
            dir.path(),
            "/usr/bin/python3",
            vec!["-c".into(), script.into()],
        );
        game.process_visibility = mss_session::ProcessVisibility::HostSteam;
        let context =
            launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?;
        context.prepare().await?;
        let file = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, false)?;
        let mut guard = mygs_host_async()
            .arg("launch-guard")
            .arg(file.path())
            .env("MYGS_VIDEO_DIAGNOSTICS", dir.path())
            .kill_on_drop(true)
            .spawn()?;
        wait_file(&dir.path().join("game-ready")).await?;
        let helper: u32 = std::fs::read_to_string(dir.path().join("helper"))?.parse()?;
        assert!(launch_resolver::host_steam_ownership_blocked(
            &integration(dir.path()).local_game_lock
        ));
        std::fs::write(dir.path().join("quit"), b"in-game Quit")?;
        let status = tokio::time::timeout(drain_limit(), guard.wait()).await??;
        assert!(status.success(), "attempt {attempt}: {status}");
        assert!(!std::path::Path::new(&format!("/proc/{helper}")).exists());
        assert!(!launch_resolver::host_steam_ownership_blocked(
            &integration(dir.path()).local_game_lock
        ));
        assert!(lock_free(&integration(dir.path()).local_game_lock));
        let mut states = Vec::new();
        while let Ok(state) = events.try_recv() {
            states.push(state);
        }
        assert_eq!(states.last().map(String::as_str), Some("closed"));
        for name in ["helper", "game-ready", "quit"] {
            std::fs::remove_file(dir.path().join(name))?;
        }
    }
    let trace = guard_trace(dir.path())?;
    assert_eq!(
        trace
            .iter()
            .filter(|event| event["event"] == "exit_trigger"
                && event["details"]["trigger"] == "natural"
                && event["details"]["code"] == 0)
            .count(),
        2
    );
    owner.abort();
    owner.await.ok();
    Ok(())
}

#[tokio::test]
async fn failed_game_exit_keeps_its_failure_and_reports_exit_code_or_signal() -> anyhow::Result<()>
{
    hermetic_home();
    for (script, diagnostic) in [
        ("exit 23", "exit_code=Some(23), signal=None"),
        ("kill -TERM $$", "exit_code=None, signal=Some(15)"),
    ] {
        let dir = tempfile::tempdir()?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        let (owner, mut events) = runtime_owner(dir.path()).await?;
        let game = fixture_game(dir.path(), "/bin/sh", vec!["-c".into(), script.into()]);
        let context =
            launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?;
        context.prepare().await?;
        let file = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, true)?;
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            mygs_host_async()
                .arg("launch-guard")
                .arg(file.path())
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        assert!(
            !output.status.success(),
            "a genuine game failure was swallowed"
        );
        let stderr = String::from_utf8(output.stderr)?;
        assert!(
            stderr.contains("owned game exited unsuccessfully"),
            "{stderr}"
        );
        assert!(stderr.contains(diagnostic), "{stderr}");
        assert!(!launch_resolver::host_steam_ownership_blocked(
            &integration(dir.path()).local_game_lock
        ));
        assert!(lock_free(&integration(dir.path()).local_game_lock));
        let mut states = Vec::new();
        while let Ok(state) = events.try_recv() {
            states.push(state);
        }
        assert_eq!(states.last().map(String::as_str), Some("closed"));
        owner.abort();
        owner.await.ok();
    }
    Ok(())
}

#[tokio::test]
async fn host_visible_close_allows_setsid_descendants_to_finish_term_cleanup() -> anyhow::Result<()>
{
    hermetic_home();
    for local in [false, true] {
        let dir = tempfile::tempdir()?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        let script = r#"import os,signal,time
from pathlib import Path
if os.fork() == 0:
 os.setsid()
 def shutdown(signum, frame):
  time.sleep(.1)
  Path('cleaned').touch()
  os._exit(0)
 signal.signal(signal.SIGTERM, shutdown)
 Path('escaped.tmp').write_text(str(os.getpid()))
 Path('escaped.tmp').rename('escaped')
 for _ in range(30): time.sleep(1)
for _ in range(30): time.sleep(1)
"#;
        let mut game = fixture_game(
            dir.path(),
            "/usr/bin/python3",
            vec!["-c".into(), script.into()],
        );
        if !local {
            game.process_visibility = mss_session::ProcessVisibility::HostSteam;
        }
        let (owner, mut events) = runtime_owner(dir.path()).await?;
        let context =
            launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?;
        context.prepare().await?;
        let file = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, local)?;
        let _reap = Reap(dir.path().join("escaped"));
        let mut guard = mygs_host_async()
            .arg("launch-guard")
            .arg(file.path())
            .kill_on_drop(true)
            .spawn()?;
        let escaped = wait_pid(&dir.path().join("escaped")).await?;
        unsafe {
            libc::kill(guard.id().unwrap() as i32, libc::SIGTERM);
        }
        let status =
            tokio::time::timeout(std::time::Duration::from_secs(2), guard.wait()).await??;
        let cleaned = dir.path().join("cleaned").exists();
        let mut states = Vec::new();
        while let Ok(state) = events.try_recv() {
            states.push(state);
        }
        owner.abort();
        owner.await.ok();
        assert!(status.success(), "guard failed: {status}, local={local}");
        assert!(
            cleaned,
            "owned setsid descendant was killed before TERM cleanup, local={local}"
        );
        assert!(!std::path::Path::new(&format!("/proc/{escaped}")).exists());
        assert!(!launch_resolver::host_steam_ownership_blocked(
            &integration(dir.path()).local_game_lock
        ));
        assert!(lock_free(&integration(dir.path()).local_game_lock));
        assert_eq!(states.last().map(String::as_str), Some("closed"));
    }
    Ok(())
}

#[tokio::test]
async fn host_pid_visibility_rejects_steam_handoff() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    let mut game = fixture_game(
        dir.path(),
        "/usr/bin/true",
        vec!["-applaunch".into(), "620".into()],
    );
    game.process_visibility = mss_session::ProcessVisibility::HostSteam;
    assert!(
        launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game).is_err()
    );
    game.args = vec!["steam://run/620".into()];
    assert!(
        launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game).is_err()
    );
    Ok(())
}

#[tokio::test]
async fn unguarded_host_visibility_is_rejected_before_media_setup() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    let mut game = fixture_game(dir.path(), "/usr/bin/true", vec![]);
    game.process_visibility = mss_session::ProcessVisibility::HostSteam;
    let result =
        mygs_host::runtime::RunningGame::launch(&game, &mygs_host::HostConfig::default(), None)
            .await;
    assert!(
        result
            .err()
            .unwrap()
            .to_string()
            .contains("requires the owned launch guard")
    );
    Ok(())
}

#[tokio::test]
async fn pidfd_failure_quarantines_after_guard_exit_and_preflight_refuses_unsupported_host()
-> anyhow::Result<()> {
    hermetic_home();
    let fixtures = tempfile::tempdir()?;
    let source = fixtures.path().join("pidfd_fault.c");
    let library = fixtures.path().join("pidfd_fault.so");
    // No product fault switch: an ordinary inherited loader fixture denies the
    // real syscalls after the game closes its inherited lifetime descriptors.
    std::fs::write(
        &source,
        r#"
#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdarg.h>
#include <sys/syscall.h>
#include <unistd.h>
#include <errno.h>
#include <stdlib.h>
long syscall(long n, ...) {
 va_list ap; va_start(ap,n); long a[6]; for(int i=0;i<6;i++) a[i]=va_arg(ap,long); va_end(ap);
 const char *flag=getenv("FIXTURE_PIDFD_FAULT");
 const char *mode=getenv("FIXTURE_PIDFD_MODE");
 if(flag && access(flag,F_OK)==0 && mode &&
    ((mode[0]=='o' && n==SYS_pidfd_open) || (mode[0]=='s' && n==SYS_pidfd_send_signal))) { errno=EPERM; return -1; }
 long (*real)(long,...)=dlsym(RTLD_NEXT,"syscall");
 return real(n,a[0],a[1],a[2],a[3],a[4],a[5]);
}
"#,
    )?;
    assert!(
        std::process::Command::new("cc")
            .args(["-shared", "-fPIC", "-o"])
            .arg(&library)
            .arg(&source)
            .arg("-ldl")
            .status()?
            .success()
    );
    for (local, mode) in [false, true]
        .into_iter()
        .flat_map(|local| ["open", "signal", "preflight"].map(|mode| (local, mode)))
    {
        let dir = tempfile::tempdir()?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        let flag = dir.path().join("fault");
        if mode == "preflight" {
            std::fs::write(&flag, "deny")?;
        }
        let script = r#"import os,time
from pathlib import Path
pid=os.fork()
if pid == 0:
 os.setsid()
 os.closerange(3,1024)
 Path('survivor').write_text(str(os.getpid()))
 Path('fault').touch()
 time.sleep(30)
else:
 while not Path('survivor').exists(): time.sleep(.01)
 os._exit(0)
"#;
        let mut game = fixture_game(
            dir.path(),
            "/usr/bin/python3",
            vec!["-c".into(), script.into()],
        );
        if !local {
            game.process_visibility = mss_session::ProcessVisibility::HostSteam;
        }
        let (owner, _events) = runtime_owner(dir.path()).await?;
        let context =
            launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?;
        context.prepare().await?;
        let file = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, local)?;
        let mut unrelated = tokio::process::Command::new("/bin/sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()?;
        let mut guard = mygs_host_async()
            .arg("launch-guard")
            .arg(file.path())
            .env("MYGS_VIDEO_DIAGNOSTICS", dir.path())
            .env("LD_PRELOAD", &library)
            .env("FIXTURE_PIDFD_FAULT", &flag)
            .env(
                "FIXTURE_PIDFD_MODE",
                if mode == "signal" { "signal" } else { "open" },
            )
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let status =
            tokio::time::timeout(std::time::Duration::from_secs(5), guard.wait()).await??;
        assert!(!status.success(), "fault did not reach guard: {mode}");
        let trace = guard_trace(dir.path())?;
        assert!(
            trace
                .iter()
                .any(|v| v["event"] == "exit" && v["details"]["ok"] == false)
        );
        if mode != "preflight" {
            assert!(trace.iter().any(|v| v["event"] == "drain_result"
                && v["details"]["ok"] == false
                && v["details"]["error_category"] == "io"));
            assert!(!trace.iter().any(|v| v["event"] == "marker_finish"));
            assert!(
                trace
                    .iter()
                    .any(|v| v["event"] == "context_clear" && v["details"]["skipped"] == true)
            );
        }
        let marker = launch_resolver::host_steam_marker(&integration(dir.path()).local_game_lock);
        if mode == "preflight" {
            assert!(!dir.path().join("survivor").exists());
            assert!(!marker.exists());
        } else {
            assert!(
                marker.exists(),
                "failed cleanup lost durable admission barrier"
            );
            assert!(launch_resolver::host_steam_ownership_blocked(
                &integration(dir.path()).local_game_lock
            ));
            assert!(
                context.clear().await.is_err(),
                "daemon close must not clear quarantine"
            );
            assert!(
                launch_resolver::recover_host_steam_marker(
                    &integration(dir.path()).local_game_lock
                )
                .is_err(),
                "incomplete ownership cannot be recovered from pids alone"
            );
            assert!(
                lock_free(&integration(dir.path()).local_game_lock),
                "fixture must close inherited lock"
            );
            let survivor: i32 = std::fs::read_to_string(dir.path().join("survivor"))?.parse()?;
            assert_eq!(
                unsafe { libc::kill(survivor, 0) },
                0,
                "fixture escaped child must survive denied syscall"
            );
            unsafe {
                libc::kill(survivor, libc::SIGKILL);
            }
        }
        assert!(unrelated.try_wait()?.is_none(), "unrelated process killed");
        unrelated.kill().await?;
        unrelated.wait().await?;
        owner.abort();
        owner.await.ok();
    }
    Ok(())
}

#[test]
fn explicit_local_recovery_requires_dead_guard_and_verified_empty_attestation() -> anyhow::Result<()>
{
    hermetic_home();
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let lock = dir.path().join("emulator.lock");
    let marker = launch_resolver::host_steam_marker(&lock);
    for verified in [false, true] {
        std::fs::write(
            &marker,
            serde_json::to_vec(
                &json!({"version":1,"attempt":ID,"guard_pid":u32::MAX,"guard_start":"1","verified_empty":verified}),
            )?,
        )?;
        std::fs::set_permissions(&marker, std::fs::Permissions::from_mode(0o600))?;
        let result = launch_resolver::recover_host_steam_marker(&lock);
        assert_eq!(result.is_ok(), verified);
        assert_eq!(marker.exists(), !verified);
    }
    let stat = std::fs::read_to_string("/proc/self/stat")?;
    let start = stat
        .rsplit_once(") ")
        .unwrap()
        .1
        .split_whitespace()
        .nth(19)
        .unwrap();
    std::fs::write(
        &marker,
        serde_json::to_vec(
            &json!({"version":1,"attempt":ID,"guard_pid":std::process::id(),"guard_start":start,"verified_empty":true}),
        )?,
    )?;
    std::fs::set_permissions(&marker, std::fs::Permissions::from_mode(0o600))?;
    assert!(
        launch_resolver::recover_host_steam_marker(&lock).is_err(),
        "live guard cannot be cleared"
    );
    std::fs::remove_file(&marker)?;
    std::os::unix::fs::symlink(dir.path().join("absent"), &marker)?;
    assert!(launch_resolver::host_steam_ownership_blocked(&lock));
    assert!(launch_resolver::recover_host_steam_marker(&lock).is_err());
    Ok(())
}

#[tokio::test]
async fn local_guard_preserves_desktop_and_reports_spawn_after_acquisition() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let (owner, mut states) = runtime_owner(dir.path()).await?;
    let game = fixture_game(
        dir.path(),
        "/bin/sh",
        vec![
            "-c".into(),
            "printf '%s|%s|%s' \"$DISPLAY\" \"$WAYLAND_DISPLAY\" \"$PULSE_SERVER\" > desktop"
                .into(),
        ],
    );
    let context = launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?;
    context.prepare().await?;
    let file = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, true)?;
    let output = mygs_host_async()
        .arg("launch-guard")
        .arg(file.path())
        .env("MYGS_VIDEO_DIAGNOSTICS", dir.path())
        .env("DISPLAY", ":fixture")
        .env("WAYLAND_DISPLAY", "fixture-wayland")
        .env("PULSE_SERVER", "unix:fixture-audio")
        .output()
        .await?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let trace = guard_trace(dir.path())?;
    for event in [
        "entry",
        "child_spawn",
        "exit_trigger",
        "drain_start",
        "drain_result",
        "marker_finish",
        "context_clear",
        "exit",
    ] {
        assert!(trace.iter().any(|v| v["event"] == event), "missing {event}");
    }
    assert!(
        trace
            .iter()
            .any(|v| v["event"] == "marker_finish" && v["details"]["ok"] == true)
    );
    let serialized = serde_json::to_string(&trace)?;
    assert!(!serialized.contains(":fixture"));
    assert!(!serialized.contains(dir.path().to_str().unwrap()));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("desktop"))?,
        ":fixture|fixture-wayland|unix:fixture-audio"
    );
    let mut seen = Vec::new();
    while let Ok(state) = states.try_recv() {
        seen.push(state);
    }
    assert_eq!(
        seen,
        [
            "starting", "claim", "acquired", "spawned", "closing", "closed"
        ]
    );
    assert!(lock_free(&integration(dir.path()).local_game_lock));
    owner.abort();
    Ok(())
}

#[tokio::test]
async fn local_nonzero_exit_releases_ownership_but_reports_failure() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let (owner, mut events) = runtime_owner(dir.path()).await?;
    let game = fixture_game(dir.path(), "/bin/sh", vec!["-c".into(), "exit 7".into()]);
    let context = launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?;
    context.prepare().await?;
    let file = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, true)?;
    let result = mygs_host_async()
        .arg("launch-guard")
        .arg(file.path())
        .output()
        .await?;
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("owned game exited unsuccessfully"));
    assert!(lock_free(&integration(dir.path()).local_game_lock));
    assert!(!launch_resolver::host_steam_ownership_blocked(
        &integration(dir.path()).local_game_lock
    ));
    let mut states = Vec::new();
    while let Ok(state) = events.try_recv() {
        states.push(state);
    }
    assert_eq!(
        states,
        [
            "starting", "claim", "acquired", "spawned", "closing", "closed"
        ]
    );
    owner.abort();
    Ok(())
}

fn guard_trace(root: &std::path::Path) -> anyhow::Result<Vec<serde_json::Value>> {
    let mut events = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let path = entry?.path().join("events.jsonl");
        if path.is_file() {
            for line in std::fs::read_to_string(path)?.lines() {
                events.push(serde_json::from_str(line)?);
            }
        }
    }
    Ok(events)
}

#[tokio::test]
async fn daemon_resolver_keeps_the_reply_and_a_plain_session() -> anyhow::Result<()> {
    hermetic_home();
    use mygs_host::resolver::{DaemonResolver, LaunchRequest, LaunchResolver, SessionKind};
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let emulator = dir.path().join("kyty_emulator");
    std::fs::write(&emulator, b"#!/bin/sh\n")?;
    std::fs::set_permissions(&emulator, std::fs::Permissions::from_mode(0o755))?;
    let socket = dir.path().join("api.sock");
    for (local, path) in [
        (false, "/mygs/internal/resolve-launch"),
        (true, "/mygs/internal/resolve-local-launch"),
    ] {
        for executable in [emulator.clone(), "/usr/bin/true".into()] {
            let reply = json!({"id":ID,"name":"Fixture","executable":executable,"args":["--x"],"cwd":dir.path(),"env":{"A":"1"}});
            let task = owner(&socket, reply.clone()).await;
            let c = client();
            let request = LaunchRequest {
                client: &c,
                game_id: ID,
                target: None,
                local,
                capture: mygs_host::CaptureMethod::Streamscope,
                launch_action: None,
                runtime_runner_id: None,
            };
            let resolved = DaemonResolver(&socket).resolve(request).await?;
            let mut want = reply;
            want["process_visibility"] = json!("private");
            assert_eq!(serde_json::to_value(&resolved.game)?, want);
            assert_eq!(resolved.session.kind, SessionKind::Daemon);
            assert!(
                !resolved.session.native_frames && !resolved.session.virtual_dualsense(),
                "no executable-name rule"
            );
            assert!(!resolved.session.scrub_inherited());
            assert_eq!(task.await?["path"], path);
            std::fs::remove_file(&socket)?;
        }
    }
    Ok(())
}

/// The game reports every inherited `KYTY_*`/`TRACY_*` variable it sees.
async fn guard_environment(scrub: bool) -> anyhow::Result<serde_json::Value> {
    use mygs_host::resolver::{ResolvedLaunch, SessionKind, SessionPlan};
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    // Byte names (latin-1 in the report) so a non-UTF-8 variable name is visible too.
    let script = "import os,json; from pathlib import Path; Path('env.json').write_text(json.dumps({k.decode('latin-1'):v.decode('latin-1') for k,v in os.environb.items() if k.startswith((b'KYTY_',b'TRACY_')) and k!=b'KYTY_HANG_TRACE_DIR'}))";
    let mut game = fixture_game(
        dir.path(),
        "/usr/bin/python3",
        vec!["-c".into(), script.into()],
    );
    game.env.insert("KYTY_STREAM_ONLY".into(), "1".into());
    let kind = if scrub {
        SessionKind::Extension
    } else {
        SessionKind::Daemon
    };
    let launch = ResolvedLaunch {
        game,
        session: SessionPlan {
            kind,
            native_frames: false,
            controllers: vec![],
            ..SessionPlan::local()
        },
    };
    let (owner, _events) = runtime_owner(dir.path()).await?;
    let context =
        launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &launch.game)?;
    context.prepare().await?;
    let file = launch_resolver::GuardRequestFile::create_resolved(
        dir.path(),
        &context,
        &launch,
        launch_resolver::GuardOptions::default(),
    )?;
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        mygs_host_async()
            .arg("launch-guard")
            .arg(file.path())
            .env("KYTY_STREAM_SOCKET", "/inherited")
            .env("TRACY_NO_INVARIANT_CHECK", "1")
            .env(
                <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(
                    b"KYTY_\xff".to_vec(),
                ),
                "odd",
            )
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    owner.abort();
    owner.await.ok();
    assert!(
        output.status.success(),
        "guard failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(serde_json::from_str(&std::fs::read_to_string(
        dir.path().join("env.json"),
    )?)?)
}

#[tokio::test]
async fn in_process_guard_drops_inherited_kyty_and_tracy_variables() -> anyhow::Result<()> {
    hermetic_home();
    assert_eq!(
        guard_environment(true).await?,
        json!({"KYTY_STREAM_ONLY":"1"}),
        "only the plan env survives, non-UTF-8 names included"
    );
    assert_eq!(
        guard_environment(false).await?,
        json!({"KYTY_STREAM_ONLY":"1","KYTY_STREAM_SOCKET":"/inherited","TRACY_NO_INVARIANT_CHECK":"1","KYTY_\u{ff}":"odd"}),
        "the daemon path is unchanged"
    );
    Ok(())
}

#[tokio::test]
async fn guard_request_file_omits_scrub_inherited_unless_set() -> anyhow::Result<()> {
    hermetic_home();
    use mygs_host::resolver::{ResolvedLaunch, SessionKind, SessionPlan};
    let mut texts = Vec::new();
    for kind in [SessionKind::Daemon, SessionKind::Extension] {
        let dir = tempfile::tempdir()?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        let game = fixture_game(dir.path(), "/usr/bin/true", vec![]);
        let launch = ResolvedLaunch {
            game,
            session: SessionPlan {
                kind,
                native_frames: false,
                controllers: vec![],
                ..SessionPlan::local()
            },
        };
        let (owner, _events) = runtime_owner(dir.path()).await?;
        let context =
            launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &launch.game)?;
        context.prepare().await?;
        let file = launch_resolver::GuardRequestFile::create_resolved(
            dir.path(),
            &context,
            &launch,
            launch_resolver::GuardOptions::default(),
        )?;
        texts.push(std::fs::read_to_string(file.path())?);
        owner.abort();
    }
    assert!(
        !texts[0].contains("scrub_inherited"),
        "the daemon-path file stays byte-identical"
    );
    assert!(texts[1].contains("\"scrub_inherited\":true"));
    Ok(())
}

/// A new worker under the still-installed Qt daemon: the daemon answers `400 bad-body` to a
/// body with `capture`, so the resolver asks once more without it and gets the daemon plan.
#[tokio::test]
async fn resolver_retries_once_without_capture_on_bad_body() -> anyhow::Result<()> {
    hermetic_home();
    use mygs_host::resolver::{DaemonResolver, LaunchRequest, LaunchResolver, SessionKind};
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let socket = dir.path().join("api.sock");
    let listener = tokio::net::UnixListener::bind(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    let game = json!({"id":ID,"name":"Fixture","executable":"/usr/bin/true","args":[],"cwd":dir.path(),"env":{}});
    let daemon = tokio::spawn(async move {
        let mut bodies = Vec::new();
        for _ in 0..2 {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            let request: serde_json::Value = serde_json::from_str(&line).unwrap();
            let body = request["body"].clone();
            let (status, reply) = if body.get("capture").is_some() {
                (400, json!({"error":"bad-body"}))
            } else {
                (200, game.clone())
            };
            bodies.push(body);
            let bytes = serde_json::to_vec(&reply).unwrap();
            let header =
                json!({"status":status,"content_type":"application/json","length":bytes.len()});
            stream
                .write_all(format!("{header}\n").as_bytes())
                .await
                .unwrap();
            stream.write_all(&bytes).await.unwrap();
            stream.shutdown().await.unwrap();
        }
        bodies
    });
    let client = client();
    let request = LaunchRequest {
        client: &client,
        game_id: ID,
        target: None,
        local: false,
        capture: mygs_host::CaptureMethod::Streamscope,
        launch_action: None,
        runtime_runner_id: None,
    };
    let resolved = DaemonResolver(&socket).resolve(request).await?;
    assert_eq!(
        resolved.session.kind,
        SessionKind::Daemon,
        "the daemon path, as without a plan"
    );
    assert_eq!(
        daemon.await?,
        [json!({"game":ID,"capture":"auto"}), json!({"game":ID})]
    );
    Ok(())
}

#[tokio::test]
async fn owned_game_output_cannot_leak_credentials_into_launch_errors() -> anyhow::Result<()> {
    hermetic_home();
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let script = "import sys; from pathlib import Path; Path('ran').touch(); print('fake-auth-secret-stdout'); print('fake-auth-secret-stderr',file=sys.stderr); sys.exit(1)";
    let game = fixture_game(
        dir.path(),
        "/usr/bin/python3",
        vec!["-c".into(), script.into()],
    );
    let (owner, _events) = runtime_owner(dir.path()).await?;
    let context = launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?;
    context.prepare().await?;
    let file = launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, true)?;
    let mut command = mygs_host_async();
    command
        .arg("launch-guard")
        .arg(file.path())
        .kill_on_drop(true);
    let output =
        tokio::time::timeout(std::time::Duration::from_secs(5), command.output()).await??;
    owner.abort();
    owner.await.ok();
    assert!(!output.status.success());
    assert!(dir.path().join("ran").exists());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("fake-auth-secret"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("fake-auth-secret"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("owned game exited unsuccessfully"));
    assert!(lock_free(&integration(dir.path()).local_game_lock));
    Ok(())
}

#[tokio::test]
async fn steam_guard_retains_installation_lease_across_parent_handoff() -> anyhow::Result<()> {
    hermetic_home();
    use mygs_host::resolver::{ResolvedLaunch, SessionPlan};
    for local in [true, false] {
        let dir = tempfile::tempdir()?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        let config = dir.path().join("config");
        let root = mygs_library::layout::config(&config).join("steam");
        let directory = dir.path().join("library/steamapps/common/Fixture");
        std::fs::create_dir_all(&directory)?;
        std::fs::write(
            directory
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("appmanifest_620.acf"),
            r#""AppState" { "appid" "620" "installdir" "Fixture" "StateFlags" "4" "buildid" "1" }"#,
        )?;
        let lease = mygs_store_steam::installation_lease::InstallationLease::acquire(&root, "620")?;
        lease.revalidate(&directory)?;
        let mut game = fixture_game(
            dir.path(),
            "/usr/bin/python3",
            vec!["-c".into(), HELD_GAME.into()],
        );
        game.env.insert("SteamAppId".into(), "620".into());
        let mut session = SessionPlan::steam();
        session
            .applied
            .insert("steam_install_path".into(), json!(directory));
        let launch = ResolvedLaunch { game, session };
        let (owner, _events) = runtime_owner(dir.path()).await?;
        let context =
            launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &launch.game)?;
        context.prepare().await?;
        let request = launch_resolver::GuardRequestFile::create_resolved(
            dir.path(),
            &context,
            &launch,
            launch_resolver::GuardOptions {
                local,
                ..Default::default()
            },
        )?;
        let envs: [(&str, &Path); 1] = [("XDG_CONFIG_HOME", &config)];
        let (writer_during_game, other_writer) =
            run_held_game(dir.path(), request.path(), &envs, owner, || {
                // Reproduce the parent -> RunningGame/guard boundary. Even if the parent
                // releases its descriptor now, a content writer must remain blocked.
                drop(lease);
                (
                    lock_free(&root.join("app-620.lock")),
                    lock_free(&root.join("app-621.lock")),
                )
            })
            .await?;
        assert!(
            !writer_during_game,
            "running {local:?} guard dropped the installation lease before game cleanup"
        );
        assert!(other_writer, "unrelated transfers remain allowed");
        assert!(
            lock_free(&root.join("app-620.lock")),
            "cleanup must finally release the lease"
        );
    }
    Ok(())
}

#[tokio::test]
async fn epic_guard_retains_its_per_title_content_lease_after_parent_handoff() -> anyhow::Result<()>
{
    hermetic_home();
    use mygs_host::resolver::{ResolvedLaunch, SessionPlan};
    for local in [true, false] {
        let dir = tempfile::tempdir()?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        let root = dir.path().join("epic");
        let directory = dir.path().join("game");
        std::fs::create_dir(&directory)?;
        std::fs::create_dir_all(&root)?;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
        std::fs::write(root.join("library.json"),json!({"games":[{"app_name":"fixture","title":"Fixture","installed":true,"install_path":directory,"executable":"game","version":"1","available_version":"1","platform":"Linux","install_size":1,"cover_url":null,"description":null,"can_run_offline":true}],"synced_at":1}).to_string())?;
        let lease = mygs_store_epic::read_installation(&root, "fixture")?;
        let game = fixture_game(
            dir.path(),
            "/usr/bin/python3",
            vec!["-c".into(), HELD_GAME.into()],
        );
        let mut session = SessionPlan::epic();
        session
            .applied
            .insert("epic_app_name".into(), json!("fixture"));
        session
            .applied
            .insert("epic_state_root".into(), json!(root));
        session
            .applied
            .insert("epic_install_path".into(), json!(directory));
        let launch = ResolvedLaunch { game, session };
        let (owner, _events) = runtime_owner(dir.path()).await?;
        let context =
            launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &launch.game)?;
        context.prepare().await?;
        let request = launch_resolver::GuardRequestFile::create_resolved(
            dir.path(),
            &context,
            &launch,
            launch_resolver::GuardOptions {
                local,
                ..Default::default()
            },
        )?;
        let writer_during_game = run_held_game(dir.path(), request.path(), &[], owner, || {
            drop(lease);
            lock_free(&root.join("transfers/fixture/operation.lock"))
        })
        .await?;
        assert!(
            !writer_during_game,
            "running Epic {local:?} guard released its content before cleanup"
        );
        assert!(lock_free(&root.join("transfers/fixture/operation.lock")));
    }
    Ok(())
}

#[tokio::test]
async fn ephemeral_windows_guards_retain_managed_runtime_until_owned_game_cleanup()
-> anyhow::Result<()> {
    hermetic_home();
    use mygs_runners::*;
    for local in [true, false] {
        let dir = tempfile::tempdir()?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        let config = dir.path().join("config");
        let data = dir.path().join("data");
        let settings = mygs_library::layout::config(&config);
        let manager = RuntimeManager::with_config_root(
            mygs_library::layout::data(&data).join("runtimes"),
            settings.clone(),
        );
        CompatibilityConfig {
            default_runner: RunnerKind::Native,
            ..Default::default()
        }
        .save(&settings)?;
        let package = manager.root().join("wine-1");
        std::fs::create_dir_all(&package)?;
        let binary = package.join("wine");
        std::fs::write(&binary, b"fixture runtime, never executed")?;
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700))?;
        std::fs::write(
            package.join("mygs-runtime.json"),
            serde_json::to_vec(&Installed {
                id: "wine-1".into(),
                kind: "wine".into(),
                version: "1".into(),
                executable: binary.clone(),
            })?,
        )?;
        let binding = RunnerBinding {
            id: "wine-1".into(),
            kind: RunnerKind::Wine,
            family: "wine-ge".into(),
            path: binary,
            version: "1".into(),
        };
        let mut game = fixture_game(
            dir.path(),
            "/usr/bin/python3",
            vec!["-c".into(), HELD_GAME.into()],
        );
        game.env.insert(
            "MYGS_RUNNER_BINDING".into(),
            serde_json::to_string(&binding)?,
        );
        assert!(!game.env.contains_key("MYGS_ENVIRONMENT_ID"));
        let (owner, _events) = runtime_owner(dir.path()).await?;
        let context =
            launch_resolver::RuntimeContext::new(&integration(dir.path()), client(), &game)?;
        context.prepare().await?;
        let request =
            launch_resolver::GuardRequestFile::create(dir.path(), &context, &game, local)?;
        let envs: [(&str, &Path); 3] = [
            ("HOME", dir.path()),
            ("XDG_CONFIG_HOME", &config),
            ("XDG_DATA_HOME", &data),
        ];
        let blocked = run_held_game(dir.path(), request.path(), &envs, owner, || {
            manager.remove("wine-1", &settings).is_err()
        })
        .await?;
        assert!(
            blocked,
            "Ephemeral {local:?} game lost its runtime while running"
        );
        manager.remove("wine-1", &settings)?;
    }
    Ok(())
}

#[tokio::test]
async fn a_cleanup_error_cannot_clear_admission_while_any_owned_lifetime_is_held()
-> anyhow::Result<()> {
    hermetic_home();
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let game = fixture_game(dir.path(), "/bin/true", vec![]);
    let (owner, mut events) = runtime_owner(dir.path()).await?;
    let integration = integration(dir.path());
    let context = launch_resolver::RuntimeContext::new(&integration, client(), &game)?;
    context.prepare().await?;
    let held = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&integration.local_game_lock)?;
    assert_eq!(
        unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    assert!(
        context.clear().await.is_err(),
        "Failed cleanup must retain admission while a descendant holds the lifetime lock"
    );
    assert_ne!(events.try_recv().ok().as_deref(), Some("closed"));
    drop(held);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if context.clear().await.is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await?;
    owner.abort();
    Ok(())
}

#[tokio::test]
async fn epic_launch_errors_survive_owner_ipc_without_raw_text() -> anyhow::Result<()> {
    hermetic_home();
    use mygs_store_epic::EpicLaunchError;
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let socket = dir.path().join("api.sock");
    for cause in EpicLaunchError::ALL {
        let task = owner_reply(
            &socket,
            409,
            json!({"error":cause.code(),"message":"access_token=private"}),
        )
        .await;
        let error = launch_resolver::resolve(&socket, &client(), ID)
            .await
            .unwrap_err();
        assert_eq!(error.downcast_ref::<EpicLaunchError>(), Some(&cause));
        assert_eq!(error.to_string(), cause.message());
        task.await?;
        std::fs::remove_file(&socket)?;
    }
    Ok(())
}
