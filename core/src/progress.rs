//! One progress location per game and player. Launch routes
//! only read it.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

pub const OWNER: &str = "owner";
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeRoots {
    pub home: PathBuf,
    pub config: PathBuf,
    pub data: PathBuf,
    pub cache: PathBuf,
}
impl HomeRoots {
    pub fn for_home(home: PathBuf) -> Self {
        Self {
            config: home.join(".config"),
            data: home.join(".local/share"),
            cache: home.join(".cache"),
            home,
        }
    }
    fn validate(&self) -> Result<()> {
        for path in [&self.home, &self.config, &self.data, &self.cache] {
            safe_path(path)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Location {
    /// The store's own prefix for the game (a store client's compatibility data), by store id.
    StorePrefix {
        store: String,
        prefix: PathBuf,
    },
    MygsEnvironment {
        #[serde(rename = "environmentId")]
        environment_id: String,
    },
    /// A plain Wine or Proton prefix outside a store client's and MyGS environments (the game's own).
    Prefix {
        prefix: PathBuf,
    },
    Home(HomeRoots),
}
impl Location {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::StorePrefix { .. } => "store_prefix",
            Self::MygsEnvironment { .. } => "mygs_environment",
            Self::Prefix { .. } => "prefix",
            Self::Home(_) => "home",
        }
    }
    fn validate(&self) -> Result<()> {
        match self {
            Self::StorePrefix { store, prefix } => {
                ensure!(
                    !store.is_empty()
                        && store.len() <= 32
                        && store
                            .bytes()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'),
                    "Invalid progress store"
                );
                safe_path(prefix)
            }
            Self::Prefix { prefix } => safe_path(prefix),
            Self::MygsEnvironment { environment_id } => {
                ensure!(
                    !environment_id.is_empty()
                        && environment_id.len() < 100
                        && environment_id != "."
                        && environment_id != ".."
                        && environment_id
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
                    "Invalid progress environment"
                );
                Ok(())
            }
            Self::Home(roots) => roots.validate(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Established {
    Install,
    FirstLaunch,
    Migration,
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeptAs {
    /// Kept untouched as a backup of the old copy.
    Backup,
    /// Still the source of a copy that has not been verified yet.
    Source,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Previous {
    #[serde(flatten)]
    pub location: Location,
    pub kept_as: KeptAs,
    pub at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChoiceReason {
    DifferingCopies,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Side {
    pub label: String,
    pub location: Location,
    pub newest: u64,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingChoice {
    pub reason: ChoiceReason,
    pub sides: Vec<Side>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Record {
    pub version: u32,
    pub game: String,
    pub player: String,
    pub generation: u64,
    pub updated: u64,
    pub location: Location,
    pub established: Established,
    #[serde(default)]
    pub first_standalone_backup: Option<String>,
    #[serde(default)]
    pub proton_version: Option<String>,
    #[serde(default)]
    pub previous: Vec<Previous>,
    #[serde(default)]
    pub pending_choice: Option<PendingChoice>,
}
impl Record {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.version == VERSION,
            "Unsupported progress record version"
        );
        ensure!(
            !self.game.is_empty()
                && self.game.len() <= 256
                && !self.game.chars().any(char::is_control),
            "Invalid progress game"
        );
        valid_name(&self.player)?;
        self.location.validate()?;
        ensure!(
            self.previous.len() <= 32,
            "Too many previous progress locations"
        );
        for previous in &self.previous {
            previous.location.validate()?;
        }
        if let Some(choice) = &self.pending_choice {
            ensure!(choice.sides.len() == 2, "A progress choice has two sides");
            for side in &choice.sides {
                side.location.validate()?;
                ensure!(
                    !side.label.is_empty() && side.label.len() <= 64,
                    "Invalid progress choice label"
                );
            }
        }
        Ok(())
    }
}

fn safe_path(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute()
            && path.as_os_str().len() <= 4096
            && !path.as_os_str().as_encoded_bytes().contains(&0)
            && path
                .components()
                .all(|c| !matches!(c, Component::ParentDir | Component::CurDir)),
        "Invalid progress location path"
    );
    Ok(())
}
fn valid_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 128
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
        "Invalid progress record name"
    );
    Ok(())
}
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Proton's only user directory (`steamuser`, Proton's fixed Windows user) inside a store
/// client's `compatdata/<app>` directory or a MyGS environment prefix (which is itself the
/// `pfx` directory).
pub fn user_data_subtree(prefix: &Path) -> PathBuf {
    let pfx = prefix.join("pfx");
    let real_pfx = std::fs::symlink_metadata(&pfx).is_ok_and(|m| m.is_dir());
    if real_pfx || !prefix.join("drive_c").is_dir() {
        pfx.join("drive_c/users/steamuser")
    } else {
        // MyGS environments link `pfx` to themselves; never walk through that link.
        prefix.join("drive_c/users/steamuser")
    }
}

/// Why the saves of a Windows setup could not be kept or removed, for the player. In an error's
/// chain (`downcast_ref`); it names no path, since paired devices get it too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavesRefused {
    /// A game, an installer or a tool change holds the setup.
    InUse,
    /// A folder on the way to the saves is a link, which is not followed.
    LinkedFolder,
    /// A folder or file cannot be read, moved or removed; the I/O error is the cause.
    Unreadable,
}
impl std::fmt::Display for SavesRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InUse => "Environment is in use",
            Self::LinkedFolder => "A link is not followed",
            Self::Unreadable => "The files of the environment cannot be read or changed",
        })
    }
}
impl std::error::Error for SavesRefused {}
impl SavesRefused {
    /// An error for `meta`, which is not the real folder it should be.
    pub fn no_folder(meta: &std::fs::Metadata, text: &'static str) -> anyhow::Error {
        if meta.file_type().is_symlink() {
            anyhow::Error::new(Self::LinkedFolder).context(text)
        } else {
            anyhow::anyhow!(text)
        }
    }
}

/// The user folder a link in `drive_c/users` stands for. umu links the login name to
/// `steamuser`, or `steamuser` to the login name, in every prefix it sets up. `None` when
/// `path` is no link, or leads to anything but a real folder beside it.
pub fn linked_user(path: &Path) -> Option<PathBuf> {
    let target = std::fs::read_link(path).ok()?;
    let mut parts = target.components();
    let (Some(std::path::Component::Normal(name)), None) = (parts.next(), parts.next()) else {
        return None;
    };
    let folder = path.with_file_name(name);
    let real = std::fs::symlink_metadata(&folder).is_ok_and(|meta| meta.is_dir());
    (real && name != "Public").then_some(folder)
}

/// Every player's folder in `users`, a prefix's `drive_c/users`: Proton has only `steamuser`,
/// plain Wine names it after the login. `Public` is no player's. None when the prefix has no
/// `users` yet; a link other than umu's ([`linked_user`]), a file in a folder's place or a
/// folder that cannot be read is an error, never "no saves".
pub fn user_folders(users: &Path) -> Result<Vec<PathBuf>> {
    let real = |path: &Path| -> Result<bool> {
        match std::fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error).context("A save folder cannot be read"),
            Ok(meta) if meta.is_dir() => Ok(true),
            Ok(meta) => Err(SavesRefused::no_folder(
                &meta,
                "A save folder is a link or a file",
            )),
        }
    };
    let drive = users.parent().context("Invalid user folders")?;
    if !real(drive)? || !real(users)? {
        return Ok(vec![]);
    }
    let mut found = vec![];
    for entry in std::fs::read_dir(users).context("A save folder cannot be read")? {
        let entry = entry?;
        let path = entry.path();
        // A file directly in `users` is no user folder.
        if entry.file_name() == "Public"
            || entry.file_type()?.is_file()
            || linked_user(&path).is_some()
        {
            continue;
        }
        real(&path)?;
        std::fs::read_dir(&path).context("A save folder cannot be read")?;
        found.push(path);
    }
    found.sort();
    Ok(found)
}

/// Atomic 0600 write into a private 0700 directory (temporary file, fsync, rename,
/// directory fsync).
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::{io::Write, os::unix::fs::PermissionsExt};
    let parent = path.parent().context("Record has no directory")?;
    Store::private_directory(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    std::fs::File::open(parent)?.sync_all()?;
    Ok(())
}

pub struct Store {
    root: PathBuf,
}
impl Store {
    /// `$XDG_CONFIG_HOME/mygs/progress` (default `~/.config/mygs/progress`).
    pub fn from_home() -> Result<Self> {
        Ok(Self::at(
            crate::layout::config(crate::home::get().config()?).join("progress"),
        ))
    }
    pub fn at(root: PathBuf) -> Self {
        Self { root }
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    fn path(&self, game_id: &str, player: &str) -> Result<PathBuf> {
        valid_name(game_id)?;
        valid_name(player)?;
        Ok(self.root.join(player).join(format!("{game_id}.json")))
    }
    fn read(path: &Path) -> Result<Option<Record>> {
        match std::fs::symlink_metadata(path) {
            Ok(meta) => ensure!(
                meta.is_file() && !meta.file_type().is_symlink(),
                "Progress record is not a regular file"
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let bytes = crate::read_limited(path).context("Progress record is unreadable")?;
        let record: Record =
            serde_json::from_slice(&bytes).context("Progress record is invalid")?;
        record.validate()?;
        Ok(Some(record))
    }
    pub fn get(&self, game_id: &str, player: &str) -> Result<Option<Record>> {
        Self::read(&self.path(game_id, player)?)
    }
    /// The owner's recorded location, the shape a store's progress reader reads.
    pub fn location(&self, game_id: &str) -> Result<Option<Location>> {
        Ok(self.get(game_id, OWNER)?.map(|record| record.location))
    }
    /// Every record of a player, for the Storage overview.
    pub fn list(&self, player: &str) -> Result<Vec<(String, Record)>> {
        valid_name(player)?;
        let mut result = vec![];
        let directory = self.root.join(player);
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(result),
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            let path = entry?.path();
            let Some(id) = path
                .file_stem()
                .filter(|_| path.extension().is_some_and(|x| x == "json"))
                .and_then(|s| s.to_str())
            else {
                continue;
            };
            if let Some(record) = Self::read(&path)? {
                result.push((id.to_owned(), record));
            }
        }
        result.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(result)
    }
    /// Create when absent; returns the existing record unchanged otherwise.
    pub fn establish(
        &self,
        game_id: &str,
        game: &str,
        player: &str,
        location: Location,
        how: Established,
    ) -> Result<Record> {
        let path = self.path(game_id, player)?;
        let _lock = self.lock()?;
        if let Some(existing) = Self::read(&path)? {
            return Ok(existing);
        }
        let record = Record {
            version: VERSION,
            game: game.into(),
            player: player.into(),
            generation: 1,
            updated: now(),
            location,
            established: how,
            first_standalone_backup: None,
            proton_version: None,
            previous: vec![],
            pending_choice: None,
        };
        record.validate()?;
        self.write(&path, &record)?;
        Ok(record)
    }
    /// Rewrites a location that was recorded wrongly while the files never left it (no
    /// previous copy, no backup: nothing moved).
    pub fn correct(&self, game_id: &str, player: &str, location: Location) -> Result<Record> {
        self.update(game_id, player, |record| record.location = location)
    }
    /// Records the first standalone backup or the Proton version that last ran the prefix.
    pub fn annotate(
        &self,
        game_id: &str,
        player: &str,
        first_standalone_backup: Option<String>,
        proton_version: Option<String>,
    ) -> Result<Record> {
        self.update(game_id, player, |record| {
            if first_standalone_backup.is_some() {
                record.first_standalone_backup = first_standalone_backup;
            }
            if proton_version.is_some() {
                record.proton_version = proton_version;
            }
        })
    }
    fn update(
        &self,
        game_id: &str,
        player: &str,
        change: impl FnOnce(&mut Record),
    ) -> Result<Record> {
        let path = self.path(game_id, player)?;
        let _lock = self.lock()?;
        let mut record = Self::read(&path)?.context("Progress record is missing")?;
        change(&mut record);
        record.generation = record
            .generation
            .checked_add(1)
            .context("Progress generation overflow")?;
        record.updated = now();
        record.validate()?;
        self.write(&path, &record)?;
        Ok(record)
    }
    pub(crate) fn private_directory(path: &Path) -> Result<()> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        safe_path(path)?;
        std::fs::create_dir_all(path)?;
        let meta = std::fs::symlink_metadata(path)?;
        ensure!(
            meta.is_dir()
                && !meta.file_type().is_symlink()
                && meta.uid() == unsafe { libc::geteuid() },
            "Progress directory is not private"
        );
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        Ok(())
    }
    fn lock(&self) -> Result<crate::exclusive_lock::ExclusiveLock> {
        use std::os::unix::fs::OpenOptionsExt;
        Self::private_directory(&self.root)?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(self.root.join(".lock"))?;
        crate::exclusive_lock::ExclusiveLock::new(file)
            .ok()
            .context("Progress records are busy")
    }
    fn write(&self, path: &Path, record: &Record) -> Result<()> {
        write_private(path, &serde_json::to_vec_pretty(record)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn prefix(path: &str) -> Location {
        Location::StorePrefix {
            store: "store-a".into(),
            prefix: path.into(),
        }
    }

    #[test]
    fn a_store_prefix_names_a_plain_store_id() {
        let bad = Location::StorePrefix {
            store: "../x".into(),
            prefix: "/s".into(),
        };
        assert!(bad.validate().is_err());
    }

    #[test]
    fn records_round_trip_in_the_documented_format() {
        let record = Record {
            version: 1,
            game: "store-a:268910".into(),
            player: OWNER.into(),
            generation: 3,
            updated: 1762950000,
            location: prefix("/s/compatdata/268910"),
            established: Established::Migration,
            first_standalone_backup: Some("b-1".into()),
            proton_version: Some("GE-Proton10-25".into()),
            previous: vec![Previous {
                location: Location::MygsEnvironment {
                    environment_id: "env-268910".into(),
                },
                kept_as: KeptAs::Backup,
                at: 1762950000,
            }],
            pending_choice: Some(PendingChoice {
                reason: ChoiceReason::DifferingCopies,
                sides: vec![
                    Side {
                        label: "Store".into(),
                        location: prefix("/s/compatdata/268910"),
                        newest: 1,
                        bytes: 2,
                        files: 3,
                    },
                    Side {
                        label: "MyGS".into(),
                        location: Location::Home(HomeRoots::for_home("/h".into())),
                        newest: 1,
                        bytes: 2,
                        files: 3,
                    },
                ],
            }),
        };
        let value = serde_json::to_value(&record).unwrap();
        assert_eq!(value["location"]["kind"], "store_prefix");
        assert_eq!(value["location"]["store"], "store-a");
        assert_eq!(value["previous"][0]["environmentId"], "env-268910");
        assert_eq!(value["previous"][0]["keptAs"], "backup");
        assert_eq!(value["firstStandaloneBackup"], "b-1");
        assert_eq!(value["pendingChoice"]["reason"], "differing_copies");
        assert_eq!(
            value["pendingChoice"]["sides"][1]["location"]["kind"],
            "home"
        );
        assert_eq!(
            value["pendingChoice"]["sides"][1]["location"]["config"],
            "/h/.config"
        );
        assert_eq!(serde_json::from_value::<Record>(value).unwrap(), record);
    }

    #[test]
    fn establish_never_overwrites_and_files_are_private() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path().join("progress"));
        let first = store
            .establish(
                "g1",
                "store-a:1",
                OWNER,
                prefix("/a"),
                Established::FirstLaunch,
            )
            .unwrap();
        let again = store
            .establish("g1", "store-a:1", OWNER, prefix("/b"), Established::Install)
            .unwrap();
        assert_eq!(first, again);
        assert_eq!(
            store.get("g1", OWNER).unwrap().unwrap().location,
            prefix("/a")
        );
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir.path().join("progress")), 0o700);
        assert_eq!(mode(&dir.path().join("progress/owner")), 0o700);
        assert_eq!(mode(&dir.path().join("progress/owner/g1.json")), 0o600);
        assert!(store.get("missing", OWNER).unwrap().is_none());
        assert_eq!(store.list(OWNER).unwrap().len(), 1);
    }

    #[test]
    fn corrupt_or_linked_record_is_an_error_never_a_default() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path().to_path_buf());
        std::fs::create_dir_all(dir.path().join("owner")).unwrap();
        std::fs::write(dir.path().join("owner/g.json"), b"{not json").unwrap();
        assert!(store.get("g", OWNER).is_err());
        assert!(
            store
                .establish("g", "store-a:1", OWNER, prefix("/a"), Established::Install)
                .is_err()
        );
        std::fs::write(dir.path().join("target.json"), b"{}").unwrap();
        std::os::unix::fs::symlink(
            dir.path().join("target.json"),
            dir.path().join("owner/l.json"),
        )
        .unwrap();
        assert!(store.get("l", OWNER).is_err());
        assert!(store.get("../x", OWNER).is_err());
        assert!(
            store
                .establish(
                    "r",
                    "store-a:1",
                    OWNER,
                    prefix("relative"),
                    Established::Install
                )
                .is_err()
        );
    }

    #[test]
    fn location_reads_the_owner_record_for_route_selection() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path().to_path_buf());
        assert_eq!(store.location("g").unwrap(), None);
        store
            .establish("g", "store-a:1", OWNER, prefix("/a"), Established::Install)
            .unwrap();
        assert_eq!(store.location("g").unwrap(), Some(prefix("/a")));
        let own = Location::Prefix {
            prefix: "/p".into(),
        };
        assert_eq!(
            serde_json::to_value(&own).unwrap(),
            serde_json::json!({"kind": "prefix", "prefix": "/p"})
        );
        let corrected = store.correct("g", OWNER, own.clone()).unwrap();
        assert_eq!((corrected.location, corrected.previous), (own, vec![]));
        std::fs::write(dir.path().join("owner/bad.json"), b"{").unwrap();
        assert!(store.location("bad").is_err());
    }

    #[test]
    fn user_data_subtree_handles_compatdata_and_environment_prefixes() {
        let dir = tempfile::tempdir().unwrap();
        let compat = dir.path().join("compatdata/1");
        std::fs::create_dir_all(compat.join("pfx/drive_c")).unwrap();
        assert_eq!(
            user_data_subtree(&compat),
            compat.join("pfx/drive_c/users/steamuser")
        );
        let environment = dir.path().join("env/prefix");
        std::fs::create_dir_all(environment.join("drive_c")).unwrap();
        std::os::unix::fs::symlink(".", environment.join("pfx")).unwrap();
        assert_eq!(
            user_data_subtree(&environment),
            environment.join("drive_c/users/steamuser")
        );
    }
}
