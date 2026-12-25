//! A screen's capture that fails by itself while the game runs is restarted on a new epoch and
//! the game kept: at once, then 1, 2, 4 and 8 s after the attempt before.
//! Past that the screen detaches as before and the game waits for a Resume.
use std::time::{Duration, Instant};

pub const BACKOFF: [Duration; 5] = [
    Duration::ZERO,
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];
/// A stream that ran this long after the last restart counts from zero again.
pub const STEADY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Restart the capture now.
    Now,
    /// A restart is due later: keep the screen, report it Starting.
    Wait,
    /// No restart left: the screen detaches, the game stays.
    Exhausted,
}

#[derive(Debug, Default)]
pub struct Restarts {
    count: usize,
    last: Option<Instant>,
}

impl Restarts {
    fn streak(&self, now: Instant) -> usize {
        match self.last {
            Some(last) if now.saturating_duration_since(last) < STEADY => self.count,
            _ => 0,
        }
    }

    pub fn exhausted(&self, now: Instant) -> bool {
        self.streak(now) >= BACKOFF.len()
    }

    /// What to do about a failed capture now; `Now` counts the attempt.
    pub fn step(&mut self, now: Instant) -> Step {
        let streak = self.streak(now);
        let Some(&wait) = BACKOFF.get(streak) else {
            return Step::Exhausted;
        };
        if self
            .last
            .is_some_and(|last| streak > 0 && now.saturating_duration_since(last) < wait)
        {
            return Step::Wait;
        }
        (self.count, self.last) = (streak + 1, Some(now));
        Step::Now
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_failures_back_off_then_stop_restarting() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut restarts = Restarts::default();
        assert_eq!(restarts.step(at(0)), Step::Now);
        assert_eq!(restarts.step(at(500)), Step::Wait);
        assert_eq!(restarts.step(at(1_000)), Step::Now);
        assert_eq!(restarts.step(at(2_999)), Step::Wait);
        assert_eq!(restarts.step(at(3_000)), Step::Now);
        assert_eq!(restarts.step(at(6_999)), Step::Wait);
        assert_eq!(restarts.step(at(7_000)), Step::Now);
        assert_eq!(restarts.step(at(14_999)), Step::Wait);
        assert!(!restarts.exhausted(at(14_999)));
        assert_eq!(restarts.step(at(15_000)), Step::Now);
        assert!(restarts.exhausted(at(15_000)));
        assert_eq!(restarts.step(at(40_000)), Step::Exhausted);
        // A minute after the last attempt a new failure starts a new count.
        assert!(!restarts.exhausted(at(75_000)));
        assert_eq!(restarts.step(at(75_000)), Step::Now);
        assert_eq!(restarts.step(at(75_100)), Step::Wait);
    }

    #[test]
    fn a_stream_that_ran_a_minute_restarts_at_once_again() {
        let t0 = Instant::now();
        let mut restarts = Restarts::default();
        assert_eq!(restarts.step(t0), Step::Now);
        assert_eq!(restarts.step(t0 + STEADY), Step::Now);
        assert_eq!(restarts.step(t0 + STEADY * 2), Step::Now);
    }
}
