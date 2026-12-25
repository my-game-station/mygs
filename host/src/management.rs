//! Owner-only newline JSON management transport. One request/reply per connection.
use crate::HostConfig;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
};

pub const MAX_FRAME: usize = 64 * 1024;
pub const IO_TIMEOUT: Duration = Duration::from_secs(5);
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Request {
    Status {},
    SelfStream {},
    /// Continue here for the game on this host's own screen a device plays: back to its
    /// window.
    LocalReturn {},
    Close {
        #[serde(default)]
        unwatched_only: bool,
        #[serde(default)]
        expected_game: Option<String>,
        #[serde(default)]
        expected_device: Option<String>,
    },
    Reload {
        #[serde(default)]
        config: Option<Box<HostConfig>>,
    },
    Shutdown {},
    /// The daemon tells whether `/mygs/v1/host/metrics` was requested in the last 10 s.
    MetricsHttp {
        active: bool,
    },
    /// The daemon tells whether a game is being played on the host (local play
    /// included). A local game (`myhost local-launch`) names its game and reservation id, so paired
    /// devices may join it with a controller.
    Playing {
        active: bool,
        #[serde(default)]
        local_game: Option<String>,
        #[serde(default)]
        local_instance: Option<String>,
        /// This device's id in the group, the holder of the
        /// local game that a take-over confirmation names; and the game's title.
        #[serde(default)]
        local_owner: Option<String>,
        #[serde(default)]
        local_name: Option<String>,
        #[serde(default)]
        controller_layouts: crate::controller_layouts::Active,
        #[serde(default)]
        extension_profile: Option<Box<myinput::mapping::Profile>>,
        /// This host's now playing record, which the worker publishes to the group.
        #[serde(default)]
        now_playing: Option<mss_transport::group::now_playing::NowPlaying>,
        /// The local game takes the host's pads over: the reply names its
        /// device view socket.
        #[serde(default)]
        local_takeover: bool,
    },
    /// Host-local Swap players (`controllers.swap`), as `Action::SwapControllers`.
    ControllerSwap {
        session_id: String,
        players: [u8; 2],
        roster: u64,
    },
    /// Game `game`'s controller type changed (`input.virtual_pad`): its running
    /// virtual controllers are rebuilt to it. `virtual_pad` is the stored value; absent,
    /// `auto` or anything unknown is Automatic.
    ControllerVirtualPad {
        game: String,
        #[serde(default)]
        virtual_pad: Option<String>,
    },
    ControllerLayouts {
        game: String,
        layouts: crate::controller_layouts::Active,
    },
    /// Host-local Join with controller: this host's pads may join game instance
    /// `session_id` on a press for a while.
    ControllerJoinHost {
        session_id: String,
    },
    /// Host-local Leave on a controller row: frees `player` (from 1) if one of the host's
    /// own pads holds it on game instance `session_id`.
    ControllerLeaveHost {
        session_id: String,
        player: u8,
    },
    /// A `group.*` or `device.rename` control operation (`host_daemon::group_control`): the
    /// worker owns `group.json`, so every change goes through it.
    Group {
        request: serde_json::Value,
    },
}
pub struct Listener {
    _lock: mygs_library::exclusive_lock::ExclusiveLock,
    listener: UnixListener,
    path: PathBuf,
    inode: u64,
    device: u64,
}
impl Listener {
    /// Hold a stable lock inode for the listener lifetime. Recover only an owned
    /// stale socket, never a live endpoint, foreign file, or symlink.
    pub async fn bind(path: &Path) -> Result<Self> {
        ensure!(path.is_absolute(), "management socket must be absolute");
        let parent = path.parent().context("management parent missing")?;
        let uid = unsafe { libc::geteuid() };
        let mut current = PathBuf::new();
        for component in parent.components() {
            ensure!(
                !matches!(component, Component::ParentDir),
                "management traversal"
            );
            current.push(component);
            if current == parent && !current.exists() {
                std::fs::DirBuilder::new().mode(0o700).create(&current)?;
            }
            let meta = std::fs::symlink_metadata(&current)?;
            ensure!(
                meta.is_dir() && !meta.file_type().is_symlink(),
                "unsafe management directory"
            );
            let mode = meta.permissions().mode();
            ensure!(
                mode & 0o022 == 0 || mode & 0o1000 != 0,
                "unsafe management ancestor"
            );
            if current == parent {
                ensure!(
                    meta.uid() == uid && mode & 0o777 == 0o700,
                    "management directory must be owner-only mode 0700"
                );
            }
        }
        let mut lock_name = std::ffi::OsString::from(".");
        lock_name.push(
            path.file_name()
                .context("management socket filename missing")?,
        );
        lock_name.push(".lock");
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(parent.join(lock_name))?;
        let lock_meta = lock.metadata()?;
        ensure!(
            lock_meta.is_file()
                && lock_meta.uid() == uid
                && lock_meta.permissions().mode() & 0o777 == 0o600,
            "unsafe management ownership lock"
        );
        let lock = mygs_library::exclusive_lock::ExclusiveLock::try_new(lock)
            .context("management endpoint already owned")?;
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
            Ok(meta) => {
                ensure!(
                    meta.file_type().is_socket()
                        && meta.uid() == uid
                        && meta.permissions().mode() & 0o777 == 0o600,
                    "unsafe existing management endpoint"
                );
                // A full backlog may stall a connect; it never proves staleness.
                match tokio::time::timeout(Duration::from_millis(250), UnixStream::connect(path))
                    .await
                {
                    Ok(Err(e)) if e.raw_os_error() == Some(libc::ECONNREFUSED) => {}
                    _ => anyhow::bail!("management endpoint still live"),
                }
                let current = std::fs::symlink_metadata(path)?;
                ensure!(
                    current.ino() == meta.ino()
                        && current.dev() == meta.dev()
                        && current.uid() == uid
                        && current.file_type().is_socket()
                        && current.permissions().mode() & 0o777 == 0o600,
                    "management endpoint changed during recovery"
                );
                std::fs::remove_file(path)?;
            }
        }
        let listener = UnixListener::bind(path)?;
        let meta = std::fs::symlink_metadata(path)?;
        let owned = Self {
            _lock: lock,
            listener,
            path: path.into(),
            inode: meta.ino(),
            device: meta.dev(),
        };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(owned)
    }
    pub async fn accept(&self) -> Result<UnixStream> {
        let (stream, _) = self.listener.accept().await?;
        ensure!(
            stream.peer_cred()?.uid() == unsafe { libc::geteuid() },
            "management peer UID mismatch"
        );
        Ok(stream)
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        if std::fs::symlink_metadata(&self.path)
            .is_ok_and(|m| m.ino() == self.inode && m.dev() == self.device)
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}
pub async fn read_request(stream: &mut UnixStream) -> Result<Request> {
    tokio::time::timeout(IO_TIMEOUT, async {
        let mut bytes = Vec::new();
        loop {
            let byte = stream.read_u8().await?;
            if byte == b'\n' {
                break;
            }
            ensure!(bytes.len() < MAX_FRAME - 1, "management request too large");
            bytes.push(byte);
        }
        Ok(serde_json::from_slice(&bytes)?)
    })
    .await?
}
pub async fn write_reply(stream: &mut UnixStream, reply: &serde_json::Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(reply)?;
    if bytes.len() >= MAX_FRAME {
        bytes = br#"{"ok":false,"error":"management reply too large"}"#.to_vec();
    }
    bytes.push(b'\n');
    tokio::time::timeout(IO_TIMEOUT, async {
        stream.write_all(&bytes).await?;
        stream.shutdown().await
    })
    .await??;
    Ok(())
}
/// Deliberately excludes credentials, identity-key mappings, game paths and argv.
pub fn safe_config(config: &HostConfig) -> serde_json::Value {
    serde_json::json!({"name":config.name,"bind":config.bind,"disconnect_grace_secs":config.disconnect_grace_secs,
        "video":config.video,"presentation":config.presentation,"audio_codec":config.audio_codec,
        "capture_clock":config.capture_clock,"fec_enabled":config.fec_enabled,
        "local_audio_sink":config.local_audio_sink,"compositor_binary":config.compositor_binary,
        "integration":config.integration,"game_count":config.games.len()})
}

/// The `status` reply while the host lock may be busy. A launch holds that lock through store
/// preparation (Steam sign-in and Cloud take seconds), longer than the supervisor waits, and a
/// worker busy launching is alive: past `wait` the last reply answers instead.
pub async fn status_while_busy(
    fresh: impl std::future::Future<Output = Result<serde_json::Value>>,
    wait: Duration,
    last: &std::sync::Mutex<Option<serde_json::Value>>,
) -> Result<serde_json::Value> {
    match tokio::time::timeout(wait, fresh).await {
        Ok(reply) => {
            if let Ok(value) = &reply {
                *last.lock().unwrap_or_else(|e| e.into_inner()) = Some(value.clone());
            }
            reply
        }
        Err(_) => last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .context("host busy"),
    }
}

#[cfg(test)]
mod close_wire_tests {
    use super::Request;

    #[test]
    fn close_without_unwatched_only_still_parses() {
        let request = serde_json::from_str(r#"{"op":"close"}"#).unwrap();
        assert!(matches!(
            request,
            Request::Close {
                unwatched_only: false,
                expected_game: None,
                expected_device: None,
            }
        ));

        let request = serde_json::from_str(r#"{"op":"close","unwatched_only":true}"#).unwrap();
        assert!(matches!(
            request,
            Request::Close {
                unwatched_only: true,
                expected_game: None,
                expected_device: None,
            }
        ));
    }
}

#[cfg(test)]
mod busy_status_tests {
    use super::*;

    #[tokio::test]
    async fn a_busy_host_answers_with_its_last_status() {
        let last = std::sync::Mutex::new(None);
        let wait = Duration::from_millis(50);
        let lock = tokio::sync::Mutex::new(());
        let fresh = |state: &'static str| {
            let lock = &lock;
            async move {
                let _held = lock.lock().await;
                Ok(serde_json::json!({ "state": state }))
            }
        };
        // Busy before any status was given: no reply to fall back on.
        let held = lock.lock().await;
        assert!(
            status_while_busy(fresh("ready"), wait, &last)
                .await
                .is_err()
        );
        drop(held);
        let ready = status_while_busy(fresh("ready"), wait, &last)
            .await
            .unwrap();
        assert_eq!(ready["state"], "ready");
        let _launching = lock.lock().await;
        let busy = status_while_busy(fresh("other"), wait, &last)
            .await
            .unwrap();
        assert_eq!(busy, ready);
    }
}
