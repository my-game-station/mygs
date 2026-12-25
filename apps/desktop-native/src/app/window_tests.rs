//! Every window on the shared parts, through the app: its ways out, its first focus and focus back.
use super::*;
use crate::state::dialogs::Dialog;
use crate::state::stores::Then;

fn nav(app: &mut App, mode: InputMode, action: &'static str) {
    drop(app.update(Message::Navigate(mode, action)));
}
fn focused(app: &App) -> &str {
    app.focus.focused.as_deref().unwrap_or_default()
}

fn library() -> App {
    let mut app = App::default();
    drop(app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"view": "grid", "favorites": [], "hidden": []},
        "profiles": [], "localAvailable": true,
    })))));
    let copy = |id: &str| {
        json!({"id": id, "title": "Two", "title_key": "name:two", "source": "steam",
            "installed": true})
    };
    let games = json!([
        {"id": "a", "title": "A", "source": "local", "installed": true},
        copy("one"),
        copy("two"),
    ]);
    let read = Ok(json!({"online": true, "games": games}));
    let read = library_view::Msg::Read("local".into(), read);
    drop(app.update(Message::Library(read)));
    app.focus.focus("tile:local:a");
    app
}
fn on_add() -> App {
    let mut app = library();
    app.focus.focus("library-add");
    app
}
fn variants() -> App {
    let mut app = library();
    let open = library_view::Msg::Open("local:one".into());
    drop(app.update(Message::Library(open)));
    let sheet = game_view::Msg::Press("game:variants".into());
    drop(app.update(Message::Game(sheet)));
    assert!(app.game.variants_open);
    app
}
fn account() -> App {
    let mut app = accounts::tests::bar();
    let signed_in = json!({"state": "connected", "name": "Sam"});
    accounts::tests::reply(&mut app, Then::Account("test".into()), signed_in);
    app.focus.focus("accounts:card:test");
    app
}
fn device() -> App {
    let mut app = library();
    drop(app.update(Message::Open(Section::Devices)));
    let members = json!([
        {"id": "me", "name": "GamingPc", "kind": "computer", "online": true, "this": true},
        {"id": "den", "name": "Den", "kind": "computer", "online": true},
    ]);
    let status = json!({"me": {"id": "me", "name": "GamingPc", "kind": "computer"},
        "group": {"id": "g", "name": "Home", "members": members},
        "incoming": [], "outgoing": null, "offline": false});
    drop(app.update(Message::Devices(devices_view::Msg::Status(Ok(status)))));
    drop(app.update(Message::Input(InputMode::Controller)));
    app.focus.focus("device:member:den");
    app
}

fn uninstall(app: &mut App) {
    let (game, title, size) = ("local:a".into(), "A".into(), None);
    dialogs_view::open(app, Dialog::Uninstall { game, title, size });
}
fn download(app: &mut App) {
    let (game, host) = ("den:b".into(), "Den".into());
    dialogs_view::open(app, Dialog::DownloadPrompt { game, host });
}
fn cover_menu(app: &mut App) {
    nav(app, InputMode::Controller, "library-context");
}
fn menu(app: &mut App) {
    nav(app, InputMode::Controller, "menu");
}
fn confirm(app: &mut App) {
    nav(app, InputMode::Controller, "confirm");
}

fn app_menu(app: &mut App) {
    nav(app, InputMode::Controller, "app-menu");
}
fn on_rename() -> App {
    let mut app = device();
    app.focus.focus("devices:rename");
    app
}
fn on_leave() -> App {
    let mut app = device();
    app.focus.focus("devices:leave");
    app
}
fn sign_out(app: &mut App) {
    confirm(app);
    confirm(app);
}
fn on_extension() -> App {
    let mut app = library();
    drop(app.update(Message::Open(Section::Settings)));
    drop(settings_view::choose(&mut app, "Extensions"));
    app.input.mode = InputMode::Controller;
    app.focus.focus("settings:page:ext:add");
    app
}

fn changed_recomp() -> App {
    let reply = crate::state::recomp_changes::tests::reply();
    crate::views::settings::recomp_changes::tests::waiting(&reply)
}

type Case = (&'static str, fn() -> App, fn(&mut App), &'static str);
/// The window, the page it opens over with focus on what opens it, and its first focus.
const WINDOWS: [Case; 13] = [
    ("app menu", library, app_menu, "dialog:downloads"),
    ("rename", on_rename, confirm, "devices:field"),
    ("leave group", on_leave, confirm, "devices:cancel"),
    ("sign out", account, sign_out, "accounts:keep"),
    (
        "add extension",
        on_extension,
        confirm,
        "settings:dialog:first",
    ),
    ("uninstall", library, uninstall, "dialog:cancel"),
    ("download", library, download, "dialog:download"),
    ("add game", on_add, confirm, "add-path"),
    ("cover menu", library, cover_menu, "play"),
    ("copy menu", variants, menu, "variant-menu:play"),
    ("account menu", account, confirm, "accounts:menu:0"),
    ("device menu", device, menu, "devices:menu:0"),
    (
        "changed recomp",
        changed_recomp,
        confirm,
        "settings:dialog:cancel",
    ),
];

#[test]
fn x_outside_b_and_escape_all_close_a_window_and_return_to_what_opened_it() {
    use iced::keyboard::{Key, Modifiers, key::Named};
    let escape = Key::Named(Named::Escape);
    let ways = [
        Message::CLOSE,
        Message::Navigate(InputMode::Controller, "back"),
        key_message(&escape, Modifiers::empty(), event::Status::Ignored).unwrap(),
    ];
    for (name, page, open, first) in WINDOWS {
        for way in &ways {
            let mut app = page();
            let opener = focused(&app).to_owned();
            open(&mut app);
            assert!(app.window_open(), "{name}");
            assert_eq!(focused(&app), first, "{name}");
            drop(app.update(way.clone()));
            // Escape gives the opener its focus back one message later.
            drop(app.update(Message::RestoreOpener));
            assert!(!app.window_open(), "{name} {way:?}");
            assert_eq!(focused(&app), opener, "{name} {way:?}");
        }
        // Tab reaches the X, directions do not.
        let mut app = page();
        let opener = focused(&app).to_owned();
        open(&mut app);
        let (items, _) = app.items();
        let x = items.last().unwrap();
        assert!(x.key == crate::ui::dialog::CLOSE && x.skip, "{name}");
        app.focus.focus(crate::ui::dialog::CLOSE);
        nav(&mut app, InputMode::Keyboard, "confirm");
        assert!(!app.window_open(), "{name}: the X from the keyboard");
        assert_eq!(focused(&app), opener, "{name}");
    }
}

#[test]
fn the_sheet_has_the_pad_again_after_a_copy_s_menu() {
    let mut app = variants();
    menu(&mut app);
    drop(app.update(Message::CLOSE));
    assert!(app.game.variants_open && app.game.variant_menu.is_none());
    let before = focused(&app).to_owned();
    nav(&mut app, InputMode::Mouse, "down");
    assert_ne!(focused(&app), before, "it walks the copies");
    drop(app.update(Message::CLOSE));
    assert!(!app.game.variants_open, "one press closes it");
}

#[test]
fn a_window_is_drawn_until_the_dim_behind_it_has_gone() {
    for reduced in [false, true] {
        for (name, page, open, _) in WINDOWS {
            let mut app = page();
            app.settings["reducedMotion"] = json!(reduced);
            open(&mut app);
            assert!(app.window_view().is_some(), "{name}");
            drop(app.update(Message::CLOSE));
            let leaving = app.leaving.is_some() && app.window_view().is_some();
            assert!(leaving, "{name}");
            drop(app.update(Message::Tick(Instant::now() + tokens::MOTION_MICRO)));
            assert!(app.window_view().is_none(), "{name}");
        }
    }
}

#[test]
fn a_leaving_window_keeps_what_it_showed() {
    let mut app = library();
    uninstall(&mut app);
    app.dialogs.error = Some("It did not work".into());
    drop(app.update(Message::CLOSE));
    assert!(app.dialogs.error.is_none(), "the next dialog starts clean");
    let Some((windows::Shown::Sheet(gone), _)) = &app.leaving else {
        panic!("no dialog is leaving")
    };
    assert_eq!(gone.error.as_deref(), Some("It did not work"));

    let mut app = on_add();
    confirm(&mut app);
    app.library.add.title = "Typed".into();
    drop(app.update(Message::CLOSE));
    // The X was the mouse's: the pad's first press would only show the focus.
    drop(app.update(Message::Input(InputMode::Controller)));
    app.focus.focus("discard-yes");
    confirm(&mut app);
    let Some((windows::Shown::AddGame(gone), _)) = &app.leaving else {
        panic!("Add game is not leaving")
    };
    assert_eq!(gone.title, "Typed");
}

#[test]
fn no_first_press_answers_a_window_with_a_dangerous_answer() {
    let discard = |app: &mut App| {
        confirm(app);
        drop(crate::views::window::ask(app));
    };
    type Warned<'a> = (&'a str, fn() -> App, &'a dyn Fn(&mut App), bool);
    let cases: [Warned<'_>; 3] = [
        ("uninstall", library, &uninstall, true),
        ("discard", on_add, &discard, true),
        ("download", library, &download, false),
    ];
    for (name, page, open, warns) in cases {
        let mut app = page();
        open(&mut app);
        assert_eq!(app.warns(), warns, "{name}");
        let first = focused(&app).to_owned();
        drop(app.update(Message::Input(InputMode::Mouse)));
        nav(&mut app, InputMode::Keyboard, "tab");
        assert_eq!(focused(&app) == first, warns, "{name}: Tab only shows it");
    }
}

#[test]
fn nothing_closes_an_uninstall_that_runs() {
    let mut app = library();
    uninstall(&mut app);
    app.dialogs.busy = true;
    app.route.busy = true;
    for way in [
        Message::CLOSE,
        Message::Navigate(InputMode::Controller, "back"),
    ] {
        drop(app.update(way));
        assert!(app.window_open());
    }
}

#[test]
fn the_first_press_after_the_mouse_only_shows_the_focus_of_a_window() {
    for (name, page, open, first) in WINDOWS {
        for action in ["confirm", "down", "right"] {
            let mut app = page();
            open(&mut app);
            drop(app.update(Message::Input(InputMode::Mouse)));
            nav(&mut app, InputMode::Controller, action);
            assert!(app.window_open(), "{name} {action}");
            assert_eq!(focused(&app), first, "{name} {action}");
        }
    }
}

#[test]
fn a_menu_walks_its_items_and_stops_at_both_ends() {
    let mut app = library();
    cover_menu(&mut app);
    let items = crate::views::menu::current(&app).unwrap().items;
    // It opens on the main action, and what takes the game away is the last, red one.
    nav(&mut app, InputMode::Controller, "up");
    assert_eq!((focused(&app), &*items[0].key), ("play", "play"));
    let red: Vec<_> = items.iter().filter(|i| i.danger).map(|i| &*i.key).collect();
    assert_eq!(red, ["remove-local"]);
    assert_eq!(items.last().unwrap().key, "remove-local");
    for item in &items[1..] {
        nav(&mut app, InputMode::Controller, "down");
        assert_eq!(focused(&app), item.key);
    }
    nav(&mut app, InputMode::Controller, "down");
    assert_eq!(focused(&app), items.last().unwrap().key);
    // What acts at once has no arrow.
    let acts = items.iter().filter(|i| !i.opens).map(|i| i.label.as_str());
    assert_eq!(acts.collect::<Vec<_>>(), ["Play", "Add favorite", "Hide"]);
    // A click does what the pad does.
    drop(app.update(Message::Window("favorite".into())));
    assert!(app.window_open());
    drop(app.update(Message::Window("details".into())));
    assert!(!app.window_open() && app.route.selected.is_some());
}

/// Identify, which begins on the third of Add game's steps, on `step` with its title `typed` or not.
fn on_step(step: usize, typed: bool) -> App {
    use crate::state::add_game::{Form, Mode};
    let mut app = library();
    app.route.open_modal("add-game", Some("identify".into()));
    app.library.add = Form {
        mode: Mode::Identify,
        step,
        opened: "A".into(),
        title: if typed { "B" } else { "A" }.into(),
        ..Default::default()
    };
    app.input.mode = InputMode::Controller;
    app.focus.focus("add-next");
    app
}
fn the_x() -> Message {
    let x = library_view::add::Event::Click("add-close".into());
    Message::Library(library_view::Msg::Add(x))
}

#[test]
fn in_a_window_with_steps_b_goes_one_back_and_the_x_or_outside_closes_it_whole() {
    use crate::test_support::click;
    let outside = iced::Point::new(40., 400.);
    for typed in [false, true] {
        let mut app = on_step(3, typed);
        nav(&mut app, InputMode::Controller, "back");
        assert!(app.window_open() && app.discarding.is_none());
        assert_eq!(app.library.add.step, 2);
    }
    // Nothing typed: both close it at once.
    let mut app = on_step(3, false);
    let sent = click(app.view(), app.window_size, outside);
    assert_eq!(format!("{sent:?}"), format!("{:?}", [the_x()]));
    drop(app.update(the_x()));
    assert!(!app.window_open());
    // Something typed: outside does nothing, and the X asks.
    let app = on_step(3, true);
    assert!(click(app.view(), app.window_size, outside).is_empty());
}

#[test]
fn the_x_asks_before_it_throws_away_what_was_typed() {
    for step in [2, 3] {
        let mut app = on_step(step, true);
        drop(app.update(the_x()));
        assert_eq!(focused(&app), "discard-cancel");
        let keys: Vec<_> = app.items().0.into_iter().map(|i| i.key).collect();
        assert_eq!(keys, ["discard-cancel", "discard-yes", "dialog:close"]);
        // A late answer of the host leaves the question alone.
        let found = library_view::add::Event::Reply(
            app.library.add.serial,
            "identity.search",
            Ok(json!({"results": []})),
        );
        drop(app.update(Message::Library(library_view::Msg::Add(found))));
        assert_eq!(focused(&app), "discard-cancel");
        // B is Cancel: back in the window, on the same step and the same button.
        nav(&mut app, InputMode::Controller, "back");
        assert!(app.window_open() && app.discarding.is_none());
        assert_eq!((app.library.add.step, focused(&app)), (step, "add-next"));
        // The first press after the mouse answers nothing.
        drop(app.update(the_x()));
        drop(app.update(Message::Input(InputMode::Mouse)));
        nav(&mut app, InputMode::Controller, "confirm");
        assert!(app.discarding.is_some());
        nav(&mut app, InputMode::Controller, "right");
        assert_eq!(focused(&app), "discard-yes");
        confirm(&mut app);
        assert!(!app.window_open());
        assert_eq!(focused(&app), "identify");
    }
    // On the first step B is the X.
    let mut app = on_step(2, true);
    nav(&mut app, InputMode::Controller, "back");
    assert!(app.discarding.is_some());
}

/// An address that was typed: every way out asks, Cancel goes back to it, and Discard loses it.
#[test]
fn a_typed_address_is_not_lost_without_a_question() {
    let typed = || {
        let mut app = on_extension();
        confirm(&mut app);
        let field = crate::osk::field(&app, "settings:dialog:first").unwrap();
        drop(app.update((field.input)("https://example.invalid/a".into())));
        app
    };
    let ways = [
        Message::Window(crate::ui::dialog::CLOSE.into()),
        Message::Window("settings:dialog:cancel".into()),
        Message::Navigate(InputMode::Controller, "back"),
    ];
    for way in ways {
        let mut app = typed();
        drop(app.update(way.clone()));
        assert!(app.discarding.is_some(), "{way:?}");
        assert_eq!(focused(&app), "discard-cancel");
        nav(&mut app, InputMode::Controller, "back");
        assert!(app.discarding.is_none() && app.window_open(), "{way:?}");
        drop(app.update(way.clone()));
        nav(&mut app, InputMode::Controller, "right");
        confirm(&mut app);
        assert!(!app.window_open() && app.discarding.is_none(), "{way:?}");
        assert_eq!(focused(&app), "settings:page:ext:add", "{way:?}");
    }
    // Nothing typed: nothing to ask.
    let mut app = on_extension();
    confirm(&mut app);
    nav(&mut app, InputMode::Controller, "back");
    assert!(!app.window_open());
}

/// The X takes no focus: Cancel leads back to where the typing was.
#[test]
fn cancel_after_the_x_leads_back_to_what_had_the_focus() {
    let mut app = on_extension();
    confirm(&mut app);
    let field = crate::osk::field(&app, "settings:dialog:first").unwrap();
    drop(app.update((field.input)("https://example.invalid/a".into())));
    app.focus.focus("settings:dialog:first");
    drop(app.update(Message::Window(crate::ui::dialog::CLOSE.into())));
    assert_eq!(focused(&app), "discard-cancel");
    drop(app.update(Message::Window("discard-cancel".into())));
    assert_eq!(focused(&app), "settings:dialog:first");
}

/// A right click and a quick click on Play is normal use. What takes the game away waits.
#[test]
fn a_menu_that_was_just_opened_takes_a_click_but_not_one_that_removes() {
    let start = Instant::now();
    let at = |app: &mut App, message, after| {
        let at = start + std::time::Duration::from_millis(after);
        drop(app.update_at(message, Some(at)));
    };
    let context = || Message::Library(library_view::Msg::Context("local:a".into()));
    let click = |key: &str| Message::Window(key.into());
    let launches = || {
        let count = |calls: &Vec<(&'static str, Value)>| {
            calls
                .iter()
                .filter(|(op, _)| *op == "receiver.start")
                .count()
        };
        game_view::GAME_CALLS.with_borrow(count)
    };
    game_view::GAME_CALLS.with_borrow_mut(Vec::clear);
    let mut app = library();
    at(&mut app, context(), 1000);
    at(&mut app, click("play"), 1100);
    assert!(app.route.modal.is_empty());
    assert_eq!(launches(), 1);

    let mut app = library();
    at(&mut app, context(), 1000);
    at(&mut app, click("remove-local"), 1100);
    assert!(app.dialogs.open.is_none() && crate::views::menu::active(&app));
    at(&mut app, click("remove-local"), 1400);
    assert!(matches!(app.dialogs.open, Some(Dialog::RemoveLocal { .. })));
}

#[test]
fn a_double_click_does_not_answer_the_window_that_came_in_place_of_another() {
    use settings_view::Msg::Press;
    let mut app = on_extension();
    let installed = json!({"id": "e", "name": "Emu", "method": "release"});
    app.settings_page.pages.extensions = Some(vec![installed]);
    let start = Instant::now();
    let at = |app: &mut App, message, after| {
        let at = start + std::time::Duration::from_millis(after);
        drop(app.update_at(message, Some(at)));
    };
    let click = |key: &str| Message::Window(key.into());
    at(
        &mut app,
        Message::Settings(Press("settings:page:ext:rm:e".into())),
        0,
    );
    at(&mut app, click("settings:dialog:data"), 1000);
    assert!(app.settings_page.confirm_extension_data);
    // The window's own guard is off: this is the one all windows have.
    app.settings_page.offered = None;
    at(&mut app, click("settings:dialog:ok"), 1200);
    assert!(!app.settings_page.dialog_busy);
    assert_eq!(focused(&app), "settings:dialog:cancel");
    at(&mut app, click("settings:dialog:ok"), 1400);
    assert!(app.settings_page.dialog_busy);
}

/// What the host answers late does not take the focus from the question over the window.
#[test]
fn a_late_answer_leaves_discard_changes_its_focus() {
    let mut app = on_extension();
    confirm(&mut app);
    let field = crate::osk::field(&app, "settings:dialog:first").unwrap();
    drop(app.update((field.input)("https://example.invalid/a".into())));
    drop(app.update(Message::Window("settings:dialog:ok".into())));
    assert!(app.settings_page.dialog_busy);
    nav(&mut app, InputMode::Controller, "back");
    nav(&mut app, InputMode::Controller, "right");
    assert_eq!(focused(&app), "discard-yes");
    let summary = json!({"url": "https://example.invalid/a", "id": "e", "name": "Emu",
        "tag": "b", "version": "1", "agreed": {"for": "b"}, "releases": {}});
    let epoch = app.settings_page.dialog_epoch;
    let read = Ok(json!({"summary": summary}));
    let read = settings_view::Msg::Dialog(epoch, "extensions.inspect", read);
    drop(app.update(Message::Settings(read)));
    assert!(app.settings_page.inspected.is_some());
    assert_eq!(focused(&app), "discard-yes");
    nav(&mut app, InputMode::Controller, "back");
    assert!(app.discarding.is_none() && app.window_open());
    let (items, _) = app.items();
    assert!(items.iter().any(|item| item.key == focused(&app)));
}

#[test]
fn a_copy_of_a_window_holds_no_secret() {
    use crate::views::window::{Part, Sheet, Typed};
    let secret = Part::Field {
        key: "k".into(),
        label: "Key".into(),
        value: Typed("hunter2".into()),
        hint: "",
        secret: true,
    };
    let sheet = Sheet {
        body: vec![Part::Stage(0., vec![secret])],
        ..Default::default()
    };
    assert!(!format!("{sheet:?}").contains("hunter2"));
    let Part::Stage(_, parts) = &sheet.copy().body[0] else {
        panic!("a stage")
    };
    assert!(matches!(&parts[0], Part::Field { value, .. } if value.0 == "•••••••"));
}

/// The copy that is taken before every update, for a window that may leave with it.
#[test]
fn the_copy_of_an_open_sign_in_holds_no_password_and_no_code() {
    use crate::views::window::Part;
    fn typed(parts: &[Part], out: &mut Vec<String>) {
        for part in parts {
            match part {
                Part::Field { value, .. } => out.push(value.0.clone()),
                Part::Stage(_, parts) => typed(parts, out),
                _ => {}
            }
        }
    }
    let steps = [
        (
            json!({"step": "password", "username": null}),
            vec!["owner", "•••"],
        ),
        (
            json!({"step": "code", "kind": "email", "hint": null}),
            vec!["••••"],
        ),
    ];
    for (step, want) in steps {
        let mut app = accounts::tests::app();
        confirm(&mut app);
        let revision = app.accounts.stores.revision();
        accounts::tests::reply(&mut app, Then::Step("test".into(), revision), step);
        app.accounts.typed.user = "owner".into();
        app.accounts.typed.password = "abc".into();
        app.accounts.typed.code = "1234".into();
        let Some(windows::Shown::Sheet(copy)) = app.open_window() else {
            panic!("no sign-in window")
        };
        let mut found = vec![];
        typed(&copy.body, &mut found);
        assert_eq!(found, want);
    }
}

/// The main answer stays in its place from step to step, and on the last one it adds the game.
#[test]
fn a_double_press_in_add_game_goes_one_step_on() {
    use library_view::add::Event::Click;
    let click = || Message::Library(library_view::Msg::Add(Click("add-next".into())));
    let pad = || Message::Pad("confirm", "xbox");
    let start = Instant::now();
    for press in [click(), pad()] {
        let mut app = on_step(2, true);
        app.library.add.mode = crate::state::add_game::Mode::Add;
        for (after, step) in [(1000, 3), (1200, 3), (1400, 4), (1600, 4)] {
            let at = start + std::time::Duration::from_millis(after);
            drop(app.update_at(press.clone(), Some(at)));
            assert_eq!(app.library.add.step, step, "{press:?} {after}");
            assert!(!app.library.add.saving);
        }
    }
}

/// "Some changes were not saved" can take the place of any window.
#[test]
fn a_typed_key_goes_when_another_window_takes_the_place_of_its_own() {
    let mut app = library();
    let key = "settings:connect:client_id".to_owned();
    let secrets = |app: &App| app.settings_page.pages.secrets.0.len();
    app.settings_page
        .pages
        .secrets
        .0
        .insert(key, "typed".into());
    uninstall(&mut app);
    drop(app.update(Message::Input(InputMode::Controller)));
    assert_eq!(secrets(&app), 0);
}

#[test]
fn up_and_down_move_a_text_that_no_control_stands_in() {
    let mut app = library();
    let licence = Dialog::License {
        index: 0,
        loaded: true,
        title: "Licence".into(),
        close: "Close".into(),
    };
    dialogs_view::open(&mut app, licence);
    app.input.mode = InputMode::Controller;
    for way in ["down", "up"] {
        let moved = app.update(Message::Navigate(InputMode::Controller, way));
        assert!(moved.units() > 0, "{way}");
        assert_eq!(focused(&app), "dialog:cancel");
    }
}

#[test]
fn a_text_field_behind_the_question_loses_the_keys() {
    let mut app = on_step(2, true);
    let x = || library_view::Msg::Add(library_view::add::Event::Click("add-close".into()));
    let task = library_view::update(&mut app, x());
    assert_eq!(task.units(), 1, "iced's own focus is taken away");
    let mut app = on_step(2, false);
    assert_eq!(library_view::update(&mut app, x()).units(), 0);
}

#[test]
fn a_window_does_not_remember_where_the_last_one_was_left() {
    let show = |app: &mut App| {
        let mut form = on_step(2, false).library.add;
        form.manual = true;
        app.input.mode = InputMode::Controller;
        app.route.open_modal("add-game", Some("identify".into()));
        app.library.add = form;
        app.focus.focus("add-title");
    };
    let to = |app: &mut App, action, key: &str| {
        nav(app, InputMode::Controller, action);
        assert_eq!(focused(app), key, "{action}");
    };
    let mut app = library();
    show(&mut app);
    to(&mut app, "down", "add-next");
    to(&mut app, "left", "add-reset");
    to(&mut app, "up", "add-title");
    to(&mut app, "down", "add-reset");
    drop(app.update(the_x()));
    assert!(!app.window_open());
    // Any window that opens makes them forget.
    app.focus.focus("tile:local:a");
    cover_menu(&mut app);
    nav(&mut app, InputMode::Controller, "back");
    show(&mut app);
    to(&mut app, "down", "add-next");
}

#[test]
fn an_exit_asks_before_it_throws_away_what_was_typed_in_add_game() {
    for all in [false, true] {
        let mut app = on_step(3, true);
        drop(app.quit(all, true));
        assert!(!app.quitting && app.discarding.is_some());
        assert_eq!(focused(&app), "discard-cancel");
        // Cancel forgets the exit: the X after it only closes the window.
        confirm(&mut app);
        assert!(app.window_open() && !app.quitting);
        drop(app.update(the_x()));
        nav(&mut app, InputMode::Controller, "right");
        confirm(&mut app);
        assert!(!app.window_open() && !app.quitting);
        // Discard goes on with the exit that was asked for.
        let mut app = on_step(3, true);
        drop(app.quit(all, true));
        nav(&mut app, InputMode::Controller, "right");
        confirm(&mut app);
        assert!(!app.window_open() && app.quitting);
        assert_eq!(app.exit_mygs, all);
    }
    // Nothing typed: nothing to ask.
    let mut app = on_step(3, false);
    drop(app.quit(false, true));
    assert!(app.quitting && app.discarding.is_none());
}

#[tokio::test(start_paused = true)]
async fn an_exit_waits_for_a_running_save_of_add_game_as_it_does_for_a_setting() {
    use crate::state::{add_game::Mode, exit::ExitOutcome};
    let second = Duration::from_secs(1);
    let reply = |app: &mut App, op, result| {
        let reply = library_view::add::Event::Reply(app.library.add.serial, op, result);
        drop(app.update(Message::Library(library_view::Msg::Add(reply))));
    };
    let saving = || {
        let mut app = on_step(4, true);
        app.library.add.mode = Mode::Add;
        app.library.add.candidate = None;
        confirm(&mut app);
        assert!(app.library.add.saving);
        drop(app.quit(true, true));
        assert!(app.quitting && app.discarding.is_none());
        app
    };
    let added = || Ok(json!({"gameId": "new"}));

    // Every request is answered in time: nothing is asked.
    let mut app = saving();
    let saves = app.settings_page.saves.clone();
    let wait = saves.flush();
    tokio::pin!(wait);
    reply(&mut app, "local.add", added());
    let early = tokio::time::timeout(second, &mut wait).await;
    assert!(early.is_err(), "the game is there, its name is not yet");
    reply(&mut app, "identity.edit", Ok(json!({})));
    assert!(wait.await && !app.window_open());

    // No answer: after three seconds the exit asks, and the save goes on below the question.
    for stays in [false, true] {
        let mut app = saving();
        let start = tokio::time::Instant::now();
        assert!(!app.settings_page.saves.flush().await);
        assert_eq!(start.elapsed(), 3 * second);
        drop(app.update(Message::Exited(Ok(ExitOutcome::Unsaved))));
        assert_eq!(app.route.modal, "unsaved-exit");
        if stays {
            confirm(&mut app);
            assert!(library_view::add::active(&app) && app.library.add.saving);
        }
        reply(&mut app, "local.add", added());
        assert!(app.library.add.busy, "the next request is on its way");
        reply(&mut app, "identity.edit", Ok(json!({})));
        assert!(app.settings_page.saves.flush().await);
        if !stays {
            assert_eq!(app.route.modal, "unsaved-exit", "as with a setting");
            confirm(&mut app);
        }
        assert!(
            !app.window_open(),
            "Add game is done and does not come back"
        );
    }

    // The question's Discard does not wait again.
    let mut app = saving();
    drop(app.update(Message::Exited(Ok(ExitOutcome::Unsaved))));
    app.focus.focus("dialog:discard");
    confirm(&mut app);
    assert!(app.quitting && app.exit_mygs);

    // A refusal asks at once, Stay shows it, and what is then discarded is not asked about again.
    let mut app = saving();
    reply(&mut app, "local.add", added());
    reply(&mut app, "identity.edit", Err(json!({"code": "storage"})));
    assert!(!app.settings_page.saves.flush().await);
    drop(app.update(Message::Exited(Ok(ExitOutcome::Unsaved))));
    confirm(&mut app);
    assert!(library_view::add::active(&app) && !app.library.add.error.is_empty());
    drop(app.update(the_x()));
    nav(&mut app, InputMode::Controller, "right");
    confirm(&mut app);
    assert!(!app.window_open() && app.settings_page.saves.flush().await);
}

#[test]
fn add_game_is_there_again_after_stay_in_mygs() {
    use crate::state::exit::ExitOutcome;
    let mut app = on_step(3, false);
    drop(app.quit(false, true));
    drop(app.update(Message::Exited(Ok(ExitOutcome::Unsaved))));
    assert_eq!(app.route.modal, "unsaved-exit");
    drop(app.update(Message::Window("dialog:stay".into())));
    assert!(library_view::add::active(&app));
    assert_eq!((app.library.add.step, focused(&app)), (3, "add-next"));
    // Then it closes as always.
    drop(app.update(the_x()));
    assert!(!app.window_open());
}
