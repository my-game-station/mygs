//! Which files in a game's folder are GOG's, so an uninstall leaves everything else. gogdl
//! keeps the build's depots, not its files; the lists behind them are public (no sign-in) and
//! never change for a build. What gogdl reads and where it writes was studied in its source
//! (GPL-3.0, 1.4.0: `dl/managers`, `dl/objects`); none of its code is here.
use crate::check::{Before, Listed, NOTE_FILES};
use crate::files::{self, VERSION};
use crate::gog::error;
use crate::gogdl;
use crate::library::{Record, word};
use crate::store::Gog;
use mygs_store_contract::own_files::{Content, Piece, StoreFile, Sum};
use mygs_store_contract::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

const CDN: &str = "https://gog-cdn-fastly.gog.com/content-system";
const SYSTEM: &str = "https://content-system.gog.com";
/// gogdl's record of a Linux build, in the game's folder: every file with its CRC-32.
const LINUX: &str = ".gogdl-linux-manifest";
/// gogdl's own records in a game's folder, the second a folder of downloaded pieces, and its
/// notes. Left behind, a new download would trust them and take removed files for present.
pub(crate) fn records() -> impl Iterator<Item = &'static str> {
    [LINUX, ".gogdl-download-cache"]
        .into_iter()
        .chain(NOTE_FILES)
}

/// The saved list of one game, `lists/<game>.json`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(crate) struct Saved {
    version: u32,
    /// The installed build it belongs to (`Gog::installed_as`).
    build: Option<String>,
    /// That build's files are in it.
    current: bool,
    /// An update started whose files are not in it.
    newer: bool,
    /// An uninstall of that build has begun to remove files.
    #[serde(default)]
    pub begun: bool,
    /// Files (lower case) the last run left missing or cut off. They stay gogdl's fault, not the
    /// player's change, until a run brings them.
    #[serde(default)]
    pub broken: BTreeSet<String>,
    /// The build an update wrote that left `broken`: installed once they are whole.
    #[serde(default)]
    pub update_to: Option<String>,
    /// gogdl recorded this build, but MyGS has not looked at its files since: what is missing is
    /// not known to be the player's change.
    #[serde(default)]
    pub unseen: bool,
    /// `Listed::unsure` of the installed build.
    #[serde(default)]
    pub unsure: BTreeSet<String>,
    pub files: Vec<StoreFile>,
}

impl Saved {
    /// What was broken before a run and still is, when the lists do not allow the full check:
    /// the build before has none (`listed` is the new one's), or there is none at all and the
    /// sizes are those saved with the finding. After an update that MyGS did not see the end of,
    /// every file that is not whole counts.
    pub fn still_broken(
        &self,
        root: &Path,
        listed: Option<&Listed>,
        or_longer: bool,
    ) -> BTreeSet<String> {
        let saved = Listed {
            files: self.files.clone(),
            unsure: self.unsure.clone(),
        };
        let mut broken = listed.unwrap_or(&saved).cut_off(root, or_longer);
        broken.retain(|path| self.unseen && listed.is_some() || self.broken.contains(path));
        broken
    }

    fn add(&mut self, files: Vec<StoreFile>) {
        self.files.extend(files);
        self.files.sort();
        self.files.dedup();
    }
}

/// GOG answered, and has no such list any more. Not a passing failure.
fn gone(detail: impl Into<String>) -> StoreError {
    error(
        codes::INTEGRITY,
        "GOG no longer lists the files of this game",
    )
    .with_detail(detail)
}

/// Nothing on this machine says which build the folder holds, so GOG cannot even be asked.
fn unlisted(detail: impl Into<String>) -> StoreError {
    error(
        codes::INSTALLATION_NOT_READY,
        "MyGS has no list of this game's files, so it cannot tell them from yours",
    )
    .with_detail(detail)
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

impl Gog {
    fn list_path(&self, game: &str) -> PathBuf {
        self.data.join("lists").join(format!("{game}.json"))
    }

    /// What tells one installed build from another: gogdl's own record of it, which it writes
    /// only when a download or update finished; for an imported game, its build id.
    fn installed_as(&self, game: &str, record: &Record) -> Option<String> {
        let linux = record.platform == Platform::Linux;
        let own = if linux {
            record.path.join(LINUX)
        } else {
            gogdl::manifest(&self.gogdl_config(), game)
        };
        match files::read::<Value>(&own) {
            Ok(Some(own)) => Some(mygs_library::sha256_hex(&own.to_string())),
            _ if linux => None,
            _ => record.build.clone(),
        }
    }

    /// The saved list when it belongs to the installed build. A Linux build's own record goes
    /// near the end of an uninstall; a list saved before that still counts.
    pub(crate) fn saved(&self, game: &str, record: &Record) -> Option<Saved> {
        let saved: Saved = files::read(&self.list_path(game)).ok().flatten()?;
        let installed = self.installed_as(game, record);
        let same =
            saved.build == installed || installed.is_none() && record.platform == Platform::Linux;
        same.then_some(saved)
    }

    fn saved_or_new(&self, game: &str, record: &Record) -> Saved {
        self.saved(game, record).unwrap_or_else(|| Saved {
            version: VERSION,
            build: self.installed_as(game, record),
            ..Default::default()
        })
    }

    /// The installed build's files.
    pub(crate) fn current_files(
        &self,
        game: &str,
        record: &Record,
        stop: &dyn StopSignal,
    ) -> StoreResult<Listed> {
        if record.platform == Platform::Linux {
            return linux_files(&record.path)
                .filter(|files| !files.is_empty())
                .map(|files| Listed {
                    files,
                    ..Default::default()
                })
                .ok_or_else(|| unlisted("the folder has no gogdl record"));
        }
        let own = files::read::<Value>(&gogdl::manifest(&self.gogdl_config(), game));
        match own {
            Ok(Some(build)) => self.build_files(&build, record, true, stop),
            _ => {
                let id = record
                    .build
                    .as_deref()
                    .ok_or_else(|| unlisted("the build is not known"))?;
                let build = self.build(game, record, Some(id), stop)?;
                self.build_files(&build, record, false, stop)
            }
        }
    }

    /// One of GOG's builds by its id, or the newest, as gogdl chooses it for an update.
    fn build(
        &self,
        game: &str,
        record: &Record,
        id: Option<&str>,
        stop: &dyn StopSignal,
    ) -> StoreResult<Value> {
        let platform = word(record.platform);
        let builds = self.ask(
            &format!("{SYSTEM}/products/{game}/os/{platform}/builds?generation=2"),
            stop,
        )?;
        let found = match id {
            Some(id) => list(&builds["items"]).find(|build| {
                ["build_id", "legacy_build_id"]
                    .iter()
                    .any(|key| text(&build[*key]).as_deref() == Some(id))
            }),
            None => list(&builds["items"])
                .find(|build| build["branch"].is_null())
                .or_else(|| builds["items"].get(0)),
        };
        let link = found
            .and_then(|build| build["link"].as_str())
            .ok_or_else(|| gone("GOG lists no such build"))?;
        self.ask(link, stop)
    }

    /// Every file of a build. With `installed` it is gogdl's own record, which names the DLCs
    /// it installed; an imported folder may hold any.
    fn build_files(
        &self,
        build: &Value,
        record: &Record,
        installed: bool,
        stop: &dyn StopSignal,
    ) -> StoreResult<Listed> {
        let first = build["version"] == 1;
        let product = if first { &build["product"] } else { build };
        let base = text(&product[if first { "rootGameID" } else { "baseProductId" }]);
        let language = build["HGLInstallLanguage"]
            .as_str()
            .or(record.lang.as_deref())
            .unwrap_or("*");
        let mut out = Vec::new();
        let mut unsure = BTreeSet::new();
        let mut shared: Vec<String> = list(&product["dependencies"]).filter_map(text).collect();
        for depot in list(&product["depots"]) {
            if let Some(id) = text(&depot["redist"]) {
                shared.push(id);
                continue;
            }
            let sure = surely_installed(depot, language, first);
            let owners: Vec<String> = if first {
                list(&depot["gameIDs"]).filter_map(text).collect()
            } else {
                text(&depot["productId"]).into_iter().collect()
            };
            let needed = owners.iter().any(|owner| {
                Some(owner) == base.as_ref()
                    || list(&build["HGLdlcs"]).any(|dlc| text(&dlc["id"]).as_ref() == Some(owner))
            });
            if other_language(depot, language) || installed && !(needed && for_64_bit(depot)) {
                continue;
            }
            let (Some(owner), Some(manifest)) = (owners.first(), depot["manifest"].as_str()) else {
                return Err(unlisted("a depot has no list"));
            };
            let url = if first {
                let stamp = text(&product["timestamp"]).unwrap_or_default();
                let platform = word(record.platform);
                format!("{CDN}/v1/manifests/{owner}/{platform}/{stamp}/{manifest}")
            } else {
                format!("{CDN}/v2/meta/{}", sharded(manifest))
            };
            let depot = match self.ask(&url, stop) {
                // A DLC an imported folder most likely does not have.
                Err(e) if e.code == codes::INTEGRITY && !needed => continue,
                depot => depot?,
            };
            let before = out.len();
            if first {
                out.extend(list(&depot["depot"]["files"]).filter_map(first_generation));
            } else {
                out.extend(
                    list(&depot["depot"]["items"])
                        .filter_map(|item| second_generation(item, owner, &record.path)),
                );
            }
            if !sure {
                unsure.extend(out[before..].iter().map(|file| file.path.to_lowercase()));
            }
        }
        if out.is_empty() {
            return Err(gone("the build lists no file"));
        }
        out.extend(self.shared_files(&shared, record, stop)?);
        Ok(Listed { files: out, unsure })
    }

    /// Tools such as DOSBox that gogdl puts into the game's folder. GOG lists only their
    /// present version, so an older one stays unless the list was saved with the download.
    fn shared_files(
        &self,
        ids: &[String],
        record: &Record,
        stop: &dyn StopSignal,
    ) -> StoreResult<Vec<StoreFile>> {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let known = self.ask(
            &format!("{SYSTEM}/dependencies/repository?generation=2"),
            stop,
        )?;
        let Some(link) = known["repository_manifest"].as_str() else {
            return Ok(vec![]);
        };
        let known = self.ask(link, stop)?;
        let mut out = Vec::new();
        for depot in list(&known["depots"]) {
            let elsewhere = depot["executable"]["path"]
                .as_str()
                .is_some_and(|path| path.starts_with("__redist"));
            let wanted = text(&depot["dependencyId"]).is_some_and(|id| ids.contains(&id));
            if let (true, false, Some(manifest)) = (wanted, elsewhere, depot["manifest"].as_str()) {
                let url = format!("{CDN}/v2/dependencies/meta/{}", sharded(manifest));
                let depot = self.ask(&url, stop)?;
                out.extend(
                    list(&depot["depot"]["items"])
                        .filter_map(|item| second_generation(item, "redist", &record.path)),
                );
            }
        }
        Ok(out)
    }

    /// A public GET. Only an answer that the list does not exist is final.
    fn ask(&self, url: &str, stop: &dyn StopSignal) -> StoreResult<Value> {
        if stop.stopped() {
            return Err(error(codes::CANCELLED, "Stopped"));
        }
        if !url.starts_with("https://") || !url.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(gone("a list has no usable address"));
        }
        let offline = |cause: String| {
            error(codes::CONNECTION_REQUIRED, "GOG could not be reached").with_detail(cause)
        };
        match self.web.get(url, None, 30).map_err(offline)? {
            (200..=299, body) if !body.is_null() => Ok(body),
            (status @ (403 | 404 | 410), _) => Err(gone(format!("GOG answered {status}"))),
            (429, _) => Err(error(codes::RATE_LIMITED, "GOG asks to wait a moment")),
            (status, _) => Err(offline(format!("GOG answered {status}"))),
        }
    }

    /// Before an update writes: from now on the folder holds files of both builds. Never
    /// fails the update; what is missing here is asked for at the uninstall.
    /// Answers what the folder is like now; `None` when GOG gives no list of the build.
    pub(crate) fn note_update(
        &self,
        game: &str,
        record: &Record,
        stop: &dyn StopSignal,
    ) -> Option<Before> {
        let mut saved = self.saved_or_new(game, record);
        // A list of another build than the one gogdl recorded: the last update ended, but MyGS
        // did not get to look at its files. That holds until a run ends with a look at them.
        saved.unseen |= files::read::<Saved>(&self.list_path(game))
            .is_ok_and(|list| list.is_some_and(|list| list.build != saved.build));
        let before = self.current_files(game, record, stop).ok().map(|listed| {
            let mut cut_off = listed.cut_off(&record.path, false);
            cut_off.retain(|path| !saved.unseen && !saved.broken.contains(path));
            Before { listed, cut_off }
        });
        if !saved.current
            && let Some(before) = &before
        {
            saved.add(before.listed.files.clone());
            saved.current = true;
        }
        // shortcut: the new files of a Linux build are only in GOG's installer, behind a
        // sign-in; after an interrupted Linux update they stay in the folder. Upgrade if
        // that happens to real installs.
        if record.platform != Platform::Linux {
            match self.newest_files(game, record, stop) {
                Ok(listed) => {
                    saved.add(listed.files);
                    saved.newer = false;
                }
                Err(_) => saved.newer = true,
            }
        }
        self.save(game, &saved);
        before
    }

    fn newest_files(
        &self,
        game: &str,
        record: &Record,
        stop: &dyn StopSignal,
    ) -> StoreResult<Listed> {
        let mut build = self.build(game, record, None, stop)?;
        // The language gogdl updates in: the worker names none.
        build["HGLInstallLanguage"] = json!("en-US");
        self.build_files(&build, record, true, stop)
    }

    /// After a finished download, update or repair: the installed build's list, unless it is
    /// saved already. The game is installed either way.
    pub(crate) fn note_installed(&self, game: &str, record: &Record, listed: StoreResult<Listed>) {
        if self.saved(game, record).is_some_and(|saved| {
            let seen = !saved.unseen && saved.broken.is_empty();
            saved.current && !saved.newer && !saved.begun && seen
        }) {
            return;
        }
        match listed {
            Ok(Listed { files, unsure }) => {
                let mut saved = Saved {
                    version: VERSION,
                    build: self.installed_as(game, record),
                    current: true,
                    unsure,
                    ..Default::default()
                };
                saved.add(files);
                self.save(game, &saved);
            }
            Err(e) => {
                mygs_library::log::line(
                    "gog",
                    &format!("file list not saved game={game}: {} {}", e.code, e.detail),
                );
                match self.saved(game, record) {
                    // The game is whole again: a new uninstall begins from the start.
                    Some(mut saved) if saved.begun => {
                        saved.begun = false;
                        self.save(game, &saved);
                    }
                    Some(_) => {}
                    // A list of the build before says nothing any more.
                    None => {
                        let _ = self.forget_list(game);
                    }
                }
            }
        }
    }

    /// The build an unfinished update wrote.
    pub(crate) fn update_to(&self, game: &str, record: &Record) -> Option<String> {
        self.saved(game, record)?.update_to
    }

    /// A run ended with `broken` files: the build in the folder is not whole yet.
    pub(crate) fn note_broken(
        &self,
        game: &str,
        record: &Record,
        broken: BTreeSet<String>,
        update_to: Option<String>,
    ) {
        let mut saved = self.saved_or_new(game, record);
        saved.broken = broken;
        saved.update_to = update_to.or(saved.update_to);
        self.save(game, &saved);
    }

    fn save(&self, game: &str, saved: &Saved) {
        if let Err(e) = files::write(&self.list_path(game), saved) {
            mygs_library::log::line(
                "gog",
                &format!("file list not saved game={game}: {}", e.detail),
            );
        }
    }

    /// What an uninstall may remove, saved first so that a second try needs no connection.
    pub(crate) fn own_files(
        &self,
        game: &str,
        record: &Record,
        stop: &dyn StopSignal,
    ) -> StoreResult<Saved> {
        let mut saved = self.saved_or_new(game, record);
        if !saved.current {
            saved.add(self.current_files(game, record, stop)?.files);
            saved.current = true;
        }
        if saved.newer {
            match self.newest_files(game, record, stop) {
                Ok(listed) => saved.add(listed.files),
                // The installed build's own list is enough to go on.
                Err(e) if e.code == codes::INTEGRITY => {}
                Err(e) => return Err(e),
            }
            saved.newer = false;
        }
        if saved.files.is_empty() {
            return Err(unlisted("the saved list is empty"));
        }
        self.save(game, &saved);
        Ok(saved)
    }

    /// The uninstall is about to remove its first file; a later run knows it by this.
    pub(crate) fn begin_uninstall(&self, game: &str, saved: &Saved) -> StoreResult<()> {
        let saved = Saved {
            begun: true,
            ..saved.clone()
        };
        files::write(&self.list_path(game), &saved)
    }

    pub(crate) fn forget_list(&self, game: &str) -> StoreResult<()> {
        files::remove(&self.list_path(game))
    }

    fn kept_path(&self, game: &str) -> PathBuf {
        self.data.join("kept").join(format!("{game}.json"))
    }

    /// What `remember` wrote: `left_alone` names each folder by its identity, `paths` by the path
    /// alone (no creation times there, or an older entry).
    fn kept(&self, game: &str) -> Value {
        let kept: Option<Value> = files::read(&self.kept_path(game)).ok().flatten();
        kept.filter(Value::is_object).unwrap_or_else(|| json!({}))
    }

    fn remember(&self, game: &str, list: &str, entry: Value) -> StoreResult<()> {
        let mut kept = self.kept(game);
        kept["version"] = json!(VERSION);
        let mut entries = kept[list].as_array().cloned().unwrap_or_default();
        if !entries.contains(&entry) {
            entries.push(entry);
        }
        kept[list] = json!(entries);
        files::write(&self.kept_path(game), &kept)
    }

    /// An uninstall or a cancel left files in `folder`: a new download may go there, but not into
    /// another folder at that path later. An empty one needs no record.
    pub(crate) fn keep_folder(&self, game: &str, folder: &Path) -> StoreResult<()> {
        if own_files::is_empty_folder(folder) {
            return Ok(());
        }
        match own_files::folder_identity(folder) {
            Some(identity) => {
                let entry = json!({"path": folder, "identity": identity});
                self.remember(game, "left_alone", entry)
            }
            None => self.remember(game, "paths", json!(folder)),
        }
    }

    /// A cancel found `folder` missing, or not to be the one its download's `marker` names. A
    /// new download may fill it only once it is that folder. A marker that cannot tell counts
    /// for the folder that is there now, and for none that comes later.
    pub(crate) fn keep_left_alone(
        &self,
        game: &str,
        folder: &Path,
        marker: &Value,
    ) -> StoreResult<()> {
        match &marker["identity"] {
            Value::String(identity) => {
                let entry = json!({"path": folder, "identity": identity});
                self.remember(game, "left_alone", entry)
            }
            _ if folder.exists() => self.keep_folder(game, folder),
            _ => Ok(()),
        }
    }

    /// A download run ended early. One that brought no file leaves no marker, so that nothing
    /// put into its folder later counts as the download's.
    pub(crate) fn drop_empty_download(&self, game: &str) -> StoreResult<()> {
        let marker: Value = files::read(&self.partial(game))?.unwrap_or_default();
        let Some(folder) = marker["path"].as_str().map(PathBuf::from) else {
            return Ok(());
        };
        if !own_files::brought_nothing(&marker, &folder) {
            return Ok(());
        }
        if folder.exists() {
            self.keep_folder(game, &folder)?;
        }
        files::remove_tree(&self.data.join("support").join(game))?;
        files::remove(&self.partial(game))
    }

    /// Whether a download of `game` may write into `folder`: nothing is there, it is the folder an
    /// unfinished download of it made (a marker that cannot tell counts by its path), or an uninstall or a cancel of the game left it.
    pub(crate) fn may_fill(&self, game: &str, folder: &Path) -> bool {
        let kept = self.kept(game);
        let names = |entry: &Value| {
            let path = entry.as_str();
            path.is_some_and(|path| same(Path::new(path), folder))
        };
        !folder.exists()
            || own_files::is_empty_folder(folder)
            || self.started(game, folder).is_some_and(|marker| {
                let identity = marker["identity"].as_str();
                identity.is_none_or(|identity| own_files::made_at(identity, folder))
            })
            || list(&kept["paths"]).any(names)
            || list(&kept["left_alone"]).any(|entry| {
                names(&entry["path"])
                    && entry["identity"]
                        .as_str()
                        .is_some_and(|identity| own_files::made_at(identity, folder))
            })
    }

    /// The marker of an unfinished download, when it names `folder`. `own_files::is_marked`
    /// tells whether that is still the same folder.
    pub(crate) fn started(&self, game: &str, folder: &Path) -> Option<Value> {
        let marker: Value = files::read(&self.partial(game)).ok().flatten()?;
        let path = marker["path"].as_str().map(PathBuf::from)?;
        same(&path, folder).then_some(marker)
    }
}

fn same(one: &Path, other: &Path) -> bool {
    one == other || matches!((one.canonicalize(), other.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// `ab/cd/abcd...`, where GOG keeps a list.
fn sharded(manifest: &str) -> String {
    match (manifest.get(..2), manifest.get(2..4)) {
        (Some(a), Some(b)) if !manifest.contains('/') => format!("{a}/{b}/{manifest}"),
        _ => manifest.into(),
    }
}

/// A depot only for languages other than the installed one. A language that is not a code
/// (`English`, in old builds) cannot be told apart and counts as installed.
fn other_language(depot: &Value, installed: &str) -> bool {
    fn code(language: &str) -> Option<String> {
        let primary = language.split(['-', '_']).next()?;
        (primary.len() == 2 && primary.bytes().all(|b| b.is_ascii_alphabetic()))
            .then(|| primary.to_ascii_lowercase())
    }
    let Some(installed) = code(installed) else {
        return false;
    };
    let mut any = false;
    for language in list(&depot["languages"]).filter_map(Value::as_str) {
        any = true;
        if code(language).is_none_or(|code| code == installed) {
            return false;
        }
    }
    any
}

/// gogdl leaves out a depot for 32-bit systems only.
fn for_64_bit(depot: &Value) -> bool {
    let mut bits = list(&depot["osBitness"]).peekable();
    bits.peek().is_none() || bits.any(|bits| bits == "64")
}

/// A depot gogdl certainly installs. `other_language` is generous, as an uninstall must be; what
/// only that lets through (`en-GB` for `en-US`, a language by its name) may not be there.
fn surely_installed(depot: &Value, installed: &str, first: bool) -> bool {
    let mut languages = list(&depot["languages"])
        .filter_map(Value::as_str)
        .peekable();
    if languages.peek().is_none() {
        return first;
    }
    let every = if first { "Neutral" } else { "*" };
    languages.any(|language| {
        language == every
            || language.eq_ignore_ascii_case(installed)
            || installed == "en-US" && matches!(language, "en" | "English")
    })
}

/// gogdl puts installer data into `gog-support` in the game's folder when a run names no other
/// place, as updates and repairs by an older MyGS did.
fn placed(path: String, support: bool, owner: Option<&str>) -> String {
    match (support, owner) {
        (false, _) => path,
        (true, None) => format!("gog-support/{path}"),
        (true, Some(owner)) => format!("gog-support/{owner}/{path}"),
    }
}

fn first_generation(file: &Value) -> Option<StoreFile> {
    let path = file["path"].as_str()?.trim_start_matches('/').to_owned();
    let size = file["size"].as_u64()?;
    let hash = file["hash"].as_str().unwrap_or_default();
    let path = placed(path, file["support"] == true, None);
    (file.get("directory").is_none()).then(|| StoreFile::whole(path, size, Sum::Md5(hash.into())))
}

fn second_generation(item: &Value, owner: &str, root: &Path) -> Option<StoreFile> {
    let path = item["path"].as_str()?.replace('\\', "/");
    let path = path.trim_start_matches('/').to_owned();
    let content = match item["type"].as_str()? {
        "DepotFile" => Content::File(
            item["chunks"]
                .as_array()?
                .iter()
                .map(|chunk| {
                    Some(Piece {
                        size: chunk["size"].as_u64()?,
                        sum: Sum::Md5(chunk["md5"].as_str()?.into()),
                    })
                })
                .collect::<Option<_>>()?,
        ),
        // gogdl links to the full path.
        "DepotLink" => Content::Link(root.join(item["target"].as_str()?).to_str()?.into()),
        _ => return None,
    };
    let support = list(&item["flags"]).any(|flag| flag == "support");
    Some(StoreFile {
        path: placed(path, support, Some(owner)),
        content,
    })
}

/// The files gogdl recorded for a Linux build. A link is recorded by the checksum of its
/// target as GOG wrote it, and made with the full path: it counts when the two agree.
fn linux_files(root: &Path) -> Option<Vec<StoreFile>> {
    let own: Value = files::read(&root.join(LINUX)).ok().flatten()?;
    Some(
        list(&own["files"])
            .filter_map(|file| {
                let path = file["file_name"].as_str()?.strip_prefix("data/noarch/")?;
                let size = file["size"].as_u64()?;
                let sum = Sum::Crc32(file["crc32"].as_u64()?.try_into().ok()?);
                if file["is_symlink"] != true {
                    return Some(StoreFile::whole(path, size, sum));
                }
                let link = root.join(path);
                let target = std::fs::read_link(&link).ok()?;
                let written = relative(&target, link.parent()?);
                let written = written.to_str()?.as_bytes();
                (written.len() as u64 == size && sum.is_of(written)).then(|| StoreFile {
                    path: path.into(),
                    content: Content::Link(target.to_string_lossy().into_owned()),
                })
            })
            .collect(),
    )
}

/// `target` as seen from `folder`.
fn relative(target: &Path, folder: &Path) -> PathBuf {
    if target.is_relative() {
        return target.into();
    }
    let (to, from): (Vec<Component>, Vec<Component>) =
        (target.components().collect(), folder.components().collect());
    let common = to.iter().zip(&from).take_while(|(a, b)| a == b).count();
    let up = from[common..].iter().map(|_| Component::ParentDir);
    up.chain(to[common..].iter().copied()).collect()
}
