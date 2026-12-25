// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(p: &mut Props, s: u32) {
    p.yes("is_hwnd_sys_link is_hwnd_syslink");
    p.role("sys_link syslink html_container htmlcontainer");
    p.bits(
        s,
        "transparent ignorereturn noprefix usevisualstyle usecustomtext right",
    );
}
