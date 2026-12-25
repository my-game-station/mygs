// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn populate(
    p: &mut Props,
    r: Rect,
    state: i32,
    children: i32,
    style: u32,
    extended: i32,
) {
    p.item(
        "is_hwnd_tree_view_item is_hwnd_treeview_item",
        "tree_item treeitem outlineitem",
        r,
    );
    p.put("win32_tree_item_state state", int(state));
    p.put("win32_tree_item_children", int(children));
    p.put("collapsed", Bool(children != 0 && state & 32 == 0));
    p.put("expandable", Bool(children != 0));
    let mut flags = match p.flags(
        state as u32,
        "focused selected cut drophilited bold expanded expandedonce expandpartial",
    ) {
        Names(v) => v,
        _ => vec![],
    };
    let image = (state >> 12) & 15;
    if style & 256 != 0 || extended & 0x380 != 0 {
        // Match NamesFromState at 499fcfc. Additional image slots are
        // compared before advancing, starting at 2 and only for image > 2.
        let mut slot = 2;
        for (name, mask) in [
            ("unchecked", 0),
            ("checked", 0),
            ("partial", 128),
            ("exclusion", 256),
            ("dimmed", 512),
        ] {
            let on = match name {
                "unchecked" => image == 1,
                "checked" => image == 2,
                _ if extended & mask != 0 => {
                    let matches = image > 2 && image == slot;
                    slot += 1;
                    matches
                }
                _ => false,
            };
            p.put(name, Bool(on));
            if on {
                flags.push(name.into())
            }
        }
    }
    if !flags.is_empty() {
        p.put("win32_tree_item_state_names", Names(flags))
    }
}
