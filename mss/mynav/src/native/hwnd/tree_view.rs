// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, s: u32) {
    p.yes("is_hwnd_tree_view is_hwnd_treeview");
    p.role("tree tree_view treeview outline");
    p.bits(s,"hasbuttons haslines linesatroot editlabels disabledragdrop showselalways rtlreading notooltips checkboxes trackselect singleexpand infotip fullrowselect noscroll nonevenheight nonhscroll");
}
pub(super) fn extended(p: &mut Props, ex: i32) {
    p.put(
        "win32_extended_treeview_style extended_treeview_style",
        int(ex),
    );
    let flags=p.flags(ex as u32,"nosinglecollapse multiselect doublebuffer noindentstyle richtooltip autohscroll fadeinoutexpandos partialcheckboxes exclusioncheckboxes dimmedcheckboxes drawimageasync");
    p.put("win32_extended_treeview_style_names", flags)
}
