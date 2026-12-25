//! Sign-in in an installed Chromium-family browser that MyGS drives over the DevTools
//! protocol on a pipe (`--remote-debugging-pipe`: fd 3 in, fd 4 out, NUL-delimited JSON), so
//! no port opens and nobody else can attach. The browser runs in a throwaway 0700 profile,
//! opens the step's page, and MyGS reads one string field from the JSON body of the first
//! response whose address starts with the step's finish prefix. No script runs in the page.
//! No store names here: page, prefix and field are the step's data.
use crate::sign_in_helper::Failure;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    ffi::{OsStr, OsString},
    io::{BufRead, BufReader, PipeWriter, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{fs::PermissionsExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::mpsc;
use url::Url;

/// Browsers on PATH, in the order tried. Flatpak and snap builds are skipped: the pipe and
/// the profile folder do not cross their sandbox.
pub const CANDIDATES: &[&str] = &[
    "google-chrome-stable",
    "google-chrome",
    "chromium",
    "chromium-browser",
    "brave-browser",
    "microsoft-edge",
];
/// Profile folders in the runtime directory start with this; a start sweeps stale ones.
pub const PROFILE_PREFIX: &str = "mygs-signin-";
/// How long the owner has to sign in.
pub const LIFETIME: Duration = Duration::from_secs(300);
const CLOSE_WAIT: Duration = Duration::from_secs(5);
const MESSAGE_LIMIT: u64 = 16 << 20;
const VALUE_LIMIT: usize = 4096;
/// Attempts to find the first tab while the browser starts.
const TAB_TRIES: usize = 100;

/// The page of a `browser_capture` step, checked: HTTPS without credentials or fragment.
#[derive(Clone, Debug)]
pub struct Target {
    pub url: Url,
    pub finish_prefix: String,
    pub field: String,
}

impl Target {
    pub fn from_step(step: &Value) -> Result<Self> {
        ensure!(step["step"] == "browser_capture", Failure::MissingPage);
        let https = |text: &str| -> Result<Url> {
            let url = Url::parse(text).context(Failure::InvalidPage)?;
            ensure!(
                url.scheme() == "https"
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.fragment().is_none(),
                Failure::InvalidPage
            );
            Ok(url)
        };
        let url = https(step["url"].as_str().unwrap_or_default())?;
        let finish = https(step["finish_prefix"].as_str().unwrap_or_default())?;
        let field = step["field"]
            .as_str()
            .filter(|f| !f.is_empty() && f.len() <= 64)
            .context(Failure::InvalidPage)?;
        Ok(Self {
            url,
            finish_prefix: finish.into(),
            field: field.to_owned(),
        })
    }
}

/// How long the owner may take, and how long the browser may take to close.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub lifetime: Duration,
    pub close: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            lifetime: LIFETIME,
            close: CLOSE_WAIT,
        }
    }
}

/// The first candidate on `path` that is an executable outside flatpak and snap.
pub fn find_browser(path: &OsStr) -> Option<PathBuf> {
    CANDIDATES.iter().find_map(|name| {
        std::env::split_paths(path)
            .map(|dir| dir.join(name))
            .find(|file| executable(file) && !sandboxed(file))
    })
}

fn executable(file: &Path) -> bool {
    std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// A snap or flatpak build, or a wrapper script that starts one (Ubuntu's chromium-browser).
fn sandboxed(file: &Path) -> bool {
    let marked = |text: &str| text.contains("/snap/") || text.contains("flatpak");
    if std::fs::canonicalize(file).is_ok_and(|real| marked(&real.to_string_lossy())) {
        return true;
    }
    let mut head = Vec::new();
    let read = std::fs::File::open(file).and_then(|f| f.take(4096).read_to_end(&mut head));
    read.is_ok() && head.starts_with(b"#!") && marked(&String::from_utf8_lossy(&head))
}

/// Removes profile folders a crash left behind (never through a link).
pub fn sweep(runtime: &Path) {
    let Ok(entries) = std::fs::read_dir(runtime) else {
        return;
    };
    for entry in entries.flatten() {
        let stale = entry
            .file_name()
            .to_string_lossy()
            .starts_with(PROFILE_PREFIX)
            && entry.file_type().is_ok_and(|t| t.is_dir());
        if stale {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The throwaway profile; removed when dropped.
struct Profile(PathBuf);
impl Profile {
    fn create(runtime: &Path) -> Result<Self> {
        sweep(runtime);
        let path = runtime.join(format!("{PROFILE_PREFIX}{}", uuid::Uuid::new_v4().simple()));
        let folder = mygs_runners::create_directory_no_symlinks(&path)?;
        let profile = Self(path);
        folder.set_permissions(std::fs::Permissions::from_mode(0o700))?;
        Ok(profile)
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The browser's process, shared with the attempt that owns the capture so either can stop
/// it at once, without waiting for the capture future to be dropped.
#[derive(Clone, Default)]
pub struct Group(Arc<Mutex<Option<Child>>>);
impl Group {
    /// Kills the browser's process group and reaps it, if it still runs.
    pub fn stop(&self) {
        let Some(mut child) = self.0.lock().unwrap().take() else {
            return;
        };
        // Only while unreaped, so the group id cannot belong to another process yet.
        if matches!(child.try_wait(), Ok(None)) {
            if let Ok(group) = i32::try_from(child.id()) {
                // SAFETY: plain syscall on the browser's own process group.
                unsafe { libc::kill(-group, libc::SIGKILL) };
            }
            let _ = child.wait();
        }
    }
    fn running(&self) -> bool {
        self.0
            .lock()
            .unwrap()
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    }
}

/// The browser in its own process group; killed with the group when dropped.
struct Browser(Group);
impl Browser {
    fn launch(program: &Path, profile: &Path, group: Group) -> Result<(Self, Cdp)> {
        let (browser_in, to_browser) = std::io::pipe()?;
        let (from_browser, browser_out) = std::io::pipe()?;
        let (input, output) = (browser_in.as_raw_fd(), browser_out.as_raw_fd());
        let mut profile_arg = OsString::from("--user-data-dir=");
        profile_arg.push(profile);
        let mut command = Command::new(program);
        command
            .arg(profile_arg)
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                // The profile is thrown away: never ask to unlock a keyring for it.
                "--password-store=basic",
                "--remote-debugging-pipe",
                "about:blank",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        for (name, _) in crate::webview_gpu::not_for_children() {
            command.env_remove(name);
        }
        // The browser dies with MyGS's helper even when it is killed. PDEATHSIG fires when
        // the spawning thread exits: this runs on a runtime worker thread, which lives as
        // long as the helper's runtime (a test's own thread in tests).
        let parent = i32::try_from(std::process::id())?;
        // SAFETY: only async-signal-safe calls between fork and exec. The ends are first
        // copied above 10 so placing one at 3 cannot overwrite the other.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // The parent died before the signal was armed.
                if libc::getppid() != parent {
                    return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
                }
                let input = libc::fcntl(input, libc::F_DUPFD_CLOEXEC, 10);
                let output = libc::fcntl(output, libc::F_DUPFD_CLOEXEC, 10);
                if input < 0 || output < 0 || libc::dup2(input, 3) < 0 || libc::dup2(output, 4) < 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        drop((browser_in, browser_out));
        *group.0.lock().unwrap() = Some(child);
        Ok((Self(group), Cdp::new(to_browser, from_browser)))
    }

    async fn close(&mut self, cdp: &mut Cdp, wait: Duration) {
        let _ = cdp.send("Browser.close", json!({}), None);
        let deadline = tokio::time::Instant::now() + wait;
        while tokio::time::Instant::now() < deadline {
            if !self.0.running() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}
impl Drop for Browser {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// One DevTools connection over the pipe.
struct Cdp {
    writer: PipeWriter,
    messages: mpsc::UnboundedReceiver<Value>,
    pending: VecDeque<Value>,
    next: u64,
}

impl Cdp {
    fn new(writer: PipeWriter, reader: impl Read + Send + 'static) -> Self {
        let (tx, messages) = mpsc::unbounded_channel();
        // The thread ends at end of file, when the browser and its pipe are gone.
        std::thread::spawn(move || {
            let mut reader = BufReader::new(reader);
            loop {
                let mut message = Vec::new();
                match (&mut reader)
                    .take(MESSAGE_LIMIT)
                    .read_until(0, &mut message)
                {
                    Ok(1..) if message.pop() == Some(0) => {
                        let Ok(value) = serde_json::from_slice(&message) else {
                            continue;
                        };
                        if tx.send(value).is_err() {
                            break;
                        }
                    }
                    _ => break,
                }
            }
        });
        Self {
            writer,
            messages,
            pending: VecDeque::new(),
            next: 0,
        }
    }

    fn send(&mut self, method: &str, params: Value, session: Option<&str>) -> Result<u64, Failure> {
        self.next += 1;
        let mut message = json!({"id": self.next, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        let mut bytes = message.to_string().into_bytes();
        bytes.push(0);
        self.writer
            .write_all(&bytes)
            .map_err(|_| Failure::BrowserClosed)?;
        Ok(self.next)
    }

    /// A command's result; events that arrive meanwhile are kept for `event`.
    async fn call(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Value, Failure> {
        let id = self.send(method, params, session)?;
        loop {
            let message = self.messages.recv().await.ok_or(Failure::BrowserClosed)?;
            if message["id"] == id {
                return match message.get("error") {
                    Some(_) => Err(Failure::Open),
                    None => Ok(message["result"].clone()),
                };
            }
            if message.get("method").is_some() {
                self.pending.push_back(message);
            }
        }
    }

    async fn event(&mut self) -> Result<Value, Failure> {
        loop {
            let message = match self.pending.pop_front() {
                Some(message) => message,
                None => self.messages.recv().await.ok_or(Failure::BrowserClosed)?,
            };
            if message.get("method").is_some() {
                return Ok(message);
            }
        }
    }
}

/// Opens the page in the first tab and waits for the finish response's field.
async fn drive(cdp: &mut Cdp, target: &Target) -> Result<String, Failure> {
    let mut tab = None;
    for _ in 0..TAB_TRIES {
        let targets = cdp.call("Target.getTargets", json!({}), None).await?;
        tab = targets["targetInfos"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|t| t["type"] == "page")
            .and_then(|t| t["targetId"].as_str())
            .map(str::to_owned);
        if tab.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let tab = tab.ok_or(Failure::Open)?;
    let attached = cdp
        .call(
            "Target.attachToTarget",
            json!({"targetId": tab, "flatten": true}),
            None,
        )
        .await?;
    let session = attached["sessionId"]
        .as_str()
        .ok_or(Failure::Open)?
        .to_owned();
    let session = Some(session.as_str());
    cdp.call("Network.enable", json!({}), session).await?;
    cdp.call(
        "Page.navigate",
        json!({"url": target.url.as_str()}),
        session,
    )
    .await?;
    let mut finishing = Vec::new();
    loop {
        let event = cdp.event().await?;
        let params = &event["params"];
        if event["method"] == "Target.detachedFromTarget" && params["sessionId"].as_str() == session
        {
            return Err(Failure::BrowserClosed);
        }
        if event["sessionId"].as_str() != session {
            continue;
        }
        let request = params["requestId"].as_str().unwrap_or_default().to_owned();
        match event["method"].as_str() {
            Some("Network.responseReceived")
                if params["response"]["url"]
                    .as_str()
                    .is_some_and(|url| url.starts_with(&target.finish_prefix)) =>
            {
                finishing.push(request);
            }
            Some("Network.loadingFinished") if finishing.contains(&request) => {
                let body = cdp
                    .call(
                        "Network.getResponseBody",
                        json!({"requestId": request}),
                        session,
                    )
                    .await;
                if let Some(value) = body.ok().and_then(|b| field(&b, &target.field)) {
                    return Ok(value);
                }
            }
            Some("Inspector.detached") => return Err(Failure::BrowserClosed),
            _ => {}
        }
    }
}

/// The step's field from a `Network.getResponseBody` result: a bounded, printable string.
fn field(body: &Value, name: &str) -> Option<String> {
    use base64::Engine;
    let text = body["body"].as_str()?;
    let bytes = if body["base64Encoded"] == true {
        base64::engine::general_purpose::STANDARD
            .decode(text)
            .ok()?
    } else {
        text.as_bytes().to_vec()
    };
    let json: Value = serde_json::from_slice(&bytes).ok()?;
    let value = json[name].as_str()?;
    (!value.is_empty() && value.len() <= VALUE_LIMIT && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

/// One capture: profile, browser, page, field, then the browser closes and the profile goes.
/// Logs only events, never the address or the value.
pub async fn capture(
    program: &Path,
    runtime: &Path,
    target: &Target,
    limits: Limits,
    group: Group,
) -> Result<String, Failure> {
    let log = |event: &str| mygs_library::log::line("sign-in", &format!("browser capture {event}"));
    let profile = Profile::create(runtime).map_err(|error| {
        log(&format!("profile failed: {error:#}"));
        Failure::Open
    })?;
    let (mut browser, mut cdp) = Browser::launch(program, &profile.0, group).map_err(|_| {
        log("launch failed");
        Failure::Open
    })?;
    log("started");
    let result = tokio::time::timeout(limits.lifetime, drive(&mut cdp, target))
        .await
        .unwrap_or(Err(Failure::Expired));
    log(match result {
        Ok(_) => "captured",
        Err(Failure::Expired) => "timed out",
        Err(Failure::BrowserClosed) => "browser closed",
        Err(_) => "failed",
    });
    browser.close(&mut cdp, limits.close).await;
    drop(browser);
    drop(profile);
    result
}

#[cfg(test)]
mod tests;
