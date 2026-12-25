//! Zero-copy video: a VA-API decoder's dmabuf frames go to the window's GL renderer
//! without a download and re-upload. This module decides when that path runs and reads
//! a dmabuf frame's layout; anything it refuses plays through system memory as before.
use anyhow::{Context, Result, bail, ensure};
use gstreamer as gst;
use gstreamer_video as video;
use mss_window::{DmabufNv12, DmabufPlane};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Setting `streaming.zero_copy`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ZeroCopy {
    #[default]
    Off,
    Auto,
}
impl ZeroCopy {
    pub fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "off" => Self::Off,
            "auto" => Self::Auto,
            _ => bail!("--zero-copy must be off or auto"),
        })
    }
}

static AUTO: AtomicBool = AtomicBool::new(false);

/// Apply the setting for this process.
pub fn set_zero_copy(setting: ZeroCopy) {
    AUTO.store(setting == ZeroCopy::Auto, Relaxed);
}
pub(crate) fn setting() -> ZeroCopy {
    if AUTO.load(Relaxed) {
        ZeroCopy::Auto
    } else {
        ZeroCopy::Off
    }
}

const DMABUF: &str = "memory:DMABuf";
/// What the zero-copy pipeline asks the decoder for. GStreamer 1.24 and later describe
/// dmabuf video as DMA_DRM with a drm-format; older ones use the plain format name.
pub(crate) const CAPS: &str = "video/x-raw(memory:DMABuf),format=(string){DMA_DRM,NV12}";

fn offers_dmabuf(caps: &gst::Caps) -> bool {
    caps.iter_with_features()
        .any(|(_, features)| features.contains(DMABUF))
}
pub(crate) fn is_dmabuf(caps: &gst::CapsRef) -> bool {
    caps.features(0).is_some_and(|f| f.contains(DMABUF))
}

/// Whether the named decoder can output dmabuf frames at all.
pub(crate) fn decoder_offers_dmabuf(name: &str) -> bool {
    gst::ElementFactory::find(name).is_some_and(|factory| {
        factory.static_pad_templates().iter().any(|template| {
            template.direction() == gst::PadDirection::Src && offers_dmabuf(&template.caps())
        })
    })
}

/// Why a stream plays through system memory, or `Ok` for the zero-copy pipeline.
/// HDR always takes the system-memory path: its presenter uploads P010 itself.
pub(crate) fn plan(
    setting: ZeroCopy,
    hdr: bool,
    importer: Option<Result<(), String>>,
    decoder: Option<&str>,
    decoder_dmabuf: bool,
) -> Result<(), String> {
    if setting == ZeroCopy::Off {
        return Err("off".into());
    }
    if hdr {
        return Err("HDR uses the system-memory path".into());
    }
    importer.ok_or("no window")??;
    let decoder = decoder.ok_or("no decoder was chosen by name")?;
    if !decoder_dmabuf {
        return Err(format!("{decoder} has no dmabuf output"));
    }
    Ok(())
}

/// Format code and modifier of an NV12 dmabuf from its caps; anything else is refused.
fn nv12_modifier(structure: &gst::StructureRef) -> Result<Option<u64>> {
    match structure.get::<&str>("format").context("dmabuf format")? {
        "NV12" => Ok(None),
        "DMA_DRM" => {
            let drm = structure.get::<&str>("drm-format").context("drm-format")?;
            let (code, modifier) = match drm.split_once(':') {
                Some((code, modifier)) => {
                    let digits = modifier
                        .strip_prefix("0x")
                        .context("drm-format modifier is not hexadecimal")?;
                    (code, Some(u64::from_str_radix(digits, 16)?))
                }
                None => (drm, None),
            };
            ensure!(code == "NV12", "dmabuf format {code} is not NV12");
            Ok(modifier)
        }
        other => bail!("dmabuf format {other} is not NV12"),
    }
}

/// Size, modifier and colorimetry of a dmabuf NV12 stream from its caps.
pub(crate) fn dmabuf_caps(
    caps: &gst::CapsRef,
) -> Result<(u32, u32, Option<u64>, video::VideoColorimetry)> {
    ensure!(is_dmabuf(caps), "not dmabuf video");
    let structure = caps.structure(0).context("empty caps")?;
    let size = |field: &str| -> Result<u32> { Ok(u32::try_from(structure.get::<i32>(field)?)?) };
    let colorimetry = match structure.get::<&str>("colorimetry") {
        Ok(name) => name.parse()?,
        // Unstated: BT.709 limited, as the system-memory path assumes.
        Err(_) => "bt709".parse()?,
    };
    Ok((
        size("width")?,
        size("height")?,
        nv12_modifier(structure)?,
        colorimetry,
    ))
}

unsafe extern "C" {
    // libgstallocators, linked by build.rs.
    fn gst_is_dmabuf_memory(memory: *mut gst::ffi::GstMemory) -> gst::glib::ffi::gboolean;
    fn gst_dmabuf_memory_get_fd(memory: *mut gst::ffi::GstMemory) -> std::ffi::c_int;
}

/// The frame as the window imports it. The descriptors belong to `buffer`: keep it alive
/// while the frame is on screen.
pub(crate) fn dmabuf_frame(
    caps: &gst::CapsRef,
    buffer: &gst::BufferRef,
    colorspace: impl Fn(&video::VideoColorimetry) -> u32,
) -> Result<DmabufNv12> {
    let (width, height, modifier, colorimetry) = dmabuf_caps(caps)?;
    let meta = buffer
        .meta::<video::VideoMeta>()
        .context("dmabuf frame has no plane layout")?;
    ensure!(meta.n_planes() == 2, "dmabuf frame is not two planes");
    let plane = |index: usize| -> Result<DmabufPlane> {
        let start = meta.offset()[index];
        let (memories, skip) = buffer
            .find_memory(start..start + 1)
            .context("dmabuf plane outside the buffer")?;
        let memory = buffer.peek_memory(memories.start);
        // SAFETY: a live GstMemory; the descriptor is read only after the type check.
        let fd = unsafe {
            ensure!(
                gst_is_dmabuf_memory(memory.as_mut_ptr()) != 0,
                "frame memory is not a dmabuf"
            );
            gst_dmabuf_memory_get_fd(memory.as_mut_ptr())
        };
        Ok(DmabufPlane {
            fd,
            offset: u32::try_from(memory.offset() + skip)?,
            stride: u32::try_from(meta.stride()[index])?,
        })
    };
    Ok(DmabufNv12 {
        planes: [plane(0)?, plane(1)?],
        modifier,
        width,
        height,
        colorspace: colorspace(&colorimetry),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(text: &str) -> gst::Caps {
        gst::init().unwrap();
        text.parse().unwrap()
    }

    #[test]
    fn setting_parses_off_and_auto_only() {
        assert_eq!(ZeroCopy::parse("off").unwrap(), ZeroCopy::Off);
        assert_eq!(ZeroCopy::parse("auto").unwrap(), ZeroCopy::Auto);
        assert!(ZeroCopy::parse("on").is_err());
        assert_eq!(ZeroCopy::default(), ZeroCopy::Off);
    }

    #[test]
    fn zero_copy_runs_only_when_every_part_can() {
        let ready = Some(Ok(()));
        assert_eq!(
            plan(
                ZeroCopy::Auto,
                false,
                ready.clone(),
                Some("vah264dec"),
                true
            ),
            Ok(())
        );
        // Off never asks anything else, HDR included.
        for hdr in [false, true] {
            assert_eq!(
                plan(ZeroCopy::Off, hdr, ready.clone(), Some("vah264dec"), true),
                Err("off".into())
            );
        }
        assert!(plan(ZeroCopy::Auto, true, ready.clone(), Some("vah265dec"), true).is_err());
        assert!(plan(ZeroCopy::Auto, false, None, Some("vah264dec"), true).is_err());
        assert_eq!(
            plan(
                ZeroCopy::Auto,
                false,
                Some(Err("the vulkan renderer cannot import dmabufs".into())),
                Some("vah264dec"),
                true
            ),
            Err("the vulkan renderer cannot import dmabufs".into())
        );
        assert!(plan(ZeroCopy::Auto, false, ready.clone(), None, true).is_err());
        assert_eq!(
            plan(ZeroCopy::Auto, false, ready, Some("avdec_h264"), false),
            Err("avdec_h264 has no dmabuf output".into())
        );
    }

    #[test]
    fn decoder_templates_are_read_for_dmabuf_output() {
        assert!(offers_dmabuf(&caps(
            "video/x-raw(memory:VAMemory),format=NV12; video/x-raw(memory:DMABuf),format=DMA_DRM; video/x-raw,format=NV12"
        )));
        assert!(!offers_dmabuf(&caps(
            "video/x-raw,format=NV12; video/x-raw(memory:GLMemory),format=NV12"
        )));
        assert!(!decoder_offers_dmabuf("no-such-decoder"));
    }

    #[test]
    fn the_request_matches_new_and_old_dmabuf_caps_and_never_system_memory() {
        let request = caps(CAPS);
        for offered in [
            "video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=NV12:0x0100000000000002,width=1920,height=1080",
            "video/x-raw(memory:DMABuf),format=NV12,width=1920,height=1080",
        ] {
            assert!(request.can_intersect(&caps(offered)), "{offered}");
        }
        for offered in [
            "video/x-raw,format=NV12,width=1920,height=1080",
            "video/x-raw(memory:VAMemory),format=NV12,width=1920,height=1080",
        ] {
            assert!(!request.can_intersect(&caps(offered)), "{offered}");
        }
    }

    #[test]
    fn dmabuf_caps_give_size_modifier_and_colorimetry() {
        let (width, height, modifier, colorimetry) = dmabuf_caps(&caps(
            "video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=NV12:0x0100000000000002,width=1920,height=1080,colorimetry=bt601",
        ))
        .unwrap();
        assert_eq!((width, height), (1920, 1080));
        assert_eq!(modifier, Some(0x0100_0000_0000_0002));
        assert_eq!(colorimetry.matrix(), video::VideoColorMatrix::Bt601);
        let (.., modifier, colorimetry) = dmabuf_caps(&caps(
            "video/x-raw(memory:DMABuf),format=NV12,width=1280,height=720",
        ))
        .unwrap();
        assert_eq!(modifier, None);
        assert_eq!(colorimetry.matrix(), video::VideoColorMatrix::Bt709);
        assert_eq!(
            dmabuf_caps(&caps(
                "video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=NV12,width=2,height=2"
            ))
            .unwrap()
            .2,
            None
        );
    }

    #[test]
    fn other_formats_and_memory_are_refused() {
        for text in [
            "video/x-raw,format=NV12,width=1920,height=1080",
            "video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=P010:0x0,width=1920,height=1080",
            "video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format=NV12:7,width=1920,height=1080",
            "video/x-raw(memory:DMABuf),format=DMA_DRM,width=1920,height=1080",
            "video/x-raw(memory:DMABuf),format=P010_10LE,width=1920,height=1080",
            "video/x-raw(memory:DMABuf),format=NV12,width=-1,height=1080",
        ] {
            assert!(dmabuf_caps(&caps(text)).is_err(), "{text}");
        }
    }

    #[test]
    fn a_system_memory_buffer_is_not_a_dmabuf_frame() {
        let caps = caps("video/x-raw(memory:DMABuf),format=NV12,width=4,height=2");
        let mut buffer = gst::Buffer::with_size(12).unwrap();
        video::VideoMeta::add_full(
            buffer.get_mut().unwrap(),
            video::VideoFrameFlags::empty(),
            video::VideoFormat::Nv12,
            4,
            2,
            &[0, 8],
            &[4, 4],
        )
        .unwrap();
        let error = dmabuf_frame(&caps, &buffer, |_| 0).unwrap_err();
        assert!(format!("{error:#}").contains("not a dmabuf"), "{error:#}");
        assert!(dmabuf_frame(&caps, &gst::Buffer::with_size(12).unwrap(), |_| 0).is_err());
    }
}
