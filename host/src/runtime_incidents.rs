//! Receiver drop reports merged with the host frame timeline by frame id: one log line per
//! incident (a run of consecutive frames dropped for one cause) and the session's incident
//! list, kept in the streaming profile for `myhost incidents` and the soak run.
use super::timeline::{FrameRecord, Timeline, outliers};
use mss_transport::{DropReport, ReportedDrop};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    time::{Duration, Instant},
};

/// The last session's summary in the streaming profile.
pub const FILE: &str = "incidents.json";
/// Incidents listed per session; counts keep going past it.
const KEPT: usize = 500;
const WRITE_EVERY: Duration = Duration::from_secs(10);
const LINES_PER_SECOND: u32 = 10;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Incident {
    /// From the session start to the first drop, on the host clock.
    pub at_ms: u64,
    pub cause: &'static str,
    pub first_id: u64,
    pub frames: u32,
    /// The host timeline's view of the first frame: `shed` (the host queue dropped it),
    /// `slow` (capture gap, encode or send over budget), `ok` (it left the host on time, so
    /// the network or the receiver lost it), `unknown` (not in the timeline).
    pub host: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub over: Vec<&'static str>,
    /// From the host capturing the frame to the receiver dropping it.
    pub after_capture_ms: Option<f64>,
    pub encode_ms: Option<f64>,
    pub send_ms: Option<f64>,
}

/// Queue causes name a picture by its PTS in microseconds; the others by transport frame id.
fn by_pts(cause: &str) -> bool {
    matches!(cause, "queue_overflow" | "keyframe_wait")
}

fn ms(ns: u64) -> f64 {
    (ns as f64 / 1e5).round() / 10.0
}

/// Groups a report into incidents and finds each first frame in `frames`. The report
/// arrived at `received`; with `one_way` path delay a drop happened at
/// `received - one_way - age` on the host clock.
pub fn merge(
    report: &DropReport,
    received: Instant,
    one_way: Duration,
    frames: &[FrameRecord],
    frame_ns: u64,
) -> Vec<(Instant, Incident)> {
    let mut groups: Vec<(ReportedDrop, u32)> = Vec::new();
    for event in &report.events {
        match groups.last_mut() {
            Some((first, count))
                if first.cause == event.cause
                    && first.id.checked_add(u64::from(*count)) == Some(event.id) =>
            {
                *count += 1
            }
            _ => groups.push((*event, 1)),
        }
    }
    groups
        .into_iter()
        .map(|(first, count)| {
            let at = received
                .checked_sub(one_way + Duration::from_micros(first.age_us.into()))
                .unwrap_or(received);
            let cause = first.cause_name();
            let matches = |r: &&FrameRecord| {
                if by_pts(cause) {
                    r.pts_ns / 1000 == first.id
                } else {
                    r.frame_id == first.id
                }
            };
            // Ids restart with each media epoch: the newest frame captured before the drop.
            let record = frames
                .iter()
                .rev()
                .filter(matches)
                .find(|r| r.captured_at.is_none_or(|c| c <= at))
                .or_else(|| frames.iter().rev().find(matches));
            let mut incident = Incident {
                at_ms: 0,
                cause,
                first_id: first.id,
                frames: count,
                host: "unknown",
                over: vec![],
                after_capture_ms: None,
                encode_ms: None,
                send_ms: None,
            };
            if let Some(r) = record {
                incident.over = outliers(r, frame_ns, 0);
                incident.host = if r.shed {
                    "shed"
                } else if incident.over.is_empty() {
                    "ok"
                } else {
                    "slow"
                };
                incident.after_capture_ms = r
                    .captured_at
                    .map(|c| ms(at.saturating_duration_since(c).as_nanos() as u64));
                incident.encode_ms = r.encode_ns.map(ms);
                incident.send_ms = r.send_ns.map(ms);
            }
            (at, incident)
        })
        .collect()
}

/// Per cause, `count` scaled to one hour of `duration`, to one decimal.
pub fn per_hour(
    counts: &BTreeMap<&'static str, u64>,
    duration: Duration,
) -> BTreeMap<&'static str, f64> {
    if duration.is_zero() {
        return BTreeMap::new();
    }
    counts
        .iter()
        .map(|(cause, count)| {
            let rate = *count as f64 * 3600.0 / duration.as_secs_f64();
            (*cause, (rate * 10.0).round() / 10.0)
        })
        .collect()
}

pub struct Incidents {
    started: Instant,
    started_unix_ms: u64,
    profile: Option<PathBuf>,
    reports: u64,
    missing_reports: u64,
    last_sequence: Option<u32>,
    overwritten: u64,
    frames: BTreeMap<&'static str, u64>,
    counts: BTreeMap<&'static str, u64>,
    list: VecDeque<Incident>,
    dirty: bool,
    written: Option<Instant>,
    line_window: Option<Instant>,
    lines: u32,
    suppressed: u32,
}
impl Incidents {
    pub fn new(started: Instant, started_unix_ms: u64) -> Self {
        Self {
            started,
            started_unix_ms,
            profile: None,
            reports: 0,
            missing_reports: 0,
            last_sequence: None,
            overwritten: 0,
            frames: BTreeMap::new(),
            counts: BTreeMap::new(),
            list: VecDeque::new(),
            dirty: false,
            written: None,
            line_window: None,
            lines: 0,
            suppressed: 0,
        }
    }
    /// Keep this session's summary in `profile`, replacing the previous session's even when
    /// the receiver sends nothing.
    pub fn persist_to(&mut self, profile: PathBuf) {
        self.profile = Some(profile);
        self.dirty = true;
    }
    pub fn receive(
        &mut self,
        report: &DropReport,
        received: Instant,
        one_way: Duration,
        timeline: &Timeline,
    ) {
        match self.last_sequence {
            Some(last) if report.sequence > last => {
                self.missing_reports += u64::from(report.sequence - last - 1)
            }
            // Sequence 0 again is a receiver that reconnected; anything else is a repeat.
            Some(_) if report.sequence != 0 => return,
            _ => {}
        }
        self.last_sequence = Some(report.sequence);
        self.reports += 1;
        self.overwritten += u64::from(report.overwritten);
        self.dirty = true;
        if !report.events.is_empty() {
            for event in &report.events {
                *self.frames.entry(event.cause_name()).or_default() += 1;
            }
            let frames = timeline.snapshot();
            for (at, mut incident) in merge(report, received, one_way, &frames, timeline.frame_ns())
            {
                incident.at_ms = at.saturating_duration_since(self.started).as_millis() as u64;
                *self.counts.entry(incident.cause).or_default() += 1;
                self.log(&incident, received);
                if self.list.len() == KEPT {
                    self.list.pop_front();
                }
                self.list.push_back(incident);
            }
        }
        self.save(received, false);
    }
    pub fn summary(&self, now: Instant) -> Value {
        let duration = now.saturating_duration_since(self.started);
        json!({"version":1,"started_unix_ms":self.started_unix_ms,"duration_s":duration.as_secs(),
            "reports":self.reports,"missing_reports":self.missing_reports,"overwritten":self.overwritten,
            "frames_by_cause":self.frames,"incidents_by_cause":self.counts,
            "per_hour_by_cause":per_hour(&self.counts, duration),"incidents":self.list})
    }
    fn log(&mut self, incident: &Incident, now: Instant) {
        if self
            .line_window
            .is_none_or(|start| now.saturating_duration_since(start) >= Duration::from_secs(1))
        {
            self.line_window = Some(now);
            self.lines = 0;
        }
        if self.lines >= LINES_PER_SECOND {
            self.suppressed += 1;
            return;
        }
        self.lines += 1;
        let value = |v: Option<f64>| v.map_or("-".to_owned(), |v| v.to_string());
        mygs_library::log::line(
            "host",
            &format!(
                "MyGS drop incident cause={} frames={} first={} host={} over={} at_ms={} after_capture_ms={} encode_ms={} send_ms={} suppressed={}",
                incident.cause,
                incident.frames,
                incident.first_id,
                incident.host,
                if incident.over.is_empty() {
                    "-".to_owned()
                } else {
                    incident.over.join(",")
                },
                incident.at_ms,
                value(incident.after_capture_ms),
                value(incident.encode_ms),
                value(incident.send_ms),
                std::mem::take(&mut self.suppressed),
            ),
        );
    }
    fn save(&mut self, now: Instant, force: bool) {
        let Some(profile) = &self.profile else {
            return;
        };
        if !self.dirty
            || !force
                && self
                    .written
                    .is_some_and(|at| now.saturating_duration_since(at) < WRITE_EVERY)
        {
            return;
        }
        self.dirty = false;
        self.written = Some(now);
        let path = profile.join(FILE);
        let summary = self.summary(now);
        let write = move || {
            if let Err(error) = crate::operations::jobs::persist(&path, &summary) {
                mygs_library::log::line("host", &format!("drop incidents not saved: {error:#}"));
            }
        };
        // Off the media control path when a runtime is there to take it.
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => drop(handle.spawn_blocking(write)),
            Err(_) => write(),
        }
    }
}
impl Drop for Incidents {
    fn drop(&mut self) {
        self.save(Instant::now(), true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mss_transport::drop_cause_code;

    const FRAME: u64 = 16_666_666;

    fn drop(id: u64, cause: &str, age_us: u32) -> ReportedDrop {
        ReportedDrop {
            id,
            cause: drop_cause_code(cause),
            age_us,
        }
    }

    fn record(epoch: u64, frame_id: u64, captured_at: Instant) -> FrameRecord {
        FrameRecord {
            epoch,
            frame_id,
            pts_ns: frame_id * FRAME,
            encode_ns: Some(2_000_000),
            send_ns: Some(1_000_000),
            captured_at: Some(captured_at),
            ..Default::default()
        }
    }

    #[test]
    fn merges_by_frame_id_with_the_clock_offset() {
        let base = Instant::now();
        let at = |ms: u64| base + Duration::from_millis(ms);
        let mut slow = record(2, 11, at(1000));
        slow.encode_ns = Some(FRAME * 2);
        let mut shed = record(2, 20, at(1100));
        shed.shed = true;
        let frames = vec![
            // An older epoch reused frame id 10; the newer capture before the drop wins.
            record(1, 10, at(10)),
            record(2, 10, at(900)),
            slow,
            shed,
        ];
        let report = DropReport {
            sequence: 0,
            overwritten: 0,
            events: vec![
                drop(10, "packet_loss", 50_000),
                drop(11, "packet_loss", 50_000),
                drop(12, "late", 40_000),
                drop(20, "early_loss", 10_000),
                drop(99, "window_full", 0),
                drop(11 * FRAME / 1000, "keyframe_wait", 0),
            ],
        };
        // Arrived at 1200 ms with 10 ms one way: the packet loss happened at 1140 ms.
        let merged = merge(&report, at(1200), Duration::from_millis(10), &frames, FRAME);
        let incidents: Vec<_> = merged.iter().map(|(_, i)| i.clone()).collect();
        assert_eq!(incidents.len(), 5);
        assert_eq!(merged[0].0, at(1140));
        assert_eq!(
            (
                incidents[0].cause,
                incidents[0].first_id,
                incidents[0].frames
            ),
            ("packet_loss", 10, 2)
        );
        assert_eq!(incidents[0].host, "ok");
        assert_eq!(incidents[0].after_capture_ms, Some(240.0));
        assert_eq!(incidents[0].encode_ms, Some(2.0));
        assert_eq!((incidents[1].cause, incidents[1].host), ("late", "unknown"));
        assert_eq!(
            (incidents[2].cause, incidents[2].host),
            ("early_loss", "shed")
        );
        assert_eq!(incidents[3].host, "unknown");
        // A decoder queue cause is found by its PTS.
        assert_eq!(incidents[4].host, "slow");
        assert_eq!(incidents[4].over, ["encode"]);
    }

    #[test]
    fn summary_counts_per_hour_by_cause_and_missing_reports() {
        let start = Instant::now();
        let timeline = Timeline::default();
        let mut incidents = Incidents::new(start, 1);
        let report = |sequence, events| DropReport {
            sequence,
            overwritten: 1,
            events,
        };
        incidents.receive(
            &report(
                0,
                vec![drop(1, "packet_loss", 0), drop(2, "packet_loss", 0)],
            ),
            start,
            Duration::ZERO,
            &timeline,
        );
        incidents.receive(
            &report(3, vec![drop(9, "late", 0), drop(30, "packet_loss", 0)]),
            start,
            Duration::ZERO,
            &timeline,
        );
        // A repeat is ignored.
        incidents.receive(
            &report(3, vec![drop(9, "late", 0)]),
            start,
            Duration::ZERO,
            &timeline,
        );
        let summary = incidents.summary(start + Duration::from_secs(30 * 60));
        assert_eq!(summary["reports"], 2);
        assert_eq!(summary["missing_reports"], 2);
        assert_eq!(summary["overwritten"], 2);
        assert_eq!(summary["frames_by_cause"]["packet_loss"], 3);
        assert_eq!(summary["incidents_by_cause"]["packet_loss"], 2);
        assert_eq!(summary["per_hour_by_cause"]["packet_loss"], 4.0);
        assert_eq!(summary["per_hour_by_cause"]["late"], 2.0);
        assert_eq!(summary["incidents"].as_array().unwrap().len(), 3);
        // A reconnected receiver starts again at 0.
        incidents.receive(&report(0, vec![]), start, Duration::ZERO, &timeline);
        assert_eq!(incidents.summary(start)["reports"], 3);
    }

    #[test]
    fn an_old_receiver_sending_nothing_still_replaces_the_last_session() {
        let directory = tempfile::tempdir().unwrap();
        let start = Instant::now();
        let mut incidents = Incidents::new(start, 5);
        incidents.persist_to(directory.path().into());
        std::mem::drop(incidents);
        let saved: Value =
            serde_json::from_slice(&std::fs::read(directory.path().join(FILE)).unwrap()).unwrap();
        assert_eq!(saved["reports"], 0);
        assert_eq!(saved["started_unix_ms"], 5);
        assert_eq!(saved["incidents"], json!([]));
        assert_eq!(saved["per_hour_by_cause"], json!({}));
        assert!(per_hour(&BTreeMap::from([("late", 3)]), Duration::ZERO).is_empty());
    }
}
