//! How cover art fills a box of another shape. Used off the UI thread only.
use image::{RgbaImage, imageops};

/// The most of the long axis cut away, split over both ends.
const MAX_CROP: f32 = 0.05;
/// The most one axis is scaled to remove what the crop left over.
const MAX_STRETCH: f32 = 0.06;

/// What fitting art of aspect `a` to a box of aspect `t` costs: `(crop, stretch)`, or `None`
/// when the art is drawn whole over a blurred copy of itself.
pub fn plan(a: f32, t: f32) -> Option<(f32, f32)> {
    let q = (a / t).max(t / a);
    let crop = MAX_CROP.min(1. - 1. / q);
    let stretch = q * (1. - crop) - 1.;
    (stretch <= MAX_STRETCH).then_some((crop, stretch.max(0.)))
}

/// `src` as an opaque-edged `width` by `height` picture with no empty band.
pub fn fit(src: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    let (sw, sh) = src.dimensions();
    let (a, t) = (sw as f32 / sh as f32, width as f32 / height as f32);
    let Some((crop, _)) = plan(a, t) else {
        return whole_on_blur(src, width, height);
    };
    let (mut x, mut y, mut w, mut h) = (0, 0, sw, sh);
    if a > t {
        w = ((sw as f32 * (1. - crop)).round() as u32).clamp(1, sw);
        x = (sw - w) / 2;
    } else {
        h = ((sh as f32 * (1. - crop)).round() as u32).clamp(1, sh);
        y = (sh - h) / 2;
    }
    let part = imageops::crop_imm(src, x, y, w, h).to_image();
    imageops::resize(&part, width, height, imageops::FilterType::Triangle)
}

/// The art drawn whole (contain) over a blurred, enlarged copy of itself (cover fill).
fn whole_on_blur(src: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    // Blur a small copy and enlarge it: the same look for a fraction of the work.
    let (small_w, small_h) = ((width / 4).max(1), (height / 4).max(1));
    let small = image::DynamicImage::ImageRgba8(src.clone())
        .resize_to_fill(small_w, small_h, imageops::FilterType::Triangle)
        .into_rgba8();
    let blurred = imageops::blur(&small, small_w as f32 / 12.);
    let mut out = imageops::resize(&blurred, width, height, imageops::FilterType::Triangle);
    let whole = image::DynamicImage::ImageRgba8(src.clone())
        .resize(width, height, imageops::FilterType::Triangle)
        .into_rgba8();
    let (x, y) = ((width - whole.width()) / 2, (height - whole.height()) / 2);
    imageops::overlay(&mut out, &whole, x.into(), y.into());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    const TILE: f32 = 0.70;

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.003
    }

    #[test]
    fn two_by_three_art_only_crops() {
        let (crop, stretch) = plan(2. / 3., TILE).unwrap();
        assert!(near(crop, 0.048), "{crop}");
        assert_eq!(stretch, 0.);
    }

    #[test]
    fn three_by_four_art_crops_five_percent_and_stretches_a_little() {
        let (crop, stretch) = plan(0.75, TILE).unwrap();
        assert!(near(crop, 0.05), "{crop}");
        assert!(near(stretch, 0.018), "{stretch}");
    }

    #[test]
    fn a_near_tile_shaped_picture_crops_a_little() {
        let (crop, stretch) = plan(0.71, TILE).unwrap();
        assert!(near(crop, 0.014), "{crop}");
        assert_eq!(stretch, 0.);
    }

    #[test]
    fn a_header_and_an_icon_take_the_blurred_backing_with_no_empty_edge() {
        for (w, h) in [(460, 215), (512, 512)] {
            assert!(plan(w as f32 / h as f32, TILE).is_none());
            let art = RgbaImage::from_pixel(w, h, Rgba([200, 40, 40, 255]));
            let out = fit(&art, 420, 600);
            assert_eq!(out.dimensions(), (420, 600));
            assert!(out.pixels().all(|p| p[3] == 255), "{w}x{h}");
            // The corners show the backing, which is the art's colour, not black.
            for (x, y) in [(0, 0), (419, 0), (0, 599), (419, 599)] {
                assert!(out.get_pixel(x, y)[0] > 150, "{w}x{h} at {x},{y}");
            }
        }
    }

    #[test]
    fn a_fitted_picture_has_the_requested_size() {
        for (w, h) in [(300, 450), (600, 800), (342, 482)] {
            let out = fit(&RgbaImage::from_pixel(w, h, Rgba([9, 9, 9, 255])), 420, 600);
            assert_eq!(out.dimensions(), (420, 600));
        }
    }
}
