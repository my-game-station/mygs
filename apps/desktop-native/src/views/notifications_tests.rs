use super::*;
use crate::app::Section;
use crate::i18n::Language;
use crate::shell::chrome::Chrome;
use crate::state::notices::Then;
use crate::views::library::Msg as LibraryMsg;
use serde_json::{Value, json};

fn host(id: &str, kind: &str, title: &str, action: Value) -> Value {
    json!({"id": id, "kind": kind, "severity": "info", "title": title, "body": "",
               "action": action, "updated": 1, "count": 1, "resolved": false, "presented": false})
}

/// An app whose host held back these notifications; the poll's reply delivered them.
fn app_with(rows: Vec<Value>) -> App {
    let mut app = App::default();
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"view": "grid", "favorites": [], "hidden": []},
        "profiles": [],
        "localAvailable": true,
    }))));
    let _ = app.update(Message::Library(LibraryMsg::Read(
            "local".into(),
            Ok(json!({"online": true, "games": [
                {"id": "steam:620", "title": "Portal 2", "source": "steam", "source_id": "620", "installed": true},
            ]})),
        )));
    let _ = app.update(Message::Notifications(Msg::Poll));
    let _ = app.update(Message::Notifications(Msg::Reply(
        Then::Pending,
        Ok(json!({ "notifications": rows })),
    )));
    app
}

fn sample() -> App {
    app_with(vec![
        host("e1", "event", "Older", Value::Null),
        host(
            "g",
            "event",
            "Ready",
            json!({"kind": "open_game", "target": "steam:620"}),
        ),
        host(
            "n",
            "needs_owner",
            "Join request",
            json!({"kind": "group_join",
                "target": "0123456789abcdef0123456789abcdef"}),
        ),
    ])
}

#[test]
fn desktop_click_runs_the_items_action_after_the_current_read() {
    let mut app = sample();
    let _ = app.update(Message::Forwarded(mygs_bridge::cli::Command::Notification(
        "g".into(),
    )));
    let _=app.update(Message::Notifications(Msg::Reply(Then::Requested(app.notices.request_generation),Ok(json!({"notifications":[host("g","event","Ready",json!({"kind":"open_game","target":"steam:620"}))]})))));
    assert_eq!(app.route.selected.as_deref(), Some("local:steam:620"));
    assert!(!open(&app));
    assert!(app.notification.is_none());
}

#[test]
fn forwarded_notification_focuses_its_host_row_after_the_list_arrives() {
    let mut app = app_with(vec![]);
    let _ = app.update(Message::Forwarded(mygs_bridge::cli::Command::Notification(
        "e1".into(),
    )));
    let _ = app.update(Message::Notifications(Msg::Reply(
        Then::Requested(app.notices.request_generation),
        Err(json!({})),
    )));
    let failed = app.notices.request_generation;
    let _ = app.update(Message::Notifications(Msg::Poll));
    assert_eq!(app.notices.requested_list, Some(failed));
    for stale in [Then::Listed, Then::Requested(failed - 1)] {
        let _ = app.update(Message::Notifications(Msg::Reply(
            stale,
            Ok(json!({"notifications":[]})),
        )));
    }
    assert_eq!(app.notification.as_deref(), Some("e1"));
    let _ = app.update(Message::Notifications(Msg::Reply(
        Then::Requested(app.notices.request_generation),
        Ok(json!({"notifications":[host("e1","event","Clicked",Value::Null)]})),
    )));
    assert_eq!(app.focus.focused.as_deref(), Some("notif:host-e1:0"));
    assert!(app.notification.is_none());
}

#[tokio::test(start_paused = true)]
async fn five_second_polls_do_not_starve_six_second_notification_lists() {
    let mut app = app_with(vec![]);
    let _ = app.update(Message::Forwarded(mygs_bridge::cli::Command::Notification(
        "slow".into(),
    )));
    let click = app.notices.request_generation;
    for second in 1..=16 {
        tokio::time::advance(Duration::from_secs(1)).await;
        if second % 5 == 0 {
            let poll = update(&mut app, Msg::Poll);
            assert_eq!(
                poll.units(),
                if second == 10 { 2 } else { 1 },
                "only retry after failure"
            );
            let _ = update(
                &mut app,
                Msg::Reply(Then::Pending, Ok(json!({"notifications":[]}))),
            );
            assert_eq!(app.notices.requested_list, Some(click));
        }
        if second == 6 {
            let _ = app.update(Message::Notifications(Msg::Reply(
                Then::Requested(click),
                Err(json!({})),
            )));
        }
    }
    let _ = app.update(Message::Notifications(Msg::Reply(
        Then::Requested(click),
        Ok(json!({"notifications":[host("slow","event","Clicked",Value::Null)]})),
    )));
    assert_eq!(app.focus.focused.as_deref(), Some("notif:host-slow:0"));
    assert!(app.notification.is_none());
}

#[test]
fn current_list_can_confirm_a_requested_notification_is_absent() {
    let mut app = app_with(vec![]);
    let _ = app.update(Message::Forwarded(mygs_bridge::cli::Command::Notification(
        "gone".into(),
    )));
    let _ = app.update(Message::Notifications(Msg::Reply(
        Then::Requested(app.notices.request_generation),
        Ok(json!({"notifications":[]})),
    )));
    assert!(app.notification.is_none());
}

#[test]
fn host_notifications_banner_and_the_bell_counts_what_needs_you() {
    let app = sample();
    assert_eq!(app.needs_you, 1);
    assert_eq!(app.banners.visible().len(), 3);
}

#[test]
fn the_bell_opens_the_panel_over_the_page_and_back_returns_focus() {
    let mut app = sample();
    let _ = app.update(Message::Chrome(Chrome::Notifications));
    assert_eq!(app.route.modal, MODAL);
    assert!(
        app.banners.visible().is_empty(),
        "banners leave when the list opens"
    );
    assert!(overlay(&app).is_some());
    // The request to join first, on its Open.
    assert_eq!(app.focus.focused.as_deref(), Some("notif:host-n:1"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert!(app.route.modal.is_empty());
    assert!(app.notices.leaving);
    let _ = app.update(Message::Notifications(Msg::Left(
        app.notices.panel_generation,
    )));
    assert!(overlay(&app).is_none());
    // The pad's Select toggles it too.
    let _ = app.update(Message::Navigate(InputMode::Controller, "notifications"));
    assert_eq!(app.route.modal, MODAL);
    let _ = app.update(Message::Navigate(InputMode::Controller, "notifications"));
    assert!(app.route.modal.is_empty());
}

#[test]
fn the_pad_walks_items_and_their_controls_and_up_from_the_top_is_clear_all() {
    let mut app = sample();
    let _ = app.update(Message::Navigate(InputMode::Controller, "notifications"));
    let walk = |app: &mut App, action| {
        let _ = app.update(Message::Navigate(InputMode::Controller, action));
        app.focus.focused.clone().unwrap_or_default()
    };
    assert_eq!(app.focus.focused.as_deref(), Some("notif:host-n:1"), "Open");
    assert_eq!(
        walk(&mut app, "right"),
        "notif:host-n:1",
        "needs-you has no Dismiss"
    );
    assert_eq!(
        walk(&mut app, "down"),
        "notif:host-g:1",
        "the column is kept"
    );
    assert_eq!(walk(&mut app, "right"), "notif:host-g:2");
    assert_eq!(walk(&mut app, "down"), "notif:host-e1:2");
    assert_eq!(
        walk(&mut app, "down"),
        "notif:host-e1:2",
        "the last item stays"
    );
    assert_eq!(walk(&mut app, "up"), "notif:host-g:2");
    assert_eq!(walk(&mut app, "up"), "notif:host-n:1");
    assert_eq!(walk(&mut app, "up"), CLEAR);
    assert_eq!(
        app.route.section,
        Section::Library,
        "the page behind never moves"
    );
}

#[test]
fn dismiss_keeps_focus_in_the_list_and_clear_all_keeps_needs_you() {
    let mut app = sample();
    let _ = app.update(Message::Navigate(InputMode::Controller, "notifications"));
    let _ = app.update(Message::Notifications(Msg::Press("notif:host-g:2".into())));
    assert!(app.banners.items.iter().all(|t| t.id != "host-g"));
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("notif:host-e1:0"),
        "the next item"
    );
    let _ = app.update(Message::Notifications(Msg::Press("notif:host-e1:2".into())));
    assert_eq!(
        app.focus.focused.as_deref(),
        Some("notif:host-n:0"),
        "else the previous"
    );
    let mut app = sample();
    let _ = app.update(Message::Navigate(InputMode::Controller, "notifications"));
    let _ = app.update(Message::Notifications(Msg::Press(CLEAR.into())));
    assert_eq!(app.banners.items.len(), 1);
    assert_eq!(app.needs_you, 1);
}

#[test]
fn an_item_s_action_closes_the_panel_and_opens_its_game() {
    let mut app = sample();
    let _ = app.update(Message::Navigate(InputMode::Controller, "notifications"));
    let _ = app.update(Message::Notifications(Msg::Press("notif:host-g:0".into())));
    assert!(app.route.modal.is_empty());
    assert_eq!(app.route.selected.as_deref(), Some("local:steam:620"));
    assert!(
        app.banners.items.iter().all(|t| t.id != "host-g"),
        "an event's action dismisses it"
    );
    // A join request stays on this page, asks for its numbers and stays until resolved.
    let _ = app.update(Message::Navigate(InputMode::Controller, "notifications"));
    let _ = app.update(Message::Notifications(Msg::Press("notif:host-n:1".into())));
    assert_eq!(app.route.section, Section::Library);
    assert_eq!(app.needs_you, 1);
}

#[test]
fn a_banner_without_an_action_opens_the_list_and_one_with_an_action_takes_it() {
    let mut app = sample();
    let _ = app.update(Message::BannerOpen("host-e1".into()));
    assert_eq!(app.route.modal, MODAL);
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    let _ = app.update(Message::BannerAct("host-g".into(), 0));
    assert_eq!(app.route.selected.as_deref(), Some("local:steam:620"));
}

#[test]
fn the_empty_list_says_all_caught_up_and_offers_no_clear() {
    let mut app = app_with(vec![]);
    let _ = app.update(Message::Navigate(InputMode::Controller, "notifications"));
    assert!(rows(&app).is_empty());
    assert!(!has_clear(&app));
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    assert_eq!(app.route.modal, MODAL);
}

/// The app's picture and where a control is in it.
fn picture(app: &App, key: &str) -> (image::RgbaImage, iced::Rectangle) {
    let mut stage = crate::test_support::Stage::new(app.window_size);
    let place = stage.find(app.view_with_accessibility(true), key).unwrap();
    let nowhere = iced::mouse::Cursor::Unavailable;
    let view = app.view_with_accessibility(true);
    let shot = stage.frame(view, &[0., 6000.], None, nowhere, &mut []);
    (shot.0, place)
}

/// Enough notifications to scroll, and one that needs you before them.
fn long_list() -> App {
    let mut rows = vec![host("n", "needs_owner", "Sign in", Value::Null)];
    rows.extend((0..20).map(|i| host(&format!("e{i}"), "event", "Saved", Value::Null)));
    let mut app = app_with(rows);
    let _ = app.update(Message::Navigate(InputMode::Controller, "notifications"));
    app
}

#[test]
fn a_focused_card_in_a_long_list_keeps_its_sides_its_tint_and_the_headers_edges() {
    for language in [Language::En, Language::Ar] {
        let mut app = long_list();
        app.language = language;
        let key = "notif:host-n:0";
        assert_eq!(app.focus.focused.as_deref(), Some(key));
        let (lit, card) = picture(&app, key);
        let _ = app.update(Message::Input(InputMode::Mouse));
        let (plain, _) = picture(&app, key);
        assert_eq!(card.width, tokens::NOTIFICATION_PANEL_WIDTH);
        let edge = match language {
            Language::En => card.x,
            Language::Ar => app.window_size.width - card.x - card.width,
        };
        assert_eq!(edge, tokens::SPACE_3, "{language:?}");
        let y = card.center_y() as u32;
        for x in [card.x + 6., card.x + card.width - 6.].map(|x| x as u32) {
            let (lit, plain) = (lit.get_pixel(x, y), plain.get_pixel(x, y));
            assert_ne!(lit, plain, "{language:?}: no tint at {x}");
        }
    }
}

#[test]
fn dismiss_is_in_the_corner_of_its_card() {
    let mut rows = vec![host(
        "a",
        "event",
        "Alone",
        json!({"kind": "open_game", "target": "g"}),
    )];
    rows.extend(["b", "c"].map(|id| host(id, "event", "In a stack", Value::Null)));
    for language in [Language::En, Language::Ar] {
        let mut app = app_with(rows.clone());
        app.language = language;
        let _ = app.update(Message::Navigate(InputMode::Controller, "notifications"));
        let mut stage = crate::test_support::Stage::new(app.window_size);
        let mut place = |key| {
            let view = app.view_with_accessibility(true);
            stage.find(view, key).unwrap()
        };
        let first = place("notif:host-a:2");
        for key in ["notif:host-b:2", "notif:host-c:2"] {
            assert_eq!(place(key).x, first.x, "{language:?} {key}");
        }
    }
}

#[test]
fn a_long_notification_ends_after_two_lines_each() {
    let long = "The Extraordinarily Long Voyage of Captain Marigold and the Seventeen Lighthouses";
    let mut row = host("e", "event", long, Value::Null);
    row["body"] = json!([long; 4].join(". "));
    row["count"] = json!(3);
    let mut app = app_with(vec![row]);
    let _ = app.update(Message::Navigate(InputMode::Controller, "notifications"));
    let words = crate::test_support::texts(overlay(&app).unwrap());
    let cut: Vec<_> = words.iter().filter(|w| w.ends_with('\u{2026}')).collect();
    assert_eq!(cut.len(), 2, "{words:?}");
    assert!(
        cut.iter()
            .all(|w| w.starts_with("The Extra") && w.len() > 40)
    );
    let mut stage = crate::test_support::Stage::new(app.window_size);
    let view = app.view_with_accessibility(true);
    let card = stage.find(view, "notif:host-e:0").unwrap();
    // The padding, the kind and time, the title and the detail with the gaps between them.
    let lines = tokens::TYPE_16 + 2. * tokens::TYPE_20 + 2. * tokens::BUTTON_ICON;
    let most = 2. * (tokens::TYPE_14 + tokens::LINE) + lines + 2. * tokens::SEGMENT_GAP;
    assert!(card.height <= most, "{} of {most}", card.height);
}

#[test]
fn every_notification_of_a_long_list_is_in_view_while_it_has_focus() {
    let footer = tokens::FOOTER_HEIGHT;
    for size in [crate::window::SIZE, iced::Size::new(800., 560.)] {
        let mut app = long_list();
        app.window_size = size;
        let mut stage = crate::test_support::Stage::new(size);
        let mut seen = std::collections::HashSet::new();
        let mut walk = |app: &mut App, action| {
            loop {
                let key = app.focus.focused.clone().unwrap();
                let view = app.view_with_accessibility(true);
                let place = stage.find(view, &key).expect("drawn");
                let header = stage
                    .find(app.view_with_accessibility(true), CLEAR)
                    .unwrap();
                assert!(
                    place.y >= header.y + header.height,
                    "{size:?} {key}: {place:?}"
                );
                let end = size.height - footer + 0.5;
                assert!(place.y + place.height <= end, "{size:?} {key}: {place:?}");
                seen.insert(key.clone());
                let _ = app.update(Message::Navigate(InputMode::Controller, action));
                if app
                    .focus
                    .focused
                    .as_deref()
                    .is_some_and(|k| k == key || k == CLEAR)
                {
                    break;
                }
            }
        };
        walk(&mut app, "down");
        walk(&mut app, "up");
        assert_eq!(seen.len(), app.banners.items.len(), "{size:?}");
    }
}

/// A question with two answers, as its toast and its card show it.
fn question(id: &str) -> Toast {
    let ask = ("local".to_owned(), id.to_owned());
    let answers = [("deny", "Deny"), ("allow", "Allow")];
    Toast {
        about: None,
        id: crate::state::asks::toast_id(&ask),
        message: id.to_owned(),
        kind: Kind::NeedsOwner,
        severity: Severity::Info,
        count: 1,
        action: Some(Action::Ask(crate::state::asks::Card {
            id: ask,
            title: id.to_owned(),
            body: None,
            game: None,
            answers: answers.map(|(id, label)| (id.into(), label.into())).into(),
        })),
        time: 0.,
        host_id: None,
    }
}

/// What draws the questions: the list, or the toasts.
fn drawn(app: &App, listed: bool) -> Element<'_, Message> {
    if listed {
        overlay(app).unwrap()
    } else {
        crate::shell::banners::view(app)
    }
}

#[test]
fn a_press_on_an_answer_never_answers_the_question_that_took_its_place() {
    let answered = |sent: Vec<Message>| {
        sent.into_iter().any(|m| {
            matches!(
                m,
                Message::BannerAct(..) | Message::Notifications(Msg::Press(_))
            )
        })
    };
    // Each letter is a question. When the button is let go there is one more, or one instead of
    // another, or both; unchanged, the press counts.
    for (before, after) in [("a", "a"), ("a", "ba"), ("a", "b"), ("ac", "ba")] {
        for listed in [true, false] {
            let app = |ids: &str| {
                let mut app = app_with(vec![]);
                if listed {
                    let _ = app.update(Message::Navigate(InputMode::Controller, "notifications"));
                }
                app.banners.items = ids.chars().map(|id| question(&id.to_string())).collect();
                if !listed {
                    let now = app.now();
                    for id in ids.chars().rev() {
                        let id = question(&id.to_string()).id;
                        app.banners.present(&id, now, false);
                    }
                }
                app
            };
            let (old, new) = (app(before), app(after));
            let mut stage = crate::test_support::Stage::new(crate::window::SIZE);
            let boxes = crate::input::layout_boxes(drawn(&old, listed));
            let mut buttons = boxes.iter().rev();
            let allow = buttons.find(|b| b.height == tokens::TEXT_ACTION_HEIGHT);
            let at = allow.unwrap().center();
            assert!(!answered(stage.mouse(drawn(&old, listed), true, at)));
            let sent = answered(stage.mouse(drawn(&new, listed), false, at));
            assert_eq!(sent, before == after, "{before} to {after}, {listed}");
        }
    }
}

#[test]
fn a_long_list_ends_above_the_footer() {
    let mut app = long_list();
    let first = key(&app.banners.items[0], 0);
    let (open, _) = picture(&app, &first);
    app.banners.items.truncate(1);
    let (short, _) = picture(&app, &first);
    let bottom = (app.window_size.height - tokens::FOOTER_HEIGHT / 2.) as u32;
    // The software renderer lets the shadow of the last card out of the list, which darkens what
    // is there; a card would show at once, it is twice as bright.
    for x in (20..400).step_by(20) {
        let (open, short) = (open.get_pixel(x, bottom).0, short.get_pixel(x, bottom).0);
        let clear = open.iter().zip(short).all(|(a, b)| a.saturating_sub(b) < 8);
        assert!(clear, "{x}: {open:?}, {short:?}");
    }
}

#[test]
fn switching_input_never_changes_the_panel_layout() {
    let mut app = sample();
    let _ = app.update(Message::Navigate(InputMode::Controller, "notifications"));
    let boxes = |app: &App| crate::input::layout_boxes(overlay(app).expect("open"));
    let _ = app.update(Message::Input(InputMode::Mouse));
    let _ = app.update(Message::Hover("notif:host-g:0".into()));
    let mouse = boxes(&app);
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    assert_eq!(mouse, boxes(&app));
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "right"));
    assert_eq!(mouse, boxes(&app));
}

#[test]
fn tab_stays_inside_the_panel_and_a_release_alone_cannot_close_it() {
    let mut app = sample();
    let _ = app.update(Message::Chrome(Chrome::Notifications));
    for key in [
        "notif:host-g:0",
        "notif:host-g:1",
        "notif:host-g:2",
        "notif:host-e1:0",
        "notif:host-e1:2",
        CLEAR,
        "notif:host-n:0",
        "notif:host-n:1",
    ] {
        let _ = app.update(Message::Navigate(InputMode::Keyboard, "tab"));
        assert_eq!(app.focus.focused.as_deref(), Some(key));
    }
    let _ = app.update(Message::Notifications(Msg::Outside(false)));
    assert!(open(&app));
    let _ = app.update(Message::Notifications(Msg::Outside(true)));
    let _ = app.update(Message::Notifications(Msg::Outside(false)));
    assert!(!open(&app));
    let generation = app.notices.panel_generation;
    let _ = app.update(Message::Chrome(Chrome::Notifications));
    let _ = app.update(Message::Notifications(Msg::Left(generation)));
    assert!(open(&app) && !app.notices.leaving);
}

/// The bridge's activity watch alone tells the host that this device plays.
#[test]
fn the_activity_turn_only_reads_the_notifications() {
    let poll = sample().update(Message::Notifications(Msg::Poll)).units();
    let turn = Message::Notifications(Msg::Activity(0, None, Some(false)));
    assert_eq!(sample().update(turn).units(), poll);
}

#[test]
fn status_changes_suppress_banners_until_both_sessions_end() {
    use crate::state::game_page::Then as Game;
    use crate::views::game::Msg::Reply;
    let mut app = sample();
    let old = app.notices.activity_revision;
    let _ = app.update(Message::Game(Reply(
        Game::HostStatus,
        Ok(json!({"local_game_running":true})),
    )));
    let _ = app.update(Message::Notifications(Msg::Activity(
        old,
        Some(json!({"local_game_running":false})),
        Some(false),
    )));
    assert!(app.playing);
    app.notify("Waiting", Severity::Warning, None);
    assert!(app.banners.visible().is_empty());
    let remote = crate::state::titles::Game {
        id: "fixture".into(),
        host_id: "den".into(),
        title: "Fixture".into(),
        source: "steam".into(),
        online: true,
        raw: json!({"id":"fixture"}),
    };
    let start = app.game.play(&remote, json!({}), &[], None, None).remove(0);
    app.game.reply(start.then, Ok(json!({"phase":"preparing"})));
    let poll = app.game.poll().unwrap().then;
    let _ = app.update(Message::Game(Reply(
        poll.clone(),
        Ok(json!({"running":true,"phase":"accepted"})),
    )));
    let _ = app.update(Message::Game(Reply(
        Game::HostStatus,
        Ok(json!({"local_game_running":false})),
    )));
    assert!(app.playing);
    let _ = app.update(Message::Game(Reply(
        Game::ReceiverStatus(0),
        Ok(json!({"running":false,"phase":"stopped"})),
    )));
    assert!(app.playing, "an earlier launch cannot enable banners");
    let _ = app.update(Message::Game(Reply(
        poll,
        Ok(json!({"running":false,"phase":"stopped"})),
    )));
    assert!(!app.playing);
    assert!(app.banners.items.iter().any(|n| n.message == "Waiting"));
}

/// The host names a game by its store's id; the library knows it by another.
#[test]
fn a_notification_shows_its_game_whichever_way_it_is_named() {
    let ready = json!({"kind": "open_game", "target": "steam:4315530"});
    let mut app = app_with(vec![host("r", "event", "Ready", ready)]);
    let store = json!({"source": "steam", "source_id": "4315530"});
    let game = crate::state::titles::tests::game("aab3", "local", store);
    let key = game.key();
    *app.library.games = vec![game];
    let found = |app: &App| game_of(app, &app.banners.items[0]).map(Game::key);
    assert_eq!(found(&app), Some(key.clone()));
    // A notice without an action says it itself, and still does after a restart.
    let id = app.banners.items[0].id.clone();
    app.banners.items[0].action = None;
    assert_eq!(found(&app), None);
    app.banners.about(&id, About::Game(key.clone()));
    assert_eq!(found(&app), Some(key));
    assert_eq!(notices::icon_name(&app.banners.items[0]), "gamepad-2");
}

#[test]
fn streams_and_extensions_have_their_own_sign() {
    let mut stream = host("s", "event", "Stream ended", Value::Null);
    stream["key"] = "stream.ended".into();
    let mut update = host("u", "event", "KytyPS5 is available", Value::Null);
    update["key"] = "extension-update:kytyps5".into();
    let app = app_with(vec![stream, update]);
    let of = |id: &str| {
        app.banners
            .items
            .iter()
            .find(|t| t.id == format!("host-{id}"))
            .unwrap()
    };
    assert_eq!(notices::icon_name(of("s")), "monitor-smartphone");
    assert_eq!(notices::icon_name(of("u")), "package");
    assert_eq!(extension_of(of("u")), Some("kytyps5"));
}
