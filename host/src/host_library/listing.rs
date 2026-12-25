//! What the source entry of an installed recomp says about its game: the name, console and
//! pictures its library entry shows. The last entry seen is kept beside the extension,
//! so the game stays the same when its source is removed or lists it no more.
use crate::host_daemon::extension_sources;
use crate::operations::jobs;
use mygs_extension::sources::Entry;
use mygs_store_contract::Artwork;
use std::collections::BTreeMap;
use std::path::Path;

const FILE: &str = ".listing.json";
const LIMIT: u64 = 256 * 1024;

/// The entry of the recomp installed in `folder` from the repository `url`: the source's now,
/// else the kept one. An entry of another repository is never taken.
pub(super) fn of(
    folder: &Path,
    id: &str,
    url: Option<&str>,
    listed: &BTreeMap<String, Entry>,
) -> Option<Entry> {
    let repository = extension_sources::normal_repository(url?);
    let same = |entry: &Entry| entry.id == id && entry.identity() == repository;
    let path = folder.join(FILE);
    let kept = jobs::read_bounded(&path, LIMIT)
        .ok()
        .flatten()
        .and_then(|value| serde_json::from_value::<Entry>(value).ok())
        .filter(same);
    let Some(now) = listed.get(id).filter(|entry| same(entry)) else {
        return kept;
    };
    // Never into the folder of an extension being removed: the write would make it again.
    if kept.as_ref() != Some(now)
        && folder.join(".current").is_file()
        && let Err(e) = jobs::persist(&path, now)
    {
        mygs_library::log::line(
            "host",
            &format!("myhost: extension {id}: its source entry is not kept: {e:#}"),
        );
    }
    Some(now.clone())
}

/// The entry's pictures as a store game's artwork; `None` when it names none.
pub(super) fn artwork(entry: &Entry) -> Option<Artwork> {
    let artwork = Artwork {
        cover: entry.shown.cover.clone(),
        hero: entry.shown.hero.clone(),
        logo: entry.logo.clone(),
        icon: entry.shown.cover.clone().or_else(|| entry.icon.clone()),
    };
    (artwork != Artwork::default()).then_some(artwork)
}

/// The game's name, when the entry has one.
pub(super) fn game(entry: &Entry) -> Option<&str> {
    entry
        .game
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use super::super::cover_source::CoverCache;
    use super::super::files::Fetched;
    use super::super::routes::ArtSource;
    use super::super::{HostLibrary, InProcessLibrary, LibraryInputs, RunState, recomp_mark};
    use mygs_extension::supervisor::Timeouts;
    use serde_json::{Value, json};
    use std::path::Path;
    use std::sync::Arc;

    fn put(path: &Path, value: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, value).unwrap();
    }

    fn entry(game: Value) -> Value {
        json!({
            "id": "sample", "kind": "recomp", "repository": "https://git.example/O/Sample",
            "host": "git.example", "owner": "O", "repo": "Sample", "name": "Sample",
            "publisher": "O", "updated": "2026-12-19", "description": "A native version.",
            "tags": [], "game": game, "origin": "Nintendo Switch 2",
            "icon": "https://pictures.example/icon.png",
            "logo": "https://pictures.example/logo.png",
            "shown": {
                "cover": "https://pictures.example/cover.jpg",
                "hero": "https://pictures.example/hero.jpg",
                "genre": "puzzle", "features": [], "stars": null, "size": null, "added": null,
                "year": 2026, "developer": null,
            },
        })
    }

    /// The owner's list with `entries` in the source the recomp was installed from.
    fn sources(data: &Path, entries: Value) {
        let state = json!({
            "version": 1, "choices": {}, "installed_from": {"sample": "s1"},
            "sources": [{
                "id": "s1", "url": "https://git.example/O/List", "key": "k", "certified": false,
                "accepted": true, "name": "List", "publisher": "O", "entries": entries,
                "refreshed_unix": 1, "broken": null, "serial": 1, "index_sha256": "",
            }],
        });
        put(&data.join("extension-sources.json"), &state.to_string());
    }

    async fn listed(library: &mut HostLibrary) -> Value {
        library.reload().await;
        library.library_body(None, &RunState::default())["games"][0].clone()
    }

    /// Without a new install the recomp is listed as the game it is, with that game's
    /// pictures and console; its own name is the copy's. Its source may go.
    #[tokio::test]
    async fn a_recomp_is_listed_as_the_game_of_its_source_entry() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let inputs = LibraryInputs {
            launcher_ini: base.join("Kyty.ini"),
            local_games: base.join("config/mygs/local-games.json"),
            extensions: base.join("extensions"),
            data_home: base.join("data"),
        };
        // No Steam folder: the scan would read the real one of the account that runs the test.
        let ini = format!("[Launcher]\nsteam_roots={}\n", base.join("none").display());
        put(&inputs.launcher_ini, &ini);
        let data = mygs_library::layout::data(&inputs.data_home);
        let (install, saves) = (
            base.join("Recomps/sample"),
            base.join("Recomps/sample.data"),
        );
        std::fs::create_dir_all(&saves).unwrap();
        put(&install.join("Game"), "#!/bin/sh\n");
        let version = inputs.extensions.join("sample/1.0.0");
        let source = json!({
            "url": "https://git.example/O/Sample", "owner": "O", "repo": "Sample",
            "forge": "gitea", "commit": "a".repeat(40), "method": "recomp", "version": "1.0.0",
        });
        put(
            &inputs.extensions.join("sample/.source.json"),
            &source.to_string(),
        );
        put(&version.join(".source.json"), &source.to_string());
        put(&inputs.extensions.join("sample/.current"), "1.0.0");
        put(
            &version.join("myextension.toml"),
            "id = \"sample\"\nname = \"Sample\"\nversion = \"1.0.0\"\nlicense = \"Unknown\"\n\
             protocol = 3\nroles = [\"launcher\"]\nrecomp = true\n[assets]\nicon = \"icon.png\"\n\
             logo = \"logo.png\"\nbadge = \"badge.svg\"\n[[channels]]\nid = \"stable\"\n\
             name = \"Stable\"\nprerelease = false\ndefault = true\n",
        );
        let recomp = json!({"format": 1, "name": "Sample", "start": {"program": ["Game"]}});
        put(&version.join("recomplauncher.json"), &recomp.to_string());
        let state = json!({"install": install, "data": saves,
            "release_files": ["recomplauncher.json", "Game"]});
        put(&version.join("reader-state.json"), &state.to_string());

        let extensions = inputs.extensions.clone();
        let mut library = HostLibrary::new(inputs, Timeouts::default());
        let plain = listed(&mut library).await;
        assert_eq!(plain["name"], "Sample", "{plain}");
        assert!(
            plain["copy_name"].is_null() && plain["info"].is_null(),
            "{plain}"
        );
        // An app knows a recomp by this, not by a badge it lacks.
        assert_eq!(plain["recomp"], true, "{plain}");
        assert_eq!(plain["source_name"], "Sample");
        assert!(plain["extension_badge"].is_null(), "{plain}");

        sources(&data, json!([entry(json!("The Example of Time"))]));
        let game = listed(&mut library).await;
        assert_eq!(game["id"], plain["id"], "play time and settings stay");
        assert_eq!(game["name"], "The Example of Time", "{game}");
        assert_eq!(game["copy_name"], "Sample");
        assert_eq!(game["title_key"], "name:the example of time");
        assert_eq!(
            game["info"],
            json!({"name": "The Example of Time", "summary": null, "year": 2026,
                "genres": ["Puzzle"], "platforms": ["Nintendo Switch 2"], "source": "listing"})
        );
        // Matched online as that game on its console, not as a PC game.
        let variant = library.match_variants().remove(0);
        assert_eq!(variant.name, "The Example of Time");
        assert_eq!(variant.platform, "switch2");
        // Its pictures go through the pass that downloads a store game's.
        let url = |source: &ArtSource| match source {
            ArtSource::Epic { url, public, .. } => (url.clone().unwrap(), *public),
            _ => panic!("not a picture from the web"),
        };
        assert_eq!(
            url(&library.cover_candidates()[0].1),
            ("https://pictures.example/cover.jpg".into(), true)
        );
        assert_eq!(
            url(library.own_backgrounds()[0].as_ref().unwrap()),
            ("https://pictures.example/hero.jpg".into(), true)
        );
        assert_eq!(
            library.listed_logos(),
            [Some("https://pictures.example/logo.png".to_owned())]
        );

        // Its icon, once fetched, is its mark: known to the apps as a change, and served by key.
        let wanted = library.marks_wanted();
        let folder = extensions.join("sample");
        assert_eq!(
            wanted,
            [(folder.clone(), "https://pictures.example/icon.png".into())]
        );
        let mut icon = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(200, 200)
            .write_to(&mut icon, image::ImageFormat::Png)
            .unwrap();
        let cache = CoverCache::new(base.join("marks-cache"));
        let changes = library.changes();
        let before = changes.since(None)["library"].clone();
        assert!(recomp_mark::take(
            &folder,
            &wanted[0].1,
            &cache,
            &mut |_| Fetched::Body(icon.get_ref().clone())
        ));
        let marked = listed(&mut library).await;
        assert_ne!(changes.since(None)["library"], before);
        let key = marked["extension_badge"].as_str().unwrap().to_owned();
        assert_eq!(marked["recomp"], true);
        assert!(library.marks_wanted().is_empty());
        let shared = InProcessLibrary(Arc::new(tokio::sync::Mutex::new(library)));
        let served = shared.icon("sample", &key).await.unwrap();
        assert_eq!(served.content_type, "image/png");
        let mut library = Arc::into_inner(shared.0).unwrap().into_inner();

        // The source lists it no more, then is gone.
        sources(&data, json!([]));
        assert_eq!(listed(&mut library).await["name"], "The Example of Time");
        std::fs::remove_file(data.join("extension-sources.json")).unwrap();
        assert_eq!(listed(&mut library).await["name"], "The Example of Time");

        // An entry that names another repository is not this recomp's.
        let mut other = entry(json!("Another Game"));
        other["repo"] = json!("Other");
        sources(&data, json!([other]));
        assert_eq!(listed(&mut library).await["name"], "The Example of Time");
        // One that names no game keeps the recomp's own name, with its pictures.
        sources(&data, json!([entry(json!(null))]));
        let unnamed = listed(&mut library).await;
        assert_eq!(unnamed["name"], "Sample", "{unnamed}");
        assert!(unnamed["info"].is_null(), "{unnamed}");
        assert_eq!(library.listed_logos().len(), 1);
    }
}
