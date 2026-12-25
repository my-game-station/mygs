//! Steam behind the store contract. `SteamStore` adapts the existing
//! `SteamService` and modules; it adds no Steam behaviour of its own. Every method blocks on
//! the service's runtime, so the host calls it from a blocking thread, never from async code.
//!
//! Failures become `StoreError`s at this boundary with the shared contract codes
//! (`mygs_store_contract::codes`), each with its documented category. The
//! message is the owner-facing text the service already wrote; the cause goes to `detail`,
//! redacted.
//!
//! The host keeps calling `SteamService` directly until it is wired to the contract.
//! Route evidence is the shared record (`capabilities.rs`); its build is Steam's
//! installation fingerprint. `route_facts` still selects the records it is handed by the
//! build id until launch convergence hands it the shared record.
use crate::installation::Manager;
use crate::policy::{self, Backend, LaunchRequirement, Official};
use crate::standalone::cloud::{
    CloudAction, CloudState as SteamCloud, RECORD_STORE, SaveJournal, record_game_id, records_at,
};
use crate::{OwnedGame, SteamService};
use mygs_store_contract::codes;
use mygs_store_contract::{
    Account, AccountState, Artwork, Blocker, Capabilities, Capability, CloudCapability,
    CloudChoice, CloudRequest, CloudState, CodeKind, ErrorCategory, EvidenceRecord, InstallOwner,
    InstallPlan, InstallRequest, InstallState, Installation, JobAction, JobInput, JobOutcome,
    JobProgress, JobWorker, LaunchArguments, LaunchRecipe, LaunchRequest, LocationNeed,
    PartialData, Platform, ProgressSink, QrPayload, Readiness, ReadinessCheck, Route,
    RouteEvidence, RouteFacts, SignInInput, SignInMethod, SignInStep, StopSignal, Store,
    StoreError, StoreGame, StoreId, StoreIdentity, StoreResult,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Route ids, the same as in the shared route evidence. The host's launch check still names
/// the client route `steam_client` until launch convergence.
pub const ROUTE_STANDALONE: &str = crate::capabilities::STANDALONE;
pub const ROUTE_CLIENT: &str = crate::capabilities::CLIENT;

type Boxed<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// The standalone runtime's setup job. The host owns it; `from_host` uses the installed one.
pub trait RuntimeTools: Send + Sync {
    fn status(&self) -> Boxed<'_, Value>;
    /// Snapshot for page reads. Implementations must not submit or reattach work here.
    fn page_status(&self) -> Boxed<'_, Value>;
    fn setup(&self) -> Boxed<'_, anyhow::Result<Value>>;
    fn pause(&self) -> Boxed<'_, anyhow::Result<Value>>;
    fn resume(&self) -> Boxed<'_, anyhow::Result<Value>>;
    fn cancel(&self) -> Boxed<'_, anyhow::Result<Value>>;
}

/// The runtime setup of the default Steam root (`standalone::package`).
pub struct PackageRuntime;

impl RuntimeTools for PackageRuntime {
    fn status(&self) -> Boxed<'_, Value> {
        Box::pin(crate::standalone::package::status())
    }
    fn page_status(&self) -> Boxed<'_, Value> {
        Box::pin(crate::standalone::package::page_status())
    }
    fn setup(&self) -> Boxed<'_, anyhow::Result<Value>> {
        Box::pin(crate::standalone::package::setup())
    }
    fn pause(&self) -> Boxed<'_, anyhow::Result<Value>> {
        Box::pin(crate::standalone::package::pause())
    }
    fn resume(&self) -> Boxed<'_, anyhow::Result<Value>> {
        Box::pin(crate::standalone::package::resume())
    }
    fn cancel(&self) -> Boxed<'_, anyhow::Result<Value>> {
        Box::pin(crate::standalone::package::cancel())
    }
}

/// A game's recorded progress location and whether a save backup before standalone play
/// fits, as the host's launch reads them (`mygs_library::progress` and its backups).
#[derive(Clone, Debug)]
pub struct ProgressFacts {
    pub location: Option<crate::progress::Location>,
    pub no_backup_space: bool,
}

/// Reads `ProgressFacts` for a game id (`sha256("steam:<app>")`) and its installed copy.
pub type ProgressReader =
    Arc<dyn Fn(&str, &crate::progress::Install) -> anyhow::Result<ProgressFacts> + Send + Sync>;

/// Takes the host's admission and maintenance locks for a Cloud recovery; the recovery runs
/// while the returned guard lives.
pub type CloudAdmission =
    Arc<dyn Fn() -> anyhow::Result<Box<dyn std::any::Any + Send>> + Send + Sync>;

/// Hands a `steam://` URL to the running official client.
pub type HandToClient = Arc<dyn Fn(&str) -> anyhow::Result<()> + Send + Sync>;

/// Facts and host services the store reads but does not own. `from_host` reads what this
/// crate can read; the host adds what only it holds (progress, Cloud admission). Tests give
/// fixed ones so they never depend on the owner's Steam client or state.
#[derive(Clone)]
pub struct HostFacts {
    /// Steam library roots searched for installed copies (official client and MyGS folders).
    pub roots: Vec<PathBuf>,
    /// Explicit owner launch recipes (the host's `steam_recipes` file).
    pub recipes: serde_json::Map<String, Value>,
    /// Whether the official client is installed and running.
    pub official: Arc<dyn Fn() -> Official + Send + Sync>,
    /// Hands a `steam://` URL to the running official client (its own uninstall).
    pub hand_to_client: HandToClient,
    /// Whether the running official client is idle: no game of its own, no download.
    pub official_idle: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Whether the standalone runtime is set up.
    pub standalone_runtime: Arc<dyn Fn() -> bool + Send + Sync>,
    /// The `SteamClientNNN` interfaces the installed core exports, as its probe recorded them.
    pub core_steam_clients: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
    /// The runtime setup job; `None` refuses the runtime actions.
    pub runtime_tools: Option<Arc<dyn RuntimeTools>>,
    /// Progress location and backup fit; `None` leaves Windows games in a Steam prefix
    /// without a preferred route and refuses their standalone recipe.
    pub progress: Option<ProgressReader>,
    /// Host admission for Cloud recovery; `None` refuses recovery.
    pub cloud_admission: Option<CloudAdmission>,
}

impl HostFacts {
    pub fn from_host() -> Self {
        Self::with_state(crate::default_root().ok().as_deref())
    }
    /// [`Self::from_host`] with the MyGS Steam state at `state` (a host's own source root).
    pub fn with_state(state: Option<&std::path::Path>) -> Self {
        let mut roots = crate::steam::roots_with_state(state);
        if let Ok(managed) = crate::steam::default_managed_library()
            && !roots.contains(&managed)
        {
            roots.insert(0, managed);
        }
        Self {
            roots,
            recipes: Default::default(),
            official: Arc::new(|| {
                if crate::client::running() {
                    Official::Running
                } else if policy::installed_command().is_some() {
                    Official::Closed
                } else {
                    Official::NotInstalled
                }
            }),
            hand_to_client: Arc::new(crate::client::hand_over),
            official_idle: Arc::new(crate::steam_app::idle_now),
            standalone_runtime: Arc::new(crate::standalone::package::core_installed),
            core_steam_clients: Arc::new(|| {
                crate::standalone::RuntimeConfig::from_env()
                    .map(|config| crate::standalone::package::steam_client_versions(&config.root))
                    .unwrap_or_default()
            }),
            runtime_tools: Some(Arc::new(PackageRuntime)),
            progress: None,
            cloud_admission: None,
        }
    }
}

/// Where a sign-in stands. `id` is the helper's attempt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Pending {
    #[default]
    None,
    /// The account notice; `resume` when a saved session only needs it accepted again.
    Notice {
        resume: bool,
    },
    Choose,
    Password,
    /// A helper attempt: QR shown, a code asked, or waiting.
    Attempt {
        id: String,
        qr: bool,
        code_sent: bool,
    },
}

pub struct SteamStore {
    service: SteamService,
    runtime: tokio::runtime::Handle,
    pub(super) facts: HostFacts,
    pending: Mutex<Pending>,
}

/// What the host's launch reads for one installed game.
pub(super) struct LaunchFacts {
    /// The copy the host would launch, with its discovered or owned recipe.
    steam: crate::steam::SteamGame,
    pub(super) facts: policy::RouteFacts,
    install: crate::progress::Install,
    /// The host supplied the progress location and backup fit.
    progress_known: bool,
    /// Steam reports the copy fully installed (no update pending).
    complete: bool,
}

impl LaunchFacts {
    /// The hybrid route delegates progress for official copies to Steam.
    pub(super) fn client_owns_progress(&self) -> bool {
        self.install.steam_installed
            && !self
                .steam
                .launch
                .as_ref()
                .is_some_and(|launch| launch.env.contains_key("MYGS_ENVIRONMENT_ID"))
    }

    /// Standalone would play in Steam's own prefix, which the host backs up first.
    fn in_steam_prefix(&self) -> bool {
        self.install.environment_id.is_none()
            && matches!(
                self.facts.location,
                Some(crate::progress::Location::SteamPrefix { .. })
            )
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn error(category: ErrorCategory, code: &str, message: impl Into<String>) -> StoreError {
    StoreError::new(category, code, message)
}

fn redacted(error: &anyhow::Error) -> String {
    mygs_library::log::redact(&format!("{error:#}")).into_owned()
}

/// The stable code of a helper failure code, when one fits.
fn helper_code(code: &str) -> Option<&'static str> {
    Some(match code {
        "steam_reconnecting" => codes::RECONNECTING,
        "request_failed" | "request_timeout" => codes::CONNECTION_REQUIRED,
        "authentication_failed"
        | "refresh_failed"
        | "session_expired"
        | "auth_rejected"
        | "consent_required" => codes::SIGNIN_REQUIRED,
        "credential_store_unavailable" => codes::KEYRING_LOCKED,
        "rate_limited" => codes::RATE_LIMITED,
        "state_busy" | "signin_in_progress" => codes::BUSY,
        _ => return None,
    })
}

fn requirement(requirement: LaunchRequirement) -> StoreError {
    let (category, code) = match requirement {
        LaunchRequirement::SignIn => (ErrorCategory::Account, codes::SIGNIN_REQUIRED),
        LaunchRequirement::IndependentEnvironment => {
            (ErrorCategory::Conflict, codes::ENVIRONMENT_REQUIRED)
        }
        LaunchRequirement::RuntimeSetup => (ErrorCategory::Conflict, codes::RUNTIME_REQUIRED),
        LaunchRequirement::CloseSteam => (ErrorCategory::Conflict, codes::CLOSE_REQUIRED),
        LaunchRequirement::SteamClient => (ErrorCategory::Conflict, codes::CLIENT_REQUIRED),
        LaunchRequirement::StandaloneFailed => (ErrorCategory::Conflict, codes::STANDALONE_FAILED),
        LaunchRequirement::UpdateRequired => (ErrorCategory::Conflict, codes::UPDATE_REQUIRED),
        LaunchRequirement::BackupSpace => (ErrorCategory::Storage, codes::BACKUP_SPACE),
    };
    error(category, code, requirement.to_string()).with_detail(requirement.code())
}

/// Messages of service checks that mean another operation holds the game or account.
const BUSY_MESSAGES: [&str; 7] = [
    "already has an active download operation",
    "Finish or cancel Steam downloads before signing out",
    "Pause or finish this game's installation before playing",
    "installation is in use",
    "Cancel the active import",
    "Steam account storage is busy",
    "Steam installation choice storage is busy",
];

/// Messages of session checks that mean the work belongs to another Steam account.
const ACCOUNT_MESSAGES: [&str; 1] = ["Steam account changed"];

/// A launch failure that reached the owner as text (a launcher's stderr or an older
/// host's reply) carries the older wire code of a `LaunchRequirement`. Returns its typed
/// error and the launch-time choice that goes with it.
pub fn launch_failure(text: &str) -> Option<(StoreError, Option<Value>)> {
    LaunchRequirement::ALL
        .into_iter()
        .find(|found| text.contains(found.code()))
        .map(|found| (requirement(found), found.choice()))
}

/// Another operation holds what this one needs (`busy`), as an error for a service's
/// `Result`.
pub(crate) fn busy_error(message: &'static str) -> anyhow::Error {
    anyhow::Error::new(error(ErrorCategory::Conflict, codes::BUSY, message))
}

/// A step of the game's install script did not finish; names the step.
pub(crate) fn install_step_failed(step: &str) -> anyhow::Error {
    anyhow::Error::new(error(
        ErrorCategory::Conflict,
        codes::INSTALL_SCRIPT_FAILED,
        format!("The game's install step \"{step}\" did not finish. Try again."),
    ))
}

/// A helper failure with this helper code, for other crates' tests of the mapping above.
#[doc(hidden)]
pub fn helper_failure_for_tests(code: &str) -> anyhow::Error {
    anyhow::Error::new(crate::process::HelperFailure::coded(code))
}

/// A typed refusal of a Cloud recovery retry (`standalone::cloud::recover_pending_by_id`).
pub enum Recovery {
    /// The recovery entry is gone: a launch uploaded it, or the owner chose meanwhile.
    Gone(&'static str),
    /// The entry belongs to another (or no) signed-in Steam account.
    Account(String),
    /// The official client runs.
    CloseSteam,
}

/// The `StoreError` of a recovery refusal, as an error for the service's `Result`.
pub fn recovery_error(refusal: Recovery) -> anyhow::Error {
    anyhow::Error::new(match refusal {
        Recovery::Gone(message) => error(ErrorCategory::Conflict, codes::PROGRESS_UNKNOWN, message),
        Recovery::Account(message) => {
            error(ErrorCategory::Account, codes::SIGNIN_REQUIRED, message)
        }
        Recovery::CloseSteam => error(
            ErrorCategory::Conflict,
            codes::CLOSE_REQUIRED,
            "Close Steam before retrying this standalone Cloud upload",
        ),
    })
}

/// Maps a Steam failure to its `StoreError`. A `StoreError` the service
/// already typed passes through.
pub fn store_error(error: &anyhow::Error) -> StoreError {
    if let Some(typed) = error.downcast_ref::<StoreError>() {
        return typed.clone().with_detail(redacted(error));
    }
    if let Some(found) = error.downcast_ref::<LaunchRequirement>() {
        return requirement(*found).with_detail(redacted(error));
    }
    let text = format!("{error:#}");
    if let Some(facts) = text
        .split_once("cloud-action-required:")
        .and_then(|(_, json)| serde_json::from_str::<Value>(json).ok())
    {
        let (category, code, message) = if facts["state"] == "conflict" {
            (
                ErrorCategory::Conflict,
                codes::CLOUD_CONFLICT,
                "Cloud progress differs from this host. Choose which to keep",
            )
        } else {
            (
                ErrorCategory::Temporary,
                codes::CLOUD_UNAVAILABLE,
                "Steam Cloud is unavailable. Retry or play without Cloud",
            )
        };
        return StoreError::new(category, code, message).with_detail(redacted(error));
    }
    let job = crate::process::job_error(error, false);
    let helper = crate::process::error_code(error);
    let code = helper
        .and_then(helper_code)
        .or_else(|| {
            BUSY_MESSAGES
                .iter()
                .any(|busy| text.contains(busy))
                .then_some(codes::BUSY)
        })
        .or_else(|| {
            ACCOUNT_MESSAGES
                .iter()
                .any(|account| text.contains(account))
                .then_some(codes::SIGNIN_REQUIRED)
        })
        .or_else(|| (job.category == ErrorCategory::Account).then_some(codes::SIGNIN_REQUIRED))
        .unwrap_or(codes::fallback(job.category));
    let category = match code {
        codes::BUSY if job.category == ErrorCategory::Internal => ErrorCategory::Conflict,
        codes::SIGNIN_REQUIRED | codes::KEYRING_LOCKED => ErrorCategory::Account,
        _ => job.category,
    };
    StoreError {
        category,
        code: codes::fit(code, category).into(),
        // The sentence the older `steam.*` operations answered; `job.message` is the job
        // list's wording.
        message: text,
        detail: job.cause,
        retry_after: job.retry_after,
    }
}

/// The `StoreError` of a failed registry job (`SteamService::transfer`).
fn job_store_error(error: mygs_downloads::JobError) -> StoreError {
    let helper = error
        .cause
        .strip_prefix("error_code=")
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or("");
    // A job error keeps its category (the job framework retries or asks the owner by it).
    let code = helper_code(helper);
    let own = error
        .code
        .filter(|own| code.is_none() && codes::category(own) == Some(error.category));
    let code = code.unwrap_or(codes::fallback(error.category));
    StoreError {
        category: error.category,
        code: own.unwrap_or_else(|| codes::fit(code, error.category).into()),
        message: error.message,
        detail: error.cause,
        retry_after: error.retry_after,
    }
}

/// Whether a game's core may be warmed ahead of its launch: only a game that could
/// start on the standalone route now, and never beside the official Steam client, which
/// the core's services would collide with.
fn may_warm(launchable: bool, route: Option<Backend>, official: Official) -> bool {
    launchable && route == Some(Backend::Standalone) && official != Official::Running
}

fn unknown_game(game: &str) -> StoreError {
    error(
        ErrorCategory::Internal,
        codes::GAME_UNKNOWN,
        "Game is not in this Steam library",
    )
    .with_detail(format!("app {game}"))
}

/// MyGS's copy is not in the folder an uninstall job names. It ends the job for good: the apps
/// say that the uninstall failed, and Downloads shows this sentence.
pub(crate) fn folder_left() -> mygs_downloads::JobError {
    mygs_downloads::JobError {
        retry_after: None,
        category: ErrorCategory::Internal,
        code: Some(codes::INSTALLATION_UNKNOWN.into()),
        message: "This game is in another folder now. Uninstall it again".into(),
        cause: "the job names a folder MyGS's copy has left".into(),
        input: None,
    }
}

/// Refusals of the uninstall of the Steam app's own copy, built here for the code scan.
pub(crate) fn client_copy_changed(detail: &str) -> anyhow::Error {
    error(
        ErrorCategory::Conflict,
        codes::INSTALLATION_CHANGED,
        "Steam's copy of this game changed. Uninstall it in Steam",
    )
    .with_detail(detail.to_owned())
    .into()
}

pub(crate) fn client_copy_shared() -> anyhow::Error {
    error(
        ErrorCategory::Conflict,
        codes::UNINSTALL_BY_CLIENT,
        "Another game uses this folder. Uninstall it in Steam",
    )
    .into()
}

/// Without Steam's own lists nothing tells its files from the player's.
pub(crate) fn client_copy_unlisted(detail: &str) -> anyhow::Error {
    error(
        ErrorCategory::Conflict,
        codes::UNINSTALL_BY_CLIENT,
        "Uninstall this game in Steam",
    )
    .with_detail(detail.to_owned())
    .into()
}

/// The Steam app started while MyGS removed its copy. The next try goes on through Steam.
pub(crate) fn client_started() -> anyhow::Error {
    error(
        ErrorCategory::Conflict,
        codes::CLOSE_REQUIRED,
        "Steam started. Uninstall again",
    )
    .into()
}

pub(crate) fn uninstall_not_recorded(cause: &anyhow::Error) -> StoreError {
    error(
        ErrorCategory::Storage,
        codes::STORAGE,
        "The uninstall could not start",
    )
    .with_detail(redacted(cause))
}

pub(crate) fn hand_over_no_client() -> anyhow::Error {
    error(
        ErrorCategory::Conflict,
        codes::CLIENT_REQUIRED,
        "Steam is not installed",
    )
    .into()
}

pub(crate) fn hand_over_client_closed() -> anyhow::Error {
    error(
        ErrorCategory::Conflict,
        codes::CONFLICT,
        "Steam closed. Uninstall again",
    )
    .into()
}

pub(crate) fn installation_not_ready(message: &str) -> StoreError {
    StoreError::new(
        ErrorCategory::Conflict,
        codes::INSTALLATION_NOT_READY,
        message,
    )
}

pub(crate) fn update_required(message: &str) -> StoreError {
    StoreError::new(ErrorCategory::Conflict, codes::UPDATE_REQUIRED, message)
}

/// A background Cloud retry a launch stopped: temporary, the upload waits for a later retry.
pub(crate) fn launch_took_host() -> StoreError {
    StoreError::new(
        ErrorCategory::Temporary,
        codes::fallback(ErrorCategory::Temporary),
        "A launch took the host; the upload waits",
    )
}

fn not_installed() -> StoreError {
    error(
        ErrorCategory::Storage,
        codes::NOT_INSTALLED,
        "Install this game first",
    )
}

fn platform_of(word: &str) -> Option<Platform> {
    match word {
        "linux" => Some(Platform::Linux),
        "windows" => Some(Platform::Windows),
        _ => None,
    }
}

fn platform_word(platform: Platform) -> &'static str {
    match platform {
        Platform::Linux => "linux",
        Platform::Windows => "windows",
        Platform::Macos => "macos",
    }
}

/// The default platform (installed, or the helper's choice, else Windows) and every
/// platform Steam lists a launch configuration for.
fn platforms(game: &OwnedGame) -> (Platform, Vec<Platform>) {
    let platform = platform_of(&game.platform).unwrap_or(Platform::Windows);
    let mut listed = vec![platform];
    for config in &game.launch_configs {
        for word in config["config"]["oslist"]
            .as_str()
            .unwrap_or_default()
            .split(',')
        {
            if let Some(found) = platform_of(word.trim())
                && !listed.contains(&found)
            {
                listed.push(found);
            }
        }
    }
    (platform, listed)
}

/// The update the Steam app holds for its own copy of `game`, from the copy's manifest.
/// `None` for MyGS-managed copies, which compare builds instead.
/// For the library: a manifest that cannot be read shows no update.
fn client_copy_update(game: &OwnedGame) -> Option<crate::installation::ClientUpdate> {
    read_client_copy_update(game).ok().flatten()
}

/// As `client_copy_update`, but a manifest that cannot be read now is an error: Steam rewrites
/// it every few seconds while it updates, so a launch held for the update must not take a
/// missing or half-written one as the update's end.
fn read_client_copy_update(
    game: &OwnedGame,
) -> StoreResult<Option<crate::installation::ClientUpdate>> {
    let Some(path) = game.install_path.as_ref().filter(|_| !game.managed) else {
        return Ok(None);
    };
    match crate::installation::client_update(&game.app_id, path) {
        Ok(update) => Ok(Some(update).filter(crate::installation::ClientUpdate::pending)),
        Err(cause) => {
            mygs_library::log::line(
                "steam",
                &format!("client update unreadable: {}", redacted(&cause)),
            );
            Err(error(
                ErrorCategory::Conflict,
                codes::INSTALLATION_NOT_READY,
                "Steam's installation manifest could not be read",
            ))
        }
    }
}

fn install_state(game: &OwnedGame) -> InstallState {
    if game.launch_readiness == "publishing" {
        InstallState::Installing
    } else if !game.installed {
        InstallState::NotInstalled
    } else if !game.managed {
        if client_copy_update(game).is_some() {
            InstallState::UpdateAvailable
        } else {
            InstallState::Installed
        }
    } else if game.version.is_some()
        && game.available_version.is_some()
        && game.version != game.available_version
    {
        InstallState::UpdateAvailable
    } else {
        InstallState::Installed
    }
}

fn owner(managed: bool, read_only: bool) -> InstallOwner {
    if managed {
        InstallOwner::Mygs
    } else {
        InstallOwner::Client {
            name: "Steam".into(),
            read_only,
        }
    }
}

/// A store game id is the Steam app id; job records name it `steam:<app>`.
fn app_of(game: &str) -> &str {
    game.strip_prefix("steam:").unwrap_or(game)
}

fn method_step() -> SignInStep {
    SignInStep::Choose {
        methods: vec![SignInMethod::Qr, SignInMethod::Password],
    }
}

/// The helper's answers that reject the owner's credentials or Steam Guard code
/// (`process::safe_error`). Other sign-in failures keep their category.
const REJECTIONS: [&str; 2] = [
    "Steam Guard verification failed. Try a new code",
    "Steam sign-in failed. Check your account and try again",
];

/// A sign-in answer the helper rejected is the owner's to fix.
fn sign_in_error(error: StoreError) -> StoreError {
    if error.category == ErrorCategory::Internal && REJECTIONS.contains(&error.message.as_str()) {
        StoreError {
            category: ErrorCategory::Account,
            code: codes::SIGNIN_REJECTED.into(),
            ..error
        }
    } else {
        error
    }
}

fn out_of_order() -> StoreError {
    error(
        ErrorCategory::Account,
        codes::SIGNIN_OUT_OF_ORDER,
        "Start signing in to Steam again",
    )
}

impl SteamStore {
    /// The identity and capabilities this store answers, known before it is built (the
    /// host lists a store that fails to build with them).
    pub fn declared() -> (StoreIdentity, Capabilities) {
        (
            StoreIdentity {
                id: StoreId::new("steam").expect("valid store id"),
                name: "Steam".into(),
                icon: "/sources/steam.svg".into(),
            },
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
                    Capability::Installations,
                    Capability::Launch,
                ]
                .into(),
                cloud: CloudCapability::StoreCloud,
            },
        )
    }

    /// The checked payload of a Move of the MyGS copy of `game` into the Steam library at
    /// `location`: refused with `invalid-request` or `storage-full` before anything
    /// moves.
    fn plan_move(
        &self,
        game: &OwnedGame,
        location: Option<&Path>,
    ) -> anyhow::Result<(String, Value)> {
        let refused = |message: &str| {
            anyhow::Error::new(error(
                ErrorCategory::Internal,
                codes::INVALID_REQUEST,
                message,
            ))
        };
        let location = location.ok_or_else(|| refused("Choose a folder to move the game to"))?;
        let (app, mut payload) = self
            .service
            .plan_request("move", json!({"appId": game.app_id}))?;
        let current = PathBuf::from(payload["installDir"].as_str().unwrap_or_default());
        crate::standalone::cloud::SaveJournal::new(self.root().join("cloud-journal"))
            .check_content_move(app.parse()?, &current)?;
        let common = crate::content::installation_directory(
            location,
            &app,
            &crate::steam::library_roots(&crate::steam::default_client_roots()),
        )
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .ok_or_else(|| refused("Choose a folder outside Steam's own libraries"))?;
        let checked = mygs_store_contract::move_target(&current, &common)?;
        payload["targetDir"] = json!(checked.target);
        payload["moveBytes"] = json!(checked.bytes);
        Ok((app, payload))
    }

    /// The store over `service`, whose async work runs on `runtime` (a multi-thread runtime).
    pub fn new(service: SteamService, runtime: tokio::runtime::Handle, facts: HostFacts) -> Self {
        Self {
            service,
            runtime,
            facts,
            pending: Mutex::default(),
        }
    }

    pub fn service(&self) -> &SteamService {
        &self.service
    }

    pub(super) fn root(&self) -> &Path {
        self.service.root()
    }

    pub(super) fn block<F: std::future::Future>(&self, future: F) -> F::Output {
        self.runtime.block_on(future)
    }

    fn request(&self, operation: &str, payload: Value) -> StoreResult<Value> {
        self.block(self.service.request(operation, payload))
            .map_err(|e| store_error(&e))
    }

    pub async fn fetch_shared(&self, app: &str, game: &str) -> StoreResult<()> {
        let game = self.owned(game)?;
        self.service
            .fetch_shared(app, &game)
            .await
            .map_err(|error| store_error(&error))
    }

    pub async fn fetch_shared_until(
        &self,
        app: &str,
        game: &str,
        install: &Path,
        stop: &mut tokio::sync::watch::Receiver<bool>,
    ) -> StoreResult<()> {
        let game = self.owned(game)?;
        let owned_path = game
            .install_path
            .as_ref()
            .and_then(|path| path.canonicalize().ok());
        if owned_path.as_deref() != Some(install) {
            return Err(store_error(&anyhow::anyhow!("Steam game location changed")));
        }
        self.service
            .fetch_shared_until(app, &game, stop)
            .await
            .map_err(|error| store_error(&error))
    }

    fn cached(&self) -> StoreResult<Vec<OwnedGame>> {
        crate::discover_cached_library(self.root())
            .map(|library| library.games)
            .map_err(|e| store_error(&e))
    }

    pub(super) fn owned(&self, game: &str) -> StoreResult<OwnedGame> {
        let app = app_of(game);
        if crate::valid_app(app).is_err() {
            return Err(unknown_game(game));
        }
        self.cached()?
            .into_iter()
            .find(|g| g.app_id == app)
            .ok_or_else(|| unknown_game(game))
    }

    /// Installed copies of `app` this host knows: MyGS folders and official client libraries.
    pub(super) fn installations(&self, app: &str) -> Vec<crate::installation::Installation> {
        crate::installation::installation_references(self.root(), app, &self.facts.roots)
            .unwrap_or_default()
            .into_iter()
            .filter(|item| item.installed)
            .collect()
    }

    /// The uninstall of the Steam app's own copy of `game`, when MyGS has no copy of it:
    /// the worker removes it in place with Steam closed, or hands it to the running Steam app.
    fn plan_client_copy_uninstall(&self, game: &str) -> StoreResult<Option<InstallPlan>> {
        let app = app_of(game);
        if crate::valid_app(app).is_err() {
            return Err(unknown_game(game));
        }
        let owned = self.cached()?.into_iter().find(|g| g.app_id == app);
        // Any MyGS copy, in any state, keeps the request on MyGS's own uninstall; an unreadable
        // record counts as one.
        let mygs_copy =
            crate::installation::mygs_copies(self.root()).map_or(true, |apps| apps.contains(app));
        if mygs_copy || owned.as_ref().is_some_and(|g| g.managed) {
            return Ok(None);
        }
        let Some(copy) =
            crate::installation::installation_references(self.root(), app, &self.facts.roots)
                .unwrap_or_default()
                .into_iter()
                .find(|copy| {
                    copy.manager == Manager::Steam
                        && copy.reason.as_deref() != Some("import_in_progress")
                        && copy.install_dir.is_dir()
                })
        else {
            return Ok(None);
        };
        let payload = json!({"appId": app, "installDir": copy.install_dir, "clientCopy": true});
        Ok(Some(InstallPlan {
            game: app.to_owned(),
            action: JobAction::Uninstall,
            title: owned
                .as_ref()
                .map(|g| g.title.clone())
                .filter(|t| !t.is_empty()),
            cover: owned.and_then(|g| g.cover_url),
            locations: copy
                .install_dir
                .parent()
                .map(|path| LocationNeed {
                    path: path.to_path_buf(),
                    bytes: 0,
                    free: None,
                })
                .into_iter()
                .collect(),
            download_bytes: None,
            languages: vec![],
            transfer: None,
            payload: SteamService::job_payload("uninstall", app, payload, false),
        }))
    }

    fn store_game(
        &self,
        mut game: OwnedGame,
        libraries: &[PathBuf],
        mygs_copies: Option<&BTreeSet<String>>,
    ) -> StoreGame {
        let use_client_copy = !game.managed
            && game.launch_readiness != "publishing"
            && mygs_copies.is_some_and(|apps| !apps.contains(&game.app_id));
        let manifest = format!("steamapps/appmanifest_{}.acf", game.app_id);
        let known = game.installed || libraries.iter().any(|l| l.join(&manifest).is_file());
        let copies = if known {
            crate::installation::installation_references(
                self.root(),
                &game.app_id,
                &self.facts.roots,
            )
            .unwrap_or_default()
            .into_iter()
            .filter(|copy| {
                copy.installed
                    || (use_client_copy && copy.manager == Manager::Steam && copy.update_pending())
            })
            .collect::<Vec<_>>()
        } else {
            vec![]
        };
        let preferred = crate::installation::preferred_installation(self.root(), &game.app_id);
        if use_client_copy {
            let copy = preferred.as_ref().ok().and_then(|id| {
                copies.iter().find(|copy| {
                    copy.manager == Manager::Steam && id.as_ref().is_none_or(|id| id == &copy.id)
                })
            });
            game.installed = copy.is_some();
            game.install_path = copy.map(|copy| copy.install_dir.clone());
            game.version = copy
                .map(|copy| copy.build_id.clone())
                .filter(|build| !build.is_empty());
        }
        let installations: Vec<Installation> = copies
            .iter()
            .map(|copy| Installation {
                id: copy.id.clone(),
                path: copy.install_dir.clone(),
                owner: owner(copy.manager == Manager::Mygs, !copy.mutation_allowed),
                build: Some(copy.build_id.clone()).filter(|b| !b.is_empty()),
            })
            .collect();
        let selected = preferred
            .ok()
            .flatten()
            .filter(|id| installations.iter().any(|i| &i.id == id));
        let (platform, platforms) = platforms(&game);
        let install = install_state(&game);
        let update_size = client_copy_update(&game)
            .and_then(|update| update.to_download)
            .filter(|bytes| *bytes > 0);
        StoreGame {
            id: game.app_id.clone(),
            title: if game.title.trim().is_empty() {
                format!("Steam app {}", game.app_id)
            } else {
                game.title.clone()
            },
            artwork: Artwork {
                cover: game.cover_url.clone(),
                hero: game.background_url.clone(),
                ..Artwork::default()
            },
            platform,
            platforms,
            owner: game.installed.then(|| owner(game.managed, true)),
            size: Some(game.install_size).filter(|size| *size > 0),
            update_size,
            build: game.version.clone().filter(|_| game.installed),
            installations,
            selected_installation: selected,
            cloud_saves: None,
            controllers: game.controllers,
            ids: vec![mygs_store_contract::Identity {
                scheme: "steam-app".into(),
                value: game.app_id.clone(),
            }],
            install,
        }
    }

    fn account_now(&self) -> StoreResult<Account> {
        let metadata = crate::credentials::read_metadata(self.root())
            .ok()
            .flatten();
        // Signed out, the answer comes from local files; the helper is not started.
        if metadata.is_none() {
            let available = self.service.helper_available();
            return Ok(Account {
                state: if available {
                    AccountState::SignedOut
                } else {
                    AccountState::Unavailable
                },
                name: None,
                avatar: None,
                message: (!available)
                    .then(|| "Steam support unavailable. Reinstall MyGS.".to_owned()),
                synced_at: self.synced_at(),
                waiting: false,
            });
        }
        // The picture of the last time, until Steam says which one is current.
        let kept = metadata.as_ref().and_then(|m| {
            crate::avatar::kept(self.root(), &mygs_library::log::account(&m.steam_id))
        });
        let status = match self.block(self.service.account_status()) {
            Ok(status) => status,
            Err(cause) => {
                mygs_library::log::line(
                    "steam",
                    &format!("Steam account status unavailable: {}", redacted(&cause)),
                );
                return Ok(Account {
                    state: AccountState::Offline,
                    name: metadata.map(|m| m.account_name),
                    avatar: kept,
                    message: None,
                    synced_at: self.synced_at(),
                    waiting: false,
                });
            }
        };
        let name = status["display_name"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| metadata.as_ref().map(|m| m.account_name.clone()));
        let avatar = status["avatar"].as_str().map(str::to_owned).or(kept);
        let state = if status["authenticated"] == true {
            AccountState::Connected
        } else if status["needs_sign_in"] == true
            || status["consent_required"] == true
            || crate::core_auth_budget::session_rejected(self.root())
        {
            // Only the owner can fix these (`reconnect::account`); the card offers Connect.
            AccountState::Expired
        } else {
            // A saved session that is not connected reconnects on its own; until then it
            // plays offline.
            AccountState::Offline
        };
        let message = status["error"]
            .as_str()
            .filter(|m| !m.is_empty() && m.len() <= 256)
            .map(str::to_owned)
            .or_else(|| {
                (state == AccountState::Expired && status["consent_required"] == true)
                    .then(|| "Review the changed Steam account notice".to_owned())
            });
        Ok(Account {
            state,
            name,
            avatar,
            // Offline with nothing for the owner to fix: Steam is reconnecting or cooling
            // down (`check_error` keeps those quiet).
            waiting: state == AccountState::Offline && message.is_none(),
            message,
            synced_at: self.synced_at(),
        })
    }

    /// A saved session that only needs the changed notice accepted again: it keeps its
    /// session and reconnects by itself, as the older Steam card's resume did.
    fn resumes_after_notice(&self) -> bool {
        let Ok(status) = self.block(self.service.account_status()) else {
            return false;
        };
        (status["authenticated"] == true || status["session_saved"] == true)
            && status["needs_sign_in"] != true
            && !crate::core_auth_budget::session_rejected(self.root())
    }

    /// When the cached library was last synced.
    fn synced_at(&self) -> Option<u64> {
        crate::discover_cached_library(self.root())
            .ok()
            .and_then(|library| library.synced_at)
    }

    /// The next step for a helper attempt view (`login.*` result, states as the service
    /// renames them).
    fn attempt_step(&self, view: &Value, qr: bool, code_sent: bool) -> StoreResult<SignInStep> {
        let id = view["id"].as_str().unwrap_or_default().to_owned();
        let mut pending = lock(&self.pending);
        match view["state"].as_str().unwrap_or_default() {
            "connected" | "cancelled" => {
                *pending = Pending::None;
                drop(pending);
                Ok(SignInStep::Done {
                    account: self.account_now()?,
                })
            }
            "failed" => {
                *pending = Pending::Choose;
                Err(error(
                    ErrorCategory::Account,
                    codes::SIGNIN_REJECTED,
                    view["error"]
                        .as_str()
                        .filter(|m| m.len() <= 256)
                        .unwrap_or("Steam sign-in failed. Check your account and try again"),
                ))
            }
            "expired" => {
                *pending = Pending::Choose;
                Err(error(
                    ErrorCategory::Account,
                    codes::SIGNIN_EXPIRED,
                    "Steam sign-in expired. Start again",
                ))
            }
            state @ ("waiting" | "guard") => {
                *pending = Pending::Attempt { id, qr, code_sent };
                let guards: Vec<&str> = view["guards"]
                    .as_array()
                    .map(|g| g.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                // Once scanned or approved the QR is spent: show what happens next instead.
                match view["progress"].as_str() {
                    Some("signing_in") => {
                        return Ok(SignInStep::Waiting {
                            message: "Signing in to Steam".into(),
                        });
                    }
                    Some("scanned") => {
                        return Ok(SignInStep::Waiting {
                            message: "Approve sign-in in the Steam app".into(),
                        });
                    }
                    _ => {}
                }
                // Steam lists guard types on a QR attempt too; a QR is approved by scanning, never a code.
                if qr && let Some(url) = view["qr_url"].as_str() {
                    return Ok(SignInStep::Qr {
                        payload: QrPayload(url.into()),
                        expires_at: view["expires_at"].as_u64(),
                        link: None,
                    });
                }
                if state == "guard" && !code_sent {
                    let code = |kind, prompt: &str| SignInStep::Code {
                        kind,
                        hint: None,
                        prompt: Some(prompt.into()),
                        label: Some("Steam Guard code".into()),
                        link: None,
                    };
                    if guards.contains(&"EmailCode") {
                        return Ok(code(
                            CodeKind::Email,
                            "Enter the Steam Guard code from your email.",
                        ));
                    }
                    if guards.contains(&"DeviceCode") {
                        return Ok(code(
                            CodeKind::Authenticator,
                            "Enter the Steam Guard code from the Steam app.",
                        ));
                    }
                }
                let message = if guards.contains(&"EmailConfirmation") {
                    "Approve sign-in from your Steam email"
                } else if guards.contains(&"DeviceConfirmation") || qr {
                    "Approve sign-in in the Steam app"
                } else {
                    "Signing in to Steam"
                };
                Ok(SignInStep::Waiting {
                    message: message.into(),
                })
            }
            _ => {
                *pending = Pending::Choose;
                Err(out_of_order())
            }
        }
    }

    /// Drops the helper attempt in progress, if any.
    fn drop_attempt(&self) {
        let previous = std::mem::take(&mut *lock(&self.pending));
        if let Pending::Attempt { id, .. } = previous {
            // The attempt may have ended already; cancelling it again is harmless.
            let _ = self.request("login.cancel", json!({"id": id}));
        }
    }

    fn start_attempt(&self, payload: Value, qr: bool) -> StoreResult<SignInStep> {
        let view = self
            .request("login.start", payload)
            .map_err(sign_in_error)
            .inspect_err(|_| {
                *lock(&self.pending) = Pending::Choose;
            })?;
        self.attempt_step(&view, qr, false)
    }

    fn compatibility_root(&self) -> PathBuf {
        self.root().parent().unwrap_or(self.root()).to_path_buf()
    }

    /// The game as the host's library builds it: discovered copies, the owner's copy choice
    /// and the owned launch metadata (`discover_library`).
    fn steam_game(&self, app: &str) -> StoreResult<Option<crate::steam::SteamGame>> {
        let owned = self.cached()?;
        let games = crate::steam::discover_library(
            &self.facts.roots,
            &self.facts.recipes,
            &owned,
            &self.compatibility_root(),
            self.root(),
        );
        Ok(games.into_iter().find(|game| game.app_id == app))
    }

    /// What the host's launch reads for an installed game (launch.rs `steam_route_facts`).
    pub(super) fn launch_facts(&self, owned: &OwnedGame) -> StoreResult<Option<LaunchFacts>> {
        let mut facts = self.local_launch_facts(owned)?;
        if let Some(launch) = facts.as_mut().and_then(|facts| facts.steam.launch.as_mut()) {
            self.block(self.service.load_shared_scripts(&owned.app_id, launch));
        }
        Ok(facts)
    }

    /// Warm-up only needs local route and installation information.
    fn local_launch_facts(&self, owned: &OwnedGame) -> StoreResult<Option<LaunchFacts>> {
        use crate::progress::{HomeRoots, Install, default_location};
        if !owned.installed {
            return Ok(None);
        }
        let Some(steam) = self.steam_game(&owned.app_id)? else {
            return Ok(None);
        };
        if !steam.installed {
            return Ok(None);
        }
        let root = self.root();
        let app = &owned.app_id;
        let copy = crate::installation::inspect_installation(root, app, &steam.directory).ok();
        let prefix = steam
            .launch
            .as_ref()
            .and_then(|launch| launch.env.get("STEAM_COMPAT_DATA_PATH"))
            .map(PathBuf::from);
        let install = Install {
            steam_installed: copy.as_ref().is_some_and(|c| c.manager == Manager::Steam),
            tool: prefix.as_ref().and(
                steam
                    .launch
                    .as_ref()
                    .map(|launch| launch.executable.clone()),
            ),
            prefix,
            environment_id: mygs_runners::game_settings(&self.compatibility_root(), &steam.id)
                .ok()
                .and_then(|settings| settings.environment_id),
        };
        let (location, no_backup_space, progress_known) = match &self.facts.progress {
            Some(read) => {
                let facts = read(&steam.id, &install).map_err(|e| store_error(&e))?;
                (facts.location, facts.no_backup_space, true)
            }
            None => (
                default_location(&install, &HomeRoots::for_home(PathBuf::from("/"))),
                false,
                false,
            ),
        };
        let (evidence, blocked_by_game) =
            crate::capabilities::route_evidence(root, app, &(self.facts.core_steam_clients)());
        let session = match crate::credentials::read_metadata(root).ok().flatten() {
            None => policy::Session::Missing,
            Some(_) if crate::core_auth_budget::session_rejected(root) => policy::Session::Rejected,
            Some(_) => policy::Session::Usable,
        };
        let choice = if std::env::var_os("MYGS_STEAM_BACKEND").is_some() {
            policy::preference().ok()
        } else {
            policy::game_preference(root, app).ok().flatten()
        }
        .and_then(policy::Preference::choice);
        let facts = policy::RouteFacts {
            choice,
            evidence,
            blocked_by_game,
            session,
            official: (self.facts.official)(),
            official_idle: (self.facts.official_idle)(),
            steam_tool: crate::client::steam_tool_fact(location.as_ref(), &install),
            no_backup_space,
            update_pending: copy
                .as_ref()
                .is_some_and(crate::installation::Installation::update_pending),
            steam_app_copy: install.steam_installed,
            location,
        };
        Ok(Some(LaunchFacts {
            complete: copy.is_some_and(|c| c.installed),
            steam,
            facts,
            install,
            progress_known,
        }))
    }

    /// The reference mapping of the game's next launch, when its core can be started and
    /// signed in ahead of that launch: an installed, up to date game whose route is
    /// standalone now, with the official client closed. `None` otherwise.
    ///
    /// Left out on purpose: a game that would play in Steam's own prefix (the host backs
    /// that prefix up before its first standalone launch, and nothing may touch it sooner)
    /// and a native game without a progress record (its first launch records the real
    /// HOME; a warm-up never writes a record).
    fn warm_target(&self, owned: &OwnedGame) -> Option<crate::core_reference::ReferenceMapping> {
        let launch = self.local_launch_facts(owned).ok().flatten()?;
        if !may_warm(
            launch.complete && launch.progress_known && !launch.in_steam_prefix(),
            policy::route(&launch.facts)
                .ok()
                .map(|route| route.backend()),
            (self.facts.official)(),
        ) {
            return None;
        }
        let recipe = self
            .recipe(&LaunchRequest {
                game: owned.app_id.clone(),
                route: ROUTE_STANDALONE.into(),
                offline: false,
                runtime_retry: None,
            })
            .ok()?;
        let content = recipe.environment.get("MYGS_STEAM_INSTALL_PATH")?;
        let arguments: Vec<String> = recipe.arguments.plain().map(str::to_owned).collect();
        let mut mapping = crate::core_reference::ReferenceMapping::for_launch(
            PathBuf::from(content),
            recipe.prefix.clone(),
            recipe.environment.contains_key("MYGS_ENVIRONMENT_ID"),
            &recipe.executable,
            &arguments,
        );
        if mapping.compat_data_path.is_none() {
            mapping.native_roots = Some(
                crate::client::recorded_native_home(
                    &crate::progress::host_store().ok()?,
                    &owned.app_id,
                )
                .ok()??,
            );
        }
        Some(mapping)
    }

    /// `["cloud_baseline"]` when the game's next standalone launch would still record its
    /// Cloud baseline (two core starts), which `get_ready` can do ahead of time.
    fn pending_baseline(&self, owned: &OwnedGame) -> Vec<String> {
        let account = crate::credentials::read_metadata(self.root())
            .ok()
            .flatten();
        match (self.warm_target(owned), account) {
            (Some(mapping), Some(account))
                if crate::session_coordinator::baseline_missing(
                    self.root(),
                    &owned.app_id,
                    &account.steam_id,
                    &mapping,
                ) =>
            {
                vec!["cloud_baseline".into()]
            }
            _ => vec![],
        }
    }

    fn blocker(error: StoreError) -> Blocker {
        Blocker {
            code: error.code,
            category: error.category,
            message: error.message,
        }
    }

    /// Why `route` cannot run now, from the same policy the host's launch uses.
    pub(super) fn blockers(&self, launch: Option<&LaunchFacts>, route: &str) -> Vec<Blocker> {
        let Some(launch) = launch else {
            return vec![Self::blocker(not_installed())];
        };
        let mut blockers = vec![];
        if launch.steam.launch.is_none() {
            blockers.push(Blocker {
                code: codes::RUNTIME_REQUIRED.into(),
                category: ErrorCategory::Conflict,
                message: "This game is not ready to play yet".into(),
            });
        }
        let mut facts = launch.facts.clone();
        if route == ROUTE_STANDALONE {
            if facts.blocked_by_game {
                blockers.push(Blocker {
                    code: codes::GAME_REQUIREMENT.into(),
                    category: ErrorCategory::Conflict,
                    message: "This game needs the Steam client".into(),
                });
            }
            if !(self.facts.standalone_runtime)() {
                blockers.push(Self::blocker(requirement(LaunchRequirement::RuntimeSetup)));
            }
            // Standalone in Steam's own prefix backs Steam's progress up first (host launch).
            if launch.in_steam_prefix() {
                if !launch.progress_known {
                    blockers.push(Blocker {
                        code: codes::PROGRESS_UNKNOWN.into(),
                        category: ErrorCategory::Conflict,
                        message: "The host must check this game's saves before standalone play"
                            .into(),
                    });
                } else if facts.no_backup_space {
                    blockers.push(Blocker {
                        code: codes::BACKUP_SPACE.into(),
                        category: ErrorCategory::Storage,
                        message: "Free space for a save backup or play through Steam".into(),
                    });
                }
            }
            facts.choice = Some(Backend::Standalone);
        } else {
            facts.choice = Some(Backend::Hybrid);
        }
        if let Err(found) = policy::route(&facts) {
            blockers.push(Self::blocker(requirement(found)));
        }
        blockers
    }

    fn known_route(route: &str) -> StoreResult<()> {
        if route == ROUTE_STANDALONE || route == ROUTE_CLIENT {
            Ok(())
        } else {
            Err(error(
                ErrorCategory::Internal,
                codes::ROUTE_UNKNOWN,
                "Launch route is unknown",
            ))
        }
    }

    fn journal(&self) -> SaveJournal {
        SaveJournal::new(self.root().join("cloud-journal"))
    }

    fn steam_id(&self) -> Option<String> {
        crate::credentials::read_metadata(self.root())
            .ok()
            .flatten()
            .map(|m| m.steam_id)
    }

    /// What the journal holds for `app`. `Synced` only means nothing is pending; whether the
    /// saves are in the cloud is [`Self::confirmed_sync`].
    pub(super) fn cloud_state(&self, app: &str) -> StoreResult<CloudState> {
        let app_id: u32 = app.parse().map_err(|_| unknown_game(app))?;
        let journal = self.journal();
        let mine = match &self.steam_id() {
            Some(account) => journal.summaries(account).map_err(|e| store_error(&e))?,
            None => vec![],
        };
        if let Some(found) = mine
            .iter()
            .find(|s| s.app_id == app_id && s.state != SteamCloud::UpToDate)
        {
            return match found.state {
                SteamCloud::UpToDate => Ok(CloudState::Synced { at: None }),
                SteamCloud::Disabled => Ok(CloudState::NotTracked),
                SteamCloud::PendingUpload | SteamCloud::Syncing | SteamCloud::Failed => {
                    Ok(CloudState::LocalNewer)
                }
                SteamCloud::Conflict => Ok(CloudState::Conflict {
                    local: Default::default(),
                    remote: Default::default(),
                    other_account: None,
                }),
                SteamCloud::Unavailable => Err(error(
                    ErrorCategory::Temporary,
                    codes::CLOUD_UNAVAILABLE,
                    "Steam Cloud is unavailable. Retry or play without Cloud",
                )),
            };
        }
        let mine: Vec<_> = mine.iter().map(|s| s.recovery_id.as_str()).collect();
        let other = journal
            .all_summaries()
            .map_err(|e| store_error(&e))?
            .into_iter()
            .find(|s| {
                s.app_id == app_id
                    && !mine.contains(&s.recovery_id.as_str())
                    && !matches!(s.state, SteamCloud::UpToDate | SteamCloud::Disabled)
            });
        Ok(match other {
            // Progress waiting under another Steam account.
            Some(other) => CloudState::Conflict {
                local: Default::default(),
                remote: Default::default(),
                other_account: Some(other.account_label),
            },
            // Nothing pending: the next launch compares both sides.
            None => CloudState::Synced { at: None },
        })
    }

    /// When Steam Cloud last confirmed the saves this host holds now, for an uninstall that
    /// deletes them. `None` without proof that it holds every file of the game's user
    /// folder: a session with Cloud off leaves no journal entry, and Cloud may cover only some.
    fn confirmed_sync(&self, app_id: u32) -> anyhow::Result<Option<u64>> {
        if self.journal().has_local_only(app_id)? {
            return Ok(None);
        }
        let (records, game) = (records_at(self.root()), record_game_id(app_id));
        let record = match self.steam_id() {
            Some(account) => records.get(RECORD_STORE, &account, &game)?,
            // Signed out: the newest record of any account.
            None => records.latest_other(RECORD_STORE, "", &game)?,
        };
        let Some(record) = record.filter(|r| !r.local_newer) else {
            return Ok(None);
        };
        let config = self.compatibility_root();
        let Some(id) = mygs_runners::game_settings(&config, &game)?.environment_id else {
            return Ok(None);
        };
        // Only its record is read, which names the prefix; the data root is not used.
        let environments = mygs_runners::EnvironmentStore::new(config.clone(), config);
        let user = mygs_library::progress::user_data_subtree(&environments.load(&id)?.prefix);
        let users = mygs_library::progress::user_folders(user.parent().unwrap_or(&user))?;
        let held = mygs_library::cloud_record::holds_every_file(&record.files, &users, file_sha1)?;
        Ok(held.then_some(record.confirmed))
    }

    fn summary_state(summary: &crate::standalone::cloud::CloudSummary) -> CloudState {
        match summary.state {
            SteamCloud::UpToDate => CloudState::Synced { at: None },
            SteamCloud::Disabled => CloudState::NotTracked,
            SteamCloud::Conflict => CloudState::Conflict {
                local: Default::default(),
                remote: Default::default(),
                other_account: None,
            },
            _ => CloudState::LocalNewer,
        }
    }
}

fn file_sha1(path: &Path) -> anyhow::Result<String> {
    use sha1::{Digest, Sha1};
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)?;
    let mut hash = Sha1::new();
    std::io::copy(&mut file, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

impl Store for SteamStore {
    fn identity(&self) -> StoreIdentity {
        Self::declared().0
    }

    fn capabilities(&self) -> Capabilities {
        Self::declared().1
    }

    fn account(&self) -> StoreResult<Account> {
        self.account_now()
    }

    fn sign_in_step(&self, input: SignInInput) -> StoreResult<SignInStep> {
        let pending = lock(&self.pending).clone();
        match (input, pending) {
            (SignInInput::Start, _) => {
                self.drop_attempt();
                let consent = self.request("consent.status", json!({}))?;
                if consent["acknowledged"] == true {
                    *lock(&self.pending) = Pending::Choose;
                    Ok(method_step())
                } else {
                    let resume = self.resumes_after_notice();
                    *lock(&self.pending) = Pending::Notice { resume };
                    Ok(SignInStep::Notice {
                        text: consent["notice"].as_str().unwrap_or_default().into(),
                        version: crate::consent::POLICY_VERSION.into(),
                        link: Some(mygs_store_contract::Link {
                            label: "Steam Subscriber Agreement".into(),
                            url: "https://store.steampowered.com/subscriber_agreement/".into(),
                        }),
                    })
                }
            }
            (SignInInput::Cancel, _) => {
                self.drop_attempt();
                Ok(SignInStep::Done {
                    account: self.account_now()?,
                })
            }
            (SignInInput::Accept { version }, Pending::Notice { resume }) => {
                if version != crate::consent::POLICY_VERSION {
                    return Err(error(
                        ErrorCategory::Conflict,
                        codes::NOTICE_CHANGED,
                        "The Steam account notice changed. Review it again",
                    ));
                }
                self.request("consent.accept", json!({"version": version}))?;
                if resume {
                    *lock(&self.pending) = Pending::None;
                    return Ok(SignInStep::Done {
                        account: self.account_now()?,
                    });
                }
                *lock(&self.pending) = Pending::Choose;
                Ok(method_step())
            }
            // Choose also switches method at any later step of this sign-in.
            (
                SignInInput::Choose { method },
                Pending::Choose | Pending::Password | Pending::Attempt { .. },
            ) => {
                self.drop_attempt();
                match method {
                    SignInMethod::Password => {
                        *lock(&self.pending) = Pending::Password;
                        Ok(SignInStep::Password { username: None })
                    }
                    SignInMethod::Qr => self.start_attempt(json!({"method": "qr"}), true),
                    SignInMethod::WebPage
                    | SignInMethod::Browser
                    | SignInMethod::BrowserCapture => {
                        *lock(&self.pending) = Pending::Choose;
                        Err(error(
                            ErrorCategory::Account,
                            codes::METHOD_UNAVAILABLE,
                            "Steam signs in with a QR code or a password",
                        ))
                    }
                }
            }
            (SignInInput::Password { username, password }, Pending::Password) => self
                .start_attempt(
                    json!({"method": "password", "username": username,
                        "password": password.expose()}),
                    false,
                ),
            (
                SignInInput::Code { code },
                Pending::Attempt {
                    id,
                    qr,
                    code_sent: false,
                },
            ) => {
                let view = self
                    .request("login.submit", json!({"id": id, "code": code.expose()}))
                    .map_err(sign_in_error)?;
                self.attempt_step(&view, qr, true)
            }
            (SignInInput::Continue, Pending::Attempt { id, qr, code_sent }) => {
                let view = self
                    .request("login.status", json!({"id": id}))
                    .map_err(sign_in_error)?;
                self.attempt_step(&view, qr, code_sent)
            }
            _ => Err(out_of_order()),
        }
    }

    fn sign_out(&self) -> StoreResult<()> {
        self.drop_attempt();
        self.request("logout", json!({}))?;
        // Signing out stops what the sign-in started.
        self.block(self.service.release_helper());
        Ok(())
    }

    fn library(&self) -> StoreResult<Vec<StoreGame>> {
        let libraries = crate::steam::library_roots(&self.facts.roots);
        let mygs_copies = crate::installation::mygs_copies(self.root()).ok();
        Ok(self
            .cached()?
            .into_iter()
            .map(|game| self.store_game(game, &libraries, mygs_copies.as_ref()))
            .collect())
    }

    fn sync(&self) -> StoreResult<()> {
        self.request("sync", json!({})).map(|_| ())
    }

    fn plan_install(&self, request: &InstallRequest) -> StoreResult<InstallPlan> {
        self.capabilities().require(request.action.into())?;
        // As `steam.install` did: refused while shutting down, and initialized first.
        self.block(self.service.ready_for_jobs())
            .map_err(|e| store_error(&e))?;
        if request.action == JobAction::Uninstall
            && let Some(plan) = self.plan_client_copy_uninstall(&request.game)?
        {
            return Ok(plan);
        }
        let game = match self.owned(&request.game) {
            Ok(game) => game,
            // `steam.install` accepted an app the cached library does not list yet; its
            // platform is the request's, as there.
            Err(unknown)
                if request.action == JobAction::Download
                    && unknown.code == codes::GAME_UNKNOWN
                    && crate::valid_app(app_of(&request.game)).is_ok() =>
            {
                OwnedGame {
                    app_id: app_of(&request.game).to_owned(),
                    platform: request
                        .platform
                        .map(platform_word)
                        .unwrap_or_default()
                        .into(),
                    ..OwnedGame::default()
                }
            }
            Err(unknown) => return Err(unknown),
        };
        let app = game.app_id.clone();
        let (default_platform, listed) = platforms(&game);
        let platform = request.platform.unwrap_or(default_platform);
        if !listed.contains(&platform) {
            return Err(error(
                ErrorCategory::Conflict,
                codes::PLATFORM_UNAVAILABLE,
                "Steam has no build of this game for that platform",
            ));
        }
        let installed = install_state(&game) != InstallState::NotInstalled;
        if installed
            && !game.managed
            && matches!(request.action, JobAction::Repair | JobAction::Move)
        {
            return Err(error(
                ErrorCategory::Conflict,
                codes::CONFLICT,
                "Steam installed this copy. Repair or move it in Steam",
            ));
        }
        // With the Steam app running, its update of its own copy happens when the game starts
        // through it; the helper could not finish the update while Steam runs.
        if request.action == JobAction::Update
            && installed
            && client_copy_update(&game).is_some()
            && (self.facts.official)() == Official::Running
        {
            return Err(error(
                ErrorCategory::Conflict,
                codes::UPDATE_BY_CLIENT,
                "Steam updates this game when it starts",
            ));
        }
        let language = request
            .languages
            .iter()
            .find(|l| crate::content::LANGUAGES.iter().any(|(id, _)| id == l))
            .cloned();
        let (kind, planned) = match request.action {
            JobAction::Download | JobAction::Import if installed => {
                return Err(error(
                    ErrorCategory::Conflict,
                    codes::ALREADY_INSTALLED,
                    "This game is already installed",
                ));
            }
            JobAction::Download => {
                let mut payload = json!({"appId": app, "platform": platform_word(platform)});
                // An unlisted app without a chosen platform leaves it to the helper.
                if game.platform.is_empty() && request.platform.is_none() {
                    payload["platform"] = Value::Null;
                }
                if let Some(location) = &request.location {
                    payload["installDir"] = json!(location);
                }
                if let Some(language) = &language {
                    payload["language"] = json!(language);
                }
                ("install", self.service.plan_request("install", payload))
            }
            JobAction::Import => {
                let recovery = if request.source.is_none() {
                    crate::installation::import_recovery(self.root(), &app)
                        .map_err(|err| store_error(&err))?
                } else {
                    None
                };
                let source = request
                    .source
                    .as_ref()
                    .or_else(|| recovery.as_ref().map(|saved| &saved.source_dir))
                    .ok_or_else(|| {
                        error(
                            ErrorCategory::Storage,
                            codes::SOURCE_REQUIRED,
                            "Choose the existing game folder",
                        )
                    })?;
                let mut payload = json!({"appId": app, "sourceDir": source,
                    "platform": platform_word(platform)});
                if let Some(location) = request
                    .location
                    .as_ref()
                    .or_else(|| recovery.as_ref().map(|saved| &saved.destination_library))
                {
                    payload["destinationLibrary"] = json!(location);
                }
                ("import", self.service.plan_import(payload))
            }
            _ if !installed => return Err(not_installed()),
            JobAction::Update => (
                "update",
                self.service.plan_request("update", json!({"appId": app})),
            ),
            JobAction::Verify => (
                "verify",
                self.service.plan_request("verify", json!({"appId": app})),
            ),
            JobAction::Uninstall => (
                "uninstall",
                self.service
                    .plan_request("uninstall", json!({"appId": app})),
            ),
            JobAction::Repair => (
                "repair",
                self.service.plan_request("repair", json!({"appId": app})),
            ),
            JobAction::Move => ("move", self.plan_move(&game, request.location.as_deref())),
        };
        let (app, payload) = planned.map_err(|e| store_error(&e))?;
        let location = payload["targetDir"]
            .as_str()
            .and_then(|target| Path::new(target).parent())
            .map(Path::to_path_buf)
            .or_else(|| payload["installDir"].as_str().map(PathBuf::from))
            .or(payload["destinationLibrary"].as_str().map(PathBuf::from))
            .or_else(|| game.install_path.clone());
        let bytes = match request.action {
            JobAction::Download => game.install_size,
            JobAction::Move => payload["moveBytes"].as_u64().unwrap_or(0),
            _ => 0,
        };
        Ok(InstallPlan {
            game: app.clone(),
            action: request.action,
            title: Some(game.title.clone()).filter(|t| !t.is_empty()),
            cover: game.cover_url.clone(),
            locations: location
                .map(|path| LocationNeed {
                    path,
                    bytes,
                    free: None,
                })
                .into_iter()
                .collect(),
            download_bytes: Some(bytes).filter(|b| *b > 0),
            languages: payload["language"]
                .as_str()
                .map(str::to_owned)
                .into_iter()
                .collect(),
            transfer: None,
            payload: SteamService::job_payload(kind, &app, payload, false),
        })
    }

    fn job_worker(&self, action: JobAction) -> StoreResult<Arc<dyn JobWorker>> {
        self.capabilities().require(action.into())?;
        Ok(Arc::new(SteamWorker {
            action,
            service: self.service.clone(),
            runtime: self.runtime.clone(),
            official: self.facts.official.clone(),
            hand_to_client: self.facts.hand_to_client.clone(),
        }))
    }

    fn partial_data(
        &self,
        busy: &std::collections::BTreeSet<String>,
    ) -> StoreResult<Vec<PartialData>> {
        let busy = busy.iter().map(|game| app_of(game).to_owned()).collect();
        self.service
            .partial_data(&busy)
            .map_err(|error| store_error(&error))
    }
    fn discard_partial_data(
        &self,
        game: &str,
        stop: &dyn mygs_library::sweep::Stop,
    ) -> StoreResult<mygs_library::sweep::Swept> {
        self.block(self.service.discard_partial_data(app_of(game), stop))
            .map_err(|error| store_error(&error))
    }
    fn select_installation(&self, game: &str, installation: Option<&str>) -> StoreResult<()> {
        let owned = self.owned(game)?;
        let references = self.installations(&owned.app_id);
        if let Some(id) = installation
            && !references.iter().any(|copy| copy.id == id)
        {
            return Err(error(
                ErrorCategory::Internal,
                codes::INSTALLATION_UNKNOWN,
                "That Steam installation is no longer available",
            ));
        }
        crate::installation::set_preferred(self.root(), &owned.app_id, installation, &references)
            .map_err(|e| store_error(&e))
    }

    fn route_facts(&self, game: &str, evidence: &[EvidenceRecord]) -> StoreResult<RouteFacts> {
        let owned = self.owned(game)?;
        let build = owned.version.clone().filter(|_| owned.installed);
        let launch = self.local_launch_facts(&owned)?;
        let routes = [
            (ROUTE_STANDALONE, "Standalone"),
            (ROUTE_CLIENT, "Steam client"),
        ]
        .into_iter()
        .map(|(id, label)| Route {
            id: id.into(),
            label: label.into(),
            blockers: self.blockers(launch.as_ref(), id),
            evidence: RouteEvidence::select(evidence, &owned.app_id, build.as_deref(), id),
        })
        .collect();
        // Without the host's progress facts a Steam-prefix game's route is not decided here.
        let preferred = launch
            .as_ref()
            .filter(|launch| launch.progress_known || !launch.in_steam_prefix())
            .and_then(|launch| policy::route(&launch.facts).ok())
            .map(|route| match route.backend() {
                Backend::Standalone => ROUTE_STANDALONE.into(),
                Backend::Hybrid => ROUTE_CLIENT.into(),
            });
        Ok(RouteFacts {
            game: owned.app_id,
            build,
            routes,
            preferred,
        })
    }

    fn readiness(&self, request: &LaunchRequest) -> StoreResult<Readiness> {
        Self::known_route(&request.route)?;
        let owned = self.owned(&request.game)?;
        let launch = self.local_launch_facts(&owned)?;
        let check = |code: &str, passed: bool, message: &str| ReadinessCheck {
            code: code.into(),
            passed,
            message: message.into(),
        };
        let mut checks = vec![check(
            codes::NOT_INSTALLED,
            launch.is_some(),
            "Install this game first",
        )];
        if let Some(launch) = &launch {
            // A Steam app copy's pending update is a route fact: the route blockers name it.
            if !launch.facts.update_pending {
                checks.push(check(
                    codes::UPDATE_REQUIRED,
                    launch.complete,
                    "Update this game in Steam before playing",
                ));
            }
            // An incomplete copy also fails the idle check; report only the update.
            if launch.complete || launch.facts.update_pending {
                let idle = crate::ensure_installation_idle(
                    self.root(),
                    &owned.app_id,
                    &launch.steam.directory,
                );
                checks.push(check(
                    codes::BUSY,
                    idle.is_ok(),
                    "Pause or finish this game's installation before playing",
                ));
            }
        }
        for blocker in self.blockers(launch.as_ref(), &request.route) {
            if !checks.iter().any(|c| c.code == blocker.code) {
                checks.push(ReadinessCheck {
                    code: blocker.code,
                    passed: false,
                    message: blocker.message,
                });
            }
        }
        // Asked only for a launch that could start: the answer reads the game's Cloud record.
        let pending = if request.route == ROUTE_STANDALONE && checks.iter().all(|c| c.passed) {
            self.pending_baseline(&owned)
        } else {
            vec![]
        };
        Ok(Readiness {
            route: request.route.clone(),
            checks,
            pending,
        })
    }

    fn prepares(&self, game: &str) -> bool {
        self.owned(game)
            .is_ok_and(|owned| self.warm_target(&owned).is_some())
    }

    fn get_ready(&self, game: Option<&str>, stop: &dyn StopSignal) -> StoreResult<()> {
        let stopped = || error(ErrorCategory::Cancelled, codes::CANCELLED, "Stopped");
        if stop.stopped() {
            return Err(stopped());
        }
        let root = self.root();
        let account = crate::credentials::read_metadata(root)
            .ok()
            .flatten()
            .map(|metadata| metadata.steam_id);
        let Some(game) = game else {
            if account.is_none() {
                return Err(error(
                    ErrorCategory::Account,
                    codes::SIGNIN_REQUIRED,
                    "Sign in to Steam",
                ));
            }
            // The saved session's reconnect check, which the host's account loop already
            // ran before this: it proves the session, so no second sign-in is added.
            return if self.block(self.service.check_connection()) {
                Ok(())
            } else {
                Err(error(
                    ErrorCategory::Temporary,
                    codes::CONNECTION_REQUIRED,
                    "Steam is not connected",
                ))
            };
        };
        let owned = self.owned(game)?;
        // Not now: the host asks again later. `Ok` is kept for a game that was warmed or
        // that has nothing to warm on the route it would take.
        // `why` is only for the log.
        let busy = |why: &str| StoreError {
            detail: why.into(),
            ..error(ErrorCategory::Conflict, codes::BUSY, "Steam is in use")
        };
        // Never beside the official client, and one game per host: never beside a game
        // that runs or starts.
        if (self.facts.official)() == Official::Running
            || crate::session_monitor::status(root).is_some()
        {
            return Err(busy("the Steam app or a game runs"));
        }
        let (Some(mapping), Some(account)) = (self.warm_target(&owned), account) else {
            return Ok(());
        };
        let result = self.block(async {
            let status = crate::session_coordinator::status(root).await?;
            // A warm-up on the core is no lease: the broker lets the newest game in.
            if status["warming"] != true
                && (status["active_lease"] == true || status["playing_elsewhere"] == true)
            {
                return Ok(None);
            }
            let warm =
                crate::standalone::Runtime::warm(root, &owned.app_id, &account, Some(&mapping));
            tokio::pin!(warm);
            loop {
                tokio::select! {
                    result=&mut warm=>break result.map(|()| Some(true)),
                    // Leaving is the stop: the broker finishes the step in flight and
                    // starts no other core, unless a launch of this game waits for it.
                    _=tokio::time::sleep(std::time::Duration::from_millis(100))=>{
                        if stop.stopped() {
                            break Ok(Some(false));
                        }
                    }
                }
            }
        });
        match result {
            Ok(Some(true)) => Ok(()),
            Ok(Some(false)) => Err(stopped()),
            Ok(None) => Err(busy("the core is in use or the account plays elsewhere")),
            Err(refused)
                if refused
                    .downcast_ref::<crate::standalone::CoreFailure>()
                    .is_some_and(|failure| {
                        matches!(failure.0.as_str(), "warmup_refused" | "warmup_gave_way")
                    }) =>
            {
                // The warm-up gave way to the host's own stop, or to another request.
                Err(if stop.stopped() {
                    stopped()
                } else {
                    busy(&refused.to_string())
                })
            }
            Err(failed) => Err(store_error(&failed)),
        }
    }

    fn recipe(&self, request: &LaunchRequest) -> StoreResult<LaunchRecipe> {
        const REVIEW: &str = "MYGS_STEAM_PREFIX_REVIEW_REQUIRED";
        let owned = self.owned(&request.game)?;
        Self::known_route(&request.route)?;
        let launch = self.launch_facts(&owned)?;
        if let Some(first) = self
            .blockers(launch.as_ref(), &request.route)
            .into_iter()
            .next()
        {
            return Err(StoreError::new(first.category, first.code, first.message));
        }
        let launch = launch.ok_or_else(not_installed)?;
        let steam = &launch.steam;
        crate::ensure_installation_idle(self.root(), &owned.app_id, &steam.directory).map_err(
            |e| {
                e.downcast_ref::<StoreError>().cloned().unwrap_or_else(|| {
                    error(ErrorCategory::Conflict, codes::BUSY, e.to_string())
                        .with_detail(redacted(&e))
                })
            },
        )?;
        let recipe = steam.launch.as_ref().ok_or_else(not_installed)?;
        let backend = if request.route == ROUTE_STANDALONE {
            Backend::Standalone
        } else {
            Backend::Hybrid
        };
        let review = recipe.env.contains_key(REVIEW);
        let mut attempt = crate::steam::with_compatibility_attempt_for_backend(
            recipe,
            &self.compatibility_root(),
            &steam.id,
            request.runtime_retry.as_deref(),
            backend,
        )
        .map_err(|e| {
            if e.downcast_ref::<LaunchRequirement>().is_none() && review {
                error(
                    ErrorCategory::Conflict,
                    codes::ENVIRONMENT_REQUIRED,
                    e.to_string(),
                )
                .with_detail(redacted(&e))
            } else {
                store_error(&e)
            }
        })?;
        // The marker is for the resolver only and never reaches the game.
        attempt.env.remove(REVIEW);
        attempt.env.insert(
            "MYGS_STEAM_INSTALL_PATH".into(),
            steam.directory.to_string_lossy().into_owned(),
        );
        attempt.env.insert(
            "MYGS_STEAM_BACKEND".into(),
            match backend {
                Backend::Hybrid => "hybrid",
                Backend::Standalone => "standalone",
            }
            .into(),
        );
        let prefix = attempt.env.get("STEAM_COMPAT_DATA_PATH").map(PathBuf::from);
        Ok(LaunchRecipe {
            route: request.route.clone(),
            compatibility_tool: prefix
                .as_ref()
                .and(attempt.executable.file_name())
                .map(|name| name.to_string_lossy().into_owned()),
            progress_location: prefix.clone(),
            executable: attempt.executable,
            arguments: LaunchArguments::from(attempt.args),
            environment: attempt.env,
            working_directory: Some(attempt.cwd),
            // Steam prepares the client, Cloud and session in the host's launch preparation.
            prepare: vec![],
            played_offline: false,
            prefix,
        })
    }

    fn client_update(&self, game: &str) -> StoreResult<Option<JobProgress>> {
        let Some(update) = read_client_copy_update(&self.owned(game)?)? else {
            return Ok(None);
        };
        let total = update.to_download.filter(|total| *total > 0);
        let done = update
            .downloaded
            .map(|done| total.map_or(done, |t| done.min(t)));
        Ok(Some(JobProgress {
            done,
            total,
            fraction: done
                .zip(total)
                .map(|(done, total)| done as f64 / total as f64),
            ..JobProgress::default()
        }))
    }

    /// The core reports an upload as done after Steam Cloud took it and the record was written.
    fn confirms_uploads(&self) -> bool {
        true
    }

    fn cloud(&self, game: &str, request: CloudRequest) -> StoreResult<CloudState> {
        let app = self.owned(game)?.app_id;
        let state = self.cloud_state(&app)?;
        let action = match (request, &state) {
            (CloudRequest::State, CloudState::Synced { .. }) => {
                let app_id = app.parse().map_err(|_| unknown_game(&app))?;
                let confirmed = self.confirmed_sync(app_id).unwrap_or_else(|error| {
                    mygs_library::log::line(
                        "steam",
                        &format!("Cloud sync of app {app} not proven: {error:#}"),
                    );
                    None
                });
                return Ok(
                    confirmed.map_or(CloudState::NotTracked, |at| CloudState::Synced {
                        at: Some(at),
                    }),
                );
            }
            (CloudRequest::State | CloudRequest::DownloadBeforeLaunch, _) => return Ok(state),
            (CloudRequest::UploadAfterExit, CloudState::LocalNewer) => CloudAction::Retry,
            (CloudRequest::UploadAfterExit, _) => return Ok(state),
            (
                CloudRequest::Resolve(_),
                CloudState::Conflict {
                    other_account: Some(account),
                    ..
                },
            ) => {
                return Err(error(
                    ErrorCategory::Account,
                    codes::SIGNIN_REQUIRED,
                    format!("Sign in to {account} to resolve its Cloud progress"),
                ));
            }
            (CloudRequest::Resolve(CloudChoice::Local), CloudState::Conflict { .. }) => {
                CloudAction::UseLocal
            }
            (CloudRequest::Resolve(CloudChoice::Remote), CloudState::Conflict { .. }) => {
                CloudAction::UseRemote
            }
            // Nothing recorded to resolve: the next launch compares both sides.
            (CloudRequest::Resolve(_), _) => return Ok(state),
        };
        // Recovery starts the native core; it runs only under the host's admission.
        let Some(admission) = &self.facts.cloud_admission else {
            return Err(error(
                ErrorCategory::Conflict,
                codes::BUSY,
                "Steam Cloud recovery waits for the host. Retry from the game page",
            ));
        };
        let _guard = admission().map_err(|e| store_error(&e))?;
        let summary = self
            .block(crate::standalone::cloud::recover_pending_upload(
                self.root(),
                &app,
                action,
                // No backup store here: an interrupted background download stays for Play.
                &crate::standalone::cloud::no_copy,
            ))
            .map_err(|e| store_error(&e))?;
        Ok(Self::summary_state(&summary))
    }

    fn extras(&self, game: Option<&str>) -> StoreResult<mygs_page::Description> {
        crate::page::describe(self, game)
    }

    fn extra_action(&self, game: Option<&str>, action: &str, input: Value) -> StoreResult<Value> {
        let app = match game {
            Some(game) => Some(self.owned(game)?.app_id),
            None => None,
        };
        let app = app.as_deref();
        let run = |result: anyhow::Result<Value>| result.map_err(|e| store_error(&e));
        match (action, app) {
            ("installations", Some(app)) => {
                let items = self.installations(app);
                let selected = crate::installation::preferred_installation(self.root(), app);
                let recovery = crate::installation::import_recovery(self.root(), app);
                run(selected.and_then(|selected| {
                    Ok(json!({"installations": items, "selected": selected,
                        "recovery": recovery?}))
                }))
            }
            ("content", Some(app)) => run(crate::content::game_view(self.root(), app)),
            ("content", None) => run(crate::content::view(self.root())),
            ("installations.selected" | "installations.select", Some(_)) => {
                let key = if action == "installations.selected" {
                    "value"
                } else {
                    "installation"
                };
                let installation = match (action, input.get(key)) {
                    (_, Some(Value::Null)) | ("installations.select", None) => None,
                    (_, Some(Value::String(id))) => Some(id.as_str()),
                    _ => {
                        return Err(error(
                            ErrorCategory::Internal,
                            codes::INSTALLATION_UNKNOWN,
                            "Choose a Steam installation",
                        ));
                    }
                };
                self.select_installation(game.unwrap_or_default(), installation)?;
                Ok(json!({}))
            }
            ("route.report", Some(app)) => self.request("route.report", json!({"appId": app})),
            ("import.discard", Some(app)) => self.request("import.discard", json!({"appId": app})),
            ("consent", None) => self.request("consent.status", json!({})),
            ("consent.accept", None) => self.request(
                "consent.accept",
                json!({"version": input.get("version").cloned().unwrap_or(Value::Null)}),
            ),
            ("client", None) => {
                let official = (self.facts.official)();
                Ok(json!({"installed": official != Official::NotInstalled,
                    "running": official == Official::Running}))
            }
            // The desktop starts the official client in its own session; the host never does.
            ("open-client", _) => Err(error(
                ErrorCategory::Unsupported,
                codes::ACTION_UNKNOWN,
                "Open Steam from the MyGS desktop app",
            )),
            ("reconnect", None) => self.request("reconnect", json!({})),
            ("cloud.pending", None) => self.request("cloud.pending", json!({})),
            (
                "runtime.status" | "runtime.setup" | "runtime.pause" | "runtime.resume"
                | "runtime.cancel",
                None,
            ) => {
                let Some(tools) = &self.facts.runtime_tools else {
                    return Err(error(
                        ErrorCategory::Conflict,
                        codes::RUNTIME_REQUIRED,
                        "Set up Steam support on the host",
                    ));
                };
                match action {
                    "runtime.status" => Ok(self.block(tools.status())),
                    "runtime.setup" => run(self.block(tools.setup())),
                    "runtime.pause" => run(self.block(tools.pause())),
                    "runtime.resume" => run(self.block(tools.resume())),
                    _ => run(self.block(tools.cancel())),
                }
            }
            _ => Err(error(
                ErrorCategory::Unsupported,
                codes::ACTION_UNKNOWN,
                "Steam has no such action",
            )),
        }
    }
}

/// The Steam app's own copy: Steam open uninstalls it itself; Steam closed, MyGS removes
/// Steam's own files and the manifest. The player's files stay either way. Answers the job's
/// finished message, or `None` when stopped. Both the contract worker and the host's Steam
/// worker (`SteamService::transfer`) run this.
pub(crate) async fn uninstall_client_copy(
    root: &Path,
    app: &str,
    directory: &Path,
    official: &Arc<dyn Fn() -> Official + Send + Sync>,
    hand_to_client: &(dyn Fn(&str) -> anyhow::Result<()> + Send + Sync),
    stop: tokio::sync::watch::Receiver<bool>,
) -> StoreResult<Option<&'static str>> {
    if official() == Official::Running {
        hand_to_client(&format!("steam://uninstall/{app}")).map_err(|e| store_error(&e))?;
        let _ = std::fs::remove_file(crate::installation::uninstall_began(root, app));
        return Ok(Some("Steam is uninstalling this game"));
    }
    // The writer's lease, held for the whole removal: a running MyGS launch of this copy
    // holds the reader's, and the helper takes the same file for its own jobs.
    let lease =
        mygs_library::content_lease::ContentLease::write(&root.join(format!("app-{app}.lock")))
            .map_err(|cause| {
                error(
            ErrorCategory::Conflict,
            codes::BUSY,
            "This installation is in use. Close its game or finish the other operation first",
        )
        .with_detail(redacted(&cause))
            })?;
    let id = crate::installation::installation_id(app, directory).map_err(|e| store_error(&e))?;
    crate::session_coordinator::prepare_content_mutation(root, app)
        .await
        .map_err(|e| store_error(&e))?;
    struct Halted(tokio::sync::watch::Receiver<bool>);
    impl StopSignal for Halted {
        fn stopped(&self) -> bool {
            *self.0.borrow()
        }
    }
    let (root, app, directory) = (root.to_owned(), app.to_owned(), directory.to_owned());
    let official = official.clone();
    // Reading a large game takes minutes. The lease goes along: it must outlive the removal.
    tokio::task::spawn_blocking(move || {
        let _lease = lease;
        let clients = crate::steam::default_client_roots();
        let done = crate::installation::remove_client_copy(
            &root,
            &app,
            &directory,
            &clients,
            &Halted(stop),
            &|| official() == Official::Running,
        )?;
        if !done {
            return Ok(None);
        }
        crate::installation::clear_removed_preference(&root, &app, &id)?;
        Ok(Some("Completed"))
    })
    .await
    .map_err(anyhow::Error::from)
    .and_then(|done| done)
    .map_err(|e| store_error(&e))
}

/// Runs one Steam registry job through `SteamService::transfer`.
struct SteamWorker {
    action: JobAction,
    service: SteamService,
    runtime: tokio::runtime::Handle,
    official: Arc<dyn Fn() -> Official + Send + Sync>,
    hand_to_client: HandToClient,
}

impl SteamWorker {
    /// The Steam app's own copy: see `uninstall_client_copy`.
    fn uninstall_client_copy(
        &self,
        app: &str,
        directory: &Path,
        stop: &dyn StopSignal,
    ) -> StoreResult<JobOutcome> {
        let (halt, halted) = tokio::sync::watch::channel(stop.stopped());
        let done = self.runtime.block_on(async {
            let uninstall = uninstall_client_copy(
                self.service.root(),
                app,
                directory,
                &self.official,
                &*self.hand_to_client,
                halted,
            );
            tokio::pin!(uninstall);
            let mut tick = tokio::time::interval(std::time::Duration::from_millis(100));
            loop {
                tokio::select! {
                    biased;
                    done = &mut uninstall => break done,
                    _ = tick.tick() => {
                        if stop.stopped() {
                            halt.send_replace(true);
                        }
                    }
                }
            }
        })?;
        Ok(done.map_or(JobOutcome::Stopped, |message| {
            JobOutcome::Completed(json!({ "message": message }))
        }))
    }

    fn record(&self, job: &JobInput) -> mygs_downloads::JobRecord {
        use mygs_downloads::{JobPhase, JobRecord};
        JobRecord {
            id: job.id.clone(),
            kind: job.action.into(),
            store: "steam".into(),
            game_id: Some(format!("steam:{}", app_of(&job.game))),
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
            progress: job.progress.clone().into(),
            last_error: None,
            last_error_code: None,
            last_error_input: None,
            history: vec![],
            payload: job.payload.clone(),
            stage: None,
            extension: None,
            step: None,
        }
    }
}

impl JobWorker for SteamWorker {
    fn run(
        &self,
        job: &JobInput,
        progress: &dyn ProgressSink,
        stop: &dyn StopSignal,
    ) -> StoreResult<JobOutcome> {
        let operation = job.payload["operation"].as_str().unwrap_or_default();
        let expected = match self.action {
            JobAction::Download => "install",
            JobAction::Update => "update",
            JobAction::Verify => "verify",
            JobAction::Uninstall => "uninstall",
            JobAction::Import => "import",
            JobAction::Repair => "repair",
            JobAction::Move => "move",
        };
        if job.action != self.action
            || operation != expected
            || job.payload["appId"].as_str() != Some(app_of(&job.game))
        {
            return Err(error(
                ErrorCategory::Internal,
                codes::JOB_MISMATCH,
                "Job reached the wrong Steam worker",
            ));
        }
        if job.cancelled && job.keep_data {
            return Ok(JobOutcome::Stopped);
        }
        if job.payload["request"]["clientCopy"] == true {
            let directory = job.payload["request"]["installDir"]
                .as_str()
                .map(Path::new)
                .ok_or_else(not_installed)?;
            if job.cancelled {
                return Ok(JobOutcome::Stopped);
            }
            return self.uninstall_client_copy(app_of(&job.game), directory, stop);
        }
        let record = self.record(job);
        let (sender, mut reports) = tokio::sync::watch::channel(record.progress.clone());
        let (halt, halted) = tokio::sync::watch::channel(stop.stopped());
        let result = self.runtime.block_on(async {
            let transfer = self.service.transfer(&record, sender, halted);
            tokio::pin!(transfer);
            let mut tick = tokio::time::interval(std::time::Duration::from_millis(100));
            loop {
                tokio::select! {
                    biased;
                    result = &mut transfer => break result,
                    changed = reports.changed() => match changed {
                        Ok(()) => {
                            progress.report(JobProgress::from(reports.borrow_and_update().clone()));
                        }
                        // The transfer dropped its progress sender: it is finishing.
                        Err(_) => break (&mut transfer).await,
                    },
                    _ = tick.tick() => {
                        if stop.stopped() {
                            halt.send_replace(true);
                        }
                    }
                }
            }
        });
        if reports.has_changed().unwrap_or(false) {
            progress.report(JobProgress::from(reports.borrow_and_update().clone()));
        }
        match result {
            Ok(mygs_downloads::Outcome::Completed(value)) => {
                progress.report(JobProgress {
                    fraction: Some(1.0),
                    ..JobProgress::from(reports.borrow().clone())
                });
                Ok(JobOutcome::Completed(value))
            }
            Ok(mygs_downloads::Outcome::Stopped) => Ok(JobOutcome::Stopped),
            Err(failure) => Err(job_store_error(failure)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn helper_failure(code: &str) -> anyhow::Error {
        anyhow::Error::new(crate::process::HelperFailure::for_test(code))
    }

    /// The app serves store marks at `/sources/`; a relative path drew no Steam mark in Settings.
    #[test]
    fn the_steam_icon_is_a_path_the_app_serves() {
        assert_eq!(SteamStore::declared().0.icon, "/sources/steam.svg");
    }

    /// A launch failure arrives as text with the older wire code (`steam-signin-required:
    /// ...`); the adapter turns it into the shared code and the launch-time choice.
    #[test]
    fn a_core_is_warmed_only_for_a_standalone_launch_and_never_beside_the_official_client() {
        assert!(may_warm(true, Some(Backend::Standalone), Official::Closed));
        assert!(may_warm(
            true,
            Some(Backend::Standalone),
            Official::NotInstalled
        ));
        assert!(!may_warm(
            true,
            Some(Backend::Standalone),
            Official::Running
        ));
        assert!(!may_warm(true, Some(Backend::Hybrid), Official::Closed));
        assert!(!may_warm(true, None, Official::Closed));
        assert!(!may_warm(
            false,
            Some(Backend::Standalone),
            Official::Closed
        ));
    }

    #[test]
    fn launch_failure_text_becomes_a_typed_error() {
        for (requirement, category, code) in [
            (
                LaunchRequirement::SignIn,
                ErrorCategory::Account,
                codes::SIGNIN_REQUIRED,
            ),
            (
                LaunchRequirement::IndependentEnvironment,
                ErrorCategory::Conflict,
                codes::ENVIRONMENT_REQUIRED,
            ),
            (
                LaunchRequirement::RuntimeSetup,
                ErrorCategory::Conflict,
                codes::RUNTIME_REQUIRED,
            ),
            (
                LaunchRequirement::StandaloneFailed,
                ErrorCategory::Conflict,
                codes::STANDALONE_FAILED,
            ),
            (
                LaunchRequirement::UpdateRequired,
                ErrorCategory::Conflict,
                codes::UPDATE_REQUIRED,
            ),
        ] {
            let text = format!("{}: {requirement}", requirement.code());
            let (error, choice) = launch_failure(&text).expect("a launch requirement");
            assert_eq!((error.category, error.code.as_str()), (category, code));
            assert_eq!(error.message, requirement.to_string());
            assert_eq!(choice, requirement.choice());
        }
        assert_eq!(
            launch_failure("steam-standalone-failed: x")
                .unwrap()
                .1
                .unwrap()["choice"],
            "route_fallback"
        );
        assert!(launch_failure("Local game exited unsuccessfully.").is_none());
    }

    /// A locked desktop keyring is its own code, so a Cloud retry can wait for it.
    #[test]
    fn a_locked_keyring_is_keyring_locked() {
        let mapped = store_error(&helper_failure("credential_store_unavailable"));
        assert_eq!(
            (mapped.category, mapped.code.as_str()),
            (ErrorCategory::Account, codes::KEYRING_LOCKED)
        );
    }

    /// A typed error from the service passes through; the account and storage checks of the
    /// session coordinator map to their codes.
    #[test]
    fn typed_service_errors_pass_through() {
        let typed = StoreError::new(
            ErrorCategory::Conflict,
            codes::CLOSE_REQUIRED,
            "Close Steam before retrying this standalone Cloud upload",
        );
        let mapped = store_error(&anyhow::Error::new(typed.clone()));
        assert_eq!(
            (
                mapped.category,
                mapped.code.as_str(),
                mapped.message.as_str()
            ),
            (
                ErrorCategory::Conflict,
                codes::CLOSE_REQUIRED,
                typed.message.as_str()
            )
        );
        let changed = store_error(&anyhow::anyhow!("Steam account changed during preparation"));
        assert_eq!(
            (changed.category, changed.code.as_str()),
            (ErrorCategory::Account, codes::SIGNIN_REQUIRED)
        );
        let busy = store_error(&anyhow::anyhow!(
            "Steam account storage is busy. Retry after the other operation finishes"
        ));
        assert_eq!(
            (busy.category, busy.code.as_str()),
            (ErrorCategory::Conflict, codes::BUSY)
        );
    }

    #[test]
    fn launch_requirements_map_to_stable_codes() {
        for (found, category, code) in [
            (
                LaunchRequirement::SignIn,
                ErrorCategory::Account,
                codes::SIGNIN_REQUIRED,
            ),
            (
                LaunchRequirement::IndependentEnvironment,
                ErrorCategory::Conflict,
                codes::ENVIRONMENT_REQUIRED,
            ),
            (
                LaunchRequirement::RuntimeSetup,
                ErrorCategory::Conflict,
                codes::RUNTIME_REQUIRED,
            ),
            (
                LaunchRequirement::StandaloneFailed,
                ErrorCategory::Conflict,
                codes::STANDALONE_FAILED,
            ),
            (
                LaunchRequirement::CloseSteam,
                ErrorCategory::Conflict,
                codes::CLOSE_REQUIRED,
            ),
            (
                LaunchRequirement::SteamClient,
                ErrorCategory::Conflict,
                codes::CLIENT_REQUIRED,
            ),
            (
                LaunchRequirement::UpdateRequired,
                ErrorCategory::Conflict,
                codes::UPDATE_REQUIRED,
            ),
        ] {
            let mapped = store_error(&anyhow::Error::new(found).context("launch failed"));
            codes::check(&mapped).unwrap();
            assert_eq!((mapped.category, mapped.code.as_str()), (category, code));
            assert_eq!(mapped.message, found.to_string());
        }
    }

    #[test]
    fn helper_failures_map_to_stable_codes() {
        for (helper, category, code) in [
            (
                "steam_reconnecting",
                ErrorCategory::Temporary,
                codes::RECONNECTING,
            ),
            (
                "request_failed",
                ErrorCategory::Temporary,
                codes::CONNECTION_REQUIRED,
            ),
            (
                "request_timeout",
                ErrorCategory::Temporary,
                codes::CONNECTION_REQUIRED,
            ),
            (
                "session_expired",
                ErrorCategory::Account,
                codes::SIGNIN_REQUIRED,
            ),
            (
                "auth_rejected",
                ErrorCategory::Account,
                codes::SIGNIN_REQUIRED,
            ),
            (
                "consent_required",
                ErrorCategory::Account,
                codes::SIGNIN_REQUIRED,
            ),
            ("state_busy", ErrorCategory::Conflict, codes::BUSY),
            (
                "rate_limited",
                ErrorCategory::Temporary,
                codes::RATE_LIMITED,
            ),
            ("signin_in_progress", ErrorCategory::Conflict, codes::BUSY),
        ] {
            let mapped = store_error(&helper_failure(helper));
            codes::check(&mapped).unwrap();
            assert_eq!(
                (mapped.category, mapped.code.as_str()),
                (category, code),
                "{helper}"
            );
            assert!(!mapped.detail.contains("private-token"), "{helper}");
        }
    }

    /// A `store.*` failure says what the older `steam.*` operation said: the whole error
    /// chain, never the job sentences of `process::job_error`. The code
    /// still comes from the mapping (`helper_failures_map_to_stable_codes`).
    #[test]
    fn store_failures_keep_the_older_steam_sentence() {
        let cases = [
            anyhow::anyhow!("Steam support is shutting down"),
            anyhow::anyhow!("Steam support stopped").context("Could not queue the install"),
            anyhow::anyhow!("Steam operation timed out"),
            anyhow::anyhow!("No space left on device"),
            anyhow::anyhow!("Permission denied").context("Could not create the folder"),
            anyhow::anyhow!("something else").context("Could not queue the install"),
        ];
        for error in cases {
            let mapped = store_error(&error);
            assert_eq!(mapped.message, format!("{error:#}"));
            codes::check(&mapped).unwrap();
        }
        for helper in [
            "request_failed",
            "steam_reconnecting",
            "rate_limited",
            "integrity_failed",
            "session_expired",
            "cancelled",
            "ENOSPC",
            "EACCES",
            "state_busy",
        ] {
            let error = helper_failure(helper);
            let mapped = store_error(&error);
            assert_eq!(mapped.message, format!("{error:#}"), "{helper}");
            assert!(!mapped.message.contains("private-token"), "{helper}");
        }
    }

    #[test]
    fn cloud_choices_and_busy_service_checks_map_to_stable_codes() {
        let conflict =
            crate::standalone::cloud::action_required(&crate::standalone::cloud::CloudStatus {
                state: SteamCloud::Conflict,
                reason: Some("versions_diverged".into()),
            });
        let mapped = store_error(&conflict);
        assert_eq!(
            (mapped.category, mapped.code.as_str()),
            (ErrorCategory::Conflict, codes::CLOUD_CONFLICT)
        );
        assert!(!mapped.message.contains('{'), "{}", mapped.message);
        let busy = store_error(&anyhow::anyhow!(
            "This Steam game already has an active download operation"
        ));
        assert_eq!(
            (busy.category, busy.code.as_str()),
            (ErrorCategory::Conflict, codes::BUSY)
        );
    }

    #[test]
    fn job_failures_keep_their_category_and_name_the_code() {
        let error = crate::process::job_error(&helper_failure("steam_reconnecting"), false);
        let mapped = job_store_error(error);
        assert_eq!(
            (mapped.category, mapped.code.as_str()),
            (ErrorCategory::Temporary, codes::RECONNECTING)
        );
        let error = crate::process::job_error(&helper_failure("session_expired"), false);
        assert_eq!(job_store_error(error).code, codes::SIGNIN_REQUIRED);
        let error = crate::process::job_error(&helper_failure("ENOSPC"), false);
        let mapped = job_store_error(error);
        assert_eq!(
            (mapped.category, mapped.code.as_str()),
            (ErrorCategory::Storage, codes::STORAGE)
        );
        // A busy helper inside a job keeps the job's category, so the code follows it.
        let error = crate::process::job_error(&helper_failure("signin_in_progress"), false);
        let mapped = job_store_error(error);
        assert_eq!(
            (mapped.category, mapped.code.as_str()),
            (ErrorCategory::Internal, codes::STORE_FAILED)
        );
        let error = crate::process::job_error(&helper_failure("rate_limited"), false);
        assert_eq!(job_store_error(error).code, codes::RATE_LIMITED);
    }

    #[test]
    fn steam_games_list_their_platforms_and_states() {
        let game = OwnedGame {
            app_id: "620".into(),
            platform: "linux".into(),
            installed: true,
            managed: true,
            version: Some("1".into()),
            available_version: Some("2".into()),
            launch_configs: vec![
                json!({"config": {"oslist": "windows"}}),
                json!({"config": {"oslist": "linux,macos"}}),
            ],
            ..OwnedGame::default()
        };
        assert_eq!(
            platforms(&game),
            (Platform::Linux, vec![Platform::Linux, Platform::Windows])
        );
        assert_eq!(install_state(&game), InstallState::UpdateAvailable);
        assert_eq!(app_of("steam:620"), "620");
    }
}
