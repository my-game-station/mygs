#![cfg(target_os = "linux")]

use mss_mynav::{
    Action, Element, Event, Rect,
    dom::Dom,
    gudl::parse,
    protocol::{decode, write_event},
    ui::Ui,
};

#[test]
fn linux_client_moves_from_focused_control_and_receives_relative_rect() {
    let window = Rect {
        x: -300,
        y: 40,
        width: 320,
        height: 200,
    };
    let items = [-290, -180].map(|x| Element {
        rect: Rect {
            x,
            y: 60,
            width: 90,
            height: 30,
        },
        focused: x == -180,
        enabled: true,
        visible: true,
        actions: vec![Action::Click],
        ..Default::default()
    });
    let mut d = Dom::default();
    for item in items {
        d.add(0, &item);
    }
    let rules=parse("root{action_on_dpad_left:target_move_left;}child{targetable:true;target_priority:focused and 1 or 0;target_x:x;target_y:y;target_width:width;target_height:height;}").unwrap();
    let mut ui = Ui::default();
    ui.refresh(&mut d, &rules);
    assert_eq!(d.get(0, "targeted_element"), mss_mynav::dom::Value::Node(2));
    let line = r#"{"version":2,"type":"input","state":"pressed","action":"dpad_left","extra":42}"#;
    assert!(decode(&line.replace('2', "1")).is_none());
    assert!(decode(&line.replace("input", "other")).is_none());
    let input = decode(line).unwrap();
    assert!(input.state.pressed());
    ui.update(&mut d, &rules, Some(input), 1);
    let mut line = vec![];
    write_event(
        &mut line,
        Event::Highlight {
            boxes: ui.highlights(&d, window),
        },
    )
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&line).unwrap(),
        serde_json::json!({
            "version":2,"type":"highlight","boxes":[{"kind":"target","rect":{"x":10,"y":20,"width":90,"height":30}}]
        })
    );
}
#[test]
fn protocol_axes_and_event_envelopes() {
    use serde_json::json;
    for (state, action, x, y) in [
        ("analog_joystick", "left_stick", -32768, 32767),
        ("analog_button", "LT", 32767, 0),
        ("disconnected", "A", 0, 0),
        ("released", "misc6", 0, 0),
    ] {
        let line = json!({"version":2,"type":"input","action":action,"state":state,"x":x,"y":y})
            .to_string();
        let s = decode(&line).unwrap().state;
        assert_eq!((s.x, s.y), (x, y));
    }
    assert!(
        decode(r#"{"version":2,"type":"input","action":"RT","state":"analog_button","x":-1}"#)
            .is_none()
    );
    for (event, expected) in [
        (
            Event::Hello {
                helper: "mynav".into(),
                build: "abc".into(),
            },
            json!({"version":2,"type":"hello","helper":"mynav","build":"abc"}),
        ),
        (
            Event::Window {
                hwnd: 123,
                client: None,
                title: "Window".into(),
                width: 120,
                height: 200,
            },
            json!({"version":2,"type":"window","hwnd":123,"title":"Window","width":120,"height":200}),
        ),
        (
            Event::Log {
                line: "a\nb".into(),
            },
            json!({"version":2,"type":"log","line":"a\nb"}),
        ),
        (
            Event::Highlight { boxes: vec![] },
            json!({"version":2,"type":"highlight","boxes":[]}),
        ),
    ] {
        let mut bytes = vec![];
        write_event(&mut bytes, event).unwrap();
        assert_eq!(bytes.iter().filter(|&&b| b == b'\n').count(), 1);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            expected
        );
    }
}
