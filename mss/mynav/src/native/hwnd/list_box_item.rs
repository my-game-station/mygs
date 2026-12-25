// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, r: Rect) {
    p.item(
        "is_hwnd_list_box_item is_hwnd_listbox_item",
        "list_item listitem",
        r,
    );
}
pub(super) fn bounds(client: Rect, top: i32, index: i32, height: i32, scale: f64) -> Rect {
    let r = item_rects::screen(
        Rect {
            y: index.saturating_sub(top).saturating_mul(height),
            height,
            ..Default::default()
        },
        client,
        scale,
    );
    Rect {
        width: client.width,
        ..r
    }
}
pub(super) fn page(height: i32, item: i32) -> i32 {
    if item <= 0 {
        return 0;
    }
    height / item + i32::from(height % item != 0)
}
pub(super) fn scroll_to(index: i32, top: i32, page: i32) -> Option<i32> {
    if index < top {
        Some(index)
    } else if index >= top.saturating_add(page) {
        Some(index.saturating_sub(page).saturating_add(1))
    } else {
        None
    }
}
