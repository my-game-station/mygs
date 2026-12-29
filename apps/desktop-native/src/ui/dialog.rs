//! `ui/Dialog.svelte` and `ui/DialogActions.svelte`: the dialog over the window (a dimmed
//! page behind one card of one width) and its action row, one focus group read left to right.
//! B is Back through the router; the pad is confined by the app's layer items.
//!
//! `Window` is the one window (design.md section 6). `views::window` draws every one of the
//! app's on it from what they say.
use super::button::{self, Look};
use crate::accessibility::Spec;
use crate::focus::{GroupInfo, Item, Layout, Rect};
use crate::state::dialogs::Choice;
use crate::tokens::{self, Palette};
use accesskit::Role;
use iced::widget::{Space, column, container, row, scrollable, text};
use iced::{Element, Length};
use std::collections::HashMap;

/// The X's focus key, the same in every window.
pub const CLOSE: &str = "dialog:close";

/// What a press beside the answers may do to a window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Hold {
    /// The X and a click outside close it.
    #[default]
    Free,
    /// Something runs, or typed or changed values would be lost: only the X, never a stray click.
    Loses,
    /// An answer runs: nothing takes a press.
    Runs,
}

/// How a window is laid out.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Kind {
    #[default]
    Plain,
    /// Add game, whose pictures need the room.
    Wide,
    /// Rows that act, and no answers.
    Menu,
    /// Pairing.
    Centred,
}

/// A download the window goes on with, between its body and its answers, so that it is seen in a
/// small window too. Without words it only keeps its room.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Load {
    pub words: String,
    /// At the end of the line, for example how much of it is there.
    pub detail: String,
    /// From 0 to 1; without one a piece runs through the track, or it is empty while `idle`.
    pub value: Option<f64>,
    pub idle: bool,
    pub failed: bool,
}
const LOAD_LINE: f32 = tokens::SPACE_5;
const LOAD: f32 = tokens::SPACE_3 + LOAD_LINE + tokens::SPACE_1 + tokens::PROGRESS_HEIGHT;

fn load<'a, M: 'a>(load: Load, p: Palette) -> Element<'a, M> {
    let ink = if load.failed { p.warn } else { p.muted };
    if load.words.is_empty() {
        return Space::new().height(LOAD).into();
    }
    let word = move |words: String| {
        text(super::words(words))
            .size(tokens::TYPE_12)
            .color(ink)
            .shaping(iced::widget::text::Shaping::Advanced)
            .wrapping(iced::widget::text::Wrapping::None)
    };
    let said = load.words.clone();
    let line = row![
        container(word(load.words)).width(Length::Fill).clip(true),
        word(load.detail)
    ]
    .spacing(tokens::SPACE_3);
    let bar = super::progress::bar(load.value, super::progress::Look::Bar, load.idle, p);
    let bar = crate::accessibility::progress(bar, "window-load", || said, load.value);
    column![
        Space::new().height(tokens::SPACE_3),
        container(line).height(LOAD_LINE),
        Space::new().height(tokens::SPACE_1),
        bar,
    ]
    .into()
}

/// What a caller says about a window. The rest is decided here, once: the card, the X, the
/// scrim, the gaps, the size and scrolling, the order of the parts, and motion.
pub struct Window<'a, M> {
    pub title: String,
    pub icon: Option<&'a str>,
    pub body: Option<Element<'a, M>>,
    /// Why the last answer failed. It stands above the answers and does not scroll away.
    pub error: Option<String>,
    /// What was sent and is not answered yet: beside the answers, where it does not scroll away
    /// and moves nothing.
    pub sent: Option<String>,
    pub load: Option<Load>,
    /// In the order they stand (`state::dialogs::answers`); `layer` takes the same list. A
    /// locked one takes no press.
    pub answers: Vec<Choice>,
    /// What their focus keys begin with.
    pub prefix: &'static str,
    /// What the X and a click outside do: the same as B, but in a window with steps they close
    /// it whole and B goes one step back.
    pub close: M,
    /// The control with the pad's focus. The body keeps it in view, if it is there.
    pub focus: Option<String>,
    pub hold: Hold,
    /// False on its way out.
    pub shown: bool,
    pub kind: Kind,
    /// The app's window.
    pub size: iced::Size,
}

impl<'a, M: Clone + 'static> Window<'a, M> {
    /// `press` says what the answer with a focus key sends.
    pub fn view(self, press: impl Fn(&str) -> M) -> Element<'a, M> {
        let p = tokens::DARK;
        let centred = self.kind == Kind::Centred;
        let (lead, spec) = match self.kind {
            Kind::Menu => {
                let spec = Spec {
                    focus_scope: true,
                    ..Spec::new(Role::Menu, self.title.as_str())
                };
                (tokens::DIALOG_GAP, spec)
            }
            Kind::Centred => (tokens::SPACE_6, Spec::new(Role::Dialog, "")),
            _ => (tokens::TYPE_14, Spec::new(Role::Dialog, "")),
        };
        let lit = |key: &str| self.focus.as_deref() == Some(key);
        let runs = self.hold == Hold::Runs;
        let room = room(
            &self.title,
            self.icon.is_some(),
            self.error.as_deref(),
            &self.answers,
            self.kind,
            self.size,
        );
        let room = room - self.load.as_ref().map_or(0., |_| LOAD);
        let sides = iced::Padding {
            left: tokens::DIALOG_PAD,
            right: tokens::DIALOG_PAD,
            ..Default::default()
        };
        let mut parts = column![Space::new().height(tokens::DIALOG_PAD)];
        if let Some(icon) = self.icon {
            parts = parts
                .push(container(mark(icon)).padding(sides))
                .push(Space::new().height(tokens::FOOTER_GAP));
        }
        // The title keeps clear of the X.
        let clear = sides.right(tokens::DIALOG_PAD + CLEAR);
        parts = parts.push(if centred {
            let clear = clear.left(tokens::DIALOG_PAD + CLEAR);
            container(title_centered(self.title)).padding(clear)
        } else {
            container(title(self.title)).padding(clear)
        });
        // Below the body its gap stays in view, so a long one is cut above it and not at the
        // answers or the card's edge. A menu's last row keeps some room of its own to glow in.
        let (end, gap) = if self.answers.is_empty() {
            (tokens::SPACE_3, tokens::DIALOG_PAD - tokens::SPACE_3)
        } else {
            (0., tokens::DIALOG_GAP)
        };
        if let Some(body) = self.body {
            // The gap above scrolls with the body, so a focused row's glow has room in it.
            let body = container(body)
                .width(Length::Fill)
                .padding(sides.top(lead).bottom(end));
            // The bar shows only when the body is longer than its room: the one sign that it
            // goes on. It stands beside the body, clear of the card's edge.
            let body = scrollable(body).id(BODY).height(Length::Shrink);
            let body = super::scroll::beside(body, tokens::SPACE_2, tokens::SPACE_2);
            let body = super::motion::follow(body, self.focus.clone(), true);
            parts = parts.push(container(body).max_height(room));
        }
        if let Some(line) = self.load {
            parts = parts.push(container(load(line, p)).padding(sides));
        }
        if let Some(words) = self.error {
            let line = text(super::words(words.as_str()))
                .size(tokens::TYPE_14)
                .line_height(iced::widget::text::LineHeight::Relative(TEXT_LINE))
                .shaping(iced::widget::text::Shaping::Advanced)
                .color(p.danger)
                .align_x(if centred {
                    text::Alignment::Center
                } else {
                    super::start(&words)
                })
                .width(Length::Fill);
            let line = crate::accessibility::alert(line, || words);
            parts = parts.push(container(line).padding(sides.top(tokens::SPACE_3)));
        }
        parts = parts.push(Space::new().height(gap));
        if !self.answers.is_empty() {
            let stacked = stacked(&self.answers, self.kind);
            let width = match self.kind {
                kind if stacked => Some(inside(kind)),
                Kind::Centred => Some(tokens::PAIR_BUTTON_WIDTH),
                _ => None,
            };
            let buttons = self.answers.iter().map(|choice| {
                let key = format!("{}{}", self.prefix, choice.key);
                let works = !runs && !choice.locked && !choice.waits;
                let press = works.then(|| press(&key));
                let answer = answer(choice, lit(&key), press, width);
                if choice.comes {
                    return answer;
                }
                // A press is for this answer, whatever stands in its place at the release.
                super::motion::entry(&key, super::bound(&key, answer))
            });
            let line: Element<'a, M> = if stacked {
                column(buttons).spacing(tokens::SPACE_3).into()
            } else {
                row(buttons).spacing(tokens::SPACE_3).into()
            };
            let line: Element<'a, M> = match self.sent {
                Some(words) => row![
                    super::loading::waiting(words, p),
                    Space::new().width(Length::Fill),
                    line
                ]
                .align_y(iced::Alignment::Center)
                .into(),
                None => line,
            };
            let line = container(line).width(Length::Fill).align_x(if centred {
                iced::alignment::Horizontal::Center
            } else {
                iced::alignment::Horizontal::Right
            });
            parts = parts.push(line.padding(sides.bottom(tokens::DIALOG_PAD)));
        }
        let close = self.close;
        let sent = (!runs).then(|| close.clone());
        let x = button::icon_maybe("x", false, lit(CLOSE), p, sent);
        let panel = iced::widget::stack![
            container(parts).width(Length::Fill),
            container(super::bound(CLOSE, x))
                .align_right(Length::Fill)
                .padding(tokens::SPACE_3)
        ];
        let dismiss = (self.hold == Hold::Free)
            .then(|| Box::new(move || close.clone()) as Box<dyn Fn() -> M + 'a>);
        over(
            panel.into(),
            card_width(self.kind),
            self.shown,
            dismiss,
            spec,
        )
    }
}

/// An answer's button. `Look::Primary` is the one that focus enters on, not every main one: what
/// appears late stays grey until it is chosen.
fn answer<'a, M: Clone + 'static>(
    choice: &Choice,
    lit: bool,
    press: Option<M>,
    width: Option<f32>,
) -> Element<'a, M> {
    let look = if choice.danger {
        Look::Danger
    } else if choice.initial {
        Look::Primary
    } else {
        Look::Secondary
    };
    if choice.comes {
        let own = || button::width(&choice.label, false, look);
        let room = Space::new().width(width.unwrap_or_else(own));
        return room.height(tokens::BUTTON_HEIGHT).into();
    }
    let label = choice.label.clone();
    button::sized(label, None, look, lit, tokens::DARK, press, width)
}

/// Answers that do not fit on one line stand one under the other, as wide as the window.
fn stacked(answers: &[Choice], kind: Kind) -> bool {
    let labels: Vec<_> = answers.iter().map(|c| c.label.clone()).collect();
    let pad = tokens::BUTTON_PAD + tokens::LINE;
    !button::side_by_side(&labels, tokens::TYPE_14, pad, tokens::SPACE_3, inside(kind))
}

/// The body's scroll area.
pub const BODY: &str = "dialog-body";
/// What the X takes from the title's line.
const CLEAR: f32 = tokens::SPACE_6;

fn card_width(kind: Kind) -> f32 {
    if kind == Kind::Wide {
        tokens::DIALOG_WIDE
    } else {
        tokens::DIALOG_WIDTH
    }
}
fn inside(kind: Kind) -> f32 {
    card_width(kind) - 2. * tokens::DIALOG_PAD
}

/// How high the body may be so that the title, the X and the answers stay in view.
pub fn room(
    title: &str,
    icon: bool,
    error: Option<&str>,
    answers: &[Choice],
    kind: Kind,
    window: iced::Size,
) -> f32 {
    let inside = inside(kind);
    let error = error.map_or(0., |words| {
        let (words, font) = (super::words(words), tokens::FONT);
        let size = super::measure(&words, font, tokens::TYPE_14, TEXT_LINE, inside);
        tokens::SPACE_3 + size.height
    });
    let icon = if icon {
        tokens::ROW_HEIGHT + tokens::FOOTER_GAP
    } else {
        0.
    };
    let below = if answers.is_empty() {
        tokens::DIALOG_PAD - tokens::SPACE_3
    } else {
        let more = if stacked(answers, kind) {
            answers.len() - 1
        } else {
            0
        };
        let more = more as f32 * (tokens::SPACE_3 + tokens::BUTTON_HEIGHT);
        tokens::DIALOG_GAP + tokens::BUTTON_HEIGHT + more + tokens::DIALOG_PAD
    };
    let clear = if kind == Kind::Centred { 2. } else { 1. };
    let title = title_box(title, inside - clear * CLEAR);
    let taken = tokens::DIALOG_PAD + icon + title + error + below;
    (window.height - tokens::WINDOW_CHROME_HEIGHT - 3. * tokens::SPACE_5 - taken)
        .max(tokens::SPACE_12)
}

/// The focus items of a window: the rows of its body, its answers as they are drawn, and the X,
/// which only Tab and the pointer reach. Focus enters the answers on the first one's `initial`.
pub fn layer(
    mut rows: Vec<Vec<String>>,
    prefix: &str,
    answers: &[Choice],
    kind: Kind,
    window: iced::Size,
) -> (Vec<Item>, HashMap<String, GroupInfo>) {
    let key = |c: &Choice| format!("{prefix}{}", c.key);
    let free = answers.iter().filter(|c| !c.locked && !c.comes).map(key);
    if stacked(answers, kind) {
        rows.extend(free.map(|key| vec![key]));
    } else {
        rows.push(free.collect());
    }
    rows.retain(|row| !row.is_empty());
    let first = answers.iter().find(|c| c.initial).map(key);
    let (items, groups) = items(&rows, window);
    let mut items: Vec<Item> = items
        .into_iter()
        .map(|i| {
            if Some(&i.key) == first.as_ref() {
                i.current()
            } else {
                i
            }
        })
        .collect();
    let x = window.width / 2. + tokens::DIALOG_WIDTH / 2. - tokens::TOOL_SIZE;
    let place = Rect::new(x, window.height / 2., tokens::TOOL_SIZE, tokens::TOOL_SIZE);
    items.push(Item::new(CLOSE, place).skipped());
    (items, groups)
}

/// The mark above a window's title.
pub fn mark<'a, M: 'a>(icon: &str) -> Element<'a, M> {
    let color = if icon == "alert-circle" {
        tokens::DARK.warn
    } else {
        tokens::DARK.info
    };
    container(super::icon(icon, tokens::TYPE_28 - tokens::LINE, color))
        .center(tokens::ROW_HEIGHT)
        .style(move |_| container::Style {
            background: Some(color.scale_alpha(0.14).into()),
            border: iced::Border {
                radius: tokens::RADIUS_CARD.into(),
                width: tokens::LINE,
                color: color.scale_alpha(0.32),
            },
            ..Default::default()
        })
        .into()
}

/// The card alone, for the command palette: its search box stands where a title does, and beside
/// the keyboard a low window has no room for both.
pub fn card<'a, M: 'a>(
    content: Element<'a, M>,
    shown: bool,
    dismiss: impl Fn() -> M + 'a,
) -> Element<'a, M> {
    let content = container(content).padding(tokens::DIALOG_PAD);
    let content = content.width(Length::Fill).into();
    let spec = Spec::new(Role::Dialog, "");
    let dismiss = Some(Box::new(dismiss) as Box<dyn Fn() -> M + 'a>);
    over(content, tokens::DIALOG_WIDTH, shown, dismiss, spec)
}

/// The card in the middle of the dimmed page. Only the card intercepts its own
/// actions, and the scrim starts below the title bar.
fn over<'a, M: 'a>(
    panel: Element<'a, M>,
    width: f32,
    shown: bool,
    dismiss: Option<Box<dyn Fn() -> M + 'a>>,
    spec: Spec,
) -> Element<'a, M> {
    let card = super::motion::animate(
        container(panel).width(width),
        super::motion::Effect::Dialog,
        shown,
        false,
        iced::Color::TRANSPARENT,
    );
    let card = crate::accessibility::mark(card, || Spec {
        hidden: !shown,
        ..spec
    });
    let backdrop = super::motion::scrim(container(card).center(Length::Fill), shown, dismiss);
    column![Space::new().height(tokens::WINDOW_CHROME_HEIGHT), backdrop].into()
}

/// The room inside the card.
pub const INSIDE: f32 = tokens::DIALOG_WIDTH - 2. * tokens::DIALOG_PAD;
const TITLE_LINE: f32 = 1.2;
pub(crate) const TEXT_LINE: f32 = 1.3;

/// Centred words in `room`. iced 0.14 draws one centred right-to-left line outside its box
/// (`graphics::text::align` skips the second layout such a line needs), so in Arabic one line
/// is a box of its own width, centred; more lines centre as usual.
pub(crate) fn centre<'a, M: 'a>(
    words: String,
    font: iced::Font,
    size: f32,
    line: f32,
    color: iced::Color,
    room: f32,
) -> Element<'a, M> {
    let words = super::words(words);
    let one = super::arabic(&words)
        && super::measure(&words, font, size, line, room).height < 1.5 * size * line;
    let text = text(words)
        .size(size)
        .line_height(iced::widget::text::LineHeight::Relative(line))
        .font(font)
        .shaping(iced::widget::text::Shaping::Advanced)
        .color(color);
    if one {
        return container(text).center_x(Length::Fill).into();
    }
    text.width(Length::Fill)
        .align_x(iced::alignment::Horizontal::Center)
        .into()
}

fn title_box(words: &str, width: f32) -> f32 {
    let words = super::words(words);
    let font = super::display(&words);
    super::measure(&words, font, tokens::TYPE_28, TITLE_LINE, width).height
}

/// Whether a window's title stands on at most two lines beside the X.
pub fn title_fits(words: &str) -> bool {
    let words = super::words(words);
    let font = super::display(&words);
    let room = INSIDE - CLEAR;
    let size = super::measure(&words, font, tokens::TYPE_28, TITLE_LINE, room);
    // A word that is too long does not wrap.
    size.width <= room && size.height < 2.5 * tokens::TYPE_28 * TITLE_LINE
}

fn title<'a, M: 'a>(words: String) -> Element<'a, M> {
    let words = super::words(words);
    let font = super::display(&words);
    let side = super::start(&words);
    crate::accessibility::mark(
        super::motion::baseline(
            text(words)
                .size(tokens::TYPE_28)
                .line_height(iced::widget::text::LineHeight::Relative(TITLE_LINE))
                .font(font)
                .align_x(side)
                .shaping(iced::widget::text::Shaping::Advanced)
                .color(tokens::DARK.fg),
            -tokens::LINE,
        ),
        || crate::accessibility::Spec::heading(1),
    )
}

/// The title of a centred window: the same face, centred lines.
fn title_centered<'a, M: 'a>(words: String) -> Element<'a, M> {
    let font = super::display(&words);
    crate::accessibility::mark(
        centre(
            words,
            font,
            tokens::TYPE_28,
            TITLE_LINE,
            tokens::DARK.fg,
            INSIDE - 2. * CLEAR,
        ),
        || crate::accessibility::Spec::heading(1),
    )
}

/// A centred line in `color`.
pub fn centered<'a, M: 'a>(words: String, color: iced::Color) -> Element<'a, M> {
    centre(
        words,
        tokens::FONT,
        tokens::TYPE_14,
        TEXT_LINE,
        color,
        INSIDE,
    )
}

/// A body line in the muted colour. Pages use it too, so it takes their palette.
pub fn line<'a, M: 'a>(words: String, palette: Palette) -> Element<'a, M> {
    let side = super::start(&words);
    text(super::words(words))
        .size(tokens::TYPE_14)
        .align_x(side)
        .shaping(iced::widget::text::Shaping::Advanced)
        .color(palette.muted)
        .into()
}

/// The dialog's error line (`s.modalError`); it keeps its room while empty so the card does
/// not grow when one arrives.
pub fn error<'a, M: 'a>(words: Option<&str>, palette: Palette) -> Element<'a, M> {
    let line = text(super::words(words.unwrap_or_default()))
        .size(tokens::TYPE_12)
        .shaping(iced::widget::text::Shaping::Advanced)
        .color(palette.danger)
        .align_x(super::start(words.unwrap_or_default()))
        .width(Length::Fill)
        .height(tokens::SPACE_4)
        .into();
    crate::accessibility::mark(line, || {
        crate::accessibility::Spec::live(
            accesskit::Role::Alert,
            words.unwrap_or_default(),
            accesskit::Live::Assertive,
        )
    })
}

/// Focus items for rows of buttons in the centred card: each row one `Row` group, the rows
/// in order top to bottom, so Left and Right move along a row and Up and Down between rows.
pub fn items(rows: &[Vec<String>], window: iced::Size) -> (Vec<Item>, HashMap<String, GroupInfo>) {
    let left = (window.width - tokens::DIALOG_WIDTH) / 2.0;
    let top = window.height / 2.0;
    let mut items = Vec::new();
    let mut groups = HashMap::new();
    for (r, keys) in rows.iter().enumerate() {
        let group = format!("{}{r}", crate::focus::WINDOW_ROW);
        let width = tokens::DIALOG_WIDTH / keys.len().max(1) as f32;
        for (i, key) in keys.iter().enumerate() {
            let rect = Rect::new(
                left + i as f32 * width,
                top + r as f32 * tokens::SPACE_12,
                width,
                tokens::SPACE_10,
            );
            items.push(Item::new(key.clone(), rect).in_group(group.clone()));
        }
        groups.insert(
            group,
            GroupInfo {
                layout: Layout::Row,
                order: r as i32,
            },
        );
    }
    (items, groups)
}

/// The title and a line of a window in Arabic: at the right, inside the card.
#[cfg(test)]
#[test]
fn one_line_of_arabic_stays_in_its_window() {
    use crate::test_support::Stage;
    let view = || -> Element<'static, ()> {
        crate::i18n::open(crate::i18n::Language::Ar);
        let parts = column![
            title("\u{625}\u{644}\u{63a}\u{627}\u{621} Amber Tide".into()),
            line(
                "\u{64a}\u{632}\u{64a}\u{644} Amber Tide".into(),
                tokens::DARK,
            ),
        ];
        super::mirror::mirror(card(parts.into(), true, || ()), true)
    };
    let mut stage = Stage::new(iced::Size::new(800., 600.));
    stage.shot(view(), 0., None);
    let picture = stage.shot(view(), 1000., None).0;
    crate::i18n::open(crate::i18n::Language::En);
    let bright = |x: &u32| (0..600).any(|y| picture.get_pixel(*x, y).0[1] > 120);
    let edge = ((800. + tokens::DIALOG_WIDTH) / 2.) as u32;
    let words = edge - tokens::DIALOG_PAD as u32;
    assert_eq!(
        (words + 2..800).find(bright),
        None,
        "words outside the card"
    );
    assert!(
        (words - 12..words).any(|x| bright(&x)),
        "they start at the right"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::focus::{Direction, Focus};

    /// Also for words in Latin letters, such as a store's own error.
    #[test]
    fn an_error_stands_where_a_line_starts() {
        use crate::i18n::{Language, open};
        let middle = |language| {
            open(language);
            let line = error::<()>(Some("Close Steam first"), tokens::DARK);
            let line = container(line).width(400).height(40).into();
            let mut stage = crate::test_support::Stage::new(iced::Size::new(400., 40.));
            let shot = stage.shot(line, 0., None).0;
            let ground = *shot.get_pixel(200, 39);
            let ink = shot
                .enumerate_pixels()
                .filter(|(.., pixel)| **pixel != ground);
            let ink: Vec<_> = ink.map(|(x, ..)| x).collect();
            (ink.iter().min().unwrap() + ink.iter().max().unwrap()) / 2
        };
        assert!(middle(Language::En) < 150);
        assert!(middle(Language::Ar) > 250);
    }

    #[test]
    fn a_centred_arabic_line_is_a_box_of_its_own_width_and_longer_words_centre_as_usual() {
        let widths = |words: &str| {
            let title = title_centered::<()>(words.into());
            crate::input::layout_boxes(title).last().unwrap().width
        };
        let full = crate::window::SIZE.width;
        assert!(widths("يريد الاقتران") < INSIDE);
        assert_eq!(widths("Phone wants to pair"), full);
        assert_eq!(widths(&"يريد الاقتران ".repeat(4)), full);
    }

    #[test]
    fn left_and_right_walk_a_row_and_down_goes_to_the_next_row() {
        let rows = vec![
            vec!["a".to_owned(), "b".to_owned()],
            vec!["c".to_owned(), "d".to_owned(), "e".to_owned()],
        ];
        let (items, groups) = items(&rows, iced::Size::new(1280.0, 800.0));
        let mut focus = Focus::default();
        focus.focus("a");
        focus.move_focus(&items, &groups, Direction::Right);
        assert_eq!(focus.focused.as_deref(), Some("b"));
        focus.move_focus(&items, &groups, Direction::Down);
        assert!(
            matches!(focus.focused.as_deref(), Some("c" | "d" | "e")),
            "{:?}",
            focus.focused
        );
        focus.focus("e");
        assert!(
            !focus.move_focus(&items, &groups, Direction::Right),
            "the row ends"
        );
        assert_eq!(focus.focused.as_deref(), Some("e"));
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use iced::advanced::{Layout, Shell, layout, renderer::Headless, widget::Tree};
    use iced::{Event, Point, Rectangle, Renderer, Size, mouse};

    #[test]
    fn scrim_starts_below_chrome_and_dismisses_only_an_outside_click() {
        let renderer = iced::futures::executor::block_on(Renderer::new(
            tokens::FONT,
            iced::Pixels(16.),
            Some("tiny-skia"),
        ))
        .unwrap();
        let size = Size::new(1280., 820.);
        let mut view = card(text("Confirm").into(), true, || "dismiss");
        let mut tree = Tree::new(&view);
        let node = view.as_widget_mut().layout(
            &mut tree,
            &renderer,
            &layout::Limits::new(Size::ZERO, size),
        );
        let layout = Layout::new(&node);
        let backdrop = layout.children().nth(1).unwrap();
        assert_eq!(backdrop.bounds().y, tokens::WINDOW_CHROME_HEIGHT);
        let card = backdrop.children().next().unwrap().bounds();
        assert_eq!(card.width, 480.);
        assert_eq!(card.center(), Point::new(640., 442.));
        let outside = Point::new(40., 400.);
        let inside = card.center();
        let bar = Point::new(40., 20.);
        for (from, to, click) in [
            (inside, outside, false),
            (outside, inside, false),
            (bar, bar, false),
            (outside, outside, true),
        ] {
            let mut messages = vec![];
            for (pos, event) in [
                (from, mouse::Event::ButtonPressed(mouse::Button::Left)),
                (to, mouse::Event::ButtonReleased(mouse::Button::Left)),
            ] {
                view.as_widget_mut().update(
                    &mut tree,
                    &Event::Mouse(event),
                    layout,
                    mouse::Cursor::Available(pos),
                    &renderer,
                    &mut iced::advanced::clipboard::Null,
                    &mut Shell::new(&mut messages),
                    &Rectangle::with_size(size),
                );
            }
            assert_eq!(messages.len(), usize::from(click));
        }
    }

    #[test]
    fn a_text_selection_ends_when_the_mouse_is_let_go_outside_the_card() {
        use iced::keyboard::{self, Key, Location, Modifiers, key};
        let renderer = iced::futures::executor::block_on(Renderer::new(
            tokens::FONT,
            iced::Pixels(16.),
            Some("tiny-skia"),
        ))
        .unwrap();
        let size = Size::new(1280., 820.);
        for outside in [Point::new(40., 400.), Point::new(40., 20.)] {
            let field = iced::widget::text_input("", "Den").on_input(|value| value);
            let mut view = super::card(field.into(), true, String::new);
            let mut tree = Tree::new(&view);
            let limits = layout::Limits::new(Size::ZERO, size);
            let node = view.as_widget_mut().layout(&mut tree, &renderer, &limits);
            let layout = Layout::new(&node);
            let backdrop = layout.children().nth(1).unwrap();
            let card = backdrop.children().next().unwrap().bounds();
            let start = Point::new(card.x + tokens::DIALOG_PAD + 1., card.center().y);
            let end = Point::new(card.x + card.width - tokens::DIALOG_PAD - 1., start.y);
            let button = mouse::Button::Left;
            let letter = Key::Character("x".into());
            let mut messages = vec![];
            for (pos, event) in [
                (start, Event::Mouse(mouse::Event::ButtonPressed(button))),
                (outside, Event::Mouse(mouse::Event::ButtonReleased(button))),
                (
                    end,
                    Event::Mouse(mouse::Event::CursorMoved { position: end }),
                ),
                (
                    end,
                    Event::Keyboard(keyboard::Event::KeyPressed {
                        key: letter.clone(),
                        modified_key: letter,
                        physical_key: key::Physical::Code(key::Code::KeyX),
                        location: Location::Standard,
                        modifiers: Modifiers::default(),
                        text: Some("x".into()),
                        repeat: false,
                    }),
                ),
            ] {
                view.as_widget_mut().update(
                    &mut tree,
                    &event,
                    layout,
                    mouse::Cursor::Available(pos),
                    &renderer,
                    &mut iced::advanced::clipboard::Null,
                    &mut Shell::new(&mut messages),
                    &Rectangle::with_size(size),
                );
            }
            assert_eq!(messages, ["xDen"], "nothing was selected and replaced");
        }
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;
    use crate::focus::{Direction, Focus};
    use crate::input::layout_boxes;
    use crate::state::dialogs::{answers, choice};
    use crate::test_support::click;
    use iced::advanced::{Layout as At, layout, renderer::Headless, widget::Tree};
    use iced::{Point, Rectangle, Renderer, Size};

    const LOW: Size = Size::new(800., 560.);

    /// A window with three answers over a body `high` pixels tall.
    fn window(high: f32, size: Size) -> Window<'static, String> {
        let answers = answers(
            choice("cancel", "Cancel"),
            Some(choice("discard", "Discard")),
            Some(choice("save", "Save")),
        );
        Window {
            title: "A title that is much too long to stand beside the X on one line".into(),
            icon: None,
            body: Some(Space::new().height(high).into()),
            error: None,
            sent: None,
            load: None,
            answers,
            prefix: "a:",
            close: "close".into(),
            focus: None,
            hold: Hold::Free,
            shown: true,
            kind: Kind::Plain,
            size,
        }
    }
    fn draw(window: Window<'static, String>) -> Element<'static, String> {
        window.view(str::to_owned)
    }

    /// Every box of a view that is mirrored for Arabic or not.
    fn boxes(view: Element<'_, String>, rtl: bool, size: Size) -> Vec<Rectangle> {
        fn walk(at: At<'_>, out: &mut Vec<Rectangle>) {
            out.push(at.bounds());
            at.children().for_each(|child| walk(child, out));
        }
        let size16 = iced::Pixels(16.);
        let renderer = <Renderer as Headless>::new(tokens::FONT, size16, Some("tiny-skia"));
        let renderer = iced::futures::executor::block_on(renderer).unwrap();
        let mut view = crate::ui::mirror::mirror(view, rtl);
        let mut tree = Tree::new(&view);
        let limits = layout::Limits::new(Size::ZERO, size);
        let node = view.as_widget_mut().layout(&mut tree, &renderer, &limits);
        let mut out = vec![];
        walk(At::new(&node), &mut out);
        out
    }
    fn card(boxes: &[Rectangle]) -> Rectangle {
        let card = boxes.iter().find(|b| b.width == tokens::DIALOG_WIDTH);
        *card.expect("the card")
    }
    fn x(boxes: &[Rectangle]) -> Rectangle {
        let x = Size::new(tokens::SPACE_10, tokens::SPACE_10);
        *boxes.iter().find(|b| b.size() == x).expect("the X")
    }
    fn buttons(boxes: &[Rectangle]) -> Vec<Rectangle> {
        let wide = 20. ..200.;
        let high = |b: &&Rectangle| b.height == tokens::BUTTON_HEIGHT && wide.contains(&b.width);
        let mut found: Vec<Rectangle> = boxes.iter().filter(high).copied().collect();
        // A button is several boxes inside each other.
        found.dedup_by(|a, b| (a.center_x() - b.center_x()).abs() < 1.);
        found
    }

    #[test]
    fn the_x_and_a_click_outside_send_the_same_and_only_where_closing_loses_nothing() {
        let size = crate::window::SIZE;
        let corner = x(&layout_boxes(draw(window(40., size)))).center();
        let outside = Point::new(40., 400.);
        let sent = |change: fn(&mut Window<'static, String>), at| {
            let mut window = window(40., size);
            change(&mut window);
            click(draw(window), size, at)
        };
        assert_eq!(sent(|_| {}, corner), ["close"]);
        assert_eq!(sent(|_| {}, outside), ["close"]);
        assert_eq!(sent(|w| w.hold = Hold::Loses, corner), ["close"]);
        assert!(sent(|w| w.hold = Hold::Loses, outside).is_empty());
        for at in [corner, outside] {
            assert!(
                sent(|w| w.hold = Hold::Runs, at).is_empty(),
                "an answer runs"
            );
            assert!(sent(|w| w.shown = false, at).is_empty(), "it is leaving");
        }
    }

    #[test]
    fn no_answer_takes_a_press_while_one_runs() {
        let size = crate::window::SIZE;
        let places = buttons(&layout_boxes(draw(window(40., size))));
        assert_eq!(places.len(), 3, "{places:?}");
        for (place, key) in places.into_iter().zip(["a:cancel", "a:discard", "a:save"]) {
            assert_eq!(click(draw(window(40., size)), size, place.center()), [key]);
            let mut busy = window(40., size);
            busy.hold = Hold::Runs;
            assert!(click(draw(busy), size, place.center()).is_empty());
        }
    }

    #[test]
    fn a_long_body_scrolls_between_the_title_and_the_answers() {
        for high in [40., 4000.] {
            let all = boxes(draw(window(high, LOW)), false, LOW);
            let card = card(&all);
            assert!(card.y > tokens::WINDOW_CHROME_HEIGHT && card.y + card.height < LOW.height);
            let end = card.y + card.height - tokens::DIALOG_PAD - tokens::BUTTON_HEIGHT;
            let above = |b: &Rectangle| (b.y + b.height + tokens::DIALOG_GAP - end).abs() < 1.;
            assert!(all.iter().any(above), "the body ends above the answers");
            for button in buttons(&all) {
                assert!(
                    button.y + button.height < card.y + card.height,
                    "{button:?}"
                );
            }
            let x = x(&all);
            assert_eq!(x.y, card.y + tokens::SPACE_3, "the X stays in its corner");
        }
    }

    #[test]
    fn a_bar_beside_the_body_says_that_it_goes_on() {
        let bar = |high| {
            let card = card(&boxes(draw(window(high, LOW)), false, LOW));
            let nowhere = iced::mouse::Cursor::Unavailable;
            let mut stage = crate::test_support::Stage::new(LOW);
            let shot = stage.frame(
                draw(window(high, LOW)),
                &[10., 6000.],
                None,
                nowhere,
                &mut [],
            );
            let at = |x: f32| *shot.0.get_pixel(x as u32, card.center_y() as u32);
            let right = card.x + card.width;
            let bare = at(right - tokens::DIALOG_PAD + tokens::SPACE_2);
            assert_eq!(at(right - tokens::SPACE_1), bare, "clear of the edge");
            at(right - tokens::SPACE_3) != bare
        };
        assert!(bar(4000.) && !bar(40.));
    }

    #[test]
    fn what_failed_stands_above_the_answers_however_long_the_body_is() {
        let all = |error: Option<&str>| {
            let mut window = window(4000., LOW);
            window.error = error.map(str::to_owned);
            boxes(draw(window), false, LOW)
        };
        let (without, with) = (all(None), all(Some("It did not work, and this says why.")));
        let end = |all: &[Rectangle]| buttons(all)[0].y;
        assert_eq!(card(&without), card(&with), "the body gives the room");
        assert_eq!(end(&without), end(&with));
        let line = tokens::TYPE_14 * TEXT_LINE;
        let below = |b: &&Rectangle| {
            (b.y + b.height + tokens::DIALOG_GAP - end(&with)).abs() < 1.
                && (b.height - line).abs() < 1.
        };
        assert!(with.iter().any(|b| below(&b)), "one line, right above them");
        assert!(!without.iter().any(|b| below(&b)));
    }

    #[test]
    fn the_pad_walks_the_answers_that_are_drawn_and_enters_on_the_first() {
        let mut answers = window(40., LOW).answers;
        answers[1].locked = true;
        let rows = vec![vec!["row".to_owned()]];
        let (items, _) = layer(rows, "a:", &answers, Kind::Plain, LOW);
        let see = items.iter().map(|i| (i.key.as_str(), i.entry, i.skip));
        assert_eq!(
            see.collect::<Vec<_>>(),
            [
                ("row", false, false),
                ("a:cancel", false, false),
                ("a:save", true, false),
                (CLOSE, false, true),
            ]
        );
    }

    #[test]
    fn answers_that_do_not_fit_stand_one_under_the_other_for_the_eye_and_the_pad() {
        let long = |mut window: Window<'static, String>| {
            window.answers[1].label = "End the game and go offline at once".into();
            window
        };
        let all = boxes(draw(long(window(4000., LOW))), false, LOW);
        let card = card(&all);
        let full = Size::new(INSIDE, tokens::BUTTON_HEIGHT);
        let mut places: Vec<_> = all.iter().filter(|b| b.size() == full).collect();
        places.dedup_by(|a, b| a.y == b.y);
        let step = tokens::BUTTON_HEIGHT + tokens::SPACE_3;
        assert_eq!(places.len(), 3, "{places:?}");
        assert!(places.windows(2).all(|two| two[1].y - two[0].y == step));
        assert!(card.y + card.height < LOW.height, "the body gives the room");
        let answers = long(window(40., LOW)).answers;
        let (items, groups) = layer(vec![], "a:", &answers, Kind::Plain, LOW);
        let mut focus = Focus::default();
        focus.focus("a:cancel");
        for key in ["a:discard", "a:save"] {
            focus.move_focus(&items, &groups, Direction::Down);
            assert_eq!(focus.focused.as_deref(), Some(key));
        }
    }

    #[test]
    fn a_long_menu_is_cut_above_the_card_s_edge_and_a_short_one_keeps_its_height() {
        let shown = |rows: usize| {
            let gaps = rows as f32 * tokens::SPACE_2 - tokens::SPACE_2;
            let mut menu = window(rows as f32 * tokens::BUTTON_HEIGHT + gaps, LOW);
            menu.title = "Menu".into();
            menu.answers = vec![];
            menu.kind = Kind::Menu;
            boxes(draw(menu), false, LOW)
        };
        let all = shown(20);
        let card = card(&all);
        let edge = card.y + card.height - (tokens::DIALOG_PAD - tokens::SPACE_3);
        assert!(all.iter().any(|b| (b.y + b.height - edge).abs() < 1.));
        assert!(card.y + card.height < LOW.height);
        let rows = 2. * tokens::BUTTON_HEIGHT + tokens::SPACE_2;
        let title = tokens::TYPE_28 * TITLE_LINE;
        let high = 2. * tokens::DIALOG_PAD + title + tokens::DIALOG_GAP + rows;
        assert!((self::card(&shown(2)).height - high).abs() < 1.);
    }

    #[test]
    fn the_title_keeps_clear_of_the_x() {
        let all = boxes(draw(window(40., LOW)), false, LOW);
        let (card, x) = (card(&all), x(&all));
        let line = tokens::TYPE_28 * TITLE_LINE;
        let title = all
            .iter()
            .find(|b| {
                b.y == card.y + tokens::DIALOG_PAD && b.height >= 2. * line - 1. && b.x > card.x
            })
            .expect("two lines of title");
        assert!(title.x + title.width <= x.x, "{title:?} {x:?}");
    }

    #[test]
    fn arabic_mirrors_the_x_and_the_answers() {
        let all = |rtl| boxes(draw(window(40., LOW)), rtl, LOW);
        let (left, right) = (all(false), all(true));
        let mirrored = |b: Rectangle| LOW.width - b.x - b.width;
        assert!((mirrored(x(&left)) - x(&right).x).abs() < 0.01);
        let places = |all: &[Rectangle]| buttons(all).iter().map(|b| b.x).collect::<Vec<_>>();
        let (left, right) = (places(&left), places(&right));
        assert!(left.is_sorted(), "Cancel first: {left:?}");
        assert!(
            right.is_sorted_by(|a, b| a > b),
            "from the right: {right:?}"
        );
    }
}
