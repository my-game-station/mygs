//! Whole journeys through the library, driven from App with a pad: Add game, editing a game, the
//! shelf, and a held direction.
use crate::app::{App, Message};
use crate::tokens;
use crate::views::library;
use crate::window::SIZE;
use library::{Msg, add::Event};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
#[path = "journeys_edit_tests.rs"]
mod edit;
#[path = "journeys_shelf_tests.rs"]
mod shelf_steps;

/// The 1x1 translucent PNG of the retired Playwright fixtures (cover-loading, game management).
const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
/// add-game.smoke.js's wide logos of one colour: mostly #222 and nearly white.
const DARK_LOGO: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAFAAAAAUCAYAAAAa2LrXAAAANklEQVR42u3QMQ0AAAgDsGmZf4/ggY+kRw00bYe7SBAoUKBABAoUKBCBAgUKRKBAgQIRKPCDBTDst7kSa3KNAAAAAElFTkSuQmCC";
const BRIGHT_LOGO: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAFAAAAAUCAYAAAAa2LrXAAAANUlEQVR42u3QMQ0AAAgDsPmXvAc88JH0qIGm7XAXCQIFChSIQIECBSJQoECBCBQoUCACBX6w7pqKqd+ZfScAAAAASUVORK5CYII=";

struct Fixture(Value);
impl Fixture {
    fn app(&self) -> App {
        let mut app = App::default();
        app.window_size = SIZE;
        let _ = app.update(Message::Bootstrapped(Ok(self.0["bootstrap"].clone())));
        let _ = app.update(Message::Library(library::Msg::Read(
            "local".into(),
            Ok(self.0["library"].clone()),
        )));
        // Same 1x1 translucent PNG and absent portrait as managementFixture.
        let url = &format!("data:image/png;base64,{PIXEL}");
        for title in library::shelf(&app) {
            let game = &app.library.games[title.first];
            let key = game.key();
            let picture = Ok(json!({"dataUrl":url}));
            let msg = if game.title == "Steam fixture" {
                library::Msg::Icon(key, picture)
            } else {
                library::Msg::Cover(key, picture)
            };
            let _ = app.update(Message::Library(msg));
        }
        if let Some(game) = app.library.games.iter().find(|g| g.source == "local") {
            let id = game.id.clone();
            let _ = app.update(Message::Library(library::Msg::LocalRecords(Ok(
                json!({"games":[{"gameId":id,"game":{"executable":"/fixture/games/local.exe"}}]}),
            ))));
        }
        library::restore_focus(&mut app);
        app
    }
}
fn send(app: &mut App, msg: Msg) {
    let _ = app.update(Message::Library(msg));
}
fn reply(app: &mut App, op: &'static str, data: Value) {
    send(
        app,
        Msg::Add(Event::Reply(app.library.add.serial, op, Ok(data))),
    )
}
fn pad(app: &mut App, a: &'static str) {
    let _ = app.update(Message::Pad(a, "xbox"));
}
fn picked(app: &mut App, path: &str, inspection: Value) {
    reply(app, "app.pick-file", json!({"path":path}));
    reply(app, "local.inspect", json!({"inspection":inspection}));
}
fn add(app: &mut App, n: usize) -> Option<&'static str> {
    let tool = json!({"kind":"script","platform":"native","executable":"/games/tool/run.sh","args":[],"cwd":"/games/tool","title":"Run","notes":["not-executable"]});
    let action = match n {
        1 => "goto",
        2 | 13 | 16 | 32 => "waitFor",
        3 => {
            app.focus.focus("library-add");
            "focus"
        }
        8 | 17 | 22 | 24 | 27 | 28 => {
            pad(app, "up");
            "pad up"
        }
        10 | 20 | 21 => {
            pad(app, "down");
            "pad down"
        }
        25 | 29 => {
            pad(app, "right");
            "pad right"
        }
        12 | 31 => {
            pad(app, "back");
            "pad back"
        }
        18 => {
            send(app, Msg::Add(Event::Title("Ocarina of Time".into())));
            "fill"
        }
        19 => {
            send(app, Msg::Add(Event::Click("add-title".into())));
            reply(
                app,
                "identity.search",
                json!({"results":[
                    {"source":"igdb","id":"1029","name":"The Legend of Zelda: Ocarina of Time","year":1998,"platforms":["Nintendo 64"],"cover":"cover-1029"},
                    {"source":"igdb","id":"2909","name":"The Legend of Zelda: Ocarina of Time 3D","year":2011,"platforms":["Nintendo 3DS"]}
                ]}),
            );
            "key Enter"
        }
        4..=35 => {
            pad(app, "confirm");
            match n {
                4 => {
                    reply(app, "local.list", json!({}));
                    pad(app, "confirm");
                    reply(app, "app.pick-file", json!({"path":null}))
                }
                5 => picked(
                    app,
                    "/games/broken/Broken.desktop",
                    json!({"kind":"desktop","executable":"/games/broken/Broken.desktop","notes":["unknown-type"]}),
                ),
                6 => picked(app, "/games/tool/run.sh", tool),
                7 => {
                    reply(app, "local.fix_executable", json!({}));
                    let mut fixed = tool;
                    fixed["notes"] = json!([]);
                    reply(app, "local.inspect", json!({"inspection":fixed}))
                }
                9 => picked(
                    app,
                    "/games/longshot/Longshot.desktop",
                    json!({"kind":"desktop","platform":"native","executable":"/games/longshot/Longshot.AppImage","args":["--play"],"cwd":"/games/longshot","title":"Longshot","notes":[]}),
                ),
                15 => reply(app, "identity.search", json!({"results":[]})),
                23 | 33 => reply(
                    app,
                    "identity.art",
                    json!({"covers":[{"art":"art-c1"},{"art":"art-c2"},{"art":"art-c3"}],"backgrounds":[{"art":"art-b1"},{"art":"art-b2"}],"logos":[{"art":"art-l1"},{"art":"art-l2"}]}),
                ),
                35 => send(
                    app,
                    Msg::Add(Event::Reply(
                        app.library.add.serial,
                        "local.add",
                        Err(json!({})),
                    )),
                ),
                _ => {}
            }
            "pad confirm"
        }
        _ => return None,
    };
    if matches!(n, 19 | 23 | 33) {
        edit::pictures(app)
    }
    Some(action)
}
fn shelf(app: &mut App, f: &Fixture, n: usize) -> Option<&'static str> {
    if n > 13 {
        return shelf_steps::step(app, f, n);
    }
    let titles = library::shelf(app);
    let action = match n {
        1 => "goto",
        2 => {
            app.library.shelf_view = true;
            "evaluate"
        }
        3 => "waitFor",
        4 | 7 | 11 => {
            app.focus.focus(library::tile_key(&titles[0]));
            let _ = library::focus_moved(app);
            "focus"
        }
        5 | 9 | 13 => {
            pad(app, "right");
            "pad right"
        }
        6 | 8 | 10 | 12 => {
            let _ = app.update(Message::Tick(Instant::now() + tokens::MOTION_PEER));
            if n == 10 {
                send(app, Msg::Read("local".into(), Ok(f.0["library"].clone())))
            }
            send(
                app,
                Msg::Settled(app.library.focus_epoch, app.library.focused.clone()?),
            );
            if n == 10 {
                "waitForTimeout"
            } else {
                "waitForFunction"
            }
        }
        _ => return None,
    };
    Some(action)
}
#[test]
fn add_smoke_to_retry() {
    let mut app = App::default();
    for n in 1..=35 {
        add(&mut app, n).unwrap();
        if let Some(expected) = match n {
            4 | 5 | 8 | 9 => Some("add-path"),
            6 => Some("add-fix"),
            7 | 10 | 11 | 13 | 14 | 15 | 23 | 33 | 34 | 35 => Some("add-next"),
            17 | 19 => Some("add-title"),
            20 | 22 | 32 => Some("result-0"),
            21 => Some("result-1"),
            24 => Some("art-2-0"),
            25 => Some("art-2-1"),
            27 => Some("art-1-0"),
            28 => Some("art-0-0"),
            29 => Some("art-0-1"),
            _ => None,
        } {
            assert_eq!(
                app.focus.focused.as_deref(),
                Some(expected),
                "add-game.{n:03}"
            );
        }
    }
    let f = &app.library.add;
    assert_eq!(f.error, "Could not save");
    assert_eq!(f.step, 4);
    assert_eq!(f.chosen[0].as_deref(), Some("art-c2"));
    assert_eq!(f.chosen[2].as_deref(), Some("art-l2"));
}
fn many(app: &mut App, cover: bool) {
    let games:Vec<_>=(0..if cover{120}else{40}).map(|i|{
        let id=if cover{format!("{i:d>64x}")}else{format!("{i:c>64x}")};
        let title=if cover{format!("Cover {i:03}")}else{format!("Fixture {i:02}")};
        json!({"id":id,"source":"local","source_id":format!("fixture-{i}"),"title":title,"installed":true,"launch_ready":true,"capabilities":[]})
    }).collect();
    send(
        app,
        Msg::Read("local".into(), Ok(json!({"online":true,"games":games}))),
    );
    library::restore_focus(app);
}
fn hold(app: &mut App, direction: &'static str) {
    for _ in 0..10 {
        pad(app, direction);
        let _ = app.update(Message::Tick(Instant::now() + Duration::from_millis(110)));
    }
    let _ = app.update(Message::Tick(Instant::now() + Duration::from_millis(700)));
}
fn scroll(app: &mut App, n: usize) -> Option<&'static str> {
    Some(match n {
        1 => "goto",
        2 => {
            many(app, false);
            app.settings["reducedMotion"] = json!(false);
            "evaluate"
        }
        3 => "waitForFunction",
        4 => {
            hold(app, "down");
            "pad navigation"
        }
        5 => {
            app.library.shelf_view = true;
            let _ = library::focus_tile(app, true);
            send(
                app,
                Msg::Settled(app.library.focus_epoch, app.library.focused.clone()?),
            );
            let _ = app.update(Message::Tick(Instant::now() + tokens::MOTION_PEER));
            "evaluate"
        }
        6 => {
            app.focus.focus(library::tile_key(&library::shelf(app)[0]));
            let _ = library::focus_tile(app, true);
            // Programmatic focus reveals the first card before the details settle.
            let _ = app.update(Message::Tick(Instant::now() + tokens::MOTION_PEER));
            "focus"
        }
        7 => {
            let _ = app.update(Message::Tick(Instant::now() + Duration::from_millis(400)));
            send(
                app,
                Msg::Settled(app.library.focus_epoch, app.library.focused.clone()?),
            );
            "waitForTimeout"
        }
        8 => {
            hold(app, "right");
            send(
                app,
                Msg::Settled(app.library.focus_epoch, app.library.focused.clone()?),
            );
            "pad navigation"
        }
        _ => return None,
    })
}

#[test]
fn held_grid_and_shelf_end_on_the_expected_cover() {
    let mut app = App::default();
    app.window_size = SIZE;
    app.settings = json!({});
    for n in 2..=8 {
        scroll(&mut app, n).unwrap();
        if matches!(n, 4 | 8) {
            let index = if n == 4 { 35 } else { 10 };
            assert_eq!(
                app.focus.focused,
                Some(library::tile_key(&library::shelf(&app)[index]))
            );
            let (x, y) = app.shelf_scroll[&app.route.section.focus_key()];
            if n == 4 {
                assert!(y > 0.)
            } else {
                assert!((x - 10. * (SIZE.height * 0.17 + 20.)).abs() < 1.)
            }
        }
    }
}
