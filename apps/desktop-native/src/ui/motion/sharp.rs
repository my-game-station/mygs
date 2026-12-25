//! What stays sharp over the frosted page: a game's cover and its title. Each leaves itself out
//! of the blurred copy and hands over a recording of itself, which the frost draws on top.
use super::*;
use crate::ui::composite::Capture;
use iced::advanced::widget::{Id, operation::Scrollable};
use std::any::Any;

/// Recorded at twice its size, so that words stay crisp on a dense screen.
const DENSITY: f32 = 2.;
/// A turned cover and a logo's glow reach past their boxes.
const ROOM: f32 = tokens::SPACE_12 + tokens::SPACE_6;

// While the blurred copy is drawn: whether it leaves out what is marked.
thread_local! { static COPYING: Cell<Option<bool>> = const { Cell::new(None) }; }
pub(super) fn copying() -> bool {
    COPYING.get().is_some()
}
/// The blurred copy is being drawn, and this is no part of it.
pub(super) fn left_out() -> bool {
    COPYING.get() == Some(true)
}
pub(super) fn copy(keep: bool, draw: impl FnOnce()) {
    COPYING.set(Some(keep));
    draw();
    COPYING.set(None);
}

#[derive(Default)]
struct Ask {
    wanted: bool,
    hardware: bool,
    image: Option<Capture>,
}

/// A marked widget's answer when the frost gathers what stays sharp.
pub(super) fn offer(
    op: &mut dyn Operation,
    b: Rectangle,
    draw: impl FnOnce(&mut iced::Renderer, &Rectangle),
) {
    let mut ask = Ask::default();
    op.custom(None, b, &mut ask);
    if !ask.wanted {
        return;
    }
    let whole = b.expand(ROOM);
    // Like the copy it shows where the focus goes, not how far it has come.
    ask.image = Capture::record_reusing(whole * DENSITY, None, ask.hardware, |r| {
        r.with_transformation(Transformation::scale(DENSITY), |r| {
            copy(false, || draw(r, &whole))
        })
    });
    op.custom(None, b, &mut ask);
}

/// One marked widget's recording, where it stands in the window, and what the scroll areas
/// around it leave to be seen.
pub(super) struct Kept {
    image: Capture,
    at: Rectangle,
    seen: Rectangle,
}
impl Kept {
    pub(super) fn draw(&self, renderer: &mut iced::Renderer, page: Rectangle) {
        if let Some(clip) = self.seen.intersection(&page) {
            renderer.with_layer(clip, |r| self.image.draw(r, self.at, clip, 1.));
        }
    }
}

#[derive(Default)]
pub(super) struct Gather {
    pub hardware: bool,
    pub found: Vec<Kept>,
    /// How far the scroll areas around have moved it, and what they leave to be seen; then the
    /// same of the one just met.
    around: (Vector, Option<Rectangle>),
    next: Option<(Vector, Option<Rectangle>)>,
}
impl Operation for Gather {
    fn traverse(&mut self, visit: &mut dyn FnMut(&mut dyn Operation)) {
        let old = self.around;
        self.around = self.next.take().unwrap_or(old);
        visit(self);
        self.around = old;
    }
    fn scrollable(
        &mut self,
        _: Option<&Id>,
        b: Rectangle,
        _: Rectangle,
        moved: Vector,
        _: &mut dyn Scrollable,
    ) {
        let (offset, seen) = self.around;
        let b = b - offset;
        let seen = seen.map_or(b, |seen| seen.intersection(&b).unwrap_or_default());
        self.next = Some((offset + moved, Some(seen)));
    }
    fn custom(&mut self, _: Option<&Id>, b: Rectangle, asked: &mut dyn Any) {
        let Some(ask) = asked.downcast_mut::<Ask>() else {
            return;
        };
        if let Some(image) = ask.image.take() {
            let (offset, seen) = self.around;
            let at = b.expand(ROOM) - offset;
            let seen = seen.unwrap_or(at);
            self.found.push(Kept { image, at, seen });
        } else {
            (ask.wanted, ask.hardware) = (true, self.hardware);
        }
    }
}

#[cfg(test)]
#[test]
fn the_frost_blurs_the_page_once_and_leaves_the_marked_part_sharp() {
    use crate::test_support::Stage;
    use iced::widget::{Space, container, row};
    let stripes = |sharp| -> Element<'static, ()> {
        let bar = |color| {
            container(Space::new().width(4.).height(80.))
                .style(move |_| container::background(color))
                .into()
        };
        let bars = (0..20).map(|i| {
            bar(if i % 2 == 0 {
                Color::WHITE
            } else {
                Color::BLACK
            })
        });
        let bars = iced::widget::Row::with_children(bars);
        animate(bars, Effect::Sharp, sharp, false, Color::TRANSPARENT)
    };
    let shot = |keep, lit, still| {
        reduced(still);
        let page = row![stripes(true), Space::new().width(200.), stripes(false)];
        let page = container(page).center(Length::Fill);
        let page = animate(page, Effect::Frost(0, keep), lit, false, Color::TRANSPARENT);
        let mut stage = Stage::new(Size::new(700., 300.));
        let shot = stage.shot(page, 0., None).0;
        // The steepest step in the marked stripes and in the others.
        [170..250, 450..530].map(|part| {
            let at = |x| i32::from(shot.get_pixel(x, 160).0[0]);
            part.map(|x| (at(x) - at(x + 1)).abs()).max().unwrap()
        })
    };
    let ([kept, page], [both, _]) = (shot(true, true, false), shot(false, true, false));
    assert!(kept > 150 && page < 30 && both < 30, "{kept} {page} {both}");
    assert!(shot(true, false, false).into_iter().all(|step| step > 150));
    // Reduced motion dims it instead, and what is marked stays as it is.
    let [kept, page] = shot(true, true, true);
    assert!(kept > 150 && (50..100).contains(&page), "{kept} {page}");
    reduced(false);
}

/// A page scrolled under its tabs: what is out of sight stays there.
#[cfg(test)]
#[test]
fn what_a_scroll_area_hides_is_not_drawn_sharp_over_its_edge() {
    use crate::test_support::{Asked, Stage};
    use iced::advanced::widget::operation::scrollable::{AbsoluteOffset, scroll_to};
    use iced::widget::{Space, column, container, scrollable};
    reduced(false);
    let page = || -> Element<'static, ()> {
        let white = container(Space::new().width(200.).height(100.))
            .style(|_| container::background(Color::WHITE));
        let marked = animate(white, Effect::Sharp, true, false, Color::TRANSPARENT);
        let content = column![marked, Space::new().height(1000.)];
        let area = scrollable(content).id("page").height(200.);
        let page = column![Space::new().height(100.), area];
        animate(
            page,
            Effect::Frost(0, true),
            true,
            false,
            Color::TRANSPARENT,
        )
    };
    let to = AbsoluteOffset {
        x: None,
        y: Some(40.),
    };
    let mut asked: [Asked; 1] = [Box::new(scroll_to::<()>("page".into(), to))];
    let nowhere = mouse::Cursor::Unavailable;
    let mut stage = Stage::new(Size::new(300., 400.));
    let shot = stage.frame(page(), &[0.], None, nowhere, &mut asked).0;
    let light = |y| shot.get_pixel(100, y).0[0];
    assert!(
        light(130) > 240 && light(80) < 60,
        "{} {}",
        light(130),
        light(80)
    );
}

/// The copy is of what the page shows now, and is not made again while nothing changed.
#[cfg(test)]
#[test]
fn the_frost_is_renewed_when_its_page_changes_and_only_then() {
    use crate::test_support::Stage;
    use iced::widget::{Space, container};
    reduced(false);
    let mut stage = Stage::new(Size::new(300., 300.));
    let mut shot = |page, color: Color, ms| {
        let content = container(Space::new().width(300.).height(300.))
            .style(move |_| container::background(color));
        let effect = Effect::Frost(page, false);
        let view: Element<'static, ()> = animate(content, effect, true, false, Color::TRANSPARENT);
        stage.shot(view, ms, None).0.get_pixel(150, 150).0
    };
    let white = shot(1, Color::WHITE, 0.);
    assert_eq!(shot(1, Color::BLACK, 100.), white, "the copy is kept");
    assert!(
        shot(2, Color::BLACK, 200.)[0] < 40 && white[0] > 100,
        "{white:?}"
    );
}
