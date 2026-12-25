//! Hysteresis for the current screen attachment's video FEC.
use mss_transport::{DeliveryReport, quinn::ConnectionStats};
use std::time::{Duration, Instant};

pub(super) fn attachment_mode(
    caps: &crate::ClientCapabilities,
    host_default: bool,
    clock: crate::CaptureClockMode,
) -> (bool, bool) {
    let enabled = caps.fec.unwrap_or(host_default);
    let adaptive =
        enabled && caps.fec_adaptive == Some(true) && clock == crate::CaptureClockMode::Common;
    (enabled, adaptive)
}

/// Reed-Solomon video parity: the receiver asked for it and video goes out as access-unit
/// shards. Any other attachment keeps the XOR format exactly.
pub(super) fn reed_solomon(
    caps: &crate::ClientCapabilities,
    enabled: bool,
    clock: crate::CaptureClockMode,
) -> bool {
    enabled && caps.fec_rs == Some(true) && clock == crate::CaptureClockMode::Common
}

/// Audio parity for an attachment: None is none, Some(true) Reed-Solomon 4 + 2 and
/// Some(false) XOR 4 + 1. A receiver that sent `audio_fec` chose it, independent of video
/// FEC; an older one keeps XOR audio following video FEC.
pub(super) fn audio(caps: &crate::ClientCapabilities, video_enabled: bool) -> Option<bool> {
    match caps.audio_fec {
        Some(on) => on.then_some(true),
        None => video_enabled.then_some(false),
    }
}

pub(super) struct AdaptiveFec {
    width: usize,
    clean_ms: u32,
    clean_step_ms: u32,
    previous: Option<(u64, u64, Instant, ConnectionStats, bool)>,
}

impl Default for AdaptiveFec {
    fn default() -> Self {
        Self {
            width: 4,
            clean_ms: 0,
            clean_step_ms: 0,
            previous: None,
        }
    }
}

impl AdaptiveFec {
    pub(super) fn width(&self, keyframe: bool) -> usize {
        match (self.width, keyframe) {
            (0 | 8, true) => 4,
            (width, _) => width,
        }
    }

    pub(super) fn report(
        &mut self,
        epoch: u64,
        sequence: u64,
        now: Instant,
        report: DeliveryReport,
        quic: ConnectionStats,
        udp: bool,
    ) {
        if let Some((old_epoch, old_seq, at, _, _)) = &self.previous
            && (*old_epoch == epoch
                && (sequence <= *old_seq || now.duration_since(*at) < Duration::from_millis(250)))
        {
            return;
        }
        let previous = self.previous.replace((epoch, sequence, now, quic, udp));
        if previous.is_some_and(|(old_epoch, old_seq, at, _, was_udp)| {
            old_epoch != epoch
                || old_seq.checked_add(1) != Some(sequence)
                || now.duration_since(at) > Duration::from_secs(3)
                || was_udp != udp
        }) {
            self.clean_ms = 0;
            self.clean_step_ms = 0;
        }
        let counts = if udp {
            report
                .udp_counts()
                .map(|(expected, received)| (u64::from(expected), u64::from(expected - received)))
        } else {
            previous
                .filter(|(_, _, _, _, was_udp)| !was_udp)
                .map(|(_, _, _, last, _)| {
                    (
                        quic.path
                            .sent_packets
                            .saturating_sub(last.path.sent_packets),
                        quic.path
                            .lost_packets
                            .saturating_sub(last.path.lost_packets),
                    )
                })
        };
        let old = self.width;
        self.sample(report.interval_ms, counts);
        if old != self.width {
            mygs_library::log::line(
                "host",
                &format!(
                    "Adaptive video FEC group size changed from {old} to {}",
                    self.width
                ),
            );
        }
    }

    fn sample(&mut self, interval_ms: u32, counts: Option<(u64, u64)>) {
        let Some((sent, lost)) = counts.filter(|&(sent, _)| sent > 0) else {
            self.clean_ms = 0;
            self.clean_step_ms = 0;
            return;
        };
        if lost > 0 {
            self.clean_ms = 0;
            self.clean_step_ms = 0;
            let percent = 100.0 * lost as f64 / sent as f64;
            let target = if percent > 3.0 {
                2
            } else if percent >= 1.0 {
                4
            } else {
                8
            };
            self.width = if self.width == 0 {
                target
            } else {
                self.width.min(target)
            };
            return;
        }
        self.clean_ms = self.clean_ms.saturating_add(interval_ms);
        self.clean_step_ms = self.clean_step_ms.saturating_add(interval_ms);
        // At ten clean seconds the explicit no-parity threshold takes
        // precedence over the intermediate, five-second reduction.
        if self.clean_ms >= 10_000 {
            self.width = 0;
        } else if self.clean_step_ms >= 5000 {
            self.width = match self.width {
                2 => 4,
                4 => 8,
                width => width,
            };
            self.clean_step_ms = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_clients_keep_fixed_fec() {
        let mut caps = crate::ClientCapabilities {
            fec: Some(true),
            ..Default::default()
        };
        let common = crate::CaptureClockMode::Common;
        assert_eq!(attachment_mode(&caps, false, common), (true, false));
        caps.fec_adaptive = Some(true);
        assert_eq!(attachment_mode(&caps, false, common), (true, true));
        assert!(!reed_solomon(&caps, true, common));
        caps.fec_rs = Some(true);
        assert!(reed_solomon(&caps, true, common));
        assert!(!reed_solomon(&caps, true, crate::CaptureClockMode::Legacy));
        caps.fec = Some(false);
        assert_eq!(attachment_mode(&caps, true, common), (false, false));
        assert!(!reed_solomon(&caps, false, common));
    }

    #[test]
    fn audio_fec_follows_the_receiver_choice_and_older_receivers_keep_xor() {
        let mut caps = crate::ClientCapabilities::default();
        assert_eq!(audio(&caps, true), Some(false));
        assert_eq!(audio(&caps, false), None);
        caps.audio_fec = Some(true);
        // Stays on with video FEC off.
        assert_eq!(audio(&caps, false), Some(true));
        caps.audio_fec = Some(false);
        assert_eq!(audio(&caps, true), None);
    }

    #[test]
    fn loss_increases_protection_immediately_and_clean_reports_step_down() {
        let mut policy = AdaptiveFec::default();
        for _ in 0..10 {
            policy.sample(1000, Some((1000, 0)));
        }
        assert_eq!(policy.width(false), 0);
        assert_eq!(policy.width(true), 4);
        for (lost, width) in [(9, 8), (10, 4), (30, 4), (31, 2)] {
            policy.sample(1000, Some((1000, lost)));
            assert_eq!(policy.width(false), width);
        }
        for width in [4, 0] {
            for _ in 0..5 {
                policy.sample(1000, Some((1000, 0)));
            }
            assert_eq!(policy.width(false), width);
        }
    }
}
