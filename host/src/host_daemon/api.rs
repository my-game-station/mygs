//! `api.sock` routes (legacy-host-contract 1.2): request
//! `{method,path,body?,if_none_match?,client?{id,name,access?}}`, errors `{"error":"<code>"}`.
use super::wire::{self, Incoming, WireReply};
use super::{Shared, lock};
use crate::feature::TrustedClient;
use crate::host_library::{GameRequest, library_route, touch_client};
use crate::launch_resolver::{PREPARE_SHARED_APPS, RuntimeRequest, launch_refusal};
use crate::resolver::{InProcessResolver, LaunchRequest, LaunchResolver, ResolveError};
use crate::{CaptureMethod, StreamTarget};
use serde_json::{Map, Value};
use std::sync::{Arc, atomic::Ordering};
use tokio::io::AsyncReadExt;

/// Request bodies above this are refused (`413 body-too-large`).
pub const MAX_BODY: usize = 16 * 1024;

pub(super) async fn serve(shared: Arc<Shared>, mut stream: tokio::net::UnixStream) {
    let peer_pid = stream
        .peer_cred()
        .ok()
        .and_then(|cred| u32::try_from(cred.pid()?).ok());
    let reply = match wire::read_request(&mut stream).await {
        Ok(Incoming::Json(request)) if request["path"] == PREPARE_SHARED_APPS => {
            // This private caller keeps its socket open while waiting. Closing it cancels
            // preparation and the daemon-owned transfer handles the cancellation handshake.
            let mut extra = [0];
            tokio::select! {
                reply = handle(&shared, &request, peer_pid) => reply,
                _ = stream.read(&mut extra) => return,
            }
        }
        Ok(Incoming::Json(request)) => handle(&shared, &request, peer_pid).await,
        Ok(Incoming::Invalid) => WireReply::error(400, "invalid-json"),
        Err(_) => return,
    };
    let _ = wire::write_reply(&mut stream, &reply).await;
}

pub(super) async fn handle(
    shared: &Arc<Shared>,
    request: &Value,
    peer_pid: Option<u32>,
) -> WireReply {
    let method = request["method"].as_str().unwrap_or("");
    let path = request["path"].as_str().unwrap_or("");
    let if_none_match = request["if_none_match"].as_str();
    let client = match request.get("client").filter(|c| !c.is_null()) {
        None => Ok(None),
        // Only the id decides, as in the daemon; a missing name is empty.
        Some(c) => match c["id"].as_str() {
            Some(id) if crate::feature::is_uuid_any_case(id) => Ok(Some(TrustedClient {
                paired_at: None,
                last_seen: None,
                console: false,
                kind: None,
                method: None,
                approved_by: None,
                id: id.into(),
                name: c["name"].as_str().unwrap_or("").into(),
                // The worker sends the device's record; an unreadable one is the default,
                // which has no desktop use.
            })),
            _ => Err(WireReply::error(400, "bad-client")),
        },
    };
    let body = request.get("body").filter(|b| !b.is_null());
    let too_large = |b: &Value| b.to_string().len() > MAX_BODY;
    if path.starts_with("/mygs/internal/") {
        // The daemon's order: method, client, body shape, body size, then the route.
        if method != "POST" {
            return WireReply::error(405, "method-not-allowed");
        }
        let client = match client {
            Ok(Some(client)) => client,
            _ => return WireReply::error(400, "bad-client"),
        };
        let Some(body) = body.and_then(Value::as_object) else {
            return WireReply::error(400, "bad-body");
        };
        if too_large(&Value::Object(body.clone())) {
            return WireReply::error(413, "body-too-large");
        }
        return match path {
            "/mygs/internal/resolve-launch" => resolve(shared, client, body, false, None).await,
            "/mygs/internal/live-prepare" => {
                super::live_settings::internal(shared, client, body, peer_pid, true).await
            }
            "/mygs/internal/live-save" => {
                super::live_settings::internal(shared, client, body, peer_pid, false).await
            }
            "/mygs/internal/resolve-local-launch" => {
                resolve(shared, client, body, true, peer_pid).await
            }
            PREPARE_SHARED_APPS => prepare_shared_apps(shared, client, body, peer_pid).await,
            "/mygs/internal/session-runtime" => {
                session_runtime(shared, client, body, peer_pid).await
            }
            "/mygs/internal/session-hand-over" => session_hand_over(shared, client, body),
            crate::group::REMOVED_ROUTE => match body.get("group").and_then(Value::as_str) {
                Some(group) => {
                    use super::notifications::{Kind, Severity};
                    shared.notifications.post(
                        "group-removed",
                        Kind::Event,
                        Severity::Warning,
                        &format!("Removed from the {group} group"),
                        "",
                        None,
                    );
                    WireReply::json(200, &serde_json::json!({}))
                }
                None => WireReply::error(400, "bad-body"),
            },
            // `{"reset":true}`, or one member's `{"host","record"}` (null drops it).
            crate::group::NOW_PLAYING_ROUTE => {
                use mss_transport::group::now_playing::NowPlaying;
                let host = body.get("host").and_then(Value::as_str);
                let record = body
                    .get("record")
                    .cloned()
                    .map(serde_json::from_value::<Option<NowPlaying>>);
                match (body.get("reset"), host, record) {
                    (Some(Value::Bool(true)), None, None) => {
                        shared.now_playing.reset_members();
                        WireReply::json(200, &serde_json::json!({}))
                    }
                    (None, Some(host), Some(Ok(record))) => {
                        shared.now_playing.set_member(host, record);
                        WireReply::json(200, &serde_json::json!({}))
                    }
                    _ => WireReply::error(400, "bad-body"),
                }
            }
            crate::join::INCOMING_ROUTE => {
                if super::group_control::post_incoming(shared, body) {
                    WireReply::json(200, &serde_json::json!({}))
                } else {
                    WireReply::error(400, "bad-body")
                }
            }
            crate::local_remote::ROUTE => super::local_remote::internal(shared, client, body),
            crate::launch_resolver::STORE_UPDATE => {
                match (body.len(), body.get("game"), body.get("job")) {
                    (1, Some(Value::String(game)), None) => WireReply::json(
                        200,
                        &serde_json::json!({"job": super::stream_update::start(shared, game).await}),
                    ),
                    (1, None, Some(Value::String(job))) => {
                        WireReply::json(200, &super::stream_update::job(shared, job))
                    }
                    _ => WireReply::error(400, "bad-body"),
                }
            }
            crate::launch_resolver::CLIENT_UPDATE => {
                match body.get("game").and_then(Value::as_str) {
                    Some(game) if body.len() == 1 => {
                        match super::update_play::client_progress(shared, game).await {
                            Ok(progress) => {
                                WireReply::json(200, &serde_json::json!({"progress": progress}))
                            }
                            Err(error) => {
                                // The launch takes this as no news, not as the update's end.
                                mygs_library::log::line(
                                    "launch",
                                    &format!("client update read failed: {error:#}"),
                                );
                                WireReply::error(503, "client-update-unknown")
                            }
                        }
                    }
                    _ => WireReply::error(400, "bad-body"),
                }
            }
            _ => WireReply::error(404, "not-found"),
        };
    }
    if path.starts_with(mss_transport::feature::CLIENT_UPDATE_PREFIX) {
        let client = match client {
            Ok(Some(client)) => client,
            Err(reply) => return reply,
            Ok(None) => return WireReply::error(403, "not-paired"),
        };
        let native = shared.paths.native.clone();
        let directory =
            mygs_library::layout::data(&shared.options.library.data_home).join("client-updates");
        let (method, path) = (method.to_owned(), path.to_owned());
        return super::blocking(move || {
            if !super::client_updates::paired(&native, &client.id) {
                return WireReply::error(403, "not-paired");
            }
            super::client_updates::serve(&directory, &method, &path)
        })
        .await;
    }
    if path == super::now_playing::PATH {
        return match client {
            Ok(client) => {
                super::now_playing::route(
                    shared,
                    method,
                    client.as_ref(),
                    if_none_match,
                    super::now_playing::HOLD,
                )
                .await
            }
            Err(reply) => reply,
        };
    }
    if path == super::controller_roster::PATH {
        return match client {
            Ok(client) => super::controller_roster::route(shared, method, client.as_ref()).await,
            Err(reply) => reply,
        };
    }
    if let Some(id) = super::pad_test::pad_of(path) {
        if body.is_some_and(too_large) {
            return WireReply::error(413, "body-too-large");
        }
        return match client {
            Ok(client) => super::pad_test::route(shared, method, id, client.as_ref(), body).await,
            Err(reply) => reply,
        };
    }
    if path == super::log_report::PATH {
        return match client {
            Ok(client) => super::log_report::route(shared, method, client.as_ref()).await,
            Err(reply) => reply,
        };
    }
    if path == super::usb_forward::PATH {
        if body.is_some_and(too_large) {
            return WireReply::error(413, "body-too-large");
        }
        return match client {
            Ok(client) => super::usb_forward::route(shared, method, client.as_ref(), body).await,
            Err(reply) => reply,
        };
    }
    if let Some(id) = super::device_notifications::try_id(path) {
        return match client {
            Ok(client) => {
                super::device_notifications::try_route(shared, method, id, client.as_ref()).await
            }
            Err(reply) => reply,
        };
    }
    let dismiss = super::device_notifications::dismiss_id(path);
    if path == super::device_notifications::PATH || dismiss.is_some() {
        return match client {
            Ok(client) => {
                super::device_notifications::route(shared, method, dismiss, client.as_ref()).await
            }
            Err(reply) => reply,
        };
    }
    if path == super::controllers::PATH {
        return match client {
            Ok(client) => super::controllers::route(shared, method, client.as_ref()).await,
            Err(reply) => reply,
        };
    }
    let client = match client {
        Ok(client) => client,
        Err(reply) => return reply,
    };
    let clients = shared.options.profile.join("clients");
    if let Some(c) = &client
        && (library_route(path) || super::remote_jobs::route(path))
    {
        // A valid client is recorded on these requests (`last_seen`), at most once a minute.
        let (clients, id, name) = (clients.clone(), c.id.clone(), c.name.clone());
        super::blocking(move || touch_client(&clients, &id, &name)).await;
    }
    if super::device_game_values::route(path) {
        if body.is_some_and(too_large) {
            return WireReply::error(413, "body-too-large");
        }
        return super::device_game_values::handle(shared, method, path, client.as_ref(), body)
            .await;
    }
    if let Some(reply) =
        super::settings_pages::api(shared, method, path, client.as_ref(), body).await
    {
        return reply;
    }
    if let Some(reply) = super::ask_control::api(shared, method, path, client.as_ref(), body).await
    {
        return reply;
    }
    if let Some(reply) =
        super::layout_control::api(shared, method, path, client.as_ref(), body).await
    {
        return reply;
    }
    if let Some(game) = super::readiness::opened(path) {
        return super::readiness::opened_route(shared, method, game, client.as_ref()).await;
    }
    if super::game_values::route(path) {
        if body.is_some_and(too_large) {
            return WireReply::error(413, "body-too-large");
        }
        return super::game_values::handle(shared, method, path, client.as_ref(), body).await;
    }
    // Job starts live under /mygs/v1/games but use the registry, before library routing.
    if super::remote_jobs::route(path) {
        return super::remote_jobs::handle(shared, method, path, client.as_ref(), body).await;
    }
    let mut run = {
        let shared = shared.clone();
        super::blocking(move || shared.run_state()).await
    };
    if path == "/mygs/v1/library" {
        // This host's own app sits at the desktop already.
        let local = lock(&shared.local_owner).clone();
        if client
            .as_ref()
            .is_some_and(|client| local.as_deref() != Some(client.id.as_str()))
        {
            run.desktop = shared.desktop_enabled().await;
        }
    }
    if let Some(reply) = shared
        .library
        .feature(method, path, if_none_match, client.as_ref(), &run)
        .await
    {
        return reply.into();
    }
    if let Some(reply) = shared.library.mygs_route(method, path, if_none_match).await {
        return reply.into();
    }
    let request = GameRequest {
        method,
        path,
        body,
        if_none_match,
        client: client.as_ref(),
        run: &run,
        clients: &clients,
    };
    if let Some(reply) = shared.library.seen_route(&request).await {
        return reply.into();
    }
    if let Some(reply) = shared.library.marks_route(&request).await {
        return reply.into();
    }
    if let Some(reply) = shared.library.play_route(&request).await {
        return reply.into();
    }
    if let Some(reply) = shared
        .library
        .page_route_with_host(request, Some(shared))
        .await
    {
        return reply.into();
    }
    if path == "/mygs/v1/host/metrics" {
        if method != "GET" {
            return WireReply::error(405, "method-not-allowed");
        }
        return WireReply::json(200, &super::metrics::handle(shared).await);
    }
    WireReply::error(404, "not-found")
}

/// `resolve-launch` / `resolve-local-launch`. The body has exactly `game`, optionally
/// `stream_target`, `capture` (read and ignored), `launch_action` (a launch
/// variant of the game's emulator) and `runtime_runner_id`; anything else is `bad-body`.
async fn resolve(
    shared: &Arc<Shared>,
    client: TrustedClient,
    body: &Map<String, Value>,
    local: bool,
    peer_pid: Option<u32>,
) -> WireReply {
    let timeline = mygs_library::log::LaunchTimeline::new(
        body.get("game")
            .and_then(Value::as_str)
            .unwrap_or("invalid"),
    );
    timeline.stage(
        "request",
        if local { "route=local" } else { "route=stream" },
    );
    let mut attempt = crate::launch_log::Attempt::new(timeline.clone());
    let reply = timeline
        .scope(resolve_inner(shared, client, body, local, peer_pid))
        .await;
    if reply.status == 200 {
        attempt.handoff();
    } else {
        let reason = serde_json::from_slice::<Value>(&reply.body).unwrap_or_default();
        attempt.finish(&format!(
            "result=refused kind={} reason={}",
            reason["error"].as_str().unwrap_or("unknown"),
            reason["message"].as_str().unwrap_or("")
        ));
    }
    reply
}

async fn resolve_inner(
    shared: &Arc<Shared>,
    client: TrustedClient,
    body: &Map<String, Value>,
    local: bool,
    peer_pid: Option<u32>,
) -> WireReply {
    if shared
        .stop_after_game
        .load(std::sync::atomic::Ordering::SeqCst)
        || shared
            .shutting_down
            .load(std::sync::atomic::Ordering::SeqCst)
    {
        return WireReply::error(409, "host-stopping");
    }
    let owner = lock(&shared.local_owner).clone();
    let is_owner = owner.as_deref() == Some(client.id.as_str());
    if local != is_owner {
        return WireReply::error(403, "invalid-local-owner");
    }
    let bad_body = || WireReply::error(400, "bad-body");
    if !body.contains_key("game")
        || body.keys().any(|k| {
            !matches!(
                k.as_str(),
                "game" | "stream_target" | "capture" | "launch_action" | "runtime_runner_id"
            )
        })
    {
        return bad_body();
    }
    let runtime_runner_id = match body.get("runtime_runner_id") {
        None => None,
        Some(_) if !local => return WireReply::error(403, "owner-local-runtime-required"),
        Some(Value::String(id)) if mygs_runners::valid_attempt_runner_id(id) => Some(id.clone()),
        Some(_) => return bad_body(),
    };
    // The host checks the id against the game's `launch` actions; here only its shape.
    let launch_action = match body.get("launch_action") {
        None => None,
        Some(Value::String(id)) if crate::launch_resolver::valid_launch_action(id) => {
            Some(id.clone())
        }
        Some(_) => return bad_body(),
    };
    if !local
        && launch_action
            .as_deref()
            .is_some_and(crate::launch_resolver::owner_route_action)
    {
        return WireReply::error(403, mygs_store_contract::codes::OWNER_ONLY);
    }
    let target = match body.get("stream_target") {
        None => None,
        Some(t) => match serde_json::from_value::<StreamTarget>(t.clone()) {
            Ok(t) if t.validate_launch(local).is_ok() => Some(t),
            _ => return bad_body(),
        },
    };
    // As the daemon: a new attempt forgets the last resolution first (even one whose `game`
    // is not a string), so a failed one cannot satisfy a later `starting` check.
    lock(&shared.resolved).remove(&client.id);
    // A game that is not a string resolves to nothing, as with the daemon.
    let Some(game) = body["game"]
        .as_str()
        .filter(|game| crate::launch_resolver::valid_game_id(game))
        .map(str::to_owned)
    else {
        return WireReply::error(404, "invalid-launch");
    };
    if game == crate::host_library::desktop::GAME_ID {
        return desktop_start(shared, local).await;
    }
    let local_generation = if local {
        // The launcher can connect as soon as it spawns. Wait for the daemon to record its PID
        // and generation before identifying it. Resolution itself runs without this lock.
        let _starting = shared.local_start.lock().await;
        shared.local.generation_for(&game, peer_pid)
    } else {
        None
    };
    if !local
        && let Some(action) = launch_action.as_deref()
        && let Err(refused) = shared
            .check_launch_action(
                &game,
                action,
                crate::host_library::Viewer {
                    client: &client.id,
                    paired: true,
                },
            )
            .await
    {
        return WireReply::error(refused.status, refused.code);
    }
    if shared.stores.registry().blocks_launch(&game) {
        return job_blocks_launch();
    }
    let resolver = InProcessResolver {
        library: shared.library.clone(),
        clients: shared.options.profile.join("clients"),
        local_owner: owner,
    };
    let request = LaunchRequest {
        client: &client,
        game_id: &game,
        target,
        local,
        capture: CaptureMethod::Streamscope,
        launch_action: launch_action.as_deref(),
        runtime_runner_id: runtime_runner_id.as_deref(),
    };
    // A Game lease left by a dead process would refuse "in use"; recover it first.
    super::operations::recover_dead_game_leases(shared).await;
    match resolver.resolve(request).await {
        Ok(mut resolved) => {
            // Launch runs through the host's own Steam/Epic code.
            if resolved.session.kind.is_store(crate::resolver::STEAM_STORE)
                && crate::operations::coordinator::ensure(&shared.options.library.steam_root())
                    .await
                    .is_err()
            {
                return WireReply::error(503, "steam-session-unavailable");
            }
            let Ok(mut reply) = serde_json::to_value(&resolved.game) else {
                return WireReply::error(500, "internal");
            };
            let local_display = if local && resolved.session.live {
                Some(super::live_settings::launch_display(&shared.options.profile, target).await)
            } else {
                None
            };
            let _starting = if local && (resolved.session.live || local_generation.is_some()) {
                let starting = shared.local_start.lock().await;
                let Some(generation) = local_generation else {
                    return WireReply::error(403, "invalid-local-owner");
                };
                if shared.local.generation_for(&game, peer_pid) != Some(generation)
                    || lock(&shared.local_owner).as_deref() != Some(client.id.as_str())
                {
                    return WireReply::error(403, "invalid-local-owner");
                }
                if let Some(display) = local_display {
                    let mut live = lock(&shared.local_live);
                    if shared
                        .shutting_down
                        .load(std::sync::atomic::Ordering::SeqCst)
                    {
                        return WireReply::error(409, "host-stopping");
                    }
                    match live.bind(&shared.options.runtime, &game, generation) {
                        Ok(path) => {
                            live.launch_mode(display, &resolved.session.standard_output);
                            resolved.session.local_session_socket = Some(path);
                        }
                        Err(e) => {
                            mygs_library::log::line(
                                "host",
                                &format!("local session socket bind failed: {e:#}"),
                            );
                            return WireReply::error(500, "internal");
                        }
                    }
                }
                shared
                    .local
                    .set_controller_profile(generation, resolved.session.extension_profile());
                Some(starting)
            } else {
                None
            };
            {
                let mut last = lock(&shared.resolved);
                match &resolved.game.cwd {
                    Some(cwd) => last.insert(client.id.clone(), (game.clone(), cwd.clone())),
                    None => last.remove(&client.id),
                };
            }
            // A local game in Streamscope wears its own name and icon, with or without a
            // display target named. Local IPC only.
            if local
                && resolved.session.kind != crate::resolver::SessionKind::Extension
                && let Some(identity) = crate::game_identity::prepare(
                    &shared.library,
                    &shared.options.library.data_home,
                    &game,
                )
                .await
                && let Ok(value) = serde_json::to_value(identity)
            {
                resolved
                    .session
                    .applied
                    .insert(crate::game_identity::CONTEXT.into(), value);
            }
            if let Some(timeline) = mygs_library::log::current_launch() {
                // Local IPC only. Workers consume this before applying session settings.
                resolved
                    .session
                    .applied
                    .insert(crate::launch_log::CONTEXT.into(), timeline.context());
            }
            // Both launch workers need the source plan for Steam/Cloud ownership.
            if resolved.session.kind != crate::resolver::SessionKind::Daemon {
                reply["session"] = resolved.session.to_wire();
            }
            drop(_starting);
            let facts = super::stream_hooks::Facts {
                game: game.clone(),
                device: (!local).then(|| client.name.clone()),
            };
            super::stream_hooks::before_launch(shared, facts).await;
            WireReply::json(200, &reply)
        }
        Err(e) => {
            mygs_library::log::line(
                "host",
                &format!("myhost host: launch of {game} refused: {e:#}"),
            );
            mygs_library::log::stage("resolve", &crate::launch_log::failure_details(&e));
            let reply = launch_failure(&e);
            let origin = (!local).then(|| client.id.clone());
            super::runtime_ask::after_refusal(shared, &game, origin, &e).await;
            if let Some(typed) = e.downcast_ref::<mygs_store_contract::StoreError>() {
                let (shared, code) = (shared.clone(), typed.code.clone());
                // Not awaited: the start's answer does not wait for planning a job.
                tokio::spawn(async move {
                    super::extension_setup::after_refusal(&shared, &game, &code).await;
                });
            }
            reply
        }
    }
}

/// A start of the Desktop entry: the switch and one game per host, both
/// checked here. The session itself is not built yet.
async fn desktop_start(shared: &Arc<Shared>, local: bool) -> WireReply {
    use crate::host_library::desktop;
    let enabled = shared.desktop_enabled().await;
    let busy = {
        let shared = shared.clone();
        super::blocking(move || {
            let run = shared.run_state();
            run.game.is_some() || run.pc_busy || lock(&shared.admission).busy()
        })
        .await
    };
    let refusal = desktop::admit(enabled, local, busy)
        .err()
        .unwrap_or(desktop::Refusal::Unavailable);
    mygs_library::log::line(
        "host",
        &format!("desktop start refused: {}", refusal.code()),
    );
    WireReply::error(refusal.status(), refusal.code())
}

fn job_blocks_launch() -> WireReply {
    let error = launch_refusal(mygs_store_contract::codes::JOB_BLOCKS_LAUNCH)
        .expect("known launch refusal");
    launch_failure(&error.into())
}

fn launch_failure(error: &anyhow::Error) -> WireReply {
    let code = if error.is::<mygs_extension::protocol::GeneratedChanged>() {
        Some(mygs_store_contract::codes::GENERATED_CHANGED)
    } else {
        error
            .downcast_ref::<mygs_store_contract::StoreError>()
            .filter(|error| mygs_store_contract::codes::check(error).is_ok())
            .map(|error| error.code.as_str())
    };
    if let Some(error) = code.and_then(crate::launch_resolver::contract_launch_refusal) {
        return WireReply::json(
            409,
            &serde_json::json!({"error":error.code, "message":error.message}),
        );
    }
    if let Some(error) = error.downcast_ref::<mygs_store_epic::EpicLaunchError>() {
        let mut body = serde_json::json!({"error":error.code(), "message":error.message()});
        if let Some(choice) = error.choice() {
            body["choice"] = choice;
        }
        return WireReply::json(409, &body);
    }
    if let Some(error) = error.downcast_ref::<mygs_store_epic::EpicAccountRequired>() {
        return WireReply::json(
            409,
            &serde_json::json!({"error":error.code(), "message":error.to_string()}),
        );
    }
    if let Some(requirement) = error.downcast_ref::<mygs_store_steam::policy::LaunchRequirement>() {
        let mut body =
            serde_json::json!({"error":requirement.code(), "message":requirement.to_string()});
        if let Some(choice) = requirement.choice() {
            body["choice"] = choice;
        }
        return WireReply::json(409, &body);
    }
    match error.downcast_ref::<ResolveError>() {
        Some(kind) => WireReply::error(kind.status(), kind.code()),
        None => WireReply::error(404, "invalid-launch"),
    }
}

async fn prepare_shared_apps(
    shared: &Shared,
    client: TrustedClient,
    body: &Map<String, Value>,
    peer_pid: Option<u32>,
) -> WireReply {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Prepare {
        request: RuntimeRequest,
        app: String,
        applied: std::collections::BTreeMap<String, Value>,
        legacy: bool,
    }
    let Ok(Prepare {
        request,
        app,
        applied,
        legacy,
    }) = serde_json::from_value(Value::Object(body.clone()))
    else {
        return WireReply::error(400, "bad-body");
    };
    let local = lock(&shared.local_owner).as_deref() == Some(client.id.as_str());
    let worker = if local {
        shared
            .local
            .generation_for(&request.game, peer_pid)
            .is_some()
    } else {
        peer_pid == Some(request.owner_pid)
    };
    if !worker
        || request.client_id != client.id
        || request.game != mygs_library::sha256_hex(&format!("steam:{app}"))
        || !lock(&shared.admission).matches_preparation(&request, legacy)
    {
        return WireReply::error(403, "runtime-mismatch");
    }
    let mut session = crate::resolver::SessionPlan::steam();
    session.applied = applied;
    let budget = std::time::Duration::from_secs(if legacy { 2 } else { 30 });
    match crate::resolver::prepare_steam_shared_apps(&shared.stores, &app, &mut session, budget)
        .await
    {
        Ok(()) => WireReply::json(200, &serde_json::json!(session.applied)),
        Err(error) => {
            mygs_library::log::line(
                "steam",
                &format!("shared app preparation unavailable: {error:#}"),
            );
            WireReply::error(503, "steam-shared-apps-unavailable")
        }
    }
}

async fn session_runtime(
    shared: &Arc<Shared>,
    client: TrustedClient,
    body: &Map<String, Value>,
    peer_pid: Option<u32>,
) -> WireReply {
    let invalid = || WireReply::error(400, "invalid-runtime");
    let Ok(request) = serde_json::from_value::<RuntimeRequest>(Value::Object(body.clone())) else {
        return invalid();
    };
    if request.client_id != client.id {
        return invalid();
    }
    if request.state != "starting" {
        let shared = shared.clone();
        let closing = request.state == "closed"
            && lock(&shared.local_owner).as_deref() == Some(client.id.as_str());
        // How the game ended, for the play record. A local game MyGS was
        // stopping ends as closed through MyGS, whatever its guard saw.
        let end = request
            .end
            .filter(|_| matches!(request.state.as_str(), "closing" | "closed"))
            .map(|reason| {
                if closing && shared.local.stopping() {
                    crate::game_exit::EndReason::plain(mss_transport::CloseReason::ClosedByMygs)
                } else {
                    crate::game_exit::EndReason {
                        reason,
                        message: request.end_message.clone(),
                    }
                }
            });
        let game = request.game.clone();
        let recorder = shared.clone();
        let acquired = request.state == "acquired";
        let reply = super::blocking(move || {
            let launched = shared.local.generation_for(&request.game, peer_pid);
            let generation = launched.filter(|_| closing);
            let (result, takeover) = {
                let mut admission = lock(&shared.admission);
                let result = admission.handle_scanned(&request, None, false);
                // What admission kept (a local game only), not what the request asked.
                let takeover = acquired && result.is_ok() && admission.takeover();
                (result, takeover)
            };
            if result.is_ok()
                && let Some(launched) = launched
            {
                let closing = matches!(request.state.as_str(), "closing" | "closed");
                shared.local.set_closing(launched, closing);
            }
            if result.is_ok()
                && let Some(generation) = generation
            {
                lock(&shared.local_live).ended(generation, &request.session_id);
            }
            if result.is_ok() && request.state == "spawned" {
                *lock(&shared.spawned) = Some(request.game);
            }
            let accepted = result.is_ok();
            (result, accepted, takeover)
        })
        .await;
        // Only a notice admission accepted labels the open session: the first end is kept.
        if let (Some(end), (_, true, _)) = (end, &reply) {
            recorder
                .library
                .play_ended_by(game, crate::game_exit::id(end.reason), end.message)
                .await;
        }
        let (mut result, _, takeover) = reply;
        // Local takeover: the worker takes the host's pads over now and names the
        // game's device view; without one the game plays native.
        if takeover {
            // A worker that does not answer in time leaves the launch native.
            let view = tokio::time::timeout(TAKEOVER_ANSWER, super::playing::push(&recorder))
                .await
                .ok()
                .flatten()
                .and_then(|worker| worker["device_view"].as_str().map(str::to_owned));
            if let (Some(view), Ok(reply)) = (view, result.as_mut()) {
                reply["device_view"] = Value::from(view);
            }
        }
        return runtime_reply(result);
    }
    if crate::admission::validate(&request).is_err() {
        return invalid();
    }

    let (pid, birth) = (request.owner_pid, request.owner_start.clone());
    let probe = shared.clone();
    let legacy = super::blocking(move || {
        if crate::launch_resolver::process_start(pid).ok().as_deref() != Some(birth.as_str()) {
            return None;
        }
        let prefix = lock(&probe.admission).legacy_prefix();
        Some(crate::admission::legacy_emulator_running(&prefix))
    })
    .await;
    let Some(legacy) = legacy else {
        return invalid();
    };
    let local_generation = if lock(&shared.local_owner).as_deref() == Some(client.id.as_str()) {
        shared.local.generation_for(&request.game, peer_pid)
    } else {
        None
    };
    if request.state == "starting" {
        // A background Cloud retry gives the host up to a launch.
        let launches = lock(&shared.admission).launches();
        launches.yield_to_launch().await;
    }
    let result = {
        // Serialize the reservation with local spawn, extension job publication and begin_change.
        let _starting = shared.local_start.lock().await;
        if shared.stores.registry().blocks_launch(&request.game) {
            return job_blocks_launch();
        }
        let is_local = lock(&shared.local_owner).as_deref() == Some(client.id.as_str());
        let local_game =
            (!is_local && shared.local.process_running()).then(|| shared.local.snapshot().id);
        let other_busy = shared.extension_changing.load(Ordering::SeqCst)
            || shared.stop_after_game.load(Ordering::SeqCst)
            || shared.shutting_down.load(Ordering::SeqCst);
        if let Some(code) = busy_refusal(local_game.as_deref(), other_busy, &request.game) {
            return WireReply::error(409, code);
        }
        let resolved = lock(&shared.resolved)
            .get(&client.id)
            .filter(|(game, _)| *game == request.game)
            .map(|(_, cwd)| cwd.clone());
        let owner = shared.clone();
        let starting = request.clone();
        super::blocking(move || {
            let result =
                lock(&owner.admission).handle_scanned(&starting, resolved.as_deref(), legacy);
            if result.is_ok()
                && let Some(generation) = local_generation
            {
                lock(&owner.local_live).started(&starting.game, generation, &starting.session_id);
            }
            result
        })
        .await
    };
    let value = match result {
        Ok(value) => value,
        Err(error) => return runtime_reply(Err(error)),
    };

    // A pausing worker may need the start gate to finish preparation or stop. The reservation
    // keeps other starts out while the download checkpoint runs.
    let _hold = match shared.stores.hold_for_launch().await {
        Ok(hold) => hold,
        Err(error) => {
            lock(&shared.admission).abort_starting(&request);
            mygs_library::log::line("host", &format!("MyGS launch checkpoint failed: {error:#}"));
            return WireReply::error(409, "host-busy");
        }
    };
    if !lock(&shared.admission).is_starting(&request) {
        return WireReply::error(409, "runtime-mismatch");
    }
    WireReply::json(200, &value)
}

/// Why a paired device's start is refused, if it is: the game already played on this host's
/// own screen answers `game-on-other-screen`, so the device asks before Play here; anything
/// else that holds the host stays `host-busy`.
fn busy_refusal(local_game: Option<&str>, other_busy: bool, game: &str) -> Option<&'static str> {
    use mygs_store_contract::codes;
    match local_game {
        _ if other_busy => Some(codes::HOST_BUSY),
        Some(local) if local == game => Some(codes::GAME_ON_OTHER_SCREEN),
        Some(_) => Some(codes::HOST_BUSY),
        None => None,
    }
}

fn session_hand_over(
    shared: &Arc<Shared>,
    client: TrustedClient,
    body: &Map<String, Value>,
) -> WireReply {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct HandOver {
        client: TrustedClient,
        request: RuntimeRequest,
        to: TrustedClient,
    }

    let Ok(body) = serde_json::from_value::<HandOver>(Value::Object(body.clone())) else {
        return WireReply::error(400, "invalid-runtime");
    };
    if body.client.id != client.id
        || body.request.client_id != client.id
        || body.to.validate().is_err()
    {
        return WireReply::error(400, "invalid-runtime");
    }
    runtime_reply(
        lock(&shared.admission)
            .hand_over(&body.request, &body.to.id)
            .map(|()| serde_json::json!({"ok":true})),
    )
}

/// How long `acquired` waits for the worker's device view socket (local takeover).
const TAKEOVER_ANSWER: std::time::Duration = std::time::Duration::from_secs(3);
fn runtime_reply(result: Result<Value, crate::admission::AdmissionError>) -> WireReply {
    match result {
        Ok(value) => WireReply::json(200, &value),
        Err(error) => WireReply::error(error.code.status(), error.code.as_str()),
    }
}

#[cfg(test)]
mod launch_failure_tests {
    use super::*;
    use mygs_store_steam::policy::LaunchRequirement;
    use serde_json::json;

    #[test]
    fn the_game_on_the_hosts_own_screen_is_no_bare_host_busy() {
        use mygs_store_contract::codes;
        assert_eq!(busy_refusal(None, false, "cup"), None);
        assert_eq!(
            busy_refusal(Some("cup"), false, "cup"),
            Some(codes::GAME_ON_OTHER_SCREEN)
        );
        assert_eq!(
            busy_refusal(Some("cup"), false, "hades"),
            Some(codes::HOST_BUSY)
        );
        for local in [None, Some("cup")] {
            assert_eq!(busy_refusal(local, true, "cup"), Some(codes::HOST_BUSY));
        }
    }

    #[test]
    fn epic_launch_errors_expose_only_canonical_guidance() {
        use mygs_store_epic::EpicLaunchError;
        for cause in EpicLaunchError::ALL {
            let error = anyhow::Error::new(cause).context("access_token=private-token");
            let reply = launch_failure(&error);
            assert_eq!(reply.status, 409);
            let mut expected = json!({"error":cause.code(), "message":cause.message()});
            if let Some(choice) = cause.choice() {
                expected["choice"] = choice;
            }
            assert_eq!(
                serde_json::from_slice::<Value>(&reply.body).unwrap(),
                expected
            );
        }
        let update: Value =
            serde_json::from_slice(&launch_failure(&EpicLaunchError::UpdateOrOffline.into()).body)
                .unwrap();
        assert_eq!(
            update["choice"],
            json!({"choice":"epic_update","actions":["epic-update-and-play","epic-play-offline","cancel"]})
        );
    }

    #[test]
    fn steam_launch_requirements_expose_only_their_safe_guidance() {
        for requirement in LaunchRequirement::ALL {
            let error =
                anyhow::Error::new(requirement).context("private /home/owner/path token=secret");
            let reply = launch_failure(&error);
            assert_eq!(reply.status, 409);
            let body: Value = serde_json::from_slice(&reply.body).unwrap();
            let mut expected =
                json!({"error":requirement.code(),"message":requirement.to_string()});
            if let Some(choice) = requirement.choice() {
                expected["choice"] = choice;
            }
            assert_eq!(body, expected);
            assert!(!String::from_utf8(reply.body).unwrap().contains("secret"));
        }
        let fallback: Value = serde_json::from_slice(
            &launch_failure(&LaunchRequirement::StandaloneFailed.into()).body,
        )
        .unwrap();
        assert_eq!(
            fallback["choice"],
            json!({"choice":"route_fallback","actions":["play-steam","always-steam","cancel"]})
        );
    }

    #[test]
    fn steam_installation_not_ready_returns_a_typed_launch_refusal() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let install = dir.path().join("steamapps/common/fixture");
        std::fs::create_dir_all(&install)?;
        std::fs::write(
            dir.path().join("steamapps/appmanifest_42.acf"),
            r#""AppState" { "appid" "42" "installdir" "fixture" "StateFlags" "4" }"#,
        )?;
        std::fs::write(install.join(".mygs-publish.json"), "{}")?;
        let error =
            mygs_store_steam::validate_installation(dir.path(), "42", &install).unwrap_err();
        let reply = launch_failure(&error.context("checking /private/fixture/install"));
        assert_eq!(reply.status, 409);
        assert_eq!(
            serde_json::from_slice::<Value>(&reply.body)?,
            json!({"error":"installation-not-ready","message":"Finish installing this game on the host first."})
        );
        Ok(())
    }

    #[test]
    fn unknown_launch_errors_do_not_expose_raw_diagnostics() {
        let error = anyhow::anyhow!("private /home/owner/path token=secret");
        let reply = launch_failure(&error);
        assert_eq!(reply.status, 404);
        assert_eq!(
            serde_json::from_slice::<Value>(&reply.body).unwrap(),
            json!({"error":"invalid-launch"})
        );
    }
}
