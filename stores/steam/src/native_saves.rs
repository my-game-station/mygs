//! Explicit per-game native save mappings. Migration never guesses a game's save paths.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Component, Path, PathBuf},
};
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NativeBackend {
    Hybrid,
    Standalone,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeRoots {
    pub home: PathBuf,
    pub config: PathBuf,
    pub data: PathBuf,
    pub cache: PathBuf,
}
impl NativeRoots {
    pub fn for_home(home: PathBuf) -> Self {
        Self {
            config: home.join(".config"),
            data: home.join(".local/share"),
            cache: home.join(".cache"),
            home,
        }
    }
    pub fn current() -> Result<Self> {
        let dirs = mygs_library::home::get();
        let roots = Self {
            home: dirs.home.clone().context("Native game home unavailable")?,
            config: dirs.config()?.to_path_buf(),
            data: dirs.data()?.to_path_buf(),
            cache: dirs.cache()?.to_path_buf(),
        };
        roots.validate()?;
        Ok(roots)
    }
    /// The progress record's form of these roots.
    pub fn into_progress(self) -> mygs_library::progress::HomeRoots {
        mygs_library::progress::HomeRoots {
            home: self.home,
            config: self.config,
            data: self.data,
            cache: self.cache,
        }
    }
    fn validate(&self) -> Result<()> {
        for path in [&self.home, &self.config, &self.data, &self.cache] {
            ensure!(
                path.is_absolute()
                    && path.as_os_str().len() <= 4096
                    && !path
                        .components()
                        .any(|part| matches!(part, Component::ParentDir | Component::CurDir)),
                "Invalid native save root"
            );
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SaveRoot {
    Home,
    Config,
    Data,
    Cache,
}
impl NativeRoots {
    pub fn path(&self, root: SaveRoot) -> &Path {
        match root {
            SaveRoot::Home => &self.home,
            SaveRoot::Config => &self.config,
            SaveRoot::Data => &self.data,
            SaveRoot::Cache => &self.cache,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveDirectory {
    pub root: SaveRoot,
    pub relative: PathBuf,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeBinding {
    pub backend: NativeBackend,
    pub roots: NativeRoots,
    #[serde(default)]
    pub directories: Vec<SaveDirectory>,
    #[serde(default)]
    pub accepted_migration: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    version: u32,
    #[serde(default)]
    generation: u64,
    accounts: BTreeMap<String, NativeBinding>,
}
fn valid_account(account: &str) -> Result<()> {
    ensure!(
        account.len() == 17 && account.bytes().all(|byte| byte.is_ascii_digit()),
        "Verified Steam account unavailable"
    );
    Ok(())
}
fn folder(root: &Path) -> PathBuf {
    root.join("native-save-mappings")
}
fn record_path(root: &Path, app: &str) -> Result<PathBuf> {
    crate::valid_app(app)?;
    Ok(folder(root).join(format!("{app}.json")))
}
fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        file.metadata()?.is_file() && file.metadata()?.len() <= 1024 * 1024,
        "Native save mapping is invalid"
    );
    let mut bytes = Vec::new();
    file.take(1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 1024 * 1024,
        "Native save mapping is too large"
    );
    Ok(Some(bytes))
}
fn parse(bytes: &[u8]) -> Result<Record> {
    let record: Record = serde_json::from_slice(bytes).context("Native save mapping is invalid")?;
    ensure!(record.version == 2, "Native save mapping is invalid");
    Ok(record)
}
fn lock(root: &Path) -> Result<mygs_library::exclusive_lock::ExclusiveLock> {
    let dir = folder(root);
    ensure!(
        dir.is_absolute() && !dir.is_symlink(),
        "Native save mapping directory is invalid"
    );
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir.join(".lock"))?;
    mygs_library::exclusive_lock::ExclusiveLock::new(lock)
        .map_err(|_| crate::contract::busy_error("Native save mappings are busy"))
}
fn write_record(path: &Path, record: &Record) -> Result<()> {
    let parent = path.parent().unwrap();
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(&serde_json::to_vec(record)?)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}
/// Bind only the account verified by the selected playing backend, not catalogue identity.
pub fn bind(
    root: &Path,
    app: &str,
    account: &str,
    backend: NativeBackend,
    roots: &NativeRoots,
) -> Result<()> {
    valid_account(account)?;
    roots.validate()?;
    let path = record_path(root, app)?;
    let _lock = lock(root)?;
    let bytes = read_bytes(&path)?;
    let mut record = bytes.as_deref().map(parse).transpose()?.unwrap_or(Record {
        version: 2,
        generation: 0,
        accounts: BTreeMap::new(),
    });
    if let Some(previous) = record.accounts.get(account) {
        ensure!(
            previous.backend == backend && previous.roots == *roots,
            "Native save location changed. Review native save migration in Game options or use the previous launch mode; MyGS has not moved progress"
        );
    } else {
        record.accounts.insert(
            account.into(),
            NativeBinding {
                backend,
                roots: roots.clone(),
                directories: vec![],
                accepted_migration: false,
            },
        );
    }
    record.generation = record
        .generation
        .checked_add(1)
        .context("Native mapping generation is invalid")?;
    write_record(&path, &record)
}
pub fn inspect(root: &Path, app: &str, account: &str) -> Result<Option<NativeBinding>> {
    valid_account(account)?;
    read_bytes(&record_path(root, app)?)?
        .as_deref()
        .map(parse)
        .transpose()
        .map(|record| record.and_then(|record| record.accounts.get(account).cloned()))
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryPreview {
    pub mapping: SaveDirectory,
    pub source: PathBuf,
    pub destination: PathBuf,
    pub bytes: u64,
    pub files: Vec<PathBuf>,
    pub reuse_existing: bool,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationSummary {
    pub app_id: String,
    pub steam_id: String,
    pub previous: NativeBinding,
    pub target: NativeBinding,
    pub directories: Vec<DirectoryPreview>,
    pub bytes: u64,
    pub copy_bytes: u64,
    pub scope: String,
}
pub struct MigrationPreview {
    pub summary: MigrationSummary,
    source_record: Vec<u8>,
    snapshots: Vec<mygs_runners::DirectorySnapshot>,
}
fn checked_relative(path: &Path) -> Result<()> {
    ensure!(
        !path.as_os_str().is_empty()
            && path.as_os_str().len() <= 1024
            && path
                .components()
                .all(|part| matches!(part, Component::Normal(_))),
        "Choose a relative game save directory, not a whole root or parent path"
    );
    Ok(())
}
fn safe_chain(path: &Path, create: bool) -> Result<()> {
    if create {
        mygs_runners::create_directory_no_symlinks(path)?;
        return Ok(());
    }
    ensure!(path.is_absolute(), "Save location must be absolute");
    let mut part = PathBuf::from("/");
    for component in path.components().skip(1) {
        ensure!(
            matches!(component, Component::Normal(_)),
            "Invalid save location"
        );
        part.push(component);
        match fs::symlink_metadata(&part) {
            Ok(meta) => ensure!(
                meta.is_dir() && !meta.file_type().is_symlink(),
                "Save location traverses a link or non-directory"
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && create => {
                fs::create_dir(&part)?;
                fs::set_permissions(&part, fs::Permissions::from_mode(0o700))?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}
fn existing(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.is_dir() && !meta.file_type().is_symlink(),
                "Destination is not an independent save directory"
            );
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}
fn free_space(path: &Path) -> Result<u64> {
    let ancestor = path
        .ancestors()
        .find(|part| part.exists())
        .context("Save destination unavailable")?;
    let path = std::ffi::CString::new(ancestor.as_os_str().as_encoded_bytes())?;
    let mut value = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    ensure!(
        unsafe { libc::statvfs(path.as_ptr(), value.as_mut_ptr()) } == 0,
        "Cannot inspect save storage"
    );
    let value = unsafe { value.assume_init() };
    Ok(value.f_bavail.saturating_mul(value.f_frsize))
}
/// User-selected mappings are exact directory roots, never whole HOME or an inferred game name.
pub fn preview_migration(
    root: &Path,
    app: &str,
    account: &str,
    target: NativeBinding,
    directories: Vec<SaveDirectory>,
    cancelled: &dyn Fn() -> bool,
) -> Result<MigrationPreview> {
    valid_account(account)?;
    target.roots.validate()?;
    ensure!(
        !directories.is_empty() && directories.len() <= 16,
        "Choose one to sixteen known game save directories"
    );
    let source_record = read_bytes(&record_path(root, app)?)?.context(
        "Play this native game in its current mode first to record its verified save roots",
    )?;
    let record = parse(&source_record)?;
    let previous = record
        .accounts
        .get(account)
        .cloned()
        .context("This game's previous save mapping was not verified for this Steam account")?;
    ensure!(
        previous.backend != target.backend || previous.roots != target.roots,
        "This game already uses these native save roots"
    );
    let mut previews = vec![];
    let mut snapshots = vec![];
    let mut bytes = 0u64;
    let mut copy_bytes = 0u64;
    for mapping in &directories {
        checked_relative(&mapping.relative)?;
        let source = previous.roots.path(mapping.root).join(&mapping.relative);
        let destination = target.roots.path(mapping.root).join(&mapping.relative);
        safe_chain(&source, false)?;
        safe_chain(&destination, false)?;
        ensure!(
            source != destination
                && !source.starts_with(&destination)
                && !destination.starts_with(&source),
            "Save source and destination must be independent directories"
        );
        for old in &previews {
            let old: &DirectoryPreview = old;
            ensure!(
                !source.starts_with(&old.source)
                    && !old.source.starts_with(&source)
                    && !destination.starts_with(&old.destination)
                    && !old.destination.starts_with(&destination),
                "Save mappings overlap; choose each directory once"
            );
        }
        let snapshot = mygs_runners::inspect_directory_snapshot(&source, cancelled)?;
        ensure!(
            snapshot.files().len() <= 20_000,
            "Choose narrower save directories: a reviewed native mapping supports at most 20,000 files"
        );
        let reuse = existing(&destination)?;
        if reuse {
            ensure!(
                snapshot.matches_contents(&destination, cancelled)?,
                "Destination already contains different or newer progress. Existing saves were preserved; use the previous mode or reconcile the save folders manually"
            );
        }
        bytes = bytes
            .checked_add(snapshot.bytes())
            .context("Save data is too large")?;
        ensure!(
            bytes <= 32 * 1024 * 1024 * 1024,
            "Selected native saves exceed the 32 GiB migration limit"
        );
        if !reuse {
            copy_bytes = copy_bytes
                .checked_add(snapshot.bytes())
                .context("Save data is too large")?;
        }
        previews.push(DirectoryPreview {
            mapping: mapping.clone(),
            source,
            destination,
            bytes: snapshot.bytes(),
            files: snapshot.files(),
            reuse_existing: reuse,
        });
        snapshots.push(snapshot);
    }
    for item in &previews {
        ensure!(
            free_space(&item.destination)? > copy_bytes.saturating_add(64 * 1024 * 1024),
            "Not enough free space for the reviewed native saves"
        );
    }
    ensure!(
        previews.iter().map(|item| item.files.len()).sum::<usize>() <= 20_000,
        "Choose narrower save directories: a reviewed migration supports at most 20,000 files"
    );
    ensure!(
        serde_json::to_vec(&previews)?.len() <= 8 * 1024 * 1024,
        "Save-file review is too large. Choose narrower directories"
    );
    let target = NativeBinding {
        directories,
        accepted_migration: true,
        ..target
    };
    Ok(MigrationPreview {
        summary: MigrationSummary {
            app_id: app.into(),
            steam_id: account.into(),
            previous,
            target,
            directories: previews,
            bytes,
            copy_bytes,
            scope: "Only the selected save directories are copied. Original files remain in place. Other saves, screenshots, settings, and Cloud data outside these mappings are not migrated. Existing destination progress is never overwritten.".into(),
        },
        source_record,
        snapshots,
    })
}
fn ensure_directory_identity(path: &Path, expected: &fs::File) -> Result<()> {
    let current = mygs_runners::open_directory_no_symlinks(path)?;
    let expected = expected.metadata()?;
    let current = current.metadata()?;
    ensure!(
        expected.dev() == current.dev() && expected.ino() == current.ino(),
        "Save directory location changed; the previous mapping was retained"
    );
    Ok(())
}
/// The caller holds the host maintenance lease, verifies the same live account,
/// and requires the official Steam client to remain closed for this operation.
pub fn apply_migration(
    root: &Path,
    preview: &MigrationPreview,
    cancelled: &dyn Fn() -> bool,
    validate_authority: &dyn Fn() -> Result<()>,
) -> Result<()> {
    validate_authority()?;
    let path = record_path(root, &preview.summary.app_id)?;
    ensure!(
        read_bytes(&path)?.as_deref() == Some(preview.source_record.as_slice()),
        "Native save mapping changed; review a new migration"
    );
    for (item, snapshot) in preview.summary.directories.iter().zip(&preview.snapshots) {
        ensure!(!cancelled(), "Native save migration cancelled");
        validate_authority()?;
        ensure!(
            snapshot.unchanged(cancelled)?,
            "Source progress changed after review"
        );
        if existing(&item.destination)? {
            ensure!(
                snapshot.matches_contents(&item.destination, cancelled)?,
                "Destination progress changed after review; existing files were preserved"
            );
            continue;
        }
        let parent_path = item
            .destination
            .parent()
            .context("Save destination unavailable")?;
        let parent = mygs_runners::create_directory_no_symlinks(parent_path)?;
        let anchored_parent = PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd()));
        let stage = tempfile::Builder::new()
            .prefix(".mygs-save-copy-")
            .tempdir_in(&anchored_parent)?;
        let staged_directory = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(stage.path())?;
        mygs_runners::copy_directory_snapshot_into(snapshot, &staged_directory, cancelled)?;
        validate_authority()?;
        ensure_directory_identity(parent_path, &parent)?;
        let still_staged = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(stage.path())?;
        let expected = staged_directory.metadata()?;
        let observed = still_staged.metadata()?;
        ensure!(
            expected.dev() == observed.dev() && expected.ino() == observed.ino(),
            "Staged save copy changed before publication"
        );
        let old = std::ffi::CString::new(
            stage
                .path()
                .file_name()
                .context("Save stage unavailable")?
                .as_encoded_bytes(),
        )?;
        let new = std::ffi::CString::new(
            item.destination
                .file_name()
                .context("Save destination unavailable")?
                .as_encoded_bytes(),
        )?;
        ensure!(!cancelled(), "Native save migration cancelled");
        let published = unsafe {
            libc::renameat2(
                parent.as_raw_fd(),
                old.as_ptr(),
                parent.as_raw_fd(),
                new.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if published != 0 {
            let error = std::io::Error::last_os_error();
            ensure!(
                error.kind() == std::io::ErrorKind::AlreadyExists
                    && existing(&item.destination)?
                    && snapshot.matches_contents(&item.destination, cancelled)?,
                "Destination changed while copying; existing progress was preserved: {error}"
            );
        } else {
            let _ = stage.keep();
        }
        parent.sync_all()?;
    }
    ensure!(!cancelled(), "Native save migration cancelled");
    validate_authority()?;
    let mut verified_destinations = Vec::new();
    for (item, snapshot) in preview.summary.directories.iter().zip(&preview.snapshots) {
        let directory=snapshot.open_matching_contents(&item.destination,cancelled)?.context("Destination progress changed before activation; the previous launch mapping was retained")?;
        verified_destinations.push((item.destination.clone(), directory));
    }
    // Source verification is last, after potentially slow authority and destination reads.
    for snapshot in &preview.snapshots {
        ensure!(
            snapshot.unchanged(cancelled)?,
            "Source progress changed before activation; the previous launch mapping was retained"
        );
    }
    ensure!(!cancelled(), "Native save migration cancelled");
    let _lock = lock(root)?;
    ensure!(
        read_bytes(&path)?.as_deref() == Some(preview.source_record.as_slice()),
        "Native save mapping changed; the copies were retained without changing the launch mapping"
    );
    let mut record = parse(&preview.source_record)?;
    record.accounts.insert(
        preview.summary.steam_id.clone(),
        preview.summary.target.clone(),
    );
    record.generation = record
        .generation
        .checked_add(1)
        .context("Native save mapping generation overflow")?;
    let history = folder(root).join("history");
    safe_chain(&history, true)?;
    let mut old = tempfile::Builder::new()
        .prefix(&format!("{}-", preview.summary.app_id))
        .suffix(".json")
        .tempfile_in(&history)?;
    old.write_all(&preview.source_record)?;
    old.as_file().sync_all()?;
    let _ = old.keep()?;
    // The source checks and history write may take time. Recheck every pinned
    // target's full path immediately before activating its reviewed mapping.
    for (destination, directory) in &verified_destinations {
        ensure_directory_identity(destination, directory)?;
    }
    ensure!(!cancelled(), "Native save migration cancelled");
    write_record(&path, &record)
}

pub fn target_roots(backend: NativeBackend, account: &str) -> Result<NativeRoots> {
    valid_account(account)?;
    match backend {
        NativeBackend::Hybrid => NativeRoots::current(),
        NativeBackend::Standalone => {
            let config = crate::standalone::RuntimeConfig::from_env()?;
            Ok(NativeRoots::for_home(
                config.home.join("accounts").join(account),
            ))
        }
    }
}
pub fn ensure_copy_authority(root: &Path, account: &str) -> Result<()> {
    valid_account(account)?;
    ensure!(
        !crate::client::running(),
        "Close Steam before copying native saves"
    );
    ensure!(
        crate::standalone::cloud::saved_account_id(root)?.as_deref() == Some(account),
        "Steam account changed; the previous save mapping was retained"
    );
    crate::consent::ensure_account_acknowledged(root, account)
}
pub fn prepare_reviewed_destination(preview: &MigrationPreview) -> Result<()> {
    let target = &preview.summary.target;
    let account = &preview.summary.steam_id;
    ensure!(
        target_roots(target.backend, account)? == target.roots,
        "Target native save roots changed; review the migration again"
    );
    if target.backend == NativeBackend::Standalone {
        let config =
            crate::standalone::RuntimeConfig::from_env()?.create_account_for_migration(account)?;
        ensure!(
            NativeRoots::for_home(config.home) == target.roots,
            "Target account home changed"
        );
    }
    Ok(())
}
