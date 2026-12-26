//! The screens.
use crate::app::Message;
pub mod app_update;
#[cfg(test)]
mod control_shots;
#[cfg(test)]
mod control_tests;
pub mod devices;
pub mod dialogs;
pub mod downloads;
pub mod game;
pub mod library;
pub mod menu;
pub mod next;
pub mod notifications;
pub mod settings;
#[cfg(test)]
mod states_tests;
pub mod store;
pub(crate) mod window;

/// The focused option of an open list: its focus key is `prefix` and its place.
fn option_at(app: &crate::app::App, prefix: &str) -> Option<usize> {
    let key = app.focus.focused.as_deref()?.strip_prefix(prefix)?;
    key.parse().ok()
}

/// A control the pointer can land focus on. Rows come and go by themselves here, so a press is
/// for this key alone, whatever stands in its place at the release.
fn hot<'a>(content: iced::Element<'a, Message>, key: &str) -> iced::Element<'a, Message> {
    let control = iced::widget::mouse_area(crate::ui::found(key, content))
        .on_enter(Message::Hover(key.to_owned()))
        .on_exit(Message::Unhover(key.to_owned()));
    crate::ui::motion::entry(key, control)
}
