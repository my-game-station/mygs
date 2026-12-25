//! A private one-app core view. References never grant installation ownership.
use crate::standalone::RuntimeConfig;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    io::{Read, Write},
    os::fd::FromRawFd,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReferenceMapping {
    pub content_path: PathBuf,
    pub compat_data_path: Option<PathBuf>,
    /// A native game's progress record roots (the real HOME and XDG roots). Its Linux
    /// Cloud roots are mounted from here over the core's home, so the core's own Cloud
    /// sync reads and writes the game's recorded progress. None keeps the core's home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_roots: Option<mygs_library::progress::HomeRoots>,
    /// Steam's selected Proton for a game in Steam's own prefix (no MyGS environment).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compat_tool: Option<PathBuf>,
    /// Current shared installations resolved for this launch by the Steam helper.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared: Vec<crate::install_script::SharedScripts>,
}
impl ReferenceMapping {
    /// The mapping of a launch from its recipe. A launch and its warm-up both build
    /// it here, so the core they share has one fingerprint.
    pub fn for_launch(
        content_path: PathBuf,
        compat_data_path: Option<PathBuf>,
        mygs_environment: bool,
        executable: &Path,
        args: &[String],
    ) -> Self {
        Self {
            // Steam's own prefix runs with Steam's selected tool, the recipe's executable.
            compat_tool: (compat_data_path.is_some() && !mygs_environment)
                .then(|| steam_tool_of(executable, args))
                .flatten(),
            content_path,
            compat_data_path,
            native_roots: None,
            shared: Vec::new(),
        }
    }
}
/// Every core's /dev, after its root mount: no hidraw, input, uinput or uhid, so
/// steamclient's controller manager never takes a pad from a Steam Input game.
/// The host's /dev/shm stays shared for the game's Steam IPC, and the GPU nodes (/dev/dri,
/// /dev/nvidia*) stay so steamclient still identifies the GPU for its shader cache.
pub(crate) fn no_input_devices() -> Vec<OsString> {
    let mut args: Vec<OsString> = ["--dev", "/dev", "--dev-bind", "/dev/shm", "/dev/shm"]
        .map(Into::into)
        .into();
    args.extend(["--dev-bind-try", "/dev/dri", "/dev/dri"].map(Into::into));
    let mut nvidia: Vec<PathBuf> = std::fs::read_dir("/dev")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("nvidia"))
        .map(|entry| entry.path())
        .collect();
    nvidia.sort();
    for node in nvidia {
        args.extend(["--dev-bind-try".into(), node.clone().into(), node.into()]);
    }
    args
}
/// The root mount, then a fresh /dev, then the host's /dev/shm, and no host /dev.
#[cfg(test)]
pub(crate) fn assert_no_input_devices(args: &[OsString]) {
    let at = |mount: [&str; 3]| args.windows(3).rposition(|w| w == mount);
    let root = at(["--dev-bind", "/", "/"])
        .or(at(["--ro-bind", "/", "/"]))
        .expect("root mount");
    let dev = args
        .windows(2)
        .position(|w| w == ["--dev", "/dev"])
        .expect("--dev /dev");
    let shm = at(["--dev-bind", "/dev/shm", "/dev/shm"]).expect("host /dev/shm");
    assert!(root < dev && dev < shm, "{args:?}");
    for kind in ["--dev-bind", "--bind", "--ro-bind"] {
        assert!(at([kind, "/dev", "/dev"]).is_none(), "{args:?}");
    }
    let bound = |arg: &OsString| {
        let arg = arg.to_string_lossy();
        ["/dev/input", "/dev/hidraw", "/dev/uinput", "/dev/uhid"]
            .iter()
            .any(|node| arg.starts_with(node))
    };
    assert!(!args.iter().any(bound), "{args:?}");
}
/// Steam's Proton in a recipe, which a local presentation may have wrapped in gamescope.
pub fn steam_tool_of(executable: &Path, args: &[String]) -> Option<PathBuf> {
    std::iter::once(executable.to_path_buf())
        .chain(args.iter().map(PathBuf::from))
        .find(|path| path.is_absolute() && path.file_name().is_some_and(|name| name == "proton"))
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SaveRoot {
    /// Where the core expects the save folder at its host path: the rule's own spelling.
    pub source: PathBuf,
    pub target: PathBuf,
    /// The folder on disk when the game spelled it another way (Wine finds any letter case).
    /// The core is shown this folder at `source` and `target`; the host reads it here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<PathBuf>,
}
impl SaveRoot {
    /// The folder on this host that holds the saves.
    pub fn on_disk(&self) -> &Path {
        self.disk.as_deref().unwrap_or(&self.source)
    }
}
/// Where the host reads a path of the core's view. A record's native roots are at their
/// core path only inside the core's mounts; outside, that path is the core's empty home.
pub(crate) fn host_path(save_roots: &[SaveRoot], core: &Path) -> PathBuf {
    mapped_path(save_roots, core).unwrap_or_else(|| core.to_owned())
}
/// The host path of a core path under one of the save roots; `None` for any other path.
pub(crate) fn mapped_path(save_roots: &[SaveRoot], core: &Path) -> Option<PathBuf> {
    save_roots
        .iter()
        // The core sees each root at its target and at its source; both name the folder on disk.
        .flat_map(|root| [(root, &root.target), (root, &root.source)])
        .filter_map(|(root, seen)| Some((root, seen, core.strip_prefix(seen).ok()?)))
        .max_by_key(|(_, seen, _)| seen.as_os_str().len())
        .map(|(root, _, rest)| match rest.as_os_str().is_empty() {
            true => root.on_disk().to_owned(),
            false => root.on_disk().join(rest),
        })
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
struct Identity {
    path: PathBuf,
    device: u64,
    inode: u64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AliasReceipt {
    alias: PathBuf,
    target: PathBuf,
    device: u64,
    inode: u64,
    target_device: u64,
    target_inode: u64,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatTool {
    pub app_id: u32,
    pub path: PathBuf,
    pub script_sha256: String,
    pub manifest_sha256: String,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SoftwareReference {
    pub app_id: u32,
    pub source_path: PathBuf,
    pub core_path: PathBuf,
    #[serde(skip)]
    pub(crate) shared: bool,
    #[serde(skip)]
    manifest: Vec<u8>,
    #[serde(skip)]
    proof: Value,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferencePlan {
    pub app_id: u32,
    pub steam_id: String,
    pub home: PathBuf,
    pub steam_root: PathBuf,
    pub content_path: PathBuf,
    pub compat_data_path: Option<PathBuf>,
    pub core_content_path: PathBuf,
    pub core_compat_data_path: Option<PathBuf>,
    pub compat_tool: Option<CompatTool>,
    pub software: Vec<SoftwareReference>,
    pub save_roots: Vec<SaveRoot>,
    pub fingerprint: String,
    #[serde(skip)]
    source_root: PathBuf,
    #[serde(skip)]
    attested_dependencies: Vec<u32>,
    #[serde(skip)]
    binary: PathBuf,
    #[serde(skip)]
    provenance: Value,
    identities: Vec<Identity>,
    #[serde(skip)]
    manifest: Vec<u8>,
    #[serde(skip)]
    runtime_directory: Option<PathBuf>,
    #[serde(skip)]
    native_roots: Option<mygs_library::progress::HomeRoots>,
    #[serde(skip)]
    pub(crate) shared: Vec<crate::install_script::SharedScripts>,
}
fn safe(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute()
            && path.parent().is_some()
            && path.as_os_str().len() <= 4096
            && !path
                .as_os_str()
                .as_encoded_bytes()
                .iter()
                .any(|b| *b < 32 || *b == 127)
            && !path
                .components()
                .any(|p| matches!(p, Component::CurDir | Component::ParentDir)),
        "cloud_path_unverified"
    );
    Ok(())
}
fn no_links(path: &Path) -> Result<()> {
    safe(path)?;
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(meta) => ensure!(!meta.file_type().is_symlink(), "cloud_path_unverified"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}
// Refuse links during traversal itself, including a parent replaced after a check.
fn open_no_links(path: &Path, flags: i32) -> Result<fs::File> {
    #[repr(C)]
    struct OpenHow {
        flags: u64,
        mode: u64,
        resolve: u64,
    }
    let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())?;
    let how = OpenHow {
        flags: (flags | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK) as u64,
        mode: 0,
        resolve: 4,
    };
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            libc::AT_FDCWD,
            path.as_ptr(),
            &how,
            std::mem::size_of::<OpenHow>(),
        )
    };
    ensure!(
        fd >= 0,
        "cloud_path_unverified: {}",
        std::io::Error::last_os_error()
    );
    Ok(unsafe { fs::File::from_raw_fd(fd as i32) })
}
fn directory(path: &Path, owned: bool) -> Result<Identity> {
    no_links(path)?;
    let meta = open_no_links(path, libc::O_RDONLY | libc::O_DIRECTORY)?.metadata()?;
    ensure!(meta.is_dir(), "cloud_directory_unavailable");
    if owned {
        ensure!(
            meta.uid() == unsafe { libc::geteuid() } && meta.permissions().mode() & 0o022 == 0,
            "cloud_directory_not_owned"
        );
    }
    Ok(Identity {
        path: path.into(),
        device: meta.dev(),
        inode: meta.ino(),
    })
}
fn read(path: &Path, max: u64) -> Result<Vec<u8>> {
    no_links(path)?;
    let file = open_no_links(path, libc::O_RDONLY)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= max,
        "cloud_metadata_unverified"
    );
    let mut bytes = vec![];
    file.take(max + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= max, "cloud_metadata_unverified");
    Ok(bytes)
}
fn json_read(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&read(path, 1024 * 1024)?)?)
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn numeric(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}
/// A Steam Cloud root override that applies on the platform the game runs as.
#[derive(Debug, PartialEq)]
struct RootOverride {
    /// The root used instead, lower case.
    root: String,
    /// Prepended to the rule's path.
    add: String,
    /// `find` prefixes of the rule's path replaced by `replace`, in order.
    transforms: Vec<(String, String)>,
}
impl RootOverride {
    fn apply(&self, path: &str) -> String {
        let mut path = path.to_owned();
        for (find, replace) in &self.transforms {
            if path == *find {
                path = replace.clone();
            } else if let Some(rest) = path.strip_prefix(&format!("{find}/")) {
                path = format!("{replace}/{rest}");
            }
        }
        if self.add.is_empty() {
            path
        } else {
            format!("{}/{path}", self.add)
        }
    }
}
/// The `ufs.rootoverrides` that apply to a Windows or a native Linux run, by the root they
/// replace. One for another platform is skipped; anything not understood is refused.
fn root_overrides(ufs: &Value, windows: bool) -> Result<BTreeMap<String, RootOverride>> {
    let mut active = BTreeMap::new();
    let Some(rules) = ufs.get("rootoverrides") else {
        return Ok(active);
    };
    let platform = if windows { "windows" } else { "linux" };
    for rule in rules
        .as_object()
        .context("cloud_root_override_unverified")?
        .values()
    {
        let text = |key: &str| rule.get(key).and_then(Value::as_str);
        ensure!(
            text("oscompare") == Some("="),
            "cloud_root_override_unverified"
        );
        let os = text("os").context("cloud_root_override_unverified")?;
        ensure!(
            matches!(
                os.to_ascii_lowercase().as_str(),
                "windows" | "linux" | "macos"
            ),
            "cloud_root_override_unverified"
        );
        if !os.eq_ignore_ascii_case(platform) {
            continue;
        }
        let from = text("root").context("cloud_root_override_unverified")?;
        let to = text("useinstead").context("cloud_root_override_unverified")?;
        let mut transforms = vec![];
        if let Some(list) = rule.get("pathtransforms") {
            for transform in list
                .as_object()
                .context("cloud_root_override_unverified")?
                .values()
            {
                let part = |key: &str| -> Result<String> {
                    let value = relative(
                        transform
                            .get(key)
                            .and_then(Value::as_str)
                            .context("cloud_root_override_unverified")?,
                    )?;
                    ensure!(!value.is_empty(), "cloud_root_override_unverified");
                    Ok(value.to_owned())
                };
                transforms.push((part("find")?, part("replace")?));
            }
        }
        let add = relative(text("addpath").unwrap_or(""))?.to_owned();
        let replaced = active.insert(
            from.to_ascii_lowercase(),
            RootOverride {
                root: to.to_ascii_lowercase(),
                add,
                transforms,
            },
        );
        ensure!(replaced.is_none(), "cloud_root_override_unverified");
    }
    Ok(active)
}
fn relative(value: &str) -> Result<&str> {
    let value = value.trim_end_matches('/');
    ensure!(
        value.len() <= 4096
            && !value.starts_with('/')
            && !value.contains(['\\', ':', '{', '}', '*', '?'])
            && !value.chars().any(char::is_control)
            && !value.split('/').any(|p| matches!(p, "." | "..")),
        "cloud_path_unverified"
    );
    Ok(value)
}
fn private(path: &Path) -> Result<()> {
    no_links(path)?;
    if !path.try_exists()? {
        fs::DirBuilder::new().mode(0o700).create(path)?;
    }
    directory(path, true)?;
    ensure!(
        fs::metadata(path)?.permissions().mode() & 0o077 == 0,
        "cloud_directory_not_private"
    );
    Ok(())
}
use std::os::unix::fs::DirBuilderExt;
/// A game that never ran has no save folder yet. Create the missing
/// part privately, like the game would, only below its MyGS-owned root: `relative()`
/// already refused `..` and absolute parts, and every component is opened without
/// following a link, so a link anywhere on the way refuses instead of escaping.
/// Without `create` (a read-only readiness build) a missing root only reports
/// `cloud_save_root_missing`.
/// The save root as it is on disk. Under a Windows drive each folder may already exist in
/// another letter case (BioShock Remastered's rule says `BioShock`, the game writes
/// `Bioshock`): Wine opens that folder, so the save root is that folder. Two spellings of
/// one folder are refused, since the game could write to either. A folder still missing is
/// created under `anchor` only when `create`, and so is the anchor itself: a new Windows
/// environment has no drive until Proton first runs, yet Cloud must fill it before that.
fn save_root_on_disk(
    anchor: &Path,
    source: &Path,
    create: bool,
    any_case: bool,
) -> Result<PathBuf> {
    let exists = |path: &Path| match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(anyhow::Error::from(e)),
    };
    if !any_case && exists(source)? {
        return Ok(source.into());
    }
    let tail = source
        .strip_prefix(anchor)
        .context("cloud_path_unverified")?;
    no_links(source)?;
    if !exists(anchor)? {
        ensure!(create, "cloud_save_root_missing");
        directory(anchor.parent().context("cloud_path_unverified")?, true)?;
        mygs_runners::create_directory_no_symlinks(anchor).context("cloud_path_unverified")?;
    }
    directory(anchor, true)?;
    let mut path = anchor.to_path_buf();
    let mut missing = false;
    for part in tail.components() {
        let Component::Normal(name) = part else {
            bail!("cloud_path_unverified");
        };
        if missing || !any_case {
            path.push(name);
            missing = missing || !exists(&path)?;
            continue;
        }
        let wanted = name.to_string_lossy().to_lowercase();
        let mut found = vec![];
        for entry in fs::read_dir(&path)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().to_lowercase() == wanted {
                found.push(entry.file_name());
            }
        }
        if found.len() > 1 {
            let mut kept = vec![];
            for candidate in &found {
                if !holds_no_saves(&path.join(candidate))? {
                    kept.push(candidate.clone());
                }
            }
            if kept.is_empty() {
                // Every spelling is a stray. The rule's own spelling is what older builds
                // made, so the one other spelling is the game's; with several, the rule's.
                found.sort();
                let others: Vec<usize> = (0..found.len())
                    .filter(|&i| found[i].as_os_str() != name)
                    .collect();
                let pick = match others.as_slice() {
                    [only] => *only,
                    _ => found
                        .iter()
                        .position(|f| f.as_os_str() == name)
                        .unwrap_or(0),
                };
                kept.push(found.swap_remove(pick));
            }
            found = kept;
        }
        ensure!(
            found.len() <= 1,
            "cloud_path_unverified: a save folder exists in two letter cases"
        );
        match found.pop() {
            Some(existing) => path.push(existing),
            None => {
                path.push(name);
                missing = true;
            }
        }
    }
    if missing {
        ensure!(create, "cloud_save_root_missing");
        no_links(&path)?;
        mygs_runners::create_directory_no_symlinks(&path).context("cloud_path_unverified")?;
    }
    Ok(path)
}
/// The folder the game uses for `path` under a Wine prefix's drive, found as a plan finds a
/// save root (any letter case, strays ignored) and never created. A path outside the drive,
/// or not on disk in any spelling, comes back as given.
pub(crate) fn game_spelling(prefix: &Path, path: &Path) -> Result<PathBuf> {
    let pfx = prefix.join("pfx");
    let drive = match fs::symlink_metadata(&pfx) {
        Ok(meta) if !meta.file_type().is_symlink() => pfx.join("drive_c"),
        _ => prefix.join("drive_c"),
    };
    if !path.starts_with(&drive) || !drive.is_dir() {
        return Ok(path.into());
    }
    match save_root_on_disk(&drive, path, false, true) {
        Err(e) if e.to_string().starts_with("cloud_save_root_missing") => Ok(path.into()),
        found => found,
    }
}
/// A folder with no file but Steam's `steam_autocloud.vdf` marker: earlier MyGS builds made
/// the rule's spelling before the game first saved, and Steam left only its marker there.
fn holds_no_saves(folder: &Path) -> Result<bool> {
    let mut pending = vec![folder.to_path_buf()];
    let mut seen = 0;
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            seen += 1;
            let kind = entry.file_type()?;
            if seen > 64 {
                return Ok(false);
            } else if kind.is_dir() {
                pending.push(entry.path());
            } else if !(kind.is_file() && entry.file_name() == "steam_autocloud.vdf") {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
fn owned_child(parent: &Path, name: &str) -> Result<PathBuf> {
    let path = parent.join(name);
    no_links(&path)?;
    if !path.try_exists()? {
        fs::DirBuilder::new().mode(0o700).create(&path)?;
    }
    directory(&path, true)?;
    Ok(path)
}
fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    no_links(path)?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(path.parent().context("cloud_path_unverified")?)?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}
fn vdf_string(value: &Value) -> String {
    fn write(value: &Value, output: &mut String) {
        for (key, value) in value.as_object().expect("internal VDF object") {
            output.push_str(&format!("{} ", serde_json::to_string(key).unwrap()));
            if value.is_object() {
                output.push_str("{\n");
                write(value, output);
                output.push_str("}\n");
            } else {
                output.push_str(
                    &serde_json::to_string(value.as_str().expect("internal VDF string")).unwrap(),
                );
                output.push('\n');
            }
        }
    }
    let mut output = String::new();
    write(value, &mut output);
    output
}
// The prepared profile selects a concrete executable. Its completed ACF, in
// that executable's own Steam library, supplies the AppID without a name guess.
fn verified_compat_tool(
    source_root: &Path,
    path: &Path,
    identities: &mut Vec<Identity>,
) -> Result<(CompatTool, Value)> {
    ensure!(
        path.file_name().is_some_and(|name| name == "proton"),
        "compat_tool_unverified"
    );
    let tool = path.parent().context("compat_tool_unverified")?;
    let identity = directory(tool, true)?;
    let common = tool.parent().context("compat_tool_unverified")?;
    let apps = common.parent().context("compat_tool_unverified")?;
    ensure!(
        common.file_name().is_some_and(|name| name == "common")
            && apps.file_name().is_some_and(|name| name == "steamapps"),
        "compat_tool_unverified"
    );
    let script = read(path, 16 * 1024 * 1024)?;
    let script_meta = open_no_links(path, libc::O_RDONLY)?.metadata()?;
    ensure!(
        script_meta.uid() == unsafe { libc::geteuid() }
            && script_meta.permissions().mode() & 0o022 == 0
            && script_meta.permissions().mode() & 0o111 != 0,
        "compat_tool_unverified"
    );
    let manifest = read(&tool.join("toolmanifest.vdf"), 1024 * 1024)?;
    let parsed = crate::vdf::parse(&manifest).context("compat_tool_unverified")?;
    ensure!(
        parsed.get("manifest").is_some_and(Value::is_object),
        "compat_tool_unverified"
    );
    let mut selected = None;
    for (index, entry) in fs::read_dir(apps)?.enumerate() {
        ensure!(index < 4096, "compat_tool_unverified");
        let entry = entry?;
        let name = entry.file_name();
        let Some(app) = name
            .to_str()
            .and_then(|name| name.strip_prefix("appmanifest_"))
            .and_then(|name| name.strip_suffix(".acf"))
        else {
            continue;
        };
        if crate::valid_app(app).is_err() {
            continue;
        }
        let Ok(bytes) = read(&entry.path(), 2 * 1024 * 1024) else {
            continue;
        };
        let Some(parsed) = crate::vdf::parse(&bytes) else {
            continue;
        };
        if parsed
            .get("AppState")
            .and_then(|state| state.get("installdir"))
            .and_then(Value::as_str)
            != tool.file_name().and_then(|name| name.to_str())
        {
            continue;
        }
        let installation = crate::installation::inspect_installation(source_root, app, tool)?;
        ensure!(
            (installation.installed || installation.update_queued)
                && numeric(&installation.build_id)
                && !installation.depots.is_empty()
                && (installation.manager != crate::installation::Manager::Mygs
                    || installation.mutation_allowed),
            "compat_tool_unverified"
        );
        ensure!(selected.is_none(), "compat_tool_unverified");
        selected = Some((
            app.parse()?,
            json!({"acfSha256":hash(&bytes),"installation":installation}),
        ));
    }
    let (app_id, proof) = selected.context("compat_tool_unverified")?;
    identities.push(identity);
    Ok((
        CompatTool {
            app_id,
            path: path.to_path_buf(),
            script_sha256: hash(&script),
            manifest_sha256: hash(&manifest),
        },
        proof,
    ))
}
struct SoftwareBuilder<'a> {
    source_root: &'a Path,
    config: &'a RuntimeConfig,
    roots: &'a [PathBuf],
    game: u32,
    compat_tool: Option<&'a CompatTool>,
    identities: &'a mut Vec<Identity>,
    references: BTreeMap<u32, SoftwareReference>,
    visiting: BTreeSet<u32>,
}
impl SoftwareBuilder<'_> {
    fn visit(&mut self, id: u32) -> Result<()> {
        crate::valid_app(&id.to_string())?;
        ensure!(
            id != self.game && !self.visiting.contains(&id),
            "software_dependency_cycle"
        );
        if self.references.contains_key(&id) {
            return Ok(());
        }
        ensure!(
            self.references.len() + self.visiting.len() < 32 && self.visiting.len() < 16,
            "software_dependency_limit"
        );
        self.visiting.insert(id);
        let selected_tool = self.compat_tool.filter(|tool| tool.app_id == id);
        // A MyGS shared copy in another library is no Steam installation of this app.
        let records = crate::installation::registry(self.source_root)?;
        let mygs_shared = |dir: &Path| {
            records.as_object().is_some_and(|records| {
                records.values().any(|record| {
                    record["shared"] == true
                        && record["installDir"].as_str().is_some_and(|recorded| {
                            Path::new(recorded) == dir
                                || Path::new(recorded).canonicalize().ok().as_deref() == Some(dir)
                        })
                })
            })
        };
        let mut installed = crate::installation::installation_references(
            self.source_root,
            &id.to_string(),
            self.roots,
        )?
        .into_iter()
        .filter(|reference| {
            // A queued Steam update leaves the recorded build in place until it downloads.
            (reference.installed || reference.update_queued)
                && numeric(&reference.build_id)
                && !reference.depots.is_empty()
                && (reference.manager != crate::installation::Manager::Mygs
                    || reference.mutation_allowed)
                && !mygs_shared(&reference.install_dir)
                && !reference.install_dir.starts_with(&self.config.root)
                && !reference.install_dir.starts_with(&self.config.home)
                && !self.config.root.starts_with(&reference.install_dir)
                && !self.config.home.starts_with(&reference.install_dir)
                && selected_tool
                    .is_none_or(|tool| tool.path.parent() == Some(reference.install_dir.as_path()))
        })
        .collect::<Vec<_>>();
        ensure!(installed.len() == 1, "software_reference_unverified");
        let installed = installed.remove(0);
        // The SDK attests dependency IDs; cached public appinfo independently
        // classifies installed content. A provisional private ACF is never proof.
        let wanted = BTreeSet::from([id]);
        ensure!(
            self.roots
                .iter()
                .chain(std::iter::once(&self.config.root))
                .any(|root| {
                    crate::appinfo::read_apps(root, &wanted)
                        .ok()
                        .and_then(|mut apps| apps.remove(&id))
                        .and_then(|info| {
                            info.get("common")
                                .and_then(|common| common.get("type"))
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                        })
                        .is_some_and(|kind| kind.eq_ignore_ascii_case("tool"))
                }),
            "software_metadata_unverified"
        );
        let source = installed.install_dir.clone();
        self.identities.push(directory(&source, true)?);
        let apps = source
            .parent()
            .and_then(Path::parent)
            .context("software_reference_unverified")?;
        let bytes = read(&apps.join(format!("appmanifest_{id}.acf")), 2 * 1024 * 1024)?;
        let parsed = crate::vdf::parse(&bytes).context("software_reference_unverified")?;
        let state = parsed
            .get("AppState")
            .context("software_reference_unverified")?;
        let folder = state["installdir"]
            .as_str()
            .context("software_reference_unverified")?;
        relative(folder)?;
        ensure!(
            !folder.is_empty() && !folder.contains('/'),
            "software_reference_unverified"
        );
        ensure!(
            state.get("Universe").and_then(Value::as_str).unwrap_or("1") == "1",
            "software_reference_unverified"
        );
        let name = state.get("name").and_then(Value::as_str).unwrap_or(folder);
        ensure!(
            !name.is_empty() && name.len() <= 1024 && !name.chars().any(char::is_control),
            "software_reference_unverified"
        );
        let manifest = vdf_string(&json!({"AppState":{"appid":id.to_string(),"Universe":"1","name":name,"installdir":folder,"StateFlags":"4","buildid":installed.build_id,"InstalledDepots":state["InstalledDepots"]}})).into_bytes();
        let tool_manifest = source.join("toolmanifest.vdf");
        let tool_bytes = match fs::symlink_metadata(&tool_manifest) {
            Ok(_) => Some(read(&tool_manifest, 1024 * 1024)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        if let Some(bytes) = &tool_bytes {
            let parsed = crate::vdf::parse(bytes).context("software_reference_unverified")?;
            let manifest = parsed
                .get("manifest")
                .and_then(Value::as_object)
                .context("software_reference_unverified")?;
            if let Some(required) = manifest.get("require_tool_appid") {
                let app = required.as_str().context("software_reference_unverified")?;
                crate::valid_app(app)?;
                self.visit(app.parse()?)?;
            }
        }
        let core = self.config.root.join("steamapps/common").join(folder);
        ensure!(
            !self
                .references
                .values()
                .any(|other| other.core_path == core),
            "software_reference_collision"
        );
        self.references.insert(id, SoftwareReference {app_id:id,source_path:source,core_path:core,shared:false,manifest:manifest.clone(),
            proof:json!({"installation":installed,"sourceManifestSha256":hash(&bytes),"projectedManifestSha256":hash(&manifest),"toolManifestSha256":tool_bytes.as_ref().map(|bytes|hash(bytes))})});
        self.visiting.remove(&id);
        Ok(())
    }
}

fn shared_references(
    source_root: &Path,
    config: &RuntimeConfig,
    mapping: &ReferenceMapping,
    core_content: &Path,
    game: u32,
    identities: &mut Vec<Identity>,
) -> Result<BTreeMap<u32, SoftwareReference>> {
    let mut references: BTreeMap<u32, SoftwareReference> = BTreeMap::new();
    if mapping.shared.is_empty() {
        return Ok(references);
    }
    ensure!(mapping.shared.len() <= 32, "software_dependency_limit");
    let library = mapping
        .content_path
        .ancestors()
        .nth(3)
        .context("shared_reference_unverified")?;
    let scope = hash(library.as_os_str().as_encoded_bytes());
    let records = crate::installation::registry(source_root)?;
    for shared in &mapping.shared {
        crate::valid_app(&shared.app)?;
        let id = shared.app.parse::<u32>()?;
        let record = &records[format!("shared-{id}-{scope}")];
        let source = &shared.install;
        let recorded_depots = record["depots"].as_array().and_then(|depots| {
            depots
                .iter()
                .map(|depot| Some((depot["depotId"].as_str()?, depot["manifestId"].as_str()?)))
                .collect::<Option<BTreeMap<_, _>>>()
        });
        if record["shared"] != true
            || record["appId"].as_str() != Some(shared.app.as_str())
            || record["installDir"].as_str().map(Path::new) != Some(source)
            || record["pending"] == true
            || record["uninstalling"] == true
            || recorded_depots.is_none_or(|depots| {
                depots.is_empty()
                    || !depots.into_iter().eq(shared
                        .depot_manifests
                        .iter()
                        .map(|(depot, manifest)| (depot.as_str(), manifest.as_str())))
            })
            || !source.try_exists()?
        {
            continue;
        }
        ensure!(
            id != game
                && source != &mapping.content_path
                && source.parent() == mapping.content_path.parent()
                && [&config.root, &config.home]
                    .iter()
                    .all(|path| { !source.starts_with(path) && !path.starts_with(source) }),
            "shared_reference_unverified"
        );
        let folder = source
            .file_name()
            .and_then(|name| name.to_str())
            .context("shared_reference_unverified")?;
        relative(folder)?;
        ensure!(
            !folder.starts_with('.') && !folder.contains('"'),
            "shared_reference_unverified"
        );
        let core_path = core_content.with_file_name(folder);
        ensure!(
            core_path != core_content
                && !references
                    .values()
                    .any(|other| other.core_path == core_path)
                && !references.contains_key(&id),
            "software_reference_collision"
        );
        identities.push(directory(source, true)?);
        let mut depots = serde_json::Map::new();
        for (depot, manifest) in &shared.depot_manifests {
            crate::valid_app(depot)?;
            ensure!(numeric(manifest), "shared_reference_unverified");
            depots.insert(depot.clone(), json!({"manifest": manifest}));
        }
        // The helper keeps shared installs in its private registry without a source ACF.
        let mut state = json!({
            "appid": id.to_string(), "Universe": "1", "name": folder, "installdir": folder,
            "StateFlags": "4", "InstalledDepots": depots
        });
        if let Some(build) = record["version"].as_str().filter(|build| numeric(build)) {
            state["buildid"] = json!(build);
        }
        let manifest = vdf_string(&json!({"AppState": state})).into_bytes();
        references.insert(
            id,
            SoftwareReference {
                app_id: id,
                source_path: source.clone(),
                core_path,
                shared: true,
                proof: json!({"projectedManifestSha256": hash(&manifest)}),
                manifest,
            },
        );
    }
    Ok(references)
}

impl ReferencePlan {
    pub fn build(
        source_root: &Path,
        config: &RuntimeConfig,
        app: &str,
        account: &str,
        mapping: &ReferenceMapping,
    ) -> Result<Self> {
        Self::build_with_dependencies(source_root, config, app, account, mapping, &[])
    }
    /// IDs must come from the authenticated SDK preflight, never a caller mapping.
    /// For a launch: creates a save root the game has not made yet.
    pub fn build_with_dependencies(
        source_root: &Path,
        config: &RuntimeConfig,
        app: &str,
        account: &str,
        mapping: &ReferenceMapping,
        ids: &[u32],
    ) -> Result<Self> {
        Self::build_inner(source_root, config, app, account, mapping, ids, true)
    }
    /// A read-only build for readiness: writes nothing, and a save root the game has not
    /// made yet fails with `cloud_save_root_missing` (the launch creates it).
    pub fn inspect(
        source_root: &Path,
        config: &RuntimeConfig,
        app: &str,
        account: &str,
        mapping: &ReferenceMapping,
    ) -> Result<Self> {
        Self::build_inner(source_root, config, app, account, mapping, &[], false)
    }
    fn build_inner(
        source_root: &Path,
        config: &RuntimeConfig,
        app: &str,
        account: &str,
        mapping: &ReferenceMapping,
        ids: &[u32],
        create_save_roots: bool,
    ) -> Result<Self> {
        ensure!(ids.len() <= 32, "software_dependency_limit");
        crate::valid_app(app)?;
        ensure!(
            account.len() == 17 && numeric(account) && account.parse::<u64>().is_ok(),
            "account_mismatch"
        );
        let mut identities = vec![
            directory(source_root, true)?,
            directory(&config.root, true)?,
            directory(&config.home, true)?,
            directory(&mapping.content_path, false)?,
        ];
        ensure!(
            fs::metadata(&config.home)?.permissions().mode() & 0o077 == 0
                && fs::metadata(&config.root)?.permissions().mode() & 0o077 == 0,
            "cloud_directory_not_private"
        );
        ensure!(
            !config.root.starts_with(&config.home) && !config.home.starts_with(&config.root),
            "cloud_path_unverified"
        );
        let marker = json_read(&config.home.join(".mygs-steam-account.json"))?;
        ensure!(
            marker == json!({"version":1,"steamId":account}),
            "account_mismatch"
        );
        ensure!(
            !config.root.starts_with(&mapping.content_path)
                && !config.home.starts_with(&mapping.content_path),
            "cloud_path_unverified"
        );
        let mut roots = crate::steam::default_roots();
        roots.extend(crate::steam::configured_library_roots(
            &source_root.join("storage.json"),
        ));
        if let Ok(settings) = crate::content::load(source_root) {
            roots.extend(settings.library_directories);
        }
        let selected =
            crate::installation::inspect_installation(source_root, app, &mapping.content_path)?;
        ensure!(
            selected.installed && numeric(&selected.build_id) && !selected.depots.is_empty(),
            "content_not_registered"
        );
        if selected.manager == crate::installation::Manager::Mygs {
            ensure!(selected.mutation_allowed, "installation_changed");
        }
        ensure!(
            crate::installation::installation_references(source_root, app, &roots)?
                .iter()
                .any(|r| r.id == selected.id && r.install_dir == mapping.content_path),
            "content_reference_unverified"
        );
        if let Some(id) = crate::installation::preferred_installation(source_root, app)? {
            ensure!(id == selected.id, "content_reference_changed");
        }
        let apps = mapping
            .content_path
            .parent()
            .and_then(Path::parent)
            .context("content_reference_unverified")?;
        let manifest_bytes = read(
            &apps.join(format!("appmanifest_{app}.acf")),
            2 * 1024 * 1024,
        )?;
        let parsed = crate::vdf::parse(&manifest_bytes).context("content_reference_unverified")?;
        let state = &parsed["AppState"];
        let folder = state["installdir"]
            .as_str()
            .context("content_reference_unverified")?;
        ensure!(
            !folder.is_empty()
                && !folder.contains(['/', '\\', '"'])
                && !folder.chars().any(char::is_control),
            "content_reference_unverified"
        );
        let core_content_path = config.root.join("steamapps/common").join(folder);
        let core_compat_data_path = mapping
            .compat_data_path
            .as_ref()
            .map(|_| config.root.join("steamapps/compatdata").join(app));
        let mut profile_proof = Value::Null;
        let mut compat_tool = None;
        let mut tool_proof = Value::Null;
        let mut windows_root = None;
        if let Some(prefix) = &mapping.compat_data_path {
            identities.push(directory(prefix, true)?);
            ensure!(
                !prefix.starts_with(&mapping.content_path)
                    && !mapping.content_path.starts_with(prefix)
                    && !config.root.starts_with(prefix)
                    && !config.home.starts_with(prefix),
                "cloud_path_unverified"
            );
            let config_root = source_root.parent().context("prefix_mapping_unverified")?;
            let game = mygs_library::sha256_hex(&format!("steam:{app}"));
            let pfx = prefix.join("pfx");
            if let Some(id) = mygs_runners::game_settings(config_root, &game)?.environment_id {
                let record = mygs_runners::EnvironmentStore::with_config_root(config_root.into())?
                    .record(&id)?;
                let profile = record.profile;
                profile.ensure_ready()?;
                ensure!(profile.prefix == *prefix, "prefix_mapping_unverified");
                crate::environment_account::validate_environment(
                    source_root,
                    &id,
                    account,
                    app,
                    prefix,
                )?;
                if let Some(binding) = &record.runner_binding {
                    ensure!(
                        binding.kind == mygs_runners::RunnerKind::Proton,
                        "compat_tool_unverified"
                    );
                    // A MyGS-managed runtime is no Steam app: the core never runs it,
                    // so there is nothing to map or mount. It stays in `profile_proof`.
                    if binding
                        .path
                        .parent()
                        .and_then(Path::parent)
                        .is_some_and(|common| common.ends_with("steamapps/common"))
                    {
                        let (tool, proof) =
                            verified_compat_tool(source_root, &binding.path, &mut identities)?;
                        compat_tool = Some(tool);
                        tool_proof = proof;
                    }
                }
                profile_proof = json!({"profile":profile,"runnerBinding":record.runner_binding,"receipt":json_read(&source_root.join("environment-accounts").join(format!("{id}.json")))?,"selfPfx":fs::read_link(&pfx).ok()});
            } else {
                // Steam's own prefix of this installation, with Steam's selected tool
                // A tool from `compatibilitytools.d` is no Steam app to map.
                ensure!(
                    *prefix == apps.join("compatdata").join(app),
                    "prefix_mapping_unverified"
                );
                if let Some(path) = mapping.compat_tool.as_deref().filter(|path| {
                    path.parent()
                        .and_then(Path::parent)
                        .is_some_and(|common| common.ends_with("steamapps/common"))
                }) {
                    let (tool, proof) = verified_compat_tool(source_root, path, &mut identities)?;
                    compat_tool = Some(tool);
                    tool_proof = proof;
                }
                // The verified tool, not the caller's input: `mapping()` rebuilds from it.
                profile_proof = json!({"steamPrefix":prefix,
                    "compatTool":compat_tool.as_ref().map(|tool: &CompatTool| tool.path.clone())});
            }
            match fs::symlink_metadata(&pfx) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    ensure!(
                        fs::read_link(&pfx)? == Path::new("."),
                        "prefix_mapping_unverified"
                    );
                    windows_root = Some(prefix.join("drive_c"));
                }
                Ok(_) => {
                    identities.push(directory(&pfx, true)?);
                    windows_root = Some(pfx.join("drive_c"));
                }
                Err(e) => return Err(e.into()),
            }
        } else if mapping.native_roots.is_none()
            && let Some(binding) = crate::native_saves::inspect(source_root, app, account)?
        {
            ensure!(
                binding.backend == crate::native_saves::NativeBackend::Standalone
                    && binding.roots
                        == crate::native_saves::NativeRoots::for_home(config.home.clone()),
                "prefix_mapping_unverified"
            );
        }
        let id = app.parse()?;
        if let Some(tool) = &compat_tool {
            let library = tool
                .path
                .parent()
                .and_then(Path::parent)
                .and_then(Path::parent)
                .and_then(Path::parent)
                .context("compat_tool_unverified")?;
            roots.push(library.into());
        }
        let references = shared_references(
            source_root,
            config,
            mapping,
            &core_content_path,
            id,
            &mut identities,
        )?;
        ensure!(
            compat_tool
                .as_ref()
                .is_none_or(|tool| !references.contains_key(&tool.app_id)),
            "software_reference_collision"
        );
        let mut builder = SoftwareBuilder {
            source_root,
            config,
            roots: &roots,
            game: id,
            compat_tool: compat_tool.as_ref(),
            identities: &mut identities,
            references,
            visiting: BTreeSet::new(),
        };
        for dependency in ids
            .iter()
            .copied()
            .chain(compat_tool.iter().map(|tool| tool.app_id))
        {
            builder.visit(dependency)?;
        }
        let software = builder.references.into_values().collect::<Vec<_>>();
        ensure!(software.len() <= 32, "software_dependency_limit");
        ensure!(
            !software
                .iter()
                .any(|reference| reference.core_path == core_content_path),
            "software_reference_collision"
        );
        let metadata = crate::appinfo::read_apps(&config.root, &BTreeSet::from([id]))?
            .remove(&id)
            .context("cloud_rules_unavailable")?;
        let ufs = metadata
            .get("ufs")
            .filter(|v| v.is_object())
            .context("cloud_rules_unavailable")?;
        let overrides = root_overrides(ufs, windows_root.is_some())?;
        let mut save_roots = vec![];
        if let Some(rules) = ufs.get("savefiles") {
            let rules = rules.as_object().context("cloud_rules_unavailable")?;
            ensure!(rules.len() <= 128, "cloud_rules_unavailable");
            for rule in rules.values() {
                if let Some(platforms) = rule.get("platforms") {
                    let values = platforms
                        .as_object()
                        .context("cloud_platform_unverified")?
                        .values()
                        .map(|v| v.as_str().context("cloud_platform_unverified"))
                        .collect::<Result<Vec<_>>>()?;
                    ensure!(
                        values.iter().all(|s| matches!(
                            s.to_ascii_lowercase().as_str(),
                            "all" | "linux" | "windows" | "macos"
                        )),
                        "cloud_platform_unverified"
                    );
                    let selected = if windows_root.is_some() {
                        "windows"
                    } else {
                        "linux"
                    };
                    if !values.is_empty()
                        && !values.iter().any(|v| {
                            v.eq_ignore_ascii_case("all") || v.eq_ignore_ascii_case(selected)
                        })
                    {
                        continue;
                    }
                }
                let mut root = rule["root"]
                    .as_str()
                    .context("cloud_root_unverified")?
                    .to_ascii_lowercase();
                // Steam moves a root for this platform (a Windows root to the XDG data
                // home for a native build, say) and rewrites the path under it.
                let moved = overrides.get(&root);
                if let Some(rule) = moved {
                    root = rule.root.clone();
                }
                // `anchor`: the MyGS-owned root (selected prefix or the core's own home) a
                // missing save folder may be created under. Game content and a record's
                // roots are external: a missing folder there still fails closed.
                let (anchor, source, target) = match root.as_str() {
                    "gameinstall" => (
                        None,
                        mapping.content_path.clone(),
                        core_content_path.clone(),
                    ),
                    // The core resolves Linux roots under its own home; the record's
                    // roots are mounted there (source) for the core only.
                    "linuxhome" | "linuxxdgdatahome" | "linuxxdgconfighome"
                        if windows_root.is_none() =>
                    {
                        let (relative, recorded) = match root.as_str() {
                            "linuxhome" => ("", mapping.native_roots.as_ref().map(|r| &r.home)),
                            "linuxxdgdatahome" => (
                                ".local/share",
                                mapping.native_roots.as_ref().map(|r| &r.data),
                            ),
                            _ => (".config", mapping.native_roots.as_ref().map(|r| &r.config)),
                        };
                        let target = if relative.is_empty() {
                            config.home.clone()
                        } else {
                            config.home.join(relative)
                        };
                        let anchor = recorded.is_none().then(|| config.home.clone());
                        (
                            anchor,
                            recorded.cloned().unwrap_or_else(|| target.clone()),
                            target,
                        )
                    }
                    "linuxhome" => (
                        Some(config.home.clone()),
                        config.home.clone(),
                        config.home.clone(),
                    ),
                    "linuxxdgdatahome" => (
                        Some(config.home.clone()),
                        config.home.join(".local/share"),
                        config.home.join(".local/share"),
                    ),
                    "linuxxdgconfighome" => (
                        Some(config.home.clone()),
                        config.home.join(".config"),
                        config.home.join(".config"),
                    ),
                    other => {
                        let suffix = match other {
                            "winmydocuments" => "users/steamuser/Documents",
                            "winappdatalocal" => "users/steamuser/AppData/Local",
                            "winappdataroaming" => "users/steamuser/AppData/Roaming",
                            "winappdatalocallow" => "users/steamuser/AppData/LocalLow",
                            "winsavedgames" => "users/steamuser/Saved Games",
                            "winprogramdata" => "ProgramData",
                            _ => bail!("cloud_root_unverified"),
                        };
                        let drive = windows_root.as_ref().context("cloud_root_unverified")?;
                        let source = drive.join(suffix);
                        let prefix = mapping.compat_data_path.as_ref().unwrap();
                        let tail = source.strip_prefix(prefix)?;
                        (
                            Some(drive.clone()),
                            source.clone(),
                            core_compat_data_path.as_ref().unwrap().join(tail),
                        )
                    }
                };
                let expanded = rule["path"]
                    .as_str()
                    .context("cloud_rule_unverified")?
                    .replace("{64BitSteamID}", account)
                    .replace(
                        "{Steam3AccountID}",
                        &(account.parse::<u64>()? as u32).to_string(),
                    );
                let expanded = match moved {
                    Some(rule) => rule.apply(relative(&expanded)?),
                    None => expanded,
                };
                let rel = relative(&expanded)?;
                ensure!(!rel.is_empty(), "cloud_rule_unverified");
                let pattern = rule["pattern"].as_str().context("cloud_rule_unverified")?;
                ensure!(
                    !pattern.is_empty()
                        && pattern.len() <= 256
                        && !pattern.contains(['/', '\\', ':'])
                        && !pattern.chars().any(char::is_control),
                    "cloud_rule_unverified"
                );
                ensure!(
                    matches!(
                        rule.get("recursive").and_then(Value::as_str).unwrap_or(""),
                        "" | "0" | "1"
                    ),
                    "cloud_rule_unverified"
                );
                if let Some(siblings) = rule.get("siblings") {
                    let s = siblings.as_str().context("cloud_rule_unverified")?;
                    ensure!(
                        s.len() <= 16 && s.bytes().all(|b| b.is_ascii_alphanumeric()),
                        "cloud_rule_unverified"
                    );
                }
                let source = source.join(rel);
                let target = target.join(rel);
                let mut disk = None;
                if let Some(anchor) = &anchor {
                    // Wine finds a folder in any letter case; Linux roots are exact.
                    let any_case = windows_root.as_ref() == Some(anchor);
                    let found = save_root_on_disk(anchor, &source, create_save_roots, any_case)?;
                    disk = (found != source).then_some(found);
                }
                // The core checks the folder it sees at `source` by this identity: the one on disk.
                let mut identity = directory(disk.as_ref().unwrap_or(&source), true)?;
                identity.path = source.clone();
                identities.push(identity);
                let save = SaveRoot {
                    source,
                    target,
                    disk,
                };
                if !save_roots.contains(&save) {
                    save_roots.push(save);
                }
            }
        }
        // A writable ancestor would hide an earlier protected mount at its original path.
        // Check source and target crosswise, because the host and core names can overlap.
        let protected = [
            Some(mapping.content_path.as_path()),
            Some(core_content_path.as_path()),
            mapping.compat_data_path.as_deref(),
            core_compat_data_path.as_deref(),
            compat_tool.as_ref().and_then(|tool| tool.path.parent()),
        ];
        for save in &save_roots {
            for writable in [&save.source, &save.target] {
                ensure!(
                    !software.iter().any(|reference| [
                        &reference.source_path,
                        &reference.core_path
                    ]
                    .iter()
                    .any(|protected| protected.starts_with(writable)
                        || writable.starts_with(protected))),
                    "cloud_mount_topology_unverified"
                );
            }
            for writable in [&save.source, &save.target] {
                ensure!(
                    !protected
                        .iter()
                        .flatten()
                        .any(|root| root.starts_with(writable)),
                    "cloud_mount_topology_unverified"
                );
            }
        }
        // Parent roots precede nested roots so a later bind cannot hide a narrower mapping.
        save_roots.sort_by(|a, b| a.target.cmp(&b.target));
        identities.sort_by(|a, b| a.path.cmp(&b.path));
        identities.dedup();
        let universe = state.get("Universe").and_then(Value::as_str).unwrap_or("1");
        ensure!(universe == "1", "content_reference_unverified");
        let name = state
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| {
                metadata
                    .get("common")
                    .and_then(|common| common.get("name"))
                    .and_then(Value::as_str)
            })
            .unwrap_or(folder);
        ensure!(
            !name.is_empty() && name.len() <= 1024 && !name.chars().any(char::is_control),
            "content_reference_unverified"
        );
        let manifest=vdf_string(&json!({"AppState":{"appid":app,"Universe":universe,"name":name,"installdir":folder,"StateFlags":"4","buildid":selected.build_id,"InstalledDepots":state["InstalledDepots"].clone(),"UserConfig":{"platform_override_source":if mapping.compat_data_path.is_some(){"windows"}else{"linux"}}}})).into_bytes();
        let runtime_directory = mygs_library::home::get().runtime.clone();
        if let Some(path) = &runtime_directory {
            identities.push(directory(path, true)?);
            ensure!(
                fs::metadata(path)?.permissions().mode() & 0o077 == 0,
                "cloud_directory_not_private"
            );
            for protected in [&config.home, &mapping.content_path]
                .into_iter()
                .chain(mapping.compat_data_path.as_ref())
            {
                ensure!(
                    !protected.starts_with(path) && !path.starts_with(protected),
                    "cloud_path_unverified"
                );
            }
        }
        let software_proof = software
            .iter()
            .map(|reference| reference.proof.clone())
            .collect::<Vec<_>>();
        let mut plan = Self {
            app_id: id,
            steam_id: account.into(),
            home: config.home.clone(),
            steam_root: config.root.clone(),
            content_path: mapping.content_path.clone(),
            compat_data_path: mapping.compat_data_path.clone(),
            core_content_path,
            core_compat_data_path,
            compat_tool,
            software,
            save_roots,
            fingerprint: String::new(),
            source_root: source_root.into(),
            attested_dependencies: ids.to_vec(),
            binary: config.binary.clone(),
            provenance: json!({"manifest":hash(&manifest_bytes),"projectedManifest":hash(&manifest),"ufs":ufs,"profile":profile_proof,"compatTool":tool_proof,"software":software_proof,"installation":selected,"marker":marker}),
            identities,
            manifest,
            runtime_directory,
            native_roots: mapping.native_roots.clone(),
            shared: mapping.shared.clone(),
        };
        plan.fingerprint = hash(&serde_json::to_vec(
            &json!({"plan":&plan,"provenance":plan.provenance}),
        )?);
        Ok(plan)
    }
    fn stage(&self) -> PathBuf {
        self.steam_root
            .join(".mygs-references")
            .join(&self.fingerprint)
    }
    /// Where the host finds every Cloud root the core may name: the save roots, plus the
    /// Steam API root `userdata/<account>/<app>/remote`, which the sandbox binds at its own
    /// path inside the core's Steam root.
    pub(crate) fn cloud_roots(&self) -> Result<Vec<SaveRoot>> {
        let account = self.steam_id.parse::<u64>()? as u32;
        let api = self
            .steam_root
            .join("userdata")
            .join(account.to_string())
            .join(self.app_id.to_string())
            .join("remote");
        let mut roots = self.save_roots.clone();
        roots.push(SaveRoot {
            source: api.clone(),
            target: api,
            disk: None,
        });
        Ok(roots)
    }
    /// The software dependency ids this plan was built with.
    pub(crate) fn dependencies(&self) -> &[u32] {
        &self.attested_dependencies
    }
    /// The mapping this plan was built from.
    pub fn mapping(&self) -> ReferenceMapping {
        ReferenceMapping {
            content_path: self.content_path.clone(),
            compat_data_path: self.compat_data_path.clone(),
            native_roots: self.native_roots.clone(),
            compat_tool: self.compat_tool.as_ref().map(|tool| tool.path.clone()),
            shared: self.shared.clone(),
        }
    }
    pub fn revalidate(&self) -> Result<()> {
        let current = Self::build_with_dependencies(
            &self.source_root,
            &RuntimeConfig {
                binary: self.binary.clone(),
                root: self.steam_root.clone(),
                home: self.home.clone(),
            },
            &self.app_id.to_string(),
            &self.steam_id,
            &self.mapping(),
            &self.attested_dependencies,
        )?;
        if current.fingerprint != self.fingerprint {
            let (now, then) = (serde_json::to_value(&current)?, serde_json::to_value(self)?);
            let changed: Vec<&String> = now
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(key, value)| then.get(key.as_str()) != Some(value))
                .map(|(key, _)| key)
                .collect();
            let provenance: Vec<&String> = current
                .provenance
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(key, value)| self.provenance.get(key.as_str()) != Some(value))
                .map(|(key, _)| key)
                .collect();
            anyhow::bail!(
                "core_reference_changed: fingerprint {changed:?} provenance {provenance:?}"
            );
        }
        if self.stage().join("plan.json").try_exists()? {
            check_alias(&self.core_content_path, &self.content_path)?;
            if let (Some(alias), Some(source)) =
                (&self.core_compat_data_path, &self.compat_data_path)
            {
                check_alias(alias, source)?;
            }
            for reference in &self.software {
                check_alias(&reference.core_path, &reference.source_path)?;
            }
            self.validate_index(&self.stage().join("steamapps"))?;
            ensure!(
                read(&self.stage().join("plan.json"), 1024 * 1024)?
                    == serde_json::to_vec_pretty(self)?,
                "core_reference_changed: staged plan"
            );
        }
        Ok(())
    }
    fn validate_index(&self, index: &Path) -> Result<()> {
        let mut allowed = BTreeSet::from([
            format!("appmanifest_{}.acf", self.app_id),
            "common".into(),
            "compatdata".into(),
            "libraryfolders.vdf".into(),
        ]);
        allowed.extend(
            self.software
                .iter()
                .map(|reference| format!("appmanifest_{}.acf", reference.app_id)),
        );
        for item in fs::read_dir(index)? {
            let item = item?;
            // Steam Input (app 241100) keeps its private workshop data here while a game runs.
            if item.file_name() == "shadercache" || item.file_name() == "workshop" {
                directory(&item.path(), true)?;
                continue;
            }
            ensure!(
                item.file_name()
                    .to_str()
                    .is_some_and(|name| allowed.contains(name)),
                "core_reference_index_changed"
            );
            no_links(&item.path())?;
        }
        // Steam Input writes per-account controller configs beside the game while it runs.
        let mut common = BTreeSet::from([
            self.core_content_path.file_name().unwrap().to_os_string(),
            OsString::from("Steam Controller Configs"),
        ]);
        common.extend(
            self.software
                .iter()
                .map(|reference| reference.core_path.file_name().unwrap().to_os_string()),
        );
        // Native SDK startup also creates owned scratch compatdata for the game.
        // This private directory confers no selected-prefix mapping or host alias.
        // A selected compatibility tool's own app gets the same scratch compatdata.
        let mut compat = BTreeSet::from([OsString::from(self.app_id.to_string())]);
        compat.extend(
            self.compat_tool
                .iter()
                .map(|tool| OsString::from(tool.app_id.to_string())),
        );
        // The core's placeholder tool has app id 0. Once any plan registered it, it stays
        // in the core's compatibilitytools.d, and Steam makes its owned scratch compatdata/0 in
        // every later index, native and Steam-tool plans included. It maps no prefix.
        compat.insert(OsString::from("0"));
        for (name, allowed) in [("common", common), ("compatdata", compat)] {
            let path = index.join(name);
            if path.try_exists()? {
                directory(&path, true)?;
                for entry in fs::read_dir(path)? {
                    let entry = entry?;
                    if name == "common" && entry.file_name() == "Steam.dll" {
                        // The genuine core creates this ABI bridge in its own index.
                        // It grants no installation authority or original-content write path.
                        let target = self.steam_root.join("legacycompat/Steam.dll");
                        let link = fs::symlink_metadata(entry.path())?;
                        ensure!(
                            link.file_type().is_symlink()
                                && link.uid() == unsafe { libc::geteuid() }
                                && fs::read_link(entry.path())? == target,
                            "core_reference_index_changed"
                        );
                        directory(target.parent().unwrap(), true)?;
                        let file = open_no_links(&target, libc::O_RDONLY)?.metadata()?;
                        ensure!(
                            file.is_file()
                                && file.len() > 0
                                && file.uid() == unsafe { libc::geteuid() }
                                && file.permissions().mode() & 0o022 == 0,
                            "core_reference_index_changed"
                        );
                        continue;
                    }
                    ensure!(
                        allowed.contains(&entry.file_name()),
                        "core_reference_index_changed"
                    );
                    directory(&entry.path(), true)?;
                }
            }
        }
        Ok(())
    }
    /// Save roots mounted from elsewhere onto the core's home (a record's native roots).
    fn moved_save_roots(&self) -> impl Iterator<Item = &SaveRoot> {
        self.save_roots
            .iter()
            .filter(|root| root.source != root.target && root.target.starts_with(&self.home))
    }
    // A record's native roots mount over the core's home, which bwrap binds read-only,
    // so the mount points must exist first. Private, inside the core's home only.
    fn create_save_targets(&self) -> Result<()> {
        for root in self.moved_save_roots() {
            no_links(&root.target)?;
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&root.target)?;
            directory(&root.target, true)?;
        }
        Ok(())
    }
    /// The view a baseline core needs: a record's native roots, read-only, at the paths
    /// where the sandboxed core will have them. Without it the baseline archives the
    /// core's own empty home, and the sandboxed start then finds progress the baseline
    /// never saw and refuses. A save folder the game spelled its own way is shown, read-only,
    /// at the rule's spelling under the prefix (where the baseline lists its rules), behind
    /// read-only covers, so it archives the saves and not a stray, and makes no folder.
    /// `None` when every save root is already at its core path.
    pub fn baseline_bubblewrap_args(&self) -> Result<Option<Vec<OsString>>> {
        let respelled: Vec<&SaveRoot> = self
            .save_roots
            .iter()
            .filter(|root| root.disk.is_some())
            .collect();
        if self.moved_save_roots().next().is_none() && respelled.is_empty() {
            return Ok(None);
        }
        self.revalidate()?;
        self.create_save_targets()?;
        let mut args: Vec<OsString> = ["--die-with-parent", "--dev-bind", "/", "/"]
            .map(Into::into)
            .into();
        args.extend(no_input_devices());
        for root in self.moved_save_roots() {
            args.extend([
                "--ro-bind".into(),
                root.source.as_os_str().into(),
                root.target.as_os_str().into(),
            ]);
        }
        // Only at the prefix's own path: the core's view folder must stay empty until
        // `prepare` makes it the link to the prefix (`ensure_alias`).
        let mut covers = vec![];
        if let Some(prefix) = &self.compat_data_path {
            let sources = respelled.iter().map(|root| root.source.as_path());
            covers = cover_missing_mount_points(&mut args, prefix, prefix, sources);
        }
        for root in &respelled {
            args.extend([
                "--ro-bind".into(),
                root.on_disk().as_os_str().into(),
                root.source.as_os_str().into(),
            ]);
        }
        for cover in covers {
            args.extend(["--remount-ro".into(), cover.into()]);
        }
        args.push("--".into());
        Ok(Some(args))
    }
    pub fn prepare(&self) -> Result<PathBuf> {
        self.revalidate()?;
        self.create_save_targets()?;
        let parent = owned_child(&self.steam_root, ".mygs-references")?;
        private(&parent)?;
        let stage = parent.join(&self.fingerprint);
        private(&stage)?;
        let index = stage.join("steamapps");
        private(&index)?;
        self.validate_index(&index)?;
        private(&index.join("common"))?;
        private(&index.join("compatdata"))?;
        private(
            &index
                .join("common")
                .join(self.core_content_path.file_name().unwrap()),
        )?;
        if self.compat_data_path.is_some() {
            private(&index.join("compatdata").join(self.app_id.to_string()))?;
        }
        atomic(
            &index.join(format!("appmanifest_{}.acf", self.app_id)),
            &self.manifest,
        )?;
        for reference in &self.software {
            private(
                &index
                    .join("common")
                    .join(reference.core_path.file_name().unwrap()),
            )?;
            atomic(
                &index.join(format!("appmanifest_{}.acf", reference.app_id)),
                &reference.manifest,
            )?;
        }
        let mut registered = serde_json::Map::new();
        registered.insert(self.app_id.to_string(), json!("0"));
        for reference in &self.software {
            registered.insert(reference.app_id.to_string(), json!("0"));
        }
        let library = vdf_string(
            &json!({"libraryfolders":{"0":{"path":self.steam_root,"label":"","apps":registered}}}),
        );
        atomic(&index.join("libraryfolders.vdf"), library.as_bytes())?;
        let apps = owned_child(&self.steam_root, "steamapps")?;
        private(&self.home.join(".steam"))?;
        let parent = self.home.parent().context("cloud_path_unverified")?;
        directory(parent, true)?;
        private(&parent.join("cloud-conflicts"))?;
        let mut receipts = self.alias_receipts()?;
        for (name, alias, source) in [
            (
                "common",
                Some(&self.core_content_path),
                Some(&self.content_path),
            ),
            (
                "compatdata",
                self.core_compat_data_path.as_ref(),
                self.compat_data_path.as_ref(),
            ),
        ]
        .into_iter()
        .chain(self.software.iter().map(|reference| {
            (
                "common",
                Some(&reference.core_path),
                Some(&reference.source_path),
            )
        })) {
            owned_child(&apps, name)?;
            if let (Some(alias), Some(source)) = (alias, source)
                && ensure_alias(alias, source)?
            {
                let link = fs::symlink_metadata(alias)?;
                let target = fs::metadata(source)?;
                receipts.push(AliasReceipt {
                    alias: alias.clone(),
                    target: source.clone(),
                    device: link.dev(),
                    inode: link.ino(),
                    target_device: target.dev(),
                    target_inode: target.ino(),
                });
                atomic(&stage.join("aliases.json"), &serde_json::to_vec(&receipts)?)?;
            }
        }
        let path = stage.join("plan.json");
        atomic(&path, &serde_json::to_vec_pretty(self)?)?;
        self.revalidate()?;
        Ok(path)
    }
    fn alias_receipts(&self) -> Result<Vec<AliasReceipt>> {
        let path = self.stage().join("aliases.json");
        if !path.try_exists()? {
            return Ok(vec![]);
        }
        private(&self.stage())?;
        let metadata = fs::symlink_metadata(&path)?;
        ensure!(
            metadata.uid() == unsafe { libc::geteuid() }
                && metadata.permissions().mode() & 0o077 == 0,
            "core_reference_alias_changed"
        );
        let receipts: Vec<AliasReceipt> = serde_json::from_slice(&read(&path, 256 * 1024)?)?;
        ensure!(
            receipts.len() <= 2 + self.software.len(),
            "core_reference_alias_changed"
        );
        for receipt in &receipts {
            ensure!(
                (receipt.alias == self.core_content_path && receipt.target == self.content_path)
                    || (Some(&receipt.alias) == self.core_compat_data_path.as_ref()
                        && Some(&receipt.target) == self.compat_data_path.as_ref())
                    || self
                        .software
                        .iter()
                        .any(|reference| receipt.alias == reference.core_path
                            && receipt.target == reference.source_path),
                "core_reference_alias_changed"
            );
        }
        Ok(receipts)
    }
    /// Call only after the supervisor has verified this plan's owned core is idle and drained.
    /// Matching aliases that predate preparation are never ours to remove.
    pub fn retire_aliases(&self) -> Result<()> {
        let receipts = self.alias_receipts()?;
        let plan_path = self.stage().join("plan.json");
        if plan_path.try_exists()? {
            ensure!(
                read(&plan_path, 1024 * 1024)? == serde_json::to_vec_pretty(self)?,
                "core_reference_changed"
            );
        }
        for receipt in &receipts {
            directory(
                receipt
                    .alias
                    .parent()
                    .context("core_reference_alias_changed")?,
                true,
            )?;
            check_alias(&receipt.alias, &receipt.target)?;
            let link = fs::symlink_metadata(&receipt.alias)?;
            let target = fs::metadata(&receipt.target)?;
            ensure!(
                link.dev() == receipt.device
                    && link.ino() == receipt.inode
                    && target.dev() == receipt.target_device
                    && target.ino() == receipt.target_inode,
                "core_reference_alias_changed"
            );
        }
        for receipt in receipts {
            fs::remove_file(receipt.alias)?;
        }
        if self.stage().exists() {
            private(&self.stage())?;
            atomic(&self.stage().join("aliases.json"), b"[]")?;
            if plan_path.try_exists()? {
                fs::remove_file(plan_path)?;
            }
        }
        Ok(())
    }
    /// The caller must call prepare and revalidate immediately before spawning bwrap.
    /// The core's view of the prefix stays the prefix itself (the core checks it is the same
    /// directory object) and read-only. A save root's mount point keeps the rule's spelling,
    /// which the prefix may lack (the game spelled it its own way): a tmpfs covers the deepest
    /// existing folder above it, that folder's entries are mounted back read-only, and the
    /// cover is remounted read-only once the save folders are in. Nothing reaches the prefix.
    pub fn bubblewrap_args(&self) -> Vec<OsString> {
        let mut args = vec![
            "--die-with-parent".into(),
            "--ro-bind".into(),
            "/".into(),
            "/".into(),
        ];
        fn mount(args: &mut Vec<OsString>, kind: &str, source: &Path, target: &Path) {
            args.extend([
                kind.into(),
                source.as_os_str().into(),
                target.as_os_str().into(),
            ]);
        }
        mount(&mut args, "--bind", Path::new("/tmp"), Path::new("/tmp"));
        args.extend(no_input_devices());
        args.extend(["--setenv".into(), "TMPDIR".into(), "/tmp".into()]);
        mount(&mut args, "--bind", &self.steam_root, &self.steam_root);
        mount(&mut args, "--ro-bind", &self.home, &self.home);
        mount(
            &mut args,
            "--bind",
            &self.home.join(".steam"),
            &self.home.join(".steam"),
        );
        let archive = self
            .home
            .parent()
            .expect("validated account home")
            .join("cloud-conflicts");
        mount(&mut args, "--bind", &archive, &archive);
        if let Some(runtime) = &self.runtime_directory {
            mount(&mut args, "--bind", runtime, runtime);
        }
        mount(
            &mut args,
            "--bind",
            &self.stage().join("steamapps"),
            &self.steam_root.join("steamapps"),
        );
        mount(
            &mut args,
            "--ro-bind",
            &self.content_path,
            &self.content_path,
        );
        mount(
            &mut args,
            "--ro-bind",
            &self.content_path,
            &self.core_content_path,
        );
        let mut covers = vec![];
        if let (Some(source), Some(target)) = (&self.compat_data_path, &self.core_compat_data_path)
        {
            mount(&mut args, "--ro-bind", source, source);
            mount(&mut args, "--ro-bind", source, target);
            // The core sees the save folder at the rule's spelling in its view and at the
            // prefix's own path; either may be missing there.
            let targets = self.save_roots.iter().map(|root| root.target.as_path());
            covers = cover_missing_mount_points(&mut args, source, target, targets);
            let sources = self.save_roots.iter().map(|root| root.source.as_path());
            covers.extend(cover_missing_mount_points(
                &mut args, source, source, sources,
            ));
        }
        if let Some(tool) = &self.compat_tool {
            let directory = tool.path.parent().expect("verified tool path");
            mount(&mut args, "--ro-bind", directory, directory);
        }
        for reference in &self.software {
            if !reference.shared {
                let source_manifest = reference
                    .source_path
                    .parent()
                    .and_then(Path::parent)
                    .expect("verified software library")
                    .join(format!("appmanifest_{}.acf", reference.app_id));
                mount(&mut args, "--ro-bind", &source_manifest, &source_manifest);
            }
            mount(
                &mut args,
                "--ro-bind",
                &reference.source_path,
                &reference.source_path,
            );
            mount(
                &mut args,
                "--ro-bind",
                &reference.source_path,
                &reference.core_path,
            );
        }
        for root in &self.save_roots {
            mount(&mut args, "--bind", root.on_disk(), &root.source);
            if root.source != root.target {
                mount(&mut args, "--bind", root.on_disk(), &root.target);
            }
        }
        // The core refuses a writable mount in its prefix view that is not a save folder.
        for cover in covers {
            args.extend(["--remount-ro".into(), cover.into()]);
        }
        args.push("--".into());
        args
    }
}
fn cover_missing_mount_points<'a>(
    args: &mut Vec<OsString>,
    prefix: &Path,
    view: &Path,
    mount_points: impl Iterator<Item = &'a Path>,
) -> Vec<PathBuf> {
    let mut covers = BTreeSet::new();
    for point in mount_points {
        let Ok(tail) = point.strip_prefix(view) else {
            continue;
        };
        let mut existing = PathBuf::new();
        for part in tail.components() {
            let next = existing.join(part);
            // A link is not followed: its folder is covered and the link made again.
            if !fs::symlink_metadata(prefix.join(&next)).is_ok_and(|m| m.is_dir()) {
                covers.insert(existing);
                break;
            }
            existing = next;
        }
    }
    // Parents sort before their children, so a deeper cover lands inside an outer one.
    let mut mounted = vec![];
    for folder in covers {
        let (real, seen) = (prefix.join(&folder), view.join(&folder));
        args.extend(["--tmpfs".into(), seen.as_os_str().into()]);
        mounted.push(seen.clone());
        let Ok(entries) = fs::read_dir(&real) else {
            continue; // The bind of the save root then fails, and the core does not start.
        };
        let mut names: Vec<_> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.file_name())
            .collect();
        names.sort();
        for name in names {
            let (from, to) = (real.join(&name), seen.join(&name));
            match fs::read_link(&from) {
                Ok(link) => args.extend(["--symlink".into(), link.into(), to.into()]),
                Err(_) => args.extend(["--ro-bind".into(), from.into(), to.into()]),
            }
        }
    }
    mounted
}
fn ensure_alias(alias: &Path, source: &Path) -> Result<bool> {
    if alias == source {
        return Ok(false);
    }
    let created = match fs::symlink_metadata(alias) {
        // A core started without a reference leaves an empty scratch folder at the alias.
        // rmdir removes only an empty real folder and never follows a link.
        Ok(meta) if meta.is_dir() && fs::remove_dir(alias).is_ok() => {
            std::os::unix::fs::symlink(source, alias)?;
            true
        }
        Ok(meta) => {
            ensure!(
                meta.file_type().is_symlink() && fs::read_link(alias)? == source,
                "core_reference_alias_changed"
            );
            false
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::os::unix::fs::symlink(source, alias)?;
            true
        }
        Err(e) => return Err(e.into()),
    };
    check_alias(alias, source)?;
    Ok(created)
}
fn check_alias(alias: &Path, source: &Path) -> Result<()> {
    if alias != source {
        let meta = fs::symlink_metadata(alias)?;
        ensure!(
            meta.file_type().is_symlink() && fs::read_link(alias)? == source,
            "core_reference_alias_changed"
        );
    }
    let a = fs::metadata(alias)?;
    let s = fs::metadata(source)?;
    ensure!(
        a.dev() == s.dev() && a.ino() == s.ino(),
        "core_reference_alias_changed"
    );
    Ok(())
}
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};
    const ACCOUNT: &str = "76561198000000000";
    /// `root`'s `appcache/appinfo.vdf` holding one app with these Cloud rules.
    pub(crate) fn write_ufs(root: &Path, app: u32, ufs: Value) {
        let mut payload = vec![];
        encode(
            &json!({"appinfo":{"appid":app.to_string(),"ufs":ufs}}),
            &mut payload,
        );
        let mut bytes = vec![];
        bytes.extend(0x07564428u32.to_le_bytes());
        bytes.extend(1u32.to_le_bytes());
        bytes.extend(app.to_le_bytes());
        bytes.extend((60 + payload.len() as u32).to_le_bytes());
        bytes.extend([0; 60]);
        bytes.extend(payload);
        bytes.extend(0u32.to_le_bytes());
        fs::create_dir_all(root.join("appcache")).unwrap();
        fs::write(root.join("appcache/appinfo.vdf"), bytes).unwrap();
    }
    fn encode(value: &serde_json::Value, out: &mut Vec<u8>) {
        for (key, val) in value.as_object().unwrap() {
            out.push(if val.is_object() { 0 } else { 1 });
            out.extend(key.as_bytes());
            out.push(0);
            if val.is_object() {
                encode(val, out);
            } else {
                out.extend(val.as_str().unwrap().as_bytes());
                out.push(0);
            }
        }
        out.push(8);
    }
    pub(crate) struct Fixture {
        _dir: tempfile::TempDir,
        pub(crate) source: PathBuf,
        pub(crate) config: RuntimeConfig,
        pub(crate) mapping: ReferenceMapping,
    }
    impl Fixture {
        pub(crate) fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join("config/steam");
            let root = dir.path().join("runtime");
            let home = dir.path().join("home/accounts").join(ACCOUNT);
            let content = dir.path().join("library/steamapps/common/Fixture");
            for path in [&source, &root, &home, &content] {
                fs::create_dir_all(path).unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
            }
            fs::write(
                home.join(".mygs-steam-account.json"),
                serde_json::to_vec(&serde_json::json!({"version":1,"steamId":ACCOUNT})).unwrap(),
            )
            .unwrap();
            fs::write(
                source.join("storage.json"),
                serde_json::to_vec(&serde_json::json!({"libraries":[dir.path().join("library")]}))
                    .unwrap(),
            )
            .unwrap();
            fs::write(content.join("asset.bin"), b"original asset").unwrap();
            fs::create_dir_all(content.join("saves").join(ACCOUNT)).unwrap();
            fs::write(content.parent().unwrap().parent().unwrap().join("appmanifest_620.acf"),b"\"AppState\" {\"appid\" \"620\" \"installdir\" \"Fixture\" \"StateFlags\" \"4\" \"buildid\" \"7\" \"InstalledDepots\" {\"620\" {\"manifest\" \"123456\"}} \"LastOwner\" \"76561198000000000\"}").unwrap();
            let mut payload = vec![];
            encode(
                &serde_json::json!({"appinfo":{"appid":"620","ufs":{"savefiles":{"0":{"root":"gameinstall","path":"saves/{64BitSteamID}","pattern":"*.sav"}}}}}),
                &mut payload,
            );
            let mut bytes = vec![];
            bytes.extend(0x07564428u32.to_le_bytes());
            bytes.extend(1u32.to_le_bytes());
            bytes.extend(620u32.to_le_bytes());
            bytes.extend((60 + payload.len() as u32).to_le_bytes());
            bytes.extend([0; 60]);
            bytes.extend(payload);
            bytes.extend(0u32.to_le_bytes());
            fs::create_dir_all(root.join("appcache")).unwrap();
            fs::write(root.join("appcache/appinfo.vdf"), bytes).unwrap();
            Self {
                _dir: dir,
                source,
                config: RuntimeConfig {
                    binary: PathBuf::from("/bin/true"),
                    root,
                    home,
                },
                mapping: ReferenceMapping {
                    content_path: content,
                    compat_data_path: None,
                    native_roots: None,
                    compat_tool: None,
                    shared: Vec::new(),
                },
            }
        }
        pub(crate) fn ufs(&self, ufs: Value) {
            write_ufs(&self.config.root, 620, ufs);
        }
        pub(crate) fn proton(&mut self) -> PathBuf {
            let prefix = self._dir.path().join("prefix");
            fs::create_dir(&prefix).unwrap();
            fs::set_permissions(&prefix, fs::Permissions::from_mode(0o700)).unwrap();
            std::os::unix::fs::symlink(".", prefix.join("pfx")).unwrap();
            let save = prefix.join("drive_c/users/steamuser/AppData/Roaming/Cuphead");
            fs::create_dir_all(&save).unwrap();
            let config = self.source.parent().unwrap();
            fs::create_dir_all(config.join("environments")).unwrap();
            fs::write(config.join("environments/fixture.json"),serde_json::to_vec(&json!({"profile":{"id":"fixture","prefix":prefix,"architecture":"win64","state":"ready"}})).unwrap()).unwrap();
            mygs_runners::save_game_settings(
                config,
                &mygs_library::sha256_hex("steam:620"),
                &mygs_runners::GameSettings {
                    environment_id: Some("fixture".into()),
                    ..Default::default()
                },
            )
            .unwrap();
            crate::environment_account::bind_environment(
                &self.source,
                "fixture",
                ACCOUNT,
                "620",
                &prefix,
            )
            .unwrap();
            self.mapping.compat_data_path = Some(prefix.clone());
            self.ufs(json!({"savefiles":{"0":{"root":"WinAppDataRoaming","path":"Cuphead/","pattern":"*.sav"}},"rootoverrides":{"0":{"root":"WinAppDataRoaming","os":"MacOS","oscompare":"=","useinstead":"MacAppSupport"}}}));
            prefix
        }
        pub(crate) fn plan(&self) -> Result<ReferencePlan> {
            ReferencePlan::build(&self.source, &self.config, "620", ACCOUNT, &self.mapping)
        }
    }
    #[test]
    fn complete_external_manifest_and_cached_rules_build_a_protected_reference() {
        let fixture = Fixture::new();
        let plan = fixture.plan().unwrap();
        let wire = serde_json::to_value(&plan).unwrap();
        let expected = fs::metadata(&fixture.mapping.content_path).unwrap();
        assert!(
            wire["identities"]
                .as_array()
                .unwrap()
                .iter()
                .any(|identity| identity["path"]
                    == fixture.mapping.content_path.to_string_lossy().as_ref()
                    && identity["device"] == expected.dev()
                    && identity["inode"] == expected.ino())
        );
    }
    #[test]
    fn a_linux_root_override_moves_a_windows_save_root_for_a_native_build() {
        // Tricky Towers (437920): Windows LocalLow saves live under Unity's XDG data folder.
        let mut f = Fixture::new();
        let real = f._dir.path().join("real-home");
        let roots = mygs_library::progress::HomeRoots {
            home: real.clone(),
            config: real.join(".config"),
            data: real.join(".local/share"),
            cache: real.join(".cache"),
        };
        let saves = roots.data.join("unity3d/WeirdBeard/Tricky Towers");
        fs::create_dir_all(&saves).unwrap();
        f.ufs(json!({
            "savefiles":{"0":{"path":"WeirdBeard/Tricky Towers","pattern":"save*.xml","root":"WinAppDataLocalLow"}},
            "rootoverrides":{
                "0":{"addpath":"","os":"MacOS","oscompare":"=","root":"WinAppDataLocalLow","useinstead":"MacAppSupport"},
                "1":{"os":"Linux","oscompare":"=","root":"WinAppDataLocalLow","useinstead":"LinuxXdgDataHome",
                     "pathtransforms":{"0":{"find":"WeirdBeard/Tricky Towers","replace":"unity3d/WeirdBeard/Tricky Towers"}}}}}));
        f.mapping.native_roots = Some(roots);
        let plan = f.plan().unwrap();
        assert_eq!(
            plan.save_roots,
            [SaveRoot {
                source: saves,
                target: f
                    .config
                    .home
                    .join(".local/share/unity3d/WeirdBeard/Tricky Towers"),
                disk: None
            }]
        );
    }
    #[test]
    fn root_overrides_apply_only_on_their_platform_and_refuse_what_is_not_understood() {
        let ufs = |rule: Value| json!({"rootoverrides":{"0":rule}});
        let rule = json!({"os":"Linux","oscompare":"=","root":"WinAppDataLocal",
            "useinstead":"LinuxHome","addpath":"games",
            "pathtransforms":{"0":{"find":"Studio","replace":"studio"}}});
        let linux = root_overrides(&ufs(rule.clone()), false).unwrap();
        assert_eq!(linux["winappdatalocal"].root, "linuxhome");
        assert_eq!(
            linux["winappdatalocal"].apply("Studio/Game"),
            "games/studio/Game"
        );
        assert_eq!(linux["winappdatalocal"].apply("Other"), "games/Other");
        assert!(root_overrides(&ufs(rule.clone()), true).unwrap().is_empty());
        for bad in [
            json!({"os":"Linux","oscompare":"<>","root":"A","useinstead":"B"}),
            json!({"os":"Plan9","oscompare":"=","root":"A","useinstead":"B"}),
            json!({"os":"Linux","oscompare":"=","root":"A","useinstead":"B","addpath":"../up"}),
            json!({"os":"Linux","oscompare":"=","root":"A","useinstead":"B",
                "pathtransforms":{"0":{"find":"x","replace":"/abs"}}}),
        ] {
            assert!(root_overrides(&ufs(bad), false).is_err());
        }
    }
    #[test]
    fn native_cloud_roots_come_from_the_progress_record_and_mount_over_the_core_home() {
        let mut f = Fixture::new();
        use mygs_library::progress::HomeRoots;
        // The record names the real HOME with its own XDG roots (P2 design choice 2).
        let real = f._dir.path().join("real-home");
        let roots = HomeRoots {
            home: real.clone(),
            config: f._dir.path().join("xdg-config"),
            data: real.join(".local/share"),
            cache: real.join(".cache"),
        };
        for path in [
            roots.config.join("unity3d/Geod/3dSen"),
            real.join(".local/share/3dSen"),
            real.join("saves"),
        ] {
            fs::create_dir_all(path).unwrap();
        }
        f.ufs(json!({"savefiles":{
            "0":{"root":"LinuxXdgConfigHome","path":"unity3d/Geod/3dSen","pattern":"*"},
            "1":{"root":"LinuxXdgDataHome","path":"3dSen","pattern":"*"},
            "2":{"root":"LinuxHome","path":"saves","pattern":"*"}}}));
        f.mapping.native_roots = Some(roots.clone());
        let plan = f.plan().unwrap();
        let home = &f.config.home;
        assert_eq!(plan.home, *home, "the core keeps its account home");
        let mut expected = vec![
            SaveRoot {
                source: roots.config.join("unity3d/Geod/3dSen"),
                target: home.join(".config/unity3d/Geod/3dSen"),
                disk: None,
            },
            SaveRoot {
                source: real.join(".local/share/3dSen"),
                target: home.join(".local/share/3dSen"),
                disk: None,
            },
            SaveRoot {
                source: real.join("saves"),
                target: home.join("saves"),
                disk: None,
            },
        ];
        expected.sort_by(|a, b| a.target.cmp(&b.target));
        assert_eq!(plan.save_roots, expected);
        // The Steam API root is a Cloud root at its own path, and nothing above it is.
        let cloud = plan.cloud_roots().unwrap();
        let api = f
            .config
            .root
            .join("userdata")
            .join((plan.steam_id.parse::<u64>().unwrap() as u32).to_string())
            .join(plan.app_id.to_string())
            .join("remote");
        assert_eq!(
            cloud.last().unwrap(),
            &SaveRoot {
                source: api.clone(),
                target: api.clone(),
                disk: None
            }
        );
        assert!(mapped_path(&cloud, &api.join("slot.sav")).is_some());
        assert!(mapped_path(&cloud, &f.config.root.join("userdata")).is_none());
        let args = plan.bubblewrap_args();
        assert_no_input_devices(&args);
        assert!(args.windows(3).any(|w| w[0] == "--bind"
            && w[1] == roots.config.join("unity3d/Geod/3dSen").as_os_str()
            && w[2] == home.join(".config/unity3d/Geod/3dSen").as_os_str()));
        // Revalidation rebuilds from the same record roots, and preparing creates the
        // mount points in the core's home (bwrap cannot create them under its read-only
        // bind of that home).
        plan.revalidate().unwrap();
        assert!(!home.join(".config").exists());
        plan.prepare().unwrap();
        for root in &plan.save_roots {
            assert!(root.target.is_dir());
            assert_eq!(
                fs::metadata(&root.target).unwrap().permissions().mode() & 0o077,
                0
            );
        }
        // The baseline core, which is not sandboxed, reads the record's progress at the
        // same core paths, and cannot write it.
        let saved = real.join("saves");
        fs::write(saved.join("progress.sav"), b"progress").unwrap();
        let args = plan.baseline_bubblewrap_args().unwrap().unwrap();
        assert_no_input_devices(&args);
        assert_eq!(args.iter().filter(|arg| *arg == "--ro-bind").count(), 3);
        assert!(!args.iter().any(|arg| arg == "--bind"));
        let output = std::process::Command::new("bwrap")
            .args(&args)
            .args([
                "/bin/sh",
                "-c",
                "cat \"$1/progress.sav\" && ! touch \"$1/new\"",
                "sh",
            ])
            .arg(home.join("saves"))
            .output()
            .unwrap();
        assert!(
            output.status.success() && output.stdout == b"progress",
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!saved.join("new").exists() && !home.join("saves/progress.sav").exists());
        assert_eq!(
            host_path(&plan.save_roots, &home.join("saves/slot/1.sav")),
            saved.join("slot/1.sav")
        );
        assert_eq!(host_path(&plan.save_roots, &home.join("saves")), saved);
        assert_eq!(host_path(&plan.save_roots, &f.config.root), f.config.root);
        assert_eq!(plan.mapping().native_roots, Some(roots));
        // Without a record the roots stay in the core's home, as before.
        f.mapping.native_roots = None;
        fs::create_dir_all(home.join(".config/unity3d/Geod/3dSen")).unwrap();
        fs::create_dir_all(home.join(".local/share/3dSen")).unwrap();
        fs::create_dir_all(home.join("saves")).unwrap();
        let core = f.plan().unwrap();
        assert!(
            core.save_roots
                .iter()
                .all(|root| root.source == root.target)
        );
        assert_ne!(core.fingerprint, plan.fingerprint);
        assert!(core.baseline_bubblewrap_args().unwrap().is_none());
    }
    #[test]
    fn rejects_unregistered_incomplete_changed_or_cross_account_sources() {
        let f = Fixture::new();
        let plan = f.plan().unwrap();
        fs::remove_file(f.source.join("storage.json")).unwrap();
        assert!(f.plan().is_err());
        fs::write(
            f.source.join("storage.json"),
            serde_json::to_vec(&json!({"libraries":[f._dir.path().join("library")]})).unwrap(),
        )
        .unwrap();
        fs::write(
            f.config.home.join(".mygs-steam-account.json"),
            b"{\"version\":1,\"steamId\":\"76561198000000001\"}",
        )
        .unwrap();
        assert!(plan.revalidate().is_err());
        fs::write(
            f.config.home.join(".mygs-steam-account.json"),
            serde_json::to_vec(&json!({"version":1,"steamId":ACCOUNT})).unwrap(),
        )
        .unwrap();
        let manifest = f
            .mapping
            .content_path
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("appmanifest_620.acf");
        let bytes = fs::read_to_string(&manifest).unwrap();
        fs::write(
            &manifest,
            bytes.replace("\"StateFlags\" \"4\"", "\"StateFlags\" \"1026\""),
        )
        .unwrap();
        assert!(plan.revalidate().is_err());
    }
    #[test]
    fn dependency_with_only_a_queued_update_keeps_its_installed_build() {
        for (extra, resolves) in [
            ("", true),
            (
                "\"BytesDownloaded\" \"0\" \"BytesStaged\" \"0\" \"StagingSize\" \"0\"",
                true,
            ),
            ("\"BytesStaged\" \"4096\"", false),
            ("\"BytesDownloaded\" \"4096\"", false),
            ("\"StagingSize\" \"4096\"", false),
        ] {
            for flags in ["6", "1026", "1030", "38"] {
                let f = Fixture::new();
                f.software(9001, "Runtime", None);
                let acf = f._dir.path().join("library/steamapps/appmanifest_9001.acf");
                let bytes = fs::read_to_string(&acf).unwrap().replace(
                    "\"StateFlags\" \"4\"",
                    &format!("\"StateFlags\" \"{flags}\" \"TargetBuildID\" \"99\" {extra}"),
                );
                fs::write(&acf, bytes).unwrap();
                let plan = f.plan_with_dependencies(&[9001]);
                assert_eq!(plan.is_ok(), resolves && flags == "6", "{flags} {extra}");
                if let Ok(plan) = plan {
                    let path = plan.prepare().unwrap();
                    let manifest = crate::vdf::parse(
                        &fs::read(
                            path.parent()
                                .unwrap()
                                .join("steamapps/appmanifest_9001.acf"),
                        )
                        .unwrap(),
                    )
                    .unwrap();
                    assert_eq!(manifest["AppState"]["StateFlags"], "4");
                    assert_eq!(manifest["AppState"]["buildid"], "21");
                    assert!(manifest["AppState"].get("TargetBuildID").is_none());
                }
            }
        }
    }
    #[test]
    fn changed_directory_identity_and_linked_save_roots_are_refused() {
        let f = Fixture::new();
        let plan = f.plan().unwrap();
        let saves = f.mapping.content_path.join("saves").join(ACCOUNT);
        fs::rename(&saves, saves.with_extension("retained")).unwrap();
        fs::create_dir(&saves).unwrap();
        assert!(plan.revalidate().is_err());
        fs::remove_dir(&saves).unwrap();
        std::os::unix::fs::symlink(saves.with_extension("retained"), &saves).unwrap();
        assert!(f.plan().is_err());
    }
    #[test]
    fn preparation_is_private_sanitized_and_does_not_adopt_content() {
        let f = Fixture::new();
        let plan = f.plan().unwrap();
        let path = plan.prepare().unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let manifest =
            fs::read(path.parent().unwrap().join("steamapps/appmanifest_620.acf")).unwrap();
        let parsed = crate::vdf::parse(&manifest).unwrap();
        assert!(parsed["AppState"].get("LastOwner").is_none());
        assert_eq!(parsed["AppState"]["Universe"], "1");
        assert_eq!(parsed["AppState"]["name"], "Fixture");
        assert!(!f.source.join("installs.json").exists());
        assert_eq!(
            fs::metadata(&plan.core_content_path).unwrap().ino(),
            fs::metadata(&f.mapping.content_path).unwrap().ino()
        );
        assert_eq!(
            fs::read(plan.core_content_path.join("asset.bin")).unwrap(),
            b"original asset"
        );
        plan.revalidate().unwrap();
    }
    #[test]
    fn sdk_shadercache_survives_repeat_preparation_but_a_linked_cache_is_refused() {
        let f = Fixture::new();
        let plan = f.plan().unwrap();
        let path = plan.prepare().unwrap();
        let cache = path.parent().unwrap().join("steamapps/shadercache");
        fs::create_dir_all(cache.join("620")).unwrap();
        fs::write(
            cache.join("620/cache.bin"),
            b"preserve private shader cache",
        )
        .unwrap();
        plan.prepare().unwrap();
        assert_eq!(
            fs::read(cache.join("620/cache.bin")).unwrap(),
            b"preserve private shader cache"
        );
        let retained = path.parent().unwrap().join("retained-cache");
        fs::rename(&cache, &retained).unwrap();
        std::os::unix::fs::symlink(&retained, &cache).unwrap();
        assert!(plan.prepare().is_err());
        fs::remove_file(&cache).unwrap();
        fs::write(&cache, b"not a shader cache directory").unwrap();
        assert!(plan.prepare().is_err());
        assert_eq!(
            fs::read(retained.join("620/cache.bin")).unwrap(),
            b"preserve private shader cache"
        );
    }
    #[test]
    fn steam_input_workshop_survives_prepare_but_a_linked_one_is_refused() {
        let f = Fixture::new();
        let plan = f.plan().unwrap();
        let path = plan.prepare().unwrap();
        let workshop = path.parent().unwrap().join("steamapps/workshop");
        fs::create_dir_all(workshop.join("content/241100")).unwrap();
        fs::write(workshop.join("appworkshop_241100.acf"), b"steam input").unwrap();
        plan.revalidate().unwrap();
        plan.prepare().unwrap();
        assert_eq!(
            fs::read(workshop.join("appworkshop_241100.acf")).unwrap(),
            b"steam input"
        );
        let retained = path.parent().unwrap().join("retained-workshop");
        fs::rename(&workshop, &retained).unwrap();
        std::os::unix::fs::symlink(&retained, &workshop).unwrap();
        assert!(plan.prepare().is_err());
        fs::remove_file(&workshop).unwrap();
        fs::write(&workshop, b"not a directory").unwrap();
        assert!(plan.prepare().is_err());
    }
    #[test]
    fn steam_controller_configs_survive_prepare_but_other_common_entries_are_refused() {
        let f = Fixture::new();
        let plan = f.plan().unwrap();
        let path = plan.prepare().unwrap();
        let common = path.parent().unwrap().join("steamapps/common");
        let configs = common.join("Steam Controller Configs");
        fs::create_dir_all(configs.join("123")).unwrap();
        plan.prepare().unwrap();
        plan.revalidate().unwrap();
        let retained = path.parent().unwrap().join("retained-configs");
        fs::rename(&configs, &retained).unwrap();
        std::os::unix::fs::symlink(&retained, &configs).unwrap();
        assert!(plan.prepare().is_err());
        fs::remove_file(&configs).unwrap();
        fs::rename(&retained, &configs).unwrap();
        plan.prepare().unwrap();
        fs::create_dir(common.join("Other")).unwrap();
        assert!(plan.prepare().is_err());
    }
    #[test]
    fn native_sdk_current_app_scratch_prefix_is_private_and_not_mapping_authority() {
        let f = Fixture::new();
        let plan = f.plan().unwrap();
        assert!(plan.compat_data_path.is_none());
        let path = plan.prepare().unwrap();
        let scratch = path.parent().unwrap().join("steamapps/compatdata/620");
        fs::create_dir(&scratch).unwrap();
        fs::write(scratch.join("sdk-state"), b"retain SDK scratch").unwrap();
        plan.revalidate().unwrap();
        plan.prepare().unwrap();
        assert_eq!(
            fs::read(scratch.join("sdk-state")).unwrap(),
            b"retain SDK scratch"
        );
        fs::rename(&scratch, scratch.with_extension("retained")).unwrap();
        assert!(plan.prepare().is_err());
        fs::remove_dir_all(scratch.with_extension("retained")).unwrap();
        std::os::unix::fs::symlink(&f.mapping.content_path, &scratch).unwrap();
        assert!(plan.prepare().is_err());
        assert!(plan.compat_data_path.is_none());
    }
    #[test]
    fn placeholder_tool_scratch_compatdata_zero_is_admitted_for_every_plan() {
        let mut f = Fixture::new();
        f.proton();
        let plan = f.plan().unwrap();
        assert!(plan.compat_tool.is_none());
        let path = plan.prepare().unwrap();
        // Steam makes compatdata/0 for the placeholder tool, whose app id is 0.
        let zero = path.parent().unwrap().join("steamapps/compatdata/0");
        fs::create_dir(&zero).unwrap();
        fs::set_permissions(&zero, fs::Permissions::from_mode(0o700)).unwrap();
        plan.revalidate().unwrap();
        plan.prepare().unwrap();
        fs::set_permissions(&zero, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(plan.prepare().is_err());
        fs::remove_dir(&zero).unwrap();
        fs::write(&zero, b"not a directory").unwrap();
        assert!(plan.prepare().is_err());
        fs::remove_file(&zero).unwrap();
        std::os::unix::fs::symlink(&f.mapping.content_path, &zero).unwrap();
        assert!(plan.prepare().is_err());
        fs::remove_file(&zero).unwrap();
        plan.prepare().unwrap();

        // The registered placeholder stays, so Steam makes compatdata/0 for a Steam-tool plan
        // and a native game too (Tricky Towers and Log Riders lost Cloud to it).
        for tool in [true, false] {
            let mut f = Fixture::new();
            if tool {
                f.proton();
                f.tool();
            }
            let plan = f.plan().unwrap();
            assert_eq!(plan.compat_tool.is_some(), tool);
            let path = plan.prepare().unwrap();
            let zero = path.parent().unwrap().join("steamapps/compatdata/0");
            fs::create_dir(&zero).unwrap();
            fs::set_permissions(&zero, fs::Permissions::from_mode(0o700)).unwrap();
            plan.revalidate().unwrap();
            plan.prepare().unwrap();
            fs::remove_dir(&zero).unwrap();
            std::os::unix::fs::symlink(&f.mapping.content_path, &zero).unwrap();
            assert!(plan.prepare().is_err());
        }
    }
    #[test]
    fn genuine_sdk_legacy_alias_survives_prepare_but_other_links_are_refused() {
        let f = Fixture::new();
        let plan = f.plan().unwrap();
        let path = plan.prepare().unwrap();
        let target = f.config.root.join("legacycompat/Steam.dll");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, b"fixture provisioned legacy ABI").unwrap();
        let alias = path.parent().unwrap().join("steamapps/common/Steam.dll");
        std::os::unix::fs::symlink(&target, &alias).unwrap();
        plan.prepare().unwrap();
        assert_eq!(fs::read_link(&alias).unwrap(), target);
        fs::remove_file(&alias).unwrap();
        std::os::unix::fs::symlink(f.mapping.content_path.join("asset.bin"), &alias).unwrap();
        assert!(plan.prepare().is_err());
        fs::remove_file(&alias).unwrap();
        fs::write(&alias, b"not an SDK alias").unwrap();
        assert!(plan.prepare().is_err());
        fs::remove_file(&alias).unwrap();
        std::os::unix::fs::symlink(&target, &alias).unwrap();
        fs::remove_file(&target).unwrap();
        std::os::unix::fs::symlink(f.mapping.content_path.join("asset.bin"), &target).unwrap();
        assert!(plan.prepare().is_err());
    }
    #[test]
    fn mount_namespace_denies_asset_changes_and_allows_only_exact_save_writes() {
        let f = Fixture::new();
        let plan = f.plan().unwrap();
        plan.prepare().unwrap();
        fs::write(f.config.home.join("other-game.sav"), b"retain").unwrap();
        let source = f.mapping.content_path.clone();
        let save = source.join("saves").join(ACCOUNT);
        let script = r#"
import errno,os,sys
source,core,save,home,runtime=sys.argv[1:]
assert (os.stat(source).st_dev,os.stat(source).st_ino)==(os.stat(core).st_dev,os.stat(core).st_ino)
for path in [source+'/asset.bin',core+'/asset.bin',source+'/new-asset.bin',home+'/other-game.sav']:
    try:
        with open(path,'wb') as f: f.write(b'forbidden')
    except OSError as e:
        assert e.errno in (errno.EROFS,errno.EACCES),e
    else: raise AssertionError('asset was writable: '+path)
for path in [save+'/checkpoint.sav',core+'/saves/'+os.path.basename(save)+'/checkpoint2.sav',runtime+'/core-state']:
    with open(path,'wb') as f: f.write(b'checkpoint')
"#;
        let output = std::process::Command::new("bwrap")
            .args(plan.bubblewrap_args())
            .arg("/usr/bin/python3")
            .arg("-c")
            .arg(script)
            .args([
                source.as_path(),
                plan.core_content_path.as_path(),
                save.as_path(),
                f.config.home.as_path(),
                f.config.root.as_path(),
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read(source.join("asset.bin")).unwrap(),
            b"original asset"
        );
        assert_eq!(
            fs::read(save.join("checkpoint.sav")).unwrap(),
            b"checkpoint"
        );
        assert_eq!(
            fs::read(save.join("checkpoint2.sav")).unwrap(),
            b"checkpoint"
        );
    }

    #[test]
    fn unknown_overrides_roots_and_missing_external_save_directories_fail_closed() {
        for ufs in [
            json!({"savefiles":{"0":{"root":"unknown","path":"foo","pattern":"*"}}}),
            json!({"rootoverrides":{"0":{"os":"Linux","oscompare":"="}}}),
            json!({"savefiles":{"0":{"root":"GameInstall","path":"missing","pattern":"*"}}}),
            json!({"savefiles":{"0":{"root":"GameInstall","path":"../escape","pattern":"*"}}}),
        ] {
            let f = Fixture::new();
            f.ufs(ufs);
            assert!(f.plan().is_err());
        }
    }
    #[test]
    fn a_save_root_a_never_played_game_has_not_made_yet_is_created_private() {
        let mut f = Fixture::new();
        let prefix = f.proton();
        let roaming = prefix.join("drive_c/users/steamuser/AppData/Roaming");
        fs::remove_dir_all(&roaming).unwrap();
        // Split Fiction's rule: WinAppDataLocal/SplitFiction, under a folder Wine never made.
        f.ufs(json!({"savefiles":{"0":{"root":"WinAppDataLocalLow","path":"Studio/Game","pattern":"*.sav"}}}));
        let plan = f.plan().unwrap();
        let save = prefix.join("drive_c/users/steamuser/AppData/LocalLow/Studio/Game");
        assert_eq!(plan.save_roots[0].source, save);
        let meta = fs::symlink_metadata(&save).unwrap();
        assert!(meta.is_dir());
        assert_eq!(meta.permissions().mode() & 0o777, 0o700);
        plan.revalidate().unwrap();
        assert_eq!(f.plan().unwrap().fingerprint, plan.fingerprint);
    }
    #[test]
    fn a_readiness_build_writes_nothing_and_reports_a_missing_save_root() {
        let mut f = Fixture::new();
        let prefix = f.proton();
        let save = prefix.join("drive_c/users/steamuser/AppData/Roaming/Cuphead");
        fs::remove_dir(&save).unwrap();
        let inspected = ReferencePlan::inspect(&f.source, &f.config, "620", ACCOUNT, &f.mapping);
        assert_eq!(
            inspected.err().unwrap().to_string(),
            "cloud_save_root_missing"
        );
        assert!(!save.exists());
        f.plan().unwrap();
        assert!(save.is_dir());
        ReferencePlan::inspect(&f.source, &f.config, "620", ACCOUNT, &f.mapping).unwrap();
    }
    #[test]
    fn a_new_environment_without_a_drive_gets_its_save_root_before_proton_first_runs() {
        let mut f = Fixture::new();
        let prefix = f.proton();
        fs::remove_dir_all(prefix.join("drive_c")).unwrap();
        // BioShock Remastered on 19 Dec 2026: the first launch's plan ran before Proton made drive_c.
        f.ufs(json!({"savefiles":{"0":{"root":"WinMyDocuments","path":"BioshockHD/BioShock/SaveGames","pattern":"*.bsb"}}}));
        let inspected = ReferencePlan::inspect(&f.source, &f.config, "620", ACCOUNT, &f.mapping);
        assert_eq!(
            inspected.err().unwrap().to_string(),
            "cloud_save_root_missing"
        );
        assert!(!prefix.join("drive_c").exists());
        let plan = f.plan().unwrap();
        let save = prefix.join("drive_c/users/steamuser/Documents/BioshockHD/BioShock/SaveGames");
        assert_eq!(plan.save_roots[0].source, save);
        assert!(save.is_dir());
    }
    #[test]
    fn a_save_folder_the_game_spelled_in_another_case_is_the_save_root() {
        let mut f = Fixture::new();
        let prefix = f.proton();
        let documents = prefix.join("drive_c/users/steamuser/Documents");
        let game = documents.join("BioshockHD/Bioshock");
        fs::create_dir_all(game.join("SaveGames")).unwrap();
        fs::write(game.join("SaveGames/slot.bsb"), "mine").unwrap();
        f.ufs(json!({"savefiles":{"0":{"root":"WinMyDocuments","path":"BioshockHD/BioShock/SaveGames","pattern":"*.bsb"}}}));
        let plan = f.plan().unwrap();
        assert_eq!(plan.save_roots[0].on_disk(), game.join("SaveGames"));
        // The core still sees the rule's own spelling, in its view and at the prefix's path.
        assert_eq!(
            plan.save_roots[0].source,
            documents.join("BioshockHD/BioShock/SaveGames")
        );
        assert!(
            plan.save_roots[0]
                .target
                .ends_with("Documents/BioshockHD/BioShock/SaveGames")
        );
        assert!(!documents.join("BioshockHD/BioShock").exists());
        // Two spellings of one folder: the game may use either, so Cloud is refused.
        fs::create_dir_all(documents.join("BioshockHD/BioShock/SaveGames")).unwrap();
        fs::write(
            documents.join("BioshockHD/BioShock/SaveGames/other.bsb"),
            "x",
        )
        .unwrap();
        assert!(
            f.plan()
                .err()
                .unwrap()
                .to_string()
                .starts_with("cloud_path_unverified")
        );
        assert_eq!(fs::read(game.join("SaveGames/slot.bsb")).unwrap(), b"mine");
    }
    #[test]
    fn a_core_path_at_either_rule_spelling_is_read_from_the_folder_on_disk() {
        let roots = [SaveRoot {
            source: "/prefix/Documents/BioshockHD/BioShock/SaveGames".into(),
            target: "/core/compatdata/1/Documents/BioshockHD/BioShock/SaveGames".into(),
            disk: Some("/prefix/Documents/BioshockHD/Bioshock/SaveGames".into()),
        }];
        let disk = Path::new("/prefix/Documents/BioshockHD/Bioshock/SaveGames/slot.bsb");
        for seen in [
            "/prefix/Documents/BioshockHD/BioShock/SaveGames/slot.bsb",
            "/core/compatdata/1/Documents/BioshockHD/BioShock/SaveGames/slot.bsb",
        ] {
            assert_eq!(mapped_path(&roots, Path::new(seen)).unwrap(), disk);
        }
        assert!(mapped_path(&roots, Path::new("/prefix/Documents/BioshockHD/other")).is_none());
    }
    #[test]
    fn a_spelling_holding_only_the_steam_marker_is_a_stray_and_not_the_save_root() {
        let mut f = Fixture::new();
        let prefix = f.proton();
        let documents = prefix.join("drive_c/users/steamuser/Documents/BioshockHD");
        fs::create_dir_all(documents.join("Bioshock/SaveGames")).unwrap();
        fs::write(documents.join("Bioshock/SaveGames/slot.bsb"), "mine").unwrap();
        let stray = documents.join("BioShock/SaveGames/steam_autocloud.vdf");
        fs::create_dir_all(stray.parent().unwrap()).unwrap();
        fs::write(&stray, "marker").unwrap();
        f.ufs(json!({"savefiles":{"0":{"root":"WinMyDocuments","path":"BioshockHD/BioShock/SaveGames","pattern":"*.bsb"}}}));
        let plan = f.plan().unwrap();
        assert_eq!(
            plan.save_roots[0].on_disk(),
            documents.join("Bioshock/SaveGames")
        );
        assert_eq!(fs::read(&stray).unwrap(), b"marker");
        // Only strays: the one spelling that is not the rule's is the game's; never a third.
        fs::rename(
            documents.join("Bioshock/SaveGames/slot.bsb"),
            documents.join("slot.bsb"),
        )
        .unwrap();
        let plan = f.plan().unwrap();
        assert_eq!(
            plan.save_roots[0].on_disk(),
            documents.join("Bioshock/SaveGames")
        );
        assert_eq!(
            plan.save_roots[0].source,
            documents.join("BioShock/SaveGames")
        );
        assert_eq!(fs::read_dir(&documents).unwrap().count(), 3);
        // Several other spellings, all strays: the rule's own.
        fs::create_dir_all(documents.join("BIOSHOCK/SaveGames")).unwrap();
        let plan = f.plan().unwrap();
        assert!(plan.save_roots[0].disk.is_none());
        fs::remove_dir_all(documents.join("BIOSHOCK")).unwrap();
        // A marker beside anything else is a save folder: both spellings, so refused.
        fs::write(stray.with_file_name("profile.bin"), "x").unwrap();
        fs::rename(
            documents.join("slot.bsb"),
            documents.join("Bioshock/SaveGames/slot.bsb"),
        )
        .unwrap();
        assert!(
            f.plan()
                .err()
                .unwrap()
                .to_string()
                .starts_with("cloud_path_unverified")
        );
    }
    fn tree(root: &Path) -> Vec<PathBuf> {
        let mut out = vec![];
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if fs::symlink_metadata(&path).unwrap().is_dir() {
                    pending.push(path.clone());
                }
                out.push(path);
            }
        }
        out.sort();
        out
    }
    /// The game spelled its save folder `Bioshock`; the core must find it at the rule's
    /// `BioShock` while nothing it does makes a folder in the real prefix.
    #[test]
    fn the_core_finds_the_rule_spelling_yet_makes_no_folder_in_the_prefix() {
        session_view_meets_the_core_checks(false);
    }
    #[test]
    fn the_core_finds_the_rule_spelling_over_a_stray_and_makes_no_folder() {
        session_view_meets_the_core_checks(true);
    }
    fn session_view_meets_the_core_checks(stray: bool) {
        let mut f = Fixture::new();
        let prefix = f.proton();
        let documents = prefix.join("drive_c/users/steamuser/Documents/BioshockHD");
        fs::create_dir_all(documents.join("Bioshock/SaveGames")).unwrap();
        fs::write(documents.join("Bioshock/SaveGames/slot.bsb"), "mine").unwrap();
        fs::write(documents.join("Bioshock/DeveloperFilms.txt"), "films").unwrap();
        if stray {
            // An older build's stray at the rule's spelling, holding only Steam's marker.
            fs::create_dir_all(documents.join("BioShock/SaveGames")).unwrap();
            fs::write(
                documents.join("BioShock/SaveGames/steam_autocloud.vdf"),
                "m",
            )
            .unwrap();
        }
        f.ufs(json!({"savefiles":{"0":{"root":"WinMyDocuments","path":"BioshockHD/BioShock/SaveGames","pattern":"*.bsb"}}}));
        let plan = f.plan().unwrap();
        plan.prepare().unwrap();
        let before = tree(&prefix);
        let view = plan.core_compat_data_path.clone().unwrap();
        let output =
            std::process::Command::new("bwrap")
                .args(plan.bubblewrap_args())
                .arg("/usr/bin/python3")
                .arg("-c")
                .arg(
                    r#"
import os,sys
save,films,view,prefix,source=sys.argv[1:]
# What the core checks (NativeReferencePlan.Verify): the view is the prefix's own directory
# object, and no writable mount in the prefix or its view but the save folder.
s,v=os.stat(prefix),os.stat(view)
assert (s.st_dev,s.st_ino)==(v.st_dev,v.st_ino),'view is not the prefix'
for line in open('/proc/self/mountinfo'):
    f=line.split(' ');path=f[4].replace('\\040',' ')
    inside=any(path==r or path.startswith(r+'/') for r in (view,prefix))
    if 'rw' in f[5].split(',') and inside:
        assert path in (save,os.path.realpath(save),source),'writable mount in the prefix: '+path
assert open(save+'/slot.bsb').read()=='mine'
# The core's own expected root: the rule's spelling under the prefix path, the same object.
assert open(source+'/slot.bsb').read()=='mine'
a,b=os.stat(source),os.stat(save)
assert (a.st_dev,a.st_ino)==(b.st_dev,b.st_ino),'rule path under the prefix is another folder'
assert open(films).read()=='films'
with open(save+'/new.bsb','w') as f:f.write('saved')
try:os.makedirs(view+'/drive_c/stray')
except OSError:pass
"#,
                )
                .arg(&plan.save_roots[0].target)
                .arg(view.join(
                    "drive_c/users/steamuser/Documents/BioshockHD/Bioshock/DeveloperFilms.txt",
                ))
                .arg(&view)
                .arg(&prefix)
                .arg(&plan.save_roots[0].source)
                .output()
                .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut after = tree(&prefix);
        let saved = documents.join("Bioshock/SaveGames/new.bsb");
        assert_eq!(fs::read(&saved).unwrap(), b"saved");
        after.retain(|path| *path != saved);
        assert_eq!(before, after);
    }
    #[test]
    fn a_baseline_core_archives_the_game_folder_at_the_rule_spelling_and_makes_no_folder() {
        baseline_view_shows_the_game_folder(false);
    }
    #[test]
    fn a_baseline_core_archives_the_game_folder_over_a_stray_and_makes_no_folder() {
        baseline_view_shows_the_game_folder(true);
    }
    fn baseline_view_shows_the_game_folder(stray: bool) {
        let mut f = Fixture::new();
        let prefix = f.proton();
        let documents = prefix.join("drive_c/users/steamuser/Documents/BioshockHD");
        fs::create_dir_all(documents.join("Bioshock/SaveGames")).unwrap();
        fs::write(documents.join("Bioshock/SaveGames/slot.bsb"), "mine").unwrap();
        if stray {
            // An older build's stray at the rule's spelling, holding only Steam's marker.
            fs::create_dir_all(documents.join("BioShock/SaveGames")).unwrap();
            fs::write(
                documents.join("BioShock/SaveGames/steam_autocloud.vdf"),
                "m",
            )
            .unwrap();
        }
        f.ufs(json!({"savefiles":{"0":{"root":"WinMyDocuments","path":"BioshockHD/BioShock/SaveGames","pattern":"*.bsb"}}}));
        let plan = f.plan().unwrap();
        let before = tree(&prefix);
        let args = plan.baseline_bubblewrap_args().unwrap().unwrap();
        let output = std::process::Command::new("bwrap")
            .args(args)
            .arg("/usr/bin/python3")
            .arg("-c")
            .arg(
                r#"
import errno,sys
source=sys.argv[1]
assert open(source+'/slot.bsb').read()=='mine'
try:open(source+'/new.bsb','w')
except OSError as e:assert e.errno in (errno.EROFS,errno.EACCES)
else:raise AssertionError('the baseline could write the saves')
"#,
            )
            .arg(&plan.save_roots[0].source)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(before, tree(&prefix));
    }
    /// BioShock's case: the rule says `BioShock`, the game wrote `Bioshock`, maybe beside a stray.
    fn respelled(stray: bool) -> (Fixture, ReferencePlan, PathBuf) {
        let mut f = Fixture::new();
        let prefix = f.proton();
        let documents = prefix.join("drive_c/users/steamuser/Documents/BioshockHD");
        fs::create_dir_all(documents.join("Bioshock/SaveGames")).unwrap();
        fs::write(documents.join("Bioshock/SaveGames/slot.bsb"), "mine").unwrap();
        if stray {
            // An older build's stray at the rule's spelling, holding only Steam's marker.
            fs::create_dir_all(documents.join("BioShock/SaveGames")).unwrap();
            fs::write(
                documents.join("BioShock/SaveGames/steam_autocloud.vdf"),
                "m",
            )
            .unwrap();
        }
        f.ufs(json!({"savefiles":{"0":{"root":"WinMyDocuments","path":"BioshockHD/BioShock/SaveGames","pattern":"*.bsb"}}}));
        let plan = f.plan().unwrap();
        (f, plan, prefix)
    }
    #[test]
    fn a_baseline_start_leaves_the_core_view_folder_empty_for_its_link() {
        for stray in [false, true] {
            let (_f, plan, _) = respelled(stray);
            // A core started without a reference left this empty scratch folder (`ensure_alias`).
            let view = plan.core_compat_data_path.clone().unwrap();
            fs::create_dir_all(&view).unwrap();
            let output = std::process::Command::new("bwrap")
                .args(plan.baseline_bubblewrap_args().unwrap().unwrap())
                .arg("/usr/bin/true")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(fs::read_dir(&view).unwrap().count(), 0, "stray {stray}");
            plan.prepare().unwrap();
            assert!(
                fs::symlink_metadata(&view)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
        }
    }
    /// The core's own checks (`CloudTests --verify-plan`, built from stores/steam/runtime/tests
    /// with the pinned SDK): set MYGS_STEAM_CORE_CHECKS to that program and DOTNET_ROOT to the
    /// SDK. Without them these tests say so and check nothing.
    fn core_checks() -> Option<PathBuf> {
        let program = std::env::var_os("MYGS_STEAM_CORE_CHECKS").map(PathBuf::from);
        if program.is_none() {
            eprintln!("skipped: MYGS_STEAM_CORE_CHECKS is not set");
        }
        program
    }
    fn core_list(
        program: &Path,
        args: Vec<OsString>,
        mode: &str,
        plan_path: &Path,
        plan: &ReferencePlan,
    ) -> Value {
        let saves = serde_json::to_string(&plan.save_roots).unwrap();
        let output = std::process::Command::new("bwrap")
            .args(args)
            .arg(program)
            .args(["--verify-plan", mode])
            .args([plan_path, &plan.steam_root, &plan.home])
            .arg(saves)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{mode}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
    #[test]
    fn the_core_itself_accepts_both_starts_and_sees_the_same_saves_in_each() {
        let Some(program) = core_checks() else {
            return;
        };
        for stray in [false, true] {
            let (_f, plan, prefix) = respelled(stray);
            let view = plan.core_compat_data_path.clone().unwrap();
            fs::create_dir_all(&view).unwrap();
            let before = tree(&prefix);
            // Baseline: no plan, as the real baseline start has none; it lists the rule roots.
            let baseline = plan.baseline_bubblewrap_args().unwrap().unwrap();
            let archived = core_list(&program, baseline, "baseline", Path::new("-"), &plan);
            // Session: the core loads and verifies the plan (identities, mounts, writability)
            // and proves Steam's view of the save root, then lists it again.
            let plan_path = plan.prepare().unwrap();
            let session = core_list(
                &program,
                plan.bubblewrap_args(),
                "session",
                &plan_path,
                &plan,
            );
            assert_eq!(
                archived, session,
                "stray {stray}: the two starts saw different saves"
            );
            assert_eq!(archived[0]["Name"], "auto-0/slot.bsb", "stray {stray}");
            assert_eq!(archived.as_array().unwrap().len(), 1, "stray {stray}");
            assert_eq!(
                before,
                tree(&prefix),
                "stray {stray}: a folder appeared in the prefix"
            );
        }
    }
    #[test]
    fn a_missing_save_root_behind_a_link_or_outside_its_root_is_refused() {
        let mut f = Fixture::new();
        let prefix = f.proton();
        let outside = f._dir.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let roaming = prefix.join("drive_c/users/steamuser/AppData/Roaming");
        fs::remove_dir_all(&roaming).unwrap();
        std::os::unix::fs::symlink(&outside, &roaming).unwrap();
        let error = f.plan().err().unwrap().to_string();
        assert!(error.starts_with("cloud_path_unverified"), "{error}");
        assert!(!outside.join("Cuphead").exists());
        fs::remove_file(&roaming).unwrap();
        fs::create_dir(&roaming).unwrap();
        for path in ["../../../../../outside/Escaped", "/outside/Escaped"] {
            f.ufs(json!({"savefiles":{"0":{"root":"WinAppDataRoaming","path":path,"pattern":"*.sav"}}}));
            assert!(f.plan().is_err());
        }
        assert!(!outside.join("Escaped").exists());
        assert!(!roaming.join("Cuphead").exists());
    }
    #[test]
    fn selected_account_prefix_self_link_is_proven_and_only_its_saves_are_writable() {
        let mut f = Fixture::new();
        let prefix = f.proton();
        let plan = f.plan().unwrap();
        let path = plan.prepare().unwrap();
        assert_eq!(
            plan.save_roots[0].source,
            prefix.join("drive_c/users/steamuser/AppData/Roaming/Cuphead")
        );
        assert_eq!(
            fs::metadata(plan.core_compat_data_path.as_ref().unwrap())
                .unwrap()
                .ino(),
            fs::metadata(&prefix).unwrap().ino()
        );
        fs::write(prefix.join("system.reg"), b"retain").unwrap();
        let script = r#"
import errno,os,sys
prefix,core,save=sys.argv[1:]
assert (os.stat(prefix).st_dev,os.stat(prefix).st_ino)==(os.stat(core).st_dev,os.stat(core).st_ino)
for path in [prefix+'/new-folder',core+'/new-folder']:
    try:os.mkdir(path)
    except OSError as e: assert e.errno in (errno.EROFS,errno.EACCES)
    else: raise AssertionError('prefix took a folder: '+path)
for path in [prefix+'/system.reg',core+'/system.reg']:
    try:
        with open(path,'wb') as f: f.write(b'forbidden')
    except OSError as e: assert e.errno in (errno.EROFS,errno.EACCES)
    else: raise AssertionError('prefix was writable')
with open(save+'/checkpoint.sav','wb') as f:f.write(b'checkpoint')
"#;
        let output = std::process::Command::new("bwrap")
            .args(plan.bubblewrap_args())
            .arg("/usr/bin/python3")
            .arg("-c")
            .arg(script)
            .args([
                prefix.as_path(),
                plan.core_compat_data_path.as_ref().unwrap().as_path(),
                plan.save_roots[0].target.as_path(),
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(fs::read(prefix.join("system.reg")).unwrap(), b"retain");
        assert!(path.exists());
        fs::write(f.source.join("environment-accounts/fixture.json"),serde_json::to_vec(&json!({"version":1,"environment":"fixture","steam_id":"76561198000000001","app_id":"620","prefix":prefix})).unwrap()).unwrap();
        assert!(plan.revalidate().is_err());
    }
    #[test]
    fn substituted_host_alias_and_nonprivate_stage_are_refused() {
        let f = Fixture::new();
        let plan = f.plan().unwrap();
        plan.prepare().unwrap();
        fs::remove_file(&plan.core_content_path).unwrap();
        std::os::unix::fs::symlink(&f.config.home, &plan.core_content_path).unwrap();
        assert!(plan.revalidate().is_err());
        fs::remove_file(&plan.core_content_path).unwrap();
        std::os::unix::fs::symlink(&f.mapping.content_path, &plan.core_content_path).unwrap();
        fs::set_permissions(plan.stage(), fs::Permissions::from_mode(0o777)).unwrap();
        assert!(plan.prepare().is_err());
    }
    #[test]
    fn idle_retirement_removes_only_unchanged_aliases_created_by_its_plan() {
        let f = Fixture::new();
        let plan = f.plan().unwrap();
        plan.prepare().unwrap();
        plan.retire_aliases().unwrap();
        assert!(fs::symlink_metadata(&plan.core_content_path).is_err());
        assert!(f.mapping.content_path.is_dir());
        plan.prepare().unwrap();
        assert!(plan.core_content_path.exists());
        fs::remove_file(&plan.core_content_path).unwrap();
        std::os::unix::fs::symlink(&f.config.home, &plan.core_content_path).unwrap();
        assert!(plan.retire_aliases().is_err());
        assert_eq!(
            fs::read_link(&plan.core_content_path).unwrap(),
            f.config.home
        );
    }
    #[test]
    fn an_empty_scratch_folder_left_by_an_unwrapped_core_yields_to_the_alias() {
        let mut f = Fixture::new();
        let prefix = f.proton();
        let plan = f.plan().unwrap();
        let alias = plan.core_compat_data_path.clone().unwrap();
        fs::create_dir_all(&alias).unwrap();
        plan.prepare().unwrap();
        assert_eq!(fs::read_link(&alias).unwrap(), prefix);
        plan.retire_aliases().unwrap();
        fs::create_dir_all(alias.join("pfx")).unwrap();
        let error = plan.prepare().err().unwrap().to_string();
        assert!(error.contains("core_reference_alias_changed"), "{error}");
        assert!(alias.join("pfx").is_dir());
    }
    #[test]
    fn a_matching_alias_that_predates_preparation_is_never_removed() {
        let f = Fixture::new();
        let plan = f.plan().unwrap();
        fs::create_dir_all(plan.core_content_path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&f.mapping.content_path, &plan.core_content_path).unwrap();
        plan.prepare().unwrap();
        plan.retire_aliases().unwrap();
        assert_eq!(
            fs::read_link(&plan.core_content_path).unwrap(),
            f.mapping.content_path
        );
    }
    #[test]
    fn a_replaced_link_with_the_same_target_loses_retirement_authority() {
        let f = Fixture::new();
        let plan = f.plan().unwrap();
        plan.prepare().unwrap();
        let replacement = plan.core_content_path.with_extension("replacement");
        std::os::unix::fs::symlink(&f.mapping.content_path, &replacement).unwrap();
        fs::rename(replacement, &plan.core_content_path).unwrap();
        assert!(plan.retire_aliases().is_err());
        assert!(plan.core_content_path.exists());
    }
    #[test]
    fn a_writable_save_ancestor_cannot_overmount_original_content() {
        let mut f = Fixture::new();
        let nested = f.config.home.join("library");
        fs::rename(f._dir.path().join("library"), &nested).unwrap();
        f.mapping.content_path = nested.join("steamapps/common/Fixture");
        fs::write(
            f.source.join("storage.json"),
            serde_json::to_vec(&json!({"libraries":[nested]})).unwrap(),
        )
        .unwrap();
        f.ufs(json!({"savefiles":{"0":{"root":"LinuxHome","path":"library","pattern":"*.sav"}}}));
        match f.plan() {
            Err(error) => assert!(
                error
                    .to_string()
                    .contains("cloud_mount_topology_unverified"),
                "{error}"
            ),
            Ok(plan) => {
                plan.prepare().unwrap();
                let output = std::process::Command::new("bwrap")
                    .args(plan.bubblewrap_args())
                    .arg("/usr/bin/python3")
                    .arg("-c")
                    .arg("import sys;open(sys.argv[1],'wb').write(b'overmounted')")
                    .arg(f.mapping.content_path.join("asset.bin"))
                    .output()
                    .unwrap();
                assert!(
                    !output.status.success(),
                    "writable save ancestor hid the original read-only asset mount"
                );
                panic!("unsafe mount topology was accepted");
            }
        }
    }
    impl Fixture {
        fn tool_cache(&self, library: &Path) {
            let mut bytes = vec![];
            bytes.extend(0x07564428u32.to_le_bytes());
            bytes.extend(1u32.to_le_bytes());
            for entry in fs::read_dir(library.join("steamapps")).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name();
                let Some(id) = name
                    .to_str()
                    .and_then(|name| name.strip_prefix("appmanifest_"))
                    .and_then(|name| name.strip_suffix(".acf"))
                    .and_then(|id| id.parse::<u32>().ok())
                else {
                    continue;
                };
                let mut payload = vec![];
                encode(
                    &json!({"appinfo":{"appid":id.to_string(),"common":{"type":"Tool"}}}),
                    &mut payload,
                );
                bytes.extend(id.to_le_bytes());
                bytes.extend((60 + payload.len() as u32).to_le_bytes());
                bytes.extend([0; 60]);
                bytes.extend(payload);
            }
            bytes.extend(0u32.to_le_bytes());
            fs::create_dir_all(library.join("appcache")).unwrap();
            fs::write(library.join("appcache/appinfo.vdf"), bytes).unwrap();
        }
        pub(crate) fn software(&self, id: u32, folder: &str, required: Option<u32>) -> PathBuf {
            let library = self._dir.path().join("library");
            let path = library.join("steamapps/common").join(folder);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("asset.bin"), b"tool assets").unwrap();
            fs::write(library.join(format!("steamapps/appmanifest_{id}.acf")),vdf_string(&json!({"AppState":{"appid":id.to_string(),"Universe":"1","name":folder,"installdir":folder,"StateFlags":"4","buildid":"21","LastOwner":ACCOUNT,"InstalledDepots":{id.to_string():{"manifest":"654321"}}}}))).unwrap();
            if let Some(required) = required {
                fs::write(
                    path.join("toolmanifest.vdf"),
                    vdf_string(&json!({"manifest":{"require_tool_appid":required.to_string()}})),
                )
                .unwrap();
            }
            self.tool_cache(&library);
            path
        }
        pub(crate) fn plan_with_dependencies(&self, ids: &[u32]) -> Result<ReferencePlan> {
            ReferencePlan::build_with_dependencies(
                &self.source,
                &self.config,
                "620",
                ACCOUNT,
                &self.mapping,
                ids,
            )
        }
        fn tool(&self) -> PathBuf {
            let root = self.tool_files();
            let path = self
                .source
                .parent()
                .unwrap()
                .join("environments/fixture.json");
            let mut record = json_read(&path).unwrap();
            record["runnerBinding"] = json!({"id":"selected-runtime","kind":"proton","family":"proton","path":root.join("proton"),"version":"selected"});
            fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
            root
        }
        fn tool_files(&self) -> PathBuf {
            let root = self
                ._dir
                .path()
                .join("tools/steamapps/common/Not-a-tool-name");
            fs::create_dir_all(&root).unwrap();
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
            fs::write(root.join("proton"), b"#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(root.join("proton"), fs::Permissions::from_mode(0o700)).unwrap();
            fs::write(
                root.join("toolmanifest.vdf"),
                b"\"manifest\" {\"version\" \"2\" \"commandline\" \"/proton %verb%\"}",
            )
            .unwrap();
            fs::write(root.parent().unwrap().parent().unwrap().join("appmanifest_1493710.acf"), b"\"AppState\" {\"appid\" \"1493710\" \"installdir\" \"Not-a-tool-name\" \"StateFlags\" \"4\" \"buildid\" \"17\" \"InstalledDepots\" {\"1493711\" {\"manifest\" \"987654\"}}}").unwrap();
            self.tool_cache(root.parent().unwrap().parent().unwrap().parent().unwrap());
            root
        }
    }
    #[test]
    fn a_mygs_managed_runtime_binding_is_profile_proof_not_a_steam_tool() {
        let mut f = Fixture::new();
        f.proton();
        let root = f._dir.path().join("runtimes/proton-x/proton-x-v3");
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(root.join("proton"), b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(root.join("proton"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(
            root.join("toolmanifest.vdf"),
            b"\"manifest\" {\"version\" \"2\" \"commandline\" \"/proton %verb%\"}",
        )
        .unwrap();
        let record = f.source.parent().unwrap().join("environments/fixture.json");
        let bind = |binding: Value| {
            let mut value = json_read(&record).unwrap();
            value["runnerBinding"] = binding;
            fs::write(&record, serde_json::to_vec(&value).unwrap()).unwrap();
        };
        bind(
            json!({"id":"proton-x","kind":"proton","family":"proton-wineland","path":root.join("proton"),"version":"v3"}),
        );
        let plan = f.plan().unwrap();
        assert!(serde_json::to_value(&plan).unwrap()["compatTool"].is_null());
        bind(
            json!({"id":"proton-x","kind":"proton","family":"proton-wineland","path":root.join("proton"),"version":"v4"}),
        );
        assert_ne!(f.plan().unwrap().fingerprint, plan.fingerprint);
        bind(
            json!({"id":"proton-x","kind":"wine","family":"proton-wineland","path":root.join("proton"),"version":"v3"}),
        );
        assert!(f.plan().is_err());
    }
    #[test]
    fn steams_own_prefix_maps_with_steams_tool_and_no_environment() {
        let mut f = Fixture::new();
        let prefix = f._dir.path().join("library/steamapps/compatdata/620");
        let save = prefix.join("pfx/drive_c/users/steamuser/AppData/Roaming/Cuphead");
        fs::create_dir_all(&save).unwrap();
        for path in [&prefix, &prefix.join("pfx")] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        f.mapping.compat_data_path = Some(prefix.clone());
        f.ufs(json!({"savefiles":{"0":{"root":"WinAppDataRoaming","path":"Cuphead/","pattern":"*.sav"}}}));
        let tool = f.tool_files().join("proton");
        f.mapping.compat_tool = Some(tool.clone());
        let plan = f.plan().unwrap();
        assert_eq!(plan.save_roots[0].source, save);
        assert_eq!(plan.compat_tool.as_ref().unwrap().app_id, 1493710);
        assert_eq!(plan.mapping().compat_tool, Some(tool));
        plan.revalidate().unwrap();
        // Without Steam's tool the prefix still maps; another prefix needs an environment.
        f.mapping.compat_tool = None;
        assert!(f.plan().unwrap().compat_tool.is_none());
        let other = f._dir.path().join("elsewhere/compatdata/620");
        fs::create_dir_all(other.join("pfx")).unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o700)).unwrap();
        f.mapping.compat_data_path = Some(other);
        assert!(f.plan().is_err());
    }
    #[test]
    fn selected_proton_tool_uses_its_completed_manifest_identity_not_its_folder_name() {
        let mut f = Fixture::new();
        f.proton();
        let tool = f.tool();
        let plan = f.plan().unwrap();
        let wire = serde_json::to_value(&plan).unwrap();
        assert_eq!(wire["compatTool"]["appId"], 1493710);
        assert_eq!(
            wire["compatTool"]["path"],
            tool.join("proton").to_string_lossy().as_ref()
        );
        assert_eq!(
            wire["compatTool"]["scriptSha256"],
            hash(&fs::read(tool.join("proton")).unwrap())
        );
        assert_eq!(
            wire["compatTool"]["manifestSha256"],
            hash(&fs::read(tool.join("toolmanifest.vdf")).unwrap())
        );
        let args = plan.bubblewrap_args();
        assert!(args.windows(3).any(|args| args
            == [
                OsString::from("--ro-bind"),
                tool.clone().into_os_string(),
                tool.clone().into_os_string()
            ]));
        for file in [
            tool.join("proton"),
            tool.join("toolmanifest.vdf"),
            tool.parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("appmanifest_1493710.acf"),
        ] {
            let before = fs::read(&file).unwrap();
            fs::write(&file, [before.as_slice(), b"\n"].concat()).unwrap();
            assert!(
                plan.revalidate().is_err(),
                "changed {} was accepted",
                file.display()
            );
            fs::write(&file, before).unwrap();
            plan.revalidate().unwrap();
        }
        let original = tool.with_extension("retained");
        fs::rename(&tool, &original).unwrap();
        fs::create_dir(&tool).unwrap();
        for name in ["proton", "toolmanifest.vdf"] {
            fs::copy(original.join(name), tool.join(name)).unwrap();
        }
        assert!(plan.revalidate().is_err());
    }
    #[test]
    fn incomplete_missing_linked_or_non_proton_tools_never_authorize_mapping() {
        for invalid in [
            "missing-acf",
            "incomplete-acf",
            "missing-script",
            "linked-script",
            "non-proton",
            "ambiguous-acf",
        ] {
            let mut f = Fixture::new();
            f.proton();
            let tool = f.tool();
            let acf = tool
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("appmanifest_1493710.acf");
            match invalid {
                "missing-acf" => {
                    fs::remove_file(&acf).unwrap();
                }
                "incomplete-acf" => {
                    let s = fs::read_to_string(&acf).unwrap();
                    fs::write(
                        &acf,
                        s.replace("\"StateFlags\" \"4\"", "\"StateFlags\" \"1026\""),
                    )
                    .unwrap();
                }
                "missing-script" => {
                    fs::remove_file(tool.join("proton")).unwrap();
                }
                "linked-script" => {
                    fs::rename(tool.join("proton"), tool.join("real-proton")).unwrap();
                    std::os::unix::fs::symlink("real-proton", tool.join("proton")).unwrap();
                }
                "non-proton" => {
                    let p = f.source.parent().unwrap().join("environments/fixture.json");
                    let mut v = json_read(&p).unwrap();
                    v["runnerBinding"]["kind"] = json!("wine");
                    fs::write(p, serde_json::to_vec(&v).unwrap()).unwrap();
                }
                "ambiguous-acf" => {
                    let s = fs::read_to_string(&acf).unwrap();
                    fs::write(
                        acf.with_file_name("appmanifest_1493712.acf"),
                        s.replace("\"appid\" \"1493710\"", "\"appid\" \"1493712\""),
                    )
                    .unwrap();
                }
                _ => unreachable!(),
            }
            assert!(f.plan().is_err(), "{invalid} was accepted");
        }
    }
    #[test]
    fn writable_save_ancestor_cannot_overmount_the_selected_tool() {
        let mut f = Fixture::new();
        let prefix = f.proton();
        let tool = f.tool();
        let parent = prefix.join("drive_c/users/steamuser/AppData/Roaming/Cuphead/tools");
        fs::rename(
            tool.parent().unwrap().parent().unwrap().parent().unwrap(),
            &parent,
        )
        .unwrap();
        let path = f.source.parent().unwrap().join("environments/fixture.json");
        let mut record = json_read(&path).unwrap();
        record["runnerBinding"]["path"] =
            json!(parent.join("steamapps/common/Not-a-tool-name/proton"));
        fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
        assert!(f.plan().is_err());
    }
    #[test]
    fn a_selected_tool_under_writable_tmp_stays_read_only_in_the_core_namespace() {
        let mut f = Fixture::new();
        f.proton();
        assert!(serde_json::to_value(f.plan().unwrap()).unwrap()["compatTool"].is_null());
        let tool = f.tool();
        assert!(tool.starts_with(std::env::temp_dir()));
        let plan = f.plan().unwrap();
        plan.prepare().unwrap();
        let output = std::process::Command::new("bwrap")
            .args(plan.bubblewrap_args())
            .arg("/usr/bin/python3")
            .arg("-c")
            .arg(
                r#"
import errno,os,sys
root,save=sys.argv[1:]
for path in [root+'/proton',root+'/toolmanifest.vdf',root+'/new-tool-file']:
    try:
        with open(path,'wb') as f:f.write(b'forbidden')
    except OSError as e:assert e.errno in (errno.EROFS,errno.EACCES),e
    else:raise AssertionError('tool was writable: '+path)
with open(save+'/checkpoint.sav','wb') as f:f.write(b'allowed')
"#,
            )
            .arg(&tool)
            .arg(&plan.save_roots[0].target)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read(tool.join("proton")).unwrap(),
            b"#!/bin/sh\nexit 0\n"
        );
        assert_eq!(
            fs::read(plan.save_roots[0].source.join("checkpoint.sav")).unwrap(),
            b"allowed"
        );
    }
    #[test]
    fn selected_compatibility_tool_is_registered_as_software_in_the_private_index() {
        let mut f = Fixture::new();
        f.proton();
        let tool = f.tool();
        let plan = f.plan().unwrap();
        let wire = serde_json::to_value(&plan).unwrap();
        assert_eq!(wire["software"][0]["appId"], 1493710);
        assert_eq!(
            wire["software"][0]["sourcePath"],
            tool.to_string_lossy().as_ref()
        );
        let path = plan.prepare().unwrap();
        assert!(
            path.parent()
                .unwrap()
                .join("steamapps/appmanifest_1493710.acf")
                .is_file()
        );
    }
    #[test]
    fn stages_only_current_shared_apps_and_fingerprints_their_manifests() {
        let mut f = Fixture::new();
        let shared = f.mapping.content_path.with_file_name("Shared services");
        fs::create_dir(&shared).unwrap();
        let id = 4099820;
        let without = f.plan().unwrap();
        without.prepare().unwrap();
        let index = without.stage().join("steamapps");
        let library =
            crate::vdf::parse(&fs::read(index.join("libraryfolders.vdf")).unwrap()).unwrap();
        assert!(!index.join(format!("appmanifest_{id}.acf")).exists());
        assert!(
            library["libraryfolders"]["0"]["apps"]
                .get(id.to_string())
                .is_none()
        );
        without.retire_aliases().unwrap();

        let registry = f.source.join("installs.json");
        let library = shared.ancestors().nth(3).unwrap().to_str().unwrap();
        let key = format!("shared-{id}-{}", hash(library.as_bytes()));
        let record = |manifest: &str| {
            let installs = json!({key.clone(): {
                "appId": id.to_string(), "installDir": shared, "shared": true, "version": "21",
                "depots": [{"depotId": "4099821", "manifestId": manifest}]
            }});
            fs::write(&registry, installs.to_string()).unwrap();
        };
        record("123456");
        f.mapping.shared.push(crate::install_script::SharedScripts {
            app: id.to_string(),
            install: shared.clone(),
            depot_manifests: BTreeMap::from([("4099821".into(), "123456".into())]),
            scripts: vec![],
        });
        let with = f.plan().unwrap();
        assert_ne!(with.fingerprint, without.fingerprint);
        with.prepare().unwrap();
        let index = with.stage().join("steamapps");
        let library =
            crate::vdf::parse(&fs::read(index.join("libraryfolders.vdf")).unwrap()).unwrap();
        assert_eq!(library["libraryfolders"]["0"]["apps"][id.to_string()], "0");
        let manifest =
            crate::vdf::parse(&fs::read(index.join(format!("appmanifest_{id}.acf"))).unwrap())
                .unwrap();
        assert_eq!(manifest["AppState"]["installdir"], "Shared services");
        assert_eq!(manifest["AppState"]["StateFlags"], "4");
        assert_eq!(
            manifest["AppState"]["InstalledDepots"]["4099821"]["manifest"],
            "123456"
        );
        let core_path = f.config.root.join("steamapps/common/Shared services");
        assert_eq!(fs::read_link(&core_path).unwrap(), shared);
        let mounts = with.bubblewrap_args();
        assert!(mounts.windows(3).any(|args| args
            == [
                OsString::from("--ro-bind"),
                shared.clone().into_os_string(),
                core_path.clone().into_os_string()
            ]));
        let source_manifest = shared
            .ancestors()
            .nth(2)
            .unwrap()
            .join(format!("appmanifest_{id}.acf"));
        assert!(!mounts.contains(&source_manifest.into_os_string()));
        with.retire_aliases().unwrap();

        record("654321");
        assert!(with.revalidate().is_err());
        assert_eq!(f.plan().unwrap().fingerprint, without.fingerprint);
        f.mapping.shared[0]
            .depot_manifests
            .insert("4099821".into(), "654321".into());
        assert_ne!(f.plan().unwrap().fingerprint, with.fingerprint);

        fs::remove_dir(&shared).unwrap();
        assert_eq!(f.plan().unwrap().fingerprint, without.fingerprint);
    }
    #[test]
    fn attested_tools_and_toolmanifest_closure_are_sanitized_and_read_only() {
        let f = Fixture::new();
        f.software(9001, "Shared resources", Some(9002));
        f.software(9002, "Container runtime", Some(9003));
        f.software(9003, "Platform support", None);
        let plan = f.plan_with_dependencies(&[9001, 9002]).unwrap();
        assert_eq!(
            plan.software
                .iter()
                .map(|reference| reference.app_id)
                .collect::<Vec<_>>(),
            [9001, 9002, 9003]
        );
        let path = plan.prepare().unwrap();
        let index = path.parent().unwrap().join("steamapps");
        let library =
            crate::vdf::parse(&fs::read(index.join("libraryfolders.vdf")).unwrap()).unwrap();
        assert_eq!(library["libraryfolders"]["0"]["apps"]["9003"], "0");
        for reference in &plan.software {
            let manifest = crate::vdf::parse(
                &fs::read(index.join(format!("appmanifest_{}.acf", reference.app_id))).unwrap(),
            )
            .unwrap();
            assert_eq!(manifest["AppState"]["StateFlags"], "4");
            assert!(manifest["AppState"].get("LastOwner").is_none());
            assert_eq!(
                fs::metadata(&reference.source_path).unwrap().ino(),
                fs::metadata(&reference.core_path).unwrap().ino()
            );
        }
        let reference = &plan.software[0];
        let source_manifest = reference
            .source_path
            .parent()
            .and_then(Path::parent)
            .unwrap()
            .join(format!("appmanifest_{}.acf", reference.app_id));
        let output = std::process::Command::new("bwrap")
            .args(plan.bubblewrap_args())
            .arg("/usr/bin/python3")
            .arg("-c")
            .arg(
                r#"
import errno,sys
for root in sys.argv[1:3]:
    for path in [root+'/asset.bin',root+'/new-asset']:
        try:
            with open(path,'wb') as f:f.write(b'forbidden')
        except OSError as e:assert e.errno in (errno.EROFS,errno.EACCES),e
        else:raise AssertionError('software was writable: '+path)
try:
    with open(sys.argv[3],'wb') as f:f.write(b'forbidden source manifest write')
except OSError as e:assert e.errno in (errno.EROFS,errno.EACCES),e
else:raise AssertionError('original software ACF was writable')
"#,
            )
            .arg(&reference.source_path)
            .arg(&reference.core_path)
            .arg(source_manifest)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        plan.retire_aliases().unwrap();
        for reference in &plan.software {
            assert!(reference.source_path.join("asset.bin").is_file());
            assert!(fs::symlink_metadata(&reference.core_path).is_err());
        }
        assert!(f.mapping.content_path.join("asset.bin").is_file());
    }
    #[test]
    fn only_validated_planned_source_manifests_can_replace_provisional_private_records() {
        let f = Fixture::new();
        let source = f.software(9001, "Runtime", None);
        let plan = f.plan_with_dependencies(&[9001]).unwrap();
        let path = plan.prepare().unwrap();
        let index = path.parent().unwrap().join("steamapps");
        let projected = index.join("appmanifest_9001.acf");
        fs::write(&projected, b"provisional SDK record").unwrap();
        plan.prepare().unwrap();
        assert_eq!(
            crate::vdf::parse(&fs::read(&projected).unwrap()).unwrap()["AppState"]["StateFlags"],
            "4"
        );
        fs::write(&projected, b"another provisional SDK record").unwrap();
        fs::remove_file(
            source
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("appmanifest_9001.acf"),
        )
        .unwrap();
        assert!(plan.prepare().is_err());
        assert_eq!(
            fs::read(&projected).unwrap(),
            b"another provisional SDK record"
        );
        let f = Fixture::new();
        f.software(9001, "Runtime", None);
        let plan = f.plan_with_dependencies(&[9001]).unwrap();
        let path = plan.prepare().unwrap();
        let unexpected = path
            .parent()
            .unwrap()
            .join("steamapps/appmanifest_9999.acf");
        fs::write(&unexpected, b"unplanned SDK record").unwrap();
        assert!(plan.revalidate().is_err());
        assert!(plan.prepare().is_err());
        assert_eq!(fs::read(unexpected).unwrap(), b"unplanned SDK record");
    }
    #[test]
    fn missing_incomplete_untyped_cyclic_and_oversized_software_closures_fail_closed() {
        let f = Fixture::new();
        assert!(f.plan_with_dependencies(&[9001]).is_err());
        let source = f.software(9001, "Runtime", None);
        fs::remove_file(f._dir.path().join("library/appcache/appinfo.vdf")).unwrap();
        assert!(f.plan_with_dependencies(&[9001]).is_err());
        f.tool_cache(&f._dir.path().join("library"));
        std::os::unix::fs::symlink("missing-manifest", source.join("toolmanifest.vdf")).unwrap();
        assert!(f.plan_with_dependencies(&[9001]).is_err());
        fs::remove_file(source.join("toolmanifest.vdf")).unwrap();
        let acf = source
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("appmanifest_9001.acf");
        let before = fs::read_to_string(&acf).unwrap();
        fs::write(&acf, before.replace("\"4\"", "\"1026\"")).unwrap();
        assert!(f.plan_with_dependencies(&[9001]).is_err());
        fs::write(&acf, before).unwrap();
        fs::write(
            source.join("toolmanifest.vdf"),
            vdf_string(&json!({"manifest":{"require_tool_appid":"9002"}})),
        )
        .unwrap();
        f.software(9002, "Other runtime", Some(9001));
        assert!(f.plan_with_dependencies(&[9001]).is_err());
        assert!(f.plan_with_dependencies(&[9001; 33]).is_err());
        assert!(f.plan_with_dependencies(&[620]).is_err());
    }
    #[test]
    fn a_mygs_shared_copy_in_another_library_does_not_make_a_dependency_ambiguous() {
        let f = Fixture::new();
        f.software(9101, "Steamworks Shared", None);
        let other = f._dir.path().join("mygs-library");
        let shared = other.join("steamapps/common/Steamworks Shared");
        fs::create_dir_all(&shared).unwrap();
        fs::write(other.join("steamapps/appmanifest_9101.acf"), vdf_string(&json!({"AppState":{"appid":"9101","Universe":"1","name":"Steamworks Shared","StateFlags":"4","MyGSSharedApp":"1","installdir":"Steamworks Shared","buildid":"21","InstalledDepots":{"9102":{"manifest":"654321"}}}}))).unwrap();
        fs::write(
            f.source.join("storage.json"),
            json!({"libraries":[f._dir.path().join("library"), &other]}).to_string(),
        )
        .unwrap();
        let key = format!("shared-9101-{}", hash(other.as_os_str().as_encoded_bytes()));
        fs::write(
            f.source.join("installs.json"),
            json!({key: {"appId":"9101","installDir":shared,"shared":true,"version":"21",
                "depots":[{"depotId":"9102","manifestId":"654321"}]}})
            .to_string(),
        )
        .unwrap();
        let plan = f.plan_with_dependencies(&[9101]).unwrap();
        assert_eq!(plan.dependencies(), [9101]);
    }
    #[test]
    fn software_manifest_directory_or_declared_requirement_changes_invalidate_the_plan() {
        let f = Fixture::new();
        let source = f.software(9001, "Runtime", None);
        let plan = f.plan_with_dependencies(&[9001]).unwrap();
        let acf = source
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("appmanifest_9001.acf");
        let before = fs::read(&acf).unwrap();
        fs::write(&acf, [before.as_slice(), b"\n"].concat()).unwrap();
        assert!(plan.revalidate().is_err());
        fs::write(acf, before).unwrap();
        plan.revalidate().unwrap();
        fs::write(
            source.join("toolmanifest.vdf"),
            vdf_string(&json!({"manifest":{"require_tool_appid":"9002"}})),
        )
        .unwrap();
        assert!(plan.revalidate().is_err());
        fs::remove_file(source.join("toolmanifest.vdf")).unwrap();
        fs::rename(&source, source.with_extension("retained")).unwrap();
        fs::create_dir(&source).unwrap();
        assert!(plan.revalidate().is_err());
    }
    #[test]
    fn unplanned_software_directories_are_preserved_and_refused() {
        let f = Fixture::new();
        f.software(9001, "Runtime", None);
        let plan = f.plan_with_dependencies(&[9001]).unwrap();
        let path = plan.prepare().unwrap();
        let unexpected = path.parent().unwrap().join("steamapps/common/Unplanned");
        fs::create_dir(&unexpected).unwrap();
        fs::write(unexpected.join("asset.bin"), b"retain").unwrap();
        assert!(plan.prepare().is_err());
        assert!(plan.revalidate().is_err());
        assert_eq!(fs::read(unexpected.join("asset.bin")).unwrap(), b"retain");
    }
    #[test]
    fn writable_save_descendants_cannot_puncture_software_read_only_mounts() {
        let mut f = Fixture::new();
        let prefix = f.proton();
        let software = f.software(9001, "Runtime", None);
        let moved = software.join("nested-prefix");
        fs::rename(prefix, &moved).unwrap();
        f.mapping.compat_data_path = Some(moved.clone());
        let record = f.source.parent().unwrap().join("environments/fixture.json");
        let mut value = json_read(&record).unwrap();
        value["profile"]["prefix"] = json!(moved);
        fs::write(record, serde_json::to_vec(&value).unwrap()).unwrap();
        fs::remove_file(f.source.join("environment-accounts/fixture.json")).unwrap();
        crate::environment_account::bind_environment(&f.source, "fixture", ACCOUNT, "620", &moved)
            .unwrap();
        let error = f
            .plan_with_dependencies(&[9001])
            .err()
            .expect("writable software child was accepted");
        assert!(
            error
                .to_string()
                .contains("cloud_mount_topology_unverified"),
            "{error}"
        );
    }
}
