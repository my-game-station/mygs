//! Job routes for paired clients, served on `api.sock` for the QUIC
//! worker's feature requests. Only a request that names a client is served.
//!
//! - `GET /mygs/v1/jobs {kinds?, categories?}`:
//!   control `jobs.list` with paired-safe rows. Each row says in `may: {resume, pause}` what
//!   the host lets a paired device do with it (`paired_may`).
//! - `POST /mygs/v1/games/<id>/jobs/<item>`: start a paired game job.
//! - `POST /mygs/v1/jobs/<uuid>/cancel {keepData?}`: cancel a job, discarding data by default.
//! - `POST /mygs/v1/jobs/install {store, id, location?}` -> `{id}`. `store` is a
//!   store id of the host's registry.
//!   `location` is one of the host's locations (`locations.json`) and the game goes into
//!   `<location>/<the store's games folder>`; without it the store's resolved games folder
//!   (`game_folders`) is used. The reply names no host path.
//! - `POST /mygs/v1/jobs/uninstall {store, id}` -> `{id}`: the owner's `store.uninstall`.
//!   A copy that is not installed (`not-installed`) or whose game runs on this host
//!   (`game-running`) is refused with 409 and that code.
//!   The journal keeps which device asked, so its saves question is that device's.
//! - `POST /mygs/v1/jobs/pause|resume|cancel {id, keepData?}` -> `{ok:true}` (a resumed
//!   failed job returns the new job's `id`).
use super::api::MAX_BODY;
use super::wire::WireReply;
use super::{Shared, blocking, job_control};
use crate::feature::{FeatureRequest, TrustedClient};
use crate::host_library::{PageOf, Viewer};
use mygs_store_contract::{InstallRequest, JobAction, codes};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn generic_route(path: &str) -> Option<Vec<&str>> {
    let parts: Vec<_> = path.strip_prefix("/mygs/v1/")?.split('/').collect();
    matches!(
        parts.as_slice(),
        ["jobs"] | ["jobs", _, "cancel"] | ["games", _, "jobs", _]
    )
    .then_some(parts)
}

pub fn route(path: &str) -> bool {
    generic_route(path).is_some()
        || matches!(
            path,
            "/mygs/v1/jobs/install"
                | "/mygs/v1/jobs/uninstall"
                | "/mygs/v1/jobs/pause"
                | "/mygs/v1/jobs/resume"
                | "/mygs/v1/jobs/cancel"
        )
}

/// The daemon's order: method, client, body shape, body size, then the route.
pub async fn handle(
    shared: &Arc<Shared>,
    method: &str,
    path: &str,
    client: Option<&TrustedClient>,
    body: Option<&Value>,
) -> WireReply {
    let generic = generic_route(path);
    if method
        != if path == "/mygs/v1/jobs" {
            "GET"
        } else {
            "POST"
        }
    {
        return WireReply::error(405, "method-not-allowed");
    }
    let Some(client) = client else {
        return WireReply::error(400, "bad-client");
    };
    if let Some(parts) = generic {
        // The owner socket is also reachable without QUIC. Apply F's exact route grammar.
        let request = FeatureRequest {
            request_id: 0,
            method: method.into(),
            path: path.into(),
            body: None,
            if_none_match: None,
        };
        if request.validate().is_err() {
            return WireReply::error(404, "not-found");
        }
        let empty = Map::new();
        let object = match body {
            None => &empty,
            Some(Value::Object(object)) => object,
            Some(_) => return bad_body(),
        };
        if body.is_some_and(|b| b.to_string().len() > MAX_BODY) {
            return WireReply::error(413, "body-too-large");
        }
        return match parts.as_slice() {
            ["jobs"]
                if object
                    .keys()
                    .all(|key| matches!(key.as_str(), "kinds" | "categories")) =>
            {
                list(shared, object).await
            }
            ["jobs", id, "cancel"] => cancel(shared, id, object).await,
            ["games", game, "jobs", item] if object.is_empty() => {
                start(shared, client, game, item).await
            }
            _ => bad_body(),
        };
    }
    let Some(object) = body.and_then(Value::as_object) else {
        return bad_body();
    };
    if body.is_some_and(|b| b.to_string().len() > MAX_BODY) {
        return WireReply::error(413, "body-too-large");
    }
    match path.rsplit('/').next().unwrap_or("") {
        "install" => install(shared, object).await,
        "uninstall" => uninstall(shared, client, object).await,
        action => manage(shared, client, action, object).await,
    }
}

fn bad_body() -> WireReply {
    WireReply::error(400, "bad-body")
}

/// A refusal's text for the client: the host's own message, unless it names a path.
fn refused(status: u16, code: &str, message: &str) -> WireReply {
    let safe = if message.contains('/') {
        "The host could not do that"
    } else {
        message
    };
    WireReply::json(status, &json!({"error": code, "message": safe}))
}

async fn list(shared: &Arc<Shared>, body: &Map<String, Value>) -> WireReply {
    match job_control::view(shared, body, true).await {
        Ok(reply) => WireReply::json(200, &reply),
        Err(_) => bad_body(),
    }
}

async fn start(shared: &Arc<Shared>, client: &TrustedClient, game: &str, item: &str) -> WireReply {
    let viewer = Viewer {
        client: &client.id,
        paired: true,
    };
    match super::extension_jobs::start_job(shared, PageOf::Game(game), viewer, item).await {
        Ok((job, page)) => WireReply::json(200, &json!({"job": {"id": job.id}, "page": page})),
        Err(error) => {
            let status = if error.code == codes::BUSY {
                503
            } else {
                error.status
            };
            WireReply::error(status, error.code)
        }
    }
}

async fn cancel(shared: &Arc<Shared>, id: &str, body: &Map<String, Value>) -> WireReply {
    if body.keys().any(|key| key != "keepData") {
        return bad_body();
    }
    let keep = match body.get("keepData") {
        None => false,
        Some(Value::Bool(keep)) => *keep,
        Some(_) => return bad_body(),
    };
    let registry = shared.stores.registry();
    if registry.get(id).is_none() {
        return WireReply::error(404, codes::JOB_UNKNOWN);
    }
    match registry.cancel(id, keep).await {
        Ok(_) => WireReply::json(200, &json!({"ok": true})),
        Err(_) if registry.get(id).is_none() => WireReply::error(404, codes::JOB_UNKNOWN),
        Err(error) => {
            mygs_library::log::line("jobs", &format!("MyGS job {id}: cancel refused: {error:#}"));
            WireReply::error(409, "job-refused")
        }
    }
}

fn job_id(body: &Map<String, Value>) -> Option<&str> {
    body.get("id").and_then(Value::as_str).filter(|id| {
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
    })
}

async fn manage(
    shared: &Arc<Shared>,
    client: &TrustedClient,
    action: &str,
    body: &Map<String, Value>,
) -> WireReply {
    let keep = match body.get("keepData") {
        None => None,
        Some(Value::Bool(keep)) if action == "cancel" => Some(*keep),
        Some(_) => return bad_body(),
    };
    let Some(id) = job_id(body) else {
        return bad_body();
    };
    if body.keys().any(|key| key != "id" && key != "keepData") {
        return bad_body();
    }
    let Some(record) = shared.stores.registry().get(id) else {
        return WireReply::error(404, "unknown-job");
    };
    if matches!(action, "resume" | "pause") {
        match paired_may(&record, action == "resume") {
            Paired::Yes => {}
            // A resume or retry installs or removes again, so it follows the owner's switches.
            Paired::Switch(install) => {
                if let Some(reply) = remote_off(shared, install) {
                    return reply;
                }
            }
            Paired::No => return WireReply::error(403, codes::OWNER_ONLY),
        }
    }
    // Extension jobs keep the paired page rules: a retry plans again as this paired viewer.
    if action == "resume" && record.kind == mygs_downloads::JobKind::Extension {
        if matches!(
            record.phase,
            mygs_downloads::JobPhase::Failed | mygs_downloads::JobPhase::Cancelled
        ) {
            let viewer = Viewer {
                client: &client.id,
                paired: true,
            };
            return match super::extension_jobs::retry_job(shared, &record, viewer).await {
                Ok(new) => WireReply::json(200, &json!({"ok": true, "id": new.id})),
                Err(error) => WireReply::error(error.status, error.code),
            };
        }
        if !super::extension_jobs::started_by_paired(shared, &record) {
            return WireReply::error(403, codes::OWNER_ONLY);
        }
    }
    // What was allowed for a job under way must not start it again once it ended meanwhile.
    if action == "resume" && !record.phase.finished() {
        return match shared.stores.registry().resume(id) {
            Ok(()) => WireReply::json(200, &json!({"ok": true})),
            Err(error) => refused(409, "job-refused", &error.to_string()),
        };
    }
    let mut request = Map::from_iter([("id".to_owned(), json!(id))]);
    if let Some(keep) = keep {
        request.insert("keepData".into(), json!(keep));
    }
    let reply = job_control::handle(shared, &format!("jobs.{action}"), &request).await;
    if reply["ok"] == true {
        return WireReply::json(200, &reply);
    }
    refused(
        409,
        "job-refused",
        super::errors::reply_message(&reply).unwrap_or(""),
    )
}

/// The store folder inside the host's own entry for `wanted`, never the client's text;
/// `None` is the store's default folder. `games_folder` is the store's folder name inside a
/// location.
fn choose(
    data_home: &Path,
    wanted: Option<&str>,
    games_folder: impl FnOnce() -> String,
) -> Result<Option<PathBuf>, WireReply> {
    let Some(wanted) = wanted else {
        return Ok(None);
    };
    let store_dir = super::locations::listed_store_dir(data_home, Path::new(wanted), games_folder)
        .map_err(|_| WireReply::error(409, "location-unavailable"))?
        .ok_or_else(|| WireReply::error(404, "unknown-location"))?;
    Ok(Some(store_dir))
}

/// The owner's switch for installing or removing from other devices; the control socket
/// never passes through here, so the device itself always can.
pub(super) fn remote_off(shared: &Shared, install: bool) -> Option<WireReply> {
    refusal_if_off(
        &super::prefs::Preferences::read(&shared.prefs_path()),
        install,
    )
}

/// Fails closed: preferences that cannot be read refuse as if the switch were off.
fn refusal_if_off(
    prefs: &anyhow::Result<super::prefs::Preferences>,
    install: bool,
) -> Option<WireReply> {
    use mygs_store_contract::codes;
    let (remote_install, remote_uninstall) = match prefs {
        Ok(prefs) => (prefs.remote_install, prefs.remote_uninstall),
        Err(error) => {
            mygs_library::log::line(
                "jobs",
                &format!("remote install gate: preferences unreadable, refusing: {error:#}"),
            );
            (false, false)
        }
    };
    match (install, remote_install, remote_uninstall) {
        (true, false, _) => Some(refused(
            403,
            codes::REMOTE_INSTALL_OFF,
            "Installing from other devices is off on this host",
        )),
        (false, _, false) => Some(refused(
            403,
            codes::REMOTE_UNINSTALL_OFF,
            "Removing games from other devices is off on this host",
        )),
        _ => None,
    }
}

#[cfg(test)]
pub(super) fn refuses_remote(
    prefs: &anyhow::Result<super::prefs::Preferences>,
    install: bool,
) -> bool {
    refusal_if_off(prefs, install).is_some()
}

/// What a paired device may do with a job someone started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Paired {
    Yes,
    /// While the owner's switch for installing (`true`) or removing (`false`) is on.
    Switch(bool),
    No,
}

/// What a paired device's job list says it may do with `record`, so that it offers nothing the
/// host's rules refuse. It can still refuse after a yes, for example when the owner's switch is
/// off or the adapter's button for an ended extension job is not `remote`.
/// `started_by_paired`: a paired device started this unfinished extension job.
pub(super) fn paired_actions(record: &mygs_downloads::JobRecord, started_by_paired: bool) -> Value {
    let ended = record.phase.finished();
    let mut resume = record.phase != mygs_downloads::JobPhase::Completed;
    let mut pause = !ended;
    if record.kind == mygs_downloads::JobKind::Extension {
        let job = record.extension.as_ref();
        resume &= if ended {
            job.is_some_and(|job| job.game.is_some())
        } else {
            started_by_paired
        };
        pause &= job.is_some_and(|job| job.resumable);
    }
    json!({
        "resume": resume && paired_may(record, true) != Paired::No,
        "pause": pause && paired_may(record, false) != Paired::No,
    })
}

/// Whether a paired device may resume (or retry, once it ended) or pause this job. It may go on
/// with what the owner has under way and start again what it could start itself; a job the owner
/// refused or cancelled stays ended. No catch-all: a new kind is decided here. A cancel is
/// always allowed, since it is a no.
fn paired_may(record: &mygs_downloads::JobRecord, resume: bool) -> Paired {
    use mygs_downloads::JobKind::*;
    use mygs_downloads::JobPhase;
    let ended = record.phase.finished();
    let rule = match record.kind {
        // Runs new code as the owner. The job names only a tag, so nobody can tell whether the
        // owner agreed to what it holds now, and a pause would strand it.
        ExtensionInstall => return Paired::No,
        // A device starts a download through `install`; an update brings the same store's files.
        Download | Update => Paired::Switch(true),
        // Started again it must ask about the saves, which only a new uninstall does.
        Uninstall if ended => Paired::No,
        Uninstall => Paired::Switch(false),
        // The page rules in `manage` decide; one an accepted question started also installs.
        Extension if record.payload["ask"].is_string() => Paired::Switch(true),
        Extension => Paired::Yes,
        // Only the owner starts these, and they write to the owner's games or tools.
        ToolInstall | Import | Move | Verify | Repair if ended => Paired::No,
        ToolInstall | Import | Move | Verify | Repair => Paired::Switch(true),
        // Sends progress the background sends by itself and never settles a conflict.
        CloudUpload if record.phase == JobPhase::Cancelled => Paired::No,
        CloudUpload => Paired::Yes,
    };
    // A pause installs and removes nothing.
    match rule {
        Paired::Switch(_) if !resume => Paired::Yes,
        rule => rule,
    }
}

async fn install(shared: &Arc<Shared>, body: &Map<String, Value>) -> WireReply {
    if let Some(reply) = remote_off(shared, true) {
        return reply;
    }
    if body
        .keys()
        .any(|key| !matches!(key.as_str(), "store" | "id" | "location"))
    {
        return bad_body();
    }
    let registry = match shared.stores.store_registry() {
        Ok(registry) => registry,
        Err(error) => return refused(503, "stores-unavailable", &format!("{error:#}")),
    };
    let store = match body.get("store").and_then(Value::as_str) {
        Some(store) if registry.policy(store).is_ok() => store,
        _ => return bad_body(),
    };
    let Some(id) = job_id(body) else {
        return bad_body();
    };
    let wanted = match body.get("location") {
        None | Some(Value::Null) => None,
        Some(Value::String(path)) => Some(path.clone()),
        Some(_) => return bad_body(),
    };
    let (data_home, extensions) = (
        shared.options.library.data_home.clone(),
        shared.options.library.extensions.clone(),
    );
    if registry.is_added(store)
        && let Err(error) = super::store_ops::prepare_folder(
            &shared.options.library,
            &registry,
            store,
            wanted.as_deref().map(std::path::PathBuf::from),
        )
        .await
    {
        mygs_library::log::line("jobs", &format!("download folder not made: {error:#}"));
        return refused(409, "install-refused", "The location is unavailable");
    }
    let folder = match blocking({
        let store = store.to_owned();
        move || {
            choose(&data_home, wanted.as_deref(), || {
                super::game_folders::games_folder(&extensions, &store)
            })
        }
    })
    .await
    {
        Ok(folder) => folder,
        Err(reply) => return reply,
    };
    if !registry.is_added(store) {
        return refused(
            409,
            "install-refused",
            &super::store_content::not_added().message,
        );
    }
    let request = InstallRequest {
        game: id.into(),
        action: JobAction::Download,
        location: folder,
        languages: vec![],
        platform: None,
        source: None,
    };
    match super::store_ops::queue(shared.stores.registry(), registry, store, request, None).await {
        // Paired devices never get host paths: the job id only.
        Ok(job) => WireReply::json(200, &json!({"id": job.id})),
        Err(error) => {
            let reply = super::store_ops::reply(Err(error));
            refused(
                409,
                "install-refused",
                super::errors::reply_message(&reply).unwrap_or(""),
            )
        }
    }
}

async fn uninstall(
    shared: &Arc<Shared>,
    client: &TrustedClient,
    body: &Map<String, Value>,
) -> WireReply {
    if let Some(reply) = remote_off(shared, false) {
        return reply;
    }
    if body
        .keys()
        .any(|key| !matches!(key.as_str(), "store" | "id"))
    {
        return bad_body();
    }
    let registry = match shared.stores.store_registry() {
        Ok(registry) => registry,
        Err(error) => return refused(503, "stores-unavailable", &format!("{error:#}")),
    };
    let store = match body.get("store").and_then(Value::as_str) {
        Some(store) if registry.policy(store).is_ok() => store,
        _ => return bad_body(),
    };
    let Some(id) = job_id(body) else {
        return bad_body();
    };
    let request = Map::from_iter([
        ("store".to_owned(), json!(store)),
        ("game".to_owned(), json!(id)),
    ]);
    let reply = super::store_ops::uninstall_for(shared, &request, Some(client.id.clone())).await;
    if reply["ok"] != true {
        // The typed code (`not-installed`, `game-running`, `busy`, ...) so the device words it.
        return refused(
            409,
            reply["error"]["code"]
                .as_str()
                .unwrap_or("uninstall-refused"),
            super::errors::reply_message(&reply).unwrap_or(""),
        );
    }
    match reply["result"]["id"].as_str() {
        Some(job) => WireReply::json(200, &json!({"id": job})),
        None => WireReply::error(500, "internal"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn off(ini: &str, install: bool) -> Option<WireReply> {
        refusal_if_off(&Ok(super::super::prefs::Preferences::parse(ini)), install)
    }

    fn record(
        kind: mygs_downloads::JobKind,
        phase: mygs_downloads::JobPhase,
        payload: Value,
    ) -> mygs_downloads::JobRecord {
        serde_json::from_value(
            json!({"id": "j", "kind": kind, "store": "s", "game_id": null,
            "title": null, "cover": null, "created": 1, "updated": 1, "order": 1, "phase": phase,
            "status": "", "progress": mygs_downloads::Progress::default(), "last_error": null,
            "history": [], "payload": payload}),
        )
        .unwrap()
    }

    /// Every kind in every phase: what a paired device may resume and pause.
    #[test]
    fn a_paired_device_goes_on_only_with_what_the_table_names() {
        use mygs_downloads::{ErrorCategory, JobKind, JobPhase};
        let phases = [
            JobPhase::Queued,
            JobPhase::Running,
            JobPhase::PausedByUser,
            JobPhase::PausedWhilePlaying,
            JobPhase::WaitingRetry {
                at: 1,
                reason: String::new(),
            },
            JobPhase::NeedsOwner {
                category: ErrorCategory::Conflict,
                fix: String::new(),
            },
            JobPhase::Completed,
            JobPhase::Failed,
            JobPhase::Cancelled,
        ];
        let (install, remove) = (Paired::Switch(true), Paired::Switch(false));
        // kind, resume under way, retry once failed, retry once cancelled, pause under way
        let table = [
            (
                JobKind::ExtensionInstall,
                Paired::No,
                Paired::No,
                Paired::No,
                Paired::No,
            ),
            (JobKind::Download, install, install, install, Paired::Yes),
            (JobKind::Update, install, install, install, Paired::Yes),
            (
                JobKind::Uninstall,
                remove,
                Paired::No,
                Paired::No,
                Paired::Yes,
            ),
            (
                JobKind::ToolInstall,
                install,
                Paired::No,
                Paired::No,
                Paired::Yes,
            ),
            (
                JobKind::Import,
                install,
                Paired::No,
                Paired::No,
                Paired::Yes,
            ),
            (JobKind::Move, install, Paired::No, Paired::No, Paired::Yes),
            (
                JobKind::Verify,
                install,
                Paired::No,
                Paired::No,
                Paired::Yes,
            ),
            (
                JobKind::Repair,
                install,
                Paired::No,
                Paired::No,
                Paired::Yes,
            ),
            (
                JobKind::CloudUpload,
                Paired::Yes,
                Paired::Yes,
                Paired::No,
                Paired::Yes,
            ),
            (
                JobKind::Extension,
                Paired::Yes,
                Paired::Yes,
                Paired::Yes,
                Paired::Yes,
            ),
        ];
        for (kind, under_way, failed, cancelled, pause) in table {
            for phase in &phases {
                let job = record(kind, phase.clone(), json!({}));
                let wanted = match phase {
                    JobPhase::Failed | JobPhase::Completed => failed,
                    JobPhase::Cancelled => cancelled,
                    _ => under_way,
                };
                assert_eq!(paired_may(&job, true), wanted, "{kind:?} {phase:?}");
                if !phase.finished() {
                    assert_eq!(paired_may(&job, false), pause, "pause {kind:?} {phase:?}");
                }
                if kind != JobKind::Extension {
                    let may = json!({
                        "resume": wanted != Paired::No && *phase != JobPhase::Completed,
                        "pause": pause != Paired::No && !phase.finished(),
                    });
                    assert_eq!(paired_actions(&job, false), may, "{kind:?} {phase:?}");
                }
                // One an accepted question started follows the install switch. Only an
                // extension's own job carries that.
                let asked = record(kind, phase.clone(), json!({"ask": "q"}));
                let wanted = match kind {
                    JobKind::Extension => install,
                    _ => wanted,
                };
                assert_eq!(paired_may(&asked, true), wanted, "asked {kind:?} {phase:?}");
            }
        }
    }

    #[test]
    fn an_extension_jobs_row_says_what_the_page_rules_allow() {
        use mygs_downloads::{JobKind, JobPhase};
        let may = |phase, game: Option<&str>, resumable: bool, started_by_paired| {
            let mut job = record(JobKind::Extension, phase, json!({}));
            job.extension = serde_json::from_value(json!({"item": "i", "label": "l", "steps": [],
                "admission": {"blocks_launch": false, "pauses_while_playing": false,
                    "runs_while_playing": false, "counts_against_downloads": false},
                "notify": {"completed": false, "failed": false}, "changes_software": false,
                "resumable": resumable, "cleanup": false, "game": game}))
            .unwrap();
            let may = paired_actions(&job, started_by_paired);
            (may["resume"] == true, may["pause"] == true)
        };
        let game = Some("g");
        // Under way: resumed only when a paired device started it, paused only when resumable.
        assert_eq!(may(JobPhase::Running, game, true, true), (true, true));
        assert_eq!(may(JobPhase::Running, game, true, false), (false, true));
        assert_eq!(may(JobPhase::Running, game, false, true), (true, false));
        // Ended: a new plan, for a game's job only.
        assert_eq!(may(JobPhase::Failed, game, true, false), (true, false));
        assert_eq!(may(JobPhase::Failed, None, true, true), (false, false));
        assert_eq!(may(JobPhase::Completed, game, true, true), (false, false));
    }

    #[test]
    fn unreadable_prefs_refuse_both() {
        let broken = Err(anyhow::anyhow!("unreadable"));
        assert!(refusal_if_off(&broken, true).is_some());
        assert!(refusal_if_off(&broken, false).is_some());
    }

    fn code(reply: &WireReply) -> String {
        serde_json::from_slice::<Value>(&reply.body).unwrap()["error"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn install_refused_when_remote_install_is_off() {
        let reply = off("[host]\nremote_install=false\n", true).unwrap();
        assert_eq!(reply.status, 403);
        assert_eq!(code(&reply), "remote-install-off");
        assert!(off("[host]\nremote_install=false\n", false).is_none());
    }

    #[test]
    fn uninstall_refused_when_remote_uninstall_is_off() {
        let reply = off("[host]\nremote_uninstall=false\n", false).unwrap();
        assert_eq!(reply.status, 403);
        assert_eq!(code(&reply), "remote-uninstall-off");
        assert!(off("[host]\nremote_uninstall=false\n", true).is_none());
    }

    #[test]
    fn install_allowed_by_default() {
        assert!(off("", true).is_none() && off("", false).is_none());
    }

    #[test]
    fn messages_that_name_a_path_are_replaced() {
        let body = |reply: WireReply| serde_json::from_slice::<Value>(&reply.body).unwrap();
        assert_eq!(
            body(refused(409, "x", "Cannot open /home/owner/.local/x"))["message"],
            "The host could not do that"
        );
        assert_eq!(
            body(refused(
                409,
                "x",
                "This game already has an active download"
            ))["message"],
            "This game already has an active download"
        );
    }

    #[test]
    fn a_location_is_the_hosts_entry_not_the_clients_text() {
        use super::super::locations::{Location, Locations};

        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let games = dir.path().join("games");
        std::fs::create_dir_all(mygs_library::layout::data(&data)).unwrap();
        std::fs::create_dir_all(&games).unwrap();
        // No locations file: only the store default is possible.
        assert!(matches!(choose(&data, None, || "Steam".into()), Ok(None)));
        assert!(choose(&data, games.to_str(), || "Steam".into()).is_err());
        Locations {
            entries: vec![Location {
                path: games.clone(),
                default: true,
            }],
            ..Default::default()
        }
        .save(&mygs_library::layout::data(&data).join("locations.json"))
        .unwrap();
        // A link to the location names the same entry; the host's path is used.
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&games, &link).unwrap();
        for wanted in [games.to_str().unwrap(), link.to_str().unwrap()] {
            match choose(&data, Some(wanted), || "Epic Games".into()) {
                Ok(Some(store_dir)) => {
                    assert_eq!(store_dir, games.join("Epic Games"));
                    assert!(store_dir.is_dir());
                }
                _ => panic!("location refused: {wanted}"),
            }
        }
        assert!(choose(&data, Some("/etc"), || "Epic Games".into()).is_err());
        assert!(choose(&data, Some("games"), || "Epic Games".into()).is_err());
        assert!(matches!(choose(&data, None, || "Steam".into()), Ok(None)));
    }
}
