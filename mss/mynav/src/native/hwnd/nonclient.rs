// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, vertical: bool, r: Rect, state: u32) {
    p.yes("is_win32_nonclient is_win32_subelement is_nonclient_scroll_bar is_nonclient_scrollbar");
    p.role("scroll_bar scrollbar");
    p.put("win32_vertical vertical", Bool(vertical));
    p.put("win32_horizontal horizontal", Bool(!vertical));
    p.coords("", r);
    p.put("win32_state state", int(state as i32));
    p.put("enabled", Bool(state & 1 == 0));
    p.put("visible", Bool(state & 0x18000 == 0));
}
