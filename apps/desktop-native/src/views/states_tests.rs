//! What a game's page, the Shelf, the menus and the panel say and offer while the game is
//! downloading, starting, being uninstalled or cannot start, and where the pad's focus goes
//! when the control it was on is replaced.
use super::{devices, downloads, game, library};
use crate::app::{App, Message};
use crate::input::InputMode;
use crate::shell::footer;
use crate::state::downloads::Then as Jobs;
use crate::state::game_page::Then;
use crate::test_support::{Stage, cover, texts};
use crate::ui::cover::Art;
use game::Msg;
use iced::{Rectangle, mouse};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const KEY: &str = "local:g";

fn pad(app: &mut App, action: &'static str) {
    let _ = app.update(Message::Pad(action, "xbox"));
}
fn reply(app: &mut App, then: Then, value: Value) {
    let _ = app.update(Message::Game(Msg::Reply(then, Ok(value))));
}
fn read(app: &mut App, online: bool, games: Value) {
    let games = Ok(json!({"online": online, "games": games}));
    let _ = app.update(Message::Library(library::Msg::Read("local".into(), games)));
}
/// One game from Steam, as `over` changes it.
fn one(over: Value) -> Value {
    let mut game = json!({"id": "g", "title": "Portal", "source": "steam", "source_id": "10",
        "installed": true, "launch_ready": true});
    for (key, value) in over.as_object().unwrap() {
        game[key] = value.clone();
    }
    json!([game])
}
/// The Library with that game in it, as a grid or as the Shelf, under the pad.
fn shelf(view: &str, over: Value) -> App {
    let mut app = App::default();
    let settings = json!({"view": view, "favorites": [], "hidden": [], "sounds": false});
    let started = json!({"settings": settings, "profiles": [], "localAvailable": true});
    let _ = app.update(Message::Bootstrapped(Ok(started)));
    let supported = json!([
        "download",
        "update",
        "verify",
        "repair",
        "import",
        "uninstall"
    ]);
    app.game.stores = vec![
        json!({"source": "steam", "capabilities": {"supported": supported},
        "identity": {"id": "steam", "name": "Steam"}}),
    ];
    app.game.stores_loaded = true;
    read(&mut app, true, one(over));
    let _ = app.update(Message::Input(InputMode::Controller));
    app.input.mode = InputMode::Controller;
    library::restore_focus(&mut app);
    app
}
fn page(over: Value) -> App {
    let mut app = shelf("grid", over);
    let _ = app.update(Message::Library(library::Msg::Open(KEY.into())));
    app
}
fn job(app: &mut App, kind: &str, state: &str) {
    let job = json!({"id": "a", "kind": kind, "store": "steam", "game_id": "steam:10",
        "updated": 1, "order": 1, "phase": {"state": state}, "status": "", "payload": {},
        "progress": {"fraction": 0.62, "done": 62, "total": 100}});
    let list = Ok(json!({"jobs": [job], "summary": {"active": 1}}));
    let listed = downloads::Msg::Reply(Jobs::Listed("local".into()), list);
    let _ = app.update(Message::Downloads(listed));
}
fn focused(app: &App) -> &str {
    let key = app.focus.focused.as_deref().unwrap_or("nothing");
    let (items, _) = app.items();
    assert!(items.iter().any(|i| i.key == key), "on {key}, out of reach");
    key
}
fn has(app: &App, key: &str) -> bool {
    app.items().0.iter().any(|i| i.key == key)
}
fn count(app: &App, words: &str) -> usize {
    texts(app.view()).iter().filter(|w| *w == words).count()
}
fn says(app: &App, words: &str) -> bool {
    count(app, words) > 0
}

#[test]
fn focus_goes_to_what_took_the_place_of_a_button_that_went() {
    let mut app = page(json!({"installed": false}));
    assert_eq!(focused(&app), "game:download");
    job(&mut app, "download", "running");
    assert_eq!(focused(&app), "job:local:a:pause");

    let mut app = page(json!({}));
    assert_eq!(focused(&app), "game:play");
    pad(&mut app, "confirm");
    assert!(app.game.launch.is_some());
    assert_eq!(focused(&app), "game:play", "a second press cancels nothing");
    pad(&mut app, "confirm");
    assert!(app.game.launch.is_some());
    pad(&mut app, "right");
    assert_eq!(focused(&app), "game:cancel");

    let mut app = page(json!({}));
    read(&mut app, false, json!([]));
    assert_eq!(focused(&app), "game:more");
}

#[test]
fn focus_is_back_on_play_when_a_later_step_of_the_setup_cannot_be_done() {
    let mut app = page(json!({}));
    let steps = json!([{"kind": "support", "store": "steam", "label": "Set up", "size": 1},
        {"kind": "sign_in", "label": "No store named"}]);
    let check = json!({"setup": {"actionable": true, "steps": steps}});
    reply(&mut app, Then::Check("g".into()), check);
    pad(&mut app, "confirm");
    pad(&mut app, "confirm");
    assert_eq!(focused(&app), "game:more");
    let done = Ok(json!({"done": true}));
    let step = game::setup::Event::Step(app.game.setup.generation, done);
    let _ = app.update(Message::Game(Msg::Setup(step)));
    assert!(!app.game.setup.active() && says(&app, "Setup unavailable"));
    assert_eq!(focused(&app), "game:play");
}

#[test]
fn a_setup_that_ends_leaves_the_focus_where_the_person_put_it() {
    let mut app = page(json!({}));
    let steps = json!([{"kind": "support", "store": "steam", "label": "Set up", "size": 1}]);
    let check = json!({"setup": {"actionable": true, "steps": steps}});
    reply(&mut app, Then::Check("g".into()), check);
    pad(&mut app, "confirm");
    pad(&mut app, "confirm");
    pad(&mut app, "right");
    pad(&mut app, "left");
    assert_eq!(focused(&app), "game:more");
    let error = Err(json!({"code": "runtime-required", "message": "Setup failed"}));
    let step = game::setup::Event::Step(app.game.setup.generation, error);
    let _ = app.update(Message::Game(Msg::Setup(step)));
    assert_eq!(focused(&app), "game:more", "the person chose it");
    let check = json!({"setup": {"actionable": true, "steps": []}});
    reply(&mut app, Then::Check("g".into()), check);
    assert_eq!(focused(&app), "game:more");
}

#[test]
fn an_answered_launch_question_goes_back_to_play() {
    let mut app = page(json!({}));
    pad(&mut app, "confirm");
    let issue = json!({"state": "unavailable", "code": "unavailable",
        "actions": ["cloud-retry", "cloud-local"]});
    let held = Err(json!(format!("cloud-action-required:{issue}")));
    let held = Msg::Reply(Then::Launched(KEY.into()), held);
    let _ = app.update(Message::Game(held));
    assert!(
        focused(&app).starts_with("game:choice:"),
        "{}",
        focused(&app)
    );
    app.focus.focus("game:choice:cloud-retry");
    pad(&mut app, "confirm");
    assert!(app.game.launch.as_ref().unwrap().choice.is_none());
    assert_eq!(focused(&app), "game:play");
}

#[test]
fn focus_leaves_play_for_more_while_the_setup_runs_and_is_back_when_it_stops() {
    let mut app = page(json!({}));
    let steps = json!([{"kind": "support", "store": "steam", "label": "Set up", "size": 1}]);
    let check = json!({"setup": {"actionable": true, "steps": steps}});
    reply(&mut app, Then::Check("g".into()), check);
    pad(&mut app, "confirm");
    pad(&mut app, "confirm");
    assert!(app.game.setup.active());
    assert_eq!(focused(&app), "game:more", "never on Cancel by itself");
    let error = Err(json!({"code": "runtime-required", "message": "Setup failed"}));
    let step = game::setup::Event::Step(app.game.setup.generation, error);
    let _ = app.update(Message::Game(Msg::Setup(step)));
    assert_eq!(focused(&app), "game:play");
}

#[test]
fn focus_the_app_moved_away_comes_back_to_the_main_button_and_the_persons_stays() {
    for (view, main, more) in [
        ("grid", "game:play", "game:more"),
        ("shelf", "shelf-main", "shelf-more"),
    ] {
        let start = || {
            if view == "grid" {
                return page(json!({}));
            }
            let mut app = shelf(view, json!({}));
            pad(&mut app, "down");
            app
        };
        let mut app = start();
        assert_eq!(focused(&app), main);
        read(&mut app, false, json!([]));
        assert_eq!(focused(&app), more);
        read(&mut app, true, one(json!({})));
        assert_eq!(focused(&app), main);

        read(&mut app, false, json!([]));
        pad(&mut app, "right");
        pad(&mut app, "left");
        assert_eq!(focused(&app), more);
        read(&mut app, true, one(json!({})));
        assert_eq!(focused(&app), more, "the person chose it");
    }
}

#[test]
fn who_reads_on_below_more_is_not_called_back_to_play() {
    let mut app = page(json!({}));
    read(&mut app, false, json!([]));
    pad(&mut app, "down");
    assert_eq!(focused(&app), "game:more");
    read(&mut app, true, one(json!({})));
    assert_eq!(focused(&app), "game:more");
}

#[test]
fn the_app_never_puts_the_focus_on_close_game() {
    let playing = |app: &mut App| read(app, true, one(json!({"running": true})));
    let mut app = page(json!({}));
    read(&mut app, false, json!([]));
    playing(&mut app);
    assert!(has(&app, "game:close"));
    assert_eq!(focused(&app), "game:more");

    let mut app = shelf("shelf", json!({}));
    pad(&mut app, "down");
    read(&mut app, false, json!([]));
    playing(&mut app);
    assert!(says(&app, "Close game"));
    assert_eq!(focused(&app), "shelf-more");
    read(&mut app, true, one(json!({})));
    assert_eq!(focused(&app), "shelf-main", "Play again");
}

#[test]
fn a_press_right_after_the_app_moved_the_focus_does_nothing() {
    let mut app = page(json!({"installed": false}));
    let start = Instant::now();
    let at = |ms| Some(start + Duration::from_millis(ms));
    let list = |state: &str| {
        let job = json!({"id": "a", "kind": "download", "store": "steam", "updated": 1,
            "game_id": "steam:10", "order": 1, "phase": {"state": state}, "payload": {}});
        let list = Ok(json!({"jobs": [job], "summary": {"active": 1}}));
        Message::Downloads(downloads::Msg::Reply(Jobs::Listed("local".into()), list))
    };
    let _ = app.update_at(list("running"), at(0));
    assert_eq!(focused(&app), "job:local:a:pause");
    let confirm = || Message::Pad("confirm", "xbox");
    let _ = app.update_at(confirm(), at(399));
    assert_eq!(app.downloads.acting, 0, "it was meant for Download");
    let _ = app.update_at(confirm(), at(400));
    assert_eq!(app.downloads.acting, 1);
    // Where the person went, the next press counts at once.
    let _ = app.update_at(Message::Pad("right", "xbox"), at(410));
    let _ = app.update_at(Message::Pad("right", "xbox"), at(420));
    assert_eq!(focused(&app), "game:more");
    let _ = app.update_at(confirm(), at(430));
    assert!(app.panel.is_some());
}

#[test]
fn a_press_after_a_move_of_the_persons_own_counts_at_once() {
    let start = Instant::now();
    let soon = start + Duration::from_millis(100);
    let enter = || Message::Navigate(InputMode::Keyboard, "confirm");
    let mut app = shelf("grid", json!({}));
    let _ = app.update(Message::Library(library::Msg::Query("portal".into())));
    let submit = Message::Library(library::Msg::SearchSubmit);
    let _ = app.update_at(submit, Some(start));
    assert_eq!(focused(&app), "tile:local:g");
    let _ = app.update_at(enter(), Some(soon));
    assert_eq!(app.route.selected.as_deref(), Some(KEY));

    let mut app = shelf("grid", json!({}));
    app.input.mode = InputMode::Keyboard;
    app.restoring_opener = app.focus.focused.take();
    let _ = app.update_at(Message::RestoreOpener, Some(start));
    let _ = app.update_at(enter(), Some(soon));
    assert_eq!(app.route.selected.as_deref(), Some(KEY));
}

#[test]
fn up_and_down_go_between_the_lines_of_buttons_that_wrap() {
    let mut app = page(json!({}));
    let record = json!({"total_secs": 60, "status": "playing", "rating": 2});
    reply(&mut app, Then::Record(KEY.into()), record);
    job(&mut app, "cloud_upload", "needs_owner");
    app.window_size = iced::Size::new(800., 560.);
    let row = [
        "game:play",
        "job:local:a:retry",
        "job:local:a:cancel",
        "game:more",
        "game:favorite",
    ];
    let at: Vec<_> = row.iter().map(|key| place(&app, key)).collect();
    let second = at.iter().position(|b| b.y > at[0].y).expect("two lines");
    assert!(second > 0 && at[second].x == at[0].x);
    pad(&mut app, "down");
    assert_eq!(focused(&app), row[second], "the one under Play");
    pad(&mut app, "up");
    assert_eq!(focused(&app), row[0]);
    for key in &row[1..] {
        pad(&mut app, "right");
        assert_eq!(focused(&app), *key, "Right goes on in the second line");
    }
    pad(&mut app, "down");
    assert_eq!(focused(&app), "record:status", "only the last line lets go");
    app.window_size = iced::Size::new(1920., 1080.);
    let _ = place(&app, row[0]);
    app.focus.focus(row[0]);
    pad(&mut app, "down");
    assert_eq!(
        focused(&app),
        "record:status",
        "one line has nothing under it"
    );
}

#[test]
fn down_goes_on_under_the_last_control_of_a_page() {
    let mut app = page(json!({}));
    let record = json!({"total_secs": 60, "status": "playing", "rating": 2});
    reply(&mut app, Then::Record(KEY.into()), record);
    pad(&mut app, "down");
    pad(&mut app, "down");
    assert_eq!(focused(&app), "record:rating");
    let task = app.update(Message::Pad("down", "xbox"));
    assert_eq!(focused(&app), "record:rating");
    assert!(task.units() > 0, "the page stays where it is");
}

#[test]
fn a_game_being_uninstalled_offers_nothing_else() {
    let mut app = page(json!({}));
    assert!(says(&app, "Ready to play") && has(&app, "game:play"));
    job(&mut app, "uninstall", "running");
    assert_eq!(count(&app, "Uninstalling"), 1);
    assert!(!says(&app, "Ready to play") && !has(&app, "game:play"));
    assert_eq!(focused(&app), "game:more");
    let _ = app.update(Message::Game(Msg::Press("game:play".into())));
    assert!(app.game.launch.is_none(), "it started");
    pad(&mut app, "menu");
    let _ = app.update(Message::Game(Msg::Press("panel:tab:maintenance".into())));
    assert!(has(&app, "panel:act:hide"));
    for action in ["update", "verify", "repair", "import", "uninstall"] {
        assert!(!has(&app, &format!("panel:act:{action}")), "{action}");
    }
    // Its rows went while focus was on one.
    app.focus.focus("panel:act:verify");
    job(&mut app, "uninstall", "running");
    assert_eq!(focused(&app), "panel:act:hide");

    for view in ["grid", "shelf"] {
        let mut app = shelf(view, json!({}));
        job(&mut app, "uninstall", "running");
        pad(&mut app, "library-context");
        assert!(has(&app, "details") && !has(&app, "play"), "{view}");
        pad(&mut app, "back");
        assert!(!has(&app, "shelf-main") && !says(&app, "Ready to play"));
    }
}

#[test]
fn an_uninstalled_copy_is_gone_before_the_library_is_read_again() {
    let mut app = page(json!({}));
    let mut other = one(json!({"store": "steam", "install_capabilities": ["uninstall"]}));
    other[0]["installed"] = json!(true);
    app.library.profiles.push(("den".into(), "Den".into()));
    let games = Ok(json!({"online": true, "games": other}));
    let _ = app.update(Message::Library(library::Msg::Read("den".into(), games)));
    job(&mut app, "uninstall", "running");
    job(&mut app, "uninstall", "completed");
    assert!(says(&app, "Not installed") && !has(&app, "game:play"));
    assert_eq!(focused(&app), "game:download", "never on Play again");
    let copies = app.library.games.iter();
    let installed: Vec<_> = copies.map(|g| (g.host_id.clone(), g.installed())).collect();
    assert_eq!(installed.len(), 2);
    assert!(installed.contains(&("local".into(), false)));
    assert!(
        installed.contains(&("den".into(), true)),
        "another device's copy"
    );
}

#[test]
fn a_game_that_cannot_start_says_why_once_and_a_starting_one_nothing_else() {
    let missing = json!({"launch_ready": false, "readiness_reason": "local-executable-missing"});
    for app in [page(missing.clone()), shelf("shelf", missing)] {
        assert_eq!(count(&app, "Game file missing"), 1);
        assert!(!says(&app, "Ready to play"));
    }
    let mut app = page(json!({}));
    pad(&mut app, "confirm");
    let started = json!({"ok": true, "phase": "preparing", "generation": 5});
    reply(&mut app, Then::Launched(KEY.into()), started);
    let status = json!({"local_game_id": "g", "local_game_generation": 5,
        "local_game_running": true, "local_game_stage": "starting_game",
        "local_game_stages": ["checking", "starting_game", "playing"]});
    reply(&mut app, Then::HostStatus, status);
    assert!(app.game.launch.is_some());
    assert!(!says(&app, "Running, nobody watching") && !says(&app, "Ready to play"));
}

#[test]
fn the_shelf_follows_the_download_as_the_game_page_does() {
    let mut app = shelf("shelf", json!({"installed": false}));
    assert!(says(&app, "Not installed") && says(&app, "Download"));
    job(&mut app, "download", "running");
    assert!(says(&app, "Downloading 62%") && says(&app, "Pause"));
    assert!(!says(&app, "Not installed") && !says(&app, "Download"));
    pad(&mut app, "down");
    assert_eq!(focused(&app), "shelf-main");
    pad(&mut app, "confirm");
    assert_eq!(app.downloads.acting, 1, "Pause acts on the job");
    let _ = app.update(Message::Downloads(downloads::Msg::Reply(
        Jobs::Acted,
        Ok(json!({})),
    )));
    job(&mut app, "download", "paused_by_user");
    assert!(says(&app, "Paused 62%") && says(&app, "Resume"));
}

#[test]
fn the_shelf_keeps_its_main_button_while_a_setup_runs() {
    let mut app = shelf("shelf", json!({}));
    app.game.setup.id = "g".into();
    app.game.setup.phase = crate::state::game_page::setup::Phase::Running;
    pad(&mut app, "down");
    assert_eq!(focused(&app), "shelf-main");
    assert!(says(&app, "Play"));
}

#[test]
fn nobody_watching_is_said_only_when_the_host_has_said_so() {
    let mut app = shelf("shelf", json!({"running": true}));
    assert_eq!(count(&app, "Running"), 1);
    let roster = json!({"instance": "i", "state": "running", "screen": null, "players": []});
    app.game.roster.insert(KEY.into(), roster);
    assert_eq!(count(&app, "Running, nobody watching"), 1);
}

#[test]
fn close_game_on_the_shelf_asks_as_the_game_page_does() {
    let mut app = shelf("shelf", json!({"running": true}));
    pad(&mut app, "down");
    assert!(says(&app, "Close game"));
    pad(&mut app, "confirm");
    assert_eq!(app.route.modal, "confirm-close-session");
}

#[test]
fn a_library_that_is_loading_does_not_say_it_is_empty() {
    for view in ["grid", "shelf"] {
        let mut app = shelf(view, json!({}));
        app.library.games.clear();
        app.library.loading = true;
        assert!(!says(&app, "No games yet"), "{view}");
        app.library.loading = false;
        assert!(says(&app, "No games yet"), "{view}");
    }
}

fn place(app: &App, key: &str) -> Rectangle {
    let view = app.view_with_accessibility(true);
    let place = Stage::new(app.window_size).find(view, key);
    place.unwrap_or_else(|| panic!("no {key}"))
}

#[test]
fn a_long_name_leaves_the_tools_of_the_library_where_they_are() {
    let short = shelf("grid", json!({}));
    let long = shelf(
        "grid",
        json!({"title": "A name that does not end. ".repeat(9)}),
    );
    for tool in ["library-add", library::SEARCH_ID, "library-filters"] {
        let (short, long) = (place(&short, tool), place(&long, tool));
        assert_eq!(short.snap(), long.snap(), "{tool}");
    }
    let name = texts(long.view()).into_iter().find(|w| w.ends_with('…'));
    assert!(name.is_some_and(|name| name.starts_with("A name that")));
}

#[test]
fn nothing_moves_when_play_is_pressed() {
    for (mut app, main) in [
        (page(json!({})), "game:play"),
        (shelf("shelf", json!({})), "shelf-main"),
    ] {
        let before = place(&app, main).position();
        pad(&mut app, "confirm");
        assert!(app.game.launch.is_some());
        assert_eq!(place(&app, main).position(), before, "{main}");
    }
}

#[test]
fn a_link_into_settings_opens_its_category() {
    let mut app = shelf("grid", json!({}));
    let _ = app.update(Message::Devices(devices::Msg::Press(
        "devinfo:hosting".into(),
    )));
    assert_eq!(app.settings_page.category, Some("Hosting"));
    let mut app = page(json!({}));
    app.game.recovery.requirement = Some("signin");
    pad(&mut app, "confirm");
    let refused = Err(json!({"code": "standalone-failed"}));
    let refused = Msg::Reply(Then::Launched(KEY.into()), refused);
    let _ = app.update(Message::Game(refused));
    app.game.recovery.requirement = Some("signin");
    let choice = app.game.launch.as_mut().unwrap().choice.as_mut().unwrap();
    choice.actions[0].id = "resolve".into();
    let _ = app.update(Message::Game(Msg::Press("game:choice:resolve".into())));
    assert_eq!(app.route.modal, crate::views::settings::accounts::CHOOSE);
}

#[test]
fn the_footer_names_no_button_that_does_nothing_under_an_open_panel() {
    let mut app = page(json!({}));
    // The page has a More button of its own.
    let hints = |app: &App, words| texts(footer::view(app)).iter().any(|w| w == words);
    assert!(hints(&app, "More") && hints(&app, "Back"));
    pad(&mut app, "menu");
    assert!(app.panel.is_some() && !hints(&app, "More") && hints(&app, "Back"));
}

#[test]
fn the_footer_names_no_shortcut_that_does_not_work_there() {
    use InputMode::{Controller, Keyboard, Mouse};
    let named = |app: &mut App, mode| {
        app.input.mode = mode;
        let words = texts(footer::view(app));
        ["Search", "Shortcuts", "App menu"].map(|name| words.iter().any(|word| word == name))
    };
    let mut library = shelf("grid", json!({}));
    assert_eq!(named(&mut library, Mouse), [true, true, false]);
    assert_eq!(named(&mut library, Controller), [false, false, true]);
    crate::views::notifications::show(&mut library);
    for mode in [Mouse, Keyboard, Controller] {
        assert_eq!(
            named(&mut library, mode),
            [false; 3],
            "{mode:?} in Notifications"
        );
    }
    let mut panel = page(json!({}));
    pad(&mut panel, "menu");
    assert!(panel.panel.is_some());
    let mut variants = page(json!({}));
    variants.game.variants_open = true;
    for app in [&mut panel, &mut variants] {
        // A click there closes the panel; the keys work.
        assert_eq!(named(app, Mouse), [false; 3]);
        assert_eq!(named(app, Keyboard), [false, true, false]);
        assert_eq!(named(app, Controller), [false, false, true]);
    }
}

/// They are for the mouse and lie over the first and the last cover.
#[test]
fn the_shelf_shows_no_arrows_to_a_pad() {
    let mut app = shelf("shelf", json!({}));
    let art = Art::from_data_url(&cover(0)).unwrap();
    app.covers.art.insert(KEY.into(), art);
    app.input.mode = InputMode::Controller;
    let tile = place(&app, "tile:local:g");
    let mut stage = Stage::new(app.window_size);
    let nowhere = mouse::Cursor::Unavailable;
    let picture = stage
        .frame(app.view(), &[0., 6000.], None, nowhere, &mut [])
        .0;
    // The cover is red all over; an arrow stands in the middle of its side.
    let (x, y) = (tile.x as u32 + 4, tile.center_y() as u32);
    let spots = (y - 40..y + 40).flat_map(|y| (x..x + 30).map(move |x| (x, y)));
    let dark: Vec<_> = spots
        .filter(|(x, y)| picture.get_pixel(*x, *y).0[0] < 150)
        .collect();
    assert!(dark.is_empty(), "{dark:?}");
}

#[test]
fn a_cover_glows_only_while_it_has_focus() {
    let mut app = shelf("grid", json!({}));
    let art = Art::from_data_url(&cover(0)).unwrap();
    app.covers.art.insert(KEY.into(), art);
    let tile = place(&app, "tile:local:g");
    let beside = |app: &App| {
        let mut stage = Stage::new(app.window_size);
        let nowhere = mouse::Cursor::Unavailable;
        let shot = stage.frame(app.view(), &[0., 6000.], None, nowhere, &mut []);
        let (x, y) = (tile.x as u32 - 4, tile.center_y() as u32 - 40);
        shot.0.get_pixel(x, y).0
    };
    let focused = beside(&app);
    app.focus.focus(library::SEARCH_ID);
    let left = beside(&app);
    app.library.focused = None;
    assert_eq!(left, beside(&app));
    assert_ne!(focused, left);
}
