//! Headless renders of the group screens for the owner's review. Run with
//! `MYGS_SNAPSHOTS=<dir>`.
use super::tests::{app_with, home, status};
use super::*;
use crate::test_support::paint;

fn shot(dir: &str, name: &str, mut app: App, steps: &[Message]) {
    app.window_size = iced::Size::new(1280., 820.);
    for m in steps {
        let _ = app.update(m.clone());
    }
    paint(&app, &format!("{dir}/{name}.png"));
}

fn request(group: Option<&str>) -> Value {
    json!([{"request": "r1", "name": "Pixel 9", "kind": "phone", "choices": [17, 42, 88],
            "expires_in": 100, "group": group}])
}

#[test]
#[ignore = "writes PNGs to MYGS_SNAPSHOTS"]
fn group_snapshots() {
    let dir = std::env::var("MYGS_SNAPSHOTS").expect("set MYGS_SNAPSHOTS");
    std::fs::create_dir_all(&dir).unwrap();
    let alone = || app_with(status(Value::Null, json!([]), Value::Null));
    let member = || app_with(status(home(), json!([]), Value::Null));
    let p = |k: &str| Message::Devices(Msg::Press(k.into()));
    shot(&dir, "01-alone", alone(), &[]);
    shot(&dir, "02-member", member(), &[]);
    shot(&dir, "03-add-device", member(), &[p(ADD)]);
    let asking = json!({"request": "o1", "digits": 42, "to": "studybook", "expires_in": 110,
                        "refused": null});
    shot(
        &dir,
        "04-asking",
        app_with(status(Value::Null, json!([]), asking)),
        &[],
    );
    shot(
        &dir,
        "05-approve",
        app_with(status(home(), request(None), Value::Null)),
        &[],
    );
    let mut focused = app_with(status(home(), request(None), Value::Null));
    focused.input.mode = crate::input::InputMode::Controller;
    shot(&dir, "05b-approve-focus", focused, &[]);
    shot(
        &dir,
        "06-name-group",
        app_with(status(Value::Null, request(None), Value::Null)),
        &[],
    );
    shot(&dir, "07-rename-device", member(), &[p(RENAME_DEVICE)]);
    shot(&dir, "08-leave", member(), &[p(LEAVE)]);
    shot(
        &dir,
        "09-menu",
        member(),
        &[Message::Devices(Msg::Menu("device:member:den".into()))],
    );
    let refused = json!({"request": "o1", "digits": null, "to": "studybook", "expires_in": 0,
                         "refused": "busy"});
    shot(
        &dir,
        "10-refused",
        app_with(status(Value::Null, json!([]), refused)),
        &[],
    );
}
