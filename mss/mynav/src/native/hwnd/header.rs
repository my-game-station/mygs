// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, s: u32) {
    p.yes("is_hwnd_header");
    p.role("header");
    p.bits(s,"- buttons hottrack hds_hidden - - dragdrop fulldrag filterbar flat checkboxes nosizing overflow");
}
