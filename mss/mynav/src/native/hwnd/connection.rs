// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::{
    command_thread::{Priority, Worker},
    provider::Windows,
    win32::*,
    *,
};
use crate::native::{msaa, providers::Snapshot};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::mpsc::Receiver,
};
use windows::Win32::UI::Accessibility::*;

// WINEVENT_OUTOFCONTEXT delivers on the installing thread during message dispatch.
// Never enter the DOM or make a blocking call inside the callback.
thread_local! {static DIRTY:Cell<bool>=const{Cell::new(true)}}
pub(in crate::native) fn invalidate() {
    DIRTY.set(true)
}
unsafe extern "system" fn event(
    _: HWINEVENTHOOK,
    event: u32,
    h: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    let system = matches!(
        event,
        EVENT_SYSTEM_FOREGROUND
            ..=EVENT_SYSTEM_MOVESIZEEND | EVENT_SYSTEM_MINIMIZESTART | EVENT_SYSTEM_MINIMIZEEND
    );
    let object_changed = matches!(
        event,
        EVENT_OBJECT_CREATE
            ..=EVENT_OBJECT_SELECTIONWITHIN
                | EVENT_OBJECT_STATECHANGE
                | EVENT_OBJECT_LOCATIONCHANGE
                | EVENT_OBJECT_NAMECHANGE
                | EVENT_OBJECT_VALUECHANGE
                | EVENT_OBJECT_DEFACTIONCHANGE
                | EVENT_OBJECT_CLOAKED
                | EVENT_OBJECT_UNCLOAKED
    );
    if system || (object_changed && !h.is_invalid() && object != OBJID_CURSOR.0) {
        if object_changed && object == OBJID_CLIENT.0 {
            msaa::queue_event(h, object, child)
        }
        invalidate()
    }
}
pub(in crate::native) fn other_roots(active: HWND) -> Vec<HWND> {
    unsafe extern "system" fn collect(h: HWND, l: LPARAM) -> windows::core::BOOL {
        let roots = unsafe { &mut *(l.0 as *mut Vec<HWND>) };
        roots.push(h);
        (roots.len() < 512).into()
    }
    let mut roots = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM((&raw mut roots) as isize));
    }
    roots.retain(|&h| h != active);
    roots
}
#[derive(Clone, Copy)]
pub(super) struct Probe {
    pub hwnd: usize,
    pub message: u32,
    pub previous: Option<i32>,
}
pub(in crate::native) struct Connection {
    hook: HWINEVENTHOOK,
    worker: Rc<Worker>,
    probes: Vec<Probe>,
    poll: Option<Receiver<bool>>,
    schedule: Schedule,
    remainder: Rc<RefCell<HashMap<(usize, bool), f64>>>,
}
impl Drop for Connection {
    fn drop(&mut self) {
        if !self.hook.is_invalid() {
            unsafe {
                let _ = UnhookWinEvent(self.hook);
            }
        }
    }
}
impl Connection {
    pub fn new() -> std::io::Result<Self> {
        let worker = Rc::new(Worker::new()?);
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_OBJECT_UNCLOAKED,
                None,
                Some(event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        Ok(Self {
            worker,
            hook,
            probes: vec![],
            poll: None,
            schedule: Schedule::default(),
            remainder: Default::default(),
        })
    }
    pub fn reset(&mut self) {
        self.probes.clear();
        self.poll = None;
        self.remainder.borrow_mut().clear();
    }
    pub fn changed(&mut self, now: u64) -> bool {
        unsafe {
            let mut msg = MSG::default();
            for _ in 0..256 {
                if !PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if self.schedule.fallback(now, self.hook.is_invalid()) {
            invalidate()
        }
        if let Some(rx) = &self.poll
            && let Ok(changed) = rx.try_recv()
        {
            self.poll = None;
            if changed {
                invalidate()
            }
        }
        if self.poll.is_none()
            && let Some(line) = self.schedule.poll(now)
        {
            let probes: Vec<_> = self
                .probes
                .iter()
                .copied()
                .filter(|p| line || p.message != TBM_GETLINESIZE)
                .collect();
            if !probes.is_empty() {
                self.poll = self.worker.submit(Priority::Poll, move || {
                    probes
                        .iter()
                        .any(|p| query(HWND(p.hwnd as _), p.message) != p.previous)
                });
            }
        }
        DIRTY.replace(false)
    }
    pub fn attach(
        &mut self,
        dom: &mut Dom,
        active: HWND,
        snapshot: &Snapshot,
        rules: &mss_mynav::gudl::Rules,
    ) {
        let mut windows = Windows::new(active, self.worker.clone(), self.remainder.clone());
        windows.discover(dom, &snapshot.handles);
        for (i, h) in snapshot.handles.iter().enumerate().skip(1) {
            // HWND supplies the baseline. Xalia inserts UIA, IA2 and MSAA
            // ahead of late class aliases. SysLink overrides the COM role.
            let native_role = dom.get(i, "role");
            h.populate_msaa(dom, i);
            h.populate_uia(dom, i);
            if windows
                .nodes
                .get(&i)
                .is_some_and(|(c, _)| matches!(c.kind, SysLink | ComboBox | Header))
            {
                dom.set(i, "role", native_role.clone());
                dom.set(i, "control_type", native_role);
            }
        }
        snapshot.relations(dom);
        self.probes = std::mem::take(&mut windows.probes);
        self.remainder
            .borrow_mut()
            .retain(|(h, _), _| windows.by_handle.contains_key(h));
        windows.expand(dom, rules);
        dom.attach(Rc::new(windows))
    }
}
pub(super) fn gui(dom: &mut Dom, windows: &HashMap<usize, usize>, active: HWND) {
    let mut gui = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        // Query the thread of the foreground HWND captured by this scan.
        let thread = GetWindowThreadProcessId(active, None);
        if GetGUIThreadInfo(thread, &mut gui).is_err() && GetGUIThreadInfo(0, &mut gui).is_err() {
            gui.hwndActive = GetForegroundWindow()
        }
    }
    for (key, flag) in [
        ("inmovesize", GUI_INMOVESIZE),
        ("inmenumode", GUI_INMENUMODE),
        ("popupmenumode", GUI_POPUPMENUMODE),
        ("systemmenumode", GUI_SYSTEMMENUMODE),
    ] {
        dom.set(
            0,
            &format!("win32_gui_{key}"),
            Bool(gui.flags.contains(flag)),
        );
    }
    for (k, alias, h) in [
        ("active", "active", gui.hwndActive),
        ("focus", "focused", gui.hwndFocus),
        ("capture", "capture", gui.hwndCapture),
        ("menuowner", "menuowner", gui.hwndMenuOwner),
        ("movesize", "inmovesize", gui.hwndMoveSize),
    ] {
        dom.set(0, &format!("win32_gui_hwnd{k}"), int(h.0 as i32));
        for (&raw, &i) in windows {
            let matched = raw == h.0 as usize;
            dom.set(i, &format!("win32_gui_{k}"), Bool(matched));
            dom.set(i, alias, Bool(matched));
            if k == "active" && matched {
                dom.set(0, "win32_active_element", Node(i))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coalesces_events_without_calling_providers() {
        DIRTY.set(false);
        unsafe {
            event(
                Default::default(),
                EVENT_OBJECT_LOCATIONCHANGE,
                HWND(1usize as _),
                OBJID_CURSOR.0,
                0,
                0,
                0,
            );
            assert!(!DIRTY.get());
            for kind in [
                EVENT_SYSTEM_FOREGROUND,
                EVENT_OBJECT_STATECHANGE,
                EVENT_OBJECT_SELECTION,
                EVENT_OBJECT_LOCATIONCHANGE,
            ] {
                event(
                    Default::default(),
                    kind,
                    HWND(1usize as _),
                    OBJID_CLIENT.0,
                    0,
                    0,
                    0,
                );
            }
        }
        assert!(DIRTY.replace(false));
        assert!(!DIRTY.get())
    }
}
