//! Helpers shared by the headless tests: fixture art, the app painted on tiny-skia, the texts of a
//! view, and the frames a widget drew.
use crate::app::App;
use crate::tokens;
use crate::window::SIZE;
use base64::Engine as _;
use iced::advanced::{
    Layout, Renderer as _, Shell, graphics, layout,
    overlay::Nested,
    renderer::Headless,
    widget::{Id, Operation, Tree, operation},
};
use iced::window::{self, RedrawRequest};
use iced::{Element, Event, Rectangle, Renderer, Size, Vector, keyboard, mouse};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

pub(crate) fn png(img: &image::RgbaImage) -> String {
    let mut bytes = Vec::new();
    img.write_to(
        &mut std::io::Cursor::new(&mut bytes),
        image::ImageFormat::Png,
    )
    .unwrap();
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

/// A colourful cover, so grey, shade and sweep are easy to tell apart: 2:3 (Steam) for an
/// even hue, 3:4 (Epic) for an odd one.
pub(crate) fn cover(hue: u8) -> String {
    let (w, h) = if hue.is_multiple_of(2) {
        (200, 300)
    } else {
        (225, 300)
    };
    png(&image::RgbaImage::from_fn(w, h, |x, y| {
        let a = (x * 255 / w) as u8;
        let b = (y * 255 / h) as u8;
        match hue % 3 {
            0 => image::Rgba([230, a, b, 255]),
            1 => image::Rgba([a, 200, 255 - b, 255]),
            _ => image::Rgba([b, a / 2, 240, 255]),
        }
    }))
}

/// A dark wide logo with gaps, so its glow shows.
pub(crate) fn logo() -> crate::ui::cover::Art {
    let img = image::RgbaImage::from_fn(400, 120, |x, y| {
        let bar = (x / 40) % 2 == 0 && (10..110).contains(&y);
        image::Rgba(if bar { [20, 20, 24, 255] } else { [0, 0, 0, 0] })
    });
    crate::ui::cover::Art::Image(iced::widget::image::Handle::from_rgba(
        img.width(),
        img.height(),
        img.into_raw(),
    ))
}

pub(crate) fn paint(app: &App, path: &str) {
    paint_after(app, path, Duration::from_secs(6));
}

/// `paint` with the last redraw `after` the first, so looping motion shows that phase.
pub(crate) fn paint_after(app: &App, path: &str, after: Duration) {
    paint_scrolled(app, path, after, None);
}

/// `paint_after` at the app's own window size, with one scrollable moved down first.
pub(crate) fn paint_scrolled(
    app: &App,
    path: &str,
    after: Duration,
    scroll: Option<(&'static str, f32)>,
) {
    let (size, bytes) = pixels(app, after, scroll);
    image::save_buffer(
        path,
        &bytes,
        size.width,
        size.height,
        image::ColorType::Rgba8,
    )
    .unwrap();
}

/// What `paint_scrolled` saves, as RGBA rows.
pub(crate) fn pixels(
    app: &App,
    after: Duration,
    scroll: Option<(&'static str, f32)>,
) -> (Size<u32>, Vec<u8>) {
    crate::shell::ground::prepare();
    let size = app.window_size;
    let mut view = app.view();
    let mut renderer = iced::futures::executor::block_on(Renderer::new(
        tokens::FONT,
        iced::Pixels(tokens::TYPE_16),
        Some("tiny-skia"),
    ))
    .unwrap();
    let mut tree = Tree::new(&view);
    let node =
        view.as_widget_mut()
            .layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, size));
    let layout = Layout::new(&node);
    if let Some((id, y)) = scroll {
        use iced::advanced::widget::operation::{black_box, scrollable};
        let offset = scrollable::AbsoluteOffset {
            x: Some(0.),
            y: Some(y),
        };
        let mut operation = scrollable::scroll_to::<()>(id.into(), offset);
        let widget = view.as_widget_mut();
        widget.operate(&mut tree, layout, &renderer, &mut black_box(&mut operation));
    }
    let rect = Rectangle::with_size(size);
    let start = Instant::now();
    for time in [start, start + after] {
        view.as_widget_mut().update(
            &mut tree,
            &iced::Event::Window(iced::window::Event::RedrawRequested(time)),
            layout,
            mouse::Cursor::Unavailable,
            &renderer,
            &mut iced::advanced::clipboard::Null,
            &mut iced::advanced::Shell::new(&mut vec![]),
            &rect,
        );
    }
    // The sweep bakes on a worker thread; draw once it has landed.
    crate::ui::sweep::wait_idle();
    view.as_widget().draw(
        &tree,
        &mut renderer,
        &app.theme(),
        &Default::default(),
        layout,
        mouse::Cursor::Unavailable,
        &rect,
    );
    let pixels = Size::new(size.width as u32, size.height as u32);
    let bytes = renderer.screenshot(pixels, 1., tokens::DARK.bg);
    (pixels, bytes)
}

thread_local! {
    /// The next frame the last picture's widgets asked for. Without one, the window would stand
    /// still in the middle of the motion. Empty where the app keeps the clock, not the widget.
    pub(crate) static NEXT: Cell<Option<RedrawRequest>> = const { Cell::new(None) };
}

/// `ms` from one moment for every test, at the earliest nine seconds before it.
pub(crate) fn at(ms: f32) -> Instant {
    static ZERO: LazyLock<Instant> = LazyLock::new(Instant::now);
    // Whole microseconds, so that 260 ms are over after 260 ms and not a hair later.
    *ZERO + Duration::from_micros(((60_000. + f64::from(ms)) * 1000.).round() as u64)
}

/// A window without a screen: the widget tree lives on between frames.
pub(crate) struct Stage {
    pub renderer: Renderer,
    tree: Tree,
    size: Size,
    pub theme: iced::Theme,
    /// Pixels of the picture for one of the window.
    pub scale: f32,
}

pub(crate) struct Shot(pub image::RgbaImage);

/// What an app asks of its widgets: scroll there, take the caret.
pub(crate) type Asked = Box<dyn Operation>;

impl Stage {
    pub fn new(size: Size) -> Self {
        crate::shell::ground::prepare();
        let text = iced::Pixels(tokens::TYPE_16);
        // `MYGS_GALLERY_RENDERER=wgpu` draws the pictures as the app does on a graphics card.
        let backend = std::env::var("MYGS_GALLERY_RENDERER");
        let backend = backend.as_deref().unwrap_or("tiny-skia");
        let renderer = <Renderer as Headless>::new(tokens::FONT, text, Some(backend));
        Self {
            renderer: iced::futures::executor::block_on(renderer).unwrap(),
            tree: Tree::empty(),
            size,
            theme: iced::Theme::Dark,
            scale: 1.,
        }
    }

    pub fn themed(mut self, theme: iced::Theme) -> Self {
        self.theme = theme;
        self
    }

    pub fn shot<M>(&mut self, view: Element<'_, M>, ms: f32, touch: Option<mouse::Event>) -> Shot {
        let cursor = match touch {
            None | Some(mouse::Event::CursorLeft) => mouse::Cursor::Unavailable,
            _ => mouse::Cursor::Available(Rectangle::with_size(self.size).center()),
        };
        self.frame(view, &[ms], touch, cursor, &mut [])
    }

    /// What the widgets of `view` send for a press or a release of the mouse at `at`. What was
    /// pressed is remembered for the next view, as in the window.
    pub fn mouse<M>(&mut self, view: Element<'_, M>, down: bool, at: iced::Point) -> Vec<M> {
        let left = mouse::Button::Left;
        let event = Event::Mouse(if down {
            mouse::Event::ButtonPressed(left)
        } else {
            mouse::Event::ButtonReleased(left)
        });
        self.send(view, event, mouse::Cursor::Available(at))
    }

    /// What the widgets of `view` send for a key that types `text`.
    pub fn key<M>(&mut self, view: Element<'_, M>, key: keyboard::Key, text: &str) -> Vec<M> {
        let event = Event::Keyboard(keyboard::Event::KeyPressed {
            modified_key: key.clone(),
            key,
            physical_key: keyboard::key::Physical::Unidentified(
                keyboard::key::NativeCode::Unidentified,
            ),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: (!text.is_empty()).then(|| text.into()),
            repeat: false,
        });
        self.send(view, event, mouse::Cursor::Unavailable)
    }

    fn send<M>(&mut self, mut view: Element<'_, M>, event: Event, cursor: mouse::Cursor) -> Vec<M> {
        self.tree.diff(&view);
        let (whole, tree) = (Rectangle::with_size(self.size), &mut self.tree);
        let limits = layout::Limits::new(Size::ZERO, self.size);
        let widget = view.as_widget_mut();
        let node = widget.layout(tree, &self.renderer, &limits);
        let mut messages = vec![];
        let (mut shell, clip) = (
            Shell::new(&mut messages),
            &mut iced::advanced::clipboard::Null,
        );
        widget.update(
            tree,
            &event,
            Layout::new(&node),
            cursor,
            &self.renderer,
            clip,
            &mut shell,
            &whole,
        );
        messages
    }

    /// One picture of `view`, drawn after a redraw at each of `times`, with its overlays.
    pub fn frame<M>(
        &mut self,
        mut view: Element<'_, M>,
        times: &[f32],
        touch: Option<mouse::Event>,
        cursor: mouse::Cursor,
        asked: &mut [Asked],
    ) -> Shot {
        let Self {
            renderer,
            tree,
            size,
            theme,
            scale,
        } = self;
        let (size, whole) = (*size, Rectangle::with_size(*size));
        let limits = layout::Limits::new(Size::ZERO, size);
        renderer.reset(whole);
        tree.diff(&view);
        let mut node = view.as_widget_mut().layout(tree, renderer, &limits);
        for operation in asked {
            let (widget, mut scrolls) = (view.as_widget_mut(), Scrolls(operation.as_mut()));
            widget.operate(tree, Layout::new(&node), renderer, &mut scrolls);
        }
        let clip = &mut iced::advanced::clipboard::Null;
        let redraw = |ms: &f32| Event::Window(window::Event::RedrawRequested(at(*ms)));
        let events = touch.map(Event::Mouse).into_iter();
        for event in events.chain(times.iter().map(redraw)) {
            let mut messages = vec![];
            let mut shell = Shell::new(&mut messages);
            let (layout, widget) = (Layout::new(&node), view.as_widget_mut());
            if let Some(over) = widget.overlay(tree, layout, renderer, &whole, Vector::ZERO) {
                let mut over = Nested::new(over);
                let node = over.layout(renderer, size);
                over.update(
                    &event,
                    Layout::new(&node),
                    cursor,
                    renderer,
                    clip,
                    &mut shell,
                );
            }
            widget.update(
                tree, &event, layout, cursor, renderer, clip, &mut shell, &whole,
            );
            NEXT.set(Some(shell.redraw_request()));
            if shell.is_layout_invalid() {
                node = view.as_widget_mut().layout(tree, renderer, &limits);
            }
        }
        // The sweep bakes on a worker thread; draw once it has landed.
        crate::ui::sweep::wait_idle();
        let layout = Layout::new(&node);
        // As the window has it: text without a colour of its own takes the theme's.
        let style = iced::advanced::renderer::Style {
            text_color: theme.palette().text,
        };
        let widget = view.as_widget_mut();
        widget.draw(tree, renderer, theme, &style, layout, cursor, &whole);
        if let Some(over) = widget.overlay(tree, layout, renderer, &whole, Vector::ZERO) {
            let mut over = Nested::new(over);
            let node = over.layout(renderer, size);
            over.draw(renderer, theme, &style, Layout::new(&node), cursor);
        }
        let [width, height] = [size.width, size.height].map(|v| (v * *scale) as u32);
        let bytes = renderer.screenshot(Size::new(width, height), *scale, tokens::DARK.bg);
        Shot(image::RgbaImage::from_raw(width, height, bytes).unwrap())
    }
}

/// Where an app's own scrolls land. The caret stays out: it blinks by the real clock.
struct Scrolls<'a>(&'a mut dyn Operation);
impl Operation for Scrolls<'_> {
    fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn Operation)) {
        f(self)
    }
    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content: Rectangle,
        translation: Vector,
        state: &mut dyn operation::Scrollable,
    ) {
        self.0.scrollable(id, bounds, content, translation, state);
    }
}

/// Where the control with this focus key is drawn.
struct Find<'a> {
    key: &'a str,
    /// Its place, and what the scrollables around it leave to be seen.
    found: Option<(Rectangle, Rectangle)>,
    clip: Rectangle,
    inside: Option<Rectangle>,
    /// How far the scrollables around it, and the one just met, have moved it.
    shift: Vector,
    next: Vector,
}
impl Operation for Find<'_> {
    fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn Operation)) {
        let before = (self.shift, self.clip);
        if let Some(area) = self.inside.take() {
            self.clip = (self.clip.intersection(&area)).unwrap_or_default();
        }
        self.shift += std::mem::take(&mut self.next);
        f(self);
        (self.shift, self.clip) = before;
    }
    fn scrollable(
        &mut self,
        _: Option<&Id>,
        bounds: Rectangle,
        _: Rectangle,
        translation: Vector,
        _: &mut dyn operation::Scrollable,
    ) {
        self.inside = Some(bounds - self.shift);
        self.next = translation;
    }
    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if self.found.is_none() && id == Some(&Id::from(self.key.to_owned())) {
            self.found = Some((bounds - self.shift, self.clip));
        }
    }
    fn custom(&mut self, _: Option<&Id>, bounds: Rectangle, state: &mut dyn std::any::Any) {
        let spec = state.downcast_ref::<crate::accessibility::Spec>();
        if self.found.is_none() && spec.is_some_and(|s| s.key.as_deref() == Some(self.key)) {
            self.found = Some((bounds - self.shift, self.clip));
        }
    }
}

impl Stage {
    /// The control with this focus key, in a view built with accessibility, or the container with
    /// this id.
    pub fn find<M>(&mut self, view: Element<'_, M>, key: &str) -> Option<Rectangle> {
        self.sight(view, key).map(|(place, _)| place)
    }

    /// Its place as `find` has it, and the part of the window it can be seen in.
    pub fn sight<M>(
        &mut self,
        mut view: Element<'_, M>,
        key: &str,
    ) -> Option<(Rectangle, Rectangle)> {
        self.tree.diff(&view);
        let limits = layout::Limits::new(Size::ZERO, self.size);
        let widget = view.as_widget_mut();
        let node = widget.layout(&mut self.tree, &self.renderer, &limits);
        let mut find = Find {
            key,
            found: None,
            clip: Rectangle::with_size(self.size),
            inside: None,
            shift: Vector::ZERO,
            next: Vector::ZERO,
        };
        let layout = Layout::new(&node);
        widget.operate(&mut self.tree, layout, &self.renderer, &mut find);
        find.found
    }
}

/// Loads every face the app has before the first test starts. Tests run side by side: a face that
/// comes later changes what the others measure. No test has to ask for it, so none can forget.
#[used]
// SAFETY: the C library runs it once, before `main` and its threads; it only fills iced's fonts.
#[unsafe(link_section = ".init_array")]
static FONTS: extern "C" fn() = {
    extern "C" fn load() {
        for face in tokens::FONT_FILES {
            graphics::text::font_system()
                .write()
                .unwrap()
                .load_font(Cow::Borrowed(face));
        }
        // About's own faces come when it is first measured.
        crate::views::settings::about::credits::widths();
    }
    load
};

#[test]
fn no_test_finds_other_fonts_than_the_app_has() {
    let mut system = graphics::text::font_system().write().unwrap();
    let before = system.version();
    for face in tokens::FONT_FILES {
        system.load_font(Cow::Borrowed(face));
    }
    assert!(system.version() == before, "a face came late");
}

/// Every text an element lays out, in tree order, headless on tiny-skia at the window size of the pictures.
pub(crate) fn texts<M>(mut element: Element<'_, M>) -> Vec<String> {
    struct Words(Vec<String>);
    impl Operation for Words {
        fn traverse(&mut self, f: &mut dyn FnMut(&mut dyn Operation)) {
            f(self)
        }
        fn text(&mut self, _: Option<&Id>, _: Rectangle, label: &str) {
            self.0.push(label.to_owned());
        }
    }
    let renderer = iced::futures::executor::block_on(<Renderer as Headless>::new(
        tokens::FONT,
        iced::Pixels(tokens::TYPE_16),
        Some("tiny-skia"),
    ))
    .expect("the tiny-skia renderer needs no GPU");
    let mut tree = Tree::new(&element);
    let limits = layout::Limits::new(Size::ZERO, SIZE);
    let node = element
        .as_widget_mut()
        .layout(&mut tree, &renderer, &limits);
    let mut words = Words(vec![]);
    element
        .as_widget_mut()
        .operate(&mut tree, Layout::new(&node), &renderer, &mut words);
    words.0
}

thread_local! {
    static SAMPLES: RefCell<Option<Vec<Value>>> = const { RefCell::new(None) };
}

/// Notes how `role` was drawn, while `recorded` runs.
pub(crate) fn sample(role: &str, opacity: f32) {
    SAMPLES.with_borrow_mut(|active| {
        if let Some(v) = active {
            v.push(json!({"role": role, "opacity": opacity}));
        }
    });
}

/// The samples drawn while `draw` runs, for a unit test.
pub(crate) fn recorded(draw: impl FnOnce()) -> Vec<Value> {
    SAMPLES.replace(Some(vec![]));
    draw();
    SAMPLES.take().unwrap_or_default()
}

/// What a click at `at` sends, the layers that float above the page included.
pub(crate) fn click<M>(mut view: Element<'_, M>, size: Size, at: iced::Point) -> Vec<M> {
    use iced::advanced::{Shell, clipboard};
    use mouse::{Button::Left, Event::*};
    let renderer = <Renderer as Headless>::new(
        tokens::FONT,
        iced::Pixels(tokens::TYPE_16),
        Some("tiny-skia"),
    );
    let renderer = iced::futures::executor::block_on(renderer).unwrap();
    let (whole, cursor) = (Rectangle::with_size(size), mouse::Cursor::Available(at));
    let mut tree = Tree::new(&view);
    let limits = layout::Limits::new(Size::ZERO, size);
    let node = view.as_widget_mut().layout(&mut tree, &renderer, &limits);
    let layout = Layout::new(&node);
    let mut messages = vec![];
    for event in [ButtonPressed(Left), ButtonReleased(Left)].map(iced::Event::Mouse) {
        let mut shell = Shell::new(&mut messages);
        let clip = &mut clipboard::Null;
        let widget = view.as_widget_mut();
        if let Some(mut over) =
            widget.overlay(&mut tree, layout, &renderer, &whole, iced::Vector::ZERO)
        {
            let over = over.as_overlay_mut();
            let node = over.layout(&renderer, size);
            over.update(
                &event,
                Layout::new(&node),
                cursor,
                &renderer,
                clip,
                &mut shell,
            );
        }
        if !shell.is_event_captured() {
            view.as_widget_mut().update(
                &mut tree, &event, layout, cursor, &renderer, clip, &mut shell, &whole,
            );
        }
    }
    messages
}

/// Picks below a number, the same ones for the same seed (SplitMix64).
pub(crate) fn picks(seed: u64) -> impl FnMut(usize) -> usize {
    let mut state = seed;
    move |below| {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % below as u64) as usize
    }
}
