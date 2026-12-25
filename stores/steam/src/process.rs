//! Supervised, bounded Steam helper RPC. Credentials only cross private stdin.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::{oneshot, watch},
};
const LIMIT: usize = 16 * 1024 * 1024;
#[derive(Debug)]
pub(crate) struct HelperFailure {
    pub raw: String,
    pub code: Option<String>,
    /// Seconds the helper or Steam asked to wait before signing in again.
    pub retry_after: Option<u64>,
    message: String,
}
impl HelperFailure {
    /// A failure with this helper code and no helper text (`contract::helper_failure_for_tests`).
    pub(crate) fn coded(code: &str) -> Self {
        Self {
            raw: String::new(),
            code: Some(code.into()),
            retry_after: None,
            message: "Steam could not complete this operation".into(),
        }
    }
}
#[cfg(test)]
impl HelperFailure {
    /// A failure with this helper code whose raw text holds a secret that must not leak.
    pub(crate) fn for_test(code: &str) -> Self {
        Self {
            raw: "failed token=private-token".into(),
            code: Some(code.into()),
            retry_after: None,
            message: "Steam could not complete this operation".into(),
        }
    }
}
/// The wait a failed helper call asked for, if it was cooling down.
pub(crate) fn retry_after(error: &anyhow::Error) -> Option<std::time::Duration> {
    error
        .downcast_ref::<HelperFailure>()
        .and_then(|failure| failure.retry_after)
        .map(std::time::Duration::from_secs)
}
/// The helper's error code, if the call failed in the helper.
pub(crate) fn error_code(error: &anyhow::Error) -> Option<&str> {
    error
        .downcast_ref::<HelperFailure>()
        .and_then(|failure| failure.code.as_deref())
}
/// Names a helper older than the host: it does not know an operation the host needs.
pub(crate) fn older_helper(error: anyhow::Error) -> anyhow::Error {
    if error
        .downcast_ref::<HelperFailure>()
        .is_some_and(|failure| failure.raw == "Unsupported Steam operation")
    {
        error.context(OLDER_HELPER)
    } else {
        error
    }
}
pub const OLDER_HELPER: &str =
    "Steam support is older than the host. Install the matching mygs-steam-helper";
impl std::fmt::Display for HelperFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for HelperFailure {}
struct Pending {
    reply: oneshot::Sender<Result<Value>>,
    progress: Option<watch::Sender<Value>>,
}
struct Connection {
    writer: tokio::sync::Mutex<ChildStdin>,
    child: tokio::sync::Mutex<Child>,
    pending: Mutex<BTreeMap<String, Pending>>,
    alive: AtomicBool,
}
#[derive(Clone)]
pub(crate) struct Helper {
    root: PathBuf,
    executable: PathBuf,
    connection: Arc<tokio::sync::Mutex<Option<Arc<Connection>>>>,
    sequence: Arc<AtomicU64>,
    closed: Arc<AtomicBool>,
}
pub(crate) enum Transfer {
    Complete(Value),
    Paused,
}
impl Helper {
    pub fn new(root: PathBuf, executable: PathBuf) -> Self {
        Self {
            root,
            executable,
            connection: Default::default(),
            sequence: Default::default(),
            closed: Default::default(),
        }
    }
    pub fn available(&self) -> bool {
        use std::os::unix::fs::PermissionsExt;
        self.executable.is_absolute()
            && self
                .executable
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    async fn connection(&self) -> Result<Arc<Connection>> {
        ensure!(
            !self.closed.load(Ordering::Acquire),
            "Steam support is shutting down"
        );
        let mut guard = self.connection.lock().await;
        ensure!(
            !self.closed.load(Ordering::Acquire),
            "Steam support is shutting down"
        );
        if let Some(c) = guard.as_ref().filter(|c| c.alive.load(Ordering::Acquire)) {
            return Ok(c.clone());
        }
        ensure!(
            self.executable.is_absolute() && self.executable.is_file(),
            "Steam support is unavailable. Reinstall MyGS"
        );
        let mut command = Command::new(&self.executable);
        command
            .env("MYGS_STEAM_ROOT", &self.root)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        command.process_group(0);
        #[cfg(target_os = "linux")]
        unsafe {
            command.pre_exec(|| {
                libc::umask(0o077);
                let limit = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                if libc::setrlimit(libc::RLIMIT_CORE, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        // PDEATHSIG follows the spawning thread: a blocking-pool thread from the store's
        // block() idles out after 10 s and would take the helper with it. Workers live on.
        let mut child = tokio::spawn(async move { command.spawn() })
            .await
            .context("Could not start packaged Steam support")?
            .context("Could not start packaged Steam support")?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                mygs_library::log::capture(
                    stderr,
                    "steam-helper",
                    "catalogue and downloads",
                    mygs_library::log::CaptureLimits::long_lived(),
                )
                .await;
            });
        }
        let input = child.stdin.take().context("Steam input unavailable")?;
        let output = child.stdout.take().context("Steam output unavailable")?;
        let c = Arc::new(Connection {
            writer: tokio::sync::Mutex::new(input),
            child: tokio::sync::Mutex::new(child),
            pending: Default::default(),
            alive: AtomicBool::new(true),
        });
        let reader = c.clone();
        tokio::spawn(async move {
            let mut stream = BufReader::new(output);
            let mut bytes = Vec::new();
            loop {
                bytes.clear();
                let result = async {
                    loop {
                        let buffer = stream.fill_buf().await?;
                        if buffer.is_empty() {
                            return Ok::<_, std::io::Error>(false);
                        }
                        let n = buffer
                            .iter()
                            .position(|b| *b == b'\n')
                            .map_or(buffer.len(), |n| n + 1);
                        if bytes.len() + n > LIMIT {
                            return Err(std::io::Error::other("oversize"));
                        }
                        bytes.extend_from_slice(&buffer[..n]);
                        stream.consume(n);
                        if bytes.last() == Some(&b'\n') {
                            return Ok(true);
                        }
                    }
                }
                .await;
                if !matches!(result, Ok(true)) {
                    break;
                }
                let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
                    break;
                };
                if value["event"] == "progress" {
                    if let Some(p) = value["request_id"].as_str().and_then(|id| {
                        reader
                            .pending
                            .lock()
                            .unwrap()
                            .get(id)
                            .and_then(|p| p.progress.clone())
                    }) {
                        p.send_replace(safe_progress(&value));
                    }
                    continue;
                }
                let Some(id) = value["id"].as_str() else {
                    break;
                };
                if let Some(p) = reader.pending.lock().unwrap().remove(id) {
                    let result = if value["ok"] == true {
                        Ok(value["result"].clone())
                    } else {
                        Err(anyhow::Error::new(HelperFailure {
                            raw: mygs_library::log::redact(
                                value["error"].as_str().unwrap_or("Unknown helper failure"),
                            )
                            .into_owned(),
                            code: value["error_code"]
                                .as_str()
                                .filter(|code| {
                                    code.len() <= 64
                                        && code
                                            .bytes()
                                            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                                })
                                .map(str::to_owned),
                            retry_after: value["retry_after"]
                                .as_u64()
                                .filter(|seconds| *seconds <= 3600),
                            message: safe_reply_error(&value),
                        }))
                    };
                    let _ = p.reply.send(result);
                }
            }
            reader.alive.store(false, Ordering::Release);
            for (_, pending) in std::mem::take(&mut *reader.pending.lock().unwrap()) {
                let _ = pending.reply.send(Err(anyhow::anyhow!(
                    "Steam support stopped. Retry the operation"
                )));
            }
            stop(&reader).await;
        });
        *guard = Some(c.clone());
        Ok(c)
    }
    async fn start(
        &self,
        operation: &str,
        payload: Value,
        progress: Option<watch::Sender<Value>>,
    ) -> Result<(Arc<Connection>, String, oneshot::Receiver<Result<Value>>)> {
        let id = self.sequence.fetch_add(1, Ordering::Relaxed).to_string();
        let mut bytes =
            serde_json::to_vec(&json!({"id":id,"operation":operation,"payload":payload}))?;
        ensure!(bytes.len() < 65536, "Steam request too large");
        bytes.push(b'\n');
        let c = self.connection().await?;
        let (tx, rx) = oneshot::channel();
        c.pending.lock().unwrap().insert(
            id.clone(),
            Pending {
                reply: tx,
                progress,
            },
        );
        let deadline = if cfg!(test) {
            Duration::from_millis(100)
        } else {
            Duration::from_secs(5)
        };
        let written = tokio::time::timeout(deadline, async {
            c.writer.lock().await.write_all(&bytes).await
        })
        .await;
        if !matches!(written, Ok(Ok(()))) {
            c.pending.lock().unwrap().remove(&id);
            stop(&c).await;
            bail!("Steam support disconnected or stopped accepting requests");
        }
        Ok((c, id, rx))
    }
    pub async fn call(&self, operation: &str, payload: Value) -> Result<Value> {
        let (c, id, rx) = self.start(operation, payload, None).await?;
        match tokio::time::timeout(Duration::from_secs(90), rx).await {
            Ok(Ok(result)) => result,
            _ => {
                c.pending.lock().unwrap().remove(&id);
                stop(&c).await;
                bail!("Steam operation timed out. Retry")
            }
        }
    }
    pub async fn transfer(
        &self,
        operation: &str,
        payload: Value,
        progress: watch::Sender<Value>,
        stopping: &mut watch::Receiver<bool>,
    ) -> Result<Transfer> {
        let (c, id, mut rx) = self.start(operation, payload, Some(progress)).await?;
        loop {
            tokio::select! {
             reply=&mut rx=>return Ok(Transfer::Complete(reply.context("Steam download disconnected")??)),
             changed=stopping.changed()=>{
              if changed.is_err()||*stopping.borrow(){
               let _=tokio::time::timeout(Duration::from_secs(5),self.call("cancel",json!({"request_id":id}))).await;
               match tokio::time::timeout(Duration::from_secs(15),&mut rx).await {
                 Ok(Ok(Ok(value)))=>return Ok(Transfer::Complete(value)),
                 Ok(_)=>{},
                 Err(_)=>{stop(&c).await;}
               }
               c.pending.lock().unwrap().remove(&id);return Ok(Transfer::Paused)
              }
             }
            }
        }
    }
    pub async fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        self.release().await;
    }
    /// Whether the helper process runs now.
    pub async fn running(&self) -> bool {
        self.connection
            .lock()
            .await
            .as_ref()
            .is_some_and(|c| c.alive.load(Ordering::Acquire))
    }
    /// Stops the helper process; unlike `shutdown`, a later call starts it again.
    pub async fn release(&self) {
        if let Some(c) = self.connection.lock().await.take() {
            stop(&c).await;
        }
    }
}
async fn stop(c: &Connection) {
    let mut child = c.child.lock().await;
    if let Some(pid) = child.id() {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGTERM);
        }
        if tokio::time::timeout(Duration::from_secs(2), child.wait())
            .await
            .is_err()
        {
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
            let _ = child.wait().await;
        }
    }
    c.alive.store(false, Ordering::Release);
}
fn safe_progress(value: &Value) -> Value {
    let message = value["message"]
        .as_str()
        .filter(|message| {
            matches!(
                *message,
                "Checking game ownership"
                    | "Fetching game metadata"
                    | "Fetching depot manifests"
                    | "Checking storage and existing files"
                    | "Verifying files"
                    | "Publishing installation"
                    | "Installed"
            )
        })
        .unwrap_or("Downloading game files");
    let mut progress = json!({
        "progress": value["progress"].as_f64().filter(|p| p.is_finite()).map(|p| p.clamp(0., 1.) * 100.),
        "message": message,
    });
    if let Some((downloaded, total)) = value["downloaded_bytes"]
        .as_u64()
        .zip(value["total_bytes"].as_u64())
        .filter(|(downloaded, total)| downloaded <= total && *total <= 9_007_199_254_740_991)
    {
        progress["downloaded_bytes"] = json!(downloaded);
        progress["total_bytes"] = json!(total);
        if let Some(rate) = value["bytes_per_second"]
            .as_f64()
            .filter(|rate| rate.is_finite() && *rate > 0.)
        {
            progress["bytes_per_second"] = json!(rate);
            if let Some(eta) = value["eta_seconds"]
                .as_f64()
                .filter(|eta| eta.is_finite() && *eta >= 0.)
            {
                progress["eta_seconds"] = json!(eta);
            }
        }
    }
    progress
}
fn safe_reply_error(value: &Value) -> String {
    let message = match value["error_code"].as_str() {
        Some("language_unavailable") => {
            "Choose a supported Steam language in Game options, then retry this download"
        }
        Some("credential_store_unavailable") => crate::credentials::UNAVAILABLE_MESSAGE,
        Some("steam_cleanup_required") => {
            "Steam cleanup needs review on the host before changing game files"
        }
        Some("signin_in_progress") => "Steam sign-in is already in progress. Wait for it to finish",
        Some("rate_limited") => "Steam requests are cooling down. Wait, then retry",
        Some("consent_required") => "Review the Steam account notice in Settings > Accounts",
        Some("state_busy") => {
            "This installation is in use. Close its game or finish the other Steam operation"
        }
        Some("session_expired" | "auth_rejected") => {
            "Steam rejected the saved session. Sign out in Accounts, then sign in again"
        }
        _ => safe_error(value["error"].as_str().unwrap_or("")),
    };
    if value["error_code"] == "rate_limited"
        && let Some(seconds) = value["retry_after"]
            .as_u64()
            .filter(|seconds| *seconds <= 3600)
    {
        return format!("Steam requests are cooling down. Retry in {seconds} seconds");
    }
    message.to_owned()
}
fn safe_error(message: &str) -> &'static str {
    let m = message.to_lowercase();
    if m.contains("guard") || m.contains("authcode") {
        "Steam Guard verification failed. Try a new code"
    } else if m.contains("credentials")
        || m.contains("password")
        || m.contains("logon")
        || m.contains("sign in")
    {
        "Steam sign-in failed. Check your account and try again"
    } else if m.contains("license") || m.contains("licence") || m.contains("access denied") {
        "Steam did not grant access to this game"
    } else if m.contains("close steam") {
        "Close Steam before updating, verifying or removing this installation"
    } else if m.contains("steam changed") || m.contains("manage this installation in steam") {
        "Steam changed this installation. Sync the library or manage it in Steam"
    } else if m.contains("unsupported") || m.contains("symlink") || m.contains("overlapping") {
        "This Steam game's installation layout is not supported yet"
    } else if m.contains("integrity") || m.contains("checksum") {
        "Steam file verification failed. Retry or verify the installation"
    } else if m.contains("space") || m.contains("disk full") {
        "Not enough storage for this Steam download"
    } else if m.contains("steam") && m.contains("running") {
        "Close the game or finish Steam's current installation operation, then retry"
    } else if m.contains("prerequisite") || m.contains("runtime") {
        "This game requires additional Steam components"
    } else if m.contains("cancel") {
        "Steam operation paused or cancelled"
    } else {
        "Steam could not complete this operation. Check the connection and selected installation, then retry"
    }
}

pub(crate) const ACCOUNT_FIX: &str = "Reconnect Steam in Accounts";
pub(crate) const SPACE_FIX: &str = "Free space or choose another location";
pub(crate) const PERMISSION_FIX: &str = "Check folder permissions";
pub(crate) const REPAIR_FIX: &str = "Repair the game";
/// Maps a helper failure to its job category. An integrity failure retries once
/// (the retry verifies the staged files); the same failure again asks for a repair.
pub(crate) fn job_error(
    error: &anyhow::Error,
    repeated_integrity: bool,
) -> mygs_downloads::JobError {
    use mygs_downloads::ErrorCategory as C;
    let failure = error.downcast_ref::<HelperFailure>();
    let code = failure.and_then(|f| f.code.as_deref()).unwrap_or("");
    let raw = failure.map_or_else(|| format!("{error:#}"), |f| f.raw.clone());
    let text = raw.to_ascii_lowercase();
    let (category, message) = match code {
        "request_failed" | "request_timeout" => (C::Temporary, "Network error".into()),
        "steam_reconnecting" => (C::Temporary, "Steam is reconnecting".into()),
        "rate_limited" => (C::Temporary, "Steam is limiting requests".into()),
        "integrity_failed" if repeated_integrity => (C::Integrity, REPAIR_FIX.into()),
        "integrity_failed" => (C::Temporary, "Files failed verification".into()),
        "authentication_failed" | "refresh_failed" | "session_expired" | "auth_rejected" => {
            (C::Account, ACCOUNT_FIX.into())
        }
        "cancelled" => (C::Cancelled, "Cancelled".into()),
        "ENOSPC" | "no_space" => (C::Storage, SPACE_FIX.into()),
        "EACCES" | "EROFS" => (C::Storage, PERMISSION_FIX.into()),
        "state_busy" => (C::Conflict, error.to_string()),
        _ if text.contains("enospc")
            || text.contains("no space left")
            || text.contains("insufficient free space") =>
        {
            (C::Storage, SPACE_FIX.into())
        }
        _ if text.contains("eacces")
            || text.contains("erofs")
            || text.contains("permission denied")
            || text.contains("read-only file system") =>
        {
            (C::Storage, PERMISSION_FIX.into())
        }
        _ if failure.is_none()
            && (text.contains("steam support stopped")
                || text.contains("disconnected")
                || text.contains("timed out")
                || text.contains("shutting down")) =>
        {
            (C::Temporary, "Steam support restarted".into())
        }
        _ => (C::Internal, error.to_string()),
    };
    mygs_downloads::JobError {
        // Steam's cooldown: the host waits it out instead of its short backoff.
        retry_after: failure
            .and_then(|f| f.retry_after)
            .and_then(|seconds| u32::try_from(seconds).ok()),
        category,
        code: None,
        message,
        cause: format!("error_code={code} {}", mygs_library::log::redact(&raw)),
        input: None,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use mygs_downloads::ErrorCategory as C;
    fn helper_error(code: Option<&str>, raw: &str) -> anyhow::Error {
        anyhow::Error::new(HelperFailure {
            raw: raw.into(),
            code: code.map(str::to_owned),
            retry_after: None,
            message: "Steam could not complete this operation".into(),
        })
    }
    #[test]
    fn helper_failures_map_to_job_categories() {
        let account = Some("Reconnect Steam in Accounts");
        let space = Some("Free space or choose another location");
        let permissions = Some("Check folder permissions");
        type Case<'a> = (Option<&'a str>, &'a str, bool, C, Option<&'a str>);
        let cases: &[Case] = &[
            (
                Some("request_failed"),
                "socket hang up",
                false,
                C::Temporary,
                None,
            ),
            (Some("request_timeout"), "", false, C::Temporary, None),
            (Some("rate_limited"), "", false, C::Temporary, None),
            (Some("integrity_failed"), "", false, C::Temporary, None),
            (
                Some("integrity_failed"),
                "",
                true,
                C::Integrity,
                Some("Repair the game"),
            ),
            (
                Some("authentication_failed"),
                "",
                false,
                C::Account,
                account,
            ),
            (Some("refresh_failed"), "", false, C::Account, account),
            (Some("session_expired"), "", false, C::Account, account),
            (Some("ENOSPC"), "", false, C::Storage, space),
            (
                None,
                "ENOSPC: no space left on device, write",
                false,
                C::Storage,
                space,
            ),
            (
                None,
                "EACCES: permission denied, open",
                false,
                C::Storage,
                permissions,
            ),
            (
                None,
                "EROFS: read-only file system",
                false,
                C::Storage,
                permissions,
            ),
            (Some("cancelled"), "", false, C::Cancelled, None),
            (Some("language_unavailable"), "", false, C::Internal, None),
            (
                None,
                "The connected Steam account does not own this game",
                false,
                C::Internal,
                None,
            ),
        ];
        for (code, raw, repeated, category, fix) in cases {
            let error = job_error(&helper_error(*code, raw), *repeated);
            assert_eq!(error.category, *category, "{code:?} {raw}");
            if let Some(fix) = fix {
                assert_eq!(error.message, *fix, "{code:?} {raw}");
            }
        }
        // The rate limit marker makes the registry wait five minutes.
        assert!(
            job_error(&helper_error(Some("rate_limited"), ""), false)
                .cause
                .contains("rate_limited")
        );
        // A helper crash or disconnect retries; the next call restarts the helper.
        for text in [
            "Steam support stopped. Retry the operation",
            "Steam support disconnected or stopped accepting requests",
            "Steam download disconnected",
            "Steam operation timed out. Retry",
        ] {
            assert_eq!(
                job_error(&anyhow::anyhow!(text), false).category,
                C::Temporary,
                "{text}"
            );
        }
        assert_eq!(
            job_error(
                &anyhow::anyhow!("Steam support returned a different game"),
                false
            )
            .category,
            C::Internal
        );
        // Causes are redacted before they reach the log.
        let leaked = job_error(&helper_error(None, "refresh_token=canary-secret"), false);
        assert!(!leaked.cause.contains("canary-secret"), "{}", leaked.cause);
    }
    #[test]
    fn a_cooldown_keeps_steams_wait_for_the_job() {
        let mut failure = HelperFailure::coded("rate_limited");
        failure.retry_after = Some(120);
        let error = job_error(&anyhow::Error::new(failure), false);
        assert_eq!(
            (error.category, error.retry_after),
            (C::Temporary, Some(120))
        );
        let error = job_error(&helper_error(Some("steam_reconnecting"), ""), false);
        assert_eq!(error.retry_after, None);
    }
    #[test]
    fn progress_rejects_private_messages_and_invalid_byte_estimates() {
        let value = safe_progress(
            &json!({"progress":2,"message":"private-canary-token","downloaded_bytes":100,"total_bytes":50,"bytes_per_second":-1,"eta_seconds":-5}),
        );
        assert_eq!(value["progress"], 100.0);
        assert_eq!(value["message"], "Downloading game files");
        assert!(value.get("downloaded_bytes").is_none());
        assert!(value.get("bytes_per_second").is_none());
        let value = safe_progress(
            &json!({"progress":0.5,"message":"Verifying files","downloaded_bytes":5,"total_bytes":10,"bytes_per_second":0,"eta_seconds":9}),
        );
        assert_eq!(value["downloaded_bytes"], 5);
        assert!(value.get("eta_seconds").is_none());
    }
    #[tokio::test]
    async fn typed_helper_failures_keep_actionable_choices_without_forwarding_payloads() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let root = tempfile::tempdir().unwrap();
        let script = root.path().join("typed.py");
        fs::write(&script,r#"#!/usr/bin/python3
import sys,json
for line in sys.stdin:
 req=json.loads(line)
 print(json.dumps({'id':req['id'],'ok':False,'error_code':req['operation'],'error':'private-canary-token-not-a-message','retry_after':req['payload'].get('retry_after')}),flush=True)
"#).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let helper = Helper::new(root.path().into(), script);
        for (code, action) in [
            ("language_unavailable", "language"),
            ("credential_store_unavailable", "keyring"),
            ("steam_cleanup_required", "cleanup"),
            ("rate_limited", "cooling down"),
            ("signin_in_progress", "already in progress"),
        ] {
            let error = helper.call(code, json!({})).await.unwrap_err().to_string();
            assert!(error.contains(action), "{code}: {error}");
            assert!(!error.contains("private-canary"));
        }
        for wait in [
            json!(0),
            json!(37),
            json!(3600),
            json!(3601),
            json!(-1),
            json!(1.5),
            json!("PRIVATE_CANARY"),
            Value::Null,
        ] {
            let error = helper
                .call("rate_limited", json!({"retry_after":wait}))
                .await
                .unwrap_err()
                .to_string();
            let valid = wait.as_u64().is_some_and(|seconds| seconds <= 3600);
            assert_eq!(error.contains("Retry in "), valid, "{wait}: {error}");
            assert!(!error.contains("PRIVATE_CANARY"));
            assert!(!error.contains("private-canary"));
        }
        let unrelated = helper
            .call("consent_required", json!({"retry_after":37}))
            .await
            .unwrap_err()
            .to_string();
        assert!(!unrelated.contains("37 seconds"));
        helper.shutdown().await;
    }
    #[tokio::test]
    async fn stalled_stdin_has_a_bounded_send_deadline() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("blocked.py");
        fs::write(&exe, "#!/usr/bin/python3\nimport time\ntime.sleep(10)\n").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        let helper = Helper::new(d.path().into(), exe);
        let result = tokio::time::timeout(Duration::from_secs(1), async {
            for _ in 0..4 {
                if helper
                    .start("request", json!({"data":"x".repeat(60000)}), None)
                    .await
                    .is_err()
                {
                    return true;
                }
            }
            false
        })
        .await;
        helper.shutdown().await;
        assert!(
            matches!(result, Ok(true)),
            "send waited past its own deadline"
        );
    }
    /// The helper died 10 s after its first start from a store call on a blocking thread.
    #[test]
    fn the_helper_outlives_the_blocking_thread_that_started_it() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_keep_alive(Duration::from_millis(50))
            .enable_all()
            .build()
            .unwrap();
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("idle.py");
        fs::write(&exe, "#!/usr/bin/python3\nimport time\ntime.sleep(30)\n").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        let helper = Helper::new(d.path().into(), exe);
        let handle = runtime.handle().clone();
        let started = helper.clone();
        let c = runtime
            .block_on(async {
                tokio::task::spawn_blocking(move || handle.block_on(started.connection())).await
            })
            .unwrap()
            .unwrap();
        std::thread::sleep(Duration::from_millis(600));
        let alive = runtime.block_on(async { c.child.lock().await.try_wait().unwrap().is_none() });
        runtime.block_on(helper.shutdown());
        assert!(
            alive,
            "the helper died with the blocking thread that started it"
        );
    }
    #[tokio::test]
    async fn oversized_request_is_rejected_before_starting_a_helper() {
        let d = tempfile::tempdir().unwrap();
        let helper = Helper::new(d.path().into(), d.path().join("does-not-exist"));
        let error = helper
            .call("login.start", json!({"password":"x".repeat(70000)}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("request too large"));
    }
}
