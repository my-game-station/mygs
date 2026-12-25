//! A name beside things that must stay: one line that ends with "…" where its room ends. In a
//! row it takes what the others leave, and no more than its words need, so what follows a short
//! name stands right behind it.
use crate::tokens;
use iced::advanced::text::{Shaping, Wrapping, paragraph::Plain};
use iced::advanced::widget::{Operation, Tree, text, tree};
use iced::advanced::{Layout, Widget, graphics::text::Paragraph, layout, mouse, renderer};
use iced::{Color, Element, Font, Length, Rectangle, Size};

pub struct Line {
    pub words: String,
    /// Follows the words and is never cut: a date, a percentage.
    pub kept: String,
    /// What stands there instead when no readable piece of the words fits beside `kept`, the
    /// longest first. Each shows whole or not at all.
    pub shorter: Vec<String>,
    pub size: f32,
    /// The height of the line.
    pub height: f32,
    pub font: Font,
    pub ink: Option<Color>,
}

impl Line {
    pub fn new(words: impl Into<String>) -> Self {
        Self {
            words: super::words(words),
            kept: String::new(),
            shorter: Vec::new(),
            size: tokens::TYPE_14,
            height: tokens::FIELD_LINE,
            font: tokens::FONT,
            ink: None,
        }
    }
    /// A sentence with a name in it: the name is cut, what follows it stays.
    pub fn around(name: &str, sentence: &str) -> Self {
        let end = sentence
            .find(name)
            .map_or(sentence.len(), |at| at + name.len());
        Self {
            kept: sentence[end..].to_owned(),
            ..Self::new(&sentence[..end])
        }
    }
}

#[derive(Default)]
struct State {
    paragraph: Plain<Paragraph>,
    /// The words that were fitted, their room, and what is shown of them.
    fitted: (String, f32, String),
}

/// As many letters of the words say something.
const READABLE: usize = 12;

/// As much of `words` as `fits` with the first of `tails` behind it that leaves a readable piece
/// of them; the last one in any case.
fn cut(words: &str, tails: &[&str], fits: impl Fn(&str) -> bool) -> String {
    let mut shown = String::new();
    for tail in tails {
        let whole = format!("{words}{tail}");
        if fits(&whole) {
            return whole;
        }
        let end = super::fitting(words, |piece| fits(&format!("{piece}…{tail}")));
        let piece = whole_numbers(words, end);
        shown = format!("{piece}…{tail}");
        if piece.chars().count() >= READABLE {
            break;
        }
    }
    shown
}

/// `words` up to `end`, without a number that `end` would cut in two.
fn whole_numbers(words: &str, end: usize) -> &str {
    let (piece, rest) = words.split_at(end);
    if rest.starts_with(char::is_whitespace) {
        return piece.trim_end();
    }
    let last = piece.rsplit(char::is_whitespace).next().unwrap_or(piece);
    let number = last.contains(|c: char| c.is_ascii_digit());
    piece[..if number { end - last.len() } else { end }].trim_end()
}

impl<M> Widget<M, iced::Theme, iced::Renderer> for Line {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }
    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let State { paragraph, fitted } = tree.state.downcast_mut();
        let room = limits.max().width;
        let whole = format!("{}{}", self.words, self.kept);
        let tails = std::iter::once(&self.kept).chain(&self.shorter);
        let tails: Vec<&str> = tails.map(String::as_str).collect();
        if fitted.0 != whole || fitted.1 != room {
            let fits = |words: &str| {
                let line = self.height / self.size;
                super::measure(words, self.font, self.size, line, f32::INFINITY).width <= room
            };
            *fitted = (whole, room, cut(&self.words, &tails, fits));
        }
        let format = text::Format {
            size: Some(self.size.into()),
            font: Some(self.font),
            line_height: iced::Pixels(self.height).into(),
            shaping: Shaping::Advanced,
            wrapping: Wrapping::None,
            ..Default::default()
        };
        let limits = layout::Limits::new(Size::ZERO, limits.max());
        text::layout(paragraph, renderer, &limits, &fitted.2, format)
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        _: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        let ink = text::Style { color: self.ink };
        let paragraph = state.paragraph.raw();
        text::draw(renderer, style, layout.bounds(), paragraph, ink, viewport);
    }
    fn operate(
        &mut self,
        _: &mut Tree,
        layout: Layout<'_>,
        _: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let whole = format!("{}{}", self.words, self.kept);
        operation.text(None, layout.bounds(), &whole);
    }
}

impl<'a, M: 'a> From<Line> for Element<'a, M> {
    fn from(line: Line) -> Self {
        Element::new(line)
    }
}

/// What every line inside `view` shows of its words at this width.
#[cfg(test)]
pub(crate) fn shown<M>(mut view: Element<'_, M>, width: f32) -> Vec<String> {
    use iced::advanced::renderer::Headless;
    fn walk(tree: &Tree, found: &mut Vec<String>) {
        if tree.tag == tree::Tag::of::<State>() {
            found.push(tree.state.downcast_ref::<State>().fitted.2.clone());
        }
        tree.children.iter().for_each(|tree| walk(tree, found));
    }
    let size = iced::Pixels(tokens::TYPE_16);
    let renderer = <iced::Renderer as Headless>::new(tokens::FONT, size, Some("tiny-skia"));
    let renderer = iced::futures::executor::block_on(renderer).unwrap();
    let mut tree = Tree::new(&view);
    let limits = layout::Limits::new(Size::ZERO, Size::new(width, f32::INFINITY));
    view.as_widget_mut().layout(&mut tree, &renderer, &limits);
    let mut found = vec![];
    walk(&tree, &mut found);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_name_ends_with_an_ellipsis_and_what_is_kept_stays_whole() {
        let ten = |words: &str| words.chars().count() <= 10;
        assert_eq!(cut("Portal", &[" 42%"], ten), "Portal 42%");
        assert_eq!(cut("Portal Two", &[" 42%"], ten), "Porta… 42%");
        assert_eq!(cut("The house of", &[""], ten), "The house…");
        assert_eq!(cut("بيت على الشاطئ", &[""], ten), "بيت على ا…");
        assert_eq!(
            cut("Portal", &[" a whole sentence"], ten),
            "… a whole sentence"
        );
        assert_eq!(cut("", &[""], ten), "");
        let line = Line::around("Portal", "Playing Portal on Den");
        assert_eq!((&*line.words, &*line.kept), ("Playing Portal", " on Den"));
    }

    #[test]
    fn a_number_shows_whole_or_not_at_all() {
        let room = |n: usize| move |words: &str| words.chars().count() <= n;
        // "Update to 1.25 failed": neither "1." nor "1.2".
        for n in 0..21 {
            let shown = cut("Update to 1.25 failed", &[""], room(n));
            assert!(!shown.contains('1') || shown.contains("1.25"), "{shown}");
        }
        let words = "The store answered with a long sentence about it";
        let tails = [" · 8.4 GB of 20 GB · 1 Jan", " · 1 Jan", ""];
        let shown = |n| cut(words, &tails, room(n));
        assert_eq!(shown(45), "The store answered… · 8.4 GB of 20 GB · 1 Jan");
        assert_eq!(shown(30), "The store answered wi… · 1 Jan");
        assert_eq!(shown(17), "The store answer…");
        assert_eq!(cut("", &tails, room(9)), " · 1 Jan");
    }

    #[test]
    fn it_takes_no_more_than_its_words_and_leaves_the_others_their_room() {
        use iced::widget::{Space, container, row};
        let widths = |words: &str| {
            let end = Space::new().width(tokens::SPACE_10).height(tokens::SPACE_4);
            let line = row![Line::new(words), end];
            let view: Element<'_, ()> = container(line).width(tokens::BANNER_WIDTH).into();
            let boxes = crate::input::layout_boxes(view);
            let end = boxes.iter().find(|b| b.width == tokens::SPACE_10).unwrap();
            end.x
        };
        assert!(widths("Den") < tokens::SPACE_10);
        let long = widths(&"A very long name ".repeat(20));
        assert!(long <= tokens::BANNER_WIDTH - tokens::SPACE_10 && long > tokens::ENTRY_WIDTH);
    }
}
