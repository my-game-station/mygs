//! Small hero images only need linear interpolation when enlarged.
//! Visit pixels in row order and reuse the interpolation weights for every row.
use image::{RgbaImage, imageops::FilterType};

pub(super) fn shade(image: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    let (source_width, source_height) = image.dimensions();
    if width < source_width || height < source_height {
        return image::imageops::resize(image, width, height, FilterType::Triangle);
    }
    enlarge::<3>(image, [width, height], [width, height])
}

fn enlarge<const CHANNELS: usize>(
    image: &RgbaImage,
    [width, height]: [u32; 2],
    [crop_width, crop_height]: [u32; 2],
) -> RgbaImage {
    let (source_width, source_height) = image.dimensions();
    let horizontal: Vec<_> = weights(source_width, width)
        .skip(((width - crop_width) / 2) as usize)
        .take(crop_width as usize)
        .collect();
    let vertical = weights(source_height, height).skip(((height - crop_height) / 2) as usize);
    let mut resized = RgbaImage::new(crop_width, crop_height);
    let mut row = vec![[0.; CHANNELS]; source_width as usize];
    for (out, (top, bottom, a, b)) in resized.rows_mut().zip(vertical) {
        for (x, pixel) in row.iter_mut().enumerate() {
            let top = image.get_pixel(x as u32, top);
            let bottom = image.get_pixel(x as u32, bottom);
            *pixel = std::array::from_fn(|c| f32::from(top[c]) * a + f32::from(bottom[c]) * b);
        }
        for (pixel, &(left, right, a, b)) in out.zip(&horizontal) {
            pixel[3] = 255;
            for (c, out) in pixel.0[..CHANNELS].iter_mut().enumerate() {
                let value = row[left as usize][c] * a + row[right as usize][c] * b;
                let integral = value as u8;
                *out = integral.saturating_add(u8::from(value - f32::from(integral) >= 0.5));
            }
        }
    }
    resized
}

fn weights(source: u32, destination: u32) -> impl Iterator<Item = (u32, u32, f32, f32)> {
    let ratio = source as f32 / destination as f32;
    (0..destination).map(move |at| {
        let center = ((at as f32 + 0.5) * ratio - 0.5).clamp(0., (source - 1) as f32);
        let left = center.floor() as u32;
        let right = (left + 1).min(source - 1);
        if left == right {
            return (left, right, 1., 0.);
        }
        let a = 1. - (left as f32 - center).abs();
        let b = 1. - (right as f32 - center).abs();
        let sum = a + b;
        (left, right, a / sum, b / sum)
    })
}

#[test]
fn opaque_shade_matches_image_triangle_filter() {
    let image = RgbaImage::from_fn(192, 50, |x, y| {
        image::Rgba([(x + y * 3) as u8, (x * y) as u8, (x * 7 + y) as u8, 255])
    });
    for width in [160, 192, 640, 1148, 1280, 4096] {
        assert_eq!(
            shade(&image, width, 300),
            image::imageops::resize(&image, width, 300, FilterType::Triangle)
        );
    }
}
