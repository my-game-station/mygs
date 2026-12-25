//! Game page depth. Snapshots live in the main viewport. Image fitting and
//! decoration coordinates belong to the unrotated, rounded cover frame.
use super::*;
use crate::ui::{Surface, composite::Capture, cover::Art};
use iced::advanced::widget::{Id, operation::Scrollable};
use std::{
    any::Any,
    hash::{DefaultHasher, Hash, Hasher},
};
mod art;
use art::Cover;

pub fn identity(key: &str) -> u64 {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

#[derive(Clone, Copy)]
pub enum Slot<'a> {
    Body {
        left: f32,
        right: f32,
        bottom: f32,
    },
    Frame {
        key: u64,
        art: &'a Art,
        focused: bool,
        dim: bool,
    },
    Decorations,
    Play,
    Shadowed,
    Bare,
}
pub fn mark<'a, M: 'a>(slot: Slot<'a>, child: impl Into<Element<'a, M>>) -> Element<'a, M> {
    layer(child, Effect::Plate(slot))
}
#[derive(Clone, Copy)]
pub struct Route {
    pub section: i32,
    pub detail: bool,
}
#[derive(Default)]
struct Measure {
    scroll: Vector,
    pending: Vector,
    detail: bool,
    page: Option<Rectangle>,
    cover: Option<Cover>,
    mask: bool,
    opening: bool,
}
struct Item {
    page: Option<(f32, f32, f32)>,
    image: Option<(u64, Art, bool, bool)>,
    decorations: bool,
    masked: bool,
    capture: bool,
}
struct Tags(iced::advanced::image::Handle);
struct Primary(f32);
pub(super) fn play(op: &mut dyn Operation, b: Rectangle, track: &mut Tween) {
    let mut focus = Primary(track.value);
    op.custom(None, b, &mut focus);
    if focus.0 != track.value {
        *track = Tween::at(focus.0);
    }
}
impl Slot<'_> {
    pub(super) fn collect(
        self,
        op: &mut dyn Operation,
        b: Rectangle,
        hidden: &mut bool,
        draw: impl FnOnce(&mut iced::Renderer),
    ) {
        let mut item = Item {
            page: None,
            image: None,
            decorations: false,
            masked: false,
            capture: false,
        };
        match self {
            Self::Frame {
                key,
                art,
                focused,
                dim,
            } => item.image = Some((key, art.clone(), focused, dim)),
            Self::Body {
                left,
                right,
                bottom,
            } => item.page = Some((left, right, bottom)),
            Self::Decorations => item.decorations = true,
            _ => {}
        }
        op.custom(None, b, &mut item);
        if item.capture {
            *hidden = item.masked;
            if item.decorations
                && let Some(image) = Surface::snapshot(b, draw)
            {
                op.custom(None, b, &mut Tags(image));
            }
        }
    }
}
impl Operation for Measure {
    fn traverse(&mut self, run: &mut dyn FnMut(&mut dyn Operation)) {
        let old = self.scroll;
        self.scroll += std::mem::take(&mut self.pending);
        run(self);
        self.scroll = old
    }
    fn scrollable(
        &mut self,
        _: Option<&Id>,
        _: Rectangle,
        _: Rectangle,
        translation: Vector,
        _: &mut dyn Scrollable,
    ) {
        self.pending = translation;
    }
    fn custom(&mut self, _: Option<&Id>, b: Rectangle, state: &mut dyn Any) {
        if let Some(focus) = state.downcast_mut::<Primary>()
            && self.opening
        {
            focus.0 = 0.;
        }
        if let Some(tags) = state.downcast_ref::<Tags>()
            && let Some(c) = &mut self.cover
        {
            c.tags.push((tags.0.clone(), 1.));
        }
        let Some(item) = state.downcast_mut::<Item>() else {
            return;
        };
        item.capture = true;
        item.masked = self.mask;
        let mut b = b - self.scroll;
        if let Some((left, right, bottom)) = item.page {
            b.x += left;
            b.y += tokens::SPACE_8;
            b.width -= left + right;
            b.height -= tokens::SPACE_8 + bottom;
            self.page = Some(b);
        }
        if let Some((key, art, focused, dim)) = item.image.take()
            && self.mask
        {
            if focused && !self.detail {
                // Individual CSS scale changes the centre about the button
                // (cover plus caption), not coverPose's own matrix columns.
                b.y -= (tokens::FIELD_LINE + tokens::SPACE_3) * (tokens::COVER_GROW - 1.) / 2.;
            }
            self.cover = Cover::new(key, art, b, self.detail, dim);
        }
    }
}
struct Page {
    route: Route,
    rect: Rectangle,
    full: Capture,
    cut: Option<Capture>,
    cover: Option<Cover>,
}
/// A page interrupted during its exit stays at its last transform and
/// fades behind the new outgoing page. It never participates in input.
struct Retiring {
    image: Capture,
    centre: iced::Point,
    scale: f32,
    alpha: f32,
}
fn around(c: iced::Point, scale: f32) -> Transformation {
    Transformation::translate(c.x, c.y)
        * Transformation::scale(scale)
        * Transformation::translate(-c.x, -c.y)
}
fn entry_scale(detail: bool) -> f32 {
    if detail { 1.025 } else { 0.97 }
}
fn mix(start: f32, end: f32, p: f32) -> f32 {
    iced::animation::Interpolable::interpolated(&start, end, p)
}

struct Flight {
    from: Page,
    progress: Tween,
    from_scale: f32,
    from_alpha: f32,
    retained: Vec<Retiring>,
    paired: bool,
    art: std::cell::OnceCell<std::sync::Arc<art::Images>>,
}
#[derive(Default)]
pub(super) struct Run {
    last: Option<Page>,
    flight: Option<Flight>,
}
impl Run {
    pub(super) fn update<M>(
        &mut self,
        now: Instant,
        route: Route,
        content: &mut Element<M>,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
    ) {
        let changed = self.last.as_ref().is_some_and(|old| {
            old.route.section == route.section && old.route.detail != route.detail
        });
        if self
            .last
            .as_ref()
            .is_some_and(|old| old.route.section != route.section)
        {
            self.flight = None;
        }
        if !changed && let Some(f) = &mut self.flight {
            if !f.progress.advance(now, 1., tokens::MOTION_DRILL) {
                self.flight = None;
            } else if !route.detail {
                return;
            }
        }
        let b = layout.bounds();
        let mut measure = Measure {
            detail: route.detail,
            mask: true,
            opening: changed && route.detail,
            ..Default::default()
        };
        content
            .as_widget_mut()
            .operate(tree, layout, renderer, &mut measure);
        let theme = tokens::theme();
        let capture = |content: &Element<M>, tree: &Tree, previous| {
            Capture::record_reusing(b, previous, crate::ui::composite::hardware(renderer), |r| {
                content.as_widget().draw(
                    tree,
                    r,
                    &theme,
                    &page_ink(),
                    layout,
                    mouse::Cursor::Unavailable,
                    &b,
                );
            })
        };
        let last = self.last.as_ref().filter(|_| !changed);
        let cut = measure
            .cover
            .as_ref()
            .and_then(|_| capture(content, tree, last.and_then(|p| p.cut.as_ref())));
        content
            .as_widget_mut()
            .operate(tree, layout, renderer, &mut Measure::default());
        let Some(full) = capture(content, tree, last.map(|p| &p.full)) else {
            *self = Self::default();
            return;
        };
        let mut page = Page {
            route,
            rect: measure.page.unwrap_or(b),
            full,
            cut,
            cover: measure.cover,
        };
        // During the flight, refresh live button paint without changing the
        // landing pose measured on the route edge (late artwork can arrive).
        if !changed
            && self.flight.is_some()
            && let Some(old) = self.last.as_mut()
        {
            page.rect = old.rect;
            page.cover = old.cover.take();
        }
        let previous = self.last.replace(page);
        if changed && let Some(mut from) = previous {
            let current = self.last.as_ref().unwrap();
            let paired = from.cut.is_some()
                && current.cut.is_some()
                && from
                    .cover
                    .as_ref()
                    .zip(current.cover.as_ref())
                    .is_some_and(|(a, b)| a.key == b.key);
            let mut retained = vec![];
            let (mut from_scale, mut from_alpha) = (1., 1.);
            if let Some(mut previous) = self.flight.take() {
                previous
                    .progress
                    .advance(input_origin(now), 1., tokens::MOTION_DRILL);
                let p = previous.progress.value;
                from_scale = mix(entry_scale(from.route.detail), 1., p);
                from_alpha = p;
                retained = previous.retained;
                for page in &mut retained {
                    page.alpha *= 1. - p;
                }
                retained.push(Retiring {
                    image: if previous.paired {
                        previous.from.cut.unwrap_or(previous.from.full)
                    } else {
                        previous.from.full
                    },
                    centre: previous.from.rect.center(),
                    scale: mix(
                        previous.from_scale,
                        entry_scale(previous.from.route.detail),
                        p,
                    ),
                    alpha: previous.from_alpha * (1. - p),
                });
                if previous.paired
                    && paired
                    && let (Some(old), Some(current)) = (previous.from.cover, from.cover.as_mut())
                {
                    current.interrupt(old, p);
                }
            }
            let mut progress = Tween::default();
            progress.advance(now, 1., tokens::MOTION_DRILL);
            self.flight = Some(Flight {
                from,
                progress,
                from_scale,
                from_alpha,
                retained,
                paired,
                art: Default::default(),
            });
        }
    }
    pub(super) fn active(&self) -> bool {
        self.flight.is_some()
    }
    pub(super) fn draw(&self, r: &mut iced::Renderer, b: Rectangle) {
        let (Some(f), Some(to)) = (&self.flight, &self.last) else {
            return;
        };
        let p = f.progress.value;
        let incoming = entry_scale(to.route.detail);
        let outgoing = entry_scale(f.from.route.detail);
        r.with_layer(b, |r| {
            for (index, (page, scale, alpha)) in [
                (to, incoming + (1. - incoming) * p, p),
                (
                    &f.from,
                    mix(f.from_scale, outgoing, p),
                    f.from_alpha * (1. - p),
                ),
            ]
            .into_iter()
            .enumerate()
            {
                if index == 1 {
                    for layer in &f.retained {
                        layer.image.draw(
                            r,
                            b * around(layer.centre, layer.scale),
                            b,
                            layer.alpha * (1. - p),
                        );
                    }
                }
                let transform = around(page.rect.center(), scale);
                let image = if f.paired {
                    page.cut.as_ref().unwrap_or(&page.full)
                } else {
                    &page.full
                };
                image.draw(r, b * transform, b, alpha);
            }
            if f.paired
                && let (Some(start), Some(end)) = (&f.from.cover, &to.cover)
            {
                art::draw(r, start, end, p, b, &f.art);
            }
        });
    }
}
