use crate::app::{App, Message, Section};
use crate::input::InputMode;
use crate::state::titles::Mark;
use serde_json::json;

use super::{AbsoluteOffset, Msg, SHELF_ID, shelf};

fn app_with_games() -> App {
    let mut app = App::default();
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"view": "grid", "favorites": [], "hidden": []},
        "profiles": [],
        "localAvailable": true,
    }))));
    let games: Vec<_> = ["Alpha", "Beta", "Gamma", "Delta", "Epsilon", "Zeta", "Eta"]
        .iter()
        .map(|t| json!({"id": t.to_lowercase(), "title": t, "favorite": false, "hidden": false}))
        .collect();
    let _ = app.update(Message::Library(Msg::Read(
        "local".into(),
        Ok(json!({"online": true, "games": games})),
    )));
    app
}

#[test]
fn the_pad_walks_from_the_nav_into_the_grid_and_a_opens_the_game_page() {
    let mut app = app_with_games();
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    assert_eq!(app.focus.focused.as_deref(), Some("tile:local:alpha"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    assert_eq!(app.focus.focused.as_deref(), Some("tile:local:beta"));
    assert_eq!(app.library.focused.as_deref(), Some("local:beta"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert_eq!(app.route.selected.as_deref(), Some("local:beta"));
    // Back returns to the tile it opened from.
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert_eq!(app.route.selected, None);
    assert_eq!(app.focus.focused.as_deref(), Some("tile:local:beta"));
}

#[test]
fn a_refresh_keeps_focus_on_its_title_and_a_title_that_left_hands_it_to_the_first() {
    let mut app = app_with_games();
    app.focus.focus("tile:local:gamma");
    app.library.focused = Some("local:gamma".into());
    let read = |games: serde_json::Value| {
        Message::Library(Msg::Read(
            "local".into(),
            Ok(json!({"online": true, "games": games})),
        ))
    };
    let _ = app.update(read(
        json!([{"id": "aa", "title": "Aardvark"}, {"id": "gamma", "title": "Gamma"}]),
    ));
    assert_eq!(app.focus.focused.as_deref(), Some("tile:local:gamma"));
    let _ = app.update(read(json!([{"id": "aa", "title": "Aardvark"}])));
    assert_eq!(app.focus.focused.as_deref(), Some("tile:local:aa"));
}

#[test]
fn filters_open_with_x_and_left_right_step_a_row_while_up_down_move() {
    let mut app = app_with_games();
    let _ = app.update(Message::Navigate(InputMode::Controller, "filters"));
    assert!(app.route.filters_open);
    assert_eq!(app.focus.focused.as_deref(), Some("filter:sort"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    assert_eq!(app.library.filters.sort, "title-asc");
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("filter:sort"),
        "Right changed the value, not focus"
    );
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    assert_eq!(app.focus.focused.as_deref(), Some("filter:playable"));
    // Playable first is a switch: A flips it in place.
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert!(!app.library.filters.playable_first);
    assert_eq!(app.focus.focused.as_deref(), Some("filter:playable"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert!(app.library.filters.playable_first);
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    assert_eq!(app.focus.focused.as_deref(), Some("filter:hidden"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert_eq!(app.library.filters.hidden, "visible");
    assert_eq!(app.focus.focused.as_deref(), Some("filter-option:0"));
    let _ = app.update(Message::Pad("down", "xbox"));
    let _ = app.update(Message::Pad("confirm", "xbox"));
    assert_eq!(app.library.filters.hidden, "hidden");
    assert_eq!(app.focus.focused.as_deref(), Some("filter:hidden"));
    let _ = app.update(Message::Pad("confirm", "xbox"));
    assert_eq!(app.focus.focused.as_deref(), Some("filter-option:1"));
    let _ = app.update(Message::Pad("up", "xbox"));
    let _ = app.update(Message::Pad("back", "xbox"));
    assert_eq!(app.library.filters.hidden, "hidden");
    assert!(app.route.filters_open);
    assert_eq!(app.focus.focused.as_deref(), Some("filter:hidden"));
    // Back closes the column first.
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert!(!app.route.filters_open);
}

#[test]
fn hover_marks_a_favourite_and_favorites_shows_it() {
    let mut app = app_with_games();
    let _ = app.update(Message::Input(InputMode::Mouse));
    let _ = app.update(Message::Hover("tile:local:gamma".into()));
    assert_eq!(
        app.library.focused.as_deref(),
        Some("local:gamma"),
        "hover selects the game"
    );
    let _ = app.update(Message::Library(Msg::Mark(
        "local:gamma".into(),
        Mark::Favorite,
    )));
    assert_eq!(app.library.favorites, ["local:gamma"]);
    assert_eq!(app.library.pending.len(), 1, "waits for the host");
    let _ = app.update(Message::Library(crate::views::library::Msg::Favorites));
    assert_eq!(super::shelf(&app).len(), 1);
}

#[test]
fn search_narrows_the_shelf_and_back_clears_it() {
    let mut app = app_with_games();
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "search"));
    assert!(app.route.search_expanded);
    let _ = app.update(Message::Library(Msg::Query("gama".into())));
    assert_eq!(super::shelf(&app).len(), 1);
    let _ = app.update(Message::Library(Msg::SearchSubmit));
    assert_eq!(app.focus.focused.as_deref(), Some("tile:local:gamma"));
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "back"));
    assert!(app.library.query.is_empty());
    assert_eq!(super::shelf(&app).len(), 7);
}

/// The field keeps its caret only while it stays at one place in the widget tree.
#[test]
fn the_search_field_takes_every_key_while_the_games_come_and_go() {
    use iced::keyboard::{Key, key::Named};
    for shelf_view in [false, true] {
        let mut app = app_with_games();
        app.library.shelf_view = shelf_view;
        let _ = app.update(Message::Library(Msg::SearchFocus));
        let mut stage = crate::test_support::Stage::new(app.window_size);
        let field = stage.find(app.view(), super::SEARCH_ID).unwrap();
        for down in [true, false] {
            for message in stage.mouse(app.view(), down, field.center()) {
                let _ = app.update(message);
            }
        }
        let mut press = |app: &mut App, key: Key, text: &str, query: &str| {
            for message in stage.key(app.view(), key, text) {
                let _ = app.update(message);
            }
            assert_eq!(app.route.query, query, "shelf view: {shelf_view}");
        };
        for (letter, query) in [("z", "z"), ("z", "zz"), ("z", "zzz"), ("z", "zzzz")] {
            press(&mut app, Key::Character(letter.into()), letter, query);
        }
        assert!(super::shelf(&app).is_empty());
        for query in ["zzz", "zz", "z", ""] {
            press(&mut app, Key::Named(Named::Backspace), "", query);
        }
        assert_eq!(super::shelf(&app).len(), 7);
        // The games leave and come back, as while the library is read.
        let games = std::mem::take(&mut app.library.games);
        app.library.loading = true;
        assert!(super::waiting(&app));
        press(&mut app, Key::Character("b".into()), "b", "b");
        app.library.games = games;
        app.library.loading = false;
        press(&mut app, Key::Character("e".into()), "e", "be");
        assert!(!super::shelf(&app).is_empty());
    }
}

#[test]
fn the_empty_library_stands_as_high_with_the_filters_as_without() {
    for shelf_view in [false, true] {
        let mut app = app_with_games();
        app.library.shelf_view = shelf_view;
        let _ = app.update(Message::Library(Msg::Query("zzz".into())));
        let mut top = |filters: bool| {
            app.route.filters_open = filters;
            let mut stage = crate::test_support::Stage::new(app.window_size);
            stage.find(app.view(), "library-empty").unwrap().y
        };
        assert_eq!(top(false), top(true), "shelf view: {shelf_view}");
    }
}

#[test]
fn switching_input_never_changes_the_library_layout() {
    let mut app = app_with_games();
    // The footer's hints follow the input (as in the app test); everything above it stays.
    let footer_top = app.window_size.height - crate::tokens::FOOTER_HEIGHT;
    let boxes = |app: &App| -> Vec<iced::Rectangle> {
        crate::input::layout_boxes(app.view())
            .into_iter()
            .filter(|b| b.y < footer_top)
            .collect()
    };
    let _ = app.update(Message::Input(InputMode::Mouse));
    let _ = app.update(Message::Hover("tile:local:beta".into()));
    let mouse = boxes(&app);
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    assert_eq!(app.focus.focused.as_deref(), Some("tile:local:beta"));
    assert_eq!(mouse, boxes(&app));
    app.library.shelf_view = true;
    let shelf = boxes(&app);
    let _ = app.update(Message::Input(InputMode::Mouse));
    assert_eq!(shelf, boxes(&app));
}

#[test]
fn the_library_offers_only_controls_that_work() {
    let mut app = app_with_games();
    app.library.shelf_view = true;
    app.library.focused = Some("local:alpha".into());
    let keys = |app: &App| {
        let mut items = Vec::new();
        let mut groups = std::collections::HashMap::new();
        super::items(app, &mut items, &mut groups);
        items.into_iter().map(|i| i.key).collect::<Vec<_>>()
    };
    let shown = keys(&app);
    assert!(shown.contains(&"library-add".to_owned()), "{shown:?}");
    assert!(shown.contains(&"shelf-main".to_owned()), "Play: {shown:?}");
    assert!(shown.contains(&"shelf-more".to_owned()), "{shown:?}");
    // Offline: no main action, A opens the page.
    for game in &mut app.library.games {
        game.online = false;
    }
    assert!(!keys(&app).contains(&"shelf-main".to_owned()));
}
#[test]
fn shelf_click_selects_and_down_then_back_returns_to_that_cover() {
    let mut app = app_with_games();
    app.library.shelf_view = true;
    let _ = app.update(Message::Library(Msg::Select("local:beta".into())));
    assert_eq!(app.library.detail.as_deref(), Some("local:beta"));
    assert!(app.route.selected.is_none());
    let _ = app.update(Message::Input(InputMode::Keyboard));
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "down"));
    assert_eq!(app.focus.focused.as_deref(), Some("shelf-main"));
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "back"));
    assert_eq!(app.focus.focused.as_deref(), Some("tile:local:beta"));
}

#[test]
fn shelf_selects_the_current_variant_and_never_downloads_from_a_cover() {
    let mut app = app_with_games();
    app.library.shelf_view = true;
    let _ = app.update(Message::Library(Msg::Read(
        "local".into(),
        Ok(json!({"online":true,"games":[
            {"id":"a","title":"One","title_key":"name:one","installed":false},
            {"id":"b","title":"One","title_key":"name:one","installed":false}
        ]})),
    )));
    app.library.detail = Some("local:b".into());
    let key = super::shelf(&app)[0].key.clone();
    let _ = super::shelf::press(&mut app, &key, true);
    assert_eq!(app.library.detail.as_deref(), Some("local:b"));
    assert!(app.route.selected.is_none());
    assert!(matches!(
        app.focus.focused.as_deref(),
        Some("shelf-main" | "shelf-more")
    ));
}
#[test]
fn add_game_replays_cancel_fix_back_keep_and_retry() {
    use super::add::Event;
    let mut app = app_with_games();
    let nav = |app: &mut App, a| {
        let _ = app.update(Message::Pad(a, "xbox"));
    };
    let reply = |app: &mut App, op, result| {
        let _ = app.update(Message::Library(Msg::Add(Event::Reply(
            app.library.add.serial,
            op,
            result,
        ))));
    };
    app.focus.focus("library-add");
    nav(&mut app, "confirm");
    assert_eq!(app.route.modal, "add-game");
    reply(&mut app, "local.list", Ok(json!({})));
    assert_eq!(app.focus.focused.as_deref(), Some("add-path"));
    nav(&mut app, "confirm");
    reply(&mut app, "app.pick-file", Ok(json!({"path":null})));
    assert!(!app.library.add.allowed());
    nav(&mut app, "confirm");
    reply(
        &mut app,
        "app.pick-file",
        Ok(json!({"path":"/games/tool/run.sh"})),
    );
    let mut v = json!({"inspection":{"kind":"script","executable":"/games/tool/run.sh","title":"Run","cwd":"/games/tool","notes":["not-executable"]}});
    reply(&mut app, "local.inspect", Ok(v.clone()));
    assert_eq!(app.focus.focused.as_deref(), Some("add-fix"));
    nav(&mut app, "confirm");
    reply(&mut app, "local.fix_executable", Ok(json!({})));
    v["inspection"]["notes"] = json!([]);
    reply(&mut app, "local.inspect", Ok(v));
    assert_eq!(app.focus.focused.as_deref(), Some("add-next"));
    nav(&mut app, "confirm");
    nav(&mut app, "back");
    assert_eq!(app.library.add.step, 0);
    nav(&mut app, "confirm");
    nav(&mut app, "confirm");
    reply(&mut app, "identity.search", Ok(json!({"results":[]})));
    assert_eq!(app.library.add.searched.as_deref(), Some("Run"));
    for _ in 0..3 {
        nav(&mut app, "confirm");
    }
    reply(&mut app, "local.add", Ok(json!({"gameId":"new"})));
    reply(&mut app, "identity.edit", Err(json!({"code":"storage"})));
    assert_eq!(app.library.add.error, "Could not save");
    assert_eq!(app.library.add.run().0, "local.update");
    nav(&mut app, "confirm");
    reply(&mut app, "local.update", Ok(json!({})));
    reply(&mut app, "identity.edit", Ok(json!({})));
    assert!(app.route.modal.is_empty());
    let _ = app.update(Message::Library(Msg::Read(
        "local".into(),
        Ok(json!({"online":true,"games":[{"id":"new","title":"Run"}]})),
    )));
    assert_eq!(app.route.selected.as_deref(), Some("local:new"));
}
#[test]
fn refresh_retains_tiles_reports_result_and_expires() {
    let mut app = app_with_games();
    for failed in [false, true] {
        let boot = json!({"settings":{},"profiles":[],"localAvailable":true});
        let _ = app.update(Message::Refreshed(0, Ok(boot)));
        assert!(app.refreshing && app.library.loading);
        assert_eq!(app.status_line(), "Refreshing library");
        assert!(!super::shelf(&app).is_empty());
        let result = if failed {
            Err(json!({"code":"offline"}))
        } else {
            Ok(json!({"online":true,"games":[{"id":"a","title":"Alpha"}]}))
        };
        let _ = app.update(Message::Library(Msg::Refresh("local".into(), result)));
        assert_eq!(super::shelf(&app).len(), 1);
        assert_eq!(
            app.status_line(),
            if failed {
                "Library refresh failed"
            } else {
                "Library updated"
            }
        );
        let _ = app.update(Message::Tick(
            std::time::Instant::now() + std::time::Duration::from_secs(5),
        ));
        assert!(app.connection.is_none());
    }
}

#[test]
fn sidebar_keeps_card_width_and_reserves_two_columns() {
    let mut app = app_with_games();
    let (n, width, inset) = super::grid_metrics(&app);
    assert_eq!(n, 5);
    assert!(inset < 40.);
    app.route.filters_open = true;
    assert_eq!(super::grid_metrics(&app), (3, width, inset));
    assert!((super::filters::width(&app) - 462.).abs() < 1.);
}
#[test]
fn cover_queue_prioritizes_scroll_and_then_finishes_hidden_games() {
    let mut app = App::default();
    let games: Vec<_> = (0..120)
        .map(|i| json!({"id":format!("{i:03}"),"title":format!("Cover {i:03}"),"hidden":i==119}))
        .collect();
    let _ = app.update(Message::Library(Msg::Read(
        "local".into(),
        Ok(json!({"online":true,"games":games})),
    )));
    assert_eq!(app.covers.asked.len(), super::COVERS_AT_ONCE);
    let _ = app.update(Message::Library(Msg::Scrolled(0., 8500.)));
    let _ = app.update(Message::Library(Msg::Cover(
        "local:000".into(),
        Ok(json!({})),
    )));
    assert!(app.covers.asked.contains("local:105"));
    for i in 1..120 {
        let _ = app.update(Message::Library(Msg::Cover(
            format!("local:{i:03}"),
            Ok(json!({})),
        )));
    }
    assert_eq!(app.covers.asked.len(), 120);
    assert_eq!(app.covers.in_flight, 0);
}

#[test]
fn shelf_menu_opens_the_moved_cover_before_settle() {
    let mut app = app_with_games();
    app.library.shelf_view = true;
    app.library.detail = Some("local:alpha".into());
    app.focus.focus("tile:local:beta");
    let _ = app.update(Message::Pad("menu", "xbox"));
    assert_eq!(app.route.selected.as_deref(), Some("local:beta"));
    assert!(app.panel.is_some());
}

#[test]
fn shelf_check_waits_for_details_and_survives_a_return_to_the_same_cover() {
    let mut app = app_with_games();
    app.library.shelf_view = true;
    app.focus.focus("tile:local:beta");
    let _ = super::focus_moved(&mut app);
    let _ = app.update(Message::Library(Msg::Settled(
        app.library.focus_epoch,
        "local:beta".into(),
    )));
    assert!(app.library.live_detail.is_none());
    let _ = app.update(Message::Pad("down", "xbox"));
    assert_eq!(app.library.live_detail.as_deref(), Some("local:beta"));
    let _ = app.update(Message::Pad("up", "xbox"));
    assert_eq!(app.focus.focused.as_deref(), Some("tile:local:beta"));
}

#[test]
fn hide_and_show_keep_the_open_menu_even_when_the_title_leaves_the_shelf() {
    let mut app = app_with_games();
    let title = super::shelf(&app)[0].clone();
    let key = title.key.clone();
    let press = |app: &mut App, action| {
        let _ = app.update(Message::Pad(action, "xbox"));
    };
    super::context::open(&mut app, key.clone());
    for _ in 0..4 {
        press(&mut app, "down");
    }
    assert_eq!(app.focus.focused.as_deref(), Some("hidden"));
    press(&mut app, "confirm");
    assert!(app.library.marked(&title, Mark::Hidden) && super::context::active(&app));
    assert_eq!(
        super::context::title(&app),
        app.library.games[title.first].title
    );
    assert!(!super::shelf(&app).iter().any(|t| t.key == key));
    app.library.set_filter("hidden", "hidden");
    press(&mut app, "confirm");
    assert_eq!(app.library.filter_value("hidden"), "visible");
    assert!(!app.library.marked(&title, Mark::Hidden));
    press(&mut app, "back");
    assert_eq!(app.focus.focused, Some(format!("tile:{key}")));
}

#[test]
fn game_menu_tab_traps_close_and_down_enters_details() {
    let mut app = app_with_games();
    let title = super::shelf(&app)[0].key.clone();
    super::context::open(&mut app, title);
    let items = super::context::menu(&app).items;
    let (first, last) = (&items[0].key, &items[items.len() - 1].key);
    assert_eq!(app.focus.focused.as_ref(), Some(first));
    for (action, key) in [
        ("reverse-tab", "dialog:close"),
        ("reverse-tab", last),
        ("tab", "dialog:close"),
        ("down", first),
    ] {
        let _ = app.update(Message::Navigate(InputMode::Keyboard, action));
        assert_eq!(app.focus.focused.as_deref(), Some(key))
    }
}

#[test]
fn clicking_reset_keeps_focus_on_reset_until_filters_close() {
    let mut app = app_with_games();
    app.route.filters_open = true;
    app.library.filters.extras = true;
    let _ = app.update(Message::Library(Msg::ResetFilters));
    assert!(!app.library.filters.extras);
    assert_eq!(app.focus.focused.as_deref(), Some("filters-reset"));
}

#[test]
fn closing_filters_returns_to_a_visible_tile_before_game_page_history() {
    let mut app = app_with_games();
    app.screen_return = Some("tile:local:gone".into());
    let _ = app.update(Message::Pad("filters", "xbox"));
    let _ = app.update(Message::Pad("back", "xbox"));
    assert!(app.focused_game);
    assert_eq!(app.focus.focused.as_deref(), Some("tile:local:alpha"));
}

#[test]
fn collapsed_toolbar_preserves_the_last_grid_target() {
    let mut a = app_with_games();
    for key in ["down", "down", "right", "up", "down"] {
        let _ = a.update(Message::Pad(key, "xbox"));
    }
    assert_eq!(a.focus.focused.as_deref(), Some("tile:local:beta"));
}

#[test]
fn tab_expands_search_and_reaches_close_before_filters() {
    let mut a = app_with_games();
    a.focus.focus("library-add");
    for (key, expanded) in [
        (Some(super::SEARCH_ID), true),
        (None, false),
        (Some("library-filters"), false),
    ] {
        let _ = a.update(Message::Navigate(InputMode::Keyboard, "tab"));
        assert_eq!(a.focus.focused.as_deref(), key);
        assert_eq!(a.route.search_expanded, expanded);
    }
}

/// The field takes Escape for itself, so the app hears `Message::Escape` and not Back.
#[test]
fn escape_leaves_the_search_field() {
    for query in ["", "alp"] {
        let mut app = app_with_games();
        let _ = app.update(Message::Navigate(InputMode::Keyboard, "search"));
        assert_eq!(app.focus.focused.as_deref(), Some(super::SEARCH_ID));
        let _ = app.update(Message::Library(Msg::Query(query.into())));
        let _ = app.update(Message::Escape);
        assert!(!app.route.search_expanded && app.route.query.is_empty());
        let focused = app.focus.focused.as_deref().unwrap_or_default();
        assert!(focused.starts_with("tile:"), "{focused}");
    }
}

#[test]
fn one_press_shows_only_favorites_and_the_next_every_game() {
    let mut app = app_with_games();
    let all = crate::views::library::shelf(&app).len();
    *app.library.favorites = vec!["local:alpha".into()];
    app.library.focused = Some("local:beta".into());
    let press = || Message::Library(Msg::Favorites);
    let _ = app.update(press());
    assert_eq!(crate::views::library::shelf(&app).len(), 1);
    assert_eq!(app.focus.focused.as_deref(), Some("tile:local:alpha"));
    let _ = app.update(press());
    assert_eq!(crate::views::library::shelf(&app).len(), all);
    // None yet: the way out shows every game again, and nothing is unmarked.
    app.library.favorites.clear();
    let _ = app.update(press());
    assert!(crate::views::library::shelf(&app).is_empty());
    assert_eq!(app.focus.focused.as_deref(), Some("library-empty"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert_eq!(crate::views::library::shelf(&app).len(), all);
}

#[test]
fn a_cover_that_failed_is_asked_again_with_its_hosts_next_read_and_missing_art_is_not() {
    let mut app = app_with_games();
    let cover = |key: &str, code: &str| {
        Message::Library(Msg::Cover(key.into(), Err(json!({ "code": code }))))
    };
    let _ = app.update(cover("local:alpha", "offline"));
    let _ = app.update(cover("local:beta", "not-found"));
    let _ = app.update(Message::Library(Msg::Icon(
        "local:beta".into(),
        Err(json!({"code": "not-found"})),
    )));
    // The others arrive, so no cover waits for its turn.
    for key in ["gamma", "delta", "epsilon", "zeta", "eta"] {
        let _ = app.update(Message::Library(Msg::Cover(
            format!("local:{key}"),
            Ok(json!({})),
        )));
    }
    assert_eq!(app.covers.in_flight, 0);
    let waits = |app: &App, key: &str| app.covers.loading.contains(key);
    assert!(!waits(&app, "local:alpha"), "not at once");
    let read = || {
        Message::Library(Msg::Read(
            "local".into(),
            Ok(json!({"online": true, "games": [
                {"id": "alpha", "title": "Alpha"}, {"id": "beta", "title": "Beta"},
            ]})),
        ))
    };
    let _ = app.update(read());
    assert!(waits(&app, "local:alpha") && !waits(&app, "local:beta"));
    // It arrives: the host's later reads leave it alone.
    let _ = app.update(Message::Library(Msg::Cover(
        "local:alpha".into(),
        Ok(json!({})),
    )));
    let _ = app.update(read());
    assert!(!waits(&app, "local:alpha"));
}

fn refreshed(app: &mut App, boot: serde_json::Value) {
    let begun = app.settings_page.saves.begun();
    let _ = app.update(Message::Refreshed(begun, Ok(boot)));
}

#[test]
fn a_refresh_while_the_host_is_down_keeps_paired_games() {
    let mut app = app_with_games();
    refreshed(
        &mut app,
        json!({"settings": {}, "profiles": [{"id": "den", "name": "Den"}],
            "localAvailable": true}),
    );
    let _ = app.update(Message::Library(Msg::Read(
        "den".into(),
        Ok(json!({"online": true, "games": [{"id": "far", "title": "Far"}]})),
    )));
    let has_den = |app: &App| app.library.games.iter().any(|g| g.host_id == "den");
    refreshed(
        &mut app,
        json!({"settings": {}, "profiles": null, "localAvailable": false}),
    );
    assert!(has_den(&app));
    assert_eq!(app.library.host_name("den"), "Den");
    refreshed(
        &mut app,
        json!({"settings": {}, "profiles": [], "localAvailable": true}),
    );
    assert!(!has_den(&app), "a group that was read decides");
}

#[test]
fn a_host_that_answers_again_is_refreshed_once() {
    use crate::views::notifications::Msg::Activity;
    let mut app = app_with_games();
    let local = |result| Message::Library(Msg::Refresh("local".into(), result));
    refreshed(
        &mut app,
        json!({"settings": {}, "profiles": null, "localAvailable": false}),
    );
    let _ = app.update(local(Err(json!({"code": "offline"}))));
    let revision = app.notices.activity_revision;
    let status = |up: bool| {
        let host = up.then(|| json!({"local_game_running": false}));
        Message::Notifications(Activity(revision, host, None))
    };
    let _ = app.update(status(false));
    assert!(!app.refreshing, "still down");
    let _ = app.update(status(true));
    assert!(app.refreshing, "the host answers again");
    refreshed(
        &mut app,
        json!({"settings": {}, "profiles": [], "localAvailable": true}),
    );
    let _ = app.update(local(Ok(json!({"online": true, "games": []}))));
    let _ = app.update(status(true));
    assert!(!app.refreshing, "once");

    // A bootstrap that fails is not tried again with every status.
    let down = || json!({"settings": {}, "profiles": null, "localAvailable": false});
    refreshed(&mut app, down());
    let _ = app.update(local(Err(json!({"code": "offline"}))));
    let _ = app.update(status(true));
    assert!(app.refreshing);
    let _ = app.update(Message::Refreshed(0, Err(json!({"code": "storage"}))));
    let _ = app.update(status(true));
    assert!(!app.refreshing, "the owner's Refresh is next");

    // At a cold start the app starts the host and refreshes by itself.
    let mut app = App::default();
    let _ = app.update(Message::Bootstrapped(Ok(down())));
    let _ = app.update(status(true));
    assert!(!app.refreshing);
}

#[test]
fn a_change_made_while_a_refresh_waits_stays() {
    let mut app = app_with_games();
    app.settings["language"] = json!("en");
    let begun = app.settings_page.saves.begun();
    let _ = app.update(Message::Library(Msg::Mark(
        "local:alpha".into(),
        Mark::Favorite,
    )));
    assert_eq!(app.library.favorites, ["local:alpha"]);
    let old = || {
        json!({"settings": {"language": "ar", "favorites": []},
            "profiles": [{"id": "den", "name": "Den"}], "localAvailable": true})
    };
    let _ = app.update(Message::Refreshed(begun, Ok(old())));
    assert_eq!(app.library.favorites, ["local:alpha"]);
    assert_eq!(app.settings["language"], "en");
    assert_eq!(app.library.hosts(), ["local", "den"], "the hosts are taken");
    // Asked after the change, the reply is newer than it.
    refreshed(&mut app, old());
    assert!(app.library.favorites.is_empty());
    assert_eq!(app.settings["language"], "ar");
}

#[test]
fn a_changed_filter_keeps_its_way_back_clear_of_the_words() {
    use crate::tokens;
    let mut app = app_with_games();
    app.library.set_filter("playable", "false");
    let (sort, _) = app.library.filter_rows();
    let item = sort.iter().find(|row| row.key == "playable").unwrap();
    // As wide as the rows of the smallest window and of a middle one.
    for (width, tagged) in [(181., false), (390., true)] {
        let row = super::filters::filter_row(&app, item, tokens::DARK);
        let boxes = crate::input::layout_boxes(iced::widget::container(row).width(width).into());
        let sized = |w, h| {
            boxes
                .iter()
                .find(|b| (b.width, b.height) == (w, h))
                .unwrap()
        };
        let reset = sized(tokens::TYPE_14, tokens::TYPE_14);
        let track = sized(tokens::SWITCH_WIDTH, tokens::SWITCH_HEIGHT);
        assert_eq!(track.x - reset.x - reset.width, tokens::SPACE_2);
        let row = super::filters::filter_row(&app, item, tokens::DARK);
        let words = crate::ui::line::shown(row, width);
        assert_eq!(words.iter().any(|w| w == "Changed"), tagged, "{words:?}");
    }
}

/// Tiles out of reach only keep their place: the picture is that of the whole list, wherever it
/// is scrolled and whichever way it runs, and a large library builds few of them.
#[test]
fn only_tiles_near_the_window_are_built_and_nothing_looks_different() {
    use crate::test_support::{Asked, Stage};
    use iced::advanced::widget::{Id, operation::scrollable::scroll_to};
    use iced::mouse::Cursor::Unavailable;
    let games: Vec<_> = (0..60)
        .map(|i| {
            let name = match i % 3 {
                0 => format!("Tide {i:03}"),
                1 => format!("Tide {i:03}: The Complete and Definitive Collection of Everything"),
                _ => format!("Tide {i:03} - Anniversary Edition"),
            };
            json!({"id": format!("g{i}"), "title": name, "installed": i % 4 != 0, "launch_ready": true})
        })
        .collect();
    for (language, shelf_view) in [("en", false), ("en", true), ("ar", false), ("ar", true)] {
        let mut app = App::default();
        app.window_size = iced::Size::new(800., 360.);
        let view = if shelf_view { "shelf" } else { "grid" };
        drop(app.update(Message::Bootstrapped(Ok(json!({
            "settings": {"view": view, "language": language, "sounds": false},
            "localAvailable": true, "profiles": [],
        })))));
        let read = json!({"online": true, "games": games});
        drop(app.update(Message::Library(Msg::Read("local".into(), Ok(read)))));
        app.connection = None;
        let count = shelf(&app).len();
        assert_eq!(count, 60);
        for at in [0., 1_500., 1e6] {
            let to = if shelf_view { (at, 0.) } else { (0., at) };
            app.shelf_scroll.insert(app.route.section.focus_key(), to);
            let picture = |whole| {
                let offset = AbsoluteOffset { x: to.0, y: to.1 };
                let scroll = || Box::new(scroll_to(Id::new(SHELF_ID), offset.into())) as Asked;
                let mut stage = Stage::new(app.window_size);
                let view = app.view_with_accessibility(whole);
                stage
                    .frame(view, &[0., 6000.], None, Unavailable, &mut [scroll()])
                    .0
            };
            let same = picture(false) == picture(true);
            assert!(same, "{language}, {view}, scrolled to {at}");
        }
        let boxes = |whole| crate::input::layout_boxes(app.view_with_accessibility(whole)).len();
        assert!(
            boxes(false) * 2 < boxes(true),
            "{view}: {} of {}",
            boxes(false),
            boxes(true)
        );
    }
}

/// Back takes the grid to where it was. Any other way back draws it from its start, and the
/// covers there are the ones to build.
#[test]
fn a_grid_that_starts_anew_forgets_how_far_it_was_scrolled() {
    let key = || Section::Library.focus_key();
    let scrolled = |way: Message| {
        let mut app = app_with_games();
        app.shelf_scroll.insert(key(), (0., 5_000.));
        let open = Msg::Open("local:beta".into());
        drop(app.update(Message::Library(open)));
        assert!(app.route.selected.is_some());
        assert_eq!(app.shelf_scroll.get(&key()), Some(&(0., 5_000.)));
        drop(app.update(way));
        assert!(app.route.on_shelf());
        app.shelf_scroll.get(&key()).copied()
    };
    assert_eq!(scrolled(Message::Open(Section::Library)), None);
    let back = Message::Navigate(InputMode::Controller, "back");
    assert_eq!(scrolled(back), Some((0., 5_000.)));
}

/// The first lists still sort themselves; once all is read a game moves only when the Library is
/// opened again, from a game's page or from another section, or after a refresh.
#[test]
fn a_game_moves_after_the_library_was_left_and_not_before() {
    use crate::app::Section;
    use crate::state::downloads::Then;
    let mut app = app_with_games();
    let read = |app: &mut App, last: &str| {
        let game = |id: &str| json!({"id": id, "title": id, "installed": id != last});
        let games = ["alpha", "beta", "gamma"].map(game);
        let reply = Ok(json!({"online": true, "games": games}));
        let _ = app.update(Message::Library(Msg::Read("local".into(), reply)));
    };
    let first = |app: &App| app.library.games[shelf(app)[0].first].id.clone();
    let last = |app: &App| app.library.games[shelf(app)[2].first].id.clone();
    read(&mut app, "alpha");
    assert_eq!(last(&app), "alpha", "the jobs were not read yet");
    read(&mut app, "beta");
    assert_eq!(last(&app), "beta");
    let none = Ok(json!({"jobs": [], "summary": {}}));
    let listed = crate::views::downloads::Msg::Reply(Then::Listed("local".into()), none);
    let _ = app.update(Message::Downloads(listed));
    assert!(app.library.rests);
    read(&mut app, "alpha");
    assert_eq!((first(&app), last(&app)), ("alpha".into(), "beta".into()));
    // Another section, and back.
    let _ = app.update(Message::Open(Section::Downloads));
    read(&mut app, "alpha");
    let _ = app.update(Message::Open(Section::Library));
    assert_eq!(last(&app), "alpha");
    // A game's page, and back.
    read(&mut app, "beta");
    assert_eq!(last(&app), "alpha");
    let _ = app.update(Message::Library(Msg::Open("local:gamma".into())));
    assert!(app.route.selected.is_some());
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "back"));
    assert!(app.route.on_shelf());
    assert_eq!(last(&app), "beta");
    // A refresh that was asked for.
    app.refreshing = true;
    let _ = app.update(Message::Heartbeat);
    read(&mut app, "alpha");
    assert_eq!(last(&app), "alpha");
}
