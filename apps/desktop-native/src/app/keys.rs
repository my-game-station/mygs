//! Keyboard and pointer entry points.
use super::*;
use iced::{Event, keyboard, mouse};
/// Keyboard keys to navigation actions, as the web app's keyboard handler maps them.
pub fn key_action(key: &keyboard::Key) -> Option<&'static str> {
    use keyboard::key::Named;
    match key.as_ref() {
        keyboard::Key::Named(Named::ArrowUp) => Some("up"),
        keyboard::Key::Named(Named::ArrowDown) => Some("down"),
        keyboard::Key::Named(Named::ArrowLeft) => Some("left"),
        keyboard::Key::Named(Named::ArrowRight) => Some("right"),
        keyboard::Key::Named(Named::Enter | Named::Space) => Some("confirm"),
        keyboard::Key::Named(Named::Escape | Named::Backspace) => Some("back"),
        keyboard::Key::Named(Named::ContextMenu) | keyboard::Key::Character("y" | "Y") => {
            Some("menu")
        }
        keyboard::Key::Character("?") => Some("app-menu"),
        keyboard::Key::Character("n" | "N") => Some("notifications"),
        keyboard::Key::Character("/") => Some("search"),
        _ => None,
    }
}

/// A key press as the app reads it: F11 and a text field's Escape whoever has
/// the keys, the navigation keys only when nothing took them.
pub fn key_message(
    key: &keyboard::Key,
    modifiers: keyboard::Modifiers,
    status: event::Status,
) -> Option<Message> {
    use keyboard::key::Named;
    match key.as_ref() {
        keyboard::Key::Named(Named::F10)
            if modifiers.shift() && status == event::Status::Ignored =>
        {
            Some(Message::Navigate(InputMode::Keyboard, "library-context"))
        }
        keyboard::Key::Named(Named::F11) => Some(Message::Chrome(Chrome::Fullscreen)),
        keyboard::Key::Named(Named::Escape) if status == event::Status::Captured => {
            Some(Message::Escape)
        }
        _ if status == event::Status::Ignored
            && !(modifiers.control() || modifiers.alt() || modifiers.logo()) =>
        {
            if matches!(key, keyboard::Key::Named(Named::Tab)) {
                return Some(Message::Navigate(
                    InputMode::Keyboard,
                    if modifiers.shift() {
                        "reverse-tab"
                    } else {
                        "tab"
                    },
                ));
            }
            key_action(key).map(|action| Message::Navigate(InputMode::Keyboard, action))
        }
        _ => None,
    }
}

pub(super) fn on_event(
    event: Event,
    status: event::Status,
    _window: window::Id,
) -> Option<Message> {
    match event {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            modifiers,
            repeat,
            ..
        }) => {
            // A held Enter is one press, as a held A: its repeats would answer what it opened.
            key_message(&key, modifiers, status)
                .filter(|m| !(repeat && matches!(m, Message::Navigate(_, "confirm"))))
        }
        // The mouse's Back button is Back, as in the web app.
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Back)) => {
            Some(Message::Navigate(InputMode::Mouse, "back"))
        }
        Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::ButtonPressed(_)) => {
            Some(Message::Input(InputMode::Mouse))
        }
        Event::Window(window::Event::Moved(_)) => Some(Message::Moved(_window)),
        Event::Window(window::Event::Focused) => Some(Message::WindowFocused(true)),
        Event::Window(window::Event::Unfocused) => Some(Message::WindowFocused(false)),
        _ => None,
    }
}
