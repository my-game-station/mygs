// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props) {
    p.yes("is_win32_dialog is_hwnd_dialog");
    p.role("dialog")
}
pub(super) fn defid(result: i32) -> i32 {
    if result as u32 >> 16 == 0x534b {
        result & 65535
    } else {
        0
    }
}
