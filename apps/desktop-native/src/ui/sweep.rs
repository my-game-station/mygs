//! The download clock on a cover (`.cover.clock` in `Library.svelte`): the art is grey and
//! dark, and its colour sweeps in clockwise from 12 o'clock with the progress. The sweep
//! glides linearly from one Library read to the next, through iced's Animation.
use super::motion::Tween;
use crate::tokens;
use ::image::{RgbaImage, imageops::FilterType};
use iced::advanced::image::{Handle, Id, Image, Renderer as _};
use iced::advanced::{
    Clipboard, Layout, Renderer as _, Shell, Widget, layout, mouse, renderer,
    widget::{Tree, tree},
};
use iced::{Element, Event, Length, Rectangle, Size};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The baked raster is this many pixels per logical pixel, so HiDPI edges stay sharp.
const DENSITY: f32 = 2.;
/// Sweep positions per turn: a new raster only when the wedge moves 1%.
const STEPS: f32 = 100.;
/// While gliding, a tile bakes at most this often; the resting value always bakes.
const BAKE_EVERY: Duration = Duration::from_millis(200);
/// A cover drawn this lately is on screen: its raster stays, however many there are.
const IN_USE: Duration = Duration::from_secs(5);

/// `content` is the plain cover; the clock is drawn over it, so an icon keeps its ground.
pub fn sweep<'a, M: 'a>(
    content: Element<'a, M>,
    art: Handle,
    fraction: f32,
    held: bool,
    contain: bool,
) -> Element<'a, M> {
    Element::new(Sweep {
        content,
        art,
        fraction: fraction.clamp(0., 1.),
        held,
        contain,
    })
}

struct Sweep<'a, M> {
    content: Element<'a, M>,
    art: Handle,
    fraction: f32,
    held: bool,
    contain: bool,
}

struct State(Tween);

impl<M> Widget<M, iced::Theme, iced::Renderer> for Sweep<'_, M> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(State(Tween::at(self.fraction)))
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
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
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
        if let Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            let glide = if super::motion::is_reduced() {
                Duration::ZERO
            } else {
                tokens::COVER_GLIDE
            };
            let State(tween) = tree.state.downcast_mut::<State>();
            let moving = tween.sample(*now, self.fraction, glide, true);
            let settled = (tween.value - self.fraction).abs() < 1e-4;
            // A screen ahead as well, so a cover scrolled to is ready.
            let near = layout
                .bounds()
                .intersects(&viewport.expand(viewport.height));
            let baking = near
                && ensure(
                    &self.art,
                    raster(layout.bounds()),
                    tween.value,
                    settled,
                    self.held,
                    self.contain,
                );
            if moving || baking {
                shell.request_redraw();
            }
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
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
        let b = layout.bounds();
        let Some(seen) = b.intersection(viewport) else {
            return;
        };
        // Its own layer: a cover drawn in nested layers would otherwise paint over it.
        renderer.with_layer(seen, |renderer| {
            match shown(&self.art, raster(b), self.held) {
                Some(handle) => renderer.draw_image(Image::new(handle), b, seen),
                // Until the first bake lands, a plain shade keeps the colour from flashing.
                None => renderer.fill_quad(
                    renderer::Quad {
                        bounds: b,
                        border: iced::border::rounded(tokens::art_corner(b.width, b.height)),
                        ..Default::default()
                    },
                    tokens::COVER_DIM_SHADE,
                ),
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
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }
}

/// The raster size for a cover's bounds.
fn raster(b: Rectangle) -> (u32, u32) {
    (
        (b.width * DENSITY).round() as u32,
        (b.height * DENSITY).round() as u32,
    )
}

struct Base {
    id: Id,
    size: (u32, u32),
    contain: bool,
    image: Arc<RgbaImage>,
    used: Instant,
}
struct Baked {
    id: Id,
    size: (u32, u32),
    step: u32,
    held: bool,
    /// None: the art can't be read, which another try would not change.
    handle: Option<Handle>,
    at: Instant,
    used: Instant,
}

/// Past `keep` entries, the longest unused go; one in use never does.
fn trim<T>(entries: &mut Vec<T>, keep: usize, used: impl Fn(&T) -> Instant) {
    while entries.len() > keep
        && let Some(oldest) = (0..entries.len()).min_by_key(|i| used(&entries[*i]))
        && used(&entries[oldest]).elapsed() > IN_USE
    {
        entries.remove(oldest);
    }
}

/// Fitted covers, finished rasters and the tiles a worker is baking now.
struct Cache {
    bases: Vec<Base>,
    baked: Vec<Baked>,
    pending: Vec<(Id, (u32, u32))>,
}
static CACHE: Mutex<Cache> = Mutex::new(Cache {
    bases: Vec::new(),
    baked: Vec::new(),
    pending: Vec::new(),
});

fn cache() -> std::sync::MutexGuard<'static, Cache> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The raster a tile draws now: the last one baked for this cover and size, any step.
fn shown(art: &Handle, size: (u32, u32), held: bool) -> Option<Handle> {
    let id = art.id();
    cache()
        .baked
        .iter()
        .find(|b| b.id == id && b.size == size && b.held == held)
        .and_then(|b| b.handle.clone())
}

// shortcut: a CPU bake on a worker thread per 1% step, at most every BAKE_EVERY per tile while
// gliding; move it to a wgsl pass beside ui/composite if many covers download at once.
/// Starts a bake off the UI thread when the drawn raster is stale; true while this tile has
/// one running, so the caller keeps redrawing until it lands.
fn ensure(
    art: &Handle,
    size: (u32, u32),
    fraction: f32,
    settled: bool,
    held: bool,
    contain: bool,
) -> bool {
    if size.0 == 0 || size.1 == 0 {
        return false;
    }
    let step = (fraction * STEPS).round() as u32;
    let id = art.id();
    let mut c = cache();
    let now = Instant::now();
    for base in c.bases.iter_mut().filter(|b| b.id == id && b.size == size) {
        base.used = now;
    }
    let mut fresh = false;
    for baked in c.baked.iter_mut().filter(|b| b.id == id && b.size == size) {
        baked.used = now;
        fresh |= baked.held == held
            && (baked.step == step || (!settled && baked.at.elapsed() < BAKE_EVERY));
    }
    if c.pending.contains(&(id, size)) {
        return true;
    }
    if fresh {
        return false;
    }
    c.pending.push((id, size));
    drop(c);
    let art = art.clone();
    std::thread::spawn(move || {
        let handle = bake(&art, size, step, held, contain);
        let mut c = cache();
        c.pending.retain(|p| *p != (id, size));
        // One raster per tile: the previous step of this cover is no longer drawn.
        c.baked.retain(|b| !(b.id == id && b.size == size));
        let at = Instant::now();
        c.baked.push(Baked {
            id,
            size,
            step,
            held,
            handle,
            at,
            used: at,
        });
        trim(&mut c.baked, 16, |b| b.used);
    });
    true
}

fn bake(art: &Handle, size: (u32, u32), step: u32, held: bool, contain: bool) -> Option<Handle> {
    let id = art.id();
    let cached = cache()
        .bases
        .iter()
        .find(|b| b.id == id && b.size == size && b.contain == contain)
        .map(|b| b.image.clone());
    let base = match cached {
        Some(base) => base,
        None => {
            let base = Arc::new(fit(art, size, contain)?);
            let mut c = cache();
            c.bases.push(Base {
                id,
                size,
                contain,
                image: base.clone(),
                used: Instant::now(),
            });
            trim(&mut c.bases, 8, |b| b.used);
            base
        }
    };
    let out = clock(
        &base,
        step as f32 / STEPS,
        held,
        tokens::art_corner(size.0 as f32, size.1 as f32),
    );
    Some(Handle::from_rgba(out.width(), out.height(), out.into_raw()))
}

/// The art decoded and fitted to the raster: contained for an icon, else cropped to fill.
fn fit(art: &Handle, size: (u32, u32), contain: bool) -> Option<RgbaImage> {
    let source = match art {
        Handle::Bytes(_, bytes) => ::image::load_from_memory(bytes).ok()?,
        Handle::Rgba {
            width,
            height,
            pixels,
            ..
        } => ::image::DynamicImage::ImageRgba8(RgbaImage::from_raw(
            *width,
            *height,
            pixels.to_vec(),
        )?),
        _ => return None,
    };
    Some(if contain {
        let inner = source
            .resize(size.0, size.1, FilterType::Triangle)
            .into_rgba8();
        let mut out = RgbaImage::new(size.0, size.1);
        ::image::imageops::overlay(
            &mut out,
            &inner,
            ((size.0 - inner.width()) / 2).into(),
            ((size.1 - inner.height()) / 2).into(),
        );
        out
    } else {
        source
            .resize_to_fill(size.0, size.1, FilterType::Triangle)
            .into_rgba8()
    })
}

/// Blocks until no bake is running (headless snapshots and tests).
#[cfg(test)]
pub(crate) fn wait_idle() {
    while !cache().pending.is_empty() {
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Grey (`grayscale(1) brightness(.45)`) outside the wedge, the art's colour inside it
/// (`brightness(.7)` while paused or failed), corners rounded to `radius` raster pixels.
pub(crate) fn clock(base: &RgbaImage, fraction: f32, held: bool, radius: f32) -> RgbaImage {
    let (w, h) = (base.width() as f32, base.height() as f32);
    let (cx, cy) = (w / 2., h / 2.);
    let turn = fraction * std::f32::consts::TAU;
    let colour = if held { tokens::SWEEP_HELD } else { 1. };
    RgbaImage::from_fn(base.width(), base.height(), |x, y| {
        let [r, g, b, a] = base.get_pixel(x, y).0;
        let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
        // Clockwise from 12 o'clock, 0 to TAU.
        let angle = dx.atan2(-dy).rem_euclid(std::f32::consts::TAU);
        let reach = dx.hypot(dy).max(1.);
        // One raster pixel of soft edge along both sides of the wedge.
        let inside = if fraction >= 1. {
            1.
        } else {
            ((turn - angle) * reach + 0.5).clamp(0., 1.) * (angle * reach + 0.5).clamp(0., 1.)
        };
        let grey = (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) * tokens::SWEEP_GREY;
        let mix = |c: u8| (grey + (c as f32 * colour - grey) * inside).round() as u8;
        let ex = (x as f32 + 0.5 - cx).abs() - cx + radius;
        let ey = (y as f32 + 0.5 - cy).abs() - cy + radius;
        let distance = ex.max(0.).hypot(ey.max(0.)) + ex.max(ey).min(0.) - radius;
        let corner = (0.5 - distance).clamp(0., 1.);
        ::image::Rgba([mix(r), mix(g), mix(b), (a as f32 * corner).round() as u8])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_sweeps_clockwise_from_twelve_and_the_rest_is_dark_grey() {
        let base = RgbaImage::from_pixel(40, 60, ::image::Rgba([200, 40, 40, 255]));
        let quarter = clock(&base, 0.25, false, 0.);
        assert_eq!(quarter.get_pixel(30, 10).0, [200, 40, 40, 255]);
        let [r, g, b, _] = quarter.get_pixel(10, 50).0;
        assert_eq!((r, g), (g, b));
        assert!(r < 40);
        // Top left is the end of the turn, still grey at a quarter.
        assert_eq!(quarter.get_pixel(10, 10).0[0], r);
        let held = clock(&base, 0.25, true, 0.);
        assert_eq!(held.get_pixel(30, 10).0[0], 140);
        let full = clock(&base, 1., false, 0.);
        assert_eq!(full.get_pixel(10, 10).0, [200, 40, 40, 255]);
        let none = clock(&base, 0., false, 0.);
        assert_eq!(none.get_pixel(30, 10).0[0], r);
    }

    #[test]
    fn a_glide_bakes_once_per_interval_off_the_ui_thread_and_the_rest_always_bakes() {
        let art = Handle::from_rgba(4, 6, vec![200; 96]);
        let size = (4, 6);
        assert!(shown(&art, size, false).is_none());
        assert!(
            ensure(&art, size, 0.1, false, false, false),
            "a bake starts"
        );
        wait_idle();
        let first = shown(&art, size, false).unwrap();
        // `wait_idle` waits for the bakes of other tests too: this one stays inside its interval.
        for baked in cache().baked.iter_mut().filter(|b| b.id == art.id()) {
            baked.at = Instant::now() + Duration::from_secs(60);
        }
        assert!(
            !ensure(&art, size, 0.3, false, false, false),
            "a new step inside the interval reuses the raster"
        );
        assert!(ensure(&art, size, 0.3, true, false, false));
        wait_idle();
        let rest = shown(&art, size, false).unwrap();
        assert_ne!(first.id(), rest.id());
        assert!(
            !ensure(&art, size, 0.304, true, false, false),
            "within 1% nothing is baked again"
        );
    }

    #[test]
    fn covers_on_screen_settle_however_many_there_are() {
        let covers: Vec<_> = (0..40)
            .map(|_| Handle::from_rgba(4, 6, vec![90; 96]))
            .collect();
        let frame = || {
            let baking = |art: &Handle| ensure(art, (4, 6), 0.5, true, false, false);
            let count = covers.iter().filter(|art| baking(art)).count();
            wait_idle();
            count
        };
        assert_eq!(frame(), covers.len());
        assert_eq!(frame(), 0, "every raster is kept");
        assert!(covers.iter().all(|art| shown(art, (4, 6), false).is_some()));
    }

    #[test]
    fn art_that_cannot_be_read_is_tried_once() {
        let art = Handle::from_bytes(vec![0_u8; 16]);
        assert!(ensure(&art, (4, 6), 0.5, true, false, false));
        wait_idle();
        assert!(!ensure(&art, (4, 6), 0.5, true, false, false));
        assert!(shown(&art, (4, 6), false).is_none());
    }

    #[test]
    fn only_entries_out_of_use_leave_a_full_cache() {
        let now = Instant::now();
        let old = now.checked_sub(IN_USE * 2).unwrap();
        let mut entries = vec![(1, now), (2, old), (3, now), (4, now)];
        trim(&mut entries, 2, |e| e.1);
        assert_eq!(entries, [(1, now), (3, now), (4, now)]);
    }

    #[test]
    fn corners_are_cut_with_a_soft_edge() {
        let base = RgbaImage::from_pixel(40, 60, ::image::Rgba([255; 4]));
        let out = clock(&base, 1., false, 8.);
        assert_eq!(out.get_pixel(0, 0).0[3], 0);
        assert_eq!(out.get_pixel(20, 30).0[3], 255);
        assert!(
            (1..255).contains(&out.get_pixel(1, 3).0[3])
                || (1..255).contains(&out.get_pixel(3, 1).0[3])
        );
    }
}

#[test]
fn a_cover_scrolled_out_in_part_is_drawn_only_in_its_list() {
    use crate::test_support::{Asked, Stage};
    use iced::advanced::widget::operation::scrollable::{AbsoluteOffset, scroll_to};
    use iced::widget::{Space, column, container, scrollable};
    let art = Handle::from_rgba(1, 1, vec![255, 0, 0, 255]);
    let (size, list) = (Size::new(200., 400.), "list");
    let cover = |art: &Handle| {
        let ground = Space::new().width(100.).height(200.).into();
        sweep::<()>(ground, art.clone(), 1., false, false)
    };
    let page = || -> Element<'static, ()> {
        let rows = column![cover(&art), Space::new().height(600.)];
        let rows = scrollable(rows).id(list).height(200.);
        container(rows)
            .padding(iced::Padding::ZERO.top(100.))
            .into()
    };
    let half = AbsoluteOffset {
        x: Some(0.),
        y: Some(100.),
    };
    let mut asked: [Asked; 1] = [Box::new(scroll_to::<()>(list.into(), half))];
    let mut stage = Stage::new(size);
    let nowhere = mouse::Cursor::Unavailable;
    let shot = stage.frame(page(), &[0., 6000.], None, nowhere, &mut asked);
    let red = |y| shot.0.get_pixel(50, y).0[0] > 200;
    assert!(red(150), "the part in the list");
    assert!(!red(50), "over what stands above the list");
}
