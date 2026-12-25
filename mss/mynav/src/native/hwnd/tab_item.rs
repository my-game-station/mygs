// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, r: Rect, raw: Rect, name: String, selected: bool) {
    p.item("is_hwnd_tab_item", "tab_item tabitem page_tab pagetab", r);
    p.put("rect", Rectangle(raw));
    p.put("win32_name name", Text(name));
    p.put("selected", Bool(selected));
    if selected {
        let i = p.i;
        if let Node(parent) = p.dom.get(i, "parent") {
            p.dom.set(parent, "win32_selected_item", Node(i));
            p.dom.set(parent, "selected_item", Node(i));
        }
    }
}
