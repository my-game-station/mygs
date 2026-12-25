// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, s: u32) {
    p.yes("is_hwnd_up_down is_hwnd_updown updown");
    p.role("spinner spin_button spinbutton");
    p.bits(
        s,
        "wrap setbuddyint alignright alignleft autobuddy arrowkeys horz nothousands hottrack",
    );
}
