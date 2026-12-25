// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
pub(super) fn offset(top: i32, count: i32, delta: f64) -> (i32, f64) {
    (
        top.saturating_add(delta.trunc() as i32)
            .clamp(0, count.saturating_sub(1).max(0)),
        delta.fract(),
    )
}
