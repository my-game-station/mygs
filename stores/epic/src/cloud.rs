//! Epic cloud saves. Legendary 0.21.1 decides by file times only
//! and keeps no record, so MyGS resolves the save folder itself, keeps the shared Cloud
//! record (`mygs_library::cloud_record`) and uses Legendary only to list remote saves and to
//! transfer in a forced, one-way form.
use crate::{
    EpicService,
    cloud_copy::{Attempts, PrivateFolder, RemoteCopy, stage},
    cloud_filter::{covers, patterns},
    cloud_place::Placing,
    files::{JSON_LIMIT, private_dir, read_json_limited, write_json},
};
use anyhow::{Context, Result, bail, ensure};
use mygs_library::cloud_record::{
    CloudFile, ConflictFacts, Decision, Direction, Exit, RecordStore, Sides, SyncRecord, contains,
    decide, same,
};
use serde_json::Value;
use std::{
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
    time::Duration,
};

/// `store` of Epic's Cloud records; the account is the Epic account id hash.
pub const RECORD_STORE: &str = "epic";
/// One Legendary listing or transfer.
pub(crate) const TRANSFER_LIMIT: Duration = Duration::from_secs(300);
const ENTRY_LIMIT: usize = 20_000;
/// Where a download waits inside the save folder until all of it is there; no save.
pub(crate) const INCOMING: &str = ".mygs-download";

/// Where a game keeps its cloud saves on this host, and Epic's file filters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveFolder {
    pub app: String,
    pub path: PathBuf,
    include: Vec<String>,
    exclude: Vec<String>,
}

fn attribute<'a>(metadata: &'a Value, name: &str) -> Option<&'a str> {
    metadata
        .pointer(&format!("/metadata/customAttributes/{name}/value"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Legendary's metadata of `app` (`legendary/metadata/<app>.json`), if it has any.
fn metadata(root: &Path, app: &str) -> Result<Option<Value>> {
    read_json_limited(
        &root.join("legendary/metadata").join(format!("{app}.json")),
        JSON_LIMIT,
    )
}

/// The catalog item id in Legendary's metadata of `app`, for a game outside the catalog list.
pub(crate) fn catalog_id(root: &Path, app: &str) -> Option<String> {
    let value = metadata(root, app).ok().flatten()?;
    value.pointer("/metadata/id")?.as_str().map(str::to_owned)
}

/// Whether the game declares Epic cloud saves (`CloudSaveFolder`), from metadata alone.
pub fn has_cloud_saves(root: &Path, app: &str) -> bool {
    metadata(root, app)
        .ok()
        .flatten()
        .is_some_and(|m| attribute(&m, "CloudSaveFolder").is_some())
}

/// `CloudSaveFolder` with Legendary's path variables resolved inside the game's own Windows
/// user directory `user` (`drive_c/users/<user>` of its recorded prefix). Each `/` or `\`
/// separated part that is a variable is replaced, case-insensitively, as Legendary does.
pub(crate) fn resolve(
    template: &str,
    install: Option<&Path>,
    user: &Path,
    account_id: &str,
) -> Result<PathBuf> {
    ensure!(
        !account_id.is_empty()
            && account_id.len() <= 64
            && account_id.bytes().all(|b| b.is_ascii_alphanumeric()),
        "The Epic account cannot name a save folder"
    );
    let mut path = PathBuf::new();
    for part in template.replace('\\', "/").split('/') {
        let base = match part.to_ascii_lowercase().as_str() {
            "{installdir}" => Some(
                install
                    // The store contract code installation-changed depends on this text (contract.rs `classify`).
                    .context("Epic installation directory is unavailable")?
                    .to_path_buf(),
            ),
            "{appdata}" => Some(user.join("AppData/Local")),
            "{userdir}" => Some(user.join("Documents")),
            "{userprofile}" => Some(user.to_path_buf()),
            "{usersavedgames}" => Some(user.join("Saved Games")),
            _ => None,
        };
        if let Some(base) = base {
            // A location starts the path; one later would replace it.
            ensure!(
                path.as_os_str().is_empty(),
                "The Epic save folder leaves its prefix"
            );
            path = base;
            continue;
        }
        match part.to_ascii_lowercase().as_str() {
            "" => {}
            "{epicid}" => path.push(account_id),
            "." | ".." => bail!("The Epic save folder leaves its prefix"),
            other if other.contains(['{', '}', '\0']) => {
                bail!("The Epic save folder uses an unknown location")
            }
            _ => path.push(part),
        }
    }
    // Only a folder inside the user directory or the game folder is accepted.
    ensure!(
        (path.starts_with(user) || install.is_some_and(|install| path.starts_with(install)))
            && path
                .components()
                .all(|c| !matches!(c, Component::ParentDir)),
        "The Epic save folder leaves its prefix"
    );
    Ok(path)
}

/// The patterns of one filter list, as they are written; none when the game has no such list.
fn filters(metadata: &Value, name: &str) -> Vec<String> {
    metadata
        .pointer(&format!("/metadata/customAttributes/{name}/value"))
        .and_then(Value::as_str)
        .map(patterns)
        .unwrap_or_default()
}

impl SaveFolder {
    /// Every file at `path`, whatever the game's filters.
    pub(crate) fn all_of(app: &str, path: &Path) -> Self {
        Self {
            app: app.into(),
            path: path.into(),
            include: vec![],
            exclude: vec![],
        }
    }
    pub(crate) fn unfiltered(&self, path: &Path) -> Self {
        Self::all_of(&self.app, path)
    }
    /// Whether Legendary would upload this file (relative name with `/`).
    pub(crate) fn synced(&self, name: &str) -> bool {
        (self.include.is_empty() || covers(&self.include, name)) && !covers(&self.exclude, name)
    }
}

impl EpicService {
    /// The cloud save folder of a game whose Windows user directory is `user`; none when the
    /// game declares no cloud saves (they stay on this host). A game that is gone still has
    /// one, unless its saves are in the game folder. Needs the
    /// signed-in account: `{EpicID}` names the account, which is never logged.
    pub async fn cloud_save_folder(&self, app: &str, user: &Path) -> Result<Option<SaveFolder>> {
        let Some(metadata) = metadata(self.root(), app)? else {
            return Ok(None);
        };
        let Some(template) = attribute(&metadata, "CloudSaveFolder") else {
            return Ok(None);
        };
        let game = self.game(app)?;
        let session = self
            .accounts()
            .session()
            .await?
            // The store contract code signin-required depends on this text (contract.rs `classify`).
            .context("Connect Epic Games in Accounts first")?;
        let account = session
            .get("account_id")
            .and_then(Value::as_str)
            // The store contract code signin-required depends on this text (contract.rs `classify`).
            .context("Connect Epic Games in Accounts first")?;
        let exclude = filters(&metadata, "CloudExcludeList");
        if exclude.iter().any(String::is_empty) {
            // An empty pattern leaves every file out: Legendary syncs nothing of this game.
            return Ok(None);
        }
        Ok(Some(SaveFolder {
            app: app.into(),
            path: resolve(template, game.install_path.as_deref(), user, account)?,
            include: filters(&metadata, "CloudIncludeList"),
            exclude,
        }))
    }
}

/// The owner's choice for one launch: the shared launch actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloudChoice {
    Sync,
    /// Play with the saves on this host; the next online launch uploads them.
    Local,
    UseLocal,
    UseRemote,
}
impl CloudChoice {
    pub fn from_launch_action(action: Option<&str>) -> Result<Self> {
        match action {
            None | Some("cloud-retry") => Ok(Self::Sync),
            Some("cloud-local") => Ok(Self::Local),
            Some("cloud-use-local") => Ok(Self::UseLocal),
            Some("cloud-use-remote") => Ok(Self::UseRemote),
            _ => bail!("invalid-launch-action"),
        }
    }
}

/// Backs up a whole save folder.
type KeepSaves<'a> = &'a (dyn Fn(&Path) -> Result<()> + Sync);

/// The library id of an Epic game, `sha256("epicgames:<app>")`; its Cloud record key.
pub fn record_game_id(app: &str) -> String {
    mygs_library::sha256_hex(&record_game(app))
}
fn record_game(app: &str) -> String {
    format!("epicgames:{app}")
}

/// Remote saves are manifests named by their UTC time, `YYYY.MM.DD-HH.MM.SS.manifest`.
pub(crate) fn manifest_time(name: &str) -> Option<u64> {
    let shape = name.len() == 28
        && name.ends_with(".manifest")
        && name[..19].bytes().enumerate().all(|(i, b)| match i {
            4 | 7 | 13 | 16 => b == b'.',
            10 => b == b'-',
            _ => b.is_ascii_digit(),
        });
    shape
        .then(|| crate::credentials::unix_time(name))
        .flatten()
        .and_then(|t| u64::try_from(t).ok())
}
/// The manifests `list-saves <app>` printed, oldest first.
fn manifests(output: &[u8]) -> Vec<String> {
    let mut names: Vec<String> = String::from_utf8_lossy(output)
        .split_whitespace()
        .filter(|token| manifest_time(token).is_some())
        .map(str::to_owned)
        .collect();
    names.sort();
    names
}

pub(crate) fn hash(path: &Path) -> Result<String> {
    use sha1::{Digest, Sha1};
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)?;
    let (mut digest, mut buffer) = (Sha1::new(), vec![0; 1 << 16]);
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

/// The files Legendary would upload (name with `/`, size, hash) and the newest file time.
/// A missing folder is empty.
pub(crate) fn local_files(folder: &SaveFolder) -> Result<(Vec<CloudFile>, Option<u64>)> {
    let (mut files, mut newest, mut entries) = (vec![], None::<u64>, 0usize);
    let mut stack = vec![PathBuf::new()];
    while let Some(relative) = stack.pop() {
        let directory = folder.path.join(&relative);
        let listing = match std::fs::read_dir(&directory) {
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && relative.as_os_str().is_empty() =>
            {
                return Ok((files, newest));
            }
            listing => listing?,
        };
        for entry in listing {
            let entry = entry?;
            entries += 1;
            ensure!(entries <= ENTRY_LIMIT, "Too many files in this save folder");
            let child = relative.join(entry.file_name());
            if child == Path::new(INCOMING) {
                continue;
            }
            let mut path = entry.path();
            let mut meta = std::fs::symlink_metadata(&path)?;
            if meta.is_symlink() {
                // As Legendary: a link to a file counts by its content, a linked folder is not
                // entered. One that leads nowhere is no file.
                let Ok(file) = path.canonicalize() else {
                    continue;
                };
                (meta, path) = (std::fs::metadata(&file)?, file);
                if meta.is_dir() {
                    continue;
                }
            }
            if meta.is_dir() {
                stack.push(child);
                continue;
            }
            let Some(name) = child.to_str().filter(|_| meta.is_file()) else {
                continue;
            };
            if !folder.synced(name) {
                continue;
            }
            let modified = u64::try_from(meta.mtime()).unwrap_or(0);
            newest = newest.max(Some(modified));
            files.push(CloudFile {
                name: name.into(),
                size: meta.len(),
                sha1: hash(&path)?,
            });
        }
    }
    files.sort();
    Ok((files, newest))
}

/// Both sides in the shared shape, by what the list and the record say; `compare` puts Epic's
/// real files in their place once it has read them. An unchanged remote version stands for the
/// files the record confirmed and a new one for files no local copy can equal (its hash is
/// empty).
fn sides(
    record: Option<&SyncRecord>,
    local: Vec<CloudFile>,
    local_saved: Option<u64>,
    remote: Option<&str>,
) -> Sides {
    let files = match remote {
        None => vec![],
        Some(version) => match record.filter(|r| r.remote_version == version) {
            Some(record) => record.files.clone(),
            // Nothing synced yet and nothing read: saves of the same minute are guessed to be
            // the same, as Legendary does. No record is ever written from this.
            None if record.is_none()
                && !local.is_empty()
                && local_saved
                    .zip(manifest_time(version))
                    .is_some_and(|(l, r)| l.abs_diff(r) < 60) =>
            {
                local.clone()
            }
            None => vec![CloudFile {
                name: version.into(),
                size: 0,
                sha1: String::new(),
            }],
        },
    };
    Sides {
        remote_version: remote.unwrap_or_default().into(),
        local,
        remote: files,
        local_saved,
        remote_saved: remote.and_then(manifest_time),
        // The host's backup keeps the whole save folder before a download, listed or not.
        local_unlisted: false,
    }
}

#[cfg(test)]
mod first_sync_tests {
    use super::*;
    #[test]
    fn a_first_sync_with_the_same_save_time_is_in_sync_and_a_different_time_asks() {
        let local = vec![CloudFile {
            name: "a.sav".into(),
            size: 3,
            sha1: "x".into(),
        }];
        let version = "2026.11.12-12.26.54.manifest";
        let at = manifest_time(version).unwrap();
        let same = sides(None, local.clone(), Some(at + 20), Some(version));
        assert_eq!(same.remote, local);
        let other = sides(None, local.clone(), Some(at + 3600), Some(version));
        assert_ne!(other.remote, local);
    }
}

/// The shared launch-time choice: Use Cloud, Use this host, or Cancel; the same shape as
/// Steam's, so the Play row shows it unchanged.
/// `usable`: this host has saves to use.
fn conflict_choice(facts: &ConflictFacts, other_account: bool, usable: bool) -> anyhow::Error {
    let code = if other_account {
        "other_account"
    } else {
        "versions_diverged"
    };
    conflict_question(code, facts, other_account, usable)
}
fn conflict_question(
    code: &str,
    facts: &ConflictFacts,
    other_account: bool,
    usable: bool,
) -> anyhow::Error {
    let actions: &[&str] = if usable {
        &["cloud-use-remote", "cloud-use-local", "cancel"]
    } else {
        &["cloud-use-remote", "cancel"]
    };
    anyhow::anyhow!(
        // The store contract code cloud-conflict depends on this text (contract.rs `classify`).
        "cloud-action-required:{}",
        serde_json::json!({
            "code": code,
            "state": "conflict",
            "actions": actions,
            // The answers that keep the side they replace first.
            "backup": &actions[..actions.len() - 1],
            "choice": "cloud_conflict",
            "local": {"saved": facts.local_saved, "bytes": facts.local_bytes, "device": "this host"},
            "remote": {"saved": facts.remote_saved, "bytes": facts.remote_bytes, "device": facts.remote_device},
            "account": null,
            "other_account": other_account,
        })
    )
}
/// The side an answer replaces could not be kept, so nothing moved.
#[derive(Debug)]
struct NotKept;
impl std::fmt::Display for NotKept {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the saves it replaces could not be backed up")
    }
}
/// The conflict question again, with the reason why the last answer did nothing.
fn not_kept(
    facts: &ConflictFacts,
    other_account: bool,
    usable: bool,
    error: &anyhow::Error,
) -> anyhow::Error {
    let line = format!("cloud answer refused: {error:#}");
    mygs_library::log::line("epic", &mygs_library::log::redact(&line));
    conflict_question("conflict_preservation_failed", facts, other_account, usable)
}
/// Listing or transfer failed: Retry, or play with the saves on this host.
fn sync_failed(error: &anyhow::Error) -> anyhow::Error {
    // The Legendary diagnostic can name the account in a save path; only its summary is kept.
    mygs_library::log::line("epic", &format!("cloud saves did not sync: {error}"));
    anyhow::anyhow!(
        // The store contract code cloud-unavailable depends on this text (contract.rs `classify`).
        "cloud-action-required:{}",
        serde_json::json!({"code":"sync_failed","state":"failed","actions":["cloud-retry","cloud-local"]})
    )
}

/// How long the background waits after an upload Epic was not seen to hold. Play tries at once.
const UNPROVEN_WAIT: u64 = 3600;

/// An upload Epic was not seen to hold; it stays pending.
#[derive(Debug)]
struct Unproven {
    wait: u64,
}
impl std::fmt::Display for Unproven {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let failed = serde_json::json!({"code":"sync_failed","state":"failed","actions":["cloud-retry","cloud-local"]});
        // The store contract code cloud-unavailable depends on this text (contract.rs `classify`).
        write!(f, "cloud-action-required:{failed}")
    }
}
impl std::error::Error for Unproven {}

/// When the background may try an upload again, for the host's job.
pub fn retry_after(error: &anyhow::Error) -> Option<u32> {
    u32::try_from(error.downcast_ref::<Unproven>()?.wait).ok()
}

/// Whether Legendary can store these files: it stores no save without content and takes a
/// backslash in a name for a folder.
fn holdable(files: &[CloudFile]) -> bool {
    files.iter().any(|f| f.size > 0) && !files.iter().any(|f| f.name.contains('\\'))
}

/// An answer to a Cloud question that is no longer live: nothing moves.
fn conflict_changed() -> anyhow::Error {
    anyhow::anyhow!(
        // The store contract code cloud-unavailable depends on this text (contract.rs `classify`).
        "cloud-action-required:{}",
        serde_json::json!({"code":"conflict_changed","state":"failed","actions":["cloud-retry","cloud-local"]})
    )
}

/// What one comparison found, for the step that follows it.
struct Compared {
    account: String,
    /// The record the decision used.
    record: Option<SyncRecord>,
    sides: Sides,
    decision: Decision,
    /// Epic's side, when it was read: its newest save, or the one `covered` names.
    copy: Option<RemoteCopy>,
    /// Another device's save that this host uploaded over without having seen it.
    covered: Option<String>,
    /// What Epic listed.
    listed: Vec<String>,
    /// Epic was seen to hold the saves that are here now, so an ordinary backup is enough.
    held: bool,
    /// This host's own upload over the `covered` save, when the saves here went since.
    own: Option<RemoteCopy>,
}
impl Compared {
    /// "Use this host" has something to use.
    fn usable(&self) -> bool {
        !self.sides.local.is_empty() || self.own.is_some()
    }
}

/// The record a decision reads while Epic's newest version is this host's own unproven upload
/// of `files`: the session before it ended with them.
fn own_upload(
    stored: Option<&SyncRecord>,
    app: &str,
    account: &str,
    version: &str,
    files: &[CloudFile],
) -> SyncRecord {
    let mut record = stored
        .filter(|r| r.account == account && r.proven)
        .cloned()
        .unwrap_or_else(|| {
            let uploaded = Sides {
                remote_version: version.into(),
                remote: files.to_vec(),
                ..Sides::default()
            };
            let (game, to) = (record_game(app), Direction::Upload);
            SyncRecord::confirmed(RECORD_STORE, &game, account, &uploaded, to, None)
        });
    record.exit = Some(Exit::now(files, true));
    record
}

impl EpicService {
    fn cloud_account(&self) -> Result<String> {
        Ok(self
            .accounts()
            .metadata()?
            // The store contract code signin-required depends on this text (contract.rs `classify`).
            .context("Connect Epic Games in Accounts first")?
            .account)
    }
    /// The versions Epic holds, oldest first.
    pub(crate) async fn list_remote(&self, app: &str) -> Result<Vec<String>> {
        let output = self
            .command_within(
                vec!["list-saves".into(), app.into()],
                None,
                true,
                TRANSFER_LIMIT,
            )
            .await?;
        Ok(manifests(&output))
    }
    /// `sync-saves` in one forced direction with a private folder of MyGS as the save path;
    /// never interactive. A download is the save uploaded last (`cloud_read`).
    pub(crate) async fn transfer_saves(&self, app: &str, path: &Path, upload: bool) -> Result<()> {
        let mut args: Vec<String> = vec![
            "sync-saves".into(),
            app.into(),
            "-y".into(),
            "--save-path".into(),
            path.to_string_lossy().into(),
        ];
        args.extend(if upload {
            ["--skip-download".into(), "--force-upload".into()]
        } else {
            ["--skip-upload".into(), "--force-download".into()]
        });
        self.command_within(args, None, false, TRANSFER_LIMIT)
            .await
            .map(|_| ())
    }
    /// Both sides and the decision over them. `read` downloads Epic's newest save when nothing
    /// proves what it holds; without it nothing is transferred and the answer may be a guess.
    async fn compare(
        &self,
        folder: &SaveFolder,
        records: &RecordStore,
        read: bool,
    ) -> Result<Compared> {
        let account = self.cloud_account()?;
        let played = Placing::lock(self.root(), &folder.app)
            .await?
            .recover(Some(&folder.path))?;
        let stored = records.for_decision(RECORD_STORE, &account, &record_game_id(&folder.app))?;
        let listed = self.list_remote(&folder.app).await?;
        let newest = listed.last();
        // Legendary can print an error and still exit 0: no saves where this account's
        // record knows a version is a failed listing, never an emptied Epic.
        ensure!(
            newest.is_some()
                || !stored
                    .as_ref()
                    .is_some_and(|r| r.account == account && !r.remote_version.is_empty()),
            "Epic listed no saves"
        );
        let (local, local_saved) = local_files(folder)?;
        let held = local.is_empty()
            || stored
                .as_ref()
                .is_some_and(|r| r.account == account && r.proven && same(&r.files, &local));
        let attempts = Attempts::load(self.root(), &account, &folder.app)?;
        let unknown = newest.filter(|version| {
            !stored
                .as_ref()
                .is_some_and(|r| r.account == account && r.proven && r.remote_version == **version)
        });
        let mut ours = unknown.and_then(|version| attempts.find(version));
        let mut covered = listed.iter().rev().find(|v| attempts.foreign(v)).cloned();
        covered = covered.filter(|_| ours.is_some());
        let (mut copy, mut broken, mut own_copy) = (None, None, None);
        if let Some(version) = unknown.filter(|_| read) {
            if let Some(other) = &covered {
                // It is lost to view under this host's upload: the player is asked about it.
                // Saves that only went here are nowhere but in that upload.
                let lost =
                    ours.filter(|own| contains(&own.files, &local) && !same(&own.files, &local));
                let (found, own) = self
                    .read_named(folder, other, lost.map(|own| own.version.as_str()))
                    .await?;
                own_copy = own.filter(|own| lost.is_some_and(|lost| same(&lost.files, &own.all)));
                self.still_newest(folder, version).await?;
                if same(&found.all, &local) {
                    // Both devices uploaded the same.
                    covered = None;
                } else {
                    copy = Some(found);
                }
            } else {
                match (
                    self.read_version(folder, version, ours.is_some()).await?,
                    ours,
                ) {
                    (Ok(found), Some(own)) if !contains(&own.files, &found.all) => {
                        // Another device named its save by the same second.
                        ours = None;
                        copy = Some(found);
                    }
                    (Ok(found), Some(own)) if !same(&own.files, &found.all) => {
                        broken = Some(anyhow::anyhow!("Epic holds only part of the last upload"));
                    }
                    (Ok(found), _) => copy = Some(found),
                    (Err(error), Some(_)) => broken = Some(error),
                    (Err(error), None) => return Err(error),
                }
            }
        }
        let mut sides = sides(
            stored.as_ref(),
            local,
            local_saved,
            newest.map(String::as_str),
        );
        if let Some(files) = copy
            .as_ref()
            .map(|c| &c.files)
            .or(ours.map(|own| &own.files))
        {
            sides.remote = files.clone();
        }
        let record = match ours {
            Some(own) => Some(own_upload(
                stored.as_ref(),
                &folder.app,
                &account,
                &own.version,
                &own.files,
            )),
            // An unproven record may name files that never reached Epic. It counts only while
            // Epic holds just them.
            None => stored.filter(|r| {
                r.account != account
                    || r.proven
                    || copy.is_none()
                    || (r.remote_version == sides.remote_version && same(&r.files, &sides.remote))
            }),
        };
        let conflict = |saved: Option<u64>| {
            Decision::Conflict(ConflictFacts {
                local_saved,
                remote_saved: saved,
                local_bytes: sides.local.iter().map(|f| f.size).sum(),
                remote_bytes: copy.as_ref().map_or(0, RemoteCopy::bytes),
                remote_device: None,
                account_label: None,
            })
        };
        let decision = if let Some(other) = &covered {
            conflict(manifest_time(other))
        } else {
            let outside = copy
                .as_ref()
                .is_some_and(|copy| copy.differs_outside(folder));
            match decide(record.as_ref(), &sides, &account) {
                // Half of a download that could not be taken back is neither side's progress.
                Decision::Upload | Decision::Download if played && newest.is_some() => {
                    conflict(sides.remote_saved)
                }
                Decision::InSync if played && outside => conflict(sides.remote_saved),
                Decision::InSync if outside => Decision::Download,
                Decision::Upload if outside => conflict(sides.remote_saved),
                // Not proven to be there, so it goes again.
                Decision::InSync if ours.is_some() && copy.is_none() && !sides.local.is_empty() => {
                    Decision::Upload
                }
                decision => decision,
            }
        };
        // A broken upload is never taken from Epic.
        if let (Decision::Download, Some(error)) = (&decision, broken) {
            return Err(error);
        }
        Ok(Compared {
            account,
            record,
            sides,
            decision,
            copy,
            covered,
            listed,
            held,
            own: own_copy,
        })
    }
    /// Records that both sides hold `files`; `read`: they were read from Epic just now.
    fn confirm(
        &self,
        folder: &SaveFolder,
        records: &RecordStore,
        compared: &Compared,
        files: &[CloudFile],
        (direction, read): (Direction, bool),
    ) -> Result<()> {
        if compared.sides.remote_version.is_empty() {
            // Nothing on either side yet; there is no version to remember.
            return Ok(());
        }
        let sides = Sides {
            remote: files.to_vec(),
            ..compared.sides.clone()
        };
        let mut record = SyncRecord::confirmed(
            RECORD_STORE,
            &record_game(&folder.app),
            &compared.account,
            &sides,
            direction,
            compared.record.as_ref(),
        );
        record.proven |= read;
        records.confirm(&record_game_id(&folder.app), &record)?;
        if record.proven {
            Attempts::clear(self.root(), &compared.account, &folder.app)?;
        }
        Ok(())
    }
    /// Uploads this host's files and reads them back from Epic. False when Epic was not seen to
    /// hold exactly them: the record stays as it was and the upload pending.
    async fn upload(
        &self,
        folder: &SaveFolder,
        records: &RecordStore,
        mut compared: Compared,
    ) -> Result<bool> {
        let game = record_game_id(&folder.app);
        // What this host holds as its upload starts; a failed upload keeps it on the record.
        let local = std::mem::take(&mut compared.sides.local);
        if let Err(error) = records.note_exit(RECORD_STORE, &compared.account, &game, &local) {
            mygs_library::log::line("epic", &format!("cloud exit not recorded: {error:#}"));
        }
        if !holdable(&local) {
            // Nothing is sent until a file changes.
            mygs_library::log::line("epic", "cloud saves not uploaded: Epic cannot hold them");
            self.note_unproven(&folder.app)?;
            return Ok(false);
        }
        // Before anything leaves, so a stop at any point tries again and knows its own upload.
        self.note_pending_upload(&folder.app)?;
        let mut attempts = Attempts::load(self.root(), &compared.account, &folder.app)?;
        let (version, seconds) = attempts.begin(
            self.root(),
            (&compared.account, &folder.app),
            (&compared.listed, compared.covered.as_deref()),
            &local,
            compared.sides.local_saved,
        )?;
        {
            let staged = PrivateFolder::new(self.root(), &folder.app)?;
            stage(folder, &local, &staged.path, seconds)?;
            self.transfer_saves(&folder.app, &staged.path, true).await?;
        }
        if let Err(error) = self.prove(folder, &attempts, &version, &local).await {
            if self.stopped() {
                // Nothing is known against Epic's copy: the next try need not wait.
                return Err(error);
            }
            mygs_library::log::line(
                "epic",
                &format!("cloud saves uploaded, not proven: {error}"),
            );
            self.note_unproven(&folder.app)?;
            return Ok(false);
        }
        compared.sides.remote_version = version;
        self.confirm(
            folder,
            records,
            &compared,
            &local,
            (Direction::Upload, true),
        )?;
        Ok(true)
    }
    /// Epic's newest save is `version`, no other device uploaded meanwhile, and it holds
    /// exactly `files`.
    async fn prove(
        &self,
        folder: &SaveFolder,
        attempts: &Attempts,
        version: &str,
        files: &[CloudFile],
    ) -> Result<()> {
        let listed = self.list_remote(&folder.app).await?;
        ensure!(
            listed.last().is_some_and(|newest| newest == version),
            "Epic does not list it as the newest"
        );
        ensure!(
            !listed.iter().any(|v| attempts.foreign(v)),
            "another device uploaded at the same time"
        );
        let copy = self.read_version(folder, version, true).await??;
        ensure!(same(&copy.all, files), "Epic holds other files");
        Ok(())
    }
    /// Epic's side takes this host's place, after a backup, which is kept whatever the limits
    /// when the player chose (`answered`) or Epic does not hold what goes. False when it is a covered save that
    /// could not be proven as the newest again.
    async fn download(
        &self,
        folder: &SaveFolder,
        records: &RecordStore,
        mut compared: Compared,
        answered: bool,
        backup: &(dyn Fn(&Path, bool) -> Result<()> + Sync),
    ) -> Result<bool> {
        let version = &compared.sides.remote_version;
        if version.is_empty() {
            return Ok(true);
        }
        let copy = match compared.copy.take() {
            Some(copy) => copy,
            None => self.read_version(folder, version, false).await??,
        };
        if compared.covered.is_some() {
            // It goes up again below: never over a save the question did not know.
            let now = self.list_remote(&folder.app).await?;
            ensure!(now == compared.listed, "Epic's saves changed meanwhile");
        }
        if let Some(own) = &compared.own {
            // It can be downloaded no more once the other save is the newest.
            backup(&own.path, true)?;
        }
        let pinned = answered || !compared.held || copy.differs_outside(folder);
        backup(&folder.path, pinned)?;
        Placing::lock(self.root(), &folder.app)
            .await?
            .place(&copy, folder)?;
        let (local, saved) = local_files(folder)?;
        ensure!(
            same(&local, &copy.files) && !copy.differs_outside(folder),
            "The saves changed while they were written"
        );
        if compared.covered.is_some() {
            // The chosen save lies under this host's upload; as the newest every device gets it.
            (compared.sides.local, compared.sides.local_saved) = (local, saved);
            return self.upload(folder, records, compared).await;
        }
        let how = (Direction::Download, true);
        self.confirm(folder, records, &compared, &copy.files, how)?;
        Ok(true)
    }
    /// Both sides are equal: `compared` read it, or the record knew it.
    fn in_sync(
        &self,
        folder: &SaveFolder,
        records: &RecordStore,
        compared: &Compared,
    ) -> Result<()> {
        let how = (Direction::InSync, compared.copy.is_some());
        self.confirm(folder, records, compared, &compared.sides.local, how)
    }

    /// No play starts on saves a download left half in place, also without a sync before it and
    /// offline. Where that cannot be taken back, a start with the cloud asks the player.
    pub async fn settle_saves(&self, app: &str) -> Result<()> {
        self.settle_or_keep(app, None).await
    }
    /// `settle_saves` for a game that no longer syncs, so nobody is asked: what cannot be taken
    /// back is kept whole by `backup`, then the game may start. Without the backup it does not.
    pub async fn release_saves(&self, app: &str, backup: KeepSaves<'_>) -> Result<()> {
        self.settle_or_keep(app, Some(backup)).await
    }
    /// Whether a download into this game's saves runs or was left.
    pub(crate) fn half_placed(&self, app: &str) -> bool {
        crate::service::valid_app(app).is_ok() && Placing::left(self.root(), app)
    }
    async fn settle_or_keep(&self, app: &str, backup: Option<KeepSaves<'_>>) -> Result<()> {
        crate::service::valid_app(app)?;
        if !Placing::left(self.root(), app) {
            return Ok(());
        }
        let settled = async {
            let placing = Placing::lock(self.root(), app).await?;
            if !placing.recover(None)? {
                return Ok(());
            }
            let backup = backup.context("a download left these saves half in place")?;
            let folder = placing.folder()?;
            backup(&folder)?;
            placing.end(&folder)
        };
        settled.await.map_err(|error| sync_failed(&error))
    }

    /// Before play: one-sided changes sync without asking, identical sides do nothing, a
    /// two-sided change returns the shared conflict choice. `backup` keeps this host's
    /// saves before a download replaces them. False when Epic was not seen to hold this host's
    /// saves: they stay pending and the game may start.
    pub async fn sync_before_play(
        &self,
        folder: &SaveFolder,
        records: &RecordStore,
        choice: CloudChoice,
        backup: &(dyn Fn(&Path, bool) -> Result<()> + Sync),
    ) -> Result<bool> {
        if choice == CloudChoice::Local {
            self.settle_saves(&folder.app).await?;
            self.mark_played_offline(&folder.app, records)?;
            return Ok(false);
        }
        let backup = |path: &Path, pinned: bool| backup(path, pinned).context(NotKept);
        let mut asked = None;
        let steps = async {
            let mut compared = self.compare(folder, records, true).await?;
            let decision = compared.decision.clone();
            let live = matches!(decision, Decision::Conflict(_) | Decision::OtherAccount(_));
            if let Decision::Conflict(facts) | Decision::OtherAccount(facts) = &decision {
                let other = matches!(decision, Decision::OtherAccount(_));
                asked = Some((facts.clone(), other, compared.usable()));
            }
            let decision = match choice {
                // An answer applies only to the conflict still live (Steam does the same).
                CloudChoice::UseLocal | CloudChoice::UseRemote if !live => {
                    return Ok(Err(conflict_changed()));
                }
                CloudChoice::UseLocal => {
                    if !compared.usable() {
                        // Nothing here to use: the same question, without this answer.
                        return Ok(Err(match decision {
                            Decision::OtherAccount(facts) => conflict_choice(&facts, true, false),
                            Decision::Conflict(facts) => conflict_choice(&facts, false, false),
                            _ => conflict_changed(),
                        }));
                    }
                    // Epic's copy is kept before an upload replaces it.
                    for copy in compared.copy.iter().chain(&compared.own) {
                        backup(&copy.path, true)?;
                    }
                    match compared
                        .own
                        .take()
                        .filter(|_| compared.sides.local.is_empty())
                    {
                        // The saves of this host come back from its own upload.
                        Some(own) => {
                            compared.copy = Some(own);
                            Decision::Download
                        }
                        None => Decision::Upload,
                    }
                }
                CloudChoice::UseRemote => Decision::Download,
                _ => decision,
            };
            let mut confirmed = true;
            match decision {
                Decision::InSync => self.in_sync(folder, records, &compared)?,
                Decision::Upload => confirmed = self.upload(folder, records, compared).await?,
                Decision::Download => {
                    let answered = choice != CloudChoice::Sync;
                    confirmed = self
                        .download(folder, records, compared, answered, &backup)
                        .await?;
                }
                Decision::Conflict(facts) => {
                    return Ok(Err(conflict_choice(&facts, false, compared.usable())));
                }
                Decision::OtherAccount(facts) => {
                    return Ok(Err(conflict_choice(&facts, true, compared.usable())));
                }
            }
            if confirmed {
                self.clear_pending_upload(&folder.app)?;
                // The two sides are one again, so nothing of a stopped download matters.
                let placing = Placing::lock(self.root(), &folder.app).await?;
                placing.end(&folder.path)?;
            }
            Ok(Ok(confirmed))
        };
        // The player waits for all of it together.
        let result = tokio::time::timeout(self.cloud_limit(), steps)
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("Epic took too long")));
        result.map_err(|e: anyhow::Error| match (&asked, e.is::<NotKept>()) {
            (Some((facts, other, usable)), true) => not_kept(facts, *other, *usable, &e),
            _ => sync_failed(&e),
        })?
    }

    /// After the game exits: upload when only this host's saves changed. A remote change
    /// meanwhile waits for the next launch's decision. A failure is returned for the host
    /// to keep the upload pending.
    pub async fn sync_after_play(&self, folder: &SaveFolder, records: &RecordStore) -> Result<()> {
        self.upload_if_newer(folder, records).await.map(|_| ())
    }

    /// What the next sync would do, and the record that proves it when both sides are the same.
    /// Lists Epic's saves but transfers nothing.
    pub(crate) async fn cloud_decision(
        &self,
        folder: &SaveFolder,
        records: &RecordStore,
    ) -> Result<(Decision, Option<SyncRecord>)> {
        let compared = self.compare(folder, records, false).await?;
        let version = compared.sides.remote_version;
        let proven = compared.record.filter(|r| {
            compared.decision == Decision::InSync && r.proven && r.remote_version == version
        });
        Ok((compared.decision, proven))
    }

    /// Uploads when only this host's saves changed; returns the decision it acted on. An upload
    /// Epic was not seen to hold is an error.
    pub(crate) async fn upload_if_newer(
        &self,
        folder: &SaveFolder,
        records: &RecordStore,
    ) -> Result<Decision> {
        let compared = self.compare(folder, records, true).await?;
        let decision = compared.decision.clone();
        match &decision {
            Decision::Upload => {
                if !self.upload(folder, records, compared).await? {
                    return Err(Unproven {
                        wait: UNPROVEN_WAIT,
                    }
                    .into());
                }
            }
            Decision::InSync => self.in_sync(folder, records, &compared)?,
            _ => return Ok(decision),
        }
        self.clear_pending_upload(&folder.app)?;
        Ok(decision)
    }

    /// The library is readable and holds no installed copy of `app`: Legendary uploads nothing
    /// for it any more.
    pub fn gone(&self, app: &str) -> bool {
        crate::discover_cached_library(self.root()).is_ok_and(|library| {
            !library
                .games
                .iter()
                .any(|g| g.app_name == app && g.installed)
        })
    }
    fn pending_path(&self, app: &str) -> Result<PathBuf> {
        crate::service::valid_app(app)?;
        Ok(self
            .root()
            .join("cloud-pending")
            .join(format!("{app}.json")))
    }
    /// An upload after play failed: the host retries it as a job and the next launch of
    /// the game sends it first.
    pub fn note_pending_upload(&self, app: &str) -> Result<()> {
        // The wait after an unproven upload goes on.
        let mut pending = serde_json::json!({"version": 1, "app": app});
        if let Some(unproven) = self.unproven_since(app)? {
            pending["unproven"] = unproven.into();
        }
        self.write_pending(app, &pending)
    }
    fn unproven_since(&self, app: &str) -> Result<Option<u64>> {
        let pending: Option<Value> = read_json_limited(&self.pending_path(app)?, JSON_LIMIT)?;
        Ok(pending.and_then(|pending| pending["unproven"].as_u64()))
    }
    /// The same, for one Epic took and does not hold: the background waits a while.
    fn note_unproven(&self, app: &str) -> Result<()> {
        let now = crate::cloud_copy::now();
        self.write_pending(
            app,
            &serde_json::json!({"version": 1, "app": app, "unproven": now}),
        )
    }
    fn write_pending(&self, app: &str, pending: &Value) -> Result<()> {
        let path = self.pending_path(app)?;
        private_dir(path.parent().context("Invalid pending upload")?)?;
        write_json(&path, pending)
    }
    /// Drops a pending upload whose game no longer has cloud saves on this host.
    pub fn forget_pending_upload(&self, app: &str) -> Result<()> {
        self.clear_pending_upload(app)
    }
    fn clear_pending_upload(&self, app: &str) -> Result<()> {
        match std::fs::remove_file(self.pending_path(app)?) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }
    /// Games whose upload after play is still pending.
    pub fn pending_uploads(&self) -> Result<Vec<String>> {
        let entries = match std::fs::read_dir(self.root().join("cloud-pending")) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            entries => entries?,
        };
        let mut apps: Vec<String> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let app = name.strip_suffix(".json")?;
                crate::service::valid_app(app)
                    .is_ok()
                    .then(|| app.to_owned())
            })
            .collect();
        apps.sort();
        Ok(apps)
    }
    /// The job retry of a pending upload: the same decision as after play. Saves changed on
    /// another machine meanwhile are never overwritten; the owner chooses at the next Play.
    pub async fn retry_upload(&self, folder: &SaveFolder, records: &RecordStore) -> Result<()> {
        let unproven = self.unproven_since(&folder.app)?;
        let since = unproven.and_then(|at| crate::cloud_copy::now().checked_sub(at));
        if let Some(wait) = since.and_then(|since| UNPROVEN_WAIT.checked_sub(since))
            && wait > 0
        {
            return Err(Unproven { wait }.into());
        }
        match self.upload_if_newer(folder, records).await? {
            Decision::Conflict(facts) => Err(conflict_choice(&facts, false, true)),
            Decision::OtherAccount(facts) => Err(conflict_choice(&facts, true, true)),
            // Epic moved over a pending upload: it stays pending for Play, which downloads
            // with a backup.
            Decision::Download => Err(anyhow::anyhow!(
                // The store contract code cloud-conflict depends on this text (contract.rs `classify`).
                "cloud-action-required:{}",
                serde_json::json!({"code":"versions_diverged","state":"conflict","actions":["cloud-local"]})
            )),
            Decision::Upload | Decision::InSync => Ok(()),
        }
    }

    /// An offline launch played on this host's saves: the next online launch uploads them
    /// without asking when Epic's copy did not change meanwhile.
    pub fn mark_played_offline(&self, app: &str, records: &RecordStore) -> Result<()> {
        let account = self.cloud_account()?;
        records.mark_local_newer(RECORD_STORE, &account, &record_game_id(app))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_names_order_by_time() {
        let output = b"Save games:\n- Fixture (\"fixture\")\n + 2026.11.12-10.00.00.manifest\n + 2026.11.13-09.00.05.manifest\n + 2026.13.99-xx.manifest\n";
        assert_eq!(
            manifests(output),
            [
                "2026.11.12-10.00.00.manifest",
                "2026.11.13-09.00.05.manifest"
            ]
        );
        assert!(manifests(b"Save games:\n").is_empty());
        assert_eq!(
            manifest_time("2026.11.12-10.00.00.manifest"),
            Some(1_794_477_600)
        );
    }

    #[test]
    fn an_unchanged_remote_version_stands_for_the_confirmed_files() {
        let file = |n: &str| CloudFile {
            name: n.into(),
            size: 1,
            sha1: "a".repeat(40),
        };
        let unchanged = Sides {
            remote_version: "2026.11.12-10.00.00.manifest".into(),
            local: vec![file("a")],
            remote: vec![file("a")],
            ..Sides::default()
        };
        let record = SyncRecord::confirmed(
            RECORD_STORE,
            "epicgames:g",
            "me",
            &unchanged,
            Direction::Download,
            None,
        );
        let at = |version: Option<&str>, local: &str| {
            decide(
                Some(&record),
                &sides(Some(&record), vec![file(local)], None, version),
                "me",
            )
        };
        let version = Some("2026.11.12-10.00.00.manifest");
        let newer = Some("2026.11.13-10.00.00.manifest");
        assert_eq!(at(version, "a"), Decision::InSync);
        assert_eq!(at(version, "b"), Decision::Upload);
        assert_eq!(at(newer, "a"), Decision::Download);
        assert!(matches!(at(newer, "b"), Decision::Conflict(_)));
        // Without a record: one empty side takes the other, two present sides conflict.
        let first =
            |local: Vec<CloudFile>, version| decide(None, &sides(None, local, None, version), "me");
        assert_eq!(first(vec![], newer), Decision::Download);
        assert_eq!(first(vec![file("a")], None), Decision::Upload);
        assert!(matches!(
            first(vec![file("a")], newer),
            Decision::Conflict(_)
        ));
        assert_eq!(first(vec![], None), Decision::InSync);
        // No saves here restores from Epic, whether or not its version moved; it never
        // uploads an empty folder. Nothing on either side stays in sync.
        let emptied = |version| {
            decide(
                Some(&record),
                &sides(Some(&record), vec![], None, version),
                "me",
            )
        };
        assert_eq!(emptied(version), Decision::Download);
        assert_eq!(emptied(newer), Decision::Download);
        assert_eq!(emptied(None), Decision::InSync);
        // The placeholder of an unlisted remote version is never held by this host and
        // holds nothing of it: more files here, or a file named like it, still ask.
        let named = |sha1: &str| CloudFile {
            name: "2026.11.13-10.00.00.manifest".into(),
            size: 0,
            sha1: sha1.into(),
        };
        for local in [
            vec![file("a"), file("b")],
            vec![file("a"), named("")],
            // A local file always has a hash, even one named like the remote version.
            vec![named(&"0".repeat(40))],
        ] {
            assert!(matches!(first(local.clone(), newer), Decision::Conflict(_)));
            let changed = decide(
                Some(&record),
                &sides(Some(&record), local, None, newer),
                "me",
            );
            assert!(matches!(changed, Decision::Conflict(_)));
        }
        // The exit files of a session never stand for an unlisted remote version.
        let mut pending = record.clone();
        pending.exit = Some(Exit::now(&[file("b")], false));
        assert!(matches!(
            decide(
                Some(&pending),
                &sides(Some(&pending), vec![file("b")], None, newer),
                "me"
            ),
            Decision::Conflict(_)
        ));
    }

    #[test]
    fn path_variables_resolve_inside_the_recorded_prefix() {
        let user = Path::new("/p/pfx/drive_c/users/steamuser");
        let install = Path::new("/games/Tomb");
        let resolve = |t: &str| resolve(t, Some(install), user, "abc123");
        assert_eq!(
            resolve("{UserDir}/Rise of the Tomb Raider/{EpicID}/").unwrap(),
            user.join("Documents/Rise of the Tomb Raider/abc123")
        );
        assert_eq!(
            resolve("{AppData}\\Game\\Saved").unwrap(),
            user.join("AppData/Local/Game/Saved")
        );
        assert_eq!(
            resolve("{usersavedgames}/G").unwrap(),
            user.join("Saved Games/G")
        );
        assert_eq!(resolve("{UserProfile}/x").unwrap(), user.join("x"));
        assert_eq!(
            resolve("{InstallDir}/Saves").unwrap(),
            install.join("Saves")
        );
        for bad in [
            "{UserDir}/../../etc",
            "/etc/passwd",
            "C:/Saves",
            "{Unknown}/x",
            "{UserDir}/{InstallDir}",
        ] {
            assert!(resolve(bad).is_err(), "{bad}");
        }
        assert!(super::resolve("{EpicID}", Some(install), user, "../x").is_err());
        // The game is gone: only saves in its folder cannot be found any more.
        let gone = |t: &str| super::resolve(t, None, user, "abc123");
        assert_eq!(gone("{UserDir}/G").unwrap(), user.join("Documents/G"));
        assert!(gone("{InstallDir}/Saves").is_err());
    }

    #[test]
    fn filters_match_like_legendary() {
        let metadata = serde_json::json!({"metadata":{"customAttributes":{
            "CloudSaveFolder":{"value":"{UserDir}/G"},
            "CloudIncludeList":{"value":"*.sav,profile/,notes.txt"},
            "CloudExcludeList":{"value":"*backup*"}}}});
        let folder = SaveFolder {
            app: "g".into(),
            path: "/x".into(),
            include: filters(&metadata, "CloudIncludeList"),
            exclude: filters(&metadata, "CloudExcludeList"),
        };
        assert!(folder.synced("slot1.sav"));
        assert!(folder.synced("deep/slot1.sav"));
        assert!(folder.synced("profile/a.cfg"));
        assert!(folder.synced("my-notes.txt"));
        assert!(!folder.synced("config.ini"));
        assert!(!folder.synced("slot1-backup.sav"));
        let all = SaveFolder {
            include: vec![],
            exclude: vec![],
            ..folder
        };
        assert!(all.synced("anything"));
    }
}
