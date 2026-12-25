//! Shared category surface and its content. The focus effect is outside the
//! slot, so the entire list retains its geometry as focus moves.
use super::motion::{
    self,
    journey::{self, Key::Card, Piece::*},
};
use crate::tokens::{self, Palette};
use iced::{
    Alignment, Element, Length, Pixels,
    widget::{Space, button, column, container, row, text},
};

pub fn card<'a, M: Clone + 'static>(
    name: &'static str,
    icon: &str,
    label: String,
    summary: String,
    focused: bool,
    p: Palette,
    activate: M,
) -> Element<'a, M> {
    let press = Some(activate);
    let semantic =
        crate::accessibility::press(|| crate::accessibility::Spec::button(&label, true), &press);
    let copy = column![
        journey::part(
            Card(name, Label),
            p.fg,
            text(label)
                .size(tokens::TYPE_16)
                .font(tokens::face(750))
                .line_height(Pixels(tokens::SECTION_HEIGHT))
                .shaping(text::Shaping::Advanced)
                .color(p.fg)
        ),
        journey::part(
            Card(name, Description),
            p.muted,
            text(summary)
                .size(tokens::TYPE_12)
                .font(tokens::FONT)
                .line_height(Pixels(tokens::TYPE_16))
                .shaping(text::Shaping::Advanced)
                .color(p.muted)
        ),
    ]
    .spacing(tokens::SPACE_1);
    let content = row![
        container(journey::part(
            Card(name, Icon),
            p.muted,
            super::icon(icon, tokens::SPACE_6, p.muted)
        ))
        .center(tokens::TOOL_SIZE),
        copy,
        Space::new().width(Length::Fill),
        journey::part(
            Card(name, Arrow),
            p.fg,
            super::icon("chevron-right", tokens::TYPE_20, p.fg)
        )
    ]
    .align_y(Alignment::Center)
    .spacing(tokens::SPACE_5);
    let surface = button(container(content).center_y(tokens::CATEGORY_HEIGHT))
        .padding([0., tokens::CATEGORY_PAD + tokens::LINE])
        .on_press_maybe(press)
        .style(move |_, status| {
            let is = super::row::Ground::button(status, focused);
            let (background, border) = super::row::ground(is, p);
            button::Style {
                background,
                border,
                text_color: p.fg,
                ..Default::default()
            }
        });
    journey::card(
        name,
        if focused {
            tokens::mix(p.accent, p.surface, tokens::FOCUS_TINT.a)
        } else {
            p.surface
        },
        iced::Color::TRANSPARENT,
        focused,
        crate::accessibility::control(
            motion::animate(
                surface,
                motion::Effect::Category,
                focused,
                true,
                iced::Color::TRANSPARENT,
            ),
            semantic,
        ),
    )
}

#[test]
fn summary_and_focus_keep_the_same_slot() {
    let boxes = |focused| {
        crate::input::layout_boxes(card(
            "Appearance",
            "palette",
            "Appearance".into(),
            "Look, feel and interface sounds".into(),
            focused,
            tokens::DARK,
            (),
        ))
    };
    assert_eq!(boxes(true), boxes(false));
    let layout = boxes(false);
    assert_eq!(layout[0].height, 82.);
    assert!(
        layout
            .iter()
            .any(|r| r.x == 89. && r.y == 20. && r.height == 22.)
    );
}
