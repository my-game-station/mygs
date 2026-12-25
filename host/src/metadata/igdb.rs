//! IGDB: a game by store id or exact name, the original it belongs to (editions, ports and
//! remasters share one root), and its information. Requests go through the injected fetch,
//! at most 4 a second, one at a time, from the background worker only.
use super::identity::{ArtIds, IdentityStore, Info, Record};
use super::{Fetch, IGDB, TOKEN_URL, token_request_body};
use crate::host_library::files::{Fetched, Request};
use crate::host_library::name_key;
use mygs_store_contract::{Identity, canonical_platform};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const API: &str = "https://api.igdb.com/v4/";
const API_HOST: &str = "api.igdb.com";
const TOKEN_HOST: &str = "id.twitch.tv";
const REPLY_LIMIT: u64 = 512 * 1024;
/// IGDB allows 4 requests a second.
const SPACING: Duration = Duration::from_millis(250);
/// A token this close to its expiry is renewed first.
const TOKEN_MARGIN: Duration = Duration::from_secs(60);
/// The longest name sent to the search.
const NAME_LIMIT: usize = 200;
/// Steps from a game to its root.
const ROOT_STEPS: usize = 4;
/// Consecutive transient failures after which matching ends for the pass.
const FAILURE_LIMIT: u32 = 3;

/// The external source of Steam app ids, by its IGDB name.
pub(crate) const STEAM: &str = "Steam";

/// The IGDB external game source of each id scheme (STANDARD.md, game ids), by the name
/// IGDB's `external_game_sources` lists. Compared without case or punctuation, so
/// "Itch.io" and "itch_io" are one. `ps5-title`, `ps4-title` and `rom-sha1` have none:
/// IGDB's PlayStation Store source lists store product ids, not title ids.
/// IGDB's Epic uids are reported to be store offer ids, not the catalog item ids MyGS sends,
/// so an `epic-catalog` lookup may miss and fall through to the title (not checked live).
const SCHEME_SOURCES: &[(&str, &str)] = &[
    ("steam-app", STEAM),
    ("gog-product", "GOG"),
    ("epic-catalog", "Epic Games Store"),
    ("amazon-adg", "Amazon ADG"),
    ("itch", "Itch.io"),
];

/// How IGDB finds a game by one id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lookup {
    /// `external_games` in this source.
    Source(&'static str),
    /// The value is an IGDB game id.
    Game,
}

/// How IGDB finds a game by an id of `scheme`; `None`: the scheme does not drive matching.
pub(crate) fn lookup(scheme: &str) -> Option<Lookup> {
    if scheme == "igdb" {
        return Some(Lookup::Game);
    }
    SCHEME_SOURCES
        .iter()
        .find(|(s, _)| *s == scheme)
        .map(|(_, source)| Lookup::Source(source))
}

/// A source name without case or punctuation.
fn source_key(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// The Steam app id as a game id.
pub(crate) fn steam_id(app: &str) -> Identity {
    Identity {
        scheme: "steam-app".into(),
        value: app.into(),
    }
}

/// Why a request gave no answer to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The keys were refused (after one token refresh): IGDB stops for this pass.
    Refused,
    /// A network error or a timeout: counts toward the back-off.
    Transient,
    /// 5xx: matching ends for this pass.
    Halt,
    /// 429: matching ends for this pass.
    RateLimited,
    /// Another status or a reply that cannot be read: nothing is stored.
    Unusable,
    /// The pass was asked to stop.
    Stopped,
}

/// The variant's platform, as IGDB platform ids for the name search. Empty: unknown
/// (the search then needs the exact name and a single result). Ids from IGDB's platform
/// list (`/v4/platforms`).
pub(crate) fn platforms_for(platform: &str) -> &'static [u64] {
    let squeezed: String = platform
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '_'))
        .collect();
    let name = if squeezed.eq_ignore_ascii_case("native") {
        Some("pc")
    } else {
        canonical_platform(&squeezed)
    };
    match name.unwrap_or_default() {
        "pc" | "windows" | "linux" => &[6, 3],
        "macos" => &[14, 6, 3],
        "ps1" => &[7],
        "ps2" => &[8],
        "ps3" => &[9],
        "ps4" => &[48],
        "ps5" => &[167],
        "psp" => &[38],
        "vita" => &[46],
        "xbox" => &[11],
        "xbox360" => &[12],
        "xboxone" => &[49],
        "xboxseries" => &[169],
        "nes" => &[18],
        "snes" => &[19],
        "n64" => &[4],
        "gamecube" => &[21],
        "wii" => &[5],
        "wiiu" => &[41],
        "switch" => &[130],
        "switch2" => &[508],
        "gb" => &[33],
        "gbc" => &[22],
        "gba" => &[24],
        "nds" => &[20],
        "3ds" => &[37],
        "genesis" => &[29],
        "mastersystem" => &[64],
        "saturn" => &[32],
        "dreamcast" => &[23],
        "gamegear" => &[35],
        "segacd" => &[78],
        "32x" => &[30],
        "atari2600" => &[59],
        "arcade" => &[52],
        "tg16" => &[86],
        "neogeo" => &[80, 79],
        _ => &[],
    }
}

/// An Apicalypse string: backslashes and quotes escaped, control characters as spaces.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The name as searched: without trademark signs, trimmed. `None` when empty or over
/// `NAME_LIMIT` characters.
fn search_name(name: &str) -> Option<String> {
    let cleaned: String = name
        .chars()
        .filter(|c| !matches!(c, '™' | '®' | '©'))
        .collect();
    let cleaned = cleaned.trim();
    (!cleaned.is_empty() && cleaned.chars().count() <= NAME_LIMIT).then(|| cleaned.to_owned())
}

/// The `/games` search body for `name` on `platforms`.
pub(crate) fn search_body(name: &str, platforms: &[u64]) -> Option<String> {
    let name = search_name(name)?;
    let filter = if platforms.is_empty() {
        String::new()
    } else {
        let ids: Vec<String> = platforms.iter().map(u64::to_string).collect();
        format!(" where platforms = ({});", ids.join(","))
    };
    Some(format!(
        "search {}; fields name,platforms,first_release_date,version_parent,game_type.type;{filter} limit 20;",
        quoted(&name)
    ))
}

/// The calendar year of a Unix time (UTC).
fn year_of(seconds: i64) -> i32 {
    // Howard Hinnant's civil_from_days.
    let z = seconds.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2)) as i32
}

fn id_of(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value["id"].as_u64())
}

/// A DLC, bundle or pack is never the game itself.
fn a_game(game: &Value) -> bool {
    !game["game_type"]["type"].as_str().is_some_and(|kind| {
        matches!(
            kind.to_ascii_lowercase().as_str(),
            "dlc" | "bundle" | "pack"
        )
    })
}

/// An image id as IGDB writes them (letters and digits only).
fn image_id(value: &Value) -> Option<String> {
    value["image_id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        .map(str::to_owned)
}

/// One game a search by name found, for the owner to choose from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub id: u64,
    pub name: String,
    pub year: Option<i32>,
    pub platforms: Vec<String>,
    /// The cover's image id.
    pub cover: Option<String>,
    /// Other names the game is known by.
    pub alternatives: Vec<String>,
}

/// The fields of a candidate in a search.
const CANDIDATE_FIELDS: &str =
    "name,first_release_date,platforms.name,cover.image_id,game_type.type,alternative_names.name";

fn names(list: &Value) -> Vec<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["name"].as_str().map(str::to_owned))
        .collect()
}

/// The Twitch token of the owner's keys, shared by the matching client and the Test, so
/// neither asks for a new one while it is valid (an application may hold only 25).
#[derive(Default)]
pub(crate) struct Tokens(std::sync::Mutex<Option<CachedToken>>);

struct CachedToken {
    client_id: String,
    client_secret: String,
    token: String,
    expires: Instant,
}

impl Tokens {
    fn slot(&self) -> std::sync::MutexGuard<'_, Option<CachedToken>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The cached token of these keys, unless it expires within `TOKEN_MARGIN`.
    pub(crate) fn valid(&self, client_id: &str, client_secret: &str) -> Option<String> {
        self.slot()
            .as_ref()
            .filter(|cached| {
                cached.client_id == client_id
                    && cached.client_secret == client_secret
                    && Instant::now() + TOKEN_MARGIN < cached.expires
            })
            .map(|cached| cached.token.clone())
    }

    /// The token was refused: the next request asks for a new one.
    pub(crate) fn forget(&self) {
        *self.slot() = None;
    }

    /// The cached token, else a new one through `send` (which is kept). One request at a
    /// time: a caller arriving meanwhile waits and takes the new token.
    pub(crate) fn get(
        &self,
        client_id: &str,
        client_secret: &str,
        send: impl FnOnce(&Request) -> Result<Fetched, Failure>,
    ) -> Result<String, Failure> {
        let mut slot = self.slot();
        if let Some(cached) = slot.as_ref().filter(|cached| {
            cached.client_id == client_id
                && cached.client_secret == client_secret
                && Instant::now() + TOKEN_MARGIN < cached.expires
        }) {
            return Ok(cached.token.clone());
        }
        let body = token_request_body(client_id, client_secret);
        let fetched = send(&Request {
            method: "POST",
            url: TOKEN_URL,
            allowed: &[TOKEN_HOST],
            headers: &[("Content-Type", "application/x-www-form-urlencoded")],
            body: Some(&body),
            limit: 64 * 1024,
        })?;
        let bytes = match fetched {
            Fetched::Body(bytes) => bytes,
            // Twitch answers a wrong client 400 or 403, a wrong secret 401 or 403.
            Fetched::Status(400 | 401 | 403) => return Err(Failure::Refused),
            other => return Err(failure(&other)),
        };
        let reply: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Unusable)?;
        let token = reply["access_token"]
            .as_str()
            .filter(|token| super::valid_key(token))
            .ok_or(Failure::Unusable)?
            .to_owned();
        let lasts = Duration::from_secs(reply["expires_in"].as_u64().unwrap_or(3600));
        *slot = Some(CachedToken {
            client_id: client_id.to_owned(),
            client_secret: client_secret.to_owned(),
            token: token.clone(),
            expires: Instant::now() + lasts,
        });
        Ok(token)
    }
}

/// An IGDB client with the owner's keys. The token (in `tokens`) and the external source
/// ids are kept for the life of the process.
pub(crate) struct Igdb {
    fetch: Fetch,
    client_id: String,
    client_secret: String,
    tokens: Arc<Tokens>,
    sources: Option<BTreeMap<String, u64>>,
    /// Source names asked for that IGDB does not list, logged once a pass.
    missing: BTreeSet<String>,
    refused: bool,
    spacing: Duration,
    last: Option<Instant>,
    stop: Arc<AtomicBool>,
}

impl Igdb {
    pub(crate) fn new(
        fetch: Fetch,
        tokens: Arc<Tokens>,
        client_id: &str,
        client_secret: &str,
    ) -> Self {
        Self {
            fetch,
            client_id: client_id.to_owned(),
            client_secret: client_secret.to_owned(),
            tokens,
            sources: None,
            missing: BTreeSet::new(),
            refused: false,
            spacing: SPACING,
            last: None,
            stop: Arc::default(),
        }
    }

    pub(crate) fn same_keys(&self, client_id: &str, client_secret: &str) -> bool {
        self.client_id == client_id && self.client_secret == client_secret
    }

    /// A new pass: a refusal from the last one is tried again once.
    pub(crate) fn begin_pass(&mut self, stop: Arc<AtomicBool>) {
        self.refused = false;
        self.missing.clear();
        self.stop = stop;
    }

    /// No wait between requests (tests).
    #[cfg(test)]
    pub(crate) fn unthrottled(mut self) -> Self {
        self.spacing = Duration::ZERO;
        self
    }

    /// One request, after the throttle and the stop check.
    fn send(&mut self, request: &Request) -> Result<Fetched, Failure> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(Failure::Stopped);
        }
        if let Some(last) = self.last {
            let wait = self.spacing.saturating_sub(last.elapsed());
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
        }
        let fetched = (self.fetch)(request);
        self.last = Some(Instant::now());
        Ok(fetched)
    }

    fn token(&mut self) -> Result<String, Failure> {
        let tokens = self.tokens.clone();
        let (id, secret) = (self.client_id.clone(), self.client_secret.clone());
        let token = tokens.get(&id, &secret, |request| self.send(request));
        if token == Err(Failure::Refused) {
            self.refused = true;
        }
        token
    }

    /// `POST /v4/<endpoint>` with `body`; the reply's array. A refused token is renewed
    /// once; refused again, IGDB stops for the pass.
    fn query(&mut self, endpoint: &str, body: &str) -> Result<Vec<Value>, Failure> {
        if self.refused {
            return Err(Failure::Refused);
        }
        let url = format!("{API}{endpoint}");
        for attempt in 0..2 {
            let bearer = format!("Bearer {}", self.token()?);
            let client_id = self.client_id.clone();
            let fetched = self.send(&Request {
                method: "POST",
                url: &url,
                allowed: &[API_HOST],
                headers: &[
                    ("Client-ID", &client_id),
                    ("Authorization", &bearer),
                    ("Accept", "application/json"),
                ],
                body: Some(body),
                limit: REPLY_LIMIT,
            })?;
            match fetched {
                Fetched::Body(bytes) => {
                    let reply = serde_json::from_slice::<Value>(&bytes)
                        .ok()
                        .and_then(|reply| reply.as_array().cloned());
                    if reply.is_none() {
                        log(&format!("IGDB {endpoint}: unreadable reply"));
                    }
                    return reply.ok_or(Failure::Unusable);
                }
                Fetched::Status(401 | 403) if attempt == 0 => self.tokens.forget(),
                Fetched::Status(401 | 403) => {
                    self.tokens.forget();
                    self.refused = true;
                    return Err(Failure::Refused);
                }
                other => {
                    if let Fetched::Status(status) = other {
                        log(&format!("IGDB {endpoint}: HTTP {status}"));
                    }
                    return Err(failure(&other));
                }
            }
        }
        unreachable!("the second attempt always returns")
    }

    /// The external game sources by name, read once.
    pub(crate) fn external_sources(&mut self) -> Result<&BTreeMap<String, u64>, Failure> {
        if self.sources.is_none() {
            let reply = self.query("external_game_sources", "fields name; limit 100;")?;
            let map = reply
                .iter()
                .filter_map(|source| Some((source["name"].as_str()?.to_owned(), id_of(source)?)))
                .collect();
            self.sources = Some(map);
        }
        Ok(self.sources.get_or_insert_default())
    }

    /// The IGDB game of a store's id (`uid`) in the external source named `source`.
    pub(crate) fn by_store_id(&mut self, source: &str, uid: &str) -> Result<Option<u64>, Failure> {
        if uid.is_empty() || uid.len() > NAME_LIMIT {
            return Ok(None);
        }
        let key = source_key(source);
        let found = self
            .external_sources()?
            .iter()
            .find(|(name, _)| source_key(name) == key)
            .map(|(_, id)| *id);
        let Some(id) = found else {
            if self.missing.insert(source.to_owned()) {
                log(&format!(
                    "IGDB lists no external game source {source:?}: its ids are not matched"
                ));
            }
            return Ok(None);
        };
        let rows = self.query("external_games", &store_id_body(id, uid))?;
        // One store id can list the game and a bundle, pack or edition of it: the main
        // game first, then any game that is not a bundle, pack or DLC, then any.
        let rank = |row: &Value| {
            let game = &row["game"];
            let kind = game["game_type"]["type"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let bundle = matches!(kind.as_str(), "bundle" | "pack" | "dlc");
            match (bundle, game["version_parent"].is_null()) {
                (false, true) => 0,
                (false, false) => 1,
                (true, _) => 2,
            }
        };
        Ok(rows
            .iter()
            .filter_map(|row| Some((rank(row), id_of(&row["game"])?)))
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, game)| game))
    }

    /// The game whose name is exactly `name` (by `name_key`) on one of `platforms`: one
    /// that is not an edition of another is preferred; two left is no match. With no
    /// platforms, only a single exact result matches.
    pub(crate) fn search(&mut self, name: &str, platforms: &[u64]) -> Result<Option<u64>, Failure> {
        let key = name_key(name);
        let Some(body) = search_body(name, platforms).filter(|_| !key.is_empty()) else {
            return Ok(None);
        };
        let reply = self.query("games", &body)?;
        let on_platform = |game: &&Value| {
            platforms.is_empty()
                || game["platforms"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(id_of)
                    .any(|id| platforms.contains(&id))
        };
        let exact: Vec<&Value> = reply
            .iter()
            .filter(|game| game["name"].as_str().is_some_and(|n| name_key(n) == key))
            .filter(on_platform)
            .filter(|game| a_game(game))
            .collect();
        let pool = if platforms.is_empty() {
            exact
        } else {
            let mains: Vec<&Value> = exact
                .iter()
                .copied()
                .filter(|game| game["version_parent"].is_null())
                .collect();
            if mains.is_empty() { exact } else { mains }
        };
        Ok(match pool.as_slice() {
            [one] => id_of(one),
            _ => None,
        })
    }

    /// Every game the search finds for `name`, on any platform and of any name, in IGDB's
    /// order (Identify). DLC, bundles and packs are left out.
    pub(crate) fn candidates(&mut self, name: &str) -> Result<Vec<Candidate>, Failure> {
        let Some(name) = search_name(name) else {
            return Ok(Vec::new());
        };
        self.listed(&format!(
            "search {}; fields {CANDIDATE_FIELDS}; limit 50;",
            quoted(&name)
        ))
    }

    /// The games whose name or an alternative name contains `part` (any case): what a
    /// fuzzy search adds to IGDB's own.
    pub(crate) fn candidates_containing(&mut self, part: &str) -> Result<Vec<Candidate>, Failure> {
        let Some(part) = search_name(part) else {
            return Ok(Vec::new());
        };
        let part = quoted(&part);
        self.listed(&format!(
            "fields {CANDIDATE_FIELDS}; where name ~ *{part}* | alternative_names.name ~ *{part}*; limit 50;"
        ))
    }

    fn listed(&mut self, body: &str) -> Result<Vec<Candidate>, Failure> {
        let reply = self.query("games", body)?;
        Ok(reply
            .iter()
            .filter(|game| a_game(game))
            .filter_map(|game| {
                Some(Candidate {
                    id: id_of(game)?,
                    name: game["name"].as_str()?.to_owned(),
                    year: game["first_release_date"].as_i64().map(year_of),
                    platforms: names(&game["platforms"]),
                    cover: image_id(&game["cover"]),
                    alternatives: names(&game["alternative_names"]),
                })
            })
            .collect())
    }

    fn one(&mut self, body: &str) -> Result<Option<Value>, Failure> {
        Ok(self.query("games", body)?.into_iter().next())
    }

    /// The original `id` belongs to: an edition's main game, an expanded game's or port's
    /// parent, a remake's, remaster's or port's original (only when exactly one game lists
    /// it: a collection remaster joins none of its games). Never a sequel or a DLC's base.
    /// At most `ROOT_STEPS` steps; a cycle stops where it closes, so A -> B -> A gives B
    /// from A and A from B. That fails safe: the two do not merge.
    pub(crate) fn root(&mut self, id: u64) -> Result<u64, Failure> {
        let mut current = id;
        let mut seen = BTreeSet::from([id]);
        for _ in 0..ROOT_STEPS {
            let Some(game) = self.one(&format!(
                "fields version_parent,parent_game,game_type.type; where id = {current}; limit 1;"
            ))?
            else {
                break;
            };
            let kind = game["game_type"]["type"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let next = if let Some(parent) = game["version_parent"].as_u64() {
                Some(parent)
            } else if let Some(parent) = game["parent_game"]
                .as_u64()
                .filter(|_| matches!(kind.as_str(), "expanded game" | "port"))
            {
                Some(parent)
            } else if matches!(kind.as_str(), "remake" | "remaster" | "port") {
                let originals = self.query(
                    "games",
                    &format!(
                        "fields id; where remakes = ({current}) | remasters = ({current}) | ports = ({current}); limit 2;"
                    ),
                )?;
                match originals.as_slice() {
                    [one] => id_of(one),
                    _ => None,
                }
            } else {
                None
            };
            match next {
                Some(next) if seen.insert(next) => current = next,
                _ => break,
            }
        }
        Ok(current)
    }

    /// The slugs of the games `ids`, by id: one query per `SLUG_BATCH` ids.
    pub(crate) fn slugs(&mut self, ids: &[u64]) -> Result<BTreeMap<u64, String>, Failure> {
        let mut found = BTreeMap::new();
        for chunk in ids.chunks(SLUG_BATCH) {
            let list: Vec<String> = chunk.iter().map(u64::to_string).collect();
            let body = format!(
                "fields slug; where id = ({}); limit {SLUG_BATCH};",
                list.join(",")
            );
            for game in self.query("games", &body)? {
                if let (Some(id), Some(slug)) = (game["id"].as_u64(), game["slug"].as_str()) {
                    found.insert(id, slug.to_owned());
                }
            }
        }
        Ok(found)
    }

    /// The ids of `id`'s screenshots.
    pub(crate) fn screenshots(&mut self, id: u64) -> Result<Vec<String>, Failure> {
        let game = self.one(&format!(
            "fields screenshots.image_id; where id = {id}; limit 1;"
        ))?;
        let shots = game.unwrap_or_default()["screenshots"].take();
        let shots = shots.as_array().into_iter().flatten();
        Ok(shots.filter_map(image_id).collect())
    }

    /// What IGDB says about `id`, its cover id and its artwork ids.
    pub(crate) fn details(&mut self, id: u64) -> Result<Option<Details>, Failure> {
        let Some(game) = self.one(&format!(
            "fields name,slug,summary,first_release_date,genres.name,platforms.name,cover.image_id,artworks.image_id; where id = {id}; limit 1;"
        ))?
        else {
            return Ok(None);
        };
        let Some(name) = game["name"].as_str() else {
            return Ok(None);
        };
        let info = Info {
            name: name.to_owned(),
            summary: game["summary"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned),
            year: game["first_release_date"].as_i64().map(year_of),
            genres: names(&game["genres"]),
            platforms: names(&game["platforms"]),
            slug: game["slug"].as_str().map(str::to_owned),
        };
        let artworks = game["artworks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(image_id)
            .collect();
        Ok(Some((info, image_id(&game["cover"]), artworks)))
    }
}

fn failure(fetched: &Fetched) -> Failure {
    match fetched {
        Fetched::Failed => Failure::Transient,
        Fetched::Status(429) => Failure::RateLimited,
        Fetched::Status(500..=599) => Failure::Halt,
        _ => Failure::Unusable,
    }
}

/// Games in one slug query, at most (IGDB's largest `limit`).
pub(crate) const SLUG_BATCH: usize = 500;

/// A game's information, cover image id and artwork image ids.
pub(crate) type Details = (Info, Option<String>, Vec<String>);

/// The `external_games` lookup of one store id, as matching and the Test send it.
pub(crate) fn store_id_body(source: u64, uid: &str) -> String {
    format!(
        "fields game,game.game_type.type,game.version_parent; where external_game_source = {source} & uid = {}; limit 10;",
        quoted(uid)
    )
}

/// IGDB's image sizes: the cover (cropped by the tile) and the background.
pub(crate) const COVER_SIZE: &str = "t_cover_big_2x";
pub(crate) const BACKGROUND_SIZE: &str = "t_1080p";

/// An IGDB image's URL (`images.igdb.com`, on the art allow-list).
pub(crate) fn image_url(size: &str, image_id: &str) -> String {
    format!("https://images.igdb.com/igdb/image/upload/{size}/{image_id}.jpg")
}

/// One library variant to match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Variant {
    /// The library game id (the store's key).
    pub id: String,
    pub name: String,
    /// "pc", "ps5", an extension's platform.
    pub platform: String,
    /// The game's ids in the order its source sent them (a Steam game's app id).
    pub store_ids: Vec<Identity>,
    /// The game has a background of its own (a source's hero is not needed).
    pub own_background: bool,
}

impl Variant {
    /// What the game is matched by (title, platform, ids), as a fingerprint: a record
    /// found with other inputs is due again.
    pub(crate) fn inputs(&self) -> String {
        let platform = canonical_platform(self.platform.trim())
            .map(str::to_owned)
            .unwrap_or_else(|| self.platform.trim().to_ascii_lowercase());
        let mut text = format!("{}\n{platform}", name_key(&self.name));
        for id in &self.store_ids {
            text.push_str(&format!("\n{}:{}", id.scheme, id.value));
        }
        mygs_library::sha256_hex(&text)
    }
}

/// Match one variant: each id in the order sent (a store id through IGDB's external games,
/// an `igdb` id directly), then the exact name on its platform. A game found by a store id
/// or the name whose details cannot be read is left (nothing stored); an `igdb` id IGDB
/// does not know is skipped.
pub(crate) fn match_variant(
    igdb: &mut Igdb,
    variant: &Variant,
    previous: Option<&Record>,
    now: u64,
) -> Result<Record, Failure> {
    let mut found = None;
    for id in &variant.store_ids {
        let (game, direct) = match lookup(&id.scheme) {
            Some(Lookup::Source(source)) => (igdb.by_store_id(source, &id.value)?, false),
            Some(Lookup::Game) => (id.value.parse::<u64>().ok().filter(|g| *g != 0), true),
            None => (None, false),
        };
        let Some(game) = game else { continue };
        match igdb.details(game)? {
            Some(details) => {
                found = Some((game, details));
                break;
            }
            None if direct => continue,
            None => return Err(Failure::Unusable),
        }
    }
    if found.is_none()
        && let Some(game) = igdb.search(&variant.name, platforms_for(&variant.platform))?
    {
        found = Some((game, igdb.details(game)?.ok_or(Failure::Unusable)?));
    }
    let Some((game, (info, cover, artworks))) = found else {
        let mut record = Record::missed(IGDB, now);
        record.inputs = Some(variant.inputs());
        return Ok(record);
    };
    let root = igdb.root(game)?;
    // Images refused before stay refused for the same game; the artwork chosen before
    // stays while the game still has it and it is not refused.
    let same = previous.filter(|previous| previous.game == Some(game));
    let refused = same
        .map(|previous| previous.refused.clone())
        .unwrap_or_default();
    let usable = |id: &String| !refused.contains(id);
    let kept = same
        .and_then(|previous| previous.art.background.clone())
        .filter(|id| artworks.contains(id) && usable(id));
    let art = ArtIds {
        cover,
        background: kept.or_else(|| artworks.into_iter().find(usable)),
    };
    let mut record = Record::found(IGDB, game, root, info, art, now);
    record.refused = refused;
    record.inputs = Some(variant.inputs());
    Ok(record)
}

/// One pass of matching, a variant at a time: found records go to the store's memory at
/// once and to its file when the pass ends. Ends on stop, a refused key, 429 or 5xx, or
/// `FAILURE_LIMIT` failures in a row (network errors, other statuses, unreadable
/// replies). Nothing is stored for a failure.
#[derive(Default)]
pub(crate) struct PassState {
    failures: u32,
    ended: bool,
    /// Why the source ended early: "rate-limited" or "source-error".
    reason: Option<&'static str>,
}

impl PassState {
    pub(crate) fn ended(&self) -> bool {
        self.ended
    }

    /// Why the source ended early, if it did for a reason other than a stop.
    pub(crate) fn reason(&self) -> Option<&'static str> {
        self.reason
    }

    fn end(&mut self, reason: &'static str) {
        self.ended = true;
        self.reason.get_or_insert(reason);
    }

    /// Count one source result: the value on success; `true` when the key was refused
    /// (the pass then ends for that source).
    pub(crate) fn settle<T>(&mut self, result: Result<T, Failure>) -> (Option<T>, bool) {
        match result {
            Ok(value) => {
                self.failures = 0;
                return (Some(value), false);
            }
            Err(Failure::Refused) => {
                self.end("source-error");
                return (None, true);
            }
            Err(Failure::Transient | Failure::Unusable) => {
                self.failures += 1;
                if self.failures >= FAILURE_LIMIT {
                    self.end("source-error");
                }
            }
            Err(Failure::RateLimited) => self.end("rate-limited"),
            Err(Failure::Halt) => self.end("source-error"),
            Err(Failure::Stopped) => self.ended = true,
        }
        (None, false)
    }

    /// Match `variant` when it is due: `(refused, matched)`, `refused` when the key was
    /// refused at this step (the pass then ends), `matched` when a game was found.
    pub(crate) fn step(
        &mut self,
        igdb: &mut Igdb,
        store: &IdentityStore,
        variant: &Variant,
        now: u64,
    ) -> (bool, bool) {
        if self.ended || igdb.stop.load(Ordering::Relaxed) {
            self.ended = true;
            return (false, false);
        }
        if variant.name.trim().is_empty() || !store.due_with(&variant.id, now, &variant.inputs()) {
            return (false, false);
        }
        let previous = store.get(&variant.id);
        let (record, refused) = self.settle(match_variant(igdb, variant, previous.as_ref(), now));
        let matched = record.as_ref().is_some_and(|record| !record.miss);
        // The owner may have set the game by hand while the requests ran: that record stays.
        let kept = record.is_some_and(|record| store.remember_auto(&variant.id, record));
        (refused, matched && kept)
    }
}

/// Write the pass's records once, forgetting games gone from the library long enough.
pub(crate) fn finish_pass(store: &IdentityStore, present: &BTreeSet<String>, now: u64) {
    if let Err(e) = store.save(present, now) {
        log(&format!("game identity: {e}"));
    }
}

fn log(message: &str) {
    mygs_library::log::line("host", &format!("myhost: {message}"));
}

/// A whole pass over `variants` (`refused` is told at most once).
#[cfg(test)]
pub(crate) fn match_pass(
    igdb: &mut Igdb,
    store: &IdentityStore,
    variants: &[Variant],
    now: impl Fn() -> u64,
    refused: impl FnOnce(),
) {
    let mut state = PassState::default();
    let mut refused = Some(refused);
    for variant in variants {
        if state.step(igdb, store, variant, now()).0
            && let Some(refused) = refused.take()
        {
            refused();
        }
    }
    let present = variants.iter().map(|v| v.id.clone()).collect();
    finish_pass(store, &present, now());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const EPIC: &str = "Epic Games Store";

    const TOKEN: &str = r#"{"access_token":"tok123","expires_in":5587808,"token_type":"bearer"}"#;
    const SOURCES: &str = include_str!("fixtures/igdb/external_game_sources.json");
    const PORTAL_2: &str = include_str!("fixtures/igdb/external_games_steam_620.json");
    const SEARCH_DOOM: &str = include_str!("fixtures/igdb/search_doom.json");
    const SEARCH_ASTRO: &str = include_str!("fixtures/igdb/search_astro_bot.json");
    const DETAILS_72: &str = include_str!("fixtures/igdb/details_72.json");
    const ROOTS: &str = include_str!("fixtures/igdb/root_games.json");

    type Log = Arc<Mutex<Vec<(String, String)>>>;

    /// A fake IGDB: the token endpoint answers `TOKEN`; each API request answers the first
    /// route whose endpoint matches and whose text appears in the body.
    fn server(routes: Vec<(&'static str, &'static str, Fetched)>) -> (Fetch, Log) {
        let log: Log = Arc::default();
        let seen = log.clone();
        let fetch: Fetch = Arc::new(move |request: &Request| {
            let body = request.body.unwrap_or_default().to_owned();
            seen.lock()
                .unwrap()
                .push((request.url.to_owned(), body.clone()));
            if request.url == TOKEN_URL {
                assert_eq!(request.allowed, [TOKEN_HOST]);
                return Fetched::Body(TOKEN.as_bytes().to_vec());
            }
            assert_eq!(request.allowed, [API_HOST]);
            assert!(
                request
                    .headers
                    .contains(&("Authorization", "Bearer tok123"))
            );
            assert!(request.headers.contains(&("Client-ID", "client")));
            let endpoint = request.url.strip_prefix(API).unwrap();
            routes
                .iter()
                .find(|(e, text, _)| *e == endpoint && body.contains(text))
                .map(|(_, _, answer)| answer.clone())
                .unwrap_or_else(|| Fetched::Body(b"[]".to_vec()))
        });
        (fetch, log)
    }

    fn body(text: &str) -> Fetched {
        Fetched::Body(text.as_bytes().to_vec())
    }

    fn igdb(fetch: Fetch) -> Igdb {
        Igdb::new(fetch, Arc::default(), "client", "secret").unthrottled()
    }

    fn api_bodies(log: &Log, endpoint: &str) -> Vec<String> {
        log.lock()
            .unwrap()
            .iter()
            .filter(|(url, _)| url == &format!("{API}{endpoint}"))
            .map(|(_, body)| body.clone())
            .collect()
    }

    #[test]
    fn external_sources_mapped_by_name() {
        let (fetch, log) = server(vec![("external_game_sources", "", body(SOURCES))]);
        let mut client = igdb(fetch);
        let sources = client.external_sources().unwrap().clone();
        assert_eq!(sources.get(STEAM), Some(&1));
        assert_eq!(sources.get(EPIC), Some(&26));
        // Read once per process.
        client.external_sources().unwrap();
        assert_eq!(
            api_bodies(&log, "external_game_sources"),
            ["fields name; limit 100;"]
        );
        // Ids come from the reply, never a table: Steam at another id is asked by that id.
        let moved = r#"[{"id": 77, "name": "Steam"}]"#;
        let (fetch, log) = server(vec![
            ("external_game_sources", "", body(moved)),
            (
                "external_games",
                "external_game_source = 77",
                body(PORTAL_2),
            ),
        ]);
        assert_eq!(igdb(fetch).by_store_id(STEAM, "620"), Ok(Some(72)));
        assert_eq!(
            api_bodies(&log, "external_games"),
            [store_id_body(77, "620")]
        );
        // A store IGDB does not list is no match and no request.
        let (fetch, log) = server(vec![("external_game_sources", "", body(moved))]);
        assert_eq!(igdb(fetch).by_store_id(EPIC, "abc"), Ok(None));
        assert!(api_bodies(&log, "external_games").is_empty());
    }

    /// M2 of the final review: two games for one Steam app id (a bundle and the game):
    /// the main game is taken, whatever order IGDB answers in.
    #[test]
    fn steam_app_id_prefers_the_main_game() {
        let both = r#"[
            {"id": 1, "game": {"id": 900, "game_type": {"type": "Bundle"}}},
            {"id": 2, "game": {"id": 72, "game_type": {"type": "Main Game"}}}
        ]"#;
        let (fetch, log) = server(vec![
            ("external_game_sources", "", body(SOURCES)),
            ("external_games", "", body(both)),
        ]);
        assert_eq!(igdb(fetch).by_store_id(STEAM, "620"), Ok(Some(72)));
        assert_eq!(
            api_bodies(&log, "external_games"),
            [store_id_body(1, "620")]
        );
        assert!(store_id_body(1, "620").contains("limit 10;"));
        // An edition and its main game: the main game.
        let editions = r#"[
            {"id": 1, "game": {"id": 901, "version_parent": 72}},
            {"id": 2, "game": {"id": 72}}
        ]"#;
        let (fetch, _) = server(vec![
            ("external_game_sources", "", body(SOURCES)),
            ("external_games", "", body(editions)),
        ]);
        assert_eq!(igdb(fetch).by_store_id(STEAM, "620"), Ok(Some(72)));
    }

    fn id(scheme: &str, value: &str) -> Identity {
        Identity {
            scheme: scheme.into(),
            value: value.into(),
        }
    }

    fn variant_with(ids: Vec<Identity>) -> Variant {
        Variant {
            id: "ext:portal".into(),
            name: "Portal 2".into(),
            platform: "pc".into(),
            store_ids: ids,
            own_background: false,
        }
    }

    #[test]
    fn every_scheme_maps_to_its_igdb_source() {
        assert_eq!(lookup("steam-app"), Some(Lookup::Source(STEAM)));
        assert_eq!(lookup("gog-product"), Some(Lookup::Source("GOG")));
        assert_eq!(lookup("epic-catalog"), Some(Lookup::Source(EPIC)));
        assert_eq!(lookup("amazon-adg"), Some(Lookup::Source("Amazon ADG")));
        assert_eq!(lookup("itch"), Some(Lookup::Source("Itch.io")));
        assert_eq!(lookup("igdb"), Some(Lookup::Game));
        for grouping_only in ["ps5-title", "ps4-title", "rom-sha1", "some-new-store"] {
            assert_eq!(lookup(grouping_only), None);
        }
        // Every mapped scheme is one the contract knows.
        for (scheme, _) in SCHEME_SOURCES {
            assert!(mygs_store_contract::known_scheme(scheme), "{scheme}");
        }
        // Names compare without case or punctuation: IGDB's "itch.io" is the Itch.io source.
        let (fetch, log) = server(vec![
            (
                "external_game_sources",
                "",
                body(r#"[{"id": 30, "name": "itch.io"}]"#),
            ),
            (
                "external_games",
                "external_game_source = 30",
                body(PORTAL_2),
            ),
        ]);
        assert_eq!(igdb(fetch).by_store_id("Itch.io", "77"), Ok(Some(72)));
        assert_eq!(
            api_bodies(&log, "external_games"),
            [store_id_body(30, "77")]
        );
    }

    #[test]
    fn a_source_igdb_does_not_list_is_noted_once_a_pass() {
        let (fetch, log) = server(vec![(
            "external_game_sources",
            "",
            body(r#"[{"id": 1, "name": "Steam"}]"#),
        )]);
        let mut client = igdb(fetch);
        assert_eq!(
            client.by_store_id("Amazon ADG", "amzn1.adg.product.ab-1"),
            Ok(None)
        );
        assert_eq!(
            client.by_store_id("Amazon ADG", "amzn1.adg.product.cd-2"),
            Ok(None)
        );
        assert_eq!(client.missing, BTreeSet::from(["Amazon ADG".to_owned()]));
        assert!(api_bodies(&log, "external_games").is_empty());
        // A new pass notes it again.
        client.begin_pass(Arc::default());
        assert!(client.missing.is_empty());
    }

    #[test]
    fn ids_are_tried_in_the_order_sent_then_the_name() {
        let (fetch, log) = server(vec![
            ("external_game_sources", "", body(SOURCES)),
            ("external_games", r#"uid = "620""#, body(PORTAL_2)),
            ("games", "where id = 72", body(DETAILS_72)),
        ]);
        let variant = variant_with(vec![
            id("some-new-store", "x"),
            id("gog-product", "1207658924"),
            id("igdb", "999"),
            id("steam-app", "620"),
        ]);
        let record = match_variant(&mut igdb(fetch), &variant, None, 5).unwrap();
        assert_eq!(record.game, Some(72));
        assert_eq!(record.inputs, Some(variant.inputs()));
        // GOG (none found), then the IGDB id (unknown to IGDB: skipped), then Steam.
        assert_eq!(
            api_bodies(&log, "external_games"),
            [store_id_body(5, "1207658924"), store_id_body(1, "620")]
        );
        let games = api_bodies(&log, "games");
        assert!(games[0].contains("where id = 999"), "{games:?}");
        assert!(games.iter().all(|b| !b.starts_with("search")));

        // A direct IGDB id needs no external_games lookup, and wins over later ids.
        let (fetch, log) = server(vec![
            ("external_game_sources", "", body(SOURCES)),
            ("games", "where id = 72", body(DETAILS_72)),
        ]);
        let variant = variant_with(vec![id("igdb", "72"), id("steam-app", "620")]);
        let record = match_variant(&mut igdb(fetch), &variant, None, 5).unwrap();
        assert_eq!(record.game, Some(72));
        assert!(api_bodies(&log, "external_games").is_empty());

        // No id finds the game: the exact name on the platform does.
        let (fetch, log) = server(vec![
            ("external_game_sources", "", body(SOURCES)),
            ("games", "search", body(SEARCH_ASTRO)),
            ("games", "where id = 250634", body(DETAILS_72)),
        ]);
        let mut variant = variant_with(vec![id("gog-product", "1")]);
        variant.name = "Astro Bot".into();
        variant.platform = "PS5".into();
        let record = match_variant(&mut igdb(fetch), &variant, None, 5).unwrap();
        assert_eq!(record.game, Some(250_634));
        assert_eq!(api_bodies(&log, "external_games"), [store_id_body(5, "1")]);
    }

    #[test]
    fn every_platform_name_has_igdb_platforms() {
        for (name, aliases) in mygs_store_contract::identity::PLATFORMS {
            assert!(!platforms_for(name).is_empty(), "{name}");
            for alias in *aliases {
                assert_eq!(platforms_for(alias), platforms_for(name), "{alias}");
            }
        }
        for (name, ids) in [
            ("PC", &[6, 3][..]),
            ("native", &[6, 3]),
            ("PS5", &[167]),
            ("ps1", &[7]),
            ("Mega Drive", &[29]),
            ("mega-drive", &[29]),
            ("xboxseries", &[169]),
            ("switch2", &[508]),
            ("tg16", &[86]),
            ("neogeo", &[80, 79]),
        ] {
            assert_eq!(platforms_for(name), ids, "{name}");
        }
        assert!(platforms_for("toaster").is_empty());
        assert!(platforms_for("").is_empty());
    }

    #[test]
    fn a_game_whose_inputs_changed_is_matched_again_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = IdentityStore::load(dir.path().join("id.json"));
        let (fetch, log) = server(vec![
            ("external_game_sources", "", body(SOURCES)),
            ("external_games", r#"uid = "620""#, body(PORTAL_2)),
            ("games", "where id = 72", body(DETAILS_72)),
        ]);
        let mut client = igdb(fetch);
        let mut variant = variant_with(vec![]);
        let mut state = PassState::default();
        // No id: a miss by name.
        state.step(&mut client, &store, &variant, 10);
        assert!(store.get(&variant.id).unwrap().miss);
        let asked = log.lock().unwrap().len();
        // Same inputs a day later: not due.
        state.step(&mut client, &store, &variant, 10 + 86_400);
        assert_eq!(log.lock().unwrap().len(), asked);
        // The source now sends a Steam id: due at once, and found.
        variant.store_ids = vec![steam_id("620")];
        assert_eq!(
            state.step(&mut client, &store, &variant, 20 + 86_400),
            (false, true)
        );
        assert_eq!(store.get(&variant.id).unwrap().game, Some(72));
        // A new title is a change too; the platform's case is not.
        let before = variant.inputs();
        variant.platform = "PC".into();
        assert_eq!(variant.inputs(), before);
        variant.name = "Portal 2 Deluxe".into();
        assert_ne!(variant.inputs(), before);
    }

    #[test]
    fn steam_app_id_matches_through_external_games() {
        let (fetch, log) = server(vec![
            ("external_game_sources", "", body(SOURCES)),
            ("external_games", r#"uid = "620""#, body(PORTAL_2)),
            ("games", "where id = 72", body(DETAILS_72)),
        ]);
        let mut client = igdb(fetch);
        let variant = Variant {
            id: "steam:620".into(),
            name: "Portal 2".into(),
            platform: "pc".into(),
            store_ids: vec![steam_id("620")],
            own_background: false,
        };
        let record = match_variant(&mut client, &variant, None, 1_800_000_000).unwrap();
        assert_eq!(record.game, Some(72));
        assert_eq!(record.root, Some(72));
        assert!(!record.miss);
        let info = record.info.unwrap();
        assert_eq!(info.name, "Portal 2");
        assert_eq!(info.year, Some(2011));
        assert_eq!(info.genres, ["Platform", "Puzzle", "Shooter"]);
        assert_eq!(info.platforms, ["Linux", "PC (Microsoft Windows)", "Mac"]);
        assert!(info.summary.unwrap().starts_with("Sequel to"));
        assert_eq!(record.art.cover.as_deref(), Some("co1rs4"));
        assert_eq!(record.art.background.as_deref(), Some("ar5l8"));
        // Matched by store id: no name search was made.
        assert!(
            api_bodies(&log, "games")
                .iter()
                .all(|b| !b.starts_with("search"))
        );
        // One token for every request.
        let tokens = log
            .lock()
            .unwrap()
            .iter()
            .filter(|(u, _)| u == TOKEN_URL)
            .count();
        assert_eq!(tokens, 1);
    }

    #[test]
    fn candidates_list_every_game_but_dlc_without_an_exact_name() {
        let reply = r#"[
          {"id":1,"name":"Doom","first_release_date":757382400,"platforms":[{"id":6,"name":"PC"}],"cover":{"image_id":"co1"},"game_type":{"type":"Main Game"}},
          {"id":2,"name":"Doom II","platforms":[{"id":167,"name":"PS5"}],"game_type":{"type":"Standalone Expansion"}},
          {"id":3,"name":"Doom Pack","game_type":{"type":"Pack"}},
          {"id":4,"name":"Doom: Extra","game_type":{"type":"DLC"}},
          {"name":"no id"}]"#;
        let (fetch, log) = server(vec![("games", "search", body(reply))]);
        let mut client = igdb(fetch);
        let found = client.candidates("  Doom\u{2122} ").unwrap();
        assert_eq!(found.iter().map(|c| c.id).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(found[0].year, Some(1994));
        assert_eq!(found[0].platforms, ["PC"]);
        assert_eq!(found[0].cover.as_deref(), Some("co1"));
        assert_eq!(found[1].cover, None);
        assert!(api_bodies(&log, "games")[0].starts_with(r#"search "Doom";"#));
        assert_eq!(client.candidates("   "), Ok(vec![]));
    }

    #[test]
    fn a_manual_record_set_during_a_pass_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(IdentityStore::load(dir.path().join("id.json")));
        let mut manual = Record::owner(1);
        manual.title = Some("Mine".into());
        // The owner sets the game by hand while the pass's search is in flight.
        let (during, owners) = (store.clone(), manual.clone());
        let fetch: Fetch = Arc::new(move |request: &Request| {
            if request.url.ends_with("/games") {
                during.put("local:x", owners.clone()).unwrap();
                return body("[]");
            }
            body(if request.url == TOKEN_URL {
                TOKEN
            } else {
                SOURCES
            })
        });
        let variant = Variant {
            id: "local:x".into(),
            name: "Doom".into(),
            platform: "pc".into(),
            store_ids: vec![],
            own_background: false,
        };
        let mut state = PassState::default();
        state.step(&mut igdb(fetch), &store, &variant, 5);
        assert_eq!(store.get("local:x"), Some(manual));
    }

    #[test]
    fn a_manual_record_is_never_matched_again() {
        let (fetch, log) = server(vec![]);
        let mut client = igdb(fetch);
        let dir = tempfile::tempdir().unwrap();
        let store = IdentityStore::load(dir.path().join("id.json"));
        let mut manual = Record::missed("owner", 1);
        manual.matched = "manual".into();
        store.remember("local:x", manual.clone());
        let variant = Variant {
            id: "local:x".into(),
            name: "Doom".into(),
            platform: "pc".into(),
            store_ids: vec![],
            own_background: false,
        };
        // Years later, and in a full pass: still untouched, and nothing was asked.
        let late = 1 + 400 * 24 * 60 * 60;
        let mut state = PassState::default();
        assert_eq!(
            state.step(&mut client, &store, &variant, late),
            (false, false)
        );
        assert_eq!(store.get("local:x"), Some(manual));
        assert!(log.lock().unwrap().is_empty());
    }

    #[test]
    fn name_search_needs_exact_name_and_platform() {
        // Two games named Doom, neither on PS5: the wrong platform is refused.
        let (fetch, log) = server(vec![("games", "search", body(SEARCH_DOOM))]);
        let mut client = igdb(fetch);
        assert_eq!(client.search("Doom", platforms_for("ps5")), Ok(None));
        assert_eq!(
            api_bodies(&log, "games"),
            [
                r#"search "Doom"; fields name,platforms,first_release_date,version_parent,game_type.type; where platforms = (167); limit 20;"#
            ]
        );
        // On PC both are exact and neither is an edition: two left is no match.
        assert_eq!(client.search("Doom", platforms_for("pc")), Ok(None));
        // A name that is only close never matches: "Doom 3" is neither "Doom" nor "Doom II".
        assert_eq!(client.search("Doom 3", platforms_for("pc")), Ok(None));
        // Punctuation and case do not matter, the platform does.
        assert_eq!(
            client.search("DOOM: Eternal", platforms_for("ps5")),
            Ok(Some(103_281))
        );
        // An exact name on the platform, preferring the main game over its edition; a
        // DLC or bundle of the same name is never a match.
        let (fetch, _) = server(vec![("games", "search", body(SEARCH_ASTRO))]);
        let mut client = igdb(fetch);
        assert_eq!(
            client.search("ASTRO BOT™", platforms_for("ps5")),
            Ok(Some(250_634))
        );
        // An unknown platform searches without a filter and needs one exact result.
        let (fetch, log) = server(vec![("games", "search", body(SEARCH_ASTRO))]);
        let mut client = igdb(fetch);
        assert_eq!(
            client.search("Astro Bot", platforms_for("toaster")),
            Ok(None)
        );
        assert!(!api_bodies(&log, "games")[0].contains("where"));
        // No confident match is stored as a miss, and the game keeps its own art.
        let (fetch, _) = server(vec![("games", "search", body(SEARCH_DOOM))]);
        let record = match_variant(
            &mut igdb(fetch),
            &Variant {
                id: "kytyps5:doom".into(),
                name: "Doom".into(),
                platform: "ps5".into(),
                store_ids: vec![],
                own_background: false,
            },
            None,
            5,
        )
        .unwrap();
        assert!(record.miss && record.game.is_none() && record.identity_key().is_none());
    }

    /// A fake whose `/games` answers come from `root_games.json`: `{"games": {id: game},
    /// "originals": {id: original}}`.
    fn root_server() -> (Fetch, Log) {
        let fixture: Value = serde_json::from_str(ROOTS).unwrap();
        let log: Log = Arc::default();
        let seen = log.clone();
        let fetch: Fetch = Arc::new(move |request: &Request| {
            let body = request.body.unwrap_or_default().to_owned();
            seen.lock()
                .unwrap()
                .push((request.url.to_owned(), body.clone()));
            if request.url == TOKEN_URL {
                return Fetched::Body(TOKEN.as_bytes().to_vec());
            }
            let reply = if let Some(rest) = body.split("where remakes = (").nth(1) {
                // Asked for two rows, so a game listed on two originals is seen.
                assert!(body.ends_with("limit 2;"), "{body}");
                let id = rest.split(')').next().unwrap();
                fixture["originals"][id].clone()
            } else {
                let id = body
                    .split("where id = ")
                    .nth(1)
                    .unwrap()
                    .split(';')
                    .next()
                    .unwrap();
                fixture["games"][id].clone()
            };
            let reply = if reply.is_null() {
                Value::Array(vec![])
            } else if reply.is_array() {
                reply
            } else {
                Value::Array(vec![reply])
            };
            Fetched::Body(reply.to_string().into_bytes())
        });
        (fetch, log)
    }

    #[test]
    fn root_follows_edition_and_remaster_not_sequel() {
        let (fetch, _) = root_server();
        let mut client = igdb(fetch);
        // The Last of Us (1009): Remastered (6036, a remaster), Part I (190_000, a remake of
        // it, listed on the original), Left Behind (a DLC), Part II (a sequel).
        assert_eq!(client.root(1009), Ok(1009));
        assert_eq!(client.root(6036), Ok(1009), "remaster to original");
        assert_eq!(
            client.root(6037),
            Ok(1009),
            "an original with two remasters"
        );
        // A remaster of two games (a collection) joins neither.
        assert_eq!(client.root(6100), Ok(6100), "a remaster on two originals");
        assert_eq!(client.root(190_000), Ok(1009), "remake to original");
        assert_eq!(client.root(7001), Ok(1009), "edition to main game");
        assert_eq!(client.root(7002), Ok(1009), "port to its parent");
        assert_eq!(client.root(7003), Ok(1009), "edition of a remaster");
        assert_eq!(client.root(26_192), Ok(26_192), "a sequel is its own root");
        assert_eq!(
            client.root(8001),
            Ok(8001),
            "a DLC never joins its base game"
        );
    }

    #[test]
    fn root_stops_on_cycle() {
        let (fetch, log) = root_server();
        let mut client = igdb(fetch);
        // 9001 -> 9002 -> 9001: stops where the cycle closes.
        assert_eq!(client.root(9001), Ok(9002));
        // A chain longer than four steps stops after four.
        assert_eq!(client.root(9101), Ok(9105));
        let asked = log
            .lock()
            .unwrap()
            .iter()
            .filter(|(u, _)| u != TOKEN_URL)
            .count();
        assert!(asked <= 2 + 4, "{asked} requests");
    }

    #[test]
    fn refused_key_stops_the_source_for_the_pass() {
        let log: Log = Arc::default();
        let seen = log.clone();
        let fetch: Fetch = Arc::new(move |request: &Request| {
            seen.lock()
                .unwrap()
                .push((request.url.to_owned(), String::new()));
            if request.url == TOKEN_URL {
                Fetched::Body(TOKEN.as_bytes().to_vec())
            } else {
                Fetched::Status(401)
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let store = IdentityStore::load(dir.path().join("game-identity.json"));
        let variants: Vec<Variant> = ["Portal 2", "Half-Life 2", "Doom"]
            .iter()
            .map(|name| Variant {
                id: format!("local:{name}"),
                name: (*name).into(),
                platform: "pc".into(),
                store_ids: vec![],
                own_background: false,
            })
            .collect();
        let mut client = igdb(fetch);
        let told = std::cell::Cell::new(0);
        match_pass(
            &mut client,
            &store,
            &variants,
            || 100,
            || told.set(told.get() + 1),
        );
        assert_eq!(told.get(), 1);
        // One token refresh, then nothing more: not one request per game.
        let urls: Vec<String> = log.lock().unwrap().iter().map(|(u, _)| u.clone()).collect();
        assert_eq!(
            urls,
            [
                TOKEN_URL,
                "https://api.igdb.com/v4/games",
                TOKEN_URL,
                "https://api.igdb.com/v4/games"
            ]
        );
        // Nothing is stored as a miss.
        for variant in &variants {
            assert_eq!(store.get(&variant.id), None);
            assert!(store.due(&variant.id, 100));
        }
        assert!(!dir.path().join("game-identity.json").exists());
        // A refused token request is a refusal too, and the next pass tries once again.
        let calls = Arc::new(Mutex::new(0));
        let counted = calls.clone();
        let fetch: Fetch = Arc::new(move |_: &Request| {
            *counted.lock().unwrap() += 1;
            Fetched::Status(400)
        });
        let mut client = igdb(fetch);
        match_pass(&mut client, &store, &variants, || 100, || {});
        assert_eq!(*calls.lock().unwrap(), 1);
        client.begin_pass(Arc::default());
        match_pass(&mut client, &store, &variants, || 100, || {});
        assert_eq!(*calls.lock().unwrap(), 2);
    }

    #[test]
    fn transient_failures_and_halts_end_matching_without_storing() {
        let dir = tempfile::tempdir().unwrap();
        let store = IdentityStore::load(dir.path().join("game-identity.json"));
        let variants: Vec<Variant> = (0..6)
            .map(|i| Variant {
                id: format!("local:{i}"),
                name: format!("Game Number {i}"),
                platform: "pc".into(),
                store_ids: vec![],
                own_background: false,
            })
            .collect();
        for (answer, expected) in [
            (Fetched::Failed, 3),
            (Fetched::Status(429), 1),
            (Fetched::Status(503), 1),
        ] {
            let calls = Arc::new(Mutex::new(0));
            let counted = calls.clone();
            let fetch: Fetch = Arc::new(move |request: &Request| {
                if request.url == TOKEN_URL {
                    return Fetched::Body(TOKEN.as_bytes().to_vec());
                }
                *counted.lock().unwrap() += 1;
                answer.clone()
            });
            match_pass(
                &mut igdb(fetch),
                &store,
                &variants,
                || 100,
                || panic!("not refused"),
            );
            assert_eq!(*calls.lock().unwrap(), expected);
        }
        assert!(variants.iter().all(|v| store.get(&v.id).is_none()));
        // A stopped pass makes no request.
        let never: Fetch = Arc::new(|_: &Request| panic!("no request after stop"));
        let mut client = igdb(never);
        client.begin_pass(Arc::new(AtomicBool::new(true)));
        match_pass(&mut client, &store, &variants, || 100, || {});
    }

    /// A wrong query (any other 4xx) or an unreadable reply would repeat for every game
    /// on every pass: it counts toward the back-off like a network failure.
    #[test]
    fn a_wrong_query_backs_off() {
        let dir = tempfile::tempdir().unwrap();
        let store = IdentityStore::load(dir.path().join("game-identity.json"));
        let variants: Vec<Variant> = (0..6)
            .map(|i| Variant {
                id: format!("local:{i}"),
                name: format!("Game Number {i}"),
                platform: "pc".into(),
                store_ids: vec![],
                own_background: false,
            })
            .collect();
        for answer in [
            Fetched::Status(400),
            Fetched::Status(404),
            Fetched::Body(b"not json".to_vec()),
            Fetched::Unusable,
        ] {
            let calls = Arc::new(Mutex::new(0));
            let counted = calls.clone();
            let reply = answer.clone();
            let fetch: Fetch = Arc::new(move |request: &Request| {
                if request.url == TOKEN_URL {
                    return Fetched::Body(TOKEN.as_bytes().to_vec());
                }
                *counted.lock().unwrap() += 1;
                reply.clone()
            });
            match_pass(
                &mut igdb(fetch),
                &store,
                &variants,
                || 100,
                || panic!("not refused"),
            );
            assert_eq!(*calls.lock().unwrap(), 3, "{answer:?}");
        }
        assert!(variants.iter().all(|v| store.get(&v.id).is_none()));
    }

    /// The Test and matching never ask for two tokens at once.
    #[test]
    fn one_token_request_at_a_time() {
        let tokens = Arc::new(Tokens::default());
        let asked = Arc::new(Mutex::new(0));
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let (tokens, asked) = (tokens.clone(), asked.clone());
                std::thread::spawn(move || {
                    tokens.get("client", "secret", |_| {
                        *asked.lock().unwrap() += 1;
                        std::thread::sleep(Duration::from_millis(50));
                        Ok(Fetched::Body(TOKEN.as_bytes().to_vec()))
                    })
                })
            })
            .collect();
        for thread in threads {
            assert_eq!(thread.join().unwrap().as_deref(), Ok("tok123"));
        }
        assert_eq!(*asked.lock().unwrap(), 1);
    }

    #[test]
    fn search_body_escapes_the_name() {
        assert_eq!(
            search_body(r#"Say "Hi" \ Bye"#, &[6, 3]).unwrap(),
            r#"search "Say \"Hi\" \\ Bye"; fields name,platforms,first_release_date,version_parent,game_type.type; where platforms = (6,3); limit 20;"#
        );
        // A line break cannot end the query early; trademark signs are dropped.
        assert_eq!(
            search_body("A\nB™", &[]).unwrap(),
            r#"search "A B"; fields name,platforms,first_release_date,version_parent,game_type.type; limit 20;"#
        );
        // Over 200 characters, or nothing left, is not searched.
        assert_eq!(search_body(&"x".repeat(201), &[]), None);
        assert!(search_body(&"x".repeat(200), &[]).is_some());
        assert_eq!(search_body(" ™ ", &[]), None);
        // The uid of a store id is quoted the same way.
        assert_eq!(quoted("a\"b"), r#""a\"b""#);
    }

    #[test]
    fn platform_table_and_years() {
        assert_eq!(platforms_for("ps5"), [167]);
        assert_eq!(platforms_for("PC"), [6, 3]);
        assert_eq!(platforms_for("snes"), [19]);
        assert_eq!(platforms_for("genesis"), [29]);
        assert_eq!(platforms_for("nes"), [18]);
        assert_eq!(platforms_for("ps4"), [48]);
        assert!(platforms_for("vectrex").is_empty());
        assert_eq!(year_of(0), 1970);
        assert_eq!(year_of(1_303_171_200), 2011);
        assert_eq!(year_of(1_725_580_800), 2024);
        assert_eq!(year_of(-1), 1969);
    }
}
