// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, s: u32) {
    p.yes("is_hwnd_edit is_hwndedit");
    p.role("edit text_box textbox");
    p.style("left", s & 3 == 0);
    p.bits(s,"center right multiline uppercase lowercase password autovscroll autohscroll nohidesel combo oemconvert readonly wantreturn number");
}
