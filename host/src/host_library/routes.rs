//! JSON shaping and the routes: `/mygs/v1/library`, `/mygs/v1/art/<id>/<kind>`.
use super::cover_source::{CoverCache, Lookup, name_key};
use super::files::{
    Fetched, HEAD, STEAM_ART_LIMIT, epic_art, epic_cached, epic_fetch, extension_art,
    extension_art_head, has_steam_file_on_disk, hex64, image_type, portrait, steam_background,
    steam_cover, steam_cover_on_disk, steam_file_on_disk, steam_header_target, steam_hero,
    steam_hero_on_disk, steam_named_hero_target, steam_remote_background, steam_remote_cover,
    steam_remote_cover_cached, steam_remote_cover_fetch, steam_remote_cover_fetch_planned,
    steam_remote_hero_cached,
};
use super::listing;
use super::title_key::game_keys;
use super::{Art, Entry, HostLibrary, Reply, RunState};
use crate::feature::TrustedClient;
use crate::metadata::igdb::{self, Variant};
use mygs_store_steam::LibraryAssets;
use serde_json::{Value, json};

impl HostLibrary {
    /// The `/mygs/v1/library` body (legacy-host-contract 1.2).
    pub fn library_body(&self, client: Option<&TrustedClient>, run: &RunState) -> Value {
        self.library_body_at(client, run, super::play_record::now())
    }

    fn library_body_at(&self, client: Option<&TrustedClient>, run: &RunState, now: u64) -> Value {
        let score_at = now / 3600 * 3600;
        // A game being closed shows as closed at once; the host stays held until it is down.
        let current = run.game.as_deref().filter(|_| !run.closing);
        let mut games: Vec<Value> = self
            .entries
            .iter()
            .map(|e| {
                let g = &e.game;
                let mine = current == Some(e.game_id.as_str());
                let (running, local_running) = (mine && !run.local, mine && run.local);
                let mut v = match &e.ps5 {
                    Some(ps5) => {
                        let mut v = json!({
                            "id": e.game_id,
                            "source": "ps5",
                            "source_id": ps5.title_id,
                            "installed": g.installed,
                            "launch_ready": g.launch_ready,
                            "capabilities": [],
                            "title_id": ps5.title_id,
                            "name": g.name,
                            "version": ps5.version,
                            // The adapter protocol has no compatibility status.
                            "status": "Unknown",
                            "has_cheats": ps5.has_cheats,
                            "local_running": local_running,
                            "running": running,
                        });
                        // Ready entries keep the daemon's key set.
                        if !g.launch_ready {
                            v["readiness_reason"] = json!(g.readiness_reason);
                        }
                        if let Some(ext) = e.extension() {
                            v["extension"] = json!(ext);
                        }
                        v
                    }
                    None => {
                        let mut v = json!({
                        "id": e.game_id,
                        "title_id": g.source_id,
                        "name": g.name,
                        "source": g.source,
                        "source_id": g.source_id,
                        "installed": g.installed,
                        "launch_ready": g.launch_ready,
                        "readiness_reason": g.readiness_reason,
                        "capabilities": [],
                        "has_cheats": false,
                        "local_running": local_running,
                        "running": running,
                        });
                        // Catalogue details still come from the host's cached Steam
                        // and Epic data; `Store::library` replaces them later.
                        if g.source == crate::resolver::STEAM_SOURCE {
                            // Demos and test builds (game-identity.md): the app shows them
                            // only on request, a demo beside its full game.
                            let assets = self.steam_assets.get(&g.source_id);
                            if let Ok(app) = g.source_id.parse::<u32>()
                                && let Some(kind) =
                                    mygs_store_steam::variant_kind(app, &g.name, assets)
                            {
                                v["variant_kind"] = json!(kind.as_str());
                                if kind == mygs_store_steam::VariantKind::Demo
                                    && let Some(parent) = assets.and_then(|a| a.parent)
                                {
                                    v["parent_id"] = json!(parent.to_string());
                                }
                            }
                            // Any MyGS copy, in any state, is MyGS's own to manage.
                            let managed = self.steam_mygs_copies.contains(&g.source_id)
                                || self
                                    .steam_owned
                                    .iter()
                                    .any(|owned| owned.app_id == g.source_id && owned.managed);
                            let foreign = self.steam.iter().any(|steam| {
                                steam.app_id == g.source_id
                                    && !steam.directory.as_os_str().is_empty()
                            }) && !managed;
                            // The Steam app's own copy: MyGS only uninstalls it.
                            v["install_capabilities"] = if foreign {
                                json!(["uninstall"])
                            } else if g.installed {
                                json!(["update", "verify", "repair", "move", "uninstall"])
                            } else {
                                json!(["install"])
                            };
                            if let Some(owned) = self
                                .steam_owned
                                .iter()
                                .find(|owned| owned.app_id == g.source_id)
                            {
                                if let Some(description) = &owned.description {
                                    v["description"] = json!(description);
                                }
                                if let Some(version) = &owned.version {
                                    v["version"] = json!(version);
                                }
                                if owned.install_size > 0 {
                                    v["size"] = json!(owned.install_size);
                                }
                            }
                        }
                        // Catalogue details from the host's cached Epic data until Store::library replaces them.
                        if g.source == crate::resolver::EPIC_SOURCE
                            && let Some(epic) =
                                self.epic.iter().find(|epic| epic.app_name == g.source_id)
                        {
                            if let Some(description) = &epic.description {
                                v["description"] = json!(description);
                            }
                            if let Some(version) = &epic.version {
                                v["version"] = json!(version);
                            }
                            if epic.install_size > 0 {
                                v["size"] = json!(epic.install_size);
                            }
                        }
                        if let Some(ext) = e.extension() {
                            v["extension"] = json!(ext);
                        }
                        self.store_fields(g, &mut v);
                        v
                    }
                };
                if let Some(ext) = e.extension().and_then(|id| self.extensions.get(id)) {
                    v["source_name"] = json!(ext.meta.name);
                    if ext.meta.recomp {
                        v["recomp"] = json!(true);
                    }
                    // The cover source tag, served by key (actions.rs).
                    if let Some((key, _)) = &ext.meta.badge {
                        v["extension_badge"] = json!(key);
                    }
                }
                // Protocol 3: channels and a newer version the update check found.
                if let Some(ext) = e.extension() {
                    self.version_fields(ext, &e.game.source_id, &e.game_id, &mut v);
                }
                // A store update the host applies before the game starts. Apart from
                // an extension's `update_available` version, which older apps read alone.
                if self
                    .store_updates
                    .contains(&(g.source.clone(), g.source_id.clone()))
                {
                    v["store_update"] = json!(true);
                }
                // Protocol 3: built apart from installed, and the input the game waits for.
                if let Some(state) = self.install_state(e) {
                    v["install_state"] = json!(state.word());
                    if let Some((label, input)) = state.needs_fields() {
                        v["needs"] = json!(label);
                        v["needs_input"] = input;
                    }
                }
                // Before Play an app asks for the extension's question (`asks/launch`).
                let extension = e.extension().and_then(|id| self.extensions.get(id));
                if extension.is_some_and(|x| x.asks) {
                    v["asks"] = json!(true);
                }
                // Every input, so the owner can change an accepted one. Never to a paired device.
                if client.is_none()
                    && let Some(inputs) = e
                        .extension()
                        .and_then(|id| self.extensions.get(id))
                        .and_then(|x| x.owner_inputs.get(&g.source_id))
                {
                    v["inputs"] = inputs.clone();
                }
                // Stage 4: the owner's own title and match (Identify), whatever the sources'
                // switches say. Stage 3: what an online source matched this variant to
                // (memory only), only while that source is on.
                let (record, name) = self.listed(g);
                v["name"] = json!(name);
                if let Some(copy) = self.copy_name(e) {
                    v["copy_name"] = json!(copy);
                }
                // Copies sharing a title or identity key are one title; a family's titles are
                // listed side by side.
                let keys = game_keys(&name, record.as_ref());
                if let Some(key) = keys.title {
                    v["title_key"] = json!(key);
                }
                if let Some(edition) = keys.edition {
                    v["edition"] = json!(edition);
                }
                if let Some(identity_key) = keys.identity {
                    v["identity_key"] = json!(identity_key);
                }
                if !keys.family.is_empty() {
                    v["family"] = json!(keys.family);
                }
                if self.identity.logo(&g.id).is_some() {
                    v["logo"] = json!(true);
                }
                // Both or neither: with them an app knows this host keeps the marks.
                if let Some((favorite, hidden)) = self.marks.get(&e.game_id) {
                    v["favorite"] = json!(favorite);
                    v["hidden"] = json!(hidden);
                }
                if self.new_games.contains(&e.game_id) {
                    v["new"] = json!(true);
                }
                // The marks' copy counts only when the play record cannot be read.
                let last_played = self.play.last_played(&e.game_id);
                if let Some(at) = last_played.or_else(|| self.marks.last_played(&e.game_id)) {
                    v["last_played"] = json!(at);
                }
                self.play.summarize(&e.game_id, now, score_at, &mut v);
                if record.as_ref().is_some_and(|r| r.matched == "manual") {
                    v["matched"] = json!("manual");
                }
                if let Some(record) = &record
                    && let Some(info) = &record.info
                {
                    v["info"] = json!({
                        "name": info.name,
                        "summary": info.summary,
                        "year": info.year,
                        "genres": info.genres,
                        "platforms": info.platforms,
                        "source": record.source,
                    });
                } else if let Some(listing) = self.listing(e)
                    && listing::game(listing).is_some()
                {
                    v["info"] = json!({
                        "name": name,
                        "summary": null,
                        "year": listing.shown.year,
                        "genres": listing.shown.genre.iter().map(|g| capital(g)).collect::<Vec<_>>(),
                        "platforms": listing.origin.iter().collect::<Vec<_>>(),
                        "source": "listing",
                    });
                }
                v
            })
            .collect();
        if run.desktop {
            games.push(super::desktop::entry(
                current == Some(super::desktop::GAME_ID),
            ));
        }
        let mut reply = json!({
            "capabilities": ["hid-tunnel-v1"],
            "pc_busy": run.pc_busy || current.is_some(),
            "games": games,
        });
        if client.is_some() {
            reply["profile"] = json!("device");
        }
        reply
    }

    /// The source entry of a recomp's game.
    fn listing(&self, entry: &Entry) -> Option<&mygs_extension::sources::Entry> {
        self.extensions
            .get(entry.extension()?)?
            .meta
            .listing
            .as_ref()
    }

    /// The recomp's own name, when its game is listed under another.
    fn copy_name(&self, entry: &Entry) -> Option<&str> {
        let games = &self.extensions.get(entry.extension()?)?.games;
        let (game, _) = games.iter().find(|(g, _)| g.id == entry.game.id)?;
        (game.name != entry.game.name).then_some(game.name.as_str())
    }

    /// Every game's logo from its source entry, in `cover_candidates`' order.
    pub(super) fn listed_logos(&self) -> Vec<Option<String>> {
        let logo = |e: &Entry| match &e.art {
            Art::Files { listed, .. } => listed.as_ref()?.artwork.logo.clone(),
            _ => None,
        };
        self.entries.iter().map(logo).collect()
    }

    /// The identity match a game is listed with (the owner's own always, an online source's
    /// while it is on) and the name it is listed under.
    pub(super) fn listed(
        &self,
        g: &mygs_library::LibraryGame,
    ) -> (Option<crate::metadata::identity::Record>, String) {
        let record = self
            .identity
            .get(&g.id)
            .filter(|r| !r.miss && (self.identity_on || r.matched == "manual"));
        let name = record
            .as_ref()
            .and_then(|record| record.title.clone())
            .unwrap_or_else(|| g.name.clone());
        (record, name)
    }

    /// A store game's registry `store` id (what `store.install` and `/mygs/v1/jobs/install`
    /// take) and, but for Steam's own rule above, the install operations its store declares.
    fn store_fields(&self, g: &mygs_library::LibraryGame, v: &mut Value) {
        use mygs_store_contract::Capability;
        let Some(stores) = &self.store_registry else {
            return;
        };
        let Some(id) = stores.by_library_source(&g.source) else {
            return;
        };
        v["store"] = json!(id.as_str());
        if g.source == crate::resolver::STEAM_SOURCE {
            return;
        }
        let Ok((_, declared)) = stores.declared(id.as_str()) else {
            return;
        };
        // A store the owner has not added refuses every operation.
        let operations: &[(Capability, &str)] = if !stores.is_added(id.as_str()) {
            &[]
        } else if g.installed {
            &[
                (Capability::Update, "update"),
                (Capability::Verify, "verify"),
                (Capability::Repair, "repair"),
                (Capability::Move, "move"),
                (Capability::Uninstall, "uninstall"),
            ]
        } else {
            &[(Capability::Download, "install")]
        };
        // A store that only repairs gets its repair through the Verify row (client `jobAction`).
        let supports = |capability: Capability| {
            declared.supports(capability)
                || (capability == Capability::Verify && declared.supports(Capability::Repair))
        };
        let words: Vec<&str> = operations
            .iter()
            .filter(|(capability, _)| supports(*capability))
            .map(|(_, word)| *word)
            .collect();
        v["install_capabilities"] = json!(words);
    }

    pub fn art(&self, id: &str, kind: &str, if_none_match: Option<&str>) -> Reply {
        match self.art_source(id, kind) {
            Ok(source) => source.read(if_none_match),
            Err(reply) => reply,
        }
    }

    /// Where the art of `id` would be read from, without reading it.
    fn art_source(&self, id: &str, kind: &str) -> Result<ArtSource, Reply> {
        use super::tile::{BACKDROP, MARK, THUMB, TILE};
        // A small receiver's kind is the larger kind scaled to its box.
        let (kind, size) = match kind {
            "cover" | "icon" => (kind, Some(TILE)),
            "thumb" => ("cover", Some(THUMB)),
            "backdrop" => ("background", Some(BACKDROP)),
            "mark" => ("logo", Some(MARK)),
            _ => (kind, None),
        };
        let sized = |source| match size {
            Some(size) => ArtSource::Tile(Box::new(source), self.inputs.cover_cache(), size),
            None => source,
        };
        let stored = |id: &str| ArtSource::Stored {
            cache: self.inputs.cover_cache(),
            id: id.to_owned(),
        };
        if kind == "title" {
            let logo = self.art_source(id, "logo")?;
            // A stored image has no background of its own.
            let background = self
                .art_source(id, "backdrop")
                .ok()
                .filter(|source| !matches!(source, ArtSource::Stored { .. }));
            return Ok(ArtSource::Title {
                logo: Box::new(logo),
                background: background.map(Box::new),
                cache: self.inputs.cover_cache(),
            });
        }
        let Some(entry) = self.entries.iter().find(|e| e.game_id == id) else {
            // An art store id: an image Identify offers, before any game has it.
            if CoverCache::new(self.inputs.cover_cache()).has_art(id) {
                return Ok(stored(id));
            }
            return Err(Reply::error(404, "unknown-game"));
        };
        // A logo is only the one chosen (by the owner, or automatically by the pass).
        if kind == "logo" {
            return Ok(match self.identity.logo(&entry.game.id) {
                Some(id) => sized(stored(&id)),
                None => ArtSource::None,
            });
        }
        // The image the owner chose comes before any other art.
        let chosen = self
            .identity
            .get(&entry.game.id)
            .and_then(|record| match kind {
                "cover" => record.chosen.cover,
                "background" => record.chosen.background,
                _ => None,
            });
        let source = self.game_art_source(entry, kind);
        let source = match chosen {
            Some(chosen) => ArtSource::Either(Box::new(stored(&chosen)), Box::new(source)),
            None => source,
        };
        Ok(sized(source))
    }

    /// The `title` of every game with a logo.
    pub(super) fn title_sources(&self) -> Vec<ArtSource> {
        self.entries
            .iter()
            .filter(|entry| self.identity.logo(&entry.game.id).is_some())
            .filter_map(|entry| self.art_source(&entry.game_id, "title").ok())
            .collect()
    }

    /// The art of `kind` a game has without the owner's choice.
    fn game_art_source(&self, entry: &Entry, kind: &str) -> ArtSource {
        let owned = match &entry.art {
            Art::Steam { app, .. } => self.steam_owned.iter().any(|o| o.app_id == *app),
            _ => false,
        };
        let mut own = self.own_art(entry, kind, owned);
        match kind {
            "cover" => {
                let (sources, later) = self.source_urls(&entry.game.id, true);
                ArtSource::Cover {
                    own: Box::new(own),
                    name: entry.game.name.clone(),
                    cache: self.inputs.cover_cache(),
                    by_name: self.name_covers,
                    sources,
                    later,
                }
            }
            "background" => {
                let (mut sources, later) = self.source_urls(&entry.game.id, false);
                sources.extend(later);
                let mut first = self.own_background(entry, owned);
                // A store hero the pass found missing is read from disk only, not fetched
                // again on every request, until its marker expires.
                if self.store_hero_missing(entry) {
                    for source in std::iter::once(&mut own).chain(first.as_mut()) {
                        if let ArtSource::Epic { url, .. } = source {
                            *url = None;
                        }
                    }
                }
                let named_steam_hero = matches!(
                    &first,
                    Some(ArtSource::SteamHero { assets: Some(assets), cache: Some(_), .. })
                        if assets.hero.is_some()
                );
                if named_steam_hero && let ArtSource::Steam { cache, .. } = &mut own {
                    // The hero step already tries the named CDN path before this fallback.
                    *cache = None;
                }
                if sources.is_empty() && !named_steam_hero {
                    own
                } else {
                    ArtSource::Background {
                        first: first.map(Box::new),
                        own: Box::new(own),
                        sources,
                        cache: self.inputs.cover_cache(),
                    }
                }
            }
            _ => own,
        }
    }

    /// A store game's hero the cover pass found missing (its `own:epic:` marker is fresh).
    fn store_hero_missing(&self, entry: &Entry) -> bool {
        let Some(web) = entry.art.web() else {
            return false;
        };
        let app = store_art_key(&web.key, "background", web.artwork.hero.as_deref());
        web.artwork.hero.is_some()
            && CoverCache::new(self.inputs.cover_cache()).known(&format!("own:epic:{app}"))
    }

    /// What Identify needs of the game `id` (its MyGS id or its `/mygs/v1` id): `None` for
    /// an unknown game.
    pub(crate) fn identity_parts(&self, id: &str) -> Option<IdentityParts> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.game.id == id || e.game_id == id)?;
        Some(IdentityParts {
            game_id: entry.game.id.clone(),
            library_id: entry.game_id.clone(),
            store: self.identity.clone(),
            changes: self.changes.clone(),
            steam_app: match &entry.art {
                Art::Steam { app, .. } => app.parse().ok().filter(|app| *app != 0),
                _ => None,
            },
        })
    }

    /// The source images `id` may be served, best first, from the sources that are on:
    /// SteamGridDB's grid then IGDB's cover (`cover`), or SteamGridDB's hero then IGDB's
    /// artwork. Memory only.
    /// The sources' images of game `id` (covers or banners) in the owner's order of the
    /// sources: those placed before the Steam store (its cover found by name), then those
    /// after it.
    fn source_urls(&self, id: &str, cover: bool) -> (Vec<String>, Vec<String>) {
        use crate::metadata::igdb::{BACKGROUND_SIZE, COVER_SIZE, image_url};
        use crate::metadata::{IGDB, STEAM_STORE, STEAMGRIDDB};
        let (mut before, mut after) = (Vec::new(), Vec::new());
        let mut name_seen = false;
        for source in &self.source_order {
            let urls = if name_seen { &mut after } else { &mut before };
            match *source {
                STEAM_STORE => name_seen = true,
                STEAMGRIDDB if self.sgdb_on => {
                    if let Some(art) = self.identity.art(id)
                        && let Some(chosen) = if cover { art.grid } else { art.hero }
                    {
                        urls.push(chosen.url);
                    }
                }
                IGDB if self.identity_on => {
                    if let Some(record) = self.identity.get(id).filter(|record| !record.miss) {
                        let (size, image) = if cover {
                            (COVER_SIZE, record.art.cover)
                        } else {
                            (BACKGROUND_SIZE, record.art.background)
                        };
                        urls.extend(image.map(|image| image_url(size, &image)));
                    }
                }
                _ => {}
            }
        }
        (before, after)
    }

    /// Every game's own background (`own_background`), in `cover_candidates`' order, for
    /// the worker to check on disk. Cheap: no IO.
    pub(super) fn own_backgrounds(&self) -> Vec<Option<ArtSource>> {
        let owned: std::collections::HashSet<&str> =
            self.steam_owned.iter().map(|o| o.app_id.as_str()).collect();
        self.entries
            .iter()
            .map(|entry| {
                let is_owned =
                    matches!(&entry.art, Art::Steam { app, .. } if owned.contains(app.as_str()));
                self.own_background(entry, is_owned)
            })
            .collect()
    }

    /// The game's own background, without the fallbacks to its cover: a Steam game's
    /// hero (never its capsule), an Epic game's image when it is landscape, an extension
    /// game's background file. `None` for the others.
    pub(super) fn own_background(&self, entry: &Entry, owned: bool) -> Option<ArtSource> {
        if let Some(web) = entry.art.web().filter(|web| web.artwork.hero.is_some()) {
            return Some(web.source("background"));
        }
        match &entry.art {
            Art::Steam { assets, .. } if self.steam_parent_hero(assets.as_ref()).is_some() => {
                self.steam_parent_hero(assets.as_ref())
            }
            Art::Steam { app, assets } => Some(ArtSource::SteamHero {
                roots: self.steam_roots.clone(),
                app: app.clone(),
                assets: assets.clone(),
                cache: owned.then(|| self.inputs.steam_root()),
            }),
            Art::Epic { root, app, url } => Some(ArtSource::Wide(Box::new(ArtSource::Epic {
                root: root.clone(),
                app: app.clone(),
                url: url.clone(),
                portrait_only: false,
                public: false,
            }))),
            Art::Files {
                own_background,
                roots,
                ..
            } if !own_background.is_empty() => Some(ArtSource::Files {
                paths: own_background.clone(),
                roots: roots.clone(),
                portrait_only: false,
            }),
            _ => None,
        }
    }

    /// The game's own art of `kind` (for `cover`, lookup steps 1 to 3). `owned`: the entry
    /// is a Steam app the account owns, so its CDN copy may be used.
    fn own_art(&self, entry: &Entry, kind: &str, owned: bool) -> ArtSource {
        let background = kind == "background";
        let cover = kind == "cover";
        if let Some(web) = entry.art.web().filter(|web| web.url(kind).is_some()) {
            return web.source(kind);
        }
        match &entry.art {
            Art::None => ArtSource::None,
            Art::Steam { app, assets } => {
                let own = ArtSource::Steam {
                    roots: self.steam_roots.clone(),
                    app: app.clone(),
                    assets: assets.clone(),
                    background,
                    cache: owned.then(|| self.inputs.steam_root()),
                };
                let parent = self.steam_parent(assets.as_ref());
                if background {
                    // The full game's hero when the app names none of its own.
                    return match self.steam_parent_hero(assets.as_ref()) {
                        Some(hero) => ArtSource::Either(Box::new(hero), Box::new(own)),
                        None => own,
                    };
                }
                if cover {
                    // The full game's capsule when the app names none of its own. Its CDN
                    // copy needs no account, so it is used whether or not it is owned; the
                    // route still reads the disk only and the worker downloads it.
                    return match parent.filter(|(_, record)| record.capsule.is_some()) {
                        Some((parent, record)) => ArtSource::Steam {
                            roots: self.steam_roots.clone(),
                            app: parent,
                            assets: Some(record.clone()),
                            background: false,
                            cache: Some(self.inputs.steam_root()),
                        },
                        None => own,
                    };
                }
                // `icon`: the app's own capsule, else its store header (wide, drawn whole by
                // the app), never the client's stretched stand-in.
                let no_capsule = assets
                    .as_ref()
                    .is_none_or(|assets| assets.capsule.is_none());
                match self
                    .steam_header(app, assets.as_ref())
                    .filter(|_| no_capsule)
                {
                    Some(header) => ArtSource::Either(Box::new(own), Box::new(header)),
                    None => own,
                }
            }
            Art::Epic { root, app, url } => ArtSource::Epic {
                root: root.clone(),
                app: app.clone(),
                url: url.clone(),
                portrait_only: cover,
                public: false,
            },
            Art::Store(web) => web.source(kind),
            Art::Files {
                icon,
                background: bg,
                cover: covers,
                roots,
                ..
            } => ArtSource::Files {
                paths: if cover {
                    covers.clone()
                } else if background {
                    bg.clone()
                } else {
                    icon.clone()
                },
                roots: roots.clone(),
                portrait_only: cover,
            },
        }
    }

    /// The full game of a Steam app whose record names no capsule: the parent the record
    /// names (a demo, test server or playtest), with the parent's own record. `None` when
    /// the app has a capsule, names no parent, or the parent's record was not read.
    fn steam_parent(&self, assets: Option<&LibraryAssets>) -> Option<(String, &LibraryAssets)> {
        let assets = assets.filter(|assets| assets.capsule.is_none())?;
        let parent = assets.parent?.to_string();
        let record = self.steam_assets.get(&parent)?;
        Some((parent, record))
    }

    /// The full game's hero for a Steam app that names neither a capsule nor a hero of its
    /// own, from the disk only (the worker downloads it).
    fn steam_parent_hero(&self, assets: Option<&LibraryAssets>) -> Option<ArtSource> {
        assets.filter(|assets| assets.hero.is_none())?;
        let (parent, record) = self.steam_parent(assets)?;
        let (files, url, key) = steam_named_hero_target(&parent, record)?;
        Some(ArtSource::SteamFile {
            roots: self.steam_roots.clone(),
            files,
            cache: self.inputs.steam_root(),
            url,
            key,
        })
    }

    /// A Steam app's wide store header, from the disk only (the worker downloads it).
    fn steam_header(&self, app: &str, assets: Option<&LibraryAssets>) -> Option<ArtSource> {
        let (files, url, key) = steam_header_target(app, assets)?;
        Some(ArtSource::SteamFile {
            roots: self.steam_roots.clone(),
            files,
            cache: self.inputs.steam_root(),
            url,
            key,
        })
    }

    /// The Steam files the worker downloads: for each app whose record names no capsule,
    /// its full game's hero when it names no hero either, and its store header (the `icon`
    /// fallback). A file already in the client cache costs no request. Cheap: no IO.
    #[cfg(test)]
    pub(super) fn steam_downloads(&self) -> Vec<ArtSource> {
        self.steam_downloads_of(&|_| true)
            .into_iter()
            .map(|(_, file)| file)
            .collect()
    }

    /// `steam_downloads` of the entries whose index `chosen` takes, each with that index.
    pub(super) fn steam_downloads_of(
        &self,
        chosen: &dyn Fn(usize) -> bool,
    ) -> Vec<(usize, ArtSource)> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (index, entry) in self.entries.iter().enumerate() {
            if !chosen(index) {
                continue;
            }
            let Art::Steam { app, assets } = &entry.art else {
                continue;
            };
            let Some(record) = assets.as_ref().filter(|assets| assets.capsule.is_none()) else {
                continue;
            };
            out.extend(
                self.steam_parent_hero(Some(record))
                    .map(|file| (index, file)),
            );
            // Also when the full game names a capsule: the CDN may not have it.
            out.extend(
                self.steam_header(app, Some(record))
                    .map(|file| (index, file)),
            );
        }
        out.retain(|(_, file)| {
            file.file_key()
                .is_some_and(|key| seen.insert(key.to_owned()))
        });
        out
    }

    /// Every game's name with its own cover lookup (steps 1 to 3), for the cover-by-name
    /// worker. Cheap: no IO.
    pub(super) fn cover_candidates(&self) -> Vec<(String, ArtSource)> {
        let owned: std::collections::HashSet<&str> =
            self.steam_owned.iter().map(|o| o.app_id.as_str()).collect();
        self.entries
            .iter()
            .map(|entry| {
                let is_owned =
                    matches!(&entry.art, Art::Steam { app, .. } if owned.contains(app.as_str()));
                (
                    entry.game.name.clone(),
                    self.own_art(entry, "cover", is_owned),
                )
            })
            .collect()
    }

    /// Every game, in `cover_candidates`' order, for the worker's matching step: its
    /// platform and its ids in the order its source sent them (a Steam game's app id
    /// first when the source sent none). A game without a name is skipped there. An
    /// extension's platform MyGS does not know is logged once and searched without a
    /// platform. Cheap: no IO.
    pub(super) fn match_variants(&self) -> Vec<Variant> {
        let platforms: std::collections::HashMap<&str, &str> = self
            .extensions
            .values()
            .flat_map(|ext| ext.games.iter())
            .map(|(game, entry)| (game.id.as_str(), entry.platform.as_str()))
            .collect();
        self.entries
            .iter()
            .map(|entry| {
                let platform = if entry.ps5.is_some() {
                    "ps5"
                } else if let Some(origin) = self.listing(entry).map(|listing| &listing.origin) {
                    // The game itself, on its own console; the recomp only runs on a PC.
                    let origin = origin.as_deref().unwrap_or_default();
                    let origin: String = origin.split_whitespace().collect();
                    mygs_store_contract::canonical_platform(&origin).unwrap_or_default()
                } else if let Some(extension) = entry.extension() {
                    let platform = platforms
                        .get(entry.game.id.as_str())
                        .copied()
                        .unwrap_or_default();
                    unknown_platform(extension, platform);
                    platform
                } else if matches!(entry.art, Art::Store(_)) {
                    self.store_games
                        .get(&entry.game.source)
                        .and_then(|games| games.iter().find(|g| g.id == entry.game.source_id))
                        .map_or("pc", |game| match game.platform {
                            mygs_store_contract::Platform::Linux => "linux",
                            mygs_store_contract::Platform::Windows => "windows",
                            mygs_store_contract::Platform::Macos => "macos",
                        })
                } else {
                    "pc"
                };
                let mut store_ids = entry.game.ids.clone();
                if let Art::Steam { app, .. } = &entry.art
                    && app.parse::<u32>().is_ok_and(|app| app != 0)
                    && !store_ids.iter().any(|id| id.scheme == "steam-app")
                {
                    store_ids.insert(0, igdb::steam_id(app));
                }
                Variant {
                    id: entry.game.id.clone(),
                    name: entry.game.name.clone(),
                    platform: platform.to_owned(),
                    store_ids,
                    // Checked on disk by the worker (`own_backgrounds`).
                    own_background: false,
                }
            })
            .collect()
    }

    /// Answer the routes this service owns; `None` for any other path.
    pub fn handle(
        &self,
        method: &str,
        path: &str,
        if_none_match: Option<&str>,
        client: Option<&TrustedClient>,
        run: &RunState,
    ) -> Option<Reply> {
        Some(
            match self.route(method, path, if_none_match, client, run)? {
                Routed::Reply(reply) => reply,
                Routed::Art(source) => source.read(if_none_match),
            },
        )
    }

    /// Like `handle`, but art comes back unread so the caller can read it off the async task.
    pub fn route(
        &self,
        method: &str,
        path: &str,
        if_none_match: Option<&str>,
        client: Option<&TrustedClient>,
        run: &RunState,
    ) -> Option<Routed> {
        let get = method == "GET";
        let not_allowed = || Routed::Reply(Reply::error(405, "method-not-allowed"));
        match path {
            "/mygs/v1/library" => {
                return Some(if get {
                    Routed::Reply(
                        Reply::json(200, &self.library_body(client, run)).tagged(if_none_match),
                    )
                } else {
                    not_allowed()
                });
            }
            "/mygs/v1/extensions" => {
                return Some(if get {
                    Routed::Reply(Reply::json(200, &self.extension_list()))
                } else {
                    not_allowed()
                });
            }
            _ => {}
        }
        let rest = path.strip_prefix("/mygs/v1/art/")?;
        let Some((id, kind)) = rest.split_once('/').filter(|(id, kind)| {
            hex64(id)
                && matches!(
                    *kind,
                    "icon"
                        | "background"
                        | "cover"
                        | "logo"
                        | "thumb"
                        | "backdrop"
                        | "mark"
                        | "title"
                )
        }) else {
            return Some(Routed::Reply(Reply::error(404, "not-found")));
        };
        if !get {
            return Some(not_allowed());
        }
        Some(match self.art_source(id, kind) {
            Ok(source) => Routed::Art(source),
            Err(reply) => Routed::Reply(reply),
        })
    }
}

/// See `HostLibrary::identity_parts`.
pub(crate) struct IdentityParts {
    /// The key of the identity store.
    pub game_id: String,
    /// Its `/mygs/v1` id.
    pub library_id: String,
    pub store: std::sync::Arc<crate::metadata::identity::IdentityStore>,
    pub changes: std::sync::Arc<super::ChangeFeed>,
    /// The Steam app of a Steam game (its logo is offered).
    pub steam_app: Option<u32>,
}

impl super::WebArt {
    fn url(&self, kind: &str) -> &Option<String> {
        match kind {
            "cover" => &self.artwork.cover,
            "background" => &self.artwork.hero,
            _ => &self.artwork.icon,
        }
    }

    fn source(&self, kind: &str) -> ArtSource {
        let kind = match kind {
            "cover" | "background" => kind,
            _ => "icon",
        };
        let url = self.url(kind);
        ArtSource::Epic {
            root: self.root.clone(),
            app: store_art_key(&self.key, kind, url.as_deref()),
            url: url.clone(),
            portrait_only: kind == "cover",
            public: true,
        }
    }
}

/// The download-cache key of a store game's image: it carries the URL, so a changed image
/// is fetched again.
fn store_art_key(key: &str, kind: &str, url: Option<&str>) -> String {
    format!("{key}:{kind}:{}", url.unwrap_or_default())
}

/// A routed request: a ready reply, or art still to be read (blocking file IO).
pub enum Routed {
    Reply(Reply),
    Art(ArtSource),
}

pub enum ArtSource {
    None,
    Steam {
        roots: Vec<std::path::PathBuf>,
        app: String,
        assets: Option<mygs_store_steam::LibraryAssets>,
        background: bool,
        cache: Option<std::path::PathBuf>,
    },
    Epic {
        root: std::path::PathBuf,
        app: String,
        url: Option<String>,
        /// The `cover` kind: only a portrait image.
        portrait_only: bool,
        /// `url` is a store's artwork, fetched from any public host (`public_art_url`);
        /// otherwise only from the art allow-list.
        public: bool,
    },
    Files {
        /// Candidates in order; the first readable one (portrait, with `portrait_only`).
        paths: Vec<std::path::PathBuf>,
        roots: mygs_extension::protocol::Roots,
        portrait_only: bool,
    },
    /// The `cover` kind: the game's own portrait art (`own`), else the sources' images and
    /// the cover found for it by `name` in the owner's order of the sources. The cover by
    /// name is read from the cover-by-name cache in `cache`, only while `by_name` (the
    /// owner's `steam-store` switch) is on.
    Cover {
        own: Box<ArtSource>,
        name: String,
        cache: std::path::PathBuf,
        by_name: bool,
        /// Source images (SteamGridDB, IGDB) placed before the Steam store, best first,
        /// read from `cache` only.
        sources: Vec<String>,
        /// Source images placed after the Steam store.
        later: Vec<String>,
    },
    /// A Steam game's hero only (never its capsule): the client cache's, else the
    /// downloaded one, else (an owned app whose record names a hero) the CDN's.
    SteamHero {
        roots: Vec<std::path::PathBuf>,
        app: String,
        assets: Option<mygs_store_steam::LibraryAssets>,
        cache: Option<std::path::PathBuf>,
    },
    /// `inner`'s image only when it is not portrait (an Epic game's landscape key art).
    Wide(Box<ArtSource>),
    /// A Steam image read from the disk only: the first of `files` in the client cache
    /// (`appcache/librarycache/`), else the copy of `url` the background worker downloaded
    /// under `key` in `cache`. A store header, or a full game's hero.
    SteamFile {
        roots: Vec<std::path::PathBuf>,
        files: Vec<String>,
        cache: std::path::PathBuf,
        url: String,
        key: String,
    },
    /// The first source's image, else the second's.
    Either(Box<ArtSource>, Box<ArtSource>),
    /// The image fit in a box (`tile::tile_sized`), a scaled copy kept in the art store.
    Tile(Box<ArtSource>, std::path::PathBuf, super::tile::Size),
    /// The logo with its halo for the background baked in (`title::baked`), kept in the art store.
    Title {
        logo: Box<ArtSource>,
        background: Option<Box<ArtSource>>,
        cache: std::path::PathBuf,
    },
    /// An image in the art store by its id: one Identify offers, or the owner chose.
    Stored {
        cache: std::path::PathBuf,
        id: String,
    },
    /// The `background` kind with source images: the game's own background (`first`,
    /// without fallbacks), else a source image from `cache`, else `own` (today's
    /// background with its fallbacks).
    Background {
        first: Option<Box<ArtSource>>,
        own: Box<ArtSource>,
        sources: Vec<String>,
        cache: std::path::PathBuf,
    },
}

/// A source's genre word as the online sources write theirs ("puzzle": "Puzzle").
fn capital(word: &str) -> String {
    let mut letters = word.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    first.chain(letters).collect()
}

/// Lookup step 4 of the `cover` kind: a cover another source has for a game of this name,
/// read only from the cache the background worker fills; never the network.
fn source_cover(cache: &std::path::Path, name: &str) -> Option<Vec<u8>> {
    match CoverCache::new(cache.to_owned()).get(&name_key(name)) {
        Lookup::Hit(data) => Some(data),
        Lookup::Miss | Lookup::Unknown => None,
    }
}

/// The first source image of `urls` already downloaded into the art cache. Disk only.
fn source_image(cache: &std::path::Path, urls: &[String]) -> Option<Vec<u8>> {
    let cache = CoverCache::new(cache.to_owned());
    urls.iter().find_map(|url| cache.source(url))
}

/// Log an extension's platform MyGS does not know, once per extension and name.
fn unknown_platform(extension: &str, platform: &str) {
    static SEEN: std::sync::Mutex<std::collections::BTreeSet<(String, String)>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    if platform.is_empty() || !igdb::platforms_for(platform).is_empty() {
        return;
    }
    let new = SEEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((extension.to_owned(), platform.to_owned()));
    if new {
        mygs_library::log::line(
            "host",
            &format!(
                "myhost: extension {extension} sends platform {platform:?}, not a known name: its games are matched without a platform"
            ),
        );
    }
}

impl ArtSource {
    /// The `cover` kind's own art (lookup steps 1 to 3) from the disk only: the Steam
    /// client cache, an already downloaded Steam or Epic image, extension and local files.
    /// Never a fetch. Blocking.
    pub(super) fn cover_on_disk(&self) -> Option<Vec<u8>> {
        match self {
            Self::None => None,
            Self::Steam {
                roots,
                app,
                assets,
                cache,
                ..
            } => {
                let assets = assets.as_ref();
                steam_cover(roots, app, assets).or_else(|| {
                    cache.as_deref().and_then(|cache| {
                        steam_remote_cover_cached(cache, app, assets, STEAM_ART_LIMIT)
                    })
                })
            }
            Self::Epic { root, app, .. } => {
                epic_cached(root, app, STEAM_ART_LIMIT).filter(|data| portrait(data))
            }
            Self::Files { paths, roots, .. } => paths.iter().find_map(|path| {
                extension_art(std::slice::from_ref(path), roots).filter(|data| portrait(data))
            }),
            Self::Cover { own, .. } => own.cover_on_disk(),
            Self::Background { .. }
            | Self::SteamHero { .. }
            | Self::Wide(_)
            | Self::SteamFile { .. }
            | Self::Stored { .. }
            | Self::Either(..)
            | Self::Title { .. }
            | Self::Tile(..) => None,
        }
    }

    /// Whether `cover_on_disk` finds a cover, reading only file signatures and image
    /// headers. Blocking.
    pub(super) fn has_cover_on_disk(&self) -> bool {
        match self {
            Self::None => false,
            Self::Steam {
                roots,
                app,
                assets,
                cache,
                ..
            } => {
                let assets = assets.as_ref();
                steam_cover_on_disk(roots, app, assets)
                    || cache.as_deref().is_some_and(|cache| {
                        steam_remote_cover_cached(cache, app, assets, 16).is_some()
                    })
            }
            Self::Epic { root, app, .. } => {
                epic_cached(root, app, HEAD).is_some_and(|data| portrait(&data))
            }
            Self::Files { paths, roots, .. } => paths.iter().any(|path| {
                extension_art_head(std::slice::from_ref(path), roots, HEAD)
                    .is_some_and(|data| portrait(&data))
            }),
            Self::Cover { own, .. } => own.has_cover_on_disk(),
            Self::Background { .. }
            | Self::SteamHero { .. }
            | Self::Wide(_)
            | Self::SteamFile { .. }
            | Self::Stored { .. }
            | Self::Either(..)
            | Self::Title { .. }
            | Self::Tile(..) => false,
        }
    }

    /// Whether the game's own background (`own_background`'s source) is there, reading only
    /// file signatures and headers. A Steam hero the app record names and the worker may
    /// still download counts. Blocking.
    pub(super) fn has_background_on_disk(&self) -> bool {
        match self {
            Self::SteamHero {
                roots,
                app,
                assets,
                cache,
            } => {
                let assets = assets.as_ref();
                steam_hero_on_disk(roots, app, assets)
                    || cache.as_deref().is_some_and(|cache| {
                        steam_remote_hero_cached(cache, app, assets, 16).is_some()
                            || assets.is_some_and(|assets| assets.hero.is_some())
                    })
            }
            Self::Wide(inner) => match &**inner {
                Self::Epic { root, app, .. } => {
                    epic_cached(root, app, HEAD).is_some_and(|data| !portrait(&data))
                }
                other => other.data().is_some_and(|data| !portrait(&data)),
            },
            Self::Files { paths, roots, .. } => paths
                .iter()
                .any(|path| extension_art_head(std::slice::from_ref(path), roots, HEAD).is_some()),
            // A full game's hero counts once it is on disk: while it is missing (not yet
            // downloaded, or the CDN has none), the keyed sources may give a banner.
            Self::SteamFile { .. } => !self.file_request(),
            // A store game's own hero, once the pass downloaded it.
            Self::Epic { root, app, .. } => epic_cached(root, app, HEAD).is_some(),
            _ => false,
        }
    }

    /// Whether this is a Steam file the worker still has to download (not in the client
    /// cache, not downloaded). Disk only.
    pub(super) fn file_request(&self) -> bool {
        match self {
            Self::SteamFile {
                roots,
                files,
                cache,
                key,
                ..
            } => !has_steam_file_on_disk(roots, files, cache, key),
            _ => false,
        }
    }

    /// Download a Steam file into its download cache (the background worker only).
    pub(super) fn fetch_file(&self) -> Option<Fetched> {
        match self {
            Self::SteamFile {
                cache, url, key, ..
            } => Some(epic_fetch(cache, key, url, false)),
            _ => None,
        }
    }

    /// The download-cache key of a Steam file, for remembering that it is missing.
    pub(super) fn file_key(&self) -> Option<&str> {
        match self {
            Self::SteamFile { key, .. } => Some(key),
            _ => None,
        }
    }

    /// Whether `fetch_own_cover` would make a request: an owned Steam app's CDN cover, or
    /// an Epic game's image, not yet downloaded. Disk only.
    pub(super) fn own_cover_request(&self) -> bool {
        match self {
            Self::Steam {
                app,
                assets,
                cache: Some(cache),
                ..
            } => {
                steam_remote_cover_cached(cache, app, assets.as_ref(), 16).is_none()
                    && steam_remote_cover_fetch_planned(app, assets.as_ref())
            }
            Self::Epic {
                root,
                app,
                url: Some(_),
                ..
            } => epic_cached(root, app, 16).is_none(),
            Self::Cover { own, .. } => own.own_cover_request(),
            _ => false,
        }
    }

    /// Download the game's own remote cover into its download cache (the background
    /// worker only). `Body` only for a usable cover: an Epic image that is not portrait
    /// comes back as `Status(404)` (definitely not a cover). `None`: nothing to fetch.
    pub(super) fn fetch_own_cover(&self) -> Option<Fetched> {
        match self {
            Self::Steam {
                app,
                assets,
                cache: Some(cache),
                ..
            } => steam_remote_cover_fetch(cache, app, assets.as_ref()),
            Self::Epic {
                root,
                app,
                url: Some(url),
                public,
                ..
            } => Some(match epic_fetch(root, app, url, *public) {
                Fetched::Body(data) if !portrait(&data) => Fetched::Status(404),
                other => other,
            }),
            Self::Cover { own, .. } => own.fetch_own_cover(),
            _ => None,
        }
    }

    /// What identifies the game's own remote cover, for remembering that it is missing.
    pub(super) fn own_key(&self) -> Option<String> {
        match self {
            Self::Steam { app, assets, .. } => Some(
                match assets.as_ref().and_then(|assets| assets.capsule.as_deref()) {
                    Some(path) => format!("steam:{app}:{path}"),
                    None => format!("steam:{app}"),
                },
            ),
            Self::Epic { app, .. } => Some(format!("epic:{app}")),
            Self::Cover { own, .. } => own.own_key(),
            _ => None,
        }
    }

    /// The Steam app id of a Steam game's art.
    pub(super) fn steam_app_id(&self) -> Option<u32> {
        match self {
            Self::Steam { app, .. } => app.parse().ok(),
            Self::Cover { own, .. } => own.steam_app_id(),
            _ => None,
        }
    }

    /// The art's bytes, `None` when there is none. Blocking.
    pub(super) fn data(&self) -> Option<Vec<u8>> {
        match self {
            Self::None => None,
            Self::Steam {
                roots,
                app,
                assets,
                background,
                cache,
            } => {
                let assets = assets.as_ref();
                if *background {
                    steam_background(roots, app, assets).or_else(|| {
                        cache
                            .as_deref()
                            .and_then(|cache| steam_remote_background(cache, app, assets))
                    })
                } else {
                    steam_cover(roots, app, assets).or_else(|| {
                        cache
                            .as_deref()
                            .and_then(|cache| steam_remote_cover(cache, app, assets))
                    })
                }
            }
            Self::Epic {
                root,
                app,
                url,
                portrait_only,
                public,
            } => epic_art(root, app, url.as_deref(), *public)
                .filter(|data| !portrait_only || portrait(data)),
            Self::Files {
                paths,
                roots,
                portrait_only: false,
            } => extension_art(paths, roots),
            Self::Files {
                paths,
                roots,
                portrait_only: true,
            } => paths.iter().find_map(|path| {
                extension_art(std::slice::from_ref(path), roots).filter(|data| portrait(data))
            }),
            // Disk only: a cover still to be downloaded answers 404 now; the background
            // worker fetches it, and the next request is served from the cache.
            Self::Cover {
                own,
                name,
                cache,
                by_name,
                sources,
                later,
            } => own
                .cover_on_disk()
                .or_else(|| source_image(cache, sources))
                .or_else(|| by_name.then(|| source_cover(cache, name)).flatten())
                .or_else(|| source_image(cache, later)),
            Self::SteamHero {
                roots,
                app,
                assets,
                cache,
            } => {
                let assets = assets.as_ref();
                steam_hero(roots, app, assets).or_else(|| {
                    let cache = cache.as_deref()?;
                    if assets.is_some_and(|assets| assets.hero.is_some()) {
                        steam_remote_background(cache, app, assets)
                    } else {
                        steam_remote_hero_cached(cache, app, assets, STEAM_ART_LIMIT)
                    }
                })
            }
            Self::Wide(inner) => inner.data().filter(|data| !portrait(data)),
            Self::SteamFile {
                roots,
                files,
                cache,
                key,
                ..
            } => steam_file_on_disk(roots, files, cache, key),
            Self::Either(first, then) => first.data().or_else(|| then.data()),
            Self::Tile(inner, cache, size) => inner
                .data()
                .map(|data| super::tile::tile_sized(cache, data, *size)),
            Self::Title {
                logo,
                background,
                cache,
            } => {
                let background = background.as_ref().and_then(|source| source.data());
                super::title::baked(cache, &logo.data()?, background.as_deref())
            }
            Self::Stored { cache, id } => CoverCache::new(cache.clone()).art(id),
            Self::Background {
                first,
                own,
                sources,
                cache,
            } => first
                .as_ref()
                .and_then(|first| first.data())
                .or_else(|| source_image(cache, sources))
                .or_else(|| own.data()),
        }
    }

    /// Read the art and shape the reply (ETag, 304). Blocking.
    pub fn read(&self, if_none_match: Option<&str>) -> Reply {
        let Some(data) = self.data() else {
            return Reply::error(404, "no-art");
        };
        let content_type = image_type(&data, true)
            .or(image_type(&data, false))
            .unwrap_or("image/jpeg")
            .to_string();
        Reply {
            status: 200,
            content_type,
            body: data,
            etag: None,
        }
        .tagged(if_none_match)
    }
}

#[cfg(test)]
pub(super) mod cover_tests {
    use super::*;
    use crate::host_library::cover_source::CoverCache;
    use crate::host_library::files::{NO_FETCH, write_private};
    use mygs_store_steam::LibraryAssets;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    pub(crate) fn png_of(width: u32, height: u32) -> Vec<u8> {
        let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        data.extend(width.to_be_bytes());
        data.extend(height.to_be_bytes());
        data.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
        data
    }

    fn capsule(path: &str) -> Option<LibraryAssets> {
        Some(LibraryAssets {
            capsule: Some(path.into()),
            ..LibraryAssets::default()
        })
    }

    /// An owned Steam app whose named capsule is neither in the client cache nor downloaded.
    pub(crate) fn owned_steam(root: &Path, app: &str) -> ArtSource {
        ArtSource::Steam {
            roots: vec![root.join("client")],
            app: app.into(),
            assets: capsule("abc/library_capsule.jpg"),
            background: false,
            cache: Some(root.join("steam")),
        }
    }

    pub(crate) fn epic(root: &Path, app: &str) -> ArtSource {
        ArtSource::Epic {
            root: root.join("epic"),
            app: app.into(),
            url: Some("https://cdn1.epicgames.com/x/tall.png".into()),
            portrait_only: true,
            public: false,
        }
    }

    fn cover(own: ArtSource, name: &str, cache: PathBuf) -> ArtSource {
        ArtSource::Cover {
            own: Box::new(own),
            name: name.into(),
            cache,
            by_name: true,
            sources: Vec::new(),
            later: Vec::new(),
        }
    }

    /// The `cover` request reads the disk only: an owned Steam app or an Epic game whose
    /// cover is still to be downloaded answers 404 at once (any fetch would panic here).
    #[test]
    fn cover_route_never_fetches() {
        let temp = tempfile::tempdir().unwrap();
        let art = temp.path().join("art");
        NO_FETCH.set(true);
        let started = Instant::now();
        for own in [owned_steam(temp.path(), "7"), epic(temp.path(), "fortnite")] {
            assert!(own.own_cover_request(), "the worker would fetch it");
            assert!(!own.has_cover_on_disk());
            let reply = cover(own, "Some Game", art.clone()).read(None);
            assert_eq!(
                (reply.status, String::from_utf8_lossy(&reply.body).as_ref()),
                (404, r#"{"error":"no-art"}"#)
            );
        }
        assert!(started.elapsed() < Duration::from_secs(1));

        // Once the worker downloaded them, the same request serves them from the disk.
        let tall = png_of(300, 450);
        let steam_key = format!(
            "{}.image",
            mygs_library::sha256_hex("epicgames:steam-7-abc/library_capsule.jpg")
        );
        write_private(&temp.path().join("steam/art"), &steam_key, &tall).unwrap();
        let epic_key = format!("{}.image", mygs_library::sha256_hex("epicgames:fortnite"));
        write_private(&temp.path().join("epic/art"), &epic_key, &tall).unwrap();
        for own in [owned_steam(temp.path(), "7"), epic(temp.path(), "fortnite")] {
            assert!(own.has_cover_on_disk() && !own.own_cover_request());
            let reply = cover(own, "Some Game", art.clone()).read(None);
            assert_eq!((reply.status, reply.body), (200, tall.clone()));
        }
        // A downloaded Epic image that is not portrait is no cover, and is not fetched again.
        write_private(&temp.path().join("epic/art"), &epic_key, &png_of(460, 215)).unwrap();
        let own = epic(temp.path(), "fortnite");
        assert!(!own.has_cover_on_disk() && !own.own_cover_request());
        assert_eq!(cover(own, "Some Game", art.clone()).read(None).status, 404);
        // And a cover found by name is served from the cover cache.
        CoverCache::new(art.clone()).store("some game", Some(&tall));
        let reply = cover(epic(temp.path(), "fortnite"), "Some Game", art.clone()).read(None);
        assert_eq!((reply.status, reply.body), (200, tall));
        // With the owner's steam-store switch off, a cover found by name is not served.
        let off = ArtSource::Cover {
            own: Box::new(epic(temp.path(), "fortnite")),
            name: "Some Game".into(),
            cache: art,
            by_name: false,
            sources: Vec::new(),
            later: Vec::new(),
        };
        assert_eq!(off.read(None).status, 404);
        NO_FETCH.set(false);
    }
}

#[cfg(test)]
mod identity_tests {
    use super::super::{Art, Entry, HostLibrary, LibraryInputs, RunState};
    use crate::metadata::identity::{ArtIds, IdentityStore, Info, Record};
    use mygs_extension::supervisor::Timeouts;
    use mygs_library::LibraryGame;

    fn entry(id: &str, name: &str) -> Entry {
        Entry {
            game: LibraryGame {
                id: id.into(),
                source: "local".into(),
                source_id: id.into(),
                name: name.into(),
                identity: None,
                ids: Vec::new(),
                installed: true,
                controllers: None,
                launch_ready: true,
                readiness_reason: String::new(),
            },
            game_id: mygs_library::sha256_hex(id),
            ps5: None,
            art: Art::None,
        }
    }

    #[test]
    fn paired_library_carries_for_you_and_decay_changes_the_etag_on_the_hour() {
        use super::{Reply, TrustedClient};
        use serde_json::{Value, json};

        let temp = tempfile::tempdir().unwrap();
        let inputs = LibraryInputs {
            launcher_ini: temp.path().join("Kyty.ini"),
            local_games: temp.path().join("config/mygs/local-games.json"),
            extensions: temp.path().join("extensions"),
            data_home: temp.path().join("data"),
        };
        let mut library = HostLibrary::new(inputs, Timeouts::default());
        library.entries = vec![entry("local:score", "Played Game")];
        let game = &library.entries[0].game_id;
        library.play.seed(&[(game.clone(), 3600)]).unwrap();
        library.play.start(game, 3600, None, "h").unwrap();
        for at in (3660..7200).step_by(60) {
            library.play.heartbeat(at).unwrap();
        }
        library.play.end(game, 7200).unwrap();
        let client: TrustedClient =
            serde_json::from_value(json!({"id":"fixture","name":"TV"})).unwrap();
        let run = RunState::default();
        let reply = library
            .handle("GET", "/mygs/v1/library", None, Some(&client), &run)
            .unwrap();
        let body: Value = serde_json::from_slice(&reply.body).unwrap();
        assert_eq!(body["profile"], "device");
        assert_eq!(body["games"][0]["last_played"], 3600);
        assert_eq!(body["games"][0]["play_secs"], 7200);
        assert!(body["games"][0]["for_you"].as_f64().unwrap() >= 0.25 * 3.0_f64.log2());

        let at = |now, tag| {
            Reply::json(200, &library.library_body_at(Some(&client), &run, now)).tagged(tag)
        };
        let first = at(7200, None);
        let tag = first.etag.as_deref();
        assert_eq!(at(10_799, tag).status, 304);
        let next = at(10_800, tag);
        assert_eq!(next.status, 200);
        assert_ne!(next.etag, first.etag);
    }

    #[test]
    fn library_route_carries_identity_key_and_info() {
        let temp = tempfile::tempdir().unwrap();
        let inputs = LibraryInputs {
            launcher_ini: temp.path().join("Kyty.ini"),
            local_games: temp.path().join("config/mygs/local-games.json"),
            extensions: temp.path().join("extensions"),
            data_home: temp.path().join("data"),
        };
        igdb_switch(&inputs, true);
        // Written before the library starts: the store is read once, at start.
        let store = IdentityStore::load(inputs.identity_store());
        let info = Info {
            name: "The Last of Us Remastered".into(),
            summary: Some("A remaster.".into()),
            year: Some(2014),
            genres: vec!["Adventure".into()],
            platforms: vec!["PlayStation 4".into()],
            slug: None,
        };
        let remaster = Record::found("igdb", 6036, 1009, info, ArtIds::default(), 5);
        store.put("local:remaster", remaster).unwrap();
        store.put("local:miss", Record::missed("igdb", 5)).unwrap();
        let mut library = HostLibrary::new(inputs.clone(), Timeouts::default());
        library.entries = vec![
            entry("local:remaster", "The Last of Us: Remastered"),
            entry("local:miss", "Unknown Game"),
            entry("local:none", "Never Looked Up"),
        ];
        // The file is not read per request: removing it changes nothing.
        std::fs::remove_file(inputs.identity_store()).unwrap();
        let body = library.library_body(None, &RunState::default());
        let games = body["games"].as_array().unwrap();
        let remaster = &games[0];
        // The matched game and its edition words: a remaster is a title of its own.
        assert_eq!(remaster["identity_key"], "game:igdb:6036:remastered");
        assert_eq!(
            remaster["info"],
            serde_json::json!({
                "name": "The Last of Us Remastered",
                "summary": "A remaster.",
                "year": 2014,
                "genres": ["Adventure"],
                "platforms": ["PlayStation 4"],
                "source": "igdb",
            })
        );
        // The stage 2 title key keeps the edition; the family joins the original.
        assert_eq!(remaster["title_key"], "name:the last of us remastered");
        assert_eq!(
            remaster["family"],
            serde_json::json!(["name:the last of us", "igdb:1009"])
        );
        // A miss and a game never looked up carry nothing new.
        for game in &games[1..] {
            assert!(game.get("identity_key").is_none() && game.get("info").is_none());
        }
        // An update by the worker is seen at once.
        let original = Record::found("igdb", 1009, 1009, Info::default(), ArtIds::default(), 6);
        library.identity.put("local:none", original).unwrap();
        let body = library.library_body(None, &RunState::default());
        assert_eq!(body["games"][2]["identity_key"], "game:igdb:1009");
    }

    fn igdb_switch(inputs: &LibraryInputs, on: bool) {
        let file = inputs.metadata_settings();
        let mut switches = crate::metadata::settings::Settings::load(&file);
        switches.set(crate::metadata::IGDB, on);
        switches.save(&file).unwrap();
    }

    /// With IGDB off (or its key cleared, which turns it off), the library is exactly as
    /// without it; what was found stays stored for when it is turned on again.
    #[test]
    fn nothing_from_igdb_while_it_is_off() {
        let temp = tempfile::tempdir().unwrap();
        let inputs = LibraryInputs {
            launcher_ini: temp.path().join("Kyty.ini"),
            local_games: temp.path().join("config/mygs/local-games.json"),
            extensions: temp.path().join("extensions"),
            data_home: temp.path().join("data"),
        };
        let store = IdentityStore::load(inputs.identity_store());
        let record = Record::found("igdb", 1009, 1009, Info::default(), ArtIds::default(), 5);
        store.put("local:tlou", record).unwrap();
        let mut library = HostLibrary::new(inputs.clone(), Timeouts::default());
        library.entries = vec![entry("local:tlou", "The Last of Us")];
        let game = |library: &HostLibrary| {
            library.library_body(None, &RunState::default())["games"][0].clone()
        };
        assert!(game(&library).get("identity_key").is_none());
        assert!(game(&library).get("info").is_none());
        // Turned on: the stored match is served again, without a new lookup.
        igdb_switch(&inputs, true);
        library.request_pass();
        assert_eq!(game(&library)["identity_key"], "game:igdb:1009");
        igdb_switch(&inputs, false);
        library.request_pass();
        assert!(game(&library).get("identity_key").is_none());
        assert!(library.identity.get("local:tlou").is_some());
    }

    #[test]
    fn variants_carry_platform_and_steam_app_id() {
        let temp = tempfile::tempdir().unwrap();
        let none = temp.path().join("none");
        let mut library = HostLibrary::new(
            LibraryInputs {
                launcher_ini: none.clone(),
                local_games: none.join("local-games.json"),
                extensions: none.clone(),
                data_home: none,
            },
            Timeouts::default(),
        );
        let mut steam = entry("steam:620", "Portal 2");
        steam.art = Art::Steam {
            app: "620".into(),
            assets: None,
        };
        let mut ps5 = entry("kytyps5:PPSA01234", "Astro Bot");
        ps5.ps5 = Some(super::super::Ps5 {
            title_id: "PPSA01234".into(),
            version: String::new(),
            has_cheats: false,
        });
        library.entries = vec![
            steam,
            ps5,
            entry("local:x", "Hand Added"),
            entry("local:y", " "),
        ];
        let variants = library.match_variants();
        // One per entry, in the cover candidates' order (a nameless one is skipped later).
        assert_eq!(variants.len(), 4);
        // A Steam game's own background is its hero only, checked on disk by the worker.
        assert!(matches!(
            library.own_backgrounds()[0],
            Some(super::ArtSource::SteamHero { .. })
        ));
        assert!(library.own_backgrounds()[2].is_none());
        assert_eq!(variants.len(), library.cover_candidates().len());
        assert_eq!(
            variants[0].store_ids,
            [crate::metadata::igdb::steam_id("620")]
        );
        assert_eq!(variants[0].platform, "pc");
        assert_eq!(variants[1].platform, "ps5");
        assert!(variants[1].store_ids.is_empty());
        assert_eq!(variants[2].platform, "pc");
        // A game's own ids are kept in order; a Steam game that sends its app id has it once.
        let id = |scheme: &str, value: &str| mygs_store_contract::Identity {
            scheme: scheme.into(),
            value: value.into(),
        };
        let sent = vec![id("igdb", "72"), id("steam-app", "620")];
        library.entries[0].game.ids = sent.clone();
        library.entries[2].game.ids = vec![id("gog-product", "1")];
        let variants = library.match_variants();
        assert_eq!(variants[0].store_ids, sent);
        assert_eq!(variants[2].store_ids, [id("gog-product", "1")]);
    }
}

#[cfg(test)]
mod source_art_tests {
    use super::super::{Art, Entry, HostLibrary, LibraryInputs};
    use super::ArtSource;
    use super::cover_tests::{epic, png_of};
    use crate::host_library::cover_source::CoverCache;
    use crate::host_library::files::write_private;
    use crate::metadata::identity::{ArtIds, Chosen, IdentityStore, Info, Record, SourceArt};
    use crate::metadata::{IGDB, STEAM_STORE, STEAMGRIDDB};
    use mygs_extension::supervisor::Timeouts;
    use mygs_library::LibraryGame;

    const GRID: &str = "https://cdn2.steamgriddb.com/grid/dd14.png";
    const HERO: &str = "https://cdn2.steamgriddb.com/hero/h22.png";
    const IGDB_COVER: &str = "https://images.igdb.com/igdb/image/upload/t_cover_big_2x/co1rs4.jpg";

    fn inputs(temp: &std::path::Path) -> LibraryInputs {
        LibraryInputs {
            launcher_ini: temp.join("Kyty.ini"),
            local_games: temp.join("config/mygs/local-games.json"),
            extensions: temp.join("extensions"),
            data_home: temp.join("data"),
        }
    }

    fn switches(inputs: &LibraryInputs, igdb: bool, sgdb: bool) {
        let file = inputs.metadata_settings();
        let mut switches = crate::metadata::settings::Settings::load(&file);
        switches.set(IGDB, igdb);
        switches.set(STEAMGRIDDB, sgdb);
        switches.save(&file).unwrap();
    }

    /// A local game with no art of its own, matched and with SteamGridDB choices stored.
    fn library(temp: &std::path::Path, igdb: bool, sgdb: bool, grid: bool) -> HostLibrary {
        let inputs = inputs(temp);
        switches(&inputs, igdb, sgdb);
        let store = IdentityStore::load(inputs.identity_store());
        let art = ArtIds {
            cover: Some("co1rs4".into()),
            background: Some("ar5l8".into()),
        };
        store
            .put(
                "local:p2",
                Record::found("igdb", 72, 72, Info::default(), art, 5),
            )
            .unwrap();
        store.remember_art(
            "local:p2",
            SourceArt {
                game: Some(5248),
                grid: grid.then(|| Chosen {
                    id: 14,
                    url: GRID.into(),
                }),
                hero: Some(Chosen {
                    id: 22,
                    url: HERO.into(),
                }),
                logo: None,
                checked_at: 5,
                seen_at: 5,
                asked: vec!["grid".into(), "hero".into()],
                refused: Vec::new(),
                inputs: None,
            },
        );
        store.save(&["local:p2".to_owned()].into(), 5).unwrap();
        let mut library = HostLibrary::new(inputs, Timeouts::default());
        library.entries = vec![Entry {
            game: LibraryGame {
                id: "local:p2".into(),
                source: "local".into(),
                source_id: "p2".into(),
                name: "Portal 2".into(),
                identity: None,
                ids: Vec::new(),
                installed: true,
                controllers: None,
                launch_ready: true,
                readiness_reason: String::new(),
            },
            game_id: "ab".repeat(32),
            ps5: None,
            art: Art::None,
        }];
        library
    }

    fn cache(library: &HostLibrary) -> CoverCache {
        CoverCache::new(library.inputs.cover_cache())
    }

    fn art(library: &HostLibrary, kind: &str) -> (u16, Vec<u8>) {
        let reply = library.art(&"ab".repeat(32), kind, None);
        (reply.status, reply.body)
    }

    /// Review Focus 5: a game's own portrait art always wins over a source's.
    #[test]
    fn own_cover_wins_over_sources() {
        let temp = tempfile::tempdir().unwrap();
        let own_cover = png_of(300, 450);
        let grid = png_of(600, 900);
        let art = temp.path().join("art");
        CoverCache::new(art.clone())
            .store_source(GRID, &grid)
            .unwrap();
        let epic_key = format!("{}.image", mygs_library::sha256_hex("epicgames:fortnite"));
        write_private(&temp.path().join("epic/art"), &epic_key, &own_cover).unwrap();
        let cover = |own| ArtSource::Cover {
            own: Box::new(own),
            name: "Fortnite".into(),
            cache: art.clone(),
            by_name: true,
            sources: vec![GRID.into()],
            later: Vec::new(),
        };
        assert_eq!(
            cover(epic(temp.path(), "fortnite")).read(None).body,
            own_cover
        );
        // Without its own cover the game takes the grid.
        assert_eq!(cover(epic(temp.path(), "other")).read(None).body, grid);
    }

    #[test]
    fn igdb_cover_used_when_no_grid() {
        let temp = tempfile::tempdir().unwrap();
        let library = library(temp.path(), true, true, false);
        let igdb_cover = png_of(528, 748);
        cache(&library)
            .store_source(IGDB_COVER, &igdb_cover)
            .unwrap();
        assert_eq!(art(&library, "cover"), (200, igdb_cover.clone()));
        // With a grid chosen and downloaded too, the owner's order decides: IGDB first by
        // default, the grid once SteamGridDB is placed above it.
        let temp = tempfile::tempdir().unwrap();
        let mut library = super::source_art_tests::library(temp.path(), true, true, true);
        let grid = png_of(600, 900);
        cache(&library).store_source(GRID, &grid).unwrap();
        cache(&library)
            .store_source(IGDB_COVER, &igdb_cover)
            .unwrap();
        assert_eq!(art(&library, "cover"), (200, igdb_cover));
        order(&mut library, &[STEAMGRIDDB, STEAM_STORE, IGDB]);
        assert_eq!(art(&library, "cover"), (200, grid));
    }

    fn order(library: &mut HostLibrary, ids: &[&str]) {
        let file = library.inputs.metadata_settings();
        let mut settings = crate::metadata::settings::Settings::load(&file);
        let ids: Vec<&str> = ids
            .iter()
            .copied()
            .chain([crate::metadata::WIKIDATA])
            .collect();
        settings.set_order(&ids).unwrap();
        settings.save(&file).unwrap();
        library.read_name_covers();
    }

    /// The Steam store's cover found by name takes its place in the owner's order: above
    /// SteamGridDB it wins over the grid, below it the grid wins. A game's own art still
    /// always wins (`own_cover_wins_over_sources`).
    #[test]
    fn the_cover_found_by_name_follows_the_order() {
        let temp = tempfile::tempdir().unwrap();
        let mut library = library(temp.path(), false, true, true);
        let grid = png_of(600, 900);
        let by_name = png_of(300, 450);
        cache(&library).store_source(GRID, &grid).unwrap();
        cache(&library).store("portal 2", Some(&by_name));
        assert_eq!(art(&library, "cover"), (200, by_name.clone()));
        order(&mut library, &[IGDB, STEAMGRIDDB, STEAM_STORE]);
        assert_eq!(art(&library, "cover"), (200, grid.clone()));
        order(&mut library, &[STEAMGRIDDB, IGDB, STEAM_STORE]);
        assert_eq!(art(&library, "cover"), (200, grid));
        order(&mut library, &[IGDB, STEAM_STORE, STEAMGRIDDB]);
        assert_eq!(art(&library, "cover"), (200, by_name));
    }

    #[test]
    fn hero_for_background_when_no_own_background() {
        let temp = tempfile::tempdir().unwrap();
        let library = library(temp.path(), true, true, true);
        let hero = png_of(1920, 620);
        cache(&library).store_source(HERO, &hero).unwrap();
        assert_eq!(art(&library, "background"), (200, hero.clone()));
        // A game with a background of its own keeps it.
        let own = png_of(1280, 720);
        let epic_key = format!("{}.image", mygs_library::sha256_hex("epicgames:own"));
        write_private(&temp.path().join("epic/art"), &epic_key, &own).unwrap();
        let background = ArtSource::Background {
            first: Some(Box::new(ArtSource::Epic {
                root: temp.path().join("epic"),
                app: "own".into(),
                url: None,
                portrait_only: false,
                public: false,
            })),
            own: Box::new(ArtSource::None),
            sources: vec![HERO.into()],
            cache: library.inputs.cover_cache(),
        };
        assert_eq!(background.read(None).body, own);
        // IGDB's artwork when there is no hero.
        let artwork = "https://images.igdb.com/igdb/image/upload/t_1080p/ar5l8.jpg";
        let temp = tempfile::tempdir().unwrap();
        let library = super::source_art_tests::library(temp.path(), true, false, true);
        let wide = png_of(1920, 1080);
        cache(&library).store_source(artwork, &wide).unwrap();
        assert_eq!(art(&library, "background"), (200, wide));
    }

    /// A source turned off stops serving its art; the files stay for when it is on again.
    #[test]
    fn a_source_turned_off_serves_no_art() {
        let temp = tempfile::tempdir().unwrap();
        let mut library = library(temp.path(), false, false, true);
        cache(&library)
            .store_source(GRID, &png_of(600, 900))
            .unwrap();
        cache(&library)
            .store_source(HERO, &png_of(1920, 620))
            .unwrap();
        cache(&library)
            .store_source(IGDB_COVER, &png_of(528, 748))
            .unwrap();
        assert_eq!(art(&library, "cover").0, 404);
        assert_eq!(art(&library, "background").0, 404);
        // IGDB on, SteamGridDB off: IGDB's cover only.
        switches(&library.inputs, true, false);
        library.request_pass();
        assert_eq!(art(&library, "cover"), (200, png_of(528, 748)));
        assert_eq!(art(&library, "background").0, 404);
        // Both on: IGDB comes before SteamGridDB in the default order; the hero is the
        // only banner.
        switches(&library.inputs, true, true);
        library.request_pass();
        assert_eq!(art(&library, "cover"), (200, png_of(528, 748)));
        assert_eq!(art(&library, "background"), (200, png_of(1920, 620)));
    }

    /// M2: an Epic game's own landscape image is its banner; a source hero does not
    /// replace it. A portrait one is not, and the hero is used.
    #[test]
    fn an_epic_landscape_image_is_its_own_background() {
        let temp = tempfile::tempdir().unwrap();
        let mut library = library(temp.path(), false, true, true);
        let hero = png_of(1920, 620);
        cache(&library).store_source(HERO, &hero).unwrap();
        let epic_root = temp.path().join("epic");
        library.entries[0].art = Art::Epic {
            root: epic_root.clone(),
            app: "wide".into(),
            url: Some("https://cdn1.epicgames.com/x/wide.png".into()),
        };
        let key = format!("{}.image", mygs_library::sha256_hex("epicgames:wide"));
        let wide = png_of(1280, 720);
        write_private(&epic_root.join("art"), &key, &wide).unwrap();
        assert_eq!(art(&library, "background"), (200, wide));
        let own = library.own_backgrounds().remove(0).unwrap();
        assert!(own.has_background_on_disk());
        write_private(&epic_root.join("art"), &key, &png_of(300, 450)).unwrap();
        assert_eq!(art(&library, "background"), (200, hero));
    }

    /// An Epic cover of 1200x1600 is served at tile size; the downloaded original stays.
    #[test]
    fn a_large_epic_cover_is_served_tile_sized() {
        let temp = tempfile::tempdir().unwrap();
        let mut library = library(temp.path(), false, true, true);
        let epic_root = temp.path().join("epic");
        library.entries[0].art = Art::Epic {
            root: epic_root.clone(),
            app: "tall".into(),
            url: Some("https://cdn1.epicgames.com/x/tall.jpg".into()),
        };
        let key = format!("{}.image", mygs_library::sha256_hex("epicgames:tall"));
        let mut large = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(1200, 1600)
            .write_to(&mut large, image::ImageFormat::Jpeg)
            .unwrap();
        let large = large.into_inner();
        write_private(&epic_root.join("art"), &key, &large).unwrap();
        let (status, body) = art(&library, "cover");
        assert_eq!(status, 200);
        assert_eq!(
            crate::host_library::files::image_size(&body),
            Some((600, 800))
        );
        let (status, body) = art(&library, "thumb");
        assert_eq!(status, 200);
        assert_eq!(
            crate::host_library::files::image_size(&body),
            Some((300, 400))
        );
        assert_eq!(
            std::fs::read(epic_root.join("art").join(&key)).unwrap(),
            large
        );
    }

    /// A game without a logo, and one whose logo cannot be read, have no `title`.
    #[test]
    fn a_game_without_a_logo_has_no_title() {
        let temp = tempfile::tempdir().unwrap();
        let library = library(temp.path(), false, true, true);
        let path = format!("/mygs/v1/art/{}/title", "ab".repeat(32));
        let reply = library
            .handle("GET", &path, None, None, &super::super::RunState::default())
            .unwrap();
        assert_eq!(reply.status, 404);
        assert!(library.title_sources().is_empty());
    }

    /// `backdrop` is the background in 1280x720 on the art route; `background` stays full
    /// size, and a background that does not scale is served as it is.
    #[test]
    fn a_backdrop_is_the_background_fit_in_1280x720() {
        let temp = tempfile::tempdir().unwrap();
        let mut library = library(temp.path(), false, true, true);
        let epic_root = temp.path().join("epic");
        library.entries[0].art = Art::Epic {
            root: epic_root.clone(),
            app: "wide".into(),
            url: Some("https://cdn1.epicgames.com/x/wide.jpg".into()),
        };
        let key = format!("{}.image", mygs_library::sha256_hex("epicgames:wide"));
        let mut wide = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(1920, 1080)
            .write_to(&mut wide, image::ImageFormat::Jpeg)
            .unwrap();
        let wide = wide.into_inner();
        write_private(&epic_root.join("art"), &key, &wide).unwrap();
        let get = |kind: &str| {
            let path = format!("/mygs/v1/art/{}/{kind}", "ab".repeat(32));
            library
                .handle("GET", &path, None, None, &super::super::RunState::default())
                .unwrap()
        };
        assert_eq!(get("background").body, wide);
        let backdrop = get("backdrop");
        assert_eq!(backdrop.status, 200);
        assert_eq!(
            crate::host_library::files::image_size(&backdrop.body),
            Some((1280, 720))
        );
        assert_eq!(get("poster").status, 404);
        // A header with no picture behind it: the scale fails and the original is served.
        let broken = png_of(1920, 1080);
        write_private(&epic_root.join("art"), &key, &broken).unwrap();
        assert_eq!(get("backdrop").body, broken);
    }
}

/// Steam apps without a capsule of their own (demos, test servers): the full game's art
/// by the app record's `parent`, else the store header from the `icon` route.
#[cfg(test)]
mod parent_art_tests {
    use super::super::{Art, Entry, HostLibrary, LibraryInputs};
    use super::cover_tests::png_of;
    use crate::host_library::cover_source::CoverCache;
    use crate::host_library::files::{Fetched, NO_FETCH, write_private};
    use mygs_store_steam::LibraryAssets;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    fn library(temp: &Path, apps: &[(&str, LibraryAssets)]) -> HostLibrary {
        let inputs = LibraryInputs {
            launcher_ini: temp.join("Kyty.ini"),
            local_games: temp.join("config/mygs/local-games.json"),
            extensions: temp.join("extensions"),
            data_home: temp.join("data"),
        };
        let mut library = HostLibrary::new(inputs, mygs_extension::supervisor::Timeouts::default());
        library.steam_roots = vec![temp.join("client")];
        for (app, assets) in apps {
            library.steam_assets.insert((*app).into(), assets.clone());
        }
        library
    }

    fn add(library: &mut HostLibrary, app: &str, name: &str) -> String {
        let id = mygs_library::sha256_hex(&format!("steam:{app}"));
        library.entries.push(Entry {
            game: mygs_library::LibraryGame {
                id: format!("steam:{app}"),
                source: "steam".into(),
                source_id: app.into(),
                name: name.into(),
                identity: None,
                ids: Vec::new(),
                installed: true,
                controllers: None,
                launch_ready: true,
                readiness_reason: String::new(),
            },
            game_id: id.clone(),
            ps5: None,
            art: Art::Steam {
                app: app.into(),
                assets: library.steam_assets.get(app).cloned(),
            },
        });
        id
    }

    fn client_file(temp: &Path, file: &str, data: &[u8]) {
        let path = temp.join("client/appcache/librarycache").join(file);
        let (dir, name) = (path.parent().unwrap(), path.file_name().unwrap());
        write_private(dir, name.to_str().unwrap(), data).unwrap();
    }

    fn downloaded(library: &HostLibrary, key: &str, data: &[u8]) {
        let name = format!(
            "{}.image",
            mygs_library::sha256_hex(&format!("epicgames:{key}"))
        );
        write_private(&library.inputs.steam_root().join("art"), &name, data).unwrap();
    }

    fn child(parent: u32) -> LibraryAssets {
        LibraryAssets {
            parent: Some(parent),
            header: Some("header.jpg".into()),
            ..LibraryAssets::default()
        }
    }

    fn full_game() -> LibraryAssets {
        LibraryAssets {
            capsule: Some("abc/library_capsule.jpg".into()),
            hero: Some("library_hero.jpg".into()),
            ..LibraryAssets::default()
        }
    }

    /// The client's stand-in (the header stretched over a blur) is portrait: a size or
    /// shape check cannot tell it from a cover.
    fn stand_in() -> Vec<u8> {
        png_of(600, 900)
    }

    /// Demos, test builds and Spacewar carry `variant_kind`; a demo names its full game in
    /// `parent_id`. Everything else is as before.
    #[test]
    fn library_route_marks_demos_and_test_builds() {
        let temp = tempfile::tempdir().unwrap();
        let demo = |parent| LibraryAssets {
            demo: true,
            ..child(parent)
        };
        let mut library = library(
            temp.path(),
            &[
                ("219", demo(220)),
                (
                    "9001",
                    LibraryAssets {
                        demo: true,
                        ..LibraryAssets::default()
                    },
                ),
                ("220", full_game()),
                ("439700", LibraryAssets::default()),
            ],
        );
        add(&mut library, "219", "Half-Life 2: Demo");
        add(&mut library, "9001", "Old Demo");
        add(&mut library, "220", "Half-Life 2");
        add(&mut library, "439700", "H1Z1: Test Server");
        add(&mut library, "878760", "Realm Royale - Test Server");
        add(&mut library, "480", "Spacewar");
        let body = library.library_body(None, &super::super::RunState::default());
        let games = body["games"].as_array().unwrap();
        let field = |index: usize, key: &str| games[index].get(key).cloned();
        assert_eq!(field(0, "variant_kind"), Some("demo".into()));
        assert_eq!(field(0, "parent_id"), Some("220".into()));
        assert_eq!(field(1, "variant_kind"), Some("demo".into()));
        assert_eq!(field(1, "parent_id"), None);
        assert_eq!(field(2, "variant_kind"), None);
        assert_eq!(field(2, "parent_id"), None);
        for index in 3..6 {
            assert_eq!(field(index, "variant_kind"), Some("test".into()), "{index}");
            assert_eq!(field(index, "parent_id"), None);
        }
        // The rest of the entry is unchanged.
        assert_eq!(games[0]["title_key"], "name:half life 2");
        assert_eq!(games[0]["source_id"], "219");
    }

    #[test]
    fn an_owned_steam_games_named_remote_hero_wins_over_its_local_cover() {
        let temp = tempfile::tempdir().unwrap();
        let assets = LibraryAssets {
            hero: Some("def/library_hero.jpg".into()),
            ..full_game()
        };
        let mut library = library(temp.path(), &[("7", assets)]);
        let game = add(&mut library, "7", "Fixture");
        library.steam_owned.push(mygs_store_steam::OwnedGame {
            app_id: "7".into(),
            ..Default::default()
        });
        client_file(temp.path(), "7/abc/library_capsule.jpg", &stand_in());
        let hero = png_of(1280, 480);
        downloaded(&library, "steam-7-def/library_hero.jpg", &hero);

        NO_FETCH.set(true);
        let reply = library.art(&game, "background", None);
        NO_FETCH.set(false);

        assert_eq!(reply.body, hero);
    }

    #[test]
    fn a_demo_takes_its_full_games_capsule() {
        let temp = tempfile::tempdir().unwrap();
        let mut library = library(
            temp.path(),
            &[("22150", child(25800)), ("25800", full_game())],
        );
        // Not owned: the account owns neither the demo nor the full game.
        let demo = add(&mut library, "22150", "Europa Universalis III Demo");
        client_file(temp.path(), "22150/library_600x900.jpg", &stand_in());
        let header = png_of(460, 215);
        client_file(temp.path(), "22150/header.jpg", &header);
        NO_FETCH.set(true);
        // Not downloaded yet: the cover answers 404 at once (no fetch in the route), the
        // icon is the demo's header, never the stand-in.
        assert_eq!(library.art(&demo, "cover", None).status, 404);
        assert_eq!(library.art(&demo, "icon", None).body, header);
        // The worker downloads the full game's capsule from the public CDN.
        let candidates = library.cover_candidates();
        let (_, own) = &candidates[0];
        assert!(own.own_cover_request());
        NO_FETCH.set(false);
        let capsule = png_of(600, 901);
        downloaded(&library, "steam-25800-abc/library_capsule.jpg", &capsule);
        NO_FETCH.set(true);
        assert_eq!(library.art(&demo, "cover", None).body, capsule);
        // The full game's hero is the demo's banner once downloaded.
        let hero = png_of(1920, 620);
        downloaded(&library, "steam-25800-library_hero.jpg", &hero);
        assert_eq!(library.art(&demo, "background", None).body, hero);
        NO_FETCH.set(false);
        // The worker also keeps the demo's header in case the CDN lacks the capsule.
        let keys: Vec<String> = library
            .steam_downloads()
            .iter()
            .filter_map(|file| file.file_key().map(str::to_owned))
            .collect();
        assert_eq!(
            keys,
            ["steam-25800-library_hero.jpg", "steam-22150-header.jpg"]
        );
    }

    #[test]
    fn a_test_server_takes_its_full_games_capsule() {
        let temp = tempfile::tempdir().unwrap();
        let mut library = library(
            temp.path(),
            &[("439700", child(433850)), ("433850", full_game())],
        );
        let server = add(&mut library, "439700", "H1Z1: Test Server");
        client_file(temp.path(), "439700/library_600x900.jpg", &stand_in());
        // The full game's capsule in the client cache is served directly.
        let capsule = png_of(600, 902);
        client_file(temp.path(), "433850/abc/library_capsule.jpg", &capsule);
        client_file(temp.path(), "433850/library_600x900.jpg", &stand_in());
        NO_FETCH.set(true);
        assert_eq!(library.art(&server, "cover", None).body, capsule);
        NO_FETCH.set(false);
    }

    #[test]
    fn without_parent_or_capsule_the_icon_is_the_header() {
        let temp = tempfile::tempdir().unwrap();
        let header_only = LibraryAssets {
            header: Some("header.jpg".into()),
            ..LibraryAssets::default()
        };
        let mut library = library(
            temp.path(),
            &[("813000", header_only), ("480", LibraryAssets::default())],
        );
        let server = add(&mut library, "813000", "PUBG: Experimental Server");
        let spacewar = add(&mut library, "480", "Spacewar");
        for app in ["813000", "480"] {
            client_file(
                temp.path(),
                &format!("{app}/library_600x900.jpg"),
                &stand_in(),
            );
            client_file(
                temp.path(),
                &format!("{app}_library_600x900.jpg"),
                &stand_in(),
            );
        }
        NO_FETCH.set(true);
        for id in [&server, &spacewar] {
            for kind in ["cover", "icon", "background"] {
                let reply = library.art(id, kind, None);
                assert_eq!(reply.status, 404, "{kind}: the stand-in is never served");
            }
        }
        // The worker downloads the header the record names from the public CDN, and the
        // fixed `header.jpg` for an app whose record names none.
        let files = library.steam_downloads();
        let urls: Vec<_> = files
            .iter()
            .map(|file| match file {
                super::ArtSource::SteamFile { url, .. } => url.clone(),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            urls,
            [
                "https://shared.steamstatic.com/store_item_assets/steam/apps/813000/header.jpg",
                "https://cdn.cloudflare.steamstatic.com/steam/apps/480/header.jpg",
            ]
        );
        let header = png_of(460, 215);
        let cache = CoverCache::new(library.inputs.cover_cache());
        let mut asked = Vec::new();
        super::super::fetch_files(files, &cache, &AtomicBool::new(false), |file| {
            asked.push(file.file_key().unwrap().to_owned());
            if file.file_key() == Some("steam-813000-header.jpg") {
                downloaded(&library, "steam-813000-header.jpg", &header);
                Some(Fetched::Body(header.clone()))
            } else {
                Some(Fetched::Status(404))
            }
        });
        assert_eq!(asked, ["steam-813000-header.jpg", "steam-480-header.jpg"]);
        assert_eq!(
            library.art(&server, "cover", None).status,
            404,
            "never a wide cover"
        );
        assert_eq!(library.art(&server, "icon", None).body, header);
        assert_eq!(library.art(&spacewar, "icon", None).status, 404);
        // Neither is asked again: one is on disk, the other remembered as missing.
        super::super::fetch_files(
            library.steam_downloads(),
            &cache,
            &AtomicBool::new(false),
            |_| panic!("asked again"),
        );
        // A header in the client cache needs no download.
        let local = png_of(460, 216);
        client_file(temp.path(), "480/header.jpg", &local);
        assert_eq!(library.art(&spacewar, "icon", None).body, local);
        NO_FETCH.set(false);
    }

    /// A full game without a capsule (Penny Arcade's episodes): the demo shows its header.
    #[test]
    fn a_demo_whose_full_game_has_no_capsule_shows_its_header() {
        let temp = tempfile::tempdir().unwrap();
        let mut library = library(
            temp.path(),
            &[("18010", child(18000)), ("18000", LibraryAssets::default())],
        );
        let demo = add(&mut library, "18010", "Episode One Demo");
        client_file(temp.path(), "18010/library_600x900.jpg", &stand_in());
        let header = png_of(460, 215);
        client_file(temp.path(), "18010/header.jpg", &header);
        NO_FETCH.set(true);
        assert_eq!(library.art(&demo, "cover", None).status, 404);
        assert_eq!(library.art(&demo, "icon", None).body, header);
        NO_FETCH.set(false);
        assert_eq!(library.steam_downloads().len(), 1, "its header only");
    }

    /// A demo whose full game's hero is missing (not in the client cache, and not
    /// downloaded, for example after the CDN answered 404) lacks a banner, so the keyed
    /// sources are asked for one and theirs is served.
    #[test]
    fn a_demo_without_a_banner_takes_one_from_the_keyed_sources() {
        use crate::metadata::identity::{Chosen, SourceArt};
        let temp = tempfile::tempdir().unwrap();
        let mut library = library(
            temp.path(),
            &[("22150", child(25800)), ("25800", full_game())],
        );
        let demo = add(&mut library, "22150", "Europa Universalis III Demo");
        let backgrounds = library.own_backgrounds();
        let own = backgrounds[0].as_ref().unwrap();
        assert!(!own.has_background_on_disk(), "the worker asks the sources");
        let hero = "https://cdn2.steamgriddb.com/hero/h22.png";
        library.identity.remember_art(
            "steam:22150",
            SourceArt {
                game: Some(5248),
                grid: None,
                hero: Some(Chosen {
                    id: 22,
                    url: hero.into(),
                }),
                logo: None,
                checked_at: 5,
                seen_at: 5,
                asked: vec!["hero".into()],
                refused: Vec::new(),
                inputs: None,
            },
        );
        library.sgdb_on = true;
        let banner = png_of(1920, 620);
        CoverCache::new(library.inputs.cover_cache())
            .store_source(hero, &banner)
            .unwrap();
        NO_FETCH.set(true);
        assert_eq!(library.art(&demo, "background", None).body, banner);
        // Once the full game's hero is downloaded, it is the demo's own banner again.
        let parent_hero = png_of(1920, 621);
        downloaded(&library, "steam-25800-library_hero.jpg", &parent_hero);
        assert!(
            library.own_backgrounds()[0]
                .as_ref()
                .unwrap()
                .has_background_on_disk()
        );
        assert_eq!(library.art(&demo, "background", None).body, parent_hero);
        NO_FETCH.set(false);
    }
}

/// A store game's artwork (`StoreGame::artwork`, HTTPS URLs from any store, built in or an
/// extension): its cover, background and icon.
#[cfg(test)]
mod store_art_tests {
    use super::super::{HostLibrary, LibraryInputs};
    use super::cover_tests::png_of;
    use crate::host_library::files::{NO_FETCH, write_private};
    use mygs_extension::supervisor::Timeouts;
    use mygs_store_contract::{Artwork, InstallState, Platform, StoreGame};

    const COVER: &str = "https://images.gog-statics.com/box.jpg";
    const HERO: &str = "https://images.gog-statics.com/background.jpg";
    const ICON: &str = "https://images.gog-statics.com/icon.png";

    fn game(artwork: Artwork) -> StoreGame {
        StoreGame {
            id: "1863535689".into(),
            title: "Hello Neighbor Alpha Version".into(),
            artwork,
            platform: Platform::Windows,
            platforms: vec![Platform::Windows],
            install: InstallState::NotInstalled,
            owner: None,
            size: None,
            update_size: None,
            build: None,
            installations: Vec::new(),
            selected_installation: None,
            cloud_saves: None,
            controllers: None,
            ids: Vec::new(),
        }
    }

    fn library(temp: &std::path::Path, artwork: Artwork) -> HostLibrary {
        let inputs = LibraryInputs {
            launcher_ini: temp.join("Kyty.ini"),
            local_games: temp.join("config/mygs/local-games.json"),
            extensions: temp.join("extensions"),
            data_home: temp.join("data"),
        };
        let mut library = HostLibrary::new(inputs, Timeouts::default());
        library
            .store_games
            .insert("gog".into(), vec![game(artwork)]);
        library.rebuild();
        library
    }

    /// Where the pass keeps a store game's downloaded image of `kind`.
    fn downloaded(temp: &std::path::Path, kind: &str, url: &str, image: &[u8]) {
        let name = mygs_library::sha256_hex(&format!("epicgames:gog:1863535689:{kind}:{url}"));
        write_private(
            &temp.join("config/mygs/store-art/art"),
            &format!("{name}.image"),
            image,
        )
        .unwrap();
    }

    #[test]
    fn a_store_games_artwork_is_asked_for_and_served_from_its_cache() {
        let temp = tempfile::tempdir().unwrap();
        let library = library(
            temp.path(),
            Artwork {
                cover: Some(COVER.into()),
                hero: Some(HERO.into()),
                logo: None,
                icon: Some(ICON.into()),
            },
        );
        let id = library.entries[0].game_id.clone();
        // The background pass asks for the cover.
        let (_, own) = &library.cover_candidates()[0];
        assert!(own.own_cover_request(), "the pass downloads the cover");
        let backgrounds = library.own_backgrounds();
        let background = backgrounds[0].as_ref().unwrap();
        assert!(!background.has_background_on_disk());
        let (cover, hero, icon) = (png_of(342, 482), png_of(2560, 670), png_of(128, 128));
        downloaded(temp.path(), "cover", COVER, &cover);
        downloaded(temp.path(), "background", HERO, &hero);
        // A downloaded hero is the game's own background: no source looks for another.
        assert!(background.has_background_on_disk());
        downloaded(temp.path(), "icon", ICON, &icon);
        assert!(!library.cover_candidates()[0].1.own_cover_request());
        NO_FETCH.set(true);
        assert_eq!(library.art(&id, "cover", None).body, cover);
        assert_eq!(library.art(&id, "background", None).body, hero);
        assert_eq!(library.art(&id, "icon", None).body, icon);
        NO_FETCH.set(false);
    }

    /// The pass downloads a store game's hero, and asks no more once it has it or found it
    /// missing.
    #[test]
    fn the_pass_fetches_a_store_hero_until_it_has_it_or_found_it_missing() {
        let temp = tempfile::tempdir().unwrap();
        let library = library(
            temp.path(),
            Artwork {
                hero: Some(HERO.into()),
                ..Artwork::default()
            },
        );
        let backgrounds = library.own_backgrounds();
        let own = backgrounds[0].as_ref().unwrap();
        let cache = crate::host_library::cover_source::CoverCache::new(temp.path().join("covers"));
        let fetch = || super::super::fetch_store_background(own, &cache);
        NO_FETCH.set(true);
        let reached = std::panic::catch_unwind(std::panic::AssertUnwindSafe(fetch));
        assert!(reached.is_err(), "a hero not on disk is fetched");
        let super::ArtSource::Epic { app, .. } = own else {
            panic!("a store hero is a bare store source");
        };
        cache.store(&format!("own:epic:{app}"), None);
        fetch();
        cache.store(&format!("own:epic:{app}"), Some(&png_of(16, 16)));
        downloaded(temp.path(), "background", HERO, &png_of(2560, 670));
        fetch();
        NO_FETCH.set(false);
    }

    /// The background route does not fetch a store hero the pass found missing.
    #[test]
    fn the_route_does_not_fetch_a_store_hero_found_missing() {
        let temp = tempfile::tempdir().unwrap();
        let library = library(
            temp.path(),
            Artwork {
                hero: Some(HERO.into()),
                ..Artwork::default()
            },
        );
        let id = library.entries[0].game_id.clone();
        let backgrounds = library.own_backgrounds();
        let Some(super::ArtSource::Epic { app, .. }) = &backgrounds[0] else {
            panic!("a store hero is a bare store source");
        };
        let cache =
            crate::host_library::cover_source::CoverCache::new(library.inputs.cover_cache());
        cache.store(&format!("own:epic:{app}"), None);
        NO_FETCH.set(true);
        let reply = library.art(&id, "background", None);
        NO_FETCH.set(false);
        assert_eq!(reply.status, 404);
    }

    #[test]
    fn a_store_game_without_artwork_asks_for_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let library = library(temp.path(), Artwork::default());
        assert!(!library.cover_candidates()[0].1.own_cover_request());
        assert!(library.own_backgrounds()[0].is_none());
    }
}

#[cfg(test)]
mod store_field_tests {
    use super::super::{Art, Entry, HostLibrary, LibraryInputs, RunState};
    use crate::host_daemon::store_registry::{HostPolicy, StoreRegistry};
    use mygs_extension::supervisor::Timeouts;
    use mygs_library::LibraryGame;
    use mygs_store_contract::{Capabilities, Capability, StoreId, StoreIdentity};
    use serde_json::{Value, json};
    use std::sync::Arc;

    fn entry(source: &str, id: &str, installed: bool) -> Entry {
        Entry {
            game: LibraryGame {
                id: format!("{source}:{id}"),
                source: source.into(),
                source_id: id.into(),
                name: id.into(),
                identity: None,
                ids: Vec::new(),
                installed,
                controllers: None,
                launch_ready: installed,
                readiness_reason: String::new(),
            },
            game_id: mygs_library::sha256_hex(&format!("{source}:{id}")),
            ps5: None,
            art: Art::None,
        }
    }

    fn register(stores: &StoreRegistry, id: &str, source: &str, supported: &[Capability]) {
        stores
            .register(
                StoreIdentity {
                    id: StoreId::new(id).unwrap(),
                    name: id.into(),
                    icon: String::new(),
                },
                Capabilities {
                    supported: supported.iter().copied().collect(),
                    ..Capabilities::default()
                },
                HostPolicy {
                    library_source: Some(source.into()),
                    ..HostPolicy::default()
                },
                Box::new(|| anyhow::bail!("not built in this test")),
            )
            .unwrap();
    }

    fn rows(entries: Vec<Entry>, registry: bool) -> (HostLibrary, Vec<Value>) {
        let temp = tempfile::tempdir().unwrap();
        let mut library = HostLibrary::new(
            LibraryInputs {
                launcher_ini: temp.path().join("Kyty.ini"),
                local_games: temp.path().join("local.json"),
                extensions: temp.path().join("extensions"),
                data_home: temp.path().join("data"),
            },
            Timeouts::default(),
        );
        if registry {
            let stores = Arc::new(StoreRegistry::new());
            let all = [
                Capability::Download,
                Capability::Update,
                Capability::Verify,
                Capability::Uninstall,
            ];
            register(&stores, "steam", "steam", &all);
            register(&stores, "epic", "epicgames", &all);
            register(
                &stores,
                "gog",
                "gog",
                &[Capability::Download, Capability::Uninstall],
            );
            register(&stores, "ea", "ea", &all);
            stores.set_added("ea", false);
            register(&stores, "fix", "fix", &[Capability::Repair]);
            library.set_store_registry(stores);
        }
        library.entries = entries;
        let games = library.library_body(None, &RunState::default())["games"]
            .as_array()
            .unwrap()
            .clone();
        (library, games)
    }

    #[test]
    fn every_store_row_carries_its_store_and_install_capabilities() {
        let (_, games) = rows(
            vec![
                entry("epicgames", "Fortnite", false),
                entry("gog", "witcher", true),
                entry("gog", "gwent", false),
                entry("ea", "fifa", false),
                entry("local", "mine", true),
                entry("fix", "broken", true),
            ],
            true,
        );
        // Epic's library source is not its store id.
        assert_eq!(games[0]["store"], "epic");
        assert_eq!(games[0]["install_capabilities"], json!(["install"]));
        // Installed: what the store declares, never install.
        assert_eq!(games[1]["store"], "gog");
        assert_eq!(games[1]["install_capabilities"], json!(["uninstall"]));
        assert_eq!(games[2]["install_capabilities"], json!(["install"]));
        // A store the owner has not added offers nothing.
        assert_eq!(games[3]["store"], "ea");
        assert_eq!(games[3]["install_capabilities"], json!([]));
        // A local game belongs to no store.
        assert!(games[4].get("store").is_none());
        assert!(games[4].get("install_capabilities").is_none());
        // A store that repairs but does not verify offers its repair through verify.
        assert_eq!(
            games[5]["install_capabilities"],
            json!(["verify", "repair"])
        );
    }

    #[test]
    fn steam_rows_keep_their_values_and_the_foreign_rule() {
        let steam_game = |app: &str| mygs_store_steam::steam::SteamGame {
            id: format!("steam:{app}"),
            app_id: app.into(),
            name: app.into(),
            directory: format!("/games/{app}").into(),
            installed: true,
            reason: String::new(),
            launch: None,
        };
        let entries = || {
            vec![
                entry("steam", "10", false),
                entry("steam", "20", true),
                entry("steam", "30", true),
                entry("steam", "40", true),
            ]
        };
        for registry in [false, true] {
            let (mut library, _) = rows(entries(), registry);
            // 30 is installed by the Steam app, not managed by MyGS.
            library.steam = vec![steam_game("30"), steam_game("40")];
            // MyGS also has a copy of 40 (a pending record): it is not the Steam app's alone.
            library.steam_mygs_copies = ["40".to_owned()].into();
            let games = library.library_body(None, &RunState::default())["games"].clone();
            assert_eq!(games[0]["install_capabilities"], json!(["install"]));
            assert_eq!(
                games[1]["install_capabilities"],
                json!(["update", "verify", "repair", "move", "uninstall"])
            );
            assert_eq!(games[2]["install_capabilities"], json!(["uninstall"]));
            assert_eq!(
                games[3]["install_capabilities"],
                json!(["update", "verify", "repair", "move", "uninstall"])
            );
            let store = if registry {
                json!("steam")
            } else {
                Value::Null
            };
            assert_eq!(games[0]["store"], store);
        }
    }
}
