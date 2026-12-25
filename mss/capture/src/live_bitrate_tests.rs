use super::*;

// Pull from a bounded appsink. Each window is three seconds of encoded video
// time, independent of the machine's wall-clock encoding speed.
#[test]
fn software_h264_live_bitrate_changes_encoded_bytes_and_preserves_picture() -> Result<()> {
    encoded_windows(Encoder::Software, VideoCodec::H264, "I420")
}

#[test]
fn software_h264_capped_buffer_with_allowance_follows_live_bitrate() -> Result<()> {
    encoded_windows_with(Encoder::Software, VideoCodec::H264, "I420", |video| {
        video.frame_cap = true;
        video.tuning.vbv_allowance = 50;
    })
}

#[test]
#[ignore = "requires the optional GStreamer x265 encoder"]
fn software_hevc_capped_buffer_with_allowance_keeps_live_bitrate() -> Result<()> {
    encoded_windows_with(Encoder::Software, VideoCodec::Hevc, "NV12", |video| {
        video.frame_cap = true;
        video.tuning.vbv_allowance = 25;
    })
}

#[test]
#[ignore = "requires GStreamer av1enc, used only when FFmpeg has no SVT-AV1"]
fn software_av1_live_bitrate_changes_encoded_bytes_and_preserves_picture() -> Result<()> {
    encoded_windows(Encoder::Software, VideoCodec::Av1, "NV12")
}

#[test]
#[ignore = "requires the optional GStreamer x265 encoder"]
fn software_hevc_live_bitrate_changes_encoded_bytes_and_preserves_picture() -> Result<()> {
    encoded_windows(Encoder::Software, VideoCodec::Hevc, "NV12")
}

#[test]
#[ignore = "requires a VA-API H.264 encoder on /dev/dri/renderD128"]
fn vaapi_h264_live_bitrate_changes_encoded_bytes_and_preserves_picture() -> Result<()> {
    let device = "/dev/dri/renderD128".to_owned();
    encoded_windows(Encoder::Vaapi { device }, VideoCodec::H264, "NV12")
}

#[test]
#[ignore = "requires NVIDIA HEVC encoder; synthetic 10-bit frames only"]
fn nvenc_hevc_main10_live_bitrate_changes_encoded_bytes_and_preserves_picture() -> Result<()> {
    encoded_windows(Encoder::Nvenc, VideoCodec::Hevc, "P010_10LE")
}

// The stream default: constant bitrate with a one-frame buffer. A step that stays between
// half the buffer's rate and that rate changes in place; one outside it resizes the buffer,
// which restarts the element's session with a key frame (measured on the TV, 25 November 2026).
#[test]
#[ignore = "requires NVIDIA HEVC encoder"]
fn nvenc_hevc_capped_buffer_steps_in_place_inside_its_band() -> Result<()> {
    encoded_steps(Encoder::Nvenc, VideoCodec::Hevc, "NV12", 4500, 1, |video| {
        video.frame_cap = true;
    })
}

#[test]
#[ignore = "requires NVIDIA HEVC encoder"]
fn nvenc_hevc_capped_buffer_pays_a_keyframe_outside_its_band() -> Result<()> {
    encoded_steps(Encoder::Nvenc, VideoCodec::Hevc, "NV12", 1500, 3, |video| {
        video.frame_cap = true;
    })
}

fn encoded_windows(backend: Encoder, codec: VideoCodec, format: &str) -> Result<()> {
    encoded_windows_with(backend, codec, format, |_| {})
}

fn encoded_windows_with(
    backend: Encoder,
    codec: VideoCodec,
    format: &str,
    tune: impl FnOnce(&mut VideoConfig),
) -> Result<()> {
    // A step changes the rate in place: no IDR and no encoder restart. x265enc is the
    // exception, a keyframe per step.
    // shortcut: software HEVC keeps its keyframe per step; fix in encoders.rs if it is ever the usual encoder.
    let x265 = backend == Encoder::Software && codec == VideoCodec::Hevc;
    encoded_steps(backend, codec, format, 1500, if x265 { 3 } else { 1 }, tune)
}

/// Three windows at 8000, `low_kbps` and 8000 kbps with `keyframes` expected in all.
fn encoded_steps(
    backend: Encoder,
    codec: VideoCodec,
    format: &str,
    low_kbps: u32,
    expected: u32,
    tune: impl FnOnce(&mut VideoConfig),
) -> Result<()> {
    gst::init()?;
    let mut video = VideoConfig {
        width: 640,
        height: 360,
        fps: 30,
        bitrate_kbps: 8000,
        encoder: backend,
        hdr: format == "P010_10LE",
        codec,
        // No periodic keyframe in the test, so any keyframe after the first is a bitrate step's.
        idr_on_request: true,
        ..Default::default()
    };
    tune(&mut video);
    let encoder = native_encoder(&video, &video.encoder)?.context("encoder missing")?;
    let encoder_name = encoder
        .factory()
        .map(|f| f.name().to_string())
        .unwrap_or_default();
    let control = live_bitrate(encoder.clone(), &video).context("encoder lacks live control")?;
    let pacing_control = control.clone();
    assert_eq!(pacing_control.target_kbps(), video.bitrate_kbps);
    let pipeline = gst::Pipeline::new();
    let source = gst::ElementFactory::make("videotestsrc")
        .property_from_str("pattern", "snow")
        .build()?;
    let filter = gst::ElementFactory::make("capsfilter")
        .property(
            "caps",
            gst::Caps::builder("video/x-raw")
                .field("format", format)
                .field("width", video.width as i32)
                .field("height", video.height as i32)
                .field("framerate", gst::Fraction::new(video.fps as i32, 1))
                .build(),
        )
        .build()?;
    let sink = make_sink("video_output")?;
    let mut elements = vec![source, filter];
    append_encoder(&mut elements, encoder, false)?;
    let (parser, caps) = encoded_output(&video)?;
    elements.extend([parser, caps, sink.clone().upcast()]);
    pipeline.add_many(&elements)?;
    gst::Element::link_many(&elements)?;
    pipeline.set_state(gst::State::Playing)?;
    let result = (|| -> Result<()> {
        let mut previous_caps = None;
        let mut previous_pts = None;
        let mut keyframes = 0;
        let mut stream = tempfile::NamedTempFile::new()?;
        let mut window = |kbps| -> Result<usize> {
            control.set(kbps)?;
            assert_eq!(pacing_control.target_kbps(), kbps);
            let mut bytes = 0;
            for index in 0..90 {
                let sample = sink
                    .try_pull_sample(gst::ClockTime::from_seconds(4))
                    .context("live encoder timed out")?;
                let mut picture = sample
                    .caps()
                    .context("encoded picture caps missing")?
                    .to_owned();
                // HEVC's level signals bitrate limits and may change with the target.
                // Geometry, codec, profile, sampling, depth and color must all hold.
                picture
                    .make_mut()
                    .structure_mut(0)
                    .context("picture caps")?
                    .remove_field("level");
                let caps = picture.as_ref();
                if let Some(previous) = previous_caps.as_ref() {
                    ensure!(
                        caps == previous,
                        "picture caps changed during reconfiguration: {previous:?} -> {caps:?}"
                    );
                } else {
                    if video.hdr {
                        let profile = caps
                            .structure(0)
                            .context("HEVC caps")?
                            .get::<&str>("profile")?;
                        ensure!(profile == "main-10", "expected HEVC Main 10, got {profile}");
                    }
                    previous_caps = Some(caps.to_owned());
                }
                let buffer = sample.buffer().context("encoded picture missing")?;
                let pts = buffer.pts().context("encoded timestamp missing")?;
                ensure!(
                    previous_pts.is_none_or(|old| pts > old),
                    "timestamps moved backward"
                );
                previous_pts = Some(pts);
                if !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT) {
                    keyframes += 1;
                }
                std::io::Write::write_all(stream.as_file_mut(), &buffer.map_readable()?)?;
                if index >= 30 {
                    bytes += buffer.size();
                }
            }
            Ok(bytes)
        };
        let high = window(8000)?;
        let low = window(low_kbps)?;
        let recovered = window(8000)?;
        eprintln!(
            "{encoder_name} bytes in 60 frames at 8000, {low_kbps} and 8000 kbps: {high}, {low}, {recovered}"
        );
        // Under half the bytes for a rate under half; else under the midpoint of the two rates.
        let (num, den) = if low_kbps * 2 < 8000 {
            (1, 2)
        } else {
            (8000 + low_kbps as usize, 16_000)
        };
        ensure!(
            low * den < high * num && low * den < recovered * num,
            "encoder ignored live target"
        );
        ensure!(
            keyframes == expected,
            "{keyframes} keyframes in 270 pictures"
        );
        let format = match codec {
            VideoCodec::H264 => "h264",
            VideoCodec::Hevc => "hevc",
            VideoCodec::Av1 => "obu",
        };
        let decoded = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-xerror", "-f", format, "-i"])
            .arg(stream.path())
            .args(["-f", "framecrc", "-"])
            .output()?;
        ensure!(
            decoded.status.success(),
            "decode failed: {}",
            String::from_utf8_lossy(&decoded.stderr)
        );
        let frames = std::str::from_utf8(&decoded.stdout)?
            .lines()
            .filter(|l| !l.starts_with('#'))
            .count();
        ensure!(frames == 270, "decoded {frames} of 270 pictures");
        Ok(())
    })();
    pipeline.set_state(gst::State::Null)?;
    result
}
