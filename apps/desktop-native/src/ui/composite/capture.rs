//! Retain draw commands until a departing widget is actually drawn as a
//! texture. Keep shaped text alive when iced replaces the old widget tree.
use super::{gpu, new_buffer, recycle_buffer, size, straighten};
use iced::advanced::{
    graphics::text::{Editor, Paragraph, Text, cosmic_text},
    image::{Handle, Image, Renderer as _},
    renderer::Headless,
};
use iced::wgpu;
use iced::{Color, Rectangle, Renderer, Transformation};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{Arc, Mutex},
};

thread_local! {
    static NESTED: RefCell<Option<HashMap<iced::advanced::image::Id, Child>>> = const { RefCell::new(None) };
}

type GpuDraw = Arc<dyn Fn(&mut iced_wgpu::Renderer, Rectangle, Rectangle) + Send + Sync>;

enum Child {
    Capture(Capture),
    Primitive(GpuDraw),
}

fn record_child(child: Child) -> Option<Handle> {
    NESTED.with_borrow_mut(|capture| {
        capture.as_mut().map(|children| {
            let placeholder = Handle::from_rgba(1, 1, vec![0; 4]);
            children.insert(placeholder.id(), child);
            placeholder
        })
    })
}

pub(crate) fn can_draw_gpu(renderer: &Renderer) -> bool {
    matches!(renderer, Renderer::Primary(_)) || NESTED.with_borrow(Option::is_some)
}

pub(crate) fn draw_gpu_or_record(
    renderer: &mut Renderer,
    bounds: Rectangle,
    clip: Rectangle,
    draw: impl Fn(&mut iced_wgpu::Renderer, Rectangle, Rectangle) + Send + Sync + 'static,
) -> bool {
    match renderer {
        Renderer::Primary(renderer) => draw(renderer, bounds, clip),
        Renderer::Secondary(_) => {
            let Some(handle) = record_child(Child::Primitive(Arc::new(draw))) else {
                return false;
            };
            renderer.draw_image(Image::new(handle), bounds, clip);
        }
    }
    true
}

#[derive(Default)]
struct TextBuffers {
    paragraphs: Vec<Paragraph>,
    editors: Vec<Editor>,
    raw: Vec<Arc<cosmic_text::Buffer>>,
}

#[derive(Clone)]
pub(crate) struct Capture(Arc<Mutex<Paint>>);

struct Paint {
    buffer: Option<Box<Renderer>>,
    layers: Vec<iced_tiny_skia::Layer>,
    bounds: Rectangle,
    _text: TextBuffers,
    image: Option<Handle>,
    children: HashMap<iced::advanced::image::Id, Child>,
    texture: Option<wgpu::TextureView>,
    frost: Option<(Color, f32)>,
}

impl Paint {
    fn layers(&mut self) -> &[iced_tiny_skia::Layer] {
        match self.buffer.as_deref_mut() {
            Some(Renderer::Secondary(renderer)) => renderer.layers(),
            _ => &self.layers,
        }
    }
}

impl Drop for Paint {
    fn drop(&mut self) {
        if let Some(buffer) = self.buffer.take() {
            recycle_buffer(buffer);
        }
    }
}

impl Capture {
    pub fn from_image(image: Handle) -> Self {
        Self(Arc::new(Mutex::new(Paint {
            buffer: None,
            layers: Vec::new(),
            bounds: Rectangle::default(),
            _text: TextBuffers::default(),
            image: Some(image),
            children: HashMap::new(),
            texture: None,
            frost: None,
        })))
    }

    pub fn with_frost(self, frost: Option<(Color, f32)>) -> Self {
        self.0.lock().unwrap().frost = frost;
        self
    }

    pub fn record(bounds: Rectangle, draw: impl FnOnce(&mut Renderer)) -> Option<Self> {
        Self::record_reusing(bounds, None, false, draw)
    }

    pub fn record_reusing(
        bounds: Rectangle,
        previous: Option<&Self>,
        hardware: bool,
        draw: impl FnOnce(&mut Renderer),
    ) -> Option<Self> {
        use iced::advanced::Renderer as _;
        size(bounds, 1.)?;
        let mut buffer = new_buffer();
        let parent = NESTED.replace(hardware.then(HashMap::new));
        buffer.with_transformation(Transformation::translate(-bounds.x, -bounds.y), draw);
        let children = NESTED.replace(parent).unwrap_or_default();
        let Renderer::Secondary(renderer) = &mut *buffer else {
            unreachable!("software capture buffer");
        };
        let layers = renderer.layers();
        if let Some(previous) = previous {
            let mut old = previous.0.lock().unwrap();
            if old.bounds == bounds
                && (old.image.is_some() || old.texture.is_some())
                && layers.len() == old.layers().len()
                && layers.iter().zip(old.layers()).all(|(a, b)| {
                    a.bounds == b.bounds
                        && a.quads == b.quads
                        && a.images == b.images
                        && a.primitives.is_empty()
                        && b.primitives.is_empty()
                        && a.text.len() == b.text.len()
                        && a.text.iter().zip(&b.text).all(|(a, b)| {
                            a.transformation() == b.transformation()
                                && a.clip_bounds() == b.clip_bounds()
                                && a.as_slice().len() == b.as_slice().len()
                                && a.as_slice()
                                    .iter()
                                    .zip(b.as_slice())
                                    .all(|(a, b)| same_text(a, b))
                        })
                })
            {
                recycle_buffer(buffer);
                return Some(previous.clone());
            }
        }
        let mut text = TextBuffers::default();
        for item in layers.iter().flat_map(|layer| &layer.text) {
            for item in item.as_slice() {
                match item {
                    Text::Paragraph { paragraph, .. } => {
                        text.paragraphs.extend(paragraph.upgrade())
                    }
                    Text::Editor { editor, .. } => text.editors.extend(editor.upgrade()),
                    Text::Raw { raw, .. } => text.raw.extend(raw.buffer.upgrade()),
                    Text::Cached { .. } => {}
                }
            }
        }
        let (buffer, layers) = if hardware {
            // Retain the commands, and return the measuring renderer to the
            // pool immediately. Its SVG and image caches are shared by the
            // next capture instead of being copied into every outgoing page.
            let layers = layers.to_vec();
            recycle_buffer(buffer);
            (None, layers)
        } else {
            (Some(buffer), Vec::new())
        };
        Some(Self(Arc::new(Mutex::new(Paint {
            buffer,
            layers,
            bounds,
            _text: text,
            image: None,
            children,
            texture: None,
            frost: None,
        }))))
    }

    pub fn draw(&self, renderer: &mut Renderer, bounds: Rectangle, clip: Rectangle, opacity: f32) {
        if opacity <= 0. {
            return;
        }
        match renderer {
            Renderer::Primary(renderer) => gpu::draw(renderer, self.clone(), bounds, clip, opacity),
            Renderer::Secondary(_) => {
                let nested = record_child(Child::Capture(self.clone()));
                renderer.draw_image(
                    Image::new(nested.unwrap_or_else(|| self.handle())).opacity(opacity),
                    bounds,
                    clip,
                );
            }
        }
    }

    pub(super) fn texture(
        &self,
        pipeline: &mut gpu::Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> wgpu::TextureView {
        use iced::advanced::{Renderer as _, graphics::Viewport};
        let mut paint = self.0.lock().unwrap();
        if let Some(view) = &paint.texture {
            return view.clone();
        }
        let size = size(paint.bounds, 1.).expect("recorded size");
        let children = std::mem::take(&mut paint.children);
        let textures: HashMap<_, _> = children
            .iter()
            .filter_map(|(id, child)| {
                let Child::Capture(capture) = child else {
                    return None;
                };
                Some((*id, capture.texture(pipeline, device, queue)))
            })
            .collect();
        let view = pipeline.surface(device, size);
        let clip = Rectangle::with_size(iced::Size::new(size.width as f32, size.height as f32));
        let renderer = pipeline.renderer(device, queue);
        // Held until the page is drawn.
        let _pictures = gpu::ready(
            renderer,
            paint.layers().iter().flat_map(|layer| &layer.images),
        );
        renderer.reset(clip);
        for layer in paint.layers() {
            let Some(layer_clip) = layer.bounds.intersection(&clip) else {
                continue;
            };
            renderer.with_layer(layer_clip, |r| {
                for (quad, background) in &layer.quads {
                    r.fill_quad(*quad, *background);
                }
                for image in &layer.images {
                    if let gpu::Image::Raster {
                        image,
                        bounds,
                        clip_bounds,
                    } = image
                        && let Some(child) = children.get(&image.handle.id())
                    {
                        if let Some(clip) = clip_bounds.intersection(&layer_clip) {
                            r.with_layer(clip, |r| match child {
                                Child::Capture(_) => gpu::draw_texture(
                                    r,
                                    textures[&image.handle.id()].clone(),
                                    *bounds,
                                    clip,
                                    image.opacity,
                                ),
                                Child::Primitive(draw) => draw(r, *bounds, clip),
                            });
                        }
                    } else {
                        gpu::replay_image(r, image);
                    }
                }
                for group in &layer.text {
                    r.with_transformation(group.transformation(), |r| {
                        for text in group.as_slice() {
                            gpu::replay_text(r, text);
                        }
                    });
                }
            });
        }
        renderer.present(
            Some(paint.frost.map_or(Color::TRANSPARENT, |(color, _)| color)),
            view.texture().format(),
            &view,
            &Viewport::with_physical_size(size, 1.),
        );
        let view = paint.frost.map_or_else(
            || view.clone(),
            // Its pixels, not the page's points.
            |(_, sigma)| {
                let sigma = sigma * size.width as f32 / paint.bounds.width.max(1.);
                pipeline.blur(device, queue, &view, size, sigma)
            },
        );
        paint.children = children;
        paint.texture = Some(view.clone());
        view
    }

    pub fn handle(&self) -> Handle {
        let mut paint = self.0.lock().unwrap();
        if let Some(image) = &paint.image {
            return image.clone();
        }
        let size = size(paint.bounds, 1.).expect("recorded size");
        let mut bytes = paint
            .buffer
            .as_mut()
            .unwrap()
            .screenshot(size, 1., Color::TRANSPARENT);
        straighten(&mut bytes);
        let handle = Handle::from_rgba(size.width, size.height, bytes);
        paint.image = Some(handle.clone());
        handle
    }
}

// iced's paragraph equality compares geometry and styles. The shaped buffer
// identity also has to match, since different text can occupy the same box.
fn same_text(a: &Text, b: &Text) -> bool {
    if a != b {
        return false;
    }
    match (a, b) {
        (Text::Paragraph { paragraph: a, .. }, Text::Paragraph { paragraph: b, .. }) => a
            .upgrade()
            .zip(b.upgrade())
            .is_some_and(|(a, b)| std::ptr::eq(a.buffer(), b.buffer())),
        (Text::Editor { editor: a, .. }, Text::Editor { editor: b, .. }) => a
            .upgrade()
            .zip(b.upgrade())
            .is_some_and(|(a, b)| std::ptr::eq(a.buffer(), b.buffer())),
        (Text::Cached { .. }, Text::Cached { .. }) => true,
        _ => false,
    }
}

#[test]
fn retained_text_uses_original_shaped_buffer() {
    use crate::tokens;
    use iced::advanced::text::{Paragraph as _, Renderer as _};
    use iced::{Point, Size, widget::text};
    let size = Size::new(100., 40.);
    let bounds = Rectangle::with_size(size);
    let paragraph: Paragraph = Paragraph::with_text(iced::advanced::Text {
        content: "Leaving",
        bounds: size,
        size: iced::Pixels(tokens::TYPE_16),
        line_height: text::LineHeight::default(),
        font: tokens::FONT,
        align_x: text::Alignment::Default,
        align_y: iced::alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: text::Wrapping::Word,
    });
    let capture = Capture::record(bounds, |r| {
        r.fill_paragraph(&paragraph, Point::ORIGIN, Color::WHITE, bounds)
    })
    .unwrap();
    drop(paragraph);
    let handle = capture.handle();
    let id = handle.id();
    let Handle::Rgba { pixels, .. } = handle else {
        panic!("expected pixels")
    };
    assert!(pixels.iter().any(|&byte| byte != 0));
    assert_eq!(capture.handle().id(), id);
}
