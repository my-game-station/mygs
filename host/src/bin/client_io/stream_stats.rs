use mss_transport::StreamNetworkStats;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// The host said no UDP media hello reached it, so this stream's media stays on QUIC.
pub static UDP_BLOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The notice line for the stats overlay and the end summary; empty when UDP is not blocked.
pub fn udp_notice(blocked: bool) -> &'static str {
    if blocked {
        mss_transport::UDP_BLOCKED_TEXT
    } else {
        ""
    }
}

/// Recent frame times kept for the 1% low line.
const WINDOW: usize = 600;

pub struct PlaybackStats {
    last_frame: Option<Instant>,
    frame_ns: VecDeque<u64>,
    frames: u64,
    freezes: u64,
    last_freeze: Duration,
    sampled: Instant,
    sampled_frames: u64,
    cpu: Option<Duration>,
}

fn cpu_time() -> Option<Duration> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the pointer is a writable timespec owned by this call.
    (unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut time) } == 0)
        .then(|| Duration::new(time.tv_sec as u64, time.tv_nsec as u32))
}

impl PlaybackStats {
    pub fn new() -> Self {
        Self {
            last_frame: None,
            frame_ns: VecDeque::new(),
            frames: 0,
            freezes: 0,
            last_freeze: Duration::ZERO,
            sampled: Instant::now(),
            sampled_frames: 0,
            cpu: cpu_time(),
        }
    }

    pub fn presented(&mut self, now: Instant) {
        self.frames += 1;
        if let Some(last) = self.last_frame.replace(now) {
            let gap = now.saturating_duration_since(last);
            if self.frame_ns.len() == WINDOW {
                self.frame_ns.pop_front();
            }
            self.frame_ns
                .push_back(u64::try_from(gap.as_nanos()).unwrap_or(u64::MAX));
            if gap >= Duration::from_millis(250) {
                self.freezes += 1;
                self.last_freeze = gap;
            }
        }
    }

    pub fn gaps(&self, now: Instant) -> (u64, Duration) {
        let current = self
            .last_frame
            .map(|last| now.saturating_duration_since(last))
            .filter(|&gap| gap >= Duration::from_millis(250));
        (
            self.freezes + u64::from(current.is_some()),
            current.unwrap_or(self.last_freeze),
        )
    }

    pub fn stalled(&self, now: Instant) -> bool {
        self.last_frame
            .is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_millis(100))
    }

    pub fn reset_sample(&mut self, now: Instant) {
        self.sampled = now;
        self.sampled_frames = self.frames;
        self.cpu = cpu_time();
    }

    pub fn due(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.sampled) >= Duration::from_secs(1)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &mut self,
        now: Instant,
        picture: (u32, u32, u32),
        (codec, reason): (mss_media::VideoCodec, Option<&str>),
        decoder: Option<&str>,
        net: StreamNetworkStats,
        decode_ms: Option<f64>,
        renderer_drops: u64,
    ) -> String {
        let elapsed = now.saturating_duration_since(self.sampled).as_secs_f64();
        let fps = (elapsed > 0.0).then(|| (self.frames - self.sampled_frames) as f64 / elapsed);
        self.sampled = now;
        self.sampled_frames = self.frames;
        let cpu = cpu_time();
        let cpu_cores = self
            .cpu
            .zip(cpu)
            .filter(|_| elapsed > 0.0)
            .map(|(last, now)| now.saturating_sub(last).as_secs_f64() / elapsed);
        self.cpu = cpu;
        let (width, height, target_fps) = picture;
        let codec = match codec {
            mss_media::VideoCodec::H264 => "H264",
            mss_media::VideoCodec::Hevc => "HEVC",
            mss_media::VideoCodec::Av1 => "AV1",
        };
        let codec: String = reason.map_or_else(|| codec.into(), |r| format!("{codec} ({r})"));
        let codec = decoder.map_or_else(|| codec.clone(), |name| format!("{codec} ({name})"));
        let transport = if net.udp { "UDP" } else { "QUIC" };
        let (freezes, last_freeze) = self.gaps(now);
        let low = mss_player::one_percent_low(self.frame_ns.make_contiguous()).map_or_else(
            || "--".into(),
            |(fps, worst)| format!("{fps:.0} fps, worst {worst:.0} ms"),
        );
        format!(
            "{width}x{height}@{target_fps}  {codec}  {transport}\n\
             {:.1} Mbps received\n\
             Loss {} / {} total\n\
             FEC repairs {} / freezes {} ({} ms)\n\
             Dropped {} / late {}{}\n\
             {}Decode {} / present {}\n\
             1% low {}\n\
             Receiver CPU {}{}",
            net.bitrate_mbps,
            metric(net.loss_percent, 2, "%"),
            metric(net.total_loss_percent, 2, "%"),
            net.repaired_frames,
            freezes,
            last_freeze.as_millis(),
            net.dropped_frames + renderer_drops,
            net.late_frames,
            net.kernel_drops
                .map_or_else(String::new, |drops| format!(" / socket {drops}")),
            latency_line(&net),
            metric(decode_ms, 1, " ms"),
            metric(fps, 1, " fps"),
            low,
            metric(cpu_cores, 2, " cores"),
            net.loss_period_secs
                .map_or_else(String::new, |period| format!(
                    "\nLoss repeats every {period} s"
                )),
        )
    }
}

/// Totals for the line printed when a stream ends; the app keeps it as the session summary.
#[derive(Default)]
pub struct SessionSummary {
    decode_ms: (f64, u64),
    renderer_drops: u64,
    pub net: StreamNetworkStats,
}
impl SessionSummary {
    /// One sample a second: the decode mean of that second and the drop total so far.
    pub fn sample(&mut self, decode_ms: Option<f64>, renderer_drops: u64) {
        if let Some(ms) = decode_ms {
            self.decode_ms = (self.decode_ms.0 + ms, self.decode_ms.1 + 1);
        }
        self.renderer_drops = renderer_drops;
    }
    pub fn text(&self, freezes: u64, udp_blocked: bool) -> String {
        let net = &self.net;
        let decode = (self.decode_ms.1 != 0).then_some(self.decode_ms.0 / self.decode_ms.1 as f64);
        let mut parts = vec![
            format!("freezes {freezes}"),
            format!("dropped {}", net.dropped_frames + self.renderer_drops),
            format!("late {}", net.late_frames),
            format!("FEC repairs {}", net.repaired_frames),
        ];
        for (name, value, digits, unit) in [
            ("loss", net.total_loss_percent, 2, "%"),
            ("decode", decode, 1, " ms"),
            ("capture", net.capture_ms.map(f64::from), 1, " ms"),
            ("encode", net.host_ms, 1, " ms"),
            ("RTT", net.rtt_ms, 1, " ms"),
        ] {
            if value.is_some() {
                parts.push(format!("{name} {}", metric(value, digits, unit)));
            }
        }
        if udp_blocked {
            parts.push(udp_notice(true).into());
        }
        parts.join(", ")
    }
}

/// "Capture x  Encode y  RTT z ms\n" with only the known figures.
fn latency_line(net: &StreamNetworkStats) -> String {
    let parts: Vec<String> = [
        ("Capture", net.capture_ms.map(f64::from)),
        ("Encode", net.host_ms),
        ("RTT", net.rtt_ms),
    ]
    .into_iter()
    .filter_map(|(name, value)| value.map(|ms| format!("{name} {ms:.1}")))
    .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("{} ms\n", parts.join("  "))
    }
}

fn metric(value: Option<f64>, digits: usize, unit: &str) -> String {
    value.map_or_else(|| "--".into(), |n| format!("{n:.digits$}{unit}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_lists_the_totals_and_only_the_latency_parts_present() {
        let mut summary = SessionSummary::default();
        summary.sample(Some(3.0), 1);
        summary.sample(None, 2);
        summary.sample(Some(4.0), 2);
        summary.net = StreamNetworkStats {
            total_loss_percent: Some(0.25),
            repaired_frames: 7,
            dropped_frames: 3,
            late_frames: 4,
            capture_ms: Some(2.5),
            host_ms: Some(4.2),
            rtt_ms: Some(12.0),
            ..Default::default()
        };
        assert_eq!(
            summary.text(2, false),
            "freezes 2, dropped 5, late 4, FEC repairs 7, loss 0.25%, decode 3.5 ms, capture 2.5 ms, encode 4.2 ms, RTT 12.0 ms"
        );
        assert_eq!(
            SessionSummary::default().text(0, false),
            "freezes 0, dropped 0, late 0, FEC repairs 0"
        );
        assert_eq!(
            SessionSummary::default().text(0, true),
            "freezes 0, dropped 0, late 0, FEC repairs 0, UDP media port blocked, using the slower path"
        );
        assert_eq!(udp_notice(false), "");
    }

    #[test]
    fn matrix_and_overlay_count_a_stall_only_once() {
        let now = Instant::now();
        let mut stats = PlaybackStats::new();
        assert_eq!(stats.gaps(now), (0, Duration::ZERO));
        stats.presented(now);
        assert_eq!(stats.gaps(now + Duration::from_millis(249)).0, 0);
        assert_eq!(stats.gaps(now + Duration::from_millis(250)).0, 1);
        stats.presented(now + Duration::from_millis(500));
        assert_eq!(stats.gaps(now + Duration::from_millis(501)).0, 1);
        assert_eq!(stats.gaps(now + Duration::from_millis(750)).0, 2);
    }

    #[test]
    fn overlay_reports_freezes_and_recent_present_rate() {
        let mut stats = PlaybackStats::new();
        let at = stats.sampled;
        stats.presented(at + Duration::from_millis(15));
        stats.presented(at + Duration::from_millis(35));
        stats.presented(at + Duration::from_millis(335));
        let text = stats.text(
            at + Duration::from_millis(500),
            (1920, 1080, 60),
            (mss_media::VideoCodec::H264, None),
            Some("vah264dec"),
            StreamNetworkStats {
                kernel_drops: Some(9),
                ..Default::default()
            },
            Some(3.5),
            2,
        );
        assert!(text.contains("late 0 / socket 9\n"));
        assert!(text.contains("1920x1080@60  H264 (vah264dec)  QUIC"));
        assert!(text.contains("freezes 1 (300 ms)"));
        assert!(text.contains("Decode 3.5 ms / present 6.0 fps"));
        assert!(text.contains("1% low --"));
        assert!(!text.contains("Capture") && !text.contains("Encode") && !text.contains("RTT"));
        let timed = stats.text(
            at + Duration::from_millis(900),
            (1920, 1080, 60),
            (mss_media::VideoCodec::H264, None),
            None,
            StreamNetworkStats {
                host_ms: Some(4.2),
                rtt_ms: Some(12.0),
                ..Default::default()
            },
            Some(3.5),
            0,
        );
        assert!(timed.contains("Encode 4.2  RTT 12.0 ms\nDecode 3.5 ms"));
        assert!(!text.contains("repeats"));
        let net = StreamNetworkStats {
            loss_period_secs: Some(304),
            ..Default::default()
        };
        let text = stats.text(
            at,
            (1, 1, 60),
            (mss_media::VideoCodec::H264, None),
            None,
            net,
            None,
            0,
        );
        assert!(text.ends_with("\nLoss repeats every 304 s"));
    }

    #[test]
    fn overlay_latency_line_lists_only_available_figures() {
        let mut net = StreamNetworkStats {
            capture_ms: Some(2.5),
            host_ms: Some(4.2),
            rtt_ms: Some(12.0),
            ..Default::default()
        };
        assert_eq!(latency_line(&net), "Capture 2.5  Encode 4.2  RTT 12.0 ms\n");
        net.host_ms = None;
        assert_eq!(latency_line(&net), "Capture 2.5  RTT 12.0 ms\n");
        net.rtt_ms = None;
        assert_eq!(latency_line(&net), "Capture 2.5 ms\n");
        assert_eq!(latency_line(&StreamNetworkStats::default()), "");
    }

    #[test]
    fn overlay_shows_the_one_percent_low_once_enough_frames_arrived() {
        let mut stats = PlaybackStats::new();
        let at = stats.sampled;
        let mut t = 0;
        stats.presented(at);
        for i in 0..100u64 {
            t += if i >= 98 { 50 } else { 16 };
            stats.presented(at + Duration::from_millis(t));
        }
        let text = stats.text(
            at + Duration::from_secs(2),
            (1920, 1080, 60),
            (mss_media::VideoCodec::H264, None),
            None,
            StreamNetworkStats::default(),
            None,
            0,
        );
        assert!(text.contains("1% low 20 fps, worst 50 ms"), "{text}");
    }
}
