//! Ten-bit BT.2020 PQ video is uploaded as P010 planes, converted from
//! limited-range Y'CbCr to full-range R'G'B' in a fragment shader and drawn
//! unchanged on a Vulkan HDR10_ST2084 swapchain. No transfer or primaries
//! change, no SDL SDR renderer and no SDR intermediate is involved.
//!
//! When the game in the HDR stream draws SDR, the same shader turns the PQ
//! picture back into sRGB on an SDR swapchain (`set_sdr_output`), so the
//! compositor treats it like a native SDR window.
use crate::{AspectMode, presenter::aspect_rects};
use anyhow::{Context, Result, ensure};
use sdl3::{
    gpu::*,
    pixels::Color,
    sys::{gpu, properties, video},
    video::Window,
};

/// SDL's Vulkan format for an HDR10_ST2084 swapchain.
pub(crate) const TARGET: TextureFormat = TextureFormat::R10g10b10a2Unorm;

/// Rows give R', G', B' from the UNORM samples (Y, Cb, Cr, 1) of a P010
/// texture. P010 keeps its ten bits in the high bits of each 16-bit word, so a
/// sample is code * 64 / 65535. Limited range: Y' 64..940, chroma 64..960
/// around 512. BT.2020 non-constant luminance. The shader takes these numbers
/// as a uniform; they exist nowhere else.
fn p010_to_rgb() -> [[f32; 4]; 3] {
    const KR: f64 = 0.2627;
    const KB: f64 = 0.0593;
    const KG: f64 = 1. - KR - KB;
    let code = 65535. / 64.;
    let (y, c) = (code / 876., code / 896.);
    [
        [y, 0., 2. * (1. - KR) * c],
        [
            y,
            -2. * KB * (1. - KB) / KG * c,
            -2. * KR * (1. - KR) / KG * c,
        ],
        [y, 2. * (1. - KB) * c, 0.],
    ]
    .map(|[y, cb, cr]| [y, cb, cr, -(64. * y + 512. * (cb + cr)) / code].map(|v: f64| v as f32))
}

/// BT.2408 reference white in a PQ signal: SDR white of an SDR game, as
/// Streamscope encodes it (`--hdr-sdr-content-nits 203`).
const REFERENCE_WHITE_NITS: f64 = 203.;

/// Linear BT.2020 to BT.709 (ITU-R BT.2087), rows applied to (R, G, B).
const BT2020_TO_BT709: [[f64; 3]; 3] = [
    [1.660_491, -0.587_641, -0.072_850],
    [-0.124_550, 1.132_900, -0.008_349],
    [-0.018_151, -0.100_579, 1.118_730],
];

/// PQ (SMPTE ST 2084) code value 0..1 to linear light, 1.0 = 10000 nits.
#[cfg(test)]
fn pq_eotf(code: f64) -> f64 {
    const M1: f64 = 2610. / 16384.;
    const M2: f64 = 2523. / 4096. * 128.;
    const C1: f64 = 3424. / 4096.;
    const C2: f64 = 2413. / 4096. * 32.;
    const C3: f64 = 2392. / 4096. * 32.;
    let p = code.clamp(0., 1.).powf(1. / M2);
    ((p - C1).max(0.) / (C2 - C3 * p)).powf(1. / M1)
}

#[cfg(test)]
fn srgb_encode(linear: f64) -> f64 {
    if linear > 0.003_130_8 {
        1.055 * linear.powf(1. / 2.4) - 0.055
    } else {
        12.92 * linear
    }
}

/// CPU reference of the shader's SDR branch: full-range BT.2020 PQ R'G'B'
/// (0..1) to sRGB-coded BT.709 R'G'B' (0..1), with reference white at 1.0.
/// Out-of-gamut and above-white values clamp per channel.
/// Test only: the shader does this on the GPU.
#[cfg(test)]
fn pq_to_sdr(rgb: [f32; 3]) -> [f32; 3] {
    let scale = 10_000. / REFERENCE_WHITE_NITS;
    let linear = rgb.map(|code| pq_eotf(f64::from(code)) * scale);
    BT2020_TO_BT709.map(|row| {
        let value: f64 = row.iter().zip(linear).map(|(m, v)| m * v).sum();
        srgb_encode(value.clamp(0., 1.)) as f32
    })
}

/// std140 block `Convert` of shaders/hdr.frag.
#[repr(C)]
struct Uniform {
    rows: [[f32; 4]; 3],
    source: [f32; 4],
    chroma_shift: [f32; 4],
    to709: [[f32; 4]; 3],
    sdr: [f32; 4],
}

fn check_plane(bytes: &[u8], stride: usize, row: usize, rows: usize) -> Result<()> {
    let needed = stride
        .checked_mul(rows - 1)
        .and_then(|v| v.checked_add(row));
    ensure!(
        stride >= row && needed.is_some_and(|n| n <= bytes.len()),
        "incomplete P010 plane"
    );
    Ok(())
}

struct Frame {
    size: (u32, u32),
    staging: TransferBuffer,
    luma: Texture<'static>,
    chroma: Texture<'static>,
}

/// The P010 upload and conversion, independent of any window so the same
/// pipeline can be read back in a test.
struct Convert {
    frame: Option<Frame>,
    pipeline: GraphicsPipeline,
    sampler: Sampler,
}

impl Convert {
    fn new(device: &Device) -> Result<Self> {
        let sampler = device.create_sampler(
            SamplerCreateInfo::new()
                .with_min_filter(Filter::Linear)
                .with_mag_filter(Filter::Linear)
                .with_address_mode_u(SamplerAddressMode::ClampToEdge)
                .with_address_mode_v(SamplerAddressMode::ClampToEdge),
        )?;
        Ok(Self {
            frame: None,
            pipeline: Self::pipeline(device, TARGET)?,
            sampler,
        })
    }

    /// The conversion pipeline drawing into `target`, the swapchain format.
    fn pipeline(device: &Device, target: TextureFormat) -> Result<GraphicsPipeline> {
        let vertex = device
            .create_shader()
            .with_code(
                ShaderFormat::SPIRV,
                include_bytes!("../shaders/hdr.vert.spv"),
                ShaderStage::Vertex,
            )
            .with_entrypoint(c"main")
            .build()?;
        let fragment = device
            .create_shader()
            .with_code(
                ShaderFormat::SPIRV,
                include_bytes!("../shaders/hdr.frag.spv"),
                ShaderStage::Fragment,
            )
            .with_entrypoint(c"main")
            .with_samplers(2)
            .with_uniform_buffers(1)
            .build()?;
        device
            .create_graphics_pipeline()
            .with_vertex_shader(&vertex)
            .with_fragment_shader(&fragment)
            .with_primitive_type(PrimitiveType::TriangleList)
            .with_target_info(
                GraphicsPipelineTargetInfo::new().with_color_target_descriptions(&[
                    ColorTargetDescription::new().with_format(target),
                ]),
            )
            .build()
            .context("create HDR conversion pipeline")
    }

    /// Copy one P010_10LE frame into the staging buffer.
    fn stage(
        &mut self,
        device: &Device,
        y: (&[u8], usize),
        uv: (&[u8], usize),
        (width, height): (u32, u32),
    ) -> Result<()> {
        ensure!(
            (1..=8192).contains(&width) && (1..=8192).contains(&height),
            "invalid HDR dimensions"
        );
        // 4:2:0 chroma, one interleaved CbCr pair of 16-bit words per sample.
        let chroma = (width.div_ceil(2), height.div_ceil(2));
        let y_row = width as usize * 2;
        let uv_row = chroma.0 as usize * 4;
        check_plane(y.0, y.1, y_row, height as usize)?;
        check_plane(uv.0, uv.1, uv_row, chroma.1 as usize)?;
        let y_bytes = y_row * height as usize;
        let bytes = y_bytes + uv_row * chroma.1 as usize;
        if self.frame.as_ref().map(|f| f.size) != Some((width, height)) {
            let texture = |format, (width, height)| {
                device.create_texture(
                    TextureCreateInfo::new()
                        .with_type(TextureType::_2D)
                        .with_format(format)
                        .with_usage(TextureUsage::SAMPLER)
                        .with_width(width)
                        .with_height(height)
                        .with_layer_count_or_depth(1)
                        .with_num_levels(1),
                )
            };
            self.frame = Some(Frame {
                size: (width, height),
                staging: device
                    .create_transfer_buffer()
                    .with_usage(TransferBufferUsage::UPLOAD)
                    .with_size(bytes as u32)
                    .build()?,
                luma: texture(TextureFormat::R16Unorm, (width, height))?,
                chroma: texture(TextureFormat::R16g16Unorm, chroma)?,
            });
        }
        let frame = self.frame.as_ref().context("missing HDR textures")?;
        // SAFETY: the buffer is exactly `bytes` long. Check the nullable
        // mapping before creating a slice; the SDL Rust wrapper omits this check.
        unsafe {
            let mapped =
                gpu::SDL_MapGPUTransferBuffer(device.raw(), frame.staging.raw(), true).cast::<u8>();
            ensure!(
                !mapped.is_null(),
                "map HDR transfer buffer: {}",
                sdl3::get_error()
            );
            let (luma, chroma) =
                std::slice::from_raw_parts_mut(mapped, bytes).split_at_mut(y_bytes);
            for (target, (plane, stride), row) in [(luma, y, y_row), (chroma, uv, uv_row)] {
                for (dst, src) in target.chunks_exact_mut(row).zip(plane.chunks(stride)) {
                    dst.copy_from_slice(&src[..row]);
                }
            }
            gpu::SDL_UnmapGPUTransferBuffer(device.raw(), frame.staging.raw());
        }
        Ok(())
    }

    /// Move the staged frame into its two textures.
    fn upload(&self, device: &Device, cmd: &CommandBuffer) -> Result<()> {
        let frame = self.frame.as_ref().context("missing HDR textures")?;
        let pass = device.begin_copy_pass(cmd)?;
        let y_bytes = frame.size.0 * frame.size.1 * 2;
        for (texture, offset) in [(&frame.luma, 0), (&frame.chroma, y_bytes)] {
            pass.upload_to_gpu_texture(
                TextureTransferInfo::new()
                    .with_transfer_buffer(&frame.staging)
                    .with_offset(offset),
                TextureRegion::new()
                    .with_texture(texture)
                    .with_width(texture.width())
                    .with_height(texture.height())
                    .with_depth(1),
                true,
            );
        }
        device.end_copy_pass(pass);
        Ok(())
    }

    /// Clear the target to black and draw the uploaded frame into it.
    fn draw(
        &self,
        device: &Device,
        cmd: &CommandBuffer,
        target: ColorTargetInfo,
        output: (u32, u32),
        aspect: AspectMode,
        sdr: bool,
    ) -> Result<()> {
        let frame = self.frame.as_ref().context("missing HDR textures")?;
        let (src, dst) = aspect_rects(frame.size, output, aspect);
        let (w, h) = (frame.size.0 as f32, frame.size.1 as f32);
        let target = target
            .with_load_op(LoadOp::CLEAR)
            .with_store_op(StoreOp::STORE)
            .with_clear_color(Color::BLACK);
        let pass = device.begin_render_pass(cmd, &[target], None)?;
        pass.bind_graphics_pipeline(&self.pipeline);
        device.set_viewport(
            &pass,
            Viewport::new(dst.x, dst.y, dst.w.max(1.), dst.h.max(1.), 0., 1.),
        );
        pass.bind_fragment_samplers(
            0,
            &[&frame.luma, &frame.chroma].map(|texture| {
                TextureSamplerBinding::new()
                    .with_texture(texture)
                    .with_sampler(&self.sampler)
            }),
        );
        cmd.push_fragment_uniform_data(
            0,
            &Uniform {
                rows: p010_to_rgb(),
                source: [src.x / w, src.y / h, src.w / w, src.h / h],
                // Chroma sample j sits on luma column 2j (left siting, the
                // HEVC and AV1 default), half a luma pixel left of its texel centre.
                chroma_shift: [0.5 / w, 0., 0., 0.],
                to709: BT2020_TO_BT709.map(|row| [row[0], row[1], row[2], 0.].map(|v| v as f32)),
                sdr: [
                    f32::from(u8::from(sdr)),
                    (10_000. / REFERENCE_WHITE_NITS) as f32,
                    0.,
                    0.,
                ],
            },
        );
        pass.draw_primitives(3, 1, 0, 0);
        device.end_render_pass(pass);
        Ok(())
    }
}

pub struct HdrPresenter {
    convert: Convert,
    overlay: Option<crate::hdr_overlay::HdrOverlay>,
    cursor: Option<(
        crate::remote_cursor::CursorKey,
        crate::hdr_overlay::HdrOverlay,
    )>,
    cursor_position: Option<crate::remote_cursor::CursorPlacement>,
    device: Device,
    window: Window,
    aspect: AspectMode,
    mode: PresentMode,
    /// SDR swapchain: the game in the HDR stream draws SDR.
    sdr: bool,
}

fn hdr_enabled(window: &Window) -> bool {
    // SAFETY: this main-thread window owns a live SDL video subsystem.
    unsafe {
        let display = video::SDL_GetDisplayForWindow(window.raw());
        properties::SDL_GetBooleanProperty(
            video::SDL_GetDisplayProperties(display),
            video::SDL_PROP_DISPLAY_HDR_ENABLED_BOOLEAN,
            false,
        )
    }
}

impl HdrPresenter {
    pub(super) fn new(window: Window, vsync: bool) -> Result<Self> {
        ensure!(
            hdr_enabled(&window),
            "HDR is disabled on the playback display"
        );
        let device = Device::new(ShaderFormat::SPIRV, false)?;
        let convert = Convert::new(&device)?;
        let device = device.with_window(&window)?;
        // SAFETY: the device has claimed the live window on this thread.
        let mailbox = unsafe {
            gpu::SDL_WindowSupportsGPUPresentMode(
                device.raw(),
                window.raw(),
                gpu::SDL_GPU_PRESENTMODE_MAILBOX,
            )
        };
        let mode = if !vsync && mailbox {
            PresentMode::Mailbox
        } else {
            PresentMode::Vsync
        };
        let presenter = Self {
            convert,
            overlay: None,
            cursor: None,
            cursor_position: None,
            device,
            window,
            aspect: AspectMode::Fit,
            mode,
            sdr: false,
        };
        let (device, window) = (&presenter.device, &presenter.window);
        device
            .set_swapchain_parameters(window, mode, SwapchainComposition::Hdr10St2084)
            .context("configure Vulkan HDR10 ST2084 output")?;
        ensure!(
            device.get_swapchain_texture_format(window) == TARGET,
            "HDR10 swapchain is not ten-bit RGB"
        );
        Ok(presenter)
    }

    /// Show the picture on an SDR swapchain (`true`: the game draws SDR) or on
    /// the HDR10 one. The swapchain and pipelines change in place; frame,
    /// cursor and stats stay. A failure keeps the previous output.
    pub fn set_sdr_output(&mut self, sdr: bool) -> Result<()> {
        if sdr == self.sdr {
            return Ok(());
        }
        let composition = if sdr {
            SwapchainComposition::Sdr
        } else {
            SwapchainComposition::Hdr10St2084
        };
        let previous = if sdr {
            SwapchainComposition::Hdr10St2084
        } else {
            SwapchainComposition::Sdr
        };
        self.device
            .set_swapchain_parameters(&self.window, self.mode, composition)
            .context("change the HDR player's swapchain")?;
        let format = self.device.get_swapchain_texture_format(&self.window);
        let pipelines = (|| {
            ensure!(
                sdr != (format == TARGET),
                "unexpected swapchain format for this output"
            );
            let convert = Convert::pipeline(&self.device, format)?;
            let overlay = self
                .overlay
                .as_ref()
                .map(|o| o.pipeline_for(&self.device, format))
                .transpose()?;
            let cursor = self
                .cursor
                .as_ref()
                .map(|(_, o)| o.pipeline_for(&self.device, format))
                .transpose()?;
            Ok((convert, overlay, cursor))
        })();
        let (convert, overlay, cursor) = match pipelines {
            Ok(pipelines) => pipelines,
            Err(error) => {
                let _ = self
                    .device
                    .set_swapchain_parameters(&self.window, self.mode, previous);
                return Err(error);
            }
        };
        self.convert.pipeline = convert;
        if let (Some(o), Some(p)) = (&mut self.overlay, overlay) {
            o.set_pipeline(p);
        }
        if let (Some((_, o)), Some(p)) = (&mut self.cursor, cursor) {
            o.set_pipeline(p);
        }
        self.sdr = sdr;
        self.redraw()
    }

    fn target(&self) -> TextureFormat {
        self.device.get_swapchain_texture_format(&self.window)
    }

    pub fn set_aspect_mode(&mut self, aspect: AspectMode) {
        self.aspect = aspect;
    }

    /// CPU reference of the shader: ten-bit limited-range BT.2020 Y'CbCr
    /// codes to the full-range R'G'B' codes written to the swapchain.
    pub fn rgb10(ycbcr: [u16; 3]) -> [u16; 3] {
        let [y, cb, cr] = ycbcr.map(|code| f32::from(code << 6) / 65535.);
        p010_to_rgb().map(|row| {
            let value = row[0] * y + row[1] * cb + row[2] * cr + row[3];
            (value.clamp(0., 1.) * 1023.).round() as u16
        })
    }

    /// Input is one GStreamer P010_10LE frame: a plane of 16-bit Y' words and
    /// a half-size plane of interleaved CbCr words, with their row strides in
    /// bytes. Returns false when the swapchain had no image for it.
    pub fn present(
        &mut self,
        y: &[u8],
        y_stride: usize,
        uv: &[u8],
        uv_stride: usize,
        width: u32,
        height: u32,
    ) -> Result<bool> {
        ensure!(
            self.sdr || hdr_enabled(&self.window),
            "HDR is disabled on the playback display"
        );
        self.convert.stage(
            &self.device,
            (y, y_stride),
            (uv, uv_stride),
            (width, height),
        )?;
        self.submit(true)
    }

    pub fn set_stats_overlay(&mut self, text: &str, redraw: bool) -> Result<()> {
        if self.overlay.is_none() && !text.is_empty() {
            self.overlay = Some(crate::hdr_overlay::HdrOverlay::new(
                &self.device,
                self.target(),
                false,
            )?);
        }
        if let Some(overlay) = &mut self.overlay {
            overlay.set(&self.device, text)?;
            if redraw {
                self.redraw()?;
            }
        }
        Ok(())
    }

    /// Store the cursor; `redraw` presents it now, otherwise the next present shows it.
    pub fn set_cursor(
        &mut self,
        frame: Option<crate::CursorFrame<'_>>,
        redraw: bool,
    ) -> Result<()> {
        if let Some(frame) = &frame {
            if self.cursor.is_none() {
                self.cursor = Some((
                    (0, (0, 0)),
                    crate::hdr_overlay::HdrOverlay::new(&self.device, self.target(), true)?,
                ));
            }
            let (key, overlay) = self.cursor.as_mut().unwrap();
            if *key != (frame.id, frame.size) {
                overlay.set_bitmap(
                    &self.device,
                    frame.size.0.into(),
                    frame.size.1.into(),
                    frame.rgba,
                )?;
                *key = (frame.id, frame.size);
            }
        } else if let Some((key, _)) = &mut self.cursor {
            // Forget the image: the next one is uploaded even if its id comes back.
            *key = (0, (0, 0));
        }
        if self.cursor_position.is_none() && frame.is_none() {
            return Ok(());
        }
        self.cursor_position = frame.map(|frame| frame.placement());
        if redraw { self.redraw() } else { Ok(()) }
    }

    fn submit(&mut self, upload: bool) -> Result<bool> {
        let mut cmd = self.device.acquire_command_buffer()?;
        // The swapchain texture borrows the command buffer; keep its handle only.
        let (target, cursor_target, overlay_target, size) =
            match cmd.acquire_swapchain_texture(&self.window) {
                Ok(Some(target)) => (
                    ColorTargetInfo::default().with_texture(&target),
                    ColorTargetInfo::default().with_texture(&target),
                    ColorTargetInfo::default().with_texture(&target),
                    (target.width(), target.height()),
                ),
                Ok(None) => {
                    cmd.cancel();
                    return Ok(false);
                }
                Err(e) => {
                    cmd.cancel();
                    return Err(e.into());
                }
            };
        let drawn = if upload {
            self.convert.upload(&self.device, &cmd)
        } else {
            Ok(())
        }
        .and_then(|()| {
            if let Some(overlay) = &mut self.overlay {
                overlay.upload(&self.device, &cmd)?;
            }
            if let Some((_, cursor)) = &mut self.cursor {
                cursor.upload(&self.device, &cmd)?;
            }
            self.convert
                .draw(&self.device, &cmd, target, size, self.aspect, self.sdr)?;
            if let Some(position) = self.cursor_position
                && let Some((_, cursor)) = &self.cursor
                && let Some(frame) = &self.convert.frame
                && let Some((rect, clip)) = position.rects(frame.size, size, self.aspect)
            {
                cursor.draw_at(
                    &self.device,
                    &cmd,
                    cursor_target,
                    Viewport::new(rect.x, rect.y, rect.w, rect.h, 0., 1.),
                    Some(clip),
                )?;
            }
            if let Some(overlay) = &self.overlay {
                overlay.draw(&self.device, &cmd, overlay_target, size)?;
            }
            Ok(())
        });
        // A command buffer that acquired a swapchain image must be submitted.
        cmd.submit()?;
        drawn.map(|()| true)
    }

    pub fn redraw(&mut self) -> Result<()> {
        if self.convert.frame.is_some() {
            self.submit(false)?;
        }
        Ok(())
    }
}

impl Drop for HdrPresenter {
    fn drop(&mut self) {
        // SAFETY: release the claimed window before destroying its device.
        unsafe {
            gpu::SDL_ReleaseWindowFromGPUDevice(self.device.raw(), self.window.raw());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reference encoder: full-range R'G'B' codes to quantized limited-range
    /// BT.2020 Y'CbCr codes, written from the standard and not from the table.
    fn ycbcr10(rgb: [u16; 3]) -> [u16; 3] {
        let [r, g, b] = rgb.map(|code| f64::from(code) / 1023.);
        let y = 0.2627 * r + 0.6780 * g + 0.0593 * b;
        [
            64. + 876. * y,
            512. + 896. * (b - y) / 1.8814,
            512. + 896. * (r - y) / 1.4746,
        ]
        .map(|code| code.round() as u16)
    }

    #[test]
    fn limited_bt2020_codes_convert_to_full_range_rgb() {
        // Grey ramp: black, mid and peak limited-range codes.
        for (code, full) in [(64, 0), (512, 523), (940, 1023)] {
            for value in HdrPresenter::rgb10([code, 512, 512]) {
                assert!(value.abs_diff(full) <= 1, "grey {code}: {value} vs {full}");
            }
        }
        // Codes below black and above peak clamp instead of wrapping.
        assert_eq!(HdrPresenter::rgb10([4, 512, 512]), [0; 3]);
        assert_eq!(HdrPresenter::rgb10([1019, 512, 512]), [1023; 3]);
        // Pure primaries and secondaries, and adjacent PQ highlights.
        for rgb in [
            [1023, 0, 0],
            [0, 1023, 0],
            [0, 0, 1023],
            [1023, 1023, 0],
            [0, 1023, 1023],
            [1023, 0, 1023],
            [126, 428, 765],
            [750, 750, 750],
            [751, 751, 751],
        ] {
            let actual = HdrPresenter::rgb10(ycbcr10(rgb));
            for (a, b) in actual.into_iter().zip(rgb) {
                assert!(a.abs_diff(b) <= 2, "{rgb:?} became {actual:?}");
            }
        }
        // Red is luma plus 2(1-Kr) Cr: (448/876 + 1.4746 * 100/896) * 1023 = 691.5.
        let [red, ..] = HdrPresenter::rgb10([512, 512, 612]);
        assert!((691..=692).contains(&red), "{red}");
        assert!(HdrPresenter::rgb10([856, 512, 512])[0] > HdrPresenter::rgb10([855, 512, 512])[0]);
    }

    /// Inverse of `pq_eotf`: nits to a PQ code value, from ST 2084.
    fn pq_code(nits: f64) -> f32 {
        let (m1, m2) = (2610. / 16384., 2523. / 4096. * 128.);
        let (c1, c2, c3) = (3424. / 4096., 2413. / 4096. * 32., 2392. / 4096. * 32.);
        let y = (nits / 10_000.).powf(m1);
        ((c1 + c2 * y) / (1. + c3 * y)).powf(m2) as f32
    }

    #[test]
    fn sdr_output_maps_reference_white_to_srgb_white() {
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 2e-3);
        let white = pq_code(203.);
        assert!((0.58..0.59).contains(&white), "{white}");
        let out = pq_to_sdr([white; 3]);
        assert!(close(out, [1.; 3]), "{out:?}");
        assert_eq!(pq_to_sdr([0.; 3]), [0.; 3]);
        // 18% of reference white is sRGB 0.4614 (mid grey).
        let out = pq_to_sdr([pq_code(0.18 * 203.); 3]);
        assert!(close(out, [0.4614; 3]), "{out:?}");
        // HDR highlights above reference white clip to SDR white.
        assert!(close(pq_to_sdr([pq_code(1000.); 3]), [1.; 3]));
        assert!(close(pq_to_sdr([1.; 3]), [1.; 3]));
        // A BT.2020 primary outside BT.709 keeps its hue: pure green, other
        // channels clamp at 0 instead of going negative.
        let green = pq_to_sdr([0., white, 0.]);
        assert!(close(green, [0., 1., 0.]), "{green:?}");
        let green = pq_to_sdr([0., pq_code(50.), 0.]);
        let expected = srgb_encode(1.132_900 * 50. / 203.) as f32;
        assert!(close(green, [0., expected, 0.]), "{green:?}");
        // A BT.709 colour round-trips: BT.709 red stored as BT.2020 at half white.
        let red2020 = [0.6274, 0.0691, 0.0164].map(|v| pq_code(v * 0.5 * 203.));
        let red = pq_to_sdr(red2020);
        assert!(close(red, [srgb_encode(0.5) as f32, 0., 0.]), "{red:?}");
    }

    #[test]
    fn planes_are_validated_before_any_copy() {
        assert!(check_plane(&[0; 16], 8, 8, 2).is_ok());
        assert!(check_plane(&[0; 14], 8, 6, 2).is_ok());
        assert!(check_plane(&[0; 15], 8, 8, 2).is_err());
        assert!(check_plane(&[0; 16], 6, 8, 2).is_err());
        assert!(check_plane(&[0; 16], usize::MAX, 8, 3).is_err());
    }

    /// Draw the staged frame into a readable `format` target and read it back.
    fn draw_and_read(
        device: &Device,
        convert: &mut Convert,
        size: (u32, u32),
        format: TextureFormat,
        sdr: bool,
    ) -> Result<Vec<u32>> {
        let (width, height) = (size.0 as usize, size.1 as usize);
        convert.pipeline = Convert::pipeline(device, format)?;
        let target = device.create_texture(
            TextureCreateInfo::new()
                .with_type(TextureType::_2D)
                .with_usage(TextureUsage::COLOR_TARGET)
                .with_format(format)
                .with_width(size.0)
                .with_height(size.1)
                .with_layer_count_or_depth(1)
                .with_num_levels(1),
        )?;
        let pixels = width * height;
        let readback = device
            .create_transfer_buffer()
            .with_usage(TransferBufferUsage::DOWNLOAD)
            .with_size(pixels as u32 * 4)
            .build()?;
        let cmd = device.acquire_command_buffer()?;
        convert.upload(device, &cmd)?;
        let color = ColorTargetInfo::default().with_texture(&target);
        convert.draw(device, &cmd, color, size, AspectMode::Fit, sdr)?;
        let pass = device.begin_copy_pass(&cmd)?;
        // SAFETY: source and download buffer belong to this GPU. Wait for
        // completion before mapping, then unmap before dropping the handles.
        unsafe {
            gpu::SDL_DownloadFromGPUTexture(
                pass.raw(),
                &gpu::SDL_GPUTextureRegion {
                    texture: target.raw(),
                    w: size.0,
                    h: size.1,
                    d: 1,
                    ..Default::default()
                },
                &gpu::SDL_GPUTextureTransferInfo {
                    transfer_buffer: readback.raw(),
                    ..Default::default()
                },
            );
        }
        device.end_copy_pass(pass);
        let fence = cmd.submit_and_acquire_fence(device)?;
        device.wait_fences(true, &[fence])?;
        Ok(unsafe {
            let mapped =
                gpu::SDL_MapGPUTransferBuffer(device.raw(), readback.raw(), false).cast::<u32>();
            ensure!(!mapped.is_null(), "HDR readback mapping failed");
            let values = std::slice::from_raw_parts(mapped, pixels).to_vec();
            gpu::SDL_UnmapGPUTransferBuffer(device.raw(), readback.raw());
            values
        })
    }

    #[test]
    #[ignore = "Vulkan device and transfer readback"]
    fn p010_shader_writes_expected_ten_bit_rgb_codes() -> Result<()> {
        // No window: the swapchain only accepts writes, so the presenter's own
        // conversion pipeline draws to a readable target of the swapchain format.
        let sdl = sdl3::init().map_err(anyhow::Error::msg)?;
        let _video = sdl.video().map_err(anyhow::Error::msg)?;
        let device = Device::new(ShaderFormat::SPIRV, false)?;
        let mut convert = Convert::new(&device)?;
        let colors: [[u16; 3]; 16] = [
            [0, 0, 0],
            [5, 5, 5],
            [523, 523, 523],
            [800, 0, 0],
            [0, 800, 0],
            [0, 0, 800],
            [750, 750, 750],
            [751, 751, 751],
            [1023, 1023, 1023],
            [1023, 0, 0],
            [0, 1023, 0],
            [0, 0, 1023],
            [126, 428, 765],
            [1023, 1023, 0],
            [300, 301, 302],
            [940, 64, 512],
        ];
        // 4x4 luma patches, eight per row, so every chroma sample is uniform.
        const PATCH: usize = 4;
        let (width, height) = (8 * PATCH, 2 * PATCH);
        // Strides wider than the rows, as decoders deliver them.
        let (y_stride, uv_stride) = (width * 2 + 16, width * 2 + 8);
        let mut y = vec![0u8; y_stride * height];
        let mut uv = vec![0u8; uv_stride * height / 2];
        for (index, rgb) in colors.into_iter().enumerate() {
            let [luma, cb, cr] = ycbcr10(rgb).map(|code| (code << 6).to_le_bytes());
            let (left, top) = (index % 8 * PATCH, index / 8 * PATCH);
            for row in top..top + PATCH {
                for column in left..left + PATCH {
                    let at = row * y_stride + column * 2;
                    y[at..at + 2].copy_from_slice(&luma);
                    let at = row / 2 * uv_stride + column / 2 * 4;
                    uv[at..at + 2].copy_from_slice(&cb);
                    uv[at + 2..at + 4].copy_from_slice(&cr);
                }
            }
        }
        let size = (width as u32, height as u32);
        convert.stage(&device, (&y, y_stride), (&uv, uv_stride), size)?;
        let actual = draw_and_read(&device, &mut convert, size, TARGET, false)?;
        let sdr = draw_and_read(
            &device,
            &mut convert,
            size,
            TextureFormat::B8g8r8a8Unorm,
            true,
        )?;
        for (index, rgb) in colors.into_iter().enumerate() {
            let packed = sdr[(index / 8 * PATCH + 1) * width + index % 8 * PATCH + 1];
            let [b, g, r, a] = packed.to_le_bytes();
            let cpu = pq_to_sdr(HdrPresenter::rgb10(ycbcr10(rgb)).map(|c| f32::from(c) / 1023.))
                .map(|v| (v * 255.).round() as u8);
            eprintln!("SDR {rgb:?}: shader {:?}, CPU {cpu:?}", [r, g, b]);
            assert_eq!(a, 255, "opaque alpha");
            for (shader, cpu) in [r, g, b].into_iter().zip(cpu) {
                assert!(shader.abs_diff(cpu) <= 2, "SDR shader and CPU differ");
            }
        }
        let mut worst = 0;
        for (index, rgb) in colors.into_iter().enumerate() {
            // Second pixel of the patch: its luma and chroma taps stay inside.
            let packed = actual[(index / 8 * PATCH + 1) * width + index % 8 * PATCH + 1];
            let shader = [0, 10, 20].map(|shift| ((packed >> shift) & 1023) as u16);
            let cpu = HdrPresenter::rgb10(ycbcr10(rgb));
            eprintln!("reference {rgb:?}: shader {shader:?}, CPU {cpu:?}");
            assert_eq!(packed >> 30, 3, "opaque alpha");
            for channel in 0..3 {
                assert!(
                    shader[channel].abs_diff(cpu[channel]) <= 1,
                    "shader and CPU differ"
                );
                worst = worst.max(shader[channel].abs_diff(rgb[channel]));
            }
        }
        eprintln!("largest difference from the RGB reference: {worst} codes");
        assert!(worst <= 2);
        Ok(())
    }

    #[test]
    #[ignore = "Wayland HDR display"]
    fn hdr10_window_presents_and_redraws_p010() -> Result<()> {
        let window = crate::Window::with_fullscreen("MyGS HDR10 P010", 160, 90, false)?;
        let mut presenter = window.surface_lease()?.create_hdr_presenter(false)?;
        let grey = (512u16 << 6).to_le_bytes().repeat(8 * 2);
        ensure!(
            presenter.present(&grey, 16, &grey[..16], 16, 8, 2)?,
            "no HDR swapchain image"
        );
        assert!(presenter.present(&grey, 16, &grey[..15], 16, 8, 2).is_err());
        assert!(presenter.present(&grey, 15, &grey[..16], 16, 8, 2).is_err());
        presenter.set_aspect_mode(AspectMode::Fill);
        presenter.redraw()?;
        // An SDR game in the stream: the swapchain changes in place and keeps presenting.
        presenter.set_stats_overlay("1080p", false)?;
        for sdr in [true, false, true] {
            presenter.set_sdr_output(sdr)?;
            ensure!(
                presenter.present(&grey, 16, &grey[..16], 16, 8, 2)?,
                "no swapchain image after the output change"
            );
        }
        Ok(())
    }

    #[test]
    #[ignore = "Wayland HDR display, measures 3840x2160 presentation"]
    fn uhd_p010_presentation_rate() -> Result<()> {
        let window = crate::Window::with_fullscreen("MyGS HDR10 rate", 320, 180, false)?;
        let mut presenter = window.surface_lease()?.create_hdr_presenter(false)?;
        let (y, uv) = (vec![0x80u8; 3840 * 2160 * 2], vec![0x80u8; 3840 * 1080 * 2]);
        let start = std::time::Instant::now();
        let mut shown = 0;
        for _ in 0..120 {
            shown += u32::from(presenter.present(&y, 7680, &uv, 7680, 3840, 2160)?);
        }
        let seconds = start.elapsed().as_secs_f64();
        eprintln!(
            "120 P010 3840x2160 frames in {seconds:.3}s: {:.1} fps, {shown} reached the swapchain",
            120. / seconds
        );
        ensure!(shown > 0, "no HDR swapchain image");
        Ok(())
    }
}
