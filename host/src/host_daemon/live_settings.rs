//! The daemon owns local live applies and prepares and saves streamed applies.
use super::{Shared, blocking, lock, settings_control, wire::WireReply};
use crate::feature::TrustedClient;
use crate::host_library::Viewer;
use crate::launch_resolver::RuntimeRequest;
use crate::live_settings::{
    self, Destination, Layer, LiveCapture, LiveContext, LiveFailure, LivePorts, LiveResult,
    PreparedLive, SessionEnded,
};
use anyhow::{Result, ensure};
use mss_capture::{ApplyError, MetricsFeed, OutputMode, PendingApply, SessionChannel};
use mygs_store_contract::{ErrorCategory, codes};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct LocalLive {
    endpoint: Option<LocalEndpoint>,
    stream: StreamPreparation,
}

struct LocalEndpoint {
    game: String,
    generation: u64,
    feed: MetricsFeed,
    /// The admission reservation, once the resolving launcher starts it.
    session: Option<String>,
    context: Option<LiveContext>,
    slot: Arc<tokio::sync::Mutex<()>>,
}

impl LocalLive {
    pub(super) fn bind(&mut self, parent: &Path, game: &str, generation: u64) -> Result<PathBuf> {
        if let Some(current) = &self.endpoint {
            ensure!(
                generation >= current.generation,
                "local launch was superseded"
            );
            if generation == current.generation {
                ensure!(game == current.game, "local launch game changed");
                return Ok(current.feed.socket().to_owned());
            }
        }
        let feed = MetricsFeed::bind_local(parent)?;
        let path = feed.socket().to_owned();
        self.endpoint = Some(LocalEndpoint {
            game: game.into(),
            generation,
            feed,
            session: None,
            context: None,
            slot: Arc::default(),
        });
        Ok(path)
    }

    pub(super) fn launch_mode(
        &mut self,
        display: OutputMode,
        output: &mygs_page::standard::Applied,
    ) {
        let Some(entry) = &mut self.endpoint else {
            return;
        };
        if entry.context.is_some() {
            return;
        }
        let Ok(Value::Object(values)) = serde_json::to_value(output) else {
            return;
        };
        entry.context = live_settings::output_mode(display, &values).map(|current| LiveContext {
            capture: LiveCapture::None,
            current,
            display: Some((display.width, display.height)),
            producer_version: None,
        });
    }

    pub(super) fn channel(&self, game: &str, generation: u64) -> Option<SessionChannel> {
        self.endpoint
            .as_ref()
            .filter(|entry| entry.generation == generation && entry.game == game)
            .map(|entry| entry.feed.session_channel())
    }

    pub(super) fn clear(&mut self, generation: u64) {
        if self
            .endpoint
            .as_ref()
            .is_some_and(|entry| entry.generation == generation)
        {
            self.endpoint = None;
        }
    }

    pub(super) fn started(&mut self, game: &str, generation: u64, session: &str) {
        if let Some(entry) = &mut self.endpoint
            && entry.generation == generation
            && entry.game == game
            && entry.session.is_none()
        {
            entry.session = Some(session.into());
        }
    }

    pub(super) fn ended(&mut self, generation: u64, session: &str) {
        if self
            .endpoint
            .as_ref()
            .is_some_and(|entry| entry.session.as_deref() == Some(session))
        {
            self.clear(generation);
        }
    }

    pub(super) fn reconcile(
        &mut self,
        generation: u64,
        launcher_running: bool,
        active: Option<&str>,
    ) {
        let Some(entry) = &self.endpoint else { return };
        if entry.generation < generation
            || (entry.generation == generation
                && (!launcher_running
                    || entry
                        .session
                        .as_deref()
                        .is_some_and(|session| Some(session) != active)))
        {
            self.clear(entry.generation);
        }
    }
}

pub(super) async fn launch_display(
    profile: &Path,
    target: Option<crate::StreamTarget>,
) -> OutputMode {
    if let Some(target) = target {
        return OutputMode {
            width: target.width,
            height: target.height,
            fps: target.fps,
        };
    }
    // Same launch facts as the ordinary registry resolver when there is no display offer.
    let profile = profile.to_owned();
    blocking(move || {
        let direct = profile.join("host.json");
        let path = if direct.is_file() {
            direct
        } else {
            profile.join("native/host.json")
        };
        let video = crate::HostConfig::load(&path).unwrap_or_default().video;
        OutputMode {
            width: video.width,
            height: video.height,
            fps: video.fps,
        }
    })
    .await
}

fn not_playing() -> LiveFailure {
    LiveFailure::new(codes::NOT_PLAYING, None)
}

fn bad_body() -> LiveFailure {
    LiveFailure::new("bad-body", None)
}

fn storage() -> LiveFailure {
    LiveFailure::new(codes::STORAGE, None)
}

pub(super) fn producer_version(shared: &Shared, game: &str) -> Option<u32> {
    let (session, local) = lock(&shared.admission)
        .active()
        .map(|(id, local)| (id.to_owned(), local))?;
    let launch = shared.local.snapshot();
    if !local || !launch.process_running || launch.id != game {
        return None;
    }
    let live = lock(&shared.local_live);
    live.endpoint
        .as_ref()
        .filter(|entry| entry.session.as_deref() == Some(&session))?;
    live.channel(game, launch.generation)?.version()
}

struct LocalSession {
    game: String,
    id: String,
    launch_generation: u64,
    connection_generation: u64,
    channel: SessionChannel,
}

impl LocalSession {
    fn current(&self, shared: &Shared, owner: &str) -> bool {
        let launch = shared.local.snapshot();
        launch.process_running
            && launch.id == self.game
            && launch.generation == self.launch_generation
            && self.channel.live_generation() == Some(self.connection_generation)
            && {
                let admission = lock(&shared.admission);
                admission.running() == Some((&self.id, &self.game))
                    && admission.active_client() == Some(owner)
                    && admission.active() == Some((&self.id, true))
            }
    }
}

struct LocalPorts<'a> {
    shared: &'a Arc<Shared>,
    viewer: Viewer<'a>,
    session: LocalSession,
    plan: &'a PreparedLive,
}

impl LivePorts for LocalPorts<'_> {
    fn begin_apply(&self, values: Map<String, Value>) -> Result<PendingApply, ApplyError> {
        self.session
            .channel
            .begin_apply_for(self.session.connection_generation, values)
    }

    async fn restart_media(&mut self, mode: OutputMode) -> Result<()> {
        ensure!(self.current(), "local session ended");
        let mut live = lock(&self.shared.local_live);
        let context = live
            .endpoint
            .as_mut()
            .filter(|entry| {
                entry.generation == self.session.launch_generation
                    && entry.session.as_deref() == Some(&self.session.id)
            })
            .and_then(|entry| entry.context.as_mut())
            .ok_or(SessionEnded)?;
        context.current = mode;
        Ok(())
    }

    async fn save(&mut self, result: &LiveResult) -> Result<()> {
        save(
            self.shared,
            &self.session.game,
            self.viewer,
            self.plan,
            result,
            || self.current(),
        )
        .await
    }

    fn current(&self) -> bool {
        self.session.current(self.shared, self.viewer.client)
    }
}

pub(super) async fn apply(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    reply(apply_local(shared, request).await)
}

async fn apply_local(
    shared: &Arc<Shared>,
    request: &Map<String, Value>,
) -> Result<LiveResult, LiveFailure> {
    let values = request
        .get("values")
        .and_then(Value::as_object)
        .filter(|values| (1..=128).contains(&values.len()))
        .filter(|_| {
            request
                .keys()
                .all(|key| matches!(key.as_str(), "type" | "values"))
        })
        .ok_or_else(bad_body)?;
    let launch = shared.local.snapshot();
    let session = {
        let admission = lock(&shared.admission);
        let (session, game) = admission.running().ok_or_else(not_playing)?;
        if !launch.process_running
            || game != launch.id
            || admission.active() != Some((session, true))
        {
            return Err(not_playing());
        }
        session.to_owned()
    };
    let source = || LiveFailure::refused(Layer::Source);
    let (mut context, channel, _slot) = {
        let live = lock(&shared.local_live);
        let endpoint = live
            .endpoint
            .as_ref()
            .filter(|entry| entry.session.as_deref() == Some(&session))
            .ok_or_else(source)?;
        (
            endpoint.context.ok_or_else(source)?,
            live.channel(&launch.id, launch.generation)
                .ok_or_else(source)?,
            endpoint
                .slot
                .clone()
                .try_lock_owned()
                .map_err(|_| LiveFailure::new(codes::BUSY, None))?,
        )
    };
    let connection_generation = channel.live_generation().ok_or_else(source)?;
    let session = LocalSession {
        game: launch.id,
        id: session,
        launch_generation: launch.generation,
        connection_generation,
        channel,
    };
    context.producer_version = Some(2);
    let profile = shared.options.profile.clone();
    let owner = blocking(move || super::local::local_identity(&profile))
        .await
        .map_err(|error| {
            mygs_library::log::line("live-settings", &format!("local identity failed: {error}"));
            storage()
        })?;
    if !session.current(shared, &owner) {
        return Err(not_playing());
    }
    let viewer = Viewer {
        client: &owner,
        paired: false,
    };
    let plan = shared
        .library
        .prepare_live(
            &session.game,
            viewer,
            &shared.options.profile.join("clients"),
            &context,
            values.clone(),
        )
        .await;
    if !session.current(shared, &owner) {
        return Err(not_playing());
    }
    let plan = plan?;
    let mut ports = LocalPorts {
        shared,
        viewer,
        session,
        plan: &plan,
    };
    live_settings::run(plan.clone(), &mut ports).await
}

async fn save(
    shared: &Arc<Shared>,
    game: &str,
    viewer: Viewer<'_>,
    plan: &PreparedLive,
    result: &LiveResult,
    current: impl Fn() -> bool + Send + Sync,
) -> Result<()> {
    ensure!(
        result
            .refused
            .keys()
            .all(|key| plan.destinations().contains_key(key)),
        "unprepared refusal"
    );
    let standard = serde_json::to_value(&result.applied)?;
    let mut writes = Vec::new();
    for (key, value) in standard
        .as_object()
        .expect("Applied serializes to an object")
    {
        let Some(Destination::Standard { scope }) = plan.destinations().get(key) else {
            anyhow::bail!("unprepared standard setting");
        };
        ensure!(
            !result.refused.contains_key(key),
            "refused standard setting"
        );
        ensure!(
            !super::port_mapping::owner_only(key),
            "owner-only setting in a live save"
        );
        if let Some(scope) = scope {
            mygs_library::settings_registry::check_write(key, *scope, scope.per_game(), value)
                .map_err(|error| {
                    anyhow::anyhow!("applied value rejected by registry: {}", error.code())
                })?;
            let mut request = Map::from_iter([
                ("key".into(), json!(key)),
                ("value".into(), value.clone()),
                ("scope".into(), json!(scope)),
            ]);
            if scope.per_game() {
                request.insert("gameId".into(), json!(game));
            }
            writes.push(request);
        }
    }
    if !current() {
        return Err(SessionEnded.into());
    }
    shared
        .library
        .save_live_items(
            game,
            viewer,
            &shared.options.profile.join("clients"),
            plan,
            result,
            &current,
        )
        .await
        .map_err(|error| {
            if error.code == codes::NOT_PLAYING {
                SessionEnded.into()
            } else {
                anyhow::anyhow!("item persistence refused: {}", error.code)
            }
        })?;
    for request in writes {
        if !current() {
            return Err(SessionEnded.into());
        }
        let reply = settings_control::handle(shared, "settings.set", &request).await;
        // The authority logs the underlying cause. Its raw reply can contain host paths.
        ensure!(reply["ok"] == true, "standard setting persistence refused");
    }
    Ok(())
}

fn reply(result: Result<LiveResult, LiveFailure>) -> Value {
    match result {
        Ok(result) => {
            let mut value = json!(result);
            value["ok"] = json!(true);
            value
        }
        Err(failure) => {
            let message = failure
                .refusal_reason()
                .unwrap_or_else(|| match failure.code.as_str() {
                    codes::LIVE_TIMEOUT if failure.partial.is_some() => {
                        "The game applied settings, but the stream did not change.".into()
                    }
                    codes::LIVE_TIMEOUT => "The game did not answer in time.".into(),
                    codes::NOT_PLAYING => "No game is running in this session.".into(),
                    codes::OWNER_ONLY => "Only the host's owner can change this.".into(),
                    codes::BUSY => "A settings change is already in progress.".into(),
                    codes::STORAGE => {
                        "The game applied settings, but they could not be saved.".into()
                    }
                    "bad-body" | codes::VALUE_INVALID => "Invalid settings request.".into(),
                    _ => "This setting cannot change while playing.".into(),
                });
            let category = codes::category(&failure.code).unwrap_or(ErrorCategory::Internal);
            let mut value = failure
                .partial
                .map_or_else(|| json!({}), |result| json!(result));
            value["ok"] = json!(false);
            value["message"] = json!(message);
            value["error"] =
                json!({"category": category, "code": failure.code, "message": message});
            if let Some(layer) = failure.layer {
                value["error"]["layer"] = json!(layer);
            }
            value
        }
    }
}

#[derive(Default)]
struct StreamPreparation {
    sequence: u64,
    pending: Option<StreamPlan>,
    slot: Arc<tokio::sync::Mutex<()>>,
}

struct StreamPlan {
    session: String,
    generation: u64,
    plan: PreparedLive,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PrepareRequest {
    runtime: RuntimeRequest,
    generation: u64,
    context: LiveContext,
    values: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveRequest {
    runtime: RuntimeRequest,
    generation: u64,
    ticket: u64,
    result: LiveResult,
}

fn stream_current(
    shared: &Shared,
    client: &TrustedClient,
    runtime: &RuntimeRequest,
    peer_pid: Option<u32>,
) -> bool {
    if runtime.client_id != client.id {
        return false;
    }
    let admission = lock(&shared.admission);
    admission.active() == Some((&runtime.session_id, false))
        && peer_pid.is_some_and(|pid| admission.matches_running(runtime, pid))
}

/// The stream worker holds its transaction slot until media and persistence finish.
/// The daemon retains only the latest plan. A fresh prepare supersedes an abandoned ticket.
pub(super) async fn internal(
    shared: &Arc<Shared>,
    client: TrustedClient,
    body: &Map<String, Value>,
    peer_pid: Option<u32>,
    prepare: bool,
) -> WireReply {
    let viewer = Viewer {
        client: &client.id,
        paired: true,
    };
    let result = if prepare {
        prepare_stream(shared, &client, viewer, body, peer_pid).await
    } else {
        save_stream(shared, &client, viewer, body, peer_pid).await
    };
    match result {
        Ok(value) => WireReply::json(200, &value),
        Err(error) => {
            let status = match error.code.as_str() {
                "bad-body" | codes::VALUE_INVALID => 400,
                codes::OWNER_ONLY => 403,
                codes::STORAGE => 500,
                _ => 409,
            };
            WireReply::json(status, &json!(error))
        }
    }
}

fn stream_slot(shared: &Shared) -> Result<tokio::sync::OwnedMutexGuard<()>, LiveFailure> {
    lock(&shared.local_live)
        .stream
        .slot
        .clone()
        .try_lock_owned()
        .map_err(|_| LiveFailure::new(codes::BUSY, None))
}

async fn prepare_stream(
    shared: &Arc<Shared>,
    client: &TrustedClient,
    viewer: Viewer<'_>,
    body: &Map<String, Value>,
    peer_pid: Option<u32>,
) -> Result<Value, LiveFailure> {
    let request: PrepareRequest =
        serde_json::from_value(Value::Object(body.clone())).map_err(|_| bad_body())?;
    let current = || stream_current(shared, client, &request.runtime, peer_pid);
    if !current() {
        return Err(not_playing());
    }
    if request.context.capture == LiveCapture::None {
        return Err(bad_body());
    }
    let _slot = stream_slot(shared)?;
    // Supersede any abandoned ticket even when this request fails preflight.
    lock(&shared.local_live).stream.pending = None;
    let plan = shared
        .library
        .prepare_live(
            &request.runtime.game,
            viewer,
            &shared.options.profile.join("clients"),
            &request.context,
            request.values,
        )
        .await;
    if !current() {
        return Err(not_playing());
    }
    let plan = plan?;
    let mut live = lock(&shared.local_live);
    live.stream.sequence += 1;
    live.stream.pending = Some(StreamPlan {
        session: request.runtime.session_id,
        generation: request.generation,
        plan: plan.clone(),
    });
    Ok(json!({"ok": true, "ticket": live.stream.sequence, "plan": plan}))
}

async fn save_stream(
    shared: &Arc<Shared>,
    client: &TrustedClient,
    viewer: Viewer<'_>,
    body: &Map<String, Value>,
    peer_pid: Option<u32>,
) -> Result<Value, LiveFailure> {
    let request: SaveRequest =
        serde_json::from_value(Value::Object(body.clone())).map_err(|_| bad_body())?;
    let current = || stream_current(shared, client, &request.runtime, peer_pid);
    if !current() {
        return Err(not_playing());
    }
    let _slot = stream_slot(shared)?;
    let plan = {
        let mut live = lock(&shared.local_live);
        if live.stream.sequence != request.ticket
            || !live.stream.pending.as_ref().is_some_and(|pending| {
                pending.session == request.runtime.session_id
                    && pending.generation == request.generation
            })
        {
            return Err(not_playing());
        }
        live.stream
            .pending
            .take()
            .expect("matching prepared ticket")
            .plan
    };
    save(
        shared,
        &request.runtime.game,
        viewer,
        &plan,
        &request.result,
        current,
    )
    .await
    .map_err(|error| {
        let failure = if error.is::<SessionEnded>() {
            not_playing()
        } else {
            mygs_library::log::line("live-settings", &format!("persistence failed: {error:#}"));
            storage()
        };
        failure.with_result(request.result)
    })?;
    Ok(json!({"ok": true}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn live_transaction_persists_only_host_owned_standard_values() {
        use crate::host_daemon::store_ops::tests::{page_host_for, with_workers};
        use mygs_library::settings_registry::Scope;
        use mygs_page::standard::Applied;
        use std::fs;

        let fixture = with_workers(Default::default(), false, false);
        let shared = page_host_for(&fixture).await;
        let client: TrustedClient = serde_json::from_value(json!({
            "id": "0f0e0d0c-0b0a-4908-8706-050403020100", "name": "Fixture receiver"
        }))
        .unwrap();
        let viewer = Viewer {
            client: &client.id,
            paired: true,
        };

        // The test process holds the fixture lifetime lock. No game or worker is started.
        let pid = std::process::id();
        let mut runtime = RuntimeRequest {
            session_id: "a".repeat(64),
            game: "b".repeat(64),
            client_id: client.id.clone(),
            runtime_directory: shared.options.runtime.clone(),
            state: "starting".into(),
            owner_pid: pid,
            owner_start: crate::launch_resolver::process_start(pid).unwrap(),
            reservation_token: "c".repeat(64),
            end: None,
            end_message: None,
            takeover: false,
        };
        let _lifetime = {
            let mut admission = lock(&shared.admission);
            admission
                .handle_scanned(&runtime, Some(&runtime.runtime_directory), false)
                .unwrap();
            runtime.state = "claim".into();
            admission.handle_scanned(&runtime, None, false).unwrap();
            let lifetime = fs::File::options()
                .write(true)
                .open(admission.lifetime_lock())
                .unwrap();
            lifetime.try_lock().unwrap();
            runtime.state = "acquired".into();
            admission.handle_scanned(&runtime, None, false).unwrap();
            lifetime
        };

        let mode = OutputMode {
            width: 1920,
            height: 1080,
            fps: 60,
        };
        let result = LiveResult {
            applied: Applied {
                fps: Some(120),
                resolution: Some("1280x720".into()),
                ..Default::default()
            },
            values: Map::new(),
            refused: Default::default(),
        };
        let plan = PreparedLive::new(
            LiveContext {
                capture: LiveCapture::None,
                current: mode,
                display: None,
                producer_version: Some(2),
            },
            json!({"display.fps": 120, "display.resolution": "1280x720"})
                .as_object()
                .unwrap()
                .clone(),
            [
                (
                    "display.fps".into(),
                    Destination::Standard {
                        scope: Some(Scope::GameOnDevice),
                    },
                ),
                (
                    "display.resolution".into(),
                    Destination::Standard { scope: None },
                ),
            ]
            .into(),
            viewer.paired,
        )
        .unwrap();
        let save_request = |ticket| {
            let mut live = lock(&shared.local_live);
            live.stream.sequence = ticket;
            live.stream.pending = Some(StreamPlan {
                session: runtime.session_id.clone(),
                generation: 1,
                plan: plan.clone(),
            });
            json!({"runtime": runtime, "generation": 1, "ticket": ticket, "result": result})
        };

        let config = shared.stores.root();
        let settings_path = config.join("compatibility-games.json");
        fs::create_dir(&settings_path).unwrap();
        let refused = save_request(1);
        let error = save_stream(
            &shared,
            &client,
            viewer,
            refused.as_object().unwrap(),
            Some(pid),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, codes::STORAGE);
        assert_eq!(error.partial.as_deref(), Some(&result));
        assert_eq!(shared.settings_events.revision(), 0);
        fs::remove_dir(&settings_path).unwrap();

        let accepted = save_request(2);
        save_stream(
            &shared,
            &client,
            viewer,
            accepted.as_object().unwrap(),
            Some(pid),
        )
        .await
        .unwrap();
        let stored = mygs_runners::all_game_settings(config).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(json!(stored[&runtime.game].play), json!({"fps": 120}));
        assert_eq!(
            shared.settings_events.since(0)["changes"],
            json!([{
                "key": "display.fps", "scope": "game_on_device", "gameId": runtime.game,
                "value": 120, "revision": 1
            }])
        );
    }

    #[test]
    fn live_binding_cancellation_and_session_end_unlink_only_their_generation() {
        let parent = tempfile::tempdir().unwrap();
        let game = "fixture";
        let mut local = LocalLive::default();

        let cancelled = local.bind(parent.path(), game, 1).unwrap();
        local.reconcile(1, false, None);
        assert!(!cancelled.exists());

        let ended = local.bind(parent.path(), game, 2).unwrap();
        local.started(game, 2, "session-2");
        local.reconcile(2, true, Some("session-2"));
        assert!(ended.exists());
        assert!(local.channel(game, 2).is_some());
        local.ended(2, "another-session");
        assert!(ended.exists());
        local.ended(2, "session-2");
        assert!(!ended.exists());

        let reaped = local.bind(parent.path(), game, 3).unwrap();
        local.started(game, 3, "session-3");
        local.reconcile(3, true, None);
        assert!(!reaped.exists());

        let superseded = local.bind(parent.path(), game, 3).unwrap();
        let current = local.bind(parent.path(), game, 4).unwrap();
        assert!(!superseded.exists());
        local.clear(3);
        local.ended(3, "session-3");
        local.reconcile(3, false, None);
        assert!(current.exists());
        assert!(local.channel(game, 3).is_none());
        assert!(local.channel("another-game", 4).is_none());
        assert!(local.channel(game, 4).is_some());
        local.clear(4);
        assert!(!current.exists());
    }
}
