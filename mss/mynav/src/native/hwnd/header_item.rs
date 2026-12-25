// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, r: Rect) {
    p.item("is_hwnd_header_item", "column_header columnheader", r)
}
