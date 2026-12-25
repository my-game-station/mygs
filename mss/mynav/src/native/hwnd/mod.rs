// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use mss_mynav::{
    Rect,
    dom::{
        Dom, Routine,
        Value::{self, *},
    },
};

#[cfg(windows)]
mod actions;
#[cfg(windows)]
mod children;
#[cfg(windows)]
mod connection;
#[cfg(windows)]
mod provider;
#[cfg(windows)]
mod win32;
#[cfg(windows)]
pub(super) use win32::client;
#[cfg(all(windows, test))]
mod windows_tests;
#[cfg(windows)]
pub(super) use connection::Connection;
#[cfg(windows)]
pub(super) use connection::{invalidate, other_roots};
mod button;
mod combo_box;
mod command_thread;
mod dialog;
mod edit;
mod header;
mod header_item;
mod item_rects;
mod list_box;
mod list_box_item;
mod list_box_scroll;
mod list_view;
mod list_view_cell;
mod list_view_item;
mod list_view_scroll;
mod msaa_child;
mod nonclient;
mod nonclient_scroll;
mod remote_process_memory;
mod rich_edit;
mod scroll_bar;
mod static_control;
mod sys_link;
mod tab;
mod tab_item;
mod track_bar;
mod tree_view;
mod tree_view_item;
mod up_down;
mod up_down_button;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum Kind {
    #[default]
    Generic,
    Button,
    ComboBox,
    Dialog,
    Edit,
    Header,
    ListBox,
    ListView,
    RichEdit,
    ScrollBar,
    Static,
    SysLink,
    Tab,
    TrackBar,
    TreeView,
    UpDown,
}
use Kind::*;
fn route(class: &str, query: impl FnOnce() -> i32) -> Kind {
    let name = class
        .strip_prefix("WindowsForms10.")
        .and_then(|s| s.split('.').next())
        .unwrap_or(class);
    match name.to_ascii_lowercase().as_str() {
        "#32770" => Dialog,
        "button" => Button,
        "combobox" => ComboBox,
        "edit" => Edit,
        "sysheader32" => Header,
        "listbox" | "combolbox" => ListBox,
        "syslistview32" => ListView,
        "richedit60w" | "richedit50w" | "richedit20a" | "richedit20w" | "richedit" => RichEdit,
        "scrollbar" => ScrollBar,
        "static" => Static,
        "syslink" => SysLink,
        "systabcontrol32" => Tab,
        "msctls_trackbar32" => TrackBar,
        "systreeview32" => TreeView,
        "msctls_updown32" => UpDown,
        _ => match query().wrapping_sub(65536) {
            0 => ListBox,
            2 => Button,
            3 => Static,
            4 => Edit,
            5 => ComboBox,
            10 => ScrollBar,
            15 => Tab,
            17 => Header,
            18 => TrackBar,
            19 => ListView,
            22 => UpDown,
            25 => TreeView,
            28 => RichEdit,
            _ => Generic,
        },
    }
}

fn int(n: i32) -> Value {
    Int(n.into())
}
fn names(words: &str) -> Value {
    Names(words.split_whitespace().map(str::to_owned).collect())
}

/// Build a single node. The first name is the native property, followed by GUDL aliases.
struct Props<'a> {
    dom: &'a mut Dom,
    i: usize,
    styles: Vec<String>,
}
impl<'a> Props<'a> {
    fn new(dom: &'a mut Dom, i: usize) -> Self {
        Self {
            dom,
            i,
            styles: vec![],
        }
    }
    fn put(&mut self, keys: &str, v: Value) {
        for k in keys.split_whitespace() {
            self.dom.set(self.i, k, v.clone())
        }
    }
    fn yes(&mut self, keys: &str) {
        self.put(keys, Bool(true))
    }
    fn role(&mut self, role: &str) {
        self.put("role control_type", names(role));
        self.yes(role)
    }
    fn style(&mut self, name: &str, on: bool) {
        if on {
            self.styles.push(name.into())
        }
        self.put(name, Bool(on))
    }
    fn bits(&mut self, s: u32, keys: &str) {
        for (j, k) in keys.split_whitespace().enumerate() {
            if k != "-" {
                self.style(k, s & (1 << j) != 0)
            }
        }
    }
    fn choice(&mut self, index: u32, keys: &str) {
        for (j, k) in keys.split_whitespace().enumerate() {
            if k != "-" {
                self.style(k, index == j as u32)
            }
        }
    }
    fn flags(&mut self, s: u32, keys: &str) -> Value {
        let mut flags = vec![];
        for (j, k) in keys.split_whitespace().enumerate() {
            if k != "-" {
                let on = s & (1 << j) != 0;
                self.put(k, Bool(on));
                if on {
                    flags.push(k.into())
                }
            }
        }
        if flags.is_empty() {
            Undefined
        } else {
            Names(flags)
        }
    }
    fn coords(&mut self, prefix: &str, r: Rect) {
        for (k, n) in [
            ("x", r.x),
            ("y", r.y),
            ("width", r.width),
            ("height", r.height),
        ] {
            self.put(&format!("win32_{prefix}{k} {prefix}{k}"), int(n))
        }
    }
    fn message(&mut self, keys: &str, m: u32, w: usize, l: isize) {
        self.put(keys, Run(Routine::Message(self.i, m, w, l)))
    }
    fn window(&mut self, kind: Kind, s: u32, top: bool) {
        self.yes("is_hwnd_element");
        self.put("win32_style style", int(s as i32));
        self.bits(s>>18,"thickframe sysmenu hscroll vscroll dlgframe border maximize clipchildren clipsiblings disabled visible minimize child popup");
        // UiDomEnum.name is the first set style in Win32 bit order.
        self.styles.reverse();
        let menu = s & 0x80000 != 0;
        self.style(if menu { "minimizebox" } else { "group" }, s & 0x20000 != 0);
        self.style(
            if menu { "maximizebox" } else { "tabstop" },
            s & 0x10000 != 0,
        );
        self.put(
            if menu { "group" } else { "minimizebox" },
            Bool(s & 0x20000 != 0),
        );
        self.put(
            if menu { "tabstop" } else { "maximizebox" },
            Bool(s & 0x10000 != 0),
        );
        self.put("focusable", Bool(s & 0x90000 == 0x10000));
        self.put("enabled", Bool(s & 0x8000000 == 0));
        match kind {
            Generic => self.role(if top { "window" } else { "pane" }),
            Button => button::populate(self, s),
            ComboBox => combo_box::populate(self, s),
            Dialog => dialog::populate(self),
            Edit => edit::populate(self, s),
            Header => header::populate(self, s),
            ListBox => list_box::populate(self, s),
            ListView => list_view::populate(self, s),
            RichEdit => rich_edit::populate(self),
            ScrollBar => scroll_bar::populate(self, s),
            Static => static_control::populate(self, s),
            SysLink => sys_link::populate(self, s),
            Tab => tab::populate(self, s),
            TrackBar => track_bar::populate(self, s),
            TreeView => tree_view::populate(self, s),
            UpDown => up_down::populate(self, s),
        }
        let flags = std::mem::take(&mut self.styles);
        if !flags.is_empty() {
            self.put("win32_style_names", Names(flags))
        }
    }
}
#[cfg(test)]
mod tests;

impl Props<'_> {
    fn item(&mut self, flags: &str, role: &str, r: Rect) {
        self.yes("is_hwnd_subelement visible enabled");
        self.yes(flags);
        self.role(role);
        self.coords("", r)
    }
}

fn recurse(kind: Kind, full: bool) -> &'static str {
    match kind {
        Header => "win32_header",
        Tab => "win32_tab",
        UpDown => "win32_updown_button",
        ListView if full => "win32_list",
        ListBox | ListView => "win32_list_visible",
        TreeView if full => "win32_tree",
        TreeView => "win32_tree_visible",
        _ => "win32",
    }
}
fn message(i: usize, args: &[Value], register: impl FnOnce(&str) -> Option<u32>) -> Value {
    use num_traits::ToPrimitive;
    let msg = match args.first() {
        Some(Text(name)) => register(name),
        Some(v) => v.number().map(|n| n.round_ties_even() as i32 as u32),
        _ => None,
    };
    let param = |j| match args.get(j) {
        Some(Int(n)) => n.to_i64().unwrap_or_default() as isize,
        _ => 0,
    };
    msg.map_or(Undefined, |m| {
        Run(Routine::Message(i, m, param(1) as usize, param(2)))
    })
}

/// Rescan when Wine reports a foreground window other than the one in use,
/// also with no window yet. A missing foreground (0) is no change.
pub(crate) fn foreground_moved(foreground: usize, window: Option<usize>) -> bool {
    foreground != 0 && window != Some(foreground)
}
#[derive(Default)]
struct Schedule {
    next_poll: u64,
    next_line: u64,
    next_fallback: u64,
}
impl Schedule {
    // Xalia polls tree/list extended styles every 500 ms and trackbar line size every 2 s.
    fn poll(&mut self, now: u64) -> Option<bool> {
        if now < self.next_poll {
            return None;
        }
        self.next_poll = now.saturating_add(500);
        let line = now >= self.next_line;
        if line {
            self.next_line = now.saturating_add(2000)
        }
        Some(line)
    }
    fn fallback(&mut self, now: u64, missing_hook: bool) -> bool {
        if !missing_hook || now < self.next_fallback {
            return false;
        }
        self.next_fallback = now.saturating_add(350);
        true
    }
}

// Specialized controls have their own item model. A generic window
// defers to an accessible fragment or object before enumerating HWNDs.
fn traversal(native: Option<&str>, fragment: bool, object: bool) -> Value {
    match native {
        Some(name) if name != "win32" => Text(name.into()),
        _ if fragment => Text("uia".into()),
        _ if object => Text("msaa".into()),
        Some(name) => Text(name.into()),
        None => Undefined,
    }
}
