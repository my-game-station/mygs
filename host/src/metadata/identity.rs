//! `<config>/mygs/game-identity.json`: what each library variant was matched to, and when.
//! Loaded once; the worker updates it and the library route reads the copy in memory.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

const VERSION: u32 = 1;
const LIMIT: u64 = 64 * 1024 * 1024;
const DAY: u64 = 24 * 60 * 60;
/// A match is looked up again after this long.
pub const MATCH_DAYS: u64 = 30;
/// A definite miss is looked up again after this long.
pub const MISS_DAYS: u64 = 7;
/// A game gone from the library is forgotten after this long.
pub const GONE_DAYS: u64 = 30;

/// The store in `<config>/mygs`.
pub fn path(config: &Path) -> PathBuf {
    config.join("game-identity.json")
}

/// What a source says about a game.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<i32>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub platforms: Vec<String>,
    /// IGDB's slug of the game (what Wikidata knows it by).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
}

/// The source's image ids for a game.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtIds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
}

impl ArtIds {
    pub fn is_empty(&self) -> bool {
        self.cover.is_none() && self.background.is_none()
    }
}

/// One variant's match (or definite miss).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// "auto", or "manual": never looked up again.
    pub matched: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<Info>,
    #[serde(default)]
    pub art: ArtIds,
    /// Unix seconds.
    pub checked_at: u64,
    #[serde(default)]
    pub miss: bool,
    /// When the game was last seen in the library (Unix seconds, updated at most daily).
    #[serde(default)]
    pub seen_at: u64,
    /// Image ids found unusable (a cover of the wrong shape, a dead link): never fetched
    /// again for this game.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<String>,
    /// The title the owner gave the game: shown in place of the library's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The images the owner chose, as art store ids: served before any other art.
    #[serde(default, skip_serializing_if = "ArtIds::is_empty")]
    pub chosen: ArtIds,
    /// The game's logo: none chosen yet (`None`), an art store id, or the owner's No logo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<Logo>,
    /// The fingerprint of what an automatic match was found with (title, platform, ids):
    /// other inputs make it due at once. `None` in records written before it was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<String>,
}

impl Record {
    /// Whether the record holds anything the owner chose in Identify. Not the logo alone:
    /// `take_logo` sets one on automatic matches too.
    fn owner_choice(&self) -> bool {
        self.matched == "manual" || self.title.is_some() || !self.chosen.is_empty()
    }
}

/// A logo choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Logo {
    /// The image with this art store id.
    Art(String),
    /// The owner chose No logo: never replaced by an automatic one.
    NoLogo,
}

impl Logo {
    /// The art store id of the image, if any.
    pub fn art(&self) -> Option<&str> {
        match self {
            Logo::Art(id) => Some(id),
            Logo::NoLogo => None,
        }
    }
}

impl Record {
    pub fn found(source: &str, game: u64, root: u64, info: Info, art: ArtIds, now: u64) -> Self {
        Self {
            matched: "auto".into(),
            source: source.into(),
            game: Some(game),
            root: Some(root),
            info: Some(info),
            art,
            checked_at: now,
            miss: false,
            seen_at: now,
            refused: Vec::new(),
            title: None,
            chosen: ArtIds::default(),
            logo: None,
            inputs: None,
        }
    }

    pub fn missed(source: &str, now: u64) -> Self {
        Self {
            matched: "auto".into(),
            source: source.into(),
            game: None,
            root: None,
            info: None,
            art: ArtIds::default(),
            checked_at: now,
            miss: true,
            seen_at: now,
            refused: Vec::new(),
            title: None,
            chosen: ArtIds::default(),
            logo: None,
            inputs: None,
        }
    }

    /// The owner's own record for a game no source was chosen for.
    pub fn owner(now: u64) -> Self {
        Self {
            matched: "manual".into(),
            source: "owner".into(),
            miss: false,
            ..Self::missed("owner", now)
        }
    }

    /// `<source>:<game>` for a match: copies matched to the same game are one title.
    pub fn identity_key(&self) -> Option<String> {
        (!self.miss)
            .then_some(self.game?)
            .map(|game| format!("{}:{game}", self.source))
    }

    /// `<source>:<root>` for a match: a remaster, remake or edition shares its original's
    /// root, so they are one family, listed side by side.
    pub fn root_key(&self) -> Option<String> {
        (!self.miss)
            .then_some(self.root?)
            .map(|root| format!("{}:{root}", self.source))
    }
}

/// An image chosen from a source's list: kept on a refresh while the source still
/// offers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chosen {
    pub id: u64,
    pub url: String,
}

/// What SteamGridDB has for one variant: its game and the grid and hero chosen.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceArt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<Chosen>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hero: Option<Chosen>,
    /// The logo to take automatically while the game's match has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<Chosen>,
    /// Unix seconds.
    pub checked_at: u64,
    #[serde(default)]
    pub seen_at: u64,
    /// The kinds asked for at the last look ("grid", "hero"): a kind not asked is asked
    /// when the game needs it, without waiting for the look to be due.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asked: Vec<String>,
    /// Image ids found unusable: never chosen again for this game.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<u64>,
    /// The fingerprint of what the game was looked up with (as on `Record`). `None` in
    /// entries written before it was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<String>,
}

/// A logo taken automatically for a game whose record has none (an unmatched game, or a
/// match no source had a logo for): the art store id, or none found as of `checked_at`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoLogo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub art: Option<String>,
    /// The named Steam logo URL checked by a pass that found no logo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steam_asset: Option<String>,
    /// Unix seconds.
    pub checked_at: u64,
    #[serde(default)]
    pub seen_at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    version: u32,
    #[serde(default)]
    games: BTreeMap<String, Record>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    steamgriddb: BTreeMap<String, SourceArt>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    logos: BTreeMap<String, AutoLogo>,
}

/// Mark present entries seen (at most daily) and drop those gone for `GONE_DAYS`, except
/// the ones `kept` holds on to; whether anything changed.
fn tend<T>(
    map: &mut BTreeMap<String, T>,
    present: &BTreeSet<String>,
    now: u64,
    kept: impl Fn(&T) -> bool,
    times: impl Fn(&mut T) -> (&mut u64, u64),
) -> bool {
    let mut changed = false;
    map.retain(|id, entry| {
        let pinned = kept(entry);
        let (seen_at, checked_at) = times(entry);
        if present.contains(id) {
            if now.saturating_sub(*seen_at) >= DAY {
                *seen_at = now;
                changed = true;
            }
            true
        } else {
            let keep = pinned || now.saturating_sub((*seen_at).max(checked_at)) < GONE_DAYS * DAY;
            changed |= !keep;
            keep
        }
    });
    changed
}

/// The identity store: read once, kept in memory, written atomically (0600) under a lock.
/// The host's background worker is its one writer (the flock guards the file, it does
/// not merge another process's records).
#[derive(Debug)]
pub struct IdentityStore {
    path: PathBuf,
    records: RwLock<BTreeMap<String, Record>>,
    art: RwLock<BTreeMap<String, SourceArt>>,
    logos: RwLock<BTreeMap<String, AutoLogo>>,
    /// Records changed in memory since the last write.
    dirty: std::sync::atomic::AtomicBool,
    /// Records remembered since the last write.
    pending: std::sync::atomic::AtomicUsize,
    /// The file on disk could not be loaded: the next write puts it aside first.
    unread: std::sync::atomic::AtomicBool,
}

impl IdentityStore {
    /// The store at `path`; empty when the file is missing, too large, unreadable or of
    /// another version. Such a file is kept aside, never written over.
    pub fn load(path: PathBuf) -> Self {
        use std::io::Read;
        let mut text = String::new();
        let read = std::fs::File::open(&path)
            .and_then(|file| file.take(LIMIT + 1).read_to_string(&mut text));
        let loaded = match read {
            Ok(n) if (n as u64) > LIMIT => Err("too large".to_owned()),
            Ok(_) => match serde_json::from_str::<File>(&text) {
                Ok(file) if file.version == VERSION => Ok(file),
                Ok(file) => Err(format!("version {}", file.version)),
                Err(error) => Err(error.to_string()),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(File::default()),
            Err(error) => Err(error.to_string()),
        };
        let unread = loaded.is_err();
        let file = loaded.unwrap_or_else(|error| {
            mygs_library::log::line("host", &format!("game identity not loaded: {error}"));
            File::default()
        });
        Self {
            path,
            records: RwLock::new(file.games),
            art: RwLock::new(file.steamgriddb),
            logos: RwLock::new(file.logos),
            dirty: Default::default(),
            pending: Default::default(),
            unread: unread.into(),
        }
    }

    pub fn get(&self, id: &str) -> Option<Record> {
        self.records
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    /// Whether `id` should be looked up now: never looked up, a match older than
    /// `MATCH_DAYS`, or a miss older than `MISS_DAYS`. A manual match never is.
    pub fn due(&self, id: &str, now: u64) -> bool {
        match self.get(id) {
            None => true,
            Some(record) if record.matched == "manual" => false,
            Some(record) => {
                let days = if record.miss { MISS_DAYS } else { MATCH_DAYS };
                now.saturating_sub(record.checked_at) >= days * DAY
            }
        }
    }

    /// `due`, or an automatic record found with other `inputs` than these. A record
    /// written before inputs were kept counts as other inputs: it is checked once, since
    /// the game may carry ids it did not have then.
    pub fn due_with(&self, id: &str, now: u64, inputs: &str) -> bool {
        self.due(id, now)
            || self.get(id).is_some_and(|record| {
                record.matched != "manual" && record.inputs.as_deref() != Some(inputs)
            })
    }

    /// What SteamGridDB has for `id`.
    pub fn art(&self, id: &str) -> Option<SourceArt> {
        self.art
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    /// Whether SteamGridDB should be asked about `id` now: never asked, a game found more
    /// than `MATCH_DAYS` ago, none found more than `MISS_DAYS` ago.
    pub fn art_due(&self, id: &str, now: u64) -> bool {
        match self.art(id) {
            None => true,
            Some(art) => {
                let days = if art.game.is_some() {
                    MATCH_DAYS
                } else {
                    MISS_DAYS
                };
                now.saturating_sub(art.checked_at) >= days * DAY
            }
        }
    }

    /// `art_due`, or a look made with other `inputs` than these (none kept counts as
    /// other), so a renamed game or one with new ids is looked up again at once.
    pub fn art_due_with(&self, id: &str, now: u64, inputs: &str) -> bool {
        self.art_due(id, now)
            || self
                .art(id)
                .is_some_and(|art| art.inputs.as_deref() != Some(inputs))
    }

    /// Every source image URL a record still refers to (SteamGridDB choices, IGDB covers
    /// and artworks not refused): the downloads to keep.
    pub fn image_urls(&self) -> BTreeSet<String> {
        use super::igdb::{BACKGROUND_SIZE, COVER_SIZE, image_url};
        let mut urls: BTreeSet<String> = self
            .art
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .flat_map(|art| [&art.grid, &art.hero])
            .flatten()
            .map(|chosen| chosen.url.clone())
            .collect();
        for record in self
            .records
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
        {
            let wanted = [
                (COVER_SIZE, &record.art.cover),
                (BACKGROUND_SIZE, &record.art.background),
            ];
            for (size, id) in wanted {
                if let Some(id) = id
                    .as_deref()
                    .filter(|id| !record.refused.iter().any(|r| r == id))
                {
                    urls.insert(image_url(size, id));
                }
            }
        }
        urls
    }

    /// Where the `n`th file that could not be loaded is kept.
    fn aside(&self, n: u32) -> PathBuf {
        self.path.with_extension(format!("json.unread-{n}"))
    }

    /// Whether a file that could not be loaded is kept: images it names are not known here,
    /// so none may be deleted as unused.
    pub fn has_unread(&self) -> bool {
        // shortcut: unused art is not cleaned up while a file is set aside, read its image ids if the art folder grows too large
        self.unread.load(std::sync::atomic::Ordering::SeqCst) || self.aside(1).exists()
    }

    /// The art store ids the owner chose for any game: the files to keep.
    pub fn chosen_ids(&self) -> BTreeSet<String> {
        self.records
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .flat_map(|record| {
                [
                    record.chosen.cover.as_deref(),
                    record.chosen.background.as_deref(),
                    record.logo.as_ref().and_then(Logo::art),
                ]
            })
            .flatten()
            .map(str::to_owned)
            .chain(
                self.logos
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .filter_map(|logo| logo.art.clone()),
            )
            .collect()
    }

    /// The art store id of `id`'s logo: the record's choice (none for No logo), else the
    /// one taken automatically.
    pub fn logo(&self, id: &str) -> Option<String> {
        match self.get(id).and_then(|record| record.logo) {
            Some(logo) => logo.art().map(str::to_owned),
            None => self
                .logos
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .get(id)
                .and_then(|logo| logo.art.clone()),
        }
    }

    /// Whether `id` should look for a logo now: none chosen on its record (No logo is a
    /// choice), none taken automatically, and no miss newer than `MISS_DAYS`.
    pub fn needs_logo(&self, id: &str, now: u64) -> bool {
        self.needs_logo_for(id, now, None)
    }

    /// A named Steam logo that was not checked can reopen a recent miss.
    pub fn needs_logo_for(&self, id: &str, now: u64, steam_asset: Option<&str>) -> bool {
        if self.get(id).is_some_and(|record| record.logo.is_some()) {
            return false;
        }
        match self.logos.read().unwrap_or_else(|e| e.into_inner()).get(id) {
            None => true,
            Some(logo) => {
                logo.art.is_none()
                    && (steam_asset.is_some_and(|asset| Some(asset) != logo.steam_asset.as_deref())
                        || now.saturating_sub(logo.checked_at) >= MISS_DAYS * DAY)
            }
        }
    }

    /// Keep the logo taken automatically for `id` (`None`: none found), in memory.
    pub fn keep_logo(&self, id: &str, art: Option<String>, now: u64, steam_asset: Option<&str>) {
        self.logos
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                id.to_owned(),
                AutoLogo {
                    art,
                    steam_asset: steam_asset.map(str::to_owned),
                    checked_at: now,
                    seen_at: now,
                },
            );
        self.pending
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.dirty.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Forget `id`'s record, in memory and on disk: the next pass matches the game again.
    pub fn forget(&self, id: &str) -> std::io::Result<()> {
        if self.records().remove(id).is_some() {
            self.dirty.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        self.flush()
    }

    /// Write the records once at least `every` were remembered since the last write.
    pub fn save_batch(&self, every: usize) -> std::io::Result<()> {
        if self.pending.load(std::sync::atomic::Ordering::SeqCst) < every {
            return Ok(());
        }
        self.flush()
    }

    /// Keep `art` for `id` in memory; `save` writes it.
    pub fn remember_art(&self, id: &str, art: SourceArt) {
        self.pending
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.art
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_owned(), art);
        self.dirty.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn records(&self) -> std::sync::RwLockWriteGuard<'_, BTreeMap<String, Record>> {
        self.records.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Keep `record` for `id` in memory; `save` writes it.
    pub fn remember(&self, id: &str, record: Record) {
        self.pending
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.records().insert(id.to_owned(), record);
        self.dirty.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Keep a background result for `id` in memory, decided under the write lock: dropped
    /// (`false`) when the owner's manual record is there now, whatever was read before the
    /// requests; the owner's title and chosen images are carried over.
    pub fn remember_auto(&self, id: &str, mut record: Record) -> bool {
        let mut records = self.records();
        if let Some(current) = records.get(id) {
            if current.matched == "manual" {
                return false;
            }
            record.title = current.title.clone();
            record.chosen = current.chosen.clone();
            record.logo = current.logo.clone();
        }
        records.insert(id.to_owned(), record);
        drop(records);
        self.pending
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.dirty.store(true, std::sync::atomic::Ordering::SeqCst);
        true
    }

    /// Note IGDB's `slug` on `id`'s record, in memory, when it is still the IGDB match
    /// `game` with information and no slug. Nothing else on the record changes.
    pub fn set_slug(&self, id: &str, game: u64, slug: String) {
        let mut records = self.records();
        let Some(info) = records
            .get_mut(id)
            .filter(|record| !record.miss && record.source == "igdb" && record.game == Some(game))
            .and_then(|record| record.info.as_mut())
            .filter(|info| info.slug.is_none())
        else {
            return;
        };
        info.slug = Some(slug);
        drop(records);
        self.pending
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.dirty.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Take the logo `art` (an art store id) for `id` automatically, in memory: only on a
    /// match with no logo chosen yet, decided under the write lock.
    pub fn take_logo(&self, id: &str, art: String) -> bool {
        let mut records = self.records();
        let Some(record) = records
            .get_mut(id)
            .filter(|record| !record.miss && record.logo.is_none())
        else {
            return false;
        };
        record.logo = Some(Logo::Art(art));
        drop(records);
        self.pending
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.dirty.store(true, std::sync::atomic::Ordering::SeqCst);
        true
    }

    /// Mark `image` unusable for `id` on the record that is there now (memory only).
    pub fn refuse_image(&self, id: &str, image: &str) {
        if let Some(record) = self.records().get_mut(id)
            && !record.refused.iter().any(|refused| refused == image)
        {
            record.refused.push(image.to_owned());
            self.dirty.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Replace `id`'s record with what `change` makes of the one there now, under the
    /// write lock, and write it: the owner's edits.
    pub fn change(
        &self,
        id: &str,
        change: impl FnOnce(Option<Record>) -> Record,
    ) -> std::io::Result<Record> {
        let record = {
            let mut records = self.records();
            let record = change(records.get(id).cloned());
            records.insert(id.to_owned(), record.clone());
            record
        };
        self.dirty.store(true, std::sync::atomic::Ordering::SeqCst);
        self.flush()?;
        Ok(record)
    }

    /// Keep `record` for `id` in memory and on disk.
    pub fn put(&self, id: &str, record: Record) -> std::io::Result<()> {
        self.remember(id, record);
        self.flush()
    }

    /// The end of a pass: mark the games in `present` as seen (at most daily), forget
    /// those gone for `GONE_DAYS`, and write once if anything changed.
    pub fn save(&self, present: &BTreeSet<String>, now: u64) -> std::io::Result<()> {
        // The owner's choices stay while the game is away (an extension disabled, a store
        // signed out): they cannot be found again.
        let records = tend(
            &mut self.records(),
            present,
            now,
            Record::owner_choice,
            |record| (&mut record.seen_at, record.checked_at),
        );
        let art = tend(
            &mut self.art.write().unwrap_or_else(|e| e.into_inner()),
            present,
            now,
            |_| false,
            |art| (&mut art.seen_at, art.checked_at),
        );
        let logos = tend(
            &mut self.logos.write().unwrap_or_else(|e| e.into_inner()),
            present,
            now,
            |_| false,
            |logo| (&mut logo.seen_at, logo.checked_at),
        );
        if records || art || logos {
            self.dirty.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        self.flush()
    }

    /// Write the records when they changed since the last write.
    fn flush(&self) -> std::io::Result<()> {
        if !self.dirty.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(());
        }
        let _lock = self.lock()?;
        self.dirty.store(false, std::sync::atomic::Ordering::SeqCst);
        self.pending.store(0, std::sync::atomic::Ordering::SeqCst);
        let file = File {
            version: VERSION,
            games: self
                .records
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            steamgriddb: self.art.read().unwrap_or_else(|e| e.into_inner()).clone(),
            logos: self.logos.read().unwrap_or_else(|e| e.into_inner()).clone(),
        };
        self.write(&file).inspect_err(|_| {
            self.dirty.store(true, std::sync::atomic::Ordering::SeqCst);
        })
    }

    fn lock(&self) -> std::io::Result<mygs_library::exclusive_lock::ExclusiveLock> {
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(dir)?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(self.path.with_extension("lock"))?;
        mygs_library::exclusive_lock::ExclusiveLock::new(file)
    }

    fn write(&self, file: &File) -> std::io::Result<()> {
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        let bytes = serde_json::to_vec_pretty(file).map_err(std::io::Error::other)?;
        let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
        temporary
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        if self.unread.load(std::sync::atomic::Ordering::SeqCst) {
            let aside = (1..)
                .map(|n| self.aside(n))
                .find(|aside| !aside.exists())
                .ok_or_else(|| std::io::Error::other("no free name for the old file"))?;
            match std::fs::rename(&self.path, aside) {
                // Gone meanwhile: nothing is left to keep.
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            self.unread
                .store(false, std::sync::atomic::Ordering::SeqCst);
        }
        temporary.persist(&self.path).map_err(|e| e.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> Info {
        Info {
            name: "Astro Bot".into(),
            summary: Some("A platformer.".into()),
            year: Some(2024),
            genres: vec!["Platform".into()],
            platforms: vec!["PlayStation 5".into()],
            slug: None,
        }
    }

    #[test]
    fn store_is_atomic_private_and_respects_due_dates() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(dir.path());
        let store = IdentityStore::load(file.clone());
        let now = 1_800_000_000;
        assert!(store.due("ps5:astro", now));
        let found = Record::found("igdb", 250_634, 250_634, info(), ArtIds::default(), now);
        store.put("ps5:astro", found.clone()).unwrap();
        store.put("local:x", Record::missed("igdb", now)).unwrap();
        // Private, and nothing but the store and its lock beside it (no leftover temp file).
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let mut names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["game-identity.json", "game-identity.lock"]);
        // The plan's shape on disk.
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(value["version"], 1);
        let astro = &value["games"]["ps5:astro"];
        assert_eq!(astro["matched"], "auto");
        assert_eq!(astro["source"], "igdb");
        assert_eq!(astro["game"], 250_634);
        assert_eq!(astro["root"], 250_634);
        assert_eq!(astro["info"]["year"], 2024);
        assert_eq!(astro["miss"], false);
        assert_eq!(value["games"]["local:x"]["miss"], true);
        // Loaded again, the same records.
        let again = IdentityStore::load(file.clone());
        assert_eq!(again.get("ps5:astro"), Some(found));
        assert_eq!(
            again.get("ps5:astro").unwrap().identity_key().as_deref(),
            Some("igdb:250634")
        );
        assert_eq!(again.get("local:x").unwrap().identity_key(), None);
        // Due dates: a match after 30 days, a miss after 7.
        let day = 24 * 60 * 60;
        assert!(!again.due("ps5:astro", now + 29 * day));
        assert!(again.due("ps5:astro", now + 30 * day));
        assert!(!again.due("local:x", now + 6 * day));
        assert!(again.due("local:x", now + 7 * day));
        // A background result never replaces the owner's record, and keeps the owner's
        // title and images on an automatic one.
        let mut owned = Record::owner(now);
        owned.title = Some("Mine".into());
        again.put("owned", owned.clone()).unwrap();
        assert!(!again.remember_auto("owned", Record::missed("igdb", now)));
        assert_eq!(again.get("owned"), Some(owned));
        let mut titled = Record::missed("igdb", now);
        titled.title = Some("Kept".into());
        titled.chosen.cover = Some("c".repeat(64));
        again.put("titled", titled.clone()).unwrap();
        let fresh = Record::found("igdb", 3, 3, info(), ArtIds::default(), now);
        assert!(again.remember_auto("titled", fresh));
        let kept = again.get("titled").unwrap();
        assert_eq!(
            (kept.game, kept.title, kept.chosen),
            (Some(3), titled.title, titled.chosen)
        );
        again.refuse_image("owned", "ar1");
        again.refuse_image("owned", "ar1");
        assert_eq!(again.get("owned").unwrap().refused, ["ar1"]);
        let changed = again
            .change("owned", |current| {
                let mut record = current.unwrap();
                record.title = None;
                record
            })
            .unwrap();
        assert_eq!(
            IdentityStore::load(file.clone()).get("owned"),
            Some(changed)
        );
        // A manual match is never looked up again.
        let mut manual = Record::missed("igdb", now);
        manual.matched = "manual".into();
        again.put("manual", manual).unwrap();
        assert!(!again.due("manual", now + 365 * day));
        // An unreadable or other-version file is an empty store.
        std::fs::write(&file, "{\"version\": 2, \"games\": {}}").unwrap();
        assert_eq!(IdentityStore::load(file.clone()).get("ps5:astro"), None);
        std::fs::write(&file, "not json").unwrap();
        assert_eq!(IdentityStore::load(file).get("ps5:astro"), None);
    }

    #[test]
    fn a_file_that_cannot_be_loaded_is_kept_aside_before_the_first_write() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(dir.path());
        let other_version = b"{\"version\": 2, \"games\": {\"mine\": {}}}";
        std::fs::write(&file, other_version).unwrap();
        let store = IdentityStore::load(file.clone());
        assert!(store.has_unread());
        assert_eq!(std::fs::read(&file).unwrap(), other_version);
        store.put("a", Record::missed("igdb", 1)).unwrap();
        store.put("b", Record::missed("igdb", 1)).unwrap();
        let aside = |n| dir.path().join(format!("game-identity.json.unread-{n}"));
        assert_eq!(std::fs::read(aside(1)).unwrap(), other_version);
        assert!(!aside(2).exists());
        // A later one takes its own name.
        std::fs::File::create(&file)
            .unwrap()
            .set_len(LIMIT + 1)
            .unwrap();
        IdentityStore::load(file.clone())
            .put("c", Record::missed("igdb", 1))
            .unwrap();
        assert_eq!(std::fs::read(aside(1)).unwrap(), other_version);
        assert_eq!(std::fs::metadata(aside(2)).unwrap().len(), LIMIT + 1);
        let again = IdentityStore::load(file);
        assert!(again.get("c").is_some() && again.has_unread());
        // One that is gone by the first write stops no write.
        let gone = path(&dir.path().join("gone"));
        std::fs::create_dir(gone.parent().unwrap()).unwrap();
        std::fs::write(&gone, other_version).unwrap();
        let store = IdentityStore::load(gone.clone());
        std::fs::remove_file(&gone).unwrap();
        store.put("d", Record::missed("igdb", 1)).unwrap();
        assert!(!store.has_unread());
        assert!(IdentityStore::load(gone).get("d").is_some());
    }

    #[test]
    fn a_very_large_library_loads_again() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(dir.path());
        let long = Info {
            summary: Some("x".repeat(9 * 1024 * 1024)),
            ..info()
        };
        let store = IdentityStore::load(file.clone());
        store
            .put("a", Record::found("igdb", 1, 1, long, ArtIds::default(), 1))
            .unwrap();
        assert!(!store.has_unread());
        assert!(IdentityStore::load(file).get("a").is_some());
    }

    /// A file written before records kept their inputs: it loads, its automatic records
    /// are checked once at once, and a record with inputs is due when they differ (a
    /// manual one never is).
    #[test]
    fn records_without_inputs_load_and_are_checked_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(dir.path());
        std::fs::write(
            &file,
            r#"{"version": 1, "games": {
                "steam:620": {"matched": "auto", "source": "igdb", "game": 72, "root": 72,
                  "info": {"name": "Portal 2", "genres": [], "platforms": []},
                  "art": {}, "checked_at": 1000, "miss": false, "seen_at": 1000},
                "local:x": {"matched": "auto", "source": "igdb", "art": {},
                  "checked_at": 1000, "miss": true, "seen_at": 1000}
            }}"#,
        )
        .unwrap();
        let store = IdentityStore::load(file.clone());
        let old = store.get("steam:620").unwrap();
        assert_eq!((old.game, old.inputs.as_deref()), (Some(72), None));
        assert!(store.due_with("steam:620", 1001, "anything"));
        assert!(store.due_with("local:x", 1001, "anything"));
        assert!(!store.due("steam:620", 1001));
        // Once checked again it keeps its inputs: other inputs are due at once.
        let mut found = Record::found("igdb", 72, 72, info(), ArtIds::default(), 2000);
        found.inputs = Some("a".into());
        assert!(store.remember_auto("steam:620", found));
        assert!(!store.due_with("steam:620", 2001, "a"));
        assert!(store.due_with("steam:620", 2001, "b"));
        // The field is written and read back.
        store
            .save(&BTreeSet::from(["steam:620".to_owned()]), 2001)
            .unwrap();
        let again = IdentityStore::load(file);
        assert_eq!(again.get("steam:620").unwrap().inputs.as_deref(), Some("a"));
        // A manual record never matches again, whatever changed.
        let mut manual = Record::owner(2000);
        manual.inputs = Some("a".into());
        again.remember("manual", manual);
        assert!(!again.due_with("manual", 2001, "b"));
        // SteamGridDB's look goes the same way: none kept or other inputs are due at once.
        let mut art = SourceArt {
            game: Some(5),
            checked_at: 2000,
            ..Default::default()
        };
        again.remember_art("steam:620", art.clone());
        assert!(again.art_due_with("steam:620", 2001, "a"));
        art.inputs = Some("a".into());
        again.remember_art("steam:620", art);
        assert!(!again.art_due_with("steam:620", 2001, "a"));
        assert!(again.art_due_with("steam:620", 2001, "b"));
    }

    #[test]
    fn a_logo_is_taken_once_kept_and_never_replaces_a_choice() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(dir.path());
        let store = IdentityStore::load(file.clone());
        let id = "a".repeat(64);
        // No record, or a miss: nothing is taken.
        assert!(!store.take_logo("none", id.clone()));
        store.remember("miss", Record::missed("igdb", 1));
        assert!(!store.take_logo("miss", id.clone()));
        // A match takes the first; a second does not replace it.
        store.remember(
            "x",
            Record::found("igdb", 1, 1, info(), ArtIds::default(), 1),
        );
        assert!(store.take_logo("x", id.clone()));
        assert!(!store.take_logo("x", "b".repeat(64)));
        assert_eq!(store.get("x").unwrap().logo, Some(Logo::Art(id.clone())));
        assert!(store.chosen_ids().contains(&id));
        // The owner's No logo is kept, by a later match too.
        let mut no_logo = Record::found("igdb", 2, 2, info(), ArtIds::default(), 1);
        no_logo.logo = Some(Logo::NoLogo);
        store.remember("y", no_logo);
        assert!(!store.take_logo("y", id.clone()));
        assert!(store.remember_auto(
            "y",
            Record::found("igdb", 3, 3, info(), ArtIds::default(), 2)
        ));
        assert_eq!(store.get("y").unwrap().logo, Some(Logo::NoLogo));
        // On disk: absent, an id, or No logo.
        store.save(&["x".into(), "y".into()].into(), 2).unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(value["games"]["x"]["logo"], serde_json::json!({"art": id}));
        assert_eq!(value["games"]["y"]["logo"], "no-logo");
        assert!(value["games"]["miss"].get("logo").is_none());
        assert_eq!(
            IdentityStore::load(file).get("y").unwrap().logo,
            Some(Logo::NoLogo)
        );
    }

    /// An automatic logo of a game without one on its record: kept and written, a miss
    /// looked at again after a week, and the record's choice (No logo too) always first.
    #[test]
    fn an_automatic_logo_is_kept_and_a_miss_waits_a_week() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(dir.path());
        let store = IdentityStore::load(file.clone());
        let (now, day, id) = (1_800_000_000, 24 * 60 * 60, "a".repeat(64));
        assert!(store.needs_logo("unmatched", now));
        store.keep_logo("unmatched", Some(id.clone()), now, None);
        assert!(!store.needs_logo("unmatched", now + 365 * day));
        assert_eq!(store.logo("unmatched").as_deref(), Some(id.as_str()));
        assert!(store.chosen_ids().contains(&id));
        store.keep_logo("none", None, now, None);
        assert_eq!(store.logo("none"), None);
        assert!(!store.needs_logo("none", now + 6 * day));
        assert!(store.needs_logo("none", now + 7 * day));
        // The owner's No logo wins over an automatic one, and stops the search.
        let mut no_logo = Record::missed("igdb", now);
        no_logo.logo = Some(Logo::NoLogo);
        store.remember("unmatched", no_logo);
        assert_eq!(store.logo("unmatched"), None);
        assert!(!store.needs_logo("unmatched", now));
        store
            .save(&["unmatched".into(), "none".into()].into(), now)
            .unwrap();
        let again = IdentityStore::load(file);
        assert!(!again.needs_logo("none", now));
        assert!(again.chosen_ids().contains(&id));
    }

    #[test]
    fn a_pass_writes_once_and_forgets_games_gone_for_30_days() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(dir.path());
        let store = IdentityStore::load(file.clone());
        let now = 1_800_000_000;
        let day = 24 * 60 * 60;
        store.remember(
            "a",
            Record::found("igdb", 1, 1, info(), ArtIds::default(), now),
        );
        store.remember("b", Record::missed("igdb", now));
        // In memory at once (the route sees it), on disk only when the pass ends.
        assert!(store.get("a").is_some());
        assert!(!file.exists());
        let both: BTreeSet<String> = ["a".into(), "b".into()].into();
        store.save(&both, now).unwrap();
        assert!(IdentityStore::load(file.clone()).get("b").is_some());
        // Nothing changed: nothing is written.
        std::fs::remove_file(&file).unwrap();
        store.save(&both, now).unwrap();
        assert!(!file.exists());
        // "b" left the library: kept for 30 days, then dropped.
        let only_a: BTreeSet<String> = ["a".into()].into();
        store.save(&only_a, now + 29 * day).unwrap();
        assert!(IdentityStore::load(file.clone()).get("b").is_some());
        store.save(&only_a, now + 30 * day).unwrap();
        assert!(store.get("b").is_none());
        let again = IdentityStore::load(file);
        assert!(again.get("b").is_none() && again.get("a").is_some());
    }

    #[test]
    fn the_owners_choices_are_kept_while_the_game_is_away() {
        let dir = tempfile::tempdir().unwrap();
        let store = IdentityStore::load(path(dir.path()));
        let now = 1_800_000_000;
        let mut titled = Record::found("igdb", 1, 1, info(), ArtIds::default(), now);
        titled.title = Some("Mine".into());
        store.remember("titled", titled);
        store.remember("auto", Record::missed("igdb", now));
        store.remember(
            "logo",
            Record::found("igdb", 2, 2, info(), ArtIds::default(), now),
        );
        assert!(store.take_logo("logo", "found-logo".into()));
        // Their extension is disabled: none is in the library for a year.
        store
            .save(&BTreeSet::new(), now + 365 * 24 * 60 * 60)
            .unwrap();
        assert!(store.get("titled").is_some());
        assert!(store.get("auto").is_none());
        // An automatic logo is not the owner's choice: the record and its image expire.
        assert!(store.get("logo").is_none());
        assert!(!store.chosen_ids().contains("found-logo"));
    }
}
