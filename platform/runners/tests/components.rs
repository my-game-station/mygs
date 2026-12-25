use mygs_runners::*;
use std::{fs, io::Write, os::unix::fs::PermissionsExt, path::Path};

fn component_archive(path: &Path, include_32: bool) {
    let file = fs::File::create(path).unwrap();
    let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut archive = tar::Builder::new(encoder);
    for arch in if include_32 {
        vec!["x32", "x64"]
    } else {
        vec!["x64"]
    } {
        for dll in ["d3d9", "d3d10core", "d3d11", "dxgi"] {
            let bytes = format!("{arch}-{dll}").into_bytes();
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            archive
                .append_data(&mut header, format!("dxvk-1/{arch}/{dll}.dll"), &bytes[..])
                .unwrap();
        }
    }
    archive
        .into_inner()
        .unwrap()
        .finish()
        .unwrap()
        .flush()
        .unwrap();
}

/// A setup with a component an older version applied, or was applying, keeps the package.
#[test]
fn a_component_an_older_version_applied_is_kept_until_no_setup_uses_it() {
    let temp = tempfile::tempdir().unwrap();
    let manager = RuntimeManager::new(temp.path().join("runtimes"));
    let archive = temp.path().join("dxvk.tar.gz");
    component_archive(&archive, true);
    use sha2::{Digest, Sha256};
    let digest = format!("sha256:{:x}", Sha256::digest(fs::read(&archive).unwrap()));
    let release = Release {
        kind: "dxvk".into(),
        version: "1".into(),
        name: "dxvk.tar.gz".into(),
        url: "https://github.com/doitsujin/dxvk/releases/download/v1/dxvk.tar.gz".into(),
        size: fs::metadata(&archive).unwrap().len(),
        digest: Some(digest),
        checksum_url: None,
        published: None,
    };
    let package = manager
        .install_component_archive(&release, &archive)
        .unwrap();
    let config = temp.path().join("config");
    let store = EnvironmentStore::new(config.clone(), temp.path().join("data"));
    let record = |dxvk: serde_json::Value, lease: serde_json::Value| {
        fs::write(
            config.join("environments/game.json"),
            serde_json::json!({
                "profile": {
                    "id": "game", "prefix": temp.path().join("data/environments/game"),
                    "architecture": "win64",
                    "components": {"dxvk": dxvk, "vkd3d": "runnerDefault"}, "state": "ready"
                },
                "adoption": null, "lease": lease, "migration": null
            })
            .to_string(),
        )
        .unwrap();
    };
    fs::create_dir_all(config.join("environments")).unwrap();
    record(
        serde_json::json!({"installed": package.id}),
        serde_json::Value::Null,
    );
    let remove = || manager.remove_component(&package.id, &store, &config);
    assert!(remove().unwrap_err().to_string().contains("still uses"));
    record(
        "runnerDefault".into(),
        serde_json::json!({
            "operationId": "components-1", "operation": "components",
            "owner": {"pid": 1, "birthTicks": 1}
        }),
    );
    assert!(remove().unwrap_err().to_string().contains("is active"));
    record("runnerDefault".into(), serde_json::Value::Null);
    remove().unwrap();
}

#[test]
fn older_tools_list_wine_and_graphics_packages_with_the_games_that_use_them() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let manager = RuntimeManager::with_config_root(temp.path().join("runtimes"), config.clone());
    let archive = temp.path().join("dxvk.tar.gz");
    component_archive(&archive, true);
    use sha2::{Digest, Sha256};
    let release = Release {
        kind: "dxvk".into(),
        version: "1".into(),
        name: "dxvk.tar.gz".into(),
        url: "https://github.com/doitsujin/dxvk/releases/download/v1/dxvk.tar.gz".into(),
        size: fs::metadata(&archive).unwrap().len(),
        digest: Some(format!(
            "sha256:{:x}",
            Sha256::digest(fs::read(&archive).unwrap())
        )),
        checksum_url: None,
        published: None,
    };
    let package = manager
        .install_component_archive(&release, &archive)
        .unwrap();
    let wine = manager.root().join("wine-GE-Proton8-26");
    fs::create_dir_all(&wine).unwrap();
    fs::write(wine.join("wine"), "fixture, never execute").unwrap();
    fs::write(
        wine.join("mygs-runtime.json"),
        serde_json::to_vec(&Installed {
            id: "wine-GE-Proton8-26".into(),
            kind: "wine".into(),
            version: "GE-Proton8-26".into(),
            executable: wine.join("wine"),
        })
        .unwrap(),
    )
    .unwrap();
    let game = "ab".repeat(32);
    update_game_settings(&config, &game, |settings| {
        settings.components = Some(ComponentSettings {
            dxvk: ComponentChoice::Installed(package.id.clone()),
            ..Default::default()
        });
        Ok(())
    })
    .unwrap();
    let tools = manager.older_tools(&config).unwrap();
    let wine_tool = tools.iter().find(|t| t.kind == "wine").unwrap();
    assert_eq!(wine_tool.version, "GE-Proton8-26");
    assert!(!wine_tool.component && wine_tool.game_ids.is_empty() && !wine_tool.default_uses);
    assert!(wine_tool.bytes >= 22);
    let dxvk = tools.iter().find(|t| t.kind == "dxvk").unwrap();
    assert!(dxvk.component);
    assert_eq!(dxvk.id, package.id);
    assert_eq!(dxvk.game_ids, [game]);
    assert!(dxvk.bytes > 0);
    assert_eq!(
        serde_json::to_value(dxvk).unwrap()["gameIds"][0]
            .as_str()
            .unwrap()
            .len(),
        64
    );
}

/// A wine runtime the listing can find, with `payload` bytes in one nested folder.
fn fixture_wine(manager: &RuntimeManager, version: &str, payload: usize) -> std::path::PathBuf {
    let id = format!("wine-{version}");
    let wine = manager.root().join(&id);
    fs::create_dir_all(wine.join("lib")).unwrap();
    fs::write(wine.join("wine"), "fixture, never execute").unwrap();
    fs::write(wine.join("lib/payload"), vec![0u8; payload]).unwrap();
    fs::write(
        wine.join("mygs-runtime.json"),
        serde_json::to_vec(&Installed {
            id,
            kind: "wine".into(),
            version: version.into(),
            executable: wine.join("wine"),
        })
        .unwrap(),
    )
    .unwrap();
    wine
}

#[test]
fn an_unreadable_older_tool_still_lists_the_others_and_unchanged_sizes_are_cached() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let manager = RuntimeManager::with_config_root(temp.path().join("runtimes"), config.clone());
    let readable = fixture_wine(&manager, "GE-Proton8-25", 4096);
    let unreadable = fixture_wine(&manager, "GE-Proton8-26", 4096);
    fs::set_permissions(unreadable.join("lib"), fs::Permissions::from_mode(0o000)).unwrap();
    let tools = manager.older_tools(&config);
    fs::set_permissions(unreadable.join("lib"), fs::Permissions::from_mode(0o755)).unwrap();
    let tools = tools.expect("one unreadable folder must not fail the list");
    let size = |tools: &[OlderTool], version: &str| {
        tools.iter().find(|t| t.version == version).unwrap().bytes
    };
    assert!(size(&tools, "GE-Proton8-25") >= 4096);
    assert_eq!(
        size(&tools, "GE-Proton8-26"),
        0,
        "unknown size, still removable"
    );
    // A nested change leaves the folder's own time alone: the cached size is reused.
    let first = size(&tools, "GE-Proton8-25");
    fs::write(readable.join("lib/payload"), vec![0u8; 8192]).unwrap();
    assert_eq!(
        size(&manager.older_tools(&config).unwrap(), "GE-Proton8-25"),
        first
    );
    // A change in the folder itself is measured again.
    fs::write(readable.join("extra"), vec![0u8; 4096]).unwrap();
    assert!(size(&manager.older_tools(&config).unwrap(), "GE-Proton8-25") > first);
}
