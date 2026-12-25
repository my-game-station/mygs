// Adapted from Xalia AccessibleProvider, Copyright (c) 2022 Esme Povirk. MIT, see ../../LICENSE-Xalia.
pub(super) const ROLES: &[&str] = &[
    "unknown",
    "title_bar",
    "menu_bar",
    "scroll_bar",
    "grip",
    "sound",
    "cursor",
    "caret",
    "alert",
    "window",
    "client",
    "menu_popup",
    "menu_item",
    "tool_tip",
    "application",
    "document",
    "pane",
    "chart",
    "dialog",
    "border",
    "grouping",
    "separator",
    "tool_bar",
    "status_bar",
    "table",
    "column_header",
    "row_header",
    "column",
    "row",
    "cell",
    "link",
    "help_balloon",
    "character",
    "list",
    "list_item",
    "outline",
    "outline_item",
    "page_tab",
    "property_page",
    "indicator",
    "graphic",
    "static_text",
    "text",
    "push_button",
    "check_button",
    "radio_button",
    "combo_box",
    "drop_list",
    "progress_bar",
    "dial",
    "hotkey_field",
    "slider",
    "spin_button",
    "diagram",
    "animation",
    "equation",
    "button_dropdown",
    "button_menu",
    "button_dropdown_grid",
    "white_space",
    "page_tab_list",
    "clock",
    "split_button",
    "ip_address",
    "outline_button",
];
const STATES: &[&str] = &[
    "unavailable",
    "selected",
    "focused",
    "pressed",
    "checked",
    "mixed",
    "readonly",
    "hottracked",
    "default",
    "expanded",
    "collapsed",
    "busy",
    "floating",
    "marqueed",
    "animated",
    "invisible",
    "offscreen",
    "sizeable",
    "moveable",
    "selfvoicing",
    "focusable",
    "selectable",
    "linked",
    "traversed",
    "multiselectable",
    "extselectable",
    "alert_low",
    "alert_medium",
    "alert_high",
    "protected",
];

pub(super) fn names(name: &str) -> Vec<String> {
    let mut result = vec![name.to_owned()];
    if name.contains('_') {
        result.push(name.replace('_', ""));
    }
    let extra: &[&str] = match name {
        "cell" => &["table_cell", "tablecell"],
        "row_header" => &["table_row_header", "tablerowheader"],
        "column_header" => &["column_row_header", "columnrowheader"],
        "row" => &["table_row", "tablerow"],
        "push_button" => &["button"],
        "link" => &["hyperlink"],
        "spin_button" => &["spinner"],
        _ => &[],
    };
    result.extend(extra.iter().map(|n| n.to_string()));
    result
}

pub(super) fn role(id: i32) -> Option<&'static str> {
    ROLES.get(id as usize).copied()
}

fn states(bits: u32) -> impl Iterator<Item = (&'static str, bool)> {
    STATES
        .iter()
        .enumerate()
        .map(move |(i, &s)| (s, bits & (1 << i) != 0))
}

fn visible(bits: u32) -> bool {
    // Offscreen descendants of scroll views can still be targeted.
    bits & 0x18000 != 0x8000
}

// VT_I2, VT_I4, VT_UI2, VT_UI4, VT_INT and VT_UINT. Never coerce a
// dispatch pointer, BYREF or an array through Wine's propsys stubs.
fn integer(tag: u16, raw: u32) -> Option<i32> {
    match tag {
        2 => Some(raw as i16 as i32),
        18 => Some(raw as u16 as i32),
        3 | 19 | 22 | 23 => Some(raw as i32),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn role_ids_and_spelling() {
        assert_eq!(role(-1), None);
        assert_eq!(role(65), None);
        assert_eq!(role(64), Some("outline_button"));
        assert_eq!(
            names(role(43).unwrap()),
            ["push_button", "pushbutton", "button"]
        );
        assert_eq!(
            names(role(29).unwrap()),
            ["cell", "table_cell", "tablecell"]
        );
        assert_eq!(
            names(role(52).unwrap()),
            ["spin_button", "spinbutton", "spinner"]
        );
        assert_eq!(role(44), Some("check_button"));
    }
    #[test]
    fn flags_and_scroll_visibility() {
        let set: Vec<_> = states(0x2050000c)
            .filter_map(|(k, b)| b.then_some(k))
            .collect();
        assert_eq!(
            set,
            ["focused", "pressed", "focusable", "linked", "protected"]
        );
        assert!(visible(0x18000) && visible(0x10000) && !visible(0x8000));
        assert_eq!(states(0).filter(|(_, b)| *b).count(), 0);
    }
    #[test]
    fn variant_width_and_sign() {
        assert_eq!(integer(2, 0x9999ffff), Some(-1));
        assert_eq!(integer(18, 0xffffffff), Some(65535));
        for tag in [3, 19, 22, 23] {
            assert_eq!(integer(tag, 0xfffffffe), Some(-2));
        }
        for tag in [0, 9, 13, 0x4003, 0x2013] {
            assert_eq!(integer(tag, 1), None);
        }
    }
}

use mss_mynav::dom::{Dom, Value::*};

pub(super) fn set_role(d: &mut Dom, i: usize, key: &str, id: i32, name: Option<&str>) {
    let value = if let Some(name) = name {
        let aliases = names(name);
        for k in &aliases {
            d.set(i, k, Bool(true));
        }
        Names(aliases)
    } else {
        Int(id.into())
    };
    d.set(i, key, value.clone());
    if id != 10 {
        d.set(i, "role", value.clone());
        d.set(i, "control_type", value);
    }
}

// A known MSAA action precedes the class provider's late alias.
// Keep the native operation available by its explicit win32_* name.
fn default_action(d: &mut Dom, i: usize, default: Option<&mss_mynav::dom::Value>) {
    use mss_mynav::{Action, dom::Routine};
    let run = Run(Routine::Perform(i, Action::Default));
    d.set(i, "msaa_do_default_action", run.clone());
    if matches!(default, Some(Text(_))) {
        d.set(i, "do_default_action", run);
    }
}

#[test]
fn accessible_state_and_known_action_precede_window_fallbacks() {
    use mss_mynav::{Action, dom::Routine};
    let mut d = Dom::default();
    let native = Run(Routine::Message(0, 245, 0, 0));
    d.set(0, "do_default_action", native.clone());
    d.set(0, "win32_button_click", native.clone());
    d.set(0, "disabled", Bool(false));
    set_states(&mut d, 0, 1);
    assert_eq!(d.get(0, "disabled"), Bool(true));
    default_action(&mut d, 0, None);
    assert_eq!(d.get(0, "do_default_action"), native);
    default_action(&mut d, 0, Some(&Text("Press".into())));
    assert_eq!(
        d.get(0, "do_default_action"),
        Run(Routine::Perform(0, Action::Default))
    );
    assert_eq!(d.get(0, "win32_button_click"), native);
}

fn set_states(d: &mut Dom, i: usize, bits: u32) {
    let mut flags = vec![];
    for (k, b) in states(bits) {
        if b {
            flags.push(k.into());
        }
        d.set(i, k, Bool(b));
    }
    d.set(i, "msaa_state", Int((bits as i32).into()));
    if !flags.is_empty() {
        d.set(i, "msaa_state_names", Names(flags));
    }
    d.set(i, "disabled", Bool(bits & 1 != 0));
    d.set(i, "enabled", Bool(bits & 1 == 0));
    d.set(i, "visible", Bool(visible(bits)));
}

#[derive(Default, Copy, Clone, PartialEq, Debug)]
enum Mode {
    #[default]
    Auto,
    Enum,
    Child,
    Navigate,
    Stop,
}
fn mode(method: &str, simple: bool) -> Mode {
    match method {
        "msaa_navigate" => Mode::Navigate,
        _ if simple => Mode::Stop,
        "msaa_enum" => Mode::Enum,
        "msaa_child" => Mode::Child,
        "msaa" | "" => Mode::Auto,
        _ => Mode::Stop,
    }
}

#[cfg(test)]
mod mapping {
    use super::*;
    use mss_mynav::Element;
    #[test]
    fn numeric_state_and_named_state_are_distinct() {
        let mut d = Dom::default();
        let i = d.add(
            0,
            &Element {
                role: "window".into(),
                ..Default::default()
            },
        );
        set_role(&mut d, i, "msaa_role", 10, role(10));
        assert_eq!(d.get(i, "role"), Names(vec!["window".into()]));
        assert_eq!(d.get(i, "msaa_role"), Names(vec!["client".into()]));
        set_role(&mut d, i, "msaa_role", 1000, None);
        assert_eq!(d.get(i, "role"), Int(1000.into()));
        set_states(&mut d, i, 0x10002);
        assert_eq!(d.get(i, "msaa_state"), Int(0x10002.into()));
        assert_eq!(
            d.get(i, "msaa_state_names"),
            Names(vec!["selected".into(), "offscreen".into()])
        );
        assert_eq!(d.get(i, "visible"), Bool(true));
        assert_eq!(d.get(i, "focused"), Bool(false));
    }
    #[test]
    fn explicit_traversal_and_simple_child_rules() {
        assert_eq!(mode("msaa_enum", false), Mode::Enum);
        assert_eq!(mode("msaa_child", false), Mode::Child);
        assert_eq!(mode("msaa", false), Mode::Auto);
        assert_eq!(mode("msaa", true), Mode::Stop);
        assert_eq!(mode("msaa_navigate", true), Mode::Navigate);
        assert_eq!(mode("virtual", false), Mode::Stop);
    }
}

#[cfg(windows)]
pub(super) use com::{Control, queue_event, resolve_event};

#[cfg(windows)]
mod com {
    use super::{Mode, mode};
    use crate::native::{
        accessible2,
        providers::{Handles, Snapshot},
        *,
    };
    use mss_mynav::{Action, Element, dom::Value::*};
    use std::{cell::Cell, collections::HashSet};
    use windows::{
        Win32::System::{
            Ole::{IEnumVARIANT, IOleWindow},
            Variant::*,
        },
        core::{IUnknown, Interface},
    };

    fn number(v: &VARIANT) -> Option<i32> {
        // Read only the active member. The high bytes of a VT_I2 can be uninitialized.
        unsafe {
            let data = &v.Anonymous.Anonymous.Anonymous;
            let n = match v.vt() {
                VT_I2 | VT_UI2 => u32::from(data.uiVal),
                VT_I4 | VT_UI4 | VT_INT | VT_UINT => data.ulVal,
                _ => return None,
            };
            super::integer(v.vt().0, n)
        }
    }
    fn object<T: Interface>(v: &VARIANT) -> Option<T> {
        unsafe {
            let data = &v.Anonymous.Anonymous.Anonymous;
            match v.vt() {
                VT_DISPATCH => data.pdispVal.as_ref()?.cast().ok(),
                VT_UNKNOWN => data.punkVal.as_ref()?.cast().ok(),
                _ => None,
            }
        }
    }
    fn enumerate(e: IEnumVARIANT, count: usize) -> Option<Vec<VARIANT>> {
        let mut items = Vec::with_capacity(count);
        items.resize_with(count, VARIANT::default);
        let mut got = 0;
        unsafe {
            e.Reset().ok()?;
            e.Next(&mut items, &mut got).ok().ok()?;
        }
        items.truncate(got as usize);
        Some(items)
    }

    #[derive(Clone)]
    struct Child(IAccessible, i32);
    impl Child {
        fn resolve(a: &IAccessible, v: &VARIANT) -> Option<Self> {
            if let Some(id) = number(v) {
                if id == 0 {
                    return None;
                }
                if let Some(acc) = unsafe { a.get_accChild(v) }
                    .ok()
                    .and_then(|d| d.cast().ok())
                {
                    return Some(Self(acc, 0));
                }
                return Some(Self(a.clone(), id));
            }
            object(v).map(|acc| Self(acc, 0))
        }
        fn key(&self) -> (usize, i32) {
            (
                self.0
                    .cast::<IUnknown>()
                    .map_or(self.0.as_raw() as usize, |o| o.as_raw() as usize),
                self.1,
            )
        }
        fn children(&self, method: Mode, limit: usize) -> Vec<Self> {
            if method == Mode::Stop || limit == 0 {
                return vec![];
            }
            let mut seen = HashSet::from([self.key()]);
            let mut result = Vec::new();
            unsafe {
                if method == Mode::Navigate {
                    let mut current = self;
                    let mut dir = NAVDIR_FIRSTCHILD;
                    for _ in 0..limit {
                        let Ok(v) = current.0.accNavigate(dir as i32, &current.1.into()) else {
                            break;
                        };
                        let Some(c) = Self::resolve(&current.0, &v) else {
                            break;
                        };
                        if !seen.insert(c.key()) {
                            break;
                        }
                        result.push(c);
                        current = &result[result.len() - 1];
                        dir = NAVDIR_NEXT;
                    }
                    return result;
                }
                let count = (self.0.accChildCount().unwrap_or_default().max(0) as usize).min(limit);
                if count == 0 {
                    return result;
                }
                let values = if method == Mode::Child {
                    None
                } else {
                    self.0
                        .cast()
                        .ok()
                        .and_then(|e| enumerate(e, count))
                        .filter(|v| !v.is_empty())
                };
                if values.is_none() && method == Mode::Enum {
                    return result;
                }
                for n in 0..values.as_ref().map_or(count, Vec::len) {
                    let fallback = VARIANT::from(n as i32 + 1);
                    let v = values
                        .as_ref()
                        .map(|v| &v[n])
                        .filter(|v| !v.is_empty())
                        .unwrap_or(&fallback);
                    if let Some(c) = Self::resolve(&self.0, v)
                        && seen.insert(c.key())
                    {
                        result.push(c);
                    }
                }
            }
            result
        }
    }

    pub(in crate::native) struct Control {
        child: Child,
        path: String,
        role: Option<i32>,
        state: Option<u32>,
        name: Option<String>,
        location: Option<Rect>,
        default: Option<Value>,
        ia2: Option<accessible2::Info>,
    }
    impl Control {
        pub(in crate::native) fn key(&self) -> (usize, i32) {
            self.child.key()
        }
        pub(in crate::native) fn pair(&self) -> (&IAccessible, i32) {
            (&self.child.0, self.child.1)
        }
        pub(in crate::native) fn object_key(a: &IAccessible, id: i32) -> (usize, i32) {
            Child(a.clone(), id).key()
        }
        pub(in crate::native) fn legacy(a: IAccessible, id: i32, root: HWND, i: usize) -> Self {
            Self::read(Child(a, id), root, format!("legacy:{i}"))
        }
        pub(in crate::native) fn point(&self) -> Option<(i32, i32)> {
            let r = self.location?;
            (r.width > 0 && r.height > 0).then(|| {
                (
                    r.x.saturating_add(r.width / 2),
                    r.y.saturating_add(r.height / 2),
                )
            })
        }
        pub(in crate::native) fn simple(&self) -> bool {
            self.child.1 != 0
        }
        pub(in crate::native) fn set(&self, s: &str) -> bool {
            unsafe {
                self.child
                    .0
                    .put_accValue(&self.child.1.into(), &windows::core::BSTR::from(s))
                    .is_ok()
            }
        }
        fn read(child: Child, root: HWND, path: String) -> Self {
            let Child(a, id) = &child;
            let v = VARIANT::from(*id);
            unsafe {
                let mut r = Rect::default();
                let location = a
                    .accLocation(&mut r.x, &mut r.y, &mut r.width, &mut r.height, &v)
                    .ok()
                    .map(|()| r);
                let role = a.get_accRole(&v).ok().as_ref().and_then(number);
                let state = a
                    .get_accState(&v)
                    .ok()
                    .as_ref()
                    .and_then(number)
                    .map(|n| n as u32);
                let name = a.get_accName(&v).ok().map(|s| s.to_string());
                let default = a.get_accDefaultAction(&v).ok().map(|s| {
                    if s.is_empty() {
                        Bool(false)
                    } else {
                        Text(s.to_string())
                    }
                });
                let ia2 = if *id == 0 {
                    accessible2::Info::query(a, root)
                } else {
                    None
                };
                Self {
                    child,
                    path,
                    role,
                    state,
                    name,
                    location,
                    default,
                    ia2,
                }
            }
        }
        fn identity(&self) -> Option<(usize, i32)> {
            let info = self.ia2.as_ref()?;
            Some((info.window.0 as usize, info.id?))
        }
        pub(in crate::native) fn element(&self) -> Element {
            let state = self.state.unwrap_or_default();
            let mut actions = vec![];
            if matches!(self.default, Some(Text(_))) {
                actions.push(Action::Default)
            }
            if state & 0x100000 != 0 {
                actions.push(Action::Focus)
            }

            Element {
                role: self.role.and_then(super::role).unwrap_or_default().into(),
                rect: self.location.unwrap_or_default(),
                name: self.name.clone().unwrap_or_default(),
                selected: state & 2 != 0,
                focused: state & 4 != 0,
                focusable: state & 0x100000 != 0,
                visible: super::visible(state),
                enabled: state & 1 == 0,
                actions,
            }
        }
    }

    use super::Settings;
    impl Snapshot {
        pub(in crate::native) fn accessible(
            &mut self,
            hwnd: HWND,
            budget: &mut usize,
            settings: &Settings,
        ) {
            let Some(parent) = self.lookup(hwnd) else {
                return;
            };
            let mut raw = std::ptr::null_mut();
            let event = match EVENT_OBJECT.take() {
                Some((w, acc)) if w == hwnd => Some(acc),
                other => {
                    EVENT_OBJECT.set(other);
                    None
                }
            };
            let acc = if let Some(acc) = event {
                acc
            } else {
                unsafe {
                    if AccessibleObjectFromWindow(
                        hwnd,
                        OBJID_CLIENT.0 as u32,
                        &IAccessible::IID,
                        &mut raw,
                    )
                    .is_err()
                        || raw.is_null()
                    {
                        return;
                    }
                    IAccessible::from_raw(raw)
                }
            };

            let mut stack = vec![(
                Child(acc, 0),
                parent,
                0,
                format!("msaa:{}", hwnd.0 as usize),
                0u32,
            )];
            let mut seen = HashSet::new();
            while let Some((child, parent, depth, path, flags)) = stack.pop() {
                if *budget == 0 {
                    break;
                }
                *budget -= 1;
                if !seen.insert(child.key()) {
                    continue;
                }
                if depth != 0
                    && child.1 == 0
                    && let Ok(w) = child.0.cast::<IOleWindow>()
                    && let Ok(other) = unsafe { w.GetWindow() }
                    && other != hwnd
                    && !other.is_invalid()
                {
                    continue;
                }
                let mut c = Control::read(child, hwnd, path);
                if flags != 0 {
                    c.state = Some(c.state.unwrap_or_default() | flags);
                }
                if c.ia2.as_ref().is_some_and(|ia| ia.window != hwnd) {
                    continue;
                }
                let item = c.element();
                let method = mode(
                    settings.methods.get(&c.path).map_or("", String::as_str),
                    c.child.1 != 0,
                );
                let children = if depth < 32 {
                    c.child.children(method, budget.saturating_sub(stack.len()))
                } else {
                    vec![]
                };
                let mut focused = None;
                let mut selection = vec![];
                if !children.is_empty() {
                    unsafe {
                        focused = c
                            .child
                            .0
                            .accFocus()
                            .ok()
                            .and_then(|v| Child::resolve(&c.child.0, &v))
                            .map(|x| x.key());
                        if let Ok(v) = c.child.0.accSelection() {
                            let variants = object(&v)
                                .and_then(|e| enumerate(e, children.len()))
                                .unwrap_or_else(|| vec![v]);
                            selection = variants
                                .iter()
                                .filter_map(|v| Child::resolve(&c.child.0, v))
                                .map(|x| x.key())
                                .collect();
                        }
                    }
                }
                let path = c.path.clone();
                let handle = Handles {
                    msaa: Some(c),
                    ..Default::default()
                };
                let index = if depth == 0 {
                    self.merge(parent, item, handle)
                } else {
                    self.add(parent, item, handle)
                };
                for (j, child) in children.into_iter().enumerate().rev() {
                    let key = child.key();
                    let flags = 4 * u32::from(focused == Some(key))
                        + 2 * u32::from(selection.contains(&key));
                    stack.push((child, index, depth + 1, format!("{path}/{j}"), flags));
                }
            }
        }
        pub(in crate::native) fn relations(&self, d: &mut Dom) {
            let mut metadata = accessible2::Metadata::default();
            let ids: HashMap<_, _> = self
                .handles
                .iter()
                .enumerate()
                .filter_map(|(i, h)| Some((h.msaa.as_ref()?.identity()?, i)))
                .collect();
            for (i, h) in self.handles.iter().enumerate() {
                if let Some(info) = h.msaa.as_ref().and_then(|m| m.ia2.as_ref()) {
                    if let Text(s) = d.get(i, "ia2_attributes") {
                        metadata.add(i, &s);
                    }
                    info.relations(d, i, &mut metadata, &ids)
                }
            }
            d.attach(Rc::new(metadata));
        }
    }

    impl Handles {
        pub(in crate::native) fn perform_msaa(&self, action: Action) -> bool {
            let Some(c) = &self.msaa else { return false };
            let Child(a, id) = &c.child;
            let id = &VARIANT::from(*id);
            unsafe {
                match action {
                    Action::Default
                    | Action::Invoke
                    | Action::Toggle
                    | Action::ExpandCollapse
                    | Action::Collapse => a.accDoDefaultAction(id),
                    Action::Focus => a.accSelect(SELFLAG_TAKEFOCUS as i32, id),
                    Action::Select => a.accSelect(SELFLAG_TAKESELECTION as i32, id),
                    _ => return false,
                }
                .is_ok()
            }
        }
        pub(in crate::native) fn populate_msaa(&self, d: &mut Dom, i: usize) {
            let Some(c) = &self.msaa else { return };
            let Child(acc, id) = &c.child;
            d.set(i, "msaa_path", Text(c.path.clone()));
            d.set(i, "is_msaa_element", Bool(true));
            d.set(i, "msaa_object", Bool(!c.simple()));
            d.set(i, "set_value", Method(i, "set_value".into()));
            if let Some(role) = c.role {
                super::set_role(d, i, "msaa_role", role, super::role(role));
            }
            if let Some(state) = c.state {
                super::set_states(d, i, state);
                if state & 0x200000 != 0 {
                    d.set(i, "select", Run(Routine::Perform(i, Action::Select)));
                }
            }
            if let Some(s) = &c.name {
                for k in ["name", "msaa_name"] {
                    d.set(i, k, Text(s.clone()));
                }
            }
            if let Some(r) = c.location {
                for (k, n) in [
                    ("x", r.x),
                    ("y", r.y),
                    ("width", r.width),
                    ("height", r.height),
                ] {
                    d.set(i, &format!("msaa_{k}"), Int(n.into()));
                    d.set(i, k, Int(n.into()));
                }
            }
            if c.state.is_some_and(|s| s & 0x20000000 == 0)
                && let Ok(value) = unsafe { acc.get_accValue(&(*id).into()) }
            {
                for k in ["msaa_value", "value"] {
                    d.set(i, k, Text(value.to_string()));
                }
            }
            if let Some(value) = &c.default {
                for k in ["msaa_default_action", "default_action"] {
                    d.set(i, k, value.clone());
                }
            }
            super::default_action(d, i, c.default.as_ref());
            if let Some(info) = &c.ia2 {
                info.populate(d, i, acc);
                if self.hwnd.is_none()
                    && let Some((hwnd, id)) = c.identity()
                {
                    d.set(i, "hwnd_id", Text(format!("ia2:{hwnd}:{id}")));
                }
            }
        }
    }

    // Out-of-context WinEvents arrive on the installing thread. Never query
    // COM from the callback. One pending event invalidates the whole snapshot.
    thread_local! {
        static PENDING:Cell<Option<(HWND,i32,i32)>>=const {Cell::new(None)};
    }
    pub(in crate::native) fn queue_event(hwnd: HWND, object: i32, child: i32) {
        PENDING.set(Some((hwnd, object, child)))
    }
    pub(in crate::native) fn resolve_event(foreground: Option<HWND>) {
        EVENT_OBJECT.take();
        unsafe {
            let Some((w, obj, id)) = PENDING.take() else {
                return;
            };
            let Some(root) = foreground else { return };
            if w != root && !IsChild(root, w).as_bool() {
                return;
            }
            if obj == OBJID_CLIENT.0 && id >= 0 {
                let mut a = None;
                let mut v = VARIANT::default();
                if AccessibleObjectFromEvent(w, obj as u32, id as u32, &mut a, &mut v).is_ok()
                    && let Some(acc) = a
                    && number(&v) == Some(id)
                {
                    // A simple child's event returns the parent object.
                    // An object child returned as SELF is not the root.
                    EVENT_OBJECT.set(Some((w, acc)));
                }
            }
        }
    }
    thread_local! {
        static EVENT_OBJECT:Cell<Option<(HWND,IAccessible)>>=const {Cell::new(None)};
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::System::Ole::IEnumVARIANT_Impl;
        use windows_core::{HRESULT, implement};
        #[implement(IEnumVARIANT)]
        struct Partial;
        impl IEnumVARIANT_Impl for Partial_Impl {
            fn Reset(&self) -> windows_core::Result<()> {
                Ok(())
            }
            fn Next(&self, n: u32, items: *mut VARIANT, got: *mut u32) -> HRESULT {
                if n < 2 || items.is_null() || got.is_null() {
                    return E_INVALIDARG;
                }
                unsafe {
                    items.write(2.into());
                    items.add(1).write(7.into());
                    *got = 2;
                }
                S_FALSE
            }
            fn Skip(&self, _: u32) -> HRESULT {
                E_NOTIMPL
            }
            fn Clone(&self) -> windows_core::Result<IEnumVARIANT> {
                Err(E_NOTIMPL.into())
            }
        }
        #[test]
        fn partial_enum_honours_fetched_count_and_child_ids() {
            let v = enumerate(Partial.into(), 4).unwrap();
            assert_eq!(v.iter().map(number).collect::<Vec<_>>(), [Some(2), Some(7)]);
            assert!(enumerate(Partial.into(), 1).is_none());
        }
        #[test]
        fn native_variants_read_only_active_members() {
            assert_eq!(number(&VARIANT::from(-5i32)), Some(-5));
            assert_eq!(number(&VARIANT::from(0xffffffffu32)), Some(-1));
            assert_eq!(number(&VARIANT::default()), None);
            assert_eq!(number(&VARIANT::from("5")), None);
            assert!(object::<IAccessible>(&VARIANT::from(1i32)).is_none());
        }
    }
}

#[derive(Default)]
pub(super) struct Settings {
    methods: std::collections::HashMap<String, String>,
    stopped: std::collections::HashSet<i32>,
    no_uia_children: std::collections::HashSet<String>,
}
impl Settings {
    pub(super) fn hwnd_children(&self, hwnd: i32) -> bool {
        !self.stopped.contains(&hwnd)
    }
    // A rule can stop a walk after the first snapshot revealed its role.
    /// Whether it removed anything.
    pub(super) fn prune(d: &mut Dom, count: usize) -> bool {
        let mut removed = false;
        for i in 1..count {
            if d.get(i, "recurse") == Bool(false) && !d.get(i, "recurse_method").truth() {
                while let Some(&child) = d.children(i).last() {
                    d.remove(child);
                    removed = true;
                }
            }
        }
        removed
    }
    pub(super) fn descend(&self, id: &str) -> bool {
        !self.no_uia_children.contains(id)
    }
    pub(super) fn update(&mut self, d: &Dom, count: usize) -> Option<u64> {
        let old_hwnds = std::mem::take(&mut self.stopped);
        let old_methods = std::mem::take(&mut self.methods);
        let old_stops = std::mem::take(&mut self.no_uia_children);
        let mut interval = None;
        for i in 1..count {
            if [
                "poll_msaa_state",
                "poll_msaa_location",
                "poll_uia_enabled",
                "poll_uia_offscreen",
                "poll_uia_bounding_rectangle",
            ]
            .iter()
            .any(|k| d.get(i, k).truth())
            {
                interval = Some(200);
            }
            let method = match d.get(i, "recurse_method") {
                Text(s) => s,
                _ if d.get(i, "recurse") == Bool(false) => String::from("none"),
                _ => continue,
            };
            if method == "none"
                && let Some(h) = d.get(i, "win32_hwnd").number()
            {
                self.stopped.insert(h as i32);
            }
            // A UIA root alone does not guarantee a working walker on Wine.
            if method != "uia" {
                if let Text(path) = d.get(i, "msaa_path") {
                    self.methods.insert(path, method);
                }
                if let Text(id) = d.get(i, "uia_path") {
                    self.no_uia_children.insert(id);
                }
            }
        }
        // A first walk can reveal a traversal override. Reconcile it even
        // when the control never emits another event. Removed descendants
        // alone must not trigger an endless rescan.
        if self
            .methods
            .iter()
            .any(|(key, value)| old_methods.get(key) != Some(value))
            || self.stopped != old_hwnds
            || !self.no_uia_children.is_subset(&old_stops)
        {
            return Some(0);
        }
        interval
    }
}

#[cfg(test)]
mod tracking {
    use super::*;
    #[test]
    fn stopped_branch_is_hidden_and_skipped_on_next_scan() {
        let mut d = Dom::default();
        d.add(0, &Default::default());
        d.add(1, &Default::default());
        d.set(1, "recurse", Bool(false));
        d.set(1, "win32_hwnd", Num(5.));
        d.set(1, "uia_path", Text("combo".into()));
        Settings::prune(&mut d, 3);
        assert!(d.children(1).is_empty());
        let mut s = Settings::default();
        assert_eq!(s.update(&d, 3), Some(0));
        assert!(!s.hwnd_children(5) && !s.descend("combo"));
    }
    #[test]
    fn explicit_recursion_and_polling_are_reset_on_refresh() {
        let mut d = Dom::default();
        d.add(0, &Default::default());
        d.set(1, "uia_path", Text("a".into()));
        d.set(1, "msaa_path", Text("b".into()));
        d.set(1, "recurse_method", Text("msaa_navigate".into()));
        d.set(1, "poll_msaa_location", Bool(true));
        let mut s = Settings::default();
        assert_eq!(s.update(&d, 2), Some(0));
        assert_eq!(s.update(&d, 2), Some(200));
        assert_eq!(s.methods["b"], "msaa_navigate");
        assert!(!s.descend("a"));
        assert_eq!(s.update(&d, 1), None);
        assert!(s.descend("a"));
        assert!(s.methods.is_empty());
    }
}
