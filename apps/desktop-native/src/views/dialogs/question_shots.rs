//! Headless renders of the questions for review, from data shaped as the host serves it. Run
//! with `MYGS_SNAPSHOTS=<dir>`.
use super::tests::{HADES, app, lists, open_page, served};
use super::*;
use crate::i18n::Language;
use crate::input::InputMode;
use crate::test_support::{cover, logo, paint};
use crate::views::devices::Msg as Devices;
use crate::views::library::Msg as LibraryMsg;
use serde_json::json;

const REQUEST: &str = "0123456789abcdef0123456789abcdef";

fn ready(language: Language) -> App {
    let mut app = app();
    app.language = language;
    app.family = "xbox".into();
    let keys: Vec<String> = app.library.games.iter().map(|g| g.key()).collect();
    for (i, key) in keys.into_iter().enumerate() {
        let art = Ok(json!({"dataUrl": cover(i as u8)}));
        let _ = app.update(Message::Library(LibraryMsg::Cover(key, art)));
    }
    crate::views::library::restore_focus(&mut app);
    app
}

/// A question as the host words it in the app's language.
fn worded(app: &App, english: Value, arabic: Value) -> Value {
    if app.language == Language::Ar {
        arabic
    } else {
        english
    }
}

fn usb(app: &App) -> Value {
    let words = json!([
        "Tablet wants to use Sample Wheel",
        "Name reported by the device",
        "Deny",
        "Allow"
    ]);
    let arabic = json!([
        "Tablet يريد استخدام Sample Wheel",
        "الاسم كما أبلغ عنه الجهاز",
        "رفض",
        "السماح"
    ]);
    let w = worded(app, words, arabic);
    let mut ask = served(
        "usb",
        None,
        "toast",
        json!([{"id": "deny", "label": w[2], "role": "safe", "default": true},
               {"id": "allow", "label": w[3]}]),
    );
    ask["question"]["title"] = w[0].clone();
    ask["question"]["body"] = w[1].clone();
    ask
}

fn saves(app: &App, present: &str) -> Value {
    let words = json!([
        "Latest progress is not uploaded",
        "Upload first",
        "Delete saves"
    ]);
    let arabic = json!(["لم يُرفع آخر تقدّم", "الرفع أولًا", "حذف ملفات الحفظ"]);
    let w = worded(app, words, arabic);
    let mut ask = served(
        "saves",
        Some(HADES),
        present,
        json!([{"id": "upload", "label": w[1], "role": "safe", "default": true},
               {"id": "delete", "label": w[2], "role": "danger"}]),
    );
    ask["game_title"] = json!("Hades");
    ask["created"] = json!(1_766_390_300_000_u64);
    ask["question"]["title"] = w[0].clone();
    ask
}

fn join(app: &mut App) {
    use crate::views::notifications::Msg as Notices;
    let pending = json!({"notifications": [{"id": "j", "kind": "needs_owner",
        "title": "Join request", "body": "OPPO Reno11 wants to join", "resolved": false,
        "action": {"kind": "group_join", "target": REQUEST}}]});
    let then = crate::state::notices::Then::Pending;
    let _ = app.update(Message::Notifications(Notices::Reply(then, Ok(pending))));
    let status = json!({"me": {"id": "me", "name": "GamingPc"},
        "group": {"id": "g", "name": "Home", "members": [
            {"id": "me", "name": "GamingPc", "kind": "computer", "online": true, "this": true},
            {"id": "den", "name": "Den", "kind": "computer", "online": true}]},
        "incoming": [{"request": REQUEST, "name": "OPPO Reno11", "kind": "phone",
                      "choices": [17, 42, 88], "expires_in": 100}],
        "outgoing": null, "offline": false});
    let _ = app.update(Message::Devices(Devices::Status(Ok(status))));
    let _ = app.update(Message::Tick(std::time::Instant::now()));
}

fn page(app: &mut App) {
    let key = format!("local:{HADES}");
    open_page(app, key.clone());
    crate::views::library::logo::show(app, &key, logo());
}

fn select(app: &mut App) {
    let _ = app.update(Message::Navigate(app.input.mode, "notifications"));
    assert!(notifications_view::open(app));
}

#[test]
#[ignore = "writes PNGs to MYGS_SNAPSHOTS"]
fn question_snapshots() {
    use Language::{Ar, En};
    let dir = std::env::var("MYGS_SNAPSHOTS").expect("set MYGS_SNAPSHOTS");
    std::fs::create_dir_all(&dir).unwrap();
    let shot = |a: &App, name: &str| paint(a, &format!("{dir}/{name}.png"));

    for (language, names) in [
        (En, ["01-toast-library", "02-list-after-select"]),
        (Ar, ["11-arabic-toast", "12-arabic-list"]),
    ] {
        let mut a = ready(language);
        let asks = vec![usb(&a), saves(&a, "toast_open")];
        lists(&mut a, "local", None, asks);
        shot(&a, names[0]);
        let gone = crate::state::downloads::Job {
            kind: "uninstall".into(),
            state: "completed".into(),
            title: Some("Tunic".into()),
            ..Default::default()
        };
        let (words, _) = crate::state::downloads::finishes::notice(language, &gone).unwrap();
        a.notify(&words, Severity::Info, None);
        select(&mut a);
        shot(&a, names[1]);
    }
    let mut a = ready(En);
    page(&mut a);
    let asks = vec![usb(&a), saves(&a, "toast_open")];
    lists(&mut a, "local", None, asks);
    select(&mut a);
    shot(&a, "23-list-game-page");
    for (language, name) in [(En, "03-saves-window"), (Ar, "13-arabic-window")] {
        let mut a = ready(language);
        page(&mut a);
        let ask = saves(&a, "window");
        lists(&mut a, "local", None, vec![ask]);
        shot(&a, name);
    }

    let mut a = ready(En);
    let mut ask = crate::state::asks::testing::fixture()["asks"][1].clone();
    ask["game"] = json!(HADES);
    let want = Some(Want::Refused(HADES.into()));
    lists(&mut a, "den", want, vec![ask]);
    shot(&a, "04-locked-choice");

    let mut a = ready(En);
    page(&mut a);
    let mut ask = saves(&a, "toast_open");
    ask["hold"] = json!(true);
    lists(&mut a, "local", None, vec![ask]);
    shot(&a, "05-game-page-line");

    let mut a = ready(En);
    let mut ask = crate::state::asks::testing::fixture()["asks"][2].clone();
    ask["question"]["items"].as_array_mut().unwrap().push(json!(
        {"id": "size", "label": "Size", "kind": "choice", "default": "s",
         "options": [{"value": "s", "label": "Small"}, {"value": "l", "label": "Large"}]}));
    lists(&mut a, "local", None, vec![ask]);
    shot(&a, "06-window-items");

    for (language, names) in [
        (En, ["07-join-toast", "08-join-numbers"]),
        (Ar, ["14-arabic-join-toast", "15-arabic-join-numbers"]),
    ] {
        let mut a = ready(language);
        join(&mut a);
        shot(&a, names[0]);
        let _ = a.update(Message::BannerAct("host-j".into(), 0));
        assert_eq!(a.route.modal, "join-request");
        a.input.mode = InputMode::Controller;
        shot(&a, names[1]);
    }

    let mut a = ready(En);
    let mut ask = served(
        "long",
        Some(HADES),
        "window",
        json!([{"id": "default", "role": "safe", "default": true,
                "label": "Use the default compatibility tool for this game from now onward"},
               {"id": "download",
                "label": "Download Proton-Fixtures 11.0-20261211 to this device right away"},
               {"id": "cancel", "label": "Cancel"}]),
    );
    ask["question"]["title"] = json!("Proton-Fixtures 11.0-20261211 is not installed");
    lists(&mut a, "local", None, vec![ask]);
    shot(&a, "18-long-window");
    let mut a = ready(En);
    let mut ask = served(
        "long",
        Some(HADES),
        "toast",
        json!([{"id": "a", "label": "Keep the saves from GamingPc", "default": true},
               {"id": "b", "label": "Use the saves from the cloud"}]),
    );
    ask["question"]["title"] = json!("Which saves?");
    lists(&mut a, "local", None, vec![ask]);
    shot(&a, "19-long-toast");
    select(&mut a);
    shot(&a, "20-long-list");
    let mut a = ready(En);
    page(&mut a);
    for game in &mut a.library.games {
        game.raw["asks"] = json!(true);
    }
    let _ = a.update(Message::Game(crate::views::game::Msg::Press(
        "game:play".into(),
    )));
    let ask = super::tests::before();
    let _ = a.update(Message::Asks(Msg::Reply(
        Then::Launch(1),
        Ok(json!({ "ask": ask })),
    )));
    assert_eq!(a.route.modal, "question");
    a.input.mode = InputMode::Controller;
    shot(&a, "22-before-play");

    let mut a = ready(En);
    a.input.mode = InputMode::Keyboard;
    let ask = usb(&a);
    lists(&mut a, "local", None, vec![ask]);
    shot(&a, "21-toast-keyboard");
}
