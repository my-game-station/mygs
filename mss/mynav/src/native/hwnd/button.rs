// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
const ROLES: [&str; 16] = [
    "pushbutton push_button button",
    "defpushbutton pushbutton push_button button",
    "checkbox check_box",
    "autocheckbox checkbox check_box",
    "radiobutton radio_button",
    "3state checkbox check_box",
    "auto3state checkbox check_box",
    "groupbox group_box frame",
    "userbutton button",
    "autoradiobutton radiobutton radio_button",
    "pushbox pushbutton push_button button",
    "ownerdraw",
    "splitbutton pushbutton push_button button",
    "defsplitbutton splitbutton pushbutton push_button button",
    "commandlink pushbutton push_button button",
    "defcommandlink pushbutton push_button button",
];
pub(super) fn populate(p: &mut Props, s: u32) {
    p.yes("is_hwnd_button");
    let role = ROLES[(s & 15) as usize];
    for k in ROLES.iter().flat_map(|r| r.split_whitespace()) {
        p.put(k, Bool(false))
    }
    p.role(role);
    p.put("win32_button_role", names(role));
    p.styles
        .push(role.split_whitespace().next().unwrap().into());
    p.choice((s >> 8) & 3, "- left right center");
    p.choice((s >> 10) & 3, "- top bottom vcenter");
    p.bits(
        s >> 4,
        "lefttext has_text has_icon has_bitmap - - - - pushlike multiline notify flat",
    );
    p.message("win32_button_click click do_default_action", 0xf5, 0, 0);
}
pub(super) fn state(p: &mut Props, s: u32, default: Option<bool>, state: Option<i32>) {
    p.put(
        "win32_button_default default",
        Bool(default.unwrap_or(matches!(s & 15, 1 | 13 | 15))),
    );
    let Some(n) = state else { return };
    p.put("win32_button_state", int(n));
    if matches!(s & 15, 2..=6 | 9) {
        p.put("unchecked", Bool(n & 3 == 0));
        p.put("checked", Bool(n & 1 != 0));
        p.put("indeterminate", Bool(n & 2 != 0));
    }
    for (k, mask) in [
        ("pushed", 4),
        ("focus", 8),
        ("hot", 0x200),
        ("dropdownpushed", 0x400),
    ] {
        p.put(k, Bool(n & mask != 0))
    }
}
