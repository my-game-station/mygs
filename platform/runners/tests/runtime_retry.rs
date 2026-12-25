use mygs_runners::{CompatibilityConfig, RunnerKind, installed_runner_id, with_attempt_runner};
use std::{fs, os::unix::fs::PermissionsExt};

#[test]
fn one_attempt_uses_installed_identity_without_mutating_pinned_settings() {
    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("GE-Proton10-1/proton");
    let second = temp.path().join("GE-Proton10-2/proton");
    for file in [&first, &second] {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let config = CompatibilityConfig {
        default_runner: RunnerKind::Proton,
        family: "ge-proton".into(),
        version: first.to_str().unwrap().into(),
        custom_runner_paths: vec![first.clone(), second.clone()],
        ..Default::default()
    };
    config.save(temp.path()).unwrap();
    let game_id = "ab".repeat(32);
    mygs_runners::save_game_settings(
        temp.path(),
        &game_id,
        &mygs_runners::GameSettings {
            runtime: Some(config.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let global_before = fs::read(temp.path().join("compatibility.json")).unwrap();
    let game_before = fs::read(temp.path().join("compatibility-games.json")).unwrap();
    let catalogue = config.catalogue().unwrap();
    let candidate = catalogue
        .iter()
        .find(|runner| runner.path == second)
        .unwrap();
    let temporary =
        with_attempt_runner(config.clone(), Some(&installed_runner_id(candidate))).unwrap();
    assert_eq!(temporary.resolve(&catalogue).unwrap().unwrap().path, second);
    assert_eq!(config.resolve(&catalogue).unwrap().unwrap().path, first);
    assert_eq!(
        fs::read(temp.path().join("compatibility.json")).unwrap(),
        global_before
    );
    assert_eq!(
        fs::read(temp.path().join("compatibility-games.json")).unwrap(),
        game_before
    );
    assert!(with_attempt_runner(config.clone(), Some(second.to_str().unwrap())).is_err());
    assert!(with_attempt_runner(config.clone(), Some("installed-missing")).is_err());
    fs::remove_file(second).unwrap();
    assert!(with_attempt_runner(config, Some(&installed_runner_id(candidate))).is_err());
}
