//! Epic behind the store contract: `EpicStore` adapts the existing
//! `EpicService` and maps its failures to `StoreError` with the shared contract codes
//! (`mygs_store_contract::codes`). The service keeps all Epic logic; this module only
//! translates.
//!
//! Every method blocks on the given Tokio runtime handle, so call them from a blocking thread
//! (the host's `spawn_blocking`), never from inside an async task.
use crate::{
    EpicAccountRequired, EpicGame, EpicHttp, EpicLaunchError, EpicService, JobSpec, PLAY_OFFLINE,
    cloud::{CloudChoice, SaveFolder},
    credentials::KeyringUnavailable,
    discover_cached_library,
};
use mygs_downloads::{JobError, JobKind, JobPhase, JobRecord, Outcome, Progress};
use mygs_library::{
    cloud_record::{ConflictFacts, Decision, RecordStore, SyncRecord, holds_every_file},
    progress::user_folders,
};
use mygs_store_contract::codes::{
    self, ACTION_UNKNOWN, ALREADY_SIGNED_IN, BUSY, CANCELLED, CLOUD_CONFLICT, CLOUD_UNAVAILABLE,
    CONNECTION_REQUIRED, ENVIRONMENT_REQUIRED, GAME_UNKNOWN, INSTALLATION_CHANGED, JOB_MISMATCH,
    KEYRING_LOCKED, NOT_INSTALLED, PLATFORM_UNAVAILABLE, ROUTE_UNKNOWN, RUNTIME_REQUIRED,
    SIGNIN_OUT_OF_ORDER, SIGNIN_REJECTED, SIGNIN_REQUIRED, STORE_FAILED, UPDATE_REQUIRED,
};
use mygs_store_contract::{
    Account, AccountState, Artwork, Blocker, Capabilities, Capability, CloudCapability,
    CloudChoice as Choice, CloudRequest, CloudSide, CloudState, CodeKind, ErrorCategory,
    EvidenceRecord, InstallOwner, InstallPlan, InstallRequest, InstallState, Installation,
    JobAction, JobInput, JobOutcome, JobWorker, LaunchArguments, LaunchRecipe, LaunchRequest, Link,
    LocationNeed, Platform, PrepareStep, ProgressSink, QrPayload, Readiness, ReadinessCheck, Route,
    RouteEvidence, RouteFacts, SignInInput, SignInMethod, SignInStep, StopSignal, Store,
    StoreError, StoreGame, StoreId, StoreIdentity, StoreResult, WebNavigation,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{runtime::Handle, sync::watch, task::JoinHandle};

/// Epic games launch one way: Legendary prepares the recipe.
pub const ROUTE: &str = "legendary";

/// The Epic sign-in page and where it finishes (the desktop's embedded login window).
pub const LOGIN_URL: &str = "https://www.epicgames.com/id/login?responseType=code";
pub const FINISH_PREFIX: &str = "https://localhost/launcher/authorized";
/// The same sign-in in the owner's own browser: Epic's redirect page shows JSON with the
/// `authorizationCode` for Legendary's launcher client.
pub const BROWSER_LOGIN_URL: &str = "https://www.epicgames.com/id/login?redirectUrl=https%3A%2F%2Fwww.epicgames.com%2Fid%2Fapi%2Fredirect%3FclientId%3D34a02cf8f4414e29b15921876da36f9a%26responseType%3Dcode";
/// Where `BROWSER_LOGIN_URL` finishes: JSON with the `authorizationCode`.
pub const BROWSER_REDIRECT_URL: &str = "https://www.epicgames.com/id/api/redirect?clientId=34a02cf8f4414e29b15921876da36f9a&responseType=code";
/// The ways Epic offers; the client starts the first: a device code shown as a QR code and a
/// link, then the in-app window (the one that passed Epic's Cloudflare check under
/// Tauri), then an installed browser MyGS drives, then pasting the code from the
/// owner's own browser.
const METHODS: &[SignInMethod] = &[
    SignInMethod::Qr,
    SignInMethod::WebPage,
    SignInMethod::BrowserCapture,
    SignInMethod::Browser,
];
const EPIC_ORIGINS: &[&str] = &["https://www.epicgames.com", "https://epicgames.com"];
/// Registrable domains of the sign-in providers Epic links to (and Epic itself).
const PROVIDER_DOMAINS: &[&str] = &[
    "google.com",
    "apple.com",
    "live.com",
    "microsoftonline.com",
    "microsoft.com",
    "xbox.com",
    "sony.com",
    "playstation.com",
    "sonyentertainmentnetwork.com",
    "nintendo.com",
    "steamcommunity.com",
    "steampowered.com",
    "facebook.com",
    "autodesk.com",
    "lego.com",
    "disney.com",
    "go.com",
    "vk.com",
    "playstation.net",
    "epicgames.com",
];
/// How long one `Continue` waits for Legendary's sign-in before answering `Waiting` again.
const LOGIN_WAIT: Duration = Duration::from_secs(30);
const STOP_POLL: Duration = Duration::from_millis(100);

/// What the host supplies for Epic cloud saves: the Cloud records, the Windows user
/// directory a game's saves resolve in (`None` for a game without one, such as a native
/// game), and a backup of this host's saves before a download replaces them.
#[derive(Clone)]
pub struct CloudHost {
    pub records: Arc<RecordStore>,
    pub save_user: SaveUser,
    pub backup: SaveBackup,
}
/// The Windows user directory of an app's saves, or `None` when it has none.
pub type SaveUser = Arc<dyn Fn(&str) -> anyhow::Result<Option<PathBuf>> + Send + Sync>;
/// Backs up an app's saves at a path before the other side replaces them. `true`: kept whatever
/// the backup limits, because the player chose or no cloud holds them. The second path is the
/// game's save folder, where a restore puts them: Epic's side lies in a private folder.
pub type SaveBackup = Arc<dyn Fn(&str, &Path, &Path, bool) -> anyhow::Result<()> + Send + Sync>;

/// Runs once after a sign-in completes, before `Done` is answered. It must return quickly:
/// the host passes a function that starts its single-flight library sync, so a fresh library
/// follows `Done` rather than preceding it. An error is logged, never returned.
pub type AfterSignIn = Arc<dyn Fn() -> anyhow::Result<()> + Send + Sync>;

#[derive(Default)]
enum Flow {
    #[default]
    Idle,
    /// The sign-in page is open.
    Page,
    /// The page is open in the owner's browser; the client or the owner returns its code.
    Code,
    /// Legendary is signing in with the code the page returned.
    Login(JoinHandle<anyhow::Result<()>>),
    /// A device code is shown; each `Continue` polls Epic once.
    Device(crate::device_code::Device),
    /// A `Continue` holds the login and waits for it; other sign-in inputs answer `busy`.
    Polling,
}

/// Epic Games as a `Store`.
pub struct EpicStore {
    service: EpicService,
    runtime: Handle,
    cloud: CloudHost,
    flow: Mutex<Flow>,
    after_sign_in: Option<AfterSignIn>,
    /// Epic's account service for the device code sign-in (curl; a script in tests).
    http: Arc<dyn EpicHttp>,
    /// When `get_ready` last read the session to renew it.
    renewal_checked: Mutex<Option<std::time::Instant>>,
}

impl EpicStore {
    /// The identity and capabilities this store answers, known before it is built (the
    /// host lists a store that fails to build with them).
    pub fn declared() -> (StoreIdentity, Capabilities) {
        (
            StoreIdentity {
                id: StoreId::new("epic").expect("valid store id"),
                name: "Epic Games".into(),
                icon: "/sources/epicgames.svg".into(),
            },
            declared(),
        )
    }

    /// `after_sign_in` runs once each sign-in completes (see `AfterSignIn`). The service's
    /// sign-in keeps only installed games, so without it the owned catalog returns only with
    /// the next sync.
    pub fn new(
        service: EpicService,
        runtime: Handle,
        cloud: CloudHost,
        after_sign_in: Option<AfterSignIn>,
    ) -> Self {
        Self {
            service,
            runtime,
            cloud,
            flow: Mutex::default(),
            after_sign_in,
            http: Arc::new(crate::device_code::Curl),
            renewal_checked: Mutex::default(),
        }
    }

    /// Another transport for Epic's account service (tests).
    pub fn with_http(mut self, http: Arc<dyn EpicHttp>) -> Self {
        self.http = http;
        self
    }

    pub fn service(&self) -> &EpicService {
        &self.service
    }

    fn flow(&self) -> std::sync::MutexGuard<'_, Flow> {
        self.flow.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn request(&self, operation: &str, payload: Value) -> StoreResult<Value> {
        self.runtime
            .block_on(self.service.request(operation, payload))
            .map_err(store_error)
    }

    pub(super) fn game(&self, app: &str) -> StoreResult<EpicGame> {
        self.service.game(app).map_err(store_error)
    }

    fn signed_in(&self) -> bool {
        matches!(self.service.accounts().state(), Ok((_, "signed_in")))
    }

    pub(super) fn pending_uninstall(&self, app: &str) -> bool {
        let journal = self.service.root().join("transfers").join(app);
        !matches!(
            crate::uninstall::UninstallPlan::load(&journal, app),
            Ok(None)
        )
    }

    fn web_page() -> SignInStep {
        SignInStep::WebPage {
            url: LOGIN_URL.into(),
            finish_prefix: FINISH_PREFIX.into(),
            navigation: WebNavigation {
                allowed_origins: EPIC_ORIGINS.iter().map(|o| (*o).into()).collect(),
                public_https: true,
                popup_domains: PROVIDER_DOMAINS.iter().map(|d| (*d).into()).collect(),
            },
        }
    }

    fn browser_capture() -> SignInStep {
        SignInStep::BrowserCapture {
            url: BROWSER_LOGIN_URL.into(),
            finish_prefix: BROWSER_REDIRECT_URL.into(),
            field: "authorizationCode".into(),
        }
    }

    fn browser_code() -> SignInStep {
        SignInStep::Code {
            kind: CodeKind::Browser,
            hint: None,
            prompt: Some("Sign in, then paste the authorizationCode Epic shows.".into()),
            label: Some("Authorization code".into()),
            link: Some(Link {
                label: "Open Epic sign-in".into(),
                url: BROWSER_LOGIN_URL.into(),
            }),
        }
    }

    fn device_step(device: &crate::device_code::Device) -> SignInStep {
        SignInStep::Qr {
            payload: QrPayload(device.url.clone()),
            expires_at: Some(device.expires_at),
            link: Some(Link {
                label: "Open in browser".into(),
                url: device.url.clone(),
            }),
        }
    }

    /// Ends what a replaced or cancelled flow left: a device code's Switch session is killed.
    fn end_flow(&self, old: Flow) -> Option<JoinHandle<anyhow::Result<()>>> {
        match old {
            Flow::Device(device) => {
                self.runtime
                    .block_on(crate::device_code::end(self.http.as_ref(), device));
                None
            }
            Flow::Login(login) => Some(login),
            _ => None,
        }
    }

    /// Steps 1 to 3 of the device code sign-in: a new code, shown as a QR code and a link.
    fn begin_device(&self) -> StoreResult<SignInStep> {
        let clients = crate::device_code::Clients::load(self.service.root());
        let begun = self
            .runtime
            .block_on(crate::device_code::begin(self.http.as_ref(), clients));
        let mut flow = self.flow();
        match begun {
            Ok(device) => {
                let step = Self::device_step(&device);
                *flow = Flow::Device(device);
                Ok(step)
            }
            Err(error) => {
                *flow = Flow::Idle;
                Err(error)
            }
        }
    }

    /// One poll of a device code; the flow is `Polling` meanwhile.
    fn poll_device(&self, mut device: crate::device_code::Device) -> StoreResult<SignInStep> {
        use crate::device_code::{self as dc, Poll};
        let http = self.http.as_ref();
        match self.runtime.block_on(dc::poll(http, &mut device)) {
            Ok(Poll::Pending) => {
                let step = Self::device_step(&device);
                *self.flow() = Flow::Device(device);
                Ok(step)
            }
            Ok(Poll::Approved(switch_token)) => {
                let user = self
                    .runtime
                    .block_on(dc::finish(http, device, switch_token));
                let connected = user.and_then(|user| {
                    let connected = self
                        .runtime
                        .block_on(self.service.connect(&user))
                        .map_err(store_error);
                    // A session that was not kept could never be ended later: end it now.
                    if connected.is_err()
                        && let Some(token) = user["access_token"].as_str()
                    {
                        self.runtime.block_on(dc::kill(http, token));
                    }
                    connected
                });
                *self.flow() = Flow::Idle;
                connected?;
                self.finish_login(Ok(Ok(())))
            }
            Err(error) => {
                self.runtime.block_on(dc::end(http, device));
                *self.flow() = Flow::Idle;
                Err(error)
            }
        }
    }

    fn refuse_connected(&self) -> StoreResult<()> {
        if self.account()?.state == AccountState::Connected {
            return Err(StoreError::new(
                ErrorCategory::Conflict,
                ALREADY_SIGNED_IN,
                "An Epic account is already connected. Sign out before connecting a different account",
            ));
        }
        Ok(())
    }

    /// A method may start only while no login is running.
    fn may_begin(flow: &Flow) -> StoreResult<()> {
        if matches!(flow, Flow::Login(_) | Flow::Polling) {
            // A login already holds the code; Cancel or finish it first.
            return Err(Self::busy());
        }
        Ok(())
    }

    /// Legendary signs in with the page's code.
    fn start_login(&self, code: String) -> JoinHandle<anyhow::Result<()>> {
        let service = self.service.clone();
        self.runtime.spawn(async move {
            service.request("login", json!({ "code": code })).await?;
            Ok(())
        })
    }

    fn busy() -> StoreError {
        StoreError::new(
            ErrorCategory::Conflict,
            BUSY,
            "Epic Games is still connecting. Try again in a moment",
        )
    }

    fn finish_login(
        &self,
        joined: Result<anyhow::Result<()>, tokio::task::JoinError>,
    ) -> StoreResult<SignInStep> {
        joined
            .map_err(|_| {
                StoreError::new(
                    ErrorCategory::Internal,
                    STORE_FAILED,
                    "Epic sign in stopped. Sign in again",
                )
            })?
            .map_err(store_error)?;
        // The catalog belongs to the new session: the hook starts its sync.
        if let Some(after) = &self.after_sign_in
            && let Err(error) = after()
        {
            mygs_library::log::line(
                "epic",
                &format!(
                    "library sync after sign-in not started: {}",
                    mygs_library::log::redact(&format!("{error:#}"))
                ),
            );
        }
        Ok(SignInStep::Done {
            account: self.account()?,
        })
    }

    /// Blockers known before launch for an online launch of `game`.
    fn blockers(&self, game: &EpicGame) -> Vec<Blocker> {
        let blocker = |code: &str, category, message: String| Blocker {
            code: code.into(),
            category,
            message,
        };
        let mut blockers = vec![];
        if !game.installed {
            blockers.push(blocker(
                NOT_INSTALLED,
                ErrorCategory::Storage,
                "Install the game first".into(),
            ));
        }
        if self.pending_uninstall(&game.app_name) {
            blockers.push(blocker(
                BUSY,
                ErrorCategory::Conflict,
                "Finish the pending uninstall in Downloads before playing this game".into(),
            ));
        }
        // A game that plays offline always has a way to start.
        if game.installed && !game.can_run_offline {
            if let Some(owner) = &game.owner {
                blockers.push(blocker(
                    SIGNIN_REQUIRED,
                    ErrorCategory::Account,
                    EpicAccountRequired {
                        owner: owner.clone(),
                    }
                    .to_string(),
                ));
            } else if !self.signed_in() {
                blockers.push(blocker(
                    SIGNIN_REQUIRED,
                    ErrorCategory::Account,
                    EpicLaunchError::SessionRequired.message().into(),
                ));
            }
            if update_pending(game) {
                blockers.push(blocker(
                    UPDATE_REQUIRED,
                    ErrorCategory::Conflict,
                    EpicLaunchError::UpdateRequired.message().into(),
                ));
            }
        }
        blockers
    }

    /// The game's save folder and the Windows user directory it is in.
    fn save_folder(&self, game: &EpicGame) -> StoreResult<Option<(SaveFolder, PathBuf)>> {
        if !crate::has_cloud_saves(self.service.root(), &game.app_name) {
            return Ok(None);
        }
        let Some(user) = (self.cloud.save_user)(&game.app_name).map_err(store_error)? else {
            return Ok(None);
        };
        let folder = self
            .runtime
            .block_on(self.service.cloud_save_folder(&game.app_name, &user))
            .map_err(store_error)?;
        Ok(folder.map(|folder| (folder, user)))
    }

    /// When Epic was seen to hold every file of the prefix's user folders, for an uninstall
    /// that deletes them. `proven` is the record of saves that are the same now.
    fn holds_all(&self, proven: &SyncRecord, user: &Path) -> Option<u64> {
        let held = user_folders(user.parent().unwrap_or(user))
            .and_then(|users| holds_every_file(&proven.files, &users, crate::cloud::hash));
        match held {
            Ok(held) => held.then_some(proven.confirmed),
            Err(error) => {
                mygs_library::log::line("epic", &format!("cloud saves not proven: {error:#}"));
                None
            }
        }
    }

    fn sync_before(&self, folder: &SaveFolder, choice: CloudChoice) -> StoreResult<CloudState> {
        let (backup, app) = (self.cloud.backup.clone(), folder.app.clone());
        let place = folder.path.clone();
        let backup = move |path: &Path, pinned: bool| backup(&app, path, &place, pinned);
        match self.runtime.block_on(self.service.sync_before_play(
            folder,
            &self.cloud.records,
            choice,
            &backup,
        )) {
            Ok(true) => Ok(CloudState::Synced { at: Some(now()) }),
            Ok(false) => Ok(CloudState::LocalNewer),
            Err(error) => cloud_prompt(&error).map_or_else(|| Err(store_error(error)), Ok),
        }
    }

    fn upload_after_exit(&self, folder: &SaveFolder) -> StoreResult<CloudState> {
        let decided = self
            .runtime
            .block_on(self.service.upload_if_newer(folder, &self.cloud.records));
        match decided {
            Ok(Decision::Upload | Decision::InSync) => Ok(CloudState::Synced { at: Some(now()) }),
            // Epic's copy is newer: the next Play downloads it; a pending upload stays for it.
            Ok(Decision::Download) => Ok(CloudState::RemoteNewer),
            // A remote change meanwhile waits for the next launch's decision.
            Ok(Decision::Conflict(facts)) => Ok(conflict(&facts, None)),
            Ok(Decision::OtherAccount(facts)) => Ok(conflict(&facts, Some(other_account(&facts)))),
            Err(error) => {
                // Kept for the host's `cloud_upload` retry and the next launch.
                if let Err(noted) = self.service.note_pending_upload(&folder.app) {
                    mygs_library::log::line(
                        "epic",
                        &format!(
                            "pending upload not kept: {}",
                            mygs_library::log::redact(&format!("{noted:#}"))
                        ),
                    );
                }
                Err(store_error(error))
            }
        }
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn declared() -> Capabilities {
    Capabilities {
        supported: [
            Capability::Account,
            Capability::Download,
            Capability::Update,
            Capability::Verify,
            Capability::Repair,
            Capability::Move,
            Capability::Uninstall,
            Capability::Import,
            Capability::Launch,
        ]
        .into(),
        cloud: CloudCapability::StoreCloud,
    }
}

/// The service operation of a job action, for the actions Epic declares.
fn operation(action: JobAction) -> Option<&'static str> {
    match action {
        JobAction::Download => Some("install"),
        JobAction::Update => Some("update"),
        JobAction::Verify => Some("verify"),
        JobAction::Repair => Some("repair"),
        JobAction::Move => Some("move"),
        JobAction::Uninstall => Some("uninstall"),
        JobAction::Import => Some("import"),
    }
}

fn platform(name: &str) -> Platform {
    match name {
        "Linux" => Platform::Linux,
        "Mac" => Platform::Macos,
        _ => Platform::Windows,
    }
}

fn epic_platform(platform: Platform) -> &'static str {
    match platform {
        Platform::Linux => "Linux",
        Platform::Windows => "Windows",
        Platform::Macos => "Mac",
    }
}

/// Builds Epic offers; until the next sync only the installed or default one is known.
fn platforms(game: &EpicGame) -> Vec<Platform> {
    let mut listed: Vec<Platform> = game.platforms.iter().map(|p| platform(p)).collect();
    if listed.is_empty() {
        listed.push(platform(&game.platform));
    }
    listed.dedup();
    listed
}

pub(super) fn update_pending(game: &EpicGame) -> bool {
    game.installed && game.available_version.is_some() && game.available_version != game.version
}

/// The game's ids: its catalog item id as `epic-catalog`, when it is well-formed.
pub fn game_ids(game: &EpicGame) -> Vec<mygs_store_contract::Identity> {
    game.catalog_id
        .iter()
        .map(|value| mygs_store_contract::Identity {
            scheme: "epic-catalog".into(),
            value: value.clone(),
        })
        .filter(|id| mygs_store_contract::check_id(id).is_ok())
        .collect()
}

fn store_game(game: &EpicGame) -> StoreGame {
    StoreGame {
        id: game.app_name.clone(),
        title: game.title.clone(),
        artwork: Artwork {
            cover: game.cover_url.clone(),
            ..Artwork::default()
        },
        platform: platform(&game.platform),
        platforms: platforms(game),
        install: match (game.installed, update_pending(game)) {
            (false, _) => InstallState::NotInstalled,
            (true, true) => InstallState::UpdateAvailable,
            (true, false) => InstallState::Installed,
        },
        // MyGS installed it; another Epic account's ownership is a launch blocker.
        owner: game.installed.then_some(InstallOwner::Mygs),
        size: (game.install_size > 0).then_some(game.install_size),
        update_size: game.update_size.filter(|_| update_pending(game)),
        build: game.version.clone().filter(|_| game.installed),
        // The one copy Legendary knows, so the contract sees where it is.
        installations: game
            .install_path
            .clone()
            .filter(|_| game.installed)
            .map(|path| Installation {
                id: "mygs".into(),
                path,
                owner: InstallOwner::Mygs,
                build: game.version.clone(),
            })
            .into_iter()
            .collect(),
        selected_installation: None,
        cloud_saves: None,
        controllers: None,
        ids: game_ids(game),
    }
}

fn unknown_route() -> StoreError {
    StoreError::new(
        ErrorCategory::Internal,
        ROUTE_UNKNOWN,
        "Launch route is unknown",
    )
}

fn known_route(route: &str) -> StoreResult<()> {
    if route == ROUTE {
        Ok(())
    } else {
        Err(unknown_route())
    }
}

fn out_of_order() -> StoreError {
    StoreError::new(
        ErrorCategory::Account,
        SIGNIN_OUT_OF_ORDER,
        "Start signing in again",
    )
}

/// The code a finished sign-in page carries: `FINISH_PREFIX?code=...`, exactly one
/// non-empty code and no `error`. The same rules as the desktop's login window.
fn finish_code(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix(FINISH_PREFIX)
        .or_else(|| url.strip_prefix("https://localhost:443/launcher/authorized"))?;
    let query = rest.strip_prefix('?')?;
    if query.contains('#') {
        return None;
    }
    let mut code = None;
    for pair in query.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let (name, value) = (decode(name)?, decode(value)?);
        match name.as_str() {
            "error" => return None,
            "code" => {
                if code.is_some()
                    || value.trim().is_empty()
                    || value.len() > 4096
                    || value.chars().any(char::is_control)
                {
                    return None;
                }
                code = Some(value);
            }
            _ => {}
        }
    }
    code
}

/// Form decoding of one query part (`+` is a space, `%XX` a byte).
fn decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 2;
            }
            byte => out.push(byte),
        }
        i += 1;
    }
    String::from_utf8(out).ok()
}

fn side(saved: Option<u64>, bytes: u64, device: Option<String>) -> CloudSide {
    CloudSide {
        modified: saved,
        device,
        bytes: Some(bytes),
    }
}

fn other_account(facts: &ConflictFacts) -> String {
    facts
        .account_label
        .clone()
        .unwrap_or_else(|| "another Epic account".into())
}

fn conflict(facts: &ConflictFacts, other_account: Option<String>) -> CloudState {
    CloudState::Conflict {
        local: side(
            facts.local_saved,
            facts.local_bytes,
            Some("this host".into()),
        ),
        remote: side(
            facts.remote_saved,
            facts.remote_bytes,
            facts.remote_device.clone(),
        ),
        other_account,
    }
}

/// The shared conflict prompt the service returns before play, as conflict facts. `None`
/// for anything else (a failed sync stays an error).
fn cloud_prompt(error: &anyhow::Error) -> Option<CloudState> {
    let text = error.to_string();
    let prompt: Value = serde_json::from_str(text.strip_prefix("cloud-action-required:")?).ok()?;
    if prompt["state"] != "conflict" {
        return None;
    }
    let read = |key: &str| {
        let part = &prompt[key];
        side(
            part["saved"].as_u64(),
            part["bytes"].as_u64().unwrap_or(0),
            part["device"].as_str().map(str::to_owned),
        )
    };
    Some(CloudState::Conflict {
        local: read("local"),
        remote: read("remote"),
        other_account: (prompt["code"] == "other_account" || prompt["other_account"] == true).then(
            || {
                prompt["account"]
                    .as_str()
                    .unwrap_or("another Epic account")
                    .to_owned()
            },
        ),
    })
}

/// Legendary's arguments, with the exchange token (`-AUTH_PASSWORD=`), any other password
/// or token flag, and the value after a bare password or token flag kept secret.
fn launch_arguments(args: Vec<String>) -> LaunchArguments {
    let secret_name = |name: &str| {
        let name = name.to_ascii_lowercase();
        name.contains("password") || name.contains("token")
    };
    let mut arguments = LaunchArguments::default();
    // The value after a bare `-...password` or `-...token` flag is secret too.
    let mut value_is_secret = false;
    for argument in args {
        let flag = argument.starts_with('-');
        let secret = match argument.split_once('=') {
            Some((name, _)) => flag && secret_name(name),
            None => value_is_secret || (flag && secret_name(&argument)),
        };
        value_is_secret = flag && !argument.contains('=') && secret_name(&argument);
        if secret {
            arguments.push_secret(argument);
        } else {
            arguments.push(argument);
        }
    }
    arguments
}

/// Each prerequisite installer as a step the host runs before the launch.
fn prepare_steps(requirements: &[crate::Requirement]) -> StoreResult<Vec<PrepareStep>> {
    requirements
        .iter()
        .map(|requirement| {
            Ok(PrepareStep {
                label: requirement.name.clone(),
                payload: serde_json::to_value(requirement).map_err(|e| store_error(e.into()))?,
            })
        })
        .collect()
}

/// A launch failure that reached the owner as text (a launcher's stderr or an older host's
/// reply) carries the older wire code of an `EpicLaunchError`. Returns its typed error and
/// the launch-time choice that goes with it.
pub fn launch_failure(text: &str) -> Option<(StoreError, Option<Value>)> {
    EpicLaunchError::ALL
        .into_iter()
        .find(|cause| text.contains(cause.code()))
        .map(|cause| (store_error(anyhow::Error::new(cause)), cause.choice()))
}

pub(crate) fn not_installed() -> StoreError {
    StoreError::new(
        ErrorCategory::Storage,
        codes::NOT_INSTALLED,
        "This Epic game is not installed",
    )
}

pub(crate) fn installation_not_ready() -> StoreError {
    StoreError::new(
        ErrorCategory::Conflict,
        codes::INSTALLATION_NOT_READY,
        "Epic installation directory is unavailable",
    )
}

/// Maps a service failure to a typed store error. `message` is the service's owner-facing
/// text (or the launch class's); `detail` is the redacted full chain for the log.
pub fn store_error(error: anyhow::Error) -> StoreError {
    if let Some(typed) = error.downcast_ref::<StoreError>() {
        return typed.clone();
    }
    let (category, code, message) = classify(&error);
    StoreError::new(category, code, message)
        .with_detail(mygs_library::log::redact(&format!("{error:#}")).into_owned())
}

/// `store_error` for an error the caller keeps (a host reply that still shows its whole
/// text). The typed classes are read from the error; the text checks read the whole chain.
pub fn store_error_of(error: &anyhow::Error) -> StoreError {
    if let Some(typed) = error.downcast_ref::<StoreError>() {
        return typed.clone();
    }
    let chain = anyhow::anyhow!(format!("{error:#}"));
    let typed = error.downcast_ref::<EpicLaunchError>().is_some()
        || error.downcast_ref::<EpicAccountRequired>().is_some()
        || error.downcast_ref::<KeyringUnavailable>().is_some();
    let (category, code, message) = classify(if typed { error } else { &chain });
    StoreError::new(category, code, message)
        .with_detail(mygs_library::log::redact(&format!("{error:#}")).into_owned())
}

fn classify(error: &anyhow::Error) -> (ErrorCategory, &'static str, String) {
    use ErrorCategory as C;
    if let Some(launch) = error.downcast_ref::<EpicLaunchError>() {
        let (category, code) = match launch {
            EpicLaunchError::UpdateRequired | EpicLaunchError::UpdateOrOffline => {
                (C::Conflict, UPDATE_REQUIRED)
            }
            EpicLaunchError::ConnectionRequired | EpicLaunchError::Network => {
                (C::Temporary, CONNECTION_REQUIRED)
            }
            EpicLaunchError::SessionRequired => (C::Account, SIGNIN_REQUIRED),
            EpicLaunchError::RuntimeRequired => (C::Conflict, RUNTIME_REQUIRED),
            EpicLaunchError::ThirdPartyStoreRequired => {
                (C::Unsupported, codes::THIRD_PARTY_STORE_REQUIRED)
            }
            EpicLaunchError::MemoryRequired => (C::Unsupported, codes::MEMORY_REQUIRED),
            EpicLaunchError::Other => (C::Internal, STORE_FAILED),
        };
        return (category, code, launch.message().into());
    }
    if let Some(owner) = error.downcast_ref::<EpicAccountRequired>() {
        return (C::Account, SIGNIN_REQUIRED, owner.to_string());
    }
    if error.downcast_ref::<KeyringUnavailable>().is_some() {
        return (C::Account, KEYRING_LOCKED, crate::KEYRING_MESSAGE.into());
    }
    let text = error.to_string();
    if let Some(prompt) = text.strip_prefix("cloud-action-required:") {
        let prompt: Value = serde_json::from_str(prompt).unwrap_or_default();
        return if prompt["state"] == "conflict" {
            (
                C::Conflict,
                CLOUD_CONFLICT,
                "Saves changed here and in the cloud. Choose which to keep".into(),
            )
        } else {
            (
                C::Temporary,
                CLOUD_UNAVAILABLE,
                "Saves did not sync. Retry or play with this host's saves".into(),
            )
        };
    }
    let lower = text.to_ascii_lowercase();
    let any = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
    let (category, code) = if any(&[
        "connect epic games in accounts first",
        "sign in with that epic account",
        "reconnect epic",
    ]) {
        (C::Account, SIGNIN_REQUIRED)
    } else if any(&["authorization code", "sign in did not complete"]) {
        (C::Account, SIGNIN_REJECTED)
    } else if any(&["already connected"]) {
        (C::Conflict, ALREADY_SIGNED_IN)
    } else if any(&[
        "already queued",
        "queue is full",
        "cancel epic downloads before",
        "start once the host is ready",
        "pending uninstall",
    ]) {
        (C::Conflict, BUSY)
    } else if any(&["not in the synced library", "invalid epic app name"]) {
        (C::Internal, GAME_UNKNOWN)
    } else if any(&["no linux build", "unsupported epic game platform"]) {
        (C::Conflict, PLATFORM_UNAVAILABLE)
    } else if any(&[
        "epic games support is unavailable",
        "legendary is not installed",
        "could not start legendary",
        "no compatible runtime found",
        "proton needs umu-run",
        "provider runtime import was interrupted",
    ]) {
        (C::Conflict, ENVIRONMENT_REQUIRED)
    } else if any(&[
        "installation changed",
        "installation is not registered",
        "installation directory is unavailable",
    ]) {
        (C::Conflict, INSTALLATION_CHANGED)
    } else if any(&["is not installed"]) {
        (C::Storage, NOT_INSTALLED)
    } else {
        (C::Internal, STORE_FAILED)
    };
    (category, code, text)
}

/// A failed job, typed by the service already. It keeps that category, because the
/// job framework retries or asks the owner by it. Older failures without a typed code
/// are classified by their message, with a category fallback (`codes::fit`).
fn job_store_error(error: JobError) -> StoreError {
    if let Some(code) = &error.code
        && codes::category(code) == Some(error.category)
    {
        return StoreError::new(error.category, code.clone(), error.message)
            .with_detail(error.cause);
    }
    let (_, code, _) = classify(&anyhow::anyhow!(error.message.clone()));
    let code = match error.category {
        ErrorCategory::Account => SIGNIN_REQUIRED,
        ErrorCategory::Temporary => CONNECTION_REQUIRED,
        _ => code,
    };
    StoreError::new(
        error.category,
        codes::fit(code, error.category),
        error.message,
    )
    .with_detail(error.cause)
}

impl Store for EpicStore {
    fn identity(&self) -> StoreIdentity {
        Self::declared().0
    }

    fn shutdown(&self) {
        let device = {
            let mut flow = self.flow();
            if !matches!(*flow, Flow::Device(_)) {
                return;
            }
            std::mem::take(&mut *flow)
        };
        self.end_flow(device);
    }

    fn capabilities(&self) -> Capabilities {
        declared()
    }

    fn account(&self) -> StoreResult<Account> {
        // Without Legendary there is nothing to sign in to (`epic.status` `available`).
        if self.service.helper().is_err() {
            return Ok(Account {
                state: AccountState::Unavailable,
                name: None,
                avatar: None,
                message: Some("Epic Games support unavailable. Reinstall MyGS.".into()),
                synced_at: None,
                waiting: false,
            });
        }
        let (metadata, state) = self.service.accounts().state().map_err(store_error)?;
        let state = match state {
            "signed_in" => AccountState::Connected,
            "expired" => AccountState::Expired,
            "keyring_locked" => AccountState::Unavailable,
            _ => AccountState::SignedOut,
        };
        Ok(Account {
            name: metadata
                .and_then(|m| m.display_name)
                .filter(|_| state != AccountState::SignedOut),
            state,
            avatar: None,
            message: (state == AccountState::Unavailable)
                .then(|| crate::KEYRING_MESSAGE.to_owned()),
            synced_at: discover_cached_library(self.service.root())
                .ok()
                .and_then(|library| library.synced_at),
            waiting: false,
        })
    }

    fn sign_in_step(&self, input: SignInInput) -> StoreResult<SignInStep> {
        match input {
            SignInInput::Start => {
                self.refuse_connected()?;
                let old = {
                    let mut flow = self.flow();
                    Self::may_begin(&flow)?;
                    std::mem::replace(&mut *flow, Flow::Page)
                };
                self.end_flow(old);
                Ok(SignInStep::Choose {
                    methods: METHODS.to_vec(),
                })
            }
            SignInInput::Choose { method } if METHODS.contains(&method) => {
                self.refuse_connected()?;
                let old = {
                    let mut flow = self.flow();
                    Self::may_begin(&flow)?;
                    // Polling until the new code is there: other inputs answer `busy`.
                    std::mem::replace(&mut *flow, Flow::Polling)
                };
                // A new attempt replaces the old one, whose Switch session ends.
                self.end_flow(old);
                if method == SignInMethod::Qr {
                    return self.begin_device();
                }
                let mut flow = self.flow();
                match method {
                    SignInMethod::Browser => {
                        *flow = Flow::Code;
                        Ok(Self::browser_code())
                    }
                    SignInMethod::BrowserCapture => {
                        *flow = Flow::Code;
                        Ok(Self::browser_capture())
                    }
                    _ => {
                        *flow = Flow::Page;
                        Ok(Self::web_page())
                    }
                }
            }
            SignInInput::Choose { .. } => Err(StoreError::new(
                ErrorCategory::Account,
                codes::METHOD_UNAVAILABLE,
                "Epic signs in on its page",
            )),
            SignInInput::Code { code } => {
                let mut flow = self.flow();
                if !matches!(*flow, Flow::Code) {
                    return Err(out_of_order());
                }
                // Checked here so a wrong paste keeps the field; the text is never echoed.
                let code = crate::service::pasted_code(code.expose()).map_err(|_| {
                    StoreError::new(
                        ErrorCategory::Account,
                        SIGNIN_REJECTED,
                        "Paste the authorizationCode from Epic",
                    )
                })?;
                *flow = Flow::Login(self.start_login(code));
                Ok(SignInStep::Waiting {
                    message: "Connecting Epic Games".into(),
                })
            }
            SignInInput::WebPage { finish_url } => {
                let mut flow = self.flow();
                if !matches!(*flow, Flow::Page) {
                    return Err(out_of_order());
                }
                let code = finish_code(finish_url.expose()).ok_or_else(|| {
                    StoreError::new(
                        ErrorCategory::Account,
                        SIGNIN_REJECTED,
                        "Epic sign in did not complete. Sign in again",
                    )
                })?;
                *flow = Flow::Login(self.start_login(code));
                Ok(SignInStep::Waiting {
                    message: "Connecting Epic Games".into(),
                })
            }
            SignInInput::Continue => {
                let mut login = {
                    let mut flow = self.flow();
                    match std::mem::replace(&mut *flow, Flow::Polling) {
                        Flow::Login(login) => login,
                        Flow::Device(device) => {
                            drop(flow);
                            return self.poll_device(device);
                        }
                        Flow::Polling => return Err(Self::busy()),
                        other => {
                            *flow = other;
                            return Err(out_of_order());
                        }
                    }
                };
                let waited = self
                    .runtime
                    .block_on(async { tokio::time::timeout(LOGIN_WAIT, &mut login).await });
                match waited {
                    Ok(joined) => {
                        *self.flow() = Flow::Idle;
                        self.finish_login(joined)
                    }
                    Err(_) => {
                        *self.flow() = Flow::Login(login);
                        Ok(SignInStep::Waiting {
                            message: "Connecting Epic Games".into(),
                        })
                    }
                }
            }
            SignInInput::Cancel => {
                let login = {
                    let mut flow = self.flow();
                    if matches!(*flow, Flow::Polling) {
                        return Err(Self::busy());
                    }
                    std::mem::take(&mut *flow)
                };
                // A login only starts while no account is connected (Start refuses then), so
                // whatever it connected is this cancelled sign-in's: undo it.
                if let Some(login) = self.end_flow(login)
                    && matches!(self.runtime.block_on(login), Ok(Ok(())))
                {
                    self.request("logout", json!({}))?;
                }
                Ok(SignInStep::Done {
                    account: self.account()?,
                })
            }
            SignInInput::Accept { .. } | SignInInput::Password { .. } => Err(out_of_order()),
        }
    }

    fn sign_out(&self) -> StoreResult<()> {
        let login = {
            let mut flow = self.flow();
            if matches!(*flow, Flow::Polling) {
                return Err(Self::busy());
            }
            std::mem::take(&mut *flow)
        };
        if let Some(login) = self.end_flow(login) {
            let _ = self.runtime.block_on(login);
        }
        self.request("logout", json!({})).map(|_| ())
    }

    fn library(&self) -> StoreResult<Vec<StoreGame>> {
        let root = self.service.root();
        Ok(discover_cached_library(root)
            .map_err(store_error)?
            .games
            .iter()
            .map(|game| StoreGame {
                cloud_saves: Some(crate::cloud::has_cloud_saves(root, &game.app_name)),
                ..store_game(game)
            })
            .collect())
    }

    fn sync(&self) -> StoreResult<()> {
        self.request("sync", json!({})).map(|_| ())
    }

    fn plan_install(&self, request: &InstallRequest) -> StoreResult<InstallPlan> {
        declared().require(request.action.into())?;
        let op = operation(request.action).expect("declared actions have an operation");
        let game = self.game(&request.game)?;
        if let Some(chosen) = request.platform
            && !platforms(&game).contains(&chosen)
        {
            return Err(StoreError::new(
                ErrorCategory::Conflict,
                PLATFORM_UNAVAILABLE,
                "This Epic game has no build for that platform",
            ));
        }
        let mut payload = json!({ "app_name": game.app_name });
        let refused = |message: &str| {
            StoreError::new(ErrorCategory::Internal, codes::INVALID_REQUEST, message)
        };
        let mut moving = None;
        match request.action {
            JobAction::Download => {
                if let Some(location) = &request.location {
                    payload["install_dir"] = json!(location);
                }
            }
            JobAction::Import => {
                if game.installed {
                    return Err(StoreError::new(
                        ErrorCategory::Conflict,
                        codes::ALREADY_INSTALLED,
                        "This Epic game is already installed",
                    ));
                }
                let source = request.source.as_ref().ok_or_else(|| {
                    StoreError::new(
                        ErrorCategory::Storage,
                        codes::SOURCE_REQUIRED,
                        "Choose the folder with the game's files",
                    )
                })?;
                if !source.is_absolute() || !source.is_dir() {
                    return Err(refused("Choose the folder with the game's files"));
                }
                payload["install_dir"] = json!(source);
            }
            JobAction::Move => {
                let location = request
                    .location
                    .as_deref()
                    .ok_or_else(|| refused("Choose a folder to move the game to"))?;
                let current = game
                    .install_path
                    .clone()
                    .filter(|_| game.installed)
                    .ok_or_else(not_installed)?;
                let checked = mygs_store_contract::move_target(&current, location)?;
                payload["install_dir"] = json!(checked.target);
                moving = Some(checked);
            }
            _ => {}
        }
        if let Some(chosen) = request.platform {
            payload["platform"] = json!(epic_platform(chosen));
        }
        let spec = self
            .service
            .job_spec(op, game.clone(), &payload)
            .map_err(store_error)?;
        // As `epic.install` did before submitting: Legendary must be there, and an owner's
        // install lets automatic updates run again after a shutdown.
        self.service.helper().map_err(store_error)?;
        self.service.resume_after_stop();
        let (path, bytes) = match (request.action, &moving) {
            (JobAction::Move, Some(checked)) => (
                checked
                    .target
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| checked.target.clone()),
                checked.bytes,
            ),
            (JobAction::Import, _) => (spec.install_dir.clone().unwrap_or_default(), 0),
            (JobAction::Download, _) => (
                self.service
                    .install_base(spec.install_dir.clone())
                    .map_err(store_error)?,
                game.install_size,
            ),
            (action, _) => (
                game.install_path.clone().ok_or_else(|| {
                    store_error(anyhow::anyhow!(
                        "Epic installation directory is unavailable"
                    ))
                })?,
                match action {
                    JobAction::Update => game.update_size.unwrap_or(0),
                    _ => 0,
                },
            ),
        };
        Ok(InstallPlan {
            game: game.app_name.clone(),
            action: request.action,
            title: Some(game.title.clone()),
            cover: game.cover_url.clone(),
            locations: vec![LocationNeed {
                path,
                bytes,
                free: None,
            }],
            download_bytes: (bytes > 0
                && matches!(request.action, JobAction::Download | JobAction::Update))
            .then_some(bytes),
            languages: request.languages.clone(),
            transfer: Some("Legendary".into()),
            payload: serde_json::to_value(&spec).map_err(|e| store_error(e.into()))?,
        })
    }

    fn job_worker(&self, action: JobAction) -> StoreResult<Arc<dyn JobWorker>> {
        declared().require(action.into())?;
        Ok(Arc::new(EpicWorker {
            service: self.service.clone(),
            runtime: self.runtime.clone(),
            action,
        }))
    }

    fn partial_data(
        &self,
        busy: &std::collections::BTreeSet<String>,
    ) -> StoreResult<Vec<mygs_store_contract::PartialData>> {
        let busy = busy
            .iter()
            .map(|game| game.strip_prefix("epic:").unwrap_or(game).to_owned())
            .collect();
        self.service.partial_data(&busy).map_err(store_error)
    }
    fn discard_partial_data(
        &self,
        game: &str,
        stop: &dyn mygs_library::sweep::Stop,
    ) -> StoreResult<mygs_library::sweep::Swept> {
        self.service
            .discard_partial_data(game.strip_prefix("epic:").unwrap_or(game), stop)
            .map_err(store_error)
    }
    fn route_facts(&self, game: &str, evidence: &[EvidenceRecord]) -> StoreResult<RouteFacts> {
        declared().require(Capability::Launch)?;
        let found = self.game(game)?;
        let build = found.version.clone().filter(|_| found.installed);
        Ok(RouteFacts {
            game: found.app_name.clone(),
            routes: vec![Route {
                id: ROUTE.into(),
                label: "Epic Games".into(),
                blockers: self.blockers(&found),
                evidence: RouteEvidence::select(evidence, &found.app_name, build.as_deref(), ROUTE),
            }],
            build,
            preferred: Some(ROUTE.into()),
        })
    }

    /// Local checks: an online launch needs the account and a current build; an
    /// offline launch needs a game that plays offline, and then neither.
    fn readiness(&self, request: &LaunchRequest) -> StoreResult<Readiness> {
        declared().require(Capability::Launch)?;
        known_route(&request.route)?;
        let game = self.game(&request.game)?;
        let offline = request.offline && game.can_run_offline;
        let check = |code: &str, passed: bool, message: &str| ReadinessCheck {
            code: code.into(),
            passed,
            message: message.into(),
        };
        let account_message = game
            .owner
            .clone()
            .map(|owner| EpicAccountRequired { owner }.to_string())
            .unwrap_or_else(|| EpicLaunchError::SessionRequired.message().into());
        Ok(Readiness {
            route: request.route.clone(),
            checks: vec![
                check(
                    NOT_INSTALLED,
                    game.installed && game.install_path.as_deref().is_some_and(Path::is_dir),
                    "Install the game first",
                ),
                check(
                    BUSY,
                    !self.pending_uninstall(&game.app_name),
                    "Finish the pending uninstall in Downloads before playing this game",
                ),
                check(
                    CONNECTION_REQUIRED,
                    !request.offline || game.can_run_offline,
                    EpicLaunchError::ConnectionRequired.message(),
                ),
                check(
                    SIGNIN_REQUIRED,
                    offline || (game.owner.is_none() && self.signed_in()),
                    &account_message,
                ),
                check(
                    UPDATE_REQUIRED,
                    offline || !update_pending(&game),
                    if game.can_run_offline {
                        EpicLaunchError::UpdateOrOffline.message()
                    } else {
                        EpicLaunchError::UpdateRequired.message()
                    },
                ),
            ],
            pending: vec![],
        })
    }

    /// The recipe as the host's Epic launch uses it: prerequisite installers become
    /// `prepare` steps, Legendary's offline answer marks local saves newer here,
    /// and the Wine prefix is `prefix`. The exchange token stays a secret argument.
    fn recipe(&self, request: &LaunchRequest) -> StoreResult<LaunchRecipe> {
        declared().require(Capability::Launch)?;
        let game = self.game(&request.game)?;
        known_route(&request.route)?;
        let action = request.offline.then_some(PLAY_OFFLINE);
        let recipe = self
            .runtime
            .block_on(self.service.launch_recipe_for(
                &game.app_name,
                request.runtime_retry.as_deref(),
                action,
            ))
            .map_err(store_error)?;
        if self.service.half_placed(&game.app_name) {
            let app = &game.app_name;
            let settled = if self.save_folder(&game)?.is_some() {
                self.runtime.block_on(self.service.settle_saves(app))
            } else {
                let backup = |path: &Path| (self.cloud.backup)(app, path, path, true);
                self.runtime
                    .block_on(self.service.release_saves(app, &backup))
            };
            settled.map_err(store_error)?;
        }
        if recipe.offline && crate::has_cloud_saves(self.service.root(), &game.app_name) {
            // As the host's launch did: a failure is logged and the launch goes on.
            if let Err(error) = self
                .service
                .mark_played_offline(&game.app_name, &self.cloud.records)
            {
                mygs_library::log::line(
                    "epic",
                    &format!(
                        "offline play not recorded: {}",
                        mygs_library::log::redact(&format!("{error:#}"))
                    ),
                );
            }
        }
        Ok(LaunchRecipe {
            route: ROUTE.into(),
            executable: recipe.executable,
            arguments: launch_arguments(recipe.args),
            environment: recipe.env,
            working_directory: Some(recipe.cwd),
            compatibility_tool: None,
            progress_location: None,
            prepare: prepare_steps(&recipe.requirements)?,
            played_offline: recipe.offline,
            prefix: recipe.prefix,
        })
    }

    /// The account session is renewed where it is about to run out; nothing is prepared
    /// per game (an Epic launch gets its token in its own run).
    fn get_ready(&self, game: Option<&str>, _stop: &dyn StopSignal) -> StoreResult<()> {
        if game.is_some() {
            return Ok(());
        }
        let refused =
            |code, message: &str| Err(StoreError::new(ErrorCategory::Account, code, message));
        // The host asks often. The session (a keyring read) is looked at every five minutes,
        // well inside the fifteen a renewal runs ahead of the token's end.
        let due = {
            let mut checked = self
                .renewal_checked
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let due = checked.is_none_or(|at| at.elapsed() >= Duration::from_secs(300));
            if due {
                *checked = Some(std::time::Instant::now());
            }
            due
        };
        if due && let Err(failed) = self.runtime.block_on(self.service.renew_session()) {
            // A renewal that could not run (no network) is not an account answer: the
            // saved state below still is.
            mygs_library::log::line(
                "epic",
                &format!(
                    "Epic session not renewed: {}",
                    mygs_library::log::redact(&format!("{failed:#}"))
                ),
            );
        }
        let (_, state) = self.service.accounts().state().map_err(store_error)?;
        match state {
            "signed_in" => Ok(()),
            "keyring_locked" => refused(KEYRING_LOCKED, crate::KEYRING_MESSAGE),
            _ => refused(SIGNIN_REQUIRED, "Sign in to Epic Games"),
        }
    }

    /// Runs one prerequisite installer the recipe listed, under the host's launch progress.
    /// A stop kills the installer's whole process group and answers `cancelled`.
    fn prepare(&self, game: &str, step: &PrepareStep, stop: &dyn StopSignal) -> StoreResult<()> {
        declared().require(Capability::Launch)?;
        let requirement: crate::Requirement = serde_json::from_value(step.payload.clone())
            .map_err(|_| {
                StoreError::new(
                    ErrorCategory::Internal,
                    JOB_MISMATCH,
                    "Epic launch preparation is invalid",
                )
            })?;
        self.game(game)?;
        let (stop_tx, stop_rx) = watch::channel(stop.stopped());
        let result = self.runtime.block_on(async {
            let install =
                crate::prerequisites::install_until(std::slice::from_ref(&requirement), stop_rx);
            tokio::pin!(install);
            let mut poll = tokio::time::interval(STOP_POLL);
            loop {
                tokio::select! {
                    result = &mut install => break result,
                    _ = poll.tick() => {
                        if stop.stopped() {
                            stop_tx.send_replace(true);
                        }
                    }
                }
            }
        });
        match result {
            Ok(()) => Ok(()),
            Err(error) if error.is::<crate::prerequisites::Stopped>() => Err(StoreError::new(
                ErrorCategory::Cancelled,
                CANCELLED,
                "Launch preparation was stopped",
            )),
            Err(error) => Err(store_error(error)),
        }
    }

    fn cloud(&self, game: &str, request: CloudRequest) -> StoreResult<CloudState> {
        let found = self.game(game)?;
        let uploads = matches!(
            request,
            CloudRequest::UploadAfterExit | CloudRequest::Resolve(Choice::Local)
        );
        // Legendary uploads nothing for a game that is gone.
        if uploads && !found.installed {
            return Ok(CloudState::NotTracked);
        }
        let Some((folder, user)) = self.save_folder(&found)? else {
            return Ok(CloudState::NotTracked);
        };
        // Another Epic account's saves never go to this one's cloud.
        if found.owner.is_some() {
            return Ok(CloudState::NotTracked);
        }
        match request {
            CloudRequest::State => {
                let (decision, proven) = self
                    .runtime
                    .block_on(self.service.cloud_decision(&folder, &self.cloud.records))
                    .map_err(store_error)?;
                let held = proven.and_then(|record| self.holds_all(&record, &user));
                Ok(match decision {
                    Decision::InSync if held.is_some() => CloudState::Synced { at: held },
                    // No proof for an uninstall: not read from Epic, or not every file.
                    Decision::InSync | Decision::Download => CloudState::NotTracked,
                    Decision::Upload => CloudState::LocalNewer,
                    Decision::Conflict(facts) => conflict(&facts, None),
                    Decision::OtherAccount(facts) => conflict(&facts, Some(other_account(&facts))),
                })
            }
            CloudRequest::DownloadBeforeLaunch => self.sync_before(&folder, CloudChoice::Sync),
            CloudRequest::Resolve(Choice::Local) => {
                self.sync_before(&folder, CloudChoice::UseLocal)
            }
            CloudRequest::Resolve(Choice::Remote) => {
                self.sync_before(&folder, CloudChoice::UseRemote)
            }
            CloudRequest::UploadAfterExit => self.upload_after_exit(&folder),
        }
    }

    /// `upload_after_exit` and `sync_before` answer `Synced` for an upload only once MyGS has
    /// read it back from Epic.
    fn confirms_uploads(&self) -> bool {
        true
    }

    fn extras(&self, game: Option<&str>) -> StoreResult<mygs_page::Description> {
        crate::page::describe(self, game)
    }

    fn extra_action(&self, game: Option<&str>, action: &str, _input: Value) -> StoreResult<Value> {
        match (game, action) {
            (None, "legendary.check") => {
                let status = self.request("status", json!({}))?;
                Ok(json!({ "available": status["available"] == true }))
            }
            _ => Err(StoreError::new(
                ErrorCategory::Unsupported,
                ACTION_UNKNOWN,
                "Epic Games has no such action",
            )),
        }
    }
}

/// Runs one Epic job through the service's Legendary transfer.
struct EpicWorker {
    service: EpicService,
    runtime: Handle,
    action: JobAction,
}

impl JobWorker for EpicWorker {
    fn run(
        &self,
        job: &JobInput,
        progress: &dyn ProgressSink,
        stop: &dyn StopSignal,
    ) -> StoreResult<JobOutcome> {
        let spec: JobSpec = serde_json::from_value(job.payload.clone()).map_err(|_| {
            StoreError::new(
                ErrorCategory::Internal,
                JOB_MISMATCH,
                "Epic job details are invalid",
            )
        })?;
        if Some(spec.kind.as_str()) != operation(self.action) {
            return Err(StoreError::new(
                ErrorCategory::Internal,
                JOB_MISMATCH,
                "Job reached the wrong worker",
            ));
        }
        if job.cancelled && job.keep_data {
            // The service's cancel run drops partial data; keeping it means not running it.
            return Ok(JobOutcome::Stopped);
        }
        let record = JobRecord {
            id: job.id.clone(),
            kind: JobKind::from(self.action),
            store: "epic".into(),
            game_id: Some(format!("epic:{}", spec.app_name)),
            title: None,
            cover: None,
            created: 0,
            updated: 0,
            order: 0,
            phase: if job.cancelled {
                JobPhase::Cancelled
            } else {
                JobPhase::Running
            },
            status: String::new(),
            progress: Progress::from(job.progress.clone()),
            last_error: None,
            last_error_code: None,
            last_error_input: None,
            history: vec![],
            payload: job.payload.clone(),
            stage: None,
            extension: None,
            step: None,
        };
        let (result, mut latest) = self.runtime.block_on(async {
            let (progress_tx, mut reports) = watch::channel(record.progress.clone());
            let (stop_tx, stop_rx) = watch::channel(stop.stopped());
            let transfer = self.service.transfer(&record, progress_tx, stop_rx);
            tokio::pin!(transfer);
            let mut poll = tokio::time::interval(STOP_POLL);
            let mut open = true;
            let result = loop {
                tokio::select! {
                    result = &mut transfer => break result,
                    changed = reports.changed(), if open => match changed {
                        Ok(()) => progress.report(reports.borrow_and_update().clone().into()),
                        Err(_) => open = false,
                    },
                    _ = poll.tick() => {
                        if stop.stopped() {
                            stop_tx.send_replace(true);
                        }
                    }
                }
            };
            let latest = reports.borrow().clone();
            (result, latest)
        });
        latest.bytes_per_second = None;
        latest.eta_seconds = None;
        if matches!(&result, Ok(Outcome::Completed(_))) {
            latest.fraction = Some(1.0);
            latest.done = latest.total.or(latest.done);
            latest.step = None;
        }
        progress.report(latest.into());
        match result {
            Ok(Outcome::Completed(value)) => Ok(JobOutcome::Completed(value)),
            Ok(Outcome::Stopped) => Ok(JobOutcome::Stopped),
            Err(error) => Err(job_store_error(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapped(error: anyhow::Error) -> (ErrorCategory, String) {
        let mapped = store_error(error);
        mygs_store_contract::codes::check(&mapped).unwrap();
        (mapped.category, mapped.code)
    }

    /// A launch failure arrives as text with the older wire code (`epic-update-required:
    /// ...`); the adapter turns it into the shared code and the launch-time choice.
    #[test]
    fn launch_failure_text_becomes_a_typed_error() {
        let offline = crate::launch_failure(
            "epic-update-or-offline: Update available. Update the game or play offline.",
        )
        .unwrap();
        assert_eq!(
            (offline.0.category, offline.0.code.as_str()),
            (ErrorCategory::Conflict, UPDATE_REQUIRED)
        );
        assert_eq!(
            offline.1,
            Some(
                json!({"choice":"epic_update","actions":["epic-update-and-play","epic-play-offline","cancel"]})
            )
        );
        let update = crate::launch_failure("epic-update-required: x").unwrap();
        assert_eq!(update.0.code, UPDATE_REQUIRED);
        assert_eq!(
            update.1.unwrap()["actions"],
            json!(["epic-update-and-play", "cancel"])
        );
        let connection =
            crate::launch_failure("epic-connection-required: This game needs a connection")
                .unwrap();
        assert_eq!(
            (connection.0.category, connection.0.code.as_str()),
            (ErrorCategory::Temporary, CONNECTION_REQUIRED)
        );
        assert_eq!(
            connection.0.message,
            EpicLaunchError::ConnectionRequired.message()
        );
        assert_eq!(connection.1.unwrap()["choice"], "epic_connection");
        // A network failure has the same code but offers no connection choice.
        let network =
            crate::launch_failure("epic-network: Epic Games could not be reached").unwrap();
        assert_eq!(network.0.code, CONNECTION_REQUIRED);
        assert_eq!(network.1, None);
        assert!(crate::launch_failure("Local game exited unsuccessfully.").is_none());
        assert_eq!(
            crate::store_error(anyhow::anyhow!("Connect Epic Games in Accounts first")).code,
            SIGNIN_REQUIRED
        );
    }

    #[test]
    fn launch_classes_map_to_stable_codes() {
        use ErrorCategory as C;
        for (class, category, code) in [
            (
                EpicLaunchError::UpdateRequired,
                C::Conflict,
                UPDATE_REQUIRED,
            ),
            (
                EpicLaunchError::UpdateOrOffline,
                C::Conflict,
                UPDATE_REQUIRED,
            ),
            (
                EpicLaunchError::ConnectionRequired,
                C::Temporary,
                CONNECTION_REQUIRED,
            ),
            (EpicLaunchError::Network, C::Temporary, CONNECTION_REQUIRED),
            (
                EpicLaunchError::SessionRequired,
                C::Account,
                SIGNIN_REQUIRED,
            ),
            (
                EpicLaunchError::RuntimeRequired,
                C::Conflict,
                RUNTIME_REQUIRED,
            ),
            (EpicLaunchError::Other, C::Internal, STORE_FAILED),
            (
                EpicLaunchError::ThirdPartyStoreRequired,
                C::Unsupported,
                codes::THIRD_PARTY_STORE_REQUIRED,
            ),
        ] {
            assert_eq!(mapped(class.into()), (category, code.into()), "{class:?}");
        }
        // The anti-cheat runtime error carries a context naming the Steam app.
        let runtime = anyhow::Error::new(EpicLaunchError::RuntimeRequired)
            .context("EasyAntiCheat runtime (Steam app 1826330) is not installed");
        let error = store_error(runtime);
        assert_eq!(error.code, RUNTIME_REQUIRED);
        assert_eq!(error.message, EpicLaunchError::RuntimeRequired.message());
        assert!(error.detail.contains("1826330"));
    }

    #[tokio::test]
    async fn third_party_store_diagnostic_fails_install_and_update_on_zero_exit() {
        use crate::process::{ProcessRequest, job_error, run};
        use std::{fs, os::unix::fs::PermissionsExt};

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("legendary");
        fs::write(
            &script,
            "#!/bin/sh\n\
             if [ \"$3\" != --update-only ]; then exec >&2; fi\n\
             echo '[cli] ERROR: The selected title has to be installed via a third-party store: UbisoftConnect'\n\
             exit 0\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();

        let class = EpicLaunchError::ThirdPartyStoreRequired;
        assert_eq!(class.code(), "third-party-store-required");
        for update in [false, true] {
            let mut args = vec!["install".into(), "fixture".into()];
            if update {
                args.push("--update-only".into());
            }
            let error = run(ProcessRequest {
                executable: &script,
                config_dir: &dir.path().join("config"),
                run_dir: None,
                args: &args,
                stdin: None,
                timeout: Duration::from_secs(5),
                cancel: None,
                progress: None,
                capture_json: false,
            })
            .await
            .unwrap_err();
            assert_eq!(error.downcast_ref::<EpicLaunchError>(), Some(&class));
            let job = job_error(&error);
            assert_eq!(job.category, ErrorCategory::Unsupported);
            assert_eq!(job.code.as_deref(), Some(class.code()));
            assert_eq!(
                job.message,
                "Use the other store's launcher to install this game."
            );
            let failure = job_store_error(job);
            codes::check(&failure).unwrap();
            assert_eq!(failure.code, class.code());
        }
    }

    #[tokio::test]
    async fn legendary_install_retries_shared_memory_failure_once() {
        use crate::process::{ProcessRequest, job_error, run};
        use std::{fs, os::unix::fs::PermissionsExt};

        for (hint, operation_flag, retry_args, retry_succeeds) in [
            (
                r#". Try running legendary with "--enable-reordering" to reduce memory usage, or use "--max-shared-memory 3135" t..."#,
                "--yes",
                "--max-shared-memory 3135",
                true,
            ),
            (
                r#". Use "--max-shared-memory 9000""#,
                "--update-only",
                "--enable-reordering",
                true,
            ),
            ("", "--repair", "--max-shared-memory 3104", true),
            (
                r#". Use "--max-shared-memory 3135""#,
                "--yes",
                "--max-shared-memory 3135",
                false,
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let script = dir.path().join("legendary");
            let config = dir.path().join("config");
            let fixture = format!(
                r#"#!/bin/sh
printf '%s\n' "$*" >> "$LEGENDARY_CONFIG_PATH/attempts"
[ "$1 $2 $3" = "install fixture {operation_flag}" ] || exit 2
shift 3
if [ "$#" -ne 0 ]; then
    [ "$*" = "{retry_args}" ] || exit 2
    {}
fi
echo 'MemoryError: Current shared memory cache is smaller than required: 2048.0 MiB < 3103.0 MiB{hint}' >&2
exit 1
"#,
                if retry_succeeds { "exit 0" } else { "" }
            );
            fs::write(&script, fixture).unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();

            let result = run(ProcessRequest {
                executable: &script,
                config_dir: &config,
                run_dir: None,
                args: &["install".into(), "fixture".into(), operation_flag.into()],
                stdin: None,
                timeout: Duration::from_secs(5),
                cancel: None,
                progress: None,
                capture_json: false,
            })
            .await;
            assert_eq!(
                fs::read_to_string(config.join("attempts")).unwrap(),
                format!(
                    "install fixture {operation_flag}\ninstall fixture {operation_flag} {retry_args}\n"
                )
            );
            if retry_succeeds {
                result.unwrap();
            } else {
                let error = result.unwrap_err();
                assert_eq!(
                    error.downcast_ref::<EpicLaunchError>(),
                    Some(&EpicLaunchError::MemoryRequired)
                );
                let failure = job_store_error(job_error(&error));
                assert_eq!(failure.category, ErrorCategory::Unsupported);
                assert_eq!(failure.code, "memory-required");
                assert_eq!(
                    failure.message,
                    "This game needs more memory than Epic downloads can use here."
                );
            }
        }
    }

    #[test]
    fn service_messages_map_to_stable_codes() {
        use ErrorCategory as C;
        let cases: &[(anyhow::Error, C, &str)] = &[
            (
                EpicAccountRequired {
                    owner: "Other".into(),
                }
                .into(),
                C::Account,
                SIGNIN_REQUIRED,
            ),
            (
                anyhow::anyhow!("Connect Epic Games in Accounts first"),
                C::Account,
                SIGNIN_REQUIRED,
            ),
            (
                anyhow::anyhow!("Owned by Other. Sign in with that Epic account to update it"),
                C::Account,
                SIGNIN_REQUIRED,
            ),
            (
                anyhow::Error::new(KeyringUnavailable).context(KeyringUnavailable),
                C::Account,
                KEYRING_LOCKED,
            ),
            (
                anyhow::anyhow!("Paste a valid Epic authorization code"),
                C::Account,
                SIGNIN_REJECTED,
            ),
            (
                anyhow::anyhow!(
                    "An Epic account is already connected. Sign out before connecting a different account"
                ),
                C::Conflict,
                ALREADY_SIGNED_IN,
            ),
            (
                anyhow::anyhow!("An operation for this Epic game is already queued"),
                C::Conflict,
                BUSY,
            ),
            (
                anyhow::anyhow!("Epic download queue is full"),
                C::Conflict,
                BUSY,
            ),
            (
                anyhow::anyhow!("Cancel Epic downloads before changing the account"),
                C::Conflict,
                BUSY,
            ),
            (
                anyhow::anyhow!(
                    "Finish the pending uninstall in Downloads before playing this game"
                ),
                C::Conflict,
                BUSY,
            ),
            (
                anyhow::anyhow!(
                    "Epic game is not in the synced library. Sync your Epic library first"
                ),
                C::Internal,
                GAME_UNKNOWN,
            ),
            (
                anyhow::anyhow!("This Epic game is not installed"),
                C::Storage,
                NOT_INSTALLED,
            ),
            (
                anyhow::anyhow!("This Epic game has no Linux build"),
                C::Conflict,
                PLATFORM_UNAVAILABLE,
            ),
            (
                anyhow::anyhow!(
                    "Legendary is not installed. Install Legendary separately and select its executable in Epic settings"
                ),
                C::Conflict,
                ENVIRONMENT_REQUIRED,
            ),
            (
                anyhow::anyhow!("Epic Games support is unavailable. Reinstall MyGS"),
                C::Conflict,
                ENVIRONMENT_REQUIRED,
            ),
            (
                anyhow::anyhow!("No compatible runtime found"),
                C::Conflict,
                ENVIRONMENT_REQUIRED,
            ),
            (
                anyhow::anyhow!("Proton needs umu-run or an existing Steam client directory"),
                C::Conflict,
                ENVIRONMENT_REQUIRED,
            ),
            (
                anyhow::anyhow!("Epic installation changed. Refresh the library before playing"),
                C::Conflict,
                INSTALLATION_CHANGED,
            ),
            (anyhow::anyhow!("something else"), C::Internal, STORE_FAILED),
        ];
        for (error, category, code) in cases {
            let (got_category, got_code, _) = classify(error);
            mygs_store_contract::codes::check_pair(got_code, got_category).unwrap();
            assert_eq!((got_category, got_code), (*category, *code), "{error}");
        }
    }

    #[test]
    fn cloud_prompts_map_to_conflict_facts_or_errors() {
        let conflict = anyhow::anyhow!(
            "cloud-action-required:{}",
            json!({"code":"versions_diverged","state":"conflict","actions":[],"choice":"cloud_conflict",
                "local":{"saved":10,"bytes":3,"device":"this host"},
                "remote":{"saved":20,"bytes":5,"device":null},"account":null})
        );
        assert_eq!(
            cloud_prompt(&conflict),
            Some(CloudState::Conflict {
                local: side(Some(10), 3, Some("this host".into())),
                remote: side(Some(20), 5, None),
                other_account: None,
            })
        );
        assert_eq!(
            mapped(conflict),
            (ErrorCategory::Conflict, CLOUD_CONFLICT.into())
        );
        let other = anyhow::anyhow!(
            "cloud-action-required:{}",
            json!({"code":"other_account","state":"conflict","local":{},"remote":{},"account":null})
        );
        assert!(matches!(
            cloud_prompt(&other),
            Some(CloudState::Conflict { other_account: Some(name), .. }) if name == "another Epic account"
        ));
        let failed = anyhow::anyhow!(
            "cloud-action-required:{}",
            json!({"code":"sync_failed","state":"failed","actions":["cloud-retry","cloud-local"]})
        );
        assert_eq!(cloud_prompt(&failed), None);
        assert_eq!(
            mapped(failed),
            (ErrorCategory::Temporary, CLOUD_UNAVAILABLE.into())
        );
    }

    #[test]
    fn job_failures_keep_their_category_and_redacted_cause() {
        let error = job_store_error(JobError {
            retry_after: None,
            category: ErrorCategory::Account,
            code: None,
            message: "Reconnect Epic in Accounts".into(),
            cause: "invalid_grant".into(),
            input: None,
        });
        assert_eq!(
            (error.category, error.code.as_str()),
            (ErrorCategory::Account, SIGNIN_REQUIRED)
        );
        assert_eq!(error.detail, "invalid_grant");
        let temporary = job_store_error(JobError {
            retry_after: None,
            category: ErrorCategory::Temporary,
            code: None,
            message: "Network error".into(),
            cause: String::new(),
            input: None,
        });
        assert_eq!(temporary.code, CONNECTION_REQUIRED);
        // The job keeps its category; a service code of another category falls back.
        let busy = |category| {
            job_store_error(JobError {
                retry_after: None,
                category,
                code: None,
                message: "Finish the pending uninstall before installing or updating this game"
                    .into(),
                cause: String::new(),
                input: None,
            })
        };
        for (category, code) in [
            (ErrorCategory::Conflict, BUSY),
            (ErrorCategory::Internal, STORE_FAILED),
            (ErrorCategory::Storage, codes::STORAGE),
            (ErrorCategory::Cancelled, CANCELLED),
        ] {
            let mapped = busy(category);
            assert_eq!((mapped.category, mapped.code.as_str()), (category, code));
            codes::check(&mapped).unwrap();
        }
    }

    #[test]
    fn exchange_tokens_are_secret_arguments() {
        let arguments = launch_arguments(
            [
                "--offline-run",
                "-AUTH_LOGIN=unused",
                "-AUTH_PASSWORD=live-exchange-token",
                "-AUTH_TYPE=exchangecode",
                "-epicapp=game",
                "-ExchangeToken=other-token",
                "-password",
                "bare-flag-secret",
                "-windowed",
            ]
            .map(String::from)
            .to_vec(),
        );
        assert_eq!(
            arguments.plain().collect::<Vec<_>>(),
            [
                "--offline-run",
                "-AUTH_LOGIN=unused",
                "-AUTH_TYPE=exchangecode",
                "-epicapp=game",
                "-windowed"
            ]
        );
        assert_eq!(
            arguments.command_line()[2],
            "-AUTH_PASSWORD=live-exchange-token"
        );
        assert_eq!(arguments.command_line()[7], "bare-flag-secret");
        assert_eq!(arguments.len(), 9);
        let shown = format!("{arguments:?}");
        for secret in ["live-exchange-token", "other-token", "bare-flag-secret"] {
            assert!(!shown.contains(secret), "{shown}");
        }
    }

    #[test]
    fn prerequisite_installers_become_prepare_steps() {
        let requirement = crate::Requirement {
            name: "DirectX".into(),
            keys: vec!["dx".into()],
            prefix: "/prefix".into(),
            executable: "/runner/wine".into(),
            args: vec!["dxsetup.exe".into()],
            cwd: "/game".into(),
            env: [("WINEPREFIX".to_string(), "/prefix".to_string())].into(),
        };
        let steps = prepare_steps(std::slice::from_ref(&requirement)).unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].label, "DirectX");
        let back: crate::Requirement = serde_json::from_value(steps[0].payload.clone()).unwrap();
        assert_eq!(back.keys, requirement.keys);
        assert_eq!(back.executable, requirement.executable);
        assert!(!format!("{:?}", steps[0]).contains("WINEPREFIX"));
    }

    #[test]
    fn finish_addresses_carry_exactly_one_code() {
        assert_eq!(
            finish_code("https://localhost/launcher/authorized?code=synthetic%2Bcode").as_deref(),
            Some("synthetic+code")
        );
        assert_eq!(
            finish_code("https://localhost:443/launcher/authorized?x=1&code=abc").as_deref(),
            Some("abc")
        );
        for refused in [
            "http://localhost/launcher/authorized?code=abc",
            "https://localhost/launcher/authorized",
            "https://localhost/launcher/authorized?code=",
            "https://localhost/launcher/authorized?code=a&code=b",
            "https://localhost/launcher/authorized?code=a&error=denied",
            "https://localhost/launcher/authorized?code=a#frag",
            "https://localhost/launcher/authorized?code=a%0A",
            "https://localhost/launcher/authorized?code=%zz",
            "https://evil.example/launcher/authorized?code=abc",
            "https://localhost/launcher/authorizedx?code=abc",
        ] {
            assert_eq!(finish_code(refused), None, "{refused}");
        }
    }
}
