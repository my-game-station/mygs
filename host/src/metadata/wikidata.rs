//! Wikidata: a game's logo, found by the game's IGDB slug, Steam app id
//! or GOG product id through the public SPARQL endpoint. Keyless. At most one query a second in the
//! whole process, many games in one query (`VALUES`, at most `BATCH` ids). The logo is
//! a Commons file, downloaded as a PNG rendered `WIDTH` wide (an SVG too). Only the
//! background pass and `identity.art` ask, never a library request.
use crate::host_library::cover_source::encode;
use crate::host_library::files::{Fetched, Request, WIKIDATA_QUERY_HOST};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const ENDPOINT: &str = "https://query.wikidata.org/sparql";
const REPLY_LIMIT: u64 = 1024 * 1024;
/// Ids in one query, at most.
pub(crate) const BATCH: usize = 50;
/// The width Commons renders the logo at.
const WIDTH: u32 = 640;
/// At most one query a second.
const SPACING: Duration = Duration::from_secs(1);

/// Which id of a game an item is found by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    /// IGDB's slug, as `the-legend-of-zelda-ocarina-of-time`.
    Igdb,
    /// The Steam app id, as `"252950"`.
    Steam,
    /// The GOG product id, as `"1207658924"`.
    Gog,
}

impl Kind {
    fn property(self) -> &'static str {
        match self {
            Kind::Igdb => "P5794",
            Kind::Steam => "P1733",
            Kind::Gog => "P12727",
        }
    }
}

/// Why a query gave no answer: never read as "no logo".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unsure {
    /// 429: back off.
    RateLimited,
    /// A network error, another status, an unreadable reply.
    Failed,
}

/// An id that goes into a query as it is: letters, digits and dashes.
fn plain(id: &str) -> bool {
    (1..=200).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The query of the logos of the items whose `kind` id is one of `ids`.
pub(crate) fn sparql(kind: Kind, ids: &[&str]) -> String {
    let values: Vec<String> = ids.iter().map(|id| format!("\"{id}\"")).collect();
    format!(
        "SELECT ?id ?logo WHERE {{ VALUES ?id {{ {} }} ?item wdt:{} ?id . ?item wdt:P154 ?logo . }}",
        values.join(" "),
        kind.property()
    )
}

/// The download URL of a P154 value (`http://commons.wikimedia.org/wiki/Special:FilePath/
/// <file>`): the file's PNG rendering `WIDTH` wide over HTTPS. `None` for anything else.
pub(crate) fn download_url(value: &str) -> Option<String> {
    let (_, file) = value.split_once("commons.wikimedia.org/wiki/Special:FilePath/")?;
    let file = decode(file).filter(|f| !f.trim().is_empty() && !f.contains(['/', '?', '#']))?;
    Some(format!(
        "https://commons.wikimedia.org/wiki/Special:FilePath/{}?width={WIDTH}",
        encode(&file.replace(' ', "_"))
    ))
}

/// Undo percent-encoding; `None` for a broken escape or text that is not UTF-8.
fn decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        if b == b'%' {
            let hex = std::str::from_utf8(tail.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = &tail[2..];
        } else {
            bytes.push(b);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

/// The logos in a SPARQL JSON reply, by id: the first one each id has.
pub(crate) fn logos(reply: &serde_json::Value) -> Option<BTreeMap<String, String>> {
    let mut found = BTreeMap::new();
    for row in reply["results"]["bindings"].as_array()? {
        let (Some(id), Some(url)) = (
            row["id"]["value"].as_str(),
            row["logo"]["value"].as_str().and_then(download_url),
        ) else {
            continue;
        };
        found.entry(id.to_owned()).or_insert(url);
    }
    Some(found)
}

/// Wait until the next query is allowed (shared by every caller in the process).
fn throttle() {
    static LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    let mut last = LAST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(previous) = *last {
        let wait = SPACING.saturating_sub(previous.elapsed());
        // Tests never wait on the clock.
        if !cfg!(test) {
            std::thread::sleep(wait);
        }
    }
    *last = Some(Instant::now());
}

/// One query: the logo download URL of each of `ids` (of `kind`) that has one. Ids that
/// cannot go into a query are left out (and have none).
pub(crate) fn query(
    fetch: &dyn Fn(&Request) -> Fetched,
    kind: Kind,
    ids: &[&str],
) -> Result<BTreeMap<String, String>, Unsure> {
    let ids: Vec<&str> = ids.iter().copied().filter(|id| plain(id)).collect();
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    throttle();
    let url = format!("{ENDPOINT}?query={}", encode(&sparql(kind, &ids)));
    let fetched = fetch(&Request {
        method: "GET",
        url: &url,
        allowed: &[WIKIDATA_QUERY_HOST],
        headers: &[("Accept", "application/sparql-results+json")],
        body: None,
        limit: REPLY_LIMIT,
    });
    match fetched {
        Fetched::Body(bytes) => serde_json::from_slice(&bytes)
            .ok()
            .and_then(|reply| logos(&reply))
            .ok_or(Unsure::Failed),
        Fetched::Status(429) => Err(Unsure::RateLimited),
        _ => Err(Unsure::Failed),
    }
}

/// The lookups of one background pass: every game's ids are asked together, in batches,
/// the first time any of them is wanted. After a failure or a 429 nothing more is asked in
/// this pass.
pub(crate) struct Lookup<'a> {
    fetch: &'a dyn Fn(&Request) -> Fetched,
    /// What each id asked came to: its logo's download URL, or `None` (no logo).
    found: BTreeMap<(Kind, String), Option<String>>,
    /// Ids of the pass's games, asked with the first one wanted.
    pending: Vec<(Kind, String)>,
    ended: bool,
}

impl<'a> Lookup<'a> {
    pub(crate) fn new(
        fetch: &'a dyn Fn(&Request) -> Fetched,
        pending: Vec<(Kind, String)>,
    ) -> Self {
        Self {
            fetch,
            found: BTreeMap::new(),
            pending,
            ended: false,
        }
    }

    /// The logo download URL of the item with `id`: `Ok(None)` when it has none, `Err`
    /// when that is not known (a failure, a 429, an earlier one in this pass).
    pub(crate) fn logo(&mut self, kind: Kind, id: &str) -> Result<Option<String>, Unsure> {
        if let Some(found) = self.found.get(&(kind, id.to_owned())) {
            return Ok(found.clone());
        }
        if self.ended {
            return Err(Unsure::Failed);
        }
        let mut batch = vec![id.to_owned()];
        for (other_kind, other) in &self.pending {
            if batch.len() >= BATCH {
                break;
            }
            if *other_kind == kind
                && plain(other)
                && !batch.contains(other)
                && !self.found.contains_key(&(kind, other.clone()))
            {
                batch.push(other.clone());
            }
        }
        let ids: Vec<&str> = batch.iter().map(String::as_str).collect();
        match query(self.fetch, kind, &ids) {
            Ok(mut logos) => {
                for id in batch {
                    let logo = logos.remove(&id);
                    self.found.insert((kind, id), logo);
                }
                Ok(self.found[&(kind, id.to_owned())].clone())
            }
            Err(unsure) => {
                self.ended = true;
                Err(unsure)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn reply(rows: &[(&str, &str)]) -> Fetched {
        let bindings: Vec<_> = rows
            .iter()
            .map(|(id, logo)| {
                serde_json::json!({
                    "id": {"type": "literal", "value": id},
                    "logo": {"type": "uri", "value": logo},
                })
            })
            .collect();
        Fetched::Body(
            serde_json::json!({"head": {"vars": ["id", "logo"]}, "results": {"bindings": bindings}})
                .to_string()
                .into_bytes(),
        )
    }

    /// The decoded query of a request URL.
    fn asked(url: &str) -> String {
        decode(
            url.strip_prefix("https://query.wikidata.org/sparql?query=")
                .unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn a_reply_by_igdb_slug_gives_the_commons_png() {
        let seen = RefCell::new(Vec::new());
        let fetch = |request: &Request| {
            seen.borrow_mut().push((
                request.url.to_owned(),
                request
                    .headers
                    .to_vec()
                    .iter()
                    .map(|(n, v)| format!("{n}: {v}"))
                    .collect::<Vec<_>>(),
                request
                    .allowed
                    .to_vec()
                    .iter()
                    .map(|h| h.to_string())
                    .collect::<Vec<_>>(),
            ));
            reply(&[(
                "astro-bot",
                "http://commons.wikimedia.org/wiki/Special:FilePath/Astro%20Bot%20Logo.svg",
            )])
        };
        let found = query(&fetch, Kind::Igdb, &["astro-bot", "no-such-game"]).unwrap();
        assert_eq!(
            found,
            BTreeMap::from([(
                "astro-bot".to_owned(),
                "https://commons.wikimedia.org/wiki/Special:FilePath/Astro_Bot_Logo.svg?width=640"
                    .to_owned()
            )])
        );
        let (url, headers, allowed) = seen.borrow()[0].clone();
        assert_eq!(
            asked(&url),
            r#"SELECT ?id ?logo WHERE { VALUES ?id { "astro-bot" "no-such-game" } ?item wdt:P5794 ?id . ?item wdt:P154 ?logo . }"#
        );
        assert_eq!(headers, ["Accept: application/sparql-results+json"]);
        assert_eq!(allowed, ["query.wikidata.org"]);
    }

    #[test]
    fn a_reply_by_steam_id_and_one_without_a_logo() {
        let fetch = |request: &Request| {
            assert!(asked(request.url).contains("wdt:P1733"), "{}", request.url);
            if asked(request.url).contains("\"252950\"") {
                reply(&[(
                    "252950",
                    "http://commons.wikimedia.org/wiki/Special:FilePath/Rocket%20League%20logo.svg",
                )])
            } else {
                reply(&[])
            }
        };
        let found = query(&fetch, Kind::Steam, &["252950"]).unwrap();
        assert_eq!(
            found["252950"],
            "https://commons.wikimedia.org/wiki/Special:FilePath/Rocket_League_logo.svg?width=640"
        );
        assert!(query(&fetch, Kind::Steam, &["10"]).unwrap().is_empty());
    }

    #[test]
    fn commons_download_urls() {
        for (value, url) in [
            (
                "http://commons.wikimedia.org/wiki/Special:FilePath/Counter-Strike%202%20logo.svg",
                "https://commons.wikimedia.org/wiki/Special:FilePath/Counter-Strike_2_logo.svg?width=640",
            ),
            (
                "http://commons.wikimedia.org/wiki/Special:FilePath/The Legend of Zelda Ocarina of Time.svg",
                "https://commons.wikimedia.org/wiki/Special:FilePath/The_Legend_of_Zelda_Ocarina_of_Time.svg?width=640",
            ),
            (
                "https://commons.wikimedia.org/wiki/Special:FilePath/Pok%C3%A9mon%20(1).png",
                "https://commons.wikimedia.org/wiki/Special:FilePath/Pok%C3%A9mon_%281%29.png?width=640",
            ),
        ] {
            assert_eq!(download_url(value).as_deref(), Some(url), "{value}");
        }
        for wrong in [
            "http://example.com/wiki/Special:FilePath/A.svg",
            "http://commons.wikimedia.org/wiki/Special:FilePath/",
            "http://commons.wikimedia.org/wiki/Special:FilePath/a%2Fb.svg",
            "http://commons.wikimedia.org/wiki/Special:FilePath/a%ZZ.svg",
            "http://commons.wikimedia.org/wiki/Special:FilePath/a.svg?x=1",
        ] {
            assert_eq!(download_url(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn more_than_fifty_ids_go_in_batches_and_unsafe_ids_stay_out() {
        let queries = RefCell::new(Vec::new());
        let fetch = |request: &Request| {
            queries.borrow_mut().push(asked(request.url));
            reply(&[(
                "game-7",
                "http://commons.wikimedia.org/wiki/Special:FilePath/Seven.svg",
            )])
        };
        let mut pending: Vec<(Kind, String)> = (0..120)
            .map(|n| (Kind::Igdb, format!("game-{n}")))
            .collect();
        pending.push((Kind::Igdb, "bad\" } evil".into()));
        pending.push((Kind::Steam, "10".into()));
        let mut lookup = Lookup::new(&fetch, pending);
        assert!(lookup.logo(Kind::Igdb, "game-7").unwrap().is_some());
        for n in 0..120 {
            lookup.logo(Kind::Igdb, &format!("game-{n}")).unwrap();
        }
        assert_eq!(lookup.logo(Kind::Igdb, "bad\" } evil").unwrap(), None);
        let queries = queries.into_inner();
        assert_eq!(queries.len(), 3, "{queries:?}");
        let counts: Vec<usize> = queries
            .iter()
            .map(|q| q.matches("\"game-").count())
            .collect();
        assert_eq!(counts, [50, 50, 20]);
        assert!(
            queries
                .iter()
                .all(|q| !q.contains("evil") && !q.contains("\"10\""))
        );
    }

    #[test]
    fn a_429_ends_the_lookups_of_the_pass_without_an_answer() {
        let calls = RefCell::new(0);
        let fetch = |_: &Request| {
            *calls.borrow_mut() += 1;
            Fetched::Status(429)
        };
        let mut lookup = Lookup::new(&fetch, Vec::new());
        assert_eq!(lookup.logo(Kind::Steam, "620"), Err(Unsure::RateLimited));
        assert_eq!(lookup.logo(Kind::Igdb, "portal-2"), Err(Unsure::Failed));
        assert_eq!(calls.into_inner(), 1);
        let broken = |_: &Request| Fetched::Body(b"<html>".to_vec());
        assert_eq!(query(&broken, Kind::Steam, &["620"]), Err(Unsure::Failed));
    }
}
