//! The app's motion as it is on 22 December 2026, read from the pixels it draws at fixed
//! times. The numbers are literals on purpose: a rewrite of the motion code has to land on the
//! same ones. Every row then turns round after a quarter of its time; `back` says how it returns.
//! "Fault" marks a row that pins something wrong in the app: change the row with the fix.
//! Nothing waits, and no window or GPU is used.
// tests/tokens.rs reads a file up to this attribute.
#[cfg(test)]
use crate::{
    app::{App, Message, Section},
    i18n::{self, Language},
    input::InputMode::Controller,
    shell,
    state::downloads::Then,
    test_support::{NEXT, Shot, Stage, at},
    tokens, ui,
    views::{dialogs::question, downloads, game, library},
};
use iced::widget::{Space, column, container, row, scrollable::AbsoluteOffset, stack};
use iced::window::RedrawRequest;
use iced::{Color, Element, Length::Fill, Renderer, Size, mouse};
use serde_json::{Value, json};
use std::{cell::Cell, cell::RefCell, rc::Rc, sync::LazyLock};
use ui::motion::{self, Effect, animate, depth, journey, layer};
use ui::{cover::Art, mirror::mirror, progress, scroll::Scroll, slide_left};

/// How far each curve has come at 10, 25, 50 and 75% of its time.
const POINTS: [f32; 4] = [0.1, 0.25, 0.5, 0.75];
const QUART: [f32; 4] = [0.3439, 0.6836, 0.9375, 0.9961];
const CUBIC: [f32; 4] = [0.2710, 0.5781, 0.8750, 0.9844];
const LINEAR: [f32; 4] = POINTS;
/// How near a reading must be. Boxes land on parts of a pixel, group images on whole ones and
/// a scaled group within two; a colour has 256 levels, and a blend of two groups loses some.
const BOX: f32 = 0.3;
const IMAGE: f32 = 1.3;
const SCALED: f32 = 2.2;
/// The software renderer drops the fraction of an image's place, and one that hangs out of
/// the window on the left ends a pixel further right.
const HANGING: f32 = 2.;
const LEVEL: f32 = 0.012;
const BLEND: f32 = 0.03;
/// Too faded to find its edges.
const GONE: f32 = f32::NAN;
const CLEAR: Color = Color::TRANSPARENT;
const RED: Color = Color::from_rgb(1., 0., 0.);
const WIDE: Size = Size::new(600., 400.);

type View = Element<'static, ()>;
type Read = fn(&Shot) -> Option<f32>;
/// Draws the state asked for at a time and reads the pose; `Make` starts from a fresh window.
type Look = Box<dyn FnMut(bool, f32) -> Option<f32>>;
type Make = Box<dyn Fn() -> Look>;

enum Back {
    /// The same path, from the pose it had reached.
    Same,
    By(fn(f32) -> f32),
    /// Turned round, it starts afresh at another speed: not read.
    Afresh,
}
use Back::{Afresh, By};

struct Case {
    name: &'static str,
    ms: f32,
    curve: [f32; 4],
    near: f32,
    look: Make,
    /// The reading when the motion has come this far (0 to 1).
    pose: fn(f32) -> f32,
    wait: f32,
    /// The reading once it has landed, when the resting widget differs from the last pose.
    rest: Option<f32>,
    back: Back,
}

/// One row a motion: name, milliseconds, curve, nearness, how it is drawn and read => pose.
macro_rules! rows {
    ($($name:literal $ms:literal $curve:ident $near:ident, $look:expr => $pose:expr
        $(, $field:ident: $value:expr)*;)*) => {
        let wrong = [$(Case {
            $($field: $value,)*
            ..Case {
                name: $name, ms: $ms, curve: $curve, near: $near, look: $look, pose: $pose,
                wait: 0., rest: None, back: Back::Same,
            }
        }),*].iter().flat_map(Case::check).collect::<Vec<_>>();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    };
}

impl Case {
    /// Every wrong reading on the way out, and on the way back.
    fn check(&self) -> Vec<String> {
        NEXT.set(None);
        let wrong = RefCell::new(vec![]);
        let expect = |way: &str, ms: f32, got: Option<f32>, want: f32| {
            if !got.map_or(want.is_nan(), |got| (got - want).abs() <= self.near) {
                let line = format!("{}, {way} {ms:.0} ms: {got:?}, not {want:.3}", self.name);
                wrong.borrow_mut().push(line);
            }
        };
        let settled = || {
            let mut look = (self.look)();
            look(false, -2000.);
            look(false, -1000.);
            look
        };
        let (pose, wait, end) = (self.pose, self.wait, self.wait + self.ms);
        let mut look = settled();
        let frames = |ms: f32, moving: bool| {
            let asked = NEXT.take().map(|next| next == RedrawRequest::NextFrame);
            if asked.is_some_and(|asked| asked != moving) {
                let line = format!(
                    "{}, {ms:.0} ms: moving {moving}, wrong next frame",
                    self.name
                );
                wrong.borrow_mut().push(line);
            }
        };
        expect("out", 0., look(true, 0.), pose(0.));
        frames(0., true);
        if wait > 0. {
            expect("out", wait / 2., look(true, wait / 2.), pose(0.));
        }
        for (point, way) in POINTS.iter().zip(self.curve) {
            let ms = wait + self.ms * point;
            expect("out", ms, look(true, ms), pose(way));
            frames(ms, true);
        }
        for ms in [end, end + 40.] {
            expect("out", ms, look(true, ms), self.rest.unwrap_or(pose(1.)));
        }
        // Other parts of the same widget may take longer than this row.
        look(true, end + 1000.);
        frames(end + 1000., false);
        if !matches!(self.back, Afresh) {
            let back = |way: f32| match self.back {
                By(back) => back(way),
                _ => pose(self.curve[1] * (1. - way)),
            };
            let mut look = settled();
            let turn = wait + self.ms * POINTS[1];
            look(true, 0.);
            look(true, turn);
            let [a, b, c, d] = self.curve;
            for (point, way) in [0., 0.1, 0.25, 0.5, 0.75, 1.]
                .into_iter()
                .zip([0., a, b, c, d, 1.])
            {
                let ms = self.ms * point;
                expect("back", ms, look(false, turn + ms), back(way));
                // Gone at once, it needs no frame.
                if point < 1. && !back(way).is_nan() {
                    frames(turn + ms, true);
                }
            }
        }
        wrong.into_inner()
    }
}

impl Stage {
    /// How far the first SVG of the last picture is turned, in degrees.
    fn angle(&mut self) -> Option<f32> {
        use iced::advanced::graphics::Image;
        let Renderer::Secondary(cpu) = &mut self.renderer else {
            unreachable!("the renderer is tiny-skia")
        };
        let mut images = cpu.layers().iter().flat_map(|layer| &layer.images);
        images.find_map(|image| match image {
            Image::Vector { svg, .. } => Some(svg.rotation.0.to_degrees()),
            Image::Raster { .. } => None,
        })
    }
}

/// Where a coloured box starts and ends on one line of pixels, and how solid it is.
struct Span(f32, f32, f32);
type Ink = fn([f32; 3]) -> f32;

/// The red of the boxes below, or the accent of the app's bars. Not the ground nor the glow.
fn ink([r, g, b]: [f32; 3]) -> f32 {
    (r - g).max(b - r - 0.4).max(0.)
}
/// Whatever lies on a red ground.
fn covered([r, g, _]: [f32; 3]) -> f32 {
    (1. - r + g).clamp(0., 1.)
}
fn light([r, g, b]: [f32; 3]) -> f32 {
    (r + g + b) / 3.
}

impl Shot {
    fn at(&self, x: u32, y: u32) -> [f32; 3] {
        let [r, g, b, _] = self.0.get_pixel(x, y).0;
        [r, g, b].map(|c| f32::from(c) / 255.)
    }
    fn row(&self, y: u32, ink: Ink) -> Option<Span> {
        span((0..self.0.width()).map(|x| ink(self.at(x, y))).collect())
    }
    fn column(&self, x: u32, ink: Ink) -> Option<Span> {
        span((0..self.0.height()).map(|y| ink(self.at(x, y))).collect())
    }
}
fn span(line: Vec<f32>) -> Option<Span> {
    let level = line.iter().copied().fold(0., f32::max);
    let solid = |v: &f32| *v >= level * 0.9;
    let (first, last) = (line.iter().position(solid)?, line.iter().rposition(solid)?);
    // The pixel beside the first and the last solid one is covered in part.
    let part = |i: usize| line.get(i).map_or(0., |v| v / level);
    let (before, after) = (part(first.wrapping_sub(1)), part(last + 1));
    (level > 0.05).then(|| Span(first as f32 - before, (last + 1) as f32 + after, level))
}
fn left<const Y: u32>(shot: &Shot) -> Option<f32> {
    shot.row(Y, ink).map(|s| s.0)
}
fn right<const Y: u32>(shot: &Shot) -> Option<f32> {
    shot.row(Y, ink).map(|s| s.1)
}
fn width<const Y: u32>(shot: &Shot) -> Option<f32> {
    shot.row(Y, ink).map(|s| s.1 - s.0)
}
fn level<const Y: u32>(shot: &Shot) -> Option<f32> {
    (0..600).map(|x| ink(shot.at(x, Y))).max_by(f32::total_cmp)
}
fn top<const X: u32>(shot: &Shot) -> Option<f32> {
    shot.column(X, ink).map(|s| s.0)
}
/// One channel (red 0, blue 2) of one pixel.
fn dot<const X: u32, const Y: u32, const C: usize>(shot: &Shot) -> Option<f32> {
    Some(shot.at(X, Y)[C])
}

fn language(arabic: bool) -> Language {
    if arabic { Language::Ar } else { Language::En }
}

type Touch = [Option<mouse::Event>; 2];
fn widget(view: fn(bool) -> View, read: Read, arabic: bool, touch: Touch) -> Make {
    Box::new(move || {
        let mut stage = Stage::new(WIDE);
        Box::new(move |on, ms| {
            motion::reduced(false);
            motion::input_time(None);
            i18n::open(language(arabic));
            read(&stage.shot(mirror(view(on), arabic), ms, touch[usize::from(on)]))
        })
    })
}
fn draw(view: fn(bool) -> View, read: Read) -> Make {
    widget(view, read, false, [None; 2])
}
fn arabic(view: fn(bool) -> View, read: Read) -> Make {
    widget(view, read, true, [None; 2])
}
fn hover(view: fn(bool) -> View, read: Read) -> Make {
    use mouse::Event::{CursorEntered, CursorLeft};
    widget(view, read, false, [Some(CursorLeft), Some(CursorEntered)])
}
fn press(view: fn(bool) -> View, read: Read) -> Make {
    use mouse::{Button::Left, Event::*};
    let touch = [Some(ButtonReleased(Left)), Some(ButtonPressed(Left))];
    widget(view, read, false, touch)
}

fn fill<'a, M: 'a>(width: f32, height: f32, ink: impl Fn() -> Color + 'a) -> Element<'a, M> {
    let empty = container(Space::new()).width(width).height(height);
    empty.style(move |_| container::background(ink())).into()
}
fn red(width: f32, height: f32) -> View {
    fill(width, height, || RED)
}
fn place(x: f32, y: f32, child: View) -> View {
    let line = row![Space::new().width(x), child, Space::new().width(Fill)];
    let rest = Space::new().height(Fill);
    column![Space::new().height(y), line, rest].into()
}
/// In the middle of the picture, 400 by 60 from (100, 170).
fn mid(child: View) -> View {
    place(100., 170., child)
}
fn focus(effect: Effect<'static>, on: bool) -> View {
    mid(animate(red(400., 60.), effect, on, true, CLEAR))
}
/// A box painted by the cell that a widget shares with its content.
fn shared(wrap: impl FnOnce(View, Rc<Cell<(f32, f32)>>) -> View) -> View {
    let cell = Rc::new(Cell::new((0., 0.)));
    let shown = cell.clone();
    let paint = fill(400., 60., move || RED.scale_alpha(shown.get().0));
    mid(wrap(paint, cell))
}

#[test]
fn focus_hover_and_press() {
    use Effect::*;
    let larger = |p: f32| 400. + 8. * p;
    let tints = |p: f32| 0.278 * p;
    rows! {
        "control grows" 120. QUART BOX, draw(|on| focus(Control, on), width::<200>) => larger;
        "card grows" 120. QUART BOX, draw(|on| focus(Card, on), width::<200>) => larger;
        "category grows" 120. QUART BOX, draw(|on| focus(Category, on), width::<200>) => larger;
        "grid tile grows" 120. QUART BOX, draw(|on| focus(GridFocus, on), width::<200>) => larger;
        "tab grows" 120. QUART BOX, draw(|on| focus(Nav, on), width::<200>) => larger;
        "number circle grows" 120. QUART BOX, draw(|on| focus(Circle(false), on), width::<200>)
            => |p| 400. + 32. * p;
        "press shrinks" 120. QUART BOX, press(|_| focus(Control, false), width::<200>)
            => |p| 400. - 8. * p;
        "row tints" 120. QUART LEVEL, draw(|on| focus(Row, on), dot::<300, 200, 2>) => tints;
        "title bar lights up" 120. QUART LEVEL, draw(|on| focus(Chrome, on), dot::<300, 200, 2>)
            => |p| 0.18 * p;
        "control tints" 120. QUART LEVEL, draw(|on| focus(Control, on), dot::<300, 200, 2>)
            => tints;
        "control on the accent lights up" 120. QUART LEVEL,
            draw(|on| focus(Shaped(8., true), on), dot::<300, 200, 2>) => |p| 0.302 * p;
        "hint fades" 120. QUART BLEND, draw(|on| focus(Hint("a"), on), level::<200>) => |p| p;
        "button hover" 120. QUART BLEND,
            hover(|_| shared(|v, cell| motion::control(v, false, false, true, cell)), level::<200>) => |p| p;
        "title bar hover" 120. QUART BLEND, hover(|_| {
            mid(animate(Space::new().width(400.).height(60.), Chrome, false, true, RED))
        }, level::<200>) => |p| p;
        "open tab's ink" 120. QUART LEVEL, draw(|on| {
            let ink = Rc::new(Cell::new(tokens::DARK.muted));
            let shown = ink.clone();
            let label: View = fill(400., 60., move || shown.get());
            mid(motion::tab(label, ink, tokens::DARK, on, false, true))
        }, dot::<300, 200, 0>) => |p| 0.635 + 0.3177 * p;
        "focused tab's ink" 120. QUART LEVEL, draw(|on| {
            let ink = Rc::new(Cell::new(tokens::DARK.muted));
            let shown = ink.clone();
            let label: View = fill(400., 60., move || shown.get());
            mid(motion::tab(label, ink, tokens::DARK, false, on, true))
        }, dot::<300, 200, 0>) => |p| {
            // This box lies under the plate, as words do not, and the software renderer draws the
            // plate's shadow under it as well.
            let ink = (0.635 + 0.3177 * p) * (1. - 0.351 * p);
            ink + 0.1804 * p * (1. - ink)
        };
    }
}

fn tabs(on: bool) -> View {
    let (one, two) = (
        Space::new().width(100.).height(60.),
        Space::new().width(160.).height(60.),
    );
    mid(layer(row![one, two], Effect::Indicator(usize::from(on))))
}
/// The light ground behind the open tab.
fn pill(shot: &Shot) -> Option<Span> {
    shot.row(200, |c| f32::from(light(c) > 0.17))
}
fn switch(on: bool) -> View {
    mid(animate(red(18., 60.), Effect::Switch(1), on, false, CLEAR))
}
/// A bar over the whole width, from 200 down.
fn below(bar: View) -> View {
    column![Space::new().height(200.), bar].into()
}
fn bar(on: bool, look: progress::Look) -> View {
    let value = if on { 0.8 } else { 0.2 };
    below(progress::bar(Some(value), look, false, tokens::DARK))
}

/// A launch step fills from its start side when it is reached, over its own ground.
#[test]
fn a_launch_step_fills_in_turn() {
    motion::reduced(false);
    let mut stage = Stage::new(WIDE);
    let step = |lit| {
        let look = Effect::Step {
            ground: tokens::DARK.line,
            ink: RED,
        };
        mid(animate(
            Space::new().width(400.).height(60.),
            look,
            lit,
            false,
            CLEAR,
        ))
    };
    let mut full = |lit, ms| {
        let shot = stage.shot(step(lit), ms, None);
        [150, 480].map(|x| shot.at(x, 200) == [1., 0., 0.])
    };
    assert_eq!(full(false, 0.), [false, false]);
    full(true, 10.);
    assert_eq!(full(true, 90.), [true, false], "under way");
    assert_eq!(full(true, 400.), [true, true]);
}

/// Download stands where Play stood, whose wrapper is always at the end of its motion.
#[test]
fn a_button_in_the_place_of_a_wrapped_one_is_not_lit() {
    motion::reduced(false);
    let mut stage = Stage::new(WIDE);
    let button = || animate(red(400., 60.), Effect::Control, false, true, CLEAR);
    stage.shot(mid(layer(button(), Effect::SnapIcon)), 0., None);
    let blue = dot::<300, 200, 2>(&stage.shot(mid(button()), 10., None));
    assert_eq!(blue, Some(0.), "red alone, without the tint of focus");
}

/// Another setting in the same place of the next page: nobody switched it.
#[test]
fn a_switch_of_another_setting_does_not_move() {
    motion::reduced(false);
    let view = |setting, on| {
        mid(animate(
            red(18., 60.),
            Effect::Switch(setting),
            on,
            false,
            CLEAR,
        ))
    };
    let mut stage = Stage::new(WIDE);
    stage.shot(view(1, true), 0., None);
    let other = left::<200>(&stage.shot(view(2, false), 10., None)).unwrap();
    assert!((other - 100.).abs() < BOX, "{other}");
}

#[test]
fn small_controls_and_progress_bars() {
    use progress::Look::{Bar, Job};
    let filled = |p: f32| 120. + 360. * p;
    rows! {
        "tab indicator, left" 220. QUART IMAGE, draw(tabs, |s| pill(s).map(|p| p.0)) => |p| 100. + 100. * p;
        "tab indicator, width" 220. QUART IMAGE, draw(tabs, |s| pill(s).map(|p| p.1 - p.0)) => |p| 100. + 60. * p;
        "tab indicator, Arabic" 220. QUART IMAGE, arabic(tabs, |s| pill(s).map(|p| p.1)) => |p| 500. - 100. * p;
        "switch knob" 120. QUART BOX, draw(switch, left::<200>) => |p| 100. + 18. * p;
        "switch knob, Arabic" 120. QUART BOX, arabic(switch, left::<200>) => |p| 482. - 18. * p;
        "search field" 220. QUART IMAGE, draw(|on| {
            let (input, wide) = (iced::widget::text_input("", ""), if on { 360. } else { 200. });
            mid(ui::search::search(input, "Search", "", wide, false, None, tokens::DARK))
        }, |s| s.row(200, |c| f32::from(light(c) > 0.11)).map(|s| s.1 - s.0)) => |p| 200. + 160. * p;
        "thin bar" 220. QUART IMAGE, draw(|on| bar(on, Bar), right::<202>) => filled;
        "job bar" 1000. LINEAR IMAGE, draw(|on| bar(on, Job), right::<202>) => filled;
        "job bar, Arabic" 1000. LINEAR IMAGE, arabic(|on| bar(on, Job), left::<202>)
            => |p| 480. - 360. * p;
        "cover bar" 5000. LINEAR IMAGE, draw(|on| {
            let (value, ink) = (if on { 0.8 } else { 0.2 }, tokens::DARK.accent);
            below(progress::toned(Some(value), false, ink, 6., 0., tokens::COVER_GLIDE))
        }, right::<202>) => filled;
    }
}

/// The banner on a red page, on the line through its middle. Its buttons are brighter than the
/// card and its shadow is fainter, so the strength is read just inside its edge.
fn card(shot: &Shot) -> Option<Span> {
    let middle = |x| shot.column(x, covered).map(|s| (s.0 + s.1) / 2.);
    let y = (0..600).step_by(20).find_map(middle)? as u32;
    let line: Vec<_> = (0..600).map(|x| covered(shot.at(x, y))).collect();
    let most = line.iter().copied().fold(0., f32::max);
    let solid = |v: &f32| *v >= most * 0.75;
    let (first, last) = (line.iter().position(solid)?, line.iter().rposition(solid)?);
    Some(Span(first as f32, last as f32 + 1., *line.get(first + 4)?))
}
/// The shell's banners over a red page, with one that comes and goes.
fn banners(arabic: bool, change: fn(&mut App, bool), read: fn(Span) -> f32) -> Make {
    Box::new(move || {
        let mut app = App::default();
        app.window_size = WIDE;
        app.language = language(arabic);
        app.asks.noticed(&json!({"notifications": []}));
        let (mut stage, mut shown) = (Stage::new(WIDE), false);
        Box::new(move |on, ms| {
            if on != shown {
                shown = on;
                change(&mut app, on);
            }
            motion::reduced(false);
            motion::input_time(None);
            let page: Element<'_, Message> = fill(600., 400., || RED);
            let page = stack![page, shell::banners::view(&app)];
            let shot = stage.shot(mirror(page, arabic), ms, None);
            card(&shot).map(read)
        })
    })
}
/// A host's question that is answered from its toast.
fn question(app: &mut App, on: bool) {
    use crate::state::asks::{Then::Listed, testing};
    let ask = testing::served("a", None, "toast", testing::yes_no());
    let asks = if on { vec![ask] } else { vec![] };
    let Listed { epoch, .. } = app.asks.list("local", None, app.language).then else {
        unreachable!()
    };
    let (host, want) = ("local".into(), None);
    let reply = Ok(json!({ "asks": asks }));
    let reply = question::Msg::Reply(Listed { host, epoch, want }, reply);
    drop(app.update(Message::Asks(reply)));
}
fn event(app: &mut App, on: bool) {
    let message = if on {
        app.notify("Saved", crate::state::banners::Severity::Info, None);
        Message::Unhover(String::new())
    } else {
        Message::BannerDismiss(app.banners.items[0].id.clone())
    };
    drop(app.update(message));
}
fn dialog(on: bool) -> View {
    let (page, inside) = (fill(600., 400., || Color::WHITE), container(red(100., 60.)));
    let card = ui::dialog::card(inside.into(), on, || unreachable!());
    stack![page, card].into()
}
fn notices(on: bool) -> View {
    let panel = slide_left::panel(red(400., 300.), on, false);
    place(12., 60., panel)
}

#[test]
fn dialogs_banners_and_the_notifications_panel() {
    // The bell is at 66. A banner grows out of it to its place at 12.
    let leaves = |p: f32| if p > 0.05 { 66. - 54. * p } else { GONE };
    let grows = |p: f32| if p > 0.05 { 76. + 304. * p } else { GONE };
    rows! {
        "dialog fades" 120. CUBIC BLEND, draw(dialog, |s| Some(s.column(110, ink).map_or(0., |s| s.2)))
            => |p| if p > 0.23 { p * p } else { 0. };
        "dialog rises" 120. CUBIC IMAGE, draw(dialog, top::<110>)
            => |p| if p > 0.23 { 210. - 8. * p } else { GONE };
        "page dims" 120. CUBIC BLEND, draw(dialog, dot::<4, 50, 0>) => |p| 1. - 0.72 * p;
        "page blurs" 260. QUART BLEND, draw(|on| {
            let page = container(red(300., 400.)).width(Fill).height(Fill);
            animate(page, Effect::Frost(0, false), on, false, CLEAR)
        }, dot::<303, 200, 0>) => |p| 0.082 + 0.267 * p * (1. - 0.5 * p);
        "banner leaves the bell" 220. QUART SCALED, banners(false, event, |s| s.0) => leaves;
        "banner grows" 220. QUART SCALED, banners(false, event, |s| s.1 - s.0) => grows;
        // A question shows a little longer than an event.
        "question leaves the bell" 220. QUART SCALED, banners(false, question, |s| s.0)
            => |p| if p > 0.04 { 66. - 54. * p } else { GONE };
        "question grows" 220. QUART SCALED, banners(false, question, |s| s.1 - s.0)
            => |p| if p > 0.04 { 76. + 304. * p } else { GONE };
        "question fades in" 220. QUART BLEND, banners(false, question, |s| s.2)
            => |p| if p > 0.04 { p } else { GONE };
        "question leaves the bell, Arabic" 220. QUART SCALED, banners(true, question, |s| s.1)
            => |p| if p > 0.04 { 534. + 54. * p } else { GONE };
        "banner moves up a slot" 220. QUART BOX, draw(|on| {
            let card = animate(red(380., 60.), Effect::Banner(200.), true, false, CLEAR);
            place(16., if on { 52. } else { 142. }, card)
        }, top::<200>) => |p| 142. - 90. * p;
        "notifications slide in" 260. QUART HANGING, draw(notices, right::<200>)
            => |p| if p > 0.05 { 412. * p } else { GONE };
        "notifications slide in, Arabic" 260. QUART HANGING, arabic(notices, left::<200>)
            => |p| if p > 0.05 { 600. - 412. * p } else { GONE };
        "notifications fade in" 260. QUART BLEND, draw(notices, level::<200>) => |p| p;
        "ground calms" 120. QUART BLEND, draw(|on| {
            animate(red(600., 400.), Effect::Calm, on, false, CLEAR)
        }, level::<200>) => |p| 1. - 0.2 * p;
    }
}

/// The window stays where it is and still takes its time, coming and going.
#[test]
fn with_reduced_motion_a_window_and_what_is_behind_it_only_fade() {
    let mut stage = Stage::new(WIDE);
    let mut shot = |on, ms| {
        motion::reduced(true);
        motion::input_time(None);
        stage.shot(dialog(on), ms, None)
    };
    shot(false, -2000.);
    shot(false, -1000.);
    shot(true, 0.);
    let (coming, there) = (shot(true, 20.), shot(true, 500.));
    shot(false, 1000.);
    let (going, gone) = (shot(false, 1020.), shot(false, 1500.));
    motion::reduced(false);
    for part in [&coming, &going] {
        let card = part.column(110, ink).expect("half faded");
        assert!((card.0 - 202.).abs() < IMAGE, "it moved to {}", card.0);
        assert!(card.2 < 0.95, "{}", card.2);
        let page = part.at(4, 50)[0];
        assert!(page > there.at(4, 50)[0] + 0.05 && page < gone.at(4, 50)[0] - 0.05);
    }
}

fn sections(on: bool) -> View {
    let (section, y) = if on { (1, 200.) } else { (0, 100.) };
    let intent = None;
    let route = motion::pages::Route { section, intent };
    layer(place(0., y, red(600., 60.)), Effect::Page(route))
}
fn deeper(on: bool) -> View {
    layer(mid(red(400., 60.)), Effect::Drill(if on { 2 } else { 1 }))
}

#[test]
fn pages_slide_the_way_the_section_moves() {
    // Out of the picture counts as its edge.
    let next: Read = |s| Some(left::<230>(s).unwrap_or(600.));
    let old: Read = |s| Some(right::<130>(s).unwrap_or(0.));
    let slides = |p: f32| 600. * (1. - p);
    // Turned round at 68%, both go back from there, side by side.
    let undone = |q: f32| 189.8 + 410.2 * q;
    // A mirrored window reads the other edge of each page.
    let next_ar: Read = |s| Some(right::<230>(s).unwrap_or(0.));
    let old_ar: Read = |s| Some(left::<130>(s).unwrap_or(600.));
    let slides_ar = |p: f32| 600. * p;
    let undone_ar = |q: f32| 410.2 - 410.2 * q;
    rows! {
        "next section" 220. QUART IMAGE, draw(sections, next) => slides, back: By(undone);
        "old section" 220. QUART HANGING, draw(sections, old) => slides, back: By(undone);
        "next section, Arabic" 220. QUART HANGING, arabic(sections, next_ar)
            => slides_ar, back: By(undone_ar);
        "old section, Arabic" 220. QUART HANGING, arabic(sections, old_ar)
            => slides_ar, back: By(undone_ar);
        // Turned round, it goes on from the 10 px that were left.
        "deeper page" 260. QUART BOX, draw(deeper, left::<200>)
            => |p| 132. - 32. * p, back: By(|q| 110.1 - 10.1 * q);
        "deeper page, Arabic" 260. QUART BOX, arabic(deeper, left::<200>)
            => |p| 68. + 32. * p, back: By(|q| 89.9 + 10.1 * q);
    }
}

/// Words without a colour of their own take the window's, also on the page that leaves.
#[test]
fn a_page_that_leaves_keeps_the_colour_of_its_words() {
    motion::reduced(false);
    motion::input_time(None);
    let view = |section| -> View {
        let words = iced::widget::text("WWWWWWWW").size(tokens::TYPE_MATCH);
        let words = if section == 0 {
            words
        } else {
            iced::widget::text("")
        };
        let intent = None;
        let route = motion::pages::Route { section, intent };
        let page = container(words).width(Fill).height(Fill);
        let window = container(layer(page, Effect::Page(route)));
        window
            .style(|_| container::Style {
                text_color: Some(tokens::DARK.fg),
                ..container::background(tokens::DARK.bg)
            })
            .into()
    };
    let mut stage = Stage::new(WIDE);
    let mut brightest = |section, ms| {
        let shot = stage.shot(view(section), ms, None);
        let dots = (0..60).flat_map(|y| (0..600).map(move |x| (x, y)));
        dots.map(|(x, y)| light(shot.at(x, y))).fold(0., f32::max)
    };
    let there = brightest(0, 0.);
    brightest(1, 10.);
    let leaving = brightest(1, 40.);
    assert!(there > 0.8 && leaving > 0.8, "{there} {leaving}");
}

/// A tile's cover on the left that becomes the game page's larger one, tilted 3 degrees.
/// Each page has a line of its own at the bottom, to see the page behind the cover.
fn flight(on: bool) -> View {
    use depth::{Route, Slot, mark};
    static ART: LazyLock<Art> = LazyLock::new(|| {
        let pixels = [255_u8, 0, 0, 255].repeat(4);
        Art::Image(iced::widget::image::Handle::from_rgba(2, 2, pixels))
    });
    let (x, y, size) = if on {
        (300., 50., 200.)
    } else {
        (40., 100., 100.)
    };
    let (art, focused, dim) = (&*ART, false, false);
    let frame = Slot::Frame {
        key: 1,
        art,
        focused,
        dim,
    };
    let cover = place(x, y, mark(frame, red(size, size + 100.)));
    let line = place(100., if on { 365. } else { 385. }, red(400., 14.));
    let (left, right, bottom) = (0., 0., 0.);
    let page = mark(
        Slot::Body {
            left,
            right,
            bottom,
        },
        stack![cover, line],
    );
    let (section, detail) = (0, on);
    layer(page, Effect::Depth(Some(Route { section, detail })))
}

#[test]
fn a_cover_flies_into_its_game_page() {
    let middle: Read = |s| s.row(200, ink).map(|v| (v.0 + v.1) / 2.);
    rows! {
        "cover's middle" 260. QUART IMAGE, draw(flight, middle) => |p| 90. + 310. * p;
        "cover's middle, Arabic" 260. QUART IMAGE, arabic(flight, middle) => |p| 510. - 310. * p;
        "cover's width" 260. QUART SCALED, draw(flight, width::<200>) => |p| 100. + 100. * p;
        "cover's tilt" 260. QUART IMAGE, draw(flight, |s| Some(left::<130>(s)? - left::<270>(s)?))
            => |p| 140. * (0.05236 * p).tan(), rest: Some(0.);
        "game page fades in" 260. QUART BLEND, draw(flight, level::<372>) => |p| p;
        "game page settles from 102.5%" 260. QUART IMAGE, draw(flight, width::<372>)
            => |p| if p > 0.05 { 410. - 10. * p } else { GONE };
        "library shrinks to 97%" 260. QUART IMAGE, draw(flight, width::<390>)
            => |p| if p < 0.9 { 400. - 12. * p } else { GONE }, back: Afresh;
        // The library is still leaving when it is asked back: the two add up.
        "library fades out" 260. QUART BLEND, draw(flight, level::<390>) => |p| 1. - p,
            back: By(|q| 1. - (1. - q) * (1. - 0.3164 * (1. - q)));
    }
}

/// Settings: the category list, or one category with its rail, rows and help. The rows' box
/// is 300 wide from 160; each category has its own line in it, at 190 or 220.
fn settings(category: Option<usize>) -> View {
    use journey::{Key, Route, card, part};
    const NAMES: [&str; 2] = ["Appearance", "Picture"];
    let content = if let Some(open) = category {
        let tab = |i: usize| -> View {
            let ink = if i == open { RED } else { CLEAR };
            let face: View = fill(100., 40., move || ink);
            card(NAMES[i], ink, CLEAR, false, face)
        };
        let pane = |key, width: f32, y: f32| {
            let line = place(0., y + 30. * open as f32, red(width, 20.));
            container(part(key, RED, line)).width(width).height(300.)
        };
        let (rows, help) = (pane(Key::Fields, 300., 120.), pane(Key::Help, 40., 180.));
        let page = row![column![tab(0), tab(1)].spacing(20.), rows, help].spacing(40.);
        part(Key::Workspace, RED, place(20., 60., page.into()))
    } else {
        place(100., 40., card(NAMES[0], RED, CLEAR, false, red(400., 80.)))
    };
    let route = Route {
        home: category.is_none(),
        category: category.map(|i| (i, NAMES[i])),
        focus: category.map(|i| i as u64),
        enabled: true,
    };
    layer(content, Effect::Journey(route))
}

#[test]
fn settings_panes_open_close_and_change() {
    let enter: fn(bool) -> View = |on| settings(on.then_some(0));
    let leave: fn(bool) -> View = |on| settings((!on).then_some(0));
    let change: fn(bool) -> View = |on| settings(Some(usize::from(on)));
    // Out of their box counts as its edge.
    let next: Read = |s| Some(left::<220>(s).unwrap_or(460.));
    let old: Read = |s| Some(right::<190>(s).unwrap_or(160.));
    let slides = |p: f32| 460. - 300. * p;
    // Asked back at 68%, both go on from there, side by side.
    let undone = |q: f32| 254.9 + 205.1 * q;
    let next_ar: Read = |s| Some(right::<220>(s).unwrap_or(140.));
    rows! {
        "category card, left" 260. QUART BOX, draw(enter, left::<80>) => |p| 100. - 80. * p;
        "category card, width" 260. QUART BOX, draw(enter, width::<80>) => |p| 400. - 300. * p;
        "category card, Arabic" 260. QUART BOX, arabic(enter, right::<80>) => |p| 500. + 80. * p;
        "rows slide in" 200. QUART IMAGE, draw(enter, left::<190>)
            => |p| if p > 0.05 { 192. - 32. * p } else { GONE }, wait: 60., back: Afresh;
        "rows slide in, Arabic" 200. QUART IMAGE, arabic(enter, right::<190>)
            => |p| if p > 0.05 { 408. + 32. * p } else { GONE }, wait: 60., back: Afresh;
        "rows fade in" 200. QUART BLEND, draw(enter, level::<190>) => |p| p, wait: 60., back: Afresh;
        "rows leave for the list" 182. QUART IMAGE, draw(leave, left::<190>)
            => |p| if p < 0.9 { 160. + 32. * p } else { GONE }, back: Afresh;
        "rows fade for the list" 182. QUART BLEND, draw(leave, level::<190>) => |p| 1. - p, back: Afresh;
        "rail selection" 220. QUART BOX, draw(change, top::<70>) => |p| 60. + 60. * p;
        "next category's rows" 220. QUART IMAGE, draw(change, next)
            => slides, back: By(undone);
        "next category's rows, Arabic" 220. QUART HANGING, arabic(change, next_ar)
            => |p| 140. + 300. * p, back: By(|q| 345.1 - 205.1 * q);
        "old category's rows" 220. QUART HANGING, draw(change, old) => slides, back: By(undone);
        "next category's help" 120. QUART BLEND, draw(change, level::<280>) => |p| p;
        "old category's help" 120. QUART BLEND, draw(change, level::<250>) => |p| 1. - p, back: By(|q| q);
    }
}

#[test]
fn loops_turn_and_breathe_every_1300_ms() {
    let goes_on = || assert_eq!(NEXT.take(), Some(RedrawRequest::NextFrame));
    let watch = |view: &dyn Fn() -> View, read: &dyn Fn(&Shot) -> f32| {
        motion::reduced(false);
        let mut stage = Stage::new(WIDE);
        [0., 130., 325., 650., 975., 1300.].map(|ms| {
            let shot = stage.shot(view(), ms, None);
            goes_on();
            read(&shot)
        })
    };
    // The software renderer does not turn an SVG, so the angle is read from what it is given.
    let turns = |view: &dyn Fn() -> View| {
        motion::reduced(false);
        let mut stage = Stage::new(WIDE);
        [0., 130., 325., 650., 975.].map(|ms| {
            stage.shot(view(), ms, None);
            goes_on();
            stage.angle()
        })
    };
    let near = |drew: Option<f32>, want: f32| drew.is_some_and(|drew| (drew - want).abs() < 0.5);
    let want = [0., 36., 90., 180., 270.];
    let drew = turns(&|| place(250., 150., ui::loading::spinner(100., Color::WHITE, 0.)));
    let right = drew.iter().zip(want).all(|(drew, want)| near(*drew, want));
    assert!(right, "spinner: {drew:?}, not {want:?}");
    // The launch icon shows its own mark until the first turn starts.
    let mark = || Space::new().width(100.).height(100.);
    let drew = turns(&|| place(250., 150., layer(mark(), Effect::LaunchIcon(Color::WHITE))));
    let mut later = drew.iter().zip(want).skip(1);
    let right = later.all(|(drew, want)| near(*drew, want));
    assert!(drew[0].is_none() && right, "launch: {drew:?}, not {want:?}");
    let near = |name: &str, drew: [f32; 6], want: [f32; 6]| {
        let near = drew.iter().zip(want).all(|(a, b)| (a - b).abs() < 0.02);
        assert!(near, "{name}: drew {drew:?}, expected {want:?}");
    };
    let empty = |effect: Effect<'static>| mid(layer(Space::new().width(400.).height(60.), effect));
    let drew = watch(&|| empty(Effect::PulseFill(RED, 0.)), &|s| {
        s.at(300, 200)[0]
    });
    near("placeholder", drew, [1., 0.925, 0.813, 0.625, 0.813, 1.]);
    let drew = watch(&|| empty(Effect::Recording(RED, 0.)), &|s| {
        s.at(101, 200)[0]
    });
    near("playing ring", drew, [1., 0.878, 0.695, 0.391, 0.695, 1.]);
}

/// A bar of a job nobody knows the end of: a piece goes from start to end, and starts again.
#[test]
fn a_bar_without_a_value_runs_and_fills_from_the_start_when_one_comes() {
    use progress::Look::{Bar, Job};
    const WIDTH: f32 = 600.;
    let blue = |shot: &Shot, x: u32| {
        let [r, _, b] = shot.at(x, 202);
        b - r > 0.4
    };
    let lit = |shot: &Shot| -> Vec<u32> {
        (0..WIDTH as u32 / 10)
            .map(|i| i * 10 + 5)
            .filter(|x| blue(shot, *x))
            .collect()
    };
    let toned = |value| {
        let ink = tokens::DARK.accent;
        below(progress::toned(
            value,
            false,
            ink,
            6.,
            0.,
            tokens::COVER_GLIDE,
        ))
    };
    let makes: [&dyn Fn(Option<f64>) -> View; 3] = [
        &|value| below(progress::bar(value, Bar, false, tokens::DARK)),
        &|value| below(progress::bar(value, Job, false, tokens::DARK)),
        &toned,
    ];
    for (which, make) in makes.iter().enumerate() {
        motion::reduced(false);
        let mut stage = Stage::new(WIDE);
        let mut at = |ms| lit(&stage.shot(make(None), ms, None));
        assert!(at(0.).is_empty(), "{which}: it comes in from the start");
        let seen = [325., 455., 650., 780.].map(&mut at);
        for (a, b) in seen.iter().zip(&seen[1..]) {
            assert!(
                a.last() < b.last() && a.first() <= b.first(),
                "{which}: {a:?} {b:?}"
            );
        }
        let longest = seen.iter().map(Vec::len).max().unwrap() as f32 * 10.;
        assert!(
            longest <= WIDTH * tokens::PROGRESS_PIECE + 10.,
            "{which}: {longest}"
        );
        assert!(at(1300.).is_empty(), "{which}: and starts again");
        stage.shot(make(Some(0.8)), 1310., None);
        let first = lit(&stage.shot(make(Some(0.8)), 1340., None));
        assert!(
            first.len() < 48 && first.first().is_none_or(|x| *x == 5),
            "{which}: {first:?}"
        );

        motion::reduced(true);
        let still = |ms| lit(&Stage::new(WIDE).shot(make(None), ms, None));
        let stands = still(0.);
        assert_eq!(stands, still(500.), "{which}: it stands still");
        assert!(stands.len() < 40, "{which}: not full");
        assert!(
            stands[0] < 60 && *stands.last().unwrap() > 540,
            "{which}: from end to end"
        );
        motion::reduced(false);
    }
    let idle = below(progress::bar(None, Job, true, tokens::DARK));
    assert!(
        lit(&Stage::new(WIDE).shot(idle, 400., None)).is_empty(),
        "a waiting job is still"
    );
}

/// The real window on a game's page, driven by the pad.
fn screen(arabic: bool, open: fn() -> Message, read: Read) -> Make {
    Box::new(move || {
        let mut app = App::default();
        app.window_size = Size::new(900., 600.);
        let settings = json!({"view": "grid", "favorites": [], "hidden": []});
        let started = json!({"settings": settings, "profiles": [], "localAvailable": true});
        drop(app.update(Message::Bootstrapped(Ok(started))));
        let game = |id: &str| {
            json!({"id": id, "title": "Hades", "title_key": "name:hades",
            "source": "steam", "installed": true})
        };
        let games = json!({"online": true, "games": [game("one"), game("two")]});
        let games = library::Msg::Read("local".into(), Ok(games));
        drop(app.update(Message::Library(games)));
        app.language = language(arabic);
        drop(app.update(Message::Input(Controller)));
        drop(app.update(Message::Library(library::Msg::Open("local:one".into()))));
        let (mut stage, mut shown) = (Stage::new(app.window_size), false);
        Box::new(move |on, ms| {
            if on != shown {
                shown = on;
                let back = Message::Navigate(Controller, "back");
                let message = if on { open() } else { back };
                drop(app.update_at(message, Some(at(ms))));
            }
            if app.game.sliding || app.game.variants_motion.moving {
                let frame = Message::Game(game::Msg::Frame(at(ms)));
                drop(app.update_at(frame, None));
            }
            let shot = stage.shot(app.view(), ms, None);
            NEXT.set(None);
            read(&shot)
        })
    })
}
/// The left border of the sheet: beside the first column that is all of the sheet's own ground,
/// which nothing behind it has from top to bottom.
fn border(now: &Shot) -> Option<f32> {
    (1..899).find(|x| sheet(now, *x)).map(|x| x as f32 - 1.)
}
/// Its right border, for a sheet that lies on the left.
fn far_border(now: &Shot) -> Option<f32> {
    let mut all = (1..899).rev();
    all.find(|x| sheet(now, *x)).map(|x| x as f32 + 1.)
}
fn sheet(now: &Shot, x: u32) -> bool {
    let ground = tokens::DARK.surface.into_rgba8();
    let same = |y: &u32| {
        let at = now.at(x, *y).into_iter().zip(ground);
        at.into_iter()
            .all(|(a, b)| (a - f32::from(b) / 255.).abs() < 0.01)
    };
    (120..520).step_by(8).filter(same).count() >= 45
}
fn panel() -> Message {
    Message::Navigate(Controller, "menu")
}
fn variants() -> Message {
    Message::Game(game::Msg::Press("game:variants".into()))
}

/// The way back of a sheet that had come to QUART[1] of its way; closed, it is gone.
macro_rules! sheet_back {
    ($from:literal, $by:expr) => {
        By(|way| {
            let left = QUART[1] * (1. - way);
            if left > 0. { $from + $by * left } else { GONE }
        })
    };
}
// Three tests, so they run side by side: a whole window is slow to draw.
#[test]
fn the_game_panel_slides_over_the_page() {
    rows! { "game panel" 260. QUART IMAGE, screen(false, panel, border)
    => |p| 888. - 720. * p, back: sheet_back!(888., -720.); }
}
#[test]
fn the_sheets_come_from_the_left_in_arabic() {
    rows! {
        "game panel" 260. QUART IMAGE, screen(true, panel, far_border)
            => |p| 11. + 720. * p, back: sheet_back!(11., 720.);
        "variants" 260. QUART IMAGE, screen(true, variants, far_border)
            => |p| 11. + 468. * p, back: sheet_back!(11., 468.);
    }
}
#[test]
fn the_variants_slide_over_the_page() {
    rows! { "variants" 260. QUART IMAGE, screen(false, variants, border)
    => |p| 888. - 468. * p, back: sheet_back!(888., -468.); }
}

fn queued(order: [&str; 3]) -> Value {
    let job = |(i, id): (usize, &str)| {
        json!({"id": id, "title": id, "order": i, "phase": {"state": "queued"},
            "kind": "download", "store": "steam", "game_id": format!("steam:{id}")})
    };
    let jobs: Vec<_> = order.into_iter().enumerate().map(job).collect();
    json!({ "jobs": jobs })
}
fn reply(app: &mut App, then: Then, value: Value) {
    let reply = downloads::Msg::Reply(then, Ok(value));
    drop(app.update(Message::Downloads(reply)));
}
/// The offset of a queued game while the pad moves the last of three up, then down again.
fn queue(id: &'static str) -> Make {
    Box::new(move || {
        let mut app = App::default();
        drop(app.update(Message::Open(Section::Downloads)));
        drop(app.update(Message::Input(Controller)));
        reply(
            &mut app,
            Then::Listed("local".into()),
            queued(["b", "c", "a"]),
        );
        app.focus.focus("job:local:a:pause");
        let mut up = false;
        Box::new(move |on, ms| {
            if on != up {
                up = on;
                if !on {
                    // The host has made the first move; until then a second one is not taken.
                    reply(&mut app, Then::Acted, json!({}));
                    reply(
                        &mut app,
                        Then::Listed("local".into()),
                        queued(["b", "a", "c"]),
                    );
                }
                let step = ["next-settings", "previous-settings"][usize::from(on)];
                drop(app.update_at(Message::Navigate(Controller, step), Some(at(ms))));
            }
            let frame = downloads::Msg::MotionFrame(at(ms));
            drop(app.update_at(Message::Downloads(frame), None));
            // The app redraws the queue only while it says so.
            let moving = app.downloads.reorder_motion.moving();
            NEXT.set(Some(if moving {
                RedrawRequest::NextFrame
            } else {
                RedrawRequest::Wait
            }));
            Some(app.downloads.reorder_motion.shift(id))
        })
    })
}
fn scroll() -> Look {
    let place = |y| AbsoluteOffset { x: 0., y };
    let (mut glide, mut down) = (Scroll::new(at(-9000.), place(100.), place(100.)), false);
    Box::new(move |on, ms| {
        if on != down {
            down = on;
            let to = place(if on { 500. } else { 100. });
            glide = Scroll::new(at(ms), glide.sample(at(ms)).0, to);
        }
        Some(glide.sample(at(ms)).0.y)
    })
}

#[test]
fn queued_downloads_change_places_and_lists_scroll_to_the_focus() {
    rows! {
        // A slot is 152 high. On the way back the slot changes and the card stays where it was.
        "moved card" 220. QUART BOX, queue("a") => |p| 152. * (1. - p), back: By(|q| -103.9 * (1. - q));
        "card it passes" 220. QUART BOX, queue("c")
            => |p| -152. * (1. - p), back: By(|q| 103.9 * (1. - q));
        "scroll" 220. CUBIC BOX, Box::new(scroll) => |p| 100. + 400. * p;
    }
}
