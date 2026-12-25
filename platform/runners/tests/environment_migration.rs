use mygs_runners::*;
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture {
    _temp: tempfile::TempDir,
    store: EnvironmentStore,
    config: CompatibilityConfig,
    wine: Runner,
    proton: Runner,
    prefix: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let wine_path = temp.path().join("Wine-1/bin/wine");
        let proton_path = temp.path().join("GE-Proton-2/proton");
        for path in [&wine_path, &proton_path] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"fixture, never execute").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(
            proton_path.parent().unwrap().join("toolmanifest.vdf"),
            "\"manifest\" { \"compatmanager_layer_name\" \"proton\" }",
        )
        .unwrap();
        let config = CompatibilityConfig {
            custom_runner_paths: vec![wine_path.clone(), proton_path.clone()],
            ..Default::default()
        };
        let catalogue = config.catalogue().unwrap();
        let wine = catalogue
            .iter()
            .find(|r| r.path == wine_path)
            .unwrap()
            .clone();
        let proton = catalogue
            .iter()
            .find(|r| r.path == proton_path)
            .unwrap()
            .clone();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let profile = store.create("fixture", WindowsArch::Win64).unwrap();
        Self {
            _temp: temp,
            store,
            config,
            wine,
            proton,
            prefix: profile.prefix,
        }
    }
    fn prepare(&self, runner: &Runner, operation: &str) -> EnvironmentPreparation {
        self.store
            .prepare_runner(
                "fixture",
                runner.path.to_str().unwrap(),
                operation,
                &self.config,
                &|| false,
            )
            .unwrap();
        self.preparation(operation)
    }
    fn preparation(&self, operation: &str) -> EnvironmentPreparation {
        let folder = self._temp.path().join("data/environment-snapshots/fixture");
        let file = folder.join(operation).join("preparation.json");
        serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
    }
}

#[test]
fn family_change_requires_a_real_snapshot_before_binding() {
    let f = Fixture::new();
    f.store.bind_for_launch("fixture", &f.wine).unwrap();
    fs::write(f.prefix.join("save.dat"), b"progress").unwrap();
    assert!(f.store.check_runner("fixture", &f.proton).is_err());
    assert!(f.store.bind_for_launch("fixture", &f.proton).is_err());
    assert_eq!(
        f.store
            .record("fixture")
            .unwrap()
            .runner_binding
            .unwrap()
            .kind,
        RunnerKind::Wine
    );
    let snapshot = f.prepare(&f.proton, "family-change");
    assert!(snapshot.snapshot_ready);
    assert_eq!(snapshot.phase, PreparationPhase::Completed);
    assert_eq!(
        fs::read(snapshot.snapshot.join("save.dat")).unwrap(),
        b"progress"
    );
    assert_eq!(
        fs::metadata(snapshot.snapshot.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert!(f.store.check_runner("fixture", &f.proton).is_ok());
    assert_eq!(
        f.store
            .record("fixture")
            .unwrap()
            .runner_binding
            .unwrap()
            .path,
        f.proton.path
    );
}

#[test]
fn unbound_populated_environment_and_changed_layout_fail_closed() {
    let f = Fixture::new();
    fs::write(f.prefix.join("save.dat"), b"existing progress").unwrap();
    assert!(f.store.check_runner("fixture", &f.wine).is_err());
    f.prepare(&f.wine, "initial-adoption");
    assert!(f.store.check_runner("fixture", &f.wine).is_ok());
    fs::remove_file(f.prefix.join("pfx")).unwrap();
    fs::create_dir(f.prefix.join("pfx")).unwrap();
    assert!(
        f.store.check_runner("fixture", &f.wine).is_err(),
        "binding must include prefix layout"
    );
    assert_eq!(
        fs::read(f.prefix.join("save.dat")).unwrap(),
        b"existing progress"
    );
}

#[test]
fn mygs_created_proton_prefix_populated_before_admission_gets_its_first_binding() {
    let f = Fixture::new();
    fs::write(f.prefix.join("user.reg"), b"existing registry").unwrap();
    f.store.check_runner("fixture", &f.proton).unwrap();
    assert!(f.store.record("fixture").unwrap().runner_binding.is_none());
    f.store.bind_for_launch("fixture", &f.proton).unwrap();
    let record = f.store.record("fixture").unwrap();
    assert_eq!(
        record.runner_binding,
        Some(RunnerBinding::from_runner(&f.proton).unwrap())
    );
    assert_eq!(record.runner_layout, Some(PrefixLayout::Direct));
    assert_eq!(
        fs::read(f.prefix.join("user.reg")).unwrap(),
        b"existing registry"
    );

    let adopted = f._temp.path().join("imported");
    fs::create_dir(&adopted).unwrap();
    symlink(".", adopted.join("pfx")).unwrap();
    fs::write(adopted.join("user.reg"), b"existing registry").unwrap();
    let mut profile = record.profile;
    profile.id = "adopted".into();
    profile.prefix = adopted;
    f.store.adopt(profile, "fixture", "imported").unwrap();
    assert!(f.store.check_runner("adopted", &f.proton).is_err());
    assert!(f.store.bind_for_launch("adopted", &f.proton).is_err());
}

#[test]
fn cancelled_snapshot_retains_old_binding_and_progress() {
    let f = Fixture::new();
    f.store.bind_for_launch("fixture", &f.wine).unwrap();
    for index in 0..8 {
        fs::write(f.prefix.join(format!("save-{index}")), vec![index; 4096]).unwrap();
    }
    let checks = AtomicUsize::new(0);
    let result = f.store.prepare_runner(
        "fixture",
        f.proton.path.to_str().unwrap(),
        "cancelled",
        &f.config,
        &|| checks.fetch_add(1, Ordering::SeqCst) > 11,
    );
    assert!(result.is_err());
    let record = f.store.record("fixture").unwrap();
    assert_eq!(record.profile.state, EnvironmentState::Ready);
    assert!(record.lease.is_none());
    assert_eq!(record.runner_binding.unwrap().kind, RunnerKind::Wine);
    assert_eq!(
        f.preparation("cancelled").phase,
        PreparationPhase::Cancelled
    );
    assert!(
        !(f._temp.path())
            .join("data/environment-snapshots/fixture/cancelled/prefix")
            .exists(),
        "half a copy takes no space"
    );
    for index in 0..8 {
        assert_eq!(
            fs::read(f.prefix.join(format!("save-{index}"))).unwrap(),
            vec![index; 4096]
        );
    }
}

/// The sync of a whole copy cannot be interrupted, so a Stop may only be seen after it.
#[test]
fn a_stop_that_comes_with_the_last_copied_file_leaves_no_copy() {
    let f = Fixture::new();
    f.store.bind_for_launch("fixture", &f.wine).unwrap();
    fs::write(f.prefix.join("save.dat"), b"progress").unwrap();
    // The copy takes the prefix folder's time last of all.
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1000);
    (fs::File::open(&f.prefix).unwrap().set_modified(time)).unwrap();
    let copy = f
        ._temp
        .path()
        .join("data/environment-snapshots/fixture/stopped/prefix");
    let result = f.store.prepare_runner(
        "fixture",
        f.proton.path.to_str().unwrap(),
        "stopped",
        &f.config,
        &|| fs::metadata(&copy).is_ok_and(|meta| meta.modified().unwrap() == time),
    );
    assert!(result.is_err());
    assert!(!copy.exists(), "a whole copy stays behind at every stop");
    let record = f.store.record("fixture").unwrap();
    assert_eq!(record.profile.state, EnvironmentState::Ready);
    assert!(record.lease.is_none());
    assert_eq!(fs::read(f.prefix.join("save.dat")).unwrap(), b"progress");
}

#[test]
fn a_launch_given_up_during_the_copy_leaves_the_setup_as_it_was() {
    let f = Fixture::new();
    f.store.bind_for_launch("fixture", &f.wine).unwrap();
    for n in 0..20 {
        fs::write(f.prefix.join(format!("save{n}.dat")), b"progress").unwrap();
    }
    let copies = f._temp.path().join("data/environment-snapshots/fixture");
    let copied = || -> usize {
        let operations = fs::read_dir(&copies).into_iter().flatten().flatten();
        operations
            .filter_map(|operation| fs::read_dir(operation.path().join("prefix")).ok())
            .map(Iterator::count)
            .sum()
    };
    let midway = std::cell::Cell::new(0);
    let stopped = || {
        midway.set(midway.get().max(copied()));
        midway.get() > 0
    };
    let launch = f
        .store
        .prepare_for_launch("fixture", &f.proton, &f.config, &stopped);
    assert!(launch.is_err());
    assert!((1..20).contains(&midway.get()), "{}", midway.get());
    assert_eq!(copied(), 0, "half a copy stayed");
    // Ready for the tool it had, with every save, and for the next Play with the new one.
    assert!(f.store.record("fixture").unwrap().lease.is_none());
    f.store.check_runner("fixture", &f.wine).unwrap();
    f.store
        .prepare_for_launch("fixture", &f.proton, &f.config, &|| false)
        .unwrap();
    f.store.check_runner("fixture", &f.proton).unwrap();
    for n in 0..20 {
        let save = fs::read(f.prefix.join(format!("save{n}.dat"))).unwrap();
        assert_eq!(save, b"progress");
    }
}

#[test]
fn recovery_never_overwrites_newer_saves_registry_or_dlls() {
    let f = Fixture::new();
    f.store.bind_for_launch("fixture", &f.wine).unwrap();
    for file in ["save.dat", "system.reg", "dxgi.dll"] {
        fs::write(f.prefix.join(file), b"old content").unwrap();
    }
    let snapshot = f.prepare(&f.proton, "prepare").snapshot;
    for file in ["save.dat", "system.reg", "dxgi.dll"] {
        fs::write(f.prefix.join(file), b"newer content").unwrap();
    }
    f.store.recover_runner("fixture", "prepare").unwrap();
    for file in ["save.dat", "system.reg", "dxgi.dll"] {
        assert_eq!(fs::read(f.prefix.join(file)).unwrap(), b"newer content");
        assert_eq!(fs::read(snapshot.join(file)).unwrap(), b"old content");
    }
    assert_eq!(
        f.store
            .record("fixture")
            .unwrap()
            .runner_binding
            .unwrap()
            .kind,
        RunnerKind::Wine
    );
    assert_eq!(f.preparation("prepare").phase, PreparationPhase::Recovered);
}

#[test]
fn snapshot_preserves_links_without_copying_external_targets() {
    let f = Fixture::new();
    let outside = f._temp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("private-file"), vec![1; 1024 * 1024]).unwrap();
    symlink(&outside, f.prefix.join("external-directory")).unwrap();
    symlink(outside.join("private-file"), f.prefix.join("external-file")).unwrap();
    let prepared = f.prepare(&f.wine, "links");
    assert_eq!(prepared.bytes, 0, "targets must not be read or copied");
    assert_eq!(
        fs::read_link(prepared.snapshot.join("external-directory")).unwrap(),
        outside
    );
    assert!(
        fs::symlink_metadata(prepared.snapshot.join("external-file"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn wine_steam_and_umu_use_the_same_existing_prefix_directory() {
    let f = Fixture::new();
    fs::remove_file(f.prefix.join("pfx")).unwrap();
    fs::create_dir(f.prefix.join("pfx")).unwrap();
    fs::create_dir(f.prefix.join("pfx/drive_c")).unwrap();
    fs::write(f.prefix.join("pfx/drive_c/save.dat"), b"nested progress").unwrap();
    let environment = f.store.load("fixture").unwrap();
    let executable = f._temp.path().join("game.exe");
    fs::write(&executable, b"fixture").unwrap();
    let request = |runner, proton| WindowsLaunchRequest {
        libexec: None,
        overlays_root: f.store.runtime_overlays(),
        executable: &executable,
        args: &[],
        cwd: f._temp.path(),
        runner,
        environment: &environment,
        proton,
        env: BTreeMap::new(),
        esync: true,
        fsync: true,
    };
    let wine = resolve_windows_launch(request(&f.wine, None)).unwrap();
    let steam = resolve_windows_launch(request(
        &f.proton,
        Some(ProtonContext::Steam {
            client_root: f._temp.path(),
            library_roots: &[],
            app_id: "123",
        }),
    ))
    .unwrap();
    let umu = resolve_windows_launch(request(
        &f.proton,
        Some(ProtonContext::Umu {
            executable: &f.wine.path,
            game_id: "umu-default",
            store: None,
        }),
    ))
    .unwrap();
    assert_eq!(PathBuf::from(&wine.env["WINEPREFIX"]), f.prefix.join("pfx"));
    assert_eq!(
        PathBuf::from(&steam.env["STEAM_COMPAT_DATA_PATH"]).join("pfx"),
        PathBuf::from(&wine.env["WINEPREFIX"])
    );
    assert_eq!(
        PathBuf::from(&umu.env["WINEPREFIX"]).join("pfx"),
        PathBuf::from(&wine.env["WINEPREFIX"])
    );
    assert_eq!(
        fs::read(f.prefix.join("pfx/drive_c/save.dat")).unwrap(),
        b"nested progress"
    );
}

#[test]
fn installed_lookup_rejects_arbitrary_executables_and_leases_block_preparation() {
    let f = Fixture::new();
    assert!(
        f.store
            .prepare_runner("fixture", "/bin/false", "arbitrary", &f.config, &|| false)
            .is_err()
    );
    f.store
        .acquire("fixture", "game", EnvironmentOperation::Game)
        .unwrap();
    assert!(
        f.store
            .prepare_runner(
                "fixture",
                f.wine.path.to_str().unwrap(),
                "busy",
                &f.config,
                &|| false
            )
            .is_err()
    );
    assert_eq!(
        f.store
            .record("fixture")
            .unwrap()
            .lease
            .unwrap()
            .operation_id,
        "game"
    );
}

#[test]
fn recovery_of_interrupted_alias_transaction_keeps_newer_progress() {
    let f = Fixture::new();
    fs::remove_file(f.prefix.join("pfx")).unwrap();
    f.store.bind_for_launch("fixture", &f.wine).unwrap();
    fs::write(f.prefix.join("save.dat"), b"before").unwrap();
    let preparation = f.prepare(&f.proton, "interrupted");
    assert!(preparation.created_pfx_alias);
    fs::write(f.prefix.join("save.dat"), b"after").unwrap();
    let record_path = f._temp.path().join("config/environments/fixture.json");
    let mut record: serde_json::Value =
        serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
    record["profile"]["state"] = "migrating".into();
    record["lease"] =
        serde_json::json!({"operationId":"interrupted","operation":"migration","owner":null});
    fs::write(&record_path, serde_json::to_vec(&record).unwrap()).unwrap();
    let journal_path = preparation
        .snapshot
        .parent()
        .unwrap()
        .join("preparation.json");
    let mut journal: serde_json::Value =
        serde_json::from_slice(&fs::read(&journal_path).unwrap()).unwrap();
    journal["phase"] = "applying".into();
    fs::write(&journal_path, serde_json::to_vec(&journal).unwrap()).unwrap();
    f.store.recover_runner("fixture", "interrupted").unwrap();
    assert!(!f.prefix.join("pfx").exists());
    assert_eq!(fs::read(f.prefix.join("save.dat")).unwrap(), b"after");
    assert_eq!(
        f.store
            .record("fixture")
            .unwrap()
            .runner_binding
            .unwrap()
            .kind,
        RunnerKind::Wine
    );
    assert!(f.store.record("fixture").unwrap().lease.is_none());
}

#[test]
fn actual_launch_binding_uses_persisted_per_game_runner_over_invalid_global_config() {
    let f = Fixture::new();
    let root = f._temp.path().join("config");
    let game_id = "ab".repeat(32);
    save_game_settings(
        &root,
        &game_id,
        &GameSettings {
            environment_id: Some("fixture".into()),
            runtime: Some(CompatibilityConfig {
                default_runner: RunnerKind::Wine,
                family: "wine".into(),
                version: f.wine.path.to_string_lossy().into_owned(),
                custom_runner_paths: vec![],
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .unwrap();
    fs::write(root.join("compatibility.json"), b"malformed global config").unwrap();
    let env = BTreeMap::from([(
        "MYGS_RUNNER_BINDING".into(),
        serde_json::to_string(&RunnerBinding::from_runner(&f.wine).unwrap()).unwrap(),
    )]);
    f.store
        .bind_launch_environment_for_game("fixture", &env, &game_id)
        .unwrap();
    assert_eq!(
        f.store
            .record("fixture")
            .unwrap()
            .runner_binding
            .unwrap()
            .path,
        f.wine.path
    );
    assert!(
        f.store
            .bind_launch_environment_for_game("fixture", &BTreeMap::new(), &game_id)
            .is_err()
    );
}

#[test]
fn admission_rechecks_binding_after_another_preparation_completed() {
    let f = Fixture::new();
    f.store.bind_for_launch("fixture", &f.wine).unwrap();
    let old = RunnerBinding::from_runner(&f.wine).unwrap();
    f.prepare(&f.proton, "new-binding");
    assert!(
        f.store
            .acquire_bound_operation("fixture", "stale-game", EnvironmentOperation::Game, &old)
            .is_err()
    );
    assert!(f.store.record("fixture").unwrap().lease.is_none());
    let current = RunnerBinding::from_runner(&f.proton).unwrap();
    f.store
        .acquire_bound_operation("fixture", "new-game", EnvironmentOperation::Game, &current)
        .unwrap();
    assert!(f.store.recover_runner("fixture", "new-binding").is_err());
    assert_eq!(
        f.store
            .record("fixture")
            .unwrap()
            .lease
            .unwrap()
            .operation_id,
        "new-game"
    );
}

#[test]
fn a_changed_tool_never_blocks_play_and_launch_prepares_it() {
    let f = Fixture::new();
    f.store.bind_for_launch("fixture", &f.wine).unwrap();
    fs::write(f.prefix.join("save.dat"), b"progress").unwrap();
    assert!(f.store.check_runner("fixture", &f.proton).is_err());
    f.store.launchable("fixture", &f.proton).unwrap();
    f.store
        .prepare_for_launch("fixture", &f.proton, &f.config, &|| false)
        .unwrap();
    f.store.check_runner("fixture", &f.proton).unwrap();
    assert_eq!(fs::read(f.prefix.join("save.dat")).unwrap(), b"progress");
    // Switching back keeps one automatic copy, the newest.
    f.store
        .prepare_for_launch("fixture", &f.wine, &f.config, &|| false)
        .unwrap();
    let copies = f._temp.path().join("data/environment-snapshots/fixture");
    assert_eq!(fs::read_dir(copies).unwrap().count(), 1);
}

#[test]
fn a_stored_copy_that_cannot_be_read_never_blocks_a_prepared_play() {
    let f = Fixture::new();
    f.store.bind_for_launch("fixture", &f.wine).unwrap();
    let odd = (f._temp.path()).join("data/environment-snapshots/fixture/odd/prefix");
    fs::create_dir_all(&odd).unwrap();
    f.store
        .prepare_for_launch("fixture", &f.proton, &f.config, &|| false)
        .unwrap();
    f.store.check_runner("fixture", &f.proton).unwrap();
    assert!(odd.exists());
}

#[test]
fn the_background_sweep_prepares_an_environment_for_its_games_new_tool() {
    let f = Fixture::new();
    let root = f._temp.path().join("config");
    f.store.bind_for_launch("fixture", &f.wine).unwrap();
    fs::write(f.prefix.join("save.dat"), b"progress").unwrap();
    // A version the owner picked (pinned), so the real home's managed tools never count.
    let proton = CompatibilityConfig {
        default_runner: RunnerKind::Proton,
        version: f.proton.path.to_str().unwrap().into(),
        family: f.proton.family.clone(),
        ..f.config.clone()
    };
    for game in [
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    ] {
        update_game_settings(&root, game, |s| {
            s.environment_id = Some("fixture".into());
            s.runtime = Some(proton.clone());
            Ok(())
        })
        .unwrap();
    }
    let done = prepare_changed_environments(&root, &f.store, &|| false).unwrap();
    assert_eq!(done.len(), 1, "{done:?}");
    assert!(done[0].1.is_ok(), "{done:?}");
    f.store.check_runner("fixture", &f.proton).unwrap();
    assert_eq!(fs::read(f.prefix.join("save.dat")).unwrap(), b"progress");
    // Current: nothing more to do. Games that disagree are left to launch.
    assert!(
        prepare_changed_environments(&root, &f.store, &|| false)
            .unwrap()
            .is_empty()
    );
    update_game_settings(
        &root,
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        |s| {
            s.runtime = Some(CompatibilityConfig {
                default_runner: RunnerKind::Wine,
                version: f.wine.path.to_str().unwrap().into(),
                family: f.wine.family.clone(),
                ..f.config.clone()
            });
            Ok(())
        },
    )
    .unwrap();
    f.store.bind_for_launch("fixture", &f.proton).ok();
    assert!(
        prepare_changed_environments(&root, &f.store, &|| false)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_missing_prepared_copy_never_blocks_the_next_tool_change() {
    let f = Fixture::new();
    f.store.bind_for_launch("fixture", &f.wine).unwrap();
    fs::write(f.prefix.join("save.dat"), b"progress").unwrap();
    let snapshot = f.prepare(&f.proton, "gone").snapshot;
    fs::remove_dir_all(snapshot.parent().unwrap()).unwrap();
    f.store
        .prepare_for_launch("fixture", &f.proton, &f.config, &|| false)
        .unwrap();
    f.store
        .prepare_for_launch("fixture", &f.wine, &f.config, &|| false)
        .unwrap();
    f.store.check_runner("fixture", &f.wine).unwrap();
    let current = f.store.record("fixture").unwrap().prepared_migration;
    assert!(current.unwrap().starts_with("launch-"));
    assert_eq!(fs::read(f.prefix.join("save.dat")).unwrap(), b"progress");
}
