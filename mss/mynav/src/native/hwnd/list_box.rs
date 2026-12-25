// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, s: u32) {
    p.yes("is_hwnd_list_box is_hwnd_listbox");
    p.role("list list_box listbox");
    p.bits(s,"notify sort noredraw multiplesel ownerdrawfixed ownerdrawvariable hasstrings usetabstops nointegralheight multicolumn wantkeyboardinput extendedsel disablenoscroll nodata nosel combobox");
}
