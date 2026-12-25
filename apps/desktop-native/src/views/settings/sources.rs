//! Source gestures use the same order draft as controller pickup. A pointer
//! release outside the original row ends the drag without toggling a source.
use super::*;
use crate::i18n::tr;
use crate::state::settings_pages::Line;
use iced::{Event, Point, keyboard, mouse};
#[derive(Clone, Debug)]
pub enum Gesture {
    Move(Point),
    Down(String),
    Up,
    Cancel,
    Pick(String),
    Shift(isize),
}
const PREFIX: &str = "settings:page:src:on:";
fn msg(action: Gesture) -> Message {
    Message::Settings(Msg::Source(action))
}
pub(super) fn subscription() -> iced::Subscription<Message> {
    iced::event::listen_with(|event, _, _| {
        Some(msg(match event {
            Event::Mouse(mouse::Event::CursorMoved { position }) => Gesture::Move(position),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => Gesture::Up,
            Event::Window(iced::window::Event::Unfocused) => Gesture::Cancel,
            Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. })
                if modifiers.alt() =>
            {
                match key.as_ref() {
                    keyboard::Key::Named(keyboard::key::Named::ArrowDown) => Gesture::Shift(1),
                    keyboard::Key::Named(keyboard::key::Named::ArrowUp) => Gesture::Shift(-1),
                    _ => return None,
                }
            }
            _ => return None,
        }))
    })
}
pub(super) fn update(app: &mut App, g: Gesture) -> Task<Message> {
    if app.settings_page.category != Some("Game information") || !app.route.modal.is_empty() {
        return Task::none();
    }
    let drag = &mut app.settings_page.drag;
    let pages = &mut app.settings_page.pages;
    match g {
        Gesture::Down(id) => {
            drag.down = Some((id.clone(), drag.cursor));
            app.focus.focus(format!("{PREFIX}{id}"));
        }
        Gesture::Pick(id) => {
            app.focus.focus(format!("{PREFIX}{id}"));
            pages.pick_source(&id);
        }
        Gesture::Move(p) => {
            drag.cursor = p;
            let Some((id, origin)) = &drag.down else {
                return Task::none();
            };
            if pages.order.picked.is_none() && (origin.distance(p) < 5. || !pages.pick_source(id)) {
                return Task::none();
            }
            let Some(rows) = pages
                .metadata
                .as_ref()
                .and_then(|m| m["sources"].as_array())
            else {
                return Task::none();
            };
            let Some(at) = rows.iter().position(|s| s["id"] == *id) else {
                return Task::none();
            };
            let Some(before) = pages.order.start_index(id) else {
                return Task::none();
            };
            let pitch = tokens::ROW_HEIGHT + tokens::SPACE_2;
            let next = (before as isize + ((p.y - origin.y) / pitch).round() as isize)
                .clamp(0, rows.len() as isize - 1);
            for _ in 0..(next - at as isize).unsigned_abs() {
                pages.move_source((next - at as isize).signum());
            }
        }
        Gesture::Up => {
            let Some((id, _)) = drag.down.take() else {
                return Task::none();
            };
            if pages.order.picked.is_some() {
                return run(pages.drop_source(true));
            }
            return confirm(app, &format!("{PREFIX}{id}")).unwrap_or_else(Task::none);
        }
        Gesture::Cancel => {
            drag.down = None;
            pages.drop_source(false);
        }
        Gesture::Shift(delta) => {
            if let Some(id) = app
                .focus
                .focused
                .as_deref()
                .and_then(|k| k.strip_prefix(PREFIX))
                && pages.pick_source(id)
            {
                pages.move_source(delta);
                return run(pages.drop_source(true));
            }
        }
    }
    Task::none()
}
pub(super) fn source<'a>(
    app: &App,
    line: &Line,
    on: bool,
    id: &str,
    p: Palette,
) -> Element<'a, Message> {
    let key = pages::key(&line.key);
    let moving = app.settings_page.pages.order.picked.as_deref() == Some(id);
    let state = if moving {
        tr("Moving").into()
    } else {
        i18n::t(app.language, &line.value)
    };
    let focused = lit(app, &key);
    let active = focused || app.input.hovering(&key);
    let ink = if line.enabled { p.fg } else { p.muted };
    let caption = |s: String| {
        text(s)
            .font(tokens::face(650))
            .size(tokens::TYPE_14)
            .shaping(text::Shaping::Advanced)
            .color(ink)
    };
    let mut state_line = row![]
        .spacing(tokens::SPACE_2)
        .align_y(iced::Alignment::Center);
    if !state.is_empty() {
        state_line = state_line.push(
            text(state)
                .font(tokens::FONT_SEMIBOLD)
                .size(tokens::TYPE_12)
                .color(p.muted),
        );
    }
    state_line = state_line.push(ui::row::track(&line.key, on, p));
    let body = row![
        ui::motion::baseline(caption(line.label.clone()), tokens::LINE),
        Space::new().width(Length::Fill),
        container(state_line).align_right(tokens::ROW_CONTROL)
    ]
    .align_y(iced::Alignment::Center);
    let surface = container(body)
        .center_y(tokens::ROW_HEIGHT)
        .padding([0., tokens::SPACE_5 + tokens::LINE])
        .style(move |_| {
            let is = if active && !focused {
                ui::row::Ground::Hover
            } else {
                ui::row::Ground::Rest
            };
            ui::row::plain(is, p)
        });
    let mut area = mouse_area(ui::motion::animate(
        surface,
        ui::motion::Effect::Row,
        focused,
        line.enabled,
        iced::Color::TRANSPARENT,
    ));
    if line.enabled {
        area = area
            .on_press(msg(Gesture::Down(id.into())))
            .on_right_press(msg(Gesture::Pick(id.into())))
            .interaction(mouse::Interaction::Pointer);
    }
    hot(area.into(), &key)
}
