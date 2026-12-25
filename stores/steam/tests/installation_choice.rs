#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_store_steam::{OwnedGame, installation, steam};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

fn copy(library: &Path) -> PathBuf {
    let directory = library.join("steamapps/common/Fixture");
    fs::create_dir_all(&directory).unwrap();
    fs::write(library.join("steamapps/appmanifest_620.acf"),
        "\"AppState\" { \"appid\" \"620\" \"name\" \"Fixture\" \"installdir\" \"Fixture\" \"StateFlags\" \"4\" }").unwrap();
    fs::write(directory.join("game"), "fixture").unwrap();
    fs::set_permissions(directory.join("game"), fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

#[test]
fn selected_copy_and_missing_selection_never_fall_back_to_another_installation() {
    let t = tempfile::tempdir().unwrap();
    let state = t.path().join("state");
    fs::create_dir(&state).unwrap();
    let official = t.path().join("Steam");
    let managed = t.path().join("managed");
    let external = copy(&official);
    let independent = copy(&managed);
    fs::write(
        state.join("installs.json"),
        serde_json::to_vec(&json!({"620": {
            "appId":"620", "installDir":independent
        }}))
        .unwrap(),
    )
    .unwrap();
    let roots = [official.clone(), managed];
    let recipes =
        json!({"620": {"executable":independent.join("game"), "cwd":independent, "args":[]}});
    let recipes = recipes.as_object().unwrap();
    let games = steam::discover_with_preferences(&roots, recipes, &state);
    assert_eq!(games.len(), 1);
    assert_eq!(games[0].directory, independent);
    let references = installation::installation_references(&state, "620", &roots).unwrap();
    let selected = installation::installation_id("620", &external).unwrap();
    installation::set_preferred(&state, "620", Some(&selected), &references).unwrap();
    let mut games = steam::discover_with_preferences(&roots, recipes, &state);
    assert_eq!(games[0].directory, external);
    assert!(
        games[0].launch.is_none(),
        "another copy's explicit recipe must not launch"
    );
    let owned = OwnedGame {
        app_id: "620".into(),
        title: "Fixture".into(),
        installed: true,
        install_path: Some(independent.clone()),
        platform: "linux".into(),
        launch_configs: vec![json!({"executable":"game","config":{"oslist":"linux"}})],
        ..Default::default()
    };
    steam::merge_owned_with_preferences(
        &mut games,
        std::slice::from_ref(&owned),
        &state,
        &roots,
        &state,
    );
    assert_eq!(
        games[0].launch.as_ref().unwrap().executable,
        external.join("game")
    );
    fs::remove_file(official.join("steamapps/appmanifest_620.acf")).unwrap();
    let mut games = steam::discover_with_preferences(&roots, recipes, &state);
    steam::merge_owned_with_preferences(&mut games, &[owned], &state, &roots, &state);
    assert_eq!(games.len(), 1);
    assert!(!games[0].installed);
    assert!(games[0].directory.as_os_str().is_empty());
    assert!(games[0].launch.is_none());
    assert_eq!(games[0].reason, "selected-steam-installation-unavailable");
}

#[test]
fn choices_survive_missing_libraries_and_corruption_does_not_enable_a_fallback() {
    let t = tempfile::tempdir().unwrap();
    let state = t.path().join("state");
    fs::create_dir(&state).unwrap();
    let library = t.path().join("library");
    let directory = copy(&library);
    let id = installation::installation_id("620", &directory).unwrap();
    fs::write(
        state.join("installation-preferences.json"),
        serde_json::to_vec(&json!({"620":id})).unwrap(),
    )
    .unwrap();
    let games = steam::discover_with_preferences(&[], &Default::default(), &state);
    assert_eq!(games.len(), 1);
    assert!(!games[0].installed);
    fs::write(state.join("installation-preferences.json"), "invalid").unwrap();
    let mut games = steam::discover_with_preferences(
        std::slice::from_ref(&library),
        &Default::default(),
        &state,
    );
    assert_eq!(games.len(), 1);
    assert!(!games[0].installed);
    assert_eq!(games[0].reason, "steam-installation-choice-invalid");
    let owned = OwnedGame {
        app_id: "620".into(),
        installed: true,
        install_path: Some(directory),
        platform: "linux".into(),
        launch_configs: vec![json!({"executable":"game"})],
        ..Default::default()
    };
    steam::merge_owned_with_preferences(&mut games, &[owned], &state, &[library], &state);
    assert!(games[0].launch.is_none());
    assert!(games[0].directory.as_os_str().is_empty());
}
