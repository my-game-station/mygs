//! A card has one navigation item. Its pointer actions are independent.
use crate::tokens::{self, Palette};
use iced::{
    Border, Element, Length,
    widget::{button, column, container, mouse_area},
};

#[derive(Clone, Default)]
pub struct Card {
    pub focused: bool,
    pub selected: bool,
    pub wide: bool,
    pub square: bool,
    pub height: Option<f32>,
    /// What a screen reader says after the card's first line.
    pub value: Option<String>,
}
impl Card {
    pub fn view<'a, M: Clone + 'static>(
        self,
        slots: Vec<Element<'a, M>>,
        p: Palette,
        press: Option<M>,
        menu: Option<M>,
    ) -> Element<'a, M> {
        let enabled = press.is_some();
        let semantic = crate::accessibility::press(
            || crate::accessibility::Spec {
                selected: Some(self.selected),
                value: self.value,
                ..crate::accessibility::Spec::button("", enabled)
            },
            &press,
        );
        let selected = self.selected;
        let pad = if self.wide {
            [tokens::SPACE_5, tokens::SPACE_6]
        } else {
            [tokens::SPACE_4; 2]
        };
        let body = container(column(slots).spacing(tokens::SPACE_3)).padding(pad);
        let body = if self.square {
            body.center(tokens::SQUARE_CARD)
        } else {
            body.width(Length::Fill)
        };
        let body = if let Some(height) = self.height {
            body.height(height)
        } else {
            body
        };
        let card = button(body)
            .padding(0)
            .on_press_maybe(press)
            .style(move |_, status| {
                let opacity = if enabled { 1. } else { 0.6 };
                let bg = if selected {
                    p.accent_soft
                } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                    p.raised
                } else {
                    p.surface
                };
                button::Style {
                    background: Some(bg.scale_alpha(opacity).into()),
                    text_color: p.fg.scale_alpha(opacity),
                    border: Border {
                        radius: tokens::RADIUS_CARD.into(),
                        width: if selected { tokens::LINE } else { 0. },
                        color: p.accent,
                    },
                    ..Default::default()
                }
            });
        let card = super::motion::animate(
            card,
            super::motion::Effect::Card,
            self.focused,
            enabled,
            iced::Color::TRANSPARENT,
        );
        let card = crate::accessibility::control(card, semantic);
        match menu {
            Some(m) => mouse_area(card).on_right_press(m).into(),
            None => card,
        }
    }
}

pub fn initials(name: &str) -> String {
    let letters: String = name
        .split_whitespace()
        .take(2)
        .filter_map(|part| part.chars().next())
        .flat_map(char::to_uppercase)
        .collect();
    if letters.is_empty() {
        "?".into()
    } else {
        letters
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn square_keeps_one_size_in_every_state() {
        for focused in [true, false] {
            for enabled in [true, false] {
                let card = Card {
                    square: true,
                    focused,
                    ..Default::default()
                }
                .view(
                    vec![iced::widget::text("Host").into()],
                    tokens::DARK,
                    enabled.then_some(()),
                    Some(()),
                );
                assert_eq!(
                    crate::input::layout_boxes(card)[0].size(),
                    iced::Size::new(160., 160.)
                );
            }
        }
    }
    #[test]
    fn avatar_fallback_uses_two_words() {
        assert_eq!(initials(" ali  khan test"), "AK");
        assert_eq!(initials("  "), "?");
    }
}
