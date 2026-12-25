//! Installed Steam games and owner launch recipes. Never `steam -applaunch`.
use crate::vdf;
use anyhow::Context;
use mss_session::ProcessVisibility;
use mygs_extension::protocol::Identity;
use mygs_library::{LibraryGame, read_limited, sha256_hex};
use mygs_runners::{STEAM_COMPAT_LIBRARY_PATHS, proton_steam_library_paths};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone)]
pub struct SteamLaunch {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub stream_env: BTreeMap<String, String>,
    pub visibility: ProcessVisibility,
    /// The game's install scripts, applied in its prefix before the launch.
    pub setup: Option<crate::install_script::Setup>,
    /// All shared apps the game lists (app ids).
    pub shared_apps: Vec<String>,
    /// Shared apps whose managed copy is missing or out of date.
    pub missing_shared: Vec<String>,
}

#[derive(serde::Deserialize)]
pub(crate) struct SharedStatus {
    installed: bool,
    current: bool,
    install_dir: Option<PathBuf>,
    #[serde(default)]
    install_scripts: Vec<String>,
    #[serde(default)]
    depot_manifests: BTreeMap<String, String>,
}

pub(crate) async fn resolve_shared_scripts<F>(
    install: &Path,
    apps: &[String],
    mut status: impl FnMut(String) -> F,
) -> (Vec<crate::install_script::SharedScripts>, Vec<String>)
where
    F: std::future::Future<Output = anyhow::Result<SharedStatus>>,
{
    let mut scripts = Vec::new();
    let mut missing = Vec::new();
    let common = install.parent();
    for app in apps {
        let current = match status(app.clone()).await {
            Ok(status) if status.installed && status.current => status
                .install_dir
                .and_then(|path| path.canonicalize().ok())
                .filter(|path| path.is_dir() && path.parent() == common && path != install)
                .map(|install| crate::install_script::SharedScripts {
                    app: app.clone(),
                    depot_manifests: status.depot_manifests,
                    scripts: status
                        .install_scripts
                        .iter()
                        .filter_map(|script| relative_launch_path(&install, script).ok())
                        .collect(),
                    install,
                }),
            Ok(_) => None,
            Err(error) => {
                mygs_library::log::line(
                    "steam",
                    &format!(
                        "shared app status unavailable for {app}: {}",
                        mygs_library::log::redact(&format!("{error:#}"))
                    ),
                );
                None
            }
        };
        if let Some(group) = current {
            scripts.push(group);
        } else {
            missing.push(app.clone());
        }
    }
    (scripts, missing)
}
#[derive(Debug, Clone)]
pub struct SteamGame {
    pub id: String,
    pub app_id: String,
    pub name: String,
    pub directory: PathBuf,
    pub installed: bool,
    pub reason: String,
    pub launch: Option<SteamLaunch>,
}

impl SteamGame {
    pub fn library_game(&self) -> LibraryGame {
        let identity = Identity {
            scheme: "steam-app".into(),
            value: self.app_id.clone(),
        };
        LibraryGame {
            id: self.id.clone(),
            source: "steam".into(),
            source_id: self.app_id.clone(),
            name: self.name.clone(),
            ids: vec![identity.clone()],
            identity: Some(identity),
            installed: self.installed,
            controllers: None,
            // A game that can only play through the missing Steam app is not ready.
            launch_ready: self.launch.is_some()
                && self.reason != mygs_store_contract::codes::CLIENT_REQUIRED,
            readiness_reason: self.reason.clone(),
        }
    }
}

/// Official client locations, independent of the selected execution backend.
pub fn official_roots_for_home(home: &Path) -> Vec<PathBuf> {
    if !home.is_absolute() {
        return Vec::new();
    }
    vec![
        home.join(".local/share/Steam"),
        home.join(".steam/steam"),
        home.join(".steam/root"),
        home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
    ]
}

pub fn default_client_roots() -> Vec<PathBuf> {
    // Unit tests never see the owner's Steam folders; they pass their own roots.
    if cfg!(test) {
        return Vec::new();
    }
    let home = mygs_library::home::get().home.clone().unwrap_or_default();
    official_roots_for_home(&home)
}

/// The installed compatibility tools a game can use.
pub(crate) fn runtime_catalogue(
    config: &mygs_runners::CompatibilityConfig,
) -> anyhow::Result<Vec<mygs_runners::Runner>> {
    // Unit tests never see the owner's installed tools; only their own custom paths count.
    if cfg!(test) {
        return config.catalogue_at(
            Path::new("/nonexistent/mygs-test"),
            &mygs_runners::RuntimeManager::new("/nonexistent/mygs-test/runtimes".into()),
            std::ffi::OsStr::new(""),
        );
    }
    config.catalogue()
}

/// MyGS content is separate from both Steam's content and MyGS account state.
pub fn managed_library(data_home: &Path) -> PathBuf {
    mygs_library::layout::data(data_home).join("sources/steam/library")
}

pub fn default_managed_library() -> anyhow::Result<PathBuf> {
    if cfg!(test) {
        return Ok(PathBuf::from(
            "/nonexistent/mygs-test/sources/steam/library",
        ));
    }
    Ok(managed_library(mygs_library::home::get().data()?))
}

/// Pure location construction for discovery and isolated fixtures.
pub fn roots_for_home(home: &Path, data_home: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if data_home.is_absolute() {
        // Prefer the independent managed copy when an AppID exists in both.
        roots.push(managed_library(data_home));
    }
    roots.extend(official_roots_for_home(home));
    roots
}

/// Additional content libraries never authorize MyGS to mutate their contents.
pub fn configured_library_roots(path: &Path) -> Vec<PathBuf> {
    let Some(config) =
        read_limited(path).and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    config
        .get("libraries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(PathBuf::from)
        .filter(|path| {
            path.is_absolute()
                && path.parent().is_some()
                && !path.as_os_str().as_encoded_bytes().contains(&0)
                && !path
                    .components()
                    .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
                && seen.insert(path.clone())
        })
        .take(256)
        .collect()
}

pub fn default_roots() -> Vec<PathBuf> {
    // Unit tests never see the owner's Steam folders; they pass their own roots.
    if cfg!(test) {
        return Vec::new();
    }
    roots_with_state(crate::default_root().ok().as_deref())
}

/// [`default_roots`] with the MyGS Steam state at `state` (a host's own source root).
pub fn roots_with_state(state: Option<&Path>) -> Vec<PathBuf> {
    let dirs = mygs_library::home::get();
    let home = dirs.home.clone().unwrap_or_default();
    let data = dirs.data.clone().unwrap_or_default();
    // Unit tests never see the owner's Steam folders; only the state they pass counts.
    let mut roots = if cfg!(test) {
        Vec::new()
    } else {
        roots_for_home(&home, &data)
    };
    if let Some(state) = state {
        roots.extend(configured_library_roots(&state.join("storage.json")));
        if let Ok(settings) = crate::content::load(state) {
            roots.extend(settings.library_directories);
        }
        // Removing a future-download location never hides an existing managed copy.
        if let Ok(library) = crate::discover_cached_library(state) {
            roots.extend(
                library
                    .games
                    .into_iter()
                    .filter(|game| game.managed && game.installed)
                    .filter_map(|game| {
                        game.install_path?
                            .parent()?
                            .parent()?
                            .parent()
                            .map(Path::to_path_buf)
                    }),
            );
        }
    }
    // A core may also contain runtime depots. It augments content discovery;
    // switching the execution backend never hides official installations.
    if let Ok(runtime) = crate::standalone::RuntimeConfig::from_env() {
        roots.push(runtime.root);
    }
    let mut seen = BTreeSet::new();
    roots.retain(|path| seen.insert(path.clone()));
    roots
}

/// Content libraries alone are not Steam client installations.
pub fn client_root(roots: &[PathBuf]) -> Option<PathBuf> {
    roots
        .iter()
        .find(|root| {
            root.is_absolute()
                && (root.join("linux64/steamclient.so").is_file()
                    || root.join("ubuntu12_32/steamclient.so").is_file())
        })
        .cloned()
}

pub fn read_recipes(path: &Path) -> Map<String, Value> {
    if !path.is_absolute() {
        return Map::new();
    }
    read_limited(path)
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn is_tool(name: &str) -> bool {
    let lower = name.to_lowercase();
    [
        "steamworks",
        "steam linux runtime",
        "proton",
        "steam controller",
        "steamvr",
    ]
    .iter()
    .any(|p| {
        lower.starts_with(p)
            && lower[p.len()..]
                .chars()
                .next()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
    })
}

/// Steam app types that are games. Any other recorded type (Application, Tool,
/// DLC, Music, Video, Config, ...) is left out of the library.
fn is_game_type(kind: &str) -> bool {
    ["game", "demo", "mod", "beta"]
        .iter()
        .any(|game| kind.eq_ignore_ascii_case(game))
}

/// Whether a Steam title stays out of the library. Steam's own app type decides
/// when the local appinfo records one (a game type in any root keeps it); the
/// name list only covers apps without a recorded type.
fn is_non_game(kinds: &[&str], name: &str) -> bool {
    if kinds.is_empty() {
        is_tool(name)
    } else {
        !kinds.iter().any(|kind| is_game_type(kind))
    }
}

/// The local appinfo of every Steam root, read once per root for one scan: full
/// records for launch metadata and the app type of every requested app.
#[derive(Default)]
struct LocalAppinfo {
    roots: Vec<(PathBuf, BTreeMap<u32, Value>)>,
    types: BTreeMap<u32, Vec<String>>,
}

impl LocalAppinfo {
    fn read(roots: &[PathBuf], records: &BTreeSet<u32>, types: &BTreeSet<u32>) -> Self {
        let mut out = Self::default();
        if records.is_empty() && types.is_empty() {
            return out;
        }
        let mut seen = BTreeSet::new();
        for root in roots
            .iter()
            .filter(|root| root.join("appcache/appinfo.vdf").is_file())
        {
            if !root.canonicalize().is_ok_and(|path| seen.insert(path)) {
                continue;
            }
            let Ok(selected) = crate::appinfo::read_selected(root, records, types) else {
                continue;
            };
            for (app, kind) in selected.types {
                out.types.entry(app).or_default().push(kind);
            }
            out.roots.push((root.clone(), selected.apps));
        }
        out
    }

    fn excluded(&self, app: &str, name: &str) -> bool {
        let kinds: Vec<&str> = app
            .parse::<u32>()
            .ok()
            .and_then(|app| self.types.get(&app))
            .map(|kinds| kinds.iter().map(String::as_str).collect())
            .unwrap_or_default();
        is_non_game(&kinds, name)
    }
}

fn app_ids<'a>(apps: impl IntoIterator<Item = &'a str>) -> BTreeSet<u32> {
    apps.into_iter()
        .filter_map(|app| app.parse::<u32>().ok())
        .filter(|app| *app != 0)
        .collect()
}

fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

fn sdl_devices(v: &str) -> bool {
    let pair = |p: &str| {
        let Some((a, b)) = p.split_once('/') else {
            return false;
        };
        [a, b].iter().all(|h| {
            h.strip_prefix("0x").is_some_and(|d| {
                (1..=4).contains(&d.len()) && d.bytes().all(|c| c.is_ascii_hexdigit())
            })
        })
    };
    let parts: Vec<&str> = v.split(',').collect();
    (1..=16).contains(&parts.len()) && parts.iter().all(|p| pair(p))
}

const ENV_KEYS: [&str; 6] = [
    "SteamAppId",
    "SteamGameId",
    "STEAM_COMPAT_DATA_PATH",
    "STEAM_COMPAT_CLIENT_INSTALL_PATH",
    "STEAM_COMPAT_INSTALL_PATH",
    "SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT",
];

fn env_map(recipe: &Map<String, Value>, key: &str, app: &str) -> Option<BTreeMap<String, String>> {
    let Some(v) = recipe.get(key) else {
        return Some(BTreeMap::new());
    };
    let mut out = BTreeMap::new();
    for (k, v) in v.as_object()? {
        let v = v.as_str()?;
        let ok = ENV_KEYS.contains(&k.as_str())
            && !v.contains('\0')
            && (!(k == "SteamAppId" || k == "SteamGameId") || v == app)
            && (!k.starts_with("STEAM_COMPAT_") || Path::new(v).is_absolute())
            && (k != "SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT" || sdl_devices(v));
        if !ok {
            return None;
        }
        out.insert(k.clone(), v.to_string());
    }
    Some(out)
}

fn recipe_launch(recipe: &Map<String, Value>, app: &str) -> Option<SteamLaunch> {
    let mut args = Vec::new();
    for a in recipe.get("args")?.as_array()? {
        let a = a.as_str()?;
        let banned = a.contains('\0')
            || a == "-applaunch"
            || a.starts_with("steam://")
            || a == "--streaming-only"
            || a.starts_with("--streaming-only=")
            || a == "--streaming-socket"
            || a.starts_with("--streaming-socket=");
        if banned {
            return None;
        }
        args.push(a.to_string());
    }
    let visibility = match recipe.get("process_visibility") {
        None => ProcessVisibility::Private,
        Some(Value::String(s)) if s == "private" => ProcessVisibility::Private,
        Some(Value::String(s)) if s == "host_steam" => ProcessVisibility::HostSteam,
        _ => return None,
    };
    let program = recipe.get("executable")?.as_str()?;
    let exe = Path::new(program);
    let base = exe.file_name()?.to_string_lossy().to_lowercase();
    let meta = std::fs::metadata(exe).ok()?;
    if !exe.is_absolute()
        || program.contains('\0')
        || !meta.is_file()
        || meta.permissions().mode() & 0o111 == 0
        || base == "steam"
        || base == "steam.sh"
    {
        return None;
    }
    let cwd = Path::new(recipe.get("cwd")?.as_str()?);
    if !cwd.is_absolute() || !cwd.is_dir() || cwd.canonicalize().ok()? != clean(cwd) {
        return None;
    }
    Some(SteamLaunch {
        executable: exe.to_path_buf(),
        args,
        cwd: cwd.to_path_buf(),
        env: env_map(recipe, "env", app)?,
        stream_env: env_map(recipe, "stream_env", app)?,
        visibility,
        setup: None,
        shared_apps: vec![],
        missing_shared: vec![],
    })
}

/// Include secondary libraries declared by configured Steam installations.
pub fn library_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut libraries = roots.to_vec();
    let mut seen = BTreeSet::new();
    let mut index = 0;
    while index < libraries.len() && index < 256 {
        let root = libraries[index].clone();
        index += 1;
        if !root.is_absolute() || !seen.insert(root.clone()) {
            continue;
        }
        let folders = read_limited(&root.join("steamapps/libraryfolders.vdf"))
            .and_then(|b| vdf::parse(&b))
            .and_then(|v| v.get("libraryfolders").and_then(Value::as_object).cloned())
            .unwrap_or_default();
        for value in folders.values() {
            let path = value
                .as_str()
                .or_else(|| value.get("path").and_then(Value::as_str));
            if let Some(path) = path.filter(|p| Path::new(p).is_absolute())
                && !seen.contains(Path::new(path))
                && libraries.len() < 256
            {
                libraries.push(path.into());
            }
        }
    }
    libraries.retain(|p| p.is_absolute());
    libraries
}

pub(crate) fn game_library(install: &Path) -> Option<PathBuf> {
    install
        .ancestors()
        .find(|root| {
            install.starts_with(root.join("steamapps/common")) && root.join("steamapps").is_dir()
        })
        .map(Path::to_path_buf)
}

fn manifest_user_config(install: &Path, app: &str) -> Map<String, Value> {
    game_library(install)
        .and_then(|root| read_limited(&root.join(format!("steamapps/appmanifest_{app}.acf"))))
        .and_then(|bytes| vdf::parse(&bytes))
        .and_then(|v| {
            v.get("AppState")
                .and_then(|s| s.get("UserConfig"))
                .and_then(Value::as_object)
                .cloned()
        })
        .unwrap_or_default()
}

fn relative_launch_path(install: &Path, value: &str) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(!value.contains('\0'), "Invalid Steam launch path");
    let value = value.replace('\\', "/");
    let path = Path::new(&value);
    anyhow::ensure!(
        !path.is_absolute()
            && !value.contains(':')
            && !path.components().any(|c| c == Component::ParentDir),
        "Steam launch path must stay inside its installation"
    );
    let resolved = install.join(path).canonicalize()?;
    anyhow::ensure!(
        resolved.starts_with(install),
        "Steam launch path is outside its installation"
    );
    Ok(resolved)
}

fn handoff_executable(exe: &Path) -> bool {
    exe.file_name().is_some_and(|name| {
        matches!(
            name.to_string_lossy().to_ascii_lowercase().as_str(),
            "steam"
                | "steam.sh"
                | "steam.exe"
                | "sh"
                | "bash"
                | "dash"
                | "zsh"
                | "fish"
                | "env"
                | "cmd"
                | "cmd.exe"
                | "powershell"
                | "powershell.exe"
                | "pwsh"
                | "xdg-open"
        )
    })
}

/// A launch target that is a store link, not a program.
pub(crate) fn launch_link(target: &Path) -> bool {
    target.to_str().is_some_and(mygs_runners::is_launch_link)
}

fn validate_game_launch(
    launch: &crate::Launch,
    install: &Path,
    platform: &str,
) -> anyhow::Result<crate::Launch> {
    // A store link (`steam2ea://`) has no file to check: it runs in the installation.
    if platform == "windows" && launch_link(&launch.executable) {
        let cwd = launch.cwd.canonicalize()?;
        anyhow::ensure!(
            launch.cwd.is_absolute() && cwd.starts_with(install) && cwd.is_dir(),
            "Steam working directory is outside its installation or missing"
        );
        return Ok(crate::Launch {
            cwd,
            ..launch.clone()
        });
    }
    anyhow::ensure!(
        launch.executable.is_absolute()
            && launch.cwd.is_absolute()
            && !launch
                .executable
                .components()
                .chain(launch.cwd.components())
                .any(|c| c == Component::ParentDir),
        "Steam launch paths must be absolute and contain no traversal"
    );
    let executable = launch.executable.canonicalize()?;
    let cwd = launch.cwd.canonicalize()?;
    anyhow::ensure!(
        executable.starts_with(install) && executable.is_file(),
        "Steam executable is outside its installation or missing"
    );
    anyhow::ensure!(
        cwd.starts_with(install) && cwd.is_dir(),
        "Steam working directory is outside its installation or missing"
    );
    anyhow::ensure!(
        !handoff_executable(&executable),
        "Steam launch configuration requires an unsupported shell or client handoff"
    );
    anyhow::ensure!(
        platform == "windows" || std::fs::metadata(&executable)?.permissions().mode() & 0o111 != 0,
        "Steam executable is not executable"
    );
    Ok(crate::Launch {
        executable,
        cwd,
        ..launch.clone()
    })
}

fn metadata_launch(
    game: &crate::OwnedGame,
    install: &Path,
) -> anyhow::Result<(crate::Launch, String)> {
    let user_config = manifest_user_config(install, &game.app_id);
    // Source identifies the installed content; destination identifies its host.
    // Steam's Windows-on-Linux override is source=windows, destination=linux.
    let override_platform = user_config
        .get("platform_override_source")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty());
    if let Some(launch) = &game.launch {
        let platform = override_platform.unwrap_or(&game.platform);
        anyhow::ensure!(
            matches!(platform, "linux" | "windows"),
            "Unsupported installed Steam platform"
        );
        return Ok((
            validate_game_launch(launch, install, platform)?,
            platform.into(),
        ));
    }
    let platforms = match override_platform {
        Some("linux") => vec!["linux"],
        Some("windows") => vec!["windows"],
        Some(_) => anyhow::bail!("Unsupported installed Steam platform"),
        None => vec!["linux", "windows"],
    };
    let language = user_config
        .get("language")
        .and_then(Value::as_str)
        .unwrap_or("english");
    let in_list = |value: Option<&str>, wanted: &str| {
        value.is_none_or(|value| value.is_empty() || value.split(',').any(|p| p.trim() == wanted))
    };
    let mut candidates: Vec<_> = game.launch_configs.iter().collect();
    candidates.sort_by_key(|c| {
        (
            c.get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| !t.is_empty() && t != "default"),
            c.pointer("/config/osarch").and_then(Value::as_str) == Some("32"),
        )
    });
    for platform in platforms {
        for config in &candidates {
            let Some(executable) = config
                .get("executable")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let options = config.get("config");
            let oslist = options
                .and_then(|c| c.get("oslist"))
                .and_then(Value::as_str);
            let link = mygs_runners::is_launch_link(executable);
            let implicit_platform = if link || executable.to_ascii_lowercase().ends_with(".exe") {
                "windows"
            } else {
                "linux"
            };
            if !in_list(oslist.or(Some(implicit_platform)), platform)
                || !in_list(
                    options
                        .and_then(|c| c.get("language"))
                        .and_then(Value::as_str),
                    language,
                )
                || !options
                    .and_then(|c| c.get("osarch"))
                    .and_then(Value::as_str)
                    .is_none_or(|a| {
                        a.is_empty() || a.split(',').any(|p| p.trim() == "64" || p.trim() == "32")
                    })
                || options
                    .and_then(|c| c.get("lowviolence"))
                    .is_some_and(|v| v.as_str().is_none_or(|s| s != "0"))
            {
                continue;
            }
            let resolved = (|| -> anyhow::Result<crate::Launch> {
                let executable = if link {
                    PathBuf::from(executable)
                } else {
                    relative_launch_path(install, executable)?
                };
                let cwd = relative_launch_path(
                    install,
                    config
                        .get("workingdir")
                        .map(|v| v.as_str().context("Invalid Steam working directory"))
                        .transpose()?
                        .unwrap_or(""),
                )?;
                let arguments = config
                    .get("arguments")
                    .map(|v| v.as_str().context("Invalid Steam launch arguments"))
                    .transpose()?
                    .unwrap_or("");
                let launch = crate::Launch {
                    executable,
                    cwd,
                    args: shell_words::split(arguments)
                        .context("Steam launch arguments contain unmatched quotes")?,
                    env: BTreeMap::new(),
                };
                validate_game_launch(&launch, install, platform)
            })();
            if let Ok(launch) = resolved {
                return Ok((launch, platform.into()));
            }
        }
    }
    anyhow::bail!("This Steam game needs a supported launch configuration with installed files")
}

/// The app id of a shared-app prerequisite (`steam_shared_app:<id>`).
fn shared_app(prerequisite: &str) -> Option<&str> {
    prerequisite
        .strip_prefix("steam_shared_app:")
        .filter(|app| crate::valid_app(app).is_ok())
}

pub(crate) fn required_shared_apps(game: &crate::OwnedGame) -> Vec<String> {
    if game.platform != "windows" {
        return Vec::new();
    }
    game.required_prerequisites
        .iter()
        .filter_map(|p| shared_app(p).map(str::to_owned))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Re-evaluate only the synthetic missing-launch prerequisite from local files.
/// Permission repair must not leave native content permanently hidden by a cache.
pub(crate) fn refresh_native_launch_readiness(game: &mut crate::OwnedGame) {
    if !game.installed
        || !game.managed
        || game.platform != "linux"
        || !game
            .required_prerequisites
            .iter()
            .any(|p| p == "launch_configuration")
    {
        return;
    }
    let Some(install) = game
        .install_path
        .as_ref()
        .and_then(|path| path.canonicalize().ok())
    else {
        return;
    };
    let Ok((launch, platform)) = metadata_launch(game, &install) else {
        return;
    };
    if platform != "linux" {
        return;
    }
    game.executable = Some(launch.executable.to_string_lossy().into_owned());
    game.launch = Some(launch);
    game.required_prerequisites
        .retain(|p| p != "launch_configuration");
    game.launch_readiness = if game
        .required_prerequisites
        .iter()
        .all(|p| shared_app(p).is_some())
    {
        "ready"
    } else {
        "requires_prerequisites"
    }
    .into();
}

/// Resolve helper metadata into the same validated, owned Steam launch contract.
pub fn owned_launch(
    game: &crate::OwnedGame,
    compatibility_root: &Path,
) -> anyhow::Result<SteamLaunch> {
    owned_launch_with_roots(game, compatibility_root, &default_roots())
}

/// Resolve runtimes from configured Steam roots, their libraries and this game's library.
pub fn owned_launch_with_roots(
    game: &crate::OwnedGame,
    compatibility_root: &Path,
    roots: &[PathBuf],
) -> anyhow::Result<SteamLaunch> {
    use anyhow::{Context, ensure};
    crate::valid_app(&game.app_id)?;
    ensure!(game.installed, "Install this Steam game before playing");
    ensure!(
        game.required_prerequisites
            .iter()
            .all(|p| shared_app(p).is_some())
            && (game.launch_readiness != "requires_prerequisites"
                || !game.required_prerequisites.is_empty()),
        "This game requires additional Steam prerequisites"
    );
    let install_path = game
        .install_path
        .as_ref()
        .context("Steam installation path unavailable")?;
    ensure!(
        install_path.is_absolute(),
        "Steam installation path must be absolute"
    );
    let install = install_path.canonicalize()?;
    ensure!(install.is_dir(), "Steam installation directory unavailable");
    let (launch, platform) = metadata_launch(game, &install)?;
    let game_exe = launch.executable;
    let cwd = launch.cwd;
    // Provider metadata cannot claim a MyGS environment or inject runner settings.
    let environment = serde_json::json!({"env": launch.env});
    let mut env = env_map(environment.as_object().unwrap(), "env", &game.app_id)
        .context("Steam launch environment is unsupported or unsafe")?;
    env.insert("SteamAppId".into(), game.app_id.clone());
    env.insert("SteamGameId".into(), game.app_id.clone());
    let mut executable = game_exe.clone();
    let mut args = launch.args;
    let mut search_roots = roots.to_vec();
    if let Some(library) = game_library(&install) {
        search_roots.push(library);
    }
    let libraries = library_roots(&search_roots);
    if platform == "windows" {
        let per_game = mygs_runners::game_settings(
            compatibility_root,
            &sha256_hex(&format!("steam:{}", game.app_id)),
        )?;
        let config = per_game.effective_runtime(compatibility_root)?;
        ensure!(
            config.default_runner == mygs_runners::RunnerKind::Proton,
            "This Windows Steam game requires Proton; select it in Game options"
        );
        let runner = config
            .resolve(&runtime_catalogue(&config)?)?
            .context("Choose an installed Windows compatibility tool in Settings")?;
        let library = game_library(&install).context("Steam library unavailable")?;
        let client = client_root(roots).context("The selected Steam runtime is unavailable")?;
        let store = mygs_runners::EnvironmentStore::with_config_root(compatibility_root.into())?;
        let environment = if let Some(id) = per_game.environment_id.as_deref() {
            // Launch prepares an environment for a changed tool (`prepare_for_launch`).
            store.launchable(id, &runner)?;
            let profile = store.load(id)?;
            env.insert("MYGS_ENVIRONMENT_ID".into(), id.into());
            profile
        } else {
            // Existing Steam prefixes remain external until explicit adoption.
            // Library discovery must not initialize or register a prefix.
            let prefix = env
                .get("STEAM_COMPAT_DATA_PATH")
                .map(PathBuf::from)
                .unwrap_or_else(|| library.join("steamapps/compatdata").join(&game.app_id));
            mygs_runners::EnvironmentProfile {
                id: format!("steam-{}", game.app_id),
                name: None,
                prefix,
                architecture: mygs_runners::WindowsArch::Win64,
                components: per_game
                    .components
                    .unwrap_or_else(|| config.components.clone()),
                state: mygs_runners::EnvironmentState::Ready,
            }
        };
        env.insert(
            "STEAM_COMPAT_INSTALL_PATH".into(),
            install.to_string_lossy().into_owned(),
        );
        let recipe = mygs_runners::resolve_windows_launch(mygs_runners::WindowsLaunchRequest {
            libexec: mygs_library::programs::libexec(),
            overlays_root: store.runtime_overlays(),
            executable: &game_exe,
            args: &args,
            cwd: &cwd,
            runner: &runner,
            environment: &environment,
            proton: Some(mygs_runners::ProtonContext::Steam {
                client_root: &client,
                library_roots: std::slice::from_ref(&library),
                app_id: &game.app_id,
            }),
            env,
            esync: config.esync,
            fsync: config.fsync,
        })?;
        executable = recipe.executable;
        args = recipe.args;
        env = recipe.env;
    }
    if let Some(required) = game
        .required_runtime
        .as_deref()
        .filter(|s| !s.is_empty() && *s != "0")
    {
        let tool = match required {
            "1628350" | "sniper" | "SteamLinuxRuntime_sniper" => "SteamLinuxRuntime_sniper",
            "1391110" | "soldier" | "SteamLinuxRuntime_soldier" => "SteamLinuxRuntime_soldier",
            "1070560" | "scout" | "SteamLinuxRuntime" => "SteamLinuxRuntime",
            _ => anyhow::bail!("This Steam game requires an unsupported Steam runtime"),
        };
        let runtime = libraries
            .iter()
            .map(|p| {
                p.join("steamapps/common")
                    .join(tool)
                    .join("_v2-entry-point")
            })
            .find(|p| p.is_file())
            .context("Install this game's required Steam Linux Runtime before playing")?;
        if platform != "windows" {
            args.splice(
                0..0,
                [
                    "--verb=waitforexitandrun".into(),
                    "--".into(),
                    executable.to_string_lossy().into_owned(),
                ],
            );
            executable = runtime;
        }
    }
    // Validate command paths/arguments with the existing Steam boundary. Additional
    // runtime values above came only from the shared resolver and trusted settings.
    let validation_env: BTreeMap<_, _> = env
        .iter()
        .filter(|(key, _)| ENV_KEYS.contains(&key.as_str()))
        .collect();
    let recipe = serde_json::json!({"executable":executable,"args":args,"cwd":cwd,"env":validation_env,"stream_env":{},"process_visibility":"host_steam"});
    let mut validated = recipe_launch(recipe.as_object().unwrap(), &game.app_id)
        .context("Steam launch configuration is unsupported or unsafe")?;
    validated.env = env;
    if platform == "windows" {
        validated.shared_apps = required_shared_apps(game);
        validated.missing_shared = validated.shared_apps.clone();
        // A missing or escaping script is skipped; Steam names only files of the game.
        let scripts: Vec<_> = game
            .install_scripts
            .iter()
            .filter_map(|script| relative_launch_path(&install, script).ok())
            .collect();
        validated.setup = (!scripts.is_empty() || !validated.shared_apps.is_empty()).then(|| {
            crate::install_script::Setup {
                scripts,
                shared: vec![],
                language: game.language.clone().unwrap_or_else(|| "english".into()),
                install: install.clone(),
                game: game_exe.clone(),
            }
        });
    }
    Ok(validated)
}

/// Merge authenticated owned entries without changing existing explicit recipes.
pub fn merge_owned(
    games: &mut Vec<SteamGame>,
    owned: &[crate::OwnedGame],
    compatibility_root: &Path,
) {
    merge_owned_with_roots(games, owned, compatibility_root, &default_roots());
}

pub fn merge_owned_with_roots(
    games: &mut Vec<SteamGame>,
    owned: &[crate::OwnedGame],
    compatibility_root: &Path,
    roots: &[PathBuf],
) {
    let info = LocalAppinfo::read(
        roots,
        &BTreeSet::new(),
        &app_ids(owned.iter().map(|game| game.app_id.as_str())),
    );
    merge_owned_from(games, owned, compatibility_root, roots, &info);
}

/// Why a scan found no way to start a game. A missing compatibility tool is the contract's
/// code: the host asks what to use when the game is pinned to it.
fn scan_reason(app: &str, error: &anyhow::Error) -> String {
    if error.is::<mygs_runners::ToolMissing>() {
        let cause = format!("no way to start {app}: {error:#}");
        mygs_library::log::line("steam", &mygs_library::log::redact(&cause));
        mygs_store_contract::codes::RUNTIME_REQUIRED.into()
    } else {
        error.to_string()
    }
}

fn merge_owned_from(
    games: &mut Vec<SteamGame>,
    owned: &[crate::OwnedGame],
    compatibility_root: &Path,
    roots: &[PathBuf],
    info: &LocalAppinfo,
) {
    for game in owned {
        if crate::valid_app(&game.app_id).is_err() || info.excluded(&game.app_id, &game.title) {
            continue;
        }
        if let Some(existing) = games.iter_mut().find(|g| g.app_id == game.app_id) {
            if existing.launch.is_none() && existing.installed {
                let mut reconciled = game.clone();
                reconciled.installed = true;
                reconciled.install_path = Some(existing.directory.clone());
                // Launch metadata describes the managed path, so resolve appinfo
                // against the discovered official installation when they differ.
                if game.install_path.as_ref() != Some(&existing.directory) {
                    reconciled.launch = None;
                }
                match owned_launch_with_roots(&reconciled, compatibility_root, roots) {
                    Ok(launch) => {
                        existing.launch = Some(launch);
                        existing.reason.clear();
                    }
                    Err(error) => existing.reason = scan_reason(&game.app_id, &error),
                }
            }
            continue;
        }
        let (launch, reason) = match owned_launch_with_roots(game, compatibility_root, roots) {
            Ok(launch) => (Some(launch), String::new()),
            Err(error) => (
                None,
                if game.installed {
                    scan_reason(&game.app_id, &error)
                } else {
                    "not-installed".into()
                },
            ),
        };
        games.push(SteamGame {
            id: sha256_hex(&format!("steam:{}", game.app_id)),
            app_id: game.app_id.clone(),
            name: game.title.clone(),
            directory: game.install_path.clone().unwrap_or_default(),
            installed: game.installed,
            reason,
            launch,
        });
    }
}

/// Steam's FullyInstalled bit (4) counts, also while an update is pending.
/// Uninstalled (1), FilesMissing (32), FilesCorrupt (128) and Uninstalling (2048) do not.
pub(crate) fn steam_installed(flags: u64) -> bool {
    flags & 4 != 0 && flags & (1 | 32 | 128 | 2048) == 0
}

fn discover_candidates(roots: &[PathBuf], recipes: &Map<String, Value>) -> Vec<SteamGame> {
    let libraries = library_roots(roots);
    let mut seen_libraries = BTreeSet::new();
    let mut out = Vec::new();
    for library in libraries {
        let Ok(canonical) = library.canonicalize() else {
            continue;
        };
        if !seen_libraries.insert(canonical) {
            continue;
        }
        let apps = library.join("steamapps");
        let Ok(dir) = std::fs::read_dir(&apps) else {
            continue;
        };
        let mut files: Vec<String> = dir
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with("appmanifest_") && n.ends_with(".acf"))
            .collect();
        files.sort();
        for file in files {
            let Some(state) = read_limited(&apps.join(&file))
                .and_then(|b| vdf::parse(&b))
                .and_then(|v| v.get("AppState").and_then(Value::as_object).cloned())
            else {
                continue;
            };
            let text = |k: &str| {
                state
                    .get(k)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            let (app, name, install) = (text("appid"), text("name"), text("installdir"));
            let valid_app =
                !app.is_empty() && !app.starts_with('0') && app.bytes().all(|c| c.is_ascii_digit());
            if !valid_app
                || text("MyGSSharedApp") == "1"
                || file != format!("appmanifest_{app}.acf")
                || name.is_empty()
                || install.is_empty()
                || install.contains('/')
                || install.contains('\\')
                || install == "."
                || install == ".."
            {
                continue;
            }
            let directory = apps.join("common").join(&install);
            let installed =
                text("StateFlags").parse::<u64>().is_ok_and(steam_installed) && directory.is_dir();
            let recipe = recipes
                .get(&app)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let launch = if installed {
                recipe_launch(&recipe, &app)
            } else {
                None
            };
            let reason = match (&launch, installed) {
                (Some(_), _) => String::new(),
                (None, true) if !recipe.is_empty() => "invalid-owned-launch-recipe".into(),
                (None, true) => "owned-launch-recipe-required".into(),
                (None, false) => "installation-incomplete".into(),
            };
            out.push(SteamGame {
                id: sha256_hex(&format!("steam:{app}")),
                app_id: app,
                name,
                directory,
                installed,
                reason,
                launch,
            });
        }
    }
    out
}

fn object_key<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value
        .as_object()?
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, value)| value)
}
fn value_path<'a>(mut value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    for key in path {
        value = object_key(value, key)?;
    }
    Some(value)
}
fn official_tool_name(root: &Path, app: &str, metadata: &BTreeMap<u32, Value>) -> Option<String> {
    let configuration = read_limited(&root.join("config/config.vdf"))
        .and_then(|bytes| vdf::parse(&bytes))
        .map(Value::Object);
    let mapping = configuration.as_ref().and_then(|value| {
        value_path(
            value,
            &[
                "InstallConfigStore",
                "Software",
                "Valve",
                "Steam",
                "CompatToolMapping",
            ],
        )
    });
    let configured = |app| {
        mapping
            .and_then(|value| object_key(value, app))
            .and_then(|value| object_key(value, "name"))
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    };
    configured(app)
        .or_else(|| {
            metadata
                .get(&891390)
                .and_then(|value| value_path(value, &["extended", "app_mappings", app, "tool"]))
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        })
        .or_else(|| configured("0"))
}
fn installed_tool(libraries: &[PathBuf], app: &str) -> Option<PathBuf> {
    crate::valid_app(app).ok()?;
    for library in libraries {
        let Some(bytes) = read_limited(
            &library
                .join("steamapps")
                .join(format!("appmanifest_{app}.acf")),
        ) else {
            continue;
        };
        let Some(parsed) = vdf::parse(&bytes) else {
            continue;
        };
        let Some(state) = parsed.get("AppState") else {
            continue;
        };
        if state.get("appid").and_then(Value::as_str) != Some(app)
            || state.get("StateFlags").and_then(Value::as_str) != Some("4")
        {
            continue;
        }
        let directory = state.get("installdir").and_then(Value::as_str)?;
        if directory.is_empty()
            || directory.contains(['/', '\\'])
            || matches!(directory, "." | "..")
        {
            continue;
        }
        let tool = library
            .join("steamapps/common")
            .join(directory)
            .join("proton");
        if tool.is_file()
            && tool
                .metadata()
                .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
        {
            return Some(tool);
        }
    }
    None
}
fn previous_prefix_tool(prefix: &Path, libraries: &[PathBuf]) -> Option<PathBuf> {
    // ValveSoftware/Proton's CompatData.setup_prefix records version, fonts,
    // libraries and default-prefix paths in config_info. Require agreeing paths
    // and an actually installed Steam tool; never infer a runner from version alone.
    let bytes = read_limited(&prefix.join("config_info"))?;
    let text = std::str::from_utf8(&bytes).ok()?;
    let lines: Vec<_> = text.lines().take(16).collect();
    let fonts = Path::new(*lines.get(1)?);
    let libs = Path::new(*lines.get(2)?);
    let base = fonts.ancestors().nth(3)?;
    if !fonts.is_absolute()
        || !(fonts.ends_with("files/share/fonts") || fonts.ends_with("dist/share/fonts"))
        || !(libs.ends_with("files/lib") || libs.ends_with("dist/lib"))
        || libs.ancestors().nth(2) != Some(base)
    {
        return None;
    }
    let candidate = base.join("proton").canonicalize().ok()?;
    for library in libraries {
        let Ok(entries) = std::fs::read_dir(library.join("steamapps")) else {
            continue;
        };
        for entry in entries.take(4096).flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(app) = name
                .strip_prefix("appmanifest_")
                .and_then(|name| name.strip_suffix(".acf"))
            else {
                continue;
            };
            if installed_tool(std::slice::from_ref(library), app)
                .and_then(|tool| tool.canonicalize().ok())
                .as_ref()
                == Some(&candidate)
            {
                return Some(candidate);
            }
        }
    }
    None
}
/// The Proton that last ran this Steam prefix (`<library>/steamapps/compatdata/<app>`), when
/// it is a Steam tool installed in the prefix's own library. A Cloud recovery has no launch
/// recipe, so it maps the same tool the saves were written with.
pub fn prefix_tool(prefix: &Path) -> Option<PathBuf> {
    let library = prefix.parent()?.parent()?.parent()?;
    previous_prefix_tool(prefix, &[library.to_path_buf()])
}
fn official_proton(
    root: &Path,
    app: &str,
    metadata: &BTreeMap<u32, Value>,
    libraries: &[PathBuf],
    prefix: &Path,
) -> anyhow::Result<PathBuf> {
    // Read Steam's selected tool and published tool-to-AppID metadata. The data
    // format was studied in Protontricks steam.py; no source code is copied.
    // Valve's custom tool layout: ValveSoftware/Proton compatibilitytool.vdf.template.
    let selected = official_tool_name(root, app, metadata);
    if selected.is_none()
        && let Some(tool) = previous_prefix_tool(prefix, libraries)
    {
        return Ok(tool);
    }
    let name = selected
        .or_else(|| {
            if !std::fs::symlink_metadata(prefix)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            {
                return None;
            }
            metadata
                .get(&891390)
                .and_then(|value| value_path(value, &["extended", "compat_tools", "proton-stable"]))
                .map(|_| "proton-stable".to_owned())
        })
        .context("Choose this game's compatibility tool in Steam, then refresh the MyGS library")?;
    anyhow::ensure!(
        !name.contains('\0') && name.len() <= 256,
        "Steam compatibility tool name is invalid"
    );
    for library in libraries {
        let directory = library.join("compatibilitytools.d");
        let Ok(entries) = std::fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.take(512).flatten() {
            let manifest = if entry.path().is_dir() {
                entry.path().join("compatibilitytool.vdf")
            } else {
                entry.path()
            };
            let Some(parsed) = read_limited(&manifest).and_then(|bytes| vdf::parse(&bytes)) else {
                continue;
            };
            let value = Value::Object(parsed);
            let Some(tool) = value_path(&value, &["compatibilitytools", "compat_tools", &name])
            else {
                continue;
            };
            let path = object_key(tool, "install_path")
                .and_then(Value::as_str)
                .unwrap_or(".");
            let base = manifest
                .parent()
                .context("Steam tool manifest path unavailable")?;
            let candidate = base.join(path).join("proton");
            if candidate.is_file()
                && candidate
                    .metadata()
                    .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
            {
                return Ok(candidate.canonicalize()?);
            }
        }
    }
    for info in metadata.values() {
        let Some(tool) = value_path(info, &["extended", "compat_tools", &name]) else {
            continue;
        };
        let app = object_key(tool, "appid")
            .and_then(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .or_else(|| v.as_u64().map(|v| v.to_string()))
            })
            .context("Steam compatibility tool app identity is invalid")?;
        return installed_tool(libraries, &app)
            .context("Install the selected compatibility tool in Steam, then refresh MyGS");
    }
    anyhow::bail!(
        "Steam's selected compatibility tool is unavailable. Open Steam to install it, then refresh MyGS"
    )
}
fn local_metadata_launch(
    game: &SteamGame,
    info: &Value,
    cache_root: &Path,
    metadata: &BTreeMap<u32, Value>,
    roots: &[PathBuf],
) -> anyhow::Result<SteamLaunch> {
    let install = game.directory.canonicalize()?;
    let owned = crate::OwnedGame {
        app_id: game.app_id.clone(),
        installed: true,
        install_path: Some(install.clone()),
        launch_configs: value_path(info, &["config", "launch"])
            .and_then(Value::as_object)
            .map(|launch| launch.values().cloned().collect())
            .unwrap_or_default(),
        ..Default::default()
    };
    let (launch, platform) = metadata_launch(&owned, &install)?;
    let libraries = library_roots(roots);
    let mut executable = launch.executable;
    let mut args = launch.args;
    let mut env: BTreeMap<String, String> = BTreeMap::from([
        ("SteamAppId".into(), game.app_id.clone()),
        ("SteamGameId".into(), game.app_id.clone()),
    ]);
    let mut progress_review = false;
    let mut proton_library_paths = None;
    if platform == "windows" {
        let client = client_root(roots).context("Steam client installation is unavailable")?;
        let library = game_library(&install).context("Steam game library is unavailable")?;
        proton_library_paths = Some(proton_steam_library_paths(std::slice::from_ref(&library))?);
        let prefix = library.join("steamapps/compatdata").join(&game.app_id);
        progress_review = !prefix.is_dir()
            && libraries.iter().any(|root| {
                root.join("steamapps/compatdata")
                    .join(&game.app_id)
                    .is_dir()
            });
        let tool = official_proton(cache_root, &game.app_id, metadata, &libraries, &prefix)?;
        env.insert(
            "STEAM_COMPAT_DATA_PATH".into(),
            prefix.to_string_lossy().into_owned(),
        );
        env.insert(
            "STEAM_COMPAT_CLIENT_INSTALL_PATH".into(),
            client.to_string_lossy().into_owned(),
        );
        env.insert(
            "STEAM_COMPAT_INSTALL_PATH".into(),
            install.to_string_lossy().into_owned(),
        );
        args.splice(
            0..0,
            [
                "waitforexitandrun".into(),
                executable.to_string_lossy().into_owned(),
            ],
        );
        executable = tool;
    } else if let Some(runtime) = value_path(info, &["config", "steam_runtime"])
        .and_then(Value::as_str)
        .filter(|runtime| !runtime.is_empty() && *runtime != "0")
    {
        let directory = match runtime {
            "1628350" | "sniper" | "SteamLinuxRuntime_sniper" => "SteamLinuxRuntime_sniper",
            "1391110" | "soldier" | "SteamLinuxRuntime_soldier" => "SteamLinuxRuntime_soldier",
            "1070560" | "scout" | "SteamLinuxRuntime" => "SteamLinuxRuntime",
            _ => anyhow::bail!("This game requires an unsupported Steam Linux Runtime"),
        };
        let runtime = libraries
            .iter()
            .map(|root| {
                root.join("steamapps/common")
                    .join(directory)
                    .join("_v2-entry-point")
            })
            .find(|path| path.is_file())
            .context("Install this game's required Steam Linux Runtime before playing")?;
        args.splice(
            0..0,
            [
                "--verb=waitforexitandrun".into(),
                "--".into(),
                executable.to_string_lossy().into_owned(),
            ],
        );
        executable = runtime;
    }
    let recipe = serde_json::json!({"executable":executable,"args":args,"cwd":launch.cwd,"env":env,"stream_env":{},"process_visibility":"host_steam"});
    let mut recipe = recipe_launch(recipe.as_object().unwrap(), &game.app_id)
        .context("Steam's local launch configuration is unsupported or unsafe")?;
    if let Some(paths) = proton_library_paths {
        recipe.env.insert(STEAM_COMPAT_LIBRARY_PATHS.into(), paths);
    }
    if progress_review {
        // Trusted discovery marker only. The backend-aware resolver consumes it
        // before constructing the game, never passes it to the child environment.
        recipe
            .env
            .insert("MYGS_STEAM_PREFIX_REVIEW_REQUIRED".into(), "1".into());
    }
    Ok(recipe)
}

fn needs_local_recipe(game: &SteamGame) -> bool {
    game.installed && game.launch.is_none() && game.reason == "owned-launch-recipe-required"
}

/// App ids of every manifest in the Steam libraries, including compatibility tools,
/// which can publish additional internal-name mappings.
fn manifest_apps(roots: &[PathBuf]) -> BTreeSet<u32> {
    let mut apps = BTreeSet::new();
    for library in &library_roots(roots) {
        if let Ok(entries) = std::fs::read_dir(library.join("steamapps")) {
            for entry in entries.take(4096).flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if let Some(app) = name
                    .strip_prefix("appmanifest_")
                    .and_then(|name| name.strip_suffix(".acf"))
                    .and_then(|id| id.parse::<u32>().ok())
                    .filter(|app| *app != 0)
                {
                    apps.insert(app);
                }
            }
        }
    }
    apps
}

/// Installed candidates without non-game apps, with missing recipes filled from the
/// local appinfo. One appinfo read per root also covers the types of `owned`.
fn scan_candidates(
    roots: &[PathBuf],
    recipes: &Map<String, Value>,
    owned: &[crate::OwnedGame],
) -> (Vec<SteamGame>, LocalAppinfo) {
    let mut candidates = discover_candidates(roots, recipes);
    let mut types = app_ids(candidates.iter().map(|game| game.app_id.as_str()));
    types.extend(app_ids(owned.iter().map(|game| game.app_id.as_str())));
    let records = if candidates.iter().any(needs_local_recipe) {
        let mut records = manifest_apps(roots);
        records.extend(app_ids(candidates.iter().map(|game| game.app_id.as_str())));
        records.insert(891390);
        records
    } else {
        BTreeSet::new()
    };
    let info = LocalAppinfo::read(roots, &records, &types);
    candidates.retain(|game| !info.excluded(&game.app_id, &game.name));
    merge_local_appinfo_from(&mut candidates, roots, &info);
    (candidates, info)
}

/// Fill only missing discovered recipes using the official client's local appcache.
/// This reads public game metadata, never accounts, cookies or credentials.
pub fn merge_local_appinfo(games: &mut [SteamGame], roots: &[PathBuf]) {
    if !games.iter().any(needs_local_recipe) {
        return;
    }
    let mut wanted = manifest_apps(roots);
    wanted.extend(app_ids(
        games
            .iter()
            .filter(|game| needs_local_recipe(game))
            .map(|game| game.app_id.as_str()),
    ));
    wanted.insert(891390);
    let info = LocalAppinfo::read(roots, &wanted, &BTreeSet::new());
    merge_local_appinfo_from(games, roots, &info);
}

fn merge_local_appinfo_from(games: &mut [SteamGame], roots: &[PathBuf], info: &LocalAppinfo) {
    for (root, metadata) in &info.roots {
        for game in games.iter_mut().filter(|game| needs_local_recipe(game)) {
            let Some(app) = game
                .app_id
                .parse::<u32>()
                .ok()
                .and_then(|app| metadata.get(&app))
            else {
                continue;
            };
            match local_metadata_launch(game, app, root, metadata, roots) {
                Ok(launch) => {
                    game.launch = Some(launch);
                    game.reason.clear();
                }
                Err(error) => {
                    game.reason = error.to_string();
                }
            }
        }
    }
}

pub fn discover(roots: &[PathBuf], recipes: &Map<String, Value>) -> Vec<SteamGame> {
    let mut seen = BTreeSet::new();
    let mut candidates = discover_candidates(roots, recipes);
    let info = LocalAppinfo::read(
        roots,
        &BTreeSet::new(),
        &app_ids(candidates.iter().map(|game| game.app_id.as_str())),
    );
    candidates.retain(|game| !info.excluded(&game.app_id, &game.name));
    candidates
        .into_iter()
        .filter(|game| seen.insert(game.app_id.clone()))
        .collect()
}

fn unavailable_installation(game: &mut SteamGame, reason: &str) {
    game.directory.clear();
    game.installed = false;
    game.launch = None;
    game.reason = reason.into();
}

fn recipe_matches_installation(game: &SteamGame) -> bool {
    let Some(launch) = &game.launch else {
        return true;
    };
    let Ok(install) = game.directory.canonicalize() else {
        return false;
    };
    let inside = |path: &Path| {
        path.canonicalize()
            .is_ok_and(|path| path.starts_with(&install))
    };
    if !inside(&launch.cwd) {
        return false;
    }
    if inside(&launch.executable) {
        return true;
    }
    let game_argument = match launch.executable.file_name().and_then(|name| name.to_str()) {
        Some("proton")
            if launch
                .args
                .first()
                .is_some_and(|arg| matches!(arg.as_str(), "run" | "waitforexitandrun")) =>
        {
            launch.args.get(1)
        }
        Some("_v2-entry-point") if launch.args.get(1).is_some_and(|arg| arg == "--") => {
            launch.args.get(2)
        }
        _ => None,
    };
    // A store link has no file; its working directory is checked above.
    game_argument.is_some_and(|arg| inside(Path::new(arg)) || mygs_runners::is_launch_link(arg))
}

/// Select an explicit same-AppID copy, otherwise prefer registered MyGS content.
/// A missing choice is retained as unavailable and never falls back to another copy.
pub fn discover_with_preferences(
    roots: &[PathBuf],
    recipes: &Map<String, Value>,
    state_root: &Path,
) -> Vec<SteamGame> {
    let (candidates, info) = scan_candidates(roots, recipes, &[]);
    select_installations(candidates, state_root, &info)
}

/// The Steam part of one library scan: installed copies with the owner's copy
/// choices, then the account's owned titles. Non-game apps are left out of both,
/// from one local appinfo read per Steam root.
pub fn discover_library(
    roots: &[PathBuf],
    recipes: &Map<String, Value>,
    owned: &[crate::OwnedGame],
    compatibility_root: &Path,
    state_root: &Path,
) -> Vec<SteamGame> {
    let (candidates, info) = scan_candidates(roots, recipes, owned);
    let mut games = select_installations(candidates, state_root, &info);
    merge_owned_preferences_from(
        &mut games,
        owned,
        compatibility_root,
        roots,
        state_root,
        &info,
    );
    games
}

fn select_installations(
    candidates: Vec<SteamGame>,
    state_root: &Path,
    info: &LocalAppinfo,
) -> Vec<SteamGame> {
    let choices = crate::installation::installation_preferences(state_root);
    let mut seen = BTreeSet::new();
    let mut games = Vec::new();
    for candidate in &candidates {
        if !seen.insert(candidate.app_id.clone()) {
            continue;
        }
        let copies: Vec<_> = candidates
            .iter()
            .filter(|game| game.app_id == candidate.app_id)
            .collect();
        let choice = choices
            .as_ref()
            .ok()
            .and_then(|choices| choices.get(&candidate.app_id));
        let selected = if let Some(choice) = choice {
            copies.iter().copied().find(|game| {
                crate::installation::installation_id(&game.app_id, &game.directory)
                    .is_ok_and(|id| &id == choice)
            })
        } else {
            copies
                .iter()
                .copied()
                .find(|game| {
                    crate::installation::inspect_installation(
                        state_root,
                        &game.app_id,
                        &game.directory,
                    )
                    .is_ok_and(|copy| copy.manager == crate::installation::Manager::Mygs)
                })
                .or(Some(candidate))
        };
        let mut game = selected.unwrap_or(candidate).clone();
        if choices.is_err() {
            unavailable_installation(&mut game, "steam-installation-choice-invalid");
        } else if choice.is_some() && (selected.is_none() || !game.installed) {
            unavailable_installation(&mut game, "selected-steam-installation-unavailable");
        } else if (choice.is_some() || copies.len() > 1) && !recipe_matches_installation(&game) {
            game.launch = None;
            game.reason = "owned-launch-recipe-required".into();
        }
        games.push(game);
    }
    if let Ok(choices) = choices {
        for app in choices
            .keys()
            .filter(|app| !seen.contains(*app) && !info.excluded(app, ""))
        {
            games.push(SteamGame {
                id: sha256_hex(&format!("steam:{app}")),
                app_id: app.clone(),
                name: format!("Steam {app}"),
                directory: PathBuf::new(),
                installed: false,
                reason: "selected-steam-installation-unavailable".into(),
                launch: None,
            });
        }
    }
    games
}

/// Merge account metadata without replacing an unavailable explicit content choice.
pub fn merge_owned_with_preferences(
    games: &mut Vec<SteamGame>,
    owned: &[crate::OwnedGame],
    compatibility_root: &Path,
    roots: &[PathBuf],
    state_root: &Path,
) {
    let info = LocalAppinfo::read(
        roots,
        &BTreeSet::new(),
        &app_ids(owned.iter().map(|game| game.app_id.as_str())),
    );
    merge_owned_preferences_from(games, owned, compatibility_root, roots, state_root, &info);
}

fn merge_owned_preferences_from(
    games: &mut Vec<SteamGame>,
    owned: &[crate::OwnedGame],
    compatibility_root: &Path,
    roots: &[PathBuf],
    state_root: &Path,
    info: &LocalAppinfo,
) {
    merge_owned_from(games, owned, compatibility_root, roots, info);
    let choices = crate::installation::installation_preferences(state_root);
    for game in games {
        let Ok(choices) = &choices else {
            unavailable_installation(game, "steam-installation-choice-invalid");
            continue;
        };
        if let Some(choice) = choices.get(&game.app_id) {
            let selected = crate::installation::inspect_installation(
                state_root,
                &game.app_id,
                &game.directory,
            )
            .is_ok_and(|copy| copy.id == *choice && copy.installed);
            if !selected {
                unavailable_installation(game, "selected-steam-installation-unavailable");
                if let Some(metadata) = owned
                    .iter()
                    .find(|owned| owned.app_id == game.app_id && !owned.title.is_empty())
                {
                    game.name = metadata.title.clone();
                }
            }
        }
    }
}

/// Apply current compatibility choices through the shared Windows resolver.
/// An external Steam prefix remains external until explicit environment adoption.
pub fn with_compatibility(
    launch: &SteamLaunch,
    root: &Path,
    game_id: &str,
) -> anyhow::Result<SteamLaunch> {
    with_compatibility_attempt(launch, root, game_id, None)
}

/// `with_compatibility_attempt` that never prepares a changed environment unstopped: `stop`
/// ends its snapshot (the launch was dropped or ran out of time).
pub fn with_compatibility_attempt(
    launch: &SteamLaunch,
    root: &Path,
    game_id: &str,
    runtime_runner_id: Option<&str>,
) -> anyhow::Result<SteamLaunch> {
    with_compatibility_stoppable(launch, root, game_id, runtime_runner_id, &|| false)
}

/// A program run through Proton in a Steam prefix (`proton run <target>`).
fn proton_run(launch: &SteamLaunch) -> bool {
    launch.executable.file_name().is_some_and(|n| n == "proton")
        && launch
            .args
            .first()
            .is_some_and(|a| matches!(a.as_str(), "run" | "waitforexitandrun"))
        && launch.args.len() > 1
        && launch.env.contains_key("STEAM_COMPAT_DATA_PATH")
}

/// A Windows game run through Proton in a Steam prefix (`proton run <exe or link>`).
fn windows_proton(launch: &SteamLaunch) -> bool {
    proton_run(launch)
        && launch.args.get(1).is_some_and(|a| {
            a.to_ascii_lowercase().ends_with(".exe") || mygs_runners::is_launch_link(a)
        })
}

/// MyGS runs this game through Proton itself, with MyGS's own Steam core, not the Steam client
/// app, so Steam Input does not reach it. Any Proton target counts: Steam's metadata may
/// name a Windows game file without an `.exe` suffix. On the client route the official Steam
/// client is the game's Steam and gives it Steam Input.
pub fn proton_without_steam_input(launch: &SteamLaunch, backend: crate::policy::Backend) -> bool {
    backend == crate::policy::Backend::Standalone && proton_run(launch)
}

/// An owner-selected installed runner applies to this recipe only.
fn with_compatibility_stoppable(
    launch: &SteamLaunch,
    root: &Path,
    game_id: &str,
    runtime_runner_id: Option<&str>,
    stop: &dyn Fn() -> bool,
) -> anyhow::Result<SteamLaunch> {
    let mut launch = launch.clone();
    let settings = mygs_runners::game_settings(root, game_id)?;
    let owner_env = settings.environment();
    let windows_proton = windows_proton(&launch);
    anyhow::ensure!(
        runtime_runner_id.is_none() || windows_proton,
        "Runtime retry requires a Windows game"
    );
    if windows_proton
        && (runtime_runner_id.is_some()
            || settings.runtime.is_some()
            || settings.environment_id.is_some()
            || root.join("compatibility.json").exists())
    {
        let config = settings.effective_runtime(root)?;
        let config = mygs_runners::with_attempt_runner(config, runtime_runner_id)?;
        // A Wine/native global default cannot satisfy Steam's Proton contract.
        anyhow::ensure!(
            config.default_runner == mygs_runners::RunnerKind::Proton,
            "This Steam Windows recipe requires a Proton runtime; select Proton in Game options"
        );
        let runner = config
            .resolve(&runtime_catalogue(&config)?)?
            .context("Steam requires an installed Proton runtime")?;
        let app_id = launch
            .env
            .get("SteamAppId")
            .context("Steam application identity is unavailable")?
            .clone();
        crate::valid_app(&app_id)?;
        let client = launch
            .env
            .get("STEAM_COMPAT_CLIENT_INSTALL_PATH")
            .map(PathBuf::from)
            .context("Steam client root is unavailable")?;
        let game_executable = PathBuf::from(&launch.args[1]);
        // A store link runs in its installation, the working directory.
        let library = game_library(if launch_link(&game_executable) {
            &launch.cwd
        } else {
            &game_executable
        });
        let arguments = launch.args[2..].to_vec();
        // Only the current persisted selection can assign environment ownership.
        let previous_environment = launch.env.remove("MYGS_ENVIRONMENT_ID");
        anyhow::ensure!(
            settings.environment_id.is_some() || previous_environment.is_none(),
            "Steam environment selection changed. Refresh the library before playing"
        );
        launch.env.remove("MYGS_RUNNER_BINDING");
        launch.env.remove("PROTON_USE_WINED3D");
        launch.env.remove("WINEDLLOVERRIDES");
        let store = mygs_runners::EnvironmentStore::with_config_root(root.into())?;
        let environment = if let Some(id) = settings.environment_id.as_deref() {
            store.prepare_for_launch(id, &runner, &config, stop)?;
            let profile = store.load(id)?;
            launch.env.insert("MYGS_ENVIRONMENT_ID".into(), id.into());
            profile
        } else {
            mygs_runners::EnvironmentProfile {
                name: None,
                id: format!("steam-{app_id}"),
                prefix: PathBuf::from(&launch.env["STEAM_COMPAT_DATA_PATH"]),
                architecture: mygs_runners::WindowsArch::Win64,
                components: settings
                    .components
                    .unwrap_or_else(|| config.components.clone()),
                state: mygs_runners::EnvironmentState::Ready,
            }
        };
        let recipe = mygs_runners::resolve_windows_launch(mygs_runners::WindowsLaunchRequest {
            libexec: mygs_library::programs::libexec(),
            overlays_root: store.runtime_overlays(),
            executable: &game_executable,
            args: &arguments,
            cwd: &launch.cwd,
            runner: &runner,
            environment: &environment,
            proton: Some(mygs_runners::ProtonContext::Steam {
                client_root: &client,
                library_roots: library.as_slice(),
                app_id: &app_id,
            }),
            env: launch.env,
            esync: config.esync,
            fsync: config.fsync,
        })?;
        launch.executable = recipe.executable;
        launch.args = recipe.args;
        launch.env = recipe.env;
    }
    launch.env.extend(
        owner_env
            .into_iter()
            .filter(|(key, _)| !windows_proton || key != STEAM_COMPAT_LIBRARY_PATHS),
    );
    launch.args.extend(settings.extra_args);
    Ok(launch)
}
/// Resolve the backend before applying tools. Steam-client mode retains its
/// validated external prefix; changing its runner needs a reviewed independent copy.
pub fn with_compatibility_attempt_for_backend(
    launch: &SteamLaunch,
    root: &Path,
    game_id: &str,
    runtime_runner_id: Option<&str>,
    backend: crate::policy::Backend,
) -> anyhow::Result<SteamLaunch> {
    with_compatibility_for_launch(launch, root, game_id, runtime_runner_id, backend, &|| false)
}

/// The launch's form: `stop` ends a running preparation of a changed environment.
pub fn with_compatibility_for_launch(
    launch: &SteamLaunch,
    root: &Path,
    game_id: &str,
    runtime_runner_id: Option<&str>,
    backend: crate::policy::Backend,
    stop: &dyn Fn() -> bool,
) -> anyhow::Result<SteamLaunch> {
    let mut launch = launch.clone();
    let progress_review = launch
        .env
        .remove("MYGS_STEAM_PREFIX_REVIEW_REQUIRED")
        .is_some();
    let windows = windows_proton(&launch);
    if windows {
        let settings = mygs_runners::game_settings(root, game_id)?;
        anyhow::ensure!(
            !progress_review || settings.environment_id.is_some(),
            "Another Steam installation has existing progress for this game. Review and select its environment in Game options before playing"
        );

        if settings.environment_id.is_none() {
            anyhow::ensure!(
                !launch.env.contains_key("MYGS_ENVIRONMENT_ID"),
                "Steam environment selection changed. Refresh the library before playing"
            );
            // Steam's own installation keeps Steam's tool and prefix:
            // MyGS runtime pins, global or per game, apply to MyGS environments only. Standalone
            // plays in that prefix with Steam's tool too. Only an explicit
            // one-time runtime retry, or a Steam tool that is gone, needs an independent
            // environment.
            let tool_present = launch
                .executable
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
            let required = runtime_runner_id.is_some()
                || (backend == crate::policy::Backend::Standalone && !tool_present);
            if required {
                return Err(crate::policy::LaunchRequirement::IndependentEnvironment.into());
            }
            let mut inherited = launch.clone();
            inherited.env.extend(
                settings
                    .environment()
                    .into_iter()
                    .filter(|(key, _)| key != STEAM_COMPAT_LIBRARY_PATHS),
            );
            inherited.args.extend(settings.extra_args);
            return Ok(inherited);
        }
    }
    with_compatibility_stoppable(&launch, root, game_id, runtime_runner_id, stop)
}

#[cfg(test)]
mod app_type_tests {
    use super::*;
    #[test]
    fn steam_installed_counts_fully_installed_with_pending_updates() {
        for (flags, installed) in [
            (4, true),
            (6, true),
            (1030, true),
            (4 | 64, true),
            (2, false),
            (0, false),
            (1, false),
            (4 | 32, false),
            (4 | 128, false),
            (4 | 2048, false),
        ] {
            assert_eq!(steam_installed(flags), installed, "flags {flags}");
        }
    }
    #[test]
    fn steam_app_type_decides_and_names_cover_only_missing_types() {
        for (kinds, name, left_out) in [
            (&["Game"][..], "Portal 2", false),
            (&["game"][..], "Portal 2", false),
            (&["DEMO"][..], "Fixture Demo", false),
            (&["Mod"][..], "Fixture Mod", false),
            (&["Beta"][..], "Fixture Playtest", false),
            (&["Application"][..], "Lossless Scaling", true),
            (&["application"][..], "Lossless Scaling", true),
            (&["Tool"][..], "Steamworks Common Redistributables", true),
            (&["DLC"][..], "Fixture Soundtrack", true),
            (&["Music"][..], "Fixture Soundtrack", true),
            (&["Video"][..], "Fixture Film", true),
            (&["Config"][..], "Fixture Config", true),
            // A game type in any Steam root keeps the title.
            (&["Application", "Game"][..], "Fixture", false),
            // A recorded type wins over the name list.
            (&["Game"][..], "Proton Fixture", false),
            // No recorded type: kept unless the name list marks a Steam tool.
            (&[][..], "Lossless Scaling", false),
            (&[][..], "Proton Experimental", true),
            (&[][..], "Steam Linux Runtime 3.0 (sniper)", true),
            (&[][..], "Protonic Game", false),
        ] {
            assert_eq!(is_non_game(kinds, name), left_out, "{kinds:?} {name}");
        }
    }
    #[test]
    fn unknown_or_unparsable_apps_are_kept() {
        let info = LocalAppinfo {
            roots: vec![],
            types: BTreeMap::from([(993090, vec!["Application".into()])]),
        };
        assert!(info.excluded("993090", "Lossless Scaling"));
        assert!(!info.excluded("620", "Portal 2"));
        assert!(!info.excluded("not-an-app", "Fixture"));
        assert!(info.excluded("1493710", "Proton Experimental"));
    }
}

#[cfg(test)]
mod compatibility_tests {
    use super::*;

    #[test]
    fn only_a_standalone_proton_launch_runs_without_steam_input() {
        use crate::policy::Backend;
        let launch = |executable: &str, args: &[&str]| SteamLaunch {
            executable: executable.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: "/g".into(),
            env: BTreeMap::from([("STEAM_COMPAT_DATA_PATH".into(), "/p".into())]),
            stream_env: BTreeMap::new(),
            visibility: ProcessVisibility::HostSteam,
            setup: None,
            shared_apps: vec![],
            missing_shared: vec![],
        };
        let windows = launch("/tool/proton", &["waitforexitandrun", "/g/Game.exe"]);
        assert!(proton_without_steam_input(&windows, Backend::Standalone));
        // A Windows game file Steam names without an `.exe` suffix.
        let bare = launch("/tool/proton", &["waitforexitandrun", "/g/Game.bin"]);
        assert!(proton_without_steam_input(&bare, Backend::Standalone));
        // On the client route the official Steam client is the game's Steam.
        assert!(!proton_without_steam_input(&windows, Backend::Hybrid));
        let native = launch("/g/game.sh", &[]);
        assert!(!proton_without_steam_input(&native, Backend::Standalone));
    }

    #[tokio::test]
    async fn launch_facts_split_installed_and_missing_shared_apps() {
        let root = tempfile::tempdir().unwrap();
        let common = root.path().join("steamapps/common");
        let game = common.join("Game");
        let shared = common.join("Shared");
        let files_only = common.join("Files only");
        for path in [&game, &shared, &files_only] {
            std::fs::create_dir_all(path).unwrap();
        }
        let script = shared.join("installscript.vdf");
        std::fs::write(&script, "fixture").unwrap();
        let mut launch = SteamLaunch {
            executable: "/tool/proton".into(),
            args: vec![],
            cwd: game.clone(),
            env: BTreeMap::new(),
            stream_env: BTreeMap::new(),
            visibility: ProcessVisibility::HostSteam,
            setup: Some(crate::install_script::Setup {
                scripts: vec![],
                shared: vec![],
                language: "english".into(),
                game: game.join("game.exe"),
                install: game,
            }),
            shared_apps: ["1", "2", "3", "4"].map(str::to_owned).into(),
            missing_shared: vec![],
        };
        let mut replies = BTreeMap::from([
            (
                "1",
                serde_json::json!({"installed": true, "current": true, "install_dir": shared,
                 "install_scripts": ["installscript.vdf", "../Game/game.exe"],
                 "depot_manifests": {"401": "100"}}),
            ),
            (
                "2",
                serde_json::json!({"installed": true, "current": false, "install_dir": shared}),
            ),
            (
                "3",
                serde_json::json!({"installed": false, "current": false}),
            ),
            (
                "4",
                serde_json::json!({"installed": true, "current": true, "install_dir": files_only}),
            ),
        ]);
        let setup = launch.setup.as_mut().unwrap();
        (setup.shared, launch.missing_shared) =
            resolve_shared_scripts(&setup.install, &launch.shared_apps, |app| {
                std::future::ready(Ok(serde_json::from_value(
                    replies.remove(app.as_str()).unwrap(),
                )
                .unwrap()))
            })
            .await;
        assert_eq!(launch.shared_apps, ["1", "2", "3", "4"]);
        assert_eq!(launch.missing_shared, ["2", "3"]);
        let groups = launch.setup.unwrap().shared;
        assert_eq!(
            groups
                .iter()
                .map(|group| group.app.as_str())
                .collect::<Vec<_>>(),
            ["1", "4"]
        );
        assert_eq!(groups[0].install, shared);
        assert_eq!(groups[0].scripts, [script]);
        assert_eq!(
            groups[0].depot_manifests,
            BTreeMap::from([("401".into(), "100".into())])
        );
        assert!(groups[1].depot_manifests.is_empty());
        assert!(groups[1].scripts.is_empty());
    }

    #[test]
    fn only_windows_proton_recipe_changes_and_steam_contract_is_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let tool = dir.path().join("GE-Proton10-2/proton");
        std::fs::create_dir_all(tool.parent().unwrap()).unwrap();
        std::fs::write(&tool, "fixture").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let config = mygs_runners::CompatibilityConfig {
            default_runner: mygs_runners::RunnerKind::Proton,
            family: "ge-proton".into(),
            version: tool.to_string_lossy().into_owned(),
            custom_runner_paths: vec![tool.clone()],
            ..Default::default()
        };
        config.save(dir.path()).unwrap();
        let id = "ab".repeat(32);
        let game_executable = dir.path().join("games/title.exe");
        std::fs::create_dir_all(game_executable.parent().unwrap()).unwrap();
        std::fs::write(&game_executable, "fixture").unwrap();
        let prefix = dir.path().join("prefix");
        std::fs::create_dir(&prefix).unwrap();
        let recipe = SteamLaunch {
            executable: "/old/proton".into(),
            args: vec![
                "waitforexitandrun".into(),
                game_executable.to_string_lossy().into_owned(),
                "-auth".into(),
            ],
            cwd: game_executable.parent().unwrap().into(),
            env: BTreeMap::from([
                (
                    "STEAM_COMPAT_DATA_PATH".into(),
                    prefix.to_string_lossy().into_owned(),
                ),
                (
                    "STEAM_COMPAT_CLIENT_INSTALL_PATH".into(),
                    dir.path().to_string_lossy().into_owned(),
                ),
                ("SteamAppId".into(), "620".into()),
            ]),
            stream_env: BTreeMap::from([("STREAM_FIXTURE".into(), "1".into())]),
            visibility: ProcessVisibility::HostSteam,
            setup: None,
            shared_apps: vec![],
            missing_shared: vec![],
        };
        std::fs::remove_file(dir.path().join("compatibility.json")).unwrap();
        assert_eq!(
            with_compatibility(&recipe, dir.path(), &id)
                .unwrap()
                .executable,
            recipe.executable
        );
        config.save(dir.path()).unwrap();
        let changed = with_compatibility(&recipe, dir.path(), &id).unwrap();
        assert_eq!(changed.executable, tool);
        assert_eq!(changed.args, recipe.args);
        for (key, value) in &recipe.env {
            assert_eq!(changed.env.get(key), Some(value));
        }
        assert_eq!(changed.env["WINEESYNC"], "1");
        assert!(!changed.env.contains_key("MYGS_ENVIRONMENT_ID"));
        assert_eq!(changed.stream_env, recipe.stream_env);
        assert_eq!(changed.visibility, recipe.visibility);
        let native = SteamLaunch {
            executable: "/games/native".into(),
            ..recipe.clone()
        };
        assert_eq!(
            with_compatibility(&native, dir.path(), &id)
                .unwrap()
                .executable,
            native.executable
        );
        mygs_runners::save_game_settings(
            dir.path(),
            &id,
            &mygs_runners::GameSettings {
                runtime: Some(config),
                ..Default::default()
            },
        )
        .unwrap();
        std::fs::write(dir.path().join("compatibility.json"), b"invalid").unwrap();
        assert_eq!(
            with_compatibility(&recipe, dir.path(), &id)
                .unwrap()
                .executable,
            tool
        );
        let bad = mygs_runners::GameSettings {
            runtime: Some(mygs_runners::CompatibilityConfig {
                default_runner: mygs_runners::RunnerKind::Wine,
                family: "wine".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        mygs_runners::save_game_settings(dir.path(), &id, &bad).unwrap();
        assert!(with_compatibility(&changed, dir.path(), &id).is_err());
    }
}
