//! The guard request a launch hands to its guard process, and the host Steam ownership marker
//! that keeps one guarded Steam owner at a time.
use super::*;
use std::path::PathBuf;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(Default)]
#[serde(rename_all = "snake_case")]
pub(super) enum Presentation {
    #[default]
    Streaming,
    Local,
}

/// Where a local takeover's device view wraps the game's command.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewAt {
    /// The command is the game.
    Game,
    /// The command is the Streamscope window; the game follows its `--`.
    AfterCompositor,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GuardRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) steam_installation: Option<SteamInstallation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) epic_installation: Option<EpicInstallation>,
    #[serde(default)]
    pub(super) presentation: Presentation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) local_session_socket: Option<PathBuf>,
    /// In-process launches: drop inherited `KYTY_*`/`TRACY_*` before the game env.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) scrub_inherited: bool,
    /// A streamed standalone core lives in the parent. Transfer the proven-empty
    /// guard marker to that owner until post-play Cloud and core shutdown finish.
    #[serde(default)]
    pub(super) retain_steam_owner: bool,
    /// The parent's standalone core checks that the game reached Steam.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) host_checks_steam_start: bool,
    /// Local takeover asked for (`takeover_for`), and where the device view
    /// wraps the command. The worker's socket comes with the `acquired` reply; None plays
    /// native.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takeover: Option<ViewAt>,
    pub(super) context: RuntimeContext,
    pub(super) game: Game,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SteamInstallation {
    pub(super) app_id: String,
    pub(super) directory: std::path::PathBuf,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EpicInstallation {
    pub(super) app_name: String,
    pub(super) root: std::path::PathBuf,
    pub(super) directory: std::path::PathBuf,
}

/// Remove only our validated, dead-owner request files left by an abrupt worker
/// crash before the helper consumed them. Live launches and unrelated files stay intact.
pub fn cleanup_requests(profile: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    validate_runtime(profile)?;
    let parent = profile.metadata()?;
    ensure!(
        parent.uid() == unsafe { libc::geteuid() } && parent.permissions().mode() & 0o077 == 0,
        "unsafe launch profile"
    );
    for entry in std::fs::read_dir(profile)? {
        let entry = entry?;
        let name = entry.file_name();
        // An outcome no worker read (it died, or closed first): no game runs at startup.
        if name
            .to_str()
            .and_then(|s| s.strip_prefix("launch-request-"))
            .and_then(|s| s.strip_suffix(".json.outcome"))
            .is_some_and(valid_game_id)
        {
            let path = entry.path();
            if path
                .symlink_metadata()
                .is_ok_and(|meta| meta.is_file() && meta.uid() == unsafe { libc::geteuid() })
            {
                std::fs::remove_file(path)?;
            }
            continue;
        }
        let Some(id) = name
            .to_str()
            .and_then(|s| s.strip_prefix("launch-request-"))
            .and_then(|s| s.strip_suffix(".json"))
        else {
            continue;
        };
        if !valid_game_id(id) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if !meta.is_file()
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.permissions().mode() & 0o077 != 0
            || meta.len() > 1024 * 1024
        {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(request) = serde_json::from_slice::<GuardRequest>(&bytes) else {
            continue;
        };
        if process_start(request.context.owner_pid).ok().as_deref()
            == Some(request.context.owner_start.as_str())
        {
            continue;
        }
        let Ok(current) = path.symlink_metadata() else {
            continue;
        };
        if current.dev() == meta.dev() && current.ino() == meta.ino() {
            std::fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// What a resolved launch asks of its guard.
#[derive(Default)]
pub struct GuardOptions {
    pub local: bool,
    pub retain_steam_owner: bool,
    pub host_checks_steam_start: bool,
    /// Local takeover asked for.
    pub takeover: Option<ViewAt>,
}

pub struct GuardRequestFile(std::path::PathBuf);
impl GuardRequestFile {
    pub fn create(
        profile: &Path,
        context: &RuntimeContext,
        game: &Game,
        local: bool,
    ) -> Result<Self> {
        let presentation = if local {
            Presentation::Local
        } else {
            Presentation::Streaming
        };
        Self::create_for(
            profile,
            &GuardRequest {
                steam_installation: None,
                epic_installation: None,
                presentation,
                local_session_socket: None,
                scrub_inherited: false,
                retain_steam_owner: false,
                host_checks_steam_start: false,
                takeover: None,
                context: context.clone(),
                game: game.clone(),
            },
        )
    }
    /// Request for a resolved launch; the session plan decides the environment scrub.
    pub fn create_resolved(
        profile: &Path,
        context: &RuntimeContext,
        launch: &crate::resolver::ResolvedLaunch,
        options: GuardOptions,
    ) -> Result<Self> {
        let GuardOptions {
            local,
            retain_steam_owner,
            host_checks_steam_start,
            takeover,
        } = options;
        let presentation = if local {
            Presentation::Local
        } else {
            Presentation::Streaming
        };
        ensure!(
            !retain_steam_owner
                // Launch runs through the host's own Steam/Epic code.
                || (!local && launch.session.kind.is_store(crate::resolver::STEAM_STORE)),
            "invalid Steam cleanup owner"
        );
        let steam_installation = if launch.session.kind.is_store(crate::resolver::STEAM_STORE) {
            let app_id = launch
                .game
                .env
                .get("SteamAppId")
                .context("Steam app identity is unavailable")?
                .clone();
            mygs_store_steam::valid_app(&app_id)?;
            let directory = launch
                .session
                .applied
                .get("steam_install_path")
                .and_then(serde_json::Value::as_str)
                .map(std::path::PathBuf::from)
                .filter(|path| path.is_absolute())
                .context("Steam installation mapping is unavailable")?;
            Some(SteamInstallation { app_id, directory })
        } else {
            None
        };
        // Launch runs through the host's own Steam/Epic code.
        let epic_installation = if launch.session.kind.is_store(crate::resolver::EPIC_STORE) {
            let string = |key| {
                launch
                    .session
                    .applied
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .context("Epic installation identity is unavailable")
            };
            Some(EpicInstallation {
                app_name: string("epic_app_name")?.into(),
                root: string("epic_state_root")?.into(),
                directory: string("epic_install_path")?.into(),
            })
        } else {
            None
        };
        let local_session_socket = if local
            && launch.session.kind == crate::resolver::SessionKind::Extension
            && launch.session.live
        {
            launch.session.local_session_socket.clone()
        } else {
            None
        };
        Self::create_for(
            profile,
            &GuardRequest {
                steam_installation,
                epic_installation,
                presentation,
                local_session_socket,
                scrub_inherited: launch.session.scrub_inherited(),
                retain_steam_owner,
                host_checks_steam_start,
                takeover,
                context: context.clone(),
                game: launch.game.clone(),
            },
        )
    }
    fn create_for(profile: &Path, request: &GuardRequest) -> Result<Self> {
        use std::{
            io::Write,
            os::unix::fs::{MetadataExt, OpenOptionsExt},
        };
        validate_runtime(profile)?;
        let meta = profile.symlink_metadata()?;
        ensure!(
            meta.uid() == unsafe { libc::geteuid() } && meta.permissions().mode() & 0o077 == 0,
            "unsafe launch profile"
        );
        let path = profile.join(format!("launch-request-{}.json", crate::random_token()?));
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)?;
        let guard = Self(path);
        let bytes = serde_json::to_vec(request)?;
        ensure!(bytes.len() <= 1024 * 1024, "launch request too large");
        file.write_all(&bytes)?;
        Ok(guard)
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for GuardRequestFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Durable admission barrier. Only the dedicated guard removes a live attempt's
/// marker, after waitpid proves it has no remaining children.
pub fn host_steam_marker(lock: &Path) -> std::path::PathBuf {
    let mut path = lock.as_os_str().to_os_string();
    path.push(".host-steam-owner");
    path.into()
}
pub fn host_steam_ownership_blocked(lock: &Path) -> bool {
    !matches!(std::fs::symlink_metadata(host_steam_marker(lock)),Err(error) if error.kind()==std::io::ErrorKind::NotFound)
}
/// Whether the guard recorded in the host Steam marker is still running.
/// An unreadable or malformed marker counts as dead (fail closed).
pub(crate) fn host_steam_guard_alive(lock: &Path) -> bool {
    use std::{io::Read, os::unix::fs::OpenOptionsExt};
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(host_steam_marker(lock))
    else {
        return false;
    };
    let mut bytes = Vec::new();
    if file.take(4097).read_to_end(&mut bytes).is_err() || bytes.len() > 4096 {
        return false;
    }
    serde_json::from_slice::<HostSteamOwnership>(&bytes)
        .is_ok_and(|r| process_start(r.guard_pid).ok().as_deref() == Some(r.guard_start.as_str()))
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HostSteamOwnership {
    pub(super) version: u32,
    pub(super) attempt: String,
    pub(super) guard_pid: u32,
    pub(super) guard_start: String,
    pub(super) verified_empty: bool,
}
pub(super) struct HostSteamMarker {
    pub(super) path: std::path::PathBuf,
    pub(super) file: std::fs::File,
    pub(super) record: HostSteamOwnership,
}
impl HostSteamMarker {
    pub(super) fn create(context: &RuntimeContext) -> Result<Self> {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let path = host_steam_marker(&context.local_game_lock);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .read(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
            .context("host Steam ownership marker already exists or cannot be created")?;
        let record = HostSteamOwnership {
            version: 1,
            attempt: context.session_id.clone(),
            guard_pid: std::process::id(),
            guard_start: process_start(std::process::id())?,
            verified_empty: false,
        };
        file.write_all(&serde_json::to_vec(&record)?)?;
        file.sync_all()?;
        std::fs::File::open(path.parent().context("marker parent missing")?)?.sync_all()?;
        Ok(Self { path, file, record })
    }
    pub(super) fn finish(mut self) -> Result<()> {
        use std::{
            io::{Seek, Write},
            os::unix::fs::MetadataExt,
        };
        self.record.verified_empty = true;
        self.file.rewind()?;
        self.file.set_len(0)?;
        self.file.write_all(&serde_json::to_vec(&self.record)?)?;
        self.file.sync_all()?;
        let held = self.file.metadata()?;
        let current = std::fs::symlink_metadata(&self.path)?;
        ensure!(
            current.is_file() && current.dev() == held.dev() && current.ino() == held.ino(),
            "ownership marker replaced"
        );
        std::fs::remove_file(&self.path)?;
        std::fs::File::open(self.path.parent().context("marker parent missing")?)?.sync_all()?;
        Ok(())
    }
    pub(super) fn handoff(mut self, context: &RuntimeContext) -> Result<()> {
        use std::{io::Write, os::unix::fs::MetadataExt};
        ensure!(
            process_start(context.owner_pid)? == context.owner_start,
            "launch owner exited"
        );
        self.record.guard_pid = context.owner_pid;
        self.record.guard_start = context.owner_start.clone();
        self.record.verified_empty = true;
        let parent = self.path.parent().context("marker parent missing")?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
        temporary.write_all(&serde_json::to_vec(&self.record)?)?;
        temporary.as_file().sync_all()?;
        let held = self.file.metadata()?;
        let current = std::fs::symlink_metadata(&self.path)?;
        ensure!(
            current.is_file() && current.dev() == held.dev() && current.ino() == held.ino(),
            "ownership marker replaced"
        );
        temporary.persist(&self.path)?;
        std::fs::File::open(parent)?.sync_all()?;
        Ok(())
    }
}

/// The parent may release only its own guard's verified handoff after core shutdown.
pub fn release_steam_cloud_owner(context: &RuntimeContext) -> Result<()> {
    use std::{
        io::Read,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    let path = host_steam_marker(&context.local_game_lock);
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.permissions().mode() & 0o077 == 0
            && meta.len() <= 4096,
        "unsafe ownership marker"
    );
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes)?;
    let record: HostSteamOwnership = serde_json::from_slice(&bytes)?;
    ensure!(
        record.version == 1
            && record.attempt == context.session_id
            && record.verified_empty
            && record.guard_pid == context.owner_pid
            && record.guard_start == context.owner_start,
        "Steam cleanup ownership was not handed off"
    );
    let current = std::fs::symlink_metadata(&path)?;
    ensure!(
        current.dev() == meta.dev() && current.ino() == meta.ino(),
        "ownership marker replaced"
    );
    std::fs::remove_file(&path)?;
    std::fs::File::open(path.parent().context("marker parent missing")?)?.sync_all()?;
    Ok(())
}
/// Local-only repair for a leftover marker with a durable ECHILD attestation.
/// Failed/unknown ownership cannot be proved safe after supervisor death, and
/// requires explicit owner investigation rather than a client clear operation.
pub fn recover_host_steam_marker(lock: &Path) -> Result<()> {
    use std::{
        io::Read,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    let parent = lock.parent().context("lock parent missing")?;
    validate_runtime(parent)?;
    let parent_meta = parent.metadata()?;
    ensure!(
        parent_meta.uid() == unsafe { libc::geteuid() }
            && parent_meta.permissions().mode() & 0o077 == 0,
        "unsafe marker parent"
    );
    let path = host_steam_marker(lock);
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.permissions().mode() & 0o077 == 0
            && meta.len() <= 4096,
        "unsafe ownership marker"
    );
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes)?;
    let record: HostSteamOwnership = serde_json::from_slice(&bytes)?;
    ensure!(
        record.version == 1 && valid_game_id(&record.attempt) && record.verified_empty,
        "ownership is incomplete; explicit verified owner recovery required"
    );
    ensure!(
        process_start(record.guard_pid).ok().as_deref() != Some(record.guard_start.as_str()),
        "ownership guard still alive"
    );
    let current = std::fs::symlink_metadata(&path)?;
    ensure!(
        current.dev() == meta.dev() && current.ino() == meta.ino(),
        "ownership marker replaced"
    );
    std::fs::remove_file(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolver::{ResolvedLaunch, SessionKind, SessionPlan};
    use std::os::unix::fs::FileTypeExt;

    #[test]
    fn live_binding_local_guard_carries_v2_only_for_opted_in_extension() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let game = Game {
            id: "fixture".into(),
            name: "Fixture".into(),
            executable: "/bin/true".into(),
            args: vec![],
            cwd: Some(dir.path().into()),
            env: Default::default(),
            process_visibility: Default::default(),
        };
        let socket = dir.path().join("api.sock");
        let context = RuntimeContext::new(
            &crate::IntegrationConfig {
                api_socket: socket.clone(),
                management_socket: socket,
                local_game_lock: dir.path().join("game.lock"),
            },
            serde_json::from_value(json!({"id": "fixture", "name": "Fixture"})).unwrap(),
            &game,
        )
        .unwrap();
        let feed = mss_capture::MetricsFeed::bind_local(dir.path()).unwrap();
        assert!(
            feed.socket()
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_socket()
        );
        assert_eq!(
            feed.socket()
                .symlink_metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            feed.socket()
                .parent()
                .unwrap()
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );

        let mut hello: mygs_extension::protocol::Hello = serde_json::from_value(json!({
            "protocol": 2, "version": "1.0.0", "roles": ["emulator"]
        }))
        .unwrap();
        let extension = |hello: &mygs_extension::protocol::Hello| SessionPlan {
            kind: SessionKind::Extension,
            native_frames: true,
            live: hello.has(mygs_extension::protocol::LIVE),
            ..SessionPlan::local()
        };
        let older_extension = extension(&hello);
        assert!(mygs_extension::protocol::FEATURES.contains(&mygs_extension::protocol::LIVE));
        hello.features.push(mygs_extension::protocol::LIVE.into());
        let mut live_extension = extension(&hello);
        live_extension.local_session_socket = Some(feed.socket().into());

        for (session, local, has_socket) in [
            (SessionPlan::local(), true, false),
            (older_extension, true, false),
            (live_extension.clone(), false, false),
            (live_extension, true, true),
        ] {
            let wire = session.to_wire();
            let round_trip = SessionPlan::from_wire(&wire).unwrap();
            assert_eq!(round_trip, session);
            let launch = ResolvedLaunch {
                game: game.clone(),
                session: round_trip,
            };
            let file = GuardRequestFile::create_resolved(
                dir.path(),
                &context,
                &launch,
                GuardOptions {
                    local,
                    ..Default::default()
                },
            )
            .unwrap();
            let contents = std::fs::read(file.path()).unwrap();
            let wire: serde_json::Value = serde_json::from_slice(&contents).unwrap();
            assert_eq!(wire.get("local_session_socket").is_some(), has_socket);
            let request: GuardRequest = serde_json::from_slice(&contents).unwrap();
            let mut command = tokio::process::Command::new("/bin/true");
            super::super::guard::apply_game_environment(&mut command, &request);
            let env = command
                .as_std()
                .get_envs()
                .collect::<std::collections::BTreeMap<_, _>>();
            if has_socket {
                assert_eq!(
                    env.get(std::ffi::OsStr::new("MSS_SESSION_PROTOCOL")),
                    Some(&Some(std::ffi::OsStr::new("2")))
                );
                assert_eq!(
                    env.get(std::ffi::OsStr::new("MSS_SESSION_SOCKET")),
                    Some(&Some(feed.socket().as_os_str()))
                );
            } else {
                assert!(env.iter().all(|(key, value)| {
                    let key = key.as_encoded_bytes();
                    !key.starts_with(b"MSS_SESSION_") || value.is_none()
                }));
                // A name inherited from the host's own environment does not reach a local game.
                if local {
                    assert_eq!(
                        env.get(std::ffi::OsStr::new("MSS_SESSION_SOCKET")),
                        Some(&None)
                    );
                }
            }
        }
    }
}
