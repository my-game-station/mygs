// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, s: u32) {
    p.yes("is_hwnd_combo_box is_hwnd_combobox");
    p.role("combo_box combobox");
    p.choice(s & 3, "- simple dropdown dropdownlist");
    p.bits(s>>4,"ownerdrawfixed ownerdrawvariable autohscroll oemconvert sort hasstrings nointegralheight disablenoscroll uppercase lowercase");
    if s & 3 != 1 {
        p.message(
            "win32_combo_box_hide_drop_down hide_drop_down collapse",
            0x14f,
            0,
            0,
        );
    }
}
pub(super) fn actions(p: &mut Props, hwnd: isize) {
    let activate = Routine::Message(p.i, 6, 1, hwnd);
    let show = Routine::Message(p.i, 0x14f, 1, 0);
    p.put(
        "win32_combo_box_show_drop_down show_drop_down expand do_default_action",
        Run(Routine::Sequence(Box::new(activate), Box::new(show))),
    );
}
