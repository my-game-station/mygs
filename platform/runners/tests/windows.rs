use mygs_runners::*;
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path};

fn runner(root: &Path, kind: RunnerKind) -> Runner {
    let path = root.join(if kind == RunnerKind::Proton {
        "proton"
    } else {
        "wine"
    });
    fs::write(&path, "fixture").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    if kind == RunnerKind::Proton {
        fs::write(
            root.join("toolmanifest.vdf"),
            "\"manifest\" { \"compatmanager_layer_name\" \"proton\" }",
        )
        .unwrap();
    }
    Runner {
        name: "fixture".into(),
        path,
        kind,
        family: "wine".into(),
        version: "1".into(),
        managed: false,
        id: None,
    }
}

#[test]
fn windows_recipes_preserve_arguments_and_authentication_and_isolate_prefixes() {
    let temp = tempfile::tempdir().unwrap();
    let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
    let environment = store.create("local-test", WindowsArch::Win64).unwrap();
    let executable = temp.path().join("game.exe");
    fs::write(&executable, "not executable on Unix").unwrap();
    let args = vec!["spaces and $shell text".into(), "secret-token".into()];
    let wine = runner(temp.path(), RunnerKind::Wine);
    let request = |runner, proton| WindowsLaunchRequest {
        libexec: None,
        overlays_root: store.runtime_overlays(),
        executable: &executable,
        args: &args,
        cwd: temp.path(),
        runner,
        environment: &environment,
        proton,
        env: BTreeMap::from([
            ("AUTH_TOKEN".into(), "preserved".into()),
            ("STEAM_COMPAT_DATA_PATH".into(), "/wrong".into()),
            (STEAM_COMPAT_LIBRARY_PATHS.into(), "/wrong".into()),
        ]),
        esync: true,
        fsync: false,
    };
    let recipe = resolve_windows_launch(request(&wine, None)).unwrap();
    assert_eq!(recipe.executable, wine.path);
    assert_eq!(&recipe.args[1..], args);
    assert_eq!(recipe.env["AUTH_TOKEN"], "preserved");
    assert_eq!(
        recipe.env["WINEPREFIX"],
        environment.prefix.to_string_lossy()
    );
    assert!(!recipe.env.contains_key("STEAM_COMPAT_DATA_PATH"));
    assert!(!recipe.proton_without_steam_input);
    let proton = runner(temp.path(), RunnerKind::Proton);
    assert!(resolve_windows_launch(request(&proton, None)).is_err());
    let library = temp.path().join("Library");
    let apps = library.join("steamapps");
    let libraries = [library];
    fs::create_dir_all(&apps).unwrap();
    let recipe = resolve_windows_launch(request(
        &proton,
        Some(ProtonContext::Steam {
            client_root: temp.path(),
            library_roots: &libraries,
            app_id: "42",
        }),
    ))
    .unwrap();
    assert_eq!(recipe.args[0], "waitforexitandrun");
    assert_eq!(recipe.env["SteamAppId"], "42");
    assert_eq!(
        recipe.env[STEAM_COMPAT_LIBRARY_PATHS],
        apps.to_str().unwrap()
    );
    assert!(!recipe.env.contains_key("WINEPREFIX"));
    // Proton with the Steam client's directory is still run by MyGS, not the Steam app.
    assert!(recipe.proton_without_steam_input);
    let recipe = resolve_windows_launch(request(
        &proton,
        Some(ProtonContext::Umu {
            executable: &wine.path,
            game_id: "umu-default",
            store: Some("egs"),
        }),
    ))
    .unwrap();
    assert_eq!(recipe.executable, wine.path);
    assert_eq!(recipe.env["STORE"], "egs");
    assert!(recipe.proton_without_steam_input);
    assert!(!recipe.env.contains_key(STEAM_COMPAT_LIBRARY_PATHS));
    assert_eq!(&recipe.args[1..], args);
}

#[test]
fn environment_leases_are_persistent_exclusive_and_do_not_delete_prefixes() {
    let temp = tempfile::tempdir().unwrap();
    let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
    let environment = store.create("game", WindowsArch::Win64).unwrap();
    fs::write(environment.prefix.join("newer-save"), "progress").unwrap();
    store
        .acquire("game", "installer-1", EnvironmentOperation::Installer)
        .unwrap();
    assert!(
        store
            .acquire("game", "game-2", EnvironmentOperation::Game)
            .is_err()
    );
    assert!(store.remove_record("game").is_err());
    assert!(store.release("game", "wrong-owner").is_err());
    store.release("game", "installer-1").unwrap();
    store.remove_record("game").unwrap();
    assert!(environment.prefix.join("newer-save").is_file());
    assert!(store.create("../escape", WindowsArch::Win64).is_err());
    assert!(
        store.create("game", WindowsArch::Win64).is_err(),
        "never reuse a retained prefix silently"
    );
}

#[test]
fn installer_msi_and_patch_reuse_environment_and_require_explicit_final_executable() {
    let temp = tempfile::tempdir().unwrap();
    let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
    let installers = InstallerStore::new(temp.path().join("config"));
    let environment = store.create("game", WindowsArch::Win64).unwrap();
    let source = temp.path().join("setup.msi");
    fs::write(&source, "fixture").unwrap();
    let session = InstallerSession {
        id: "install-1".into(),
        game_id: None,
        environment_id: environment.id.clone(),
        source: source.clone(),
        kind: InstallerKind::Msi,
        runner: runner(temp.path(), RunnerKind::Wine),
        state: InstallerState::Running,
        selected_executable: None,
    };
    let running = installers.begin(session.clone(), &store).unwrap();
    let recipe = resolve_installer_launch(
        None,
        &running,
        &environment,
        None,
        &["PROPERTY=space value".into()],
        BTreeMap::new(),
        store.runtime_overlays(),
        &CompatibilityConfig::default(),
    )
    .unwrap();
    assert_eq!(
        recipe.args,
        vec![
            "msiexec",
            "/i",
            source.to_str().unwrap(),
            "PROPERTY=space value"
        ]
    );
    assert_eq!(
        recipe.env["WINEPREFIX"],
        environment.prefix.to_string_lossy()
    );
    assert!(installers.begin(session.clone(), &store).is_err());
    let finished = installers
        .finish("install-1", InstallerState::AwaitingExecutable, &store)
        .unwrap();
    assert!(finished.selected_executable.is_none());
    assert!(installers.select_executable("install-1", source).is_err());
    let exe = environment.prefix.join("game.exe");
    fs::write(&exe, "game").unwrap();
    assert_eq!(
        installers
            .select_executable("install-1", exe)
            .unwrap()
            .state,
        InstallerState::Succeeded
    );
    let mut patch = session;
    patch.id = "patch-2".into();
    installers.begin(patch, &store).unwrap();
    installers.cancel("patch-2", &store).unwrap();
    assert!(store.record("game").unwrap().lease.is_none());
    assert!(environment.prefix.join("game.exe").is_file());
}

#[test]
fn missing_media_invalid_environment_and_migration_fail_closed() {
    let temp = tempfile::tempdir().unwrap();
    let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
    let environment = store.create("game", WindowsArch::Win64).unwrap();
    let sessions = InstallerStore::new(temp.path().join("config"));
    let session = InstallerSession {
        id: "install-1".into(),
        game_id: None,
        environment_id: environment.id.clone(),
        source: temp.path().join("missing.exe"),
        kind: InstallerKind::Exe,
        runner: runner(temp.path(), RunnerKind::Wine),
        state: InstallerState::Running,
        selected_executable: None,
    };
    assert!(sessions.begin(session, &store).is_err());
    assert!(store.record("game").unwrap().lease.is_none());
    assert_eq!(
        fs::metadata(temp.path().join("config/environments/game.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    // A tool change an older version left behind, in its running and its failed form.
    let left = |state: &str, lease: serde_json::Value| {
        fs::write(
            temp.path().join("config/environments/game.json"),
            serde_json::json!({
                "profile": {
                    "id": "game", "prefix": environment.prefix, "architecture": "win64",
                    "components": {"dxvk": "runnerDefault", "vkd3d": "runnerDefault"},
                    "state": state
                },
                "adoption": null, "lease": lease,
                "migration": {"id": "migrate-1", "fromRunner": "wine-1", "toRunner": "wine-2"},
                "runnerBinding": null, "runnerLayout": null, "preparedMigration": null
            })
            .to_string(),
        )
        .unwrap();
    };
    left(
        "migrating",
        serde_json::json!({"operationId": "migrate-1", "operation": "migration", "owner": null}),
    );
    assert!(store.load("game").unwrap().ensure_ready().is_err());
    assert!(
        store
            .acquire("game", "play", EnvironmentOperation::Game)
            .is_err()
    );
    left("recoveryRequired", serde_json::Value::Null);
    let record = store.record("game").unwrap();
    assert_eq!(record.profile.state, EnvironmentState::RecoveryRequired);
    assert_eq!(record.migration.unwrap().from_runner, "wine-1");
    assert!(
        store
            .acquire("game", "play", EnvironmentOperation::Game)
            .is_err()
    );
    assert!(environment.prefix.is_dir());
}

#[test]
fn explicit_adoption_preserves_prefix_and_rejects_duplicate_aliases() {
    let temp = tempfile::tempdir().unwrap();
    let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
    let prefix = temp.path().join("legacy-prefix");
    fs::create_dir(&prefix).unwrap();
    fs::write(prefix.join("save.dat"), "new progress").unwrap();
    let profile = EnvironmentProfile {
        id: "adopted".into(),
        name: None,
        prefix: prefix.clone(),
        architecture: WindowsArch::Win64,
        components: Default::default(),
        state: EnvironmentState::Ready,
    };
    store
        .adopt(profile.clone(), "epicgames", "game-id")
        .unwrap();
    assert_eq!(
        store.record("adopted").unwrap().adoption.unwrap().source_id,
        "game-id"
    );
    let alias = temp.path().join("alias");
    std::os::unix::fs::symlink(prefix, &alias).unwrap();
    assert!(
        store
            .adopt(
                EnvironmentProfile {
                    id: "another".into(),
                    prefix: alias,
                    ..profile
                },
                "steam",
                "123"
            )
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(store.load("adopted").unwrap().prefix.join("save.dat")).unwrap(),
        "new progress"
    );
    let restored = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
    store
        .acquire("adopted", "running-game", EnvironmentOperation::Game)
        .unwrap();
    assert!(
        restored
            .acquire("adopted", "installer", EnvironmentOperation::Installer)
            .is_err()
    );
}

#[test]
fn game_lease_handoff_requires_live_owner_and_exact_operation() {
    let temp = tempfile::tempdir().unwrap();
    let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
    store.create("game", WindowsArch::Win64).unwrap();
    let lease = store
        .acquire("game", "play", EnvironmentOperation::Game)
        .unwrap();
    assert!(lease.owner.unwrap().is_alive().unwrap());
    assert!(
        store
            .handoff_game("game", "wrong", EnvironmentLeaseOwner::current().unwrap())
            .is_err()
    );
    assert!(
        store
            .handoff_game(
                "game",
                "play",
                EnvironmentLeaseOwner {
                    pid: std::process::id(),
                    birth_ticks: 0
                }
            )
            .is_err()
    );
    store
        .handoff_game("game", "play", EnvironmentLeaseOwner::current().unwrap())
        .unwrap();
    store.release("game", "play").unwrap();
    store
        .acquire("game", "installer", EnvironmentOperation::Installer)
        .unwrap();
    assert!(
        store
            .handoff_game(
                "game",
                "installer",
                EnvironmentLeaseOwner::current().unwrap()
            )
            .is_err()
    );
}

#[test]
fn a_half_made_setup_is_finished_and_any_content_still_refuses() {
    let temp = tempfile::tempdir().unwrap();
    let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
    let prefixes = temp.path().join("data/environments");
    // Creation stopped after the folder, or after its pfx link, and before the record.
    for (id, linked) in [("bare", false), ("linked", true)] {
        fs::create_dir_all(prefixes.join(id)).unwrap();
        if linked {
            std::os::unix::fs::symlink(".", prefixes.join(id).join("pfx")).unwrap();
        }
        let made = store.create(id, WindowsArch::Win64).unwrap();
        made.ensure_ready().unwrap();
        assert_eq!(
            fs::read_link(made.prefix.join("pfx")).unwrap(),
            Path::new(".")
        );
        assert_eq!(
            fs::metadata(&made.prefix).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    fs::create_dir_all(prefixes.join("saves/pfx")).unwrap();
    fs::create_dir_all(prefixes.join("file")).unwrap();
    fs::write(prefixes.join("file/slot.sav"), "progress").unwrap();
    std::os::unix::fs::symlink(prefixes.join("file"), prefixes.join("link")).unwrap();
    for id in ["saves", "file", "link"] {
        assert!(store.create(id, WindowsArch::Win64).is_err(), "{id}");
    }
    assert_eq!(
        fs::read(prefixes.join("file/slot.sav")).unwrap(),
        b"progress"
    );
}
