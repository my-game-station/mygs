//! Encoder rate control. Single-screen Automatic retains its existing controller; shared
//! sessions estimate each route separately before proposing one encoder target.
use super::*;

const SAMPLE_PERIOD: Duration = Duration::from_secs(1);
const MAX_VIDEO_KBPS: u32 = 360_000;
pub(super) const RAISE_DIVISOR: u32 = 10;
const RTT_WINDOW: usize = 30;
/// A cut this many samples after a raise means the raise overshot the link.
const BOUNCE_WINDOW: u32 = 10;
/// Samples without a cut that forget earlier bounces.
const BOUNCE_MEMORY: u32 = 30;
/// Samples after a cut before another: a link pause of a few seconds costs one cut, not a chain.
const CUT_SETTLE: u32 = 4;

/// The most the picture can use: 0.16 bits per pixel-second, a fifth more for HDR (79.6 Mbit/s
/// at 4K60). A link that cannot carry it is capped by the device's Maximum bitrate
/// (`streaming.max_bitrate`) or the host's (`hosting.max_bitrate`), not here: only the owner's
/// TV is known to pause above 50 Mbit/s. A manual bitrate is not bound by this.
pub(super) fn ceiling_kbps(width: u32, height: u32, fps: u32, hdr: bool) -> u32 {
    let kbps = u64::from(width) * u64::from(height) * u64::from(fps) * 16 / 100_000;
    (kbps * if hdr { 12 } else { 10 } / 10).clamp(5000, u64::from(MAX_VIDEO_KBPS)) as u32
}

/// Automatic's maximum for one attachment: the picture's ceiling within what the encoder
/// takes (`encoder_max`), never under the rate it starts at or the host's default rate.
/// `limit` sits over all of it: the lower of `hosting.max_bitrate` and the device's
/// `streaming.max_bitrate` (`StreamLimits::attach`).
pub(super) fn adaptive_max_kbps(
    video: &VideoConfig,
    encoder_max: u32,
    default_kbps: u32,
    limit: Option<u32>,
) -> u32 {
    encoder_max
        .min(ceiling_kbps(
            video.width,
            video.height,
            video.fps,
            video.hdr,
        ))
        .max(video.bitrate_kbps)
        .max(default_kbps.min(encoder_max))
        .min(limit.unwrap_or(u32::MAX))
}

/// Where Automatic starts on a route with no remembered rate: three quarters of the ceiling,
/// so 4K starts high and 720p low. The adaptive controller corrects it as before.
pub(crate) fn starting_kbps(width: u32, height: u32, fps: u32, hdr: bool) -> u32 {
    ceiling_kbps(width, height, fps, hdr) / 4 * 3
}

/// Automatic's rate after a live size or rate change: where a new stream of that size starts,
/// within the owner's and the device's limit.
pub(super) fn restart_kbps(video: &VideoConfig, limit: Option<u32>) -> u32 {
    starting_kbps(video.width, video.height, video.fps, video.hdr).min(limit.unwrap_or(u32::MAX))
}

/// The picture's ceiling is sized for a network; the host's own screen over loopback
/// (the self-stream) has none, so it gets this many times as much.
const LOOPBACK_HEADROOM: u32 = 4;

/// The fixed rate of a self-stream on Automatic: no link to adapt to, so no steps up or down,
/// and every size it takes starts here. Within the owner's `hosting.max_bitrate` (`limit`).
// shortcut: assumes every encoder takes MAX_VIDEO_KBPS (NVENC, VA-API and x264 take 2 Gbit/s);
// pass `mss_capture::live_bitrate_limit` in if an encoder with a lower range appears.
pub fn loopback_kbps(video: &VideoConfig, limit: Option<u32>) -> u32 {
    ceiling_kbps(video.width, video.height, video.fps, video.hdr)
        .saturating_mul(LOOPBACK_HEADROOM)
        .min(MAX_VIDEO_KBPS)
        .min(limit.unwrap_or(u32::MAX))
}

/// Input and control traffic beside the media, as Automatic reserves it.
const CONTROL_KBPS: u32 = 256;

fn audio_kbps(audio: mss_audio::AudioCodec) -> u32 {
    match audio {
        mss_audio::AudioCodec::RawPcm => 1536,
        mss_audio::AudioCodec::Opus => mss_audio::DEFAULT_BITRATE as u32 / 1000,
        bitstream => bitstream.bitstream_bitrate().unwrap_or_default() / 1000,
    }
}

/// The encoder's share of a manual rate read as the wire total (`streaming.bitrate_meaning`
/// Total): a tenth for packet overhead, input, audio with its parity (`fec_policy::audio`),
/// then video parity of one shard per `width` originals (0 is none).
pub(super) fn video_budget_kbps(
    total: u32,
    audio: mss_audio::AudioCodec,
    audio_parity: Option<bool>,
    width: usize,
) -> u32 {
    let audio = audio_kbps(audio)
        * match audio_parity {
            Some(true) => 6,
            Some(false) => 5,
            None => 4,
        }
        / 4;
    let payload = (u64::from(total) * 9 / 10).saturating_sub(u64::from(audio + CONTROL_KBPS));
    let width = width as u64;
    let video = if width == 0 {
        payload
    } else {
        payload * width / (width + 1)
    };
    video.clamp(1000, u64::from(total.max(1000))) as u32
}

/// The encoder's first rate for a manual choice: unchanged in Video mode (today's meaning),
/// its budget in Total mode. Adaptive FEC starts at the fixed width, one parity per four.
pub(super) fn manual_start_kbps(
    chosen: u32,
    total: bool,
    audio: mss_audio::AudioCodec,
    audio_parity: Option<bool>,
    fec: bool,
) -> u32 {
    if total {
        video_budget_kbps(chosen, audio, audio_parity, if fec { 4 } else { 0 })
    } else {
        chosen
    }
}

/// Accepted only from the authenticated, current screen attachment. Keep a
/// single latest report and its sequence watermark across consumption.
#[derive(Clone, Default)]
pub(super) struct Feedback {
    state: Arc<std::sync::Mutex<FeedbackState>>,
    route: Option<crate::route_bitrate::Route>,
}
#[derive(Default)]
struct FeedbackState {
    latest: Option<(Instant, DeliveryReport)>,
    route_tag: Option<(u64, Instant, u64)>,
    watermark: Option<(u64, Instant)>,
}
impl Feedback {
    pub(super) fn new(route: Option<crate::route_bitrate::Route>) -> Self {
        let route_tag = route.as_ref().map(|r| (0, Instant::now(), r.initial_tag()));
        Self {
            state: Arc::new(std::sync::Mutex::new(FeedbackState {
                route_tag,
                ..Default::default()
            })),
            route,
        }
    }
    fn fresh_tag(&self, now: Instant) -> Option<u64> {
        let (_, at, tag) = self.state.lock().ok()?.route_tag?;
        (now.saturating_duration_since(at) < crate::route_path::RECHECK * 2).then_some(tag)
    }
    pub(super) fn accept(&self, frame: &MediaFrame, epoch: u64, screen: bool, now: Instant) {
        if !screen || frame.kind != MediaKind::Control || frame.epoch != epoch {
            return;
        }
        if self.route.is_some()
            && let Some(tag) = crate::route_path::control_tag(&frame.payload)
        {
            let mut state = self.state.lock().unwrap();
            if state.route_tag.is_none_or(|(seq, at, _)| {
                frame.frame_id > seq && now.saturating_duration_since(at) >= Duration::from_secs(1)
            }) {
                state.route_tag = Some((frame.frame_id, now, tag));
            }
            return;
        }
        let Some(report) = DeliveryReport::decode(&frame.payload) else {
            return;
        };
        let sequence = frame.frame_id;
        let mut state = self.state.lock().unwrap();
        if state.watermark.is_some_and(|(seq, at)| {
            sequence <= seq || now.saturating_duration_since(at) < Duration::from_millis(250)
        }) {
            return;
        }
        state.watermark = Some((sequence, now));
        state.latest = Some((now, report));
    }
    #[cfg(test)]
    fn take(&self, now: Instant) -> Option<DeliveryReport> {
        self.take_timed(now).map(|(_, report)| report)
    }
    fn take_timed(&self, now: Instant) -> Option<(Instant, DeliveryReport)> {
        let (at, report) = self.state.lock().unwrap().latest.take()?;
        (now.saturating_duration_since(at) < SAMPLE_PERIOD * 2).then_some((at, report))
    }
}
#[derive(Default)]
struct Observation {
    sent: u64,
    lost: u64,
    report: Option<DeliveryReport>,
    rtt: Duration,
    /// Everything this host put on the wire in the sample, parity and audio included.
    offered_kbps: u64,
}

impl Observation {
    fn quic(
        previous: quinn::ConnectionStats,
        current: quinn::ConnectionStats,
        report: Option<DeliveryReport>,
        elapsed_ms: u64,
    ) -> Self {
        Self {
            sent: current
                .path
                .sent_packets
                .saturating_sub(previous.path.sent_packets),
            lost: current
                .path
                .lost_packets
                .saturating_sub(previous.path.lost_packets),
            report,
            rtt: current.path.rtt,
            offered_kbps: current.udp_tx.bytes.saturating_sub(previous.udp_tx.bytes) * 8
                / elapsed_ms,
        }
    }

    fn udp(
        stats: UdpMediaStats,
        report: Option<DeliveryReport>,
        rtt: Duration,
        elapsed_ms: u64,
    ) -> Self {
        let (expected, received) = report
            .and_then(DeliveryReport::udp_counts)
            .unwrap_or_default();
        Self {
            sent: u64::from(expected),
            lost: u64::from(expected.saturating_sub(received)),
            report,
            rtt,
            offered_kbps: stats.bytes * 8 / elapsed_ms,
        }
    }

    fn healthy_delivery(&self, target: u32) -> Option<u32> {
        let report = self.report?;
        if self.lost != 0 || report.late_frames != 0 || report.skipped_frames != 0 {
            return None;
        }
        let delivered = (u64::from(report.video_bytes) * 8 / u64::from(report.interval_ms))
            .min(u64::from(target)) as u32;
        (self.sent >= 32 && delivered >= 1000 && u64::from(delivered) * 10 >= u64::from(target) * 7)
            .then_some(delivered)
    }
}

struct VideoRate {
    kbps: u32,
    start: u32,
    before_cut: Option<u32>,
    floor: u32,
    maximum: u32,
    healthy: u8,
    // Reserve wire capacity for input, audio (including its framing) and parity.
    audio_kbps: u32,
    fec: bool,
    // The lifetime minimum RTT is one lucky sample; a recent minimum follows the path.
    rtts: std::collections::VecDeque<Duration>,
    delayed: u8,
    // Hysteresis: samples since the last raise (None once a cut follows it) and since the
    // last cut, and how many raises in a row were cut again soon after.
    since_raise: Option<u32>,
    since_cut: u32,
    bounces: u8,
}
impl VideoRate {
    fn new(initial: u32, maximum: u32, audio: mss_audio::AudioCodec, fec: bool) -> Self {
        let audio_kbps = audio_kbps(audio);
        Self {
            kbps: initial,
            start: initial,
            before_cut: None,
            floor: initial.min(1000),
            maximum: maximum.min(MAX_VIDEO_KBPS),
            healthy: 0,
            audio_kbps,
            fec,
            rtts: Default::default(),
            delayed: 0,
            since_raise: None,
            since_cut: BOUNCE_MEMORY,
            bounces: 0,
        }
    }

    fn resume_at(&mut self, kbps: u32) {
        self.kbps = kbps;
        self.start = kbps;
        self.before_cut = None;
        self.healthy = 0;
        self.rtts.clear();
        self.delayed = 0;
        self.since_raise = None;
        self.since_cut = BOUNCE_MEMORY;
        self.bounces = 0;
    }

    /// Call once per sample: it advances the RTT baseline. Loss and missed
    /// frames count at once, extra delay only when two samples in a row show it.
    fn congested(&mut self, obs: &Observation) -> bool {
        if self.rtts.len() == RTT_WINDOW {
            self.rtts.pop_front();
        }
        self.rtts.push_back(obs.rtt);
        let base = self.rtts.iter().min().copied().unwrap_or_default();
        let delayed = obs.rtt.saturating_sub(base) > Duration::from_millis(20).max(base / 2);
        self.delayed = if delayed {
            self.delayed.saturating_add(1)
        } else {
            0
        };
        obs.sent >= 32
            && obs.report.is_some_and(|report| {
                report.late_frames.saturating_add(report.skipped_frames) >= 2
                    || obs.lost.saturating_mul(100) >= obs.sent
                    || self.delayed >= 2
            })
    }
    #[cfg(test)]
    fn update(&mut self, obs: Observation) -> Option<u32> {
        let congested = self.congested(&obs);
        self.decide(obs, congested)
    }
    /// Decide, then tell the encoder. A refused change leaves the rate as it was.
    fn step(
        &mut self,
        obs: Observation,
        congested: bool,
        apply: &mut impl FnMut(u32) -> Result<()>,
    ) -> Result<Option<u32>> {
        let before = (self.kbps, self.before_cut, self.since_cut);
        let next = self.decide(obs, congested);
        if let Some(kbps) = next
            && let Err(error) = apply(kbps)
        {
            (self.kbps, self.before_cut, self.since_cut) = before;
            return Err(error);
        }
        Ok(next)
    }
    fn decide(&mut self, obs: Observation, congested: bool) -> Option<u32> {
        self.since_raise = self.since_raise.map(|n| n.saturating_add(1));
        self.since_cut = self.since_cut.saturating_add(1);
        if self.since_cut >= BOUNCE_MEMORY {
            self.bounces = 0;
        }
        let Some(report) = obs.report else {
            self.healthy = 0;
            return None;
        };
        let kbps = |bytes: u32| u64::from(bytes) * 8 / u64::from(report.interval_ms);
        let limited = kbps(report.video_bytes) * 10 < u64::from(self.kbps) * 7;
        let next = if congested {
            self.healthy = 0;
            // A raise since the last cut overshot: that cut is due at once.
            if self.since_cut < CUT_SETTLE && self.since_raise.is_none() {
                return None;
            }
            // A static picture says nothing about the video rate. The receiver
            // also gets little video when the path drops or queues it, so the
            // host must have offered little too.
            if limited && obs.offered_kbps * 10 < u64::from(self.kbps) * 7 {
                return None;
            }
            let payload_kbps =
                kbps(report.received_bytes).saturating_mul(90) / if self.fec { 125 } else { 100 };
            // Allow space for input/control traffic and the selected audio mode.
            let available = payload_kbps.saturating_sub(u64::from(self.audio_kbps + 256));
            available
                .min(u64::from(self.kbps * 3 / 4))
                .max(u64::from(self.kbps / 2)) as u32
        } else {
            let recovering = self.kbps < self.start.max(self.before_cut.unwrap_or(0));
            // A quiet picture can recover to a known target. Probing needs demand.
            if !recovering && (limited || obs.sent < 32) {
                self.healthy = 0;
                return None;
            }
            self.healthy += 1;
            // The second bounce in a row doubles the wait to recover, up to 16 samples.
            let hold = 2u8 << self.bounces.saturating_sub(1).min(3);
            let required_samples = if recovering { hold } else { 3 };
            if self.healthy < required_samples {
                return None;
            }
            self.healthy = 0;
            let increase = self.kbps + (self.kbps / RAISE_DIVISOR).max(500);
            if let Some(target) = self.before_cut.filter(|_| recovering) {
                // Climb back the way the cuts came down; finish once within 5%.
                let next = (self.kbps / 3 * 4).max(self.kbps + 500);
                if u64::from(next) * 20 >= u64::from(target) * 19 {
                    target
                } else {
                    next
                }
            } else if recovering {
                increase.min(self.start)
            } else {
                increase
            }
        };
        let next = next.clamp(self.floor, self.maximum);
        if next == self.kbps {
            return None;
        }
        if congested {
            self.before_cut = Some(self.before_cut.unwrap_or(self.kbps).max(self.kbps));
            if self.since_raise.take().is_some_and(|n| n <= BOUNCE_WINDOW) {
                self.bounces = self.bounces.saturating_add(1);
            }
            self.since_cut = 0;
        } else {
            self.since_raise = Some(0);
            if self.before_cut == Some(next) {
                self.before_cut = None;
            }
        }
        self.kbps = next;
        Some(next)
    }
}

#[derive(Clone)]
pub(super) struct Lane {
    pub route: MediaRoute,
    pub feedback: Feedback,
    pub audio_kbps: u32,
    pub fec_enabled: bool,
}

impl Lane {
    fn id(&self) -> usize {
        self.route.peer().stable_id()
    }

    fn width(&self) -> usize {
        self.route
            .fec_width(false)
            .unwrap_or(usize::from(self.fec_enabled) * 4)
    }

    fn video_budget(&self, wire: u64) -> u32 {
        let payload = (wire * 9 / 10).saturating_sub(u64::from(self.audio_kbps + CONTROL_KBPS));
        let width = self.width() as u64;
        let kbps = if width == 0 {
            payload
        } else {
            payload * width / (width + 1)
        };
        kbps.min(u64::from(MAX_VIDEO_KBPS)) as u32
    }

    fn probe_budget(&self, video: u32) -> u32 {
        let width = self.width() as u32;
        let parity = if width == 0 { 0 } else { video.div_ceil(width) };
        ((video + parity + self.audio_kbps + CONTROL_KBPS) * 10).div_ceil(9)
    }
}

pub(super) fn lane_audio_kbps(
    codec: mss_audio::AudioCodec,
    layout: mss_audio::AudioLayout,
    plan: crate::AudioPlan,
    parity: Option<bool>,
) -> u32 {
    if plan.off {
        return 0;
    }
    let payload = match codec {
        mss_audio::AudioCodec::Opus if plan.high_quality => {
            layout.high_quality_bitrate() as u32 / 1000
        }
        mss_audio::AudioCodec::Opus => layout.bitrate() as u32 / 1000,
        mss_audio::AudioCodec::RawPcm => (layout.frame_bytes() * 8 / 5) as u32,
        other => audio_kbps(other),
    };
    payload
        * match parity {
            Some(true) => 6,
            Some(false) => 5,
            None => 4,
        }
        / 4
}

#[derive(Default)]
struct Sampler {
    previous: Option<(quinn::ConnectionStats, Option<UdpMediaStats>, Instant)>,
    estimate: Option<(Instant, u32)>,
    healthy: u8,
    probe: Option<JoinHandle<Option<u32>>>,
}

impl Drop for Sampler {
    fn drop(&mut self) {
        if let Some(probe) = &self.probe {
            probe.abort();
        }
    }
}

impl Sampler {
    fn sample(&mut self, lane: &Lane, now: Instant) -> Option<(Observation, Option<Instant>)> {
        let current = lane.route.peer().stats();
        let udp = lane.route.udp_stats();
        let (last_quic, last_udp, sampled) = self.previous.replace((current, udp, now))?;
        let elapsed_ms = (now.saturating_duration_since(sampled).as_millis() as u64).max(1);
        let (at, report) = lane.feedback.take_timed(now).unzip();
        let obs = match (last_udp, udp) {
            (Some(last), Some(current_udp)) => Observation::udp(
                UdpMediaStats {
                    datagrams: current_udp.datagrams.saturating_sub(last.datagrams),
                    bytes: current_udp.bytes.saturating_sub(last.bytes),
                    dropped: current_udp.dropped.saturating_sub(last.dropped),
                },
                report,
                current.path.rtt,
                elapsed_ms,
            ),
            (None, None) => Observation::quic(last_quic, current, report, elapsed_ms),
            // Measurements within a transport switch mix both routes.
            _ => return None,
        };
        Some((obs, at))
    }

    async fn estimate(
        &mut self,
        lane: &Lane,
        obs: &Observation,
        reported: Option<Instant>,
        target: u32,
        cap: u32,
        suspended: bool,
    ) {
        let (Some(at), Some(report)) = (reported, obs.report) else {
            return;
        };
        if suspended {
            if self.probe.as_ref().is_some_and(|probe| probe.is_finished()) {
                let wire = self.probe.take().unwrap().await.ok().flatten();
                self.estimate = Some((
                    at,
                    wire.map_or(0, |wire| lane.video_budget(u64::from(wire))),
                ));
            }
            return;
        }
        if let Some(probe) = self.probe.take() {
            probe.abort();
        }
        let kbps = |bytes: u32| u64::from(bytes) * 8 / u64::from(report.interval_ms);
        let delivered = kbps(report.video_bytes);
        let pressured = report.skipped_frames.saturating_add(report.late_frames) >= 2
            || (obs.sent >= 32 && obs.lost.saturating_mul(100) >= obs.sent)
            || (obs.offered_kbps >= u64::from(target) && delivered * 10 < u64::from(target) * 7);
        let previous = self.estimate.map_or(target, |(_, kbps)| kbps);
        let estimate = if pressured {
            self.healthy = 0;
            lane.video_budget(kbps(report.received_bytes)).min(target)
        } else if delivered * 10 >= u64::from(target) * 7 {
            self.healthy = self.healthy.saturating_add(1);
            if self.healthy >= 3 {
                self.healthy = 0;
                previous.max(target + (target / RAISE_DIVISOR).max(500))
            } else {
                previous.max(target)
            }
        } else {
            // A quiet picture does not measure available bandwidth.
            previous
        };
        self.estimate = Some((at, estimate.min(cap)));
    }

    fn probe(&mut self, lane: &Lane, epoch: u64, floor: u32) {
        if self.probe.is_none() {
            let route = lane.route.clone();
            // Measure slightly above the resume threshold even after losing a few probes.
            let wire = lane.probe_budget(floor * 120 / 100 + 128);
            self.probe = Some(tokio::spawn(
                async move { route.probe_rate(epoch, wire).await },
            ));
        }
    }
}

enum SingleRate {
    Adaptive(VideoRate),
    Total { total: u32, encoder_max: u32 },
    Fixed,
}

struct Shared<'a> {
    hub: &'a viewers::Hub,
    video: &'a VideoConfig,
    epoch: u64,
}

pub(super) async fn run_attachment(
    spec: &attachment::AttachmentSpec,
    control: Option<mss_capture::BitrateControl>,
) -> Result<()> {
    let audio_fec = fec_policy::audio(&spec.capabilities, spec.fec_enabled);
    let lead = Lane {
        route: spec.media_route.clone(),
        feedback: spec
            .bitrate_feedback
            .clone()
            .unwrap_or_else(|| spec.viewers.lead_feedback().clone()),
        audio_kbps: lane_audio_kbps(
            spec.audio_codec,
            spec.audio_layout,
            spec.audio_plan,
            audio_fec,
        ),
        fec_enabled: spec.fec_enabled,
    };
    let initial = spec.video.bitrate_kbps;
    let maximum = if let Some(control) = &control
        && spec.bitrate_feedback.is_some()
    {
        adaptive_max_kbps(
            &spec.video,
            control.max_kbps(),
            spec.default_kbps,
            spec.limit_kbps,
        )
    } else {
        initial
    };
    let single = if spec.bitrate_feedback.is_some() {
        SingleRate::Adaptive(VideoRate::new(
            initial,
            maximum,
            spec.audio_codec,
            spec.fec_enabled,
        ))
    } else if let Some((total, control)) = spec.wire_total.zip(control.as_ref()) {
        SingleRate::Total {
            total,
            encoder_max: control.max_kbps(),
        }
    } else {
        SingleRate::Fixed
    };
    let shared = Shared {
        hub: &spec.viewers,
        video: &spec.video,
        epoch: spec.epoch,
    };
    let total_budget = |total, width| video_budget_kbps(total, spec.audio_codec, audio_fec, width);
    run_loop(
        lead,
        initial,
        maximum,
        single,
        Some(shared),
        total_budget,
        |from, kbps| {
            if let Some(control) = &control {
                control.set(kbps)?;
                spec.timeline.bitrate_changed(Instant::now(), from, kbps);
            }
            Ok(())
        },
        control.is_some(),
    )
    .await
}

#[cfg(test)]
async fn adapt_bitrate(
    route: &MediaRoute,
    initial: u32,
    maximum: u32,
    audio: mss_audio::AudioCodec,
    fec: bool,
    feedback: Feedback,
    mut apply: impl FnMut(u32) -> Result<()>,
) -> Result<()> {
    run_loop(
        Lane {
            route: route.clone(),
            feedback,
            audio_kbps: audio_kbps(audio),
            fec_enabled: fec,
        },
        initial,
        maximum,
        SingleRate::Adaptive(VideoRate::new(initial, maximum, audio, fec)),
        None,
        |_, _| unreachable!(),
        |_, kbps| apply(kbps),
        true,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_loop(
    lead: Lane,
    mut target: u32,
    maximum: u32,
    mut single: SingleRate,
    shared: Option<Shared<'_>>,
    total_budget: impl Fn(u32, usize) -> u32,
    mut set: impl FnMut(u32, u32) -> Result<()>,
    adjustable: bool,
) -> Result<()> {
    use std::collections::BTreeMap;
    let peer = lead.route.peer();
    let mut lead_sample = Sampler::default();
    lead_sample.sample(&lead, Instant::now());
    let mut viewers = BTreeMap::<usize, Sampler>::new();
    let mut failure = None;
    let mut learner = lead
        .feedback
        .route
        .clone()
        .map(|r| r.learner(Instant::now()));
    let mut policy = shared_rate::SharedRate::default();
    let mut last: Option<shared_rate::Decision> = None;
    let mut lead_was_here = true;
    let mut total_width_at_handover = None;
    let mut logged = None;
    loop {
        tokio::time::sleep(SAMPLE_PERIOD).await;
        let now = Instant::now();
        let lead_here = shared
            .as_ref()
            .is_none_or(|shared| shared.hub.has_original_lead());
        let lead_left = lead_was_here && !lead_here;
        lead_was_here = lead_here;
        let lanes = shared
            .as_ref()
            .map_or_else(Vec::new, |shared| shared.hub.rate_lanes());
        viewers.retain(|id, _| lanes.iter().any(|lane| lane.id() == *id));
        let lead_obs = if lead_here {
            lead_sample.sample(&lead, now)
        } else {
            None
        };
        let previous_target = target;
        let mut next = target;
        let mut replay_caps = Vec::new();
        if !lead_here && let Some(probe) = lead_sample.probe.take() {
            probe.abort();
        }

        if !lanes.is_empty() {
            let shared = shared.as_ref().unwrap();
            let cap = match single {
                SingleRate::Total { total, .. } if lead_here => {
                    maximum.min(total_budget(total, lead.width()))
                }
                _ => maximum,
            };
            let floor = shared_rate::floor(shared.video, cap);
            let suspended = |id| {
                last.as_ref()
                    .is_some_and(|decision| decision.suspended.contains(&id))
            };
            let mut samples = Vec::with_capacity(lanes.len() + 1);
            if lead_here {
                if let Some((obs, at)) = &lead_obs {
                    lead_sample
                        .estimate(&lead, obs, *at, target, cap, suspended(lead.id()))
                        .await;
                }
                samples.push((lead.id(), lead_sample.estimate));
            }
            for lane in &lanes {
                let sampler = viewers.entry(lane.id()).or_default();
                if let Some((obs, at)) = sampler.sample(lane, now) {
                    sampler
                        .estimate(lane, &obs, at, target, cap, suspended(lane.id()))
                        .await;
                }
                samples.push((lane.id(), sampler.estimate));
            }
            let decision = policy.decide(now, floor, cap, target, samples);
            // Update lane state on handover ticks while keeping the encoder target.
            if last.is_some() && !lead_left {
                next = decision.kbps;
            }
            for lane in lanes.iter().chain(lead_here.then_some(&lead)) {
                let id = lane.id();
                let sampler = if id == lead.id() {
                    &mut lead_sample
                } else {
                    viewers.get_mut(&id).unwrap()
                };
                if decision.suspended.contains(&id) {
                    sampler.probe(lane, shared.epoch, floor);
                } else if suspended(id)
                    && let Some((_, kbps)) = sampler.estimate
                {
                    let video_wire = lane
                        .probe_budget(kbps)
                        .saturating_sub(lane.audio_kbps + CONTROL_KBPS);
                    replay_caps.push((id, video_wire));
                }
            }
            last = Some(decision);
        } else if last.take().is_some() {
            policy = shared_rate::SharedRate::default();
            if let Some(shared) = &shared {
                shared.hub.apply_rate(lead.id(), target, &[], &[]);
            }
            let previous = lead_sample.previous;
            lead_sample = Sampler::default();
            lead_sample.previous = previous;
            match &mut single {
                SingleRate::Adaptive(rate) => rate.resume_at(target),
                SingleRate::Total { .. } => {
                    total_width_at_handover = Some(lead.route.fec_width(false));
                }
                SingleRate::Fixed => {}
            }
        } else if lead_here {
            match &mut single {
                SingleRate::Adaptive(rate) => {
                    if let Some((obs, _)) = lead_obs {
                        let congested = rate.congested(&obs);
                        if let Some(learner) = &mut learner {
                            learner
                                .recheck(peer, lead.feedback.fresh_tag(now), now)
                                .await;
                            if let Ok(ms) = crate::private_file::unix_ms() {
                                learner.observe(congested, obs.healthy_delivery(rate.kbps), ms);
                            }
                        }
                        let result = rate.step(obs, congested, &mut |kbps| set(target, kbps));
                        if let Some(kbps) = record_result(result, &mut failure) {
                            target = kbps;
                            next = kbps;
                        }
                    }
                }
                SingleRate::Total { total, encoder_max } => {
                    let width = lead.route.fec_width(false);
                    // Resume budget updates when parity changes after the handover.
                    if total_width_at_handover != Some(width) {
                        total_width_at_handover = None;
                        next = width.map_or(maximum, |width| {
                            total_budget(*total, width).min(*encoder_max)
                        });
                    }
                }
                SingleRate::Fixed => {}
            }
        }
        if adjustable
            && next != target
            && let Some(kbps) = record_result(set(target, next).map(|()| Some(next)), &mut failure)
        {
            target = kbps;
        }
        if let (Some(shared), Some(decision)) = (&shared, &last) {
            shared
                .hub
                .apply_rate(lead.id(), target, &decision.suspended, &replay_caps);
            let label = |id| {
                if id == lead.id() {
                    "lead".to_owned()
                } else {
                    lanes
                        .iter()
                        .position(|lane| lane.id() == id)
                        .map_or_else(|| "-".to_owned(), |index| format!("viewer-{}", index + 1))
                }
            };
            let weakest = decision.weakest.map_or_else(|| "-".to_owned(), label);
            let suspended = decision
                .suspended
                .iter()
                .copied()
                .map(label)
                .collect::<Vec<_>>()
                .join(",");
            let line = format!(
                "MyGS shared rate kbps={target} floor={} weakest={weakest} suspended={}",
                decision.floor,
                if suspended.is_empty() {
                    "-"
                } else {
                    &suspended
                }
            );
            if logged.as_ref() != Some(&line) {
                mygs_library::log::line("video", &line);
                logged = Some(line);
            }
        } else {
            if target != previous_target
                && let Some(shared) = &shared
            {
                shared.hub.apply_rate(lead.id(), target, &[], &[]);
            }
            logged = None;
        }
    }
}

fn record_result(result: Result<Option<u32>>, failure: &mut Option<String>) -> Option<u32> {
    match result {
        Ok(Some(kbps)) => {
            *failure = None;
            mss_media::diagnostics::event(
                || serde_json::json!({"stage":"video_bitrate_requested","bitrate_kbps":kbps}),
                None,
            );
            Some(kbps)
        }
        Ok(None) => None,
        Err(error) => {
            let text = format!("live bitrate change failed: {error:#}");
            if failure.as_ref() != Some(&text) {
                mygs_library::log::line("video", &text);
                *failure = Some(text);
            }
            None
        }
    }
}

#[cfg(test)]
#[path = "runtime_bitrate_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "runtime_bitrate_loopback.rs"]
mod loopback;
