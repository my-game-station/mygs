//! `control.sock` ops (legacy-host-contract 1.1): request `{"type":...}`, always status 200,
//! failure `{"ok":false,"error":"..."}`, unknown type `unknown-request`.
use super::prefs::Preferences;
use super::supervise::{self, Command, State};
use super::wire::{self, Incoming, WireReply};
use super::{Shared, blocking, lock};
use crate::admission::LocalOwner;
use crate::take_over::TakeOverFrom;
use anyhow::ensure;
use mygs_store_contract::codes;
use serde_json::{Map, Value, json};
use std::ffi::OsString;
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub(super) async fn serve(shared: Arc<Shared>, mut stream: tokio::net::UnixStream) {
    let reply = match wire::read_request(&mut stream).await {
        // A stream of snapshot lines without a header, until the client closes.
        Ok(Incoming::Json(request)) if request["type"] == "play.watch" => {
            return super::now_playing::watch(&shared, &mut stream).await;
        }
        Ok(Incoming::Json(request)) => WireReply::json(200, &handle(&shared, request).await),
        Ok(Incoming::Invalid) => WireReply::error(400, "invalid-json"),
        Err(_) => return,
    };
    let _ = wire::write_reply(&mut stream, &reply).await;
}

pub(super) fn fail(error: impl Into<String>) -> Value {
    json!({"ok": false, "error": error.into()})
}

/// A refusal of the value itself, told apart from a save that failed.
fn bad_value(error: impl Into<String>) -> Value {
    let mut reply = fail(error);
    reply["code"] = json!("value-invalid");
    reply
}

/// One control op.
pub async fn handle(shared: &Arc<Shared>, request: Value) -> Value {
    let Value::Object(request) = request else {
        return fail("unknown-request");
    };
    let kind = request
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    match kind.as_str() {
        "management-operation" => super::operations::handle(shared, &Value::Object(request)).await,
        "status" => status(shared).await,
        "native-status" => shared.hosting.view().native,
        "controllers.join" => match super::controller_join::JoinRequest::from_json(&request) {
            Ok(join) => {
                let (profile, identity) = (shared.paths.native.clone(), shared.identity());
                let (join, bootstrap) = blocking(move || {
                    let bootstrap = super::controller_join::bootstrap(&profile, identity, &join);
                    (join, bootstrap)
                })
                .await;
                shared.controller_join.join(join, bootstrap)
            }
            Err(error) => fail(error.to_string()),
        },
        "controllers.status" => {
            let mut status = shared.controller_join.status().json();
            // One of this host's own controllers plays the game streamed from here: the
            // app lends its navigation, as for a join elsewhere.
            status["host_playing"] = json!(
                shared.hosting.view().native["controller_roster"]["players"]
                    .as_array()
                    .is_some_and(|players| players.iter().any(|p| p["host"] == true))
            );
            status
        }
        "controllers.join_host" => controller_join_host(shared, &request).await,
        "controllers.leave" => shared.controller_join.leave().await,
        "controllers.swap" => controller_swap(shared, &request).await,
        "controllers.leave_host" => controller_leave_host(shared, &request).await,
        "controllers.try" => super::pad_notice::try_kind(shared, &request).await,
        "hosting.devices" => super::devices::handle().await,
        "get-preferences" => read_prefs(shared)
            .await
            .map(|p| p.to_json())
            .unwrap_or_else(fail),
        "set-preferences" => set_preferences(shared, &request).await,
        "reload-library" => {
            if request.get("wait").and_then(Value::as_bool) == Some(true) {
                // Account and install changes need the new snapshot before the
                // desktop refreshes. Other callers retain the debounced request.
                shared.library.reload_because("reload-library").await;
                publish_catalog(shared).await;
            } else {
                shared.reload.notify_one();
            }
            json!({"ok": true})
        }
        "start-local-game" => start_local_game(shared, &request).await,
        "launch.check" | "launch.check.discard" => {
            use crate::operations::launch_checks;
            let Some(game) = request
                .get("gameId")
                .and_then(Value::as_str)
                .filter(|game| launch_checks::valid_game(game))
            else {
                return fail("Invalid game");
            };
            if kind == "launch.check.discard" {
                super::readiness::page_left(shared, game).await;
                return json!({"ok": true});
            }
            let mut reply = super::readiness::check_page(shared, game).await;
            reply["ok"] = json!(true);
            reply
        }
        "stop-game" => stop_game(shared).await,
        "session.continue-here" => {
            if shared.hosting.view().closing {
                return fail("Hosting is not ready or game Close is pending.");
            }
            if super::local_remote::held(shared).is_some() {
                return local_return(shared).await;
            }
            worker_control(
                shared,
                &json!({"op":"self-stream"}),
                "Hosting is not ready.",
                "Could not continue the game.",
            )
            .await
        }
        "cancel-local-preparation" => {
            let Some(game) = request.get("game").and_then(Value::as_str) else {
                return fail("Invalid preparation identity");
            };
            if !request.contains_key("generation") {
                // An "Update and play" waiting for its update: the update stays queued.
                return super::update_play::cancel(shared, game);
            }
            let Some(generation) = request.get("generation").and_then(Value::as_u64) else {
                return fail("Invalid preparation identity");
            };
            let _starting = shared.local_start.lock().await;
            let current = shared.local.snapshot();
            if !current.process_running || current.id != game || current.generation != generation {
                return fail("Game preparation is no longer active");
            }
            // Matches this exact owned launcher even if it just crossed from preparing to spawned.
            match shared
                .local
                .stop(shared.options.timing.local_stop_deadline)
                .await
            {
                Some(Ok(())) => json!({"ok":true}),
                Some(Err(error)) => fail(error),
                None => fail("Game preparation is no longer active"),
            }
        }
        "stop-after-game" => {
            let _starting = shared.local_start.lock().await;
            // The admission lock makes the flag and a remote starting reservation atomic.
            let _admission = lock(&shared.admission);
            if shared.shutting_down.load(Ordering::SeqCst) {
                return fail("Hosting is already stopping.");
            }
            if shared.extension_changing.load(Ordering::SeqCst) {
                return fail("An extension change is in progress.");
            }
            shared.stop_after_game.store(true, Ordering::SeqCst);
            json!({"ok": true, "stop_after_game": true})
        }
        "cancel-stop-after-game" => {
            let _starting = shared.local_start.lock().await;
            if shared.shutting_down.load(Ordering::SeqCst) {
                return fail("Hosting is already stopping.");
            }
            shared.stop_after_game.store(false, Ordering::SeqCst);
            json!({"ok": true, "stop_after_game": false})
        }
        "hosting.enable" => set_hosting(shared, true).await,
        "hosting.disable" => set_hosting(shared, false).await,
        "shutdown" => {
            shared.begin_shutdown();
            json!({"ok": true})
        }
        kind if kind.starts_with("extensions.") => {
            super::extensions::handle(shared, kind, &request).await
        }
        "game.input.set" | "game.build" | "game.update" | "game.saves.check"
        | "game.saves.bring" => super::game_control::handle(shared, &kind, &request).await,
        "session.settings.apply" => super::page_control::handle(shared, &kind, &request).await,
        kind if kind.starts_with("page.") => {
            super::page_control::handle(shared, kind, &request).await
        }
        kind if kind.starts_with("jobs.") => {
            super::job_control::handle(shared, kind, &request).await
        }
        // What changed in the library since the app's cursor (`after`): the snapshot's
        // revision and the games the background pass stored new art for.
        "library.changes" => {
            let feed = shared.library.0.lock().await.changes();
            let mut reply = feed.since(request.get("after").and_then(Value::as_u64));
            reply["ok"] = json!(true);
            reply
        }
        kind if kind.starts_with("ask.") => {
            super::ask_control::handle(shared, kind, &request).await
        }
        "storage.sweep" => super::storage_sweep::handle(shared, &request).await,
        kind if kind.starts_with("notifications.") => {
            super::notification_control::handle(shared, kind, &request).await
        }
        kind if kind.starts_with("play.") => {
            super::play_control::handle(shared, kind, &request).await
        }
        kind if kind.starts_with("progress.") => {
            super::progress_control::handle(shared, kind, &request).await
        }
        "devices.stream.get" | "devices.stream.set" => {
            let Some(id) = request.get("id").and_then(Value::as_str).map(str::to_owned) else {
                return fail("unknown-device");
            };
            let changes = if kind == "devices.stream.set" {
                let Some(values) = request.get("values").and_then(Value::as_object) else {
                    return fail("invalid-device-stream-settings");
                };
                Some(values.clone())
            } else {
                None
            };
            let profile = shared.paths.native.clone();
            match tokio::task::spawn_blocking(move || {
                crate::device_stream::edit(&profile, &id, changes)
            })
            .await
            {
                Ok(reply) => reply,
                Err(_) => fail("device-stream-settings-unavailable"),
            }
        }
        kind if kind.starts_with("group.") || kind == "device.rename" => {
            super::group_control::handle(shared, kind, &request).await
        }
        kind if kind.starts_with("layouts.") => {
            super::layout_control::control(shared, kind, &request).await
        }
        kind if kind.starts_with("settings.page.") => {
            super::settings_pages::handle(shared, kind, &request).await
        }
        kind if kind.starts_with("settings.") => {
            super::settings_control::handle(shared, kind, &request).await
        }
        kind if kind.starts_with("metadata.") => {
            super::metadata_control::handle(shared, kind, &request).await
        }
        kind if kind.starts_with("identity.") => {
            super::identity_control::handle(shared, kind, &request).await
        }
        kind if kind.starts_with("local.") => {
            super::local_management::handle(shared, kind, &request).await
        }
        "locations.copies" | "locations.remove-copy" => {
            super::setup_copies::handle(shared, &kind, &request).await
        }
        kind if kind.starts_with("locations.") => {
            super::storage_control::handle(shared, kind, &request).await
        }
        kind if kind.starts_with("store.") => {
            super::store_ops::handle(shared, kind, &request).await
        }
        "setup.step" => super::setup_control::handle(shared, &request).await,
        "stores.available" => super::store_content::handle(shared, &request).await,
        kind if ["steam.", "downloads.", "runtime.", "compatibility."]
            .iter()
            .any(|prefix| kind.starts_with(prefix)) =>
        {
            super::stores::handle(shared, kind, &request).await
        }
        _ => fail("unknown-request"),
    }
}

/// A game is streamed (running in the worker, or reserved by a remote client).
pub(super) fn streamed_game_running(shared: &Shared) -> bool {
    shared.hosting.view().stream_game_running()
        || lock(&shared.admission)
            .active_game()
            .is_some_and(|(_, local)| !local)
}

/// `hosting.enable` / `hosting.disable`: the owner's persisted on/off switch for the streaming
/// worker. Only the worker (and with it pairing and discovery) stops; the host keeps serving
/// library, local play and `api.sock`.
async fn set_hosting(shared: &Arc<Shared>, enabled: bool) -> Value {
    if shared.shutting_down.load(Ordering::SeqCst) {
        return fail("Hosting is already stopping.");
    }
    // ponytail: a remote launch admitted between this check and the stop is stopped with the
    // worker; closing that window needs an admission-side flag.
    if !enabled && streamed_game_running(shared) {
        return fail("Finish the streamed game before turning hosting off");
    }
    // Same read-modify-write lock as `set-preferences`.
    let _writing = shared.prefs_write.lock().await;
    let current = match read_prefs(shared).await {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    let next = Preferences {
        hosting_enabled: enabled,
        ..current
    };
    let (profile, path) = (shared.options.profile.clone(), shared.prefs_path());
    let saved = blocking(move || {
        supervise::private_dir(&profile)
            .and_then(|()| next.write(&path))
            .map_err(|_| "Cannot save streaming preferences.")
    })
    .await;
    if let Err(e) = saved {
        return fail(e);
    }
    if enabled {
        shared.hosting.enable();
    } else {
        let _ = shared.hosting.disable().await;
    }
    json!({"ok": true, "hosting": enabled})
}

async fn read_prefs(shared: &Shared) -> Result<Preferences, String> {
    let path = shared.prefs_path();
    blocking(move || Preferences::read(&path).map_err(|e| format!("{e:#}"))).await
}

/// The host's LAN IPv4 address: the first interface that is up, not loopback and not a
/// container, bridge or virtual machine network; a tunnel or VPN only when nothing else is
/// (`mygs_discovery::find::lan_address`, tested over interface lists).
pub fn lan_address() -> Option<std::net::Ipv4Addr> {
    mygs_discovery::find::lan_address(&mygs_discovery::find::interfaces())
}

/// Every `ip:port` a paired device may reach this host at, LAN first and VPNs after
/// (`mygs_discovery::find::usable_addresses`), at most six.
pub fn reach_addresses(port: u16) -> Vec<String> {
    let interfaces = mygs_discovery::find::interfaces();
    let lan = mygs_discovery::find::lan_address(&interfaces).map(std::net::IpAddr::V4);
    mygs_discovery::find::usable_addresses(&interfaces, lan)
        .into_iter()
        .take(6)
        .map(|ip| std::net::SocketAddr::new(ip, port).to_string())
        .collect()
}

/// The QUIC port the worker reports (`native.address` is `ip:port`), 0 when unknown.
fn native_port(native: &Value) -> u16 {
    native["address"]
        .as_str()
        .and_then(|a| a.rsplit(':').next())
        .and_then(|p| p.parse().ok())
        .unwrap_or(0)
}

/// The `status` object (contract 1.1 / 2.6), built on the blocking pool.
pub async fn status(shared: &Arc<Shared>) -> Value {
    let shared = shared.clone();
    blocking(move || status_blocking(&shared)).await
}

fn status_blocking(shared: &Shared) -> Value {
    let view = shared.hosting.view();
    let local = shared.local.snapshot();
    let recovery = shared.recovery_required();
    let local_running = shared.local_played();
    let (admission_game, admission_local, admission_client, preparing, preparation_blocked) = {
        let admission = lock(&shared.admission);
        let (game, local) = admission
            .active_game()
            .filter(|(_, local)| !local || !admission.closing())
            .map(|(g, l)| (Some(g.to_owned()), l))
            .unwrap_or((None, false));
        (
            game,
            local,
            admission.active_client().map(str::to_owned),
            admission.preparing(),
            admission.preparation_blocked(),
        )
    };
    let owner_id = admission_client
        .as_deref()
        .or_else(|| view.native["owner_uuid"].as_str());
    let (playing_device, playing_device_id) =
        match super::now_playing::screen(shared, &view.native, owner_id, local_running) {
            Some((name, id)) => (name, id),
            None => ("This host".to_owned(), None),
        };
    let running_game = admission_game
        .as_deref()
        .or_else(|| view.native["running"].as_str());
    // shortcut: an empty title while the library is being reloaded; the next poll has it.
    let game_title =
        if !local.title.is_empty() && local.id.as_str() == running_game.unwrap_or_default() {
            local.title.clone()
        } else {
            running_game
                .and_then(|id| shared.library.0.try_lock().ok()?.metrics_game(id))
                .map(|(_, name)| name)
                .unwrap_or_default()
        };
    let error_state = view.state != State::Blocked
        && (recovery || preparation_blocked || !local.error.is_empty());
    let session = if preparing {
        "Preparing game and Cloud progress…".into()
    } else if local_running && !local.title.is_empty() {
        format!("Local: {}", local.title)
    } else if recovery {
        "Steam ownership recovery required".into()
    } else if admission_game.is_some() && !view.stream_game_running() && !view.closing {
        "Starting game…".into()
    } else {
        view.session.clone()
    };
    let clients: Vec<Value> = view.native["paired_devices"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|d| {
                    let mut client = json!({"uuid": d["id"], "name": d["name"]});
                    // Pairing and last connection times, when the host has recorded them.
                    for key in ["paired_at", "last_seen"] {
                        if d[key].is_u64() {
                            client[key] = d[key].clone();
                        }
                    }
                    client
                })
                .collect()
        })
        .unwrap_or_default();
    let ready = view.state == State::Ready;
    let choice = launch_choice(&local.error);
    // The launch failure's typed code, when the launcher's text carries one.
    let local_failure = (!(preparation_blocked && admission_local))
        .then(|| super::errors::launch_failure(&local.error))
        .flatten()
        .map(|(error, _)| error);
    json!({
        "state": if error_state { "Error" } else { view.state.name() },
        "management_operations_active": crate::operations::active(),
        "preparation_blocked": preparation_blocked,
        "error": if recovery { "Steam ownership recovery required".to_string() } else if preparation_blocked { "Game preparation cleanup needs attention. Review recovery.".to_string() } else if !local.error.is_empty() { local.error.clone() } else { view.error.clone() },
        "ownership_blocked": shared.ownership_blocked(),
        "stop_after_game": shared.stop_after_game.load(Ordering::SeqCst),
        "hosting_enabled": shared.hosting.enabled(),
        "running_game_id": running_game,
        // What the desktop's Now playing card reads: the game's id and title, whoever plays it.
        "game_id": running_game,
        "game_title": game_title,
        "host_name": super::prefs::Preferences::read(&shared.prefs_path()).unwrap_or_default().effective_host_name(),
        "machine_name": super::prefs::Preferences::default().machine_name_or_default(std::path::Path::new("/etc/machine-info")),
        "playing_device": playing_device,
        "playing_device_id": playing_device_id,
        // Who shows the game, by group ids, for the group's now playing.
        "now_playing": super::now_playing::record(shared),
        "address": lan_address().map(|a| a.to_string()).unwrap_or_default(),
        "port": native_port(&view.native),
        "native": view.native,
        "backend": "Native MyGS",
        "steam_service_notice": mygs_store_steam::session_monitor::status(&shared.stores.root().join("steam")).and_then(|status|status.notice),
        "local_game_id": local.id,
        "local_game_title": local.title,
        "local_game_error": if preparation_blocked && admission_local { "Game preparation cleanup needs attention. Review recovery.".to_string() } else { local.error },
        "local_game_generation": local.generation,
        "local_game_preparing": preparing && admission_local,
        "local_game_spawned": local.process_running && lock(&shared.spawned).as_deref() == Some(local.id.as_str()),
        "local_game_stage": local.stage,
        "local_game_stages": local.stages,
        "local_game_note": local.note,
        "local_game_choice": choice,
        "local_game_error_code": local_failure.as_ref().map(|error| error.code.clone()),
        "local_game_error_category": local_failure.as_ref().map(|error| error.category),
        "local_game_offline": local.offline,
        "local_game_update": super::update_play::status(shared),
        "session": session,
        "stream_game_running": !recovery && (view.stream_game_running() || (admission_game.is_some() && !admission_local)),
        "local_game_running": local_running,
        "clients": clients,
        "hid": if ready { view.native.get("input_capabilities").filter(|v| v.is_object()).cloned().unwrap_or(json!({})) } else { json!({}) },
    })
}

/// A launch failure that offers choices on the launch strip carries its typed code; the
/// store that wrote it gives the choice.
fn launch_choice(error: &str) -> Value {
    super::errors::launch_failure(error)
        .and_then(|(_, choice)| choice)
        .unwrap_or(Value::Null)
}

/// A refused local launch: typed, with its launch-time choice, when the launcher's text
/// carries a store's launch code; the text stays the sentence the owner sees.
fn launch_refused(error: String) -> Value {
    match super::errors::launch_failure(&error) {
        Some((typed, choice)) => {
            // `launch_failure` already chose the sentence of a known refusal.
            let message = crate::launch_resolver::launch_refusal(&typed.code)
                .map_or(error, |_| typed.message.clone());
            super::errors::typed_reply(&typed, &message, choice)
        }
        None => fail(error),
    }
}

pub(super) async fn set_preferences(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    // One read-modify-write at a time.
    let _writing = shared.prefs_write.lock().await;
    let current = match read_prefs(shared).await {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    let next = match current.patched(request) {
        Ok(next) => next,
        Err(e) => return bad_value(e),
    };
    if let Some(problem) = next.problem() {
        return bad_value(problem);
    }
    let (profile, path, written) = (
        shared.options.profile.clone(),
        shared.prefs_path(),
        next.clone(),
    );
    let saved = blocking(move || {
        if supervise::private_dir(&profile).is_err() {
            return Err("Cannot create private settings directory.");
        }
        written
            .write(&path)
            .map_err(|_| "Cannot save streaming preferences.")
    })
    .await;
    if let Err(e) = saved {
        return fail(e);
    }
    shared.hosting.quiet.enabled(next.quiet_while_streaming);
    shared
        .hosting
        .keep_awake
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .enabled(next.keep_awake);
    mygs_library::log::set_level(&next.log_level);
    // Host-only settings apply here; the worker needs no reload for them (it takes the log
    // level at its next start).
    let mut worker_settings = next.clone();
    worker_settings.quiet_while_streaming = current.quiet_while_streaming;
    worker_settings.keep_awake = current.keep_awake;
    worker_settings.log_level = current.log_level.clone();
    worker_settings.internet_play = current.internet_play;
    worker_settings.public_address = current.public_address.clone();
    if (current.internet_play, &current.public_address)
        != (next.internet_play, &next.public_address)
    {
        shared.hosting.send(Command::Remap);
    }
    if !current.same(&next) && current.same(&worker_settings) {
        return json!({"ok": true});
    }
    let view = shared.hosting.view();
    let changed = !current.same(&next);
    if changed
        && !shared.shutting_down.load(Ordering::SeqCst)
        && view.state.idle()
        && shared.options.autostart
    {
        shared.hosting.send(Command::Start);
    }
    match view.state {
        // This start may have read the preferences already: start once more with these.
        State::Starting => {
            if changed {
                shared.hosting.send(Command::Restart);
            }
            json!({"ok": true, "deferred": true})
        }
        State::Ready => match reload(shared, &next, false).await {
            Ok(reply) => {
                let restart = reply["restart_required"] == true;
                if restart {
                    shared.hosting.send(Command::Restart);
                }
                json!({"ok": true, "deferred": true, "restart_required": reply["restart_required"]})
            }
            Err(ReloadError::Refused(e)) => fail(e),
            // Saved. A worker busy with a launch applies the reload once it is done.
            Err(ReloadError::NoReply(e)) => {
                mygs_library::log::line(
                    "host",
                    &format!("myhost host: preferences reload got no reply: {e}"),
                );
                if (current.port, &current.bind, current.effective_host_name())
                    != (next.port, &next.bind, next.effective_host_name())
                {
                    shared.hosting.send(Command::RestartIfRequired);
                }
                json!({"ok": true, "deferred": true})
            }
        },
        _ => json!({"ok": true}),
    }
}

/// Why `reload` has no status.
pub(super) enum ReloadError {
    /// The worker answered that it does not take the configuration.
    Refused(String),
    /// No answer in time; the worker may still apply it.
    NoReply(String),
}

/// Management `reload` with the configuration built from `prefs`; the reply is a status.
/// With `skip_same`, nothing is sent when the worker already has this configuration.
pub(super) async fn reload(
    shared: &Shared,
    prefs: &Preferences,
    skip_same: bool,
) -> Result<Value, ReloadError> {
    let mut config = supervise::configuration(
        prefs,
        &shared.paths,
        &super::devices::gpus(&super::devices::Roots::system()),
    );
    // Keep the worker's compositor selection, as the daemon did.
    if let Some(compositor) = shared.hosting.view().native["configured"]
        .get("compositor_binary")
        .filter(|v| v.is_string())
    {
        config["compositor_binary"] = compositor.clone();
    }
    // Keyed by worker start: a restarted worker read its own prefs, so it is always sent.
    let worker = shared.hosting.starts();
    if skip_same && lock(&shared.last_config).as_ref() == Some(&(worker, config.clone())) {
        return Ok(json!({"ok": true, "unchanged": true}));
    }
    let sent = config.clone();
    let reply = supervise::management(
        &shared.paths.management,
        &json!({"op": "reload", "config": config}),
        shared.options.timing.management_timeout,
    )
    .await
    .map_err(|e| ReloadError::NoReply(format!("{e:#}")))?;
    if reply["ok"] == false {
        return Err(ReloadError::Refused(
            reply["error"]
                .as_str()
                .unwrap_or("management request rejected")
                .into(),
        ));
    }
    *lock(&shared.last_config) = Some((worker, sent));
    shared.hosting.update(|v| {
        if v.state == State::Ready || v.state == State::Blocked {
            v.accept(reply.clone());
        }
    });
    Ok(reply)
}

/// After a library reload: re-send the configuration so the worker picks up changes
/// (the daemon's `PublishCatalog`).
pub(super) async fn publish_catalog(shared: &Shared) {
    if shared.hosting.view().state != State::Ready {
        return;
    }
    if let Ok(prefs) = read_prefs(shared).await
        && let Err(ReloadError::Refused(e) | ReloadError::NoReply(e)) =
            reload(shared, &prefs, true).await
    {
        mygs_library::log::line("host", &format!("myhost host: catalog reload failed: {e}"));
    }
}

/// Blocking (flock probes, marker stat).
pub(super) fn host_busy(shared: &Shared) -> bool {
    shared.extension_changing.load(Ordering::SeqCst) || host_busy_without_change(shared)
}

/// `host_busy` without the extension-change flag (the change itself asks this).
pub(super) fn host_busy_without_change(shared: &Shared) -> bool {
    host_stopping(shared) || game_owns_host(shared)
}

fn host_stopping(shared: &Shared) -> bool {
    shared.shutting_down.load(Ordering::SeqCst) || shared.stop_after_game.load(Ordering::SeqCst)
}

/// Includes cleanup and detached ownership, so deferred stop cannot truncate a game.
pub(super) fn game_owns_host(shared: &Shared) -> bool {
    shared.local_running()
        || shared.hosting.view().stream_game_running()
        || lock(&shared.admission).busy()
        || shared.ownership_blocked()
}

/// A local start that keeps its own window when it names no display: only an installer. Every
/// game plays in Streamscope, whoever started it.
fn keeps_own_window(launch_action: Option<&str>) -> bool {
    launch_action == Some("installer")
}

/// How long Play waits for the game before it to clear up. With the downloads' 20 s it stays
/// below the 60 s the app waits for this answer.
const CLOSING_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

pub(super) async fn start_local_game(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    let reply = start_local_game_inner(shared, request).await;
    if let Some(line) = start_refusal_line(request, &reply) {
        mygs_library::log::line("launch", &line);
    }
    reply
}

/// The log line for a refused local start: the game's short id and the reply's code. An
/// untyped reply names its error only when that error is a code word, never a sentence that
/// could carry a path.
fn start_refusal_line(request: &Map<String, Value>, reply: &Value) -> Option<String> {
    if reply["ok"] != false {
        return None;
    }
    let game = request.get("game").and_then(Value::as_str).unwrap_or("");
    let code = match (&reply["error"]["code"], &reply["error"]) {
        (Value::String(code), _) => code.as_str(),
        (_, Value::String(word))
            if !word.is_empty()
                && word
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') =>
        {
            word.as_str()
        }
        _ => "untyped",
    };
    Some(format!(
        "start-local-game refused game={} refusal={code}",
        mygs_library::log::short_id(game)
    ))
}

async fn start_local_game_inner(shared: &Arc<Shared>, request: &Map<String, Value>) -> Value {
    let invalid = || fail("Invalid local launch request.");
    let with_target = request.contains_key("stream_target");
    let with_action = request.contains_key("launch_action");
    let with_runtime = request.contains_key("runtime_runner_id");
    let with_progress = request.contains_key("preparation_progress");
    let take_over = match request.get("take_over") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return invalid(),
    };
    let take_over_from = match request.get("take_over_from") {
        None => None,
        Some(value) if take_over => match serde_json::from_value::<TakeOverFrom>(value.clone()) {
            Ok(from) => Some(from),
            Err(_) => return invalid(),
        },
        Some(_) => return invalid(),
    };
    let preparation_progress = match request.get("preparation_progress") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return invalid(),
    };
    if request.len()
        != 2 + usize::from(with_target)
            + usize::from(with_action)
            + usize::from(with_runtime)
            + usize::from(with_progress)
            + usize::from(request.contains_key("take_over"))
            + usize::from(take_over_from.is_some())
    {
        return invalid();
    }
    let runtime_runner_id = match request.get("runtime_runner_id") {
        None => None,
        Some(Value::String(id)) if mygs_runners::valid_attempt_runner_id(id) => Some(id.clone()),
        Some(_) => return invalid(),
    };
    let launch_action = match request.get("launch_action") {
        None => None,
        Some(Value::String(id)) if crate::launch_resolver::valid_launch_action(id) => {
            Some(id.clone())
        }
        Some(_) => return invalid(),
    };
    let Some(game) = request
        .get("game")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return invalid();
    };
    let target = match request.get("stream_target") {
        None => None,
        Some(v) => match serde_json::from_value::<crate::StreamTarget>(v.clone()) {
            Ok(t) if t.validate_local().is_ok() => Some(t),
            _ => return invalid(),
        },
    };
    // Play (or Restart here) of the game a device plays from this host's own screen: the
    // game comes back to its window as it is, not a second launch.
    if super::local_remote::played_remotely(
        super::local_remote::held(shared).as_ref(),
        &game,
        shared.hosting.view().native["running"].as_str(),
    ) {
        let mut reply = local_return(shared).await;
        if reply["window"] == true {
            reply["game"] = json!(game);
            if preparation_progress {
                reply["phase"] = json!("accepted");
                reply["generation"] = json!(shared.local.snapshot().generation);
            }
        }
        return reply;
    }
    // Play here of the game a device streams from this host: it continues on this host's
    // own player, as Continue here does, not a restart and not host-busy. The bridge starts
    // the player with the grant.
    let view = shared.hosting.view();
    if super::local_remote::continues_stream_here(
        &view.native,
        &game,
        shared.local_running(),
        take_over_from.is_some(),
    ) {
        if view.closing {
            return fail("Hosting is not ready or game Close is pending.");
        }
        let mut reply = worker_control(
            shared,
            &json!({"op":"self-stream"}),
            "Hosting is not ready.",
            "Could not continue the game.",
        )
        .await;
        if reply["ok"] == true {
            reply["continue_here"] = json!(true);
        }
        return reply;
    }
    // The launch decides its own route; a page's early check may now be stale.
    shared.launch_checks.discard(&game);
    shared.library.ensure_loaded().await;
    if shared.library.0.lock().await.is_disabled_game(&game) {
        return fail("extension-disabled");
    }
    // The host decides that a local game plays in Streamscope; an installer keeps its
    // own window.
    let target = match target {
        None if !keeps_own_window(launch_action.as_deref()) => {
            Some(super::settings_control::local_target(shared, &game).await)
        }
        target => target,
    };
    let title = if launch_action.as_deref() == Some("installer") {
        shared.library.0.lock().await.local_installer_title(&game)
    } else {
        shared.library.0.lock().await.local_launch_title(&game)
    };
    let Some(title) = title else {
        return fail("No local launch recipe is available.");
    };
    let owner = lock(&shared.local_owner).clone();
    if let Some(action) = &launch_action
        && action != "installer"
        && let Err(refused) = shared
            .check_launch_action(
                &game,
                action,
                crate::host_library::Viewer {
                    client: owner.as_deref().unwrap_or_default(),
                    paired: false,
                },
            )
            .await
    {
        return super::page_control::refused(refused);
    }
    super::update_play::clear_ended(shared);
    if launch_action.as_deref() == Some(mygs_store_epic::UPDATE_AND_PLAY) {
        return super::update_play::update_and_play(shared, &game, target).await;
    }
    // A store update goes first, unless this start follows that update.
    let mut client_update = None;
    if launch_action.is_none()
        && !super::update_play::restarting(shared, &game)
        && let Some((store, id)) = Box::pin(super::update_play::store_update(shared, &game)).await
    {
        if let Some(reply) = Box::pin(super::update_play::store_update_and_play(
            shared, &game, &store, &id, target,
        ))
        .await
        {
            return reply;
        }
        client_update = Some((store, id));
    }
    // Downloads reach a checkpoint before the game starts and stay held until it runs.
    let _downloads = match shared.stores.hold_for_launch().await {
        Ok(hold) => hold,
        Err(e) => return fail(format!("{e:#}")),
    };
    // The launch uploads this game's pending Cloud progress itself, before play.
    crate::operations::cloud_upload::cancel_for_launch(shared.stores.registry(), &game).await;
    // A game that just ended still clears up and uploads its saves: this start waits for it
    // instead of a refusal. Past the limit the busy check below answers.
    let closed = async {
        while shared.local.closing() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    };
    // Another game's upload retry gives the host up in the same wait, and none starts
    // meanwhile: one after the other they could outlast the app's wait for this answer.
    let launches = lock(&shared.admission).launches();
    let _ = tokio::join!(
        tokio::time::timeout(CLOSING_WAIT, closed),
        launches.yield_to_launch()
    );
    // The busy check and the spawn are one step: a concurrent start waits here, then sees
    // this launch's process and is refused.
    let _starting = shared.local_start.lock().await;
    if shared.stores.registry().blocks_launch(&game) {
        let error =
            crate::launch_resolver::launch_refusal(mygs_store_contract::codes::JOB_BLOCKS_LAUNCH)
                .expect("known launch refusal");
        return super::errors::typed_reply(&error, &error.message, None);
    }
    if let Err(reply) = prepare_local_start(shared, &game, take_over, take_over_from.as_ref()).await
    {
        return reply;
    }
    let steam = shared
        .library
        .0
        .lock()
        .await
        .games()
        .iter()
        // Steam session cleanup when a game stops; launch runs through the host's own Steam/Epic code.
        .any(|entry| entry.id == game && entry.source == crate::resolver::STEAM_SOURCE);
    if steam
        && let Err(error) =
            crate::operations::coordinator::ensure(&shared.options.library.steam_root()).await
    {
        let message = format!("Steam session support is unavailable: {error}");
        return match super::errors::typed(&error) {
            Some(typed) => super::errors::typed_reply(typed, &message, None),
            None => fail(message),
        };
    }
    let profile = shared.options.profile.clone();
    let uuid = match blocking(move || super::local::local_identity(&profile)).await {
        Ok(uuid) => uuid,
        Err(e) => return fail(e),
    };
    let pid = std::process::id();
    *lock(&shared.local_owner) = Some(uuid.clone());
    lock(&shared.admission).set_local_owner(Some(LocalOwner {
        id: uuid.clone(),
        pid,
    }));
    *lock(&shared.spawned) = None;
    let mut args: Vec<OsString> = vec![
        "local-launch".into(),
        shared.options.profile.join("local").into(),
        shared.paths.api_socket.clone().into(),
        shared.paths.lifetime_lock.clone().into(),
        uuid.into(),
        game.clone().into(),
        pid.to_string().into(),
    ];
    if target.is_some() || launch_action.is_some() || runtime_runner_id.is_some() {
        // `null` stands for no target when an action or runtime selection follows.
        args.push(serde_json::to_string(&target).unwrap_or_default().into());
    }
    if launch_action.is_some() || runtime_runner_id.is_some() {
        args.push(launch_action.unwrap_or_default().into());
    }
    if let Some(id) = runtime_runner_id {
        args.push(id.into());
    }
    let blocked: Arc<dyn Fn() -> bool + Send + Sync> = {
        let shared = Arc::downgrade(shared);
        Arc::new(move || {
            shared.upgrade().is_some_and(|s| {
                let local_reserved = lock(&s.admission).active_game().is_some_and(|(_, l)| l);
                s.recovery_required() || (local_reserved && s.ownership_blocked())
            })
        })
    };
    lock(&shared.local_live).clear(shared.local.snapshot().generation);
    let baseline = match shared.local.spawn(
        &shared.paths.backend,
        &shared.options.runtime,
        args,
        &game,
        &title,
        blocked,
    ) {
        Ok(baseline) => baseline,
        Err(e) => return fail(e),
    };
    if let Some((store, id)) = &client_update {
        super::update_play::client_updating(shared, &game, store, id);
    }
    let generation = shared.local.snapshot().generation;
    drop(_starting);
    let spawned = || lock(&shared.spawned).as_deref() == Some(game.as_str());
    let preparing = || {
        let admission = lock(&shared.admission);
        admission.preparing()
            && admission
                .active_game()
                .is_some_and(|(id, local)| local && id == game)
    };
    let result = if preparation_progress {
        shared
            .local
            .wait_started_or_preparing(
                baseline,
                shared.options.timing.local_deadline,
                spawned,
                preparing,
            )
            .await
    } else {
        shared
            .local
            .wait_spawned(baseline, shared.options.timing.local_deadline, spawned)
            .await
            .map(|()| false)
    };
    match result {
        Ok(false) => {
            if preparation_progress {
                json!({"ok": true, "game": game, "phase":"accepted", "generation":generation})
            } else {
                json!({"ok": true, "game": game})
            }
        }
        Ok(true) => {
            let monitor = shared.clone();
            let preparing_game = game.clone();
            tokio::spawn(async move {
                // Preparation is independently bounded and heartbeat checked by Admission.
                // Its time is not charged against the normal game-spawn handshake.
                let phase = async {
                    loop {
                        let active = {
                            let admission = lock(&monitor.admission);
                            admission.preparing()
                                && admission
                                    .active_game()
                                    .is_some_and(|(id, local)| local && id == preparing_game)
                        };
                        if !active || !monitor.local.process_running() {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    }
                };
                let _ = tokio::time::timeout(
                    crate::admission::PREPARATION_DEADLINE
                        + crate::admission::PREPARATION_HEARTBEAT,
                    phase,
                )
                .await;
                let spawned = || lock(&monitor.spawned).as_deref() == Some(preparing_game.as_str());
                if monitor
                    .local
                    .wait_spawned(baseline, monitor.options.timing.local_deadline, spawned)
                    .await
                    .is_err()
                {
                    lock(&monitor.local_live).clear(generation);
                }
            });
            json!({"ok": true, "game": game, "phase":"preparing", "generation":generation})
        }
        Err(e) => {
            lock(&shared.local_live).clear(generation);
            launch_refused(e)
        }
    }
}

/// Called with `local_start` held, so the replacement and local spawn share the
/// same admission gate as new remote reservations.
async fn prepare_local_start(
    shared: &Arc<Shared>,
    game: &str,
    take_over: bool,
    take_over_from: Option<&TakeOverFrom>,
) -> Result<(), Value> {
    let busy = || {
        const MESSAGE: &str = "A game already owns this host.";
        super::errors::typed_reply(&super::errors::host_busy(MESSAGE), MESSAGE, None)
    };
    let (view, blocked) = blocking({
        let shared = shared.clone();
        let game = game.to_owned();
        move || {
            let view = shared.hosting.view();
            let other_reservation = {
                let admission = lock(&shared.admission);
                // A running stream's own reservation is part of the holder.
                // A reservation for anything else still blocks local play.
                let owns_stream = admission.running().is_some_and(|(session, running)| {
                    view.native["runtime"]["context_id"].as_str() == Some(session)
                        && view.native["running"].as_str() == Some(running)
                        && admission.active_game() == Some((running, false))
                });
                admission.busy() && !owns_stream
            };
            // The game on this host's own screen a device plays answers as a game playing on
            // that device (Continue here), not as a busy host.
            let played_remotely = super::local_remote::played_remotely(
                super::local_remote::held(&shared).as_ref(),
                &game,
                view.native["running"].as_str(),
            );
            let blocked = shared.extension_changing.load(Ordering::SeqCst)
                || host_stopping(&shared)
                || (shared.local_running() && !played_remotely)
                || (other_reservation && !played_remotely)
                || shared.ownership_blocked()
                || view.closing
                || (view.stream_game_running() && view.state != State::Ready);
            (view, blocked)
        }
    })
    .await;
    if blocked {
        return Err(busy());
    }
    let Some(running) = view.native["running"].as_str().filter(|id| !id.is_empty()) else {
        return Ok(());
    };
    let native = &view.native;
    let code = stream_conflict(native, running, game);
    let stale_confirmation = take_over_from.is_some_and(|from| {
        from.game != running || Some(from.device.as_str()) != stream_owner(native)
    });
    if !take_over || stale_confirmation || code == codes::HOST_BUSY {
        return Err(stream_game_refusal(shared, native, running, code).await);
    }

    let expected_device = take_over_from.map(|from| from.device.as_str());
    let current = match close_stream_game(shared, running, expected_device, running != game).await {
        Ok(None) => {
            let shared = shared.clone();
            return if blocking(move || host_busy(&shared)).await {
                Err(busy())
            } else {
                Ok(())
            };
        }
        Ok(Some(status)) => status,
        Err(error) => {
            mygs_library::log::line("host", &format!("stream replacement close: {error:#}"));
            shared.hosting.view().native
        }
    };
    let Some(current_game) = current["running"].as_str().filter(|id| !id.is_empty()) else {
        return Err(busy());
    };
    let code = if current_game == running
        && expected_device.is_some_and(|id| Some(id) != stream_owner(&current))
    {
        stream_conflict(&current, current_game, game)
    } else {
        codes::HOST_BUSY
    };
    Err(stream_game_refusal(shared, &current, current_game, code).await)
}

fn stream_conflict(native: &Value, running: &str, requested: &str) -> &'static str {
    let watched = native["watched"].as_bool().unwrap_or_else(|| {
        native["connections"]
            .as_array()
            .is_some_and(|connections| connections.iter().any(|c| c["owns_session"] == true))
    });
    match (running == requested, watched) {
        (true, _) => codes::GAME_RUNNING_ELSEWHERE,
        (false, true) => codes::HOST_BUSY,
        (false, false) => codes::GAME_WAITING,
    }
}

fn stream_owner(native: &Value) -> Option<&str> {
    if native["self_stream"] == true {
        native["self_stream_owner"].as_str()
    } else {
        native["owner_uuid"].as_str()
    }
}

async fn stream_game_refusal(
    shared: &Shared,
    native: &Value,
    running: &str,
    code: &'static str,
) -> Value {
    let owner = stream_owner(native);
    let device = if native["self_stream"] == true {
        native["configured"]["name"].as_str()
    } else {
        native["paired_devices"]
            .as_array()
            .and_then(|devices| {
                devices
                    .iter()
                    .find(|device| owner.is_some() && device["id"].as_str() == owner)
            })
            .and_then(|device| device["name"].as_str())
    }
    .unwrap_or("Device");
    let title = shared
        .library
        .0
        .lock()
        .await
        .game_infos()
        .into_iter()
        .find(|entry| entry.id == running)
        .map_or_else(|| "Game".into(), |entry| entry.name);
    let refusal = crate::take_over::Refusal {
        code,
        game: title,
        device: device.into(),
        game_id: running.into(),
        device_id: owner.unwrap_or_default().into(),
    };
    let message = refusal.to_string();
    let mut error = refusal.wire();
    error["message"] = json!(message);
    json!({"ok": false, "message": message, "error": error})
}

async fn close_stream_game(
    shared: &Arc<Shared>,
    expected_game: &str,
    expected_device: Option<&str>,
    unwatched_only: bool,
) -> anyhow::Result<Option<Value>> {
    let mut closing = false;
    shared.hosting.update(|view| {
        if view.state == State::Ready && !view.closing {
            view.closing = true;
            closing = true;
        }
    });
    ensure!(closing, "Hosting is not ready or game Close is pending.");
    let mut request = json!({
        "op": "close", "unwatched_only": unwatched_only, "expected_game": expected_game,
    });
    if let Some(device) = expected_device {
        request["expected_device"] = json!(device);
    }
    let result = supervise::management(
        &shared.paths.management,
        &request,
        shared.options.timing.local_stop_deadline,
    )
    .await;
    shared.hosting.update(|view| {
        view.closing = false;
        if let Ok(reply) = &result
            && matches!(view.state, State::Ready | State::Blocked)
        {
            if reply["ok"] == true {
                view.accept(reply.clone());
            } else if let Some(status) = reply.get("status") {
                view.accept(status.clone());
            }
        }
    });
    let mut reply = result?;
    if reply["ok"] == false && reply["status"].is_object() {
        return Ok(Some(reply["status"].take()));
    }
    ensure!(
        reply["ok"] == true && reply["state"] == "ready" && reply["running"].is_null(),
        "The streamed game did not close."
    );
    Ok(None)
}

async fn stop_game(shared: &Arc<Shared>) -> Value {
    if let Some(result) = shared
        .local
        .stop(shared.options.timing.local_stop_deadline)
        .await
    {
        return match result {
            Ok(()) => json!({"ok": true}),
            Err(e) => fail(e),
        };
    }
    let local_reserved = lock(&shared.admission)
        .active_game()
        .is_some_and(|(_, l)| l);
    if local_reserved
        || blocking({
            let shared = shared.clone();
            move || shared.recovery_required()
        })
        .await
    {
        return fail("Game ownership cleanup is not complete.");
    }
    let view = shared.hosting.view();
    if view.state != State::Ready || view.closing {
        return fail("Hosting is not ready or game Close is pending.");
    }
    shared.hosting.update(|v| {
        v.closing = true;
        v.session = "Stopping game…".into();
    });
    let result = supervise::management(
        &shared.paths.management,
        &json!({"op": "close"}),
        shared.options.timing.local_stop_deadline,
    )
    .await;
    shared.hosting.update(|v| v.closing = false);
    match result {
        Ok(reply) => {
            if reply["ok"] != false {
                shared.hosting.update(|v| {
                    if v.state == State::Ready || v.state == State::Blocked {
                        v.accept(reply.clone());
                    }
                });
            }
            reply
        }
        Err(e) => fail(format!("{e:#}")),
    }
}

/// `controllers.swap` `{players:[1,2], session_id, roster}`: host-local Swap players on the
/// game this host streams; the worker answers with a stable code (`controller_actions`).
async fn controller_swap(shared: &Shared, request: &Map<String, Value>) -> Value {
    let players = request
        .get("players")
        .and_then(|p| serde_json::from_value::<[u8; 2]>(p.clone()).ok());
    let session = request.get("session_id").and_then(Value::as_str);
    let roster = request.get("roster").and_then(Value::as_u64);
    let (Some(players), Some(session), Some(roster)) = (players, session, roster) else {
        return fail("invalid-request");
    };
    let swap =
        json!({"op":"controller-swap","session_id":session,"players":players,"roster":roster});
    worker_control(shared, &swap, "not_owner", "swap_failed").await
}

/// The game on this host's own screen a device plays goes back to its window, and no
/// receiver starts.
async fn local_return(shared: &Shared) -> Value {
    let reply = worker_control(
        shared,
        &json!({"op":"local-return"}),
        "Hosting is not ready.",
        "Could not continue the game.",
    )
    .await;
    if reply["window"] == true {
        super::local_remote::clear(shared);
    }
    reply
}

/// Forward an owner operation to the stream worker. Log transport errors here and
/// return the operation's configured failure message.
async fn worker_control(shared: &Shared, request: &Value, idle: &str, failed: &str) -> Value {
    if shared.hosting.view().state != State::Ready {
        return fail(idle);
    }
    supervise::management(
        &shared.paths.management,
        request,
        shared.options.timing.management_timeout,
    )
    .await
    .unwrap_or_else(|error| {
        mygs_library::log::line("host", &format!("{}: {error:#}", request["op"]));
        fail(failed)
    })
}

/// `controllers.join_host` `{session_id}`: Join with controller on this host's own panel;
/// the worker lets its pads join the game on a press for `window_ms`.
async fn controller_join_host(shared: &Shared, request: &Map<String, Value>) -> Value {
    let Some(session) = request.get("session_id").and_then(Value::as_str) else {
        return fail("invalid-request");
    };
    let join = json!({"op":"controller-join-host","session_id":session});
    worker_control(shared, &join, "no_game", "no_game").await
}

/// `controllers.leave_host` `{player, session_id}`: Leave on one of this host's own
/// controller rows; the worker frees it only if a host pad holds that player.
async fn controller_leave_host(shared: &Shared, request: &Map<String, Value>) -> Value {
    let player = request
        .get("player")
        .and_then(Value::as_u64)
        .and_then(|p| u8::try_from(p).ok());
    let session = request.get("session_id").and_then(Value::as_str);
    let (Some(player), Some(session)) = (player, session) else {
        return fail("invalid-request");
    };
    let leave = json!({"op":"controller-leave-host","session_id":session,"player":player});
    worker_control(shared, &leave, "no_game", "no_game").await
}

#[cfg(test)]
mod launch_choice_tests {
    use serde_json::json;

    #[test]
    fn a_refused_local_start_names_its_game_and_code_and_no_sentence() {
        let request = json!({"game": "0123456789abcdef0123", "stream_target": null});
        let request = request.as_object().unwrap();
        let line = |reply| super::start_refusal_line(request, &reply);
        assert_eq!(line(json!({"ok": true})), None);
        assert_eq!(
            line(json!({"ok": false, "error": {"code": "job-blocks-launch"}})).as_deref(),
            Some("start-local-game refused game=0123456789abcdef refusal=job-blocks-launch")
        );
        assert_eq!(
            line(json!({"ok": false, "error": "extension-disabled"})).as_deref(),
            Some("start-local-game refused game=0123456789abcdef refusal=extension-disabled")
        );
        assert_eq!(
            line(json!({"ok": false, "error": "No game at /home/someone/Games"})).as_deref(),
            Some("start-local-game refused game=0123456789abcdef refusal=untyped")
        );
        // The refusal code is not a secret: the log keeps it as written.
        let line = line(json!({"ok": false, "error": {"code": "game-running-elsewhere"}})).unwrap();
        assert_eq!(mygs_library::log::redact(&line), line);
    }

    #[test]
    fn epic_update_codes_in_the_launcher_error_offer_the_update_choice() {
        assert_eq!(
            super::launch_choice(
                "epic-update-or-offline: Update available. Update the game or play offline."
            ),
            json!({"choice":"epic_update","actions":["epic-update-and-play","epic-play-offline","cancel"]})
        );
        assert_eq!(
            super::launch_choice("epic-update-required: This Epic game needs an update")["actions"],
            json!(["epic-update-and-play", "cancel"])
        );
        assert_eq!(
            super::launch_choice("epic-connection-required: This game needs a connection")["choice"],
            "epic_connection"
        );
        assert!(super::launch_choice("epic-network: unreachable").is_null());
        assert_eq!(
            super::launch_choice("steam-standalone-failed: x")["choice"],
            "route_fallback"
        );
    }

    /// A refused launch carries the store's code beside the launcher's own sentence.
    #[test]
    fn a_refused_launch_is_typed_when_the_store_wrote_it() {
        let reply = super::launch_refused(
            "steam-signin-required: Connect Steam in MyGS or sign in to the installed official Steam client before playing".into(),
        );
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"]["code"], "signin-required");
        assert_eq!(reply["error"]["category"], "account");
        assert_eq!(
            reply["message"],
            "steam-signin-required: Connect Steam in MyGS or sign in to the installed official Steam client before playing"
        );
        let update = super::launch_refused(
            "epic-update-or-offline: Update available. Update the game or play offline.".into(),
        );
        assert_eq!(update["error"]["code"], "update-required");
        assert_eq!(update["choice"]["choice"], "epic_update");
        assert_eq!(
            super::launch_refused("Local game exited unsuccessfully.".into()),
            json!({"ok": false, "error": "Local game exited unsuccessfully."})
        );
    }
}

#[cfg(test)]
mod stream_replacement_tests {
    use super::*;
    use crate::host_daemon::store_ops::tests::{TestHost, page_host_for, with_workers};
    use crate::launch_resolver::{RuntimeRequest, process_start};
    use std::fs::File;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    const OWNER: &str = "0f0e0d0c-0b0a-4908-8706-050403020100";

    async fn host(same_game: bool, watched: bool) -> (Arc<TestHost>, Arc<Shared>, String) {
        let fixture = with_workers(Default::default(), false, false);
        let shared = page_host_for(&fixture).await;
        let requested = mygs_library::sha256_hex("local:windows");
        let running = if same_game {
            requested.clone()
        } else {
            mygs_library::sha256_hex("local:fixture")
        };
        shared.hosting.update(|view| {
            view.accept(json!({
                "state": "ready", "running": running, "owner_uuid": OWNER,
                "paired_devices": [{"id": OWNER, "name": "TV"}],
                "connections": [{"owns_session": watched, "name": "Connection display name"}],
            }));
        });
        (fixture, shared, requested)
    }

    fn reserve_stream(shared: &Shared, game: &str) -> File {
        let pid = std::process::id();
        let mut request = RuntimeRequest {
            session_id: "1".repeat(64),
            game: game.into(),
            client_id: OWNER.into(),
            runtime_directory: shared.options.runtime.clone(),
            state: "starting".into(),
            owner_pid: pid,
            owner_start: process_start(pid).unwrap(),
            reservation_token: "2".repeat(64),
            end: None,
            end_message: None,
            takeover: false,
        };
        let mut admission = lock(&shared.admission);
        admission
            .handle_scanned(&request, Some(&request.runtime_directory), false)
            .unwrap();
        request.state = "claim".into();
        admission.handle_scanned(&request, None, false).unwrap();
        let file = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&shared.paths.lifetime_lock)
            .unwrap();
        assert_eq!(
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        request.state = "acquired".into();
        admission.handle_scanned(&request, None, false).unwrap();
        drop(admission);
        shared
            .hosting
            .update(|view| view.native["runtime"] = json!({"context_id": request.session_id}));
        file
    }

    #[test]
    fn only_an_installer_keeps_its_own_window() {
        assert!(super::keeps_own_window(Some("installer")));
        assert!(!super::keeps_own_window(None));
        assert!(!super::keeps_own_window(Some("alternative-1")));
    }

    async fn play(shared: &Arc<Shared>, game: &str, take_over: Option<bool>) -> Value {
        let mut request = json!({"type":"start-local-game","game":game});
        if let Some(take_over) = take_over {
            request["take_over"] = json!(take_over);
        }
        handle(shared, request).await
    }

    fn assert_refusal(reply: Value, code: &str, game: &str, message: &str) {
        let fixture = if game == "Windows fixture" {
            "local:windows"
        } else {
            "local:fixture"
        };
        assert_eq!(
            reply,
            json!({
                "ok": false, "message": message,
                "error": {
                    "category": "conflict", "code": code, "message": message,
                    "game": game, "device": "TV",
                    "game_id": mygs_library::sha256_hex(fixture), "device_id": OWNER,
                },
            })
        );
    }

    fn stub_close(
        shared: &Shared,
        unwatched_only: bool,
        expected_device: Option<&str>,
        response: Value,
    ) -> tokio::task::JoinHandle<()> {
        std::fs::create_dir_all(&shared.paths.private).unwrap();
        let listener = UnixListener::bind(&shared.paths.management).unwrap();
        let expected_game = shared.hosting.view().native["running"].clone();
        let mut expected = json!({
            "op": "close", "unwatched_only": unwatched_only, "expected_game": expected_game,
        });
        if let Some(device) = expected_device {
            expected["expected_device"] = json!(device);
        }
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), expected,);
            socket
                .write_all(response.to_string().as_bytes())
                .await
                .unwrap();
        })
    }

    async fn assert_launch_attempt(shared: &Arc<Shared>, requested: &str, unwatched_only: bool) {
        let close = stub_close(
            shared,
            unwatched_only,
            None,
            json!({"ok": true, "state": "ready", "running": null}),
        );
        // The fixture backend is absent. Reaching its spawn proves launch proceeded
        // after the close without starting an executable or running a game.
        assert!(!shared.paths.backend.exists());
        let reply = play(shared, requested, Some(true)).await;
        assert_eq!(reply["ok"], false);
        assert!(
            reply["error"]
                .as_str()
                .is_some_and(|error| error.contains("No such file or directory")),
            "{reply}",
        );
        close.await.unwrap();
        assert!(!shared.hosting.view().stream_game_running());
    }

    /// The game `game` runs on this host's own screen and the phone plays it.
    fn held_by_phone(shared: &Shared, game: &str) -> File {
        lock(&shared.admission).set_local_owner(Some(crate::admission::LocalOwner {
            id: OWNER.into(),
            pid: std::process::id(),
        }));
        let lock_file = reserve_stream(shared, game);
        assert_eq!(super::super::playing::local_game(shared).unwrap().0, game);
        hold(shared, game);
        lock_file
    }

    fn hold(shared: &Shared, game: &str) {
        *lock(&shared.local_remote) = Some(super::super::local_remote::Held {
            game: game.into(),
            instance: "1".repeat(64),
            device: "phone".into(),
            name: "Phone".into(),
        });
    }

    fn stub_local_return(shared: &Shared) -> tokio::task::JoinHandle<()> {
        std::fs::create_dir_all(&shared.paths.private).unwrap();
        let listener = UnixListener::bind(&shared.paths.management).unwrap();
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&line).unwrap(),
                json!({"op": "local-return"})
            );
            socket
                .write_all(json!({"ok": true, "window": true}).to_string().as_bytes())
                .await
                .unwrap();
        })
    }

    #[tokio::test]
    async fn play_of_the_game_a_device_holds_brings_it_back_to_the_window() {
        let (_fixture, shared, game) = host(true, true).await;
        let _lock = held_by_phone(&shared, &game);
        for take_over in [None, Some(true)] {
            hold(&shared, &game);
            let back = stub_local_return(&shared);
            let reply = play(&shared, &game, take_over).await;
            back.await.unwrap();
            std::fs::remove_file(&shared.paths.management).unwrap();
            assert_eq!(reply, json!({"ok": true, "window": true, "game": game}));
            assert!(super::super::local_remote::held(&shared).is_none());
        }
        // The desktop's progress form answers as an accepted start.
        hold(&shared, &game);
        let back = stub_local_return(&shared);
        let reply = handle(
            &shared,
            json!({"type":"start-local-game","game":game,"preparation_progress":true}),
        )
        .await;
        back.await.unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["phase"], "accepted");
        assert_eq!(reply["game"], json!(game));
        assert!(reply["generation"].is_u64());
    }

    #[tokio::test]
    async fn the_desktop_sees_which_device_plays_the_hosts_own_game() {
        let (_fixture, shared, game) = host(true, true).await;
        let status = status_blocking(&shared);
        assert_eq!(status["playing_device"], "Connection display name");
        assert_eq!(status["playing_device_id"], OWNER);
        let _lock = held_by_phone(&shared, &game);
        // Control status for the Devices page.
        let status = status_blocking(&shared);
        assert_eq!(status["playing_device"], "Phone");
        assert_eq!(status["playing_device_id"], "phone");
        // The library: running (played by a device), not running on this host's screen.
        let run = shared.run_state();
        assert!(!run.local);
        shared.library.ensure_loaded().await;
        let library = shared.library.0.lock().await.library_body(None, &run);
        let row = library["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == json!(game))
            .unwrap()
            .clone();
        assert_eq!(row["running"], true, "{row}");
        assert_eq!(row["local_running"], false);
        // Back in the window: this host's own screen again.
        super::super::local_remote::clear(&shared);
        let status = status_blocking(&shared);
        assert_eq!(status["playing_device"], "This host");
        assert_eq!(status["playing_device_id"], Value::Null);
        assert!(shared.run_state().local);
    }

    /// The group's now playing record names the screen by group id, never "This host":
    /// A device's stream, the device that holds the window game, the window
    /// itself, a self-stream, and a game still starting.
    #[tokio::test]
    async fn now_playing_names_the_device_that_shows_the_game() {
        use mss_transport::group::now_playing::PlayState;
        let record = |shared: &Shared| {
            let r = super::super::now_playing::record(shared).unwrap();
            (r.game, r.screen, r.screen_name, r.state)
        };
        let (_fixture, shared, game) = host(true, true).await;
        let me = crate::group::read_only(&shared.paths.native).unwrap().0;
        let own = super::super::prefs::Preferences::read(&shared.prefs_path())
            .unwrap_or_default()
            .effective_host_name();
        assert!(!own.is_empty());
        let playing = |screen: &str, name: &str| {
            (
                Some(game.clone()),
                screen.to_owned(),
                name.to_owned(),
                PlayState::Playing,
            )
        };
        // A device's stream.
        assert_eq!(record(&shared), playing(OWNER, "Connection display name"));
        assert_eq!(status_blocking(&shared)["now_playing"]["screen"], OWNER);
        assert_eq!(status_blocking(&shared)["now_playing"]["host"], json!(me));
        // A self-stream: this host by its group id and name.
        shared
            .hosting
            .update(|view| view.native["self_stream"] = json!(true));
        assert_eq!(record(&shared), playing(&me, &own));
        shared
            .hosting
            .update(|view| view.native["self_stream"] = json!(false));
        // The window game a device holds, then the window itself.
        let _lock = held_by_phone(&shared, &game);
        assert_eq!(record(&shared), playing("phone", "Phone"));
        super::super::local_remote::clear(&shared);
        assert_eq!(record(&shared), playing(&me, &own));
        let generation = shared.now_playing.table().generation;
        record(&shared);
        assert_eq!(shared.now_playing.table().generation, generation);
        // Admitted for a device, the stream not running yet.
        let (_fixture, shared, game) = host(true, true).await;
        let _lock = reserve_stream(&shared, &game);
        shared
            .hosting
            .update(|view| view.native["running"] = Value::Null);
        let (started, _, _, state) = record(&shared);
        assert_eq!((started, state), (Some(game), PlayState::Starting));
    }

    /// `play.watch`: a snapshot line at once, a line per change, no header, and the
    /// connection ends when the client closes.
    #[tokio::test]
    async fn play_watch_streams_snapshots_until_the_client_closes() {
        use mss_transport::group::now_playing::{NowPlaying, PlayState};
        let (_fixture, shared, game) = host(true, true).await;
        let me = super::super::now_playing::record(&shared).unwrap().host;
        let (client, server) = tokio::net::UnixStream::pair().unwrap();
        let served = tokio::spawn(serve(shared.clone(), server));
        let (read, mut write) = client.into_split();
        let mut lines = BufReader::new(read).lines();
        write
            .write_all(b"{\"type\":\"play.watch\"}\n")
            .await
            .unwrap();
        let mut next = async || -> Value {
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap()
        };
        assert_eq!(
            next().await,
            json!({"playing":[{"hostId":"local","gameId":game,"device":"Connection display name",
                "deviceId":OWNER,"yours":false,"state":"playing"}]})
        );
        let member = NowPlaying {
            host: "b".repeat(64),
            game: Some("g2".into()),
            screen: me.clone(),
            screen_name: "This PC".into(),
            state: PlayState::Starting,
            started_at: 1,
            seq: 0,
        };
        shared.now_playing.set_member(&"b".repeat(64), Some(member));
        assert_eq!(
            next().await["playing"][1],
            json!({"hostId":"b".repeat(64),"gameId":"g2","device":"This PC",
                "deviceId":me,"yours":true,"state":"starting"})
        );
        drop(write);
        drop(lines);
        tokio::time::timeout(std::time::Duration::from_secs(5), served)
            .await
            .expect("the watch ends with its client")
            .unwrap();
    }

    /// `GET /mygs/v1/now-playing`: 200 at once without or with a stale etag, 304 after the
    /// hold with the current one, 200 as soon as the table changes.
    #[tokio::test]
    async fn now_playing_route_is_a_long_poll_on_the_etag() {
        use super::super::now_playing::route;
        use mss_transport::group::now_playing::{NowPlaying, PlayState};
        use std::time::{Duration, Instant};
        let (_fixture, shared, game) = host(true, true).await;
        let me = super::super::now_playing::record(&shared).unwrap().host;
        // Through the API socket's routing, as the worker forwards a device's request.
        let reply = super::super::api::handle(
            &shared,
            &json!({"method":"GET","path":"/mygs/v1/now-playing","client":{"id":OWNER,"name":"TV"}}),
            None,
        )
        .await;
        assert_eq!(reply.status, 200);
        let etag = reply.etag.clone().unwrap();
        assert!(etag.starts_with("np-"));
        assert_eq!(
            serde_json::from_slice::<Value>(&reply.body).unwrap(),
            json!({"playing":[{"hostId":me,"gameId":game,"device":"Connection display name",
                "deviceId":OWNER,"yours":true,"state":"playing"}]})
        );
        let client = crate::feature::TrustedClient {
            paired_at: None,
            last_seen: None,
            console: false,
            kind: None,
            method: None,
            approved_by: None,
            id: OWNER.into(),
            name: "TV".into(),
        };
        let short = Duration::from_millis(50);
        let stale = route(&shared, "GET", Some(&client), Some("np-old-1"), short).await;
        assert_eq!((stale.status, stale.etag.as_ref()), (200, Some(&etag)));
        let started = Instant::now();
        let held = route(&shared, "GET", Some(&client), Some(&etag), short).await;
        assert_eq!((held.status, held.body.len()), (304, 0));
        assert_eq!(held.etag.as_ref(), Some(&etag));
        assert!(started.elapsed() >= short);
        assert_eq!(
            route(&shared, "POST", Some(&client), None, short)
                .await
                .status,
            405
        );
        // A change wakes a waiting poll.
        let waiting = tokio::spawn({
            let (shared, etag, client) = (shared.clone(), etag.clone(), client.clone());
            async move {
                route(
                    &shared,
                    "GET",
                    Some(&client),
                    Some(&etag),
                    Duration::from_secs(10),
                )
                .await
            }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let started = Instant::now();
        shared.now_playing.set_member(
            &"b".repeat(64),
            Some(NowPlaying {
                host: "b".repeat(64),
                game: Some("g2".into()),
                screen: "b".repeat(64),
                screen_name: "Laptop".into(),
                state: PlayState::Playing,
                started_at: 1,
                seq: 0,
            }),
        );
        let woke = waiting.await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(woke.status, 200);
        assert_ne!(woke.etag.as_ref(), Some(&etag));
        let body: Value = serde_json::from_slice(&woke.body).unwrap();
        assert_eq!(body["playing"][1]["hostId"], json!("b".repeat(64)));
        assert_eq!(body["playing"][1]["yours"], false);
    }

    async fn row(shared: &Arc<Shared>, game: &str) -> Value {
        shared.library.ensure_loaded().await;
        let run = shared.run_state();
        let library = shared.library.0.lock().await.library_body(None, &run);
        library["games"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == json!(game))
            .unwrap()
            .clone()
    }

    #[tokio::test]
    async fn the_desktop_sees_which_device_plays_a_game_that_device_started() {
        // (admission held, stream watched), (admission held, no stream yet), (admission gone)
        for (admitted, watched) in [(true, true), (true, false), (false, true), (false, false)] {
            let (_fixture, shared, game) = host(true, watched).await;
            let _lock = admitted.then(|| reserve_stream(&shared, &game));
            shared.library.ensure_loaded().await;
            let status = status_blocking(&shared);
            assert_eq!(
                status["playing_device_id"], OWNER,
                "{admitted} {watched} {status}"
            );
            assert!(!status["playing_device"].as_str().unwrap().is_empty());
            assert_eq!(status["stream_game_running"], true);
            assert_eq!(status["game_id"], json!(game));
            let row = row(&shared, &game).await;
            assert_eq!(status["game_title"], row["name"], "{status}");
            assert!(!row["name"].as_str().unwrap().is_empty());
            assert_eq!(row["running"], true, "{admitted} {watched} {row}");
            assert_eq!(row["local_running"], false);
        }
    }

    #[tokio::test]
    async fn play_of_another_game_while_a_device_holds_one_keeps_the_host_busy() {
        let (_fixture, shared, game) = host(false, true).await;
        let _lock = held_by_phone(&shared, &mygs_library::sha256_hex("local:fixture"));
        let reply = play(&shared, &game, None).await;
        assert_eq!(reply["error"]["code"], "host-busy", "{reply}");
        assert!(super::super::local_remote::held(&shared).is_some());
    }

    #[tokio::test]
    async fn local_play_over_a_waiting_stream_game_asks() {
        let (_fixture, shared, game) = host(false, false).await;
        assert_refusal(
            play(&shared, &game, None).await,
            "game-waiting",
            "Local fixture",
            "Local fixture is still running.",
        );
        shared.stop_after_game.store(true, Ordering::SeqCst);
        assert_eq!(
            play(&shared, &game, Some(true)).await["error"],
            json!({
                "category": "conflict", "code": "host-busy", "message": "A game already owns this host."
            })
        );
    }

    #[tokio::test]
    async fn local_take_over_closes_only_an_unwatched_game() {
        let (_fixture, shared, game) = host(false, false).await;
        let close = stub_close(
            &shared,
            true,
            None,
            json!({"ok": false, "error": "management request rejected"}),
        );
        assert_refusal(
            play(&shared, &game, Some(true)).await,
            "host-busy",
            "Local fixture",
            "Local fixture is playing on TV.",
        );
        close.await.unwrap();
        assert!(shared.hosting.view().stream_game_running());
        std::fs::remove_file(&shared.paths.management).unwrap();

        assert_launch_attempt(&shared, &game, true).await;
    }

    fn stub_self_stream(shared: &Shared) -> tokio::task::JoinHandle<()> {
        std::fs::create_dir_all(&shared.paths.private).unwrap();
        let listener = UnixListener::bind(&shared.paths.management).unwrap();
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = String::new();
            socket.read_line(&mut line).await.unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&line).unwrap(),
                json!({"op": "self-stream"})
            );
            socket
                .write_all(json!({"ok": true, "port": 9}).to_string().as_bytes())
                .await
                .unwrap();
        })
    }

    #[tokio::test]
    async fn local_play_of_the_game_a_device_streams_continues_it_here() {
        let (_fixture, shared, game) = host(true, false).await;
        let _lock = reserve_stream(&shared, &game);
        // A device's Steam game holds the host Steam marker, which keeps every other launch
        // out (Slime Rancher 2, 17 December 2026: Play here was refused host-busy).
        let marker = crate::launch_resolver::host_steam_marker(&shared.paths.lifetime_lock);
        std::fs::write(&marker, b"{}").unwrap();
        assert!(shared.ownership_blocked());
        for (watched, take_over) in [(false, None), (true, Some(false)), (true, Some(true))] {
            shared
                .hosting
                .update(|view| view.native["connections"][0]["owns_session"] = json!(watched));
            let worker = stub_self_stream(&shared);
            let reply = play(&shared, &game, take_over).await;
            worker.await.unwrap();
            std::fs::remove_file(&shared.paths.management).unwrap();
            assert_eq!(reply, json!({"ok": true, "port": 9, "continue_here": true}));
        }
        // A different game keeps the host busy: `local_play_over_a_watched_other_game_is_named_busy`.
        std::fs::remove_file(&marker).unwrap();
    }

    fn restart_here(game: &str) -> Value {
        json!({
            "type":"start-local-game", "game":game, "take_over":true,
            "take_over_from":{"game":game,"device":OWNER},
        })
    }

    #[tokio::test]
    async fn local_restart_here_closes_a_watched_game_of_the_same_title() {
        let (_fixture, shared, game) = host(true, true).await;
        let close = stub_close(
            &shared,
            false,
            Some(OWNER),
            json!({"ok": true, "state": "ready", "running": null}),
        );
        // The fixture backend is absent: reaching its spawn proves the launch went on.
        let reply = handle(&shared, restart_here(&game)).await;
        assert!(
            reply["error"]
                .as_str()
                .is_some_and(|error| error.contains("No such file or directory")),
            "{reply}",
        );
        close.await.unwrap();
        assert!(!shared.hosting.view().stream_game_running());
    }

    #[tokio::test]
    async fn local_restart_here_refuses_a_different_game_after_a_stale_view() {
        let (_fixture, shared, game) = host(true, true).await;
        let other = mygs_library::sha256_hex("local:fixture");
        let close = stub_close(
            &shared,
            false,
            Some(OWNER),
            json!({"ok":false,"error":"a different game is running now",
                "status":{"ok":true,"state":"ready","running":other,"owner_uuid":OWNER,"watched":true,
                "paired_devices":[{"id":OWNER,"name":"Bedroom TV"}]}}),
        );
        let reply = handle(&shared, restart_here(&game)).await;
        close.await.unwrap();
        assert_eq!(reply["error"]["code"], "host-busy");
        assert_eq!(reply["message"], "Local fixture is playing on Bedroom TV.");
        assert_eq!(shared.hosting.view().native["running"], other);
    }

    #[tokio::test]
    async fn local_restart_here_asks_again_when_the_worker_reports_a_new_holder() {
        let (_fixture, shared, game) = host(true, true).await;
        let close = stub_close(
            &shared,
            false,
            Some(OWNER),
            json!({"ok":false,"error":"a different device holds the game now",
                "status":{"ok":true,"state":"ready","running":game,"owner_uuid":"phone","watched":true,
                "paired_devices":[{"id":"phone","name":"Phone"}]}}),
        );
        let reply = handle(
            &shared,
            json!({
                "type":"start-local-game", "game":game, "take_over":true,
                "take_over_from":{"game":game,"device":OWNER},
            }),
        )
        .await;
        close.await.unwrap();
        assert_eq!(reply["error"]["code"], "game-running-elsewhere");
        assert_eq!(reply["message"], "Windows fixture is playing on Phone.");
        assert_eq!(reply["error"]["device_id"], "phone");
    }

    #[tokio::test]
    async fn local_play_names_the_host_when_its_own_screen_holds_the_game() {
        let (_fixture, shared, game) = host(true, true).await;
        shared.hosting.update(|view| {
            view.native["owner_uuid"] = Value::Null;
            view.native["self_stream"] = json!(true);
            view.native["configured"]["name"] = json!("GamingPc");
            view.native["self_stream_owner"] = json!("self-stream");
        });
        let reply = play(&shared, &game, None).await;
        assert_eq!(reply["error"]["code"], "game-running-elsewhere");
        assert_eq!(reply["error"]["device"], "GamingPc");
        assert_eq!(reply["error"]["game_id"], game);
        assert_eq!(reply["error"]["device_id"], "self-stream");
    }

    #[tokio::test]
    async fn local_play_over_a_watched_other_game_is_named_busy() {
        let (_fixture, shared, game) = host(false, true).await;
        for take_over in [None, Some(true)] {
            assert_refusal(
                play(&shared, &game, take_over).await,
                "host-busy",
                "Local fixture",
                "Local fixture is playing on TV.",
            );
        }
    }
}
