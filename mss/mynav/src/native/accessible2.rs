// Adapted from Xalia Accessible2Provider, Copyright (c) 2022 Esme Povirk. MIT, see ../../LICENSE-Xalia.
pub(super) const ROLES: &[&str] = &[
    "canvas",
    "caption",
    "check_menu_item",
    "color_chooser",
    "date_editor",
    "desktop_icon",
    "desktop_pane",
    "directory_pane",
    "editbar",
    "embedded_object",
    "endnote",
    "file_chooser",
    "font_chooser",
    "footer",
    "footnote",
    "from",
    "frame",
    "glass_pane",
    "header",
    "heading",
    "icon",
    "image_map",
    "input_method_window",
    "internal_frame",
    "label",
    "layered_pane",
    "note",
    "option_pane",
    "page",
    "paragraph",
    "radio_menu_item",
    "redundant_object",
    "root_pane",
    "ruler",
    "scroll_pane",
    "selection",
    "shape",
    "split_pane",
    "tear_off_menu",
    "terminal",
    "text_frame",
    "toggle_button",
    "view_port",
    "complementary_content",
];

fn role(id: i32) -> Option<&'static str> {
    super::msaa::role(id).or_else(|| ROLES.get(id.checked_sub(0x401)? as usize).copied())
}

// IA2 escapes punctuation with backslashes. Keep the raw string too,
// since compound values can contain their own key/value pairs.
fn attributes(s: &str) -> Vec<(String, String)> {
    let (mut key, mut value) = (String::new(), String::new());
    let (mut escaped, mut in_value) = (false, false);
    let mut pairs = vec![];
    for c in s.chars().chain([';']) {
        match c {
            '\\' if !escaped => {
                escaped = true;
                continue;
            }
            ':' if !escaped && !in_value => in_value = true,
            ';' if !escaped => {
                if in_value && !key.is_empty() {
                    pairs.push((std::mem::take(&mut key), std::mem::take(&mut value)));
                }
                key.clear();
                value.clear();
                in_value = false;
            }
            _ if in_value => value.push(c),
            _ => key.push(c),
        }
        escaped = false;
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ia2_uses_both_role_ranges() {
        assert_eq!(role(43), Some("push_button"));
        assert_eq!(role(0x400), None);
        assert_eq!(role(0x401), Some("canvas"));
        assert_eq!(role(0x42a), Some("toggle_button"));
        assert_eq!(role(0x42d), None);
    }
    #[test]
    fn escaped_attribute_delimiters() {
        assert_eq!(
            attributes(r"tag:a\;b;bad;k\:ey:c\\d"),
            [("tag".into(), "a;b".into()), ("k:ey".into(), r"c\d".into())]
        );
    }
}

#[cfg(windows)]
pub(super) use com::Info;

#[cfg(windows)]
mod com {
    use crate::native::{msaa, *};
    use mss_mynav::dom::Value::*;
    use std::ffi::c_void;
    use windows::core::{BSTR, GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface};

    // IA2 is not in the Windows metadata. These are the vtable prefixes
    // from Xalia Interop/Win32.cs. Windows LONG is 32 bits even on x64.
    type Ptr = *mut c_void;
    type StringGetter = unsafe extern "system" fn(Ptr, *mut BSTR) -> HRESULT;
    type LongGetter = unsafe extern "system" fn(Ptr, *mut i32) -> HRESULT;
    #[repr(C)]
    struct Ia2Table {
        base: IAccessible_Vtbl,
        count: LongGetter,
        relation: unsafe extern "system" fn(Ptr, i32, *mut Option<Relation>) -> HRESULT,
        relations: usize,
        role: LongGetter,
        // scrollTo through localizedExtendedStates
        unused: [usize; 9],
        unique_id: LongGetter,
        window: unsafe extern "system" fn(Ptr, *mut HWND) -> HRESULT,
        index: usize,
        locale: usize,
        attributes: StringGetter,
    }
    #[repr(C)]
    struct ApplicationTable {
        base: IUnknown_Vtbl,
        app: StringGetter,
        version: StringGetter,
        toolkit: StringGetter,
        toolkit_version: StringGetter,
    }
    #[repr(C)]
    struct RelationTable {
        base: IUnknown_Vtbl,
        kind: StringGetter,
        localized: usize,
        count: LongGetter,
        target: unsafe extern "system" fn(Ptr, i32, *mut Option<IUnknown>) -> HRESULT,
    }
    macro_rules! interface {
        ($name:ident,$table:ident,$iid:literal) => {
            #[repr(transparent)]
            #[derive(Clone)]
            struct $name(IUnknown);
            // SAFETY: the IID selects the matching prefix above. IUnknown
            // supplies the inherited reference counting and pointer layout.
            unsafe impl Interface for $name {
                type Vtable = $table;
                const IID: GUID = GUID::from_u128($iid);
            }
        };
    }
    interface!(Ia2, Ia2Table, 0xe89f726e_c4f4_4c19_bb19_b647d7fa8478);
    interface!(
        Application,
        ApplicationTable,
        0xd49ded83_5b25_43f4_9b95_93b44595979e
    );
    interface!(
        Relation,
        RelationTable,
        0x7cdf86ee_c3da_496a_bda4_281b336e1fdc
    );

    fn service<T: Interface>(acc: &IAccessible) -> Option<T> {
        if let Ok(sp) = acc.cast::<IServiceProvider>() {
            for sid in [IAccessible::IID, T::IID] {
                if let Ok(result) = unsafe { sp.QueryService::<T>(&sid) } {
                    return Some(result);
                }
            }
        }
        acc.cast().ok()
    }

    // Keep the receiver borrowed until the returned BSTR has been copied.
    unsafe fn string(obj: &impl Interface, get: StringGetter) -> Option<String> {
        let mut s = BSTR::new();
        (unsafe { get(obj.as_raw(), &mut s) } == S_OK).then(|| s.to_string())
    }
    unsafe fn long(obj: &impl Interface, get: LongGetter) -> Option<i32> {
        let mut n = 0;
        (unsafe { get(obj.as_raw(), &mut n) } == S_OK).then_some(n)
    }

    pub(in crate::native) struct Info {
        object: Ia2,
        pub(in crate::native) window: HWND,
        pub(in crate::native) id: Option<i32>,
    }
    impl Info {
        pub(in crate::native) fn query(acc: &IAccessible, root: HWND) -> Option<Self> {
            let object = service::<Ia2>(acc)?;
            let mut window = HWND::default();
            unsafe {
                let t = object.vtable();
                if (t.window)(object.as_raw(), &mut window) != S_OK || window.is_invalid() {
                    window = root;
                }
                let id = long(&object, t.unique_id);
                Some(Self { object, window, id })
            }
        }
        pub(in crate::native) fn populate(&self, d: &mut Dom, i: usize, acc: &IAccessible) {
            d.set(i, "is_accessible2_element", Bool(true));
            let o = &self.object;
            unsafe {
                let t = o.vtable();
                if let Some(id) = long(o, t.role) {
                    msaa::set_role(d, i, "ia2_role", id, super::role(id));
                }
                if let Some(s) = string(o, t.attributes) {
                    d.set(i, "ia2_attribute", Method(i, "ia2_attribute".into()));
                    d.set(i, "ia2_attributes", Text(s));
                }
                if let Some(a) = service::<Application>(acc) {
                    let t = a.vtable();
                    for (k, get) in [
                        ("app_name", t.app),
                        ("app_version", t.version),
                        ("toolkit_name", t.toolkit),
                        ("toolkit_version", t.toolkit_version),
                    ] {
                        if let Some(s) = string(&a, get) {
                            if k == "toolkit_name" {
                                d.set(i, "toolkit", Text(s.clone()));
                            }
                            d.set(i, &format!("acc2_{k}"), Text(s));
                        }
                    }
                }
            }
        }

        pub(in crate::native) fn relations(
            &self,
            d: &mut Dom,
            i: usize,
            metadata: &mut super::Metadata,
            ids: &HashMap<(usize, i32), usize>,
        ) {
            let o = &self.object;
            let mut kinds = Vec::new();
            unsafe {
                let t = o.vtable();
                for n in 0..long(o, t.count).unwrap_or_default().min(64) {
                    let mut r = None;
                    if (t.relation)(o.as_raw(), n, &mut r) != S_OK {
                        continue;
                    }
                    let Some(r) = r else { continue };
                    let rt = r.vtable();
                    let Some(kind) = string(&r, rt.kind) else {
                        continue;
                    };
                    let mut targets = Vec::new();
                    for j in 0..long(&r, rt.count).unwrap_or_default().min(64) {
                        let mut target = None;
                        if (rt.target)(r.as_raw(), j, &mut target) == S_OK
                            && let Some(acc) = target.and_then(|x| x.cast().ok())
                            && let Some(info) = Info::query(&acc, self.window)
                            && let Some(id) = info.id
                            && let Some(&node) = ids.get(&(info.window.0 as usize, id))
                        {
                            targets.push(node);
                        }
                    }
                    metadata.link(i, kind.clone(), targets);
                    kinds.push(kind);
                }
            }
            if !kinds.is_empty() {
                d.set(i, "ia2_relation", Method(i, "ia2_relation".into()));
                d.set(i, "ia2_relations", Names(kinds));
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn ia2_slots_follow_iaccessible() {
            use std::mem::{offset_of, size_of};
            let slot = size_of::<usize>();
            assert_eq!(offset_of!(Ia2Table, role), 31 * slot);
            assert_eq!(offset_of!(Ia2Table, unique_id), 41 * slot);
            assert_eq!(offset_of!(Ia2Table, attributes), 45 * slot);
            assert_eq!(offset_of!(ApplicationTable, toolkit), 5 * slot);
            assert_eq!(offset_of!(RelationTable, target), 6 * slot);
        }
    }
}

// Relation targets are DOM nodes, so resolve them after building the whole tree.
use mss_mynav::{
    dom::Value::{self, *},
    provider::Provider,
};
use std::collections::HashMap;
#[derive(Default)]
pub(super) struct Metadata {
    attributes: HashMap<usize, HashMap<String, String>>,
    targets: HashMap<usize, HashMap<String, Vec<usize>>>,
}
impl Metadata {
    pub(super) fn add(&mut self, node: usize, s: &str) {
        self.attributes
            .insert(node, attributes(s).into_iter().collect());
    }
    fn link(&mut self, node: usize, kind: String, targets: Vec<usize>) {
        self.targets
            .entry(node)
            .or_default()
            .entry(kind)
            .or_default()
            .extend(targets);
    }
}
impl Provider for Metadata {
    fn apply(&self, node: usize, key: &str, args: &[Value]) -> Value {
        match (key, args) {
            ("ia2_attribute", [Text(name)]) => self
                .attributes
                .get(&node)
                .and_then(|m| m.get(name))
                .cloned()
                .map_or(Undefined, Text),
            ("ia2_relation", [Text(kind), rest @ ..]) => {
                let index = match rest {
                    [] => 0,
                    [n] => match n.number() {
                        Some(n) if n >= 0. && n.fract() == 0. => n as usize,
                        _ => return Undefined,
                    },
                    _ => return Undefined,
                };
                self.targets
                    .get(&node)
                    .and_then(|m| m.get(kind))
                    .and_then(|v| v.get(index))
                    .copied()
                    .map_or(Undefined, Node)
            }
            _ => Undefined,
        }
    }
}

#[cfg(test)]
mod lookup_tests {
    use super::*;
    #[test]
    fn gudl_follows_relation_targets_and_reads_escaped_attributes() {
        use mss_mynav::{dom::Dom, gudl::parse};
        let mut d = Dom::default();
        let mut m = Metadata::default();
        let a = d.add(0, &Default::default());
        let b = d.add(0, &Default::default());
        d.set(b, "name", Text("Play".into()));
        m.add(a, r"label:A\;B");
        m.link(a, "labelledBy".into(), vec![b]);
        for k in ["ia2_attribute", "ia2_relation"] {
            d.set(a, k, Method(a, k.into()));
        }
        d.attach(std::rc::Rc::new(m));
        let rules = parse(
            r#"if (ia2_attribute("label") == "A;B") { caption: ia2_relation("labelledBy").name; }"#,
        )
        .unwrap();
        d.evaluate(&rules, None);
        assert_eq!(d.get(a, "caption"), Text("Play".into()));
    }
    #[test]
    fn named_attributes_and_relation_targets_are_scoped_to_their_owner() {
        let mut m = Metadata::default();
        m.add(2, r"tag:span;label:A\;B");
        m.link(2, "labelledBy".into(), vec![4, 6]);
        let kind = Text("labelledBy".into());
        assert_eq!(
            m.apply(2, "ia2_attribute", &[Text("label".into())]),
            Text("A;B".into())
        );
        assert_eq!(
            m.apply(2, "ia2_relation", std::slice::from_ref(&kind)),
            Node(4)
        );
        assert_eq!(
            m.apply(2, "ia2_relation", &[kind.clone(), Int(1.into())]),
            Node(6)
        );
        assert_eq!(
            m.apply(2, "ia2_relation", &[kind.clone(), Num(-1.)]),
            Undefined
        );
        assert_eq!(m.apply(3, "ia2_relation", &[kind]), Undefined);
    }
}

// Xalia returns false for a known role that does not match, and undefined
// when the provider cannot report a role. Bare predicates use the same
// aliases as role.foo, including IA2's inherited MSAA roles.
pub(super) fn role_test(d: &mss_mynav::dom::Dom, node: usize, key: &str) -> Value {
    use super::{msaa, uia};
    use std::sync::OnceLock;
    static KEYS: OnceLock<HashMap<String, Vec<&'static str>>> = OnceLock::new();
    let keys = KEYS.get_or_init(|| {
        let mut map = HashMap::<String, Vec<_>>::new();
        for (prop, table, aliases) in [
            (
                "uia_control_type",
                uia::ROLES,
                uia::names as fn(&str) -> Vec<String>,
            ),
            ("ia2_role", ROLES, msaa::names),
            ("ia2_role", msaa::ROLES, msaa::names),
            ("msaa_role", msaa::ROLES, msaa::names),
        ] {
            for name in table.iter().flat_map(|s| aliases(s)) {
                map.entry(name).or_default().push(prop);
            }
        }
        map
    });
    if let Some(props) = keys.get(key) {
        for prop in props {
            match d.get(node, prop) {
                Names(names) => return Bool(names.iter().any(|s| s == key)),
                Int(_) => return Bool(false),
                _ => {}
            }
        }
    }
    Undefined
}

#[cfg(test)]
mod predicates {
    use super::*;
    #[test]
    fn unavailable_roles_defer_and_known_roles_answer_false() {
        let mut d = mss_mynav::dom::Dom::default();
        assert_eq!(role_test(&d, 0, "pushbutton"), Undefined);
        d.set(
            0,
            "ia2_role",
            Names(super::super::msaa::names("toggle_button")),
        );
        assert_eq!(role_test(&d, 0, "pushbutton"), Bool(false));
        assert_eq!(role_test(&d, 0, "togglebutton"), Bool(true));
        assert_eq!(role_test(&d, 0, "unrelated"), Undefined);
    }
}
