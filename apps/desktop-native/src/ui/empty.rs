//! `ui/Empty.svelte`: one short line and, when there is something to do, one action; the
//! action is the screen's first focus. `ui/Skeleton.svelte` placeholders sit here too.
use crate::tokens::{self, Palette};
use iced::widget::{Space, column, container, row, text};
use iced::{Border, Element, Length};

pub fn empty<'a, M: Clone + 'static>(
    icon: &str,
    line: String,
    action: Option<(&str, String, M)>,
    lit: bool,
    palette: Palette,
) -> Element<'a, M> {
    card(icon, line, action, lit, palette, tokens::EMPTY_MIN)
}

/// `empty` in a card of its own `height`, where a page has less room.
pub fn card<'a, M: Clone + 'static>(
    icon: &str,
    line: String,
    action: Option<(&str, String, M)>,
    lit: bool,
    palette: Palette,
    height: f32,
) -> Element<'a, M> {
    let mut body = column![
        super::glyph(
            crate::icons::styled(icon, "1.2", false),
            tokens::EMPTY_ICON,
            palette.muted
        ),
        super::motion::baseline(
            text(line)
                .size(tokens::TYPE_20)
                .font(tokens::EMPTY_FONT)
                .shaping(text::Shaping::Advanced)
                .line_height(iced::Pixels(tokens::ITEM_NORMAL_LINE))
                .color(palette.fg),
            tokens::LINE
        ),
    ]
    .spacing(tokens::SPACE_5)
    .align_x(iced::Alignment::Center);
    if let Some((key, label, message)) = action {
        body = body.push(super::found(
            key,
            super::button::plain(label, None, true, lit, palette, message),
        ));
    }
    container(body)
        .center_x(Length::Fill)
        .padding(tokens::SPACE_8)
        .center_y(height)
        .style(move |_| container::Style {
            background: Some(palette.empty.into()),
            border: Border {
                color: palette.empty_line,
                width: tokens::LINE,
                radius: tokens::RADIUS_CARD.into(),
            },
            ..Default::default()
        })
        .into()
}

/// A loading placeholder of `width` by `height` (`Skeleton`).
pub fn skeleton<'a, M: 'a>(width: f32, height: f32, palette: Palette) -> Element<'a, M> {
    super::motion::layer(
        Space::new().width(width).height(height),
        super::motion::Effect::PulseFill(palette.raised, tokens::RADIUS_CONTROL),
    )
}

/// How high an error line is.
pub const ERROR_HEIGHT: f32 = tokens::BUTTON_HEIGHT + 2. * tokens::SPACE_2;
/// The room at both ends of an error line.
pub const ERROR_PAD: f32 = tokens::TYPE_14 + tokens::LINE;

/// What went wrong and, at the end of the line, the one button that may mend it.
pub fn error_line<'a, M: 'a>(message: String, fix: Option<Element<'a, M>>) -> Element<'a, M> {
    let words = text(super::words(message.clone()))
        .size(tokens::TYPE_14)
        .shaping(text::Shaping::Advanced)
        .color(tokens::ERROR_INK)
        .align_x(super::start(&message))
        .width(Length::Fill);
    let words = crate::accessibility::alert(words, || message);
    let line = row![words]
        .extend(fix)
        .spacing(tokens::SPACE_4)
        .align_y(iced::Alignment::Center);
    container(line)
        .padding([0., ERROR_PAD])
        .center_y(ERROR_HEIGHT)
        .style(|_| error_ground())
        .into()
}

fn error_ground() -> container::Style {
    container::Style {
        background: Some(tokens::ERROR_BG.into()),
        border: Border {
            color: tokens::ERROR_EDGE,
            width: tokens::LINE,
            radius: tokens::RADIUS_CARD.into(),
        },
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::widget::{column, scrollable};

    /// Whatever holds it: a row or a page of its own, or a page that scrolls.
    #[test]
    fn the_card_of_an_empty_page_keeps_its_height() {
        let card = || {
            let action = Some(("open", "Open".to_owned(), ()));
            empty("library", "No games".into(), action, false, tokens::DARK)
        };
        let height = |view: Element<'_, ()>| {
            let boxes = crate::input::layout_boxes(view);
            boxes.iter().any(|b| b.height == tokens::EMPTY_MIN)
        };
        assert!(height(card()));
        assert!(height(container(card()).padding(tokens::SPACE_8).into()));
        assert!(height(scrollable(column![card()]).into()));
    }
}
