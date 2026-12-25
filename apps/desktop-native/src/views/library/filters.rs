//! `views/library/FilterSidebar.svelte`: Filter & sort, the Sort group then the Show group
//! (Show, Status, Play status, Source, Host, Demos and test versions), each row its current
//! value with "Changed" when it differs from Reset, then the count and Reset. A click or A
//! opens the current choice. Left and Right step the closed row.
use super::{Msg, lit};
use crate::app::{App, Message};
use crate::i18n::{later, tr, tr_with};
use crate::state::filters::{FilterRow, Filters};
use crate::tokens::{self, Palette};
use crate::ui;
use iced::widget::{Space, button, column, container, row, scrollable, text};
use iced::{Element, Length};

/// The rows in focus order.
pub const KEYS: [&str; 8] = [
    "sort", "playable", "hidden", "status", "play", "source", "host", "extras",
];

pub(super) fn default_of(key: &str) -> String {
    let f = Filters::default();
    match key {
        "status" => f.status,
        "play" => f.play,
        "source" => f.source,
        "host" => f.host,
        "hidden" => f.hidden,
        "extras" => f.extras.to_string(),
        "playable" => f.playable_first.to_string(),
        _ => f.sort,
    }
}

pub(super) fn filter_row<'a>(
    app: &'a App,
    item: &FilterRow,
    palette: Palette,
) -> Element<'a, Message> {
    let value = app.library.filter_value(item.key);
    let on = value == "true";
    let shown = if item.switch {
        if value == "true" { tr("On") } else { tr("Off") }.to_owned()
    } else {
        item.values
            .iter()
            .find(|(v, _)| *v == value)
            .map(|(_, label)| label.clone())
            .unwrap_or_default()
    };
    let changed = value != default_of(item.key);
    let focus = format!("filter:{}", item.key);
    let focused = lit(app, &focus);
    let beside = |content| {
        row![content]
            .spacing(tokens::SPACE_2)
            .width(Length::Fill)
            .align_y(iced::Alignment::Center)
    };
    let name = ui::row::ellipsis(
        item.label.to_owned(),
        tokens::TYPE_14,
        tokens::face(650),
        palette.fg,
    );
    let mut name = beside(container(name).width(Length::Shrink));
    if changed {
        // Whole, or not there where the name and the way back need the room.
        let word = ui::line::Line {
            kept: tr("Changed").into(),
            shorter: vec![String::new()],
            size: tokens::TYPE_11,
            ink: Some(palette.accent),
            ..ui::line::Line::new("")
        };
        name = name.push(container(word).align_right(Length::Fill));
    }
    let mut label = beside(container(name));
    if changed {
        label = label.push(
            crate::accessibility::button(ui::icon("rotate-ccw", tokens::TYPE_14, palette.muted))
                .name(|| tr_with("Reset {name}", &[("name", &item.label)]))
                .padding(0)
                .style(|_, _| button::Style::default())
                .on_press(Message::Library(Msg::DefaultFilter(item.key))),
        );
    }
    let arrow = |icon, by| {
        crate::accessibility::button(
            container(ui::icon(icon, tokens::TYPE_14, palette.muted))
                .center_x(tokens::ARROW_WIDTH)
                .center_y(tokens::SPACE_6 + tokens::SPACE_3),
        )
        .name(|| {
            let words = if by < 0 {
                later("Previous {name}")
            } else {
                later("Next {name}")
            };
            tr_with(words, &[("name", &item.label)])
        })
        .padding(0)
        .style(|_, _| button::Style::default())
        .on_press(Message::Library(Msg::FilterStep(item.key, by)))
    };
    let semantic_value = crate::accessibility::enabled().then(|| shown.clone());
    let shown = container(text(shown).size(tokens::TYPE_14)).center_x(Length::Fill);
    let value = ui::stepper(shown, arrow);
    let content: Element<'a, Message> = if item.switch {
        label.push(ui::row::track(item.key, on, palette)).into()
    } else {
        column![label, value].spacing(tokens::SPACE_1).into()
    };
    let control = ui::motion::animate(
        crate::accessibility::button(content)
            .name(|| item.label.to_owned())
            .state(|spec| {
                if item.switch {
                    spec.role = accesskit::Role::Switch;
                    spec.checked = Some(on);
                } else {
                    spec.role = accesskit::Role::ComboBox;
                    spec.expanded = Some(false);
                    spec.value = semantic_value;
                }
            })
            .adjust(|| {
                (
                    Message::Library(Msg::FilterStep(item.key, -1)),
                    Message::Library(Msg::FilterStep(item.key, 1)),
                )
            })
            .width(Length::Fill)
            .height(if item.switch { tokens::ROW_HEIGHT } else { ROW })
            .padding([tokens::SPACE_3, tokens::SPACE_4 + tokens::LINE])
            .on_press(Message::Library(Msg::OpenFilter(item.key)))
            .style(move |_, status| {
                let is = ui::row::Ground::button(status, focused);
                let (background, border) = ui::row::ground(is, palette);
                button::Style {
                    background,
                    border,
                    text_color: palette.fg,
                    ..Default::default()
                }
            }),
        ui::motion::Effect::Row,
        focused,
        true,
        iced::Color::TRANSPARENT,
    );
    ui::found(&focus, container(control).id(item.key))
}

// Library.svelte keeps the tile width unchanged when two columns become filters.
const ROW: f32 = 83.;
const SCROLL: &str = "library-filter-rows";
pub(super) fn gap(app: &App) -> f32 {
    match app.window_size.width {
        w if w <= 720. => 14.,
        w if w <= 1100. => 22.,
        _ => 30.,
    }
}
pub(super) fn width(app: &App) -> f32 {
    let (n, w, inset) = super::grid_metrics(app);
    let room = app.window_size.width - inset * 2. - tokens::GRID_SCROLLBAR;
    if app.library.shelf_view {
        (room * 0.28).clamp(280., 520.)
    } else {
        (room - w * n as f32 - (n - 1) as f32 * tokens::GRID_GAP_X - gap(app)).max(0.)
    }
}
pub fn view(app: &App, count: usize) -> Element<'_, Message> {
    let palette = tokens::DARK;
    let (sort, show) = app.library.filter_rows();
    let group = |title: &str, rows: &[FilterRow]| {
        let label = text(title.to_owned())
            .size(tokens::TYPE_16)
            .font(tokens::face(750))
            .line_height(iced::Pixels(tokens::SECTION_HEIGHT));
        let list = column(rows.iter().map(|item| filter_row(app, item, palette)))
            .spacing(tokens::UTILITY_GAP);
        column![label, container(list).padding(tokens::LINE)].spacing(tokens::SPACE_3)
    };
    let heading = row![
        text(tr("Filter & sort"))
            .size(tokens::TYPE_20)
            .font(tokens::FONT_BOLD)
            .color(palette.fg),
        Space::new().width(Length::Fill),
        ui::bound(
            "filters-close",
            crate::accessibility::button(ui::icon("x", tokens::ICON, palette.muted))
                .name(|| tr("Close filters").into())
                .padding(tokens::SPACE_1)
                .on_press(Message::Library(Msg::ToggleFilters))
                .style(|_, _| button::Style::default())
                .into()
        ),
    ]
    .align_y(iced::Alignment::Center);
    let summary = row![
        text(crate::i18n::count(count, "1 game", "{n} games"))
            .size(tokens::TYPE_14)
            .color(palette.muted),
        Space::new().width(Length::Fill),
        ui::found(
            "filters-reset",
            ui::button::plain(
                tr("Reset").into(),
                None,
                false,
                lit(app, "filters-reset"),
                palette,
                Message::Library(Msg::ResetFilters)
            )
        ),
    ]
    .align_y(iced::Alignment::Center);
    let inset = tokens::grid(app.window_size.width).2 + tokens::GRID_SCROLLBAR;
    let panel = column![
        heading,
        group(tr("Sort"), &sort),
        container(group(tr("Filter"), &show)).padding(iced::Padding {
            top: tokens::SPACE_1,
            ..Default::default()
        }),
        summary
    ]
    .spacing(tokens::SPACE_5)
    .padding(iced::Padding {
        left: tokens::SPACE_5,
        right: tokens::SPACE_6,
        top: tokens::SPACE_5,
        bottom: tokens::SPACE_5,
    });
    let rows = scrollable(panel)
        .id(SCROLL)
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::hidden(),
        ))
        .width(Length::Fill)
        .height(Length::Fill);
    let panel = row![
        container(Space::new().width(tokens::LINE).height(Length::Fill)).style(move |_| {
            container::Style {
                background: Some(palette.hairline.into()),
                ..Default::default()
            }
        }),
        ui::motion::follow(rows, app.shown_focus(), true)
    ]
    .width(width(app));
    container(panel)
        .padding(iced::Padding {
            top: if app.library.shelf_view {
                tokens::SPACE_6
            } else {
                tokens::GRID_TOP - 5.
            },
            right: inset,
            ..Default::default()
        })
        .into()
}

const OPTION: &str = "filter-option:";

// Keep the offered values stable if another host refreshes while choosing.
pub struct Choice {
    pub(super) row: FilterRow,
    pub(super) anchor: ui::choice::Anchor,
    selected: Option<usize>,
}

pub(super) fn open(app: &mut App, key: &'static str) -> iced::Task<Message> {
    if !app.route.filters_open || !app.route.modal.is_empty() {
        return iced::Task::none();
    }
    let (sort, show) = app.library.filter_rows();
    let Some(row) = sort.into_iter().chain(show).find(|row| row.key == key) else {
        return iced::Task::none();
    };
    if row.switch {
        app.library.cycle_filter(key);
        return iced::Task::none();
    }
    if row.values.is_empty() {
        return iced::Task::none();
    }
    let value = app.library.filter_value(key);
    let selected = row.values.iter().position(|(v, _)| v == &value);
    let focus = selected.unwrap_or_default();
    app.route
        .open_modal("filter-choice", Some(format!("filter:{key}")));
    app.focus.focus(format!("{OPTION}{focus}"));
    app.filter_choice = Some(Choice {
        row,
        selected,
        anchor: ui::choice::Anchor::in_pane(SCROLL),
    });
    iced::Task::none()
}

pub(super) fn finish(app: &mut App, index: Option<usize>) -> iced::Task<Message> {
    let Some(choice) = app.filter_choice.take() else {
        return iced::Task::none();
    };
    if let Some((value, _)) = index.and_then(|i| choice.row.values.get(i)) {
        app.library.set_filter(choice.row.key, value);
    }
    let restore = app.route.close_modal();
    app.apply(restore)
}

pub(crate) fn navigate(app: &mut App, action: &str) -> Option<iced::Task<Message>> {
    let count = app.filter_choice.as_ref()?.row.values.len();
    let focused = app.focus.focused.as_deref();
    let i = focused.and_then(|key| key.strip_prefix(OPTION)?.parse().ok());
    let i = i.unwrap_or(0);
    let next = match action {
        "back" => return Some(finish(app, None)),
        "confirm" => return Some(finish(app, Some(i))),
        "tab" => (i + 1) % count,
        "reverse-tab" => (i + count - 1) % count,
        "up" => i.saturating_sub(1),
        "down" => (i + 1).min(count - 1),
        _ => return Some(iced::Task::none()),
    };
    app.focus.focus(format!("{OPTION}{next}"));
    Some(iced::Task::none())
}

pub(crate) fn overlay(app: &App) -> Option<Element<'_, Message>> {
    let choice = app.filter_choice.as_ref()?;
    let names = choice.row.values.iter().map(|(_, label)| label.clone());
    let options = ui::choice::Options {
        options: ui::choice::options(names, choice.selected),
        focused: crate::views::option_at(app, OPTION),
        fill: f32::from(app.input.mode.shows_focus()),
        palette: tokens::DARK,
    };
    Some(options.open(
        ui::choice::At::Anchor(&choice.anchor),
        choice.row.label,
        OPTION,
        crate::views::settings::hot,
        |i| Message::Library(Msg::PickFilter(Some(i))),
        Message::Library(Msg::PickFilter(None)),
    ))
}
