//! Pictures of the library tiles, the game page and the Downloads row, from fixture data alone.
//! Run with `MYGS_SNAPSHOTS=<dir>`.
use crate::app::{App, Message, Section};
use crate::state::downloads;
use crate::test_support::{cover, logo, paint, paint_after};
use crate::tokens;
use crate::views::{game, library};
use crate::window::SIZE;
use serde_json::json;
use std::fs;

#[test]
#[ignore = "writes PNGs to MYGS_SNAPSHOTS"]
fn download_snapshots() {
    let dir = std::env::var("MYGS_SNAPSHOTS").expect("set MYGS_SNAPSHOTS");
    fs::create_dir_all(&dir).unwrap();
    let mut app = App::default();
    app.window_size = SIZE;
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"view": "grid", "favorites": ["local:fav"], "hidden": []},
        "profiles": [],
        "localAvailable": true,
    }))));
    let _ = app.update(Message::Library(library::Msg::Read(
        "local".into(),
        Ok(json!({"online": true, "games": [
            {"id": "play", "title": "Playable", "source": "steam", "installed": true},
            {"id": "none", "title": "Not installed", "source": "steam", "installed": false},
            {"id": "away", "title": "Offline host", "source": "steam", "installed": true},
            {"id": "steam:40", "title": "Downloading", "source": "steam", "source_id": "40",
             "installed": false, "logo": true},
            {"id": "fav", "title": "Favourite", "source": "steam", "installed": true},
        ]})),
    )));
    app.game.stores = vec![json!({"source": "steam", "identity": {"id": "steam"}})];
    for game in &mut app.library.games {
        if game.id == "away" {
            game.online = false;
        }
    }
    let _ = app.update(Message::Downloads(crate::views::downloads::Msg::Reply(
        downloads::Then::Listed("local".into()),
        Ok(
            json!({"jobs": [{"id": "a", "kind": "download", "store": "steam",
            "game_id": "steam:40", "title": "Downloading", "updated": 1, "order": 1,
            "phase": {"state": "running"}, "status": "",
            "progress": {"fraction": 0.4, "bytes_done": 4_000_000_000u64,
                         "bytes_total": 10_000_000_000u64}, "payload": {}},
            {"id": "b", "kind": "download", "store": "steam", "game_id": "play",
            "title": "Playable", "updated": 1, "order": 2, "phase": {"state": "completed"},
            "status": "", "progress": {"fraction": 1.0}, "payload": {}}],
            "summary": {"bytes_per_second": 12_000_000, "active": 1, "free_space": null}}),
        ),
    )));
    let keys: Vec<String> = app.library.games.iter().map(|g| g.key()).collect();
    for (i, key) in keys.iter().enumerate() {
        let _ = app.update(Message::Library(library::Msg::Cover(
            key.clone(),
            Ok(json!({"dataUrl": cover(i as u8)})),
        )));
    }
    library::restore_focus(&mut app);
    app.focus.focused = None;
    paint(&app, &format!("{dir}/library-grid.png"));

    let key = "local:steam:40".to_string();
    let _ = app.update(Message::Library(library::Msg::Open(key.clone())));
    crate::views::library::logo::show(&mut app, &key, logo());
    paint(&app, &format!("{dir}/game-page-downloading.png"));

    let _ = app.update(Message::Open(Section::Downloads));
    paint(&app, &format!("{dir}/downloads-row.png"));
}

/// A game on this host played from a phone: the library, its page, and its page after Play
/// here (the spinner and Cancel only). Run with `MYGS_SNAPSHOTS=<dir>`.
#[test]
#[ignore = "writes PNGs to MYGS_SNAPSHOTS"]
fn remote_play_snapshots() {
    let dir = std::env::var("MYGS_SNAPSHOTS").expect("set MYGS_SNAPSHOTS");
    fs::create_dir_all(&dir).unwrap();
    let mut app = App::default();
    app.window_size = SIZE;
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"view": "grid", "favorites": [], "hidden": []},
        "profiles": [],
        "localAvailable": true,
    }))));
    let _ = app.update(Message::Library(library::Msg::Read(
        "local".into(),
        Ok(json!({"online": true, "games": [
            {"id": "a", "title": "Another game", "source": "steam", "installed": true},
            {"id": "b", "title": "Not installed", "source": "steam", "installed": false},
            {"id": "hades", "title": "Hades", "source": "steam", "installed": true,
             "running": true, "logo": true},
        ]})),
    )));
    app.game.stores = vec![json!({"source": "steam", "identity": {"id": "steam"}})];
    let keys: Vec<String> = app.library.games.iter().map(|g| g.key()).collect();
    for (i, key) in keys.iter().enumerate() {
        let _ = app.update(Message::Library(library::Msg::Cover(
            key.clone(),
            Ok(json!({"dataUrl": cover(i as u8)})),
        )));
    }
    let key = "local:hades".to_string();
    app.game.roster.insert(
        key.clone(),
        json!({"instance": "i", "state": "running", "screen": "Pixel 9", "screen_yours": false}),
    );
    library::restore_focus(&mut app);
    app.focus.focused = None;
    paint(&app, &format!("{dir}/1-library.png"));
    let _ = app.update(Message::Library(library::Msg::Open(key.clone())));
    crate::views::library::logo::show(&mut app, &key, logo());
    paint(&app, &format!("{dir}/2-game-page-playing-on-phone.png"));
    let _ = app.update(Message::Game(game::Msg::Press("game:play".into())));
    paint(&app, &format!("{dir}/3-after-play-here.png"));
}

/// A game playing on a paired host, first in the library with the recording ring around its
/// cover, at the bright and the dim end of the pulse. Run with `MYGS_SNAPSHOTS=<dir>`.
#[test]
#[ignore = "writes PNGs to MYGS_SNAPSHOTS"]
fn now_playing_snapshots() {
    let dir = std::env::var("MYGS_SNAPSHOTS").expect("set MYGS_SNAPSHOTS");
    fs::create_dir_all(&dir).unwrap();
    let mut app = App::default();
    app.window_size = SIZE;
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"view": "grid", "favorites": [], "hidden": []},
        "profiles": [],
        "localAvailable": true,
    }))));
    let _ = app.update(Message::Library(library::Msg::Read(
        "local".into(),
        Ok(json!({"online": true, "games": [
            {"id": "a", "title": "Another game", "source": "steam", "installed": true},
            {"id": "b", "title": "Not installed", "source": "steam", "installed": false},
        ]})),
    )));
    let _ = app.update(Message::Library(library::Msg::Read(
        "peer".into(),
        Ok(json!({"online": true, "games": [
            {"id": "hades", "title": "Hades", "source": "steam", "installed": true,
             "running": true},
        ]})),
    )));
    let keys: Vec<String> = app.library.games.iter().map(|g| g.key()).collect();
    for (i, key) in keys.iter().enumerate() {
        let _ = app.update(Message::Library(library::Msg::Cover(
            key.clone(),
            Ok(json!({"dataUrl": cover(i as u8)})),
        )));
    }
    let shelf = app.library.shelf(false);
    assert!(
        app.library.games[shelf[0].first].running(),
        "the paired host's running game sorts first"
    );
    library::restore_focus(&mut app);
    app.focus.focused = None;
    let cycle = tokens::MOTION_DRILL * 5;
    paint_after(&app, &format!("{dir}/1-playing-bright.png"), cycle * 4);
    paint_after(
        &app,
        &format!("{dir}/2-playing-dim.png"),
        cycle * 4 + cycle / 2,
    );
}

/// The group's now-playing snapshot: a paired host's game playing on a phone (first, with the
/// ring), its page saying Playing on Pixel 9 with Play here, and a game on this host in its own
/// window saying Playing here with Close game. Run with `MYGS_SNAPSHOTS=<dir>`.
#[test]
#[ignore = "writes PNGs to MYGS_SNAPSHOTS"]
fn now_playing_page_snapshots() {
    let dir = std::env::var("MYGS_SNAPSHOTS").expect("set MYGS_SNAPSHOTS");
    fs::create_dir_all(&dir).unwrap();
    let mut app = App::default();
    app.window_size = SIZE;
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"view": "grid", "favorites": [], "hidden": []},
        "profiles": [{"id": "peer", "name": "Den"}],
        "localAvailable": true,
        "localHostName": "GamingPc",
    }))));
    let _ = app.update(Message::Library(library::Msg::Read(
        "local".into(),
        Ok(json!({"online": true, "games": [
            {"id": "a", "title": "Another game", "source": "steam", "installed": true},
            {"id": "celeste", "title": "Celeste", "source": "steam", "installed": true},
        ]})),
    )));
    let _ = app.update(Message::Library(library::Msg::Read(
        "peer".into(),
        Ok(json!({"online": true, "games": [
            {"id": "hades", "title": "Hades", "source": "steam", "installed": true},
        ]})),
    )));
    app.game.stores = vec![json!({"source": "steam", "identity": {"id": "steam"}})];
    let keys: Vec<String> = app.library.games.iter().map(|g| g.key()).collect();
    for (i, key) in keys.iter().enumerate() {
        let _ = app.update(Message::Library(library::Msg::Cover(
            key.clone(),
            Ok(json!({"dataUrl": cover(i as u8)})),
        )));
    }
    let _ = app.update(Message::Library(library::Msg::NowPlaying(
        json!({"playing": [
            {"hostId": "peer", "gameId": "hades", "device": "Pixel 9", "deviceId": "p9",
             "yours": false, "state": "playing"},
        ]}),
    )));
    let shelf = app.library.shelf(false);
    assert_eq!(app.library.games[shelf[0].first].key(), "peer:hades");
    library::restore_focus(&mut app);
    app.focus.focused = None;
    paint(&app, &format!("{dir}/1-library-playing-on-pixel.png"));
    let _ = app.update(Message::Library(library::Msg::Open("peer:hades".into())));
    paint(&app, &format!("{dir}/2-page-playing-on-pixel.png"));
    let _ = app.update(Message::Library(library::Msg::NowPlaying(
        json!({"playing": [
            {"hostId": "local", "gameId": "celeste", "device": "GamingPc", "deviceId": "hp",
             "yours": true, "state": "playing"},
        ]}),
    )));
    let _ = app.update(Message::Library(library::Msg::Open("local:celeste".into())));
    paint(&app, &format!("{dir}/3-page-playing-here.png"));
}
