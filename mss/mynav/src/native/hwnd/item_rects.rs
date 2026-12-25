// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
pub(super) fn screen(r: Rect, client: Rect, scale: f64) -> Rect {
    let axis = |start: i32, len: i32, origin: i32| {
        let a = (start as f64 * scale).round_ties_even() as i32;
        let b = (start.saturating_add(len) as f64 * scale).round_ties_even() as i32;
        (origin.saturating_add(a), b.saturating_sub(a))
    };
    let (x, width) = axis(r.x, r.width, client.x);
    let (y, height) = axis(r.y, r.height, client.y);
    Rect {
        x,
        y,
        width,
        height,
    }
}
