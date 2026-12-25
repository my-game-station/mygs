//! A registered Windows environment stays exclusive until its owned processes stop.
use anyhow::{Context, Result, ensure};
use mygs_runners::{EnvironmentOperation, EnvironmentStore};
use std::{collections::BTreeMap, path::Path};

pub(crate) struct GameEnvironmentLease {
    store: EnvironmentStore,
    environment_id: String,
    operation_id: String,
    started: bool,
    released: bool,
    /// This acquire moved saves of an earlier uninstall into the setup, all or a part.
    pub(crate) saves_returned: bool,
}

impl GameEnvironmentLease {
    pub(crate) fn acquire_for_game(
        env: &BTreeMap<String, String>,
        operation_id: &str,
        game_id: &str,
    ) -> Result<Option<Self>> {
        if !env.contains_key("MYGS_ENVIRONMENT_ID") {
            ensure!(
                !env.contains_key("MYGS_INSTALLER_SESSION"),
                "Installer environment identity is missing"
            );
            return Ok(None);
        }
        Self::acquire_for_game_in(EnvironmentStore::from_home()?, env, operation_id, game_id)
    }

    fn acquire_for_game_in(
        store: EnvironmentStore,
        env: &BTreeMap<String, String>,
        operation_id: &str,
        game_id: &str,
    ) -> Result<Option<Self>> {
        let id = env
            .get("MYGS_ENVIRONMENT_ID")
            .context("Windows environment identity is missing")?;
        validate_prefix(&store.record(id)?.profile, env)?;
        if !env.contains_key("MYGS_INSTALLER_SESSION") {
            store.bind_launch_environment_for_game(id, env, game_id)?;
        }
        let mut lease = Self::acquire_in(store, env, operation_id)?;
        if let Some(lease) = &mut lease {
            lease.saves_returned = restore_kept_saves(&lease.store, id, game_id, env);
        }
        Ok(lease)
    }

    fn acquire_in(
        store: EnvironmentStore,
        env: &BTreeMap<String, String>,
        operation_id: &str,
    ) -> Result<Option<Self>> {
        let id = env
            .get("MYGS_ENVIRONMENT_ID")
            .context("Windows environment identity is missing")?;
        let record = store.record(id)?;
        record.profile.ensure_ready()?;
        validate_prefix(&record.profile, env)?;
        if let Some(installer) = env.get("MYGS_INSTALLER_SESSION") {
            ensure!(
                record
                    .lease
                    .as_ref()
                    .is_some_and(|lease| lease.operation == EnvironmentOperation::Installer
                        && lease.operation_id == *installer),
                "Installer environment ownership was lost"
            );
            return Ok(None);
        }
        let binding: mygs_runners::RunnerBinding = serde_json::from_str(
            env.get("MYGS_RUNNER_BINDING")
                .context("Windows launch is missing its resolved runner binding")?,
        )?;
        store.acquire_bound_operation(id, operation_id, EnvironmentOperation::Game, &binding)?;
        Ok(Some(Self {
            store,
            environment_id: id.clone(),
            operation_id: operation_id.into(),
            started: false,
            released: false,
            saves_returned: false,
        }))
    }

    pub(crate) fn started(&mut self) {
        self.started = true;
    }

    pub(crate) fn handoff(self, owner: mygs_runners::EnvironmentLeaseOwner) -> Result<()> {
        ensure!(self.started, "Game environment has not started");
        self.store
            .handoff_game(&self.environment_id, &self.operation_id, owner)
    }

    /// Only a proven process drain may release a started game. Dropping an
    /// uncertain live attempt deliberately leaves a recovery record.
    pub(crate) fn release(mut self) -> Result<()> {
        release_in(&self.store, &self.environment_id, &self.operation_id)?;
        self.released = true;
        Ok(())
    }
}
/// Saves an earlier uninstall kept return into the game's new environment before it starts.
/// A failure is logged; the saves stay kept and the game still starts. Whether any may
/// have returned.
fn restore_kept_saves(
    store: &EnvironmentStore,
    environment: &str,
    game_id: &str,
    env: &BTreeMap<String, String>,
) -> bool {
    // A Play of the game ends an open uninstall saves question: its leftover saves are this
    // environment's now, and a later answer removes nothing.
    if let Some(data) = store.data_root()
        && let Err(error) = crate::host_daemon::uninstall_saves::played_again(data, game_id)
    {
        mygs_library::log::line(
            "uninstall",
            &format!(
                "saves question not ended: {}",
                mygs_library::log::redact(&format!("{error:#}"))
            ),
        );
    }
    // Proton started without umu reads `steamuser` only; umu links it to the login name.
    let unread = store.keeps_other_users(game_id)
        && env.contains_key("STEAM_COMPAT_DATA_PATH")
        && !env.contains_key("PROTONPATH");
    match store.restore_kept_saves(environment, game_id) {
        Ok(true) => {
            mygs_library::log::line("uninstall", "kept saves returned into the new environment");
            if unread {
                mygs_library::log::line(
                    "uninstall",
                    "some returned saves are plain Wine's, under the login name: this Proton setup may not read them",
                );
            }
            true
        }
        Ok(false) => false,
        Err(error) => {
            mygs_library::log::line(
                "uninstall",
                &format!(
                    "kept saves not returned: {}",
                    mygs_library::log::redact(&format!("{error:#}"))
                ),
            );
            true
        }
    }
}

fn validate_prefix(
    profile: &mygs_runners::EnvironmentProfile,
    env: &BTreeMap<String, String>,
) -> Result<()> {
    let encoded = env
        .get("MYGS_RUNNER_BINDING")
        .context("Windows launch is missing its resolved runner binding")?;
    ensure!(encoded.len() <= 16384, "Invalid runner binding");
    let binding: mygs_runners::RunnerBinding =
        serde_json::from_str(encoded).context("Invalid runner binding")?;
    let prefix = if binding.kind == mygs_runners::RunnerKind::Proton {
        env.get("STEAM_COMPAT_DATA_PATH")
            .or_else(|| env.get("WINEPREFIX"))
    } else {
        env.get("WINEPREFIX")
    }
    .context("Windows environment prefix is missing")?;
    let expected = if binding.kind == mygs_runners::RunnerKind::Proton {
        profile.prefix.clone()
    } else {
        profile.wine_prefix()?
    };
    ensure!(
        Path::new(prefix).is_absolute()
            && Path::new(prefix).canonicalize()? == expected.canonicalize()?,
        "Windows environment does not match the launch prefix"
    );
    Ok(())
}
impl Drop for GameEnvironmentLease {
    fn drop(&mut self) {
        if !self.started && !self.released {
            let _ = release_in(&self.store, &self.environment_id, &self.operation_id);
        }
    }
}

pub(crate) fn release_handoff(environment_id: &str, operation_id: &str) -> Result<()> {
    release_in(
        &EnvironmentStore::from_home()?,
        environment_id,
        operation_id,
    )
}
fn release_in(store: &EnvironmentStore, environment_id: &str, operation_id: &str) -> Result<()> {
    let record = store.record(environment_id)?;
    let caller = mygs_runners::EnvironmentLeaseOwner::current()?;
    ensure!(
        record
            .lease
            .as_ref()
            .is_some_and(|lease| lease.operation == EnvironmentOperation::Game
                && lease.operation_id == operation_id
                && lease.owner.as_ref().is_some_and(
                    |owner| owner.pid == caller.pid && owner.birth_ticks == caller.birth_ticks
                )),
        "Game environment belongs to another operation"
    );
    store.release(environment_id, operation_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_runners::{EnvironmentOperation, EnvironmentStore, WindowsArch};
    use std::collections::BTreeMap;

    fn fixture() -> (
        tempfile::TempDir,
        EnvironmentStore,
        BTreeMap<String, String>,
    ) {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(root.path().join("config"), root.path().join("data"));
        let profile = store.create("fixture", WindowsArch::Win64).unwrap();
        let wine = root.path().join("wine");
        std::fs::write(&wine, b"fixture, never execute").unwrap();
        std::fs::set_permissions(&wine, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = mygs_runners::CompatibilityConfig {
            default_runner: mygs_runners::RunnerKind::Wine,
            family: "wine".into(),
            version: wine.to_string_lossy().into_owned(),
            custom_runner_paths: vec![wine],
            ..Default::default()
        };
        config.save(&root.path().join("config")).unwrap();
        let runner = config
            .resolve(&config.catalogue().unwrap())
            .unwrap()
            .unwrap();
        store.bind_for_launch("fixture", &runner).unwrap();
        let env = BTreeMap::from([
            ("MYGS_ENVIRONMENT_ID".into(), "fixture".into()),
            (
                "WINEPREFIX".into(),
                profile.prefix.to_string_lossy().into_owned(),
            ),
            (
                "MYGS_RUNNER_BINDING".into(),
                serde_json::to_string(&mygs_runners::RunnerBinding::from_runner(&runner).unwrap())
                    .unwrap(),
            ),
        ]);
        (root, store, env)
    }

    #[test]
    fn actual_game_admission_requires_installed_binding_and_rechecks_changes() {
        let (_root, store, mut env) = fixture();
        let game_id = "ab".repeat(32);
        let lease =
            GameEnvironmentLease::acquire_for_game_in(store.clone(), &env, "actual", &game_id)
                .unwrap()
                .unwrap();
        lease.release().unwrap();
        let saved = env.remove("MYGS_RUNNER_BINDING").unwrap();
        assert!(
            GameEnvironmentLease::acquire_for_game_in(store.clone(), &env, "missing", &game_id)
                .is_err()
        );
        let mut binding: mygs_runners::RunnerBinding = serde_json::from_str(&saved).unwrap();
        binding.version = "unreviewed-change".into();
        env.insert(
            "MYGS_RUNNER_BINDING".into(),
            serde_json::to_string(&binding).unwrap(),
        );
        assert!(
            GameEnvironmentLease::acquire_for_game_in(store.clone(), &env, "changed", &game_id)
                .is_err()
        );
        assert!(store.record("fixture").unwrap().lease.is_none());
    }

    /// The admission of a real Play, up to the start of its process.
    #[test]
    fn admission_stops_an_uninstall_that_still_runs() {
        use crate::host_daemon::uninstall_saves::{JOURNAL, Pending, Uninstalls};
        let (root, store, env) = fixture();
        let game_id = "ef".repeat(32);
        let uninstalls = Uninstalls {
            journal: store.data_root().unwrap().join(JOURNAL),
            environments: store.clone(),
            settings: root.path().join("config"),
            local_games: root.path().join("local-games.json"),
        };
        let entry = serde_json::json!({"title": "Game", "store": "epic", "game": "app",
            "job": "job-1", "environment": "fixture", "question": "not_uploaded"});
        let entry: Pending = serde_json::from_value(entry).unwrap();
        uninstalls.begin(&game_id, entry).unwrap();
        let lease = GameEnvironmentLease::acquire_for_game_in(store, &env, "actual", &game_id);
        assert!(uninstalls.pending().unwrap().is_empty());
        assert!(uninstalls.back("job-1").unwrap());
        lease.unwrap().unwrap().release().unwrap();
    }

    #[test]
    fn admission_returns_the_saves_an_uninstall_kept() {
        let (_root, store, env) = fixture();
        let game_id = "cd".repeat(32);
        let kept = store.kept_saves(&game_id).unwrap();
        std::fs::create_dir_all(kept.join("Documents")).unwrap();
        std::fs::write(kept.join("Documents/save.dat"), b"kept").unwrap();
        let lease =
            GameEnvironmentLease::acquire_for_game_in(store.clone(), &env, "actual", &game_id)
                .unwrap()
                .unwrap();
        let prefix = store.load("fixture").unwrap().prefix;
        assert_eq!(
            std::fs::read(prefix.join("drive_c/users/steamuser/Documents/save.dat")).unwrap(),
            b"kept"
        );
        assert!(!kept.exists());
        // A failed trial of a compatibility tool must not put its older backup back over them.
        assert!(lease.saves_returned);
        lease.release().unwrap();
        let again =
            GameEnvironmentLease::acquire_for_game_in(store.clone(), &env, "again", &game_id)
                .unwrap()
                .unwrap();
        assert!(!again.saves_returned);
        again.release().unwrap();
    }

    #[test]
    fn game_blocks_component_mutation_until_verified_cleanup() {
        let (_root, store, env) = fixture();
        let mut lease = GameEnvironmentLease::acquire_in(store.clone(), &env, "game-attempt")
            .unwrap()
            .unwrap();
        assert_eq!(
            store.record("fixture").unwrap().lease.unwrap().operation,
            EnvironmentOperation::Game
        );
        assert!(
            store
                .acquire("fixture", "components", EnvironmentOperation::Components)
                .is_err()
        );
        lease.started();
        lease.release().unwrap();
        assert!(
            store
                .acquire("fixture", "components", EnvironmentOperation::Components)
                .is_ok()
        );
    }

    #[test]
    fn pre_spawn_failure_releases_but_unverified_cleanup_keeps_the_lease() {
        let (_root, store, env) = fixture();
        drop(GameEnvironmentLease::acquire_in(store.clone(), &env, "not-started").unwrap());
        assert!(store.record("fixture").unwrap().lease.is_none());
        let mut lease = GameEnvironmentLease::acquire_in(store.clone(), &env, "running")
            .unwrap()
            .unwrap();
        lease.started();
        drop(lease);
        assert_eq!(
            store.record("fixture").unwrap().lease.unwrap().operation_id,
            "running"
        );
    }

    #[test]
    fn installer_marker_cannot_bypass_an_unrelated_lease_or_prefix() {
        let (_root, store, mut env) = fixture();
        store
            .acquire("fixture", "setup", EnvironmentOperation::Installer)
            .unwrap();
        assert!(GameEnvironmentLease::acquire_in(store.clone(), &env, "game").is_err());
        env.insert("MYGS_INSTALLER_SESSION".into(), "other".into());
        assert!(GameEnvironmentLease::acquire_in(store.clone(), &env, "game").is_err());
        env.insert("MYGS_INSTALLER_SESSION".into(), "setup".into());
        assert!(
            GameEnvironmentLease::acquire_in(store.clone(), &env, "game")
                .unwrap()
                .is_none()
        );
        env.insert("WINEPREFIX".into(), "/tmp".into());
        assert!(GameEnvironmentLease::acquire_in(store.clone(), &env, "game").is_err());
        assert_eq!(
            store.record("fixture").unwrap().lease.unwrap().operation_id,
            "setup"
        );
    }

    #[test]
    fn parent_cloud_cleanup_can_release_only_its_own_game_lease() {
        let (_root, store, env) = fixture();
        let mut lease = GameEnvironmentLease::acquire_in(store.clone(), &env, "cloud-owner")
            .unwrap()
            .unwrap();
        lease.started();
        drop(lease);
        assert!(release_in(&store, "fixture", "other").is_err());
        release_in(&store, "fixture", "cloud-owner").unwrap();
        assert!(store.record("fixture").unwrap().lease.is_none());
        store
            .acquire("fixture", "cloud-owner", EnvironmentOperation::Installer)
            .unwrap();
        assert!(release_in(&store, "fixture", "cloud-owner").is_err());
    }
}
