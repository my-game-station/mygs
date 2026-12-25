//! Retain a bounded history of successful status journals, never recovery data.
use anyhow::{Result, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, Metadata, OpenOptions},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const KEEP: usize = 64;
const SCAN_LIMIT: usize = 4096;
const READ_LIMIT: u64 = 65536;

struct Candidate {
    path: PathBuf,
    metadata: Metadata,
    hash: [u8; 32],
}

fn known_fields(value: &Value, fields: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|object| object.keys().all(|key| fields.contains(&key.as_str())))
}

fn generated_id(id: &str) -> bool {
    id.strip_prefix("native-save-").is_some_and(|id| {
        uuid::Uuid::parse_str(id)
            .is_ok_and(|uuid| uuid.get_version_num() == 4 && uuid.to_string() == id)
    })
}
fn completed(value: &Value, id: &str) -> bool {
    value["operationId"] == id
        && value["state"] == "completed"
        && value.get("error") == Some(&Value::Null)
        && known_fields(
            value,
            &[
                "operationId",
                "state",
                "summary",
                "error",
                "reviewId",
                "mappingApplied",
            ],
        )
        && value["reviewId"] == id
        && value["mappingApplied"] == true
        && known_fields(
            &value["summary"],
            &[
                "appId",
                "steamId",
                "previous",
                "target",
                "directories",
                "bytes",
                "copyBytes",
                "scope",
            ],
        )
}

fn unchanged(left: &Metadata, right: &Metadata) -> bool {
    left.dev() == right.dev()
        && left.ino() == right.ino()
        && left.uid() == right.uid()
        && left.mode() == right.mode()
        && left.nlink() == right.nlink()
        && left.len() == right.len()
        && left.mtime() == right.mtime()
        && left.mtime_nsec() == right.mtime_nsec()
        && left.ctime() == right.ctime()
        && left.ctime_nsec() == right.ctime_nsec()
}

fn candidate(path: &Path) -> Option<Candidate> {
    let id = path.file_name()?.to_str()?.strip_suffix(".json")?;
    if !generated_id(id) {
        return None;
    }
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
        || metadata.nlink() != 1
        || metadata.len() > READ_LIMIT
    {
        return None;
    }
    let mut bytes = vec![];
    Read::by_ref(&mut file)
        .take(READ_LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > READ_LIMIT || !unchanged(&metadata, &file.metadata().ok()?) {
        return None;
    }
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    completed(&value, id).then(|| Candidate {
        path: path.into(),
        metadata,
        hash: Sha256::digest(bytes).into(),
    })
}

fn remove_unchanged(previous: &Candidate) -> Result<bool> {
    let Some(current) = candidate(&previous.path) else {
        return Ok(false);
    };
    if previous.hash != current.hash
        || !unchanged(&previous.metadata, &current.metadata)
        || !unchanged(&current.metadata, &fs::symlink_metadata(&current.path)?)
    {
        return Ok(false);
    }
    fs::remove_file(&current.path)?;
    Ok(true)
}

pub(crate) fn prune(root: &Path) -> Result<usize> {
    let metadata = match fs::symlink_metadata(root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        result => result?,
    };
    ensure!(
        metadata.is_dir()
            && !metadata.file_type().is_symlink()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & 0o077 == 0,
        "Invalid completed journal directory"
    );
    let mut completed = vec![];
    for (index, entry) in fs::read_dir(root)?.enumerate() {
        ensure!(index < SCAN_LIMIT, "Completed journal scan limit reached");
        if let Some(record) = candidate(&entry?.path()) {
            completed.push(record);
        }
    }
    completed.sort_unstable_by(|left, right| {
        (
            right.metadata.mtime(),
            right.metadata.mtime_nsec(),
            &right.path,
        )
            .cmp(&(
                left.metadata.mtime(),
                left.metadata.mtime_nsec(),
                &left.path,
            ))
    });
    let mut removed = 0;
    for record in completed.iter().skip(KEEP) {
        let current = fs::symlink_metadata(root)?;
        ensure!(
            current.is_dir() && current.dev() == metadata.dev() && current.ino() == metadata.ino(),
            "Completed journal directory changed"
        );
        removed += usize::from(remove_unchanged(record)?);
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        root
    }
    fn native_id(index: u64) -> String {
        format!("native-save-00000000-0000-4000-8000-{index:012x}")
    }
    fn native(index: u64) -> Value {
        let id = native_id(index);
        json!({"operationId":id,"state":"completed","summary":{},"error":null,"reviewId":id,"mappingApplied":true})
    }
    fn write(root: &Path, value: &Value) -> std::path::PathBuf {
        let path = root.join(format!("{}.json", value["operationId"].as_str().unwrap()));
        fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        path
    }
    fn timestamp(path: &Path, seconds: i64) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds as u64),
            ))
            .unwrap();
    }
    #[test]
    fn oldest_completed_records_are_removed_but_latest_64_remain() {
        let root = fixture();
        for index in 1..=67 {
            timestamp(&write(root.path(), &native(index)), index as i64);
        }
        assert_eq!(prune(root.path()).unwrap(), 3);
        for index in 1..=67 {
            assert_eq!(
                root.path()
                    .join(format!("{}.json", native_id(index)))
                    .exists(),
                index > 3
            );
        }
    }
    #[test]
    fn recovery_unknown_and_unexpected_files_are_preserved() {
        let root = fixture();
        for index in 1..=65 {
            write(root.path(), &native(index));
        }
        let mut retained = vec![];
        for (index, state) in [
            (100, "reviewing"),
            (101, "copying"),
            (102, "failed"),
            (103, "cancelled"),
            (104, "interrupted"),
            (105, "recovery-needed"),
            (106, "unknown"),
        ] {
            let mut value = native(index);
            value["state"] = json!(state);
            retained.push(write(root.path(), &value));
        }
        let mut value = native(107);
        value["recoveryNeeded"] = json!(true);
        retained.push(write(root.path(), &value));
        let mut value = native(108);
        value["error"] = json!("A later step needs recovery");
        retained.push(write(root.path(), &value));
        let mismatch = root.path().join(format!("{}.json", native_id(109)));
        fs::write(&mismatch, serde_json::to_vec(&native(110)).unwrap()).unwrap();
        fs::set_permissions(&mismatch, fs::Permissions::from_mode(0o600)).unwrap();
        retained.push(mismatch);
        let public = write(root.path(), &native(111));
        fs::set_permissions(&public, fs::Permissions::from_mode(0o644)).unwrap();
        retained.push(public);
        let linked = root.path().join(format!("{}.json", native_id(112)));
        let outside = tempfile::NamedTempFile::new().unwrap();
        fs::write(outside.path(), serde_json::to_vec(&native(112)).unwrap()).unwrap();
        symlink(outside.path(), &linked).unwrap();
        retained.push(linked);
        let nested = root.path().join("saves");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("progress.sav"), b"newer progress").unwrap();
        retained.push(nested.join("progress.sav"));
        let invalid = root.path().join("notes.json");
        fs::write(&invalid, b"{}").unwrap();
        retained.push(invalid);
        assert_eq!(prune(root.path()).unwrap(), 1);
        for path in retained {
            assert!(
                path.symlink_metadata().is_ok(),
                "{} was removed",
                path.display()
            );
        }
        assert_eq!(
            fs::read(outside.path()).unwrap(),
            serde_json::to_vec(&native(112)).unwrap()
        );
    }
    #[test]
    fn excessive_scan_preserves_every_journal() {
        let root = fixture();
        for index in 1..=65 {
            write(root.path(), &native(index));
        }
        for index in 0..4096 {
            fs::write(root.path().join(format!("unknown-{index}")), b"retained").unwrap();
        }
        assert!(prune(root.path()).is_err());
        for index in 1..=65 {
            assert!(
                root.path()
                    .join(format!("{}.json", native_id(index)))
                    .exists()
            );
        }
    }
    #[test]
    fn changed_record_is_retained_after_selection() {
        let root = fixture();
        let path = write(root.path(), &native(1));
        let selected = candidate(&path).unwrap();
        let mut changed = native(1);
        changed["summary"]["scope"] = json!("modified status retained");
        write(root.path(), &changed);
        assert!(!remove_unchanged(&selected).unwrap());
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap(),
            changed
        );
    }
    #[test]
    fn oversized_unknown_and_linked_roots_are_retained() {
        let root = fixture();
        let mut oversized = native(1);
        oversized["summary"]["scope"] = json!("x".repeat(READ_LIMIT as usize));
        let path = write(root.path(), &oversized);
        assert!(candidate(&path).is_none());
        let mut unknown = native(2);
        unknown["summary"]["recoveryRequired"] = json!(true);
        let unknown = write(root.path(), &unknown);
        assert!(candidate(&unknown).is_none());
        let parent = fixture();
        let linked = parent.path().join("history");
        symlink(root.path(), &linked).unwrap();
        assert!(prune(&linked).is_err());
        assert!(path.exists() && unknown.exists());
    }
}
