//! What a lifted cover or card lies on: the launcher's soft halo, the deep shadow over its lower
//! half, and a faint sheen on top (`assets/theme.json`). Halo and shadow are one small
//! blurred picture each for a size, made at the first lift and kept, so that no frame blurs
//! anything and nothing is drawn at rest.
use crate::tokens;
use iced::advanced::Renderer as _;
use iced::advanced::image::{Handle, Image, Renderer as _};
use iced::advanced::renderer::Quad;
use iced::{Border, Color, Rectangle, Renderer, Size, gradient};
use std::{cell::RefCell, collections::VecDeque};

/// A picture is this much smaller than what it is drawn as: a soft blur loses nothing.
const STEP: f32 = 4.;
/// Pictures kept, two for a size.
const KEPT: usize = 12;

type Key = [u32; 4];
thread_local! { static MADE: RefCell<VecDeque<(Key, Handle)>> = const { RefCell::new(VecDeque::new()) }; }

/// A blurred box of `size`, and how large it is drawn.
fn soft(size: Size, radius: f32, blur: f32, ink: Color) -> (Handle, Size) {
    let [w, h] = [size.width, size.height].map(|v| (v / STEP).round().max(1.));
    // Android's blur of r is a Gaussian of 0.577 r.
    let sigma = blur * 0.57735 / STEP;
    let pad = (3. * sigma).ceil();
    let drawn = Size::new(
        (w + 2. * pad) * size.width / w,
        (h + 2. * pad) * size.height / h,
    );
    let key = [size.width, size.height, radius, blur].map(f32::to_bits);
    let known = MADE.with_borrow(|made| made.iter().find(|(k, _)| *k == key).map(|m| m.1.clone()));
    if let Some(handle) = known {
        return (handle, drawn);
    }
    let radius = radius / STEP;
    let shape = image::GrayImage::from_fn((w + 2. * pad) as u32, (h + 2. * pad) as u32, |x, y| {
        let off = |at: u32, half: f32| (at as f32 + 0.5 - pad - half).abs() - half + radius;
        let (x, y) = (off(x, w / 2.), off(y, h / 2.));
        let far = x.max(0.).hypot(y.max(0.)) + x.max(y).min(0.) - radius;
        image::Luma([((0.5 - far).clamp(0., 1.) * 255.) as u8])
    });
    let shape = image::imageops::blur(&shape, sigma);
    let [r, g, b, _] = ink.into_rgba8();
    let pixels = shape
        .pixels()
        .flat_map(|a| [r, g, b, a.0[0]])
        .collect::<Vec<_>>();
    let handle = Handle::from_rgba(shape.width(), shape.height(), pixels);
    MADE.with_borrow_mut(|made| {
        made.push_back((key, handle.clone()));
        if made.len() > KEPT {
            made.pop_front();
        }
    });
    (handle, drawn)
}

/// Halo and shadow of the box `b`, lifted so far (0 to 1). They go into the layer that is being
/// drawn, so in a grid they lie under every cover, on both sides alike.
pub fn under(renderer: &mut Renderer, b: Rectangle, radius: f32, t: f32, clip: Rectangle) {
    let mut lay = |blur, ink: Color, [across, down]: [f32; 2], drop: f32, alpha: f32| {
        let (handle, drawn) = soft(b.size(), radius, blur, ink);
        let size = Size::new(drawn.width * across, drawn.height * down);
        let mut at = b.center();
        at.y += drop;
        let bounds = Rectangle::new(at - iced::Vector::new(size.width, size.height) * 0.5, size);
        renderer.draw_image(Image::new(handle).opacity(alpha), bounds, clip);
    };
    let grown = 1. + (tokens::LIFT_GLOW_SCALE - 1.) * t;
    let alpha = tokens::LIFT_GLOW_ALPHA * t * t;
    lay(
        tokens::LIFT_GLOW_BLUR,
        tokens::LIFT_GLOW,
        [grown; 2],
        0.,
        alpha,
    );
    let spread = [tokens::LIFT_SHADOW_WIDTH, tokens::LIFT_SHADOW_HEIGHT];
    let spread = spread.map(|[rest, full]| rest + (full - rest) * t);
    let (drop, alpha) = (tokens::LIFT_SHADOW_DROP * t, tokens::LIFT_SHADOW_ALPHA * t);
    lay(tokens::LIFT_SHADOW_BLUR, Color::BLACK, spread, drop, alpha);
}

/// The light on its upper part.
pub fn sheen(renderer: &mut Renderer, b: Rectangle, radius: f32, t: f32) {
    let light = Color::WHITE.scale_alpha(tokens::LIFT_SHEEN_ALPHA * t);
    let fill = gradient::Linear::new(iced::Degrees(180.))
        .add_stop(0., light)
        .add_stop(tokens::LIFT_SHEEN_END, Color::TRANSPARENT);
    let quad = Quad {
        bounds: b,
        border: Border::default().rounded(radius),
        ..Default::default()
    };
    renderer.with_layer(b, |renderer| renderer.fill_quad(quad, fill));
}

#[test]
fn each_size_is_blurred_once() {
    let id = |width| {
        let size = Size::new(width, 300.);
        soft(size, 8., tokens::LIFT_SHADOW_BLUR, Color::BLACK)
            .0
            .id()
    };
    let first = id(200.);
    assert_eq!(first, id(200.));
    assert_ne!(first, id(240.));
    assert_eq!(MADE.with_borrow(VecDeque::len), 2);
}

#[cfg(test)]
#[test]
fn a_lifted_card_has_light_beside_it_and_a_shadow_under_it() {
    use super::motion::{Effect, animate};
    use iced::widget::{Space, container};
    let shot = |lit| {
        let card = container(Space::new().width(200.).height(100.))
            .style(|_| container::background(Color::BLACK));
        let card = animate(card, Effect::Card, lit, false, Color::TRANSPARENT);
        let page: iced::Element<'_, ()> = container(card)
            .center(iced::Length::Fill)
            .style(|_| container::background(tokens::DARK.raised))
            .into();
        let mut stage = crate::test_support::Stage::new(Size::new(600., 400.));
        let shot = stage.shot(page, 0., None).0;
        let light = |x, y| {
            shot.get_pixel(x, y).0.map(u32::from)[..3]
                .iter()
                .sum::<u32>()
        };
        [light(410, 200), light(300, 280), light(20, 20)]
    };
    let ([beside, below, far], [_, _, rest]) = (shot(true), shot(false));
    assert!(beside > far && below < far, "{beside} {below} {far}");
    assert_eq!(shot(false), [rest; 3], "nothing is drawn at rest");
}
