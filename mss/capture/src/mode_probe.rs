//! Exercise the same encoder, parser and output caps used during capture. This
//! probes an encoder mode, independently of the game's swapchain and receiver.
use super::*;
use mss_media::encoder_cache::EncoderCache;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// How long an encoder may take before it counts as one that gives nothing.
pub(crate) const PROBE_LIMIT: Duration = Duration::from_secs(4);
const FAILURE_TTL: Duration = Duration::from_secs(600);
/// A busy GPU: long enough that one launch does not probe the same encoder twice.
const TRANSIENT_TTL: Duration = Duration::from_secs(30);
type Cache<K> = Mutex<HashMap<K, (Result<(), String>, Instant)>>;

/// Whether a failure found at `at` still holds: ten minutes (a driver can be reloaded),
/// much less for one a busy GPU gives.
fn still_fails(error: &str, at: Instant, now: Instant) -> bool {
    let ttl = if mss_media::encoder_cache::is_transient(error) {
        TRANSIENT_TTL
    } else {
        FAILURE_TTL
    };
    now.duration_since(at) < ttl
}

/// Remember a probe result: a success for the life of the process, a failure
/// while it [`still_fails`].
fn cached<K: Eq + Hash>(
    cache: &Cache<K>,
    key: K,
    now: Instant,
    probe: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if let Some((result, at)) = cache.lock().unwrap().get(&key)
        && result
            .as_ref()
            .map_or_else(|error| still_fails(error, *at, now), |()| true)
    {
        return result.clone().map_err(anyhow::Error::msg);
    }
    // The lock is not held while the probe runs: it can take seconds.
    let result = probe();
    // A slow probe is not a known result: keep its type for the caller and ask again next time.
    if result
        .as_ref()
        .is_err_and(|error| error.is::<mss_media::TimedOut>())
    {
        return result;
    }
    let result = result.map_err(|error| format!("{error:#}"));
    cache.lock().unwrap().insert(key, (result.clone(), now));
    result.map_err(anyhow::Error::msg)
}

/// Backend, codec and container, then width, height, fps, hdr, ten_bit, full_range, gpu_only.
/// The bitrate is left out on purpose.
type ModeKey = (String, u32, u32, u32, bool, bool, bool, bool);
static PROBED: LazyLock<Cache<ModeKey>> = LazyLock::new(Cache::default);

fn mode_key(video: &VideoConfig, encoder: &Encoder, gpu_only: bool) -> ModeKey {
    (
        format!("{encoder:?} {:?} {:?}", video.codec, video.container),
        video.width,
        video.height,
        video.fps,
        video.hdr,
        video.ten_bit,
        video.full_range,
        gpu_only,
    )
}

/// This process's probe of `video` on its explicit encoder failed for certain and the result
/// still holds. Probes nothing: a mode probed only to a timeout, or never, is not known to fail.
pub fn probe_known_failure(video: &VideoConfig, gpu_only: bool) -> bool {
    PROBED
        .lock()
        .unwrap()
        .get(&mode_key(video, &video.encoder, gpu_only))
        .is_some_and(|(result, at)| {
            result
                .as_ref()
                .is_err_and(|error| still_fails(error, *at, Instant::now()))
        })
}

/// What the one encoder rule picked. `probed` is false when no candidate succeeded
/// and the chosen one only ran out of time: unknown, not a failure.
#[derive(Debug)]
pub enum EncoderChoice {
    Chosen { video: VideoConfig, probed: bool },
    CertainFailure(NoEncoder),
}

/// Every candidate failed for certain: a probe error, a cache-known unsupport or a
/// remembered failure. Never carries a timeout.
#[derive(Debug)]
pub struct NoEncoder(pub String);
impl std::fmt::Display for NoEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no encoder delivered the requested mode: {}", self.0)
    }
}
impl std::error::Error for NoEncoder {}

/// The encoders a selection of `encoder` tries, in order. Auto on the GPU path takes the
/// encoders that read GPU frames; Auto on memory takes the local backends, with
/// Quick Sync only after the capability probe encoded with it.
pub fn encoder_candidates(
    encoder: &Encoder,
    gpu_only: bool,
    cache: Option<&EncoderCache>,
) -> Vec<Encoder> {
    match (encoder, gpu_only) {
        (Encoder::Auto, true) => crate::gpu_capture_encoders(),
        (Encoder::Auto, false) => {
            mss_media::encoder_cache::auto_order(mss_media::encoder_candidates(), cache)
        }
        (encoder, _) => vec![encoder.clone()],
    }
}

/// The one encoder choice every launch, rebuild and worker open goes through. In
/// order: a success is chosen; a candidate the cache or this process knows to fail is
/// skipped; a certain failure is skipped; a timeout is remembered. With no success the
/// first timed-out candidate is chosen unprobed; only all-certain failures refuse.
pub fn choose_encoder(
    candidates: impl IntoIterator<Item = VideoConfig>,
    gpu_only: bool,
    cache: Option<&EncoderCache>,
    mut probe: impl FnMut(&VideoConfig, bool) -> Result<()>,
) -> EncoderChoice {
    let mut unknown = None;
    let mut failures = Vec::new();
    for video in candidates {
        let named = format!("{:?} {:?}", video.encoder, video.codec);
        if cache.is_some_and(|c| c.unsupported(&video)) || probe_known_failure(&video, gpu_only) {
            failures.push(format!("{named}: known to fail"));
            continue;
        }
        match probe(&video, gpu_only) {
            Ok(()) => {
                return EncoderChoice::Chosen {
                    video,
                    probed: true,
                };
            }
            Err(error) if error.is::<mss_media::TimedOut>() => {
                mygs_library::log::line(
                    "video",
                    &format!("encoder probe timed out, not a failure: {named}: {error:#}"),
                );
                unknown.get_or_insert(video);
            }
            Err(error) => failures.push(format!("{named}: {error:#}")),
        }
    }
    match unknown {
        Some(video) => EncoderChoice::Chosen {
            video,
            probed: false,
        },
        None => EncoderChoice::CertainFailure(NoEncoder(failures.join(", "))),
    }
}

/// `video`'s encoder (Auto resolved) chosen by the one rule, probing each candidate here.
pub fn choose_video_encoder(
    video: &VideoConfig,
    gpu_only: bool,
    cache: Option<&EncoderCache>,
) -> EncoderChoice {
    if let Err(error) = video.validate().and_then(|()| Ok(gst::init()?)) {
        return EncoderChoice::CertainFailure(NoEncoder(format!("{error:#}")));
    }
    let candidates = encoder_candidates(&video.encoder, gpu_only, cache)
        .into_iter()
        .map(|encoder| VideoConfig {
            encoder,
            ..video.clone()
        });
    choose_encoder(candidates, gpu_only, cache, probe_mode)
}

/// Probe `video` on its explicit encoder once, through this process's result cache.
pub fn probe_mode(video: &VideoConfig, gpu_only: bool) -> Result<()> {
    video.validate()?;
    gst::init()?;
    ensure!(
        !gpu_only || matches!(video.encoder, Encoder::Nvenc | Encoder::Vaapi { .. }),
        "GPU capture requires NVENC or VA-API"
    );
    cached(
        &PROBED,
        mode_key(video, &video.encoder, gpu_only),
        Instant::now(),
        || probe_encoder(video, &video.encoder, gpu_only),
    )
}

/// `probe_mode` in a `capture-station --probe-encoder` child, through the same result cache:
/// this process never loads GStreamer, its plugins or the GPU encoder libraries. For the
/// long-lived `myhost` worker, whose take-over would otherwise keep them for good.
pub fn probe_mode_in_child(video: &VideoConfig, gpu_only: bool) -> Result<()> {
    video.validate()?;
    ensure!(
        !gpu_only || matches!(video.encoder, Encoder::Nvenc | Encoder::Vaapi { .. }),
        "GPU capture requires NVENC or VA-API"
    );
    cached(
        &PROBED,
        mode_key(video, &video.encoder, gpu_only),
        Instant::now(),
        || probe_in_child(video, &video.encoder, gpu_only),
    )
}

/// The probed encoder for `video`, for callers that need a certain answer (the capability
/// cache, live codec changes): an unprobed choice comes back as `TimedOut`.
pub fn probe_video_mode(video: &VideoConfig, gpu_only: bool) -> Result<Encoder> {
    match choose_video_encoder(video, gpu_only, None) {
        EncoderChoice::Chosen {
            video,
            probed: true,
        } => Ok(video.encoder),
        EncoderChoice::Chosen { video, .. } => {
            Err(
                anyhow::Error::new(mss_media::TimedOut("encoder probe timed out")).context(
                    format!("{:?} {:?} only timed out", video.encoder, video.codec),
                ),
            )
        }
        EncoderChoice::CertainFailure(error) => Err(error.into()),
    }
}

struct ProbePipeline(gst::Pipeline);
impl Drop for ProbePipeline {
    fn drop(&mut self) {
        if PROBE_CHILD.load(Ordering::Relaxed) {
            // The child exits without stopping its pipeline: keep it alive until then.
            std::mem::forget(self.0.clone());
            return;
        }
        let _ = self.0.set_state(gst::State::Null);
    }
}

/// `capture-station --probe-encoder <VideoConfig JSON>` probes one encoder in its own
/// process and prints `ok` or the error. Used for Vulkan Video: GStreamer 1.28's encoder
/// can abort when it stops (double free seen on NVIDIA), which must not take the host down.
pub(crate) const PROBE_ARGUMENT: &str = "--probe-encoder";
/// After the JSON: probe for GPU capture.
pub(crate) const PROBE_GPU: &str = "gpu";
static PROBE_CHILD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// A probe can exhaust its own deadline before the parent hits its process limit.
// Keep that outcome distinct from a rejected mode across the process boundary.
const PROBE_TIMEOUT: i32 = 75;

fn probe_reply(result: Result<()>) -> (i32, String) {
    match result {
        Ok(()) => (0, "ok".into()),
        Err(error) => {
            let code = if error.is::<mss_media::TimedOut>() {
                PROBE_TIMEOUT
            } else {
                0
            };
            (code, format!("{error:#}").replace('\n', " "))
        }
    }
}

pub(crate) fn run_probe_child(json: &str, gpu_only: bool) -> ! {
    PROBE_CHILD.store(true, Ordering::Relaxed);
    let result = (|| -> Result<()> {
        let video: VideoConfig = serde_json::from_str(json)?;
        video.validate()?;
        gst::init()?;
        probe_encoder(&video, &video.encoder, gpu_only)
    })();
    let (code, line) = probe_reply(result);
    println!("{line}");
    // The result is out. Skip the teardown that can abort.
    unsafe { libc::_exit(code) }
}

fn probe_in_child(video: &VideoConfig, backend: &Encoder, gpu_only: bool) -> Result<()> {
    let mut selected = video.clone();
    selected.encoder = backend.clone();
    let mut command = std::process::Command::new(worker::helper_path()?);
    command
        .arg(PROBE_ARGUMENT)
        .arg(serde_json::to_string(&selected)?)
        .args(gpu_only.then_some(PROBE_GPU))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let output = mss_media::bounded_output(&mut command, Duration::from_secs(15))
        .context("encoder probe child")?;
    decode_probe_reply(output.status.code(), &output.stdout)
}

fn decode_probe_reply(code: Option<i32>, stdout: &[u8]) -> Result<()> {
    let line = String::from_utf8_lossy(stdout);
    if code == Some(PROBE_TIMEOUT) {
        return Err(
            anyhow::Error::new(mss_media::TimedOut("encoder probe child timed out"))
                .context(line.trim().chars().take(400).collect::<String>()),
        );
    }
    match line.trim() {
        "ok" => Ok(()),
        "" => bail!("encoder probe child ended without a result"),
        error => bail!("{}", error.chars().take(400).collect::<String>()),
    }
}

/// Parse a real independently decodable packet without upstream color tags. The
/// parsed sequence header must confirm the selected profile, depth and VUI.
fn verify_hdr_packet(codec: VideoCodec, payload: &[u8]) -> Result<()> {
    let (media, parser_name, format, alignment, profile) = match codec {
        VideoCodec::Hevc => ("video/x-h265", "h265parse", "byte-stream", "au", "main-10"),
        VideoCodec::Av1 => ("video/x-av1", "av1parse", "obu-stream", "tu", "main"),
        VideoCodec::H264 => bail!("8-bit codec cannot supply HDR"),
    };
    let graph = ProbePipeline(gst::Pipeline::new());
    let source = gst_app::AppSrc::builder().format(gst::Format::Time).build();
    source.set_caps(Some(
        &gst::Caps::builder(media)
            .field("stream-format", format)
            .field("alignment", alignment)
            .build(),
    ));
    let parser = gst::ElementFactory::make(parser_name).build()?;
    let sink = gst_app::AppSink::builder().sync(false).build();
    let elements = [source.upcast_ref(), &parser, sink.upcast_ref()];
    graph.0.add_many(elements)?;
    gst::Element::link_many(elements)?;
    graph.0.set_state(gst::State::Playing)?;
    source.push_buffer(gst::Buffer::from_mut_slice(payload.to_vec()))?;
    source.end_of_stream()?;
    let sample = sink
        .try_pull_sample(gst::ClockTime::from_seconds(1))
        .context("encoder returned no HDR sequence header")?;
    let fields = sample
        .caps()
        .and_then(|caps| caps.structure(0))
        .context("missing encoded HDR caps")?;
    ensure!(
        fields.get::<&str>("profile")? == profile
            && fields.get::<u32>("bit-depth-luma")? == 10
            && fields.get::<u32>("bit-depth-chroma")? == 10
            && fields.get::<&str>("colorimetry")? == "bt2100-pq",
        "encoder did not signal 10-bit BT.2020 PQ: {fields}"
    );
    Ok(())
}

/// Why a probe pipeline gave no frame: its first error, or else it was only too slow.
fn no_sample(pipeline: &gst::Pipeline) -> anyhow::Error {
    let message = pipeline
        .bus()
        .and_then(|bus| bus.pop_filtered(&[gst::MessageType::Error]));
    match message.as_ref().map(|message| message.view()) {
        Some(gst::MessageView::Error(error)) => anyhow::anyhow!(
            "encoder stopped: {}: {}",
            error.error(),
            error.debug().unwrap_or_default()
        ),
        _ => mss_media::TimedOut("encoder probe did not produce the requested frames").into(),
    }
}

fn probe_encoder(video: &VideoConfig, backend: &Encoder, gpu_only: bool) -> Result<()> {
    let encoder = native_encoder(video, backend)?;
    if matches!(backend, Encoder::Vulkan) {
        // A missing element or a 10-bit request: there is no FFmpeg path behind it.
        ensure!(
            encoder.is_some(),
            "Vulkan Video encoder not available for {:?}",
            video.codec
        );
        if !PROBE_CHILD.load(Ordering::Relaxed) {
            return probe_in_child(video, backend, gpu_only);
        }
    }
    if encoder.is_none() {
        match backend {
            Encoder::Nvenc => ensure!(
                mss_media::nvidia_encoder_present(),
                "no NVIDIA encoder device"
            ),
            Encoder::Vaapi { device } => ensure!(
                mss_media::vaapi_may_encode(device, video.codec),
                "VA driver has no {:?} encoding entrypoint",
                video.codec
            ),
            _ => {}
        }
    }
    ensure!(
        !gpu_only || encoder.is_some(),
        "native NVENC or VA plugin unavailable"
    );
    // A VA encoder takes the surface vapostproc makes: no CUDA stage to probe.
    let gpu_only = gpu_only && !matches!(backend, Encoder::Vaapi { .. });
    let graph = ProbePipeline(gst::Pipeline::new());
    let software = matches!(backend, Encoder::Software);
    let measured_frames = 24;
    let source = gst::ElementFactory::make("videotestsrc")
        .property(
            "num-buffers",
            if software { measured_frames + 1 } else { 1 },
        )
        .build()?;
    let format = match (gpu_only, video.hdr, video.ten_bit) {
        (true, true, _) => "RGB10A2_LE",
        (true, false, _) => "BGRx",
        (false, false, true) | (false, true, _) => "P010_10LE",
        _ => "NV12",
    };
    let raw = gst::Caps::builder("video/x-raw")
        .field("format", format)
        .field("width", video.width as i32)
        .field("height", video.height as i32)
        .field("framerate", crate::framerate(video))
        .field_if_some(
            "colorimetry",
            if gpu_only {
                video.hdr.then_some("1:1:14:7")
            } else {
                Some(video.colorimetry())
            },
        )
        .build();
    let filter = gst::ElementFactory::make("capsfilter")
        .property("caps", raw)
        .build()?;
    let mut elements = vec![source, filter];
    if gpu_only {
        elements.push(gst::ElementFactory::make("cudaupload").build()?);
    }
    if !software {
        // Reuse a GPU-resident input frame, as capture does. Regenerating a
        // 4K RGB pattern on the CPU for every frame measures the generator.
        let repeat = gst::ElementFactory::make("imagefreeze")
            .property("num-buffers", measured_frames + 1)
            .build()?;
        let mut caps = gst::Caps::builder("video/x-raw")
            .field("framerate", crate::framerate(video))
            .build();
        if gpu_only {
            caps.make_mut()
                .set_features(0, Some(gst::CapsFeatures::new(["memory:CUDAMemory"])));
        }
        elements.extend([
            repeat,
            gst::ElementFactory::make("capsfilter")
                .property("caps", caps)
                .build()?,
        ]);
    }
    if gpu_only {
        let output = gst::Caps::builder("video/x-raw")
            .features(["memory:CUDAMemory"])
            .field(
                "format",
                if video.is_ten_bit() {
                    "P010_10LE"
                } else {
                    "NV12"
                },
            )
            .field("colorimetry", video.colorimetry())
            .build();
        elements.push(gst::ElementFactory::make("cudaconvertscale").build()?);
        elements.push(
            gst::ElementFactory::make("capsfilter")
                .property("caps", output)
                .build()?,
        );
    }
    let (send, mut packets) = mpsc::channel(2);
    let state = Arc::new(Shared::default());
    let bridge = if let Some(encoder) = encoder {
        let (parser, caps) = encoded_output(video)?;
        append_encoder(&mut elements, encoder, false)?;
        elements.extend([parser, caps]);
        None
    } else {
        let mut selected = video.clone();
        selected.encoder = backend.clone();
        Some(external::ExternalEncoder::start(
            &selected,
            send,
            state.clone(),
        )?)
    };
    let sink = gst_app::AppSink::builder()
        .sync(false)
        .max_buffers(1)
        .build();
    elements.push(sink.clone().upcast());
    graph.0.add_many(&elements)?;
    gst::Element::link_many(&elements)?;
    graph.0.set_state(gst::State::Playing)?;
    let mut started = Instant::now();
    let deadline = started + PROBE_LIMIT;
    for index in 0..=measured_frames {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let sample = sink
            .try_pull_sample(gst::ClockTime::from_nseconds(remaining.as_nanos() as u64))
            .ok_or_else(|| no_sample(&graph.0))?;
        if let Some(bridge) = &bridge {
            bridge.input.submit(&sample)?;
            loop {
                if let Ok(packet) = packets.try_recv() {
                    if video.hdr && index == 0 {
                        verify_hdr_packet(video.codec, &packet.payload)?;
                    }
                    state
                        .queued_bytes
                        .fetch_sub(packet.payload.len(), std::sync::atomic::Ordering::AcqRel);
                    break;
                }
                state.check()?;
                if Instant::now() >= deadline {
                    return Err(mss_media::TimedOut("external encoder probe timed out").into());
                }
                std::thread::sleep(Duration::from_micros(250));
            }
        } else {
            let buffer = sample
                .buffer()
                .context("encoder probe returned an empty sample")?;
            if index == 0 && video.hdr {
                verify_hdr_packet(video.codec, buffer.map_readable()?.as_slice())?;
            }
            let size = buffer.size();
            ensure!(
                (1..=MAX_CAPTURE_PAYLOAD).contains(&size),
                "encoded frame exceeds transport bounds"
            );
        }
        if index == 0 {
            started = Instant::now();
        }
    }
    let fps = f64::from(measured_frames) / started.elapsed().as_secs_f64();
    ensure!(
        fps >= f64::from(video.fps),
        "encoder sustained {fps:.1} fps at {}x{}",
        video.width,
        video.height
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_probe_timeout_is_retried_instead_of_blacklisting_the_encoder() {
        let roundtrip = |result| {
            let (code, line) = probe_reply(result);
            decode_probe_reply(Some(code), line.as_bytes())
        };
        let cache = Cache::default();
        let now = Instant::now();
        let slow = anyhow::Error::new(mss_media::TimedOut("no frames")).context("encoder");
        let error = cached(&cache, "gpu", now, || roundtrip(Err(slow))).unwrap_err();
        assert!(error.is::<mss_media::TimedOut>());
        assert!(error.to_string().contains("no frames"));
        cached(&cache, "gpu", now, || roundtrip(Ok(()))).unwrap();
        let refused = roundtrip(Err(anyhow::anyhow!("unsupported"))).unwrap_err();
        assert!(!refused.is::<mss_media::TimedOut>());
    }

    #[test]
    fn probe_results_are_remembered_and_failures_expire() {
        let cache = Cache::default();
        let calls = std::cell::Cell::new(0);
        let start = Instant::now();
        let run = |key, now, ok: bool| {
            cached(&cache, key, now, || {
                calls.set(calls.get() + 1);
                ensure!(ok, "no session");
                Ok(())
            })
        };
        assert!(run("good", start, true).is_ok());
        assert!(run("good", start + FAILURE_TTL * 2, false).is_ok());
        assert_eq!(calls.get(), 1);
        assert_eq!(
            run("bad", start, false).unwrap_err().to_string(),
            "no session"
        );
        let soon = start + FAILURE_TTL - Duration::from_secs(1);
        assert_eq!(
            run("bad", soon, true).unwrap_err().to_string(),
            "no session"
        );
        assert_eq!(calls.get(), 2);
        assert!(run("bad", start + FAILURE_TTL, true).is_ok());
        assert_eq!(calls.get(), 3);
        // A busy GPU's failure holds only for the launch that saw it.
        let loaded = |now, fps: Option<&str>| {
            cached(&cache, "loaded", now, || match fps {
                Some(fps) => bail!("encoder sustained {fps} fps at 3840x2160"),
                None => Ok(()),
            })
        };
        assert!(loaded(start, Some("41.0")).is_err());
        assert!(loaded(start + TRANSIENT_TTL / 2, None).is_err());
        assert!(loaded(start + TRANSIENT_TTL, None).is_ok());
        // A timeout is not remembered and keeps its type.
        let slow = || {
            cached(&cache, "slow", start, || {
                calls.set(calls.get() + 1);
                Err(mss_media::TimedOut("encoder probe timed out").into())
            })
        };
        let before = calls.get();
        assert!(slow().unwrap_err().is::<mss_media::TimedOut>());
        assert!(slow().unwrap_err().is::<mss_media::TimedOut>());
        assert_eq!(calls.get(), before + 2);
    }

    #[test]
    fn a_pipeline_error_is_not_a_timeout() {
        gst::init().unwrap();
        let run = |description: &str| {
            let graph = ProbePipeline(
                gst::parse::launch(description)
                    .unwrap()
                    .downcast::<gst::Pipeline>()
                    .unwrap(),
            );
            let sink = graph.0.by_name("sink").unwrap();
            let sink = sink.downcast::<gst_app::AppSink>().unwrap();
            graph.0.set_state(gst::State::Playing).unwrap();
            assert!(
                sink.try_pull_sample(gst::ClockTime::from_seconds(2))
                    .is_none()
            );
            no_sample(&graph.0)
        };
        let failed = run(
            "videotestsrc num-buffers=3 ! identity error-after=1 ! appsink name=sink sync=false",
        );
        assert!(!failed.is::<mss_media::TimedOut>());
        assert!(
            failed.to_string().starts_with("encoder stopped: "),
            "{failed}"
        );
        let slow = run("videotestsrc num-buffers=0 ! appsink name=sink sync=false");
        assert!(slow.is::<mss_media::TimedOut>());
    }

    #[test]
    fn the_one_encoder_rule_picks_success_then_the_first_timeout_and_refuses_only_when_certain() {
        use mss_media::encoder_cache::{Outcome, Probe, VERSION};
        let vaapi = |n: u32| Encoder::Vaapi {
            device: format!("/dev/dri/renderD{n}"),
        };
        let candidates = |width| {
            [128, 129, 130].map(|n| VideoConfig {
                width,
                encoder: vaapi(n),
                ..Default::default()
            })
        };
        #[derive(Clone, Copy)]
        enum P {
            Works,
            Certain,
            Slow,
        }
        let choose = |width, outcomes: [P; 3], cache: Option<&EncoderCache>| {
            let mut probed = Vec::new();
            let choice = choose_encoder(candidates(width), true, cache, |video, _| {
                let at = [128, 129, 130]
                    .iter()
                    .position(|&n| video.encoder == vaapi(n))
                    .unwrap();
                probed.push(at);
                match outcomes[at] {
                    P::Works => Ok(()),
                    P::Certain => bail!("no VA session"),
                    P::Slow => Err(mss_media::TimedOut("encoder probe timed out").into()),
                }
            });
            let choice = match choice {
                EncoderChoice::Chosen { video, probed } => Some((video.encoder, probed)),
                EncoderChoice::CertainFailure(_) => None,
            };
            (choice, probed)
        };
        use P::*;
        // (outcomes per candidate) -> chosen device and whether it was probed.
        let table = [
            ([Works, Works, Works], Some((vaapi(128), true))),
            ([Certain, Slow, Works], Some((vaapi(130), true))),
            ([Certain, Slow, Certain], Some((vaapi(129), false))),
            ([Slow, Slow, Slow], Some((vaapi(128), false))),
            ([Certain, Certain, Certain], None),
        ];
        for (outcomes, expected) in table {
            assert_eq!(choose(1301, outcomes, None).0, expected);
        }
        // A cache-known unsupport is skipped without probing.
        let cache = EncoderCache {
            version: VERSION,
            fingerprint: String::new(),
            probes: vec![Probe {
                encoder: vaapi(128),
                codec: VideoCodec::H264,
                ten_bit: false,
                outcome: Outcome::Unsupported,
            }],
        };
        let (choice, probed) = choose(1302, [Works, Slow, Certain], Some(&cache));
        assert_eq!(choice, Some((vaapi(129), false)));
        assert_eq!(probed, vec![1, 2]);
        // So is this process's remembered certain failure.
        let known = &candidates(1303)[0];
        PROBED.lock().unwrap().insert(
            mode_key(known, &known.encoder, true),
            (Err("no session".into()), Instant::now()),
        );
        let (choice, probed) = choose(1303, [Works, Slow, Certain], None);
        assert_eq!(choice, Some((vaapi(129), false)));
        assert_eq!(probed, vec![1, 2]);
    }

    #[test]
    fn only_a_remembered_certain_failure_is_a_known_failure() {
        let cfg = VideoConfig {
            width: 1234,
            encoder: Encoder::Nvenc,
            ..Default::default()
        };
        // Never probed, or probed only to a timeout (never stored): not known.
        assert!(!probe_known_failure(&cfg, true));
        let key = mode_key(&cfg, &cfg.encoder, true);
        PROBED
            .lock()
            .unwrap()
            .insert(key.clone(), (Err("no session".into()), Instant::now()));
        assert!(probe_known_failure(&cfg, true));
        assert!(!probe_known_failure(&cfg, false));
        PROBED.lock().unwrap().insert(key, (Ok(()), Instant::now()));
        assert!(!probe_known_failure(&cfg, true));
    }

    #[test]
    fn software_av1_encodes_complete_temporal_units_at_the_requested_mode() {
        let cfg = VideoConfig {
            width: 320,
            height: 240,
            fps: 30,
            bitrate_kbps: 1000,
            codec: VideoCodec::Av1,
            container: mss_media::VideoContainer::Obu,
            encoder: Encoder::Software,
            ..Default::default()
        };
        assert_eq!(probe_video_mode(&cfg, false).unwrap(), Encoder::Software);
        assert!(probe_video_mode(&cfg, true).is_err());
        assert_eq!(
            probe_video_mode(&VideoConfig { hdr: true, ..cfg }, false).unwrap(),
            Encoder::Software
        );
    }

    #[test]
    #[ignore = "requires Intel VA HEVC Main 10 and the GStreamer VA plugin"]
    fn vaapi_probe_verifies_p010_sequence_headers() {
        gst::init().unwrap();
        let va = gst::ElementFactory::make("vah265lpenc").build().unwrap();
        let cfg = VideoConfig {
            width: 3840,
            height: 2160,
            fps: 60,
            bitrate_kbps: 65000,
            codec: VideoCodec::Hevc,
            encoder: Encoder::Vaapi {
                device: va.property("device-path"),
            },
            container: mss_media::VideoContainer::AnnexB,
            hdr: true,
            ..Default::default()
        };
        assert_eq!(probe_video_mode(&cfg, false).unwrap(), cfg.encoder);
    }

    #[test]
    #[ignore = "requires NVIDIA CUDA, HEVC Main 10 NVENC and GStreamer nvcodec"]
    fn native_probe_negotiates_cuda_p010_and_hevc_main10_at_4k60() {
        let cfg = VideoConfig {
            width: 3840,
            height: 2160,
            fps: 60,
            bitrate_kbps: 65000,
            codec: VideoCodec::Hevc,
            container: mss_media::VideoContainer::AnnexB,
            hdr: true,
            ..Default::default()
        };
        assert_eq!(probe_video_mode(&cfg, true).unwrap(), Encoder::Nvenc);
    }
}
