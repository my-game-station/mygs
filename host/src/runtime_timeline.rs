//! Per-session host frame timeline: capture gap, encode, pacer and send time per
//! video access unit, so host-made drops can be told apart from network drops.
//! Logs only outliers and keyframes, plus one stage-time summary per window; keeps a
//! bounded ring for later readers.
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};

/// About 8.5 seconds at 120 fps.
const RING: usize = 1024;
/// A keyframe this soon after a request or a bitrate change answers it.
const ATTRIBUTION: Duration = Duration::from_millis(500);
/// Outlier lines per second; keyframes are always logged.
const OUTLIER_LINES: u32 = 10;
/// One `MyGS stage times` summary line per window.
const STAGE_WINDOW: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyframeReason {
    /// First keyframe of a media epoch.
    Start,
    /// The receiver asked for one.
    ClientRequest,
    /// The receiver asked after the host itself shed an access unit.
    Recovery,
    /// Emitted right after a live bitrate change.
    BitrateChange,
    /// The encoder's own GOP.
    Periodic,
}
impl KeyframeReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::ClientRequest => "client_request",
            Self::Recovery => "recovery",
            Self::BitrateChange => "bitrate_change",
            Self::Periodic => "periodic",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameRecord {
    pub epoch: u64,
    pub frame_id: u64,
    pub pts_ns: u64,
    pub bytes: usize,
    /// Source PTS distance from the previous video AU of the same epoch.
    pub capture_interval_ns: Option<u64>,
    pub encode_ns: Option<u64>,
    /// The game's present (commit arrival) to the compositor's capture timestamp.
    pub present_to_capture_ns: Option<u64>,
    /// The game's present to the encoder input.
    pub capture_ns: Option<u64>,
    pub pacer_delay_ns: Option<u64>,
    pub send_ns: Option<u64>,
    pub keyframe: Option<KeyframeReason>,
    /// Dropped by the host's whole-AU queue before sending.
    pub shed: bool,
    /// When the AU left the encoder, on this host's clock.
    pub captured_at: Option<Instant>,
}

/// Which limits a record exceeds for a frame time of `frame_ns`. A capture gap is judged
/// against the slower of the frame time and `cadence_ns`, the measured capture interval
/// (0 unknown): a 60 fps game in a 120 fps stream is not a gap every frame.
pub fn outliers(record: &FrameRecord, frame_ns: u64, cadence_ns: u64) -> Vec<&'static str> {
    let over = |value: Option<u64>, limit: u64| value.is_some_and(|v| v > limit);
    let mut found = Vec::new();
    if frame_ns == 0 {
        return found;
    }
    let gap = frame_ns.max(cadence_ns);
    if over(record.capture_interval_ns, gap + gap / 2) {
        found.push("capture_gap");
    }
    if over(record.encode_ns, frame_ns) {
        found.push("encode");
    }
    if over(record.send_ns, frame_ns) {
        found.push("send");
    }
    found
}

#[derive(Default)]
struct Inner {
    ring: VecDeque<FrameRecord>,
    frame_ns: u64,
    /// Moving average of capture intervals this epoch, 0 before the first.
    cadence_ns: u64,
    epoch: Option<u64>,
    last_pts: Option<u64>,
    keyed: bool,
    requested: Option<Instant>,
    bitrate_changed: Option<Instant>,
    shed_since_key: bool,
    window: Option<Instant>,
    lines: u32,
    suppressed: u32,
    budget_window: Option<Instant>,
    budget_frames: u32,
    budget_over: u32,
    budget_max_ns: u64,
    stages: StageWindow,
}
/// Per-stage samples of the current summary window; `None` samples are unknown, not zero.
#[derive(Default)]
struct StageWindow {
    start: Option<Instant>,
    frames: u32,
    present_to_capture: Vec<u64>,
    present_to_encoder: Vec<u64>,
    encode: Vec<u64>,
    send: Vec<u64>,
}
impl StageWindow {
    /// Counts one captured frame. Returns the summary of the window that just ended.
    fn captured(&mut self, epoch: u64, record: &FrameRecord, now: Instant) -> Option<String> {
        let start = *self.start.get_or_insert(now);
        let line = (now.duration_since(start) >= STAGE_WINDOW && self.frames > 0)
            .then(|| self.summary(epoch));
        if line.is_some() {
            *self = Self {
                start: Some(now),
                ..Self::default()
            };
        }
        self.frames += 1;
        self.present_to_capture.extend(record.present_to_capture_ns);
        self.present_to_encoder.extend(record.capture_ns);
        self.encode.extend(record.encode_ns);
        line
    }
    fn summary(&mut self, epoch: u64) -> String {
        let stat = |samples: &mut Vec<u64>| {
            if samples.is_empty() {
                return "unknown".to_owned();
            }
            samples.sort_unstable();
            // Nearest rank.
            let at = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1] as f64 / 1e6;
            format!("p50:{:.2},p95:{:.2},n:{}", at(50), at(95), samples.len())
        };
        format!(
            "MyGS stage times epoch={epoch} frames={} present_to_capture_ms={} present_to_encoder_ms={} encode_ms={} send_ms={}",
            self.frames,
            stat(&mut self.present_to_capture),
            stat(&mut self.present_to_encoder),
            stat(&mut self.encode),
            stat(&mut self.send),
        )
    }
}
impl Inner {
    /// Count one encode against the frame budget (8.3 ms at 120 fps). Returns the line for
    /// the second that just ended when any encode in it ran over: one line per second at most.
    fn encode_budget(&mut self, encode_ns: Option<u64>, now: Instant) -> Option<String> {
        let ended = self
            .budget_window
            .is_none_or(|start| now.duration_since(start) >= Duration::from_secs(1));
        let line = (ended && self.budget_over > 0).then(|| {
            format!(
                "MyGS encode over budget epoch={} frames={} of={} max_ms={:.1} budget_ms={:.1}",
                self.epoch.unwrap_or_default(),
                self.budget_over,
                self.budget_frames,
                self.budget_max_ns as f64 / 1e6,
                self.frame_ns as f64 / 1e6,
            )
        });
        if ended {
            self.budget_window = Some(now);
            (self.budget_frames, self.budget_over, self.budget_max_ns) = (0, 0, 0);
        }
        // No budget before a start (a viewer lane's timeline): nothing can be over it.
        if let Some(ns) = encode_ns.filter(|_| self.frame_ns > 0) {
            self.budget_frames += 1;
            if ns > self.frame_ns {
                self.budget_over += 1;
                self.budget_max_ns = self.budget_max_ns.max(ns);
            }
        }
        line
    }
    fn keyframe_reason(&mut self, now: Instant) -> KeyframeReason {
        let recent =
            |at: Option<Instant>| at.is_some_and(|at| now.duration_since(at) <= ATTRIBUTION);
        let reason = if !self.keyed {
            KeyframeReason::Start
        } else if recent(self.requested) {
            if self.shed_since_key {
                KeyframeReason::Recovery
            } else {
                KeyframeReason::ClientRequest
            }
        } else if recent(self.bitrate_changed) {
            KeyframeReason::BitrateChange
        } else {
            KeyframeReason::Periodic
        };
        self.keyed = true;
        self.requested = None;
        self.bitrate_changed = None;
        self.shed_since_key = false;
        reason
    }
    /// Whether an outlier line may be written now, and how many were held back.
    fn admit_line(&mut self, now: Instant) -> Option<u32> {
        if self
            .window
            .is_none_or(|start| now.duration_since(start) >= Duration::from_secs(1))
        {
            self.window = Some(now);
            self.lines = 0;
        }
        if self.lines >= OUTLIER_LINES {
            self.suppressed += 1;
            return None;
        }
        self.lines += 1;
        Some(std::mem::take(&mut self.suppressed))
    }
    /// The record's outliers; its capture interval then joins the cadence. The first interval
    /// only starts the cadence, and one long gap moves it by at most one doubling.
    fn judge(&mut self, record: &FrameRecord) -> Vec<&'static str> {
        let Some(interval) = record.capture_interval_ns else {
            return outliers(record, self.frame_ns, self.cadence_ns);
        };
        if self.cadence_ns == 0 {
            self.cadence_ns = interval;
            let unjudged = FrameRecord {
                capture_interval_ns: None,
                ..record.clone()
            };
            return outliers(&unjudged, self.frame_ns, 0);
        }
        let found = outliers(record, self.frame_ns, self.cadence_ns);
        let sample = interval.min(self.cadence_ns * 2);
        self.cadence_ns = (self.cadence_ns * 7 + sample) / 8;
        found
    }
    fn push(&mut self, record: FrameRecord) {
        if self.ring.len() == RING {
            self.ring.pop_front();
        }
        self.ring.push_back(record);
    }
}

#[derive(Default)]
pub struct Timeline {
    inner: Mutex<Inner>,
}
impl Timeline {
    /// A new media epoch (attachment or live restart) at `fps`.
    pub(super) fn start(&self, epoch: u64, fps: u32) {
        let mut inner = self.lock();
        inner.frame_ns = 1_000_000_000 / u64::from(fps.max(1));
        inner.epoch = Some(epoch);
        inner.last_pts = None;
        inner.cadence_ns = 0;
        inner.keyed = false;
        inner.shed_since_key = false;
    }
    pub(super) fn keyframe_requested(&self, now: Instant) {
        self.lock().requested = Some(now);
    }
    /// A live bitrate step the encoder accepted in place (no restart, no keyframe asked).
    pub(super) fn bitrate_changed(&self, now: Instant, from_kbps: u32, to_kbps: u32) {
        let mut inner = self.lock();
        inner.bitrate_changed = Some(now);
        let epoch = inner.epoch.unwrap_or_default();
        drop(inner);
        mygs_library::log::line(
            "host",
            &format!("MyGS bitrate step epoch={epoch} from_kbps={from_kbps} to_kbps={to_kbps}"),
        );
    }
    /// One video AU left the encoder and was admitted to, or shed by, the queue.
    pub(super) fn captured(
        &self,
        epoch: u64,
        frame_id: u64,
        packet: &mss_capture::CapturePacket,
        shed: bool,
        now: Instant,
    ) {
        let mut inner = self.lock();
        if inner.epoch != Some(epoch) {
            inner.epoch = Some(epoch);
            inner.last_pts = None;
            inner.cadence_ns = 0;
            inner.keyed = false;
        }
        let capture_interval_ns = inner
            .last_pts
            .and_then(|last| packet.pts_ns.checked_sub(last));
        inner.last_pts = Some(packet.pts_ns);
        let keyframe = packet.keyframe.then(|| inner.keyframe_reason(now));
        inner.shed_since_key |= shed;
        let record = FrameRecord {
            epoch,
            frame_id,
            pts_ns: packet.pts_ns,
            bytes: packet.payload.len(),
            capture_interval_ns,
            encode_ns: packet.encode_ns,
            present_to_capture_ns: packet.present_to_capture_ns,
            capture_ns: packet.capture_ns,
            keyframe,
            shed,
            captured_at: Some(now),
            ..Default::default()
        };
        let found = inner.judge(&record);
        if let Some(line) = inner.encode_budget(record.encode_ns, now) {
            mygs_library::log::line("host", &line);
        }
        if let Some(line) = inner.stages.captured(epoch, &record, now) {
            mygs_library::log::line("host", &line);
        }
        if let Some(reason) = keyframe {
            log_record("keyframe", &record, &[], Some(reason), 0);
        } else if !found.is_empty()
            && let Some(suppressed) = inner.admit_line(now)
        {
            log_record("outlier", &record, &found, None, suppressed);
        }
        inner.push(record);
    }
    /// The AU finished sending: `pacer` of `send` was spent waiting on the pacer.
    pub(super) fn sent(
        &self,
        epoch: u64,
        frame_id: u64,
        pacer: Duration,
        send: Duration,
        now: Instant,
    ) {
        let mut inner = self.lock();
        let frame_ns = inner.frame_ns;
        let Some(index) = inner
            .ring
            .iter()
            .rposition(|r| r.epoch == epoch && r.frame_id == frame_id)
        else {
            return;
        };
        let record = &mut inner.ring[index];
        record.pacer_delay_ns = Some(pacer.as_nanos() as u64);
        record.send_ns = Some(send.as_nanos() as u64);
        let record = record.clone();
        inner.stages.send.extend(record.send_ns);
        if record.send_ns.is_some_and(|ns| ns > frame_ns)
            && let Some(suppressed) = inner.admit_line(now)
        {
            log_record("outlier", &record, &["send"], None, suppressed);
        }
    }
    /// The most recent records, oldest first.
    pub fn snapshot(&self) -> Vec<FrameRecord> {
        self.lock().ring.iter().cloned().collect()
    }
    /// Nanoseconds per frame at the current epoch's frame rate, 0 before a start.
    pub fn frame_ns(&self) -> u64 {
        self.lock().frame_ns
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn log_record(
    event: &str,
    record: &FrameRecord,
    over: &[&str],
    reason: Option<KeyframeReason>,
    suppressed: u32,
) {
    let ms = |ns: Option<u64>| ns.map_or("-".to_owned(), |ns| format!("{:.1}", ns as f64 / 1e6));
    mygs_library::log::line(
        "host",
        &format!(
            "MyGS frame {event} epoch={} frame={} over={} reason={} capture_gap_ms={} present_to_capture_ms={} present_to_encoder_ms={} encode_ms={} pacer_ms={} send_ms={} bytes={} shed={} suppressed={suppressed}",
            record.epoch,
            record.frame_id,
            if over.is_empty() {
                "-".to_owned()
            } else {
                over.join(",")
            },
            reason.map_or("-", KeyframeReason::as_str),
            ms(record.capture_interval_ns),
            ms(record.present_to_capture_ns),
            ms(record.capture_ns),
            ms(record.encode_ns),
            ms(record.pacer_delay_ns),
            ms(record.send_ns),
            record.bytes,
            record.shed,
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    const FRAME: u64 = 16_666_666;

    fn packet(pts_ns: u64, keyframe: bool, encode_ns: Option<u64>) -> mss_capture::CapturePacket {
        mss_capture::CapturePacket {
            kind: mss_capture::CaptureKind::Video,
            pts_ns,
            keyframe,
            recovery_after: None,
            payload: vec![0; 4],
            encode_ns,
            capture_ns: None,
            present_to_capture_ns: None,
        }
    }

    #[test]
    fn outliers_use_one_and_a_half_frames_for_gaps_and_one_frame_for_encode_and_send() {
        let record = |gap, encode, send| FrameRecord {
            capture_interval_ns: Some(gap),
            encode_ns: Some(encode),
            send_ns: Some(send),
            ..Default::default()
        };
        assert!(outliers(&record(FRAME, FRAME, FRAME), FRAME, 0).is_empty());
        assert!(outliers(&record(FRAME * 3 / 2, 1, 1), FRAME, 0).is_empty());
        assert_eq!(
            outliers(&record(FRAME * 3 / 2 + 1, 1, 1), FRAME, 0),
            ["capture_gap"]
        );
        assert_eq!(
            outliers(&record(FRAME, FRAME + 1, FRAME + 1), FRAME, 0),
            ["encode", "send"]
        );
        assert!(outliers(&FrameRecord::default(), FRAME, 0).is_empty());
    }

    #[test]
    fn keyframe_reasons_follow_start_request_shed_bitrate_and_gop() {
        let timeline = Timeline::default();
        let now = Instant::now();
        timeline.start(7, 60);
        let reasons = || {
            timeline
                .snapshot()
                .iter()
                .filter_map(|r| r.keyframe)
                .collect::<Vec<_>>()
        };
        timeline.captured(7, 0, &packet(0, true, None), false, now);
        timeline.keyframe_requested(now);
        timeline.captured(7, 1, &packet(FRAME, true, None), false, now);
        timeline.captured(7, 2, &packet(2 * FRAME, false, None), true, now);
        timeline.keyframe_requested(now);
        timeline.captured(7, 3, &packet(3 * FRAME, true, None), false, now);
        timeline.bitrate_changed(now, 20_000, 15_000);
        timeline.captured(7, 4, &packet(4 * FRAME, true, None), false, now);
        // A stale request no longer explains a later keyframe.
        timeline.keyframe_requested(now);
        let later = now + Duration::from_secs(2);
        timeline.captured(7, 5, &packet(5 * FRAME, true, None), false, later);
        timeline.captured(8, 0, &packet(0, true, None), false, later);
        use KeyframeReason::*;
        assert_eq!(
            reasons(),
            [
                Start,
                ClientRequest,
                Recovery,
                BitrateChange,
                Periodic,
                Start
            ]
        );
        let records = timeline.snapshot();
        assert_eq!(records[1].capture_interval_ns, Some(FRAME));
        assert_eq!(records[6].capture_interval_ns, None);
        assert!(records[2].shed);
    }

    #[test]
    fn ring_is_bounded_and_send_times_land_on_their_frame() {
        let timeline = Timeline::default();
        let now = Instant::now();
        timeline.start(1, 120);
        for id in 0..RING as u64 + 10 {
            timeline.captured(
                1,
                id,
                &packet(id * 8_333_333, false, Some(1_000)),
                false,
                now,
            );
        }
        let last = RING as u64 + 9;
        timeline.sent(
            1,
            last,
            Duration::from_millis(1),
            Duration::from_millis(3),
            now,
        );
        timeline.sent(1, 0, Duration::ZERO, Duration::ZERO, now);
        let records = timeline.snapshot();
        assert_eq!(records.len(), RING);
        assert_eq!(records[0].frame_id, 10);
        let newest = records.last().unwrap();
        assert_eq!(newest.frame_id, last);
        assert_eq!(newest.pacer_delay_ns, Some(1_000_000));
        assert_eq!(newest.send_ns, Some(3_000_000));
        assert_eq!(newest.encode_ns, Some(1_000));
    }

    #[test]
    fn stage_window_summarises_known_samples_and_says_unknown_otherwise() {
        let mut window = StageWindow::default();
        let start = Instant::now();
        let ms = |v: u64| Some(v * 1_000_000);
        for i in 1..=20u64 {
            let record = FrameRecord {
                // An older compositor or a frame without a new game commit: unknown.
                present_to_capture_ns: (i <= 10).then(|| i * 1_000_000),
                capture_ns: None,
                encode_ns: ms(3),
                ..Default::default()
            };
            assert_eq!(window.captured(4, &record, start), None);
        }
        window.send.extend(ms(1));
        let line = window
            .captured(4, &FrameRecord::default(), start + STAGE_WINDOW)
            .unwrap();
        assert_eq!(
            line,
            "MyGS stage times epoch=4 frames=20 present_to_capture_ms=p50:5.00,p95:10.00,n:10 present_to_encoder_ms=unknown encode_ms=p50:3.00,p95:3.00,n:20 send_ms=p50:1.00,p95:1.00,n:1"
        );
        // The frame that closed the window starts the next one.
        assert_eq!(window.frames, 1);
        assert!(window.present_to_capture.is_empty());
    }

    #[test]
    fn captured_frames_keep_their_present_times() {
        let timeline = Timeline::default();
        let now = Instant::now();
        timeline.start(2, 60);
        let mut known = packet(FRAME, false, None);
        (known.present_to_capture_ns, known.capture_ns) = (Some(1_500_000), Some(2_000_000));
        timeline.captured(2, 0, &known, false, now);
        timeline.captured(2, 1, &packet(2 * FRAME, false, None), false, now);
        let records = timeline.snapshot();
        assert_eq!(
            (records[0].present_to_capture_ns, records[0].capture_ns),
            (Some(1_500_000), Some(2_000_000))
        );
        assert_eq!(
            (records[1].present_to_capture_ns, records[1].capture_ns),
            (None, None)
        );
    }

    #[test]
    fn a_60_fps_game_in_a_120_fps_stream_is_not_a_gap_every_frame() {
        let mut inner = Inner {
            frame_ns: 8_333_333,
            ..Default::default()
        };
        let gap = |ns| FrameRecord {
            capture_interval_ns: Some(ns),
            ..Default::default()
        };
        let flagged = (0..600)
            .filter(|_| !inner.judge(&gap(16_600_000)).is_empty())
            .count();
        assert_eq!(flagged, 0);
        assert_eq!(inner.judge(&gap(25_000_000)), ["capture_gap"]);
        let after = (0..60)
            .filter(|_| !inner.judge(&gap(16_600_000)).is_empty())
            .count();
        assert_eq!(after, 0);
        // A long stall moves the cadence by one doubling at most: the next gap still shows.
        inner.judge(&gap(500_000_000));
        assert_eq!(inner.judge(&gap(40_000_000)), ["capture_gap"]);
    }

    #[test]
    fn outlier_lines_are_limited_per_second() {
        let mut inner = Inner::default();
        let now = Instant::now();
        let admitted = (0..15).filter(|_| inner.admit_line(now).is_some()).count();
        assert_eq!(admitted, OUTLIER_LINES as usize);
        assert_eq!(inner.admit_line(now + Duration::from_secs(1)), Some(5));
    }

    #[test]
    fn encode_budget_logs_one_line_per_second_only_while_over() {
        let mut inner = Inner {
            frame_ns: 8_333_333,
            epoch: Some(3),
            ..Default::default()
        };
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        // A second with 120 slow encodes writes nothing until it ends, then one line.
        let lines: Vec<String> = (0..120)
            .filter_map(|i| inner.encode_budget(Some(9_000_000 + i), at(i * 8)))
            .collect();
        assert!(lines.is_empty());
        assert_eq!(
            inner.encode_budget(Some(1_000_000), at(1000)).as_deref(),
            Some("MyGS encode over budget epoch=3 frames=120 of=120 max_ms=9.0 budget_ms=8.3")
        );
        // A second inside the budget, and frames without a measurement, write nothing.
        assert_eq!(inner.encode_budget(Some(8_333_333), at(1500)), None);
        assert_eq!(inner.encode_budget(None, at(2100)), None);
        assert_eq!(inner.encode_budget(Some(20_000_000), at(2200)), None);
        assert!(
            inner
                .encode_budget(None, at(3100))
                .is_some_and(|l| l.contains("frames=1 of=1 "))
        );
    }

    #[test]
    fn an_unstarted_timeline_reports_no_budget_or_outliers() {
        let mut inner = Inner::default();
        let start = Instant::now();
        let slow = (0..60).find_map(|i| {
            inner.encode_budget(Some(3_400_000), start + Duration::from_millis(i * 17))
        });
        assert_eq!(slow, None);
        assert_eq!(
            inner.encode_budget(None, start + Duration::from_secs(2)),
            None
        );
        let record = FrameRecord {
            encode_ns: Some(3_400_000),
            send_ns: Some(1),
            capture_interval_ns: Some(1),
            ..Default::default()
        };
        assert!(outliers(&record, 0, 0).is_empty());
    }
}
