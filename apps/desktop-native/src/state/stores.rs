//! Accounts of every store the host lists (`lib/state/stores.ts`, `lib/stores.ts`,
//! `lib/accounts.ts`, `lib/signIn.ts`): the store list, each store's account, library size
//! and page (for the actions offered instead of signing in), one sign-in at a time driven
//! by the store's steps, the web sign-in window, sign-out and library syncs. Nothing here
//! names a store; a store is its `store.list` entry. Every call is the web app's operation
//! with the web app's payload; the screen runs the requests and hands the replies back.
use crate::i18n::{self, tr, tr_with};
use crate::state::devices::ago_ms;
use crate::state::launch::Failure;
use mygs_bridge::sign_in_helper::Failure as HelperFailure;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub fn expired() -> &'static str {
    tr("Sign-in expired. Try again.")
}
pub fn failed() -> &'static str {
    tr("Sign-in failed. Try again.")
}
/// The page button a store offers instead of signing in (its own app, for example).
pub const ALTERNATIVE: &str = "sign_in.alternative";
pub const SIGN_OUT: &str = "sign-out";

/// One store as the host lists it (`StoreEntry`).
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    /// The asset path the host names, for example `/sources/steam.svg`.
    pub icon: String,
    /// The library `source` of this store's games.
    pub source: String,
    pub supported: Vec<String>,
    /// Why the store did not start on the host; it stays listed with this error.
    pub error: String,
}

impl Entry {
    fn from(value: &Value) -> Option<Self> {
        let identity = &value["identity"];
        let id = identity["id"].as_str().filter(|id| !id.is_empty())?;
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        Some(Self {
            id: id.to_owned(),
            name: identity["name"].as_str().unwrap_or(id).to_owned(),
            icon: text(&identity["icon"]),
            source: text(&value["source"]),
            supported: value["capabilities"]["supported"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            error: text(&value["error"]),
        })
    }

    pub fn supports(&self, capability: &str) -> bool {
        self.supported.iter().any(|c| c == capability)
    }

    /// The logo's file stem (`/sources/epicgames.svg` is `epicgames`), for `source_logo`.
    pub fn logo(&self) -> &str {
        let file = self.icon.rsplit('/').next().unwrap_or_default();
        file.split('.').next().unwrap_or_default()
    }
}

/// What a reply belongs to.
#[derive(Clone, Debug, PartialEq)]
pub enum Then {
    List,
    Account(String),
    Library(String),
    Page(String),
    /// A `store.sign-in` answer for the sign-in of this revision.
    Step(String, u64),
    /// A reply nothing waits for (a cancel sent to the store or the window).
    Ignore,
    WebStarted(u64),
    WebStatus(u64),
    /// The account read after the web window connected.
    WebAccount(String, u64),
    Sync(String),
    SignedOut(String),
    Action(String, String),
}

/// One bridge call.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub op: &'static str,
    pub payload: Value,
    pub then: Then,
}

fn request(op: &'static str, payload: Value, then: Then) -> Request {
    Request { op, payload, then }
}

/// What a reply leads to.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    pub requests: Vec<Request>,
    /// The host catalogue changed: read the library again.
    pub refresh: bool,
    /// A store action's own message, for the title bar's status line.
    pub status: Option<String>,
    /// The web window connected: bring the app's window back.
    pub show_window: bool,
}

/// What waits on the store: the screen polls it while it is `Some`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Poll {
    /// A QR code or a confirmation elsewhere (`continue` every 1.5 s).
    Step,
    /// The web window (`store.web-sign-in.status` every second).
    Web,
}

/// One sign-in (`SignInState`). It never holds a password: the dialog's fields send it once.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SignIn {
    pub store: String,
    /// The store's current step; `None` before the first answer or once stopped.
    pub step: Option<Value>,
    /// The methods the store offered; the first one starts, the others are switches.
    pub methods: Vec<String>,
    pub busy: bool,
    pub error: String,
    /// The web window's attempt, once opened (`{id, state, expires_at, error}`).
    pub web: Option<Value>,
    pub noticed: bool,
    /// The owner asked for the window (or no browser was found): open it with its page.
    pub open_window: bool,
}

impl SignIn {
    fn step_is(&self, name: &str) -> bool {
        self.step.as_ref().is_some_and(|s| s["step"] == name)
    }
}

fn terminal_web(state: &Value) -> bool {
    !matches!(state.as_str(), Some("waiting" | "exchanging"))
}

fn message(error: &Value) -> String {
    Failure::from_error(error).message
}

/// A store read whose failure its card shows.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Read {
    Account(String),
    Library(String),
}

/// The accounts of every listed store and the one sign-in.
#[derive(Clone, Debug, Default)]
pub struct Stores {
    pub entries: Vec<Entry>,
    pub accounts: HashMap<String, Value>,
    /// Games each store's library lists.
    pub libraries: HashMap<String, usize>,
    /// Each store's page description (`page.get`).
    pub pages: HashMap<String, Value>,
    pub errors: HashMap<String, String>,
    /// The stores whose error is that of a library sync.
    pub sync_failed: HashSet<String>,
    /// Why the last account or library read failed, until that read works again.
    unread: HashMap<Read, String>,
    pub busy: HashSet<String>,
    pub syncing: HashSet<String>,
    pub loading: bool,
    pub loaded: bool,
    /// The last account change, for the title bar's status line.
    pub notice: String,
    pub sign_in: Option<SignIn>,
    revision: u64,
}

impl Stores {
    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    fn name(&self, id: &str) -> String {
        self.entry(id)
            .map_or_else(|| id.to_owned(), |e| e.name.clone())
    }

    /// `load`: the list, then each store's account, library and page.
    pub fn load(&mut self) -> Vec<Request> {
        if self.loading {
            return Vec::new();
        }
        self.loading = true;
        vec![request("store.list", json!({}), Then::List)]
    }

    /// `loadStore`: one store's account and library.
    fn load_store(id: &str) -> [Request; 2] {
        [
            request(
                "store.account",
                json!({"store": id}),
                Then::Account(id.to_owned()),
            ),
            request(
                "store.library",
                json!({"store": id}),
                Then::Library(id.to_owned()),
            ),
        ]
    }

    /// Whether a saved session is still connecting: its account is soon another one.
    pub fn connecting(&self) -> bool {
        self.accounts.values().any(|a| a["waiting"] == true)
    }

    /// `loadAccounts`: every store's account again (the stores first, when not read yet).
    pub fn reload_accounts(&mut self) -> Vec<Request> {
        if !self.loaded {
            return self.load();
        }
        let mut reads = Vec::new();
        for entry in &self.entries {
            let [account, library] = Self::load_store(&entry.id);
            reads.push(account);
            // A library is read again only to replace the error of its last read.
            if self.unread.contains_key(&Read::Library(entry.id.clone())) {
                reads.push(library);
            }
        }
        reads
    }

    fn page_target(id: &str) -> Value {
        json!({"hostId": "local", "store": id})
    }

    /// One store's library sync; the catalogue is read again after it, failed or not.
    fn sync(&mut self, id: &str, automatic: bool) -> Request {
        self.syncing.insert(id.to_owned());
        let payload = if automatic {
            json!({"store": id, "automatic": true})
        } else {
            json!({"store": id})
        };
        request("store.sync", payload, Then::Sync(id.to_owned()))
    }

    /// The title bar's Refresh: every connected store syncs its library.
    pub fn sync_connected(&mut self) -> Vec<Request> {
        let connected: Vec<String> = self
            .entries
            .iter()
            .map(|e| e.id.clone())
            .filter(|id| {
                self.accounts
                    .get(id)
                    .is_some_and(|a| a["state"] == "connected")
            })
            .collect();
        connected.iter().map(|id| self.sync(id, false)).collect()
    }

    /// The stores with accounts, in the host's order (`accountStores`).
    pub fn account_stores(&self) -> Vec<&Entry> {
        self.entries
            .iter()
            .filter(|e| e.supports("account"))
            .collect()
    }

    /// The store's actions offered instead of signing in (`signInAlternatives`).
    pub fn alternatives(&self, id: &str) -> Vec<MenuItem> {
        let Some(page) = self.pages.get(id) else {
            return Vec::new();
        };
        page["sections"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| s["surface"] == "menu")
            .flat_map(|s| s["items"].as_array().into_iter().flatten())
            .filter(|item| {
                item["kind"] == "button"
                    && item["id"] == ALTERNATIVE
                    && item["disabled_reason"].is_null()
                    && item["launch"] != true
                    && item["job"] != true
            })
            .map(|item| MenuItem {
                id: ALTERNATIVE.to_owned(),
                label: item["label"].as_str().unwrap_or_default().to_owned(),
                danger: false,
            })
            .collect()
    }

    /// The open sign-in's attempt; replies of an older one are dropped.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn current(&self, revision: u64) -> bool {
        revision == self.revision
    }

    /// Sends one input to the store of the open sign-in.
    fn send(&mut self, input: Value) -> Vec<Request> {
        let revision = self.revision;
        let Some(signin) = self.sign_in.as_mut() else {
            return Vec::new();
        };
        signin.busy = true;
        signin.error.clear();
        let store = signin.store.clone();
        vec![request(
            "store.sign-in",
            json!({"store": store, "input": input}),
            Then::Step(store, revision),
        )]
    }

    fn cancel_on_store(store: &str) -> Request {
        request(
            "store.sign-in",
            json!({"store": store, "input": {"input": "cancel"}}),
            Then::Ignore,
        )
    }

    /// `beginSignIn`: a new attempt replaces any other.
    pub fn begin_sign_in(&mut self, id: &str) -> Vec<Request> {
        self.revision += 1;
        self.notice.clear();
        self.sign_in = Some(SignIn {
            store: id.to_owned(),
            ..SignIn::default()
        });
        self.send(json!({"input": "start"}))
    }

    /// The notice's Continue (`accept`).
    pub fn accept(&mut self) -> Vec<Request> {
        let Some(signin) = self.sign_in.as_mut().filter(|s| s.step_is("notice")) else {
            return Vec::new();
        };
        let version = signin
            .step
            .as_ref()
            .map_or(Value::Null, |s| s["version"].clone());
        signin.noticed = true;
        self.send(json!({"input": "accept", "version": version}))
    }

    /// A method switch (`chooseMethod`).
    pub fn choose(&mut self, method: &str) -> Vec<Request> {
        self.send(json!({"input": "choose", "method": method}))
    }

    /// The password form; the password goes into this one request and is kept nowhere.
    pub fn password(&mut self, username: &str, password: &str) -> Vec<Request> {
        self.send(json!({"input": "password", "username": username.trim(), "password": password}))
    }

    pub fn code(&mut self, code: &str) -> Vec<Request> {
        let code = code.trim();
        if code.is_empty() {
            return Vec::new();
        }
        self.send(json!({"input": "code", "code": code}))
    }

    /// What waits on the store, if anything (`poll`, `pollWeb`).
    pub fn poll_due(&self) -> Option<Poll> {
        let signin = self.sign_in.as_ref().filter(|s| !s.busy)?;
        if signin
            .web
            .as_ref()
            .is_some_and(|w| !terminal_web(&w["state"]))
        {
            return Some(Poll::Web);
        }
        (signin.step_is("qr") || signin.step_is("waiting")).then_some(Poll::Step)
    }

    /// One poll of what waits.
    pub fn poll(&mut self) -> Vec<Request> {
        match self.poll_due() {
            Some(Poll::Step) => self.send(json!({"input": "continue"})),
            Some(Poll::Web) => {
                let id = self
                    .sign_in
                    .as_ref()
                    .and_then(|s| s.web.as_ref())
                    .map(|w| w["id"].clone());
                vec![request(
                    "store.web-sign-in.status",
                    json!({"id": id}),
                    Then::WebStatus(self.revision),
                )]
            }
            None => Vec::new(),
        }
    }

    /// Opens the store's sign-in page in its window (`openWebPage`).
    pub fn open_web(&mut self) -> Vec<Request> {
        self.start_web("web_page")
    }

    /// Leaves the driven browser for the window: stops the capture, then the store's page
    /// opens in the window as soon as the store answers.
    pub fn use_window(&mut self) -> Vec<Request> {
        let Some(signin) = self.sign_in.as_mut() else {
            return Vec::new();
        };
        let mut requests = Vec::new();
        if let Some(web) = signin.web.take().filter(|w| !terminal_web(&w["state"])) {
            requests.push(request(
                "store.web-sign-in.cancel",
                json!({"id": web["id"]}),
                Then::Ignore,
            ));
        }
        signin.open_window = true;
        requests.extend(self.choose("web_page"));
        requests
    }

    /// Drives the browser again after a capture ended without the account.
    pub fn retry_capture(&mut self) -> Vec<Request> {
        self.start_web("browser_capture")
    }

    /// Starts the helper: its window (`web_page`) or a driven browser (`browser_capture`).
    fn start_web(&mut self, method: &str) -> Vec<Request> {
        let revision = self.revision;
        let Some(signin) = self.sign_in.as_mut().filter(|s| !s.busy) else {
            return Vec::new();
        };
        signin.busy = true;
        signin.error.clear();
        let store = signin.store.clone();
        let name = self.name(&store);
        let mut payload = json!({"store": store, "name": name});
        if method != "web_page" {
            payload["method"] = json!(method);
        }
        vec![request(
            "store.web-sign-in.start",
            payload,
            Then::WebStarted(revision),
        )]
    }

    /// `cancelSignIn`: stops the attempt on the store and closes its window; the account
    /// stays as it was.
    pub fn cancel_sign_in(&mut self) -> Vec<Request> {
        self.revision += 1;
        let Some(signin) = self.sign_in.take() else {
            return Vec::new();
        };
        let mut requests = Vec::new();
        if let Some(web) = signin.web.filter(|w| !terminal_web(&w["state"])) {
            requests.push(request(
                "store.web-sign-in.cancel",
                json!({"id": web["id"]}),
                Then::Ignore,
            ));
        }
        requests.push(Self::cancel_on_store(&signin.store));
        requests
    }

    fn set_error(&mut self, id: &str, error: String) {
        self.errors.insert(id.to_owned(), error);
        self.sync_failed.remove(id);
    }

    fn clear_error(&mut self, id: &str) {
        self.set_error(id, String::new());
        self.unread.remove(&Read::Account(id.to_owned()));
        self.unread.remove(&Read::Library(id.to_owned()));
    }

    /// What the store's card says went wrong.
    pub fn error(&self, id: &str) -> &str {
        let unread = |read: Read| self.unread.get(&read).map(String::as_str);
        self.errors
            .get(id)
            .map(String::as_str)
            .filter(|error| !error.is_empty())
            .or_else(|| unread(Read::Account(id.to_owned())))
            .or_else(|| unread(Read::Library(id.to_owned())))
            .unwrap_or_default()
    }

    /// Sign out after the owner confirmed it (`signOut`); an open sign-in of it stops first.
    pub fn sign_out(&mut self, id: &str) -> Vec<Request> {
        if self.busy.contains(id) {
            return Vec::new();
        }
        self.busy.insert(id.to_owned());
        self.clear_error(id);
        self.notice.clear();
        let mut requests = Vec::new();
        if self.sign_in.as_ref().is_some_and(|s| s.store == id) {
            requests.extend(self.cancel_sign_in());
        }
        requests.push(request(
            "store.sign-out",
            json!({"store": id}),
            Then::SignedOut(id.to_owned()),
        ));
        requests
    }

    /// A page button of the store (`runAction`), for example its alternative to signing in.
    pub fn run_action(&mut self, id: &str, item: &str) -> Vec<Request> {
        let mut payload = Self::page_target(id);
        payload["item"] = json!(item);
        vec![request(
            "page.run",
            payload,
            Then::Action(id.to_owned(), item.to_owned()),
        )]
    }

    /// A finished sign-in: the account is shown; a connected one syncs its library.
    fn finish(&mut self, id: &str, account: Value, out: &mut Outcome) {
        self.sign_in = None;
        let connected = account["state"] == "connected";
        self.accounts.insert(id.to_owned(), account);
        if connected {
            self.notice = tr_with("{name} account connected", &[("name", &self.name(id))]);
            out.requests.push(self.sync(id, true));
        }
    }

    /// Shows a step, answers a choice itself (the first method), and notes an expired QR.
    fn show(&mut self, id: &str, step: Value, now_secs: f64, out: &mut Outcome) {
        if step["step"] == "done" {
            return self.finish(id, step["account"].clone(), out);
        }
        let Some(signin) = self.sign_in.as_mut() else {
            return;
        };
        if step["step"] == "choose" {
            signin.methods = step["methods"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            if let Some(first) = signin.methods.first().cloned() {
                out.requests.extend(self.choose(&first));
            }
            return;
        }
        let over =
            step["step"] == "qr" && step["expires_at"].as_f64().is_some_and(|at| at <= now_secs);
        if over {
            signin.step = None;
            signin.error = expired().to_owned();
            out.requests.push(Self::cancel_on_store(id));
            return;
        }
        // A driven browser starts at once; the window opens at once when it was asked for.
        let start = match step["step"].as_str() {
            Some("browser_capture") => Some("browser_capture"),
            Some("web_page") if std::mem::take(&mut signin.open_window) => Some("web_page"),
            _ => None,
        };
        signin.step = Some(step);
        if let Some(method) = start {
            out.requests.extend(self.start_web(method));
        }
    }

    /// A reply to one of the requests above. `now_secs` checks a QR code's expiry.
    pub fn reply(&mut self, then: Then, result: Result<Value, Value>, now_secs: f64) -> Outcome {
        let mut out = Outcome::default();
        match (then, result) {
            (Then::List, Ok(reply)) => {
                self.loading = false;
                self.loaded = true;
                self.entries = reply["stores"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Entry::from)
                    .collect();
                for entry in self.entries.clone() {
                    if !entry.error.is_empty() {
                        self.set_error(&entry.id, entry.error.clone());
                    }
                    self.errors.entry(entry.id.clone()).or_default();
                    out.requests.extend(Self::load_store(&entry.id));
                    out.requests.push(request(
                        "page.get",
                        Self::page_target(&entry.id),
                        Then::Page(entry.id.clone()),
                    ));
                }
            }
            (Then::List, Err(error)) => {
                self.loading = false;
                self.notice = message(&error);
            }
            (Then::Account(id), Ok(account)) => {
                self.unread.remove(&Read::Account(id.clone()));
                self.accounts.insert(id, account);
            }
            (Then::Library(id), Ok(games)) => {
                self.unread.remove(&Read::Library(id.clone()));
                self.libraries
                    .insert(id, games.as_array().map_or(0, Vec::len));
            }
            (Then::Account(id), Err(error)) => {
                self.unread.insert(Read::Account(id), message(&error));
            }
            (Then::Library(id), Err(error)) => {
                self.unread.insert(Read::Library(id), message(&error));
            }
            (Then::Page(id), Ok(reply)) => {
                if let Some(page) = page_of(&reply) {
                    self.pages.insert(id, page);
                }
            }
            (Then::Ignore, Err(error)) => {
                let failure = Failure::from_error(&error);
                mygs_library::log::line(
                    "native",
                    &format!(
                        "unawaited call failed code={} message={}",
                        failure.code.as_deref().unwrap_or("none"),
                        failure.message
                    ),
                );
            }
            (Then::Page(_) | Then::Ignore, _) => {}
            (Then::Step(id, revision), result) => {
                if !self.current(revision) {
                    // A reply after Cancel: the attempt it started is dropped too.
                    if result.as_ref().is_ok_and(|s| s["step"] != "done") {
                        out.requests.push(Self::cancel_on_store(&id));
                    }
                    return out;
                }
                if let Some(signin) = self.sign_in.as_mut() {
                    signin.busy = false;
                }
                match result {
                    Ok(step) => self.show(&id, step, now_secs, &mut out),
                    Err(error) => {
                        if let Some(signin) = self.sign_in.as_mut() {
                            signin.error = message(&error);
                            // A failed poll ended the attempt on the store: stop polling and
                            // offer Try again. `busy` means the attempt still runs.
                            if (signin.step_is("qr") || signin.step_is("waiting"))
                                && error["code"] != "busy"
                            {
                                signin.step = None;
                            }
                        }
                    }
                }
            }
            (Then::WebStarted(revision), result) => {
                if !self.current(revision) || self.sign_in.is_none() {
                    if let Ok(web) = result {
                        out.requests.push(request(
                            "store.web-sign-in.cancel",
                            json!({"id": web["id"]}),
                            Then::Ignore,
                        ));
                    }
                    return out;
                }
                let signin = self.sign_in.as_mut().expect("checked above");
                signin.busy = false;
                match result {
                    Ok(web) => signin.web = Some(web),
                    // No browser to drive: the store's page opens in the window instead.
                    Err(error)
                        if error["code"] == HelperFailure::NoBrowser.code()
                            && signin.step_is("browser_capture") =>
                    {
                        signin.open_window = true;
                        out.requests.extend(self.choose("web_page"));
                    }
                    Err(error) => signin.error = message(&error),
                }
            }
            (Then::WebStatus(revision), result) => {
                if !self.current(revision) {
                    return out;
                }
                let Some(signin) = self.sign_in.as_mut() else {
                    return out;
                };
                match result {
                    Ok(web) if !terminal_web(&web["state"]) => signin.web = Some(web),
                    Ok(web) if web["state"] == "connected" => {
                        signin.web = Some(web);
                        let store = signin.store.clone();
                        out.requests.push(request(
                            "store.account",
                            json!({"store": store}),
                            Then::WebAccount(store.clone(), revision),
                        ));
                    }
                    Ok(web) => {
                        signin.web = None;
                        if web["state"] != "cancelled" {
                            signin.error = match web["error"].as_str() {
                                Some(error) if !error.is_empty() => error.to_owned(),
                                _ if web["state"] == "expired" => expired().to_owned(),
                                _ => failed().to_owned(),
                            };
                        }
                    }
                    Err(error) => {
                        signin.web = None;
                        signin.error = message(&error);
                    }
                }
            }
            (Then::WebAccount(id, revision), result) => {
                if !self.current(revision) {
                    return out;
                }
                match result {
                    Ok(account) => {
                        self.finish(&id, account, &mut out);
                        out.show_window = true;
                    }
                    Err(error) => {
                        if let Some(signin) = self.sign_in.as_mut() {
                            signin.web = None;
                            signin.error = message(&error);
                        }
                    }
                }
            }
            (Then::Sync(id), result) => {
                self.syncing.remove(&id);
                match result {
                    Ok(_) if self.sync_failed.contains(&id) => self.set_error(&id, String::new()),
                    Ok(_) => {}
                    Err(cause) => {
                        self.set_error(&id, message(&cause));
                        self.sync_failed.insert(id.clone());
                    }
                }
                out.requests.extend(Self::load_store(&id));
                out.refresh = true;
            }
            (Then::SignedOut(id), result) => {
                self.busy.remove(&id);
                match result {
                    Ok(_) => {
                        out.requests.extend(Self::load_store(&id));
                        out.refresh = true;
                        self.notice =
                            tr_with("{name} account disconnected", &[("name", &self.name(&id))]);
                    }
                    Err(error) => {
                        self.set_error(&id, message(&error));
                    }
                }
            }
            (Then::Action(id, item), result) => match result {
                Ok(reply) => {
                    if let Some(page) = page_of(&reply) {
                        self.pages.insert(id.clone(), page);
                    }
                    if item == ALTERNATIVE {
                        self.clear_error(&id);
                    }
                    out.status = reply["message"]
                        .as_str()
                        .filter(|m| !m.is_empty())
                        .map(|m| m.chars().take(200).collect());
                }
                Err(error) if item == ALTERNATIVE => {
                    self.set_error(&id, message(&error));
                }
                Err(_) => {}
            },
        }
        out
    }

    /// Every card of Settings › Accounts (`accountView` for each account store).
    pub fn account_views(&self) -> Vec<AccountView> {
        self.account_stores()
            .into_iter()
            .map(|entry| {
                let id = &entry.id;
                account_view(AccountInput {
                    entry,
                    account: self.accounts.get(id),
                    games: self.libraries.get(id).copied().unwrap_or_default(),
                    signing_in: self.sign_in.as_ref().is_some_and(|s| &s.store == id),
                    busy: self.busy.contains(id),
                    loading: self.loading,
                    error: self.error(id),
                    sync_failed: self.sync_failed.contains(id),
                    alternatives: self.alternatives(id),
                })
            })
            .collect()
    }
}

/// `pageOf`: a reply's page, whether it is the page or carries it.
fn page_of(reply: &Value) -> Option<Value> {
    if reply["sections"].is_array() {
        return Some(reply.clone());
    }
    reply["page"].is_object().then(|| reply["page"].clone())
}

/// An item of an account's menu: `sign-out`, or a store action offered instead.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuItem {
    pub id: String,
    pub label: String,
    pub danger: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Connected,
    Connecting,
    SignedOut,
    NeedsSignIn,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Connected => tr("Connected"),
            Status::Connecting => tr("Connecting"),
            Status::SignedOut => tr("Signed out"),
            Status::NeedsSignIn => tr("Needs sign-in"),
        }
    }
}

/// What one account card shows (`AccountView`).
#[derive(Clone, Debug, PartialEq)]
pub struct AccountView {
    pub store: String,
    pub store_name: String,
    pub logo: String,
    pub title: String,
    pub signed_in: bool,
    pub waiting: bool,
    pub status: Status,
    /// Connect, the card's one button; none once signed in.
    pub connect: bool,
    pub connect_disabled: bool,
    pub menu: Vec<MenuItem>,
    pub games: Option<usize>,
    pub synced_at: Option<f64>,
    /// A local `data:` picture; empty shows initials.
    pub avatar: String,
    pub problem: String,
    pub problem_detail: String,
}

pub struct AccountInput<'a> {
    pub entry: &'a Entry,
    pub account: Option<&'a Value>,
    pub games: usize,
    pub signing_in: bool,
    pub busy: bool,
    pub loading: bool,
    pub error: &'a str,
    pub sync_failed: bool,
    pub alternatives: Vec<MenuItem>,
}

/// `safeArtwork`: only a local raster data URL is shown.
fn safe_artwork(value: &Value) -> String {
    let text = value.as_str().unwrap_or_default();
    let safe = ["png", "jpeg", "webp", "avif"]
        .iter()
        .any(|kind| text.starts_with(&format!("data:image/{kind};base64,")));
    if safe { text.to_owned() } else { String::new() }
}

/// The store knows an account, also one whose session ran out.
pub fn is_signed_in(account: &Value) -> bool {
    let named = account["name"]
        .as_str()
        .is_some_and(|name| !name.trim().is_empty());
    match account["state"].as_str() {
        Some("connected" | "offline" | "expired") => true,
        Some("unavailable") => named,
        _ => false,
    }
}

pub fn account_view(input: AccountInput) -> AccountView {
    let account = input.account;
    let state = account
        .and_then(|a| a["state"].as_str())
        .unwrap_or_default();
    let name = account
        .and_then(|a| a["name"].as_str())
        .unwrap_or_default()
        .trim()
        .to_owned();
    let signed_in = account.is_some_and(is_signed_in);
    let status = match state {
        "connected" => Status::Connected,
        "offline" => Status::Connecting,
        _ if input.signing_in => Status::Connecting,
        "expired" => Status::NeedsSignIn,
        "unavailable" if !name.is_empty() => Status::NeedsSignIn,
        _ => Status::SignedOut,
    };
    let connect = matches!(status, Status::SignedOut | Status::NeedsSignIn);
    let store_name = input.entry.name.clone();
    let title = if signed_in && !name.is_empty() {
        name.clone()
    } else if signed_in {
        tr_with("{name} account", &[("name", &store_name)])
    } else {
        tr("Not signed in").to_owned()
    };
    let mut menu = Vec::new();
    if signed_in {
        menu.push(MenuItem {
            id: SIGN_OUT.to_owned(),
            label: tr("Sign out").to_owned(),
            danger: true,
        });
    }
    if state != "connected" {
        menu.extend(input.alternatives);
    }
    let shown = if input.error.is_empty() {
        account
            .and_then(|a| a["message"].as_str())
            .unwrap_or_default()
    } else {
        input.error
    };
    // Its cause is kept apart.
    let (problem, problem_detail) = if input.sync_failed {
        (tr("Sync failed"), shown)
    } else {
        (shown, "")
    };
    let (problem, problem_detail) = (problem.to_owned(), problem_detail.to_owned());
    AccountView {
        store: input.entry.id.clone(),
        store_name,
        logo: input.entry.logo().to_owned(),
        title,
        signed_in,
        waiting: account.is_some_and(|a| a["waiting"] == true)
            && matches!(state, "connected" | "offline")
            && super::titles::built_in_store(&input.entry.id),
        status,
        connect,
        connect_disabled: account.is_none()
            || (state == "unavailable" && name.is_empty())
            || input.loading
            || input.busy
            || input.signing_in,
        menu,
        games: signed_in.then_some(input.games),
        synced_at: if signed_in {
            account.and_then(|a| a["synced_at"].as_f64())
        } else {
            None
        },
        avatar: if state == "connected" {
            account
                .map(|a| safe_artwork(&a["avatar"]))
                .unwrap_or_default()
        } else {
            String::new()
        },
        problem,
        problem_detail,
    }
}

/// What A on a card does (`cardAction`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CardAction {
    Connect,
    Menu,
    None,
}

pub fn card_action(view: &AccountView) -> CardAction {
    if view.connect && !view.connect_disabled {
        CardAction::Connect
    } else if !view.menu.is_empty() {
        CardAction::Menu
    } else {
        CardAction::None
    }
}

pub fn games_label(count: usize) -> String {
    i18n::count(count, "1 game", "{n} games")
}

/// "Synced 5 min ago" from a sync time in seconds.
pub fn synced_label(synced_at: f64, now_ms: f64) -> String {
    tr_with(
        "Synced {when}",
        &[(
            "when",
            &ago_ms(i18n::current(), synced_at * 1000.0, now_ms, true),
        )],
    )
}

/// The menu's line: game count and the last sync.
pub fn captions(view: &AccountView, now_ms: f64) -> String {
    let mut parts = Vec::new();
    if let Some(games) = view.games {
        parts.push(games_label(games));
    }
    if let Some(at) = view.synced_at.filter(|at| *at > 0.0) {
        parts.push(synced_label(at, now_ms));
    }
    parts.join(" · ")
}

/// What the dialog shows (`SignInView`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum View {
    Loading,
    Idle,
    Notice,
    Qr,
    Password,
    Waiting,
    Code,
    Open,
    Opening,
    WebWaiting,
    Exchanging,
    /// The store's page is open in a browser MyGS drives.
    Capture,
}

/// The current sign-in uses a web window (`signInFlow`).
pub fn web_flow(signin: Option<&SignIn>) -> bool {
    signin.is_some_and(|s| s.step_is("web_page") || s.web.is_some())
}

/// Where the dialog is: the step's index and what it shows (`signInView`).
pub fn sign_in_view(signin: Option<&SignIn>) -> (usize, View) {
    let Some(s) = signin else {
        return (1, View::Loading);
    };
    if s.step_is("browser_capture") {
        let exchanging = s.web.as_ref().is_some_and(|w| w["state"] == "exchanging");
        return (
            1,
            if exchanging {
                View::Exchanging
            } else {
                View::Capture
            },
        );
    }
    if web_flow(signin) {
        return match s.web.as_ref().map(|w| w["state"].clone()) {
            Some(state) if state == "exchanging" => (1, View::Exchanging),
            Some(state) if state == "waiting" => (1, View::WebWaiting),
            _ if s.busy => (0, View::Opening),
            _ => (0, View::Open),
        };
    }
    match s.step.as_ref().and_then(|st| st["step"].as_str()) {
        Some("notice") => (0, View::Notice),
        Some("qr") => (1, View::Qr),
        Some("password") => (1, View::Password),
        Some("waiting") => (1, View::Waiting),
        Some("code") => (1, View::Code),
        _ if s.busy => (1, View::Loading),
        _ => (1, View::Idle),
    }
}

/// The code step's line: the store's own sentence, or one for where the code went.
pub fn code_prompt(step: &Value) -> String {
    if let Some(prompt) = step["prompt"].as_str().filter(|p| !p.is_empty()) {
        return prompt.to_owned();
    }
    let place = match step["kind"].as_str() {
        Some("email") => tr("your email"),
        Some("authenticator") => tr("your authenticator app"),
        Some("browser") => tr("your browser"),
        _ => tr("your device"),
    };
    match step["hint"].as_str().filter(|h| !h.is_empty()) {
        Some(hint) => tr_with(
            "Enter the code from {place} ({hint}).",
            &[("place", &place), ("hint", &hint)],
        ),
        None => tr_with("Enter the code from {place}.", &[("place", &place)]),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The web app's fixture host (`fixtures/stores.ts`): `test` signs in with a notice, a
    /// password or QR, then a code; `web` on a web page. No real account or credential.
    pub fn list() -> Value {
        json!({"stores": [
            {"identity": {"id": "test", "name": "Test Store", "icon": "/sources/other.svg"},
             "capabilities": {"supported": ["account", "download", "update", "verify"], "cloud": "none"},
             "source": "test"},
            {"identity": {"id": "web", "name": "Web Store", "icon": "/sources/epicgames.svg"},
             "capabilities": {"supported": ["account", "download", "repair"], "cloud": "none"},
             "source": "web-source"},
            {"identity": {"id": "files", "name": "Files", "icon": ""},
             "capabilities": {"supported": ["download"]}, "source": "files"},
        ]})
    }

    pub fn menu_page() -> Value {
        json!({"page": {"sections": [
            {"id": "test.menu", "surface": "menu", "revision": "menu", "items": [
                {"id": "sign_in.alternative", "kind": "button", "label": "Use the store's own app instead"}]},
            {"id": "test.settings", "surface": "panel", "revision": "s", "items": [
                {"id": "clear_cache", "kind": "button", "label": "Clear cache"}]},
        ]}})
    }

    fn ops(requests: &[Request]) -> Vec<&str> {
        requests.iter().map(|r| r.op).collect()
    }

    /// Answers every request of a load with the fixture's replies.
    pub fn loaded() -> Stores {
        let mut stores = Stores::default();
        let first = stores.load();
        let out = stores.reply(first[0].then.clone(), Ok(list()), 0.0);
        for r in out.requests {
            let reply = match &r.then {
                Then::Account(_) => json!({"state": "signed_out"}),
                Then::Library(id) if id == "test" => json!([{"id": "alpha"}, {"id": "beta"}]),
                Then::Library(_) => json!([]),
                Then::Page(id) if id == "test" => menu_page(),
                _ => json!({"page": {"sections": []}}),
            };
            stores.reply(r.then, Ok(reply), 0.0);
        }
        stores
    }

    fn step(stores: &mut Stores, requests: Vec<Request>, answer: Value) -> Outcome {
        let r = requests
            .into_iter()
            .find(|r| r.op == "store.sign-in")
            .expect("a step request");
        stores.reply(r.then, Ok(answer), 100.0)
    }

    #[test]
    fn a_load_reads_every_store_s_account_library_and_page() {
        let mut stores = Stores::default();
        let first = stores.load();
        assert_eq!(ops(&first), ["store.list"]);
        assert!(stores.load().is_empty(), "one load at a time");
        let out = stores.reply(Then::List, Ok(list()), 0.0);
        assert_eq!(
            ops(&out.requests),
            ["store.account", "store.library", "page.get"].repeat(3)
        );
        assert_eq!(
            out.requests[2].payload,
            json!({"hostId": "local", "store": "test"})
        );
        let stores = loaded();
        assert_eq!(
            stores.account_stores().len(),
            2,
            "only stores with accounts get a card"
        );
        assert_eq!(stores.libraries["test"], 2);
        assert_eq!(
            stores.alternatives("test"),
            [MenuItem {
                id: ALTERNATIVE.into(),
                label: "Use the store's own app instead".into(),
                danger: false
            }]
        );
        assert_eq!(stores.entry("web").unwrap().logo(), "epicgames");
    }

    #[test]
    fn a_store_that_failed_to_start_stays_listed_with_its_error() {
        let mut stores = Stores::default();
        stores.load();
        let mut reply = list();
        reply["stores"][1]["error"] = json!("Download preferences are damaged");
        stores.reply(Then::List, Ok(reply), 0.0);
        stores.reply(Then::Account("web".into()), Err(json!("Other cause")), 0.0);
        let views = stores.account_views();
        assert_eq!(views[1].store_name, "Web Store");
        assert_eq!(views[1].problem, "Download preferences are damaged");
    }

    #[test]
    fn a_credentials_sign_in_walks_notice_password_and_code_to_connected() {
        let mut stores = loaded();
        let r = stores.begin_sign_in("test");
        assert_eq!(
            r[0].payload,
            json!({"store": "test", "input": {"input": "start"}})
        );
        assert_eq!(sign_in_view(stores.sign_in.as_ref()), (1, View::Loading));
        step(
            &mut stores,
            r,
            json!({"step": "notice", "text": "Signing in stores a session.", "version": "1"}),
        );
        assert_eq!(sign_in_view(stores.sign_in.as_ref()), (0, View::Notice));
        let r = stores.accept();
        assert_eq!(
            r[0].payload["input"],
            json!({"input": "accept", "version": "1"})
        );
        // Choose answers itself with the first method; the others stay switches.
        let out = step(
            &mut stores,
            r,
            json!({"step": "choose", "methods": ["password", "qr"]}),
        );
        assert_eq!(
            out.requests[0].payload["input"],
            json!({"input": "choose", "method": "password"})
        );
        step(
            &mut stores,
            out.requests,
            json!({"step": "password", "username": null}),
        );
        assert_eq!(stores.sign_in.as_ref().unwrap().methods, ["password", "qr"]);
        assert_eq!(sign_in_view(stores.sign_in.as_ref()), (1, View::Password));
        let r = stores.password(" owner ", "fixture-password");
        assert_eq!(
            r[0].payload["input"],
            json!({"input": "password", "username": "owner", "password": "fixture-password"})
        );
        assert!(
            !format!("{:?}", stores).contains("fixture-password"),
            "the password is kept nowhere"
        );
        let code = json!({"step": "code", "kind": "email", "hint": "o***@example.test"});
        step(&mut stores, r, code.clone());
        assert_eq!(sign_in_view(stores.sign_in.as_ref()), (1, View::Code));
        assert_eq!(
            code_prompt(&code),
            "Enter the code from your email (o***@example.test)."
        );
        assert!(stores.code("  ").is_empty());
        let r = stores.code("000000");
        let out = step(
            &mut stores,
            r,
            json!({"step": "done", "account": {"state": "connected", "name": "Test Store Player"}}),
        );
        assert!(stores.sign_in.is_none());
        assert_eq!(stores.accounts["test"]["state"], "connected");
        assert_eq!(stores.notice, "Test Store account connected");
        assert_eq!(out.requests[0].op, "store.sync");
        assert_eq!(
            out.requests[0].payload,
            json!({"store": "test", "automatic": true})
        );
        let out = stores.reply(out.requests[0].then.clone(), Ok(json!({})), 0.0);
        assert!(out.refresh, "the catalogue is read again after the sync");
        assert_eq!(ops(&out.requests), ["store.account", "store.library"]);
    }

    #[test]
    fn a_rejected_code_stays_on_the_code_step_with_the_store_s_message() {
        let mut stores = loaded();
        stores.begin_sign_in("test");
        stores.sign_in.as_mut().unwrap().step = Some(json!({"step": "code", "kind": "email"}));
        let r = stores.code("999999");
        stores.reply(
            r[0].then.clone(),
            Err(json!({"message": "Code is wrong", "code": "invalid-request"})),
            0.0,
        );
        let signin = stores.sign_in.as_ref().unwrap();
        assert_eq!(signin.error, "Code is wrong");
        assert!(!signin.busy);
        assert_eq!(sign_in_view(Some(signin)), (1, View::Code));
    }

    #[test]
    fn a_qr_code_polls_and_an_expired_one_stops() {
        let mut stores = loaded();
        let r = stores.begin_sign_in("test");
        assert_eq!(stores.poll_due(), None, "nothing polls while a step is out");
        step(
            &mut stores,
            r,
            json!({"step": "qr", "payload": "https://example.test/q", "expires_at": 700}),
        );
        assert_eq!(stores.poll_due(), Some(Poll::Step));
        let r = stores.poll();
        assert_eq!(r[0].payload["input"], json!({"input": "continue"}));
        let out = step(
            &mut stores,
            r,
            json!({"step": "qr", "payload": "x", "expires_at": 50}),
        );
        let signin = stores.sign_in.as_ref().unwrap();
        assert_eq!(signin.error, expired());
        assert_eq!(sign_in_view(Some(signin)), (1, View::Idle));
        assert_eq!(out.requests[0].payload["input"], json!({"input": "cancel"}));
        assert_eq!(stores.poll_due(), None);
    }

    #[test]
    fn a_failed_poll_leaves_the_qr_code_with_its_error_and_stops_polling() {
        let mut stores = loaded();
        let r = stores.begin_sign_in("test");
        step(
            &mut stores,
            r,
            json!({"step": "qr", "payload": "https://example.test/q", "expires_at": 700}),
        );
        // `busy`: the attempt still runs, so the code stays and polling goes on.
        let r = stores.poll();
        stores.reply(
            r[0].then.clone(),
            Err(json!({"message": "Still connecting", "code": "busy"})),
            0.0,
        );
        assert_eq!(sign_in_view(stores.sign_in.as_ref()), (1, View::Qr));
        assert_eq!(stores.poll_due(), Some(Poll::Step));
        let r = stores.poll();
        stores.reply(
            r[0].then.clone(),
            Err(json!({"message": "The code expired", "code": "signin-expired"})),
            0.0,
        );
        let signin = stores.sign_in.as_ref().unwrap();
        assert_eq!(signin.error, "The code expired");
        assert_eq!(sign_in_view(Some(signin)), (1, View::Idle));
        assert_eq!(stores.poll_due(), None);
    }

    #[test]
    fn a_web_sign_in_opens_the_window_and_finishes_when_it_connects() {
        let mut stores = loaded();
        let r = stores.begin_sign_in("web");
        step(
            &mut stores,
            r,
            json!({"step": "web_page", "url": "https://sign-in.example.test/", "finish_prefix": "https://localhost/finished"}),
        );
        assert_eq!(sign_in_view(stores.sign_in.as_ref()), (0, View::Open));
        let r = stores.open_web();
        assert_eq!(r[0].op, "store.web-sign-in.start");
        assert_eq!(r[0].payload, json!({"store": "web", "name": "Web Store"}));
        assert_eq!(sign_in_view(stores.sign_in.as_ref()), (0, View::Opening));
        assert!(stores.open_web().is_empty(), "one window at a time");
        let window = json!({"id": "w1", "state": "waiting", "expires_at": 0, "error": null});
        stores.reply(r[0].then.clone(), Ok(window), 0.0);
        assert_eq!(sign_in_view(stores.sign_in.as_ref()), (1, View::WebWaiting));
        assert_eq!(stores.poll_due(), Some(Poll::Web));
        let r = stores.poll();
        assert_eq!(r[0].payload, json!({"id": "w1"}));
        let out = stores.reply(
            r[0].then.clone(),
            Ok(json!({"id": "w1", "state": "connected"})),
            0.0,
        );
        assert_eq!(ops(&out.requests), ["store.account"]);
        let out = stores.reply(
            out.requests[0].then.clone(),
            Ok(json!({"state": "connected", "name": "Web"})),
            0.0,
        );
        assert!(out.show_window);
        assert!(stores.sign_in.is_none());
        assert_eq!(stores.accounts["web"]["state"], "connected");
    }

    #[test]
    fn a_failed_or_expired_window_says_so_and_offers_it_again() {
        let mut stores = loaded();
        stores.begin_sign_in("web");
        let signin = stores.sign_in.as_mut().unwrap();
        signin.step = Some(json!({"step": "web_page"}));
        signin.busy = false;
        signin.web = Some(json!({"id": "w1", "state": "waiting"}));
        let r = stores.poll();
        stores.reply(
            r[0].then.clone(),
            Ok(json!({"id": "w1", "state": "expired", "error": null})),
            0.0,
        );
        let signin = stores.sign_in.as_ref().unwrap();
        assert_eq!(signin.error, expired());
        assert_eq!(sign_in_view(Some(signin)), (0, View::Open));
        stores.sign_in.as_mut().unwrap().web = Some(json!({"id": "w2", "state": "waiting"}));
        let r = stores.poll();
        stores.reply(
            r[0].then.clone(),
            Ok(json!({"id": "w2", "state": "failed", "error": "The store refused the sign-in"})),
            0.0,
        );
        assert_eq!(
            stores.sign_in.as_ref().unwrap().error,
            "The store refused the sign-in"
        );
    }

    #[test]
    fn cancel_ends_the_sign_in_on_the_store_and_closes_its_window() {
        let mut stores = loaded();
        let start = stores.begin_sign_in("web");
        stores.sign_in.as_mut().unwrap().web = Some(json!({"id": "w1", "state": "waiting"}));
        let r = stores.cancel_sign_in();
        assert_eq!(ops(&r), ["store.web-sign-in.cancel", "store.sign-in"]);
        assert_eq!(r[1].payload["input"], json!({"input": "cancel"}));
        assert!(stores.sign_in.is_none());
        // A step that answers after Cancel is dropped on the store too.
        let out = stores.reply(start[0].then.clone(), Ok(json!({"step": "web_page"})), 0.0);
        assert_eq!(out.requests[0].payload["input"], json!({"input": "cancel"}));
        assert!(stores.sign_in.is_none());
        // A window that opens after Cancel is closed.
        let mut stores = loaded();
        let r = stores.begin_sign_in("web");
        step(&mut stores, r, json!({"step": "web_page"}));
        let r = stores.open_web();
        stores.cancel_sign_in();
        let out = stores.reply(
            r[0].then.clone(),
            Ok(json!({"id": "w9", "state": "waiting"})),
            0.0,
        );
        assert_eq!(out.requests[0].op, "store.web-sign-in.cancel");
        assert_eq!(out.requests[0].payload, json!({"id": "w9"}));
    }

    #[test]
    fn sign_out_signs_the_store_out_reloads_its_account_and_says_so() {
        let mut stores = loaded();
        stores
            .accounts
            .insert("test".into(), json!({"state": "connected", "name": "Sam"}));
        stores.begin_sign_in("test");
        let r = stores.sign_out("test");
        assert_eq!(
            ops(&r),
            ["store.sign-in", "store.sign-out"],
            "the open sign-in stops first"
        );
        assert!(stores.sign_out("test").is_empty(), "one change at a time");
        let out = stores.reply(r[1].then.clone(), Ok(json!({})), 0.0);
        assert!(out.refresh);
        assert_eq!(ops(&out.requests), ["store.account", "store.library"]);
        assert_eq!(stores.notice, "Test Store account disconnected");
        assert!(!stores.busy.contains("test"));
        let r = stores.sign_out("test");
        stores.reply(r[0].then.clone(), Err(json!("Stop the game first")), 0.0);
        assert_eq!(stores.errors["test"], "Stop the game first");
    }

    #[test]
    fn refresh_syncs_connected_stores_and_a_failed_sync_keeps_its_cause_apart() {
        let mut stores = loaded();
        stores
            .accounts
            .insert("web".into(), json!({"state": "connected", "name": "W"}));
        let r = stores.sync_connected();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].payload, json!({"store": "web"}));
        assert!(stores.syncing.contains("web"));
        stores.reply(r[0].then.clone(), Err(json!("Fixture sync failed")), 0.0);
        assert_eq!(stores.errors["web"], "Fixture sync failed");
        let card = &stores.account_views()[1];
        assert_eq!(
            (card.problem.as_str(), card.problem_detail.as_str()),
            ("Sync failed", "Fixture sync failed")
        );
        let r = stores.sync_connected();
        stores.reply(r[0].then.clone(), Ok(json!({})), 0.0);
        assert_eq!(stores.errors["web"], "", "a good sync clears its failure");
    }

    #[test]
    fn a_failed_read_shows_until_that_read_works_and_takes_no_other_error_with_it() {
        let mut stores = loaded();
        let problem = |stores: &Stores| stores.account_views()[0].problem.clone();
        let account = || Then::Account("test".into());
        let library = || Then::Library("test".into());
        stores.reply(account(), Err(json!("Host is restarting")), 0.0);
        assert_eq!(problem(&stores), "Host is restarting");
        stores.reply(account(), Ok(json!({"state": "connected"})), 0.0);
        assert_eq!(problem(&stores), "");
        stores.reply(library(), Err(json!("No library")), 0.0);
        stores.reply(account(), Ok(json!({"state": "connected"})), 0.0);
        assert_eq!(problem(&stores), "No library");
        stores.reply(library(), Ok(json!([])), 0.0);
        assert_eq!(problem(&stores), "");
        let refused = Then::SignedOut("test".into());
        stores.reply(refused, Err(json!("Stop the game first")), 0.0);
        stores.reply(account(), Err(json!("Host is restarting")), 0.0);
        stores.reply(account(), Ok(json!({"state": "connected"})), 0.0);
        assert_eq!(problem(&stores), "Stop the game first");
    }

    #[test]
    fn opening_the_accounts_again_reads_a_library_that_failed() {
        let mut stores = loaded();
        let ops = |reads: &[Request]| reads.iter().map(|r| r.op).collect::<Vec<_>>();
        assert_eq!(ops(&stores.reload_accounts()), ["store.account"; 3]);
        let failed = Then::Library("test".into());
        stores.reply(failed, Err(json!("Host is restarting")), 0.0);
        let reads = stores.reload_accounts();
        assert_eq!(
            ops(&reads),
            [
                "store.account",
                "store.library",
                "store.account",
                "store.account"
            ]
        );
        for read in reads {
            let reply = match read.then {
                Then::Library(_) => json!([]),
                _ => json!({"state": "signed_out"}),
            };
            stores.reply(read.then, Ok(reply), 0.0);
        }
        assert_eq!(stores.account_views()[0].problem, "");
        assert_eq!(ops(&stores.reload_accounts()), ["store.account"; 3]);
    }

    #[test]
    fn the_store_s_alternative_runs_its_page_button_and_clears_the_card_s_error() {
        let mut stores = loaded();
        stores.errors.insert("test".into(), "Old".into());
        let r = stores.run_action("test", ALTERNATIVE);
        assert_eq!(r[0].op, "page.run");
        assert_eq!(
            r[0].payload,
            json!({"hostId": "local", "store": "test", "item": ALTERNATIVE})
        );
        let mut reply = menu_page();
        reply["message"] = json!("Steam opened");
        let out = stores.reply(r[0].then.clone(), Ok(reply), 0.0);
        assert_eq!(out.status.as_deref(), Some("Steam opened"));
        assert_eq!(stores.errors["test"], "");
    }

    fn view(account: Option<Value>, alternatives: bool) -> AccountView {
        let entry = Entry::from(&list()["stores"][0]).unwrap();
        let alternatives = if alternatives {
            vec![MenuItem {
                id: ALTERNATIVE.into(),
                label: "Use official app".into(),
                danger: false,
            }]
        } else {
            Vec::new()
        };
        account_view(AccountInput {
            entry: &entry,
            account: account.as_ref(),
            games: 3,
            signing_in: false,
            busy: false,
            loading: false,
            error: "",
            sync_failed: false,
            alternatives,
        })
    }

    #[test]
    fn a_session_that_connects_is_known_until_it_has() {
        let mut stores = loaded();
        assert!(!stores.connecting());
        let mut account = |value| {
            stores.reply(Then::Account("test".into()), Ok(value), 0.0);
            stores.connecting()
        };
        assert!(account(json!({"state": "offline", "waiting": true})));
        assert!(!account(json!({"state": "connected", "waiting": false})));
    }

    #[test]
    fn only_a_connected_or_offline_built_in_account_can_be_waiting() {
        let mut entry = Entry::from(&list()["stores"][0]).unwrap();
        for (id, state, waiting) in [
            ("test", "connected", false),
            ("steam", "signed_out", false),
            ("steam", "connected", true),
            ("epic", "offline", true),
        ] {
            entry.id = id.to_owned();
            let view = account_view(AccountInput {
                entry: &entry,
                account: Some(&json!({"state":state,"waiting":true})),
                games: 0,
                signing_in: false,
                busy: false,
                loading: false,
                error: "",
                sync_failed: false,
                alternatives: vec![],
            });
            assert_eq!(view.waiting, waiting);
        }
    }

    #[test]
    fn account_cards_follow_the_account_state() {
        let out = view(Some(json!({"state": "signed_out"})), true);
        assert_eq!(
            (
                out.status,
                out.title.as_str(),
                out.connect,
                out.connect_disabled
            ),
            (Status::SignedOut, "Not signed in", true, false)
        );
        assert_eq!(
            (out.games, out.synced_at, out.avatar.as_str()),
            (None, None, "")
        );
        assert_eq!(
            out.menu.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            [ALTERNATIVE]
        );
        assert_eq!(card_action(&out), CardAction::Connect);

        let avatar = "data:image/jpeg;base64,/9j/4AAQ";
        let out = view(
            Some(json!({"state": "connected", "name": "Sam", "avatar": avatar, "synced_at": 100})),
            true,
        );
        assert_eq!(
            (out.status, out.title.as_str(), out.connect),
            (Status::Connected, "Sam", false)
        );
        assert_eq!(
            (out.games, out.synced_at, out.avatar.as_str()),
            (Some(3), Some(100.0), avatar)
        );
        assert_eq!(
            out.menu.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            [SIGN_OUT]
        );
        assert_eq!(card_action(&out), CardAction::Menu);

        // A saved session that reconnects shows Connecting, never Reconnect.
        let out = view(
            Some(json!({"state": "offline", "name": "Sam", "message": "The store is offline"})),
            true,
        );
        assert_eq!(
            (out.status, out.connect, out.problem.as_str()),
            (Status::Connecting, false, "The store is offline")
        );
        assert_eq!(
            out.menu.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            [SIGN_OUT, ALTERNATIVE]
        );

        let out = view(Some(json!({"state": "expired", "name": "Fixture"})), false);
        assert_eq!(
            (out.status, out.connect, out.title.as_str()),
            (Status::NeedsSignIn, true, "Fixture")
        );
        let out = view(
            Some(json!({"state": "unavailable", "name": "Fixture"})),
            false,
        );
        assert_eq!(out.status, Status::NeedsSignIn);
        // Missing support disables Connect and says why.
        let out = view(
            Some(
                json!({"state": "unavailable", "message": "Support unavailable. Reinstall MyGS."}),
            ),
            false,
        );
        assert_eq!(
            (out.status, out.connect_disabled),
            (Status::SignedOut, true)
        );
        assert_eq!(out.problem, "Support unavailable. Reinstall MyGS.");
        // An unknown account is still loading: Connect waits.
        assert!(view(None, false).connect_disabled);
        assert_eq!(card_action(&view(None, false)), CardAction::None);
        // A remote or unsafe avatar is never shown.
        let out = view(
            Some(json!({"state": "connected", "avatar": "https://avatars.example/a.jpg"})),
            false,
        );
        assert_eq!(
            (out.avatar.as_str(), out.title.as_str()),
            ("", "Test Store account")
        );
    }

    #[test]
    fn a_running_sign_in_is_connecting_and_captions_count_games_and_the_sync() {
        let mut stores = loaded();
        stores.begin_sign_in("test");
        assert_eq!(stores.account_views()[0].status, Status::Connecting);
        assert!(stores.account_views()[0].connect_disabled);
        assert_eq!(games_label(1), "1 game");
        assert_eq!(games_label(12), "12 games");
        let out = view(
            Some(json!({"state": "connected", "synced_at": 1000})),
            false,
        );
        assert_eq!(
            captions(&out, 1_000_000.0 + 5.0 * 60_000.0),
            "3 games · Synced 5 min ago"
        );
    }

    #[test]
    fn the_steps_follow_the_store_s_step() {
        let with = |step: Value| SignIn {
            store: "test".into(),
            step: Some(step),
            ..SignIn::default()
        };
        for name in ["qr", "password", "waiting"] {
            assert_eq!(sign_in_view(Some(&with(json!({"step": name})))).0, 1);
        }
        assert!(!web_flow(Some(&with(json!({"step": "qr"})))));
        assert!(web_flow(Some(&with(json!({"step": "web_page"})))));
        let mut web = with(json!({"step": "web_page"}));
        web.web = Some(json!({"id": "a", "state": "exchanging"}));
        assert_eq!(sign_in_view(Some(&web)), (1, View::Exchanging));
        assert_eq!(
            code_prompt(
                &json!({"kind": "email", "prompt": "Enter the Steam Guard code from your email."})
            ),
            "Enter the Steam Guard code from your email."
        );
        assert_eq!(
            code_prompt(&json!({"kind": "authenticator"})),
            "Enter the code from your authenticator app."
        );
    }
}
