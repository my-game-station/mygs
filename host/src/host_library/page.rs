//! The served page (sheet 3.1): an extension's game page or its own settings page, described
//! by the adapter (or taken from the cache), sanitised, icons and card images keyed, values
//! resolved for the viewing device (3.4), trimmed for a paired device (3.6) and stamped (1.5).
//! Store and local pages are served through page_store, with the runner's standard settings.
use super::extension::{
    IconSet, PageCache, SharedSupervisor, content_key, key_icons, log_once, write_page_cache,
};
use super::files::{extension_art, hex64};
use super::games::MAX_BODY;
use super::page_standard::{self, Play, StandardContext};
use super::player_settings::stored_player;
use super::{
    Extension, GameRequest, HostLibrary, InProcessLibrary, Refusal, Reply, RunState,
    drop_cached_page, profiles,
};
use crate::host_daemon::Shared;
use crate::live_settings::{owner_only, takes_owner_option};
use mygs_extension::adapter::{AdapterError, Busy};
use mygs_extension::protocol::{
    ActionResult, ActionRun, DescribeParams, JOBS, Roots, Values, ValuesGet, ValuesSet,
};
use mygs_page::reach::effective;
use mygs_page::revision::stamp;
use mygs_page::validate::{PageKind, find, is_value, sanitize};
use mygs_page::value::coerce;
use mygs_page::{
    Description, Kind, ORDER, Reach, Scope, SourceKind, SourceRef, Surface, ValueFrom,
};
use mygs_runners::standard::{Capture, Runner};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

/// One section write (sheet 3.3).
#[derive(Debug, Clone)]
pub struct PageWrite {
    pub section: String,
    pub revision: String,
    pub values: BTreeMap<String, Value>,
}

/// Which page.
#[derive(Clone, Copy, Debug)]
pub enum PageOf<'a> {
    /// A game, by `/mygs/v1` id.
    Game(&'a str),
    /// An extension's own settings page, by extension id.
    Extension(&'a str),
    /// A store's own settings page, by registry id.
    Store(&'a str),
}

pub(crate) enum PageOperation<'a> {
    Get,
    Set(PageWrite),
    Run(&'a str),
}

/// Who reads or writes: the playing device's uuid and whether it is paired (not the local
/// owner). An empty `client` (the local "pc" form) has no device layers.
#[derive(Clone, Copy, Debug)]
pub struct Viewer<'a> {
    pub client: &'a str,
    pub paired: bool,
}

/// The values of one request, by scope (`mygs_page::ORDER`), item id to stored value.
#[derive(Debug, Default)]
pub(super) struct Layers {
    pub game_on_device: BTreeMap<String, Value>,
    pub device: BTreeMap<String, Value>,
    pub game: BTreeMap<String, Value>,
    pub machine: BTreeMap<String, Value>,
}

impl Layers {
    pub(super) fn of_mut(&mut self, scope: Scope) -> &mut BTreeMap<String, Value> {
        match scope {
            Scope::GameOnDevice => &mut self.game_on_device,
            Scope::Device => &mut self.device,
            Scope::Game => &mut self.game,
            Scope::Machine => &mut self.machine,
        }
    }

    fn of(&self, scope: Scope) -> &BTreeMap<String, Value> {
        match scope {
            Scope::GameOnDevice => &self.game_on_device,
            Scope::Device => &self.device,
            Scope::Game => &self.game,
            Scope::Machine => &self.machine,
        }
    }
}

fn from(scope: Scope) -> ValueFrom {
    match scope {
        Scope::GameOnDevice => ValueFrom::GameOnDevice,
        Scope::Device => ValueFrom::Device,
        Scope::Game => ValueFrom::Game,
        Scope::Machine => ValueFrom::Machine,
    }
}

/// Fill `value` and `from` of every value item (sheet 3.4). A stored value that does not
/// `coerce` is skipped (logged once per extension and item, never the value).
pub(super) fn resolve_values(page: &mut Description, layers: &Layers, ext: &str) {
    let items = page.sections.iter_mut().flat_map(|s| s.items.iter_mut());
    for item in items.filter(|i| is_value(&i.kind)) {
        let found = ORDER.iter().find_map(|&scope| {
            let fit = coerce(item, layers.of(scope).get(&item.id)?);
            if fit.is_none() {
                log_once(format!("value:{ext}:{}", item.id), || {
                    format!(
                        "myhost: extension {ext}: a stored value of {} does not fit and is skipped",
                        item.id
                    )
                });
            }
            Some((fit?, from(scope)))
        });
        let found = found.or_else(|| {
            (!item.default.is_null()).then(|| (item.default.clone(), ValueFrom::Default))
        });
        (item.value, item.from) = match found {
            Some((value, from)) => (value, Some(from)),
            None => (Value::Null, None),
        };
    }
}

/// Remove host paths, lists, secrets and buttons unavailable to the paired viewer, with every
/// trace of a value it may not have.
pub(super) fn paired_form(page: &mut Description) {
    let is_game = page.game.is_some();
    let values: BTreeMap<String, Value> = page
        .sections
        .iter()
        .flat_map(|s| &s.items)
        .map(|i| (i.id.clone(), i.value.clone()))
        .collect();
    for s in &mut page.sections {
        s.items.retain(|i| match i.kind {
            Kind::Path { .. } | Kind::List { .. } | Kind::Secret { .. } => false,
            Kind::Button { job, launch, .. } => {
                // Binding disables unfinished jobs. Finished jobs with a source-supplied reason
                // stay visible and disabled too (shared sheet §11). An extension page keeps
                // only a remote launcher button.
                (is_game
                    && (i.remote || (job && i.job_id.is_some() && i.disabled_reason.is_some())))
                    || (!is_game && launch && i.remote)
            }
            // The folder goes below; the rows themselves are for every device.
            Kind::Rows {
                folder: Some(_), ..
            } => true,
            // A row on an owner's option would show another one, and save it over the owner's.
            _ => effective(i) == Reach::Anywhere && !takes_owner_option(i, &i.value),
        });
        for i in &mut s.items {
            i.no_reset = is_value(&i.kind) && owner_only(i, &Value::Null);
            if takes_owner_option(i, &i.default) {
                i.default = Value::Null;
            }
            if let Kind::Choice { options, .. } | Kind::Multi { options, .. } = &mut i.kind {
                options.retain(|c| c.reach.is_none_or(|r| r == Reach::Anywhere));
            }
            if matches!(i.kind, Kind::Button { job: true, .. })
                && i.disabled_reason
                    .as_ref()
                    .is_some_and(|reason| !super::page_jobs::safe_job_text(reason))
            {
                i.disabled_reason = Some("Working".into());
            }
            if matches!(i.kind, Kind::Button { job: false, .. }) && i.disabled_reason.is_some() {
                i.disabled_reason = Some("Unavailable".into());
            }
            if let Kind::Rows { folder, .. } = &mut i.kind {
                *folder = None;
            }
        }
    }
    // The viewer cannot test a condition on a row it was not sent, so it is settled here.
    let mut dropped = true;
    while dropped {
        dropped = false;
        let sent: BTreeSet<String> = page
            .sections
            .iter()
            .flat_map(|s| s.items.iter().map(|i| i.id.clone()))
            .collect();
        for s in &mut page.sections {
            s.items.retain_mut(|i| {
                let Some(v) = i.visible_if.take_if(|v| !sent.contains(&v.key)) else {
                    return true;
                };
                let shown = values
                    .get(&v.key)
                    .is_some_and(|x| (*x == v.equals) != v.not);
                dropped |= !shown;
                shown
            });
        }
    }
    page.sections.retain(|s| !s.items.is_empty());
}

/// Strip job items unless the adapter advertised jobs. Report whether any were removed.
pub(super) fn gate_jobs(page: &mut Description, jobs: bool) -> bool {
    if jobs {
        return false;
    }
    let mut dropped = false;
    for s in &mut page.sections {
        let before = s.items.len();
        s.items.retain(|i| {
            !matches!(
                i.kind,
                Kind::Button { job: true, .. } | Kind::Progress { .. }
            )
        });
        dropped |= s.items.len() != before;
    }
    page.sections.retain(|s| !s.items.is_empty());
    dropped
}

/// What follows `sanitize`: feature-gated items removed and icons and card images keyed. Reads files: runs on the blocking pool.
pub(super) fn key_page(
    ext: &str,
    install: &Path,
    roots: &Roots,
    page: &mut Description,
    known: &HashMap<FileStamp, String>,
    jobs: bool,
) -> (IconSet, KeyedImages) {
    if gate_jobs(page, jobs) {
        log_once(format!("no-jobs:{ext}"), || {
            format!(
                "myhost: extension {ext}: job items ignored because the adapter did not advertise jobs"
            )
        });
    }
    let icons = key_icons(ext, install, page);
    (icons, key_images(ext, roots, page, known))
}

/// What a page request needs from the library, taken under its lock.
#[derive(Clone)]
pub(crate) struct PageTarget {
    pub(crate) ext: String,
    /// The adapter's game id; `None` for the extension page.
    pub(crate) game: Option<String>,
    /// The `/mygs/v1` id; `None` for the extension page.
    pub(crate) game_id: Option<String>,
    pub(crate) supervisor: SharedSupervisor,
    pub(crate) install: PathBuf,
    pub(crate) roots: Roots,
    source: SourceRef,
    /// The adapter is stopped again after the request.
    pub(crate) disabled: bool,
    /// `Extension.write`, held across one write.
    pub(crate) write: std::sync::Arc<tokio::sync::Mutex<()>>,
    pub(crate) title: String,
    /// The game's protocol 3 entry (inputs, build); `None` for protocol 2 and the extension page.
    pub(crate) v3: Option<mygs_extension::protocol3::GameEntryV3>,
    /// The game settings root (`compatibility-games.json`).
    pub(crate) config: PathBuf,
    /// The game profiles file (`game_profiles::FILE`).
    pub(crate) profiles: PathBuf,
}

/// A file's identity for the image key cache.
type FileStamp = (PathBuf, u64, SystemTime);

/// Card images keyed: the served keys with their paths, and the keys newly hashed.
pub(super) type KeyedImages = (Vec<(String, PathBuf)>, Vec<(FileStamp, String)>);

/// Replace each card `image` path with its content key; a hidden locked card loses its image,
/// an unusable one is removed (logged once). Reads files: runs on the blocking pool.
fn key_images(
    ext: &str,
    roots: &Roots,
    page: &mut Description,
    known: &HashMap<FileStamp, String>,
) -> KeyedImages {
    let (mut images, mut hashed) = (Vec::new(), Vec::new());
    let items = page.sections.iter_mut().flat_map(|s| s.items.iter_mut());
    for item in items {
        let Kind::Cards { cards } = &mut item.kind else {
            continue;
        };
        for card in cards {
            let Some(path) = card.image.take().map(PathBuf::from) else {
                continue;
            };
            if card.hidden && !card.unlocked {
                continue;
            }
            let stamp = std::fs::metadata(&path)
                .ok()
                .and_then(|m| Some((path.clone(), m.len(), m.modified().ok()?)));
            let key = match stamp.as_ref().and_then(|s| known.get(s)) {
                Some(key) => Some(key.clone()),
                None => extension_art(std::slice::from_ref(&path), roots).map(|data| {
                    let key = content_key(&data);
                    if let Some(stamp) = stamp {
                        hashed.push((stamp, key.clone()));
                    }
                    key
                }),
            };
            match key {
                Some(key) => {
                    card.image = Some(key.clone());
                    images.push((key, path));
                }
                None => log_once(format!("image:{ext}:{}", path.display()), || {
                    format!("myhost: extension {ext}: a card image is not usable and is left out")
                }),
            }
        }
    }
    (images, hashed)
}

/// An adapter failure as the page answers it (sheet 2.12); what is not the adapter's own
/// answer is logged.
pub(super) fn adapter_refusal(ext: &str, method: &str, e: anyhow::Error) -> Refusal {
    if let Some(a) = e.downcast_ref::<AdapterError>() {
        match a.code.as_str() {
            "not-found" => return Refusal::new(404, "game-unknown", "Unknown game."),
            "busy" => return busy(),
            // The adapter's own refusal for the owner (a recomp's required option, a wrong input).
            code => {
                if let Some(code) = mygs_store_contract::codes::ALL.iter().find(|c| **c == code) {
                    return Refusal::new(422, code, one_line(&a.message));
                }
            }
        }
    }
    if e.downcast_ref::<Busy>().is_some() {
        return busy();
    }
    mygs_library::log::line(
        "host",
        &format!("myhost: extension {ext}: {method} failed: {e:#}").replace(['\n', '\r'], " "),
    );
    unavailable()
}

fn busy() -> Refusal {
    Refusal::new(503, "busy", "The extension is busy; try again.")
}

fn unavailable() -> Refusal {
    Refusal::new(
        503,
        "extension-unavailable",
        "The extension did not answer; try again.",
    )
}

/// Writes the extension page and its icons to the page cache file and names it, for the caller to
/// run once the library is free.
fn page_cache_save(
    e: &Extension,
    page: &Description,
) -> impl FnOnce() -> Option<PathBuf> + Send + use<> {
    let cache = PageCache {
        installed: e.meta.version.clone(),
        page: page.clone(),
        icons: e
            .page_icons()
            .map(|(id, v)| (id.clone(), v.clone()))
            .collect(),
    };
    let (data, protocol) = (e.data.clone(), e.meta.protocol);
    move || write_page_cache(&data, protocol, &cache)
}

/// Runs `save`, which writes the page `saved` of `ext`, with the library free. A page that was
/// described again meanwhile is written over it, and one that was cleared or removed leaves no
/// file. Blocking.
pub(super) fn save_page<S: FnOnce() -> Option<PathBuf>>(
    library: &tokio::sync::Mutex<HostLibrary>,
    ext: &str,
    mut saved: Description,
    save: S,
) {
    let mut file = save();
    loop {
        let library = library.blocking_lock();
        let current = library.extensions.get(ext);
        let Some((e, page)) = current.and_then(|e| Some((e, e.page.as_ref()?))) else {
            if let Some(file) = file {
                let _ = std::fs::remove_file(&file);
                // The folder a removal took away, if the write made it again.
                if let Some(folder) = file.parent() {
                    let _ = std::fs::remove_dir(folder);
                }
            }
            return;
        };
        if *page == saved {
            return;
        }
        saved = page.clone();
        let save = page_cache_save(e, page);
        drop(library);
        file = save();
    }
}

impl HostLibrary {
    pub(super) fn standard_context(
        &self,
        _game: Option<&str>,
        viewer: Viewer<'_>,
        _run: Option<&RunState>,
        runner: Option<Runner>,
    ) -> StandardContext {
        if !viewer.paired {
            return StandardContext {
                play: Play::Local,
                capture: Capture::None,
                runner,
            };
        }
        StandardContext {
            play: Play::Stream,
            capture: Capture::Gamescope,
            runner,
        }
    }

    /// What `page` needs, or why the page is refused.
    pub(super) fn page_target(&self, of: PageOf<'_>) -> Result<PageTarget, Refusal> {
        let unknown_game = || Refusal::new(404, "game-unknown", "Unknown game.");
        let (id, game, game_id, title) = match of {
            PageOf::Game(game_id) => {
                // First: a disabled extension's games are not in `entries`.
                if self.is_disabled_game(game_id) {
                    return Err(Refusal::new(
                        409,
                        "extension-disabled",
                        "The extension is disabled.",
                    ));
                }
                let entry = self
                    .entries
                    .iter()
                    .find(|e| e.game_id == game_id)
                    .ok_or_else(unknown_game)?;
                // A store-type extension's game has its page through that extension too.
                let id = entry
                    .extension()
                    .or_else(|| {
                        let source = entry.game.source.as_str();
                        self.extensions.contains_key(source).then_some(source)
                    })
                    .ok_or_else(unknown_game)?;
                (
                    id,
                    Some(entry.game.source_id.clone()),
                    Some(game_id.to_owned()),
                    Some(entry.game.name.clone()),
                )
            }
            PageOf::Extension(id) => (id, None, None, None),
            PageOf::Store(_) => return Err(item_unknown()),
        };
        let ext = self.extensions.get(id).ok_or_else(|| match of {
            PageOf::Game(_) => unknown_game(),
            PageOf::Store(_) => item_unknown(),
            PageOf::Extension(_) => Refusal::new(
                404,
                "extension-unknown",
                "No installed extension has this id.",
            ),
        })?;
        if ext.meta.update_required {
            return Err(Refusal::new(
                409,
                "update-required",
                "The extension must be updated for this version of MyGS.",
            ));
        }
        Ok(PageTarget {
            v3: game.as_ref().and_then(|g| ext.v3.get(g)).cloned(),
            ext: id.to_owned(),
            game,
            game_id,
            supervisor: ext.supervisor.clone(),
            install: ext.install.clone(),
            roots: ext.roots.clone(),
            source: SourceRef {
                kind: SourceKind::Extension,
                id: id.to_owned(),
                name: ext.meta.name.clone(),
                roles: ext.roles.clone(),
            },
            disabled: ext.meta.disabled,
            write: ext.write.clone(),
            title: title.unwrap_or_else(|| ext.meta.name.clone()),
            config: self.inputs.config_root(),
            profiles: mygs_library::layout::data(&self.inputs.data_home)
                .join(super::game_profiles::FILE),
        })
    }
}

impl InProcessLibrary {
    /// The served page (sheet 3.1): cached or described, values resolved for `viewer`, trimmed for
    /// a paired viewer, stamped. `clients` is `<profile>/clients`.
    pub async fn page(
        &self,
        of: PageOf<'_>,
        viewer: Viewer<'_>,
        clients: &Path,
    ) -> Result<Description, Refusal> {
        self.page_with_run(of, viewer, clients, None).await
    }

    async fn page_with_run(
        &self,
        of: PageOf<'_>,
        viewer: Viewer<'_>,
        clients: &Path,
        run: Option<&RunState>,
    ) -> Result<Description, Refusal> {
        self.ensure_loaded().await;
        let target = {
            let library = self.0.lock().await;
            library.page_target(of)?
        };
        let served = self.served(&target, viewer, clients, run).await;
        if target.disabled {
            // A disabled extension's adapter only runs for the request, as a settings call.
            target.supervisor.stop().await;
        }
        served
    }

    pub(crate) async fn served(
        &self,
        target: &PageTarget,
        viewer: Viewer<'_>,
        clients: &Path,
        run: Option<&RunState>,
    ) -> Result<Description, Refusal> {
        let page = self.resolved_page(target, viewer, clients, run).await?;
        Ok(self.finish_served_page(page, target, viewer).await)
    }

    /// Resolve source values for a viewer before binding transient state.
    pub(crate) async fn resolved_page(
        &self,
        target: &PageTarget,
        viewer: Viewer<'_>,
        clients: &Path,
        run: Option<&RunState>,
    ) -> Result<Description, Refusal> {
        let mut page = self.source_page(target).await?;
        let layers = layers(target, viewer, clients).await?;
        resolve_values(&mut page, &layers, &target.ext);
        if target.game.is_some() {
            let extension = PageTarget {
                game: None,
                game_id: None,
                v3: None,
                ..target.clone()
            };
            match self.source_page(&extension).await {
                Ok(defaults) => {
                    page.standard = mygs_page::standard::merge(&defaults.standard, &page.standard);
                }
                Err(refusal) => mygs_library::log::line(
                    "host",
                    &format!(
                        "myhost: extension {}: the extension page is unavailable ({}); its standard defaults are left out",
                        target.ext, refusal.code
                    ),
                ),
            }
        }
        let context =
            self.0
                .lock()
                .await
                .standard_context(target.game_id.as_deref(), viewer, run, None);
        page_standard::merge(&mut page, &context);
        self.add_host_sections(target, &mut page).await;
        Ok(page)
    }

    /// Also finishes the fallback snapshot if the page cannot be read again after job submission.
    pub(crate) async fn finish_served_page(
        &self,
        mut page: Description,
        target: &PageTarget,
        viewer: Viewer<'_>,
    ) -> Description {
        let jobs = self.0.lock().await.page_jobs.clone();
        if let Some(jobs) = jobs {
            super::page_jobs::bind(&mut page, &target.ext, target.game.as_deref(), &jobs);
        }
        finalize(page, &target.source, target.game_id.as_deref(), viewer)
    }

    /// Source pages are keyed and cached with the feature set that admitted their items.
    pub(super) async fn source_page(&self, t: &PageTarget) -> Result<Description, Refusal> {
        let (cached, known, epoch) = {
            let library = self.0.lock().await;
            let e = library.extensions.get(&t.ext).ok_or_else(unavailable)?;
            let hit = match &t.game {
                Some(game) => e.pages.get(game),
                None => e.page.as_ref(),
            };
            if let Some(hit) = hit
                && (t.disabled || e.jobs_feature.is_some())
            {
                let mut page = hit.clone();
                if t.disabled {
                    gate_jobs(&mut page, false);
                }
                return Ok(page);
            }
            (hit.cloned(), e.image_keys.clone(), e.page_epoch)
        };
        let hello = match t.supervisor.hello().await {
            Ok(hello) => hello,
            Err(error) => {
                let mut page = cached.ok_or_else(|| adapter_refusal(&t.ext, "hello", error))?;
                gate_jobs(&mut page, false);
                return Ok(page);
            }
        };
        let jobs = !t.disabled && hello.has(JOBS);
        if !hello.has("page") {
            return Ok(Description::default());
        }
        // Protocol 3: the adapter learns which build MyGS runs (its folder is MyGS's).
        let build_dir = match (&t.v3, &t.game_id) {
            (Some(_), Some(game_id)) => {
                let (config, game_id) = (t.config.clone(), game_id.clone());
                tokio::task::spawn_blocking(move || {
                    let settings = mygs_runners::game_settings(&config, &game_id).ok()?;
                    settings
                        .builds
                        .as_ref()
                        .and_then(super::game_builds::active_dir)
                })
                .await
                .ok()
                .flatten()
            }
            _ => None,
        };
        let params = serde_json::to_value(DescribeParams {
            game: t.game.clone(),
            build_dir,
        })
        .map_err(|_| unavailable())?;
        let reply = t
            .supervisor
            .call("page.describe", params)
            .await
            .map_err(|e| adapter_refusal(&t.ext, "page.describe", e))?;
        let kind = match t.game {
            Some(_) => PageKind::Game,
            None => PageKind::Extension,
        };
        let checked = serde_json::from_value::<Description>(reply)
            .map_err(anyhow::Error::from)
            .and_then(|d| sanitize(d, kind));
        let (mut page, warnings) = checked.map_err(|e| {
            mygs_library::log::line(
                "host",
                &format!("myhost: extension {}: page refused: {e:#}", t.ext),
            );
            unavailable()
        })?;
        for w in warnings {
            mygs_library::log::line("host", &format!("myhost: extension {}: page: {w}", t.ext));
        }
        let (ext, install, roots) = (t.ext.clone(), t.install.clone(), t.roots.clone());
        let (page, icons, (images, hashed)) = tokio::task::spawn_blocking(move || {
            let (icons, images) = key_page(&ext, &install, &roots, &mut page, &known, jobs);
            (page, icons, images)
        })
        .await
        .map_err(|_| unavailable())?;
        let mut save = None;
        let mut library = self.0.lock().await;
        // A reload that installed another version meanwhile replaced the extension: store nothing.
        let same = |e: &&mut Extension| std::sync::Arc::ptr_eq(&e.supervisor, &t.supervisor);
        if let Some(e) = library.extensions.get_mut(&t.ext).filter(same) {
            if e.jobs_feature != Some(jobs) {
                e.pages.clear();
                if t.game.is_some() {
                    e.page = None;
                }
                e.jobs_feature = Some(jobs);
            }
            e.images.extend(images);
            e.image_keys.extend(hashed);
            // Dropped meanwhile: this describe may be from before the change, so it is served
            // once and not kept.
            let current = e.page_epoch == epoch;
            match &t.game {
                Some(game) => {
                    e.icons.extend(
                        icons
                            .into_iter()
                            .map(|(id, icon)| (format!("{game}/{id}"), icon)),
                    );
                    if current {
                        e.pages.insert(game.clone(), page.clone());
                    }
                }
                None => {
                    let changed =
                        e.page.as_ref() != Some(&page) || !e.page_icons().eq(icons.iter());
                    e.icons.retain(|id, _| id.contains('/'));
                    e.icons.extend(icons);
                    if current {
                        e.page = Some(page.clone());
                        if changed {
                            save = Some(page_cache_save(e, &page));
                        }
                    }
                }
            }
        }
        drop(library);
        if let Some(save) = save {
            let (library, ext, saved) = (self.0.clone(), t.ext.clone(), page.clone());
            let _ =
                tokio::task::spawn_blocking(move || save_page(&library, &ext, saved, save)).await;
        }
        Ok(page)
    }
}

pub(super) fn item_unknown() -> Refusal {
    Refusal::new(
        404,
        "item-unknown",
        "The page has no such item, or the item is not of that section or kind.",
    )
}

/// An adapter's sentence as the user sees it: its first line, at most 200 characters, no control characters.
pub(super) fn one_line(message: &str) -> String {
    message
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect()
}

/// The adapter's own refusal (`code`, its sentence), if `e` is one.
fn adapter_code(e: &anyhow::Error) -> Option<(&str, String)> {
    e.downcast_ref::<AdapterError>()
        .map(|a| (a.code.as_str(), one_line(&a.message)))
}

/// A host file the write cannot go through (logged; the sentence is generic).
fn profile_failure(e: anyhow::Error) -> Refusal {
    mygs_library::log::line(
        "host",
        &format!("myhost: a page value could not be stored: {e:#}").replace(['\n', '\r'], " "),
    );
    Refusal::new(
        500,
        "profile-corrupt",
        "The stored settings of this device cannot be read or written.",
    )
}

/// `values` applied to `settings` (null removes the key).
fn apply(settings: &mut Map<String, Value>, values: BTreeMap<String, Value>) {
    for (k, v) in values {
        if v.is_null() {
            settings.remove(&k);
        } else {
            settings.insert(k, v);
        }
    }
}

/// Apply `values` to the device's game file. A file that cannot be read is replaced, as the
/// device file is: the page shows defaults for it, and the launch refuses it until a save
/// here repairs it.
fn save_game_on_device(
    clients: &Path,
    client: &str,
    game_id: &str,
    values: BTreeMap<String, Value>,
) -> anyhow::Result<()> {
    let doc = profiles::read_game(clients, client, game_id).unwrap_or_else(|e| {
        mygs_library::log::line(
            "host",
            &format!("myhost host: stored game settings are unreadable and replaced: {e:#}"),
        );
        None
    });
    let mut doc = doc.unwrap_or_else(|| Map::from_iter([("version".into(), 1.into())]));
    let mut settings = match doc.remove("settings") {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    apply(&mut settings, values);
    doc.insert("settings".into(), Value::Object(settings));
    profiles::write_game(clients, client, game_id, &doc)
}

impl InProcessLibrary {
    /// Sheet 3.3 steps 2 to 7 under `Extension.write`. `running` is the game id of the running
    /// game. `page_write` with `section: Some(&write.section)` and a check that the section's
    /// served revision equals `write.revision`.
    pub async fn page_set(
        &self,
        of: PageOf<'_>,
        viewer: Viewer<'_>,
        clients: &Path,
        write: PageWrite,
        running: Option<&str>,
    ) -> Result<Description, Refusal> {
        if write.section.starts_with(super::page_shared::PREFIX) {
            let target = self.target(of).await?;
            if target.v3.is_some() {
                return self
                    .host_set(&target, viewer, clients, write, running)
                    .await;
            }
        }
        let PageWrite {
            section,
            revision,
            values,
        } = write;
        let check = |page: &Description| match page.sections.iter().find(|s| s.id == section) {
            Some(s) if s.revision == revision => Ok(()),
            _ => Err(Refusal::new(
                409,
                "page-stale",
                "The page section changed since it was read; read it again.",
            )),
        };
        self.page_write(of, viewer, clients, Some(&section), values, running, check)
            .await
    }

    /// The shared write path. Under
    /// `Extension.write`: game-running, then `check(&served page)` (the page as this viewer is
    /// served it), then the item rules on the full page, then the writes, then the page again.
    /// `section: None` accepts a value item of any section.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn page_write(
        &self,
        of: PageOf<'_>,
        viewer: Viewer<'_>,
        clients: &Path,
        section: Option<&str>,
        values: BTreeMap<String, Value>,
        running: Option<&str>,
        check: impl FnOnce(&Description) -> Result<(), Refusal> + Send,
    ) -> Result<Description, Refusal> {
        let target = self.target(of).await?;
        let _write = target.write.clone().lock_owned().await;
        let result = self
            .write_locked(&target, viewer, clients, section, values, running, check)
            .await;
        if target.disabled {
            target.supervisor.stop().await;
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn write_locked(
        &self,
        t: &PageTarget,
        viewer: Viewer<'_>,
        clients: &Path,
        section: Option<&str>,
        values: BTreeMap<String, Value>,
        running: Option<&str>,
        check: impl FnOnce(&Description) -> Result<(), Refusal> + Send,
    ) -> Result<Description, Refusal> {
        if running.is_some() && running == t.game_id.as_deref() {
            return Err(Refusal::new(
                409,
                "game-running",
                "The game is running; settings change after it closes.",
            ));
        }
        check(&self.served(t, viewer, clients, None).await?)?;
        // The item rules read the full page, so an item hidden from a paired viewer is refused
        // as owner-only, not as unknown.
        let mut full = self.source_page(t).await?;
        resolve_values(&mut full, &layers(t, viewer, clients).await?, &t.ext);
        let mut checked = Vec::with_capacity(values.len());
        for (key, value) in values {
            let (_, item) = find(&full, &key)
                .filter(|(s, i)| is_value(&i.kind) && section.is_none_or(|id| s.id == id))
                .ok_or_else(item_unknown)?;
            let scope = item.scope.ok_or_else(item_unknown)?;
            // The "pc" form has no device to store device values for.
            if viewer.client.is_empty() && matches!(scope, Scope::Device | Scope::GameOnDevice) {
                return Err(item_unknown());
            }
            let value = match value {
                Value::Null => Value::Null,
                v => coerce(item, &v).ok_or_else(|| {
                    Refusal::new(400, "value-invalid", format!("Invalid value for {key}."))
                })?,
            };
            let owner = owner_only(item, &value);
            checked.push((key, value, scope, owner));
        }
        if viewer.paired && checked.iter().any(|(_, _, _, owner)| *owner) {
            return Err(Refusal::new(
                403,
                "owner-only",
                "Only the host's owner can change this.",
            ));
        }
        let mut writes = Layers::default();
        for (key, value, scope, _) in checked {
            writes.of_mut(scope).insert(key, value);
        }
        self.store_layers(t, viewer, clients, writes).await?;
        self.served(t, viewer, clients, None).await
    }

    pub(super) async fn store_layers(
        &self,
        t: &PageTarget,
        viewer: Viewer<'_>,
        clients: &Path,
        writes: Layers,
    ) -> Result<(), Refusal> {
        let Layers {
            game_on_device,
            device,
            game,
            machine,
        } = writes;
        // Adapter scopes first, so an adapter refusal stores nothing on the host. A game with
        // profiles keeps its game values in the active profile instead.
        if !game.is_empty() {
            if super::game_profiles::holds_values(t) {
                let change = super::game_profiles::Change::Values(game);
                super::game_profiles::profiles(t, Some(change)).await?;
            } else {
                values_set(t, Scope::Game, t.game.clone(), game).await?;
            }
        }
        if !machine.is_empty() {
            values_set(t, Scope::Machine, None, machine).await?;
        }
        if !device.is_empty() {
            let (clients, client, ext) = (
                clients.to_path_buf(),
                viewer.client.to_owned(),
                t.ext.clone(),
            );
            blocking(move || {
                // A corrupt device file is replaced by the save.
                let mut settings = stored_player(&clients, &client, &ext);
                apply(&mut settings, device);
                profiles::write_emulator(&clients, &client, &ext, &settings)
            })
            .await?;
        }
        if !game_on_device.is_empty() {
            let game_id = t.game_id.clone().ok_or_else(item_unknown)?;
            let (clients, client) = (clients.to_path_buf(), viewer.client.to_owned());
            blocking(move || save_game_on_device(&clients, &client, &game_id, game_on_device))
                .await?;
        }
        Ok(())
    }

    /// `action.run` of a non-launch, non-job `button` of the page; the adapter's message cut to
    /// one line of 200 characters, then the page described again (cache dropped first).
    pub async fn page_run(
        &self,
        of: PageOf<'_>,
        viewer: Viewer<'_>,
        clients: &Path,
        item: &str,
    ) -> Result<(Option<String>, Description), Refusal> {
        if viewer.paired && matches!(of, PageOf::Extension(_)) {
            return Err(Refusal::new(
                403,
                "owner-only",
                "Only the host's owner can change this.",
            ));
        }
        let target = self.target(of).await?;
        if item.starts_with(super::page_shared::PREFIX) && target.v3.is_some() {
            return self.host_run(&target, viewer, clients, item).await;
        }
        let _write = target.write.clone().lock_owned().await;
        let result = self.run_locked(&target, viewer, clients, item).await;
        if target.disabled {
            target.supervisor.stop().await;
        }
        result
    }

    async fn run_locked(
        &self,
        t: &PageTarget,
        viewer: Viewer<'_>,
        clients: &Path,
        item: &str,
    ) -> Result<(Option<String>, Description), Refusal> {
        let page = self.source_page(t).await?;
        let (_, button) = find(&page, item).ok_or_else(item_unknown)?;
        let Kind::Button { launch, job, .. } = button.kind else {
            return Err(item_unknown());
        };
        if viewer.paired && !button.remote {
            return Err(Refusal::new(
                403,
                "owner-only",
                "Only the host's owner can change this.",
            ));
        }
        if launch || job {
            return Err(item_unknown());
        }
        if let Some(reason) = &button.disabled_reason {
            return Err(Refusal::new(409, "action-failed", reason.as_str()));
        }
        let params = serde_json::to_value(ActionRun {
            game: t.game.clone(),
            item: item.to_owned(),
        })
        .map_err(|_| unavailable())?;
        let reply = t.supervisor.call("action.run", params).await;
        // An action may change the page, whatever its outcome.
        {
            let mut library = self.0.lock().await;
            if let Some(e) = library.extensions.get_mut(&t.ext) {
                drop_cached_page(e, t.game.as_deref());
            }
        }
        let reply = reply.map_err(|e| match adapter_code(&e) {
            Some(("failed" | "invalid-params", message)) => {
                Refusal::new(409, "action-failed", message)
            }
            Some(("not-found", _)) => item_unknown(),
            _ => adapter_refusal(&t.ext, "action.run", e),
        })?;
        let message = serde_json::from_value::<ActionResult>(reply)
            .map_err(|e| adapter_refusal(&t.ext, "action.run", e.into()))?
            .message
            .map(|m| one_line(&m))
            .filter(|m| !m.trim().is_empty());
        Ok((message, self.served(t, viewer, clients, None).await?))
    }

    /// The game's (or for a launcher, the extension's) page in its source form (cached or
    /// described), for the launch variant check.
    pub async fn launch_page(&self, of: PageOf<'_>) -> Result<Description, Refusal> {
        let target = self.target(of).await?;
        let page = self.source_page(&target).await;
        if target.disabled {
            target.supervisor.stop().await;
        }
        page
    }

    /// The target of a write or an action; a store or local game has no items.
    pub(crate) async fn target(&self, of: PageOf<'_>) -> Result<PageTarget, Refusal> {
        self.ensure_loaded().await;
        let library = self.0.lock().await;
        library.page_target(of)
    }
}

/// Sheet 2.8 `values`: every value item of the resolved game page, then every item of the
/// resolved extension page whose scope is `game_on_device` or `device` (an extension page has
/// only `device` player items) and whose id the game page does not have (the game page wins).
/// Items with no value and a null default are left out.
pub(super) fn launch_values(
    game: &Description,
    extension: Option<&Description>,
) -> BTreeMap<String, Value> {
    fn values(p: &Description) -> impl Iterator<Item = &mygs_page::Item> {
        p.sections
            .iter()
            .flat_map(|s| &s.items)
            .filter(|i| is_value(&i.kind) && !i.value.is_null())
    }
    let mut out: BTreeMap<String, Value> = values(game)
        .map(|i| (i.id.clone(), i.value.clone()))
        .collect();
    for i in extension.into_iter().flat_map(values) {
        if matches!(i.scope, Some(Scope::Device | Scope::GameOnDevice))
            && find(game, &i.id).is_none()
        {
            out.insert(i.id.clone(), i.value.clone());
        }
    }
    out
}

/// Whether `id` is a launch variant (a `menu` `launch: true` button) or the launcher button
/// of an extension page.
pub(super) fn is_variant(page: &Description, id: &str) -> bool {
    variant_button(page, id)
        .or_else(|| launcher_button(page, id))
        .is_some()
}

/// The `launch: true` button `id` on an extension page's panel: it opens the launcher session.
pub(super) fn launcher_button<'a>(page: &'a Description, id: &str) -> Option<&'a mygs_page::Item> {
    page.sections
        .iter()
        .filter(|s| s.surface == Surface::Panel)
        .flat_map(|s| &s.items)
        .find(|i| i.id == id && matches!(i.kind, Kind::Button { launch: true, .. }))
}

fn has_launcher_button(page: &Description) -> bool {
    page.sections
        .iter()
        .filter(|s| s.surface == Surface::Panel)
        .flat_map(|s| &s.items)
        .any(|i| matches!(i.kind, Kind::Button { launch: true, .. }))
}

pub(super) fn variant_button<'a>(page: &'a Description, id: &str) -> Option<&'a mygs_page::Item> {
    page.sections
        .iter()
        .filter(|s| s.surface == Surface::Menu)
        .flat_map(|s| &s.items)
        .find(|i| i.id == id && matches!(i.kind, Kind::Button { launch: true, .. }))
}

pub(super) fn finalize(
    mut page: Description,
    source: &SourceRef,
    game: Option<&str>,
    viewer: Viewer<'_>,
) -> Description {
    page.source = Some(source.clone());
    page.game = game.map(str::to_owned);
    if viewer.paired {
        paired_form(&mut page);
    }
    page.launcher_game = (game.is_none()
        && source.kind == SourceKind::Extension
        && source.roles.iter().any(|r| r == "store")
        && has_launcher_button(&page))
    .then(|| super::launcher_game_id(&source.id));
    stamp(&mut page);
    page
}

/// Create the plan's `writable` folders: each absolute, its nearest existing ancestor inside
/// `roots.data` or a `roots.user` folder (never the install folder), created 0700 without
/// following links (`mygs_runners::create_directory_no_symlinks`).
pub(crate) fn create_writable(writable: &[PathBuf], roots: &Roots) -> anyhow::Result<()> {
    use anyhow::Context;
    let install = roots.install.canonicalize()?;
    // Every folder is checked before any is created, so a refused plan creates nothing.
    let mut folders = Vec::with_capacity(writable.len());
    for w in writable {
        anyhow::ensure!(
            w.is_absolute()
                && w.components().all(|c| matches!(
                    c,
                    std::path::Component::RootDir | std::path::Component::Normal(_)
                )),
            "writable {} must be an absolute path",
            w.display()
        );
        let existing = w
            .ancestors()
            .find(|a| a.symlink_metadata().is_ok())
            .context("writable has no existing ancestor")?;
        let base = roots.inside(existing, false)?;
        anyhow::ensure!(
            !base.starts_with(&install),
            "writable {} is inside the extension's install folder",
            w.display()
        );
        folders.push(base.join(w.strip_prefix(existing)?));
    }
    for folder in folders {
        mygs_runners::create_directory_no_symlinks(&folder)
            .with_context(|| format!("cannot create writable {}", folder.display()))?;
    }
    Ok(())
}

impl InProcessLibrary {
    /// The `launch.plan` `values` for `viewer` (sheet 2.8, 3.4), after checking `variant`
    /// (sheet 3.4: refused before `launch.plan`). `game_on_device` is the device's game file,
    /// read strictly by the launch. The game page failing fails the launch; the extension page
    /// failing only leaves its values out.
    pub(super) async fn launch_page_values(
        &self,
        game: &PageTarget,
        extension: &PageTarget,
        viewer: Viewer<'_>,
        clients: &Path,
        game_on_device: Map<String, Value>,
        variant: Option<&str>,
    ) -> anyhow::Result<(BTreeMap<String, Value>, Description)> {
        let failed = |r: Refusal| {
            mygs_library::log::line(
                "host",
                &format!(
                    "myhost: extension {}: launch: the game page is unavailable ({}): extension-unavailable",
                    game.ext, r.code
                ),
            );
            anyhow::anyhow!("extension-unavailable")
        };
        let mut page = self.source_page(game).await.map_err(failed)?;
        if let Some(variant) = variant {
            anyhow::ensure!(
                is_variant(&page, variant),
                crate::resolver::ResolveError::LaunchAction
            );
        }
        let mut game_layers = layers(game, viewer, clients).await.map_err(failed)?;
        game_layers.game_on_device = game_on_device.into_iter().collect();
        resolve_values(&mut page, &game_layers, &game.ext);
        let ext_page = async {
            let mut p = self.source_page(extension).await?;
            let l = layers(extension, viewer, clients).await?;
            resolve_values(&mut p, &l, &extension.ext);
            Ok::<_, Refusal>(p)
        }
        .await
        .map_err(|r| {
            mygs_library::log::line(
                "host",
                &format!(
                    "myhost: extension {}: launch: the extension page is unavailable ({}); its values are left out",
                    extension.ext, r.code
                ),
            );
        })
        .ok();
        let values = launch_values(&page, ext_page.as_ref());
        if let Some(defaults) = ext_page {
            page.standard = mygs_page::standard::merge(&defaults.standard, &page.standard);
        }
        Ok((values, page))
    }
}

/// `values.set` of one adapter scope; the adapter's `invalid-params` is `value-invalid` with its
/// sentence.
async fn values_set(
    t: &PageTarget,
    scope: Scope,
    game: Option<String>,
    values: BTreeMap<String, Value>,
) -> Result<(), Refusal> {
    let params = serde_json::to_value(ValuesSet {
        scope,
        game,
        values,
    })
    .map_err(|_| unavailable())?;
    t.supervisor
        .call("values.set", params)
        .await
        .map(drop)
        .map_err(|e| match adapter_code(&e) {
            Some(("invalid-params", message)) => Refusal::new(400, "value-invalid", message),
            _ => adapter_refusal(&t.ext, "values.set", e),
        })
}

/// Run a profile file operation on the blocking pool.
async fn blocking(f: impl FnOnce() -> anyhow::Result<()> + Send + 'static) -> Result<(), Refusal> {
    match tokio::task::spawn_blocking(f).await {
        Ok(r) => r.map_err(profile_failure),
        Err(e) => Err(profile_failure(e.into())),
    }
}

/// The values of `t` for `viewer`: the device files (none without a device), then the
/// adapter's `game` and `machine` values when it has the `values` feature.
pub(super) async fn layers(
    t: &PageTarget,
    viewer: Viewer<'_>,
    clients: &Path,
) -> Result<Layers, Refusal> {
    let mut layers = Layers::default();
    if !viewer.client.is_empty() {
        let (clients, client) = (clients.to_path_buf(), viewer.client.to_owned());
        let (ext, game_id) = (t.ext.clone(), t.game_id.clone());
        let (game, device) = tokio::task::spawn_blocking(move || {
            let game = game_id.map_or_else(Map::new, |game_id| {
                match profiles::read_game(&clients, &client, &game_id) {
                    Ok(doc) => doc
                        .and_then(|d| d.get("settings")?.as_object().cloned())
                        .unwrap_or_default(),
                    Err(e) => {
                        mygs_library::log::line(
                            "host",
                            &format!(
                                "myhost host: stored game settings are unreadable and ignored: {e:#}"
                            ),
                        );
                        Map::new()
                    }
                }
            });
            (game, stored_player(&clients, &client, &ext))
        })
        .await
        .unwrap_or_default();
        layers.game_on_device = game.into_iter().collect();
        layers.device = device.into_iter().collect();
    }
    let hello = t
        .supervisor
        .hello()
        .await
        .map_err(|e| adapter_refusal(&t.ext, "hello", e))?;
    if hello.has("values") {
        if let Some(game) = &t.game {
            layers.game = values_get(t, Scope::Game, Some(game.clone())).await?;
        }
        layers.machine = values_get(t, Scope::Machine, None).await?;
    }
    // The active profile's values stand over the adapter's own game values.
    if super::game_profiles::holds_values(t) {
        let (profiles, _) = super::game_profiles::profiles(t, None).await?;
        layers.game.extend(profiles.active().values.clone());
    }
    Ok(layers)
}

async fn values_get(
    t: &PageTarget,
    scope: Scope,
    game: Option<String>,
) -> Result<BTreeMap<String, Value>, Refusal> {
    let params = serde_json::to_value(ValuesGet { scope, game }).map_err(|_| unavailable())?;
    let reply = t
        .supervisor
        .call("values.get", params)
        .await
        .map_err(|e| adapter_refusal(&t.ext, "values.get", e))?;
    serde_json::from_value::<Values>(reply)
        .map(|v| v.values)
        .map_err(|e| adapter_refusal(&t.ext, "values.get", e.into()))
}

impl InProcessLibrary {
    /// Route both transports through the same dispatch. Standalone library consumers
    /// have an extension adapter but no daemon store registry.
    pub(crate) async fn dispatch_page(
        &self,
        shared: Option<&Arc<Shared>>,
        of: PageOf<'_>,
        viewer: Viewer<'_>,
        clients: &Path,
        operation: PageOperation<'_>,
        run: Option<&RunState>,
    ) -> Result<(Option<String>, Description), Refusal> {
        if let Some(shared) = shared
            && let Some(target) = super::page_store::Target::resolve(shared, of).await?
        {
            return target.dispatch(shared, viewer, operation, run).await;
        }
        match operation {
            PageOperation::Get => self
                .page_with_run(of, viewer, clients, run)
                .await
                .map(|page| (None, page)),
            PageOperation::Set(write) => self
                .page_set(
                    of,
                    viewer,
                    clients,
                    write,
                    run.and_then(|run| run.game.as_deref()),
                )
                .await
                .map(|page| (None, page)),
            PageOperation::Run(item) => self.page_run(of, viewer, clients, item).await,
        }
    }

    /// Paired page reads, writes and game actions. `None` for other paths. The playing device is
    /// the paired client; `running` is the running game's game id.
    pub async fn page_route(&self, req: GameRequest<'_>) -> Option<Reply> {
        self.page_route_with_host(req, None).await
    }

    pub(crate) async fn page_route_with_host(
        &self,
        req: GameRequest<'_>,
        shared: Option<&Arc<Shared>>,
    ) -> Option<Reply> {
        let parts: Vec<&str> = req.path.strip_prefix("/mygs/v1/")?.split('/').collect();
        let (of, method, action) = match parts.as_slice() {
            ["games", id, "page"] => (PageOf::Game(id), "GET", None),
            ["games", id, "values"] => (PageOf::Game(id), "PUT", None),
            ["extensions", id, "page"] => (PageOf::Extension(id), "GET", None),
            ["extensions", id, "values"] => (PageOf::Extension(id), "PUT", None),
            ["games", id, "actions", item] => (PageOf::Game(id), "POST", Some(*item)),
            _ => return None,
        };
        let valid = match of {
            PageOf::Game(id) => hex64(id),
            PageOf::Extension(id) => mygs_extension::manifest::valid_id(id),
            PageOf::Store(_) => false,
        };
        if !valid || action.is_some_and(|item| !mygs_page::validate::valid_id(item)) {
            return Some(Reply::error(404, "not-found"));
        }
        if req.method != method {
            return Some(Reply::error(405, "method-not-allowed"));
        }
        let Some(client) = req.client else {
            return Some(Reply::error(400, "bad-client"));
        };
        let viewer = Viewer {
            client: &client.id,
            paired: true,
        };
        // An optional `locale` in the body; none (older receivers) is English as before.
        let tag = req.body.and_then(|b| b.get("locale"));
        if tag.is_some_and(|t| !t.as_str().is_some_and(|t| t.len() <= 35)) {
            return Some(Reply::error(400, "bad-body"));
        }
        let locale = mygs_page::i18n::locale(tag.and_then(Value::as_str));
        if let Some(item) = action {
            if !req.body.is_none_or(|v| {
                v.as_object()
                    .is_some_and(|b| b.keys().all(|k| k == "locale"))
            }) {
                return Some(Reply::error(400, "bad-body"));
            }
            let (_, mut page) = match self
                .dispatch_page(
                    shared,
                    of,
                    viewer,
                    req.clients,
                    PageOperation::Run(item),
                    Some(req.run),
                )
                .await
            {
                Ok(result) => result,
                Err(r) if r.code == "action-failed" => {
                    return Some(Reply::error(502, r.code));
                }
                Err(r) => return Some(r.into()),
            };
            mygs_page::i18n::localize(&mut page, locale);
            return Some(Reply::json(200, &serde_json::json!({ "page": page })));
        }
        let write = method == "PUT";
        let operation = if write {
            let Some(body) = req.body.and_then(Value::as_object) else {
                return Some(Reply::error(400, "bad-body"));
            };
            if Value::Object(body.clone()).to_string().len() > MAX_BODY {
                return Some(Reply::error(413, "body-too-large"));
            }
            let (Some(section), Some(revision), Some(values)) = (
                body.get("section").and_then(Value::as_str),
                body.get("revision").and_then(Value::as_str),
                body.get("values").and_then(Value::as_object),
            ) else {
                return Some(Reply::error(400, "bad-body"));
            };
            if values.is_empty() || values.len() > 128 {
                return Some(Reply::error(400, "bad-body"));
            }
            PageOperation::Set(PageWrite {
                section: section.to_owned(),
                revision: revision.to_owned(),
                values: values.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            })
        } else {
            PageOperation::Get
        };
        let mut page = match self
            .dispatch_page(shared, of, viewer, req.clients, operation, Some(req.run))
            .await
        {
            Ok((_, page)) => page,
            Err(refusal) => return Some(refusal.into()),
        };
        mygs_page::i18n::localize(&mut page, locale);
        let mut reply = Reply::json(200, &serde_json::to_value(&page).unwrap_or_default());
        // The revision names the values, not the labels: a translated page is always sent.
        if !write
            && locale == mygs_page::i18n::Locale::English
            && req.if_none_match == Some(page.revision.as_str())
        {
            reply.status = 304;
            reply.body.clear();
        }
        reply.etag = Some(page.revision);
        Some(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_adapters_own_refusal_keeps_its_code_and_message() {
        for code in [
            "recomp-required-option",
            "recomp-no-linux-build",
            "input-not-nup",
            "input-unreadable",
            "input-wrong-copy",
        ] {
            let error = anyhow::Error::new(AdapterError {
                code: code.into(),
                message: "Tick the licence first.".into(),
            });
            let refused = adapter_refusal("recomp", "job.plan", error);
            assert_eq!((refused.status, refused.code), (422, code));
            assert_eq!(refused.message, "Tick the licence first.");
        }
        let long = anyhow::Error::new(AdapterError {
            code: "input-unreadable".into(),
            message: format!("{}\u{1b}[31m\nsecond line", "x".repeat(300)),
        });
        let refused = adapter_refusal("recomp", "job.plan", long);
        assert_eq!(refused.code, "input-unreadable");
        assert_eq!(refused.message, "x".repeat(200));
        let other = anyhow::Error::new(AdapterError {
            code: "weird".into(),
            message: "raw".into(),
        });
        assert_eq!(
            adapter_refusal("recomp", "job.plan", other).code,
            "extension-unavailable"
        );
    }

    fn page(sections: Value) -> Description {
        serde_json::from_value(json!({ "sections": sections })).unwrap()
    }

    fn item<'a>(p: &'a Description, id: &str) -> &'a mygs_page::Item {
        mygs_page::validate::find(p, id).unwrap().1
    }

    fn layer(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    }

    fn numbers() -> Description {
        let n = |id: &str, default: Value| {
            json!({"id": id, "kind": "number", "label": "N", "min": 1, "max": 4,
                   "scope": "device", "default": default})
        };
        page(
            json!([{"id": "s", "surface": "panel", "tab": "source", "title": "S", "items": [
            n("a", json!(1)), n("b", json!(1)), n("c", json!(1)), n("d", json!(1)),
            n("e", json!(1)), n("f", Value::Null)]}]),
        )
    }

    #[test]
    fn a_save_replaces_a_device_game_file_that_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let clients = dir.path().join("clients");
        let client = "fbea1107-b8a1-9308-f214-9436ac325ac5";
        let game = "cd".repeat(32);
        let games = clients.join(client).join("games");
        std::fs::create_dir_all(&games).unwrap();
        std::fs::write(games.join(format!("{game}.json")), "not json").unwrap();
        save_game_on_device(&clients, client, &game, layer(&[("a", json!(2))])).unwrap();
        let doc = profiles::read_game(&clients, client, &game)
            .unwrap()
            .unwrap();
        assert_eq!(doc["settings"], json!({"a": 2}));
    }

    #[test]
    fn resolve_values_takes_the_first_fitting_layer_in_scope_order() {
        let mut p = numbers();
        let layers = Layers {
            game_on_device: layer(&[("a", json!(1)), ("e", json!("9"))]),
            device: layer(&[("a", json!(2)), ("b", json!(2)), ("e", json!("bad"))]),
            game: layer(&[("b", json!(3)), ("c", json!("3"))]),
            machine: layer(&[("c", json!(4)), ("d", json!(4)), ("e", json!(4))]),
        };
        resolve_values(&mut p, &layers, "test");
        let got = |p: &Description, id| (item(p, id).value.clone(), item(p, id).from);
        assert_eq!(got(&p, "a"), (json!(1), Some(ValueFrom::GameOnDevice)));
        assert_eq!(got(&p, "b"), (json!(2), Some(ValueFrom::Device)));
        assert_eq!(
            got(&p, "c"),
            (json!(3), Some(ValueFrom::Game)),
            "text 3 coerces"
        );
        assert_eq!(got(&p, "d"), (json!(4), Some(ValueFrom::Machine)));
        assert_eq!(
            got(&p, "e"),
            (json!(4), Some(ValueFrom::Machine)),
            "misfits fall through"
        );
        let none = Layers::default();
        resolve_values(&mut p, &none, "test");
        assert_eq!(got(&p, "a"), (json!(1), Some(ValueFrom::Default)));
        assert_eq!(got(&p, "f"), (Value::Null, None), "no value and no default");
    }

    #[test]
    fn paired_form_removes_host_paths_and_secrets() {
        let mut p = page(
            json!([{"id": "s", "surface": "panel", "tab": "source", "title": "S", "items": [
            {"id": "p", "kind": "path", "label": "P", "scope": "machine"},
            {"id": "l", "kind": "list", "label": "L", "scope": "machine"},
            {"id": "k", "kind": "secret", "label": "K", "scope": "device"},
            {"id": "r", "kind": "rows", "label": "R", "rows": [], "folder": "/games/addons"},
            {"id": "t", "kind": "switch", "label": "T", "scope": "device"}]},
            {"id": "only", "surface": "panel", "tab": "source", "title": "O", "items": [
            {"id": "p2", "kind": "path", "label": "P", "scope": "machine"}]}]),
        );
        paired_form(&mut p);
        let ids: Vec<&str> = p.sections[0].items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["r", "t"]);
        assert!(matches!(
            item(&p, "r").kind,
            Kind::Rows { folder: None, .. }
        ));
        assert_eq!(p.sections.len(), 1, "an emptied section goes");
    }

    #[test]
    fn paired_form_keeps_only_what_a_device_may_use() {
        let mut p = page(json!([{
            "id": "s", "surface": "panel", "tab": "source", "title": "S", "items": [
                {"id": "own", "kind": "switch", "label": "Own", "scope": "game", "reach": "host"},
                {"id": "args", "kind": "text", "label": "Args", "scope": "game", "format": "command"},
                {"id": "mode", "kind": "choice", "label": "Mode", "scope": "game", "options": [
                    {"value": "a", "label": "A"},
                    {"value": "b", "label": "B", "reach": "host"}]}]
        }]));
        let mode = item(&p, "mode").clone();
        assert!(!takes_owner_option(&mode, &json!("a")));
        assert!(takes_owner_option(&mode, &json!("b")));
        assert!(takes_owner_option(&mode, &json!(["a", "b"])));
        paired_form(&mut p);
        assert_eq!(p.sections[0].items.len(), 1);
        let Kind::Choice { options, .. } = &item(&p, "mode").kind else {
            panic!("a choice")
        };
        assert_eq!(options.len(), 1);
    }

    #[test]
    fn paired_form_leaves_no_trace_of_an_owners_option() {
        let mut p = page(json!([{
            "id": "s", "surface": "panel", "tab": "source", "title": "S", "items": [
                {"id": "mode", "kind": "choice", "label": "Mode", "scope": "game", "options": [
                    {"value": "a", "label": "A"},
                    {"value": "b", "label": "B", "reach": "host"}]},
                {"id": "shown", "kind": "switch", "label": "Shown", "scope": "game",
                 "visible_if": {"key": "mode", "equals": "b"}},
                {"id": "hidden", "kind": "switch", "label": "Hidden", "scope": "game",
                 "visible_if": {"key": "mode", "equals": "a"}},
                {"id": "chained", "kind": "switch", "label": "Chained", "scope": "game",
                 "visible_if": {"key": "hidden", "equals": true}}]
        }]));
        for i in &mut p.sections[0].items {
            i.value = if i.id == "mode" {
                json!("b")
            } else {
                json!(true)
            };
        }
        let mut other = p.clone();
        paired_form(&mut p);
        let ids: Vec<_> = p.sections[0].items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["shown", "chained"]);
        assert!(p.sections[0].items.iter().all(|i| i.visible_if.is_none()));

        // Off the owner's option the row stays, without that option as its default.
        other.sections[0].items[0].value = json!("a");
        other.sections[0].items[0].default = json!("b");
        paired_form(&mut other);
        assert_eq!(item(&other, "mode").value, json!("a"));
        assert_eq!(item(&other, "mode").default, Value::Null);
        // A reset could land on the owner's option, so the host would refuse it.
        assert!(item(&other, "mode").no_reset);
        assert!(!item(&other, "hidden").no_reset);
        assert!(item(&other, "hidden").visible_if.is_some());
    }

    #[test]
    fn paired_form_uses_host_wording_for_disabled_source_actions() {
        let mut p = page(json!([{
            "id": "source", "surface": "panel", "tab": "source", "title": "Source",
            "items": [{"id": "repair", "kind": "button", "label": "Repair", "remote": true,
                "disabled_reason": "Source diagnostics"}]
        }]));
        p.game = Some("ab".repeat(32));
        paired_form(&mut p);
        assert_eq!(
            item(&p, "repair").disabled_reason.as_deref(),
            Some("Unavailable")
        );
    }

    #[test]
    fn paired_form_keeps_only_bound_owner_job_buttons() {
        let mut p = page(json!([{
            "id": "s", "surface": "panel", "tab": "source", "title": "S", "items": [
                {"id": "unfinished", "kind": "button", "label": "Unfinished", "job": true,
                 "job_id": "8714e28c-7404-4b92-96f7-0b0e0d0c0b0a", "disabled_reason": "Running"},
                {"id": "finished", "kind": "button", "label": "Finished", "job": true,
                 "job_id": "e4f38a71-08db-4d57-a9e3-6eac95b71a03"},
                {"id": "unbound", "kind": "button", "label": "Unbound", "job": true},
                {"id": "owner", "kind": "button", "label": "Owner"},
                {"id": "remote", "kind": "button", "label": "Remote", "remote": true}
            ]
        }]));
        let mut extension = p.clone();
        p.game = Some("ab".repeat(32));
        let kept = [item(&p, "unfinished").clone(), item(&p, "remote").clone()];
        paired_form(&mut p);
        assert_eq!(p.sections[0].items, kept);

        paired_form(&mut extension);
        assert!(extension.sections.is_empty());
    }

    #[test]
    fn jobs_gate_keeps_job_items_only_when_advertised() {
        let mut p = page(
            json!([{"id": "s", "surface": "panel", "tab": "source", "title": "S", "items": [
            {"id": "b", "kind": "button", "label": "B", "job": true},
            {"id": "g", "kind": "progress", "label": "G", "job": "j"},
            {"id": "ok", "kind": "button", "label": "Ok"}]}]),
        );
        assert!(!gate_jobs(&mut p, true));
        assert_eq!(p.sections[0].items.len(), 3);
        assert!(gate_jobs(&mut p, false));
        let ids: Vec<&str> = p.sections[0].items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["ok"]);
        assert!(!gate_jobs(&mut p, false), "nothing left to drop");
    }
}
