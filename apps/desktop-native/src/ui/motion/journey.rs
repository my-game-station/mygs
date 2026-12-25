//! Shared parts crossing the Settings columns. Collect actual layout with
//! scroll translation, then paint inert proxies outside the child clips.
use super::{pose::Pose, *};
use crate::ui::composite::Capture as Recorded;
use iced::Animation;
use iced::advanced::widget::{Id, operation::Scrollable};
use std::{any::Any, collections::BTreeMap};

#[derive(Clone, Copy)]
pub struct Route {
    pub home: bool,
    pub category: Option<(usize, &'static str)>,
    pub focus: Option<u64>,
    pub enabled: bool,
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub enum Piece {
    Surface,
    Icon,
    Label,
    Description,
    Arrow,
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub enum Key {
    Fields,
    Help,
    Workspace,
    Selection,
    /// The rows of a category that is left, by its place.
    OldFields(usize),
    OldHelp,
    Card(&'static str, Piece),
    Title,
    Search,
}
type Category = (usize, &'static str);
use Key::*;
use Piece::*;
#[derive(Clone, Copy)]
pub struct Anchor {
    key: Key,
    ink: Color,
    focused: bool,
    border: Color,
}
pub fn part<'a, M: 'a>(key: Key, ink: Color, child: impl Into<Element<'a, M>>) -> Element<'a, M> {
    layer(
        child,
        Effect::Anchor(Anchor {
            key,
            ink,
            focused: false,
            border: Color::TRANSPARENT,
        }),
    )
}
pub fn card<'a, M: 'a>(
    name: &'static str,
    ink: Color,
    border: Color,
    focused: bool,
    child: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    layer(
        child,
        Effect::Anchor(Anchor {
            key: Card(name, Surface),
            ink,
            focused,
            border,
        }),
    )
}
#[derive(Clone)]
struct Capture {
    anchor: Anchor,
    pose: Pose,
    image: Option<Recorded>,
}
struct Request {
    key: Key,
    hide: Option<bool>,
    record: bool,
    hardware: bool,
}
impl Anchor {
    pub(super) fn collect(
        self,
        op: &mut dyn Operation,
        b: Rectangle,
        hidden: &mut bool,
        draw: impl FnOnce(&mut iced::Renderer, &iced::Theme, &renderer::Style),
    ) {
        let mut req = Request {
            key: self.key,
            hide: None,
            record: false,
            hardware: false,
        };
        op.custom(None, b, &mut req);
        if let Some(h) = req.hide {
            *hidden = h;
        }
        if !req.record {
            return;
        }
        let mut pose = Pose::new(b, self.ink);
        let image = if matches!(self.key, Card(_, Surface)) {
            pose.radius = tokens::RADIUS_CONTROL;
            None
        } else {
            let paint = |r: &mut iced::Renderer| {
                draw(
                    r,
                    &tokens::theme(),
                    &renderer::Style {
                        text_color: self.ink,
                    },
                )
            };
            Recorded::record_reusing(b, None, req.hardware, paint)
        };
        if self.key == Help {
            pose.bounds.width += tokens::SPACE_1;
        }
        op.custom(
            None,
            b,
            &mut Capture {
                anchor: self,
                pose,
                image,
            },
        );
    }
}
type Parts = BTreeMap<Key, Capture>;
#[derive(Default)]
struct Collect<'a> {
    parts: Parts,
    workspace: bool,
    hardware: bool,
    mask_shared: bool,
    only: Option<&'a BTreeMap<Key, PartFlight>>,
    record: bool,
    hide: Option<bool>,
    offset: Vector,
    pending: Vector,
}
impl Operation for Collect<'_> {
    fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn Operation)) {
        let old = self.offset;
        self.offset += std::mem::take(&mut self.pending);
        f(self);
        self.offset = old;
    }
    fn scrollable(
        &mut self,
        _: Option<&Id>,
        _: Rectangle,
        _: Rectangle,
        t: Vector,
        _: &mut dyn Scrollable,
    ) {
        self.pending = t;
    }
    fn custom(&mut self, _: Option<&Id>, _: Rectangle, v: &mut dyn Any) {
        if let Some(r) = v.downcast_mut::<Request>() {
            if self.workspace == (r.key == Workspace) {
                r.record = self.record;
                r.hardware = self.hardware;
            }
            if r.key != Workspace {
                r.hide = if self.mask_shared {
                    Some(matches!(r.key, Title | Search | Card(..)))
                } else {
                    self.hide.map(|hide| {
                        hide && self
                            .only
                            .as_ref()
                            .is_none_or(|keys| keys.contains_key(&r.key))
                    })
                };
            }
        }
        if let Some(part) = v.downcast_mut::<Capture>() {
            let mut c = part.clone();
            c.pose.bounds = c.pose.bounds - self.offset;
            self.parts.insert(c.anchor.key, c);
        }
    }
}

#[derive(Default)]
pub(super) struct Run {
    last: Option<Route>,
    parts: Parts,
    moving: BTreeMap<Key, PartFlight>,
    running: bool,
    captured: Option<(Option<Instant>, Rectangle)>,
}
#[derive(Clone)]
struct Paint {
    image: Option<Recorded>,
    clip: Option<Rectangle>,
    border: Color,
    border_from: Color,
}
struct PartFlight {
    from: Pose,
    to: Pose,
    pose: Pose,
    progress: f32,
    animation: Animation<bool>,
    paint: Paint,
}

impl PartFlight {
    fn new(
        start: Instant,
        from: Pose,
        to: Pose,
        duration: Duration,
        delay: Duration,
        paint: Paint,
    ) -> Self {
        let mut animation = Animation::new(false)
            .duration(duration)
            .easing(animation::EASING)
            .delay(delay);
        if from != to || paint.border_from != paint.border {
            animation.go_mut(true, start);
        }
        Self {
            from,
            to,
            pose: from,
            progress: 0.,
            animation,
            paint,
        }
    }

    fn sample(&mut self, now: Instant) -> bool {
        self.pose = self.animation.interpolate(self.from, self.to, now);
        self.progress = self.animation.interpolate(0., 1., now);
        self.animation.is_animating(now)
    }
}

fn mapped(part: Rectangle, a: Rectangle, b: Rectangle) -> Rectangle {
    Rectangle {
        x: b.x + (part.x - a.x) * b.width / a.width,
        y: b.y + (part.y - a.y) * b.height / a.height,
        ..part
    }
}
fn grow(parts: &mut Parts) {
    let focus = parts.iter().find_map(|(k, c)| match k {
        Card(name, Surface) if c.anchor.focused => Some((*name, c.pose.bounds.center())),
        _ => None,
    });
    if let Some((id, center)) = focus {
        for (k, c) in parts.iter_mut() {
            if matches!(k,Card(name,_) if *name==id) {
                let b = &mut c.pose.bounds;
                let scale = tokens::FOCUS_GROW;
                b.x = center.x + (b.x - center.x) * scale;
                b.y = center.y + (b.y - center.y) * scale;
                b.width *= scale;
                b.height *= scale;
            }
        }
    }
}
impl Run {
    pub(super) fn update(
        &mut self,
        now: Instant,
        route: Route,
        reduced: bool,
        hardware: bool,
        bounds: Rectangle,
        mut walk: impl FnMut(&mut dyn Operation),
    ) -> bool {
        let previous = self.last.replace(route);
        if reduced || !route.enabled {
            *self = Self::default();
            walk(&mut Collect {
                hide: Some(false),
                ..Default::default()
            });
            return false;
        }
        let home = previous.is_some_and(|old| old.home != route.home);
        let peer = previous
            .and_then(|old| old.category.zip(route.category))
            .filter(|(old, new)| old != new);
        let help = !route.home
            && previous.is_some_and(|old| old.focus != route.focus)
            && self.moving.keys().all(|k| matches!(k, Help | OldHelp));
        let changed = home || peer.is_some() || help;
        if changed {
            self.sample(input_origin(now));
        }
        let stamp = (input_timestamp(), bounds);
        if changed || (!self.running && self.captured != Some(stamp)) {
            self.captured = Some(stamp);
            let mut gather = Collect {
                record: true,
                hardware,
                hide: Some(false),
                ..Default::default()
            };
            // Capture the departing workspace with shared paint cut out.
            // The second traversal reaches the parent before its children
            // and restores their normal paint after taking the snapshot.
            gather.mask_shared = !route.home;
            walk(&mut gather);
            if !route.home {
                gather.workspace = true;
                gather.mask_shared = false;
                walk(&mut gather);
            }
            if route.home {
                grow(&mut gather.parts);
            }
            if home {
                self.plan(now, &gather.parts, route.home);
            } else if peer.is_some() || help {
                self.replace_column(now, &gather.parts, peer);
            }
            self.parts = gather.parts;
        }
        if !self.moving.is_empty() {
            self.sample(now);
            walk(&mut Collect {
                only: Some(&self.moving),
                hide: Some(self.running),
                ..Default::default()
            });
            if !self.running {
                self.moving.clear();
            }
        }
        self.running
    }

    fn sample(&mut self, now: Instant) {
        self.running = false;
        for part in self.moving.values_mut() {
            self.running |= part.sample(now);
        }
    }

    fn plan(&mut self, now: Instant, next: &Parts, home: bool) {
        let start = input_origin(now);
        let old = &self.parts;
        let mut planned = BTreeMap::new();
        for &k in old.keys().chain(next.keys()) {
            if planned.contains_key(&k)
                || k == Workspace && !home
                || home && matches!(k, Fields | Help)
            {
                continue;
            }
            let source = old.get(&k);
            let dest = next.get(&k);
            let template = dest.or(source).unwrap();
            let mut a = source.unwrap_or(template).pose;
            let mut b = dest.unwrap_or(template).pose;
            let mut duration = tokens::MOTION_DRILL;
            let mut delay = Duration::ZERO;
            if let Card(id, _) = k {
                let (Some(start), Some(end)) =
                    (old.get(&Card(id, Surface)), next.get(&Card(id, Surface)))
                else {
                    continue;
                };
                if source.is_none() {
                    a.opacity = 0.;
                    a.bounds = mapped(b.bounds, end.pose.bounds, start.pose.bounds);
                }
                if dest.is_none() {
                    b.opacity = 0.;
                    b.bounds = mapped(a.bounds, start.pose.bounds, end.pose.bounds);
                }
            } else if matches!(k, Fields | Help | Workspace) {
                if home {
                    b.bounds.x += tokens::SPACE_8 * crate::ui::ahead();
                    b.opacity = 0.;
                    duration = tokens::MOTION_DRILL.mul_f32(0.7);
                } else {
                    a.bounds.x += tokens::SPACE_8 * crate::ui::ahead();
                    a.opacity = 0.;
                    delay = tokens::MOTION_MICRO / 2;
                    duration -= delay;
                }
            } else if source.is_none() || dest.is_none() {
                continue;
            }
            if let Some(current) = self.moving.get(&k) {
                a = current.pose;
            } else if matches!(k, Fields | Help | Workspace)
                // Only a step in depth: rows that slide to the next category stay on the page.
                && !self.moving.keys().any(|k| matches!(k, OldFields(_)))
                && let Some(turned) = self.moving.get(if home { &Fields } else { &Workspace })
            {
                // The page and its columns are one thing in two parts: turned round on its
                // way, it goes on as faded and as far out as it was.
                let rest = turned.to.bounds.x
                    - if home {
                        0.
                    } else {
                        tokens::SPACE_8 * crate::ui::ahead()
                    };
                a.opacity = turned.pose.opacity;
                a.bounds.x = template.pose.bounds.x + (turned.pose.bounds.x - rest);
            }
            if a.bounds.height > 0. && b.bounds.height > 0. {
                if matches!(k, Card(_, Icon | Label | Arrow | Description)) {
                    let width = b.bounds.width * a.bounds.height / b.bounds.height;
                    if crate::ui::rtl() {
                        a.bounds.x += a.bounds.width - width;
                    }
                    a.bounds.width = width;
                } else if matches!(k, Title | Search) && b.bounds.width > 0. {
                    let scale = (a.bounds.area() / b.bounds.area()).sqrt();
                    a.bounds.width = b.bounds.width * scale;
                    a.bounds.height = b.bounds.height * scale;
                }
            }
            planned.insert(
                k,
                PartFlight::new(
                    start,
                    a,
                    b,
                    duration,
                    delay,
                    Paint {
                        image: template.image.clone(),
                        clip: None,
                        border: template.anchor.border,
                        border_from: source.unwrap_or(template).anchor.border,
                    },
                ),
            );
        }
        self.moving = planned;
    }

    fn replace_column(&mut self, now: Instant, next: &Parts, peer: Option<(Category, Category)>) {
        let old = &self.parts;
        let mut layers = BTreeMap::new();
        let micro = tokens::MOTION_MICRO;
        let slide = tokens::MOTION_PEER;
        let mut add = |key, from, to: Pose, timing, image, clip| {
            layers.insert(
                key,
                PartFlight::new(
                    input_origin(now),
                    from,
                    to,
                    timing,
                    Duration::ZERO,
                    Paint {
                        image,
                        clip,
                        border: Color::TRANSPARENT,
                        border_from: Color::TRANSPARENT,
                    },
                ),
            );
        };
        if let (Some(a), Some(b)) = (old.get(&Help), next.get(&Help)) {
            let current = self.moving.get(&Help).map_or(a.pose, |l| l.pose);
            add(
                OldHelp,
                current,
                Pose {
                    opacity: 0.,
                    ..current
                },
                micro,
                a.image.clone(),
                None,
            );
            add(
                Help,
                Pose {
                    opacity: 0.,
                    ..b.pose
                },
                b.pose,
                micro,
                b.image.clone(),
                None,
            );
        }
        if let Some(((i, from), (j, to))) = peer {
            if let (Some(a), Some(b)) = (old.get(&Fields), next.get(&Fields)) {
                let width = a.pose.bounds.width * crate::ui::ahead();
                let shift = if i < j { width } else { -width };
                let leaving = self.moving.get(&Fields).map_or(a.pose, |l| l.pose);
                // Side by side all the way, also when the one before is asked back half way.
                let mut start = b.pose;
                start.bounds.x = leaving.bounds.x + shift;
                let mut end = leaving;
                end.bounds.x = b.pose.bounds.x - shift;
                let clip = Some(a.pose.bounds);
                for (key, old) in &self.moving {
                    // The next one starts where this one is: they would lie on each other.
                    let covered = (old.pose.bounds.x - start.bounds.x).abs() < 1.;
                    if matches!(key, OldFields(at) if *at != j) && !covered {
                        let mut to = old.pose;
                        to.bounds.x += end.bounds.x - leaving.bounds.x;
                        add(*key, old.pose, to, slide, old.paint.image.clone(), clip);
                    }
                }
                add(OldFields(i), leaving, end, slide, a.image.clone(), clip);
                add(
                    Fields,
                    start,
                    b.pose,
                    slide,
                    b.image.clone(),
                    Some(b.pose.bounds),
                );
            }
            if let (Some(a), Some(b)) =
                (old.get(&Card(from, Surface)), next.get(&Card(to, Surface)))
            {
                let initial = self.moving.get(&Selection).map_or(a.pose, |l| l.pose);
                add(Selection, initial, b.pose, slide, None, None);
                for name in [from, to] {
                    for piece in [Surface, Icon, Label] {
                        let k = Card(name, piece);
                        if let (Some(before), Some(after)) = (old.get(&k), next.get(&k)) {
                            let mut a = before.pose;
                            let mut b = after.pose;
                            // The moving selection supplies both backgrounds.
                            if piece == Surface {
                                a.ink = Color::TRANSPARENT;
                                b.ink = Color::TRANSPARENT;
                            }
                            add(k, a, b, micro, after.image.clone(), None);
                        }
                    }
                }
            }
        }
        self.moving = layers;
    }
    pub(super) fn draw(&self, r: &mut iced::Renderer, viewport: &Rectangle) {
        for (k, layer) in &self.moving {
            let pose = layer.pose;
            let b = pose.bounds;
            let paint = &layer.paint;
            if pose.opacity <= 0. {
                continue;
            }
            let clip = match paint.clip {
                Some(area) => {
                    let Some(c) = area.intersection(viewport) else {
                        continue;
                    };
                    c
                }
                None => *viewport,
            };
            r.with_layer(clip, |r| {
                if matches!(k, Card(_, Surface) | Selection) {
                    let t = layer.progress;
                    let edge = tokens::mix(paint.border, paint.border_from, t);
                    let width = tokens::LINE
                        * (if paint.border.a > 0. { t } else { 0. }
                            + if paint.border_from.a > 0. { 1. - t } else { 0. });
                    r.fill_quad(
                        renderer::Quad {
                            bounds: b,
                            border: Border {
                                radius: pose.radius.into(),
                                color: edge,
                                width,
                            },
                            ..Default::default()
                        },
                        pose.ink,
                    );
                } else if let Some(handle) = &paint.image {
                    let mut dest = b;
                    if matches!(k, Help | OldHelp) {
                        dest.width -= tokens::SPACE_1;
                    }
                    handle.draw(r, dest, clip, pose.opacity);
                }
            });
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn captured(key: Key, bounds: Rectangle) -> Capture {
        Capture {
            anchor: Anchor {
                key,
                ink: Color::WHITE,
                focused: false,
                border: Color::TRANSPARENT,
            },
            pose: Pose::new(bounds, Color::WHITE),
            image: None,
        }
    }
    /// Turned round on the way in, the page leaves as faded as its rows were, and comes back so.
    #[test]
    fn a_page_asked_back_half_way_goes_on_as_faded_as_it_was() {
        let at = |x| Rectangle::new(iced::Point::new(x, 100.), Size::new(300., 80.));
        let list = Parts::from([(Title, captured(Title, at(0.)))]);
        let page = Parts::from([Title, Fields, Workspace].map(|k| (k, captured(k, at(160.)))));
        let mut run = Run {
            parts: list.clone(),
            ..Default::default()
        };
        let start = Instant::now();
        run.plan(start, &page, false);
        run.parts = page.clone();
        let half = start + tokens::MOTION_DRILL / 2;
        run.sample(half);
        let rows = run.moving[&Fields].pose;
        assert!(rows.opacity > 0.1 && rows.opacity < 0.99);
        run.plan(half, &list, true);
        run.parts = list;
        run.sample(half);
        let left = run.moving[&Workspace].pose;
        assert_eq!((left.opacity, left.bounds.x), (rows.opacity, rows.bounds.x));
        let later = half + tokens::MOTION_MICRO / 2;
        run.sample(later);
        let left = run.moving[&Workspace].pose;
        run.plan(later, &page, false);
        run.sample(later);
        let rows = run.moving[&Fields].pose;
        assert_eq!((left.opacity, left.bounds.x), (rows.opacity, rows.bounds.x));
    }
    /// Back while the rows of the next category still slide: the page leaves from its place.
    #[test]
    fn back_during_a_change_of_category_does_not_throw_the_page_sideways() {
        let at = |x| Rectangle::new(iced::Point::new(x, 100.), Size::new(300., 80.));
        let page = Parts::from([Fields, Workspace].map(|k| (k, captured(k, at(160.)))));
        let mut run = Run {
            parts: page.clone(),
            ..Default::default()
        };
        let start = Instant::now();
        run.replace_column(start, &page, Some(((0, "A"), (1, "B"))));
        let soon = start + tokens::MOTION_PEER / 4;
        run.sample(soon);
        assert!(run.moving[&Fields].pose.bounds.x > 200.);
        run.plan(soon, &Parts::default(), true);
        run.sample(soon);
        let left = run.moving[&Workspace].pose;
        assert_eq!((left.opacity, left.bounds.x), (1., 160.));
    }
    /// The first category, the third, then the second, faster than they slide.
    #[test]
    fn no_two_categories_lie_on_each_other() {
        let at = |x| Rectangle::new(iced::Point::new(x, 100.), Size::new(300., 80.));
        let page = Parts::from([(Fields, captured(Fields, at(160.)))]);
        let mut run = Run {
            parts: page.clone(),
            ..Default::default()
        };
        let start = Instant::now();
        run.replace_column(start, &page, Some(((0, "A"), (2, "C"))));
        let soon = start + tokens::MOTION_PEER / 4;
        run.sample(soon);
        run.replace_column(soon, &page, Some(((2, "C"), (1, "B"))));
        run.sample(soon);
        let mut at: Vec<_> = run.moving.values().map(|part| part.pose.bounds.x).collect();
        at.sort_by(f32::total_cmp);
        assert_eq!(at.len(), 2);
        assert!((at[1] - at[0] - 300.).abs() < 1., "{at:?}");
    }
    #[test]
    fn card_parts_use_independent_axes_and_keep_relative_offsets_on_back() {
        let mut run = Run::default();
        let card = Card("Appearance", Surface);
        let arrow = Card("Appearance", Arrow);
        let label = Card("Appearance", Label);
        let item = |x, y, width, height| Rectangle {
            x,
            y,
            width,
            height,
        };
        let home = Parts::from([
            (card, captured(card, item(20., 50., 800., 80.))),
            (arrow, captured(arrow, item(780., 70., 20., 20.))),
            (label, captured(label, item(100., 70., 120., 24.))),
        ]);
        let rail = Parts::from([
            (card, captured(card, item(10., 100., 200., 50.))),
            (label, captured(label, item(40., 110., 80., 20.))),
        ]);
        run.parts = home.clone();
        let t = Instant::now();
        run.plan(t, &rail, false);
        run.parts = rail;
        let sample = Run::sample;
        sample(&mut run, t);
        assert_eq!(run.moving.get(&label).unwrap().pose.bounds.width, 96.);
        assert_eq!(run.moving[&arrow].to.bounds, item(200., 112.5, 20., 20.));
        assert_eq!(run.moving[&arrow].to.opacity, 0.);
        let halfway = t + tokens::MOTION_DRILL / 2;
        sample(&mut run, halfway);
        let prior = run.moving.get(&arrow).unwrap().pose;
        assert!(prior.opacity > 0. && prior.opacity < 1.);
        run.sample(halfway);
        run.plan(halfway, &home, true);
        sample(&mut run, halfway);
        assert_eq!(run.moving.get(&arrow).unwrap().pose, prior);
        sample(&mut run, halfway + tokens::MOTION_DRILL);
        assert_eq!(run.moving.get(&arrow).unwrap().pose, home[&arrow].pose);
    }
}

#[test]
fn categories_move_both_clipped_columns_and_crossfade_help_independently() {
    fn column(name: &'static str, at: f32) -> Parts {
        [Card(name, Surface), Fields, Help]
            .into_iter()
            .map(|k| {
                let bounds = Rectangle {
                    x: 100.,
                    y: if k == Fields { 0. } else { at },
                    width: 300.,
                    height: 80.,
                };
                (
                    k,
                    Capture {
                        anchor: Anchor {
                            key: k,
                            ink: Color::WHITE,
                            focused: false,
                            border: Color::TRANSPARENT,
                        },
                        pose: Pose::new(bounds, Color::WHITE),
                        image: None,
                    },
                )
            })
            .collect()
    }
    let mut run = Run {
        parts: column("A", 50.),
        ..Default::default()
    };
    let start = Instant::now();
    run.replace_column(start, &column("B", 100.), Some(((0, "A"), (1, "B"))));
    run.sample(start);
    assert_eq!(run.moving.get(&Fields).unwrap().pose.bounds.x, 400.);
    assert_eq!(run.moving.get(&OldFields(0)).unwrap().pose.bounds.x, 100.);
    assert_eq!(run.moving.get(&Selection).unwrap().pose.bounds.y, 50.);
    assert_eq!(
        run.moving[&OldFields(0)].paint.clip,
        Some(run.parts[&Fields].pose.bounds)
    );
    run.sample(start + tokens::MOTION_MICRO);
    assert_eq!(run.moving.get(&Help).unwrap().pose.opacity, 1.);
    assert_eq!(run.moving.get(&OldHelp).unwrap().pose.opacity, 0.);
    assert!(run.running);
    run.sample(start + tokens::MOTION_PEER);
    assert_eq!(run.moving.get(&OldFields(0)).unwrap().pose.bounds.x, -200.);
    assert_eq!(run.moving.get(&Selection).unwrap().pose.bounds.y, 100.);
    assert!(!run.running);
}
