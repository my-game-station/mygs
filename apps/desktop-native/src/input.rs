//! The input mode: the last kind of event the player used (mouse, keyboard or controller).
//! Views read it to show hover icons or focus visuals; it never changes a layout size. The
//! web app keeps the same state in `state/appState.ts` (`inputMode`, keyboard at start).
use crate::focus::Focus;
use crate::{icons, tokens};
use iced::widget::{button, row, svg};
use iced::{Background, Color, Element};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum InputMode {
    Mouse,
    #[default]
    Keyboard,
    Controller,
}

impl InputMode {
    /// Focus visuals (grow, glow and tint) show for keyboard and controller, not the mouse.
    pub fn shows_focus(self) -> bool {
        self != InputMode::Mouse
    }
    /// Hover action icons show for the mouse only; the pad reaches the same actions by menu.
    pub fn shows_hover(self) -> bool {
        self == InputMode::Mouse
    }
}

/// The mode plus the item under the pointer, so a switch away from the mouse lands there.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Input {
    pub mode: InputMode,
    pub hovered: Option<String>,
}

impl Input {
    /// Records the mode of the latest event. Leaving the mouse puts focus on the hovered
    /// item, or leaves it on the last focused one, and returns true: that first press only
    /// shows where focus is, since the mouse hid it.
    pub fn switch(&mut self, mode: InputMode, focus: &mut Focus) -> bool {
        let left_mouse = self.mode == InputMode::Mouse && mode != InputMode::Mouse;
        self.mode = mode;
        if left_mouse && let Some(key) = &self.hovered {
            focus.focus(key.clone());
        }
        left_mouse
    }

    pub fn hover(&mut self, key: String) {
        self.hovered = Some(key);
    }

    /// The pointer left `key`; a later enter on another item may already have replaced it.
    pub fn unhover(&mut self, key: &str) {
        if self.hovered.as_deref() == Some(key) {
            self.hovered = None;
        }
    }

    pub fn hovering(&self, key: &str) -> bool {
        self.hovered.as_deref() == Some(key)
    }
}

/// A focusable item that grows when lit. `float` scales at draw time only, so the layout
/// around it never moves.
pub fn grow<'a, M: 'a>(content: impl Into<Element<'a, M>>, lit: bool) -> Element<'a, M> {
    crate::ui::motion::animate(
        content,
        crate::ui::motion::Effect::Control,
        lit,
        true,
        Color::TRANSPARENT,
    )
}

/// Small action icons after an item (a pencil to rename, for example), shown for the
/// mouse while it hovers the item. Hidden, they keep their space, draw nothing and take no
/// clicks, so switching input shifts nothing.
pub fn hover_actions<'a, M: Clone + 'static>(
    content: impl Into<Element<'a, M>>,
    actions: Vec<(&'static str, M)>,
    shown: bool,
    ink: Color,
) -> Element<'a, M> {
    let ink = if shown { ink } else { Color::TRANSPARENT };
    actions
        .into_iter()
        .fold(
            row![content.into()]
                .spacing(tokens::SPACE_1)
                .align_y(iced::Alignment::Center),
            |actions, (icon, message)| {
                let message = shown.then_some(message);
                let semantic = crate::accessibility::press(
                    || crate::accessibility::Spec {
                        hidden: !shown,
                        ..crate::accessibility::Spec::button(
                            crate::ui::button::icon_label(icon),
                            shown,
                        )
                    },
                    &message,
                );
                let action: Element<'a, M> = button(
                    svg(icons::known(icon))
                        .opacity(f32::from(shown))
                        .width(tokens::ICON)
                        .height(tokens::ICON)
                        .style(move |_, _| svg::Style { color: Some(ink) }),
                )
                .padding(tokens::SPACE_1)
                .on_press_maybe(message)
                .style(move |_, status| button::Style {
                    background: (shown && status == button::Status::Hovered)
                        .then_some(Background::Color(tokens::FOCUS_TINT)),
                    border: iced::Border {
                        radius: tokens::RADIUS_CONTROL.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .into();
                actions.push(crate::accessibility::control(action, semantic))
            },
        )
        .into()
}

/// Every box an element lays out to, depth first, for tests that compare layouts.
#[cfg(test)]
pub fn layout_boxes<M>(mut element: Element<'_, M>) -> Vec<iced::Rectangle> {
    use iced::advanced::renderer::Headless;
    use iced::advanced::{layout, widget::Tree};
    fn walk(node: &layout::Node, at: iced::Vector, out: &mut Vec<iced::Rectangle>) {
        let bounds = node.bounds() + at;
        out.push(bounds);
        for child in node.children() {
            walk(child, iced::Vector::new(bounds.x, bounds.y), out);
        }
    }
    let renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
        tokens::FONT,
        iced::Pixels(tokens::TYPE_16),
        Some("tiny-skia"),
    ))
    .expect("the tiny-skia renderer needs no GPU");
    let mut tree = Tree::new(&element);
    let limits = layout::Limits::new(iced::Size::ZERO, crate::window::SIZE);
    let node = element
        .as_widget_mut()
        .layout(&mut tree, &renderer, &limits);
    let mut out = Vec::new();
    walk(&node, iced::Vector::ZERO, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::widget::text;

    #[test]
    fn starts_on_keyboard_and_only_the_mouse_hides_focus() {
        assert_eq!(InputMode::default(), InputMode::Keyboard);
        assert!(InputMode::Keyboard.shows_focus());
        assert!(InputMode::Controller.shows_focus());
        assert!(!InputMode::Mouse.shows_focus());
        assert!(InputMode::Mouse.shows_hover());
        assert!(!InputMode::Controller.shows_hover());
    }

    #[test]
    fn leaving_the_mouse_lands_focus_on_the_hovered_item_else_the_last_focused() {
        let mut focus = Focus::default();
        focus.focus("a");
        let mut input = Input::default();
        // Keyboard to pad is no switch away from the mouse: nothing lands, the press moves.
        assert!(!input.switch(InputMode::Controller, &mut focus));
        assert!(!input.switch(InputMode::Mouse, &mut focus));
        input.hover("b".into());
        assert!(input.switch(InputMode::Controller, &mut focus));
        assert_eq!(focus.focused.as_deref(), Some("b"));
        assert!(
            !input.switch(InputMode::Controller, &mut focus),
            "only the first press"
        );

        // The pointer left every item: focus stays where it was last.
        input.switch(InputMode::Mouse, &mut focus);
        input.hover("c".into());
        input.unhover("c");
        assert!(input.switch(InputMode::Keyboard, &mut focus));
        assert_eq!(focus.focused.as_deref(), Some("b"));

        // A late exit from an item the pointer already left does not clear the new one.
        input.switch(InputMode::Mouse, &mut focus);
        input.hover("d".into());
        input.unhover("c");
        assert!(input.hovering("d"));
    }

    #[test]
    fn hover_icons_and_focus_growth_never_change_layout_sizes() {
        let item = |shown: bool, lit: bool| -> Element<'static, ()> {
            grow(
                hover_actions(
                    text("Game").size(tokens::TYPE_16),
                    vec![("pencil", ())],
                    shown,
                    Color::WHITE,
                ),
                lit,
            )
        };
        let hovered = layout_boxes(item(true, false));
        assert!(hovered.len() > 2, "the item and its icon lay out");
        assert_eq!(hovered, layout_boxes(item(false, true)));
        assert_eq!(hovered, layout_boxes(item(false, false)));
    }
}
