//! Steps.svelte and the setting rows inside the Add game dialog.
use super::*;
use iced::Border;
use iced::widget::{Space, button};

/// Steps by name, of which `current` is on and those before it are done.
pub(crate) fn steps<'a>(
    names: &[&'static str],
    current: usize,
    p: tokens::Palette,
) -> Element<'a, Message> {
    let mut line = row![]
        .spacing(tokens::SPACE_2)
        .align_y(iced::Alignment::Center);
    for (i, label) in names.iter().enumerate() {
        let edge = if i <= current { p.accent } else { p.hairline };
        if i > 0 {
            line = line.push(
                container(Space::new().width(Length::Fill).height(tokens::SEGMENT_GAP)).style(
                    move |_| container::Style {
                        background: Some(edge.into()),
                        ..Default::default()
                    },
                ),
            )
        }
        let mark: Element<'a, Message> = if i < current {
            ui::icon("check", tokens::TYPE_12, p.accent).into()
        } else {
            text((i + 1).to_string())
                .size(tokens::TYPE_11)
                .font(tokens::face(700))
                .color(if i == current { p.on_accent } else { p.muted })
                .into()
        };
        line = line
            .push(
                container(mark)
                    .center(tokens::KEY_SIZE)
                    .style(move |_| container::Style {
                        background: (i == current).then(|| p.accent.into()),
                        border: Border {
                            color: edge,
                            width: tokens::SEGMENT_GAP,
                            radius: tokens::RADIUS_ROUND.into(),
                        },
                        ..Default::default()
                    }),
            )
            .push(
                text(*label)
                    .size(tokens::TYPE_12)
                    .font(tokens::face(600))
                    .color(if i == current { p.fg } else { p.muted }),
            );
    }
    line.into()
}
const CONTROL: f32 = 340.;
pub(super) fn setting<'a>(
    app: &App,
    key: &str,
    label: &'static str,
    value: String,
) -> Element<'a, Message> {
    let p = tokens::DARK;
    let lit = lit(app, key);
    let control: Element<'a, Message> = if key == "add-platform" {
        let segment = |label: &'static str, active| {
            container(text(label).size(tokens::TYPE_12).color(if active {
                p.on_accent
            } else {
                p.fg
            }))
            .center_x(Length::Fill)
            .center_y(tokens::SPACE_6)
            .style(move |_| container::Style {
                background: active.then(|| p.accent.into()),
                border: Border {
                    radius: tokens::RADIUS_CONTROL.into(),
                    ..Default::default()
                },
                ..Default::default()
            })
        };
        let windows = value == "Windows";
        container(row![
            segment("Linux", !windows),
            segment("Windows", windows)
        ])
        .width(CONTROL)
        .padding(tokens::SPACE_1)
        .style(move |_| container::Style {
            background: Some(p.bg.into()),
            border: Border {
                radius: tokens::RADIUS_CONTROL.into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
    } else {
        container(
            row![
                text(value).size(tokens::TYPE_14),
                ui::icon("chevron-right", tokens::TYPE_14, p.muted)
            ]
            .spacing(tokens::SPACE_2)
            .align_y(iced::Alignment::Center),
        )
        .center_x(CONTROL)
        .into()
    };
    let content = row![
        text(label).size(tokens::TYPE_14).font(tokens::face(650)),
        Space::new().width(Length::Fill),
        control
    ]
    .align_y(iced::Alignment::Center);
    let row = crate::accessibility::button(container(content).center_y(tokens::ROW_HEIGHT))
        .padding([0., tokens::SPACE_5])
        .on_press(Message::Library(Msg::Add(add::Event::Click(key.into()))))
        .style(move |_, status| {
            let is = ui::row::Ground::button(status, lit);
            let (background, border) = ui::row::ground(is, p);
            button::Style {
                background,
                border,
                text_color: p.fg,
                ..Default::default()
            }
        });
    ui::found(
        key,
        ui::motion::animate(
            row,
            ui::motion::Effect::Row,
            lit,
            true,
            iced::Color::TRANSPARENT,
        ),
    )
}
