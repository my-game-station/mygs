use super::*;
mod extension_flows;
use serde_json::json;

fn app() -> App {
    let mut app = App::default();
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"language": "en", "sounds": true, "soundVolume": 70,
                     "updateCheck": true, "updateChannel": "stable", "view": "grid",
                     "favorites": [], "hidden": [],
                     "receiver": {"width": null, "height": null, "fps": 60, "bitrateKbps": 20000}},
        "profiles": [],
        "localAvailable": true,
    }))));
    let _ = app.update(Message::Open(Section::Settings));
    serve_all(&mut app);
    app
}

fn keys(app: &App) -> Vec<String> {
    layout(app).into_iter().map(|(k, ..)| k).collect()
}

fn resolved_values() -> Value {
    json!({"ok": true, "values": {
        "hosting.name": {"value": "Den", "source": "host"},
        "downloads.parallel": {"value": 3, "source": "default"}
    }})
}

fn resolved(app: &mut App) {
    serve(app, &resolved_values());
}

/// The test host with `resolved`'s values.
fn host() -> settings::testing::Host {
    settings::testing::Host::from_resolved(&resolved_values())
}

/// The steps of the arrows of a row, from left to right, as the mouse finds them.
fn arrows(app: &App, row: &str) -> [i64; 2] {
    let mut stage = crate::test_support::Stage::new(app.window_size);
    let view = || app.view_with_accessibility(true);
    let place = stage.find(view(), row).unwrap();
    let (mut found, mut x) = (vec![], place.x);
    while x < place.x + place.width {
        let at = iced::Point::new(x, place.center_y());
        stage.mouse(view(), true, at);
        let sent = stage.mouse(view(), false, at);
        found.extend(sent.iter().filter_map(|m| match m {
            Message::Settings(Msg::Step(_, by)) => Some(*by),
            _ => None,
        }));
        x += tokens::ARROW_WIDTH / 2.;
    }
    [found[0], found[found.len() - 1]]
}

/// In Arabic the arrow at the left is the next value, a switch is on at the left and a slider
/// has more there, for the keyboard, the pad and the pointer.
#[test]
fn left_and_right_do_what_is_drawn_there_in_both_languages() {
    let on = |language, key: &str| {
        let mut app = app();
        app.language = language;
        app.input.mode = InputMode::Controller;
        let _ = choose(&mut app, "Appearance");
        app.focus.focus(row_key(key));
        app
    };
    let after = |mut app: App, message| {
        let _ = app.update(message);
        settle(&mut app, &mut host());
        app.settings
    };
    let modes = [InputMode::Keyboard, InputMode::Controller];
    for (language, choice) in [(i18n::Language::En, [-1, 1]), (i18n::Language::Ar, [1, -1])] {
        for (key, field, want) in [
            ("app.language", "language", choice),
            ("appearance.sound_volume", "soundVolume", choice),
        ] {
            let drawn = arrows(&on(language, key), &row_key(key));
            assert_eq!(drawn, want, "{key}, {language:?}");
            for (side, by) in ["left", "right"].into_iter().zip(drawn) {
                let step = Message::Settings(Msg::Step(key.into(), by));
                let clicked = after(on(language, key), step)[field].clone();
                assert_ne!(clicked, on(language, key).settings[field]);
                for mode in modes {
                    let pressed = after(on(language, key), Message::Navigate(mode, side));
                    assert_eq!(pressed[field], clicked, "{key}, {side}, {language:?}");
                }
            }
        }
        // The open slider, pressed near its left end.
        let mut app = on(language, "appearance.sound_volume");
        let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
        let mut stage = crate::test_support::Stage::new(app.window_size);
        let row = row_key("appearance.sound_volume");
        let place = stage.find(app.view_with_accessibility(true), &row).unwrap();
        let near = place.x + tokens::SPACE_5 + tokens::SPACE_2;
        let lines = place.height + tokens::SPACE_12;
        let asked = (0..lines as i32 / 4).find_map(|n| {
            let at = iced::Point::new(near, place.y + n as f32 * tokens::SPACE_1);
            let sent = stage.mouse(app.view_with_accessibility(true), true, at);
            sent.into_iter().find_map(|m| match m {
                Message::Settings(Msg::Slider(_, to)) => Some(to),
                _ => None,
            })
        });
        let high = asked.expect("the row has opened as a slider") > 50;
        assert_eq!(high, language == i18n::Language::Ar);
        for mode in modes {
            let key = "appearance.reduced_motion";
            let turned = after(on(language, key), Message::Navigate(mode, "left"));
            let turned = turned["reducedMotion"] == true;
            assert_eq!(turned, language == i18n::Language::Ar);
        }
    }
}

#[test]
fn back_closes_the_active_field_before_the_category() {
    let mut app = app();
    let _ = choose(&mut app, "Appearance");
    let key = "settings:row:appearance.sound_volume";
    let _ = app.update(Message::Settings(Msg::Press(key.into())));
    assert_eq!(
        app.settings_page.expanded.as_deref(),
        Some("appearance.sound_volume")
    );
    assert!(back(&mut app));
    assert!(app.settings_page.expanded.is_none());
    assert_eq!(app.settings_page.category, Some("Appearance"));
    let _ = choose(&mut app, "Downloads");
    resolved(&mut app);
    let k = "downloads.parallel";
    let _ = app.update(Message::Settings(Msg::Press(row_key(k))));
    let _ = app.update(Message::Settings(Msg::Draft(k.into(), "3.5".into())));
    let _ = app.update(Message::Settings(Msg::Submit(k.into())));
    settle(&mut app, &mut host());
    assert_eq!(app.settings_page.drafts[k], "3.5");
    assert!(app.settings_page.errors.contains_key(k));
    assert!(back(&mut app));
    assert!(!app.settings_page.drafts.contains_key(k));
    assert_eq!(app.settings_page.category, Some("Downloads"));
}
#[test]
fn late_content_takes_focus_only_before_navigation() {
    use crate::state::settings_pages::Then as PageThen;
    for moved in [false, true] {
        let mut app = app();
        let _ = choose(&mut app, "Game information");
        if moved {
            let _ = app.update(Message::Navigate(InputMode::Keyboard, "up"));
        }
        let before = app.focus.focused.clone();
        let _ = app.update(Message::Settings(Msg::Reply(
            Then::Page(PageThen::Loaded("Game information")),
            Ok(json!({"sources":[{"id":"provider","name":"Provider","enabled":true}]})),
        )));
        if moved {
            assert_eq!(app.focus.focused, before)
        } else {
            assert_eq!(
                app.focus.focused.as_deref(),
                Some("settings:page:src:on:provider")
            )
        }
    }
}

#[test]
fn the_nav_opens_the_home_list_and_a_opens_a_category_on_its_first_row() {
    let mut app = app();
    assert!(app.settings_page.category.is_none());
    let shown = keys(&app);
    assert_eq!(shown[0], SEARCH);
    assert_eq!(shown[1], "settings:cat:Appearance");
    assert!(shown.contains(&"settings:cat:Extensions".to_owned()));
    // Settings enters its first category without a preparatory direction.
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("settings:cat:Appearance")
    );
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert_eq!(app.settings_page.category, Some("Appearance"));
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("settings:row:app.language")
    );
}

#[test]
fn a_switch_saves_and_the_app_follows_and_left_and_right_step_a_value() {
    let mut app = app();
    let _ = app.update(Message::Settings(Msg::Press(
        "settings:cat:Appearance".into(),
    )));
    app.input.mode = InputMode::Controller;
    // The layout steps with Right.
    app.focus.focus("settings:row:appearance.library_layout");
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    settle(&mut app, &mut host());
    assert_eq!(app.settings["view"], "shelf");
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("settings:row:appearance.library_layout"),
        "Right on a value steps it, it does not move focus"
    );
    // Sounds is a switch: A flips it.
    app.focus.focus("settings:row:appearance.sounds");
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    settle(&mut app, &mut host());
    assert_eq!(app.settings["sounds"], false);
}

#[test]
fn advanced_opens_its_page_and_back_returns_to_its_entry_then_the_home_list() {
    let mut app = app();
    let _ = app.update(Message::Settings(Msg::Press(
        "settings:cat:Streaming".into(),
    )));
    assert!(keys(&app).contains(&"settings:adv:video".to_owned()));
    let _ = app.update(Message::Settings(Msg::Press("settings:adv:video".into())));
    assert_eq!(app.settings_page.subpage.as_deref(), Some("video"));
    assert!(keys(&app).contains(&"settings:row:streaming.zero_copy".to_owned()));
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert!(app.settings_page.subpage.is_none());
    assert_eq!(app.focus.focused.as_deref(), Some("settings:adv:video"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert!(app.settings_page.category.is_none());
    assert_eq!(app.focus.focused.as_deref(), Some("settings:cat:Streaming"));
    assert_eq!(app.route.section, Section::Settings, "still in Settings");
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert_eq!(app.route.section, Section::Library);
}

#[test]
fn lt_and_rt_walk_the_categories() {
    let mut app = app();
    let _ = app.update(Message::Settings(Msg::Press(
        "settings:cat:Appearance".into(),
    )));
    let _ = app.update(Message::Navigate(InputMode::Controller, "next-settings"));
    assert_eq!(app.settings_page.category, Some("Picture"));
    let _ = app.update(Message::Navigate(
        InputMode::Controller,
        "previous-settings",
    ));
    let _ = app.update(Message::Navigate(
        InputMode::Controller,
        "previous-settings",
    ));
    assert_eq!(app.settings_page.category, Some("About"));
}

#[test]
fn host_rows_come_from_the_host_and_typed_text_saves_on_enter() {
    let mut app = app();
    let _ = app.update(Message::Settings(Msg::Press("settings:cat:Hosting".into())));
    resolved(&mut app);
    let name = app
        .settings_page
        .find("hosting.name", &app.settings)
        .unwrap();
    assert_eq!(name.value, json!("Den"));
    assert!(name.typed());
    let _ = app.update(Message::Settings(Msg::Draft(
        "hosting.name".into(),
        "Attic".into(),
    )));
    let _ = app.update(Message::Settings(Msg::Submit("hosting.name".into())));
    let mut host = host();
    settle(&mut app, &mut host);
    assert_eq!(host.values["hosting.name"], "Attic");
    assert_eq!(
        app.settings_page
            .find("hosting.name", &app.settings)
            .unwrap()
            .value,
        json!("Attic")
    );
    // A failed write marks the row.
    let _ = app.update(Message::Settings(Msg::Reply(
        Then::Set("hosting", "hosting.name".into()),
        Err(json!({"message": "refused"})),
    )));
    assert_eq!(
        app.settings_page.errors["hosting.name"],
        settings::save_failed()
    );
}

#[test]
fn search_lists_hits_and_opening_one_lands_on_its_row() {
    let mut app = app();
    let _ = app.update(Message::Settings(Msg::Query("bitrate".into())));
    let found = keys(&app);
    assert!(found.iter().any(|k| k.starts_with(HIT)));
    let at = hits(&app)
        .iter()
        .position(|h| h.key == "streaming.bitrate")
        .unwrap();
    let _ = app.update(Message::Settings(Msg::Press(format!("{HIT}{at}"))));
    assert_eq!(app.settings_page.category, Some("Streaming"));
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("settings:row:streaming.bitrate")
    );
    // Back with a query clears it first.
    app.settings_page.query = "x".into();
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "back"));
    assert!(app.settings_page.query.is_empty());
    assert_eq!(app.settings_page.category, Some("Streaming"));
}

#[test]
fn locations_follow_registry_rows_and_remove_requires_a_confirmation() {
    use crate::state::settings_pages::Then as PageThen;
    let mut app = app();
    let _ = app.update(Message::Settings(Msg::Press(
        "settings:cat:Downloads".into(),
    )));
    assert!(
        !keys(&app).iter().any(|k| k.starts_with(pages::PAGE)),
        "not read yet"
    );
    let _ = app.update(Message::Settings(Msg::Reply(
        Then::Page(PageThen::Loaded("Downloads")),
        Ok(json!({"locations": [
                {"path": "/games", "default": true, "free_space": 1000},
                {"path": "/fast", "default": false, "free_space": 1000}
            ], "official": []})),
    )));
    let shown = keys(&app);
    let rows = shown.iter().rposition(|k| k.starts_with(ROW)).unwrap();
    let own = shown
        .iter()
        .position(|k| *k == "settings:page:loc:rm:/fast")
        .unwrap();
    assert!(own > rows, "after the registry rows");
    let _ = app.update(Message::Settings(Msg::Press(
        "settings:page:loc:rm:/fast".into(),
    )));
    assert_eq!(app.focus.focused.as_deref(), Some("settings:dialog:ok"));
    assert!(app.settings_page.pages.armed.is_none());
    let _ = app.update(Message::Settings(Msg::Press(
        "settings:dialog:cancel".into(),
    )));
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("settings:page:loc:rm:/fast")
    );
    assert_eq!(app.settings_page.pages.paths().len(), 2);
    let _ = app.update(Message::Settings(Msg::Press(
        "settings:page:loc:rm:/fast".into(),
    )));
    let _ = app.update(Message::Settings(Msg::Press("settings:dialog:ok".into())));
    assert!(app.route.modal.is_empty());
    assert!(app.settings_page.pages.armed.is_none(), "sent");
    let before = layout(&app);
    let words = "This location holds installed games";
    let _ = app.update(Message::Settings(Msg::Reply(
        Then::Page(PageThen::Acted("loc:rm:/fast".into(), "Downloads")),
        Err(json!({ "message": words })),
    )));
    let after = layout(&app);
    let boxes = |rows: &[(String, crate::focus::Rect, &str)]| {
        rows.iter().map(|r| (r.0.clone(), r.1)).collect::<Vec<_>>()
    };
    assert_eq!(boxes(&before), boxes(&after), "no row moves");
    // The error stands in the row that failed.
    let mut stage = crate::test_support::Stage::new(app.window_size);
    let mut find = |key: &str| stage.find(app.view_with_accessibility(true), key).unwrap();
    let row = find("settings:page:loc:rm:/fast");
    assert_eq!(row.height, tokens::ROW_HEIGHT);
    assert!(crate::accessibility::tests::labels(&app).contains(&words.to_owned()));
}

#[test]
fn deleting_a_copy_of_a_removed_setup_asks_with_cancel_focused() {
    use crate::state::settings_pages::Then as PageThen;
    let mut app = app();
    let send = |app: &mut App, msg: Msg| drop(app.update(Message::Settings(msg)));
    send(&mut app, Msg::Press("settings:cat:Downloads".into()));
    for (then, reply) in [
        (
            PageThen::Loaded("Downloads"),
            json!({"locations": [{"path": "/games", "default": true, "free_space": 1000}],
                "official": []}),
        ),
        (
            PageThen::Copies("load".into()),
            json!({"copies": [{"setup": "ext-ea-app", "copy": "one", "name": "EA app",
                "bytes": 1000, "made": 951_782_400}]}),
        ),
    ] {
        send(&mut app, Msg::Reply(Then::Page(then), Ok(reply)));
    }
    let row = "settings:page:copy:rm:ext-ea-app/one";
    let none_left = |app: &mut App, key: &str| {
        let then = Then::Page(PageThen::Copies(key.into()));
        let left = Ok(json!({"ok": true, "copies": []}));
        send(app, Msg::Reply(then, left));
    };
    assert!(keys(&app).contains(&row.to_owned()));
    send(&mut app, Msg::Press(row.into()));
    assert_eq!(app.focus.focused.as_deref(), Some("settings:dialog:cancel"));
    let labels = crate::accessibility::tests::labels(&app);
    for words in [
        "Delete this copy?",
        "EA app · 29 Feb 2000 · 1000 B",
        "It may hold saves.",
        "Delete",
    ] {
        assert!(labels.contains(&words.to_owned()), "{words}");
    }
    send(&mut app, Msg::Press("settings:dialog:cancel".into()));
    assert_eq!(app.focus.focused.as_deref(), Some(row));
    assert!(app.settings_page.pages.armed.is_none());
    send(&mut app, Msg::Press(row.into()));
    CALLS.with(|calls| calls.borrow_mut().clear());
    send(&mut app, Msg::Press("settings:dialog:ok".into()));
    assert!(app.route.modal.is_empty());
    assert_eq!(
        CALLS.with(|calls| calls.borrow().clone()),
        ["locations.remove-copy"]
    );
    // Asked again before the answer: the question goes with its row, and focus stays near.
    send(&mut app, Msg::Press(row.into()));
    assert!(!app.route.modal.is_empty());
    none_left(&mut app, "copy:rm:ext-ea-app/one");
    let _ = sync(&mut app);
    assert!(app.route.modal.is_empty());
    assert!(!keys(&app).contains(&row.to_owned()));
    assert_eq!(app.focus.focused.as_deref(), Some("settings:page:loc:add"));
}

#[test]
fn extensions_and_game_information_are_listed_and_a_key_field_takes_focus() {
    use crate::state::settings_pages::Then as PageThen;
    let mut app = app();
    assert!(keys(&app).contains(&"settings:cat:Extensions".to_owned()));
    let _ = app.update(Message::Settings(Msg::Press(
        "settings:cat:Game information".into(),
    )));
    let _ = app.update(Message::Settings(Msg::Reply(
        Then::Page(PageThen::Loaded("Game information")),
        Ok(
            json!({"keyring": "ok", "sources": [{"id": "igdb", "name": "IGDB",
                "enabled": false, "needs_key": true,
                "keys": [{"field": "client_id", "label": "Client ID", "set": false}]}]}),
        ),
    )));
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("settings:page:src:on:igdb"),
        "late content takes initial focus before navigation"
    );
    let field = "settings:page:src:key:igdb:client_id";
    assert!(!keys(&app).contains(&field.to_owned()));
    assert!(keys(&app).contains(&pages::key("src:advanced")));
    let _ = confirm(&mut app, "settings:page:src:on:igdb");
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("settings:connect:client_id")
    );
    let _ = confirm(&mut app, "settings:dialog:ok");
    assert_eq!(
        app.settings_page.connect_error.as_deref(),
        Some("Enter the Client ID.")
    );
    assert!(back(&mut app));
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("settings:page:src:on:igdb")
    );
    let _ = app.update(Message::Settings(Msg::Secret(
        "src:key:igdb:client_id".into(),
        "k".into(),
    )));
    let _ = app.update(Message::Settings(Msg::SubmitSecret(
        "src:key:igdb:client_id".into(),
    )));
    assert!(app.settings_page.pages.secrets.0.is_empty());
    let _ = app.update(Message::Settings(Msg::Press(field.into())));
    assert_eq!(app.focus.focused.as_deref(), Some(field));
}

#[test]
fn switching_input_never_changes_the_settings_layout() {
    let mut app = app();
    let _ = app.update(Message::Settings(Msg::Press(
        "settings:cat:Appearance".into(),
    )));
    let boxes = |app: &App| crate::input::layout_boxes(view(app));
    let _ = app.update(Message::Input(InputMode::Mouse));
    let _ = app.update(Message::Hover("settings:row:app.language".into()));
    let mouse = boxes(&app);
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    app.focus.focus("settings:row:app.language");
    assert_eq!(mouse, boxes(&app));
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "down"));
    app.focus.focus("settings:row:app.language");
    assert_eq!(mouse, boxes(&app));
}

#[test]
fn appearance_controls_and_choice_cancel_follow_settings_pages_smoke() {
    let mut app = app();
    let _ = choose(&mut app, "Appearance");
    let pad = |app: &mut App, action| {
        let _ = app.update(Message::Pad(action, "xbox"));
        settle(app, &mut host());
    };
    app.input.mode = InputMode::Controller;
    app.focus.focus(row_key("appearance.reduced_motion"));
    for (action, on) in [("right", true), ("left", false), ("confirm", true)] {
        pad(&mut app, action);
        assert_eq!(app.settings["reducedMotion"], on);
        assert_eq!(
            app.focus.focused.as_deref(),
            Some("settings:row:appearance.reduced_motion")
        );
    }
    app.focus.focus(row_key("appearance.sound_volume"));
    pad(&mut app, "confirm");
    assert_eq!(
        app.settings_page.expanded.as_deref(),
        Some("appearance.sound_volume")
    );
    pad(&mut app, "right");
    assert_eq!(app.settings["soundVolume"], 75);
    pad(&mut app, "back");
    assert!(app.settings_page.expanded.is_none());
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("settings:row:appearance.sound_volume")
    );
    app.focus.focus(row_key("app.language"));
    let before = app.settings["language"].clone();
    pad(&mut app, "confirm");
    assert!(dialogs::items(&app).is_some());
    let initial = app.focus.focused.clone();
    pad(&mut app, "down");
    assert_ne!(initial, app.focus.focused);
    pad(&mut app, "back");
    assert_eq!(app.settings["language"], before);
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("settings:row:app.language")
    );
    assert!(app.route.modal.is_empty());
}

#[test]
fn hosting_checks_current_session_and_drops_late_replies_on_cancel() {
    let mut app = app();
    let _ = choose(&mut app, "Hosting");
    let key = "settings:row:stop-host";
    let _ = confirm(&mut app, key);
    let epoch = app.settings_page.dialog_epoch;
    assert_eq!(crate::views::window::keys(&app).len(), 1);
    let _ = dialogs::reply(
        &mut app,
        epoch,
        "control",
        Ok(json!({"running_game_id":"game"})),
    );
    assert_eq!(crate::views::window::keys(&app).len(), 3);
    assert!(back(&mut app));
    assert_eq!(app.focus.focused.as_deref(), Some(key));
    let _ = dialogs::reply(&mut app, epoch, "control", Err(json!({})));
    assert!(app.settings_page.dialog_error.is_none());
}
#[test]
fn settings_pages_port_rejects_out_of_range_filters_letters_and_saves_on_blur() {
    let mut a = app();
    let mut host = host();
    let _ = choose(&mut a, "Hosting");
    resolved(&mut a);
    let _ = confirm(&mut a, "settings:adv:connection");
    let key = "hosting.port";
    let focus = row_key(key);
    assert_eq!(a.focus.focused.as_ref(), Some(&focus));
    let _ = confirm(&mut a, &focus);
    settle(&mut a, &mut host);
    let _ = update(&mut a, Msg::Draft(key.into(), "80".into()));
    let _ = confirm(&mut a, &focus);
    settle(&mut a, &mut host);
    assert_eq!(a.settings_page.errors[key], "Use 1024 to 65535");
    assert!(back(&mut a));
    assert_eq!(a.settings_page.find(key, &a.settings).unwrap().value, 48189);
    let _ = confirm(&mut a, &focus);
    settle(&mut a, &mut host);
    let _ = update(&mut a, Msg::Draft(key.into(), "4a8b1c90".into()));
    assert_eq!(a.settings_page.drafts[key], "48190");
    let _ = confirm(&mut a, &focus);
    settle(&mut a, &mut host);
    assert_eq!(a.settings_page.find(key, &a.settings).unwrap().value, 48190);
    let _ = confirm(&mut a, &focus);
    settle(&mut a, &mut host);
    let _ = update(&mut a, Msg::Draft(key.into(), "48191".into()));
    a.focus.focus(SEARCH);
    let _ = sync(&mut a);
    settle(&mut a, &mut host);
    assert_eq!(a.settings_page.find(key, &a.settings).unwrap().value, 48191);
}

#[test]
fn back_restores_the_visible_home_card_after_scrolling() {
    let mut app = app();
    app.input.mode = InputMode::Controller;
    for _ in 1..settings::CATEGORIES.len() {
        let _ = app.update(Message::Pad("down", "xbox"));
    }
    assert_eq!(app.focus.focused.as_deref(), Some("settings:cat:About"));
    let scroll = app.settings_page.home_scroll;
    assert!(scroll > 0.);
    let _ = app.update(Message::Pad("confirm", "xbox"));
    let _ = app.update(Message::Pad("back", "xbox"));
    assert_eq!(app.settings_page.home_scroll, scroll);
    assert_eq!(app.focus.focused.as_deref(), Some("settings:cat:About"));
}

#[test]
fn advanced_storage_requires_a_removable_item_and_opens_on_remove() {
    let mut app = app();
    let _ = choose(&mut app, "Compatibility");
    let _ = confirm(&mut app, "settings:page:tools:advanced");
    app.settings_page.pages.compat.storage = vec![
        json!({"id":"held","canRemove":false}),
        json!({"id":"free","canRemove":true}),
    ];
    let _ = confirm(&mut app, "settings:page:storage:held");
    assert!(app.route.modal.is_empty());
    let _ = confirm(&mut app, "settings:page:storage:free");
    assert_eq!(app.focus.focused.as_deref(), Some("settings:dialog:ok"));
    assert!(back(&mut app));
    assert!(back(&mut app));
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("settings:page:tools:advanced")
    );
}
#[test]
fn extension_release_requires_confirmation_and_back_returns_to_its_version() {
    use crate::state::settings_pages::Then as P;
    let mut a = app();
    let _ = choose(&mut a, "Extensions");
    let _ = update(
        &mut a,
        Msg::Reply(
            Then::Page(P::Loaded("Extensions")),
            Ok(
                json!({"extensions":[{"id":"one","version":"1","name":"One","roles":["emulator"]}]}),
            ),
        ),
    );
    let _ = confirm(&mut a, "settings:page:extension:one");
    let _ = update(
        &mut a,
        Msg::Reply(
            Then::Page(P::Detail("one".into(), true)),
            Ok(json!({"releases":[{"version":"2","tag":"v2","installable":true}]})),
        ),
    );
    let key = "settings:page:ext:version";
    let _ = confirm(&mut a, key);
    let _ = confirm(&mut a, "settings:versions:tag:v2");
    assert_eq!(a.settings_page.tag.as_deref(), Some("v2"));
    assert_eq!(a.focus.focused.as_deref(), Some("settings:dialog:cancel"));
    assert!(back(&mut a));
    assert_eq!(a.focus.focused.as_deref(), Some("settings:versions:tag:v2"));
    assert!(back(&mut a));
    assert_eq!(a.focus.focused.as_deref(), Some(key));
    assert!(back(&mut a));
    assert_eq!(
        a.focus.focused.as_deref(),
        Some("settings:page:extension:one")
    );
}
#[test]
fn source_drag_does_not_activate_or_toggle_and_alt_arrows_keep_focus() {
    use sources::Gesture;
    let mut a = app();
    let _ = choose(&mut a, "Game information");
    a.settings_page.pages.metadata = Some(
        json!({"sources":[{"id":"one"},{"id":"two","needs_key":true,"keys":[{"field":"key","set":false}]}]}),
    );
    for gesture in [
        Gesture::Move(iced::Point::new(400., 290.)),
        Gesture::Down("two".into()),
        Gesture::Move(iced::Point::new(405., 220.)),
        Gesture::Up,
    ] {
        let _ = a.update(Message::Settings(Msg::Source(gesture)));
    }
    assert_eq!(
        a.settings_page.pages.metadata.as_ref().unwrap()["sources"][0]["id"],
        "two"
    );
    assert!(a.route.modal.is_empty());
    let _ = a.update(Message::Settings(Msg::Source(Gesture::Shift(1))));
    assert_eq!(
        a.settings_page.pages.metadata.as_ref().unwrap()["sources"][1]["id"],
        "two"
    );
    assert_eq!(a.focus.focused.as_deref(), Some("settings:page:src:on:two"));
}

#[test]
fn compatibility_release_takes_focus_from_info_and_keeps_it_when_download_starts() {
    use crate::state::settings_pages::Then as Page;
    let mut a = app();
    let _ = choose(&mut a, "Compatibility");
    let reply = |a: &mut App, t, v| {
        let _ = a.update(Message::Settings(Msg::Reply(Then::Page(t), Ok(v))));
    };
    reply(
        &mut a,
        Page::Loaded("Compatibility"),
        json!({"runners":[{"kind":"proton","name":"Proton","version":"1"}]}),
    );
    let _ = a.update(Message::Settings(Msg::Press(
        "settings:page:versions:proton".into(),
    )));
    reply(
        &mut a,
        Page::Releases("proton".into(), false),
        json!({"releases":[{"kind":"proton","version":"2"}]}),
    );
    assert_eq!(a.focus.focused.as_deref(), Some("settings:page:install:0"));
    reply(
        &mut a,
        Page::Compat("jobs"),
        json!({"jobs":[{"id":"test","state":"running","version":"2","package_kind":"proton"}]}),
    );
    assert_eq!(a.focus.focused.as_deref(), Some("settings:page:pause:test"));
}

#[test]
fn focus_follows_proton_from_download_to_its_versions() {
    use crate::state::settings_pages::Then as Page;
    let mut a = app();
    a.input.mode = InputMode::Controller;
    let _ = choose(&mut a, "Compatibility");
    let reply = |a: &mut App, t, v| {
        let _ = a.update(Message::Settings(Msg::Reply(Then::Page(t), Ok(v))));
    };
    let runners = json!({"runners":[{"kind":"proton","name":"Proton","version":"1"}]});
    reply(&mut a, Page::Loaded("Compatibility"), runners);
    let focused = a.focus.focused.as_deref();
    assert_eq!(focused, Some("settings:page:download:proton"));
    let used = json!({"protonUse":[{"id":"proton-1","version":"1","gameIds":[]}]});
    reply(&mut a, Page::Compat("jobs"), used);
    let focused = a.focus.focused.clone().unwrap();
    assert_eq!(focused, row_key("compatibility.default_runtime"));
    assert!(keys(&a).contains(&focused));
}

#[test]
fn focus_goes_to_add_keys_when_the_keys_are_gone_also_after_a_window() {
    use crate::state::settings_pages::Then as Page;
    let status = |set: bool| {
        json!({"keyring": "ok", "sources": [{"id": "igdb", "name": "IGDB", "needs_key": true,
            "enabled": set, "keys": [{"field": "id", "label": "ID", "set": set}]}]})
    };
    let read = |a: &mut App, set| {
        let then = Then::Page(Page::Loaded("Game information"));
        let _ = a.update(Message::Settings(Msg::Reply(then, Ok(status(set)))));
    };
    for asked in [false, true] {
        let mut a = app();
        a.input.mode = InputMode::Controller;
        let _ = choose(&mut a, "Game information");
        read(&mut a, true);
        let _ = confirm(&mut a, "settings:page:src:advanced");
        a.focus.focus("settings:page:src:clear:igdb");
        if asked {
            let _ = a.update(Message::Pad("confirm", "xbox"));
            assert!(!a.route.modal.is_empty());
        }
        read(&mut a, false);
        if asked {
            let _ = a.update(Message::Pad("back", "xbox"));
            let _ = a.update(Message::RestoreOpener);
        }
        let focused = a.focus.focused.as_deref();
        assert_eq!(focused, Some("settings:page:src:replace:igdb"), "{asked}");
    }
}

#[test]
fn the_folder_picker_detaches_only_its_own_opener() {
    use crate::state::settings_pages::Then as Page;
    let mut a = app();
    let _ = choose(&mut a, "Downloads");
    let done = || {
        Message::Settings(Msg::Reply(
            Then::Page(Page::PickFolder("loc:choose".into())),
            Ok(json!({"path":null})),
        ))
    };
    a.focus.focus("settings:page:loc:to");
    let _ = a.update(done());
    assert!(a.focus.focused.is_none());
    a.focus.focus("settings:search");
    let _ = a.update(done());
    assert_eq!(a.focus.focused.as_deref(), Some("settings:search"));
}

#[test]
fn focus_glide_stops_on_manual_scroll_and_respects_reduced_motion() {
    let mut a = app();
    a.settings["reducedMotion"] = json!(false);
    let _ = reveal(&mut a, 100.);
    let (start, _, _) = a.settings_page.glide.unwrap();
    let _ = scroll_frame(&mut a, start + tokens::MOTION_PEER / 2);
    assert!(a.settings_page.glide.is_some());
    let _ = update(&mut a, Msg::HomeScroll(37.));
    assert!(a.settings_page.glide.is_none());
    let _ = scroll_frame(&mut a, start + tokens::MOTION_PEER);
    assert_eq!(a.settings_page.home_scroll, 37.);
    a.settings["reducedMotion"] = json!(true);
    let _ = reveal(&mut a, 50.);
    assert!(a.settings_page.glide.is_none());
    assert_eq!(a.settings_page.home_scroll, 50.);
}

#[test]
fn detail_rail_switches_only_between_installed_extensions() {
    let mut a = app();
    let _ = choose(&mut a, "Extensions");
    a.settings_page.pages.extensions = Some(vec![
        json!({"name":"One","id":"one"}),
        json!({"name":"Two","id":"two"}),
    ]);
    let _ = confirm(&mut a, "settings:page:extension:one");
    assert!(keys(&a).contains(&"settings:emulator:two".into()));
    assert!(!keys(&a).iter().any(|k| k.starts_with(CATEGORY)));
    assert!(confirm(&mut a, "settings:emulator:unknown").is_none());
    let _ = confirm(&mut a, "settings:emulator:two");
    assert_eq!(a.settings_page.pages.detail.as_ref().unwrap().id, "two");
    assert_eq!(a.focus.focused.as_deref(), Some(versions::INSTALLED));
}

#[test]
fn a_failed_action_leaves_the_focus_where_the_person_moved_it() {
    let mut a = app();
    a.settings_page.pages.extensions = Some(vec![json!({"id":"e","name":"Emu"})]);
    let _ = a.update(press("settings:page:ext:rm:e"));
    let _ = a.update(press("settings:dialog:ok"));
    assert!(a.settings_page.dialog_busy);
    a.focus.focus("settings:dialog:data");
    let epoch = a.settings_page.dialog_epoch;
    let refused = Err(json!({"code": "busy"}));
    let _ = dialogs::reply(&mut a, epoch, "extensions.remove", refused);
    assert!(a.settings_page.dialog_error.is_some());
    assert_eq!(a.focus.focused.as_deref(), Some("settings:dialog:data"));
}

#[test]
fn deleting_extension_data_needs_a_second_decision() {
    let mut a = app();
    a.settings_page.pages.extensions = Some(vec![json!({"id":"e","name":"Emu"})]);
    let ask = |a: &mut App| {
        for key in ["settings:page:ext:rm:e", "settings:dialog:data"] {
            let _ = a.update(press(key));
            assert_eq!(a.focus.focused.as_deref(), Some("settings:dialog:cancel"));
        }
        assert!(a.settings_page.confirm_extension_data && !a.settings_page.dialog_busy);
    };
    ask(&mut a);
    let _ = a.update(press("settings:dialog:cancel"));
    assert!(a.route.modal.is_empty(), "nothing was removed");
    ask(&mut a);
    // A double click deletes nothing; a click after a moment does.
    let _ = a.update(press("settings:dialog:ok"));
    assert!(a.settings_page.confirm_extension_data && !a.settings_page.dialog_busy);
    assert_eq!(a.focus.focused.as_deref(), Some("settings:dialog:cancel"));
    let later = std::time::Duration::from_millis(400);
    a.settings_page.offered = a.settings_page.offered.map(|at| at - later);
    a.focus.focus("settings:dialog:ok");
    let _ = a.update(press("settings:dialog:ok"));
    assert!(a.settings_page.dialog_busy);
    // Refused: it stays open, and the next press is not the deletion again.
    let epoch = a.settings_page.dialog_epoch;
    let refused = Err(json!({"code": "busy"}));
    let _ = dialogs::reply(&mut a, epoch, "extensions.remove", refused);
    assert!(!a.settings_page.dialog_busy && a.settings_page.dialog_error.is_some());
    assert_eq!(a.focus.focused.as_deref(), Some("settings:dialog:cancel"));
}

/// The host leaves a recomp's folder and saves on the disk, and after a removal with its data it
/// would no longer know of them.
#[test]
fn only_an_extension_that_keeps_its_own_data_offers_to_delete_it() {
    let asked = |method: &str| {
        let mut a = app();
        let installed = json!({"id":"e","name":"Emu","method":method});
        a.settings_page.pages.extensions = Some(vec![installed]);
        let _ = a.update(press("settings:page:ext:rm:e"));
        a
    };
    let shown = |a: &App| format!("{:?}", window(a).unwrap().body);
    let mut native = asked("release");
    assert!(!shown(&native).contains("stay on the disk"));
    assert_eq!(
        native.focus.focused.as_deref(),
        Some("settings:dialog:cancel")
    );
    let _ = native.update(press("settings:dialog:data"));
    assert!(native.settings_page.confirm_extension_data);

    let mut recomp = asked("recomp");
    let answers = ["settings:dialog:cancel", "settings:dialog:ok"];
    assert_eq!(crate::views::window::keys(&recomp), answers);
    assert_eq!(recomp.focus.focused.as_deref(), Some("settings:dialog:ok"));
    assert!(shown(&recomp).contains("The game's files and saves stay on the disk."));
    // Not by a press that no button sends either.
    let _ = recomp.update(press("settings:dialog:data"));
    assert!(!recomp.settings_page.confirm_extension_data);
    let _ = recomp.update(press("settings:dialog:ok"));
    assert!(recomp.settings_page.dialog_busy);
    let sent = dialogs::SENT.with(|sent| sent.borrow().last().cloned());
    let want = json!({"hostId": "local", "id": "e"});
    assert_eq!(sent, Some(("extensions.remove", want)));
}

#[test]
fn home_and_rail_reveal_only_the_clipped_part_of_the_card() {
    let mut a = app();
    a.window_size = iced::Size::new(1280., 736.);
    a.input.mode = InputMode::Controller;
    a.focus.focus("settings:cat:Input");
    let _ = focus_moved(&mut a);
    assert_eq!(a.settings_page.home_scroll, 29.);
    let _ = choose(&mut a, "Game information");
    assert_eq!(a.settings_page.rail_scroll, 0., "all of them fit");
    a.window_size = iced::Size::new(800., 560.);
    let _ = choose(&mut a, "Game information");
    assert_eq!(a.settings_page.rail_scroll, 28.);
    assert_eq!(a.settings_page.pane_scroll, 0.);
    a.focus.focus("settings:cat:Appearance");
    let _ = focus_moved(&mut a);
    assert_eq!(a.settings_page.rail_scroll, 0.);
}

#[test]
fn about_opens_at_its_top_and_goes_to_its_licences_only_when_moved() {
    let mut a = app();
    a.input.mode = InputMode::Controller;
    let _ = choose(&mut a, "About");
    assert_eq!(a.focus.focused.as_deref(), Some("settings:cat:About"));
    let _ = a.update(Message::Pad("right", "xbox"));
    let focused = a.focus.focused.as_deref().unwrap();
    assert!(focused.starts_with(about::PREFIX), "{focused}");
}

#[test]
fn every_category_is_in_the_list_without_scrolling_and_drawn_where_the_pad_looks() {
    let mut a = app();
    a.window_size = iced::Size::new(1280., 820.);
    let _ = choose(&mut a, "Appearance");
    let footer = a.window_size.height - tokens::FOOTER_HEIGHT;
    let mut stage = crate::test_support::Stage::new(a.window_size);
    for (key, rect, group) in layout(&a) {
        if group != "settings-rail" || key == workspace::RAIL_BACK {
            continue;
        }
        assert!(rect.top + rect.height <= footer, "{key}");
        let drawn = stage.find(a.view_with_accessibility(true), &key).unwrap();
        let near = |a: f32, b: f32| (a - b).abs() < 1.;
        let same = near(drawn.y, rect.top) && near(drawn.height, rect.height);
        assert!(
            same && near(drawn.x, rect.left),
            "{key}: {drawn:?} {rect:?}"
        );
    }
}

#[test]
fn a_page_that_is_read_says_so_until_its_rows_are_there() {
    use crate::state::settings_pages::Then as Page;
    let says = |a: &App| crate::accessibility::tests::labels(a).contains(&"Loading".to_owned());
    let mut a = app();
    let _ = choose(&mut a, "Game information");
    assert!(says(&a));
    let then = Then::Page(Page::Loaded("Game information"));
    let read = Ok(json!({"sources": [{"id": "a", "name": "A", "enabled": true}]}));
    let _ = a.update(Message::Settings(Msg::Reply(then, read)));
    assert!(!says(&a));
}

#[test]
fn a_small_window_shows_every_category_whole_and_cuts_a_long_extension() {
    use crate::state::settings_pages::Then as Page;
    let words = |a: &App| {
        let (_, rail, gap, _) = workspace::geometry(a.window_size.width);
        let list = workspace::rail(a, tokens::DARK, rail + gap);
        crate::ui::line::shown(list, rail + gap)
    };
    let mut a = app();
    let _ = choose(&mut a, "Extensions");
    for width in [1280., 1000., 800.] {
        a.window_size = iced::Size::new(width, 560.);
        let shown = words(&a);
        for category in settings::shown_categories(true) {
            let name = category_label(Language::En, category);
            assert!(shown.contains(&name), "{width}: {name} in {shown:?}");
        }
    }
    let long = "An Extension With Quite A Long Name";
    let list = json!({"ok": true, "extensions": [{"id": "odd", "name": long}]});
    let then = Then::Page(Page::Loaded("Extensions"));
    let _ = a.update(Message::Settings(Msg::Reply(then, Ok(list))));
    let _ = confirm(&mut a, "settings:page:extension:odd");
    let shown = words(&a);
    assert_eq!(shown[0], "Add-ons");
    assert!(
        shown[1].starts_with("An Ext") && shown[1].ends_with('…'),
        "{shown:?}"
    );
}

#[test]
fn keyboard_centres_hidden_cards_but_only_reveals_clipped_edges() {
    let mut a = app();
    a.window_size = iced::Size::new(1280., 736.);
    a.input.mode = InputMode::Keyboard;
    for (name, expected) in [("Input", 29.), ("Hosting", 335.), ("About", 393.)] {
        a.focus.focus(format!("settings:cat:{name}"));
        let _ = focus_moved(&mut a);
        assert_eq!(a.settings_page.home_scroll, expected);
    }
}

#[test]
fn advanced_fields_follow_the_back_button_without_a_duplicate_heading() {
    let mut a = app();
    let _ = choose(&mut a, "Hosting");
    resolved(&mut a);
    let _ = confirm(&mut a, "settings:adv:connection");
    let items = layout(&a);
    let top_of = |key: &str| items.iter().find(|(k, ..)| k == key).unwrap().1.top;
    assert_eq!(
        top_of("settings:row:hosting.port") - top_of(SUBPAGE_BACK),
        46.
    );
}

#[test]
fn version_rows_and_job_actions_use_their_painted_heights() {
    assert_eq!(runtime::height("used:one"), Some(65.));
    assert_eq!(runtime::height("install:0"), Some(66.));
    assert_eq!(runtime::height("pause:job"), Some(81.));
    assert_eq!(runtime::height("cancel:job"), runtime::height("resume:job"));
    let mut a = app();
    let _ = choose(&mut a, "Compatibility");
    a.settings_page.pages.versions = Some("proton".into());
    a.settings_page.versions_return = Some(27.);
    a.settings_page.pane_scroll = 120.;
    assert!(back(&mut a));
    assert_eq!(a.settings_page.pane_scroll, 27.);
}

/// Every registry row the desktop drew before it drew served pages (`bound()` on 21 December
/// 2026, by category), less the three a page draws itself (a location, a tool path, a list).
const FROZEN: [(&str, &[&str]); 7] = [
    (
        "Appearance",
        &[
            "app.language",
            "appearance.start_at_login",
            "appearance.reduced_motion",
            "appearance.library_layout",
            "appearance.sounds",
            "appearance.sound_volume",
            "app.update_check",
            "app.update_channel",
            "language",
        ],
    ),
    (
        "Picture",
        &[
            "display.resolution",
            "display.fps",
            "display.refresh_rate",
            "display.vrr",
            "display.hdr",
            "perf.upscaling",
            "perf.upscaler",
            "perf.render_scale",
            "perf.low_latency",
            "perf.frame_generation",
            "display.aspect",
            "display.windowed",
            "display.hide_cursor",
            "streaming.monitor",
            "streaming.capture_system_keys",
            "streaming.quit_shortcut",
            "streaming.release_shortcut",
        ],
    ),
    (
        "Streaming",
        &[
            "streaming.video_codec",
            "streaming.zero_copy",
            "streaming.vsync",
            "streaming.vrr",
            "streaming.bitrate",
            "streaming.max_bitrate",
            "streaming.audio_codec",
            "streaming.audio_channels",
            "streaming.mute_unfocused",
            "streaming.microphone",
            "streaming.audio",
            "streaming.audio_frame",
            "streaming.latency",
            "streaming.fec",
            "streaming.stats_overlay",
            "streaming.wifi_guard",
            "streaming.chroma",
            "streaming.show_on_host",
            "streaming.host_audio",
        ],
    ),
    (
        "Input",
        &[
            "input.pad_substitutions",
            "input.pad_mouse_hold",
            "input.swap_face_buttons",
            "streaming.pad_leave",
            "streaming.pad_stats",
            "streaming.swap_mouse_buttons",
            "streaming.reverse_scroll",
        ],
    ),
    (
        "Hosting",
        &[
            "hosting.name",
            "hosting.port",
            "hosting.media_port",
            "hosting.bind",
            "host.quiet_while_streaming",
            "streaming.qos",
            "streaming.keyframe_pacing",
            "hosting.udp_batching",
            "hosting.internet_play",
            "hosting.public_address",
            "hosting.remote_install",
            "hosting.remote_uninstall",
            "hosting.keep_awake",
            "hosting.stream_notices",
            "hosting.log_level",
            "hosting.adapter",
            "hosting.local_audio_sink",
            "hosting.stream_priority",
            "hosting.encoder_probe",
            "hosting.vbv_allowance",
            "hosting.nvenc_spatial_aq",
            "hosting.nvenc_multipass",
            "hosting.nvenc_backend",
            "hosting.nvenc_split_frame",
            "hosting.max_bitrate",
            "streaming.bitrate_meaning",
            "hosting.max_resolution",
            "hosting.min_frame_rate",
        ],
    ),
    (
        "Downloads",
        &[
            "downloads.parallel",
            "downloads.pause_while_gaming",
            "downloads.automatic_updates",
        ],
    ),
    ("Compatibility", &["compatibility.default_runtime"]),
];

#[test]
fn every_old_row_is_served_with_the_same_default_choices_and_scope() {
    use mygs_library::settings_page::{self as builder, DeviceFacts, Form};
    use mygs_library::settings_registry::{self as registry, Scope};
    for (category, keys) in FROZEN {
        let page = settings::page_id(category).unwrap();
        let d = builder::describe(
            page,
            Form::Desktop,
            &DeviceFacts::default(),
            &Default::default(),
            &Default::default(),
        )
        .unwrap();
        for key in keys {
            let (_, item) = mygs_page::validate::find(&d, key)
                .unwrap_or_else(|| panic!("{key} is served on {page}"));
            let def = registry::find(key).unwrap();
            let text = |v: &Value| match def.kind {
                registry::Kind::Choice => json!(builder::option_value(v)),
                _ => v.clone(),
            };
            assert_eq!(
                item.default,
                text(def.default_for("desktop")),
                "{key} default"
            );
            let scope = if def.stored_at(Scope::Device) {
                mygs_page::Scope::Device
            } else {
                mygs_page::Scope::Machine
            };
            assert_eq!(item.scope, Some(scope), "{key} scope");
            if let mygs_page::Kind::Choice { options, .. } = &item.kind {
                let got: Vec<String> = options.iter().map(|o| o.value.clone()).collect();
                let mut want: Vec<String> = def
                    .values_on(Form::Desktop)
                    .iter()
                    .map(|c| builder::option_value(&c.value))
                    .collect();
                // A list only the host knows at run time still names the value it shows.
                if let Some(now) = item.value.as_str()
                    && now != "null"
                    && !want.iter().any(|w| w == now)
                {
                    want.push(now.to_owned());
                }
                assert_eq!(got, want, "{key} choices");
            }
        }
    }
}

#[test]
fn each_category_draws_the_served_page() {
    let mut app = app();
    let _ = choose(&mut app, "Downloads");
    resolved(&mut app);
    assert_eq!(
        sent()
            .iter()
            .map(|r| (r.op, r.payload["page"].clone()))
            .collect::<Vec<_>>(),
        [("settings.page.get", json!("downloads"))]
    );
    let rows: Vec<String> = keys(&app)
        .into_iter()
        .filter_map(|k| k.strip_prefix(ROW).map(str::to_owned))
        .collect();
    let served = &app.settings_page.described.as_ref().unwrap().page;
    let ids: Vec<String> = served
        .sections
        .iter()
        .flat_map(|s| s.items.iter().filter(|i| !i.advanced).map(|i| i.id.clone()))
        .collect();
    assert_eq!(rows, ids);
    // Hosting: the served rows between its status rows, as today.
    let _ = choose(&mut app, "Hosting");
    resolved(&mut app);
    let rows: Vec<String> = keys(&app)
        .into_iter()
        .filter_map(|k| k.strip_prefix(ROW).map(str::to_owned))
        .collect();
    assert_eq!(rows[..2], ["stop-host", "hosting.name"]);
    assert!(rows.contains(&"host-address".to_owned()));
}

#[test]
fn a_device_write_saves_through_settings_save() {
    let mut app = app();
    let _ = choose(&mut app, "Appearance");
    settle(&mut app, &mut host());
    let _ = change(&mut app, "app.language", json!("ar"));
    let set = sent();
    assert_eq!(set[0].op, "settings.page.set");
    assert_eq!(set[0].payload["id"], "app.language");
    assert_eq!(set[0].payload["value"], "ar");
    settle(&mut app, &mut host());
    assert_eq!(app.settings["language"], "ar");
    assert_eq!(app.language, i18n::Language::Ar, "the app follows");
}

#[test]
fn a_host_write_waits_for_the_host_reply() {
    let mut app = app();
    let _ = choose(&mut app, "Downloads");
    let mut host = host();
    settle(&mut app, &mut host);
    let before = app.settings.clone();
    let _ = change(&mut app, "downloads.parallel", json!(4));
    assert!(
        host.values["downloads.parallel"] != 4,
        "not written before it answers"
    );
    settle(&mut app, &mut host);
    assert_eq!(host.values["downloads.parallel"], 4);
    assert_eq!(app.settings, before, "nothing kept on this device");
    assert_eq!(
        app.settings_page
            .find("downloads.parallel", &app.settings)
            .unwrap()
            .value,
        4
    );
}

#[test]
fn stale_reply_rereads_the_page() {
    let mut app = app();
    let _ = choose(&mut app, "Hosting");
    settle(&mut app, &mut host());
    // Typed text waits a moment before it goes; a switch goes at once.
    let _ = change(&mut app, "hosting.keep_awake", json!(false));
    let set = SENT.with(|sent| sent.borrow_mut().pop()).unwrap();
    let _ = update(
        &mut app,
        Msg::Reply(set.then, Ok(json!({"ok": false, "error": "page-stale"}))),
    );
    let read = sent().pop().unwrap();
    assert_eq!(
        (read.op, &read.payload["page"]),
        ("settings.page.get", &json!("hosting"))
    );
    settle(&mut app, &mut host());
    assert!(app.settings_page.errors.is_empty());
    assert_eq!(
        app.settings_page
            .find("hosting.keep_awake", &app.settings)
            .unwrap()
            .value,
        false,
        "another row changed the page: the write goes again"
    );
}

#[test]
fn host_down_shows_the_empty_state_not_old_rows() {
    let mut app = app();
    let _ = choose(&mut app, "Hosting");
    assert!(
        keys(&app).contains(&row_key("hosting.name")),
        "the last served page"
    );
    let _ = update(
        &mut app,
        Msg::Reply(Then::Served("hosting", 0), Err(json!({"message": "down"}))),
    );
    assert!(app.settings_page.host_error);
    assert!(
        !keys(&app)
            .iter()
            .any(|k| k.starts_with("settings:row:hosting."))
    );
    let words = crate::test_support::texts(view(&app));
    assert!(
        words.iter().any(|w| w == "Host settings unavailable"),
        "{words:?}"
    );
}

#[test]
fn unknown_kind_reads_open_on_host() {
    let mut app = app();
    let _ = choose(&mut app, "Hosting");
    let mut page = settings::testing::Host::default().page("hosting", &Default::default());
    let item = &mut page.sections[0].items[0];
    item.kind = mygs_page::Kind::Unknown;
    let reply = json!({"ok": true, "host": "Den", "page": page});
    let _ = update(&mut app, Msg::Reply(Then::Served("hosting", 0), Ok(reply)));
    let words = crate::test_support::texts(view(&app));
    let at = words
        .iter()
        .position(|w| w == "Host name")
        .expect("its label");
    assert_eq!(words[at + 1], "Open on Den");
    assert!(
        words.iter().any(|w| w == "Keep host awake"),
        "the rest still draws: {words:?}"
    );
}

#[test]
fn movement_from_every_advanced_row_never_lands_on_back() {
    let mut app = app();
    let mut pages = 0;
    for category in ["Picture", "Streaming", "Input", "Hosting"] {
        let _ = choose(&mut app, category);
        settle(&mut app, &mut host());
        let groups: Vec<String> = keys(&app)
            .iter()
            .filter_map(|k| k.strip_prefix(ADVANCED).map(str::to_owned))
            .collect();
        for group in groups {
            pages += 1;
            app.settings_page.subpage = Some(group.clone());
            assert!(keys(&app).contains(&SUBPAGE_BACK.to_owned()));
            let rows: Vec<_> = keys(&app)
                .into_iter()
                .filter(|k| k.starts_with(ROW))
                .collect();
            assert!(!rows.is_empty(), "{category} {group}");
            for row in rows {
                for action in ["up", "down", "left", "right"] {
                    for pad in [true, false] {
                        app.focus.focus(row.clone());
                        let _ = app.update(if pad {
                            Message::Pad(action, "xbox")
                        } else {
                            Message::Navigate(InputMode::Keyboard, action)
                        });
                        let now = app.focus.focused.as_deref();
                        assert!(
                            now != Some(SUBPAGE_BACK) && now != Some(workspace::RAIL_BACK),
                            "{action} from {row}"
                        );
                    }
                }
            }
        }
        settle(&mut app, &mut host());
    }
    assert!(pages >= 5, "{pages}");
}

/// The first opening, before any page was served: focus waits on the rail, then opens on the
/// page's first row, not on a row the app draws itself.
#[test]
fn a_first_opening_lands_on_the_first_served_row() {
    let mut app = app();
    app.settings_page.served.clear();
    app.settings_page.asked.clear();
    let _ = app.update(Message::Settings(Msg::Press(
        "settings:cat:Appearance".into(),
    )));
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("settings:cat:Appearance")
    );
    settle(&mut app, &mut host());
    assert_eq!(app.focus.focused, Some(row_key("app.language")));
}

#[test]
fn a_new_proton_install_reads_the_served_choices_again() {
    use crate::state::settings_pages::Then as Page;
    let mut app = app();
    let _ = choose(&mut app, "Compatibility");
    settle(&mut app, &mut host());
    let mut loaded = |versions: &[&str]| {
        let runners: Vec<_> = versions
            .iter()
            .map(|v| json!({"kind": "proton", "version": v, "path": format!("/p/{v}")}))
            .collect();
        let then = Then::Page(Page::Loaded("Compatibility"));
        let _ = update(&mut app, Msg::Reply(then, Ok(json!({"runners": runners}))));
        sent()
            .iter()
            .filter(|r| r.payload["page"] == "compatibility")
            .count()
    };
    assert_eq!(loaded(&["a"]), 0, "the first list came with the page");
    assert_eq!(loaded(&["a", "b"]), 1);
}

#[test]
fn settings_the_app_draws_itself_are_found_and_open_their_line() {
    for (words, category, line) in [
        ("game locations", "Downloads", "loc:to"),
        ("umu executable", "Compatibility", "exec:umu"),
        ("custom runtime", "Compatibility", "exec:add"),
    ] {
        let mut app = app();
        let _ = update(&mut app, Msg::Query(words.into()));
        let hit = hits(&app)
            .into_iter()
            .find(|h| !h.key.is_empty())
            .expect(words);
        assert!(
            crate::palette::entries(&app).iter().any(
                |e| matches!(&e.target, crate::palette::Target::Setting(h) if h.key == hit.key)
            )
        );
        let _ = open_hit(&mut app, &hit);
        assert_eq!(app.settings_page.category, Some(category));
        if category == "Downloads" {
            use crate::state::settings_pages::Then as Page;
            let list = json!({"locations": [{"path": "/a", "default": true}, {"path": "/b"}]});
            let _ = update(
                &mut app,
                Msg::Reply(Then::Page(Page::Loaded("Downloads")), Ok(list)),
            );
        }
        let line = pages::key(line);
        assert_eq!(app.focus.focused.as_ref(), Some(&line));
        assert!(keys(&app).contains(&line), "{line} is drawn");
    }
}

#[test]
fn the_sources_page_opens_inside_the_served_settings_and_back_leaves_it() {
    use crate::state::settings_pages::Then as PageThen;
    let mut app = app();
    app.input.mode = InputMode::Controller;
    let back = |app: &mut App| {
        let _ = app.update(Message::Pad("back", "xbox"));
    };
    let _ = app.update(Message::Settings(Msg::Press(
        "settings:cat:Extensions".into(),
    )));
    let source = json!({"id": "a", "url": "https://example.org/index.json", "name": "RecompGS",
        "publisher": "MyGS", "fingerprint": "3f1c", "certified": true, "accepted": true,
        "broken": null, "refreshed_unix": 1, "count": 30});
    let _ = app.update(Message::Settings(Msg::Reply(
        Then::Page(PageThen::Loaded("Sources")),
        Ok(json!({"ok": true, "sources": [source]})),
    )));
    assert_eq!(app.settings_page.category, Some("Extensions"));
    let refresh = pages::key("xsrc:refresh:a");
    assert!(keys(&app).contains(&refresh), "the app draws this page");
    assert!(!app.settings_page.host_error);
    // A served setting changed meanwhile leaves the page alone.
    resolved(&mut app);
    assert!(keys(&app).contains(&refresh));
    back(&mut app);
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("settings:cat:Extensions")
    );
    // A served page still opens after it, and the Sources rows are gone.
    let _ = app.update(Message::Settings(Msg::Press(
        "settings:cat:Appearance".into(),
    )));
    resolved(&mut app);
    assert!(keys(&app).contains(&row_key("app.language")));
    assert!(!keys(&app).contains(&refresh));
}

#[test]
fn add_extension_words_a_refusal_as_the_store_does() {
    let mut app = app();
    dialogs::open(&mut app, "settings:page:ext:add", dialogs::FIRST);
    let mut said = |op: &str, result| {
        let epoch = app.settings_page.dialog_epoch;
        let _ = dialogs::reply(&mut app, epoch, op, result);
        app.settings_page.dialog_error.take().unwrap().into_owned()
    };
    let words = "This release has no Linux package MyGS can install.";
    let typed =
        json!({"code": "release-package-missing", "category": "unsupported", "message": "raw"});
    assert_eq!(said("extensions.inspect", Err(typed)), words);
    let text = json!({"ok": false, "code": "extension-id-taken", "error": "extension-id-taken"});
    assert_eq!(
        said("extensions.install", Ok(text)),
        "Another add-on already uses this id"
    );
    for unknown in [json!({"code": "odd", "message": "raw"}), json!("raw")] {
        let line = said("extensions.inspect", Err(unknown));
        assert_eq!(line, "Could not complete the request.");
    }
}

#[test]
fn an_action_that_ends_after_its_dialog_closed_still_reads_the_page_and_shows_its_failure() {
    let mut a = app();
    let _ = choose(&mut a, "Extensions");
    dialogs::open(&mut a, "settings:page:ext:rm:demo", dialogs::CANCEL);
    let epoch = a.settings_page.dialog_epoch;
    drop(dialogs::request(&mut a, "extensions.remove", json!({})));
    assert!(dialogs::close(&mut a));
    // Another dialog is open by then: it keeps its work and what was typed.
    dialogs::open(&mut a, "settings:page:ext:add", dialogs::FIRST);
    drop(dialogs::request(&mut a, "extensions.inspect", json!({})));
    let typed = |a: &App| a.settings_page.pages.secrets.0.get(dialogs::FIRST).cloned();
    let secrets = &mut a.settings_page.pages.secrets.0;
    secrets.insert(dialogs::FIRST.into(), "https://example.test/a".into());
    let reads = dialogs::reply(&mut a, epoch, "extensions.remove", Ok(json!({"ok": true})));
    assert_eq!(reads.units(), 2, "both lists are read again");
    assert_eq!(a.route.modal, dialogs::MODAL);
    assert!(a.settings_page.dialog_busy && typed(&a).is_some());
    let refused = Err(json!({"code": "busy"}));
    let reads = dialogs::reply(&mut a, epoch, "extensions.remove", refused);
    assert_eq!(reads.units(), 0);
    assert_eq!(a.banners.items.len(), 1, "the failure is said");
    assert!(a.settings_page.dialog_error.is_none());
    // Another page keeps its errors and the question it asks.
    let _ = choose(&mut a, "Downloads");
    a.settings_page.pages.armed = Some("loc:rm:1".into());
    let done = Ok(json!({"ok": true}));
    let reads = dialogs::reply(&mut a, epoch, "extensions.remove", done);
    assert_eq!(reads.units(), 0);
    assert!(a.settings_page.pages.armed.is_some());
    // What only a dialog showed ends with it.
    let read = Err(json!({"code": "busy"}));
    let _ = dialogs::reply(&mut a, epoch, "control", read);
    assert_eq!(a.banners.items.len(), 1);
}

#[test]
fn a_host_that_does_not_start_from_its_row_says_so() {
    let mut a = app();
    let _ = choose(&mut a, "Hosting");
    a.library.local_available = false;
    let _ = a.update(Message::Settings(Msg::Press(
        "settings:row:stop-host".into(),
    )));
    assert!(a.route.modal.is_empty() && a.settings_page.dialog_busy);
    let _ = a.update(Message::Settings(Msg::Dialog(
        a.settings_page.dialog_epoch,
        "backend.start",
        Err(json!({"code": "unavailable"})),
    )));
    assert_eq!(a.banners.items.len(), 1);
    assert!(!a.settings_page.dialog_busy);
}
