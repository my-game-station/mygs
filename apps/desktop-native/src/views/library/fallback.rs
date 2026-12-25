//! The Library fallback has a radial ground, with the app mark and the
//! title above it. Cache only the ground, shared by all missing covers.
use super::*;
use iced::widget::{column, image, svg};
use std::sync::OnceLock;

fn shade(u: f32, v: f32, dimmed: bool) -> [u8; 4] {
    let start = tokens::FALLBACK_START.into_rgba8();
    let end = tokens::FALLBACK_END.into_rgba8();
    // CSS radial-gradient(ellipse at 60% 10%, ..., ... 75%).
    let distance = ((u - 0.6) / 0.6).hypot((v - 0.1) / 0.9) * std::f32::consts::FRAC_1_SQRT_2;
    let t = (distance / 0.75).min(1.);
    let mut rgba: [u8; 4] =
        std::array::from_fn(|i| (start[i] as f32 * (1. - t) + end[i] as f32 * t).round() as u8);
    if dimmed {
        let gray = 0.213 * rgba[0] as f32 + 0.715 * rgba[1] as f32 + 0.072 * rgba[2] as f32;
        // The tile's shade adds the brightness and contrast on top.
        for c in &mut rgba[..3] {
            *c = gray.round() as u8;
        }
    }
    rgba
}

pub(crate) fn ground(dimmed: bool) -> &'static Art {
    static NORMAL: OnceLock<Art> = OnceLock::new();
    static DIM: OnceLock<Art> = OnceLock::new();
    let slot = if dimmed { &DIM } else { &NORMAL };
    slot.get_or_init(|| {
        let (w, h) = (160, 240);
        let raster = ::image::RgbaImage::from_fn(w, h, |x, y| {
            ::image::Rgba(shade(
                (x as f32 + 0.5) / w as f32,
                (y as f32 + 0.5) / h as f32,
                dimmed,
            ))
        });
        Art::Image(image::Handle::from_rgba(w, h, raster.into_raw()))
    })
}
pub(crate) fn caption<'a>(name: String, width: f32, dimmed: bool) -> Element<'a, Message> {
    let mark = svg(ui::cover::source_logo("mygs"))
        .width(tokens::AVATAR)
        .height(tokens::AVATAR)
        .opacity(if dimmed { 0.35_f32 } else { 0.7 });
    let label = text(name)
        .size(tokens::TYPE_20)
        .font(tokens::face(850))
        .color(tokens::FALLBACK_FG.scale_alpha(if dimmed { 0.5 } else { 1. }))
        .line_height(iced::widget::text::LineHeight::Relative(1.15))
        .center();
    container(
        column![mark, label]
            .spacing(tokens::FALLBACK_GAP)
            .align_x(iced::Alignment::Center),
    )
    .padding(tokens::SPACE_6)
    .center_x(width)
    .center_y(width / tokens::TILE_ASPECT)
    .clip(true)
    .into()
}
#[test]
fn radial_ground_keeps_both_stops_and_dims_only_the_uninstalled_variant() {
    assert_eq!(shade(0.6, 0.1, false), tokens::FALLBACK_START.into_rgba8());
    assert_eq!(shade(0., 1., false), tokens::FALLBACK_END.into_rgba8());
    let [r, _, b, a] = shade(0.6, 0.1, true);
    assert!(r.abs_diff(b) < 4);
    assert_eq!(a, 255);
    assert!(std::ptr::eq(ground(false), ground(false)));
    assert!(!std::ptr::eq(ground(true), ground(false)));
}
