use mss_mynav::{
    Element, Rect,
    dom::{
        Dom,
        Routine::{self, *},
        Value::{self, *},
    },
    gudl::parse,
    input::{Input, Kind::*, State},
    provider::Provider,
    ui::Ui,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
#[derive(Default)]
struct Fake {
    ready: Cell<bool>,
    log: RefCell<Vec<Routine>>,
}
impl Provider for Fake {
    fn children(&self, _: usize) -> Vec<Element> {
        vec![Element {
            rect: Rect {
                x: 60,
                y: 30,
                width: 80,
                height: 25,
            },
            ..Default::default()
        }]
    }
    fn identifier(&self, i: usize, k: &str) -> Value {
        if i == 1 && k == "ready" {
            Bool(self.ready.get())
        } else {
            Undefined
        }
    }
    fn perform(&self, _: &Dom, r: &Routine) -> bool {
        self.log.borrow_mut().push(r.clone());
        true
    }
}
fn setup() -> (Dom, Rc<Fake>, Ui) {
    let mut d = Dom::default();
    let p = Rc::new(Fake::default());
    d.attach(p.clone());
    d.populate(0);
    (d, p, Ui::default())
}
fn input(action: &str, state: State) -> Option<Input> {
    Some(Input {
        action: action.into(),
        state,
    })
}
#[test]
fn assign_release_and_wait() {
    let (mut d, p, mut ui) = setup();
    let rules=parse(r#"root{action_on_A:on_release(first_child.(assign("busy",true)+wait_until(ready)+wait(0.1)+send_key.enter+assign("busy",undefined)));} child{poll_children:busy and ready;}"#).unwrap();
    ui.refresh(&mut d, &rules);
    ui.update(&mut d, &rules, input("A", State::new(Pressed)), 0);
    assert_eq!(d.get(1, "busy"), Undefined);
    ui.update(&mut d, &rules, input("A", State::new(Released)), 10);
    assert_eq!(d.get(1, "busy"), Bool(true));
    assert_eq!(d.get(1, "poll_children"), Bool(false));
    p.ready.set(true);
    ui.refresh(&mut d, &rules);
    assert_eq!(d.get(1, "poll_children"), Bool(true));
    for t in [20, 119] {
        ui.update(&mut d, &rules, None, t);
        assert!(p.log.borrow().is_empty())
    }
    ui.update(&mut d, &rules, None, 120);
    assert_eq!(*p.log.borrow(), [Key("enter".into())]);
    assert_eq!(d.get(1, "busy"), Undefined);
}
#[test]
fn held_repeat_and_mapping() {
    let (mut d, p, mut ui) = setup();
    let rules=parse("root{action_on_A:repeat_action(send_key.enter,500,100);action_on_left_stick:radial_deadzone(map_directions(map_to_key.left,send_key.down,send_key.up,send_key.right),0.2);}").unwrap();
    ui.refresh(&mut d, &rules);
    ui.update(&mut d, &rules, input("A", State::new(Pressed)), 0);
    for (t, n) in [(499, 1), (500, 2), (599, 2), (600, 3)] {
        ui.update(&mut d, &rules, None, t);
        assert_eq!(p.log.borrow().len(), n)
    }
    ui.update(&mut d, &rules, input("A", State::new(Released)), 601);
    for (x, expected) in [(9999, false), (10000, true)] {
        assert_eq!(
            State {
                kind: AnalogButton,
                x,
                y: 0
            }
            .pressed(),
            expected
        );
    }
    for x in [-14000, -32768, 0] {
        ui.update(
            &mut d,
            &rules,
            input(
                "left_stick",
                State {
                    kind: AnalogJoystick,
                    x,
                    y: 0,
                },
            ),
            800,
        );
        if x == -14000 {
            assert_eq!(p.log.borrow().len(), 3);
        }
    }
    assert_eq!(
        &p.log.borrow()[3..],
        &[
            KeyState("left".into(), true),
            KeyState("left".into(), false)
        ]
    );
}
#[test]
fn only_timers_and_held_actions_keep_the_helper_awake() {
    let (mut d, _, mut ui) = setup();
    let rules = parse("root{action_on_A:repeat_action(send_key.enter,500,100);action_on_X:on_release(send_key.enter);action_on_Y:map_to_key.left;action_on_B:send_key.enter;action_on_left_stick:map_directions(repeat_action(send_key.left,500,100),undefined,undefined,undefined);action_on_right_stick:adjust_scrollbars(first_child,undefined);}").unwrap();
    ui.refresh(&mut d, &rules);
    assert!(!ui.active());
    let left = State {
        kind: AnalogJoystick,
        x: -32768,
        y: 0,
    };
    for (action, held, active) in [
        ("A", State::new(Pressed), true),
        ("X", State::new(Pressed), true),
        ("Y", State::new(Pressed), true),
        ("left_stick", left, true),
        ("right_stick", left, true),
        ("B", State::new(Pressed), false),
        ("guide", State::new(Pressed), false),
    ] {
        ui.update(&mut d, &rules, input(action, State::new(Released)), 0);
        ui.update(&mut d, &rules, input(action, held), 1);
        assert_eq!(ui.active(), active, "{action}");
        ui.update(&mut d, &rules, input(action, State::new(Released)), 2);
        assert!(!ui.active(), "{action}");
    }
    // A first selection is due 200 ms after a launcher shows a control.
    let rules = parse(
        "child{targetable:true;target_x:x;target_y:y;target_width:width;target_height:height;}",
    )
    .unwrap();
    ui.refresh_at(&mut d, &rules, 3, false);
    assert!(ui.active());
}
#[test]
fn both_boxes_and_disconnect() {
    let (mut d, _, mut ui) = setup();
    let rules=parse("root{current_view:first_child;action_on_A:wrap_current_view_action(send_key.enter);action_on_left_stick:target_move;}child{targetable:true;target_x:x;target_y:y;target_width:width;target_height:height;scroll_pane_x:20;scroll_pane_y:10;scroll_pane_width:300;scroll_pane_height:100;}").unwrap();
    ui.refresh(&mut d, &rules);
    for a in ["A", "left_stick"] {
        ui.update(&mut d, &rules, input(a, State::new(Released)), 0)
    }
    let w = Rect {
        x: 10,
        y: 5,
        ..Default::default()
    };
    let boxes = ui.highlights(&d, w);
    assert_eq!(boxes.len(), 2);
    assert_eq!(boxes[0].rect.x, 50);
    assert_eq!(boxes[1].rect.y, 5);
    d.set(1, "width", Num(0.));
    ui.refresh(&mut d, &rules);
    assert_eq!(ui.highlights(&d, w).len(), 1);
    ui.disconnect(&d);
    assert!(ui.highlights(&d, w).is_empty());
}

#[test]
fn virtual_children_follow_provider_changes() {
    let (mut d, p, _) = setup();
    let rules=parse(r#"root{active_child:child_matches(ready);} child{recurse_method:"virtual";virtual_child_count:ready and 3 or 1;}"#).unwrap();
    d.evaluate(&rules, None);
    assert_eq!(d.get(1, "child_count"), Int(1.into()));
    p.ready.set(true);
    d.evaluate(&rules, None);
    assert_eq!(d.get(0, "active_child"), Node(1));
    assert_eq!(d.get(1, "child_count"), Int(3.into()));
    p.ready.set(false);
    d.evaluate(&rules, None);
    assert_eq!(d.get(1, "last_child"), Node(2));
    assert_eq!(d.get(4, "virtual_child_index"), Undefined);
    d.remove(1);
    d.evaluate(&rules, None);
    assert_eq!(d.get(0, "first_child"), Undefined);
}

#[test]
fn virtual_input_combines_and_releases_once() {
    let (mut d, p, mut ui) = setup();
    let rules = parse("root{action_on_X:do_action.A;action_on_A:map_to_key.enter;}").unwrap();
    ui.refresh(&mut d, &rules);
    for (a, s) in [
        ("X", Pressed),
        ("A", Pressed),
        ("X", Released),
        ("A", Disconnected),
    ] {
        ui.update(&mut d, &rules, input(a, State::new(s)), 0);
    }
    assert_eq!(
        *p.log.borrow(),
        [
            KeyState("enter".into(), true),
            KeyState("enter".into(), false)
        ]
    );
}

#[test]
fn discovery_delay_navigation_and_margin_scroll() {
    let (mut d, p, mut ui) = setup();
    let second = d.add(
        0,
        &Element {
            rect: Rect {
                x: 60,
                y: 85,
                width: 80,
                height: 10,
            },
            ..Default::default()
        },
    );
    let rules=parse("root{action_on_dpad_down:target_move_down;scroll_target_margin:10;scroll_view_action:adjust_scrollbars(undefined,this);scroll_view_x:0;scroll_view_y:0;scroll_view_width:200;scroll_view_height:100;}child{targetable:true;target_x:x;target_y:y;target_width:width;target_height:height;}").unwrap();
    ui.refresh_at(&mut d, &rules, 100, false);
    ui.update(
        &mut d,
        &rules,
        input("dpad_down", State::new(Released)),
        299,
    );
    assert_eq!(d.get(0, "targeted_element"), Undefined);
    ui.update(&mut d, &rules, None, 300);
    assert_eq!(d.get(0, "targeted_element"), Node(1));
    ui.update(&mut d, &rules, input("dpad_down", State::new(Pressed)), 301);
    assert_eq!(d.get(0, "targeted_element"), Node(second));
    assert_eq!(*p.log.borrow(), [Adjust(0, 5.)]);
}
#[test]
fn a_press_before_the_first_outline_does_nothing_and_an_action_asks_for_a_new_look() {
    let (mut d, p, mut ui) = setup();
    let rules = parse("root{action_on_A:targeted_element.send_click;action_on_dpad_down:target_move_down;}child{targetable:true;target_x:x;target_y:y;target_width:width;target_height:height;}").unwrap();
    ui.answer(&mut d, &rules, input("A", State::new(Released)), 0, false);
    // The scan began at 100 and took 600 ms.
    ui.refresh_at(&mut d, &rules, 100, false);
    assert!(!ui.has_selection());
    ui.select_due(&mut d, &rules, 100);
    assert!(!ui.answer(&mut d, &rules, input("A", State::new(Pressed)), 700, false));
    ui.answer(&mut d, &rules, input("A", State::new(Released)), 700, false);
    assert!(p.log.borrow().is_empty());
    ui.select_due(&mut d, &rules, 701);
    assert!(ui.has_selection());
    assert!(!ui.answer(
        &mut d,
        &rules,
        input("dpad_down", State::new(Pressed)),
        702,
        false
    ));
    assert!(ui.answer(&mut d, &rules, input("A", State::new(Pressed)), 703, false));
    assert_eq!(*p.log.borrow(), [Click(1, false)]);
}
/// Three controls in a row under the shipped repeat times, the middle one of a flick's path.
fn row() -> (Dom, Rc<Fake>, Ui, mss_mynav::gudl::Rules) {
    let (mut d, p, mut ui) = setup();
    for x in [160, 260] {
        let rect = Rect {
            x,
            y: 30,
            width: 80,
            height: 25,
        };
        d.add(
            0,
            &Element {
                rect,
                ..Default::default()
            },
        );
    }
    let rules = parse("root{action_on_A:targeted_element.send_click;action_on_left_stick:radial_deadzone(repeat_action(target_move,500,100),0.2);action_on_dpad_right:repeat_action(target_move_right,500,100);action_on_right_stick:adjust_scrollbars(first_child,undefined);}child{targetable:true;target_x:x;target_y:y;target_width:width;target_height:height;minimum_increment:12;}").unwrap();
    ui.refresh(&mut d, &rules);
    for action in ["A", "left_stick", "dpad_right", "right_stick"] {
        ui.answer(
            &mut d,
            &rules,
            input(action, State::new(Released)),
            0,
            false,
        );
    }
    (d, p, ui, rules)
}
fn stick(x: i16) -> State {
    State {
        kind: AnalogJoystick,
        x,
        y: 0,
    }
}
#[test]
fn a_flick_let_go_during_a_slow_scan_moves_once_and_a_queued_press_acts_there() {
    for (action, held, stale, neutral) in [
        ("left_stick", stick(32767), stick(26000), stick(0)),
        (
            "dpad_right",
            State::new(Pressed),
            State::new(Pressed),
            State::new(Released),
        ),
    ] {
        let (mut d, p, mut ui, rules) = row();
        ui.answer(&mut d, &rules, input(action, held), 0, false);
        assert_eq!(d.get(0, "targeted_element"), Node(2), "{action}");
        // The scan ended at 700, past the 500 ms repeat, with all of this queued.
        ui.answer(&mut d, &rules, input(action, stale), 700, true);
        ui.answer(&mut d, &rules, input(action, neutral), 700, true);
        ui.answer(&mut d, &rules, input("A", State::new(Pressed)), 700, false);
        assert_eq!(d.get(0, "targeted_element"), Node(2), "{action}");
        assert_eq!(*p.log.borrow(), [Click(2, false)], "{action}");
    }
}
#[test]
fn a_stick_still_held_after_a_slow_scan_repeats_once_and_goes_on() {
    let (mut d, p, mut ui, rules) = row();
    ui.answer(&mut d, &rules, input("left_stick", stick(32767)), 0, false);
    ui.answer(&mut d, &rules, input("left_stick", stick(32000)), 700, true);
    assert_eq!(d.get(0, "targeted_element"), Node(2));
    // The last of the queue: the hold is real. The press after it meant the outlined control.
    ui.answer(&mut d, &rules, input("A", State::new(Pressed)), 700, false);
    assert_eq!(*p.log.borrow(), [Click(2, false)]);
    assert_eq!(d.get(0, "targeted_element"), Node(3));
    ui.answer(
        &mut d,
        &rules,
        input("left_stick", stick(-32768)),
        701,
        false,
    );
    ui.answer(&mut d, &rules, None, 799, false);
    assert_eq!(d.get(0, "targeted_element"), Node(3));
    ui.answer(&mut d, &rules, None, 800, false);
    assert_eq!(d.get(0, "targeted_element"), Node(2));
}
#[test]
fn a_scroll_let_go_during_a_slow_scan_does_not_jump() {
    let (mut d, p, mut ui, rules) = row();
    ui.answer(&mut d, &rules, input("right_stick", stick(32767)), 0, false);
    ui.answer(
        &mut d,
        &rules,
        input("right_stick", stick(32766)),
        700,
        true,
    );
    ui.answer(&mut d, &rules, input("right_stick", stick(0)), 700, false);
    assert_eq!(*p.log.borrow(), [Adjust(1, 4.)]);
}
#[test]
fn a_scroll_held_through_queued_samples_goes_as_far_as_the_time_it_was_held() {
    let (mut d, p, mut ui, rules) = row();
    ui.answer(&mut d, &rules, input("right_stick", stick(32767)), 0, false);
    // 100 ms are 12 steps of 4, taken with the newest sample and then paid.
    for more in [true, true, false] {
        ui.answer(
            &mut d,
            &rules,
            input("right_stick", stick(32767)),
            100,
            more,
        );
    }
    assert_eq!(*p.log.borrow(), [Adjust(1, 4.), Adjust(1, 48.)]);
    ui.answer(&mut d, &rules, None, 109, false);
    assert_eq!(p.log.borrow().last(), Some(&Adjust(1, 4.)));
}
#[test]
fn direction_pixel_remainders_and_scroll_ticks() {
    let (mut d, p, mut ui) = setup();
    let rules=parse("root{action_on_left_stick:map_directions(send_key.left,send_key.down,send_key.up,send_key.right);action_on_right_stick:adjust_scrollbars(first_child,undefined);}child{minimum_increment:12;}").unwrap();
    ui.refresh(&mut d, &rules);
    for x in [-60, -59, -1] {
        ui.update(
            &mut d,
            &rules,
            input(
                "left_stick",
                State {
                    kind: PixelDelta,
                    x,
                    y: 0,
                },
            ),
            1,
        );
    }
    assert_eq!(*p.log.borrow(), [Key("left".into())]);
    ui.update(
        &mut d,
        &rules,
        input(
            "right_stick",
            State {
                kind: AnalogJoystick,
                x: 32767,
                y: 0,
            },
        ),
        3,
    );
    ui.update(&mut d, &rules, None, 11);
    assert_eq!(p.log.borrow().len(), 2);
    ui.update(&mut d, &rules, None, 28);
    assert_eq!(&p.log.borrow()[1..], &[Adjust(1, 4.), Adjust(1, 12.)]);
}

#[test]
fn changing_target_while_held_cancels_release() {
    let (mut d, p, mut ui) = setup();
    let rules = parse("root{action_on_A:on_release(first_child.send_click);}").unwrap();
    ui.refresh(&mut d, &rules);
    ui.update(&mut d, &rules, input("A", State::new(Pressed)), 0);
    d.set(1, "hwnd_id", Text("replacement".into()));
    ui.refresh(&mut d, &rules);
    ui.update(&mut d, &rules, input("A", State::new(Released)), 10);
    assert!(p.log.borrow().is_empty());
    ui.update(&mut d, &rules, input("A", State::new(Pressed)), 11);
    ui.update(&mut d, &rules, input("A", State::new(Released)), 12);
    assert_eq!(*p.log.borrow(), [Click(1, false)]);
}
#[test]
fn sequence_routes_hold_and_release_independently() {
    let (mut d, p, mut ui) = setup();
    let rules =
        parse("root{action_on_A:map_to_key.left_control+on_release(send_key.enter);}").unwrap();
    ui.refresh(&mut d, &rules);
    ui.update(&mut d, &rules, input("A", State::new(Pressed)), 0);
    assert_eq!(*p.log.borrow(), [KeyState("left_control".into(), true)]);
    ui.update(&mut d, &rules, input("A", State::new(Released)), 1);
    assert_eq!(
        &p.log.borrow()[1..],
        &[KeyState("left_control".into(), false), Key("enter".into())]
    );
}

#[test]
fn dialog_round_trip_restores_selection_and_assignments_without_input() {
    let (mut d, _, mut ui) = setup();
    let rules=parse("root{action_on_left_stick:target_move;}child{targetable:true;target_x:x;target_y:y;target_width:width;target_height:height;}").unwrap();
    d.set(1, "hwnd_id", Text("options".into()));
    d.remember(1);
    d.assign(1, "panel".into(), Bool(true));
    d.assign(0, "view".into(), Node(1));
    ui.refresh(&mut d, &rules);
    ui.update(&mut d, &rules, input("left_stick", State::new(Released)), 0);
    ui.foreground_changed(&d);
    let mut dialog = Dom::default();
    dialog.inherit(&d);
    ui.refresh(&mut dialog, &rules);
    let (mut back, _, _) = setup();
    back.populate(0);
    back.set(2, "hwnd_id", Text("options".into()));
    back.inherit(&dialog);
    ui.refresh_at(&mut back, &rules, 1, false);
    ui.update(&mut back, &rules, None, 201);
    assert_eq!(back.get(2, "panel"), Bool(true));
    assert_eq!(back.get(0, "view"), Node(2));
    assert!(back.get(2, "targeted").truth());
    assert_eq!(ui.highlights(&back, Rect::default()).len(), 1);
}

#[test]
fn declared_point_precedes_native_point() {
    struct Point;
    impl Provider for Point {
        fn clickable_point(&self, _: usize) -> Option<(i32, i32)> {
            Some((1, 2))
        }
    }
    let (mut d, _, _) = setup();
    d.attach(Rc::new(Point));
    assert_eq!(d.clickable_point(1), Some((1, 2)));
    d.evaluate(
        &parse("child{target_x:3;target_y:4;target_width:10;target_height:20;}").unwrap(),
        None,
    );
    assert_eq!(d.clickable_point(1), Some((8, 14)));
}

#[test]
fn only_buttons_get_the_button_alias() {
    let mut d = Dom::default();
    for role in ["check_box", "radio_button", "button"] {
        let i = d.add(
            0,
            &Element {
                role: role.into(),
                ..Default::default()
            },
        );
        assert_eq!(d.get(i, "button").truth(), role == "button");
    }
}

#[test]
fn delayed_assignment_follows_identity_when_indices_move() {
    let (mut d, _, mut ui) = setup();
    d.set(1, "hwnd_id", Text("old".into()));
    let rules = parse(r#"root{action_on_A:first_child.(wait(0.1)+assign("done",true));}"#).unwrap();
    ui.refresh(&mut d, &rules);
    ui.update(&mut d, &rules, input("A", State::new(Pressed)), 0);
    let (mut next, _, _) = setup();
    next.populate(0);
    next.set(2, "hwnd_id", Text("old".into()));
    ui.refresh(&mut next, &rules);
    ui.update(&mut next, &rules, None, 100);
    assert_eq!(next.get(2, "done"), Bool(true));
    assert_eq!(next.get(1, "done"), Undefined);
}

#[test]
fn foreground_switch_releases_nested_keys_without_replaying_a_hold() {
    let (mut d, p, mut ui) = setup();
    let rules = parse("root{action_on_A:map_to_key.left+map_to_key.right;}").unwrap();
    ui.refresh(&mut d, &rules);
    ui.update(&mut d, &rules, input("A", State::new(Pressed)), 0);
    ui.foreground_changed(&d);
    ui.update(&mut d, &rules, None, 2);
    assert_eq!(
        *p.log.borrow(),
        [
            KeyState("left".into(), true),
            KeyState("right".into(), true),
            KeyState("left".into(), false),
            KeyState("right".into(), false)
        ]
    );
}

#[test]
fn held_release_survives_a_reordered_snapshot() {
    let (mut d, _, mut ui) = setup();
    let rules = parse("root{action_on_A:on_release(last_child.send_click);}").unwrap();
    d.set(1, "hwnd_id", Text("same".into()));
    ui.refresh(&mut d, &rules);
    ui.update(&mut d, &rules, input("A", State::new(Pressed)), 0);
    let (mut next, p, _) = setup();
    next.populate(0);
    next.set(2, "hwnd_id", Text("same".into()));
    ui.refresh(&mut next, &rules);
    ui.update(&mut next, &rules, input("A", State::new(Released)), 1);
    assert_eq!(*p.log.borrow(), [Click(2, false)]);
}

#[test]
fn modal_wait_resumes_only_while_its_window_survives() {
    let rules = parse(r#"root{action_on_A:first_child.(assign("disable_interactions",true)+wait_until(ready)+send_key.enter+assign("disable_interactions",undefined));}
        root (descendent_matches(disable_interactions)){disable_interactions:true;}"#).unwrap();
    for alive in [true, false] {
        let (mut d, _, mut ui) = setup();
        ui.inherit_window(&mut d, &Dom::default(), 1, |_| false);
        ui.refresh(&mut d, &rules);
        ui.update(&mut d, &rules, input("A", State::new(Pressed)), 0);
        assert!(d.get(0, "disable_interactions").truth());
        ui.foreground_changed(&d);
        let mut dialog = Dom::default();
        ui.inherit_window(&mut dialog, &d, 2, |w| w == 1 && alive);
        ui.refresh(&mut dialog, &rules);
        ui.update(&mut dialog, &rules, input("A", State::new(Released)), 10);
        let (mut back, p, _) = setup();
        ui.inherit_window(&mut back, &dialog, 1, |_| false);
        assert_eq!(back.get(1, "disable_interactions").truth(), alive);
        p.ready.set(true);
        ui.refresh(&mut back, &rules);
        ui.update(&mut back, &rules, None, 20);
        assert!(!back.get(0, "disable_interactions").truth());
        assert_eq!(p.log.borrow().len(), usize::from(alive));
    }
}

#[test]
fn stale_release_resets_mapped_keys_without_triggering_release_action() {
    let (mut d, p, mut ui) = setup();
    let rules = parse("root{action_on_A:map_to_key.left+on_release(send_key.enter);}").unwrap();
    ui.refresh(&mut d, &rules);
    ui.update(&mut d, &rules, input("A", State::new(Pressed)), 0);
    ui.reset_inputs(&d);
    ui.update(&mut d, &rules, None, 500);
    assert_eq!(
        *p.log.borrow(),
        [
            KeyState("left".into(), true),
            KeyState("left".into(), false)
        ]
    );
}

#[test]
fn a_rescan_without_the_waited_element_cancels_the_routine() {
    let rules = parse(
        r#"root{action_on_A:first_child.(assign("busy",true)+wait_until(ready)+send_key.enter);}"#,
    )
    .unwrap();
    let (mut d, _, mut ui) = setup();
    ui.inherit_window(&mut d, &Dom::default(), 1, |_| false);
    ui.refresh(&mut d, &rules);
    ui.update(&mut d, &rules, input("A", State::new(Pressed)), 0);
    ui.update(&mut d, &rules, input("A", State::new(Released)), 1);

    assert!(d.get(1, "busy").truth());
    let mut empty = Dom::default();
    ui.inherit_window(&mut empty, &d, 1, |_| true);
    ui.refresh(&mut empty, &rules);
    ui.update(&mut empty, &rules, None, 2);
    let (mut other, p, _) = setup();
    p.ready.set(true);
    ui.inherit_window(&mut other, &empty, 1, |_| true);
    ui.refresh(&mut other, &rules);
    assert_eq!(other.get(1, "busy"), Undefined);
    ui.update(&mut other, &rules, None, 3);
    assert!(p.log.borrow().is_empty());
}

#[test]
fn hidden_hold_neither_fires_nor_arms_a_release_on_return() {
    let (mut d, p, mut ui) = setup();
    let rules = parse("root{action_on_A:send_key.enter+on_release(send_key.escape);}").unwrap();
    ui.idle_input(input("A", State::new(Pressed)).unwrap());
    ui.refresh(&mut d, &rules);
    ui.update(&mut d, &rules, None, 500);
    ui.update(&mut d, &rules, input("A", State::new(Released)), 501);
    assert!(p.log.borrow().is_empty());
    ui.update(&mut d, &rules, input("A", State::new(Pressed)), 502);
    assert_eq!(*p.log.borrow(), [Key("enter".into())]);
}

#[test]
fn hidden_release_does_not_swallow_the_first_visible_press() {
    let (mut d, p, mut ui) = setup();
    let rules = parse("root{action_on_A:send_key.enter;}").unwrap();
    ui.refresh(&mut d, &rules);
    ui.update(&mut d, &rules, input("A", State::new(Pressed)), 0);
    ui.foreground_changed(&d);
    ui.idle_input(input("A", State::new(Released)).unwrap());
    ui.update(&mut d, &rules, input("A", State::new(Pressed)), 1);
    assert_eq!(*p.log.borrow(), [Key("enter".into()), Key("enter".into())]);
}

#[test]
fn losing_a_later_control_releases_the_surviving_owners_interaction_lock() {
    let rules = parse(
        r#"root{action_on_A:assign("persistent",true)+assign("disable_interactions",true)+first_child.wait_until(ready)+send_key.enter+assign("disable_interactions",undefined);}"#,
    )
    .unwrap();
    let (mut d, _, mut ui) = setup();
    ui.inherit_window(&mut d, &Dom::default(), 1, |_| false);
    ui.refresh(&mut d, &rules);
    ui.update(&mut d, &rules, input("A", State::new(Pressed)), 0);
    assert!(d.get(0, "disable_interactions").truth());
    let mut next = Dom::default();
    ui.inherit_window(&mut next, &d, 1, |_| true);
    ui.refresh(&mut next, &rules);
    assert!(next.get(0, "persistent").truth());
    assert_eq!(next.get(0, "disable_interactions"), Undefined);
}

#[test]
fn overlapping_menu_select_and_close_hold_one_key_until_both_release() {
    let (mut d, p, mut ui) = setup();
    let rules =
        parse("root{action_on_A:map_to_key.left_control;action_on_start:map_to_key.left_control;}")
            .unwrap();
    ui.refresh(&mut d, &rules);
    for (name, state) in [("A", Pressed), ("start", Pressed), ("A", Released)] {
        ui.update(&mut d, &rules, input(name, State::new(state)), 0);
    }
    assert_eq!(*p.log.borrow(), [KeyState("left_control".into(), true)]);
    ui.update(&mut d, &rules, input("start", State::new(Released)), 1);
    ui.disconnect(&d);
    assert_eq!(
        &p.log.borrow()[1..],
        &[KeyState("left_control".into(), false)]
    );
}
