//! A streamed launch of a game whose store has an update: the update job MyGS applies
//! runs first, queued as for a local Update and play, and the stream process follows it here.
use super::Shared;
use super::update_play::{Step, step, store_update};
use mygs_store_contract::JobProgress;
use serde_json::{Value, json};
use std::sync::Arc;

/// Queues the store's update of `game` before every other job. `None` when there is none,
/// or the store's client applies it (the launch then waits for it after the game starts).
pub(super) async fn start(shared: &Arc<Shared>, game: &str) -> Option<String> {
    let (store, id) = store_update(shared, game).await?;
    shared
        .stores
        .update_first(&store, &id)
        .await
        .inspect_err(|error| {
            mygs_library::log::line("launch", &format!("streamed update not queued: {error:#}"))
        })
        .ok()
        .flatten()
}

/// The job for the stream process: its `progress` while it runs, `done`, or `failed`. The
/// reason stays in the host log: paired devices get no raw errors.
pub(super) fn job(shared: &Shared, job: &str) -> Value {
    let record = shared.stores.registry().get(job);
    match step(record.as_ref()) {
        Step::Wait => {
            let p = record.map(|r| r.progress).unwrap_or_default();
            let progress = JobProgress {
                done: p.done,
                total: p.total,
                fraction: p.fraction,
                bytes_per_second: p.bytes_per_second,
                eta_seconds: p.eta_seconds,
                step: None,
            };
            json!({"progress": progress})
        }
        Step::Play => json!({"done": true}),
        Step::Failed(reason) => {
            mygs_library::log::line("launch", &format!("streamed update failed: {reason}"));
            json!({"failed": true})
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_daemon::store_ops::tests::{page_host_for, registered_host};
    use mygs_store_contract::testing::TestStore;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_streamed_launch_queues_the_update_first_and_follows_its_job() {
        let fixture = registered_host(Box::new(TestStore::new()), Default::default(), false, false);
        let shared = page_host_for(&fixture).await;
        shared.library.ensure_loaded().await;
        let games = shared.library.0.lock().await.games();
        let id = |source_id: &str| {
            games
                .iter()
                .find(|g| g.source_id == source_id)
                .unwrap()
                .id
                .clone()
        };
        // Up to date: no job, the launch goes on.
        assert_eq!(start(&shared, &id("beta")).await, None);
        let job_id = start(&shared, &id("gamma")).await.unwrap();
        assert_eq!(shared.stores.registry().list()[0].id, job_id);
        assert!(job(&shared, &job_id).get("progress").is_some());
        // A cancelled or lost update refuses the launch without its reason.
        shared
            .stores
            .registry()
            .cancel(&job_id, false)
            .await
            .unwrap();
        assert_eq!(job(&shared, &job_id), json!({"failed": true}));
        assert_eq!(job(&shared, "gone"), json!({"failed": true}));
    }
}
