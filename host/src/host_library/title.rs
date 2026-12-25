//! The `title` art kind: a game's logo trimmed to what shows, with the halo that lets it read
//! on the game's background baked in. Made once here for every device, so no app measures
//! anything and a logo looks the same wherever it is drawn.

use super::files::{STEAM_ART_LIMIT, any_image, read_beneath, write_private};
use image::{GrayImage, Luma, Rgba, RgbaImage, imageops, imageops::FilterType};
use std::path::Path;

/// The most the visible part of a logo takes. It is never enlarged.
const FIT: (u32, u32) = (640, 360);
/// The clear margin on each side, for the halo. The apps know it: part of the contract.
const MARGIN: u32 = 48;
/// The halo is made and measured at a quarter of the size.
const PART: u32 = 4;
const PAD: u32 = MARGIN / PART;
/// The dark halo's blur, and the tighter one of a light halo, in the small picture's pixels.
const BLUR: f32 = 5.0;
const LIGHT_BLUR: f32 = 3.0;
/// The WCAG contrast a logo's edge needs against the art beside it (the non-text level).
const CONTRAST: f64 = 3.0;
/// The light halo's most strength: it tints, it never paints a glow.
const LIGHT_MAX: f32 = 0.5;
/// Darker than mid grey: a logo part a light halo can lift off dark art.
const DARK: f64 = 0.18;
/// Near black: a logo mostly this dark is the only kind that gets a light halo.
const NEAR_BLACK: f64 = 0.02;
const VISIBLE_ALPHA: u8 = 16;
/// A larger logo is shrunk first: the steps after it hold 16 bytes a pixel.
const MOST_SIDE: u32 = 2048;
/// The part of the screen where the apps draw logos (left, top, right, bottom).
const AREA: (f32, f32, f32, f32) = (0.04, 0.15, 0.5, 0.7);
/// How much of the art shows there through the apps' darkening, and what is under it.
const SHARE: f32 = 0.35;
const GROUND: [u8; 3] = [0x12, 0x16, 0x1c];
/// Raise it when anything above or below changes how a title looks: kept ones are made again.
const FORMAT: u32 = 1;

/// The title of `logo` over `background`, kept in `cache` by both. `None` when the logo cannot
/// be read. Blocking.
pub(super) fn baked(cache: &Path, logo: &[u8], background: Option<&[u8]>) -> Option<Vec<u8>> {
    let key = super::tile::hex_digest(
        format!(
            "{}/{}",
            super::tile::hex_digest(logo),
            background.map_or_else(String::new, super::tile::hex_digest)
        )
        .as_bytes(),
    );
    let name = format!("{key}.title-{FORMAT}");
    if let Some(kept) = read_beneath(cache, &name, STEAM_ART_LIMIT) {
        // One byte: this logo could not be read.
        return Some(kept).filter(|data| any_image(data));
    }
    let made = super::tile::one_decode(|| {
        let logo = bounded(super::tile::decode(logo)?);
        let background = background.and_then(super::tile::decode);
        encode(&bake(&logo.into_rgba8(), background.as_ref())?)
    });
    let _ = write_private(cache, &name, made.as_deref().unwrap_or(b"-"));
    made
}

fn bounded(logo: image::DynamicImage) -> image::DynamicImage {
    if logo.width().max(logo.height()) <= MOST_SIDE {
        return logo;
    }
    logo.thumbnail(MOST_SIDE, MOST_SIDE)
}

fn encode(image: &RgbaImage) -> Option<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::WebP).ok()?;
    Some(out.into_inner())
}

fn bake(logo: &RgbaImage, background: Option<&image::DynamicImage>) -> Option<RgbaImage> {
    let (left, top, width, height) = visible(logo)?;
    let fit = (FIT.0 as f32 / width as f32)
        .min(FIT.1 as f32 / height as f32)
        .min(1.);
    // With what lies faintly around it: a logo's own soft glow is not cut at the box.
    let room = (MARGIN as f32 / fit).round() as u32;
    let mut around = RgbaImage::new(width + 2 * room, height + 2 * room);
    imageops::replace(
        &mut around,
        logo,
        i64::from(room) - i64::from(left),
        i64::from(room) - i64::from(top),
    );
    let size = |side: u32| ((side as f32 * fit).round() as u32).max(1);
    let (width, height) = (size(width), size(height));
    let around = resize(&around, width + 2 * MARGIN, height + 2 * MARGIN);
    let shown = imageops::crop_imm(&around, MARGIN, MARGIN, width, height).to_image();
    let small = resize(&shown, width.div_ceil(PART), height.div_ceil(PART));
    let mut shape = RgbaImage::new(small.width() + 2 * PAD, small.height() + 2 * PAD);
    imageops::replace(&mut shape, &small, PAD.into(), PAD.into());

    let dark = halo(&shape, BLUR, |_, pixel| pixel[3]);
    let own_dark = self_dark(&shape);
    let light = halo(
        &shape,
        LIGHT_BLUR,
        |at, _| if own_dark[at] { 255 } else { 0 },
    );
    let back = background.map(|art| art_behind(art, shape.width(), shape.height()));
    let ring = ring(&shape, &own_dark, &dark, &light, back.as_ref());
    let tone = match back {
        Some(_) => solve(&ring, near_black(&shape)),
        // The art is not known: a fixed dark halo.
        None => Tone {
            ink: [0; 3],
            strength: 0.45,
        },
    };
    let halo = if tone.ink == [0; 3] { &dark } else { &light };
    let halo = imageops::resize(
        halo,
        shape.width() * PART,
        shape.height() * PART,
        FilterType::Triangle,
    );
    let mut out = RgbaImage::from_fn(width + 2 * MARGIN, height + 2 * MARGIN, |x, y| {
        let coverage = f32::from(halo.get_pixel(x, y)[0]) * tone.strength;
        let [r, g, b] = tone.ink;
        Rgba([r, g, b, coverage.round() as u8])
    });
    imageops::overlay(&mut out, &around, 0, 0);
    Some(out)
}

/// `image` scaled with its colours weighted by alpha, so clear pixels leave no fringe.
fn resize(image: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    if image.dimensions() == (width, height) {
        return image.clone();
    }
    let mut weighted = image::Rgba32FImage::from_fn(image.width(), image.height(), |x, y| {
        let p = image.get_pixel(x, y).0.map(|c| f32::from(c) / 255.);
        Rgba([p[0] * p[3], p[1] * p[3], p[2] * p[3], p[3]])
    });
    weighted = imageops::resize(&weighted, width, height, FilterType::Triangle);
    RgbaImage::from_fn(width, height, |x, y| {
        let p = weighted.get_pixel(x, y).0;
        let colour = |c: f32| (c / p[3].max(1. / 512.) * 255.).round().clamp(0., 255.) as u8;
        Rgba([
            colour(p[0]),
            colour(p[1]),
            colour(p[2]),
            (p[3] * 255.).round().clamp(0., 255.) as u8,
        ])
    })
}

/// The box of the pixels that show: left, top, width, height.
fn visible(image: &RgbaImage) -> Option<(u32, u32, u32, u32)> {
    let (mut left, mut top, mut right, mut bottom) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, pixel) in image.enumerate_pixels() {
        if pixel[3] > VISIBLE_ALPHA {
            (left, top) = (left.min(x), top.min(y));
            (right, bottom) = (right.max(x + 1), bottom.max(y + 1));
        }
    }
    (right > 0).then(|| (left, top, right - left, bottom - top))
}

/// The blurred shape of `alpha`, doubled: a thin stroke's blur is faint.
fn halo(shape: &RgbaImage, blur: f32, alpha: impl Fn(usize, &Rgba<u8>) -> u8) -> GrayImage {
    let mut at = 0;
    let mask = GrayImage::from_fn(shape.width(), shape.height(), |x, y| {
        let value = alpha(at, shape.get_pixel(x, y));
        at += 1;
        Luma([value])
    });
    let mut out = imageops::fast_blur(&mask, blur);
    for pixel in out.pixels_mut() {
        pixel[0] = pixel[0].saturating_mul(2);
    }
    // Nothing is left at the border, so the picture's edge never shows.
    let (width, height) = out.dimensions();
    for (x, y, pixel) in out.enumerate_pixels_mut() {
        let edge = x.min(y).min(width - 1 - x).min(height - 1 - y);
        pixel[0] = (f32::from(pixel[0]) * (edge as f32 / 4.).min(1.)) as u8;
    }
    out
}

fn solid(shape: &RgbaImage, x: i64, y: i64) -> Option<[u8; 3]> {
    let (w, h) = (i64::from(shape.width()), i64::from(shape.height()));
    if !(0..w).contains(&x) || !(0..h).contains(&y) {
        return None;
    }
    let p = shape.get_pixel(x as u32, y as u32).0;
    (p[3] >= 128).then_some([p[0], p[1], p[2]])
}

/// The offsets within two pixels, the nearest first.
fn near() -> impl Iterator<Item = (i64, i64)> {
    let mut all: Vec<(i64, i64)> = (-2..=2)
        .flat_map(|y| (-2..=2).map(move |x| (x, y)))
        .collect();
    all.sort_by_key(|(x, y)| x * x + y * y);
    all.into_iter()
}

/// The dark parts with no contrast of their own. A dark outline round a light fill is not one:
/// it reads by its fill, and a light halo beside it is only a haze.
fn self_dark(shape: &RgbaImage) -> Vec<bool> {
    shape
        .enumerate_pixels()
        .map(|(x, y, _)| {
            let (x, y) = (i64::from(x), i64::from(y));
            let Some(own) = solid(shape, x, y).map(luminance).filter(|l| *l < DARK) else {
                return false;
            };
            !near().any(|(dx, dy)| {
                solid(shape, x + dx, y + dy)
                    .is_some_and(|other| contrast(own, luminance(other)) >= CONTRAST)
            })
        })
        .collect()
}

/// Whether at least half of the logo is near black.
fn near_black(shape: &RgbaImage) -> bool {
    let (mut dark, mut all) = (0u32, 0u32);
    for p in shape.pixels().filter(|p| p[3] >= 128) {
        all += 1;
        dark += u32::from(luminance([p[0], p[1], p[2]]) < NEAR_BLACK);
    }
    dark * 2 >= all
}

/// A clear pixel just outside the logo's edge: the edge's luminance, the art seen there, and
/// how much of each halo covers it (`light` only beside a part that is dark by itself).
struct Beside {
    edge: f64,
    back: [u8; 3],
    dark: f32,
    light: Option<f32>,
}

fn ring(
    shape: &RgbaImage,
    own_dark: &[bool],
    dark: &GrayImage,
    light: &GrayImage,
    back: Option<&image::RgbImage>,
) -> Vec<Beside> {
    let Some(back) = back else { return Vec::new() };
    let width = i64::from(shape.width());
    let mut out = Vec::new();
    for (px, py, _) in shape.enumerate_pixels() {
        let (x, y) = (i64::from(px), i64::from(py));
        if solid(shape, x, y).is_some() {
            continue;
        }
        let Some(edge) = near().find_map(|(dx, dy)| solid(shape, x + dx, y + dy)) else {
            continue;
        };
        let by_dark = near().any(|(dx, dy)| {
            solid(shape, x + dx, y + dy).is_some() && own_dark[((y + dy) * width + x + dx) as usize]
        });
        let part = |halo: &GrayImage| f32::from(halo.get_pixel(px, py)[0]) / 255.;
        out.push(Beside {
            edge: luminance(edge),
            back: back.get_pixel(px, py).0,
            dark: part(dark),
            light: by_dark.then(|| part(light)),
        });
    }
    out
}

/// The part of `art` behind the logos, as the apps show it, at the halo's size.
fn art_behind(art: &image::DynamicImage, width: u32, height: u32) -> image::RgbImage {
    // The art fills a 16:9 screen: its middle is kept, the rest is cut.
    let (w, h) = (art.width() as f32, art.height() as f32);
    let (sw, sh) = if w * 9. > h * 16. {
        (h * 16. / 9., h)
    } else {
        (w, w * 9. / 16.)
    };
    let (left, top) = ((w - sw) / 2., (h - sh) / 2.);
    let part = art.crop_imm(
        (left + sw * AREA.0) as u32,
        (top + sh * AREA.1) as u32,
        ((sw * (AREA.2 - AREA.0)) as u32).max(1),
        ((sh * (AREA.3 - AREA.1)) as u32).max(1),
    );
    let mut out = part.thumbnail_exact(width, height).into_rgb8();
    for pixel in out.pixels_mut() {
        pixel.0 = mix(GROUND, pixel.0, SHARE);
    }
    out
}

struct Tone {
    ink: [u8; 3],
    strength: f32,
}

/// Black at the least strength that brings the 10th percentile of edge-to-art contrast to
/// `CONTRAST`. When no strength does, the best black, or for a `near_black` logo a light tint of
/// the art's own colour when that reads better.
fn solve(ring: &[Beside], near_black: bool) -> Tone {
    let none = Tone {
        ink: [0; 3],
        strength: 0.,
    };
    let black = |b: &Beside| Some(b.dark);
    if ring.is_empty() || low(ring, black, [0; 3], 0.) >= CONTRAST {
        return none;
    }
    let (strength, reads) = scan(ring, black, [0; 3], 1.);
    let dark = Tone {
        ink: [0; 3],
        strength,
    };
    let beside: Vec<&Beside> = ring.iter().filter(|b| b.light.is_some()).collect();
    // A coloured logo with a dark outline keeps the dark halo.
    if reads >= CONTRAST || !near_black || beside.is_empty() {
        return dark;
    }
    let mean = |c: usize| {
        let sum: usize = beside.iter().map(|b| usize::from(b.back[c])).sum();
        (sum / beside.len()) as u8
    };
    // Most of the way to white, never white.
    let ink = mix([mean(0), mean(1), mean(2)], [255; 3], 0.6).map(|c| c.min(224));
    let (strength, reads) = scan(ring, |b| b.light, ink, LIGHT_MAX);
    let with_black = low(ring, |b| b.light.map(|_| b.dark), [0; 3], dark.strength);
    if reads > with_black {
        Tone { ink, strength }
    } else {
        dark
    }
}

/// The 10th percentile of the contrast beside the logo with `ink` at `strength`, where `cover`
/// gives a coverage.
fn low(
    ring: &[Beside],
    cover: impl Fn(&Beside) -> Option<f32>,
    ink: [u8; 3],
    strength: f32,
) -> f64 {
    let mut all: Vec<f64> = ring
        .iter()
        .filter_map(|b| {
            let seen = mix(b.back, ink, cover(b)? * strength);
            Some(contrast(b.edge, luminance(seen)))
        })
        .collect();
    all.sort_by(f64::total_cmp);
    all.get(all.len() / 10).copied().unwrap_or(0.)
}

/// The least strength up to `most` that reads, else the best one, with its contrast. Stepped,
/// because on edges partly dark and partly light contrast need not rise with strength.
fn scan(
    ring: &[Beside],
    cover: impl Fn(&Beside) -> Option<f32> + Copy,
    ink: [u8; 3],
    most: f32,
) -> (f32, f64) {
    let mut best = (0., low(ring, cover, ink, 0.));
    for step in 1..=32 {
        let strength = most * step as f32 / 32.;
        let reads = low(ring, cover, ink, strength);
        if reads >= CONTRAST {
            return (strength, reads);
        }
        if reads > best.1 {
            best = (strength, reads);
        }
    }
    best
}

fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    std::array::from_fn(|i| {
        (f32::from(a[i]) * (1. - t) + f32::from(b[i]) * t)
            .round()
            .clamp(0., 255.) as u8
    })
}

/// WCAG relative luminance.
fn luminance(colour: [u8; 3]) -> f64 {
    let linear = |c: u8| {
        let v = f64::from(c) / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(colour[0]) + 0.7152 * linear(colour[1]) + 0.0722 * linear(colour[2])
}

fn contrast(a: f64, b: f64) -> f64 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bar of `ink` in a larger clear picture.
    fn logo(ink: [u8; 3]) -> RgbaImage {
        RgbaImage::from_fn(900, 500, |x, y| {
            let inside = (100..800).contains(&x) && (200..300).contains(&y);
            Rgba([ink[0], ink[1], ink[2], if inside { 255 } else { 0 }])
        })
    }
    fn png(image: impl Into<image::DynamicImage>) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        let image: image::DynamicImage = image.into();
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }
    fn art(colour: [u8; 3]) -> image::DynamicImage {
        image::RgbImage::from_pixel(1920, 620, image::Rgb(colour)).into()
    }

    #[test]
    fn a_title_is_the_visible_part_with_the_margin_apps_rely_on() {
        let out = bake(&logo([250, 250, 250]), Some(&art([20, 20, 20]))).unwrap();
        // 700x100 fits as 640x91.
        assert_eq!(out.dimensions(), (640 + 96, 91 + 96));
        // The bar starts at the margin; its outermost pixel blends with what is beside it.
        assert_eq!(out.get_pixel(51, 51)[3], 255);
        assert!(out.get_pixel(45, 90)[3] < 128);
        let clear = |x: u32, y: u32| out.get_pixel(x, y)[3] == 0;
        assert!((0..736).all(|x| clear(x, 0) && clear(x, 186)));
        // Never enlarged.
        let small = RgbaImage::from_pixel(50, 20, Rgba([255, 255, 255, 255]));
        assert_eq!(bake(&small, None).unwrap().dimensions(), (146, 116));
        assert!(bake(&RgbaImage::new(50, 20), None).is_none());
        // A huge one is shrunk before the costly steps, and keeps its shape.
        let huge = bounded(RgbaImage::new(5000, 2500).into());
        assert_eq!((huge.width(), huge.height()), (2048, 1024));
    }

    #[test]
    fn the_halo_is_dark_where_it_helps_light_for_a_dark_logo_and_absent_when_not_needed() {
        let beside = |ink, back| {
            let out = bake(&logo(ink), Some(&art(back))).unwrap();
            out.get_pixel(368, 48 + 91 + 6).0
        };
        assert_eq!(beside([250, 250, 250], [20, 20, 20])[3], 0, "it reads");
        let dark = beside([130, 130, 130], [255, 255, 255]);
        assert!(dark[3] > 40 && dark[0] == 0, "{dark:?}");
        let light = beside([4, 4, 4], [60, 60, 60]);
        assert!(light[3] > 20 && light[0] > 100, "{light:?}");
        // A bright logo in a wide dark red outline, most of it dark.
        let outlined = RgbaImage::from_fn(900, 500, |x, y| {
            let inside =
                |by: u32| (100 + by..800 - by).contains(&x) && (100 + by..400 - by).contains(&y);
            match (inside(0), inside(60)) {
                (_, true) => Rgba([240, 180, 20, 255]),
                (true, _) => Rgba([110, 15, 15, 255]),
                _ => Rgba([0; 4]),
            }
        });
        let out = bake(&outlined, Some(&art([150, 160, 160]))).unwrap();
        let below = out.get_pixel(368, out.height() - 48 + 6).0;
        assert!(below[3] > 40 && below[0] == 0, "{below:?}");
    }

    #[test]
    fn a_logos_own_glow_is_not_cut_at_its_box() {
        // Solid in the middle, fading out over 150 px.
        let glowing = RgbaImage::from_fn(600, 400, |x, y| {
            let far = 200u32.saturating_sub(x).max(x.saturating_sub(400));
            let far = far.max(170u32.saturating_sub(y)).max(y.saturating_sub(230));
            Rgba([255, 255, 255, 255u32.saturating_sub(far * 2) as u8])
        });
        let out = bake(&glowing, Some(&art([10, 10, 10]))).unwrap();
        let row: Vec<i32> = (0..out.width())
            .map(|x| i32::from(out.get_pixel(x, out.height() / 2)[3]))
            .collect();
        let step = row.windows(2).map(|w| (w[1] - w[0]).abs()).max();
        assert!(step < Some(8), "{step:?}");
    }

    #[test]
    fn a_title_is_kept_and_made_again_for_another_background() {
        let temp = tempfile::tempdir().unwrap();
        let (logo, back) = (png(logo([120, 20, 20])), png(art([200, 200, 200])));
        let first = baked(temp.path(), &logo, Some(&back)).unwrap();
        assert!(any_image(&first));
        let files = || std::fs::read_dir(temp.path()).unwrap().count();
        assert_eq!(files(), 1);
        assert_eq!(baked(temp.path(), &logo, Some(&back)).unwrap(), first);
        assert_eq!(files(), 1);
        baked(temp.path(), &logo, None).unwrap();
        assert_eq!(files(), 2);
        // A logo that cannot be read is not tried on every request.
        for _ in 0..2 {
            assert!(baked(temp.path(), b"<svg/>", None).is_none());
        }
        assert_eq!(files(), 3);
    }

    /// Writes the titles of real pictures: `TITLE_SAMPLES` holds `<name>.logo` and
    /// `<name>.background` files, and gets `<name>.webp`.
    #[test]
    #[ignore = "real pictures: set TITLE_SAMPLES"]
    fn titles_of_real_pictures() {
        let dir = std::path::PathBuf::from(std::env::var("TITLE_SAMPLES").unwrap());
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "logo") {
                continue;
            }
            let back = std::fs::read(path.with_extension("background")).ok();
            let cache = tempfile::tempdir().unwrap();
            let start = std::time::Instant::now();
            let made = baked(
                cache.path(),
                &std::fs::read(&path).unwrap(),
                back.as_deref(),
            );
            println!("{} {:?}", path.display(), start.elapsed());
            if let Some(made) = made {
                std::fs::write(path.with_extension("webp"), made).unwrap();
            }
        }
    }
}
