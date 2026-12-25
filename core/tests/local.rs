use mygs_library::local::load;

#[test]
fn windows_readiness_and_atomic_registration_preserve_native_defaults() {
    use mygs_library::local::{self, LocalGame, LocalPlatform};
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("local-games.json");
    let exe = temp.path().join("game.exe");
    std::fs::write(&exe, "fixture").unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mut game: LocalGame = serde_json::from_value(serde_json::json!({"key":"win", "name":"Windows game", "executable":exe, "cwd":temp.path()})).unwrap();
    assert_eq!(game.platform, LocalPlatform::Native);
    assert!(!game.library_game().launch_ready);
    game.platform = LocalPlatform::Windows;
    assert!(game.library_game().installed);
    assert_eq!(
        game.library_game().readiness_reason,
        "local-environment-required"
    );
    game.environment_id = Some("local-win".into());
    assert!(game.library_game().launch_ready);
    local::add(&path, game.clone()).unwrap();
    let before = std::fs::read(&path).unwrap();
    assert!(local::add(&path, game.clone()).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    game.name = "Updated".into();
    local::update(&path, game).unwrap();
    assert_eq!(load(&path).unwrap()[0].name, "Updated");
    local::remove(&path, "win").unwrap();
    assert!(load(&path).unwrap().is_empty());
    assert!(
        exe.is_file(),
        "registration removal never removes game data"
    );
}

#[test]
fn duplicate_ids_and_unsafe_paths_are_rejected_on_load() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("local-games.json");
    let game =
        serde_json::json!({"key":"same", "name":"Name", "executable":"/game.exe", "cwd":"/"});
    std::fs::write(
        &path,
        serde_json::json!({"games":[game.clone(), game]}).to_string(),
    )
    .unwrap();
    assert!(load(&path).is_err());
    std::fs::write(&path, serde_json::json!({"games":[{"key":"same", "name":"Name", "executable":"/../game.exe", "cwd":"/"}]}).to_string()).unwrap();
    assert!(load(&path).is_err());
}

#[test]
fn local_games_file() {
    let t = tempfile::tempdir().unwrap();
    assert!(load(&t.path().join("missing.json")).unwrap().is_empty());
    let exe = t.path().join("game");
    std::fs::write(&exe, "#!/bin/sh\n").unwrap();
    std::process::Command::new("chmod")
        .arg("755")
        .arg(&exe)
        .status()
        .unwrap();
    let file = t.path().join("local-games.json");
    std::fs::write(&file, serde_json::json!({"games": [
        {"key": "k1", "name": "Mine", "executable": exe, "args": ["-w"], "cwd": t.path()},
        {"key": "k2", "name": "Gone", "executable": t.path().join("nope"), "args": [], "cwd": t.path()}
    ]}).to_string()).unwrap();
    let games = load(&file).unwrap();
    let a = games[0].library_game();
    assert_eq!(a.id, mygs_library::sha256_hex("local:k1"));
    assert!(a.launch_ready);
    let b = games[1].library_game();
    assert!(!b.launch_ready);
    assert_eq!(b.readiness_reason, "local-executable-missing");

    std::fs::write(
        &file,
        r#"{"games": [{"key": "", "name": "x", "executable": "/x", "args": [], "cwd": "/"}]}"#,
    )
    .unwrap();
    assert!(load(&file).is_err());
}
