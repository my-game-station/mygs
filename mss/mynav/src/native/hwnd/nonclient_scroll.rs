// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
#[derive(Clone, Copy)]
pub(super) struct Range {
    pub min: i32,
    pub max: i32,
    pub page: i32,
    pub pos: i32,
}
impl Range {
    pub fn increment(self, pixels: i32, dpi: u32) -> i32 {
        ((25. * dpi as f64 / 96. * self.page as f64 / pixels.max(1) as f64).round_ties_even()
            as i32)
            .max(1)
    }
    pub fn offset(self, delta: f64, track: bool) -> Option<(i32, f64)> {
        if self.max <= self.min {
            return None;
        }
        let raw = self.pos as f64 + delta;
        let pos = raw.clamp(self.min as f64, self.max as f64);
        let next = if track {
            self.pos
                .saturating_add(delta.trunc() as i32)
                .clamp(self.min, self.max)
        } else {
            pos.round_ties_even() as i32
        };
        Some((next, pos - next as f64))
    }
    pub fn populate(self, p: &mut Props, increment: i32) {
        for (k, value) in [
            ("win32_minimum_value minimum_value", self.min),
            ("win32_maximum_value maximum_value", self.max),
            ("win32_page large_change", self.page),
            ("win32_value value", self.pos),
            ("minimum_increment small_change", increment),
        ] {
            p.put(k, int(value))
        }
    }
}
pub(super) fn notifications(value: i32) -> [usize; 3] {
    let hi = (value as u16 as usize) << 16;
    [hi | 5, hi | 4, 8]
}
