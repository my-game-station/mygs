//! The join pick's number circles. The approver's three take a press; the requester's one is
//! the same shape, shown only.
use super::motion::{Effect, animate};
use crate::tokens::{self, Palette};
use iced::widget::{container, text};
use iced::{Border, Element};

fn digits<'a, M: 'a>(number: u8, ink: iced::Color) -> Element<'a, M> {
    text(format!("{number:02}"))
        .size(tokens::TYPE_MATCH)
        .font(tokens::face(750))
        .color(ink)
        .into()
}

/// One of the approver's choices. `lit` is focus or hover; `picked` is the one sent.
pub fn choice<'a, M: Clone + 'static>(
    number: u8,
    lit: bool,
    picked: bool,
    dim: bool,
    palette: Palette,
    on_press: Option<M>,
) -> Element<'a, M> {
    let size = tokens::MATCH_CIRCLE;
    let ink = if picked {
        palette.on_accent
    } else {
        palette.fg
    };
    let face = container(digits(number, ink)).center(size);
    let button = crate::accessibility::button(face)
        .name(move || format!("{number:02}"))
        .padding(0)
        .width(size)
        .height(size)
        .on_press_maybe(on_press)
        .style(move |_, _| iced::widget::button::Style {
            background: Some(
                if picked {
                    palette.accent
                } else if dim {
                    palette.raised.scale_alpha(tokens::DISABLED)
                } else {
                    palette.raised
                }
                .into(),
            ),
            border: Border {
                radius: tokens::RADIUS_ROUND.into(),
                width: tokens::LINE,
                color: palette.line,
            },
            text_color: palette.fg,
            ..Default::default()
        });
    animate(
        button,
        Effect::Circle(picked),
        lit,
        true,
        iced::Color::TRANSPARENT,
    )
}

/// The requester's number: the same circle, larger, in the accent tint, not a control.
pub fn shown<'a, M: 'a>(number: u8, palette: Palette) -> Element<'a, M> {
    let size = tokens::MATCH_CIRCLE_SHOWN;
    container(digits(number, palette.fg))
        .center(size)
        .style(move |_| container::Style {
            background: Some(palette.accent_soft.into()),
            border: Border {
                radius: tokens::RADIUS_ROUND.into(),
                width: tokens::LINE,
                color: palette.accent,
            },
            ..Default::default()
        })
        .into()
}
