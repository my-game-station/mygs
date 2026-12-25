//! Game panel flows that change something on the host: mods, the installer, an uninstall
//! under way and the launch arguments.
use super::*;
use crate::state::downloads::Then as Jobs;
use crate::views::{dialogs::app as dialogs, downloads};
use game_panel::maintenance::Op;
use iced::keyboard::{self, Key, Modifiers, key::Named};

fn press(app: &mut App, key: &str) {
    let _ = app.update(Message::Game(Msg::Press(key.into())));
}
fn told(app: &mut App, then: PanelThen, value: Value) {
    let _ = app.update(Message::Game(Msg::Panel(then, Ok(value))));
}
fn focused(app: &App) -> &str {
    app.focus.focused.as_deref().unwrap_or_default()
}
/// The panel of `game` on `tab`, with the calls of its opening forgotten.
fn on_tab(games: Value, game: &str, tab: Tab) -> App {
    let mut app = app_with(games);
    open(&mut app, game);
    let _ = open_panel(&mut app);
    press(&mut app, &tab.key());
    calls();
    app
}

const HADES: &str = "local:hades";
fn hades(running: bool) -> Value {
    json!([{"id": "hades", "title": "Hades", "source": "steam", "installed": true, "running": running}])
}

fn row_of(id: &str) -> String {
    format!("panel:toggle:list.{id}")
}
/// The Mods tab of three mods, with the first two on.
fn mods_tab() -> App {
    let mut app = on_tab(hades(false), HADES, Tab::Display);
    let entry = |id: &str| json!({"id": id, "label": id});
    let list = json!({"id": "list", "kind": "toggle_list", "orderable": true, "value": ["a", "b"],
        "entries": [entry("a"), entry("b"), entry("c")]});
    let page = json!({"sections": [{"surface": "panel", "tab": "mods", "id": "load",
        "revision": "r1", "items": [list]}]});
    told(&mut app, PanelThen::Page, page);
    press(&mut app, &Tab::Mods.key());
    app
}
fn drag(app: &mut App, from: &str, to: &str) {
    for event in [
        mods::Event::Start(row_of(from)),
        mods::Event::Drop(row_of(to)),
    ] {
        let _ = app.update(Message::Game(Msg::Mod(event)));
    }
}
/// Alt and an arrow on the focused row.
fn alt(app: &mut App, on: &str, arrow: Named) {
    app.focus.focus(row_of(on));
    let key = Key::Named(arrow);
    let event = iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::ArrowDown),
        location: keyboard::Location::Standard,
        modifiers: Modifiers::ALT,
        text: None,
        repeat: false,
    });
    let (status, window) = (iced::event::Status::Ignored, iced::window::Id::unique());
    let _ = app.update(mods::listen(event, status, window).unwrap());
}

#[test]
fn mods_send_the_enabled_ones_in_list_order_and_nothing_while_the_game_runs() {
    let shown: Vec<_> = layer_items(&mods_tab()).unwrap().0;
    let keys = shown.into_iter().map(|i| i.key);
    let toggles: Vec<_> = keys.filter(|k| k.contains(":toggle:")).collect();
    assert_eq!(toggles, ["a", "b", "c"].map(row_of));

    type Change = fn(&mut App);
    // Each on a tab of its own; none for the ones that leave the enabled mods as they were.
    let changes: [(&str, Change, Option<Value>); 6] = [
        (
            "on",
            |app| press(app, &row_of("c")),
            Some(json!(["a", "b", "c"])),
        ),
        ("a click", |app| drag(app, "a", "a"), Some(json!(["b"]))),
        (
            "dragged",
            |app| drag(app, "b", "a"),
            Some(json!(["b", "a"])),
        ),
        (
            "alt",
            |app| alt(app, "a", Named::ArrowDown),
            Some(json!(["b", "a"])),
        ),
        ("off the end", |app| alt(app, "a", Named::ArrowUp), None),
        ("one that is off", |app| drag(app, "c", "b"), None),
    ];
    for (way, change, sent) in changes {
        let mut app = mods_tab();
        change(&mut app);
        let sent = sent.map(|values| {
            let payload = json!({"game": "hades", "hostId": "local", "section": "load",
                "revision": "r1", "values": {"list": values}});
            ("page.set", payload)
        });
        assert_eq!(calls(), Vec::from_iter(sent), "{way}");

        let mut app = mods_tab();
        library(&mut app, hades(true));
        change(&mut app);
        assert!(calls().is_empty(), "{way}: a running game keeps its mods");
    }
}

/// The installer of a game of this device that has no Windows setup yet.
fn installer() -> App {
    let games = json!([{"id": "myst", "title": "Myst", "source": "local", "installed": true}]);
    let mut app = on_tab(games, "local:myst", Tab::Maintenance);
    press(&mut app, "panel:act:patch");
    let panel = app.panel.as_ref().unwrap();
    assert!(panel.maintenance.installer.is_some());
    app
}

#[test]
fn an_installer_runs_from_a_disc_and_starts_no_game() {
    let mut app = installer();
    let host = |app: &mut App, op, value| {
        let epoch = app.panel.as_ref().unwrap().maintenance.epoch;
        told(app, PanelThen::Maintenance(epoch, op), value);
    };
    let offered = crate::views::window::keys;
    host(
        &mut app,
        Op::LocalList,
        json!({"sessions": [], "games": []}),
    );
    host(&mut app, Op::DiscList, json!({"mounts": []}));

    press(&mut app, "panel:env:disc");
    host(&mut app, Op::PickDisc, json!({"path": "/isos/readme.txt"}));
    let error = |app: &App| app.panel.as_ref().unwrap().maintenance.error.clone();
    assert_eq!(
        error(&app).as_deref(),
        Some("Choose an ISO or IMG disc image")
    );
    press(&mut app, "panel:env:disc");
    host(&mut app, Op::PickDisc, json!({"path": "/isos/myst.iso"}));
    assert_eq!(focused(&app), "panel:env:confirm", "a mount is asked first");
    assert_eq!(offered(&app), ["panel:env:dismiss", "panel:env:confirm"]);
    press(&mut app, "panel:env:confirm");
    let disc = json!({"mountId": "d1", "mountPath": "/run/d1", "state": "mounted",
        "readonly": true, "canUnmount": true, "installers": ["/run/d1/setup.exe"]});
    host(&mut app, Op::Mount, json!({}));
    host(&mut app, Op::DiscList, json!({"mounts": [disc]}));
    assert!(offered(&app).contains(&"panel:env:unmount:d1".into()));
    assert!(!offered(&app).contains(&"panel:env:start-installer".into()));
    press(&mut app, "panel:env:disc-file:0");
    assert!(calls().is_empty(), "choosing runs nothing");

    press(&mut app, "panel:env:start-installer");
    press(&mut app, "panel:env:start-installer");
    let begin = json!({"name": "Myst", "source": "/run/d1/setup.exe", "gameId": "myst"});
    assert_eq!(
        calls(),
        [("local.installer.begin", begin)],
        "one press, one start"
    );
    let session = |state: &str| json!({"session": {"id": "s1", "state": state, "source": "/run/d1/setup.exe"}});
    host(&mut app, Op::Begin, session("running"));
    let actions = ["media", "stop-installer", "dismiss"].map(|k| format!("panel:env:{k}"));
    assert_eq!(offered(&app), actions);
    host(&mut app, Op::Session, session("awaitingExecutable"));
    assert!(!offered(&app).contains(&"panel:env:finish".into()));
    press(&mut app, "panel:env:choose-executable");
    host(
        &mut app,
        Op::PickExecutable,
        json!({"path": "/games/myst/myst.exe"}),
    );
    press(&mut app, "panel:env:finish");
    let finish = json!({"sessionId": "s1", "name": "Myst", "executable": "/games/myst/myst.exe",
        "cwd": "/games/myst", "args": []});
    assert_eq!(calls(), [("local.installer.finish", finish)]);
    host(&mut app, Op::Finish, json!({}));
    let panel = app.panel.as_ref().unwrap();
    assert!(panel.maintenance.installer.is_none(), "back in the panel");
    assert!(app.game.launch.is_none(), "nothing starts");
}

#[test]
fn an_unmounted_disc_takes_its_installer_out_of_the_form() {
    let mut app = installer();
    let host = |app: &mut App, op, value| {
        let epoch = app.panel.as_ref().unwrap().maintenance.epoch;
        told(app, PanelThen::Maintenance(epoch, op), value);
    };
    let disc = json!({"mountId": "d1", "mountPath": "/run/d1", "state": "mounted",
        "readonly": true, "canUnmount": true, "installers": ["/run/d1/setup.exe"]});
    host(&mut app, Op::LocalList, json!({}));
    host(&mut app, Op::DiscList, json!({"mounts": [disc]}));
    press(&mut app, "panel:env:disc-file:0");
    let chosen = |app: &App| app.panel.as_ref().unwrap().maintenance.installer.clone();
    assert_eq!(chosen(&app).as_deref(), Some("/run/d1/setup.exe"));
    press(&mut app, "panel:env:unmount:d1");
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert!(
        app.panel.is_some(),
        "Back leaves the question, not the form"
    );
    press(&mut app, "panel:env:unmount:d1");
    press(&mut app, "panel:env:confirm");
    host(&mut app, Op::Unmount, json!({}));
    host(&mut app, Op::DiscList, json!({"mounts": []}));
    assert_eq!(chosen(&app).as_deref(), Some(""));
}

#[test]
fn a_second_press_while_an_uninstall_runs_asks_and_sends_nothing() {
    let game = |installed: bool| {
        json!([{"id": "steam:620", "title": "Portal 2", "source": "steam", "source_id": "620",
            "installed": installed}])
    };
    let mut app = app_with(game(true));
    app.game.stores = vec![
        json!({"source": "steam", "identity": {"id": "steam", "name": "Steam"},
        "capabilities": {"supported": ["download", "update", "uninstall"]}}),
    ];
    app.game.stores_loaded = true;
    open(&mut app, "local:steam:620");
    let _ = open_panel(&mut app);
    press(&mut app, &Tab::Maintenance.key());
    calls();
    let jobs = |app: &mut App, state: &str| {
        let job = json!({"id": "u1", "title": "Portal 2", "kind": "uninstall", "store": "steam",
            "game_id": "steam:620", "phase": {"state": state}});
        let listed =
            downloads::Msg::Reply(Jobs::Listed("local".into()), Ok(json!({"jobs": [job]})));
        let _ = app.update(Message::Downloads(listed));
    };
    let ask = |app: &mut App| press(app, "panel:act:uninstall");
    let agree = |app: &mut App, reply| {
        let _ = app.update(Message::Window("dialog:confirm".into()));
        let _ = app.update(Message::Dialogs(dialogs::Msg::Uninstalled(
            "local:steam:620".into(),
            reply,
        )));
    };
    ask(&mut app);
    assert_eq!(app.route.modal, "uninstall-game");
    agree(&mut app, Ok(json!({"id": "u1"})));
    let sent = calls();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].0, "store.uninstall");
    let row = |app: &App, key: &str| layer_items(app).unwrap().0.iter().any(|i| i.key == key);
    for state in ["queued", "running"] {
        jobs(&mut app, state);
        assert!(!row(&app, "panel:act:uninstall"));
        // The row as it was before the job showed.
        ask(&mut app);
        assert!(app.route.modal.is_empty() && app.dialogs.open.is_none());
        assert!(calls().is_empty());
        assert!(app.panel.is_some(), "the panel stays");
    }
    jobs(&mut app, "completed");
    assert!(!row(&app, "panel:act:uninstall"));

    // The store finds it gone already: that is an answer, not a failure.
    library(&mut app, game(true));
    ask(&mut app);
    agree(&mut app, Err(json!({"code": "not-installed"})));
    assert_eq!(app.game.notice, Some(("Already uninstalled".into(), false)));
    assert!(app.route.modal.is_empty());
    library(&mut app, game(false));
    assert!(!row(&app, "panel:act:uninstall"));
}

#[test]
fn launch_arguments_save_one_a_line_and_a_bad_variable_is_kept_back() {
    use iced::widget::text_editor::{Action, Edit};
    let mut app = on_tab(hades(false), HADES, Tab::Advanced);
    let (arguments, variables) = (
        "compatibility.launch_arguments",
        "compatibility.environment_variables",
    );
    let define = |key| json!({"key": key, "label": key, "kind": "list", "scope": "game"});
    let known = json!({"definitions": [define(arguments), define(variables)]});
    told(&mut app, PanelThen::Definitions, known);
    told(&mut app, PanelThen::Values, json!({"values": {}}));
    calls();
    let instance = app.panel.as_ref().unwrap().instance;
    let write = |app: &mut App, key: &str, action, times: u64| {
        let _ = app.update(Message::Game(Msg::Edit(key.into(), action)));
        // The save 350 ms after the last change; an earlier one finds a newer text.
        if times > 1 {
            let _ = app.update(Message::Game(Msg::SaveLines(
                instance,
                key.into(),
                times - 1,
            )));
        }
        let _ = app.update(Message::Game(Msg::SaveLines(instance, key.into(), times)));
        calls()
    };
    let paste = |text: &str| Action::Edit(Edit::Paste(std::sync::Arc::new(text.into())));
    let saved = |key: &str, value: Value| {
        let payload = json!({"key": key, "scope": "game", "gameId": "hades", "value": value});
        vec![("settings.set", payload)]
    };
    let sent = write(&mut app, arguments, paste("-dx11\n\n  \n-name \"A B\""), 1);
    assert_eq!(sent, saved(arguments, json!(["-dx11", "-name \"A B\""])));

    let sent = write(&mut app, variables, paste("dxvk"), 1);
    assert!(sent.is_empty(), "not KEY=VALUE");
    let error = |app: &App| app.panel.as_ref().unwrap().error.clone();
    assert_eq!(error(&app).as_deref(), Some("Use KEY=VALUE, one per line"));
    assert_eq!(
        app.panel.as_ref().unwrap().editors[variables].text().trim(),
        "dxvk"
    );
    let _ = write(&mut app, variables, Action::SelectAll, 1);
    let sent = write(&mut app, variables, paste("DXVK_HUD=fps"), 2);
    assert_eq!(sent, saved(variables, json!(["DXVK_HUD=fps"])));

    // Cleared, the game follows the default again.
    let _ = write(&mut app, arguments, Action::SelectAll, 1);
    let sent = write(&mut app, arguments, Action::Edit(Edit::Delete), 1);
    assert_eq!(sent, saved(arguments, Value::Null));
}
