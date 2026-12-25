//! Rasterize retained commands on the window's device and composite the
//! resulting texture without reading it back. The separate renderer keeps
//! iced's normal image and glyph caches warm between captures.
use super::capture::Capture;
use crate::tokens;
use iced::advanced::{
    Renderer as _,
    graphics::{Shell, Viewport, text::Text},
    image::Renderer as _,
    svg::Renderer as _,
    text::Renderer as _,
};
use iced::wgpu::{self, util::DeviceExt as _};
use iced::{Rectangle, Renderer, Size};
use iced_wgpu::primitive::{self, Renderer as _};
use std::sync::OnceLock;

pub(super) type Image = iced::advanced::graphics::Image;

pub(super) struct Blit {
    source: Source,
    uv: [f32; 4],
    opacity: f32,
    group: OnceLock<wgpu::BindGroup>,
}

enum Source {
    Capture(Capture),
    Texture(wgpu::TextureView),
}

impl std::fmt::Debug for Blit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Blit")
            .field("opacity", &self.opacity)
            .finish()
    }
}

pub(super) fn draw(
    renderer: &mut iced_wgpu::Renderer,
    capture: Capture,
    bounds: Rectangle,
    clip: Rectangle,
    opacity: f32,
) {
    draw_source(renderer, Source::Capture(capture), bounds, clip, opacity);
}

pub(super) fn draw_texture(
    renderer: &mut iced_wgpu::Renderer,
    texture: wgpu::TextureView,
    bounds: Rectangle,
    clip: Rectangle,
    opacity: f32,
) {
    draw_source(renderer, Source::Texture(texture), bounds, clip, opacity);
}

fn draw_source(
    renderer: &mut iced_wgpu::Renderer,
    source: Source,
    bounds: Rectangle,
    clip: Rectangle,
    opacity: f32,
) {
    if opacity <= 0. {
        return;
    }
    let Some(visible) = bounds.intersection(&clip) else {
        return;
    };
    let uv = [
        (visible.x - bounds.x) / bounds.width,
        (visible.y - bounds.y) / bounds.height,
        visible.width / bounds.width,
        visible.height / bounds.height,
    ];
    renderer.draw_primitive(
        visible,
        Blit {
            source,
            uv,
            opacity,
            group: OnceLock::new(),
        },
    );
}

pub(super) struct Pipeline {
    format: wgpu::TextureFormat,
    blitter: Blitter,
    offscreen: std::sync::Mutex<Option<iced_wgpu::Renderer>>,
}

/// The deviation of `blit.wgsl`'s weights, in sample steps.
const KERNEL: f32 = 1.64;

struct Blitter {
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
}

impl Blitter {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("blit.wgsl"));
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("MyGS retained surface"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            min_filter: wgpu::FilterMode::Linear,
            mag_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self { pipeline, sampler }
    }

    fn group(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        uv: [f32; 4],
        opacity: f32,
        sample_step: [f32; 2],
    ) -> wgpu::BindGroup {
        let values = [
            uv[0],
            uv[1],
            uv[2],
            uv[3],
            opacity,
            0.,
            sample_step[0],
            sample_step[1],
        ];
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("MyGS surface sampling parameters"),
            contents: values.map(f32::to_ne_bytes).as_flattened(),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("MyGS surface texture"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: buffer.as_entire_binding(),
                },
            ],
        })
    }
}

impl primitive::Pipeline for Pipeline {
    fn new(device: &wgpu::Device, _: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        Self {
            format,
            blitter: Blitter::new(device, format),
            offscreen: std::sync::Mutex::new(None),
        }
    }
}

impl primitive::Primitive for Blit {
    type Pipeline = Pipeline;

    fn prepare(
        &self,
        pipeline: &mut Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _: &Rectangle,
        _: &Viewport,
    ) {
        let texture = match &self.source {
            Source::Capture(capture) => capture.texture(pipeline, device, queue),
            Source::Texture(texture) => texture.clone(),
        };
        let _ = self.group.set(pipeline.blitter.group(
            device,
            &texture,
            self.uv,
            self.opacity,
            [0.; 2],
        ));
    }

    fn draw(&self, pipeline: &Pipeline, pass: &mut wgpu::RenderPass<'_>) -> bool {
        pass.set_pipeline(&pipeline.blitter.pipeline);
        pass.set_bind_group(0, self.group.get().expect("prepared surface"), &[]);
        pass.draw(0..3, 0..1);
        true
    }
}

impl Pipeline {
    pub(super) fn renderer(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> &mut iced_wgpu::Renderer {
        self.offscreen.get_mut().unwrap().get_or_insert_with(|| {
            let adapter = crate::graphics_policy::hardware_adapter()
                .expect("wgpu surface has a hardware adapter");
            let engine = iced_wgpu::Engine::new(
                &adapter,
                device.clone(),
                queue.clone(),
                self.format,
                None,
                Shell::headless(),
            );
            iced_wgpu::Renderer::new(engine, tokens::FONT, iced::Pixels(tokens::TYPE_16))
        })
    }

    pub(super) fn blur(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: &wgpu::TextureView,
        size: Size<u32>,
        sigma: f32,
    ) -> wgpu::TextureView {
        // The page is halved until a few pixels of blur are left, then blurred with samples no
        // further apart than a pixel. Samples far apart in the whole page show it nine times
        // over instead of blurring it. All this is paid once; later frames only composite it.
        let (mut sigma, mut size, mut input) = (sigma, size, source.clone());
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut pass = |input: &wgpu::TextureView, size: Size<u32>, step: [f32; 2]| {
            let output = self.surface(device, size);
            let group = self
                .blitter
                .group(device, input, [0., 0., 1., 1.], 1., step);
            let attachments = [Some(wgpu::RenderPassColorAttachment {
                view: &output,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })];
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &attachments,
                ..Default::default()
            });
            pass.set_pipeline(&self.blitter.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
            drop(pass);
            output
        };
        while sigma > 3.5 && size.width.min(size.height) > 8 {
            size = Size::new(size.width.div_ceil(2), size.height.div_ceil(2));
            input = pass(&input, size, [0.; 2]);
            sigma /= 2.;
        }
        // Blurs one after the other add their variances.
        let rounds = (sigma / KERNEL).powi(2).ceil().max(1.);
        let step = sigma / (KERNEL * rounds.sqrt());
        for _ in 0..rounds as u32 {
            input = pass(&input, size, [step / size.width as f32, 0.]);
            input = pass(&input, size, [0., step / size.height as f32]);
        }
        queue.submit(Some(encoder.finish()));
        input
    }

    pub(super) fn surface(&self, device: &wgpu::Device, size: Size<u32>) -> wgpu::TextureView {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("MyGS retained page"),
                size: wgpu::Extent3d {
                    width: size.width,
                    height: size.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
            .create_view(&wgpu::TextureViewDescriptor::default())
    }
}

/// Loads the pictures `images` before they are drawn. iced loads one of more than 2 MB, as a
/// cover is, beside the frame and leaves it out until then; a page that is drawn only once
/// would stay without it.
pub(super) fn ready<'a>(
    renderer: &iced_wgpu::Renderer,
    images: impl Iterator<Item = &'a Image>,
) -> Vec<iced::advanced::image::Allocation> {
    images
        .filter_map(|image| match image {
            Image::Raster { image, .. } => renderer.load_image(&image.handle).ok(),
            Image::Vector { .. } => None,
        })
        .collect()
}

pub(super) fn replay_image(renderer: &mut iced_wgpu::Renderer, image: &Image) {
    match image {
        Image::Raster {
            image,
            bounds,
            clip_bounds,
        } => renderer.draw_image(image.clone(), *bounds, *clip_bounds),
        Image::Vector {
            svg,
            bounds,
            clip_bounds,
        } => renderer.draw_svg(svg.clone(), *bounds, *clip_bounds),
    }
}

pub(super) fn replay_text(renderer: &mut iced_wgpu::Renderer, text: &Text) {
    use iced::advanced::{graphics::text::Renderer as _, text};
    match text {
        Text::Paragraph {
            paragraph,
            position,
            color,
            clip_bounds,
            transformation,
        } => {
            if let Some(paragraph) = paragraph.upgrade() {
                renderer.with_transformation(*transformation, |r| {
                    r.fill_paragraph(&paragraph, *position, *color, *clip_bounds);
                });
            }
        }
        Text::Editor {
            editor,
            position,
            color,
            clip_bounds,
            transformation,
        } => {
            if let Some(editor) = editor.upgrade() {
                renderer.with_transformation(*transformation, |r| {
                    r.fill_editor(&editor, *position, *color, *clip_bounds);
                });
            }
        }
        Text::Raw {
            raw,
            transformation,
        } => {
            renderer.with_transformation(*transformation, |r| r.fill_raw(raw.clone()));
        }
        Text::Cached {
            content,
            bounds,
            color,
            size,
            line_height,
            font,
            align_x,
            align_y,
            shaping,
            clip_bounds,
        } => {
            renderer.fill_text(
                text::Text {
                    content: content.clone(),
                    bounds: bounds.size(),
                    size: *size,
                    line_height: text::LineHeight::Absolute(*line_height),
                    font: *font,
                    align_x: *align_x,
                    align_y: *align_y,
                    shaping: *shaping,
                    wrapping: text::Wrapping::default(),
                },
                bounds.position(),
                *color,
                *clip_bounds,
            );
        }
    }
}

pub(crate) fn hardware(renderer: &Renderer) -> bool {
    matches!(renderer, Renderer::Primary(_))
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::futures::executor::block_on;

    fn read(device: &wgpu::Device, queue: &wgpu::Queue, of: &wgpu::TextureView) -> (Vec<u8>, u32) {
        let texture = of.texture();
        let row = (texture.width() * 4).next_multiple_of(256);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * texture.height()),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
        queue.submit(Some(encoder.finish()));
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = buffer.slice(..).get_mapped_range().to_vec();
        (bytes, row)
    }

    /// A cover is there the first time the page is drawn.
    #[test]
    #[ignore = "graphics card"]
    fn a_page_drawn_once_has_its_large_pictures() {
        let instance = wgpu::Instance::default();
        let adapter = block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) = block_on(adapter.request_device(&Default::default())).unwrap();
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let pipeline = <Pipeline as primitive::Pipeline>::new(&device, &queue, format);
        let bounds = Rectangle::with_size(iced::Size::new(200., 300.));
        let drawn = |loaded: bool| {
            let engine = iced_wgpu::Engine::new(
                &adapter,
                device.clone(),
                queue.clone(),
                format,
                None,
                Shell::headless(),
            );
            let size = iced::Pixels(tokens::TYPE_16);
            let mut renderer = iced_wgpu::Renderer::new(engine, tokens::FONT, size);
            let cover = image::RgbaImage::from_pixel(600, 900, image::Rgba([200, 30, 30, 255]));
            let handle = iced::advanced::image::Handle::from_rgba(600, 900, cover.into_raw());
            let images = [Image::Raster {
                image: iced::advanced::image::Image::new(handle),
                bounds,
                clip_bounds: bounds,
            }];
            let view = pipeline.surface(&device, Size::new(200, 300));
            let wanted = if loaded { &images[..] } else { &[] };
            let _pictures = ready(&renderer, wanted.iter());
            iced::advanced::Renderer::reset(&mut renderer, bounds);
            replay_image(&mut renderer, &images[0]);
            renderer.present(
                Some(iced::Color::BLACK),
                format,
                &view,
                &Viewport::with_physical_size(Size::new(200, 300), 1.),
            );
            let (bytes, row) = read(&device, &queue, &view);
            bytes[(150 * row + 400) as usize] > 100
        };
        assert!(!drawn(false), "iced draws it at once now: `ready` can go");
        assert!(drawn(true), "the cover is missing");
    }

    /// The card's blur is the exact one: no shifted copies, no steps.
    #[test]
    #[ignore = "graphics card"]
    fn the_page_is_blurred_as_by_the_software_renderer() {
        let instance = wgpu::Instance::default();
        let adapter = block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) = block_on(adapter.request_device(&Default::default())).unwrap();
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let pipeline = <Pipeline as primitive::Pipeline>::new(&device, &queue, format);
        // Covers on a dark page, with fine lines as text has.
        let page = image::RgbaImage::from_fn(1536, 960, |x, y| {
            let cover = x % 300 > 60 && y % 400 > 80;
            let ink = if !cover {
                20
            } else if (x / 3) % 4 == 0 {
                60
            } else {
                220
            };
            image::Rgba([ink, ink, 255 - ink, 255])
        });
        let size = Size::new(page.width(), page.height());
        let extent = wgpu::Extent3d {
            width: size.width,
            height: size.height,
            depth_or_array_layers: 1,
        };
        let source = device.create_texture_with_data(
            &queue,
            &wgpu::TextureDescriptor {
                label: None,
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            Default::default(),
            &page,
        );
        let sigma = size.width as f32 * tokens::FROST_BLUR;
        let view = source.create_view(&Default::default());
        let blurred = pipeline.blur(&device, &queue, &view, size, sigma);
        let (bytes, row) = read(&device, &queue, &blurred);
        let (width, height) = (blurred.texture().width(), blurred.texture().height());
        let exact = image::imageops::blur(&page, sigma);
        let mut worst = 0;
        // Away from the border, where the two treat what is outside differently.
        for y in height / 8..height * 7 / 8 {
            for x in width / 8..width * 7 / 8 {
                let ours = bytes[(y * row + x * 4) as usize];
                let at = |v: u32, small: u32, whole: u32| (v * 2 + 1) * whole / (small * 2);
                let theirs = exact.get_pixel(at(x, width, size.width), at(y, height, size.height));
                worst = worst.max(ours.abs_diff(theirs[0]));
            }
        }
        assert!(worst <= 6, "{worst} of 255 off the exact blur");
    }
}
