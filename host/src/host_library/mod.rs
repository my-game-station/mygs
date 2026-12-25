//! In-process game library: Steam (from `Kyty.ini`), Epic, local games, installed extensions
//! and the games of the host's other stores (`Store::library`), served as `/mygs/v1/library`
//! and `/mygs/v1/art/<id>/<kind>`.
//!
//! `myhost host` owns this library; the capture worker asks it over `api.sock`.
//!
//! - `ini`: `Kyty.ini` value parsing.
//! - `files`: fd-safe file reads and the art cache layouts.
//! - `cover_source`: a cover by name from Steam's public store data, and its cache.
//! - `extension`: one supervised extension and its last good list.
//! - `routes`: JSON shaping and request routing.
//! - `source`: the `LibrarySource` trait and its two implementations.
//! - `launch`: in-process launch resolution (Steam recipes, Epic runner JSON, extension `launch.plan`).
//! - `games`: the per-game `/mygs/v1/games/<id>/...` routes through the adapter.
//! - `profiles`: the per-device profile store `clients/<uuid>/...`.
//! - `player_settings`: the device's player settings and the paired settings route.
//! - `controller_profiles`: controller mapping profiles in that store.
//! - `marks`: the owner's favorite and hidden games, and their route.
//! - `new_games`: the games with a "New" mark, and the seen route.
//! - `play_record`: sessions, play time, last played, status, rating and screenshots.
//! - `page`: the served page of a game or an extension (protocol 2).
mod actions;
mod changes;
mod controller_profiles;
pub(crate) mod cover_source;
pub mod desktop;
mod extension;
pub(crate) mod extension_environments;
pub(crate) mod files;
pub(crate) mod game_builds;
pub(crate) mod game_inputs;
pub(crate) mod game_profiles;
pub(crate) mod game_versions;
mod games;
pub(crate) mod ini;
mod launch;
mod launcher_entry;
mod live_settings;
mod logos;
mod marks;
mod new_games;
mod page;
pub(crate) mod page_jobs;
mod page_shared;
pub mod play_record;
pub(crate) mod setup_plan;
pub(crate) use live_settings::decorate_live_page;
#[cfg(test)]
pub(crate) use live_settings::prepare_live_page;
mod listing;
mod page_standard;
mod page_store;
mod player_settings;
mod profiles;
mod recomp_mark;
mod recomp_saves;
mod routes;
mod seen;
mod source;
mod store_launch;
mod tile;
mod title;
pub(crate) mod title_key;

pub use actions::{Refusal, base64, valid_key};
pub use changes::ChangeFeed;
pub use controller_profiles::{ControllerProfiles, Scope};
pub use cover_source::{CoverCache, Lookup, Outcome, fetch_cover, name_key, pick, searchable};
pub use extension::machine_paths;
pub(crate) use files::fetch_source_image;
pub use files::local_owner;
pub use games::{GameRequest, library_route};
pub use ini::launcher_values;
pub use launch::{LaunchCheck, route_check, steam_progress_facts};
pub(crate) use launch::{compat_command, missing_pin};
pub use launcher_entry::launcher_game_id;
pub(crate) use page::PageOperation;
pub use page::{PageOf, PageWrite, Viewer};
pub(crate) use page::{PageTarget, create_writable};
pub(crate) use page_jobs::PlannedJob;
pub use profiles::{
    device_screen, read_game_values, remember_device_screen, touch_client, update_game_values,
};
pub(crate) use routes::IdentityParts;
pub use routes::{ArtSource, Routed};
pub use source::{DaemonLibrary, InProcessLibrary, LibrarySource};

use crate::GameInfo;
use anyhow::Context;
use extension::Extension;
use mss_transport::feature::{FeatureReplyHeader, FeatureResponse};
use mygs_extension::adapter::AdapterSpec;
use mygs_extension::install::{Curl, Installer};
use mygs_extension::manifest::safe_relative;
use mygs_extension::protocol::Roots;
use mygs_extension::supervisor::{Supervisor, Timeouts};
use mygs_library::{LibraryGame, local, sha256_hex};
use mygs_store_contract::{InstallState, StoreGame};
use mygs_store_epic::{EpicGame, discover_cached_library};
use mygs_store_steam::steam;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// One store's games for the catalogue, as `Store::library` answered them.
#[derive(Clone, Debug)]
pub struct StoreLibrary {
    pub store: String,
    /// The library `source` of the store's games.
    pub source: String,
    pub games: Result<Vec<StoreGame>, String>,
    /// The host lists this store's games from its own older catalogue: only their pending
    /// updates are read from here.
    pub legacy: bool,
    /// A built-in store the owner has not added: it lists no games, and its older
    /// catalogue is not read either.
    pub dormant: bool,
}

/// Reads the games of every store the catalogue takes from `Store::library` (the host's
/// store registry). Called on the blocking pool during a reload.
pub type StoreCatalogue = Arc<dyn Fn() -> Vec<StoreLibrary> + Send + Sync>;

/// The readiness reason of an installed game of a store the host cannot launch yet.
pub const STORE_LAUNCH_UNAVAILABLE: &str = "Playing from MyGS is not available for this store yet";

/// Where the library is read from.
#[derive(Clone, Debug)]
pub struct LibraryInputs {
    pub launcher_ini: PathBuf,
    pub local_games: PathBuf,
    pub extensions: PathBuf,
    /// Explicit data root keeps library scans independent of the process environment.
    pub data_home: PathBuf,
}

impl LibraryInputs {
    /// `./Kyty.ini` when it exists (the daemon's rule), else the installed launcher's
    /// `~/.config/kytyps5/Kyty.ini` when it exists, else `~/.config/KytyPS5/Kyty.ini`.
    pub fn from_home() -> Self {
        let dirs = mygs_library::home::get();
        let home = dirs.home.clone().unwrap_or_default();
        let config = dirs.config.clone().unwrap_or_else(|| home.join(".config"));
        Self {
            launcher_ini: launcher_ini(&home, std::env::current_dir().ok().as_deref()),
            local_games: mygs_library::layout::config(&config).join("local-games.json"),
            extensions: mygs_library::layout::data(&home.join(".local/share")).join("extensions"),
            data_home: dirs
                .data
                .clone()
                .unwrap_or_else(|| home.join(".local/share")),
        }
    }

    pub fn managed_steam_library(&self) -> PathBuf {
        steam::managed_library(&self.data_home)
    }

    /// The Epic source lives beside the owner's local library. Deriving it here also
    /// keeps fixture scans isolated from the owner's account and cache.
    pub(crate) fn steam_root(&self) -> PathBuf {
        self.local_games
            .parent()
            .unwrap_or_else(|| Path::new("."))
            // The catalogue reads Steam's and Epic's own caches.
            .join("steam")
    }
    /// The game information switches, `~/.config/mygs/metadata.json`.
    pub fn metadata_settings(&self) -> PathBuf {
        crate::metadata::settings::path(self.local_games.parent().unwrap_or_else(|| Path::new(".")))
    }

    /// What games were matched to, `~/.config/mygs/game-identity.json`.
    pub fn identity_store(&self) -> PathBuf {
        let config = self.local_games.parent().unwrap_or_else(|| Path::new("."));
        crate::metadata::identity::path(config)
    }

    /// The cover-by-name cache, `~/.config/mygs/art/`.
    pub fn cover_cache(&self) -> PathBuf {
        self.local_games
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("art")
    }

    /// `~/.config/mygs`: the game settings (`compatibility-games.json`) and the stores' root.
    pub(crate) fn config_root(&self) -> PathBuf {
        self.local_games
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf()
    }

    fn epic_root(&self) -> PathBuf {
        self.local_games
            .parent()
            .unwrap_or_else(|| Path::new("."))
            // The catalogue reads Steam's and Epic's own caches.
            .join("epic")
    }
}

fn launcher_ini(home: &Path, cwd: Option<&Path>) -> PathBuf {
    // The app starts myhost from its own folder, so the daemon's `./Kyty.ini` rule alone
    // would miss the live launcher settings (Steam roots and recipes).
    cwd.map(|d| d.join("Kyty.ini"))
        .into_iter()
        .chain([home.join(".config/kytyps5/Kyty.ini")])
        .find(|p| p.is_file())
        .unwrap_or_else(|| home.join(".config/KytyPS5/Kyty.ini"))
}

#[cfg(test)]
mod launcher_ini_tests {
    #[test]
    fn cwd_then_installed_launcher_then_default() {
        let home = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let (h, c) = (home.path(), cwd.path());
        assert_eq!(
            super::launcher_ini(h, Some(c)),
            h.join(".config/KytyPS5/Kyty.ini")
        );
        std::fs::create_dir_all(h.join(".config/kytyps5")).unwrap();
        std::fs::write(h.join(".config/kytyps5/Kyty.ini"), "").unwrap();
        assert_eq!(
            super::launcher_ini(h, Some(c)),
            h.join(".config/kytyps5/Kyty.ini")
        );
        std::fs::write(c.join("Kyty.ini"), "").unwrap();
        assert_eq!(super::launcher_ini(h, Some(c)), c.join("Kyty.ini"));
    }
}

/// Which game owns the host. `game` is the `/mygs/v1` id.
#[derive(Clone, Debug, Default)]
pub struct RunState {
    pub game: Option<String>,
    pub local: bool,
    pub pc_busy: bool,
    /// The client that owns the running game's session-runtime reservation, when one exists.
    pub owner: Option<String>,
    /// The asking device gets the Desktop entry (`hosting.desktop_streaming` is on).
    pub desktop: bool,
    /// A Close is tearing `game` down: the library lists it as not running already.
    pub closing: bool,
}

/// One route reply (header fields of the daemon's api.sock reply plus body).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    pub etag: Option<String>,
}

impl Reply {
    fn json(status: u16, v: &Value) -> Self {
        Self {
            status,
            content_type: "application/json".into(),
            body: v.to_string().into_bytes(),
            etag: None,
        }
    }
    fn error(status: u16, code: &str) -> Self {
        Self::json(status, &json!({"error": code}))
    }
    /// A body-hash ETag, and a 304 with no body when the client already has this body.
    fn tagged(mut self, if_none_match: Option<&str>) -> Self {
        use sha2::Digest;
        let etag: String = sha2::Sha256::digest(&self.body)
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        if if_none_match == Some(etag.as_str()) {
            self.status = 304;
            self.body.clear();
        }
        self.etag = Some(etag);
        self
    }
    pub fn into_feature(self, request_id: u64) -> FeatureResponse {
        FeatureResponse {
            header: FeatureReplyHeader {
                request_id,
                status: self.status,
                content_type: self.content_type,
                length: self.body.len() as u32,
                etag: self.etag,
            },
            body: self.body,
        }
    }
}

#[derive(Clone, Debug)]
enum Art {
    None,
    /// `assets`: the art the app record names; `None` when no record was read (then the
    /// fixed cache file names are used, as before).
    Steam {
        app: String,
        assets: Option<mygs_store_steam::LibraryAssets>,
    },
    Epic {
        root: PathBuf,
        app: String,
        url: Option<String>,
    },
    Files {
        icon: Vec<PathBuf>,
        background: Vec<PathBuf>,
        /// The game's own background files only (`background` then falls back to the
        /// cover).
        own_background: Vec<PathBuf>,
        /// The `cover` kind's candidates: the cover file, then the icon file.
        cover: Vec<PathBuf>,
        roots: Roots,
        /// The pictures of a recomp's source entry, which come before its files.
        listed: Option<Box<WebArt>>,
    },
    /// A store game's artwork: its HTTPS URLs, downloaded under `root` by `key`.
    Store(WebArt),
}

/// Artwork named by HTTPS URLs, downloaded under `root` by `key`.
#[derive(Clone, Debug)]
struct WebArt {
    root: PathBuf,
    key: String,
    artwork: mygs_store_contract::Artwork,
}

impl Art {
    fn web(&self) -> Option<&WebArt> {
        match self {
            Art::Store(web) => Some(web),
            Art::Files { listed, .. } => listed.as_deref(),
            _ => None,
        }
    }
}

/// What an extension game served in the PS5 shape reports.
#[derive(Clone, Debug)]
struct Ps5 {
    title_id: String,
    version: String,
    /// The adapter's `cheats` badge: a cheat file exists for the game.
    has_cheats: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    game: LibraryGame,
    /// `/mygs/v1` id: bare 64-hex for PS5 and Steam/local ids, SHA-256 of the MyGS id otherwise.
    game_id: String,
    ps5: Option<Ps5>,
    art: Art,
}

impl Entry {
    /// The owning extension's id; `None` for Steam and local games.
    pub(crate) fn extension(&self) -> Option<&str> {
        matches!(self.art, Art::Files { .. }).then_some(self.game.source.as_str())
    }
}

/// `(id, version folder, data folder, adapter program, manifest, manifest facts,
/// environment roots by key, recomp game install and data folders, scan failure)`
type ScannedExtension = (
    String,
    PathBuf,
    PathBuf,
    PathBuf,
    mygs_extension::manifest::Manifest,
    extension::Meta,
    BTreeMap<String, PathBuf>,
    Option<(PathBuf, PathBuf)>,
    Option<String>,
);

/// What the blocking part of a reload read: Kyty.ini, Steam, local games, installed extensions.
struct Scan {
    steam_roots: Vec<PathBuf>,
    /// Steam's own reported play time, `(game id, secs)`, for the play record's seed.
    steam_playtime: Vec<(String, u64)>,
    steam: Vec<steam::SteamGame>,
    steam_owned: Vec<mygs_store_steam::OwnedGame>,
    /// Apps MyGS has a Steam copy of in any state.
    steam_mygs_copies: BTreeSet<String>,
    /// The art each Steam app's record names, by app id (scanned and owned apps).
    steam_assets: BTreeMap<String, mygs_store_steam::LibraryAssets>,
    epic: Result<Vec<EpicGame>, String>,
    local: Result<Vec<local::LocalGame>, String>,
    extensions: Vec<ScannedExtension>,
    /// The games of the stores read through `Store::library`; `None` keeps the last good ones.
    stores: Option<Vec<StoreLibrary>>,
}

/// `scan` on the blocking pool. A scan that panics runs again without the stores, which keep
/// their last good lists.
async fn scan_blocking(inputs: LibraryInputs, stores: Option<StoreCatalogue>) -> Scan {
    let fallback = inputs.clone();
    tokio::task::spawn_blocking(move || scan(&inputs, stores.as_ref()))
        .await
        .unwrap_or_else(|_| scan(&fallback, None))
}

fn scan_installer_log(line: &str) {
    mygs_library::log::line("host", line);
}

/// All of a reload's file IO and store reads (no adapter calls).
fn scan(inputs: &LibraryInputs, stores: Option<&StoreCatalogue>) -> Scan {
    let stores = stores.map(|catalogue| catalogue());
    // A built-in store the owner has not added is left out of the catalogue, and its
    // older caches are not read either.
    let added = |id: &str| {
        !stores
            .iter()
            .flatten()
            .any(|store| store.store == id && store.dormant)
    };
    let ini = ini::read_ini(&inputs.launcher_ini);
    let mut roots: Vec<PathBuf> = launcher_values(&ini, "steam_roots")
        .into_iter()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    if roots.is_empty() {
        roots = steam::default_roots();
    }
    let managed = inputs.managed_steam_library();
    if !roots.contains(&managed) {
        roots.insert(0, managed);
    }
    // A QSettings list of more than one item reads as an empty string.
    let recipes = match launcher_values(&ini, "steam_recipes").as_slice() {
        [one] => steam::read_recipes(Path::new(one)),
        _ => Default::default(),
    };
    let steam_owned = if added(crate::resolver::STEAM_STORE) {
        mygs_store_steam::discover_cached_library(&inputs.steam_root())
            .unwrap_or_default()
            .games
    } else {
        vec![]
    };
    // Unreadable MyGS records leave the set empty; the store's uninstall plan refuses then.
    let steam_mygs_copies = if added(crate::resolver::STEAM_STORE) {
        mygs_store_steam::installation::mygs_copies(&inputs.steam_root()).unwrap_or_default()
    } else {
        BTreeSet::new()
    };
    let compatibility_root = inputs
        .local_games
        .parent()
        .unwrap_or_else(|| Path::new("."));
    let mut steam = if added(crate::resolver::STEAM_STORE) {
        steam::discover_library(
            &roots,
            &recipes,
            &steam_owned,
            compatibility_root,
            &inputs.steam_root(),
        )
    } else {
        vec![]
    };
    // No dead end: a game that can only play through the missing Steam app says so.
    let core_steam_clients = mygs_store_steam::standalone::RuntimeConfig::from_env()
        .map(|config| mygs_store_steam::standalone::package::steam_client_versions(&config.root))
        .unwrap_or_default();
    mygs_store_steam::capabilities::mark_steam_app_needed(
        &inputs.steam_root(),
        &mut steam,
        &core_steam_clients,
        mygs_store_steam::policy::installed_command().is_some()
            || mygs_store_steam::client::running(),
    );
    // The standalone Steam core keeps its appinfo alongside the runtime, separate
    // from both the managed games and the official client's caches.
    let mut art_roots = roots.clone();
    if let Ok(runtime) =
        mygs_store_steam::standalone::RuntimeConfig::runtime_root(&inputs.data_home)
        && !art_roots.contains(&runtime)
    {
        art_roots.push(runtime);
    }
    let steam_assets = steam_library_assets(
        &art_roots,
        steam
            .iter()
            .map(|game| game.app_id.as_str())
            .chain(steam_owned.iter().map(|owned| owned.app_id.as_str())),
    );
    let epic = if added(crate::resolver::EPIC_STORE) {
        discover_cached_library(&inputs.epic_root())
            .map(|library| library.games)
            .map_err(|e| format!("{e:#}"))
    } else {
        Ok(vec![])
    };
    let local = local::load(&inputs.local_games).map_err(|e| format!("{e:#}"));
    let mut installer = Installer::github(inputs.extensions.clone(), Curl);
    installer.log = Some(scan_installer_log);
    let mut names: Vec<String> = std::fs::read_dir(&inputs.extensions)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    let environments = mygs_runners::EnvironmentStore::new(
        inputs.config_root(),
        mygs_library::layout::data(&inputs.data_home),
    );
    let mut listed = None;
    let mut extensions = Vec::new();
    for id in names.into_iter().filter(|n| !n.starts_with('.')) {
        if let Err(e) = installer.finish_pending_update(&id) {
            mygs_library::log::line(
                "host",
                &format!("myhost: extension {id}: update recovery: {e:#}"),
            );
            continue;
        }
        // `current` also refuses a manifest whose id differs from the folder name.
        let (manifest, dir) = match installer.current(&id) {
            Ok(Some(current)) => current,
            Ok(None) => continue,
            Err(e) => {
                mygs_library::log::line("host", &format!("myhost: extension {id}: {e:#}"));
                continue;
            }
        };
        let unknown = manifest.unknown_keys();
        if !unknown.is_empty() {
            mygs_library::log::line(
                "host",
                &format!("myhost: extension {id}: unknown manifest keys {unknown:?}"),
            );
        }
        let adapter = if manifest.recomp {
            Ok(PathBuf::new())
        } else {
            safe_relative(&manifest.adapter)
        };
        match adapter {
            Ok(rel) => {
                let program = if manifest.recomp {
                    PathBuf::new()
                } else {
                    dir.join(rel)
                };
                let data = installer.data_dir(&id);
                let mut scan_failure = None;
                if manifest.recomp
                    && let Err(e) = installer.ensure_data_dir(&id)
                {
                    let reason = format!("{e:#}");
                    mygs_library::log::line(
                        "host",
                        &format!("myhost: extension {id}: data folder: {reason}"),
                    );
                    scan_failure = Some(reason);
                }
                let source = installer.source(&id);
                let roles = manifest
                    .roles()
                    .iter()
                    .filter_map(|r| serde_json::to_value(r).ok()?.as_str().map(str::to_owned))
                    .collect();
                let listing = manifest
                    .recomp
                    .then(|| {
                        let listed = listed.get_or_insert_with(|| {
                            crate::host_daemon::extension_sources::installed_entries(
                                &mygs_library::layout::data(&inputs.data_home),
                            )
                        });
                        listing::of(
                            &inputs.extensions.join(&id),
                            &id,
                            source.as_ref().map(|s| s.url.as_str()),
                            listed,
                        )
                    })
                    .flatten();
                let icon = listing.as_ref().and_then(|entry| entry.icon.clone());
                let meta = extension::Meta {
                    listing,
                    name: manifest.name.clone(),
                    version: manifest.version.clone(),
                    license: manifest.license.clone(),
                    source_url: source.as_ref().map(|s| s.url.clone()),
                    method: source.map(|s| s.method).filter(|m| !m.is_empty()),
                    previous_version: installer.previous(&id),
                    prerelease: installer.prerelease(&id),
                    update: installer.update_info(&id),
                    disabled: installer.is_disabled(&id),
                    update_required: !manifest.usable(),
                    protocol: manifest.protocol,
                    roles,
                    disabled_games: installer.disabled_games(&id),
                    page_cache: extension::read_page_cache(
                        &data,
                        &manifest.version,
                        manifest.protocol,
                    ),
                    recomp: manifest.recomp,
                    badge: if manifest.recomp {
                        recomp_mark::of(&inputs.extensions.join(&id), &id, icon.as_deref())
                    } else {
                        extension::icon_key(&id, &dir, &manifest.assets.badge)
                            .map(|key| (key, manifest.assets.badge.clone()))
                    },
                };
                let recomp_roots = if manifest.recomp {
                    let Some((install, data)) = mygs_extension::install::recomp_stored_roots(&dir)
                    else {
                        mygs_library::log::line(
                            "host",
                            &format!("myhost: extension {id}: the game folders are missing"),
                        );
                        continue;
                    };
                    let present = |path: &Path| {
                        std::fs::symlink_metadata(path)
                            .is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
                    };
                    if !present(&install) || !present(&data) {
                        mygs_library::log::line(
                            "host",
                            &format!("myhost: extension {id}: the game folders are missing"),
                        );
                        continue;
                    }
                    Some((install, data))
                } else {
                    None
                };
                // A failure starts the adapter without its environments; the next scan tries again.
                let roots = if manifest.environments.is_empty() {
                    BTreeMap::new()
                } else {
                    extension_environments::ensure(
                        &environments,
                        &id,
                        &manifest.name,
                        &manifest.environments,
                    )
                    .unwrap_or_else(|e| {
                        mygs_library::log::line(
                            "host",
                            &format!("myhost: extension {id}: environments: {e:#}"),
                        );
                        BTreeMap::new()
                    })
                };
                extensions.push((
                    id,
                    dir,
                    data,
                    program,
                    manifest,
                    meta,
                    roots,
                    recomp_roots,
                    scan_failure,
                ));
            }
            Err(e) => mygs_library::log::line("host", &format!("myhost: extension {id}: {e:#}")),
        }
    }
    let minutes = mygs_store_steam::playtime::reported_minutes(&roots);
    let steam_playtime = steam
        .iter()
        .filter_map(|game| Some((game.id.clone(), minutes.get(&game.app_id)? * 60)))
        .collect();
    Scan {
        steam_playtime,
        steam_roots: art_roots,
        steam,
        steam_owned,
        steam_mygs_copies,
        steam_assets,
        epic,
        local,
        extensions,
        stores,
    }
}

/// The art the app records name, one `library_assets` pass per Steam root. A root whose
/// record names art wins over one that knows the app without art. An app no root has a
/// record for is left out (a stale or missing client cache, common when MyGS runs Steam
/// standalone): its art keeps the fixed file names, as before records were read.
fn steam_library_assets<'a>(
    roots: &[PathBuf],
    apps: impl IntoIterator<Item = &'a str>,
) -> BTreeMap<String, mygs_store_steam::LibraryAssets> {
    let apps: BTreeSet<u32> = apps
        .into_iter()
        .filter_map(|app| app.parse().ok())
        .filter(|app| *app != 0)
        .collect();
    let mut out = steam_assets_of(roots, &apps);
    // The full games named by apps without a capsule of their own (demos, test servers),
    // so their art can stand in.
    let parents: BTreeSet<u32> = out
        .values()
        .filter(|assets| assets.capsule.is_none())
        .filter_map(|assets| assets.parent)
        .filter(|parent| !out.contains_key(&parent.to_string()))
        .collect();
    if !parents.is_empty() {
        out.extend(steam_assets_of(roots, &parents));
    }
    out
}

fn steam_assets_of(
    roots: &[PathBuf],
    apps: &BTreeSet<u32>,
) -> BTreeMap<String, mygs_store_steam::LibraryAssets> {
    let mut seen = BTreeSet::new();
    let mut out: BTreeMap<String, mygs_store_steam::LibraryAssets> = BTreeMap::new();
    for root in roots {
        if !root.canonicalize().is_ok_and(|path| seen.insert(path)) {
            continue;
        }
        for (app, assets) in mygs_store_steam::library_assets(root, apps) {
            let slot = out.entry(app.to_string()).or_default();
            if *slot == Default::default() {
                *slot = assets;
            }
        }
    }
    out
}

fn drop_cached_page(ext: &mut Extension, game: Option<&str>) {
    ext.page_epoch += 1;
    match game {
        Some(game) => {
            ext.pages.remove(game);
        }
        None => {
            ext.page = None;
        }
    }
}

pub struct HostLibrary {
    reload_gate: std::sync::Arc<tokio::sync::Mutex<()>>,
    inputs: LibraryInputs,
    timeouts: Timeouts,
    /// Answers adapters' calls to the host; given to every supervisor started.
    host_calls: Arc<dyn mygs_extension::adapter::HostCalls>,
    /// This host's device facts, computed once at start (`host_daemon::device_facts`).
    device: Option<mygs_extension::protocol3::DeviceFacts>,
    steam_roots: Vec<PathBuf>,
    steam: Vec<steam::SteamGame>,
    steam_owned: Vec<mygs_store_steam::OwnedGame>,
    steam_mygs_copies: BTreeSet<String>,
    steam_assets: BTreeMap<String, mygs_store_steam::LibraryAssets>,
    epic: Vec<EpicGame>,
    local: Vec<local::LocalGame>,
    extensions: BTreeMap<String, Extension>,
    /// The last authenticated streaming choice and resolved route for each client.
    /// Reads the other stores' games; `None` until the host registered its stores.
    store_catalogue: Option<StoreCatalogue>,
    /// The host's stores: a built-in store that declares launch plays through the contract.
    store_registry: Option<Arc<crate::host_daemon::store_registry::StoreRegistry>>,
    /// The daemon's job registry, absent on standalone libraries.
    page_jobs: Option<Arc<crate::operations::transfers::Registry>>,
    /// The other stores' last good games, by library `source`.
    store_games: BTreeMap<String, Vec<StoreGame>>,
    /// Contract metadata for stores still displayed by the older catalogue.
    legacy_controllers: BTreeMap<String, BTreeMap<String, mygs_store_contract::Controllers>>,
    /// Every store's games with an update pending (`InstallState::UpdateAvailable`), by
    /// library `source` and store id.
    store_updates: BTreeSet<(String, String)>,
    entries: Vec<Entry>,
    /// `/mygs/v1` ids of the games of disabled extensions (known from before they were disabled).
    disabled_games: BTreeSet<String>,
    /// Newer versions the update checks found, by `/mygs/v1` id (`game_versions`).
    updates: BTreeMap<String, String>,
    /// Completed reloads.
    loads: u64,
    /// Fetch covers by name in the background after each scan (the host turns it on).
    cover_fetch: bool,
    quiet: Option<tokio::sync::watch::Receiver<bool>>,
    cover_deferred: Option<bool>,
    /// The running (or last) cover-by-name worker.
    cover_worker: Option<CoverWorker>,
    /// The cover route may serve covers found by name: the owner's `steam-store` switch,
    /// read when a pass starts (every scan and every switch change).
    name_covers: bool,
    /// The library route may carry what IGDB matched: the owner's `igdb` switch (clearing
    /// a key turns it off), read with `name_covers`. Stored matches stay on disk.
    identity_on: bool,
    /// The art routes may serve SteamGridDB's images: its switch, read the same way.
    sgdb_on: bool,
    /// The owner's order of the sources, read the same way: the art routes try the
    /// sources' images (and the cover found by name) in it.
    source_order: Vec<&'static str>,
    /// What each game was matched to: loaded once, updated by the worker, read by the
    /// library route (never the file per request).
    identity: Arc<crate::metadata::identity::IdentityStore>,
    /// Online matching for the worker's pass; `None` until the host sets it up.
    matching: Option<crate::metadata::Matching>,
    /// Which games the passes went through, so a reload's pass takes only new or changed
    /// games instead of starting over.
    pass_book: Arc<std::sync::Mutex<PassBook>>,
    /// What changed for the app (`library.changed`, `art.ready`).
    changes: Arc<ChangeFeed>,
    recomp_marks: Arc<recomp_mark::Marks>,
    /// The snapshot's fingerprint, to tell a reload that changed the catalogue.
    snapshot: Option<u64>,
    /// The owner's favorite and hidden games; the library route carries them.
    marks: Arc<marks::Marks>,
    /// The games with a "New" mark; the library route carries them.
    new_games: Arc<new_games::NewGames>,
    /// The record of play; the library route carries each game's `last_played`.
    play: Arc<play_record::PlayRecord>,
}

/// The games the background passes went through: a reload's pass takes only games that
/// are new or changed since, new ones first. A full pass (the first scan, a game
/// information setting change, or a day on) starts the book again.
#[derive(Default)]
struct PassBook {
    /// Games a pass went through without its requests ending early, by their fingerprint.
    done: std::collections::HashMap<String, u64>,
    /// Games a pass will go through (queued or running), by their fingerprint.
    queued: std::collections::HashMap<String, u64>,
    /// When the last full pass started; a full pass runs again a day later.
    full_at: Option<std::time::Instant>,
    /// Moves with each full pass, so an older pass's late reports are ignored.
    generation: u64,
}

impl PassBook {
    /// The games (`(id, fingerprint)`, by index) a new pass goes through, now queued, with
    /// the book's generation and whether the pass is full. A full pass (asked, the first,
    /// or a day after the last) takes every game; otherwise the games that are new, then
    /// those changed, leaving out the ones a pass went through or will go through as they
    /// are now.
    fn choose(&mut self, games: &[(String, u64)], full: bool) -> (Vec<usize>, u64, bool) {
        let full = full
            || self
                .full_at
                .is_none_or(|at| at.elapsed() >= FULL_PASS_EVERY);
        let chosen: Vec<usize> = if full {
            self.done.clear();
            self.queued.clear();
            self.generation += 1;
            self.full_at = Some(std::time::Instant::now());
            (0..games.len()).collect()
        } else {
            let waiting = |(id, mark): &(String, u64)| {
                self.done.get(id) != Some(mark) && self.queued.get(id) != Some(mark)
            };
            let new = (0..games.len())
                .filter(|&i| !self.done.contains_key(&games[i].0) && waiting(&games[i]));
            let changed = (0..games.len())
                .filter(|&i| self.done.contains_key(&games[i].0) && waiting(&games[i]));
            new.chain(changed).collect()
        };
        for &index in &chosen {
            let (id, mark) = &games[index];
            self.queued.insert(id.clone(), *mark);
        }
        (chosen, self.generation, full)
    }
}

/// A full pass at least this often, so due records (IGDB, SteamGridDB, a day's misses)
/// are looked at again even when no game changed.
const FULL_PASS_EVERY: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// What one pass reports to: per candidate, the game's `/mygs/v1` id and fingerprint.
struct PassPlan {
    games: Vec<(String, u64)>,
    book: Arc<std::sync::Mutex<PassBook>>,
    generation: u64,
    feed: Arc<ChangeFeed>,
    /// Games left out because an earlier pass went through them unchanged.
    settled: usize,
}

impl PassPlan {
    /// A plan that reports nowhere (tests of the pass itself).
    #[cfg(test)]
    fn detached() -> Self {
        Self {
            games: Vec::new(),
            book: Default::default(),
            generation: 0,
            feed: Default::default(),
            settled: 0,
        }
    }

    fn book(&self) -> std::sync::MutexGuard<'_, PassBook> {
        self.book.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The game at `index` is through: remembered when its requests ran to the end
    /// (`healthy`), otherwise left for the next reload's pass.
    fn settle(&self, index: usize, healthy: bool) {
        let Some((id, mark)) = self.games.get(index) else {
            return;
        };
        let mut book = self.book();
        if book.generation != self.generation {
            return;
        }
        if book.queued.get(id) == Some(mark) {
            book.queued.remove(id);
        }
        if healthy {
            book.done.insert(id.clone(), *mark);
        }
    }

    /// The pass ended: the games it did not reach are left for the next reload's pass.
    fn release(&self) {
        let mut book = self.book();
        if book.generation != self.generation {
            return;
        }
        for (id, mark) in &self.games {
            if book.queued.get(id) == Some(mark) {
                book.queued.remove(id);
            }
        }
    }
}

/// The items at `chosen`'s indexes, in `chosen`'s order.
fn take_chosen<T>(items: Vec<T>, chosen: &[usize]) -> Vec<T> {
    let mut items: Vec<Option<T>> = items.into_iter().map(Some).collect();
    chosen
        .iter()
        .filter_map(|&index| items.get_mut(index)?.take())
        .collect()
}

/// A game's fingerprint for the pass book: what its pass steps read (name, art, match).
fn game_mark(entry: &Entry, variant: &crate::metadata::igdb::Variant) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    format!("{}\0{:?}\0{:?}", entry.game.name, entry.art, variant).hash(&mut hasher);
    hasher.finish()
}

/// The matching a pass runs, one game before its cover step.
struct MatchJob {
    matching: crate::metadata::Matching,
    /// One per cover candidate, in the same order.
    variants: Vec<crate::metadata::igdb::Variant>,
    /// Each game's logo from its source entry, in the same order.
    listed_logos: Vec<Option<String>>,
    /// Each game's own background (without fallbacks), checked on disk in the worker.
    backgrounds: Vec<Option<routes::ArtSource>>,
    store: Arc<crate::metadata::identity::IdentityStore>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    /// The Steam roots whose client cache holds logos.
    steam_roots: Vec<PathBuf>,
    steam_assets: BTreeMap<String, mygs_store_steam::LibraryAssets>,
    /// Every game in the library, not only this pass's: records of games no longer listed
    /// are dropped when the pass ends.
    present: BTreeSet<String>,
}

/// One background pass that fills the cover-by-name cache.
struct CoverWorker {
    /// This pass's stop, with those of the passes it waits for that still run.
    stops: Vec<Arc<std::sync::atomic::AtomicBool>>,
    thread: std::thread::JoinHandle<()>,
}

/// Consecutive transient failures (a network error, a timeout, a 403) after which a pass
/// ends. A cover that is not there or cannot be used is not one.
const COVER_FAILURE_LIMIT: u32 = 3;

/// The worker's pass, one game at a time. A game is skipped at once, without a request
/// or a wait, when its own cover is on disk (read from file headers only) or the cache
/// already knows its name (`Hit` or `Miss`). Otherwise the game's own remote cover (an
/// owned Steam app's CDN capsule, an Epic image) is downloaded first, then a cover is
/// searched by name. Only real requests are throttled (2 a second). It owns its snapshot
/// and never takes the library lock. It waits for the previous pass first, so two never
/// run at once, and ends early on `stop`, on HTTP 429 or 5xx, or after
/// `COVER_FAILURE_LIMIT` network failures in a row (the next scan starts again).
///
/// The search by name uses Steam's public store data, so it runs only while the owner's
/// `steam-store` switch (`metadata.json`) is on; a game's own remote cover always does.
///
/// Matching (`job`, IGDB while its switch is on) runs per game just before that game's
/// cover step, with its own throttle and back-off: it ending early (a refused key, 429 or
/// 5xx, failures) does not end the covers, and covers ending early do not end matching.
/// Its matches are written once, when the pass ends.
#[allow(clippy::too_many_arguments)]
fn cover_pass(
    candidates: Vec<(String, routes::ArtSource)>,
    cache: cover_source::CoverCache,
    stop: &std::sync::atomic::AtomicBool,
    previous: Option<std::thread::JoinHandle<()>>,
    settings: PathBuf,
    job: Option<MatchJob>,
    files: Vec<(usize, routes::ArtSource)>,
    plan: PassPlan,
) {
    use std::cell::{Cell, RefCell};
    if let Some(previous) = previous {
        let _ = previous.join();
    }
    let started = std::time::Instant::now();
    let games = candidates.len();
    // Per game: the kinds of art it took in this pass, told to the app as each game ends.
    let found: RefCell<BTreeMap<usize, BTreeSet<&'static str>>> = RefCell::default();
    let mut got = BTreeSet::new();
    let healthy = Cell::new(true);
    let mut run = job.as_ref().and_then(|job| {
        job.matching
            .start(&job.store, &job.stop, job.variants.len())
    });
    let matching = run.is_some();
    let variants = job.as_ref().map_or(&[][..], |job| &job.variants[..]);
    let backgrounds = job.as_ref().map_or(&[][..], |job| &job.backgrounds[..]);
    let mut downloads = Downloads::default();
    let switches = crate::metadata::settings::Settings::load(&settings);
    let by_name = switches.enabled(crate::metadata::STEAM_STORE);
    let order = switches.order();
    // Wikidata is asked for every game that needs a logo at once, in batches.
    let wikidata_fetch = job
        .as_ref()
        .filter(|_| switches.enabled(crate::metadata::WIKIDATA))
        .map(|job| job.matching.fetch());
    // Matches made before slugs were kept get theirs first, so Wikidata can be asked.
    if let (Some(run), Some(_)) = (run.as_mut(), wikidata_fetch.as_ref()) {
        let ids: Vec<String> = variants.iter().map(|variant| variant.id.clone()).collect();
        run.backfill_slugs(&ids);
    }
    let wikidata = wikidata_fetch
        .as_ref()
        .zip(job.as_ref())
        .map(|(fetch, job)| {
            let now = crate::metadata::now();
            let ids = variants
                .iter()
                .filter(|variant| job.store.needs_logo(&variant.id, now))
                .flat_map(|variant| {
                    crate::metadata::wikidata_ids(variant, job.store.get(&variant.id).as_ref())
                })
                .collect();
            RefCell::new(crate::metadata::wikidata::Lookup::new(&**fetch, ids))
        });
    // First, so a full game's hero found missing leaves the banner to the sources below.
    let files_got = fetch_files_each(
        files,
        &cache,
        stop,
        |file| {
            cover_source::throttle();
            file.fetch_file()
        },
        |index| {
            let mut found = found.borrow_mut();
            found
                .entry(index)
                .or_default()
                .extend(["background", "icon"]);
        },
    );
    // Art stored before the games' own steps (the Steam files) is told now.
    for (index, kinds) in std::mem::take(&mut *found.borrow_mut()) {
        if let Some((id, _)) = plan.games.get(index) {
            plan.feed.art_ready(id, kinds);
        }
    }
    let stats = cover_pass_each(
        candidates,
        &cache,
        stop,
        |index, has_cover, name_search| {
            healthy.set(true);
            let (Some(job), Some(variant)) = (job.as_ref(), variants.get(index)) else {
                return false;
            };
            let fetch = job.matching.fetch();
            let mut download = |url: &str| {
                cover_source::throttle();
                fetch_source_image(url, &*fetch)
            };
            let mut variant = variant.clone();
            let mut cover = false;
            if let Some(run) = run.as_mut() {
                run.step(&variant);
                let background = backgrounds.get(index).and_then(Option::as_ref);
                variant.own_background =
                    background.is_some_and(routes::ArtSource::has_background_on_disk);
                cover = source_art_step_with_name(
                    run,
                    &mut downloads,
                    &variant,
                    has_cover,
                    &cache,
                    &mut download,
                    name_search,
                );
            }
            if let Some(url) = job.listed_logos.get(index).and_then(Option::as_deref) {
                logos::listed_logo_step(&job.store, &cache, &mut downloads, &variant.id, url);
            }
            // Every game's logo, with or without an online source on.
            let ctx = logos::Ctx {
                store: &job.store,
                cache: &cache,
                roots: &job.steam_roots,
                steam_assets: &job.steam_assets,
                by_name,
                wikidata: wikidata.as_ref(),
                order: &order,
            };
            logos::logo_step(run.as_mut(), &ctx, &mut downloads, &variant, &mut download);
            if !downloads.stored.is_empty() {
                let kinds: Vec<_> = std::mem::take(&mut downloads.stored);
                found.borrow_mut().entry(index).or_default().extend(kinds);
            }
            healthy.set(!downloads.ended && !run.as_ref().is_some_and(|run| run.ended()));
            match run.as_mut() {
                Some(run) => run.game_done(&variant),
                None => {
                    if let Err(e) = job.store.save_batch(10) {
                        mygs_library::log::line("host", &format!("myhost: game identity: {e}"));
                    }
                }
            }
            cover
        },
        |own| {
            cover_source::throttle();
            own.fetch_own_cover()
        },
        |index| {
            let own = backgrounds.get(index).and_then(Option::as_ref);
            own.filter(|_| matching)
                .and_then(|own| fetch_store_background(own, &cache))
        },
        |name, app| {
            if by_name {
                cover_source::fetch_cover(&cache, name, app, stop)
            } else {
                cover_source::Outcome::Skipped
            }
        },
        |index, covers_on, took_cover| {
            let mut kinds = found.borrow_mut().remove(&index).unwrap_or_default();
            if took_cover {
                kinds.insert("cover");
            }
            if !kinds.is_empty() {
                got.insert(index);
                if let Some((id, _)) = plan.games.get(index) {
                    plan.feed.art_ready(id, kinds);
                }
            }
            plan.settle(index, covers_on && healthy.get());
        },
    );
    plan.release();
    match (run, job.as_ref()) {
        (Some(run), Some(job)) => {
            run.finish(&job.present);
            // Downloads no record refers to any more are deleted.
            if !job.store.has_unread() {
                cache.prune_sources(&job.store.image_urls(), &job.store.chosen_ids());
            }
        }
        (None, Some(job)) => {
            if let Err(e) = job.store.save(&job.present, crate::metadata::now()) {
                mygs_library::log::line("host", &format!("myhost: game identity: {e}"));
            }
        }
        _ => {}
    }
    mygs_library::log::line(
        "library",
        &format!(
            "cover pass games={games} checked={} downloaded={} skipped={} settled={} files={files_got} stopped={} elapsed_ms={}",
            stats.checked,
            got.len(),
            stats.skipped,
            plan.settled,
            stop.load(std::sync::atomic::Ordering::Relaxed),
            started.elapsed().as_millis()
        ),
    );
}

/// What `cover_pass_with` went through: games reached and games already settled (their
/// own cover on disk, nothing asked).
#[derive(Debug, Default)]
struct PassStats {
    checked: usize,
    skipped: usize,
}

/// Source image downloads of one pass: they end after `COVER_FAILURE_LIMIT` failures in a
/// row (a network error, a 403 or another unexpected status) or on 429 or 5xx.
#[derive(Default)]
pub(crate) struct Downloads {
    failures: u32,
    ended: bool,
    /// The kinds ("cover", "background") stored for the current game, taken per game.
    stored: Vec<&'static str>,
}

/// A game's source art, after its own art and its IGDB match: SteamGridDB is asked for
/// what the game lacks, then the best image of each kind is downloaded unless one is on
/// disk already. An image that cannot be used (404, 410, not an image, a cover of the
/// wrong shape: a grid must be portrait, an IGDB cover at least 1.05 x as tall as wide)
/// is remembered as refused, and the next one is tried. `true` when the game now has a
/// source cover on disk. A game with its own cover, or one still to be downloaded
/// (`has_cover`), takes no source cover.
#[cfg(test)]
pub(crate) fn source_art_step(
    run: &mut crate::metadata::MatchRun,
    downloads: &mut Downloads,
    variant: &crate::metadata::igdb::Variant,
    has_cover: bool,
    cache: &cover_source::CoverCache,
    download: &mut dyn FnMut(&str) -> files::Fetched,
) -> bool {
    let cover = source_art_step_with_name(
        run,
        downloads,
        variant,
        has_cover,
        cache,
        download,
        &mut || false,
    );
    let store = run.store();
    let ctx = logos::Ctx {
        store,
        cache,
        roots: &[],
        steam_assets: &BTreeMap::new(),
        by_name: false,
        wikidata: None,
        order: &[],
    };
    logos::logo_step(Some(run), &ctx, downloads, variant, download);
    cover
}

/// `source_art_step` with the Steam store's search by name in its place in the owner's
/// order: `by_name` runs when the covers of the sources placed above the Steam store gave
/// none, and `true` (a cover found by name is on disk) ends the cover search.
pub(crate) fn source_art_step_with_name(
    run: &mut crate::metadata::MatchRun,
    downloads: &mut Downloads,
    variant: &crate::metadata::igdb::Variant,
    has_cover: bool,
    cache: &cover_source::CoverCache,
    download: &mut dyn FnMut(&str) -> files::Fetched,
    by_name: &mut dyn FnMut() -> bool,
) -> bool {
    use crate::metadata::Fit;
    use files::Fetched;
    let (need_cover, need_background) = (!has_cover, !variant.own_background);
    run.art_step(variant, need_cover, need_background);
    let wanted = run.wanted(variant, need_cover, need_background);
    let name_at = wanted.cover_name_at;
    let mut cover = false;
    for (urls, is_cover) in [(wanted.cover, true), (wanted.background, false)] {
        for (index, (url, fit)) in urls.into_iter().enumerate() {
            // The rest of the list is placed below the Steam store.
            if is_cover && index == name_at && by_name() {
                cover = true;
                break;
            }
            if cache.has_source(&url) {
                cover |= is_cover;
                break;
            }
            if downloads.ended {
                break;
            }
            match download(&url) {
                Fetched::Body(data)
                    if files::any_image(&data)
                        && match fit {
                            Fit::Portrait => files::portrait(&data),
                            Fit::Tall => files::tall(&data),
                            Fit::Any => true,
                        } =>
                {
                    downloads.failures = 0;
                    if cache.store_source(&url, &data).is_some() {
                        cover |= is_cover;
                        run.note_art();
                        downloads
                            .stored
                            .push(if is_cover { "cover" } else { "background" });
                    }
                    break;
                }
                Fetched::Body(_) | Fetched::Status(404 | 410) | Fetched::Unusable => {
                    run.refuse(variant, &url);
                }
                Fetched::Status(429 | 500..=599) => {
                    downloads.ended = true;
                    break;
                }
                Fetched::Failed | Fetched::Status(_) => {
                    downloads.failures += 1;
                    downloads.ended = downloads.failures >= COVER_FAILURE_LIMIT;
                    break;
                }
            }
        }
    }
    cover
}

/// `cover_pass` with its two requests given: `fetch_own` (throttled, the game's own remote
/// cover) and `by_name` (a cover searched by name). Per game, in order: its own cover,
/// then `each` (matching and source art, given the game's index, whether it has a cover
/// and the search by name to run in the Steam store's place among the sources; `true`
/// when it now has a cover), then the search by name for a game still without one. Covers ending early (back-off, 429 or 5xx) do not end `each`.
#[cfg(test)]
fn cover_pass_with(
    candidates: Vec<(String, routes::ArtSource)>,
    cache: &cover_source::CoverCache,
    stop: &std::sync::atomic::AtomicBool,
    each: impl FnMut(usize, bool, &mut dyn FnMut() -> bool) -> bool,
    fetch_own: impl FnMut(&routes::ArtSource) -> Option<files::Fetched>,
    by_name: impl FnMut(&str, Option<u32>) -> cover_source::Outcome,
) -> PassStats {
    cover_pass_each(
        candidates,
        cache,
        stop,
        each,
        fetch_own,
        |_| None,
        by_name,
        |_, _, _| {},
    )
}

/// A store game's own hero, downloaded by the pass so the background route reads it from
/// disk and the sources stop looking for another. One found missing is not asked again for
/// a day (the own-cover marker). Blocking; `None` when nothing was asked.
fn fetch_store_background(
    own: &routes::ArtSource,
    cache: &cover_source::CoverCache,
) -> Option<files::Fetched> {
    let routes::ArtSource::Epic {
        root,
        app,
        url: Some(url),
        public: true,
        ..
    } = own
    else {
        return None;
    };
    let dead = format!("own:epic:{app}");
    if files::epic_cached(root, app, 16).is_some() || cache.known(&dead) {
        return None;
    }
    cover_source::throttle();
    let fetched = files::epic_fetch(root, app, url, true);
    if matches!(
        cover_source::own_cover(&fetched),
        cover_source::OwnCover::Definite
    ) {
        cache.store(&dead, None);
    }
    Some(fetched)
}

/// `cover_pass_with`, telling `after` as each game ends: its index, whether the cover
/// requests were still on (none ended early) and whether it took a cover of its own or by
/// name in this pass. `background` fetches the game's store hero (`None` when it asked
/// nothing), under the same back-off as the own covers.
#[allow(clippy::too_many_arguments)]
fn cover_pass_each(
    candidates: Vec<(String, routes::ArtSource)>,
    cache: &cover_source::CoverCache,
    stop: &std::sync::atomic::AtomicBool,
    mut each: impl FnMut(usize, bool, &mut dyn FnMut() -> bool) -> bool,
    mut fetch_own: impl FnMut(&routes::ArtSource) -> Option<files::Fetched>,
    mut background: impl FnMut(usize) -> Option<files::Fetched>,
    mut by_name: impl FnMut(&str, Option<u32>) -> cover_source::Outcome,
    mut after: impl FnMut(usize, bool, bool),
) -> PassStats {
    use cover_source::{Outcome, OwnCover};
    let mut stats = PassStats::default();
    use std::sync::atomic::Ordering;
    let mut done = std::collections::HashSet::new();
    let mut failures = 0;
    // The cover requests (own and by name) go on; matching and source art have their own.
    let mut covers = true;
    let failed = |failures: &mut u32| {
        *failures += 1;
        *failures >= COVER_FAILURE_LIMIT
    };
    for (index, (name, own)) in candidates.into_iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            return stats;
        }
        stats.checked += 1;
        let mut has_cover = own.has_cover_on_disk();
        stats.skipped += usize::from(has_cover);
        let mut took = false;
        let mut search = true;
        // An own remote cover found missing is not asked again for a day.
        let dead = own.own_key().map(|key| format!("own:{key}"));
        let known_dead = dead.as_deref().is_some_and(|key| cache.known(key));
        // An own cover still to be downloaded (this pass could not) keeps its place.
        let mut pending = !has_cover && !known_dead && own.own_cover_request();
        if !has_cover && !known_dead && covers && own.own_cover_request() {
            match fetch_own(&own).as_ref().map(cover_source::own_cover) {
                Some(OwnCover::Got) => {
                    failures = 0;
                    has_cover = true;
                    pending = false;
                    took = true;
                }
                Some(OwnCover::Transient) => {
                    search = false;
                    covers = !failed(&mut failures);
                }
                Some(OwnCover::Halt) => covers = false,
                // Not there or not usable: a source or the name search may still find one.
                Some(OwnCover::Definite) | None => {
                    failures = 0;
                    pending = false;
                    if let Some(key) = &dead {
                        cache.store(key, None);
                    }
                }
            }
            if stop.load(Ordering::Relaxed) {
                return stats;
            }
        }
        if covers && let Some(fetched) = background(index) {
            match cover_source::own_cover(&fetched) {
                OwnCover::Transient => covers = !failed(&mut failures),
                OwnCover::Halt => covers = false,
                OwnCover::Got | OwnCover::Definite => failures = 0,
            }
            if stop.load(Ordering::Relaxed) {
                return stats;
            }
        }
        // The search by name, once per game: `each` runs it in the Steam store's place in
        // the owner's order; a game still without a cover runs it after `each`.
        let (mut tried, mut found, mut stopped, mut newly) = (false, false, false, false);
        let mut name_search = || -> bool {
            if tried {
                return found;
            }
            tried = true;
            if pending || !covers || !search {
                return false;
            }
            let key = cover_source::name_key(&name);
            if !cover_source::searchable(&key) {
                return false;
            }
            if done.contains(&key) || cache.known(&key) {
                found = matches!(cache.get(&key), cover_source::Lookup::Hit(_));
                return found;
            }
            match by_name(&name, own.steam_app_id()) {
                Outcome::Failed => covers = !failed(&mut failures),
                Outcome::Halt => covers = false,
                Outcome::Stopped => stopped = true,
                Outcome::Skipped => {}
                Outcome::Found => {
                    failures = 0;
                    found = true;
                    newly = true;
                }
                Outcome::None | Outcome::Leave => failures = 0,
            }
            done.insert(key);
            found
        };
        has_cover |= each(index, has_cover || pending, &mut name_search);
        if !has_cover {
            name_search();
        }
        if stopped {
            return stats;
        }
        after(index, covers, took || newly);
    }
    stats
}

/// Download the Steam files a tile falls back to (store headers, full games' heroes) that
/// are not on disk yet, one at a time with `fetch` (throttled). A file found missing (404,
/// not an image) is not asked again for a day. The downloads end on `stop`, on 429 or 5xx,
/// or after `COVER_FAILURE_LIMIT` network failures in a row.
#[cfg(test)]
fn fetch_files(
    files: Vec<routes::ArtSource>,
    cache: &cover_source::CoverCache,
    stop: &std::sync::atomic::AtomicBool,
    fetch: impl FnMut(&routes::ArtSource) -> Option<files::Fetched>,
) -> usize {
    let files = files.into_iter().map(|file| (0, file)).collect();
    fetch_files_each(files, cache, stop, fetch, |_| {})
}

/// `fetch_files` over the files of the games at the given indexes; `got` is told the
/// index of each file stored.
fn fetch_files_each(
    files: Vec<(usize, routes::ArtSource)>,
    cache: &cover_source::CoverCache,
    stop: &std::sync::atomic::AtomicBool,
    mut fetch: impl FnMut(&routes::ArtSource) -> Option<files::Fetched>,
    mut stored: impl FnMut(usize),
) -> usize {
    use cover_source::OwnCover;
    let (mut failures, mut got) = (0, 0);
    for (index, file) in files {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return got;
        }
        let Some(dead) = file.file_key().map(|key| format!("own:file:{key}")) else {
            continue;
        };
        if cache.known(&dead) || !file.file_request() {
            continue;
        }
        match fetch(&file).as_ref().map(cover_source::own_cover) {
            Some(OwnCover::Got) => {
                failures = 0;
                got += 1;
                stored(index);
            }
            Some(OwnCover::Definite) | None => {
                failures = 0;
                cache.store(&dead, None);
            }
            Some(OwnCover::Transient) => {
                failures += 1;
                if failures >= COVER_FAILURE_LIMIT {
                    return got;
                }
            }
            Some(OwnCover::Halt) => return got,
        }
    }
    got
}

impl Drop for HostLibrary {
    fn drop(&mut self) {
        self.stop_cover_fetch();
    }
}

impl HostLibrary {
    /// Classify a stub using the same cached recipe or platform the launch lookup uses.
    fn page_runner(&self, id: &str) -> mygs_runners::standard::Runner {
        use mygs_runners::standard::Runner;

        let Some(entry) = self.entries.iter().find(|entry| entry.game_id == id) else {
            return Runner::Native;
        };
        let windows = match entry.game.source.as_str() {
            "local" => self.local.iter().any(|game| {
                game.key == entry.game.source_id && game.platform == local::LocalPlatform::Windows
            }),
            crate::resolver::EPIC_SOURCE => self
                .epic
                .iter()
                .any(|game| game.app_name == entry.game.source_id && game.platform != "Linux"),
            crate::resolver::STEAM_SOURCE => {
                self.steam
                    .iter()
                    .find(|game| game.id == id)
                    .and_then(|game| game.launch.as_ref())
                    .is_some_and(|recipe| {
                        recipe
                            .executable
                            .file_name()
                            .is_some_and(|file| file == "proton")
                            && recipe.args.first().is_some_and(|arg| {
                                matches!(arg.as_str(), "run" | "waitforexitandrun")
                            })
                            && recipe.args.get(1).is_some_and(|arg| {
                                std::path::Path::new(arg)
                                    .extension()
                                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                                    || mygs_runners::is_launch_link(arg)
                            })
                            && recipe.env.contains_key("STEAM_COMPAT_DATA_PATH")
                    })
            }
            _ => false,
        };
        // The current matrix has a single managed Windows family, shared by Proton and Wine.
        if windows {
            Runner::Proton
        } else {
            Runner::Native
        }
    }

    /// Set before the first load: supervisors started earlier keep `NoHostCalls`.
    pub fn set_host_calls(&mut self, host_calls: Arc<dyn mygs_extension::adapter::HostCalls>) {
        self.host_calls = host_calls;
    }

    /// Set before the first load, like `set_host_calls`.
    pub fn set_device(&mut self, device: mygs_extension::protocol3::DeviceFacts) {
        self.device = Some(device);
    }

    pub fn new(inputs: LibraryInputs, timeouts: Timeouts) -> Self {
        let marks = Arc::new(marks::Marks::load(
            mygs_library::layout::data(&inputs.data_home).join("game-marks.json"),
        ));
        let mut library = Self {
            identity: Arc::new(crate::metadata::identity::IdentityStore::load(
                inputs.identity_store(),
            )),
            marks: marks.clone(),
            new_games: Arc::new(new_games::NewGames::load(
                mygs_library::layout::data(&inputs.data_home).join("new-games.json"),
            )),
            play: Arc::new(play_record::PlayRecord::load(
                mygs_library::layout::data(&inputs.data_home).join("play-record.json"),
                &marks.played_map(),
            )),
            reload_gate: Default::default(),
            inputs,
            timeouts,
            host_calls: Arc::new(mygs_extension::adapter::NoHostCalls),
            device: None,
            steam_roots: Vec::new(),
            steam: Vec::new(),
            steam_owned: Vec::new(),
            steam_mygs_copies: BTreeSet::new(),
            steam_assets: BTreeMap::new(),
            epic: Vec::new(),
            local: Vec::new(),
            extensions: BTreeMap::new(),
            store_catalogue: None,
            store_registry: None,
            page_jobs: None,
            store_games: BTreeMap::new(),
            legacy_controllers: BTreeMap::new(),
            store_updates: BTreeSet::new(),
            entries: Vec::new(),
            disabled_games: BTreeSet::new(),
            updates: BTreeMap::new(),
            loads: 0,
            cover_fetch: false,
            quiet: None,
            cover_deferred: None,
            cover_worker: None,
            name_covers: true,
            identity_on: false,
            sgdb_on: false,
            source_order: crate::metadata::settings::Settings::default().order(),
            matching: None,
            pass_book: Default::default(),
            changes: Default::default(),
            recomp_marks: Default::default(),
            snapshot: None,
        };
        library.read_name_covers();
        library
    }

    /// From the next scan on, fetch covers by name in the background (`false` also stops
    /// the running pass). Off by default, so tests never reach the network.
    pub fn set_cover_fetch(&mut self, on: bool) {
        self.cover_fetch = on;
        if !on {
            self.stop_cover_fetch();
        }
    }

    /// Ask the running cover-by-name passes to stop after their current request. Never
    /// waits.
    pub fn stop_cover_fetch(&self) {
        if let Some(worker) = &self.cover_worker {
            for stop in &worker.stops {
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn attach_page_jobs(&mut self, jobs: Arc<crate::operations::transfers::Registry>) {
        self.page_jobs = Some(jobs);
    }

    /// What changed for the app since it last looked (`library.changes`).
    pub fn changes(&self) -> Arc<ChangeFeed> {
        self.changes.clone()
    }

    /// Stop an active pass at its next request boundary and resume any deferred pass.
    pub(crate) fn follow_quiet(&mut self, quiet: tokio::sync::watch::Receiver<bool>) {
        self.quiet = Some(quiet);
        if self.cover_paused() {
            if self
                .cover_worker
                .as_ref()
                .is_some_and(|worker| !worker.thread.is_finished())
            {
                // The interrupted pass may still own queued candidates when the gate opens.
                // A fresh generation can enqueue them without racing that pass's cleanup.
                self.cover_deferred = Some(true);
                self.stop_cover_fetch();
            }
        } else if let Some(full) = self.cover_deferred.take() {
            self.start_cover_fetch(full);
        }
    }

    fn cover_paused(&self) -> bool {
        self.quiet.as_ref().is_some_and(|quiet| *quiet.borrow())
    }

    /// Start a background pass. `full`: over every game, replacing the running pass (the
    /// first scan, a setting change, or a day after the last full one). Otherwise only over
    /// the games that are new or changed since a pass went through them, new ones first,
    /// after the running pass, which goes on.
    fn start_cover_fetch(&mut self, full: bool) {
        self.read_name_covers();
        if !self.cover_fetch {
            self.stop_cover_fetch();
            return;
        }
        if self.cover_paused() {
            self.cover_deferred = Some(full || self.cover_deferred.unwrap_or_default());
            return;
        }
        self.fetch_marks();
        let candidates = self.cover_candidates();
        let variants = self.match_variants();
        let backgrounds = self.own_backgrounds();
        let games: Vec<(String, u64)> = self
            .entries
            .iter()
            .zip(&variants)
            .map(|(entry, variant)| (entry.game_id.clone(), game_mark(entry, variant)))
            .collect();
        let (chosen, generation, full) = self
            .pass_book
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .choose(&games, full);
        if full {
            self.stop_cover_fetch();
        }
        if chosen.is_empty() {
            return;
        }
        let chosen_set: BTreeSet<usize> = chosen.iter().copied().collect();
        // The files of the chosen games, by their place in this pass.
        let place: BTreeMap<usize, usize> = chosen
            .iter()
            .enumerate()
            .map(|(at, &index)| (index, at))
            .collect();
        let files = self
            .steam_downloads_of(&|index| chosen_set.contains(&index))
            .into_iter()
            .filter_map(|(index, file)| Some((*place.get(&index)?, file)))
            .collect();
        let plan = PassPlan {
            games: chosen.iter().map(|&index| games[index].clone()).collect(),
            book: self.pass_book.clone(),
            generation,
            feed: self.changes.clone(),
            settled: games.len() - chosen.len(),
        };
        let candidates = take_chosen(candidates, &chosen);
        let cache = cover_source::CoverCache::new(self.inputs.cover_cache());
        let settings = self.inputs.metadata_settings();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let present = variants.iter().map(|variant| variant.id.clone()).collect();
        let job = self.matching.clone().map(|matching| MatchJob {
            matching,
            variants: chosen
                .iter()
                .map(|&index| variants[index].clone())
                .collect(),
            listed_logos: take_chosen(self.listed_logos(), &chosen),
            backgrounds: take_chosen(backgrounds, &chosen),
            store: self.identity.clone(),
            stop: stop.clone(),
            steam_roots: self.steam_roots.clone(),
            steam_assets: self.steam_assets.clone(),
            present,
        });
        // Made ahead, so a logo shows at once. Without matching (tests) nothing is read here.
        let titles: Vec<_> = self
            .matching
            .iter()
            .flat_map(|_| self.title_sources())
            .collect();
        let mut stops = vec![stop.clone()];
        let previous = self.cover_worker.take().map(|worker| {
            if !worker.thread.is_finished() {
                stops.extend(worker.stops);
            }
            worker.thread
        });
        let flag = stop.clone();
        let spawned = std::thread::Builder::new()
            .name("mygs-covers".into())
            .spawn(move || {
                cover_pass(
                    candidates, cache, &flag, previous, settings, job, files, plan,
                );
                for title in titles {
                    if flag.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    title.data();
                }
            });
        match spawned {
            Ok(thread) => self.cover_worker = Some(CoverWorker { stops, thread }),
            Err(e) => mygs_library::log::line("host", &format!("myhost: cover worker: {e}")),
        }
    }

    /// From the next pass on, match games online with `matching` (the host sets it up;
    /// tests never do, so they never reach the network).
    pub fn set_matching(&mut self, matching: crate::metadata::Matching) {
        self.matching = Some(matching);
    }

    /// A game information setting changed: run the background pass again over the current
    /// games (the running one stops first). Nothing before the first scan, which starts its
    /// own pass. Matching (stage 3) runs in this pass.
    pub fn request_pass(&mut self) {
        if self.loaded() {
            self.start_cover_fetch(true);
        } else {
            self.read_name_covers();
        }
    }

    fn read_name_covers(&mut self) {
        let settings = crate::metadata::settings::Settings::load(&self.inputs.metadata_settings());
        self.name_covers = settings.enabled(crate::metadata::STEAM_STORE);
        self.identity_on = settings.enabled(crate::metadata::IGDB);
        self.sgdb_on = settings.enabled(crate::metadata::STEAMGRIDDB);
        self.source_order = settings.order();
    }

    pub fn loaded(&self) -> bool {
        self.loads > 0
    }

    /// How many reloads have completed.
    pub fn loads(&self) -> u64 {
        self.loads
    }

    /// Games in the current snapshot.
    pub fn game_count(&self) -> usize {
        self.entries.len()
    }

    /// From the next reload on, the catalogue also lists the games `catalogue` reads.
    pub fn set_store_catalogue(&mut self, catalogue: StoreCatalogue) {
        self.store_catalogue = Some(catalogue);
    }

    fn store_catalogue(&self) -> Option<StoreCatalogue> {
        self.store_catalogue.clone()
    }

    /// Re-read every source. A failing source keeps its last good list. Tests and the
    /// single-owner `Action::List` path use this; a shared library uses
    /// `InProcessLibrary::reload`, which runs the same steps without holding its lock.
    pub async fn reload(&mut self) {
        let inputs = self.inputs.clone();
        let scan = scan_blocking(inputs, self.store_catalogue()).await;
        let jobs = self.prepare(&scan);
        let results = extension::refresh_all(jobs).await;
        self.apply(scan, results).record();
    }

    /// Entries the extensions' last good `library.list` replies rejected, as `(extension, why)`.
    pub fn rejected(&self) -> Vec<(String, String)> {
        self.extensions
            .iter()
            .flat_map(|(id, e)| e.rejected.iter().map(|r| (id.clone(), r.clone())))
            .collect()
    }

    /// Serializes reloads of a shared library (the lock is never held across a reload).
    fn reload_gate(&self) -> std::sync::Arc<tokio::sync::Mutex<()>> {
        self.reload_gate.clone()
    }

    fn inputs(&self) -> &LibraryInputs {
        &self.inputs
    }

    /// Keep the supervisors of extensions whose version folder and adapter program are unchanged, start new ones,
    /// drop removed ones, and hand out one refresh job per extension. Cheap, no IO (the page cache was read by the scan).
    fn prepare(&mut self, scan: &Scan) -> Vec<extension::Refresh> {
        let mut found = BTreeSet::new();
        for (id, dir, data, program, manifest, meta, environments, recomp_roots, scan_failure) in
            &scan.extensions
        {
            found.insert(id.clone());
            if let Some(e) = self.extensions.get_mut(id).filter(|e| {
                &e.install == dir
                    && &e.program == program
                    && &e.data == data
                    && (!manifest.recomp || &e.roots_override == recomp_roots)
            }) {
                // Kept, not replaced: the attached store shares this supervisor, which
                // restarts its adapter so `hello` names a changed environment map.
                e.supervisor.set_environments(environments.clone());
                e.meta = extension::Meta {
                    page_cache: None,
                    ..meta.clone()
                };
                e.roles = meta.roles.clone();
                e.scan_failure = scan_failure.clone();
                continue;
            }
            let (program_path, supervisor, extension_roots) = if manifest.recomp {
                let build = (|| -> anyhow::Result<_> {
                    let (game_install, game_data) = recomp_roots
                        .clone()
                        .context("the recomp's game folders are missing")?;
                    let text = std::fs::read(dir.join("recomplauncher.json"))
                        .context("cannot read the recomp's recomplauncher.json")?;
                    let recomp =
                        mygs_recomp::format::parse(&text).context("invalid recomplauncher.json")?;
                    for warning in &recomp.warnings {
                        mygs_library::log::line(
                            "host",
                            &format!("myhost: extension {id}: recomplauncher.json: {warning}"),
                        );
                    }
                    let places =
                        mygs_recomp::places::Places::new(game_install.clone(), game_data.clone())
                            .map_err(anyhow::Error::from)?;
                    let reader = mygs_recomp::reader::Reader::new(
                        id.clone(),
                        manifest.version.clone(),
                        recomp,
                        places,
                        dir.clone(),
                    );
                    let supervisor = Supervisor::builtin(
                        manifest.clone(),
                        Arc::new(reader),
                        self.timeouts.clone(),
                    )
                    .with_device(self.device.clone())
                    .with_environments(environments.clone());
                    Ok((PathBuf::new(), supervisor, Some((game_install, game_data))))
                })();
                match build {
                    Ok(built) => built,
                    Err(e) => {
                        mygs_library::log::line(
                            "host",
                            &format!("myhost: extension {id}: recomp: {e:#}"),
                        );
                        continue;
                    }
                }
            } else {
                let spec = AdapterSpec {
                    program: program.clone(),
                    data_dir: data.clone(),
                    manifest: manifest.clone(),
                };
                let supervisor =
                    Supervisor::new(spec, self.timeouts.clone(), self.host_calls.clone())
                        .with_device(self.device.clone())
                        .with_environments(environments.clone());
                (program.clone(), supervisor, None)
            };
            let mut ext = Extension::new(
                dir.clone(),
                data.clone(),
                program_path,
                supervisor,
                meta.clone(),
            );
            ext.scan_failure = scan_failure.clone();
            if let Some((game_install, game_data)) = extension_roots {
                ext = ext.with_roots(game_install, game_data);
            }
            // A disabled extension is never asked, so nothing is known against it.
            ext.available = meta.disabled || meta.update_required;
            self.extensions.insert(id.clone(), ext);
        }
        self.extensions.retain(|id, _| found.contains(id));
        self.extensions
            .iter()
            .map(|(id, e)| e.refresh_job(id))
            .collect()
    }

    /// Swap the new snapshot in. Results for an extension that is gone are ignored.
    /// What it saw is still to be written, without the library lock ([`seen::Seen::record`]).
    fn apply(
        &mut self,
        scan: Scan,
        results: Vec<(String, anyhow::Result<extension::Fetched>)>,
    ) -> seen::Seen {
        // Every source answered: a source left out would lose its marks in the one spread.
        let complete = scan.stores.as_ref().is_some_and(|stores| {
            stores
                .iter()
                .all(|library| library.dormant || library.legacy || library.games.is_ok())
        }) && scan.epic.is_ok()
            && scan.local.is_ok()
            && results.iter().all(|(_, result)| result.is_ok());
        self.steam = scan.steam;
        self.steam_owned = scan.steam_owned;
        self.steam_mygs_copies = scan.steam_mygs_copies;
        self.steam_assets = scan.steam_assets;
        self.steam_roots = scan.steam_roots;
        match scan.epic {
            Ok(games) => self.epic = games,
            Err(e) => mygs_library::log::line("host", &format!("myhost: Epic library: {e}")),
        }
        match scan.local {
            Ok(games) => self.local = games,
            Err(e) => mygs_library::log::line("host", &format!("myhost: local games: {e}")),
        }
        let mut store_games = BTreeMap::new();
        let mut legacy_controllers = BTreeMap::new();
        if scan.stores.is_none() {
            store_games = std::mem::take(&mut self.store_games);
            legacy_controllers = std::mem::take(&mut self.legacy_controllers);
        } else {
            self.store_updates.clear();
        }
        for library in scan.stores.into_iter().flatten() {
            if let Ok(games) = &library.games {
                self.store_updates.extend(
                    games
                        .iter()
                        .filter(|g| g.install == InstallState::UpdateAvailable)
                        .map(|g| (library.source.clone(), g.id.clone())),
                );
            }
            if library.dormant {
                continue;
            }
            if library.legacy {
                let controllers = match library.games {
                    Ok(games) => Some(
                        games
                            .into_iter()
                            .filter_map(|game| Some((game.id, game.controllers?)))
                            .collect(),
                    ),
                    Err(_) => self.legacy_controllers.remove(&library.source),
                };
                if let Some(controllers) = controllers {
                    legacy_controllers.insert(library.source, controllers);
                }
                continue;
            }
            match library.games {
                Ok(games) => {
                    store_games.insert(library.source, games);
                }
                Err(e) => {
                    mygs_library::log::line(
                        "host",
                        &format!("myhost: {} library: {e}", library.store),
                    );
                    if let Some(games) = self.store_games.remove(&library.source) {
                        store_games.insert(library.source, games);
                    }
                }
            }
        }
        self.store_games = store_games;
        self.legacy_controllers = legacy_controllers;
        for (id, result) in results {
            if let Some(ext) = self.extensions.get_mut(&id) {
                ext.apply(&id, result);
            }
        }
        let first = !self.loaded();
        self.rebuild();
        self.loads += 1;
        let snapshot = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            format!("{:?}", self.entries).hash(&mut hasher);
            // An input or the badge can change while the entry itself stays the same.
            for (id, ext) in &self.extensions {
                let badge = &ext.meta.badge;
                format!("{id} {:?} {:?} {badge:?}", ext.states, ext.owner_inputs).hash(&mut hasher);
            }
            hasher.finish()
        };
        let changed = self.snapshot.replace(snapshot) != Some(snapshot);
        let seen = seen::Seen::of(self, changed, complete, scan.steam_playtime);
        self.start_cover_fetch(first);
        seen
    }

    /// Take in the events the adapters sent since the last look. True when the library must
    /// be read again: a `library.changed`, a machine `settings.changed` (machine folders) or
    /// a lagged channel. `page.changed` and `settings.changed` drop the cached pages they name
    /// and mark the library changed in the change feed.
    pub fn take_events(&mut self) -> bool {
        use mygs_extension::protocol::Event;
        use tokio::sync::broadcast::error::TryRecvError;
        let fresh = &self.recomp_marks.fresh;
        let (mut reload, mut pages_changed) = (
            fresh.swap(false, std::sync::atomic::Ordering::SeqCst),
            false,
        );
        for ext in self.extensions.values_mut() {
            loop {
                let game = match ext.events.try_recv() {
                    Ok(Event::LibraryChanged { .. }) | Err(TryRecvError::Lagged(_)) => {
                        reload = true;
                        continue;
                    }
                    Ok(Event::SettingsChanged {
                        scope: mygs_page::Scope::Machine,
                        game,
                    }) => {
                        reload = true;
                        game
                    }
                    Ok(Event::PageChanged { game } | Event::SettingsChanged { game, .. }) => game,
                    Err(_) => break,
                };
                if game.is_none() {
                    // Adapter-wide events can also affect all games of the extension.
                    ext.pages.clear();
                }
                drop_cached_page(ext, game.as_deref());
                pages_changed = true;
            }
        }
        if pages_changed {
            self.changes.library_changed();
        }
        reload
    }

    /// Every extension's adapter, so idle ones are reaped without the library lock.
    pub fn supervisors(&self) -> Vec<std::sync::Arc<Supervisor>> {
        self.extensions
            .values()
            .map(|e| e.supervisor.clone())
            .collect()
    }

    fn legacy_controller_data(
        &self,
        source: &str,
        id: &str,
    ) -> Option<mygs_store_contract::Controllers> {
        self.legacy_controllers.get(source)?.get(id).cloned()
    }

    fn rebuild(&mut self) {
        let mut entries = Vec::new();
        for s in &self.steam {
            let mut game = s.library_game();
            if s.installed
                && s.launch.is_none()
                && s.reason == mygs_store_contract::codes::RUNTIME_REQUIRED
            {
                // Its own version is missing: Play asks what to use, so it stays
                // playable. Without a pin there is nothing to ask.
                game.launch_ready = launch::missing_pin(&self.inputs.config_root(), &s.id)
                    .is_ok_and(|pin| pin.is_some());
                game.readiness_reason = if game.launch_ready {
                    String::new()
                } else {
                    "Compatibility tool missing".into()
                };
            }
            game.controllers = self.legacy_controller_data(&game.source, &game.source_id);
            entries.push(Entry {
                game,
                game_id: s.id.clone(),
                ps5: None,
                art: Art::Steam {
                    app: s.app_id.clone(),
                    assets: self.steam_assets.get(&s.app_id).cloned(),
                },
            });
        }
        for l in &self.local {
            let game = l.library_game();
            entries.push(Entry {
                game_id: game.id.clone(),
                game,
                ps5: None,
                art: Art::None,
            });
        }
        for epic in &self.epic {
            let id = sha256_hex(&format!("epicgames:{}", epic.app_name));
            let readiness = if epic.installed {
                epic.install_path
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("Epic installation directory is unavailable"))
                    .and_then(|directory| {
                        mygs_store_epic::validate_installation(
                            &self.inputs.epic_root(),
                            &epic.app_name,
                            directory,
                        )
                    })
            } else {
                Err(anyhow::anyhow!("not-installed"))
            };
            let game = LibraryGame {
                id: id.clone(),
                // The catalogue reads Steam's and Epic's own caches.
                source: crate::resolver::EPIC_SOURCE.into(),
                source_id: epic.app_name.clone(),
                name: epic.title.clone(),
                identity: None,
                ids: mygs_store_epic::game_ids(epic),
                installed: epic.installed,
                controllers: self
                    .legacy_controller_data(crate::resolver::EPIC_SOURCE, &epic.app_name),
                launch_ready: readiness.is_ok(),
                readiness_reason: if readiness.is_ok() {
                    String::new()
                } else if !epic.installed {
                    "not-installed".into()
                } else if epic.install_path.is_none() {
                    mygs_store_contract::codes::INSTALLATION_NOT_READY.into()
                } else if let Some(error) = readiness
                    .as_ref()
                    .err()
                    .and_then(|error| error.downcast_ref::<mygs_store_contract::StoreError>())
                {
                    error.code.clone()
                } else {
                    "epic-installation-needs-attention".into()
                },
            };
            let art = Art::Epic {
                root: self.inputs.epic_root(),
                app: epic.app_name.clone(),
                url: epic.cover_url.clone(),
            };
            entries.push(Entry {
                game,
                game_id: id,
                ps5: None,
                art,
            });
        }
        for (source, games) in &self.store_games {
            for store_game in games {
                let id = sha256_hex(&format!("{source}:{}", store_game.id));
                let installed = matches!(
                    store_game.install,
                    InstallState::Installed | InstallState::UpdateAvailable | InstallState::Broken
                );
                // A store-type extension's games launch through its adapter's `launch.plan`,
                // a built-in store's through the contract (`store_launch`).
                let extension = self.extensions.get(source).map(|e| e.available);
                let contract = extension.is_none() && self.contract_store(source).is_some();
                let game = LibraryGame {
                    id: id.clone(),
                    source: source.clone(),
                    source_id: store_game.id.clone(),
                    name: store_game.title.clone(),
                    identity: None,
                    ids: store_game.ids.clone(),
                    installed,
                    controllers: store_game.controllers.clone(),
                    launch_ready: installed && (extension == Some(true) || contract),
                    readiness_reason: match extension {
                        _ if !installed => "not-installed".into(),
                        Some(true) => String::new(),
                        Some(false) => "extension-unavailable".into(),
                        None if contract => String::new(),
                        None => STORE_LAUNCH_UNAVAILABLE.into(),
                    },
                };
                entries.push(Entry {
                    game,
                    game_id: id,
                    ps5: None,
                    art: Art::Store(WebArt {
                        root: self.inputs.config_root().join("store-art"),
                        key: format!("{source}:{}", store_game.id),
                        artwork: store_game.artwork.clone(),
                    }),
                });
            }
        }
        self.disabled_games.clear();
        self.extension_states();
        for ext in self.extensions.values() {
            if ext.meta.disabled {
                // Remembered when it was disabled: after a restart its list is not asked.
                self.disabled_games
                    .extend(ext.meta.disabled_games.iter().cloned());
            }
            for (g, e) in &ext.games {
                let mut game = g.clone();
                let listing = ext.meta.listing.as_ref();
                // Listed as the game it is; its own name is the copy's (`copy_name`).
                if let Some(name) = listing.and_then(listing::game) {
                    game.name = name.to_owned();
                }
                if ext.meta.disabled {
                    let ps5 = e.platform == "ps5" && files::hex64(&e.id);
                    self.disabled_games.insert(if ps5 {
                        e.id.clone()
                    } else {
                        sha256_hex(&game.id)
                    });
                    continue;
                }
                if let Some(state) = ext.states.get(&e.id) {
                    state.apply(&mut game);
                }
                if !ext.available {
                    game.launch_ready = false;
                    game.readiness_reason = "extension-unavailable".into();
                }
                let ps5 = (e.platform == "ps5" && files::hex64(&e.id)).then(|| Ps5 {
                    title_id: e
                        .identity
                        .as_ref()
                        .filter(|i| i.scheme == "ps5-title")
                        .map(|i| i.value.clone())
                        .unwrap_or_default(),
                    version: e.version.clone().unwrap_or_default(),
                    has_cheats: e.badges.iter().any(|b| b == "cheats"),
                });
                let game_id = if ps5.is_some() {
                    e.id.clone()
                } else {
                    sha256_hex(&game.id)
                };
                let art = Art::Files {
                    icon: e.icon.iter().chain(&e.cover).cloned().collect(),
                    background: e.background.iter().chain(&e.cover).cloned().collect(),
                    own_background: e.background.iter().cloned().collect(),
                    cover: e.cover.iter().chain(&e.icon).cloned().collect(),
                    roots: ext.roots.clone(),
                    listed: listing.and_then(listing::artwork).map(|artwork| {
                        Box::new(WebArt {
                            root: self.inputs.config_root().join("store-art"),
                            key: format!("listing:{}", game.id),
                            artwork,
                        })
                    }),
                };
                entries.push(Entry {
                    game,
                    game_id,
                    ps5,
                    art,
                });
            }
        }
        entries.sort_by(|a, b| {
            a.game
                .name
                .to_lowercase()
                .cmp(&b.game.name.to_lowercase())
                .then_with(|| a.game.id.cmp(&b.game.id))
        });
        let mut seen = BTreeSet::new();
        entries.retain(|e| {
            let fresh = seen.insert(e.game_id.clone());
            if !fresh {
                mygs_library::log::line(
                    "host",
                    &format!(
                        "myhost: duplicate library id {} ({}) dropped",
                        e.game_id, e.game.id
                    ),
                );
            }
            fresh
        });
        self.entries = entries;
    }

    /// Each protocol 3 game's install state from its inputs and builds. The game settings are
    /// read once, and only when some game has inputs or a build.
    // shortcut: reads compatibility-games.json under the library lock; move it into the scan if it grows.
    fn extension_states(&mut self) {
        let any = self.extensions.values().any(|ext| {
            ext.v3
                .values()
                .any(|e| !e.inputs.is_empty() || e.build.is_some())
        });
        let settings = if any {
            mygs_runners::all_game_settings(&self.inputs.config_root()).unwrap_or_else(|e| {
                mygs_library::log::line(
                    "host",
                    &format!("myhost: game settings unreadable: {e:#}"),
                );
                BTreeMap::new()
            })
        } else {
            BTreeMap::new()
        };
        for ext in self.extensions.values_mut() {
            let (mut states, mut owner_inputs) = (BTreeMap::new(), BTreeMap::new());
            for (g, e) in &ext.games {
                let Some(v3) = ext.v3.get(&e.id) else {
                    continue;
                };
                let settings = settings
                    .get(&extension_game_id(g, e))
                    .cloned()
                    .unwrap_or_default();
                if let Some(state) = game_inputs::install_state(v3, &settings) {
                    states.insert(e.id.clone(), state);
                }
                if let Some(inputs) = game_inputs::owner_inputs(v3, &settings) {
                    owner_inputs.insert(e.id.clone(), inputs);
                }
            }
            ext.states = states;
            ext.owner_inputs = owner_inputs;
        }
    }

    /// The install state of an extension game that has inputs or a build.
    pub(crate) fn install_state(&self, entry: &Entry) -> Option<&game_inputs::InstallState> {
        self.extensions
            .get(entry.extension()?)?
            .states
            .get(&entry.game.source_id)
    }

    /// `(title id, name)` of a game for `host/metrics`, by `/mygs/v1` id.
    pub fn metrics_game(&self, id: &str) -> Option<(String, String)> {
        let e = self.entries.iter().find(|e| e.game_id == id)?;
        Some((
            e.ps5
                .as_ref()
                .map_or_else(|| e.game.source_id.clone(), |p| p.title_id.clone()),
            e.game.name.clone(),
        ))
    }

    /// Installed extensions for `/mygs/v1/extensions`: manifest facts, roles and status
    /// (`ready`, `error` or `update-required`). Never carries a setting value.
    pub fn extension_list(&self) -> Value {
        let list: Vec<Value> = self
            .extensions
            .iter()
            .map(|(id, e)| {
                json!({
                    "id": id,
                    "name": e.meta.name,
                    "version": e.meta.version,
                    "license": e.meta.license,
                    "roles": e.roles,
                    "status": if e.meta.update_required {
                        "update-required"
                    } else if e.available {
                        "ready"
                    } else {
                        "error"
                    },
                    "source_url": e.meta.source_url,
                    "method": e.meta.method,
                    "previous_version": e.meta.previous_version,
                    "prerelease": e.meta.prerelease,
                    "disabled": e.meta.disabled,
                    "update": {
                        "available": e.meta.update.as_ref().is_some_and(|u| u.available),
                        "version": e.meta.update.as_ref().and_then(|u| u.version.clone()),
                        "tag": e.meta.update.as_ref().and_then(|u| u.tag.clone()),
                        "channel": e.meta.update.as_ref().and_then(|u| u.channel.clone()),
                        "prerelease": e.meta.update.as_ref().is_some_and(|u| u.prerelease),
                        "agreed": e.meta.update.as_ref().and_then(|u| u.agreed.clone()),
                        "checked_at": e.meta.update.as_ref().and_then(|u| u.checked_at.clone()),
                        "skipped": e.meta.update.as_ref().and_then(|u| u.skipped.clone()),
                    },
                    "icons": e.icon_ids(),
                    "badge": e.meta.badge.as_ref().map(|(key, _)| key),
                    "recomp": e.meta.recomp,
                })
            })
            .collect();
        json!({"extensions": list})
    }

    /// Ids of the installed extensions.
    pub fn extension_ids(&self) -> Vec<String> {
        self.extensions.keys().cloned().collect()
    }

    /// Record the result of an update check without reloading.
    pub fn set_update(&mut self, id: &str, info: Option<mygs_extension::install::UpdateInfo>) {
        if let Some(e) = self.extensions.get_mut(id) {
            e.meta.update = info;
        }
    }

    /// Whether the installed version is a test release, as a new release list says.
    pub fn set_prerelease(&mut self, id: &str, prerelease: bool) {
        if let Some(e) = self.extensions.get_mut(id) {
            e.meta.prerelease = prerelease;
        }
    }

    /// Whether extension `id` is disabled.
    pub fn is_disabled(&self, id: &str) -> bool {
        self.extensions.get(id).is_some_and(|e| e.meta.disabled)
    }

    /// `/mygs/v1` ids of the games of extension `id`, as last listed.
    pub fn game_ids_of(&self, id: &str) -> Vec<String> {
        self.entries
            .iter()
            .filter(|e| e.extension() == Some(id))
            .map(|e| e.game_id.clone())
            .collect()
    }

    /// Whether `id` (a `/mygs/v1` id) is a game, or the launcher, of a disabled extension.
    pub fn is_disabled_game(&self, id: &str) -> bool {
        self.disabled_games.contains(id)
            || self.launcher_ext(id).is_some_and(|e| self.is_disabled(e))
    }

    /// Forget the page, the cached game pages, icons and images of `id` (its files
    /// were replaced), and its page cache file.
    pub fn clear_page(&mut self, id: &str) {
        if let Some(e) = self.extensions.get_mut(id) {
            drop_cached_page(e, None);
            e.pages.clear();
            e.icons.clear();
            e.images.clear();
            if let Some(ext) = e.data.parent() {
                let _ = std::fs::remove_file(ext.join(mygs_extension::install::PAGE_CACHE));
            }
        }
    }

    /// The adapter and the adapter's game id of an enabled extension game, by game id.
    /// A launcher session's adapter game is `""`.
    pub fn session_target(&self, game_id: &str) -> Option<(std::sync::Arc<Supervisor>, String)> {
        if let Some(ext) = self.launcher_ext(game_id) {
            return Some((self.extensions[ext].supervisor.clone(), String::new()));
        }
        let e = self.entries.iter().find(|e| e.game_id == game_id)?;
        let ext = self.extensions.get(e.extension()?)?;
        Some((ext.supervisor.clone(), e.game.source_id.clone()))
    }

    /// The adapter of an installed extension, to call without holding the library lock.
    #[doc(hidden)]
    pub fn supervisor(&self, id: &str) -> Option<std::sync::Arc<Supervisor>> {
        self.extensions.get(id).map(|e| e.supervisor.clone())
    }

    /// The adapter and badge icon key of an enabled extension of the `store` type.
    pub fn store_extension(
        &self,
        id: &str,
    ) -> Option<(std::sync::Arc<Supervisor>, Option<String>)> {
        let e = self.extensions.get(id)?;
        (e.roles.iter().any(|r| r == "store") && !e.meta.disabled && !e.meta.update_required).then(
            || {
                (
                    e.supervisor.clone(),
                    e.meta.badge.as_ref().map(|(k, _)| k.clone()),
                )
            },
        )
    }

    pub fn games(&self) -> Vec<LibraryGame> {
        self.entries.iter().map(|e| e.game.clone()).collect()
    }

    /// `(game id, name)` per game, for the QUIC `Action::List` reply.
    pub fn game_infos(&self) -> Vec<GameInfo> {
        self.entries
            .iter()
            .map(|e| GameInfo {
                id: e.game_id.clone(),
                name: e.game.name.clone(),
            })
            .collect()
    }
}

/// The library id of an extension game: a PS5 game's 64-hex id itself, else
/// `sha256("<ext>/<id>")` (the play record key).
pub(super) fn extension_game_id(
    g: &LibraryGame,
    e: &mygs_extension::protocol::GameEntry,
) -> String {
    if e.platform == "ps5" && files::hex64(&e.id) {
        e.id.clone()
    } else {
        sha256_hex(&g.id)
    }
}

#[cfg(test)]
mod cover_pass_tests {
    use super::cover_source::CoverCache;
    use super::files::{NO_FETCH, write_private};
    use super::routes::ArtSource;
    use super::routes::cover_tests::{epic, owned_steam, png_of};
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    #[test]
    fn a_new_capsule_path_retries_an_older_steam_cover_miss() {
        let temp = tempfile::tempdir().unwrap();
        let cache = CoverCache::new(temp.path().join("art"));
        cache.store("own:steam:7", None);
        let mut requests = 0;
        let candidates = || vec![("Fixture".into(), owned_steam(temp.path(), "7"))];
        let mut run = || {
            super::cover_pass_with(
                candidates(),
                &cache,
                &AtomicBool::new(false),
                |_, _, _| false,
                |_| {
                    requests += 1;
                    Some(super::files::Fetched::Status(404))
                },
                |_, _| super::cover_source::Outcome::Skipped,
            );
        };
        run();
        run();
        assert_eq!(requests, 1, "retry once for the newly named capsule");
        assert!(cache.known("own:steam:7:abc/library_capsule.jpg"));
    }

    /// Games that need nothing cost no request and no wait: own covers on disk (Steam
    /// downloaded, Epic portrait), names the cache knows (`Hit`, `Miss`), names too short to
    /// search. Any fetch would panic here.
    #[test]
    fn settled_games_are_skipped_without_requests_or_waits() {
        let temp = tempfile::tempdir().unwrap();
        let tall = png_of(300, 450);
        let cache = CoverCache::new(temp.path().join("art"));
        cache.store("found game", Some(&tall));
        cache.store("missing game", None);
        let mut candidates = Vec::new();
        for i in 0..200 {
            let app = (1000 + i).to_string();
            let key = format!(
                "{}.image",
                mygs_library::sha256_hex(&format!("epicgames:steam-{app}-abc/library_capsule.jpg"))
            );
            write_private(&temp.path().join("steam/art"), &key, &tall).unwrap();
            candidates.push((format!("Steam {i}"), owned_steam(temp.path(), &app)));
            candidates.push(("Found Game".to_owned(), ArtSource::None));
            candidates.push(("Missing Game: Demo".to_owned(), ArtSource::None));
            candidates.push(("Ys".to_owned(), ArtSource::None));
        }
        let epic_key = format!("{}.image", mygs_library::sha256_hex("epicgames:fortnite"));
        write_private(&temp.path().join("epic/art"), &epic_key, &tall).unwrap();
        candidates.push(("Fortnite".to_owned(), epic(temp.path(), "fortnite")));
        NO_FETCH.set(true);
        let started = Instant::now();
        let settings = temp.path().join("metadata.json");
        super::cover_pass(
            candidates,
            cache,
            &AtomicBool::new(false),
            None,
            settings,
            None,
            Vec::new(),
            super::PassPlan::detached(),
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        NO_FETCH.set(false);
    }

    /// Games whose own cover cannot be used (a URL off the allow-list) go on to the name
    /// search; they are not network failures and do not end the pass.
    #[test]
    fn unusable_own_covers_still_get_searched_by_name() {
        use super::cover_source::Outcome;
        let temp = tempfile::tempdir().unwrap();
        let cache = CoverCache::new(temp.path().join("art"));
        let off_list = |app: &str| ArtSource::Epic {
            root: temp.path().join("epic"),
            app: app.into(),
            url: Some(format!("https://images.example.com/{app}.png")),
            portrait_only: true,
            public: false,
        };
        let candidates = ["Alpha Game", "Beta Game", "Gamma Game", "Delta Game"]
            .iter()
            .map(|name| (name.to_string(), off_list(&name.to_lowercase())))
            .collect();
        let mut searched = Vec::new();
        NO_FETCH.set(true);
        super::cover_pass_with(
            candidates,
            &cache,
            &AtomicBool::new(false),
            |_, _, _| false,
            |own| own.fetch_own_cover(),
            |name, _| {
                searched.push(name.to_owned());
                Outcome::None
            },
        );
        NO_FETCH.set(false);
        assert_eq!(
            searched,
            ["Alpha Game", "Beta Game", "Gamma Game", "Delta Game"]
        );
    }

    /// Three network failures of games' own covers in a row still end the pass.
    #[test]
    fn transient_own_cover_failures_end_the_pass() {
        use super::cover_source::Outcome;
        use super::files::Fetched;
        let temp = tempfile::tempdir().unwrap();
        let cache = CoverCache::new(temp.path().join("art"));
        let candidates = (0..5)
            .map(|i| {
                (
                    format!("Game Number {i}"),
                    epic(temp.path(), &format!("g{i}")),
                )
            })
            .collect();
        let mut asked = 0;
        let mut searched = 0;
        super::cover_pass_with(
            candidates,
            &cache,
            &AtomicBool::new(false),
            |_, _, _| false,
            |_| {
                asked += 1;
                Some(if asked == 1 {
                    Fetched::Status(403)
                } else {
                    Fetched::Failed
                })
            },
            |_, _| {
                searched += 1;
                Outcome::None
            },
        );
        assert_eq!((asked, searched), (3, 0));
    }

    /// Store hero failures count toward the covers' back-off: three in a row, or one 429,
    /// end the hero requests and the name searches.
    #[test]
    fn store_hero_failures_share_the_covers_back_off() {
        use super::cover_source::Outcome;
        use super::files::Fetched;
        let temp = tempfile::tempdir().unwrap();
        let cache = CoverCache::new(temp.path().join("art"));
        for (answer, expected) in [(Fetched::Failed, (3, 2)), (Fetched::Status(429), (1, 0))] {
            let candidates = (0..5)
                .map(|i| (format!("Game Number {i}"), super::routes::ArtSource::None))
                .collect();
            let (mut asked, mut searched) = (0, 0);
            super::cover_pass_each(
                candidates,
                &cache,
                &AtomicBool::new(false),
                |_, _, _| false,
                |_| None,
                |_| {
                    asked += 1;
                    Some(answer.clone())
                },
                |_, _| {
                    searched += 1;
                    Outcome::Skipped
                },
                |_, _, _| {},
            );
            assert_eq!((asked, searched), expected);
        }
    }

    /// The game's own cover: definite answers go on to the name search, transient ones
    /// count toward the back-off, and 429 or 5xx end the pass.
    #[test]
    fn own_cover_outcomes_are_definite_or_transient() {
        use super::cover_source::{OwnCover, own_cover};
        use super::files::Fetched;
        assert_eq!(own_cover(&Fetched::Body(png_of(300, 450))), OwnCover::Got);
        for definite in [
            Fetched::Unusable,
            Fetched::Status(404),
            Fetched::Status(410),
            Fetched::Status(301),
        ] {
            assert_eq!(own_cover(&definite), OwnCover::Definite, "{definite:?}");
        }
        for transient in [Fetched::Failed, Fetched::Status(403)] {
            assert_eq!(own_cover(&transient), OwnCover::Transient, "{transient:?}");
        }
        for halt in [
            Fetched::Status(429),
            Fetched::Status(500),
            Fetched::Status(503),
        ] {
            assert_eq!(own_cover(&halt), OwnCover::Halt, "{halt:?}");
        }
    }

    /// A stopped pass makes no request, even for a game that needs one.
    #[test]
    fn a_stopped_pass_fetches_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let cache = CoverCache::new(temp.path().join("art"));
        let candidates = vec![
            ("Portal 2".to_owned(), owned_steam(temp.path(), "620")),
            ("Half-Life 2".to_owned(), ArtSource::None),
        ];
        NO_FETCH.set(true);
        let settings = temp.path().join("metadata.json");
        super::cover_pass(
            candidates,
            cache,
            &AtomicBool::new(true),
            None,
            settings,
            None,
            Vec::new(),
            super::PassPlan::detached(),
        );
        NO_FETCH.set(false);
    }

    /// With the owner's `steam-store` switch off, no game is searched by name.
    #[test]
    fn steam_store_switch_off_searches_nothing_by_name() {
        let temp = tempfile::tempdir().unwrap();
        let cache = CoverCache::new(temp.path().join("art"));
        let settings = crate::metadata::settings::path(temp.path());
        let mut switches = crate::metadata::settings::Settings::default();
        switches.set(crate::metadata::STEAM_STORE, false);
        switches.save(&settings).unwrap();
        let candidates = vec![("Half-Life 2".to_owned(), ArtSource::None)];
        NO_FETCH.set(true);
        super::cover_pass(
            candidates,
            cache,
            &AtomicBool::new(false),
            None,
            settings,
            None,
            Vec::new(),
            super::PassPlan::detached(),
        );
        NO_FETCH.set(false);
    }

    /// Per game: its own cover, then matching and source art, then the name search, so
    /// the first covers never wait for the whole library to be matched.
    #[test]
    fn matching_runs_per_game_before_its_cover() {
        use super::cover_source::Outcome;
        let temp = tempfile::tempdir().unwrap();
        let cache = CoverCache::new(temp.path().join("art"));
        // Alpha has an own cover to download that turns out not to be there.
        let candidates = vec![
            ("Alpha Game".to_owned(), epic(temp.path(), "alpha")),
            ("Beta Game".to_owned(), ArtSource::None),
            ("Gamma Game".to_owned(), ArtSource::None),
        ];
        let events = std::cell::RefCell::new(Vec::new());
        super::cover_pass_with(
            candidates,
            &cache,
            &AtomicBool::new(false),
            |index, has_cover, _| {
                events.borrow_mut().push(format!("match {index}"));
                // Gamma gets a source cover, so it is not searched by name.
                !has_cover && index == 2
            },
            |_| {
                events.borrow_mut().push("own".into());
                Some(super::files::Fetched::Status(404))
            },
            |name, _| {
                events.borrow_mut().push(format!("cover {name}"));
                Outcome::None
            },
        );
        assert_eq!(
            events.into_inner(),
            [
                "own",
                "match 0",
                "cover Alpha Game",
                "match 1",
                "cover Beta Game",
                "match 2"
            ]
        );
    }

    /// The search by name runs where `each` places it (the Steam store's place in the
    /// owner's order), once per game; a cover it finds ends the game's cover search, and a
    /// game `each` did not search is searched after it when it still has no cover.
    #[test]
    fn the_search_by_name_runs_in_its_place_once() {
        use super::cover_source::Outcome;
        let temp = tempfile::tempdir().unwrap();
        let cache = CoverCache::new(temp.path().join("art"));
        let candidates = vec![
            ("Alpha Game".to_owned(), ArtSource::None),
            ("Beta Game".to_owned(), ArtSource::None),
        ];
        let events = std::cell::RefCell::new(Vec::new());
        super::cover_pass_with(
            candidates,
            &cache,
            &AtomicBool::new(false),
            |index, _, name_search| {
                events.borrow_mut().push(format!("match {index}"));
                if index == 0 {
                    let found = name_search();
                    events.borrow_mut().push(format!("in place {found}"));
                    found
                } else {
                    false
                }
            },
            |_| None,
            |name, _| {
                events.borrow_mut().push(format!("cover {name}"));
                if name == "Alpha Game" {
                    Outcome::Found
                } else {
                    Outcome::None
                }
            },
        );
        assert_eq!(
            events.into_inner(),
            [
                "match 0",
                "cover Alpha Game",
                "in place true",
                "match 1",
                "cover Beta Game"
            ]
        );
    }

    /// M1: while a game's own cover is still to be downloaded (its fetch failed for now),
    /// it is treated as having one: no source cover is taken in its place.
    #[test]
    fn a_pending_own_cover_takes_no_source_cover() {
        use super::cover_source::Outcome;
        use super::files::Fetched;
        let temp = tempfile::tempdir().unwrap();
        let cache = CoverCache::new(temp.path().join("art"));
        let candidates = vec![("Alpha Game".to_owned(), epic(temp.path(), "alpha"))];
        let mut seen = Vec::new();
        super::cover_pass_with(
            candidates,
            &cache,
            &AtomicBool::new(false),
            |_, has_cover, _| {
                seen.push(has_cover);
                false
            },
            |_| Some(Fetched::Failed),
            |_, _| Outcome::None,
        );
        assert_eq!(seen, [true]);
    }

    /// I2, M3, M7: a pass over Steam games with their capsules on disk. Neither takes a
    /// grid (Review Focus 5); the one without a hero of its own gets SteamGridDB's, the one
    /// with a hero does not; a source image nothing refers to any more is deleted.
    #[test]
    fn steam_games_with_capsules_take_only_the_banner_they_lack() {
        use super::files::{Fetched, Request};
        use super::{Art, Entry, HostLibrary, LibraryInputs};
        let temp = tempfile::tempdir().unwrap();
        let inputs = LibraryInputs {
            launcher_ini: temp.path().join("Kyty.ini"),
            local_games: temp.path().join("config/mygs/local-games.json"),
            extensions: temp.path().join("extensions"),
            data_home: temp.path().join("data"),
        };
        let mut switches = crate::metadata::settings::Settings::default();
        switches.set(crate::metadata::STEAMGRIDDB, true);
        switches.set(crate::metadata::STEAM_STORE, false);
        switches.save(&inputs.metadata_settings()).unwrap();
        let client = temp.path().join("client");
        let cache_dir = client.join("appcache/librarycache");
        let (capsule, hero) = (png_of(600, 900), png_of(1920, 620));
        write_private(&cache_dir.join("100"), "library_600x900.jpg", &capsule).unwrap();
        write_private(&cache_dir.join("200"), "library_600x900.jpg", &capsule).unwrap();
        write_private(&cache_dir.join("200"), "library_hero.jpg", &hero).unwrap();
        // A downloaded image nothing refers to.
        let art = CoverCache::new(inputs.cover_cache());
        art.store_source("https://cdn2.steamgriddb.com/grid/stale.png", &capsule)
            .unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let log = requests.clone();
        let source_hero = png_of(1920, 621);
        let served = source_hero.clone();
        let fetch: crate::metadata::Fetch = std::sync::Arc::new(move |request: &Request| {
            log.lock().unwrap().push(request.url.to_owned());
            let api = "https://www.steamgriddb.com/api/v2/";
            let body = |text: &str| Fetched::Body(text.as_bytes().to_vec());
            match request.url.strip_prefix(api) {
                Some("games/steam/100") => body(r#"{"data":{"id":5100}}"#),
                Some("games/steam/200") => body(r#"{"data":{"id":5200}}"#),
                Some(path) if path.starts_with("heroes/game/5100?") => body(
                    r#"{"data":[{"id":7,"score":1,"url":"https://cdn2.steamgriddb.com/hero/h100.png"}]}"#,
                ),
                Some(_) => body(r#"{"data":[]}"#),
                None if request.url == "https://cdn2.steamgriddb.com/hero/h100.png" => {
                    Fetched::Body(served.clone())
                }
                None => Fetched::Status(404),
            }
        });
        let metadata = crate::metadata::Metadata::new(&temp.path().join("config/mygs"));
        let mut library = HostLibrary::new(inputs, mygs_extension::supervisor::Timeouts::default());
        library.steam_roots = vec![client];
        for (app, id) in [("100", "a1"), ("200", "b2")] {
            library.entries.push(Entry {
                game: mygs_library::LibraryGame {
                    id: format!("steam:{app}"),
                    source: "steam".into(),
                    source_id: app.into(),
                    name: format!("Steam Game {app}"),
                    identity: None,
                    ids: Vec::new(),
                    installed: true,
                    controllers: None,
                    launch_ready: true,
                    readiness_reason: String::new(),
                },
                game_id: id.repeat(32),
                ps5: None,
                art: Art::Steam {
                    app: app.into(),
                    assets: None,
                },
            });
        }
        library.set_matching(metadata.matching_with(crate::metadata::testing::keyring(), fetch));
        library.cover_fetch = true;
        NO_FETCH.set(true);
        library.start_cover_fetch(true);
        let worker = library.cover_worker.take().unwrap();
        worker.thread.join().unwrap();
        // The app is told which game took new art, and of which kind.
        assert_eq!(
            library.changes().since(Some(0))["art"],
            serde_json::json!([{"id": "a1".repeat(32), "kinds": ["background"]}])
        );
        // A reload with the same games starts no pass over them again.
        let asked = requests.lock().unwrap().len();
        library.start_cover_fetch(false);
        assert!(library.cover_worker.is_none());
        assert_eq!(requests.lock().unwrap().len(), asked);
        NO_FETCH.set(false);
        let requests = requests.lock().unwrap();
        assert!(
            !requests.iter().any(|u| u.contains("/grids/")),
            "{requests:?}"
        );
        assert!(requests.iter().any(|u| u.contains("heroes/game/5100?")));
        assert!(!requests.iter().any(|u| u.contains("heroes/game/5200")));
        library.request_pass();
        let background = |id: &str| library.art(&id.repeat(32), "background", None).body;
        assert_eq!(background("a1"), source_hero);
        assert_eq!(background("b2"), hero);
        let cover = |id: &str| library.art(&id.repeat(32), "cover", None).body;
        assert_eq!(cover("a1"), capsule);
        // The stale download is gone; the hero in use stays.
        assert!(!art.has_source("https://cdn2.steamgriddb.com/grid/stale.png"));
        assert!(art.has_source("https://cdn2.steamgriddb.com/hero/h100.png"));
    }

    /// With no online source on, an unmatched Steam game still takes Steam's logo (here
    /// from the client cache, so nothing is asked): the library says so, the art route
    /// serves it and the app is told.
    #[test]
    fn a_pass_without_online_sources_gives_a_steam_game_its_logo() {
        use super::files::Fetched;
        use super::{Art, Entry, HostLibrary, LibraryInputs};
        let temp = tempfile::tempdir().unwrap();
        let inputs = LibraryInputs {
            launcher_ini: temp.path().join("Kyty.ini"),
            local_games: temp.path().join("config/mygs/local-games.json"),
            extensions: temp.path().join("extensions"),
            data_home: temp.path().join("data"),
        };
        let mut switches = crate::metadata::settings::Settings::default();
        for source in [crate::metadata::IGDB, crate::metadata::STEAMGRIDDB] {
            switches.set(source, false);
        }
        switches.save(&inputs.metadata_settings()).unwrap();
        let client = temp.path().join("client");
        let logo = b"\x89PNG\r\n\x1a\n the logo".to_vec();
        write_private(
            &client.join("appcache/librarycache/300/ab12"),
            "logo.png",
            &logo,
        )
        .unwrap();
        let fetch: crate::metadata::Fetch =
            std::sync::Arc::new(|_: &super::files::Request| Fetched::Status(404));
        let metadata = crate::metadata::Metadata::new(&temp.path().join("config/mygs"));
        let mut library = HostLibrary::new(inputs, mygs_extension::supervisor::Timeouts::default());
        library.steam_roots = vec![client];
        library.entries.push(Entry {
            game: mygs_library::LibraryGame {
                id: "steam:300".into(),
                source: "steam".into(),
                source_id: "300".into(),
                name: "Steam Game 300".into(),
                identity: None,
                ids: Vec::new(),
                installed: true,
                controllers: None,
                launch_ready: true,
                readiness_reason: String::new(),
            },
            game_id: "c3".repeat(32),
            ps5: None,
            art: Art::Steam {
                app: "300".into(),
                assets: None,
            },
        });
        library.set_matching(metadata.matching_with(crate::metadata::testing::keyring(), fetch));
        library.cover_fetch = true;
        NO_FETCH.set(true);
        library.start_cover_fetch(true);
        library.cover_worker.take().unwrap().thread.join().unwrap();
        NO_FETCH.set(false);
        assert_eq!(
            library.changes().since(Some(0))["art"],
            serde_json::json!([{"id": "c3".repeat(32), "kinds": ["logo"]}])
        );
        assert_eq!(library.art(&"c3".repeat(32), "logo", None).body, logo);
        // `mark` is the same logo, fit in 640x360 (this one has no size to scale).
        assert_eq!(library.art(&"c3".repeat(32), "mark", None).body, logo);
        assert_eq!(
            library.library_body(None, &Default::default())["games"][0]["logo"],
            true
        );
    }

    /// A reload's pass goes through only new and changed games; nothing starts over.
    #[test]
    fn a_reload_pass_takes_only_new_then_changed_games_and_keeps_the_running_ones() {
        let book = std::sync::Arc::new(std::sync::Mutex::new(super::PassBook::default()));
        let games = |list: &[(&str, u64)]| -> Vec<(String, u64)> {
            list.iter()
                .map(|(id, mark)| ((*id).to_owned(), *mark))
                .collect()
        };
        let plan = |chosen: &[usize], games: &[(String, u64)], generation| super::PassPlan {
            games: chosen.iter().map(|&i| games[i].clone()).collect(),
            book: book.clone(),
            generation,
            feed: Default::default(),
            settled: 0,
        };
        // The first pass is full.
        let first = games(&[("a", 1), ("b", 1), ("c", 1)]);
        let (chosen, generation, full) = book.lock().unwrap().choose(&first, false);
        assert_eq!((chosen.clone(), full), (vec![0, 1, 2], true));
        // A reload while it runs: nothing new, so no second pass over the same games.
        assert!(book.lock().unwrap().choose(&first, false).0.is_empty());
        // The pass goes through "a" and "b"; "b"'s requests ended early (kept for later).
        let running = plan(&chosen, &first, generation);
        running.settle(0, true);
        running.settle(1, false);
        // It stops before "c": "c" is left for the next pass too.
        running.release();
        // A reload with a new game "d" and a renamed "a": new first, then changed, then the
        // games not finished; nothing starts over from the first game.
        let next = games(&[("a", 2), ("b", 1), ("c", 1), ("d", 1)]);
        let (chosen, generation, full) = book.lock().unwrap().choose(&next, false);
        assert!(!full);
        assert_eq!(chosen, vec![1, 2, 3, 0]);
        let second = plan(&chosen, &next, generation);
        for at in 0..chosen.len() {
            second.settle(at, true);
        }
        assert!(book.lock().unwrap().choose(&next, false).0.is_empty());
        // A setting change asks for a full pass: every game again, and an older pass's
        // late report changes nothing.
        let (chosen, _, full) = book.lock().unwrap().choose(&next, true);
        assert_eq!((chosen.len(), full), (4, true));
        second.settle(0, true);
        assert!(book.lock().unwrap().done.is_empty());
    }

    /// A game whose own remote cover is not there is not asked again on the next scan.
    #[test]
    fn a_dead_own_cover_is_not_asked_again_every_scan() {
        use super::cover_source::Outcome;
        use super::files::Fetched;
        let temp = tempfile::tempdir().unwrap();
        let cache = CoverCache::new(temp.path().join("art"));
        let mut asked = 0;
        for _ in 0..2 {
            super::cover_pass_with(
                vec![("Alpha Game".to_owned(), epic(temp.path(), "alpha"))],
                &cache,
                &AtomicBool::new(false),
                |_, _, _| false,
                |_| {
                    asked += 1;
                    Some(Fetched::Status(404))
                },
                |_, _| Outcome::None,
            );
        }
        assert_eq!(asked, 1);
    }
}
