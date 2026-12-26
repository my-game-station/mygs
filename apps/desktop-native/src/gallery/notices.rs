//! The notifications panel and the banners.
use super::*;
use crate::state::asks::testing;
use crate::state::banners::Severity;
use crate::state::notices::Then;
use crate::views::notifications::Msg;

pub const SCENES: &[Scene] = &[
    Scene("notifications/list", "*mzh", |r| {
        many(r);
        older(r);
        r.pad("notifications");
        // The first one waits for an answer: its edge says so, not the focus.
        r.pad("down");
    }),
    Scene("notifications/empty", "ash", |r| {
        r.shelf(20);
        r.pad("notifications");
    }),
    Scene("notifications/one", "", |r| {
        r.shelf(20);
        told(r, vec![event("a", "Amber Tide is ready", "g00")]);
        r.pad("notifications");
    }),
    Scene("notifications/long", "as", |r| {
        r.shelf(20);
        let mut long = event("a", LONG, "g00");
        long["body"] = json!(format!("{LONG}. {LONG}."));
        told(r, vec![long]);
        r.pad("notifications");
    }),
    Scene("notifications/question", "ah", |r| {
        questions(r);
        r.pad("notifications");
    }),
    Scene("notifications/clear-focus", "h", |r| {
        many(r);
        older(r);
        r.pad("notifications");
        r.focus("notif:clear");
    }),
    Scene("notifications/over-game", "", |r| {
        super::game_page::page(r, title(0));
        told(r, vec![event("a", "Dust Parade is ready", "g08")]);
        r.pad("notifications");
    }),
    Scene("notifications/toast", "*", |r| {
        r.shelf(20);
        told(r, vec![event("a", "Amber Tide is ready", "g00")]);
    }),
    Scene("notifications/toast-hover", "", |r| {
        r.shelf(20);
        told(r, vec![event("a", "Amber Tide is ready", "g00")]);
        r.send(Message::Input(InputMode::Mouse));
    }),
    Scene("notifications/toasts-three", "as", many),
    Scene("notifications/toast-warning", "a", |r| {
        r.shelf(20);
        r.app.notify("Could not save", Severity::Warning, None);
        r.app.notify("The disk is full", Severity::Error, None);
        r.send(Message::Unhover(String::new()));
    }),
    Scene("notifications/toast-long", "as", |r| {
        r.shelf(20);
        r.app.notify(LONG, Severity::Info, None);
        r.send(Message::Unhover(String::new()));
    }),
    Scene("notifications/toast-question", "as", questions),
    Scene("notifications/toast-question-keyboard", "", |r| {
        questions(r);
        r.send(Message::Input(InputMode::Keyboard));
    }),
    Scene("notifications/toast-question-long", "as", |r| {
        r.shelf(20);
        let choices = json!([{"id": "a", "label": "Keep the saves from this device", "default": true},
            {"id": "b", "label": "Use the saves from the cloud"}]);
        let mut ask = testing::served("long", Some("g00"), "toast", choices);
        ask["question"]["title"] = json!("Which saves?");
        super::ask(r, "local", ask);
    }),
    Scene("notifications/toast-join", "a", |r| {
        use crate::views::devices::Msg as Devices;
        r.shelf(20);
        told(r, vec![join()]);
        let status = json!({"me": {"id": "me", "name": HOST}, "outgoing": null, "offline": false,
            "group": {"id": "g", "name": "Home", "members": [{"id": "me", "name": HOST,
                "kind": "computer", "online": true, "this": true}]},
            "incoming": [{"request": REQUEST, "name": "Pocket Phone", "kind": "phone",
                "choices": [17, 42, 88], "expires_in": 100}]});
        r.send(Message::Devices(Devices::Status(Ok(status))));
        r.send(Message::Unhover(String::new()));
    }),
    Scene("notifications/toast-app-update", "as", |r| {
        r.shelf(20);
        r.app_update(None);
        r.send(Message::Unhover(String::new()));
    }),
    Scene("notifications/app-update", "a", |r| {
        r.shelf(20);
        r.app_update(None);
        r.pad("notifications");
    }),
    Scene("notifications/toast-update", "", |r| {
        r.shelf(20);
        told(r, vec![update()]);
    }),
];

const REQUEST: &str = "0123456789abcdef0123456789abcdef";

fn note(id: &str, kind: &str, title: &str, action: Value) -> Value {
    json!({"id": id, "kind": kind, "severity": "info", "title": title, "body": "",
        "action": action, "count": 1, "resolved": false, "presented": false})
}
pub fn event(id: &str, title: &str, game: &str) -> Value {
    note(
        id,
        "event",
        title,
        json!({"kind": "open_game", "target": game}),
    )
}
fn join() -> Value {
    let action = json!({"kind": "group_join", "target": REQUEST});
    let mut note = note("j", "needs_owner", "Join request", action);
    note["body"] = json!("Pocket Phone wants to join");
    note
}
fn update() -> Value {
    let target = json!({"id": "fernport", "tag": "v0.7.0", "version": "0.7.0", "agreed": "abc"});
    let action = json!({"kind": "extension_update", "target": target});
    let mut note = note("u", "update", "Fernport 0.7.0 is available", action);
    note["body"] = json!("Stable channel");
    note
}

/// What this host held back, as its poll brings it.
pub fn told(r: &mut Room, rows: Vec<Value>) {
    r.send(Message::Notifications(Msg::Poll));
    let reply = Ok(json!({ "notifications": rows }));
    r.send(Message::Notifications(Msg::Reply(Then::Pending, reply)));
    assert!(!r.app.banners.items.is_empty());
}

/// Every kind of entry, two of them about one game.
fn many(r: &mut Room) {
    r.shelf(20);
    let mut sign_in = note("s", "needs_owner", "Steam needs you", Value::Null);
    sign_in["body"] = json!("Sign in to finish the install");
    sign_in["severity"] = json!("warning");
    let mut old = note("o", "event", "Library updated", Value::Null);
    old["count"] = json!(4);
    told(
        r,
        vec![
            old,
            event("a", "Amber Tide is ready", "g00"),
            event("b", "Amber Tide was updated", "g00"),
            event("c", "Dust Parade is ready", "g08"),
            note("d", "event", "Den is online", Value::Null),
            update(),
            sign_in,
        ],
    );
}

/// The entries came over several days, not all just now.
fn older(r: &mut Room) {
    let hours = [0., 0.1, 3., 26., 28., 75., 220.];
    for (item, hours) in r.app.banners.items.iter_mut().zip(hours) {
        item.time -= hours * 3_600_000.;
    }
}

fn questions(r: &mut Room) {
    r.shelf(20);
    let mut usb = testing::fixture()["asks"][3].clone();
    usb["question"]["body"] = json!("Name reported by the device");
    super::ask(r, "local", usb);
}
