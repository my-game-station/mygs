//! `progress.*` control kinds. The logic is in `operations::progress`.
use super::{Shared, blocking};
use crate::operations::progress::{self, Backups, Context};
use anyhow::{Context as _, Result};
use mygs_library::progress::Store;
use serde_json::{Map, Value, json};
use std::sync::Arc;

fn config_root(shared: &Shared) -> Result<&std::path::Path> {
    shared
        .options
        .library
        .local_games
        .parent()
        .filter(|path| path.is_absolute())
        .context("Host configuration root is unavailable")
}

/// Paths come from the host's configured roots (`<config>/mygs`, `<data>`).
pub fn context(shared: &Shared) -> Result<Context> {
    let config = config_root(shared)?.to_path_buf();
    let data = mygs_library::layout::data(&shared.options.library.data_home);
    Ok(Context {
        progress: Store::at(config.join("progress")),
        backups: Backups::at(data.join("progress-backups")),
        compatibility: config.clone(),
        environments: mygs_runners::EnvironmentStore::new(config.clone(), data),
        cloud_journal: config.join("steam/cloud-journal"),
        real: progress::real_roots()?,
    })
}

pub(super) fn hold_for_restore(
    shared: &Arc<Shared>,
) -> Result<Vec<mygs_library::exclusive_lock::ExclusiveLock>> {
    let state = shared.run_state();
    anyhow::ensure!(state.game.is_none() && !state.pc_busy, "A game is running");
    super::operations::hold_admission(shared)
}

pub async fn handle(shared: &Arc<Shared>, kind: &str, request: &Map<String, Value>) -> Value {
    run(shared, kind, request, |shared, kind, request| {
        let context = context(shared)?;
        progress::handle(&context, kind, request)
    })
    .await
}

/// Runs `work` on a blocking thread; a restore keeps host admission until `work` returns.
async fn run(
    shared: &Arc<Shared>,
    kind: &str,
    request: &Map<String, Value>,
    work: impl FnOnce(&Arc<Shared>, &str, &Map<String, Value>) -> Result<Value> + Send + 'static,
) -> Value {
    // A restore holds host admission until it returns, so no launch starts while it swaps files.
    let admission = if kind == "progress.backups.restore" {
        match hold_for_restore(shared) {
            Ok(locks) => Some(locks),
            Err(error) => {
                mygs_library::log::line(
                    "progress",
                    &format!("MyGS progress: restore refused: {error:#}"),
                );
                return json!({"ok": false, "error": "Close the game before restoring its saves"});
            }
        }
    } else {
        None
    };
    let (shared, kind, request) = (shared.clone(), kind.to_owned(), request.clone());
    let result = blocking(move || {
        let _admission = admission;
        work(&shared, &kind, &request)
    })
    .await;
    result.unwrap_or_else(|error| json!({"ok": false, "error": format!("{error:#}")}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_restore_holds_host_admission_so_launches_wait() {
        use super::super::local::lifetime_lock_held;
        use super::super::store_ops::tests::{page_host_for, with_workers};
        let fixture = with_workers(Default::default(), false, false);
        let shared = page_host_for(&fixture).await;
        let request = json!({"gameId": "fixture", "backupId": "b"});
        let request = request.as_object().unwrap();
        // Launch admission refuses while the lifetime lock is held: it is held for the whole
        // restore and released after it.
        let probe = |shared: &Arc<Shared>, _: &str, _: &Map<String, Value>| {
            Ok(json!({"held": lifetime_lock_held(&shared.paths.lifetime_lock)}))
        };
        let restore = run(&shared, "progress.backups.restore", request, probe).await;
        assert_eq!(restore, json!({"held": true}));
        assert!(!lifetime_lock_held(&shared.paths.lifetime_lock));
        let list = run(&shared, "progress.backups.list", request, probe).await;
        assert_eq!(list, json!({"held": false}));
        // A restore while admission is already held is refused.
        let held = hold_for_restore(&shared).unwrap();
        let refused = run(&shared, "progress.backups.restore", request, probe).await;
        assert_eq!(
            refused,
            json!({"ok": false, "error": "Close the game before restoring its saves"})
        );
        drop(held);
    }
}
