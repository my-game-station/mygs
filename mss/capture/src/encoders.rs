//! GStreamer encoder elements and their rate-control setup.
use super::mygs_va_hdr10_install;
use anyhow::{Context, Result, ensure};
use gst::prelude::*;
use mss_media::{Encoder, VideoCodec, VideoConfig};

pub(crate) fn set_encoder_property(
    element: &gst::Element,
    name: &str,
    value: impl Into<gst::glib::Value>,
) {
    if element.find_property(name).is_some() {
        element.set_property(name, value);
    }
}

/// Skips a missing property and a value this element does not offer.
pub(crate) fn set_encoder_property_from_str(element: &gst::Element, name: &str, value: &str) {
    if let Some(property) = element.find_property(name)
        && let Ok(value) = gst::glib::Value::deserialize_with_pspec(value, &property)
    {
        element.set_property_from_value(name, &value);
    }
}

/// One frame's share of `per_second`, grown by `allowance` percent.
pub(crate) fn frame_share(per_second: u32, fps: u32, allowance: u32) -> Option<u32> {
    let grown = u64::from(per_second) * (100 + u64::from(allowance)) / 100;
    u32::try_from(grown.checked_div(u64::from(fps))?).ok()
}

/// The frame-cap buffer in kbits: NVENC `vbv-buffer-size`, VA `cpb-size`.
pub(crate) const FRAME_BUFFER_PROPERTIES: [&str; 2] = ["vbv-buffer-size", "cpb-size"];

pub(crate) fn set_frame_buffer(encoder: &gst::Element, bitrate_kbps: u32, video: &VideoConfig) {
    let Some(size) = frame_share(bitrate_kbps, video.fps, video.tuning.vbv_allowance) else {
        return;
    };
    for name in FRAME_BUFFER_PROPERTIES {
        if encoder
            .find_property(name)
            .is_some_and(|p| p.value_type() == u32::static_type())
        {
            encoder.set_property(name, size);
        }
    }
}

/// AV1 tile columns as their log2 (libaom, SVT-AV1): the largest power of two not above the
/// slices asked for, at most 64 columns.
pub(crate) fn tile_columns_log2(slices: u32) -> u32 {
    slices.max(1).ilog2().min(6)
}

pub(crate) fn keyframe_interval(video: &VideoConfig) -> u32 {
    if video.idr_on_request {
        video.fps * 60
    } else {
        video.fps
    }
}

// The VA plugin registers a separate element factory per render node. Use
// its device-path property so a multi-GPU host honors the negotiated device.
pub(crate) fn vaapi_encoder(video: &VideoConfig, device: &str) -> Result<Option<gst::Element>> {
    let codec = match video.codec {
        VideoCodec::H264 => "h264",
        VideoCodec::Hevc => "h265",
        VideoCodec::Av1 => "av1",
    };
    let regular = format!("{codec}enc");
    let low_power = format!("{codec}lpenc");
    let mut names = gst::Registry::get()
        .features_by_plugin("va")
        .iter()
        .map(|feature| feature.name().to_string())
        .filter(|name| name.ends_with(&regular) || name.ends_with(&low_power))
        .collect::<Vec<_>>();
    names.sort_by_key(|name| !name.ends_with(&low_power));
    for name in names {
        // One factory that fails to build (another render node, a broken driver)
        // must not hide the encoder on the negotiated device.
        let Ok(element) = gst::ElementFactory::make(&name)
            .name("video_encoder")
            .build()
        else {
            continue;
        };
        if element.find_property("device-path").is_none()
            || element.property::<Option<String>>("device-path").as_deref() != Some(device)
        {
            continue;
        }
        set_encoder_property(&element, "bitrate", video.bitrate_kbps);
        set_encoder_property(&element, "target-usage", 7u32);
        if let Some(bounds) = element
            .find_property("key-int-max")
            .and_then(|property| property.downcast::<gst::glib::ParamSpecUInt>().ok())
        {
            // Some VA plugins only accept up to 1024 frames.
            let interval = keyframe_interval(video).clamp(bounds.minimum(), bounds.maximum());
            element.set_property("key-int-max", interval);
        }
        set_encoder_property(&element, "b-frames", 0u32);
        // One reference frame, as NVENC: the Android SPS fix-up for Qualcomm and Exynos
        // decoders declares one, and VA's default of three made those decoders drop a
        // reference still in use (smeared motion until the next key frame).
        set_encoder_property(&element, "ref-frames", 1u32);
        // Constant bitrate; with the frame cap a one-frame CPB also bounds key frames.
        set_encoder_property_from_str(&element, "rate-control", "cbr");
        if video.frame_cap {
            set_frame_buffer(&element, video.bitrate_kbps, video);
        }
        if video.hdr && video.codec == VideoCodec::Hevc {
            ensure!(
                unsafe { mygs_va_hdr10_install(element.as_ptr()) } != 0,
                "VA HEVC HDR signaling unavailable"
            );
        }
        return Ok(Some(element));
    }
    Ok(None)
}

/// The VA video processor on `device`: BGRx to NV12 on the GPU for Streamscope GPU capture.
pub(crate) fn va_postproc(device: &str) -> Option<gst::Element> {
    gst::Registry::get()
        .features_by_plugin("va")
        .iter()
        .filter(|feature| feature.name().ends_with("postproc"))
        .filter_map(|feature| gst::ElementFactory::make(&feature.name()).build().ok())
        .find(|element| {
            element.find_property("device-path").is_some()
                && element.property::<Option<String>>("device-path").as_deref() == Some(device)
        })
}

pub(crate) fn qsv_factory(codec: VideoCodec) -> &'static str {
    match codec {
        VideoCodec::H264 => "qsvh264enc",
        VideoCodec::Hevc => "qsvh265enc",
        VideoCodec::Av1 => "qsvav1enc",
    }
}

/// Quick Sync low-latency properties in set order: constant bitrate, fastest target usage,
/// no B-frames or look-ahead delay.
pub(crate) fn qsv_properties(video: &VideoConfig) -> Vec<(&'static str, String)> {
    vec![
        ("bitrate", video.bitrate_kbps.to_string()),
        ("max-bitrate", video.bitrate_kbps.to_string()),
        ("rate-control", "cbr".into()),
        ("target-usage", "7".into()),
        ("low-latency", "true".into()),
        ("b-frames", "0".into()),
        ("gop-size", keyframe_interval(video).to_string()),
    ]
}

/// The Vulkan Video encoder for `codec` among the GStreamer vulkan plugin's element
/// `names`. The default device's element has the plain name (`vulkanh264enc`); another
/// device's carries its index (`vulkanh264device1enc`).
pub(crate) fn vulkan_factory<S: AsRef<str>>(names: &[S], codec: VideoCodec) -> Option<&str> {
    let codec = match codec {
        VideoCodec::H264 => "h264",
        VideoCodec::Hevc => "h265",
        VideoCodec::Av1 => "av1",
    };
    names
        .iter()
        .map(AsRef::as_ref)
        .filter(|name| {
            name.strip_prefix("vulkan")
                .and_then(|n| n.strip_suffix("enc"))
                .and_then(|n| n.strip_prefix(codec))
                .is_some_and(|device| device.is_empty() || device.starts_with("device"))
        })
        // shortcut: the default device, else the lowest index; no choice by Graphics
        // adapter. Add one when a host has two GPUs that both encode.
        .min_by_key(|name| (name.len(), *name))
}

/// Vulkan Video properties in set order: constant bitrate, no B-frames.
pub(crate) fn vulkan_properties(video: &VideoConfig) -> Vec<(&'static str, String)> {
    vec![
        ("bitrate", video.bitrate_kbps.to_string()),
        ("rate-control", "cbr".into()),
        ("b-frames", "0".into()),
        ("idr-period", keyframe_interval(video).to_string()),
    ]
}

/// None when this GStreamer has no Vulkan Video encoder for the codec; the elements take
/// 8-bit NV12 only. `append_encoder` puts `vulkanupload` in front.
fn vulkan_encoder(video: &VideoConfig) -> Result<Option<gst::Element>> {
    if video.is_ten_bit() {
        return Ok(None);
    }
    let names = gst::Registry::get()
        .features_by_plugin("vulkan")
        .iter()
        .map(|feature| feature.name().to_string())
        .collect::<Vec<_>>();
    let Some(factory) = vulkan_factory(&names, video.codec) else {
        return Ok(None);
    };
    let element = gst::ElementFactory::make(factory)
        .name("video_encoder")
        .build()?;
    for (name, value) in vulkan_properties(video) {
        set_encoder_property_from_str(&element, name, &value);
    }
    Ok(Some(element))
}

pub(crate) fn native_encoder(
    video: &VideoConfig,
    backend: &Encoder,
) -> Result<Option<gst::Element>> {
    ensure!((1..=240).contains(&video.fps), "fps must be 1..240");
    if matches!(backend, Encoder::Vulkan) {
        return vulkan_encoder(video);
    }
    if let Encoder::Vaapi { device } = backend {
        return vaapi_encoder(video, device);
    }
    let factory = match (backend, video.codec) {
        (Encoder::Nvenc, VideoCodec::H264) => "nvh264enc",
        (Encoder::Nvenc, VideoCodec::Hevc) => "nvh265enc",
        (Encoder::Nvenc, VideoCodec::Av1) => "nvav1enc",
        // HDR goes through FFmpeg, which writes the colour signalling itself.
        (Encoder::Qsv, codec) if !video.is_ten_bit() => qsv_factory(codec),
        (Encoder::Software, VideoCodec::H264) => "x264enc",
        // Software AV1 is FFmpeg's SVT-AV1 through the external encoder:
        // GStreamer 1.28's svtav1enc with SVT-AV1 4.2 stalls after one frame and hangs on
        // stop. libaom's av1enc stays only where FFmpeg has no SVT-AV1.
        (Encoder::Software, VideoCodec::Av1)
            if !video.is_ten_bit() && mss_media::software_av1_encoder() == "libaom-av1" =>
        {
            "av1enc"
        }
        (Encoder::Software, VideoCodec::Hevc)
            if !video.is_ten_bit() && video.bitrate_kbps <= 102_400 =>
        {
            "x265enc"
        }
        _ => return Ok(None),
    };
    if gst::ElementFactory::find(factory).is_none() {
        return Ok(None);
    }
    let encoder = gst::ElementFactory::make(factory)
        .name("video_encoder")
        .build()
        .with_context(|| format!("native GStreamer encoder {factory} unavailable"))?;
    match (backend, video.codec) {
        (Encoder::Nvenc, _) => {
            set_encoder_property(&encoder, "bitrate", video.bitrate_kbps);
            set_encoder_property(&encoder, "bframes", 0u32);
            set_encoder_property(&encoder, "zerolatency", true);
            set_encoder_property_from_str(&encoder, "preset", "p1");
            set_encoder_property_from_str(&encoder, "tune", "ultra-low-latency");
            // Open GOP when the receiver requests recovery. Keep a one-second GOP otherwise.
            let gop_size = if video.idr_on_request {
                -1
            } else {
                video.fps as i32
            };
            set_encoder_property(&encoder, "gop-size", gop_size);
            if video.frame_cap {
                set_encoder_property_from_str(&encoder, "rc-mode", "cbr");
                set_frame_buffer(&encoder, video.bitrate_kbps, video);
            }
            // Off leaves the element's own defaults untouched.
            if video.tuning.nvenc_spatial_aq {
                set_encoder_property(&encoder, "spatial-aq", true);
            }
            if video.tuning.nvenc_multipass {
                set_encoder_property_from_str(&encoder, "multi-pass", "two-pass-quarter");
            }
            // H.264 and HEVC slices; AV1 tiles on NVENC are not set.
            if video.tuning.slices > 0 {
                set_encoder_property_from_str(
                    &encoder,
                    "num-slices",
                    &video.tuning.slices.to_string(),
                );
            }
        }
        (Encoder::Qsv, _) => {
            // By string: a property this plugin version lacks or types differently is skipped.
            for (name, value) in qsv_properties(video) {
                set_encoder_property_from_str(&encoder, name, &value);
            }
        }
        (Encoder::Software, VideoCodec::Av1) => {
            set_encoder_property(&encoder, "target-bitrate", video.bitrate_kbps);
            set_encoder_property_from_str(&encoder, "usage-profile", "realtime");
            set_encoder_property_from_str(&encoder, "end-usage", "cbr");
            set_encoder_property(&encoder, "min-quantizer", 4u32);
            set_encoder_property(&encoder, "max-quantizer", 63u32);
            set_encoder_property(&encoder, "buf-sz", 400u32);
            set_encoder_property(&encoder, "cpu-used", 8i32);
            set_encoder_property(&encoder, "threads", 4u32);
            set_encoder_property(
                &encoder,
                "keyframe-max-dist",
                keyframe_interval(video) as i32,
            );
            set_encoder_property(&encoder, "lag-in-frames", 0u32);
            if video.tuning.slices > 0 {
                set_encoder_property(
                    &encoder,
                    "tile-columns",
                    tile_columns_log2(video.tuning.slices),
                );
            }
        }
        (Encoder::Software, _) => {
            set_encoder_property(&encoder, "bitrate", video.bitrate_kbps);
            set_encoder_property_from_str(&encoder, "tune", "zerolatency");
            set_encoder_property_from_str(&encoder, "speed-preset", "ultrafast");
            if video.codec == VideoCodec::Hevc {
                set_encoder_property(&encoder, "key-int-max", keyframe_interval(video) as i32);
                let mut options = String::from("pools=2:frame-threads=1");
                if video.tuning.slices > 0 {
                    options.push_str(&format!(":slices={}", video.tuning.slices));
                }
                if let (true, Some(size)) = (
                    video.frame_cap,
                    frame_share(video.bitrate_kbps, video.fps, video.tuning.vbv_allowance),
                ) {
                    // shortcut: x265enc reads option-string only at start (not changeable while
                    // playing), so this VBV keeps the session's first bitrate; a live follow
                    // needs an encoder restart.
                    options.push_str(&format!(
                        ":vbv-bufsize={size}:vbv-maxrate={}",
                        video.bitrate_kbps
                    ));
                }
                set_encoder_property(&encoder, "option-string", options);
            } else {
                set_encoder_property(&encoder, "key-int-max", keyframe_interval(video));
                if video.tuning.slices > 0 {
                    set_encoder_property(
                        &encoder,
                        "option-string",
                        format!("slices={}", video.tuning.slices),
                    );
                }
                // x264's buffer is in milliseconds, so it follows live bitrate by itself.
                if let (true, Some(ms)) = (
                    video.frame_cap,
                    frame_share(1000, video.fps, video.tuning.vbv_allowance),
                ) {
                    set_encoder_property(&encoder, "vbv-buf-capacity", ms);
                }
            }
        }
        _ => return Ok(None),
    }
    Ok(Some(encoder))
}

/// Mesa's AMD VA encoder drops its extra buffering with `AMD_DEBUG=lowlatencyenc`. The value
/// for the encoder process, or None when the device is not AMD or the flag is already set.
pub(crate) fn amd_low_latency_env(encoder: &Encoder) -> Option<String> {
    let amd = |node: &std::ffi::OsStr| {
        std::fs::read_to_string(
            std::path::Path::new("/sys/class/drm")
                .join(node)
                .join("device/vendor"),
        )
        .is_ok_and(|vendor| vendor.trim() == "0x1002")
    };
    let wanted = match encoder {
        Encoder::Vaapi { device } => std::path::Path::new(device).file_name().is_some_and(amd),
        // Automatic may choose any render node's VA encoder; the flag reaches only radeonsi.
        Encoder::Auto => std::fs::read_dir("/dev/dri")
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("renderD") && amd(&e.file_name())),
        _ => false,
    };
    if !wanted {
        return None;
    }
    amd_debug_with_low_latency(std::env::var("AMD_DEBUG").ok().as_deref())
}

pub(crate) fn amd_debug_with_low_latency(existing: Option<&str>) -> Option<String> {
    match existing.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) if v.split(',').any(|flag| flag.trim() == "lowlatencyenc") => None,
        Some(v) => Some(format!("{v},lowlatencyenc")),
        None => Some("lowlatencyenc".into()),
    }
}
