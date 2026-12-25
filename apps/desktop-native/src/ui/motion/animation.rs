//! Renderer-facing sample of an iced animation. iced owns the easing,
//! timing and interpolation, including retargets.
use super::{Duration, Instant};
use iced::{Animation, animation::Easing};

pub(super) const EASING: Easing = Easing::EaseOutQuart;

#[cfg(test)]
pub fn ease(t: f32) -> f32 {
    EASING.value(t.clamp(0., 1.))
}

#[derive(Clone, Debug)]
pub struct Tween {
    animation: Animation<f32>,
    pub value: f32,
    pub(super) active: bool,
    sampled_at: Option<Instant>,
}

impl Default for Tween {
    fn default() -> Self {
        Self::at(0.)
    }
}

impl Tween {
    pub fn at(value: f32) -> Self {
        Self {
            animation: Animation::new(value),
            value,
            active: false,
            sampled_at: None,
        }
    }

    pub fn advance(&mut self, now: Instant, to: f32, duration: Duration) -> bool {
        self.sample(now, to, duration, false)
    }

    pub fn sample(&mut self, now: Instant, to: f32, duration: Duration, linear: bool) -> bool {
        let easing = if linear { Easing::Linear } else { EASING };
        self.advance_with(now, to, duration, easing)
    }

    pub fn advance_with(
        &mut self,
        now: Instant,
        to: f32,
        duration: Duration,
        easing: Easing,
    ) -> bool {
        if duration.is_zero() {
            *self = Self::at(to);
            return false;
        }
        if self.animation.value() == to && !self.active {
            return false;
        }
        if self.animation.value() != to {
            // Reconfigure only on a new target. Sampling the previous
            // animation first preserves its pose across speed changes.
            let start = super::input_origin(now);
            let start = self
                .sampled_at
                .map_or(start, |last| start.max(last.min(now)));
            let from = self.animation.interpolate_with(|v| v, start);
            self.animation = Animation::new(from)
                .duration(duration)
                .easing(easing)
                .go(to, start);
        }
        self.sampled_at = Some(now);
        self.value = self.animation.interpolate_with(|v| v, now);
        self.active = self.animation.is_animating(now);
        self.active
    }
}
