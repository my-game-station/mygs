use std::time::{Duration, Instant};

/// Spreads one frame's packets at eight times the video rate, ending by half a frame time.
/// With `burst_spread` (the Auto default) a frame too large for that, such as a 4K keyframe,
/// spreads evenly over up to a full frame time instead of leaving its tail as one burst.
pub struct Pacer {
    half_frame: Duration,
    burst_spread: bool,
}

impl Pacer {
    pub fn new(fps: u32) -> Self {
        Self {
            half_frame: Duration::from_nanos(500_000_000 / u64::from(fps.max(1))),
            burst_spread: true,
        }
    }

    /// Today's schedule for every frame: rate spreading capped at half a frame time.
    pub fn half_frame(fps: u32) -> Self {
        Self {
            burst_spread: false,
            ..Self::new(fps)
        }
    }

    /// When the packet after `bytes_before` of a `frame_bytes` frame may leave.
    pub fn due(
        &self,
        start: Instant,
        bytes_before: usize,
        frame_bytes: usize,
        target_kbps: u32,
    ) -> Instant {
        // pace_bps = target_kbps * 1_000 * 8. Convert bytes to bits and seconds to ns.
        let at_rate = |bytes: usize| bytes as u128 * 1_000_000 / u128::from(target_kbps.max(1));
        let half = self.half_frame.as_nanos();
        let nanos = if self.burst_spread && at_rate(frame_bytes) > half {
            // Whichever is faster: the pace rate, or the whole frame over one frame time.
            let full = half * 2;
            at_rate(bytes_before).min(bytes_before as u128 * full / frame_bytes as u128)
        } else {
            at_rate(bytes_before).min(half)
        };
        start + Duration::from_nanos(nanos as u64)
    }
}
