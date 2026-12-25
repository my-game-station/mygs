// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
pub(super) fn offset(delta: f64, unit: i32) -> (i32, f64) {
    let steps = if delta.abs() < 1. {
        0.
    } else {
        delta.round_ties_even()
    };
    ((steps as i32).saturating_mul(unit), delta - steps)
}
pub(super) fn horizontal(client: super::Rect, column: super::Rect) -> i32 {
    let start = column.x.saturating_sub(client.x);
    if start < 0 {
        start
    } else {
        start
            .saturating_add(column.width)
            .saturating_sub(client.width)
            .max(0)
            .min(start)
    }
}
