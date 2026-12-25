//! One adapter process: start it with a minimal environment and exchange framed calls.
use crate::frame;
use crate::manifest::Manifest;
use crate::protocol::Event;
use crate::protocol::{Hello, hello_params};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::os::unix::process::CommandExt as _;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncWriteExt as _;
use tokio::process::Command;
use tokio::sync::{broadcast, mpsc, oneshot};

/// `manifest` is the installed version's manifest; `hello` is checked against it.
#[derive(Debug, Clone)]
pub struct AdapterSpec {
    pub program: PathBuf,
    pub data_dir: PathBuf,
    pub manifest: Manifest,
}

/// The adapter answered with an error; the process itself is fine.
#[derive(Debug, Clone)]
pub struct AdapterError {
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for AdapterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for AdapterError {}

static HOME: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();

/// The HOME adapters and builds get: the host's resolved home (`mygs_library::home` sets it
/// once), else the environment's. A pinned test's adapters never see the owner's home.
pub fn set_home(home: Option<std::path::PathBuf>) {
    let _ = HOME.set(home);
}

pub(crate) fn home() -> Option<String> {
    match HOME.get() {
        Some(home) => home.as_ref().and_then(|h| h.to_str()).map(str::to_owned),
        None => std::env::var("HOME").ok(),
    }
}

/// No MyGS credentials, sockets or session variables reach an adapter.
pub fn minimal_env() -> impl Iterator<Item = (String, String)> {
    ["PATH", "HOME", "LANG"].into_iter().filter_map(|k| {
        let value = if k == "HOME" {
            home()
        } else {
            std::env::var(k).ok()
        };
        value.map(|v| (k.to_string(), v))
    })
}

/// Kill the whole process group `pid` leads, ignoring the case where it is
/// already gone.
fn kill_group(pid: i32) {
    // Safety: killpg only signals a process group by pid; it touches no memory.
    unsafe {
        libc::killpg(pid, libc::SIGKILL);
    }
}

/// Requests from the adapter to the host (`secret.get`, `secret.set`). `ext` is the calling
/// extension's id, so the host scopes what it answers. Runs on a blocking thread.
pub trait HostCalls: Send + Sync {
    /// The result, or `(code, message)` sent back to the adapter as its error.
    fn call(&self, ext: &str, method: &str, params: Value) -> Result<Value, (String, String)>;
}

/// A host that answers no adapter-to-host call.
pub struct NoHostCalls;

impl HostCalls for NoHostCalls {
    fn call(&self, _ext: &str, method: &str, _params: Value) -> Result<Value, (String, String)> {
        Err((
            "unsupported".into(),
            format!("The host does not answer {method}."),
        ))
    }
}

/// At most this many calls wait for a reply per adapter.
pub const MAX_IN_FLIGHT: usize = 32;

/// Frames waiting for the adapter's input: the host's calls and its replies to the adapter's
/// calls. More means the adapter stopped reading, and it is treated as dead.
const FRAME_QUEUE: usize = 4 * MAX_IN_FLIGHT;

/// The call found `MAX_IN_FLIGHT` calls waiting.
#[derive(Debug)]
pub struct Busy;

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the extension is busy")
    }
}

impl std::error::Error for Busy {}

/// The call's timeout passed; the adapter keeps running.
#[derive(Debug)]
pub struct TimedOut;

impl std::fmt::Display for TimedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("adapter timed out")
    }
}

impl std::error::Error for TimedOut {}

const MAX_WARNINGS: usize = 64;

/// State the call, reader and writer share.
#[derive(Default)]
struct Shared {
    /// Calls waiting for a reply, by request id. Cleared (failing them) once the stream breaks.
    pending: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    /// Set under the `pending` lock, so no call registers after the clear.
    dead: AtomicBool,
    warnings: Mutex<Vec<String>>,
    /// Event method names already warned about, so each is reported once.
    bad_events: Mutex<HashSet<String>>,
    /// Set by the waiter once the process is reaped, so its pid is never signalled again.
    exited: AtomicBool,
    /// Adapter-to-host calls being answered now.
    host_calls: AtomicUsize,
}

impl Shared {
    fn lock_pending(&self) -> std::sync::MutexGuard<'_, HashMap<u64, oneshot::Sender<Value>>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn die(&self) {
        let mut pending = self.lock_pending();
        self.dead.store(true, Ordering::SeqCst);
        pending.clear();
    }

    fn warn(&self, line: String) {
        let mut w = self.warnings.lock().unwrap_or_else(|e| e.into_inner());
        if w.len() < MAX_WARNINGS && !w.contains(&line) {
            w.push(line);
        }
    }

    /// Answers one adapter-to-host request on a blocking thread and writes the reply as a frame.
    /// At most `MAX_IN_FLIGHT` are answered at once; more are refused as busy.
    fn host_call(
        self: &Arc<Self>,
        msg: Value,
        ext: Arc<str>,
        calls: Arc<dyn HostCalls>,
        frames: mpsc::Sender<Vec<u8>>,
    ) {
        let id = msg["id"].clone();
        let s = self.clone();
        let reply = move |result: Result<Value, (String, String)>| {
            let reply = match result {
                Ok(result) => json!({"id": id, "result": result}),
                Err((code, message)) => {
                    json!({"id": id, "error": {"code": code, "message": message}})
                }
            };
            let mut f = Vec::new();
            // A full queue: the adapter keeps calling but stopped reading its input.
            if frame::write_blocking(&mut f, &reply).is_ok() && frames.try_send(f).is_err() {
                s.die();
            }
        };
        if self.host_calls.fetch_add(1, Ordering::SeqCst) >= MAX_IN_FLIGHT {
            self.host_calls.fetch_sub(1, Ordering::SeqCst);
            return reply(Err(("busy".into(), "Too many host calls at once.".into())));
        }
        let s = self.clone();
        tokio::task::spawn_blocking(move || {
            let method = msg["method"].as_str().unwrap_or("").to_owned();
            let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
            let result = calls.call(&ext, &method, params);
            s.host_calls.fetch_sub(1, Ordering::SeqCst);
            reply(result);
        });
    }

    fn event(&self, msg: &Value, events: &broadcast::Sender<Event>) {
        match Event::from_message(msg) {
            // An error only means nobody subscribes right now.
            Some(e) => drop(events.send(e)),
            None => {
                let method: String = msg["method"]
                    .as_str()
                    .unwrap_or("")
                    .chars()
                    .take(64)
                    .collect();
                let mut seen = self.bad_events.lock().unwrap_or_else(|e| e.into_inner());
                if seen.len() < MAX_WARNINGS && seen.insert(method.clone()) {
                    self.warn(format!("dropped event {method:?}"));
                }
            }
        }
    }
}

/// Removes its call's pending entry when the call ends or its future is dropped.
struct Pending<'a>(&'a Shared, u64);

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.0.lock_pending().remove(&self.1);
    }
}

pub struct Adapter {
    shared: Arc<Shared>,
    /// Whole frames for the writer task, which owns stdin.
    frames: mpsc::Sender<Vec<u8>>,
    reader: tokio::task::JoinHandle<()>,
    writer: tokio::task::JoinHandle<()>,
    next_id: AtomicU64,
    pid: i32,
}

impl Adapter {
    /// Starts the process and its reader. Events go to `events`; requests the adapter makes go
    /// to `host_calls` with the manifest's extension id.
    pub fn spawn(
        spec: &AdapterSpec,
        events: broadcast::Sender<Event>,
        host_calls: Arc<dyn HostCalls>,
    ) -> Result<Self> {
        let mut child = retry_etxtbsy(|| {
            Command::new(&spec.program)
                .current_dir(&spec.data_dir)
                .env_clear()
                .envs(minimal_env())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit()) // goes to the MyGS log
                .kill_on_drop(true)
                .process_group(0)
                .spawn()
        })
        .with_context(|| format!("cannot start adapter {}", spec.program.display()))?;
        let mut stdin = child.stdin.take().context("adapter stdin")?;
        let mut stdout = child.stdout.take().context("adapter stdout")?;
        let pid = child.id().context("adapter pid")? as i32;
        let shared = Arc::new(Shared::default());

        // The only writer of stdin: a frame is written whole even when its call was dropped.
        // Bounded, so an adapter that stops reading cannot grow the host's memory.
        let (frames, mut queue) = mpsc::channel::<Vec<u8>>(FRAME_QUEUE);

        // Reads even while no call waits, so an event is delivered the moment it arrives.
        let s = shared.clone();
        let replies = frames.clone();
        let ext: Arc<str> = spec.manifest.id.as_str().into();
        let reader = tokio::spawn(async move {
            while !s.dead.load(Ordering::SeqCst)
                && let Ok(msg) = frame::read(&mut stdout).await
            {
                let request = msg.get("method").is_some();
                if request && msg.get("id").is_some() {
                    s.host_call(msg, ext.clone(), host_calls.clone(), replies.clone());
                } else if msg.get("id").is_some() {
                    let waiter = msg["id"]
                        .as_u64()
                        .and_then(|id| s.lock_pending().remove(&id));
                    match waiter {
                        Some(tx) => drop(tx.send(msg)),
                        None => s.warn("dropped a reply that no call waits for".into()),
                    }
                } else if request {
                    s.event(&msg, &events);
                }
            }
            s.die();
        });

        let s = shared.clone();
        let writer = tokio::spawn(async move {
            while let Some(f) = queue.recv().await {
                if stdin.write_all(&f).await.is_err() || stdin.flush().await.is_err() {
                    s.die();
                    break;
                }
            }
        });

        // Reaps the process as soon as it exits, so a killed adapter leaves no zombie.
        let s = shared.clone();
        tokio::spawn(async move {
            let _ = child.wait().await;
            s.exited.store(true, Ordering::SeqCst);
        });

        Ok(Self {
            shared,
            frames,
            reader,
            writer,
            next_id: AtomicU64::new(1),
            pid,
        })
    }

    /// One request. Cancel-safe: dropping the future (or its timeout) removes only this call's
    /// pending entry; a late reply is dropped. Other calls continue.
    pub async fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.shared.lock_pending();
            if self.shared.dead.load(Ordering::SeqCst) {
                bail!("adapter closed the connection");
            }
            if pending.len() >= MAX_IN_FLIGHT {
                return Err(anyhow::Error::from(Busy).context(format!("adapter busy on {method}")));
            }
            pending.insert(id, tx);
        }
        let _pending = Pending(&self.shared, id);
        let mut f = Vec::new();
        frame::write_blocking(
            &mut f,
            &json!({"id": id, "method": method, "params": params}),
        )?;
        if self.frames.try_send(f).is_err() {
            // Full: the adapter stopped reading its input; closed: it is gone.
            self.shared.die();
            bail!("adapter closed the connection");
        }
        let msg = match tokio::time::timeout(timeout, rx).await {
            Err(_) => {
                return Err(
                    anyhow::Error::from(TimedOut).context(format!("adapter timed out on {method}"))
                );
            }
            Ok(reply) => reply.ok().context("adapter closed the connection")?,
        };
        if let Some(e) = msg.get("error") {
            return Err(anyhow::Error::from(AdapterError {
                code: e["code"].as_str().unwrap_or("error").into(),
                message: e["message"].as_str().unwrap_or("adapter error").into(),
            }));
        }
        msg.get("result").cloned().context("reply without result")
    }

    /// The reader still runs (no EOF, no bad frame) and stdin still takes writes.
    pub fn alive(&self) -> bool {
        !self.shared.dead.load(Ordering::SeqCst)
    }

    /// Kills the process group and fails the pending calls now: the end of the stream can come
    /// late, or not at all while a process the adapter left behind keeps it open.
    pub fn kill(&self) {
        self.shared.die();
        // shortcut: the reap and this check can race by microseconds, so a reused pid could be signalled; upgrade to pidfd if that ever matters.
        if !self.shared.exited.load(Ordering::SeqCst) {
            kill_group(self.pid);
        }
    }

    /// Late replies and dropped events, one line each (at most 64 kept, deduplicated).
    pub fn take_warnings(&self) -> Vec<String> {
        std::mem::take(
            &mut *self
                .shared
                .warnings
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        )
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        self.reader.abort();
        self.writer.abort();
        // Grandchildren the adapter spawned are not signaled by kill_on_drop, which only
        // targets this child. Killing the group gets them too; the waiter then reaps it.
        self.kill();
    }
}

/// Kills the whole process group of the child it guards and reaps it on drop,
/// so no early-return path in `hello_blocking` can skip cleanup.
struct KillOnDrop(std::process::Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        kill_group(self.0.id() as i32);
        let _ = self.0.wait();
    }
}

/// Retry a spawn briefly while another thread's fork still holds a just-written executable
/// open, which makes exec fail with ETXTBSY.
fn retry_etxtbsy<T>(mut spawn: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let deadline = std::time::Instant::now() + Duration::from_millis(750);
    loop {
        match spawn() {
            Err(error)
                if error.raw_os_error() == Some(libc::ETXTBSY)
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            result => return result,
        }
    }
}

/// Start, say hello and stop, without an async runtime (used by the installer).
pub fn hello_blocking(spec: &AdapterSpec, timeout: Duration) -> Result<Hello> {
    let program = &spec.program;
    let mut child = retry_etxtbsy(|| {
        std::process::Command::new(program)
            .current_dir(&spec.data_dir)
            .env_clear()
            .envs(minimal_env())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .process_group(0)
            .spawn()
    })
    .with_context(|| format!("cannot start adapter {}", spec.program.display()))?;
    let mut stdin = child.stdin.take().context("adapter stdin")?;
    let mut stdout = child.stdout.take().context("adapter stdout")?;
    let child = KillOnDrop(child);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let reply = loop {
            match frame::read_blocking(&mut stdout) {
                // Events, and host calls the installer does not answer.
                Ok(m) if m.get("id").is_none() || m.get("method").is_some() => continue,
                other => break other,
            }
        };
        let _ = tx.send(reply);
    });
    let write_result = frame::write_blocking(
        &mut stdin,
        &json!({"id": 1, "method": "hello", "params": hello_params()}),
    );
    let reply = rx.recv_timeout(timeout);
    drop(child); // kills the group and reaps it, whichever path got here
    write_result?;
    let reply = reply.context("adapter did not answer hello")??;
    if reply.get("id").and_then(Value::as_u64) != Some(1) {
        bail!("hello reply has the wrong id: {reply}");
    }
    if let Some(e) = reply.get("error") {
        bail!("adapter refused hello: {e}");
    }
    let hello: Hello =
        serde_json::from_value(reply.get("result").cloned().context("hello failed")?)?;
    hello.validate(&spec.manifest)?; // the supervisor reports the warnings
    Ok(hello)
}
