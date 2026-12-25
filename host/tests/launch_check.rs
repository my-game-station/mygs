//! The early launch check reads local files only and changes nothing.
use mygs_extension::supervisor::Timeouts;
use mygs_host::host_library::{HostLibrary, InProcessLibrary, LibraryInputs};
use mygs_library::sha256_hex;
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

fn tree(root: &Path) -> Vec<(String, Vec<u8>, u32)> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let bytes = if meta.is_file() {
                fs::read(&path).unwrap()
            } else {
                vec![]
            };
            if meta.is_dir() {
                pending.push(path.clone());
            }
            found.push((path.display().to_string(), bytes, meta.permissions().mode()));
        }
    }
    found.sort();
    found
}

#[tokio::test]
async fn an_early_check_reads_only_and_names_its_blockers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("steam")).unwrap();
    let game = root.join("installed");
    fs::create_dir(&game).unwrap();
    let exe = game.join("game");
    fs::write(&exe, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(root.join("steam/library.json"),json!({"games":[{"app_id":"620","title":"Installed fixture","installed":true,"install_path":game,"platform":"linux","launch":{"executable":exe,"cwd":game,"args":[],"env":{}},"launch_readiness":"ready"},{"app_id":"621","title":"Owned uninstalled fixture","installed":false,"platform":"linux"}],"synced_at":1}).to_string()).unwrap();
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
    let before = tree(root);
    let uninstalled = library.launch_check(&sha256_hex("steam:621")).await;
    assert_eq!(uninstalled.blockers, ["not_installed"]);
    assert_eq!(uninstalled.route, None);
    // No Steam manifest beside this copy: the installation cannot be verified locally.
    let installed = library.launch_check(&sha256_hex("steam:620")).await;
    assert_eq!(installed.blockers, ["installation_unavailable"]);
    let unknown = library.launch_check(&"ab".repeat(32)).await;
    assert_eq!(unknown.blockers, ["not_installed"]);
    assert_eq!(tree(root), before, "a launch check never writes");
}
