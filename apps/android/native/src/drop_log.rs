//! One timestamped event per video frame the receiver drops, with the stage that dropped it.
use std::{collections::VecDeque, time::Instant};

/// Bound on held events; older ones are counted as overwritten.
pub const CAPACITY: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropCause {
    /// A frame never completed inside the late window: its packets were lost and not repaired.
    PacketLoss,
    /// A newer frame arrived on an in-order link and nothing could still complete this one:
    /// given up at once, without the late window.
    EarlyLoss,
    /// The reorder window filled before a missing frame arrived.
    WindowFull,
    /// A frame completed after the late window had already moved past it.
    Late,
    /// The decoder event queue overflowed its frame or byte bound.
    QueueOverflow,
    /// A picture discarded while decoding waits for the next keyframe.
    KeyframeWait,
    /// A frame id far ahead of a stream that still flows: refused as stray or spoofed.
    Stray,
}

impl DropCause {
    /// The cause name in the stream log, shared with the Kotlin receiver.
    pub fn name(self) -> &'static str {
        match self {
            Self::PacketLoss => "packet_loss",
            Self::EarlyLoss => "early_loss",
            Self::WindowFull => "window_full",
            Self::Late => "late",
            Self::QueueOverflow => "queue_overflow",
            Self::KeyframeWait => "keyframe_wait",
            Self::Stray => "stray",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DropEvent {
    /// The transport frame id for transport causes; for queue causes the picture's
    /// presentation timestamp in microseconds, which the decoder side also sees.
    pub id: u64,
    pub cause: DropCause,
    pub at: Instant,
}

#[derive(Default)]
pub struct DropLog {
    events: VecDeque<DropEvent>,
    overwritten: u64,
}

impl DropLog {
    pub fn record(&mut self, id: u64, cause: DropCause, at: Instant) {
        if self.events.len() >= CAPACITY {
            self.events.pop_front();
            self.overwritten += 1;
        }
        self.events.push_back(DropEvent { id, cause, at });
    }
    /// Ids `first..end`; a distant gap keeps only its newest ids and counts the rest.
    pub fn record_range(&mut self, first: u64, end: u64, cause: DropCause, at: Instant) {
        let start = end.saturating_sub(CAPACITY as u64).max(first);
        self.overwritten += start - first;
        for id in start..end {
            self.record(id, cause, at);
        }
    }
    pub fn is_empty(&self) -> bool {
        self.events.is_empty() && self.overwritten == 0
    }
    #[cfg(test)]
    pub fn events(&self) -> impl Iterator<Item = &DropEvent> {
        self.events.iter()
    }
    /// Copies every event and the overwritten count of this log into `other`.
    pub fn copy_into(&self, other: &mut DropLog) {
        other.overwritten += self.overwritten;
        for event in &self.events {
            other.record(event.id, event.cause, event.at);
        }
    }
    /// Moves every event of `other` into this log, oldest first.
    pub fn append(&mut self, other: &mut DropLog) {
        self.overwritten += std::mem::take(&mut other.overwritten);
        for event in other.events.drain(..) {
            self.record(event.id, event.cause, event.at);
        }
    }
    /// Empties the log into one host report (`drop-events-v1`): at most
    /// `mss_transport::MAX_DROP_EVENTS` itemised, the rest counted as overwritten.
    pub fn take_report(&mut self, sequence: u32, now: Instant) -> mss_transport::DropReport {
        let mut overwritten = std::mem::take(&mut self.overwritten);
        let skip = self
            .events
            .len()
            .saturating_sub(mss_transport::MAX_DROP_EVENTS);
        overwritten += skip as u64;
        let events = self
            .events
            .drain(..)
            .skip(skip)
            .map(|event| mss_transport::ReportedDrop {
                id: event.id,
                cause: mss_transport::drop_cause_code(event.cause.name()),
                age_us: now
                    .saturating_duration_since(event.at)
                    .as_micros()
                    .min(u32::MAX.into()) as u32,
            })
            .collect();
        mss_transport::DropReport {
            sequence,
            overwritten: overwritten.min(u32::MAX.into()) as u32,
            events,
        }
    }
    /// Empties the log as JSON; `age_us` is measured at `now` so the reader can place each
    /// event on its own monotonic clock.
    pub fn take_json(&mut self, now: Instant) -> serde_json::Value {
        let events: Vec<_> = self.events.drain(..).map(|event| {
            serde_json::json!({"id":event.id,"cause":event.cause.name(),
                "age_us":now.saturating_duration_since(event.at).as_micros().min(u64::MAX as u128) as u64})
        }).collect();
        serde_json::json!({"overwritten":std::mem::take(&mut self.overwritten),"events":events})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn ring_is_bounded_and_counts_what_it_overwrote() {
        let now = Instant::now();
        let mut log = DropLog::default();
        for id in 0..CAPACITY as u64 + 3 {
            log.record(id, DropCause::Late, now);
        }
        assert_eq!(log.events().count(), CAPACITY);
        assert_eq!(log.events().next().unwrap().id, 3);
        let json = log.take_json(now + Duration::from_millis(2));
        assert_eq!(json["overwritten"], 3);
        assert_eq!(json["events"][0]["age_us"], 2000);
        assert_eq!(json["events"][0]["cause"], "late");
        assert!(log.is_empty());
    }

    #[test]
    fn a_distant_gap_keeps_its_newest_ids_without_iterating_the_gap() {
        let now = Instant::now();
        let mut log = DropLog::default();
        log.record_range(5, u64::MAX, DropCause::PacketLoss, now);
        assert_eq!(log.events().count(), CAPACITY);
        assert_eq!(log.events().last().unwrap().id, u64::MAX - 1);
        log.record_range(3, 3, DropCause::PacketLoss, now);
        assert_eq!(log.events().count(), CAPACITY);
    }

    #[test]
    fn a_host_report_keeps_the_newest_events_and_counts_the_rest() {
        let now = Instant::now();
        let mut log = DropLog::default();
        log.record_range(0, 100, DropCause::EarlyLoss, now);
        let report = log.take_report(4, now + Duration::from_millis(3));
        assert_eq!(report.sequence, 4);
        assert_eq!(report.events.len(), mss_transport::MAX_DROP_EVENTS);
        assert_eq!(report.overwritten, 20);
        assert_eq!(report.events[0].id, 20);
        assert_eq!(report.events[0].cause_name(), "early_loss");
        assert_eq!(report.events[0].age_us, 3000);
        assert!(log.is_empty());
        // Nothing dropped: an empty report still tells the host the receiver reports.
        assert!(log.take_report(5, now).events.is_empty());
    }

    #[test]
    fn cause_names() {
        let names: Vec<_> = [
            DropCause::PacketLoss,
            DropCause::EarlyLoss,
            DropCause::WindowFull,
            DropCause::Late,
            DropCause::QueueOverflow,
            DropCause::KeyframeWait,
        ]
        .iter()
        .map(|cause| cause.name())
        .collect();
        assert_eq!(
            names,
            [
                "packet_loss",
                "early_loss",
                "window_full",
                "late",
                "queue_overflow",
                "keyframe_wait"
            ]
        );
    }
}
