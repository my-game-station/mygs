//! One change of a recomp's release: each value beside its caption. The values are text from
//! outside, drawn as they are and wrapped inside the card.
use crate::state::recomp_changes::{Card, Line};
use crate::tokens::{self, Palette};
use crate::ui;
use iced::advanced::text::Paragraph as _;
use iced::widget::{column, container, row, text};
use iced::{Border, Element, Font, Length, Size};

const PAD: f32 = tokens::SPACE_3;
/// The room of a caption, and of the one before the project's name.
pub const CAPTION: f32 = tokens::SPACE_12 + tokens::SPACE_3;
const LINE: f32 = 1.3;
/// How high a part may be: at 800 x 560 a window's body shows a little more, also below a title
/// of two lines.
pub const PART: f32 = 19. * tokens::SPACE_3;

/// How high `words` are, wrapped within `width`.
fn wrapped_height(words: &str, font: Font, size: f32, line: f32, width: f32) -> f32 {
    iced::advanced::graphics::text::Paragraph::with_text(iced::advanced::text::Text {
        content: words,
        font,
        size: size.into(),
        bounds: Size::new(width, f32::INFINITY),
        line_height: text::LineHeight::Relative(line),
        align_x: Default::default(),
        align_y: iced::alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: text::Wrapping::WordOrGlyph,
    })
    .min_bounds()
    .height
}

/// How high each line of the card is at `width`, with the gap above it.
fn lines(card: &Card, width: f32) -> impl Iterator<Item = f32> {
    let room = width - 2. * PAD - CAPTION - tokens::SPACE_2;
    card.lines.iter().map(move |(_, value)| {
        let value = value.as_deref().unwrap_or_default();
        let value = wrapped_height(value, tokens::FONT, tokens::TYPE_12, LINE, room);
        tokens::SPACE_1 + value.max(tokens::TYPE_12 * LINE)
    })
}

/// The card's height at `width`, or a little more.
pub fn height(card: &Card, width: f32) -> f32 {
    2. * PAD * card.ends.len() as f32 + lines(card, width).sum::<f32>()
}

/// Where each part of the card ends that the focus stops at, so that all of a card higher than
/// the smallest window can be read.
pub fn ends(card: &Card, width: f32) -> Vec<usize> {
    let (mut ends, mut high) = (Vec::new(), 2. * PAD);
    for (at, line) in lines(card, width).enumerate() {
        if high + line > PART && high > 2. * PAD {
            ends.push(at);
            high = 2. * PAD;
        }
        high += line;
    }
    ends.push(card.lines.len());
    ends
}

fn words<'a, M: 'a>(words: String, font: Font, size: f32, ink: iced::Color) -> Element<'a, M> {
    text(words)
        .size(size)
        .font(font)
        .line_height(text::LineHeight::Relative(LINE))
        .shaping(text::Shaping::Advanced)
        .wrapping(text::Wrapping::WordOrGlyph)
        .color(ink)
        .into()
}

/// The focus key of a part of the card with this key.
pub fn part_key(card: &str, part: usize) -> String {
    format!("{card}:{part}")
}

/// `focus` is the key with the pad's focus: it lights a part, and the window keeps that in view.
pub fn change_card<'a, M: 'a>(
    card: &Card,
    key: &str,
    focus: Option<&str>,
    p: Palette,
) -> Element<'a, M> {
    let starts = std::iter::once(0).chain(card.ends.iter().copied());
    let parts = starts.zip(&card.ends).enumerate().map(|(i, (start, end))| {
        let key = part_key(key, i);
        let lit = focus == Some(key.as_str());
        ui::found(&key, part(&card.lines[start..*end], lit, p))
    });
    container(column(parts))
        .width(Length::Fill)
        // The project's own words are only read.
        .style(move |_| ui::row::plain(ui::row::Ground::Fixed, p))
        .into()
}

fn part<'a, M: 'a>(lines: &[Line], lit: bool, p: Palette) -> Element<'a, M> {
    let mut content = column![].spacing(tokens::SPACE_1);
    for (caption, value) in lines {
        let caption = words(caption.clone(), tokens::FONT, tokens::TYPE_12, p.muted);
        content = content.push(match value {
            Some(value) => row![
                container(caption).width(CAPTION),
                container(words(value.clone(), tokens::FONT, tokens::TYPE_12, p.fg))
                    .width(Length::Fill),
            ]
            .spacing(tokens::SPACE_2)
            .into(),
            None => caption,
        });
    }
    let none = iced::Color::TRANSPARENT;
    // As in a row: the tint of focus lies on the darker ground.
    let content = container(content)
        .width(Length::Fill)
        .padding(PAD)
        .style(move |_| container::Style {
            background: lit.then_some(p.surface.into()),
            border: Border::default().rounded(tokens::RADIUS_CONTROL),
            ..Default::default()
        });
    let content = ui::motion::animate(content, ui::motion::Effect::Row, lit, false, none);
    crate::accessibility::mark(content, || {
        crate::accessibility::Spec::new(accesskit::Role::ListItem, spoken(lines))
    })
}

fn spoken(lines: &[Line]) -> String {
    let lines = lines.iter().map(|(caption, value)| match value {
        Some(value) if caption.is_empty() => value.clone(),
        Some(value) => format!("{caption}: {value}"),
        None => caption.clone(),
    });
    lines.collect::<Vec<_>>().join("\n")
}
