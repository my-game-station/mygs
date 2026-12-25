//! The Library and Favorites, as a grid and as the Shelf, with what opens over them.
use super::*;
use crate::state::add_game::Mode;
use iced::widget::image;
use library::{add::Event, filters};

pub const SCENES: &[Scene] = &[
    Scene("library/grid", "*mzh", |r| r.shelf(60)),
    Scene("library/grid-one", "s", |r| r.shelf(1)),
    Scene("library/grid-five", "sb", |r| r.shelf(5)),
    Scene("library/loading", "as", |r| {
        r.boot();
        r.app.library.loading = true;
    }),
    Scene("library/empty", "as", |r| {
        r.boot();
        r.read("local", true, vec![]);
        r.art();
        library::restore_focus(&mut r.app);
    }),
    Scene("library/no-match", "a", |r| {
        r.shelf(20);
        r.library(LibraryMsg::Query("zzz".into()));
        r.focus("library-empty");
    }),
    Scene("library/no-hidden", "", |r| {
        r.boot_with(json!({"hidden": []}));
        r.fill(5);
        r.app.library.set_filter("hidden", "hidden");
        r.focus("library-empty");
    }),
    Scene("library/all-offline", "", |r| {
        r.shelf(20);
        r.jobs(json!([]));
        r.read("local", false, vec![]);
        r.read("den", false, vec![]);
        r.app.connection = None;
    }),
    // Recomps after what plays: a file to choose, a setup to start, and one that runs.
    Scene("library/needs-setup", "asb", |r| {
        r.boot();
        let mut games: Vec<_> = (0..10).map(title).collect();
        for (i, state) in [(1, "needs_input"), (6, "not_built"), (8, "not_built")] {
            games[i]["installed"] = json!(false);
            games[i]["install_state"] = json!(state);
            games[i]["extension"] = json!("fernport");
            games[i]["source"] = json!("fernport");
            games[i]["art"] = json!(true);
        }
        r.read("local", true, games);
        r.jobs(json!([super::game_page::build("g08", json!({}))]));
        r.art();
        library::restore_focus(&mut r.app);
    }),
    // One store, two, and two with a third copy: installed, not installed, and on a white cover.
    Scene("library/two-stores", "as", |r| {
        r.boot();
        let copy = |i: usize, source: &str, installed: bool| {
            let mut game = title(i);
            game["id"] = json!(format!("{source}{i}"));
            game["source"] = json!(source);
            game["installed"] = json!(installed);
            game["art"] = json!(true);
            game
        };
        let mut games = vec![];
        for (i, installed) in [true, true, true, false, false, false, true, true, true]
            .into_iter()
            .enumerate()
        {
            let stores = [
                &["steam"][..],
                &["steam", "epicgames"],
                &["gog", "amazon", "steam"],
            ];
            let stores = if i == 6 { &["local"] } else { stores[i % 3] }.iter();
            games.extend(stores.map(|store| copy(i, store, installed)));
        }
        r.read("local", true, games);
        r.art();
        let white = image::Handle::from_rgba(200, 300, vec![255; 200 * 300 * 4]);
        for game in &r.app.library.games {
            if (6..9).any(|i| game.id.ends_with(&i.to_string())) {
                let art = crate::ui::cover::Art::Image(white.clone());
                r.app.covers.art.insert(game.key(), art);
            }
        }
        library::restore_focus(&mut r.app);
        r.pads(&["down", "down"]);
    }),
    Scene("library/tile-states", "as", states),
    Scene("library/tile-states-more", "as", |r| {
        states(r);
        r.pads(&["down", "down"]);
    }),
    Scene("library/long-and-missing", "as", |r| {
        r.boot();
        let long = |i: usize, art: bool| {
            let mut game = title(i);
            game["title"] = json!(format!("{LONG} {i}"));
            game["title_key"] = json!(format!("name:long {i}"));
            game["art"] = json!(art);
            game
        };
        let games = (0..8).map(|i| long(i, i % 2 == 0)).collect();
        r.read("local", true, games);
        r.art();
        library::restore_focus(&mut r.app);
        r.pad("right");
    }),
    Scene("library/search", "as", |r| {
        r.shelf(20);
        r.pad("search");
        r.library(LibraryMsg::Query("har".into()));
        r.focus(library::SEARCH_ID);
    }),
    Scene("library/search-focus", "h", |r| {
        r.shelf(20);
        r.focus(library::SEARCH_ID);
    }),
    Scene("library/add-focus", "h", |r| {
        r.shelf(20);
        r.focus("library-add");
    }),
    Scene("library/filters-button-focus", "h", |r| {
        r.shelf(20);
        r.focus("library-filters");
    }),
    Scene("library/filters", "*mzh", |r| {
        r.shelf(60);
        r.pad("filters");
    }),
    Scene("library/filters-changed", "a", |r| {
        r.shelf(60);
        r.pad("filters");
        r.app.library.set_filter("sort", "recent");
        r.app.library.set_filter("status", "ready");
        r.app.library.set_filter("extras", "true");
        r.pad("down");
    }),
    Scene("library/filters-reset", "h", |r| {
        r.shelf(60);
        r.pad("filters");
        r.app.library.set_filter("sort", "recent");
        r.focus("filters-reset");
    }),
    Scene("library/filter-choice-sort", "asz", |r| choice(r, "sort")),
    Scene("library/filter-choice-show", "", |r| choice(r, "hidden")),
    Scene("library/filter-choice-status", "", |r| choice(r, "status")),
    Scene("library/filter-choice-play", "s", |r| choice(r, "play")),
    Scene("library/filter-choice-source", "s", |r| choice(r, "source")),
    Scene("library/filter-choice-host", "as", |r| choice(r, "host")),
    Scene("library/menu", "ash", |r| {
        r.shelf(20);
        r.pad("library-context");
    }),
    Scene("library/menu-last", "", |r| {
        r.shelf(20);
        r.pad("library-context");
        r.pads(&["down"; 7]);
    }),
    Scene("library/menu-local", "", |r| {
        r.shelf(20);
        r.library(LibraryMsg::Context("local:g14".into()));
    }),
    Scene("library/menu-not-installed", "", |r| {
        r.shelf(20);
        r.library(LibraryMsg::Context("local:g17".into()));
    }),
    Scene("library/menu-long-title", "a", |r| {
        r.boot();
        let mut game = title(0);
        game["title"] = json!(LONG);
        r.read("local", true, vec![game]);
        r.art();
        library::restore_focus(&mut r.app);
        r.pad("library-context");
    }),
    Scene("library/download-question", "as", |r| {
        r.boot();
        let mut away = title(3);
        away["store"] = json!("amazon");
        away["install_capabilities"] = json!(["install"]);
        r.read("local", true, vec![title(0)]);
        r.read("den", true, vec![away]);
        r.art();
        r.library(LibraryMsg::Download("den:g03".into()));
        assert!(crate::views::dialogs::app::is_open(&r.app));
    }),
    Scene("library/favorites", "*", |r| {
        r.shelf(20);
        r.library(LibraryMsg::Favorites);
        r.land();
    }),
    Scene("library/favorites-empty", "a", |r| {
        r.boot_with(json!({"favorites": []}));
        r.fill(5);
        r.library(LibraryMsg::Favorites);
        r.land();
    }),
    Scene("library/shelf", "*mzh", |r| row(r, 60)),
    Scene("library/shelf-one", "s", |r| row(r, 1)),
    Scene("library/shelf-five", "b", |r| row(r, 5)),
    Scene("library/shelf-buttons", "ash", |r| {
        row(r, 20);
        r.pad("down");
    }),
    Scene("library/shelf-more-focus", "", |r| {
        row(r, 20);
        r.pads(&["down", "right"]);
    }),
    Scene("library/shelf-details", "a", |r| {
        row(r, 20);
        r.game(game::Msg::Reply(
            crate::state::game_page::Then::Record("local:g00".into()),
            Ok(super::game_page::record()),
        ));
        r.pads(&["down", "down"]);
    }),
    Scene("library/shelf-not-installed", "", |r| {
        row(r, 20);
        r.library(LibraryMsg::Select("local:g17".into()));
        r.pad("down");
    }),
    Scene("library/shelf-downloading", "", |r| {
        row(r, 20);
        r.library(LibraryMsg::Select("local:g03".into()));
        r.pad("down");
    }),
    Scene("library/shelf-paused", "", |r| {
        row(r, 20);
        r.library(LibraryMsg::Select("local:g10".into()));
        r.app.input.mode = InputMode::Controller;
        r.pad("down");
    }),
    Scene("library/shelf-uninstalling", "", |r| {
        row(r, 20);
        let mut gone = job("a", "g00", "running", 0.);
        gone["kind"] = json!("uninstall");
        r.jobs(json!([gone]));
        r.pad("down");
    }),
    Scene("library/shelf-not-ready", "", |r| {
        r.boot_with(json!({"view": "shelf"}));
        let mut game = title(4);
        game["launch_ready"] = json!(false);
        game["readiness_reason"] = json!("local-executable-missing");
        r.read("local", true, vec![game, title(1)]);
        r.art();
        library::restore_focus(&mut r.app);
    }),
    Scene("library/shelf-long-title", "as", |r| {
        r.boot_with(json!({"view": "shelf"}));
        let mut game = title(0);
        game["title"] = json!(LONG);
        game["art"] = json!(false);
        r.read("local", true, vec![game, title(1)]);
        r.art();
        library::restore_focus(&mut r.app);
    }),
    Scene("library/shelf-launching", "", |r| {
        row(r, 20);
        r.pad("confirm");
    }),
    Scene("library/shelf-empty", "", |r| {
        r.boot_with(json!({"view": "shelf"}));
        r.read("local", true, vec![]);
        r.art();
        library::restore_focus(&mut r.app);
    }),
    Scene("library/shelf-loading", "", |r| {
        r.boot_with(json!({"view": "shelf"}));
        r.app.library.loading = true;
    }),
    Scene("library/shelf-filters", "s", |r| {
        row(r, 20);
        r.pad("filters");
    }),
    Scene("library/add-pick", "ash", |r| add(r, 0)),
    Scene("library/add-pick-loading", "", |r| {
        r.shelf(5);
        r.library(LibraryMsg::StartAdd);
    }),
    Scene("library/add-pick-not-executable", "", |r| {
        r.shelf(5);
        r.library(LibraryMsg::StartAdd);
        said(r, "local.list", json!({}));
        pick(r, json!(["not-executable"]));
    }),
    Scene("library/add-pick-failed", "", |r| {
        r.shelf(5);
        r.library(LibraryMsg::StartAdd);
        said(r, "local.list", json!({}));
        r.pad("confirm");
        said(
            r,
            "app.pick-file",
            json!({"path": "/games/notes/readme.txt"}),
        );
        let serial = r.app.library.add.serial;
        let error = Err(json!({"code": "unsupported"}));
        r.library(LibraryMsg::Add(Event::Reply(
            serial,
            "local.inspect",
            error,
        )));
    }),
    Scene("library/add-pick-done", "", |r| {
        add(r, 0);
        pick(r, json!([]));
    }),
    Scene("library/add-runs", "asz", |r| add(r, 1)),
    Scene("library/add-which", "aszh", |r| add(r, 2)),
    Scene("library/add-which-none", "", |r| {
        add(r, 1);
        r.focus("add-next");
        r.pad("confirm");
        let away = json!({"results": [], "sources": [{"id": "igdb", "name": "IGDB"}],
            "unavailable": [{"source": "igdb", "code": "account"}]});
        said(r, "identity.search", away);
    }),
    Scene("library/add-which-searching", "", |r| {
        add(r, 1);
        r.focus("add-next");
        r.pad("confirm");
    }),
    Scene("library/add-art", "asmz", |r| add(r, 3)),
    Scene("library/add-art-searching", "", |r| {
        add(r, 2);
        r.pad("confirm");
    }),
    Scene("library/add-last", "as", |r| add(r, 4)),
    Scene("library/add-saving", "", |r| {
        add(r, 4);
        r.pad("confirm");
    }),
    Scene("library/add-save-failed", "", |r| {
        add(r, 4);
        r.pad("confirm");
        let serial = r.app.library.add.serial;
        let error = Err(json!({"code": "storage"}));
        r.library(LibraryMsg::Add(Event::Reply(serial, "local.add", error)));
    }),
    Scene("library/edit-identify", "a", |r| {
        edit(r, Mode::Identify);
        said(r, "identity.search", results());
        pictures(r);
    }),
    Scene("library/edit-reset", "as", |r| {
        edit(r, Mode::Identify);
        said(r, "identity.search", results());
        pictures(r);
        r.library(LibraryMsg::Add(Event::Click("add-reset".into())));
    }),
    Scene("library/edit-art", "a", |r| {
        edit(r, Mode::Art);
        said(r, "identity.art", art());
        pictures(r);
    }),
    Scene("library/edit-game", "a", |r| {
        edit(r, Mode::Edit);
        said(
            r,
            "local.list",
            json!({"games": [{"gameId": "g04", "game": {
            "name": "Cinder Road", "platform": "windows", "cwd": "/games/cinder",
            "executable": "/games/cinder/cinder.exe", "args": ["--windowed"]}}]}),
        );
    }),
];

/// One tile for each state, in one shelf.
fn states(r: &mut Room) {
    r.boot_with(json!({"favorites": ["local:g01"], "hidden": ["local:g02"]}));
    let named = |i: usize, name: &str, installed: bool| {
        let mut game = title(i);
        game["title"] = json!(name);
        game["title_key"] = json!(format!("name:{name}"));
        game["installed"] = json!(installed);
        // A store with downloads for the ones that have a job.
        game["source"] = json!("steam");
        game["art"] = json!(true);
        game
    };
    let states = [
        "Ready",
        "Favorite",
        "Hidden",
        "Playing",
        "Not installed",
        "Running",
        "Queued",
        "Paused",
        "Failed",
        "Needs you",
        "Updating",
        "Uninstalling",
        "Signing in",
        "Retrying",
    ];
    let mut games: Vec<_> = states
        .iter()
        .enumerate()
        .map(|(i, name)| named(i, name, !(4..10).contains(&i) && i < 12))
        .collect();
    games[3]["running"] = json!(true);
    let mut copy = title(20);
    copy["title"] = json!("Ready");
    copy["title_key"] = json!("name:Ready");
    copy["source"] = json!("gog");
    games.push(copy);
    r.read("local", true, games);
    let mut gone = named(30, "On an offline host", true);
    gone["art"] = json!(true);
    r.read("attic", true, vec![gone]);
    r.read("attic", false, vec![]);
    let one = |i: usize, state: &str, over: Value| {
        let mut job = job(&format!("{}", (b'a' + i as u8) as char), "g00", state, 0.45);
        job["game_id"] = json!(format!("steam:{}", 1000 + i));
        for (key, value) in over.as_object().into_iter().flatten() {
            job[key] = value.clone();
        }
        job
    };
    r.jobs(json!([
        one(5, "running", json!({})),
        one(6, "queued", json!({})),
        one(7, "paused_by_user", json!({})),
        one(8, "failed", json!({"status": "Disk full"})),
        one(
            9,
            "needs_owner",
            json!({"phase": {"state": "needs_owner", "fix": "Free space"}})
        ),
        one(10, "running", json!({"kind": "update"})),
        one(11, "running", json!({"kind": "uninstall"})),
        one(12, "running", json!({"step": "Signing in to Steam"})),
        one(13, "waiting_retry", json!({})),
    ]));
    r.app.library.set_filter("hidden", "all");
    r.art();
    library::restore_focus(&mut r.app);
}

fn choice(r: &mut Room, key: &'static str) {
    assert!(filters::KEYS.contains(&key));
    r.shelf(60);
    r.pad("filters");
    r.focus(&format!("filter:{key}"));
    r.pad("confirm");
    assert!(r.app.filter_choice.is_some());
}

/// The Shelf layout.
fn row(r: &mut Room, count: usize) {
    r.boot_with(json!({"view": "shelf"}));
    r.fill(count);
}

fn said(r: &mut Room, op: &'static str, reply: Value) {
    let serial = r.app.library.add.serial;
    r.library(LibraryMsg::Add(Event::Reply(serial, op, Ok(reply))));
}

fn pick(r: &mut Room, notes: Value) {
    r.pad("confirm");
    said(
        r,
        "app.pick-file",
        json!({"path": "/games/lantern/lantern.sh"}),
    );
    said(
        r,
        "local.inspect",
        json!({"inspection": {"kind": "script", "title": "Lantern Bay",
        "executable": "/games/lantern/lantern.sh", "cwd": "/games/lantern", "notes": notes}}),
    );
}

fn results() -> Value {
    let one = |i: usize, name: &str| {
        json!({"source": "igdb", "id": format!("{i}"), "name": name, "year": 2011 + i,
            "platforms": ["PC", "Switch"], "cover": format!("c{i}")})
    };
    json!({"results": [one(0, "Lantern Bay"), one(1, "Lantern Bay: Low Water"),
        one(2, LONG), one(3, "Bay of Lanterns"), one(4, "Lanterns")]})
}

fn art() -> Value {
    let list = |kind: &str, count: usize| -> Vec<_> {
        (0..count)
            .map(|i| json!({"art": format!("{kind}{i}")}))
            .collect()
    };
    json!({"covers": list("c", 8), "backgrounds": list("b", 4), "logos": list("l", 3),
        "selected": {"cover": "c0", "background": "b0", "logo": "l0"}})
}

/// The host's pictures for everything the dialog offers.
fn pictures(r: &mut Room) {
    let serial = r.app.library.add.serial;
    for kind in crate::state::add_game::KINDS {
        for i in 0..8_u8 {
            let letter = &kind[..1];
            let art = if kind == "logo" {
                logo()
            } else {
                art::baked(&format!("Lantern Bay {i}")).0
            };
            let event = Event::Picture(serial, format!("{kind}:{letter}{i}"), Some(art));
            r.library(LibraryMsg::Add(event));
        }
    }
}

/// Add game, up to this step.
fn add(r: &mut Room, step: usize) {
    r.shelf(5);
    r.library(LibraryMsg::StartAdd);
    said(r, "local.list", json!({}));
    if step == 0 {
        return;
    }
    pick(r, json!([]));
    r.focus("add-next");
    r.pad("confirm");
    if step > 1 {
        r.focus("add-next");
        r.pad("confirm");
        said(r, "identity.search", results());
        pictures(r);
    }
    if step > 2 {
        r.pad("confirm");
        said(r, "identity.art", art());
        pictures(r);
    }
    if step > 3 {
        r.focus("add-next");
        r.pad("confirm");
    }
    assert_eq!(r.app.library.add.step, step);
}

/// A dialog that About opens for a game the owner added.
fn edit(r: &mut Room, mode: Mode) {
    r.boot();
    let mut game = title(4);
    game["matched"] = json!("manual");
    r.read("local", true, vec![game]);
    r.art();
    r.open("local:g04");
    r.pad("menu");
    r.press("panel:tab:about");
    r.library(LibraryMsg::Edit(mode));
    assert!(library::add::active(&r.app));
}
