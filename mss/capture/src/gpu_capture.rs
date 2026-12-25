//! Streamscope GPU capture: the compositor's BGRx dma-buf frames are
//! imported by Vulkan on the encoder GPU, copied GPU-to-GPU into a CUDA-visible
//! staging buffer, then into a GStreamer CUDA frame; cudaconvertscale makes NV12 for
//! NVENC. Gamescope's own NV12 dma-buf output is corrupt on NVIDIA (shifted planes,
//! wrong chroma; verified 5 November with a test pattern), so BGRx is requested.
//! The source PTS (producer capture time) is carried through unchanged.
//!
//! On an Intel or AMD encoder (VA-API) the same BGRx dma-buf becomes a VA surface
//! (`va_frame`, va_p010.c) and vapostproc makes NV12 on the GPU; no CUDA. Gamescope
//! exports only single-plane dma-bufs, so its NV12 cannot be imported directly.
use anyhow::{Context, Result, bail, ensure};
use gst::glib::translate::{FromGlibPtrFull, ToGlibPtr};
use gst::prelude::*;
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const GST_MAP_CUDA: u32 = (1 << 16) << 1;

#[repr(C)]
struct Gpu {
    _private: [u8; 0],
}
#[repr(C)]
struct Staging {
    _private: [u8; 0],
}
unsafe extern "C" {
    fn gst_cuda_load_library() -> gst::glib::ffi::gboolean;
    fn gst_cuda_context_new(device: u32) -> *mut gst::ffi::GstObject;
    fn gst_cuda_context_get_handle(context: *mut gst::ffi::GstObject) -> *mut c_void;
    fn gst_context_new_cuda_context(context: *mut gst::ffi::GstObject)
    -> *mut gst::ffi::GstContext;
    fn gst_cuda_buffer_pool_new(context: *mut gst::ffi::GstObject) -> *mut gst::ffi::GstBufferPool;
    fn gst_is_dmabuf_memory(memory: *mut gst::ffi::GstMemory) -> gst::glib::ffi::gboolean;
    fn gst_dmabuf_memory_get_fd(memory: *mut gst::ffi::GstMemory) -> c_int;
    fn mygs_cuda_device_uuid(ordinal: c_int, out: *mut u8, err: *mut c_char, len: usize) -> c_int;
    fn mygs_cuda_staging_import(
        context: *mut c_void,
        fd: c_int,
        size: u64,
        err: *mut c_char,
        len: usize,
    ) -> *mut Staging;
    fn mygs_cuda_staging_copy(
        staging: *mut Staging,
        src_offset: u64,
        src_pitch: usize,
        dst: u64,
        dst_pitch: usize,
        row_bytes: usize,
        rows: usize,
        err: *mut c_char,
        len: usize,
    ) -> c_int;
    fn mygs_cuda_staging_free(staging: *mut Staging);
    fn mygs_gpu_open(uuid: *const u8, err: *mut c_char, len: usize) -> *mut Gpu;
    fn mygs_gpu_staging(gpu: *mut Gpu, size: u64, err: *mut c_char, len: usize) -> c_int;
    fn mygs_gpu_copy(
        gpu: *mut Gpu,
        fd: c_int,
        size: u64,
        regions: u32,
        src: *const u64,
        dst: *const u64,
        bytes: *const u64,
        err: *mut c_char,
        len: usize,
    ) -> c_int;
    fn mygs_gpu_close(gpu: *mut Gpu);
}

fn text(err: &[c_char]) -> String {
    unsafe { std::ffi::CStr::from_ptr(err.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

/// Frame layout of one NV12 dma-buf: (width, height, plane offsets, plane strides).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    pub width: u32,
    pub height: u32,
    pub offset: [u64; 2],
    pub stride: [u32; 2],
}
impl Layout {
    /// Bytes each plane spans (full stride rows).
    pub fn plane_bytes(&self) -> [u64; 2] {
        [
            u64::from(self.stride[0]) * u64::from(self.height),
            u64::from(self.stride[1]) * u64::from(self.height.div_ceil(2)),
        ]
    }
    pub fn validate(&self, dmabuf_size: u64) -> Result<()> {
        ensure!(
            (2..=8192).contains(&self.width) && (2..=8192).contains(&self.height),
            "frame size {}x{} unsupported",
            self.width,
            self.height
        );
        let bytes = self.plane_bytes();
        for plane in 0..2 {
            if plane == 1 && self.stride[1] == 0 {
                continue; // single-plane BGRx
            }
            ensure!(
                self.stride[plane] >= self.width,
                "plane {plane} stride below width"
            );
            ensure!(
                self.offset[plane]
                    .checked_add(bytes[plane])
                    .is_some_and(|end| end <= dmabuf_size),
                "plane {plane} outside the dma-buf"
            );
        }
        Ok(())
    }
}

struct Pool {
    layout: Layout,
    colorimetry: Option<String>,
    pool: gst::BufferPool,
    info: gst_video::VideoInfo,
}
struct Inner {
    gpu: *mut Gpu,
    staging: *mut Staging,
    staging_size: u64,
    pool: Option<Pool>,
    err: [c_char; 256],
}
unsafe impl Send for Inner {}
impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.take() {
            let _ = pool.pool.set_active(false);
        }
        unsafe {
            mygs_cuda_staging_free(self.staging);
            mygs_gpu_close(self.gpu);
        }
    }
}

/// A GstCudaContext reference.
struct ContextRef(*mut gst::ffi::GstObject);
impl Drop for ContextRef {
    fn drop(&mut self) {
        unsafe { gst::ffi::gst_object_unref(self.0.cast()) }
    }
}
/// Encoder-shared CUDA context plus the Vulkan importer. Field order matters:
/// the importer (Vulkan, CUDA staging) drops before the context reference.
pub(crate) struct GpuBridge {
    hdr: bool,
    inner: Mutex<Inner>,
    context: ContextRef,
}
unsafe impl Send for GpuBridge {}
unsafe impl Sync for GpuBridge {}

/// CUDA frame caps. Gamescope's colorimetry is carried over so the encoder signals
/// the matrix/range gamescope actually used (the same as the "compositor" method).
fn caps(layout: &Layout, colorimetry: Option<&str>, hdr: bool) -> gst::Caps {
    gst::Caps::builder("video/x-raw")
        .features(["memory:CUDAMemory"])
        .field(
            "format",
            if hdr {
                "P010_10LE"
            } else if layout.stride[1] == 0 {
                "BGRx"
            } else {
                "NV12"
            },
        )
        .field("width", layout.width as i32)
        .field("height", layout.height as i32)
        .field("framerate", gst::Fraction::new(0, 1))
        .field_if_some("colorimetry", colorimetry)
        .build()
}

impl GpuBridge {
    pub fn open(hdr: bool) -> Result<Arc<Self>> {
        ensure!(
            unsafe { gst_cuda_load_library() } != 0,
            "the NVIDIA CUDA driver is unavailable"
        );
        let device = std::env::var("MYGS_CUDA_DEVICE")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0u32);
        let mut err = [0 as c_char; 256];
        let mut uuid = [0u8; 16];
        ensure!(
            unsafe {
                mygs_cuda_device_uuid(
                    device as c_int,
                    uuid.as_mut_ptr(),
                    err.as_mut_ptr(),
                    err.len(),
                )
            } != 0,
            "CUDA device {device}: {}",
            text(&err)
        );
        let context = unsafe { gst_cuda_context_new(device) };
        ensure!(!context.is_null(), "could not open CUDA device {device}");
        let gpu = unsafe { mygs_gpu_open(uuid.as_ptr(), err.as_mut_ptr(), err.len()) };
        if gpu.is_null() {
            unsafe { gst::ffi::gst_object_unref(context.cast()) };
            bail!("Vulkan dma-buf import: {}", text(&err));
        }
        Ok(Arc::new(Self {
            hdr,
            inner: Mutex::new(Inner {
                gpu,
                staging: std::ptr::null_mut(),
                staging_size: 0,
                pool: None,
                err,
            }),
            context: ContextRef(context),
        }))
    }
    /// GstContext carrying the CUDA context, so convert/scale/NVENC share it.
    pub fn gst_context(&self) -> gst::Context {
        unsafe { gst::Context::from_glib_full(gst_context_new_cuda_context(self.context.0)) }
    }
    /// Copy one dma-buf frame into a new CUDA buffer with the same timestamps.
    pub fn convert(&self, sample: &gst::Sample, source: &gst_app::AppSrc) -> Result<gst::Buffer> {
        let input = sample.buffer().context("sample without buffer")?;
        let structure = sample
            .caps()
            .and_then(|c| c.structure(0))
            .context("frame caps missing")?;
        ensure!(
            structure.get::<&str>("drm-format").ok()
                == Some(if self.hdr { "P010" } else { "XR24" }),
            "gamescope did not deliver the requested dma-buf format"
        );
        let width = structure.get::<i32>("width")? as u32;
        let height = structure.get::<i32>("height")? as u32;
        // RGB frames: cudaconvertscale chooses the NV12 matrix, like videoconvert does.
        let colorimetry = self.hdr.then(|| "bt2100-pq".to_owned());
        if self.hdr {
            ensure!(
                structure.get::<&str>("colorimetry")? == "bt2100-pq",
                "Gamescope P010 source lacks BT.2020 PQ colorimetry"
            );
        }
        ensure!(
            input.n_memory() == 1,
            "multi-memory dma-buf frames are unsupported"
        );
        let memory = input.peek_memory(0);
        let raw = memory.as_mut_ptr();
        ensure!(
            unsafe { gst_is_dmabuf_memory(raw) } != 0,
            "frame is not a dma-buf"
        );
        let fd = unsafe { gst_dmabuf_memory_get_fd(raw) };
        ensure!(fd >= 0, "dma-buf descriptor missing");
        let size = unsafe { libc::lseek(fd, 0, libc::SEEK_END) };
        ensure!(size > 0, "dma-buf size unknown");
        let size = size as u64;
        let base = memory.offset() as u64;
        let meta = input.meta::<gst_video::VideoMeta>();
        let row_bytes = width
            .checked_mul(if self.hdr { 2 } else { 4 })
            .context("frame pitch overflow")?;
        let stride = meta
            .as_ref()
            .map_or(Ok(row_bytes), |m| u32::try_from(m.stride()[0]))?;
        ensure!(stride >= row_bytes, "dma-buf stride below row size");
        let offset = base
            .checked_add(meta.as_ref().map_or(0, |m| m.offset()[0] as u64))
            .context("dma-buf offset overflow")?;
        // The HDR compositor writes contiguous Y and UV planes with a single
        // linear pitch. A PipeWire buffer may describe only its one allocation.
        let chroma = if self.hdr {
            offset
                .checked_add(u64::from(stride) * u64::from(height))
                .context("chroma offset overflow")?
        } else {
            0
        };
        let layout = Layout {
            width,
            height,
            offset: [offset, chroma],
            stride: [stride, if self.hdr { stride } else { 0 }],
        };
        layout.validate(size)?;
        let bytes = layout.plane_bytes();
        let staged = [0, bytes[0]];
        let needed = bytes[0] + bytes[1];
        let mut inner = self.inner.lock().unwrap();
        let inner = &mut *inner;
        if inner.staging.is_null() || inner.staging_size < needed {
            unsafe { mygs_cuda_staging_free(inner.staging) };
            inner.staging = std::ptr::null_mut();
            let exported = unsafe {
                mygs_gpu_staging(inner.gpu, needed, inner.err.as_mut_ptr(), inner.err.len())
            };
            ensure!(exported >= 0, "{}", text(&inner.err));
            let handle = unsafe { gst_cuda_context_get_handle(self.context.0) };
            inner.staging = unsafe {
                mygs_cuda_staging_import(
                    handle,
                    exported,
                    needed,
                    inner.err.as_mut_ptr(),
                    inner.err.len(),
                )
            };
            ensure!(
                !inner.staging.is_null(),
                "CUDA staging import: {}",
                text(&inner.err)
            );
            inner.staging_size = needed;
        }
        ensure!(
            unsafe {
                mygs_gpu_copy(
                    inner.gpu,
                    fd,
                    size,
                    if self.hdr { 2 } else { 1 },
                    layout.offset.as_ptr(),
                    staged.as_ptr(),
                    bytes.as_ptr(),
                    inner.err.as_mut_ptr(),
                    inner.err.len(),
                )
            } != 0,
            "{}",
            text(&inner.err)
        );
        if inner.pool.as_ref().is_none_or(|p| {
            p.layout.width != width || p.layout.height != height || p.colorimetry != colorimetry
        }) {
            if let Some(old) = inner.pool.take() {
                let _ = old.pool.set_active(false);
            }
            let caps = caps(&layout, colorimetry.as_deref(), self.hdr);
            let info = gst_video::VideoInfo::from_caps(&caps)?;
            let pool: gst::BufferPool = unsafe {
                gst::BufferPool::from_glib_full(gst_cuda_buffer_pool_new(self.context.0))
            };
            let mut config = pool.config();
            config.set_params(Some(&caps), info.size() as u32, 2, 8);
            pool.set_config(config)?;
            pool.set_active(true)?;
            // stderr is capture.log: the last line names the caps a later failure ran on.
            eprintln!("capture caps: {caps}");
            source.set_caps(Some(&caps));
            inner.pool = Some(Pool {
                layout,
                colorimetry,
                pool,
                info,
            });
        }
        let pool = inner.pool.as_ref().unwrap();
        let mut output = pool
            .pool
            .acquire_buffer(None)
            .context("CUDA frame pool exhausted")?;
        {
            let output = output.get_mut().context("pooled buffer not writable")?;
            let mut frame: gst_video::ffi::GstVideoFrame = unsafe { std::mem::zeroed() };
            let mapped = unsafe {
                gst_video::ffi::gst_video_frame_map(
                    &mut frame,
                    pool.info.to_glib_none().0,
                    output.as_mut_ptr(),
                    gst::ffi::GST_MAP_WRITE | GST_MAP_CUDA,
                )
            } != 0;
            ensure!(mapped, "CUDA frame map unavailable");
            let mut ok = true;
            for plane in 0..if self.hdr { 2 } else { 1 } {
                let rows = if plane == 0 {
                    height
                } else {
                    height.div_ceil(2)
                } as usize;
                ok = ok
                    && unsafe {
                        mygs_cuda_staging_copy(
                            inner.staging,
                            staged[plane],
                            layout.stride[plane] as usize,
                            frame.data[plane] as u64,
                            frame.info.stride[plane] as usize,
                            row_bytes as usize,
                            rows,
                            inner.err.as_mut_ptr(),
                            inner.err.len(),
                        )
                    } != 0;
            }
            unsafe { gst_video::ffi::gst_video_frame_unmap(&mut frame) };
            ensure!(ok, "CUDA frame copy: {}", text(&inner.err));
            output.set_pts(input.pts());
            output.set_dts(input.dts());
            output.set_duration(input.duration());
        }
        Ok(output)
    }
}

/// The frame format of a negotiated `drm-format` ("FOURCC" or "FOURCC:0xMODIFIER") the VA
/// importer takes. Only linear layouts: one pitch cannot describe a tiled buffer.
pub(crate) fn linear_drm_format(drm_format: &str) -> Option<gst_video::VideoFormat> {
    let (fourcc, modifier) = drm_format.split_once(':').unwrap_or((drm_format, "0x0"));
    if u64::from_str_radix(modifier.trim_start_matches("0x"), 16) != Ok(0) {
        return None;
    }
    match fourcc {
        "XR24" => Some(gst_video::VideoFormat::Bgrx),
        "P010" => Some(gst_video::VideoFormat::P01010le),
        _ => None,
    }
}

/// One linear BGRx dma-buf frame for vapostproc: a VA surface over the same memory or,
/// when the driver refuses the import, the mapped frame, which vapostproc uploads (the
/// CPU copy the Gamescope method makes). `copied` keeps that to one log line.
pub(crate) fn va_frame(
    sample: &gst::Sample,
    source: &gst_app::AppSrc,
    allocator: Option<&gst::Allocator>,
    copied: &AtomicBool,
) -> Result<gst::Buffer> {
    let structure = sample
        .caps()
        .and_then(|c| c.structure(0))
        .context("frame caps missing")?;
    ensure!(
        structure
            .get::<&str>("drm-format")
            .ok()
            .and_then(linear_drm_format)
            == Some(gst_video::VideoFormat::Bgrx),
        "gamescope did not deliver a linear XR24 dma-buf"
    );
    let width = u32::try_from(structure.get::<i32>("width")?)?;
    let height = u32::try_from(structure.get::<i32>("height")?)?;
    let input = sample.buffer().context("sample without buffer")?;
    ensure!(
        input.n_memory() == 1,
        "multi-memory dma-buf frames are unsupported"
    );
    let memory = input.peek_memory(0);
    let meta = input.meta::<gst_video::VideoMeta>();
    let row_bytes = width.checked_mul(4).context("frame pitch overflow")?;
    let stride = meta
        .as_ref()
        .map_or(Ok(row_bytes), |m| u32::try_from(m.stride()[0]))?;
    ensure!(stride >= row_bytes, "dma-buf stride below row size");
    let first = meta.as_ref().map_or(0, |m| m.offset()[0]);
    // A dma-buf's GStreamer size can be the PipeWire chunk size (zero); ask the descriptor.
    let raw = memory.as_mut_ptr();
    let size = if unsafe { gst_is_dmabuf_memory(raw) } != 0 {
        let end = unsafe { libc::lseek(gst_dmabuf_memory_get_fd(raw), 0, libc::SEEK_END) };
        ensure!(end > 0, "dma-buf size unknown");
        end as u64
    } else {
        (memory.offset() + memory.size()) as u64
    };
    Layout {
        width,
        height,
        offset: [(memory.offset() + first) as u64, 0],
        stride: [stride, 0],
    }
    .validate(size)?;
    let caps = gst::Caps::builder("video/x-raw")
        .field("format", "BGRx")
        .field("width", width as i32)
        .field("height", height as i32)
        .field("framerate", gst::Fraction::new(0, 1))
        .build();
    if source.caps().as_ref() != Some(&caps) {
        eprintln!("capture caps: {caps}");
        source.set_caps(Some(&caps));
    }
    let surface = allocator.and_then(|a| unsafe {
        let ptr = crate::linear_p010::mygs_va_surface(
            a.as_ptr(),
            input.as_mut_ptr(),
            gst_video::ffi::GST_VIDEO_FORMAT_BGRx,
            width,
            height,
            stride as i32,
            first,
            0,
        );
        (!ptr.is_null()).then(|| gst::Buffer::from_glib_full(ptr))
    });
    let mut output = match surface {
        Some(surface) => surface,
        None => {
            copied.store(true, Ordering::Relaxed);
            let mapping = input
                .to_owned()
                .into_mapped_buffer_readable()
                .map_err(|_| anyhow::anyhow!("cannot map the BGRx dma-buf"))?;
            let mut output = gst::Buffer::from_slice(mapping);
            gst_video::VideoMeta::add_full(
                output.make_mut(),
                gst_video::VideoFrameFlags::empty(),
                gst_video::VideoFormat::Bgrx,
                width,
                height,
                &[first],
                &[stride as i32],
            )?;
            output
        }
    };
    let out = output.make_mut();
    out.set_pts(input.pts());
    out.set_dts(input.dts());
    out.set_duration(input.duration());
    Ok(output)
}

/// Whether the VA driver of `device` (a render node) imports a linear BGRx dma-buf like
/// the compositor's. A real import of a small GBM buffer, never an encode.
pub fn va_import_probe(device: &str) -> bool {
    let Ok(path) = std::ffi::CString::new(device) else {
        return false;
    };
    gst::init().is_ok() && unsafe { crate::linear_p010::mygs_va_import_probe(path.as_ptr()) } != 0
}

/// The VA-API encoders of this host that pass `va_import_probe`, probed once per process.
pub fn va_import_encoders() -> &'static [mss_media::Encoder] {
    static PASSED: OnceLock<Vec<mss_media::Encoder>> = OnceLock::new();
    PASSED.get_or_init(|| {
        mss_media::encoder_candidates()
            .into_iter()
            .filter(
                |e| matches!(e, mss_media::Encoder::Vaapi { device } if va_import_probe(device)),
            )
            .collect()
    })
}

/// Streamscope GPU encoders: NVENC when available,
/// otherwise the VA-API devices that import the compositor's frames.
pub fn gpu_capture_encoders() -> Vec<mss_media::Encoder> {
    if mss_media::nvidia_encoder_present() {
        vec![mss_media::Encoder::Nvenc]
    } else {
        va_import_encoders().to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_linear_xr24_and_p010_are_imported() {
        use gst_video::VideoFormat::{Bgrx, P01010le};
        assert_eq!(linear_drm_format("XR24"), Some(Bgrx));
        assert_eq!(linear_drm_format("XR24:0x0000000000000000"), Some(Bgrx));
        assert_eq!(linear_drm_format("P010"), Some(P01010le));
        // Intel Y-tiled, AMD and "invalid" modifiers, and gamescope's two-plane NV12.
        for refused in [
            "XR24:0x0100000000000002",
            "XR24:0x0200000018601b04",
            "XR24:0x00ffffffffffffff",
            "XR24:junk",
            "NV12",
            "AR24",
            "",
        ] {
            assert_eq!(linear_drm_format(refused), None, "{refused}");
        }
    }
    fn bgrx_sample(drm_format: &str, bytes: usize) -> gst::Sample {
        let mut buffer = gst::Buffer::from_mut_slice(vec![7u8; bytes]);
        buffer
            .get_mut()
            .unwrap()
            .set_pts(gst::ClockTime::from_mseconds(40));
        let caps = gst::Caps::builder("video/x-raw")
            .field("format", "DMA_DRM")
            .field("drm-format", drm_format)
            .field("width", 16)
            .field("height", 8)
            .build();
        gst::Sample::builder().buffer(&buffer).caps(&caps).build()
    }
    #[test]
    fn a_frame_the_driver_does_not_import_is_copied_and_said_once() {
        gst::init().unwrap();
        let source = gst_app::AppSrc::builder().build();
        let copied = AtomicBool::new(false);
        // No importer (the driver refused): the same frame, mapped, with its timestamp.
        for _ in 0..2 {
            let frame = va_frame(&bgrx_sample("XR24", 16 * 8 * 4), &source, None, &copied).unwrap();
            assert_eq!(frame.pts(), Some(gst::ClockTime::from_mseconds(40)));
            assert_eq!(frame.size(), 16 * 8 * 4);
            let meta = frame.meta::<gst_video::VideoMeta>().unwrap();
            assert_eq!(
                (meta.format(), meta.stride()[0]),
                (gst_video::VideoFormat::Bgrx, 64)
            );
            assert!(copied.load(Ordering::Relaxed));
        }
        let caps = source.caps().unwrap();
        let s = caps.structure(0).unwrap();
        assert_eq!(
            (
                s.get::<&str>("format").unwrap(),
                s.get::<i32>("width").unwrap()
            ),
            ("BGRx", 16)
        );
        // A tiled buffer or a short allocation fails by name instead of streaming garbage.
        let tiled = va_frame(
            &bgrx_sample("XR24:0x0100000000000002", 16 * 8 * 4),
            &source,
            None,
            &copied,
        );
        assert!(format!("{:#}", tiled.unwrap_err()).contains("linear XR24"));
        assert!(va_frame(&bgrx_sample("XR24", 16 * 8 * 4 - 1), &source, None, &copied).is_err());
    }
    #[test]
    fn a_missing_render_node_fails_the_import_probe() {
        assert!(!va_import_probe("/dev/dri/renderD-none"));
        assert!(!va_import_probe("bad\0path"));
    }
    /// Hardware report, not an assertion: `cargo test -p mss-capture import_probe_report -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn import_probe_report() {
        for encoder in mss_media::encoder_candidates() {
            if let mss_media::Encoder::Vaapi { device } = encoder {
                println!("{device}: import {}", va_import_probe(&device));
            }
        }
    }
    #[test]
    fn gpu_capture_requires_a_pipewire_source() {
        let video = mss_media::VideoConfig {
            width: 320,
            height: 180,
            fps: 30,
            bitrate_kbps: 1000,
            encoder: mss_media::Encoder::Nvenc,
            codec: mss_media::VideoCodec::H264,
            container: mss_media::VideoContainer::AnnexB,
            ..Default::default()
        };
        let options = crate::CaptureOptions {
            gpu: true,
            allow_receive_clock_approximation: true,
            ..Default::default()
        };
        let error = crate::InProcessCapture::start_with_connection(
            &mss_media::VideoSource::TestPattern,
            &video,
            "unix:/nonexistent",
            "mygs_test",
            options,
            None,
        )
        .err()
        .expect("GPU capture of a non-compositor source must fail");
        let message = format!("{error:#}");
        assert!(
            message.contains("Streamscope GPU capture needs a PipeWire source"),
            "{message}"
        );
        assert!(error.downcast_ref::<crate::GpuFailure>().is_none());
    }
    #[test]
    fn frame_caps_keep_gamescope_colorimetry() {
        gst::init().unwrap();
        let layout = Layout {
            width: 1920,
            height: 1080,
            offset: [0, 2_073_600],
            stride: [1920, 1920],
        };
        let hdr = caps(&layout, Some("bt2100-pq"), true);
        let hdr_info = gst_video::VideoInfo::from_caps(&hdr).unwrap();
        assert_eq!(hdr_info.format(), gst_video::VideoFormat::P01010le);
        assert_eq!(
            hdr_info.colorimetry().transfer(),
            gst_video::VideoTransferFunction::Smpte2084
        );
        let with = caps(&layout, Some("2:4:0:0"), false);
        let s = with.structure(0).unwrap();
        assert_eq!(s.get::<&str>("colorimetry").unwrap(), "2:4:0:0");
        assert_eq!(s.get::<&str>("format").unwrap(), "NV12");
        assert!(with.features(0).unwrap().contains("memory:CUDAMemory"));
        assert!(
            caps(&layout, None, false)
                .structure(0)
                .unwrap()
                .get::<&str>("colorimetry")
                .is_err()
        );
    }
    #[test]
    fn nv12_layout_is_bounded_by_its_dma_buf() {
        let good = Layout {
            width: 1920,
            height: 1080,
            offset: [0, 2_073_600],
            stride: [1920, 1920],
        };
        assert_eq!(good.plane_bytes(), [2_073_600, 1_036_800]);
        good.validate(3_110_400).unwrap();
        assert!(good.validate(3_110_399).is_err());
        let narrow = Layout {
            stride: [1000, 1920],
            ..good
        };
        assert!(narrow.validate(u64::MAX).is_err());
        let odd = Layout {
            width: 3,
            height: 3,
            offset: [0, 9],
            stride: [3, 3],
        };
        assert_eq!(odd.plane_bytes(), [9, 6]);
        let huge = Layout {
            offset: [u64::MAX, 0],
            ..good
        };
        assert!(huge.validate(u64::MAX).is_err());
    }
}
