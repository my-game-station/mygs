use super::*;
use crate::i18n::tr;
use iced::widget::column;
/// How many of `count` tiles stand side by side.
pub(super) fn tiles_in_a_row(count: usize) -> usize {
    if count == 3 { 3 } else { 2 }
}

/// Why the last Wake of an offline host failed.
pub(super) fn wake_failure(app: &App, device: &Device) -> Option<String> {
    let id = device.wake_profile.as_ref()?;
    let failure = app.devices.wake.failure(id, app.language)?;
    (device.state == State::Offline).then_some(failure)
}

fn metric_tiles<'a>(app: &'a App, palette: Palette) -> Option<Element<'a, Message>> {
    let tiles = devices::host_metric_tiles(&app.devices.metrics);
    if tiles.is_empty() || !app.library.local_available {
        return None;
    }
    let count = tiles_in_a_row(tiles.len());
    let mut grid = column![].spacing(tokens::SPACE_3);
    for chunk in tiles.chunks(count) {
        let row = chunk
            .iter()
            .fold(row![].spacing(tokens::SPACE_3), |r, tile| {
                let icon = match tile.id {
                    "cpu" => "cpu",
                    "gpu" => "circuit-board",
                    _ => "memory-stick",
                };
                let mut head = row![
                    ui::icon(icon, tokens::TYPE_16, palette.muted),
                    text(tile.label)
                        .size(tokens::TYPE_12)
                        .font(tokens::FONT_BOLD)
                        .color(palette.muted)
                ]
                .spacing(tokens::SPACE_2)
                .align_y(iced::Alignment::Center);
                if !tile.temperature.is_empty() {
                    let ink = if tile.hot {
                        palette.danger
                    } else {
                        palette.muted
                    };
                    head = head.push(Space::new().width(Length::Fill)).push(
                        container(
                            row![
                                ui::icon("thermometer", tokens::TYPE_12, ink),
                                text(tile.temperature.clone())
                                    .size(tokens::TYPE_12)
                                    .font(tokens::FONT_BOLD)
                                    .color(ink)
                            ]
                            .align_y(iced::Alignment::Center)
                            .spacing(tokens::SPACE_1),
                        )
                        .padding([0., tokens::SPACE_2])
                        .center_y(tokens::SPACE_5)
                        .style(move |_| container::Style {
                            background: Some(ink.scale_alpha(0.12).into()),
                            border: Border {
                                radius: tokens::RADIUS_ROUND.into(),
                                ..Default::default()
                            },
                            ..Default::default()
                        }),
                    );
                }
                // A number and its unit read in this order in every language.
                let amount = row![
                    text(tile.value.clone())
                        .size(tokens::TYPE_28)
                        .line_height(iced::Pixels(tokens::TYPE_28))
                        .font(tokens::face(750)),
                    text(tile.unit)
                        .size(tokens::TYPE_16)
                        .font(tokens::FONT_BOLD),
                ]
                .spacing(tokens::SPACE_1)
                .align_y(iced::Alignment::End);
                let figure = row![
                    ui::mirror::mirror(amount, app.rtl()),
                    Space::new().width(tokens::SPACE_1),
                    text(tile.caption.clone())
                        .size(tokens::TYPE_12)
                        .color(palette.muted),
                ]
                .spacing(tokens::SPACE_1)
                .align_y(iced::Alignment::End);
                let gauge = ui::progress::bar(
                    Some(tile.percent / 100.),
                    ui::progress::Look::Job,
                    false,
                    palette,
                );
                r.push(
                    container(
                        column![head, figure, container(gauge).align_bottom(Length::Fill)]
                            .spacing(tokens::SPACE_3),
                    )
                    .width(Length::FillPortion(1))
                    .height(tokens::METRIC_TILE_HEIGHT)
                    .padding([
                        tokens::SPACE_4 + tokens::LINE,
                        tokens::SPACE_5 + tokens::LINE,
                    ])
                    .style(move |_| plain(palette)),
                )
            });
        grid = grid.push(row);
    }
    let mut section = column![
        ui::page::section_header(tr("Status").into(), None, None, palette),
        grid
    ]
    .spacing(tokens::SPACE_3);
    let mut names = column![].spacing(tokens::SPACE_1);
    for (label, name) in devices::hardware_names(&app.devices.metrics) {
        names = names.push(
            row![
                container(text(label).size(tokens::TYPE_12).color(palette.muted))
                    .width(tokens::SPACE_12 + tokens::SPACE_6),
                text(name).size(tokens::TYPE_12)
            ]
            .spacing(tokens::SPACE_3),
        );
    }
    section = section.push(names);
    Some(section.into())
}

pub(super) fn info_view<'a>(
    app: &'a App,
    device: &Device,
    palette: Palette,
) -> Element<'a, Message> {
    let header = row![
        device::icon(device, tokens::DEVICE_ICON_INFO),
        column![
            row![
                ui::line::Line {
                    size: tokens::TYPE_28,
                    height: tokens::TYPE_28 * tokens::TITLE_HEIGHT,
                    font: ui::heading_font(&device.name, tokens::PAGE_FONT),
                    ..ui::line::Line::new(device.name.clone())
                },
                device::status(device.state, app.language, palette)
            ]
            .spacing(tokens::SPACE_3)
            .align_y(iced::Alignment::Center),
            line(device.line.clone(), palette.muted),
        ]
        .spacing(tokens::SPACE_2),
    ]
    .spacing(tokens::SPACE_5)
    .align_y(iced::Alignment::Center)
    .height(tokens::DEVICE_ICON_INFO);
    let back = container(ui::bound(
        BACK,
        ui::button::back(app.route.section.title(app.language), palette, press(BACK)),
    ))
    .height(tokens::SPACE_6);
    let head = column![back, header]
        .spacing(tokens::SPACE_6)
        .padding(iced::Padding::ZERO.bottom(tokens::SPACE_6));
    let mut page: Vec<Element<'a, Message>> = vec![];
    page.extend(controllers::now::view(app, device, palette));
    page.extend(controllers::panel(app, device, palette));
    let details = devices::member_details(device);
    if device.kind == Kind::Local {
        page.extend(metric_tiles(app, palette));
    } else if !details.is_empty() {
        let mut rows = column![];
        for (i, (label, value)) in details.into_iter().enumerate() {
            let row = row![
                text(label).size(tokens::TYPE_14),
                Space::new().width(Length::Fill),
                text(value).size(tokens::TYPE_14).color(palette.muted)
            ]
            .align_y(iced::Alignment::Center);
            if i > 0 {
                rows = rows.push(
                    container(Space::new())
                        .height(tokens::LINE)
                        .width(Length::Fill)
                        .style(move |_| container::Style {
                            background: Some(palette.line.into()),
                            ..Default::default()
                        }),
                )
            }
            rows = rows.push(
                container(row)
                    .center_y(tokens::BUTTON_HEIGHT - if i > 0 { tokens::LINE } else { 0. })
                    .padding([0., tokens::SPACE_4]),
            )
        }
        let details = container(rows)
            .padding(tokens::LINE)
            .style(move |_| plain(palette));
        page.push(
            column![
                ui::page::section_header(tr("Details").into(), None, None, palette),
                details
            ]
            .spacing(tokens::SPACE_3)
            .into(),
        );
    }
    let mut actions = row![].spacing(tokens::SPACE_2);
    for (key, label, icon, look, enabled) in info_actions(app, device) {
        let press = enabled.then(|| press(key));
        let button = ui::button::action(label, icon, look, lit(app, key), palette, press);
        actions = actions.push(hot(button, key));
    }
    let actions = container(actions).padding(iced::Padding::ZERO.top(tokens::SPACE_2));
    page.push(actions.into());
    page.extend(wake_failure(app, device).map(|words| ui::empty::error_line(words, None)));
    page.extend(stream::view(app, device, palette));
    ui::page::body(head.into(), page, tokens::SPACE_6, app.window_size.width)
}
