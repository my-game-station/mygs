// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn bounds(mut r: Rect, horizontal: bool, second: bool) -> Rect {
    let (origin, length) = if horizontal {
        (&mut r.x, &mut r.width)
    } else {
        (&mut r.y, &mut r.height)
    };
    *length /= 2;
    if second {
        *origin = origin.saturating_add(*length)
    }
    r
}
pub(super) fn populate(p: &mut Props, r: Rect) {
    p.item(
        "is_hwnd_up_down_button is_hwnd_updown_button",
        "button push_button pushbutton",
        r,
    )
}
