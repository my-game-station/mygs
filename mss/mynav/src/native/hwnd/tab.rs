// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, s: u32) {
    p.yes("is_hwnd_tab_control is_hwnd_tabcontrol");
    p.role("tab page_tab_list pagetablist");
    p.choice((s >> 1 & 1) | (s >> 6 & 2), "top bottom left right");
    p.style("tabs", s & 256 == 0);
    p.style("singleline", s & 512 == 0);
    p.style("rightjustify", s & 0xa00 == 512);
    p.bits(s,"scrollopposite - multiselect flatbuttons forceiconleft forcelabelleft hottrack vertical buttons multiline fixedwidth raggedright focusonbuttondown ownerdrawfixed tooltips focusnever");
}
