// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
fn control(kind: Kind, s: u32) -> Dom {
    let mut d = Dom::default();
    Props::new(&mut d, 0).window(kind, s, false);
    d
}
#[test]
fn classes_and_style_bits() {
    for (style, flag, absent) in [
        (0x02000000, "clipchildren", "visible"),
        (0x10000000, "visible", "clipchildren"),
    ] {
        let d = control(Generic, style);
        assert!(d.get(0, flag).truth());
        assert!(!d.get(0, absent).truth());
    }
    for (class, s, role, flag) in [
        ("Button", 0x1003, "check_box", "pushlike"),
        ("ComboBox", 3, "combo_box", "dropdownlist"),
        ("#32770", 0x40000, "dialog", "thickframe"),
        ("WindowsForms10.EDIT.app.1", 0x804, "text_box", "readonly"),
        ("SysHeader32", 0x400, "header", "checkboxes"),
        ("ListBox", 0x20, "listbox", "ownerdrawvariable"),
        ("RichEdit20W", 0x10000, "document", "tabstop"),
        ("ScrollBar", 3, "scroll_bar", "leftalign"),
        ("Static", 0x800e, "image", "pathellipsis"),
        ("SysLink", 4, "html_container", "noprefix"),
        ("SysTabControl32", 0x82, "page_tab_list", "right"),
        ("msctls_trackbar32", 6, "slider", "left"),
        ("SysTreeView32", 256, "outline", "checkboxes"),
        ("msctls_updown32", 64, "spinbutton", "horz"),
    ] {
        let d = control(route(class, || panic!()), s);
        assert_eq!(d.get(0, role), Bool(true), "{class}");
        assert_eq!(d.get(0, flag), Bool(true), "{flag}");
    }
    assert_eq!(route("custom", || 65555), ListView);
    assert_eq!(route("custom", || 0), Generic);
    assert!(!control(Generic, 0x90000).get(0, "focusable").truth());
    assert_eq!(
        control(Static, 13).get(0, "role"),
        names("drawing_area drawingarea static")
    );
}
#[test]
fn button_state_and_dialog_override() {
    let mut d = control(Button, 3);
    assert_eq!(dialog::defid(0x534b002a), 42);
    assert_eq!(dialog::defid(42), 0);
    button::state(&mut Props::new(&mut d, 0), 3, Some(true), Some(0x609));
    for k in ["default", "checked", "focus", "hot", "dropdownpushed"] {
        assert!(d.get(0, k).truth())
    }
    for k in ["unchecked", "indeterminate", "pushed", "button"] {
        assert_eq!(d.get(0, k), Bool(false))
    }
    assert_eq!(d.get(0, "click"), Run(Routine::Message(0, 245, 0, 0)));
    assert_eq!(control(ComboBox, 1).get(0, "collapse"), Undefined);
    combo_box::actions(&mut Props::new(&mut d, 0), 123);
    assert_eq!(
        d.get(0, "expand"),
        Run(Routine::Sequence(
            Box::new(Routine::Message(0, 6, 1, 123)),
            Box::new(Routine::Message(0, 335, 1, 0))
        ))
    );
}
#[test]
fn extended_flags_and_client_geometry() {
    let mut d = control(ListView, 1);
    let mut p = Props::new(&mut d, 0);
    list_view::view(&mut p, 1, Some(0x24));
    tree_view::extended(&mut p, 0x80);
    p.coords(
        "client_",
        Rect {
            x: -3,
            y: 1,
            width: 8,
            height: 7,
        },
    );
    assert_eq!(d.get(0, "role"), names("report details table"));
    for k in ["checkboxes", "fullrowselect", "partialcheckboxes"] {
        assert!(d.get(0, k).truth())
    }
    assert_eq!(d.get(0, "win32_client_x"), int(-3));
    assert_eq!(d.get(0, "client_width"), int(8));
}

#[test]
fn item_geometry_and_scrolling() {
    let r = Rect {
        x: -30,
        y: 11,
        width: 101,
        height: 51,
    };
    assert_eq!(
        up_down_button::bounds(r, true, true),
        Rect {
            x: 20,
            width: 50,
            ..r
        }
    );
    assert_eq!(
        up_down_button::bounds(r, false, true),
        Rect {
            y: 36,
            height: 25,
            ..r
        }
    );
    assert_eq!(list_box_item::page(51, 10), 6);
    assert_eq!(
        list_box_item::bounds(r, 7, 9, 10, 1.5),
        Rect {
            y: 41,
            height: 15,
            ..r
        }
    );
    assert_eq!(list_box_item::scroll_to(13, 7, 6), Some(8));
    assert_eq!(list_box_item::scroll_to(12, 7, 6), None);
    assert_eq!(list_box_item::scroll_to(6, 7, 6), Some(6));
    let header = Rect {
        x: -40,
        width: 80,
        ..r
    };
    assert_eq!(list_view_cell::bounds(r, header, true).width, 70);
    assert_eq!(list_view_cell::bounds(r, header, false).x, -40);
}
#[test]
fn item_roles_and_state_images() {
    let mut d = Dom::default();
    d.set(0, "win32_pid", int(7));
    let r = Rect::default();
    let mut next = || d.add(0, &Default::default());
    let [a, b, c, e, f, g, h] = std::array::from_fn(|_| next());
    header_item::populate(&mut Props::new(&mut d, a), r);
    tab_item::populate(&mut Props::new(&mut d, b), r, r, "Video".into(), true);
    list_box_item::populate(&mut Props::new(&mut d, c), r);
    list_view_item::populate(&mut Props::new(&mut d, e), 9, 1, [r; 4], true);
    list_view_cell::populate(&mut Props::new(&mut d, f), r);
    tree_view_item::populate(&mut Props::new(&mut d, g), r, 0x3002, 1, 0, 0x280);
    up_down_button::populate(&mut Props::new(&mut d, h), r);
    for (i, k) in [
        (a, "columnheader"),
        (b, "page_tab"),
        (c, "list_item"),
        (e, "table_row"),
        (f, "cell"),
        (g, "tree_item"),
        (h, "pushbutton"),
    ] {
        msaa_child::populate(&mut Props::new(&mut d, i), 0, i as i32);
        assert!(d.get(i, k).truth());
        assert_eq!(d.get(i, "pid"), int(7));
        assert_eq!(d.get(i, "child_id"), int(i as i32));
    }
    assert_eq!(d.get(0, "win32_selected_item"), Node(b));
    assert_eq!(d.get(b, "name"), Text("Video".into()));
    assert_eq!(d.get(e, "index"), int(9));
    assert!(d.get(e, "toggle_checked").routine().is_some());
    assert_eq!(
        d.get(g, "win32_tree_item_state_names"),
        names("selected dimmed")
    );
    assert!(d.get(g, "collapsed").truth());
}
#[test]
fn indexed_rects_preserve_xalia_index_guard() {
    let mut d = Dom::default();
    let r = Rect {
        x: 7,
        y: 10,
        width: 6,
        height: 8,
    };
    d.set(
        0,
        "win32_item_rects",
        ItemRects(vec![Rect::default(), r].into()),
    );
    let rules = mss_mynav::gudl::parse(
        "root { side: win32_item_rects(1).right; first: win32_item_rects(0); }",
    )
    .unwrap();
    d.evaluate(&rules, None);
    assert_eq!(d.get(0, "side"), int(13));
    assert_eq!(d.get(0, "first"), Undefined)
}
#[test]
fn methods_and_ranges() {
    assert_eq!(
        message(2, &[Text("probe".into()), int(-1), int(-3)], |s| (s
            == "probe")
            .then_some(123)),
        Run(Routine::Message(2, 123, usize::MAX, -3))
    );
    assert_eq!(
        message(1, &[int(123)], |_| None),
        Run(Routine::Message(1, 123, 0, 0))
    );
    assert_eq!(recurse(ListView, false), "win32_list_visible");
    assert_eq!(recurse(TreeView, true), "win32_tree");
    let range = nonclient_scroll::Range {
        min: 1,
        max: 50,
        page: 20,
        pos: 10,
    };
    assert_eq!(range.increment(100, 144), 8);
    assert_eq!(range.offset(-20., false), Some((1, 0.)));
    assert_eq!(range.offset(0.75, true), Some((10, 0.75)));
    assert_eq!(range.offset(0.75, false), Some((11, -0.25)));
    assert_eq!(nonclient_scroll::notifications(2), [0x20005, 0x20004, 8]);
    assert_eq!(list_box_scroll::offset(4, 6, 3.5), (5, 0.5));
    assert_eq!(list_view_scroll::offset(-1.75, 20), (-40, 0.25));
    let r = Rect {
        x: 10,
        width: 100,
        ..Default::default()
    };
    assert_eq!(list_view_scroll::horizontal(r, Rect { x: 20, ..r }), 10);
    let mut d = Dom::default();
    let mut p = Props::new(&mut d, 0);
    nonclient::populate(&mut p, true, r, 0x8000);
    range.populate(&mut p, 5);
    assert_eq!(d.get(0, "visible"), Bool(false));
    assert_eq!(d.get(0, "win32_page"), int(20));
    assert_eq!(d.get(0, "minimum_increment"), int(5));
}

#[test]
fn role_and_style_names_are_ordered_and_exclusive() {
    let d = control(Button, 0x5001_1003);
    assert_eq!(
        d.get(0, "win32_style_names"),
        names("child visible tabstop autocheckbox pushlike")
    );
    assert_eq!(
        d.get(0, "win32_button_role"),
        names("autocheckbox checkbox check_box")
    );
    assert_eq!(control(Static, 3).get(0, "image"), Bool(false));
    for (view, key) in ["icon_view", "report", "small_icon", "list", "tile"]
        .into_iter()
        .enumerate()
    {
        let mut d = control(ListView, 0);
        list_view::view(&mut Props::new(&mut d, 0), view as i32, None);
        assert_eq!(d.get(0, key), Bool(true));
        assert_eq!(d.get(0, "table"), Bool(view == 1));
        assert_eq!(d.get(0, "layered_pane"), Bool(matches!(view, 0 | 2 | 4)));
    }
}

#[test]
fn proton_rules_recognize_native_dialog_and_button() {
    use mss_mynav::{Element, gudl};
    let mut d = Dom::default();
    let dialog = d.add(0, &Element::default());
    let button = d.add(dialog, &Element::default());
    let mut p = Props::new(&mut d, dialog);
    p.window(Dialog, 0x10000000, true);
    p.yes("win32_gui_active active");
    p.put("win32_pid pid", int(42));
    p.put("class_name win32_class_name", Text("#32770".into()));
    p.coords(
        "",
        Rect {
            x: 20,
            y: 25,
            width: 420,
            height: 360,
        },
    );
    let mut p = Props::new(&mut d, button);
    p.window(Button, 0x50010001, false);
    p.coords(
        "",
        Rect {
            x: 26,
            y: 34,
            width: 70,
            height: 25,
        },
    );
    button::state(&mut p, 1, None, Some(0));
    d.evaluate(&gudl::parse(gudl::MAIN).unwrap(), None);
    assert_eq!(d.get(button, "valid_target"), Bool(true));
    assert!(d.get(dialog, "supported").truth());
    assert!(d.can_target(button));
    assert!(d.get(button, "primary_action").routine().is_some());
}

#[test]
fn hooks_replace_tree_polling_but_keep_control_polls() {
    let mut s = Schedule::default();
    assert!(!s.fallback(0, false));
    assert!(!s.fallback(5000, false));
    assert!(s.fallback(5000, true));
    assert!(!s.fallback(5349, true));
    assert!(s.fallback(5350, true));
    assert_eq!(s.poll(0), Some(true));
    assert_eq!(s.poll(499), None);
    for now in [500, 1000, 1500] {
        assert_eq!(s.poll(now), Some(false))
    }
    assert_eq!(s.poll(2000), Some(true));
}

#[test]
fn every_query_class_index_and_button_type() {
    for (offset, kind) in [
        (0, ListBox),
        (2, Button),
        (3, Static),
        (4, Edit),
        (5, ComboBox),
        (10, ScrollBar),
        (15, Tab),
        (17, Header),
        (18, TrackBar),
        (19, ListView),
        (22, UpDown),
        (25, TreeView),
        (28, RichEdit),
    ] {
        assert_eq!(route("custom", || 65536 + offset), kind);
    }
    for (style,primary) in "pushbutton defpushbutton checkbox autocheckbox radiobutton 3state auto3state groupbox userbutton autoradiobutton pushbox ownerdraw splitbutton defsplitbutton commandlink defcommandlink".split_whitespace().enumerate(){
 let mut d=control(Button,style as u32);
 button::state(&mut Props::new(&mut d,0),style as u32,None,Some(0));
 let Names(roles)=d.get(0,"win32_button_role")else{panic!()};
 assert_eq!(roles[0],primary);
 assert_eq!(d.get(0,"default"),Bool(matches!(style,1|13|15)));
 assert_eq!(d.get(0,"unchecked").truth(),matches!(style,2..=6|9));
 }
}

#[test]
fn report_coordinates_stay_distinct_from_icon_and_label() {
    let mut d = Dom::default();
    let rects = std::array::from_fn(|j| Rect {
        x: j as i32 * 10,
        y: 6,
        width: 35,
        height: 10,
    });
    list_view_item::populate(&mut Props::new(&mut d, 0), 15, 1, rects, false);
    for (j, prefix) in ["bounds", "icon", "label", "selectbounds"]
        .iter()
        .enumerate()
    {
        assert_eq!(d.get(0, &format!("win32_{prefix}_x")), int(j as i32 * 10));
        assert_eq!(d.get(0, &format!("{prefix}_width")), int(35));
    }
    assert_eq!(d.get(0, "x"), int(30));
    assert_eq!(d.get(0, "toggle_checked"), Undefined);
}

#[test]
fn specialized_and_accessible_traversal_share_one_fallback_order() {
    assert_eq!(
        traversal(Some("win32_tab"), true, true),
        Text("win32_tab".into())
    );
    assert_eq!(traversal(Some("win32"), true, true), Text("uia".into()));
    assert_eq!(traversal(Some("win32"), false, true), Text("msaa".into()));
    assert_eq!(traversal(Some("win32"), false, false), Text("win32".into()));
    assert_eq!(traversal(None, false, false), Undefined);
}

#[test]
fn a_new_foreground_window_is_scanned_without_a_win_event() {
    // The launcher opens after the helper attached: no window yet.
    assert!(foreground_moved(0x10076, None));
    assert!(foreground_moved(0x10076, Some(0x20010)));
    assert!(!foreground_moved(0x10076, Some(0x10076)));
    assert!(!foreground_moved(0, None));
}
