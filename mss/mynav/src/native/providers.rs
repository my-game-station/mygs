// Adapted from Xalia Win32 providers, Copyright (c) 2022 Esme Povirk.
// MIT license and permission notice in ../../LICENSE-Xalia.
use super::*;
use mss_mynav::{
    Action, Element,
    dom::{Dom, Value::*},
};
use windows::{
    Win32::{System::Threading::*, UI::Input::KeyboardAndMouse::*},
    core::BOOL,
};

#[derive(Default)]
pub(super) struct Handles {
    pub(super) hwnd: Option<HWND>,
    pub(super) msaa: Option<msaa::Control>,
    pub(super) uia: Option<uia::Control>,
}

impl Handles {
    pub fn perform(&self, action: Action) -> bool {
        uia::dispatch(
            action,
            || self.perform_uia(action),
            || self.perform_msaa(action),
        )
    }
}

#[derive(Default)]
pub(super) struct Snapshot {
    pub(super) items: Vec<Element>,
    pub(super) handles: Vec<Handles>,
    pub(super) parents: Vec<usize>,
}
impl Snapshot {
    fn owner_node(&self, mut i: usize) -> Option<(usize, HWND)> {
        while i != 0 {
            if let Some(w) = self.handles[i].hwnd {
                return Some((i, w));
            }
            i = self.parents[i];
        }
        None
    }
    pub(super) fn owner(&self, i: usize) -> Option<HWND> {
        self.owner_node(i).map(|(_, w)| w)
    }
    pub(super) fn lookup(&self, w: HWND) -> Option<usize> {
        self.handles.iter().position(|h| h.hwnd == Some(w))
    }
    pub(super) fn add(&mut self, parent: usize, item: Element, handles: Handles) -> usize {
        // Only fall back to geometry for an unambiguous match across
        // APIs. An overlapping sibling can be a completely different action.
        if handles.hwnd.is_none() && item.rect.width > 0 && item.rect.height > 0 {
            let mut candidates = self.items.iter().enumerate().filter(|(i, e)| {
                let old = &self.handles[*i];
                e.rect == item.rect
                    && self.parents[*i] == parent
                    && (handles.msaa.is_none() || old.msaa.is_none())
                    && (handles.uia.is_none() || old.uia.is_none())
            });
            if let Some((i, _)) = candidates.next()
                && candidates.next().is_none()
            {
                return self.merge(i, item, handles);
            }
        }
        self.parents.push(parent);
        self.items.push(item);
        self.handles.push(handles);
        self.items.len() - 1
    }

    pub(super) fn merge(&mut self, i: usize, mut item: Element, handles: Handles) -> usize {
        let existing = &mut self.items[i];
        let h = &mut self.handles[i];
        existing.enabled &= item.enabled;
        existing.visible &= item.visible;
        existing.focusable |= item.focusable;
        existing.focused |= item.focused;
        existing.selected |= item.selected;
        if existing.name.is_empty() {
            existing.name = item.name
        }
        existing.actions.append(&mut item.actions);
        if handles.msaa.is_some() {
            h.msaa = handles.msaa
        }
        if handles.uia.is_some() {
            h.uia = handles.uia
        }
        if existing.role.is_empty() || existing.role == "client" {
            existing.role = item.role
        }
        i
    }

    fn child(&mut self, hwnd: HWND, focus: HWND, parent: usize) {
        let mut r = RECT::default();
        unsafe {
            if GetWindowRect(hwnd, &mut r).is_err() {
                return;
            }
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            let focusable = style & WS_TABSTOP.0 != 0;
            let mut actions = vec![];
            if focusable {
                actions.push(Action::Focus)
            }
            self.add(
                parent,
                Element {
                    role: String::new(),
                    name: text(hwnd),
                    rect: rect(r),
                    focusable,
                    enabled: IsWindowEnabled(hwnd).as_bool(),
                    visible: IsWindowVisible(hwnd).as_bool(),
                    focused: focus == hwnd,
                    selected: false,
                    actions,
                },
                Handles {
                    hwnd: Some(hwnd),
                    ..Default::default()
                },
            );
        }
    }
}

pub fn scan(
    hwnd: HWND,
    uia: Option<&IUIAutomation>,
    settings: &msaa::Settings,
) -> Option<(Dom, Snapshot)> {
    unsafe extern "system" fn collect(child: HWND, data: LPARAM) -> BOOL {
        // EnumChildWindows calls synchronously with our live vector.
        let children = unsafe { &mut *(data.0 as *mut Vec<HWND>) };
        children.push(child);
        (children.len() < 2048).into()
    }
    let mut children: Vec<HWND> = vec![];
    let mut gui = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let _ = GetGUIThreadInfo(0, &mut gui);
        let _ = EnumChildWindows(
            Some(hwnd),
            Some(collect),
            LPARAM((&raw mut children) as isize),
        );
    }
    let mut snapshot = Snapshot {
        items: vec![Element::default()],
        handles: vec![Handles::default()],
        parents: vec![0],
    };
    snapshot.child(hwnd, gui.hwndFocus, 0);
    snapshot.lookup(hwnd)?;
    children.retain(|&child| {
        let parent = unsafe { GetParent(child) }
            .ok()
            .and_then(|w| snapshot.lookup(w));
        let Some(parent) = parent else { return false };
        let Some(w) = snapshot.handles[parent].hwnd else {
            return false;
        };
        if !settings.hwnd_children(w.0 as i32) {
            return false;
        }
        snapshot.child(child, gui.hwndFocus, parent);
        true
    });
    for root in hwnd::other_roots(hwnd) {
        snapshot.child(root, gui.hwndFocus, 0);
    }
    let mut budget = 2048;
    snapshot.accessible(hwnd, &mut budget, settings);
    for child in children {
        if budget == 0 {
            break;
        }
        snapshot.accessible(child, &mut budget, settings)
    }
    if let Some(uia) = uia {
        snapshot.automation(uia, hwnd, settings);
    }
    let mut dom = Dom::default();
    dom.set(0, "uia_menu_mode", Bool(gui.flags.contains(GUI_INMENUMODE)));
    dom.set(
        0,
        "uia_in_menu",
        Bool(gui.flags.contains(GUI_POPUPMENUMODE)),
    );
    let mut processes = HashMap::new();
    for (i, h) in snapshot.handles.iter().enumerate().skip(1) {
        let item = &snapshot.items[i];
        dom.add(snapshot.parents[i], item);
        if let Some(w) = h.hwnd {
            let mut pid = 0;
            unsafe {
                GetWindowThreadProcessId(w, Some(&mut pid));
            }
            let process = processes.entry(pid).or_insert_with(|| process_name(pid));
            dom.set(i, "win32_process_name", Text(process.clone()));
            dom.set(i, "process_name", Text(process.clone()));
        }
    }
    Some((dom, snapshot))
}

fn process_name(pid: u32) -> String {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0; 1024];
        let mut n = buf.len() as u32;
        let result = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut n,
        );
        let _ = CloseHandle(h);
        if result.is_err() {
            return String::new();
        }
        let path = String::from_utf16_lossy(&buf[..n as usize]);
        std::path::Path::new(&path)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coincident_siblings_do_not_choose_an_arbitrary_action() {
        let mut snapshot = Snapshot::default();
        let rect = Rect {
            x: 2,
            y: 5,
            width: 10,
            height: 10,
        };
        snapshot.add(0, Element::default(), Handles::default());
        for id in 1..=2 {
            snapshot.add(
                0,
                Element {
                    rect,
                    ..Default::default()
                },
                Handles {
                    hwnd: Some(HWND(id as *mut _)),
                    ..Default::default()
                },
            );
        }
        let third = snapshot.add(
            0,
            Element {
                rect,
                actions: vec![Action::Invoke],
                ..Default::default()
            },
            Handles::default(),
        );
        assert_eq!(third, 3);
        assert!(snapshot.items[1].actions.is_empty());
        let nested = snapshot.add(2, Element::default(), Handles::default());
        assert_eq!(snapshot.owner_node(nested), Some((2, HWND(2 as *mut _))));
    }
}
