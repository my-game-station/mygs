use super::*;
use crate::input::InputMode;
use crate::test_support::texts;
use crate::views::settings as prefs;

fn started(settings: Value) -> App {
    let mut app = App::default();
    let boot = json!({"settings": settings, "profiles": [], "localAvailable": true});
    let _ = app.update(Message::Bootstrapped(Ok(boot)));
    app.input.mode = InputMode::Controller;
    app
}
fn send(app: &mut App, msg: Msg) -> Task<Message> {
    app.update(Message::AppUpdate(msg))
}
fn with_update(in_place: bool) -> App {
    let mut app = started(json!({}));
    let reply = json!({"version": "99.0.0", "page": "https://p", "inPlace": in_place});
    let _ = send(&mut app, Msg::Checked(Ok(reply)));
    app
}
fn press(app: &mut App) {
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
}

#[test]
fn it_looks_only_after_the_start_and_never_in_play_or_when_switched_off() {
    let mut app = App::default();
    let _ = send(&mut app, Msg::Due);
    assert!(!app.update.checking && !app.update_looked, "not started");
    let mut app = started(json!({}));
    assert!(!app.update.checking, "the start itself does not look");
    let _ = app.update(Message::WindowFocused(true));
    assert!(!app.update.checking, "nor does the first focus");
    app.playing = true;
    let _ = send(&mut app, Msg::Due);
    assert!(!app.update.checking && app.update_looked);
    app.playing = false;
    let _ = app.update(Message::WindowFocused(true));
    assert!(app.update.checking, "back at the front");
    let mut app = started(json!({"updateCheck": false}));
    let _ = send(&mut app, Msg::Due);
    assert!(!app.update.checking);
}

#[test]
fn a_find_is_told_once_and_after_the_game() {
    let mut app = started(json!({}));
    app.playing = true;
    let reply = json!({"version": "99.0.0", "page": "https://p", "inPlace": true});
    let _ = send(&mut app, Msg::Checked(Ok(reply)));
    assert!(app.banners.items.is_empty());
    app.playing = false;
    for _ in 0..3 {
        let _ = send(&mut app, Msg::Due);
    }
    let [toast] = &app.banners.items[..] else {
        panic!("{:?}", app.banners.items)
    };
    assert_eq!(toast.message, "MyGS 99.0.0 is available");
    assert_eq!(toast.count, 1);
    // Its action starts the update and shows it.
    let id = toast.id.clone();
    let _ = app.update(Message::BannerAct(id, 0));
    assert_eq!(app.route.section, Section::Downloads);
    assert_eq!(app.update.step, Step::Downloading(None));
}

#[test]
fn downloads_opens_on_the_update_and_keeps_the_focus_through_it() {
    let mut app = with_update(true);
    let _ = app.update(Message::Open(Section::Downloads));
    app.input.mode = InputMode::Controller;
    let listed = crate::state::downloads::Then::Listed("local".into());
    let none = Ok(json!({"jobs": [], "summary": {}}));
    let reply = crate::views::downloads::Msg::Reply(listed, none);
    let _ = app.update(Message::Downloads(reply));
    let key = "downloads:update";
    assert_eq!(app.focus.focused.as_deref(), Some(key));
    let shows = |app: &App, words: &str| texts(app.view()).iter().any(|w| w == words);
    assert!(shows(&app, "MyGS 99.0.0 is available") && shows(&app, "No downloads"));
    press(&mut app);
    let _ = send(
        &mut app,
        Msg::Progress(Ok(json!({"step": "download", "percent": 42}))),
    );
    assert!(shows(&app, "Downloading 42%") && !shows(&app, "Update now"));
    assert_eq!(
        app.focus.focused.as_deref(),
        Some(key),
        "it waits on the card"
    );
    press(&mut app);
    assert_eq!(
        app.update.step,
        Step::Downloading(Some(42)),
        "one at a time"
    );
    let _ = send(&mut app, Msg::Installed(Err(json!("update-not-allowed"))));
    assert!(shows(&app, "The update was not allowed") && shows(&app, "Release page"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    assert_eq!(app.focus.focused.as_deref(), Some("downloads:update-page"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "left"));
    press(&mut app);
    let _ = send(&mut app, Msg::Installed(Ok(json!({"ok": true}))));
    assert!(shows(&app, "Restart to finish"));
    app.playing = true;
    press(&mut app);
    assert!(shows(&app, "A game is running"));
    app.playing = false;
    press(&mut app);
    assert_eq!(app.update.step, Step::Restarting);
    let _ = send(&mut app, Msg::Restarted(Err(json!("update-downloads-run"))));
    assert!(shows(&app, "Downloads are running"));
    press(&mut app);
    // The restart did not come about: MyGS is raised instead of started.
    let _ = app.update(Message::Forwarded(mygs_bridge::cli::Command::Raise));
    assert_eq!(app.update.step, Step::Restart(None));
    assert_eq!(app.focus.focused.as_deref(), Some(key));
}

#[test]
fn the_tab_counts_the_update_in() {
    let mut app = with_update(true);
    app.downloads_active = 2;
    assert!(texts(app.view()).iter().any(|w| w == "3"));
}

#[test]
fn the_card_is_drawn_where_the_pad_looks_in_every_window() {
    let failed = Step::Failed("update-not-allowed".into());
    let steps = [Step::Idle, Step::Downloading(Some(42)), failed];
    for (width, step) in [800., 1280.]
        .into_iter()
        .flat_map(|w| steps.clone().map(|s| (w, s)))
    {
        let mut app = with_update(true);
        app.window_size = iced::Size::new(width, 560.);
        app.update.step = step;
        let _ = app.update(Message::Open(Section::Downloads));
        let mut stage = crate::test_support::Stage::new(app.window_size);
        for (key, rect) in crate::views::downloads::layout(&app) {
            let drawn = stage.find(app.view_with_accessibility(true), &key).unwrap();
            let near = |a: f32, b: f32| (a - b).abs() < 1.5;
            let same = near(drawn.x, rect.left) && near(drawn.y, rect.top);
            assert!(same, "{key} at {width}: {drawn:?} {rect:?}");
        }
    }
}

#[test]
fn about_shares_the_state_and_its_button_is_in_reach() {
    let mut app = started(json!({}));
    app.window_size = iced::Size::new(1280., 820.);
    let _ = app.update(Message::Open(Section::Settings));
    app.input.mode = InputMode::Controller;
    let _ = prefs::choose(&mut app, "About");
    let _ = app.update(Message::Navigate(InputMode::Controller, "right"));
    assert_eq!(app.focus.focused.as_deref(), Some("settings:about:update"));
    let shows = |app: &App, words: &str| texts(app.view()).iter().any(|w| w == words);
    assert!(shows(&app, "Check for updates"));
    press(&mut app);
    assert!(app.update.checking && shows(&app, "Checking"));
    let _ = send(&mut app, Msg::Checked(Ok(json!({}))));
    assert!(shows(&app, "Up to date"));
    press(&mut app);
    let _ = send(&mut app, Msg::Checked(Err(json!("offline"))));
    assert!(shows(&app, "Could not check for updates"));
    press(&mut app);
    let reply = json!({"version": "99.0.0", "page": "https://p", "inPlace": true});
    let _ = send(&mut app, Msg::Checked(Ok(reply)));
    assert!(shows(&app, "Update to 99.0.0"));
    press(&mut app);
    assert_eq!(app.update.step, Step::Downloading(None));
    let mut stage = crate::test_support::Stage::new(app.window_size);
    let key = "settings:about:update";
    let drawn = stage.find(app.view_with_accessibility(true), key).unwrap();
    let items = app.items().0;
    let rect = items.iter().find(|i| i.key == key).unwrap().rect;
    let near = |a: f32, b: f32| (a - b).abs() < 4.;
    assert!(
        near(drawn.x, rect.left) && near(drawn.y, rect.top),
        "{drawn:?} {rect:?}"
    );
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    let below = app.focus.focused.as_deref().unwrap();
    assert!(
        below.starts_with("settings:about:") && below != key,
        "{below}"
    );
}

#[test]
fn an_install_it_does_not_know_opens_the_page_and_stays_where_it_is() {
    let mut app = with_update(false);
    let id = app.banners.items[0].id.clone();
    let _ = app.update(Message::BannerAct(id, 0));
    assert_eq!(app.route.section, Section::Library);
    assert_eq!(app.update.step, Step::Idle);
}
