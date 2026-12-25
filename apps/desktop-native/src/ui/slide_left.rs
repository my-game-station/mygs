//! slideLeftMotion for a floating panel, from the right in a mirrored window. Layout is stable during the transition.
use super::{composite::Surface, motion::Tween};
use crate::tokens;
use iced::advanced::{
    Clipboard, Layout, Renderer as _, Shell, Widget, layout, mouse, renderer,
    widget::{Operation, Tree, tree},
};
use iced::{Element, Event, Length, Rectangle, Size, Vector};

#[derive(Default)]
struct State {
    track: Tween,
    shift: Option<Tween>,
    surface: Surface,
}

struct Slide<'a, M> {
    content: Element<'a, M>,
    shown: bool,
    reduced: bool,
}

pub fn panel<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    shown: bool,
    reduced: bool,
) -> Element<'a, M> {
    Element::new(Slide {
        content: content.into(),
        shown,
        reduced,
    })
}

fn offset(width: f32, t: f32) -> Vector {
    Vector::new(-(width + tokens::SPACE_3) * (1. - t) * super::ahead(), 0.)
}

impl<M> Widget<M, iced::Theme, iced::Renderer> for Slide<'_, M> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&self, tree: &mut Tree) {
        tree.children[0].diff(&self.content)
    }
    fn layout(
        &mut self,
        tree: &mut Tree,
        r: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], r, limits)
    }
    fn operate(
        &mut self,
        tree: &mut Tree,
        l: Layout<'_>,
        r: &iced::Renderer,
        op: &mut dyn Operation,
    ) {
        if self.shown {
            self.content
                .as_widget_mut()
                .operate(&mut tree.children[0], l, r, op)
        }
    }
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        l: Layout<'_>,
        cursor: mouse::Cursor,
        r: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let s = tree.state.downcast_mut::<State>();
        if let Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            let duration = if self.reduced {
                std::time::Duration::ZERO
            } else {
                tokens::MOTION_DRILL
            };
            let hidden = offset(l.bounds().width, 0.).x;
            let shift = s.shift.get_or_insert_with(|| Tween::at(hidden));
            let travel = shift.advance(
                *now,
                if self.shown || self.reduced {
                    0.
                } else {
                    hidden
                },
                duration,
            );
            if s.track.advance(*now, f32::from(self.shown), duration) || travel {
                super::motion::frame_log::frame(
                    "notifications",
                    *now,
                    super::motion::input_timestamp(),
                );
                shell.request_redraw()
            } else {
                s.surface.clear()
            }
        } else if !self.shown {
            return;
        }
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            l,
            cursor,
            r,
            clipboard,
            shell,
            viewport,
        )
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        l: Layout<'_>,
        cursor: mouse::Cursor,
        v: &Rectangle,
        r: &iced::Renderer,
    ) -> mouse::Interaction {
        if !self.shown {
            return mouse::Interaction::None;
        }
        self.content
            .as_widget()
            .mouse_interaction(&tree.children[0], l, cursor, v, r)
    }
    fn draw(
        &self,
        tree: &Tree,
        r: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        l: Layout<'_>,
        cursor: mouse::Cursor,
        v: &Rectangle,
    ) {
        let s = tree.state.downcast_ref::<State>();
        let t = s.track.value;
        let b = l.bounds();
        let shift = s.shift.as_ref().map_or(0., |shift| shift.value);
        let draw = |r: &mut iced::Renderer| {
            self.content
                .as_widget()
                .draw(&tree.children[0], r, theme, style, l, cursor, v)
        };
        if t <= 0. {
            return;
        }
        r.with_translation(Vector::new(shift, 0.), |r| {
            if t >= 1. || !s.surface.paint(r, b, t, None, draw) {
                draw(r)
            }
        });
    }
}

#[test]
fn travels_its_width_and_inset_on_the_drill_clock() {
    let start = iced::time::Instant::now();
    let mut track = Tween::default();
    assert!(track.advance(start, 1., tokens::MOTION_DRILL));
    assert_eq!(offset(400., track.value).x, -412.);
    assert!(track.advance(
        start + std::time::Duration::from_millis(130),
        1.,
        tokens::MOTION_DRILL
    ));
    assert_eq!(track.value, super::motion::ease(0.5));
    assert!(!track.advance(
        start + std::time::Duration::from_millis(260),
        1.,
        tokens::MOTION_DRILL
    ));
    assert_eq!(offset(400., track.value).x, 0.);
}
