//! The component library. Components take values and
//! messages in and never read the app state.
/// Keeps the control's id in the accessibility tree. The adapter
/// delegates layout, events and drawing without adding a layout node.
pub(crate) fn bound<'a, M: 'a>(key: &str, content: iced::Element<'a, M>) -> iced::Element<'a, M> {
    named(key, "", content)
}

/// `bound`, for a control that `motion::follow` finds by its key and keeps in view.
pub(crate) fn found<'a, M: 'a>(
    key: &str,
    content: impl Into<iced::Element<'a, M>>,
) -> iced::Element<'a, M> {
    let content = iced::widget::container(content).id(key.to_owned());
    bound(key, content.into())
}

/// The field caption is distinct from the editable value.
pub(crate) fn named<'a, M: 'a>(
    key: &str,
    caption: &str,
    content: iced::Element<'a, M>,
) -> iced::Element<'a, M> {
    crate::accessibility::mark(content, || crate::accessibility::Spec {
        key: Some(key.to_owned()),
        ..crate::accessibility::Spec::new(accesskit::Role::GenericContainer, caption)
    })
}

pub mod badge;
pub mod banner;
pub mod button;
pub mod cover;
pub mod dialog;
pub mod empty;
pub mod entry;
pub mod game_card;
pub mod hints;
pub(crate) mod lift;
pub mod line;
pub mod loading;
pub mod locked;
pub mod mirror;
pub mod notification;
pub mod number;
pub mod page;
pub mod progress;
pub mod qr;
pub mod row;
pub mod start_picture;
pub mod sweep;
pub mod tile;
pub mod tilt;

use crate::focus::Direction;
use crate::{i18n, icons, tokens};
use iced::widget::{Row, Svg, svg};
use iced::{Color, Element};

/// Whether the window is mirrored.
pub fn rtl() -> bool {
    i18n::direction(i18n::current()) == i18n::Direction::Rtl
}

fn arabic(words: &str) -> bool {
    words
        .chars()
        .any(|c| matches!(c, '\u{0600}'..='\u{06ff}' | '\u{0750}'..='\u{077f}'))
}

/// Words in a mirrored window. A line reads in the direction of its first letter, so an
/// Arabic sentence that opens with a Latin name gets an invisible right-to-left mark first.
pub fn words(text: impl Into<String>) -> String {
    marked(text.into(), rtl())
}

fn marked(mut text: String, rtl: bool) -> String {
    if rtl && arabic(&text) {
        text.insert(0, '\u{200f}');
    }
    text
}

/// `font` for `words`. A face with its weight in its name has no Arabic, and what stands in for it
/// is found by weight, so Arabic asks for the bold face.
pub fn heading_font(words: &str, font: iced::Font) -> iced::Font {
    if arabic(words) {
        tokens::FONT_BOLD
    } else {
        font
    }
}

/// The face of a title of 28 px. The system's letters stand in for those that MyGS Display does not
/// have, and are found by weight: many systems have them in bold and few in heavy.
pub fn display(words: &str) -> iced::Font {
    let own = |c: char| matches!(c, '\0'..='\u{ff}' | '\u{2000}'..='\u{203a}');
    if words.chars().all(own) {
        tokens::DISPLAY
    } else {
        tokens::DISPLAY_BOLD
    }
}

/// A picture baked with `pad` of glow or shadow on every side, which lies outside the box of
/// `size` that the layout sees.
pub fn spill<'a, M: 'a>(
    picture: iced::widget::image::Handle,
    size: iced::Size,
    pad: f32,
) -> Element<'a, M> {
    let whole = iced::widget::image(picture)
        .width(size.width + 2. * pad)
        .height(size.height + 2. * pad)
        .content_fit(iced::ContentFit::Fill);
    // A negative padding gives the picture its whole room; `pin` would press it into the box.
    iced::widget::container(whole)
        .width(size.width)
        .height(size.height)
        .padding(-pad)
        .into()
}

/// Words on several lines keep to the side where a line starts, also when they are Latin. Arabic
/// ones do so by themselves; when asked to, iced 0.14 draws a single line of them outside its box
/// (`graphics::text::align` skips the second layout such a line needs).
pub fn start(words: &str) -> iced::widget::text::Alignment {
    if rtl() && !arabic(words) {
        iced::widget::text::Alignment::Right
    } else {
        Default::default()
    }
}

/// How wide and high `words` are drawn within `width`.
pub fn measure(words: &str, font: iced::Font, size: f32, line: f32, width: f32) -> iced::Size {
    use iced::advanced::text::{self, Paragraph as _};
    iced::advanced::graphics::text::Paragraph::with_text(text::Text {
        content: words,
        font,
        size: size.into(),
        bounds: iced::Size::new(width, f32::INFINITY),
        line_height: text::LineHeight::Relative(line),
        align_x: Default::default(),
        align_y: iced::alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: text::Wrapping::default(),
    })
    .min_bounds()
}

/// The way things move along the line: 1 to the right, -1 in a mirrored window.
pub fn ahead() -> f32 {
    if rtl() { -1. } else { 1. }
}

/// The angle of a ground that is coloured where a line starts.
pub fn slant(degrees: f32) -> iced::Degrees {
    iced::Degrees(degrees * ahead())
}

/// How far a switch's knob is from where its box lies, `on` from 0 to 1. In a mirrored window
/// "on" is at the left, as "next" is.
pub(crate) fn knob(on: f32) -> f32 {
    on * ahead() * tokens::SWITCH_KNOB
}

/// Which way Left and Right step a value. `App::navigate` has swapped the two in a mirrored
/// window, where the arrow at the left is the next one.
pub fn steps(direction: Direction) -> Option<i32> {
    match direction {
        Direction::Left => Some(-1),
        Direction::Right => Some(1),
        _ => None,
    }
}

/// A value between its two arrows, each made by `arrow` from an icon and its step.
pub fn stepper<'a, M: 'a, A: Into<Element<'a, M>>, By: From<i8>>(
    value: impl Into<Element<'a, M>>,
    arrow: impl Fn(&'static str, By) -> A,
) -> Row<'a, M> {
    Row::with_children([
        arrow("chevron-left", By::from(-1)).into(),
        value.into(),
        arrow("chevron-right", By::from(1)).into(),
    ])
    .align_y(iced::Alignment::Center)
}

/// `words` on one line no wider than `width`, with an ellipsis when they are cut.
pub fn elide(words: &str, font: iced::Font, size: f32, width: f32) -> String {
    shorten(words, |words| {
        measure(words, font, size, 1., f32::INFINITY).width <= width
    })
}

/// `words`, or as much of them as `fits` together with an ellipsis.
pub fn shorten(words: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(words) {
        return words.to_owned();
    }
    let end = fitting(words, |piece| fits(&format!("{piece}…")));
    format!("{}…", words[..end].trim_end())
}

/// Where the longest piece from the start of `words` that `fits` ends.
fn fitting(words: &str, fits: impl Fn(&str) -> bool) -> usize {
    let ends: Vec<_> = words.char_indices().map(|(at, _)| at).collect();
    let more = ends.partition_point(|end| fits(words[..*end].trim_end()));
    ends[..more].last().copied().unwrap_or(0)
}

/// Icons that point along the line turn round in a mirrored window (Back, drill-in, paging).
fn turned(name: &str, rtl: bool) -> &str {
    match name {
        "arrow-left" if rtl => "arrow-right",
        "arrow-right" if rtl => "arrow-left",
        "chevron-left" if rtl => "chevron-right",
        "chevron-right" if rtl => "chevron-left",
        _ => name,
    }
}

/// A registry icon in one colour, `size` a token.
pub fn icon<'a>(name: &str, size: f32, ink: Color) -> Svg<'a> {
    let handle = icons::known(turned(name, rtl()));
    glyph(handle, size, ink)
}

/// The app's own icon, the blue box.
pub fn app_icon<'a>(size: f32) -> Svg<'a> {
    svg(icons::app_icon()).width(size).height(size)
}

/// It as a notification's picture.
pub fn app_art() -> &'static cover::Art {
    static ART: std::sync::LazyLock<cover::Art> =
        std::sync::LazyLock::new(|| cover::Art::Svg(icons::app_icon()));
    &ART
}

pub fn glyph<'a>(handle: svg::Handle, size: f32, ink: Color) -> Svg<'a> {
    svg(handle)
        .width(size)
        .height(size)
        .style(move |_, _| svg::Style { color: Some(ink) })
}

/// The default icon size beside a row's text.
pub const ICON: f32 = tokens::ICON;

#[cfg(test)]
mod tests {
    #[test]
    fn a_title_is_heavy_unless_it_has_letters_of_another_font() {
        for own in ["Settings", "Fernport: Édition", "“Port”…", "42%"] {
            assert_eq!(super::display(own), super::tokens::DISPLAY, "{own}");
        }
        for other in ["الإعدادات", "Fernport الإعدادات", "ポート", "Łódź"] {
            assert_eq!(
                super::display(other),
                super::tokens::DISPLAY_BOLD,
                "{other}"
            );
        }
    }

    #[test]
    fn an_arabic_line_that_opens_with_a_latin_name_reads_from_the_right() {
        let marked = |text: &str, rtl| super::marked(text.into(), rtl);
        assert!(marked("OPPO يريد", true).starts_with('\u{200f}'));
        assert_eq!(marked("OPPO Reno11", true), "OPPO Reno11");
        assert_eq!(marked("OPPO يريد", false), "OPPO يريد");
    }

    #[test]
    fn a_baked_picture_spills_evenly_over_its_box() {
        let picture = iced::widget::image::Handle::from_rgba(1, 1, vec![0; 4]);
        let spilt = super::spill::<()>(picture, iced::Size::new(160., 213.), 72.);
        let [outer, inner] = crate::input::layout_boxes(spilt)[..] else {
            panic!("a box and its picture")
        };
        assert_eq!((outer.width, outer.height), (160., 213.));
        assert_eq!((inner.x, inner.y), (-72., -72.));
        assert_eq!((inner.width, inner.height), (304., 357.));
    }

    #[test]
    fn a_knob_ends_at_the_side_that_means_on() {
        let ends = |language| {
            crate::i18n::open(language);
            [0., 1.].map(|on| super::knob(on) / crate::tokens::SWITCH_KNOB)
        };
        assert_eq!(ends(crate::i18n::Language::En), [0., 1.]);
        assert_eq!(ends(crate::i18n::Language::Ar), [0., -1.]);
    }

    #[test]
    fn a_line_that_is_too_long_ends_in_an_ellipsis_and_fits() {
        let font = crate::tokens::FONT;
        let wide = |words: &str| super::measure(words, font, 20., 1., f32::INFINITY).width;
        let elide = |words: &str, width| super::elide(words, font, 20., width);
        assert_eq!(elide("Portal", 500.), "Portal");
        let long = "Ein sehr langer Titel für ein Spiel ".repeat(4);
        let cut = elide(&long, 200.);
        assert!(cut.ends_with('…') && wide(&cut) <= 200., "{cut}");
        assert!(wide(&cut) > 150., "more would have fitted: {cut}");
        assert_eq!(elide(&long, 0.), "…");
    }

    #[test]
    fn only_icons_along_the_line_turn_and_only_right_to_left() {
        assert_eq!(super::turned("chevron-right", true), "chevron-left");
        assert_eq!(super::turned("arrow-left", true), "arrow-right");
        for (name, rtl) in [
            ("chevron-right", false),
            ("chevron-down", true),
            ("arrow-left-right", true),
        ] {
            assert_eq!(super::turned(name, rtl), name);
        }
        for name in ["arrow-left", "arrow-right", "chevron-left", "chevron-right"] {
            assert!(crate::icons::handle(super::turned(name, true)).is_some());
        }
    }
}
pub mod card;
pub mod cards;
pub mod category;
pub mod choice;
mod composite;
pub(crate) use composite::Surface;
pub mod field;
pub mod motion;
pub mod scroll;
pub mod search;
pub mod slide_left;
pub mod slider;
