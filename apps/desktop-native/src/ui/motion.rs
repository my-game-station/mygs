//! RedrawRequested supplies the clock, including in the headless renderer.
//! Only the search field's CSS width transition reflows its toolbar.
pub mod depth;
pub mod journey;
pub mod pages;
pub mod pose;
mod sharp;

use crate::i18n::tr;
use crate::tokens;
use iced::advanced::{
    Clipboard, Layout, Renderer as _, Shell, Widget, layout, mouse, overlay, renderer,
    widget::{Operation, Tree, tree},
};
use iced::time::{Duration, Instant};
use iced::{Border, Color, Element, Event, Length, Rectangle, Size, Transformation, Vector};
use std::cell::Cell;

thread_local! { static WINDOW: Cell<bool> = const { Cell::new(false) }; }
thread_local! { static SHEET: Cell<bool> = const { Cell::new(false) }; }
/// Whether what is being drawn lies on a panel or a window, whose ground is the one of a row.
pub(super) fn on_sheet() -> bool {
    SHEET.get() || in_window()
}

/// Whether what is being drawn lies in a window over the page, where only the button that is
/// focused or pointed at is filled.
pub(super) fn in_window() -> bool {
    WINDOW.get()
}

// Whether a page slides or flies in this frame, told by `Page` and `Depth` to the `Frost` around.
thread_local! { static FLYING: Cell<bool> = const { Cell::new(false) }; }

thread_local! { static POINTING: Cell<bool> = const { Cell::new(false) }; }
/// Whether the view that is being built is for the mouse, which shows no focus.
pub(crate) fn pointing(value: bool) {
    POINTING.set(value);
}
pub(super) fn is_pointing() -> bool {
    POINTING.get()
}

thread_local! {static REDUCED:Cell<bool>=const { Cell::new(false) };}
pub fn reduced(value: bool) {
    REDUCED.set(value);
}
pub fn is_reduced() -> bool {
    REDUCED.get()
}

thread_local! { static INPUT_AT: Cell<Option<Instant>> = const { Cell::new(None) }; }

pub(crate) fn input_time(at: Option<Instant>) {
    INPUT_AT.set(at);
}

pub(super) fn input_timestamp() -> Option<Instant> {
    INPUT_AT.get()
}

fn input_origin(now: Instant) -> Instant {
    INPUT_AT
        .get()
        .filter(|at| *at <= now && now.duration_since(*at) <= Duration::from_millis(50))
        .unwrap_or(now)
}

/// A CSS box shadow's alpha `d` px outside the box, sampling the Gaussian falloff at the
/// centre of a 1 px band (sigma = blur / 2).
fn band(d: f32, spread: f32, blur: f32) -> f32 {
    let z = (d - 0.5 - spread) / (blur * 0.5);
    0.5 * (1. - (0.7978846 * (z + 0.044715 * z.powi(3))).tanh())
}

/// The style that the window gives its page, for one that is drawn on its own.
fn page_ink() -> renderer::Style {
    renderer::Style {
        text_color: tokens::DARK.fg,
    }
}

mod animation;
pub(crate) mod frame_log;
pub use animation::Tween;
#[cfg(test)]
pub use animation::ease;
/// Boxes of a layout, in reading order.
pub type Places = std::cell::RefCell<Vec<Rectangle>>;

#[derive(Clone, Copy)]
pub enum Effect<'a> {
    Baseline(f32),
    ReorderY(f32),
    PulseFill(Color, f32),
    /// One step of a launch: it fills from its start side when it is reached (`lit`).
    Step {
        ground: Color,
        ink: Color,
    },
    /// A running game's cover: a ring and an outer glow that breathe like a recording light.
    Recording(Color, f32),
    LaunchIcon(Color),
    ChoicePage(Option<(&'a str, &'a super::choice::Anchor)>),
    PlaceChoice(super::choice::At<'a>, usize),
    /// Notes where the children of what is inside stand, for the pad's focus.
    Places(&'a Places),
    /// The scroll area inside keeps the control named in `follow` in sight.
    Follow,
    /// The entry of a list with this identity (`entry`).
    Entry(u64),
    SnapIcon,
    Hint(&'static str),
    SourceMark(&'static str),
    SearchWidth(f32),
    Category,
    Journey(journey::Route),
    Anchor(journey::Anchor),
    Plate(depth::Slot<'a>),
    Depth(Option<depth::Route>),
    Control,
    /// Control with corners of its own; true when its ground is the accent.
    Shaped(f32, bool),
    /// A number circle of the join pick: Control's grow, glow and tint, round, grown more.
    /// True: it is picked, and its ground the accent.
    Circle(bool),
    Row,
    Card,
    Tile,
    GridFocus,
    Nav,
    Chrome,
    /// The knob of the setting with this identity.
    Switch(u64),
    Indicator(usize),
    Page(pages::Route),
    /// The page under a panel: blurred once and dimmed. The number stands for what the page shows
    /// that can change under the panel; true keeps what is marked `Sharp`.
    Frost(u64, bool),
    /// Stays sharp over that page while it is lit: a cover, a title.
    Sharp,
    /// A panel: its rows have no ground of their own.
    Sheet,
    Drill(i32),
    Banner(f32),
    Inert,
    Dialog,
    Scrim,
    /// The ground under Settings, darker than elsewhere.
    Calm,
    Artwork,
    Portrait,
    Progress {
        fill: f32,
        ink: Color,
        radius: f32,
        glide: Option<Duration>,
        /// Nobody knows how far it is: a piece runs along the track again and again.
        runs: bool,
    },
    Spinner {
        turn: f32,
        ink: Color,
    },
}

#[derive(Default)]
struct State {
    surface: super::composite::Surface,
    /// What stays sharp over the frost, and the bounds and the page it was recorded for. None
    /// while the page flies in: there is nothing to blur yet.
    kept: Option<((Rectangle, u64), Vec<sharp::Kept>)>,
    focus: Tween,
    hover: Tween,
    press: Tween,
    down: bool,
    pages: Option<Box<pages::Run>>,
    depth: Option<Box<depth::Run>>,
    journey: Option<Box<journey::Run>>,
    suppressed: bool,
    indicator: Option<(Tween, Tween)>,
    cycle: Option<iced::Animation<bool>>,
    position: Tween,
    width: Tween,
    section: Option<i32>,
    direction: f32,
    epoch: Option<Instant>,
    phase: f32,
    unfocused: bool,
    /// The key of the followed control, whether focus was drawn, and where it stood.
    followed: Option<(String, bool, super::scroll::Seen)>,
    whose: u64,
}
struct Motion<'a, M> {
    content: Element<'a, M>,
    effect: Effect<'a>,
    lit: bool,
    enabled: bool,
    hover: Color,
    reduced: bool,
    /// How far the pointer and the focus are on a button that draws them itself.
    hover_fraction: Option<std::rc::Rc<Cell<(f32, f32)>>>,
    /// The colour a tab shares with its icon, at rest and when it is active.
    ink: Option<(std::rc::Rc<Cell<Color>>, [Color; 2], bool)>,
    dismiss: Option<Box<dyn Fn() -> M + 'a>>,
    follow: Option<(String, bool)>,
}

impl<M> Motion<'_, M> {
    /// The kind of motion in this place, and the entry or the setting it is of now.
    fn whose(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        std::mem::discriminant(&self.effect).hash(&mut hash);
        if let Effect::Entry(whose) | Effect::Switch(whose) = self.effect {
            whose.hash(&mut hash);
        }
        hash.finish()
    }
    /// On its way out, or not there: it answers nothing.
    fn deaf(&self) -> bool {
        matches!(self.effect, Effect::Inert)
            || !self.lit
                && matches!(
                    self.effect,
                    Effect::Dialog | Effect::Scrim | Effect::Banner(_)
                )
    }
}

mod wrappers;
pub use wrappers::*;
impl<M> Widget<M, iced::Theme, iced::Renderer> for Motion<'_, M> {
    fn size(&self) -> Size<Length> {
        if let Effect::SearchWidth(width) = self.effect {
            return Size::new(Length::Fixed(width), Length::Fixed(tokens::TOOL_SIZE));
        }
        self.content.as_widget().size()
    }
    fn size_hint(&self) -> Size<Length> {
        if matches!(self.effect, Effect::SearchWidth(_)) {
            return self.size();
        }
        self.content.as_widget().size_hint()
    }
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }
    fn state(&self) -> tree::State {
        let enter = matches!(
            self.effect,
            Effect::Banner(_) | Effect::Dialog | Effect::Scrim
        );
        tree::State::new(State {
            width: Tween::at(match self.effect {
                Effect::SearchWidth(width) => width,
                Effect::Progress { fill, .. } => fill,
                _ => 0.,
            }),
            focus: Tween::at(f32::from(self.lit && !enter)),
            position: Tween::at(f32::from(
                matches!(self.effect, Effect::Frost(..))
                    || self.ink.as_ref().is_some_and(|(_, _, a)| *a),
            )),
            whose: self.whose(),
            ..State::default()
        })
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&self, tree: &mut Tree) {
        // Another took this place: a press that began on the one before is over, a knob is where
        // it belongs, and what always is at its end (a wrapper) hands no focus on.
        if tree.state.downcast_ref::<State>().whose != self.whose() {
            tree.state = self.state();
            tree.children = self.children();
        }
        tree.children[0].diff(&self.content)
    }
    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let mut limits = *limits;
        if let Effect::SearchWidth(target) = self.effect {
            let track = &mut tree.state.downcast_mut::<State>().width;
            if self.reduced || track.value == 0. {
                *track = Tween::at(target);
            }
            limits = limits.width(track.value);
        }
        let target = if let Effect::PlaceChoice(at, count) = self.effect {
            let bounds = at.bounds(limits.max(), count);
            limits = limits.width(bounds.width).height(bounds.height);
            Some(bounds.position())
        } else {
            None
        };
        let node = self
            .content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, &limits);
        if let Effect::ChoicePage(Some((key, anchor))) = self.effect {
            super::choice::reveal(
                &mut self.content,
                &mut tree.children[0],
                Layout::new(&node),
                renderer,
                key,
                anchor,
            );
        }
        if let Effect::Places(places) = self.effect {
            *places.borrow_mut() = node.children().iter().map(|n| n.bounds()).collect();
        }
        if matches!(self.effect, Effect::Follow) {
            let followed = &mut tree.state.downcast_mut::<State>().followed;
            let known = followed.take();
            *followed = self.follow.as_ref().and_then(|(key, lit)| {
                let known = known.filter(|(old, ..)| old == key);
                let content = node.children().first().map_or(0., |n| n.size().height);
                // When focus moves or shows again; between that the wheel may take the list
                // away, and what grows or shrinks around a control in view must not.
                let was = match known {
                    Some((_, was, seen)) if was || !lit => {
                        if (seen.pane, seen.content) == (node.size().height, content) {
                            return Some((key.clone(), *lit, seen));
                        }
                        Some(seen)
                    }
                    _ => None,
                };
                let (tree, layout) = (&mut tree.children[0], Layout::new(&node));
                let content = &mut self.content;
                let found = super::scroll::reveal(content, tree, layout, renderer, key, None, was)?;
                Some((key.clone(), *lit, found.1))
            });
        }
        if let Some(position) = target {
            node.move_to(position)
        } else {
            node
        }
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
        let s = tree.state.downcast_mut::<State>();
        if self.deaf()
            && !matches!(
                event,
                Event::Window(iced::window::Event::RedrawRequested(_))
            )
        {
            return;
        }
        if matches!(self.effect, Effect::Scrim)
            && matches!(event, Event::Mouse(_) | Event::Touch(_))
        {
            let inside = layout
                .children()
                .next()
                .is_some_and(|c| cursor.is_over(c.bounds()));
            let outside = cursor.is_over(layout.bounds()) && !inside;
            match event {
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => s.down = outside,
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                    if s.down
                        && outside
                        && let Some(dismiss) = &self.dismiss
                    {
                        shell.publish(dismiss());
                    }
                    s.down = false;
                }
                _ => {}
            }
            // A drag that began on the card ends wherever the pointer is let go.
            let ends = matches!(
                event,
                Event::Mouse(mouse::Event::ButtonReleased(_))
                    | Event::Touch(
                        iced::touch::Event::FingerLifted { .. }
                            | iced::touch::Event::FingerLost { .. }
                    )
            );
            if inside || ends {
                self.content.as_widget_mut().update(
                    &mut tree.children[0],
                    event,
                    layout,
                    cursor,
                    renderer,
                    clipboard,
                    shell,
                    viewport,
                );
            }
            if cursor.is_over(layout.bounds()) {
                shell.capture_event();
            }
            return;
        }
        let over = self.enabled && cursor.is_over(layout.bounds());
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => s.down = over,
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => s.down = false,
            Event::Window(iced::window::Event::Unfocused) => {
                s.down = false;
                s.unfocused = true;
            }
            Event::Window(iced::window::Event::Focused) => {
                s.unfocused = false;
                if matches!(self.effect, Effect::Recording(..)) {
                    shell.request_redraw();
                }
            }
            Event::Window(iced::window::Event::RedrawRequested(now)) => {
                if matches!(self.effect, Effect::Frost(..)) {
                    FLYING.set(false);
                }
                let micro = if self.reduced {
                    Duration::ZERO
                } else {
                    tokens::MOTION_MICRO
                };
                let peer = if self.reduced {
                    Duration::ZERO
                } else {
                    tokens::MOTION_PEER
                };
                let mut duration = micro;
                match self.effect {
                    Effect::SearchWidth(target) => {
                        let old = s.width.value;
                        if s.width.advance(*now, target, peer) {
                            shell.request_redraw();
                        }
                        if old != s.width.value {
                            shell.invalidate_layout();
                        }
                    }
                    Effect::Progress { fill, glide, .. } => {
                        let duration = if self.reduced {
                            Duration::ZERO
                        } else {
                            glide.unwrap_or(peer)
                        };
                        if s.width.sample(*now, fill, duration, glide.is_some()) {
                            shell.request_redraw()
                        }
                    }
                    Effect::Indicator(i) => {
                        if let Some(tab) = layout.children().nth(i) {
                            let r = tab.bounds();
                            let x = r.x - layout.bounds().x;
                            let (left, width) = s
                                .indicator
                                .get_or_insert_with(|| (Tween::at(x), Tween::at(r.width)));
                            if left.advance(*now, x, peer) | width.advance(*now, r.width, peer) {
                                shell.request_redraw();
                            }
                        }
                    }
                    Effect::Page(route) => {
                        duration = peer;
                        let pages = s.pages.get_or_insert_with(Default::default);
                        if let Some(old) = s.section.replace(route.section)
                            && old != route.section
                        {
                            let way = (route.section - old).signum();
                            let way = route.intent.unwrap_or(way) as f32 * super::ahead();
                            s.focus.advance(input_origin(*now), 1., peer);
                            s.direction = pages.leave(route.section, s.focus.value, way);
                            s.focus = Tween::default();
                        }
                    }
                    Effect::Drill(index) => {
                        duration = if self.reduced {
                            Duration::ZERO
                        } else {
                            tokens::MOTION_DRILL
                        };
                        if let Some(old) = s.section.replace(index)
                            && old != index
                        {
                            // Turned round on its way, it goes on from where it is.
                            s.direction = if s.focus.active {
                                s.focus.advance(input_origin(*now), 1., duration);
                                (1. - s.focus.value) * s.direction
                            } else {
                                (index - old).signum() as f32 * super::ahead()
                            };
                            s.focus = Tween::default();
                        }
                    }
                    Effect::Step { .. } if !self.reduced => duration = tokens::MOTION_DRILL,
                    Effect::Step { .. } => duration = Duration::ZERO,
                    // With reduced motion a window and what is behind it still fade.
                    Effect::Dialog | Effect::Scrim => duration = tokens::MOTION_MICRO,
                    // With the panel that it is under.
                    Effect::Frost(..) if !self.reduced => duration = tokens::MOTION_DRILL,
                    Effect::Frost(..) => duration = tokens::MOTION_MICRO,
                    Effect::Banner(_) => {
                        duration = tokens::MOTION_PEER;
                        let y = layout.bounds().y;
                        if s.epoch.is_none() {
                            s.epoch = Some(*now);
                            s.position = Tween::at(y);
                        }
                        if s.position.advance(*now, y, peer) {
                            shell.request_redraw()
                        }
                    }
                    Effect::Nav => {
                        if let Some((_, _, active)) = &self.ink
                            && s.position.advance(
                                *now,
                                f32::from(*active || over || self.lit),
                                micro,
                            )
                        {
                            shell.request_redraw()
                        }
                    }
                    _ => {}
                }
                if !self.reduced
                    && matches!(
                        self.effect,
                        Effect::Progress { runs: true, .. }
                            | Effect::Spinner { .. }
                            | Effect::LaunchIcon(_)
                            | Effect::PulseFill(..)
                            | Effect::Recording(..)
                    )
                    // A game can run for hours: the ring only breathes while it can be seen.
                    && !(matches!(self.effect, Effect::Recording(..))
                        && (s.unfocused || !layout.bounds().intersects(viewport)))
                {
                    let cycle = s.cycle.get_or_insert_with(|| {
                        iced::Animation::new(false)
                            .duration(tokens::MOTION_DRILL * 5)
                            .easing(iced::animation::Easing::Linear)
                            .repeat_forever()
                            .go(true, *now)
                    });
                    s.phase = cycle.interpolate(0., 1., *now);
                    if cycle.is_animating(*now) {
                        shell.request_redraw();
                    }
                } else {
                    s.cycle = None;
                }
                let goal = f32::from(self.lit);
                let moving = if matches!(self.effect, Effect::Dialog | Effect::Scrim) {
                    // Two composited fades multiply. A cubic keeps the first
                    // visible step of the combined fade below a jump.
                    s.focus.advance_with(
                        *now,
                        goal,
                        duration,
                        iced::animation::Easing::EaseOutCubic,
                    )
                } else {
                    s.focus.advance(*now, goal, duration)
                };
                let hovering = s.hover.advance(*now, f32::from(over), micro);
                let pressing = s.press.advance(*now, f32::from(over && s.down), micro);
                let role = match self.effect {
                    Effect::Page(_) if moving => Some("section slide"),
                    Effect::Dialog if moving => Some("dialog"),
                    Effect::Tile if moving => Some("grid focus"),
                    Effect::Row if moving => Some("list focus"),
                    Effect::Control
                    | Effect::Shaped(..)
                    | Effect::Circle(_)
                    | Effect::Switch(_)
                        if moving || pressing =>
                    {
                        Some("control")
                    }
                    Effect::Banner(_) if moving || s.position.active => Some("banner"),
                    Effect::SearchWidth(_) if s.width.active => Some("search"),
                    Effect::Spinner { .. } | Effect::PulseFill(..) if s.cycle.is_some() => {
                        Some("loading")
                    }
                    Effect::LaunchIcon(_) if s.cycle.is_some() => Some("launch"),
                    _ => None,
                };
                if let Some(role) = role {
                    frame_log::frame(role, *now, INPUT_AT.get());
                }
                if moving && matches!(self.effect, Effect::Page(_)) {
                    FLYING.set(true);
                }
                if moving || hovering || pressing {
                    shell.request_redraw()
                }
            }
            _ => {}
        }
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
        if let (Effect::Page(route), Event::Window(iced::window::Event::RedrawRequested(_))) =
            (self.effect, event)
            && let Some(pages) = s.pages.as_mut()
        {
            if self.reduced {
                **pages = pages::Run::default();
            } else {
                let b = layout.bounds();
                pages.remember(
                    route.section,
                    b,
                    s.focus.value,
                    s.direction,
                    super::composite::hardware(renderer),
                    |r| {
                        self.content.as_widget().draw(
                            &tree.children[0],
                            r,
                            &tokens::theme(),
                            &page_ink(),
                            layout,
                            cursor,
                            &b,
                        )
                    },
                );
            }
        }
        if let (
            Effect::Frost(page, keep),
            Event::Window(iced::window::Event::RedrawRequested(now)),
        ) = (self.effect, event)
        {
            let of = (layout.bounds(), page);
            if !self.lit {
                if s.focus.value <= 0. {
                    s.kept = None;
                    s.position = Tween::at(1.);
                }
            } else if s.kept.as_ref().is_none_or(|(old, _)| *old != of) {
                s.surface.clear();
                s.kept = None;
                if FLYING.get() {
                    // The blur comes once the page has landed.
                    s.position = Tween::default();
                } else {
                    let mut gather = sharp::Gather::default();
                    gather.hardware = super::composite::hardware(renderer);
                    if keep {
                        self.content.as_widget_mut().operate(
                            &mut tree.children[0],
                            layout,
                            renderer,
                            &mut gather,
                        );
                    }
                    s.kept = Some((of, gather.found));
                }
            }
            if s.kept.is_some() && s.position.advance(*now, 1., tokens::MOTION_MICRO) {
                shell.request_redraw();
            }
        }
        if let (Effect::Depth(route), Event::Window(iced::window::Event::RedrawRequested(now))) =
            (self.effect, event)
        {
            if let Some(route) = route.filter(|_| !self.reduced) {
                let run = s.depth.get_or_insert_with(Default::default);
                run.update(
                    *now,
                    route,
                    &mut self.content,
                    &mut tree.children[0],
                    layout,
                    renderer,
                );
                if run.active() {
                    FLYING.set(true);
                    frame_log::frame("cover flight", *now, INPUT_AT.get());
                    shell.request_redraw();
                }
            } else {
                s.depth = None;
            }
        }
        if let (Effect::Journey(route), Event::Window(iced::window::Event::RedrawRequested(now))) =
            (self.effect, event)
        {
            let run = s.journey.get_or_insert_with(Default::default);
            if run.update(
                *now,
                route,
                self.reduced,
                super::composite::hardware(renderer),
                layout.bounds(),
                |op| {
                    self.content.as_widget_mut().operate(
                        &mut tree.children[0],
                        layout,
                        renderer,
                        op,
                    )
                },
            ) {
                frame_log::frame(tr("Settings"), *now, INPUT_AT.get());
                shell.request_redraw()
            }
        }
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
        use Effect::*;
        let s = tree.state.downcast_ref::<State>();
        if let Plate(slot) = self.effect
            && !matches!(
                slot,
                depth::Slot::Body { .. } | depth::Slot::Decorations | depth::Slot::Play
            )
            && (s.suppressed != matches!(slot, depth::Slot::Bare))
        {
            return;
        }
        if let Depth(_) = self.effect
            && let Some(run) = &s.depth
            && run.active()
        {
            run.draw(renderer, layout.bounds());
            return;
        }
        if matches!(self.effect, Anchor(_)) && s.suppressed {
            return;
        }
        if matches!(
            self.effect,
            Journey(_) | Anchor(_) | Plate(_) | Depth(_) | Sheet
        ) {
            let outer = SHEET.replace(SHEET.get() || matches!(self.effect, Sheet));
            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                layout,
                cursor,
                viewport,
            );
            SHEET.set(outer);
            if let Journey(_) = self.effect
                && let Some(run) = &s.journey
                && let Some(clip) = layout.bounds().intersection(viewport)
            {
                run.draw(renderer, &clip);
            }
            return;
        }
        let b = layout.bounds();
        // The copy under a panel shows where focus goes, not a frame of its way there.
        let (t, over) = if sharp::copying() {
            (f32::from(self.lit), 0.)
        } else {
            (s.focus.value, s.hover.value)
        };
        let u = 1. - t;
        let mut scale = 1.;
        let mut origin = b.center();
        let mut delta = Vector::ZERO;
        let mut radius = tokens::RADIUS_CONTROL;
        match self.effect {
            Tile => radius = tokens::art_corner(b.width, b.height),
            GridFocus => scale = 1. + (tokens::COVER_GROW - 1.) * t,
            Baseline(offset) => delta.y = offset,
            // The tiny-skia SVG pipeline truncates both destination coordinates.
            // Snap element origins first, preserving layout and hit testing.
            SourceMark(name) => {
                use iced::advanced::svg::{Renderer as _, Svg};
                if let Some(handle) = crate::icons::optical(&format!("source/{name}/{}", b.width)) {
                    let mut bounds = b.expand(tokens::SOURCE_SHADOW_PAD);
                    bounds.x = bounds.x.round();
                    bounds.y = bounds.y.round();
                    renderer.draw_svg(
                        Svg {
                            handle,
                            color: None,
                            rotation: iced::Radians(0.),
                            opacity: 1.,
                        },
                        bounds,
                        bounds,
                    );
                    return;
                }
                delta = Vector::new(b.x.round() - b.x, b.y.round() - b.y);
            }
            SnapIcon | Hint(_) => delta = Vector::new(b.x.round() - b.x, b.y.round() - b.y),
            Page(_) => delta.x = u * b.width * s.direction,
            Sharp if self.lit && sharp::left_out() => return,
            Frost(page, keep) => {
                let draw = |r: &mut iced::Renderer| {
                    self.content.as_widget().draw(
                        &tree.children[0],
                        r,
                        theme,
                        style,
                        layout,
                        cursor,
                        viewport,
                    )
                };
                draw(renderer);
                if t <= 0. {
                    s.surface.clear();
                    return;
                }
                if !self.reduced && s.kept.is_some() {
                    let copy = |r: &mut iced::Renderer| sharp::copy(keep, || draw(r));
                    renderer.with_layer(b, |renderer| {
                        s.surface.paint(
                            renderer,
                            b,
                            t * s.position.value,
                            Some(tokens::GROUND),
                            copy,
                        );
                    });
                }
                let dim = if self.reduced {
                    tokens::DIM_ALONE
                } else {
                    tokens::FROST_DIM
                };
                let quad = renderer::Quad {
                    bounds: b,
                    ..Default::default()
                };
                renderer.with_layer(b, |renderer| {
                    renderer.fill_quad(quad, tokens::DARK.bg.scale_alpha(dim * t));
                });
                // Of this page only: the one before must not stand on it while the panel leaves.
                let kept = s.kept.iter().filter(|(of, _)| keep && *of == (b, page));
                for part in kept.flat_map(|(_, kept)| kept) {
                    part.draw(renderer, b);
                }
                return;
            }
            Drill(_) => delta.x = u * tokens::SPACE_8 * s.direction,
            Dialog => delta.y = u * tokens::SPACE_2,
            Banner(bell_x) => {
                // The corner nearest the bell stays its nearest while the card grows.
                origin = b.position();
                if super::rtl() {
                    origin.x += b.width;
                }
                delta = (iced::Point::new(bell_x, tokens::WINDOW_CHROME_HEIGHT / 2.) - origin) * u;
                delta.y += (s.position.value - b.y) * t;
                scale = 0.2 + 0.8 * t;
            }
            Category | Control | Shaped(..) | Card | Nav => {
                scale = (1. + (tokens::FOCUS_GROW - 1.) * t)
                    * (1. + (tokens::PRESS_SCALE - 1.) * s.press.value);
                match self.effect {
                    Card => radius = tokens::RADIUS_CARD,
                    Shaped(own, _) => radius = own,
                    _ => {}
                }
            }
            Circle(_) => {
                scale = (1. + (tokens::MATCH_GROW - 1.) * t)
                    * (1. + (tokens::PRESS_SCALE - 1.) * s.press.value);
                radius = b.width / 2.;
            }
            Artwork | Portrait => {
                let software = matches!(renderer, iced::Renderer::Secondary(_));
                let draw = |bounds: Rectangle| {
                    if let Some(bounds) = bounds.intersection(viewport) {
                        renderer.with_layer(bounds, |renderer| {
                            self.content.as_widget().draw(
                                &tree.children[0],
                                renderer,
                                theme,
                                style,
                                layout,
                                cursor,
                                viewport,
                            );
                        });
                    }
                };
                if matches!(self.effect, Portrait) && software {
                    super::cover::rounded::bands(b, draw);
                } else {
                    let mut draw = draw;
                    draw(b);
                }
                return;
            }
            LaunchIcon(_) if self.reduced || s.phase == 0. => {
                delta = Vector::new(b.x.round() - b.x, b.y.round() - b.y);
            }
            LaunchIcon(ink) | Spinner { turn: _, ink } => {
                let turn = match self.effect {
                    Spinner { turn, .. } => turn,
                    _ => 0.,
                };
                use iced::advanced::svg::{Renderer as _, Svg};
                let shape = Svg {
                    handle: crate::icons::known("loader-circle"),
                    color: Some(ink),
                    rotation: iced::Radians((turn + s.phase) * std::f32::consts::TAU),
                    opacity: 1.,
                };
                renderer.draw_svg(shape, b, b);
                return;
            }
            PulseFill(ink, radius) => {
                let strength = if self.reduced {
                    1.
                } else {
                    1. - 0.4 * (1. - (s.phase * 2. - 1.).abs())
                };
                renderer.fill_quad(
                    renderer::Quad {
                        bounds: b,
                        border: Border {
                            radius: radius.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    ink.scale_alpha(strength),
                );
                return;
            }
            Step { ground, ink } => {
                let radius = tokens::RADIUS_ROUND;
                let mut fill = |bounds: Rectangle, ink: Color| {
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds,
                            border: Border {
                                radius: radius.into(),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                        ink,
                    )
                };
                fill(b, ground);
                let width = b.width * s.focus.value;
                if width > 0. {
                    let x = if super::rtl() {
                        b.x + b.width - width
                    } else {
                        b.x
                    };
                    fill(Rectangle { x, width, ..b }, ink);
                }
                return;
            }
            Recording(ink, radius) => {
                let strength = if self.reduced || s.cycle.is_none() {
                    1.
                } else {
                    1. - (1. - tokens::PLAYING_DIM) * (1. - (s.phase * 2. - 1.).abs())
                };
                #[cfg(test)]
                crate::test_support::sample("recording", strength);
                // A quad's shadow also fills its inside: paint the glow as bands outside.
                for px in 1..=(tokens::PLAYING_GLOW * 1.5) as i32 {
                    let d = px as f32;
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds: b.expand(d),
                            border: Border {
                                radius: (radius + d).into(),
                                width: tokens::LINE,
                                color: ink.scale_alpha(
                                    tokens::PLAYING_GLOW_ALPHA
                                        * strength
                                        * band(d, 0., tokens::PLAYING_GLOW),
                                ),
                            },
                            ..Default::default()
                        },
                        Color::TRANSPARENT,
                    );
                }
                renderer.fill_quad(
                    renderer::Quad {
                        bounds: b,
                        border: Border {
                            radius: radius.into(),
                            width: tokens::PLAYING_RING,
                            color: ink.scale_alpha(strength),
                        },
                        ..Default::default()
                    },
                    Color::TRANSPARENT,
                );
                return;
            }
            ReorderY(offset) => delta.y = offset,
            Chrome => radius = tokens::RADIUS_CONTROL,
            Switch(_) => delta.x = super::knob(t),
            _ => {}
        }
        if self.reduced
            && !matches!(
                self.effect,
                Switch(_) | Baseline(_) | SnapIcon | Hint(_) | SourceMark(_) | LaunchIcon(_)
            )
        {
            delta = Vector::ZERO;
            scale = 1.
        }
        let transform = Transformation::translate(origin.x + delta.x, origin.y + delta.y)
            * Transformation::scale(scale)
            * Transformation::translate(-origin.x, -origin.y);
        // What grows is still cut where its page ends.
        let viewport = &(*viewport * transform.inverse());
        renderer.with_transformation(transform, |renderer| {
            let quad = renderer::Quad {
                bounds: b,
                border: Border {
                    radius: radius.into(),
                    ..Default::default()
                },
                ..Default::default()
            };
            let lifted = t > 0. && matches!(self.effect, Tile | Card);
            if lifted {
                super::lift::under(renderer, b, radius, t, *viewport);
            }
            if matches!(self.effect, Scrim) {
                renderer.fill_quad(
                    renderer::Quad {
                        // Under the title bar as well, which is drawn on top.
                        bounds: Rectangle {
                            y: 0.,
                            height: b.y + b.height,
                            ..b
                        },
                        ..Default::default()
                    },
                    tokens::SCRIM.scale_alpha(t),
                );
            }
            if let Some(fraction) = &self.hover_fraction {
                // In a window focus fills the button itself (`ui/button.rs`).
                fraction.set((over, t));
            }
            if self.hover.a > 0. && over > 0. {
                renderer.fill_quad(quad, self.hover.scale_alpha(over));
            }
            if let Some((ink, [rest, active], _)) = &self.ink {
                ink.set(tokens::mix(*active, *rest, s.position.value));
            }
            if let Indicator(open) = self.effect
                && let Some((left, width)) = s.indicator.as_ref()
                && let Some(tab) = layout.children().nth(open)
            {
                let bounds = Rectangle {
                    x: (b.x + left.value).round(),
                    width: width.value.round(),
                    ..tab.bounds()
                };
                renderer.fill_quad(renderer::Quad { bounds, ..quad }, tokens::TAB_PILL);
            }
            if matches!(self.effect, Dialog) && t >= 1. {
                draw_panel(renderer, b);
            }
            if !matches!(self.effect, Dialog | Banner(_) | Hint(_)) || t > 0. {
                let draw = |r: &mut iced::Renderer| {
                    let outer = WINDOW.replace(in_window() || matches!(self.effect, Dialog));
                    self.content.as_widget().draw(
                        &tree.children[0],
                        r,
                        theme,
                        style,
                        layout,
                        cursor,
                        viewport,
                    );
                    WINDOW.set(outer);
                };
                if matches!(self.effect, Dialog | Banner(_) | Hint(_)) && t < 1. {
                    let draw = |r: &mut iced::Renderer| {
                        if matches!(self.effect, Dialog) {
                            draw_panel(r, b);
                        }
                        draw(r);
                    };
                    if !s.surface.paint(
                        renderer,
                        b.expand(tokens::SPACE_8),
                        if matches!(self.effect, Dialog) {
                            // Its page dims at the same time, and both are one fade.
                            t * t
                        } else {
                            t
                        },
                        None,
                        draw,
                    ) {
                        draw(renderer)
                    }
                } else {
                    s.surface.clear();
                    // A card's own ground is no picture: it needs a layer to lie over its halo.
                    if lifted && matches!(self.effect, Card) {
                        renderer.with_layer(*viewport, draw);
                    } else {
                        draw(renderer);
                    }
                }
                if lifted {
                    super::lift::sheen(renderer, b, radius, t);
                }
            }
            if let Progress {
                ink, radius, runs, ..
            } = self.effect
            {
                let mut part = |from: f32, to: f32| {
                    let (from, to) = (from.max(0.), to.min(1.));
                    if to <= from {
                        return;
                    }
                    let mut bounds = b;
                    bounds.width *= to - from;
                    bounds.x += b.width * if super::rtl() { 1. - to } else { from };
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds,
                            border: Border {
                                radius: radius.into(),
                                ..Default::default()
                            },
                            ..quad
                        },
                        ink,
                    );
                };
                if !runs {
                    part(0., s.width.value);
                } else if self.reduced {
                    // Even pieces from end to end: no share of the track can be read from them.
                    let step = 1. / tokens::PROGRESS_STILL as f32;
                    for i in 0..tokens::PROGRESS_STILL {
                        let from = (i as f32 + 0.25) * step;
                        part(from, from + step / 2.);
                    }
                } else {
                    let piece = tokens::PROGRESS_PIECE;
                    let from = s.phase * (1. + piece) - piece;
                    part(from, from + piece);
                }
            }
            if matches!(self.effect, Calm) && t > 0. {
                renderer.with_layer(b, |renderer| {
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds: b,
                            ..Default::default()
                        },
                        tokens::GROUND.scale_alpha(tokens::GROUND_CALM * t),
                    );
                });
            }

            // Under the words, which this layer draws last: the launcher's tint on what is flat,
            // and its light plate on what the top bars hold.
            let filled = in_window() && self.hover_fraction.is_some();
            if t > 0.
                && !filled
                && matches!(
                    self.effect,
                    Category | Control | Shaped(..) | Circle(_) | Row
                )
            {
                let tint = if matches!(self.effect, Shaped(_, true) | Circle(true)) {
                    tokens::FOCUS_ON_ACCENT
                } else {
                    tokens::FOCUS_TINT
                };
                renderer.fill_quad(quad, tint.scale_alpha(t));
            }
            if t > 0. && matches!(self.effect, Nav | Chrome) {
                let plate = renderer::Quad {
                    border: Border::default().rounded(tokens::RADIUS_CONTROL),
                    shadow: iced::Shadow {
                        color: tokens::PLATE_SHADOW.color.scale_alpha(t),
                        ..tokens::PLATE_SHADOW
                    },
                    ..quad
                };
                renderer.fill_quad(plate, tokens::PLATE.scale_alpha(t));
            }
        });
        if let Page(_) = self.effect
            && let Some(pages) = &s.pages
        {
            pages.draw(renderer, b, t, s.direction);
        }
    }
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if matches!(self.effect, Effect::Inert) {
            return;
        }
        if let Effect::Plate(depth::Slot::Play) = self.effect
            && tree.children[0].tag == tree::Tag::of::<State>()
        {
            depth::play(
                operation,
                layout.bounds(),
                &mut tree.children[0].state.downcast_mut::<State>().focus,
            );
        }
        if let Effect::Plate(slot) = self.effect {
            slot.collect(
                operation,
                layout.bounds(),
                &mut tree.state.downcast_mut::<State>().suppressed,
                |r| {
                    self.content.as_widget().draw(
                        &tree.children[0],
                        r,
                        &iced::Theme::Dark,
                        &page_ink(),
                        layout,
                        mouse::Cursor::Unavailable,
                        &layout.bounds(),
                    )
                },
            );
        }
        if matches!(self.effect, Effect::Sharp) && self.lit {
            sharp::offer(operation, layout.bounds(), |r, viewport| {
                self.content.as_widget().draw(
                    &tree.children[0],
                    r,
                    &tokens::theme(),
                    &page_ink(),
                    layout,
                    mouse::Cursor::Unavailable,
                    viewport,
                )
            });
        }
        if let Effect::Anchor(anchor) = self.effect {
            anchor.collect(
                operation,
                layout.bounds(),
                &mut tree.state.downcast_mut::<State>().suppressed,
                |r, theme, style| {
                    self.content.as_widget().draw(
                        &tree.children[0],
                        r,
                        theme,
                        style,
                        layout,
                        mouse::Cursor::Unavailable,
                        &layout.bounds(),
                    );
                },
            );
        }
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if self.deaf() {
            return mouse::Interaction::None;
        }
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, iced::Theme, iced::Renderer>> {
        let over = self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )?;
        Some(if matches!(self.effect, Effect::Inert) {
            overlay::Element::new(Box::new(still::Still(over)))
        } else {
            over
        })
    }
}
mod panel;
mod still;
use panel::draw_panel;
#[cfg(test)]
mod tests;
