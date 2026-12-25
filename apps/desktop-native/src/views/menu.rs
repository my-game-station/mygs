//! The menu of actions over the window. A cover, a copy in Variants, an account and a device
//! each say what is in theirs and what an item does; everything else is the same here.
use super::{devices, game, library, settings::accounts};
use crate::app::{App, Message};
use crate::state::menu::Menu;
use crate::ui::dialog::Kind;
use crate::views::window::{Part, Sheet};
use iced::Task;

/// The menu that is open.
pub fn current(app: &App) -> Option<Menu> {
    match app.route.modal.as_str() {
        library::context::MODAL => Some(library::context::menu(app)),
        game::variants::MENU => game::variants::action_menu(app),
        accounts::MENU => accounts::action_menu(app),
        devices::MENU => devices::action_menu(app),
        _ => None,
    }
}

pub fn active(app: &App) -> bool {
    current(app).is_some()
}

pub(crate) fn sheet(app: &App) -> Option<Sheet> {
    let menu = current(app)?;
    Some(Sheet {
        title: menu.title,
        body: [
            (!menu.note.is_empty()).then(|| Part::Line(menu.note)),
            (!menu.problem.is_empty()).then(|| Part::Warning(menu.problem)),
        ]
        .into_iter()
        .flatten()
        .chain(menu.items.into_iter().map(Part::Action))
        .collect(),
        kind: Kind::Menu,
        ..Default::default()
    })
}

/// A, Enter or a click on an item.
pub fn press(app: &mut App, key: &str) -> Task<Message> {
    match app.route.modal.as_str() {
        library::context::MODAL => library::context::act(app, key),
        game::variants::MENU => game::variants::menu_action(app, key),
        accounts::MENU => accounts::confirm(app, key).unwrap_or_else(Task::none),
        devices::MENU => devices::confirm(app, key).unwrap_or_else(Task::none),
        _ => Task::none(),
    }
}
