//! The launcher's fixed background under every page: five soft colour fields and a fine grain
//! (`assets/theme.json`). It is drawn once and stretched to the window, so that a resize
//! costs nothing.
use crate::{tokens, ui};
use iced::gradient::Linear;
use iced::widget::{Space, container, image, stack};
use iced::{Color, ContentFit, Degrees, Element, Length};
use std::sync::OnceLock;
use ui::motion;

const WIDTH: usize = 1920;
const HEIGHT: usize = 1080;
/// The fields are worked out for every fourth pixel; they have no detail to lose.
const STEP: usize = 4;

/// The one picture. Until it is drawn the window's own flat ground shows.
static PICTURE: OnceLock<image::Handle> = OnceLock::new();

/// Draws the picture, which takes too long for a frame: `App::boot` has a worker do it.
pub fn prepare() {
    PICTURE.get_or_init(|| image::Handle::from_rgba(WIDTH as u32, HEIGHT as u32, pixels()));
}

pub fn picture() -> Option<&'static image::Handle> {
    PICTURE.get()
}

fn channels(c: Color) -> [f32; 3] {
    [c.r, c.g, c.b].map(|v| v * 255.)
}

/// The fields' colour at a point, in parts of the width and the height.
fn fields(x: f32, y: f32) -> [f32; 3] {
    let mut out = channels(tokens::GROUND);
    for ([at_x, at_y, reach, strength], color) in tokens::GROUND_FIELDS {
        let down = (y - at_y) * HEIGHT as f32 / WIDTH as f32;
        let far = (x - at_x).hypot(down) / reach * (tokens::GROUND_FALLOFF.len() - 1) as f32;
        let i = far as usize;
        let Some([near, next]) = tokens::GROUND_FALLOFF.get(i..i + 2) else {
            continue;
        };
        let alpha = strength * (near + (next - near) * far.fract());
        for (v, ink) in out.iter_mut().zip(channels(color)) {
            *v += (ink - *v) * alpha;
        }
    }
    out
}

/// White and black dots, each with a small alpha of its own: enough to break the bands that
/// eight bits leave in a dark gradient, too fine to be seen.
fn grain() -> Vec<(f32, f32)> {
    let mut seed = 7_u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        seed >> 16
    };
    (0..tokens::GRAIN_SIZE * tokens::GRAIN_SIZE)
        .map(|_| {
            let alpha = next() % (tokens::GRAIN_ALPHA + 1);
            (if next() % 2 == 0 { 255. } else { 0. }, alpha as f32 / 255.)
        })
        .collect()
}

fn pixels() -> Vec<u8> {
    let across = WIDTH / STEP + 2;
    let coarse: Vec<_> = (0..HEIGHT / STEP + 2)
        .flat_map(|y| (0..across).map(move |x| (x, y)))
        .map(|(x, y)| {
            let part = |v: usize, all: usize| (v * STEP) as f32 / all as f32;
            fields(part(x, WIDTH), part(y, HEIGHT))
        })
        .collect();
    let (ground, grain) = (channels(tokens::GROUND), grain());
    let mut out = Vec::with_capacity(WIDTH * HEIGHT * 4);
    for y in 0..HEIGHT {
        let (row, down) = (y / STEP * across, (y % STEP) as f32 / STEP as f32);
        for x in 0..WIDTH {
            let (at, right) = (row + x / STEP, (x % STEP) as f32 / STEP as f32);
            let dots = tokens::GRAIN_SIZE;
            let (dot, alpha) = grain[y % dots * dots + x % dots];
            for (i, ground) in ground.into_iter().enumerate() {
                let line = |at: usize| coarse[at][i] + (coarse[at + 1][i] - coarse[at][i]) * right;
                let color = line(at) + (line(at + across) - line(at)) * down;
                let color = color + (dot - color) * alpha;
                out.push((ground + (color - ground) * tokens::GROUND_STRENGTH).round() as u8);
            }
            out.push(255);
        }
    }
    out
}

/// A dark that runs out from one side.
pub fn shade<'a, M: 'a>(angle: Degrees, stops: &[Color]) -> Element<'a, M> {
    let last = (stops.len() - 1) as f32;
    let fill = stops.iter().enumerate();
    let fill = fill.fold(Linear::new(angle), |fill, (i, color)| {
        fill.add_stop(i as f32 / last, *color)
    });
    container(Space::new().width(Length::Fill).height(Length::Fill))
        .style(move |_| container::background(fill))
        .into()
}

/// What lies under a page. `calm` on Settings, whose rows lie on it. `art` is a game's picture
/// over it, `shown` how much of that picture is there. It fills the window without `picture` as
/// well: the page on it takes its size.
pub fn view<'a, M: 'a>(
    picture: Option<&image::Handle>,
    calm: bool,
    art: Element<'a, M>,
    shown: f32,
) -> Element<'a, M> {
    let picture: Element<'a, M> = match picture {
        Some(picture) => image(picture.clone())
            .width(Length::Fill)
            .height(Length::Fill)
            .content_fit(ContentFit::Fill)
            .into(),
        None => Space::new().width(Length::Fill).height(Length::Fill).into(),
    };
    let none = Color::TRANSPARENT;
    let dark =
        tokens::BAR_BAND_ALPHA * (tokens::BAR_BAND_GROUND + (1. - tokens::BAR_BAND_GROUND) * shown);
    let band = shade(Degrees(180.), &[Color::BLACK.scale_alpha(dark), none]);
    stack![
        motion::animate(picture, motion::Effect::Calm, calm, false, none),
        art,
        container(band).height(tokens::BAR_BAND)
    ]
    .into()
}

#[cfg(test)]
#[test]
fn the_ground_fills_the_window_before_its_picture_is_there() {
    let ground: Element<'static, ()> = view(None, false, Space::new().into(), 0.);
    let boxes = crate::input::layout_boxes(ground);
    assert_eq!(boxes[0].size(), crate::window::SIZE);
}

#[test]
fn the_ground_has_the_launchers_colours_and_no_bands() {
    let pixels = pixels();
    let at = |x: usize, y: usize| <[u8; 3]>::try_from(&pixels[(y * WIDTH + x) * 4..][..3]).unwrap();
    // A field's middle, thinned to the strength of our pages; the grain is 7 of 255 at most.
    for (x, y, want) in [(230, 194, [21., 44., 113.]), (422, 1079, [9., 67., 85.])] {
        for (got, want) in at(x, y).into_iter().zip(want) {
            assert!(
                (f32::from(got) - want).abs() < 9.,
                "{x} {y}: {:?}",
                at(x, y)
            );
        }
    }
    let run = |y: usize| {
        let (mut run, mut most) = (1, 1);
        for x in 1..WIDTH {
            run = if at(x, y) == at(x - 1, y) { run + 1 } else { 1 };
            most = most.max(run);
        }
        most
    };
    assert!((0..HEIGHT).step_by(90).map(run).max() < Some(16));
}

/// The launcher shows the ground whole; the desktop has grey words on it.
#[test]
fn grey_words_can_be_read_everywhere_on_the_ground() {
    let p = tokens::DARK;
    let light = |c: Color| c.relative_luminance() + 0.05;
    for (x, y) in (0..=64).flat_map(|x| (0..=36).map(move |y| (x as f32 / 64., y as f32 / 36.))) {
        let [r, g, b] = fields(x, y).map(|v| v / 255.);
        let page = tokens::mix(
            Color::from_rgb(r, g, b),
            tokens::GROUND,
            tokens::GROUND_STRENGTH,
        );
        let settings = tokens::mix(tokens::GROUND, page, tokens::GROUND_CALM);
        let footer = tokens::mix(p.bg, page, tokens::FOOTER_VEIL);
        for (place, ground, ink) in [
            ("page", page, p.muted),
            ("settings", settings, p.muted),
            ("footer", footer, p.hint),
        ] {
            let has = light(ink) / light(ground);
            assert!(has >= 4.5, "{place} at {x} {y}: {has}");
        }
    }
}
