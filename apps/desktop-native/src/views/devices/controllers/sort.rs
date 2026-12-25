//! The dragged player follows the pointer. Other players move into their
//! new seats using @dnd-kit/dom's defaultSortableTransition.
use super::*;
const DURATION: Duration = Duration::from_millis(250);
const STEP: f32 = tokens::ROW_HEIGHT + tokens::SPACE_4;

#[derive(Default, Debug)]
pub(super) struct Sort {
    y: Option<f32>,
    origin: Option<f32>,
    last: Duration,
    elapsed: Duration,
    offsets: Vec<(u64, f32)>,
}
impl Sort {
    pub fn pointer(&mut self, y: f32) {
        self.y = Some(y)
    }
    pub fn begin(&mut self) {
        self.origin = self.y;
        self.offsets.clear()
    }
    pub fn end(&mut self) {
        self.origin = None;
        self.offsets.clear()
    }
    // On drop the server numbers the rows by seat again. Preserve the
    // last visual position of each key while those slots are reassigned.
    pub fn settle(&mut self, order: &[u64], now: Duration) {
        let mut seats = order.to_vec();
        seats.sort_unstable();
        self.offsets = order
            .iter()
            .enumerate()
            .filter_map(|(from, id)| {
                let to = seats.iter().position(|s| s == id)?;
                (from != to).then_some((*id, (from as f32 - to as f32) * STEP))
            })
            .collect();
        self.elapsed = Duration::ZERO;
        self.last = now;
    }
    pub fn moving(&self) -> bool {
        !self.offsets.is_empty()
    }
    pub fn frame(&mut self, now: Duration) {
        self.elapsed += now.saturating_sub(self.last);
        self.last = now;
        if self.elapsed >= DURATION {
            self.offsets.clear()
        }
    }
    pub fn change(&mut self, order: &[u64], from: usize, to: usize, now: Duration) {
        let mut offsets = vec![];
        for (index, id) in order.iter().enumerate() {
            if index == from {
                continue;
            }
            let shift = if (to..from).contains(&index) {
                -STEP
            } else if (from + 1..=to).contains(&index) {
                STEP
            } else {
                0.
            };
            let remaining = self.offset(*id) + shift;
            if remaining != 0. {
                offsets.push((*id, remaining))
            }
        }
        self.offsets = offsets;
        self.elapsed = Duration::ZERO;
        self.last = now;
    }
    pub fn translation(&self, id: u64, original: usize, current: usize, drag: bool) -> f32 {
        if drag && let (Some(start), Some(y)) = (self.origin, self.y) {
            return y - start + (original as f32 - current as f32) * STEP;
        }
        self.offset(id)
    }
    fn offset(&self, id: u64) -> f32 {
        let Some((_, pixels)) = self.offsets.iter().find(|(key, _)| *key == id) else {
            return 0.;
        };
        // Solve x(t) for (0.25, 1, 0.5, 1). The remaining distance is 1-y(t).
        let x = self.elapsed.as_secs_f32() / DURATION.as_secs_f32();
        let (mut lo, mut hi) = (0f32, 1f32);
        for _ in 0..24 {
            let t = (lo + hi) * 0.5;
            if t * (0.75 + 0.25 * t * t) < x {
                lo = t
            } else {
                hi = t
            }
        }
        pixels * (1. - lo).powi(3)
    }
}
#[test]
fn pointer_displacement_and_sortable_transition_use_separate_coordinates() {
    let mut s = Sort::default();
    s.pointer(587.);
    s.begin();
    s.pointer(547.);
    s.change(&[1, 2], 1, 0, Duration::ZERO);
    assert_eq!(s.translation(2, 1, 0, true), 34.);
    assert_eq!(s.translation(1, 0, 1, false), -74.);
    s.frame(Duration::from_micros(101562));
    assert!((s.offset(1) + 9.25).abs() < 0.01);
    s.frame(DURATION);
    assert_eq!(s.offset(1), 0.);
    assert!(!s.moving());
    s.end();
    assert_eq!(s.translation(2, 1, 0, true), 0.);
}

#[test]
fn dropping_nonconsecutive_seats_animates_back_to_server_order() {
    let mut sort = Sort::default();
    sort.settle(&[4, 1, 3], Duration::ZERO);
    assert_eq!(sort.offset(4), -2. * STEP);
    assert_eq!(sort.offset(1), STEP);
    assert_eq!(sort.offset(3), STEP);
    sort.frame(DURATION);
    assert!(!sort.moving());
}
