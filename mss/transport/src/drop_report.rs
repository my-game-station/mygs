//! Receiver drop events sent to the host on the screen's control datagram lane, so the host
//! can line them up with its own frame timeline. Sent only to a host listing
//! [`crate::DROP_EVENTS_CAPABILITY`]; an older host ignores the unknown control byte.

/// First payload byte of a drop report.
pub const CONTROL_DROPS: u8 = 5;
/// Events one report carries, so it fits one datagram; the rest are counted as overwritten.
pub const MAX_DROP_EVENTS: usize = 80;
/// Wire cause codes are indexes into this list; the names match the receivers' stream log.
pub const DROP_CAUSES: [&str; 7] = [
    "packet_loss",
    "early_loss",
    "window_full",
    "late",
    "queue_overflow",
    "keyframe_wait",
    "stray",
];
const HEADER: usize = 10;
const EVENT: usize = 13;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReportedDrop {
    /// The transport frame id for transport causes, the picture's PTS in microseconds for
    /// decoder queue causes (`queue_overflow`, `keyframe_wait`).
    pub id: u64,
    /// Index into [`DROP_CAUSES`]; a newer receiver may send codes this build does not know.
    pub cause: u8,
    /// How long before sending the drop happened.
    pub age_us: u32,
}
impl ReportedDrop {
    pub fn cause_name(self) -> &'static str {
        DROP_CAUSES.get(usize::from(self.cause)).unwrap_or(&"other")
    }
}

pub fn drop_cause_code(name: &str) -> u8 {
    DROP_CAUSES
        .iter()
        .position(|cause| *cause == name)
        .map_or(u8::MAX, |index| index as u8)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DropReport {
    /// Counts reports, so the host can tell how many never arrived.
    pub sequence: u32,
    /// Drops the receiver could not itemise (its ring or this report was full).
    pub overwritten: u32,
    pub events: Vec<ReportedDrop>,
}
impl DropReport {
    pub fn encode(&self) -> Vec<u8> {
        let events = &self.events[..self.events.len().min(MAX_DROP_EVENTS)];
        let overwritten = self
            .overwritten
            .saturating_add((self.events.len() - events.len()) as u32);
        let mut bytes = Vec::with_capacity(HEADER + events.len() * EVENT);
        bytes.push(CONTROL_DROPS);
        bytes.extend(self.sequence.to_be_bytes());
        bytes.extend(overwritten.to_be_bytes());
        bytes.push(events.len() as u8);
        for event in events {
            bytes.extend(event.id.to_be_bytes());
            bytes.push(event.cause);
            bytes.extend(event.age_us.to_be_bytes());
        }
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < HEADER || bytes[0] != CONTROL_DROPS {
            return None;
        }
        let count = usize::from(bytes[9]);
        if count > MAX_DROP_EVENTS || bytes.len() != HEADER + count * EVENT {
            return None;
        }
        let u32_at = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
        let events = bytes[HEADER..]
            .as_chunks::<EVENT>()
            .0
            .iter()
            .map(|event| ReportedDrop {
                id: u64::from_be_bytes(event[..8].try_into().unwrap()),
                cause: event[8],
                age_us: u32::from_be_bytes(event[9..].try_into().unwrap()),
            })
            .collect();
        Some(Self {
            sequence: u32_at(1),
            overwritten: u32_at(5),
            events,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_bounds() {
        let report = DropReport {
            sequence: 7,
            overwritten: 2,
            events: vec![
                ReportedDrop {
                    id: 41,
                    cause: drop_cause_code("early_loss"),
                    age_us: 1500,
                },
                ReportedDrop {
                    id: u64::MAX,
                    cause: 200,
                    age_us: u32::MAX,
                },
            ],
        };
        let bytes = report.encode();
        assert_eq!(bytes.len(), HEADER + 2 * EVENT);
        let decoded = DropReport::decode(&bytes).unwrap();
        assert_eq!(decoded, report);
        assert_eq!(decoded.events[0].cause_name(), "early_loss");
        assert_eq!(decoded.events[1].cause_name(), "other");
        assert!(DropReport::decode(&bytes[..bytes.len() - 1]).is_none());
        assert!(DropReport::decode(&[3; HEADER]).is_none());
        // A heartbeat with no events is valid.
        let empty = DropReport::default().encode();
        assert_eq!(DropReport::decode(&empty), Some(DropReport::default()));
        // Never mistaken for a delivery report or a route tag.
        assert!(crate::DeliveryReport::decode(&bytes).is_none());
    }

    #[test]
    fn a_full_report_counts_what_it_could_not_carry() {
        let report = DropReport {
            sequence: 1,
            overwritten: 1,
            events: vec![
                ReportedDrop {
                    id: 1,
                    cause: 0,
                    age_us: 0
                };
                MAX_DROP_EVENTS + 5
            ],
        };
        let decoded = DropReport::decode(&report.encode()).unwrap();
        assert_eq!(decoded.events.len(), MAX_DROP_EVENTS);
        assert_eq!(decoded.overwritten, 6);
        assert!(report.encode().len() <= 1200);
    }
}
