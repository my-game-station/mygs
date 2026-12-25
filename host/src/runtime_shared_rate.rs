//! Session policy for a shared encode, independent of the encoder and transport.
use super::*;
use std::collections::BTreeMap;

const FRESH: Duration = Duration::from_secs(2);
const SUSPEND_AFTER: Duration = Duration::from_secs(2);
const RESUME_AFTER: Duration = Duration::from_secs(3);

pub(super) fn floor(video: &VideoConfig, cap: u32) -> u32 {
    let pixels = u64::from(video.width) * u64::from(video.height);
    let scaled = (3000 * pixels).div_ceil(1920 * 1080);
    scaled
        .max((u64::from(video.bitrate_kbps) * 40).div_ceil(100))
        .max(100)
        .min(u64::from(cap)) as u32
}

fn resume_above(floor: u32) -> u32 {
    floor * 115 / 100
}

#[derive(Default)]
struct LaneState {
    since: Option<Instant>,
    last_report: Option<Instant>,
    suspended: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Decision {
    pub kbps: u32,
    pub floor: u32,
    pub weakest: Option<usize>,
    pub suspended: Vec<usize>,
}

#[derive(Default)]
pub(super) struct SharedRate {
    states: BTreeMap<usize, LaneState>,
}

impl SharedRate {
    pub fn decide(
        &mut self,
        now: Instant,
        floor: u32,
        cap: u32,
        current_kbps: u32,
        lanes: impl IntoIterator<Item = (usize, Option<(Instant, u32)>)>,
    ) -> Decision {
        let lanes: BTreeMap<_, _> = lanes.into_iter().collect();
        self.states.retain(|id, _| lanes.contains_key(id));
        let mut decision = Decision {
            kbps: current_kbps,
            floor,
            weakest: None,
            suspended: Vec::new(),
        };
        let lane_count = lanes.len();
        let mut weakest = None;
        for (id, estimate) in lanes {
            let state = self.states.entry(id).or_default();
            let fresh = estimate.filter(|(at, _)| now.saturating_duration_since(*at) < FRESH);
            if let Some((at, _)) = fresh {
                if state
                    .last_report
                    .is_some_and(|last| at.saturating_duration_since(last) >= FRESH)
                {
                    state.since = None;
                }
                state.last_report = Some(at);
            }
            let crossing = fresh.is_some_and(|(_, kbps)| {
                if state.suspended {
                    kbps > resume_above(floor)
                } else {
                    kbps < floor
                }
            });
            if crossing {
                let held = now.saturating_duration_since(*state.since.get_or_insert(now));
                let required = if state.suspended {
                    RESUME_AFTER
                } else {
                    SUSPEND_AFTER
                };
                if held >= required {
                    state.suspended = !state.suspended;
                    state.since = None;
                }
            } else {
                state.since = None;
            }
            if state.suspended {
                decision.suspended.push(id);
            } else if let Some((_, kbps)) = fresh
                && weakest.is_none_or(|(rate, _)| kbps < rate)
            {
                weakest = Some((kbps, id));
            }
        }
        if let Some((kbps, id)) = weakest {
            decision.kbps = kbps.clamp(floor, cap);
            decision.weakest = Some(id);
        } else if lane_count > 0 && decision.suspended.len() == lane_count {
            decision.kbps = floor;
        }
        if let Some(raise) = decision.kbps.checked_sub(current_kbps)
            && raise < current_kbps / bitrate::RAISE_DIVISOR
        {
            decision.kbps = current_kbps;
        }
        decision
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decide(rate: &mut SharedRate, start: Instant, ms: u64, a: u32, b: u32) -> Decision {
        let now = start + Duration::from_millis(ms);
        rate.decide(
            now,
            4000,
            10_000,
            8000,
            [(1, Some((now, a))), (2, Some((now, b)))],
        )
    }

    #[test]
    fn the_weakest_lane_is_clamped_then_suspended_on_either_side() {
        for weak in [1, 2] {
            let start = Instant::now();
            let mut rate = SharedRate::default();
            let (a, b) = if weak == 1 {
                (2200, 8000)
            } else {
                (8000, 2200)
            };
            let first = decide(&mut rate, start, 0, a, b);
            assert_eq!((first.kbps, first.weakest), (4000, Some(weak)));
            assert!(decide(&mut rate, start, 1999, a, b).suspended.is_empty());
            let cut = decide(&mut rate, start, 2000, a, b);
            assert_eq!(cut.suspended, [weak]);
            assert_eq!(cut.kbps, 8000);
            assert_eq!(cut.weakest, Some(3 - weak));
        }
    }

    #[test]
    fn recovery_requires_three_seconds_strictly_above_the_margin() {
        let start = Instant::now();
        let mut rate = SharedRate::default();
        for ms in [0, 1000, 2000] {
            decide(&mut rate, start, ms, 2000, 8000);
        }
        for ms in [3000, 4000, 5000, 6000] {
            assert_eq!(decide(&mut rate, start, ms, 4600, 8000).suspended, [1]);
        }
        for ms in [7000, 8000, 9000, 9999] {
            assert_eq!(decide(&mut rate, start, ms, 4601, 8000).suspended, [1]);
        }
        let recovered = decide(&mut rate, start, 10000, 4601, 8000);
        assert!(recovered.suspended.is_empty());
        assert_eq!(recovered.kbps, 4601);
    }

    #[test]
    fn stale_feedback_cannot_cut_the_rate_or_qualify_for_suspension() {
        let start = Instant::now();
        let mut rate = SharedRate::default();
        decide(&mut rate, start, 0, 1000, 8000);
        let now = start + FRESH;
        let stale = rate.decide(
            now,
            4000,
            10_000,
            8000,
            [(1, Some((start, 1000))), (2, Some((now, 8000)))],
        );
        assert_eq!(stale.kbps, 8000);
        assert!(stale.suspended.is_empty());
        assert!(
            decide(&mut rate, start, 2100, 1000, 8000)
                .suspended
                .is_empty()
        );
    }

    #[test]
    fn missing_or_stale_estimates_hold_the_encoder_target() {
        let start = Instant::now();
        let mut rate = SharedRate::default();
        let joined = rate.decide(start, 4000, 10_000, 6000, [(1, None), (2, None)]);
        assert_eq!(joined.kbps, 6000);
        let stale = rate.decide(
            start + FRESH,
            4000,
            10_000,
            6000,
            [(1, Some((start, 7000))), (2, Some((start, 8000)))],
        );
        assert_eq!(stale.kbps, 6000);
    }

    #[test]
    fn small_shared_raises_hold_but_a_weak_screen_cuts_on_the_first_report() {
        let now = Instant::now();
        let mut rate = SharedRate::default();
        let decide = |rate: &mut SharedRate, estimate| {
            rate.decide(
                now,
                14_000,
                40_000,
                35_325,
                [(1, Some((now, 40_000))), (2, Some((now, estimate)))],
            )
            .kbps
        };
        assert_eq!(decide(&mut rate, 35_389), 35_325);
        assert_eq!(decide(&mut rate, 38_857), 38_857);
        assert_eq!(decide(&mut rate, 30_000), 30_000);
    }

    #[test]
    fn a_suspended_lane_does_not_hold_the_floor_when_the_other_report_goes_stale() {
        let start = Instant::now();
        let mut rate = SharedRate::default();
        for ms in [0, 1000, 2000] {
            decide(&mut rate, start, ms, 1000, 8000);
        }
        let now = start + Duration::from_secs(4);
        let result = rate.decide(now, 4000, 10_000, 8000, [(1, Some((now, 1000))), (2, None)]);
        assert_eq!(result.suspended, [1]);
        assert_eq!(result.kbps, 8000);
    }

    #[test]
    fn a_suspended_viewer_stays_suspended_when_the_lead_leaves() {
        let start = Instant::now();
        let mut rate = SharedRate::default();
        for ms in [0, 1000, 2000] {
            decide(&mut rate, start, ms, 1000, 8000);
        }
        let now = start + Duration::from_secs(3);
        let alone = rate.decide(now, 4000, 10_000, 8000, [(1, Some((now, 1000)))]);
        assert_eq!(alone.suspended, [1]);
        assert_eq!(alone.kbps, 4000);
    }

    #[test]
    fn floor_scales_by_pixels_and_respects_the_cap() {
        let video = VideoConfig {
            width: 3840,
            height: 2160,
            bitrate_kbps: 20_000,
            ..Default::default()
        };
        assert_eq!(floor(&video, 20_000), 12_000);
        assert_eq!(floor(&video, 10_000), 10_000);
        let hd = VideoConfig {
            width: 1920,
            height: 1080,
            ..video
        };
        assert_eq!(floor(&hd, 20_000), 8000);
    }
}
