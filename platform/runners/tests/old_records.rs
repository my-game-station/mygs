//! Records only older versions wrote, in their exact JSON: nothing makes them any more, and they
//! must load and behave the same.
use mygs_runners::*;
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::PathBuf,
};

struct Old {
    temp: tempfile::TempDir,
    store: EnvironmentStore,
    proton: PathBuf,
    prefix: PathBuf,
}
const SAVE: &str = "pfx/drive_c/users/steamuser/Documents/save.dat";

impl Old {
    /// The prefix `copy` as an import published it: the nested layout of a Steam prefix.
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        fs::create_dir_all(temp.path().join("config/environments")).unwrap();
        let prefix = temp.path().join("data/environments/copy");
        fs::create_dir_all(prefix.join(SAVE).parent().unwrap()).unwrap();
        fs::write(prefix.join(SAVE), "current progress").unwrap();
        fs::write(prefix.join("pfx/system.reg"), "#arch=win64").unwrap();
        let proton = temp.path().join("Proton - Experimental/proton");
        fs::create_dir_all(proton.parent().unwrap()).unwrap();
        fs::write(&proton, "#!/bin/sh").unwrap();
        fs::set_permissions(&proton, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            temp,
            store,
            proton,
            prefix,
        }
    }
    fn runner(&self) -> Runner {
        Runner {
            name: "Proton - Experimental".into(),
            path: self.proton.clone(),
            kind: RunnerKind::Proton,
            family: "proton".into(),
            version: "Proton - Experimental".into(),
            managed: false,
            id: None,
        }
    }
    fn imported(&self) -> String {
        let (prefix, proton) = (self.prefix.display(), self.proton.display());
        let hash = format!("{:x}", Sha256::digest("#!/bin/sh"));
        let binding = format!(
            r#"{{
      "id": "{proton}",
      "kind": "proton",
      "family": "proton",
      "path": "{proton}",
      "version": "Proton - Experimental"
    }}"#
        );
        format!(
            r#"{{
  "profile": {{
    "id": "copy",
    "prefix": "{prefix}",
    "architecture": "win64",
    "components": {{ "dxvk": "runnerDefault", "vkd3d": "runnerDefault" }},
    "state": "ready"
  }},
  "adoption": {{
    "source": "steam",
    "sourceId": "123",
    "independentCopy": true,
    "runnerProvenance": {{ "binding": {binding}, "executableSha256": "{hash}" }}
  }},
  "lease": null,
  "migration": null,
  "runnerBinding": {binding},
  "runnerLayout": "nested",
  "preparedMigration": null
}}"#
        )
    }
    fn write(&self, file: &str, text: &str) -> PathBuf {
        let path = self.temp.path().join("config/environments").join(file);
        fs::write(&path, text).unwrap();
        path
    }
    fn save(&self) -> String {
        fs::read_to_string(self.prefix.join(SAVE)).unwrap()
    }
}

#[test]
fn an_imported_environment_plays_with_its_reviewed_runner_and_is_prepared_when_that_changes() {
    let old = Old::new();
    old.write("copy.json", &old.imported());
    let runner = old.runner();
    old.store.check_runner("copy", &runner).unwrap();
    old.store.bind_for_launch("copy", &runner).unwrap();
    assert_eq!(
        old.store.own_prefix("copy").unwrap(),
        Some(old.prefix.clone())
    );
    // A tool found first through another path is still the same one.
    let alias = old.temp.path().join("alias");
    std::os::unix::fs::symlink(old.proton.parent().unwrap(), &alias).unwrap();
    let mut other = runner.clone();
    other.path = alias.join("proton");
    old.store.check_runner("copy", &other).unwrap();

    // The same path with other bytes was not reviewed: Play takes a copy and reviews it.
    fs::write(&old.proton, "updated runtime script").unwrap();
    assert!(old.store.check_runner("copy", &runner).is_err());
    let config = CompatibilityConfig {
        custom_runner_paths: vec![old.proton.clone()],
        ..Default::default()
    };
    old.store
        .prepare_for_launch("copy", &runner, &config, &|| false)
        .unwrap();
    old.store.check_runner("copy", &runner).unwrap();
    let record = old.store.record("copy").unwrap();
    assert!(record.adoption.unwrap().independent_copy);
    // Undone, the old review is back, so the changed runner is refused again.
    old.store
        .recover_runner("copy", &record.prepared_migration.unwrap())
        .unwrap();
    assert!(old.store.check_runner("copy", &runner).is_err());
    assert_eq!(old.save(), "current progress");
}

#[test]
fn an_import_that_stopped_before_its_record_was_published_still_loads() {
    let old = Old::new();
    let meta = fs::metadata(&old.prefix).unwrap();
    let pending = old.write(
        ".import-copy.pending",
        &format!(
            r#"{{"version":1,"device":{},"inode":{},"record":{}}}"#,
            meta.dev(),
            meta.ino(),
            old.imported()
        ),
    );
    // Until the copy has its final name the record describes nothing visible.
    let unpublished = old.prefix.with_extension("staging");
    fs::rename(&old.prefix, &unpublished).unwrap();
    assert!(old.store.record("copy").is_err());
    assert!(old.store.list().unwrap().is_empty());
    fs::rename(&unpublished, &old.prefix).unwrap();
    let record = old.store.record("copy").unwrap();
    assert!(record.adoption.unwrap().independent_copy);
    assert_eq!(old.store.list().unwrap()[0].profile.prefix, old.prefix);
    // The first change publishes the record and ends the pending one.
    old.store.bind_for_launch("copy", &old.runner()).unwrap();
    old.store
        .acquire("copy", "play", EnvironmentOperation::Game)
        .unwrap();
    assert!(!pending.exists());
    assert!(old.store.record("copy").unwrap().lease.is_some());
    assert_eq!(old.save(), "current progress");
}

#[test]
fn removing_an_import_that_stopped_before_its_record_was_published_leaves_no_record() {
    let old = Old::new();
    let meta = fs::metadata(&old.prefix).unwrap();
    let pending = old.write(
        ".import-copy.pending",
        &format!(
            r#"{{"version":1,"device":{},"inode":{},"record":{}}}"#,
            meta.dev(),
            meta.ino(),
            old.imported()
        ),
    );
    old.store.remove_record("copy").unwrap();
    assert!(!pending.exists());
    assert!(old.store.record("copy").is_err());
    assert_eq!(old.save(), "current progress");
}

#[test]
fn an_uninstall_finds_and_keeps_the_saves_of_an_imported_environment() {
    let old = Old::new();
    old.write("copy.json", &old.imported());
    assert!(old.store.has_saves("copy").unwrap());
    let kept = old.store.keep_saves("copy", &"a".repeat(64)).unwrap();
    old.store.remove_environment("copy").unwrap();
    assert!(!old.prefix.exists());
    assert_eq!(
        fs::read_to_string(kept.join("Documents/save.dat")).unwrap(),
        "current progress"
    );
}

#[test]
fn an_adopted_prefix_without_the_newer_fields_stays_the_other_apps() {
    let old = Old::new();
    old.write(
        "copy.json",
        &format!(
            r#"{{"profile":{{"id":"copy","prefix":"{}","architecture":"win64","state":"ready"}},
"adoption":{{"source":"epicgames","sourceId":"game-id"}},"lease":null,"migration":null}}"#,
            old.prefix.display()
        ),
    );
    let adoption = old.store.record("copy").unwrap().adoption.unwrap();
    assert!(!adoption.independent_copy && adoption.runner_provenance.is_none());
    assert_eq!(old.store.own_prefix("copy").unwrap(), None);
    assert!(old.store.reset("copy").is_err());
    assert_eq!(old.save(), "current progress");
}

#[test]
fn a_tool_change_with_reviewed_wine_dlls_is_still_recovered() {
    let old = Old::new();
    let mut record: serde_json::Value = serde_json::from_str(&old.imported()).unwrap();
    let target = record["runnerBinding"].take();
    record["preparedMigration"] = "prepare-1".into();
    record["profile"]["state"] = "recoveryRequired".into();
    record["lease"] =
        serde_json::json!({"operationId": "prepare-1", "operation": "migration", "owner": null});
    record["migration"] =
        serde_json::json!({"id": "prepare-1", "fromRunner": "previous", "toRunner": "selected"});
    old.write("copy.json", &record.to_string());
    let folder = old
        .temp
        .path()
        .join("data/environment-snapshots/copy/prepare-1");
    fs::create_dir_all(folder.join("prefix")).unwrap();
    let file = folder.join("preparation.json");
    fs::write(
        &file,
        serde_json::json!({
            "operationId": "prepare-1", "environmentId": "copy", "previousRunner": null,
            "previousLayout": null, "targetRunner": target, "layout": "nested",
            "phase": "recoveryRequired", "snapshot": folder.join("prefix"),
            "snapshotReady": false, "files": 0, "bytes": 0, "createdPfxAlias": false,
            "previousWineDlls": {"drive_c/windows/system32/d3d11.dll": "aa"}
        })
        .to_string(),
    )
    .unwrap();
    old.store.recover_runner("copy", "prepare-1").unwrap();
    let recovered = old.store.record("copy").unwrap();
    assert_eq!(recovered.profile.state, EnvironmentState::Ready);
    assert!(recovered.lease.is_none() && recovered.migration.is_none());
    assert!(fs::read_to_string(file).unwrap().contains("d3d11.dll"));
    old.store.discard_snapshot("copy", "prepare-1").unwrap();
    assert!(!folder.exists());
    assert_eq!(old.save(), "current progress");
}

#[test]
fn a_preparation_stopped_before_its_record_never_blocks_the_next_play() {
    let old = Old::new();
    old.write("copy.json", &old.imported());
    let runner = old.runner();
    // Other bytes at the same path: Play reviews the tool again, and Stop comes meanwhile.
    fs::write(&old.proton, "updated runtime script").unwrap();
    let config = CompatibilityConfig {
        custom_runner_paths: vec![old.proton.clone()],
        ..Default::default()
    };
    let play = |stop: bool| {
        old.store
            .prepare_for_launch("copy", &runner, &config, &|| stop)
    };
    assert!(play(true).is_err());
    let copies = old.temp.path().join("data/environment-snapshots/copy");
    let launches = || -> Vec<PathBuf> {
        fs::read_dir(&copies)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                let name = path.file_name().unwrap().to_string_lossy();
                name.starts_with("launch-")
            })
            .collect()
    };
    let left = launches();
    assert!(left.len() == 1 && !left[0].join("preparation.json").exists());
    play(false).unwrap();
    let kept = launches();
    assert!(kept.len() == 1 && kept[0].join("prefix").exists());
    assert_eq!(old.save(), "current progress");
}
