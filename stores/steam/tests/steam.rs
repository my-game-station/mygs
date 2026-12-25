#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_store_steam::steam::{
    client_root, configured_library_roots, discover, managed_library, official_roots_for_home,
    read_recipes, roots_for_home,
};
use serde_json::{Map, Value, json};
use std::fs;
use std::path::Path;

fn manifest(dir: &Path, app: &str, name: &str, install: &str, flags: &str) {
    fs::create_dir_all(dir.join("steamapps/common").join(install)).unwrap();
    fs::write(
        dir.join(format!("steamapps/appmanifest_{app}.acf")),
        format!("\"AppState\" {{ \"appid\" \"{app}\" \"name\" \"{name}\" \"installdir\" \"{install}\" \"StateFlags\" \"{flags}\" }}"),
    ).unwrap();
}

fn recipes(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

#[test]
fn discovers_games_with_daemon_ids_and_reasons() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("Steam");
    let lib2 = t.path().join("lib2");
    manifest(&root, "620", "Portal 2", "Portal 2", "4");
    manifest(&root, "1228960", "Proton 8.0", "Proton 8.0", "4");
    manifest(
        &root,
        "1628350",
        "Steam Linux Runtime 3.0 (sniper)",
        "SteamLinuxRuntime_sniper",
        "4",
    );
    manifest(&root, "999", "Protonaut", "Protonaut", "6");
    manifest(&lib2, "268910", "Cuphead", "Cuphead", "2");
    manifest(&lib2, "620", "Portal 2 duplicate", "Portal 2", "4");
    fs::write(
        root.join("steamapps/libraryfolders.vdf"),
        format!("\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} \"1\" {{ \"path\" \"relative\" }} }}", lib2.display()),
    ).unwrap();

    let games = discover(&[root.clone(), root.clone()], &Map::new());
    let names: Vec<_> = games.iter().map(|g| g.name.as_str()).collect();
    assert_eq!(names, ["Portal 2", "Protonaut", "Cuphead"]);
    let portal = &games[0];
    assert_eq!(
        portal.id,
        "c00cb4413a7c404033df7b11a5f20406aabe8978bfe31206d83812610ab7c72e"
    );
    assert!(portal.installed);
    assert_eq!(portal.reason, "owned-launch-recipe-required");
    assert_eq!(games[2].reason, "installation-incomplete");
    let lg = portal.library_game();
    assert_eq!(lg.identity.unwrap().value, "620");
    assert!(!lg.launch_ready);
}

#[test]
fn discovery_keeps_pending_updates_installed_and_refuses_broken_states() {
    let t = tempfile::tempdir().unwrap();
    for (flags, installed) in [
        ("4", true),
        ("6", true),
        ("260", true),
        ("1028", true),
        ("1030", true),
        ("36", false),
        ("132", false),
        ("2052", false),
        ("5", false),
        ("2", false),
        ("0", false),
        ("invalid", false),
    ] {
        manifest(t.path(), "620", "Fixture", "Fixture", flags);
        let games = discover(&[t.path().to_path_buf()], &Map::new());
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].installed, installed, "state {flags}");
        if !installed {
            assert_eq!(games[0].reason, "installation-incomplete");
            assert!(games[0].launch.is_none());
            assert!(!games[0].library_game().launch_ready);
        }
    }
}

#[test]
fn recipes_make_games_launchable_or_invalid() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("Steam");
    manifest(&root, "620", "Portal 2", "Portal 2", "4");
    let game_dir = root.join("steamapps/common/Portal 2");
    let exe = game_dir.join("portal2.sh");
    fs::write(&exe, "#!/bin/sh\n").unwrap();
    std::process::Command::new("chmod")
        .arg("755")
        .arg(&exe)
        .status()
        .unwrap();

    let good = json!({"620": {"executable": exe, "args": ["-novid"], "cwd": game_dir,
        "env": {"SteamAppId": "620"},
        "stream_env": {"SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT": "0x1234/0x5678"}}});
    let g = &discover(std::slice::from_ref(&root), &recipes(good.clone()))[0];
    assert!(g.reason.is_empty());
    let launch = g.launch.as_ref().unwrap();
    assert_eq!(launch.args, ["-novid"]);
    assert_eq!(
        launch.stream_env["SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT"],
        "0x1234/0x5678"
    );

    let linked = t.path().join("linked-dir");
    std::os::unix::fs::symlink(&game_dir, &linked).unwrap();
    let mutations: Vec<(&str, Value)> = vec![
        ("cwd", json!(linked)),
        ("args", json!(["-applaunch"])),
        ("args", json!(["steam://run/620"])),
        ("args", json!("not-an-array")),
        ("executable", json!("relative/portal2.sh")),
        ("cwd", json!("relative/dir")),
        ("env", json!({"SteamAppId": "621"})),
        ("env", json!({"LD_PRELOAD": "/x.so"})),
        ("env", json!({"STEAM_COMPAT_DATA_PATH": "relative"})),
        (
            "stream_env",
            json!({"SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT": "0x1234/0x5678,"}),
        ),
        ("process_visibility", json!("public")),
    ];
    for (key, value) in mutations {
        let mut r = good.clone();
        r["620"][key] = value.clone();
        let g = &discover(std::slice::from_ref(&root), &recipes(r))[0];
        assert!(g.launch.is_none(), "{key}={value} accepted");
        assert_eq!(g.reason, "invalid-owned-launch-recipe", "{key}={value}");
    }

    let steam_bin = game_dir.join("steam.sh");
    fs::write(&steam_bin, "#!/bin/sh\n").unwrap();
    std::process::Command::new("chmod")
        .arg("755")
        .arg(&steam_bin)
        .status()
        .unwrap();
    let mut r = good;
    r["620"]["executable"] = json!(steam_bin);
    assert!(discover(&[root], &recipes(r))[0].launch.is_none());
}

#[test]
fn recipe_file_rules() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path().join("recipes.json");
    fs::write(&p, r#"{"620": {}}"#).unwrap();
    assert!(read_recipes(&p).contains_key("620"));
    assert!(read_recipes(Path::new("recipes.json")).is_empty());
    fs::write(&p, "[1]").unwrap();
    assert!(read_recipes(&p).is_empty());
}

#[test]
fn content_roots_include_official_and_separate_managed_storage() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    let data = t.path().join("custom-data");
    let roots = roots_for_home(&home, &data);
    let managed = managed_library(&data);
    assert_eq!(
        managed,
        mygs_library::layout::data(&data).join("sources/steam/library")
    );
    assert_eq!(roots.first(), Some(&managed));
    for official in official_roots_for_home(&home) {
        assert!(roots.contains(&official));
        assert_ne!(managed, official);
    }
    manifest(&managed, "620", "Managed Portal", "Portal", "4");
    manifest(
        &home.join(".local/share/Steam"),
        "620",
        "External Portal",
        "Portal",
        "4",
    );
    manifest(
        &home.join(".local/share/Steam"),
        "621",
        "Same title",
        "Other",
        "4",
    );
    let games = discover(&roots, &Map::new());
    assert_eq!(games.len(), 2);
    assert_eq!(games[0].name, "Managed Portal");
    assert_eq!(games[0].directory, managed.join("steamapps/common/Portal"));
    assert_eq!(games[1].app_id, "621");
}

#[test]
fn configured_storage_and_client_roots_have_distinct_validation() {
    let t = tempfile::tempdir().unwrap();
    let library = t.path().join("content-only");
    manifest(&library, "620", "Fixture", "Fixture", "4");
    let core = t.path().join("core");
    fs::create_dir_all(core.join("linux64")).unwrap();
    fs::write(core.join("linux64/steamclient.so"), "fixture").unwrap();
    assert!(client_root(std::slice::from_ref(&library)).is_none());
    assert_eq!(client_root(&[library.clone(), core.clone()]), Some(core));
    let config = t.path().join("storage.json");
    fs::write(
        &config,
        serde_json::to_vec(&json!({"libraries":[library, "relative", "/unsafe/../path", library]}))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(configured_library_roots(&config), vec![library]);
    fs::write(&config, "invalid").unwrap();
    assert!(configured_library_roots(&config).is_empty());
}

#[test]
fn default_discovery_uses_normal_runtime_location_without_comparison_environment() {
    const CHILD: &str = "MYGS_TEST_NORMAL_RUNTIME_DISCOVERY";
    if std::env::var_os(CHILD).is_some() {
        let config = mygs_store_steam::standalone::RuntimeConfig::from_env().unwrap();
        let roots = mygs_store_steam::steam::default_roots();
        assert!(roots.contains(&config.root));
        assert_eq!(client_root(&roots), Some(config.root));
        return;
    }
    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().join("data");
    let root = mygs_library::layout::data(&data).join("steam/runtime");
    fs::create_dir_all(root.join("linux64")).unwrap();
    fs::write(root.join("linux64/steamclient.so"), "fixture").unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "default_discovery_uses_normal_runtime_location_without_comparison_environment",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env("HOME", fixture.path().join("home"))
        .env("XDG_DATA_HOME", data)
        .env("XDG_CONFIG_HOME", fixture.path().join("config"))
        .env(mygs_library::home::PIN_VARIABLE, fixture.path())
        .env_remove("MYGS_STEAM_RUNTIME_ROOT")
        .env_remove("MYGS_STEAM_RUNTIME_BINARY")
        .env_remove("MYGS_STEAM_RUNTIME_HOME")
        .status()
        .unwrap();
    assert!(status.success());
}
