// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, s: u32) {
    p.yes("is_hwnd_scrollbar is_hwnd_scroll_bar");
    p.role("scroll_bar scrollbar");
    p.bits(s, "vert - - sizebox sizegrip");
    p.style("horz", s & 25 == 0);
    p.put("horizontal", Bool(s & 25 == 0));
    p.put("vertical", Bool(s & 1 != 0));
    for (a, b, mask) in [
        ("topalign", "bottomalign", s & 25 == 0),
        ("leftalign", "rightalign", s & 25 == 1),
        (
            "sizeboxtopleftalign",
            "sizeboxbottomrightalign",
            s & 24 != 0 && s & 1 == 0,
        ),
    ] {
        p.style(a, mask && s & 2 != 0);
        p.style(b, mask && s & 4 != 0)
    }
}
