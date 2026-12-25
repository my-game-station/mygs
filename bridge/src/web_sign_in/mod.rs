//! A store's web sign-in (`SignInStep::WebPage`) in an isolated window with related provider
//! popups. Where the page may go, which popups it may open and the address it finishes at
//! are the step's data; the finish address is intercepted before navigation (no local HTTP
//! server, no code typed by the owner) and handed to the host as `store.sign-in`
//! `{input: web_page, finish_url}`. Then the host is polled with `continue` until `done`.
//!
//! A `BrowserCapture` step runs instead in an installed browser MyGS drives
//! (`browser_capture`); the captured value goes to the host as `{input: code, code}`.
//!
//! Two parts are still Epic's and not data: the launcher user agent of the main
//! window, and the two return helpers that run on the page's own origins (Epic's JSON
//! redirect page and its provider continuation page). Moving them into the step would mean
//! running host-supplied scripts in the window.
use crate::bridge::Requester;
pub use crate::sign_in_helper::Snapshot;
use crate::sign_in_helper::{Failure, terminal_state as terminal};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{
    collections::{BTreeSet, VecDeque},
    future::Future,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{Notify, mpsc},
    task::JoinHandle,
};
pub use url::Url;
use uuid::Uuid;

pub mod browser_capture;

/// Epic's launcher user agent for the main sign-in window, as the Tauri window
/// that passed Epic's Cloudflare check sent it.
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) EpicGamesLauncher";
/// Plain desktop Chrome on Linux. Google rejects embedded user agents with
/// `disallowed_useragent`, so provider popups use this for their whole life; the Epic
/// window keeps the launcher one. Chrome reduces its user agent to the major version.
const POPUP_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/157.0.0.0 Safari/537.36";
const LOGIN_LIFETIME: Duration = Duration::from_secs(600);
const EXCHANGE_LIFETIME: Duration = Duration::from_secs(100);
const HISTORY_LIMIT: usize = 8;
/// One main window plus up to three provider pop-ups.
pub const MAX_WINDOWS: usize = 4;

/// The scheme Escape in the main window navigates to; it cancels the sign-in.
const CANCEL_SCHEME: &str = "mygs-sign-in-cancel";
/// The path of Epic's JSON redirect page on the page's own origins.
const JSON_RETURN_PATH: &str = "/id/api/redirect";

/// Where a sign-in page may go, from the store's `WebPage` step.
#[derive(Clone, Debug)]
pub struct Page {
    pub url: Url,
    /// The address the page finishes at; its query carries the result.
    pub finish: Url,
    /// The page's own origins (`https://host`, port 443).
    pub origins: Vec<String>,
    /// Any public HTTPS host is allowed as well.
    pub public_https: bool,
    /// Domains (exact or any subdomain) a `window.open` may show as a provider popup.
    pub popup_domains: Vec<String>,
}

impl Page {
    /// The page of a `web_page` step, checked: HTTPS addresses only, the finish address
    /// without credentials, query or fragment.
    pub fn from_step(step: &serde_json::Value) -> Result<Self> {
        ensure!(step["step"] == "web_page", Failure::MissingPage);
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
        ensure!(finish.query().is_none(), Failure::InvalidPage);
        let navigation = &step["navigation"];
        let list = |key: &str| -> Vec<String> {
            navigation[key]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str())
                        .filter(|item| item.len() <= 256)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        let page = Self {
            url,
            finish,
            origins: list("allowed_origins"),
            public_https: navigation["public_https"] == true,
            popup_domains: list("popup_domains"),
        };
        ensure!(allowed_navigation(&page, &page.url), Failure::InvalidPage);
        Ok(page)
    }
}

#[derive(Clone, Default)]
pub struct Manager {
    inner: Arc<Mutex<Inner>>,
    operations: Arc<tokio::sync::Mutex<()>>,
}
#[derive(Default)]
struct Inner {
    history: VecDeque<Snapshot>,
    running: Option<Running>,
    closed: bool,
}
struct Running {
    id: String,
    cancel: Arc<Notify>,
    task: JoinHandle<()>,
    view: Option<Arc<dyn View>>,
}
/// One attempt. A toolkit may marshal open and close to its event loop.
pub trait View: Send + Sync {
    fn open(
        &self,
        session: Arc<Session>,
        page: Arc<Page>,
        title: String,
    ) -> futures_util::future::BoxFuture<'_, Result<()>>;
    fn close(&self);
}
pub struct WindowSet<T = String> {
    pub labels: BTreeSet<T>,
    pub closing: bool,
}
impl<T> Default for WindowSet<T> {
    fn default() -> Self {
        Self {
            labels: BTreeSet::new(),
            closing: false,
        }
    }
}
impl<T: Ord> WindowSet<T> {
    pub fn available(&self) -> bool {
        !self.closing && self.labels.len() < MAX_WINDOWS
    }
    pub fn reserve(&mut self, label: T) -> bool {
        self.available() && self.labels.insert(label)
    }
}
struct CloseView(Option<Arc<dyn View>>);
impl Drop for CloseView {
    fn drop(&mut self) {
        if let Some(view) = &self.0 {
            view.close();
        }
    }
}
#[derive(Clone, Copy)]
enum Outcome {
    Connected,
    Failed,
}
type Authorizer =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Outcome> + Send>> + Send + Sync>;
/// Work tied to one attempt (the driven browser) and its browser's process group.
type Capture = (
    Box<dyn FnOnce(Arc<Session>) -> futures_util::future::BoxFuture<'static, ()> + Send>,
    browser_capture::Group,
);
/// Ends the capture with its attempt: the browser's group is killed and reaped here, at once,
/// even when the attempt's own task is aborted; the profile goes when the task drops.
struct StopCapture(JoinHandle<()>, browser_capture::Group);
impl Drop for StopCapture {
    fn drop(&mut self) {
        self.1.stop();
        self.0.abort();
    }
}

/// Sends the attempt's result to the store as `first(result)`, then `continue` until `done`.
fn authorizer(
    request: Requester,
    store: String,
    first: fn(String) -> serde_json::Value,
) -> Authorizer {
    Arc::new(move |result| {
        let (request, store) = (request.clone(), store.clone());
        Box::pin(async move {
            let mut input = first(result);
            loop {
                let step = request("store.sign-in", json!({"store": store, "input": input})).await;
                match step {
                    Ok(step) if step["step"] == "waiting" => {
                        input = json!({"input": "continue"});
                    }
                    Ok(step) if step["step"] == "done" => {
                        break if step["account"]["state"] == "connected" {
                            Outcome::Connected
                        } else {
                            Outcome::Failed
                        };
                    }
                    Ok(_) => break Outcome::Failed,
                    Err(_) => {
                        let account = request("store.account", json!({"store": store})).await;
                        break if account.is_ok_and(|a| a["state"] == "connected") {
                            Outcome::Connected
                        } else {
                            Outcome::Failed
                        };
                    }
                }
            }
        })
    })
}
pub struct Session {
    id: String,
    inner: Arc<Mutex<Inner>>,
    cancel: Arc<Notify>,
    code: mpsc::Sender<String>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn update(inner: &mut Inner, id: &str, state: &str, error: Option<&str>) {
    if let Some(snapshot) = inner.history.iter_mut().find(|s| s.id == id)
        && !terminal(&snapshot.state)
    {
        snapshot.state = state.into();
        snapshot.error = error.map(str::to_owned);
    }
}

impl Session {
    fn claim(&self, code: String) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let Some(snapshot) = inner
            .history
            .iter_mut()
            .find(|s| s.id == self.id && s.state == "waiting")
        else {
            return false;
        };
        if self.code.try_send(code).is_err() {
            return false;
        }
        snapshot.state = "exchanging".into();
        snapshot.expires_at = now() + EXCHANGE_LIFETIME.as_secs();
        true
    }
    pub fn web_process_terminated(&self) {
        self.fail(Failure::Terminated);
    }

    /// Ends a waiting attempt with `failure`.
    fn fail(&self, failure: Failure) {
        let mut inner = self.inner.lock().unwrap();
        if inner
            .history
            .iter()
            .any(|s| s.id == self.id && s.state == "waiting")
        {
            let code = failure.code();
            mygs_library::log::line("sign-in", code);
            update(&mut inner, &self.id, "failed", Some(code));
            self.cancel.notify_one();
        }
    }

    pub fn cancel(&self) {
        update(&mut self.inner.lock().unwrap(), &self.id, "cancelled", None);
        self.cancel.notify_one();
    }
}

impl Manager {
    pub fn new() -> Self {
        Self::default()
    }

    /// The window is the app's; the account and the finish address are the host's
    /// (`store.sign-in`). `name` is the store's display name for the window title. `method`
    /// answers a store's `choose`: `web_page` (the window) or `browser_capture`.
    pub async fn start(
        &self,
        request: Requester,
        make_view: impl FnOnce(&str, PathBuf) -> Arc<dyn View>,
        data_home: &Path,
        store: String,
        name: String,
        method: &str,
    ) -> Result<Snapshot> {
        let _operation = self.operations.lock().await;
        ensure!(!self.inner.lock().unwrap().closed, "MyGS is closing");
        self.stop_running().await;
        let mut step = request(
            "store.sign-in",
            json!({"store": store, "input": {"input": "start"}}),
        )
        .await?;
        // A store that offers several ways answers `choose`.
        if step["step"] == "choose" {
            step = request(
                "store.sign-in",
                json!({"store": store, "input": {"input": "choose", "method": method}}),
            )
            .await?;
        }
        if step["step"] == "browser_capture" {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
            return self.start_capture(request, store, &step, &path, runtime);
        }
        let page = Arc::new(Page::from_step(&step)?);
        let profile = prepare_profile(&profile_directory(data_home)).map_err(|error| {
            mygs_library::log::line("desktop", &format!("sign-in browser profile: {error:#}"));
            anyhow::anyhow!(Failure::Open)
        })?;
        let authorize = authorizer(
            request,
            store,
            |finish_url| json!({"input": "web_page", "finish_url": finish_url}),
        );
        let id = Uuid::new_v4().simple().to_string();
        let view = make_view(&id, profile);
        let (snapshot, session) = self.begin(id, authorize, LOGIN_LIFETIME, Some(view.clone()))?;
        match view
            .open(session, page, format!("{} sign-in", title(&name)))
            .await
        {
            Ok(()) => {
                let valid = {
                    let inner = self.inner.lock().unwrap();
                    !inner.closed
                        && inner
                            .history
                            .iter()
                            .any(|s| s.id == snapshot.id && !terminal(&s.state))
                };
                if !valid {
                    view.close();
                    self.stop_running().await;
                    if let Some(code) = self.status(&snapshot.id)?.error {
                        anyhow::bail!(Failure::from_code(&code));
                    }
                    anyhow::bail!(Failure::Cancelled);
                }
            }
            Err(error) => {
                let failure = Failure::from_error(&error);
                mygs_library::log::line("sign-in", failure.code());
                update(
                    &mut self.inner.lock().unwrap(),
                    &snapshot.id,
                    "failed",
                    Some(failure.code()),
                );
                self.stop_running().await;
                anyhow::bail!(failure);
            }
        }
        Ok(snapshot)
    }

    /// A `browser_capture` step: an installed browser found on `path`, its profile under
    /// `runtime`. Fails at once with `sign-in-no-browser` when none is installed.
    fn start_capture(
        &self,
        request: Requester,
        store: String,
        step: &serde_json::Value,
        path: &std::ffi::OsStr,
        runtime: Option<PathBuf>,
    ) -> Result<Snapshot> {
        let target = browser_capture::Target::from_step(step)?;
        let Some(program) = browser_capture::find_browser(path) else {
            mygs_library::log::line("sign-in", Failure::NoBrowser.code());
            anyhow::bail!(Failure::NoBrowser);
        };
        let runtime = runtime
            .filter(|dir| dir.is_absolute())
            .ok_or(Failure::Open)?;
        let group = browser_capture::Group::default();
        let browser = group.clone();
        let start = Box::new(move |session: Arc<Session>| {
            Box::pin(async move {
                let limits = browser_capture::Limits::default();
                match browser_capture::capture(&program, &runtime, &target, limits, browser).await {
                    Ok(code) => {
                        session.claim(code);
                    }
                    Err(failure) => session.fail(failure),
                }
            }) as futures_util::future::BoxFuture<'static, ()>
        });
        let capture: Capture = (start, group);
        let authorize = authorizer(
            request,
            store,
            |code| json!({"input": "code", "code": code}),
        );
        let id = Uuid::new_v4().simple().to_string();
        let lifetime = browser_capture::LIFETIME;
        let (snapshot, _) = self.begin_with(id, authorize, lifetime, None, Some(capture))?;
        Ok(snapshot)
    }

    fn begin(
        &self,
        id: String,
        authorize: Authorizer,
        lifetime: Duration,
        view: Option<Arc<dyn View>>,
    ) -> Result<(Snapshot, Arc<Session>)> {
        self.begin_with(id, authorize, lifetime, view, None)
    }

    fn begin_with(
        &self,
        id: String,
        authorize: Authorizer,
        lifetime: Duration,
        view: Option<Arc<dyn View>>,
        capture: Option<Capture>,
    ) -> Result<(Snapshot, Arc<Session>)> {
        let (tx, rx) = mpsc::channel(1);
        let cancel = Arc::new(Notify::new());
        let snapshot = Snapshot {
            id: id.clone(),
            url: String::new(),
            state: "waiting".into(),
            expires_at: now() + lifetime.as_secs(),
            error: None,
            library_synced: false,
        };
        let session = Arc::new(Session {
            id: id.clone(),
            inner: self.inner.clone(),
            cancel: cancel.clone(),
            code: tx,
        });
        let mut inner = self.inner.lock().unwrap();
        ensure!(!inner.closed, "MyGS is closing");
        inner.history.push_back(snapshot.clone());
        while inner.history.len() > HISTORY_LIMIT {
            inner.history.pop_front();
        }
        inner.running = Some(Running {
            id,
            cancel,
            task: tokio::spawn(run(
                session.clone(),
                rx,
                authorize,
                lifetime,
                view.clone(),
                capture,
            )),
            view,
        });
        Ok((snapshot, session))
    }

    pub fn status(&self, id: &str) -> Result<Snapshot> {
        self.inner
            .lock()
            .unwrap()
            .history
            .iter()
            .find(|s| s.id == id)
            .cloned()
            .context("This sign-in attempt is no longer available")
    }
    pub async fn cancel(&self, id: &str) -> Result<Snapshot> {
        let _operation = self.operations.lock().await;
        let snapshot = self.status(id)?;
        if terminal(&snapshot.state) {
            return Ok(snapshot);
        }
        {
            let mut inner = self.inner.lock().unwrap();
            ensure!(
                inner.running.as_ref().is_some_and(|r| r.id == id),
                "This sign-in attempt is no longer active"
            );
            update(&mut inner, id, "cancelled", None);
        }
        self.stop_running().await;
        self.status(id)
    }
    async fn stop_running(&self) {
        let running = {
            let mut inner = self.inner.lock().unwrap();
            let running = inner.running.take();
            if let Some(running) = &running {
                update(&mut inner, &running.id, "cancelled", None);
            }
            running
        };
        if let Some(running) = running {
            running.cancel.notify_one();
            let _ = running.task.await;
            if let Some(view) = running.view {
                view.close();
            }
        }
    }
    pub async fn cancel_active(&self) {
        let _operation = self.operations.lock().await;
        self.stop_running().await;
    }
    pub fn shutdown(&self) {
        let running = {
            let mut inner = self.inner.lock().unwrap();
            inner.closed = true;
            let running = inner.running.take();
            if let Some(running) = &running {
                update(&mut inner, &running.id, "cancelled", None);
            }
            running
        };
        if let Some(running) = running {
            running.task.abort();
            if let Some(view) = running.view {
                view.close();
            }
        }
    }
}

/// The sign-in browser's profile (cookies, storage, history), apart from the app's web view.
fn profile_directory(data_home: &Path) -> PathBuf {
    data_home
        .join(mygs_library::layout::DESKTOP_DATA)
        .join("sign-in-browser")
}

/// Creates the profile folder without following links and keeps it 0700.
fn prepare_profile(path: &Path) -> Result<PathBuf> {
    let folder = mygs_runners::create_directory_no_symlinks(path)?;
    folder.set_permissions(std::fs::Permissions::from_mode(0o700))?;
    Ok(path.to_owned())
}

async fn run(
    session: Arc<Session>,
    mut codes: mpsc::Receiver<String>,
    authorize: Authorizer,
    lifetime: Duration,
    view: Option<Arc<dyn View>>,
    capture: Option<Capture>,
) {
    let closer = CloseView(view);
    let _capture =
        capture.map(|(start, group)| StopCapture(tokio::spawn(start(session.clone())), group));
    let code = tokio::select! {
        biased;
        _ = session.cancel.notified() => return,
        _ = tokio::time::sleep(lifetime) => {
            update(&mut session.inner.lock().unwrap(), &session.id, "expired", Some(Failure::Expired.code()));
            return;
        },
        code = codes.recv() => match code { Some(code) => code, None => return },
    };
    // All code handling is native. Close the remote view immediately after the
    // one-use return and leave the main MyGS view displaying Connecting account.
    if let Some(view) = &closer.0 {
        view.close();
    }
    let outcome = tokio::select! {
        biased;
        _ = session.cancel.notified() => return,
        result = tokio::time::timeout(EXCHANGE_LIFETIME, authorize(code)) => result.ok(),
    };
    let (state, error) = match outcome {
        Some(Outcome::Connected) => ("connected", None),
        Some(Outcome::Failed) => ("failed", Some(Failure::Exchange.code())),
        None => ("failed", Some(Failure::Timeout.code())),
    };
    update(
        &mut session.inner.lock().unwrap(),
        &session.id,
        state,
        error,
    );
}

/// The window title's store name: printable and short.
fn title(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(48).collect();
    if name.trim().is_empty() {
        "Store".into()
    } else {
        name
    }
}
/// The page's finish address (`Page::finish`), with any query.
fn is_finish_address(page: &Page, url: &Url) -> bool {
    url.scheme() == page.finish.scheme()
        && url.host_str() == page.finish.host_str()
        && url.port_or_known_default() == page.finish.port_or_known_default()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == page.finish.path()
        && url.fragment().is_none()
}
/// The finish address handed to the host, which reads its result. Bounded and printable.
fn finish_address(page: &Page, url: &Url) -> Option<String> {
    let text = url.as_str();
    (is_finish_address(page, url)
        && url.query().is_some_and(|q| !q.is_empty())
        && text.len() <= 8192
        && !text.chars().any(char::is_control))
    .then(|| text.to_owned())
}
fn is_cancel_url(url: &Url, id: &str) -> bool {
    url.scheme() == CANCEL_SCHEME
        && url.host_str() == Some(id)
        && matches!(url.path(), "" | "/")
        && url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}
/// Epic's JSON redirect page on one of the page's own origins.
fn is_json_return(page: &Page, url: &Url) -> bool {
    is_own_origin(page, url) && url.path() == JSON_RETURN_PATH
}
/// One of the page's own origins, exactly: HTTPS, port 443, no credentials.
fn is_own_origin(page: &Page, url: &Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url
            .host_str()
            .is_some_and(|host| page.origins.iter().any(|o| *o == format!("https://{host}")))
}
pub fn window_user_agent(provider_popup: bool) -> &'static str {
    if provider_popup {
        POPUP_USER_AGENT
    } else {
        USER_AGENT
    }
}
/// Whether a window.open from the sign-in may open a provider popup: plain HTTPS on one of
/// the page's popup domains (exact or subdomain), or `about:blank` that the provider
/// navigates afterwards. Stricter than `allowed_navigation`.
fn provider_popup_allowed(page: &Page, url: &Url) -> bool {
    if url.scheme() == "about" {
        return url.as_str() == "about:blank";
    }
    allowed_navigation(page, url)
        && url.host_str().is_some_and(|host| {
            page.popup_domains.iter().any(|domain| {
                host == domain
                    || host
                        .strip_suffix(domain.as_str())
                        .is_some_and(|rest| rest.ends_with('.'))
            })
        })
}
enum Navigation {
    Cancel,
    /// The finish address; carries it when it is valid.
    Return(Option<String>),
    Allow,
    Block,
}
fn navigation(page: &Page, url: &Url, session_id: &str) -> Navigation {
    if is_cancel_url(url, session_id) {
        Navigation::Cancel
    } else if is_finish_address(page, url) {
        Navigation::Return(finish_address(page, url))
    } else if allowed_navigation(page, url) {
        Navigation::Allow
    } else {
        Navigation::Block
    }
}
/// The page's own origins always; any public HTTPS host when the page allows it. Local
/// services, addresses, credentials and other schemes never.
fn allowed_navigation(page: &Page, url: &Url) -> bool {
    if url.scheme() == "about" {
        return url.as_str() == "about:blank";
    }
    if url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    let Some(url::Host::Domain(host)) = url.host() else {
        return false;
    };
    // SSO providers redirect through additional domains (for example Google's
    // YouTube cookie handoff). A brand allowlist silently breaks those flows.
    // These windows have no MyGS permissions; permit normal HTTPS browsing while
    // keeping local services and privileged schemes inaccessible.
    // URL parsing preserves an absolute DNS name's terminal dot. This
    // checks names only, not the addresses returned by DNS.
    let host = host.trim_end_matches('.');
    let public = host != "localhost"
        && !host.ends_with(".localhost")
        && !host.ends_with(".local")
        && !host.ends_with(".internal")
        && !host.split('.').any(str::is_empty)
        && host.contains('.');
    public && (page.public_https || is_own_origin(page, url))
}
/// A return helper with the page's finish address in place of `FINISH`.
fn return_script(script: &str, page: &Page) -> String {
    script.replace(
        "FINISH",
        &serde_json::to_string(page.finish.as_str()).unwrap_or_else(|_| "\"\"".into()),
    )
}

/// Epic's provider continuation helper (see the module doc).
const SSO_RETURN_SCRIPT: &str = r#"(() => {
  fetch('/id/api/redirect?clientId=34a02cf8f4414e29b15921876da36f9a&responseType=code', {
    credentials: 'same-origin', cache: 'no-store', redirect: 'error'
  }).then(response => response.ok ? response.json() : null).then(value => {
    if (value && typeof value.authorizationCode === 'string' && value.authorizationCode.length > 0 && value.authorizationCode.length <= 4096) {
      window.location.replace(FINISH + '?code=' + encodeURIComponent(value.authorizationCode));
    }
  }).catch(() => {});
})();"#;

/// Epic's JSON redirect helper (see the module doc).
const JSON_RETURN_SCRIPT: &str = r#"(() => {
  try {
    const value = JSON.parse(document.body.innerText);
    if (typeof value.authorizationCode === 'string' && value.authorizationCode.length > 0 && value.authorizationCode.length <= 4096) {
      window.location.replace(FINISH + '?code=' + encodeURIComponent(value.authorizationCode));
    }
  } catch (_) {}
})();"#;

impl Session {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn navigate(&self, page: &Page, url: &Url) -> bool {
        match navigation(page, url, &self.id) {
            Navigation::Cancel => self.cancel(),
            Navigation::Return(Some(finish)) => {
                self.claim(finish);
            }
            Navigation::Allow => return true,
            Navigation::Block | Navigation::Return(None) => {}
        }
        false
    }

    fn intercept(&self, page: &Page, url: &Url) -> bool {
        if !is_finish_address(page, url) {
            return false;
        }
        if let Some(finish) = finish_address(page, url) {
            self.claim(finish);
        }
        true
    }
    pub fn popup(&self, page: &Page, url: &Url) -> bool {
        !self.intercept(page, url)
            && provider_popup_allowed(page, url)
            && self
                .inner
                .lock()
                .unwrap()
                .history
                .iter()
                .any(|s| s.id == self.id && s.state == "waiting")
    }

    pub fn page_load(
        &self,
        page: &Page,
        url: &Url,
        finished: bool,
        provider: bool,
    ) -> Option<String> {
        if self.intercept(page, url) || !finished {
            None
        } else if is_json_return(page, url) {
            Some(return_script(JSON_RETURN_SCRIPT, page))
        } else if provider && is_own_origin(page, url) {
            Some(return_script(SSO_RETURN_SCRIPT, page))
        } else {
            None
        }
    }

    pub fn initialization_script(&self) -> String {
        let cancel_url = format!("{CANCEL_SCHEME}://{}", self.id);
        format!(
            r#"if (window.top === window) {{ document.addEventListener('keydown', function(e) {{ if (e.key === 'Escape') {{ e.preventDefault(); window.location.href = {}; }} }}, true); }}"#,
            serde_json::to_string(&cancel_url).unwrap()
        )
    }
}

pub struct Window<F> {
    manager: Manager,
    make_view: F,
}
impl<F: Fn(&str, PathBuf) -> Arc<dyn View>> Window<F> {
    pub fn new(make_view: F) -> Self {
        Self {
            manager: Manager::new(),
            make_view,
        }
    }
}

impl<F: Fn(&str, PathBuf) -> Arc<dyn View> + Send + Sync> crate::bridge::WebSignIn for Window<F> {
    fn start(
        &self,
        request: Requester,
        store: String,
        name: String,
        method: String,
    ) -> futures_util::future::BoxFuture<'_, Result<serde_json::Value>> {
        Box::pin(async move {
            let snapshot = self
                .manager
                .start(
                    request,
                    &self.make_view,
                    mygs_library::home::get().data()?,
                    store,
                    name,
                    &method,
                )
                .await?;
            Ok(serde_json::to_value(snapshot)?)
        })
    }
    fn status(&self, id: &str) -> Result<serde_json::Value> {
        Ok(serde_json::to_value(self.manager.status(id)?)?)
    }
    fn cancel<'a>(
        &'a self,
        id: &'a str,
    ) -> futures_util::future::BoxFuture<'a, Result<serde_json::Value>> {
        Box::pin(async move { Ok(serde_json::to_value(self.manager.cancel(id).await?)?) })
    }
    fn cancel_active(&self) -> futures_util::future::BoxFuture<'_, ()> {
        Box::pin(self.manager.cancel_active())
    }
    fn shutdown(&self) {
        self.manager.shutdown();
    }
}

#[cfg(test)]
mod tests;
