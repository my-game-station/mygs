use super::super::{Art, Entry, LibraryInputs};
use super::*;
use crate::CaptureMethod;
use crate::feature::TrustedClient;
use crate::host_library::page_standard::{Play, StandardContext};
use mygs_extension::supervisor::Timeouts;
use mygs_library::LibraryGame;
use mygs_page::standard::Applied;
use mygs_runners::standard::{Capture, Runner};

#[test]
fn steam_launch_requests_only_missing_shared_apps_for_mygs_installations() {
    use mygs_store_steam::install_script::{Setup, SharedScripts};
    use mygs_store_steam::installation::Manager;
    let shared = |app: &str| SharedScripts {
        app: app.into(),
        depot_manifests: Default::default(),
        install: format!("/fixture/{app}").into(),
        scripts: vec![],
    };
    let launch = mygs_store_steam::steam::SteamLaunch {
        executable: "/fixture/game".into(),
        args: vec![],
        cwd: "/fixture".into(),
        env: Default::default(),
        stream_env: Default::default(),
        visibility: ProcessVisibility::Private,
        setup: Some(Setup {
            scripts: vec![],
            shared: vec![shared("41"), shared("4099820")],
            language: "english".into(),
            install: "/fixture".into(),
            game: "/fixture/game.exe".into(),
        }),
        shared_apps: vec!["41".into(), "4099820".into()],
        missing_shared: vec!["41".into(), "4099820".into()],
    };
    let apps = |session: &SessionPlan| -> Vec<String> {
        let setup: Setup =
            serde_json::from_value(session.applied[crate::resolver::STEAM_INSTALL_SCRIPTS].clone())
                .unwrap();
        setup.shared.into_iter().map(|s| s.app).collect()
    };
    let mut managed = SessionPlan::steam();
    record_steam_setup(&mut managed, &launch, Manager::Mygs);
    assert_eq!(
        managed.applied["steam_missing_shared"],
        json!(["41", "4099820"])
    );
    assert_eq!(apps(&managed), ["41", "4099820"]);
    let mut external = SessionPlan::steam();
    record_steam_setup(&mut external, &launch, Manager::Steam);
    assert!(!external.applied.contains_key("steam_missing_shared"));
}

#[test]
fn only_route_launch_actions_fix_the_route_for_one_launch() {
    use mygs_store_steam::policy::Backend::{Hybrid, Standalone};
    assert_eq!(launch_action_route(Some("steam-client")), Some(Hybrid));
    assert_eq!(launch_action_route(Some("standalone")), Some(Standalone));
    assert_eq!(
        launch_action_route(Some("standalone-cloud-retry")),
        Some(Standalone)
    );
    assert_eq!(launch_action_route(Some("cloud-retry")), None);
    assert_eq!(launch_action_route(None), None);
}

#[test]
fn local_windows_uses_shared_runtime_override_and_umu_without_execute_bit() {
    use mygs_runners::{CompatibilityConfig, GameSettings, RunnerKind};
    use std::{fs, os::unix::fs::PermissionsExt};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("config");
    let environments = mygs_runners::EnvironmentStore::new(root.clone(), temp.path().join("data"));
    environments
        .create("local-win", mygs_runners::WindowsArch::Win64)
        .unwrap();
    let exe = temp.path().join("game.exe");
    fs::write(&exe, "fixture").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o600)).unwrap();
    let mut game: mygs_library::local::LocalGame = serde_json::from_value(json!({"key":"test", "name":"Fixture", "executable":exe, "cwd":temp.path(), "args":["original argument"], "platform":"windows", "environment_id":"local-win"})).unwrap();
    let id = game.library_game().id;
    let wine = temp.path().join("wine");
    fs::write(&wine, "fixture").unwrap();
    fs::set_permissions(&wine, fs::Permissions::from_mode(0o700)).unwrap();
    CompatibilityConfig {
        default_runner: RunnerKind::Wine,
        family: "wine".into(),
        version: wine.to_string_lossy().into_owned(),
        ..Default::default()
    }
    .save(&root)
    .unwrap();
    let inherited = local_launch_recipe(&game, &id, &root, &environments).unwrap();
    assert_eq!(inherited.executable, wine);
    assert_eq!(inherited.args[1], "original argument");
    let proton = temp.path().join("GE-Proton10/proton");
    fs::create_dir_all(proton.parent().unwrap()).unwrap();
    fs::write(&proton, "fixture").unwrap();
    fs::write(
        proton.parent().unwrap().join("toolmanifest.vdf"),
        r#""manifest" { "compatmanager_layer_name" "proton" }"#,
    )
    .unwrap();
    fs::set_permissions(&proton, fs::Permissions::from_mode(0o700)).unwrap();
    let umu = temp.path().join("umu-run");
    fs::write(&umu, "fixture").unwrap();
    fs::set_permissions(&umu, fs::Permissions::from_mode(0o700)).unwrap();
    mygs_runners::save_game_settings(
        &root,
        &id,
        &GameSettings {
            runtime: Some(CompatibilityConfig {
                family: "ge-proton".into(),
                version: proton.to_string_lossy().into_owned(),
                umu_executable: Some(umu.clone()),
                ..Default::default()
            }),
            extra_args: vec!["per game".into()],
            env: vec!["DXVK_HUD=fps".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let overridden = local_launch_recipe(&game, &id, &root, &environments).unwrap();
    assert_eq!(overridden.executable, umu);
    assert_eq!(
        overridden.args,
        vec![
            exe.to_string_lossy().into_owned(),
            "original argument".into(),
            "per game".into()
        ]
    );
    assert_eq!(overridden.env["GAMEID"], "umu-default");
    assert_eq!(overridden.env["DXVK_HUD"], "fps");
    game.platform = mygs_library::local::LocalPlatform::Native;
    let native = local_launch_recipe(&game, &id, &root, &environments).unwrap();
    assert_eq!(native.executable, exe);
    assert_eq!(native.args, vec!["original argument", "per game"]);
    assert_eq!(
        native.env,
        [("DXVK_HUD".to_string(), "fps".to_string())].into()
    );
}

fn local_wine_fixture() -> (
    tempfile::TempDir,
    std::path::PathBuf,
    mygs_runners::EnvironmentStore,
    mygs_library::local::LocalGame,
    String,
) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("config");
    let environments = mygs_runners::EnvironmentStore::new(root.clone(), temp.path().join("data"));
    let exe = temp.path().join("game.exe");
    std::fs::write(&exe, "fixture").unwrap();
    let game: mygs_library::local::LocalGame = serde_json::from_value(json!({"key":"test", "name":"Fixture", "executable":exe, "cwd":temp.path(), "platform":"windows", "environment_id":"local-win"})).unwrap();
    let id = game.library_game().id;
    (temp, root, environments, game, id)
}

fn wine_config(paths: &[&Path], selected: &Path) -> mygs_runners::CompatibilityConfig {
    use std::os::unix::fs::PermissionsExt;
    for path in paths {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    mygs_runners::CompatibilityConfig {
        default_runner: mygs_runners::RunnerKind::Wine,
        family: "wine".into(),
        version: selected.to_string_lossy().into_owned(),
        custom_runner_paths: paths.iter().map(|p| p.to_path_buf()).collect(),
        ..Default::default()
    }
}

#[test]
fn local_windows_launch_prepares_an_environment_bound_to_another_tool() {
    let (temp, root, environments, game, id) = local_wine_fixture();
    let profile = environments
        .create("local-win", mygs_runners::WindowsArch::Win64)
        .unwrap();
    let (old, new) = (
        temp.path().join("wine-old/bin/wine"),
        temp.path().join("wine-new/bin/wine"),
    );
    let before = wine_config(&[&old, &new], &old);
    environments
        .bind_for_launch("local-win", &compat_runner(&before).unwrap())
        .unwrap();
    std::fs::write(profile.prefix.join("save.dat"), "progress").unwrap();
    wine_config(&[&old, &new], &new).save(&root).unwrap();
    let recipe = local_launch_recipe(&game, &id, &root, &environments).unwrap();
    assert_eq!(recipe.executable, new);
    let record = environments.record("local-win").unwrap();
    assert_eq!(record.runner_binding.unwrap().path, new);
    assert_eq!(
        std::fs::read(profile.prefix.join("save.dat")).unwrap(),
        b"progress"
    );
}

#[test]
fn a_missing_compatibility_tool_refuses_with_a_typed_code() {
    let (temp, root, environments, game, id) = local_wine_fixture();
    environments
        .create("local-win", mygs_runners::WindowsArch::Win64)
        .unwrap();
    let wine = temp.path().join("wine-gone/bin/wine");
    wine_config(&[&wine], &wine).save(&root).unwrap();
    std::fs::remove_file(&wine).unwrap();
    let error = local_launch_recipe(&game, &id, &root, &environments)
        .err()
        .unwrap();
    let refusal = error.downcast_ref::<StoreError>().unwrap();
    assert_eq!(refusal.code, codes::RUNTIME_REQUIRED);
    assert_eq!(refusal.message, "Compatibility tool missing");
}

use super::super::extension_environments::proton_fixture;

fn store_game(id: &str, exe: &Path) -> Game {
    Game {
        process_visibility: ProcessVisibility::Private,
        id: id.into(),
        name: "Store game".into(),
        executable: exe.to_path_buf(),
        args: vec!["-windowed".into()],
        cwd: Some(exe.parent().unwrap().to_path_buf()),
        env: [("FROM_PLAN".to_string(), "1".to_string())].into(),
    }
}

/// Plan Task 8: a `launch.plan` with `compat: proton` runs through the compatibility tool the
/// normal rules pick, in an environment MyGS made for the game and keeps for the next launch.
#[test]
fn a_proton_launch_plan_resolves_through_the_compatibility_tool() {
    let temp = tempfile::tempdir().unwrap();
    let (root, environments, exe, umu) = proton_fixture(temp.path());
    let id = "cd".repeat(32);
    let game = store_game(&id, &exe);
    let (first, through_umu) = compat_game(game.clone(), &root, &environments, &|| false).unwrap();
    assert!(through_umu);
    assert_eq!(first.executable, umu);
    assert_eq!(
        first.args,
        vec![exe.to_string_lossy().into_owned(), "-windowed".into()]
    );
    assert_eq!(first.env["GAMEID"], "umu-default");
    assert_eq!(first.env["FROM_PLAN"], "1");
    let environment = first.env["MYGS_ENVIRONMENT_ID"].clone();
    assert_eq!(environment, format!("game-{}", &id[..16]));
    assert_eq!(
        mygs_runners::game_settings(&root, &id)
            .unwrap()
            .environment_id
            .as_deref(),
        Some(environment.as_str())
    );
    // The next launch keeps the same environment (prefix).
    let (again, _) = compat_game(game, &root, &environments, &|| false).unwrap();
    assert_eq!(again.env["MYGS_ENVIRONMENT_ID"], environment);
}

/// The first launch records only the new environment: a setting changed while it is made stays.
#[test]
fn a_setting_changed_during_the_first_launch_is_kept() {
    let temp = tempfile::tempdir().unwrap();
    let (root, environments, exe, _) = proton_fixture(temp.path());
    let id = "ce".repeat(32);
    // Holds the launch between reading the settings and recording its environment.
    let making = mygs_runners::private_lock(&root.join("environments")).unwrap();
    std::thread::scope(|scope| {
        let launch = scope
            .spawn(|| compat_game(store_game(&id, &exe), &root, &environments, &|| false).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(300));
        mygs_runners::update_game_settings(&root, &id, |settings| {
            settings.extra_args = vec!["-changed".into()];
            Ok(())
        })
        .unwrap();
        drop(making);
        launch.join().unwrap();
    });
    let settings = mygs_runners::game_settings(&root, &id).unwrap();
    assert_eq!(settings.extra_args, ["-changed"]);
    assert_eq!(settings.environment_id, Some(format!("game-{}", &id[..16])));
}

/// A game of an extension that names a shared environment
/// still gets its own, recorded in its options.
#[test]
fn two_games_get_their_own_setups_even_where_an_extension_shares_one() {
    let temp = tempfile::tempdir().unwrap();
    let (root, environments, exe, _) = proton_fixture(temp.path());
    super::super::extension_environments::ensure(
        &environments,
        "teststore",
        "Test",
        &["main".to_owned()],
    )
    .unwrap();
    let mut ids = vec![];
    for id in ["ab".repeat(32), "ef".repeat(32)] {
        let game = compat_game(store_game(&id, &exe), &root, &environments, &|| false)
            .unwrap()
            .0;
        let own = mygs_runners::game_settings(&root, &id)
            .unwrap()
            .environment_id
            .unwrap();
        assert_eq!(game.env["MYGS_ENVIRONMENT_ID"], own);
        assert!(!mygs_runners::shared_environment(&own));
        ids.push(own);
    }
    assert_ne!(ids[0], ids[1], "one Windows setup per game");
}

#[test]
fn an_owner_choice_wins_over_the_shared_environment() {
    let temp = tempfile::tempdir().unwrap();
    let (root, environments, exe, _) = proton_fixture(temp.path());
    environments
        .create("mine", mygs_runners::WindowsArch::Win64)
        .unwrap();
    let id = "ab".repeat(32);
    mygs_runners::save_game_settings(
        &root,
        &id,
        &mygs_runners::GameSettings {
            environment_id: Some("mine".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let game = compat_game(store_game(&id, &exe), &root, &environments, &|| false)
        .unwrap()
        .0;
    assert_eq!(game.env["MYGS_ENVIRONMENT_ID"], "mine");
    assert_eq!(
        mygs_runners::game_settings(&root, &id)
            .unwrap()
            .environment_id
            .as_deref(),
        Some("mine")
    );
}

/// A launcher installed inside the shared environment (Connect) is a program the plan may run
/// once the environment's root counts as a game folder, and not before.
#[test]
fn a_program_inside_the_environment_is_launchable() {
    use std::fs;
    let temp = tempfile::tempdir().unwrap();
    let environments =
        mygs_runners::EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
    let found = super::super::extension_environments::ensure(
        &environments,
        "teststore",
        "Test",
        &["main".to_owned()],
    )
    .unwrap();
    let env_root = found["main"].clone();
    let launcher = env_root.join("drive_c/Launcher/Launcher.exe");
    fs::create_dir_all(launcher.parent().unwrap()).unwrap();
    fs::write(&launcher, "fixture").unwrap();
    for d in ["install", "data"] {
        fs::create_dir_all(temp.path().join(d)).unwrap();
    }
    let mut roots = Roots {
        install: temp.path().join("install"),
        data: temp.path().join("data"),
        user: Vec::new(),
        generated: Default::default(),
        builds: Vec::new(),
        games: Vec::new(),
    };
    let plan: LaunchPlan = serde_json::from_value(json!({
        "argv": [launcher],
        "cwd": launcher.parent().unwrap(),
        "compat": {"kind": "proton", "environment": "main"},
    }))
    .unwrap();
    assert!(plan.clone().into_game("g", "Game", &roots).is_err());
    roots.games.push(env_root);
    let game = plan.into_game("g", "Game", &roots).unwrap();
    assert_eq!(game.executable, launcher.canonicalize().unwrap());
}

/// Plan Task 5: a compat job gets the command before its program and the environment's
/// variables; the program itself is not part of the prefix.
#[test]
fn the_compat_command_ends_before_the_program() {
    let temp = tempfile::tempdir().unwrap();
    let (root, environments, exe, umu) = proton_fixture(temp.path());
    super::super::extension_environments::ensure(
        &environments,
        "teststore",
        "Test",
        &["main".to_owned()],
    )
    .unwrap();
    let (prefix, env) = compat_command(
        &root,
        &environments,
        "ext-teststore-main",
        &exe,
        exe.parent().unwrap(),
    )
    .unwrap();
    assert_eq!(prefix, vec![umu.to_string_lossy().into_owned()]);
    assert!(!prefix.contains(&exe.to_string_lossy().into_owned()));
    assert_eq!(env["MYGS_ENVIRONMENT_ID"], "ext-teststore-main");
    assert!(env.contains_key("PROTONPATH"));
}

#[test]
fn a_leased_environment_refuses_with_busy() {
    let temp = tempfile::tempdir().unwrap();
    let (root, environments, exe, _) = proton_fixture(temp.path());
    super::super::extension_environments::ensure(
        &environments,
        "teststore",
        "Test",
        &["main".to_owned()],
    )
    .unwrap();
    environments
        .acquire(
            "ext-teststore-main",
            "playing",
            mygs_runners::EnvironmentOperation::Game,
        )
        .unwrap();
    let err = windows_recipe(
        WindowsProgram {
            executable: &exe,
            args: &[],
            cwd: exe.parent().unwrap(),
        },
        &"ab".repeat(32),
        "ext-teststore-main",
        &root,
        &environments,
        None,
        None,
    )
    .err()
    .unwrap();
    assert_eq!(
        err.downcast_ref::<StoreError>().map(|e| e.code.as_str()),
        Some("busy")
    );
}

#[test]
fn an_undeclared_environment_key_is_refused() {
    let manifest = mygs_extension::manifest::Manifest::parse(
        "id = \"teststore\"\nname = \"Test\"\nversion = \"1.0.0\"\nlicense = \"MIT\"\n\
         protocol = 3\nroles = [\"store\"]\nadapter = \"bin/adapter\"\n\
         environments = [\"main\"]\n\
         [assets]\nicon = \"i.png\"\nlogo = \"l.png\"\nbadge = \"b.svg\"\n\
         [install.release]\nasset = \"a.tar.zst\"\nsha256_asset = \"a.sha256\"\n",
    )
    .unwrap();
    let made = BTreeMap::from([("main".to_owned(), std::path::PathBuf::from("/envs/main"))]);
    assert_eq!(
        shared_environment(&manifest, &made, "main").unwrap(),
        ("ext-teststore-main".to_owned(), "/envs/main".into())
    );
    assert!(shared_environment(&manifest, &made, "other").is_err());
    // Declared, but the host could not make it: refused, never a per-game prefix instead.
    assert!(shared_environment(&manifest, &BTreeMap::new(), "main").is_err());
}

#[test]
fn local_retry_selects_one_installed_runner_without_changing_game_options() {
    use mygs_runners::{CompatibilityConfig, GameSettings, RunnerKind, installed_runner_id};
    use std::{fs, os::unix::fs::PermissionsExt};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("config");
    let environments = mygs_runners::EnvironmentStore::new(root.clone(), dir.path().join("data"));
    environments
        .create("retry-local", mygs_runners::WindowsArch::Win64)
        .unwrap();
    let exe = dir.path().join("game.exe");
    fs::write(&exe, "fixture").unwrap();
    let first = dir.path().join("wine-old/bin/wine");
    let second = dir.path().join("wine-new/bin/wine");
    for runner in [&first, &second] {
        fs::create_dir_all(runner.parent().unwrap()).unwrap();
        fs::write(runner, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(runner, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let config = CompatibilityConfig {
        default_runner: RunnerKind::Wine,
        family: "wine".into(),
        version: first.to_str().unwrap().into(),
        custom_runner_paths: vec![first.clone(), second.clone()],
        ..Default::default()
    };
    config.save(&root).unwrap();
    let id = "ab".repeat(32);
    mygs_runners::save_game_settings(
        &root,
        &id,
        &GameSettings {
            runtime: Some(config.clone()),
            extra_args: vec!["saved argument".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let before = fs::read(root.join("compatibility-games.json")).unwrap();
    let game = serde_json::from_value(json!({"key":"test","name":"Fixture","executable":exe,"cwd":dir.path(),"args":["original argument"],"platform":"windows","environment_id":"retry-local"})).unwrap();
    let candidate = config
        .catalogue()
        .unwrap()
        .into_iter()
        .find(|runner| runner.path == second)
        .unwrap();
    let retry = local_launch_recipe_attempt(
        &game,
        &id,
        &root,
        &environments,
        Some(&installed_runner_id(&candidate)),
        &|| false,
    )
    .unwrap();
    assert_eq!(retry.executable, second);
    assert!(retry.args.contains(&"saved argument".into()));
    assert_eq!(retry.env["MYGS_ENVIRONMENT_ID"], "retry-local");
    assert_eq!(
        fs::read(root.join("compatibility-games.json")).unwrap(),
        before
    );
    assert_eq!(
        local_launch_recipe(&game, &id, &root, &environments)
            .unwrap()
            .executable,
        first
    );
}

#[test]
fn steam_preparation_hint_uses_only_the_selected_recipe_and_retains_progress() {
    use std::{collections::BTreeMap, fs};
    let temp = tempfile::tempdir().unwrap();
    let prefix = temp.path().join("selected/compatdata/620");
    fs::create_dir_all(&prefix).unwrap();
    fs::write(prefix.join("progress"), "original").unwrap();
    let inputs = LibraryInputs {
        launcher_ini: temp.path().join("Kyty.ini"),
        local_games: temp.path().join("local-games.json"),
        extensions: temp.path().join("extensions"),
        data_home: temp.path().join("data"),
    };
    let mut library = HostLibrary::new(inputs, Timeouts::default());
    let id = "ab".repeat(32);
    library.steam.push(mygs_store_steam::steam::SteamGame {
        id: id.clone(),
        app_id: "620".into(),
        name: "Fixture".into(),
        directory: temp.path().join("content"),
        installed: true,
        reason: String::new(),
        launch: Some(mygs_store_steam::steam::SteamLaunch {
            executable: temp.path().join("selected/proton"),
            args: vec!["waitforexitandrun".into(), "game.exe".into()],
            cwd: temp.path().into(),
            env: BTreeMap::from([(
                "STEAM_COMPAT_DATA_PATH".into(),
                prefix.to_string_lossy().into_owned(),
            )]),
            stream_env: BTreeMap::new(),
            visibility: ProcessVisibility::HostSteam,
            setup: None,
            shared_apps: vec![],
            missing_shared: vec![],
        }),
    });
    let hint = library.steam_environment(&id, temp.path()).unwrap();
    assert_eq!(hint["sourceDir"], json!(prefix));
    assert_eq!(hint["sourceId"], "620");
    assert_eq!(
        hint["runnerPath"],
        json!(temp.path().join("selected/proton"))
    );
    assert!(
        library
            .steam_environment(&"cd".repeat(32), temp.path())
            .unwrap()
            .is_null()
    );
    mygs_runners::save_game_settings(
        temp.path(),
        &id,
        &mygs_runners::GameSettings {
            environment_id: Some("independent".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        library
            .steam_environment(&id, temp.path())
            .unwrap()
            .is_null()
    );
    assert_eq!(
        fs::read_to_string(prefix.join("progress")).unwrap(),
        "original"
    );
}

#[tokio::test]
async fn standalone_attempt_requires_account_and_does_not_change_the_cached_recipe() {
    use std::{collections::BTreeMap, fs};
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("content/steamapps/common/Fixture");
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        temp.path().join("content/steamapps/appmanifest_620.acf"),
        br#""AppState" { "appid" "620" "installdir" "Fixture" "buildid" "1" "StateFlags" "4" }"#,
    )
    .unwrap();
    let inputs = LibraryInputs {
        launcher_ini: temp.path().join("Kyty.ini"),
        local_games: temp.path().join("local-games.json"),
        extensions: temp.path().join("extensions"),
        data_home: temp.path().join("data"),
    };
    // A stale MyGS copy for the same app must not veto the selected Steam-client copy.
    let steam_root = inputs.steam_root();
    let lease =
        mygs_store_steam::installation_lease::InstallationLease::acquire(&steam_root, "620")
            .unwrap();
    fs::write(
        steam_root.join("library.json"),
        json!({"games": [{"app_id": "620", "managed": true, "installed": false,
            "install_path": steam_root.join("managed/steamapps/common/Fixture")}]})
        .to_string(),
    )
    .unwrap();
    lease.revalidate(&directory).unwrap();
    drop(lease);

    let mut library = HostLibrary::new(inputs, Timeouts::default());
    let id = "ab".repeat(32);
    let steam = mygs_store_steam::steam::SteamGame {
        id: id.clone(),
        app_id: "620".into(),
        name: "Fixture".into(),
        directory: directory.clone(),
        installed: true,
        reason: String::new(),
        launch: Some(mygs_store_steam::steam::SteamLaunch {
            executable: directory.join("game"),
            args: vec![],
            cwd: directory,
            env: BTreeMap::new(),
            stream_env: BTreeMap::new(),
            visibility: ProcessVisibility::Private,
            setup: None,
            shared_apps: vec![],
            missing_shared: vec![],
        }),
    };
    library.entries.push(Entry {
        game: steam.library_game(),
        game_id: id.clone(),
        ps5: None,
        art: Art::None,
    });
    library.steam.push(steam);
    let client = TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: "0f0e0d0c-0b0a-4908-8706-050403020100".into(),
        name: "Owner".into(),
    };
    let request = LaunchRequest {
        client: &client,
        game_id: &id,
        target: None,
        local: true,
        capture: CaptureMethod::Streamscope,
        launch_action: Some("standalone-cloud-local"),
        runtime_runner_id: None,
    };
    let error = library
        .resolve_launch(request, temp.path())
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("Connect Steam in MyGS"),
        "{error}"
    );
    assert!(
        !library.steam[0]
            .launch
            .as_ref()
            .unwrap()
            .env
            .contains_key("MYGS_STEAM_BACKEND")
    );
    assert!(
        !library
            .inputs
            .steam_root()
            .join("launch-policy.json")
            .exists()
    );
    let denied = library
        .resolve_launch(
            LaunchRequest {
                local: false,
                ..request
            },
            temp.path(),
        )
        .await
        .unwrap_err();
    // "Play with MyGS" is the owner's answer: a paired device is refused with the typed code.
    assert!(denied.is::<OwnerOnly>(), "{denied}");
}

/// Epic games take only "Play offline" as a launch action; "Update and play" is the
/// host's own step before a launch.
#[test]
fn epic_launches_take_play_offline_and_the_cloud_choices() {
    let none = std::path::PathBuf::from("/nonexistent");
    let mut library = HostLibrary::new(
        LibraryInputs {
            launcher_ini: none.clone(),
            local_games: none.clone(),
            extensions: none.clone(),
            data_home: none,
        },
        Timeouts::default(),
    );
    let id = "cd".repeat(32);
    library.entries.push(Entry {
        game: LibraryGame {
            id: id.clone(),
            source: "epicgames".into(),
            source_id: "fixture".into(),
            name: "Fixture".into(),
            identity: None,
            ids: Vec::new(),
            installed: true,
            controllers: None,
            launch_ready: true,
            readiness_reason: String::new(),
        },
        game_id: id.clone(),
        ps5: None,
        art: Art::None,
    });
    let client = TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: "0f0e0d0c-0b0a-4908-8706-050403020100".into(),
        name: "Phone".into(),
    };
    let request = |launch_action| LaunchRequest {
        client: &client,
        game_id: &id,
        target: None,
        local: true,
        capture: CaptureMethod::Streamscope,
        launch_action,
        runtime_runner_id: None,
    };
    // The shared Cloud choices apply to Epic cloud saves too.
    for action in [
        None,
        Some(mygs_store_epic::PLAY_OFFLINE),
        Some("cloud-use-remote"),
        Some("cloud-use-local"),
        Some("cloud-retry"),
        Some("cloud-local"),
    ] {
        assert!(matches!(
            library.launch_target(&request(action)),
            Ok(LaunchTarget::Epic { .. })
        ));
    }
    for action in [mygs_store_epic::UPDATE_AND_PLAY, "standalone", "installer"] {
        let error = library.launch_target(&request(Some(action))).err().unwrap();
        assert_eq!(error.to_string(), "invalid-launch-action", "{action}");
    }
    // A paired device answers the Cloud question, like Steam's.
    let remote = LaunchRequest {
        local: false,
        ..request(Some("cloud-use-remote"))
    };
    assert!(matches!(
        library.launch_target(&remote),
        Ok(LaunchTarget::Epic { .. })
    ));
}

/// The lookup holds the library, so a Windows game is only found there: its tool is missing here,
/// and its Windows setup is prepared after it.
#[test]
fn a_local_games_windows_setup_is_not_touched_in_the_library_lookup() {
    let none = std::path::PathBuf::from("/nonexistent");
    let mut library = HostLibrary::new(
        LibraryInputs {
            launcher_ini: none.clone(),
            local_games: none.clone(),
            extensions: none.clone(),
            data_home: none,
        },
        Timeouts::default(),
    );
    let local: mygs_library::local::LocalGame = serde_json::from_value(
        json!({"key":"test","name":"Fixture","executable":"/nonexistent/game.exe",
            "cwd":"/nonexistent","args":[],"platform":"windows","environment_id":"none"}),
    )
    .unwrap();
    let game = LibraryGame {
        installed: true,
        launch_ready: true,
        readiness_reason: String::new(),
        ..local.library_game()
    };
    let id = game.id.clone();
    library.local.push(local);
    library.entries.push(Entry {
        game_id: id.clone(),
        game,
        ps5: None,
        art: Art::None,
    });
    let client = TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: "0f0e0d0c-0b0a-4908-8706-050403020100".into(),
        name: "This host".into(),
    };
    let target = library.launch_target(&LaunchRequest {
        client: &client,
        game_id: &id,
        target: None,
        local: true,
        capture: CaptureMethod::Streamscope,
        launch_action: None,
        runtime_runner_id: None,
    });
    assert!(matches!(
        target,
        Ok(LaunchTarget::Local {
            installer: false,
            ..
        })
    ));
}

/// A Steam entry the Steam list does not hold is an unknown game, not a local-source problem.
#[tokio::test]
async fn steam_entry_missing_from_the_steam_list_is_an_unknown_game() {
    let none = std::path::PathBuf::from("/nonexistent");
    let mut library = HostLibrary::new(
        LibraryInputs {
            launcher_ini: none.clone(),
            local_games: none.clone(),
            extensions: none.clone(),
            data_home: none,
        },
        Timeouts::default(),
    );
    let id = "ab".repeat(32);
    let game = LibraryGame {
        id: id.clone(),
        source: "steam".into(),
        source_id: "620".into(),
        name: "Portal 2".into(),
        identity: None,
        ids: Vec::new(),
        installed: true,
        controllers: None,
        launch_ready: true,
        readiness_reason: String::new(),
    };
    library.entries.push(Entry {
        game,
        game_id: id.clone(),
        ps5: None,
        art: Art::None,
    });
    let client = TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: "0f0e0d0c-0b0a-4908-8706-050403020100".into(),
        name: "Phone".into(),
    };
    let request = LaunchRequest {
        client: &client,
        game_id: &id,
        target: None,
        local: false,
        capture: CaptureMethod::Streamscope,
        launch_action: None,
        runtime_runner_id: None,
    };
    let error = library
        .resolve_launch(request, Path::new("/nonexistent"))
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "unknown-game");
    for action in [
        "cloud-local",
        "cloud-retry",
        "cloud-use-local",
        "cloud-use-remote",
        "standalone",
        "steam-client",
        "standalone-cloud-retry",
    ] {
        let error = library
            .resolve_launch(
                LaunchRequest {
                    launch_action: Some(action),
                    ..request
                },
                Path::new("/nonexistent"),
            )
            .await
            .unwrap_err();
        // "Play with MyGS" is the owner's answer: the host never asks a paired device.
        if action.starts_with("standalone") {
            assert!(error.is::<OwnerOnly>(), "{action}");
        } else {
            assert_eq!(
                error.to_string(),
                "unknown-game",
                "a paired device reaches Steam resolution with {action}"
            );
        }
        let error = library
            .resolve_launch(
                LaunchRequest {
                    local: true,
                    launch_action: Some(action),
                    ..request
                },
                Path::new("/nonexistent"),
            )
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "unknown-game",
            "local owner choices retain Steam resolution"
        );
    }
    let error = library
        .resolve_launch(
            LaunchRequest {
                launch_action: Some("remote-path"),
                ..request
            },
            Path::new("/nonexistent"),
        )
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "invalid-launch-action");
}

#[test]
fn display_standard_defaults_local_play_to_fullscreen_and_keeps_stream_output_private() {
    let client = TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: "0f0e0d0c-0b0a-4908-8706-050403020100".into(),
        name: "Phone".into(),
    };
    let target = crate::StreamTarget {
        quality: None,
        aspect: None,
        fullscreen: Some(true),
        hide_cursor: Some(false),
        refresh_rate: None,
        vrr: None,
        follow_game: false,
        screen: None,
        width: 1920,
        height: 1080,
        fps: 60,
    };
    let req = |local, target| LaunchRequest {
        client: &client,
        game_id: "g",
        target,
        local,
        capture: CaptureMethod::Streamscope,
        launch_action: None,
        runtime_runner_id: None,
    };
    let stream = display_standard(&req(false, Some(target)));
    assert_eq!(Value::Object(stream), json!({"display.hide_cursor": true}));
    let local = display_standard(&req(true, Some(target)));
    assert_eq!(
        Value::Object(local),
        json!({"fullscreen": true, "display.hide_cursor": false})
    );
    assert_eq!(
        Value::Object(display_standard(&req(true, None))),
        json!({"fullscreen": true})
    );
    let windowed = crate::StreamTarget {
        fullscreen: Some(false),
        ..target
    };
    assert_eq!(
        display_standard(&req(true, Some(windowed)))["fullscreen"],
        false
    );
}

/// The launch path reads the same device folder the routes write: an existing upper-case
/// folder serves a lower-case id, and nothing new is created.
#[test]
fn device_profile_reads_the_shared_case_insensitive_folder() {
    let dir = tempfile::tempdir().unwrap();
    let clients = dir.path().join("clients");
    let upper = "FBEA1107-B8A1-9308-F214-9436AC325AC5";
    let lower = upper.to_ascii_lowercase();
    let game = "cd".repeat(32);
    std::fs::create_dir_all(clients.join(upper).join("games")).unwrap();
    std::fs::write(
        clients
            .join(upper)
            .join("games")
            .join(format!("{game}.json")),
        json!({"version": 1, "settings": {"language": "en"}}).to_string(),
    )
    .unwrap();
    // A lower-case id resolves to the existing upper-case folder.
    let settings = device_profile(&clients, &lower, &game).unwrap();
    assert_eq!(settings["language"], "en");
    assert_eq!(
        std::fs::read_dir(&clients).unwrap().count(),
        1,
        "no second folder created"
    );
    // No profile yet for another game is simply empty, still no new folder.
    assert!(
        device_profile(&clients, &lower, &"ef".repeat(32))
            .unwrap()
            .is_empty()
    );
    assert_eq!(std::fs::read_dir(&clients).unwrap().count(), 1);
}

#[test]
fn an_existing_allow_list_gains_the_emulator_ids() {
    assert_eq!(
        with_emulator_ids("0x1234/0x5678"),
        "0x1234/0x5678,0x054c/0x0ce6,0x054c/0x0df2,0x054c/0x09cc,0x057e/0x2009,0x045e/0x0b13,0x045e/0x028e"
    );
    assert_eq!(
        with_emulator_ids(" 0x1234/0x5678, "),
        "0x1234/0x5678,0x054c/0x0ce6,0x054c/0x0df2,0x054c/0x09cc,0x057e/0x2009,0x045e/0x0b13,0x045e/0x028e"
    );
    assert_eq!(
        with_emulator_ids(""),
        "0x054c/0x0ce6,0x054c/0x0df2,0x054c/0x09cc,0x057e/0x2009,0x045e/0x0b13,0x045e/0x028e,0x1234/0x5678"
    );
    let has_all = "0x054C/0x0CE6,0x054c/0x0df2,0x054c/0x09cc,0x057e/0x2009,0x1234/0x5678,0x045e/0x0b13,0x045E/0x028E,";
    assert_eq!(with_emulator_ids(has_all), has_all);
    assert_eq!(
        with_emulator_ids("0x1234/0x5678,0x045E/0x0B13"),
        "0x1234/0x5678,0x045E/0x0B13,0x054c/0x0ce6,0x054c/0x0df2,0x054c/0x09cc,0x057e/0x2009,0x045e/0x028e"
    );
}

fn standard_fixture_request(client: &TrustedClient, local: bool, fps: u32) -> LaunchRequest<'_> {
    LaunchRequest {
        client,
        game_id: "fixture",
        target: Some(
            serde_json::from_value(json!({"width":2560,"height":1440,"fps":fps})).unwrap(),
        ),
        local,
        capture: CaptureMethod::Streamscope,
        launch_action: None,
        runtime_runner_id: None,
    }
}

#[test]
fn pad_mouse_hold_resolves_game_then_host_then_off() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path();
    let id = "ab".repeat(32);
    for (game, host, expected) in [
        (Some(false), Some(true), false),
        (Some(true), Some(false), true),
        (None, Some(true), true),
        (None, Some(false), false),
        (None, None, false),
    ] {
        // Empty records represent files saved before the setting was available.
        let record =
            |value: Option<bool>| value.map_or_else(|| json!({}), |v| json!({"padMouseHold": v}));
        std::fs::write(
            config.join("compatibility-games.json"),
            json!({(id.as_str()): record(game)}).to_string(),
        )
        .unwrap();
        std::fs::write(config.join("compatibility.json"), record(host).to_string()).unwrap();

        let mut session = SessionPlan::local();
        apply_controller_settings(&mut session, config, &id, Vec::new());
        assert_eq!(
            session.pad_mouse_hold, expected,
            "game={game:?}, host={host:?}"
        );
    }
}

#[test]
fn the_virtual_pad_is_the_games_own_and_ignores_a_host_wide_value() {
    use myinput::EmulatorKind as E;
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path();
    let id = "ab".repeat(32);
    // The host-wide value from before this change is ignored; a stored plain is Automatic.
    std::fs::write(
        config.join("compatibility.json"),
        json!({"virtualPad": "dualsense"}).to_string(),
    )
    .unwrap();
    for (game, expected) in [
        (Some("xbox"), Some(E::Xbox)),
        (Some("dualsense"), Some(E::Dualsense)),
        (Some("dualshock4"), Some(E::Dualshock4)),
        (Some("auto"), None),
        (Some("plain"), None),
        (None, None),
    ] {
        let record = game.map_or_else(|| json!({}), |v| json!({"virtualPad": v}));
        std::fs::write(
            config.join("compatibility-games.json"),
            json!({(id.as_str()): record}).to_string(),
        )
        .unwrap();
        let mut session = SessionPlan::local();
        apply_controller_settings(&mut session, config, &id, Vec::new());
        assert_eq!(session.virtual_pad, expected, "game={game:?}");
    }
}

#[test]
fn the_game_type_stays_its_own_and_the_list_rides_beside_it() {
    use myinput::EmulatorKind as E;
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path();
    let id = "ab".repeat(32);
    let listed = crate::controller_support::shipped("steam", "4084710");
    for (game, expected) in [
        (None, None),
        (Some("auto"), None),
        (Some("dualsense"), Some(E::Dualsense)),
    ] {
        let record = game.map_or_else(|| json!({}), |v| json!({"virtualPad": v}));
        std::fs::write(
            config.join("compatibility-games.json"),
            json!({(id.as_str()): record}).to_string(),
        )
        .unwrap();
        let mut session = SessionPlan::local();
        apply_controller_settings(&mut session, config, &id, listed.clone());
        assert_eq!(session.virtual_pad, expected, "game={game:?}");
        assert_eq!(session.supported_pads, vec![E::Xbox], "game={game:?}");
    }
}

/// Per-game Xbox, and the list of the listed Rayman id, reach the stream worker: the plan it
/// builds the first pad from carries both through the wire.
#[test]
fn the_launch_type_and_list_reach_the_worker() {
    use myinput::EmulatorKind as E;
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path();
    let id = mygs_library::sha256_hex("steam:4084710");
    let listed = crate::controller_support::shipped("steam", "4084710");
    for (stored, list, pad) in [
        (Some("xbox"), vec![], Some(E::Xbox)),
        (None, listed.clone(), None),
        (Some("auto"), listed.clone(), None),
    ] {
        let record = stored.map_or_else(|| json!({}), |v| json!({"virtualPad": v}));
        std::fs::write(
            config.join("compatibility-games.json"),
            json!({(id.as_str()): record}).to_string(),
        )
        .unwrap();
        let mut session = SessionPlan::steam();
        apply_controller_settings(&mut session, config, &id, list.clone());
        let worker = SessionPlan::from_wire(&session.to_wire()).unwrap();
        assert_eq!(worker.virtual_pad, pad, "stored={stored:?}");
        assert_eq!(worker.supported_pads, list, "stored={stored:?}");
        let automatic = myinput::output::emulator_for(
            &worker.controllers,
            worker.virtual_pad,
            &worker.supported_pads,
            myinput::ControllerType::Dualsense,
            true,
        )
        .unwrap();
        assert_eq!(automatic, E::Xbox, "stored={stored:?}");
    }
}

/// One case of `controller_choices`: the game's stored type, whether this is a MyGS copy,
/// and the Learned file (Steam Input use, kinds learned from the pad notice).
struct Choice {
    stored: Option<&'static str>,
    mygs_copy: bool,
    steam_input: bool,
    learned_kinds: Vec<myinput::EmulatorKind>,
}

/// The Rayman id (shipped list: Xbox only) launched as `choice` says, through
/// `controller_choices` and the SessionPlan wire as a stream: the kinds an Xbox and a
/// DualSense player get.
fn kinds_for(choice: Choice) -> Vec<myinput::EmulatorKind> {
    use myinput::ControllerType as C;
    let temp = tempfile::tempdir().unwrap();
    let roots = SettingsRoots {
        profile: temp.path().join("profile"),
        config: temp.path().join("config"),
        data: temp.path().join("data"),
    };
    std::fs::create_dir_all(&roots.config).unwrap();
    let id = mygs_library::sha256_hex("steam:4084710");
    let record = choice
        .stored
        .map_or_else(|| json!({}), |v| json!({"virtualPad": v}));
    std::fs::write(
        roots.config.join("compatibility-games.json"),
        json!({(id.as_str()): record}).to_string(),
    )
    .unwrap();
    let mut learned = crate::controller_support::Learned::default();
    if choice.steam_input {
        learned.steam_input.insert(id.clone());
    }
    if !choice.learned_kinds.is_empty() {
        learned.games.insert(id.clone(), choice.learned_kinds);
    }
    let file = crate::controller_support::path(&mygs_library::layout::data(&roots.data));
    crate::controller_support::write(&file, &learned).unwrap();
    let list =
        crate::controller_support::supported(&learned, &id, "steam", "4084710", None, Vec::new);
    let mut session = SessionPlan::steam();
    session
        .applied
        .insert("steam_client_owned".into(), json!(!choice.mygs_copy));
    controller_choices(&mut session, &roots, &id, list);
    let worker = SessionPlan::from_wire(&session.to_wire()).unwrap();
    [C::Xbox, C::Dualsense]
        .into_iter()
        .map(|held| {
            myinput::output::emulator_for(
                &worker.controllers,
                worker.virtual_pad,
                &worker.supported_pads,
                held,
                held == C::Dualsense,
            )
            .unwrap()
        })
        .collect()
}

const STEAM_INPUT: Choice = Choice {
    stored: None,
    mygs_copy: true,
    steam_input: true,
    learned_kinds: Vec::new(),
};

#[test]
fn a_steam_input_game_gets_the_held_family() {
    use myinput::EmulatorKind as E;
    assert_eq!(kinds_for(STEAM_INPUT), [E::Xbox, E::Dualsense]);
}

#[test]
fn other_games_keep_the_chosen_kind() {
    use myinput::EmulatorKind as E;
    let other = Choice {
        steam_input: false,
        ..STEAM_INPUT
    };
    assert_eq!(kinds_for(other), [E::Xbox, E::Xbox]);
}

#[test]
fn a_steam_app_copy_keeps_the_list() {
    use myinput::EmulatorKind as E;
    let steam_app = Choice {
        mygs_copy: false,
        ..STEAM_INPUT
    };
    assert_eq!(kinds_for(steam_app), [E::Xbox, E::Xbox]);
}

/// The owner's type, or the pad notice's remedy (a type and a learned kind), wins over
/// Steam Input use: the way back from a false positive.
#[test]
fn an_explicit_kind_wins_over_steam_input() {
    use myinput::EmulatorKind as E;
    let owner = Choice {
        stored: Some("xbox"),
        ..STEAM_INPUT
    };
    assert_eq!(kinds_for(owner), [E::Xbox, E::Xbox]);
    let remedy = Choice {
        stored: Some("dualshock4"),
        learned_kinds: vec![E::Dualshock4],
        ..STEAM_INPUT
    };
    assert_eq!(kinds_for(remedy), [E::Dualshock4, E::Dualshock4]);
    let learned_only = Choice {
        learned_kinds: vec![E::Dualshock4],
        ..STEAM_INPUT
    };
    assert_eq!(kinds_for(learned_only), [E::Dualshock4, E::Dualshock4]);
}

#[test]
fn standard_launch_uses_the_playing_devices_layers() {
    let temp = tempfile::tempdir().unwrap();
    let roots = SettingsRoots {
        profile: temp.path().join("profile"),
        config: temp.path().into(),
        data: temp.path().join("data"),
    };
    let game_file = roots.config.join("compatibility-games.json");
    let save = |perf| {
        std::fs::write(
            &game_file,
            json!({"fixture":{"play":{"fps":90,"currentResolution":true},"perf":perf}}).to_string(),
        )
        .unwrap()
    };
    save(json!({"renderScale":67}));
    std::fs::write(
        roots.config.join("compatibility.json"),
        r#"{"perf":{"renderScale":77,"upscaling":true}}"#,
    )
    .unwrap();
    let client = test_client();
    let page = serde_json::from_value(json!({"standard":{
        "display.fps":{"level":"honoured","values":[30,60,120]},
        "perf.upscaler":{"level":"honoured"},
        "perf.render_scale":{"level":"honoured"}
    }}))
    .unwrap();
    let local = standard_fixture_request(&client, true, 120);
    let stream = standard_fixture_request(&client, false, 120);
    let evaluate = |request: &LaunchRequest<'_>| {
        let context = standard_context(request, &SessionPlan::local(), None);
        effective(&page, &launch_values(&roots, request), &context).0
    };
    for (request, fps) in [(&local, 60), (&stream, 120)] {
        let values = evaluate(request);
        assert_eq!(values["display.fps"], fps);
        assert_eq!(values["display.resolution"], "2560x1440");
        assert_eq!(values["perf.render_scale"], 67);
    }
    save(json!({}));
    assert_eq!(evaluate(&local)["perf.render_scale"], 77);
    save(json!({"upscaling":false}));
    assert_eq!(
        evaluate(&local)["perf.render_scale"],
        100,
        "off renders at Resolution"
    );
    assert_eq!(evaluate(&local)["perf.upscaler"], "none");
}

#[test]
fn stream_game_render_reads_the_owners_per_game_choices() {
    let temp = tempfile::tempdir().unwrap();
    let roots = SettingsRoots {
        profile: temp.path().join("profile"),
        config: temp.path().into(),
        data: temp.path().join("data"),
    };
    let save = |record: Value| {
        std::fs::write(
            roots.config.join("compatibility-games.json"),
            json!({ "fixture": record }).to_string(),
        )
        .unwrap()
    };
    let client = test_client();
    let request = standard_fixture_request(&client, false, 60);
    let mut env = BTreeMap::new();
    let render = |env: &BTreeMap<String, String>| game_render(&roots, &request, env);
    assert!(
        render(&env).is_default(),
        "nothing stored is today's launch"
    );
    env.insert("LSFGVK_MULTIPLIER".into(), "3".into());
    assert_eq!(
        render(&env).frame_generation,
        3,
        "the owner's lsfg-vk multiplier"
    );
    save(json!({"frameGenerationMultiplier": 2, "gameFpsMultiple": 2,
        "perf": {"upscaling": true, "renderScale": 150}}));
    assert_eq!(
        render(&env),
        mss_media::GameRender {
            frame_generation: 2,
            fps_multiple: 2,
            scale: 150,
            screen: None,
        }
    );
    save(json!({"perf": {"upscaling": false, "renderScale": 150}}));
    assert_eq!(
        render(&BTreeMap::new()).scale,
        100,
        "supersampling follows Upscaling"
    );
    save(json!({"perf": {"upscaling": true, "renderScale": 67}}));
    assert_eq!(
        render(&BTreeMap::new()).scale,
        100,
        "below 100 is the source's upscaler"
    );
}

#[test]
fn supersampling_is_never_sent_to_the_source() {
    let page: Description = serde_json::from_value(json!({"standard":{
        "perf.upscaler":{"level":"honoured"},
        "perf.render_scale":{"level":"honoured","values":[50,67,77]}
    }}))
    .unwrap();
    let client = test_client();
    let request = standard_fixture_request(&client, false, 60);
    let context = standard_context(&request, &SessionPlan::local(), None);
    let values = |scale: u32| {
        let resolved = serde_json::from_value(json!({
            "perf.upscaling": true, "perf.upscaler": "fsr", "perf.render_scale": scale
        }))
        .unwrap();
        effective(&page, &resolved, &context).0
    };
    assert_eq!(values(67)["perf.render_scale"], 67);
    assert!(!values(150).contains_key("perf.render_scale"));
}

fn test_client() -> TrustedClient {
    TrustedClient {
        id: "11111111-2222-4333-8444-555555555555".into(),
        name: "Fixture".into(),
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
    }
}

#[test]
fn standard_launch_refuses_frame_generation_without_the_layer() {
    let applied = Applied {
        frame_generation: Some("2x".into()),
        ..Default::default()
    };
    let error = checked_injection(&applied, Runner::Native, Capture::None, &[]).unwrap_err();
    assert_eq!(
        error.downcast_ref::<ResolveError>(),
        Some(&ResolveError::Unsupported)
    );
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(
        temp.path().join("lsfg.json"),
        r#"{"layer":{"name":"VK_LAYER_LSFGVK_frame_generation"}}"#,
    )
    .unwrap();
    let injection =
        checked_injection(&applied, Runner::Native, Capture::None, &[temp.path()]).unwrap();
    assert_eq!(injection.env["LSFGVK_MULTIPLIER"], "2");
    let off = Applied {
        frame_generation: Some("off".into()),
        ..applied
    };
    let injection = checked_injection(&off, Runner::Native, Capture::None, &[]).unwrap();
    assert!(
        injection
            .env
            .keys()
            .all(|k| !k.starts_with("LSFGVK_") && k != "DISABLE_LSFGVK")
    );
}

#[test]
fn standard_launch_keeps_local_refresh_cap_and_stream_limits_distinct() {
    let client = test_client();
    let mut request = standard_fixture_request(&client, true, 120);
    request.target = Some(
        serde_json::from_value(json!({
            "width":2560,"height":1440,"fps":120,"refresh_rate":144,"vrr":true
        }))
        .unwrap(),
    );
    let temp = tempfile::tempdir().unwrap();
    let roots = SettingsRoots {
        profile: temp.path().into(),
        config: temp.path().into(),
        data: temp.path().into(),
    };
    let page = serde_json::from_value(json!({"standard":{
        "display.refresh_rate":{"level":"honoured"}
    }}))
    .unwrap();
    let values = launch_values(&roots, &request);
    let source = standard_context(&request, &SessionPlan::local(), None);
    let (source, mygs) = effective(&page, &values, &source);
    assert_eq!(source["display.refresh_rate"], 144);
    assert_eq!(source["display.fps"], 120);
    assert_eq!(mygs.refresh_rate, None);
    let wrapped = standard_context(&request, &SessionPlan::local(), Some(Runner::Proton));
    let (_, mygs) = effective(&Description::default(), &values, &wrapped);
    let args = checked_injection(&mygs, Runner::Proton, Capture::None, &[])
        .unwrap()
        .gamescope_args;
    assert_eq!(args, ["--framerate-limit", "120", "--adaptive-sync"]);
    let local = standard_fixture_request(&client, true, 360);
    let stream = standard_fixture_request(&client, false, 360);
    assert_eq!(launch_values(&roots, &local)["display.fps"], 360);
    assert_eq!(launch_values(&roots, &stream)["display.fps"], 240);
    assert!(local.target.unwrap().validate_local().is_ok());
    assert!(stream.target.unwrap().validate().is_err());
}

#[test]
fn standard_launch_injects_into_managed_recipes_only() {
    let temp = tempfile::tempdir().unwrap();
    let roots = SettingsRoots {
        profile: temp.path().join("profile"),
        config: temp.path().join("config"),
        data: temp.path().join("data"),
    };
    let layers = roots.data.join("vulkan/implicit_layer.d");
    std::fs::create_dir_all(&layers).unwrap();
    std::fs::write(
        layers.join("lsfg.json"),
        r#"{"layer":{"name":"VK_LAYER_LSFGVK_frame_generation"}}"#,
    )
    .unwrap();
    let values =
        json!({"display.resolution":"2560x1440","display.fps":120,"perf.frame_generation":"2x"});
    let values = values.as_object().unwrap();
    let client = test_client();
    let request = standard_fixture_request(&client, true, 120);
    let game: Game = serde_json::from_value(json!({"id":"fixture", "name":"Fixture",
        "executable":"/fixture/umu-run", "args":["argument with spaces"],
        "env":{"PROTONPATH":"/fixture/proton","LSFGVK_MULTIPLIER":"4","KEEP":"yes","MYGS_ENVIRONMENT_ID":"fixture"}
    })).unwrap();
    for (session, executable, runner) in [
        (SessionPlan::steam(), "/fixture/proton", Runner::Proton),
        (SessionPlan::epic(), "/fixture/umu-run", Runner::Proton),
        (SessionPlan::local(), "/fixture/native", Runner::Native),
    ] {
        let mut game = game.clone();
        game.executable = executable.into();
        assert_eq!(recipe_runner(&game), runner);
        let launch =
            store_standard(ResolvedLaunch { game, session }, &roots, &request, values).unwrap();
        assert_eq!(launch.session.standard_output.fps, Some(120));
        assert_eq!(launch.session.gamescope_args, ["--framerate-limit", "120"]);
        assert_eq!(launch.game.env["LSFGVK_MULTIPLIER"], "2");
        assert_eq!(launch.game.env["KEEP"], "yes");
        assert_eq!(launch.game.env["MYGS_ENVIRONMENT_ID"], "fixture");
        assert_eq!(launch.game.args, ["argument with spaces"]);
    }
    assert_eq!(game.env["LSFGVK_MULTIPLIER"], "4");
    let mut external = game;
    external.executable = "/fixture/steam".into();
    assert_eq!(recipe_runner(&external), Runner::Native);
    let page =
        serde_json::from_value(json!({"standard":{"display.fps":{"level":"honoured"}}})).unwrap();
    let (_, mygs) = effective(
        &page,
        json!({"display.fps":120}).as_object().unwrap(),
        &StandardContext {
            play: Play::Local,
            capture: Capture::None,
            runner: Some(Runner::Proton),
        },
    );
    assert!(
        checked_injection(&mygs, Runner::Proton, Capture::None, &[])
            .unwrap()
            .gamescope_args
            .is_empty()
    );
}

#[test]
fn controller_support_comes_from_the_contract_for_legacy_catalogue_games() {
    use super::super::{Scan, StoreLibrary};
    use myinput::arrival::EmulatorKind;

    let temp = tempfile::tempdir().unwrap();
    let inputs = LibraryInputs {
        launcher_ini: temp.path().join("Kyty.ini"),
        local_games: temp.path().join("local-games.json"),
        extensions: temp.path().join("extensions"),
        data_home: temp.path().join("data"),
    };
    let mut library = HostLibrary::new(inputs, Timeouts::default());
    let catalogue = serde_json::from_value(json!({
        "id": "620",
        "title": "Portal 2",
        "artwork": {},
        "platform": "linux",
        "install": "not_installed",
        "controllers": { "level": "full", "devices": ["dualsense", "dualshock4"] }
    }))
    .unwrap();
    let scan = |stores| Scan {
        steam_roots: vec![],
        steam_playtime: vec![],
        steam: vec![mygs_store_steam::steam::SteamGame {
            id: mygs_library::sha256_hex("steam:620"),
            app_id: "620".into(),
            name: "Portal 2".into(),
            directory: temp.path().join("content"),
            installed: false,
            reason: "not-installed".into(),
            launch: None,
        }],
        steam_owned: vec![],
        steam_mygs_copies: Default::default(),
        steam_assets: Default::default(),
        epic: Ok(vec![]),
        local: Ok(vec![]),
        extensions: vec![],
        stores,
    };
    let _ = library.apply(
        scan(Some(vec![StoreLibrary {
            store: "steam".into(),
            source: "steam".into(),
            games: Ok(vec![catalogue]),
            legacy: true,
            dormant: false,
        }])),
        vec![],
    );
    let games = library.games();
    let [game] = games.as_slice() else {
        panic!("the contract should enrich one existing library entry");
    };
    assert_eq!(
        crate::controller_support::for_game(temp.path(), &game.id, game),
        [
            EmulatorKind::Xbox,
            EmulatorKind::Xbox360,
            EmulatorKind::Dualsense,
            EmulatorKind::Dualshock4
        ]
    );

    let _ = library.apply(scan(None), vec![]);
    assert_eq!(library.games()[0].controllers, game.controllers);
    let _ = library.apply(
        scan(Some(vec![StoreLibrary {
            store: "steam".into(),
            source: "steam".into(),
            games: Err("temporary store error".into()),
            legacy: true,
            dormant: false,
        }])),
        vec![],
    );
    assert_eq!(library.games()[0].controllers, game.controllers);
    let _ = library.apply(scan(Some(vec![])), vec![]);
    assert!(library.games()[0].controllers.is_none());
}

#[test]
fn steam_input_layouts_follow_the_launch_pad_and_skip_steam_app_copies() {
    use mygs_library::controllers::{Controllers, Device, OfficialConfig};
    use myinput::arrival::EmulatorKind;
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    let runtime = mygs_store_steam::standalone::RuntimeConfig::runtime_root(&data).unwrap();
    let configs = runtime.join("steamapps/workshop/content/241100");
    for id in ["1", "2"] {
        std::fs::create_dir_all(configs.join(id)).unwrap();
        std::fs::write(configs.join(id).join("c.vdf"), "x").unwrap();
    }
    let controllers = Controllers {
        official_configs: vec![
            OfficialConfig {
                device: Device::Xbox,
                id: "1".into(),
            },
            OfficialConfig {
                device: Device::Dualsense,
                id: "2".into(),
            },
        ],
        ..Controllers::default()
    };
    let launch = |owned: bool, pad: Option<EmulatorKind>| {
        let mut session = SessionPlan::steam();
        session
            .applied
            .insert("steam_client_owned".into(), json!(owned));
        session
            .applied
            .insert("steam_install_path".into(), json!("/fixture/game"));
        session.virtual_pad = pad;
        let game: Game = serde_json::from_value(json!({"id":"fixture", "name":"Fixture",
            "executable":"/fixture/game", "args":[], "env":{}}))
        .unwrap();
        let mut resolved = ResolvedLaunch { game, session };
        steam_input_layouts(&mut resolved, Some(&controllers), &data);
        resolved.game.env.get("MYGS_STEAM_INPUT_CONFIG").cloned()
    };
    let config = |id: &str| {
        Some(
            configs
                .join(id)
                .join("c.vdf")
                .to_string_lossy()
                .into_owned(),
        )
    };
    assert_eq!(launch(false, Some(EmulatorKind::Dualsense)), config("2"));
    assert_eq!(launch(false, None), config("1"));
    assert_eq!(launch(true, Some(EmulatorKind::Dualsense)), None);
}

#[tokio::test]
async fn mynav_respects_the_games_environment_after_umu_resolution() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let (root, environments, exe, umu) = proton_fixture(dir);
    for name in ["myguardian", "mynav.exe"] {
        std::fs::write(dir.join(name), "fixture").unwrap();
    }
    let id = "ab".repeat(32);
    for (key, value) in [
        ("PROTON_USE_XALIA", "0"),
        ("PROTON_USE_XALIA", "1"),
        ("XALIA_SUPPORTED_ONLY", "0"),
        ("XALIA_SUPPORTED_ONLY", "1"),
    ] {
        mygs_runners::save_game_settings(
            &root,
            &id,
            &mygs_runners::GameSettings {
                env: vec![format!("{key}={value}")],
                ..Default::default()
            },
        )
        .unwrap();
        let (mut game, _) =
            compat_game(store_game(&id, &exe), &root, &environments, &|| false).unwrap();
        assert_eq!(game.env[key], value);
        let session = crate::mynav::prepare_in(&mut game, false, Some(dir), || panic!());
        assert_eq!(game.env[key], value);
        if key == "PROTON_USE_XALIA" {
            assert!(session.is_none());
            assert_eq!(game.executable, umu);
        } else {
            assert!(session.is_some());
            assert_eq!(game.env["PROTON_USE_XALIA"], "0");
        }
    }
}

#[test]
fn a_launch_plan_passes_exit_messages_and_saves_to_the_guard() {
    let mut game = Game {
        process_visibility: Default::default(),
        id: "g".into(),
        name: "Game".into(),
        executable: "/g/game".into(),
        args: vec![],
        cwd: None,
        env: BTreeMap::new(),
    };
    let codes = BTreeMap::from([(120, "The build is missing.".to_string())]);
    let saves = vec![std::path::PathBuf::from("/data/saves/*.sav")];
    super::attach_declarations(&mut game, &codes, &saves).unwrap();
    assert_eq!(crate::game_exit::exit_codes_from_env(&game.env), codes);
    assert_eq!(crate::game_exit::saves_from_env(&game.env), saves);
}
