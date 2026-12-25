use mygs_runners::*;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};
fn package(root: &Path, id: &str) -> std::path::PathBuf {
    let directory = root.join(id);
    fs::create_dir_all(&directory).unwrap();
    let executable = directory.join("wine");
    fs::write(&executable, b"fixture, never execute").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        directory.join("mygs-runtime.json"),
        serde_json::to_vec(&Installed {
            id: id.into(),
            kind: "wine".into(),
            version: id.into(),
            executable: executable.clone(),
        })
        .unwrap(),
    )
    .unwrap();
    executable
}
#[test]
fn provider_owned_tool_references_protect_aliases_without_parsing_provider_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("config");
    CompatibilityConfig {
        default_runner: RunnerKind::Native,
        ..Default::default()
    }
    .save(&root)
    .unwrap();
    let manager = RuntimeManager::with_config_root(temp.path().join("runtimes"), root.clone());
    let executable = package(manager.root(), "wine-fixture");
    let alias = temp.path().join("selected-wine");
    symlink(executable, &alias).unwrap();
    let references = ProviderToolReferences {
        paths: vec![alias],
        ..Default::default()
    };
    manager
        .save_provider_references(&root, "fixture-provider", &references, || Ok(()))
        .unwrap();
    assert!(manager.remove("wine-fixture", &root).is_err());
    manager
        .save_provider_references(&root, "fixture-provider", &Default::default(), || Ok(()))
        .unwrap();
    fs::write(root.join("settings.json"), b"unrelated provider schema").unwrap();
    manager.remove("wine-fixture", &root).unwrap();
}
#[test]
fn a_failed_provider_save_retains_both_old_and_proposed_dependencies() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("config");
    CompatibilityConfig {
        default_runner: RunnerKind::Native,
        ..Default::default()
    }
    .save(&root)
    .unwrap();
    let manager = RuntimeManager::with_config_root(temp.path().join("runtimes"), root.clone());
    let old = package(manager.root(), "wine-old");
    let new = package(manager.root(), "wine-new");
    manager
        .save_provider_references(
            &root,
            "provider",
            &ProviderToolReferences {
                paths: vec![old],
                ..Default::default()
            },
            || Ok(()),
        )
        .unwrap();
    let proposed = ProviderToolReferences {
        paths: vec![new],
        ..Default::default()
    };
    assert!(
        manager
            .save_provider_references(&root, "provider", &proposed, || -> anyhow::Result<()> {
                anyhow::bail!("fixture publication failure")
            })
            .is_err()
    );
    assert!(manager.remove("wine-old", &root).is_err());
    assert!(manager.remove("wine-new", &root).is_err());
    manager
        .save_provider_references(&root, "provider", &proposed, || Ok(()))
        .unwrap();
    manager.remove("wine-old", &root).unwrap();
    assert!(manager.remove("wine-new", &root).is_err());
}

#[test]
fn a_provider_pinned_configuration_protects_its_runtime_without_duplicate_path_entries() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("config");
    CompatibilityConfig {
        default_runner: RunnerKind::Native,
        ..Default::default()
    }
    .save(&root)
    .unwrap();
    let manager = RuntimeManager::with_config_root(temp.path().join("runtimes"), root.clone());
    let executable = package(manager.root(), "wine-pinned");
    let references = ProviderToolReferences {
        paths: vec![],
        configurations: vec![CompatibilityConfig {
            default_runner: RunnerKind::Wine,
            family: "wine-ge".into(),
            version: executable.to_string_lossy().into(),
            ..Default::default()
        }],
    };
    manager
        .save_provider_references(&root, "provider", &references, || Ok(()))
        .unwrap();
    assert!(manager.remove("wine-pinned", &root).is_err());
    assert!(executable.exists());
}
