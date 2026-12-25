//! Opt-in access-unit measurements for the stream matrix. No wire changes.

use crate::UdpMediaClient;
use std::time::Instant;

pub struct MatrixRx {
    window: Instant,
    started: bool,
    frames_received: u64,
    frames_missing: u64,
    received_bytes: u64,
    keyframe_requests: u64,
}

impl MatrixRx {
    pub fn new(now: Instant) -> Self {
        Self {
            window: now,
            started: false,
            frames_received: 0,
            frames_missing: 0,
            received_bytes: 0,
            keyframe_requests: 0,
        }
    }

    pub fn ordered(&mut self, now: Instant, bytes: usize, skipped: u64) {
        if !self.started {
            self.window = now;
            self.started = true;
        }
        self.frames_received += 1;
        // The first access unit starts the measurement, even if its ID is nonzero.
        if self.frames_received > 1 {
            self.frames_missing += skipped;
        }
        self.received_bytes += bytes as u64;
    }

    pub fn requested_keyframe(&mut self) {
        self.keyframe_requests += 1;
    }

    pub fn sample(
        &mut self,
        now: Instant,
        fec_repairs: u64,
        udp: Option<&UdpMediaClient>,
        final_sample: bool,
    ) -> Option<String> {
        let window_ms = now.duration_since(self.window).as_millis();
        if self.frames_received == 0 || (!final_sample && window_ms < 1000) {
            return None;
        }
        self.window = now;
        let video_bytes = std::mem::take(&mut self.received_bytes);
        let mut line = format!(
            "matrix_rx frames_received={} frames_missing={} fec_repairs={fec_repairs} keyframe_requests={} video_bytes={video_bytes} window_ms={window_ms}",
            self.frames_received, self.frames_missing, self.keyframe_requests
        );
        if let Some((expected, received)) = udp.map(UdpMediaClient::delivery_totals) {
            use std::fmt::Write;
            let _ = write!(line, " udp_expected={expected} udp_received={received}");
        }
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn excludes_initial_gap_and_keeps_interval_bytes_separate_from_totals() {
        let now = Instant::now();
        let mut stats = MatrixRx::new(now);
        stats.ordered(now, 1000, 8);
        stats.ordered(now, 800, 3);
        stats.requested_keyframe();
        assert!(stats.sample(now, 1, None, false).is_none());
        assert_eq!(
            stats
                .sample(now + Duration::from_secs(1), 1, None, false)
                .unwrap(),
            "matrix_rx frames_received=2 frames_missing=3 fec_repairs=1 keyframe_requests=1 video_bytes=1800 window_ms=1000"
        );
        stats.ordered(now + Duration::from_secs(1), 300, 0);
        assert_eq!(
            stats
                .sample(now + Duration::from_millis(1200), 2, None, true)
                .unwrap(),
            "matrix_rx frames_received=3 frames_missing=3 fec_repairs=2 keyframe_requests=1 video_bytes=300 window_ms=200"
        );
    }
}
