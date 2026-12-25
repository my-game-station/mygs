//! The game panel's writes and bars, through the app.
use super::tests::app_with;
use super::*;
use crate::views::library::Msg as LibraryMsg;
use iced::widget::text_editor::{Action, Edit};

const ARGUMENTS: &str = "compatibility.launch_arguments";
const VARIABLES: &str = "compatibility.environment_variables";

fn send(app: &mut App, msg: Msg) {
    let _ = app.update(Message::Game(msg));
}

fn calls(op: &str) -> Vec<Value> {
    GAME_CALLS
        .with_borrow_mut(std::mem::take)
        .into_iter()
        .filter(|(name, _)| *name == op)
        .map(|(_, payload)| payload)
        .collect()
}

/// The page of the local game `g` with its panel open.
fn panel() -> App {
    let mut app =
        app_with(json!([{"id": "g", "title": "G", "title_key": "name:g", "source": "local"}]));
    app.settings["reducedMotion"] = json!(true);
    app.route.selected = Some("local:g".into());
    let _ = sync(&mut app);
    let _ = open_panel(&mut app);
    app
}

fn typing(key: &str, text: &str) -> App {
    let mut app = panel();
    let lines = |key: &str| json!({"key": key, "label": key, "kind": "list", "scope": "game"});
    let definitions = json!({"definitions": [lines(ARGUMENTS), lines(VARIABLES)]});
    send(
        &mut app,
        Msg::Panel(PanelThen::Definitions, Ok(definitions)),
    );
    send(
        &mut app,
        Msg::Panel(PanelThen::Values, Ok(json!({"values": {}}))),
    );
    let edit = Action::Edit(Edit::Paste(std::sync::Arc::new(text.into())));
    send(&mut app, Msg::Edit(key.into(), edit));
    assert!(calls("settings.set").is_empty(), "typing waits a moment");
    app
}

type Leave = fn(&mut App);
const WAYS: [(&str, Leave); 4] = [
    ("back", |app| {
        let _ = app.update(Message::Navigate(InputMode::Keyboard, "back"));
    }),
    ("close", |app| send(app, Msg::Press("panel:close".into()))),
    ("page", |app| {
        let _ = app.update(Message::Open(crate::app::Section::Downloads));
    }),
    ("quit", |app| {
        let _ = app.update(Message::CloseRequested);
    }),
];

#[test]
fn lines_typed_just_before_the_panel_goes_are_saved_once() {
    for (way, leave) in WAYS {
        let mut app = typing(ARGUMENTS, "-windowed\n-w 1920");
        let instance = app.panel.as_ref().unwrap().instance;
        let begun = app.settings_page.saves.begun();
        leave(&mut app);
        let expected = json!({"key": ARGUMENTS, "scope": "game", "gameId": "g",
            "value": ["-windowed", "-w 1920"]});
        assert_eq!(calls("settings.set"), [expected], "{way}");
        assert_eq!(app.settings_page.saves.begun(), begun + 1, "{way}");
        assert_eq!(app.panel.is_some(), way == "quit", "{way}");
        send(&mut app, Msg::SaveLines(instance, ARGUMENTS.into(), 1));
        assert!(
            calls("settings.set").is_empty(),
            "{way}: the timer has nothing left"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_quit_waits_for_the_lines_it_just_sent() {
    let mut app = typing(ARGUMENTS, "-windowed");
    let _unanswered = app.update(Message::CloseRequested);
    assert!(!app.settings_page.saves.flush().await);
}

#[test]
fn the_usual_autosave_counts_as_a_save_too() {
    let mut app = typing(ARGUMENTS, "-windowed");
    let instance = app.panel.as_ref().unwrap().instance;
    let begun = app.settings_page.saves.begun();
    send(&mut app, Msg::SaveLines(instance, ARGUMENTS.into(), 1));
    assert_eq!(calls("settings.set").len(), 1);
    assert_eq!(app.settings_page.saves.begun(), begun + 1);
}

#[test]
fn a_setting_that_was_not_saved_after_its_panel_closed_is_told() {
    let set = || PanelThen::Set(ARGUMENTS.into());
    for (then, result, told) in [
        (set(), Err(json!({"code": "storage"})), true),
        (set(), Ok(json!({"ok": false})), true),
        (set(), Ok(json!({"ok": true})), false),
        (PanelThen::Values, Err(json!({"code": "storage"})), false),
    ] {
        let mut app = panel();
        close_layer(&mut app);
        send(&mut app, Msg::PanelReply(u64::MAX, then, result));
        let notices: Vec<_> = app.banners.items.iter().map(|t| &t.message).collect();
        assert_eq!(notices, vec!["Could not save"; told as usize]);
    }
}

#[test]
fn an_invalid_line_is_not_sent_when_the_panel_goes() {
    for (way, leave) in WAYS {
        let mut app = typing(VARIABLES, "not a pair");
        leave(&mut app);
        assert!(calls("settings.set").is_empty(), "{way}");
    }
}

#[test]
fn quick_changes_to_a_list_build_on_each_other() {
    let mut app = panel();
    let entry = |id: &str| json!({"id": id, "label": id});
    let p = app.panel.as_mut().unwrap();
    p.tab = Tab::Mods;
    p.page = json!({"sections": [{"id": "mygs.mods", "surface": "panel", "tab": "mods",
        "revision": "r1", "items": [{"id": "mygs.mods", "kind": "toggle_list", "orderable": true,
            "entries": [entry("a"), entry("b"), entry("c")], "value": []}]}]});
    calls("page.set");
    let press = |app: &mut App, id: &str| {
        send(app, Msg::Press(format!("panel:toggle:mygs.mods.{id}")));
        calls("page.set").pop().unwrap()["values"]["mygs.mods"].clone()
    };
    assert_eq!(press(&mut app, "a"), json!(["a"]));
    assert_eq!(press(&mut app, "b"), json!(["a", "b"]));
    // B goes before A, then C goes on, all before the first answer.
    app.focus.focus("panel:toggle:mygs.mods.b");
    send(&mut app, Msg::Mod(mods::Event::Move(-1)));
    assert_eq!(
        calls("page.set")[0]["values"]["mygs.mods"],
        json!(["b", "a"])
    );
    assert_eq!(press(&mut app, "c"), json!(["b", "a", "c"]));
}

#[test]
fn an_empty_seat_of_a_game_running_here_opens_the_time_to_join() {
    for (host, op, payload) in [
        (
            "local",
            "controllers.join_host",
            json!({"sessionId": "run1"}),
        ),
        (
            "den",
            "controllers.join",
            json!({"hostId": "den", "instance": "run1"}),
        ),
    ] {
        let mut app = App::default();
        let game = Game {
            id: "g".into(),
            host_id: host.into(),
            title: "G".into(),
            source: "local".into(),
            online: true,
            raw: json!({"installed": true, "running": true}),
        };
        let seats = json!({"slots": 2, "instance": "run1", "players": [{"player": 1}]});
        app.game.roster.insert(game.key(), seats);
        let _ = roster::press(&mut app, &game, "game:seat:2:join");
        assert_eq!(calls(op), [payload], "{host}");
    }
}

/// How much accent colour the panel's column of the window shows.
fn accent(app: &App) -> usize {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("panel.png");
    crate::test_support::paint(app, path.to_str().unwrap());
    let picture = ::image::open(path).unwrap().into_rgba8();
    let accent = tokens::DARK.accent.into_rgba8();
    let left = picture.width() - tokens::GAME_PANEL_WIDTH as u32;
    picture
        .enumerate_pixels()
        .filter(|(x, _, pixel)| *x >= left && pixel.0 == accent)
        .count()
}

#[test]
fn a_download_bar_is_as_full_as_its_progress() {
    // The copy that downloads is not the open page's, whose own bar would move too.
    let listed = |app: &mut App, host: &str, fraction: f64| {
        let _ = app.update(Message::Downloads(crate::views::downloads::Msg::Reply(
            jobs::Then::Listed(host.into()),
            Ok(
                json!({"jobs": [{"id": "j", "kind": "download", "store": "steam",
                "game_id": "steam:10", "updated": 1, "order": 1, "phase": {"state": "running"},
                "status": "", "progress": {"fraction": fraction}, "payload": {}}],
                "summary": {}}),
            ),
        )));
    };
    let shows: [(&str, Leave); 2] = [
        ("local", |app| {
            let p = app.panel.as_mut().unwrap();
            p.tab = Tab::Source;
            p.page = json!({"sections": [{"id": "s", "surface": "panel", "tab": "source",
                "items": [{"id": "p", "kind": "progress", "job_id": "j"}]}]});
        }),
        ("den", |app| {
            app.game.stores = vec![json!({"source": "steam", "identity": {"id": "steam"}})];
            app.library.profiles.push(("den".into(), "Den".into()));
            let _ = app.update(Message::Library(crate::views::library::Msg::Read(
                "den".into(),
                Ok(
                    json!({"online": true, "games": [{"id": "steam:10", "title": "G",
                    "title_key": "name:g", "source": "steam", "source_id": "10", "installed": false}]}),
                ),
            )));
            assert_eq!(variants(app, "local:g").len(), 2);
            close_layer(app);
            app.game.variants_open = true;
        }),
    ];
    for (host, show) in shows {
        let mut app = panel();
        show(&mut app);
        listed(&mut app, host, 1.);
        let full = accent(&app);
        listed(&mut app, host, 0.25);
        let quarter = accent(&app);
        // At least 200 pixels of the bar's length went.
        let length = tokens::JOB_BAR_HEIGHT as usize * 200;
        assert!(quarter + length < full, "{host}: {quarter} of {full}");
    }
}

#[test]
fn a_click_outside_closes_the_panel_unless_typed_lines_would_be_lost() {
    use crate::test_support::click;
    let outside = iced::Point::new(60., 400.);
    let mut app = panel();
    let inside = iced::Point::new(app.window_size.width - 60., 700.);
    assert!(click(app.view(), app.window_size, inside).is_empty());
    let sent = click(app.view(), app.window_size, outside);
    assert!(matches!(&sent[..], [Message::Game(Msg::Press(key))] if key == "panel:close"));
    let open = app.panel.as_mut().unwrap();
    let lines = |text| iced::widget::text_editor::Content::with_text(text);
    open.editors
        .insert(VARIABLES.into(), lines("no equals sign"));
    open.dirty.insert(VARIABLES.into(), 1);
    assert!(
        click(app.view(), app.window_size, outside).is_empty(),
        "these lines cannot be saved"
    );
    let open = app.panel.as_mut().unwrap();
    open.editors.insert(VARIABLES.into(), lines("A=1"));
    assert_eq!(click(app.view(), app.window_size, outside).len(), 1);
    let _ = app.update(sent.into_iter().next().unwrap());
    assert!(app.panel.is_none());
}

#[test]
fn variants_on_their_way_out_are_drawn_and_take_no_click() {
    use crate::test_support::{at, click};
    let copy = |id: &str| {
        json!({"id": id, "title": "G", "title_key": "name:g", "source": "steam",
            "installed": true})
    };
    let mut app = app_with(json!([copy("one"), copy("two")]));
    let open = LibraryMsg::Open("local:one".into());
    let _ = app.update(Message::Library(open));
    let game = |app: &mut App, msg, ms| drop(app.update_at(Message::Game(msg), Some(at(ms))));
    game(&mut app, Msg::Press("game:variants".into()), 0.);
    game(&mut app, Msg::Frame(at(500.)), 500.);
    let card = iced::Point::new(app.window_size.width - 200., 190.);
    let taken = |app: &App| {
        click(app.view(), app.window_size, card)
            .iter()
            .any(|m| matches!(m, Message::Game(Msg::Press(key)) if key.starts_with("variant:")))
    };
    assert!(taken(&app));
    let back = Message::Navigate(InputMode::Controller, "back");
    drop(app.update_at(back, Some(at(1000.))));
    game(&mut app, Msg::Frame(at(1100.)), 1100.);
    assert!(!app.game.variants_open && app.game.variants_motion.moving);
    assert!(!taken(&app));
}

const FIT: &str = "display.aspect";
const CURSOR: &str = "display.hide_cursor";

/// The pad on a changed row; the row of `CURSOR` has its default.
fn changed() -> App {
    let mut app = panel();
    let definitions = json!({"definitions": [
        {"key": FIT, "label": "Fit", "kind": "choice", "default": "fit", "scope": "game",
            "values": [{"value": "fit", "label": "Fit"}, {"value": "fill", "label": "Fill"}]},
        {"key": CURSOR, "label": "Hide cursor", "kind": "switch", "default": true, "scope": "game"}
    ]});
    send(
        &mut app,
        Msg::Panel(PanelThen::Definitions, Ok(definitions)),
    );
    answer(&mut app, "fill", "game");
    app.input.mode = InputMode::Controller;
    app.focus.focus(format!("panel:row:{FIT}"));
    calls("");
    app
}

fn answer(app: &mut App, value: &str, source: &str) {
    let values = json!({"values": {(FIT): {"value": value, "source": source}}});
    send(app, Msg::Panel(PanelThen::Values, Ok(values)));
}

fn says_reset(app: &App) -> bool {
    let footer = crate::shell::footer::view(app);
    let words = crate::test_support::texts(footer);
    words.iter().any(|word| word == "Reset")
}

/// What X writes, after the footer said whether it would.
fn x(app: &mut App, said: bool) -> Vec<Value> {
    assert_eq!(says_reset(app), said);
    let focus = app.focus.focused.clone();
    let _ = app.update(Message::Pad("filters", "xbox"));
    assert_eq!(app.focus.focused, focus);
    calls("settings.set")
}

#[test]
fn x_resets_a_changed_row_and_its_hint_goes_at_once() {
    let mut app = changed();
    let write = json!({"key": FIT, "scope": "game", "gameId": "g", "value": null});
    assert_eq!(x(&mut app, true), [write]);
    // Not while it is saved, nor before the value is read back.
    assert!(x(&mut app, false).is_empty());
    let saved = Msg::Panel(PanelThen::Set(FIT.into()), Ok(json!({"ok": true})));
    send(&mut app, saved);
    assert!(x(&mut app, false).is_empty());
    answer(&mut app, "fit", "default");
    assert!(x(&mut app, false).is_empty());
}

#[test]
fn a_reset_that_was_refused_can_be_pressed_again() {
    let mut app = changed();
    assert_eq!(x(&mut app, true).len(), 1);
    let refused = Msg::Panel(PanelThen::Set(FIT.into()), Ok(json!({"ok": false})));
    send(&mut app, refused);
    assert_eq!(x(&mut app, true).len(), 1);
}

#[test]
fn x_does_nothing_where_no_reset_is_to_be_seen() {
    let cases: [(&str, Leave); 5] = [
        ("unchanged", |app| {
            app.focus.focus(format!("panel:row:{CURSOR}"))
        }),
        ("locked", |app| {
            app.library.games[0].raw["running"] = json!(true)
        }),
        ("list", |app| {
            let _ = app.update(Message::Pad("confirm", "xbox"));
            assert!(app.game.picker.is_some());
        }),
        ("question", |app| {
            app.route.open_modal("close-game", None);
        }),
        ("question of the panel", |app| {
            app.panel.as_mut().unwrap().restoring = Some(json!({"id": "b"}))
        }),
    ];
    for (name, set) in cases {
        let mut app = changed();
        set(&mut app);
        assert!(x(&mut app, false).is_empty(), "{name}");
    }
    // The first press after the mouse only shows the row and its hint.
    let mut app = changed();
    app.input.mode = InputMode::Mouse;
    assert!(x(&mut app, false).is_empty());
    assert_eq!(x(&mut app, true).len(), 1);
}

/// The rows after these take their group's name from `stream::section`.
#[test]
fn a_group_keeps_its_name_in_any_language() {
    crate::i18n::open(crate::i18n::Language::Ar);
    assert_eq!(panel::section_for("game.layout", &Value::Null), "Controls");
}

/// The name of a tab is for the pointer on it, or the pad: a click leaves none behind.
#[test]
fn a_tabs_name_goes_with_the_pointer_and_stands_beside_the_panel() {
    let mut app = panel();
    let tab = app.panel.as_ref().unwrap().tabs()[1];
    let (key, name) = (tab.key(), crate::i18n::tr(tab.label()));
    // The words of the rail are its hints alone; a tab's page has its name nowhere.
    let named = |app: &App| {
        let words = crate::test_support::texts(app.view());
        words.iter().filter(|word| *word == name).count()
    };
    app.input.mode = InputMode::Mouse;
    let _ = app.update(Message::Hover(key.clone()));
    let _ = app.update(Message::Game(Msg::Press(key.clone())));
    let shown = named(&app);
    let _ = app.update(Message::Unhover(key.clone()));
    assert_eq!(named(&app) + 1, shown, "it goes when the pointer leaves");
    app.focus.focus(key);
    assert_eq!(named(&app) + 1, shown, "the click's focus shows none");
    app.input.mode = InputMode::Controller;
    assert_eq!(named(&app), shown, "the pad has no pointer");
}
