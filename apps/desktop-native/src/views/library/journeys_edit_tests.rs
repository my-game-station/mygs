//! Second half of Add game, then editing it. The host model answers the native
//! controller with fixed records.
use super::*;
use crate::state::{add_game::KINDS, game_panel::Tab};
use crate::ui::cover::Art;
use crate::views::game;
const LOCAL: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const NAME: &str = "The Legend of Zelda: Ocarina of Time";
pub(super) fn pictures(app: &mut App) {
    let data = PIXEL;
    let art = Art::from_data_url(&format!("data:image/png;base64,{data}")).unwrap();
    let f = &app.library.add;
    let mut keys = Vec::new();
    for (kind, choices) in KINDS.iter().zip(&f.art) {
        keys.extend(choices.iter().map(|id| format!("{kind}:{id}")));
    }
    keys.extend(
        f.results
            .iter()
            .filter_map(|c| c["cover"].as_str())
            .map(|id| format!("cover:{id}")),
    );
    for key in keys {
        send(
            app,
            Msg::Add(Event::Picture(
                app.library.add.serial,
                key,
                Some(art.clone()),
            )),
        )
    }
}
fn logo(app: &mut App, id: &str, bright: bool) {
    let png = if bright { BRIGHT_LOGO } else { DARK_LOGO };
    library::logo::show(
        app,
        &format!("local:{id}"),
        Art::from_data_url(png).unwrap(),
    );
}
fn local(app: &mut App) -> &mut crate::state::titles::Game {
    app.library
        .games
        .iter_mut()
        .find(|g| g.id == LOCAL)
        .unwrap()
}
fn search(app: &mut App) {
    reply(
        app,
        "identity.search",
        json!({"results":[{"source":"steam-store","id":"570940","name":"Local fixture","year":2016,"platforms":["PC"],"cover":"cover-570940"}]}),
    );
    pictures(app);
}
fn art(app: &mut App) {
    reply(
        app,
        "identity.art",
        json!({"covers":[{"art":"art-c1"},{"art":"art-c2"},{"art":"art-c3"}],"backgrounds":[{"art":"art-b1"},{"art":"art-b2"}],"logos":[{"art":"art-l1"},{"art":"art-l2"}],"selected":{"cover":"art-c1","background":"art-b1","logo":"art-l1"}}),
    );
    pictures(app);
}
fn finish(app: &mut App) {
    for (op, payload) in app.library.add.identities(LOCAL) {
        let game = local(app);
        game.raw["matched"] = json!("manual");
        if let Some(logo) = payload.get("logo") {
            game.raw["logo"] = json!(!logo.is_null())
        }
        if payload.get("logo_file").is_some() {
            game.raw["logo"] = json!(true)
        }
        reply(app, op, json!({}));
    }
    // The identity write invalidates the old cover and schedules a reread.
    // Complete that request before observing the updated About sheet.
    if !app.covers.art.contains_key(&format!("local:{LOCAL}")) {
        let url = PIXEL;
        send(
            app,
            Msg::Cover(
                format!("local:{LOCAL}"),
                Ok(json!({"dataUrl":format!("data:image/png;base64,{url}")})),
            ),
        );
    }
}
pub(super) fn step(app: &mut App, f: &Fixture, n: usize) -> Option<&'static str> {
    let added = format!("{:e>64}", 1);
    let action = match n {
        36 => {
            pad(app, "confirm");
            let (_, run) = app.library.add.run();
            assert_eq!(
                run,
                json!({"name":NAME,"executable":"/games/longshot/Longshot.AppImage","cwd":"/games/longshot","args":["--play"],"platform":"native"})
            );
            reply(app, "local.add", json!({"gameId":added}));
            assert_eq!(
                app.library.add.identities(&added),
                [(
                    "identity.set",
                    json!({"gameId":added,"source":"igdb","id":"1029","cover":"art-c2","background":"art-b1","logo":"art-l2"})
                )]
            );
            reply(app, "identity.set", json!({}));
            let mut data = f.0["library"].clone();
            data["games"].as_array_mut().unwrap().push(json!({"id":added,"title":NAME,"source":"local","installed":true,"launch_ready":true,"logo":true,"matched":"manual","executable":"/games/longshot/Longshot.AppImage"}));
            send(app, Msg::Refresh("local".into(), Ok(data)));
            logo(app, &added, false);
            "pad confirm"
        }
        37 | 38 => {
            if n == 37 {
                pad(app, "back")
            }
            let t = library::shelf(app)
                .into_iter()
                .find(|t| {
                    app.library.games[t.first].title == if n == 37 { NAME } else { "Steam fixture" }
                })
                .unwrap();
            app.focus.focus(library::tile_key(&t));
            let _ = library::focus_moved(app);
            "evaluate"
        }
        39 => {
            send(app, Msg::Open(format!("local:{LOCAL}")));
            let _ = game::open_panel(app);
            "evaluate"
        }
        40 => {
            let _ = app.update(Message::Game(game::Msg::Press(Tab::About.key())));
            "click"
        }
        41 => {
            app.focus.focus("identify");
            "focus"
        }
        // 73 and 74 stepped the Windows environment choice, removed in 0246.
        44 | 47 | 58 | 63 | 65 | 71 | 73 | 74 | 77 | 86 => "waitFor",
        51 | 110 | 114 => "evaluate",
        66 => {
            send(app, Msg::Add(Event::Click("file-2".into())));
            reply(
                app,
                "app.pick-file",
                json!({"path":"/fixture/art/logo.webp"}),
            );
            "click"
        }
        67 => {
            send(app, Msg::Add(Event::Click("add-next".into())));
            finish(app);
            "click"
        }
        43 | 57 | 85 => {
            pad(app, "back");
            "pad back"
        }
        48 | 83 | 88 | 94 | 95 | 103 | 109 => {
            pad(app, "up");
            "pad up"
        }
        49 | 91 | 92 => {
            pad(app, "left");
            "pad left"
        }
        60 | 79 | 89 | 104 | 111 => {
            pad(app, "right");
            "pad right"
        }
        52 | 55 | 68 | 69 | 75 | 78 | 96 | 98 | 99 | 100 | 106 | 113 => {
            pad(app, "down");
            "pad down"
        }
        42..=115 => {
            pad(app, "confirm");
            match n {
                42 | 45 | 54 | 62 | 76 => search(app),
                46 | 64 | 80 | 84 | 87 | 102 | 108 => art(app),
                53 | 101 | 107 | 115 => {
                    finish(app);
                    if n >= 107 {
                        logo(app, LOCAL, n == 107)
                    }
                }
                61 => {
                    local(app).raw["matched"] = Value::Null;
                    reply(app, "identity.edit", json!({}))
                }
                70 => reply(
                    app,
                    "local.list",
                    json!({"environments":[{"profile":{"id":"fixture-env"}}],"games":[{"gameId":LOCAL,"game":{"name":"Local fixture","platform":"windows","executable":"/fixture/games/local.exe","cwd":"/fixture/games","environment_id":"fixture-env","args":[]}}]}),
                ),
                82 => {
                    reply(app, "local.update", json!({}));
                    finish(app)
                }
                97 => reply(
                    app,
                    "app.pick-file",
                    json!({"path":"/fixture/art/cover.png"}),
                ),
                _ => {}
            }
            "pad confirm"
        }
        _ => return None,
    };
    Some(action)
}
#[test]
fn replay_existing_local_game() {
    let f = Fixture(
        json!({"bootstrap":{"localAvailable":true,"profiles":[],"settings":{}},"library":{"online":true,"games":[{"id":LOCAL,"source":"local","title":"Local fixture","installed":true},{"id":"b","title":"Steam fixture","source":"steam"}]}}),
    );
    let mut app = f.app();
    for n in 1..=115 {
        if n <= 35 {
            add(&mut app, n);
        } else {
            step(&mut app, &f, n);
        }
        let expected = match n {
            41 | 44 | 53 | 61 | 67 => "identify",
            42 | 45 | 54 | 62 | 76 => "result-0",
            46 | 52 | 64 | 70 | 72 | 75 | 79 | 80 | 81 | 84 | 87 | 100 | 106 | 113 => "add-next",
            48 | 88 | 91 | 103 | 109 => "art-2-0",
            49 | 92 => "art-2-2",
            55 | 58 | 78 => "add-reset",
            56 | 59 => "reset-cancel",
            60 => "reset-yes",
            68 | 83 | 86 | 101 | 107 | 115 => "edit-art",
            69 | 82 => "edit-game",
            89 | 104 | 111 => "art-2-1",
            94 => "art-1-0",
            95 => "art-0-0",
            96 | 97 => "file-0",
            98 => "file-1",
            99 => "file-2",
            _ => continue,
        };
        assert_eq!(
            app.focus.focused.as_deref(),
            Some(expected),
            "add-game.{n:03}"
        );
        let form = &app.library.add;
        if n == 81 {
            assert!(form.identities(LOCAL).is_empty());
            assert!(form.run().1.get("environmentId").is_none());
        }
        if n == 100 {
            assert_eq!(
                form.identities(LOCAL),
                [(
                    "identity.edit",
                    json!({"gameId":LOCAL,"cover_file":"/fixture/art/cover.png","logo":null})
                )]
            );
        }
    }
}
