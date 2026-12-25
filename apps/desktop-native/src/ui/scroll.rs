//! Minimal travel to reveal a focus target, matching scrollIntoView(nearest).
use crate::tokens;
use iced::advanced::{
    Clipboard, Layout, Renderer as _, Shell, Widget, layout, mouse, overlay, renderer,
    widget::{Id, Operation, Tree, operation, tree},
};
use iced::{
    Animation, Element, Event, Length, Rectangle, Size, Vector,
    animation::Easing,
    time::Instant,
    widget::scrollable::{self, AbsoluteOffset, Scrollable},
};

pub fn nearest(offset: f32, extent: f32, start: f32, end: f32) -> f32 {
    if start < offset && end > offset + extent {
        return offset;
    }
    if start < offset {
        start.max(0.)
    } else if end > offset + extent {
        (end - extent).max(0.)
    } else {
        offset
    }
}

/// Where a followed control stood in what scrolls, and how high that and its area were.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Seen {
    start: f32,
    end: f32,
    pub pane: f32,
    pub content: f32,
}

/// Scrolls the control with the id `key` into view in the layout just made, with room for its
/// glow, and says where it is now. The scroll area is `scroller`, else the first one there is.
/// With `was` it only keeps the control in view: one that was scrolled away from stays there.
pub(super) fn reveal<M>(
    content: &mut Element<'_, M>,
    tree: &mut Tree,
    layout: Layout<'_>,
    renderer: &iced::Renderer,
    key: &str,
    scroller: Option<&'static str>,
    was: Option<Seen>,
) -> Option<(Rectangle, Seen)> {
    struct Locate {
        key: Id,
        scroller: Option<Id>,
        row: Option<Rectangle>,
        /// The scroll area, how far it is scrolled and how high its content is.
        pane: Option<(Rectangle, f32, f32)>,
        to: Option<f32>,
        /// How far the areas inside that one, and the one just met, have moved what they hold.
        shift: Vector,
        next: Vector,
    }
    impl Operation for Locate {
        fn traverse(&mut self, visit: &mut dyn FnMut(&mut dyn Operation)) {
            let before = self.shift;
            self.shift = before + std::mem::take(&mut self.next);
            visit(self);
            self.shift = before;
        }
        fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
            if id == Some(&self.key) {
                self.row = Some(bounds - self.shift);
            }
        }
        fn scrollable(
            &mut self,
            id: Option<&Id>,
            bounds: Rectangle,
            content: Rectangle,
            offset: Vector,
            state: &mut dyn operation::Scrollable,
        ) {
            // The first area holds any other one, and the second visit scrolls it.
            let ours = match (&self.scroller, self.pane) {
                (Some(scroller), _) => id == Some(scroller),
                (None, pane) => pane.is_none_or(|(pane, ..)| pane == bounds),
            };
            if !ours {
                self.next = self.pane.map_or(Vector::ZERO, |_| offset);
                return;
            }
            self.pane = Some((bounds, offset.y, content.height));
            if let Some(y) = self.to {
                state.scroll_to(AbsoluteOffset {
                    x: None,
                    y: Some(y),
                });
            }
        }
    }
    let mut scan = Locate {
        key: Id::from(key.to_owned()),
        scroller: scroller.map(Id::from),
        row: None,
        pane: None,
        to: None,
        shift: Vector::ZERO,
        next: Vector::ZERO,
    };
    let widget = content.as_widget_mut();
    widget.operate(tree, layout, renderer, &mut scan);
    let (mut row, (pane, offset, content)) = scan.row.zip(scan.pane)?;
    let (start, room) = (row.y - pane.y, tokens::SPACE_2);
    let end = start + row.height;
    let left = was.is_some_and(|was| {
        was.start + tokens::LINE < offset || was.end - tokens::LINE > offset + was.pane
    });
    let to = if left {
        offset
    } else {
        let most = (content - pane.height).max(0.);
        nearest(offset, pane.height, start - room, end + room).min(most)
    };
    // iced draws a scroll area at whole pixels: go past the edge, never short of it.
    let to = match to.total_cmp(&offset) {
        std::cmp::Ordering::Less => to.floor(),
        std::cmp::Ordering::Equal => to,
        std::cmp::Ordering::Greater => to.ceil(),
    };
    if to != offset {
        scan.to = Some(to);
        widget.operate(tree, layout, renderer, &mut scan);
    }
    row.y -= to;
    let seen = Seen {
        start,
        end,
        pane: pane.height,
        content,
    };
    Some((row, seen))
}

pub struct Scroll {
    animation: Animation<bool>,
    from: AbsoluteOffset,
    to: AbsoluteOffset,
}
impl Scroll {
    pub fn new(start: Instant, from: AbsoluteOffset, to: AbsoluteOffset) -> Self {
        let animation = Animation::new(false)
            .duration(tokens::MOTION_PEER)
            .easing(Easing::EaseOutCubic)
            .go(true, start);
        Self {
            animation,
            from,
            to,
        }
    }

    pub fn library(from: AbsoluteOffset, to: AbsoluteOffset) -> Self {
        Self::new(Instant::now(), from, to)
    }

    pub fn sample(&self, now: Instant) -> (AbsoluteOffset, bool) {
        (
            AbsoluteOffset {
                x: self.animation.interpolate(self.from.x, self.to.x, now),
                y: self.animation.interpolate(self.from.y, self.to.y, now),
            },
            !self.animation.is_animating(now),
        )
    }
}

/// A scroll area with a bar, which a mirrored window has on the left. iced draws its own on the
/// right only, so there it is hidden and this one takes its place, with the same look.
pub fn barred<'a, M: 'a>(area: Scrollable<'a, M>) -> Element<'a, M> {
    beside(area, tokens::SCROLLBAR, 0.)
}

/// `barred` with a bar of its own `width`, `margin` clear of the edge.
pub fn beside<'a, M: 'a>(area: Scrollable<'a, M>, width: f32, margin: f32) -> Element<'a, M> {
    let rtl = super::rtl();
    let bar = if rtl {
        scrollable::Scrollbar::hidden()
    } else {
        let bar = scrollable::Scrollbar::new();
        bar.width(width).scroller_width(width).margin(margin)
    };
    let area = area.direction(scrollable::Direction::Vertical(bar)).into();
    if rtl {
        let bar = Bar {
            seen: Pane {
                width,
                margin,
                ..Pane::default()
            },
            held: None,
        };
        Element::new(Barred { area, bar })
    } else {
        area
    }
}

struct Barred<'a, M> {
    area: Element<'a, M>,
    /// The bar as it is before the area is known.
    bar: Bar,
}

#[derive(Clone, Copy)]
struct Bar {
    seen: Pane,
    /// Where the thumb was taken, from 0 at its top to 1.
    held: Option<f32>,
}

/// The first scroll area below, as it is; `to` scrolls it.
#[derive(Clone, Copy, Default)]
struct Pane {
    bounds: Rectangle,
    content: f32,
    offset: f32,
    to: Option<f32>,
    /// The bar's own, not the area's.
    width: f32,
    margin: f32,
}
impl Operation for Pane {
    fn traverse(&mut self, _: &mut dyn FnMut(&mut dyn Operation)) {}
    fn scrollable(
        &mut self,
        _: Option<&Id>,
        bounds: Rectangle,
        content: Rectangle,
        offset: Vector,
        state: &mut dyn operation::Scrollable,
    ) {
        (self.bounds, self.content, self.offset) = (bounds, content.height, offset.y);
        if let Some(y) = self.to.take() {
            state.scroll_to(AbsoluteOffset {
                x: None,
                y: Some(y),
            });
        }
    }
}
impl Pane {
    /// The bar and its thumb, when there is more than fits.
    fn bar(&self) -> Option<(Rectangle, Rectangle)> {
        let rail = Rectangle {
            x: self.bounds.x + self.margin,
            width: self.width,
            ..self.bounds
        };
        let share = rail.height / self.content;
        let thumb = Rectangle {
            y: rail.y + self.offset * share,
            height: rail.height * share,
            ..rail
        };
        (self.content > rail.height).then_some((rail, thumb))
    }
}

impl<M> Widget<M, iced::Theme, iced::Renderer> for Barred<'_, M> {
    fn size(&self) -> Size<Length> {
        self.area.as_widget().size()
    }
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Bar>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(self.bar)
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.area)]
    }
    fn diff(&self, tree: &mut Tree) {
        tree.children[0].diff(&self.area);
    }
    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let area = self.area.as_widget_mut();
        area.layout(&mut tree.children[0], renderer, limits)
    }
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let area = self.area.as_widget_mut();
        area.operate(&mut tree.children[0], layout, renderer, operation);
    }
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let bar = tree.state.downcast_mut::<Bar>();
        let area = self.area.as_widget_mut();
        area.operate(&mut tree.children[0], layout, renderer, &mut bar.seen);
        if let (Event::Mouse(event), Some((rail, thumb))) = (event, bar.seen.bar()) {
            match event {
                mouse::Event::ButtonPressed(mouse::Button::Left) => {
                    if let Some(at) = cursor.position_over(rail) {
                        let inside = thumb.contains(at);
                        let part = (at.y - thumb.y) / thumb.height;
                        bar.held = Some(if inside { part } else { 0.5 });
                    }
                }
                mouse::Event::ButtonReleased(mouse::Button::Left) => bar.held = None,
                _ => {}
            }
            if let (Some(held), Some(at)) = (bar.held, cursor.position()) {
                let top = at.y - held * thumb.height - rail.y;
                let most = bar.seen.content - rail.height;
                bar.seen.to = Some((top * bar.seen.content / rail.height).clamp(0., most));
                area.operate(&mut tree.children[0], layout, renderer, &mut bar.seen);
                shell.request_redraw();
                shell.capture_event();
                return;
            }
        }
        let state = &mut tree.children[0];
        area.update(
            state, event, layout, cursor, renderer, clipboard, shell, viewport,
        );
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let area = self.area.as_widget();
        area.draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
        let bar = tree.state.downcast_ref::<Bar>();
        let Some((rail, thumb)) = bar.seen.bar() else {
            return;
        };
        let status = if bar.held.is_some() {
            scrollable::Status::Dragged {
                is_horizontal_scrollbar_dragged: false,
                is_vertical_scrollbar_dragged: true,
                is_horizontal_scrollbar_disabled: true,
                is_vertical_scrollbar_disabled: false,
            }
        } else {
            scrollable::Status::Hovered {
                is_horizontal_scrollbar_hovered: false,
                is_vertical_scrollbar_hovered: cursor.is_over(rail),
                is_horizontal_scrollbar_disabled: true,
                is_vertical_scrollbar_disabled: false,
            }
        };
        let look = scrollable::default(theme, status).vertical_rail;
        renderer.with_layer(rail, |renderer| {
            for (bounds, border, ground) in [
                (rail, look.border, look.background),
                (thumb, look.scroller.border, Some(look.scroller.background)),
            ] {
                let quad = renderer::Quad {
                    bounds,
                    border,
                    ..Default::default()
                };
                if let Some(ground) = ground {
                    renderer.fill_quad(quad, ground);
                }
            }
        });
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let bar = tree.state.downcast_ref::<Bar>().seen.bar();
        if bar.is_some_and(|(rail, _)| cursor.is_over(rail)) {
            return mouse::Interaction::None;
        }
        let area = self.area.as_widget();
        area.mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, iced::Theme, iced::Renderer>> {
        let area = self.area.as_widget_mut();
        area.overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

#[cfg(test)]
#[test]
fn a_mirrored_window_has_the_bar_on_the_left_and_the_mouse_moves_it() {
    use crate::{i18n, test_support::Stage};
    use iced::widget::{column, container};
    i18n::open(i18n::Language::Ar);
    let side = 200.;
    let view = || {
        let page = |ink| {
            container(iced::widget::Space::new().width(side).height(side))
                .style(move |_| container::background(ink))
        };
        let pages = column![page(tokens::DARK.bg), page(tokens::DARK.danger_fill)];
        barred::<()>(iced::widget::scrollable(pages))
    };
    let mut stage = Stage::new(Size::new(side, side));
    stage.frame(view(), &[0.], None, mouse::Cursor::Unavailable, &mut []);
    let shot = stage.shot(view(), 1., None).0;
    let at = |shot: &image::RgbaImage, x, y| shot.get_pixel(x, y).0;
    let page = at(&shot, 100, 100);
    assert_ne!(at(&shot, 5, 50), page, "no bar at the left");
    assert_eq!(at(&shot, 195, 50), page, "a bar at the right");
    assert_ne!(at(&shot, 5, 50), at(&shot, 5, 150), "no thumb");
    let low = mouse::Cursor::Available(iced::Point::new(5., 190.));
    let press = mouse::Event::ButtonPressed(mouse::Button::Left);
    let shot = stage.frame(view(), &[2.], Some(press), low, &mut []).0;
    assert_ne!(at(&shot, 100, 100), page, "it did not scroll");
}

#[test]
fn stationary_when_visible_then_glides_to_nearest_edge() {
    assert_eq!(nearest(30., 100., 32., 97.), 30.);
    assert_eq!(nearest(30., 100., 32., 151.), 51.);
    assert_eq!(nearest(30., 100., 12., 110.), 12.);
    let start = Instant::now();
    let scroll = Scroll::new(
        start,
        AbsoluteOffset { x: 0., y: 30. },
        AbsoluteOffset { x: 0., y: 51. },
    );
    let (mid, done) = scroll.sample(start + tokens::MOTION_PEER / 2);
    assert!(!done && mid.y > 30. && mid.y < 51.);
    let (last, done) = scroll.sample(start + tokens::MOTION_PEER);
    assert!(done);
    assert_eq!(last.y, 51.);
}
