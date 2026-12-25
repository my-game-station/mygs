//! The shelf after its row has settled: details, menu, embedded panel, search and filter.
use super::*;
use crate::input::InputMode;
use crate::state::{
    game_panel::{PanelThen, Tab},
    launch::start_launch,
};
use crate::views::game;
use iced::keyboard::{Key, Modifiers, key::Named};

fn focus(app: &mut App, key: &str) {
    app.focus.focus(format!("tile:{key}"));
    let _ = library::focus_moved(app);
}
pub(super) fn settle(app: &mut App) {
    let _ = app.update(Message::Tick(Instant::now() + tokens::MOTION_PEER));
    if let Some(key) = app.library.focused.clone() {
        send(app, Msg::Settled(app.library.focus_epoch, key));
    }
}
pub(super) fn step(app: &mut App, f: &Fixture, n: usize) -> Option<&'static str> {
    let titles = app.library.titles();
    let local = titles
        .iter()
        .find(|t| app.library.games[t.first].title == "Local fixture")?;
    let other = titles
        .iter()
        .find(|t| app.library.games[t.first].title == "Steam fixture")?;
    let action = match n {
        14 => {
            let msg = crate::app::key_message(
                &Key::Named(Named::F10),
                Modifiers::SHIFT,
                iced::event::Status::Ignored,
            )?;
            let _ = app.update(msg);
            "key Shift+F10"
        }
        15 | 25 | 42 | 44 | 54 => {
            pad(app, "back");
            "pad back"
        }
        16 | 37 => {
            settle(app);
            "waitForFunction"
        }
        17 | 23 => {
            pad(app, "left");
            "pad left"
        }
        18 => {
            pad(app, "confirm");
            // The browser replaces prepareLaunch with a recorder. No bridge
            // tasks run here either. End the synthetic request after dispatch.
            app.game.launch = None;
            app.game.busy = false;
            "pad confirm"
        }
        19 => {
            app.game.launch = Some(start_launch(&app.library.games[local.first].key(), None));
            "evaluate"
        }
        20 => {
            pad(app, "right");
            "pad right"
        }
        21 => {
            settle(app);
            pad(app, "menu");
            "waitForTimeout"
        }
        22 => {
            app.game.launch = None;
            "evaluate"
        }
        24 | 26 | 43 => {
            pad(app, "down");
            "pad down"
        }
        27 => {
            pad(app, "up");
            "pad up"
        }
        28 | 32 => {
            let _ = app.update(Message::Input(InputMode::Mouse));
            let _ = app.update(Message::Hover(library::tile_key(if n == 28 {
                other
            } else {
                local
            })));
            "move"
        }
        29 | 30 => {
            send(app, Msg::Select(other.key.clone()));
            "click"
        }
        31 | 34 => {
            settle(app);
            "waitForTimeout"
        }
        33 => {
            focus(app, &local.key);
            "down"
        }
        35 => {
            for _ in 0..2 {
                send(app, Msg::Select(other.key.clone()))
            }
            "dblclick"
        }
        36 => {
            let _ = app.update(Message::Input(InputMode::Keyboard));
            focus(app, &local.key);
            "focus"
        }
        38 => {
            pad(app, "menu");
            for (then, k) in [
                (PanelThen::Definitions, "definitions"),
                (PanelThen::Values, "resolved"),
            ] {
                if !f.0[k].is_null() {
                    let _ = app.update(Message::Game(game::Msg::Panel(then, Ok(f.0[k].clone()))));
                }
            }
            "pad menu"
        }
        39 => {
            let _ = app.update(Message::Unhover(library::tile_key(local)));
            let _ = app.update(Message::Game(game::Msg::Press(Tab::Maintenance.key())));
            "click"
        }
        40 => {
            app.focus.focus("panel:act:hide");
            "focus"
        }
        41 | 48 => {
            pad(app, "confirm");
            "pad confirm"
        }
        45 => {
            app.library.hidden.clear();
            "evaluate"
        }
        46 => {
            *app.library.favorites = titles.iter().map(|t| t.key.clone()).collect();
            let _ = app.update(Message::Library(crate::views::library::Msg::Favorites));
            library::restore_focus(app);
            "evaluate"
        }
        47 => {
            app.focus.focus("shelf-favorite");
            "focus"
        }
        49 => {
            app.library.favorites.clear();
            let _ = app.update(Message::Library(crate::views::library::Msg::Favorites));
            "evaluate"
        }
        50 => {
            send(app, Msg::Query("no such game".into()));
            pad(app, "menu");
            "evaluate"
        }
        51 => {
            send(app, Msg::CloseSearch);
            "evaluate"
        }
        52 => {
            app.library.set_filter("source", "steam");
            library::restore_focus(app);
            let _ = library::focus_moved(app);
            settle(app);
            "evaluate"
        }
        53 => {
            send(app, Msg::Open(local.key.clone()));
            "evaluate"
        }
        55 => {
            app.library.set_filter("source", "all");
            "evaluate"
        }
        _ => return None,
    };
    Some(action)
}

#[test]
fn replay_shelf_to_filtered_notification() {
    let f = Fixture(
        json!({"bootstrap":{"localAvailable":true,"profiles":[],"settings":{}},"library":{"online":true,"games":[{"id":"a","title":"Local fixture","source":"local"},{"id":"b","title":"Steam fixture","source":"steam"}]}}),
    );
    let mut app = f.app();
    for n in 1..=55 {
        shelf(&mut app, &f, n).unwrap();
        let expected = match n {
            5 | 6 | 9 | 10 | 13 | 15 | 16 | 20 | 21 | 23..=27 | 42 | 43 | 44 | 48 | 54 => match n {
                23 | 25 | 27 | 48 => "tile:local:a",
                24 | 26 | 43 => "shelf-main",
                _ => "tile:local:b",
            },
            // The menu opens on its main action.
            14 => "play",
            18 => "tile:local:a",
            _ => "",
        };
        if !expected.is_empty() {
            assert_eq!(
                app.focus.focused.as_deref(),
                Some(expected),
                "library-shelf.{n:03}"
            );
        }
        match n {
            14 => assert_eq!(app.library.context.as_deref(), Some("local:b")),
            18 | 21 | 28 | 34 => {
                assert_eq!(app.library.detail.as_deref(), Some("local:a"));
                assert!(app.panel.is_none());
            }
            48 => assert_eq!(app.library.detail.as_deref(), Some("local:a")),
            29 | 31 | 35 | 42 | 54 => {
                assert_eq!(app.library.detail.as_deref(), Some("local:b"), "step {n}")
            }
            38 | 41 => assert!(
                app.panel.is_some() && library::embedded(&app),
                "step {n} panel {} embedded {} selected {:?} focus {:?} modal {}",
                app.panel.is_some(),
                app.library.embedded,
                app.route.selected,
                app.focus.focused,
                app.route.modal
            ),
            50 => assert!(app.library.detail.is_none() && app.panel.is_none()),
            53 => {
                assert_eq!(app.route.selected.as_deref(), Some("local:a"));
                assert!(!library::embedded(&app))
            }
            _ => {}
        }
    }
}
