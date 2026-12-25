use mygs_host::host_library::LibraryInputs;
use mygs_store_steam::steam;

#[test]
fn default_managed_library_matches_production_environment() {
    // Isolate environment overrides from the parallel test runner.
    if std::env::var_os("MYGS_TEST_LIBRARY_INPUTS_CHILD").is_some() {
        assert_eq!(
            LibraryInputs::from_home().managed_steam_library(),
            steam::default_managed_library().unwrap()
        );
        return;
    }
    let root = tempfile::tempdir().unwrap();
    for data in [
        None,
        Some(root.path().join("data")),
        Some("relative".into()),
    ] {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "default_managed_library_matches_production_environment",
            ])
            .env("MYGS_TEST_LIBRARY_INPUTS_CHILD", "1")
            .env("HOME", root.path());
        match data {
            Some(data) => child.env("XDG_DATA_HOME", data),
            None => child.env_remove("XDG_DATA_HOME"),
        };
        let output = child.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

#[test]
fn managed_library_uses_fixture_inputs() {
    let root = tempfile::tempdir().unwrap();
    let inputs = LibraryInputs {
        launcher_ini: root.path().join("Kyty.ini"),
        local_games: root.path().join("local-games.json"),
        extensions: root.path().join("extensions"),
        data_home: root.path().join("data"),
    };
    assert_eq!(
        inputs.managed_steam_library(),
        steam::managed_library(&inputs.data_home)
    );
}
