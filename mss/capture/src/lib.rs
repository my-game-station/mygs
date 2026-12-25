//! Native Linux capture with one GStreamer clock and source-derived timestamps.
//! Clocked video carries whole H264/HEVC Annex-B access units or AV1 OBU temporal units.
mod clock;
pub mod controller_audio;
pub mod metrics_feed;
mod session_feed;
pub use metrics_feed::MetricsFeed;
pub use session_feed::{AppliedReply, ApplyError, OutputMode, PendingApply, SessionChannel};
pub mod desktop_source;
mod diagnostics;
mod encoders;
use encoders::*;
mod external;
mod gpu_capture;
pub use gpu_capture::{gpu_capture_encoders, va_import_encoders, va_import_probe};
mod linear_p010;
mod marker_trace;
mod mode_probe;
mod nvenc_direct;
pub use mode_probe::{
    EncoderChoice, NoEncoder, choose_encoder, choose_video_encoder, encoder_candidates,
    probe_known_failure, probe_mode, probe_mode_in_child, probe_video_mode,
};
mod provenance;
mod still_frames;
mod video_evidence;
mod worker;
use anyhow::{Context, Result, bail, ensure};
pub use clock::*;
use gst::prelude::*;
use gst_video::prelude::VideoFrameExt;
use mss_media::{Encoder, VideoCodec, VideoConfig, VideoSource};
pub use provenance::*;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};
use tokio::sync::mpsc;
pub use worker::run_capture_worker;

unsafe extern "C" {
    fn mygs_va_hdr10_install(encoder: *mut gst::ffi::GstElement) -> gst::glib::ffi::gboolean;
    fn mygs_register_clocked_pipewire_source() -> std::ffi::c_int;
}

/// The capture worker can establish these GPU failures without relying on a timeout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum GpuFailureReason {
    BridgeOpen = 1,
    FrameImport = 2,
    EncoderOpen = 3,
}

impl GpuFailureReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::BridgeOpen => "bridge-open",
            Self::FrameImport => "frame-import",
            Self::EncoderOpen => "no-encoder",
        }
    }

    fn from_worker(value: u64) -> Option<Self> {
        match value {
            1 => Some(Self::BridgeOpen),
            2 => Some(Self::FrameImport),
            3 => Some(Self::EncoderOpen),
            _ => None,
        }
    }

    fn error(self, detail: impl std::fmt::Display) -> anyhow::Error {
        GpuFailure {
            reason: self,
            detail: detail.to_string(),
        }
        .into()
    }
}

#[derive(Debug)]
pub struct GpuFailure {
    pub reason: GpuFailureReason,
    detail: String,
}

impl std::fmt::Display for GpuFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Streamscope GPU {}: {}",
            self.reason.label(),
            self.detail
        )
    }
}

impl std::error::Error for GpuFailure {}

pub fn log_memory_fallback(reason: &str) {
    mygs_library::log::line(
        "video",
        &format!(
            "MyGS capture fallback from=streamscope-gpu to=streamscope-memory reason={reason} (GPU path failed)"
        ),
    );
}

pub const CAPTURE_QUEUE_PACKETS: usize = 32;
pub const MAX_CAPTURE_PAYLOAD: usize = 4 * 1024 * 1024;
pub const MAX_QUEUED_BYTES: usize = 8 * 1024 * 1024;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureKind {
    Video,
    Audio,
}
#[derive(Debug, Clone)]
pub struct CapturePacket {
    pub kind: CaptureKind,
    pub pts_ns: u64,
    /// Encoded independent video access unit, as flagged by the codec parser.
    pub keyframe: bool,
    /// Set on a recovery point after reference invalidation: this unit references no frame
    /// newer than this PTS, so a receiver that decoded up to it resumes without a keyframe.
    pub recovery_after: Option<u64>,
    pub payload: Vec<u8>,
    /// Raw frame at the encoder input to encoded AU, when measured.
    pub encode_ns: Option<u64>,
    /// The game's present (commit arrival) to the encoder input; `None` when unknown.
    pub capture_ns: Option<u64>,
    /// The game's present to the compositor's capture timestamp; `None` when unknown.
    pub present_to_capture_ns: Option<u64>,
}
/// Present-time evidence of one raw frame, keyed by its running-time PTS.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PresentTimes {
    /// Game commit arrival, CLOCK_MONOTONIC.
    arrival_ns: u64,
    /// The producer's absolute capture PTS, CLOCK_MONOTONIC.
    capture_pts_ns: u64,
    /// CLOCK_MONOTONIC when the frame reached the encoder.
    encoder_input_ns: Option<u64>,
}
impl PresentTimes {
    /// (`capture_ns`, `present_to_capture_ns`) for the packet.
    fn spans(self) -> (Option<u64>, Option<u64>) {
        (
            self.encoder_input_ns
                .and_then(|at| at.checked_sub(self.arrival_ns)),
            self.capture_pts_ns.checked_sub(self.arrival_ns),
        )
    }
}
/// Keeps the newest 64 entries.
fn push_bounded<T>(queue: &mut std::collections::VecDeque<(u64, T)>, pts: u64, value: T) {
    if queue.len() == 64 {
        queue.pop_front();
    }
    queue.push_back((pts, value));
}
// Worker ERROR frame codes 1 through 3 are reserved for GpuFailureReason.
const OWNED_VIDEO_UNAVAILABLE: u64 = 4;

fn capture_error_code(error: &anyhow::Error) -> u64 {
    if let Some(gpu) = error.downcast_ref::<GpuFailure>() {
        gpu.reason as u64
    } else if error.is::<mss_media::OwnedVideoUnavailable>() {
        OWNED_VIDEO_UNAVAILABLE
    } else {
        0
    }
}

/// When a lost AU last asked for a key frame, and whether a later loss still needs one.
#[derive(Default)]
struct LossAsk {
    asked: Option<std::time::Instant>,
    pending: bool,
}

#[derive(Default)]
struct Shared {
    error: Mutex<Option<(u64, String)>>,
    last_video: Mutex<Option<u64>>,
    va_copied: std::sync::atomic::AtomicBool,
    last_audio: Mutex<Option<u64>>,
    last_raw: Mutex<Option<u64>>,
    /// Raw PTS and when it reached the encoder, for the encode time.
    raw_at: Mutex<std::collections::VecDeque<(u64, std::time::Instant)>>,
    /// Producer frames that carried the game's present time, by running-time PTS.
    present_at: Mutex<std::collections::VecDeque<(u64, PresentTimes)>>,
    queued_bytes: std::sync::atomic::AtomicUsize,
    /// A full queue sheds packets instead of ending the stream (`emit_packet`).
    shed: Mutex<worker::Shed>,
    /// Set once the pipeline is built; asked for a key frame after shedding video.
    keyframe: std::sync::OnceLock<KeyframeRequester>,
    /// Key frame asks after lost AUs (`key_frame_after_loss`).
    loss_ask: Mutex<LossAsk>,
    /// An HDR stream's codec: its key frames carry the HDR10 metadata.
    hdr_codec: Option<VideoCodec>,
}
impl Shared {
    /// Called for every encoded AU. A lost AU before it asks for a key frame at once, then at
    /// most every half second, so an encoder that drops frames steadily cannot force one on
    /// every drop. A loss inside that half second is asked for when it ends, unless a key
    /// frame arrived first.
    fn key_frame_after_loss(&self, lost: bool, keyframe: bool, now: std::time::Instant) {
        let due = {
            let mut ask = self.loss_ask.lock().unwrap();
            // A key frame AU that arrived repairs every loss before it.
            ask.pending = (ask.pending || lost) && !keyframe;
            let due = ask.pending
                && ask
                    .asked
                    .is_none_or(|at| now.duration_since(at) >= worker::Shed::ASK_EVERY);
            if due {
                ask.asked = Some(now);
                ask.pending = false;
            }
            due
        };
        if due && let Some(requester) = self.keyframe.get() {
            let _ = requester.request();
        }
    }
    fn fail(&self, message: impl ToString) {
        self.record_failure(None, message);
    }
    fn record_failure(&self, reason: Option<GpuFailureReason>, message: impl ToString) {
        self.record_coded_failure(reason.map_or(0, |reason| reason as u64), message);
    }
    fn record_error(&self, error: &anyhow::Error) {
        self.record_coded_failure(capture_error_code(error), format_args!("{error:#}"));
    }
    fn record_coded_failure(&self, code: u64, message: impl ToString) {
        let mut error = self.error.lock().unwrap();
        if error.is_none() {
            *error = Some((code, message.to_string()));
        }
    }
    fn check(&self) -> Result<()> {
        if let Some((code, error)) = self.error.lock().unwrap().as_ref() {
            if let Some(reason) = GpuFailureReason::from_worker(*code) {
                return Err(reason.error(error));
            }
            if *code == OWNED_VIDEO_UNAVAILABLE {
                return Err(mss_media::OwnedVideoUnavailable(error.clone()).into());
            }
            bail!("{error}");
        }
        Ok(())
    }
}
/// Diagnostic source controls. Normal start() keeps the documented defaults.
#[derive(Clone, Default)]
pub struct CaptureOptions {
    pub video_do_timestamp: bool,
    pub audio_do_timestamp: bool,
    /// Captured audio channels: 6 (5.1) or 8 (7.1) in WAVE order; anything else is stereo.
    pub audio_channels: u8,
    pub raw_video_probe: Option<Arc<dyn Fn(u64, f64) + Send + Sync>>,
    pub allow_receive_clock_approximation: bool,
    /// Audio from the user's own sound server, not the owned media graph: only a local
    /// take-over sets it, and it needs `allow_receive_clock_approximation`.
    pub user_audio: bool,
    /// Required with VideoSource::Desktop: the screen the portal shared.
    pub desktop: Option<Arc<desktop_source::DesktopStream>>,
    /// Keep Streamscope frames on the GPU for NVENC or VA-API.
    pub gpu: bool,
    /// Set when a VA frame had to pass through system memory.
    pub va_copied: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// HDR Gamescope capture writes here whether the game itself shows HDR now
    /// (`SOURCE_UNKNOWN`, `SOURCE_SDR`, `SOURCE_HDR`).
    pub source_hdr: Option<Arc<std::sync::atomic::AtomicU8>>,
}
pub const SOURCE_UNKNOWN: u8 = 0;
pub const SOURCE_SDR: u8 = 1;
pub const SOURCE_HDR: u8 = 2;
/// The private Gamescope marks an HDR game layer in the top of the buffer sequence
/// number (`MYGS_SEQ_SOURCE_HDR`), which pipewiresrc keeps as the buffer offset.
fn source_kind(offset: u64) -> u8 {
    if offset == u64::MAX {
        SOURCE_UNKNOWN
    } else if offset & (1 << 62) != 0 {
        SOURCE_HDR
    } else {
        SOURCE_SDR
    }
}
/// Asks the running encoder for an IDR frame (with SPS/PPS). Cheap to clone and
/// safe to call from any thread; a backend without a controllable encoder
/// (external ffmpeg) relies on its periodic GOP instead.
#[derive(Clone)]
pub struct KeyframeRequester {
    idr: Arc<dyn Fn() -> Result<()> + Send + Sync>,
    /// Only an encoder with reference invalidation (the direct NVENC backend) has it.
    lost_after: Option<Arc<dyn Fn(u64) -> Result<()> + Send + Sync>>,
}
impl KeyframeRequester {
    fn new(idr: impl Fn() -> Result<()> + Send + Sync + 'static) -> Self {
        Self {
            idr: Arc::new(idr),
            lost_after: None,
        }
    }
    fn with_lost_after(mut self, lost: impl Fn(u64) -> Result<()> + Send + Sync + 'static) -> Self {
        self.lost_after = Some(Arc::new(lost));
        self
    }
    pub fn request(&self) -> Result<()> {
        (self.idr)()
    }
    /// The receiver lost every frame after `pts_ns`. An encoder with reference invalidation
    /// repairs from an older reference and flags the recovery point
    /// (`CapturePacket::recovery_after`); every other encoder sends an IDR.
    pub fn lost_after(&self, pts_ns: u64) -> Result<()> {
        match &self.lost_after {
            Some(lost) => lost(pts_ns),
            None => self.request(),
        }
    }
}
/// Live control of the encoder's target in kilobits per second.
#[derive(Clone)]
pub struct BitrateControl {
    max_kbps: u32,
    target_kbps: Arc<AtomicU32>,
    apply: Arc<dyn Fn(u32) -> Result<()> + Send + Sync>,
}
impl BitrateControl {
    pub fn max_kbps(&self) -> u32 {
        self.max_kbps
    }
    pub fn target_kbps(&self) -> u32 {
        self.target_kbps.load(Ordering::Relaxed)
    }
    pub fn set(&self, kbps: u32) -> Result<()> {
        ensure!(
            (100..=self.max_kbps).contains(&kbps),
            "invalid live video bitrate"
        );
        (self.apply)(kbps)
    }
}

/// The capture caps rate: the exact fraction when the receiver asked for one.
fn framerate(video: &VideoConfig) -> gst::Fraction {
    let (num, den) = video.frame_rate();
    gst::Fraction::new(num as i32, den as i32)
}

#[cfg(test)]
#[test]
fn capture_caps_carry_the_fractional_rate() {
    gst::init().unwrap();
    let caps = |fps, fps_millis| {
        let video = VideoConfig {
            fps,
            fps_millis,
            ..Default::default()
        };
        gst::Caps::builder("video/x-raw")
            .field("framerate", framerate(&video))
            .build()
            .to_string()
    };
    let rate = "video/x-raw, framerate=(fraction)";
    assert_eq!(caps(60, None), format!("{rate}60/1"));
    assert_eq!(caps(60, Some(59_940)), format!("{rate}60000/1001"));
    assert_eq!(caps(120, Some(119_880)), format!("{rate}120000/1001"));
    assert_eq!(caps(60, Some(59_900)), format!("{rate}599/10"));
}

/// The rate to size the one-frame buffer for when the target moves to `kbps`, or None to
/// leave it. nvh264enc, nvh265enc and nvav1enc restart their session for any buffer change (a
/// key frame and a 50 to 220 ms encode; only `bitrate` changes in place), so the buffer
/// follows only a rate it would throttle (above the one it is sized for, with a third of
/// headroom so the next raises are free) or one it no longer caps (under half of it).
fn buffer_follows(sized_for: u32, kbps: u32) -> Option<u32> {
    if kbps > sized_for {
        Some(kbps.saturating_add(kbps / 3))
    } else {
        (kbps < sized_for / 2).then_some(kbps)
    }
}

#[cfg(test)]
#[test]
fn the_frame_buffer_follows_only_a_rate_outside_its_band() {
    // Cuts down to half the sized rate and every raise back change `bitrate` alone.
    assert_eq!(buffer_follows(30_000, 30_000), None);
    assert_eq!(buffer_follows(30_000, 22_500), None);
    assert_eq!(buffer_follows(30_000, 15_000), None);
    // Under half the cap would pass two frames' worth: it follows exactly.
    assert_eq!(buffer_follows(30_000, 14_999), Some(14_999));
    // A raise above it would be throttled: it follows with headroom for the next two steps.
    assert_eq!(buffer_follows(30_000, 33_000), Some(44_000));
    assert_eq!(buffer_follows(44_000, 36_300), None);
    assert_eq!(buffer_follows(44_000, 39_930), None);
    assert_eq!(buffer_follows(u32::MAX - 1, u32::MAX), Some(u32::MAX));
}

fn live_bitrate(encoder: gst::Element, video: &VideoConfig) -> Option<BitrateControl> {
    // libaom's av1enc applies target-bitrate during encoding, although its
    // property lacks GST_PARAM_MUTABLE_PLAYING. Exercise actual encoded output
    // in live_bitrate_tests before allowing this exception for another factory.
    let factory = encoder.factory();
    let aom = factory.as_ref().is_some_and(|f| f.name() == "av1enc");
    let name = if aom { "target-bitrate" } else { "bitrate" };
    let property = encoder.find_property(name)?;
    if (!aom && !property.flags().contains(gst::PARAM_FLAG_MUTABLE_PLAYING))
        || property.value_type() != u32::static_type()
    {
        return None;
    }
    let bounds = property.downcast_ref::<gst::glib::ParamSpecUInt>()?;
    let range = bounds.minimum()..=bounds.maximum();
    // NVENC and VA keep the one-frame buffer in kbits, so it follows each new target.
    let frame_buffer = video.frame_cap
        && FRAME_BUFFER_PROPERTIES.iter().any(|name| {
            encoder
                .find_property(name)
                .is_some_and(|p| p.flags().contains(gst::PARAM_FLAG_MUTABLE_PLAYING))
        });
    let video = video.clone();
    // The rate the frame buffer is sized for.
    let update = Mutex::new(video.bitrate_kbps);
    let target = Arc::new(AtomicU32::new(video.bitrate_kbps));
    Some(BitrateControl {
        target_kbps: target.clone(),
        max_kbps: bounds.maximum().min(360_000),
        apply: Arc::new(move |kbps| {
            ensure!(range.contains(&kbps), "bitrate outside the encoder range");
            let mut sized_for = update.lock().unwrap();
            if frame_buffer && let Some(next) = buffer_follows(*sized_for, kbps) {
                set_frame_buffer(&encoder, next, &video);
                *sized_for = next;
            }
            // Encoders may round the target, so a different read-back is not a failure.
            encoder.set_property(name, kbps);
            target.store(kbps, Ordering::Relaxed);
            Ok(())
        }),
    })
}

/// Whether the selected encoder exposes a writable bitrate during playback.
pub fn supports_live_bitrate(video: &VideoConfig) -> bool {
    live_bitrate_limit(video).is_some()
}

pub fn live_bitrate_limit(video: &VideoConfig) -> Option<u32> {
    (|| -> Result<Option<u32>> {
        gst::init()?;
        let backend = match &video.encoder {
            Encoder::Auto => match choose_video_encoder(video, false, None) {
                EncoderChoice::Chosen { video, .. } => video.encoder,
                EncoderChoice::CertainFailure(_) => return Ok(None),
            },
            other => other.clone(),
        };
        Ok(native_encoder(video, &backend)?
            .and_then(|encoder| live_bitrate(encoder, video))
            .map(|control| control.max_kbps()))
    })()
    .ok()
    .flatten()
}

/// Native PipeWire work is contained in an owned helper so plugin negotiation
/// cannot block the host's Close. Synthetic in-process capture needs no helper.
pub struct ClockedCapture {
    inner: CaptureBackend,
}
enum CaptureBackend {
    InProcess(Box<InProcessCapture>),
    Worker(Box<worker::WorkerCapture>),
}
impl ClockedCapture {
    pub fn start(
        source: &VideoSource,
        video: &VideoConfig,
        audio_server: &str,
        audio_sink: &str,
    ) -> Result<Self> {
        Self::start_with_options(
            source,
            video,
            audio_server,
            audio_sink,
            CaptureOptions::default(),
        )
    }
    pub fn start_with_options(
        source: &VideoSource,
        video: &VideoConfig,
        audio_server: &str,
        audio_sink: &str,
        options: CaptureOptions,
    ) -> Result<Self> {
        ensure!(
            !video.hdr || matches!(source, VideoSource::OwnedPipeWire { .. }),
            "HDR requires a P010 Streamscope source"
        );
        // GStreamer 1.28's Vulkan encoder can abort the process when it stops (seen on
        // NVIDIA), so it only ever runs in the capture worker, never in the host.
        ensure!(
            !matches!(video.encoder, Encoder::Vulkan)
                || matches!(source, VideoSource::OwnedPipeWire { .. }),
            "Vulkan Video encoder not available for this source"
        );
        let inner = match source {
            VideoSource::OwnedPipeWire { target } => CaptureBackend::Worker(Box::new(
                worker::WorkerCapture::start(target, video, audio_server, audio_sink, options)?,
            )),
            _ => CaptureBackend::InProcess(Box::new(InProcessCapture::start_with_connection(
                source,
                video,
                audio_server,
                audio_sink,
                options,
                None,
            )?)),
        };
        Ok(Self { inner })
    }
    pub async fn recv(&mut self) -> Result<Option<CapturePacket>> {
        match &mut self.inner {
            CaptureBackend::InProcess(c) => c.recv().await,
            CaptureBackend::Worker(c) => c.recv().await,
        }
    }
    pub fn check(&self) -> Result<()> {
        match &self.inner {
            CaptureBackend::InProcess(c) => c.check(),
            CaptureBackend::Worker(c) => c.check(),
        }
    }
    pub fn clock_base_time_ns(&self) -> Option<u64> {
        match &self.inner {
            CaptureBackend::InProcess(c) => c.clock_base_time_ns(),
            CaptureBackend::Worker(c) => c.clock_base_time_ns(),
        }
    }
    pub fn stop(&mut self) -> Result<()> {
        match &mut self.inner {
            CaptureBackend::InProcess(c) => c.stop(),
            CaptureBackend::Worker(c) => c.stop(),
        }
    }
    /// Available after the first packet when capture runs in the worker.
    pub fn bitrate_control(&self) -> Option<BitrateControl> {
        match &self.inner {
            CaptureBackend::InProcess(c) => c.bitrate_control.clone(),
            CaptureBackend::Worker(c) => c.bitrate_control(),
        }
    }
    pub fn keyframe_requester(&self) -> Option<KeyframeRequester> {
        match &self.inner {
            CaptureBackend::InProcess(c) => c.keyframe_requester(),
            CaptureBackend::Worker(c) => Some(c.keyframe_requester()),
        }
    }
}

struct InProcessCapture {
    pipeline: gst::Pipeline,
    bitrate_control: Option<BitrateControl>,
    bus: gst::Bus,
    packets: mpsc::Receiver<CapturePacket>,
    state: Arc<Shared>,
    stopped: bool,
    marker_trace: Option<Arc<marker_trace::MarkerTrace>>,
    external: Option<external::ExternalEncoder>,
    /// The direct NVENC encoder's IDR request; it has no `video_encoder` element.
    direct_keyframe: Option<KeyframeRequester>,
    /// The direct NVENC encoder's engines and whether it splits frames; None on an element.
    direct_backend: Option<(i32, bool)>,
    gpu: bool,
    // Declared after pipeline: retained until all pipeline/source references drop.
    connection: Option<Arc<mss_media::PipeWireConnection>>,
}
impl InProcessCapture {
    fn start_with_connection(
        source: &VideoSource,
        video: &VideoConfig,
        audio_server: &str,
        audio_sink: &str,
        options: CaptureOptions,
        connection: Option<Arc<mss_media::PipeWireConnection>>,
    ) -> Result<Self> {
        match source {
            VideoSource::OwnedPipeWire { target } => {
                ensure!(
                    connection.as_ref().is_some_and(|c| c.target() == target),
                    "native PipeWire requires an inherited owned connection"
                );
            }
            _ => ensure!(connection.is_none(), "unexpected PipeWire connection"),
        }
        mss_media::diagnostics::init();
        gst::init()?;
        video.validate()?;
        if !options.allow_receive_clock_approximation {
            ensure!(
                !options.video_do_timestamp && !options.audio_do_timestamp,
                "strict common clock forbids receive-time timestamp fallback"
            );
            if let VideoSource::OwnedPipeWire { target } = source {
                verify_monotonic_producer(target)?;
            }
        }
        ensure!(
            video.codec != VideoCodec::Av1 || video.container == mss_media::VideoContainer::Obu,
            "clocked AV1 capture requires OBU temporal units"
        );
        ensure!(
            !audio_server.is_empty() && !audio_sink.is_empty() && audio_sink.len() <= 96,
            "private audio server and sink required"
        );
        let pipeline = gst::Pipeline::new();
        let marker_trace = marker_trace::MarkerTrace::optional()?;
        let state = Arc::new(Shared {
            hdr_codec: video.hdr.then_some(video.codec),
            ..Default::default()
        });
        let (send, packets) = mpsc::channel(CAPTURE_QUEUE_PACKETS);
        let video_source = match source {
            VideoSource::OwnedPipeWire { target } => {
                let factory = if options.allow_receive_clock_approximation {
                    "pipewiresrc"
                } else {
                    // Registration subclasses the loaded plugin via public GType APIs;
                    // the producer has already passed the monotonic provenance check.
                    ensure!(
                        unsafe { mygs_register_clocked_pipewire_source() } == 1,
                        "producer-clock PipeWire source registration failed"
                    );
                    "mygsclockpipewiresrc"
                };
                let connection = connection.as_ref().unwrap();
                connection.claim()?;
                let element = gst::ElementFactory::make(factory)
                    .name("video_source")
                    .property("fd", connection.fd())
                    .property("target-object", target.serial().to_string())
                    .property("autoconnect", true)
                    .property_from_str("on-disconnect", "error")
                    .property(
                        "stream-properties",
                        connection.stream_properties().parse::<gst::Structure>()?,
                    )
                    .property("do-timestamp", options.video_do_timestamp)
                    .build()?;
                // qdata is freed after GObject finalization, including the plugin
                // stream/core finalizer. This also covers partial startup errors.
                unsafe {
                    element.set_qdata(
                        gst::glib::Quark::from_str("mygs-owned-pipewire-fd"),
                        connection.clone(),
                    );
                }
                if let (true, Some(kind), Some(pad)) = (
                    video.hdr,
                    options.source_hdr.clone(),
                    element.static_pad("src"),
                ) {
                    pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                        if let Some(buffer) = info.buffer() {
                            kind.store(
                                source_kind(buffer.offset()),
                                std::sync::atomic::Ordering::Relaxed,
                            );
                        }
                        gst::PadProbeReturn::Ok
                    });
                }
                element
            }
            VideoSource::TestPattern => gst::ElementFactory::make("videotestsrc")
                .name("video_source")
                .property("is-live", true)
                .property("do-timestamp", options.video_do_timestamp)
                .build()?,
            VideoSource::Desktop { node_id } => {
                let stream = options
                    .desktop
                    .as_ref()
                    .filter(|stream| stream.node_id == *node_id)
                    .context("desktop stream handle missing")?;
                stream.element()?
            }
        };
        if let Some(connection) = connection.clone() {
            let checked = Mutex::new(false);
            let failures = state.clone();
            video_source
                .static_pad("src")
                .context("owned source pad")?
                .add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                    let mut verified = checked.lock().unwrap();
                    let result = if *verified {
                        connection.target().check_alive()
                    } else {
                        connection.validate_consumer()
                    };
                    match result {
                        Ok(()) => {
                            *verified = true;
                            gst::PadProbeReturn::Ok
                        }
                        Err(error) => {
                            failures.record_error(&error.context("owned video binding"));
                            gst::PadProbeReturn::Drop
                        }
                    }
                });
        }
        if matches!(source, VideoSource::OwnedPipeWire { .. })
            && !options.allow_receive_clock_approximation
        {
            let weak_pipeline = pipeline.downgrade();
            let failures = state.clone();
            let present_state = state.clone();
            let advertised = matches!(&source, VideoSource::OwnedPipeWire { target }
                if target.present_origin() == Some(PRESENT_ORIGIN));
            video_source
                .static_pad("src")
                .context("producer video pad")?
                .add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                    let result = (|| -> Result<bool> {
                        let buffer = info.buffer_mut().context("producer buffer missing")?;
                        let absolute = buffer
                            .pts()
                            .context("producer monotonic PTS missing")?
                            .nseconds();
                        let Some(base) = weak_pipeline.upgrade().and_then(|p| p.base_time()) else {
                            return Ok(false);
                        };
                        let Some(relative) = producer_running_time(absolute, base.nseconds())?
                        else {
                            return Ok(false);
                        };
                        if let Some(arrival_ns) = present_arrival(
                            advertised,
                            absolute,
                            buffer.dts().map(|t| t.nseconds()),
                        ) {
                            push_bounded(
                                &mut present_state.present_at.lock().unwrap(),
                                relative,
                                PresentTimes {
                                    arrival_ns,
                                    capture_pts_ns: absolute,
                                    encoder_input_ns: None,
                                },
                            );
                        }
                        let buffer = buffer.make_mut();
                        buffer.set_pts(gst::ClockTime::from_nseconds(relative));
                        buffer.set_dts(gst::ClockTime::from_nseconds(relative));
                        Ok(true)
                    })();
                    match result {
                        Ok(true) => gst::PadProbeReturn::Ok,
                        Ok(false) => gst::PadProbeReturn::Drop,
                        Err(error) => {
                            failures.fail(error);
                            gst::PadProbeReturn::Drop
                        }
                    }
                });
        }
        let gpu = options.gpu;
        if gpu {
            ensure!(
                matches!(
                    source,
                    VideoSource::OwnedPipeWire { .. } | VideoSource::Desktop { .. }
                ),
                "Streamscope GPU capture needs a PipeWire source"
            );
        }
        let backend = match &video.encoder {
            Encoder::Auto => auto_encoder(
                video,
                gpu,
                encoder_candidates(&Encoder::Auto, gpu, None),
                probe_mode,
            )?,
            e => e.clone(),
        };
        // Streamscope GPU on a VA-API encoder (Intel, AMD; row 31): the dma-buf becomes a VA
        // surface instead of a CUDA frame. SDR is BGRx through vapostproc, HDR the P010 import.
        let va = matches!(backend, Encoder::Vaapi { .. });
        let cuda = gpu && !va;
        let va_bgrx = gpu && va && !video.hdr;
        let bridge = if cuda {
            Some(
                gpu_capture::GpuBridge::open(video.hdr)
                    .map_err(|error| GpuFailureReason::BridgeOpen.error(error))?,
            )
        } else {
            None
        };
        let (convert, scale, rate) = if cuda {
            (
                gst::ElementFactory::make("cudaconvertscale")
                    .build()
                    .map_err(|error| GpuFailureReason::BridgeOpen.error(error))?,
                gst::ElementFactory::make("identity").build()?,
                gst::ElementFactory::make("videorate")
                    .property("skip-to-first", true)
                    .property("drop-only", true)
                    .build()?,
            )
        } else if let (true, Encoder::Vaapi { device }) = (va_bgrx, &backend) {
            (
                encoders::va_postproc(device).ok_or_else(|| {
                    GpuFailureReason::BridgeOpen.error("vapostproc is missing for the encoder GPU")
                })?,
                gst::ElementFactory::make("identity").build()?,
                gst::ElementFactory::make("videorate")
                    .property("skip-to-first", true)
                    .property("drop-only", true)
                    .build()?,
            )
        } else {
            (
                gst::ElementFactory::make("videoconvert").build()?,
                gst::ElementFactory::make("videoscale").build()?,
                gst::ElementFactory::make("videorate")
                    .property("skip-to-first", true)
                    .property("drop-only", true)
                    .build()?,
            )
        };
        let encoder = native_encoder(video, &backend).map_err(|error| {
            if gpu {
                GpuFailureReason::EncoderOpen.error(error)
            } else {
                error
            }
        })?;
        let y444 = !va_bgrx && chroma_444(video, encoder.as_ref());
        let mut raw_caps = gst::Caps::builder("video/x-raw")
            .field(
                "format",
                if video.is_ten_bit() {
                    "P010_10LE"
                } else if y444 {
                    "Y444"
                } else {
                    "NV12"
                },
            )
            .field_if_some("colorimetry", pinned_colorimetry(video, cuda || va_bgrx))
            .field("width", video.width as i32)
            .field("height", video.height as i32)
            .build();
        if cuda || va_bgrx {
            raw_caps
                .get_mut()
                .context("caps not writable")?
                .set_features(
                    0,
                    Some(gst::CapsFeatures::new([if va_bgrx {
                        "memory:VAMemory"
                    } else {
                        "memory:CUDAMemory"
                    }])),
                );
        }
        raw_caps
            .get_mut()
            .context("caps not writable")?
            .set("framerate", framerate(video));
        let caps = gst::ElementFactory::make("capsfilter")
            .property("caps", raw_caps)
            .build()?;
        mss_media::diagnostics::event(
            || serde_json::json!({"stage":"capture_config","codec":video.codec,"width":video.width,"height":video.height,"fps":video.fps,"bitrate_kbps":video.bitrate_kbps,"encoder":format!("{backend:?}").split(" {").next(),"chroma":if y444 { "444" } else { "420" },"slices":video.tuning.slices,"container":if video.codec == VideoCodec::Av1 { "obu" } else { "annex_b" }}),
            None,
        );
        let bitrate_control = encoder
            .clone()
            .and_then(|encoder| live_bitrate(encoder, video));
        // `hosting.nvenc_backend = direct`: CUDA frames go to the NVENC SDK instead of the
        // GStreamer element; a failed open keeps the GStreamer encoder.
        let mut direct_nvenc =
            nvenc_direct::select(nvenc_direct::wanted(video, &backend, cuda), || {
                let context = bridge.as_ref().context("no CUDA context")?.gst_context();
                nvenc_direct::DirectEncoder::open(video, &context)
            });
        let direct_backend = direct_nvenc.as_ref().map(|nvenc| nvenc.split_frame());
        if let Some((engines, split)) = direct_backend {
            eprintln!(
                "MyGS direct NVENC: {engines} encoder engine(s), split-frame {}",
                if split { "on" } else { "off" }
            );
        }
        let direct_keyframe = direct_nvenc
            .as_ref()
            .map(|nvenc| nvenc.keyframe_requester());
        let bitrate_control = match &direct_nvenc {
            Some(nvenc) => Some(nvenc.bitrate_control()),
            None => bitrate_control,
        };
        if gpu && (!matches!(backend, Encoder::Nvenc | Encoder::Vaapi { .. }) || encoder.is_none())
        {
            return Err(GpuFailureReason::EncoderOpen.error("a GPU encoder is unavailable"));
        }
        let mut external_encoder = None;
        let encoder = encoder.filter(|_| direct_nvenc.is_none());
        let mapping = encoder
            .as_ref()
            .map(|_| Arc::new(Mutex::new(EncoderClock::default())));
        let linear_va = va && (video.hdr || gpu);
        let va_allocator = match (&encoder, &backend) {
            (Some(encoder), Encoder::Vaapi { device }) if linear_va && gpu => {
                linear_p010::importer(encoder, device)
            }
            _ => None,
        };
        if let (true, Some(display)) = (
            va_bgrx,
            encoder
                .as_ref()
                .and_then(|e| e.context("gst.va.display.handle")),
        ) {
            // vapostproc takes the surfaces only on the display that imported them.
            convert.set_context(&display);
        }
        if bridge.is_some() || linear_va {
            if let Some(bridge) = &bridge {
                pipeline.set_context(&bridge.gst_context());
            }
            // dma-buf frames leave the graph at gpu_in (Vulkan import, GPU copies)
            // and re-enter as CUDA frames at gpu_out; no frame touches system memory.
            let dmabuf = gst::ElementFactory::make("capsfilter")
                .property(
                    "caps",
                    gst::Caps::builder("video/x-raw")
                        .features(["memory:DMABuf"])
                        .field("format", "DMA_DRM")
                        .field("drm-format", if video.hdr { "P010" } else { "XR24" })
                        .field_if_some("colorimetry", video.hdr.then_some("bt2100-pq"))
                        .build(),
                )
                .build()?;
            let gpu_in = gst_app::AppSink::builder()
                .name("gpu_in")
                .sync(false)
                .max_buffers(2)
                .drop(false)
                .build();
            let gpu_out = gst::ElementFactory::make("appsrc")
                .name("gpu_out")
                .property("is-live", true)
                .property("format", gst::Format::Time)
                .property("do-timestamp", false)
                .property("block", false)
                .property("max-buffers", 2u64)
                .property_from_str("leaky-type", "downstream")
                .build()?
                .downcast::<gst_app::AppSrc>()
                .map_err(|_| anyhow::anyhow!("appsrc type"))?;
            pipeline.add_many([&video_source, &dmabuf, gpu_in.upcast_ref()])?;
            gst::Element::link_many([&video_source, &dmabuf, gpu_in.upcast_ref()])?;
            let chain = [gpu_out.upcast_ref(), &convert, &scale, &rate, &caps];
            pipeline.add_many(chain)?;
            gst::Element::link_many(chain)?;
            let bridge = bridge.clone();
            let failures = state.clone();
            // before the drop-only videorate, which passes the lower rate through.
            let still = video
                .tuning
                .min_frame_rate
                .then(|| still_frames::StillFrames::new(video.fps));
            if let Some(still) = &still {
                still.clone().spawn(&gpu_out);
            }
            gpu_in.set_callbacks(
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        let sample = sink.pull_sample().map_err(|_| gst::FlowError::Error)?;
                        let result = match &bridge {
                            Some(bridge) => bridge.convert(&sample, &gpu_out),
                            None if va_bgrx => gpu_capture::va_frame(
                                &sample,
                                &gpu_out,
                                va_allocator.as_ref(),
                                &failures.va_copied,
                            ),
                            None => linear_p010::map(
                                &sample,
                                &gpu_out,
                                va_allocator.as_ref(),
                                gpu.then_some(&failures.va_copied),
                            ),
                        };
                        match result {
                            Ok(buffer) => {
                                match &still {
                                    Some(still) => still.push_fresh(buffer, &gpu_out),
                                    None => {
                                        let _ = gpu_out.push_buffer(buffer);
                                    }
                                }
                                Ok(gst::FlowSuccess::Ok)
                            }
                            Err(error) => {
                                failures.record_failure(
                                    gpu.then_some(GpuFailureReason::FrameImport),
                                    format!("{error:#}"),
                                );
                                Err(gst::FlowError::Error)
                            }
                        }
                    })
                    .build(),
            );
        } else {
            let common = [&video_source, &convert, &scale, &rate, &caps];
            pipeline.add_many(common)?;
            if let Some(source_caps) = producer_caps(video) {
                video_source.link_filtered(&convert, &source_caps)?;
                gst::Element::link_many([&convert, &scale, &rate, &caps])?;
            } else {
                gst::Element::link_many(common)?;
            }
        }
        if let Some(mut nvenc) = direct_nvenc.take() {
            let frames = make_sink("video_direct_input")?;
            pipeline.add(&frames)?;
            caps.link(&frames)?;
            let (packets, failures) = (send.clone(), state.clone());
            frames.set_callbacks(
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        let result =
                            sink.pull_sample()
                                .map_err(anyhow::Error::from)
                                .and_then(|sample| {
                                    let unit = nvenc.encode(&sample)?;
                                    emit_packet(
                                        CaptureKind::Video,
                                        unit.pts_ns,
                                        unit.keyframe,
                                        unit.recovery_after,
                                        unit.data,
                                        &packets,
                                        &failures,
                                    )
                                });
                        match result {
                            Ok(()) => Ok(gst::FlowSuccess::Ok),
                            Err(error) => {
                                failures.fail(format!("{error:#}"));
                                Err(gst::FlowError::Error)
                            }
                        }
                    })
                    .build(),
            );
        } else if let Some(encoder) = encoder {
            let (parser, encoded_caps) = encoded_output(video)?;
            let video_sink = make_sink("video_output")?;
            let mut branch = Vec::new();
            append_encoder(&mut branch, encoder, y444)?;
            branch.extend([parser, encoded_caps.clone(), video_sink.clone().upcast()]);
            pipeline.add_many(&branch)?;
            caps.link(&branch[0])?;
            gst::Element::link_many(&branch)?;
            install_encoded_clock(
                &encoded_caps,
                mapping.as_ref().unwrap().clone(),
                state.clone(),
            )?;
            install_sink(&video_sink, CaptureKind::Video, send.clone(), state.clone());
        } else {
            let mut selected = video.clone();
            selected.encoder = backend;
            let encoder = external::ExternalEncoder::start(&selected, send.clone(), state.clone())?;
            let input = encoder.input.clone();
            let raw_sink = make_sink("video_raw_output")?;
            pipeline.add(&raw_sink)?;
            caps.link(&raw_sink)?;
            let failures = state.clone();
            raw_sink.set_callbacks(
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        let result = sink
                            .pull_sample()
                            .map_err(anyhow::Error::from)
                            .and_then(|sample| input.submit(&sample));
                        match result {
                            Ok(()) => Ok(gst::FlowSuccess::Ok),
                            Err(error) => {
                                failures.fail(error);
                                Err(gst::FlowError::Error)
                            }
                        }
                    })
                    .build(),
            );
            external_encoder = Some(encoder);
        }
        let raw_mapping = mapping.clone();
        let raw_state = state.clone();
        let observer = options.raw_video_probe.clone();
        let video_trace = marker_trace.clone();
        let video_pipeline = pipeline.downgrade();
        let raw_sampler = std::sync::Mutex::new(mss_media::diagnostics::Sampler::default());
        caps.static_pad("src")
            .context("encoder input pad")?
            .add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
                let outcome = (|| -> Result<()> {
                    let buffer = info.buffer().context("raw capture buffer missing")?;
                    let pts = buffer.pts().context("raw capture PTS missing")?.nseconds();
                    ensure!(pts <= MAX_PTS_NS, "raw capture PTS outside horizon");
                    {
                        let mut last = raw_state.last_raw.lock().unwrap();
                        ensure!(
                            last.is_none_or(|old| pts > old),
                            "raw capture PTS not increasing"
                        );
                        *last = Some(pts);
                    }
                    push_bounded(
                        &mut raw_state.raw_at.lock().unwrap(),
                        pts,
                        std::time::Instant::now(),
                    );
                    if let Some((_, present)) = raw_state
                        .present_at
                        .lock()
                        .unwrap()
                        .iter_mut()
                        .rfind(|(at, _)| *at == pts)
                    {
                        present.encoder_input_ns = mss_media::diagnostics::monotonic_ns();
                    }
                    if let Some(mapping) = &raw_mapping {
                        mapping.lock().unwrap().raw(pts)?;
                    }
                    if let Some(trace)=mss_media::diagnostics::recording() {
                        trace.record(serde_json::json!({"stage":"raw_input","pts_ns":pts,"pipeline_base_ns":video_pipeline.upgrade().and_then(|p|p.base_time()).map(|t|t.nseconds())}),None);
                        if raw_sampler.try_lock().is_ok_and(|mut sampler|sampler.take(pts)) {
                            // Mapping/copy failures affect evidence only, never the capture graph.
                            let diagnostic=pad.current_caps().context("raw caps").and_then(|caps|video_evidence::raw_sample(trace,buffer,&caps));
                            if diagnostic.is_err(){trace.record(serde_json::json!({"stage":"raw_sample_unavailable","pts_ns":pts}),None);}
                        }
                    }
                    if observer.is_some() || video_trace.is_some() {
                        let caps = pad.current_caps().context("raw video caps missing")?;
                        let info = gst_video::VideoInfo::from_caps(&caps)?;
                        let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(
                            buffer.as_ref(),
                            &info,
                        )?;
                        let plane = frame.plane_data(0)?;
                        let stride = frame.plane_stride()[0];
                        ensure!(stride > 0, "raw video stride invalid");
                        let stride = stride as usize;
                        let width = info.width() as usize;
                        let height = info.height() as usize;
                        let pixel_bytes = if info.format() == gst_video::VideoFormat::P01010le { 2 } else { 1 };
                        let row_bytes = width * pixel_bytes;
                        ensure!(
                            stride >= row_bytes && plane.len() >= (height - 1) * stride + row_bytes,
                            "raw video plane layout invalid"
                        );
                        let mut total = 0u64;
                        for y in 0..16usize {
                            for x in 0..16usize {
                                let row = ((2 * y + 1) * height / 32).min(height - 1);
                                let col = ((2 * x + 1) * width / 32).min(width - 1);
                                // Keep the observer's 8-bit luma scale. The high byte
                                // of each P010 word contains the top eight code bits.
                                total += plane[row * stride + col * pixel_bytes + pixel_bytes - 1] as u64;
                            }
                        }
                        let mean = total as f64 / 256.0;
                        if let Some(observer) = &observer {
                            observer(pts, mean);
                        }
                        if let Some(trace) = &video_trace {
                            trace.video(
                                pts,
                                mean,
                                video_pipeline
                                    .upgrade()
                                    .and_then(|p| p.base_time())
                                    .map(|t| t.nseconds()),
                            );
                        }
                    }
                    Ok(())
                })();
                if let Err(error) = outcome {
                    raw_state.fail(error);
                    return gst::PadProbeReturn::Drop;
                }
                gst::PadProbeReturn::Ok
            });
        let audio_layout =
            mss_audio::AudioLayout::from_channels(options.audio_channels).unwrap_or_default();
        let audio_source = gst::ElementFactory::make("pulsesrc")
            .name("audio_source")
            .property("server", audio_server)
            .property("device", format!("{audio_sink}.monitor"))
            .property("provide-clock", false)
            .property("do-timestamp", options.audio_do_timestamp)
            .property("latency-time", 5000i64)
            .property("buffer-time", 20000i64)
            .property_from_str("slave-method", "resample")
            .build()?;
        let audio_convert = gst::ElementFactory::make("audioconvert").build()?;
        let audio_resample = gst::ElementFactory::make("audioresample").build()?;
        let audio_caps = gst::ElementFactory::make("capsfilter")
            .property("caps", audio_caps(audio_layout))
            .build()?;
        let split = gst::ElementFactory::make("audiobuffersplit")
            .property("output-buffer-size", audio_layout.frame_bytes() as u32)
            .property("strict-buffer-size", true)
            .build()?;
        let audio_sink = make_sink("audio_output")?;
        let audio_elements = [
            &audio_source,
            &audio_convert,
            &audio_resample,
            &audio_caps,
            &split,
            audio_sink.upcast_ref(),
        ];
        pipeline.add_many(audio_elements)?;
        gst::Element::link_many(audio_elements)?;
        if let Some(trace) = marker_trace.clone() {
            let weak = pipeline.downgrade();
            split
                .static_pad("src")
                .context("raw PCM marker pad")?
                .add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                    if let Some(buffer) = info.buffer()
                        && let Some(pts) = buffer.pts()
                        && let Ok(map) = buffer.map_readable()
                    {
                        trace.audio(
                            pts.nseconds(),
                            map.as_slice(),
                            weak.upgrade()
                                .and_then(|p| p.base_time())
                                .map(|t| t.nseconds()),
                        );
                    }
                    gst::PadProbeReturn::Ok
                });
        }
        install_sink(&audio_sink, CaptureKind::Audio, send, state.clone());
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        diagnostics::install(&pipeline, &video_source, &audio_source)?;
        let bus = pipeline.bus().context("capture pipeline bus")?;
        let mut capture = Self {
            pipeline,
            bitrate_control,
            bus,
            packets,
            state,
            stopped: false,
            marker_trace,
            external: external_encoder,
            direct_keyframe,
            direct_backend,
            connection,
            gpu,
        };
        if let Some(requester) = capture.keyframe_requester() {
            let _ = capture.state.keyframe.set(requester);
        }
        if let Err(error) = capture.pipeline.set_state(gst::State::Playing) {
            let detail = capture.check().err();
            let _ = capture.stop();
            return Err(detail.unwrap_or_else(|| error.into()))
                .context("start shared-clock capture");
        }
        Ok(capture)
    }
    fn keyframe_requester(&self) -> Option<KeyframeRequester> {
        if self.direct_keyframe.is_some() {
            return self.direct_keyframe.clone();
        }
        let encoder = self.pipeline.by_name("video_encoder")?;
        Some(KeyframeRequester::new(move || {
            let event = gst_video::UpstreamForceKeyUnitEvent::builder()
                .all_headers(true)
                .build();
            ensure!(
                encoder.send_event(event),
                "encoder refused keyframe request"
            );
            Ok(())
        }))
    }
    pub async fn recv(&mut self) -> Result<Option<CapturePacket>> {
        loop {
            if self.stopped {
                return Ok(None);
            }
            self.check()?;
            tokio::select! {packet=self.packets.recv()=>{if let Some(packet)=packet.as_ref(){self.state.queued_bytes.fetch_sub(packet.payload.len(),std::sync::atomic::Ordering::AcqRel);}self.check()?;return Ok(packet)},_=tokio::time::sleep(std::time::Duration::from_millis(5))=>{}}
        }
    }
    pub fn clock_base_time_ns(&self) -> Option<u64> {
        self.pipeline.base_time().map(|time| time.nseconds())
    }
    pub fn check(&self) -> Result<()> {
        if let Some(connection) = &self.connection {
            connection.target().check_alive()?;
        }
        self.state.check()?;
        if let Some(trace) = &self.marker_trace {
            trace.check()?;
        }
        while let Some(message) = self.bus.pop() {
            match message.view() {
                gst::MessageView::Error(error) => {
                    let message = format!(
                        "native capture pipeline: {} ({:?})",
                        error.error(),
                        error.debug()
                    );
                    let encoder_open = self.gpu
                        && self.state.last_video.lock().unwrap().is_none()
                        && error.src().is_some_and(|src| src.name() == "video_encoder");
                    if self.connection.is_some()
                        && error.src().is_some_and(|src| src.name() == "video_source")
                        && error.error().matches(gst::ResourceError::NotFound)
                    {
                        self.state
                            .record_error(&mss_media::OwnedVideoUnavailable(message).into());
                    } else {
                        self.state.record_failure(
                            encoder_open.then_some(GpuFailureReason::EncoderOpen),
                            message,
                        );
                    }
                    self.state.check()?;
                }
                gst::MessageView::Eos(_) => {
                    self.state.fail("native capture ended");
                    self.state.check()?;
                }
                _ => {}
            }
        }
        Ok(())
    }
    pub fn stop(&mut self) -> Result<()> {
        if !self.stopped {
            self.stopped = true;
            mss_media::trace_cleanup_boundary("capture.stop_begin");
            mss_media::trace_cleanup_boundary("capture.gst_null_begin");
            self.pipeline.set_state(gst::State::Null)?;
            mss_media::trace_cleanup_boundary("capture.gst_null_end");
            if let Some(encoder) = &mut self.external {
                mss_media::trace_cleanup_boundary("capture.external_stop_begin");
                encoder.stop();
                mss_media::trace_cleanup_boundary("capture.external_stop_end");
            }
            if let Some(trace) = &self.marker_trace {
                mss_media::trace_cleanup_boundary("capture.marker_finish_begin");
                trace.finish();
                mss_media::trace_cleanup_boundary("capture.marker_finish_end");
            }
            self.packets.close();
            while let Ok(packet) = self.packets.try_recv() {
                self.state
                    .queued_bytes
                    .fetch_sub(packet.payload.len(), std::sync::atomic::Ordering::AcqRel);
            }
            mss_media::trace_cleanup_boundary("capture.stop_end");
        }
        Ok(())
    }
}
impl Drop for InProcessCapture {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
/// 5 ms S16LE capture caps. Surround names its WAVE-order positions (FL FR FC LFE BL BR,
/// then SL SR); audioconvert mixes the sink's own layout into them.
fn audio_caps(layout: mss_audio::AudioLayout) -> gst::Caps {
    let caps = gst::Caps::builder("audio/x-raw")
        .field("format", "S16LE")
        .field("rate", 48000i32)
        .field("channels", layout.channels() as i32)
        .field("layout", "interleaved");
    match layout {
        mss_audio::AudioLayout::Stereo => caps,
        mss_audio::AudioLayout::Surround51 => caps.field("channel-mask", gst::Bitmask(0x3f)),
        mss_audio::AudioLayout::Surround71 => caps.field("channel-mask", gst::Bitmask(0x63f)),
    }
    .build()
}
/// One 5 ms audio unit of any layout.
pub(crate) fn audio_unit(length: usize) -> bool {
    matches!(length, 960 | 2880 | 3840)
}
fn make_sink(name: &str) -> Result<gst_app::AppSink> {
    gst::ElementFactory::make("appsink")
        .name(name)
        .property("sync", false)
        .property("async", false)
        .property("max-buffers", 4u32)
        .property("drop", false)
        .property("enable-last-sample", false)
        .build()?
        .downcast::<gst_app::AppSink>()
        .map_err(|_| anyhow::anyhow!("appsink type mismatch"))
}
fn install_sink(
    sink: &gst_app::AppSink,
    kind: CaptureKind,
    send: mpsc::Sender<CapturePacket>,
    state: Arc<Shared>,
) {
    sink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let result = (|| -> Result<()> {
                    let sample = sink.pull_sample().context("capture sample unavailable")?;
                    let buffer = sample.buffer().context("capture sample buffer missing")?;
                    let pts = buffer
                        .pts()
                        .context("native capture source PTS missing")?
                        .nseconds();
                    ensure!(pts <= MAX_PTS_NS, "capture PTS outside horizon");
                    let map = buffer
                        .map_readable()
                        .context("capture buffer not readable")?;
                    ensure!(
                        !map.is_empty() && map.len() <= MAX_CAPTURE_PAYLOAD,
                        "capture payload exceeds4MiB"
                    );
                    if kind == CaptureKind::Audio {
                        ensure!(
                            audio_unit(map.len()),
                            "PCM packet is not one 5 ms 48 kHz unit"
                        );
                    }
                    let keyframe = kind == CaptureKind::Video
                        && !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT);
                    emit_packet(
                        kind,
                        pts,
                        keyframe,
                        None,
                        map.as_slice().to_vec(),
                        &send,
                        &state,
                    )?;
                    Ok(())
                })();
                match result {
                    Ok(()) => Ok(gst::FlowSuccess::Ok),
                    Err(error) => {
                        state.fail(error);
                        Err(gst::FlowError::Error)
                    }
                }
            })
            .build(),
    );
}

fn emit_packet(
    kind: CaptureKind,
    pts: u64,
    keyframe: bool,
    recovery_after: Option<u64>,
    payload: Vec<u8>,
    send: &mpsc::Sender<CapturePacket>,
    state: &Shared,
) -> Result<()> {
    // The same values the setup reply sends (mss_media::HdrMetadata::DEFAULT).
    let payload = match state.hdr_codec {
        Some(codec) if keyframe && kind == CaptureKind::Video => mss_media::HdrMetadata::DEFAULT
            .insert_into(codec, &payload)
            .unwrap_or(payload),
        _ => payload,
    };
    ensure!(
        pts <= MAX_PTS_NS && !payload.is_empty() && payload.len() <= MAX_CAPTURE_PAYLOAD,
        "capture packet bounds invalid"
    );
    let last = if kind == CaptureKind::Video {
        &state.last_video
    } else {
        &state.last_audio
    };
    let mut last = last.lock().unwrap();
    ensure!(
        last.is_none_or(|previous| pts > previous),
        "capture PTS is not increasing"
    );
    *last = Some(pts);
    drop(last);
    let (encode_ns, (capture_ns, present_to_capture_ns)) = if kind == CaptureKind::Video {
        let mut raw_at = state.raw_at.lock().unwrap();
        (
            encode_time(&mut raw_at, pts, std::time::Instant::now()),
            take_matching(&mut state.present_at.lock().unwrap(), pts)
                .map_or((None, None), PresentTimes::spans),
        )
    } else {
        (None, (None, None))
    };
    if kind == CaptureKind::Video {
        mss_media::diagnostics::event(
            || serde_json::json!({"stage":"capture_output","pts_ns":pts,"bytes":payload.len()}),
            None,
        );
    }
    // A consumer that stalls for a moment sheds packets instead of ending the stream.
    let shed_kind = worker::Shed::kind(kind, keyframe);
    let mut shed = state.shed.lock().unwrap();
    if shed.admits(shed_kind) {
        let length = payload.len();
        let reserved = state
            .queued_bytes
            .try_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |bytes| {
                    bytes
                        .checked_add(length)
                        .filter(|total| *total <= MAX_QUEUED_BYTES)
                },
            )
            .is_ok();
        let packet = CapturePacket {
            kind,
            pts_ns: pts,
            keyframe,
            recovery_after,
            payload,
            encode_ns,
            capture_ns,
            present_to_capture_ns,
        };
        match reserved.then(|| send.try_send(packet)) {
            Some(Ok(())) => {
                shed.queued(shed_kind);
                return Ok(());
            }
            Some(Err(mpsc::error::TrySendError::Closed(_))) => {
                state
                    .queued_bytes
                    .fetch_sub(length, std::sync::atomic::Ordering::AcqRel);
                bail!("native capture consumer closed");
            }
            Some(Err(mpsc::error::TrySendError::Full(_))) => {
                state
                    .queued_bytes
                    .fetch_sub(length, std::sync::atomic::Ordering::AcqRel);
                shed.dropped(shed_kind);
            }
            None => shed.dropped(shed_kind),
        }
    }
    let ask = shed.ask_due(std::time::Instant::now());
    drop(shed);
    if ask && let Some(requester) = state.keyframe.get() {
        let _ = requester.request();
    }
    Ok(())
}

/// Drops raw entries older than `pts` and returns the time since `pts` entered the encoder.
fn encode_time(
    raw_at: &mut std::collections::VecDeque<(u64, std::time::Instant)>,
    pts: u64,
    now: std::time::Instant,
) -> Option<u64> {
    take_matching(raw_at, pts).map(|at| now.duration_since(at).as_nanos() as u64)
}
/// Drops entries older than `pts` and takes the one for `pts`, if any.
fn take_matching<T: Copy>(queue: &mut std::collections::VecDeque<(u64, T)>, pts: u64) -> Option<T> {
    while queue.front().is_some_and(|(raw, _)| *raw < pts) {
        queue.pop_front();
    }
    let (raw, value) = *queue.front()?;
    (raw == pts).then(|| {
        queue.pop_front();
        value
    })
}

fn encoded_output(video: &VideoConfig) -> Result<(gst::Element, gst::Element)> {
    let (parser_name, media, format, alignment) = match video.codec {
        VideoCodec::H264 => ("h264parse", "video/x-h264", "byte-stream", "au"),
        VideoCodec::Hevc => ("h265parse", "video/x-h265", "byte-stream", "au"),
        VideoCodec::Av1 => ("av1parse", "video/x-av1", "obu-stream", "tu"),
    };
    let parser = gst::ElementFactory::make(parser_name).build()?;
    if video.codec != VideoCodec::Av1 {
        parser.set_property("config-interval", -1i32);
    }
    let caps = gst::Caps::builder(media)
        .field_if_some(
            "profile",
            video
                .is_ten_bit()
                .then_some(if video.codec == VideoCodec::Av1 {
                    "main"
                } else {
                    "main-10"
                }),
        )
        .field("stream-format", format)
        .field("alignment", alignment)
        .build();
    Ok((
        parser,
        gst::ElementFactory::make("capsfilter")
            .property("caps", caps)
            .build()?,
    ))
}

/// The colorimetry the raw caps pin. An SDR frame converted on the CPU keeps the producer's
/// own (Gamescope tags NV12 BT.601), so videoconvert never runs a matrix over every frame.
fn pinned_colorimetry(video: &VideoConfig, gpu_convert: bool) -> Option<&'static str> {
    (video.hdr || video.full_range || gpu_convert).then(|| video.colorimetry())
}

/// The caps asked of the producer itself, before videoconvert: P010 PQ for HDR. Gamescope
/// offers P010 only then, so ten-bit SDR is converted from its 8-bit frame.
fn producer_caps(video: &VideoConfig) -> Option<gst::Caps> {
    video.hdr.then(|| {
        gst::Caps::builder("video/x-raw")
            .field("format", "P010_10LE")
            .field("colorimetry", video.colorimetry())
            .build()
    })
}

/// 4:4:4 only on the encoders that take Y444 frames: NVENC HEVC, x264 and x265.
/// Every other encoder, and ten-bit, keeps 4:2:0.
fn chroma_444(video: &VideoConfig, encoder: Option<&gst::Element>) -> bool {
    video.chroma_444
        && !video.is_ten_bit()
        && encoder
            .and_then(|e| e.factory())
            .is_some_and(|f| matches!(f.name().as_str(), "nvh265enc" | "x264enc" | "x265enc"))
}

// Preserve the negotiated capture format, including the raw diagnostics tap.
fn append_encoder(chain: &mut Vec<gst::Element>, encoder: gst::Element, y444: bool) -> Result<()> {
    if encoder
        .factory()
        .is_some_and(|f| matches!(f.name().as_str(), "av1enc" | "x265enc"))
    {
        chain.push(gst::ElementFactory::make("videoconvert").build()?);
        chain.push(
            gst::ElementFactory::make("capsfilter")
                .property(
                    "caps",
                    gst::Caps::builder("video/x-raw")
                        .field("format", if y444 { "Y444" } else { "I420" })
                        .build(),
                )
                .build()?,
        );
    }
    // Vulkan Video encoders take Vulkan images, not system memory.
    if encoder
        .factory()
        .is_some_and(|f| f.name().starts_with("vulkan"))
    {
        chain.push(gst::ElementFactory::make("vulkanupload").build()?);
    }
    chain.push(encoder);
    Ok(())
}

/// Auto's encoder, chosen by the one rule: a probe that only timed out opens
/// unprobed, a candidate that failed for certain is skipped. On the GPU path all-certain
/// failures are a GPU failure, which rebuilds onto the memory copy.
fn auto_encoder(
    video: &VideoConfig,
    gpu: bool,
    encoders: Vec<Encoder>,
    probe: impl FnMut(&VideoConfig, bool) -> Result<()>,
) -> Result<Encoder> {
    let candidates = encoders.into_iter().map(|encoder| VideoConfig {
        encoder,
        ..video.clone()
    });
    match choose_encoder(candidates, gpu, None, probe) {
        EncoderChoice::Chosen { video, .. } => Ok(video.encoder),
        EncoderChoice::CertainFailure(error) if gpu => {
            Err(GpuFailureReason::EncoderOpen.error(error))
        }
        EncoderChoice::CertainFailure(error) => Err(error.into()),
    }
}

#[cfg(test)]
#[test]
fn the_worker_opens_the_encoder_the_one_rule_chooses() {
    let vaapi = |device: &str| Encoder::Vaapi {
        device: device.into(),
    };
    let video = VideoConfig {
        width: 1236,
        ..Default::default()
    };
    let two = || vec![vaapi("/dev/dri/renderD128"), vaapi("/dev/dri/renderD129")];
    // renderD128 fails for certain, renderD129 only times out: renderD129 opens unprobed.
    let mixed = auto_encoder(&video, true, two(), |video, _| match &video.encoder {
        Encoder::Vaapi { device } if device.ends_with("128") => bail!("no VA session"),
        _ => Err(mss_media::TimedOut("encoder probe timed out").into()),
    });
    assert_eq!(mixed.unwrap(), vaapi("/dev/dri/renderD129"));
    // Every device failing for certain, or none at all, is the GPU failure.
    for encoders in [two(), Vec::new()] {
        let error =
            auto_encoder(&video, true, encoders, |_, _| bail!("no VA session")).unwrap_err();
        assert_eq!(
            error.downcast_ref::<GpuFailure>().map(|f| f.reason),
            Some(GpuFailureReason::EncoderOpen)
        );
    }
    // Memory Auto takes the same rule: a timeout opens unprobed, all-certain is no encoder.
    let memory = auto_encoder(
        &video,
        false,
        vec![Encoder::Nvenc, Encoder::Software],
        |video, _| match video.encoder {
            Encoder::Nvenc => bail!("no NVENC session"),
            _ => Err(mss_media::TimedOut("encoder probe timed out").into()),
        },
    );
    assert_eq!(memory.unwrap(), Encoder::Software);
    let error =
        auto_encoder(&video, false, vec![Encoder::Software], |_, _| bail!("no")).unwrap_err();
    assert!(error.is::<NoEncoder>() && error.downcast_ref::<GpuFailure>().is_none());
}

#[cfg(test)]
mod encoder_recovery_tests;
#[cfg(test)]
mod live_bitrate_tests;

#[cfg(test)]
mod sdr_colour_tests {
    use super::*;
    use gst_video::{
        VideoColorMatrix, VideoColorPrimaries, VideoColorRange, VideoColorimetry,
        VideoTransferFunction,
    };

    #[test]
    fn only_a_cpu_converted_limited_range_sdr_frame_keeps_the_producers_colorimetry() {
        let sdr = VideoConfig::default();
        assert_eq!(pinned_colorimetry(&sdr, false), None);
        let ten_bit = VideoConfig {
            ten_bit: true,
            ..sdr.clone()
        };
        assert_eq!(pinned_colorimetry(&ten_bit, false), None);
        assert_eq!(pinned_colorimetry(&sdr, true), Some("2:3:5:1"));
        let full = VideoConfig {
            full_range: true,
            ..sdr.clone()
        };
        assert_eq!(pinned_colorimetry(&full, false), Some("1:3:5:1"));
        let hdr = VideoConfig { hdr: true, ..sdr };
        assert_eq!(pinned_colorimetry(&hdr, false), Some("bt2100-pq"));
    }

    #[test]
    fn only_hdr_asks_the_producer_for_p010() {
        gst::init().unwrap();
        let ten_bit = VideoConfig {
            ten_bit: true,
            ..VideoConfig::default()
        };
        assert_eq!(producer_caps(&ten_bit), None);
        let hdr = VideoConfig {
            hdr: true,
            ..VideoConfig::default()
        };
        assert_eq!(
            producer_caps(&hdr).unwrap().to_string(),
            "video/x-raw, format=(string)P010_10LE, colorimetry=(string)bt2100-pq"
        );
    }

    #[test]
    fn sdr_caps_say_bt709_limited_or_full_and_ten_bit_is_p010_main10() {
        gst::init().unwrap();
        let parse =
            |video: &VideoConfig| -> VideoColorimetry { video.colorimetry().parse().unwrap() };
        let sdr = VideoConfig::default();
        let c = parse(&sdr);
        assert_eq!(
            (c.range(), c.matrix(), c.transfer(), c.primaries()),
            (
                VideoColorRange::Range16_235,
                VideoColorMatrix::Bt709,
                VideoTransferFunction::Bt709,
                VideoColorPrimaries::Bt709
            )
        );
        assert_eq!(
            parse(&VideoConfig {
                full_range: true,
                ..sdr.clone()
            })
            .range(),
            VideoColorRange::Range0_255
        );
        assert_eq!(
            VideoConfig {
                hdr: true,
                full_range: true,
                ..sdr.clone()
            }
            .colorimetry(),
            "bt2100-pq"
        );
        let profile = |video: VideoConfig| {
            encoded_output(&video)
                .unwrap()
                .1
                .property::<gst::Caps>("caps")
                .structure(0)
                .unwrap()
                .get::<&str>("profile")
                .ok()
                .map(str::to_owned)
        };
        let hevc = VideoConfig {
            codec: VideoCodec::Hevc,
            container: mss_media::VideoContainer::AnnexB,
            ..sdr.clone()
        };
        assert_eq!(profile(hevc.clone()), None);
        assert_eq!(
            profile(VideoConfig {
                ten_bit: true,
                ..hevc
            })
            .as_deref(),
            Some("main-10")
        );
        assert!(
            VideoConfig {
                ten_bit: true,
                ..sdr
            }
            .validate()
            .is_err()
        );
    }
}

fn install_encoded_clock(
    encoded_caps: &gst::Element,
    mapping: Arc<Mutex<EncoderClock>>,
    state: Arc<Shared>,
) -> Result<()> {
    let encoded_state = state;
    encoded_caps
        .static_pad("src")
        .context("encoded AU pad")?
        .add_probe(
            gst::PadProbeType::BUFFER | gst::PadProbeType::EVENT_DOWNSTREAM,
            move |_, info| {
                if let Some(event) = info.event()
                    && matches!(event.view(), gst::EventView::Segment(_))
                {
                    // Encoders may shift both segment and PTS by an artificial hour.
                    // Emit our source running-time segment after remapping each AU.
                    let segment = gst::FormattedSegment::<gst::ClockTime>::new();
                    if let Some(event) = info.event_mut() {
                        *event = gst::event::Segment::new(&segment);
                    }
                    return gst::PadProbeReturn::Ok;
                }
                let outcome = (|| -> Result<()> {
                    let Some(buffer) = info.buffer_mut() else {
                        return Ok(());
                    };
                    let encoded = buffer.pts().context("encoded AU PTS missing")?.nseconds();
                    let (pts, skipped, lost) = {
                        let mut clock = mapping.lock().unwrap();
                        let before = clock.skipped();
                        let pts = clock.encoded(encoded)?;
                        (pts, clock.skipped(), clock.skipped() > before)
                    };
                    // A lost frame may have been the encoder's reference: the receiver would
                    // build later frames on the picture before it (a closed menu stays on
                    // screen) until a key frame. Ask for one at once.
                    let keyframe = !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT);
                    encoded_state.key_frame_after_loss(lost, keyframe, std::time::Instant::now());
                    mss_media::diagnostics::event(||serde_json::json!({"stage":"encoder_clock","encoder_pts_ns":encoded,"pts_ns":pts,"skipped":skipped}),None);
                    let buffer = buffer.make_mut();
                    buffer.set_pts(gst::ClockTime::from_nseconds(pts));
                    buffer.set_dts(gst::ClockTime::from_nseconds(pts));
                    Ok(())
                })();
                if let Err(error) = outcome {
                    encoded_state.fail(error);
                    return gst::PadProbeReturn::Drop;
                }
                gst::PadProbeReturn::Ok
            },
        );
    Ok(())
}

#[cfg(test)]
mod encode_time_tests {
    #[test]
    fn encode_time_matches_raw_pts_and_skips_frames_the_encoder_dropped() {
        let start = std::time::Instant::now();
        let at = |ms| start + std::time::Duration::from_millis(ms);
        let mut raw = std::collections::VecDeque::from([(10, at(0)), (20, at(1)), (30, at(2))]);
        assert_eq!(super::encode_time(&mut raw, 20, at(5)), Some(4_000_000));
        assert_eq!(super::encode_time(&mut raw, 25, at(5)), None);
        assert_eq!(raw.len(), 1);
        assert_eq!(super::encode_time(&mut raw, 40, at(5)), None);
        assert!(raw.is_empty());
    }
    #[test]
    fn present_spans_reach_the_packet_of_their_frame_and_never_another() {
        use super::*;
        let state = Shared::default();
        let times = |arrival_ns, encoder_input_ns| PresentTimes {
            arrival_ns,
            capture_pts_ns: 5_000_000,
            encoder_input_ns,
        };
        {
            let mut present = state.present_at.lock().unwrap();
            push_bounded(&mut present, 20, times(1_000_000, Some(9_000_000)));
            push_bounded(&mut present, 40, times(2_000_000, None));
        }
        let (send, mut packets) = mpsc::channel(4);
        for pts in [10, 20, 30, 40] {
            emit_packet(
                CaptureKind::Video,
                pts,
                pts == 10,
                None,
                vec![1],
                &send,
                &state,
            )
            .unwrap();
        }
        let spans: Vec<_> = std::iter::from_fn(|| packets.try_recv().ok())
            .map(|p| (p.pts_ns, p.capture_ns, p.present_to_capture_ns))
            .collect();
        assert_eq!(
            spans,
            [
                // No present time for this frame (cursor damage or an older compositor).
                (10, None, None),
                (20, Some(8_000_000), Some(4_000_000)),
                (30, None, None),
                // Never reached the encoder input probe: present to capture only.
                (40, None, Some(3_000_000)),
            ]
        );
    }
}

#[cfg(test)]
mod shed_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn a_full_queue_sheds_video_to_the_next_key_frame_instead_of_failing() {
        let asks = Arc::new(AtomicUsize::new(0));
        let state = Shared::default();
        let counter = asks.clone();
        let _ = state.keyframe.set(KeyframeRequester::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }));
        let (send, mut packets) = mpsc::channel(2);
        let emit =
            |kind, pts, keyframe| emit_packet(kind, pts, keyframe, None, vec![1], &send, &state);
        emit(CaptureKind::Video, 1, true).unwrap();
        emit(CaptureKind::Video, 2, false).unwrap();
        // Full: the delta frame and the audio are dropped, a key frame is asked for once.
        emit(CaptureKind::Video, 3, false).unwrap();
        emit(CaptureKind::Audio, 1, false).unwrap();
        assert_eq!(asks.load(Ordering::Relaxed), 1);
        packets.try_recv().unwrap();
        packets.try_recv().unwrap();
        // Room again, but a delta frame cannot be decoded before the next key frame.
        emit(CaptureKind::Video, 4, false).unwrap();
        emit(CaptureKind::Audio, 2, false).unwrap();
        emit(CaptureKind::Video, 5, true).unwrap();
        let queued: Vec<_> = std::iter::from_fn(|| packets.try_recv().ok())
            .map(|p| (p.kind, p.pts_ns))
            .collect();
        assert_eq!(queued, [(CaptureKind::Audio, 2), (CaptureKind::Video, 5)]);
        assert!(state.check().is_ok());
        assert_eq!(asks.load(Ordering::Relaxed), 1);
        drop(packets);
        assert!(emit(CaptureKind::Video, 6, true).is_err());
    }
    #[test]
    fn lost_frames_ask_for_a_key_frame_at_most_every_half_second() {
        let asks = Arc::new(AtomicUsize::new(0));
        let state = Shared::default();
        let counter = asks.clone();
        let _ = state.keyframe.set(KeyframeRequester::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }));
        let count = || asks.load(Ordering::Relaxed);
        let start = std::time::Instant::now();
        let at = |ms| start + std::time::Duration::from_millis(ms);
        // An encoder that loses every frame at 120 fps for a second.
        for frame in 0..120 {
            state.key_frame_after_loss(
                true,
                false,
                start + std::time::Duration::from_micros(frame * 8_333),
            );
        }
        assert_eq!(count(), 2);
        // The first loss after a quiet spell asks at once.
        state.key_frame_after_loss(true, false, at(3_000));
        assert_eq!(count(), 3);
        // A loss inside the half second is asked for when it ends, on the next AU.
        state.key_frame_after_loss(true, false, at(3_100));
        state.key_frame_after_loss(false, false, at(3_400));
        assert_eq!(count(), 3);
        state.key_frame_after_loss(false, false, at(3_500));
        assert_eq!(count(), 4);
        // A key frame that arrives first repairs it: no ask.
        state.key_frame_after_loss(true, false, at(3_600));
        state.key_frame_after_loss(false, true, at(3_650));
        state.key_frame_after_loss(false, false, at(4_200));
        assert_eq!(count(), 4);
        // A lost frame just before a key frame needs nothing either.
        state.key_frame_after_loss(true, true, at(9_000));
        assert_eq!(count(), 4);
    }
}
