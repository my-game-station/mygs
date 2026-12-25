//! One bounded receiver measurement per second on the authenticated screen's
//! control datagram lane. Byte totals cover only this attachment's media.
use super::{MediaFrame, MediaKind, UdpMediaClient, fragment_epoch};
use anyhow::Result;
use std::time::{Duration, Instant};

const CONTROL_DELIVERY: u8 = 3;
const PERIOD: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeliveryReport {
    pub interval_ms: u32,
    /// Received audio, video and parity payload bytes, before FEC reconstruction.
    pub received_bytes: u32,
    /// Ordered encoded video bytes after FEC recovery, excluding recognized codec padding.
    pub video_bytes: u32,
    pub late_frames: u32,
    pub skipped_frames: u32,
    pub udp_expected: Option<u32>,
    pub udp_received: Option<u32>,
}
impl DeliveryReport {
    pub fn encode(self) -> Vec<u8> {
        let mut bytes = vec![CONTROL_DELIVERY];
        for value in [
            self.interval_ms,
            self.received_bytes,
            self.video_bytes,
            self.late_frames,
            self.skipped_frames,
        ] {
            bytes.extend(value.to_be_bytes());
        }
        if let (Some(expected), Some(received)) = (self.udp_expected, self.udp_received) {
            bytes.extend(expected.to_be_bytes());
            bytes.extend(received.to_be_bytes());
        }
        bytes
    }

    pub fn udp_counts(self) -> Option<(u32, u32)> {
        self.udp_expected.zip(self.udp_received)
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if !matches!(bytes.len(), 21 | 29) || bytes[0] != CONTROL_DELIVERY {
            return None;
        }
        let mut fields = bytes[1..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|n| u32::from_be_bytes(*n));
        let report = Self {
            interval_ms: fields.next()?,
            received_bytes: fields.next()?,
            video_bytes: fields.next()?,
            late_frames: fields.next()?,
            skipped_frames: fields.next()?,
            udp_expected: fields.next(),
            udp_received: fields.next(),
        };
        ((500..=3000).contains(&report.interval_ms)
            && report
                .udp_counts()
                .is_none_or(|(expected, received)| received <= expected))
        .then_some(report)
    }
}

/// How long one out-of-order arrival keeps the timed late window on a link.
pub const REORDER_MEMORY: Duration = Duration::from_secs(10);

/// Remembers when video last arrived out of order, so loss is only declared early on a
/// link that delivers in order.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReorderSeen {
    highest: Option<u64>,
    at: Option<Instant>,
    udp: Option<bool>,
}
impl ReorderSeen {
    /// Feed every original video shard id as it arrives (not FEC repairs), with whether
    /// it came over UDP. UDP and QUIC race each other, so a change of transport counts as
    /// reordering, and so does the first shard: a stream may start on both.
    pub fn arrived(&mut self, id: u64, udp: bool, now: Instant) {
        if self.udp.replace(udp) != Some(udp) {
            self.at = Some(now);
        }
        if self.highest.is_some_and(|highest| id < highest) {
            self.at = Some(now);
        } else {
            self.highest = Some(id);
        }
    }
    /// A frame completed after the queue had given up on it: the wait was too short.
    pub fn mark(&mut self, now: Instant) {
        self.at = Some(now);
    }
    pub fn recent(&self, now: Instant) -> bool {
        self.at
            .is_some_and(|at| now.saturating_duration_since(at) < REORDER_MEMORY)
    }
    /// The link memory for a new stream epoch, whose shard ids start again.
    pub fn next_epoch(self) -> Self {
        Self {
            highest: None,
            ..self
        }
    }
}

/// What the receiver knows about a missing frame at the head of the video reorder queue.
/// The default is no evidence: the fixed late window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LossEvidence {
    /// streaming.early_loss is On.
    pub early_loss: bool,
    /// A later frame has arrived.
    pub newer_arrived: bool,
    /// Parity that has not arrived yet could still repair the missing frame.
    pub fec_can_complete: bool,
    /// Out-of-order arrival was seen recently on the link.
    pub reordered: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GapVerdict {
    Wait,
    /// The late window ran out.
    WindowExpired,
    /// A newer frame arrived and nothing can still complete the missing one.
    EarlyLoss,
}

/// The one rule both receivers use to give up on a missing video frame. `waited` is how
/// long the newer frames have been held, `window` is streaming.late_window.
pub fn gap_verdict(waited: Duration, window: Duration, evidence: LossEvidence) -> GapVerdict {
    if waited >= window {
        GapVerdict::WindowExpired
    } else if evidence.early_loss
        && evidence.newer_arrived
        && !evidence.fec_can_complete
        && !evidence.reordered
    {
        GapVerdict::EarlyLoss
    } else {
        GapVerdict::Wait
    }
}

/// How much longer an audio gap is held after recent reordering, past the early release.
pub const AUDIO_REORDER_GRACE: Duration = Duration::from_millis(10);

/// Evidence for the missing audio packets `missing`, for [`gap_verdict`]. A group's parity
/// leaves right after its last original, so once a packet of the following group has arrived
/// nothing can still repair the gap: it is given up at once, or [`AUDIO_REORDER_GRACE`] after
/// that packet when the link reordered recently. `held` is the held packets with their arrival.
pub fn audio_loss_evidence(
    missing: std::ops::Range<u64>,
    held: &[(u64, Instant)],
    now: Instant,
    early_loss: bool,
    reordered: bool,
) -> LossEvidence {
    let group = crate::fec_rs::AUDIO_GROUP;
    let next_group = (missing.end.saturating_sub(1) / group)
        .saturating_add(1)
        .saturating_mul(group);
    let since = held
        .iter()
        .find(|(id, _)| *id >= next_group)
        .map(|(_, at)| now.saturating_duration_since(*at));
    LossEvidence {
        early_loss,
        newer_arrived: since.is_some(),
        fec_can_complete: false,
        reordered: reordered && since.is_none_or(|waited| waited < AUDIO_REORDER_GRACE),
    }
}

pub struct DeliveryWindow {
    started: Instant,
    report: DeliveryReport,
    sequence: u64,
}
impl DeliveryWindow {
    pub fn new(now: Instant) -> Self {
        // Other control messages have a separate sequence in the lower half.
        Self {
            started: now,
            report: Default::default(),
            sequence: 1 << 63,
        }
    }
    pub fn received(&mut self, frame: &MediaFrame) {
        if matches!(
            frame.kind,
            MediaKind::Video | MediaKind::Audio | MediaKind::Parity
        ) {
            self.report.received_bytes = self
                .report
                .received_bytes
                .saturating_add(frame.payload.len() as u32);
        }
    }
    pub fn ordered_video(&mut self, bytes: usize, skipped: u64) {
        self.report.video_bytes = self.report.video_bytes.saturating_add(bytes as u32);
        self.report.skipped_frames = self
            .report
            .skipped_frames
            .saturating_add(skipped.try_into().unwrap_or(u32::MAX));
    }
    pub fn late_video(&mut self) {
        self.report.late_frames = self.report.late_frames.saturating_add(1);
    }
    pub fn take_due(&mut self, now: Instant) -> Option<DeliveryReport> {
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed < PERIOD {
            return None;
        }
        self.started = now;
        let mut report = std::mem::take(&mut self.report);
        report.interval_ms = elapsed.as_millis().try_into().unwrap_or(u32::MAX);
        if report.interval_ms > 3000 {
            return None;
        }
        Some(report)
    }
    pub fn sample(&mut self, now: Instant, udp: Option<&UdpMediaClient>) -> Option<DeliveryReport> {
        if now.saturating_duration_since(self.started) < PERIOD {
            return None;
        }
        let counts = udp.and_then(UdpMediaClient::take_delivery_counts);
        let mut report = self.take_due(now)?;
        if let Some((expected, received)) = counts {
            report.udp_expected = Some(expected);
            report.udp_received = Some(received);
        }
        Some(report)
    }

    pub fn send_report(
        &mut self,
        connection: &quinn::Connection,
        epoch: u64,
        report: DeliveryReport,
    ) -> Result<()> {
        self.send_control(connection, epoch, &report.encode())
    }

    /// One telemetry control message on this window's sequence.
    pub fn send_control(
        &mut self,
        connection: &quinn::Connection,
        epoch: u64,
        payload: &[u8],
    ) -> Result<()> {
        let mtu = connection.max_datagram_size().unwrap_or(0);
        // Telemetry never waits for room or evicts input already queued to send.
        let parts = fragment_epoch(
            MediaKind::Control,
            epoch,
            self.sequence,
            payload,
            mtu.min(1200),
        )?;
        self.sequence += 1;
        for part in parts {
            let send = connection.send_datagram_wait(part);
            let mut send = std::pin::pin!(send);
            if let std::task::Poll::Ready(result) = send
                .as_mut()
                .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
            {
                result?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_gap_is_released_at_the_next_group_and_waits_longer_after_reordering() {
        let now = Instant::now();
        let window = Duration::from_millis(25);
        let verdict = |held: &[(u64, Instant)], early_loss, reordered| {
            let missing = 1..held[0].0;
            let waited = now.saturating_duration_since(held[0].1);
            gap_verdict(
                waited,
                window,
                audio_loss_evidence(missing, held, now, early_loss, reordered),
            )
        };
        // Packet 1 lost; 2 and 3 of the same group are held: its parity may still come.
        let same_group = [(2, now), (3, now)];
        assert_eq!(verdict(&same_group, true, false), GapVerdict::Wait);
        // The first packet of the next group arrived: released at once.
        let next_group = [(2, now), (3, now), (4, now)];
        assert_eq!(verdict(&next_group, true, false), GapVerdict::EarlyLoss);
        // streaming.early_loss Off keeps the fixed hold.
        assert_eq!(verdict(&next_group, false, false), GapVerdict::Wait);
        // After reordering it waits about 10 ms past the next group's first packet.
        assert_eq!(verdict(&next_group, true, true), GapVerdict::Wait);
        let earlier = now - Duration::from_millis(11);
        let graced = [(2, earlier), (3, earlier), (4, earlier)];
        assert_eq!(verdict(&graced, true, true), GapVerdict::EarlyLoss);
        // A gap that ends a group needs a packet of the group after it.
        let missing = 2..4;
        let held = [(4, now)];
        assert!(audio_loss_evidence(missing.clone(), &held, now, true, false).newer_arrived);
        assert!(!audio_loss_evidence(0..3, &[(3, now)], now, true, false).newer_arrived);
    }

    #[test]
    fn gap_rule_gives_up_early_only_on_in_order_loss() {
        let window = Duration::from_millis(80);
        let short = Duration::from_millis(1);
        let loss = LossEvidence {
            early_loss: true,
            newer_arrived: true,
            ..Default::default()
        };
        assert_eq!(gap_verdict(short, window, loss), GapVerdict::EarlyLoss);
        for waits in [
            LossEvidence::default(),
            LossEvidence {
                early_loss: false,
                ..loss
            },
            LossEvidence {
                newer_arrived: false,
                ..loss
            },
            LossEvidence {
                fec_can_complete: true,
                ..loss
            },
            LossEvidence {
                reordered: true,
                ..loss
            },
        ] {
            assert_eq!(gap_verdict(short, window, waits), GapVerdict::Wait);
            assert_eq!(
                gap_verdict(window, window, waits),
                GapVerdict::WindowExpired
            );
        }
    }

    #[test]
    fn reorder_is_remembered_for_a_while_and_across_epochs() {
        let start = Instant::now();
        let mut seen = ReorderSeen::default();
        // A stream starts careful: its first shards may race on two transports.
        seen.arrived(0, true, start);
        assert!(seen.recent(start));
        let now = start + REORDER_MEMORY;
        for id in [1, 1, 3] {
            seen.arrived(id, true, now);
        }
        assert!(!seen.recent(now));
        seen.arrived(2, true, now);
        assert!(seen.recent(now + REORDER_MEMORY - Duration::from_millis(1)));
        assert!(!seen.recent(now + REORDER_MEMORY));
        let mut next = seen.next_epoch();
        next.arrived(0, true, now);
        assert!(next.recent(now));
        // In order, but the transport changed.
        let later = now + REORDER_MEMORY;
        next.arrived(1, true, later);
        assert!(!next.recent(later));
        next.arrived(2, false, later);
        assert!(next.recent(later));
        let mut late = ReorderSeen::default();
        late.mark(now);
        assert!(late.recent(now));
    }

    #[test]
    fn delivery_reports_round_trip_in_both_wire_sizes() {
        let quic = DeliveryReport {
            interval_ms: 1000,
            received_bytes: 100_000,
            video_bytes: 90_000,
            late_frames: 3,
            skipped_frames: 2,
            ..Default::default()
        };
        let udp = DeliveryReport {
            udp_expected: Some(1000),
            udp_received: Some(990),
            ..quic
        };
        assert_eq!(quic.encode().len(), 21);
        assert_eq!(udp.encode().len(), 29);
        assert_eq!(DeliveryReport::decode(&quic.encode()), Some(quic));
        assert_eq!(DeliveryReport::decode(&udp.encode()), Some(udp));
        assert_eq!(&udp.encode()[..21], &quic.encode());
        assert!(DeliveryReport::decode(&udp.encode()[..25]).is_none());
    }
}
