use super::{Cover, Frame, pixels};
use crate::{tokens, ui::composite::draw_gpu_or_record};
use iced::{Color, Rectangle, Renderer, wgpu};
use iced_wgpu::primitive::{self, Renderer as _};
use std::sync::{Arc, OnceLock};
use wgpu::util::DeviceExt as _;

const IMAGE_LIMIT: usize = 128;

pub(in crate::ui::motion::depth) struct Images {
    layers: Vec<(Arc<image::RgbaImage>, f32, bool)>,
    texture: OnceLock<wgpu::TextureView>,
}
impl Images {
    pub fn new(from: &Cover, to: &Cover) -> Self {
        let mut layers = vec![(from.source.clone(), 1., false)];
        for (side, cover) in [from, to].into_iter().enumerate() {
            layers.extend(
                cover
                    .tags
                    .iter()
                    .filter_map(|(h, alpha)| Some((Arc::new(pixels(h)?), *alpha, side == 1))),
            );
        }
        Self {
            layers,
            texture: OnceLock::new(),
        }
    }

    fn upload(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
        let extent = wgpu::Extent3d {
            width: self
                .layers
                .iter()
                .map(|(pixels, ..)| pixels.width())
                .max()
                .unwrap(),
            height: self
                .layers
                .iter()
                .map(|(pixels, ..)| pixels.height())
                .max()
                .unwrap(),
            depth_or_array_layers: self.layers.len() as u32,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("MyGS cover artwork and decorations"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        for (z, (pixels, ..)) in self.layers.iter().enumerate() {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: z as u32,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                pixels.as_raw(),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pixels.width() * 4),
                    rows_per_image: Some(pixels.height()),
                },
                wgpu::Extent3d {
                    width: pixels.width(),
                    height: pixels.height(),
                    depth_or_array_layers: 1,
                },
            );
        }
        texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        })
    }
}

pub(super) fn draw(
    renderer: &mut Renderer,
    [from, to]: [&Cover; 2],
    f: Frame,
    p: f32,
    (dest, clip): (Rectangle, Rectangle),
    border: Color,
    images: &Arc<Images>,
) -> bool {
    if images.layers.len() > IMAGE_LIMIT {
        return false;
    }
    let color = |c: Color| [c.r, c.g, c.b, c.a];
    let colors = |cover: &Cover| {
        let (start, end) = cover
            .ground
            .unwrap_or((Color::TRANSPARENT, Color::TRANSPARENT));
        [color(start), color(end)]
    };
    let [a, b] = colors(from);
    let [c, d] = colors(to);
    let (sin, cos) = f.angle.sin_cos();
    let center = f.bounds.center();
    let values = [
        [0.; 4], // The clipped viewport is set below.
        [
            center.x - dest.x,
            center.y - dest.y,
            f.bounds.width,
            f.bounds.height,
        ],
        [
            sin,
            cos,
            tokens::art_corner(f.bounds.width, f.bounds.height),
            f.shadow,
        ],
        [f.image.x, f.image.y, f.image.width, f.image.height],
        [f.edge, f.dim, p, images.layers.len() as f32],
        border.into_rgba8().map(|v| f32::from(v) / 255.),
        a,
        b,
        c,
        d,
    ];
    let images = images.clone();
    draw_gpu_or_record(renderer, dest, clip, move |renderer, dest, clip| {
        let Some(visible) = dest.intersection(&clip) else {
            return;
        };
        let mut values = values;
        values[0] = [
            visible.x - dest.x,
            visible.y - dest.y,
            visible.width,
            visible.height,
        ];
        renderer.draw_primitive(
            visible,
            Flight {
                values,
                images: images.clone(),
                group: OnceLock::new(),
            },
        );
    })
}

struct Flight {
    values: [[f32; 4]; 10],
    images: Arc<Images>,
    group: OnceLock<wgpu::BindGroup>,
}
impl std::fmt::Debug for Flight {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoverFlight").finish_non_exhaustive()
    }
}

pub(super) struct Pipeline(wgpu::RenderPipeline);
impl primitive::Pipeline for Pipeline {
    fn new(device: &wgpu::Device, _: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("cover.wgsl"));
        Self(
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("MyGS cover flight"),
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
            }),
        )
    }
}

impl primitive::Primitive for Flight {
    type Pipeline = Pipeline;
    fn prepare(
        &self,
        pipeline: &mut Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _: &Rectangle,
        _: &iced::advanced::graphics::Viewport,
    ) {
        let texture = self
            .images
            .texture
            .get_or_init(|| self.images.upload(device, queue));
        let mut values = [[0f32; 4]; 10 + IMAGE_LIMIT];
        values[..10].copy_from_slice(&self.values);
        let p = self.values[4][2];
        for (value, (pixels, alpha, entering)) in values[10..].iter_mut().zip(&self.images.layers) {
            *value = [
                pixels.width() as f32,
                pixels.height() as f32,
                alpha * if *entering { p } else { 1. - p },
                0.,
            ];
        }
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("MyGS cover pose"),
            contents: &values
                .as_flattened()
                .iter()
                .flat_map(|v| v.to_ne_bytes())
                .collect::<Vec<_>>(),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let _ = self
            .group
            .set(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("MyGS cover textures"),
                layout: &pipeline.0.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(texture),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: buffer.as_entire_binding(),
                    },
                ],
            }));
    }

    fn draw(&self, pipeline: &Pipeline, pass: &mut wgpu::RenderPass<'_>) -> bool {
        pass.set_pipeline(&pipeline.0);
        pass.set_bind_group(0, self.group.get().expect("prepared cover"), &[]);
        pass.draw(0..3, 0..1);
        true
    }
}
