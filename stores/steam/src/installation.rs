//! Read-only installation references. Discovery never grants content ownership.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Manager {
    Mygs,
    Steam,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Installation {
    pub id: String,
    pub app_id: String,
    pub install_dir: PathBuf,
    pub manager: Manager,
    pub build_id: String,
    pub platform: Option<String>,
    pub depots: BTreeMap<String, String>,
    pub installed: bool,
    pub mutation_allowed: bool,
    pub reason: Option<String>,
    /// The Steam app's own copy is fully installed with an update queued and nothing
    /// downloaded or staged (StateFlags 6): its content is still exactly `build_id`.
    #[serde(default)]
    pub update_queued: bool,
}
impl Installation {
    /// The Steam app holds an update for its own copy (never set for a MyGS-managed copy).
    pub fn update_pending(&self) -> bool {
        self.reason.as_deref() == Some("update_required")
    }
}

pub(crate) fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    use std::{fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt};
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= limit,
        "Steam installation metadata is too large or invalid"
    );
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "Steam installation metadata is too large"
    );
    Ok(bytes)
}

fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}
fn numeric(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}
fn manifest_path(app: &str, directory: &Path) -> Result<PathBuf> {
    crate::valid_app(app)?;
    ensure!(
        directory.is_absolute(),
        "Steam installation path must be absolute"
    );
    ensure!(
        directory
            .components()
            .all(|part| !matches!(part, Component::ParentDir | Component::CurDir)),
        "Steam installation path is invalid"
    );
    let common = directory
        .parent()
        .context("Steam common folder unavailable")?;
    let apps = common.parent().context("Steam library unavailable")?;
    ensure!(
        common.file_name().is_some_and(|name| name == "common")
            && apps.file_name().is_some_and(|name| name == "steamapps"),
        "Choose an installation in a Steam library steamapps/common folder"
    );
    Ok(apps.join(format!("appmanifest_{app}.acf")))
}
pub(crate) fn registry(root: &Path) -> Result<Value> {
    let path = root.join("installs.json");
    if !path.try_exists()? {
        return Ok(serde_json::json!({}));
    }
    let bytes = read_bounded(&path, 32 * 1024 * 1024)
        .context("Steam installation records are unavailable or too large")?;
    let value: Value =
        serde_json::from_slice(&bytes).context("Steam installation records are invalid")?;
    ensure!(value.is_object(), "Steam installation records are invalid");
    Ok(value)
}

/// Inspect one copy using its own app manifest and the private ownership registry.
/// Missing records leave an installation external even under MyGS's default folder.
pub fn inspect_installation(root: &Path, app: &str, directory: &Path) -> Result<Installation> {
    let path = manifest_path(app, directory)?;
    let bytes =
        read_bounded(&path, 2 * 1024 * 1024).context("Steam installation manifest unavailable")?;
    let parsed = crate::vdf::parse(&bytes).context("Steam installation manifest is invalid")?;
    let state = parsed
        .get("AppState")
        .context("Steam installation manifest is invalid")?;
    ensure!(
        string(state, "appid") == Some(app),
        "Steam installation app identity changed"
    );
    ensure!(
        directory.file_name().and_then(|name| name.to_str()) == string(state, "installdir"),
        "Steam installation directory changed"
    );
    let flags = string(state, "StateFlags").and_then(|value| value.parse::<u64>().ok());
    // Direct launch and copies need the exact build: only the quiescent state (4) counts.
    let installed = flags == Some(4) && directory.is_dir();
    let update_pending =
        !installed && flags.is_some_and(crate::steam::steam_installed) && directory.is_dir();
    let untouched = |key| string(state, key).is_none_or(|value| value.parse() == Ok(0u64));
    let update_queued = flags == Some(4 | 2)
        && directory.is_dir()
        && ["BytesDownloaded", "BytesStaged", "StagingSize"]
            .into_iter()
            .all(untouched);
    let build_id = string(state, "buildid").unwrap_or_default().to_owned();
    let mut depots = BTreeMap::new();
    if let Some(values) = state.get("InstalledDepots").and_then(Value::as_object) {
        for (depot, value) in values {
            let manifest =
                string(value, "manifest").context("Steam installed depot manifest is missing")?;
            ensure!(
                crate::valid_app(depot).is_ok() && numeric(manifest),
                "Steam installed depot identity is invalid"
            );
            depots.insert(depot.clone(), manifest.to_owned());
        }
    }
    let records = registry(root)?;
    let record = records.get(app).filter(|value| {
        string(value, "appId") == Some(app)
            && value
                .get("installDir")
                .and_then(Value::as_str)
                .is_some_and(|path| Path::new(path) == directory)
    });
    let mut result = Installation {
        id: installation_id(app, directory)?,
        app_id: app.to_owned(),
        install_dir: directory.to_path_buf(),
        manager: Manager::Steam,
        build_id,
        platform: state
            .get("UserConfig")
            .and_then(|v| string(v, "platform_override_source"))
            .filter(|platform| matches!(*platform, "linux" | "windows"))
            .map(str::to_owned),
        depots,
        installed,
        mutation_allowed: false,
        reason: Some(
            if update_pending {
                "update_required"
            } else {
                "external_installation"
            }
            .into(),
        ),
        update_queued,
    };
    if let Some(record) = record {
        let manifest_platform = result.platform.clone();
        result.manager = Manager::Mygs;
        result.update_queued = false;
        result.platform = string(record, "platform")
            .filter(|platform| matches!(*platform, "linux" | "windows"))
            .map(str::to_owned);
        let recorded_depots: Option<BTreeMap<String, String>> = record
            .get("depots")
            .and_then(Value::as_array)
            .and_then(|values| {
                values
                    .iter()
                    .map(|value| {
                        Some((
                            string(value, "depotId")?.to_owned(),
                            string(value, "manifestId")?.to_owned(),
                        ))
                    })
                    .collect()
            });
        let pending = record
            .get("pending")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || record
                .get("uninstalling")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let content_matches = result.installed
            && result.platform.is_some()
            && !pending
            && numeric(&result.build_id)
            && !result.depots.is_empty()
            && string(record, "version") == Some(result.build_id.as_str())
            && recorded_depots.as_ref() == Some(&result.depots)
            && manifest_platform
                .as_ref()
                .is_none_or(|platform| Some(platform) == result.platform.as_ref())
            && string(record, "manifestHash").is_some_and(|hash| {
                hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit())
            });
        result.mutation_allowed = content_matches
            && string(record, "manifestHash").is_some_and(|hash| {
                hash.eq_ignore_ascii_case(&format!("{:x}", Sha1::digest(&bytes)))
            });
        result.reason = if pending {
            Some("installation_in_progress".into())
        } else if !content_matches {
            Some("installation_changed".into())
        } else if !result.mutation_allowed {
            Some("registration_metadata_changed".into())
        } else {
            None
        };
    }
    if pending_import(root, app, directory)? {
        result.installed = false;
        result.update_queued = false;
        result.mutation_allowed = false;
        result.reason = Some("import_in_progress".into());
    }
    Ok(result)
}

/// What the Steam app's manifest says about an update of the copy in `directory`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ClientUpdate {
    pub flags: u64,
    /// BytesDownloaded and BytesToDownload, when the manifest lists them.
    pub downloaded: Option<u64>,
    pub to_download: Option<u64>,
}
impl ClientUpdate {
    /// UpdateRequired (2), UpdateRunning (256) or UpdateStarted (1024) is set.
    pub fn pending(&self) -> bool {
        self.flags & (2 | 256 | 1024) != 0
    }
}

pub fn client_update(app: &str, directory: &Path) -> Result<ClientUpdate> {
    let path = manifest_path(app, directory)?;
    let bytes =
        read_bounded(&path, 2 * 1024 * 1024).context("Steam installation manifest unavailable")?;
    let parsed = crate::vdf::parse(&bytes).context("Steam installation manifest is invalid")?;
    let state = parsed
        .get("AppState")
        .context("Steam installation manifest is invalid")?;
    ensure!(
        string(state, "appid") == Some(app),
        "Steam installation app identity changed"
    );
    let number = |key| string(state, key).and_then(|value| value.parse::<u64>().ok());
    Ok(ClientUpdate {
        flags: number("StateFlags").unwrap_or_default(),
        downloaded: number("BytesDownloaded"),
        to_download: number("BytesToDownload"),
    })
}

/// A crash can publish the ACF before private ownership is committed.
/// Block only that independent target while allowing the original copy to launch.
pub fn pending_import(root: &Path, app: &str, directory: &Path) -> Result<bool> {
    crate::valid_app(app)?;
    let path = root.join(format!("import-{app}.json"));
    if !path.try_exists()? {
        return Ok(false);
    }
    let bytes = read_bounded(&path, 32 * 1024 * 1024)
        .context("Steam import recovery state is unavailable")?;
    let journal: Value =
        serde_json::from_slice(&bytes).context("Steam import recovery state is invalid")?;
    ensure!(
        string(&journal, "appId") == Some(app),
        "Steam import recovery identity is invalid"
    );
    Ok(journal
        .get("installDir")
        .and_then(Value::as_str)
        .is_some_and(|path| Path::new(path) == directory))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportRecovery {
    pub source_dir: PathBuf,
    pub destination_library: PathBuf,
    pub phase: String,
    pub restart_allowed: bool,
}

/// A read-only, allowlisted recovery summary for the local owner UI.
pub fn import_recovery(root: &Path, app: &str) -> Result<Option<ImportRecovery>> {
    crate::valid_app(app)?;
    let path = root.join(format!("import-{app}.json"));
    if !path.try_exists()? {
        return Ok(None);
    }
    let bytes = read_bounded(&path, 32 * 1024 * 1024)?;
    let journal: Value =
        serde_json::from_slice(&bytes).context("Steam import recovery state is invalid")?;
    ensure!(
        journal["version"] == 1 && string(&journal, "appId") == Some(app),
        "Steam import recovery identity is invalid"
    );
    let selected_path = |key| -> Result<PathBuf> {
        let value = string(&journal, key).context("Steam import selection is unavailable")?;
        let path = PathBuf::from(value);
        ensure!(
            path.is_absolute()
                && path.parent().is_some()
                && !value.contains('\0')
                && path
                    .components()
                    .all(|part| !matches!(part, Component::ParentDir | Component::CurDir)),
            "Steam import selection is invalid"
        );
        Ok(path)
    };
    let phase = string(&journal, "phase").context("Steam import recovery phase is unavailable")?;
    ensure!(
        matches!(phase, "copying" | "publishing"),
        "Steam import recovery phase is invalid"
    );
    Ok(Some(ImportRecovery {
        source_dir: selected_path("sourceDir")?,
        destination_library: selected_path("destinationLibrary")?,
        phase: phase.to_owned(),
        restart_allowed: phase == "copying",
    }))
}

/// Return every same-store copy without merging titles or adopting external files.
pub fn installation_references(
    root: &Path,
    app: &str,
    roots: &[PathBuf],
) -> Result<Vec<Installation>> {
    crate::valid_app(app)?;
    let mut paths = BTreeSet::new();
    for library in crate::steam::library_roots(roots) {
        let manifest = library
            .join("steamapps")
            .join(format!("appmanifest_{app}.acf"));
        let Some(parsed) = read_bounded(&manifest, 2 * 1024 * 1024)
            .ok()
            .and_then(|bytes| crate::vdf::parse(&bytes))
        else {
            continue;
        };
        let Some(folder) = parsed
            .get("AppState")
            .and_then(|state| string(state, "installdir"))
        else {
            continue;
        };
        if folder.is_empty() || folder.contains(['/', '\\']) || matches!(folder, "." | "..") {
            continue;
        }
        let path = library.join("steamapps/common").join(folder);
        paths.insert(path.canonicalize().unwrap_or(path));
    }
    if let Some(path) = registry(root)?
        .get(app)
        .and_then(|value| string(value, "installDir"))
    {
        paths.insert(PathBuf::from(path));
    }
    let mut results: Vec<_> = paths
        .into_iter()
        .filter_map(|path| inspect_installation(root, app, &path).ok())
        .collect();
    results.sort_by_key(|item| (item.manager != Manager::Mygs, item.install_dir.clone()));
    Ok(results)
}

/// Managed metadata must still describe the current build before a direct launch.
pub fn revalidate_managed_installation(root: &Path, app: &str, directory: &Path) -> Result<()> {
    revalidate_installation_for(root, app, directory, crate::policy::Backend::Standalone)
}

/// As `revalidate_managed_installation`, for one route: the Steam client applies a pending
/// update to its own copy itself, so only standalone needs the exact build.
pub fn revalidate_installation_for(
    root: &Path,
    app: &str,
    directory: &Path,
    backend: crate::policy::Backend,
) -> Result<()> {
    let current = inspect_installation(root, app, directory)?;
    if current.reason.as_deref() == Some("import_in_progress") {
        return Err(crate::contract::installation_not_ready(
            "Resume this Steam import before playing the independent copy",
        )
        .into());
    }
    if current.update_pending() {
        if backend == crate::policy::Backend::Hybrid {
            return Ok(());
        }
        return Err(
            crate::contract::update_required("Update this game in Steam before playing").into(),
        );
    }
    if !current.installed
        || (current.manager == Manager::Mygs
            && current.reason.is_some()
            && current.reason.as_deref() != Some("registration_metadata_changed"))
    {
        return Err(crate::contract::installation_not_ready(
            "This Steam installation changed or is incomplete. Verify it before playing",
        )
        .into());
    }
    Ok(())
}

/// The stable identity belongs to this store/app/copy, never its display title.
pub fn installation_id(app: &str, directory: &Path) -> Result<String> {
    crate::valid_app(app)?;
    ensure!(
        directory.is_absolute(),
        "Steam installation path must be absolute"
    );
    let directory = directory
        .canonicalize()
        .unwrap_or_else(|_| directory.to_path_buf());
    Ok(mygs_library::sha256_hex(&format!(
        "steam:{app}:{}",
        directory.to_string_lossy()
    )))
}

pub fn installation_preferences(root: &Path) -> Result<BTreeMap<String, String>> {
    let path = root.join("installation-preferences.json");
    if !path.try_exists()? {
        return Ok(BTreeMap::new());
    }
    let bytes =
        read_bounded(&path, 1024 * 1024).context("Steam installation choices are unavailable")?;
    let choices: BTreeMap<String, String> =
        serde_json::from_slice(&bytes).context("Steam installation choices are invalid")?;
    ensure!(
        choices.iter().all(|(app, id)| crate::valid_app(app).is_ok()
            && id.len() == 64
            && id.bytes().all(|byte| byte.is_ascii_hexdigit())),
        "Steam installation choices are invalid"
    );
    Ok(choices)
}

pub fn preferred_installation(root: &Path, app: &str) -> Result<Option<String>> {
    crate::valid_app(app)?;
    Ok(installation_preferences(root)?.remove(app))
}

/// Selection accepts a validated copy identity, never an arbitrary executable/path.
/// The owner-local service must authorize this mutation before invoking it.
pub fn set_preferred(
    root: &Path,
    app: &str,
    id: Option<&str>,
    references: &[Installation],
) -> Result<()> {
    edit_preferences(root, app, |choices| {
        if let Some(id) = id {
            let selected = references
                .iter()
                .find(|item| item.app_id == app && item.id == id)
                .context("That Steam installation is no longer available")?;
            let current = inspect_installation(root, app, &selected.install_dir)?;
            ensure!(
                current.id == id && current.installed,
                "That Steam installation is no longer available"
            );
            choices.insert(app.to_owned(), id.to_owned());
        } else {
            choices.remove(app);
        }
        Ok(true)
    })
}

pub(crate) fn clear_removed_preference(root: &Path, app: &str, id: &str) -> Result<()> {
    edit_preferences(root, app, |choices| {
        if choices.get(app).is_some_and(|choice| choice == id) {
            choices.remove(app);
            return Ok(true);
        }
        Ok(false)
    })
}

fn edit_preferences(
    root: &Path,
    app: &str,
    edit: impl FnOnce(&mut BTreeMap<String, String>) -> Result<bool>,
) -> Result<()> {
    use std::{
        fs::{self, OpenOptions},
        io::Write,
        os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        sync::{
            Mutex,
            atomic::{AtomicU64, Ordering},
        },
    };
    static WRITER: Mutex<()> = Mutex::new(());
    static NEXT: AtomicU64 = AtomicU64::new(0);
    crate::valid_app(app)?;
    ensure!(root.is_absolute(), "Steam state path must be absolute");
    let _lock = WRITER
        .lock()
        .map_err(|_| anyhow::anyhow!("Steam installation choice storage is busy"))?;
    fs::create_dir_all(root)?;
    let metadata = fs::symlink_metadata(root)?;
    ensure!(
        metadata.is_dir()
            && !metadata.file_type().is_symlink()
            && metadata.uid() == unsafe { libc::geteuid() },
        "Steam state must be an owned private directory"
    );
    fs::set_permissions(root, fs::Permissions::from_mode(0o700))?;
    let mut choices = installation_preferences(root)?;
    if !edit(&mut choices)? {
        return Ok(());
    }
    let path = root.join("installation-preferences.json");
    let temporary = root.join(format!(
        ".installation-preferences-{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    let result = (|| -> Result<()> {
        file.write_all(&serde_json::to_vec(&choices)?)?;
        file.sync_all()?;
        fs::rename(&temporary, &path)?;
        fs::File::open(root)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// The apps MyGS has a copy of in any state: an install record (pending, uninstalling or
/// shared included) or an import in progress. The Steam app's copy of such an app is not
/// offered for an in-place uninstall.
pub fn mygs_copies(root: &Path) -> Result<BTreeSet<String>> {
    let mut apps: BTreeSet<String> = registry(root)?
        .as_object()
        .map(|records| records.keys().cloned().collect())
        .unwrap_or_default();
    for entry in std::fs::read_dir(root)?.flatten() {
        let name = entry.file_name();
        if let Some(app) = name
            .to_str()
            .and_then(|n| n.strip_prefix("import-"))
            .and_then(|n| n.strip_suffix(".json"))
        {
            apps.insert(app.to_owned());
        }
    }
    apps.retain(|app| crate::valid_app(app).is_ok());
    Ok(apps)
}

/// The `AppState` of a manifest, read without following a link.
fn app_state(manifest: &Path) -> Option<Value> {
    read_bounded(manifest, 2 * 1024 * 1024)
        .ok()
        .and_then(|bytes| crate::vdf::parse(&bytes))
        .and_then(|mut parsed| parsed.remove("AppState"))
}

/// Where MyGS remembers that it began to uninstall the Steam app's own copy of `app`.
pub(crate) fn uninstall_began(root: &Path, app: &str) -> PathBuf {
    root.join(format!("uninstall-{app}.json"))
}

/// Uninstalls the Steam app's own copy of `app` with Steam closed: Steam's own, unchanged files
/// in its folder in the library's `steamapps/common`, and its `appmanifest_<app>.acf`, the
/// paths an in-place update uses. Everything else stays: saves and changed files in the
/// folder, compatdata and userdata. `false` when stopped; the next call goes on, and `root`,
/// MyGS's own Steam folder, remembers that one began. It also stops once `running` says that
/// the Steam app started (`close-required`). The lists of Steam's files come from the library
/// or one of the Steam folders `clients`; without them Steam does it (`uninstall-by-client`)
/// and nothing is removed. A path outside `steamapps/common`, a symlink, or a manifest of another app or folder is refused with `installation-changed`; a
/// folder another manifest of the library also names is left to Steam (`uninstall-by-client`).
pub fn remove_client_copy(
    root: &Path,
    app: &str,
    directory: &Path,
    clients: &[PathBuf],
    stop: &dyn mygs_store_contract::StopSignal,
    running: &(dyn Fn() -> bool + Send + Sync),
) -> Result<bool> {
    let begun = uninstall_began(root, app);
    let finish = |manifest: &Path| -> Result<bool> {
        if running() {
            return Err(crate::contract::client_started());
        }
        std::fs::remove_file(manifest).context("Steam's game manifest could not be removed")?;
        let _ = std::fs::remove_file(&begun);
        Ok(true)
    };
    let changed = crate::contract::client_copy_changed;
    let manifest =
        manifest_path(app, directory).map_err(|_| changed("outside steamapps/common"))?;
    let folder_name = directory
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| changed("folder name unreadable"))?;
    let state = app_state(&manifest).ok_or_else(|| changed("manifest unreadable"))?;
    if string(&state, "appid") != Some(app) || string(&state, "installdir") != Some(folder_name) {
        return Err(changed("manifest names another app or folder"));
    }
    let folder = match std::fs::symlink_metadata(directory) {
        // An interrupted uninstall removed the folder: finish it with the manifest.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return finish(&manifest);
        }
        Err(_) => return Err(changed("folder unreadable")),
        Ok(folder) => folder,
    };
    if !folder.is_dir() {
        return Err(changed("folder is a link or not a folder"));
    }
    // GoldSrc games (apps 10, 50, 70, 130) share one folder: deleting it would remove them all.
    let apps = manifest.parent().context("Steam library unavailable")?;
    for entry in std::fs::read_dir(apps).context("Steam library unreadable")? {
        let path = entry.context("Steam library unreadable")?.path();
        let other = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("appmanifest_") && name.ends_with(".acf"));
        if !other || path == manifest {
            continue;
        }
        if app_state(&path)
            .as_ref()
            .and_then(|state| string(state, "installdir"))
            .is_some_and(|shared| shared.eq_ignore_ascii_case(folder_name))
        {
            return Err(crate::contract::client_copy_shared());
        }
    }
    let library = apps.parent().context("Steam library unavailable")?;
    let roots: Vec<PathBuf> = [library.to_owned()]
        .into_iter()
        .chain(clients.iter().cloned())
        .collect();
    let list = crate::depot_files::listed(&state["InstalledDepots"], &roots)
        .ok_or_else(|| crate::contract::client_copy_unlisted("a file list is missing"))?;
    // One uninstall is this copy with these depots. The same build installed again looks alike,
    // so the record goes when the uninstall ends here or is handed to Steam.
    let this = serde_json::json!({"version": 1, "installDir": directory,
        "depots": state["InstalledDepots"]});
    let earlier = crate::state_files::read_json::<Value>(&begun, 2 * 1024 * 1024, true)
        .ok()
        .flatten()
        .is_some_and(|earlier| earlier == this);
    let mut begin = || {
        crate::state_files::write_json(&begun, &this)
            .map_err(|e| crate::contract::uninstall_not_recorded(&e))
    };
    let watch = SteamWatch {
        stop,
        running,
        asked: Default::default(),
        started: Default::default(),
    };
    // The files first: interrupted, the manifest stays and Steam still knows the copy.
    match mygs_store_contract::own_files::remove_own_files(
        directory, &list, earlier, &mut begin, &watch,
    ) {
        Ok(removed) if removed.stopped => {
            if watch.started.into_inner() {
                return Err(crate::contract::client_started());
            }
            return Ok(false);
        }
        Ok(removed) => mygs_library::log::line(
            "steam",
            &format!(
                "uninstalled the Steam app's copy app={app} removed={} kept={}",
                removed.removed, removed.kept
            ),
        ),
        Err(e) if e.code == mygs_store_contract::codes::INTEGRITY => {
            return Err(crate::contract::client_copy_unlisted(&e.message));
        }
        Err(e) => return Err(e.into()),
    }
    finish(&manifest)
}

/// Stops the removal when asked, and when the Steam app starts: it is looked for before the
/// first file and then once a second, since that reads every process.
struct SteamWatch<'a> {
    stop: &'a dyn mygs_store_contract::StopSignal,
    running: &'a (dyn Fn() -> bool + Send + Sync),
    asked: std::sync::Mutex<Option<std::time::Instant>>,
    started: std::sync::atomic::AtomicBool,
}

impl mygs_store_contract::StopSignal for SteamWatch<'_> {
    fn stopped(&self) -> bool {
        use std::sync::atomic::Ordering;
        let mut asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
        if asked.is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(1)) {
            if (self.running)() {
                self.started.store(true, Ordering::Relaxed);
            }
            *asked = Some(std::time::Instant::now());
        }
        self.started.load(Ordering::Relaxed) || self.stop.stopped()
    }
}

#[cfg(test)]
#[path = "client_copy_tests.rs"]
mod client_copy_tests;
