#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_store_steam::policy::Preference;

#[test]
fn native_and_flatpak_detection_uses_executables_and_registered_desktop_entries() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let user = root.path().join("user");
    let system = root.path().join("system");
    fs::write(bin.join("flatpak"), "fixture").unwrap();
    fs::set_permissions(bin.join("flatpak"), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        mygs_store_steam::policy::command_in(std::slice::from_ref(&bin), &user, &system).is_none()
    );
    let registration =
        user.join("flatpak/exports/share/applications/com.valvesoftware.Steam.desktop");
    fs::create_dir_all(registration.parent().unwrap()).unwrap();
    fs::write(&registration, "fixture").unwrap();
    let command =
        mygs_store_steam::policy::command_in(std::slice::from_ref(&bin), &user, &system).unwrap();
    assert_eq!(
        command.arguments,
        ["run", "com.valvesoftware.Steam", "-silent"]
    );
    fs::write(bin.join("steam"), "fixture").unwrap();
    fs::set_permissions(bin.join("steam"), fs::Permissions::from_mode(0o700)).unwrap();
    let command = mygs_store_steam::policy::command_in(&[bin], &user, &system).unwrap();
    assert_eq!(command.arguments, ["-silent"]);
}

#[test]
fn per_game_policy_can_be_inspected_and_removed() {
    use mygs_store_steam::policy::{game_preference, save_game_preference};
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    assert_eq!(game_preference(root.path(), "620").unwrap(), None);
    save_game_preference(root.path(), "620", Some(Preference::Standalone)).unwrap();
    assert_eq!(
        game_preference(root.path(), "620").unwrap(),
        Some(Preference::Standalone)
    );
    assert_eq!(
        std::fs::metadata(root.path().join("game-policies/620.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    save_game_preference(root.path(), "620", None).unwrap();
    assert_eq!(game_preference(root.path(), "620").unwrap(), None);
    assert!(save_game_preference(root.path(), "../escape", Some(Preference::Auto)).is_err());
}
