//! Devices: this device, the group, controllers, and joining a group.
use super::*;
use crate::app::Section;
use crate::views::devices::{Msg, tests::said};

pub const SCENES: &[Scene] = &[
    Scene("devices/group", "*mz", |r| {
        group(r);
        pads(r);
        r.focus("pad:local:1");
    }),
    Scene("devices/group-hover", "h", |r| {
        group(r);
        r.focus("device:member:den");
    }),
    Scene("devices/alone", "asz", |r| {
        devices(r, status(Value::Null, json!([]), Value::Null));
        nearby(r);
    }),
    Scene("devices/alone-nobody", "", |r| {
        devices(r, status(Value::Null, json!([]), Value::Null));
        r.send(Message::Devices(Msg::Nearby(Ok(json!({"rows": []})))));
    }),
    Scene("devices/alone-searching", "", |r| {
        devices(r, status(Value::Null, json!([]), Value::Null));
    }),
    Scene("devices/many-and-long", "sz", |r| {
        let member = |i: usize| {
            let kind = ["computer", "phone", "tv", "tablet"][i % 4];
            let name = if i == 1 {
                "A phone with quite a long name of forty".into()
            } else {
                format!("Device {i}")
            };
            json!({"id": format!("d{i}"), "name": name, "kind": kind, "online": i % 3 != 2})
        };
        let mut members = vec![json!({"id": "me", "name": HOST, "kind": "computer",
            "online": true, "this": true})];
        members.extend((0..12).map(member));
        let home =
            json!({"id": "g", "name": "The house at the end of the lane", "members": members});
        devices(r, status(home, json!([]), Value::Null));
    }),
    Scene("devices/hosting-off", "", |r| {
        let mut off = status(home(), json!([]), Value::Null);
        off["offline"] = json!(true);
        devices(r, off);
    }),
    Scene("devices/playing", "a", |r| {
        group(r);
        host_playing(r);
    }),
    Scene("devices/seat-elsewhere", "", |r| {
        group(r);
        said::roster(&mut r.app, "den", roster(false));
        said::status(&mut r.app, json!({"state": "joined", "host": "den"}));
        r.focus("devices:unjoin");
    }),
    Scene("devices/this-device", "*mzh", |r| {
        group(r);
        r.focus("device:local");
        r.pad("confirm");
    }),
    Scene("devices/this-device-playing", "asz", |r| {
        group(r);
        host_playing(r);
        said::roster(&mut r.app, "local", roster(true));
        r.focus("device:local");
        r.pad("confirm");
    }),
    Scene("devices/this-device-player-move", "", |r| {
        group(r);
        host_playing(r);
        said::roster(&mut r.app, "local", roster(true));
        r.focus("device:local");
        r.pad("confirm");
        r.focus("devinfo:player:1");
        r.pad("confirm");
    }),
    Scene("devices/other-host", "asz", |r| other(r, "den")),
    Scene("devices/other-host-tested", "saz", |r| {
        other(r, "den");
        said::stream(
            &mut r.app,
            "test",
            json!({"ok": true, "report": {
            "round_trip_ms": 4.2, "jitter_ms": 0.6, "loss_pct": 0.1, "throughput_mbps": 612.0,
            "suggestion": {"settings": {"streaming.bitrate": 80, "display.resolution": "1080p"}}}}),
        );
        r.focus("devinfo:apply");
    }),
    Scene("devices/other-host-testing", "", |r| {
        other(r, "den");
        r.focus("devinfo:test");
        r.pad("confirm");
    }),
    Scene("devices/other-host-test-failed", "", |r| {
        other(r, "den");
        said::stream(
            &mut r.app,
            "test",
            json!({"ok": false, "reason": "stream-live"}),
        );
        r.focus("devinfo:test");
    }),
    Scene("devices/stream-list", "asz", |r| {
        other(r, "den");
        r.focus("devinfo:stream:0");
        r.pad("confirm");
    }),
    Scene("devices/offline-host", "", |r| other(r, "loft")),
    Scene("devices/waking", "", |r| {
        other(r, "loft");
        r.focus("devinfo:wake");
        r.pad("confirm");
    }),
    Scene("devices/no-wake-answer", "", |r| {
        other(r, "loft");
        r.focus("devinfo:wake");
        r.pad("confirm");
        let failed = Err(json!({"code": "timeout"}));
        r.send(Message::Devices(Msg::Woke("loft".into(), failed)));
    }),
    Scene("devices/phone", "a", |r| other(r, "phone")),
    Scene("devices/no-controllers", "a", group),
    Scene("devices/more", "as", |r| {
        group(r);
        pads(r);
        r.focus("devices:more");
        r.pad("confirm");
    }),
    Scene("devices/controller-test", "ashz", |r| {
        pad_test(r, "dualsense", true)
    }),
    Scene("devices/controller-test-waiting", "", |r| {
        pad_test(r, "xbox", false)
    }),
    Scene("devices/controller-test-xbox", "", |r| {
        pad_test(r, "xbox", true)
    }),
    // Its dialogs.
    Scene("devices/menu", "ash", |r| {
        group(r);
        r.send(Message::Devices(Msg::Menu("device:member:den".into())));
    }),
    Scene("devices/add", "asz", |r| {
        group(r);
        nearby(r);
        ask(r, "devices:add");
        nearby(r);
    }),
    Scene("devices/add-searching", "", |r| {
        group(r);
        ask(r, "devices:add");
    }),
    Scene("devices/add-nobody", "", |r| {
        group(r);
        ask(r, "devices:add");
        r.send(Message::Devices(Msg::Nearby(Ok(json!({"rows": []})))));
    }),
    Scene("devices/rename-device", "ash", |r| {
        group(r);
        ask(r, "devices:rename");
    }),
    Scene("devices/rename-empty", "", |r| {
        group(r);
        ask(r, "devices:rename");
        r.send(Message::Devices(Msg::Input(String::new())));
    }),
    Scene("devices/rename-group", "a", |r| {
        group(r);
        ask(r, "devices:rename-group");
    }),
    Scene("devices/leave", "ash", |r| {
        group(r);
        ask(r, "devices:leave");
    }),
    Scene("devices/remove", "a", |r| {
        other(r, "den");
        ask(r, "devinfo:remove");
    }),
    Scene("devices/remove-refused", "", |r| {
        other(r, "den");
        ask(r, "devinfo:remove");
        ask(r, "devices:save");
        let op = crate::state::group::GroupOp::Remove("den".into());
        let refused = Ok(json!({"ok": false, "error": "busy"}));
        r.send(Message::Devices(Msg::Done(op, refused)));
    }),
    Scene("devices/close-game", "", |r| {
        group(r);
        host_playing(r);
        r.focus("device:local");
        r.pad("confirm");
        ask(r, "devinfo:close-session");
    }),
    Scene("devices/clear-stopped-start", "", |r| {
        group(r);
        let stopped = json!({"ok": true, "address": "192.0.2.4", "port": 48189,
            "local_preparation_recovery": true, "preparation_recovery": true});
        r.send(Message::Devices(Msg::Host(Ok(stopped))));
        ask(r, "devices:recover");
    }),
    Scene("devices/asking", "as", |r| {
        let asked = json!({"request": "o", "digits": 42, "to": "Den", "expires_in": 110,
            "refused": null});
        devices(r, status(Value::Null, json!([]), asked));
    }),
    Scene("devices/asking-no-number-yet", "", |r| {
        let asked = json!({"request": "o", "digits": null, "to": "Den", "expires_in": 110,
            "refused": null});
        devices(r, status(Value::Null, json!([]), asked));
    }),
    Scene("devices/asking-refused", "a", |r| {
        let refused = json!({"request": "o", "digits": null, "to": "Den", "expires_in": 0,
            "refused": "busy"});
        devices(r, status(Value::Null, json!([]), refused));
    }),
    Scene("devices/request", "ashz", |r| {
        devices(r, status(home(), request(None), Value::Null));
    }),
    Scene("devices/request-picked", "", |r| {
        devices(r, status(home(), request(None), Value::Null));
        ask(r, "join:pick:1");
    }),
    Scene("devices/request-invite", "a", |r| {
        devices(
            r,
            status(Value::Null, request(Some("Lakeside")), Value::Null),
        );
    }),
    Scene("devices/request-names-group", "as", |r| {
        devices(r, status(Value::Null, request(None), Value::Null));
    }),
];

fn status(group: Value, incoming: Value, outgoing: Value) -> Value {
    json!({"me": {"id": "me", "name": HOST, "kind": "computer"}, "group": group,
        "incoming": incoming, "outgoing": outgoing, "offline": false})
}

fn home() -> Value {
    json!({"id": "g", "name": "Home", "members": [
        {"id": "me", "name": HOST, "kind": "computer", "online": true, "this": true,
            "color": "#ff6b6b"},
        {"id": "den", "name": "Den", "kind": "computer", "online": true, "color": "#4c8dff"},
        {"id": "loft", "name": "Loft", "kind": "computer", "online": false, "color": "#ffc53d"},
        {"id": "phone", "name": "Pocket Phone", "kind": "phone", "online": true},
        {"id": "tv", "name": "Front Room TV", "kind": "tv", "online": false}]})
}

fn request(group: Option<&str>) -> Value {
    json!([{"request": "r", "name": "Pocket Phone", "kind": "phone", "choices": [17, 42, 88],
        "expires_in": 100, "group": group}])
}

fn devices(r: &mut Room, status: Value) {
    r.shelf(20);
    r.send(Message::Open(Section::Devices));
    r.send(Message::Input(InputMode::Controller));
    r.send(Message::Devices(Msg::Status(Ok(status))));
    let host = json!({"ok": true, "address": "192.0.2.4", "port": 48189});
    r.send(Message::Devices(Msg::Host(Ok(host))));
    let metrics = json!({"cpu": {"usage_pct": 34.0, "temp_c": 61.0, "name": "Sample CPU 8-Core"},
        "gpu": {"usage_pct": 78.0, "temp_c": 86.0, "name": "Sample Graphics 9000",
            "vram_used_mb": 7300, "vram_total_mb": 24576},
        "ram": {"used_mb": 14200, "total_mb": 32000}});
    r.send(Message::Devices(Msg::Metrics(Ok(metrics))));
}

pub fn group(r: &mut Room) {
    devices(r, status(home(), json!([]), Value::Null));
}

fn nearby(r: &mut Room) {
    let rows = json!({"rows": [
        {"type": "device", "device_id": "n1", "name": "Kitchen", "kind": "computer"},
        {"type": "device", "device_id": "n2", "name": "Old Tablet", "kind": "tablet"},
        {"type": "group", "group_id": "n3", "group_name": "Lakeside", "devices": 3}]});
    r.send(Message::Devices(Msg::Nearby(Ok(rows))));
}

fn pads(r: &mut Room) {
    let pad = |id: &str, family: &str, name: &str, battery: u64, connection: &str| json!({"id": id, "family": family, "name": name, "battery": battery, "connection": connection});
    said::pads(
        &mut r.app,
        "local",
        json!([
            pad(
                "1",
                "dualsense",
                "DualSense Wireless Controller",
                85,
                "bluetooth"
            ),
            pad("2", "xbox_360", "Xbox 360 Controller", 100, "usb"),
            pad("3", "dualshock4", "DualShock 4", 15, "bluetooth")
        ]),
    );
    said::pads(
        &mut r.app,
        "den",
        json!([pad("3", "switch_pro", "Pro Controller", 60, "bluetooth")]),
    );
}

fn roster(host: bool) -> Value {
    json!({"instance": "i", "state": "running", "game": "Amber Tide",
        "host": if host { HOST } else { "Den" }, "slots": 4, "roster": 1, "players": [
            {"player": 1, "family": "dualsense", "yours": true, "host": true},
            {"player": 2, "family": "xbox", "device": "Pocket Phone"},
            {"player": 3, "family": "switch_pro", "device": "Den"}]})
}

fn host_playing(r: &mut Room) {
    let host = json!({"ok": true, "address": "192.0.2.4", "port": 48189, "game_id": "g00",
        "local_game_running": true, "game_title": "Amber Tide", "playing_device": "Pocket Phone"});
    r.send(Message::Devices(Msg::Host(Ok(host))));
}

/// The page of a member.
fn other(r: &mut Room, id: &str) {
    group(r);
    r.focus(&format!("device:member:{id}"));
    r.pad("confirm");
    said::stream(
        &mut r.app,
        "status",
        json!({"ok": true, "server_capabilities": ["connection-test-v1"]}),
    );
    let list = |key: &str, label: &str, values: Value| json!({"key": key, "label": label, "kind": "choice", "values": values});
    said::stream(
        &mut r.app,
        "get",
        json!({"ok": true, "values": {"display.fps": 60}, "fields": [
        list("display.resolution", "Resolution", json!([{"value": "720p", "label": "1280 × 720"},
            {"value": "1080p", "label": "1920 × 1080"}, {"value": "2160p", "label": "3840 × 2160"}])),
        list("display.fps", "Frame rate", json!([{"value": 30, "label": "30"},
            {"value": 60, "label": "60"}, {"value": 120, "label": "120"}])),
        {"key": "streaming.bitrate", "label": "Bitrate", "steps": [0, 10, 20, 40, 80]},
        {"key": "streaming.microphone", "label": "Microphone", "kind": "switch"}]}),
    );
    assert!(r.app.route.device_detail.is_some());
}

fn pad_test(r: &mut Room, family: &str, live: bool) {
    group(r);
    let pad = json!([{"id": "1", "family": family, "name": "Wireless Controller", "battery": 85,
        "connection": "usb"}]);
    said::pads(&mut r.app, "local", pad);
    r.focus("pad:local:1");
    r.pad("confirm");
    if live {
        let mut buttons = vec![0.; 23];
        (buttons[0], buttons[6], buttons[7], buttons[12]) = (1., 0.35, 0.8, 1.);
        for i in 0..36 {
            let (y, x) = (i as f64 * std::f64::consts::TAU / 36.).sin_cos();
            said::sample(
                &mut r.app,
                json!({"state": "live", "buttons": buttons,
                "axes": [x * 0.97, y * 0.97, 0.05, -0.02], "gyro": [24, -3, 8],
                "accel": [0.1, 0.9, 0.2]}),
            );
        }
    }
}

fn ask(r: &mut Room, key: &str) {
    r.send(Message::Devices(Msg::Press(key.into())));
    r.land();
}
