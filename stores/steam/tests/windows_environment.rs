#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_store_steam::{Launch, OwnedGame, steam};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

fn executable(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "fixture").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn game(root: &Path, config: &Path) -> OwnedGame {
    let install = root.join("steamapps/common/Fixture");
    fs::create_dir_all(&install).unwrap();
    fs::write(install.join("game.exe"), "fixture").unwrap();
    executable(&root.join("linux64/steamclient.so"));
    let proton = config.join("GE-Proton10-1/proton");
    executable(&proton);
    mygs_runners::CompatibilityConfig {
        default_runner: mygs_runners::RunnerKind::Proton,
        family: "ge-proton".into(),
        version: proton.to_str().unwrap().into(),
        custom_runner_paths: vec![proton],
        esync: false,
        components: mygs_runners::ComponentSettings {
            dxvk: mygs_runners::ComponentChoice::Disabled,
            ..Default::default()
        },
        ..Default::default()
    }
    .save(config)
    .unwrap();
    OwnedGame {
        app_id: "620".into(),
        installed: true,
        platform: "windows".into(),
        install_path: Some(install.clone()),
        launch: Some(Launch {
            executable: install.join("game.exe"),
            cwd: install,
            args: vec!["--fixture".into()],
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn mygs_proton_launch_and_retry_use_the_installation_library() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    let library = dir.path().join("MyGS Games");
    let client = dir.path().join("Steam");
    let mut game = game(&library, &config);
    fs::create_dir_all(library.join("steamapps/compatdata/620")).unwrap();
    game.required_prerequisites = vec!["steam_shared_app:4099820".into()];
    executable(&client.join("linux64/steamclient.so"));

    let recipe = steam::owned_launch_with_roots(&game, &config, &[client]).unwrap();
    let key = "STEAM_COMPAT_LIBRARY_PATHS";
    let apps = library.join("steamapps");
    assert_eq!(recipe.env.get(key).map(String::as_str), apps.to_str());
    let id = mygs_library::sha256_hex("steam:620");
    mygs_runners::save_game_settings(
        &config,
        &id,
        &mygs_runners::GameSettings {
            env: vec![format!("{key}=/injected")],
            ..Default::default()
        },
    )
    .unwrap();
    let resolved = steam::with_compatibility(&recipe, &config, &id).unwrap();
    assert_eq!(resolved.env.get(key).map(String::as_str), apps.to_str());
}

#[test]
fn selected_registered_environment_uses_shared_recipe_without_mutating_discovery() {
    let t = tempfile::tempdir().unwrap();
    let config = t.path().join("config");
    let steam_root = t.path().join("Steam");
    let game = game(&steam_root, &config);
    let store = mygs_runners::EnvironmentStore::new(config.clone(), t.path().join("data"));
    let profile = store
        .create("selected", mygs_runners::WindowsArch::Win64)
        .unwrap();
    mygs_runners::save_game_settings(
        &config,
        &mygs_library::sha256_hex("steam:620"),
        &mygs_runners::GameSettings {
            environment_id: Some(profile.id.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let record = config.join("environments/selected.json");
    let before = fs::read(&record).unwrap();
    let recipe =
        steam::owned_launch_with_roots(&game, &config, std::slice::from_ref(&steam_root)).unwrap();
    assert_eq!(
        recipe.env["STEAM_COMPAT_DATA_PATH"],
        profile.prefix.to_str().unwrap()
    );
    assert_eq!(
        recipe.env["STEAM_COMPAT_CLIENT_INSTALL_PATH"],
        steam_root.to_str().unwrap()
    );
    assert_eq!(recipe.env["MYGS_ENVIRONMENT_ID"], "selected");
    // Esync and Fsync are always on.
    assert_eq!(recipe.env["WINEESYNC"], "1");
    assert_eq!(recipe.env["PROTON_NO_ESYNC"], "");
    assert!(!recipe.env.contains_key("PROTON_USE_WINED3D"));
    assert_eq!(
        recipe.args,
        [
            "waitforexitandrun",
            game.launch.as_ref().unwrap().executable.to_str().unwrap(),
            "--fixture"
        ]
    );
    assert_eq!(fs::read(&record).unwrap(), before);
    assert!(!steam_root.join("steamapps/compatdata/620").exists());
    mygs_runners::save_game_settings(
        &config,
        &mygs_library::sha256_hex("steam:620"),
        &mygs_runners::GameSettings::default(),
    )
    .unwrap();
    assert!(
        steam::with_compatibility(&recipe, &config, &mygs_library::sha256_hex("steam:620"))
            .unwrap_err()
            .to_string()
            .contains("selection changed")
    );
}

#[test]
fn external_steam_prefix_stays_unregistered_and_provider_cannot_assign_ownership() {
    let t = tempfile::tempdir().unwrap();
    let config = t.path().join("config");
    let root = t.path().join("Steam");
    let mut game = game(&root, &config);
    let prefix = root.join("steamapps/compatdata/620");
    fs::create_dir_all(&prefix).unwrap();
    fs::write(prefix.join("save"), "existing progress").unwrap();
    let recipe =
        steam::owned_launch_with_roots(&game, &config, std::slice::from_ref(&root)).unwrap();
    assert_eq!(
        recipe.env["STEAM_COMPAT_DATA_PATH"],
        prefix.to_str().unwrap()
    );
    assert_eq!(recipe.env["WINEESYNC"], "1");
    assert_eq!(recipe.env["PROTON_USE_WINED3D"], "1");
    assert!(!recipe.env.contains_key("MYGS_ENVIRONMENT_ID"));
    assert!(!config.join("environments").exists());
    assert_eq!(
        fs::read_to_string(prefix.join("save")).unwrap(),
        "existing progress"
    );
    let store = mygs_runners::EnvironmentStore::new(config.clone(), t.path().join("data"));
    store
        .create("selected", mygs_runners::WindowsArch::Win64)
        .unwrap();
    mygs_runners::save_game_settings(
        &config,
        &mygs_library::sha256_hex("steam:620"),
        &mygs_runners::GameSettings {
            environment_id: Some("selected".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let changed =
        steam::with_compatibility(&recipe, &config, &mygs_library::sha256_hex("steam:620"))
            .unwrap();
    assert_eq!(changed.env["MYGS_ENVIRONMENT_ID"], "selected");
    assert!(!changed.env.contains_key("PROTON_USE_WINED3D"));
    game.launch
        .as_mut()
        .unwrap()
        .env
        .insert("MYGS_ENVIRONMENT_ID".into(), "forged".into());
    assert!(steam::owned_launch_with_roots(&game, &config, &[root]).is_err());
}

fn official_recipe(root: &Path) -> steam::SteamLaunch {
    let executable = root.join("official/Proton/proton");
    executable_fixture(&executable);
    let directory = root.join("steamapps/common/Fixture");
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("game.exe"), "fixture").unwrap();
    let prefix = root.join("steamapps/compatdata/620");
    fs::create_dir_all(&prefix).unwrap();
    fs::write(prefix.join("save"), "existing progress").unwrap();
    steam::SteamLaunch {
        executable,
        args: vec![
            "waitforexitandrun".into(),
            directory.join("game.exe").to_str().unwrap().into(),
        ],
        cwd: directory,
        env: std::collections::BTreeMap::from([
            (
                "STEAM_COMPAT_DATA_PATH".into(),
                prefix.to_str().unwrap().into(),
            ),
            (
                "STEAM_COMPAT_CLIENT_INSTALL_PATH".into(),
                root.to_str().unwrap().into(),
            ),
            ("SteamAppId".into(), "620".into()),
        ]),
        stream_env: std::collections::BTreeMap::from([(
            "FIXTURE_STREAM_TARGET".into(),
            "unchanged".into(),
        )]),
        visibility: mss_session::ProcessVisibility::HostSteam,
        setup: None,
        shared_apps: vec![],
        missing_shared: vec![],
    }
}
fn executable_fixture(path: &Path) {
    executable(path);
}

#[test]
fn hybrid_existing_install_inherits_official_proton_when_unpinned_mygs_default_is_unavailable() {
    // The tool catalogue reads the real HOME and data folder. Run the body in a child with
    // an empty HOME, so a GE-Proton the owner's host installed cannot satisfy the default.
    const CHILD: &str = "MYGS_ISOLATED_PROTON_DEFAULT";
    if std::env::var_os(CHILD).is_none() {
        let home = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "hybrid_existing_install_inherits_official_proton_when_unpinned_mygs_default_is_unavailable",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("HOME", home.path())
            .env("XDG_DATA_HOME", home.path().join("data"))
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let config = t.path().join("config");
    let recipe = official_recipe(&t.path().join("Steam"));
    let id = mygs_library::sha256_hex("steam:620");
    for kind in [
        mygs_runners::RunnerKind::Proton,
        mygs_runners::RunnerKind::Wine,
    ] {
        mygs_runners::CompatibilityConfig {
            default_runner: kind,
            family: if kind == mygs_runners::RunnerKind::Wine {
                "wine"
            } else {
                "ge-proton"
            }
            .into(),
            version: "latest".into(),
            ..Default::default()
        }
        .save(&config)
        .unwrap();
        let before = fs::read(config.join("compatibility.json")).unwrap();
        assert!(steam::with_compatibility(&recipe, &config, &id).is_err());
        let inherited = steam::with_compatibility_attempt_for_backend(
            &recipe,
            &config,
            &id,
            None,
            mygs_store_steam::policy::Backend::Hybrid,
        )
        .unwrap();
        assert_eq!(inherited.executable, recipe.executable);
        assert_eq!(inherited.env, recipe.env);
        assert_eq!(inherited.stream_env, recipe.stream_env);
        assert_eq!(inherited.args, recipe.args);
        assert_eq!(fs::read(config.join("compatibility.json")).unwrap(), before);
        assert_eq!(
            fs::read_to_string(Path::new(&recipe.env["STEAM_COMPAT_DATA_PATH"]).join("save"))
                .unwrap(),
            "existing progress"
        );
        assert!(!config.join("environments").exists());
    }
}

#[test]
fn hybrid_inheritance_keeps_steams_tool_and_refuses_trials_and_stale_environments() {
    let t = tempfile::tempdir().unwrap();
    let config = t.path().join("config");
    let recipe = official_recipe(&t.path().join("Steam"));
    let id = mygs_library::sha256_hex("steam:620");
    let mut settings = mygs_runners::CompatibilityConfig {
        default_runner: mygs_runners::RunnerKind::Proton,
        family: "ge-proton".into(),
        version: t.path().join("missing/proton").to_str().unwrap().into(),
        ..Default::default()
    };
    settings.save(&config).unwrap();
    let apply = |recipe: &steam::SteamLaunch, attempt: Option<&str>| {
        steam::with_compatibility_attempt_for_backend(
            recipe,
            &config,
            &id,
            attempt,
            mygs_store_steam::policy::Backend::Hybrid,
        )
    };
    // Steam's installation keeps Steam's tool: a global MyGS pin does not apply.
    assert_eq!(apply(&recipe, None).unwrap().executable, recipe.executable);
    settings.version = "latest".into();
    settings.save(&config).unwrap();
    assert!(
        apply(&recipe, Some("missing-owner-trial")).is_err(),
        "one-attempt runner must stay required"
    );
    mygs_runners::save_game_settings(
        &config,
        &id,
        &mygs_runners::GameSettings {
            runtime: Some(settings),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        apply(&recipe, None).unwrap().env,
        recipe.env,
        "a per-game MyGS runtime does not replace Steam's tool"
    );
    mygs_runners::save_game_settings(&config, &id, &mygs_runners::GameSettings::default()).unwrap();
    let mut stale = recipe.clone();
    stale
        .env
        .insert("MYGS_ENVIRONMENT_ID".into(), "removed".into());
    assert!(
        apply(&stale, None).is_err(),
        "removed independent selection must not reuse old env"
    );
}

#[test]
fn installed_global_latest_does_not_change_the_official_clients_prefix_runtime() {
    let t = tempfile::tempdir().unwrap();
    let config = t.path().join("config");
    let recipe = official_recipe(&t.path().join("Steam"));
    let id = mygs_library::sha256_hex("steam:620");
    let alternative = t.path().join("GE-Proton99-1/proton");
    executable(&alternative);
    mygs_runners::CompatibilityConfig {
        default_runner: mygs_runners::RunnerKind::Proton,
        family: "ge-proton".into(),
        version: "latest".into(),
        custom_runner_paths: vec![alternative.clone()],
        ..Default::default()
    }
    .save(&config)
    .unwrap();
    mygs_runners::save_game_settings(
        &config,
        &id,
        &mygs_runners::GameSettings {
            extra_args: vec!["--owner-option".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let inherited = steam::with_compatibility_attempt_for_backend(
        &recipe,
        &config,
        &id,
        None,
        mygs_store_steam::policy::Backend::Hybrid,
    )
    .unwrap();
    assert_eq!(inherited.executable, recipe.executable);
    assert_ne!(inherited.executable, alternative);
    assert_eq!(inherited.env, recipe.env);
    assert_eq!(inherited.args.last().unwrap(), "--owner-option");
    assert_eq!(inherited.args.len(), recipe.args.len() + 1);
    assert_eq!(
        fs::read_to_string(Path::new(&recipe.env["STEAM_COMPAT_DATA_PATH"]).join("save")).unwrap(),
        "existing progress"
    );
}

#[test]
fn standalone_in_steams_prefix_keeps_steams_tool_even_with_a_pinned_mygs_runtime() {
    use mygs_store_steam::policy::{Backend, LaunchRequirement};
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let recipe = official_recipe(temp.path());
    let id = mygs_library::sha256_hex("steam:620");
    let pinned = temp.path().join("GE-Proton99-1/proton");
    executable(&pinned);
    mygs_runners::CompatibilityConfig {
        default_runner: mygs_runners::RunnerKind::Proton,
        family: "ge-proton".into(),
        version: pinned.to_str().unwrap().into(),
        custom_runner_paths: vec![pinned.clone()],
        ..Default::default()
    }
    .save(&config)
    .unwrap();
    let apply = |recipe: &steam::SteamLaunch, attempt: Option<&str>| {
        steam::with_compatibility_attempt_for_backend(
            recipe,
            &config,
            &id,
            attempt,
            Backend::Standalone,
        )
    };
    let standalone = apply(&recipe, None).unwrap();
    assert_eq!(standalone.executable, recipe.executable);
    assert_ne!(standalone.executable, pinned);
    assert_eq!(
        standalone.env["STEAM_COMPAT_DATA_PATH"],
        recipe.env["STEAM_COMPAT_DATA_PATH"]
    );
    assert!(!standalone.env.contains_key("MYGS_ENVIRONMENT_ID"));
    // A one-time runtime retry and a removed Steam tool still need an independent copy.
    for (recipe, attempt) in [
        (recipe.clone(), Some("owner-trial")),
        (
            steam::SteamLaunch {
                executable: temp.path().join("removed/proton"),
                ..recipe.clone()
            },
            None,
        ),
    ] {
        let error = apply(&recipe, attempt).unwrap_err();
        assert_eq!(
            error.downcast_ref::<LaunchRequirement>(),
            Some(&LaunchRequirement::IndependentEnvironment)
        );
    }
    assert_eq!(
        LaunchRequirement::IndependentEnvironment.code(),
        "steam-environment-required"
    );
}

/// an install script makes the game launch-ready with a step to run, and the
/// step runs once per prefix and script with the game's own compatibility tool.
#[tokio::test]
async fn install_script_is_a_step_that_runs_once_per_prefix_and_script() {
    let t = tempfile::tempdir().unwrap();
    let config = t.path().join("config");
    let root = t.path().join("Steam");
    let mut game = game(&root, &config);
    game.launch_readiness = "ready".into();
    game.install_scripts = vec!["installscript.vdf".into(), "missing.vdf".into()];
    let install = game.install_path.clone().unwrap().canonicalize().unwrap();
    let script = install.join("installscript.vdf");
    fs::copy(
        "tests/fixtures/install_scripts/rayman-legends-retold.vdf",
        &script,
    )
    .unwrap();
    let prefix = root.join("steamapps/compatdata/620");
    fs::create_dir_all(&prefix).unwrap();
    let recipe =
        steam::owned_launch_with_roots(&game, &config, std::slice::from_ref(&root)).unwrap();
    let setup = recipe.setup.clone().unwrap();
    assert_eq!(setup.scripts, std::slice::from_ref(&script));
    assert_eq!(setup.game, install.join("game.exe"));
    // A fake Proton that records each call; run through /bin/sh so a script another test
    // thread's fork holds open cannot fail with ETXTBSY.
    let calls = t.path().join("calls");
    let tool = t.path().join("proton");
    fs::write(&tool, format!("echo \"$@\" >> {}\n", calls.display())).unwrap();
    let mut args = vec![tool.to_string_lossy().into_owned()];
    args.extend(recipe.args.iter().cloned());
    let state = t.path().join("state");
    fs::create_dir_all(&state).unwrap();
    let prepare = || {
        mygs_store_steam::install_script::prepare(
            &state,
            "620",
            &setup,
            mygs_store_steam::install_script::Tool {
                executable: Path::new("/bin/sh"),
                args: &args,
                env: &recipe.env,
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(60),
                installers: true,
            },
        )
    };
    prepare().await.unwrap();
    let registry = "waitforexitandrun C:\\windows\\system32\\reg.exe add HKEY_CURRENT_USER\\SOFTWARE\\Ubisoft\\Launcher\\Installs\\99999 /f /reg:32\n";
    assert_eq!(fs::read_to_string(&calls).unwrap(), registry);
    prepare().await.unwrap();
    assert_eq!(fs::read_to_string(&calls).unwrap(), registry, "runs once");
    let record = state.join("install-scripts/620.json");
    assert_eq!(
        fs::metadata(&record).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::write(
        &script,
        "\"InstallScript\" { \"Registry\" { \"HKEY_CURRENT_USER\\\\Software\\\\Fixture\" { \"dword\" { \"Installed\" \"1\" } } } }",
    )
    .unwrap();
    prepare().await.unwrap();
    let last = fs::read_to_string(&calls).unwrap();
    let last = last.lines().last().unwrap();
    // A key with values is one `reg import` of a .reg file.
    assert!(
        last.contains("reg.exe import Z:") && last.ends_with(".reg /reg:32"),
        "a changed script runs again: {last}"
    );
    // Repair forgets the record, so the next launch runs the script again.
    mygs_store_steam::install_script::forget(&state, "620");
    assert!(!record.exists());
}

/// Rayman Legends Retold's prerequisites, its
/// install script and the shared apps 228980 and 4099820, no longer block its launch.
#[test]
fn rayman_legends_retold_launches_without_its_shared_apps() {
    let t = tempfile::tempdir().unwrap();
    let config = t.path().join("config");
    let root = t.path().join("Steam");
    let mut game = game(&root, &config);
    game.app_id = "4084710".into();
    fs::create_dir_all(root.join("steamapps/compatdata/4084710")).unwrap();
    let install = game.install_path.clone().unwrap();
    fs::copy(
        "tests/fixtures/install_scripts/rayman-legends-retold.vdf",
        install.join("installscript.vdf"),
    )
    .unwrap();
    game.install_scripts = vec!["installscript.vdf".into()];
    game.required_prerequisites = ["228980", "228980", "228980", "228980", "4099820"]
        .map(|app| format!("steam_shared_app:{app}"))
        .to_vec();
    // An older helper's readiness for the same list.
    game.launch_readiness = "requires_prerequisites".into();
    let recipe =
        steam::owned_launch_with_roots(&game, &config, std::slice::from_ref(&root)).unwrap();
    assert_eq!(recipe.shared_apps, ["228980", "4099820"]);
    assert!(recipe.setup.is_some());
    game.install_scripts.clear();
    let recipe =
        steam::owned_launch_with_roots(&game, &config, std::slice::from_ref(&root)).unwrap();
    assert_eq!(recipe.missing_shared, ["228980", "4099820"]);
    assert!(recipe.setup.unwrap().scripts.is_empty());
    for blocking in ["base_game", "launch_configuration"] {
        game.required_prerequisites.push(blocking.into());
        assert!(
            steam::owned_launch_with_roots(&game, &config, std::slice::from_ref(&root)).is_err(),
            "{blocking}"
        );
        game.required_prerequisites.pop();
    }
}

/// An EA game bought on Steam launches a `steam2ea://` link. Proton's steam.exe gets
/// the link as its target, as Steam does, in the installation folder; install scripts find it.
#[test]
fn a_steam_link_launch_hands_the_link_to_proton_in_the_installation() {
    let t = tempfile::tempdir().unwrap();
    let config = t.path().join("config");
    let root = t.path().join("Steam");
    let mut game = game(&root, &config);
    let install = game.install_path.clone().unwrap();
    fs::write(install.join("installScript.vdf"), "\"InstallScript\" {}").unwrap();
    fs::create_dir_all(root.join("steamapps/compatdata/620")).unwrap();
    let link = "steam2ea://launchgame/620?platform=steam&theme=un2";
    game.install_scripts = vec!["installScript.vdf".into()];
    game.launch = Some(Launch {
        executable: link.into(),
        cwd: install.clone(),
        ..Default::default()
    });
    let recipe =
        steam::owned_launch_with_roots(&game, &config, std::slice::from_ref(&root)).unwrap();
    assert!(recipe.executable.ends_with("proton"));
    assert_eq!(recipe.args, ["waitforexitandrun", link]);
    assert_eq!(recipe.cwd, install.canonicalize().unwrap());
    assert_eq!(recipe.env["SteamAppId"], "620");
    assert_eq!(recipe.setup.as_ref().unwrap().game, Path::new(link));
    // An owner-selected environment re-resolves the same link.
    let store = mygs_runners::EnvironmentStore::new(config.clone(), t.path().join("data"));
    store
        .create("selected", mygs_runners::WindowsArch::Win64)
        .unwrap();
    let id = mygs_library::sha256_hex("steam:620");
    mygs_runners::save_game_settings(
        &config,
        &id,
        &mygs_runners::GameSettings {
            environment_id: Some("selected".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let changed = steam::with_compatibility(&recipe, &config, &id).unwrap();
    assert_eq!(changed.args, ["waitforexitandrun", link]);
    assert_eq!(changed.env["MYGS_ENVIRONMENT_ID"], "selected");

    // Never for a Linux game, a bad scheme, or a working directory outside the installation.
    for (platform, executable, cwd) in [
        ("linux", link, install.clone()),
        ("windows", "file:///etc/passwd", install.clone()),
        ("windows", "steam://run/620", install.clone()),
        ("windows", link, t.path().to_path_buf()),
    ] {
        game.platform = platform.into();
        game.launch = Some(Launch {
            executable: executable.into(),
            cwd,
            ..Default::default()
        });
        assert!(
            steam::owned_launch_with_roots(&game, &config, std::slice::from_ref(&root)).is_err(),
            "{platform} {executable}"
        );
    }
}
