//! The compact search control shared by LibraryHeader and SearchBox.
use crate::tokens::{self, Palette};
use iced::{
    Alignment, Border, Element, Length, Pixels,
    widget::{container, row, text, text_input},
};
pub fn search<'a, M: Clone + 'a>(
    input: iced::widget::TextInput<'a, M>,
    label: &str,
    value: &str,
    width: f32,
    focused: bool,
    end: Option<Element<'a, M>>,
    p: Palette,
) -> Element<'a, M> {
    let expanded = end.is_some();
    let lit = focused || expanded;
    let cap = end.unwrap_or_else(|| {
        container(
            text("/")
                .font(tokens::face(800))
                .size(tokens::TYPE_12)
                .color(p.muted),
        )
        .center(tokens::KEY_SIZE)
        .style(move |_| container::Style {
            border: Border {
                color: p.line,
                width: tokens::LINE,
                radius: tokens::RADIUS_CONTROL.into(),
            },
            ..Default::default()
        })
        .into()
    });
    let input = input
        .size(tokens::TYPE_14)
        .font(tokens::FONT)
        .line_height(Pixels(tokens::KEY_SIZE))
        .padding(0)
        .width(Length::Fill)
        .style(move |_, _| text_input::Style {
            background: iced::Color::TRANSPARENT.into(),
            border: Border::default(),
            icon: p.muted,
            placeholder: if lit { p.muted } else { p.placeholder },
            value: p.fg,
            selection: p.accent_soft,
        });
    let field = container(
        row![
            super::motion::layer(
                super::icon("search", tokens::SWATCH, p.muted),
                super::motion::Effect::SnapIcon
            ),
            crate::accessibility::mark(input.into(), || crate::accessibility::Spec {
                interactive: true,
                expanded: Some(expanded),
                value: Some(value.to_owned()),
                ..crate::accessibility::Spec::new(accesskit::Role::SearchInput, label)
            }),
            cap
        ]
        .spacing(tokens::UTILITY_GAP)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([0., tokens::FIELD_PAD + tokens::LINE])
    .center_y(tokens::TOOL_SIZE)
    .style(move |_| container::Style {
        background: Some(p.surface.into()),
        border: Border {
            width: tokens::LINE,
            color: p.line,
            radius: tokens::RADIUS_CONTROL.into(),
        },
        ..Default::default()
    });
    let field = super::motion::animate(
        field,
        super::motion::Effect::Row,
        lit,
        true,
        iced::Color::TRANSPARENT,
    );
    super::motion::layer(field, super::motion::Effect::SearchWidth(width))
}

/// The search that opens over a page: round, see-through and with a glow. `close` has its name.
pub fn float<'a, M: Clone + 'static>(
    input: iced::widget::TextInput<'a, M>,
    label: &str,
    value: &str,
    close: (String, M),
    p: Palette,
) -> Element<'a, M> {
    let (name, press) = close;
    let close = crate::accessibility::button(super::icon("x", tokens::SWATCH, p.muted))
        .name(move || name.clone())
        .padding(tokens::SPACE_1)
        .on_press(press)
        .style(|_, _| iced::widget::button::Style::default());
    let input = input
        .size(tokens::TYPE_16)
        .font(tokens::FONT)
        .line_height(Pixels(tokens::KEY_SIZE))
        .padding(0)
        .width(Length::Fill)
        .style(move |_, _| text_input::Style {
            background: iced::Color::TRANSPARENT.into(),
            border: Border::default(),
            icon: p.muted,
            placeholder: p.muted,
            value: p.fg,
            selection: p.accent_soft,
        });
    let input = crate::accessibility::mark(input.into(), || crate::accessibility::Spec {
        interactive: true,
        expanded: Some(true),
        value: Some(value.to_owned()),
        ..crate::accessibility::Spec::new(accesskit::Role::SearchInput, label)
    });
    let field = container(
        row![super::icon("search", tokens::SWATCH, p.muted), input, close]
            .spacing(tokens::SPACE_3)
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([0., tokens::SPACE_5])
    .center_y(tokens::TOOL_SIZE)
    .style(|_| container::Style {
        background: Some(tokens::FLOAT.into()),
        border: Border {
            width: tokens::LINE,
            color: tokens::FLOAT_EDGE,
            radius: tokens::RADIUS_ROUND.into(),
        },
        shadow: iced::Shadow {
            color: tokens::LIFT_GLOW.scale_alpha(tokens::LIFT_GLOW_ALPHA * 0.7),
            offset: iced::Vector::ZERO,
            blur_radius: tokens::LIFT_GLOW_BLUR,
        },
        ..Default::default()
    });
    field.into()
}
#[test]
fn focus_keeps_the_toolbar_size() {
    for w in [200., 280., 360.] {
        for focused in [true, false] {
            let boxes = crate::input::layout_boxes(search::<()>(
                super::field::input("", "", false, tokens::DARK),
                "Search",
                "",
                w,
                focused,
                None,
                tokens::DARK,
            ));
            assert_eq!(boxes[0].size(), iced::Size::new(w, 46.));
            assert!(boxes.iter().any(|r| r.width == w - 88. && r.height == 22.));
        }
    }
}
