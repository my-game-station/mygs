//! Immutable upstream DLL packages, and the record of those an older MyGS put in a Wine prefix.
//! Layout follows upstream documentation; no upstream installation script is executed.
use super::*;
use crate::environment::{private_lock, read_record};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComponentKind {
    Dxvk,
    Vkd3d,
}
impl ComponentKind {
    fn from_kind(kind: &str) -> Result<Self> {
        match kind {
            "dxvk" => Ok(Self::Dxvk),
            "vkd3d" => Ok(Self::Vkd3d),
            _ => bail!("Unknown graphics component"),
        }
    }
    fn required(self) -> &'static [&'static str] {
        match self {
            Self::Dxvk => &["d3d9.dll", "d3d10core.dll", "d3d11.dll", "dxgi.dll"],
            Self::Vkd3d => &["d3d12.dll", "d3d12core.dll"],
        }
    }
    fn dll_names(self) -> &'static [&'static str] {
        match self {
            Self::Dxvk => &[
                "d3d8.dll",
                "d3d9.dll",
                "d3d10core.dll",
                "d3d11.dll",
                "dxgi.dll",
            ],
            Self::Vkd3d => &["d3d12.dll", "d3d12core.dll"],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledComponent {
    pub id: String,
    pub kind: ComponentKind,
    pub version: String,
    pub directory: PathBuf,
    pub architectures: Vec<WindowsArch>,
    pub source_url: String,
    pub sha256: String,
    /// Relative DLL paths and content hashes; packages are verified again before application.
    pub files: BTreeMap<PathBuf, String>,
}
#[derive(Debug)]
pub(crate) struct InvalidArchive(&'static str);
impl std::fmt::Display for InvalidArchive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for InvalidArchive {}

fn archive_reader(path: &Path, name: &str) -> Result<Box<dyn Read>> {
    let file = fs::File::open(path)?;
    Ok(if name.ends_with(".tar.gz") {
        Box::new(flate2::read::GzDecoder::new(file))
    } else if name.ends_with(".tar.zst") {
        Box::new(zstd::stream::read::Decoder::new(file)?)
    } else if name.ends_with(".tar.xz") {
        Box::new(xz2::read::XzDecoder::new(file))
    } else {
        bail!("Unsupported component archive")
    })
}
pub(crate) fn verify_archive(
    release: &Release,
    archive: &Path,
    owner: &Path,
) -> Result<Option<String>> {
    ensure!(
        support_runtime::trusted_release(release)?,
        "Untrusted package source"
    );
    let metadata = fs::metadata(archive)?;
    ensure!(metadata.is_file(), "Package is not a regular file");
    if metadata.len() > LIMIT || (release.size != 0 && metadata.len() != release.size) {
        return Err(InvalidArchive("Package size does not match").into());
    }
    if let Some(digest) = &release.digest {
        ensure!(
            digest.starts_with("sha256:")
                && digest.len() == 71
                && digest[7..].bytes().all(|b| b.is_ascii_hexdigit()),
            "Package checksum metadata is invalid"
        );
        let actual = hash_file::<Sha256>(archive)?;
        if !actual.eq_ignore_ascii_case(&digest[7..]) {
            return Err(InvalidArchive("Package checksum did not match").into());
        }
        return Ok(Some(actual));
    }
    let url = release
        .checksum_url
        .as_deref()
        .context("Package has no checksum")?;
    ensure!(
        valid_url(url, repo(&release.kind)?),
        "Untrusted package checksum"
    );
    let bytes = curl(url, None, 16384, owner)?;
    let text = String::from_utf8(bytes)?;
    let expected = text
        .split_whitespace()
        .next()
        .context("Invalid package checksum")?;
    ensure!(
        expected.len() == 128 && expected.bytes().all(|c| c.is_ascii_hexdigit()),
        "Package checksum metadata is invalid"
    );
    if hash_file::<Sha512>(archive)? != expected.to_lowercase() {
        return Err(InvalidArchive("Package checksum did not match").into());
    }
    Ok(None)
}

fn component_layout(
    directory: &Path,
    kind: ComponentKind,
) -> Result<(Vec<WindowsArch>, BTreeMap<PathBuf, String>)> {
    let mut candidates = vec![directory.to_path_buf()];
    candidates.extend(
        fs::read_dir(directory)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir() && !p.is_symlink()),
    );
    let mut architectures = vec![];
    let mut files = BTreeMap::new();
    for (arch, names) in [
        (WindowsArch::Win32, &["x32", "x86"][..]),
        (WindowsArch::Win64, &["x64"][..]),
    ] {
        let dirs: Vec<_> = candidates
            .iter()
            .flat_map(|root| names.iter().map(move |name| root.join(name)))
            .filter(|path| path.is_dir())
            .collect();
        ensure!(
            dirs.len() <= 1,
            "Component archive has ambiguous architectures"
        );
        let Some(dir) = dirs.first() else {
            continue;
        };
        ensure!(!dir.is_symlink(), "Component architecture is a symlink");
        for required in kind.required() {
            ensure!(
                dir.join(required).is_file(),
                "Component archive is missing a required DLL"
            );
        }
        for name in kind.dll_names() {
            let path = dir.join(name);
            if !path.exists() {
                continue;
            }
            let meta = fs::symlink_metadata(&path)?;
            ensure!(
                meta.is_file() && !meta.file_type().is_symlink() && meta.len() <= 64 * 1024 * 1024,
                "Invalid component DLL"
            );
            files.insert(
                path.strip_prefix(directory)?.into(),
                hash_file::<Sha256>(&path)?,
            );
        }
        architectures.push(arch);
    }
    ensure!(
        !architectures.is_empty(),
        "Component archive has no supported architecture"
    );
    Ok((architectures, files))
}

fn component_manifest(root: &Path, path: &Path) -> Result<InstalledComponent> {
    let component: InstalledComponent = read_record(&path.join("mygs-component.json"))?;
    ensure!(
        safe_id(&component.id) && path == root.join(&component.id) && path == component.directory,
        "Invalid component manifest"
    );
    ensure!(
        component.files.len() <= 16 && !component.architectures.is_empty(),
        "Invalid component manifest"
    );
    for relative in component.files.keys() {
        safe_relative(relative)?;
        ensure!(
            relative
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|name| component.kind.dll_names().contains(&name))
                && relative
                    .parent()
                    .and_then(Path::file_name)
                    .is_some_and(|name| ["x32", "x86", "x64"].iter().any(|known| name == *known)),
            "Invalid component DLL path"
        );
    }
    Ok(component)
}
impl RuntimeManager {
    pub fn install_component_archive(
        &self,
        release: &Release,
        archive: &Path,
    ) -> Result<InstalledComponent> {
        self.install_component_archive_checked(release, archive, &|| true)?
            .context("Component installation was paused")
    }
    pub(crate) fn install_component_archive_checked(
        &self,
        release: &Release,
        archive: &Path,
        can_publish: &dyn Fn() -> bool,
    ) -> Result<Option<InstalledComponent>> {
        let kind = ComponentKind::from_kind(&release.kind)?;
        ensure!(safe_id(&release.version), "Invalid component version");
        let verified_sha256 = verify_archive(release, archive, &self.root)?;
        if !can_publish() {
            return Ok(None);
        }
        let root = self.root.join("components");
        let _lock = private_lock(&root)?;
        let id = format!("{}-{}", release.kind, release.version);
        ensure!(safe_id(&id), "Invalid component identity");
        let directory = root.join(&id);
        ensure!(!directory.try_exists()?, "Component is already installed");
        let staging = tempfile::Builder::new()
            .prefix(".component-")
            .tempdir_in(&root)?;
        extract_checked(archive_reader(archive, &release.name)?, staging.path())?;
        let (architectures, files) = component_layout(staging.path(), kind)?;
        let component = InstalledComponent {
            id,
            kind,
            version: release.version.clone(),
            directory: directory.clone(),
            architectures,
            source_url: release.url.clone(),
            sha256: match verified_sha256 {
                Some(sha256) => sha256,
                None => hash_file::<Sha256>(archive)?,
            },
            files,
        };
        atomic(
            &staging.path().join("mygs-component.json"),
            &serde_json::to_vec_pretty(&component)?,
        )?;
        if !can_publish() {
            return Ok(None);
        }
        fs::rename(staging.path(), &directory)?;
        fs::File::open(root)?.sync_all()?;
        Ok(Some(component))
    }
    pub fn installed_components(&self) -> Result<Vec<InstalledComponent>> {
        let root = self.root.join("components");
        if !root.exists() {
            return Ok(vec![]);
        }
        let mut found = vec![];
        for item in fs::read_dir(&root)?.take(1025) {
            let path = item?.path();
            if !path.is_dir()
                || path.is_symlink()
                || path
                    .file_name()
                    .is_some_and(|s| s.as_encoded_bytes().starts_with(b"."))
            {
                continue;
            }
            let Ok(component) = component_manifest(&root, &path) else {
                continue;
            };
            found.push(component);
        }
        ensure!(found.len() <= 1024, "Too many installed components");
        found.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(found)
    }
    pub fn remove_component(
        &self,
        id: &str,
        environments: &EnvironmentStore,
        settings_root: &Path,
    ) -> Result<()> {
        ensure!(safe_id(id), "Invalid component identity");
        let root = self.root.join("components");
        let _lock = private_lock(&root)?;
        let component = self
            .installed_components()?
            .into_iter()
            .find(|c| c.id == id)
            .context("Component is not installed")?;
        for record in environments.list()? {
            ensure!(
                !references_component(&record.profile.components, id),
                "An environment still uses this component"
            );
            // A pending component operation can reference both its old and new versions.
            ensure!(
                record
                    .lease
                    .as_ref()
                    .is_none_or(|l| l.operation != EnvironmentOperation::Components),
                "A component operation is active"
            );
        }
        ensure!(
            !references_component(&CompatibilityConfig::load(settings_root)?.components, id),
            "The default configuration still uses this component"
        );
        for settings in all_game_settings(settings_root)?.values() {
            ensure!(
                !settings
                    .components
                    .as_ref()
                    .is_some_and(|s| references_component(s, id))
                    && !settings
                        .runtime
                        .as_ref()
                        .is_some_and(|r| references_component(&r.components, id)),
                "A game still uses this component"
            );
        }
        retire_directory_using(&component.directory, |retired| {
            fs::remove_dir_all(retired).map_err(Into::into)
        })?;
        Ok(())
    }
}
/// A tool that is no longer offered (Wine-GE, DXVK, VKD3D) that is still installed.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OlderTool {
    pub id: String,
    /// "wine", "dxvk" or "vkd3d".
    pub kind: String,
    pub version: String,
    pub bytes: u64,
    /// Removed with `remove_component` rather than `remove`.
    pub component: bool,
    /// Games whose settings still select it.
    pub game_ids: Vec<String>,
    /// The shared default still selects it.
    pub default_uses: bool,
}
impl RuntimeManager {
    /// Installed Wine-GE runtimes and graphics packages with disk use and who still uses
    /// them, so Settings can offer Remove where the host would allow it. Best effort per
    /// tool: a folder that vanished is left out and an unreadable one shows no size, so one
    /// bad folder never blanks the list. Each kind of failure is logged once.
    pub fn older_tools(&self, settings_root: &Path) -> Result<Vec<OlderTool>> {
        let games = all_game_settings(settings_root)?;
        let config = CompatibilityConfig::load(settings_root)?;
        let config_value = serde_json::to_value(&config)?;
        let mut resolved = HashMap::new();
        let mut out = vec![];
        for item in self.installed()?.into_iter().filter(|i| i.kind == "wine") {
            let directory = self.root.join(&item.id);
            let usage = (|| -> Result<_> {
                let canonical = directory.canonicalize()?;
                let mut game_ids = vec![];
                for (id, settings) in &games {
                    if references_path_cached(
                        &serde_json::to_value(settings)?,
                        &directory,
                        &canonical,
                        &mut resolved,
                    ) {
                        game_ids.push(id.clone());
                    }
                }
                let default_uses =
                    compatibility::references_selected(&config_value, self, &directory)?;
                Ok((game_ids, default_uses))
            })();
            let Some((game_ids, default_uses)) = best_effort(usage) else {
                continue;
            };
            out.push(OlderTool {
                bytes: best_effort(cached_tree_bytes(&directory)).unwrap_or(0),
                default_uses,
                id: item.id,
                kind: item.kind,
                version: item.version,
                component: false,
                game_ids,
            });
        }
        for component in self.installed_components()? {
            let game_ids = games
                .iter()
                .filter(|(_, settings)| {
                    settings
                        .components
                        .as_ref()
                        .is_some_and(|s| references_component(s, &component.id))
                        || settings
                            .runtime
                            .as_ref()
                            .is_some_and(|r| references_component(&r.components, &component.id))
                })
                .map(|(id, _)| id.clone())
                .collect();
            out.push(OlderTool {
                bytes: best_effort(cached_tree_bytes(&component.directory)).unwrap_or(0),
                default_uses: references_component(&config.components, &component.id),
                kind: match component.kind {
                    ComponentKind::Dxvk => "dxvk",
                    ComponentKind::Vkd3d => "vkd3d",
                }
                .into(),
                id: component.id,
                version: component.version,
                component: true,
                game_ids,
            });
        }
        Ok(out)
    }
}
/// The value, or `None` after logging the failure (redacted, each message once).
fn best_effort<T>(result: Result<T>) -> Option<T> {
    static LOGGED: std::sync::Mutex<BTreeSet<String>> = std::sync::Mutex::new(BTreeSet::new());
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            let message = mygs_library::log::redact(&format!("{error:#}")).into_owned();
            let first = {
                let mut logged = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
                logged.len() < 64 && logged.insert(message.clone())
            };
            if first {
                mygs_library::log::line("runtimes", &format!("Older tool skipped: {message}"));
            }
            None
        }
    }
}
/// `tree_bytes`, reused while the folder's own modification time is unchanged, so the
/// Proton page's poll does not walk every installed tool again.
pub(crate) fn cached_tree_bytes(path: &Path) -> Result<u64> {
    use std::{collections::HashMap, sync::Mutex, time::SystemTime};
    static SIZES: Mutex<Option<HashMap<PathBuf, (SystemTime, u64)>>> = Mutex::new(None);
    let modified = fs::symlink_metadata(path)?.modified()?;
    if let Some(&(seen, bytes)) = SIZES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|sizes| sizes.get(path))
        && seen == modified
    {
        return Ok(bytes);
    }
    let bytes = migration::tree_bytes(path)?;
    let mut sizes = SIZES.lock().unwrap_or_else(|e| e.into_inner());
    let sizes = sizes.get_or_insert_with(HashMap::new);
    if sizes.len() >= 512 {
        sizes.clear();
    }
    sizes.insert(path.to_owned(), (modified, bytes));
    Ok(bytes)
}
fn references_component(settings: &ComponentSettings, id: &str) -> bool {
    [&settings.dxvk, &settings.vkd3d]
        .iter()
        .any(|choice| matches!(choice, ComponentChoice::Installed(value) if value == id))
}
fn safe_relative(path: &Path) -> Result<()> {
    ensure!(
        !path.as_os_str().is_empty()
            && path.components().all(|c| matches!(c, Component::Normal(_))),
        "Invalid component path"
    );
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
enum Original {
    Missing,
    File {
        backup: String,
        hash: String,
        mode: u32,
    },
    Symlink {
        target: PathBuf,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct AppliedFile {
    original: Original,
    hash: String,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct AppliedState {
    settings: ComponentSettings,
    files: BTreeMap<PathBuf, AppliedFile>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingChange {
    relative: PathBuf,
    before: Original,
    after_hash: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingComponents {
    operation_id: String,
    previous: AppliedState,
    next: AppliedState,
    changes: Vec<PendingChange>,
}
/// Runtime bindings are not the only dependency: resetting graphics can restore
/// an old Wine builtin symlink even after the prefix is bound to a newer Wine.
pub(crate) fn retains_wine_runtime(
    environment: &EnvironmentProfile,
    runtime: &Path,
    canonical: &Path,
) -> Result<bool> {
    let root = environment.prefix.join(".mygs-components");
    match fs::symlink_metadata(&root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
        Ok(meta) => ensure!(
            meta.is_dir() && !meta.file_type().is_symlink(),
            "Component reference directory is invalid"
        ),
    }
    fn optional<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
            Ok(_) => Ok(Some(read_record(path)?)),
        }
    }
    let prefix = environment.wine_prefix()?;
    let referenced = |relative: &Path, original: &Original| -> Result<bool> {
        safe_relative(relative)?;
        if let Original::Symlink { target } = original {
            let target = if target.is_absolute() {
                target.clone()
            } else {
                prefix
                    .join(relative)
                    .parent()
                    .context("Invalid component reference")?
                    .join(target)
            };
            return Ok(target.starts_with(runtime) || resolved_within(&target, canonical));
        }
        Ok(false)
    };
    if let Some(state) = optional::<AppliedState>(&root.join("state.json"))? {
        for (relative, file) in state.files {
            if referenced(&relative, &file.original)? {
                return Ok(true);
            }
        }
    }
    if let Some(pending) = optional::<PendingComponents>(&root.join("pending.json"))? {
        for state in [pending.previous, pending.next] {
            for (relative, file) in state.files {
                if referenced(&relative, &file.original)? {
                    return Ok(true);
                }
            }
        }
        for change in pending.changes {
            if referenced(&change.relative, &change.before)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn target_path(environment: &EnvironmentProfile, relative: &Path) -> Result<PathBuf> {
    safe_relative(relative)?;
    let wine_prefix = environment.wine_prefix()?;
    let mut path = wine_prefix.clone();
    for part in relative
        .parent()
        .context("Component target has no directory")?
        .components()
    {
        path.push(part.as_os_str());
        let metadata = fs::symlink_metadata(&path)
            .context("Initialize the Wine environment before changing components")?;
        ensure!(
            metadata.is_dir() && !metadata.file_type().is_symlink(),
            "Component path traverses a symlink"
        );
    }
    Ok(wine_prefix.join(relative))
}

pub(crate) fn component_overrides(
    environment: &EnvironmentProfile,
    runner: RunnerKind,
) -> Result<Vec<String>> {
    let has_installed = [&environment.components.dxvk, &environment.components.vkd3d]
        .iter()
        .any(|choice| matches!(choice, ComponentChoice::Installed(_)));
    ensure!(
        runner == RunnerKind::Wine || !has_installed,
        "Separate component packages require plain Wine"
    );
    let path = environment.prefix.join(".mygs-components/state.json");
    if !path.exists() {
        ensure!(
            !has_installed,
            "Apply the selected components before launching"
        );
        return Ok(vec![]);
    }
    let state: AppliedState = read_record(&path)?;
    ensure!(
        state.settings == environment.components,
        "Apply the selected components before launching"
    );
    let mut names = BTreeSet::new();
    for relative in state.files.keys() {
        let path = target_path(environment, relative)?;
        ensure!(path.is_file(), "An installed component DLL is missing");
        names.insert(
            relative
                .file_stem()
                .and_then(|s| s.to_str())
                .context("Invalid component DLL")?
                .to_owned(),
        );
    }
    Ok(names.into_iter().collect())
}

#[cfg(test)]
mod catalogue_failure_tests {
    use super::*;
    #[test]
    fn one_corrupt_component_does_not_hide_other_verified_packages() {
        let temp = tempfile::tempdir().unwrap();
        let manager = RuntimeManager::new(temp.path().to_path_buf());
        let directory = temp.path().join("components/dxvk-1");
        fs::create_dir_all(&directory).unwrap();
        let component = InstalledComponent {
            id: "dxvk-1".into(),
            kind: ComponentKind::Dxvk,
            version: "1".into(),
            directory: directory.clone(),
            architectures: vec![WindowsArch::Win64],
            source_url: "https://github.com/doitsujin/dxvk/releases/download/v1/dxvk.tar.gz".into(),
            sha256: "0".repeat(64),
            files: BTreeMap::from([("x64/d3d11.dll".into(), "0".repeat(64))]),
        };
        fs::write(
            directory.join("mygs-component.json"),
            serde_json::to_vec(&component).unwrap(),
        )
        .unwrap();
        let broken = temp.path().join("components/broken");
        fs::create_dir(&broken).unwrap();
        fs::write(broken.join("mygs-component.json"), b"not json").unwrap();
        let packages = manager.installed_components().unwrap();
        assert_eq!(packages.len(), 1);
        assert_eq!(packages[0].id, "dxvk-1");
    }
    #[test]
    fn runtime_removal_preserves_component_rollback_symlink_dependencies() {
        for pending in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let config = temp.path().join("config");
            CompatibilityConfig {
                default_runner: RunnerKind::Native,
                ..Default::default()
            }
            .save(&config)
            .unwrap();
            let manager =
                RuntimeManager::with_config_root(temp.path().join("runtimes"), config.clone());
            let package = manager.root.join("wine-old");
            fs::create_dir_all(&package).unwrap();
            let executable = package.join("wine");
            fs::write(&executable, b"fixture, never execute").unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            fs::write(
                package.join("mygs-runtime.json"),
                serde_json::to_vec(&Installed {
                    id: "wine-old".into(),
                    kind: "wine".into(),
                    version: "old".into(),
                    executable,
                })
                .unwrap(),
            )
            .unwrap();
            let builtin = package.join("d3d11.dll");
            fs::write(&builtin, b"old builtin retained for reset").unwrap();
            let store = EnvironmentStore::new(config.clone(), temp.path().join("data"));
            let environment = store.create("game", WindowsArch::Win64).unwrap();
            let prefix = environment.wine_prefix().unwrap();
            fs::create_dir_all(prefix.join("drive_c/windows/system32")).unwrap();
            let relative = "drive_c/windows/system32/d3d11.dll";
            fs::write(prefix.join(relative), b"replacement component").unwrap();
            // As older versions wrote them; nothing writes these files now.
            let original = serde_json::json!({"Symlink": {"target": builtin}});
            let settings = serde_json::json!({"dxvk": "runnerDefault", "vkd3d": "runnerDefault"});
            let (file, old) = if pending {
                let none = serde_json::json!({"settings": settings, "files": {}});
                let change = serde_json::json!({
                    "relative": relative, "before": original, "after_hash": null
                });
                let old = serde_json::json!({
                    "operation_id": "pending", "previous": none, "next": none, "changes": [change]
                });
                ("pending.json", old)
            } else {
                let applied = serde_json::json!({"original": original, "hash": "fixture"});
                let old = serde_json::json!({"settings": settings, "files": {relative: applied}});
                ("state.json", old)
            };
            let root = environment.prefix.join(".mygs-components");
            fs::create_dir(&root).unwrap();
            fs::write(root.join(file), old.to_string()).unwrap();
            assert_eq!(environment.ensure_ready().is_err(), pending);
            assert!(
                manager.remove("wine-old", &config).is_err(),
                "A rollback would restore a dangling DLL link"
            );
            assert_eq!(
                fs::read(builtin).unwrap(),
                b"old builtin retained for reset"
            );
        }
    }
    /// A setup whose DXVK an older version applied still launches with it.
    #[test]
    fn an_applied_component_from_an_older_version_still_reaches_the_launch() {
        let temp = tempfile::tempdir().unwrap();
        let store = EnvironmentStore::new(temp.path().join("config"), temp.path().join("data"));
        let mut environment = store.create("game", WindowsArch::Win64).unwrap();
        let system = environment.prefix.join("drive_c/windows/system32");
        fs::create_dir_all(&system).unwrap();
        fs::write(system.join("d3d11.dll"), b"dxvk").unwrap();
        let root = environment.prefix.join(".mygs-components");
        fs::create_dir(&root).unwrap();
        fs::write(
            root.join("state.json"),
            r#"{
  "settings": { "dxvk": { "installed": "dxvk-1" }, "vkd3d": "runnerDefault" },
  "files": {
    "drive_c/windows/system32/d3d11.dll": {
      "original": { "File": { "backup": "originals/apply-0", "hash": "aa", "mode": 420 } },
      "hash": "bb"
    },
    "drive_c/windows/system32/dxgi.dll": { "original": "Missing", "hash": "cc" }
  }
}"#,
        )
        .unwrap();
        let overrides = |environment: &EnvironmentProfile| {
            component_overrides(environment, RunnerKind::Wine).map_err(|e| e.to_string())
        };
        assert!(overrides(&environment).unwrap_err().contains("Apply"));
        environment.components.dxvk = ComponentChoice::Installed("dxvk-1".into());
        assert!(overrides(&environment).unwrap_err().contains("missing"));
        fs::write(system.join("dxgi.dll"), b"dxvk").unwrap();
        assert_eq!(overrides(&environment).unwrap(), ["d3d11", "dxgi"]);
        assert!(component_overrides(&environment, RunnerKind::Proton).is_err());
    }
}
