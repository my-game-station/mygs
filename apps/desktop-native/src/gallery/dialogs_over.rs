//! The app's own dialogs: the app menu, exits, licences, uninstalls and the hosts' questions.
use super::*;
use crate::app::Section;
use crate::state::asks::{Then, Want, testing};
use crate::state::dialogs::Dialog;
use crate::state::settings_pages::Then as Page;
use crate::views::dialogs::{
    app::{self as dialogs, Msg},
    question,
};

pub const SCENES: &[Scene] = &[
    Scene("dialogs/app-menu", "*zh", |r| {
        r.shelf(20);
        r.pad("app-menu");
    }),
    Scene("dialogs/app-menu-playstation", "", |r| {
        r.shelf(20);
        r.app.family = "playstation".into();
        r.pad("app-menu");
    }),
    Scene("dialogs/exit", "ash", |r| {
        r.shelf(20);
        r.pad("app-menu");
        click(r, "exit-mygs");
    }),
    Scene("dialogs/exit-working", "", |r| {
        r.shelf(20);
        r.pad("app-menu");
        click(r, "exit-mygs");
        // Never pressed: the answer would really leave.
        r.app.dialogs.busy = true;
    }),
    Scene("dialogs/exit-unsaved", "a", |r| {
        over(r, Dialog::UnsavedExit { exit_mygs: true })
    }),
    Scene("dialogs/uninstall", "ash", |r| {
        uninstall(r, title(0), "local")
    }),
    Scene("dialogs/uninstall-long", "s", |r| {
        let mut game = title(0);
        game["title"] = json!(LONG);
        uninstall(r, game, "local");
    }),
    Scene("dialogs/uninstall-elsewhere", "", |r| {
        uninstall(r, title(2), "den")
    }),
    Scene("dialogs/uninstall-working", "", |r| {
        uninstall(r, title(0), "local");
        click(r, "confirm");
    }),
    Scene("dialogs/uninstall-failed", "a", |r| {
        uninstall(r, title(0), "local");
        click(r, "confirm");
        let error = Err(json!({"code": "client-running", "message": "Close Steam first"}));
        let Some(Dialog::Uninstall { game, .. }) = &r.app.dialogs.open else {
            panic!("the question is open")
        };
        let game = game.clone();
        r.send(Message::Dialogs(Msg::Uninstalled(game, error)));
    }),
    Scene("dialogs/bring-saves", "as", |r| {
        super::game_page::page(r, super::game_page::recomp());
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let now = now.unwrap().as_secs();
        let saves = |files: u64, ago: u64| {
            let bytes = files * 61_000;
            let found = json!({"files": files, "bytes": bytes, "newest": now - ago});
            crate::state::dialogs::FoundSaves::read(&found)
        };
        dialogs::open(
            &mut r.app,
            Dialog::BringSaves {
                game: "local:g05".into(),
                id: "g05".into(),
                name: "Clockwork Fen".into(),
                path: "/games/old".into(),
                token: "t".into(),
                found: saves(214, 7_300).unwrap(),
                existing: saves(3, 90_000),
            },
        );
    }),
    Scene("dialogs/remove-from-library", "a", |r| {
        super::game_page::page(r, title(4));
        dialogs::open(
            &mut r.app,
            Dialog::RemoveLocal {
                game: "local:g04".into(),
                id: "g04".into(),
                name: "Cinder Road".into(),
            },
        );
    }),
    Scene("dialogs/download-elsewhere", "a", |r| {
        r.boot();
        let mut away = title(3);
        away["store"] = json!("amazon");
        away["install_capabilities"] = json!(["install"]);
        r.read("den", true, vec![away]);
        r.art();
        r.open("den:g03");
        r.pad("confirm");
        assert!(dialogs::is_open(&r.app));
    }),
    Scene("dialogs/close-game", "a", |r| {
        super::game_page::page(r, title(0));
        r.library(LibraryMsg::NowPlaying(
            json!({"playing": [{"hostId": "local",
            "gameId": "g00", "device": HOST, "deviceId": "d", "yours": true}]}),
        ));
        r.press("game:close");
    }),
    Scene("dialogs/licence", "asz", |r| licence(r, true)),
    Scene("dialogs/licence-reading", "", |r| licence(r, false)),
    Scene("dialogs/diagnostics", "a", |r| {
        diagnostics(
            r,
            Ok(json!({"previewId": "p", "json": (0..40).map(|i| {
            format!("  \"line{i}\": \"a value that this report holds\",")
        }).collect::<Vec<_>>().join("\n")})),
        );
    }),
    Scene("dialogs/diagnostics-preparing", "", |r| {
        r.shelf(5);
        let task = dialogs::diagnostics(&mut r.app);
        r.keep(task);
    }),
    Scene("dialogs/diagnostics-failed", "", |r| {
        diagnostics(r, Err(json!({"message": "No answer"})));
    }),
    Scene("dialogs/extension-launcher", "a", |r| launcher(r, false)),
    Scene("dialogs/extension-launcher-danger", "", |r| {
        launcher(r, true)
    }),
    // Questions the hosts ask.
    Scene("dialogs/question", "*zh", |r| {
        super::game_page::page(r, title(0));
        super::ask(r, "local", super::game_page::saves("window"));
    }),
    Scene("dialogs/question-before-play", "a", |r| {
        let mut game = title(0);
        game["asks"] = json!(true);
        super::game_page::page(r, game);
        r.press("game:play");
        let mut ask = testing::fixture()["asks"][0].clone();
        ask["game"] = json!("g00");
        ask["game_title"] = json!("Amber Tide");
        let reply = Ok(json!({ "ask": ask }));
        r.send(Message::Asks(question::Msg::Reply(Then::Launch(1), reply)));
    }),
    Scene("dialogs/question-locked", "a", |r| {
        r.shelf(5);
        let mut ask = testing::fixture()["asks"][1].clone();
        ask["game"] = json!("g02");
        let Then::Listed { epoch, .. } = r.app.asks.list("den", None, r.app.language).then else {
            unreachable!()
        };
        let want = Some(Want::Refused("g02".into()));
        let reply = Ok(json!({ "asks": [ask] }));
        let then = Then::Listed {
            host: "den".into(),
            epoch,
            want,
        };
        r.send(Message::Asks(question::Msg::Reply(then, reply)));
    }),
    Scene("dialogs/question-items", "asz", items),
    Scene("dialogs/question-long", "as", |r| {
        r.shelf(5);
        let choices = json!([{"id": "default", "role": "safe", "default": true,
                "label": "Use the default compatibility tool for this game from now onward"},
            {"id": "download", "label": "Download GE-Proton 10-20261211 to this device right away"},
            {"id": "cancel", "label": "Cancel"}]);
        let mut ask = testing::served("long", Some("g00"), "window", choices);
        ask["question"]["title"] = json!("GE-Proton 10-20261211 is not installed on this device");
        ask["question"]["body"] = json!(LONG);
        super::ask(r, "local", ask);
    }),
    Scene("dialogs/question-refused", "a", |r| {
        super::game_page::page(r, title(0));
        super::ask(r, "local", super::game_page::saves("window"));
        r.pad("confirm");
        let then = Then::Answered(("local".into(), "saves".into()));
        let refused = Err(json!({"code": "storage"}));
        r.send(Message::Asks(question::Msg::Reply(then, refused)));
        let again = json!({"ask": super::game_page::saves("window")});
        let then = Then::Read(("local".into(), "saves".into()));
        r.send(Message::Asks(question::Msg::Reply(then, Ok(again))));
    }),
    Scene("dialogs/saves-kept", "as", |r| {
        over(
            r,
            Dialog::SavesKept {
                path: "/home/player/.local/share/mygs/kept-saves/amber-tide-\
            2026-12-20"
                    .into(),
            },
        );
    }),
];

fn over(r: &mut Room, dialog: Dialog) {
    r.shelf(20);
    dialogs::open(&mut r.app, dialog);
}

fn click(r: &mut Room, choice: &str) {
    r.send(Message::Window(format!("dialog:{choice}")));
}

fn uninstall(r: &mut Room, game: Value, host: &str) {
    r.boot();
    let key = format!("{host}:{}", game["id"].as_str().unwrap());
    let mut game = game;
    game["install_size"] = json!(21_474_836_480_u64);
    game["store"] = json!(if host == "den" { "gog" } else { "steam" });
    game["install_capabilities"] = json!(["install", "uninstall"]);
    r.read(host, true, vec![game]);
    r.art();
    r.open(&key);
    r.pad("menu");
    r.press("panel:tab:maintenance");
    r.press("panel:act:uninstall");
    assert_eq!(r.app.route.modal, "uninstall-game");
}

fn licence(r: &mut Room, read: bool) {
    r.shelf(5);
    r.send(Message::Open(Section::Settings));
    r.send(Message::Input(InputMode::Controller));
    let task = prefs::choose(&mut r.app, "About");
    r.keep(task);
    r.focus("settings:about:0");
    r.pad("confirm");
    if read {
        r.send(Message::Dialogs(Msg::LicenseRead(0)));
    }
}

fn diagnostics(r: &mut Room, reply: Result<Value, Value>) {
    r.shelf(5);
    let task = dialogs::diagnostics(&mut r.app);
    r.keep(task);
    let Some(Dialog::Diagnostics { request, .. }) = r.app.dialogs.open else {
        unreachable!()
    };
    r.send(Message::Dialogs(Msg::DiagnosticsPreview(request, reply)));
}

/// A button of an extension's page that starts its own launcher.
fn launcher(r: &mut Room, danger: bool) {
    super::settings_pages::extensions(r, vec![super::settings_pages::fernport()]);
    super::settings_pages::press(r, "settings:page:extension:fernport");
    let page = json!({"page": {"launcher_game": "fernport:launcher", "revision": "r0",
        "sections": [{"id": "s", "title": "Launcher", "surface": "panel", "items": [
            {"kind": "button", "id": "launch", "label": "Open launcher", "launch": true,
                "danger": danger, "confirm": "It opens in its own window."}]}]}});
    super::settings_pages::said(r, Page::Detail("fernport".into(), false), page);
    super::settings_pages::press(r, "settings:page:extension-field:0:0");
    assert!(matches!(
        r.app.dialogs.open,
        Some(Dialog::ExtensionLauncher { .. })
    ));
}

/// A question with a text and a choice to fill in.
pub fn items(r: &mut Room) {
    r.shelf(5);
    let mut ask = testing::fixture()["asks"][2].clone();
    let size = json!({"id": "size", "label": "Size", "kind": "choice", "default": "s",
        "options": [{"value": "s", "label": "Small"}, {"value": "l", "label": "Large"}]});
    ask["question"]["items"].as_array_mut().unwrap().push(size);
    super::ask(r, "local", ask);
    assert!(dialogs::is_open(&r.app));
}
