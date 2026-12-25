// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::{
    command_thread::{Priority, Worker},
    connection::Probe,
    remote_process_memory::Remote,
    win32::*,
    *,
};
use crate::native::providers::Handles;
use mss_mynav::{Action, provider::Provider};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

#[derive(Clone, Copy)]
pub(super) struct Control {
    pub hwnd: HWND,
    pub kind: Kind,
    pub style: u32,
    pub client: Rect,
    pub scale: f64,
    pub dpi: u32,
    pub count: i32,
    pub view: i32,
    pub extended: i32,
    pub pid: u32,
}
#[derive(Clone, Copy)]
pub(super) enum Target {
    Window,
    Bar(bool, i32),
    ListRow(i32, Option<Rect>),
    ListBoxRow(i32),
    Tree(usize),
    Item,
}
pub(super) type Remainder = Rc<RefCell<HashMap<(usize, bool), f64>>>;
pub(super) struct Windows {
    pub active: HWND,
    pub worker: Rc<Worker>,
    pub remainder: Remainder,
    pub by_handle: HashMap<usize, usize>,
    pub nodes: HashMap<usize, (Control, Target)>,
    pub probes: Vec<Probe>,
    pub points: HashMap<usize, (i32, i32)>,
}
impl Windows {
    pub fn new(active: HWND, worker: Rc<Worker>, remainder: Remainder) -> Self {
        Self {
            active,
            worker,
            remainder,
            by_handle: HashMap::new(),
            nodes: HashMap::new(),
            probes: vec![],
            points: HashMap::new(),
        }
    }
    pub fn discover(&mut self, d: &mut Dom, handles: &[Handles]) {
        for (i, h) in handles.iter().enumerate() {
            if let Some(w) = h.hwnd {
                self.by_handle.insert(w.0 as usize, i);
            }
        }
        connection::gui(d, &self.by_handle, self.active);
        for (i, h) in handles.iter().enumerate() {
            if let Some(w) = h.hwnd {
                let mut p = Props::new(d, i);
                let control = self.read(&mut p, w);
                self.nodes.insert(i, (control, Target::Window));
            } else if let Node(parent) = d.get(i, "parent") {
                let owner = match d.get(parent, "win32_hwnd_element") {
                    Node(n) => n,
                    _ => continue,
                };
                msaa_child::inherit(&mut Props::new(d, i), owner)
            }
        }
    }
    fn probe(&mut self, h: HWND, message: u32) -> Option<i32> {
        let previous = query(h, message);
        self.probes.push(Probe {
            hwnd: h.0 as usize,
            message,
            previous,
        });
        previous
    }
    fn read(&mut self, p: &mut Props, h: HWND) -> Control {
        let raw = h.0 as usize;
        let class_name = class(h, false);
        let real = class(h, true);
        let kind = route(if real.is_empty() { &class_name } else { &real }, || {
            send(h, WM_GETOBJECT, 0, -12).unwrap_or_default() as i32
        });
        let s = style(h);
        let mut pid = 0;
        let tid = unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        let top = p.dom.get(p.i, "parent") == Node(0);
        p.window(kind, s, top);
        p.put("hwnd_id", Text(format!("{pid}:{raw}")));
        p.put("win32_hwnd hwnd", int(raw as i32));
        p.put("win32_hwnd_element hwnd_element", Node(p.i));
        p.put("win32_tid tid", int(tid as i32));
        p.put("win32_pid pid", int(pid as i32));
        p.put("application_name", p.dom.get(p.i, "win32_process_name"));
        p.put("win32_class_name class_name", Text(class_name.clone()));
        p.put("win32_real_class_name real_class_name", Text(real));
        if class_name.starts_with("WindowsForms10.") {
            for (msg, key) in [
                ("WM_GETCONTROLTYPE", "winforms_control_type"),
                ("WM_GETCONTROLNAME", "winforms_control_name"),
            ] {
                if let Some(m) = register(msg)
                    && let Some(n) = send(h, m, 0, 0)
                    && n != 0
                    && let Some(name) = Remote::open(h).and_then(|mut mem| mem.winforms(m, n))
                {
                    if key == "winforms_control_type" {
                        p.put(
                            "class_name",
                            Text(name.split(',').next().unwrap_or_default().into()),
                        )
                    }
                    p.put(key, Text(name))
                }
            }
        }
        let r = p.dom.rect(p.i);
        p.coords("", r);
        let client = client(h).unwrap_or(r);
        p.coords("client_", client);
        let (dpi, scale) = dpi(h);
        let id = unsafe { GetDlgCtrlID(h) };
        if s & WS_CHILD.0 != 0 {
            p.put("win32_control_id control_id", int(id))
        }
        let name = self
            .worker
            .submit(Priority::Query, move || text(HWND(raw as _)))
            .and_then(|rx| rx.recv().ok().flatten())
            .map(Text)
            .unwrap_or_else(|| p.dom.get(p.i, "name"));
        p.put("win32_window_text window_text", name.clone());
        if !p.dom.get(p.i, "name").truth() || name.truth() {
            p.put("name", name)
        }
        p.put(
            "win32_enable_window enable_window",
            Run(Routine::Enable(p.i, true)),
        );
        p.put(
            "win32_disable_window disable_window",
            Run(Routine::Enable(p.i, false)),
        );
        p.put(
            "win32_set_focus set_focus",
            Run(Routine::Perform(p.i, Action::Focus)),
        );
        let mut c = Control {
            hwnd: h,
            pid,
            kind,
            style: s,
            client,
            scale,
            dpi,
            count: 0,
            view: 0,
            extended: 0,
        };
        let count_msg = match kind {
            Header => HDM_GETITEMCOUNT,
            ListBox => LB_GETCOUNT,
            ListView => LVM_GETITEMCOUNT,
            Tab => TCM_GETITEMCOUNT,
            _ => 0,
        };
        if count_msg != 0
            && let Some(n) = query(h, count_msg).filter(|&n| n >= 0)
        {
            c.count = n;
            p.put("win32_item_count item_count", int(n))
        }
        match kind {
            Dialog => {
                if let Some(n) = query(h, DM_GETDEFID) {
                    p.put("win32_dialog_defid defid", int(dialog::defid(n)))
                }
            }
            Button => {
                let default = if let Node(parent) = p.dom.get(p.i, "parent") {
                    p.dom
                        .get(parent, "win32_dialog_defid")
                        .number()
                        .map(|n| n as i32 == id)
                } else {
                    None
                };
                button::state(p, s, default, query(h, BM_GETSTATE))
            }
            ComboBox => {
                let list = combo_list(h);
                if let Some(i) = list.and_then(|w| self.by_handle.get(&(w.0 as usize))) {
                    p.put("win32_combo_box_list_element list_element", Node(*i))
                }
                if s & 3 != 1 {
                    combo_box::actions(p, raw as isize);
                    let dropped = list
                        .map(|l| style(l) & WS_VISIBLE.0 != 0)
                        .or_else(|| query(h, CB_GETDROPPEDSTATE).map(|n| n != 0));
                    if let Some(v) = dropped {
                        p.put(
                            "win32_combo_box_dropped_state dropped_state expanded",
                            Bool(v),
                        )
                    }
                }
            }
            ListBox => {
                for (msg, k) in [
                    (LB_GETITEMHEIGHT, "win32_item_height item_height"),
                    (LB_GETTOPINDEX, "win32_top_index top_index"),
                ] {
                    if let Some(n) = query(h, msg) {
                        p.put(k, int(n))
                    }
                }
            }
            ListView => {
                let modern = send(h, LVM_SETVIEW, usize::MAX, 0).is_some_and(|v| v as i32 == -1);
                p.put("win32_is_comctl6", Bool(modern));
                c.view = if modern {
                    query(h, LVM_GETVIEW).unwrap_or(-1)
                } else {
                    (s & 3) as i32
                };
                let ex = self.probe(h, LVM_GETEXTENDEDLISTVIEWSTYLE);
                c.extended = ex.unwrap_or_default();
                list_view::view(p, c.view, ex)
            }
            TreeView => {
                if let Some(ex) = self.probe(h, TVM_GETEXTENDEDSTYLE) {
                    c.extended = ex;
                    tree_view::extended(p, ex)
                }
            }
            TrackBar => {
                if let Some(n) = self.probe(h, TBM_GETLINESIZE) {
                    p.put(
                        "win32_track_bar_line_size line_size small_change minimum_increment",
                        int(n),
                    )
                }
            }
            Tab => {
                if let Some(n) = query(h, TCM_GETCURSEL) {
                    p.put("win32_selection_index selection_index", int(n))
                }
            }
            ScrollBar => actions::bar_info(p, c, s & 1 != 0, true),
            _ => (),
        }
        c
    }
}

pub(super) struct Defaults(pub HashMap<usize, Control>);
impl Provider for Defaults {
    fn evaluate_late(&self, d: &Dom, i: usize, k: &str) -> Value {
        let control = self.0.get(&i);
        match k {
            "win32_use_nonclient" if control.is_some() => d.get(i, "recurse"),
            "recurse_method" if d.get(i, "recurse").truth() => {
                let native = control.map(|c| recurse(c.kind, d.get(i, "recurse_full").truth()));
                super::traversal(
                    native,
                    d.get(i, "is_uia_fragment").truth(),
                    d.get(i, "msaa_object").truth(),
                )
            }
            _ => crate::native::accessible2::role_test(d, i, k),
        }
    }
    fn evaluate(&self, d: &Dom, i: usize, k: &str) -> Value {
        if k.starts_with("win32_gui_")
            && i != 0
            && matches!(
                k.trim_start_matches("win32_gui_"),
                "inmovesize"
                    | "inmenumode"
                    | "popupmenumode"
                    | "systemmenumode"
                    | "hwndactive"
                    | "hwndfocus"
                    | "hwndcapture"
                    | "hwndmenuowner"
                    | "hwndmovesize"
            )
        {
            return d.get(0, k);
        }
        if self.0.contains_key(&i) {
            let method = match k {
                "win32_send_message" | "send_message" => "win32_send_message",
                "win32_has_window_property" | "has_window_property" => "hwnd_property",
                "win32_client_x_to_screen" | "client_x_to_screen" => "win32_client_x_to_screen",
                "win32_client_y_to_screen" | "client_y_to_screen" => "win32_client_y_to_screen",
                _ => return Undefined,
            };
            return Method(i, method.into());
        }
        Undefined
    }
    fn apply(&self, i: usize, k: &str, args: &[Value]) -> Value {
        let Some(c) = self.0.get(&i) else {
            return Undefined;
        };
        match (k, args) {
            ("win32_send_message", _) => message(i, args, register),
            ("hwnd_property", [Text(name)]) => {
                Bool(unsafe { !GetPropW(c.hwnd, &HSTRING::from(name)).is_invalid() })
            }
            ("hwnd_property", [Int(atom)]) => {
                use num_traits::ToPrimitive;
                atom.to_u16().filter(|n| *n != 0).map_or(Undefined, |a| {
                    Bool(unsafe {
                        !GetPropW(c.hwnd, windows::core::PCWSTR(a as usize as _)).is_invalid()
                    })
                })
            }
            ("win32_client_x_to_screen" | "win32_client_y_to_screen", [value]) => {
                value.number().map_or(Undefined, |n| {
                    let origin = if k == "win32_client_x_to_screen" {
                        c.client.x
                    } else {
                        c.client.y
                    };
                    int(origin
                        .saturating_add((n.round_ties_even() * c.scale).round_ties_even() as i32))
                })
            }
            _ => Undefined,
        }
    }
}
impl Provider for Windows {
    fn clickable_point(&self, i: usize) -> Option<(i32, i32)> {
        self.points.get(&i).copied()
    }
    fn scroll_to(&self, i: usize) -> bool {
        self.ensure_visible(i)
    }
    fn perform(&self, d: &Dom, r: &Routine) -> bool {
        self.execute(d, r)
    }
}
