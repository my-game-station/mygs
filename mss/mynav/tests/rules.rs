use mss_mynav::gudl::{MAIN, parse};
#[test]
fn proton_rules() {
    parse(MAIN).unwrap();
    for invalid in ["if (true) {", "x: 1", "x: ;", "/*", "}"] {
        assert!(parse(invalid).is_err())
    }
}
use mss_mynav::{
    Action,
    Command::*,
    Element, Rect,
    dom::{Dom, Routine::*, Value::*},
};
fn bound(d: &Dom, cmd: mss_mynav::Command) -> Option<mss_mynav::dom::Routine> {
    let key = match cmd {
        Up => "dpad_up",
        Down => "dpad_down",
        Left => "dpad_left",
        Right => "dpad_right",
        Activate => "A",
        Back => "B",
        _ => panic!(),
    };
    match d.get(0, &format!("action_on_{key}")).routine()? {
        Repeat(r, ..) => Some(*r),
        r => Some(r),
    }
}
fn window(class: &str) -> (Dom, Rect) {
    let mut dom = Dom::default();
    let rect = Rect {
        x: 10,
        y: 20,
        width: 400,
        height: 300,
    };
    let w = dom.add(
        0,
        &Element {
            role: if class == "#32770" {
                "dialog"
            } else {
                "window"
            }
            .into(),
            rect,
            visible: true,
            enabled: true,
            ..Default::default()
        },
    );
    dom.set(w, "class_name", Text(class.into()));
    dom.set(w, "pid", Num(42.));
    for k in ["win32_gui_active", "win32_gui_focus", "is_hwnd_element"] {
        dom.set(w, k, Bool(true))
    }
    dom.set(w, "clipchildren", Bool(false));
    (dom, rect)
}
#[test]
fn nixxes() {
    let rules = parse(MAIN).unwrap();
    let (mut d, r) = window("TR2NxApp");
    d.evaluate(&rules, None);
    assert_eq!(d.target(r, None, None), None);
    for (cmd, key) in [
        (Down, "down"),
        (Up, "up"),
        (Left, "left"),
        (Right, "right"),
        (Activate, "enter"),
        (Back, "esc"),
    ] {
        assert_eq!(bound(&d, cmd), Some(Key(key.into())))
    }
    d.set(1, "win32_gui_focus", Bool(false));
    d.evaluate(&rules, None);
    assert_ne!(bound(&d, Down), Some(Key("down".into())));
}
#[test]
fn native_gamepad() {
    for class in ["TR2NxApp", "GameNxApp"] {
        let (mut d, _) = window(class);
        d.set(1, "clipchildren", Bool(class == "TR2NxApp"));
        d.evaluate(&parse(MAIN).unwrap(), None);
        assert_eq!(d.get(1, "application_supports_gamepad"), Bool(true));
        for cmd in [Down, Activate, Back] {
            assert_eq!(bound(&d, cmd), None)
        }
    }
}
#[test]
fn dialog() {
    let (mut d, r) = window("#32770");
    d.set(1, "is_hwnd_dialog", Bool(true));
    d.set(1, "is_msaa_element", Bool(true));
    d.set(1, "is_uia_element", Bool(true));
    d.set(1, "uia_control_type", Names(vec!["window".into()]));
    for y in [40, 90] {
        let i = d.add(
            1,
            &Element {
                role: "button".into(),
                visible: true,
                enabled: true,
                rect: Rect {
                    x: 30,
                    y,
                    width: 120,
                    height: 30,
                },
                actions: vec![Action::Invoke],
                ..Default::default()
            },
        );
        d.set(i, "is_uia_element", Bool(true));
    }
    let rules = parse(MAIN).unwrap();
    d.evaluate(&rules, None);
    let (first, pos) = d.target(r, None, None).unwrap();
    assert_eq!(first, 2);
    d.evaluate(&rules, Some(first));
    let Some(Move(dir)) = bound(&d, Down) else {
        panic!()
    };
    let (second, pos) = d.target(r, Some(pos), Some(dir)).unwrap();
    assert_eq!((second, pos.y), (3, 70));
    d.evaluate(&rules, Some(second));
    assert_eq!(bound(&d, Activate), Some(Perform(3, Action::Invoke)));
    assert_eq!(bound(&d, Back), Some(Key("esc".into())));
}

#[test]
fn mapped_keys_and_stick_wrappers() {
    let (mut d, _) = window("ChocoboRPG");
    d.set(1, "win32_class_name", Text("ChocoboRPG".into()));
    d.set(1, "process_name", Text("Chocobo_1".into()));
    d.evaluate(&parse(MAIN).unwrap(), None);
    assert_eq!(bound(&d, Activate), Some(MapKey("left_control".into())));
    assert_eq!(bound(&d, Left), Some(MapKey("left".into())));
    let Run(Deadzone(r, 0.2)) = d.get(0, "action_on_left_stick") else {
        panic!()
    };
    let Repeat(inner, 500, 100) = *r else {
        panic!()
    };
    let Directions(dirs) = *inner else { panic!() };
    assert_eq!(dirs[1], Some(MapKey("down".into())));
}

#[test]
fn nested_selectors_and_sequences() {
    let rules = parse(
        r#"
        window (child_matches(role.button)) {
            child (button) {
                chosen: parent.first_child == this and next_sibling_matches(button);
                primary_action: uia_invoke or (set_focus + msaa_do_default_action);
                primary_action: send_click;
                stop: true;
            }
        }
        root {
            action_on_A: descendent_matches(chosen).primary_action;
        }
        button { skipped: true; }
    "#,
    )
    .unwrap();
    let (mut d, _) = window("Custom");
    for _ in 0..2 {
        d.add(
            1,
            &Element {
                role: "button".into(),
                actions: vec![Action::Default, Action::Focus],
                ..Default::default()
            },
        );
    }
    d.evaluate(&rules, None);
    assert_eq!(d.get(2, "chosen"), Node(3));
    assert_eq!(d.get(2, "skipped"), Undefined);
    assert_eq!(
        bound(&d, Activate),
        Some(Sequence(
            Box::new(Perform(2, Action::Focus)),
            Box::new(Perform(2, Action::Default))
        ))
    );
}

#[test]
fn virtual_image_map() {
    let (mut d, _) = window("Static");
    for (k, v) in [
        ("process_name", Text("rf4_launcher".into())),
        ("win32_class_name", Text("Static".into())),
        ("bitmap", Bool(true)),
        ("client_x", Num(20.)),
        ("client_y", Num(30.)),
    ] {
        d.set(1, k, v)
    }
    let rules = parse(MAIN).unwrap();
    d.evaluate(&rules, None);
    assert_eq!(d.get(1, "child_count"), Int(2.into()));
    assert_eq!(
        d.rect(2),
        Rect {
            x: 358,
            y: 179,
            width: 114,
            height: 25
        }
    );
    assert_eq!(d.get(3, "primary_action"), Run(Click(3, false)));
}

#[test]
fn nested_combo_owns_menu() {
    let (mut d, r) = window("#32770");
    let i = d.add(
        1,
        &Element {
            role: "combo_box".into(),
            visible: true,
            enabled: true,
            actions: vec![Action::ExpandCollapse, Action::Collapse],
            ..Default::default()
        },
    );
    d.set(
        i,
        "uia_expand_collapse_state",
        Names(vec!["expanded".into()]),
    );
    d.evaluate(&parse(MAIN).unwrap(), None);
    assert_eq!(bound(&d, Down), Some(Key("down".into())));
    assert_eq!(bound(&d, Back), Some(Perform(i, Action::Collapse)));
    assert_eq!(d.target(r, None, None), None);
}
#[test]
fn literals_and_methods() {
    let mut d = Dom::default();
    d.evaluate(&parse(r#"root {big: 9007199254740993 - 9007199254740992 == 1; signed: 0xff == -1 and hex(255)=="0x0ff"; escapes:"\x41\u0042\v\a\0"; suffix:"abc".endswith("x","bc"); bad:enum(3); floor:-7 ~/ 3 == -3 and -7 % 3 == 2; }"#).unwrap(),None);
    for k in ["big", "signed", "suffix", "floor"] {
        assert_eq!(d.get(0, k), Bool(true), "{k}")
    }
    assert_eq!(d.get(0, "escapes"), Text("AB\x0b\x07\0".into()));
    assert_eq!(d.get(0, "bad"), Undefined);
}

fn control(role: &str, flags: &[&str], actions: Vec<Action>) -> Dom {
    let (mut d, r) = window("#32770");
    let i = d.add(
        1,
        &Element {
            role: role.into(),
            rect: Rect {
                x: 20,
                y: 40,
                width: 120,
                height: 25,
            },
            visible: true,
            enabled: true,
            focusable: true,
            actions,
            ..Default::default()
        },
    );
    d.set(i, "is_uia_element", Bool(true));
    for k in flags {
        d.set(i, k, Bool(true))
    }
    let rules = parse(MAIN).unwrap();
    d.evaluate(&rules, None);
    assert_eq!(d.target(r, None, None).map(|v| v.0), Some(i), "{role}");
    d.evaluate(&rules, Some(i));
    d
}
#[test]
fn list_box_and_list_view() {
    for flags in [vec!["is_hwnd_listbox_item"], vec!["is_hwnd_listview_item"]] {
        let d = control("list_item", &flags, vec![Action::Select]);
        assert_eq!(bound(&d, Activate), Some(Click(2, false)));
        assert_eq!(
            d.get(0, "action_on_X"),
            Run(Sequence(
                Box::new(Click(2, false)),
                Box::new(Click(2, false))
            ))
        );
    }
}
#[test]
fn tabs_tree_and_combo() {
    for (role, action) in [
        ("page_tab", Action::Select),
        ("tree_item", Action::Default),
        ("combo_box", Action::ExpandCollapse),
    ] {
        assert_eq!(
            bound(&control(role, &[], vec![action]), Activate),
            Some(Perform(2, action)),
            "{role}"
        );
    }
}
#[test]
fn track_and_scroll_bars() {
    let d = control("slider", &["is_hwnd_trackbar"], vec![]);
    assert_eq!(d.get(2, "adjust_value_right_action"), Run(Adjust(2, 25.)));
    assert_eq!(
        bound(&d, Activate),
        Some(Assign(2, "is_current_view".into(), Box::new(Bool(true))))
    );
    let d = control("scroll_bar", &["vertical", "is_win32_element"], vec![]);
    assert_eq!(d.get(2, "adjust_value_action"), Run(Scroll(None, Some(2))));
    assert_eq!(d.get(2, "adjust_value_up_action"), Run(Adjust(2, -25.)));
}
#[test]
fn edit_focus_then_keyboard() {
    assert_eq!(
        bound(&control("edit", &[], vec![Action::Focus]), Activate),
        Some(Sequence(
            Box::new(Perform(2, Action::Focus)),
            Box::new(Keyboard)
        ))
    );
}
#[test]
fn bound_methods_and_environment() {
    let (mut d, _) = window("App");
    d.set(0, "environ.TEST", Text("hello".into()));
    d.evaluate(&parse(r#"root{lookup:first_child.assign; act:lookup("answer",42); suffix:environ.TEST.endswith; ok:suffix("no","lo"); child_role:first_child("role").window; bad:adjust_scrollbars(undefined,undefined);}"#).unwrap(),None);
    assert_eq!(
        d.get(0, "act"),
        Run(Assign(1, "answer".into(), Box::new(Int(42.into()))))
    );
    assert_eq!(d.get(0, "ok"), Bool(true));
    assert_eq!(d.get(0, "child_role"), Bool(true));
    assert_eq!(d.get(0, "bad"), Undefined);
}

#[test]
fn precise_mixed_comparisons_and_utf16_order() {
    let mut d = Dom::default();
    d.evaluate(&parse(r#"root{big:9007199254740993>9007199254740992.0;negative:-0.5 > -1;ordinal:"\ud800\udc00" < "\ue000";}"#).unwrap(),None);
    for k in ["big", "negative", "ordinal"] {
        assert_eq!(d.get(0, k), Bool(true), "{k}")
    }
}
#[test]
fn candidate_overrides_and_clipping() {
    let mut d = Dom::default();
    let rules=parse("root{scroll_view_x:0;scroll_view_y:0;scroll_view_width:200;scroll_view_height:100;}child{targetable:true;target_x:x;target_y:y;target_width:width;target_height:height;}").unwrap();
    for (x, y) in [(50, 10), (90, 10), (10, 60), (10, 110)] {
        d.add(
            0,
            &Element {
                rect: Rect {
                    x,
                    y,
                    width: 10,
                    height: 10,
                },
                ..Default::default()
            },
        );
    }
    d.evaluate(&rules, Some(1));
    assert!(!d.can_target(4));
    let right = |d: &Dom| d.target(Rect::default(), None, Some(Right)).unwrap().0;
    assert_eq!(right(&d), 2);
    d.set(2, "target_right_candidate", Bool(false));
    assert_eq!(right(&d), 1);
    d.set(3, "target_right_candidate", Bool(true));
    d.set(3, "target_down_candidate", Bool(false));
    assert_eq!(right(&d), 3);
}

#[test]
fn proton_fixups_precede_main_rules() {
    let rules = parse(MAIN).unwrap();
    let (mut dxmd, _) = window("NxApp");
    dxmd.set(1, "process_name", Text("DXMD".into()));
    dxmd.evaluate(&rules, None);
    assert_eq!(dxmd.get(1, "application_supports_gamepad"), Bool(false));
    let (mut batman, _) = window("BmLauncher.FormControls");
    batman.evaluate(&rules, None);
    assert_eq!(batman.get(1, "supported"), Bool(true));
    batman.add(1, &Element::default());
    batman.evaluate(&rules, None);
    assert_eq!(batman.get(1, "supported"), Bool(false));
}
