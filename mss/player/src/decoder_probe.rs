//! Decode a short, locally embedded synthetic workload using the live pipeline.
//! HDR decodes to P010 in system memory; the conversion to RGB is a shader in the
//! playback window, whose swapchain support is checked separately on that window.
use anyhow::{Context, Result, bail, ensure};
use gstreamer::{self as gst, prelude::*};
use mss_media::VideoCodec;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const FAILURE_TTL: Duration = Duration::from_secs(600);
type Cache<K> = Mutex<HashMap<K, (Result<(), String>, Instant)>>;

/// Remember a probe result: a success for the life of the process, a failure
/// for ten minutes (an encoder can be busy, a driver can be reloaded).
fn cached<K: Eq + Hash>(
    cache: &Cache<K>,
    key: K,
    now: Instant,
    probe: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if let Some((result, at)) = cache.lock().unwrap().get(&key)
        && (result.is_ok() || now.duration_since(*at) < FAILURE_TTL)
    {
        return result.clone().map_err(anyhow::Error::msg);
    }
    // The lock is not held while the probe runs: it can take seconds.
    let result = probe().map_err(|error| format!("{error:#}"));
    cache.lock().unwrap().insert(key, (result.clone(), now));
    result.map_err(anyhow::Error::msg)
}

/// Codec, fixture mode, fps, hdr, the rate factor (as bits) and the decoder (none: decodebin).
type DecoderKey = (String, (u32, u32), u32, bool, u64, Option<&'static str>);
static PROBED: LazyLock<Cache<DecoderKey>> = LazyLock::new(Cache::default);
/// The decoder the last passing probe chose per codec and depth; absent means decodebin.
static CHOSEN: LazyLock<Mutex<HashMap<(String, bool), &'static str>>> =
    LazyLock::new(Mutex::default);

/// Checks that passed in an earlier process, by [`pass_name`]: each stream is a new process.
static KNOWN: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);
/// Checks that passed in this process and were not known.
static PASSED: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// A decoder failed or stayed too slow in the stream: a remembered pass may be out of date.
static DOUBT: AtomicBool = AtomicBool::new(false);

/// Take over the checks an earlier process passed ([`take_passed_probes`]).
pub fn know_passed_probes(names: impl IntoIterator<Item = String>) {
    KNOWN.lock().unwrap().extend(names);
}
/// The checks that ran and passed since the last call.
pub fn take_passed_probes() -> Vec<String> {
    std::mem::take(&mut PASSED.lock().unwrap())
}
pub(crate) fn doubt_passes() {
    DOUBT.store(true, Relaxed);
}
/// True once after a decoder let the stream down: forget the remembered checks.
pub fn take_probe_doubt() -> bool {
    DOUBT.swap(false, Relaxed)
}

/// Everything a pass depends on in this process; the caller adds the machine and the build.
/// The candidates are in it, so another decoder installed, removed or chosen in Settings is
/// checked again.
fn pass_name(key: &DecoderKey, candidates: &[&str]) -> String {
    let plugin = key
        .5
        .and_then(gst::ElementFactory::find)
        .and_then(|factory| factory.plugin())
        .map(|plugin| plugin.version());
    let gstreamer = gst::version_string();
    format!("{gstreamer} {plugin:?} {key:?} {candidates:?}")
}

/// The decoder a stream of this codec and depth plays with, if a probe chose one.
pub(crate) fn chosen(codec: VideoCodec, hdr: bool) -> Option<&'static str> {
    CHOSEN
        .lock()
        .unwrap()
        .get(&(format!("{codec:?}"), hdr))
        .copied()
}

/// The first candidate whose probe passes, and why each earlier one failed.
fn first_working(
    candidates: &[&'static str],
    mut probe: impl FnMut(&'static str) -> Result<()>,
) -> (Option<&'static str>, Vec<String>) {
    let mut failures = Vec::new();
    for &name in candidates {
        match probe(name) {
            Ok(()) => return (Some(name), failures),
            Err(error) => failures.push(format!("{name}: {error:#}")),
        }
    }
    (None, failures)
}

const MODES: [(u32, u32); 4] = [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)];
const WARMUP: u32 = 8;
const FRAMES: u32 = 40;

/// The smallest workload with at least as many pixels as the request, and the
/// factor to raise the required rate by when the request is larger than all.
fn fixture(
    codec: VideoCodec,
    hdr: bool,
    width: u32,
    height: u32,
) -> Result<(&'static [u8], (u32, u32), f64)> {
    ensure!(
        (1..=8192).contains(&width) && (1..=8192).contains(&height),
        "invalid decoder mode"
    );
    let pixels = width * height;
    let index = MODES
        .iter()
        .position(|&(w, h)| pixels <= w * h)
        .unwrap_or(MODES.len() - 1);
    let (w, h) = MODES[index];
    let factor = (f64::from(pixels) / f64::from(w * h)).max(1.0);
    macro_rules! clips {
        ($name:literal) => {
            [
                include_bytes!(concat!("../fixtures/decoder/", $name, "-720.au")).as_slice(),
                include_bytes!(concat!("../fixtures/decoder/", $name, "-1080.au")).as_slice(),
                include_bytes!(concat!("../fixtures/decoder/", $name, "-1440.au")).as_slice(),
                include_bytes!(concat!("../fixtures/decoder/", $name, "-2160.au")).as_slice(),
            ]
        };
    }
    let clips = match (codec, hdr) {
        (VideoCodec::H264, false) => clips!("h264-8"),
        (VideoCodec::H264, true) => bail!("HDR requires a ten-bit codec"),
        (VideoCodec::Hevc, false) => clips!("hevc-8"),
        (VideoCodec::Hevc, true) => clips!("hevc-10"),
        (VideoCodec::Av1, false) => clips!("av1-8"),
        (VideoCodec::Av1, true) => clips!("av1-10"),
    };
    Ok((clips[index], MODES[index], factor))
}

fn units(mut clip: &'static [u8]) -> Result<Vec<&'static [u8]>> {
    let mut frames = Vec::with_capacity(8);
    while !clip.is_empty() {
        let (len, tail) = clip.split_at_checked(4).context("invalid probe frame")?;
        let size = u32::from_le_bytes(len.try_into()?) as usize;
        let (frame, rest) = tail
            .split_at_checked(size)
            .context("truncated probe frame")?;
        ensure!(size > 0 && frames.len() < 8, "invalid decoder workload");
        frames.push(frame);
        clip = rest;
    }
    ensure!(frames.len() == 8, "decoder workload incomplete");
    Ok(frames)
}

/// The mode (width, height, fps) the last probe of a codec and depth ran at.
type Modes = Mutex<HashMap<(String, bool), (u32, u32, u32)>>;
static MODE: LazyLock<Modes> = LazyLock::new(Mutex::default);

/// Only the first choice is remembered: after a failure the next start tries it again. A
/// software decoder never is, as the version of its own library is not known here.
fn rememberable(codec: VideoCodec, candidates: &[&'static str]) -> Option<&'static str> {
    let first = *candidates.first()?;
    (!super::decoder_policy::software(codec).contains(&first)).then_some(first)
}

fn decoder_key(
    codec: VideoCodec,
    mode: (u32, u32),
    fps: u32,
    hdr: bool,
    factor: f64,
    decoder: Option<&'static str>,
) -> DecoderKey {
    let codec = format!("{codec:?}");
    (codec, mode, fps, hdr, factor.to_bits(), decoder)
}

/// One decoder (none: decodebin) at a mode, remembered by [`cached`].
fn probe_one(
    codec: VideoCodec,
    (width, height, fps): (u32, u32, u32),
    hdr: bool,
    decoder: Option<&'static str>,
) -> Result<()> {
    let (clip, mode, factor) = fixture(codec, hdr, width, height)?;
    let key = decoder_key(codec, mode, fps, hdr, factor, decoder);
    cached(&PROBED, key, Instant::now(), || {
        probe_workload(codec, hdr, fps, clip, mode, factor, decoder)
    })
}

pub fn probe_decoder(
    codec: VideoCodec,
    width: u32,
    height: u32,
    fps: u32,
    hdr: bool,
) -> Result<()> {
    ensure!((1..=240).contains(&fps), "invalid decoder frame rate");
    let (_, size, factor) = fixture(codec, hdr, width, height)?;
    let mode = (width, height, fps);
    let probe = |decoder| probe_one(codec, mode, hdr, decoder);
    gst::init()?;
    MODE.lock()
        .unwrap()
        .insert((format!("{codec:?}"), hdr), mode);
    let candidates = super::decoder_policy::installed(codec);
    let first = rememberable(codec, &candidates).map(|name| {
        let key = decoder_key(codec, size, fps, hdr, factor, Some(name));
        let pass = pass_name(&key, &candidates);
        let known = KNOWN.lock().unwrap().contains(&pass);
        if known {
            let passed = (Ok(()), Instant::now());
            PROBED.lock().unwrap().entry(key).or_insert(passed);
        }
        (name, pass, known)
    });
    let (found, failures) = first_working(&candidates, |name| probe(Some(name)));
    if let Some(name) = found {
        if let Some((first, pass, false)) = first
            && first == name
        {
            PASSED.lock().unwrap().push(pass);
        }
        // Named once per probed mode: a software decoder costs a core and several ms a frame.
        let kind = if super::decoder_policy::software(codec).contains(&name) {
            "software"
        } else {
            "hardware"
        };
        eprintln!("MyGS video: decoder {name} ({kind}) for {codec:?} {width}x{height}@{fps}");
        CHOSEN
            .lock()
            .unwrap()
            .insert((format!("{codec:?}"), hdr), name);
        return Ok(());
    }
    CHOSEN.lock().unwrap().remove(&(format!("{codec:?}"), hdr));
    // Nothing on MyGS's list played it: today's decodebin ranking decides.
    probe(None).with_context(|| {
        if failures.is_empty() {
            "no listed decoder installed".to_owned()
        } else {
            failures.join("; ")
        }
    })
}

/// The first decoder after `current` in `order` whose probe passes.
fn next_passing(
    order: &[&'static str],
    current: &str,
    probe: impl FnMut(&'static str) -> Result<()>,
) -> Option<&'static str> {
    let index = order.iter().position(|name| *name == current)?;
    let (found, failures) = first_working(&order[index + 1..], probe);
    for failure in failures {
        eprintln!("MyGS video: decoder skipped: {failure}");
    }
    found
}

/// The decoder that takes over from `current` after its errors: the next installed one that
/// plays the mode this codec was probed at (a later decoder was never probed at connect).
/// A probe not yet remembered runs here, on the caller's thread, and can take seconds.
pub(crate) fn next_working(codec: VideoCodec, hdr: bool, current: &str) -> Option<&'static str> {
    let mode = *MODE.lock().unwrap().get(&(format!("{codec:?}"), hdr))?;
    next_passing(&super::decoder_policy::installed(codec), current, |name| {
        probe_one(codec, mode, hdr, Some(name))
    })
}

fn probe_workload(
    codec: VideoCodec,
    hdr: bool,
    fps: u32,
    clip: &'static [u8],
    mode: (u32, u32),
    factor: f64,
    decoder: Option<&str>,
) -> Result<()> {
    let units = units(clip)?;
    gst::init()?;
    let measure = || measure_workload(codec, hdr, fps, mode, &units, decoder);
    let target = f64::from(fps) * factor;
    let mut rate = measure()?;
    // A cold GPU or a brief scheduler stall can straddle the requested rate.
    // Repeat only a marginal miss. Negotiation errors and slow paths fail fast.
    if (target * 0.80..target).contains(&rate) {
        rate = rate.max(measure()?);
    }
    ensure!(
        rate >= target,
        "decoder workload sustained {rate:.1} fps at {}x{} (required {target:.1})",
        mode.0,
        mode.1
    );
    Ok(())
}

fn measure_workload(
    codec: VideoCodec,
    hdr: bool,
    fps: u32,
    mode: (u32, u32),
    units: &[&'static [u8]],
    decoder: Option<&str>,
) -> Result<f64> {
    let (pipeline, source, sink) = super::live::decode_pipeline(codec, hdr, decoder, false)?;
    let result = (|| -> Result<f64> {
        pipeline.set_state(gst::State::Playing)?;
        for index in 0..FRAMES {
            let mut buf = gst::Buffer::from_slice(units[index as usize % units.len()]);
            buf.get_mut().context("decoder workload buffer")?.set_pts(
                gst::ClockTime::from_nseconds(u64::from(index) * 1_000_000_000 / u64::from(fps)),
            );
            source.push_buffer(buf)?;
        }
        source.end_of_stream()?;
        let bus = pipeline.bus().context("decoder probe bus missing")?;
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut count = 0;
        let mut start = None;
        while count < FRAMES {
            if let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(40)) {
                if count == 0 {
                    let info = gstreamer_video::VideoInfo::from_caps(
                        sample.caps().context("decoder probe caps missing")?,
                    )?;
                    ensure!(
                        (info.width(), info.height()) == mode,
                        "decoder workload dimensions changed"
                    );
                }
                count += 1;
                if count == WARMUP {
                    start = Some(Instant::now());
                }
            } else {
                if let Some(msg) = bus.pop_filtered(&[gst::MessageType::Error])
                    && let gst::MessageView::Error(err) = msg.view()
                {
                    bail!("decoder probe failed: {}", err.error());
                }
                ensure!(
                    !sink.is_eos(),
                    "decoder probe ended early ({count}/{FRAMES})"
                );
            }
            ensure!(Instant::now() < deadline, "decoder probe timed out");
        }
        let elapsed = start
            .context("decoder probe lost warmup")?
            .elapsed()
            .as_secs_f64();
        Ok(f64::from(FRAMES - WARMUP) / elapsed)
    })();
    let stopped = pipeline.set_state(gst::State::Null);
    let rate = result?;
    stopped?;
    Ok(rate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workloads_cover_the_requested_dimensions_and_depth() -> Result<()> {
        for (w, h) in MODES {
            for (codec, hdr) in [
                (VideoCodec::H264, false),
                (VideoCodec::Hevc, false),
                (VideoCodec::Hevc, true),
                (VideoCodec::Av1, false),
                (VideoCodec::Av1, true),
            ] {
                let (clip, size, factor) = fixture(codec, hdr, w, h)?;
                assert_eq!((size, factor), ((w, h), 1.0));
                assert_eq!(units(clip)?.len(), 8);
            }
        }
        assert_eq!(fixture(VideoCodec::Hevc, true, 1921, 1081)?.1, (2560, 1440));
        assert!(fixture(VideoCodec::H264, true, 1280, 720).is_err());
        assert!(fixture(VideoCodec::Av1, false, 0, 720).is_err());
        assert!(fixture(VideoCodec::Av1, false, 8193, 720).is_err());
        Ok(())
    }

    #[test]
    fn sizes_beyond_the_largest_workload_scale_the_required_rate() -> Result<()> {
        let largest = (3840, 2160);
        for (w, h, expected) in [
            (5120, 1440, 1.0),
            (3840, 2400, 2400.0 / 2160.0),
            (4096, 2160, 4096.0 / 3840.0),
            (7680, 4320, 4.0),
        ] {
            let (_, mode, factor) = fixture(VideoCodec::Av1, false, w, h)?;
            assert_eq!(mode, largest);
            assert!((factor - expected).abs() < 1e-9, "{w}x{h}: {factor}");
        }
        Ok(())
    }

    #[test]
    fn probe_results_are_remembered_and_failures_expire() {
        let cache = Cache::default();
        let calls = std::cell::Cell::new(0);
        let start = Instant::now();
        let run = |key, now, ok: bool| {
            cached(&cache, key, now, || {
                calls.set(calls.get() + 1);
                ensure!(ok, "busy");
                Ok(())
            })
        };
        assert!(run("good", start, true).is_ok());
        assert!(run("good", start + FAILURE_TTL * 2, false).is_ok());
        assert_eq!(calls.get(), 1);
        assert_eq!(run("bad", start, false).unwrap_err().to_string(), "busy");
        let soon = start + FAILURE_TTL - Duration::from_secs(1);
        assert_eq!(run("bad", soon, true).unwrap_err().to_string(), "busy");
        assert_eq!(calls.get(), 2);
        assert!(run("bad", start + FAILURE_TTL, true).is_ok());
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn a_remembered_pass_names_everything_it_depends_on() -> Result<()> {
        gst::init()?;
        let key =
            |size, fps| decoder_key(VideoCodec::Hevc, size, fps, false, 1.0, Some("vah265dec"));
        let (hd, both) = (key((1920, 1080), 60), ["vah265dec", "avdec_h265"]);
        let pass = pass_name(&hd, &both);
        assert_eq!(pass, pass_name(&hd.clone(), &both));
        assert_ne!(pass, pass_name(&key((3840, 2160), 60), &both));
        assert_ne!(pass, pass_name(&key((1920, 1080), 120), &both));
        assert_ne!(pass, pass_name(&hd, &["vah265dec"]));
        let (mut codec, mut hdr, mut decoder) = (hd.clone(), hd.clone(), hd.clone());
        codec.0 = "Av1".into();
        hdr.3 = true;
        decoder.5 = Some("nvh265dec");
        for other in [codec, hdr, decoder] {
            assert_ne!(pass, pass_name(&other, &both));
        }
        assert_eq!(rememberable(VideoCodec::Hevc, &both), Some("vah265dec"));
        assert_eq!(rememberable(VideoCodec::Hevc, &both[1..]), None, "software");
        assert_eq!(rememberable(VideoCodec::Hevc, &[]), None);
        Ok(())
    }

    /// Does nothing without a hardware H.264 decoder. The rate is one few devices reach, and the time
    /// limit shows that the clip was not decoded.
    #[test]
    fn a_known_pass_skips_the_workload_and_is_not_reported_again() -> Result<()> {
        gst::init()?;
        let candidates = super::super::decoder_policy::installed(VideoCodec::H264);
        let Some(first) = rememberable(VideoCodec::H264, &candidates) else {
            return Ok(());
        };
        let (width, height, fps) = (7680, 4320, 240);
        let (_, size, factor) = fixture(VideoCodec::H264, false, width, height)?;
        let key = decoder_key(VideoCodec::H264, size, fps, false, factor, Some(first));
        know_passed_probes([pass_name(&key, &candidates)]);
        let at = Instant::now();
        probe_decoder(VideoCodec::H264, width, height, fps, false)?;
        assert!(
            at.elapsed() < Duration::from_millis(100),
            "decoded the clip"
        );
        assert!(take_passed_probes().is_empty(), "a known pass is not new");
        Ok(())
    }

    #[test]
    fn probe_falls_through_to_the_first_decoder_that_plays() {
        let calls = std::cell::RefCell::new(Vec::new());
        let (found, failures) = first_working(&["vah265dec", "nvh265dec", "avdec_h265"], |n| {
            calls.borrow_mut().push(n);
            ensure!(n == "nvh265dec", "negotiation failed");
            Ok(())
        });
        assert_eq!(found, Some("nvh265dec"));
        assert_eq!(*calls.borrow(), ["vah265dec", "nvh265dec"]);
        assert_eq!(failures, ["vah265dec: negotiation failed"]);
        let (found, failures) = first_working(&["vaav1dec", "dav1ddec"], |_| bail!("slow"));
        assert_eq!((found, failures.len()), (None, 2));
        assert_eq!(first_working(&[], |_| Ok(())).0, None);
    }

    #[test]
    fn a_failing_decoder_hands_over_to_the_next_one_that_passes_its_probe() {
        let order = ["vah265dec", "nvh265dec", "avdec_h265"];
        let slow = |n: &'static str| -> Result<()> {
            ensure!(n != "avdec_h265", "sustained 21.0 fps");
            Ok(())
        };
        assert_eq!(next_passing(&order, "vah265dec", slow), Some("nvh265dec"));
        // The software decoder cannot keep the mode: nothing takes over.
        assert_eq!(next_passing(&order, "nvh265dec", slow), None);
        assert_eq!(next_passing(&order, "avdec_h265", |_| Ok(())), None);
        // A decoder outside the order (the setting changed) has no next one.
        assert_eq!(next_passing(&order, "x", |_| Ok(())), None);
        // A codec that was never probed has no mode to probe the next decoder at.
        assert_eq!(next_working(VideoCodec::Av1, true, "vaav1dec"), None);
    }

    #[test]
    #[ignore = "Wayland HDR-enabled output and installed HEVC Main 10 decoder"]
    fn hdr10_window_submission() -> Result<()> {
        let mut window = mss_window::Window::with_fullscreen("MyGS HDR10 test", 320, 180, false)?;
        let surface = window.surface_lease()?;
        surface.probe_hdr10()?;
        let mut player = crate::LivePlayer::start_hdr_with_window(
            VideoCodec::Hevc,
            surface,
            crate::LatencyProfile::Low,
            2,
        )?;
        let frames = units(fixture(VideoCodec::Hevc, true, 3840, 2160)?.0)?;
        let source = player.input();
        let origin = Instant::now();
        for index in 0..120 {
            let pts = index * 1_000_000_000 / 60;
            source.push_video(frames[index as usize % 8].to_vec(), pts)?;
            window.poll()?;
            player.present_pending()?;
            let due = origin + Duration::from_nanos(pts + 16_666_667);
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }
        let presented = player.rendered_video_frames();
        ensure!(presented > 0, "no HDR video presented");
        eprintln!(
            "submitted {presented} of 120 frames to HDR10 swapchain in {:.3}s",
            origin.elapsed().as_secs_f64()
        );
        player.stop()
    }

    #[test]
    #[ignore = "installed media decoders and sustained hardware throughput"]
    fn installed_decoder_workload() -> Result<()> {
        let codec = match std::env::var("MYGS_PROBE_CODEC")?.as_str() {
            "hevc" => VideoCodec::Hevc,
            "av1" => VideoCodec::Av1,
            "h264" => VideoCodec::H264,
            _ => bail!("unknown codec"),
        };
        probe_decoder(
            codec,
            std::env::var("MYGS_PROBE_WIDTH")?.parse()?,
            std::env::var("MYGS_PROBE_HEIGHT")?.parse()?,
            std::env::var("MYGS_PROBE_FPS")?.parse()?,
            std::env::var("MYGS_PROBE_HDR")? == "1",
        )
    }
}
