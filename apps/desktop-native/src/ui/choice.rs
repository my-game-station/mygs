//! The one open list (UI-Choice). It stands outside the scrollable of the row it opens from,
//! so the row's clip cannot cut off options above or below it.
use crate::focus::Rect;
use crate::tokens::{self as t, Palette};
use iced::advanced::{Layout, widget::Tree};
use iced::widget::{
    Space, button, column, container, mouse_area, opaque, row, scrollable, stack, text,
};
use iced::{Border, Element, Length, Point, Rectangle, Size};
use std::cell::Cell;

/// Locate the active row in the current native layout, including a keyboard
/// activation before the row is visible. Only move the scroller that owns this choice.
pub(super) fn reveal<M>(
    page: &mut Element<'_, M>,
    tree: &mut Tree,
    layout: Layout<'_>,
    renderer: &iced::Renderer,
    key: &str,
    anchor: &Anchor,
) {
    let found = super::scroll::reveal(page, tree, layout, renderer, key, anchor.1, None);
    if let Some((mut row, _)) = found {
        row.y += anchor.2;
        anchor.0.set(Some(row));
    }
}

/// A row whose place is only known once the page is laid out: that, the scroll area it stands in,
/// and how far below the window's edge what holds it begins.
pub struct Anchor(Cell<Option<Rectangle>>, Option<&'static str>, f32);

impl Default for Anchor {
    fn default() -> Self {
        Self::in_pane("game-page")
    }
}

impl Anchor {
    pub fn in_pane(scroller: &'static str) -> Self {
        let top = t::WINDOW_CHROME_HEIGHT;
        Self(Cell::new(None), Some(scroller), top)
    }

    /// In what lies over the page, fills the app's window and has one scroll area.
    pub fn over_page() -> Self {
        Self(Cell::new(None), None, 0.)
    }
}

/// The row a list opens from.
#[derive(Clone, Copy)]
pub enum At<'a> {
    Anchor(&'a Anchor),
    Row(Rectangle),
}

impl<'a> At<'a> {
    /// A focus box, in a pane scrolled by `scroll`.
    pub fn row(rect: Rect, scroll: f32) -> Self {
        Self::Row(Rectangle::new(
            Point::new(rect.left, rect.top - scroll),
            Size::new(rect.width, rect.height),
        ))
    }

    /// Under its row, else above it, else at the window's lower edge.
    pub(super) fn bounds(self, size: Size, count: usize) -> Rectangle {
        let inset = t::SPACE_2;
        let gap = t::SPACE_1;
        let row = match self {
            Self::Row(row) => Some(row),
            Self::Anchor(anchor) => anchor.0.get(),
        };
        let row = row.unwrap_or_else(|| {
            let room = (size.width - t::GRID_SCROLLBAR).max(0.);
            let margin = (room * 0.043).clamp(t::SPACE_4, t::PAGE_MAX_INSET);
            Rectangle {
                x: margin,
                y: size.height - t::FOOTER_HEIGHT - t::ROW_HEIGHT,
                width: room - margin * 2.,
                height: t::ROW_HEIGHT,
            }
        });
        let height = (count as f32 * t::BUTTON_HEIGHT
            + count.saturating_sub(1) as f32 * gap
            + 2. * (inset + t::LINE))
            .min(size.height * 0.6)
            .min(t::CHOICE_MAX);
        let bottom = size.height - inset - height;
        let below = row.y + row.height + gap;
        let above = row.y - gap - height;
        let y = if below <= bottom {
            below
        } else if above >= inset {
            above.min(bottom)
        } else {
            bottom
        };
        let width = row.width.min(size.width - 2. * inset).max(0.);
        Rectangle {
            x: row.x.clamp(inset, (size.width - inset - width).max(inset)),
            y: y.max(inset),
            width,
            height,
        }
    }
}

pub struct Choice {
    pub label: String,
    pub chosen: bool,
    /// Before the label, on an entry that opens something else.
    pub icon: Option<&'static str>,
    pub works: bool,
}

impl Choice {
    pub fn new(label: String) -> Self {
        Self {
            label,
            chosen: false,
            icon: None,
            works: true,
        }
    }
}

/// Options of which at most one is chosen.
pub fn options(labels: impl IntoIterator<Item = String>, chosen: Option<usize>) -> Vec<Choice> {
    labels
        .into_iter()
        .enumerate()
        .map(|(i, label)| Choice {
            chosen: chosen == Some(i),
            ..Choice::new(label)
        })
        .collect()
}

/// The options under each other, scrolling with focus. The chosen one has the check mark, the
/// focused one the fill, and the pointer only lifts the ground.
pub struct Options {
    pub options: Vec<Choice>,
    pub focused: Option<usize>,
    /// How far the focus fill has come: 1 at rest, 0 while the mouse is used, when only the
    /// pointer marks an option.
    pub fill: f32,
    pub palette: Palette,
}

impl Options {
    /// `hot` ties each option to its focus key: `prefix` and its place in the list.
    pub fn view<'a, M: Clone + 'static>(
        self,
        prefix: &str,
        hot: impl Fn(Element<'a, M>, &str) -> Element<'a, M>,
        choose: impl Fn(usize) -> M,
    ) -> Element<'a, M> {
        let p = self.palette;
        let options = self.options.into_iter().enumerate().map(|(i, option)| {
            let Choice {
                label,
                chosen,
                icon,
                works,
            } = option;
            let ink = if works { p.fg } else { p.muted };
            let fill = if self.focused == Some(i) {
                self.fill
            } else {
                0.
            };
            let key = format!("{prefix}{i}");
            let mut line = row![]
                .spacing(t::SPACE_2)
                .align_y(iced::Alignment::Center)
                .push(icon.map(|name| super::icon(name, t::TYPE_16, p.fg)))
                .push(
                    text(super::words(label))
                        .font(t::FONT_BOLD)
                        .size(t::TYPE_14)
                        .line_height(iced::Pixels(t::FIELD_LINE))
                        .shaping(text::Shaping::Advanced),
                )
                .push(Space::new().width(Length::Fill));
            if chosen {
                line = line.push(super::icon("check", t::SWATCH, p.fg));
            }
            let entry = crate::accessibility::button(
                container(line).center_y(t::BUTTON_HEIGHT).id(key.clone()),
            )
            .state(|spec| {
                spec.role = accesskit::Role::ListBoxOption;
                spec.selected = Some(chosen);
            })
            .padding([0., t::SPACE_4])
            .width(Length::Fill)
            .on_press_maybe(works.then(|| choose(i)))
            .style(move |_, status| button::Style {
                text_color: ink,
                background: if fill > 0. {
                    Some(t::CHOICE_FOCUS.scale_alpha(fill).into())
                } else {
                    matches!(status, button::Status::Hovered | button::Status::Pressed)
                        .then(|| p.raised.into())
                },
                border: Border::default().rounded(t::RADIUS_CONTROL),
                ..Default::default()
            });
            hot(entry.into(), &key)
        });
        let list = super::scroll::barred(scrollable(column(options).spacing(t::SPACE_1)));
        let focused = self.focused.map(|i| format!("{prefix}{i}"));
        super::motion::follow(list, focused, self.fill > 0.)
    }

    /// The options on a card of their own, open at the row `name`. A press beside it is `dismiss`.
    pub fn open<'a, M: Clone + 'static>(
        self,
        at: At<'a>,
        name: &str,
        prefix: &str,
        hot: impl Fn(Element<'a, M>, &str) -> Element<'a, M>,
        choose: impl Fn(usize) -> M,
        dismiss: M,
    ) -> Element<'a, M> {
        let p = self.palette;
        let count = self.options.len();
        let panel = container(self.view(prefix, hot, choose))
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(t::SPACE_2 + t::LINE)
            .style(move |_| container::Style {
                background: Some(p.surface.into()),
                border: Border {
                    width: t::LINE,
                    color: p.line,
                    radius: t::RADIUS_CARD.into(),
                },
                ..Default::default()
            });
        let backdrop = container(Space::new())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::background(t::CHOICE_BACKDROP));
        let popup = stack![
            opaque(mouse_area(backdrop).on_press(dismiss)),
            super::motion::layer(opaque(panel), super::motion::Effect::PlaceChoice(at, count))
        ];
        crate::accessibility::popup(popup.into(), accesskit::Role::ListBox, name)
    }
}

#[test]
fn list_tracks_the_scrolled_row_and_flips_at_the_lower_edge() {
    let anchor = Anchor::default();
    let size = Size::new(1280., 820.);
    let row = Rectangle {
        x: 54.,
        y: 200.,
        width: 1152.,
        height: 58.,
    };
    anchor.0.set(Some(row));
    assert_eq!(
        At::Anchor(&anchor).bounds(size, 5),
        Rectangle {
            x: 54.,
            y: 262.,
            width: 1152.,
            height: 254.
        }
    );
    anchor.0.set(Some(Rectangle { y: 522., ..row }));
    let at = At::Anchor(&anchor);
    assert_eq!(at.bounds(size, 6).y, 216.);
    assert_eq!(at.bounds(Size::new(800., 560.), 20).height, 336.);
    let row = Rect::new(290., 670., 600., 58.);
    assert_eq!(At::row(row, 500.).bounds(size, 3).y, 232.);
    assert_eq!(At::row(row, 0.).bounds(size, 3).y, 508.);
    // Neither below nor above has the room: the lower edge, full height.
    let middle = At::row(Rect::new(290., 550., 600., 58.), 0.).bounds(size, 24);
    assert_eq!((middle.y, middle.height), (126., 420.));
}

#[cfg(test)]
#[test]
fn chosen_focused_and_hovered_options_each_look_different() {
    use crate::test_support::Stage;
    let p = t::DARK;
    let options = Options {
        options: options(["One", "Two", "Three"].map(str::to_owned), Some(2)),
        focused: Some(0),
        fill: 1.,
        palette: p,
    };
    let list = options.view::<()>("option:", |option, _| option, |_| ());
    let ground = container(list).style(move |_| container::background(p.surface));
    // Three options and two gaps; the pointer is in the middle, on the second one.
    let mut stage = Stage::new(Size::new(400., 140.));
    let entered = iced::mouse::Event::CursorEntered;
    let shot = stage.shot(ground.into(), 0., Some(entered)).0;
    let at = |y| shot.get_pixel(200, y).0;
    let [focused, hovered, chosen] = [22, 70, 118].map(at);
    assert_ne!(focused, hovered);
    assert_ne!(focused, chosen);
    assert_ne!(hovered, chosen);
    let marked = |y: u32| {
        let ground = at(y);
        (366..384).any(|x| (y - 8..y + 8).any(|y| shot.get_pixel(x, y).0 != ground))
    };
    assert_eq!([22, 70, 118].map(marked), [false, false, true]);
}
