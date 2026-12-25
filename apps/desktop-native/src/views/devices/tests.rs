use super::*;
use dialog::{CANCEL, FIELD};
use join::{CONTINUE, PICK, REJECT};

pub(super) fn status(group: Value, incoming: Value, outgoing: Value) -> Value {
    json!({"me": {"id": "me", "name": "GamingPc", "kind": "computer"}, "group": group,
           "incoming": incoming, "outgoing": outgoing, "offline": false})
}

pub(super) fn home() -> Value {
    json!({"id": "g", "name": "Home", "members": [
        {"id": "me", "name": "GamingPc", "kind": "computer", "online": true, "this": true},
        {"id": "den", "name": "Den", "kind": "computer", "online": true},
        {"id": "ph", "name": "Pixel", "kind": "phone", "online": false},
    ]})
}

fn nearby_rows() -> Value {
    json!({"rows": [
        {"type": "device", "device_id": "d1", "name": "studybook", "kind": "computer"},
        {"type": "group", "group_id": "g2", "group_name": "Sam", "devices": 3},
    ]})
}

pub(super) fn app_with(status: Value) -> App {
    let mut app = App::default();
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"view": "grid", "favorites": [], "hidden": []},
        "profiles": [{"id": "den", "name": "Den"}],
        "localAvailable": true,
        "localHostName": "GamingPc",
    }))));
    let _ = app.update(Message::Open(Section::Devices));
    let _ = app.update(Message::Devices(Msg::Status(Ok(status))));
    let _ = app.update(Message::Devices(Msg::Nearby(Ok(nearby_rows()))));
    app
}

fn keys(app: &App) -> Vec<String> {
    layout(app).into_iter().map(|(k, ..)| k).collect()
}

/// Den's page with a stream setting of twelve steps, the tenth chosen.
pub(crate) fn streaming() -> App {
    let mut app = member();
    app.settings["reducedMotion"] = json!(true);
    app.input.mode = InputMode::Controller;
    let _ = app.update(Message::Devices(Msg::Press("device:member:den".into())));
    let steps: Vec<_> = (0..11).map(|n| n * 5).collect();
    let field = json!({"key": "streaming.bitrate", "label": "Bitrate", "steps": steps});
    let reply = json!({"ok": true, "fields": [field], "values": {"streaming.bitrate": 40}});
    let _ = app.update(Message::Devices(Msg::Stream(1, stream::Op::Get, Ok(reply))));
    app
}

fn alone() -> App {
    app_with(status(Value::Null, json!([]), Value::Null))
}

pub(crate) fn member() -> App {
    app_with(status(home(), json!([]), Value::Null))
}

#[test]
fn alone_shows_not_in_a_group_and_nearby() {
    let app = alone();
    assert!(app.devices.open);
    assert_eq!(
        keys(&app),
        [MORE, "device:local", "devices:near:d1", "devices:near:g2"]
    );
    assert!(app.devices.group.group.is_none());
    assert_eq!(list(&app)[0].name, "GamingPc");
}

#[test]
fn member_sees_only_device_rows_in_nearby() {
    let mut app = member();
    let page = keys(&app);
    assert_eq!(
        page,
        [
            ADD,
            MORE,
            "device:local",
            "device:member:den",
            "device:member:ph"
        ]
    );
    let _ = app.update(Message::Devices(Msg::Press(ADD.into())));
    let shown = window(&app).unwrap();
    assert!(format!("{:?}", shown.body).contains("studybook"));
    let keys = crate::views::window::keys(&app);
    assert_eq!(keys.iter().filter(|k| k.starts_with(NEAR)).count(), 1);
}

/// Renaming and leaving are behind More, and a closed menu leaves focus there.
#[test]
fn more_names_and_leaves_the_group() {
    let mut app = member();
    app.input.mode = InputMode::Controller;
    let open = |app: &mut App| {
        app.focus.focus(MORE);
        let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
        assert_eq!(app.route.modal, MENU);
        action_menu(app).unwrap().items
    };
    let labels: Vec<_> = open(&mut app).into_iter().map(|item| item.label).collect();
    assert_eq!(labels, ["Rename device", "Rename group", "Leave group"]);
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert_eq!(app.focus.focused.as_deref(), Some(MORE));
    open(&mut app);
    for action in ["down", "down", "confirm"] {
        let _ = app.update(Message::Navigate(InputMode::Controller, action));
    }
    assert_eq!(app.focus.focused.as_deref(), Some(CANCEL), "it asks first");
    let mut app = alone();
    assert_eq!(open(&mut app).len(), 1, "alone there is only its own name");
}

/// It opens on this device until it is known which controllers there are, then on the first.
#[test]
fn the_page_opens_on_the_first_controller() {
    let mut app = member();
    let focused = |app: &App| app.focus.focused.clone().unwrap_or_default();
    assert_eq!(focused(&app), "device:local");
    said::pads(
        &mut app,
        "local",
        json!([{"id": "1", "family": "dualsense", "name": "Pad"}]),
    );
    assert_eq!(focused(&app), "pad:local:1");
    app.input.mode = InputMode::Controller;
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    assert_eq!(focused(&app), "device:local");
}

#[test]
fn approver_focus_starts_on_first_choice_and_b_keeps_the_request() {
    let request = json!([{"request": "r1", "name": "Pixel 9", "kind": "phone",
                          "choices": [17, 42, 88], "expires_in": 100}]);
    let mut app = app_with(status(home(), request, Value::Null));
    app.input.mode = InputMode::Controller;
    assert_eq!(app.route.modal, "join-request");
    assert_eq!(app.focus.focused, Some(format!("{PICK}0")));
    assert!(crate::views::window::keys(&app).contains(&REJECT.to_owned()));
    // Down leaves the numbers for Reject, and up comes back.
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    assert_eq!(app.focus.focused.as_deref(), Some(REJECT));
    let _ = app.update(Message::Navigate(InputMode::Controller, "up"));
    assert_eq!(app.focus.focused, Some(format!("{PICK}0")));
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert!(app.devices.dialog.is_none() && app.route.modal.is_empty());
    assert_eq!(
        app.devices.group.incoming.len(),
        1,
        "the request keeps waiting"
    );
    assert!(app.devices.dismissed.contains("r1"));
    // A read does not bring it back; its notification does.
    let _ = app.update(Message::Devices(Msg::Tick));
    assert!(app.devices.dialog.is_none());
    let _ = open_join(&mut app, "r1".into());
    assert_eq!(app.route.modal, "join-request");
    // A click beside the card leaves it waiting too.
    let _ = app.update(Message::Devices(Msg::Press(CANCEL.into())));
    let _ = app.update(Message::Devices(Msg::Tick));
    assert!(app.devices.dialog.is_none());
}

#[test]
fn requester_shows_digits_and_cancel() {
    let outgoing = json!({"request": "o1", "digits": 42, "to": "studybook",
                          "expires_in": 110, "refused": null});
    let mut app = app_with(status(Value::Null, json!([]), outgoing));
    assert_eq!(app.route.modal, "join-asking");
    assert_eq!(app.focus.focused.as_deref(), Some(CANCEL));
    let d = app.devices.dialog.as_ref().unwrap();
    assert_eq!(join::title(&app, d), "Pick 42 on studybook");
    let _ = app.update(Message::Devices(Msg::Press(CANCEL.into())));
    assert!(app.devices.dialog.is_none() && app.devices.group.outgoing.is_none());
}

#[test]
fn member_page_has_remove_and_no_rename() {
    let mut app = member();
    let _ = app.update(Message::Devices(Msg::Press("device:member:den".into())));
    assert_eq!(app.devices.detail.as_deref(), Some("member:den"));
    let page = keys(&app);
    assert!(page.contains(&REMOVE_ASK.to_owned()));
    assert!(page.contains(&BROWSE.to_owned()));
    assert!(!page.iter().any(|k| k.contains("rename")));
    let _ = app.update(Message::Devices(Msg::Press(REMOVE_ASK.into())));
    assert_eq!(app.route.modal, "remove-device");
    assert_eq!(
        app.focus.focused.as_deref(),
        Some(CANCEL),
        "the safe choice first"
    );
}

#[test]
fn leave_group_opens_on_cancel() {
    let mut app = member();
    let _ = app.update(Message::Devices(Msg::Press(LEAVE.into())));
    assert_eq!(app.route.modal, "leave-group");
    assert_eq!(app.focus.focused.as_deref(), Some(CANCEL));
}

#[test]
fn group_name_defaults_to_home() {
    let request = json!([{"request": "r1", "name": "studybook", "kind": "computer",
                          "choices": [5, 50, 95], "expires_in": 100}]);
    let mut app = app_with(status(Value::Null, request, Value::Null));
    let d = app.devices.dialog.as_ref().unwrap();
    assert!(d.naming);
    assert_eq!(d.draft, "Home");
    assert_eq!(app.focus.focused.as_deref(), Some(CONTINUE));
    assert_eq!(crate::views::window::keys(&app), [FIELD, CONTINUE]);
    // Done on the on-screen keyboard only moves on to Continue.
    app.focus.focus(FIELD);
    crate::osk::open(&mut app, FIELD.into());
    let _ = crate::osk::press(&mut app, crate::osk::Key::Done);
    assert!(app.typing.is_none() && app.devices.dialog.as_ref().unwrap().naming);
    assert_eq!(app.focus.focused.as_deref(), Some(CONTINUE));
    let _ = app.update(Message::Devices(Msg::Press(CONTINUE.into())));
    assert_eq!(app.focus.focused, Some(format!("{PICK}0")));
    assert!(!app.devices.dialog.as_ref().unwrap().naming);
}

/// Continue and what follows it lie in one place, for the mouse and for the pad's focus.
#[test]
fn a_double_press_on_continue_neither_picks_a_number_nor_rejects() {
    let request = json!([{"request": "r1", "name": "studybook", "kind": "computer",
                          "choices": [5, 50, 95], "expires_in": 100}]);
    let start = std::time::Instant::now();
    let first = format!("{PICK}0");
    let click = |key: &str| Message::Window(key.into());
    let pad = || Message::Pad("confirm", "xbox");
    let ways = [
        (click(CONTINUE), click(REJECT)),
        (click(CONTINUE), click(&first)),
        (pad(), pad()),
    ];
    for (on, second) in ways {
        let mut app = app_with(status(Value::Null, request.clone(), Value::Null));
        app.input.mode = InputMode::Controller;
        let send = |app: &mut App, message: &Message, after| {
            let at = start + std::time::Duration::from_millis(after);
            let _ = app.update_at(message.clone(), Some(at));
        };
        let busy = |app: &App| app.devices.dialog.as_ref().unwrap().busy;
        send(&mut app, &on, 1000);
        assert!(!app.devices.dialog.as_ref().unwrap().naming);
        send(&mut app, &second, 1200);
        assert!(!busy(&app), "{second:?}");
        send(&mut app, &second, 1400);
        assert!(busy(&app), "{second:?}");
    }
}

#[test]
fn done_with_no_name_stays_in_the_box() {
    let request = json!([{"request": "r1", "name": "studybook", "kind": "computer",
                          "choices": [5, 50, 95], "expires_in": 100}]);
    let mut app = app_with(status(Value::Null, request, Value::Null));
    app.focus.focus(FIELD);
    let _ = app.update(Message::Devices(Msg::Input(" ".into())));
    let _ = app.update(Message::Devices(Msg::Named));
    assert_eq!(app.focus.focused.as_deref(), Some(FIELD));
}

#[test]
fn switching_input_never_changes_the_devices_layout() {
    let mut app = member();
    let boxes = |app: &App| crate::input::layout_boxes(view(app));
    let _ = app.update(Message::Input(InputMode::Mouse));
    let _ = app.update(Message::Hover("device:member:den".into()));
    let mouse = boxes(&app);
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    assert_eq!(mouse, boxes(&app));
}

#[test]
fn a_pick_marks_its_circle_and_waits() {
    let request = json!([{"request": "r1", "name": "Pixel 9", "kind": "phone",
                          "choices": [17, 42, 88], "expires_in": 100}]);
    let mut app = app_with(status(home(), request, Value::Null));
    let _ = app.update(Message::Devices(Msg::Press(format!("{PICK}1"))));
    let d = app.devices.dialog.as_ref().unwrap();
    assert!(d.busy);
    assert_eq!(d.picked, Some(format!("{PICK}1")));
    assert!(dialog::refused(&mut app, "Try again"));
    assert_eq!(app.devices.dialog.as_ref().unwrap().picked, None);
}

#[test]
fn a_refused_removal_goes_back_to_cancel() {
    let mut app = member();
    for key in ["device:member:den", REMOVE_ASK, dialog::SAVE] {
        let _ = app.update(Message::Devices(Msg::Press(key.into())));
    }
    let refused = Ok(json!({"ok": false, "error": "busy"}));
    let op = GroupOp::Remove("den".into());
    let _ = app.update(Message::Devices(Msg::Done(op, refused)));
    assert_eq!(app.focus.focused.as_deref(), Some(CANCEL));
    let words = &app.devices.dialog.as_ref().unwrap().error;
    let own = crate::i18n::t(app.language, "join.refused.removeBusy");
    assert_eq!(*words, own);
}

#[test]
fn the_answer_of_a_connection_test_shows_while_focus_stays() {
    let mut app = streaming();
    let _ = app.update(Message::Devices(Msg::Press("devinfo:stream:0".into())));
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    let caps = json!({"ok": true, "server_capabilities": ["connection-test-v1"]});
    let _ = app.update(Message::Devices(Msg::Stream(
        1,
        stream::Op::Status,
        Ok(caps),
    )));
    let _ = app.update(Message::Devices(Msg::Press(stream::TEST.into())));
    let no = json!({"ok": false, "reason": "stream-live"});
    let _ = app.update(Message::Devices(Msg::Stream(1, stream::Op::Test, Ok(no))));
    assert_eq!(app.focus.focused.as_deref(), Some(stream::TEST));
    let _ = app.update(Message::Devices(Msg::Press(stream::TEST.into())));
    let yes = json!({"ok": true, "report": {"suggestion": {"settings": {}}}});
    let _ = app.update(Message::Devices(Msg::Stream(1, stream::Op::Test, Ok(yes))));
    assert_eq!(app.focus.focused.as_deref(), Some(stream::TEST));
    let answer = |pane| app.devices.stream.answer(pane);
    assert_eq!(answer(600.).as_deref(), Some(stream::APPLY), "all of it");
    assert_ne!(
        answer(200.).as_deref(),
        Some(stream::APPLY),
        "its first lines"
    );
}

#[test]
fn a_late_reply_leaves_a_moved_focus_alone() {
    let settings = || {
        let field = json!({"key": "display.hdr", "label": "HDR", "kind": "switch"});
        Ok(json!({"ok": true, "fields": [field], "values": {}}))
    };
    for moved in [false, true] {
        let mut app = member();
        app.input.mode = InputMode::Controller;
        let _ = app.update(Message::Devices(Msg::Press("device:member:ph".into())));
        let tab = Section::Devices.focus_key();
        assert_eq!(app.focus.focused, Some(tab.clone()), "never on Remove");
        if moved {
            for action in ["left", "right"] {
                let _ = app.update(Message::Navigate(InputMode::Controller, action));
            }
        }
        let _ = app.update(Message::Devices(Msg::Stream(
            1,
            stream::Op::Get,
            settings(),
        )));
        let want = if moved { &*tab } else { "devinfo:stream:0" };
        assert_eq!(app.focus.focused.as_deref(), Some(want), "moved: {moved}");
    }
}

/// What `change` leaves of a press on `key` when the button is let go.
fn presses(mut app: App, key: &str, change: Msg) -> usize {
    let mut stage = crate::test_support::Stage::new(app.window_size);
    let at = stage.find(app.view_with_accessibility(true), key);
    let at = at.unwrap().center();
    let down = stage.mouse(app.view_with_accessibility(true), true, at);
    assert!(down.is_empty(), "{key}");
    let _ = app.update(Message::Devices(change));
    let sent = stage.mouse(app.view_with_accessibility(true), false, at);
    let press = |m: &&Message| matches!(m, Message::Devices(Msg::Press(_)) | Message::Window(_));
    sent.iter().filter(press).count()
}

/// A row that arrives above, or one that takes the place of another, between press and release.
#[test]
fn a_press_is_not_for_the_row_that_came_meanwhile() {
    let rows = |names: &str| {
        let row = |id: char| {
            let id = id.to_string();
            json!({"type": "device", "device_id": id, "name": id, "kind": "computer"})
        };
        let rows: Vec<_> = names.chars().map(row).collect();
        Msg::Nearby(Ok(json!({ "rows": rows })))
    };
    for (after, count) in [("bc", 1), ("abc", 0), ("ac", 0), ("a", 0)] {
        let mut app = alone();
        let _ = app.update(Message::Devices(rows("bc")));
        let sent = presses(app, "devices:near:b", rows(after));
        assert_eq!(sent, count, "bc to {after}");
    }
}

/// The numbers of a request are pressed by their place: the next request has the same places.
#[test]
fn a_pick_is_not_for_the_request_that_took_the_place() {
    let asks = |id: &str| {
        let request = json!([{"request": id, "name": "Pixel 9", "kind": "phone",
                              "choices": [17, 42, 88], "expires_in": 100}]);
        status(home(), request, Value::Null)
    };
    for (after, count) in [("r1", 1), ("r2", 0)] {
        let app = app_with(asks("r1"));
        let sent = presses(app, &format!("{PICK}1"), Msg::Status(Ok(asks(after))));
        assert_eq!(sent, count, "r1 to {after}");
    }
}

/// Join and Leave stand in one place under one key.
#[test]
fn a_press_on_join_does_not_leave() {
    use controllers::Event;
    for (state, count) in [("idle", 1), ("joined", 0)] {
        let mut app = member();
        let roster = json!({"instance": "i", "state": "running", "game": "Amber Tide",
                            "slots": 4, "roster": 1, "players": []});
        said::roster(&mut app, "den", roster);
        let _ = app.update(Message::Devices(Msg::Press("device:member:den".into())));
        let revision = app.devices.controllers.revision();
        let now = json!({"state": state, "host": "den"});
        let change = Msg::Controller(Event::Status(revision, now));
        assert_eq!(presses(app, "devinfo:join", change), count, "{state}");
    }
}

#[test]
fn the_group_question_opens_over_the_library_and_sends_the_picked_number() {
    use crate::views::notifications::Msg as Notices;
    let request = "0123456789abcdef0123456789abcdef";
    let incoming = json!([{"request": request, "name": "OPPO Reno11", "kind": "phone",
                           "choices": [17, 42, 88], "expires_in": 100}]);
    let mut app = app_with(status(home(), json!([]), Value::Null));
    let _ = app.update(Message::Open(Section::Library));
    let _ = app.update(Message::Navigate(InputMode::Controller, "down"));
    let pending = json!({"notifications": [{"id": "j", "kind": "needs_owner",
        "title": "Join request", "body": "OPPO Reno11 wants to join", "resolved": false,
        "action": {"kind": "group_join", "target": request}}]});
    let then = crate::state::notices::Then::Pending;
    let _ = app.update(Message::Notifications(Notices::Reply(then, Ok(pending))));
    let before = app.focus.focused.clone();
    // Pressed before the group was read: the numbers come with it.
    let _ = app.update(Message::BannerAct("host-j".into(), 0));
    assert!(app.route.modal.is_empty());
    app.language = Language::Ar;
    let _ = app.update(Message::Devices(Msg::Status(Ok(status(
        home(),
        incoming,
        Value::Null,
    )))));
    assert_eq!(app.route.modal, "join-request");
    assert_eq!(app.route.section, Section::Library);
    assert_eq!(app.focus.focused, Some(format!("{PICK}0")));
    let _ = app.update(Message::Navigate(InputMode::Controller, "back"));
    assert_eq!(app.focus.focused, before);
    let _ = app.update(Message::Devices(Msg::Tick));
    assert!(
        app.route.modal.is_empty(),
        "it does not come back by itself"
    );
    let _ = app.update(Message::Navigate(InputMode::Controller, "notifications"));
    assert_eq!(app.focus.focused.as_deref(), Some("notif:host-j:1"));
    let words = &app.banners.items[0].message;
    assert_eq!(words, "\u{200f}OPPO Reno11 يريد الانضمام");
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    assert_eq!(app.route.modal, "join-request");
    // The window is mirrored: Left goes to the next number.
    let _ = app.update(Message::Navigate(InputMode::Controller, "left"));
    let _ = app.update(Message::Navigate(InputMode::Controller, "confirm"));
    let dialog = app.devices.dialog.as_ref().unwrap();
    assert_eq!(dialog.picked, Some(format!("{PICK}1")), "42");
    assert!(dialog.busy);
}

#[test]
fn a_press_after_the_mouse_answers_no_join_request() {
    let request = json!([{"request": "r1", "name": "Pixel 9", "kind": "phone",
                          "choices": [17, 42, 88], "expires_in": 100}]);
    for mode in [InputMode::Keyboard, InputMode::Controller] {
        for rests_on in [format!("{PICK}1"), format!("{PICK}2"), REJECT.to_owned()] {
            let mut app = app_with(status(home(), request.clone(), Value::Null));
            let _ = app.update(Message::Input(InputMode::Mouse));
            let _ = app.update(Message::Hover(rests_on));
            let _ = app.update(Message::Navigate(mode, "confirm"));
            let d = app.devices.dialog.as_ref().unwrap();
            assert!(!d.busy && d.picked.is_none());
            assert_eq!(app.focus.focused, Some(format!("{PICK}0")));
        }
    }
}

#[test]
fn a_press_after_the_mouse_removes_no_device_and_leaves_no_group() {
    for mode in [InputMode::Keyboard, InputMode::Controller] {
        for steps in [&["device:member:den", REMOVE_ASK][..], &[LEAVE]] {
            let mut app = member();
            for key in steps {
                let _ = app.update(Message::Devices(Msg::Press((*key).into())));
            }
            let _ = app.update(Message::Input(InputMode::Mouse));
            let _ = app.update(Message::Hover(dialog::SAVE.into()));
            let _ = app.update(Message::Navigate(mode, "confirm"));
            assert!(!app.devices.dialog.as_ref().unwrap().busy);
            assert_eq!(app.focus.focused.as_deref(), Some(CANCEL));
            let _ = app.update(Message::Navigate(mode, "confirm"));
            assert!(app.devices.dialog.is_none(), "the second press is Cancel");
        }
    }
}

#[test]
fn a_refused_request_to_join_says_why_for_four_seconds() {
    let mut app = alone();
    let op = GroupOp::Ask("d1".into());
    let refused = Ok(json!({"ok": false, "error": "busy"}));
    let _ = app.update(Message::Devices(Msg::Done(op, refused)));
    let line = app.connection.clone().expect("the reason").0;
    let now = std::time::Instant::now();
    let _ = app.update(Message::Tick(now + Duration::from_secs(1)));
    assert_eq!(app.status_line(), line);
    let _ = app.update(Message::Tick(now + Duration::from_secs(5)));
    assert!(app.connection.is_none());
}

/// What the hosts say of controllers, for the gallery: these modules are private to the page.
pub(crate) mod said {
    use super::*;
    use controllers::Event;

    fn tell(app: &mut App, event: impl FnOnce(&controllers::Controllers) -> Event) {
        let event = event(&app.devices.controllers);
        let _ = app.update(Message::Devices(Msg::Controller(event)));
    }
    /// The controllers of `host`, and the players of the game it runs.
    pub(crate) fn pads(app: &mut App, host: &str, pads: Value) {
        let _ = controllers::poll(app);
        let pads = Ok(json!({ "pads": pads }));
        tell(app, |c| Event::Pads(c.generation(), host.into(), pads));
    }
    pub(crate) fn roster(app: &mut App, host: &str, roster: Value) {
        let _ = controllers::poll(app);
        tell(app, |c| {
            Event::Roster(c.generation(), host.into(), Ok(roster))
        });
    }
    /// This device's own seat in a game elsewhere.
    pub(crate) fn status(app: &mut App, status: Value) {
        tell(app, |c| Event::Status(c.revision(), status));
    }
    pub(crate) fn sample(app: &mut App, sample: Value) {
        tell(app, |c| Event::Sample(c.reader(), Ok(sample)));
    }
    /// The first device page that was opened reads its settings and tests its connection.
    pub(crate) fn stream(app: &mut App, op: &str, reply: Value) {
        let op = match op {
            "status" => stream::Op::Status,
            "get" => stream::Op::Get,
            _ => stream::Op::Test,
        };
        let _ = app.update(Message::Devices(Msg::Stream(1, op, Ok(reply))));
    }
}

/// The button under the players joins the game, or leaves it once this device has a seat. With
/// a seat, and with more players than fit, the page opens on the first of them.
#[test]
fn a_page_never_opens_on_leave_or_below_its_first_screenful() {
    let opens = |count: u64, state: &str| {
        let mut app = member();
        let players =
            (1..=count).map(|n| json!({"player": n, "family": "xbox", "device": "Pixel"}));
        let roster = json!({"instance": "i", "state": "running", "game": "Amber Tide",
            "slots": 16, "roster": 1, "players": players.collect::<Vec<_>>()});
        said::roster(&mut app, "den", roster);
        said::status(&mut app, json!({"state": state, "host": "den"}));
        let _ = app.update(Message::Devices(Msg::Press("device:member:den".into())));
        app.focus.focused.unwrap()
    };
    assert_eq!(opens(2, "idle"), JOIN);
    assert_eq!(opens(2, "joined"), "devinfo:player:1");
    assert_eq!(opens(8, "idle"), "devinfo:player:1");
}
