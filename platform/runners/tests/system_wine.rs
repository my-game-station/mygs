use mygs_runners::*;
use std::{fs, os::unix::fs::PermissionsExt};
#[test]
fn system_wine_reports_its_version_and_prefers_the_full_loader_over_wine64() {
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("usr/bin");
    fs::create_dir_all(&bin).unwrap();
    for name in ["wine", "wine64"] {
        let path = bin.join(name);
        fs::write(
            &path,
            "#!/bin/sh\n[ \"$1\" = --version ] && echo wine-9.7\n",
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let manager = RuntimeManager::new(temp.path().join("runtimes"));
    let config = CompatibilityConfig {
        default_runner: RunnerKind::Wine,
        family: "wine".into(),
        ..Default::default()
    };
    let tools = config
        .catalogue_at(temp.path(), &manager, bin.as_os_str())
        .unwrap();
    assert!(
        tools.iter().all(|runner| runner.version == "9.7"),
        "A path segment is not a software version: {tools:?}"
    );
    assert_eq!(
        config.resolve(&tools).unwrap().unwrap().path,
        bin.join("wine")
    );
}
#[test]
fn an_unresponsive_version_probe_is_bounded_and_never_labels_a_path_segment_as_a_version() {
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("usr/bin");
    fs::create_dir_all(&bin).unwrap();
    let wine = bin.join("wine");
    fs::write(&wine, "#!/bin/sh\nsleep 10\n").unwrap();
    fs::set_permissions(&wine, fs::Permissions::from_mode(0o700)).unwrap();
    let manager = RuntimeManager::new(temp.path().join("runtimes"));
    let config = CompatibilityConfig {
        default_runner: RunnerKind::Wine,
        family: "wine".into(),
        ..Default::default()
    };
    let tools = config
        .catalogue_at(temp.path(), &manager, bin.as_os_str())
        .unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].version, "unknown");
    assert_eq!(tools[0].name, "Wine");
    assert!(!temp.path().join(".wine").exists());
}
