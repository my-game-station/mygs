//! Import a linear Gamescope P010 dma-buf on the VA encoder's display. If a
//! driver cannot import it, map the producer buffer for system-memory upload.
//! Both paths hold the source until the encoder releases the frame.
use anyhow::{Context, Result, ensure};
use gst::glib::translate::from_glib_full;
use gst::prelude::*;
unsafe extern "C" {
    fn mygs_va_importer(
        encoder: *mut gst::ffi::GstElement,
        device: *const std::ffi::c_char,
    ) -> *mut gst::ffi::GstAllocator;
    pub(super) fn mygs_va_surface(
        allocator: *mut gst::ffi::GstAllocator,
        input: *mut gst::ffi::GstBuffer,
        format: gst_video::ffi::GstVideoFormat,
        width: u32,
        height: u32,
        pitch: i32,
        first: usize,
        uv: usize,
    ) -> *mut gst::ffi::GstBuffer;
    pub(super) fn mygs_va_import_probe(device: *const std::ffi::c_char)
    -> gst::glib::ffi::gboolean;
}
pub(super) fn importer(encoder: &gst::Element, device: &str) -> Option<gst::Allocator> {
    let path = std::ffi::CString::new(device).ok()?;
    unsafe { from_glib_full(mygs_va_importer(encoder.as_ptr(), path.as_ptr())) }
}

pub(super) fn map(
    sample: &gst::Sample,
    source: &gst_app::AppSrc,
    allocator: Option<&gst::Allocator>,
    copied: Option<&std::sync::atomic::AtomicBool>,
) -> Result<gst::Buffer> {
    let s = sample
        .caps()
        .and_then(|caps| caps.structure(0))
        .context("P010 source caps missing")?;
    ensure!(
        s.get::<&str>("drm-format")? == "P010" && s.get::<&str>("colorimetry")? == "bt2100-pq",
        "linear P010 requires BT.2020 PQ"
    );
    let width = u32::try_from(s.get::<i32>("width")?)?;
    let height = u32::try_from(s.get::<i32>("height")?)?;
    let input = sample.buffer().context("P010 source buffer missing")?;
    ensure!(
        input.n_memory() == 1 && (2..=8192).contains(&width) && (2..=8192).contains(&height),
        "unsupported P010 source layout"
    );
    let meta = input.meta::<gst_video::VideoMeta>();
    let stride = meta
        .as_ref()
        .map_or(i32::try_from(width * 2)?, |m| m.stride()[0]);
    let first = meta.as_ref().map_or(0, |m| m.offset()[0]);
    ensure!(stride >= (width * 2) as i32, "P010 pitch below row size");
    let luma = (stride as usize)
        .checked_mul(height as usize)
        .context("P010 luma size overflow")?;
    let uv = first.checked_add(luma).context("P010 offset overflow")?;
    let bytes = uv
        .checked_add(luma / 2)
        .context("P010 frame size overflow")?;
    ensure!(
        bytes <= input.size(),
        "P010 planes exceed source allocation"
    );
    let caps = gst::Caps::builder("video/x-raw")
        .field("format", "P010_10LE")
        .field("width", width as i32)
        .field("height", height as i32)
        .field("colorimetry", "bt2100-pq")
        .field("framerate", gst::Fraction::new(0, 1))
        .build();
    if source.caps().as_ref() != Some(&caps) {
        source.set_caps(Some(&caps));
    }
    let surface = allocator.and_then(|a| unsafe {
        let ptr = mygs_va_surface(
            a.as_ptr(),
            input.as_mut_ptr(),
            gst_video::ffi::GST_VIDEO_FORMAT_P010_10LE,
            width,
            height,
            stride,
            first,
            uv,
        );
        (!ptr.is_null()).then(|| gst::Buffer::from_glib_full(ptr))
    });
    let mut output = if let Some(surface) = surface {
        surface
    } else {
        if let Some(copied) = copied {
            copied.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let mapping = input
            .to_owned()
            .into_mapped_buffer_readable()
            .map_err(|_| anyhow::anyhow!("cannot map linear P010 dma-buf"))?;
        let mut output = gst::Buffer::from_slice(mapping);
        let out = output.make_mut();
        gst_video::VideoMeta::add_full(
            out,
            gst_video::VideoFrameFlags::empty(),
            gst_video::VideoFormat::P01010le,
            width,
            height,
            &[first, uv],
            &[stride, stride],
        )?;
        output
    };
    let out = output.make_mut();
    out.set_pts(input.pts());
    out.set_dts(input.dts());
    out.set_duration(input.duration());
    Ok(output)
}
