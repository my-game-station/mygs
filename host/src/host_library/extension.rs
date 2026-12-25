//! One installed extension: its supervised adapter, roots, page and last good game list.
use super::page::{KeyedImages, key_page};
use anyhow::{Context, Result};
use mygs_extension::install::{PAGE_CACHE, UpdateInfo};
use mygs_extension::protocol::{
    ASKS, DescribeParams, Event, GameEntry, JOBS, Roots, Values, ValuesGet, read_icon,
};
use mygs_extension::protocol3::GameEntryV3;
use mygs_extension::supervisor::Supervisor;
use mygs_library::LibraryGame;
use mygs_library::extension_source::library_games;
use mygs_page::validate::{PageKind, sanitize, value_items};
use mygs_page::{Description, Entry, Kind, Scope};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// The adapter is shared: calls run concurrently and never lock the library.
pub(super) type SharedSupervisor = Arc<Supervisor>;

/// A page cache file larger than this is ignored.
const MAX_PAGE_CACHE: u64 = 4 << 20;

/// Manifest facts shown in the emulator list.
#[derive(Clone, Debug)]
pub(super) struct Meta {
    pub(super) name: String,
    pub(super) version: String,
    pub(super) license: String,
    /// The repository the installed version came from (`.source.json`).
    pub(super) source_url: Option<String>,
    /// `release` or `source`, from `.source.json`.
    pub(super) method: Option<String>,
    pub(super) previous_version: Option<String>,
    /// The installed version is a test release.
    pub(super) prerelease: bool,
    pub(super) update: Option<UpdateInfo>,
    pub(super) disabled: bool,
    /// The installed manifest speaks an older protocol: never started, listed as such.
    pub(super) update_required: bool,
    /// The installed manifest's protocol, which keys the page cache.
    pub(super) protocol: u32,
    /// The manifest roles.
    pub(super) roles: Vec<String>,
    /// `/mygs/v1` ids of its games from before it was disabled (`.disabled` marker).
    pub(super) disabled_games: Vec<String>,
    /// A recomp: one game that the built-in reader runs.
    pub(super) recomp: bool,
    /// The manifest's `[assets] badge` as (key, install-relative path), `None` when unusable:
    /// the source tag on its games' covers. A recomp's is its own icon, whose path is relative
    /// to the extension's folder (`recomp_mark`).
    pub(super) badge: Option<(String, String)>,
    /// A recomp's source entry (`listing`): its game's name, console and pictures.
    pub(super) listing: Option<mygs_extension::sources::Entry>,
    /// The cached extension page read by the scan (blocking pool), used when a new
    /// `Extension` is made.
    pub(super) page_cache: Option<PageCache>,
}

/// Icons by what they decorate: a section or item id maps to a stable key (the first 16 hex
/// digits of the file's SHA-256) and the path inside the install folder.
pub(super) type IconSet = BTreeMap<String, (String, String)>;

/// The extension page and what goes with it, kept on disk so a disabled extension (never
/// started) still has its settings page: `<ext>/.page-cache.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct PageCache {
    /// The manifest version it was described by; another version's cache is ignored.
    pub(super) installed: String,
    /// Keyed source form.
    pub(super) page: Description,
    pub(super) icons: IconSet,
}

/// The file form: `PageCache` with the format and protocol it was written for.
#[derive(Serialize, Deserialize)]
struct CacheFile<C> {
    version: u32,
    protocol: u32,
    #[serde(flatten)]
    cache: C,
}

/// What was already complained about, so each such line is logged once.
static WARNED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Log `line()` the first time `key` is seen.
pub(super) fn log_once(key: String, line: impl FnOnce() -> String) {
    let fresh = WARNED.lock().unwrap_or_else(|e| e.into_inner()).insert(key);
    if fresh {
        mygs_library::log::line("host", &line());
    }
}

/// An icon or image key: the first 16 hex digits of the content's SHA-256.
pub(super) fn content_key(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The key of the icon at `relative` in `install`, or `None` (logged once) when it is not a
/// usable icon.
pub(super) fn icon_key(extension: &str, install: &Path, relative: &str) -> Option<String> {
    match read_icon(install, relative) {
        Ok(icon) => Some(content_key(&icon.data)),
        Err(e) => {
            log_once(format!("icon:{extension}:{relative}"), || {
                format!("myhost: extension {extension}: icon {relative} ignored: {e:#}")
            });
            None
        }
    }
}

/// Replace every section and item icon path of `page` with its key; an unusable icon is
/// dropped. Reads icon files, so it runs outside the library lock.
pub(super) fn key_icons(extension: &str, install: &Path, page: &mut Description) -> IconSet {
    let mut icons = IconSet::new();
    let mut key = |id: &str, icon: &mut Option<String>| {
        if let Some(rel) = icon.take()
            && let Some(k) = icon_key(extension, install, &rel)
        {
            *icon = Some(k.clone());
            icons.insert(id.to_owned(), (k, rel));
        }
    };
    for s in &mut page.sections {
        key(&s.id, &mut s.icon);
        for i in &mut s.items {
            key(&i.id, &mut i.icon);
        }
    }
    icons
}

pub(super) struct Extension {
    pub(super) meta: Meta,
    pub(super) install: PathBuf,
    pub(super) program: PathBuf,
    pub(super) data: PathBuf,
    pub(super) supervisor: SharedSupervisor,
    /// A recomp's `{install}` and `{data}`: the game location paths its reader answers use.
    pub(super) roots_override: Option<(PathBuf, PathBuf)>,
    /// The adapter's events (`library.changed`, `page.changed`, `settings.changed`).
    pub(super) events: tokio::sync::broadcast::Receiver<Event>,
    /// Held across one page write (describe, check, write, describe again).
    pub(super) write: Arc<tokio::sync::Mutex<()>>,
    /// The manifest roles.
    pub(super) roles: Vec<String>,
    /// The extension's own settings page, keyed source form. `None` until described.
    pub(super) page: Option<Description>,
    /// Game pages by adapter game id, keyed source form.
    pub(super) pages: BTreeMap<String, Description>,
    /// Raised whenever pages are dropped: a page described before that is not cached.
    pub(super) page_epoch: u64,
    /// Feature state of the in-memory pages. Disk caches predate this negotiation.
    pub(super) jobs_feature: Option<bool>,
    /// Asks questions before Play (feature `asks`), as last listed.
    pub(super) asks: bool,
    /// Icons of the pages: the extension page's by section or item id, a game page's by
    /// `<adapter game id>/<id>` (ids never hold a `/`).
    pub(super) icons: IconSet,
    /// Card image key to absolute path.
    pub(super) images: BTreeMap<String, PathBuf>,
    /// Card image keys by file (path, size, modified), so a file is hashed once.
    pub(super) image_keys: HashMap<(PathBuf, u64, SystemTime), String>,
    pub(super) roots: Roots,
    pub(super) games: Vec<(LibraryGame, GameEntry)>,
    /// Protocol 3 entries by adapter game id (inputs, build, channels, mods).
    pub(super) v3: BTreeMap<String, GameEntryV3>,
    /// Install states from inputs and builds, by adapter game id; set by `rebuild`.
    pub(super) states: BTreeMap<String, super::game_inputs::InstallState>,
    /// Every declared input as the owner's entry lists it, by adapter game id; set by `rebuild`.
    pub(super) owner_inputs: BTreeMap<String, serde_json::Value>,
    /// Why entries of the last good `library.list` were rejected.
    pub(super) rejected: Vec<String>,
    pub(super) available: bool,
    /// Why the scan marked this recomp unavailable (its data folder could not be made).
    pub(super) scan_failure: Option<String>,
    /// The last library failure logged, so a failure that repeats is logged once.
    pub(super) logged_failure: Option<String>,
}

/// One extension to refresh, taken out of the library so the refresh runs without its lock.
pub(super) struct Refresh {
    pub(super) id: String,
    pub(super) install: PathBuf,
    pub(super) data: PathBuf,
    pub(super) supervisor: SharedSupervisor,
    /// A disabled or update-required extension is not asked for anything and its adapter is
    /// stopped.
    pub(super) skip: bool,
    /// A recomp's `{install}` and `{data}` roots.
    pub(super) roots_override: Option<(PathBuf, PathBuf)>,
}

pub(super) struct Fetched {
    games: Vec<(LibraryGame, GameEntry)>,
    v3: BTreeMap<String, GameEntryV3>,
    roots: Roots,
    rejected: Vec<String>,
    /// The described extension page (keyed), its icons and card images; `None` when it was not
    /// described.
    page: Option<(Description, IconSet, KeyedImages)>,
    /// The refresh asked nothing (disabled): keep what was known.
    skipped: bool,
    jobs: bool,
    asks: bool,
}

impl Fetched {
    fn skipped() -> Self {
        Self {
            games: Vec::new(),
            v3: BTreeMap::new(),
            roots: Roots {
                install: PathBuf::new(),
                data: PathBuf::new(),
                user: Vec::new(),
                generated: BTreeMap::new(),
                builds: Vec::new(),
                games: Vec::new(),
            },
            rejected: Vec::new(),
            page: None,
            skipped: true,
            jobs: false,
            asks: false,
        }
    }
}

impl Extension {
    pub(super) fn new(
        install: PathBuf,
        data: PathBuf,
        program: PathBuf,
        supervisor: Supervisor,
        mut meta: Meta,
    ) -> Self {
        let roots = Roots {
            install: install.clone(),
            data: data.clone(),
            user: Vec::new(),
            generated: BTreeMap::new(),
            builds: Vec::new(),
            games: Vec::new(),
        };
        // The last good page survives a restart, so a disabled extension (whose adapter is not
        // started) still has its settings page.
        let (page, icons) = match meta.page_cache.take() {
            Some(c) => (Some(c.page), c.icons),
            None => (None, IconSet::new()),
        };
        let events = supervisor.subscribe();
        Self {
            roles: meta.roles.clone(),
            meta,
            install,
            data,
            program,
            supervisor: Arc::new(supervisor),
            roots_override: None,
            events,
            write: Default::default(),
            page,
            pages: BTreeMap::new(),
            page_epoch: 0,
            jobs_feature: None,
            asks: false,
            icons,
            images: BTreeMap::new(),
            image_keys: HashMap::new(),
            roots,
            games: Vec::new(),
            v3: BTreeMap::new(),
            states: BTreeMap::new(),
            owner_inputs: BTreeMap::new(),
            rejected: Vec::new(),
            available: false,
            scan_failure: None,
            logged_failure: None,
        }
    }

    /// A recomp's game folder is a game root and its data folder a user root; the
    /// extension's own version and data folders stay its install and data roots.
    pub(super) fn with_roots(mut self, install: PathBuf, data: PathBuf) -> Self {
        self.roots.games.push(install.clone());
        self.roots.user.push(data.clone());
        self.roots_override = Some((install, data));
        self
    }

    pub(super) fn refresh_job(&self, id: &str) -> Refresh {
        Refresh {
            id: id.into(),
            install: self.install.clone(),
            data: self.data.clone(),
            supervisor: self.supervisor.clone(),
            skip: self.meta.disabled || self.meta.update_required,
            roots_override: self.roots_override.clone(),
        }
    }

    /// Icon ids for the list: section and item ids of the extension page to their icon keys.
    pub(super) fn icon_ids(&self) -> BTreeMap<&str, &str> {
        self.page_icons()
            .map(|(id, (key, _))| (id.as_str(), key.as_str()))
            .collect()
    }

    /// The extension page's icons (not a game page's).
    pub(super) fn page_icons(&self) -> impl Iterator<Item = (&String, &(String, String))> {
        self.icons.iter().filter(|(id, _)| !id.contains('/'))
    }

    /// The install-relative path of the icon (or the badge) with this key.
    pub(super) fn icon_path(&self, key: &str) -> Option<&str> {
        self.icons
            .values()
            .chain(&self.meta.badge)
            .find(|(k, _)| k == key)
            .map(|(_, rel)| rel.as_str())
    }

    /// Take a refresh result in. A failure keeps the last good list. Cached game pages are
    /// dropped either way.
    pub(super) fn apply(&mut self, id: &str, result: Result<Fetched>) {
        self.pages.clear();
        self.page_epoch += 1;
        if result.is_ok() {
            self.logged_failure = None;
        }
        match result {
            Ok(fetched) if fetched.skipped => self.available = true,
            Ok(fetched) => {
                for r in &fetched.rejected {
                    mygs_library::log::line("host", &format!("myhost: {r}"));
                }
                self.jobs_feature = Some(fetched.jobs);
                self.asks = fetched.asks;
                self.games = fetched.games;
                self.v3 = fetched.v3;
                self.roots = fetched.roots;
                self.rejected = fetched.rejected;
                match fetched.page {
                    Some((page, icons, (images, hashed))) => {
                        self.images.extend(images);
                        self.image_keys.extend(hashed);
                        if self.page.as_ref() != Some(&page) || !self.page_icons().eq(icons.iter())
                        {
                            write_page_cache(
                                &self.data,
                                self.meta.protocol,
                                &PageCache {
                                    installed: self.meta.version.clone(),
                                    page: page.clone(),
                                    icons: icons.clone(),
                                },
                            );
                        }
                        self.page = Some(page);
                        self.icons = icons;
                    }
                    // Not described (no `page` feature, or it failed): no settings page.
                    None => {
                        self.page = None;
                        self.icons = IconSet::new();
                    }
                }
                self.available = true;
            }
            Err(e) => {
                // Keep the last good list; its games are shown as unavailable.
                let text = format!("{e:#}");
                if self.logged_failure.as_ref() != Some(&text) {
                    mygs_library::log::line(
                        "host",
                        &format!("myhost: extension {id} library failed: {text}"),
                    );
                    self.logged_failure = Some(text);
                }
                self.available = false;
            }
        }
        if self.scan_failure.is_some() {
            self.available = false;
        }
    }
}

/// Refresh every job at once; no lock is held across the adapter calls.
pub(super) async fn refresh_all(jobs: Vec<Refresh>) -> Vec<(String, Result<Fetched>)> {
    let mut set = tokio::task::JoinSet::new();
    for job in jobs {
        set.spawn(async move {
            if job.skip {
                // No library, no page; a running adapter (a settings call) stops.
                job.supervisor.stop().await;
                return (job.id, Ok(Fetched::skipped()));
            }
            job.supervisor.reap_idle().await;
            let result = fetch(
                &job.supervisor,
                &job.id,
                &job.install,
                &job.data,
                job.roots_override.as_ref(),
            )
            .await;
            for w in job.supervisor.take_warnings().await {
                mygs_library::log::line("host", &format!("myhost: extension {}: {w}", job.id));
            }
            (job.id, result)
        });
    }
    let mut out = Vec::new();
    while let Some(done) = set.join_next().await {
        if let Ok(done) = done {
            out.push(done);
        }
    }
    out
}

/// `page.describe {}` sanitised as an extension page (keyed by `key_page` once its roots are known).
async fn describe_extension(supervisor: &Supervisor, id: &str) -> Result<Description> {
    let reply = supervisor
        .call(
            "page.describe",
            serde_json::to_value(DescribeParams::default())?,
        )
        .await?;
    let source: Description =
        serde_json::from_value(reply).context("invalid page.describe reply")?;
    let (page, warnings) = sanitize(source, PageKind::Extension)?;
    for w in warnings {
        mygs_library::log::line("host", &format!("myhost: extension {id}: page: {w}"));
    }
    Ok(page)
}

async fn fetch(
    supervisor: &Supervisor,
    id: &str,
    install: &Path,
    data: &Path,
    roots_override: Option<&(PathBuf, PathBuf)>,
) -> Result<Fetched> {
    let hello = supervisor.hello().await?;
    let asks = hello.has(ASKS);
    let jobs = hello.has(JOBS);
    // A `values.get` failure fails the refresh, so the last good list is kept.
    let machine = if hello.has("values") {
        let params = ValuesGet {
            scope: Scope::Machine,
            game: None,
        };
        let reply = supervisor
            .call("values.get", serde_json::to_value(params)?)
            .await?;
        serde_json::from_value::<Values>(reply)
            .context("invalid values.get reply")?
            .values
    } else {
        BTreeMap::new()
    };
    // A page that cannot be described leaves the settings page unset; the library still loads.
    let page = if hello.has("page") {
        describe_extension(supervisor, id)
            .await
            .inspect_err(|e| {
                mygs_library::log::line(
                    "host",
                    &format!("myhost: extension {id}: page ignored: {e:#}"),
                )
            })
            .ok()
    } else {
        None
    };
    let mut roots = Roots {
        install: install.to_path_buf(),
        data: data.to_path_buf(),
        generated: BTreeMap::new(),
        builds: Vec::new(),
        games: Vec::new(),
        // Installations and writable paths inside a shared environment pass `Roots::inside`.
        user: page
            .as_ref()
            .map_or_else(Vec::new, |p| machine_paths(p, &machine))
            .into_iter()
            .chain(supervisor.environments().into_values())
            .collect(),
    };
    if let Some((game_install, game_data)) = roots_override {
        roots.games.push(game_install.clone());
        roots.user.push(game_data.clone());
    }
    let page = match page {
        Some(mut page) => {
            let (id, install, roots) = (id.to_owned(), install.to_path_buf(), roots.clone());
            // shortcut: card images are hashed again at every refresh; pass the known keys if pages grow many cards.
            Some(
                tokio::task::spawn_blocking(move || {
                    let (icons, images) =
                        key_page(&id, &install, &roots, &mut page, &HashMap::new(), jobs);
                    (page, icons, images)
                })
                .await?,
            )
        }
        None => None,
    };
    if !hello.has("library") {
        return Ok(Fetched {
            games: Vec::new(),
            v3: BTreeMap::new(),
            roots,
            rejected: Vec::new(),
            page,
            skipped: false,
            jobs,
            asks,
        });
    }
    let reply = supervisor.call("library.list", json!({})).await?;
    let raw = reply["games"]
        .as_array()
        .context("invalid library.list reply")?;
    // One entry at a time: a malformed entry is rejected, the others load.
    let (mut entries, mut rejected, mut v3) = (Vec::new(), Vec::new(), BTreeMap::new());
    for (i, value) in raw.iter().enumerate() {
        if hello.protocol >= 3 {
            // The shared features must be valid too, or the whole entry is rejected.
            match serde_json::from_value::<GameEntryV3>(value.clone()) {
                Ok(entry) if v3.contains_key(&entry.base.id) => {}
                Ok(entry) => match entry.validate(&roots) {
                    Ok(()) => {
                        entries.push(entry.base.clone());
                        v3.insert(entry.base.id.clone(), entry);
                        continue;
                    }
                    Err(e) => {
                        rejected.push(format!("{id}: rejected game #{i}: {e:#}"));
                        continue;
                    }
                },
                Err(e) => {
                    rejected.push(format!("{id}: rejected game #{i}: {e}"));
                    continue;
                }
            }
        }
        match serde_json::from_value::<GameEntry>(value.clone()) {
            Ok(entry) => entries.push(entry),
            Err(e) => rejected.push(format!("{id}: rejected game #{i}: {e}")),
        }
    }
    let (games, invalid) = library_games(id, entries.clone(), &roots);
    rejected.extend(invalid);
    let games: Vec<(LibraryGame, GameEntry)> = games
        .into_iter()
        .filter_map(|g| {
            entries
                .iter()
                .find(|e| e.id == g.source_id)
                .cloned()
                .map(|e| (g, e))
        })
        .collect();
    Ok(Fetched {
        games,
        v3,
        roots,
        rejected,
        page,
        skipped: false,
        jobs,
        asks,
    })
}

/// Absolute values of the page's machine `path` items and `list` items of path entries: the
/// extension's user folders. An item without a value uses its default.
pub fn machine_paths(page: &Description, values: &BTreeMap<String, Value>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for item in value_items(page).filter(|i| i.scope == Some(Scope::Machine)) {
        let v = values.get(&item.id).unwrap_or(&item.default);
        let list: Vec<&str> = match &item.kind {
            Kind::Path { .. } => v.as_str().into_iter().collect(),
            Kind::List {
                entry: Entry::Path, ..
            } => v
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default(),
            _ => continue,
        };
        out.extend(
            list.into_iter()
                .map(PathBuf::from)
                .filter(|p| p.is_absolute()),
        );
    }
    out
}

/// `<ext>/.page-cache.json`, beside the data folder.
fn page_cache_path(data: &Path) -> Option<PathBuf> {
    data.parent().map(|p| p.join(PAGE_CACHE))
}

/// The cached extension page of version `installed`, or `None` when the file is missing,
/// too large, does not parse, names another version or protocol, or holds a page `sanitize`
/// refuses. `protocol` is the manifest's, so a host speaking a newer one keeps the cache.
pub(super) fn read_page_cache(data: &Path, installed: &str, protocol: u32) -> Option<PageCache> {
    let path = page_cache_path(data)?;
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_PAGE_CACHE {
        return None;
    }
    let file: CacheFile<PageCache> = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
    if file.version != 1 || file.protocol != protocol || file.cache.installed != installed {
        return None;
    }
    let PageCache {
        installed,
        page,
        icons,
    } = file.cache;
    let (page, _) = sanitize(page, PageKind::Extension).ok()?;
    Some(PageCache {
        installed,
        page,
        icons,
    })
}

/// Best effort: a failure only means a disabled extension shows no page after a restart.
pub(super) fn write_page_cache(data: &Path, protocol: u32, cache: &PageCache) -> Option<PathBuf> {
    let path = page_cache_path(data)?;
    let file = CacheFile {
        version: 1,
        protocol,
        cache,
    };
    if let Err(e) = crate::operations::jobs::persist(&path, &file) {
        mygs_library::log::line(
            "host",
            &format!("myhost: page cache {} not written: {e:#}", path.display()),
        );
    }
    Some(path)
}

#[cfg(test)]
mod page_cache_tests {
    use super::*;

    #[test]
    fn the_page_cache_survives_a_restart_for_its_version_only() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        std::fs::create_dir(&data).unwrap();
        assert!(read_page_cache(&data, "1.0.0", 2).is_none());
        let page: Description = serde_json::from_value(
            json!({"sections": [{"id": "g", "surface": "panel", "title": "G", "items": [
            {"id": "speed", "kind": "switch", "label": "Speed", "scope": "device"}]}]}),
        )
        .unwrap();
        let cache = PageCache {
            installed: "1.0.0".into(),
            page,
            icons: IconSet::new(),
        };
        write_page_cache(&data, 2, &cache);
        assert_eq!(
            read_page_cache(&data, "1.0.0", 2).map(|c| c.installed),
            Some("1.0.0".into())
        );
        assert!(
            read_page_cache(&data, "1.1.0", 2).is_none(),
            "another version's cache is ignored"
        );
        assert!(
            read_page_cache(&data, "1.0.0", 3).is_none(),
            "another protocol's cache is ignored"
        );
        std::fs::write(root.path().join(PAGE_CACHE), b"{").unwrap();
        assert!(
            read_page_cache(&data, "1.0.0", 2).is_none(),
            "a corrupt cache is ignored"
        );
    }

    /// A 0.20.0 to 0.24.0 host wrote `aliases` beside the page: the file still reads.
    #[test]
    fn a_page_cache_with_aliases_still_reads() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let old = json!({"version": 1, "protocol": 2, "installed": "1.0.0",
            "page": {"sections": [{"id": "g", "surface": "panel", "title": "G", "items": [
            {"id": "speed", "kind": "switch", "label": "Speed", "scope": "device"}]}]},
            "icons": {}, "aliases": ["cheats"]});
        std::fs::write(root.path().join(PAGE_CACHE), old.to_string()).unwrap();
        assert_eq!(
            read_page_cache(&data, "1.0.0", 2).map(|c| c.installed),
            Some("1.0.0".into())
        );
    }
}

#[cfg(test)]
mod extension_tests {
    use super::*;
    use mygs_extension::adapter::{AdapterSpec, NoHostCalls};
    use mygs_extension::manifest::Manifest;
    use mygs_extension::supervisor::Timeouts;

    fn extension(root: &Path) -> Extension {
        let manifest = Manifest::parse(
            "id = \"t\"\nname = \"T\"\nversion = \"1.0.0\"\nlicense = \"MIT\"\nprotocol = 2\n\
             roles = [\"emulator\"]\nadapter = \"bin/a\"\n[assets]\nicon = \"i.png\"\nlogo = \"l.png\"\n\
             badge = \"b.svg\"\n[install.release]\nasset = \"t-{version}.tar.zst\"\nsha256_asset = \"{asset}.sha256\"\n",
        )
        .unwrap();
        let spec = AdapterSpec {
            program: root.join("bin/a"),
            data_dir: root.join("data"),
            manifest,
        };
        let meta = Meta {
            listing: None,
            name: "T".into(),
            version: "1.0.0".into(),
            license: "MIT".into(),
            source_url: None,
            method: None,
            previous_version: None,
            prerelease: false,
            update: None,
            disabled: false,
            update_required: false,
            protocol: 2,
            roles: vec!["emulator".into()],
            disabled_games: Vec::new(),
            badge: None,
            recomp: false,
            page_cache: None,
        };
        let supervisor = Supervisor::new(spec, Timeouts::default(), Arc::new(NoHostCalls));
        Extension::new(
            root.into(),
            root.join("data"),
            root.join("bin/a"),
            supervisor,
            meta,
        )
    }

    /// A page that another describe or a reload replaced while the older one was being written.
    #[test]
    fn a_page_replaced_while_it_was_written_is_the_one_on_disk() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("t");
        std::fs::create_dir(&folder).unwrap();
        let page = |title: &str| -> Description {
            serde_json::from_value(
                json!({"sections": [{"id": "g", "surface": "panel", "title": title, "items": [
                {"id": "speed", "kind": "switch", "label": "Speed", "scope": "device"}]}]}),
            )
            .unwrap()
        };
        let mut ext = extension(&folder);
        ext.page = Some(page("new"));
        let inputs = super::super::LibraryInputs {
            launcher_ini: root.path().join("Kyty.ini"),
            local_games: root.path().join("local-games.json"),
            extensions: root.path().join("extensions"),
            data_home: root.path().join("home"),
        };
        let mut library = super::super::HostLibrary::new(inputs, Timeouts::default());
        library.extensions.insert("t".into(), ext);
        let library = tokio::sync::Mutex::new(library);
        let data = folder.join("data");
        let save_old = || {
            let cache = PageCache {
                installed: "1.0.0".into(),
                page: page("old"),
                icons: IconSet::new(),
            };
            write_page_cache(&data, 2, &cache)
        };
        super::super::page::save_page(&library, "t", page("old"), save_old);
        let kept = read_page_cache(&data, "1.0.0", 2).unwrap().page;
        assert_eq!(kept.sections[0].title.as_deref(), Some("new"));
        // Cleared: no older page comes back after a restart.
        library
            .blocking_lock()
            .extensions
            .get_mut("t")
            .unwrap()
            .page = None;
        super::super::page::save_page(&library, "t", page("old"), save_old);
        assert!(read_page_cache(&data, "1.0.0", 2).is_none());
    }

    #[test]
    fn a_repeated_library_failure_is_logged_once_and_again_after_a_success() {
        let root = tempfile::tempdir().unwrap();
        let mut ext = extension(root.path());
        ext.apply("t", Err(anyhow::anyhow!("version mismatch")));
        assert_eq!(ext.logged_failure.as_deref(), Some("version mismatch"));
        ext.apply("t", Err(anyhow::anyhow!("version mismatch")));
        assert_eq!(ext.logged_failure.as_deref(), Some("version mismatch"));
        assert!(!ext.available);
        ext.apply("t", Ok(Fetched::skipped()));
        assert_eq!(ext.logged_failure, None);
    }
}
