use super::*;
use ::image::RgbaImage;
use iced::Point;
use iced::advanced::image::{Handle, Image, Renderer as _};
use std::{
    cell::{OnceCell, RefCell},
    sync::Arc,
};
#[path = "cover_gpu.rs"]
mod cover_gpu;
pub(super) use cover_gpu::Images;

#[derive(Clone, Copy)]
pub(super) struct Frame {
    bounds: Rectangle,
    image: Rectangle,
    angle: f32,
    edge: f32,
    shadow: f32,
    dim: f32,
}
pub(super) struct Cover {
    pub key: u64,
    pub frame: Frame,
    pub tags: Vec<(Handle, f32)>,
    source: Arc<RgbaImage>,
    ground: Option<(Color, Color)>,
}

fn pixels(h: &Handle) -> Option<RgbaImage> {
    match h {
        Handle::Rgba {
            width,
            height,
            pixels,
            ..
        } => RgbaImage::from_raw(*width, *height, pixels.to_vec()),
        Handle::Bytes(_, bytes) => ::image::load_from_memory(bytes)
            .ok()
            .map(|i| i.into_rgba8()),
        _ => None,
    }
}
fn cover_pixels(handle: &Handle) -> Option<Arc<RgbaImage>> {
    thread_local! {
        static COVER: RefCell<Option<(iced::advanced::image::Id, Arc<RgbaImage>)>> = const { RefCell::new(None) };
    }
    COVER.with_borrow_mut(|cached| {
        if let Some((id, pixels)) = cached
            && *id == handle.id()
        {
            return Some(pixels.clone());
        }
        let pixels = Arc::new(pixels(handle)?);
        *cached = Some((handle.id(), pixels.clone()));
        Some(pixels)
    })
}

fn fit(bounds: Rectangle, w: f32, h: f32, edge: f32, contain: bool) -> Rectangle {
    let sx = (bounds.width - 2. * edge) / w;
    let sy = (bounds.height - 2. * edge) / h;
    let scale = if contain { sx.min(sy) } else { sx.max(sy) };
    let width = w * scale;
    let height = h * scale;
    Rectangle {
        x: (bounds.width - width) * 0.5,
        y: (bounds.height - height) * 0.5,
        width,
        height,
    }
}
impl Cover {
    /// A reversal starts with the same source pixels and the same mixture
    /// of old and new decoration paint that the user last saw.
    pub fn interrupt(&mut self, mut old: Self, p: f32) {
        self.frame = interpolate(old.frame, self.frame, p);
        self.source = old.source;
        for (_, alpha) in &mut old.tags {
            *alpha *= 1. - p;
        }
        for (_, alpha) in &mut self.tags {
            *alpha *= p;
        }
        old.tags.append(&mut self.tags);
        self.tags = old.tags;
        self.ground = None;
    }

    pub fn new(key: u64, art: Art, bounds: Rectangle, detail: bool, dim: bool) -> Option<Self> {
        let contain = matches!(art, Art::Icon(_));
        let (Art::Image(handle) | Art::Icon(handle)) = art else {
            return None;
        };
        let source = cover_pixels(&handle)?;
        if source.width() == 0 || source.height() == 0 || bounds.width <= 2. || bounds.height <= 2.
        {
            return None;
        }
        let edge = f32::from(detail);
        let image = fit(
            bounds,
            source.width() as f32,
            source.height() as f32,
            edge,
            contain,
        );
        Some(Self {
            key,
            frame: Frame {
                bounds,
                image,
                angle: 3f32.to_radians() * edge,
                edge,
                shadow: edge,
                dim: f32::from(dim),
            },
            source,
            tags: vec![],
            ground: if contain {
                Some((tokens::ICON_START, tokens::ICON_END))
            } else if !detail {
                Some((tokens::COVER_START, tokens::COVER_END))
            } else {
                None
            },
        })
    }
}
pub(super) fn interpolate(a: Frame, b: Frame, p: f32) -> Frame {
    let lerp = |x: f32, y: f32| x + (y - x) * p;
    let rect = |l: Rectangle, r: Rectangle| Rectangle {
        x: lerp(l.x, r.x),
        y: lerp(l.y, r.y),
        width: lerp(l.width, r.width),
        height: lerp(l.height, r.height),
    };
    Frame {
        bounds: rect(a.bounds, b.bounds),
        image: rect(a.image, b.image),
        angle: lerp(a.angle, b.angle),
        edge: lerp(a.edge, b.edge),
        shadow: lerp(a.shadow, b.shadow),
        dim: lerp(a.dim, b.dim),
    }
}

fn aabb(rect: Rectangle, centre: Point, angle: f32) -> Rectangle {
    let (sin, cos) = angle.sin_cos();
    let w = rect.width * cos.abs() + rect.height * sin.abs();
    let h = rect.height * cos.abs() + rect.width * sin.abs();
    let d = rect.center() - centre;
    Rectangle {
        x: centre.x + d.x * cos - d.y * sin - w / 2.,
        y: centre.y + d.y * cos + d.x * sin - h / 2.,
        width: w,
        height: h,
    }
}

// Source-over in premultiplied space. The final handle needs straight RGBA.
fn over(dst: &mut [f32; 4], src: [u8; 4], opacity: f32) {
    let a = opacity * src[3] as f32 / 255.;
    for i in 0..3 {
        dst[i] = dst[i] * (1. - a) + src[i] as f32 * a;
    }
    dst[3] = a + dst[3] * (1. - a);
}
fn texel(image: &RgbaImage, u: f32, v: f32) -> [u8; 4] {
    if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
        return [0; 4];
    }
    let x = (u * image.width() as f32 - 0.5).max(0.);
    let y = (v * image.height() as f32 - 0.5).max(0.);
    let sample = |i: u32, j: u32| {
        image
            .get_pixel(i.min(image.width() - 1), j.min(image.height() - 1))
            .0
    };
    let (i, j) = (x as u32, y as u32);
    let (fx, fy) = (x.fract(), y.fract());
    let mut out = [0.; 4];
    for (pixel, w) in [
        (sample(i, j), (1. - fx) * (1. - fy)),
        (sample(i + 1, j), fx * (1. - fy)),
        (sample(i, j + 1), (1. - fx) * fy),
        (sample(i + 1, j + 1), fx * fy),
    ] {
        let a = pixel[3] as f32 * w;
        out[3] += a;
        for k in 0..3 {
            out[k] += pixel[k] as f32 * a;
        }
    }
    if out[3] <= 0. {
        return [0; 4];
    }
    std::array::from_fn(|k| {
        if k == 3 {
            out[3].round() as u8
        } else {
            (out[k] / out[3]).round() as u8
        }
    })
}

pub(super) fn draw(
    r: &mut iced::Renderer,
    a: &Cover,
    b: &Cover,
    p: f32,
    clip: Rectangle,
    gpu: &OnceCell<Arc<Images>>,
) {
    let f = interpolate(a.frame, b.frame, p);
    let c = f.bounds.center();
    let bounds = aabb(f.bounds, c, f.angle);
    let src = f.image;
    let (sin, cos) = f.angle.sin_cos();
    let (w, h) = (f.bounds.width, f.bounds.height);
    let radius = tokens::art_corner(w, h);
    let (hw, hh) = (w / 2., h / 2.);
    let (gx, gy) = 145f32.to_radians().sin_cos();
    let pad = tokens::SPACE_12 + tokens::SPACE_6;
    let x0 = (bounds.x - pad).floor();
    let y0 = (bounds.y - pad).floor();
    let width = (bounds.width + 2. * pad).ceil() as u32;
    let height = (bounds.height + 2. * pad).ceil() as u32;
    let border = tokens::mix(Color::WHITE.scale_alpha(0.09), tokens::DARK.fg, f.edge);
    let dest = Rectangle {
        x: x0,
        y: y0,
        width: width as f32,
        height: height as f32,
    };
    if crate::ui::composite::can_draw_gpu(r)
        && cover_gpu::draw(
            r,
            [a, b],
            f,
            p,
            (dest, clip),
            border,
            gpu.get_or_init(|| Arc::new(Images::new(a, b))),
        )
    {
        return;
    }
    let tags = [a, b].map(|side| {
        side.tags
            .iter()
            .filter_map(|(handle, alpha)| Some((pixels(handle)?, *alpha)))
            .collect::<Vec<_>>()
    });
    let img = RgbaImage::from_fn(width, height, |ix, iy| {
        let dx = x0 + ix as f32 + 0.5 - c.x;
        let dy = y0 + iy as f32 + 0.5 - c.y;
        let x = dx * cos + dy * sin;
        let y = dy * cos - dx * sin;
        let ex = x.abs() - hw + radius;
        let ey = y.abs() - hh + radius;
        let distance = ex.max(0.).hypot(ey.max(0.)) + ex.max(ey).min(0.) - radius;
        let mask = (0.5 - distance).clamp(0., 1.);
        let mut color = [0.; 4];
        if mask < 1. && f.shadow > 0. {
            let coverage = |d: f32| 0.5 + 0.5 * (d * 0.052 / f.shadow).tanh();
            color[3] = f.shadow
                * coverage(hw - x.abs())
                * coverage(hh - (y - 18. * f.shadow).abs())
                * (1. - mask)
                / 3.;
        }
        if mask > 0. {
            let (u, v) = ((x + hw) / w, (y + hh) / h);
            let g = (0.5 + (x * gx - y * gy) / (w * gx.abs() + h * gy.abs())).clamp(0., 1.);
            let weights = [1. - p, p];
            for (i, cover) in [a, b].iter().enumerate() {
                if let Some((start, end)) = cover.ground {
                    over(
                        &mut color,
                        tokens::mix(end, start, g).into_rgba8(),
                        weights[i] * mask,
                    );
                }
            }
            let mut ink = texel(
                &a.source,
                (x + hw - src.x) / src.width,
                (y + hh - src.y) / src.height,
            );
            if f.dim > 0. {
                let grey =
                    (0.213 * ink[0] as f32 + 0.715 * ink[1] as f32 + 0.072 * ink[2] as f32) * 0.7;
                for k in &mut ink[..3] {
                    *k = (*k as f32 * (1. - f.dim) + grey * f.dim).round() as u8;
                }
            }
            over(&mut color, ink, mask);
            for (i, tag) in tags.iter().enumerate() {
                for (image, alpha) in tag {
                    over(&mut color, texel(image, u, v), weights[i] * mask * alpha);
                }
            }
            let edge = (distance + f.edge + 0.5).clamp(0., 1.) * mask;

            over(&mut color, border.into_rgba8(), edge * f.edge);
        }
        let alpha = color[3];
        ::image::Rgba(std::array::from_fn(|k| {
            if k == 3 {
                (alpha * 255.).round() as u8
            } else if alpha > 0. {
                (color[k] / alpha).round() as u8
            } else {
                0
            }
        }))
    });
    r.draw_image(
        Image::new(Handle::from_rgba(width, height, img.into_raw())),
        dest,
        dest,
    );
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reversing_preserves_the_current_crop_and_decoration_weights() {
        let image = Handle::from_rgba(1, 1, vec![255u8; 4]);
        let cover = |detail, width| {
            let mut c = Cover::new(
                1,
                Art::Image(image.clone()),
                Rectangle {
                    x: width,
                    y: 0.,
                    width,
                    height: 210.,
                },
                detail,
                false,
            )
            .unwrap();
            c.tags.push((image.clone(), 1.));
            c
        };
        let tile = cover(false, 140.);
        let mut detail = cover(true, 160.);
        detail.interrupt(tile, 0.25);
        assert_eq!(detail.frame.bounds.x, 145.);
        assert_eq!(detail.frame.image.x, -32.25);
        assert_eq!(detail.tags[0].1, 0.75);
        assert_eq!(detail.tags[1].1, 0.25);
        let next = interpolate(detail.frame, cover(false, 140.).frame, 0.);
        assert_eq!(next.bounds, detail.frame.bounds);
        assert_eq!(next.image, detail.frame.image);
    }

    #[test]
    fn square_pixels_fit_the_inner_frame_and_rotate_around_its_centre() {
        let b = Rectangle {
            x: 0.,
            y: 0.,
            width: 160.,
            height: 213.,
        };
        let crop = fit(b, 1., 1., 1., false);
        assert_eq!(
            (crop.x, crop.y, crop.width, crop.height),
            (-25.5, 1., 211., 211.)
        );
        let icon = fit(b, 1., 1., 1., true);
        assert_eq!((icon.width, icon.y), (158., 27.5));
        let rotated = aabb(b, b.center(), 3f32.to_radians());
        assert!((rotated.width - 170.928).abs() < 0.001);
        assert!((rotated.height - 221.082).abs() < 0.001);
    }
}
