//! Identify: the owner looks a game up by name in the sources that can search, picks one,
//! and picks its art. Blocking, on the owner's request only (never the background pass),
//! through the same injected fetch as the rest of `metadata`. Every image goes to the art
//! store (`CoverCache`), whose ids the art route serves.
use super::identity::{ArtIds, Info, Logo, Record};
use super::igdb::{self, Failure, Igdb, Tokens};
use super::steamgriddb::Sgdb;
use super::{
    Fetch, IGDB, Keyring, Metadata, STEAM_STORE, STEAMGRIDDB, WIKIDATA, fuzzy, settings::Settings,
    wikidata,
};
use crate::host_library::files::{Fetched, Request};
use crate::host_library::{CoverCache, cover_source, fetch_source_image};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

/// Results of a search, and of each art list, at most.
const RESULTS: usize = 20;
const ART: usize = 24;
/// Image downloads at once.
const PARALLEL: usize = 6;
const STEAM_HOST: &str = "store.steampowered.com";

/// Why a lookup gave nothing, as the control op words it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fail {
    /// The source needs its keys: no switch, no key (`account`), or no keyring (`keyring`).
    Unavailable(&'static str),
    Connection,
    RateLimited,
    NotFound,
    Invalid(&'static str),
    /// An image named is not offered for the game, or cannot be downloaded any more.
    Gone,
}

impl From<Failure> for Fail {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Refused => Fail::Unavailable("account"),
            Failure::RateLimited => Fail::RateLimited,
            _ => Fail::Connection,
        }
    }
}

impl Fail {
    fn code(self) -> &'static str {
        match self {
            Fail::Unavailable(code) => code,
            Fail::RateLimited => "rate-limited",
            _ => "connection",
        }
    }
}

/// What the sources are for this request: their switches and keys, read from the settings
/// and the keyring once (the keyring is asked only for a source that is switched on).
pub(crate) struct Keys {
    pub igdb: Option<(String, String)>,
    pub sgdb: Option<String>,
    pub steam_store: bool,
    /// The owner's `wikidata` switch.
    pub wikidata: bool,
    /// The owner's order of the sources.
    pub order: Vec<&'static str>,
    /// Sources that cannot be used now, with the code why.
    pub unavailable: Vec<(&'static str, &'static str)>,
}

pub(crate) async fn load_keys(settings: &Path, keyring: &dyn Keyring) -> Keys {
    let switches = Settings::load(settings);
    let mut keys = Keys {
        igdb: None,
        sgdb: None,
        steam_store: switches.enabled(STEAM_STORE),
        wikidata: switches.enabled(WIKIDATA),
        order: switches.order(),
        unavailable: Vec::new(),
    };
    for id in [IGDB, STEAMGRIDDB] {
        let Some(source) = super::source(id) else {
            continue;
        };
        let found = if switches.enabled(id) {
            match Metadata::keys(source, keyring).await {
                Ok(Some(found)) => Ok(found),
                Ok(None) => Err("account"),
                Err(_) => Err("keyring"),
            }
        } else {
            Err("account")
        };
        match (id, found) {
            (IGDB, Ok(k)) => keys.igdb = Some((k["client_id"].clone(), k["client_secret"].clone())),
            (STEAMGRIDDB, Ok(k)) => keys.sgdb = Some(k["api_key"].clone()),
            (_, Err(code)) => keys.unavailable.push((id, code)),
            _ => {}
        }
    }
    keys
}

pub(crate) struct Ctx {
    pub fetch: Fetch,
    pub tokens: Arc<Tokens>,
    pub cache: CoverCache,
    pub keys: Keys,
    /// The Steam app of the game being identified, when it is a Steam game: its logo is
    /// offered.
    pub steam_app: Option<u32>,
}

/// One art image offered: its art store id and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Art {
    pub id: String,
    pub source: &'static str,
    /// The art store id its full image has once chosen.
    pub full: String,
}

/// The reply of a search.
pub(crate) struct Searched {
    pub results: Vec<Value>,
    pub sources: Vec<&'static str>,
    pub unavailable: Vec<(&'static str, &'static str)>,
}

struct Found {
    source: &'static str,
    id: String,
    name: String,
    /// The name and the other names it is known by: what the query is scored against.
    names: Vec<String>,
    year: Option<i32>,
    platforms: Vec<String>,
    /// Cover URLs, the first that downloads is the thumbnail.
    covers: Vec<String>,
}

/// The pool of a search, duplicates (same source and id) dropped, scored against `query`:
/// weak matches dropped, best first (equal scores keep the owner's order of the sources and
/// each source's own order), at most `RESULTS`.
fn rank(query: &str, pool: Vec<Found>) -> Vec<Found> {
    let mut seen = std::collections::BTreeSet::new();
    let mut scored: Vec<(f64, Found)> = pool
        .into_iter()
        .filter(|found| seen.insert((found.source, found.id.clone())))
        .map(|found| (fuzzy::score(query, &found.names), found))
        .filter(|(score, _)| *score >= fuzzy::THRESHOLD)
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.truncate(RESULTS);
    scored.into_iter().map(|(_, found)| found).collect()
}

impl Ctx {
    pub(super) fn igdb(&self) -> Result<Igdb, Fail> {
        let (id, secret) = self
            .keys
            .igdb
            .as_ref()
            .ok_or(Fail::Unavailable("account"))?;
        Ok(Igdb::new(
            self.fetch.clone(),
            self.tokens.clone(),
            id,
            secret,
        ))
    }

    fn steam(&self, url: &str) -> Result<Value, Fail> {
        let fetched = (self.fetch)(&Request {
            method: "GET",
            url,
            allowed: &[STEAM_HOST],
            headers: &[],
            body: None,
            limit: 512 * 1024,
        });
        match fetched {
            Fetched::Body(bytes) => serde_json::from_slice(&bytes).map_err(|_| Fail::Connection),
            Fetched::Status(429) => Err(Fail::RateLimited),
            _ => Err(Fail::Connection),
        }
    }

    /// The art store id of the first of `urls` that is (or can be made) an image there, a
    /// PNG or WebP only for a `logo`.
    fn download_as(&self, urls: &[String], logo: bool) -> Option<String> {
        for url in urls {
            let id = CoverCache::art_id(url);
            if if logo {
                self.cache.has_logo(&id)
            } else {
                self.cache.has_art(&id)
            } {
                return Some(id);
            }
            if let Fetched::Body(image) = fetch_source_image(url, &*self.fetch)
                && let Some(id) = self.cache.keep_source_as(url, &image, logo)
            {
                return Some(id);
            }
        }
        None
    }

    /// `download` of each list, a few at a time, in order.
    pub(super) fn download_all(&self, lists: &[Vec<String>], logo: bool) -> Vec<Option<String>> {
        let mut out = Vec::with_capacity(lists.len());
        for chunk in lists.chunks(PARALLEL) {
            std::thread::scope(|scope| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|urls| scope.spawn(move || self.download_as(urls, logo)))
                    .collect();
                out.extend(handles.into_iter().map(|h| h.join().unwrap_or(None)));
            });
        }
        out
    }
}

/// The source's own search for `query`, then one search per prefix of its words
/// (`fuzzy::prefixes`): every game found, duplicates included. A prefix search that fails
/// ends the prefix searches and keeps what was found.
fn gather<T>(
    query: &str,
    mut find: impl FnMut(&str, bool) -> Result<Vec<T>, Fail>,
) -> Result<Vec<T>, Fail> {
    let mut found = find(query, false)?;
    for prefix in fuzzy::prefixes(query) {
        match find(&prefix, true) {
            Ok(more) => found.extend(more),
            Err(_) => break,
        }
    }
    Ok(found)
}

/// The games `query` names in every source that can search, pooled and ranked by one
/// local score (`fuzzy::score`): weak matches dropped, at most 20, best first.
pub(crate) fn search(ctx: &Ctx, query: &str) -> Searched {
    let mut unavailable = ctx.keys.unavailable.clone();
    unavailable.retain(|(source, _)| *source == IGDB);
    let mut pool: Vec<Found> = Vec::new();
    let mut sources = Vec::new();
    for source in ctx.keys.order.iter().copied() {
        let found: Result<Vec<Found>, Fail> = match source {
            IGDB if ctx.keys.igdb.is_some() => ctx.igdb().and_then(|mut client| {
                let list = gather(query, |text, part| {
                    let list = if part {
                        client.candidates_containing(text)
                    } else {
                        client.candidates(text)
                    };
                    list.map_err(Fail::from)
                })?;
                Ok(list
                    .into_iter()
                    .map(|c| Found {
                        source: IGDB,
                        id: c.id.to_string(),
                        names: std::iter::once(c.name.clone())
                            .chain(c.alternatives)
                            .collect(),
                        name: c.name,
                        year: c.year,
                        platforms: c.platforms,
                        covers: c
                            .cover
                            .map(|image| vec![igdb::image_url("t_cover_big", &image)])
                            .unwrap_or_default(),
                    })
                    .collect())
            }),
            STEAM_STORE if ctx.keys.steam_store => gather(query, |text, _| {
                ctx.steam(&cover_source::search_url(text))
                    .map(|reply| vec![reply])
            })
            .map(|replies| {
                replies
                    .iter()
                    .flat_map(cover_source::candidates)
                    .map(|(app, name)| Found {
                        source: STEAM_STORE,
                        id: app.to_string(),
                        names: vec![name.clone()],
                        name,
                        year: None,
                        platforms: vec!["PC".into()],
                        covers: cover_source::cover_urls(app).to_vec(),
                    })
                    .collect()
            }),
            _ => continue,
        };
        match found {
            Ok(list) => {
                sources.push(source);
                pool.extend(list);
            }
            Err(fail) => unavailable.push((source, fail.code())),
        }
    }
    let chosen = rank(query, pool);
    let covers: Vec<Vec<String>> = chosen.iter().map(|f| f.covers.clone()).collect();
    let thumbs = ctx.download_all(&covers, false);
    let results = chosen
        .into_iter()
        .zip(thumbs)
        .map(|(f, cover)| {
            json!({"source": f.source, "id": f.id, "name": f.name, "year": f.year,
                   "platforms": f.platforms, "cover": cover})
        })
        .collect();
    Searched {
        results,
        sources,
        unavailable,
    }
}

/// What a source says about one game.
pub(crate) struct Resolved {
    pub info: Info,
    pub game: u64,
    pub root: u64,
    /// The source's own image ids (IGDB).
    pub art: ArtIds,
}

fn number(id: &str) -> Result<u64, Fail> {
    id.parse()
        .map_err(|_| Fail::Invalid("The game id is not valid."))
}

pub(crate) fn resolve(ctx: &Ctx, source: &str, id: &str) -> Result<Resolved, Fail> {
    let game = number(id)?;
    match source {
        IGDB => {
            let mut client = ctx.igdb()?;
            let (info, cover, artworks) = client.details(game)?.ok_or(Fail::NotFound)?;
            let root = client.root(game).unwrap_or(game);
            Ok(Resolved {
                info,
                game,
                root,
                art: ArtIds {
                    cover,
                    background: artworks.into_iter().next(),
                },
            })
        }
        STEAM_STORE => {
            let url = format!("https://{STEAM_HOST}/api/appdetails?appids={game}&l=english");
            let reply = ctx.steam(&url)?;
            let data = &reply[game.to_string()];
            let data = data["success"]
                .as_bool()
                .filter(|ok| *ok)
                .map(|_| &data["data"])
                .ok_or(Fail::NotFound)?;
            let name = data["name"].as_str().ok_or(Fail::NotFound)?.to_owned();
            let year = data["release_date"]["date"]
                .as_str()
                .and_then(|date| {
                    date.split(|c: char| !c.is_ascii_digit())
                        .find(|w| w.len() == 4)
                })
                .and_then(|year| year.parse().ok());
            let words = |list: &Value, key: &str| -> Vec<String> {
                list.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|item| item[key].as_str().map(str::to_owned))
                    .collect()
            };
            Ok(Resolved {
                info: Info {
                    name,
                    summary: data["short_description"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned),
                    year,
                    genres: words(&data["genres"], "description"),
                    platforms: vec!["PC".into()],
                    slug: None,
                },
                game,
                root: game,
                art: ArtIds::default(),
            })
        }
        _ => Err(Fail::Invalid("Choose a source from the results.")),
    }
}

/// One image a source offers: a small copy to show and the full image to keep.
struct Offer {
    source: &'static str,
    thumb: String,
    full: String,
}

/// What every source offers for one game.
#[derive(Default)]
struct Offers {
    covers: Vec<Offer>,
    backgrounds: Vec<Offer>,
    logos: Vec<Offer>,
}

/// The covers, backgrounds and logos every source offers for the game `id` of `source`,
/// best first in the owner's order of the sources (what automatic matching would choose
/// comes first). No image is downloaded. A source that cannot answer adds nothing.
fn offers(ctx: &Ctx, source: &str, id: &str) -> Result<Offers, Fail> {
    let game = number(id)?;
    let mut name = String::new();
    let mut slug = None;
    let mut igdb_art: (Option<String>, Vec<String>) = (None, Vec::new());
    if source == IGDB
        && let Ok(mut client) = ctx.igdb()
        && let Ok(Some((info, cover, artworks))) = client.details(game)
    {
        name = info.name;
        slug = info.slug;
        igdb_art = (cover, artworks);
    }
    let store_app = (source == STEAM_STORE)
        .then(|| u32::try_from(game).ok().filter(|app| *app != 0))
        .flatten();
    let steam_app = store_app.map(|app| app.to_string());
    let mut offers = Offers::default();
    // The store has one size of each.
    let whole = |url: String| Offer {
        source: STEAM_STORE,
        thumb: url.clone(),
        full: url,
    };
    for from in ctx.keys.order.iter().copied() {
        match from {
            STEAMGRIDDB => {
                let Some(key) = &ctx.keys.sgdb else { continue };
                let mut client = Sgdb::new(ctx.fetch.clone(), key);
                let found = client
                    .game_for(
                        &steam_app
                            .iter()
                            .map(|app| igdb::steam_id(app))
                            .collect::<Vec<_>>(),
                        &name,
                    )
                    .ok()
                    .flatten();
                if let Some(found) = found {
                    let lists = [
                        (client.candidates(found, true), &mut offers.covers),
                        (client.candidates(found, false), &mut offers.backgrounds),
                        (client.logos(found), &mut offers.logos),
                    ];
                    for (images, list) in lists {
                        list.extend(images.unwrap_or_default().into_iter().map(|image| Offer {
                            source: STEAMGRIDDB,
                            thumb: image.thumb.unwrap_or_else(|| image.url.clone()),
                            full: image.url,
                        }));
                    }
                }
            }
            IGDB if source == IGDB => {
                let sized = |thumb: &str, full: &str, image: &String| Offer {
                    source: IGDB,
                    thumb: igdb::image_url(thumb, image),
                    full: igdb::image_url(full, image),
                };
                offers.covers.extend(
                    igdb_art
                        .0
                        .iter()
                        .map(|image| sized("t_cover_big", igdb::COVER_SIZE, image)),
                );
                offers.backgrounds.extend(
                    igdb_art
                        .1
                        .iter()
                        .map(|image| sized("t_screenshot_med", igdb::BACKGROUND_SIZE, image)),
                );
            }
            STEAM_STORE => {
                let store_app = store_app.filter(|_| ctx.keys.steam_store);
                if let Some(app) = store_app {
                    offers
                        .covers
                        .push(whole(cover_source::cover_urls(app)[0].clone()));
                    offers.backgrounds.push(whole(cover_source::hero_url(app)));
                }
                // A Steam game's own logo, else the store match's.
                if let Some(app) = ctx.steam_app.or(store_app) {
                    offers.logos.push(whole(cover_source::logo_url(app)));
                }
            }
            // By the IGDB candidate's slug, else the Steam app (the game's own or the
            // store candidate's).
            WIKIDATA if ctx.keys.wikidata => {
                let app = ctx.steam_app.or(store_app).map(|app| app.to_string());
                let ids = [
                    slug.as_deref().map(|slug| (wikidata::Kind::Igdb, slug)),
                    app.as_deref().map(|app| (wikidata::Kind::Steam, app)),
                ];
                let found = ids.into_iter().flatten().find_map(|(kind, id)| {
                    wikidata::query(&*ctx.fetch, kind, &[id]).ok()?.remove(id)
                });
                offers.logos.extend(found.map(|url| Offer {
                    source: WIKIDATA,
                    thumb: url.clone(),
                    full: url,
                }));
            }
            _ => {}
        }
    }
    offers.covers.truncate(ART);
    offers.backgrounds.truncate(ART);
    offers.logos.truncate(ART);
    Ok(offers)
}

/// The images `identity.art` lists for one game.
#[derive(Debug, Default)]
pub(crate) struct ArtLists {
    pub covers: Vec<Art>,
    pub backgrounds: Vec<Art>,
    pub logos: Vec<Art>,
}

/// `identity.art`: the covers, backgrounds and logos offered for the game `id` of `source`,
/// at most 24 each, as small copies downloaded into the art store (a logo only as a PNG or
/// WebP, its full image when the small copy is not one). The full image is downloaded only
/// once it is chosen (`identity.set`, `identity.edit`).
pub(crate) fn art(ctx: &Ctx, source: &str, id: &str) -> Result<ArtLists, Fail> {
    let offers = offers(ctx, source, id)?;
    let load = |list: Vec<Offer>, logo: bool| -> Vec<Art> {
        let urls: Vec<Vec<String>> = list
            .iter()
            .map(|o| {
                let mut urls = vec![o.thumb.clone()];
                if logo && o.full != o.thumb {
                    urls.push(o.full.clone());
                }
                urls
            })
            .collect();
        let mut seen = std::collections::BTreeSet::new();
        list.iter()
            .zip(ctx.download_all(&urls, logo))
            .filter_map(|(offer, id)| {
                Some(Art {
                    id: id?,
                    source: offer.source,
                    full: CoverCache::art_id(&offer.full),
                })
            })
            .filter(|art| seen.insert(art.id.clone()))
            .collect()
    };
    Ok(ArtLists {
        covers: load(offers.covers, false),
        backgrounds: load(offers.backgrounds, false),
        logos: load(offers.logos, true),
    })
}

/// The full image of the offer the owner named (by the id `identity.art` listed, or the
/// full image's own), downloaded into the art store: its id there. `None` when `named` is
/// not among `offers`; `Fail::Gone` when it is and cannot be downloaded.
fn keep(ctx: &Ctx, offers: &[Offer], named: &str, logo: bool) -> Result<Option<String>, Fail> {
    let Some(offer) = offers
        .iter()
        .find(|o| CoverCache::art_id(&o.thumb) == named || CoverCache::art_id(&o.full) == named)
    else {
        return Ok(None);
    };
    ctx.download_as(std::slice::from_ref(&offer.full), logo)
        .map(Some)
        .ok_or(Fail::Gone)
}

/// What `identity.art` marks as selected in `list`: the owner's image (`chosen`, by the id
/// the list shows it under) when the list is of the game's own match (`own`), else the
/// first offered, which is what automatic matching takes.
pub(crate) fn selected(chosen: Option<String>, own: bool, list: &[Art]) -> Option<String> {
    let first = || list.first().map(|art| art.id.clone());
    let Some(chosen) = chosen.filter(|_| own) else {
        return first();
    };
    let listed = list
        .iter()
        .find(|art| art.full == chosen || art.id == chosen)
        .map(|art| art.id.clone());
    Some(listed.unwrap_or(chosen))
}

/// `selected` of the logos: `None` too when the owner chose No logo for the game's own
/// match.
pub(crate) fn selected_logo(chosen: Option<Logo>, own: bool, list: &[Art]) -> Option<String> {
    match chosen.filter(|_| own) {
        Some(Logo::NoLogo) => None,
        Some(Logo::Art(id)) => selected(Some(id), true, list),
        None => selected(None, own, list),
    }
}

/// A logo the owner named: `None` absent (chosen automatically), `Some(None)` No logo, or
/// an image id.
pub(crate) type LogoNamed = Option<Option<String>>;

/// The cover, background and logo an edit names, as `chosen` resolves them.
pub(crate) type Picked = (Option<String>, Option<String>, Option<Logo>);

/// A manual record for a game chosen from the results, with the owner's title and art: the
/// images named must be among those offered for that game; one not named is the first
/// offered that downloads (a logo too, unless the owner chose No logo). The source's image
/// ids stay in `art` as the fallback of the art route.
#[allow(clippy::too_many_arguments)]
pub(crate) fn manual_from_source(
    ctx: &Ctx,
    source: &'static str,
    id: &str,
    title: Option<String>,
    cover: Option<String>,
    background: Option<String>,
    logo: LogoNamed,
    now: u64,
) -> Result<Record, Fail> {
    let resolved = resolve(ctx, source, id)?;
    let offers = offers(ctx, source, id)?;
    let pick = |named: Option<String>, offers: &[Offer], logo: bool| match named {
        Some(named) => keep(ctx, offers, &named, logo)?.map(Some).ok_or(Fail::Gone),
        None => Ok(offers
            .iter()
            .find_map(|offer| ctx.download_as(std::slice::from_ref(&offer.full), logo))),
    };
    let chosen = ArtIds {
        cover: pick(cover, &offers.covers, false)?,
        background: pick(background, &offers.backgrounds, false)?,
    };
    let logo = match logo {
        Some(None) => Some(Logo::NoLogo),
        named => pick(named.flatten(), &offers.logos, true)?.map(Logo::Art),
    };
    let mut record = Record::found(
        source,
        resolved.game,
        resolved.root,
        resolved.info,
        resolved.art,
        now,
    );
    record.matched = "manual".into();
    record.title = title;
    record.chosen = chosen;
    record.logo = logo;
    Ok(record)
}

/// The images an edit names, as art store ids to keep: an image offered for the record's
/// match (or a Steam game's own logo) is downloaded in full (again, when the background
/// pass deleted it); any other must be in the art store already (the image in use, an
/// owner's file), a logo as a PNG or WebP. The logo comes back as the choice to store
/// (`None`: not changed).
pub(crate) fn chosen(
    ctx: &Ctx,
    record: Option<&Record>,
    cover: Option<String>,
    background: Option<String>,
    logo: LogoNamed,
) -> Result<Picked, Fail> {
    let matched = record
        .filter(|record| !record.miss && matches!(record.source.as_str(), IGDB | STEAM_STORE))
        .and_then(|record| Some((record.source.as_str(), record.game?.to_string())));
    let named_logo = matches!(logo, Some(Some(_)));
    let offers = match matched {
        Some((source, id)) if cover.is_some() || background.is_some() || named_logo => {
            offers(ctx, source, &id)?
        }
        // No match: only a Steam game's own logo is offered ("0" is no store app).
        _ if named_logo && ctx.steam_app.is_some() => offers(ctx, STEAM_STORE, "0")?,
        _ => Offers::default(),
    };
    let pick =
        |named: Option<String>, offers: &[Offer], logo: bool| -> Result<Option<String>, Fail> {
            let Some(named) = named else { return Ok(None) };
            let stored = if logo {
                ctx.cache.has_logo(&named)
            } else {
                ctx.cache.has_art(&named)
            };
            match keep(ctx, offers, &named, logo)? {
                Some(id) => Ok(Some(id)),
                None if stored => Ok(Some(named)),
                None => Err(Fail::Gone),
            }
        };
    let logo = match logo {
        None => None,
        Some(None) => Some(Logo::NoLogo),
        Some(named) => pick(named, &offers.logos, true)?.map(Logo::Art),
    };
    Ok((
        pick(cover, &offers.covers, false)?,
        pick(background, &offers.backgrounds, false)?,
        logo,
    ))
}

/// The record after an edit: the existing match kept (a game without one becomes the
/// owner's own), the title, chosen images and logo changed.
pub(crate) fn edited(
    existing: Option<Record>,
    title: Option<String>,
    cover: Option<String>,
    background: Option<String>,
    logo: Option<Logo>,
    now: u64,
) -> Record {
    let mut record = existing
        .filter(|record| !record.miss)
        .unwrap_or_else(|| Record::owner(now));
    record.matched = "manual".into();
    if title.is_some() {
        record.title = title;
    }
    if cover.is_some() {
        record.chosen.cover = cover;
    }
    if background.is_some() {
        record.chosen.background = background;
    }
    if logo.is_some() {
        record.logo = logo;
    }
    record
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const TOKEN: &str = r#"{"access_token":"tok","expires_in":5000,"token_type":"bearer"}"#;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        data.extend(width.to_be_bytes());
        data.extend(height.to_be_bytes());
        data.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
        data
    }

    /// A fake network: IGDB, the Steam store, SteamGridDB and the image hosts.
    fn network(log: Arc<Mutex<Vec<String>>>) -> Fetch {
        Arc::new(move |request: &Request| {
            log.lock().unwrap().push(request.url.to_owned());
            let url = request.url;
            let body = |text: &str| Fetched::Body(text.as_bytes().to_vec());
            if url.contains("id.twitch.tv") {
                return body(TOKEN);
            }
            if url.contains("api.igdb.com") {
                let query = request.body.unwrap_or_default();
                return if query.starts_with("search") {
                    body(
                        r#"[{"id":1029,"name":"Zelda","first_release_date":912470400,"platforms":[{"name":"Nintendo 64"}],"cover":{"image_id":"co1"},"game_type":{"type":"Main Game"}},
                            {"id":5,"name":"Zelda Pack","game_type":{"type":"Pack"}}]"#,
                    )
                } else if query.contains("cover.image_id,artworks") {
                    body(
                        r#"[{"id":1029,"name":"Zelda","first_release_date":912470400,"cover":{"image_id":"co1"},"artworks":[{"image_id":"ar1"}]}]"#,
                    )
                } else {
                    body("[]")
                };
            }
            if url.contains("storesearch") {
                return body(
                    r#"{"items":[{"type":"app","name":"Zelda Clone","id":77},{"type":"sub","name":"x","id":1}]}"#,
                );
            }
            if url.contains("appdetails") {
                return body(
                    r#"{"77":{"success":true,"data":{"name":"Zelda Clone","release_date":{"date":"Nov 16, 2004"},"genres":[{"description":"Action"}],"short_description":"A clone."}}}"#,
                );
            }
            if url.contains("steamgriddb.com/api") {
                return if url.contains("search/autocomplete") {
                    body(r#"{"success":true,"data":[{"id":9,"name":"Zelda"}]}"#)
                } else if url.contains("logos/game/9") {
                    body(
                        r#"{"success":true,"data":[{"id":5,"url":"https://cdn2.steamgriddb.com/logo/c.svg","mime":"image/svg+xml"},
                            {"id":6,"url":"https://cdn2.steamgriddb.com/logo/j.png","thumb":"https://cdn2.steamgriddb.com/thumb/j.jpg"},
                            {"id":3,"url":"https://cdn2.steamgriddb.com/logo/c.png","thumb":"https://cdn2.steamgriddb.com/thumb/c.png"}]}"#,
                    )
                } else if url.contains("grids/game/9") {
                    body(
                        r#"{"success":true,"data":[{"id":1,"url":"https://cdn2.steamgriddb.com/grid/a.png","thumb":"https://cdn2.steamgriddb.com/thumb/a.jpg","width":600,"height":900}]}"#,
                    )
                } else {
                    body(
                        r#"{"success":true,"data":[{"id":2,"url":"https://cdn2.steamgriddb.com/hero/b.png","width":1920,"height":620}]}"#,
                    )
                };
            }
            if url.ends_with("library_hero.jpg") {
                return Fetched::Status(404);
            }
            if url.ends_with("/thumb/j.jpg") {
                return Fetched::Body(b"\xff\xd8\xff\xe0 a jpeg".to_vec());
            }
            // Every image: a PNG whose size depends on the URL.
            Fetched::Body(png(600 + url.len() as u32, 900))
        })
    }

    fn ctx(dir: &Path, igdb: bool, sgdb: bool, log: Arc<Mutex<Vec<String>>>) -> Ctx {
        Ctx {
            fetch: network(log),
            tokens: Arc::default(),
            cache: CoverCache::new(dir.join("art")),
            keys: Keys {
                igdb: igdb.then(|| ("client".into(), "secret".into())),
                sgdb: sgdb.then(|| "sgdb".into()),
                steam_store: true,
                wikidata: false,
                order: vec![STEAMGRIDDB, IGDB, STEAM_STORE],
                unavailable: if igdb {
                    vec![]
                } else {
                    vec![(IGDB, "account")]
                },
            },
            steam_app: None,
        }
    }

    #[test]
    fn search_merges_sources_caches_thumbnails_and_lists_a_source_without_keys() {
        let dir = tempfile::tempdir().unwrap();
        let log = Arc::default();
        let found = search(&ctx(dir.path(), true, false, log), "zelda");
        assert_eq!(found.sources, [IGDB, STEAM_STORE]);
        assert!(found.unavailable.is_empty());
        let names: Vec<_> = found
            .results
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["Zelda", "Zelda Clone"]);
        assert_eq!(found.results[0]["year"], 1998);
        assert_eq!(found.results[0]["platforms"][0], "Nintendo 64");
        // The thumbnail is in the art store and the art route would serve it.
        let cache = CoverCache::new(dir.path().join("art"));
        for result in &found.results {
            assert!(cache.has_art(result["cover"].as_str().unwrap()), "{result}");
        }
        // No IGDB key: not an error, listed as unavailable.
        let found = search(&ctx(dir.path(), false, false, Arc::default()), "zelda");
        assert_eq!(found.sources, [STEAM_STORE]);
        assert_eq!(found.unavailable, [(IGDB, "account")]);
        assert_eq!(found.results.len(), 1);
    }

    /// Recorded replies: IGDB answers its own search with games whose name holds the whole
    /// query (how it misses a typo), and `name ~ *"x"*` with those whose name or an
    /// alternative name holds `x`; the Steam store answers a term the same way.
    fn catalog(log: Arc<Mutex<Vec<String>>>) -> Fetch {
        const IGDB_GAMES: &[(u64, &str, &str)] = &[
            (1022, "The Legend of Zelda", ""),
            (
                1029,
                "The Legend of Zelda: Ocarina of Time",
                "OoT|Zelda no Densetsu: Toki no Ocarina",
            ),
            (1030, "The Legend of Zelda: Majora's Mask", "MM"),
            (2909, "The Legend of Zelda: Ocarina of Time 3D", "OoT 3D"),
            (1025, "Zelda II: The Adventure of Link", ""),
            (14593, "Hollow Knight", ""),
            (115289, "Hollow Knight: Silksong", ""),
            (71, "Portal", ""),
            (72, "Portal 2", ""),
            (8411, "Portal Knights", ""),
            (2155, "Time Crisis", ""),
            (25076, "Shoot Many Robots", ""),
        ];
        const STEAM_APPS: &[(u32, &str)] = &[
            (400, "Portal"),
            (620, "Portal 2"),
            (374040, "Portal Knights"),
            (367520, "Hollow Knight"),
            (1030300, "Hollow Knight: Silksong"),
        ];
        let holds = |name: &str, part: &str| name.to_lowercase().contains(&part.to_lowercase());
        Arc::new(move |request: &Request| {
            log.lock().unwrap().push(request.url.to_owned());
            let body = |value: Value| Fetched::Body(value.to_string().into_bytes());
            if request.url.contains("id.twitch.tv") {
                return Fetched::Body(TOKEN.as_bytes().to_vec());
            }
            if request.url.contains("api.igdb.com") {
                let query = request.body.unwrap_or_default();
                let quoted = |at: usize| query[at..].split('"').nth(1).unwrap_or_default();
                let (part, alternatives) = match query.strip_prefix("search ") {
                    Some(_) => (quoted(0), false),
                    None => (quoted(query.find('~').unwrap_or(0)), true),
                };
                let games: Vec<Value> = IGDB_GAMES
                    .iter()
                    .filter(|(_, name, other)| {
                        holds(name, part)
                            || (alternatives
                                && other.split('|').any(|o| !o.is_empty() && holds(o, part)))
                    })
                    .map(|(id, name, other)| {
                        let other: Vec<Value> = other
                            .split('|')
                            .filter(|o| !o.is_empty())
                            .map(|o| json!({"name": o}))
                            .collect();
                        json!({"id": id, "name": name, "alternative_names": other,
                               "game_type": {"type": "Main Game"}})
                    })
                    .collect();
                return body(json!(games));
            }
            if let Some(term) = request.url.split("term=").nth(1) {
                let term = term
                    .split('&')
                    .next()
                    .unwrap_or_default()
                    .replace("%20", " ");
                let items: Vec<Value> = STEAM_APPS
                    .iter()
                    .filter(|(_, name)| holds(name, &term))
                    .map(|(id, name)| json!({"type": "app", "id": id, "name": name}))
                    .collect();
                return body(json!({"items": items}));
            }
            Fetched::Body(png(600, 900))
        })
    }

    #[test]
    fn fuzzy_search_finds_the_must_pass_queries() {
        let dir = tempfile::tempdir().unwrap();
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        let mut ctx = ctx(dir.path(), true, false, Arc::default());
        ctx.fetch = catalog(log.clone());
        let names = |query: &str| -> Vec<String> {
            search(&ctx, query)
                .results
                .iter()
                .map(|r| r["name"].as_str().unwrap().to_owned())
                .collect()
        };
        let oot = "The Legend of Zelda: Ocarina of Time";
        for query in [
            "ocarina of tim",
            "ocarna of time",
            "zelda ocarina",
            "zelda oot",
            "legend zelda ocarina time",
        ] {
            let found = names(query);
            assert_eq!(
                found.first().map(String::as_str),
                Some(oot),
                "{query}: {found:?}"
            );
        }
        assert_eq!(
            names("hollow knigt")[..2],
            ["Hollow Knight", "Hollow Knight"]
        );
        assert_eq!(names("portal2")[..2], ["Portal 2", "Portal 2"]);
        // Both sources found it; each result is one source's game, best first.
        let found = search(&ctx, "portal2");
        assert_eq!(found.results[0]["source"], IGDB);
        assert_eq!(found.results[1]["source"], STEAM_STORE);
        assert!(found.results.len() <= RESULTS);
        assert!(names("xyzzy").is_empty());
        // At most 4 requests per source for a query of 3 long words and more.
        log.lock().unwrap().clear();
        names("legend zelda ocarina time");
        let log = log.lock().unwrap();
        let count = |host: &str| log.iter().filter(|url| url.contains(host)).count();
        assert_eq!((count("api.igdb.com"), count("storesearch")), (4, 4));
    }

    #[test]
    fn art_lists_follow_the_owners_order_and_are_stored() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), true, true, Arc::default());
        let ArtLists {
            covers,
            backgrounds,
            ..
        } = art(&ctx, IGDB, "1029").unwrap();
        assert_eq!(
            covers.iter().map(|a| a.source).collect::<Vec<_>>(),
            [STEAMGRIDDB, IGDB]
        );
        assert_eq!(
            backgrounds.iter().map(|a| a.source).collect::<Vec<_>>(),
            [STEAMGRIDDB, IGDB]
        );
        assert!(ctx.cache.has_art(&covers[0].id) && ctx.cache.has_art(&backgrounds[1].id));
        // A Steam store game: its library cover; its hero answered 404 and is left out.
        let ArtLists {
            covers,
            backgrounds,
            ..
        } = art(&ctx, STEAM_STORE, "77").unwrap();
        assert_eq!(covers.last().map(|a| a.source), Some(STEAM_STORE));
        assert!(backgrounds.iter().all(|a| a.source == STEAMGRIDDB));
    }

    #[test]
    fn a_manual_record_takes_the_sources_information_and_the_first_art() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), true, false, Arc::default());
        let record = manual_from_source(
            &ctx,
            IGDB,
            "1029",
            Some("My Zelda".into()),
            None,
            None,
            None,
            5,
        )
        .unwrap();
        assert_eq!(record.matched, "manual");
        assert_eq!(record.source, IGDB);
        assert_eq!(record.game, Some(1029));
        assert_eq!(record.info.as_ref().unwrap().name, "Zelda");
        assert_eq!(record.title.as_deref(), Some("My Zelda"));
        assert!(ctx.cache.has_art(record.chosen.cover.as_deref().unwrap()));
        assert_eq!(record.art.cover.as_deref(), Some("co1"));
        assert!(record.identity_key().is_some());
        // The Steam store: appdetails gives the year and genres.
        let record =
            manual_from_source(&ctx, STEAM_STORE, "77", None, None, None, None, 5).unwrap();
        assert_eq!(record.info.as_ref().unwrap().year, Some(2004));
        assert_eq!(record.identity_key().as_deref(), Some("steam-store:77"));
        // The offer downloads small copies only; the full image comes when it is chosen,
        // also after the background pass deleted the copy.
        let log = Arc::new(Mutex::new(Vec::new()));
        let dir = tempfile::tempdir().unwrap();
        let ctx = self::ctx(dir.path(), true, true, log.clone());
        let ArtLists {
            covers,
            backgrounds,
            ..
        } = art(&ctx, IGDB, "1029").unwrap();
        let asked = |part: &str| log.lock().unwrap().iter().any(|url| url.contains(part));
        assert!(asked("t_cover_big/") && asked("t_screenshot_med/") && asked("/thumb/a.jpg"));
        assert!(!asked("t_cover_big_2x") && !asked("t_1080p") && !asked("/grid/a.png"));
        ctx.cache
            .prune_sources(&Default::default(), &Default::default());
        let (grid, artwork) = (&covers[0], &backgrounds[1]);
        let record = manual_from_source(
            &ctx,
            IGDB,
            "1029",
            None,
            Some(grid.id.clone()),
            Some(artwork.id.clone()),
            None,
            5,
        )
        .unwrap();
        assert_eq!(record.chosen.cover.as_ref(), Some(&grid.full));
        assert_eq!(record.chosen.background.as_ref(), Some(&artwork.full));
        assert!(asked("/grid/a.png") && asked("t_1080p") && !asked("t_cover_big_2x"));
        assert!(ctx.cache.has_art(&grid.full) && ctx.cache.has_art(&artwork.full));
        // An image offered for another game, or unknown, is refused.
        let other = art(&ctx, STEAM_STORE, "77").unwrap().covers.pop().unwrap();
        assert_eq!(other.source, STEAM_STORE);
        for id in [other.id, "ab".repeat(32)] {
            assert_eq!(
                manual_from_source(&ctx, IGDB, "1029", None, Some(id), None, None, 5).err(),
                Some(Fail::Gone)
            );
        }
        // An edit: an offered image of the record's match is downloaded again in full, an
        // image in the store is kept as it is, anything else is refused.
        ctx.cache
            .prune_sources(&Default::default(), &Default::default());
        let picked = chosen(&ctx, Some(&record), Some(grid.id.clone()), None, None).unwrap();
        assert_eq!(picked, (Some(grid.full.clone()), None, None));
        assert!(ctx.cache.has_art(&grid.full));
        let own = Record::owner(1);
        let kept = chosen(&ctx, Some(&own), None, Some(grid.full.clone()), None).unwrap();
        assert_eq!(kept, (None, Some(grid.full.clone()), None));
        assert_eq!(
            chosen(&ctx, Some(&own), Some(grid.id.clone()), None, None).err(),
            Some(Fail::Gone)
        );
        assert_eq!(chosen(&ctx, None, None, None, None), Ok((None, None, None)));
        // Selected: the owner's image under the id its list shows, only for the game's own
        // match; for another candidate, or with no choice, the first offered.
        let mine = Some(grid.full.clone());
        assert_eq!(selected(mine.clone(), true, &covers), Some(grid.id.clone()));
        let others = art(&ctx, STEAM_STORE, "77").unwrap().covers;
        assert_eq!(
            selected(mine.clone(), false, &others),
            Some(others[0].id.clone())
        );
        assert_eq!(selected(None, true, &covers), Some(covers[0].id.clone()));
        assert_eq!(selected(mine.clone(), true, &[]), mine);
        assert_eq!(selected(None, true, &[]), None);
        assert_eq!(
            resolve(&ctx, "nope", "1").err(),
            Some(Fail::Invalid("Choose a source from the results."))
        );
        assert!(matches!(
            resolve(&ctx, IGDB, "x").err(),
            Some(Fail::Invalid(_))
        ));
    }

    #[test]
    fn an_igdb_candidate_offers_wikidatas_logo_by_its_slug() {
        let dir = tempfile::tempdir().unwrap();
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        let mut ctx = ctx(dir.path(), true, false, log.clone());
        let others = ctx.fetch.clone();
        let queries = log.clone();
        let logo = "https://commons.wikimedia.org/wiki/Special:FilePath/Zelda_logo.svg?width=640";
        ctx.fetch = Arc::new(move |request: &Request| {
            let body = |text: &str| Fetched::Body(text.as_bytes().to_vec());
            if request
                .url
                .starts_with("https://query.wikidata.org/sparql?query=")
            {
                queries.lock().unwrap().push(request.url.to_owned());
                return if request.url.contains("%22the-legend-of-zelda%22") {
                    body(
                        r#"{"results":{"bindings":[{"id":{"value":"the-legend-of-zelda"},
                        "logo":{"value":"http://commons.wikimedia.org/wiki/Special:FilePath/Zelda%20logo.svg"}}]}}"#,
                    )
                } else {
                    body(r#"{"results":{"bindings":[]}}"#)
                };
            }
            if request
                .body
                .is_some_and(|q| q.contains("cover.image_id,artworks"))
            {
                return body(
                    r#"[{"id":1029,"name":"Zelda","slug":"the-legend-of-zelda","cover":{"image_id":"co1"}}]"#,
                );
            }
            others(request)
        });
        // Off: nothing asked.
        let lists = art(&ctx, IGDB, "1029").unwrap();
        assert!(lists.logos.is_empty());
        ctx.keys.wikidata = true;
        ctx.keys.order = vec![WIKIDATA, IGDB, STEAM_STORE, STEAMGRIDDB];
        let lists = art(&ctx, IGDB, "1029").unwrap();
        assert_eq!(lists.logos.len(), 1);
        assert_eq!(lists.logos[0].source, WIKIDATA);
        assert_eq!(lists.logos[0].full, CoverCache::art_id(logo));
        assert!(ctx.cache.has_logo(&lists.logos[0].id));
        // A Steam store candidate is looked up by its app id.
        let store = art(&ctx, STEAM_STORE, "77").unwrap();
        assert!(store.logos.iter().all(|a| a.source == STEAM_STORE));
        let asked = log.lock().unwrap().clone();
        let queries: Vec<_> = asked.iter().filter(|u| u.contains("wikidata")).collect();
        assert_eq!(queries.len(), 2, "{queries:?}");
        assert!(queries[1].contains("P1733") && queries[1].contains("%2277%22"));
    }

    #[test]
    fn logos_are_offered_chosen_first_and_no_logo_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = ctx(dir.path(), true, true, Arc::default());
        let logo_id = |url: &str| CoverCache::art_id(url);
        let (sgdb_png, sgdb_j) = (
            "https://cdn2.steamgriddb.com/logo/c.png",
            "https://cdn2.steamgriddb.com/logo/j.png",
        );
        // SteamGridDB's, never the SVG; a JPEG small copy gives way to the full PNG.
        let lists = art(&ctx, IGDB, "1029").unwrap();
        let ids: Vec<&str> = lists.logos.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                &*logo_id(sgdb_j),
                &*logo_id("https://cdn2.steamgriddb.com/thumb/c.png")
            ]
        );
        assert!(lists.logos.iter().all(|a| ctx.cache.has_logo(&a.id)));
        // A Steam store match, and a Steam game, offer Steam's logo too.
        let steam = |app: u32| cover_source::logo_url(app);
        let store = art(&ctx, STEAM_STORE, "77").unwrap();
        assert_eq!(store.logos.last().unwrap().full, logo_id(&steam(77)));
        ctx.steam_app = Some(620);
        let own = art(&ctx, IGDB, "1029").unwrap();
        assert_eq!(own.logos.last().unwrap().full, logo_id(&steam(620)));
        // Selected: the owner's, none for No logo, else the first.
        let list = &lists.logos;
        assert_eq!(selected_logo(None, true, list), Some(list[0].id.clone()));
        assert_eq!(selected_logo(Some(Logo::NoLogo), true, list), None);
        assert_eq!(
            selected_logo(Some(Logo::NoLogo), false, list),
            Some(list[0].id.clone())
        );
        let mine = Logo::Art(logo_id(sgdb_png));
        assert_eq!(
            selected_logo(Some(mine.clone()), true, list),
            Some(list[1].id.clone())
        );
        // Set: the first logo by default, No logo, or one named.
        let set =
            |logo: LogoNamed| manual_from_source(&ctx, IGDB, "1029", None, None, None, logo, 5);
        assert_eq!(set(None).unwrap().logo, Some(Logo::Art(logo_id(sgdb_j))));
        assert_eq!(set(Some(None)).unwrap().logo, Some(Logo::NoLogo));
        let named = set(Some(Some(list[1].id.clone()))).unwrap();
        assert_eq!(named.logo, Some(mine.clone()));
        assert!(ctx.cache.has_logo(&logo_id(sgdb_png)));
        assert_eq!(set(Some(Some("ab".repeat(32)))).err(), Some(Fail::Gone));
        // Edit: an offered logo, No logo, or a stored PNG; never a stored JPEG.
        let (_, _, logo) = chosen(
            &ctx,
            Some(&named),
            None,
            None,
            Some(Some(list[0].id.clone())),
        )
        .unwrap();
        assert_eq!(logo, Some(Logo::Art(logo_id(sgdb_j))));
        assert_eq!(
            chosen(&ctx, Some(&named), None, None, Some(None))
                .unwrap()
                .2,
            Some(Logo::NoLogo)
        );
        let jpeg = ctx
            .cache
            .keep_source(
                "https://cdn2.steamgriddb.com/thumb/j.jpg",
                b"\xff\xd8\xff\xe0 a jpeg",
            )
            .unwrap();
        let owner = Record::owner(1);
        assert_eq!(
            chosen(&ctx, Some(&owner), None, None, Some(Some(jpeg))).err(),
            Some(Fail::Gone)
        );
        let stored = logo_id(sgdb_png);
        assert_eq!(
            chosen(&ctx, Some(&owner), None, None, Some(Some(stored.clone())))
                .unwrap()
                .2,
            Some(Logo::Art(stored))
        );
        // A Steam game without a match: its own logo is offered for an edit.
        let (_, _, logo) = chosen(
            &ctx,
            Some(&owner),
            None,
            None,
            Some(Some(logo_id(&steam(620)))),
        )
        .unwrap();
        assert_eq!(logo, Some(Logo::Art(logo_id(&steam(620)))));
        // The edited record keeps a logo not named, and takes one named.
        let kept = edited(Some(named.clone()), None, None, None, None, 2);
        assert_eq!(kept.logo, Some(mine));
        assert_eq!(
            edited(Some(named), None, None, None, Some(Logo::NoLogo), 2).logo,
            Some(Logo::NoLogo)
        );
    }

    #[test]
    fn an_edit_keeps_the_match_and_a_game_without_one_becomes_the_owners() {
        let own = edited(
            None,
            Some("Mine".into()),
            Some("c".repeat(64)),
            None,
            None,
            3,
        );
        assert_eq!(
            (own.matched.as_str(), own.source.as_str()),
            ("manual", "owner")
        );
        assert!(!own.miss && own.game.is_none());
        assert_eq!(own.title.as_deref(), Some("Mine"));
        let matched = Record::found("igdb", 5, 5, Info::default(), ArtIds::default(), 1);
        let kept = edited(Some(matched), None, None, Some("d".repeat(64)), None, 9);
        assert_eq!(
            (kept.source.as_str(), kept.game, kept.matched.as_str()),
            ("igdb", Some(5), "manual")
        );
        assert_eq!(kept.chosen.background.as_deref(), Some(&*"d".repeat(64)));
        // A definite miss is replaced, not kept.
        assert_eq!(
            edited(Some(Record::missed("igdb", 1)), None, None, None, None, 2).source,
            "owner"
        );
    }
}
