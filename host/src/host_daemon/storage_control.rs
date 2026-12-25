//! Control ops for shared game locations and each source's games folder:
//! `locations.list|add|remove|set-default|sources|set-source`.
//!
//! The list lives in `<data>/mygs/locations.json` (the host data root, next to
//! `environments/` and `runtimes/`). Steam and Epic still read their own settings, so every
//! change here is mirrored there: Steam's `content-settings.json` gets `<location>/Steam` in
//! its library directories and its resolved games folder as the default, Epic's
//! `config.json` gets `downloadDirectory = <its resolved games folder>`. Old directories stay
//! in Steam's list so installed games are still found; nothing on disk moves.
use super::game_folders::{self, Source};
use super::locations::{self, Locations, resolve};
use super::store_registry::StoreRegistry;
use super::{Shared, blocking};
use crate::host_library::LibraryInputs;
use crate::operations::jobs;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// The game location of a fresh install, under the home folder.
const DEFAULT_LOCATION: &str = "Games/MyGS";

/// Where each part of the state lives. Tests point every field into a tempdir.
pub struct Env {
    pub locations_file: PathBuf,
    /// Listed when the list is empty, so installs never wait for a folder choice. Made by the
    /// first download into it (`prepare`).
    pub default_location: PathBuf,
    /// Every source that installs games, stores first. Each location keeps one folder per
    /// store, named by its games folder.
    pub sources: Vec<Source>,
    pub steam_root: PathBuf,
    pub epic_root: PathBuf,
    /// Official Steam client roots; their `steamapps/libraryfolders.vdf` lists the libraries.
    pub official_clients: Vec<PathBuf>,
}

impl Env {
    /// The games folder of `id`, the id itself for an unknown source.
    fn games_folder<'a>(&'a self, id: &'a str) -> &'a str {
        self.sources
            .iter()
            .find(|source| source.id == id)
            .map_or(id, |source| source.games_folder.as_str())
    }

    pub fn from_home(sources: Vec<Source>) -> Result<Self> {
        let dirs = mygs_library::home::get();
        let home = dirs.home.clone().context("HOME is not set")?;
        let data = mygs_library::layout::data(dirs.data()?);
        Ok(Self {
            locations_file: data.join("locations.json"),
            default_location: home.join(DEFAULT_LOCATION),
            sources,
            steam_root: mygs_store_steam::default_root()?,
            epic_root: mygs_store_epic::default_root()?,
            official_clients: mygs_store_steam::steam::official_roots_for_home(&home),
        })
    }
}

fn mutations() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(Default::default)
}

pub async fn handle(shared: &Arc<Shared>, kind: &str, request: &Map<String, Value>) -> Value {
    let stores = match shared.stores.store_registry() {
        Ok(registry) => named_stores(&registry),
        Err(error) => return json!({"ok": false, "error": format!("{error:#}")}),
    };
    let extensions = shared.options.library.extensions.clone();
    let kind = kind.to_owned();
    let request = request.clone();
    let _serial = mutations().lock().await;
    match blocking(move || {
        Env::from_home(sources(&extensions, stores)).and_then(|env| dispatch(&env, &kind, &request))
    })
    .await
    {
        Ok(reply) => reply,
        Err(error) => json!({"ok": false, "error": format!("{error:#}")}),
    }
}

fn named_stores(registry: &StoreRegistry) -> Vec<(String, String)> {
    registry
        .ids()
        .into_iter()
        .map(|id| {
            let name = registry
                .declared(id.as_str())
                .map_or_else(|_| id.to_string(), |(identity, _)| identity.name);
            (id.to_string(), name)
        })
        .collect()
}

/// Before a download of `source`: lists the default location when there is none yet and makes
/// it when the game goes there (`prepare`). Call it from a blocking thread. Hosts on other
/// data than the home's (tests) are left alone, as the control ops act on the home's file.
pub(super) fn prepare_download(
    inputs: &LibraryInputs,
    registry: &StoreRegistry,
    source: &str,
    games_folder: &str,
    wanted: Option<&Path>,
) -> Result<()> {
    let file = mygs_library::layout::data(&inputs.data_home).join("locations.json");
    let env = Env::from_home(sources(&inputs.extensions, named_stores(registry)))?;
    if env.locations_file != file {
        return Ok(());
    }
    let _serial = mutations().blocking_lock();
    prepare(&env, source, games_folder, wanted)
}

/// Makes the default location and the source's folder in it when a download goes there:
/// `wanted` names it, or names nothing and it is the source's location. Any other location is
/// the owner's and must be there already.
fn prepare(env: &Env, source: &str, games_folder: &str, wanted: Option<&Path>) -> Result<()> {
    let locations = load(env)?;
    let ours = |path: &Path| resolve(path) == resolve(&env.default_location);
    let goes_there = match wanted {
        Some(path) => ours(path) && locations.entries.iter().any(|entry| ours(&entry.path)),
        None => {
            !locations.sources.contains_key(source) && locations.default_path().is_some_and(ours)
        }
    };
    if goes_there {
        mygs_runners::create_directory_no_symlinks(&env.default_location)?;
        game_folders::create_default(&env.default_location.join(games_folder), games_folder)?;
    }
    Ok(())
}

/// The registered stores, then the extensions that install games and are not stores here.
fn sources(extensions: &Path, stores: Vec<(String, String)>) -> Vec<Source> {
    let mut all: Vec<Source> = stores
        .into_iter()
        .map(|(id, name)| Source {
            games_folder: game_folders::games_folder(extensions, &id),
            id,
            name,
            kind: "store",
        })
        .collect();
    for extension in game_folders::extension_sources(extensions) {
        if !all.iter().any(|source| source.id == extension.id) {
            all.push(extension);
        }
    }
    all
}

fn path_arg(request: &Map<String, Value>) -> Result<PathBuf> {
    let path = request
        .get("path")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())
        .context("path is required")?;
    Ok(PathBuf::from(path))
}

pub fn dispatch(env: &Env, kind: &str, request: &Map<String, Value>) -> Result<Value> {
    match kind {
        "locations.list" => list(env),
        "locations.add" => add(env, &path_arg(request)?),
        "locations.remove" => remove(env, &path_arg(request)?),
        "locations.set-default" => set_default(env, &path_arg(request)?),
        "locations.sources" => list_sources(env),
        "locations.set-source" => set_source(env, request),
        _ => bail!("unknown-request"),
    }
}

/// True when `path` is `base` or inside it, comparing real paths where they exist.
fn under(path: &Path, base: &Path) -> bool {
    path.starts_with(base) || resolve(path).starts_with(resolve(base))
}

/// The shared list, with the default location in it when it holds none.
fn load(env: &Env) -> Result<Locations> {
    let mut locations = Locations::load(&env.locations_file)?.unwrap_or_default();
    if locations.entries.is_empty() {
        locations.entries.push(locations::Location {
            path: env.default_location.clone(),
            default: true,
        });
        sync_steam(env, &locations, None, true)?;
        sync_epic(env, &locations)?;
        locations.save(&env.locations_file)?;
    }
    Ok(locations)
}

/// `removed` drops Steam directories inside a location that is going away.
// The Steam and Epic library folders are those services' own settings files; they
// move behind the stores later.
fn sync_steam(
    env: &Env,
    locations: &Locations,
    removed: Option<&Path>,
    make_default: bool,
) -> Result<()> {
    use mygs_store_steam::content;
    let folder = env.games_folder("steam");
    let Some(default) = game_folders::folder_for(locations, "steam", folder) else {
        return Ok(());
    };
    let settings = content::load(&env.steam_root)?;
    let mut directories: Vec<PathBuf> = settings
        .library_directories
        .iter()
        .filter(|dir| removed.is_none_or(|gone| !under(dir, gone)))
        .cloned()
        .collect();
    for dir in locations
        .entries
        .iter()
        .map(|entry| entry.path.join(folder))
        .chain([default.clone()])
    {
        if !directories.contains(&dir) {
            directories.push(dir);
        }
    }
    let keep_default = !make_default
        && removed.is_none_or(|gone| !under(&settings.default_library, gone))
        && directories.contains(&settings.default_library);
    let default_library = if keep_default {
        settings.default_library
    } else {
        default
    };
    mygs_runners::create_directory_no_symlinks(&env.steam_root)?
        .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    content::save(
        &env.steam_root,
        json!({
            "libraryDirectories": directories,
            "defaultLibrary": default_library,
            "language": settings.language,
        }),
    )?;
    Ok(())
}

fn sync_epic(env: &Env, locations: &Locations) -> Result<()> {
    let Some(folder) = game_folders::folder_for(locations, "epic", env.games_folder("epic")) else {
        return Ok(());
    };
    let file = env.epic_root.join("config.json");
    let mut config = jobs::read(&file)?.unwrap_or_else(|| json!({}));
    config
        .as_object_mut()
        .context("Invalid Epic configuration")?
        // Epic download folder lives in Epic's own config file.
        .insert("downloadDirectory".into(), json!(folder));
    jobs::persist(&file, &config)
}

/// Paths of games MyGS installed, from the stores' own records. Read from the Steam
/// and Epic caches, not yet `Store::library` (installations carry no owner flag per path).
fn installed_paths(env: &Env) -> Result<Vec<PathBuf>> {
    let mut paths = vec![];
    paths.extend(
        mygs_store_steam::discover_cached_library(&env.steam_root)?
            .games
            .into_iter()
            .filter(|game| game.installed && game.managed)
            .filter_map(|game| game.install_path),
    );
    paths.extend(
        mygs_store_epic::discover_cached_library(&env.epic_root)?
            .games
            .into_iter()
            .filter(|game| game.installed)
            .filter_map(|game| game.install_path),
    );
    Ok(paths)
}

fn non_empty_dir(path: &Path) -> bool {
    fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_some())
}

/// A games folder with something in it. A build that ended leaves its game's empty folder.
fn holds_games(path: &Path) -> bool {
    let holds = |entry: fs::DirEntry| !entry.path().is_dir() || non_empty_dir(&entry.path());
    fs::read_dir(path).is_ok_and(|mut entries| entries.any(|entry| entry.is_ok_and(holds)))
}

fn holds_installs(env: &Env, location: &Path, installed: &[PathBuf]) -> bool {
    installed.iter().any(|game| under(game, location))
        || non_empty_dir(&location.join("steam/steamapps/common"))
        || non_empty_dir(&location.join(env.games_folder("steam")).join("steamapps/common"))
        || non_empty_dir(&location.join("steamapps/common"))
        || non_empty_dir(&location.join("epic"))
        // A Steam folder keeps its steamapps layout without a game; see above.
        || env
            .sources
            .iter()
            .any(|s| s.id != "steam" && holds_games(&location.join(&s.games_folder)))
}

fn space(path: &Path) -> Value {
    locations::free_space(path).map_or(Value::Null, |bytes| json!(bytes))
}

fn official(env: &Env) -> Vec<PathBuf> {
    let mut libraries: Vec<PathBuf> = vec![];
    for client in &env.official_clients {
        let found =
            locations::official_steam_libraries(&client.join("steamapps/libraryfolders.vdf"));
        for path in found {
            if path.is_dir() && !libraries.iter().any(|seen| resolve(seen) == resolve(&path)) {
                libraries.push(path);
            }
        }
    }
    libraries
}

fn list(env: &Env) -> Result<Value> {
    let locations = load(env)?;
    Ok(json!({
        "ok": true,
        "locations": locations.entries.iter().map(|entry| json!({
            "path": entry.path,
            "default": entry.default,
            "free_space": if entry.path == env.default_location {
                folder_space(&entry.path)
            } else {
                space(&entry.path)
            },
            "official": false,
            // Steam_dir and epic_dir are reply fields only older desktops read; they go with the aliases.
            "steam_dir": entry.path.join(env.games_folder("steam")),
            "epic_dir": entry.path.join(env.games_folder("epic")),
        })).collect::<Vec<_>>(),
        "official": official(env).iter()
            .map(|path| json!({"path": path, "free_space": space(path)}))
            .collect::<Vec<_>>(),
    }))
}

fn add(env: &Env, path: &Path) -> Result<Value> {
    let mut locations = load(env)?;
    let had_default = locations.default_path().is_some();
    locations.add(path)?;
    store_dirs(env, path)?;
    sync_steam(env, &locations, None, !had_default)?;
    if !had_default {
        sync_epic(env, &locations)?;
    }
    locations.save(&env.locations_file)?;
    list(env)
}

fn remove(env: &Env, path: &Path) -> Result<Value> {
    let mut locations = load(env)?;
    let installed = installed_paths(env)?;
    let was_default = locations
        .default_path()
        .is_some_and(|d| resolve(d) == resolve(path));
    locations.remove(path, |location| holds_installs(env, location, &installed))?;
    sync_steam(env, &locations, Some(path), was_default)?;
    if was_default {
        sync_epic(env, &locations)?;
    }
    locations.save(&env.locations_file)?;
    list(env)
}

fn set_default(env: &Env, path: &Path) -> Result<Value> {
    let mut locations = load(env)?;
    locations.set_default(path)?;
    let default = locations.default_path().context("Unknown location")?;
    // The default location is made by its first download.
    if default != env.default_location || default.is_dir() {
        store_dirs(env, default)?;
    }
    sync_steam(env, &locations, None, true)?;
    sync_epic(env, &locations)?;
    locations.save(&env.locations_file)?;
    list(env)
}

/// One folder per store in a location, named by its games folder.
fn store_dirs(env: &Env, location: &Path) -> Result<()> {
    for source in env.sources.iter().filter(|source| source.kind == "store") {
        locations::store_dir(location, &source.games_folder)?;
    }
    Ok(())
}

/// Free space of the folder, or of its nearest existing parent before its first install.
fn folder_space(folder: &Path) -> Value {
    folder
        .ancestors()
        .find(|dir| dir.is_dir())
        .map_or(Value::Null, space)
}

fn list_sources(env: &Env) -> Result<Value> {
    let locations = load(env)?;
    Ok(json!({
        "ok": true,
        "sources": env.sources.iter().map(|source| {
            let folder = game_folders::folder_for(&locations, &source.id, &source.games_folder);
            json!({
                "id": source.id,
                "name": source.name,
                "kind": source.kind,
                "games_folder": source.games_folder,
                "folder": folder,
                "custom": locations.sources.contains_key(&source.id),
                "free_space": folder.as_deref().map_or(Value::Null, folder_space),
            })
        }).collect::<Vec<_>>(),
    }))
}

/// `{source, path}` sets the source's own games folder (created, never a link); a null or
/// missing `path` goes back to `<default location>/<games folder>`. New installs only.
fn set_source(env: &Env, request: &Map<String, Value>) -> Result<Value> {
    let source = request
        .get("source")
        .and_then(Value::as_str)
        .filter(|id| env.sources.iter().any(|source| source.id == *id))
        .context("Unknown source")?;
    let path = match request.get("path") {
        None | Some(Value::Null) => None,
        Some(Value::String(path)) if !path.is_empty() => Some(PathBuf::from(path)),
        Some(_) => bail!("path must be a folder or null"),
    };
    let mut locations = load(env)?;
    locations.set_source(source, path.as_deref())?;
    if let Some(path) = &path {
        unshared(env, &locations, source, path)?;
        ensure!(
            !fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()),
            "Choose a folder, not a link"
        );
        game_folders::create(path)?;
    } else if let Some(folder) =
        game_folders::folder_for(&locations, source, env.games_folder(source))
        // Made on the first install when the default location is not there now.
        && let Err(error) = game_folders::create_default(&folder, env.games_folder(source))
    {
        mygs_library::log::line("host", &format!("locations: games folder: {error:#}"));
    }
    // Steam and Epic read their folder from their own settings files.
    match source {
        "steam" => sync_steam(env, &locations, None, true)?,
        "epic" => sync_epic(env, &locations)?,
        _ => {}
    }
    locations.save(&env.locations_file)?;
    list_sources(env)
}

/// A source's folder is its own: build cleanup removes what its records do not keep, so it
/// never is, holds or sits inside another source's folder, and never holds a game location.
fn unshared(env: &Env, locations: &Locations, source: &str, path: &Path) -> Result<()> {
    for other in env.sources.iter().filter(|other| other.id != source) {
        if let Some(folder) = game_folders::folder_for(locations, &other.id, &other.games_folder) {
            ensure!(
                !under(path, &folder) && !under(&folder, path),
                "{} uses this folder",
                other.name
            );
        }
    }
    ensure!(
        !locations
            .entries
            .iter()
            .any(|entry| under(&entry.path, path)),
        "Choose a folder inside a game location or elsewhere"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        env: Env,
    }

    fn store(id: &str, folder: &str) -> Source {
        Source {
            id: id.into(),
            name: id.into(),
            kind: "store",
            games_folder: folder.into(),
        }
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let data = root.join("data/mygs");
        let config = root.join("config/mygs");
        let env = Env {
            locations_file: data.join("locations.json"),
            default_location: root.join("home").join(DEFAULT_LOCATION),
            sources: vec![store("steam", "Steam"), store("epic", "Epic Games")],
            steam_root: config.join("steam"),
            epic_root: config.join("epic"),
            official_clients: vec![root.join("official")],
        };
        Fixture {
            _tmp: tmp,
            root,
            env,
        }
    }

    fn dir(root: &Path, name: &str) -> PathBuf {
        let path = root.join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn file(path: &Path, size: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![1; size]).unwrap();
    }

    fn call(env: &Env, kind: &str, body: Value) -> Result<Value> {
        dispatch(env, kind, body.as_object().unwrap())
    }

    fn paths(reply: &Value) -> Vec<String> {
        reply["locations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["path"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn a_fresh_homes_downloads_go_under_games_mygs() {
        use std::os::unix::fs::MetadataExt;
        let mut f = fixture();
        let home = f.root.join("home");
        fs::create_dir(&home).unwrap();
        f.env.sources = crate::host_daemon::store_registry::builtin_games_folders()
            .map(|(id, folder)| store(id, folder))
            .into();
        f.env.sources.push(Source {
            kind: "launcher",
            ..store("sample", "Recomps/sample")
        });
        f.env.sources.push(Source {
            kind: "emulator",
            ..store("emu", "My Emu")
        });
        let reply = call(&f.env, "locations.sources", json!({})).unwrap();
        for (row, folder) in reply["sources"].as_array().unwrap().iter().zip([
            "Steam",
            "Epic Games",
            "GOG",
            "Amazon Games",
            "Recomps/sample",
            "My Emu",
        ]) {
            assert_eq!(row["folder"], json!(home.join("Games/MyGS").join(folder)));
        }
        call(
            &f.env,
            "locations.set-default",
            json!({"path": f.env.default_location}),
        )
        .unwrap();
        assert!(
            !home.join("Games").exists(),
            "nothing made before a download"
        );
        // The first download makes both folders and its source's, and no other source's.
        prepare(&f.env, "gog", "GOG", None).unwrap();
        let own = home.join("Games/MyGS");
        for made in [home.join("Games"), own.clone(), own.join("GOG")] {
            assert_eq!(
                fs::metadata(&made).unwrap().mode() & 0o777,
                0o700,
                "{made:?}"
            );
        }
        assert_eq!(fs::read_dir(&own).unwrap().count(), 1);
        prepare(&f.env, "sample", "Recomps/sample", None).unwrap();
        assert!(own.join("Recomps").is_dir() && !own.join("Recomps/sample").exists());
        prepare(&f.env, "emu", "My Emu", Some(&own)).unwrap();
        assert!(own.join("My Emu").is_dir());
    }

    #[test]
    fn a_linked_games_folder_is_refused_and_not_followed() {
        let f = fixture();
        let target = dir(&f.root, "elsewhere");
        dir(&f.root, "home");
        std::os::unix::fs::symlink(&target, f.root.join("home/Games")).unwrap();
        assert!(prepare(&f.env, "gog", "GOG", None).is_err());
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
    }

    #[test]
    fn a_picked_location_stays_as_picked_and_a_missing_one_is_not_made() {
        let f = fixture();
        let drive = dir(&f.root, "drive");
        call(&f.env, "locations.add", json!({"path": drive})).unwrap();
        call(&f.env, "locations.set-default", json!({"path": drive})).unwrap();
        prepare(&f.env, "epic", "Epic Games", None).unwrap();
        prepare(&f.env, "epic", "Epic Games", Some(&drive)).unwrap();
        let epic = jobs::read(&f.env.epic_root.join("config.json"))
            .unwrap()
            .unwrap();
        assert_eq!(epic["downloadDirectory"], json!(drive.join("Epic Games")));
        assert!(!drive.join("MyGS").exists() && !f.root.join("home").exists());
        fs::remove_dir_all(&drive).unwrap();
        prepare(&f.env, "epic", "Epic Games", None).unwrap();
        assert!(!drive.exists());
    }

    /// A registered store gets its folder in every location with no change here.
    #[test]
    fn every_registered_store_gets_a_folder_in_each_location() {
        let mut f = fixture();
        f.env.sources.push(store("test", "test"));
        let a = dir(&f.root, "a");
        let b = dir(&f.root, "b");
        call(&f.env, "locations.add", json!({"path": a})).unwrap();
        call(&f.env, "locations.add", json!({"path": b})).unwrap();
        call(&f.env, "locations.set-default", json!({"path": b})).unwrap();
        for location in [&a, &b] {
            for store in ["Steam", "Epic Games", "test"] {
                assert!(location.join(store).is_dir(), "{store}");
            }
        }
    }

    #[test]
    fn list_reports_default_free_space_and_read_only_official_libraries() {
        let f = fixture();
        let a = dir(&f.root, "a");
        let library = dir(&f.root, "elsewhere/SteamLibrary");
        fs::create_dir_all(f.root.join("official/steamapps")).unwrap();
        fs::write(
            f.root.join("official/steamapps/libraryfolders.vdf"),
            format!(
                r#""libraryfolders" {{ "0" {{ "path" "{}" }} "1" {{ "path" "/gone/away" }} }}"#,
                library.display()
            ),
        )
        .unwrap();
        // An empty list gets the default folder, so installs never wait for a choice.
        let home = &f.env.default_location;
        let first = call(&f.env, "locations.list", json!({})).unwrap();
        assert_eq!(paths(&first), [home.to_string_lossy()]);
        assert_eq!(first["locations"][0]["default"], true);
        assert!(first["locations"][0]["free_space"].as_u64().unwrap() > 0);
        assert!(
            !f.root.join("home").exists(),
            "nothing made before a download"
        );
        let steam = mygs_store_steam::content::load(&f.env.steam_root).unwrap();
        assert_eq!(steam.default_library, home.join("Steam"));
        let epic = jobs::read(&f.env.epic_root.join("config.json"))
            .unwrap()
            .unwrap();
        assert_eq!(epic["downloadDirectory"], json!(home.join("Epic Games")));
        let reply = call(&f.env, "locations.add", json!({"path": a})).unwrap();
        assert_eq!(paths(&reply), [home.to_string_lossy(), a.to_string_lossy()]);
        let entry = &reply["locations"][1];
        assert_eq!(entry["default"], false);
        assert_eq!(entry["official"], false);
        assert!(entry["free_space"].as_u64().unwrap() > 0);
        assert!(a.join("Steam").is_dir() && a.join("Epic Games").is_dir());
        let official = reply["official"].as_array().unwrap();
        assert_eq!(official.len(), 1);
        assert_eq!(official[0]["path"], json!(library));
        assert!(official[0]["free_space"].as_u64().unwrap() > 0);
    }

    #[test]
    fn remove_is_refused_while_the_location_holds_an_install_of_any_source() {
        let mut f = fixture();
        f.env.sources.push(store("gog", "GOG"));
        f.env.sources.push(Source {
            kind: "launcher",
            ..store("recomp", "Recomps/recomp")
        });
        let (a, b, c) = (dir(&f.root, "a"), dir(&f.root, "b"), dir(&f.root, "c"));
        let (d, e) = (dir(&f.root, "d"), dir(&f.root, "e"));
        // What a refused build leaves holds nothing back.
        fs::create_dir_all(a.join("Recomps/recomp/game")).unwrap();
        for location in [&a, &b, &c, &d, &e] {
            call(&f.env, "locations.add", json!({"path": location})).unwrap();
        }
        file(&b.join("steam/steamapps/common/Game/game.bin"), 10);
        file(&c.join("Epic Games/Other/game.bin"), 10);
        file(&d.join("GOG/Game/game.bin"), 10);
        file(&e.join("Recomps/recomp/game.bin"), 10);
        for held in [&b, &c, &d, &e] {
            let error = call(&f.env, "locations.remove", json!({"path": held})).unwrap_err();
            assert!(error.to_string().contains("installed games"), "{error}");
        }
        // The default folder made on first use is the sixth.
        assert_eq!(
            paths(&call(&f.env, "locations.list", json!({})).unwrap()).len(),
            6
        );
        let after = call(&f.env, "locations.remove", json!({"path": a})).unwrap();
        assert_eq!(paths(&after).len(), 5);
        // Steam no longer lists the removed location's folder.
        let steam = mygs_store_steam::content::load(&f.env.steam_root).unwrap();
        assert!(!steam.library_directories.contains(&a.join("Steam")));
        assert!(steam.library_directories.contains(&b.join("Steam")));
    }

    #[test]
    fn set_default_syncs_steam_and_epic_and_creates_the_store_folders() {
        let f = fixture();
        let (a, b) = (dir(&f.root, "a"), dir(&f.root, "b"));
        call(&f.env, "locations.add", json!({"path": a})).unwrap();
        call(&f.env, "locations.add", json!({"path": b})).unwrap();
        let steam = mygs_store_steam::content::load(&f.env.steam_root).unwrap();
        assert_eq!(steam.default_library, f.env.default_location.join("Steam"));
        let reply = call(&f.env, "locations.set-default", json!({"path": b})).unwrap();
        let defaults: Vec<_> = reply["locations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["default"] == true)
            .map(|e| e["path"].clone())
            .collect();
        assert_eq!(defaults, [json!(b)]);
        let steam = mygs_store_steam::content::load(&f.env.steam_root).unwrap();
        assert_eq!(steam.default_library, b.join("Steam"));
        assert!(steam.library_directories.contains(&a.join("Steam")));
        assert!(steam.library_directories.contains(&b.join("Steam")));
        let epic = jobs::read(&f.env.epic_root.join("config.json"))
            .unwrap()
            .unwrap();
        assert_eq!(epic["downloadDirectory"], json!(b.join("Epic Games")));
        assert!(b.join("Steam").is_dir() && b.join("Epic Games").is_dir());
        assert!(
            call(
                &f.env,
                "locations.set-default",
                json!({"path": f.root.join("x")})
            )
            .is_err()
        );
    }

    fn steam_and_epic(env: &Env) -> (mygs_store_steam::content::Settings, Value) {
        (
            mygs_store_steam::content::load(&env.steam_root).unwrap(),
            jobs::read(&env.epic_root.join("config.json"))
                .unwrap()
                .unwrap(),
        )
    }

    #[test]
    fn a_source_folder_is_set_listed_synced_and_reset() {
        let mut f = fixture();
        f.env.sources.push(Source {
            id: "emu".into(),
            name: "Emu".into(),
            kind: "emulator",
            games_folder: "My Emu".into(),
        });
        let home = f.env.default_location.clone();
        let reply = call(&f.env, "locations.sources", json!({})).unwrap();
        let rows = reply["sources"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2]["id"], "emu");
        assert_eq!(rows[2]["kind"], "emulator");
        assert_eq!(rows[2]["games_folder"], "My Emu");
        assert_eq!(rows[2]["folder"], json!(home.join("My Emu")));
        assert_eq!(rows[2]["custom"], false);
        assert!(rows[2]["free_space"].as_u64().unwrap() > 0);

        let fast = dir(&f.root, "fast").join("steam games");
        let reply = call(
            &f.env,
            "locations.set-source",
            json!({"source": "steam", "path": fast}),
        )
        .unwrap();
        assert!(fast.is_dir());
        assert_eq!(reply["sources"][0]["folder"], json!(fast));
        assert_eq!(reply["sources"][0]["custom"], true);
        let (steam, _) = steam_and_epic(&f.env);
        assert_eq!(steam.default_library, fast);
        assert!(steam.library_directories.contains(&home.join("Steam")));
        let epic_folder = f.root.join("epic here");
        call(
            &f.env,
            "locations.set-source",
            json!({"source": "epic", "path": epic_folder}),
        )
        .unwrap();
        let (_, epic) = steam_and_epic(&f.env);
        assert_eq!(epic["downloadDirectory"], json!(epic_folder));
        // Another location as default does not move a custom folder.
        let b = dir(&f.root, "b");
        call(&f.env, "locations.add", json!({"path": b})).unwrap();
        call(&f.env, "locations.set-default", json!({"path": b})).unwrap();
        let (steam, epic) = steam_and_epic(&f.env);
        assert_eq!(steam.default_library, fast);
        assert_eq!(epic["downloadDirectory"], json!(epic_folder));

        // Reset: back to the default location, Steam keeps the custom folder listed.
        let reply = call(
            &f.env,
            "locations.set-source",
            json!({"source": "steam", "path": null}),
        )
        .unwrap();
        assert_eq!(reply["sources"][0]["custom"], false);
        assert_eq!(reply["sources"][0]["folder"], json!(b.join("Steam")));
        let (steam, _) = steam_and_epic(&f.env);
        assert_eq!(steam.default_library, b.join("Steam"));
        assert!(steam.library_directories.contains(&fast));
        call(&f.env, "locations.set-source", json!({"source": "epic"})).unwrap();
        let (_, epic) = steam_and_epic(&f.env);
        assert_eq!(epic["downloadDirectory"], json!(b.join("Epic Games")));
        let stored = Locations::load(&f.env.locations_file).unwrap().unwrap();
        assert!(stored.sources.is_empty());
    }

    #[test]
    fn set_source_refuses_relative_paths_links_and_unknown_sources() {
        let f = fixture();
        let real = dir(&f.root, "real");
        let link = f.root.join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        for (body, why) in [
            (
                json!({"source": "steam", "path": "relative/games"}),
                "absolute",
            ),
            (json!({"source": "steam", "path": link}), "link"),
            (
                json!({"source": "steam", "path": f.root.join("a/../b")}),
                "absolute",
            ),
            (json!({"source": "steam", "path": 3}), "path"),
            (json!({"source": "nope", "path": real}), "Unknown source"),
            (json!({"path": real}), "Unknown source"),
        ] {
            let error = call(&f.env, "locations.set-source", body.clone()).unwrap_err();
            assert!(format!("{error:#}").contains(why), "{body}: {error:#}");
        }
        assert!(!real.join("inside").exists());
        let stored = Locations::load(&f.env.locations_file).unwrap().unwrap();
        assert!(stored.sources.is_empty());
    }

    #[test]
    fn set_source_refuses_another_sources_folder_a_location_and_a_missing_parent() {
        let f = fixture();
        let home = f.env.default_location.clone();
        let mine = dir(&f.root, "mine");
        call(
            &f.env,
            "locations.set-source",
            json!({"source": "epic", "path": mine}),
        )
        .unwrap();
        for (source, path, why) in [
            ("epic", home.join("Steam"), "steam uses"),
            ("epic", home.join("Steam/inner"), "steam uses"),
            ("steam", mine.clone(), "epic uses"),
            ("steam", mine.join("inner"), "epic uses"),
            ("steam", f.root.clone(), "epic uses"),
            ("steam", home.clone(), "game location"),
            ("steam", f.root.join("gone/games"), "unavailable"),
        ] {
            let error = call(
                &f.env,
                "locations.set-source",
                json!({"source": source, "path": path}),
            )
            .unwrap_err();
            assert!(format!("{error:#}").contains(why), "{path:?}: {error:#}");
        }
        assert!(!f.root.join("gone").exists());
        let stored = Locations::load(&f.env.locations_file).unwrap().unwrap();
        assert_eq!(stored.sources.get("epic"), Some(&mine));
        assert_eq!(stored.sources.len(), 1);
        // A folder that only holds a location is refused too.
        let error = call(
            &f.env,
            "locations.set-source",
            json!({"source": "steam", "path": f.root.join("home")}),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("game location"), "{error:#}");
    }

    #[test]
    fn unknown_kinds_are_refused() {
        let f = fixture();
        assert!(call(&f.env, "locations.nope", json!({})).is_err());
        assert!(call(&f.env, "locations.add", json!({})).is_err());
    }
}
