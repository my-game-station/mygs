//! A toggle_list writes the enabled ids in visual order, preserving the page revision.
use super::*;
use crate::i18n::tr;
use iced::keyboard::{self, key::Named};

#[derive(Debug, Clone)]
pub enum Event {
    Start(String),
    Drop(String),
    Move(i32),
    Cancel,
}
pub(super) fn listen(
    event: iced::Event,
    _: iced::event::Status,
    _: iced::window::Id,
) -> Option<Message> {
    match event {
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(key),
            modifiers,
            ..
        }) if modifiers.alt() => match key {
            Named::ArrowUp => Some(Message::Game(Msg::Mod(Event::Move(-1)))),
            Named::ArrowDown => Some(Message::Game(Msg::Mod(Event::Move(1)))),
            _ => None,
        },
        iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => {
            Some(Message::Game(Msg::Mod(Event::Cancel)))
        }
        _ => None,
    }
}
pub fn entries(item: &Value) -> impl Iterator<Item = (String, &Value)> {
    item["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(move |e| {
            Some((
                format!(
                    "panel:toggle:{}.{}",
                    item["id"].as_str()?,
                    e["id"].as_str()?
                ),
                e,
            ))
        })
}
pub fn rows<'a>(app: &App, item: &Value, p: Palette) -> Vec<Element<'a, Message>> {
    let locked = current(app).is_none_or(Game::running) || item["disabled"] == true;
    entries(item)
        .map(|(key, e)| {
            let on = item["value"]
                .as_array()
                .is_some_and(|v| v.contains(&e["id"]));
            let label = e["label"].as_str().unwrap_or_default();
            if locked || e["disabled"] == true {
                ui::bound(
                    &key,
                    Row::new(
                        label,
                        End::value(if on { tr("On") } else { tr("Off") }),
                        lit(app, &key),
                    )
                    .view(p, None),
                )
            } else {
                let content = row![
                    text(label.to_owned())
                        .size(tokens::TYPE_14)
                        .font(tokens::face(650))
                        .color(p.fg),
                    Space::new().width(Length::Fill),
                    container(ui::row::track(&key, on, p)).center_x(tokens::ROW_CONTROL)
                ]
                .align_y(iced::Alignment::Center);
                let focus = lit(app, &key);
                let line = container(content)
                    .padding([0., tokens::SPACE_5])
                    .center_y(tokens::ROW_HEIGHT)
                    .style(move |_| ui::row::plain(ui::row::Ground::focus(focus), p));
                hot(
                    mouse_area(line)
                        .on_press(Message::Game(Msg::Mod(Event::Start(key.clone()))))
                        .on_release(Message::Game(Msg::Mod(Event::Drop(key.clone()))))
                        .into(),
                    &key,
                )
            }
        })
        .collect()
}
pub fn update(app: &mut App, event: Event) -> Task<Message> {
    let Some(p) = app.panel.as_mut() else {
        return Task::none();
    };
    match event {
        Event::Cancel => p.drag = None,
        Event::Start(key) => {
            app.focus.focus(key.clone());
            p.drag = Some(key)
        }
        Event::Drop(target) => {
            if let Some(key) = p.drag.take() {
                if target != key {
                    app.focus.focused = None
                }
                return edit(app, &key, Some(&target), 0);
            }
        }
        Event::Move(delta) => {
            if let Some(key) = app.focus.focused.clone() {
                return edit(app, &key, None, delta);
            }
        }
    }
    Task::none()
}
pub fn edit(app: &mut App, key: &str, target: Option<&str>, delta: i32) -> Task<Message> {
    if current(app).is_none_or(Game::running) {
        return Task::none();
    }
    let Some(p) = app.panel.as_mut() else {
        return Task::none();
    };
    let Some((id, entries, on)) = change(p, key, target, delta) else {
        return Task::none();
    };
    let call = p.source_write(&id, json!(on));
    if call.is_some() {
        // The rows keep the order just sent, so a quick second change starts from it.
        p.page["sections"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .flat_map(|s| s["items"].as_array_mut().into_iter().flatten())
            .filter(|i| i["kind"] == "toggle_list" && i["id"] == id)
            .for_each(|i| i["entries"] = json!(entries));
    }
    run_panel(p.instance, call.into_iter().collect())
}
/// The list a change is about: its id, its entries in their new order and the ids now on.
fn change(
    p: &Panel,
    key: &str,
    target: Option<&str>,
    delta: i32,
) -> Option<(String, Vec<Value>, Vec<Value>)> {
    for section in p.sections(p.tab) {
        for item in section["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| v["kind"] == "toggle_list" && v["disabled"] != true)
        {
            let mut rows = entries(item).collect::<Vec<_>>();
            let Some(at) = rows.iter().position(|(k, _)| k == key) else {
                continue;
            };
            if rows[at].1["disabled"] == true {
                continue;
            }
            let mut enabled = item["value"].as_array().cloned().unwrap_or_default();
            let before = enabled.clone();
            if target.is_some_and(|k| k != key) || delta != 0 {
                if item["orderable"] != true {
                    return None;
                }
                let end = if let Some(to) = target {
                    rows.iter().position(|(k, _)| k == to)
                } else {
                    at.checked_add_signed(delta as isize)
                };
                let end = end.filter(|&i| i < rows.len())?;
                let row = rows.remove(at);
                rows.insert(end, row);
            } else {
                let id = &rows[at].1["id"];
                if enabled.contains(id) {
                    enabled.retain(|v| v != id)
                } else {
                    enabled.push(id.clone())
                }
            }
            let next = rows
                .iter()
                .map(|(_, v)| &v["id"])
                .filter(|id| enabled.contains(id))
                .cloned()
                .collect::<Vec<_>>();
            if next == before {
                return None;
            }
            let entries = rows.into_iter().map(|(_, v)| v.clone()).collect();
            return Some((item["id"].as_str()?.to_owned(), entries, next));
        }
    }
    None
}
