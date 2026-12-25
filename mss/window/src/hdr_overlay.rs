use crate::overlay::Overlay;
use anyhow::{Result, ensure};
use sdl3::{gpu::*, sys::gpu};

pub(super) struct HdrOverlay {
    pipeline: GraphicsPipeline,
    sampler: Sampler,
    cursor: bool,
    bitmap: Option<(Texture<'static>, TransferBuffer)>,
    dirty: bool,
}

/// The overlay pipeline for one swapchain format. The cursor art is sRGB: on the
/// PQ target its shader converts it, on an SDR target it is drawn as it is.
fn pipeline(device: &Device, target: TextureFormat, cursor: bool) -> Result<GraphicsPipeline> {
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
            match (cursor, target == super::hdr::TARGET) {
                (true, true) => include_bytes!("../shaders/cursor.frag.spv").as_slice(),
                (true, false) => include_bytes!("../shaders/cursor_sdr.frag.spv"),
                (false, _) => include_bytes!("../shaders/stats.frag.spv"),
            },
            ShaderStage::Fragment,
        )
        .with_entrypoint(c"main")
        .with_samplers(1)
        .build()?;
    let mut color_target = ColorTargetDescription::new().with_format(target);
    if cursor {
        color_target = color_target.with_blend_state(
            ColorTargetBlendState::new()
                .with_enable_blend(true)
                .with_src_color_blendfactor(BlendFactor::SrcAlpha)
                .with_dst_color_blendfactor(BlendFactor::OneMinusSrcAlpha)
                .with_color_blend_op(BlendOp::Add)
                .with_src_alpha_blendfactor(BlendFactor::One)
                .with_dst_alpha_blendfactor(BlendFactor::OneMinusSrcAlpha)
                .with_alpha_blend_op(BlendOp::Add),
        );
    }
    Ok(device
        .create_graphics_pipeline()
        .with_vertex_shader(&vertex)
        .with_fragment_shader(&fragment)
        .with_primitive_type(PrimitiveType::TriangleList)
        .with_target_info(
            GraphicsPipelineTargetInfo::new().with_color_target_descriptions(&[color_target]),
        )
        .build()?)
}

impl HdrOverlay {
    pub(super) fn new(device: &Device, target: TextureFormat, cursor: bool) -> Result<Self> {
        let sampler = device.create_sampler(
            SamplerCreateInfo::new()
                .with_min_filter(Filter::Nearest)
                .with_mag_filter(Filter::Nearest),
        )?;
        Ok(Self {
            pipeline: pipeline(device, target, cursor)?,
            sampler,
            cursor,
            bitmap: None,
            dirty: false,
        })
    }

    /// The pipeline for another swapchain format; the bitmap stays.
    pub(super) fn pipeline_for(
        &self,
        device: &Device,
        target: TextureFormat,
    ) -> Result<GraphicsPipeline> {
        pipeline(device, target, self.cursor)
    }

    pub(super) fn set_pipeline(&mut self, pipeline: GraphicsPipeline) {
        self.pipeline = pipeline;
    }

    pub(super) fn set(&mut self, device: &Device, text: &str) -> Result<()> {
        if text.is_empty() {
            self.bitmap = None;
            return Ok(());
        }
        let overlay = Overlay::new(text);
        let (w, h) = overlay.size();
        self.set_bitmap(device, w, h, &overlay.bitmap()?)
    }

    pub(super) fn set_bitmap(
        &mut self,
        device: &Device,
        w: u32,
        h: u32,
        bytes: &[u8],
    ) -> Result<()> {
        ensure!(
            w != 0 && h != 0 && bytes.len() == w as usize * h as usize * 4,
            "invalid HDR overlay bitmap"
        );
        if self
            .bitmap
            .as_ref()
            .is_none_or(|(texture, _)| (texture.width(), texture.height()) != (w, h))
        {
            let texture = device.create_texture(
                TextureCreateInfo::new()
                    .with_type(TextureType::_2D)
                    .with_format(TextureFormat::R8g8b8a8Unorm)
                    .with_usage(TextureUsage::SAMPLER)
                    .with_width(w)
                    .with_height(h)
                    .with_layer_count_or_depth(1)
                    .with_num_levels(1),
            )?;
            let staging = device
                .create_transfer_buffer()
                .with_usage(TransferBufferUsage::UPLOAD)
                .with_size(bytes.len() as u32)
                .build()?;
            self.bitmap = Some((texture, staging));
        }
        let (_, staging) = self.bitmap.as_ref().unwrap();
        // SAFETY: the transfer buffer is allocated to exactly the bitmap byte count.
        unsafe {
            let mapped =
                gpu::SDL_MapGPUTransferBuffer(device.raw(), staging.raw(), true).cast::<u8>();
            ensure!(
                !mapped.is_null(),
                "map HDR stats overlay: {}",
                sdl3::get_error()
            );
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), mapped, bytes.len());
            gpu::SDL_UnmapGPUTransferBuffer(device.raw(), staging.raw());
        }
        self.dirty = true;
        Ok(())
    }

    pub(super) fn upload(&mut self, device: &Device, cmd: &CommandBuffer) -> Result<()> {
        if self.dirty
            && let Some((texture, staging)) = &self.bitmap
        {
            let pass = device.begin_copy_pass(cmd)?;
            pass.upload_to_gpu_texture(
                TextureTransferInfo::new().with_transfer_buffer(staging),
                TextureRegion::new()
                    .with_texture(texture)
                    .with_width(texture.width())
                    .with_height(texture.height())
                    .with_depth(1),
                true,
            );
            device.end_copy_pass(pass);
            self.dirty = false;
        }
        Ok(())
    }

    pub(super) fn draw(
        &self,
        device: &Device,
        cmd: &CommandBuffer,
        target: ColorTargetInfo,
        output: (u32, u32),
    ) -> Result<()> {
        let Some((texture, _)) = &self.bitmap else {
            return Ok(());
        };
        let scale = (output.0 as f32 / (texture.width() + 20) as f32)
            .min(output.1 as f32 / (texture.height() + 20) as f32)
            .min(if output.1 >= 720 { 2. } else { 1. });
        self.draw_at(
            device,
            cmd,
            target,
            Viewport::new(
                12.,
                12.,
                texture.width() as f32 * scale,
                texture.height() as f32 * scale,
                0.,
                1.,
            ),
            None,
        )
    }

    pub(super) fn draw_at(
        &self,
        device: &Device,
        cmd: &CommandBuffer,
        target: ColorTargetInfo,
        viewport: Viewport,
        clip: Option<sdl3::rect::Rect>,
    ) -> Result<()> {
        let Some((texture, _)) = &self.bitmap else {
            return Ok(());
        };
        let pass = device.begin_render_pass(
            cmd,
            &[target
                .with_load_op(LoadOp::LOAD)
                .with_store_op(StoreOp::STORE)],
            None,
        )?;
        device.set_viewport(&pass, viewport);
        if let Some(clip) = clip {
            pass.set_scissor(clip);
        }
        pass.bind_graphics_pipeline(&self.pipeline);
        pass.bind_fragment_samplers(
            0,
            &[TextureSamplerBinding::new()
                .with_texture(texture)
                .with_sampler(&self.sampler)],
        );
        pass.draw_primitives(3, 1, 0, 0);
        device.end_render_pass(pass);
        Ok(())
    }
}
