//! Owner-only private control adapter for reusable game management services.
use super::{Shared, control, lock};
use crate::operations::{OwnerContext, OwnerFuture};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) struct HeadlessContext(pub(crate) Arc<Shared>);
impl OwnerContext for HeadlessContext {
    fn launches(&self) -> Arc<crate::operations::cloud::Launches> {
        super::lock(&self.0.admission).launches()
    }
    fn steam_quiescent(&self) -> OwnerFuture<'_, bool> {
        Box::pin(async {
            mygs_store_steam::session_coordinator::quiescent(&self.steam_root()?).await
        })
    }
    fn verified_steam_account(&self) -> OwnerFuture<'_, String> {
        Box::pin(async {
            mygs_store_steam::session_coordinator::verified_steam_account(&self.steam_root()?)
                .await?
                .context("Connect Steam before managing its game progress")
        })
    }
    fn steam_root(&self) -> Result<PathBuf> {
        Ok(self.0.stores.root().join("steam"))
    }
    fn installed_inside(&self, prefix: &Path) -> Result<bool> {
        let games = &self.0.options.library.local_games;
        Ok(mygs_library::local::load(games)?
            .iter()
            .any(|game| game.executable.starts_with(prefix) || game.cwd.starts_with(prefix)))
    }
    fn idle(&self) -> OwnerFuture<'_, ()> {
        Box::pin(async {
            let status = control::status(&self.0).await;
            ensure!(
                !self.0.local_running()
                    && status["stream_game_running"] != true
                    && status["local_game_preparing"] != true,
                "Stop the game before managing its progress"
            );
            Ok(())
        })
    }
    fn hold_admission(&self) -> Result<Vec<mygs_library::exclusive_lock::ExclusiveLock>> {
        let lifetime = &self.0.paths.lifetime_lock;
        let directory = lifetime
            .parent()
            .context("Missing host admission directory")?;
        let metadata = fs::symlink_metadata(directory)?;
        ensure!(
            metadata.is_dir()
                && !metadata.file_type().is_symlink()
                && metadata.uid() == unsafe { libc::geteuid() }
                && metadata.mode() & 0o077 == 0,
            "Host admission directory is not private"
        );
        let mut held = vec![];
        for path in [lifetime.with_extension("lock.launch"), lifetime.clone()] {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
                .open(path)?;
            let meta = file.metadata()?;
            ensure!(
                meta.is_file() && meta.uid() == unsafe { libc::geteuid() },
                "Invalid host operation barrier"
            );
            held.push(
                mygs_library::exclusive_lock::ExclusiveLock::try_new(file).map_err(|_| {
                    super::errors::host_busy("A game or another operation already owns this host")
                })?,
            );
        }
        // The kernel barrier rejects later launches. Refuse reservations that
        // reached admission immediately before the barrier was acquired as well.
        ensure!(
            lock(&self.0.admission).active_game().is_none()
                && !self.0.local.process_running()
                && !self.0.hosting.view().stream_game_running(),
            super::errors::host_busy("A game already owns this host")
        );
        Ok(held)
    }
}

pub async fn handle(shared: &Arc<Shared>, request: &Value) -> Value {
    let result = async {
        let operation = request["operation"]
            .as_str()
            .context("Choose a management operation")?;
        let payload = &request["payload"];
        // Steam-specific environment preparation.
        if operation == "steam.preparation" {
            ensure!(
                payload.get("hostId").is_none_or(|id| id == "local"),
                "Prepare Steam on its host"
            );
            let game = payload["gameId"].as_str().context("Choose a Steam game")?;
            return shared
                .library
                .0
                .lock()
                .await
                .steam_environment(game, shared.stores.root());
        }
        if operation == "host.preparation.recover" {
            ensure!(
                payload["confirmed"] == true,
                "Review and confirm preparation recovery"
            );
            let quiet = mygs_store_steam::session_coordinator::cleanup_proven(
                &shared.stores.root().join("steam"),
            )
            .await?;
            // Taken before the admission lock: the local launcher's lock is a leaf.
            let running = shared.local.process_running();
            let recovered = lock(&shared.admission).recover_dead_preparation(quiet, running)?;
            return Ok(json!({"recovered":recovered}));
        }
        let context: Arc<dyn OwnerContext> = Arc::new(HeadlessContext(shared.clone()));
        if operation.starts_with("compatibility.environment.") {
            crate::operations::environment::dispatch(context.as_ref(), operation, payload).await
        } else if operation.starts_with("steam.native-saves.") {
            crate::operations::native_saves::dispatch(context, operation, payload).await
        } else {
            anyhow::bail!("Unknown owner management operation")
        }
    }
    .await;
    match result {
        Ok(value) => json!({"ok":true,"result":value}),
        Err(error) => super::errors::failure(&error),
    }
}

pub(crate) fn hold_admission(
    shared: &Arc<Shared>,
) -> Result<Vec<mygs_library::exclusive_lock::ExclusiveLock>> {
    HeadlessContext(shared.clone()).hold_admission()
}

/// Game leases whose owner died, recovered when the host is drained: at host
/// start and before each Play. Logs per environment and never fails.
pub(crate) async fn recover_dead_game_leases(shared: &Arc<Shared>) {
    let shared = shared.clone();
    super::blocking(move || match mygs_runners::EnvironmentStore::from_home() {
        Ok(store) => {
            crate::operations::environment::recover_dead_games(&store, &|| hold_admission(&shared))
        }
        Err(error) => mygs_library::log::line(
            "environments",
            &format!(
                "game lease recovery skipped: {}",
                mygs_library::log::redact(&format!("{error:#}"))
            ),
        ),
    })
    .await
}
