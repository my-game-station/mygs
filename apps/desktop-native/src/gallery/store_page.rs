//! The Store: its front, a category, the filter and the search, a game's and a recomp's page, and
//! what an install asks.
use super::*;
use crate::app::Section;
use crate::state::ext_store::Then;
use crate::views::store::Msg;

pub const SCENES: &[Scene] = &[
    Scene("store/front", "*mzh", front),
    Scene("store/front-lower", "as", |r| {
        front(r);
        r.pads(&["down", "right", "down", "down"]);
    }),
    Scene("store/older-host", "s", |r| filled(r, 31)),
    Scene("store/opening", "", opened),
    Scene("store/empty", "a", |r| filled(r, 0)),
    Scene("store/failed", "a", |r| {
        opened(r);
        let failed = Err(json!({"message": "no host", "code": "source-unreachable"}));
        r.send(Message::Store(Msg::Reply(Then::Listed, failed)));
        r.land();
    }),
    Scene("store/games", "as", |r| {
        front(r);
        r.pad("confirm");
    }),
    Scene("store/recomps", "asm", |r| {
        front(r);
        r.pads(&["right", "confirm"]);
    }),
    Scene("store/emulators", "", |r| {
        front(r);
        r.pads(&["right", "right", "confirm"]);
    }),
    Scene("store/no-extensions", "a", |r| {
        front(r);
        r.pads(&["right", "right", "right", "confirm"]);
    }),
    Scene("store/mods", "as", |r| {
        front(r);
        r.pads(&["right", "right", "right", "right", "confirm"]);
    }),
    Scene("store/filter", "asz", |r| {
        front(r);
        r.pads(&["confirm", "filters", "down", "confirm"]);
    }),
    Scene("store/search-open", "as", |r| {
        front(r);
        r.pad("search");
    }),
    Scene("store/search", "as", |r| {
        front(r);
        r.pad("search");
        r.send(Message::Store(Msg::Query("recompiled harbour".into())));
        r.send(Message::Store(Msg::Query("the".into())));
        r.land();
    }),
    Scene("store/no-match", "", |r| {
        front(r);
        r.pad("search");
        r.send(Message::Store(Msg::Query("nothing like this".into())));
        r.land();
    }),
    Scene("store/game", "*mz", game_page),
    Scene("store/game-bare", "s", |r| {
        front(r);
        r.focus(&format!("extstore:game:{}", named(7)));
        r.pad("confirm");
    }),
    Scene("store/recomp", "*mz", |r| {
        recomp_page(r);
    }),
    Scene("store/recomp-next", "as", |r| {
        recomp_page(r);
        let open = r.app.store.state.open.clone();
        let mut id = Value::Null;
        for item in r.app.store.state.items.iter_mut().flatten() {
            if open.as_deref() == item["repository"].as_str() {
                item["installed"] = json!(true);
                id = item["id"].clone();
            }
        }
        let mut game = super::game_page::needs_dump();
        game["extension"] = id;
        r.read("local", true, vec![game]);
        r.land();
    }),
    Scene("store/recomp-silent", "s", |r| details(r, 1)),
    Scene("store/recomp-long", "as", |r| details(r, 0)),
    Scene("store/recomp-installed", "", |r| details(r, 2)),
    Scene("store/versions", "as", |r| {
        recomp_page(r);
        r.pads(&["down", "confirm"]);
    }),
    Scene("store/readme", "a", |r| {
        recomp_page(r);
        r.pads(&["down", "down", "confirm"]);
    }),
    Scene("store/checking", "", |r| {
        details(r, 1);
        r.pad("confirm");
    }),
    Scene("store/refused", "a", |r| {
        details(r, 1);
        r.pad("confirm");
        let refused = json!({"ok": false, "code": "release-package-missing"});
        reply(r, Then::Inspected(repository(1)), refused);
    }),
    Scene("store/install-question", "ashz", asked),
    Scene("store/installing", "", |r| {
        asked(r);
        r.send(Message::Settings(prefs::Msg::Press(
            "settings:versions:consent".into(),
        )));
        r.send(Message::Settings(prefs::Msg::Press(
            "settings:dialog:ok".into(),
        )));
        r.land();
    }),
];

fn repository(i: usize) -> String {
    format!("example.org/made-up/entry-{i:02}")
}

/// Made-up entries: a very long one first, then a usual one and an installed one.
fn entry(i: usize) -> Value {
    let kind = ["recomp", "recomp", "emulator", "port", "recomp"][i % 5];
    let game = title(i)["title"].clone();
    let mut entry = json!({"repository": repository(i), "id": format!("entry-{i:02}"),
        "name": format!("{} Recompiled", game.as_str().unwrap()), "publisher": "Made Up Works",
        "type": kind, "game": game, "origin": "Nintendo 64", "tags": ["adventure"],
        "description": "A native port with higher frame rates and wide screens. Needs your own \
            game file.",
        "source": "made-up", "source_name": "Sample Source", "installed": i == 2,
        "sources": [{"id": "made-up", "name": "Sample Source"}], "updated": "2026-12-20"});
    if i == 0 {
        entry["name"] = json!("The Long Voyage Recompiled And Remastered");
        entry["game"] = json!(LONG);
        entry["publisher"] = json!("The Publisher With An Equally Long Name");
        entry["description"] = json!(format!("{LONG}. ").repeat(8));
    }
    if i == 1 {
        entry["sources"] = json!([{"id": "made-up", "name": "Sample Source"},
            {"id": "other", "name": "Another Source"}]);
    }
    entry
}

fn reply(r: &mut Room, then: Then, value: Value) {
    r.send(Message::Store(Msg::Reply(then, Ok(value))));
    r.land();
}
fn list(r: &mut Room, value: Value) {
    reply(r, Then::Listed, value);
}

/// The Store's tab, once the installed extensions are known.
fn opened(r: &mut Room) {
    r.shelf(5);
    r.send(Message::Open(Section::Settings));
    r.send(Message::Input(InputMode::Controller));
    let task = prefs::choose(&mut r.app, "Extensions");
    r.keep(task);
    // The one that the store calls installed.
    let mut mine = super::settings_pages::fernport();
    mine["id"] = json!("entry-02");
    mine["name"] = json!("Beacon Hollow Recompiled");
    super::settings_pages::said(
        r,
        crate::state::settings_pages::Then::Loaded("Extensions"),
        json!({"ok": true, "extensions": [mine]}),
    );
    let task = store::open(&mut r.app);
    r.keep(task);
    assert!(r.app.store.open);
}
fn filled(r: &mut Room, count: usize) {
    opened(r);
    let items: Vec<_> = (0..count).map(entry).collect();
    list(r, json!({"ok": true, "items": items}));
}
/// The same with all that a newer host says: pictures, stars, dates, sizes and features. Three
/// recomps are for one game, and one game has no cover.
fn rich_entry(i: usize) -> Value {
    let platforms = [
        "Nintendo 64",
        "PlayStation 2",
        "Nintendo Switch",
        "GameCube",
        "Xbox 360",
        "PlayStation 3",
        "Dreamcast",
        "Game Boy Advance",
        "PSP",
        "Saturn",
        "Wii",
        "Super Nintendo",
    ];
    let authors = ["harborworks", "Made Up Works", "nightowl", "Copper Fox"];
    let features = [
        "High FPS",
        "Ultrawide",
        "Mods",
        "Controller",
        "Upscaling",
        "Widescreen",
    ];
    let genres = ["adventure", "platformer", "racing", "rpg", "other"];
    let mut entry = entry(i.max(1));
    let game = if (40..42).contains(&i) {
        title(3)
    } else {
        title(i)
    };
    let game = game["title"].as_str().unwrap().to_owned();
    let suffix = ["Recompiled", "Unlocked", "Native"][i % 3];
    entry["repository"] = json!(repository(i));
    entry["id"] = json!(format!("entry-{i:02}"));
    entry["name"] = json!(format!("{game} {suffix}"));
    entry["game"] = json!(game);
    entry["type"] = json!("recomp");
    entry["origin"] = json!(platforms[(i * i + i / 3) % platforms.len()]);
    entry["publisher"] = json!(authors[i % authors.len()]);
    entry["installed"] = json!(i == 2 || i == 41);
    entry["genre"] = json!(genres[i % genres.len()]);
    entry["features"] = json!(
        features
            .iter()
            .skip(i % 3)
            .step_by(1 + i % 2)
            .collect::<Vec<_>>()
    );
    entry["stars"] = json!((i * 7919) % 900 + 3);
    entry["size"] = json!(40_000_000_u64 + (i as u64 * 97_000_003) % 900_000_000);
    entry["updated"] = json!(format!("2026-{:02}-{:02}", 1 + i % 12, 1 + (i * 5) % 27));
    entry["added"] = json!(format!("2025-{:02}-{:02}", 1 + (i * 5) % 12, 1 + i % 27));
    entry["year"] = json!(1996 + i % 14);
    entry["developer"] = json!("Lantern House");
    entry["icon"] = json!(i % 4 != 1);
    entry["cover"] = json!(i != 7);
    entry["hero"] = json!(true);
    entry["logo"] = json!(false);
    entry
}

/// Extensions of the other kinds, as a source of its own has them.
fn other(i: usize, kind: &str, name: &str) -> Value {
    json!({"repository": repository(i), "id": format!("entry-{i:02}"), "name": name,
        "publisher": "Made Up Works", "type": kind, "game": null, "origin": null, "tags": [],
        "description": "Plays your own games.", "source": "other", "source_name": "Another Source",
        "installed": false, "sources": [{"id": "other", "name": "Another Source"}]})
}

fn front(r: &mut Room) {
    rich(r, 48);
}

fn rich(r: &mut Room, count: usize) {
    opened(r);
    let mut items: Vec<_> = (0..count).map(rich_entry).collect();
    if count > 1 {
        items.push(other(90, "emulator", "Quartz"));
        items.push(other(91, "launcher", "Harbour Launcher"));
        items.push(other(92, "store", "Corner Store"));
    }
    list(r, json!({"ok": true, "items": items.clone()}));
    for item in items.iter().filter(|i| i["game"].is_string()) {
        let game = item["game"].as_str().unwrap();
        for which in ["cover", "hero", "icon", "logo"] {
            if item[which] != true {
                continue;
            }
            let art = match which {
                "cover" => art::baked(game).0,
                "logo" => logo(),
                _ => art::plain(game, which == "hero"),
            };
            let key = crate::state::ext_store::image(item, which);
            r.send(Message::Store(Msg::Picture(key, Some(art))));
        }
    }
    r.land();
}

fn named(i: usize) -> String {
    title(i)["title"].as_str().unwrap().to_lowercase()
}

/// The page of the game that has the most recomps, with what is told of it.
fn game_page(r: &mut Room) {
    front(r);
    r.focus(&format!("extstore:game:{}", named(3)));
    r.pad("confirm");
    let story = json!({"ok": true, "source": "Wikipedia", "pictures": ["one", "two", "three"],
        "summary": "A courier crosses a drowned valley to bring one last letter home. The road \
            changes with the tide, and every village on it remembers another ending. It was the \
            first game of its studio."});
    reply(r, Then::Story(named(3)), story);
    for (i, id) in ["one", "two", "three"].into_iter().enumerate() {
        let key = (id.to_owned(), "story", String::new());
        let art = art::plain(title(i + 9)["title"].as_str().unwrap(), true);
        r.send(Message::Store(Msg::Picture(key, Some(art))));
    }
    r.land();
}

/// A recomp's page with all that its project says.
fn recomp_page(r: &mut Room) {
    game_page(r);
    r.pad("confirm");
    let repository = r.app.store.state.open.clone().unwrap();
    let release = |tag: &str, day: &str, test: bool| {
        json!({"tag": tag, "published_at": format!("2026-12-{day}T10:00:00Z"), "prerelease": test,
            "notes": "A small update.\n\n## Fixes\n- **Handhelds** no longer turn off while shaders \
                are prepared\n- The controls page opens again\n- The lantern in the market hangs \
                where it should\n"})
    };
    let about = json!({"ok": true, "stars": 201, "downloads": 213_400,
        "readme": "# Recompiled\nRuns natively, **without** an emulator.\n\n## Install\n1. Choose \
            your game file\n2. Wait while it is built\n\n## Credits\n- Made Up Works\n",
        "releases": [release("nightly-88", "23", true), release("v4.3.1", "22", false),
            release("v4.3.0", "18", false)]});
    reply(r, Then::About(repository), about);
}

fn details(r: &mut Room, i: usize) {
    filled(r, 31);
    r.send(Message::Store(Msg::Press("extstore:mode:recomps".into())));
    r.send(Message::Input(InputMode::Controller));
    if i == 2 {
        r.send(Message::Store(Msg::Press("extstore:mode:emulators".into())));
        r.send(Message::Input(InputMode::Controller));
    }
    r.focus(&format!("extstore:item:{}", repository(i)));
    r.pad("confirm");
}

/// The host read the entry; what it would install is shown.
fn asked(r: &mut Room) {
    details(r, 1);
    r.pad("confirm");
    let release = |version: &str, channel: &str| {
        json!({"tag": format!("v{version}"), "version": version, "channel": channel,
            "installable": true})
    };
    reply(
        r,
        Then::Inspected(repository(1)),
        json!({"ok": true,
        "url": "https://example.org/made-up/entry-01",
        "store": {"source": "made-up", "repository": repository(1)},
        "releases": [release("1.2.0", "stable"), release("1.1.0", "stable"),
            release("1.3.0-beta", "testing")],
        "channels": [{"id": "stable", "name": "Stable", "default": true},
            {"id": "testing", "name": "Testing"}],
        "summary": {"url": "https://example.org/made-up/entry-01", "agreed": "abc",
            "tag": "v1.2.0", "version": "1.2.0",
            "id": "entry-01", "name": "Ash and Ivy Recompiled",
            "method": {"kind": "recomp", "programs": ["ash-and-ivy", "setup"]}}}),
    );
    assert_eq!(r.app.route.modal, "settings-dialog");
}
