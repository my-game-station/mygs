//! Native H264 output policy via the decoder's public enum, never packet dropping.
use gstreamer::{self as gst, prelude::*};
use mss_media::VideoCodec;
use serde_json::{Value, json};

fn current(object: &gst::glib::Object) -> Option<String> {
    let property = object.find_property("compliance")?;
    if !property.flags().contains(gst::glib::ParamFlags::READABLE) {
        return None;
    }
    gst::glib::EnumValue::from_value(&object.property_value("compliance"))
        .map(|(_, v)| v.nick().to_owned())
}
fn apply_normal(
    object: &gst::glib::Object,
    class: &gst::glib::EnumClass,
) -> Result<String, &'static str> {
    let value = class
        .to_value_by_nick("normal")
        .ok_or("normal_value_unavailable")?;
    object.set_property_from_value("compliance", &value);
    let effective = current(object).ok_or("readback_unavailable")?;
    if effective != "normal" {
        return Err("normal_not_applied");
    }
    Ok(effective)
}
fn configure(element: &gst::Element) -> Option<Value> {
    let factory = element.factory()?;
    if !factory
        .metadata("klass")
        .is_some_and(|v| v.contains("Decoder/Video"))
    {
        return None;
    }
    let object = element.upcast_ref::<gst::glib::Object>();
    let before = current(object);
    let outcome = (|| -> Result<String, &'static str> {
        if !matches!(
            element.current_state(),
            gst::State::Null | gst::State::Ready
        ) {
            return Err("decoder_already_started");
        }
        let property = object
            .find_property("compliance")
            .ok_or("property_unsupported")?;
        if !property
            .flags()
            .contains(gst::glib::ParamFlags::READABLE | gst::glib::ParamFlags::WRITABLE)
            || property
                .flags()
                .contains(gst::glib::ParamFlags::CONSTRUCT_ONLY)
        {
            return Err("property_not_runtime_writable");
        }
        if property.value_type().name() != "GstH264DecoderCompliance" {
            return Err("unsupported_compliance_semantics");
        }
        let class =
            gst::glib::EnumClass::with_type(property.value_type()).ok_or("enum_unavailable")?;
        apply_normal(object, &class)
    })();
    Some(
        json!({"stage":"decoder_policy","factory":factory.name().as_str(),"requested":"normal","effective":current(object),"previous":before,"applied":outcome.is_ok(),"unavailable_reason":outcome.err(),"scope":"native_common_h264_output_bumping_not_display_pacing"}),
    )
}
pub(crate) fn install(pipeline: &gst::Pipeline, codec: VideoCodec) {
    if codec != VideoCodec::H264 {
        return;
    }
    let apply = |element: &gst::Element| {
        if let Some(observation) = configure(element) {
            mss_media::diagnostics::event(|| observation, None);
        }
    };
    pipeline.connect_deep_element_added(move |_, _, element| apply(element));
    for element in pipeline.iterate_recurse().into_iter().flatten() {
        apply(&element);
    }
}
/// Setting `streaming.video_decoder`: which decoders a stream may use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DecoderChoice {
    #[default]
    Auto,
    Software,
    Hardware,
}
impl DecoderChoice {
    pub fn parse(value: &str) -> anyhow::Result<Self> {
        Ok(match value {
            "auto" => Self::Auto,
            "software" => Self::Software,
            "hardware" => Self::Hardware,
            _ => anyhow::bail!("--decoder must be auto, software or hardware"),
        })
    }
}

/// MyGS's decoder order per codec, tried before decodebin's own ranking: VA-API (Intel,
/// AMD), NVDEC (NVIDIA), then V4L2 stateless, V4L2 stateful and Rockchip MPP (ARM boards).
/// GStreamer registers each of these only when its device exists.
fn hardware(codec: VideoCodec) -> &'static [&'static str] {
    match codec {
        VideoCodec::H264 => &[
            "vah264dec",
            "nvh264dec",
            "v4l2slh264dec",
            "v4l2h264dec",
            "mppvideodec",
        ],
        VideoCodec::Hevc => &[
            "vah265dec",
            "nvh265dec",
            "v4l2slh265dec",
            "v4l2h265dec",
            "mppvideodec",
        ],
        VideoCodec::Av1 => &["vaav1dec", "nvav1dec", "v4l2slav1dec", "mppvideodec"],
    }
}
/// Software fallbacks: libavcodec, dav1d, then the reference decoders.
pub(crate) fn software(codec: VideoCodec) -> &'static [&'static str] {
    match codec {
        VideoCodec::H264 => &["avdec_h264", "openh264dec"],
        VideoCodec::Hevc => &["avdec_h265", "libde265dec"],
        VideoCodec::Av1 => &["dav1ddec", "avdec_av1", "av1dec"],
    }
}

/// The decoders to try for `codec`, in order, before falling back to decodebin.
pub(crate) fn order(codec: VideoCodec, choice: DecoderChoice) -> Vec<&'static str> {
    let mut list = Vec::new();
    if choice != DecoderChoice::Software {
        list.extend_from_slice(hardware(codec));
    }
    if choice != DecoderChoice::Hardware {
        list.extend_from_slice(software(codec));
    }
    list
}

/// A decoder counts as hardware when MyGS lists it so or its class says so.
fn is_hardware(name: &str, klass: &str) -> bool {
    klass.contains("Hardware")
        || [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1]
            .iter()
            .any(|&codec| hardware(codec).contains(&name))
}

static CHOICE: std::sync::Mutex<DecoderChoice> = std::sync::Mutex::new(DecoderChoice::Auto);

pub(crate) fn choice() -> DecoderChoice {
    *CHOICE.lock().unwrap()
}

/// Apply the choice for this process. Software or Hardware drops the other kind's video
/// decoders to rank none, so decodebin (the fallback) cannot pick them either.
pub fn set_decoder_choice(choice: DecoderChoice) -> anyhow::Result<()> {
    *CHOICE.lock().unwrap() = choice;
    if choice == DecoderChoice::Auto {
        return Ok(());
    }
    gst::init()?;
    let decoders = gst::ElementFactory::factories_with_type(
        gst::ElementFactoryType::DECODER | gst::ElementFactoryType::MEDIA_VIDEO,
        gst::Rank::NONE,
    );
    for factory in decoders {
        let hardware = is_hardware(
            factory.name().as_str(),
            factory.metadata("klass").unwrap_or_default(),
        );
        if hardware == (choice == DecoderChoice::Software) {
            factory.set_rank(gst::Rank::NONE);
        }
    }
    Ok(())
}

/// The installed decoders to probe for `codec` under the current choice, in MyGS's order.
pub(crate) fn installed(codec: VideoCodec) -> Vec<&'static str> {
    order(codec, choice())
        .into_iter()
        .filter(|name| gst::ElementFactory::find(name).is_some())
        .collect()
}

#[cfg(test)]
mod order_tests {
    use super::*;

    #[test]
    fn every_codec_has_a_path_per_vendor_then_software() {
        for codec in [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1] {
            let auto = order(codec, DecoderChoice::Auto);
            let first = |prefix: &str| auto.iter().position(|n| n.starts_with(prefix)).unwrap();
            // Intel and AMD (VA-API), NVIDIA (NVDEC), ARM boards (V4L2, Rockchip MPP).
            let (va, nv, v4l2, mpp) = (first("va"), first("nv"), first("v4l2"), first("mpp"));
            assert!(va < nv && nv < v4l2 && v4l2 < mpp, "{codec:?}");
            let soft = software(codec);
            assert!(!soft.is_empty());
            assert_eq!(&auto[auto.len() - soft.len()..], soft, "{codec:?}");
            assert_eq!(order(codec, DecoderChoice::Software), soft);
            assert_eq!(order(codec, DecoderChoice::Hardware), hardware(codec));
            assert!(soft.iter().all(|n| !is_hardware(n, "Codec/Decoder/Video")));
        }
        assert!(order(VideoCodec::Av1, DecoderChoice::Auto).contains(&"dav1ddec"));
        assert!(is_hardware("somevendordec", "Codec/Decoder/Video/Hardware"));
    }

    #[test]
    fn decoder_flag_values() {
        assert_eq!(DecoderChoice::parse("auto").unwrap(), DecoderChoice::Auto);
        assert_eq!(
            DecoderChoice::parse("software").unwrap(),
            DecoderChoice::Software
        );
        assert_eq!(
            DecoderChoice::parse("hardware").unwrap(),
            DecoderChoice::Hardware
        );
        assert!(DecoderChoice::parse("vaapi").is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gst::glib::{self, subclass::prelude::*};
    use std::{cell::Cell, sync::OnceLock};
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, glib::Enum)]
    #[enum_type(name = "MygsPolicyTestCompliance")]
    enum TestCompliance {
        #[default]
        #[enum_value(name = "Automatic", nick = "auto")]
        Auto = 0,
        #[enum_value(name = "Normal", nick = "normal")]
        Normal = 1,
    }
    mod imp {
        use super::*;
        #[derive(Default)]
        pub struct Object {
            value: Cell<TestCompliance>,
        }
        #[glib::object_subclass]
        impl ObjectSubclass for Object {
            const NAME: &'static str = "MygsPolicyTestObject";
            type Type = super::PolicyObject;
        }
        impl ObjectImpl for Object {
            fn properties() -> &'static [glib::ParamSpec] {
                static PROPS: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
                PROPS.get_or_init(|| {
                    vec![
                        glib::ParamSpecEnum::builder::<TestCompliance>("compliance")
                            .default_value(TestCompliance::Auto)
                            .build(),
                    ]
                })
            }
            fn set_property(&self, _: usize, value: &glib::Value, _: &glib::ParamSpec) {
                self.value.set(value.get().unwrap());
            }
            fn property(&self, _: usize, _: &glib::ParamSpec) -> glib::Value {
                self.value.get().to_value()
            }
        }
    }
    glib::wrapper! {pub struct PolicyObject(ObjectSubclass<imp::Object>);}
    #[test]
    fn enum_policy_sets_and_reads_back_normal_without_hardware() {
        gst::init().unwrap();
        let object: PolicyObject = glib::Object::new();
        let class = glib::EnumClass::with_type(TestCompliance::static_type()).unwrap();
        assert_eq!(current(object.upcast_ref()), Some("auto".into()));
        assert_eq!(
            apply_normal(object.upcast_ref(), &class),
            Ok("normal".into())
        );
        assert_eq!(
            object.property::<TestCompliance>("compliance"),
            TestCompliance::Normal
        );
    }
    #[test]
    fn unsupported_software_decoder_is_reported_without_fallback_or_state_change() {
        gst::init().unwrap();
        let decoder = gst::ElementFactory::make("avdec_h264").build().unwrap();
        let observation = configure(&decoder).unwrap();
        assert_eq!(observation["applied"], false);
        assert_eq!(observation["unavailable_reason"], "property_unsupported");
        assert_eq!(decoder.current_state(), gst::State::Null);
        let sink = gst::ElementFactory::make("fakesink").build().unwrap();
        assert!(configure(&sink).is_none());
    }
}

/// this device has a video decoder, at any usable rank, that takes 4:4:4 `codec`.
/// decodebin then picks it for a 4:4:4 stream, since the parser names the profile; a
/// decoder whose caps list no profile (libavcodec) takes every one.
pub fn decodes_444(codec: VideoCodec) -> bool {
    let caps = match codec {
        VideoCodec::H264 => {
            "video/x-h264,stream-format=byte-stream,alignment=au,profile=high-4:4:4"
        }
        VideoCodec::Hevc => "video/x-h265,stream-format=byte-stream,alignment=au,profile=main-444",
        VideoCodec::Av1 => "video/x-av1,stream-format=obu-stream,alignment=tu,profile=high",
    };
    let (Ok(()), Ok(caps)) = (gst::init(), caps.parse::<gst::Caps>()) else {
        return false;
    };
    video_decoders().iter().any(|f| f.can_sink_all_caps(&caps))
}

/// no hardware video decoder takes `codec` here, so the stream decodes in software.
pub fn software_only(codec: VideoCodec) -> bool {
    let caps = match codec {
        VideoCodec::H264 => "video/x-h264,stream-format=byte-stream,alignment=au",
        VideoCodec::Hevc => "video/x-h265,stream-format=byte-stream,alignment=au",
        VideoCodec::Av1 => "video/x-av1,stream-format=obu-stream,alignment=tu",
    };
    let (Ok(()), Ok(caps)) = (gst::init(), caps.parse::<gst::Caps>()) else {
        return false;
    };
    !video_decoders().iter().any(|f| {
        f.metadata("klass").is_some_and(|k| k.contains("Hardware")) && f.can_sink_all_caps(&caps)
    })
}

fn video_decoders() -> Vec<gst::ElementFactory> {
    gst::ElementFactory::factories_with_type(
        gst::ElementFactoryType::DECODER | gst::ElementFactoryType::MEDIA_VIDEO,
        gst::Rank::MARGINAL,
    )
    .into_iter()
    .collect()
}

/// The slices a software decoder asks for: one per core, two to eight. None on hardware
/// or a single core, which keep the host's single slice.
pub fn slice_wish(software: bool, cores: usize) -> Option<u32> {
    (software && cores > 1).then(|| cores.clamp(2, 8) as u32)
}

#[cfg(test)]
mod chroma_slice_tests {
    use super::*;

    #[test]
    fn slice_wish_is_for_software_decoding_on_several_cores() {
        assert_eq!(slice_wish(false, 16), None);
        assert_eq!(slice_wish(true, 1), None);
        assert_eq!(slice_wish(true, 4), Some(4));
        assert_eq!(slice_wish(true, 32), Some(8));
    }

    #[test]
    fn libavcodec_takes_444_and_counts_as_software() {
        gst::init().unwrap();
        if gst::ElementFactory::find("avdec_h264").is_some() {
            assert!(decodes_444(VideoCodec::H264));
        }
        // The probe never fails: it answers for whatever this machine has.
        let _ = software_only(VideoCodec::Hevc);
    }

    /// A 4:4:4 stream leaves the live pipeline as RGBA with its chroma; 4:2:0 stays NV12.
    #[test]
    fn live_pipeline_keeps_444_chroma_and_420_as_nv12() {
        gst::init().unwrap();
        if gst::ElementFactory::find("avdec_h264").is_none() {
            return;
        }
        for (pix_fmt, expected) in [("yuv444p", "RGBA"), ("yuv420p", "NV12")] {
            let encoded = std::process::Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=64x64:rate=10",
                    "-frames:v",
                    "1",
                    "-pix_fmt",
                    pix_fmt,
                    "-c:v",
                    "libx264",
                    "-threads",
                    "1",
                    "-x264-params",
                    "slices=4",
                    "-f",
                    "h264",
                    "pipe:1",
                ])
                .output();
            let Some(encoded) = encoded.ok().filter(|o| o.status.success()) else {
                return;
            };
            let (pipeline, source, sink) =
                crate::live::decode_pipeline(VideoCodec::H264, false, None, false).unwrap();
            pipeline.set_state(gst::State::Playing).unwrap();
            source
                .push_buffer(gst::Buffer::from_slice(encoded.stdout))
                .unwrap();
            source.end_of_stream().unwrap();
            let sample = sink.try_pull_sample(gst::ClockTime::from_seconds(5));
            pipeline.set_state(gst::State::Null).unwrap();
            let caps = sample.expect("decoded frame").caps().unwrap().to_owned();
            assert_eq!(
                caps.structure(0).unwrap().get::<&str>("format").unwrap(),
                expected,
                "{pix_fmt}"
            );
        }
    }
}
