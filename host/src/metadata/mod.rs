//! Online game information: which sources are on, their keys (in the desktop keyring,
//! never in a file, a log or a reply) and a Test for each source.
pub(crate) mod fuzzy;
pub(crate) mod identify;
pub mod identity;
pub(crate) mod igdb;
pub(crate) mod pcgamingwiki;
pub mod settings;
pub(crate) mod steamgriddb;
pub(crate) mod story;
pub(crate) mod wikidata;

use crate::host_library::files::{Fetched, Request, fetch};
use serde::Serialize;
use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const STEAM_STORE: &str = "steam-store";
pub const IGDB: &str = "igdb";
pub const STEAMGRIDDB: &str = "steamgriddb";
pub const WIKIDATA: &str = "wikidata";

/// One key field of a source.
#[derive(Debug)]
pub struct Field {
    pub name: &'static str,
    pub label: &'static str,
}

/// A game information source, as the host describes it to the app.
#[derive(Debug)]
pub struct Source {
    pub id: &'static str,
    pub name: &'static str,
    /// Empty for a keyless source.
    pub fields: &'static [Field],
    pub help: &'static [&'static str],
    pub link: Option<&'static str>,
}

pub const SOURCES: &[Source] = &[
    Source {
        id: STEAM_STORE,
        name: "Steam store",
        fields: &[],
        help: &[],
        link: None,
    },
    Source {
        id: IGDB,
        name: "IGDB",
        fields: &[
            Field {
                name: "client_id",
                label: "Client ID",
            },
            Field {
                name: "client_secret",
                label: "Client secret",
            },
        ],
        help: &[
            "Sign in at dev.twitch.tv/console/apps. The Twitch account needs two-factor authentication.",
            "Register an application: any name, OAuth Redirect URL http://localhost, Client Type Confidential.",
            "Open Manage on the new application and press New Secret.",
            "Enter the Client ID and the Client secret here.",
            "Free for non-commercial use.",
        ],
        link: Some("https://dev.twitch.tv/console/apps"),
    },
    Source {
        id: STEAMGRIDDB,
        name: "SteamGridDB",
        fields: &[Field {
            name: "api_key",
            label: "API key",
        }],
        help: &[
            "Sign in to SteamGridDB with a Steam account.",
            "Open Preferences, then API, and generate an API key.",
            "Enter the key here.",
        ],
        link: Some("https://www.steamgriddb.com/profile/preferences/api"),
    },
    // Logos only.
    Source {
        id: WIKIDATA,
        name: "Wikidata",
        fields: &[],
        help: &[],
        link: None,
    },
];

pub fn source(id: &str) -> Option<&'static Source> {
    SOURCES.iter().find(|source| source.id == id)
}

/// The keyring could not be reached, is locked, or answered something unusable. Never
/// read as "no key".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyringUnavailable;

pub type KeyFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, KeyringUnavailable>> + Send + 'a>>;

/// Where the keys live; tests inject a fake.
pub trait Keyring: Send + Sync {
    /// `None` only when the keyring answered and holds no such key.
    fn get<'a>(&'a self, source: &'a str, field: &'a str) -> KeyFuture<'a, Option<String>>;
    fn set<'a>(&'a self, source: &'a str, field: &'a str, value: &'a str) -> KeyFuture<'a, ()>;
    fn clear<'a>(&'a self, source: &'a str, field: &'a str) -> KeyFuture<'a, ()>;
}

/// The desktop Secret Service through `secret-tool`.
pub struct SecretService;

const LABEL: &str = "MyGS game information";

fn attributes(source: &str, field: &str) -> Vec<String> {
    ["app", "mygs", "metadata", source, "field", field]
        .into_iter()
        .map(str::to_owned)
        .collect()
}

impl Keyring for SecretService {
    fn get<'a>(&'a self, source: &'a str, field: &'a str) -> KeyFuture<'a, Option<String>> {
        Box::pin(async move {
            mygs_library::secret_tool::find(attributes(source, field))
                .await
                .map_err(|_| KeyringUnavailable)
        })
    }
    fn set<'a>(&'a self, source: &'a str, field: &'a str, value: &'a str) -> KeyFuture<'a, ()> {
        Box::pin(async move {
            mygs_library::secret_tool::store(LABEL, attributes(source, field), value)
                .await
                .map_err(|_| KeyringUnavailable)?;
            // A locked keyring can take the write and still not hold it.
            match self.get(source, field).await? {
                Some(stored) if stored == value => Ok(()),
                _ => Err(KeyringUnavailable),
            }
        })
    }
    fn clear<'a>(&'a self, source: &'a str, field: &'a str) -> KeyFuture<'a, ()> {
        Box::pin(async move {
            mygs_library::secret_tool::clear(attributes(source, field))
                .await
                .map_err(|_| KeyringUnavailable)
        })
    }
}

/// A fetch the Test uses; the host passes `files::fetch`, tests a fake.
pub(crate) type Fetch = Arc<dyn Fn(&Request) -> Fetched + Send + Sync>;

pub(crate) fn live_fetch() -> Fetch {
    Arc::new(fetch)
}

/// A refused RPC, as the error code the app receives.
pub type Refusal = &'static str;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LastTest {
    pub ok: bool,
    pub message: &'static str,
    /// Unix seconds.
    pub at: u64,
}

#[derive(Debug, Serialize)]
pub struct KeyStatus {
    pub field: &'static str,
    pub label: &'static str,
    pub set: bool,
}

#[derive(Debug, Serialize)]
pub struct SourceStatus {
    pub id: &'static str,
    pub name: &'static str,
    /// On for use: the owner's switch, and every key present.
    pub enabled: bool,
    pub needs_key: bool,
    pub keys: Vec<KeyStatus>,
    pub help: &'static [&'static str],
    pub link: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_test: Option<LastTest>,
}

#[derive(Debug, Serialize)]
pub struct Status {
    /// "ok" or "unavailable".
    pub keyring: &'static str,
    pub sources: Vec<SourceStatus>,
    /// The background pass of the online sources: how far it got, how it ended.
    pub pass: PassReport,
}

/// The last pass of the online sources, as the worker updates it (memory only).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PassReport {
    pub running: bool,
    /// Games gone through, of `total`.
    pub done: u64,
    pub total: u64,
    /// Games IGDB matched in this pass.
    pub matched: u64,
    /// Games that took a source image in this pass.
    pub art: u64,
    /// "complete", "stopped", "rate-limited", "source-error" or "keyring"; absent while
    /// running or before any pass.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<&'static str>,
    /// Unix seconds of the start, or of the end once ended.
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TestReply {
    pub ok: bool,
    pub message: &'static str,
}

pub const CONNECTED: &str = "Connected";
pub const REFUSED: &str = "The key was refused";
pub const NO_ANSWER: &str = "The source did not answer";
pub const KEYRING_UNAVAILABLE: &str = "Keyring unavailable";
pub const NO_KEY: &str = "No key is set";

/// How long a presence check or a key read may take before the keyring counts as
/// unavailable (a hung Secret Service must not hold a reply).
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// After the keyring was unavailable, status answers from memory this long before asking
/// it again (so an unlock is noticed).
const UNAVAILABLE_RETRY: Duration = Duration::from_secs(30);

/// Which keys exist, as last seen. Never a key value.
#[derive(Debug, Clone)]
enum Presence {
    Unknown,
    Known(BTreeMap<(&'static str, &'static str), bool>),
    Unavailable(Instant),
}

/// Whether a change needs a new background pass: a source turned on or off, or a key
/// changed while its source is on.
pub type Changed = bool;

/// The host's game information settings: the switches file and the last Test per source.
pub struct Metadata {
    settings: PathBuf,
    /// Serializes the switches file's read-modify-write.
    write: tokio::sync::Mutex<()>,
    /// One change at a time per source (key writes, switch, Test's key read).
    ops: BTreeMap<&'static str, tokio::sync::Mutex<()>>,
    /// The last Test per source; matching adds a refused key here too.
    tests: Arc<Mutex<BTreeMap<&'static str, LastTest>>>,
    /// Bumped on every key change; a Test whose key changed meanwhile is not kept.
    revisions: Arc<Mutex<BTreeMap<&'static str, u64>>>,
    presence: Mutex<Presence>,
    /// The latest requested pass; an older request waiting out the debounce is dropped.
    pass: std::sync::atomic::AtomicU64,
    /// The IGDB token, shared by the Test and matching.
    tokens: Arc<igdb::Tokens>,
    /// The online sources' pass, shared with the worker.
    progress: Arc<Mutex<PassReport>>,
}

pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A key as stored: printable ASCII without spaces, quotes or backslashes (it travels in
/// an HTTP header or a form body), at most 512 characters.
pub(crate) fn valid_key(value: &str) -> bool {
    (1..=512).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\'))
}

fn keyed_field(source: &str, field: &str) -> Result<(&'static Source, &'static Field), Refusal> {
    let source = self::source(source).ok_or("unknown-source")?;
    let field = source
        .fields
        .iter()
        .find(|f| f.name == field)
        .ok_or("unknown-field")?;
    Ok((source, field))
}

/// One keyring read with `PROBE_TIMEOUT`.
async fn probe(
    keyring: &dyn Keyring,
    source: &str,
    field: &str,
) -> Result<Option<String>, KeyringUnavailable> {
    tokio::time::timeout(PROBE_TIMEOUT, keyring.get(source, field))
        .await
        .unwrap_or(Err(KeyringUnavailable))
}

impl Metadata {
    /// The settings of the host whose configuration lives in `config` (`<config>/mygs`).
    pub fn new(config: &Path) -> Self {
        Self {
            settings: settings::path(config),
            write: tokio::sync::Mutex::new(()),
            ops: SOURCES
                .iter()
                .map(|source| (source.id, tokio::sync::Mutex::new(())))
                .collect(),
            tests: Arc::default(),
            revisions: Arc::default(),
            presence: Mutex::new(Presence::Unknown),
            pass: std::sync::atomic::AtomicU64::new(0),
            tokens: Arc::default(),
            progress: Arc::default(),
        }
    }

    /// The switches file, for Identify.
    pub(crate) fn settings_path(&self) -> &Path {
        &self.settings
    }

    /// The IGDB token shared with the Test and matching, for Identify.
    pub(crate) fn tokens(&self) -> Arc<igdb::Tokens> {
        self.tokens.clone()
    }

    fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn op(&self, id: &'static str) -> tokio::sync::MutexGuard<'_, ()> {
        self.ops[id].lock().await
    }

    fn revision(&self, id: &'static str) -> u64 {
        Self::lock(&self.revisions).get(id).copied().unwrap_or(0)
    }

    /// A key of `id` changed: its Test result and any Test in flight are stale.
    fn key_changed(&self, id: &'static str) {
        *Self::lock(&self.revisions).entry(id).or_default() += 1;
        Self::lock(&self.tests).remove(id);
    }

    /// A key write worked: the keyring answers again.
    fn remember(&self, source: &'static str, field: &'static str, set: bool) {
        let mut presence = Self::lock(&self.presence);
        match &mut *presence {
            Presence::Known(map) => {
                map.insert((source, field), set);
            }
            Presence::Unavailable(_) => *presence = Presence::Unknown,
            Presence::Unknown => {}
        }
    }

    fn unavailable(&self) {
        *Self::lock(&self.presence) = Presence::Unavailable(Instant::now());
    }

    /// Every key of `source`, each read once with `PROBE_TIMEOUT`: `Some` when all are
    /// present, `None` when one is missing.
    pub(crate) async fn keys(
        source: &Source,
        keyring: &dyn Keyring,
    ) -> Result<Option<BTreeMap<&'static str, String>>, KeyringUnavailable> {
        let mut keys = BTreeMap::new();
        for field in source.fields {
            match probe(keyring, source.id, field.name).await? {
                Some(value) => keys.insert(field.name, value),
                None => return Ok(None),
            };
        }
        Ok(Some(keys))
    }

    /// Which keys exist: from memory, else asked once (stopping at the first failure).
    async fn presence(
        &self,
        keyring: &dyn Keyring,
    ) -> Option<BTreeMap<(&'static str, &'static str), bool>> {
        match &*Self::lock(&self.presence) {
            Presence::Known(map) => return Some(map.clone()),
            Presence::Unavailable(at) if at.elapsed() < UNAVAILABLE_RETRY => return None,
            _ => {}
        }
        let mut map = BTreeMap::new();
        for source in SOURCES {
            for field in source.fields {
                // The value is dropped here; only whether it exists is kept.
                match probe(keyring, source.id, field.name).await {
                    Ok(value) => map.insert((source.id, field.name), value.is_some()),
                    Err(KeyringUnavailable) => {
                        self.unavailable();
                        return None;
                    }
                };
            }
        }
        *Self::lock(&self.presence) = Presence::Known(map.clone());
        Some(map)
    }

    pub async fn status(&self, keyring: &dyn Keyring) -> Status {
        let switches = settings::Settings::load(&self.settings);
        let tests = Self::lock(&self.tests).clone();
        let presence = self.presence(keyring).await;
        let mut sources = Vec::new();
        for source in switches.order().into_iter().filter_map(self::source) {
            let keys: Vec<KeyStatus> = source
                .fields
                .iter()
                .map(|field| KeyStatus {
                    field: field.name,
                    label: field.label,
                    set: presence
                        .as_ref()
                        .and_then(|map| map.get(&(source.id, field.name)).copied())
                        .unwrap_or(false),
                })
                .collect();
            let all_set = keys.iter().all(|key| key.set);
            sources.push(SourceStatus {
                id: source.id,
                name: source.name,
                enabled: switches.enabled(source.id) && all_set,
                needs_key: !source.fields.is_empty(),
                keys,
                help: source.help,
                link: source.link,
                last_test: tests.get(source.id).cloned(),
            });
        }
        Status {
            keyring: if presence.is_some() {
                "ok"
            } else {
                "unavailable"
            },
            sources,
            pass: Self::lock(&self.progress).clone(),
        }
    }

    /// Store a key (surrounding white space, as pasted, is dropped).
    pub async fn set_key(
        &self,
        keyring: &dyn Keyring,
        source: &str,
        field: &str,
        value: &str,
    ) -> Result<Changed, Refusal> {
        let (source, field) = keyed_field(source, field)?;
        let value = value.trim();
        if value.is_empty() {
            return Err("key-required");
        }
        if !valid_key(value) {
            return Err("invalid-key");
        }
        let _op = self.op(source.id).await;
        if keyring.set(source.id, field.name, value).await.is_err() {
            self.unavailable();
            return Err("keyring-unavailable");
        }
        self.remember(source.id, field.name, true);
        self.key_changed(source.id);
        Ok(settings::Settings::load(&self.settings).enabled(source.id))
    }

    /// Remove a key; the source is switched off with it.
    pub async fn clear_key(
        &self,
        keyring: &dyn Keyring,
        source: &str,
        field: &str,
    ) -> Result<Changed, Refusal> {
        let (source, field) = keyed_field(source, field)?;
        let _op = self.op(source.id).await;
        if keyring.clear(source.id, field.name).await.is_err() {
            self.unavailable();
            return Err("keyring-unavailable");
        }
        self.remember(source.id, field.name, false);
        self.key_changed(source.id);
        self.switch(source.id, false).await
    }

    /// Turn a source on or off. A keyed source turns on only with every key present.
    pub async fn set_enabled(
        &self,
        keyring: &dyn Keyring,
        source: &str,
        enabled: bool,
    ) -> Result<Changed, Refusal> {
        let source = self::source(source).ok_or("unknown-source")?;
        let _op = self.op(source.id).await;
        if enabled {
            match Self::keys(source, keyring).await {
                Ok(Some(_)) => {}
                Ok(None) => return Err("needs-key"),
                Err(KeyringUnavailable) => {
                    self.unavailable();
                    return Err("keyring-unavailable");
                }
            }
        }
        self.switch(source.id, enabled).await
    }

    /// Set the order of the sources: every known id exactly once. Whether it changed.
    pub async fn set_order(&self, ids: &[&str]) -> Result<Changed, Refusal> {
        settings::Settings::default().set_order(ids)?;
        let _write = self.write.lock().await;
        let path = self.settings.clone();
        let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
        tokio::task::spawn_blocking(move || {
            let mut switches = settings::Settings::load(&path);
            let before = switches.order();
            let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
            switches
                .set_order(&ids)
                .map_err(|_| std::io::Error::other("order"))?;
            let changed = before != switches.order();
            switches.save(&path).map(|()| changed)
        })
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or("settings-not-saved")
    }

    /// Write the owner's switch for `id` (on a blocking task); whether it changed.
    async fn switch(&self, id: &str, enabled: bool) -> Result<Changed, Refusal> {
        let _write = self.write.lock().await;
        let path = self.settings.clone();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let mut switches = settings::Settings::load(&path);
            let before = switches.enabled(&id);
            switches.set(&id, enabled);
            switches.save(&path).map(|()| before != enabled)
        })
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or("settings-not-saved")
    }

    /// A ticket for a background pass after a change; `pass_due` says whether it is still
    /// the latest after the debounce.
    pub fn pass_ticket(&self) -> u64 {
        self.pass.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
    }

    pub fn pass_due(&self, ticket: u64) -> bool {
        self.pass.load(std::sync::atomic::Ordering::SeqCst) == ticket
    }

    /// One real request to `source` with its keys; the outcome is kept as its last Test,
    /// unless a key changed while it ran.
    #[cfg(test)]
    fn forget_presence(&self) {
        *Self::lock(&self.presence) = Presence::Unknown;
    }

    pub(crate) async fn test(
        &self,
        keyring: &dyn Keyring,
        fetch: Fetch,
        source: &str,
    ) -> Result<TestReply, Refusal> {
        let source = self::source(source).ok_or("unknown-source")?;
        let (keys, revision) = {
            let _op = self.op(source.id).await;
            (Self::keys(source, keyring).await, self.revision(source.id))
        };
        let reply = match keys {
            Err(KeyringUnavailable) => {
                self.unavailable();
                fail(KEYRING_UNAVAILABLE)
            }
            Ok(None) => fail(NO_KEY),
            Ok(Some(keys)) => {
                let (id, tokens) = (source.id, self.tokens.clone());
                tokio::task::spawn_blocking(move || try_source(id, &keys, &tokens, &*fetch))
                    .await
                    .unwrap_or_else(|_| fail(NO_ANSWER))
            }
        };
        if self.revision(source.id) == revision {
            Self::lock(&self.tests).insert(
                source.id,
                LastTest {
                    ok: reply.ok,
                    message: reply.message,
                    at: now(),
                },
            );
        }
        Ok(reply)
    }
}

/// What the background pass needs for online sources: the keyring, the fetch, the IGDB
/// token shared with the Test, and where a refused key is reported (the source's last
/// Test).
#[derive(Clone)]
pub struct Matching {
    keyring: Arc<dyn Keyring>,
    fetch: Fetch,
    settings: PathBuf,
    tokens: Arc<igdb::Tokens>,
    tests: Arc<Mutex<BTreeMap<&'static str, LastTest>>>,
    revisions: Arc<Mutex<BTreeMap<&'static str, u64>>>,
    /// The clients, kept across passes (IGDB's external source ids are read once).
    igdb: Arc<Mutex<Option<igdb::Igdb>>>,
    sgdb: Arc<Mutex<Option<steamgriddb::Sgdb>>>,
    progress: Arc<Mutex<PassReport>>,
}

impl Metadata {
    /// Matching with the real fetch.
    pub fn matching(&self, keyring: Arc<dyn Keyring>) -> Matching {
        self.matching_with(keyring, live_fetch())
    }

    pub(crate) fn matching_with(&self, keyring: Arc<dyn Keyring>, fetch: Fetch) -> Matching {
        Matching {
            keyring,
            fetch,
            settings: self.settings.clone(),
            tokens: self.tokens.clone(),
            tests: self.tests.clone(),
            revisions: self.revisions.clone(),
            igdb: Arc::default(),
            sgdb: Arc::default(),
            progress: self.progress.clone(),
        }
    }
}

/// Where a game's automatic logo may come from, one source of the owner's order each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LogoFrom {
    /// A source's image (SteamGridDB).
    Url(String),
    /// Steam: this app's logo (a Steam game's own, or its Steam store match's), else the
    /// logo of the app the store search finds by the game's name.
    Steam(Option<u32>),
    /// Wikidata's, by the game's IGDB slug, else its Steam app.
    Wikidata,
}

/// The ids Wikidata may know `variant` by, best first: its IGDB match's slug, its Steam
/// app, its GOG product. (Wikidata's Epic Games Store id, P6278, is the store page slug,
/// not the catalog id: not used.)
pub(crate) fn wikidata_ids(
    variant: &igdb::Variant,
    record: Option<&identity::Record>,
) -> Vec<(wikidata::Kind, String)> {
    let slug = record
        .filter(|record| !record.miss && record.source == IGDB)
        .and_then(|record| record.info.as_ref()?.slug.clone());
    // IGDB marks a later entry of the same name with a `--N` tail ("...-of-time--1"); Wikidata
    // usually knows the original.
    let original = slug
        .as_deref()
        .and_then(|slug| slug.rsplit_once("--"))
        .filter(|(base, n)| {
            !base.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
        })
        .map(|(base, _)| base.to_owned());
    slug.into_iter()
        .chain(original)
        .map(|slug| (wikidata::Kind::Igdb, slug))
        .chain(steam_app(variant, record).map(|app| (wikidata::Kind::Steam, app.to_string())))
        .chain(
            variant
                .store_ids
                .iter()
                .filter(|id| id.scheme == "gog-product")
                .map(|id| (wikidata::Kind::Gog, id.value.clone())),
        )
        .collect()
}

/// The Steam app of `variant`: a Steam game's own, else its Steam store match's.
pub(crate) fn steam_app(variant: &igdb::Variant, record: Option<&identity::Record>) -> Option<u32> {
    variant
        .store_ids
        .iter()
        .find(|id| id.scheme == "steam-app")
        .and_then(|id| id.value.parse::<u64>().ok())
        .or(record
            .filter(|record| !record.miss && record.source == STEAM_STORE)
            .and_then(|record| record.game))
        .and_then(|app| u32::try_from(app).ok())
        .filter(|app| *app != 0)
}

/// One source's part of a pass.
struct Part<'a, C> {
    client: std::sync::MutexGuard<'a, Option<C>>,
    state: igdb::PassState,
    /// The keys' revision when they were read: a refusal of older keys is not shown.
    revision: u64,
}

/// One pass of the online sources, started by `Matching::start`: per game `step` (IGDB
/// matching), `art_step` (SteamGridDB), `wanted` and `gone` (the images to download), then
/// `finish`.
pub(crate) struct MatchRun<'a> {
    igdb: Option<Part<'a, igdb::Igdb>>,
    sgdb: Option<Part<'a, steamgriddb::Sgdb>>,
    store: &'a identity::IdentityStore,
    matching: &'a Matching,
    stop: Arc<std::sync::atomic::AtomicBool>,
    /// What the current game came to, for the pass report.
    matched: bool,
    art: bool,
    /// The owner's order of the sources: source images are tried in it.
    order: Vec<&'static str>,
}

/// Records remembered before the store is written during a pass.
const SAVE_EVERY: usize = 10;

/// The shape an image must have to be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fit {
    /// A SteamGridDB grid: portrait (at least 1.2 x as tall as wide).
    Portrait,
    /// An IGDB cover: at least 1.05 x as tall as wide (3:4 boxes pass, the tile crops
    /// them; square and wide ones do not).
    Tall,
    /// A background: any image.
    Any,
}

/// The images a game could take from the sources that are on, best first.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub cover: Vec<(String, Fit)>,
    pub background: Vec<(String, Fit)>,
    /// Where the Steam store's cover found by name sits among `cover`:
    /// the covers before it are tried first.
    pub cover_name_at: usize,
}

const GRID: &str = "grid";
const HERO: &str = "hero";
const LOGO: &str = "logo";

impl Matching {
    fn revision(&self, source: &str) -> u64 {
        Metadata::lock(&self.revisions)
            .get(source)
            .copied()
            .unwrap_or(0)
    }

    fn refused(&self, source: &'static str, revision: u64) {
        self.report(source, revision, REFUSED);
    }

    /// Show `message` as the source's last Test, unless its keys changed meanwhile.
    fn report(&self, source: &'static str, revision: u64, message: &'static str) {
        if self.revision(source) == revision {
            Metadata::lock(&self.tests).insert(
                source,
                LastTest {
                    ok: false,
                    message,
                    at: now(),
                },
            );
        }
    }

    fn progress(&self) -> std::sync::MutexGuard<'_, PassReport> {
        Metadata::lock(&self.progress)
    }

    /// A pass of the online sources that are on and have their keys in the keyring;
    /// `None` when there is none. Blocking: the worker thread only, never the async
    /// runtime.
    pub(crate) fn start<'a>(
        &'a self,
        store: &'a identity::IdentityStore,
        stop: &Arc<std::sync::atomic::AtomicBool>,
        total: usize,
    ) -> Option<MatchRun<'a>> {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        let switches = settings::Settings::load(&self.settings);
        let wanted: Vec<&'static Source> = [IGDB, STEAMGRIDDB]
            .into_iter()
            .filter(|id| switches.enabled(id))
            .filter_map(source)
            .collect();
        if wanted.is_empty() {
            return None;
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        let mut keys = BTreeMap::new();
        let mut revisions = BTreeMap::new();
        let mut keyring = false;
        for source in wanted {
            let revision = self.revision(source.id);
            revisions.insert(source.id, revision);
            match runtime.block_on(Metadata::keys(source, &*self.keyring)) {
                Ok(Some(found)) => {
                    keys.insert(source.id, found);
                }
                Ok(None) => {}
                Err(KeyringUnavailable) => {
                    keyring = true;
                    self.report(source.id, revision, KEYRING_UNAVAILABLE);
                }
            }
        }
        let igdb = keys.get(IGDB).and_then(|keys| {
            let (id, secret) = (&keys["client_id"], &keys["client_secret"]);
            let mut client = Metadata::lock(&self.igdb);
            if !client.as_ref().is_some_and(|c| c.same_keys(id, secret)) {
                *client = Some(igdb::Igdb::new(
                    self.fetch.clone(),
                    self.tokens.clone(),
                    id,
                    secret,
                ));
            }
            client.as_mut()?.begin_pass(stop.clone());
            Some(Part {
                client,
                state: igdb::PassState::default(),
                revision: revisions[IGDB],
            })
        });
        let sgdb = keys.get(STEAMGRIDDB).and_then(|keys| {
            let key = &keys["api_key"];
            let mut client = Metadata::lock(&self.sgdb);
            if !client.as_ref().is_some_and(|c| c.same_key(key)) {
                *client = Some(steamgriddb::Sgdb::new(self.fetch.clone(), key));
            }
            client.as_mut()?.begin_pass(stop.clone());
            Some(Part {
                client,
                state: igdb::PassState::default(),
                revision: revisions[STEAMGRIDDB],
            })
        });
        if igdb.is_none() && sgdb.is_none() {
            if keyring {
                *self.progress() = PassReport {
                    ended: Some("keyring"),
                    at: now(),
                    ..PassReport::default()
                };
            }
            return None;
        }
        *self.progress() = PassReport {
            running: true,
            total: total as u64,
            at: now(),
            ..PassReport::default()
        };
        Some(MatchRun {
            igdb,
            sgdb,
            store,
            matching: self,
            stop: stop.clone(),
            matched: false,
            art: false,
            order: switches.order(),
        })
    }

    /// A whole matching pass over `variants`.
    #[cfg(test)]
    pub(crate) fn run(
        &self,
        store: &identity::IdentityStore,
        variants: &[igdb::Variant],
        stop: &Arc<std::sync::atomic::AtomicBool>,
    ) {
        if let Some(mut run) = self.start(store, stop, variants.len()) {
            for variant in variants {
                run.step(variant);
                run.game_done(variant);
            }
            run.finish(&variants.iter().map(|v| v.id.clone()).collect());
        }
    }
}

impl Matching {
    /// The fetch every source request of a pass goes through (downloads included).
    pub(crate) fn fetch(&self) -> Fetch {
        self.fetch.clone()
    }
}

impl<'a> MatchRun<'a> {
    /// The identity store this pass writes.
    #[cfg(test)]
    pub(crate) fn store(&self) -> &'a identity::IdentityStore {
        self.store
    }
}

impl MatchRun<'_> {
    /// Match `variant` to IGDB when it is due.
    pub(crate) fn step(&mut self, variant: &igdb::Variant) {
        let Some(part) = self.igdb.as_mut() else {
            return;
        };
        let Some(client) = part.client.as_mut() else {
            return;
        };
        let (refused, matched) = part.state.step(client, self.store, variant, now());
        self.matched |= matched;
        if refused {
            self.matching.refused(IGDB, part.revision);
        }
    }

    /// Give IGDB matches made before slugs were kept their slug, for the games of `ids`
    /// that need a logo: one IGDB query per `igdb::SLUG_BATCH` games.
    pub(crate) fn backfill_slugs(&mut self, ids: &[String]) {
        let Some(part) = self.igdb.as_mut().filter(|part| !part.state.ended()) else {
            return;
        };
        let Some(client) = part.client.as_mut() else {
            return;
        };
        let now = now();
        let wanted: Vec<(String, u64)> = ids
            .iter()
            .filter(|id| self.store.needs_logo(id, now))
            .filter_map(|id| {
                let record = self.store.get(id)?;
                let unslugged = !record.miss
                    && record.source == IGDB
                    && record.info.as_ref().is_some_and(|info| info.slug.is_none());
                Some((id.clone(), record.game.filter(|_| unslugged)?))
            })
            .collect();
        if wanted.is_empty() {
            return;
        }
        let mut games: Vec<u64> = wanted.iter().map(|(_, game)| *game).collect();
        games.sort_unstable();
        games.dedup();
        let (slugs, refused) = part.state.settle(client.slugs(&games));
        if refused {
            self.matching.refused(IGDB, part.revision);
        }
        for (id, game) in wanted {
            if let Some(slug) = slugs.as_ref().and_then(|slugs| slugs.get(&game)) {
                self.store.set_slug(&id, game, slug.clone());
            }
        }
    }

    /// A source's part of this pass ended early (a refused key, 429, 5xx, failures).
    pub(crate) fn ended(&self) -> bool {
        self.igdb.as_ref().is_some_and(|part| part.state.ended())
            || self.sgdb.as_ref().is_some_and(|part| part.state.ended())
    }

    /// The current game took a source image.
    pub(crate) fn note_art(&mut self) {
        self.art = true;
    }

    /// The current game is done: count it, and write the store every `SAVE_EVERY`
    /// records so a stop loses little.
    pub(crate) fn game_done(&mut self, _variant: &igdb::Variant) {
        {
            let mut progress = self.matching.progress();
            progress.done += 1;
            progress.matched += u64::from(self.matched);
            progress.art += u64::from(self.art);
        }
        self.matched = false;
        self.art = false;
        if let Err(e) = self.store.save_batch(SAVE_EVERY) {
            mygs_library::log::line("host", &format!("myhost: game identity: {e}"));
        }
    }

    /// Ask SteamGridDB for what the game lacks: a grid (`need_cover`) and a hero
    /// (`need_background`), when the look is due or that kind was not asked last time.
    /// An image chosen before is kept while still offered; a refused one never returns.
    pub(crate) fn art_step(
        &mut self,
        variant: &igdb::Variant,
        need_cover: bool,
        need_background: bool,
    ) {
        let Some(part) = self.sgdb.as_mut() else {
            return;
        };
        let now = now();
        if part.state.ended() || variant.name.trim().is_empty() {
            return;
        }
        let previous = self.store.art(&variant.id);
        let inputs = variant.inputs();
        let due = self.store.art_due_with(&variant.id, now, &inputs);
        let missing = |kind: &str| {
            previous
                .as_ref()
                .is_some_and(|art| art.game.is_some() && !art.asked.iter().any(|k| k == kind))
        };
        let grid = need_cover && (due || missing(GRID));
        let hero = need_background && (due || missing(HERO));
        // A game without a logo has SteamGridDB's game looked up for its logos.
        let logo = due && self.store.needs_logo(&variant.id, now);
        if !(grid || hero || logo) {
            return;
        }
        let Some(client) = part.client.as_mut() else {
            return;
        };
        let previous = previous.unwrap_or_default();
        let looked = (|| {
            let mut art = previous.clone();
            if due {
                art.game = client.game_for(&variant.store_ids, &variant.name)?;
                art.checked_at = now;
                art.seen_at = now;
                art.asked.clear();
                art.inputs = Some(inputs);
            }
            let Some(game) = art.game else {
                art.grid = None;
                art.hero = None;
                return Ok(art);
            };
            if grid {
                art.grid = steamgriddb::choose(
                    &client.grids(game)?,
                    previous.grid.as_ref(),
                    &previous.refused,
                );
                art.asked.push(GRID.into());
            }
            if hero {
                art.hero = steamgriddb::choose(
                    &client.heroes(game)?,
                    previous.hero.as_ref(),
                    &previous.refused,
                );
                art.asked.push(HERO.into());
            }
            art.asked.sort();
            art.asked.dedup();
            Ok(art)
        })();
        let (art, refused) = part.state.settle(looked);
        if let Some(art) = art {
            self.store.remember_art(&variant.id, art);
        }
        if refused {
            self.matching.refused(STEAMGRIDDB, part.revision);
        }
    }

    /// The images `variant` could take from the sources on in this pass, best first in the
    /// owner's order of the sources: SteamGridDB's grid and IGDB's cover; SteamGridDB's hero
    /// and IGDB's artwork. Images refused for the game are left out.
    pub(crate) fn wanted(
        &self,
        variant: &igdb::Variant,
        need_cover: bool,
        need_background: bool,
    ) -> Wanted {
        let art = self
            .sgdb
            .is_some()
            .then(|| self.store.art(&variant.id))
            .flatten();
        let record = self
            .igdb
            .is_some()
            .then(|| self.store.get(&variant.id))
            .flatten()
            .filter(|record| !record.miss);
        let igdb_image = |size: &str, id: &Option<String>| {
            let record = record.as_ref()?;
            id.as_deref()
                .filter(|id| !record.refused.iter().any(|r| r == id))
                .map(|id| igdb::image_url(size, id))
        };
        let mut wanted = Wanted::default();
        let mut name_at = None;
        for source in &self.order {
            match *source {
                STEAM_STORE => name_at = Some(wanted.cover.len()),
                STEAMGRIDDB => {
                    if need_cover {
                        let grid = art.as_ref().and_then(|a| a.grid.clone());
                        wanted.cover.extend(grid.map(|g| (g.url, Fit::Portrait)));
                    }
                    if need_background {
                        let hero = art.as_ref().and_then(|a| a.hero.clone());
                        wanted.background.extend(hero.map(|h| (h.url, Fit::Any)));
                    }
                }
                IGDB => {
                    if need_cover {
                        let cover = record
                            .as_ref()
                            .and_then(|r| igdb_image(igdb::COVER_SIZE, &r.art.cover));
                        wanted.cover.extend(cover.map(|url| (url, Fit::Tall)));
                    }
                    if need_background {
                        let artwork = record
                            .as_ref()
                            .and_then(|r| igdb_image(igdb::BACKGROUND_SIZE, &r.art.background));
                        wanted.background.extend(artwork.map(|url| (url, Fit::Any)));
                    }
                }
                _ => {}
            }
        }
        wanted.cover_name_at = name_at.unwrap_or(wanted.cover.len());
        wanted
    }

    /// Where `variant`'s logo may come from, best first in the owner's order of the
    /// sources: SteamGridDB's (asked once per look, the game found by `art_step`) and
    /// Steam's. The caller asks only for a game that `needs_logo`; refused ones are left
    /// out.
    pub(crate) fn logos_wanted(&mut self, variant: &igdb::Variant) -> Vec<LogoFrom> {
        let mut wanted = Vec::new();
        for source in self.order.clone() {
            match source {
                STEAMGRIDDB => {
                    let Some(part) = self.sgdb.as_mut().filter(|part| !part.state.ended()) else {
                        continue;
                    };
                    let Some(mut art) = self.store.art(&variant.id) else {
                        continue;
                    };
                    let Some(game) = art.game else { continue };
                    if !art.asked.iter().any(|kind| kind == LOGO) {
                        let Some(client) = part.client.as_mut() else {
                            continue;
                        };
                        let (logos, refused) = part.state.settle(client.logos(game));
                        if refused {
                            self.matching.refused(STEAMGRIDDB, part.revision);
                        }
                        let Some(logos) = logos else { continue };
                        art.logo = steamgriddb::choose(&logos, art.logo.as_ref(), &art.refused);
                        art.asked.push(LOGO.into());
                        art.asked.sort();
                        self.store.remember_art(&variant.id, art.clone());
                    }
                    wanted.extend(art.logo.map(|logo| LogoFrom::Url(logo.url)));
                }
                STEAM_STORE => wanted.push(LogoFrom::Steam(steam_app(
                    variant,
                    self.store.get(&variant.id).as_ref(),
                ))),
                WIKIDATA => wanted.push(LogoFrom::Wikidata),
                _ => {}
            }
        }
        wanted
    }

    /// The image at `url` cannot be used (gone, not an image, the wrong shape): it is
    /// remembered as refused for this game and never fetched again. A SteamGridDB kind is
    /// asked again on the next pass (another image may fit); IGDB is not asked again for
    /// it, and no record's date changes.
    pub(crate) fn refuse(&self, variant: &igdb::Variant, url: &str) {
        if let Some(mut art) = self.store.art(&variant.id) {
            for kind in [GRID, HERO, LOGO] {
                let chosen = match kind {
                    GRID => &mut art.grid,
                    HERO => &mut art.hero,
                    _ => &mut art.logo,
                };
                if let Some(image) = chosen.take_if(|image| image.url == url) {
                    art.refused.push(image.id);
                    art.asked.retain(|asked| asked != kind);
                    self.store.remember_art(&variant.id, art);
                    return;
                }
            }
        }
        if let Some(record) = self.store.get(&variant.id) {
            let ids = [
                (igdb::COVER_SIZE, record.art.cover),
                (igdb::BACKGROUND_SIZE, record.art.background),
            ];
            for (size, id) in ids {
                if let Some(id) = id.filter(|id| igdb::image_url(size, id) == url) {
                    // On the record there now: the owner may have changed it meanwhile.
                    self.store.refuse_image(&variant.id, &id);
                    return;
                }
            }
        }
    }

    /// Write the pass's results; `present` is every game id in the library. The pass
    /// report says how it ended; a source that ended early shows it as its last Test.
    pub(crate) fn finish(self, present: &std::collections::BTreeSet<String>) {
        igdb::finish_pass(self.store, present, now());
        let stopped = self.stop.load(std::sync::atomic::Ordering::Relaxed);
        let mut reasons = Vec::new();
        let parts = [
            (
                IGDB,
                self.igdb.as_ref().map(|p| (p.state.reason(), p.revision)),
            ),
            (
                STEAMGRIDDB,
                self.sgdb.as_ref().map(|p| (p.state.reason(), p.revision)),
            ),
        ];
        for (source, part) in parts {
            if let Some((Some(reason), revision)) = part {
                reasons.push(reason);
                // A refused key is already shown as such.
                let refused = Metadata::lock(&self.matching.tests)
                    .get(source)
                    .is_some_and(|test| test.message == REFUSED);
                if !refused {
                    self.matching.report(source, revision, NO_ANSWER);
                }
            }
        }
        let ended = if stopped {
            "stopped"
        } else if reasons.contains(&"rate-limited") {
            "rate-limited"
        } else if !reasons.is_empty() {
            "source-error"
        } else {
            "complete"
        };
        let mut progress = self.matching.progress();
        progress.running = false;
        progress.ended = Some(ended);
        progress.at = now();
    }
}

fn fail(message: &'static str) -> TestReply {
    TestReply { ok: false, message }
}

/// The plain outcome of one answer.
fn outcome(fetched: &Fetched) -> TestReply {
    match fetched {
        Fetched::Body(_) => TestReply {
            ok: true,
            message: CONNECTED,
        },
        // Twitch answers a wrong client 400 or 403, the APIs a wrong key 401 or 403.
        Fetched::Status(400 | 401 | 403) => fail(REFUSED),
        _ => fail(NO_ANSWER),
    }
}

/// `application/x-www-form-urlencoded` for one value.
fn form(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub(crate) const TOKEN_URL: &str = "https://id.twitch.tv/oauth2/token";
const SMALL: u64 = 64 * 1024;

/// The IGDB token request: the client id and secret go in a form body (the Twitch OAuth
/// client credentials flow accepts one), never in the URL.
pub(crate) fn token_request_body(client_id: &str, client_secret: &str) -> String {
    format!(
        "client_id={}&client_secret={}&grant_type=client_credentials",
        form(client_id),
        form(client_secret)
    )
}

/// One Test request (for IGDB a token, unless a valid one is cached, then one game: a token, then one game).
fn try_source(
    id: &str,
    keys: &BTreeMap<&'static str, String>,
    tokens: &igdb::Tokens,
    fetch: &dyn Fn(&Request) -> Fetched,
) -> TestReply {
    let key = |name: &str| keys.get(name).map(String::as_str).unwrap_or_default();
    match id {
        IGDB => {
            let (client_id, secret) = (key("client_id"), key("client_secret"));
            // A cached token is tried once; refused, a new one is asked for.
            for _ in 0..2 {
                let cached = tokens.valid(client_id, secret).is_some();
                let token = match tokens.get(client_id, secret, |request| Ok(fetch(request))) {
                    Ok(token) => token,
                    Err(igdb::Failure::Refused) => return fail(REFUSED),
                    Err(_) => return fail(NO_ANSWER),
                };
                let bearer = format!("Bearer {token}");
                let call = |endpoint: &str, body: &str| {
                    fetch(&Request {
                        method: "POST",
                        url: &format!("https://api.igdb.com/v4/{endpoint}"),
                        allowed: &["api.igdb.com"],
                        headers: &[
                            ("Client-ID", client_id),
                            ("Authorization", &bearer),
                            ("Accept", "application/json"),
                        ],
                        body: Some(body),
                        limit: SMALL,
                    })
                };
                // The lookups matching makes: the external sources, then Steam app 620.
                let sources = match call("external_game_sources", "fields name; limit 100;") {
                    Fetched::Status(401 | 403) if cached => {
                        tokens.forget();
                        continue;
                    }
                    Fetched::Status(401 | 403) => {
                        tokens.forget();
                        return fail(REFUSED);
                    }
                    Fetched::Body(bytes) => bytes,
                    _ => return fail(NO_ANSWER),
                };
                let steam = serde_json::from_slice::<serde_json::Value>(&sources)
                    .ok()
                    .and_then(|sources| {
                        sources.as_array()?.iter().find_map(|source| {
                            (source["name"] == igdb::STEAM).then(|| source["id"].as_u64())?
                        })
                    });
                let Some(steam) = steam else {
                    return fail(NO_ANSWER);
                };
                return match call("external_games", &igdb::store_id_body(steam, "620")) {
                    Fetched::Body(bytes)
                        if serde_json::from_slice::<serde_json::Value>(&bytes)
                            .is_ok_and(|reply| reply.is_array()) =>
                    {
                        TestReply {
                            ok: true,
                            message: CONNECTED,
                        }
                    }
                    Fetched::Status(401 | 403) => fail(REFUSED),
                    _ => fail(NO_ANSWER),
                };
            }
            fail(REFUSED)
        }
        STEAMGRIDDB => {
            let bearer = format!("Bearer {}", key("api_key"));
            outcome(&fetch(&Request {
                method: "GET",
                url: "https://www.steamgriddb.com/api/v2/games/steam/620",
                allowed: &["www.steamgriddb.com"],
                headers: &[("Authorization", &bearer)],
                body: None,
                limit: SMALL,
            }))
        }
        WIKIDATA => match wikidata::query(fetch, wikidata::Kind::Steam, &["620"]) {
            Ok(_) => TestReply {
                ok: true,
                message: CONNECTED,
            },
            Err(_) => fail(NO_ANSWER),
        },
        _ => outcome(&fetch(&Request {
            method: "GET",
            url: "https://store.steampowered.com/api/storesearch/?term=Portal%202&l=english&cc=us",
            allowed: &["store.steampowered.com"],
            headers: &[],
            body: None,
            limit: SMALL,
        })),
    }
}

/// A keyring holding a key for every keyed source, for tests elsewhere in the crate.
#[cfg(test)]
pub(crate) mod testing {
    use super::{KeyFuture, Keyring};
    use std::sync::Arc;

    struct AllKeys;

    impl Keyring for AllKeys {
        fn get<'a>(&'a self, source: &'a str, field: &'a str) -> KeyFuture<'a, Option<String>> {
            let value = format!("test-{source}-{field}");
            Box::pin(async move { Ok(Some(value)) })
        }
        fn set<'a>(&'a self, _: &'a str, _: &'a str, _: &'a str) -> KeyFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }
        fn clear<'a>(&'a self, _: &'a str, _: &'a str) -> KeyFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    pub(crate) fn keyring() -> Arc<dyn Keyring> {
        Arc::new(AllKeys)
    }
}

#[cfg(test)]
mod tests {
    use super::igdb::Tokens;
    use super::*;

    #[test]
    fn a_numbered_igdb_slug_also_asks_wikidata_for_the_original() {
        let variant = igdb::Variant {
            id: "local:oot".into(),
            name: "The Legend of Zelda: Ocarina of Time".into(),
            platform: "pc".into(),
            store_ids: vec![],
            own_background: false,
        };
        let record = |slug: &str| {
            let mut record: identity::Record = serde_json::from_value(serde_json::json!({
                "matched": "manual", "source": IGDB, "art": {}, "checked_at": 0, "miss": false,
                "seen_at": 0, "refused": [], "chosen": {}
            }))
            .unwrap();
            record.info = Some(identity::Info {
                slug: Some(slug.into()),
                ..Default::default()
            });
            record
        };
        let ids = |slug| -> Vec<String> {
            wikidata_ids(&variant, Some(&record(slug)))
                .into_iter()
                .map(|(_, id)| id)
                .collect()
        };
        assert_eq!(
            ids("the-legend-of-zelda-ocarina-of-time--1"),
            [
                "the-legend-of-zelda-ocarina-of-time--1",
                "the-legend-of-zelda-ocarina-of-time"
            ]
        );
        assert_eq!(ids("astro-bot"), ["astro-bot"]);
        assert_eq!(ids("half--life"), ["half--life"]);
    }

    #[test]
    fn wikidata_is_asked_by_slug_then_steam_then_gog() {
        let gog = |value: &str| mygs_store_contract::Identity {
            scheme: "gog-product".into(),
            value: value.into(),
        };
        let variant = igdb::Variant {
            id: "ext:x".into(),
            name: "X".into(),
            platform: "pc".into(),
            store_ids: vec![gog("1207658924"), igdb::steam_id("620")],
            own_background: false,
        };
        assert_eq!(
            wikidata_ids(&variant, None),
            [
                (wikidata::Kind::Steam, "620".to_owned()),
                (wikidata::Kind::Gog, "1207658924".to_owned())
            ]
        );
    }
    use std::sync::Mutex as StdMutex;

    /// An in-memory keyring; `locked` makes every call fail.
    #[derive(Default)]
    struct FakeKeyring {
        keys: StdMutex<BTreeMap<(String, String), String>>,
        locked: bool,
        /// Every `get` waits forever (a Secret Service that never answers).
        hang: bool,
        gets: std::sync::atomic::AtomicUsize,
    }

    impl FakeKeyring {
        fn locked() -> Self {
            Self {
                locked: true,
                ..Self::default()
            }
        }
        fn result<T>(&self, value: T) -> Result<T, KeyringUnavailable> {
            if self.locked {
                Err(KeyringUnavailable)
            } else {
                Ok(value)
            }
        }
    }

    impl Keyring for FakeKeyring {
        fn get<'a>(&'a self, s: &'a str, f: &'a str) -> KeyFuture<'a, Option<String>> {
            self.gets.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.hang {
                return Box::pin(std::future::pending());
            }
            let value = self
                .keys
                .lock()
                .unwrap()
                .get(&(s.into(), f.into()))
                .cloned();
            Box::pin(async move { self.result(value) })
        }
        fn set<'a>(&'a self, s: &'a str, f: &'a str, v: &'a str) -> KeyFuture<'a, ()> {
            if !self.locked {
                self.keys
                    .lock()
                    .unwrap()
                    .insert((s.into(), f.into()), v.into());
            }
            Box::pin(async move { self.result(()) })
        }
        fn clear<'a>(&'a self, s: &'a str, f: &'a str) -> KeyFuture<'a, ()> {
            if !self.locked {
                self.keys.lock().unwrap().remove(&(s.into(), f.into()));
            }
            Box::pin(async move { self.result(()) })
        }
    }

    const SECRET: &str = "s3cr3t-value-0123456789";
    const CLIENT: &str = "client-id-abcdef";
    const SGDB: &str = "sgdb-key-fedcba9876";

    fn metadata() -> (tempfile::TempDir, Metadata) {
        let dir = tempfile::tempdir().unwrap();
        let metadata = Metadata::new(dir.path());
        (dir, metadata)
    }

    async fn with_keys(metadata: &Metadata, keyring: &FakeKeyring) {
        metadata
            .set_key(keyring, IGDB, "client_id", CLIENT)
            .await
            .unwrap();
        metadata
            .set_key(keyring, IGDB, "client_secret", SECRET)
            .await
            .unwrap();
        metadata
            .set_key(keyring, STEAMGRIDDB, "api_key", SGDB)
            .await
            .unwrap();
    }

    fn fixed(answer: fn(&Request) -> Fetched) -> Fetch {
        Arc::new(answer)
    }

    #[tokio::test]
    async fn status_never_contains_key_values() {
        let (_dir, metadata) = metadata();
        let keyring = FakeKeyring::default();
        with_keys(&metadata, &keyring).await;
        metadata.set_enabled(&keyring, IGDB, true).await.unwrap();
        let ok: fn(&Request) -> Fetched = |request| match request.url {
            TOKEN_URL => Fetched::Body(br#"{"access_token":"tok"}"#.to_vec()),
            "https://api.igdb.com/v4/external_game_sources" => {
                Fetched::Body(br#"[{"id":1,"name":"Steam"}]"#.to_vec())
            }
            _ => Fetched::Body(b"[]".to_vec()),
        };
        metadata.test(&keyring, fixed(ok), IGDB).await.unwrap();
        let text = serde_json::to_string(&metadata.status(&keyring).await).unwrap();
        for key in [SECRET, CLIENT, SGDB, "tok\""] {
            assert!(!text.contains(key), "{key} in {text}");
        }
        let status: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(status["keyring"], "ok");
        let igdb = &status["sources"][1];
        assert_eq!(igdb["id"], "igdb");
        assert_eq!(igdb["name"], "IGDB");
        assert_eq!(igdb["enabled"], true);
        assert_eq!(igdb["needs_key"], true);
        assert_eq!(
            igdb["keys"],
            serde_json::json!([
                {"field": "client_id", "label": "Client ID", "set": true},
                {"field": "client_secret", "label": "Client secret", "set": true},
            ])
        );
        assert_eq!(igdb["last_test"]["ok"], true);
        assert_eq!(igdb["last_test"]["message"], "Connected");
        assert!(
            igdb["help"]
                .as_array()
                .is_some_and(|lines| !lines.is_empty())
        );
        assert!(
            igdb["link"]
                .as_str()
                .is_some_and(|link| link.starts_with("https://"))
        );
        // The keyless source is on by default and has no keys or help.
        let store = &status["sources"][0];
        assert_eq!(store["id"], "steam-store");
        assert_eq!(store["enabled"], true);
        assert_eq!(store["needs_key"], false);
        assert_eq!(store["keys"], serde_json::json!([]));
        assert!(store.get("last_test").is_none());
        // No help line has an em dash.
        assert!(!text.contains('\u{2014}'));
    }

    #[tokio::test]
    async fn enable_requires_keys() {
        let (_dir, metadata) = metadata();
        let keyring = FakeKeyring::default();
        assert_eq!(
            metadata.set_enabled(&keyring, IGDB, true).await,
            Err("needs-key")
        );
        metadata
            .set_key(&keyring, IGDB, "client_id", CLIENT)
            .await
            .unwrap();
        // One of two keys is not enough.
        assert_eq!(
            metadata.set_enabled(&keyring, IGDB, true).await,
            Err("needs-key")
        );
        metadata
            .set_key(&keyring, IGDB, "client_secret", SECRET)
            .await
            .unwrap();
        assert_eq!(metadata.set_enabled(&keyring, IGDB, true).await, Ok(true));
        assert!(metadata.status(&keyring).await.sources[1].enabled);
        // Clearing a key turns the source off; adding it again does not turn it back on.
        metadata
            .clear_key(&keyring, IGDB, "client_secret")
            .await
            .unwrap();
        assert!(!metadata.status(&keyring).await.sources[1].enabled);
        metadata
            .set_key(&keyring, IGDB, "client_secret", SECRET)
            .await
            .unwrap();
        assert!(!metadata.status(&keyring).await.sources[1].enabled);
        // Turning off never needs a key; the keyless source needs none to turn on.
        assert_eq!(
            metadata.set_enabled(&keyring, STEAMGRIDDB, false).await,
            Ok(false)
        );
        assert_eq!(
            metadata.set_enabled(&keyring, STEAM_STORE, false).await,
            Ok(true)
        );
        assert_eq!(
            metadata.set_enabled(&keyring, STEAM_STORE, true).await,
            Ok(true)
        );
        assert_eq!(
            metadata.set_enabled(&keyring, "nope", true).await,
            Err("unknown-source")
        );
        // Empty values are refused (clear is the way), and so are unusable ones.
        assert_eq!(
            metadata.set_key(&keyring, IGDB, "client_id", "").await,
            Err("key-required")
        );
        assert_eq!(
            metadata.set_key(&keyring, IGDB, "client_id", "  ").await,
            Err("key-required")
        );
        for bad in ["a b", "a\"b", "a\\b", "a\nb", "\u{e9}"] {
            assert_eq!(
                metadata.set_key(&keyring, IGDB, "client_id", bad).await,
                Err("invalid-key"),
                "{bad:?}"
            );
        }
        assert_eq!(
            metadata.set_key(&keyring, IGDB, "api_key", "x").await,
            Err("unknown-field")
        );
        assert_eq!(
            metadata
                .set_key(&keyring, STEAM_STORE, "api_key", "x")
                .await,
            Err("unknown-field")
        );
    }

    #[tokio::test]
    async fn keyring_unavailable_is_reported_not_treated_as_missing() {
        let (_dir, metadata) = metadata();
        let keyring = FakeKeyring::default();
        with_keys(&metadata, &keyring).await;
        metadata.set_enabled(&keyring, IGDB, true).await.unwrap();
        // The same switches with the keyring locked.
        let locked = FakeKeyring::locked();
        let status = metadata.status(&locked).await;
        assert_eq!(status.keyring, "unavailable");
        // Keyed sources stay off; the keyless one is unaffected.
        assert!(!status.sources[1].enabled && !status.sources[2].enabled);
        assert!(status.sources[0].enabled);
        assert_eq!(
            metadata.set_enabled(&locked, STEAMGRIDDB, true).await,
            Err("keyring-unavailable")
        );
        assert_eq!(
            metadata
                .set_key(&locked, STEAMGRIDDB, "api_key", SGDB)
                .await,
            Err("keyring-unavailable")
        );
        let never: fn(&Request) -> Fetched = |_| panic!("no request without keys");
        let reply = metadata.test(&locked, fixed(never), IGDB).await.unwrap();
        assert_eq!(reply, fail(KEYRING_UNAVAILABLE));
        // A missing key is its own answer.
        metadata.forget_presence();
        let empty = FakeKeyring::default();
        let reply = metadata
            .test(&empty, fixed(never), STEAMGRIDDB)
            .await
            .unwrap();
        assert_eq!(reply, fail(NO_KEY));
        assert_eq!(metadata.status(&empty).await.keyring, "ok");
        // The owner's switch is kept: unlocked again, IGDB is on.
        metadata.forget_presence();
        assert!(metadata.status(&keyring).await.sources[1].enabled);
    }

    #[test]
    fn test_messages_map_outcomes() {
        let mut keys = BTreeMap::new();
        keys.insert("api_key", SGDB.to_owned());
        let run = |answer: Fetched| {
            let answer = std::cell::RefCell::new(Some(answer));
            try_source(
                STEAMGRIDDB,
                &keys,
                &Tokens::default(),
                &|request: &Request| {
                    assert_eq!(request.allowed, ["www.steamgriddb.com"]);
                    assert_eq!(
                        request.headers,
                        [("Authorization", "Bearer sgdb-key-fedcba9876")]
                    );
                    answer.borrow_mut().take().unwrap()
                },
            )
        };
        assert_eq!(run(Fetched::Status(401)), fail(REFUSED));
        assert_eq!(run(Fetched::Status(403)), fail(REFUSED));
        assert_eq!(run(Fetched::Failed), fail(NO_ANSWER));
        assert_eq!(run(Fetched::Status(503)), fail(NO_ANSWER));
        assert_eq!(run(Fetched::Unusable), fail(NO_ANSWER));
        assert_eq!(
            run(Fetched::Body(b"{}".to_vec())),
            TestReply {
                ok: true,
                message: CONNECTED
            }
        );

        // IGDB: the token request carries the secret in a form body, never the URL.
        let mut keys = BTreeMap::new();
        keys.insert("client_id", "id 1&x".to_owned());
        keys.insert("client_secret", SECRET.to_owned());
        let seen = std::cell::RefCell::new(Vec::new());
        let reply = try_source(IGDB, &keys, &Tokens::default(), &|request: &Request| {
            seen.borrow_mut().push(format!(
                "{} {} {:?} {:?} {:?}",
                request.method, request.url, request.allowed, request.headers, request.body
            ));
            if request.url == TOKEN_URL {
                Fetched::Body(
                    br#"{"access_token":"tok","expires_in":5,"token_type":"bearer"}"#.to_vec(),
                )
            } else {
                Fetched::Status(401)
            }
        });
        assert_eq!(reply, fail(REFUSED));
        let seen = seen.into_inner();
        assert_eq!(seen.len(), 2);
        assert_eq!(
            seen[0],
            format!(
                "POST https://id.twitch.tv/oauth2/token [\"id.twitch.tv\"] \
                 [(\"Content-Type\", \"application/x-www-form-urlencoded\")] \
                 Some(\"client_id=id%201%26x&client_secret={SECRET}&grant_type=client_credentials\")"
            )
        );
        assert!(
            seen[1].starts_with(
                "POST https://api.igdb.com/v4/external_game_sources [\"api.igdb.com\"]"
            )
        );
        assert!(seen[1].contains("(\"Authorization\", \"Bearer tok\")"));
        assert!(seen[1].contains("Some(\"fields name; limit 100;\")"));
        // A refused client, or a token reply without a token.
        let refused = try_source(IGDB, &keys, &Tokens::default(), &|_: &Request| {
            Fetched::Status(400)
        });
        assert_eq!(refused, fail(REFUSED));
        let odd = try_source(IGDB, &keys, &Tokens::default(), &|_: &Request| {
            Fetched::Body(b"{}".to_vec())
        });
        assert_eq!(odd, fail(NO_ANSWER));
    }

    #[tokio::test]
    async fn settings_file_has_no_keys_and_private_mode() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, metadata) = metadata();
        let keyring = FakeKeyring::default();
        with_keys(&metadata, &keyring).await;
        metadata.set_enabled(&keyring, IGDB, true).await.unwrap();
        metadata
            .set_enabled(&keyring, STEAMGRIDDB, true)
            .await
            .unwrap();
        let file = settings::path(dir.path());
        let text = std::fs::read_to_string(&file).unwrap();
        for key in [SECRET, CLIENT, SGDB] {
            assert!(!text.contains(key), "{key} in {text}");
        }
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"version": 1, "sources": {
                "igdb": {"enabled": true}, "steamgriddb": {"enabled": true}},
                "order": ["steam-store", "igdb", "steamgriddb", "wikidata"]})
        );
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        // Nothing else was written beside it.
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["metadata.json"]);
    }

    #[tokio::test]
    async fn status_answers_from_memory() {
        use std::sync::atomic::Ordering::SeqCst;
        let (_dir, metadata) = metadata();
        let keyring = FakeKeyring::default();
        // The first status asks the keyring once per field, later ones not at all.
        metadata.status(&keyring).await;
        assert_eq!(keyring.gets.load(SeqCst), 3);
        metadata.status(&keyring).await;
        assert_eq!(keyring.gets.load(SeqCst), 3);
        // Set and clear update the memory without asking again.
        metadata
            .set_key(&keyring, STEAMGRIDDB, "api_key", SGDB)
            .await
            .unwrap();
        let status = metadata.status(&keyring).await;
        assert!(status.sources[2].keys[0].set);
        metadata
            .clear_key(&keyring, STEAMGRIDDB, "api_key")
            .await
            .unwrap();
        assert!(!metadata.status(&keyring).await.sources[2].keys[0].set);
        assert_eq!(keyring.gets.load(SeqCst), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn hung_keyring_answers_unavailable_quickly() {
        use std::sync::atomic::Ordering::SeqCst;
        let (_dir, metadata) = metadata();
        let keyring = FakeKeyring {
            hang: true,
            ..FakeKeyring::default()
        };
        let started = tokio::time::Instant::now();
        let status = metadata.status(&keyring).await;
        assert_eq!(status.keyring, "unavailable");
        // One probe, stopped at its timeout; the other fields are not asked.
        assert_eq!(keyring.gets.load(SeqCst), 1);
        assert!(started.elapsed() <= PROBE_TIMEOUT + Duration::from_millis(10));
        // Until the retry time, status answers from memory.
        assert_eq!(metadata.status(&keyring).await.keyring, "unavailable");
        assert_eq!(keyring.gets.load(SeqCst), 1);
        // The Test reads the key with the same short timeout.
        let never: fn(&Request) -> Fetched = |_| panic!("no request without keys");
        let started = tokio::time::Instant::now();
        let reply = metadata.test(&keyring, fixed(never), IGDB).await.unwrap();
        assert_eq!(reply, fail(KEYRING_UNAVAILABLE));
        assert!(started.elapsed() <= PROBE_TIMEOUT + Duration::from_millis(10));
    }

    #[tokio::test]
    async fn pasted_keys_are_trimmed_and_changes_say_when_a_pass_is_needed() {
        let (_dir, metadata) = metadata();
        let keyring = FakeKeyring::default();
        // A key set while its source is off needs no pass.
        assert_eq!(
            metadata
                .set_key(&keyring, STEAMGRIDDB, "api_key", &format!(" {SGDB}\n"))
                .await,
            Ok(false)
        );
        assert_eq!(
            keyring
                .get(STEAMGRIDDB, "api_key")
                .await
                .unwrap()
                .as_deref(),
            Some(SGDB)
        );
        // Turning on does; turning on again does not.
        assert_eq!(
            metadata.set_enabled(&keyring, STEAMGRIDDB, true).await,
            Ok(true)
        );
        assert_eq!(
            metadata.set_enabled(&keyring, STEAMGRIDDB, true).await,
            Ok(false)
        );
        // A key replaced while the source is on does.
        assert_eq!(
            metadata
                .set_key(&keyring, STEAMGRIDDB, "api_key", SGDB)
                .await,
            Ok(true)
        );
        // Clearing a key of a source that is on turns it off: a pass; again: none.
        assert_eq!(
            metadata.clear_key(&keyring, STEAMGRIDDB, "api_key").await,
            Ok(true)
        );
        assert_eq!(
            metadata.clear_key(&keyring, STEAMGRIDDB, "api_key").await,
            Ok(false)
        );
        // Only the latest pass request survives the debounce.
        let first = metadata.pass_ticket();
        let second = metadata.pass_ticket();
        assert!(!metadata.pass_due(first) && metadata.pass_due(second));
    }

    #[tokio::test]
    async fn a_test_of_a_replaced_key_is_not_kept() {
        let (_dir, metadata) = metadata();
        let keyring = Arc::new(FakeKeyring::default());
        with_keys(&metadata, &keyring).await;
        let metadata = Arc::new(metadata);
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let started_tx = StdMutex::new(started_tx);
        let go_rx = StdMutex::new(go_rx);
        let slow: Fetch = Arc::new(move |_: &Request| {
            started_tx.lock().unwrap().send(()).unwrap();
            go_rx.lock().unwrap().recv().unwrap();
            Fetched::Status(401)
        });
        let test = tokio::spawn({
            let (metadata, keyring) = (metadata.clone(), keyring.clone());
            async move { metadata.test(&*keyring, slow, STEAMGRIDDB).await }
        });
        tokio::task::spawn_blocking(move || started_rx.recv().unwrap())
            .await
            .unwrap();
        // The key is replaced while the old one is being tried.
        metadata
            .set_key(&*keyring, STEAMGRIDDB, "api_key", "new-key-123")
            .await
            .unwrap();
        go_tx.send(()).unwrap();
        assert_eq!(test.await.unwrap(), Ok(fail(REFUSED)));
        let status = metadata.status(&*keyring).await;
        assert!(status.sources[2].last_test.is_none());
    }

    #[test]
    fn the_test_reuses_a_valid_token() {
        let mut keys = BTreeMap::new();
        keys.insert("client_id", CLIENT.to_owned());
        keys.insert("client_secret", SECRET.to_owned());
        let tokens = Tokens::default();
        let asked = StdMutex::new(Vec::new());
        let answer = |request: &Request| {
            asked.lock().unwrap().push(request.url.to_owned());
            if request.url == TOKEN_URL {
                Fetched::Body(br#"{"access_token":"tok","expires_in":5000000}"#.to_vec())
            } else {
                Fetched::Body(br#"[{"id":1,"name":"Steam"}]"#.to_vec())
            }
        };
        for _ in 0..3 {
            assert!(try_source(IGDB, &keys, &tokens, &answer).ok);
        }
        let asked = asked.into_inner().unwrap();
        assert_eq!(asked.iter().filter(|url| *url == TOKEN_URL).count(), 1);
        // A cached token that is refused is replaced once, then the Test answers.
        let calls = StdMutex::new(0);
        let refused_cached = |request: &Request| {
            *calls.lock().unwrap() += 1;
            if request.url == TOKEN_URL {
                Fetched::Body(br#"{"access_token":"tok2","expires_in":5000000}"#.to_vec())
            } else {
                Fetched::Status(401)
            }
        };
        assert_eq!(
            try_source(IGDB, &keys, &tokens, &refused_cached),
            fail(REFUSED)
        );
        // The cached call, a new token, the call with it.
        assert_eq!(*calls.lock().unwrap(), 3);
        assert_eq!(tokens.valid(CLIENT, SECRET), None);
    }

    #[test]
    fn matching_runs_only_while_igdb_is_on_and_reports_a_refused_key() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (dir, metadata) = metadata();
        let keyring = Arc::new(FakeKeyring::default());
        runtime.block_on(with_keys(&metadata, &keyring));
        let store = identity::IdentityStore::load(identity::path(dir.path()));
        let variants = vec![igdb::Variant {
            id: "local:doom".into(),
            name: "Doom".into(),
            platform: "pc".into(),
            store_ids: vec![],
            own_background: false,
        }];
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        // Off: not one request.
        let never: Fetch = Arc::new(|_: &Request| panic!("IGDB is off"));
        metadata
            .matching_with(keyring.clone(), never)
            .run(&store, &variants, &stop);
        // On, with keys the API refuses: one refresh, then the source is reported.
        runtime
            .block_on(metadata.set_enabled(&*keyring, IGDB, true))
            .unwrap();
        let refusing: Fetch = Arc::new(|request: &Request| {
            if request.url == TOKEN_URL {
                Fetched::Body(br#"{"access_token":"tok","expires_in":5000000}"#.to_vec())
            } else {
                Fetched::Status(401)
            }
        });
        metadata
            .matching_with(keyring.clone(), refusing)
            .run(&store, &variants, &stop);
        assert_eq!(store.get("local:doom"), None);
        let status = runtime.block_on(metadata.status(&*keyring));
        let last = status.sources[1].last_test.clone().unwrap();
        assert_eq!((last.ok, last.message), (false, REFUSED));
        // A match is stored.
        let found: Fetch = Arc::new(|request: &Request| {
            if request.url == TOKEN_URL {
                return Fetched::Body(br#"{"access_token":"tok","expires_in":5000000}"#.to_vec());
            }
            let body = request.body.unwrap_or_default();
            Fetched::Body(if body.starts_with("search") {
                br#"[{"id": 673, "name": "Doom", "platforms": [6]}]"#.to_vec()
            } else {
                br#"[{"id": 673, "name": "Doom", "first_release_date": 755222400}]"#.to_vec()
            })
        });
        metadata
            .matching_with(keyring, found)
            .run(&store, &variants, &stop);
        let record = store.get("local:doom").unwrap();
        assert_eq!(record.identity_key().as_deref(), Some("igdb:673"));
        assert_eq!(record.info.unwrap().year, Some(1993));
    }

    /// A refusal seen by a pass that read the old keys is not shown after new keys were
    /// saved.
    #[test]
    fn a_refusal_of_replaced_keys_is_not_kept() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (dir, metadata) = metadata();
        let keyring = Arc::new(FakeKeyring::default());
        runtime.block_on(with_keys(&metadata, &keyring));
        runtime
            .block_on(metadata.set_enabled(&*keyring, IGDB, true))
            .unwrap();
        let store = identity::IdentityStore::load(identity::path(dir.path()));
        let refusing: Fetch = Arc::new(|request: &Request| {
            if request.url == TOKEN_URL {
                Fetched::Body(br#"{"access_token":"tok","expires_in":5000000}"#.to_vec())
            } else {
                Fetched::Status(401)
            }
        });
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let matching = metadata.matching_with(keyring.clone(), refusing);
        let mut run = matching.start(&store, &stop, 1).unwrap();
        runtime
            .block_on(metadata.set_key(&*keyring, IGDB, "client_secret", "new-secret-1"))
            .unwrap();
        run.step(&igdb::Variant {
            id: "local:doom".into(),
            name: "Doom".into(),
            platform: "pc".into(),
            store_ids: vec![],
            own_background: false,
        });
        run.finish(&["local:doom".to_owned()].into());
        let status = runtime.block_on(metadata.status(&*keyring));
        assert!(status.sources[1].last_test.is_none());
    }

    /// A save that worked shows the keyring as available at once.
    #[tokio::test]
    async fn a_successful_save_clears_unavailable() {
        let (_dir, metadata) = metadata();
        let locked = FakeKeyring::locked();
        assert_eq!(metadata.status(&locked).await.keyring, "unavailable");
        let keyring = FakeKeyring::default();
        metadata
            .set_key(&keyring, STEAMGRIDDB, "api_key", SGDB)
            .await
            .unwrap();
        let status = metadata.status(&keyring).await;
        assert_eq!(status.keyring, "ok");
        assert!(status.sources[2].keys[0].set);
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        data.extend(width.to_be_bytes());
        data.extend(height.to_be_bytes());
        data.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
        data
    }

    /// Per game, after its own art: SteamGridDB is asked only for what the game lacks,
    /// the chosen images are downloaded with nothing but their path (the key goes only to
    /// www.steamgriddb.com), and a game with its own cover takes no source cover.
    #[test]
    fn source_art_is_looked_up_and_downloaded_only_when_the_game_has_none() {
        use crate::host_library::{CoverCache, Downloads, fetch_source_image, source_art_step};
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (dir, metadata) = metadata();
        let keyring = Arc::new(FakeKeyring::default());
        runtime.block_on(with_keys(&metadata, &keyring));
        runtime
            .block_on(metadata.set_enabled(&*keyring, STEAMGRIDDB, true))
            .unwrap();
        let seen = Arc::new(StdMutex::new(Vec::<String>::new()));
        let log = seen.clone();
        let fetch: Fetch = Arc::new(move |request: &Request| {
            log.lock().unwrap().push(format!(
                "{} {:?} {:?}",
                request.url, request.allowed, request.headers
            ));
            let api = "https://www.steamgriddb.com/api/v2/";
            let fixture = |name: &str| {
                std::fs::read(format!(
                    "{}/src/metadata/fixtures/steamgriddb/{name}",
                    env!("CARGO_MANIFEST_DIR")
                ))
                .unwrap()
            };
            match request.url {
                url if url == format!("{api}games/steam/620") => {
                    Fetched::Body(fixture("game_steam_620.json"))
                }
                url if url.starts_with(&format!("{api}grids/game/5248?")) => {
                    Fetched::Body(fixture("grids_5248.json"))
                }
                url if url.starts_with(&format!("{api}heroes/game/5248?")) => {
                    Fetched::Body(fixture("heroes_5248.json"))
                }
                "https://cdn2.steamgriddb.com/grid/dd14.png" => Fetched::Body(png(600, 900)),
                "https://cdn2.steamgriddb.com/hero/h22.png" => Fetched::Body(png(1920, 620)),
                _ => Fetched::Status(404),
            }
        });
        let store = identity::IdentityStore::load(identity::path(dir.path()));
        let cache = CoverCache::new(dir.path().join("art"));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let matching = metadata.matching_with(keyring.clone(), fetch.clone());
        let mut run = matching.start(&store, &stop, 1).unwrap();
        let mut downloads = Downloads::default();
        let variant = |id: &str| igdb::Variant {
            id: id.into(),
            name: "Portal 2".into(),
            platform: "pc".into(),
            store_ids: vec![igdb::steam_id("620")],
            own_background: false,
        };
        let mut download = |url: &str| fetch_source_image(url, &*fetch);
        // Its own cover: only the hero is asked for and downloaded.
        let own = variant("steam:620");
        assert!(!source_art_step(
            &mut run,
            &mut downloads,
            &own,
            true,
            &cache,
            &mut download
        ));
        let art = store.art("steam:620").unwrap();
        assert_eq!((art.game, art.grid), (Some(5248), None));
        assert_eq!(art.hero.unwrap().id, 22);
        assert!(cache.has_source("https://cdn2.steamgriddb.com/hero/h22.png"));
        // No cover of its own: the best grid, now on disk.
        let none = variant("local:p2");
        assert!(source_art_step(
            &mut run,
            &mut downloads,
            &none,
            false,
            &cache,
            &mut download
        ));
        assert_eq!(store.art("local:p2").unwrap().grid.unwrap().id, 14);
        assert!(cache.has_source("https://cdn2.steamgriddb.com/grid/dd14.png"));
        // Asked again, nothing new is requested: the choice and the file are kept.
        let before = seen.lock().unwrap().len();
        assert!(source_art_step(
            &mut run,
            &mut downloads,
            &none,
            false,
            &cache,
            &mut download
        ));
        assert_eq!(seen.lock().unwrap().len(), before);
        run.finish(&["steam:620".to_owned(), "local:p2".to_owned()].into());
        let seen = seen.lock().unwrap();
        for line in seen.iter() {
            if line.starts_with("https://www.steamgriddb.com/") {
                assert!(line.contains(r#"["www.steamgriddb.com"]"#), "{line}");
                assert!(line.contains(&format!("Bearer {SGDB}")), "{line}");
            } else {
                // An image host (SteamGridDB's, Steam's for the logos) gets the path and
                // nothing else.
                let host = line.split('/').nth(2).unwrap();
                assert!(line.ends_with(&format!(r#"["{host}"] []"#)), "{line}");
                assert!(!line.contains(SGDB), "{line}");
            }
        }
        // The first game's grid was never asked for.
        let grids = seen.iter().filter(|line| line.contains("/grids/")).count();
        assert_eq!(grids, 1);
    }

    /// A matched game without a logo takes the first PNG or WebP one in the owner's order
    /// (here the Steam store's, gone, then SteamGridDB's); a JPEG is refused, and a choice
    /// (an image or No logo) is never replaced.
    #[test]
    fn a_matched_game_takes_its_first_logo_once() {
        use crate::host_library::{CoverCache, Downloads, fetch_source_image, source_art_step};
        use identity::{ArtIds, Info, Logo, Record};
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (dir, metadata) = metadata();
        let keyring = Arc::new(FakeKeyring::default());
        runtime.block_on(with_keys(&metadata, &keyring));
        runtime
            .block_on(metadata.set_enabled(&*keyring, STEAMGRIDDB, true))
            .unwrap();
        let seen = Arc::new(StdMutex::new(Vec::<String>::new()));
        let log = seen.clone();
        let api = "https://www.steamgriddb.com/api/v2/";
        let fetch: Fetch = Arc::new(move |request: &Request| {
            log.lock().unwrap().push(request.url.to_owned());
            let body = |text: &str| Fetched::Body(text.as_bytes().to_vec());
            match request.url {
                url if url.starts_with(&format!("{api}games/steam/")) => {
                    body(r#"{"success":true,"data":{"id":5248}}"#)
                }
                url if url.starts_with(&format!("{api}logos/game/5248?")) => body(
                    r#"{"success":true,"data":[
                        {"id":8,"url":"https://cdn2.steamgriddb.com/logo/l8.svg","mime":"image/svg+xml","score":9},
                        {"id":7,"url":"https://cdn2.steamgriddb.com/logo/l7.png","mime":"image/png"}]}"#,
                ),
                "https://cdn2.steamgriddb.com/logo/l7.png" => Fetched::Body(png(800, 300)),
                "https://cdn.cloudflare.steamstatic.com/steam/apps/400/logo.png" => {
                    Fetched::Body(b"\xff\xd8\xff\xe0 a jpeg".to_vec())
                }
                _ => Fetched::Status(404),
            }
        });
        let store = identity::IdentityStore::load(identity::path(dir.path()));
        let matched = |logo: Option<Logo>| Record {
            logo,
            ..Record::found("igdb", 72, 72, Info::default(), ArtIds::default(), 5)
        };
        store.remember("steam:620", matched(None));
        store.remember("steam:400", matched(None));
        store.remember("steam:10", matched(Some(Logo::NoLogo)));
        let cache = CoverCache::new(dir.path().join("art"));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let matching = metadata.matching_with(keyring.clone(), fetch.clone());
        let mut run = matching.start(&store, &stop, 3).unwrap();
        let mut downloads = Downloads::default();
        let variant = |app: &str| igdb::Variant {
            id: format!("steam:{app}"),
            name: "Portal 2".into(),
            platform: "pc".into(),
            store_ids: vec![igdb::steam_id(app)],
            own_background: true,
        };
        let mut download = |url: &str| fetch_source_image(url, &*fetch);
        let mut step = |run: &mut MatchRun, app: &str| {
            source_art_step(
                run,
                &mut downloads,
                &variant(app),
                false,
                &cache,
                &mut download,
            )
        };
        step(&mut run, "620");
        let sgdb_logo = "https://cdn2.steamgriddb.com/logo/l7.png";
        let record = store.get("steam:620").unwrap();
        assert_eq!(record.logo, Some(Logo::Art(CoverCache::art_id(sgdb_logo))));
        // Steam's logo was asked on both hosts, and is not refused on the record.
        assert!(record.refused.is_empty());
        assert!(cache.has_logo(&CoverCache::art_id(sgdb_logo)));
        assert!(store.chosen_ids().contains(&CoverCache::art_id(sgdb_logo)));
        // Taken: nothing more is asked for that game's logo.
        let before = seen.lock().unwrap().len();
        step(&mut run, "620");
        let asked: Vec<String> = seen.lock().unwrap()[before..].to_vec();
        assert!(!asked.iter().any(|url| url.contains("logo")), "{asked:?}");
        // A JPEG is not a logo: none taken from Steam.
        step(&mut run, "400");
        let record = store.get("steam:400").unwrap();
        assert_eq!(record.logo, Some(Logo::Art(CoverCache::art_id(sgdb_logo))));
        // The owner's No logo stays, and nothing is asked.
        let before = seen.lock().unwrap().len();
        step(&mut run, "10");
        assert_eq!(store.get("steam:10").unwrap().logo, Some(Logo::NoLogo));
        let asked: Vec<String> = seen.lock().unwrap()[before..].to_vec();
        assert!(!asked.iter().any(|url| url.contains("logo")), "{asked:?}");
    }

    /// A game with its own cover and background, and no match, still has SteamGridDB asked
    /// for its logo: one game lookup and one logos request, then nothing more.
    #[test]
    fn sgdb_logos_are_asked_for_a_game_that_needs_no_other_art() {
        use crate::host_library::{CoverCache, Downloads, fetch_source_image, source_art_step};
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (dir, metadata) = metadata();
        let keyring = Arc::new(FakeKeyring::default());
        runtime.block_on(with_keys(&metadata, &keyring));
        runtime
            .block_on(metadata.set_enabled(&*keyring, STEAMGRIDDB, true))
            .unwrap();
        let seen = Arc::new(StdMutex::new(Vec::<String>::new()));
        let log = seen.clone();
        let api = "https://www.steamgriddb.com/api/v2/";
        let sgdb_logo = "https://cdn2.steamgriddb.com/logo/l7.png";
        let fetch: Fetch = Arc::new(move |request: &Request| {
            log.lock().unwrap().push(request.url.to_owned());
            let body = |text: &str| Fetched::Body(text.as_bytes().to_vec());
            match request.url {
                url if url.starts_with(&format!("{api}games/steam/620")) => {
                    body(r#"{"success":true,"data":{"id":5248}}"#)
                }
                url if url.starts_with(&format!("{api}logos/game/5248?")) => body(
                    r#"{"success":true,"data":[{"id":7,"url":"https://cdn2.steamgriddb.com/logo/l7.png","mime":"image/png"}]}"#,
                ),
                url if url == sgdb_logo => Fetched::Body(png(800, 300)),
                _ => Fetched::Status(404),
            }
        });
        let store = identity::IdentityStore::load(identity::path(dir.path()));
        let cache = CoverCache::new(dir.path().join("art"));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let matching = metadata.matching_with(keyring.clone(), fetch.clone());
        let mut run = matching.start(&store, &stop, 1).unwrap();
        let mut downloads = Downloads::default();
        let variant = igdb::Variant {
            id: "steam:620".into(),
            name: "Portal 2".into(),
            platform: "pc".into(),
            store_ids: vec![igdb::steam_id("620")],
            own_background: true,
        };
        let mut download = |url: &str| fetch_source_image(url, &*fetch);
        for _ in 0..2 {
            source_art_step(
                &mut run,
                &mut downloads,
                &variant,
                true,
                &cache,
                &mut download,
            );
        }
        assert_eq!(store.logo("steam:620"), Some(CoverCache::art_id(sgdb_logo)));
        let seen = seen.lock().unwrap();
        let count = |part: &str| seen.iter().filter(|url| url.contains(part)).count();
        assert_eq!(count("/games/steam/"), 1, "{seen:?}");
        assert_eq!(count("/logos/game/"), 1, "{seen:?}");
        assert_eq!(count("/grids/") + count("/heroes/"), 0, "{seen:?}");
    }

    /// SteamGridDB backs off like IGDB (another 4xx counts), and a refused key is shown.
    #[test]
    fn sgdb_backs_off_and_reports_a_refused_key() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (dir, metadata) = metadata();
        let keyring = Arc::new(FakeKeyring::default());
        runtime.block_on(with_keys(&metadata, &keyring));
        runtime
            .block_on(metadata.set_enabled(&*keyring, STEAMGRIDDB, true))
            .unwrap();
        let store = identity::IdentityStore::load(identity::path(dir.path()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let variants: Vec<igdb::Variant> = (0..6)
            .map(|i| igdb::Variant {
                id: format!("local:{i}"),
                name: format!("Game Number {i}"),
                platform: "pc".into(),
                store_ids: vec![],
                own_background: false,
            })
            .collect();
        for (answer, asked) in [
            (Fetched::Status(400), 3),
            (Fetched::Status(429), 1),
            (Fetched::Status(401), 1),
        ] {
            let calls = Arc::new(StdMutex::new(0));
            let counted = calls.clone();
            let fetch: Fetch = Arc::new(move |_: &Request| {
                *counted.lock().unwrap() += 1;
                answer.clone()
            });
            let matching = metadata.matching_with(keyring.clone(), fetch);
            let mut run = matching.start(&store, &stop, 1).unwrap();
            for variant in &variants {
                run.art_step(variant, true, true);
            }
            assert_eq!(*calls.lock().unwrap(), asked);
        }
        assert!(variants.iter().all(|v| store.art(&v.id).is_none()));
        let status = runtime.block_on(metadata.status(&*keyring));
        let last = status.sources[2].last_test.clone().unwrap();
        assert_eq!((last.ok, last.message), (false, REFUSED));
    }

    /// I1 and M4: an IGDB cover of about 3:4 is used (height at least 1.05 x width); a
    /// square one, and a dead artwork link, are remembered as refused by image id and
    /// never fetched again, and the record keeps its date. SteamGridDB grids stay
    /// strictly portrait: a refused grid is skipped and the next best one is taken.
    #[test]
    fn igdb_covers_of_3_4_are_used_and_refused_images_are_remembered() {
        use crate::host_library::{CoverCache, Downloads, fetch_source_image, source_art_step};
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (dir, metadata) = metadata();
        let keyring = Arc::new(FakeKeyring::default());
        runtime.block_on(with_keys(&metadata, &keyring));
        runtime
            .block_on(metadata.set_enabled(&*keyring, IGDB, true))
            .unwrap();
        runtime
            .block_on(metadata.set_enabled(&*keyring, STEAMGRIDDB, true))
            .unwrap();
        let cdn = |size: &str, id: &str| igdb::image_url(size, id);
        let (tall, square, dead) = (
            cdn(igdb::COVER_SIZE, "co3x4"),
            cdn(igdb::COVER_SIZE, "cosq"),
            cdn(igdb::BACKGROUND_SIZE, "ardead"),
        );
        let downloads_seen = Arc::new(StdMutex::new(Vec::<String>::new()));
        let log = downloads_seen.clone();
        let (t, q, d) = (tall.clone(), square.clone(), dead.clone());
        let fetch: Fetch = Arc::new(move |request: &Request| {
            let url = request.url;
            if url.starts_with("https://www.steamgriddb.com/") {
                return match url {
                    u if u.contains("search/autocomplete/Game%20C") => Fetched::Body(
                        br#"{"success":true,"data":[{"id":5,"name":"Game C"}]}"#.to_vec(),
                    ),
                    u if u.contains("grids/game/5?") => Fetched::Body(
                        std::fs::read(format!(
                            "{}/src/metadata/fixtures/steamgriddb/grids_5248.json",
                            env!("CARGO_MANIFEST_DIR")
                        ))
                        .unwrap(),
                    ),
                    _ => Fetched::Body(br#"{"success":true,"data":[]}"#.to_vec()),
                };
            }
            log.lock().unwrap().push(url.to_owned());
            match url {
                u if u == t => Fetched::Body(png(528, 704)),
                u if u == q => Fetched::Body(png(528, 528)),
                u if u == d => Fetched::Status(404),
                // 7:6 would do for an IGDB cover, not for a grid.
                "https://cdn2.steamgriddb.com/grid/dd14.png" => Fetched::Body(png(600, 700)),
                "https://cdn2.steamgriddb.com/grid/aa11.png" => Fetched::Body(png(600, 900)),
                _ => Fetched::Status(404),
            }
        });
        let store = identity::IdentityStore::load(identity::path(dir.path()));
        let checked = now();
        let found = |cover: &str, background: Option<&str>| {
            identity::Record::found(
                "igdb",
                1,
                1,
                identity::Info::default(),
                identity::ArtIds {
                    cover: Some(cover.into()),
                    background: background.map(str::to_owned),
                },
                checked,
            )
        };
        store.remember("local:a", found("co3x4", None));
        store.remember("local:b", found("cosq", Some("ardead")));
        let cache = CoverCache::new(dir.path().join("art"));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let matching = metadata.matching_with(keyring.clone(), fetch.clone());
        let mut run = matching.start(&store, &stop, 1).unwrap();
        let mut downloads = Downloads::default();
        let mut download = |url: &str| fetch_source_image(url, &*fetch);
        let variant = |id: &str, name: &str| igdb::Variant {
            id: id.into(),
            name: name.into(),
            platform: "pc".into(),
            store_ids: vec![],
            own_background: false,
        };
        let (a, b, c) = (
            variant("local:a", "Game A"),
            variant("local:b", "Game B"),
            variant("local:c", "Game C"),
        );
        assert!(source_art_step(
            &mut run,
            &mut downloads,
            &a,
            false,
            &cache,
            &mut download
        ));
        assert!(cache.has_source(&tall));
        assert!(!source_art_step(
            &mut run,
            &mut downloads,
            &b,
            false,
            &cache,
            &mut download
        ));
        let b_record = store.get("local:b").unwrap();
        assert_eq!(b_record.refused, ["cosq", "ardead"]);
        assert_eq!(b_record.checked_at, checked, "the date is kept");
        assert!(!store.due("local:b", now()));
        // Asked again: neither is fetched again.
        let before = downloads_seen.lock().unwrap().len();
        assert!(!source_art_step(
            &mut run,
            &mut downloads,
            &b,
            false,
            &cache,
            &mut download
        ));
        assert_eq!(downloads_seen.lock().unwrap().len(), before);
        // SteamGridDB: the best grid (14) is not portrait, refused; the next look takes 11.
        assert!(!source_art_step(
            &mut run,
            &mut downloads,
            &c,
            false,
            &cache,
            &mut download
        ));
        let art = store.art("local:c").unwrap();
        assert_eq!((art.grid, art.refused.clone()), (None, vec![14]));
        assert!(source_art_step(
            &mut run,
            &mut downloads,
            &c,
            false,
            &cache,
            &mut download
        ));
        assert_eq!(store.art("local:c").unwrap().grid.unwrap().id, 11);
        // A refusal survives a re-match of the same game.
        drop(run);
        let again = store.get("local:b").unwrap();
        assert_eq!(again.refused, ["cosq", "ardead"]);
    }

    #[tokio::test]
    async fn status_lists_sources_in_the_owners_order() {
        let (_dir, metadata) = metadata();
        let keyring = FakeKeyring::default();
        let ids = |status: Status| status.sources.iter().map(|s| s.id).collect::<Vec<_>>();
        assert_eq!(
            ids(metadata.status(&keyring).await),
            [STEAM_STORE, IGDB, STEAMGRIDDB, WIKIDATA]
        );
        assert_eq!(
            metadata.set_order(&[IGDB, STEAMGRIDDB]).await,
            Err("invalid-order")
        );
        assert_eq!(
            metadata.set_order(&[IGDB, IGDB, STEAMGRIDDB]).await,
            Err("invalid-order")
        );
        assert_eq!(
            metadata
                .set_order(&[STEAMGRIDDB, STEAM_STORE, IGDB, WIKIDATA])
                .await,
            Ok(true)
        );
        assert_eq!(
            metadata
                .set_order(&[STEAMGRIDDB, STEAM_STORE, IGDB, WIKIDATA])
                .await,
            Ok(false)
        );
        assert_eq!(
            ids(metadata.status(&keyring).await),
            [STEAMGRIDDB, STEAM_STORE, IGDB, WIKIDATA]
        );
        // The switches are kept beside the order.
        assert!(metadata.status(&keyring).await.sources[1].enabled);
    }

    /// Covers and banners are tried in the owner's order of the sources.
    #[test]
    fn source_images_follow_the_order() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (dir, metadata) = metadata();
        let keyring = Arc::new(FakeKeyring::default());
        runtime.block_on(with_keys(&metadata, &keyring));
        for id in [IGDB, STEAMGRIDDB] {
            runtime
                .block_on(metadata.set_enabled(&*keyring, id, true))
                .unwrap();
        }
        let store = identity::IdentityStore::load(identity::path(dir.path()));
        store.remember(
            "local:a",
            identity::Record::found(
                "igdb",
                1,
                1,
                identity::Info::default(),
                identity::ArtIds {
                    cover: Some("co1".into()),
                    background: Some("ar1".into()),
                },
                now(),
            ),
        );
        let chosen = |id, url: &str| {
            Some(identity::Chosen {
                id,
                url: url.into(),
            })
        };
        store.remember_art(
            "local:a",
            identity::SourceArt {
                game: Some(5),
                grid: chosen(1, "https://cdn2.steamgriddb.com/grid/1.png"),
                hero: chosen(2, "https://cdn2.steamgriddb.com/hero/2.png"),
                checked_at: now(),
                ..Default::default()
            },
        );
        let variant = igdb::Variant {
            id: "local:a".into(),
            name: "Game A".into(),
            platform: "pc".into(),
            store_ids: vec![],
            own_background: false,
        };
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let matching = metadata.matching_with(keyring.clone(), fixed(|_| Fetched::Failed));
        let urls = |list: Vec<(String, Fit)>| list.into_iter().map(|(u, _)| u).collect::<Vec<_>>();
        let (cover, background) = (
            igdb::image_url(igdb::COVER_SIZE, "co1"),
            igdb::image_url(igdb::BACKGROUND_SIZE, "ar1"),
        );
        let (grid, hero) = (
            "https://cdn2.steamgriddb.com/grid/1.png".to_owned(),
            "https://cdn2.steamgriddb.com/hero/2.png".to_owned(),
        );
        let wanted = matching
            .start(&store, &stop, 1)
            .unwrap()
            .wanted(&variant, true, true);
        // The Steam store's cover by name comes first by default.
        assert_eq!(wanted.cover_name_at, 0);
        assert_eq!(urls(wanted.cover), [cover.clone(), grid.clone()]);
        assert_eq!(urls(wanted.background), [background.clone(), hero.clone()]);
        runtime
            .block_on(metadata.set_order(&[STEAMGRIDDB, STEAM_STORE, IGDB, WIKIDATA]))
            .unwrap();
        let wanted = matching
            .start(&store, &stop, 1)
            .unwrap()
            .wanted(&variant, true, false);
        assert_eq!(wanted.cover_name_at, 1);
        assert_eq!(urls(wanted.cover), [grid, cover]);
        assert!(wanted.background.is_empty());
    }

    /// M5: a game looked up while it had its own cover asks for a grid on the next pass
    /// once it has none, without waiting 30 days.
    #[test]
    fn losing_its_own_cover_asks_for_a_grid_next_pass() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (dir, metadata) = metadata();
        let keyring = Arc::new(FakeKeyring::default());
        runtime.block_on(with_keys(&metadata, &keyring));
        runtime
            .block_on(metadata.set_enabled(&*keyring, STEAMGRIDDB, true))
            .unwrap();
        let asked = Arc::new(StdMutex::new(Vec::<String>::new()));
        let log = asked.clone();
        let fetch: Fetch = Arc::new(move |request: &Request| {
            log.lock().unwrap().push(request.url.to_owned());
            if request.url.contains("search/autocomplete/") {
                Fetched::Body(br#"{"data":[{"id":5,"name":"Game D"}]}"#.to_vec())
            } else {
                Fetched::Body(br#"{"data":[]}"#.to_vec())
            }
        });
        let store = identity::IdentityStore::load(identity::path(dir.path()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let matching = metadata.matching_with(keyring.clone(), fetch);
        let variant = igdb::Variant {
            id: "local:d".into(),
            name: "Game D".into(),
            platform: "pc".into(),
            store_ids: vec![],
            own_background: false,
        };
        let mut run = matching.start(&store, &stop, 1).unwrap();
        run.art_step(&variant, false, true);
        assert!(!asked.lock().unwrap().iter().any(|u| u.contains("/grids/")));
        drop(run);
        let mut run = matching.start(&store, &stop, 1).unwrap();
        run.art_step(&variant, true, true);
        let asked = asked.lock().unwrap();
        assert_eq!(asked.iter().filter(|u| u.contains("/grids/")).count(), 1);
        // The hero was asked once only: it is not due again.
        assert_eq!(asked.iter().filter(|u| u.contains("/heroes/")).count(), 1);
    }

    fn igdb_server(external: Fetched) -> Fetch {
        let reply = std::sync::Mutex::new(Some(external));
        let external = std::sync::Mutex::new(reply.lock().unwrap().take());
        Arc::new(move |request: &Request| {
            if request.url == TOKEN_URL {
                return Fetched::Body(br#"{"access_token":"tok","expires_in":5000000}"#.to_vec());
            }
            let body = request.body.unwrap_or_default();
            match request.url {
                "https://api.igdb.com/v4/external_game_sources" => {
                    Fetched::Body(br#"[{"id":1,"name":"Steam"}]"#.to_vec())
                }
                "https://api.igdb.com/v4/external_games" => external
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or(Fetched::Body(b"[]".to_vec())),
                _ if body.starts_with("search") => {
                    Fetched::Body(br#"[{"id":673,"name":"Doom","platforms":[6]}]"#.to_vec())
                }
                _ => Fetched::Body(br#"[{"id":673,"name":"Doom"}]"#.to_vec()),
            }
        })
    }

    /// I1: the pass reports its progress and how it ended, in memory, through status.
    #[test]
    fn status_reports_the_pass() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (dir, metadata) = metadata();
        let keyring = Arc::new(FakeKeyring::default());
        runtime.block_on(with_keys(&metadata, &keyring));
        let pass = |metadata: &Metadata| {
            serde_json::to_value(runtime.block_on(metadata.status(&*keyring))).unwrap()["pass"]
                .clone()
        };
        assert_eq!(pass(&metadata)["running"], false);
        assert!(pass(&metadata).get("ended").is_none());
        runtime
            .block_on(metadata.set_enabled(&*keyring, IGDB, true))
            .unwrap();
        let store = identity::IdentityStore::load(identity::path(dir.path()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let variants: Vec<igdb::Variant> = ["Doom", "Nothing Like It"]
            .iter()
            .map(|name| igdb::Variant {
                id: format!("local:{name}"),
                name: (*name).into(),
                platform: "pc".into(),
                store_ids: vec![],
                own_background: true,
            })
            .collect();
        let matching =
            metadata.matching_with(keyring.clone(), igdb_server(Fetched::Body(b"[]".to_vec())));
        let mut run = matching.start(&store, &stop, variants.len()).unwrap();
        run.step(&variants[0]);
        run.game_done(&variants[0]);
        let during = pass(&metadata);
        assert_eq!(
            (
                during["running"].clone(),
                during["done"].clone(),
                during["total"].clone()
            ),
            (true.into(), 1.into(), 2.into())
        );
        run.step(&variants[1]);
        run.game_done(&variants[1]);
        run.finish(&variants.iter().map(|v| v.id.clone()).collect());
        let done = pass(&metadata);
        assert_eq!(done["running"], false);
        assert_eq!(
            (done["done"].clone(), done["matched"].clone()),
            (2.into(), 1.into())
        );
        assert_eq!(done["art"], 0);
        assert_eq!(done["ended"], "complete");
        assert!(done["at"].as_u64().unwrap() > 0);
        // Rate limited.
        let limited: Fetch = Arc::new(|request: &Request| {
            if request.url == TOKEN_URL {
                Fetched::Body(br#"{"access_token":"tok","expires_in":5000000}"#.to_vec())
            } else {
                Fetched::Status(429)
            }
        });
        let fresh = identity::IdentityStore::load(dir.path().join("other.json"));
        metadata
            .matching_with(keyring.clone(), limited)
            .run(&fresh, &variants, &stop);
        assert_eq!(pass(&metadata)["ended"], "rate-limited");
        // A server error.
        let broken: Fetch = Arc::new(|request: &Request| {
            if request.url == TOKEN_URL {
                Fetched::Body(br#"{"access_token":"tok","expires_in":5000000}"#.to_vec())
            } else {
                Fetched::Status(503)
            }
        });
        metadata
            .matching_with(keyring.clone(), broken)
            .run(&fresh, &variants, &stop);
        assert_eq!(pass(&metadata)["ended"], "source-error");
        // Stopped.
        let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let matching =
            metadata.matching_with(keyring.clone(), igdb_server(Fetched::Body(b"[]".to_vec())));
        let run = matching.start(&fresh, &stopped, 2).unwrap();
        stopped.store(true, std::sync::atomic::Ordering::SeqCst);
        run.finish(&Default::default());
        assert_eq!(pass(&metadata)["ended"], "stopped");
        // The keyring cannot be read: nothing runs, and the pass says why.
        let locked: Arc<dyn Keyring> = Arc::new(FakeKeyring::locked());
        let never: Fetch = Arc::new(|_: &Request| panic!("no request without keys"));
        assert!(
            metadata
                .matching_with(locked, never)
                .start(&fresh, &stop, 2)
                .is_none()
        );
        assert_eq!(pass(&metadata)["ended"], "keyring");
        assert_eq!(pass(&metadata)["running"], false);
    }

    /// I3: matches are written every 10 games, not only when the pass ends.
    #[test]
    fn matches_are_saved_as_they_come() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (dir, metadata) = metadata();
        let keyring = Arc::new(FakeKeyring::default());
        runtime.block_on(with_keys(&metadata, &keyring));
        runtime
            .block_on(metadata.set_enabled(&*keyring, IGDB, true))
            .unwrap();
        let file = identity::path(dir.path());
        let store = identity::IdentityStore::load(file.clone());
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let matching =
            metadata.matching_with(keyring.clone(), igdb_server(Fetched::Body(b"[]".to_vec())));
        let mut run = matching.start(&store, &stop, 12).unwrap();
        for i in 0..12 {
            let variant = igdb::Variant {
                id: format!("local:{i}"),
                name: "Doom".into(),
                platform: "pc".into(),
                store_ids: vec![],
                own_background: true,
            };
            run.step(&variant);
            run.game_done(&variant);
            let saved = identity::IdentityStore::load(file.clone());
            let on_disk = (0..=i)
                .filter(|n| saved.get(&format!("local:{n}")).is_some())
                .count();
            assert_eq!(on_disk, if i >= 9 { 10 } else { 0 }, "after game {i}");
        }
        drop(run);
    }

    /// I2: "Connected" means the matching lookups are accepted: after the token, the
    /// external sources and the external game of Steam app 620, as matching asks for it.
    #[test]
    fn the_test_checks_a_real_lookup() {
        let mut keys = BTreeMap::new();
        keys.insert("client_id", CLIENT.to_owned());
        keys.insert("client_secret", SECRET.to_owned());
        let log = StdMutex::new(Vec::new());
        let seen = &log;
        let answer = |external: Fetched| {
            let external = StdMutex::new(Some(external));
            move |request: &Request| {
                seen.lock()
                    .unwrap()
                    .push((request.url.to_owned(), request.body.map(str::to_owned)));
                match request.url {
                    TOKEN_URL => {
                        Fetched::Body(br#"{"access_token":"tok","expires_in":5000000}"#.to_vec())
                    }
                    "https://api.igdb.com/v4/external_game_sources" => Fetched::Body(
                        br#"[{"id":1,"name":"Steam"},{"id":26,"name":"Epic Games Store"}]"#
                            .to_vec(),
                    ),
                    _ => external.lock().unwrap().take().unwrap(),
                }
            }
        };
        let reply = try_source(
            IGDB,
            &keys,
            &Tokens::default(),
            &answer(Fetched::Body(br#"[{"id":1,"game":72}]"#.to_vec())),
        );
        assert_eq!(
            reply,
            TestReply {
                ok: true,
                message: CONNECTED
            }
        );
        let calls = seen.lock().unwrap().clone();
        assert_eq!(calls.len(), 3);
        assert_eq!(
            calls[1],
            (
                "https://api.igdb.com/v4/external_game_sources".to_owned(),
                Some("fields name; limit 100;".to_owned())
            )
        );
        assert_eq!(calls[2].0, "https://api.igdb.com/v4/external_games");
        assert_eq!(
            calls[2].1.as_deref(),
            Some(igdb::store_id_body(1, "620").as_str())
        );
        // A query the API refuses is not "Connected".
        let reply = try_source(
            IGDB,
            &keys,
            &Tokens::default(),
            &answer(Fetched::Status(400)),
        );
        assert_eq!(reply, fail(NO_ANSWER));
    }

    #[test]
    fn attributes_name_source_and_field() {
        assert_eq!(
            attributes(IGDB, "client_secret"),
            ["app", "mygs", "metadata", "igdb", "field", "client_secret"]
        );
    }
}
