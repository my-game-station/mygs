//! Narrow owner-only native launch resolution; launch inputs never come from the peer.
#[path = "session_environment.rs"]
pub(crate) mod environment;
#[path = "launch_guard.rs"]
mod guard;
#[path = "launch_guard_request.rs"]
mod guard_request;
#[path = "launch_local.rs"]
mod local;
pub(crate) use local::COMPOSITORS;
#[path = "runtime_retry.rs"]
mod runtime_retry;
use crate::feature::{self, FeatureRequest, TrustedClient};
use anyhow::{Context, Result, ensure};
pub use guard::*;
pub use guard_request::*;
pub use local::*;
use mss_session::Game;
use serde_json::{Value, json};
use std::{
    os::unix::fs::PermissionsExt,
    path::{Component, Path},
};

pub async fn resolve(socket: &Path, client: &TrustedClient, game_id: &str) -> Result<Game> {
    resolve_with_target(socket, client, game_id, None).await
}

pub async fn resolve_with_target(
    socket: &Path,
    client: &TrustedClient,
    game_id: &str,
    target: Option<crate::StreamTarget>,
) -> Result<Game> {
    Ok(resolve_planned(socket, client, game_id, target, None, None)
        .await?
        .0)
}

/// `/mygs/internal/resolve-launch` with the chosen streaming method (`capture`, sent only by
/// this worker to `myhost host`). The reply may carry a `session` plan (from `myhost
/// host`); the Qt daemon's reply has none.
pub async fn resolve_planned(
    socket: &Path,
    client: &TrustedClient,
    game_id: &str,
    target: Option<crate::StreamTarget>,
    capture: Option<crate::CaptureMethod>,
    launch_action: Option<&str>,
) -> Result<(Game, Option<crate::resolver::SessionPlan>)> {
    ensure!(valid_game_id(game_id), "invalid game identifier");
    let mut body = launch_body(game_id, target, launch_action, false)?;
    let mut sent_capture = false;
    if let Some(capture) = capture {
        body["capture"] = serde_json::to_value(capture)?;
        sent_capture = true;
    }
    let path = "/mygs/internal/resolve-launch";
    let value = match internal(socket, client, path, body.clone()).await {
        // The Qt daemon refuses a body with `capture`; ask again the way it understands.
        Err(e) if sent_capture && e.downcast_ref::<BadBody>().is_some() => {
            body.as_object_mut().map(|o| o.remove("capture"));
            internal(socket, client, path, body).await?
        }
        other => other?,
    };
    let (game, plan) = parse_resolved(value)?;
    validate_game(&game, game_id)?;
    Ok((game, plan))
}

/// Split a `resolve-launch` reply: the optional `session` object comes out before the rest
/// is parsed as a `Game` (which denies unknown fields).
pub fn parse_resolved(mut value: Value) -> Result<(Game, Option<crate::resolver::SessionPlan>)> {
    let plan = match value.as_object_mut().and_then(|o| o.remove("session")) {
        None => None,
        Some(session) => Some(crate::resolver::SessionPlan::from_wire(&session)?),
    };
    let game: Game = serde_json::from_value(value).context("invalid resolved launch contract")?;
    Ok((game, plan))
}

/// `/mygs/internal/resolve-local-launch`: the daemon checks `client` is the local owner.
pub async fn resolve_local(
    socket: &Path,
    client: &TrustedClient,
    game_id: &str,
    target: Option<crate::StreamTarget>,
    launch_action: Option<&str>,
) -> Result<Game> {
    Ok(
        resolve_local_planned(socket, client, game_id, target, launch_action)
            .await?
            .0,
    )
}

/// The local worker needs the same source-owned metadata as the streaming worker.
/// Legacy owners returning a bare Game remain supported.
pub async fn resolve_local_planned(
    socket: &Path,
    client: &TrustedClient,
    game_id: &str,
    target: Option<crate::StreamTarget>,
    launch_action: Option<&str>,
) -> Result<(Game, Option<crate::resolver::SessionPlan>)> {
    resolve_local_planned_attempt(socket, client, game_id, target, launch_action, None).await
}

pub async fn resolve_local_planned_attempt(
    socket: &Path,
    client: &TrustedClient,
    game_id: &str,
    target: Option<crate::StreamTarget>,
    launch_action: Option<&str>,
    runtime_runner_id: Option<&str>,
) -> Result<(Game, Option<crate::resolver::SessionPlan>)> {
    ensure!(valid_game_id(game_id), "invalid game identifier");
    let mut body = launch_body(game_id, target, launch_action, true)?;
    if let Some(id) = runtime_runner_id {
        ensure!(
            mygs_runners::valid_attempt_runner_id(id),
            "Invalid installed runtime identity"
        );
        body["runtime_runner_id"] = json!(id);
    }
    let value = internal(socket, client, "/mygs/internal/resolve-local-launch", body).await?;
    let (game, plan) = parse_resolved(value)?;
    validate_game(&game, game_id)?;
    Ok((game, plan))
}

/// A launch's Cloud and route answers. The owner, or a paired device that may launch, sends
/// them. `steam-client` plays one launch through the
/// official client (route fallback).
pub fn recovery_action(action: &str) -> bool {
    matches!(
        action,
        "cloud-local"
            | "cloud-retry"
            | "cloud-use-local"
            | "cloud-use-remote"
            | "cloud-steam"
            | "standalone"
            | "steam-client"
            | "standalone-cloud-local"
            | "standalone-cloud-retry"
            | "standalone-cloud-use-local"
            | "standalone-cloud-use-remote"
    )
}

/// "Play with MyGS" answers a question the host asks only its owner: the host never asks a paired
/// device, and this answer goes past MyGS's own warning about games with anti-cheat.
pub fn owner_route_action(action: &str) -> bool {
    action == "standalone" || action.starts_with("standalone-cloud-")
}

/// The shared Cloud launch actions an Epic game accepts.
pub fn epic_cloud_action(action: &str) -> bool {
    matches!(
        action,
        "cloud-retry" | "cloud-local" | "cloud-use-local" | "cloud-use-remote"
    )
}

/// A launch action id: what an adapter may publish (`Action::validate`), without control characters.
pub(crate) fn valid_launch_action(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && !id.chars().any(char::is_control)
}

fn launch_body(
    game_id: &str,
    target: Option<crate::StreamTarget>,
    launch_action: Option<&str>,
    local: bool,
) -> Result<Value> {
    let mut body = json!({"game":game_id});
    if let Some(action) = launch_action {
        ensure!(valid_launch_action(action), "invalid launch action");
        body["launch_action"] = json!(action);
    }
    if let Some(target) = target {
        target.validate_launch(local)?;
        body["stream_target"] = serde_json::to_value(target)?;
    }
    Ok(body)
}

pub(crate) fn valid_game_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn validate_runtime(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "runtime directory must be absolute");
    let mut current = std::path::PathBuf::new();
    for part in path.components() {
        ensure!(!matches!(part, Component::ParentDir), "runtime traversal");
        current.push(part);
        let meta = std::fs::symlink_metadata(&current)?;
        ensure!(
            meta.is_dir() && !meta.file_type().is_symlink(),
            "runtime must contain only real directories"
        );
    }
    for child in [
        "_SaveData",
        "_Trophies",
        "_TempData",
        "_Cache",
        "_CrashCapture",
        "_HangTrace",
        "_ShaderLogs",
        "_CommandBuffers",
    ] {
        let child = path.join(child);
        match child.symlink_metadata() {
            Ok(meta) => {
                ensure!(
                    meta.is_dir() && !meta.file_type().is_symlink(),
                    "unsafe runtime child directory"
                );
                {
                    let mut directories = vec![child];
                    while let Some(directory) = directories.pop() {
                        for entry in std::fs::read_dir(directory)? {
                            let entry = entry?;
                            let kind = entry.file_type()?;
                            ensure!(!kind.is_symlink(), "symlink in mutable game state");
                            if kind.is_dir() {
                                directories.push(entry.path());
                            }
                        }
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}
pub(crate) fn validate_executable(game: &Game) -> Result<()> {
    let metadata = std::fs::metadata(&game.executable)?;
    ensure!(
        game.executable.is_absolute()
            && metadata.is_file()
            && metadata.permissions().mode() & 0o111 != 0,
        "invalid resolved executable"
    );
    Ok(())
}

pub(crate) fn validate_game(game: &Game, game_id: &str) -> Result<()> {
    ensure!(
        game.id == game_id && !game.name.is_empty(),
        "resolved game mismatch"
    );
    validate_executable(game)?;
    validate_runtime(game.cwd.as_deref().context("resolved runtime missing")?)?;
    game.validate_session_environment()?;
    if game.process_visibility == mss_session::ProcessVisibility::HostSteam {
        let name = game
            .executable
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        ensure!(
            // Refuses launching Valve's client program itself as a game (a fact about Valve's client, not a store branch).
            name != "steam"
                && name != "steam.sh"
                && !game
                    .args
                    .iter()
                    // Refuses launching Valve's client program itself as a game (a fact about Valve's client, not a store branch).
                    .any(|arg| arg == "-applaunch" || arg.starts_with("steam://")),
            "Steam IPC handoff cannot be supervised"
        );
    }
    ensure!(
        game.args.iter().all(|arg| !arg.contains('\0')
            && !["--streaming-only", "--streaming-socket"]
                .iter()
                .any(|bad| arg == bad || arg.starts_with(&format!("{bad}=")))),
        "legacy streaming argument rejected"
    );
    Ok(())
}

/// The owner answered `400 bad-body`.
#[derive(Debug)]
pub(crate) struct BadBody;

impl std::fmt::Display for BadBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "owner launch operation rejected (400)")
    }
}

impl std::error::Error for BadBody {}

/// The owner returned a complete refusal to a starting request.
#[derive(Debug)]
enum AdmissionRefused {
    Busy,
    Rejected(u16),
}

impl std::fmt::Display for AdmissionRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => f.write_str("host-busy"),
            Self::Rejected(status) => write!(f, "owner launch operation rejected ({status})"),
        }
    }
}

impl std::error::Error for AdmissionRefused {}

pub fn admission_refused(error: &anyhow::Error) -> bool {
    error.is::<AdmissionRefused>()
        || error
            .downcast_ref::<mygs_store_contract::StoreError>()
            .is_some_and(|error| mygs_store_contract::codes::check(error).is_ok())
}

pub(crate) const LAUNCH_FAILED_MESSAGE: &str = "This game could not start on the host.";

/// Reconstruct a typed refusal from a known code and public wording.
pub(crate) fn launch_refusal(code: &str) -> Option<mygs_store_contract::StoreError> {
    use mygs_store_contract::{StoreError, codes};
    let category = codes::category(code)?;
    let message = match code {
        codes::INSTALLATION_NOT_READY | codes::NOT_INSTALLED => {
            "Finish installing this game on the host first."
        }
        codes::GAME_FOLDER_MISSING => "The game's folder is missing. Reinstall it.",
        codes::JOB_BLOCKS_LAUNCH => "A job of this game must finish before it starts.",
        codes::GENERATED_CHANGED => "Game files a job built have changed; build them again.",
        // The launcher's sentence names the step; this one stands in when it is missing.
        codes::INSTALL_SCRIPT_FAILED => "A first-run step of this game did not finish. Try again.",
        codes::EXTENSION_DISABLED => "The extension is off.",
        codes::SESSION_CLOSED => {
            "This session was closed by another connection. Reconnect before launching."
        }
        codes::NOT_PLAYING => "No game is running in this session.",
        codes::GAME_ON_OTHER_SCREEN => "This game is playing on the host.",
        codes::TAKEOVER_FAILED => "The game could not move here. It keeps playing on the host.",
        codes::CLIENT_REQUIRED => "The store's launcher is not installed on the host.",
        codes::LAUNCHER_REQUIRED => "This game needs a launcher extension.",
        codes::RUNTIME_REQUIRED => "The compatibility tool this game needs is not installed.",
        // Also what a receiver that does not know the code shows.
        codes::UPDATE_STILL_RUNNING => "Still updating. Play again when it finishes.",
        _ => return None,
    };
    Some(StoreError::new(category, code, message))
}

pub(crate) fn contract_launch_refusal(code: &str) -> Option<mygs_store_contract::StoreError> {
    use mygs_store_contract::{StoreError, codes};
    let category = codes::category(code)?;
    Some(
        launch_refusal(code)
            .unwrap_or_else(|| StoreError::new(category, code, LAUNCH_FAILED_MESSAGE)),
    )
}

pub(crate) const PREPARE_SHARED_APPS: &str = "/mygs/internal/prepare-shared-apps";
pub(crate) const CLIENT_UPDATE: &str = "/mygs/internal/client-update";
pub(crate) const STORE_UPDATE: &str = "/mygs/internal/store-update";

/// Queues the store update of `game` that MyGS applies before a streamed launch: its
/// job, or `None` when there is none (or the store's client applies it).
pub async fn store_update_start(
    socket: &Path,
    client: &TrustedClient,
    game: &str,
) -> Option<String> {
    match internal(
        socket,
        client,
        STORE_UPDATE,
        serde_json::json!({"game": game}),
    )
    .await
    {
        Ok(value) => value["job"].as_str().map(str::to_owned),
        Err(error) => {
            mygs_library::log::line("launch", &format!("store update unknown: {error:#}"));
            None
        }
    }
}

/// The update job's progress while it runs; `None` once it finished. A failed or lost
/// update refuses the launch with `update-required`.
pub async fn store_update_job(
    socket: &Path,
    client: &TrustedClient,
    job: &str,
) -> Result<Option<mygs_store_contract::JobProgress>> {
    let value = internal(
        socket,
        client,
        STORE_UPDATE,
        serde_json::json!({"job": job}),
    )
    .await?;
    if value["done"] == true {
        return Ok(None);
    }
    if value["failed"] == true {
        return Err(mygs_store_contract::StoreError::new(
            mygs_store_contract::ErrorCategory::Conflict,
            mygs_store_contract::codes::UPDATE_REQUIRED,
            "The game's update did not finish.",
        )
        .into());
    }
    Ok(Some(
        serde_json::from_value(value["progress"].clone()).unwrap_or_default(),
    ))
}

/// The update `game`'s store client applies now, from the daemon: `None` when there is
/// none, an error when the daemon or the store could not say.
pub async fn client_update(
    socket: &Path,
    client: &TrustedClient,
    game: &str,
) -> Result<Option<mygs_store_contract::JobProgress>> {
    let value = internal(
        socket,
        client,
        CLIENT_UPDATE,
        serde_json::json!({"game": game}),
    )
    .await?;
    Ok(serde_json::from_value(value["progress"].clone())?)
}

/// Whether the launch holds for the store client's update: the first read, between two
/// preparation frames, so within the receiver's per-frame limit. Unknown keeps the usual startup.
pub async fn client_update_first(
    socket: &Path,
    client: &TrustedClient,
    game: &str,
) -> Option<mygs_store_contract::JobProgress> {
    const READ: std::time::Duration = std::time::Duration::from_secs(5);
    match tokio::time::timeout(READ, client_update(socket, client, game)).await {
        Ok(Ok(update)) => update,
        Ok(Err(error)) => {
            mygs_library::log::line("launch", &format!("client update unknown: {error:#}"));
            None
        }
        Err(_) => {
            mygs_library::log::line("launch", "client update unknown: the read timed out");
            None
        }
    }
}

/// How long the owner may take to answer `request`.
fn owner_deadline(request: &FeatureRequest, starting: bool) -> std::time::Duration {
    if matches!(
        request.path.as_str(),
        "/mygs/internal/resolve-launch" | "/mygs/internal/resolve-local-launch"
    ) {
        // Resolution may wait for the idle Steam app to close.
        request.deadline() + mygs_store_steam::steam_app::WAIT
    } else if starting {
        // The owner first waits for a background Cloud retry to end its core.
        request.deadline() + crate::operations::cloud::LAUNCH_YIELD
    } else {
        request.deadline()
    }
}

pub(crate) async fn internal(
    socket: &Path,
    client: &TrustedClient,
    path: &str,
    body: Value,
) -> Result<Value> {
    let starting = path == "/mygs/internal/session-runtime" && body["state"] == "starting";
    let request = FeatureRequest {
        request_id: 0,
        method: "POST".into(),
        path: path.into(),
        body: Some(body),
        if_none_match: None,
    };
    let response = if path == PREPARE_SHARED_APPS {
        let legacy = request
            .body
            .as_ref()
            .is_some_and(|body| body["legacy"] == true);
        // Include helper cancellation time and leave room for the remaining preparation.
        let budget = std::time::Duration::from_secs(if legacy { 8 } else { 60 });
        feature::forward_owner_with_deadline(socket, client, &request, budget).await?
    } else {
        let budget = owner_deadline(&request, starting);
        feature::forward_owner_with_deadline(socket, client, &request, budget).await?
    };
    let status = response.header.status;
    if (status == 409 || (starting && matches!(status, 400 | 403)))
        && let Ok(value) = serde_json::from_slice::<Value>(&response.body)
        && let Some(code) = value["error"].as_str()
    {
        if status == 409 && code == "host-busy" {
            return Err(if starting {
                AdmissionRefused::Busy.into()
            } else {
                anyhow::anyhow!("host-busy")
            });
        }
        let resolving = matches!(
            path,
            "/mygs/internal/resolve-launch" | "/mygs/internal/resolve-local-launch"
        );
        if response.header.content_type == "application/json" {
            // Reconstruct only known prerequisites. Neither arbitrary owner messages
            // nor private source error context may cross into the launcher's UI.
            if status == 409 && resolving {
                if code == crate::resolver::ResolveError::Unsupported.code() {
                    return Err(crate::resolver::ResolveError::Unsupported.into());
                }
                if let Some(requirement) =
                    mygs_store_steam::policy::LaunchRequirement::from_code(code)
                {
                    return Err(requirement.into());
                }
                if let Some(error) = mygs_store_epic::EpicLaunchError::from_code(code) {
                    return Err(error.into());
                }
            }
            if status == 409
                && (resolving || path == "/mygs/internal/session-runtime")
                && let Some(error) = contract_launch_refusal(code)
            {
                return Err(error.into());
            }
            if starting {
                return Err(AdmissionRefused::Rejected(status).into());
            }
        }
    }
    if response.header.status == 400
        && serde_json::from_slice::<Value>(&response.body)
            .ok()
            .is_some_and(|value| value["error"] == "bad-body")
    {
        return Err(BadBody.into());
    }
    ensure!(
        response.header.status == 200,
        "owner launch operation rejected ({})",
        response.header.status
    );
    ensure!(
        response.header.content_type == "application/json",
        "invalid owner launch content type"
    );
    Ok(serde_json::from_slice(&response.body)?)
}

/// One `/mygs/internal/session-runtime` request body; `state` stays raw so an
/// unknown value reaches the owner and is refused there (`invalid-runtime`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeRequest {
    pub session_id: String,
    pub game: String,
    pub client_id: String,
    pub runtime_directory: std::path::PathBuf,
    pub state: String,
    pub owner_pid: u32,
    pub owner_start: String,
    pub reservation_token: String,
    /// How the game ended, on `closing` and `closed`. The first one sent for
    /// a session is kept in the play record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<mss_transport::CloseReason>,
    /// The adapter's declared message for that exit code, when it listed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_message: Option<String>,
    /// On `acquired` of a local launch: local takeover asked for. The reply
    /// names the worker's device view socket when the worker took the host's pads over.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub takeover: bool,
}

pub type RuntimeFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + Send + 'a>>;

/// Seam for the session-runtime owner, so the daemon call can be swapped for the
/// in-process `admission::InProcessRuntimeOwner` without touching the callers.
pub trait SessionRuntimeOwner: Send + Sync {
    fn session_runtime<'a>(
        &'a self,
        client: &'a TrustedClient,
        request: &'a RuntimeRequest,
    ) -> RuntimeFuture<'a>;

    fn hand_over<'a>(
        &'a self,
        client: &'a TrustedClient,
        request: &'a RuntimeRequest,
        to: &'a TrustedClient,
    ) -> RuntimeFuture<'a>;
}

/// Today's owner: the legacy daemon behind `api.sock`.
pub struct DaemonRuntimeOwner<'a>(pub &'a Path);
impl SessionRuntimeOwner for DaemonRuntimeOwner<'_> {
    fn session_runtime<'a>(
        &'a self,
        client: &'a TrustedClient,
        request: &'a RuntimeRequest,
    ) -> RuntimeFuture<'a> {
        Box::pin(async move {
            internal(
                self.0,
                client,
                "/mygs/internal/session-runtime",
                serde_json::to_value(request)?,
            )
            .await
        })
    }

    fn hand_over<'a>(
        &'a self,
        client: &'a TrustedClient,
        request: &'a RuntimeRequest,
        to: &'a TrustedClient,
    ) -> RuntimeFuture<'a> {
        Box::pin(async move {
            internal(
                self.0,
                client,
                "/mygs/internal/session-hand-over",
                serde_json::json!({"client": client, "request": request, "to": to}),
            )
            .await
        })
    }
}

/// Stable owner context for a launch, independent of media attachment epochs.
/// The admission secret is never part of Game, management status, or a command line.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeContext {
    pub api_socket: std::path::PathBuf,
    pub local_game_lock: std::path::PathBuf,
    pub client: TrustedClient,
    pub session_id: String,
    pub game: String,
    pub runtime_directory: std::path::PathBuf,
    owner_pid: u32,
    owner_start: String,
    reservation_token: String,
}
impl RuntimeContext {
    pub fn new(
        integration: &crate::IntegrationConfig,
        client: TrustedClient,
        game: &Game,
    ) -> Result<Self> {
        validate_game(game, &game.id)?;
        let pid = std::process::id();
        Ok(Self {
            api_socket: integration.api_socket.clone(),
            local_game_lock: integration.local_game_lock.clone(),
            // The session needs who asked, not the pairing bookkeeping.
            client: TrustedClient {
                paired_at: None,
                last_seen: None,
                console: false,
                kind: None,
                method: None,
                approved_by: None,
                ..client
            },
            session_id: crate::random_token()?,
            game: game.id.clone(),
            runtime_directory: game.cwd.clone().context("runtime missing")?,
            owner_pid: pid,
            owner_start: process_start(pid)?,
            reservation_token: crate::random_token()?,
        })
    }
    pub async fn notify(&self, state: &str) -> Result<Value> {
        self.notify_via(&DaemonRuntimeOwner(&self.api_socket), state)
            .await
    }
    /// `acquired`, asking for local takeover when `takeover`.
    pub async fn notify_acquired(&self, takeover: bool) -> Result<Value> {
        let request = RuntimeRequest {
            takeover,
            ..self.runtime_request("acquired")
        };
        DaemonRuntimeOwner(&self.api_socket)
            .session_runtime(&self.client, &request)
            .await
    }
    /// A `closing` or `closed` notice that says how the game ended.
    pub async fn notify_end(
        &self,
        state: &str,
        end: Option<&crate::game_exit::EndReason>,
    ) -> Result<Value> {
        let request = RuntimeRequest {
            end: end.map(|end| end.reason),
            end_message: end.and_then(|end| end.message.clone()),
            ..self.runtime_request(state)
        };
        DaemonRuntimeOwner(&self.api_socket)
            .session_runtime(&self.client, &request)
            .await
    }
    /// Same transition through any runtime owner (the daemon today, `admission` in process later).
    pub async fn notify_via(&self, owner: &dyn SessionRuntimeOwner, state: &str) -> Result<Value> {
        owner
            .session_runtime(&self.client, &self.runtime_request(state))
            .await
    }
    pub async fn hand_over(&mut self, to: TrustedClient) -> Result<()> {
        DaemonRuntimeOwner(&self.api_socket)
            .hand_over(&self.client, &self.runtime_request("ready"), &to)
            .await?;
        self.client = to;
        Ok(())
    }
    pub fn runtime_request(&self, state: &str) -> RuntimeRequest {
        RuntimeRequest {
            session_id: self.session_id.clone(),
            game: self.game.clone(),
            client_id: self.client.id.clone(),
            runtime_directory: self.runtime_directory.clone(),
            state: state.into(),
            owner_pid: self.owner_pid,
            owner_start: self.owner_start.clone(),
            reservation_token: self.reservation_token.clone(),
            end: None,
            end_message: None,
            takeover: false,
        }
    }
    pub async fn prepare(&self) -> Result<()> {
        self.notify("starting").await?;
        Ok(())
    }
    pub(crate) async fn prepare_steam_shared_apps(
        &self,
        app: &str,
        applied: std::collections::BTreeMap<&str, &Value>,
        legacy: bool,
    ) -> Result<Value> {
        internal(
            &self.api_socket,
            &self.client,
            PREPARE_SHARED_APPS,
            json!({
                "request": self.runtime_request("preparing"),
                "app": app,
                "applied": applied,
                "legacy": legacy,
            }),
        )
        .await
    }

    /// Keep a separate, bounded preparation reservation alive while saves and account
    /// readiness are checked. This never extends the ordinary game/stream handshake.
    pub async fn prepare_operation<T>(
        &self,
        operation: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        self.prepare_operation_via(&DaemonRuntimeOwner(&self.api_socket), operation)
            .await
    }
    pub async fn prepare_operation_via<T>(
        &self,
        owner: &dyn SessionRuntimeOwner,
        operation: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        self.notify_via(owner, "preparing").await?;
        let result = tokio::time::timeout(crate::admission::PREPARATION_DEADLINE, async {
            tokio::pin!(operation);
            let mut heartbeat = tokio::time::interval(std::time::Duration::from_secs(5));
            heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            heartbeat.tick().await;
            loop {
                tokio::select! {
                    result = &mut operation => break result,
                    _ = heartbeat.tick() => { self.notify_via(owner, "preparing").await?; }
                }
            }
        })
        .await
        .map_err(|_| mygs_store_steam::standalone::cloud::launch_timeout())?;
        match result {
            Ok(value) => {
                self.notify_via(owner, "prepared").await?;
                Ok(value)
            }
            Err(error) => Err(error), // Caller stops its owned preparer before releasing admission.
        }
    }
    pub async fn wait_acquired(&self) -> Result<()> {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if self.notify("ready").await?["acquired"].as_bool() == Some(true) {
                    return Ok(());
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .context("game did not acquire its lifetime lock")?
    }
    pub async fn clear(&self) -> Result<()> {
        self.clear_with(None).await
    }
    /// `clear`, saying how the game ended.
    pub async fn clear_with(&self, end: Option<crate::game_exit::EndReason>) -> Result<()> {
        ensure!(
            mygs_store_steam::session_coordinator::cleanup_proven_soon(
                &mygs_store_steam::default_root()?
            )
            .await?,
            "Steam cleanup remains quarantined: its owned writer has not proved exit"
        );
        ensure!(
            !host_steam_ownership_blocked(&self.local_game_lock),
            "host Steam ownership blocks admission release"
        );
        ensure!(
            !crate::admission::lock_held(&self.local_game_lock),
            "Owned game lifetime lock is still held; cleanup remains quarantined"
        );
        self.notify_end("closed", end.as_ref()).await?;
        Ok(())
    }
}
/// Process birth time (field 22 of `/proc/<pid>/stat`), as runtime requests carry it.
pub fn process_start(pid: u32) -> Result<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let fields: Vec<_> = stat
        .rsplit_once(") ")
        .context("invalid process identity")?
        .1
        .split_whitespace()
        .collect();
    ensure!(fields.first() != Some(&"Z"), "launch owner exited");
    Ok(fields
        .get(19)
        .context("missing process identity")?
        .to_string())
}

#[cfg(test)]
mod tests {
    use crate::resolver::SessionKind;
    use serde_json::json;

    fn game() -> serde_json::Value {
        json!({"process_visibility": "private", "id": "a".repeat(64), "name": "G", "executable": "/g/run", "args": [], "cwd": "/g", "env": {}})
    }

    #[test]
    fn a_starting_notice_outlasts_the_wait_for_a_background_retry() {
        let request = super::FeatureRequest {
            request_id: 0,
            method: "POST".into(),
            path: "/mygs/internal/session-runtime".into(),
            body: Some(json!({"state": "starting"})),
            if_none_match: None,
        };
        assert!(
            super::owner_deadline(&request, true)
                > crate::operations::cloud::LAUNCH_YIELD + std::time::Duration::from_secs(5)
        );
    }

    #[test]
    fn client_required_has_a_sentence() {
        let error = super::launch_refusal(mygs_store_contract::codes::CLIENT_REQUIRED).unwrap();
        assert_eq!(error.category, mygs_store_contract::ErrorCategory::Conflict);
        assert_eq!(
            error.message,
            "The store's launcher is not installed on the host."
        );
    }

    #[tokio::test]
    async fn extension_launch_refusal_survives_owner_ipc_at_resolve_and_handoff() {
        use super::*;
        use mygs_store_contract::{StoreError, codes};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = dir.path().join("api.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)).unwrap();
        let executable = dir.path().join("fixture");
        std::fs::write(&executable, "").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();

        let mut resolved = game();
        resolved["executable"] = json!(executable);
        resolved["cwd"] = json!(dir.path());
        let refusal = json!({"error": "job-blocks-launch", "message": "Untrusted fixture text"});
        let owner = async {
            for (path, state, status, body) in [
                ("/mygs/internal/resolve-launch", None, 409, refusal.clone()),
                ("/mygs/internal/resolve-launch", None, 200, resolved),
                (
                    "/mygs/internal/session-runtime",
                    Some("starting"),
                    409,
                    refusal,
                ),
            ] {
                let (ipc, _) = listener.accept().await.unwrap();
                let mut ipc = BufReader::new(ipc);
                let mut line = String::new();
                ipc.read_line(&mut line).await.unwrap();
                let request: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(request["path"], path);
                assert_eq!(request["body"]["state"].as_str(), state);
                let body = serde_json::to_vec(&body).unwrap();
                let header = json!({"status": status, "content_type": "application/json",
                    "length": body.len(), "etag": null});
                ipc.write_all(format!("{header}\n").as_bytes())
                    .await
                    .unwrap();
                ipc.write_all(&body).await.unwrap();
            }
        };
        let client = TrustedClient {
            id: "11111111-2222-4333-8444-555555555555".into(),
            name: "Fixture".into(),
            paired_at: None,
            last_seen: None,
            console: false,
            kind: None,
            method: None,
            approved_by: None,
        };
        let launcher = async {
            let id = "a".repeat(64);
            let early = resolve(&socket, &client, &id).await.unwrap_err();
            let resolved = resolve(&socket, &client, &id).await.unwrap();
            let runtime = RuntimeContext {
                api_socket: socket,
                local_game_lock: dir.path().join("lifetime.lock"),
                client,
                session_id: "b".repeat(64),
                game: resolved.id,
                runtime_directory: resolved.cwd.unwrap(),
                owner_pid: std::process::id(),
                owner_start: process_start(std::process::id()).unwrap(),
                reservation_token: "c".repeat(64),
            };
            let starting = runtime.prepare().await.unwrap_err();
            for error in [early, starting] {
                let typed = error.downcast_ref::<StoreError>().unwrap();
                assert_eq!(typed.code, codes::JOB_BLOCKS_LAUNCH);
                assert_eq!(
                    typed.message,
                    "A job of this game must finish before it starts."
                );
                let stderr = format!("{:#}", local::local_launch_requirement(error));
                let (typed, choice) = crate::host_daemon::errors::launch_failure(&stderr).unwrap();
                assert_eq!(typed.code, codes::JOB_BLOCKS_LAUNCH);
                assert!(choice.is_none());
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(owner, launcher);
        })
        .await
        .unwrap();
    }

    #[test]
    fn session_plan_wire_carries_a_non_identity_profile_and_refuses_unknown_kinds() {
        use crate::resolver::SessionPlan;
        let mut plan = SessionPlan::local();
        plan.controllers = vec!["dualsense".into()];
        assert_eq!(
            plan.to_wire().as_object().unwrap().len(),
            3,
            "identity profile is not sent"
        );
        plan.controller_profile.swap_face_buttons = true;
        let back = SessionPlan::from_wire(&plan.to_wire()).unwrap();
        assert!(back.controller_profile.swap_face_buttons && back.kind == SessionKind::Local);
        assert!(
            SessionPlan::from_wire(
                &json!({"kind": "extension", "native_frames": false, "controllers": ["xbox"]})
            )
            .is_err()
        );
        assert!(SessionPlan::from_wire(&json!({"kind": "local", "native_frames": false, "controllers": [], "controller_profile": {"bogus": 1}})).is_err());
    }

    #[test]
    fn session_plan_wire_carries_more_controllers_only_past_four() {
        use crate::resolver::SessionPlan;
        let mut plan = SessionPlan::local();
        assert!(plan.to_wire().get("max_controllers").is_none());
        plan.max_controllers = 16;
        assert_eq!(
            SessionPlan::from_wire(&plan.to_wire())
                .unwrap()
                .max_controllers,
            16
        );
        let wire = |n: u64| json!({"kind": "local", "native_frames": false, "controllers": [], "max_controllers": n});
        assert!(SessionPlan::from_wire(&wire(0)).is_err());
        assert!(SessionPlan::from_wire(&wire(17)).is_err());
        let old = json!({"kind": "local", "native_frames": false, "controllers": []});
        assert_eq!(SessionPlan::from_wire(&old).unwrap().max_controllers, 4);
    }

    #[test]
    fn a_profile_with_every_field_survives_the_session_plan_wire() {
        use crate::resolver::SessionPlan;
        use myinput::mapping::*;
        let mut plan = SessionPlan::local();
        plan.controller_profile = Profile {
            swap_face_buttons: true,
            remap: [(4, 5)].into(),
            left_stick: StickProfile {
                dead_zone: 0.1,
                curve: Curve::Power { exponent: 2. },
                invert_x: true,
                invert_y: true,
            },
            right_stick: StickProfile {
                dead_zone: 0.2,
                ..Default::default()
            },
            triggers: [
                TriggerProfile { threshold: 0.1 },
                TriggerProfile { threshold: 0.3 },
            ],
            gyro: GyroMode::Stick {
                side: StickSide::Right,
                gain: 2.,
            },
            touch_regions: vec![
                TouchRegion {
                    rect: [0., 0., 0.2, 0.2],
                    action: RegionAction::Ignore,
                },
                TouchRegion {
                    rect: [0.8, 0.8, 1., 1.],
                    action: RegionAction::Button { bit: 13 },
                },
            ],
            ..Default::default()
        };
        let back = SessionPlan::from_wire(&plan.to_wire()).unwrap();
        assert_eq!(back.controller_profile, plan.controller_profile);
    }

    #[test]
    fn steam_and_local_plans_parse_any_controllers_but_extension_plans_are_checked() {
        use crate::resolver::SessionPlan;
        for plan in [SessionPlan::steam(), SessionPlan::local()] {
            assert_eq!(
                SessionPlan::from_wire(&plan.to_wire()).unwrap().kind,
                plan.kind
            );
        }
        // Old plans carried whatever strings the host put in `controllers`.
        for kind in ["steam", "local"] {
            assert!(
                SessionPlan::from_wire(
                    &json!({"kind": kind, "native_frames": false, "controllers": ["xbox"]})
                )
                .is_ok(),
                "{kind}"
            );
        }
        assert!(
            SessionPlan::from_wire(
                &json!({"kind": "extension", "native_frames": false, "controllers": ["xbox"]})
            )
            .is_err()
        );
        let daemon = SessionPlan {
            kind: SessionKind::Daemon,
            ..SessionPlan::local()
        };
        assert!(!daemon.virtual_dualsense());
    }

    #[test]
    fn local_resolve_body_carries_local_fields_and_keeps_stream_limits() {
        let target: crate::StreamTarget = serde_json::from_value(json!({
            "width":1920, "height":1080, "fps":360, "refresh_rate":144, "vrr":false
        }))
        .unwrap();
        let body = super::launch_body("fixture", Some(target), None, true).unwrap();
        assert_eq!(body["stream_target"]["fps"], 360);
        assert_eq!(body["stream_target"]["refresh_rate"], 144);
        assert_eq!(body["stream_target"]["vrr"], false);
        assert!(super::launch_body("fixture", Some(target), None, false).is_err());
        let at_stream_cap = crate::StreamTarget { fps: 240, ..target };
        assert!(super::launch_body("fixture", Some(at_stream_cap), None, false).is_err());
        let stream = crate::StreamTarget {
            refresh_rate: None,
            vrr: None,
            follow_game: false,
            screen: None,
            ..at_stream_cap
        };
        let body = super::launch_body("fixture", Some(stream), None, false).unwrap();
        assert!(body["stream_target"].get("refresh_rate").is_none());
        assert!(body["stream_target"].get("vrr").is_none());
    }

    #[test]
    fn resolve_reply_parses_with_and_without_a_session_plan() {
        let (plain, none) = super::parse_resolved(game()).unwrap();
        assert!(none.is_none());
        let mut with = game();
        with["session"] =
            json!({"kind": "extension", "native_frames": true, "controllers": ["dualsense"]});
        let (planned, plan) = super::parse_resolved(with).unwrap();
        assert_eq!(
            serde_json::to_value(&planned).unwrap(),
            serde_json::to_value(&plain).unwrap()
        );
        let plan = plan.unwrap();
        assert_eq!(
            (
                plan.kind.clone(),
                plan.native_frames,
                plan.controllers.as_slice()
            ),
            (
                SessionKind::Extension,
                true,
                ["dualsense".to_string()].as_slice()
            )
        );
        assert_eq!(
            super::parse_resolved(json!({"session": plan.to_wire()}))
                .ok()
                .map(|_| ()),
            None,
            "game fields still required"
        );
        for bad in [
            json!({"kind": "daemon", "native_frames": false, "controllers": []}),
            json!({"kind": "steam", "native_frames": false}),
            json!("steam"),
        ] {
            let mut g = game();
            g["session"] = bad.clone();
            assert!(super::parse_resolved(g).is_err(), "{bad}");
        }
        let mut extra = game();
        extra["other"] = json!(1);
        assert!(
            super::parse_resolved(extra).is_err(),
            "Game denies unknown fields"
        );
    }
}
