//! Game-streaming player: audio and video are independent, each played as soon
//! as it is ready (Moonlight-style methodology, independently implemented).
//!
//! - Audio goes straight from the receive path into [`LiveAudio`].
//! - SDR uses NV12 textures. HDR decodes to ten-bit P010; the window's GPU
//!   converts it to RGB for the Vulkan HDR10 swapchain, PQ coding unchanged.
//! - Frame pacing follows the latency profile:
//!   * Low / Balanced: newest frame immediately without renderer vsync (the
//!     Wayland compositor shows it at its next refresh; X11 may tear, set
//!     MYGS_VSYNC=1 there). Balanced differs from Low in its audio cushion;
//!   * Quality: frames released on their source cadence against a smoothed
//!     arrival offset plus one frame of buffer, on vsync (smoothest motion).
//! - `streaming.vsync` and `streaming.vrr` ([`super::vsync`]) choose the vsync wait;
//!   with adaptive sync every profile presents each frame as it arrives.
use super::live_audio::{LatencyProfile, LiveAudio};
use super::vsync;
use super::zero_copy;
use anyhow::{Context, Result, bail, ensure};
use gstreamer as gst;
use gstreamer_app as app;
use gstreamer_video::{self as video, prelude::*};
use mss_media::VideoCodec;
use mss_window::{HdrPresenter, Nv12, Presenter, SurfaceLease};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

// Both caps filters require ST 2084 and BT.2020 in system memory. No RGB
// conversion happens here: a hardware decoder's P010 passes through, and
// videoconvert only repacks a software decoder's I420_10LE into P010; its
// default dither would move those codes by one.
const HDR_CONVERSION: &str = "video/x-raw,format=(string){P010_10LE,I420_10LE},colorimetry=bt2100-pq ! videoconvert name=vconvert n-threads=4 dither=none ! video/x-raw,format=P010_10LE,colorimetry=bt2100-pq";

const MAX_DECODED: usize = 6;
/// A decoder error rebuilds the pipeline at most this many times per window, then ends.
const REBUILDS: usize = 3;
const REBUILD_WINDOW: Duration = Duration::from_secs(60);
/// The same for restarts of a decoder that is too slow, but these never end the stream. One
/// at 55 of 60 fps falls behind about every 13 s.
const SLOW_WINDOW: Duration = Duration::from_secs(120);
type FrameHook = Arc<dyn Fn() + Send + Sync>;
type Frames = Arc<Mutex<VecDeque<Decoded>>>;

/// Record a rebuild at `now` if the window still has room for one.
fn rebuild_allowed(history: &mut VecDeque<Instant>, window: Duration, now: Instant) -> bool {
    history.retain(|at| now.duration_since(*at) < window);
    let allowed = history.len() < REBUILDS;
    if allowed {
        history.push_back(now);
    }
    allowed
}

/// What a decoder error leads to.
#[derive(Debug, PartialEq)]
enum Step {
    /// Rebuild the pipeline with the same decoder.
    Rebuild,
    /// The decoder used its rebuilds: continue with the next one of the order.
    Next(&'static str),
    /// No decoder is left for this codec.
    GiveUp,
}

/// `next` finds the decoder that takes over (none: decodebin picked the current one, or no
/// later one plays this mode). Each decoder gets its own rebuild budget.
fn recovery_step(
    history: &mut VecDeque<Instant>,
    now: Instant,
    next: impl FnOnce() -> Option<&'static str>,
) -> Step {
    if rebuild_allowed(history, REBUILD_WINDOW, now) {
        return Step::Rebuild;
    }
    match next() {
        Some(name) => {
            history.clear();
            history.push_back(now);
            Step::Next(name)
        }
        None => Step::GiveUp,
    }
}

/// A stream.format naming the codec a running decoder already plays needs no rebuild: the
/// decoder carries on at the new stream's key frame.
fn keeps_decoder(halted: bool, current: u8, codec: VideoCodec) -> bool {
    !halted && current == codec as u8
}

/// Encoded frames waiting for the decoder before it counts as behind.
const MAX_WAITING: u64 = 64;
/// A decoder that opens, or a stall, fills the queue too, and drains it again.
const BEHIND_FOR: Duration = Duration::from_secs(1);

/// Where the received video goes, replaced when the pipeline is rebuilt.
struct Source {
    video: app::AppSrc,
    /// Pictures decoded before this pipeline started.
    decoded_before: u64,
    /// When the queue was last seen full and not draining, with its length and the pictures
    /// decoded by then.
    full_since: Option<(Instant, u64, u64)>,
}
impl Source {
    fn new(video: app::AppSrc, decoded: &AtomicU64) -> Self {
        Self {
            video,
            decoded_before: decoded.load(Relaxed),
            full_since: None,
        }
    }
    /// The decoder plays, but the queue stayed full for a while without getting shorter. One
    /// that decodes nothing at all is the watchdog's business, not slow.
    fn behind(&mut self, waiting: u64, decoded: u64, now: Instant) -> bool {
        if waiting < MAX_WAITING || decoded <= self.decoded_before {
            self.full_since = None;
            return false;
        }
        let (since, before, played) = *self.full_since.get_or_insert((now, waiting, decoded));
        if now.duration_since(since) < BEHIND_FOR {
            return false;
        }
        if waiting < before || decoded == played {
            self.full_since = Some((now, waiting, decoded));
            return false;
        }
        true
    }
}

struct Decoded {
    at: Instant,
    pts: u64,
    sample: gst::Sample,
}

/// Thread-safe media entry points for the network receive task.
#[derive(Clone)]
pub struct LiveInput {
    /// Replaced in place when a decoder error rebuilds the pipeline.
    video: Arc<Mutex<Source>>,
    decoded: Arc<AtomicU64>,
    restarts: Arc<AtomicU64>,
    /// The decoder fell behind: the player drops the backlog with a rebuild.
    behind: Arc<AtomicBool>,
    /// Video is dropped: the decoder gave up or a codec change waits for its rebuild.
    halted: Arc<AtomicBool>,
    /// The codec the host changed to, taken by the player on its thread.
    wanted: Arc<Mutex<Option<VideoCodec>>>,
    /// The codec the decoder plays, as `VideoCodec as u8`.
    codec: Arc<AtomicU8>,
    hdr: bool,
    audio: Arc<LiveAudio>,
    color_range: Arc<Mutex<Option<super::color_range::Repair>>>,
    last_video_pts: Arc<AtomicU64>,
    pushed_at: Arc<Mutex<VecDeque<(u64, Instant)>>>,
    max_au: Arc<AtomicU64>,
}
impl LiveInput {
    pub fn push_video(&self, payload: Vec<u8>, pts_ns: u64) -> Result<()> {
        ensure!(
            !payload.is_empty() && payload.len() <= 4 * 1024 * 1024,
            "invalid encoded access unit size"
        );
        let mut source = self
            .video
            .lock()
            .map_err(|_| anyhow::anyhow!("video source poisoned"))?;
        // Read under the lock: a decoder that gives up stops its pipeline while holding it.
        if self.halted.load(Relaxed) {
            return Ok(());
        }
        let waiting = source.video.current_level_buffers();
        if source.behind(waiting, self.decoded.load(Relaxed), Instant::now()) {
            self.halted.store(true, Relaxed);
            self.behind.store(true, Relaxed);
            return Ok(());
        }
        let last = self.last_video_pts.swap(pts_ns, Relaxed);
        ensure!(
            last == u64::MAX || pts_ns >= last,
            "video timestamps moved backwards"
        );
        if let Ok(mut repair) = self.color_range.lock()
            && let Some(repair) = repair.as_mut()
        {
            repair.input(&payload, pts_ns);
        }
        self.max_au.fetch_max(payload.len() as u64, Relaxed);
        let mut buffer = gst::Buffer::from_mut_slice(payload);
        buffer
            .get_mut()
            .context("new buffer not writable")?
            .set_pts(gst::ClockTime::from_nseconds(pts_ns));
        if let Ok(mut pushed) = self.pushed_at.lock() {
            pushed.push_back((pts_ns, Instant::now()));
            while pushed.len() > 64 {
                pushed.pop_front();
            }
        }
        source.video.push_buffer(buffer)?;
        mss_media::diagnostics::event(
            || serde_json::json!({"stage":"player_input_accepted","pts_ns":pts_ns}),
            None,
        );
        Ok(())
    }
    /// How many times a decoder error rebuilt the pipeline; each needs a key frame.
    pub fn decoder_restarts(&self) -> u64 {
        self.restarts.load(Relaxed)
    }
    /// The host changed the stream's codec (or restarted it after this decoder gave up):
    /// video is dropped until the player rebuilt its decoder, which then needs a key frame.
    /// The same codec on a running decoder changes nothing.
    pub fn change_codec(&self, codec: VideoCodec, hdr: Option<bool>) -> Result<()> {
        ensure!(
            hdr.is_none_or(|hdr| hdr == self.hdr) && !(self.hdr && codec == VideoCodec::H264),
            "HDR cannot change in a running stream"
        );
        if keeps_decoder(self.halted.load(Relaxed), self.codec.load(Relaxed), codec) {
            return Ok(());
        }
        self.halted.store(true, Relaxed);
        *self
            .wanted
            .lock()
            .map_err(|_| anyhow::anyhow!("video source poisoned"))? = Some(codec);
        Ok(())
    }
    pub fn push_audio(&self, pcm: &[u8]) -> Result<()> {
        self.audio.push(pcm)
    }
    pub fn audio(&self) -> &LiveAudio {
        &self.audio
    }
}

struct Pacer {
    /// Smoothed minimum of (decode time - source pts), in ns.
    base: Option<i128>,
    last_update: Option<Instant>,
    frame_ns: i128,
}
impl Pacer {
    fn observe(&mut self, at: Instant, origin: Instant, pts: u64) {
        let d = at.duration_since(origin).as_nanos() as i128 - pts as i128;
        let now = at;
        self.base = Some(match (self.base, self.last_update) {
            (Some(base), Some(last)) => {
                // Let the floor creep up 1 ms/s so clock drift and a one-off
                // early outlier cannot pin the buffer forever.
                let creep = now.duration_since(last).as_nanos() as i128 / 1000;
                d.min(base + creep)
            }
            _ => d,
        });
        self.last_update = Some(now);
    }
    fn due(&self, origin: Instant, now: Instant, pts: u64) -> bool {
        let Some(base) = self.base else { return true };
        let now = now.duration_since(origin).as_nanos() as i128;
        now >= pts as i128 + base + self.frame_ns
    }
}

/// The vsync interval for this process's settings, `MYGS_VSYNC` first.
fn vsync_interval(profile: LatencyProfile, refresh_millihz: Option<u32>) -> i32 {
    vsync::interval(
        std::env::var("MYGS_VSYNC")
            .ok()
            .and_then(|v| v.parse::<i32>().ok()),
        vsync::presentation(),
        profile == LatencyProfile::Quality,
        refresh_millihz,
    )
}

enum Output {
    Sdr(Presenter),
    Hdr(HdrPresenter),
}

pub struct LivePlayer {
    pipeline: gst::Pipeline,
    codec: VideoCodec,
    hdr: bool,
    /// The decoder element in use; none lets decodebin pick.
    decoder: Option<&'static str>,
    /// No decoder is left for the codec; the caller takes it once.
    gave_up: bool,
    /// The decoder is asked for dmabuf frames; cleared for good by the first failure.
    zero_copy: bool,
    /// The dmabuf frame on screen: the texture shows its memory, so it stays alive.
    shown: Option<gst::Sample>,
    rebuilds: VecDeque<Instant>,
    /// Restarts of a decoder that fell behind, and the search for one that is faster.
    slow_restarts: VecDeque<Instant>,
    faster: Option<mpsc::Receiver<Option<&'static str>>>,
    /// The slow decoder (and its zero copy) that a faster one replaced: better than none.
    slow_but_works: Option<(Option<&'static str>, bool)>,
    /// The faster one failed in this stream: the search would find it again.
    faster_failed: bool,
    /// No decoder left here keeps up; the caller takes it once.
    too_slow: bool,
    input: LiveInput,
    frames: Frames,
    hook: Arc<Mutex<Option<FrameHook>>>,
    presenter: Option<Output>,
    /// Quality's PTS pacing; off with adaptive sync, which shows frames at arrival.
    paced: bool,
    pacer: Pacer,
    origin: Instant,
    presented: AtomicU64,
    decoded: Arc<AtomicU64>,
    superseded: Arc<AtomicU64>,
    stopped: bool,
    timing: Option<VideoTiming>,
    stats_visible: bool,
    stats_decode: (f64, u64),
}
/// Opt-in (MYGS_AUDIO_STATS, or [`enable_video_timing`]) client video latency: access unit
/// pushed -> decoded (decode) -> handed to the GPU (present; the presentation call returned).
#[derive(Default)]
struct VideoTiming {
    window: Option<Instant>,
    frames: u32,
    decode_total: f64,
    decode_max: f64,
    present_total: f64,
    present_max: f64,
    au_to_present_total: f64,
    au_to_present_max: f64,
}
static VIDEO_TIMING: AtomicBool = AtomicBool::new(false);
/// Print the `MyGS video stats` line without `MYGS_AUDIO_STATS` (a local stream).
pub fn enable_video_timing() {
    VIDEO_TIMING.store(true, Relaxed);
}
impl VideoTiming {
    /// One presented frame: `decode` and `present` in ms. Returns the window's line when due;
    /// `extra` is appended to it.
    fn add(
        &mut self,
        decode: f64,
        present: f64,
        now: Instant,
        extra: impl FnOnce() -> String,
    ) -> Option<String> {
        self.frames += 1;
        self.decode_total += decode;
        self.decode_max = self.decode_max.max(decode);
        self.present_total += present;
        self.present_max = self.present_max.max(present);
        self.au_to_present_total += decode + present;
        self.au_to_present_max = self.au_to_present_max.max(decode + present);
        let start = *self.window.get_or_insert(now);
        if now.duration_since(start).as_secs() < 5 {
            return None;
        }
        let n = f64::from(self.frames);
        let line = format!(
            "MyGS video stats: fps={:.1} decode_mean={:.1}ms decode_max={:.1}ms au_to_present_mean={:.1}ms max={:.1}ms {} present_mean={:.2}ms present_max={:.2}ms",
            n / now.duration_since(start).as_secs_f64(),
            self.decode_total / n,
            self.decode_max,
            self.au_to_present_total / n,
            self.au_to_present_max,
            extra(),
            self.present_total / n,
            self.present_max,
        );
        *self = Self {
            window: Some(now),
            ..Default::default()
        };
        Some(line)
    }
}

fn colorspace(c: &video::VideoColorimetry) -> u32 {
    use sdl3::sys::pixels::*;
    let full = c.range() == video::VideoColorRange::Range0_255;
    let space = match c.matrix() {
        video::VideoColorMatrix::Bt601 => {
            if full {
                SDL_COLORSPACE_BT601_FULL
            } else {
                SDL_COLORSPACE_BT601_LIMITED
            }
        }
        video::VideoColorMatrix::Bt2020 => SDL_COLORSPACE_BT2020_LIMITED,
        _ => {
            if full {
                SDL_COLORSPACE_BT709_FULL
            } else {
                SDL_COLORSPACE_BT709_LIMITED
            }
        }
    };
    space.0
}

/// What the HDR presenter's shader converts: limited-range BT.2020 PQ P010.
fn is_p010_pq(info: &video::VideoInfo) -> bool {
    let c = info.colorimetry();
    info.format() == video::VideoFormat::P01010le
        && c.transfer() == video::VideoTransferFunction::Smpte2084
        && c.primaries() == video::VideoColorPrimaries::Bt2020
        && c.matrix() == video::VideoColorMatrix::Bt2020
        && c.range() == video::VideoColorRange::Range16_235
}

/// `decoder` names the element to use; none lets decodebin rank the installed ones.
/// `zero_copy` asks the decoder for dmabuf frames instead of system memory.
fn pipeline_description(
    codec: VideoCodec,
    hdr: bool,
    decoder: Option<&str>,
    zero_copy: bool,
) -> (&'static str, String) {
    let (caps, parser) = match codec {
        VideoCodec::H264 => (
            "video/x-h264,stream-format=byte-stream,alignment=au",
            "h264parse",
        ),
        VideoCodec::Hevc => (
            "video/x-h265,stream-format=byte-stream,alignment=au",
            "h265parse",
        ),
        VideoCodec::Av1 => (
            "video/x-av1,stream-format=obu-stream,alignment=tu",
            "av1parse",
        ),
    };
    // The filter carries the converter's name: the H264 range repair works on its pad.
    let direct = format!("capsfilter name=vconvert caps=\"{}\"", zero_copy::CAPS);
    let conversion = if zero_copy {
        &direct
    } else if hdr {
        HDR_CONVERSION
    } else {
        // A 4:4:4 stream keeps its chroma as RGBA; every other one is NV12.
        "videoconvert name=vconvert ! video/x-raw,format={NV12,RGBA}"
    };
    let decoder = decoder.unwrap_or("decodebin");
    let description = format!(
        "appsrc name=vsrc is-live=true format=time block=false ! {parser} name=vparser ! {decoder} name=decoder ! {conversion} ! appsink name=vsink sync=false max-buffers=2 drop=false wait-on-eos=false"
    );
    (caps, description)
}

pub(super) fn decode_pipeline(
    codec: VideoCodec,
    hdr: bool,
    decoder: Option<&str>,
    zero_copy: bool,
) -> Result<(gst::Pipeline, app::AppSrc, app::AppSink)> {
    let (caps, description) = pipeline_description(codec, hdr, decoder, zero_copy);
    let pipeline = gst::parse::launch(&description)?
        .downcast::<gst::Pipeline>()
        .map_err(|_| anyhow::anyhow!("player is not a pipeline"))?;
    super::decoder_policy::install(&pipeline, codec);
    let video = pipeline
        .by_name("vsrc")
        .context("video source missing")?
        .downcast::<app::AppSrc>()
        .map_err(|_| anyhow::anyhow!("invalid video appsrc"))?;
    video.set_caps(Some(&caps.parse::<gst::Caps>()?));
    video.set_max_bytes(16 * 1024 * 1024);
    video.set_max_buffers(MAX_WAITING);
    video.set_block(false);
    // Never drop encoded reference frames silently. These limits only signal: a full queue
    // still takes buffers, so `Source::behind` bounds it.
    video.set_leaky_type(app::AppLeakyType::None);
    let sink = pipeline
        .by_name("vsink")
        .context("video sink missing")?
        .downcast::<app::AppSink>()
        .map_err(|_| anyhow::anyhow!("invalid video appsink"))?;
    Ok((pipeline, video, sink))
}

/// The decode pipeline for a stream, its frame callbacks attached, not yet playing.
#[allow(clippy::too_many_arguments)]
fn video_pipeline(
    codec: VideoCodec,
    hdr: bool,
    decoder: Option<&str>,
    zero_copy: bool,
    frames: &Frames,
    hook: &Arc<Mutex<Option<FrameHook>>>,
    superseded: &Arc<AtomicU64>,
    decoded: &Arc<AtomicU64>,
) -> Result<(
    gst::Pipeline,
    app::AppSrc,
    Option<super::color_range::Repair>,
)> {
    let (pipeline, video, sink) = decode_pipeline(codec, hdr, decoder, zero_copy)?;
    let color_range = if codec == VideoCodec::H264 {
        super::color_range::Repair::new(&pipeline)
            .map_err(|e| eprintln!("MyGS H264 range correction unavailable: {e}"))
            .ok()
    } else {
        None
    };
    let frames = frames.clone();
    let hook = hook.clone();
    let superseded = superseded.clone();
    let decoded = decoded.clone();
    sink.set_callbacks(
        app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                decoded.fetch_add(1, Relaxed);
                let pts = sample.buffer().and_then(|b| b.pts()).map(|p| p.nseconds());
                mss_media::diagnostics::event(
                    || serde_json::json!({"stage":"decoded","pts_ns":pts}),
                    None,
                );
                {
                    let mut q = frames.lock().map_err(|_| gst::FlowError::Error)?;
                    q.push_back(Decoded {
                        at: Instant::now(),
                        pts: pts.unwrap_or(0),
                        sample,
                    });
                    while q.len() > MAX_DECODED {
                        q.pop_front();
                        superseded.fetch_add(1, Relaxed);
                    }
                }
                if let Ok(hook) = hook.lock()
                    && let Some(hook) = hook.as_ref()
                {
                    hook();
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    Ok((pipeline, video, color_range))
}

impl LivePlayer {
    /// `audio_channels` is the negotiated layout: 2, 6 (5.1) or 8 (7.1).
    pub fn start(codec: VideoCodec, profile: LatencyProfile, audio_channels: u8) -> Result<Self> {
        Self::build(codec, None, profile, audio_channels, None)
    }
    /// Call present_pending/check_error on the window's creating thread.
    pub fn start_with_window(
        codec: VideoCodec,
        surface: SurfaceLease,
        profile: LatencyProfile,
        audio_channels: u8,
    ) -> Result<Self> {
        let refresh = surface.refresh_millihz();
        Self::build(
            codec,
            Some(Output::Sdr(match zero_copy::setting() {
                zero_copy::ZeroCopy::Off => surface.create_presenter()?,
                zero_copy::ZeroCopy::Auto => surface.create_gl_presenter()?,
            })),
            profile,
            audio_channels,
            refresh,
        )
    }
    /// Play negotiated HDR10 using a ten-bit Wayland Vulkan swapchain.
    pub fn start_hdr_with_window(
        codec: VideoCodec,
        surface: SurfaceLease,
        profile: LatencyProfile,
        audio_channels: u8,
    ) -> Result<Self> {
        ensure!(
            codec != VideoCodec::H264,
            "HDR playback requires HEVC Main 10 or AV1 Main 10"
        );
        let refresh = surface.refresh_millihz();
        // The HDR swapchain has FIFO or no wait; adaptive sync takes the no-wait mode.
        let vsync = vsync_interval(profile, refresh) == 1;
        Self::build(
            codec,
            Some(Output::Hdr(surface.create_hdr_presenter(vsync)?)),
            profile,
            audio_channels,
            refresh,
        )
    }

    fn build(
        codec: VideoCodec,
        mut presenter: Option<Output>,
        profile: LatencyProfile,
        audio_channels: u8,
        refresh_millihz: Option<u32>,
    ) -> Result<Self> {
        mss_media::diagnostics::init();
        gst::init()?;
        let hdr = matches!(presenter, Some(Output::Hdr(_)));
        let audio = Arc::new(LiveAudio::open(profile, audio_channels)?);
        let frames: Frames = Arc::default();
        let hook: Arc<Mutex<Option<FrameHook>>> = Arc::default();
        let superseded = Arc::new(AtomicU64::new(0));
        let decoded = Arc::new(AtomicU64::new(0));
        let setting = zero_copy::setting();
        let decoder = super::decoder_probe::chosen(codec, hdr);
        let plan = zero_copy::plan(
            setting,
            hdr,
            match &mut presenter {
                Some(Output::Sdr(presenter)) if setting == zero_copy::ZeroCopy::Auto => {
                    Some(presenter.dmabuf_import().map_err(|e| format!("{e:#}")))
                }
                Some(_) => Some(Ok(())),
                None => None,
            },
            decoder,
            decoder.is_some_and(zero_copy::decoder_offers_dmabuf),
        );
        if setting == zero_copy::ZeroCopy::Auto {
            match &plan {
                Ok(()) => eprintln!("MyGS video: zero copy on"),
                Err(reason) => eprintln!("MyGS video: zero copy not used: {reason}"),
            }
        }
        let zero_copy = plan.is_ok();
        let (pipeline, video, color_range) = video_pipeline(
            codec,
            hdr,
            decoder,
            zero_copy,
            &frames,
            &hook,
            &superseded,
            &decoded,
        )?;
        let choice = vsync::presentation();
        let interval = vsync_interval(profile, refresh_millihz);
        if presenter.is_some() && vsync::display_slower(refresh_millihz, choice.stream_millihz) {
            eprintln!(
                "MyGS video: display refresh {} mHz is below the stream rate {} mHz",
                refresh_millihz.unwrap_or(0),
                choice.stream_millihz.unwrap_or(0)
            );
        }
        if let Some(Output::Sdr(presenter)) = &mut presenter {
            let applied = if interval == -1 {
                presenter.request_adaptive_sync()
            } else {
                presenter.set_vsync(interval)
            };
            if let Err(error) = applied {
                eprintln!("MyGS video: {error}");
            }
        }
        pipeline
            .set_state(gst::State::Playing)
            .context("start video decoding")?;
        let frame_ns = 1_000_000_000 / 60;
        Ok(Self {
            pipeline,
            codec,
            hdr,
            decoder,
            gave_up: false,
            zero_copy,
            shown: None,
            rebuilds: VecDeque::new(),
            slow_restarts: VecDeque::new(),
            faster: None,
            slow_but_works: None,
            faster_failed: false,
            too_slow: false,
            input: LiveInput {
                video: Arc::new(Mutex::new(Source::new(video, &decoded))),
                decoded: decoded.clone(),
                restarts: Arc::default(),
                behind: Arc::default(),
                halted: Arc::default(),
                wanted: Arc::default(),
                codec: Arc::new(AtomicU8::new(codec as u8)),
                hdr,
                audio,
                color_range: Arc::new(Mutex::new(color_range)),
                last_video_pts: Arc::new(AtomicU64::new(u64::MAX)),
                pushed_at: Arc::default(),
                max_au: Arc::default(),
            },
            frames,
            hook,
            presenter,
            paced: profile == LatencyProfile::Quality && interval != -1,
            pacer: Pacer {
                base: None,
                last_update: None,
                frame_ns,
            },
            origin: Instant::now(),
            presented: AtomicU64::new(0),
            decoded,
            superseded,
            stopped: false,
            stats_visible: false,
            stats_decode: (0., 0),
            timing: (VIDEO_TIMING.load(Relaxed) || std::env::var_os("MYGS_AUDIO_STATS").is_some())
                .then(VideoTiming::default),
        })
    }
    pub fn input(&self) -> LiveInput {
        self.input.clone()
    }
    /// Called (from the decoder thread) after each decoded frame is queued.
    pub fn on_frame(&self, hook: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut slot) = self.hook.lock() {
            *slot = Some(Arc::new(hook));
        }
    }
    /// A decoding error rebuilds the pipeline in place (the receive path asks for a key
    /// frame, see [`LiveInput::decoder_restarts`]); past the rebuild budget the next decoder
    /// of the order takes over, and after the last one see [`Self::take_decoder_gave_up`].
    pub fn check_error(&mut self) -> Result<()> {
        let wanted = self.input.wanted.lock().ok().and_then(|mut w| w.take());
        if let Some(codec) = wanted
            && !self.stopped
        {
            self.set_codec(codec);
        }
        if !self.stopped {
            self.take_faster_decoder();
        }
        if self.input.behind.swap(false, Relaxed) && !self.stopped {
            self.fell_behind();
            match self.rebuild() {
                Ok(()) => self.input.halted.store(false, Relaxed),
                Err(error) => self.give_up(&format!("{error:#}")),
            }
        }
        if let Some(bus) = self.pipeline.bus() {
            for message in bus.iter_timed(gst::ClockTime::ZERO) {
                match message.view() {
                    gst::MessageView::Error(error) => {
                        let reason = format!(
                            "playback {}: {}",
                            error
                                .src()
                                .map(|s| s.path_string().to_string())
                                .unwrap_or_default(),
                            error.error()
                        );
                        if self.zero_copy && !self.stopped {
                            self.leave_zero_copy(&reason);
                            return Ok(());
                        }
                        if self.stopped {
                            bail!("video decoding failed while stopping: {reason}");
                        }
                        // Before the search below, which can hang in a GPU driver.
                        super::decoder_probe::doubt_passes();
                        let (codec, hdr, decoder) = (self.codec, self.hdr, self.decoder);
                        match recovery_step(&mut self.rebuilds, Instant::now(), || {
                            super::decoder_probe::next_working(codec, hdr, decoder?)
                        }) {
                            Step::Rebuild => {
                                eprintln!("MyGS video: restarting the decoder after {reason}")
                            }
                            Step::Next(name) => {
                                eprintln!("MyGS video: decoder {name} takes over after {reason}");
                                self.decoder = Some(name);
                                self.reset_slowness();
                            }
                            Step::GiveUp => match self.slow_but_works.take() {
                                Some(slow) => {
                                    eprintln!(
                                        "MyGS video: back to the slow decoder after {reason}"
                                    );
                                    (self.decoder, self.zero_copy) = slow;
                                    self.rebuilds.clear();
                                    self.reset_slowness();
                                    self.faster_failed = true;
                                    self.too_slow = true;
                                }
                                None => {
                                    self.give_up(&reason);
                                    return Ok(());
                                }
                            },
                        }
                        match self.rebuild() {
                            // The failed decoder may also have fallen behind during the search. A
                            // codec change that waits keeps the video dropped until it is applied.
                            Ok(()) => {
                                if self.input.wanted.lock().is_ok_and(|w| w.is_none()) {
                                    self.input.halted.store(false, Relaxed);
                                }
                            }
                            Err(error) => self.give_up(&format!("{error:#}")),
                        }
                        return Ok(());
                    }
                    gst::MessageView::Latency(..) => {
                        let _ = self.pipeline.recalculate_latency();
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
    /// Automatic fallback: the stream continues on the system-memory pipeline (after
    /// the key frame every rebuild asks for) and zero copy is not tried again.
    fn leave_zero_copy(&mut self, reason: &str) {
        eprintln!("MyGS video: zero copy failed, using system memory: {reason}");
        self.zero_copy = false;
        if let Err(error) = self.rebuild() {
            self.give_up(&format!("{error:#}"));
        }
    }
    /// The backlog is dropped by the rebuild that follows. After three of those in a short
    /// time a faster decoder is looked for, which can take seconds, while this one plays on.
    fn fell_behind(&mut self) {
        eprintln!("MyGS video: the decoder fell behind the stream, dropping its backlog");
        if self.faster.is_some()
            || rebuild_allowed(&mut self.slow_restarts, SLOW_WINDOW, Instant::now())
        {
            return;
        }
        self.slow_restarts.clear();
        super::decoder_probe::doubt_passes();
        // Without a named decoder decodebin picked it, and there is no next one.
        let Some(current) = self.decoder.filter(|_| !self.faster_failed) else {
            self.too_slow = true;
            return;
        };
        let (codec, hdr) = (self.codec, self.hdr);
        let (send, receive) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(super::decoder_probe::next_working(codec, hdr, current));
        });
        self.faster = Some(receive);
    }
    /// The search's answer, if it is in. One that does not start leaves the slow decoder.
    fn take_faster_decoder(&mut self) {
        let found = match self.faster.as_ref().map(|search| search.try_recv()) {
            None | Some(Err(mpsc::TryRecvError::Empty)) => return,
            Some(Ok(found)) => found,
            Some(Err(mpsc::TryRecvError::Disconnected)) => None,
        };
        self.faster = None;
        let Some(name) = found else {
            self.too_slow = true;
            return;
        };
        eprintln!("MyGS video: decoder {name} takes over from one that is too slow");
        let previous = (self.decoder, self.zero_copy);
        self.decoder = Some(name);
        self.zero_copy &= zero_copy::decoder_offers_dmabuf(name);
        let mut rebuilt = self.rebuild();
        if let Err(error) = &rebuilt {
            eprintln!("MyGS video: decoder {name} did not start: {error:#}");
            (self.decoder, self.zero_copy) = previous;
            self.too_slow = true;
            self.faster_failed = true;
            rebuilt = self.rebuild();
        } else {
            self.rebuilds.clear();
            self.slow_but_works = Some(previous);
        }
        if let Err(error) = rebuilt {
            self.give_up(&format!("{error:#}"));
        }
    }
    /// Forget everything about how fast the replaced decoder was.
    fn reset_slowness(&mut self) {
        self.slow_restarts.clear();
        self.faster = None;
        self.too_slow = false;
        self.input.behind.store(false, Relaxed);
    }
    /// The codec no decoder here keeps up with, once each time that shows. Video plays on.
    pub fn take_decoder_too_slow(&mut self) -> Option<VideoCodec> {
        std::mem::take(&mut self.too_slow).then_some(self.codec)
    }
    /// Video stops here: the caller asks the host for another codec or ends the stream.
    fn give_up(&mut self, reason: &str) {
        eprintln!("MyGS video: no decoder left for {:?}: {reason}", self.codec);
        {
            let _source = self.input.video.lock();
            self.input.halted.store(true, Relaxed);
            let _ = self.pipeline.set_state(gst::State::Null);
        }
        self.gave_up = true;
        super::decoder_probe::doubt_passes();
        self.reset_slowness();
    }
    /// True once after the last decoder for the codec failed; video is dropped from then
    /// until [`LiveInput::change_codec`].
    pub fn take_decoder_gave_up(&mut self) -> bool {
        std::mem::take(&mut self.gave_up)
    }
    /// Video is being dropped: the decoder gave up or a codec change is not applied yet.
    pub fn decoder_halted(&self) -> bool {
        self.input.halted.load(Relaxed)
    }
    fn set_codec(&mut self, codec: VideoCodec) {
        self.codec = codec;
        self.input.codec.store(codec as u8, Relaxed);
        self.decoder = super::decoder_probe::chosen(codec, self.hdr);
        self.zero_copy &= self.decoder.is_some_and(zero_copy::decoder_offers_dmabuf);
        self.rebuilds.clear();
        self.reset_slowness();
        self.slow_but_works = None;
        self.faster_failed = false;
        self.gave_up = false;
        match self.rebuild() {
            Ok(()) => self.input.halted.store(false, Relaxed),
            Err(error) => self.give_up(&format!("{error:#}")),
        }
    }
    fn rebuild(&mut self) -> Result<()> {
        // The receive task blocks on this lock, so it never pushes into the stopped pipeline.
        let mut source = self
            .input
            .video
            .lock()
            .map_err(|_| anyhow::anyhow!("video source poisoned"))?;
        let (pipeline, video, color_range) = video_pipeline(
            self.codec,
            self.hdr,
            self.decoder,
            self.zero_copy,
            &self.frames,
            &self.hook,
            &self.superseded,
            &self.decoded,
        )?;
        pipeline
            .set_state(gst::State::Playing)
            .context("restart video decoding")?;
        let old = std::mem::replace(&mut self.pipeline, pipeline);
        *source = Source::new(video, &self.decoded);
        if let Ok(mut repair) = self.input.color_range.lock() {
            *repair = color_range;
        }
        drop(source);
        let _ = old.set_state(gst::State::Null);
        // The old pipeline decoded until here, and that says nothing about the new one.
        if let Ok(mut source) = self.input.video.lock() {
            source.decoded_before = self.decoded.load(Relaxed);
        }
        self.input.restarts.fetch_add(1, Relaxed);
        Ok(())
    }
    /// The video decoder element in use, for the stats overlay.
    pub fn decoder_name(&self) -> Option<String> {
        self.pipeline
            .iterate_recurse()
            .into_iter()
            .flatten()
            .find_map(|element| {
                let factory = element.factory()?;
                factory
                    .metadata("klass")?
                    .contains("Decoder/Video")
                    .then(|| factory.name().to_string())
            })
    }
    fn take_frame(&mut self) -> Result<Option<Decoded>> {
        let mut q = self
            .frames
            .lock()
            .map_err(|_| anyhow::anyhow!("frame queue poisoned"))?;
        if self.paced {
            for f in q.iter() {
                self.pacer.observe(f.at, self.origin, f.pts);
            }
            let now = Instant::now();
            let mut chosen = None;
            while let Some(front) = q.front() {
                if !self.pacer.due(self.origin, now, front.pts) {
                    break;
                }
                if chosen.is_some() {
                    self.superseded.fetch_add(1, Relaxed);
                }
                chosen = q.pop_front();
            }
            return Ok(chosen);
        }
        let newest = q.pop_back();
        let older = q.len() as u64;
        q.clear();
        self.superseded.fetch_add(older, Relaxed);
        Ok(newest)
    }
    /// Present the frame selected by the latency profile. Returns true if one
    /// was presented. Call on the window's creating thread.
    pub fn present_pending(&mut self) -> Result<bool> {
        let presented = self.present_next();
        if presented.is_err() {
            // It ends the stream, and a picture that cannot be shown can be the decoder's fault.
            super::decoder_probe::doubt_passes();
        }
        presented
    }
    fn present_next(&mut self) -> Result<bool> {
        self.check_error()?;
        if self.stopped {
            return Ok(false);
        }
        let Some(frame) = self.take_frame()? else {
            return Ok(false);
        };
        let Some(presenter) = &mut self.presenter else {
            self.presented.fetch_add(1, Relaxed);
            return Ok(true);
        };
        let caps = frame.sample.caps().context("decoded video caps missing")?;
        let buffer = frame
            .sample
            .buffer()
            .context("decoded video buffer missing")?;
        if zero_copy::is_dmabuf(caps) {
            let shown = match presenter {
                Output::Sdr(presenter) if self.zero_copy => {
                    zero_copy::dmabuf_frame(caps, buffer, colorspace)
                        .and_then(|frame| presenter.present_dmabuf_nv12(frame))
                }
                // A frame the dmabuf pipeline decoded before the fallback replaced it.
                _ => {
                    self.superseded.fetch_add(1, Relaxed);
                    return Ok(false);
                }
            };
            if let Err(error) = shown {
                self.superseded.fetch_add(1, Relaxed);
                self.leave_zero_copy(&format!("{error:#}"));
                return Ok(false);
            }
            self.presented.fetch_add(1, Relaxed);
            self.record_timing(&frame);
            // Replaced only now: the previous frame's memory was on screen until here.
            self.shown = Some(frame.sample);
            return Ok(true);
        }
        let info = video::VideoInfo::from_caps(caps)?;
        let mapped = video::VideoFrameRef::from_buffer_ref_readable(buffer, &info)
            .context("map decoded video frame")?;
        let strides = mapped.plane_stride();
        match presenter {
            Output::Hdr(presenter) => {
                ensure!(is_p010_pq(&info), "decoder did not deliver P010 BT.2020 PQ");
                if !presenter.present(
                    mapped.plane_data(0)?,
                    usize::try_from(strides[0]).context("negative stride")?,
                    mapped.plane_data(1)?,
                    usize::try_from(strides[1]).context("negative stride")?,
                    info.width(),
                    info.height(),
                )? {
                    self.superseded.fetch_add(1, Relaxed);
                    return Ok(false);
                }
            }
            Output::Sdr(presenter) if info.format() == video::VideoFormat::Rgba => {
                presenter.present_rgba(
                    mapped.plane_data(0)?,
                    info.width(),
                    info.height(),
                    usize::try_from(strides[0]).context("negative stride")?,
                )?;
            }
            Output::Sdr(presenter) => {
                ensure!(
                    info.format() == video::VideoFormat::Nv12,
                    "decoded video is not NV12"
                );
                presenter.present_nv12(Nv12 {
                    y: mapped.plane_data(0)?,
                    y_stride: usize::try_from(strides[0]).context("negative stride")?,
                    uv: mapped.plane_data(1)?,
                    uv_stride: usize::try_from(strides[1]).context("negative stride")?,
                    width: info.width(),
                    height: info.height(),
                    colorspace: colorspace(&info.colorimetry()),
                })?;
            }
        }
        self.presented.fetch_add(1, Relaxed);
        drop(mapped);
        self.record_timing(&frame);
        self.shown = None;
        Ok(true)
    }
    fn record_timing(&mut self, frame: &Decoded) {
        mss_media::diagnostics::event(
            || serde_json::json!({"stage":"presented","pts_ns":frame.pts}),
            None,
        );
        if !self.stats_visible && self.timing.is_none() {
            return;
        }
        let Some(pushed) = self.input.pushed_at.lock().ok().and_then(|q| {
            q.iter()
                .rev()
                .find(|(pts, _)| *pts == frame.pts)
                .map(|(_, at)| *at)
        }) else {
            return;
        };
        let now = Instant::now();
        let decode = frame.at.duration_since(pushed).as_secs_f64() * 1000.;
        if self.stats_visible {
            self.stats_decode.0 += decode;
            self.stats_decode.1 += 1;
        }
        let Some(t) = &mut self.timing else {
            return;
        };
        let present = now.duration_since(frame.at).as_secs_f64() * 1000.;
        let (input, superseded) = (&self.input, &self.superseded);
        let extra = || {
            format!(
                "max_au={}KB superseded_total={}",
                input.max_au.swap(0, Relaxed) / 1024,
                superseded.load(Relaxed)
            )
        };
        if let Some(line) = t.add(decode, present, now, extra) {
            eprintln!("{line}");
        }
    }
    pub fn set_stats_overlay(&mut self, text: &str, redraw: bool) -> Result<()> {
        self.stats_visible = !text.is_empty();
        match &mut self.presenter {
            Some(Output::Sdr(p)) => p.set_stats_overlay(text, redraw)?,
            Some(Output::Hdr(p)) => p.set_stats_overlay(text, redraw)?,
            None => (),
        }
        Ok(())
    }

    pub fn set_cursor(
        &mut self,
        frame: Option<mss_window::CursorFrame<'_>>,
        redraw: bool,
    ) -> Result<()> {
        match &mut self.presenter {
            Some(Output::Sdr(p)) => p.set_cursor(frame, redraw),
            Some(Output::Hdr(p)) => p.set_cursor(frame, redraw),
            None => Ok(()),
        }
    }

    pub fn take_decode_average(&mut self) -> Option<f64> {
        let (total, count) = std::mem::take(&mut self.stats_decode);
        (count != 0).then_some(total / count as f64)
    }

    pub fn set_aspect_mode(&mut self, mode: mss_window::AspectMode) {
        match &mut self.presenter {
            Some(Output::Sdr(p)) => p.set_aspect_mode(mode),
            Some(Output::Hdr(p)) => p.set_aspect_mode(mode),
            None => {}
        }
    }

    /// The host says whether the game in an HDR stream draws HDR; an SDR game is
    /// shown on an SDR swapchain like a native SDR window. No effect on SDR streams.
    pub fn set_source_hdr(&mut self, game_hdr: bool) -> Result<()> {
        match &mut self.presenter {
            Some(Output::Hdr(p)) => p.set_sdr_output(!game_hdr),
            _ => Ok(()),
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        match &mut self.presenter {
            Some(Output::Sdr(p)) => p.resize(width, height)?,
            Some(Output::Hdr(p)) => p.redraw()?,
            None => {}
        }
        Ok(())
    }
    pub fn decoded_video_frames(&self) -> u64 {
        self.decoded.load(Relaxed)
    }

    pub fn rendered_video_frames(&self) -> u64 {
        self.presented.load(Relaxed)
    }
    pub fn superseded_video_frames(&self) -> u64 {
        self.superseded.load(Relaxed)
    }
    pub fn stop(&mut self) -> Result<()> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        if let Ok(mut hook) = self.hook.lock() {
            *hook = None;
        }
        self.pipeline
            .set_state(gst::State::Null)
            .context("stop video decoding")?;
        if let Ok(mut q) = self.frames.lock() {
            q.clear();
        }
        Ok(())
    }
}
impl Drop for LivePlayer {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn video_timing_keeps_decode_and_present_apart() {
        let start = Instant::now();
        let mut timing = VideoTiming::default();
        let extra = || "max_au=1KB superseded_total=0".to_string();
        assert_eq!(timing.add(2., 1., start, extra), None);
        let line = timing
            .add(4., 3., start + Duration::from_secs(5), extra)
            .unwrap();
        // The stream matrix reads au_to_present_mean; present is decoded to presented.
        assert_eq!(
            line,
            "MyGS video stats: fps=0.4 decode_mean=3.0ms decode_max=4.0ms au_to_present_mean=5.0ms max=7.0ms max_au=1KB superseded_total=0 present_mean=2.00ms present_max=3.00ms"
        );
        assert_eq!(timing.frames, 0);
        assert_eq!(timing.window, Some(start + Duration::from_secs(5)));
    }
    #[test]
    fn a_decoder_gets_three_rebuilds_then_the_next_of_the_order_then_none() {
        let t = Instant::now();
        let order = ["vah264dec", "nvh264dec", "avdec_h264"];
        let mut history = VecDeque::new();
        let mut current = 0;
        let mut steps = Vec::new();
        for i in 0..12u64 {
            let step = recovery_step(&mut history, t + Duration::from_secs(i), || {
                order.get(current + 1).copied()
            });
            if let Step::Next(_) = step {
                current += 1;
            }
            steps.push(step);
        }
        use Step::*;
        assert_eq!(
            steps,
            [
                Rebuild,
                Rebuild,
                Rebuild,
                Next("nvh264dec"),
                Rebuild,
                Rebuild,
                Next("avdec_h264"),
                Rebuild,
                Rebuild,
                GiveUp,
                GiveUp,
                GiveUp
            ]
        );
    }
    #[test]
    fn errors_spread_over_time_never_leave_the_decoder_and_no_next_gives_up() {
        let t = Instant::now();
        let mut history = VecDeque::new();
        for i in 0..20u64 {
            let now = t + REBUILD_WINDOW * i as u32 / 2;
            // The next decoder is not even looked for (a probe costs seconds).
            assert_eq!(
                recovery_step(&mut history, now, || unreachable!()),
                Step::Rebuild
            );
        }
        let mut history = VecDeque::new();
        for expected in [Step::Rebuild, Step::Rebuild, Step::Rebuild, Step::GiveUp] {
            assert_eq!(recovery_step(&mut history, t, || None), expected);
        }
    }
    #[test]
    fn only_a_playing_decoder_that_stays_full_is_behind() {
        gst::init().unwrap();
        let (_pipeline, video, _sink) =
            decode_pipeline(VideoCodec::H264, false, None, false).unwrap();
        // The queue's own limits do not bound it.
        for _ in 0..MAX_WAITING + 8 {
            video.push_buffer(gst::Buffer::new()).unwrap();
        }
        assert_eq!(video.current_level_buffers(), MAX_WAITING + 8);
        let start = Instant::now();
        let mut source = Source::new(video, &AtomicU64::new(10));
        // Still opening: nothing decoded by this pipeline yet.
        assert!(!source.behind(500, 10, start));
        assert!(!source.behind(500, 10, start + BEHIND_FOR * 2));
        // A burst that drains is not behind.
        let play = start + BEHIND_FOR * 3;
        assert!(!source.behind(MAX_WAITING, 11, play));
        assert!(!source.behind(MAX_WAITING - 1, 60, play + BEHIND_FOR / 2));
        assert!(!source.behind(MAX_WAITING, 70, play + BEHIND_FOR));
        assert!(!source.behind(MAX_WAITING, 100, play + BEHIND_FOR * 3 / 2));
        assert!(source.behind(MAX_WAITING, 130, play + BEHIND_FOR * 2));
        // A long queue that gets shorter is catching up, however long it takes.
        let late = play + BEHIND_FOR * 10;
        source.full_since = None;
        for second in 0..5 {
            assert!(!source.behind(
                200 - u64::from(second) * 20,
                200,
                late + BEHIND_FOR * second
            ));
        }
        // A decoder that stands still is not slow; once it plays and the queue grows, it is.
        let stall = late + BEHIND_FOR * 10;
        source.full_since = None;
        assert!(!source.behind(64, 300, stall));
        assert!(!source.behind(124, 300, stall + BEHIND_FOR));
        assert!(!source.behind(184, 300, stall + BEHIND_FOR * 2));
        assert!(source.behind(200, 340, stall + BEHIND_FOR * 3));
    }

    #[test]
    fn a_stopped_or_behind_decoder_never_fails_the_received_video() {
        // SDL audio is process-wide, so this runs alone in a child process.
        if std::env::var_os("MYGS_LIVE_PLAYER_CHILD").is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "live::tests::a_stopped_or_behind_decoder_never_fails_the_received_video",
                    "--nocapture",
                ])
                .env("MYGS_LIVE_PLAYER_CHILD", "1")
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{} {}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        sdl3::hint::set("SDL_AUDIO_DRIVER", "dummy");
        let mut player = LivePlayer::start(VideoCodec::H264, LatencyProfile::Balanced, 2).unwrap();
        let input = player.input();
        // Behind: video is dropped until the player rebuilt, which asks for a key frame. No
        // other decoder is known here, so the fourth time asks for another codec and plays on.
        for restarts in 1..=5 {
            input.halted.store(true, Relaxed);
            input.behind.store(true, Relaxed);
            input.push_video(vec![0], 1).unwrap();
            player.check_error().unwrap();
            assert!(!player.decoder_halted());
            assert_eq!(input.decoder_restarts(), restarts);
            let asks = (restarts == 4).then_some(VideoCodec::H264);
            assert_eq!(player.take_decoder_too_slow(), asks);
            let doubted = super::super::decoder_probe::take_probe_doubt();
            assert_eq!(doubted, restarts == 4, "remembered checks are forgotten");
            assert!(!player.take_decoder_gave_up());
        }
        // The search found one that does not start: the slow decoder plays on.
        let (send, receive) = mpsc::channel();
        player.faster = Some(receive);
        player.check_error().unwrap();
        assert!(player.faster.is_some(), "nothing changes before the answer");
        send.send(Some("no-such-decoder")).unwrap();
        player.check_error().unwrap();
        assert_eq!(player.decoder, None);
        assert_eq!(player.take_decoder_too_slow(), Some(VideoCodec::H264));
        assert!(!player.decoder_halted() && !player.take_decoder_gave_up());
        // One that starts and then only fails gives way to the slow decoder too.
        player.slow_but_works = Some((None, false));
        player.decoder = Some("avdec_h264");
        player.rebuilds = VecDeque::from([Instant::now(); REBUILDS]);
        let broken = gst::ElementFactory::make("identity").build().unwrap();
        player.pipeline.add(&broken).unwrap();
        gst::element_error!(broken, gst::StreamError::Decode, ["test"]);
        player.check_error().unwrap();
        assert!(super::super::decoder_probe::take_probe_doubt());
        assert_eq!(player.decoder, None);
        assert_eq!(player.take_decoder_too_slow(), Some(VideoCodec::H264));
        assert!(!player.decoder_halted() && !player.take_decoder_gave_up());
        // A frame that arrives while the decoder gives up is dropped, not an error.
        let source = input.video.lock().unwrap();
        let pusher = std::thread::spawn({
            let input = input.clone();
            move || input.push_video(vec![0], 2)
        });
        std::thread::sleep(Duration::from_millis(100));
        input.halted.store(true, Relaxed);
        player.pipeline.set_state(gst::State::Null).unwrap();
        drop(source);
        pusher.join().unwrap().unwrap();
        player.give_up("test");
        assert!(player.take_decoder_gave_up());
        assert!(super::super::decoder_probe::take_probe_doubt());
        // An error while showing a picture ends the stream and forgets the checks too.
        assert!(!player.present_pending().unwrap());
        assert!(!super::super::decoder_probe::take_probe_doubt());
        let frames = player.frames.clone();
        let broken = std::thread::spawn(move || {
            let _held = frames.lock().unwrap();
            panic!("a frame queue that cannot be used");
        });
        assert!(broken.join().is_err());
        assert!(player.present_pending().is_err());
        assert!(super::super::decoder_probe::take_probe_doubt());
    }

    /// `tools/video_diagnostics.py` joins these three stages by their source timestamp.
    #[test]
    fn diagnostics_follow_a_frame_from_input_to_the_window() {
        // The recorder and SDL are process-wide, so this runs alone in a child process.
        if std::env::var_os("MYGS_LIVE_DIAGNOSTICS_CHILD").is_none() {
            use std::os::unix::fs::PermissionsExt;
            let root = tempfile::tempdir().unwrap();
            std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "live::tests::diagnostics_follow_a_frame_from_input_to_the_window",
                    "--nocapture",
                ])
                .env("MYGS_LIVE_DIAGNOSTICS_CHILD", "1")
                .env("MYGS_VIDEO_DIAGNOSTICS", root.path())
                .env("SDL_VIDEODRIVER", "dummy")
                .env("SDL_RENDER_DRIVER", "software")
                .env("SDL_AUDIO_DRIVER", "dummy")
                .env("GST_PLUGIN_FEATURE_RANK", "avdec_h264:10000")
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{} {}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        let window = mss_window::Window::new("diagnostics", 64, 64).unwrap();
        let mut player = LivePlayer::build(
            VideoCodec::H264,
            Some(Output::Sdr(window.create_presenter().unwrap())),
            LatencyProfile::Low,
            2,
            None,
        )
        .unwrap();
        let input = player.input();
        let units = crate::codec_self_test::SAMPLES[0].units().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut accepted = Vec::new();
        for unit in units.iter().cycle() {
            if player.rendered_video_frames() >= 2 || Instant::now() > deadline {
                break;
            }
            let pts = (accepted.len() as u64 + 1) * 20_000_000;
            input.push_video(unit.to_vec(), pts).unwrap();
            accepted.push(pts);
            player.present_pending().unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        player.stop().unwrap();
        let recorder = mss_media::diagnostics::active().unwrap();
        recorder.finish(Duration::from_secs(2));
        let events = std::fs::read_to_string(recorder.directory().join("events.jsonl")).unwrap();
        let stage = |name: &str| -> Vec<u64> {
            events
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .filter(|row| row["stage"] == name)
                .map(|row| row["pts_ns"].as_u64().unwrap())
                .collect()
        };
        let (decoded, presented) = (stage("decoded"), stage("presented"));
        assert_eq!(stage("player_input_accepted"), accepted);
        assert!(decoded.iter().all(|pts| accepted.contains(pts)));
        assert_eq!(presented.len() as u64, player.rendered_video_frames());
        assert!(presented.len() >= 2 && presented.iter().all(|pts| decoded.contains(pts)));
        // The live pipeline asks its H.264 decoder for pictures without extra delay.
        assert!(events.contains(r#""stage":"decoder_policy""#));
    }

    #[test]
    fn a_format_change_rebuilds_only_for_another_codec_or_a_halted_decoder() {
        let hevc = VideoCodec::Hevc as u8;
        assert!(keeps_decoder(false, hevc, VideoCodec::Hevc));
        assert!(!keeps_decoder(false, hevc, VideoCodec::Av1));
        // The decoder gave up or a change is pending: the same codec still rebuilds.
        assert!(!keeps_decoder(true, hevc, VideoCodec::Hevc));
    }
    // The conversion math is tested where it lives: mss-window `hdr.rs`.
    #[test]
    fn hdr_conversion_repacks_planar_ten_bit_without_changing_codes() -> Result<()> {
        gst::init()?;
        let description = format!(
            "appsrc name=src caps=video/x-raw,format=I420_10LE,width=8,height=2,framerate=1/1,colorimetry=bt2100-pq ! {HDR_CONVERSION} ! appsink name=sink sync=false"
        );
        let pipeline = gst::parse::launch(&description)?
            .downcast::<gst::Pipeline>()
            .unwrap();
        let src = pipeline
            .by_name("src")
            .unwrap()
            .downcast::<app::AppSrc>()
            .unwrap();
        let sink = pipeline
            .by_name("sink")
            .unwrap()
            .downcast::<app::AppSink>()
            .unwrap();
        let codes = [64u16, 128, 300, 512, 750, 751, 855, 940];
        // I420_10LE 8x2: sixteen Y, then four Cb and four Cr on 4-byte-aligned rows.
        let (cb, cr) = ([64u16, 300, 512, 960], [960u16, 513, 511, 64]);
        let input: Vec<_> = codes
            .into_iter()
            .cycle()
            .take(16)
            .chain(cb)
            .chain(cr)
            .flat_map(u16::to_le_bytes)
            .collect();
        pipeline.set_state(gst::State::Playing)?;
        src.push_buffer(gst::Buffer::from_mut_slice(input))?;
        src.end_of_stream()?;
        let sample = sink.try_pull_sample(gst::ClockTime::from_seconds(2));
        pipeline.set_state(gst::State::Null)?;
        let sample = sample.context("missing repacked HDR frame")?;
        let info = video::VideoInfo::from_caps(sample.caps().context("missing caps")?)?;
        assert!(is_p010_pq(&info));
        let frame = video::VideoFrameRef::from_buffer_ref_readable(
            sample.buffer().context("missing HDR pixels")?,
            &info,
        )?;
        let words = |plane: u32, count: usize| -> Result<Vec<u16>> {
            Ok(frame.plane_data(plane)?[..count * 2]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|word| u16::from_le_bytes(*word) >> 6)
                .collect())
        };
        assert_eq!(words(0, 8)?, codes);
        let interleaved: Vec<_> = cb.into_iter().zip(cr).flat_map(|(b, r)| [b, r]).collect();
        assert_eq!(words(1, 8)?, interleaved);
        Ok(())
    }

    #[test]
    #[ignore = "installed HEVC Main 10 decoder"]
    fn lossless_pq_color_reference_through_live_decoder() -> Result<()> {
        gst::init()?;
        let (pipeline, source, sink) = decode_pipeline(VideoCodec::Hevc, true, None, false)?;
        pipeline.set_state(gst::State::Playing)?;
        source.push_buffer(gst::Buffer::from_slice(
            include_bytes!("../fixtures/decoder/pq-patches.hevc").as_slice(),
        ))?;
        source.end_of_stream()?;
        let sample = sink.try_pull_sample(gst::ClockTime::from_seconds(4));
        pipeline.set_state(gst::State::Null)?;
        let sample = sample.context("no HEVC Main 10 color reference sample")?;
        let caps = sample.caps().context("missing caps")?;
        let info = video::VideoInfo::from_caps(caps)?;
        assert!(is_p010_pq(&info), "decoder output {caps}");
        let buffer = sample.buffer().context("missing reference frame")?;
        let frame = video::VideoFrameRef::from_buffer_ref_readable(buffer, &info)?;
        let strides = frame.plane_stride();
        let (y, uv) = (frame.plane_data(0)?, frame.plane_data(1)?);
        let word = |plane: &[u8], at: usize| u16::from_le_bytes([plane[at], plane[at + 1]]) >> 6;
        let expected = [
            [0, 0, 0],
            [5, 5, 5],
            [64, 64, 64],
            [512, 512, 512],
            [800, 0, 0],
            [0, 800, 0],
            [0, 0, 800],
            [126, 428, 765],
            [750, 750, 750],
            [751, 751, 751],
            [940, 940, 940],
            [1023, 1023, 1023],
        ];
        let mut measured = Vec::new();
        for (index, expected) in expected.into_iter().enumerate() {
            // Centre of each 64x64 patch; the window's shader math on its codes.
            let (row, column) = (index / 4 * 64 + 32, index % 4 * 64 + 32);
            let chroma = row / 2 * strides[1] as usize + column / 2 * 4;
            let code = [
                word(y, row * strides[0] as usize + column * 2),
                word(uv, chroma),
                word(uv, chroma + 2),
            ];
            let actual = HdrPresenter::rgb10(code).map(i32::from);
            eprintln!("reference {expected:?}, P010 {code:?}, RGB10 {actual:?}");
            measured.push(actual);
        }
        for (actual, reference) in measured.iter().zip(expected) {
            // Reference RGB -> quantized studio-range YCbCr -> full-range RGB.
            for (a, b) in actual.iter().zip(reference) {
                assert!((a - b).abs() <= 3);
            }
        }
        assert!(
            measured[9][0] > measured[8][0],
            "adjacent PQ highlights collapsed"
        );
        Ok(())
    }

    #[test]
    fn system_memory_pipelines_are_unchanged_and_zero_copy_asks_for_dmabuf() {
        // Off: byte for byte the pipelines from before the setting existed, HDR included.
        let (_, hdr) = pipeline_description(VideoCodec::Hevc, true, Some("vah265dec"), false);
        assert_eq!(
            hdr,
            format!(
                "appsrc name=vsrc is-live=true format=time block=false ! h265parse name=vparser ! vah265dec name=decoder ! {HDR_CONVERSION} ! appsink name=vsink sync=false max-buffers=2 drop=false wait-on-eos=false"
            )
        );
        let (_, sdr) = pipeline_description(VideoCodec::H264, false, None, false);
        assert_eq!(
            sdr,
            "appsrc name=vsrc is-live=true format=time block=false ! h264parse name=vparser ! decodebin name=decoder ! videoconvert name=vconvert ! video/x-raw,format={NV12,RGBA} ! appsink name=vsink sync=false max-buffers=2 drop=false wait-on-eos=false"
        );
        let (_, direct) = pipeline_description(VideoCodec::H264, false, Some("vah264dec"), true);
        assert!(direct.contains(
            "vah264dec name=decoder ! capsfilter name=vconvert caps=\"video/x-raw(memory:DMABuf),"
        ));
        assert!(!direct.contains("videoconvert"));
        // The description parses, when this machine has the decoder at all.
        gst::init().unwrap();
        if gst::ElementFactory::find("vah264dec").is_some() {
            decode_pipeline(VideoCodec::H264, false, Some("vah264dec"), true).unwrap();
        }
        let filter =
            gst::parse::launch(&format!("capsfilter caps=\"{}\"", zero_copy::CAPS)).unwrap();
        assert_eq!(
            filter.property::<gst::Caps>("caps"),
            zero_copy::CAPS.parse::<gst::Caps>().unwrap()
        );
    }

    #[test]
    fn decoder_errors_rebuild_three_times_a_minute_then_end() {
        let start = Instant::now();
        let mut history = VecDeque::new();
        for n in 0..REBUILDS as u64 {
            assert!(rebuild_allowed(
                &mut history,
                REBUILD_WINDOW,
                start + Duration::from_secs(n)
            ));
        }
        assert!(!rebuild_allowed(
            &mut history,
            REBUILD_WINDOW,
            start + Duration::from_secs(10)
        ));
        assert_eq!(history.len(), REBUILDS);
        // The oldest restart leaves the window: one more is allowed.
        assert!(rebuild_allowed(
            &mut history,
            REBUILD_WINDOW,
            start + REBUILD_WINDOW
        ));
        assert!(!rebuild_allowed(
            &mut history,
            REBUILD_WINDOW,
            start + REBUILD_WINDOW
        ));
    }

    #[test]
    fn pacer_releases_one_frame_after_smoothed_arrival() {
        let origin = Instant::now();
        let mut p = Pacer {
            base: None,
            last_update: None,
            frame_ns: 16_666_666,
        };
        let at = origin + std::time::Duration::from_millis(100);
        p.observe(at, origin, 50_000_000); // arrival offset 50 ms
        assert!(!p.due(origin, at, 50_000_000));
        assert!(p.due(
            origin,
            at + std::time::Duration::from_millis(17),
            50_000_000
        ));
        // A late frame does not raise the floor; an early one lowers it.
        p.observe(
            at + std::time::Duration::from_millis(40),
            origin,
            66_666_666,
        );
        assert!(p.base.unwrap() <= 50_000_000 + 1_000_000);
    }
}
