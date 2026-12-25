//! Keep the visible backdrop until the settled game's texture is ready.
use super::*;
use crate::shell::ground::shade;
use iced::Degrees;
use iced::widget::{Space, image, stack, svg};
use iced_runtime::image::Allocation;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const REST: Duration = Duration::from_millis(180);
// The backdrop is dimmed and sits behind the tiles. Bound the worker upload
// and its dedicated atlas even when the source or display is 4K.
const EDGE: u32 = 960;
const CACHE_SIZE: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    game: String,
    aspect: u32,
}

#[derive(Clone, Debug)]
pub enum Reply<T> {
    Ready(T),
    Missing,
    Retry,
}

#[derive(Debug, Default)]
pub struct Ambient {
    wanted: Option<(String, u32)>,
    generation: u64,
    rested: bool,
    target: Option<Key>,
    /// The target's read failed.
    failed: bool,
    queue: VecDeque<Key>,
    pending: Option<(Key, bool)>,
    cache: VecDeque<(Key, Option<Allocation>)>,
    front: Option<Allocation>,
    /// The game `front` is of.
    shown: Option<String>,
    back: Option<Allocation>,
    fade: Option<iced::Animation<bool>>,
    progress: f32,
    #[cfg(feature = "frame-benchmark")]
    fixture: Option<benchmark::Fixture>,
}

impl Ambient {
    /// Which pictures are drawn, and whether one is still coming in.
    pub fn shown(&self) -> impl std::hash::Hash {
        let front = self.front.as_ref().map(|art| art.handle().id());
        (front, self.fade.is_some())
    }
    pub(super) fn target_game(&self) -> Option<&str> {
        Some(&self.target.as_ref()?.game)
    }
}

#[derive(Clone, Debug)]
pub enum Event {
    Rest(u64),
    Prepared(Key, Reply<image::Handle>),
    Ready(Key, Reply<Allocation>),
    Frame(Instant),
}

fn message(event: Event) -> Message {
    Message::Library(Msg::Ambient(event))
}

pub fn sync(app: &mut App) -> Task<Message> {
    let aspect =
        (32. * app.window_size.width.max(1.) / app.window_size.height.max(1.)).round() as u32;
    let wanted = app
        .route
        .selected
        .clone()
        .or_else(|| {
            app.route
                .on_shelf()
                .then(|| app.library.focused.clone())
                .flatten()
        })
        .map(|key| (key, aspect.max(1)));
    let a = &mut app.covers.ambient;
    if a.wanted == wanted {
        return Task::none();
    }
    a.wanted = wanted.clone();
    a.generation += 1;
    a.rested = false;
    a.queue.clear();
    a.target = None;
    a.failed = false;
    let Some((key, aspect)) = wanted else {
        reveal(app);
        return Task::none();
    };

    let keys = if app.route.selected.is_some() {
        vec![key]
    } else {
        let titles = shelf(app);
        let Some(at) = titles.iter().position(|title| title.key == key) else {
            return Task::none();
        };
        [Some(at), at.checked_add(1), at.checked_sub(1)]
            .into_iter()
            .flatten()
            .filter_map(|index| titles.get(index))
            .map(|title| app.library.games[title.first].key())
            .collect()
    };
    let a = &mut app.covers.ambient;
    for game in keys {
        let key = Key { game, aspect };
        if a.target.is_none() {
            a.target = Some(key.clone());
        }
        if let Some(index) = a.cache.iter().position(|(cached, _)| *cached == key) {
            let entry = a.cache.remove(index).unwrap();
            a.cache.push_back(entry);
        } else if !a
            .pending
            .as_ref()
            .is_some_and(|(pending, invalidated)| *pending == key && !invalidated)
        {
            a.queue.push_back(key);
        }
    }
    let generation = a.generation;
    #[cfg(feature = "frame-benchmark")]
    if let Some(fixture) = &mut a.fixture {
        fixture.deadline = Some((Instant::now() + REST, generation));
        return pump(app);
    }
    Task::batch([
        pump(app),
        Task::perform(async move { tokio::time::sleep(REST).await }, move |_| {
            message(Event::Rest(generation))
        }),
    ])
}

pub fn frames(app: &App) -> iced::Subscription<Message> {
    if app.covers.ambient.fade.is_some() {
        iced::window::frames().map(|at| message(Event::Frame(at)))
    } else {
        iced::Subscription::none()
    }
}

fn swap(app: &mut App, next: Option<Allocation>) {
    let reduced = app.reduced_motion();
    let a = &mut app.covers.ambient;
    if a.front == next {
        return;
    }
    a.back = a.front.take();
    a.front = next;
    if reduced {
        a.fade = None;
        a.progress = 1.;
        a.back = None;
        return;
    }
    let now = Instant::now();
    a.fade = Some(
        iced::Animation::new(false)
            .duration(tokens::MOTION_DRILL)
            .easing(iced::animation::Easing::EaseOutQuart)
            .go(true, now),
    );
    a.progress = 0.;
}

fn reveal(app: &mut App) {
    let a = &app.covers.ambient;
    if a.fade.is_some() {
        return;
    }
    if a.wanted.is_none() {
        swap(app, None);
    } else if a.rested
        && let Some((_, art)) = a
            .cache
            .iter()
            .find(|(key, _)| Some(key) == a.target.as_ref())
    {
        let (art, game) = (art.clone(), a.target_game().map(str::to_owned));
        swap(app, art);
        app.covers.ambient.shown = game;
    } else if a.rested && a.failed && a.shown.as_deref() != a.target_game() {
        // Another game's picture goes; its own from before a resize or a change stays.
        swap(app, None);
    }
}

fn backdrop(url: &str, aspect: u32) -> Option<image::Handle> {
    let Art::Image(handle) = Art::from_data_url(url)? else {
        return None;
    };
    let pixels = super::artwork::pixels(handle)?;
    let ratio = aspect as f32 / 32.;
    let (w, h) = pixels.dimensions();
    let cw = ((h as f32 * ratio).round() as u32).clamp(1, w);
    let ch = ((w as f32 / ratio).round() as u32).clamp(1, h);
    let crop = ::image::imageops::crop_imm(&pixels, (w - cw) / 2, 0, cw, ch);
    let scale = (EDGE as f32 / cw.max(ch) as f32).min(1.);
    let out = ::image::imageops::resize(
        &*crop,
        ((cw as f32 * scale).round() as u32).max(1),
        ((ch as f32 * scale).round() as u32).max(1),
        ::image::imageops::FilterType::Triangle,
    );
    Some(image::Handle::from_rgba(
        out.width(),
        out.height(),
        out.into_raw(),
    ))
}

fn pump(app: &mut App) -> Task<Message> {
    let a = &mut app.covers.ambient;
    if a.pending.is_some() {
        return Task::none();
    }
    while let Some(key) = a.queue.pop_front() {
        let Some(game) = app.library.games.iter().find(|game| game.key() == key.game) else {
            continue;
        };
        a.pending = Some((key.clone(), false));
        #[cfg(feature = "frame-benchmark")]
        if let Some(fixture) = &mut a.fixture {
            fixture.load(key);
            return Task::none();
        }
        let path = format!("/mygs/v1/art/{}/background", game.id);
        let payload = json!({"hostId": game.host_id, "method": "GET", "path": path});
        let aspect = key.aspect;
        return Task::perform(
            async move {
                let data = match bridge::call("feature", payload).await {
                    Ok(data) => data,
                    Err(error) if error["code"] == "not-found" => return Reply::Missing,
                    Err(_) => return Reply::Retry,
                };
                tokio::task::spawn_blocking(move || {
                    data["dataUrl"]
                        .as_str()
                        .and_then(|url| backdrop(url, aspect))
                        .map_or(Reply::Retry, Reply::Ready)
                })
                .await
                .unwrap_or(Reply::Retry)
            },
            move |reply| message(Event::Prepared(key.clone(), reply)),
        );
    }
    Task::none()
}

pub(super) fn renew(app: &mut App, game: &str, kinds: &[Value]) -> Task<Message> {
    if !kinds.iter().any(|kind| kind == "background") {
        return Task::none();
    }
    let a = &mut app.covers.ambient;
    a.cache.retain(|(key, _)| key.game != game);
    if let Some((key, invalidated)) = &mut a.pending
        && key.game == game
    {
        *invalidated = true;
    }
    if let Some(key) = a.target.as_ref().filter(|key| key.game == game) {
        a.queue.retain(|queued| queued != key);
        a.queue.push_front(key.clone());
        a.failed = false;
    }
    pump(app)
}

pub(super) fn update(app: &mut App, e: Event) -> Task<Message> {
    let a = &mut app.covers.ambient;
    match e {
        Event::Rest(epoch) if epoch == a.generation => {
            a.rested = true;
            reveal(app);
            return super::logo::rested(app);
        }
        Event::Prepared(key, outcome) if a.pending.as_ref().is_some_and(|(id, _)| *id == key) => {
            if a.pending
                .as_ref()
                .is_some_and(|(_, invalidated)| *invalidated)
            {
                a.pending = None;
                return pump(app);
            }
            match outcome {
                Reply::Ready(handle) => {
                    #[cfg(feature = "frame-benchmark")]
                    if let Some(fixture) = &mut a.fixture {
                        fixture.upload = Some((key, handle));
                        return Task::none();
                    }
                    // Iced can cancel the action when no window is available.
                    return iced_runtime::image::allocate(handle)
                        .collect()
                        .map(move |results| {
                            let allocation = results.into_iter().next().and_then(Result::ok);
                            message(Event::Ready(
                                key.clone(),
                                allocation.map_or(Reply::Retry, Reply::Ready),
                            ))
                        });
                }
                Reply::Missing => return update(app, Event::Ready(key, Reply::Missing)),
                Reply::Retry => return update(app, Event::Ready(key, Reply::Retry)),
            }
        }
        Event::Ready(key, reply) if a.pending.as_ref().is_some_and(|(id, _)| *id == key) => {
            let valid = a
                .pending
                .take()
                .is_some_and(|(_, invalidated)| !invalidated);
            if valid && matches!(reply, Reply::Retry) {
                // Not kept, so the next visit asks again.
                a.failed |= a.target.as_ref() == Some(&key);
                reveal(app);
            } else if valid {
                let art = match reply {
                    Reply::Ready(art) => Some(art),
                    _ => None,
                };
                a.cache.push_back((key, art));
                if a.cache.len() > CACHE_SIZE {
                    a.cache.pop_front();
                }
                reveal(app);
            }
            return pump(app);
        }
        Event::Frame(now) => {
            if let Some(fade) = &a.fade {
                a.progress = fade.interpolate(0., 1., now);
                ui::motion::frame_log::frame("library backdrop", now, app.motion_input);
                if !fade.is_animating(now) {
                    a.back = None;
                    a.fade = None;
                    reveal(app);
                }
            }
        }
        _ => {}
    }
    Task::none()
}

/// The picture of the game that the page is about, at once: the gallery has no host to ask.
#[cfg(test)]
pub fn show(app: &mut App, picture: impl Fn(&titles::Game) -> Option<String>) {
    let games = &app.library.games;
    let a = &mut app.covers.ambient;
    let wanted = a.target.clone();
    let key = wanted.as_ref().map(|key| key.game.clone());
    if a.shown == key {
        return;
    }
    a.front = wanted.and_then(|Key { game, aspect }| {
        let game = games.iter().find(|g| g.key() == game)?;
        Some(allocated(&backdrop(&picture(game)?, aspect)?))
    });
    (a.back, a.fade, a.progress, a.shown) = (None, None, 1., key);
}

/// The software renderer implements the same allocation contract without a GPU.
#[cfg(test)]
fn allocated(handle: &image::Handle) -> Allocation {
    use iced::advanced::Renderer as _;
    let mut renderer = iced_tiny_skia::Renderer::new(tokens::FONT, iced::Pixels(tokens::TYPE_16));
    let (tx, rx) = std::sync::mpsc::channel();
    renderer.allocate_image(handle, move |result| tx.send(result).unwrap());
    rx.recv().unwrap().unwrap()
}

/// The selected game's picture with the shades that words need over it, and how much of it is
/// there.
pub fn view(app: &App) -> (Element<'_, Message>, f32) {
    let a = &app.covers.ambient;
    let pictures = [(&a.back, 1. - a.progress), (&a.front, a.progress)];
    let pictures = pictures.map(|(art, weight)| art.as_ref().map(|art| (art, weight)));
    let shown: f32 = pictures.iter().flatten().map(|(_, weight)| weight).sum();
    if shown <= 0. {
        return (Space::new().into(), 0.);
    }
    let over = |alpha: f32| tokens::DARK.bg.scale_alpha(alpha * shown);
    let mut layers = stack![shade(Degrees(0.), &[over(1.); 2])];
    for (art, weight) in pictures.into_iter().flatten() {
        layers = layers.push(
            image(art.handle().clone())
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(iced::ContentFit::Cover)
                .opacity(tokens::ART_STRENGTH * weight),
        );
    }
    let layers = layers
        .push(shade(Degrees(180.), &tokens::ART_DOWN.map(over)))
        .push(shade(ui::slant(90.), &[tokens::ART_SIDE, 0.].map(over)));
    (layers.into(), shown)
}
/// A `pixels` logo drawn as tall as the box and never wider.
pub(super) fn logo_size(pixels: (u32, u32), w: f32, h: f32) -> (f32, f32) {
    if pixels.0 == 0 || pixels.1 == 0 {
        return (w, h);
    }
    let aspect = pixels.0 as f32 / pixels.1 as f32;
    let width = w.min(h * aspect);
    (width, width / aspect)
}

/// A logo against the box's left edge, centred in its height (`object-position:
/// left center`).
pub(super) fn picture<'a>(art: &Art, w: f32, h: f32) -> Element<'a, Message> {
    match art {
        Art::Image(img) | Art::Icon(img) => {
            let (width, height) = match img {
                image::Handle::Rgba { width, height, .. } => logo_size((*width, *height), w, h),
                _ => (w, h),
            };
            iced::widget::container(
                image(img.clone())
                    .width(width)
                    .height(height)
                    .content_fit(iced::ContentFit::Contain),
            )
            .height(h)
            .align_y(iced::Alignment::Center)
            .into()
        }
        Art::Svg(img) => svg(img.clone()).width(w).height(h).into(),
    }
}
#[cfg(feature = "frame-benchmark")]
#[path = "ambient/benchmark.rs"]
pub(crate) mod benchmark;

#[cfg(test)]
#[path = "ambient/tests.rs"]
mod tests;
