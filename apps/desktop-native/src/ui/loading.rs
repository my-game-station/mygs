//! `ui/Spinner.svelte` (the one turning circle) and `ui/LoadingLine.svelte` (a spinner and a
//! few words while content loads).

use crate::tokens::{self, Palette};
use iced::widget::{Space, row, text};
use iced::{Color, Element};

/// The loader circle at `turn` (0 to 1) of its rotation.
pub fn spinner<'a, M: 'a>(size: f32, ink: Color, turn: f32) -> Element<'a, M> {
    super::motion::layer(
        Space::new().width(size).height(size),
        super::motion::Effect::Spinner { turn, ink },
    )
}

/// A spinner and a few words, where what is awaited will stand.
pub fn waiting<'a, M: 'a>(line: String, p: Palette) -> Element<'a, M> {
    row![
        spinner(tokens::TYPE_16, p.loading, 0.),
        text(super::words(line))
            .size(tokens::TYPE_14)
            .shaping(text::Shaping::Advanced)
            .color(p.loading),
    ]
    .spacing(tokens::SPACE_3)
    .align_y(iced::Alignment::Center)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::layout_boxes;

    #[test]
    fn a_wait_has_its_spinner_before_its_words() {
        let line: Element<'static, ()> = waiting("Loading".into(), tokens::DARK);
        let boxes = layout_boxes(line);
        assert!(
            boxes
                .iter()
                .any(|b| b.width == tokens::TYPE_16 && b.height == tokens::TYPE_16 && b.x == 0.)
        );
    }
}
