//! The slider of every screen. iced draws one from left to right only.
use iced::advanced::widget::{Tree, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, renderer};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::slider::{Status, Style};
use iced::{Background, Element, Event, Gradient, Length, Radians, Rectangle, Size, Theme};
use std::ops::RangeInclusive;

/// A slider that asks for a value with `change`. It starts at the right in a mirrored window
pub fn slider<'a, M: Clone + 'a>(
    range: RangeInclusive<f64>,
    value: f64,
    step: f64,
    height: f32,
    change: impl Fn(f64) -> M + 'a,
    style: impl Fn(&Theme, Status) -> Style + 'a,
) -> Element<'a, M> {
    if !super::rtl() {
        return iced::widget::slider(range, value, change)
            .step(step)
            .height(height)
            .style(style)
            .into();
    }
    let (start, end) = range.into_inner();
    let turn = move |v: f64| start + end - v;
    let slider = iced::widget::slider(start..=end, turn(value), move |at| {
        // iced counts the steps from the left, which is the end here.
        // shortcut: rounded twice, so a range its step does not divide is up to half a step off
        // under the pointer; take the pointer's place itself when a slider has such a range.
        let steps = ((turn(at) - start) / step).round();
        change(if at <= start {
            end
        } else {
            (start + steps * step).min(end)
        })
    })
    .step(step)
    .height(height)
    .style(move |theme: &Theme, status| {
        let mut style = style(theme, status);
        let (before, after) = style.rail.backgrounds;
        style.rail.backgrounds = (turned_ground(after), turned_ground(before));
        style
    });
    Element::new(Turned(slider.into()))
}

fn turned_ground(ground: Background) -> Background {
    match ground {
        Background::Gradient(Gradient::Linear(mut line)) => {
            line.angle = Radians(-line.angle.0);
            line.into()
        }
        plain => plain,
    }
}

/// A slider that counts from its other end: what goes up for the wheel and the keys goes down
/// inside.
struct Turned<'a, M>(Element<'a, M>);

impl<M> Widget<M, Theme, iced::Renderer> for Turned<'_, M> {
    fn size(&self) -> Size<Length> {
        self.0.as_widget().size()
    }
    fn tag(&self) -> tree::Tag {
        self.0.as_widget().tag()
    }
    fn state(&self) -> tree::State {
        self.0.as_widget().state()
    }
    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.0.as_widget_mut().layout(tree, renderer, limits)
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.0
            .as_widget()
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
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
        let mut event = event.clone();
        match &mut event {
            Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Lines { y, .. } | mouse::ScrollDelta::Pixels { y, .. },
            }) => *y = -*y,
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Named(key),
                ..
            }) => match key {
                Named::ArrowUp => *key = Named::ArrowDown,
                Named::ArrowDown => *key = Named::ArrowUp,
                _ => {}
            },
            _ => {}
        }
        self.0.as_widget_mut().update(
            tree, &event, layout, cursor, renderer, clipboard, shell, viewport,
        );
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.0
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }
}

#[test]
fn an_arabic_slider_fills_and_answers_from_the_right() {
    use crate::i18n::{Language, open};
    use crate::{test_support::Stage, tokens};
    let view = |language, end: f64, step: f64| {
        open(language);
        let look = iced::widget::slider::default;
        slider(0.0..=end, 40., step, tokens::SPACE_4, |v: f64| v, look)
    };
    let stage = || Stage::new(Size::new(200., tokens::SPACE_4));
    let ends = |language| {
        let shot = stage().shot(view(language, 100., 20.), 0., None).0;
        [10, 190].map(|x| shot.get_pixel(x, 8).0)
    };
    let (english, arabic) = (ends(Language::En), ends(Language::Ar));
    assert_ne!(english[0], english[1], "the filled part looks different");
    assert_eq!(arabic, [english[1], english[0]]);
    let press = |language, end, step, x| {
        let at = iced::Point::new(x, tokens::SPACE_2);
        stage().mouse(view(language, end, step), true, at)
    };
    for (x, value) in [(1., 100.), (50., 80.), (150., 20.), (199., 0.)] {
        assert_eq!(press(Language::Ar, 100., 20., x), [value], "{x}");
        assert_eq!(press(Language::En, 100., 20., 200. - x), [value], "{x}");
    }
    // The end is reached also when it is no whole number of steps away.
    assert_eq!(press(Language::Ar, 95., 10., 1.), [95.]);
}
