use anyhow::{Result, ensure};
use std::collections::VecDeque;
pub const MAX_PTS_NS: u64 = i64::MAX as u64;
const MAX_ENCODER_CLOCK_OFFSET_NS: i128 = 365i128 * 24 * 60 * 60 * 1_000_000_000;
/// Preserve an authenticated producer's absolute CLOCK_MONOTONIC stamp exactly.
/// Buffers before pipeline start are preroll, never an excuse to use arrival time.
pub(crate) fn producer_running_time(absolute: u64, base: u64) -> Result<Option<u64>> {
    ensure!(
        absolute != 0 && absolute <= MAX_PTS_NS,
        "invalid producer monotonic PTS"
    );
    if base == 0 || absolute < base {
        return Ok(None);
    }
    Ok(Some(absolute - base))
}
/// Match zero-reordered encoded AUs to their raw source timestamps. Infer and
/// validate an encoder's fixed offset; never substitute callback-arrival time.
/// A frame's AU can be lost after the encoder (on AMD's VA HEVC encoder):
/// an AU that maps exactly to a later queued frame skips the earlier ones.
#[derive(Default)]
pub struct EncoderClock {
    pending: VecDeque<u64>,
    offset: Option<i128>,
    last_raw: Option<u64>,
    last_output: Option<u64>,
    skipped: u64,
}
impl EncoderClock {
    pub fn raw(&mut self, pts: u64) -> Result<()> {
        ensure!(
            pts <= MAX_PTS_NS,
            "raw video PTS outside attachment horizon"
        );
        ensure!(
            self.last_raw.is_none_or(|p| pts > p),
            "raw video PTS is not increasing"
        );
        ensure!(
            self.pending.len() < 64,
            "encoder timestamp queue exceeded64frames"
        );
        self.last_raw = Some(pts);
        self.pending.push_back(pts);
        Ok(())
    }
    pub fn encoded(&mut self, pts: u64) -> Result<u64> {
        let source =
            self.pending.front().copied().ok_or_else(|| {
                anyhow::anyhow!("encoded AU lacks matching raw capture timestamp")
            })?;
        let offset = *self.offset.get_or_insert(pts as i128 - source as i128);
        ensure!(
            offset.abs() <= MAX_ENCODER_CLOCK_OFFSET_NS,
            "encoder timestamp offset exceeds horizon"
        );
        let mapped = pts as i128 - offset;
        let position = self
            .pending
            .iter()
            .position(|&raw| raw as i128 == mapped)
            .ok_or_else(|| {
                anyhow::anyhow!("encoder timestamp offset changed or frame order changed")
            })?;
        let source = self.pending[position];
        ensure!(
            self.last_output.is_none_or(|p| source > p),
            "encoded source PTS is not increasing"
        );
        self.pending.drain(..=position);
        self.skipped += position as u64;
        self.last_output = Some(source);
        Ok(source)
    }
    /// Frames the encoder was given and never encoded, so far.
    pub fn skipped(&self) -> u64 {
        self.skipped
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn absolute_source_mapping_is_exact_and_does_not_expire_after_a_day() {
        let base = 100_000_000_000_000;
        let session = 2 * 24 * 60 * 60 * 1_000_000_000;
        assert_eq!(
            producer_running_time(base + session, base).unwrap(),
            Some(session)
        );
        assert_eq!(producer_running_time(base - 1, base).unwrap(), None);
        assert_eq!(producer_running_time(base, 0).unwrap(), None);
        assert!(producer_running_time(0, base).is_err());
        assert!(producer_running_time(MAX_PTS_NS + 1, base).is_err());
        let mut clock = EncoderClock::default();
        clock.raw(session).unwrap();
        assert_eq!(clock.encoded(session + 3_600_000_000_000).unwrap(), session);
    }
    #[test]
    fn preserves_capture_origin_and_removes_only_observed_constant_encoder_offset() {
        let mut clock = EncoderClock::default();
        clock.raw(123_000_000).unwrap();
        clock.raw(156_333_333).unwrap();
        assert_eq!(clock.encoded(3_600_000_123_000_000).unwrap(), 123_000_000);
        assert_eq!(
            clock
                .encoded(3_600_000_156_333_334)
                .unwrap_err()
                .to_string(),
            "encoder timestamp offset changed or frame order changed"
        );
    }
    #[test]
    fn constant_hour_offset_maps_both_frames_exactly() {
        let mut clock = EncoderClock::default();
        let offset = 3_600_000_000_000;
        clock.raw(120_000_000).unwrap();
        clock.raw(153_333_333).unwrap();
        assert_eq!(clock.encoded(offset + 120_000_000).unwrap(), 120_000_000);
        assert_eq!(clock.encoded(offset + 153_333_333).unwrap(), 153_333_333);
    }
    #[test]
    fn rejects_missing_nonmonotonic_and_unbounded_capture_timestamps() {
        let mut clock = EncoderClock::default();
        assert!(clock.encoded(1).is_err());
        clock.raw(1).unwrap();
        assert!(clock.raw(1).is_err());
        assert!(clock.raw(MAX_PTS_NS + 1).is_err());
        for i in 2..=64 {
            clock.raw(i).unwrap();
        }
        assert!(clock.raw(65).is_err());
    }
    #[test]
    fn a_frame_the_encoder_skipped_is_passed_over_and_counted() {
        // amjad-fed, RX 6600, vah265enc at 120 fps: the AU after 38.498 s mapped to
        // 38.514 s, one frame past the queued 38.506 s, which never came out.
        let mut clock = EncoderClock::default();
        let offset = 3_599_998_623_326_681;
        for raw in [
            38_498_149_428,
            38_506_433_123,
            38_514_650_567,
            38_523_000_000,
        ] {
            clock.raw(raw).unwrap();
        }
        assert_eq!(
            clock.encoded(offset + 38_498_149_428).unwrap(),
            38_498_149_428
        );
        assert_eq!(
            clock.encoded(offset + 38_514_650_567).unwrap(),
            38_514_650_567
        );
        assert_eq!(clock.skipped(), 1);
        assert_eq!(
            clock.encoded(offset + 38_523_000_000).unwrap(),
            38_523_000_000
        );
        assert_eq!(clock.skipped(), 1);
        // The skipped frame is gone: the queue holds only what is still to come.
        assert!(clock.encoded(offset + 38_506_433_123).is_err());
    }
    #[test]
    fn an_au_matching_no_queued_frame_still_fails() {
        let mut clock = EncoderClock::default();
        for raw in [100, 200, 300] {
            clock.raw(raw).unwrap();
        }
        assert_eq!(clock.encoded(1_000 + 100).unwrap(), 100);
        assert_eq!(
            clock.encoded(1_000 + 250).unwrap_err().to_string(),
            "encoder timestamp offset changed or frame order changed"
        );
        assert_eq!(clock.skipped(), 0);
    }
}
