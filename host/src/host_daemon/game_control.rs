//! The owner's control ops on one extension game (protocol 3):
//! - `game.input.set {game, input, path}`: the extension checks the path; MyGS keeps it when the
//!   check says `ok` or `unsupported`. Replies `{ok, state}` with the check's `InputState`.
//! - `game.build {game, action: "build" | "rebuild" | "clean"}`: queues the job. Replies
//!   `{ok, job: {id}}`.
//! - `game.update {game}`: queues the game's update as the owner's request, which runs at once;
//!   an automatic update already waiting becomes the owner's. Replies `{ok, job: {id}}`.
//! - `game.saves.check {game, path}`: looks in a folder of another install for this recomp's saves,
//!   read only. Replies `{ok, found: {files, bytes, newest}, existing: same | null, token}`.
//! - `game.saves.bring {game, path, token}`: copies them in, after a backup of the ones they
//!   replace. Replies `{ok, backup: id | null}`.
//!
//! The control socket is the owner's; these ops have no route for paired devices.
use super::extensions::fail;
use super::page_control::refused;
use super::{Shared, blocking};
use crate::host_library::{PageOf, Refusal, Viewer, game_builds};
use crate::operations::progress::bring;
use mygs_store_contract::{ErrorCategory, StoreError, codes};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::Arc;

pub(super) async fn handle(
    shared: &Arc<Shared>,
    kind: &str,
    request: &Map<String, Value>,
) -> Value {
    let text = |k| request.get(k).and_then(Value::as_str);
    let Some(game) = text("game")
        .filter(|g| g.len() == 64 && g.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    else {
        return fail("bad-body");
    };
    match kind {
        "game.input.set" => {
            let (Some(input), Some(path)) = (text("input"), text("path")) else {
                return fail("bad-body");
            };
            match shared
                .library
                .set_game_input(game, input, PathBuf::from(path))
                .await
            {
                Ok(state) => {
                    shared.library.reload_because("game-input").await;
                    json!({"ok": true, "state": state})
                }
                Err(refusal) => refused(refusal),
            }
        }
        "game.build" => {
            let Some(action) = text("action").filter(|a| game_builds::HOST_ACTIONS.contains(a))
            else {
                return fail("bad-body");
            };
            let profile = shared.options.profile.clone();
            let owner = match blocking(move || super::local::local_identity(&profile)).await {
                Ok(owner) => owner,
                Err(e) => return fail(e),
            };
            let viewer = Viewer {
                client: &owner,
                paired: false,
            };
            match super::extension_jobs::start_job(shared, PageOf::Game(game), viewer, action).await
            {
                Ok((job, _)) => json!({"ok": true, "job": {"id": job.id}}),
                Err(refusal) => refused(refusal),
            }
        }
        "game.update" => {
            if let Some(job) = waiting_update(shared, game) {
                return match shared.stores.registry().resume(&job) {
                    Ok(()) => json!({"ok": true, "job": {"id": job}}),
                    Err(e) => fail(e),
                };
            }
            match super::extension_jobs::start_update(shared, game, false).await {
                Ok(job) => json!({"ok": true, "job": {"id": job.id}}),
                Err(refusal) => refused(refusal),
            }
        }
        "game.saves.check" | "game.saves.bring" => {
            let Some(path) = text("path").map(PathBuf::from) else {
                return fail("bad-body");
            };
            let token = text("token").map(str::to_owned);
            if kind == "game.saves.bring" && token.is_none() {
                return fail("bad-body");
            }
            saves(shared, game, path, token).await
        }
        _ => fail("unknown-request"),
    }
}

/// Looks for a recomp's saves in `picked`; with the `token` of what the owner was shown, copies
/// exactly those in.
async fn saves(shared: &Arc<Shared>, game: &str, picked: PathBuf, token: Option<String>) -> Value {
    let busy = |code| refused(Refusal::new(409, code, "This game's files are in use."));
    // An install or a job of the game writes in the same folders.
    let _installing = match (&token, shared.install_lock.try_lock()) {
        (None, _) => None,
        (Some(_), Ok(lock)) => Some(lock),
        (Some(_), Err(_)) => return busy(codes::BUSY),
    };
    let working = shared.stores.registry().list().into_iter().any(|job| {
        !job.phase.finished()
            && job
                .extension
                .is_some_and(|job| job.game.as_deref() == Some(game))
    });
    if token.is_some() && working {
        return busy(codes::BUSY);
    }
    let places = match shared.library.recomp_saves(game).await {
        Ok(places) => places,
        Err(refusal) => return refused(refusal),
    };
    let (host, id) = (shared.clone(), game.to_owned());
    let result = blocking(move || -> anyhow::Result<Value> {
        let Some(token) = token else {
            return Ok(bring::find(&picked, &places)?.describe());
        };
        // No game starts or runs until the copy ended.
        let _admission = super::progress_control::hold_for_restore(&host).map_err(|error| {
            StoreError::new(
                ErrorCategory::Conflict,
                codes::HOST_BUSY,
                format!("{error:#}"),
            )
        })?;
        let plan = bring::find(&picked, &places)?;
        if plan.token() != token {
            return Err(bring::changed());
        }
        let backups = super::progress_control::context(&host)?.backups;
        let backup = plan.bring(&backups, &id)?;
        mygs_library::log::line("progress", &format!("saves brought over for {id}"));
        Ok(json!({"backup": backup}))
    })
    .await;
    match result {
        Ok(mut reply) => {
            reply["ok"] = json!(true);
            reply
        }
        Err(error) => match error.downcast_ref::<StoreError>() {
            Some(typed) => super::errors::typed_reply(typed, &typed.message, None),
            None => {
                mygs_library::log::line(
                    "progress",
                    &format!("saves not brought over for {game}: {error:#}"),
                );
                fail("The saves could not be copied. Nothing was changed.")
            }
        },
    }
}

/// The game's unfinished automatic update, if one waits.
fn waiting_update(shared: &Shared, game: &str) -> Option<String> {
    shared
        .stores
        .registry()
        .list()
        .into_iter()
        .find(|r| {
            !r.phase.finished()
                && crate::operations::transfers::automatic(r)
                && r.extension
                    .as_ref()
                    .is_some_and(|job| job.item == "update" && job.game.as_deref() == Some(game))
        })
        .map(|r| r.id)
}
