use super::*;
#[test]
fn directions_move_focus_along_the_nav_and_confirm_opens_it() {
    let mut app = App::default();
    assert_eq!(app.focused_section(), Some(Section::Library));
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    assert_eq!(app.focused_section(), Some(Section::Downloads));
    assert_eq!(
        app.route.section,
        Section::Library,
        "moving focus opens nothing"
    );
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert_eq!(app.route.section, Section::Downloads);
    assert_eq!(app.input.mode, InputMode::Controller);
    // The row's edge: Left from the first section stays there.
    let _ = app.update(Message::Open(Section::Settings));
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "left"));
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("settings:cat:Appearance")
    );
    assert_eq!(app.input.mode, InputMode::Keyboard);
}

#[test]
fn arabic_mirrors_focus_movement_along_the_nav() {
    // Each press in Arabic lands where its mirror lands in English, edges and wrap alike.
    let mut english = App::default();
    let mut arabic = App {
        language: Language::Ar,
        ..App::default()
    };
    let presses = [
        "right", "right", "left", "left", "left", "right", "down", "up",
    ];
    for press in presses {
        let mirror = match press {
            "left" => "right",
            "right" => "left",
            other => other,
        };
        let _ = english.update(Message::Navigate(InputMode::Controller, press));
        let _ = arabic.update(Message::Navigate(InputMode::Controller, mirror));
        assert_eq!(arabic.focus.focused, english.focus.focused, "{press}");
    }
    // Library is the first tab, drawn rightmost: Left goes on to Downloads.
    let mut arabic = App {
        language: Language::Ar,
        ..App::default()
    };
    let _ = arabic.update(Message::Navigate(InputMode::Keyboard, "left"));
    assert_eq!(arabic.focused_section(), Some(Section::Downloads));
    // Shoulder buttons stay next and previous section in reading order.
    let _ = arabic.update(Message::Navigate(InputMode::Controller, "next-section"));
    assert_eq!(arabic.route.section, Section::Downloads);
}

#[test]
fn arabic_mirrors_the_whole_window_and_english_does_not() {
    let mirrored = |app: &App| {
        let plain = crate::input::layout_boxes(app.unmirrored());
        let width = plain[0].width;
        plain
            .into_iter()
            .map(|b| iced::Rectangle {
                x: width - b.x - b.width,
                ..b
            })
            .collect::<Vec<_>>()
    };
    let english = App::default();
    assert_eq!(
        crate::input::layout_boxes(english.view()),
        crate::input::layout_boxes(english.unmirrored())
    );
    let arabic = App {
        language: Language::Ar,
        ..App::default()
    };
    let boxes = crate::input::layout_boxes(arabic.view());
    let expected = mirrored(&arabic);
    assert_eq!(boxes.len(), expected.len());
    for (b, e) in boxes.iter().zip(&expected) {
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        assert!(
            near(b.x, e.x) && near(b.y, e.y) && near(b.width, e.width),
            "{b:?} / {e:?}"
        );
    }
    assert!(boxes.len() > 20, "the shell, nav and page are all laid out");
}

#[test]
fn sounds_answer_the_controller_only_and_follow_the_settings() {
    let mut app = App::default();
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "right"));
    assert!(app.played.is_empty(), "the keyboard is silent");
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert_eq!(app.played, ["navigate", "page", "page"]);
    app.played.clear();
    // Confirm on the open section changes nothing, so nothing plays.
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert!(app.played.is_empty(), "{:?}", app.played);
    app.settings = json!({"sounds": false, "soundVolume": 70});
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    app.settings = json!({"sounds": true, "soundVolume": 0});
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    assert!(app.played.is_empty(), "off and silent play nothing");
    app.settings = json!({"sounds": true, "soundVolume": 40});
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    assert_eq!(app.played, ["navigate"]);
}

#[test]
fn shoulder_buttons_cycle_sections_and_wrap() {
    let mut app = App::default();
    let _ = app.update(Message::Navigate(InputMode::Controller, "previous-section"));
    assert_eq!(app.route.section, Section::Settings);
    let _ = app.update(Message::Navigate(InputMode::Controller, "previous-section"));
    assert_eq!(app.route.section, Section::Store);
    let _ = app.update(Message::Navigate(InputMode::Controller, "next-section"));
    assert_eq!(app.route.section, Section::Settings);
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("settings:cat:Appearance")
    );
}

#[test]
fn back_returns_to_the_library_tab_and_is_silent_there() {
    let mut app = App::default();
    let _ = app.update(Message::Open(Section::Devices));
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "back"));
    assert_eq!(app.route.section, Section::Library);
    assert_eq!(app.focused_section(), Some(Section::Library));
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "back"));
    assert_eq!(app.route.section, Section::Library);
    // The mouse's Back button routes the same way.
    let _ = app.update(Message::Open(Section::Settings));
    let back = on_event(
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Back)),
        event::Status::Ignored,
        window::Id::unique(),
    );
    let _ = app.update(back.expect("Back maps to a message"));
    assert_eq!(app.route.section, Section::Library);
}

#[test]
fn first_run_opens_on_the_library_with_no_dialog_or_first_run_card() {
    let mut app = App::default();
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {}, "profiles": [], "localAvailable": true,
    }))));
    assert_eq!(app.route.section, Section::Library);
    assert!(app.route.modal.is_empty() && app.dialogs.open.is_none());
    assert!(app.banners.visible().is_empty());
    assert_eq!(app.focused_section(), Some(Section::Library));
}

#[test]
fn the_app_menu_opens_on_its_first_action_and_b_returns_focus() {
    let mut app = App::default();
    let _ = app.update(Message::Navigate(InputMode::Controller, "app-menu"));
    assert_eq!(app.route.modal, "shortcuts");
    assert_eq!(app.focus.focused.as_deref(), Some("dialog:downloads"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "next-section"));
    assert_eq!(app.route.section, Section::Library, "the pad is confined");
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert!(app.route.modal.is_empty());
    assert_eq!(app.focused_section(), Some(Section::Library));
}

#[test]
fn a_pad_press_records_its_glyph_family() {
    let mut app = App::default();
    let _ = app.update(Message::Pad("right", "playstation"));
    assert_eq!(
        (app.family.as_str(), app.input.mode),
        ("playstation", InputMode::Controller)
    );
    assert_eq!(app.focused_section(), Some(Section::Downloads));
}

#[test]
fn bootstrap_applies_the_settings_and_starts_the_release_check_once() {
    let mut app = App::default();
    let _ = app.update(Message::Bootstrapped(Ok(json!({"settings": {
        "language": "ar", "updateCheck": true, "updateChannel": "testing"
    }}))));
    assert_eq!(
        (app.language, app.load.clone()),
        (Language::Ar, Load::Ready)
    );
    assert_eq!(app.update_channel, "testing");
    // The check started; a second one waits a day.
    assert!(
        app.update
            .check(app.now(), true, "testing", false)
            .is_none()
    );
    let _ = app.update(Message::Bootstrapped(Err(json!({"message": "host down"}))));
    assert_eq!(app.load, Load::Failed);
}

#[test]
fn an_app_that_can_not_start_offers_to_try_again() {
    let mut app = App::default();
    let _ = app.update(Message::Bootstrapped(Err(json!({"message": "broken"}))));
    assert_eq!(app.focus.focused.as_deref(), Some("library-empty"));
    let words = crate::test_support::texts(app.view());
    for key in ["start.failed", "common.retry"] {
        assert!(words.contains(&i18n::t(app.language, key)), "{words:?}");
    }
    assert!(!words.iter().any(|w| w == "No games yet"));
    let again = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert!(again.units() > 0 && app.load == Load::Waiting);
    let _ = app.update(Message::Bootstrapped(Ok(json!({"settings": {}}))));
    assert_eq!(app.load, Load::Ready);
    assert!(!app.library.start_failed);
    // So does the title bar's Refresh.
    let _ = app.update(Message::Bootstrapped(Err(json!({"message": "broken"}))));
    let _ = app.update(Message::Refreshed(0, Ok(json!({"settings": {}}))));
    assert!(!app.library.start_failed);
}

#[test]
fn a_newer_release_banners_with_its_action_and_banners_leave_on_time() {
    let mut app = App::default();
    let _ = app.update(Message::UpdateChecked(Ok(
        json!({"version": "0.42.0", "page": "https://p", "inPlace": false}),
    )));
    let shown = app.banners.visible();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].message, "MyGS 0.42.0 is available");
    assert!(matches!(shown[0].action, Some(Action::AppUpdate(_))));
    assert!(app.banners.active());
    let _ = app.update(Message::Tick(app.started + Duration::from_secs(7)));
    assert!(!app.banners.active());
    assert_eq!(app.banners.items.len(), 1, "the entry stays in the list");
}

#[test]
fn nothing_banners_while_a_game_is_played() {
    let mut app = App {
        playing: true,
        ..App::default()
    };
    app.notify("Half-Life is ready", Severity::Info, None);
    assert!(app.banners.visible().is_empty());
}

#[test]
fn fullscreen_toggles_and_the_size_button_leaves_it_first() {
    let mut app = App::default();
    let _ = app.update(Message::Chrome(Chrome::Fullscreen));
    assert!(app.window_state.fullscreen);
    let _ = app.update(Message::Chrome(Chrome::ToggleMaximize));
    assert!(!app.window_state.fullscreen);
    let _ = app.update(Message::Maximized(true));
    assert!(!app.window_state.resizable());
}

#[test]
fn switching_input_never_changes_layout_sizes() {
    // The footer's hints follow the input, as in the web app; its height never does,
    // and nothing above it moves.
    let footer_top = crate::window::SIZE.height - tokens::FOOTER_HEIGHT;
    let boxes = |app: &App| -> Vec<iced::Rectangle> {
        crate::input::layout_boxes(app.view())
            .into_iter()
            .filter(|b| {
                b.y < footer_top || (b.y == footer_top && b.height == tokens::FOOTER_HEIGHT)
            })
            .collect()
    };
    let mut app = App::default();
    let mouse = {
        let _ = app.update(Message::Input(InputMode::Mouse));
        let _ = app.update(Message::Hover(Section::Downloads.focus_key()));
        boxes(&app)
    };
    assert!(
        mouse
            .iter()
            .any(|b| b.y == footer_top && b.height == tokens::FOOTER_HEIGHT),
        "the footer keeps its place and height"
    );
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    assert_eq!(app.focused_section(), Some(Section::Downloads));
    assert_eq!(mouse, boxes(&app));
    let _ = app.update(Message::Input(InputMode::Keyboard));
    assert_eq!(mouse, boxes(&app));
}

#[test]
fn mouse_then_pad_lands_on_the_hovered_item_else_the_last_focused() {
    let mut app = App::default();
    let _ = app.update(Message::Open(Section::Downloads));
    let _ = app.update(Message::Hover(Section::Devices.focus_key()));
    // The first press only lands focus where the pointer was; it does not move it on.
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    assert_eq!(app.focused_section(), Some(Section::Devices));
    assert_eq!(app.input.mode, InputMode::Controller);
    let _ = app.update(Message::Navigate(InputMode::Controller, "left"));
    assert_eq!(app.focused_section(), Some(Section::Downloads));

    // Back to the mouse, pointer off every item: the pad resumes on the last focused.
    let _ = app.update(Message::Input(InputMode::Mouse));
    let _ = app.update(Message::Hover(Section::Settings.focus_key()));
    let _ = app.update(Message::Unhover(Section::Settings.focus_key()));
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "left"));
    assert_eq!(app.focused_section(), Some(Section::Downloads));
    // Confirm after the mouse acts on the landed item at once.
    let _ = app.update(Message::Input(InputMode::Mouse));
    let _ = app.update(Message::Hover(Section::Library.focus_key()));
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert_eq!(app.route.section, Section::Library);
}

#[test]
fn navigation_keys_map_like_the_web_app() {
    use keyboard::key::Named;
    assert_eq!(
        key_action(&keyboard::Key::Named(Named::ArrowLeft)),
        Some("left")
    );
    assert_eq!(
        key_action(&keyboard::Key::Named(Named::Enter)),
        Some("confirm")
    );
    assert_eq!(
        key_action(&keyboard::Key::Named(Named::Escape)),
        Some("back")
    );
    assert_eq!(
        key_action(&keyboard::Key::Character("?".into())),
        Some("app-menu")
    );
    assert_eq!(key_action(&keyboard::Key::Character("a".into())), None);
}

#[test]
fn keyboard_tab_wraps_inside_the_dialog_and_back_restores_focus() {
    let mut app = App::default();
    let key = |app: &mut App, k, mods| {
        let msg = key_message(&keyboard::Key::Named(k), mods, event::Status::Ignored).unwrap();
        let _ = app.update(msg);
    };
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "app-menu"));
    use keyboard::{Modifiers, key::Named};
    key(&mut app, Named::Tab, Modifiers::SHIFT);
    assert_eq!(app.focus.focused.as_deref(), Some("dialog:close"));
    key(&mut app, Named::Tab, Modifiers::SHIFT);
    assert_eq!(app.focus.focused.as_deref(), Some("dialog:exit-mygs"));
    key(&mut app, Named::Tab, Modifiers::empty());
    assert_eq!(app.focus.focused.as_deref(), Some("dialog:close"));
    key(&mut app, Named::Tab, Modifiers::empty());
    assert_eq!(app.focus.focused.as_deref(), Some("dialog:downloads"));
    key(&mut app, Named::Escape, Modifiers::empty());
    assert_eq!(app.focused_section(), Some(Section::Library));
    assert!(app.leaving.is_some());
    let _ = app.update(Message::Tick(Instant::now() + tokens::MOTION_MICRO));
    assert!(app.leaving.is_none());
}

#[test]
fn card_keys_respect_modifiers_and_inner_controls() {
    use keyboard::{Key, Modifiers, key::Named};
    for key in [
        Key::Character("Y".into()),
        Key::Character("y".into()),
        Key::Named(Named::ContextMenu),
    ] {
        assert_eq!(key_action(&key), Some("menu"));
        assert!(key_message(&key, Modifiers::empty(), event::Status::Captured).is_none());
        for modifier in [Modifiers::CTRL, Modifiers::ALT, Modifiers::LOGO] {
            assert!(key_message(&key, modifier, event::Status::Ignored).is_none());
        }
    }
}
#[test]
fn connection_feedback_expires_without_hiding_an_offline_host() {
    let mut app = App {
        load: Load::Ready,
        ..Default::default()
    };
    for online in [true, false] {
        let _ = app.update(Message::Library(library_view::Msg::Read(
            "local".into(),
            Ok(json!({"online":online,"games":[]})),
        )));
        assert_eq!(
            app.status_line(),
            if online {
                "This host is online"
            } else {
                "This host went offline"
            }
        );
        let end = app.connection.as_ref().unwrap().2;
        let _ = app.update(Message::Tick(end));
        assert_eq!(
            app.status_line(),
            if online { "" } else { "No device online" }
        );
    }
}

#[test]
fn a_held_enter_confirms_once_and_held_arrows_go_on() {
    use iced::keyboard::{self, key::Named};
    let press = |named, repeat| {
        let key = keyboard::Key::Named(named);
        let event = keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Enter),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: None,
            repeat,
        };
        let event = iced::Event::Keyboard(event);
        keys::on_event(event, event::Status::Ignored, window::Id::unique())
    };
    assert!(press(Named::Enter, false).is_some());
    assert!(press(Named::Enter, true).is_none());
    assert!(press(Named::ArrowDown, true).is_some());
}

/// In a dialog opened with the mouse, the pointer may rest where its dangerous button comes up.
#[test]
fn a_resting_pointer_answers_no_dialog() {
    use crate::state::dialogs::Dialog;
    let uninstall = Dialog::Uninstall {
        game: "local:a".into(),
        title: "A".into(),
        size: None,
    };
    let dialogs = [uninstall, Dialog::CloseSession("local".into())];
    let open = |dialog: &Dialog| {
        let mut app = App::default();
        dialogs_view::open(&mut app, dialog.clone());
        let safe = app.focus.focused.clone();
        assert_ne!(safe.as_deref(), Some("dialog:confirm"));
        (app, safe)
    };
    for dialog in &dialogs {
        for mode in [InputMode::Keyboard, InputMode::Controller] {
            for action in ["confirm", "right"] {
                let (mut app, safe) = open(dialog);
                let _ = app.update(Message::Input(InputMode::Mouse));
                let _ = app.update(Message::Hover("dialog:confirm".into()));
                let _ = app.update(Message::Navigate(mode, action));
                assert!(!app.dialogs.busy && dialogs_view::is_open(&app));
                assert_eq!(app.focus.focused, safe, "{action}");
            }
        }
        // Without the mouse nothing takes a press more.
        let (mut app, safe) = open(dialog);
        let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
        assert_ne!(app.focus.focused, safe);
        let _ = app.update(Message::Navigate(InputMode::Controller, "left"));
        let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
        assert!(!dialogs_view::is_open(&app), "the safe answer closes it");
        // Neither does Back after the mouse.
        let (mut app, _) = open(dialog);
        let _ = app.update(Message::Input(InputMode::Mouse));
        let _ = app.update(Message::Navigate(InputMode::Keyboard, "back"));
        assert!(!dialogs_view::is_open(&app));
    }
}
