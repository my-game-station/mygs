//! In-process admission: the session-runtime state machine and lock-file rules
//! of the legacy owner (`/mygs/internal/session-runtime`), so one game owns the
//! host across old and new binaries.
//!
//! States: `starting` reserves the host (admission `flock`); optional
//! `preparing` heartbeats own a separate bounded pre-game phase, `prepared`
//! starts the original guard deadline, and `claim` hands out
//! the lifetime lock path once, `acquired` records that the guard holds it,
//! `ready` reports whether it was acquired, `spawned` (local only) and
//! `closed` releases. A reservation is reaped when its owner dies, when it is
//! not acquired within the deadline, or when the acquired lifetime lock is
//! released. An expired preparation is quarantined until its core is stopped
//! and its authenticated owner reports `closed`.
use crate::feature::TrustedClient;
use crate::launch_resolver::{
    RuntimeFuture, RuntimeRequest, SessionRuntimeOwner, host_steam_guard_alive,
    host_steam_ownership_blocked, process_start, valid_game_id,
};
use serde_json::{Value, json};
use std::{
    fs::File,
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

/// Directory under `$XDG_RUNTIME_DIR` shared with the legacy daemon.
pub const LOCK_DIR: &str = "kytyps5";
pub const LIFETIME_LOCK: &str = "emulator.lock";
pub const ADMISSION_LOCK: &str = "emulator.lock.launch";
pub const RESERVATION_DEADLINE: Duration = Duration::from_secs(30);
/// Cloud preparation has its own cancellable budget. Guard acquisition retains its original budget.
pub const PREPARATION_DEADLINE: Duration = Duration::from_secs(180);
pub const PREPARATION_HEARTBEAT: Duration = Duration::from_secs(15);
pub const REAP_INTERVAL: Duration = Duration::from_millis(250);
/// Legacy: refuse admission while a user-owned `kyty_emulator*` process runs
/// (games started outside any MyGS host). Keep for one release after cutover.
pub const LEGACY_EMULATOR_PREFIX: &str = "kyty_emulator";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdmissionCode {
    HostBusy,
    RuntimeMismatch,
    InvalidRuntimeTransition,
    HostOwnershipBlocked,
    InvalidRuntime,
    InvalidLocalOwner,
}
impl AdmissionCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HostBusy => "host-busy",
            Self::RuntimeMismatch => "runtime-mismatch",
            Self::InvalidRuntimeTransition => "invalid-runtime-transition",
            Self::HostOwnershipBlocked => "host-ownership-blocked",
            Self::InvalidRuntime => "invalid-runtime",
            Self::InvalidLocalOwner => "invalid-local-owner",
        }
    }
    /// HTTP-like status the daemon used for this code.
    pub fn status(self) -> u16 {
        match self {
            Self::InvalidRuntime => 400,
            Self::InvalidLocalOwner => 403,
            _ => 409,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct AdmissionError {
    pub code: AdmissionCode,
    pub reason: &'static str,
}
impl std::fmt::Display for AdmissionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code.as_str())
    }
}
impl std::error::Error for AdmissionError {}
fn refuse(code: AdmissionCode, reason: &'static str) -> AdmissionError {
    AdmissionError { code, reason }
}

/// The configured local owner: local launches come from this client id and
/// this owner process; every other client id is a remote launch.
#[derive(Clone, Debug)]
pub struct LocalOwner {
    pub id: String,
    pub pid: u32,
}

#[derive(Clone, Debug)]
pub struct AdmissionConfig {
    /// `$XDG_RUNTIME_DIR/kytyps5`
    pub lock_dir: PathBuf,
    pub local_owner: Option<LocalOwner>,
    pub reservation_deadline: Duration,
    pub preparation_deadline: Duration,
    pub preparation_heartbeat: Duration,
    pub legacy_process_prefix: String,
}
impl AdmissionConfig {
    pub fn new(xdg_runtime_dir: &Path) -> Self {
        Self {
            lock_dir: xdg_runtime_dir.join(LOCK_DIR),
            local_owner: None,
            reservation_deadline: RESERVATION_DEADLINE,
            preparation_deadline: PREPARATION_DEADLINE,
            preparation_heartbeat: PREPARATION_HEARTBEAT,
            legacy_process_prefix: LEGACY_EMULATOR_PREFIX.into(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Phase {
    Reserved,
    Preparing,
    PreparationExpired,
    Prepared,
    Claimed,
    Acquired,
    Spawned,
}

struct Reservation {
    request: RuntimeRequest,
    local: bool,
    phase: Phase,
    started: Instant,
    preparation_started: Option<Instant>,
    preparation_seen: Option<Instant>,
    /// Released at `acquired`: the lifetime lock then guards the game.
    admission_lock: Option<mygs_library::exclusive_lock::ExclusiveLock>,
    /// The owner is tearing the game down after a Close: libraries show it as not running,
    /// while the reservation still holds the host.
    closing: bool,
}
impl Reservation {
    fn matches(&self, request: &RuntimeRequest) -> bool {
        let r = &self.request;
        bool::from(
            r.reservation_token
                .as_bytes()
                .ct_eq(request.reservation_token.as_bytes()),
        ) && r.session_id == request.session_id
            && r.game == request.game
            && r.client_id == request.client_id
            && r.runtime_directory.as_os_str() == request.runtime_directory.as_os_str()
            && r.owner_pid == request.owner_pid
            && r.owner_start == request.owner_start
    }
}

pub struct Admission {
    config: AdmissionConfig,
    active: Option<Reservation>,
    launches: Arc<crate::operations::cloud::Launches>,
}

impl Admission {
    /// Creates the lock directory (0700) when missing and refuses an unsafe one.
    pub fn new(config: AdmissionConfig) -> anyhow::Result<Self> {
        match std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&config.lock_dir)
        {
            Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err(error.into());
            }
            _ => {}
        }
        check_dir(&config.lock_dir)?;
        Ok(Self {
            config,
            active: None,
            launches: Arc::default(),
        })
    }
    pub fn lifetime_lock(&self) -> PathBuf {
        self.config.lock_dir.join(LIFETIME_LOCK)
    }
    pub fn admission_lock(&self) -> PathBuf {
        self.config.lock_dir.join(ADMISSION_LOCK)
    }
    /// Background Cloud work on this host, and the launches it gives way to.
    pub(crate) fn launches(&self) -> Arc<crate::operations::cloud::Launches> {
        self.launches.clone()
    }
    /// True while a reservation owns the host.
    pub fn busy(&self) -> bool {
        self.active.is_some()
    }
    /// An authenticated owner is preparing saves; no game or media stack has started.
    pub fn preparing(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|r| r.phase == Phase::Preparing)
    }
    pub fn preparation_blocked(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|r| r.phase == Phase::PreparationExpired)
    }
    /// Explicit owner recovery after the source service acknowledges that its
    /// operation and owned children drained. A dead caller alone is insufficient.
    /// A local reservation's owner is the daemon itself, so the daemon says whether its
    /// local launcher still runs.
    pub fn recover_dead_preparation(
        &mut self,
        source_quiescent: bool,
        local_launcher_running: bool,
    ) -> Result<bool, AdmissionError> {
        let Some(reservation) = self.active.as_ref() else {
            return Ok(false);
        };
        if !matches!(
            reservation.phase,
            Phase::Preparing | Phase::PreparationExpired
        ) || !source_quiescent
            || reservation.admission_lock.is_none()
            || if reservation.local {
                local_launcher_running
            } else {
                process_start(reservation.request.owner_pid).ok().as_deref()
                    == Some(reservation.request.owner_start.as_str())
            }
            || host_steam_ownership_blocked(&self.lifetime_lock())
        {
            return Err(refuse(
                AdmissionCode::HostBusy,
                "Preparation ownership is not drained",
            ));
        }
        let lifetime = open_lock(&self.lifetime_lock())
            .map_err(|_| refuse(AdmissionCode::HostBusy, "Lifetime barrier is unavailable"))?;
        // This probe's own descriptor: unlocking it never touches the game's lease.
        if mygs_library::exclusive_lock::ExclusiveLock::try_new(lifetime).is_err() {
            return Err(refuse(
                AdmissionCode::HostBusy,
                "Preparation descendants still hold the host",
            ));
        }
        self.active = None;
        Ok(true)
    }
    /// The active reservation's session id and whether it is local.
    pub fn active(&self) -> Option<(&str, bool)> {
        self.active
            .as_ref()
            .map(|r| (r.request.session_id.as_str(), r.local))
    }
    /// The game the active reservation is for and whether it is local.
    pub fn active_game(&self) -> Option<(&str, bool)> {
        self.active
            .as_ref()
            .map(|r| (r.request.game.as_str(), r.local))
    }
    /// The active reservation's owner said it is closing the game (`closing`).
    pub fn closing(&self) -> bool {
        self.active.as_ref().is_some_and(|r| r.closing)
    }
    /// The session id and game of the active reservation once it is `acquired` or `spawned`.
    pub fn running(&self) -> Option<(&str, &str)> {
        self.active
            .as_ref()
            .filter(|r| matches!(r.phase, Phase::Acquired | Phase::Spawned))
            .map(|r| (r.request.session_id.as_str(), r.request.game.as_str()))
    }
    /// The running local game asked for local takeover at `acquired`.
    pub fn takeover(&self) -> bool {
        self.running().is_some() && self.active.as_ref().is_some_and(|r| r.request.takeover)
    }
    /// Authenticate a private worker request against the same acquired reservation.
    pub(crate) fn matches_running(&self, request: &RuntimeRequest, peer_pid: u32) -> bool {
        peer_pid == request.owner_pid
            && self.running() == Some((&request.session_id, &request.game))
            && self
                .active
                .as_ref()
                .is_some_and(|entry| entry.matches(request))
    }

    /// The active reservation's runtime directory.
    pub fn active_runtime_directory(&self) -> Option<&Path> {
        self.active
            .as_ref()
            .map(|r| r.request.runtime_directory.as_path())
    }
    /// The client id of the active reservation.
    pub fn active_client(&self) -> Option<&str> {
        self.active.as_ref().map(|r| r.request.client_id.as_str())
    }

    /// Move the client identity while keeping the running game and its lifetime lock.
    pub fn hand_over(
        &mut self,
        request: &RuntimeRequest,
        to_client: &str,
    ) -> Result<(), AdmissionError> {
        self.reap();
        let reservation = match &mut self.active {
            Some(r) if r.matches(request) => r,
            _ => {
                return Err(refuse(
                    AdmissionCode::RuntimeMismatch,
                    "no matching reservation",
                ));
            }
        };
        if reservation.local || reservation.phase < Phase::Acquired {
            return Err(refuse(
                AdmissionCode::InvalidRuntimeTransition,
                "hand-over requires an acquired stream reservation",
            ));
        }
        reservation.request.client_id = to_client.to_owned();
        Ok(())
    }

    /// Set or clear the local owner (the host learns its identity on the first local launch).
    pub fn set_local_owner(&mut self, owner: Option<LocalOwner>) {
        self.config.local_owner = owner;
    }

    /// Drop a reservation whose owner died (pid gone or birth time changed),
    /// whose deadline passed before `acquired`, or whose acquired lifetime lock
    /// was released. Returns true when one was released.
    pub fn reap(&mut self) -> bool {
        let Some(reservation) = &self.active else {
            return false;
        };
        // Daemon recovery path: a host Steam game that outlived its guard keeps
        // the host busy until the marker is cleared.
        if host_steam_ownership_blocked(&self.lifetime_lock()) || lock_held(&self.lifetime_lock()) {
            return false;
        }
        let owner = &reservation.request;
        let owner_gone =
            process_start(owner.owner_pid).ok().as_deref() != Some(owner.owner_start.as_str());
        if matches!(
            reservation.phase,
            Phase::Preparing | Phase::PreparationExpired
        ) {
            let expired = owner_gone
                || reservation
                    .preparation_started
                    .is_none_or(|started| started.elapsed() >= self.config.preparation_deadline)
                || reservation
                    .preparation_seen
                    .is_none_or(|seen| seen.elapsed() >= self.config.preparation_heartbeat);
            if expired {
                self.active.as_mut().unwrap().phase = Phase::PreparationExpired;
            }
            // A transfer may still be inside the native core. Only the owner, after stopping
            // that core, may clear this expired reservation. Never admit another game here.
            return false;
        }
        let stale = owner_gone
            || if reservation.phase >= Phase::Acquired {
                !lock_held(&self.lifetime_lock())
            } else {
                reservation.started.elapsed() >= self.config.reservation_deadline
            };
        if stale {
            self.active = None;
        }
        stale
    }

    /// One session-runtime transition. `resolved_runtime` is the cwd the owner
    /// resolved for `request.game`; only `starting` reads it.
    pub fn handle(
        &mut self,
        request: &RuntimeRequest,
        resolved_runtime: Option<&Path>,
    ) -> Result<Value, AdmissionError> {
        let legacy = request.state == "starting"
            && legacy_emulator_running(&self.config.legacy_process_prefix);
        self.handle_scanned(request, resolved_runtime, legacy)
    }

    /// The prefix `scan_legacy` needs; read it under the lock, scan after releasing it.
    pub fn legacy_prefix(&self) -> String {
        self.config.legacy_process_prefix.clone()
    }

    /// `handle` with the legacy emulator scan (a walk of /proc) done by the caller before it
    /// took the admission lock, so that lock is never held across a directory scan.
    pub fn handle_scanned(
        &mut self,
        request: &RuntimeRequest,
        resolved_runtime: Option<&Path>,
        legacy_running: bool,
    ) -> Result<Value, AdmissionError> {
        use AdmissionCode::*;
        self.reap();
        validate(request)?;
        if request.state == "starting" {
            return self.start(request, resolved_runtime, legacy_running);
        }
        if request.state == "closed" {
            let marker = host_steam_ownership_blocked(&self.lifetime_lock());
            return match &self.active {
                Some(r) if !r.matches(request) => {
                    Err(refuse(RuntimeMismatch, "closed by a different runtime"))
                }
                _ if marker => Err(refuse(
                    HostOwnershipBlocked,
                    "host Steam ownership marker present",
                )),
                _ if lock_held(&self.lifetime_lock()) => Err(refuse(
                    HostOwnershipBlocked,
                    "owned game lifetime is still held",
                )),
                _ => {
                    self.active = None;
                    Ok(json!({"ok":true}))
                }
            };
        }
        let lifetime = self.lifetime_lock();
        let marker_stale = request.state == "ready"
            && host_steam_ownership_blocked(&lifetime)
            && !host_steam_guard_alive(&lifetime);
        let reservation = match &mut self.active {
            Some(r) if r.matches(request) => r,
            _ => return Err(refuse(RuntimeMismatch, "no matching reservation")),
        };
        match (request.state.as_str(), reservation.phase) {
            // Close began, or failed and the game may still run: only what libraries show changes.
            ("closing" | "close-failed", _) => {
                reservation.closing = request.state == "closing";
                Ok(json!({"ok":true}))
            }
            ("preparing", Phase::Reserved) => {
                let now = Instant::now();
                reservation.phase = Phase::Preparing;
                reservation.preparation_started = Some(now);
                reservation.preparation_seen = Some(now);
                Ok(json!({"ok":true,"phase":"preparing"}))
            }
            ("preparing", Phase::Preparing) => {
                reservation.preparation_seen = Some(Instant::now());
                Ok(json!({"ok":true,"phase":"preparing"}))
            }
            ("prepared", Phase::Preparing) => {
                reservation.phase = Phase::Prepared;
                reservation.started = Instant::now();
                Ok(json!({"ok":true,"phase":"starting"}))
            }
            ("claim", Phase::Reserved | Phase::Prepared) => {
                reservation.phase = Phase::Claimed;
                Ok(json!({"ok":true,"local_game_lock":lifetime}))
            }
            ("acquired", Phase::Claimed) => {
                if !lock_held(&lifetime) {
                    return Err(refuse(
                        InvalidRuntimeTransition,
                        "lifetime lock is not held",
                    ));
                }
                reservation.phase = Phase::Acquired;
                reservation.admission_lock = None;
                // Local takeover is only for a game on this host's own screen.
                reservation.request.takeover = request.takeover && reservation.local;
                Ok(json!({"ok":true}))
            }
            ("ready", _) if marker_stale => Err(refuse(
                HostOwnershipBlocked,
                "host Steam ownership guard is gone",
            )),
            ("ready", phase) => Ok(json!({"ok":true,"acquired":phase >= Phase::Acquired})),
            ("spawned", Phase::Acquired) if reservation.local => {
                reservation.phase = Phase::Spawned;
                Ok(json!({"ok":true}))
            }
            _ => Err(refuse(InvalidRuntimeTransition, "transition not allowed")),
        }
    }

    /// Roll back just this starting reservation if its download checkpoint failed.
    pub(crate) fn abort_starting(&mut self, request: &RuntimeRequest) {
        if self.is_starting(request) {
            self.active = None;
        }
    }

    pub(crate) fn is_starting(&self, request: &RuntimeRequest) -> bool {
        self.active.as_ref().is_some_and(|reservation| {
            reservation.phase == Phase::Reserved && reservation.matches(request)
        })
    }

    pub(crate) fn matches_preparation(&self, request: &RuntimeRequest, legacy: bool) -> bool {
        let phase = if legacy {
            Phase::Reserved
        } else {
            Phase::Preparing
        };
        self.active.as_ref().is_some_and(|reservation| {
            !reservation.closing && reservation.phase == phase && reservation.matches(request)
        })
    }

    fn start(
        &mut self,
        request: &RuntimeRequest,
        resolved_runtime: Option<&Path>,
        legacy_running: bool,
    ) -> Result<Value, AdmissionError> {
        use AdmissionCode::*;
        if process_start(request.owner_pid).ok().as_deref() != Some(request.owner_start.as_str()) {
            return Err(refuse(InvalidRuntime, "owner process identity mismatch"));
        }
        let local = self
            .config
            .local_owner
            .as_ref()
            .is_some_and(|o| o.id == request.client_id);
        if local && self.config.local_owner.as_ref().map(|o| o.pid) != Some(request.owner_pid) {
            return Err(refuse(
                InvalidLocalOwner,
                "local launch from a process other than the local owner",
            ));
        }
        let Some(resolved) = resolved_runtime else {
            return Err(refuse(InvalidRuntime, "game has no resolved runtime"));
        };
        if resolved.as_os_str() != request.runtime_directory.as_os_str() {
            return Err(refuse(
                InvalidRuntime,
                "runtime directory differs from the resolved cwd",
            ));
        }
        if self.active.is_some() {
            return Err(refuse(HostBusy, "another runtime owns the host"));
        }
        if host_steam_ownership_blocked(&self.lifetime_lock()) {
            return Err(refuse(
                HostOwnershipBlocked,
                "host Steam ownership marker present",
            ));
        }
        if legacy_running {
            return Err(refuse(HostBusy, "legacy emulator process running"));
        }
        let admission = open_lock(&self.admission_lock())
            .map_err(|_| refuse(HostBusy, "admission lock unavailable"))?;
        let Ok(admission) = mygs_library::exclusive_lock::ExclusiveLock::try_new(admission) else {
            return Err(refuse(HostBusy, "admission lock held"));
        };
        // A game still holding the lifetime lock (e.g. from a rolled-back binary) owns the host.
        if lock_held(&self.lifetime_lock()) {
            return Err(refuse(HostBusy, "lifetime lock held"));
        }
        self.active = Some(Reservation {
            request: request.clone(),
            local,
            phase: Phase::Reserved,
            started: Instant::now(),
            preparation_started: None,
            preparation_seen: None,
            admission_lock: Some(admission),
            closing: false,
        });
        Ok(json!({"ok":true}))
    }
}

pub(crate) fn validate(request: &RuntimeRequest) -> Result<(), AdmissionError> {
    let known = matches!(
        request.state.as_str(),
        "starting"
            | "preparing"
            | "prepared"
            | "claim"
            | "acquired"
            | "ready"
            | "spawned"
            | "closing"
            | "close-failed"
            | "closed"
    );
    let valid = known
        && valid_game_id(&request.session_id)
        && valid_game_id(&request.game)
        && valid_game_id(&request.reservation_token)
        && crate::feature::TrustedClient {
            paired_at: None,
            last_seen: None,
            console: false,
            kind: None,
            method: None,
            approved_by: None,
            id: request.client_id.clone(),
            name: "owner".into(),
        }
        .validate()
        .is_ok()
        && request.runtime_directory.is_absolute()
        && request.owner_pid > 0
        && !request.owner_start.is_empty()
        && request.owner_start.bytes().all(|b| b.is_ascii_digit());
    if valid {
        Ok(())
    } else {
        Err(refuse(
            AdmissionCode::InvalidRuntime,
            "malformed runtime request",
        ))
    }
}

/// The lock directory must be a real directory owned by us, mode 0700.
fn check_dir(dir: &Path) -> anyhow::Result<()> {
    let meta = dir.symlink_metadata()?;
    anyhow::ensure!(
        meta.is_dir()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.permissions().mode() & 0o077 == 0,
        "unsafe admission lock directory"
    );
    Ok(())
}

fn open_lock(path: &Path) -> std::io::Result<File> {
    if let Some(dir) = path.parent() {
        check_dir(dir).map_err(std::io::Error::other)?;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.permissions().mode() & 0o077 != 0
    {
        return Err(std::io::Error::other("unsafe lock file"));
    }
    Ok(file)
}

/// Whether some process holds `path` exclusively. ponytail: probes with a
/// non-blocking flock on a fresh descriptor, so it proves "held", not "held by
/// the owner"; owner liveness is checked separately. A guard taking the lock
/// during a probe retries briefly (`lock_exclusive` in the launch guard), so the
/// probe cannot make it `host-busy`; afterwards the guard already holds the lock,
/// so the probe fails and a rival starter at worst sees one retryable
/// `host-busy`. Upgrade: match the holder pid in /proc/locks. An unsafe or
/// unopenable lock file, or any flock error, counts as held (fail closed).
pub(crate) fn lock_held(path: &Path) -> bool {
    let Ok(file) = open_lock(path) else {
        return true;
    };
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return true;
    }
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
    false
}

/// Legacy (one release): any process owned by this user whose name starts
/// with `prefix` (`kyty_emulator` by default) blocks admission.
pub fn legacy_emulator_running(prefix: &str) -> bool {
    let uid = unsafe { libc::geteuid() };
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
            && entry.metadata().is_ok_and(|m| m.uid() == uid)
            && std::fs::read_to_string(entry.path().join("comm"))
                .is_ok_and(|comm| comm.trim_end().starts_with(prefix))
    })
}

/// Reap every `REAP_INTERVAL` until the admission is dropped.
pub fn spawn_reaper(admission: &Arc<Mutex<Admission>>) -> tokio::task::JoinHandle<()> {
    let weak = Arc::downgrade(admission);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(REAP_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let Some(admission) = weak.upgrade() else {
                break;
            };
            // Nothing to reap while idle: skip the blocking hand-off. A held or
            // poisoned lock falls through to the full reap.
            if matches!(admission.try_lock(), Ok(a) if !a.busy()) {
                continue;
            }
            // The reap probes /proc and flocks: keep that off the async workers.
            let _ = tokio::task::spawn_blocking(move || {
                admission.lock().unwrap_or_else(|e| e.into_inner()).reap()
            })
            .await;
        }
    })
}

pub type RuntimeResolver = dyn Fn(&TrustedClient, &str) -> Option<PathBuf> + Send + Sync;

/// `SessionRuntimeOwner` backed by `Admission`; errors read like the daemon
/// path (`host-busy`, else "owner launch operation rejected (<status>)") and
/// downcast to `AdmissionError` for the code.
pub struct InProcessRuntimeOwner {
    pub admission: Arc<Mutex<Admission>>,
    /// Resolved cwd for a game as seen by this client.
    pub resolve: Box<RuntimeResolver>,
}
impl SessionRuntimeOwner for InProcessRuntimeOwner {
    fn session_runtime<'a>(
        &'a self,
        client: &'a TrustedClient,
        request: &'a RuntimeRequest,
    ) -> RuntimeFuture<'a> {
        Box::pin(async move {
            let result = if client.id != request.client_id {
                Err(refuse(
                    AdmissionCode::InvalidRuntime,
                    "client does not match the request",
                ))
            } else {
                let resolved = if request.state == "starting" {
                    (self.resolve)(client, &request.game)
                } else {
                    None
                };
                if request.state == "starting" {
                    // A background Cloud retry gives the host up to a launch.
                    let launches = self
                        .admission
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .launches();
                    launches.yield_to_launch().await;
                }
                // Scan /proc before taking the admission lock (see host_daemon's lock notes).
                let legacy = request.state == "starting" && {
                    let prefix = self
                        .admission
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .legacy_prefix();
                    legacy_emulator_running(&prefix)
                };
                self.admission
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .handle_scanned(request, resolved.as_deref(), legacy)
            };
            match result {
                Ok(value) => Ok(value),
                Err(error) if error.code == AdmissionCode::HostBusy => Err(error.into()),
                Err(error) => {
                    let status = error.code.status();
                    Err(anyhow::Error::new(error)
                        .context(format!("owner launch operation rejected ({status})")))
                }
            }
        })
    }

    fn hand_over<'a>(
        &'a self,
        client: &'a TrustedClient,
        request: &'a RuntimeRequest,
        to: &'a TrustedClient,
    ) -> RuntimeFuture<'a> {
        Box::pin(async move {
            if client.id != request.client_id || to.validate().is_err() {
                return Err(
                    refuse(AdmissionCode::InvalidRuntime, "invalid hand-over client").into(),
                );
            }
            self.admission
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .hand_over(request, &to.id)?;
            Ok(json!({"ok":true}))
        })
    }
}
