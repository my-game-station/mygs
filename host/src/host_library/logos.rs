//! A game's automatic logo, taken by the background pass: SteamGridDB's, Steam's and Wikidata's in the owner's order of the sources.
//! Wikidata's is found by the game's IGDB slug, else its Steam app. A Steam logo
//! comes from the client's cache on disk, else Steam's CDN; a game with no Steam logo of
//! its own (a demo, a test server, a game of another store) borrows the logo of the Steam
//! app whose name is exactly its own (the store search, while the `steam-store` switch is
//! on). A game that found none is looked at again after a week; a logo once taken, and the
//! owner's choice (No logo too), are never replaced.
use super::cover_source::{self, CoverCache, logo_url};
use super::files::{Fetched, STEAM_ART_LIMIT, logo_image, read_beneath};
use super::{COVER_FAILURE_LIMIT, Downloads};
use crate::metadata::identity::IdentityStore;
use crate::metadata::igdb::Variant;
use crate::metadata::wikidata::Lookup;
use crate::metadata::{LogoFrom, MatchRun, STEAM_STORE, WIKIDATA, steam_app, wikidata_ids};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// A Steam app's logo on the store asset host (where `shared.cloudflare.steamstatic.com`
/// redirects).
fn store_logo_url(app: u32, path: &str) -> String {
    format!("https://shared.steamstatic.com/store_item_assets/steam/apps/{app}/{path}")
}

/// What one try came to.
enum Got {
    /// A logo is on disk under this art store id.
    Logo(String),
    /// Definitely none here.
    None,
    /// Not known (a network error, 429, 5xx, a full disk): nothing is remembered.
    Unsure,
}

/// The Steam client cache's logo of `app` (PNG or WebP): `<app>/logo.png`, `logo.png` in
/// a hashed sub-folder of it, or the older `<app>_logo.png`, under any root.
fn cached_steam_logo(roots: &[PathBuf], app: u32) -> Option<Vec<u8>> {
    let dir = format!("appcache/librarycache/{app}");
    roots.iter().find_map(|root| {
        let mut files = vec![format!("{dir}/logo.png")];
        // `file_type` does not follow links: a linked folder is not read.
        let mut folders: Vec<String> = std::fs::read_dir(root.join(&dir))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
            .collect();
        folders.sort();
        files.extend(
            folders
                .iter()
                .map(|folder| format!("{dir}/{folder}/logo.png")),
        );
        files.push(format!("appcache/librarycache/{app}_logo.png"));
        files
            .iter()
            .find_map(|file| read_beneath(root, file, STEAM_ART_LIMIT).filter(|d| logo_image(d)))
    })
}

/// One download, counted toward the pass's back-off like the other source images.
fn try_download(
    downloads: &mut Downloads,
    download: &mut dyn FnMut(&str) -> Fetched,
    url: &str,
) -> Result<Option<Vec<u8>>, ()> {
    if downloads.ended {
        return Err(());
    }
    match download(url) {
        Fetched::Body(data) => {
            downloads.failures = 0;
            Ok(Some(data))
        }
        Fetched::Status(404 | 410) | Fetched::Unusable => Ok(None),
        Fetched::Status(429 | 500..=599) => {
            downloads.ended = true;
            Err(())
        }
        Fetched::Failed | Fetched::Status(_) => {
            downloads.failures += 1;
            downloads.ended = downloads.failures >= COVER_FAILURE_LIMIT;
            Err(())
        }
    }
}

/// Keep `data` as the image of `url` when it is a logo.
fn keep(cache: &CoverCache, url: &str, data: &[u8]) -> Got {
    if !logo_image(data) {
        return Got::None;
    }
    match cache.store_source(url, data) {
        Some(()) => Got::Logo(CoverCache::art_id(url)),
        None => Got::Unsure,
    }
}

/// The logo named in Steam appinfo, from disk or the store asset CDN. Fall back to the
/// fixed client cache names and CDN URLs when the named logo is unavailable.
fn steam_logo(
    ctx: &Ctx,
    downloads: &mut Downloads,
    download: &mut dyn FnMut(&str) -> Fetched,
    app: u32,
) -> Got {
    if let Some(path) = ctx.named_logo(app) {
        let url = store_logo_url(app, path);
        let art = CoverCache::art_id(&url);
        if ctx.cache.has_logo(&art) {
            return Got::Logo(art);
        }
        let file = format!("appcache/librarycache/{app}/{path}");
        if let Some(data) = ctx.roots.iter().find_map(|root| {
            read_beneath(root, &file, STEAM_ART_LIMIT).filter(|data| logo_image(data))
        }) {
            return keep(ctx.cache, &url, &data);
        }
        match try_download(downloads, download, &url) {
            Ok(Some(data)) => match keep(ctx.cache, &url, &data) {
                Got::None => {}
                got => return got,
            },
            Ok(None) => {}
            Err(()) => return Got::Unsure,
        }
    }
    let key = logo_url(app);
    if ctx.cache.has_logo(&CoverCache::art_id(&key)) {
        return Got::Logo(CoverCache::art_id(&key));
    }
    if let Some(data) = cached_steam_logo(ctx.roots, app) {
        return keep(ctx.cache, &key, &data);
    }
    for url in [store_logo_url(app, "logo.png"), key.clone()] {
        match try_download(downloads, download, &url) {
            Ok(Some(data)) => match keep(ctx.cache, &key, &data) {
                Got::None => continue,
                got => return got,
            },
            Ok(None) => {}
            Err(()) => return Got::Unsure,
        }
    }
    Got::None
}

/// The Steam app whose name is exactly `name`'s (case, punctuation, `™ ® ©` and a demo
/// or test-server tail ignored), not `own`.
fn app_by_name(
    downloads: &mut Downloads,
    download: &mut dyn FnMut(&str) -> Fetched,
    name: &str,
    own: Option<u32>,
) -> Result<Option<u32>, ()> {
    let key = cover_source::name_key(name);
    if !cover_source::searchable(&key) {
        return Ok(None);
    }
    let Some(reply) = try_download(downloads, download, &cover_source::search_url(name))? else {
        return Ok(None);
    };
    let results = serde_json::from_slice::<serde_json::Value>(&reply)
        .ok()
        .filter(|results| results["items"].is_array())
        .ok_or(())?;
    let found = cover_source::pick(&results, &key).filter(|app| Some(*app) != own);
    // Another edition of the same game ("Tomb Raider GOTY Edition": "Tomb Raider").
    let (title, edition) = super::title_key::title_parts(name);
    if found.is_some() || title.is_empty() {
        return Ok(found);
    }
    let reply = if edition.is_some() {
        try_download(downloads, download, &cover_source::search_url(&title))?
    } else {
        Some(reply)
    };
    let Some(reply) = reply else {
        return Ok(None);
    };
    let results = serde_json::from_slice::<serde_json::Value>(&reply).map_err(|_| ())?;
    Ok(same_title(&results, &title).filter(|app| Some(*app) != own))
}

/// The first Steam app in `results` whose name, without an edition, is `title`.
fn same_title(results: &serde_json::Value, title: &str) -> Option<u32> {
    results["items"].as_array()?.iter().find_map(|item| {
        let name = item["name"].as_str()?;
        let id = u32::try_from(item["id"].as_u64()?).ok()?;
        (item["type"] == "app" && id > 0 && super::title_key::title_parts(name).0 == title)
            .then_some(id)
    })
}

/// Wikidata's logo of `variant`: by its IGDB slug, else its Steam app.
fn wikidata_logo(
    ctx: &Ctx,
    lookup: &RefCell<Lookup>,
    downloads: &mut Downloads,
    download: &mut dyn FnMut(&str) -> Fetched,
    variant: &Variant,
) -> Got {
    for (kind, id) in wikidata_ids(variant, ctx.store.get(&variant.id).as_ref()) {
        let url = match lookup.borrow_mut().logo(kind, &id) {
            Ok(Some(url)) => url,
            Ok(None) => continue,
            // A 429 or a failure is not a miss.
            Err(_) => return Got::Unsure,
        };
        if ctx.cache.has_logo(&CoverCache::art_id(&url)) {
            return Got::Logo(CoverCache::art_id(&url));
        }
        match try_download(downloads, download, &url) {
            Ok(Some(data)) => match keep(ctx.cache, &url, &data) {
                Got::None => {}
                got => return got,
            },
            Ok(None) => {}
            Err(()) => return Got::Unsure,
        }
    }
    Got::None
}

/// What a logo step reads besides the game.
pub(crate) struct Ctx<'a, 'f> {
    pub store: &'a IdentityStore,
    pub cache: &'a CoverCache,
    /// The Steam roots whose client cache is read.
    pub roots: &'a [PathBuf],
    pub steam_assets: &'a BTreeMap<String, mygs_store_steam::LibraryAssets>,
    /// The owner's `steam-store` switch: the search by name runs only while it is on.
    pub by_name: bool,
    /// The pass's Wikidata lookups, while the owner's `wikidata` switch is on.
    pub wikidata: Option<&'a RefCell<Lookup<'f>>>,
    /// The owner's order of the sources, for a pass without an online source with keys.
    pub order: &'a [&'static str],
}

impl Ctx<'_, '_> {
    fn named_logo(&self, app: u32) -> Option<&str> {
        self.steam_assets
            .get(&app.to_string())?
            .logo
            .as_deref()
            .filter(|path| *path != "logo.png")
    }
}

/// Take the logo at `url`, which the source entry of game `id` names, when the game needs one.
/// One that is not there is not asked again for a day, and the other sources go on.
pub(crate) fn listed_logo_step(
    store: &IdentityStore,
    cache: &CoverCache,
    downloads: &mut Downloads,
    id: &str,
    url: &str,
) {
    let now = crate::metadata::now();
    let dead = format!("own:logo:{url}");
    if !store.needs_logo_for(id, now, Some(url)) || cache.known(&dead) {
        return;
    }
    let art = CoverCache::art_id(url);
    let got = if cache.has_logo(&art) {
        Got::Logo(art)
    } else {
        let mut fetch = |url: &str| {
            cover_source::throttle();
            super::files::fetch_public_art(url)
        };
        match try_download(downloads, &mut fetch, url) {
            Ok(Some(data)) => keep(cache, url, &data),
            Ok(None) => Got::None,
            Err(()) => Got::Unsure,
        }
    };
    match got {
        Got::Logo(art) => {
            if !store.take_logo(id, art.clone()) {
                store.keep_logo(id, Some(art), now, None);
            }
            downloads.stored.push("logo");
        }
        Got::None => {
            cache.store(&dead, None);
        }
        Got::Unsure => {}
    }
}

/// Take a logo for `variant` when it needs one: the first of its sources, in the owner's
/// order (`run`'s; Wikidata and Steam without one). A match with no logo takes it on its record,
/// any other game as its automatic logo. Nothing found, with every answer definite, is
/// remembered for a week.
pub(crate) fn logo_step(
    mut run: Option<&mut MatchRun>,
    ctx: &Ctx,
    downloads: &mut Downloads,
    variant: &Variant,
    download: &mut dyn FnMut(&str) -> Fetched,
) {
    let now = crate::metadata::now();
    let record = ctx.store.get(&variant.id);
    let steam = steam_app(variant, record.as_ref());
    let steam_asset = steam
        .filter(|_| ctx.order.contains(&STEAM_STORE))
        .and_then(|app| Some(store_logo_url(app, ctx.named_logo(app)?)));
    if !ctx
        .store
        .needs_logo_for(&variant.id, now, steam_asset.as_deref())
    {
        return;
    }
    let sources = match run.as_deref_mut() {
        Some(run) => run.logos_wanted(variant),
        None => ctx
            .order
            .iter()
            .filter_map(|source| match *source {
                WIKIDATA => Some(LogoFrom::Wikidata),
                STEAM_STORE => Some(LogoFrom::Steam(steam)),
                _ => None,
            })
            .collect(),
    };
    let mut got = Got::None;
    for source in sources {
        got = match source {
            LogoFrom::Url(url) if ctx.cache.has_logo(&CoverCache::art_id(&url)) => {
                Got::Logo(CoverCache::art_id(&url))
            }
            LogoFrom::Url(url) => {
                let got = match try_download(downloads, download, &url) {
                    Ok(Some(data)) => keep(ctx.cache, &url, &data),
                    Ok(None) => Got::None,
                    Err(()) => Got::Unsure,
                };
                // Gone or not a PNG or WebP: never taken again for this game.
                if let (Got::None, Some(run)) = (&got, run.as_deref_mut()) {
                    run.refuse(variant, &url);
                }
                got
            }
            LogoFrom::Steam(app) => {
                let own = match app {
                    Some(app) => steam_logo(ctx, downloads, download, app),
                    None => Got::None,
                };
                match own {
                    Got::None if ctx.by_name => {
                        match app_by_name(downloads, download, &variant.name, app) {
                            Ok(Some(other)) => steam_logo(ctx, downloads, download, other),
                            Ok(None) => Got::None,
                            Err(()) => Got::Unsure,
                        }
                    }
                    got => got,
                }
            }
            LogoFrom::Wikidata => match ctx.wikidata {
                Some(lookup) => wikidata_logo(ctx, lookup, downloads, download, variant),
                None => Got::None,
            },
        };
        if !matches!(got, Got::None) {
            break;
        }
    }
    match got {
        Got::Logo(art) => {
            if !ctx.store.take_logo(&variant.id, art.clone()) {
                ctx.store.keep_logo(&variant.id, Some(art), now, None);
            }
            if let Some(run) = run {
                run.note_art();
            }
            downloads.stored.push("logo");
        }
        Got::None => ctx
            .store
            .keep_logo(&variant.id, None, now, steam_asset.as_deref()),
        Got::Unsure => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::identity::{self, Logo, Record};

    #[test]
    fn another_edition_on_steam_lends_its_logo() {
        let items = |names: &[(&str, u64)]| serde_json::json!({"items": names.iter().map(|(n, id)| serde_json::json!({"type": "app", "name": n, "id": id})).collect::<Vec<_>>()});
        let steam = items(&[
            ("Grand Theft Auto V Legacy", 271590),
            ("Grand Theft Auto IV", 12210),
        ]);
        assert_eq!(same_title(&steam, "grand theft auto v"), Some(271590));
        let steam = items(&[
            ("Tomb Raider", 203160),
            ("Shadow of the Tomb Raider", 750920),
        ]);
        let (title, _) =
            super::super::title_key::title_parts("Tomb Raider GAME OF THE YEAR EDITION");
        assert_eq!(same_title(&steam, &title), Some(203160));
        assert_eq!(
            same_title(&items(&[("Tomb Raider Legend", 7000)]), "tomb raider"),
            None
        );
    }
    use std::os::unix::fs::PermissionsExt;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n a logo";

    struct Fixture {
        dir: tempfile::TempDir,
        store: IdentityStore,
        cache: CoverCache,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = IdentityStore::load(identity::path(dir.path()));
        let cache = CoverCache::new(dir.path().join("art"));
        Fixture { dir, store, cache }
    }

    fn steam(app: &str, name: &str) -> Variant {
        Variant {
            id: format!("steam:{app}"),
            name: name.into(),
            platform: "pc".into(),
            store_ids: vec![crate::metadata::igdb::steam_id(app)],
            own_background: true,
        }
    }

    fn epic(name: &str) -> Variant {
        Variant {
            id: "epic:x".into(),
            name: name.into(),
            platform: "pc".into(),
            store_ids: Vec::new(),
            own_background: true,
        }
    }

    #[test]
    fn a_source_entrys_logo_is_taken_unless_the_owner_chose() {
        let f = fixture();
        let url = "https://pictures.example/logo.png";
        let art = CoverCache::art_id(url);
        f.cache.store_source(url, PNG).unwrap();
        let mut downloads = Downloads::default();
        // Looked for under its old name a moment ago, and none found.
        f.store.keep_logo("x/x", None, crate::metadata::now(), None);
        listed_logo_step(&f.store, &f.cache, &mut downloads, "x/x", url);
        assert_eq!(f.store.logo("x/x"), Some(art));
        // No logo is the owner's choice.
        let mut record = Record::owner(1);
        record.logo = Some(Logo::NoLogo);
        f.store.remember("y/y", record);
        listed_logo_step(&f.store, &f.cache, &mut downloads, "y/y", url);
        assert_eq!(f.store.logo("y/y"), None);
        // One found missing is not asked again (a request here would fail the test).
        crate::host_library::files::NO_FETCH.set(true);
        let gone = "https://pictures.example/gone.png";
        f.cache.store(&format!("own:logo:{gone}"), None);
        listed_logo_step(&f.store, &f.cache, &mut downloads, "z/z", gone);
        assert_eq!(f.store.logo("z/z"), None);
        crate::host_library::files::NO_FETCH.set(false);
    }

    fn search(items: &[(u32, &str)]) -> Fetched {
        let items: Vec<_> = items
            .iter()
            .map(|(id, name)| serde_json::json!({"type": "app", "id": id, "name": name}))
            .collect();
        Fetched::Body(
            serde_json::json!({ "items": items })
                .to_string()
                .into_bytes(),
        )
    }

    /// One step with no online source on (Steam alone); the URLs asked, in order.
    fn step(
        f: &Fixture,
        roots: &[PathBuf],
        by_name: bool,
        variant: &Variant,
        answer: impl Fn(&str) -> Fetched,
    ) -> (Vec<String>, Downloads) {
        let mut asked = Vec::new();
        let mut downloads = Downloads::default();
        let ctx = Ctx {
            store: &f.store,
            cache: &f.cache,
            roots,
            steam_assets: &BTreeMap::new(),
            by_name,
            wikidata: None,
            order: &[STEAM_STORE],
        };
        logo_step(None, &ctx, &mut downloads, variant, &mut |url| {
            asked.push(url.to_owned());
            answer(url)
        });
        (asked, downloads)
    }

    fn logo_of(f: &Fixture, id: &str) -> Option<Vec<u8>> {
        f.cache.art(&f.store.logo(id)?)
    }

    #[test]
    fn an_unmatched_steam_game_takes_steam_logo_from_the_cdn() {
        let f = fixture();
        let game = steam("1147940", "3dSen");
        let cdn = "https://cdn.cloudflare.steamstatic.com/steam/apps/1147940/logo.png";
        let (asked, downloads) = step(&f, &[], false, &game, |url| match url {
            url if url == cdn => Fetched::Body(PNG.to_vec()),
            _ => Fetched::Status(404),
        });
        assert_eq!(
            asked,
            [
                "https://shared.steamstatic.com/store_item_assets/steam/apps/1147940/logo.png",
                cdn
            ]
        );
        assert_eq!(downloads.stored, ["logo"]);
        assert_eq!(f.store.logo("steam:1147940"), Some(CoverCache::art_id(cdn)));
        assert_eq!(logo_of(&f, "steam:1147940").unwrap(), PNG);
        // Private, and kept when the pass prunes its downloads.
        let file = f
            .dir
            .path()
            .join(format!("art/{}.source", CoverCache::art_id(cdn)));
        let mode = std::fs::metadata(file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(f.store.chosen_ids().contains(&CoverCache::art_id(cdn)));
        // Taken once: nothing more is asked.
        let (asked, _) = step(&f, &[], false, &game, |_| panic!("asked again"));
        assert!(asked.is_empty());
    }

    #[test]
    fn a_named_steam_logo_retries_a_persisted_legacy_miss() {
        let mut f = fixture();
        let game = steam("7", "Fixture");
        let now = crate::metadata::now();
        let file = identity::path(f.dir.path());
        std::fs::write(
            &file,
            serde_json::json!({
                "version": 1,
                "games": {},
                "logos": { &game.id: { "checked_at": now, "seen_at": now } },
            })
            .to_string(),
        )
        .unwrap();
        f.store = IdentityStore::load(file);
        assert!(!f.store.needs_logo(&game.id, now));

        let assets = BTreeMap::from([(
            "7".into(),
            mygs_store_steam::LibraryAssets {
                logo: Some("abc/logo.png".into()),
                ..Default::default()
            },
        )]);
        let named = "https://shared.steamstatic.com/store_item_assets/steam/apps/7/abc/logo.png";
        let ctx = Ctx {
            store: &f.store,
            cache: &f.cache,
            roots: &[],
            steam_assets: &assets,
            by_name: false,
            wikidata: None,
            order: &[STEAM_STORE],
        };
        let mut downloads = Downloads::default();
        let mut asked = Vec::new();
        logo_step(None, &ctx, &mut downloads, &game, &mut |url| {
            asked.push(url.to_owned());
            if url == named {
                Fetched::Body(PNG.to_vec())
            } else {
                Fetched::Status(404)
            }
        });

        assert_eq!(asked, [named]);
        assert_eq!(f.store.logo(&game.id), Some(CoverCache::art_id(named)));
        assert_eq!(logo_of(&f, &game.id).unwrap(), PNG);
    }

    #[test]
    fn the_steam_client_cache_wins_over_the_cdn_also_in_a_hashed_folder() {
        for file in ["10/logo.png", "10/0a1b2c3d/logo.png"] {
            let f = fixture();
            let root = f.dir.path().join("steam");
            let path = root.join("appcache/librarycache").join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, PNG).unwrap();
            let (asked, _) = step(&f, &[root], false, &steam("10", "Counter-Strike"), |_| {
                panic!("the network was asked")
            });
            assert!(asked.is_empty());
            assert_eq!(logo_of(&f, "steam:10").unwrap(), PNG, "{file}");
        }
    }

    #[test]
    fn a_demo_takes_its_full_games_logo_by_name() {
        let f = fixture();
        let demo = steam("219", "Half-Life 2: Demo");
        let full = "https://cdn.cloudflare.steamstatic.com/steam/apps/220/logo.png";
        let (asked, _) = step(&f, &[], true, &demo, |url| match url {
            url if url.contains("storesearch") => {
                assert!(url.contains("term=Half-Life%202&"), "{url}");
                search(&[(219, "Half-Life 2: Demo"), (220, "Half-Life 2")])
            }
            url if url == full => Fetched::Body(PNG.to_vec()),
            _ => Fetched::Status(404),
        });
        assert_eq!(asked.len(), 5, "{asked:?}");
        assert_eq!(f.store.logo("steam:219"), Some(CoverCache::art_id(full)));
    }

    #[test]
    fn another_stores_game_borrows_only_an_exact_name_steam_logo() {
        let f = fixture();
        let logo = "https://shared.steamstatic.com/store_item_assets/steam/apps/367520/logo.png";
        let answer = |url: &str| match url {
            url if url.contains("storesearch") => search(&[
                (1030300, "Hollow Knight: Silksong"),
                (367520, "Hollow Knight™"),
            ]),
            url if url == logo => Fetched::Body(PNG.to_vec()),
            _ => Fetched::Status(404),
        };
        step(&f, &[], true, &epic("HOLLOW KNIGHT"), answer);
        let cdn = "https://cdn.cloudflare.steamstatic.com/steam/apps/367520/logo.png";
        assert_eq!(f.store.logo("epic:x"), Some(CoverCache::art_id(cdn)));
        // A near name is not borrowed, and the miss is not searched again within the week.
        let f = fixture();
        let (asked, _) = step(&f, &[], true, &epic("Hollow Knight Silk"), answer);
        assert_eq!(asked.len(), 1);
        assert_eq!(f.store.logo("epic:x"), None);
        let (asked, _) = step(&f, &[], true, &epic("Hollow Knight Silk"), |_| {
            panic!("searched again")
        });
        assert!(asked.is_empty());
        // A week later it is.
        let week_ago = crate::metadata::now() - identity::MISS_DAYS * 24 * 60 * 60;
        f.store.keep_logo("epic:x", None, week_ago, None);
        let (asked, _) = step(&f, &[], true, &epic("Hollow Knight Silk"), answer);
        assert_eq!(asked.len(), 1);
    }

    #[test]
    fn no_search_while_the_steam_store_is_off_and_a_failure_is_not_a_miss() {
        let f = fixture();
        let (asked, _) = step(&f, &[], false, &epic("Hollow Knight"), |_| panic!("asked"));
        assert!(asked.is_empty());
        let f = fixture();
        let (_, downloads) = step(&f, &[], true, &epic("Hollow Knight"), |_| {
            Fetched::Status(503)
        });
        assert!(downloads.ended);
        assert!(f.store.needs_logo("epic:x", crate::metadata::now()));
    }

    /// A game IGDB matched, with its slug.
    fn matched(f: &Fixture, id: &str, slug: &str) {
        let info = identity::Info {
            name: "Astro Bot".into(),
            slug: Some(slug.into()),
            ..identity::Info::default()
        };
        let record = Record::found("igdb", 1, 1, info, identity::ArtIds::default(), 1);
        f.store.remember(id, record);
    }

    fn sparql(rows: &[(&str, &str)]) -> Fetched {
        let bindings: Vec<_> = rows
            .iter()
            .map(|(id, file)| {
                serde_json::json!({"id": {"value": id}, "logo": {"value":
                    format!("http://commons.wikimedia.org/wiki/Special:FilePath/{file}")}})
            })
            .collect();
        Fetched::Body(
            serde_json::json!({"results": {"bindings": bindings}})
                .to_string()
                .into_bytes(),
        )
    }

    /// One step per variant with Wikidata on (or `None` off) and Steam after it; the URLs
    /// asked, in order (the queries through `query`, the downloads through `answer`).
    fn wikidata_step(
        f: &Fixture,
        on: bool,
        variants: &[Variant],
        query: impl Fn(&str) -> Fetched,
        answer: impl Fn(&str) -> Fetched,
    ) -> Vec<String> {
        let asked = RefCell::new(Vec::new());
        let fetch = |request: &crate::host_library::files::Request| {
            asked.borrow_mut().push(request.url.to_owned());
            query(request.url)
        };
        let pending = variants
            .iter()
            .flat_map(|v| wikidata_ids(v, f.store.get(&v.id).as_ref()))
            .collect();
        let lookup = RefCell::new(Lookup::new(&fetch, pending));
        let ctx = Ctx {
            store: &f.store,
            cache: &f.cache,
            roots: &[],
            steam_assets: &BTreeMap::new(),
            by_name: false,
            wikidata: on.then_some(&lookup),
            order: &[WIKIDATA, STEAM_STORE],
        };
        for variant in variants {
            let mut downloads = Downloads::default();
            logo_step(None, &ctx, &mut downloads, variant, &mut |url| {
                asked.borrow_mut().push(url.to_owned());
                answer(url)
            });
        }
        asked.into_inner()
    }

    const ASTRO: &str =
        "https://commons.wikimedia.org/wiki/Special:FilePath/Astro_Bot_Logo.svg?width=640";

    #[test]
    fn wikidata_logos_by_igdb_slug_and_steam_app_in_one_query_each() {
        let f = fixture();
        matched(&f, "epic:x", "astro-bot");
        let rocket = steam("252950", "Rocket League");
        let rocket_logo =
            "https://commons.wikimedia.org/wiki/Special:FilePath/Rocket_League_logo.svg?width=640";
        let games = [
            epic("Astro Bot"),
            rocket.clone(),
            steam("10", "Counter-Strike"),
        ];
        let asked = wikidata_step(
            &f,
            true,
            &games,
            |url| match url {
                url if url.contains("P5794") => sparql(&[("astro-bot", "Astro%20Bot%20Logo.svg")]),
                _ => sparql(&[("252950", "Rocket League logo.svg")]),
            },
            |url| match url {
                url if url == ASTRO || url == rocket_logo => Fetched::Body(PNG.to_vec()),
                _ => Fetched::Status(404),
            },
        );
        let queries: Vec<_> = asked
            .iter()
            .filter(|u| u.contains("query.wikidata"))
            .collect();
        assert_eq!(queries.len(), 2, "{asked:?}");
        // Both Steam apps went in the one Steam query.
        assert!(queries[1].contains("%22252950%22") && queries[1].contains("%2210%22"));
        assert_eq!(f.store.logo("epic:x"), Some(CoverCache::art_id(ASTRO)));
        assert_eq!(
            f.store.logo("steam:252950"),
            Some(CoverCache::art_id(rocket_logo))
        );
        // Counter-Strike has none on Wikidata: Steam's own after it.
        assert!(asked.iter().any(|u| u.contains("/apps/10/logo.png")));
        assert_eq!(f.store.logo("steam:10"), None);
        assert!(!f.store.needs_logo("steam:10", crate::metadata::now()));
    }

    #[test]
    fn wikidata_off_asks_nothing_and_a_429_is_not_a_miss() {
        let f = fixture();
        matched(&f, "epic:x", "astro-bot");
        let asked = wikidata_step(
            &f,
            false,
            &[epic("Astro Bot")],
            |_| panic!("queried"),
            |_| panic!("downloaded"),
        );
        assert!(asked.is_empty());
        let f = fixture();
        matched(&f, "epic:x", "astro-bot");
        let asked = wikidata_step(
            &f,
            true,
            &[epic("Astro Bot")],
            |_| Fetched::Status(429),
            |_| panic!("downloaded"),
        );
        assert_eq!(asked.len(), 1);
        assert!(f.store.needs_logo("epic:x", crate::metadata::now()));
    }

    #[test]
    fn a_manual_igdb_match_without_a_slug_gets_it_and_then_its_wikidata_logo() {
        use crate::host_library::files::Request;
        use std::sync::{Arc, Mutex};
        let f = fixture();
        let config = f.dir.path().join("config");
        let mut switches = crate::metadata::settings::Settings::default();
        switches.set(crate::metadata::IGDB, true);
        switches
            .save(&crate::metadata::settings::path(&config))
            .unwrap();
        let info = identity::Info {
            name: "The Legend of Zelda: Ocarina of Time".into(),
            ..identity::Info::default()
        };
        let mut record = Record::found("igdb", 1029, 1029, info, identity::ArtIds::default(), 1);
        record.matched = "manual".into();
        record.title = Some("Ocarina".into());
        record.chosen.cover = Some("ab".repeat(32));
        f.store.remember("local:oot", record.clone());
        let logo = "https://commons.wikimedia.org/wiki/Special:FilePath/The_Legend_of_Zelda_Ocarina_of_Time.svg?width=640";
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        let fetch: crate::metadata::Fetch = Arc::new(move |request: &Request| {
            log.lock().unwrap().push(format!(
                "{} {}",
                request.url,
                request.body.unwrap_or_default()
            ));
            let body = |text: &str| Fetched::Body(text.as_bytes().to_vec());
            match request.url {
                url if url.contains("id.twitch.tv") => {
                    body(r#"{"access_token":"tok","expires_in":5000,"token_type":"bearer"}"#)
                }
                url if url.ends_with("/v4/games")
                    && request.body == Some("fields slug; where id = (1029); limit 500;") =>
                {
                    body(r#"[{"id":1029,"slug":"the-legend-of-zelda-ocarina-of-time"}]"#)
                }
                url if url.contains("query.wikidata.org") => sparql(&[(
                    "the-legend-of-zelda-ocarina-of-time",
                    "The%20Legend%20of%20Zelda%20Ocarina%20of%20Time.svg",
                )]),
                url if url == logo => Fetched::Body(PNG.to_vec()),
                _ => Fetched::Status(404),
            }
        });
        let metadata = crate::metadata::Metadata::new(&config);
        let matching = metadata.matching_with(crate::metadata::testing::keyring(), fetch.clone());
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut run = matching.start(&f.store, &stop, 1).unwrap();
        run.backfill_slugs(&["local:oot".to_owned()]);
        let game = epic("The Legend of Zelda: Ocarina of Time");
        let game = Variant {
            id: "local:oot".into(),
            ..game
        };
        let pending = wikidata_ids(&game, f.store.get(&game.id).as_ref());
        assert_eq!(
            pending,
            [(
                crate::metadata::wikidata::Kind::Igdb,
                "the-legend-of-zelda-ocarina-of-time".to_owned()
            )]
        );
        let lookup = RefCell::new(Lookup::new(&*fetch, pending));
        let ctx = Ctx {
            store: &f.store,
            cache: &f.cache,
            roots: &[],
            steam_assets: &BTreeMap::new(),
            by_name: false,
            wikidata: Some(&lookup),
            order: &[],
        };
        let mut downloads = Downloads::default();
        logo_step(Some(&mut run), &ctx, &mut downloads, &game, &mut |url| {
            crate::host_library::fetch_source_image(url, &*fetch)
        });
        let kept = f.store.get("local:oot").unwrap();
        assert_eq!(kept.logo, Some(Logo::Art(CoverCache::art_id(logo))));
        assert_eq!(kept.matched, "manual");
        assert_eq!(kept.title, record.title);
        assert_eq!(kept.chosen, record.chosen);
        let seen = seen.lock().unwrap();
        assert_eq!(
            seen.iter().filter(|u| u.contains("fields slug")).count(),
            1,
            "{seen:?}"
        );
    }

    #[test]
    fn the_owners_choice_wins_over_wikidata() {
        let f = fixture();
        matched(&f, "epic:x", "astro-bot");
        let mut record = f.store.get("epic:x").unwrap();
        record.logo = Some(Logo::NoLogo);
        f.store.remember("epic:x", record);
        let asked = wikidata_step(
            &f,
            true,
            &[epic("Astro Bot")],
            |_| panic!("queried"),
            |_| panic!("downloaded"),
        );
        assert!(asked.is_empty());
        assert_eq!(f.store.get("epic:x").unwrap().logo, Some(Logo::NoLogo));
    }

    #[test]
    fn the_owners_no_logo_is_kept() {
        let f = fixture();
        let mut record = Record::owner(1);
        record.logo = Some(Logo::NoLogo);
        f.store.remember("steam:10", record);
        let (asked, _) = step(&f, &[], true, &steam("10", "Counter-Strike"), |_| {
            panic!("asked")
        });
        assert!(asked.is_empty());
        assert_eq!(f.store.logo("steam:10"), None);
        assert_eq!(f.store.get("steam:10").unwrap().logo, Some(Logo::NoLogo));
    }
}
