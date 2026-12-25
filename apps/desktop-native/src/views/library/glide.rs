//! The Shelf has two independent scrollers. A wheel burst accumulates a
//! destination on the strip. Up and Back return the outer page to the top.
use super::*;
use crate::ui::scroll::Scroll;
use iced::{mouse::ScrollDelta, time::Instant};

#[derive(Default)]
pub struct ShelfMotion {
    wheel_target: Option<f32>,
    details_y: f32,
    details: Option<Scroll>,
}
impl ShelfMotion {
    pub fn moving(&self) -> bool {
        self.details.is_some()
    }
    pub(super) fn reset_wheel(&mut self) {
        self.wheel_target = None;
    }
    pub(super) fn scrolled(&mut self, y: f32) {
        self.details_y = y;
        self.details = None;
    }
}

fn strip_target(from: f32, previous: Option<f32>, step: f32, limit: f32) -> f32 {
    (previous.unwrap_or(from) + step).clamp(0., limit.max(0.))
}
pub(super) fn strip(app: &mut App, delta: ScrollDelta, page: bool) -> Task<Message> {
    if !app.library.shelf_view {
        return Task::none();
    }
    let (x, y) = match delta {
        ScrollDelta::Lines { x, y } => (-x * 100., -y * 100.),
        ScrollDelta::Pixels { x, y } => (-x, -y),
    };
    let pitch = shelf::width(app) + tokens::SHELF_GAP;
    let limit = shelf(app).len().saturating_sub(1) as f32 * pitch;
    let here = app
        .shelf_scroll
        .get(&app.route.section.focus_key())
        .map_or(0., |v| v.0);
    let wheel = y.abs() > x.abs();
    // A page goes along the row; the hand on a touchpad goes across the screen.
    let x = if page { x } else { x * crate::ui::ahead() };
    let step = if wheel { 2. * pitch * y / 100. } else { x };
    let state = &mut app.shelf_motion;
    let target = strip_target(
        here,
        if wheel { state.wheel_target } else { None },
        step,
        limit,
    );
    state.wheel_target = wheel.then_some(target);
    let to = AbsoluteOffset { x: target, y: 0. };
    if app.reduced_motion() || (!wheel && !page) {
        app.glide = None;
        return scroll_frame(app, to);
    }
    app.glide = Some(Scroll::library(AbsoluteOffset { x: here, y: 0. }, to));
    Task::none()
}
pub(super) fn details(app: &mut App, y: f32) -> Task<Message> {
    let reduced = app.reduced_motion();
    let state = &mut app.shelf_motion;
    let to = AbsoluteOffset { x: 0., y };
    if reduced {
        state.scrolled(y);
        return operation::scroll_to("library-details", to);
    }
    state.details = Some(Scroll::library(
        AbsoluteOffset {
            x: 0.,
            y: state.details_y,
        },
        to,
    ));
    Task::none()
}
pub fn frame(app: &mut App, at: Instant) -> Task<Message> {
    let mut tasks = vec![];
    if let Some(glide) = &app.glide {
        let (offset, done) = glide.sample(at);
        if done {
            app.glide = None;
        }
        tasks.push(scroll_frame(app, offset));
    }
    let state = &mut app.shelf_motion;
    if let Some(animation) = &state.details {
        let (offset, done) = animation.sample(at);
        state.details_y = offset.y;
        if done {
            state.details = None;
        }
        tasks.push(operation::scroll_to("library-details", offset));
    }
    Task::batch(tasks)
}
#[test]
fn wheel_accumulates_while_the_first_step_is_moving() {
    let first = strip_target(0., None, 320., 800.);
    assert_eq!(strip_target(70., Some(first), 320., 800.), 640.);
    assert_eq!(strip_target(70., Some(first), -600., 800.), 0.);
    assert_eq!(strip_target(70., Some(first), 900., 800.), 800.);
}
