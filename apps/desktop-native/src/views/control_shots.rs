//! Every dropdown and every text box as a state of the app, and pictures of them. Run with
//! `MYGS_SNAPSHOTS=<dir>`.
use super::devices::tests as devices;
use super::dialogs::fixtures::{app, game_page, layout, sign_in};
use super::{game, settings};
use crate::app::{App, Message, Section};
use crate::i18n::Language;
use crate::input::InputMode;
use crate::state::add_game::Form;
use crate::state::game_page::Then as GameThen;
use crate::state::game_panel::controller::Screen;
use crate::state::game_panel::{PanelThen, Tab};
use crate::state::settings::Then;
use crate::state::settings_pages::Then as PageThen;
use crate::test_support::Stage;
use serde_json::{Value, json};

pub(super) fn pad(app: &mut App, action: &'static str) {
    let _ = app.update(Message::Navigate(InputMode::Controller, action));
}
pub(super) fn focus(app: &mut App, key: &str) {
    app.input.mode = InputMode::Controller;
    app.focus.focus(key);
}
fn set(app: &mut App, msg: settings::Msg) {
    let _ = app.update(Message::Settings(msg));
}
fn tell(app: &mut App, then: PanelThen, value: Value) {
    let _ = app.update(Message::Game(game::Msg::Panel(then, Ok(value))));
}

/// A Settings page as the hosts serve it.
fn page(category: &str) -> App {
    let mut app = app();
    let _ = app.update(Message::Open(Section::Settings));
    set(
        &mut app,
        settings::Msg::Press(format!("settings:cat:{category}")),
    );
    let values = json!({"hosting.name": {"value": "Den", "source": "host"}});
    settings::serve(&mut app, &json!({"ok": true, "values": values}));
    app.input.mode = InputMode::Controller;
    app
}
fn loaded(category: &'static str, reply: Value) -> App {
    let mut app = page(category);
    let then = Then::Page(PageThen::Loaded(category));
    set(&mut app, settings::Msg::Reply(then, Ok(reply)));
    app
}
fn folders() -> App {
    let row = |i: usize| json!({"path": format!("/games/disk {i}"), "default": i == 9});
    let rows: Vec<_> = (0..12).map(row).collect();
    loaded("Downloads", json!({"locations": rows, "official": []}))
}

fn filters() -> App {
    let mut app = app();
    pad(&mut app, "filters");
    app
}

fn record() -> App {
    let mut app = game_page();
    let _ = app.update(Message::Game(game::Msg::Reply(
        GameThen::Record("local:hades".into()),
        Ok(json!({"total_secs": 3600, "status": "playing", "rating": 2})),
    )));
    app
}

fn twelve() -> Vec<Value> {
    let option = |i| json!({"value": i, "label": format!("Option {}", i + 1)});
    (0..12).map(option).collect()
}

/// The game panel on `tab`, with one section of the game's source.
pub(super) fn panel(tab: Tab, items: Value) -> App {
    let mut app = game_page();
    let _ = game::open_panel(&mut app);
    let key = "display.resolution";
    let row = json!({"key": key, "label": "Resolution", "kind": "choice", "default": 9,
        "scope": "game", "values": twelve()});
    let lines = |key: &str, label: &str| json!({"key": key, "label": label, "kind": "list", "scope": "game"});
    let runtime = json!({"key": "compatibility.runtime", "label": "Compatibility tool",
        "kind": "choice", "scope": "game"});
    let definitions = json!([
        row,
        runtime,
        lines(ARGUMENTS, "Launch arguments"),
        lines(VARIABLES, "Environment variables")
    ]);
    tell(
        &mut app,
        PanelThen::Definitions,
        json!({"definitions": definitions}),
    );
    tell(
        &mut app,
        PanelThen::Values,
        json!({"values": {(key): {"value": 9, "source": "game"}}}),
    );
    let section = json!({"id": "s", "surface": "panel", "tab": "source", "title": "Emulator",
        "revision": "r1", "items": items});
    let standard = json!({(key): {"level": "honoured"}});
    let page = json!({"sections": [section], "standard": standard});
    tell(&mut app, PanelThen::Page, page);
    let _ = app.update(Message::Game(game::Msg::Press(tab.key())));
    app.input.mode = InputMode::Controller;
    app
}
const ARGUMENTS: &str = "compatibility.launch_arguments";
const VARIABLES: &str = "compatibility.environment_variables";

/// A name, the state with the closed list, the row it opens from, and the keys of its options.
pub(super) type List = (&'static str, fn() -> App, &'static str, &'static str);
pub(super) const LISTS: [List; 8] = [
    (
        "settings",
        || page("Appearance"),
        "settings:row:app.language",
        "settings:option:",
    ),
    (
        "download-to",
        folders,
        "settings:page:loc:to",
        "settings:option:",
    ),
    ("filter", filters, "filter:status", "filter-option:"),
    ("play-status", record, "record:status", "game:pick:"),
    (
        "panel-display",
        || panel(Tab::Display, json!([])),
        "panel:row:display.resolution",
        "game:pick:",
    ),
    (
        "panel-source",
        || {
            let item = json!({"id": "a", "label": "Renderer", "kind": "choice", "value": 9,
                "options": twelve()});
            panel(Tab::Source, json!([item]))
        },
        "panel:source:a",
        "game:pick:",
    ),
    (
        "device-stream",
        devices::streaming,
        "devinfo:stream:0",
        "devinfo:option:",
    ),
    (
        "controller-action",
        || layout(Screen::Binding, "does"),
        "panel:editor:does",
        "panel:editor:pick:",
    ),
];

fn field(kind: &str, value: Value) -> App {
    let item = json!({"id": "a", "label": "Server name", "kind": kind, "value": value});
    let mut app = panel(Tab::Source, json!([item]));
    focus(&mut app, "panel:source:a");
    pad(&mut app, "confirm");
    assert!(app.panel.as_ref().unwrap().field.is_some());
    app
}
fn installer(session: Value) -> App {
    let mut app = panel(Tab::Maintenance, json!([]));
    let _ = app.update(Message::Game(game::Msg::Press("panel:act:patch".into())));
    let m = &mut app.panel.as_mut().unwrap().maintenance;
    m.busy = false;
    m.discs = json!([]);
    m.session = session;
    m.registration.choose("/games/myst/myst.exe");
    app
}
fn awaiting() -> App {
    installer(json!({"id": "s", "state": "awaitingExecutable", "source": "/setup.exe"}))
}
fn add_game(step: usize) -> App {
    let mut app = app();
    let mut form = Form::default();
    form.inspect(
        &json!({"title": "Hades", "cwd": "/games/hades", "executable": "/games/hades/run",
        "kind": "elf", "platform": "native", "args": ["--windowed"]}),
    );
    form.step = step;
    app.library.add = form;
    let _ = app.route.open_modal("add-game", None);
    app
}
fn dialog(category: &'static str, reply: Value, press: &str) -> App {
    let mut app = loaded(category, reply);
    set(&mut app, settings::Msg::Press(press.into()));
    assert_eq!(app.route.modal, "settings-dialog", "{press}");
    app.input.mode = InputMode::Controller;
    app
}
fn connect() -> App {
    let source = json!({"id": "igdb", "name": "IGDB", "enabled": false, "needs_key": true,
        "keys": [{"field": "client_id", "label": "Client ID", "set": false}]});
    let reply = json!({"keyring": "ok", "sources": [source]});
    dialog("Game information", reply, "settings:page:src:on:igdb")
}

/// A name, the state, the focus key of the box, and whether it takes several lines.
pub(super) type Box = (&'static str, fn() -> App, &'static str, bool);
const FIRST: &str = "settings:dialog:first";
const INPUT: &str = "panel:field:input";
pub(super) const BOXES: [Box; 17] = [
    ("source-text", || field("text", json!("Den")), INPUT, false),
    ("source-number", || field("number", json!(4)), INPUT, false),
    (
        "source-secret",
        || field("secret", json!(null)),
        INPUT,
        false,
    ),
    (
        "source-list",
        || field("list", json!(["A=X", "B=Y"])),
        INPUT,
        true,
    ),
    (
        "installer-file",
        || installer(Value::Null),
        "panel:env:source",
        false,
    ),
    ("installer-game", awaiting, "panel:env:executable", false),
    ("installer-folder", awaiting, "panel:env:cwd", false),
    ("installer-arguments", awaiting, "panel:env:args", true),
    (
        "launch-arguments",
        || panel(Tab::Compatibility, json!([])),
        "panel:row:compatibility.launch_arguments",
        true,
    ),
    (
        "variables",
        || panel(Tab::Advanced, json!([])),
        "panel:row:compatibility.environment_variables",
        true,
    ),
    ("add-game-arguments", || add_game(1), "add-args", true),
    ("add-game-title", || add_game(2), "add-title", false),
    (
        "add-extension",
        || dialog("Extensions", json!({}), "settings:page:ext:add"),
        FIRST,
        false,
    ),
    (
        "add-source",
        || {
            dialog(
                "Sources",
                json!({"ok": true, "sources": []}),
                "settings:page:xsrc:add",
            )
        },
        FIRST,
        false,
    ),
    ("connect", connect, "settings:connect:client_id", false),
    (
        "settings-text",
        || page("Hosting"),
        "settings:row:hosting.name",
        false,
    ),
    ("sign-in", sign_in, "signin:user", false),
];

/// A window drawn with its blur takes seconds, so boxes of one kind share a picture.
const DRAWN: [&str; 12] = [
    "source-text",
    "source-list",
    "installer-file",
    "installer-arguments",
    "launch-arguments",
    "variables",
    "add-game-arguments",
    "add-game-title",
    "add-extension",
    "connect",
    "settings-text",
    "sign-in",
];

fn save(stage: &mut Stage, app: &App, path: &str) {
    let _ = stage.shot(app.view(), 0., None);
    let shot = stage.shot(app.view(), 2000., None);
    shot.0.save(path).unwrap();
}

#[test]
#[ignore = "writes PNGs to MYGS_SNAPSHOTS"]
fn control_snapshots() {
    let dir = std::env::var("MYGS_SNAPSHOTS").expect("set MYGS_SNAPSHOTS");
    std::fs::create_dir_all(&dir).unwrap();
    for (look, language) in [("english", Language::En), ("arabic", Language::Ar)] {
        let dress = |app: &mut App| {
            app.language = language;
        };
        for (name, open, row, _) in LISTS {
            let mut app = open();
            dress(&mut app);
            focus(&mut app, row);
            let mut stage = Stage::new(app.window_size);
            let mut shot = |app: &App, state: &str| {
                if look != "english" && state != "3-moved" {
                    return;
                }
                save(
                    &mut stage,
                    app,
                    &format!("{dir}/list-{name}-{look}-{state}.png"),
                );
            };
            shot(&app, "1-closed");
            pad(&mut app, "confirm");
            shot(&app, "2-open");
            pad(&mut app, "up");
            shot(&app, "3-moved");
            for _ in 0..14 {
                pad(&mut app, "down");
            }
            shot(&app, "4-far");
        }
        for (name, open, key, _) in BOXES {
            if !DRAWN.contains(&name) {
                continue;
            }
            let mut app = open();
            dress(&mut app);
            let mut stage = Stage::new(app.window_size);
            let mut shot = |app: &App, state: &str| {
                if look != "english" && state != "2-focus" {
                    return;
                }
                save(
                    &mut stage,
                    app,
                    &format!("{dir}/box-{name}-{look}-{state}.png"),
                );
            };
            focus(&mut app, "nowhere");
            shot(&app, "1-rest");
            focus(&mut app, key);
            shot(&app, "2-focus");
            pad(&mut app, "confirm");
            shot(&app, "3-keyboard");
            if let Some(field) = crate::osk::field(&app, key) {
                let long = "a rather long value that does not fit in the box it is typed in ";
                let long = if field.value.contains('\n') {
                    format!("{long}\n{long}\n--three\n--four\n--five\n--six")
                } else {
                    long.repeat(3)
                };
                let _ = app.update((field.input)(long));
                shot(&app, "4-long");
            }
        }
    }
}
