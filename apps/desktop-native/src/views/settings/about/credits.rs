//! Measure the About actions with the same faces used to render them. Each
//! flex line is centred independently, with a separate row for MyGS.
use super::{PREFIX, WIDTH, t};
use crate::{focus::Rect, i18n};
use iced::{
    Font, Size,
    advanced::{
        graphics,
        text::{self, Paragraph as _},
    },
};
use std::{borrow::Cow, sync::OnceLock};

pub(crate) const HEADING: Font = Font::with_name("Nunito Sans AboutHeading");
pub(crate) const LABEL: Font = Font::with_name("Nunito Sans AboutLabel");
pub(crate) const CREDIT: Font = Font::with_name("Nunito Sans AboutCredit");

pub(super) fn measure(content: &str, font: Font, size: f32) -> f32 {
    graphics::text::Paragraph::with_text(text::Text {
        content,
        font,
        size: size.into(),
        bounds: Size::INFINITE,
        line_height: Default::default(),
        align_x: Default::default(),
        align_y: iced::alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: text::Wrapping::None,
    })
    .min_bounds()
    .width
}

macro_rules! license {
    ($file:literal) => {
        include_str!(concat!("../../../../assets/licenses/", $file, ".txt"))
    };
}
pub const CREDITS: [(&str, &str, &str); 4] = [
    ("Lucide", "ISC", license!("lucide")),
    ("Nunito Sans", "OFL-1.1", license!("nunito-sans")),
    (
        "Xalia",
        "MIT",
        include_str!("../../../../../../mss/mynav/LICENSE-Xalia"),
    ),
    ("MyGS", "MIT", license!("mygs")),
];
const COUNT: usize = super::OWN_LICENSE;

pub(crate) fn notice(index: usize, language: i18n::Language) -> Vec<String> {
    let (name, _, body) = CREDITS[index];
    let mut lines = super::paragraphs(body);
    if name == "Xalia" {
        lines.insert(0, i18n::t(language, "about.mynavCredit"));
    }
    lines
}

pub fn widths() -> &'static [f32; COUNT] {
    static WIDTHS: OnceLock<[f32; COUNT]> = OnceLock::new();
    WIDTHS.get_or_init(|| {
        {
            let mut system = graphics::text::font_system()
                .write()
                .expect("About font system");
            for data in [
                include_bytes!("NunitoSans-AboutHeading.ttf").as_slice(),
                include_bytes!("NunitoSans-AboutLabel.ttf").as_slice(),
                include_bytes!("NunitoSans-AboutCredit.ttf").as_slice(),
            ] {
                system.load_font(Cow::Borrowed(data));
            }
        }
        std::array::from_fn(|i| {
            let (name, license, _) = CREDITS[i];
            measure(name, CREDIT, t::TYPE_14)
                + measure(license, t::FONT_SEMIBOLD, t::TYPE_12)
                + t::SPACE_2
                + 2. * t::SPACE_3
        })
    })
}

pub fn lines(width: f32) -> Vec<std::ops::Range<usize>> {
    wrap(widths(), width, t::SPACE_1)
}

pub(super) fn wrap(items: &[f32], width: f32, gap: f32) -> Vec<std::ops::Range<usize>> {
    let mut start = 0;
    let mut used = 0.;
    let mut output = Vec::new();
    for (i, w) in items.iter().enumerate() {
        if i > start && used + gap + w > width {
            output.push(start..i);
            used = 0.;
            start = i;
        }
        used += w + if i == start { 0. } else { gap };
    }
    if !items.is_empty() {
        output.push(start..items.len());
    }
    output
}

pub fn layout(
    x: f32,
    bottom: f32,
    available: f32,
    language: i18n::Language,
) -> Vec<(String, Rect, &'static str)> {
    // The shared workspace has already removed the rail, gutters and field padding.
    let width = available.min(WIDTH);
    let center = x + available / 2.;
    let lines = lines(width);
    let footer = bottom - t::SPACE_8 - t::TYPE_12 * 1.65 - t::SPACE_3 - t::BUTTON_HEIGHT;
    let mut top =
        footer - t::SPACE_8 + t::SPACE_1 - lines.len() as f32 * (t::SPACE_10 + t::SPACE_1);
    let mut items = Vec::with_capacity(CREDITS.len());
    for line in lines {
        let span =
            widths()[line.clone()].iter().sum::<f32>() + (line.len() - 1) as f32 * t::SPACE_1;
        let mut left = center - span / 2.;
        for i in line {
            let w = widths()[i];
            items.push((
                format!("{PREFIX}{i}"),
                Rect::new(left, top, w, t::SPACE_10),
                "about-credits",
            ));
            left += w + t::SPACE_1;
        }
        top += t::SPACE_10 + t::SPACE_1;
    }
    let w = measure(
        &i18n::t(language, "about.license"),
        t::FONT_BOLD,
        t::TYPE_14,
    ) + 2. * (t::BUTTON_PAD + t::LINE);
    items.push((
        format!("{PREFIX}{COUNT}"),
        Rect::new(center - w / 2., footer, w, t::BUTTON_HEIGHT),
        "about-footer",
    ));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xalia_credit_explains_mynav_and_includes_the_original_notice() {
        let index = CREDITS.iter().position(|c| c.0 == "Xalia").unwrap();
        assert_eq!(CREDITS[index].1, "MIT");
        for language in [i18n::Language::En, i18n::Language::Ar] {
            let body = notice(index, language);
            for word in ["Xalia", "MyNav", "GUDL"] {
                assert!(body[0].contains(word));
            }
            assert_eq!(&body[1..], super::super::paragraphs(CREDITS[index].2));
            assert!(body.iter().any(|s| s == "Copyright (c) 2022 Esme Povirk"));
        }
    }

    #[test]
    fn unequal_buttons_are_centered_on_every_line_and_keep_their_dom_order() {
        for viewport in [800., 920., 1280.] {
            let (inset, rail, gap, _) = super::super::super::workspace::geometry(viewport);
            let x = inset + rail + gap + 6.;
            let available = viewport - t::GRID_SCROLLBAR - inset - x - 6.;
            let entries = layout(x, 716., available, i18n::Language::En);
            let lines = lines(available.min(WIDTH));
            if viewport == 1280. {
                assert_eq!(lines.len(), 1);
            }
            assert_eq!(entries.len(), CREDITS.len());
            for line in lines {
                let first = entries[line.start].1;
                let last = entries[line.end - 1].1;
                assert!((first.left + last.left + last.width - x * 2. - available).abs() < 0.01);
                for i in line {
                    assert_eq!(entries[i].0, format!("{PREFIX}{i}"));
                    let rect = entries[i].1;
                    assert_eq!(rect.top, first.top);
                    assert_eq!(rect.width, widths()[i]);
                    if i > 0 && rect.top == entries[i - 1].1.top {
                        let prev = entries[i - 1].1;
                        assert!((rect.left - prev.left - prev.width - t::SPACE_1).abs() < 0.01);
                    }
                }
            }
            assert!((entries[COUNT].1.top - 608.125).abs() < 1.);
            assert!((entries[COUNT - 1].1.top - 536.125).abs() < 1.);
        }
    }
}
