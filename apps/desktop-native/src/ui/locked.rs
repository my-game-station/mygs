//! A row that cannot be used here: its label, then a muted line ("Do this on Den", "Open on
//! Den") where the value would be. No value, no press, no chevron; focus still lights it.
use super::row::{End, Row};
use crate::accessibility::{self as a11y, Spec};
use crate::tokens::Palette;
use iced::Element;

pub fn row<'a, M: Clone + 'static>(
    label: &str,
    line: &str,
    lit: bool,
    palette: Palette,
) -> Element<'a, M> {
    let semantic = a11y::press(
        || Spec {
            value: Some(line.to_owned()),
            ..Spec::button(label, false)
        },
        &None::<M>,
    );
    let row = Row::new(label, End::value(line), lit);
    let row = super::row::row_button(
        row.parts(palette, palette.fg, palette.muted),
        lit,
        true,
        palette,
        None,
    );
    a11y::control(row, semantic)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens;

    #[test]
    fn a_locked_row_keeps_the_row_height() {
        let boxes = crate::input::layout_boxes(row::<()>(
            "Game locations",
            "Do this on Den",
            true,
            tokens::DARK,
        ));
        assert_eq!(boxes[0].height, tokens::ROW_HEIGHT);
    }
}
