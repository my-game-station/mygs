// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, s: u32) {
    p.yes("is_hwnd_listview is_hwnd_list_view");
    p.styles
        .push(["icon_view", "report", "smallicon", "list"][(s & 3) as usize].into());
    p.style("aligntop", s & 0xc00 == 0);
    p.bits(s>>2,"singlesel showselalways sortascending sortdescending shareimagelists nolabelwrap autoarrange editlabels ownerdrawfixed alignleft ownerdata noscroll nocolumnheader nosortheader");
}
pub(super) fn view(p: &mut Props, view: i32, extended: Option<i32>) {
    let role = match view {
        0 => "icon_view iconview layered_pane layeredpane",
        1 => "report details table",
        2 => "small_icon smallicon layered_pane layeredpane",
        3 => "list",
        4 => "tile layered_pane layeredpane",
        _ => return,
    };
    p.put("icon_view iconview report details table smallicon small_icon list tile layered_pane layeredpane",Bool(false));
    p.role(role);
    p.put("win32_view view", names(role));
    if let Some(ex) = extended {
        p.put(
            "win32_extended_listview_style extended_listview_style",
            int(ex),
        );
        p.flags(ex as u32,"gridlines subitemimages checkboxes trackselect headerdragdrop fullrowselect oneclickactivate twoclickactivate flatsb regional infotip underlinehot underlinecold multiworkareas labeltip borderselect doublebuffer hidelabels singlerow snaptogrid simpleselect justifycolumns transparentbkgnd tranparentshadowtext autoautoarrange headerinallviews autocheckselect autosizecolumns columnsnappoints columnsoverflow");
    }
}
