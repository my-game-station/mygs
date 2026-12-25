//! CountBadge and Pill are display-only, including when embedded in a button.
use crate::tokens::{self, Palette};
use iced::{
    Border, Color, Element,
    widget::{Space, container, row, text},
};

#[derive(Clone, Copy)]
pub enum Count {
    Utility,
    Section,
    List,
}
pub fn badge<'a, M: 'a>(value: usize, look: Count, p: Palette) -> Element<'a, M> {
    let (bg, ink, h, pad, weight) = match look {
        Count::Utility => (
            p.accent,
            p.on_accent,
            tokens::TYPE_14,
            tokens::NAV_INDICATOR,
            800,
        ),
        Count::Section => (
            tokens::SECTION_COUNT,
            p.muted,
            tokens::SECTION_BADGE_HEIGHT,
            tokens::SPACE_2,
            700,
        ),
        Count::List => (p.track, p.fg, tokens::SWATCH, tokens::SPACE_2, 800),
    };
    container(
        text(value.to_string())
            .size(tokens::TYPE_11)
            .font(tokens::face(weight))
            .wrapping(text::Wrapping::None)
            .color(ink),
    )
    .padding([0., pad])
    .center_y(h)
    .style(move |_| round(bg))
    .into()
}
/// `base` with the count over the upper corner of its icon, whose left and top edge are given:
/// a count that comes or goes moves nothing.
pub fn on_icon<'a, M: 'a>(
    base: impl Into<Element<'a, M>>,
    value: usize,
    left: f32,
    top: f32,
    p: Palette,
) -> Element<'a, M> {
    let mut layers = iced::widget::stack![base.into()];
    if value > 0 {
        layers = layers.push(
            container(badge(value, Count::Utility, p)).padding(
                iced::Padding::ZERO
                    .left(left + tokens::UTILITY_GAP)
                    .top(top - tokens::QR_CELL),
            ),
        );
    }
    layers.into()
}
fn round(bg: Color) -> container::Style {
    container::Style {
        background: Some(bg.into()),
        border: Border {
            radius: tokens::RADIUS_ROUND.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[derive(Clone, Copy)]
pub enum Pill {
    Device,
    Account,
    Waiting,
    Chip,
    Tag,
}
pub fn pill<'a, M: 'a>(label: &str, kind: Pill, ink: Color, p: Palette) -> Element<'a, M> {
    let (size, height, gap) = match kind {
        Pill::Device => (tokens::TYPE_12, tokens::SPACE_6, tokens::SPACE_2),
        Pill::Account | Pill::Waiting => (tokens::TYPE_11, tokens::SPACE_5, tokens::QR_CELL),
        Pill::Chip => (tokens::TYPE_14, tokens::TYPE_28, tokens::QR_CELL),
        Pill::Tag => (tokens::TYPE_11, tokens::TYPE_16, tokens::SPACE_1),
    };
    let bg = match kind {
        Pill::Tag => p.accent_soft,
        Pill::Chip if ink == p.muted => p.raised,
        Pill::Chip => ink.scale_alpha(0.14),
        _ if ink == p.info => p.accent_soft,
        _ => ink.scale_alpha(0.12),
    };
    let mut line = row![].spacing(gap).align_y(iced::Alignment::Center);
    if matches!(kind, Pill::Waiting) {
        line = line.push(super::loading::spinner(tokens::TYPE_11, ink, 0.));
    } else if matches!(kind, Pill::Device | Pill::Account) {
        let dot = if matches!(kind, Pill::Device) {
            tokens::DOT
        } else {
            tokens::QR_CELL
        };
        let hollow = matches!(kind, Pill::Device) && ink == p.muted;
        line = line.push(
            container(Space::new())
                .width(dot)
                .height(dot)
                .style(move |_| container::Style {
                    background: (!hollow).then_some(ink.into()),
                    border: Border {
                        radius: tokens::RADIUS_ROUND.into(),
                        width: tokens::SEGMENT_GAP,
                        color: ink,
                    },
                    ..Default::default()
                }),
        );
    }
    line = line.push(super::line::Line {
        size,
        height: size * 1.3,
        font: tokens::FONT_BOLD,
        ink: Some(ink),
        ..super::line::Line::new(label)
    });
    let right = if matches!(kind, Pill::Device) {
        tokens::UTILITY_GAP
    } else {
        tokens::SPACE_2
    };
    container(line.width(iced::Length::Shrink))
        .width(iced::Length::Shrink)
        .padding(iced::Padding::ZERO.left(tokens::SPACE_2).right(right))
        .center_y(height)
        .style(move |_| round(bg))
        .into()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn each_badge_keeps_its_declared_height() {
        for (variant, height) in [
            (Count::Utility, 14.),
            (Count::Section, 26.),
            (Count::List, 18.),
        ] {
            for n in [1, 100] {
                assert_eq!(
                    crate::input::layout_boxes(badge::<()>(n, variant, tokens::DARK))[0].height,
                    height
                );
            }
        }
    }
    #[test]
    fn account_and_device_pills_have_their_own_heights() {
        for (variant, h) in [(Pill::Account, 20.), (Pill::Device, 24.)] {
            assert_eq!(
                crate::input::layout_boxes(pill::<()>(
                    "Online",
                    variant,
                    tokens::DARK.ok,
                    tokens::DARK
                ))[0]
                    .height,
                h
            );
        }
    }
}
