//! Compact, widget-local surfaces for the two operations iced has no group
//! primitive for: backdrop blur and opacity of a subtree. Never reads the
//! desktop or the swapchain. All pixels come from the supplied widget tree.
use crate::tokens;
use iced::advanced::{
    Renderer as _,
    image::{Handle, Image, Renderer as _},
    renderer::Headless,
};
use iced::futures::FutureExt;
use iced::{Color, Rectangle, Renderer, Size, Vector};
use std::cell::RefCell;

mod capture;
mod gpu;
pub(crate) use capture::{Capture, can_draw_gpu, draw_gpu_or_record};
pub(crate) use gpu::hardware;

thread_local! {
    // Move the renderer between the pool and retained paint without reallocating it.
    #[allow(clippy::vec_box)]
    static BUFFERS: RefCell<Vec<Box<Renderer>>> = const { RefCell::new(Vec::new()) };
}

fn new_buffer() -> Box<Renderer> {
    BUFFERS.with_borrow_mut(Vec::pop).unwrap_or_else(|| {
        Box::new(
            Renderer::new(
                tokens::FONT,
                iced::Pixels(tokens::TYPE_16),
                Some("tiny-skia"),
            )
            .now_or_never()
            .flatten()
            .expect("tiny-skia is available"),
        )
    })
}

fn recycle_buffer(mut buffer: Box<Renderer>) {
    buffer.reset(Rectangle::INFINITE);
    let _ = BUFFERS.try_with(|buffers| {
        let mut buffers = buffers.borrow_mut();
        if buffers.len() < 4 {
            buffers.push(buffer);
        }
    });
}

fn size(bounds: Rectangle, scale: f32) -> Option<Size<u32>> {
    let size = Size::new(
        (bounds.width * scale).ceil() as u32,
        (bounds.height * scale).ceil() as u32,
    );
    (size.width != 0
        && size.height != 0
        && u64::from(size.width) * u64::from(size.height) <= 8_388_608)
        .then_some(size)
}

#[derive(Default)]
pub struct Surface(
    RefCell<Option<(Rectangle, Handle)>>,
    RefCell<Option<(Rectangle, Capture)>>,
);
impl Surface {
    /// Retain an owned, transparent copy beyond the current widget tree.
    pub(crate) fn snapshot(bounds: Rectangle, draw: impl FnOnce(&mut Renderer)) -> Option<Handle> {
        let surface = Self::default();
        surface.prepare(bounds, None, 0., draw);
        surface.0.into_inner().map(|(_, handle)| handle)
    }

    pub fn clear(&self) {
        self.0.replace(None);
        self.1.replace(None);
    }

    pub fn prepare_for(
        &self,
        renderer: &Renderer,
        bounds: Rectangle,
        frost: Option<Color>,
        blur: f32,
        draw: impl FnOnce(&mut Renderer),
    ) -> bool {
        if !can_draw_gpu(renderer) {
            return self.prepare(bounds, frost, blur, draw);
        }
        let mut cache = self.1.borrow_mut();
        if cache.as_ref().is_none_or(|(b, _)| *b != bounds) {
            *cache = Capture::record_reusing(bounds, None, true, draw)
                .map(|capture| (bounds, capture.with_frost(frost.map(|color| (color, blur)))));
        }
        cache.is_some()
    }

    pub fn paint(
        &self,
        renderer: &mut Renderer,
        bounds: Rectangle,
        opacity: f32,
        frost: Option<Color>,
        draw: impl FnOnce(&mut Renderer),
    ) -> bool {
        if opacity <= 0. {
            return true;
        }
        if !self.prepare_for(
            renderer,
            bounds,
            frost,
            bounds.width * tokens::FROST_BLUR,
            draw,
        ) {
            return false;
        }
        self.draw_cached(renderer, bounds, bounds, opacity);
        true
    }

    pub fn draw_cached(
        &self,
        renderer: &mut Renderer,
        bounds: Rectangle,
        clip: Rectangle,
        opacity: f32,
    ) {
        if let Some((_, capture)) = self.1.borrow().as_ref() {
            capture.draw(renderer, bounds, clip, opacity);
        } else if let Some((_, handle)) = self.0.borrow().as_ref() {
            renderer.draw_image(Image::new(handle.clone()).opacity(opacity), bounds, clip);
        }
    }

    /// One downsampled page, kept until it is cleared or its bounds change.
    pub fn prepare(
        &self,
        bounds: Rectangle,
        frost: Option<Color>,
        blur: f32,
        draw: impl FnOnce(&mut Renderer),
    ) -> bool {
        let mut cache = self.0.borrow_mut();
        if !cache.as_ref().is_some_and(|(b, _)| *b == bounds) {
            let scale = if frost.is_some() { 0.25 } else { 1. };
            let Some(size) = size(bounds, scale) else {
                return false;
            };
            let mut buffer = new_buffer();
            // Apply downsampling to the content. tiny-skia applies viewport
            // scale to damage as well, which would clear only part of the surface.
            buffer.with_transformation(iced::Transformation::scale(scale), |r| {
                r.with_translation(Vector::new(-bounds.x, -bounds.y), draw)
            });
            let mut bytes = buffer.screenshot(size, 1., frost.unwrap_or(Color::TRANSPARENT));
            recycle_buffer(buffer);
            if frost.is_some() {
                let Some(pixels) = image::RgbaImage::from_raw(size.width, size.height, bytes)
                else {
                    return false;
                };
                bytes = image::imageops::blur(&pixels, blur * scale).into_raw();
            } else {
                // Headless tiny-skia returns premultiplied RGBA. Image handles
                // expect straight alpha and premultiply on upload.
                straighten(&mut bytes);
            }
            let handle = Handle::from_rgba(size.width, size.height, bytes);
            *cache = Some((bounds, handle));
        }
        true
    }
}
fn straighten(bytes: &mut [u8]) {
    for pixel in bytes.as_chunks_mut::<4>().0 {
        let a = u32::from(pixel[3]);
        if a > 0 && a < 255 {
            for c in &mut pixel[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}
#[test]
fn group_alpha_is_applied_once() {
    let mut data = [0, 0, 0, 0, 32, 64, 128, 128, 12, 20, 28, 255];
    straighten(&mut data);
    assert_eq!(data, [0, 0, 0, 0, 64, 128, 255, 128, 12, 20, 28, 255]);
}

#[test]
fn a_frosted_surface_is_kept_until_closed_or_resized() {
    let surface = Surface::default();
    let prepare = |width, draw| {
        surface.prepare(
            Rectangle {
                width,
                height: 80.,
                ..Default::default()
            },
            Some(tokens::DARK.bg),
            tokens::SPACE_3,
            draw,
        )
    };
    fn draw(_: &mut Renderer) {}
    fn redundant(_: &mut Renderer) {
        panic!("redrew an unchanged underlay")
    }
    assert!(prepare(100., draw as fn(&mut Renderer)));
    assert!(prepare(100., redundant));
    let id = || surface.0.borrow().as_ref().unwrap().1.id();
    let first = id();
    assert!(prepare(120., draw));
    assert_ne!(first, id());
    surface.clear();
    assert!(surface.0.borrow().is_none());
}
