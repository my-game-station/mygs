//! A section transition retains pixels from the actual prior view, not a
//! reconstruction of the old section with the destination's focus and data.
use super::*;
use crate::ui::composite::Capture;

#[derive(Clone, Copy)]
pub struct Route {
    pub section: i32,
    pub intent: Option<i32>,
}
struct Layer {
    section: i32,
    pixels: Capture,
    x: f32,
}
#[derive(Default)]
pub(super) struct Run {
    current: Option<Layer>,
    outgoing: Vec<Layer>,
    direction: f32,
    width: f32,
}
impl Run {
    /// The page shown leaves, `way` 1 to the left or -1 to the right. Returns how many widths
    /// away the next one, `section`, starts: beside it, wherever it is by now.
    pub fn leave(&mut self, section: i32, progress: f32, way: f32) -> f32 {
        for old in &mut self.outgoing {
            old.x -= self.width * progress * self.direction;
        }
        let at = (1. - progress) * self.direction;
        if let Some(mut page) = self.current.take() {
            page.x = at * self.width;
            self.outgoing.push(page);
        }
        let from = at + way;
        // Asked back on its way out, a page is there already; nor does one start on another.
        let start = from * self.width;
        self.outgoing
            .retain(|old| old.section != section && (old.x - start).abs() >= 1.);
        from
    }
    pub fn remember(
        &mut self,
        section: i32,
        b: Rectangle,
        progress: f32,
        direction: f32,
        hardware: bool,
        draw: impl FnOnce(&mut iced::Renderer),
    ) {
        if progress >= 1. {
            self.outgoing.clear()
        }
        self.width = b.width;
        self.direction = direction;
        self.current = Capture::record_reusing(
            b,
            self.current.as_ref().map(|layer| &layer.pixels),
            hardware,
            draw,
        )
        .map(|pixels| Layer {
            section,
            pixels,
            x: (1. - progress) * b.width * direction,
        });
    }
    pub fn draw(&self, r: &mut iced::Renderer, b: Rectangle, t: f32, direction: f32) {
        if t >= 1. || self.outgoing.is_empty() {
            return;
        }
        r.with_layer(b, |r| {
            for page in &self.outgoing {
                let shift = page.x - t * direction * b.width;
                let translated = b + Vector::new(shift, 0.);
                page.pixels.draw(r, translated, b, 1.);
            }
        });
    }
}

#[test]
fn interrupted_pages_stay_where_they_are_and_none_is_there_twice() {
    let image = || Capture::record(Rectangle::with_size(Size::new(1., 1.)), |_| {}).unwrap();
    let mut run = Run {
        current: Some(Layer {
            section: 1,
            pixels: image(),
            x: 750.,
        }),
        outgoing: vec![Layer {
            section: 0,
            pixels: image(),
            x: 0.,
        }],
        direction: 1.,
        width: 1000.,
    };
    assert_eq!(run.leave(2, 0.25, 1.), 1.75);
    assert_eq!(run.outgoing[0].x, -250.);
    assert_eq!(run.outgoing[1].x, 750.);
    assert!(run.current.is_none());
    // The other way: the first page goes on from where it was, not beside its own picture.
    run.outgoing[0].x = 0.;
    run.current = run.outgoing.pop();
    assert_eq!(run.leave(0, 0.25, -1.), -0.25);
    assert_eq!(run.outgoing.len(), 1);
    assert_eq!(run.outgoing[0].x, 750.);
    // The first, the second, the third, and the first again before they are gone.
    let layer = |section, x| Layer {
        section,
        pixels: image(),
        x,
    };
    run.outgoing = vec![layer(0, -500.), layer(1, 500.)];
    run.current = Some(layer(2, 1500.));
    run.leave(0, 0.25, -1.);
    let left: Vec<_> = run.outgoing.iter().map(|old| old.section).collect();
    assert!(!left.contains(&0), "{left:?}");
}
