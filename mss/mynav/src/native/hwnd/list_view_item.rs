// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, index: i32, view: i32, rects: [Rect; 4], checkboxes: bool) {
    let role = match view {
        1 => "row table_row tablerow",
        0 | 2 => "icon",
        _ => "list_item listitem",
    };
    p.put(
        "icon row table_row tablerow list_item listitem",
        Bool(false),
    );
    p.item(
        "is_hwnd_list_view_item is_hwnd_listview_item",
        role,
        rects[3],
    );
    p.put("index", int(index));
    for (name, r) in ["bounds_", "icon_", "label_", "selectbounds_"]
        .into_iter()
        .zip(rects)
    {
        p.coords(name, r)
    }
    if checkboxes {
        p.put(
            "win32_toggle_checked toggle_checked",
            Run(Routine::Perform(p.i, mss_mynav::Action::Toggle)),
        )
    }
}
