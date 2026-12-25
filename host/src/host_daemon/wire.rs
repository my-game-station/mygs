//! The daemon's socket format (legacy-host-contract 1): `$XDG_RUNTIME_DIR/mygs-host/`
//! (0700, owner-checked), sockets 0600, `SO_PEERCRED` uid check, one JSON line request of at
//! most 64 KiB per connection, reply = header line `{status,content_type,length,etag}` plus
//! `length` body bytes, then close. Singleton through `flock` on `daemon.lock`.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

/// The socket folder under `$XDG_RUNTIME_DIR`. The comparison build has its own daemon sockets, but still shares admission locks under the real XDG_RUNTIME_DIR.
/// Unknown names must never fall back to the hybrid daemon or become arbitrary paths.
pub fn directory_name() -> Result<&'static str> {
    directory_name_for(std::env::var_os("MYGS_INSTANCE").as_deref())
}

fn directory_name_for(instance: Option<&std::ffi::OsStr>) -> Result<&'static str> {
    match instance {
        None => Ok(mygs_library::layout::SOCKETS),
        Some(value) if value == "steam-standalone" => Ok("mygs-steam-standalone-host"),
        _ => bail!("MYGS_INSTANCE must be unset or steam-standalone"),
    }
}
pub const MAX_REQUEST: usize = 64 * 1024;
/// The daemon's reply cap: the largest feature body plus header room.
pub const MAX_REPLY: usize = 32 * 1024 * 1024 + 64 * 1024;
pub const IO_TIMEOUT: Duration = Duration::from_secs(30);
pub const ALREADY_RUNNING: &str = "MyGS host is already running";

#[cfg(test)]
mod instance_tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn comparison_daemon_does_not_share_the_hybrid_singleton_or_sockets() {
        let runtime = Path::new("/run/user/1000");
        assert_eq!(
            runtime.join(directory_name_for(None).unwrap()),
            runtime.join("mygs-host")
        );
        assert_eq!(
            runtime.join(directory_name_for(Some(OsStr::new("steam-standalone"))).unwrap()),
            runtime.join("mygs-steam-standalone-host")
        );
        for value in [
            "",
            "../mygs-host",
            "unknown",
            "/tmp/other",
            "steam-standalone/other",
        ] {
            assert!(
                directory_name_for(Some(OsStr::new(value))).is_err(),
                "{value}"
            );
        }
    }
}

/// One reply: the daemon's header fields and body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireReply {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    pub etag: Option<String>,
}

impl WireReply {
    pub fn json(status: u16, value: &Value) -> Self {
        Self {
            status,
            content_type: "application/json".into(),
            body: value.to_string().into_bytes(),
            etag: None,
        }
    }
    /// `{"error":"<code>"}`
    pub fn error(status: u16, code: &str) -> Self {
        Self::json(status, &json!({"error": code}))
    }
}

impl From<crate::host_library::Reply> for WireReply {
    fn from(r: crate::host_library::Reply) -> Self {
        Self {
            status: r.status,
            content_type: r.content_type,
            body: r.body,
            etag: r.etag,
        }
    }
}

/// Create `dir` (0700) when missing and refuse anything but a real directory we own, 0700.
pub fn prepare_dir(dir: &Path) -> Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
            return Err(e).with_context(|| format!("cannot create {}", dir.display()));
        }
        _ => {}
    }
    let meta = dir.symlink_metadata()?;
    ensure!(
        meta.is_dir()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.permissions().mode() & 0o777 == 0o700,
        "{} must be a private directory (0700) owned by this user",
        dir.display()
    );
    Ok(())
}

/// The singleton lock (`daemon.lock`), held for the process life.
pub struct Singleton(#[allow(dead_code)] mygs_library::exclusive_lock::ExclusiveLock);

impl Singleton {
    pub fn take(dir: &Path) -> Result<Self> {
        let path = dir.join("daemon.lock");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)
            .with_context(|| format!("Cannot lock {}.", path.display()))?;
        match mygs_library::exclusive_lock::ExclusiveLock::try_new(file) {
            Ok(lock) => Ok(Self(lock)),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => bail!(ALREADY_RUNNING),
            Err(_) => bail!("Cannot lock {}.", path.display()),
        }
    }
}

/// A listening socket that removes its own file on drop (only if it is still ours).
pub struct Endpoint {
    listener: UnixListener,
    path: PathBuf,
    inode: u64,
    device: u64,
}

impl Endpoint {
    /// Bind `path` (0600). Only call while holding the singleton: an existing socket file of
    /// ours is then stale and replaced; anything else there is refused.
    pub fn bind(path: &Path) -> Result<Self> {
        match path.symlink_metadata() {
            Ok(meta) => {
                ensure!(
                    meta.file_type().is_socket() && meta.uid() == unsafe { libc::geteuid() },
                    "unsafe existing socket {}",
                    path.display()
                );
                std::fs::remove_file(path)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        // umask may be wider than 0177; tighten before anyone can connect meaningfully (the
        // directory is 0700, so nobody else can reach it meanwhile).
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        let meta = path.symlink_metadata()?;
        Ok(Self {
            listener,
            path: path.into(),
            inode: meta.ino(),
            device: meta.dev(),
        })
    }

    /// The next connection from this user; other users' connections are dropped.
    pub async fn accept(&self) -> Result<UnixStream> {
        loop {
            let (stream, _) = self.listener.accept().await?;
            if stream
                .peer_cred()
                .is_ok_and(|c| c.uid() == unsafe { libc::geteuid() })
            {
                return Ok(stream);
            }
        }
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if self
            .path
            .symlink_metadata()
            .is_ok_and(|m| m.ino() == self.inode && m.dev() == self.device)
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// What came in on a connection.
pub enum Incoming {
    Json(Value),
    /// Not JSON (or not an object): answered `400 invalid-json`.
    Invalid,
}

/// Read the one request line. `Err` (oversized, timeout, IO) means: abort the connection.
pub async fn read_request(stream: &mut UnixStream) -> Result<Incoming> {
    let mut bytes = Vec::new();
    tokio::time::timeout(IO_TIMEOUT, async {
        let mut chunk = [0u8; 4096];
        loop {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            if let Some(end) = chunk[..n].iter().position(|b| *b == b'\n') {
                bytes.extend_from_slice(&chunk[..end]);
                break;
            }
            bytes.extend_from_slice(&chunk[..n]);
            ensure!(bytes.len() <= MAX_REQUEST, "request too large");
        }
        ensure!(bytes.len() <= MAX_REQUEST, "request too large");
        Ok(())
    })
    .await
    .context("request timed out")??;
    Ok(match serde_json::from_slice::<Value>(&bytes) {
        Ok(v @ Value::Object(_)) => Incoming::Json(v),
        _ => Incoming::Invalid,
    })
}

/// Write the header line and body, then close the write side.
pub async fn write_reply(stream: &mut UnixStream, reply: &WireReply) -> Result<()> {
    let reply = if reply.body.len() > MAX_REPLY {
        &WireReply::error(500, "reply-too-large")
    } else {
        reply
    };
    let header = json!({
        "status": reply.status,
        "content_type": reply.content_type,
        "length": reply.body.len(),
        // The daemon always sent the key, empty when there is no tag.
        "etag": reply.etag.clone().unwrap_or_default(),
    });
    let mut bytes = header.to_string().into_bytes();
    bytes.push(b'\n');
    tokio::time::timeout(IO_TIMEOUT, async {
        stream.write_all(&bytes).await?;
        stream.write_all(&reply.body).await?;
        stream.shutdown().await
    })
    .await
    .context("reply timed out")??;
    Ok(())
}

/// Client side, for tests and tools: one request, one reply.
pub async fn call(socket: &Path, request: &Value) -> Result<(Value, Vec<u8>)> {
    let mut stream = UnixStream::connect(socket).await?;
    let mut line = request.to_string().into_bytes();
    line.push(b'\n');
    stream.write_all(&line).await?;
    let mut all = Vec::new();
    stream.read_to_end(&mut all).await?;
    let end = all
        .iter()
        .position(|b| *b == b'\n')
        .context("reply header missing")?;
    let header: Value = serde_json::from_slice(&all[..end])?;
    let body = all[end + 1..].to_vec();
    ensure!(
        header["length"].as_u64() == Some(body.len() as u64),
        "reply length mismatch"
    );
    Ok((header, body))
}
