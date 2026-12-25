//! Protocol 3 extension game jobs around the shared extension job runner (`extension_jobs`):
//! the free space check before a job is admitted, the build folder
//! a job writes into, and what happens when a job ends (the build record, then the
//! `job.finished` notice to the adapter).
use super::Shared;
use super::locations;
use crate::host_library::{PageOf, PlannedJob, Refusal, game_builds};
use mygs_downloads::JobRecord;
use mygs_store_contract::codes;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

/// Room left free beyond what a job says it writes, as for compatibility tool moves.
const SPACE_MARGIN: u64 = 512 * 1024 * 1024;

/// The folder a build, rebuild or update job writes into: its typed `location`. Only a build
/// folder is given to these jobs (an update of a game without a build gets none).
pub(super) fn build_dir(params: &Value) -> Option<PathBuf> {
    matches!(
        params["action"].as_str(),
        Some("build" | "rebuild" | "update")
    )
    .then(|| params["location"].as_str().map(PathBuf::from))
    .flatten()
}

/// The stored job's typed parameters (`JobPlanParams.params`).
pub(super) fn params(record: &JobRecord) -> &Value {
    &record.payload["params"]["params"]
}

/// Refuse a job whose folder cannot hold what it says it writes, before it is admitted. The
/// empty folder made for it goes again.
pub(super) fn check_space(planned: &PlannedJob) -> Result<(), Refusal> {
    let Some(dir) = build_dir(&Value::Object(planned.request.params.clone())) else {
        return Ok(());
    };
    let need = planned.plan.space.unwrap_or(0).saturating_add(SPACE_MARGIN);
    match locations::free_space(&dir) {
        Ok(free) if free < need => {
            let _ = std::fs::remove_dir(&dir);
            Err(Refusal::new(
                409,
                codes::STORAGE_FULL,
                "The game location has not enough free space.",
            ))
        }
        _ => Ok(()),
    }
}

/// After a protocol 3 game job: the build record follows the outcome (a completed build goes
/// on trial, a failed or cancelled one is removed, Clean removes every build), then the adapter
/// hears `job.finished`. The caller reloads the library after this.
pub(super) async fn finished(shared: &Arc<Shared>, record: &JobRecord, outcome: &'static str) {
    let Some(job) = record.extension.as_ref() else {
        return;
    };
    let typed = params(record).clone();
    if let (Some(action), Some(game_id)) = (typed["action"].as_str(), job.game.clone())
        && let Err(error) = follow_builds(shared, game_id, action.to_owned(), &typed, outcome).await
    {
        mygs_library::log::line(
            "jobs",
            &format!(
                "MyGS job {}: build record not updated: {error:#}",
                record.id
            ),
        );
    }
    let of = job
        .game
        .as_deref()
        .map_or(PageOf::Extension(&record.store), PageOf::Game);
    let Some(target) = shared.library.target(of).await.ok().filter(|t| !t.disabled) else {
        return;
    };
    let _hold = target.supervisor.hold();
    if target
        .supervisor
        .hello()
        .await
        .is_ok_and(|hello| hello.protocol >= 3)
    {
        let notice = json!({"job": job.item, "game": target.game, "outcome": outcome});
        if let Err(error) = target.supervisor.call("job.finished", notice).await {
            mygs_library::log::line(
                "jobs",
                &format!(
                    "MyGS job {}: job.finished not delivered: {error:#}",
                    record.id
                ),
            );
        }
    }
}

async fn follow_builds(
    shared: &Arc<Shared>,
    game: String,
    action: String,
    typed: &Value,
    outcome: &'static str,
) -> anyhow::Result<()> {
    let config = shared.stores.root().to_owned();
    let dir = build_dir(typed);
    super::blocking(move || {
        let now = game_builds::unix_now();
        let mut removed = Vec::new();
        let settings = mygs_runners::update_game_settings(&config, &game, |settings| {
            let record = settings.builds.get_or_insert_default();
            match (outcome, action.as_str(), &dir) {
                ("completed", _, Some(dir)) => {
                    let id = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                    game_builds::completed(record, id.to_owned(), now);
                }
                (_, _, Some(dir)) => removed.push(dir.clone()),
                ("completed", "clean", None) => {
                    game_builds::clean(record, now);
                    if let Some(folder) = &record.folder {
                        removed.extend(record.retired.keys().map(|id| folder.join(id)));
                    }
                    record.retired.clear();
                    record.kept_after_failure.clear();
                }
                _ => {}
            }
            Ok(())
        })?;
        let record = settings.builds.unwrap_or_default();
        for dir in removed {
            game_builds::discard(&record, &dir, &game_builds::NEVER);
        }
        Ok(())
    })
    .await
}
