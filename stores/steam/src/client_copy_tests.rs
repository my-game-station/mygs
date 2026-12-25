use super::installation_references;
use crate::depot_files::fixtures;
use mygs_store_contract::StopSignal;
use mygs_store_contract::testing::StopSwitch;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

/// With Steam closed, for as long as `running` says so.
fn attempt(
    app: &str,
    directory: &Path,
    clients: &[PathBuf],
    stop: &dyn StopSignal,
    running: &(dyn Fn() -> bool + Send + Sync),
) -> anyhow::Result<bool> {
    // MyGS's own folder: beside the library, so it lasts as long as the test's.
    let root = directory
        .ancestors()
        .nth(4)
        .unwrap_or(Path::new("/nonexistent"));
    super::remove_client_copy(root, app, directory, clients, stop, running)
}

/// The one Steam folder here is the library itself.
fn remove_client_copy(app: &str, directory: &Path) -> anyhow::Result<()> {
    let go = StopSwitch::default();
    assert!(attempt(app, directory, &[], &go, &|| false)?);
    Ok(())
}

fn library() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let apps = dir.path().join("lib/steamapps");
    fs::create_dir_all(apps.join("common/Game/bin")).unwrap();
    fs::write(apps.join("common/Game/bin/game"), b"x").unwrap();
    fs::write(
        apps.join("appmanifest_440.acf"),
        r#""AppState" { "appid" "440" "StateFlags" "4" "installdir" "Game"
            "InstalledDepots" { "441" { "manifest" "123" } "442" { "manifest" "7" } } }"#,
    )
    .unwrap();
    let lists = dir.path().join("lib/depotcache");
    fs::create_dir_all(&lists).unwrap();
    // Two depots of one game: the second replaces a file of the first, and spells the folder
    // in its own letter case.
    let first = fixtures::manifest(441, 123, false, &[("bin/game", b"base"), ("a.ini", b"def")]);
    let second = fixtures::manifest(442, 7, false, &[("BIN/game", b"x"), ("bin/none", b"")]);
    fs::write(lists.join("441_123.manifest"), first).unwrap();
    fs::write(lists.join("442_7.manifest"), second).unwrap();
    // Saves: Proton prefix and Steam Cloud's userdata stay.
    fs::create_dir_all(apps.join("compatdata/440/pfx")).unwrap();
    fs::create_dir_all(dir.path().join("userdata/1/440/remote")).unwrap();
    (dir, apps)
}

fn code(error: anyhow::Error) -> String {
    error
        .downcast_ref::<mygs_store_contract::StoreError>()
        .unwrap()
        .code
        .clone()
}

#[test]
fn removes_the_folder_and_manifest_and_keeps_saves() {
    let (dir, apps) = library();
    remove_client_copy("440", &apps.join("common/Game")).unwrap();
    assert!(!apps.join("common/Game").exists());
    assert!(!apps.join("appmanifest_440.acf").exists());
    assert!(apps.join("compatdata/440/pfx").is_dir());
    assert!(dir.path().join("userdata/1/440/remote").is_dir());
}

#[test]
fn refuses_escapes_links_and_other_manifests() {
    let (dir, apps) = library();
    let outside = dir.path().join("lib/Game");
    fs::create_dir_all(&outside).unwrap();
    let escape = apps.join("common/../Game");
    for path in [outside.clone(), escape, apps.join("common/Game/bin")] {
        let refused = remove_client_copy("440", &path).unwrap_err();
        assert_eq!(code(refused), "installation-changed", "{path:?}");
    }
    // A linked folder.
    std::os::unix::fs::symlink(&outside, apps.join("common/Linked")).unwrap();
    fs::write(
        apps.join("appmanifest_441.acf"),
        r#""AppState" { "appid" "441" "installdir" "Linked" }"#,
    )
    .unwrap();
    let linked = remove_client_copy("441", &apps.join("common/Linked")).unwrap_err();
    assert_eq!(code(linked), "installation-changed");
    assert!(outside.is_dir());
    // A manifest of another app.
    let other = remove_client_copy("442", &apps.join("common/Game")).unwrap_err();
    assert_eq!(code(other), "installation-changed");
    assert!(apps.join("common/Game/bin/game").is_file());
    assert!(apps.join("appmanifest_440.acf").is_file());
}

#[test]
fn a_folder_another_manifest_names_is_left_to_steam() {
    let (_dir, apps) = library();
    fs::write(
        apps.join("appmanifest_50.acf"),
        r#""AppState" { "appid" "50" "installdir" "game" }"#,
    )
    .unwrap();
    let shared = remove_client_copy("440", &apps.join("common/Game")).unwrap_err();
    assert_eq!(code(shared), "uninstall-by-client");
    assert!(apps.join("common/Game/bin/game").is_file());
    assert!(apps.join("appmanifest_440.acf").is_file());
}

#[test]
fn an_interrupted_uninstall_finishes_with_the_manifest() {
    let (_dir, apps) = library();
    fs::remove_dir_all(apps.join("common/Game")).unwrap();
    remove_client_copy("440", &apps.join("common/Game")).unwrap();
    assert!(!apps.join("appmanifest_440.acf").exists());
}

/// Files of Steam's list that are there and all differ: Steam does it. After an earlier run
/// removed some they are the player's.
#[test]
fn files_that_all_differ_are_left_to_steam_unless_this_uninstall_removed_others() {
    let (_dir, apps) = library();
    let (game, manifest) = (apps.join("common/Game"), apps.join("appmanifest_440.acf"));
    let program = game.join("bin/game");
    fs::write(game.join("a.ini"), b"own").unwrap();
    fs::remove_file(&program).unwrap();
    let refused = remove_client_copy("440", &game).unwrap_err();
    assert_eq!(code(refused), "uninstall-by-client");
    assert!(game.join("a.ini").exists() && game.join("bin").exists() && manifest.exists());

    fs::write(&program, b"x").unwrap();
    let stop = WhenGone(program);
    assert!(!attempt("440", &game, &[], &stop, &|| false).unwrap());
    remove_client_copy("440", &game).unwrap();
    assert_eq!(fs::read(game.join("a.ini")).unwrap(), b"own");
    assert!(!manifest.exists());
}

/// Steam that starts meanwhile works on the same folder and manifest: MyGS leaves both.
#[test]
fn a_steam_that_starts_ends_the_removal_and_a_later_try_goes_on() {
    let (_dir, apps) = library();
    let (game, manifest) = (apps.join("common/Game"), apps.join("appmanifest_440.acf"));
    fs::write(game.join("a.ini"), b"def").unwrap();
    fs::write(game.join("one.sav"), b"progress").unwrap();
    let go = StopSwitch::default();
    // Before the first file.
    let started = attempt("440", &game, &[], &go, &|| true).unwrap_err();
    assert_eq!(code(started), "close-required");
    assert!(game.join("a.ini").exists() && game.join("bin/game").exists());
    // After the files, before the manifest.
    let (program, settings) = (game.join("bin/game"), game.join("a.ini"));
    let late = move || !program.exists() && !settings.exists();
    let started = attempt("440", &game, &[], &go, &late).unwrap_err();
    assert_eq!(code(started), "close-required");
    assert!(manifest.is_file());
    remove_client_copy("440", &game).unwrap();
    assert!(!manifest.exists());
    assert_eq!(fs::read(game.join("one.sav")).unwrap(), b"progress");
}

#[test]
fn mygs_copies_count_records_and_imports() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("installs.json"),
        r#"{"440":{"appId":"440","installDir":"/x","pending":true}}"#,
    )
    .unwrap();
    fs::write(dir.path().join("import-620.json"), "{}").unwrap();
    let apps = super::mygs_copies(dir.path()).unwrap();
    assert_eq!(apps.into_iter().collect::<Vec<_>>(), ["440", "620"]);
}

/// A save in the game's folder, a changed file of Steam's list and an unknown folder stay byte
/// for byte; the folder that is left is no installed copy.
#[test]
fn the_players_files_in_the_folder_stay() {
    let (dir, apps) = library();
    let game = apps.join("common/Game");
    fs::write(game.join("a.ini"), b"own").unwrap();
    fs::write(game.join("one.sav"), b"progress").unwrap();
    fs::write(game.join("bin/none"), b"").unwrap();
    fs::create_dir_all(game.join("mods/new")).unwrap();
    fs::write(game.join("mods/new/a"), b"mod").unwrap();
    fs::create_dir(game.join("empty")).unwrap();
    remove_client_copy("440", &game).unwrap();
    for (path, bytes) in [
        ("a.ini", &b"own"[..]),
        ("one.sav", b"progress"),
        ("mods/new/a", b"mod"),
    ] {
        assert_eq!(fs::read(game.join(path)).unwrap(), bytes, "{path}");
    }
    assert!(!game.join("bin").exists() && !game.join("empty").exists());
    assert!(!apps.join("appmanifest_440.acf").exists());
    let left = installation_references(dir.path(), "440", &[dir.path().join("lib")]).unwrap();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn without_every_usable_list_steam_does_it() {
    let bad: [&dyn Fn(&Path); 4] = [
        &|lists| fs::remove_file(lists.join("442_7.manifest")).unwrap(),
        &|lists| fs::write(lists.join("442_7.manifest"), b"damaged").unwrap(),
        &|lists| {
            let list = fixtures::manifest(442, 7, true, &[("c2VjcmV0", b"x")]);
            fs::write(lists.join("442_7.manifest"), list).unwrap();
        },
        &|lists| {
            let list = fixtures::manifest(442, 7, false, &[("../../save", b"x")]);
            fs::write(lists.join("442_7.manifest"), list).unwrap();
        },
    ];
    for spoil in bad {
        let (dir, apps) = library();
        fs::write(apps.join("save"), b"x").unwrap();
        spoil(&dir.path().join("lib/depotcache"));
        let refused = remove_client_copy("440", &apps.join("common/Game")).unwrap_err();
        assert_eq!(code(refused), "uninstall-by-client");
        assert!(apps.join("common/Game/bin/game").is_file() && apps.join("save").is_file());
        assert!(apps.join("appmanifest_440.acf").is_file());
    }
}

/// The lists sit in the Steam folder, not in a library on another disk.
#[test]
fn a_second_library_uses_the_lists_of_the_steam_folder() {
    let (dir, apps) = library();
    let steam = dir.path().join("steam");
    fs::create_dir(&steam).unwrap();
    fs::rename(dir.path().join("lib/depotcache"), steam.join("depotcache")).unwrap();
    let game = apps.join("common/Game");
    let go = StopSwitch::default();
    assert!(attempt("440", &game, &[steam], &go, &|| false).unwrap());
    assert!(!game.exists());
}

#[test]
fn a_link_in_the_folder_is_not_followed() {
    let (dir, apps) = library();
    let (game, outside) = (apps.join("common/Game"), dir.path().join("outside"));
    fs::rename(game.join("bin"), &outside).unwrap();
    symlink(&outside, game.join("bin")).unwrap();
    fs::write(game.join("a.ini"), b"def").unwrap();
    remove_client_copy("440", &game).unwrap();
    assert_eq!(fs::read(outside.join("game")).unwrap(), b"x");
    assert!(fs::symlink_metadata(game.join("bin")).unwrap().is_symlink());
}

struct WhenGone(PathBuf);
impl StopSignal for WhenGone {
    fn stopped(&self) -> bool {
        !self.0.exists()
    }
}

#[test]
fn a_stopped_uninstall_goes_on_from_what_is_left() {
    let (_dir, apps) = library();
    let game = apps.join("common/Game");
    fs::write(game.join("a.ini"), b"def").unwrap();
    fs::write(game.join("one.sav"), b"progress").unwrap();
    let stop = WhenGone(game.join("bin/game"));
    assert!(!attempt("440", &game, &[], &stop, &|| false).unwrap());
    assert!(game.join("a.ini").exists());
    assert!(
        apps.join("appmanifest_440.acf").is_file(),
        "Steam still knows it"
    );
    remove_client_copy("440", &game).unwrap();
    assert!(!game.join("a.ini").exists() && !game.join("bin").exists());
    assert_eq!(fs::read(game.join("one.sav")).unwrap(), b"progress");
    assert!(!apps.join("appmanifest_440.acf").exists());
}
