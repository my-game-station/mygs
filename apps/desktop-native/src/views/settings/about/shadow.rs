//! The brand SVG casts a shadow from its alpha, including the open corners.
//! Cache the soft mask at quarter scale. The sharp foreground remains the SVG.
use super::LOGO;
use crate::tokens;
use iced::advanced::{
    Layout, Widget,
    image::{Handle, Image, Renderer as _},
    layout, mouse, renderer,
    widget::Tree,
};
use iced::{Length, Rectangle, Size};
use std::sync::OnceLock;

const SCALE: f32 = 4.;
const SIGMA: f32 = tokens::SPACE_8 + tokens::SPACE_1;
const PAD: f32 = SIGMA * 3.;
const SIDE: f32 = LOGO + 2. * PAD;

fn mask() -> Option<Handle> {
    let icon = image::load_from_memory_with_format(
        include_bytes!("../../../../../../assets/brand/png/icon-color.png"),
        image::ImageFormat::Png,
    )
    .ok()?
    .into_rgba8();
    // The app icon has an opaque square under the mark. Only the transparent
    // version can cast the shadow in About.
    if icon.get_pixel(0, 0)[3] != 0 {
        return None;
    }
    let alpha = image::GrayImage::from_fn(icon.width(), icon.height(), |x, y| {
        image::Luma([icon.get_pixel(x, y)[3]])
    });
    let size = (LOGO / SCALE) as u32;
    let small = image::imageops::resize(&alpha, size, size, image::imageops::FilterType::Triangle);
    let side = (SIDE / SCALE) as u32;
    let pad = (PAD / SCALE) as i64;
    let mut layer = image::GrayImage::new(side, side);
    image::imageops::replace(&mut layer, &small, pad, pad);
    let blur = image::imageops::blur(&layer, SIGMA / SCALE);
    let [r, g, b, _] = tokens::DARK.accent.into_rgba8();
    let rgba = image::RgbaImage::from_fn(side, side, |x, y| {
        image::Rgba([r, g, b, blur.get_pixel(x, y)[0]])
    });
    Some(Handle::from_rgba(side, side, rgba.into_raw()))
}

pub(super) struct Shadow;
impl<M> Widget<M, iced::Theme, iced::Renderer> for Shadow {
    fn size(&self) -> Size<Length> {
        Size::new(LOGO.into(), LOGO.into())
    }
    fn layout(
        &mut self,
        _: &mut Tree,
        _: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::Node::new(limits.resolve(LOGO, LOGO, Size::ZERO))
    }
    fn draw(
        &self,
        _: &Tree,
        r: &mut iced::Renderer,
        _: &iced::Theme,
        _: &renderer::Style,
        l: Layout<'_>,
        _: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        static MASK: OnceLock<Option<Handle>> = OnceLock::new();
        if let Some(handle) = MASK.get_or_init(mask) {
            let b = l.bounds();
            let rect = Rectangle {
                x: b.x - PAD,
                y: b.y - PAD + tokens::SPACE_3,
                width: SIDE,
                height: SIDE,
            };
            r.draw_image(
                Image::new(handle.clone()).opacity(89_f32 / 255.),
                rect,
                *viewport,
            );
        }
    }
}

#[test]
fn the_shipped_icon_has_a_shadow_mask() {
    assert!(mask().is_some());
}
