//! Flags packet-loss bursts that recur at a fixed period, such as a Wi-Fi background scan
//! every 300 s, from the receivers' one-second loss samples.
use std::collections::VecDeque;

/// A second with at least this much loss belongs to a burst.
const BURST_LOSS_PERCENT: f64 = 0.5;
/// Clean seconds that end a burst, so one burst spread over a few samples counts once.
const BURST_GAP_SECS: u64 = 3;
/// Shorter repeats are ordinary congestion, not a scheduled event.
const MIN_PERIOD_SECS: u64 = 20;
/// Earlier bursts that must line up with the latest one.
const REPEATS: u64 = 3;
const KEPT_ONSETS: usize = 32;

/// The period in seconds when the latest burst onset has `REPEATS` earlier onsets before it,
/// each one period after the previous within a few percent, and few other bursts between.
pub fn recurring_period(onsets: &[u64]) -> Option<u64> {
    let (&last, earlier) = onsets.split_last()?;
    let lines_up = |period: u64| {
        let tolerance = (period / 50).max(2);
        let mut at = last;
        for _ in 0..REPEATS {
            let target = at.checked_sub(period)?;
            at = *earlier
                .iter()
                .find(|onset| onset.abs_diff(target) <= tolerance)?;
        }
        // Loss that is bursty anyway is not one scheduled event.
        let between = earlier.iter().filter(|&&onset| onset >= at).count();
        (between <= 2 * REPEATS as usize).then_some(period)
    };
    // Shortest candidate first, so a doubled period never hides the real one.
    earlier
        .iter()
        .rev()
        .map(|&onset| last - onset)
        .filter(|&period| period >= MIN_PERIOD_SECS)
        .find_map(lines_up)
}

/// Burst onsets of one stream, fed one sample per stats interval.
#[derive(Default)]
pub struct BurstPeriod {
    elapsed_ms: u64,
    last_lossy: Option<u64>,
    onsets: VecDeque<u64>,
}

impl BurstPeriod {
    /// Records one stats sample covering `interval_ms` and returns the period loss currently
    /// repeats at, if any. Time comes from the samples, so the detector needs no clock.
    pub fn observe(&mut self, interval_ms: u32, loss_percent: Option<f64>) -> Option<u64> {
        self.elapsed_ms += u64::from(interval_ms);
        let second = self.elapsed_ms / 1000;
        if loss_percent.is_some_and(|loss| loss >= BURST_LOSS_PERCENT) {
            if self
                .last_lossy
                .is_none_or(|last| second.saturating_sub(last) > BURST_GAP_SECS)
            {
                if self.onsets.len() == KEPT_ONSETS {
                    self.onsets.pop_front();
                }
                self.onsets.push_back(second);
            }
            self.last_lossy = Some(second);
        }
        recurring_period(self.onsets.make_contiguous())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(loss_at: impl Fn(u64) -> f64, seconds: u64) -> Option<u64> {
        let mut detector = BurstPeriod::default();
        let mut period = None;
        for second in 0..seconds {
            period = detector.observe(1000, Some(loss_at(second)));
        }
        period
    }

    #[test]
    fn periodic_bursts_report_their_period() {
        // A two-second burst every 304 s with a second of jitter, plus one stray burst.
        let burst = |s: u64| {
            let phase = (s + (s / 304) % 2) % 304;
            if phase == 100 || phase == 101 || s == 500 {
                3.0
            } else {
                0.0
            }
        };
        assert!(run(burst, 1300).is_some_and(|period| period.abs_diff(304) <= 1));
        // Three bursts are not yet a pattern.
        assert_eq!(run(burst, 800), None);
    }

    #[test]
    fn random_bursts_report_nothing() {
        // Deterministic pseudo-random bursts about every 70 s.
        let mut state = 0x2545_f491_u64;
        let lossy: Vec<bool> = (0..3000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state.is_multiple_of(70)
            })
            .collect();
        assert_eq!(
            run(|s| if lossy[s as usize] { 2.0 } else { 0.0 }, 3000),
            None
        );
    }

    #[test]
    fn clean_or_constant_loss_reports_nothing() {
        assert_eq!(run(|_| 0.0, 1500), None);
        assert_eq!(run(|_| 0.1, 1500), None);
        assert_eq!(run(|_| 5.0, 1500), None);
    }

    #[test]
    fn onsets_need_three_earlier_repeats() {
        assert_eq!(recurring_period(&[10, 310, 610, 910]), Some(300));
        assert_eq!(recurring_period(&[10, 310, 610]), None);
        assert_eq!(recurring_period(&[10, 15, 20, 25]), None);
        assert_eq!(recurring_period(&[10, 200, 310, 450, 610, 911]), Some(301));
        assert_eq!(recurring_period(&[]), None);
    }
}
