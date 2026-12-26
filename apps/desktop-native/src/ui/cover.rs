//! Covers: `ui/Cover.svelte` (the picture or its stand-in), `ui/CoverTag.svelte` (a tag on a
//! cover) and `ui/GameTitle.svelte` (a game's name as a heading).
pub(super) mod rounded;
use crate::tokens::{self, Palette};
use base64::Engine;
use iced::widget::{Space, column, container, image, row, svg, text};
use iced::{Background, Border, ContentFit, Element, Length};

/// A picture a host sent: a raster image, or an SVG (an emulator's icon).
#[derive(Clone, Debug)]
pub enum Art {
    Image(image::Handle),
    Icon(image::Handle),
    Svg(svg::Handle),
}

impl Art {
    /// `safeArtwork`'s data URLs: PNG, JPEG, WebP or AVIF raster, or an SVG icon. Anything
    /// else (an outside URL, a broken encoding) is no picture.
    pub fn from_data_url(url: &str) -> Option<Art> {
        let rest = url.strip_prefix("data:image/")?;
        let (kind, data) = rest.split_once(";base64,")?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .ok()?;
        match kind {
            "svg+xml" => Some(Art::Svg(svg::Handle::from_memory(bytes))),
            "png" | "jpeg" | "webp" | "avif" => {
                // tiny-skia truncates the origin to whole source pixels before
                // scaling (raster::Pipeline::draw). Enlarge tiny thumbnails once
                // on receipt so this cannot shift an icon across the window.
                let size = ::image::ImageReader::new(std::io::Cursor::new(&bytes))
                    .with_guessed_format()
                    .ok()
                    .and_then(|r| r.into_dimensions().ok());
                if let Some((w, h)) = size
                    && w.max(h) <= 32
                    && w.min(h) > 0
                    && let Ok(img) = ::image::load_from_memory(&bytes)
                {
                    let pixels = img
                        .resize(384, 384, ::image::imageops::FilterType::Triangle)
                        .into_rgba8();
                    return Some(Art::Image(image::Handle::from_rgba(
                        pixels.width(),
                        pixels.height(),
                        pixels.into_raw(),
                    )));
                }
                Some(Art::Image(image::Handle::from_bytes(bytes)))
            }
            _ => None,
        }
    }
}

/// The logo of a store or of an emulator that has one of ours (`assets/brand/stores`), the
/// same on the phone and the TV; `mygs` is MyGS, anything else a plain controller.
pub fn source_logo(icon: &str) -> svg::Handle {
    macro_rules! logo {
        ($name:literal) => {
            logo!($name, "-color")
        };
        ($name:literal, $style:literal) => {
            include_bytes!(concat!(
                "../../../../assets/brand/stores/",
                $name,
                $style,
                ".svg"
            ))
            .as_slice()
        };
    }
    svg::Handle::from_memory(match icon {
        "steam" => logo!("steam"),
        "epicgames" => logo!("epicgames"),
        "gog" => logo!("gog"),
        "amazon" => logo!("amazon"),
        "kytyps5" => logo!("kytyps5"),
        "astroport" => logo!("astroport"),
        "steam-plain" => logo!("steam", "-flat"),
        "epicgames-plain" => logo!("epicgames", "-grey"),
        "gog-plain" => logo!("gog", "-flat"),
        "amazon-plain" => logo!("amazon", "-grey"),
        "kytyps5-plain" => logo!("kytyps5", "-flat"),
        "astroport-plain" => logo!("astroport", "-flat"),
        "mygs" => return crate::icons::app_icon(),
        _ => include_bytes!("../../assets/sources/other.svg").as_slice(),
    })
}

/// A store's mark on a page.
pub fn source_mark<'a>(icon: &str, size: f32) -> iced::widget::Svg<'a> {
    svg(source_logo(icon)).width(size).height(size)
}

/// The cover: the picture filling a 7:10 box, or a quiet MyGS cross with the game's name.
pub fn cover<'a, M: 'a>(
    art: Option<&Art>,
    name: &str,
    width: f32,
    _palette: Palette,
) -> Element<'a, M> {
    let height = width * tokens::TILE_COVER_HEIGHT / tokens::TILE_WIDTH;
    let corner = tokens::art_corner(width, height);
    let square = matches!(art, Some(Art::Icon(_)));
    let content: Element<'a, M> = match art {
        Some(Art::Image(handle) | Art::Icon(handle)) => image(handle.clone())
            .content_fit(if square {
                ContentFit::Contain
            } else {
                ContentFit::Cover
            })
            .width(Length::Fill)
            .border_radius(corner)
            .height(Length::Fill)
            .into(),
        Some(Art::Svg(handle)) => {
            container(svg(handle.clone()).width(width / 2.0).height(width / 2.0))
                .center(Length::Fill)
                .into()
        }
        None => container(
            column![
                svg(crate::icons::cross())
                    .width(tokens::AVATAR)
                    .height(tokens::AVATAR)
                    .opacity(tokens::FALLBACK_MARK[0]),
                text(name.to_owned())
                    .size(tokens::TYPE_20)
                    .font(tokens::face(850))
                    .line_height(iced::widget::text::LineHeight::Relative(1.15))
                    .color(tokens::FALLBACK_FG)
                    .center(),
            ]
            .spacing(tokens::FALLBACK_GAP)
            .align_x(iced::Alignment::Center),
        )
        .padding(tokens::SPACE_3)
        .center(Length::Fill)
        .into(),
    };
    let (start, end) = if square {
        (tokens::ICON_START, tokens::ICON_END)
    } else if art.is_none() {
        (tokens::FALLBACK_START, tokens::FALLBACK_END)
    } else {
        (tokens::COVER_START, tokens::COVER_END)
    };
    let fill = iced::gradient::Linear::new(iced::Degrees(145.))
        .add_stop(0., start)
        .add_stop(1., end);
    // Only the Cover fit can bleed beyond the portrait. The generated
    // 2:3 fallback already fits the full box and has its own ground.
    let crop = match art {
        Some(Art::Image(image::Handle::Rgba { width, height, .. })) => {
            u64::from(*width) * 10 != u64::from(*height) * 7
        }
        Some(Art::Image(_)) => true,
        _ => false,
    };
    container(super::motion::layer(
        content,
        if crop {
            super::motion::Effect::Portrait
        } else {
            super::motion::Effect::Artwork
        },
    ))
    .width(width)
    .height(height)
    .clip(true)
    .style(move |_| container::Style {
        background: Some(fill.into()),
        border: Border {
            radius: corner.into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .into()
}

/// A tag on a cover: an icon, text or both on a dark glass ground.
pub fn tag<'a, M: 'a>(
    icon: Option<&str>,
    label: Option<String>,
    ink: iced::Color,
) -> Element<'a, M> {
    let mut line = row![]
        .spacing(tokens::SPACE_1)
        .align_y(iced::Alignment::Center);
    if let Some(icon) = icon {
        line = line.push(super::icon(
            icon,
            if label.is_none() {
                tokens::TYPE_16
            } else {
                tokens::TYPE_14
            },
            ink,
        ));
    }
    if let Some(label) = label {
        line = line.push(
            text(label)
                .size(tokens::TYPE_12)
                .font(tokens::face(750))
                .color(ink),
        );
    }
    container(line)
        .padding([0., tokens::SPACE_2])
        .center_y(tokens::TYPE_28)
        .style(|_| container::Style {
            shadow: tokens::TAG_SHADOW,
            ..pill(tokens::TAG_BG)
        })
        .into()
}

/// A round ground with the thin edge of what lies on a cover.
fn pill(ground: iced::Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(ground)),
        border: Border {
            radius: tokens::RADIUS_ROUND.into(),
            color: tokens::TAG_EDGE,
            width: tokens::LINE,
        },
        ..Default::default()
    }
}

/// The source logos with `+N` for the variants not shown: one store lies on the cover itself, two
/// lie on one see-through dark ground.
pub fn source_tag<'a, M: 'a>(icons: &[&'static str], width: f32, more: usize) -> Element<'a, M> {
    let tag = ((width * 0.16 / tokens::SPACE_1).round() * tokens::SPACE_1)
        .clamp(tokens::TYPE_28, tokens::SPACE_8);
    let size = tag - tokens::SPACE_1;
    let mut line = icons.iter().fold(
        row![]
            .spacing(tokens::SPACE_1)
            .align_y(iced::Alignment::Center),
        |line, icon| {
            line.push(super::motion::layer(
                svg(source_logo(icon)).width(size).height(size),
                super::motion::Effect::SourceMark(icon),
            ))
        },
    );
    if more > 0 {
        line = line.push(
            text(format!("+{more}"))
                .font(tokens::face(750))
                .size(tokens::TYPE_12)
                .color(tokens::DARK.fg),
        );
    }
    let several = icons.len() > 1;
    container(line)
        .padding([
            0.,
            if several {
                tokens::SPACE_1
            } else {
                tokens::SEGMENT_GAP
            },
        ])
        .center_y(tag)
        .style(move |_| {
            if several {
                pill(tokens::MARKS_BG)
            } else {
                container::Style::default()
            }
        })
        .into()
}

/// `GameTitle`: the game's name as a heading.
// shortcut: the name only; the chosen logo (`logo` art) comes with the game page's art loading (group 3).
pub fn game_title<'a, M: 'a>(name: String, size: f32, palette: Palette) -> Element<'a, M> {
    row![
        super::motion::baseline(
            text(name)
                .size(size)
                .font(tokens::GAME_FONT)
                .shaping(iced::widget::text::Shaping::Advanced)
                .color(palette.fg),
            tokens::LINE
        ),
        Space::new().width(Length::Shrink),
    ]
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_store_mark_can_be_seen() {
        let p = tokens::DARK;
        for icon in [
            "steam",
            "epicgames",
            "gog",
            "amazon",
            "kytyps5",
            "astroport",
            "mygs",
            "other",
        ] {
            let mark = container(source_mark(icon, 64.))
                .style(move |_| container::Style::default().background(p.surface));
            let mut stage = crate::test_support::Stage::new(iced::Size::new(64., 64.));
            let shot = stage.shot::<()>(mark.into(), 0., None).0;
            let light = |c: iced::Color| c.relative_luminance() + 0.05;
            let ground = light(p.surface);
            let seen = shot.pixels().filter(|pixel| {
                let [r, g, b, _] = pixel.0;
                let ink = light(iced::Color::from_rgb8(r, g, b));
                ink.max(ground) / ink.min(ground) >= 2.
            });
            assert!(seen.count() > 100, "{icon}");
        }
    }

    fn on_white(icons: &[&'static str], more: usize) -> ::image::RgbaImage {
        let cover = container(source_tag::<()>(icons, tokens::TILE_WIDTH, more))
            .style(|_| container::Style::default().background(iced::Color::WHITE));
        let mut stage = crate::test_support::Stage::new(iced::Size::new(120., 40.));
        stage.shot::<()>(cover.into(), 0., None).0
    }

    #[test]
    fn the_plain_controller_shows_on_a_white_cover() {
        let (shot, page) = (on_white(&["other"], 0), tokens::DARK.bg.into_rgba8());
        let dark = |p: &&::image::Rgba<u8>| p.0 != page && p[0] < 170;
        let seen = shot.pixels().filter(dark).count();
        assert!(seen > 60, "{seen}");
    }

    #[test]
    fn only_the_marks_of_two_stores_have_a_ground() {
        // Pixels of the ground over a white cover. Names without a logo of ours have no shadow.
        let ground = |icons: &[&'static str], more| {
            let shot = on_white(icons, more);
            let c = tokens::MARKS_BG;
            let want = [c.r, c.g, c.b].map(|v| (v * c.a + 1. - c.a) * 255.);
            let near =
                |p: &::image::Rgba<u8>| (0..3).all(|i| (f32::from(p[i]) - want[i]).abs() < 3.);
            shot.pixels().filter(|p| near(p)).count()
        };
        assert_eq!(ground(&["one"], 0), 0);
        assert!(ground(&["one", "two"], 0) > 200);
        assert!(ground(&["one", "two"], 1) > 200);
    }

    #[test]
    fn only_image_data_urls_become_pictures() {
        assert!(matches!(
            Art::from_data_url("data:image/png;base64,AAAA"),
            Some(Art::Image(_))
        ));
        assert!(matches!(
            Art::from_data_url("data:image/svg+xml;base64,PHN2Zy8+"),
            Some(Art::Svg(_))
        ));
        assert!(Art::from_data_url("https://example.com/a.png").is_none());
        assert!(Art::from_data_url("data:text/html;base64,AAAA").is_none());
        assert!(Art::from_data_url("data:image/png;base64,%%%").is_none());
    }
}
