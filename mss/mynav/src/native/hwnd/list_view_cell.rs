// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn bounds(row: Rect, header: Rect, first: bool) -> Rect {
    let (x, width) = if first {
        (
            row.x,
            row.width
                .min(header.x.saturating_add(header.width).saturating_sub(row.x)),
        )
    } else {
        (header.x, header.width)
    };
    Rect { x, width, ..row }
}
pub(super) fn populate(p: &mut Props, r: Rect) {
    p.item(
        "is_hwnd_list_view_cell is_hwnd_listview_cell",
        "cell table_cell tablecell",
        r,
    )
}
