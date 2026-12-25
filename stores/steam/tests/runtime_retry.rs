#[path = "../../home_for_tests.rs"]
mod home_for_tests;

use mygs_runners::{CompatibilityConfig, GameSettings, installed_runner_id};
use mygs_store_steam::steam::{SteamLaunch, with_compatibility, with_compatibility_attempt};
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt};

#[test]
fn explicit_steam_retry_preserves_the_proton_contract_and_saved_selection() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("GE-Proton10-1/proton");
    let second = dir.path().join("GE-Proton10-2/proton");
    for tool in [&first, &second] {
        fs::create_dir_all(tool.parent().unwrap()).unwrap();
        fs::write(tool, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(tool, fs::Permissions::from_mode(0o700)).unwrap();
    }
    // A pin carries its tool's family; the default family is not GE-Proton.
    let config = CompatibilityConfig {
        family: "ge-proton".into(),
        version: first.to_str().unwrap().into(),
        custom_runner_paths: vec![first.clone(), second.clone()],
        ..Default::default()
    };
    config.save(dir.path()).unwrap();
    let game_id = "ab".repeat(32);
    mygs_runners::save_game_settings(
        dir.path(),
        &game_id,
        &GameSettings {
            runtime: Some(config.clone()),
            extra_args: vec!["extra argument".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let before = fs::read(dir.path().join("compatibility-games.json")).unwrap();
    let executable = dir.path().join("game.exe");
    fs::write(&executable, "fixture").unwrap();
    let prefix = dir.path().join("prefix");
    fs::create_dir(&prefix).unwrap();
    let recipe = SteamLaunch {
        executable: first.clone(),
        args: vec![
            "waitforexitandrun".into(),
            executable.to_str().unwrap().into(),
            "original argument".into(),
        ],
        cwd: dir.path().into(),
        env: BTreeMap::from([
            (
                "STEAM_COMPAT_DATA_PATH".into(),
                prefix.to_str().unwrap().into(),
            ),
            (
                "STEAM_COMPAT_CLIENT_INSTALL_PATH".into(),
                dir.path().to_str().unwrap().into(),
            ),
            ("SteamAppId".into(), "620".into()),
        ]),
        stream_env: Default::default(),
        visibility: Default::default(),
        setup: None,
        shared_apps: vec![],
        missing_shared: vec![],
    };
    let candidate = config
        .catalogue()
        .unwrap()
        .into_iter()
        .find(|runner| runner.path == second)
        .unwrap();
    let retry = with_compatibility_attempt(
        &recipe,
        dir.path(),
        &game_id,
        Some(&installed_runner_id(&candidate)),
    )
    .unwrap();
    assert_eq!(retry.executable, second);
    assert_eq!(
        retry.args,
        vec![
            "waitforexitandrun",
            executable.to_str().unwrap(),
            "original argument",
            "extra argument"
        ]
    );
    assert_eq!(retry.env["SteamAppId"], "620");
    assert_eq!(
        fs::read(dir.path().join("compatibility-games.json")).unwrap(),
        before
    );
    assert_eq!(
        with_compatibility(&recipe, dir.path(), &game_id)
            .unwrap()
            .executable,
        first
    );
    assert!(
        with_compatibility_attempt(
            &recipe,
            dir.path(),
            &game_id,
            Some(second.to_str().unwrap())
        )
        .is_err()
    );
}
