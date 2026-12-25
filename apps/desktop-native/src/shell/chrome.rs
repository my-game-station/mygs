//! `shell/WindowChrome.svelte`: the app draws its own title bar (the window has no system
//! decorations). One bar: the accounts and the bell, the tabs in the window's middle, then
//! Fullscreen, Exit MyGS and the window buttons. It drags the window wherever nothing
//! stands. The window's edges resize it while it is neither maximized nor fullscreen.
use crate::app::{App, Message};
use crate::i18n::tr;
use crate::tokens::{self, Palette};
use crate::{icons, ui};
use iced::mouse;
use iced::widget::{Space, button, column, container, mouse_area, row, stack};
use iced::window::Direction;
use iced::{Element, Length};

/// What the chrome's controls ask for.
#[derive(Clone, Debug)]
pub enum Chrome {
    Notifications,
    Refresh,
    Drag,
    Fullscreen,
    Exit,
    Minimize,
    ToggleMaximize,
    Close,
    Resize(Direction),
}

impl Chrome {
    pub(crate) fn key(&self) -> &'static str {
        match self {
            Self::Notifications => "chrome:notifications",
            Self::Refresh => "chrome:refresh",
            Self::Exit => "chrome:exit",
            Self::Fullscreen => "chrome:fullscreen",
            Self::Minimize => "chrome:minimize",
            Self::ToggleMaximize => "chrome:maximize",
            Self::Close => "chrome:close",
            Self::Drag | Self::Resize(_) => unreachable!("pointer gesture"),
        }
    }
}
use crate::views::library::lit;

/// The chrome's state the window reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowState {
    pub maximized: bool,
    pub fullscreen: bool,
}

impl WindowState {
    /// The edges resize only a window that can change size by hand.
    pub fn resizable(self) -> bool {
        !self.maximized && !self.fullscreen
    }
    /// The size button's icon.
    pub fn size_icon(self) -> &'static str {
        if self.maximized { "copy" } else { "square" }
    }
}

pub(super) fn glyph(name: &str, size: f32, ink: iced::Color) -> iced::widget::Svg<'static> {
    if let Some(shape) = icons::optical(&format!("window/{name}")) {
        ui::glyph(shape, size, ink)
    } else {
        ui::icon(name, size, ink)
    }
}

fn control<'a>(
    app: &App,
    icon: &str,
    palette: Palette,
    enabled: bool,
    danger: bool,
    message: Message,
) -> Element<'a, Message> {
    let opacity = if enabled { 1. } else { tokens::DISABLED };
    let size = match icon {
        "minus" | "bell" => tokens::TYPE_16,
        "square" | "copy" => tokens::TYPE_14,
        "x" => tokens::BUTTON_ICON,
        _ => tokens::CHROME_ICON,
    };
    let inset = if size % 2. == 0. { 0. } else { tokens::LINE };
    let body = container(glyph(icon, size, palette.fg).opacity(opacity))
        .padding(iced::Padding {
            left: inset,
            top: inset,
            ..Default::default()
        })
        .center_x(super::bar::button(app))
        .center_y(tokens::CHROME_BUTTON);
    let lit = match &message {
        Message::Chrome(action) => lit(app, action.key()),
        _ => false,
    };
    chrome_button(body.into(), enabled, danger, message, lit)
}
pub(super) fn chrome_button<'a>(
    body: Element<'a, Message>,
    enabled: bool,
    danger: bool,
    message: Message,
    lit: bool,
) -> Element<'a, Message> {
    let over = if danger {
        tokens::CLOSE_HOVER
    } else {
        tokens::CHROME_HOVER
    };
    let key = match &message {
        Message::Chrome(c) => c.key(),
        _ => "chrome:control",
    };
    let semantic = crate::accessibility::enabled().then(|| {
        let name = match &message {
            Message::Chrome(Chrome::Notifications) => tr("Notifications"),
            Message::Chrome(Chrome::Refresh) => tr("Refresh"),
            Message::Chrome(Chrome::Exit) => tr("Exit MyGS"),
            Message::Chrome(Chrome::Fullscreen) => tr("Toggle fullscreen"),
            Message::Chrome(Chrome::Minimize) => tr("Minimize"),
            Message::Chrome(Chrome::ToggleMaximize) => tr("Toggle maximize"),
            Message::Chrome(Chrome::Close) => tr("Close window"),
            _ => tr("Window action"),
        };
        (
            crate::accessibility::Spec::button(name, enabled),
            crate::accessibility::Actions::click(enabled.then(|| message.clone())),
        )
    });
    let control = button(body)
        .padding(0)
        .on_press_maybe(enabled.then_some(message))
        .style(|_, _| button::Style::default());
    ui::bound(
        key,
        crate::accessibility::control(
            ui::motion::animate(control, ui::motion::Effect::Chrome, lit, enabled, over),
            semantic,
        ),
    )
}

pub fn view(app: &App) -> Element<'_, Message> {
    let palette = tokens::DARK;
    let free = app.route.modal.is_empty();
    let native = app.window.is_some();
    let state = app.window_state;
    let chrome = |c: Chrome| Message::Chrome(c);
    let drag = mouse_area(
        Space::new()
            .width(Length::Fill)
            .height(tokens::WINDOW_CHROME_HEIGHT),
    )
    .on_press(chrome(Chrome::Drag))
    .on_double_click(chrome(Chrome::ToggleMaximize));
    let full = if state.fullscreen {
        "minimize-2"
    } else {
        "maximize-2"
    };
    let window = |icon, danger, action| control(app, icon, palette, native, danger, chrome(action));
    // Fullscreen's own button is the way back from it.
    let size =
        (!state.fullscreen).then(|| window(state.size_icon(), false, Chrome::ToggleMaximize));
    let buttons = container(
        row![
            Space::new().width(Length::Fill),
            window(full, false, Chrome::Fullscreen),
            control(app, "power", palette, free, false, chrome(Chrome::Exit)),
            window("minus", false, Chrome::Minimize),
        ]
        .extend(size)
        .push(window("x", true, Chrome::Close))
        .align_y(iced::Alignment::Center),
    )
    .center_y(tokens::WINDOW_CHROME_HEIGHT)
    .width(Length::Fill);
    let tabs = crate::accessibility::mark(super::top_nav::view(app), || {
        crate::accessibility::Spec::new(accesskit::Role::Navigation, "")
    });
    stack![drag, buttons, super::accounts::view(app), tabs]
        .height(tokens::WINDOW_CHROME_HEIGHT)
        .width(Length::Fill)
        .into()
}

/// Resize grips along the window's edges and corners, laid over the app.
pub fn resize_edges<'a>(state: WindowState) -> Element<'a, Message> {
    if !state.resizable() {
        return Space::new().into();
    }
    let edge = tokens::RESIZE_EDGE;
    let grip = |direction: Direction, width: Length, height: Length| -> Element<'a, Message> {
        let cursor = match direction {
            Direction::North | Direction::South => mouse::Interaction::ResizingVertically,
            Direction::East | Direction::West => mouse::Interaction::ResizingHorizontally,
            Direction::NorthWest | Direction::SouthEast => {
                mouse::Interaction::ResizingDiagonallyDown
            }
            Direction::NorthEast | Direction::SouthWest => mouse::Interaction::ResizingDiagonallyUp,
        };
        mouse_area(Space::new().width(width).height(height))
            .on_press(Message::Chrome(Chrome::Resize(direction)))
            .interaction(cursor)
            .into()
    };
    let (e, fill) = (Length::Fixed(edge), Length::Fill);
    column![
        row![
            grip(Direction::NorthWest, e, e),
            grip(Direction::North, fill, e),
            grip(Direction::NorthEast, e, e)
        ],
        row![
            grip(Direction::West, e, fill),
            Space::new().width(fill).height(fill),
            grip(Direction::East, e, fill)
        ]
        .height(fill),
        row![
            grip(Direction::SouthWest, e, e),
            grip(Direction::South, fill, e),
            grip(Direction::SouthEast, e, e)
        ],
    ]
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_resize_only_a_normal_window_and_the_size_button_names_the_way_back() {
        let normal = WindowState::default();
        assert!(normal.resizable());
        assert_eq!(normal.size_icon(), "square");
        let maximized = WindowState {
            maximized: true,
            fullscreen: false,
        };
        assert!(!maximized.resizable());
        assert_eq!(maximized.size_icon(), "copy");
        let full = WindowState {
            maximized: true,
            fullscreen: true,
        };
        assert!(!full.resizable());
    }
}
