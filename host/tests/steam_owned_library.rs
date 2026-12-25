use mygs_extension::supervisor::Timeouts;
use mygs_host::host_library::{HostLibrary, InProcessLibrary, LibraryInputs, RunState};
use mygs_library::sha256_hex;
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt};
#[tokio::test]
async fn cached_owned_steam_games_keep_uninstalled_titles_and_native_launch_readiness() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("steam")).unwrap();
    let game = root.join("installed");
    fs::create_dir(&game).unwrap();
    let exe = game.join("game");
    fs::write(&exe, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(root.join("steam/library.json"),json!({"games":[{"app_id":"620","title":"Installed fixture","installed":true,"install_path":game,"platform":"linux","launch":{"executable":exe,"cwd":game,"args":[],"env":{}},"launch_readiness":"ready"},{"app_id":"621","title":"Owned uninstalled fixture","installed":false,"platform":"linux","description":"Metadata remains visible"}],"synced_at":1}).to_string()).unwrap();
    let ini = root.join("Kyty.ini");
    fs::write(
        &ini,
        format!("[Launcher]\nsteam_roots={}\n", root.join("empty").display()),
    )
    .unwrap();
    let library = InProcessLibrary::new(HostLibrary::new(
        LibraryInputs {
            launcher_ini: ini,
            local_games: root.join("local-games.json"),
            extensions: root.join("extensions"),
            data_home: root.join("data"),
        },
        Timeouts::default(),
    ));
    library.reload().await;
    let snapshot = library
        .0
        .lock()
        .await
        .library_body(None, &RunState::default());
    let games = snapshot["games"].as_array().unwrap();
    let installed = games
        .iter()
        .find(|g| g["id"] == sha256_hex("steam:620"))
        .unwrap();
    assert_eq!(installed["launch_ready"], true);
    let owned = games
        .iter()
        .find(|g| g["id"] == sha256_hex("steam:621"))
        .unwrap();
    assert_eq!(owned["installed"], false);
    assert_eq!(owned["launch_ready"], false);
    assert_eq!(owned["description"], "Metadata remains visible");
}
