//! Explicit opt-in synthetic NVENC characterization, without PipeWire/capture.
use super::*;

#[test]
fn va_encoders_use_one_reference_frame() -> Result<()> {
    gst::init()?;
    let mut checked = 0;
    for entry in std::fs::read_dir("/dev/dri")
        .into_iter()
        .flatten()
        .flatten()
    {
        let node = entry.path().to_string_lossy().into_owned();
        if !node.contains("renderD") {
            continue;
        }
        for codec in [VideoCodec::H264, VideoCodec::Hevc] {
            let video = VideoConfig {
                codec,
                container: codec.container(),
                ..Default::default()
            };
            let Some(encoder) = encoders::vaapi_encoder(&video, &node)? else {
                eprintln!("skipped VA {codec:?} on {node}: encoder unavailable");
                continue;
            };
            assert_eq!(encoder.property::<u32>("ref-frames"), 1, "{codec:?} {node}");
            checked += 1;
        }
    }
    eprintln!("checked {checked} VA encoders");
    Ok(())
}

#[test]
fn frame_cap_sets_a_single_frame_buffer() -> Result<()> {
    gst::init()?;
    let mut checked = 0;
    for codec in [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1] {
        let video = VideoConfig {
            fps: 60,
            bitrate_kbps: 20_000,
            codec,
            container: codec.container(),
            frame_cap: true,
            ..Default::default()
        };
        let Some(encoder) = native_encoder(&video, &Encoder::Nvenc)? else {
            eprintln!("skipped NVENC {codec:?}: encoder unavailable");
            continue;
        };
        if encoder.find_property("vbv-buffer-size").is_none() {
            eprintln!("skipped NVENC {codec:?}: VBV property unavailable");
            continue;
        }
        assert_eq!(encoder.property::<u32>("vbv-buffer-size"), 333);
        if encoder.find_property("rc-mode").is_some() {
            assert_eq!(
                encoder
                    .property_value("rc-mode")
                    .get::<&gst::glib::EnumValue>()?
                    .nick(),
                "cbr"
            );
        }
        if let Some(control) = live_bitrate(encoder.clone(), &video) {
            // Down to half the rate the buffer is sized for only `bitrate` moves (a buffer
            // change restarts the element's session); past that it follows, a raise with a
            // third of headroom.
            control.set(12_000)?;
            assert_eq!(encoder.property::<u32>("bitrate"), 12_000);
            assert_eq!(encoder.property::<u32>("vbv-buffer-size"), 333);
            control.set(9_000)?;
            assert_eq!(encoder.property::<u32>("vbv-buffer-size"), 150);
            control.set(12_000)?;
            assert_eq!(encoder.property::<u32>("vbv-buffer-size"), 266);
        }
        checked += 1;
    }
    eprintln!("checked frame cap on {checked} NVENC encoders");
    Ok(())
}

#[test]
fn software_frame_cap_and_keyframe_intervals() -> Result<()> {
    gst::init()?;
    let video = VideoConfig {
        fps: 60,
        bitrate_kbps: 20_000,
        frame_cap: true,
        idr_on_request: true,
        ..Default::default()
    };
    if let Some(encoder) = native_encoder(&video, &Encoder::Software)? {
        assert_eq!(encoder.property::<u32>("key-int-max"), 3600);
        assert_eq!(encoder.property::<u32>("vbv-buf-capacity"), 16);
    }

    let hevc = VideoConfig {
        codec: VideoCodec::Hevc,
        ..video.clone()
    };
    if let Some(encoder) = native_encoder(&hevc, &Encoder::Software)? {
        assert_eq!(encoder.property::<i32>("key-int-max"), 3600);
        assert_eq!(
            encoder.property::<String>("option-string"),
            "pools=2:frame-threads=1:vbv-bufsize=333:vbv-maxrate=20000"
        );
    }

    let av1 = VideoConfig {
        codec: VideoCodec::Av1,
        container: VideoCodec::Av1.container(),
        ..video
    };
    if let Some(encoder) = native_encoder(&av1, &Encoder::Software)? {
        assert_eq!(encoder.property::<i32>("keyframe-max-dist"), 3600);
    }
    Ok(())
}

#[test]
#[ignore = "requires installed NVENC plugin/GPU; synthetic videotestsrc only"]
fn native_nvenc_emits_periodic_idr_under_high_motion() -> Result<()> {
    gst::init()?;
    let video = VideoConfig {
        width: 1280,
        height: 720,
        fps: 60,
        bitrate_kbps: 10_000,
        encoder: Encoder::Nvenc,
        container: mss_media::VideoContainer::AnnexB,
        ..Default::default()
    };
    let pipeline = gst::Pipeline::new();
    let source = gst::ElementFactory::make("videotestsrc")
        .property("num-buffers", 180i32)
        .property_from_str("pattern", "snow")
        .build()?;
    let caps = gst::ElementFactory::make("capsfilter")
        .property(
            "caps",
            gst::Caps::builder("video/x-raw")
                .field("format", "NV12")
                .field("width", 1280i32)
                .field("height", 720i32)
                .field("framerate", gst::Fraction::new(60, 1))
                .build(),
        )
        .build()?;
    let encoder = native_encoder(&video, &Encoder::Nvenc)?.context("NVENC plugin missing")?;
    let parser = gst::ElementFactory::make("h264parse")
        .property("config-interval", -1i32)
        .build()?;
    let sink = make_sink("encoded_test")?;
    sink.set_caps(Some(
        &gst::Caps::builder("video/x-h264")
            .field("stream-format", "byte-stream")
            .field("alignment", "au")
            .build(),
    ));
    let elements = [&source, &caps, &encoder, &parser, sink.upcast_ref()];
    pipeline.add_many(elements)?;
    gst::Element::link_many(elements)?;
    pipeline.set_state(gst::State::Playing)?;
    let result = (|| -> Result<()> {
        let mut idrs = Vec::new();
        let mut max_bytes = 0;
        for index in 0..180 {
            let sample = sink
                .try_pull_sample(gst::ClockTime::from_seconds(3))
                .context("synthetic encoder timed out")?;
            let map = sample.buffer().unwrap().map_readable()?;
            max_bytes = max_bytes.max(map.len());
            if map
                .windows(4)
                .any(|w| w[..3] == [0, 0, 1] && w[3] & 31 == 5)
            {
                idrs.push(index);
            }
        }
        assert_eq!(idrs, [0, 60, 120]);
        eprintln!("native NVENC synthetic: 180 AUs, IDRs={idrs:?}, largest_AU={max_bytes}");
        Ok(())
    })();
    pipeline.set_state(gst::State::Null)?;
    result
}

/// Every readable and writable property that differs from a fresh element of the same factory.
fn configured(element: &gst::Element) -> Result<String> {
    let factory = element.factory().context("factory")?;
    let fresh = gst::ElementFactory::make(&factory.name()).build()?;
    let mut changed = Vec::new();
    for property in element.list_properties() {
        let name = property.name();
        if name == "name"
            || !property
                .flags()
                .contains(gst::glib::ParamFlags::READABLE | gst::glib::ParamFlags::WRITABLE)
        {
            continue;
        }
        let ours = element.property_value(name).serialize().ok();
        if ours != fresh.property_value(name).serialize().ok() {
            changed.push(format!("{name}={}", ours.as_deref().unwrap_or("?")));
        }
    }
    changed.sort();
    Ok(changed.join(" "))
}

#[test]
fn frame_share_grows_by_the_allowance_and_keeps_the_old_division_at_zero() {
    for (kbps, fps) in [
        (20_000, 60),
        (12_000, 60),
        (8000, 30),
        (360_000, 120),
        (999, 7),
    ] {
        assert_eq!(frame_share(kbps, fps, 0), Some(kbps / fps));
    }
    assert_eq!(frame_share(20_000, 60, 25), Some(416));
    assert_eq!(frame_share(20_000, 60, 50), Some(500));
    assert_eq!(frame_share(20_000, 60, 100), Some(666));
    assert_eq!(frame_share(1000, 60, 100), Some(33));
    assert_eq!(frame_share(20_000, 0, 0), None);
}

/// The 3090's NVENC configuration with every new setting off: pinned so tuning work cannot
/// change today's stream.
#[test]
fn nvenc_default_configuration_is_pinned() -> Result<()> {
    gst::init()?;
    for (codec, pinned) in [
        (
            VideoCodec::H264,
            "bitrate=20000 gop-size=-1 preset=p1 rc-mode=cbr tune=ultra-low-latency vbv-buffer-size=333 zerolatency=true",
        ),
        (
            VideoCodec::Hevc,
            "bitrate=20000 gop-size=-1 preset=p1 rc-mode=cbr tune=ultra-low-latency vbv-buffer-size=333 zerolatency=true",
        ),
    ] {
        let video = VideoConfig {
            fps: 60,
            bitrate_kbps: 20_000,
            codec,
            container: codec.container(),
            frame_cap: true,
            idr_on_request: true,
            ..Default::default()
        };
        let Some(encoder) = native_encoder(&video, &Encoder::Nvenc)? else {
            eprintln!("skipped NVENC {codec:?}: encoder unavailable");
            continue;
        };
        assert_eq!(configured(&encoder)?, pinned, "{codec:?}");
    }
    Ok(())
}

#[test]
fn nvenc_tuning_sets_spatial_aq_multipass_and_a_larger_buffer() -> Result<()> {
    gst::init()?;
    let video = VideoConfig {
        fps: 60,
        bitrate_kbps: 20_000,
        codec: VideoCodec::Hevc,
        container: VideoCodec::Hevc.container(),
        frame_cap: true,
        tuning: mss_media::EncoderTuning {
            vbv_allowance: 50,
            nvenc_spatial_aq: true,
            nvenc_multipass: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let Some(encoder) = native_encoder(&video, &Encoder::Nvenc)? else {
        eprintln!("skipped NVENC: encoder unavailable");
        return Ok(());
    };
    let text = configured(&encoder)?;
    for expected in [
        "spatial-aq=true",
        "multi-pass=two-pass-quarter",
        "preset=p1",
        "tune=ultra-low-latency",
        "vbv-buffer-size=500",
    ] {
        assert!(
            text.split(' ').any(|p| p == expected),
            "{expected} in {text}"
        );
    }
    let control = live_bitrate(encoder.clone(), &video).context("live control")?;
    control.set(12_000)?;
    assert_eq!(encoder.property::<u32>("vbv-buffer-size"), 500);
    control.set(9_000)?;
    assert_eq!(encoder.property::<u32>("vbv-buffer-size"), 225);
    Ok(())
}

#[test]
fn software_buffers_follow_the_allowance() -> Result<()> {
    gst::init()?;
    let video = VideoConfig {
        fps: 60,
        bitrate_kbps: 20_000,
        frame_cap: true,
        tuning: mss_media::EncoderTuning {
            vbv_allowance: 100,
            ..Default::default()
        },
        ..Default::default()
    };
    if let Some(encoder) = native_encoder(&video, &Encoder::Software)? {
        assert_eq!(encoder.property::<u32>("vbv-buf-capacity"), 33);
        // Tuning names that x264 lacks are skipped, never fatal.
        set_encoder_property_from_str(&encoder, "multi-pass", "two-pass-quarter");
        set_encoder_property_from_str(&encoder, "tune", "no-such-tune");
        set_frame_buffer(&encoder, 20_000, &video);
    }
    let hevc = VideoConfig {
        codec: VideoCodec::Hevc,
        tuning: mss_media::EncoderTuning {
            vbv_allowance: 25,
            ..Default::default()
        },
        ..video
    };
    if let Some(encoder) = native_encoder(&hevc, &Encoder::Software)? {
        assert_eq!(
            encoder.property::<String>("option-string"),
            "pools=2:frame-threads=1:vbv-bufsize=416:vbv-maxrate=20000"
        );
    }
    Ok(())
}

/// VA hosts: CBR, and with the frame cap a one-frame CPB. Skips where no VA encoder exists.
#[test]
fn vaapi_uses_cbr_and_a_one_frame_cpb() -> Result<()> {
    gst::init()?;
    let video = VideoConfig {
        fps: 60,
        bitrate_kbps: 20_000,
        frame_cap: true,
        ..Default::default()
    };
    for backend in mss_media::encoder_candidates() {
        let Encoder::Vaapi { device } = &backend else {
            continue;
        };
        let Some(encoder) = native_encoder(&video, &backend)? else {
            eprintln!("skipped VA {device}: no H264 encoder");
            continue;
        };
        let text = configured(&encoder)?;
        eprintln!("VA {device}: {text}");
        if encoder.find_property("cpb-size").is_some() {
            assert_eq!(encoder.property::<u32>("cpb-size"), 333);
        }
        if let Some(control) = live_bitrate(encoder.clone(), &video) {
            control.set(12_000)?;
        }
    }
    Ok(())
}

#[test]
fn amd_low_latency_flag_joins_existing_debug_flags_once() {
    assert_eq!(
        amd_debug_with_low_latency(None).as_deref(),
        Some("lowlatencyenc")
    );
    assert_eq!(
        amd_debug_with_low_latency(Some("")).as_deref(),
        Some("lowlatencyenc")
    );
    assert_eq!(
        amd_debug_with_low_latency(Some("nodcc")).as_deref(),
        Some("nodcc,lowlatencyenc")
    );
    assert_eq!(
        amd_debug_with_low_latency(Some("nodcc,lowlatencyenc")),
        None
    );
    assert_eq!(amd_low_latency_env(&Encoder::Nvenc), None);
    assert_eq!(amd_low_latency_env(&Encoder::Software), None);
}

#[test]
fn quick_sync_elements_and_low_latency_properties_per_codec() -> Result<()> {
    gst::init()?;
    let video = |codec, hdr| VideoConfig {
        codec,
        hdr,
        fps: 60,
        bitrate_kbps: 20_000,
        ..Default::default()
    };
    for (codec, factory) in [
        (VideoCodec::H264, "qsvh264enc"),
        (VideoCodec::Hevc, "qsvh265enc"),
        (VideoCodec::Av1, "qsvav1enc"),
    ] {
        assert_eq!(qsv_factory(codec), factory);
        // Present only with the GStreamer qsv plugin; otherwise FFmpeg encodes.
        let element = native_encoder(&video(codec, false), &Encoder::Qsv)?;
        assert_eq!(
            element.map(|e| e.factory().unwrap().name().to_string()),
            gst::ElementFactory::find(factory).map(|_| factory.to_owned())
        );
    }
    let line = qsv_properties(&video(VideoCodec::Hevc, false))
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(
        line,
        "bitrate=20000 max-bitrate=20000 rate-control=cbr target-usage=7 low-latency=true b-frames=0 gop-size=60"
    );
    // HDR Quick Sync and every AMF stream go to the FFmpeg encoder.
    assert!(native_encoder(&video(VideoCodec::Hevc, true), &Encoder::Qsv)?.is_none());
    assert!(native_encoder(&video(VideoCodec::Hevc, false), &Encoder::Amf)?.is_none());
    assert_eq!(amd_low_latency_env(&Encoder::Amf), None);
    Ok(())
}

#[test]
fn slices_and_tiles_only_when_a_receiver_asked() -> Result<()> {
    gst::init()?;
    let sliced = |codec: VideoCodec, slices| VideoConfig {
        codec,
        container: codec.container(),
        tuning: mss_media::EncoderTuning {
            slices,
            ..Default::default()
        },
        ..Default::default()
    };
    if let Some(encoder) = native_encoder(&sliced(VideoCodec::H264, 4), &Encoder::Software)? {
        assert_eq!(encoder.property::<String>("option-string"), "slices=4");
    }
    if let Some(encoder) = native_encoder(&sliced(VideoCodec::H264, 0), &Encoder::Software)? {
        assert_eq!(
            encoder
                .property::<Option<String>>("option-string")
                .unwrap_or_default(),
            ""
        );
    }
    if let Some(encoder) = native_encoder(&sliced(VideoCodec::Hevc, 4), &Encoder::Software)? {
        assert_eq!(
            encoder.property::<String>("option-string"),
            "pools=2:frame-threads=1:slices=4"
        );
    }
    for (codec, slices, expected) in [(VideoCodec::H264, 6, 6u32), (VideoCodec::Hevc, 0, 0)] {
        if let Some(encoder) = native_encoder(&sliced(codec, slices), &Encoder::Nvenc)? {
            assert_eq!(encoder.property::<u32>("num-slices"), expected);
        }
    }
    assert_eq!(
        [0, 1, 2, 3, 4, 8, 16, 1000].map(tile_columns_log2),
        [0, 0, 1, 1, 2, 3, 4, 6]
    );
    Ok(())
}

#[test]
fn chroma_444_only_on_encoders_that_take_y444() -> Result<()> {
    gst::init()?;
    let video = |codec: VideoCodec, chroma_444, ten_bit| VideoConfig {
        codec,
        container: codec.container(),
        chroma_444,
        ten_bit,
        ..Default::default()
    };
    let make = |name: &str| gst::ElementFactory::make(name).build().ok();
    for (name, codec, wanted, ten_bit, expected) in [
        ("x264enc", VideoCodec::H264, true, false, true),
        ("x265enc", VideoCodec::Hevc, true, false, true),
        ("nvh265enc", VideoCodec::Hevc, true, false, true),
        ("x264enc", VideoCodec::H264, false, false, false),
        ("x265enc", VideoCodec::Hevc, true, true, false),
        ("nvh264enc", VideoCodec::H264, true, false, false),
        ("av1enc", VideoCodec::Av1, true, false, false),
    ] {
        if let Some(element) = make(name) {
            assert_eq!(
                chroma_444(&video(codec, wanted, ten_bit), Some(&element)),
                expected,
                "{name}"
            );
        }
    }
    assert!(!chroma_444(&video(VideoCodec::H264, true, false), None));
    Ok(())
}

/// x264 fed Y444 writes a High 4:4:4 stream with the asked slice count.
#[test]
fn x264_encodes_y444_as_high_444_in_slices() -> Result<()> {
    gst::init()?;
    let video = VideoConfig {
        width: 128,
        height: 64,
        chroma_444: true,
        tuning: mss_media::EncoderTuning {
            slices: 4,
            ..Default::default()
        },
        ..Default::default()
    };
    let Some(encoder) = native_encoder(&video, &Encoder::Software)? else {
        return Ok(());
    };
    assert!(chroma_444(&video, Some(&encoder)));
    let pipeline = gst::Pipeline::new();
    let source = gst::ElementFactory::make("videotestsrc")
        .property("num-buffers", 1i32)
        .build()?;
    let caps = gst::ElementFactory::make("capsfilter")
        .property(
            "caps",
            gst::Caps::builder("video/x-raw")
                .field("format", "Y444")
                .field("width", 128i32)
                .field("height", 64i32)
                .build(),
        )
        .build()?;
    let (parse, encoded) = encoded_output(&video)?;
    let sink = gst_app::AppSink::builder().sync(false).build();
    let chain = [
        &source,
        &caps,
        &encoder,
        &parse,
        &encoded,
        sink.upcast_ref(),
    ];
    pipeline.add_many(chain)?;
    gst::Element::link_many(chain)?;
    pipeline.set_state(gst::State::Playing)?;
    let sample = sink.try_pull_sample(gst::ClockTime::from_seconds(10));
    pipeline.set_state(gst::State::Null)?;
    let sample = sample.context("no encoded frame")?;
    let structure = sample
        .caps()
        .context("caps")?
        .structure(0)
        .context("structure")?
        .to_owned();
    assert_eq!(structure.get::<&str>("profile")?, "high-4:4:4");
    let map = sample.buffer().context("buffer")?.map_readable()?;
    let idr_slices = map
        .windows(4)
        .filter(|w| w[..3] == [0, 0, 1] && w[3] & 31 == 5)
        .count();
    assert_eq!(idr_slices, 4);
    Ok(())
}

#[test]
fn vulkan_video_elements_pipeline_and_a_missing_element() -> Result<()> {
    gst::init()?;
    use VideoCodec::{Av1, H264, Hevc};
    let names = [
        "vulkanupload",
        "vulkanh264dec",
        "vulkanh264device1enc",
        "vulkanh264enc",
        "vulkanh265device1enc",
    ];
    assert_eq!(vulkan_factory(&names, H264), Some("vulkanh264enc"));
    assert_eq!(vulkan_factory(&names, Hevc), Some("vulkanh265device1enc"));
    assert_eq!(vulkan_factory(&names, Av1), None);
    let video = |codec, hdr| VideoConfig {
        codec,
        hdr,
        fps: 60,
        bitrate_kbps: 20_000,
        encoder: Encoder::Vulkan,
        container: if codec == Av1 {
            mss_media::VideoContainer::Obu
        } else {
            mss_media::VideoContainer::AnnexB
        },
        ..Default::default()
    };
    let line = vulkan_properties(&video(Hevc, false))
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(
        line,
        "bitrate=20000 rate-control=cbr b-frames=0 idr-period=60"
    );
    // The elements take 8-bit NV12 only.
    assert!(native_encoder(&video(Hevc, true), &Encoder::Vulkan)?.is_none());
    for codec in [H264, Hevc, Av1] {
        let cfg = video(codec, false);
        match native_encoder(&cfg, &Encoder::Vulkan)? {
            // Installed: system memory goes through vulkanupload into the encoder.
            Some(encoder) => {
                let mut chain = Vec::new();
                append_encoder(&mut chain, encoder, false)?;
                let factory = |e: &gst::Element| e.factory().unwrap().name().to_string();
                assert_eq!(factory(&chain[0]), "vulkanupload");
                assert!(factory(&chain[1]).ends_with("enc"));
                assert_eq!(chain[1].name(), "video_encoder");
                assert_eq!(chain[1].property::<u32>("bitrate"), 20_000);
            }
            // Missing: a clean refusal, no FFmpeg attempt and no child process.
            None => {
                let error = probe_video_mode(&cfg, false).unwrap_err().to_string();
                assert!(
                    error.contains("Vulkan Video encoder not available"),
                    "{error}"
                );
            }
        }
    }
    // Zero-copy capture stays NVENC or VA-API.
    assert!(probe_video_mode(&video(H264, false), true).is_err());
    // Outside the capture worker the encoder is refused before anything starts.
    let refused = ClockedCapture::start(&VideoSource::TestPattern, &video(H264, false), "", "")
        .err()
        .unwrap()
        .to_string();
    assert_eq!(
        refused,
        "Vulkan Video encoder not available for this source"
    );
    Ok(())
}

#[test]
#[ignore = "Vulkan Video encode hardware, the GStreamer vulkan plugin and a built capture-station"]
fn vulkan_video_probe_encodes_in_the_worker_process() {
    let cfg = VideoConfig {
        width: 1920,
        height: 1080,
        fps: 60,
        bitrate_kbps: 20_000,
        codec: VideoCodec::H264,
        container: mss_media::VideoContainer::AnnexB,
        encoder: Encoder::Vulkan,
        ..Default::default()
    };
    assert_eq!(probe_video_mode(&cfg, false).unwrap(), Encoder::Vulkan);
}
