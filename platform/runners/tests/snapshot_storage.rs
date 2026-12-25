use anyhow::Result;
use mygs_runners::*;
use std::{fs, os::unix::fs::PermissionsExt};
#[test]
fn only_an_unused_copy_is_discarded_and_the_live_prefix_stays() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
    let profile = store.create("game", WindowsArch::Win64)?;
    fs::write(profile.prefix.join("save.dat"), b"original progress")?;
    let wine = temp.path().join("wine");
    fs::write(&wine, b"fixture never execute")?;
    fs::set_permissions(&wine, fs::Permissions::from_mode(0o700))?;
    let config = CompatibilityConfig {
        default_runner: RunnerKind::Wine,
        family: "wine".into(),
        version: wine.to_string_lossy().into_owned(),
        custom_runner_paths: vec![wine.clone()],
        ..Default::default()
    };
    store.prepare_runner(
        "game",
        wine.to_str().unwrap(),
        "reviewed-copy",
        &config,
        &|| false,
    )?;
    let record = store.record("game")?;
    let snapshot = temp
        .path()
        .join("data/environment-snapshots/game/reviewed-copy");
    assert!(snapshot.join("prefix/save.dat").exists());
    fs::write(profile.prefix.join("save.dat"), b"newer progress")?;
    store.acquire("game", "playing", EnvironmentOperation::Game)?;
    assert!(store.discard_snapshot("game", "reviewed-copy").is_err());
    assert!(snapshot.exists());
    store.release("game", "playing")?;
    store.discard_snapshot("game", "reviewed-copy")?;
    assert!(!snapshot.exists());
    assert_eq!(
        fs::read(profile.prefix.join("save.dat"))?,
        b"newer progress"
    );
    let current = store.record("game")?;
    assert_eq!(current.runner_binding, record.runner_binding);
    assert!(current.prepared_migration.is_none());
    Ok(())
}

#[test]
fn an_interrupted_snapshot_removal_can_be_finished() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
    let profile = store.create("game", WindowsArch::Win64)?;
    fs::write(profile.prefix.join("save"), b"current progress")?;
    let retired = temp
        .path()
        .join("data/environment-snapshots/game/.removing-fixture");
    fs::create_dir_all(retired.join("read-only"))?;
    fs::write(retired.join("read-only/copy"), b"old copy")?;
    fs::set_permissions(retired.join("read-only"), fs::Permissions::from_mode(0o555))?;
    store.discard_snapshot("game", ".removing-fixture")?;
    assert!(!retired.exists());
    assert_eq!(fs::read(profile.prefix.join("save"))?, b"current progress");
    Ok(())
}
