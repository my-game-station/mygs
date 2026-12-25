//! SteamGridDB: a game by Steam app id or exact name, and its portrait grids and heroes.
//! Requests go through the injected fetch with the owner's key (only to
//! `www.steamgriddb.com`), at most 2 a second, one at a time, from the background worker.
use super::Fetch;
use super::identity::Chosen;
use super::igdb::Failure;
use crate::host_library::files::{Fetched, Request, trusted_art_url};
use crate::host_library::name_key;
use mygs_store_contract::Identity;
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const API: &str = "https://www.steamgriddb.com/api/v2/";
const API_HOST: &str = "www.steamgriddb.com";
const REPLY_LIMIT: u64 = 512 * 1024;
/// At most 2 requests a second.
const SPACING: Duration = Duration::from_millis(500);
/// The longest name sent to the search.
const NAME_LIMIT: usize = 200;
/// The id schemes SteamGridDB finds a game by (`games/{platform}/{id}`), with its platform
/// name. Its other platforms (origin, egs, bnet, uplay, flashpoint) take ids MyGS does not
/// keep: its `egs` id is not known to be Epic's catalog id.
const PLATFORM_IDS: &[(&str, &str)] = &[("steam-app", "steam")];
/// The query of the portrait grids: static, 600x900, nothing unsafe.
pub(crate) const GRID_QUERY: &str =
    "dimensions=600x900&types=static&nsfw=false&humor=false&epilepsy=false&limit=5";
/// The query of the heroes (banners).
pub(crate) const HERO_QUERY: &str =
    "dimensions=1920x620&types=static&nsfw=false&humor=false&epilepsy=false&limit=5";

/// The query of the logos: static PNG or WebP, nothing unsafe.
pub(crate) const LOGO_QUERY: &str =
    "types=static&mimes=image/png,image/webp&nsfw=false&humor=false&epilepsy=false&limit=24";

/// One image a source offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Image {
    pub id: u64,
    pub url: String,
    pub score: i64,
    /// A small copy of the image, when the source gives a trusted one.
    pub thumb: Option<String>,
}

/// Percent-encode a path segment (everything but the unreserved characters).
fn segment(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The images of a reply that are safe to show: a trusted HTTPS URL, not marked nsfw,
/// humor or epilepsy, of the wanted shape when the reply says (`portrait`: taller than
/// wide; `Some(false)` wider than tall; `None` any), never an SVG. Highest score first; a
/// missing score counts as 0.
fn images(data: &Value, portrait: Option<bool>) -> Vec<Image> {
    let mut list: Vec<Image> = data
        .as_array()
        .into_iter()
        .flatten()
        .filter(|image| {
            ["nsfw", "humor", "epilepsy"]
                .iter()
                .all(|flag| !image[*flag].as_bool().unwrap_or(false))
        })
        .filter(
            |image| match (image["width"].as_u64(), image["height"].as_u64(), portrait) {
                (Some(width), Some(height), Some(portrait)) => (height > width) == portrait,
                _ => true,
            },
        )
        .filter(|image| {
            !image["mime"]
                .as_str()
                .is_some_and(|mime| mime.contains("svg"))
                && !image["url"]
                    .as_str()
                    .is_some_and(|url| url.ends_with(".svg"))
        })
        .filter_map(|image| {
            let url = image["url"].as_str().filter(|url| trusted_art_url(url))?;
            Some(Image {
                id: image["id"].as_u64()?,
                url: url.to_owned(),
                score: image["score"].as_i64().unwrap_or(0),
                thumb: image["thumb"]
                    .as_str()
                    .filter(|thumb| trusted_art_url(thumb))
                    .map(str::to_owned),
            })
        })
        .collect();
    // Stable: equal scores keep the server's order.
    list.sort_by_key(|image| std::cmp::Reverse(image.score));
    list
}

/// The image to keep: the one chosen before while it is still offered (a refresh does
/// not pick another), else the highest scored; never one `refused` for this game.
pub(crate) fn choose(
    images: &[Image],
    previous: Option<&Chosen>,
    refused: &[u64],
) -> Option<Chosen> {
    let usable = |image: &&Image| !refused.contains(&image.id);
    let kept = previous
        .and_then(|previous| images.iter().find(|image| image.id == previous.id))
        .filter(usable);
    kept.or_else(|| images.iter().find(usable))
        .map(|image| Chosen {
            id: image.id,
            url: image.url.clone(),
        })
}

/// A SteamGridDB client with the owner's key.
pub(crate) struct Sgdb {
    fetch: Fetch,
    key: String,
    refused: bool,
    spacing: Duration,
    last: Option<Instant>,
    stop: Arc<AtomicBool>,
}

impl Sgdb {
    pub(crate) fn new(fetch: Fetch, key: &str) -> Self {
        Self {
            fetch,
            key: key.to_owned(),
            refused: false,
            spacing: SPACING,
            last: None,
            stop: Arc::default(),
        }
    }

    pub(crate) fn same_key(&self, key: &str) -> bool {
        self.key == key
    }

    /// A new pass: a refusal from the last one is tried again once.
    pub(crate) fn begin_pass(&mut self, stop: Arc<AtomicBool>) {
        self.refused = false;
        self.stop = stop;
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// No wait between requests (tests).
    #[cfg(test)]
    pub(crate) fn unthrottled(mut self) -> Self {
        self.spacing = Duration::ZERO;
        self
    }

    /// `GET /api/v2/<path>`: the reply's `data`. A 404 is `Ok(None)` (no such game).
    fn get(&mut self, path: &str) -> Result<Option<Value>, Failure> {
        if self.refused {
            return Err(Failure::Refused);
        }
        if self.stopped() {
            return Err(Failure::Stopped);
        }
        if let Some(last) = self.last {
            let wait = self.spacing.saturating_sub(last.elapsed());
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
        }
        let url = format!("{API}{path}");
        let bearer = format!("Bearer {}", self.key);
        let fetched = (self.fetch)(&Request {
            method: "GET",
            url: &url,
            allowed: &[API_HOST],
            headers: &[("Authorization", &bearer), ("Accept", "application/json")],
            body: None,
            limit: REPLY_LIMIT,
        });
        self.last = Some(Instant::now());
        let endpoint = path.split('/').next().unwrap_or_default();
        match fetched {
            Fetched::Body(bytes) => {
                let data = serde_json::from_slice::<Value>(&bytes)
                    .ok()
                    .filter(|reply| reply["success"].as_bool() != Some(false))
                    .map(|mut reply| reply["data"].take());
                if data.is_none() {
                    log(&format!("SteamGridDB {endpoint}: unreadable reply"));
                }
                data.map(Some).ok_or(Failure::Unusable)
            }
            Fetched::Status(404) => Ok(None),
            Fetched::Status(401 | 403) => {
                self.refused = true;
                Err(Failure::Refused)
            }
            Fetched::Failed => Err(Failure::Transient),
            Fetched::Status(429) => Err(Failure::RateLimited),
            Fetched::Status(500..=599) => Err(Failure::Halt),
            Fetched::Status(status) => {
                log(&format!("SteamGridDB {endpoint}: HTTP {status}"));
                Err(Failure::Unusable)
            }
            Fetched::Unusable => Err(Failure::Unusable),
        }
    }

    /// The SteamGridDB game: by each of `ids` SteamGridDB can look up, in order, else the
    /// single result of the name search whose name is exactly `name` (by `name_key`).
    pub(crate) fn game_for(
        &mut self,
        ids: &[Identity],
        name: &str,
    ) -> Result<Option<u64>, Failure> {
        for id in ids {
            let Some((_, platform)) = PLATFORM_IDS.iter().find(|(s, _)| *s == id.scheme) else {
                continue;
            };
            if !id.value.is_empty()
                && id.value.bytes().all(|b| b.is_ascii_digit())
                && let Some(game) = self.get(&format!("games/{platform}/{}", id.value))?
                && let Some(found) = game["id"].as_u64()
            {
                return Ok(Some(found));
            }
        }
        let key = name_key(name);
        let name = name.trim();
        if key.is_empty() || name.chars().count() > NAME_LIMIT {
            return Ok(None);
        }
        let Some(results) = self.get(&format!("search/autocomplete/{}", segment(name)))? else {
            return Ok(None);
        };
        let exact: Vec<&Value> = results
            .as_array()
            .into_iter()
            .flatten()
            .filter(|game| game["name"].as_str().is_some_and(|n| name_key(n) == key))
            .collect();
        Ok(match exact.as_slice() {
            [one] => one["id"].as_u64(),
            _ => None,
        })
    }

    /// The game's static portrait grids (600x900), safe ones only, best first.
    pub(crate) fn grids(&mut self, game: u64) -> Result<Vec<Image>, Failure> {
        let data = self.get(&format!("grids/game/{game}?{GRID_QUERY}"))?;
        Ok(data
            .map(|data| images(&data, Some(true)))
            .unwrap_or_default())
    }

    /// The game's static heroes (1920x620), safe ones only, best first.
    pub(crate) fn heroes(&mut self, game: u64) -> Result<Vec<Image>, Failure> {
        let data = self.get(&format!("heroes/game/{game}?{HERO_QUERY}"))?;
        Ok(data
            .map(|data| images(&data, Some(false)))
            .unwrap_or_default())
    }
}

impl Sgdb {
    /// Up to 24 of the game's logos (static PNG or WebP, never SVG), safe ones only, best
    /// first.
    pub(crate) fn logos(&mut self, game: u64) -> Result<Vec<Image>, Failure> {
        let data = self.get(&format!("logos/game/{game}?{LOGO_QUERY}"))?;
        Ok(data.map(|data| images(&data, None)).unwrap_or_default())
    }

    /// Up to 24 of the game's grids (`cover`) or heroes, safe ones only, best first: what
    /// the owner chooses from in Identify.
    pub(crate) fn candidates(&mut self, game: u64, cover: bool) -> Result<Vec<Image>, Failure> {
        let (kind, query) = if cover {
            ("grids", GRID_QUERY)
        } else {
            ("heroes", HERO_QUERY)
        };
        let query = query.replace("limit=5", "limit=24");
        let data = self.get(&format!("{kind}/game/{game}?{query}"))?;
        Ok(data
            .map(|data| images(&data, Some(cover)))
            .unwrap_or_default())
    }
}

fn log(message: &str) {
    mygs_library::log::line("host", &format!("myhost: {message}"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::igdb::steam_id;
    use std::sync::Mutex;

    const KEY: &str = "sgdb-key-0123";
    const GAME_620: &str = include_str!("fixtures/steamgriddb/game_steam_620.json");
    const SEARCH_ASTRO: &str = include_str!("fixtures/steamgriddb/search_astro_bot.json");
    const SEARCH_DOOM: &str = include_str!("fixtures/steamgriddb/search_doom.json");
    const GRIDS: &str = include_str!("fixtures/steamgriddb/grids_5248.json");
    const HEROES: &str = include_str!("fixtures/steamgriddb/heroes_5248.json");
    const UNTRUSTED: &str = include_str!("fixtures/steamgriddb/grids_untrusted.json");

    type Log = Arc<Mutex<Vec<String>>>;

    /// A fake SteamGridDB: the first route whose path prefix matches answers.
    fn server(routes: Vec<(&'static str, Fetched)>) -> (Sgdb, Log) {
        let log: Log = Arc::default();
        let seen = log.clone();
        let fetch: Fetch = Arc::new(move |request: &Request| {
            assert_eq!(request.method, "GET");
            assert_eq!(request.allowed, [API_HOST]);
            assert!(
                request
                    .headers
                    .contains(&("Authorization", "Bearer sgdb-key-0123"))
            );
            let path = request.url.strip_prefix(API).unwrap().to_owned();
            seen.lock().unwrap().push(path.clone());
            routes
                .iter()
                .find(|(prefix, _)| path.starts_with(prefix))
                .map(|(_, answer)| answer.clone())
                .unwrap_or(Fetched::Status(404))
        });
        (Sgdb::new(fetch, KEY).unthrottled(), log)
    }

    fn body(text: &str) -> Fetched {
        Fetched::Body(text.as_bytes().to_vec())
    }

    #[test]
    fn grid_choice_is_static_portrait_safe_highest_score() {
        let (mut sgdb, log) = server(vec![("grids/game/5248", body(GRIDS))]);
        let grids = sgdb.grids(5248).unwrap();
        assert_eq!(
            log.lock().unwrap().as_slice(),
            [format!("grids/game/5248?{GRID_QUERY}")]
        );
        // The nsfw one (12) and the landscape one (13) are never offered; a missing score
        // counts as 0; the highest score is first.
        let ids: Vec<u64> = grids.iter().map(|image| image.id).collect();
        assert_eq!(ids, [14, 11, 15]);
        let best = choose(&grids, None, &[]).unwrap();
        assert_eq!(
            (best.id, best.url.as_str()),
            (14, "https://cdn2.steamgriddb.com/grid/dd14.png")
        );
        // A refresh keeps the image chosen before while it is still offered...
        let kept = Chosen {
            id: 11,
            url: "https://cdn2.steamgriddb.com/grid/aa11.png".into(),
        };
        assert_eq!(choose(&grids, Some(&kept), &[]), Some(kept.clone()));
        // A refused image is never chosen, kept or not.
        assert_eq!(choose(&grids, Some(&kept), &[11]).unwrap().id, 14);
        assert_eq!(choose(&grids, None, &[14]).unwrap().id, 11);
        // ...and picks again only when it is gone.
        let gone = Chosen {
            id: 99,
            url: "https://cdn2.steamgriddb.com/grid/gone.png".into(),
        };
        assert_eq!(choose(&grids, Some(&gone), &[]).unwrap().id, 14);
        assert_eq!(choose(&[], None, &[]), None);
        // Heroes: the wide ones, best first, with their own query.
        let (mut sgdb, log) = server(vec![("heroes/game/5248", body(HEROES))]);
        let heroes = sgdb.heroes(5248).unwrap();
        assert_eq!(heroes.iter().map(|i| i.id).collect::<Vec<_>>(), [22, 21]);
        assert_eq!(
            log.lock().unwrap().as_slice(),
            [format!("heroes/game/5248?{HERO_QUERY}")]
        );
    }

    #[test]
    fn sgdb_search_needs_exact_single_match() {
        // A Steam game is found by its app id, with no search.
        let (mut sgdb, log) = server(vec![("games/steam/620", body(GAME_620))]);
        assert_eq!(
            sgdb.game_for(&[steam_id("620")], "Portal 2"),
            Ok(Some(5248))
        );
        assert_eq!(log.lock().unwrap().as_slice(), ["games/steam/620"]);
        // An exact name, one result.
        let (mut sgdb, log) = server(vec![("search/autocomplete/", body(SEARCH_ASTRO))]);
        assert_eq!(sgdb.game_for(&[], "Astro Bot"), Ok(Some(5_370_721)));
        assert_eq!(
            log.lock().unwrap().as_slice(),
            ["search/autocomplete/Astro%20Bot"]
        );
        // Two exact results ("DOOM" and "Doom"): none.
        let (mut sgdb, _) = server(vec![("search/autocomplete/", body(SEARCH_DOOM))]);
        assert_eq!(sgdb.game_for(&[], "Doom"), Ok(None));
        // A close name is not exact.
        assert_eq!(sgdb.game_for(&[], "Doom 3"), Ok(None));
        // An unknown Steam app (404) falls back to the name.
        let (mut sgdb, log) = server(vec![("search/autocomplete/", body(SEARCH_ASTRO))]);
        assert_eq!(
            sgdb.game_for(&[steam_id("1")], "Astro Bot"),
            Ok(Some(5_370_721))
        );
        assert_eq!(
            log.lock().unwrap().as_slice(),
            ["games/steam/1", "search/autocomplete/Astro%20Bot"]
        );
        // Ids SteamGridDB cannot look up are skipped; each one it can is tried in order.
        let gog = Identity {
            scheme: "gog-product".into(),
            value: "1207658924".into(),
        };
        let (mut sgdb, log) = server(vec![("games/steam/620", body(GAME_620))]);
        assert_eq!(
            sgdb.game_for(&[gog, steam_id("1"), steam_id("620")], "Portal 2"),
            Ok(Some(5248))
        );
        assert_eq!(
            log.lock().unwrap().as_slice(),
            ["games/steam/1", "games/steam/620"]
        );
        // A name with a slash or a question mark stays one path segment.
        let (mut sgdb, log) = server(vec![]);
        assert_eq!(sgdb.game_for(&[], "Who? / What"), Ok(None));
        assert_eq!(
            log.lock().unwrap().as_slice(),
            ["search/autocomplete/Who%3F%20%2F%20What"]
        );
        // A refused key stops the source; another 4xx is a failure to back off from.
        let (mut sgdb, _) = server(vec![("search", Fetched::Status(401))]);
        assert_eq!(sgdb.game_for(&[], "Astro Bot"), Err(Failure::Refused));
        assert_eq!(sgdb.game_for(&[], "Astro Bot"), Err(Failure::Refused));
        let (mut sgdb, _) = server(vec![("search", Fetched::Status(400))]);
        assert_eq!(sgdb.game_for(&[], "Astro Bot"), Err(Failure::Unusable));
        let (mut sgdb, _) = server(vec![(
            "search",
            body(r#"{"success":false,"errors":["x"]}"#),
        )]);
        assert_eq!(sgdb.game_for(&[], "Astro Bot"), Err(Failure::Unusable));
    }

    #[test]
    fn logos_are_any_shape_never_svg() {
        let reply = r#"{"success":true,"data":[
            {"id":1,"url":"https://cdn2.steamgriddb.com/logo/a.png","mime":"image/png","width":800,"height":300,"score":1},
            {"id":2,"url":"https://cdn2.steamgriddb.com/logo/b.svg","mime":"image/svg+xml","score":9},
            {"id":3,"url":"https://cdn2.steamgriddb.com/logo/c.webp","mime":"image/webp","width":300,"height":400,"score":2},
            {"id":4,"url":"https://cdn2.steamgriddb.com/logo/d.svg","score":9},
            {"id":5,"url":"https://cdn2.steamgriddb.com/logo/e.png","nsfw":true}]}"#;
        let (mut sgdb, log) = server(vec![("logos/game/5248", body(reply))]);
        let logos = sgdb.logos(5248).unwrap();
        assert_eq!(logos.iter().map(|i| i.id).collect::<Vec<_>>(), [3, 1]);
        assert_eq!(
            log.lock().unwrap().as_slice(),
            [format!("logos/game/5248?{LOGO_QUERY}")]
        );
        assert!(
            LOGO_QUERY.contains("mimes=image/png,image/webp") && LOGO_QUERY.contains("limit=24")
        );
    }

    #[test]
    fn returned_urls_must_be_trusted() {
        let (mut sgdb, _) = server(vec![("grids/game/7", body(UNTRUSTED))]);
        let grids = sgdb.grids(7).unwrap();
        // Another host, plain HTTP and a look-alike host are dropped.
        assert_eq!(
            grids,
            [Image {
                id: 34,
                url: "https://cdn2.steamgriddb.com/grid/ok34.png".into(),
                score: 1,
                thumb: None,
            }]
        );
    }
}
