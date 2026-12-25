//! Receiver-side media counters shared by the native players.
use crate::{DeliveryReport, media_udp::SequenceWindow};

const QUIC_SEQUENCE_MAGIC: &[u8; 4] = b"MGSQ";
pub const QUIC_SEQUENCE_HEADER: usize = 8;

pub fn sequence_quic_media(sequence: u32, datagram: &[u8]) -> bytes::Bytes {
    let mut out = Vec::with_capacity(QUIC_SEQUENCE_HEADER + datagram.len());
    out.extend_from_slice(QUIC_SEQUENCE_MAGIC);
    out.extend_from_slice(&sequence.to_be_bytes());
    out.extend_from_slice(datagram);
    out.into()
}

#[derive(Default)]
pub struct QuicMediaSequence {
    window: SequenceWindow,
    started: bool,
}

impl QuicMediaSequence {
    pub fn receive<'a>(&mut self, datagram: &'a [u8]) -> &'a [u8] {
        if let Some(header) = datagram.get(..QUIC_SEQUENCE_HEADER)
            && header.starts_with(QUIC_SEQUENCE_MAGIC)
        {
            self.started = true;
            self.window
                .record(u32::from_be_bytes(header[4..].try_into().unwrap()));
            &datagram[QUIC_SEQUENCE_HEADER..]
        } else {
            datagram
        }
    }

    pub fn take(&mut self) -> Option<(u32, u32)> {
        self.started.then(|| self.window.take()).flatten()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StreamNetworkStats {
    pub udp: bool,
    pub bitrate_mbps: f64,
    pub loss_percent: Option<f64>,
    pub total_loss_percent: Option<f64>,
    pub repaired_frames: u64,
    pub dropped_frames: u64,
    pub late_frames: u64,
    /// Datagrams the receiver's kernel dropped on a full socket queue, apart from network
    /// loss. Absent where the socket cannot report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_drops: Option<u64>,
    /// Mean game present to encoder input time over the interval, when measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_ms: Option<f32>,
    /// Mean host time from the encoder input to the encoded frame, over the interval. Absent
    /// when the host sent no stamps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_ms: Option<f64>,
    /// The connection's round trip time, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_ms: Option<f64>,
    /// Seconds between loss bursts that keep recurring at a fixed period, such as Wi-Fi scans.
    pub loss_period_secs: Option<u64>,
}

#[derive(Default)]
pub struct StreamStats {
    latest: StreamNetworkStats,
    udp_totals: (u64, u64),
    quic_totals: (u64, u64),
    bursts: crate::BurstPeriod,
}

impl StreamStats {
    pub fn record(
        &mut self,
        report: DeliveryReport,
        udp: bool,
        udp_totals: Option<(u64, u64)>,
        quic_counts: Option<(u32, u32)>,
        repaired_frames: u64,
    ) -> StreamNetworkStats {
        let valid = |&(expected, received): &(u32, u32)| expected != 0 && received <= expected;
        let quic_counts = quic_counts.filter(valid);
        if let Some((expected, received)) = quic_counts {
            self.quic_totals.0 += u64::from(expected);
            self.quic_totals.1 += u64::from(received);
        }
        if let Some(totals) = udp_totals {
            self.udp_totals = totals;
        }
        self.latest.udp = udp;
        self.latest.bitrate_mbps =
            f64::from(report.received_bytes) * 0.008 / f64::from(report.interval_ms.max(1));
        let counts = if udp {
            report.udp_counts().filter(valid)
        } else {
            quic_counts
        };
        self.latest.loss_percent =
            counts.map(|(expected, received)| loss_percent(expected.into(), received.into()));
        let expected = self.udp_totals.0 + self.quic_totals.0;
        let received = self.udp_totals.1 + self.quic_totals.1;
        self.latest.total_loss_percent = (expected != 0).then(|| loss_percent(expected, received));
        self.latest.repaired_frames = repaired_frames;
        self.latest.dropped_frames += u64::from(report.skipped_frames);
        self.latest.late_frames += u64::from(report.late_frames);
        self.latest.loss_period_secs = self
            .bursts
            .observe(report.interval_ms, self.latest.loss_percent);
        self.latest
    }
}

fn loss_percent(expected: u64, received: u64) -> f64 {
    100.0 * (expected - received) as f64 / expected as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_maps_rate_loss_and_lifetime_frame_counters() {
        let mut collector = StreamStats::default();
        let udp = collector.record(
            DeliveryReport {
                interval_ms: 1000,
                received_bytes: 2_500_000,
                udp_expected: Some(200),
                udp_received: Some(198),
                skipped_frames: 3,
                late_frames: 7,
                ..Default::default()
            },
            true,
            Some((300, 294)),
            None,
            4,
        );
        assert!(udp.udp);
        assert_eq!(udp.bitrate_mbps, 20.0);
        assert_eq!(udp.loss_percent, Some(1.0));
        assert_eq!(udp.total_loss_percent, Some(2.0));
        assert_eq!(
            (udp.repaired_frames, udp.dropped_frames, udp.late_frames),
            (4, 3, 7)
        );
        let quic = collector.record(
            DeliveryReport {
                interval_ms: 1000,
                ..Default::default()
            },
            false,
            None,
            Some((100, 99)),
            6,
        );
        assert!(!quic.udp);
        assert_eq!(quic.total_loss_percent, Some(1.75));
        assert_eq!(
            (quic.repaired_frames, quic.dropped_frames, quic.late_frames),
            (6, 3, 7)
        );
    }

    #[test]
    fn kernel_drops_serialise_only_when_known() {
        let without = StreamNetworkStats::default();
        let json = serde_json::to_value(without).unwrap();
        assert!(json.get("kernel_drops").is_none());
        assert_eq!(
            serde_json::from_value::<StreamNetworkStats>(json).unwrap(),
            without
        );
        let with = StreamNetworkStats {
            kernel_drops: Some(12),
            ..Default::default()
        };
        let json = serde_json::to_value(with).unwrap();
        assert_eq!(json["kernel_drops"], 12);
        assert_eq!(
            serde_json::from_value::<StreamNetworkStats>(json).unwrap(),
            with
        );
    }

    #[test]
    fn latency_fields_are_optional_in_stats_json() {
        let old = serde_json::json!({"udp":true,"bitrate_mbps":1.0,"loss_percent":null,
            "total_loss_percent":null,"repaired_frames":0,"dropped_frames":0,"late_frames":0});
        let parsed: StreamNetworkStats = serde_json::from_value(old).unwrap();
        assert_eq!(
            (parsed.capture_ms, parsed.host_ms, parsed.rtt_ms),
            (None, None, None)
        );
        let json = serde_json::to_value(parsed).unwrap();
        for key in ["capture_ms", "host_ms", "rtt_ms"] {
            assert!(json.get(key).is_none());
        }
        let with = StreamNetworkStats {
            capture_ms: Some(2.5),
            host_ms: Some(4.5),
            rtt_ms: Some(12.0),
            ..Default::default()
        };
        let json = serde_json::to_value(with).unwrap();
        assert_eq!(
            (
                json["capture_ms"].as_f64(),
                json["host_ms"].as_f64(),
                json["rtt_ms"].as_f64()
            ),
            (Some(2.5), Some(4.5), Some(12.0))
        );
        assert_eq!(
            serde_json::from_value::<StreamNetworkStats>(json).unwrap(),
            with
        );
    }

    #[test]
    fn quic_sequence_counts_missing_and_reordered_datagrams() {
        let mut receiver = QuicMediaSequence::default();
        assert_eq!(receiver.receive(b"MGS3"), b"MGS3");
        assert_eq!(receiver.take(), None);
        for id in [0, 3, 2, 2] {
            assert_eq!(receiver.receive(&sequence_quic_media(id, b"MGS3")), b"MGS3");
        }
        assert_eq!(receiver.take(), Some((4, 3)));
    }

    #[test]
    fn loss_bursts_every_300_seconds_are_flagged() {
        let mut collector = StreamStats::default();
        let mut last = None;
        for second in 0..1000u32 {
            let received = if second % 300 == 50 { 190 } else { 200 };
            last = collector
                .record(
                    DeliveryReport {
                        interval_ms: 1000,
                        udp_expected: Some(200),
                        udp_received: Some(received),
                        ..Default::default()
                    },
                    true,
                    None,
                    None,
                    0,
                )
                .loss_period_secs;
        }
        assert_eq!(last, Some(300));
    }
}
