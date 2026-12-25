use mygs_runners::*;
use std::{
    fs,
    os::{fd::AsRawFd, unix::fs::PermissionsExt},
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
};

// Catalogue discovery and runtime removal must use the same isolated XDG roots.
// Run in a child process so parallel tests never change their process environment.
#[test]
fn runtime_removal_uses_isolated_fixture_data() {
    let temp = tempfile::tempdir().unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "runtime_removal_fixture", "--nocapture"])
        .env("MYGS_REMOVAL_FIXTURE", "1")
        .env("HOME", temp.path())
        .env("XDG_CONFIG_HOME", temp.path().join("config"))
        .env("XDG_DATA_HOME", temp.path().join("data"))
        .status()
        .unwrap();
    assert!(status.success());
}

struct Fixture {
    manager: RuntimeManager,
    store: EnvironmentStore,
    settings: PathBuf,
    config: CompatibilityConfig,
    runner: Runner,
    package: PathBuf,
}
impl Fixture {
    fn new(name: &str) -> Self {
        let settings = PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap()).join(name);
        let root = PathBuf::from(std::env::var_os("XDG_DATA_HOME").unwrap()).join(name);
        let package = root.join("wine-1");
        fs::create_dir_all(&package).unwrap();
        let executable = package.join("wine");
        fs::write(&executable, b"fixture, never execute").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(
            package.join("mygs-runtime.json"),
            serde_json::to_vec(&Installed {
                id: "wine-1".into(),
                kind: "wine".into(),
                version: "1".into(),
                executable: executable.clone(),
            })
            .unwrap(),
        )
        .unwrap();
        CompatibilityConfig {
            default_runner: RunnerKind::Native,
            ..Default::default()
        }
        .save(&settings)
        .unwrap();
        let config = CompatibilityConfig {
            custom_runner_paths: vec![executable.clone()],
            ..Default::default()
        };
        let runner = config
            .catalogue()
            .unwrap()
            .into_iter()
            .find(|r| r.path == executable)
            .unwrap();
        let store = EnvironmentStore::with_config_root(settings.clone()).unwrap();
        store.create(name, WindowsArch::Win64).unwrap();
        Self {
            manager: RuntimeManager::with_config_root(root, settings.clone()),
            store,
            settings,
            config,
            runner,
            package,
        }
    }
    fn remove(&self) -> anyhow::Result<()> {
        self.manager.remove("wine-1", &self.settings)
    }
}

#[test]
fn runtime_removal_fixture() {
    if std::env::var_os("MYGS_REMOVAL_FIXTURE").is_none() {
        return;
    }
    let f = Fixture::new("migration");
    let checked = AtomicBool::new(false);
    f.store
        .prepare_runner(
            "migration",
            f.runner.path.to_str().unwrap(),
            "prepare",
            &f.config,
            &|| {
                if !checked.swap(true, Ordering::SeqCst) {
                    let error = f.remove().expect_err("snapshot target must not be removed");
                    assert!(error.to_string().contains("environment"), "{error}");
                    assert!(f.package.is_dir());
                }
                false
            },
        )
        .unwrap();
    assert!(checked.load(Ordering::SeqCst));
    assert!(
        f.remove().is_err(),
        "completed binding must remain installed"
    );

    for (name, operation) in [
        ("game", EnvironmentOperation::Game),
        ("installer", EnvironmentOperation::Installer),
    ] {
        let f = Fixture::new(name);
        f.store.bind_for_launch(name, &f.runner).unwrap();
        f.store
            .acquire_bound_operation(
                name,
                "active",
                operation,
                &RunnerBinding::from_runner(&f.runner).unwrap(),
            )
            .unwrap();
        assert!(f.remove().is_err(), "active {name} must protect its runner");
        assert!(f.package.is_dir());
    }

    let f = Fixture::new("stale");
    f.store.bind_for_launch("stale", &f.runner).unwrap();
    let binding = RunnerBinding::from_runner(&f.runner).unwrap();
    fs::remove_file(&f.runner.path).unwrap();
    for operation in [EnvironmentOperation::Game, EnvironmentOperation::Installer] {
        assert!(
            f.store
                .acquire_bound_operation("stale", "active", operation, &binding)
                .is_err(),
            "admission must revalidate the executable under the registry lock"
        );
        assert!(f.store.record("stale").unwrap().lease.is_none());
    }

    let f = Fixture::new("lost-target");
    let removed = AtomicBool::new(false);
    assert!(
        f.store
            .prepare_runner(
                "lost-target",
                f.runner.path.to_str().unwrap(),
                "prepare",
                &f.config,
                &|| {
                    if !removed.swap(true, Ordering::SeqCst) {
                        fs::remove_file(&f.runner.path).unwrap();
                    }
                    false
                }
            )
            .is_err(),
        "preparation must revalidate before committing its candidate binding"
    );
    let record = f.store.record("lost-target").unwrap();
    assert!(record.runner_binding.is_none());
    assert!(record.lease.is_none());

    let f = Fixture::new("registry-lock");
    let lock = fs::File::open(f.settings.join("environments/.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
    let manager = f.manager.clone();
    let settings = f.settings.clone();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (result_tx, result_rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        result_tx.send(manager.remove("wine-1", &settings)).unwrap();
    });
    started_rx.recv().unwrap();
    assert!(
        result_rx
            .recv_timeout(std::time::Duration::from_millis(200))
            .is_err(),
        "removal must wait for environment admission's registry lock"
    );
    assert!(f.package.is_dir());
    drop(lock);
    result_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap()
        .unwrap();
    worker.join().unwrap();
    assert!(
        !f.package.exists(),
        "unreferenced runtimes remain removable"
    );

    // The owner removes a version games are pinned to or follow, and a bound setup.
    let f = Fixture::new("pinned");
    f.store.bind_for_launch("pinned", &f.runner).unwrap();
    let path = f.runner.path.to_str().unwrap().to_owned();
    let (pin, follower) = ("a1".repeat(32), "b2".repeat(32));
    update_game_settings(&f.settings, &pin, |s| {
        s.runtime = Some(CompatibilityConfig {
            default_runner: RunnerKind::Wine,
            family: "wine".into(),
            version: path.clone(),
            ..Default::default()
        });
        Ok(())
    })
    .unwrap();
    update_game_settings(&f.settings, &follower, |s| {
        s.proton = Some(ProtonState {
            current: f.runner.path.clone(),
            worked: true,
            ..Default::default()
        });
        Ok(())
    })
    .unwrap();
    let used = f.manager.proton_use(&f.settings).unwrap();
    assert!(used.is_empty(), "a Wine build is not a Proton version");
    assert!(f.remove().is_err(), "the cleanup's removal still refuses");
    f.store
        .acquire_bound_operation(
            "pinned",
            "active",
            EnvironmentOperation::Game,
            &RunnerBinding::from_runner(&f.runner).unwrap(),
        )
        .unwrap();
    assert!(
        f.manager
            .remove_as_owner("wine-1", &f.settings, true)
            .is_err(),
        "a running launch still refuses"
    );
    f.store.release("pinned", "active").unwrap();
    let pinned = || game_settings(&f.settings, &pin).unwrap().runtime.is_some();
    assert!(pinned(), "a refused removal keeps the pin");
    for operation in [
        EnvironmentOperation::Migration,
        EnvironmentOperation::Components,
    ] {
        f.store.acquire("pinned", "maintenance", operation).unwrap();
        let error = f
            .manager
            .remove_as_owner("wine-1", &f.settings, true)
            .expect_err("environment maintenance refuses");
        assert!(error.to_string().contains("maintenance"), "{error}");
        assert!(pinned(), "a removal refused by {operation:?} keeps the pin");
        assert!(f.package.is_dir());
        f.store.release("pinned", "maintenance").unwrap();
    }
    f.manager
        .remove_as_owner("wine-1", &f.settings, true)
        .unwrap();
    assert!(!f.package.exists());
    assert!(game_settings(&f.settings, &pin).unwrap().runtime.is_none());
    assert!(
        game_settings(&f.settings, &follower)
            .unwrap()
            .proton
            .is_none()
    );
}
