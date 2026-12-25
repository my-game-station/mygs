//! Management fixtures use loopback networking and temporary profiles only.
#[path = "support/pinned_host.rs"]
mod pinned_host;
use mygs_host::{HostConfig, IntegrationConfig};
use pinned_host::*;
use serde_json::{Value, json};
use std::{os::unix::fs::PermissionsExt, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Fixture {
    dir: tempfile::TempDir,
    child: tokio::process::Child,
    config: HostConfig,
}
impl Fixture {
    async fn start() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let config = HostConfig {
            bind: "127.0.0.1:0".parse()?,
            integration: Some(IntegrationConfig {
                api_socket: dir.path().join("api.sock"),
                management_socket: dir.path().join("management.sock"),
                local_game_lock: dir.path().join("game.lock"),
            }),
            encoder_probe: false,
            ..Default::default()
        };
        mygs_host::private_file::initialize_profile(dir.path(), config)?;
        let config = HostConfig::load(&dir.path().join("host.json"))?;
        let child = mygs_host_async()
            .arg("worker")
            .arg(dir.path())
            .kill_on_drop(true)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        let mut fixture = Self { dir, child, config };
        for _ in 0..100 {
            if fixture.socket().exists() {
                return Ok(fixture);
            }
            anyhow::ensure!(fixture.child.try_wait()?.is_none(), "worker exited");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        anyhow::bail!("management endpoint never became available")
    }
    fn socket(&self) -> std::path::PathBuf {
        self.dir.path().join("management.sock")
    }
    async fn raw(&self, bytes: &[u8]) -> anyhow::Result<Value> {
        let mut stream = tokio::net::UnixStream::connect(self.socket()).await?;
        stream.write_all(bytes).await?;
        stream.shutdown().await?;
        let mut response = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response)).await??;
        Ok(serde_json::from_slice(&response)?)
    }
    async fn request(&self, value: Value) -> anyhow::Result<Value> {
        let mut bytes = serde_json::to_vec(&value)?;
        bytes.push(b'\n');
        self.raw(&bytes).await
    }
}
#[tokio::test]
async fn private_status_reload_and_shutdown() -> anyhow::Result<()> {
    let mut f = Fixture::start().await?;
    assert_eq!(
        std::fs::metadata(f.dir.path())?.permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(f.socket())?.permissions().mode() & 0o777,
        0o600
    );
    let before = f.request(json!({"op":"status"})).await?;
    assert_eq!(before["ok"], true);
    assert_eq!(before["running"], Value::Null);
    let mut stale = serde_json::to_value(&f.config)?;
    stale["name"] = json!("Updated host");
    let reload = f.request(json!({"op":"reload", "config":stale})).await?;
    assert_eq!(reload["ok"], true);
    assert_eq!(reload["generation"], 2);
    let persisted = HostConfig::load(&f.dir.path().join("host.json"))?;
    assert_eq!(persisted.name, "Updated host");
    stale["name"] = json!("");
    assert_eq!(
        f.request(json!({"op":"reload","config":stale})).await?["ok"],
        false
    );
    let after = f.request(json!({"op":"status"})).await?;
    assert_eq!(after["generation"], 2);
    assert_eq!(after["configured"]["name"], "Updated host");
    assert_eq!(after["address"], before["address"]);
    let valid_bytes = std::fs::read(f.dir.path().join("host.json"))?;
    std::fs::write(f.dir.path().join("host.json"), b"invalid JSON")?;
    assert_eq!(f.request(json!({"op":"reload"})).await?["ok"], false);
    assert_eq!(f.request(json!({"op":"status"})).await?["generation"], 2);
    std::fs::write(f.dir.path().join("host.json"), valid_bytes)?;
    assert_eq!(f.request(json!({"op":"close"})).await?["ok"], true);
    assert_eq!(f.request(json!({"op":"shutdown"})).await?["ok"], true);
    assert!(
        tokio::time::timeout(Duration::from_secs(5), f.child.wait())
            .await??
            .success()
    );
    assert!(!f.socket().exists());
    Ok(())
}

#[tokio::test]
async fn refuses_existing_socket_symlinks_and_public_directory() -> anyhow::Result<()> {
    use mygs_host::management::Listener;
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let socket = dir.path().join("management.sock");
    let existing = tokio::net::UnixListener::bind(&socket)?;
    assert!(Listener::bind(&socket).await.is_err());
    assert!(socket.exists());
    drop(existing);
    std::fs::remove_file(&socket)?;
    std::os::unix::fs::symlink(dir.path().join("missing"), &socket)?;
    assert!(Listener::bind(&socket).await.is_err());
    assert!(std::fs::symlink_metadata(&socket)?.file_type().is_symlink());
    std::fs::remove_file(&socket)?;
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(dir.path(), &alias)?;
    assert!(
        Listener::bind(&alias.join("management.sock"))
            .await
            .is_err()
    );
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755))?;
    assert!(Listener::bind(&socket).await.is_err());
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let owned = Listener::bind(&socket).await?;
    assert!(socket.exists());
    drop(owned);
    assert!(!socket.exists());
    Ok(())
}

#[tokio::test]
async fn malformed_bounded_frames_do_not_break_listener_or_generation() -> anyhow::Result<()> {
    let f = Fixture::start().await?;
    for bytes in [
        b"wat\n".to_vec(),
        b"{\"op\":\"close\",\"unknown\":1}\n".to_vec(),
        b"{\"op\":\"reload\"}".to_vec(),
        vec![b'x'; 65536],
    ] {
        assert_eq!(f.raw(&bytes).await?["ok"], false);
    }
    assert_eq!(f.request(json!({"op":"status"})).await?["generation"], 1);
    Ok(())
}

#[tokio::test]
async fn changed_endpoints_are_reported_as_restart_required_and_stay_live() -> anyhow::Result<()> {
    let f = Fixture::start().await?;
    let before = f.request(json!({"op":"status"})).await?;
    let mut update = f.config.clone();
    update.bind = "127.0.0.1:48111".parse()?;
    update.integration.as_mut().unwrap().management_socket = f.dir.path().join("later.sock");
    let reply = f.request(json!({"op":"reload","config":update})).await?;
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["restart_required"], true);
    assert_eq!(reply["address"], before["address"]);
    assert_eq!(
        reply["active"]["integration"],
        before["active"]["integration"]
    );
    assert_eq!(reply["configured"]["bind"], "127.0.0.1:48111");
    assert!(!f.dir.path().join("later.sock").exists());
    assert_eq!(f.request(json!({"op":"status"})).await?["ok"], true);
    Ok(())
}

#[tokio::test]
async fn recovers_only_owned_stale_socket_and_refuses_live_owner() -> anyhow::Result<()> {
    use mygs_host::management::Listener;
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let socket = dir.path().join("management.sock");
    let live = tokio::net::UnixListener::bind(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    assert!(Listener::bind(&socket).await.is_err());
    assert!(socket.exists());
    drop(live);
    let recovered = Listener::bind(&socket).await?;
    assert!(Listener::bind(&socket).await.is_err());
    assert!(socket.exists());
    drop(recovered);
    assert!(!socket.exists());
    Ok(())
}

#[tokio::test]
async fn crashed_worker_restarts_with_same_management_endpoint() -> anyhow::Result<()> {
    let mut f = Fixture::start().await?;
    f.child.start_kill()?;
    f.child.wait().await?;
    assert!(f.socket().exists());
    f.child = mygs_host_async()
        .arg("worker")
        .arg(f.dir.path())
        .kill_on_drop(true)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    for _ in 0..100 {
        if let Ok(reply) = f.request(json!({"op":"status"})).await {
            assert_eq!(reply["ok"], true);
            assert_eq!(f.request(json!({"op":"shutdown"})).await?["ok"], true);
            assert!(f.child.wait().await?.success());
            return Ok(());
        }
        anyhow::ensure!(f.child.try_wait()?.is_none(), "restarted worker exited");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    anyhow::bail!("stale socket blocked worker restart")
}

#[tokio::test]
async fn rejects_unsafe_lock_and_cleanup_preserves_replacement_inode() -> anyhow::Result<()> {
    use mygs_host::management::Listener;
    let dir = tempfile::tempdir()?;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    let socket = dir.path().join("management.sock");
    let lock = dir.path().join(".management.sock.lock");
    std::os::unix::fs::symlink(dir.path().join("missing"), &lock)?;
    assert!(Listener::bind(&socket).await.is_err());
    assert!(std::fs::symlink_metadata(&lock)?.file_type().is_symlink());
    std::fs::remove_file(&lock)?;
    std::fs::write(&lock, b"")?;
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o666))?;
    assert!(Listener::bind(&socket).await.is_err());
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o600))?;
    let owned = Listener::bind(&socket).await?;
    std::fs::remove_file(&socket)?;
    std::fs::write(&socket, b"replacement file must survive")?;
    drop(owned);
    assert_eq!(std::fs::read(&socket)?, b"replacement file must survive");
    assert!(lock.exists(), "ownership lock inode must remain stable");
    Ok(())
}
