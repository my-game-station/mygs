//! Opt-in numeric audio continuity evidence; never stores media or changes timing.
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Continuity {
    pub packets: u64,
    pub missing_packets: u64,
    pub source_gap_events: u64,
    pub max_source_gap_ns: i128,
    pub source_drift_ns: i128,
    previous: Option<(u64, Option<u64>)>,
}
impl Continuity {
    pub fn packet(&mut self, id: u64, pts: Option<u64>) {
        self.packets += 1;
        if let Some((last_id, last_pts)) = self.previous {
            if id > last_id {
                self.missing_packets += id - last_id - 1;
                if let (Some(pts), Some(last_pts)) = (pts, last_pts) {
                    // Missing wire packets account for their own sample duration.
                    // A remaining delta belongs to source timing, not packet loss.
                    let gap = i128::from(pts)
                        - i128::from(last_pts)
                        - i128::from(id - last_id) * 5_000_000;
                    self.source_drift_ns += gap;
                    if gap.abs() > 1_000 {
                        self.source_gap_events += 1;
                        if gap.abs() > self.max_source_gap_ns.abs() {
                            self.max_source_gap_ns = gap;
                        }
                    }
                }
            }
        } else {
            self.missing_packets += id;
        }
        self.previous = Some((id, pts));
    }
}

/// Numeric evidence only. A PCM frame is one S16LE sample for each of two
/// channels, not a five-millisecond transport packet. Callers supply aligned
/// chunks; incomplete trailing bytes are counted and ignored, never buffered.
#[derive(Default)]
struct PcmStats {
    frames: u64,
    zero_frames: u64,
    zero_run_frames: u64,
    max_zero_run_frames: u64,
    ignored_tail_bytes: u64,
    interval_frames: u64,
    interval_zero_frames: u64,
    interval_peak_abs_s16: u32,
}
impl PcmStats {
    fn observe(&mut self, pcm: &[u8]) {
        self.ignored_tail_bytes = self
            .ignored_tail_bytes
            .saturating_add((pcm.len() % 4) as u64);
        for frame in pcm.as_chunks::<4>().0 {
            let left = i32::from(i16::from_le_bytes([frame[0], frame[1]]));
            let right = i32::from(i16::from_le_bytes([frame[2], frame[3]]));
            self.frames = self.frames.saturating_add(1);
            self.interval_frames = self.interval_frames.saturating_add(1);
            self.interval_peak_abs_s16 = self
                .interval_peak_abs_s16
                .max(left.unsigned_abs())
                .max(right.unsigned_abs());
            if left == 0 && right == 0 {
                self.zero_frames = self.zero_frames.saturating_add(1);
                self.interval_zero_frames = self.interval_zero_frames.saturating_add(1);
                self.zero_run_frames = self.zero_run_frames.saturating_add(1);
                self.max_zero_run_frames = self.max_zero_run_frames.max(self.zero_run_frames);
            } else {
                self.zero_run_frames = 0;
            }
        }
    }
    fn snapshot(&mut self) -> Value {
        let row = json!({
            "format":"s16le", "channels":2, "sample_rate_hz":48000,
            "counters":"attachment_cumulative_except_interval_fields",
            "frame_unit":"one_sample_per_channel", "zero_test":"all_channels_exact_zero",
            "frames":self.frames, "zero_frames":self.zero_frames,
            "max_zero_run_frames":self.max_zero_run_frames,
            "ignored_tail_bytes":self.ignored_tail_bytes,
            "interval_frames":self.interval_frames, "interval_zero_frames":self.interval_zero_frames,
            "interval_peak_abs_s16":self.interval_peak_abs_s16
        });
        self.interval_frames = 0;
        self.interval_zero_frames = 0;
        self.interval_peak_abs_s16 = 0;
        row
    }
}

pub struct AudioDiagnostics {
    pub continuity: Continuity,
    pub plc_frames: u64,
    pub silence_frames: u64,
    pub codec_resets: u64,
    pub decoded_chunks: u64,
    pub codec: &'static str,
    stage: &'static str,
    epoch: u64,
    last_report: Instant,
    last_received: Option<Instant>,
    received_packets: u64,
    max_receive_gap_ns: u64,
    max_ready_batch: usize,
    pcm: PcmStats,
}
impl AudioDiagnostics {
    pub fn new(stage: &'static str, epoch: u64, codec: &'static str) -> Option<Self> {
        crate::diagnostics::lifecycle_active()?;
        Some(Self {
            continuity: Continuity::default(),
            plc_frames: 0,
            silence_frames: 0,
            codec_resets: 0,
            decoded_chunks: 0,
            codec,
            stage,
            epoch,
            last_report: Instant::now(),
            last_received: None,
            received_packets: 0,
            max_receive_gap_ns: 0,
            max_ready_batch: 0,
            pcm: PcmStats::default(),
        })
    }
    pub fn received(&mut self, now: Instant) {
        self.received_packets += 1;
        if let Some(previous) = self.last_received {
            self.max_receive_gap_ns = self.max_receive_gap_ns.max(
                now.saturating_duration_since(previous)
                    .as_nanos()
                    .min(u64::MAX as u128) as u64,
            );
        }
        self.last_received = Some(now);
    }
    pub fn ready(&mut self, count: usize) {
        self.max_ready_batch = self.max_ready_batch.max(count);
    }
    pub fn pcm(&mut self, pcm: &[u8]) {
        self.pcm.observe(pcm);
    }
    pub fn report(&mut self, now: Instant, extra: impl FnOnce() -> Value) {
        if now.saturating_duration_since(self.last_report) < Duration::from_secs(1) {
            return;
        }
        let row = json!({"stage":self.stage,"epoch":self.epoch,"codec":self.codec,
            "counters":"attachment_cumulative_except_interval_maxima","interval_ms":now.saturating_duration_since(self.last_report).as_millis() as u64,
            "received_packets":self.received_packets,"ordered_packets":self.continuity.packets,
            "missing_packets":self.continuity.missing_packets,"source_pts_gap_events":self.continuity.source_gap_events,
            "max_source_pts_gap_ns":self.continuity.max_source_gap_ns.clamp(i64::MIN as i128, i64::MAX as i128) as i64,"source_pts_tolerance_ns":1000,
            "source_elapsed_minus_samples_ns":self.continuity.source_drift_ns.clamp(i64::MIN as i128, i64::MAX as i128) as i64,
            "plc_frames":self.plc_frames,"silence_frames":self.silence_frames,"codec_resets":self.codec_resets,
            "decoded_chunks":self.decoded_chunks,"max_receive_gap_ns":self.max_receive_gap_ns,
            "max_ready_batch":self.max_ready_batch,"pcm":self.pcm.snapshot(),"extra":extra()});
        emit(row);
        self.last_report = now;
        self.max_receive_gap_ns = 0;
        self.max_ready_batch = 0;
    }
}
fn emit(row: Value) {
    // Media threads only enqueue into the bounded recorder; never write a pipe.
    crate::diagnostics::lifecycle_event(|| row);
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pcm(frames: &[[i16; 2]]) -> Vec<u8> {
        frames
            .iter()
            .flatten()
            .flat_map(|sample| sample.to_le_bytes())
            .collect()
    }
    #[test]
    fn pcm_zero_frames_require_both_channels_and_peak_handles_s16_min() {
        let mut stats = PcmStats::default();
        stats.observe(&pcm(&[[0, 0], [0, 23], [-32768, 0], [0, 0], [0, 0]]));
        let row = stats.snapshot();
        assert_eq!(row["frames"], 5);
        assert_eq!(row["zero_frames"], 3);
        assert_eq!(row["max_zero_run_frames"], 2);
        assert_eq!(row["interval_frames"], 5);
        assert_eq!(row["interval_zero_frames"], 3);
        assert_eq!(row["interval_peak_abs_s16"], 32768);
    }
    #[test]
    fn pcm_zero_runs_continue_across_chunks_and_reporting_intervals() {
        let mut stats = PcmStats::default();
        stats.observe(&pcm(&[[12000, -12000], [0, 0], [0, 0]]));
        let first = stats.snapshot();
        assert_eq!(first["max_zero_run_frames"], 2);
        assert_eq!(first["interval_peak_abs_s16"], 12000);
        stats.observe(&pcm(&[[0, 0], [0, 0], [1, -1], [0, 0]]));
        let second = stats.snapshot();
        assert_eq!(second["frames"], 7);
        assert_eq!(second["zero_frames"], 5);
        assert_eq!(second["max_zero_run_frames"], 4);
        assert_eq!(second["interval_frames"], 4);
        assert_eq!(second["interval_zero_frames"], 3);
        assert_eq!(second["interval_peak_abs_s16"], 1);
        let empty = stats.snapshot();
        assert_eq!(empty["frames"], 7);
        assert_eq!(empty["max_zero_run_frames"], 4);
        assert_eq!(empty["interval_frames"], 0);
        assert_eq!(empty["interval_peak_abs_s16"], 0);
    }
    #[test]
    fn pcm_counts_complete_stereo_frames_and_reports_partial_tails() {
        let mut stats = PcmStats::default();
        stats.observe(&[0, 0, 0]);
        stats.observe(&[0, 0, 0, 0, 42]);
        stats.observe(&[]);
        let row = stats.snapshot();
        assert_eq!(row["frames"], 1);
        assert_eq!(row["zero_frames"], 1);
        assert_eq!(row["ignored_tail_bytes"], 4);
        assert_eq!(row["interval_peak_abs_s16"], 0);
    }
    #[test]
    fn missing_packets_are_not_misclassified_as_source_clock_gaps() {
        let mut c = Continuity::default();
        c.packet(0, Some(10_000_000));
        c.packet(3, Some(25_000_000));
        assert_eq!(c.missing_packets, 2);
        assert_eq!(c.source_gap_events, 0);
        c.packet(4, Some(40_000_000));
        assert_eq!(c.source_gap_events, 1);
        assert_eq!(c.max_source_gap_ns, 10_000_000);
    }
    #[test]
    fn initial_loss_and_backward_source_jumps_are_visible() {
        let mut c = Continuity::default();
        c.packet(4, Some(30_000_000));
        c.packet(5, Some(25_000_000));
        assert_eq!(c.missing_packets, 4);
        assert_eq!(c.source_gap_events, 1);
        assert_eq!(c.max_source_gap_ns, -10_000_000);
    }
    #[test]
    fn sub_tolerance_clock_drift_is_still_measured() {
        let mut c = Continuity::default();
        for id in 0..1001 {
            c.packet(id, Some(id * 5_000_500));
        }
        assert_eq!(c.source_gap_events, 0);
        assert_eq!(c.source_drift_ns, 500_000);
    }
}
