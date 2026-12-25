// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, owner: usize, child_id: i32) {
    p.put("msaa_child_id child_id", int(child_id));
    inherit(p, owner)
}
pub(super) fn inherit(p: &mut Props, owner: usize) {
    for (key, aliases) in [
        ("win32_hwnd", "hwnd"),
        ("win32_pid", "pid"),
        ("win32_tid", "tid"),
        ("win32_process_name", "process_name application_name"),
    ] {
        let value = p.dom.get(owner, key);
        p.put(key, value.clone());
        p.put(aliases, value);
    }
    p.put("win32_hwnd_element hwnd_element", Node(owner));
}
