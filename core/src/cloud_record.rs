//! What a store's Cloud last confirmed for one game and account.
//! The record is written only after a confirmed transfer or a confirmed equality; the
//! decision before play is one pure function so every store uses the same rules.
//! Records hold no credential and no save bytes.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const VERSION: u32 = 1;
/// `device` of a record whose remote version MyGS uploaded from this host.
pub const THIS_HOST: &str = "this-host";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CloudFile {
    pub name: String,
    pub size: u64,
    pub sha1: String,
}

/// Both sides as the store's core listed them, in the same name space.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sides {
    pub remote_version: String,
    pub local: Vec<CloudFile>,
    pub remote: Vec<CloudFile>,
    /// Newest local file time, when known.
    #[serde(default)]
    pub local_saved: Option<u64>,
    /// Newest remote file time, when known.
    #[serde(default)]
    pub remote_saved: Option<u64>,
    /// A file this host holds where a download would write is not in `local` (the game's
    /// Cloud rules changed), so no backup would keep it. Absent from older cores.
    #[serde(default)]
    pub local_unlisted: bool,
}

/// The local files when a game session ended, written before its upload. A remote side
/// that equals them later is MyGS's own upload, whatever the store reported then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exit {
    pub ended: u64,
    pub files: Vec<CloudFile>,
    /// The store reported the upload of these files as done.
    pub uploaded: bool,
}
impl Exit {
    pub fn now(files: &[CloudFile], uploaded: bool) -> Self {
        Self {
            ended: now(),
            files: sorted(files),
            uploaded,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Upload,
    Download,
    InSync,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncRecord {
    pub version: u32,
    pub store: String,
    pub game: String,
    pub account: String,
    /// The progress location the files were read from, when the store knows it.
    #[serde(default)]
    pub location: Option<crate::progress::Location>,
    pub remote_version: String,
    pub confirmed: u64,
    pub direction: Direction,
    /// Who wrote the remote version: `this-host` only for MyGS's own upload from here.
    #[serde(default)]
    pub device: Option<String>,
    pub files: Vec<CloudFile>,
    /// Set by an offline launch; cleared by the next confirmed transfer.
    #[serde(default)]
    pub local_newer: bool,
    /// Absent in records of older versions, which ignore it in newer ones. Dropped by
    /// the next confirmed sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Exit>,
    /// MyGS read `files` in the cloud under `remote_version`. Absent in records of older
    /// versions and of stores that do not check it, which reads as not proven.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub proven: bool,
}
impl SyncRecord {
    /// The record a confirmed transfer or equality writes: after it both sides hold
    /// `sides.remote`.
    pub fn confirmed(
        store: &str,
        game: &str,
        account: &str,
        sides: &Sides,
        direction: Direction,
        previous: Option<&SyncRecord>,
    ) -> Self {
        let device = match direction {
            Direction::Upload => Some(THIS_HOST.into()),
            // Equal files keep the writer of an unchanged remote version.
            Direction::InSync => previous
                .filter(|p| p.remote_version == sides.remote_version)
                .and_then(|p| p.device.clone()),
            Direction::Download => None,
        };
        let files = sorted(&sides.remote);
        // What was read stays true only while neither the version nor the files change.
        let proven = previous.is_some_and(|p| {
            p.proven
                && p.account == account
                && p.remote_version == sides.remote_version
                && p.files == files
        });
        Self {
            version: VERSION,
            store: store.into(),
            game: game.into(),
            account: account.into(),
            location: None,
            remote_version: sides.remote_version.clone(),
            confirmed: now(),
            direction,
            device,
            files,
            local_newer: false,
            exit: None,
            proven,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConflictFacts {
    pub local_saved: Option<u64>,
    pub remote_saved: Option<u64>,
    pub local_bytes: u64,
    pub remote_bytes: u64,
    /// "this host" only when the remote version is MyGS's own last upload from here.
    pub remote_device: Option<String>,
    /// "…1234" of the account whose record describes the local files.
    pub account_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    InSync,
    Download,
    Upload,
    Conflict(ConflictFacts),
    OtherAccount(ConflictFacts),
}

fn sorted(files: &[CloudFile]) -> Vec<CloudFile> {
    let mut files = files
        .iter()
        .map(|f| CloudFile {
            sha1: f.sha1.to_ascii_lowercase(),
            ..f.clone()
        })
        .collect::<Vec<_>>();
    files.sort();
    files
}
/// The same files by name, size and hash.
pub fn same(a: &[CloudFile], b: &[CloudFile]) -> bool {
    sorted(a) == sorted(b)
}

/// Every file of `b` is in `a` with the same name, size and hash. A file without a hash
/// stands for content nobody listed and is never held by the other side.
pub fn contains(a: &[CloudFile], b: &[CloudFile]) -> bool {
    let a = sorted(a);
    sorted(b)
        .iter()
        .all(|file| !file.sha1.is_empty() && a.binary_search(file).is_ok())
}

/// The record of the playing account, or failing that the newest record of another
/// account for the same game, decides. In order: equal sides are in sync; another
/// account's record asks; an empty local side restores from Cloud; an empty Cloud over
/// recorded saves asks; a local side that only lost files, or still holds the files from
/// before MyGS's own upload, restores; a side unchanged since the last sync takes the
/// other; otherwise an empty side or one whose every file the other holds takes the
/// other, which never replaces differing content; anything else asks. A download over a
/// local file the listing left out always asks.
pub fn decide(record: Option<&SyncRecord>, sides: &Sides, account: &str) -> Decision {
    match decide_listed(record, sides, account) {
        Decision::Download if sides.local_unlisted => Decision::Conflict(ConflictFacts {
            local_saved: sides.local_saved,
            remote_saved: sides.remote_saved,
            local_bytes: sides.local.iter().map(|f| f.size).sum(),
            remote_bytes: sides.remote.iter().map(|f| f.size).sum(),
            remote_device: None,
            account_label: None,
        }),
        decision => decision,
    }
}

/// Two saves this close together are the same save.
pub const SAME_SAVE_SECS: u64 = 60;
/// The newest save wins, and a tie or
/// an unknown time keeps this host's. `Upload` keeps this host's saves, `Download` takes
/// Cloud's. A wrong local time after a restore or copy only makes local look newer.
pub fn newest(facts: &ConflictFacts) -> Direction {
    match (facts.local_saved, facts.remote_saved) {
        (Some(local), Some(remote)) if remote > local.saturating_add(SAME_SAVE_SECS) => {
            Direction::Download
        }
        _ => Direction::Upload,
    }
}

fn decide_listed(record: Option<&SyncRecord>, sides: &Sides, account: &str) -> Decision {
    if same(&sides.local, &sides.remote) {
        return Decision::InSync;
    }
    // Cloud holds what a session left here: MyGS's own upload arrived.
    let exit = record
        .and_then(|r| r.exit.as_ref())
        .filter(|exit| same(&exit.files, &sides.remote));
    let facts = |label: Option<String>| ConflictFacts {
        local_saved: sides.local_saved,
        remote_saved: sides.remote_saved,
        local_bytes: sides.local.iter().map(|f| f.size).sum(),
        remote_bytes: sides.remote.iter().map(|f| f.size).sum(),
        remote_device: record
            .filter(|r| {
                exit.is_some()
                    || (r.direction == Direction::Upload
                        && r.device.as_deref() == Some(THIS_HOST)
                        && same(&r.files, &sides.remote))
            })
            .map(|_| "this host".into()),
        account_label: label,
    };
    if let Some(record) = record {
        if record.account != account {
            let tail = record.account.len().saturating_sub(4);
            let label = record.account.get(tail..).map(|t| format!("…{t}"));
            return Decision::OtherAccount(facts(label));
        }
        // No saves here is far more often a wiped prefix, a reinstall or a moved folder
        // than every save deleted on purpose: it never empties Cloud, it restores.
        if sides.local.is_empty() {
            return Decision::Download;
        }
        // An empty listing cannot be told from a failed one.
        if sides.remote.is_empty() && !record.files.is_empty() {
            return Decision::Conflict(facts(None));
        }
        let synced = exit.map_or(&record.files, |exit| &exit.files);
        // Files only gone since the last sync (a reinstall or verify wiped slots), or the
        // files from before the session MyGS itself uploaded, are no progress: they restore.
        let lost = contains(synced, &sides.local) && !same(&sides.local, synced);
        let older = exit.is_some() && same(&sides.local, &record.files);
        let local_changed = (record.local_newer || !same(&sides.local, synced)) && !lost && !older;
        if same(&sides.remote, synced) {
            // Unchanged on both sides is equal sides, handled above.
            return if local_changed {
                Decision::Upload
            } else {
                Decision::Download
            };
        }
        if !local_changed {
            return Decision::Download;
        }
    }
    // An empty side holds nothing, so the other one holds all of it.
    if contains(&sides.local, &sides.remote) {
        Decision::Upload
    } else if contains(&sides.remote, &sides.local) {
        Decision::Download
    } else {
        Decision::Conflict(facts(None))
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
fn valid_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 128
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
        "Invalid Cloud record name"
    );
    Ok(())
}

/// Whether the cloud's `files` hold every file under the prefix's user folders `users`, by
/// size and SHA-1 (`hash`), so deleting them loses nothing. Times prove nothing. Only
/// links, empty files and `AppData/Local/Temp` are left out. No user folder is no proof.
pub fn holds_every_file(
    files: &[CloudFile],
    users: &[PathBuf],
    hash: impl Fn(&Path) -> Result<String>,
) -> Result<bool> {
    if users.is_empty() {
        return Ok(false);
    }
    let temp: Vec<_> = users.iter().map(|u| u.join("AppData/Local/Temp")).collect();
    let mut folders = users.to_vec();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let entry = entry?;
            let (path, meta) = (entry.path(), entry.metadata()?);
            if meta.is_dir() {
                if !temp.contains(&path) {
                    folders.push(path);
                }
            } else if meta.is_file() && meta.len() > 0 {
                let mut same_size = files.iter().filter(|f| f.size == meta.len()).peekable();
                if same_size.peek().is_none() {
                    return Ok(false);
                }
                let found = hash(&path)?;
                if !same_size.any(|f| f.sha1.eq_ignore_ascii_case(&found)) {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

/// `<root>/<store>/<account>/<gameId>.json`, 0600 in 0700 directories.
pub struct RecordStore {
    root: PathBuf,
}
impl RecordStore {
    /// `$XDG_CONFIG_HOME/mygs/cloud-records` (default `~/.config/mygs/cloud-records`).
    pub fn from_home() -> Result<Self> {
        let progress = crate::progress::Store::from_home()?;
        let mygs = progress
            .root()
            .parent()
            .context("Configuration root unavailable")?;
        Ok(Self::at(mygs.join("cloud-records")))
    }
    pub fn at(root: PathBuf) -> Self {
        Self { root }
    }
    fn path(&self, store: &str, account: &str, game_id: &str) -> Result<PathBuf> {
        for name in [store, account, game_id] {
            valid_name(name)?;
        }
        Ok(self
            .root
            .join(store)
            .join(account)
            .join(format!("{game_id}.json")))
    }
    fn read(path: &Path) -> Result<Option<SyncRecord>> {
        match std::fs::symlink_metadata(path) {
            Ok(meta) => ensure!(
                meta.is_file() && !meta.file_type().is_symlink(),
                "Cloud record is not a regular file"
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let bytes = crate::read_limited(path).context("Cloud record is unreadable")?;
        let record: SyncRecord =
            serde_json::from_slice(&bytes).context("Cloud record is invalid")?;
        ensure!(
            record.version == VERSION,
            "Unsupported Cloud record version"
        );
        Ok(Some(record))
    }
    pub fn get(&self, store: &str, account: &str, game_id: &str) -> Result<Option<SyncRecord>> {
        Self::read(&self.path(store, account, game_id)?)
    }
    /// The newest record of any other account for this game (R2-F7: one progress
    /// location per game, so another account's last sync can describe the local files).
    pub fn latest_other(
        &self,
        store: &str,
        account: &str,
        game_id: &str,
    ) -> Result<Option<SyncRecord>> {
        valid_name(store)?;
        let entries = match std::fs::read_dir(self.root.join(store)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut newest: Option<SyncRecord> = None;
        for entry in entries.take(1024) {
            let name = entry?.file_name();
            let Some(other) = name
                .to_str()
                .filter(|n| *n != account && valid_name(n).is_ok())
            else {
                continue;
            };
            if let Some(record) = self.get(store, other, game_id)?
                && newest
                    .as_ref()
                    .is_none_or(|n| record.confirmed > n.confirmed)
            {
                newest = Some(record);
            }
        }
        Ok(newest)
    }
    /// The record `decide` reads for this account.
    pub fn for_decision(
        &self,
        store: &str,
        account: &str,
        game_id: &str,
    ) -> Result<Option<SyncRecord>> {
        match self.get(store, account, game_id)? {
            Some(record) => Ok(Some(record)),
            None => self.latest_other(store, account, game_id),
        }
    }
    pub fn confirm(&self, game_id: &str, record: &SyncRecord) -> Result<()> {
        ensure!(
            record.version == VERSION,
            "Unsupported Cloud record version"
        );
        let path = self.path(&record.store, &record.account, game_id)?;
        let bytes = serde_json::to_vec_pretty(record)?;
        ensure!(
            bytes.len() as u64 <= crate::READ_LIMIT,
            "Cloud record exceeds its size limit"
        );
        crate::progress::Store::private_directory(&self.root)?;
        crate::progress::write_private(&path, &bytes)
    }
    /// An offline launch played locally. Without a record there is nothing to mark: the
    /// next online launch then compares both sides directly.
    pub fn mark_local_newer(&self, store: &str, account: &str, game_id: &str) -> Result<bool> {
        let Some(mut record) = self.get(store, account, game_id)? else {
            return Ok(false);
        };
        if !record.local_newer {
            record.local_newer = true;
            self.confirm(game_id, &record)?;
        }
        Ok(true)
    }
    /// A session ended with these local files and their upload is about to start. Without
    /// a record there is no confirmed sync to attach them to.
    pub fn note_exit(
        &self,
        store: &str,
        account: &str,
        game_id: &str,
        files: &[CloudFile],
    ) -> Result<bool> {
        let Some(mut record) = self.get(store, account, game_id)? else {
            return Ok(false);
        };
        record.exit = Some(Exit::now(files, false));
        self.confirm(game_id, &record)?;
        Ok(true)
    }
}

#[cfg(test)]
// The decision table reads best with each side spelled out.
#[allow(clippy::cloned_ref_to_slice_refs)]
mod tests {
    use super::*;

    const ME: &str = "76561198000001234";
    const OTHER: &str = "76561198000005678";
    fn file(name: &str, content: &str) -> CloudFile {
        CloudFile {
            name: name.into(),
            size: content.len() as u64,
            sha1: format!("{:0>40}", content.len()),
        }
    }
    fn sides(local: &[CloudFile], remote: &[CloudFile]) -> Sides {
        Sides {
            remote_version: "7".into(),
            local: local.to_vec(),
            remote: remote.to_vec(),
            local_saved: Some(10),
            ..Default::default()
        }
    }
    fn record(account: &str, files: &[CloudFile]) -> SyncRecord {
        SyncRecord {
            account: account.into(),
            ..SyncRecord::confirmed(
                "store-a",
                "store-a:1",
                account,
                &sides(files, files),
                Direction::Download,
                None,
            )
        }
    }

    #[test]
    fn the_newest_save_wins_and_a_tie_or_unknown_time_keeps_local() {
        let facts = |local: Option<u64>, remote: Option<u64>| ConflictFacts {
            local_saved: local,
            remote_saved: remote,
            local_bytes: 1,
            remote_bytes: 1,
            remote_device: None,
            account_label: None,
        };
        let day = 1_797_000_000;
        assert_eq!(
            newest(&facts(Some(day + 500), Some(day))),
            Direction::Upload
        );
        assert_eq!(
            newest(&facts(Some(day), Some(day + 61))),
            Direction::Download
        );
        assert_eq!(newest(&facts(Some(day), Some(day + 60))), Direction::Upload);
        assert_eq!(newest(&facts(Some(day), Some(day))), Direction::Upload);
        assert_eq!(newest(&facts(Some(day), None)), Direction::Upload);
        assert_eq!(newest(&facts(None, Some(day))), Direction::Upload);
        assert_eq!(newest(&facts(None, None)), Direction::Upload);
    }

    #[test]
    fn each_record_and_side_combination_has_one_decision() {
        let a = file("save", "a");
        let b = file("save", "bb");
        let c = file("save", "ccc");
        let mut newer = record(ME, &[a.clone()]);
        newer.local_newer = true;
        let mut uploaded = record(ME, &[a.clone()]);
        uploaded.direction = Direction::Upload;
        uploaded.device = Some(THIS_HOST.into());
        let conflict = |facts: ConflictFacts| Decision::Conflict(facts);
        let facts =
            |local: u64, remote: u64, device: Option<&str>, label: Option<&str>| ConflictFacts {
                local_saved: Some(10),
                remote_saved: None,
                local_bytes: local,
                remote_bytes: remote,
                remote_device: device.map(Into::into),
                account_label: label.map(Into::into),
            };
        let rows: Vec<(&str, Option<SyncRecord>, Sides, Decision)> = vec![
            (
                "no record, equal",
                None,
                sides(&[a.clone()], &[a.clone()]),
                Decision::InSync,
            ),
            (
                "no record, both empty",
                None,
                sides(&[], &[]),
                Decision::InSync,
            ),
            (
                "no record, local empty",
                None,
                sides(&[], &[a.clone()]),
                Decision::Download,
            ),
            (
                "no record, remote empty",
                None,
                sides(&[a.clone()], &[]),
                Decision::Upload,
            ),
            (
                "no record, differing",
                None,
                sides(&[a.clone()], &[b.clone()]),
                conflict(facts(1, 2, None, None)),
            ),
            (
                "record, unchanged",
                Some(record(ME, &[a.clone()])),
                sides(&[a.clone()], &[a.clone()]),
                Decision::InSync,
            ),
            (
                "record, equal after both changed",
                Some(record(ME, &[a.clone()])),
                sides(&[b.clone()], &[b.clone()]),
                Decision::InSync,
            ),
            (
                "record, only remote changed",
                Some(record(ME, &[a.clone()])),
                sides(&[a.clone()], &[b.clone()]),
                Decision::Download,
            ),
            (
                "record, only local changed",
                Some(record(ME, &[a.clone()])),
                sides(&[b.clone()], &[a.clone()]),
                Decision::Upload,
            ),
            (
                "record, both changed",
                Some(record(ME, &[a.clone()])),
                sides(&[b.clone()], &[c.clone()]),
                conflict(facts(2, 3, None, None)),
            ),
            (
                "record, local emptied",
                Some(record(ME, &[a.clone()])),
                sides(&[], &[a.clone()]),
                Decision::Download,
            ),
            (
                "offline play, then local emptied",
                Some(newer.clone()),
                sides(&[], &[a.clone()]),
                Decision::Download,
            ),
            (
                "record, no saves yet on either side",
                Some(record(ME, &[])),
                sides(&[], &[]),
                Decision::InSync,
            ),
            (
                "record, both sides emptied",
                Some(record(ME, &[a.clone()])),
                sides(&[], &[]),
                Decision::InSync,
            ),
            (
                "record, remote emptied",
                Some(record(ME, &[a.clone()])),
                sides(&[a.clone()], &[]),
                conflict(facts(1, 0, None, None)),
            ),
            (
                "offline play, remote unmoved",
                Some(newer.clone()),
                sides(&[b.clone()], &[a.clone()]),
                Decision::Upload,
            ),
            (
                "offline play without a save change",
                Some(newer.clone()),
                sides(&[a.clone()], &[b.clone()]),
                conflict(facts(1, 2, None, None)),
            ),
            (
                "offline play, remote moved",
                Some(newer),
                sides(&[b.clone()], &[c.clone()]),
                conflict(facts(2, 3, None, None)),
            ),
            (
                "own upload still remote",
                Some(uploaded.clone()),
                sides(&[b.clone()], &[a.clone()]),
                Decision::Upload,
            ),
            (
                "own upload replaced remotely",
                Some(uploaded),
                sides(&[b.clone()], &[c.clone()]),
                conflict(facts(2, 3, None, None)),
            ),
            (
                "other account, equal",
                Some(record(OTHER, &[a.clone()])),
                sides(&[a.clone()], &[a.clone()]),
                Decision::InSync,
            ),
            (
                "other account, differing",
                Some(record(OTHER, &[a.clone()])),
                sides(&[a.clone()], &[b.clone()]),
                Decision::OtherAccount(facts(1, 2, None, Some("…5678"))),
            ),
            (
                "other account, empty remote",
                Some(record(OTHER, &[a.clone()])),
                sides(&[a.clone()], &[]),
                Decision::OtherAccount(facts(1, 0, None, Some("…5678"))),
            ),
        ];
        for (name, record, sides, expected) in rows {
            assert_eq!(decide(record.as_ref(), &sides, ME), expected, "{name}");
        }
    }

    #[test]
    fn this_host_names_only_mygs_own_last_upload() {
        let a = file("save", "a");
        let b = file("save", "bb");
        let mut uploaded = record(OTHER, &[a.clone()]);
        uploaded.direction = Direction::Upload;
        uploaded.device = Some(THIS_HOST.into());
        let Decision::OtherAccount(facts) = decide(Some(&uploaded), &sides(&[b], &[a]), ME) else {
            panic!("expected another account's progress");
        };
        assert_eq!(facts.remote_device.as_deref(), Some("this host"));
    }

    #[test]
    fn hash_case_and_order_do_not_count_as_changes() {
        let mut upper = file("b", "x");
        upper.sha1 = upper.sha1.to_uppercase().replace('0', "A");
        let mut lower = upper.clone();
        lower.sha1 = lower.sha1.to_lowercase();
        let other = file("a", "y");
        assert_eq!(
            decide(None, &sides(&[upper, other.clone()], &[other, lower]), ME),
            Decision::InSync
        );
    }

    #[test]
    fn oversized_cloud_confirmation_keeps_the_previous_sync_record() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecordStore::at(dir.path().join("cloud-records"));
        let original = record(ME, &[file("save", "a")]);
        store.confirm("g", &original).unwrap();
        let mut oversized = original.clone();
        oversized.files[0].name = "x".repeat(crate::READ_LIMIT as usize);

        let result = store.confirm("g", &oversized);

        assert_eq!(store.get(&original.store, ME, "g").unwrap(), Some(original));
        assert!(result.is_err());
    }

    #[test]
    fn confirmed_records_round_trip_privately_and_mark_offline_play() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = RecordStore::at(dir.path().join("cloud-records"));
        assert!(store.get("store-a", ME, "g").unwrap().is_none());
        assert!(!store.mark_local_newer("store-a", ME, "g").unwrap());
        let a = file("save", "a");
        let written = SyncRecord::confirmed(
            "store-a",
            "store-a:1",
            ME,
            &sides(&[a.clone()], &[a.clone()]),
            Direction::Upload,
            None,
        );
        store.confirm("g", &written).unwrap();
        assert_eq!(store.get("store-a", ME, "g").unwrap().unwrap(), written);
        assert_eq!(written.device.as_deref(), Some(THIS_HOST));
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir.path().join("cloud-records")), 0o700);
        assert_eq!(
            mode(&dir.path().join("cloud-records/store-a").join(ME)),
            0o700
        );
        assert_eq!(
            mode(
                &dir.path()
                    .join("cloud-records/store-a")
                    .join(ME)
                    .join("g.json")
            ),
            0o600
        );
        assert!(store.mark_local_newer("store-a", ME, "g").unwrap());
        assert!(store.get("store-a", ME, "g").unwrap().unwrap().local_newer);
        let json = std::fs::read_to_string(
            dir.path()
                .join("cloud-records/store-a")
                .join(ME)
                .join("g.json"),
        )
        .unwrap();
        assert!(json.contains("\"remoteVersion\"") && json.contains("\"localNewer\": true"));
        // An equal later sync keeps the writer of an unchanged remote version.
        let again = SyncRecord::confirmed(
            "store-a",
            "store-a:1",
            ME,
            &sides(&[a.clone()], &[a]),
            Direction::InSync,
            Some(&written),
        );
        assert_eq!(again.device.as_deref(), Some(THIS_HOST));
        assert!(!again.local_newer);
        assert!(store.get("store-a", "../x", "g").is_err());
    }

    #[test]
    fn another_accounts_newest_record_is_used_only_without_ones_own() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecordStore::at(dir.path().to_path_buf());
        let a = file("save", "a");
        let mut older = record("76561198000000001", &[a.clone()]);
        older.confirmed = 1;
        let mut newer = record(OTHER, &[a.clone()]);
        newer.confirmed = 2;
        store.confirm("g", &older).unwrap();
        store.confirm("g", &newer).unwrap();
        assert_eq!(
            store
                .for_decision("store-a", ME, "g")
                .unwrap()
                .unwrap()
                .account,
            OTHER
        );
        let own = record(ME, &[a]);
        store.confirm("g", &own).unwrap();
        assert_eq!(
            store
                .for_decision("store-a", ME, "g")
                .unwrap()
                .unwrap()
                .account,
            ME
        );
        std::fs::write(dir.path().join("store-a").join(ME).join("bad.json"), b"{").unwrap();
        assert!(store.get("store-a", ME, "bad").is_err());
    }

    #[test]
    fn the_proven_mark_is_optional_and_passes_only_to_the_same_version_and_files() {
        let (a, b) = (file("save", "a"), file("save", "bb"));
        let old = record(ME, &[a.clone()]);
        // Older records and stores that never prove write no mark and read as not proven.
        let text = serde_json::to_string(&old).unwrap();
        assert!(!text.contains("proven"));
        assert!(!serde_json::from_str::<SyncRecord>(&text).unwrap().proven);
        let mut proven = old.clone();
        proven.proven = true;
        let text = serde_json::to_string(&proven).unwrap();
        assert!(serde_json::from_str::<SyncRecord>(&text).unwrap().proven);

        let next = |previous: &SyncRecord, sides: &Sides, account: &str| {
            let to = Direction::InSync;
            SyncRecord::confirmed("store-a", "store-a:1", account, sides, to, Some(previous)).proven
        };
        let same = sides(&[a.clone()], &[a.clone()]);
        assert!(next(&proven, &same, ME));
        assert!(!next(&old, &same, ME));
        assert!(!next(&proven, &same, OTHER));
        assert!(!next(&proven, &sides(&[b.clone()], &[b]), ME));
        let moved = Sides {
            remote_version: "8".into(),
            ..same
        };
        assert!(!next(&proven, &moved, ME));
    }

    fn with_exit(mut record: SyncRecord, files: &[CloudFile], uploaded: bool) -> SyncRecord {
        record.exit = Some(Exit::now(files, uploaded));
        record
    }

    #[test]
    fn a_remote_side_equal_to_the_exit_files_is_mygs_own_upload() {
        let (a, b, c) = (file("save", "a"), file("save", "bb"), file("save", "ccc"));
        // The upload was reported failed or its outcome was never confirmed.
        let pending = with_exit(record(ME, &[a.clone()]), &[b.clone()], false);
        let rows = [
            ("arrived, nothing since", &b, &b, Decision::InSync),
            ("arrived, played again", &c, &b, Decision::Upload),
            ("did not arrive", &b, &a, Decision::Upload),
        ];
        for (name, local, remote, expected) in rows {
            let sides = sides(&[local.clone()], &[remote.clone()]);
            assert_eq!(decide(Some(&pending), &sides, ME), expected, "{name}");
        }
        // Cloud holds neither the last sync nor the exit: another device wrote it.
        assert!(matches!(
            decide(Some(&pending), &sides(&[b.clone()], &[c.clone()]), ME),
            Decision::Conflict(_)
        ));
        // The exit files matter only while Cloud holds them; an empty listing asks.
        assert!(matches!(
            decide(Some(&pending), &sides(&[b.clone()], &[]), ME),
            Decision::Conflict(_)
        ));
        // Nothing here is no evidence against Cloud, even over MyGS's own upload.
        assert_eq!(
            decide(Some(&pending), &sides(&[], &[b.clone()]), ME),
            Decision::Download
        );
        // Offline play after the exit still uploads over MyGS's own upload.
        let mut offline = pending.clone();
        offline.local_newer = true;
        assert_eq!(
            decide(Some(&offline), &sides(&[c.clone()], &[b.clone()]), ME),
            Decision::Upload
        );
        // Another account's exit names this host as the writer; it never decides silently.
        let other = with_exit(record(OTHER, &[a]), &[b.clone()], true);
        let Decision::OtherAccount(facts) = decide(Some(&other), &sides(&[c], &[b]), ME) else {
            panic!("expected another account's progress");
        };
        assert_eq!(facts.remote_device.as_deref(), Some("this host"));
    }

    #[test]
    fn the_side_that_holds_everything_of_the_other_wins_without_asking() {
        let (a, b) = (file("save", "a"), file("save", "bb"));
        let (x, y) = (file("slot2", "x"), file("slot3", "y"));
        let old = file("save", "old!");
        let mut newer = record(ME, &[old.clone()]);
        newer.local_newer = true;
        let rows: Vec<(&str, Option<SyncRecord>, Sides, Option<Decision>)> = vec![
            (
                "no record, local holds all of Cloud",
                None,
                sides(&[a.clone(), x.clone()], &[a.clone()]),
                Some(Decision::Upload),
            ),
            (
                "no record, Cloud holds all of local",
                None,
                sides(&[a.clone()], &[a.clone(), x.clone()]),
                Some(Decision::Download),
            ),
            (
                "no record, each side has its own file",
                None,
                sides(&[a.clone(), x.clone()], &[a.clone(), y.clone()]),
                None,
            ),
            (
                "no record, same name with other content",
                None,
                sides(&[a.clone(), x.clone()], &[b.clone()]),
                None,
            ),
            (
                "both changed, local holds all of Cloud",
                Some(record(ME, &[old.clone()])),
                sides(&[a.clone(), x.clone()], &[a.clone()]),
                Some(Decision::Upload),
            ),
            (
                "both changed, Cloud holds all of local",
                Some(record(ME, &[old.clone()])),
                sides(&[a.clone()], &[a.clone(), x.clone()]),
                Some(Decision::Download),
            ),
            (
                "both changed, same name with other content",
                Some(record(ME, &[old.clone()])),
                sides(&[a.clone(), x.clone()], &[b.clone(), x.clone()]),
                None,
            ),
            (
                "both changed, local empty",
                Some(record(ME, &[old.clone()])),
                sides(&[], &[a.clone()]),
                Some(Decision::Download),
            ),
            (
                "both changed, Cloud empty",
                Some(record(ME, &[old.clone()])),
                sides(&[a.clone()], &[]),
                None,
            ),
            (
                "offline play, Cloud moved and holds all of local",
                Some(newer.clone()),
                sides(&[old.clone()], &[old.clone(), x.clone()]),
                Some(Decision::Download),
            ),
            (
                "offline play, Cloud moved, local holds all of Cloud",
                Some(newer),
                sides(&[a.clone(), x.clone()], &[a.clone()]),
                Some(Decision::Upload),
            ),
        ];
        for (name, record, sides, expected) in rows {
            let decision = decide(record.as_ref(), &sides, ME);
            match expected {
                Some(expected) => assert_eq!(decision, expected, "{name}"),
                None => assert!(matches!(decision, Decision::Conflict(_)), "{name}"),
            }
        }
        // Another account's record is asked about even when one side holds the other.
        assert!(matches!(
            decide(
                Some(&record(OTHER, &[old])),
                &sides(&[a.clone(), x.clone()], &[a.clone()]),
                ME
            ),
            Decision::OtherAccount(_)
        ));
        // A file without a hash is a placeholder for content nobody listed: it proves nothing.
        let unknown = CloudFile {
            name: "2026.11.13-10.00.00.manifest".into(),
            size: 0,
            sha1: String::new(),
        };
        for (local, remote) in [
            (vec![a.clone()], vec![unknown.clone()]),
            (vec![a.clone(), unknown.clone()], vec![unknown.clone()]),
            (vec![unknown.clone()], vec![a, unknown]),
        ] {
            assert!(matches!(
                decide(None, &sides(&local, &remote), ME),
                Decision::Conflict(_)
            ));
        }
    }

    #[test]
    fn an_empty_listing_never_decides_over_saves_cloud_held() {
        let (a, b) = (file("save", "a"), file("save", "bb"));
        // A failed listing and an emptied Cloud look the same: the owner chooses.
        for local in [&a, &b] {
            assert!(matches!(
                decide(
                    Some(&record(ME, &[a.clone()])),
                    &sides(&[local.clone()], &[]),
                    ME
                ),
                Decision::Conflict(_)
            ));
        }
        let pending = with_exit(record(ME, &[a.clone()]), &[b.clone()], false);
        assert!(matches!(
            decide(Some(&pending), &sides(&[b.clone()], &[]), ME),
            Decision::Conflict(_)
        ));
        // Without saves in the record or without a record, an empty Cloud takes this host's.
        assert_eq!(
            decide(Some(&record(ME, &[])), &sides(&[a.clone()], &[]), ME),
            Decision::Upload
        );
        assert_eq!(decide(None, &sides(&[a], &[]), ME), Decision::Upload);
    }

    #[test]
    fn a_local_side_that_only_lost_files_is_restored() {
        let (cfg, slot1, slot2) = (file("cfg", "c"), file("slot1", "1"), file("slot2", "22"));
        let all = [cfg.clone(), slot1.clone(), slot2.clone()];
        // A reinstall or verify wiped two slots: they come back, Cloud keeps them.
        assert_eq!(
            decide(Some(&record(ME, &all)), &sides(&[cfg.clone()], &all), ME),
            Decision::Download
        );
        // Offline play does not turn a loss into progress either.
        let mut offline = record(ME, &all);
        offline.local_newer = true;
        assert_eq!(
            decide(Some(&offline), &sides(&[cfg.clone()], &all), ME),
            Decision::Download
        );
        // A new or changed file beside the loss is progress: it uploads.
        let changed = file("slot1", "one!");
        assert_eq!(
            decide(
                Some(&record(ME, &all)),
                &sides(&[cfg.clone(), changed], &all),
                ME
            ),
            Decision::Upload
        );
        // Under MyGS's own upload the exit files are the last sync.
        let exit = with_exit(record(ME, &[cfg.clone()]), &all, true);
        assert_eq!(
            decide(Some(&exit), &sides(&[cfg, slot1], &all), ME),
            Decision::Download
        );
    }

    #[test]
    fn the_files_before_a_session_never_upload_over_its_own_upload() {
        let (a, b) = (file("save", "a"), file("save", "bb"));
        // Cloud holds what the session left; this host shows the files from before it.
        for uploaded in [true, false] {
            let exit = with_exit(record(ME, &[a.clone()]), &[b.clone()], uploaded);
            assert_eq!(
                decide(Some(&exit), &sides(&[a.clone()], &[b.clone()]), ME),
                Decision::Download
            );
        }
    }

    #[test]
    fn a_download_over_a_file_the_listing_left_out_asks() {
        let (a, b, x) = (file("save", "a"), file("save", "bb"), file("slot2", "x"));
        let unlisted = |local: &[CloudFile], remote: &[CloudFile]| Sides {
            local_unlisted: true,
            ..sides(local, remote)
        };
        let rows: Vec<(&str, Option<SyncRecord>, Sides)> = vec![
            (
                "Cloud changed",
                Some(record(ME, &[a.clone()])),
                unlisted(&[a.clone()], &[b.clone()]),
            ),
            (
                "Cloud holds more",
                None,
                unlisted(&[a.clone()], &[a.clone(), x.clone()]),
            ),
            (
                "nothing listed here",
                Some(record(ME, &[a.clone()])),
                unlisted(&[], &[a.clone()]),
            ),
        ];
        for (name, record, sides) in rows {
            assert!(
                matches!(decide(record.as_ref(), &sides, ME), Decision::Conflict(_)),
                "{name}"
            );
        }
        // Uploads write nothing here.
        assert_eq!(
            decide(None, &unlisted(&[a.clone(), x], &[a.clone()]), ME),
            Decision::Upload
        );
        let listing: Sides = serde_json::from_str(
            r#"{"remoteVersion":"7","local":[],"remote":[],"localUnlisted":true}"#,
        )
        .unwrap();
        assert!(listing.local_unlisted);
    }

    #[test]
    fn records_and_listings_of_other_versions_still_load() {
        let dir = tempfile::tempdir().unwrap();
        let store = RecordStore::at(dir.path().to_path_buf());
        let a = file("save", "a");
        assert!(!store.note_exit("store-a", ME, "g", &[a.clone()]).unwrap());
        let written = record(ME, &[a.clone()]);
        store.confirm("g", &written).unwrap();
        let path = dir.path().join("store-a").join(ME).join("g.json");
        // A record without an exit is what older versions wrote, byte for byte.
        let old = std::fs::read_to_string(&path).unwrap();
        assert!(!old.contains("exit"));
        assert_eq!(store.get("store-a", ME, "g").unwrap().unwrap().exit, None);
        let b = file("save", "bb");
        assert!(store.note_exit("store-a", ME, "g", &[b.clone()]).unwrap());
        let noted = store.get("store-a", ME, "g").unwrap().unwrap();
        let exit = noted.exit.clone().unwrap();
        assert_eq!((exit.files, exit.uploaded), (vec![b], false));
        assert_eq!(
            SyncRecord {
                exit: None,
                ..noted
            },
            written
        );
        // Older code reads a newer record the same way: a field it does not know is skipped.
        let mut value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["exit"]["uploaded"], false);
        value["laterField"] = serde_json::json!({"x": 1});
        std::fs::write(&path, value.to_string()).unwrap();
        assert!(store.get("store-a", ME, "g").unwrap().is_some());
        // The next confirmed sync starts without the exit of the session before it.
        let next = SyncRecord::confirmed(
            "store-a",
            "store-a:1",
            ME,
            &sides(&[a.clone()], &[a]),
            Direction::InSync,
            store.get("store-a", ME, "g").unwrap().as_ref(),
        );
        assert_eq!(next.exit, None);
        // Save times are optional on the wire: an older core sends neither.
        let listing: Sides =
            serde_json::from_str(r#"{"remoteVersion":"7","local":[],"remote":[]}"#).unwrap();
        assert_eq!((listing.local_saved, listing.remote_saved), (None, None));
        let listing: Sides = serde_json::from_str(
            r#"{"remoteVersion":"7","local":[],"remote":[],"localSaved":5,"remoteSaved":9}"#,
        )
        .unwrap();
        assert_eq!(
            (listing.local_saved, listing.remote_saved),
            (Some(5), Some(9))
        );
    }
}
