#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_store_steam::steam;
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, path::Path};

fn executable(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "fixture").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}
fn manifest(root: &Path, app: u32, directory: &str) {
    fs::create_dir_all(root.join("steamapps/common").join(directory)).unwrap();
    fs::write(root.join(format!("steamapps/appmanifest_{app}.acf")), format!(r#""AppState" {{ "appid" "{app}" "name" "{directory}" "installdir" "{directory}" "StateFlags" "4" }}"#)).unwrap();
}
fn binary(value: &Value, output: &mut Vec<u8>) {
    for (key, value) in value.as_object().unwrap() {
        output.push(if value.is_object() { 0 } else { 1 });
        output.extend(key.as_bytes());
        output.push(0);
        if value.is_object() {
            binary(value, output)
        } else {
            output.extend(value.as_str().unwrap().as_bytes());
            output.push(0)
        }
    }
    output.push(8);
}
fn cache(root: &Path, apps: BTreeMap<u32, Value>) {
    let mut bytes = Vec::from(0x07564428u32.to_le_bytes());
    bytes.extend(1u32.to_le_bytes());
    for (app, info) in apps {
        let mut payload = vec![];
        binary(&json!({"appinfo":info}), &mut payload);
        bytes.extend(app.to_le_bytes());
        bytes.extend((60 + payload.len() as u32).to_le_bytes());
        bytes.extend([0; 60]);
        bytes.extend(payload);
    }
    bytes.extend(0u32.to_le_bytes());
    fs::create_dir_all(root.join("appcache")).unwrap();
    fs::write(root.join("appcache/appinfo.vdf"), bytes).unwrap();
}

#[test]
fn shared_manifest_never_lists_a_game_even_without_appinfo() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    manifest(root, 620, "Fixture");
    manifest(root, 4099820, "Shared Fixture");
    let acf = root.join("steamapps/appmanifest_4099820.acf");
    let content = fs::read_to_string(&acf).unwrap();
    let content = content.replace(
        r#""StateFlags" "4""#,
        r#""StateFlags" "4" "MyGSSharedApp" "1""#,
    );
    fs::write(acf, content).unwrap();
    let roots = &[root.to_path_buf()];
    for games in [
        steam::discover(roots, &Map::new()),
        steam::discover_with_preferences(roots, &Map::new(), &root.join("mygs")),
    ] {
        assert_eq!(
            games
                .iter()
                .map(|game| game.app_id.as_str())
                .collect::<Vec<_>>(),
            ["620"]
        );
    }
}

#[test]
fn first_run_native_launch_uses_official_metadata_without_mygs_account_or_recipe() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Steam");
    let state = temp.path().join("mygs-state");
    manifest(&root, 620, "Fixture");
    let exe = root.join("steamapps/common/Fixture/bin/game");
    executable(&exe);
    cache(
        &root,
        BTreeMap::from([(
            620,
            json!({"appid":"620","config":{"launch":{"0":{"executable":"bin/game","workingdir":"bin","arguments":"--quality \"high detail\"","config":{"oslist":"linux","osarch":"64"}}}}}),
        )]),
    );
    let before = fs::read(root.join("appcache/appinfo.vdf")).unwrap();
    let games = steam::discover_with_preferences(std::slice::from_ref(&root), &Map::new(), &state);
    let game = &games[0];
    let recipe = game
        .launch
        .as_ref()
        .expect("installed metadata should be playable without sign-in");
    assert_eq!(recipe.executable, exe);
    assert_eq!(recipe.cwd, exe.parent().unwrap());
    assert_eq!(recipe.args, ["--quality", "high detail"]);
    assert_eq!(recipe.env["SteamAppId"], "620");
    assert_eq!(fs::read(root.join("appcache/appinfo.vdf")).unwrap(), before);
    assert!(
        !state.exists(),
        "discovery must not create account or operation state"
    );
}

#[test]
fn explicit_owner_recipe_wins_and_invalid_owner_recipe_does_not_get_replaced() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Steam");
    manifest(&root, 620, "Fixture");
    let exe = root.join("steamapps/common/Fixture/game");
    executable(&exe);
    cache(
        &root,
        BTreeMap::from([(
            620,
            json!({"appid":"620","config":{"launch":{"0":{"executable":"game","arguments":"--from-metadata"}}}}),
        )]),
    );
    let recipe = json!({"executable":exe,"cwd":exe.parent(),"args":["--owner-option"],"env":{},"stream_env":{}});
    let recipes = Map::from_iter([("620".into(), recipe)]);
    let games = steam::discover_with_preferences(
        std::slice::from_ref(&root),
        &recipes,
        &temp.path().join("mygs"),
    );
    assert_eq!(games[0].launch.as_ref().unwrap().args, ["--owner-option"]);
    let invalid = Map::from_iter([(
        "620".into(),
        json!({"executable":"/missing","args":[],"cwd":root}),
    )]);
    let games = steam::discover_with_preferences(
        std::slice::from_ref(&root),
        &invalid,
        &temp.path().join("mygs"),
    );
    assert!(games[0].launch.is_none());
    assert_eq!(games[0].reason, "invalid-owned-launch-recipe");
}

#[test]
fn windows_offline_metadata_uses_steams_selected_installed_proton_and_preserves_progress() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Steam");
    let library = temp.path().join("OtherLibrary");
    manifest(&library, 620, "Fixture");
    manifest(&library, 1493710, "Proton - Fixture");
    fs::write(library.join("steamapps/common/Fixture/game.exe"), "fixture").unwrap();
    executable(&library.join("steamapps/common/Proton - Fixture/proton"));
    executable(&root.join("linux64/steamclient.so"));
    fs::create_dir_all(root.join("steamapps")).unwrap();
    fs::write(
        root.join("steamapps/libraryfolders.vdf"),
        format!(
            r#""libraryfolders" {{ "0" {{ "path" "{}" }} }}"#,
            library.display()
        ),
    )
    .unwrap();
    fs::create_dir_all(root.join("config")).unwrap();
    fs::write(root.join("config/config.vdf"),r#""InstallConfigStore" {"Software" {"Valve" {"Steam" {"CompatToolMapping" {"620" {"name" "fixture-proton"}}}}}}"#).unwrap();
    cache(
        &root,
        BTreeMap::from([
            (
                620,
                json!({"appid":"620","config":{"launch":{"0":{"executable":"game.exe","arguments":"--fixture","config":{"oslist":"windows"}}}}}),
            ),
            (
                891390,
                json!({"appid":"891390","extended":{"compat_tools":{"fixture-proton":{"appid":"1493710"},"proton-stable":{"appid":"1493710"}}}}),
            ),
        ]),
    );
    let prefix = library.join("steamapps/compatdata/620");
    fs::create_dir_all(&prefix).unwrap();
    fs::write(prefix.join("save"), "original progress").unwrap();
    let state = temp.path().join("mygs");
    let games = steam::discover_with_preferences(std::slice::from_ref(&root), &Map::new(), &state);
    let recipe = games
        .iter()
        .find(|game| game.app_id == "620")
        .unwrap()
        .launch
        .as_ref()
        .expect("configured official Proton must be available without MyGS runtime settings");
    assert_eq!(
        recipe.executable,
        library.join("steamapps/common/Proton - Fixture/proton")
    );
    assert_eq!(
        recipe.args,
        [
            "waitforexitandrun",
            library
                .join("steamapps/common/Fixture/game.exe")
                .to_str()
                .unwrap(),
            "--fixture"
        ]
    );
    assert_eq!(
        recipe.env["STEAM_COMPAT_DATA_PATH"],
        prefix.to_str().unwrap()
    );
    assert_eq!(
        recipe
            .env
            .get("STEAM_COMPAT_LIBRARY_PATHS")
            .map(String::as_str),
        library.join("steamapps").to_str()
    );
    assert!(!recipe.env.contains_key("MYGS_ENVIRONMENT_ID"));
    assert_eq!(
        fs::read_to_string(prefix.join("save")).unwrap(),
        "original progress"
    );
    assert!(!state.exists());
    // With no saved mapping, retain the exact installed runner that initialized
    // this installation's prefix; no choice of an arbitrary latest tool.
    let config_path = root.join("config/config.vdf");
    let selection = fs::read(&config_path).unwrap();
    fs::remove_file(&config_path).unwrap();
    let tool_root = library.join("steamapps/common/Proton - Fixture");
    fs::write(
        prefix.join("config_info"),
        format!(
            "10.0-1\n{}/files/share/fonts/\n{}/files/lib/\n",
            tool_root.display(),
            tool_root.display()
        ),
    )
    .unwrap();
    let inferred =
        steam::discover_with_preferences(std::slice::from_ref(&root), &Map::new(), &state);
    assert_eq!(
        inferred
            .iter()
            .find(|game| game.app_id == "620")
            .unwrap()
            .launch
            .as_ref()
            .unwrap()
            .executable,
        tool_root.join("proton")
    );
    // A Cloud recovery has no recipe: it maps the same prefix's tool.
    assert_eq!(
        steam::prefix_tool(&prefix),
        Some(tool_root.join("proton").canonicalize().unwrap())
    );
    let verified_info = fs::read(prefix.join("config_info")).unwrap();
    fs::write(prefix.join("config_info"), "stale metadata").unwrap();
    assert_eq!(steam::prefix_tool(&prefix), None);
    let unknown =
        steam::discover_with_preferences(std::slice::from_ref(&root), &Map::new(), &state);
    assert!(
        unknown
            .iter()
            .find(|game| game.app_id == "620")
            .unwrap()
            .launch
            .is_none(),
        "an existing unverified prefix must not switch to the published stable alias"
    );
    fs::write(prefix.join("config_info"), verified_info).unwrap();
    fs::write(&config_path, selection).unwrap();

    // A genuinely absent prefix may use the ordinary published stable alias.
    // Both the alias and its installed AppID are actual Steam metadata.
    let saved_selection = fs::read(&config_path).unwrap();
    fs::remove_file(&config_path).unwrap();
    let existing_progress = temp.path().join("existing-progress");
    fs::rename(&prefix, &existing_progress).unwrap();
    let cold = steam::discover_with_preferences(std::slice::from_ref(&root), &Map::new(), &state);
    let cold = cold
        .iter()
        .find(|game| game.app_id == "620")
        .unwrap()
        .launch
        .as_ref()
        .unwrap();
    assert_eq!(cold.executable, tool_root.join("proton"));
    assert_eq!(cold.env["STEAM_COMPAT_DATA_PATH"], prefix.to_str().unwrap());
    assert!(!cold.env.contains_key("MYGS_STEAM_PREFIX_REVIEW_REQUIRED"));
    assert!(
        !prefix.exists(),
        "discovery must not create even a cold prefix"
    );
    fs::rename(existing_progress, &prefix).unwrap();
    fs::write(&config_path, saved_selection).unwrap();

    // A different copy's same-AppID prefix is never silently adopted when this
    // selected installation has no prefix of its own.
    let old_prefix = root.join("steamapps/compatdata/620");
    fs::create_dir_all(&old_prefix).unwrap();
    fs::write(old_prefix.join("save"), "other copy progress").unwrap();
    let retained = temp.path().join("retained-prefix");
    fs::rename(&prefix, &retained).unwrap();
    let conflict =
        steam::discover_with_preferences(std::slice::from_ref(&root), &Map::new(), &state);
    let conflict = conflict.iter().find(|game| game.app_id == "620").unwrap();
    let review_recipe = conflict.launch.as_ref().unwrap();
    assert_eq!(
        review_recipe.env["STEAM_COMPAT_DATA_PATH"],
        prefix.to_str().unwrap()
    );
    assert_eq!(review_recipe.env["MYGS_STEAM_PREFIX_REVIEW_REQUIRED"], "1");
    let compatibility = temp.path().join("compatibility");
    let refused = steam::with_compatibility_attempt_for_backend(
        review_recipe,
        &compatibility,
        &conflict.id,
        None,
        mygs_store_steam::policy::Backend::Hybrid,
    )
    .unwrap_err();
    assert!(refused.to_string().contains("Another Steam installation"));
    // Selecting a reviewed independent copy resolves the barrier, and its
    // internal discovery marker never reaches the game process environment.
    let environments =
        mygs_runners::EnvironmentStore::new(compatibility.clone(), temp.path().join("data"));
    let profile = environments
        .create("reviewed-copy", mygs_runners::WindowsArch::Win64)
        .unwrap();
    mygs_runners::CompatibilityConfig {
        default_runner: mygs_runners::RunnerKind::Proton,
        family: "proton".into(),
        version: tool_root.join("proton").to_str().unwrap().into(),
        custom_runner_paths: vec![tool_root.join("proton")],
        ..Default::default()
    }
    .save(&compatibility)
    .unwrap();
    mygs_runners::save_game_settings(
        &compatibility,
        &conflict.id,
        &mygs_runners::GameSettings {
            environment_id: Some(profile.id),
            ..Default::default()
        },
    )
    .unwrap();
    let reviewed = steam::with_compatibility_attempt_for_backend(
        review_recipe,
        &compatibility,
        &conflict.id,
        None,
        mygs_store_steam::policy::Backend::Hybrid,
    )
    .unwrap();
    assert!(
        !reviewed
            .env
            .contains_key("MYGS_STEAM_PREFIX_REVIEW_REQUIRED")
    );
    assert_eq!(
        reviewed.env["STEAM_COMPAT_DATA_PATH"],
        profile.prefix.to_str().unwrap()
    );
    assert!(!prefix.exists());
    assert_eq!(
        fs::read_to_string(old_prefix.join("save")).unwrap(),
        "other copy progress"
    );
    fs::rename(retained, &prefix).unwrap();
    fs::remove_file(library.join("steamapps/common/Proton - Fixture/proton")).unwrap();
    let games = steam::discover_with_preferences(&[root], &Map::new(), &state);
    let game = games.iter().find(|game| game.app_id == "620").unwrap();
    assert!(
        game.launch.is_none(),
        "missing selected runtime must not pick an unrelated runner"
    );
    assert!(
        game.reason.contains("selected compatibility tool"),
        "{}",
        game.reason
    );
}

#[test]
fn local_metadata_does_not_launch_paths_outside_the_installation_or_guess_missing_executables() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Steam");
    manifest(&root, 620, "Fixture");
    executable(&root.join("steamapps/common/outside"));
    for path in ["../outside", "/bin/sh", "missing"] {
        cache(
            &root,
            BTreeMap::from([(
                620,
                json!({"appid":"620","config":{"launch":{"0":{"executable":path}}}}),
            )]),
        );
        let games = steam::discover_with_preferences(
            std::slice::from_ref(&root),
            &Map::new(),
            &temp.path().join("mygs"),
        );
        assert!(
            games[0].launch.is_none(),
            "unsafe metadata was accepted: {path}"
        );
    }
}

#[test]
#[ignore = "read-only owner-machine probe; never starts Steam or a game"]
fn real_installed_metadata_with_fresh_mygs_state() {
    let state = tempfile::tempdir().unwrap();
    let roots = steam::default_client_roots();
    let games = steam::discover_with_preferences(&roots, &Map::new(), state.path());
    let installed = games.iter().filter(|game| game.installed).count();
    let ready = games
        .iter()
        .filter(|game| game.installed && game.launch.is_some())
        .count();
    let proton = games
        .iter()
        .filter_map(|game| game.launch.as_ref())
        .filter(|launch| {
            launch
                .executable
                .file_name()
                .is_some_and(|name| name == "proton")
        })
        .count();
    let untouched = fs::read_dir(state.path()).unwrap().next().is_none();
    println!(
        "{}",
        json!({"installedCount":installed,"readyCount":ready,"protonRecipes":proton,"nativeOrRuntimeRecipes":ready-proton,"blockedCount":installed-ready,"freshMygsRootUnchanged":untouched})
    );
    assert!(untouched);
    assert!(
        installed > 0,
        "This probe requires an installed Steam title"
    );
    assert!(
        ready > 0,
        "No installed title had usable offline launch metadata"
    );
}

fn uninstalled_owned(app: &str, title: &str) -> mygs_store_steam::OwnedGame {
    mygs_store_steam::OwnedGame {
        app_id: app.into(),
        title: title.into(),
        platform: "linux".into(),
        ..Default::default()
    }
}

#[test]
fn steam_apps_that_are_not_games_stay_out_of_every_library_path() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Steam");
    let state = temp.path().join("mygs-state");
    manifest(&root, 620, "Fixture");
    manifest(&root, 993090, "Lossless Scaling");
    manifest(&root, 1493710, "Proton Experimental");
    manifest(&root, 480, "Untyped Fixture");
    cache(
        &root,
        BTreeMap::from([
            (620, json!({"appid":"620","common":{"type":"game"}})),
            (
                993090,
                json!({"appid":"993090","common":{"type":"Application"}}),
            ),
            (1000, json!({"appid":"1000","common":{"type":"Video"}})),
            (1001, json!({"appid":"1001","common":{"type":"Game"}})),
        ]),
    );
    let ids = |games: &[steam::SteamGame]| {
        let mut ids: Vec<String> = games.iter().map(|game| game.app_id.clone()).collect();
        ids.sort();
        ids
    };
    let roots = [root.clone()];
    // 480 has no appinfo type and stays; Proton has none and the name list drops it.
    assert_eq!(ids(&steam::discover(&roots, &Map::new())), ["480", "620"]);
    assert_eq!(
        ids(&steam::discover_with_preferences(
            &roots,
            &Map::new(),
            &state
        )),
        ["480", "620"]
    );
    let owned = [
        uninstalled_owned("1000", "Fixture Film"),
        uninstalled_owned("1001", "Owned Fixture"),
        uninstalled_owned("1002", "Owned Untyped"),
        uninstalled_owned("993090", "Lossless Scaling"),
    ];
    let library = steam::discover_library(&roots, &Map::new(), &owned, &state, &state);
    assert_eq!(ids(&library), ["1001", "1002", "480", "620"]);
    let mut merged = steam::discover(&roots, &Map::new());
    steam::merge_owned_with_roots(&mut merged, &owned, &state, &roots);
    assert_eq!(ids(&merged), ["1001", "1002", "480", "620"]);
}
