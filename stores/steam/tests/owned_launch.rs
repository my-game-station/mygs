#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_store_steam::{Launch, OwnedGame, steam};
use std::{fs, os::unix::fs::PermissionsExt};
#[test]
fn generates_owned_native_launch_without_shell_handoff_and_keeps_explicit_recipe() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("game");
    fs::write(&exe, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let game = OwnedGame {
        app_id: "620".into(),
        title: "Fixture".into(),
        installed: true,
        install_path: Some(dir.path().to_path_buf()),
        platform: "linux".into(),
        launch: Some(Launch {
            executable: exe.clone(),
            args: vec!["argument with spaces".into()],
            cwd: dir.path().to_path_buf(),
            env: Default::default(),
        }),
        ..Default::default()
    };
    let launch = steam::owned_launch(&game, dir.path()).unwrap();
    assert_eq!(launch.executable, exe);
    assert_eq!(launch.args, ["argument with spaces"]);
    assert_eq!(launch.env["SteamAppId"], "620");
    let mut unsafe_game = game.clone();
    unsafe_game
        .launch
        .as_mut()
        .unwrap()
        .args
        .push("steam://run/620".into());
    assert!(steam::owned_launch(&unsafe_game, dir.path()).is_err());
}
#[test]
fn missing_prerequisites_and_executable_escapes_never_become_ready() {
    let dir = tempfile::tempdir().unwrap();
    let game = OwnedGame {
        app_id: "620".into(),
        installed: true,
        install_path: Some(dir.path().into()),
        required_prerequisites: vec!["vcredist".into()],
        ..Default::default()
    };
    assert!(steam::owned_launch(&game, dir.path()).is_err());
}

fn executable(path: &std::path::Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "fixture").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn official_install(root: &std::path::Path, user_config: &str) -> std::path::PathBuf {
    let install = root.join("steamapps/common/Fixture");
    fs::create_dir_all(&install).unwrap();
    fs::write(root.join("steamapps/appmanifest_620.acf"), format!(
        "\"AppState\" {{ \"appid\" \"620\" \"name\" \"Fixture\" \"StateFlags\" \"4\" \"installdir\" \"Fixture\" \"UserConfig\" {{ {user_config} }} }}"
    )).unwrap();
    install
}

#[test]
fn reconciles_official_native_install_from_owned_appinfo_without_changing_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let install = official_install(dir.path(), "\"language\" \"english\"");
    let exe = install.join("bin/game");
    executable(&exe);
    let owned = OwnedGame {
        app_id: "620".into(),
        title: "Fixture".into(),
        platform: "linux".into(),
        launch_configs: vec![serde_json::json!({
            "executable":"bin/game", "workingdir":"bin", "arguments":"--name \"argument with spaces\" ''",
            "config":{"oslist":"linux", "osarch":"64"}
        })],
        ..Default::default()
    };
    let mut games = steam::discover(&[dir.path().into()], &Default::default());
    steam::merge_owned(&mut games, std::slice::from_ref(&owned), dir.path());
    assert_eq!(games.len(), 1);
    let launch = games[0]
        .launch
        .as_ref()
        .expect("official installation should be playable");
    assert_eq!(launch.executable, exe);
    assert_eq!(launch.cwd, install.join("bin"));
    assert_eq!(launch.args, ["--name", "argument with spaces", ""]);
    assert!(games[0].installed);
    assert!(!owned.installed);
    assert!(owned.install_path.is_none());
}

#[test]
fn finds_required_runtime_in_the_games_own_steam_library() {
    let dir = tempfile::tempdir().unwrap();
    let install = official_install(dir.path(), "");
    let exe = install.join("game");
    executable(&exe);
    let runtime = dir
        .path()
        .join("steamapps/common/SteamLinuxRuntime_sniper/_v2-entry-point");
    executable(&runtime);
    let game = OwnedGame {
        app_id: "620".into(),
        installed: true,
        platform: "linux".into(),
        install_path: Some(install.clone()),
        required_runtime: Some("1628350".into()),
        launch: Some(Launch {
            executable: exe.clone(),
            cwd: install,
            ..Default::default()
        }),
        ..Default::default()
    };
    let launch =
        steam::owned_launch(&game, dir.path()).expect("runtime in game library should resolve");
    assert_eq!(launch.executable, runtime);
    assert_eq!(
        launch.args,
        ["--verb=waitforexitandrun", "--", exe.to_str().unwrap()]
    );
}

#[test]
fn manifest_windows_override_uses_proton_with_existing_prefix_and_arguments_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Steam");
    executable(&root.join("linux64/steamclient.so"));
    let install = official_install(
        &root,
        "\"platform_override_source\" \"windows\" \"platform_override_dest\" \"linux\"",
    );
    executable(&install.join("native"));
    fs::write(install.join("game.exe"), "fixture windows executable").unwrap();
    let proton = dir.path().join("GE-Proton10-1/proton");
    executable(&proton);
    mygs_runners::CompatibilityConfig {
        default_runner: mygs_runners::RunnerKind::Proton,
        family: "ge-proton".into(),
        version: proton.to_str().unwrap().into(),
        custom_runner_paths: vec![proton.clone()],
        ..Default::default()
    }
    .save(dir.path())
    .unwrap();
    mygs_runners::save_game_settings(
        dir.path(),
        &mygs_library::sha256_hex("steam:620"),
        &mygs_runners::GameSettings {
            extra_args: vec!["--extra".into()],
            env: vec!["DXVK_HUD=fps".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let prefix = root.join("steamapps/compatdata/620");
    fs::create_dir_all(&prefix).unwrap();
    fs::write(prefix.join("existing-save"), "keep").unwrap();
    let owned = OwnedGame {
        app_id: "620".into(),
        platform: "linux".into(),
        launch_configs: vec![
            serde_json::json!({"executable":"native","config":{"oslist":"linux"}}),
            serde_json::json!({"executable":"game.exe","arguments":"--label \"hello world\"","config":{"oslist":"windows"}}),
        ],
        ..Default::default()
    };
    let roots = [root.clone()];
    let mut games = steam::discover(&roots, &Default::default());
    steam::merge_owned_with_roots(&mut games, &[owned], dir.path(), &roots);
    let launch = games[0]
        .launch
        .as_ref()
        .expect("Windows override should produce an owned Proton launch");
    assert_eq!(launch.executable, proton);
    assert_eq!(
        launch.args,
        [
            "waitforexitandrun",
            install.join("game.exe").to_str().unwrap(),
            "--label",
            "hello world"
        ]
    );
    assert_eq!(
        launch.env["STEAM_COMPAT_DATA_PATH"],
        prefix.to_str().unwrap()
    );
    let effective = steam::with_compatibility(launch, dir.path(), &games[0].id).unwrap();
    assert_eq!(effective.args.last().unwrap(), "--extra");
    assert_eq!(effective.args.iter().filter(|a| *a == "--extra").count(), 1);
    assert_eq!(
        effective.env["DXVK_HUD"], "fps",
        "the game's own variables apply"
    );
    assert_eq!(
        fs::read_to_string(prefix.join("existing-save")).unwrap(),
        "keep"
    );
}

#[test]
fn existing_windows_files_override_uninstalled_native_metadata_and_wine_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let install = official_install(dir.path(), "");
    fs::write(install.join("game.exe"), "fixture").unwrap();
    mygs_runners::CompatibilityConfig {
        default_runner: mygs_runners::RunnerKind::Wine,
        family: "wine".into(),
        ..Default::default()
    }
    .save(dir.path())
    .unwrap();
    let owned = OwnedGame {
        app_id: "620".into(),
        platform: "linux".into(),
        launch_configs: vec![
            serde_json::json!({"executable":"missing-native","config":{"oslist":"linux"}}),
            serde_json::json!({"executable":"game.exe","config":{"oslist":"windows"}}),
        ],
        ..Default::default()
    };
    let mut games = steam::discover(&[dir.path().into()], &Default::default());
    steam::merge_owned_with_roots(&mut games, &[owned], dir.path(), &[dir.path().into()]);
    assert!(games[0].launch.is_none());
    assert!(
        games[0].reason.contains("requires Proton"),
        "{}",
        games[0].reason
    );
}

#[test]
fn configured_root_libraryfolders_resolves_required_runtime_in_secondary_library() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("custom-Steam");
    let install = official_install(&root, "");
    let secondary = dir.path().join("secondary-library");
    let runtime = secondary.join("steamapps/common/SteamLinuxRuntime_soldier/_v2-entry-point");
    executable(&runtime);
    fs::write(
        root.join("steamapps/libraryfolders.vdf"),
        format!(
            "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} }}",
            secondary.display()
        ),
    )
    .unwrap();
    let exe = install.join("native");
    executable(&exe);
    let game = OwnedGame {
        app_id: "620".into(),
        installed: true,
        platform: "linux".into(),
        install_path: Some(install.clone()),
        required_runtime: Some("1391110".into()),
        launch: Some(Launch {
            executable: exe,
            cwd: install,
            ..Default::default()
        }),
        ..Default::default()
    };
    let launch = steam::owned_launch_with_roots(&game, dir.path(), &[root]).unwrap();
    assert_eq!(launch.executable, runtime);
}

#[test]
fn unsafe_or_unavailable_appinfo_never_becomes_playable() {
    let dir = tempfile::tempdir().unwrap();
    let install = official_install(dir.path(), "");
    executable(&install.join("native"));
    executable(&install.join("sh"));
    fs::create_dir_all(install.join("bin")).unwrap();
    for config in [
        serde_json::json!({"executable":"bin/../native"}),
        serde_json::json!({"executable":"/bin/sh"}),
        serde_json::json!({"executable":"sh","arguments":"-c 'game'"}),
        serde_json::json!({"executable":"native","workingdir":"missing"}),
        serde_json::json!({"executable":"native","workingdir":42}),
        serde_json::json!({"executable":"missing"}),
        serde_json::json!({"executable":"native","arguments":"\"unmatched"}),
        serde_json::json!({"executable":"native","arguments":"steam://run/620"}),
    ] {
        let game = OwnedGame {
            app_id: "620".into(),
            installed: true,
            install_path: Some(install.clone()),
            launch_configs: vec![config.clone()],
            ..Default::default()
        };
        assert!(
            steam::owned_launch_with_roots(&game, dir.path(), &[dir.path().into()]).is_err(),
            "accepted {config}"
        );
    }
}

#[test]
fn explicit_discovery_recipe_is_not_replaced_by_owned_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let install = official_install(dir.path(), "");
    let explicit = install.join("explicit");
    executable(&explicit);
    let recipes =
        serde_json::json!({"620":{"executable":explicit,"args":["--explicit"],"cwd":install}});
    let mut games = steam::discover(&[dir.path().into()], recipes.as_object().unwrap());
    steam::merge_owned(
        &mut games,
        &[OwnedGame {
            app_id: "620".into(),
            ..Default::default()
        }],
        dir.path(),
    );
    let launch = games[0].launch.as_ref().unwrap();
    assert_eq!(launch.executable, explicit);
    assert_eq!(launch.args, ["--explicit"]);
}
