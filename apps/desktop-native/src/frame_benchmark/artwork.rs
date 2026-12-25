//! Real-size, synthetic art on the release renderer. Fixture creation and
//! GPU idle waits are excluded from the frame timing.
use super::*;
use crate::views::library::ambient::benchmark as ambient;
use base64::Engine;
use std::io::Cursor;
use std::sync::Arc;

fn fixtures() -> Vec<String> {
    use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
    [
        (3840, 2160, ImageFormat::Jpeg, "jpeg"),
        (3840, 2160, ImageFormat::Png, "png"),
        (1920, 1080, ImageFormat::WebP, "webp"),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (w, h, format, mime))| {
        let pixels = RgbImage::from_fn(w, h, |x, y| {
            let grain = (x.wrapping_mul(7919) ^ y.wrapping_mul(104729)) as u8 % 17;
            let shift = index as f32;
            let red = (x as f32 / 180. + shift).sin();
            let green = (y as f32 / 135. + shift).cos();
            let blue = ((x + y) as f32 / 200. - shift).sin();
            Rgb([red, green, blue].map(|value| (114. + 110. * value) as u8 + grain))
        });
        let mut bytes = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(pixels)
            .write_to(&mut bytes, format)
            .unwrap();
        format!(
            "data:image/{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes.into_inner())
        )
    })
    .collect()
}

pub(super) fn run(
    stage: &mut Stage,
    cycles: u32,
    selected: Option<&str>,
    guard: bool,
    failed: &mut Vec<(&'static str, u32)>,
) {
    let scenarios = ["grid-real-art", "grid-real-art-repeat"];
    if selected.is_some_and(|name| !scenarios.contains(&name)) {
        return;
    }
    let urls: Arc<[String]> = fixtures().into();
    for hz in [60, 120] {
        let step = Duration::from_secs_f64(1. / f64::from(hz));
        for name in scenarios {
            if selected.is_some_and(|selected| selected != name) {
                continue;
            }
            let mut times = Vec::new();
            for cycle in 0..=cycles {
                let mut app = fixture();
                ambient::attach(&mut app, urls.clone());
                stage.tree = Tree::empty();
                let start = Instant::now();
                stage.frame(&mut app, start, None, 0.);
                stage.wait();
                let start = Instant::now();
                let mut visible = std::collections::HashSet::new();
                for frame in 0..hz * 2 {
                    let now = start + frame * step;
                    std::thread::sleep(now.saturating_duration_since(Instant::now()));
                    let move_focus = if name == "grid-real-art" {
                        frame > 0 && frame % (hz / 2) == 0
                    } else {
                        frame % (hz / 2) < hz / 6 && frame % (hz / 20) == 0
                    };
                    let before = Instant::now();
                    if move_focus {
                        // Reverse alternate bursts so repeats keep moving at a row edge.
                        let direction =
                            if name == "grid-real-art-repeat" && (frame / (hz / 2)) % 2 == 1 {
                                "left"
                            } else {
                                "right"
                            };
                        drop(app.update_at(pad(direction), Some(now)));
                    }
                    ambient::frame(&mut app, &mut stage.renderer, Instant::now());
                    stage.frame(&mut app, now, None, 0.);
                    if cycle > 0 {
                        times.push(before.elapsed().as_secs_f64() * 1000.);
                    }
                    stage.wait();
                    if let Some(id) = ambient::visible(&app) {
                        visible.insert(id);
                    }
                }
                assert!(
                    visible.len() >= 2,
                    "{name}: crossfade between distinct backdrops"
                );
            }
            times.sort_unstable_by(f64::total_cmp);
            let percentile = |p: usize| times[(times.len() * p).div_ceil(100) - 1];
            let max = percentile(100);
            println!(
                "{name},{hz},{:.3},{:.3},{max:.3},{}",
                percentile(50),
                percentile(95),
                times.len()
            );
            if guard && max > 16.6 * 60. / f64::from(hz) {
                failed.push((name, hz));
            }
        }
    }
}
