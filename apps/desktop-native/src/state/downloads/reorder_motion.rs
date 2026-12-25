//! Queue rows paint at their old slots while the new layout takes effect.
use crate::{tokens, ui::motion::Tween};
use std::{collections::HashMap, time::Instant};

pub const PITCH: f32 = tokens::JOB_ROW_HEIGHT + tokens::SPACE_2;

#[derive(Clone, Debug, Default)]
pub struct ReorderMotion {
    cursor: Option<f32>,
    origin: Option<(usize, f32)>,
    shifts: HashMap<String, Tween>,
}

impl ReorderMotion {
    pub fn frame(&mut self, now: Instant) {
        self.shifts
            .retain(|_, shift| shift.advance(now, 0., tokens::MOTION_PEER));
    }

    pub fn moving(&self) -> bool {
        !self.shifts.is_empty()
    }

    pub fn pointer(&mut self, y: f32) {
        self.cursor = Some(y);
    }

    pub(super) fn begin(&mut self, index: usize) {
        self.origin = self.cursor.map(|y| (index, y));
    }

    pub(super) fn settle(&mut self, held: &str, from: &[String], to: &[String], now: Instant) {
        self.frame(now);
        for (dest, id) in to.iter().enumerate() {
            let Some(source) = from.iter().position(|old| old == id) else {
                continue;
            };
            let painted = if id == held {
                self.held_offset(source, from.len())
                    .unwrap_or_else(|| self.shift(id))
            } else {
                self.shift(id)
            };
            let offset = painted + (source as f32 - dest as f32) * PITCH;
            if offset.abs() <= f32::EPSILON {
                self.shifts.remove(id);
            } else {
                let mut flight = Tween::at(offset);
                flight.advance(now, 0., tokens::MOTION_PEER);
                self.shifts.insert(id.clone(), flight);
            }
        }
        self.origin = None;
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn reorder(
        &mut self,
        order: &[String],
        from: usize,
        to: usize,
        now: Instant,
        held: bool,
    ) {
        self.frame(now);
        for (index, key) in order.iter().enumerate() {
            let change = if index == from && !held {
                (from as f32 - to as f32) * PITCH
            } else if (to..from).contains(&index) {
                -PITCH
            } else if (from + 1..=to).contains(&index) {
                PITCH
            } else {
                continue;
            };
            let mut shift = Tween::at(self.shift(key) + change);
            shift.advance(now, 0., tokens::MOTION_PEER);
            self.shifts.insert(key.clone(), shift);
        }
    }

    pub fn shift(&self, id: &str) -> f32 {
        self.shifts.get(id).map_or(0., |shift| shift.value)
    }

    pub fn held_offset(&self, index: usize, rows: usize) -> Option<f32> {
        let (initial, origin) = self.origin?;
        let moved = self.cursor? - origin;
        if moved.abs() < 5. && initial == index {
            return Some(0.);
        }
        let last = rows.saturating_sub(1) as f32 * PITCH;
        Some((initial as f32 * PITCH + moved).clamp(0., last) - index as f32 * PITCH)
    }
}

#[test]
fn moving_sibling_keeps_its_pose_at_retarget_and_finishes() {
    let start = Instant::now();
    let order = ["a".into(), "b".into(), "c".into()];
    let mut motion = ReorderMotion::default();
    motion.reorder(&order, 0, 2, start, true);
    motion.frame(start + tokens::MOTION_PEER / 2);
    let old_offset = motion.shift("b");
    assert!(old_offset > 0. && old_offset < PITCH);
    motion.reorder(
        &["b".into(), "c".into(), "a".into()],
        2,
        0,
        start + tokens::MOTION_PEER / 2,
        true,
    );
    assert_eq!(motion.shift("b") + PITCH, old_offset);
    motion.frame(start + tokens::MOTION_PEER * 2);
    assert!(!motion.moving());
}

#[test]
fn controller_step_moves_both_rows_between_slots() {
    let start = Instant::now();
    let mut motion = ReorderMotion::default();
    motion.reorder(&["a".into(), "b".into()], 0, 1, start, false);
    assert_eq!(motion.shift("a"), -PITCH);
    assert_eq!(motion.shift("b"), PITCH);
    motion.frame(start + tokens::MOTION_PEER);
    assert!(!motion.moving());
}

#[test]
fn cancel_begins_at_the_displayed_position() {
    let at = Instant::now();
    let source = ["a".into(), "b".into()];
    let swapped = ["b".into(), "a".into()];
    let mut motion = ReorderMotion::default();
    motion.pointer(100.);
    motion.begin(0);
    motion.pointer(100. + PITCH);
    motion.reorder(&source, 0, 1, at, true);
    let after = at + tokens::MOTION_PEER / 2;
    motion.frame(after);
    let b = motion.shift("b");
    motion.settle("a", &swapped, &source, after);
    assert_eq!(motion.shift("a"), PITCH);
    assert!((motion.shift("b") + PITCH - b).abs() < 0.001);
}
