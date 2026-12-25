//! The web sign-in window (`store.web-sign-in.*`) for the native app. iced has no web view,
//! so the WebKit sign-in window runs as a helper process, only during a sign-in:
//! `mygs-sign-in --web-sign-in <store> [browser_capture]` (`apps/sign-in`); with
//! `browser_capture` it drives an installed browser instead of its window.
//! The helper calls the host's `store.sign-in` itself and prints the window's snapshots
//! (`{id, url, state, expires_at, error, library_synced}`, never an address or a code) as
//! JSON lines. Stdin carries the JSON title first, then `cancel` or EOF stops the child.
//! The launcher drains its output and stops it on cancel, a new sign-in and exit.
use crate::i18n::{later, tr};
use anyhow::{Context, Result, ensure};
use mygs_bridge::bridge::{Requester, WebSignIn};
pub use mygs_bridge::sign_in_helper::OPEN_FAILED;
use mygs_bridge::sign_in_helper::{CANCEL, FLAG, Failure, friendly, parse, terminal, title_line};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::task::JoinHandle;

type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// How long the helper may take to answer with its window (it asks the store first).
const OPEN_WAIT: Duration = Duration::from_secs(60);
/// How long a cancelled helper may take to close its window and exit.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
const HISTORY_LIMIT: usize = 8;

pub const CLOSED: &str = later("The sign-in window closed. Try again.");

/// The helper lives beside this binary (one build, one install directory).
pub fn program(current_exe: &Path) -> PathBuf {
    current_exe.with_file_name("mygs-sign-in")
}

#[derive(Default)]
struct Inner {
    history: VecDeque<Value>,
    running: Option<Running>,
    closed: bool,
}

struct Running {
    id: String,
    child: Child,
    stdin: Option<ChildStdin>,
    reader: JoinHandle<()>,
    diagnostics: JoinHandle<()>,
}

/// Sets a snapshot's state unless it already ended.
fn end(inner: &mut Inner, id: &str, state: &str, error: Option<&str>) {
    if let Some(snapshot) = inner.history.iter_mut().find(|s| s["id"] == id)
        && !terminal(snapshot)
    {
        snapshot["state"] = json!(state);
        snapshot["error"] = json!(error);
    }
}

fn keep(inner: &mut Inner, snapshot: Value) {
    match inner.history.iter_mut().find(|s| s["id"] == snapshot["id"]) {
        Some(known) => *known = snapshot,
        None => inner.history.push_back(snapshot),
    }
    while inner.history.len() > HISTORY_LIMIT {
        inner.history.pop_front();
    }
}

// WebKit diagnostics can contain arbitrary return addresses. Never copy
// bytes into the log, even for unrecognised or unterminated lines.
async fn drain_diagnostics(
    mut input: impl tokio::io::AsyncRead + Unpin,
    report: impl FnOnce(&str),
) {
    use tokio::io::AsyncReadExt;
    let mut buffer = [0; 4096];
    if let Ok(1..) = input.read(&mut buffer).await {
        report("sign-in-helper-diagnostic-suppressed");
        let _ = tokio::io::copy(&mut input, &mut tokio::io::sink()).await;
    }
}

async fn read_snapshots(
    stdout: tokio::process::ChildStdout,
    inner: Arc<Mutex<Inner>>,
    first: tokio::sync::oneshot::Sender<Result<Value, Failure>>,
) {
    let mut lines = BufReader::new(stdout).lines();
    let mut first = Some(first);
    let mut id = String::new();
    while let Ok(Some(line)) = lines.next_line().await {
        let Some(value) = parse(&line) else { continue };
        let mut inner = inner.lock().unwrap();
        let Some(running) = inner.running.as_mut() else {
            return;
        };
        if let Some(send) = first.take() {
            if let Some(code) = value["failed"].as_str().or_else(|| value["error"].as_str()) {
                let failure = Failure::from_code(code);
                mygs_library::log::line("sign-in", failure.code());
                let _ = send.send(Err(failure));
                return;
            }
            let Some(key) = value["id"].as_str() else {
                return;
            };
            id = key.to_owned();
            running.id.clone_from(&id);
            keep(&mut inner, value.clone());
            let _ = send.send(Ok(value));
        } else if value["id"] == id {
            if let Some(code) = value["error"].as_str() {
                mygs_library::log::line("sign-in", Failure::from_code(code).code());
            }
            keep(&mut inner, friendly(value));
        }
    }
    end(&mut inner.lock().unwrap(), &id, "failed", Some(tr(CLOSED)));
}

pub struct Helper {
    #[cfg(test)]
    wait_for_reader: bool,
    program: PathBuf,
    script: Option<PathBuf>,
    inner: Arc<Mutex<Inner>>,
    operations: tokio::sync::Mutex<()>,
}

impl Helper {
    pub fn new(program: PathBuf) -> Self {
        Self {
            #[cfg(test)]
            wait_for_reader: false,
            program,
            script: None,
            inner: Arc::default(),
            operations: tokio::sync::Mutex::new(()),
        }
    }

    async fn open(&self, store: &str, name: &str, method: &str) -> Result<Value> {
        let _operation = self.operations.lock().await;
        ensure!(mygs_bridge::bridge::valid_store_id(store), OPEN_FAILED);
        self.stop_running().await;
        let (send, first) = tokio::sync::oneshot::channel();
        let mut stdin = {
            // Shutdown takes this same lock. It cannot miss a spawned child.
            let mut inner = self.inner.lock().unwrap();
            ensure!(!inner.closed, "MyGS is closing");
            let mut child = Command::new(&self.program)
                .args(&self.script)
                .env(mygs_bridge::lifecycle::MANAGED_STDERR, "1")
                .args([FLAG, store])
                .args((method != "web_page").then_some(method))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .context(OPEN_FAILED)?;
            let stdin = child.stdin.take().context(OPEN_FAILED)?;
            let stderr = child.stderr.take().context(OPEN_FAILED)?;
            let stdout = child.stdout.take().context(OPEN_FAILED)?;
            let diagnostics = tokio::spawn(async move {
                drain_diagnostics(stderr, |message| {
                    mygs_library::log::line("sign-in", message)
                })
                .await;
            });
            let reader = tokio::spawn(read_snapshots(stdout, self.inner.clone(), send));
            inner.running = Some(Running {
                id: String::new(),
                child,
                stdin: None,
                reader,
                diagnostics,
            });
            stdin
        };
        // A no-display failure may arrive before stdin is read.
        let _ = stdin.write_all(title_line(name).as_bytes()).await;
        let result = tokio::time::timeout(OPEN_WAIT, first).await;
        #[cfg(test)]
        if self.wait_for_reader {
            while self
                .inner
                .lock()
                .unwrap()
                .running
                .as_ref()
                .is_some_and(|r| !r.reader.is_finished())
            {
                tokio::task::yield_now().await;
            }
        }
        let failure = {
            let mut inner = self.inner.lock().unwrap();
            ensure!(!inner.closed, "MyGS is closing");
            match result {
                Ok(Ok(Ok(value))) => {
                    inner.running.as_mut().context(OPEN_FAILED)?.stdin = Some(stdin);
                    return Ok(value);
                }
                Ok(Ok(Err(failure))) => failure,
                _ => Failure::Open,
            }
        };
        drop(stdin);
        self.stop_running().await;
        Err(anyhow::anyhow!(failure.code()).context(failure.message()))
    }

    async fn stop_running(&self) {
        let Some(mut running) = self.inner.lock().unwrap().running.take() else {
            return;
        };
        end(
            &mut self.inner.lock().unwrap(),
            &running.id,
            "cancelled",
            None,
        );
        let close = async {
            if let Some(mut stdin) = running.stdin.take() {
                let _ = stdin.write_all(CANCEL).await;
            }
            running.child.wait().await
        };
        if !matches!(tokio::time::timeout(CLOSE_WAIT, close).await, Ok(Ok(_))) {
            let _ = running.child.kill().await;
        }
        running.reader.abort();
        running.diagnostics.abort();
        let _ = running.reader.await;
        let _ = running.diagnostics.await;
    }

    fn snapshot(&self, id: &str) -> Result<Value> {
        self.inner
            .lock()
            .unwrap()
            .history
            .iter()
            .find(|s| s["id"] == id)
            .cloned()
            .context("This sign-in attempt is no longer available")
    }
}

impl WebSignIn for Helper {
    /// `request` is not used: the helper asks the host for the store's page itself.
    fn start(
        &self,
        _request: Requester,
        store: String,
        name: String,
        method: String,
    ) -> Boxed<'_, Result<Value>> {
        Box::pin(async move { self.open(&store, &name, &method).await })
    }

    fn status(&self, id: &str) -> Result<Value> {
        self.snapshot(id)
    }

    fn cancel<'a>(&'a self, id: &'a str) -> Boxed<'a, Result<Value>> {
        Box::pin(async move {
            let _operation = self.operations.lock().await;
            let snapshot = self.snapshot(id)?;
            if terminal(&snapshot) {
                if self
                    .inner
                    .lock()
                    .unwrap()
                    .running
                    .as_ref()
                    .is_some_and(|r| r.id == id)
                {
                    self.stop_running().await;
                }
                return Ok(snapshot);
            }
            ensure!(
                self.inner
                    .lock()
                    .unwrap()
                    .running
                    .as_ref()
                    .is_some_and(|r| r.id == id),
                "This sign-in attempt is no longer active"
            );
            self.stop_running().await;
            self.snapshot(id)
        })
    }

    fn cancel_active(&self) -> Boxed<'_, ()> {
        Box::pin(async move {
            let _operation = self.operations.lock().await;
            self.stop_running().await;
        })
    }

    fn shutdown(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.closed = true;
        if let Some(mut running) = inner.running.take() {
            let _ = running.child.start_kill();
            running.reader.abort();
            running.diagnostics.abort();
            let id = running.id.clone();
            end(&mut inner, &id, "cancelled", None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_bridge::sign_in_helper::NO_DISPLAY;

    /// A stand-in for `mygs-sign-in --web-sign-in`: it prints a waiting window, then follows
    /// its script. No window, no host, no store.
    fn fake(dir: &Path, script: &str) -> Helper {
        let path = dir.join("mygs-sign-in");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        Helper {
            script: Some(path),
            ..Helper::new("/bin/sh".into())
        }
    }

    fn requester() -> Requester {
        Arc::new(|_, _| Box::pin(async { Ok(json!({})) }))
    }

    const ID: &str = "0123456789abcdef0123456789abcdef";
    const WAITING: &str = r#"echo 'starting'
echo '{"id":"0123456789abcdef0123456789abcdef","url":"","state":"waiting","expires_at":9,"error":null,"library_synced":false}'"#;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn immediate_terminal_reply_survives_reader_completion() {
        let dir = tempfile::tempdir().unwrap();
        let mut helper = fake(
            dir.path(),
            &format!(
                r#"read title
test "$MYGS_MANAGED_STDERR" = 1 || exit 1
{WAITING}
echo '{{"id":"0123456789abcdef0123456789abcdef","state":"connected","url":"","error":null,"expires_at":9,"library_synced":true}}'"#
            ),
        );
        helper.wait_for_reader = true;
        let first = helper.open("web", "Web", "web_page").await.unwrap();
        assert_eq!(first["state"], "waiting");
        let mut running = helper.inner.lock().unwrap().running.take().unwrap();
        running.reader.await.unwrap();
        running.child.wait().await.unwrap();
        assert_eq!(helper.status(ID).unwrap()["state"], "connected");
    }

    #[tokio::test]
    async fn the_helper_s_window_is_followed_until_it_connects() {
        let dir = tempfile::tempdir().unwrap();
        let script = format!(
            "{WAITING}\necho '{{\"id\":\"0123456789abcdef0123456789abcdef\",\"url\":\"\",\"state\":\"connected\",\"expires_at\":9,\"error\":null,\"library_synced\":true}}'"
        );
        let helper = fake(dir.path(), &script);
        let first = helper
            .start(
                requester(),
                "web".into(),
                "Web Store".into(),
                "web_page".into(),
            )
            .await
            .unwrap();
        assert_eq!(
            first["state"], "waiting",
            "the first line is the open window"
        );
        for _ in 0..50 {
            if helper.status(ID).unwrap()["state"] == "connected" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(helper.status(ID).unwrap()["state"], "connected");
        assert!(helper.status("other").is_err());
    }

    #[tokio::test]
    async fn cancel_asks_the_helper_to_close_and_a_helper_that_ignores_it_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        // This one answers `cancel` on its stdin.
        let script = format!(
            "{WAITING}\nread title\nread line\n[ \"$line\" = cancel ] && echo '{{\"id\":\"0123456789abcdef0123456789abcdef\",\"state\":\"cancelled\",\"error\":null,\"url\":\"\",\"expires_at\":9,\"library_synced\":false}}'"
        );
        let helper = fake(dir.path(), &script);
        helper
            .start(requester(), "web".into(), "Web".into(), "web_page".into())
            .await
            .unwrap();
        let ended = helper.cancel(ID).await.unwrap();
        assert_eq!(ended["state"], "cancelled");
        // This one never exits by itself.
        let stuck = tempfile::tempdir().unwrap();
        let helper = fake(stuck.path(), &format!("{WAITING}\nexec sleep 600"));
        helper
            .start(requester(), "web".into(), "Web".into(), "web_page".into())
            .await
            .unwrap();
        let started = std::time::Instant::now();
        assert_eq!(helper.cancel(ID).await.unwrap()["state"], "cancelled");
        assert!(started.elapsed() < CLOSE_WAIT + Duration::from_secs(2));
        assert!(helper.inner.lock().unwrap().running.is_none());
    }

    #[tokio::test]
    async fn a_helper_that_fails_or_exits_reports_it_as_a_failed_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let helper = fake(dir.path(), r#"echo '{"failed":"sign-in-missing-page"}'"#);
        let error = helper
            .start(requester(), "web".into(), "Web".into(), "web_page".into())
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "The store did not offer a sign-in page",
            "{error:#}"
        );
        // A helper that closes without a line, and one that exits while waiting.
        let quiet = tempfile::tempdir().unwrap();
        let helper = fake(quiet.path(), "exit 1");
        let error = helper
            .start(requester(), "web".into(), "Web".into(), "web_page".into())
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), OPEN_FAILED, "{error:#}");
        let gone = tempfile::tempdir().unwrap();
        let helper = fake(gone.path(), WAITING);
        helper
            .start(requester(), "web".into(), "Web".into(), "web_page".into())
            .await
            .unwrap();
        for _ in 0..50 {
            if helper.status(ID).unwrap()["state"] != "waiting" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let snapshot = helper.status(ID).unwrap();
        assert_eq!(
            (snapshot["state"].as_str(), snapshot["error"].as_str()),
            (Some("failed"), Some(CLOSED))
        );
        // A missing helper is a failed open, not a hang.
        let helper = Helper::new(dir.path().join("missing"));
        assert!(
            helper
                .start(requester(), "web".into(), "Web".into(), "web_page".into())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn after_shutdown_no_window_opens() {
        let dir = tempfile::tempdir().unwrap();
        let helper = fake(dir.path(), &format!("{WAITING}\nexec sleep 600"));
        helper
            .start(requester(), "web".into(), "Web".into(), "web_page".into())
            .await
            .unwrap();
        helper.shutdown();
        assert_eq!(helper.status(ID).unwrap()["state"], "cancelled");
        let error = helper
            .start(requester(), "web".into(), "Web".into(), "web_page".into())
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "MyGS is closing", "{error:#}");
    }

    /// Set MYGS_TEST_SIGN_IN to the built helper for the cross-workspace check.
    /// Standalone iced builds exercise the same bridge snapshot without GTK.
    #[tokio::test]
    async fn no_display_reports_an_open_failure() {
        let dir = tempfile::tempdir().unwrap();
        let helper = if let Some(binary) = std::env::var_os("MYGS_TEST_SIGN_IN") {
            assert!(
                Path::new(&binary).is_file(),
                "Build the sign-in helper before the cross-workspace test"
            );
            std::os::unix::fs::symlink(binary, dir.path().join("helper")).unwrap();
            fake(
                dir.path(),
                r#"cd "$(dirname "$0")" || exit 1
exec env -i HOME="$PWD" TMPDIR="$PWD" XDG_RUNTIME_DIR="$PWD" GDK_BACKEND=x11 MYGS_MANAGED_STDERR=1 ./helper "$@""#,
            )
        } else {
            let line = serde_json::to_string(&mygs_bridge::sign_in_helper::no_display()).unwrap();
            fake(dir.path(), &format!("echo '{line}'"))
        };
        let error = helper
            .open("fixture", "Fixture", "web_page")
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), OPEN_FAILED);
        assert_eq!(error.root_cause().to_string(), NO_DISPLAY);
    }

    #[test]
    fn the_helper_is_beside_this_binary() {
        let instructions = include_str!("../../../docs/BUILDING.md");
        for package in ["sign-in", "desktop-native"] {
            assert!(instructions.lines().any(|line| {
                line.starts_with("cargo build ")
                    && line.contains("--release")
                    && line.contains(&format!("apps/{package}/Cargo.toml --target-dir target"))
            }));
        }
        assert!(instructions.contains("It needs `mygs-sign-in`"));
        assert_eq!(
            program(Path::new("/opt/mygs/mygs")),
            Path::new("/opt/mygs/mygs-sign-in")
        );
    }

    #[tokio::test]
    async fn shutdown_interrupts_startup_before_the_first_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let helper = Arc::new(fake(
            dir.path(),
            &format!("read title\n: > '{}'\nexec sleep 600", ready.display()),
        ));
        let owner = helper.clone();
        let open = tokio::spawn(async move { owner.open("web", "Web", "web_page").await });
        tokio::time::timeout(Duration::from_secs(2), async {
            while !ready.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        helper.shutdown();
        let error = tokio::time::timeout(Duration::from_secs(2), open)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.to_string(), "MyGS is closing");
        let inner = helper.inner.lock().unwrap();
        assert!(inner.running.is_none() && inner.history.is_empty());
    }

    #[tokio::test]
    async fn cancellation_bounds_child_exit_even_after_stdout_closes() {
        let dir = tempfile::tempdir().unwrap();
        let helper = fake(
            dir.path(),
            &format!("{WAITING}\nread title\nread cancel\nexec 1>&-\nexec sleep 600"),
        );
        helper.open("web", "Web", "web_page").await.unwrap();
        let pid = helper
            .inner
            .lock()
            .unwrap()
            .running
            .as_ref()
            .unwrap()
            .child
            .id()
            .unwrap();
        let result = tokio::time::timeout(CLOSE_WAIT + Duration::from_secs(2), helper.cancel(ID))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result["state"], "cancelled");
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    }

    #[tokio::test]
    async fn only_store_id_is_in_argv_and_title_uses_stdin() {
        let dir = tempfile::tempdir().unwrap();
        let helper = fake(
            dir.path(),
            &format!(
                r#"
            test "$#" = 2 && test "$1" = --web-sign-in && test "$2" = web || exit 1
            read -r title
            test "$title" = '"https://fixture.test/return?code=fixture"' || exit 1
            {WAITING}
            read cancel
        "#
            ),
        );
        assert!(helper.open("bad/id", "Store", "web_page").await.is_err());
        helper
            .open(
                "web",
                "https://fixture.test/return?code=fixture",
                "web_page",
            )
            .await
            .unwrap();
        helper.cancel_active().await;
    }

    #[tokio::test]
    async fn browser_capture_is_the_third_argument() {
        let dir = tempfile::tempdir().unwrap();
        let helper = fake(
            dir.path(),
            &format!(
                r#"
            test "$#" = 3 && test "$2" = web && test "$3" = browser_capture || exit 1
            read -r title
            {WAITING}
            read cancel
        "#
            ),
        );
        helper.open("web", "Web", "browser_capture").await.unwrap();
        helper.cancel_active().await;
    }

    #[tokio::test]
    async fn untrusted_diagnostics_are_drained_without_copying_content() {
        let bytes = b"https://fixture.test/return?code=fixture\nopaque value\xff".repeat(2048);
        let mut input = bytes.as_slice();
        let mut messages = Vec::new();
        drain_diagnostics(&mut input, |message| messages.push(message.to_owned())).await;
        assert!(input.is_empty());
        assert_eq!(messages, ["sign-in-helper-diagnostic-suppressed"]);
    }

    #[tokio::test]
    async fn browser_codes_are_presented_as_friendly_messages() {
        for failure in [Failure::WebKit, Failure::Window, Failure::Terminated] {
            let dir = tempfile::tempdir().unwrap();
            let helper = fake(
                dir.path(),
                &format!("echo '{}'", json!({"failed":failure.code()})),
            );
            let error = helper.open("web", "Web", "web_page").await.unwrap_err();
            assert_eq!(error.to_string(), failure.message());
            assert_eq!(error.root_cause().to_string(), failure.code());
        }
        let dir = tempfile::tempdir().unwrap();
        let helper = fake(
            dir.path(),
            &format!(
                "{WAITING}\necho '{}'",
                json!({"id":ID,"state":"failed","error":"sign-in-webkit-terminated","url":"","expires_at":9,"library_synced":false})
            ),
        );
        helper.open("web", "Web", "web_page").await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !terminal(&helper.status(ID).unwrap()) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            helper.status(ID).unwrap()["error"],
            Failure::Terminated.message()
        );
        helper.cancel_active().await;
    }
}
