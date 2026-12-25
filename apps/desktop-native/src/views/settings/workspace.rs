use super::*;
use iced::widget::{button, column};

pub(super) const EXTENSION: &str = "settings:emulator:";
pub(super) fn extension_entries(app: &App) -> impl Iterator<Item = (&str, &str)> {
    app.settings_page
        .pages
        .extensions
        .iter()
        .flatten()
        .filter_map(|e| Some((e["id"].as_str()?, e["name"].as_str()?)))
}
pub(super) const RAIL_BACK: &str = "settings:back";
/// Up to this window the list's words stand closer, so that every category is whole.
const NARROW: f32 = 1150.;
pub(super) fn geometry(width: f32) -> (f32, f32, f32, f32) {
    let inset = (width - tokens::GRID_SCROLLBAR) * 0.043;
    match width {
        // Both hold the longest name, "Game information".
        w if w <= 950. => (inset, 168., 16., 200.),
        w if w <= NARROW => (inset, 170., 20., tokens::CONTEXT_PANE_WIDTH),
        _ => (
            inset,
            tokens::SETTINGS_RAIL_WIDTH,
            28.,
            tokens::CONTEXT_PANE_WIDTH,
        ),
    }
}
/// Half of the gap between two columns: each draws the glow of its focus into its half.
pub(super) fn side(width: f32) -> f32 {
    geometry(width).2 / 2.
}
pub(super) fn reveal_rail(app: &mut App, key: &str) -> Task<Message> {
    let Some((_, rect, _)) = layout(app)
        .into_iter()
        .find(|(k, _, group)| k == key && *group == "settings-rail")
    else {
        return Task::none();
    };
    let top = top() + tokens::SPACE_1 + tokens::TOOL_SIZE;
    let height = app.window_size.height - tokens::FOOTER_HEIGHT - top;
    let start = rect.top - top;
    let y = ui::scroll::nearest(
        app.settings_page.rail_scroll,
        height,
        start - tokens::SPACE_3,
        start + rect.height,
    );
    app.settings_page.rail_scroll = y;
    operation::scroll_to("settings-rail", offset(y))
}

pub(super) fn rail<'a>(app: &'a App, p: Palette, width: f32) -> Element<'a, Message> {
    let detail = app
        .settings_page
        .pages
        .detail
        .as_ref()
        .filter(|_| app.settings_page.category == Some("Extensions"));
    let (pad, gap) = if app.window_size.width <= NARROW {
        (tokens::SPACE_2, tokens::SPACE_2)
    } else {
        (tokens::FIELD_PAD, tokens::SPACE_3)
    };
    let back = crate::accessibility::button(
        container(
            row![
                ui::icon("arrow-left", tokens::TYPE_20, p.fg),
                journey::part(
                    Key::Title,
                    p.fg,
                    ui::motion::baseline(
                        ui::line::Line {
                            size: tokens::TYPE_20,
                            height: tokens::ITEM_NORMAL_LINE,
                            font: tokens::face(750),
                            ..ui::line::Line::new(if detail.is_some() {
                                category_label(app.language, "Extensions")
                            } else {
                                i18n::t(app.language, "nav.settings")
                            })
                        },
                        tokens::LINE
                    )
                )
            ]
            .spacing(gap)
            .align_y(iced::Alignment::Center),
        )
        .center_y(tokens::TOOL_SIZE),
    )
    .padding([0., pad + tokens::LINE])
    .height(tokens::TOOL_SIZE)
    .width(Length::Fill)
    .style(move |_, _| button::Style {
        text_color: p.fg,
        ..Default::default()
    })
    .on_press(press(RAIL_BACK));
    let entries = if let Some(detail) = detail {
        extension_entries(app)
            .map(|(id, name)| {
                (
                    format!("{EXTENSION}{id}"),
                    name.to_owned(),
                    "package",
                    detail.id == id,
                )
            })
            .collect::<Vec<_>>()
    } else {
        settings::shown_categories(app.library.local_available)
            .into_iter()
            .map(|c| {
                (
                    format!("{CATEGORY}{c}"),
                    category_label(app.language, c),
                    category_icon(c),
                    app.settings_page.category == Some(c),
                )
            })
            .collect()
    };
    let rows = entries.into_iter().map(|(key, caption, name, current)| {
        let focused = lit(app, &key);
        let ink = if focused {
            p.fg
        } else if current {
            tokens::RAIL_SELECTED
        } else {
            p.muted
        };
        let message = Some(press(&key));
        let semantic = crate::accessibility::press(
            || crate::accessibility::Spec {
                selected: Some(current),
                ..crate::accessibility::Spec::button(&caption, true)
            },
            &message,
        );
        let label = ui::line::Line {
            font: tokens::face(650),
            ink: Some(ink),
            ..ui::line::Line::new(caption)
        };
        let category = settings::CATEGORIES
            .iter()
            .find_map(|(id, _)| (key.strip_prefix(CATEGORY) == Some(*id)).then_some(*id));
        let wrap = |piece, child: Element<'a, Message>| match category {
            Some(id) => journey::part(Key::Card(id, piece), ink, child),
            None => child,
        };
        let mut words = row![
            wrap(
                Piece::Icon,
                container({
                    // A covered rail is composited into the backdrop, where
                    // the 1x mask loses detail under downsampling.
                    let logo = key
                        .strip_prefix(EXTENSION)
                        .map(crate::state::titles::source_icon)
                        .filter(|logo| *logo != "other");
                    if let Some(logo) = logo {
                        ui::cover::source_mark(logo, tokens::NAV_ICON)
                    } else if app.route.modal.is_empty()
                        && let Some(shape) = crate::icons::optical(&format!("rail/{name}"))
                    {
                        ui::glyph(shape, tokens::NAV_ICON, ink)
                    } else {
                        ui::icon(name, tokens::NAV_ICON, ink)
                    }
                })
                .align_right(tokens::SPACE_5)
                .align_bottom(tokens::SPACE_5)
                .into()
            ),
            wrap(Piece::Label, ui::motion::baseline(label, tokens::LINE))
        ]
        .spacing(gap)
        .align_y(iced::Alignment::Center);
        if current && detail.is_some() {
            words = words.push(ui::icon("check", tokens::TYPE_14, p.muted));
        }
        let b = button(container(words).center_y(tokens::BUTTON_HEIGHT))
            .width(Length::Fill)
            .padding([0., pad])
            .on_press_maybe(message)
            .style(move |_, status| button::Style {
                text_color: ink,
                background: if current {
                    Some(p.accent_soft.into())
                } else if focused {
                    Some(p.surface.into())
                } else if status != button::Status::Active {
                    Some(p.empty_line.into())
                } else {
                    None
                },
                border: Border {
                    radius: tokens::RADIUS_CONTROL.into(),
                    width: tokens::LINE,
                    color: iced::Color::TRANSPARENT,
                },
                ..Default::default()
            });
        let item = ui::motion::animate(
            b,
            ui::motion::Effect::Row,
            focused,
            true,
            iced::Color::TRANSPARENT,
        );
        let item = crate::accessibility::control(item, semantic);
        let item = match category {
            Some(id) => journey::card(
                id,
                if current {
                    p.accent_soft
                } else {
                    iced::Color::TRANSPARENT
                },
                iced::Color::TRANSPARENT,
                false,
                item,
            ),
            None => item,
        };
        hot(item, &key)
    });
    let side = tokens::SPACE_1 + side(app.window_size.width);
    column![
        container(ui::bound(RAIL_BACK, back.into())).padding([0., side]),
        // The rows touch: all twelve categories fit at 1280 x 820. Where they do not, one is
        // cut by the footer and shows that the list goes on.
        scrollable(column(rows).padding(iced::Padding {
            top: tokens::SPACE_3,
            left: side,
            right: side,
            bottom: tokens::SPACE_1,
        }))
        .id("settings-rail")
        .on_scroll(|v| Message::Settings(Msg::RailScroll(v.absolute_offset().y)))
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::hidden()
        ))
        .height(Length::Fill)
    ]
    .padding(iced::Padding::ZERO.top(tokens::SPACE_1))
    .width(width)
    .into()
}

pub(super) fn group<'a>(
    id: &str,
    title: String,
    rows: Vec<Element<'a, Message>>,
    p: Palette,
) -> Element<'a, Message> {
    let icon = match id {
        "sounds" | "audio" => "volume-2",
        "picture" | "display" | "graphics" => "monitor",
        "maintenance" => "wrench",
        "version" => "package",
        "controller" | "input" => "gamepad-2",
        "connection" | "delivery" => "radio",
        "look" => "palette",
        "downloads" => "download",
        "folder" => "folder",
        "language" => "languages",
        "trusted" => "shield",
        _ => "sliders-horizontal",
    };
    let title = text(title)
        .font(tokens::face(750))
        .size(tokens::TYPE_16)
        .line_height(iced::Pixels(tokens::SECTION_HEIGHT))
        .color(p.fg)
        .shaping(text::Shaping::Advanced);
    column![
        row![
            ui::icon(icon, 18., p.muted),
            crate::accessibility::mark(title.into(), || crate::accessibility::Spec::heading(2))
        ]
        .align_y(iced::Alignment::Center)
        .spacing(tokens::SPACE_2),
        column(rows).spacing(tokens::SPACE_2)
    ]
    .spacing(tokens::SPACE_3)
    .padding(iced::Padding {
        bottom: tokens::SPACE_6,
        ..Default::default()
    })
    .width(Length::Fill)
    .into()
}

pub(super) fn action<'a>(app: &App, key: &str, label: &str, p: Palette) -> Element<'a, Message> {
    let end = ui::row::End::opens("");
    let row = ui::row::Row::new(label, end, lit(app, key));
    hot(row.view(p, Some(press(key))), key)
}
