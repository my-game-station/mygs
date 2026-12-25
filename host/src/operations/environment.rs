// Owner actions on a game's Windows setup, and the recovery of its lease.
use anyhow::{Context, Result, ensure};
use mygs_runners::EnvironmentStore;
use serde_json::{Value, json};

fn id<'a>(p: &'a Value, key: &str) -> Result<&'a str> {
    let value = p[key].as_str().context("Choose an environment operation")?;
    ensure!(
        !value.is_empty()
            && value.len() <= 100
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "Invalid environment identity"
    );
    Ok(value)
}
async fn ensure_environment_idle(
    context: &dyn super::OwnerContext,
    store: &EnvironmentStore,
    id: &str,
) -> Result<()> {
    context.idle().await?;
    let record = store.record(id)?;
    if record
        .adoption
        .as_ref()
        // Steam account binding of compatibility environments is Steam-only; no store contract part covers it.
        .is_some_and(|adoption| adoption.source == "steam")
        || mygs_store_steam::environment_account::has_binding(
            &mygs_store_steam::default_root()?,
            id,
        )?
    {
        ensure!(
            context.steam_quiescent().await?,
            "Wait for Steam progress cleanup before managing this environment"
        );
    }
    Ok(())
}
/// `EnvironmentStore::recover_dead_game` with one log line; never fails. A lease that is kept
/// (the host is not drained, so a game may still run) keeps refusing as before.
pub(crate) fn recover_dead_game<G>(
    store: &EnvironmentStore,
    id: &str,
    hold_admission: impl FnOnce() -> Result<G>,
) {
    let outcome = match store.recover_dead_game(id, hold_admission) {
        Ok(false) => return,
        Ok(true) => "recovered, its owner is gone and the host is drained".to_owned(),
        Err(error) => format!("kept: {}", mygs_library::log::redact(&format!("{error:#}"))),
    };
    mygs_library::log::line(
        "environments",
        &format!("environment={id} game lease {outcome}"),
    );
}
/// The compatibility tool change (`prepare_for_launch`) that stopped before it finished: its
/// host died, or it failed after it had begun to apply.
fn stopped_tool_change(record: &mygs_runners::EnvironmentRecord) -> Option<&str> {
    let operation = record.prepared_migration.as_deref()?;
    let failed = record.profile.state == mygs_runners::EnvironmentState::RecoveryRequired;
    match &record.lease {
        Some(lease) => {
            lease.operation == mygs_runners::EnvironmentOperation::Migration
                && lease.operation_id == operation
                && lease
                    .owner
                    .as_ref()
                    .map_or(failed, |owner| owner.is_alive().is_ok_and(|alive| !alive))
        }
        None => failed && record.migration.as_ref().is_some_and(|m| m.id == operation),
    }
    .then_some(operation)
}
/// Back to the tool from before the change, saves untouched; the next Play prepares it again.
fn recover_tool_change(store: &EnvironmentStore, id: &str, operation: &str) {
    let outcome = match store.recover_runner(id, operation) {
        Ok(()) => "undone, it had stopped".to_owned(),
        Err(error) => format!("kept: {}", mygs_library::log::redact(&format!("{error:#}"))),
    };
    mygs_library::log::line(
        "environments",
        &format!("environment={id} tool change {outcome}"),
    );
}
/// Recovery of every environment a dead game or a stopped tool change holds: at host start and
/// before a Play.
pub(crate) fn recover_dead_games<G>(
    store: &EnvironmentStore,
    hold_admission: &dyn Fn() -> Result<G>,
) {
    match store.list() {
        Ok(records) => {
            for record in &records {
                let id = &record.profile.id;
                if let Some(operation) = stopped_tool_change(record) {
                    recover_tool_change(store, id, operation);
                } else if record.lease.is_some() {
                    recover_dead_game(store, id, hold_admission);
                }
            }
        }
        Err(error) => mygs_library::log::line(
            "environments",
            &format!(
                "game lease recovery skipped: {}",
                mygs_library::log::redact(&format!("{error:#}"))
            ),
        ),
    }
}
/// Reset Windows setup: refused while the game plays, a tool change runs, or the game
/// itself is installed inside the setup (the reset would delete it).
async fn reset(
    context: &dyn super::OwnerContext,
    store: EnvironmentStore,
    environment: String,
) -> Result<()> {
    ensure_environment_idle(context, &store, &environment).await?;
    ensure!(
        !context.installed_inside(&store.load(&environment)?.prefix)?,
        "This game is installed inside its Windows setup"
    );
    let _ownership = context.hold_admission()?;
    tokio::task::spawn_blocking(move || store.reset(&environment)).await?
}
pub async fn dispatch(
    context: &dyn super::OwnerContext,
    operation: &str,
    p: &Value,
) -> Result<Value> {
    ensure!(
        p.get("hostId").is_none_or(|v| v == "local"),
        "Manage Windows environments on their host"
    );
    ensure!(
        operation == "compatibility.environment.reset",
        "Unknown environment action"
    );
    let environment = id(p, "environmentId")?.to_owned();
    ensure!(p["confirmed"] == true, "Confirm Reset Windows setup");
    reset(context, EnvironmentStore::from_home()?, environment).await?;
    Ok(json!({"ok":true}))
}
#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;
    use mygs_runners::CompatibilityConfig;
    use std::sync::atomic::{AtomicBool, Ordering};
    #[tokio::test]
    async fn steam_prefix_mutations_require_source_quiescence_before_any_native_play() {
        struct ContextFixture(std::sync::atomic::AtomicUsize, AtomicBool);
        impl super::super::OwnerContext for ContextFixture {
            fn launches(&self) -> std::sync::Arc<crate::operations::cloud::Launches> {
                std::sync::Arc::default()
            }
            fn verified_steam_account(&self) -> super::super::OwnerFuture<'_, String> {
                Box::pin(async { bail!("No fixture account") })
            }
            fn idle(&self) -> super::super::OwnerFuture<'_, ()> {
                Box::pin(async { Ok(()) })
            }
            fn hold_admission(&self) -> Result<Vec<mygs_library::exclusive_lock::ExclusiveLock>> {
                Ok(vec![])
            }
            fn steam_quiescent(&self) -> super::super::OwnerFuture<'_, bool> {
                self.0.fetch_add(1, Ordering::AcqRel);
                Box::pin(async { Ok(self.1.load(Ordering::Acquire)) })
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let prefix = temp.path().join("prefix");
        std::fs::create_dir(&prefix).unwrap();
        store
            .adopt(
                mygs_runners::EnvironmentProfile {
                    id: "steam-env".into(),
                    name: None,
                    prefix,
                    architecture: mygs_runners::WindowsArch::Win64,
                    components: Default::default(),
                    state: mygs_runners::EnvironmentState::Ready,
                },
                "steam",
                "123",
            )
            .unwrap();
        let context = ContextFixture(
            std::sync::atomic::AtomicUsize::new(0),
            AtomicBool::new(true),
        );
        ensure_environment_idle(&context, &store, "steam-env")
            .await
            .unwrap();
        assert_eq!(
            context.0.load(Ordering::Acquire),
            1,
            "No-core readiness still needs an explicit source proof"
        );
        store
            .acquire(
                "steam-env",
                "owned-game",
                mygs_runners::EnvironmentOperation::Game,
            )
            .unwrap();
        context.1.store(false, Ordering::Release);
        assert!(
            ensure_environment_idle(&context, &store, "steam-env")
                .await
                .is_err()
        );
        assert_eq!(context.0.load(Ordering::Acquire), 2);
    }
    #[tokio::test]
    async fn reset_waits_for_the_game_and_keeps_a_game_installed_inside() {
        struct Fixture(AtomicBool, AtomicBool);
        impl super::super::OwnerContext for Fixture {
            fn launches(&self) -> std::sync::Arc<crate::operations::cloud::Launches> {
                std::sync::Arc::default()
            }
            fn verified_steam_account(&self) -> super::super::OwnerFuture<'_, String> {
                Box::pin(async { bail!("No fixture account") })
            }
            fn idle(&self) -> super::super::OwnerFuture<'_, ()> {
                let playing = self.0.load(Ordering::Acquire);
                Box::pin(async move {
                    ensure!(!playing, "Stop the game");
                    Ok(())
                })
            }
            fn hold_admission(&self) -> Result<Vec<mygs_library::exclusive_lock::ExclusiveLock>> {
                Ok(vec![])
            }
            fn steam_quiescent(&self) -> super::super::OwnerFuture<'_, bool> {
                Box::pin(async { Ok(true) })
            }
            fn installed_inside(&self, _prefix: &std::path::Path) -> Result<bool> {
                Ok(self.1.load(Ordering::Acquire))
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let prefix = store
            .create("game-r", mygs_runners::WindowsArch::Win64)
            .unwrap()
            .prefix;
        let save = prefix.join("drive_c/users/steamuser/AppData/slot.sav");
        std::fs::create_dir_all(save.parent().unwrap()).unwrap();
        std::fs::write(&save, b"progress").unwrap();
        std::fs::write(prefix.join("user.reg"), b"old").unwrap();
        let context = Fixture(AtomicBool::new(true), AtomicBool::new(true));
        let run = || reset(&context, store.clone(), "game-r".into());
        assert!(run().await.is_err(), "a running game refuses");
        context.0.store(false, Ordering::Release);
        assert!(run().await.is_err(), "a game installed inside refuses");
        assert!(prefix.join("user.reg").exists());
        context.1.store(false, Ordering::Release);
        run().await.unwrap();
        assert!(!prefix.join("user.reg").exists());
        assert_eq!(std::fs::read(&save).unwrap(), b"progress");
    }
    #[tokio::test]
    async fn paired_hosts_cannot_reset_environments() {
        assert!(
            dispatch(
                &super::super::DeniedContext,
                "compatibility.environment.reset",
                &json!({"hostId":"remote","environmentId":"x","confirmed":true})
            )
            .await
            .unwrap_err()
            .to_string()
            .contains("their host")
        );
    }
    #[test]
    fn identities_cannot_escape_the_registry() {
        for value in ["", "../x", "/tmp/x", "x/y", "x\0y"] {
            assert!(id(&json!({"environmentId":value}), "environmentId").is_err());
        }
    }
    #[test]
    fn dead_owner_game_leases_are_recovered_at_start_and_prepare_only_when_drained() {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let mut owners = vec![];
        for id in ["start", "prepare", "running"] {
            store.create(id, mygs_runners::WindowsArch::Win64).unwrap();
            store
                .acquire(id, "left", mygs_runners::EnvironmentOperation::Game)
                .unwrap();
            let mut owner = std::process::Command::new("/bin/sleep")
                .arg("15")
                .spawn()
                .unwrap();
            store
                .handoff_game(
                    id,
                    "left",
                    mygs_runners::EnvironmentLeaseOwner::for_pid(owner.id()).unwrap(),
                )
                .unwrap();
            owner.kill().unwrap();
            owner.wait().unwrap();
            owners.push(owner);
        }
        let leased = |id| store.record(id).unwrap().lease.is_some();
        // A game still holding the host: the drained proof fails, every lease stays and refuses.
        recover_dead_games(&store, &|| -> Result<()> {
            bail!("A game already owns this host")
        });
        assert!(leased("start") && leased("prepare") && leased("running"));
        let error = store
            .acquire("running", "next", mygs_runners::EnvironmentOperation::Game)
            .unwrap_err();
        assert!(error.to_string().contains("in use"), "{error}");
        // Prepare's attempt touches its own environment only.
        recover_dead_game(&store, "prepare", || Ok(()));
        assert!(!leased("prepare") && leased("start"));
        // The start (and Play) pass once the host is drained.
        recover_dead_games(&store, &|| Ok(()));
        assert!(!leased("start") && !leased("running"));
    }
    #[test]
    fn a_tool_change_whose_host_died_is_undone_and_the_next_launch_prepares_it() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let tools = ["GE-Proton10-1", "GE-Proton10-2"].map(|name| {
            let path = temp.path().join(name).join("proton");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "fixture, never execute").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            path
        });
        let config = CompatibilityConfig {
            custom_runner_paths: tools.to_vec(),
            ..Default::default()
        };
        let catalogue = config.catalogue().unwrap();
        let [old, new] = tools.map(|path| catalogue.iter().find(|r| r.path == path).unwrap());
        let prefix = store
            .create("game", mygs_runners::WindowsArch::Win64)
            .unwrap()
            .prefix;
        store.bind_for_launch("game", old).unwrap();
        std::fs::write(prefix.join("slot.sav"), "progress").unwrap();
        // The host dies during the copy: nothing after this point runs.
        let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            store.prepare_for_launch("game", new, &config, &|| panic!("host died"))
        }));
        assert!(died.is_err());
        let lease = || store.record("game").unwrap().lease;
        recover_dead_games(&store, &|| Ok(()));
        assert!(lease().is_some(), "a live owner keeps its change");
        let path = temp.path().join("config/environments/game.json");
        let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        record["lease"]["owner"]["birthTicks"] = 1.into();
        std::fs::write(&path, record.to_string()).unwrap();
        assert!(
            store
                .prepare_for_launch("game", new, &config, &|| false)
                .is_err()
        );

        // The previous tool was removed since; that must not keep the setup locked.
        std::fs::remove_dir_all(old.path.parent().unwrap()).unwrap();
        // Another game running does not hold this back: no process of the change is left.
        recover_dead_games(&store, &|| -> Result<()> { bail!("host-busy") });
        assert!(lease().is_none());
        store
            .prepare_for_launch("game", new, &config, &|| false)
            .unwrap();
        store.check_runner("game", new).unwrap();
        assert_eq!(
            std::fs::read_to_string(prefix.join("slot.sav")).unwrap(),
            "progress"
        );
        // A change that failed while it was applied has no lease left; it is undone too.
        let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let operation = record["preparedMigration"].clone();
        record["profile"]["state"] = "recoveryRequired".into();
        record["migration"] =
            json!({"id": operation, "fromRunner": "previous", "toRunner": "selected"});
        std::fs::write(&path, record.to_string()).unwrap();
        recover_dead_games(&store, &|| Ok(()));
        store.load("game").unwrap().ensure_ready().unwrap();
    }
}
