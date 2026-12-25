//! The on-screen keyboard: typing by pad into the command palette and into any text field.
//! The pad moves over the keys and A types the lit one; X deletes, Y is a
//! space, B closes. A field's value stays with its screen: each key sends the screen's own
//! input message, so the keyboard and a typed key change the same state.
use crate::app::{App, Message};
use crate::focus::Direction;
use crate::i18n::tr;
use crate::input::InputMode;
use crate::tokens::{self, Palette};
use crate::views::{dialogs::sign_in, library as library_view, settings as settings_view};
use iced::widget::{Space, button, column, container, row, scrollable, text};
use iced::{Background, Border, Element, Length, Task};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Shift,
    Symbols,
    Space,
    Delete,
    /// A new line, only in a field that takes several.
    Line,
    Done,
}

const LETTERS: [&str; 4] = ["1234567890", "qwertyuiop", "asdfghjkl'", "zxcvbnm-.:"];
// The rest of printable ASCII, in the same shape so the lit key stays put across pages.
const SYMBOLS: [&str; 4] = ["1234567890", "!@#$%^&*()", "_+=?/\\|~`\"", ",;<>[]{}'-"];
const LAST: [Key; 5] = [Key::Shift, Key::Symbols, Key::Space, Key::Delete, Key::Done];

/// How high `keys` are.
pub const HEIGHT: f32 = 5. * tokens::SPACE_10 + 4. * tokens::SPACE_1;

/// The keys, row by row: digits, three rows of letters (or symbols), then Shift, Symbols,
/// Space, Delete, New line when `lines`, and Done.
pub fn rows(symbols: bool, lines: bool) -> Vec<Vec<Key>> {
    let page = if symbols { SYMBOLS } else { LETTERS };
    let mut rows: Vec<Vec<Key>> = page
        .iter()
        .map(|r| r.chars().map(Key::Char).collect())
        .collect();
    let mut last = LAST.to_vec();
    if lines {
        last.insert(LAST.len() - 1, Key::Line);
    }
    rows.push(last);
    rows
}

/// The lit key, the one-shot Shift, the page shown and whether the field takes several lines.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Osk {
    pub row: usize,
    pub col: usize,
    pub shift: bool,
    pub symbols: bool,
    pub lines: bool,
}

impl Osk {
    pub(crate) fn accessibility_focus(&mut self, key: &str) -> bool {
        let Some((row, col)) = key.strip_prefix("osk:").and_then(|key| key.split_once(':')) else {
            return false;
        };
        let (Ok(row), Ok(col)) = (row.parse::<usize>(), col.parse::<usize>()) else {
            return false;
        };
        if !self.rows().get(row).is_some_and(|keys| col < keys.len()) {
            return false;
        }
        self.row = row;
        self.col = col;
        true
    }

    pub(crate) fn accessibility_key(&self) -> String {
        format!("osk:{}:{}", self.row, self.col)
    }

    fn rows(&self) -> Vec<Vec<Key>> {
        rows(self.symbols, self.lines)
    }

    pub fn key(&self) -> Key {
        self.rows()[self.row][self.col]
    }

    /// Moves the lit key; false at an edge (Up from the top row leaves for the palette's list).
    pub fn step(&mut self, direction: Direction) -> bool {
        let rows = self.rows();
        let len = |r: usize| rows[r].len();
        let to_row = match direction {
            Direction::Left if self.col > 0 => {
                self.col -= 1;
                return true;
            }
            Direction::Right if self.col + 1 < len(self.row) => {
                self.col += 1;
                return true;
            }
            Direction::Up if self.row > 0 => self.row - 1,
            Direction::Down if self.row + 1 < rows.len() => self.row + 1,
            _ => return false,
        };
        // Rows differ in length: land on the key under the same share of the row.
        self.col = (self.col * len(to_row) / len(self.row)).min(len(to_row) - 1);
        self.row = to_row;
        true
    }

    /// Types `key` into `value`; true for Done.
    pub fn press(&mut self, key: Key, value: &mut String) -> bool {
        match key {
            Key::Char(c) => {
                if self.shift {
                    value.extend(c.to_uppercase());
                } else {
                    value.push(c);
                }
                self.shift = false;
            }
            Key::Shift => self.shift = !self.shift,
            Key::Symbols => self.symbols = !self.symbols,
            Key::Space => value.push(' '),
            Key::Delete => {
                value.pop();
            }
            Key::Line => value.push('\n'),
            Key::Done => return true,
        }
        false
    }

    /// The pad's shortcuts and A: the key an action types, if any.
    pub fn key_for(&self, action: &str) -> Option<Key> {
        match action {
            "confirm" => Some(self.key()),
            "filters" => Some(Key::Delete),
            "menu" => Some(Key::Space),
            _ => None,
        }
    }
}

/// A text field the keyboard can type into: its value, how its screen takes a new value,
/// and what Enter in it sends.
pub struct Field {
    pub value: String,
    pub secure: bool,
    /// Takes several lines: the keyboard has a key for a new one.
    pub lines: bool,
    pub input: Box<dyn Fn(String) -> Message>,
    pub submit: Option<Message>,
}

/// The text field with this focus key, from the screen that draws it.
pub fn field(app: &App, key: &str) -> Option<Field> {
    library_view::text_field(app, key)
        .or_else(|| settings_view::text_field(app, key))
        .or_else(|| sign_in::text_field(app, key))
        .or_else(|| crate::views::devices::text_field(app, key))
        .or_else(|| crate::views::store::text_field(app, key))
        .or_else(|| crate::views::game::text_field(app, key))
        .or_else(|| crate::views::dialogs::question::text_field(app, key))
}

/// The keyboard over a text field: the field's focus key and the keys' state.
#[derive(Clone, Debug, PartialEq)]
pub struct Typing {
    pub key: String,
    pub osk: Osk,
}

/// Whether a keyboard has the pad: over a field or in the palette.
pub fn up(app: &App) -> bool {
    app.typing.is_some() || app.palette.is_some()
}

/// A on a text field with the pad opens the keyboard over it.
pub fn open(app: &mut App, key: String) {
    let lines = field(app, &key).is_some_and(|field| field.lines);
    app.typing = Some(Typing {
        key,
        osk: Osk {
            lines,
            ..Default::default()
        },
    });
}

/// While the keyboard is up it has the pad: moving, typing, B to close. None when it is not up.
pub fn navigate(app: &mut App, action: &str) -> Option<Task<Message>> {
    // A field that went while the keyboard was up takes it along; the pad is free again.
    if field(app, &app.typing.as_ref()?.key).is_none() {
        app.typing = None;
        return None;
    }
    let typing = app.typing.as_mut()?;
    if action == "back" {
        app.typing = None;
        return Some(Task::none());
    }
    if let Some(direction) = crate::state::navigation::direction(action) {
        typing.osk.step(direction);
        return Some(Task::none());
    }
    let key = typing.osk.key_for(action);
    Some(key.map_or_else(Task::none, |key| press(app, key)))
}

/// A key, from the pad or a click: the field's screen gets the new value; Done closes the
/// keyboard and sends the field's Enter.
pub fn press(app: &mut App, key: Key) -> Task<Message> {
    let Some(typing) = app.typing.as_mut() else {
        return Task::none();
    };
    let target = typing.key.clone();
    let Some(field) = field(app, &target) else {
        app.typing = None;
        return Task::none();
    };
    let mut value = field.value.clone();
    let Some(typing) = app.typing.as_mut() else {
        return Task::none();
    };
    if typing.osk.press(key, &mut value) {
        app.typing = None;
        // A screen takes its Enter as a click; the pad is still in hand.
        let mode = app.input.mode;
        let task = field
            .submit
            .map_or_else(Task::none, |submit| app.update(submit));
        app.input.mode = mode;
        return task;
    }
    if value == field.value {
        return Task::none();
    }
    app.update((field.input)(value))
}

/// The keys as a block, the lit one tinted and grown while the pad or keyboard drives. They
/// read from left to right in a mirrored window too: mirrored twice, they stay.
pub fn keys<'a, M: Clone + 'static>(
    osk: &Osk,
    lit: bool,
    palette: Palette,
    on_key: impl Fn(Key) -> M,
) -> Element<'a, M> {
    let rows = osk.rows();
    let lines = rows.iter().enumerate().map(|(r, keys)| {
        let cells = keys.iter().enumerate().map(|(c, key)| {
            let here = lit && osk.row == r && osk.col == c;
            let on = (*key == Key::Shift && osk.shift) || (*key == Key::Symbols && osk.symbols);
            crate::accessibility::keyed(
                || format!("osk:{r}:{c}"),
                key_view(*key, osk.shift, on, here, palette, on_key(*key)),
            )
        });
        row(cells).spacing(tokens::SPACE_1).into()
    });
    let keys = column(lines).spacing(tokens::SPACE_1);
    crate::ui::mirror::mirror(keys, crate::ui::rtl())
}

fn key_view<'a, M: Clone + 'static>(
    key: Key,
    shift: bool,
    on: bool,
    lit: bool,
    palette: Palette,
    on_press: M,
) -> Element<'a, M> {
    let face: Element<'a, M> = match key {
        Key::Char(c) if shift => text(c.to_uppercase().to_string()).into(),
        Key::Char(c) => text(c.to_string()).into(),
        // Icons, not words: the keys read the same in every language.
        Key::Shift => crate::ui::icon("arrow-up", tokens::TYPE_16, palette.fg).into(),
        Key::Symbols => text("#+=").into(),
        Key::Space => crate::ui::icon("minus", tokens::TYPE_16, palette.fg).into(),
        Key::Delete => {
            // `icon` turns arrows in a mirrored window; this one deletes to the left in both.
            let left = if crate::ui::rtl() {
                "arrow-right"
            } else {
                "arrow-left"
            };
            crate::ui::icon(left, tokens::TYPE_16, palette.fg).into()
        }
        Key::Line => crate::ui::icon("corner-down-left", tokens::TYPE_16, palette.fg).into(),
        Key::Done => crate::ui::icon("check", tokens::TYPE_16, palette.fg).into(),
    };
    let message = Some(on_press);
    let semantic = crate::accessibility::press(
        || {
            let name = match key {
                Key::Char(c) if shift => c.to_uppercase().to_string(),
                Key::Char(c) => c.to_string(),
                Key::Shift => "Shift".into(),
                Key::Symbols => tr("Symbols").into(),
                Key::Space => tr("Space").into(),
                Key::Delete => tr("Delete character").into(),
                Key::Line => tr("New line").into(),
                Key::Done => tr("Done").into(),
            };
            crate::accessibility::Spec {
                checked: matches!(key, Key::Shift | Key::Symbols).then_some(on),
                ..crate::accessibility::Spec::button(name, true)
            }
        },
        &message,
    );
    let control = crate::input::grow(
        button(container(face).center(Length::Fill))
            .width(Length::Fill)
            .height(tokens::SPACE_10)
            .padding(0)
            .on_press_maybe(message)
            .style(move |_, status| button::Style {
                background: Some(Background::Color(
                    if !lit && status == button::Status::Hovered {
                        palette.line
                    } else {
                        palette.raised
                    },
                )),
                text_color: palette.fg,
                // On is an edge, focus the tint: the two are never taken for each other.
                border: Border {
                    radius: tokens::RADIUS_CONTROL.into(),
                    width: if on { tokens::LINE } else { 0. },
                    color: palette.accent,
                },
                snap: true,
                ..Default::default()
            }),
        lit,
    );
    crate::accessibility::control(control, semantic)
}

/// The keys on their card, under the end of what is typed so far (dots for a secret).
pub fn card<'a, M: Clone + 'static>(
    osk: &Osk,
    value: &str,
    secure: bool,
    lit: bool,
    palette: Palette,
    on_key: impl Fn(Key) -> M,
) -> Element<'a, M> {
    let mut shown = if secure {
        "\u{2022}".repeat(value.chars().count())
    } else {
        value.to_owned()
    };
    // Where the next letter goes, so an empty field is not an empty strip.
    shown.push('|');
    // The last lines stay in sight, and the keys on the window, however much is typed.
    let typed = scrollable(text(shown).size(tokens::TYPE_16).color(palette.fg))
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::hidden(),
        ))
        .anchor_bottom();
    let card = container(
        column![
            container(typed).max_height(tokens::SPACE_12 * 2.),
            keys(osk, lit, palette, on_key),
        ]
        .spacing(tokens::SPACE_3),
    )
    .width(tokens::DIALOG_WIDTH)
    .padding(tokens::SPACE_4)
    .style(move |_| container::Style {
        background: Some(Background::Color(palette.surface)),
        border: Border {
            radius: tokens::RADIUS_CARD.into(),
            width: tokens::LINE,
            color: palette.line,
        },
        ..Default::default()
    });
    crate::accessibility::popup(
        column![
            Space::new().height(Length::Fill),
            container(iced::widget::opaque(card)).center_x(Length::Fill),
            Space::new().height(tokens::SPACE_12),
        ]
        .into(),
        accesskit::Role::Keyboard,
        tr("On-screen keyboard"),
    )
}

/// The keyboard over a text field, at the window's foot so the field stays in sight.
pub fn overlay(app: &App) -> Option<Element<'_, Message>> {
    let typing = app.typing.as_ref()?;
    let field = field(app, &typing.key)?;
    Some(card(
        &typing.osk,
        &field.value,
        field.secure,
        app.input.mode != InputMode::Mouse,
        tokens::DARK,
        Message::Osk,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_walks_rows_lands_under_the_same_share_and_stops_at_edges() {
        let mut osk = Osk::default();
        assert_eq!(osk.key(), Key::Char('1'));
        assert!(!osk.step(Direction::Left) && !osk.step(Direction::Up));
        assert!(osk.step(Direction::Down));
        assert_eq!(osk.key(), Key::Char('q'));
        for _ in 0..9 {
            osk.step(Direction::Right);
        }
        assert_eq!(osk.key(), Key::Char('p'));
        assert!(!osk.step(Direction::Right), "the row ends");
        osk.step(Direction::Down);
        osk.step(Direction::Down);
        osk.step(Direction::Down);
        assert_eq!(osk.key(), Key::Done, "the last row is shorter");
        assert!(!osk.step(Direction::Down));
        osk.step(Direction::Left);
        osk.step(Direction::Up);
        assert_eq!(
            osk.key(),
            Key::Char('m'),
            "up lands on the same share of the row"
        );
    }

    #[test]
    fn the_line_above_the_keys_shows_where_the_next_letter_goes() {
        let line = |value, secure| {
            let card = card(&Osk::default(), value, secure, true, tokens::DARK, |_| ());
            crate::test_support::texts(card).remove(0)
        };
        assert_eq!(line("", false), "|");
        assert_eq!(line("Den", false), "Den|");
        assert_eq!(line("Den", true), "\u{2022}\u{2022}\u{2022}|");
    }

    #[test]
    fn a_key_that_is_on_does_not_look_focused() {
        use crate::test_support::Stage;
        let draw = |osk: Osk, lit| {
            let view = key_view(Key::Shift, osk.shift, osk.shift, lit, tokens::DARK, ());
            let mut stage = Stage::new(iced::Size::new(80., 40.));
            let shot = stage.shot(view, 0., None).0;
            [shot.get_pixel(40, 0).0, shot.get_pixel(20, 20).0]
        };
        let shift = Osk {
            shift: true,
            ..Default::default()
        };
        let off = draw(Osk::default(), false);
        let (on, focused) = (draw(shift, false), draw(Osk::default(), true));
        assert_ne!(on[0], off[0], "the edge");
        assert_eq!(on[1], off[1], "no tint");
        assert_ne!(focused[1], off[1]);
    }

    /// Over a field, in the palette and in a window of Devices, in both languages.
    #[test]
    fn the_keys_read_from_left_to_right_in_arabic_and_the_pad_goes_where_they_are_drawn() {
        use crate::i18n::Language;
        for language in [Language::En, Language::Ar] {
            for over in ["settings:search", "palette", "devices:rename"] {
                let mut app = if over == "devices:rename" {
                    crate::views::devices::tests::member()
                } else {
                    App::default()
                };
                app.language = language;
                // `member` came to Devices with the mouse, after which a press only shows focus.
                app.input.mode = InputMode::Controller;
                let pad = |app: &mut App, action| {
                    drop(app.update(Message::Navigate(InputMode::Controller, action)));
                };
                if over == "palette" {
                    pad(&mut app, over);
                } else if over == "devices:rename" {
                    let rename = crate::views::devices::Msg::Press(over.into());
                    drop(app.update(Message::Devices(rename)));
                    pad(&mut app, "confirm");
                } else {
                    drop(app.update(Message::Open(crate::app::Section::Settings)));
                    app.focus.focus(over);
                    pad(&mut app, "confirm");
                }
                assert!(up(&app), "{over}");
                // The lit key, as the accessibility tree names it.
                let lit = |app: &App| {
                    let typing = app.typing.as_ref().map(|t| t.osk.accessibility_key());
                    typing
                        .or_else(|| crate::palette::accessibility_focus_key(app))
                        .expect("a lit key")
                };
                let mut stage = crate::test_support::Stage::new(app.window_size);
                let mut place = |app: &App, key: &str| {
                    let view = app.view_with_accessibility(true);
                    stage.find(view, key).unwrap()
                };
                for (row, keys) in rows(false, false).iter().enumerate() {
                    let drawn = (0..keys.len())
                        .map(|col| place(&app, &format!("osk:{row}:{col}")).x)
                        .collect::<Vec<_>>();
                    assert!(drawn.is_sorted(), "{language:?} {over} {row}: {drawn:?}");
                }
                for (action, key) in [("right", "osk:0:1"), ("left", "osk:0:0")] {
                    pad(&mut app, action);
                    assert_eq!(lit(&app), key, "{language:?} {over}");
                }
            }
        }
    }

    #[test]
    fn keys_type_shift_once_delete_space_and_done() {
        let mut osk = Osk::default();
        let mut value = String::new();
        osk.press(Key::Shift, &mut value);
        osk.press(Key::Char('p'), &mut value);
        osk.press(Key::Char('o'), &mut value);
        osk.press(Key::Space, &mut value);
        osk.press(Key::Char('2'), &mut value);
        assert_eq!(value, "Po 2");
        osk.press(Key::Delete, &mut value);
        assert_eq!(value, "Po ");
        assert!(osk.press(Key::Done, &mut value));
        assert_eq!(
            (osk.key_for("filters"), osk.key_for("menu")),
            (Some(Key::Delete), Some(Key::Space))
        );
    }

    #[test]
    fn only_a_field_of_several_lines_has_a_new_line_key_beside_done() {
        assert!(!rows(false, false).concat().contains(&Key::Line));
        for symbols in [false, true] {
            let last = rows(symbols, true).pop().unwrap();
            assert_eq!(last[last.len() - 2..], [Key::Line, Key::Done]);
        }
        let mut value = "-a".to_owned();
        assert!(!Osk::default().press(Key::Line, &mut value));
        assert_eq!(value, "-a\n");
    }

    #[test]
    fn every_printable_ascii_character_is_reachable_from_the_grid() {
        for c in ' '..='~' {
            let mut found = false;
            for symbols in [false, true] {
                for shift in [false, true] {
                    for key in rows(symbols, false).into_iter().flatten() {
                        let mut osk = Osk::default();
                        let mut value = String::new();
                        if symbols {
                            osk.press(Key::Symbols, &mut value);
                        }
                        if shift {
                            osk.press(Key::Shift, &mut value);
                        }
                        osk.press(key, &mut value);
                        found |= value == c.to_string();
                    }
                }
            }
            assert!(found, "{c:?} cannot be typed");
        }
    }

    #[test]
    fn the_symbols_key_swaps_the_page_and_keeps_the_lit_key() {
        let mut osk = Osk {
            row: 1,
            col: 1,
            ..Default::default()
        };
        let mut value = String::new();
        osk.press(Key::Symbols, &mut value);
        assert!(value.is_empty() && osk.symbols);
        assert_eq!(osk.key(), Key::Char('@'));
        osk.press(Key::Char('@'), &mut value);
        assert!(osk.symbols, "the page stays until toggled back");
        osk.press(Key::Symbols, &mut value);
        assert_eq!((osk.key(), value.as_str()), (Key::Char('w'), "@"));
    }
}
