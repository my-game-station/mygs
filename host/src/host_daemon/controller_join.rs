//! `controllers.join`, `controllers.status`, `controllers.leave`: this device's controllers
//! join a game streamed from another host, through one daemon-owned `myclient controllers`
//! child, so closing the window loses nothing. The child gets the host address, its
//! certificate, this device's key and the game over stdin (`Bootstrap`), never argv, and reports on
//! stdout one `Progress` line per change. Teardown is by the child we still own (unreaped,
//! so its pid is ours): SIGTERM asks it to leave, SIGKILL after the grace.
use crate::client_keys::{self, DeviceKey};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Read;
use std::path::Path;
use std::process::Child;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::sync::{oneshot, watch};

const LINE_LIMIT: u64 = 4096;
/// Child stderr lines logged per child; the rest are counted.
const STDERR_LINES: usize = 200;

/// What `myclient controllers` reads from stdin.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bootstrap {
    pub endpoint: String,
    /// The member's certificate (DER, hex).
    pub certificate: String,
    pub identity: DeviceKey,
    pub session_id: String,
}
impl Bootstrap {
    pub fn read(reader: impl Read) -> Result<Self> {
        let bootstrap: Self = client_keys::read(reader)?;
        bootstrap
            .endpoint
            .parse::<std::net::SocketAddr>()
            .context("invalid host address")?;
        ensure!(valid_session(&bootstrap.session_id), "invalid game session");
        Ok(bootstrap)
    }
}

/// The child's state, one stdout line each: `{"mygs_controllers":1,"state":"joined"}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildState {
    Joined,
    /// With a stable `reason`; the child exits next.
    Failed,
    Left,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub mygs_controllers: u8,
    pub state: ChildState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}
impl Progress {
    pub fn new(state: ChildState, reason: Option<&str>) -> Self {
        Self {
            mygs_controllers: 1,
            state,
            reason: reason.map(str::to_owned),
        }
    }
    pub fn line(&self) -> String {
        serde_json::to_string(self).expect("progress serializes")
    }
}
/// Stable reason codes: lowercase words, so the app picks its words from them.
fn valid_reason(reason: &str) -> bool {
    (1..=32).contains(&reason.len()) && reason.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}
pub(crate) fn valid_session(id: &str) -> bool {
    (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Idle,
    Joining,
    Joined,
    Leaving,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Status {
    pub state: Phase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Why the last join ended without a Leave.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}
impl Status {
    fn idle(failure: Option<String>) -> Self {
        Self {
            state: Phase::Idle,
            host: None,
            session_id: None,
            failure,
        }
    }
    pub fn json(&self) -> Value {
        let mut value = serde_json::to_value(self).expect("status serializes");
        value["ok"] = json!(true);
        value
    }
}

pub struct Timing {
    /// From spawn to the child's `joined`.
    pub startup: Duration,
    /// From SIGTERM to SIGKILL.
    pub leave_grace: Duration,
    pub poll: Duration,
}
impl Default for Timing {
    fn default() -> Self {
        Self {
            startup: Duration::from_secs(20),
            leave_grace: Duration::from_secs(4),
            poll: Duration::from_millis(50),
        }
    }
}

pub struct JoinRequest {
    pub host: String,
    /// The game instance id: the roster's `instance` (`GET /mygs/v1/controller-session`).
    pub session_id: String,
    pub endpoint: String,
}
impl JoinRequest {
    pub fn from_json(request: &serde_json::Map<String, Value>) -> Result<Self> {
        let text = |key: &str| {
            request
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control))
                .map(str::to_owned)
                .with_context(|| format!("invalid {key}"))
        };
        let joined = Self {
            host: text("host")?,
            session_id: text("session_id")?,
            endpoint: text("endpoint")?,
        };
        ensure!(joined.host.len() <= 128, "invalid host");
        ensure!(valid_session(&joined.session_id), "invalid session_id");
        joined
            .endpoint
            .parse::<std::net::SocketAddr>()
            .context("invalid endpoint")?;
        Ok(joined)
    }
}

type Spawn = Box<dyn Fn() -> std::io::Result<Child> + Send + Sync>;
struct Inner {
    generation: u64,
    status: Status,
    stop: Option<oneshot::Sender<()>>,
}
/// The one controllers-only child.
pub struct ControllerJoin {
    spawn: Spawn,
    timing: Timing,
    inner: Mutex<Inner>,
    changed: watch::Sender<u64>,
}
impl ControllerJoin {
    /// `spawn` starts the child with stdin, stdout and stderr piped.
    pub fn new(spawn: Spawn, timing: Timing) -> Arc<Self> {
        Arc::new(Self {
            spawn,
            timing,
            inner: Mutex::new(Inner {
                generation: 0,
                status: Status::idle(None),
                stop: None,
            }),
            changed: watch::channel(0).0,
        })
    }
    /// `myclient controllers` beside the running `myhost`, its parent-death signal set.
    pub fn installed(backend: &Path) -> Arc<Self> {
        let client = backend.with_file_name(mygs_library::programs::CLIENT);
        Self::new(
            Box::new(move || {
                use std::os::unix::process::CommandExt;
                let mut command = std::process::Command::new(&client);
                command
                    .arg("controllers")
                    .current_dir("/")
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped());
                unsafe {
                    command.pre_exec(|| {
                        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                        Ok(())
                    });
                }
                mygs_library::spawner::spawn(command)
            }),
            Timing::default(),
        )
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn status(&self) -> Status {
        self.lock().status.clone()
    }
    /// Idempotent for the same host and game; another one is refused while one is held.
    /// `bootstrap` from [`bootstrap`]: `None` when the member or this device's key is unknown.
    pub fn join(self: &Arc<Self>, request: JoinRequest, bootstrap: Option<Bootstrap>) -> Value {
        {
            let inner = self.lock();
            if inner.status.state != Phase::Idle {
                let same = inner.status.host.as_deref() == Some(&request.host)
                    && inner.status.session_id.as_deref() == Some(&request.session_id)
                    && inner.status.state != Phase::Leaving;
                return if same {
                    inner.status.json()
                } else {
                    json!({"ok":false,"error":"busy"})
                };
            }
        }
        let Some(bootstrap) = bootstrap else {
            return json!({"ok":false,"error":"profile"});
        };
        let mut inner = self.lock();
        if inner.status.state != Phase::Idle {
            return json!({"ok":false,"error":"busy"});
        }
        let mut child = match (self.spawn)() {
            Ok(child) => child,
            Err(error) => {
                mygs_library::log::line("controllers", &format!("join: cannot start: {error}"));
                inner.status = Status::idle(Some("spawn_failed".into()));
                self.notify(&inner);
                return json!({"ok":false,"error":"spawn_failed"});
            }
        };
        // Far below the pipe buffer, so this never blocks; EOF ends the bootstrap.
        let written = child.stdin.take().map(|mut stdin| {
            use std::io::Write;
            stdin.write_all(&serde_json::to_vec(&bootstrap).expect("bootstrap serializes"))
        });
        let (stop, stopped) = oneshot::channel();
        inner.generation += 1;
        inner.status = Status {
            state: Phase::Joining,
            host: Some(request.host),
            session_id: Some(request.session_id),
            failure: None,
        };
        inner.stop = Some(stop);
        self.notify(&inner);
        let generation = inner.generation;
        drop(inner);
        if !matches!(written, Some(Ok(()))) {
            mygs_library::log::line("controllers", "join: child closed its bootstrap");
        }
        tokio::spawn(self.clone().supervise(generation, child, stopped));
        self.status().json()
    }
    /// Asks the child to leave and waits for it to be gone. Idempotent.
    pub async fn leave(&self) -> Value {
        let mut changed = self.changed.subscribe();
        {
            let mut inner = self.lock();
            if matches!(inner.status.state, Phase::Joining | Phase::Joined) {
                inner.status.state = Phase::Leaving;
                if let Some(stop) = inner.stop.take() {
                    let _ = stop.send(());
                }
                self.notify(&inner);
            }
        }
        let wait = self.timing.leave_grace + self.timing.startup.min(Duration::from_secs(1));
        let _ = tokio::time::timeout(wait, async {
            while self.status().state != Phase::Idle {
                if changed.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;
        self.status().json()
    }
    fn notify(&self, inner: &Inner) {
        self.changed.send_replace(inner.generation);
    }
    fn update(&self, generation: u64, change: impl FnOnce(&mut Status)) {
        let mut inner = self.lock();
        // A late line or exit of an older child never touches a newer join.
        if inner.generation == generation {
            change(&mut inner.status);
            self.notify(&inner);
        }
    }
    async fn supervise(
        self: Arc<Self>,
        generation: u64,
        mut child: Child,
        stopped: oneshot::Receiver<()>,
    ) {
        if let Some(stderr) = child
            .stderr
            .take()
            .and_then(|e| tokio::process::ChildStderr::from_std(e).ok())
        {
            tokio::spawn(drain_stderr(stderr));
        }
        // Read in a task of its own: a line is never cut by the other branches.
        let (line_tx, mut lines) = tokio::sync::mpsc::channel(8);
        if let Some(stdout) = child
            .stdout
            .take()
            .and_then(|o| tokio::process::ChildStdout::from_std(o).ok())
        {
            tokio::spawn(read_lines(stdout, line_tx));
        }
        let mut stdout_open = true;
        let startup = tokio::time::Instant::now() + self.timing.startup;
        let mut stopped = Some(stopped);
        let (mut joined, mut left, mut reason) = (false, false, None::<String>);
        let mut kill_at = None;
        let mut poll = tokio::time::interval(self.timing.poll);
        let pid = child.id() as i32;
        let status = loop {
            tokio::select! {
                line = lines.recv(), if stdout_open => match line {
                    Some(line) => match serde_json::from_str::<Progress>(&line) {
                        Ok(p) if p.state == ChildState::Joined => {
                            joined = true;
                            self.update(generation, |s| if s.state == Phase::Joining { s.state = Phase::Joined });
                        }
                        Ok(p) if p.state == ChildState::Left => left = true,
                        Ok(p) => reason = p.reason.filter(|r| valid_reason(r)).or(Some("failed".into())),
                        Err(_) => {}
                    },
                    None => stdout_open = false,
                },
                _ = async { stopped.as_mut().expect("guarded").await }, if stopped.is_some() => {
                    stopped = None;
                    // Ours and unreaped: the pid cannot name another process.
                    unsafe { libc::kill(pid, libc::SIGTERM) };
                    kill_at = Some(tokio::time::Instant::now() + self.timing.leave_grace);
                }
                _ = poll.tick() => {
                    match child.try_wait() {
                        Ok(Some(status)) => break Some(status),
                        Ok(None) => {}
                        Err(_) => break None,
                    }
                    let now = tokio::time::Instant::now();
                    if !joined && kill_at.is_none() && now >= startup {
                        reason = Some("timeout".into());
                        unsafe { libc::kill(pid, libc::SIGTERM) };
                        kill_at = Some(now + self.timing.leave_grace);
                    }
                    if kill_at.is_some_and(|at| now >= at) {
                        let _ = child.kill();
                    }
                }
            }
        };
        // The exit can be seen before the reader forwards the child's last lines (a clean
        // `left` among them): read what it wrote before deciding how it ended.
        if stdout_open {
            let _ = tokio::time::timeout(Duration::from_millis(250), async {
                while let Some(line) = lines.recv().await {
                    match serde_json::from_str::<Progress>(&line) {
                        Ok(p) if p.state == ChildState::Left => left = true,
                        Ok(p) if p.state != ChildState::Joined => {
                            reason = p
                                .reason
                                .filter(|r| valid_reason(r))
                                .or(Some("failed".into()))
                        }
                        _ => {}
                    }
                }
            })
            .await;
        }
        let asked = stopped.is_none() && reason.is_none();
        let failure = if left || asked {
            None
        } else {
            let code = status.and_then(|s| s.code());
            Some(reason.unwrap_or_else(|| {
                if code == Some(mss_transport::REVOKED_EXIT_CODE) {
                    "revoked".into()
                } else {
                    "exited".into()
                }
            }))
        };
        if let Some(failure) = &failure {
            mygs_library::log::line(
                "controllers",
                &format!("controllers left the game: {failure}"),
            );
        }
        let mut inner = self.lock();
        if inner.generation == generation {
            inner.status = Status::idle(failure);
            inner.stop = None;
            self.notify(&inner);
        }
    }
}

/// What the child needs for `request`: member `request.host` of the group stored under
/// `profile` (its certificate) and this device's key (`identity`). `None`, logged, otherwise.
pub fn bootstrap(
    profile: &Path,
    identity: Result<mss_transport::ServerIdentity>,
    request: &JoinRequest,
) -> Option<Bootstrap> {
    let built = (|| -> Result<Bootstrap> {
        let peer = crate::group::peer(profile, &request.host)?.context("not a member")?;
        Ok(Bootstrap {
            endpoint: request.endpoint.clone(),
            certificate: mss_transport::cursor::hex(&peer.certificate),
            identity: DeviceKey::of(&identity?),
            session_id: request.session_id.clone(),
        })
    })();
    built
        .map_err(|error| {
            mygs_library::log::line("controllers", &format!("join: member unknown: {error:#}"))
        })
        .ok()
}
async fn read_lines(stdout: tokio::process::ChildStdout, lines: tokio::sync::mpsc::Sender<String>) {
    let mut stdout = BufReader::new(stdout);
    loop {
        let mut line = Vec::new();
        match (&mut stdout)
            .take(LINE_LIMIT)
            .read_until(b'\n', &mut line)
            .await
        {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if lines
                    .send(String::from_utf8_lossy(&line).trim().to_owned())
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
    }
}
async fn drain_stderr(stderr: tokio::process::ChildStderr) {
    let mut lines = BufReader::new(stderr);
    let (mut kept, mut dropped) = (0usize, 0usize);
    loop {
        let mut line = Vec::new();
        match (&mut lines)
            .take(LINE_LIMIT)
            .read_until(b'\n', &mut line)
            .await
        {
            Ok(0) | Err(_) => break,
            Ok(_) if kept < STDERR_LINES => {
                kept += 1;
                let text = String::from_utf8_lossy(&line);
                mygs_library::log::line("controllers", text.trim_end());
            }
            Ok(_) => dropped += 1,
        }
    }
    if dropped > 0 {
        mygs_library::log::line("controllers", &format!("{dropped} more client lines"));
    }
}

#[cfg(test)]
#[path = "controller_join_tests.rs"]
mod tests;
