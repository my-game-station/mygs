//! The shared environments an extension declares in its manifest (`environments`, protocol 3):
//! created once by the host, named after the extension, and never removed with it.
use anyhow::Result;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The environment id of an extension's key: `ext-<extension id>-<key>`.
pub fn environment_id(ext: &str, key: &str) -> String {
    format!("ext-{ext}-{key}")
}

/// Each key to its environment's compatibility root, creating a missing environment once (64-bit)
/// and naming it `name` (the extension's manifest name). A key whose id another extension
/// already owns (ids join with `-`, so "a"+"b-c" and "a-b"+"c" meet) is left out and logged
/// once. File IO: call it off the async runtime.
pub fn ensure(
    environments: &mygs_runners::EnvironmentStore,
    ext: &str,
    name: &str,
    keys: &[String],
) -> Result<BTreeMap<String, PathBuf>> {
    static REFUSED: std::sync::Mutex<std::collections::BTreeSet<String>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    let mut roots = BTreeMap::new();
    for key in keys {
        let id = environment_id(ext, key);
        let record = environments.ensure_shared(&id, ext)?;
        if record.owner.as_deref() != Some(ext) {
            let line = format!(
                "myhost: extension {ext}: environment {key}: {id} belongs to {}",
                record.owner.unwrap_or_default()
            );
            if REFUSED
                .lock()
                .is_ok_and(|mut seen| seen.insert(line.clone()))
            {
                mygs_library::log::line("host", &line);
            }
            continue;
        }
        if record.profile.name.as_deref() != Some(name) {
            environments.set_name(&id, name)?;
        }
        roots.insert(key.clone(), record.profile.prefix);
    }
    Ok(roots)
}

/// A compat job's `Installer` lease on its environment, released when dropped, so every end
/// of the job (done, failed, cancelled, stopped) gives the environment back.
pub(crate) struct Hold {
    store: mygs_runners::EnvironmentStore,
    id: String,
    operation: String,
}

impl Drop for Hold {
    fn drop(&mut self) {
        if let Err(e) = self.store.release(&self.id, &self.operation) {
            mygs_library::log::line(
                "jobs",
                &format!(
                    "MyGS job {}: environment {}: {e:#}",
                    self.operation, self.id
                ),
            );
        }
    }
}

/// Take environment `id` for extension `ext`'s job `operation`, bound to the tool its programs
/// run with (the shared default in `root`). `None` while another operation, such as a game,
/// holds it: the job waits. An environment another extension owns is refused. File IO: call it
/// off the async runtime.
pub(crate) fn hold(
    store: &mygs_runners::EnvironmentStore,
    root: &Path,
    ext: &str,
    id: &str,
    operation: &str,
) -> Result<Option<Hold>> {
    use mygs_runners::{EnvironmentOperation, RunnerBinding};
    let record = store.record(id)?;
    anyhow::ensure!(
        record.owner.as_deref() == Some(ext),
        "environment {id} belongs to another extension"
    );
    release_orphaned(store, id, operation)?;
    if store.record(id)?.lease.is_some() {
        return Ok(None);
    }
    let runner = super::launch::job_runner(root)?;
    let taken = store.bind_for_launch(id, &runner).and_then(|_| {
        store.acquire_bound_operation(
            id,
            operation,
            EnvironmentOperation::Installer,
            &RunnerBinding::from_runner(&runner)?,
        )
    });
    match taken {
        Ok(_) => Ok(Some(Hold {
            store: store.clone(),
            id: id.into(),
            operation: operation.into(),
        })),
        // A game took it between the check and the lease.
        Err(_) if store.record(id)?.lease.is_some() => Ok(None),
        Err(e) => Err(e),
    }
}

/// Give back job `operation`'s `Installer` lease on environment `id`, left by a run the host
/// never finished (it stopped or crashed). Only call it for a job that is not running. File IO.
pub(crate) fn release_orphaned(
    store: &mygs_runners::EnvironmentStore,
    id: &str,
    operation: &str,
) -> Result<()> {
    let record = match store.record(id) {
        // The setup was removed since, and its lease with it.
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            return Ok(());
        }
        record => record?,
    };
    let orphaned = record.lease.is_some_and(|lease| {
        lease.operation == mygs_runners::EnvironmentOperation::Installer
            && lease.operation_id == operation
    });
    if orphaned {
        store.release(id, operation)?;
    }
    Ok(())
}

/// A compatibility root whose default tool is a fixture Proton run through a fixture
/// `umu-run`, and a fixture `Game.exe`: `(root, environments, exe, umu)`.
#[cfg(test)]
pub(crate) fn proton_fixture(
    temp: &std::path::Path,
) -> (PathBuf, mygs_runners::EnvironmentStore, PathBuf, PathBuf) {
    use mygs_runners::CompatibilityConfig;
    use std::{fs, os::unix::fs::PermissionsExt};
    let root = temp.join("config");
    let environments = mygs_runners::EnvironmentStore::new(root.clone(), temp.join("data"));
    let exe = temp.join("game/Game.exe");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(&exe, "fixture").unwrap();
    let proton = temp.join("Proton-10-fixture/proton");
    fs::create_dir_all(proton.parent().unwrap()).unwrap();
    fs::write(&proton, "fixture").unwrap();
    fs::write(
        proton.parent().unwrap().join("toolmanifest.vdf"),
        r#""manifest" { "compatmanager_layer_name" "proton" }"#,
    )
    .unwrap();
    fs::set_permissions(&proton, fs::Permissions::from_mode(0o700)).unwrap();
    let umu = temp.join("umu-run");
    fs::write(&umu, "fixture").unwrap();
    fs::set_permissions(&umu, fs::Permissions::from_mode(0o700)).unwrap();
    CompatibilityConfig {
        version: proton.to_string_lossy().into_owned(),
        umu_executable: Some(umu.clone()),
        ..Default::default()
    }
    .save(&root)
    .unwrap();
    (root, environments, exe, umu)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mygs_runners::EnvironmentStore;

    #[test]
    fn ensure_creates_once_and_finds_again() {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let keys = vec!["connect".to_owned()];
        let first = ensure(&store, "ubisoft", "Ubisoft Connect", &keys).unwrap();
        let again = ensure(&store, "ubisoft", "Ubisoft Connect", &keys).unwrap();
        assert_eq!(first, again);
        assert!(first["connect"].is_dir());
        let records = store.list().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].profile.id, "ext-ubisoft-connect");
        assert_eq!(records[0].profile.name.as_deref(), Some("Ubisoft Connect"));
    }

    #[test]
    fn a_colliding_id_stays_with_its_first_owner() {
        let temp = tempfile::tempdir().unwrap();
        let (root, store, _, _) = proton_fixture(temp.path());
        let first = ensure(&store, "ubi", "Ubi", &["soft-connect".to_owned()]).unwrap();
        let second = ensure(&store, "ubi-soft", "Ubi Soft", &["connect".to_owned()]).unwrap();
        assert!(first.contains_key("soft-connect"));
        assert!(second.is_empty());
        // Stable across scans, whichever extension scans first.
        assert!(
            ensure(&store, "ubi-soft", "Ubi Soft", &["connect".to_owned()])
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            ensure(&store, "ubi", "Ubi", &["soft-connect".to_owned()]).unwrap(),
            first
        );
        let record = store.record("ext-ubi-soft-connect").unwrap();
        assert_eq!(record.profile.name.as_deref(), Some("Ubi"));
        assert_eq!(record.owner.as_deref(), Some("ubi"));
        // The other extension's jobs cannot write to it.
        assert!(hold(&store, &root, "ubi-soft", "ext-ubi-soft-connect", "job").is_err());
        assert!(
            hold(&store, &root, "ubi", "ext-ubi-soft-connect", "job")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_removed_setup_has_nothing_to_give_back() {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        ensure(&store, "ubisoft", "Ubisoft", &["connect".to_owned()]).unwrap();
        assert!(store.delete_unused("ext-ubisoft-connect").unwrap());
        release_orphaned(&store, "ext-ubisoft-connect", "job").unwrap();
        // Any other fault still shows.
        ensure(&store, "ubisoft", "Ubisoft", &["other".to_owned()]).unwrap();
        let record = temp
            .path()
            .join("config/environments/ext-ubisoft-other.json");
        assert!(record.is_file());
        std::fs::write(record, "damaged").unwrap();
        assert!(release_orphaned(&store, "ext-ubisoft-other", "job").is_err());
    }

    #[test]
    fn environment_ids_are_scoped() {
        let id = environment_id("ubisoft", "connect");
        assert_eq!(id, "ext-ubisoft-connect");
        // The longest extension id (32) and key (32) still make a valid environment id.
        let long = environment_id(&"e".repeat(32), &"k".repeat(32));
        for id in [id, long] {
            assert!(id.len() < 100, "{id}");
            assert!(
                id.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            );
        }
    }
}
