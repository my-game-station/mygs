//! One renderer per opening. The launcher, tray lock and play marker never enter this role.
mod accessibility;
pub(crate) mod live;
mod order;
mod rows;
mod view;
mod window;
use crate::i18n::{Language, t, t_with};
use crate::{state::game_panel::fields, tokens, ui};
use iced::{
    Element, Event, Subscription, Task, event, keyboard,
    widget::{operation, scrollable, text_editor},
};
use live::{Content, Failure, Op, Response, Session, Write};
use mygs_library::log::line;
use rows::{Group, Row};
use serde_json::{Value, json};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
pub use window::Owner;
pub const CHILD: &str = "--live-overlay-window";
static FOCUSED: AtomicBool = AtomicBool::new(false);
static OWNER_GONE: AtomicBool = AtomicBool::new(false);
/// How long a dismissed overlay waits for its last change.
const SAVE_LIMIT: Duration = Duration::from_millis(800);

fn draw(s: &Live, _: iced::window::Id) -> Element<'_, Msg> {
    s.view()
}
pub fn run() -> iced::Result {
    let start = || {
        let language = crate::i18n::saved();
        let live = Live {
            language,
            ..Live::default()
        };
        (live, poll())
    };
    let mut app = iced::daemon(start, Live::update, draw)
        .subscription(subscription)
        .title("MyGS Live Overlay")
        .default_font(tokens::FONT)
        .theme(|_: &Live, _| iced::Theme::Dark);
    for face in tokens::FONT_FILES {
        app = app.font(face)
    }
    app.run()
}
/// The tray closes the pipe to close the overlay, or by ending itself. The app gets the time
/// to save the last change; the tray kills an overlay that is still there after a second.
fn owner() -> impl iced::futures::Stream<Item = Msg> {
    iced::stream::channel(1, async |mut tx| {
        // A blocking read on a dedicated thread does not delay iced's runtime teardown.
        std::thread::spawn(move || {
            use std::io::Read;
            let _ = std::io::stdin().read(&mut [0]);
            OWNER_GONE.store(true, Ordering::Relaxed);
            let _ = tx.try_send(Msg::Dismiss);
            std::thread::sleep(SAVE_LIMIT + Duration::from_millis(100));
            std::process::exit(0)
        });
        std::future::pending().await
    })
}
fn pads() -> impl iced::futures::Stream<Item = Msg> {
    iced::stream::channel(32, async |tx| {
        mygs_bridge::navigation::spawn(
            true,
            || FOCUSED.load(Ordering::Relaxed),
            move |step| {
                let _ = tx.clone().try_send(Msg::Pad(step.action));
            },
        );
        std::future::pending().await
    })
}
fn key(event: Event, status: event::Status, _: iced::window::Id) -> Option<Msg> {
    use keyboard::{Key, key::Named::*};
    match event {
        Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => {
            Some(Msg::Release)
        }
        Event::Window(iced::window::Event::CloseRequested) => Some(Msg::Dismiss),
        Event::Window(iced::window::Event::Focused) => Some(Msg::Focus(true)),
        Event::Window(iced::window::Event::Unfocused) => Some(Msg::Focus(false)),
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(k),
            modifiers,
            repeat,
            ..
        }) => {
            if k == Escape {
                return (!repeat).then_some(Msg::Nav("back"));
            }
            if modifiers.alt() && status == event::Status::Ignored {
                return match k {
                    ArrowUp => Some(Msg::Move(-1)),
                    ArrowDown => Some(Msg::Move(1)),
                    _ => None,
                };
            }
            if status == event::Status::Captured
                || modifiers.control()
                || modifiers.alt()
                || modifiers.logo()
            {
                return None;
            }
            Some(Msg::Nav(match k {
                ArrowUp => "up",
                ArrowDown => "down",
                ArrowLeft => "left",
                ArrowRight => "right",
                Enter | Space => "confirm",
                Tab if modifiers.shift() => "reverse-tab",
                Tab => "tab",
                _ => return None,
            }))
        }
        _ => None,
    }
}
fn subscription(s: &Live) -> Subscription<Msg> {
    Subscription::batch([
        if s.menu.is_some() && s.animating {
            iced::window::frames().map(Msg::Tick)
        } else {
            Subscription::none()
        },
        Subscription::run(owner),
        Subscription::run(pads),
        event::listen_with(key),
        iced::window::close_events().map(|_| Msg::Dismiss),
        iced::window::open_events().map(Msg::Opened),
        Subscription::run(crate::accessibility::events),
    ])
}
fn poll() -> Task<Msg> {
    Task::perform(live::status(), Msg::Status)
}

#[derive(Debug, Clone)]
pub enum Msg {
    Accessibility(crate::accessibility::Event<Msg>),
    Opened(iced::window::Id),
    Tick(iced::time::Instant),
    Slide(f64),
    Flush(u64, u64),
    Move(isize),
    Drag(usize),
    Hover(usize),
    Release,
    Hold(usize),
    Dismiss,
    Exit,
    Focus(bool),
    Screen(Option<String>),
    Status(Result<Option<Session>, Failure>),
    Loaded(u64, Result<Content, Failure>),
    Resolution(String),
    Done(u64, Result<Response, Failure>),
    Nav(&'static str),
    /// `Nav` from a controller, which has no keys to type with.
    Pad(&'static str),
    Key(crate::osk::Key),
    Press(usize),
    Reset(usize),
    Adjust(usize, i32),
    Pick(usize),
    Cancel,
    Offset(f32),
    Draft(String),
    Lines(text_editor::Action),
    Submit,
}

pub struct Live {
    pub(crate) accessibility: crate::accessibility::Session<Msg>,
    pub(crate) language: Language,
    window: Option<iced::window::Id>,
    pub size: iced::Size,
    pub(crate) unfocused: bool,
    reset_focus: bool,
    held: bool,
    drag: Option<usize>,
    pointer: bool,
    pub(crate) menu_start: Option<iced::time::Instant>,
    transition: ui::motion::Tween,
    animating: bool,
    slider: Option<usize>,
    /// A row by its id and the value it is moved to, not sent yet.
    staged: Option<(String, Value)>,
    revision: u64,
    opened: bool,
    pub(crate) epoch: u64,
    session: Option<Session>,
    content: Option<Content>,
    screen: Option<String>,
    resolution: String,
    pub groups: Vec<Group>,
    pub focus: usize,
    pub menu: Option<usize>,
    draft: Option<fields::Draft>,
    /// The on-screen keyboard over the open text box.
    typing: Option<crate::osk::Osk>,
    offset: f32,
    pub pending: Option<Write>,
    edited: String,
    /// The catalogue key of what went wrong, or a field's own words.
    error: &'static str,
    hint: String,
    active_write: Option<iced::task::Handle>,
    /// When the first row took the place of Retry under the focus.
    came: Option<std::time::Instant>,
    /// Dismissed; the last change is on its way to the host.
    closing: bool,
}
impl Default for Live {
    fn default() -> Self {
        Self {
            accessibility: Default::default(),
            language: Language::default(),
            window: None,
            size: window::SIZE,
            unfocused: false,
            reset_focus: false,
            held: false,
            drag: None,
            pointer: false,
            menu_start: None,
            transition: ui::motion::Tween::default(),
            animating: false,
            slider: None,
            staged: None,
            revision: 0,
            opened: false,
            epoch: 0,
            session: None,
            content: None,
            screen: None,
            resolution: String::new(),
            groups: vec![],
            focus: 0,
            menu: None,
            draft: None,
            typing: None,
            offset: 0.,
            pending: None,
            edited: String::new(),
            error: "",
            hint: String::new(),
            active_write: None,
            came: None,
            closing: false,
        }
    }
}
impl Live {
    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.groups.iter().flat_map(|g| &g.rows)
    }
    pub fn current(&self) -> Option<&Row> {
        self.rows().nth(self.focus.checked_sub(1)?)
    }
    fn rebuild(&mut self) {
        let id = self.current().map(|r| r.id.clone());
        self.groups = self.content.as_ref().map_or_else(Vec::new, |c| {
            c.groups(self.language, self.screen.as_deref(), &self.resolution)
        });
        if let Some(id) = id {
            let next = self.rows().position(|r| r.id == id);
            self.focus = next.map_or(0, |i| i + 1);
        }
    }
    fn clear(&mut self) {
        if let Some(handle) = self.active_write.take() {
            handle.abort()
        }
        *self = Self {
            accessibility: std::mem::take(&mut self.accessibility),
            language: self.language,
            window: self.window,
            size: self.size,
            screen: self.screen.take(),
            pointer: self.pointer,
            opened: self.opened,
            epoch: self.epoch + 1,
            ..Self::default()
        };
    }
    fn load(&mut self, session: Session) -> Task<Msg> {
        self.clear();
        self.session = Some(session.clone());
        let epoch = self.epoch;
        Task::perform(session.load(), move |r| Msg::Loaded(epoch, r))
    }
    /// The settings of this game could not be read. An overlay that lost the host has no game
    /// and asks again by itself.
    fn failed(&self) -> bool {
        self.session.is_some() && self.content.is_none() && !self.error.is_empty()
    }
    /// The row that waits and what for: its change is on its way, or its file is being chosen.
    fn busy(&self) -> Option<(&str, &'static str)> {
        let key = match self.pending.as_ref()?.op {
            Op::Pick => "overlay.choosing",
            _ => "overlay.applying",
        };
        Some((&*self.edited, key))
    }
    pub fn update(&mut self, msg: Msg) -> Task<Msg> {
        if let Msg::Accessibility(event) = msg {
            return self.accessibility_event(event);
        }
        if matches!(
            msg,
            Msg::Nav(_) | Msg::Pad(_) | Msg::Press(_) | Msg::Pick(_) | Msg::Cancel
        ) {
            self.accessibility.focus = None;
        }
        let refresh = !matches!(msg, Msg::Tick(_));
        let task = self.update_inner(msg);
        if refresh && self.accessibility.active {
            Task::batch([task, self.accessibility.schedule()])
        } else {
            task
        }
    }
    fn update_inner(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::Press(_) | Msg::Adjust(..) | Msg::Pick(_) | Msg::Reset(_) => self.pointer = true,
            Msg::Nav("up" | "down" | "left" | "right" | "confirm") => self.pointer = false,
            Msg::Pad(action) => return self.pad(action),
            _ => {}
        }
        match msg {
            Msg::Tick(now) => {
                self.animating = self.transition.advance(now, 1., tokens::MOTION_MICRO)
            }
            Msg::Slide(n) => {
                if self.slider.is_some() {
                    let Some(row) = self.current() else {
                        return Task::none();
                    };
                    let v = if row.kind == "stepper" {
                        let Some((v, _)) = row.options.get(n.round() as usize) else {
                            return Task::none();
                        };
                        v.clone()
                    } else if n.fract() == 0. {
                        json!(n as i64)
                    } else {
                        json!(n)
                    };
                    return self.stage(v);
                }
            }
            Msg::Flush(epoch, rev) => {
                if epoch == self.epoch && rev == self.revision {
                    return self.flush();
                }
            }
            Msg::Nav("back") if self.typing.is_some() => self.typing = None,
            // Back leaves the open list or text box first, as everywhere.
            Msg::Nav("back") if self.menu.is_some() || self.draft.is_some() => {
                return self.update_inner(Msg::Cancel);
            }
            Msg::Dismiss | Msg::Nav("back") => return self.dismiss(),
            Msg::Exit if !self.closing => {}
            Msg::Exit | Msg::Status(Ok(None)) => return self.leave(),
            Msg::Focus(v) => {
                FOCUSED.store(v, Ordering::Relaxed);
                mygs_bridge::navigation::wake();
                self.accessibility.window_focus(v);
            }
            Msg::Opened(id) => {
                self.window = Some(id);
                return self.accessibility_bounds();
            }
            Msg::Accessibility(event) => return self.accessibility_event(event),
            Msg::Screen(s) => {
                self.screen = s;
                self.rebuild()
            }
            // The last change is still being saved: ask again later.
            Msg::Status(_) if self.closing => {
                return self.update(Msg::Resolution(self.resolution.clone()));
            }
            Msg::Status(result) => {
                let mut tasks = vec![];
                if !self.opened {
                    self.opened = true;
                    let (_, open) = iced::window::open(window::settings());
                    tasks.push(open.then(window::show))
                }
                match result {
                    Ok(Some(session)) if self.session.as_ref() != Some(&session) => {
                        tasks.push(self.load(session));
                        tasks.push(scroll("live", 0.));
                    }
                    Err(_) => {
                        self.clear();
                        self.error = "overlay.noHost"
                    }
                    _ => {}
                }
                tasks.push(if self.session.is_some() {
                    Task::perform(live::receiver(self.language), Msg::Resolution)
                } else {
                    Task::done(Msg::Resolution(String::new()))
                });
                return Task::batch(tasks);
            }
            Msg::Resolution(s) => {
                if self.resolution != s {
                    self.resolution = s;
                    self.rebuild()
                }
                return Task::future(async { tokio::time::sleep(Duration::from_secs(1)).await })
                    .then(|_| poll());
            }
            Msg::Loaded(epoch, r) if epoch == self.epoch => match r {
                Ok(c) => {
                    self.content = Some(c);
                    self.came = (self.focus > 0).then(std::time::Instant::now);
                    self.rebuild()
                }
                Err(Failure::Bridge(Op::Page) | Failure::InvalidPage) => {
                    self.error = "overlay.noGameSettings"
                }
                Err(_) => self.error = "overlay.noSavedSettings",
            },
            Msg::Done(epoch, r) if epoch == self.epoch => {
                let Some(write) = self.pending.take() else {
                    return Task::none();
                };
                self.active_write = None;
                match r {
                    Ok(Response::Applied(reply)) => {
                        if let Some(c) = &mut self.content {
                            self.error = c.acknowledge(reply).unwrap_or_default()
                        }
                    }
                    Ok(Response::Saved(values)) => {
                        if let Some(c) = &mut self.content {
                            c.values = values
                        }
                    }
                    Ok(Response::Picked(path)) if path.is_string() => {
                        let index = self.rows().position(|r| r.id == self.edited);
                        if let Some(i) = index {
                            self.focus = i + 1;
                            let task = self.submit(path);
                            if self.pending.is_some() {
                                return task;
                            }
                        }
                    }
                    Err(_) => {
                        self.error = if write.op == Op::Set {
                            "live.notSaved"
                        } else {
                            "live.failed"
                        }
                    }
                    _ => {}
                }
                self.rebuild();
                // What a slider was moved to meanwhile goes next, before the overlay closes too.
                let next = self.flush();
                if self.pending.is_some() {
                    return next;
                }
                // A change that failed stays on screen, when there is still an overlay to show it.
                if std::mem::take(&mut self.closing)
                    && (self.error.is_empty() || OWNER_GONE.load(Ordering::Relaxed))
                {
                    return self.leave();
                }
            }
            Msg::Loaded(..) | Msg::Done(..) => {}
            Msg::Move(step) => {
                return self.move_entry(self.focus.saturating_add_signed(step), true);
            }
            Msg::Hold(i) => {
                self.select(i);
                if self.held {
                    return self.drop_entry();
                }
                self.held = self.current().is_some_and(Row::sortable)
            }
            Msg::Drag(i) => {
                self.pointer = true;
                if self.held {
                    return self.drop_entry();
                }
                self.select(i);
                self.drag = Some(i);
            }
            Msg::Hover(i) => {
                if self.drag.is_some() {
                    return self.move_entry(i, false);
                }
            }
            Msg::Release => {
                if let Some(i) = self.drag.take() {
                    return if i == self.focus {
                        self.activate(0)
                    } else {
                        self.drop_entry()
                    };
                }
            }
            Msg::Offset(y) => self.offset = y,
            Msg::Nav(action) => return self.navigate(action),
            Msg::Pad(_) => {}
            Msg::Key(key) => return self.key(key),
            Msg::Cancel => {
                self.menu = None;
                self.draft = None;
                self.typing = None;
                self.select(self.focus);
                self.error = ""
            }
            Msg::Press(i) | Msg::Adjust(i, _) if self.staged.is_some() && self.focus != i => {
                self.slider = None;
                let task = self.flush();
                self.select(i);
                return task;
            }
            Msg::Press(i) => {
                self.select(i);
                return self.activate(0);
            }
            Msg::Adjust(i, d) => {
                self.select(i);
                return self.activate(d);
            }
            Msg::Reset(i) => {
                self.select(i);
                if self.pending.is_none() && self.current().is_some_and(Row::changed) {
                    let task = self.submit(Value::Null);
                    // The Reset button disappears after reverting the override.
                    self.unfocused = true;
                    self.focus = 0;
                    return task;
                }
            }
            Msg::Pick(i) => return self.choose(i),
            Msg::Draft(v) => {
                if let Some(d) = &mut self.draft {
                    d.text = v
                }
            }
            Msg::Lines(a) => {
                if let Some(d) = &mut self.draft {
                    d.lines.perform(a)
                }
            }
            Msg::Submit => {
                if let Some(d) = &self.draft
                    && let Some(row) = self.current()
                {
                    match d.result(&row.item) {
                        Ok(value) => {
                            self.draft = None;
                            self.menu = None;
                            self.typing = None;
                            return self.submit(value);
                        }
                        Err(e) => self.error = e,
                    }
                }
            }
        }
        Task::none()
    }
    /// The open text box: what is in it, and whether it takes several lines.
    fn field(&self) -> Option<(String, bool)> {
        let draft = self.draft.as_ref().filter(|_| self.menu.is_none())?;
        let lines = self.current()?.kind == "list";
        let text = if lines {
            draft.lines.text()
        } else {
            draft.text.clone()
        };
        Some((text, lines))
    }
    /// A text box that A opens has the keyboard over it, and Up from its button brings it back.
    fn pad(&mut self, action: &'static str) -> Task<Msg> {
        let open = self.draft.is_some();
        let task = self.update_inner(Msg::Nav(action));
        if self.typing.is_none()
            && (!open && action == "confirm" || open && action == "up")
            && let Some((_, lines)) = self.field()
        {
            self.typing = Some(crate::osk::Osk {
                lines,
                ..Default::default()
            });
        }
        task
    }
    fn key(&mut self, key: crate::osk::Key) -> Task<Msg> {
        let Some((mut text, lines)) = self.field() else {
            return Task::none();
        };
        let (Some(osk), Some(draft)) = (&mut self.typing, &mut self.draft) else {
            return Task::none();
        };
        if osk.press(key, &mut text) {
            // A value that cannot be saved keeps the keyboard: the box says why.
            if lines {
                self.typing = None;
                return Task::none();
            }
            return self.update_inner(Msg::Submit);
        }
        if lines {
            draft.lines = ui::field::typed(&text);
        } else {
            draft.text = text;
        }
        Task::none()
    }
    fn select(&mut self, i: usize) {
        if self.focus != i {
            self.slider = None
        }
        self.reset_focus = false;
        self.unfocused = false;
        self.focus = i;
        self.hint = self.current().map_or_else(String::new, |r| {
            if r.reason.is_empty() {
                r.help.clone()
            } else {
                r.reason.clone()
            }
        });
    }
    /// While another change is on its way the last value waits for it. Only one row can wait.
    fn stage(&mut self, value: Value) -> Task<Msg> {
        let Some(id) = self.current().map(|r| r.id.clone()) else {
            return Task::none();
        };
        let waits = |(other, _): &(String, Value)| *other != id;
        if self.pending.is_some() && self.staged.as_ref().is_some_and(waits) {
            return Task::none();
        }
        self.staged = Some((id, value));
        self.revision += 1;
        let (epoch, rev) = (self.epoch, self.revision);
        Task::perform(
            async { tokio::time::sleep(Duration::from_millis(350)).await },
            move |_| Msg::Flush(epoch, rev),
        )
    }
    fn leave(&mut self) -> Task<Msg> {
        if OWNER_GONE.load(Ordering::Relaxed) {
            std::process::exit(0)
        }
        self.clear();
        iced::exit()
    }
    /// Closes the overlay once the last change has reached the host, or after `SAVE_LIMIT`.
    fn dismiss(&mut self) -> Task<Msg> {
        if self.closing {
            return Task::none();
        }
        if self.pending.as_ref().is_some_and(|w| w.op == Op::Pick) {
            // The open file window is given up, not the value that waits behind it.
            self.pending = None;
            if let Some(handle) = self.active_write.take() {
                handle.abort()
            }
        }
        let write = self.flush();
        if self.pending.is_none() {
            return self.leave();
        }
        self.closing = true;
        let limit = async { tokio::time::sleep(SAVE_LIMIT).await };
        Task::batch([write, Task::perform(limit, |_| Msg::Exit)])
    }
    fn flush(&mut self) -> Task<Msg> {
        if self.pending.is_some() {
            return Task::none();
        }
        let Some((id, v)) = self.staged.take() else {
            return Task::none();
        };
        let Some(r) = self.rows().find(|r| r.id == id).cloned() else {
            return Task::none();
        };
        if let Some(session) = &self.session
            && v != r.value
            && r.reason.is_empty()
        {
            return self.begin(r.write(&session.game, v), r.id);
        }
        Task::none()
    }
    fn menu_at(&mut self, i: usize) {
        self.menu = Some(i);
        let start = iced::time::Instant::now();
        self.menu_start = Some(start);
        self.transition = ui::motion::Tween::default();
        self.animating = self.transition.advance(start, 1., tokens::MOTION_MICRO);
    }
    fn navigate(&mut self, action: &str) -> Task<Msg> {
        if self.held {
            return match action {
                "up" => self.move_entry(self.focus.saturating_sub(1), false),
                "down" => self.move_entry(self.focus + 1, false),
                "confirm" | "menu" => self.drop_entry(),
                _ => Task::none(),
            };
        }
        if action == "menu" && self.current().is_some_and(Row::sortable) && self.pending.is_none() {
            return self.update(Msg::Hold(self.focus));
        }
        // The window is mirrored in Arabic, but not the keyboard.
        let turned = self.language == Language::Ar && self.typing.is_none();
        let action = match action {
            "tab" | "reverse-tab" => {
                self.pointer = false;
                let reverse = action == "reverse-tab";
                if self.menu.is_none() && self.draft.is_none() && self.pending.is_none() {
                    if self.current().is_some_and(Row::changed) && self.reset_focus == reverse {
                        self.reset_focus = !reverse;
                        return Task::none();
                    }
                    if reverse
                        && self.focus >= 2
                        && self.rows().nth(self.focus - 2).is_some_and(Row::changed)
                    {
                        self.select(self.focus - 1);
                        self.reset_focus = true;
                        return self.reveal();
                    }
                }
                if reverse { "up" } else { "down" }
            }
            "confirm" if self.reset_focus => return self.update(Msg::Reset(self.focus)),
            "left" if turned => "right",
            "right" if turned => "left",
            other => other,
        };
        if let Some(index) = self.menu {
            let count = self
                .current()
                .map_or(0, |r| r.options.len() + usize::from(self.draft.is_some()));
            let i = match action {
                "confirm" => return self.choose(index),
                "up" => index.saturating_sub(1),
                "down" => (index + 1).min(count.saturating_sub(1)),
                _ => return Task::none(),
            };
            self.menu_at(i);
            return Task::none();
        }
        if let Some(osk) = &mut self.typing {
            if let Some(direction) = crate::state::navigation::direction(action) {
                osk.step(direction);
                return Task::none();
            }
            let key = osk.key_for(action);
            return key.map_or_else(Task::none, |key| self.key(key));
        }
        if self.draft.is_some() {
            return if action == "confirm" {
                self.update(Msg::Submit)
            } else {
                Task::none()
            };
        }
        let next = match action {
            "up" => self.focus.saturating_sub(1),
            "down" if self.failed() => 1,
            "down" => (self.focus + 1).min(self.rows().count()),
            "confirm" => return self.activate(0),
            "left" => return self.activate(-1),
            "right" => return self.activate(1),
            _ => return Task::none(),
        };
        let mut next = next;
        while next > 0 && self.rows().nth(next - 1).is_some_and(|r| r.kind == "cards") {
            if action == "up" {
                next -= 1
            } else if next == self.rows().count() {
                return Task::none();
            } else {
                next += 1
            }
        }
        self.slider = None;
        let task = self.flush();
        self.select(next);
        Task::batch([task, self.reveal()])
    }
    fn activate(&mut self, delta: i32) -> Task<Msg> {
        if self.unfocused {
            return Task::none();
        }
        if self.focus == 0 && delta == 0 {
            return self.update(Msg::Dismiss);
        }
        if self.failed()
            && delta == 0
            && let Some(session) = self.session.clone()
        {
            let task = self.load(session);
            // Not back on Resume, where a second press would close the overlay.
            self.focus = 1;
            return task;
        }
        // A second press on Retry must not change the running game.
        if crate::focus::unread(self.came, std::time::Instant::now()) {
            return Task::none();
        }
        let Some(r) = self.current() else {
            return Task::none();
        };
        let slides = matches!(r.kind.as_str(), "slider" | "stepper");
        if !r.reason.is_empty() || self.pending.is_some() && !slides {
            return Task::none();
        }
        match r.kind.as_str() {
            "switch" => {
                return self.submit(json!(if delta == 0 {
                    r.value != true
                } else {
                    delta > 0
                }));
            }
            "slider" | "stepper" => {
                if delta == 0 {
                    if self.slider == Some(self.focus) {
                        self.slider = None;
                        return self.flush();
                    }
                    self.slider = Some(self.focus);
                    return self.reveal();
                }
                let old = self
                    .staged
                    .as_ref()
                    .filter(|(id, _)| *id == r.id)
                    .map_or(&r.value, |(_, v)| v);
                let next = if r.kind == "stepper" {
                    let x = old.as_f64().unwrap_or_default();
                    let mut values = r.options.iter().filter(|(v, _)| {
                        v.as_f64()
                            .is_some_and(|n| if delta > 0 { n > x } else { n < x })
                    });
                    if delta > 0 {
                        values.next()
                    } else {
                        values.next_back()
                    }
                    .map(|o| o.0.clone())
                } else {
                    let mut item = r.item.clone();
                    item["value"] = old.clone();
                    fields::step(&item, delta)
                };
                if let Some(v) = next {
                    return self.stage(v);
                }
            }
            "choice" | "colour" if !r.options.is_empty() => {
                if delta == 0 {
                    let i = r.selected().unwrap_or(0);
                    if r.item["presentation"] == "stepper" {
                        return self.submit(r.options[(i + 1) % r.options.len()].0.clone());
                    }
                    if r.item["presentation"] == "segmented" {
                        return Task::none();
                    }
                    self.menu_at(i);
                    self.hint.clear();
                    return Task::none();
                }
                let index = r.selected().map_or(0, |i| (i as i32 + delta) as usize);
                if let Some((v, _)) = r.options.get(index) {
                    return self.submit(v.clone());
                }
            }
            "info" if r.item["copy"] == true && delta == 0 => {
                return iced::clipboard::write(r.display());
            }
            "multi" if delta == 0 => {
                self.draft = fields::Draft::new(&r.item);
                self.menu_at(0)
            }
            "path" if delta == 0 => {
                let mode = if r.item["pick"] == "file" {
                    "file"
                } else {
                    "folder"
                };
                return self.begin(
                    Write {
                        op: Op::Pick,
                        args: json!({"mode":mode}),
                    },
                    r.id.clone(),
                );
            }
            "text" | "secret" | "number" | "range" | "list" | "colour" => {
                if delta != 0 {
                    if let Some(v) = fields::step(&r.item, delta) {
                        return self.submit(v);
                    }
                } else {
                    self.draft = fields::Draft::new(&r.item);
                    return operation::focus("edit");
                }
            }
            _ => {}
        }
        Task::none()
    }
    fn choose(&mut self, i: usize) -> Task<Msg> {
        if self.menu.is_none() {
            return Task::none();
        }
        let opt = self
            .current()
            .and_then(|r| r.options.get(i))
            .map(|o| o.0.clone());
        if let Some(d) = &mut self.draft {
            let Some(v) = opt else {
                return self.update(Msg::Submit);
            };
            if d.values.contains(&v) {
                d.values.retain(|x| *x != v)
            } else {
                d.values.push(v)
            }
            self.menu = Some(i);
        } else {
            self.menu = None;
            self.select(self.focus);
            if let Some(v) = opt {
                return self.submit(v);
            }
        }
        Task::none()
    }
    fn submit(&mut self, next: Value) -> Task<Msg> {
        if let (Some(r), Some(s)) = (self.current(), &self.session)
            && r.reason.is_empty()
            && (r.value != next || next.is_null())
        {
            return self.begin(r.write(&s.game, next), r.id.clone());
        }
        Task::none()
    }
    fn begin(&mut self, write: Write, id: String) -> Task<Msg> {
        let Some(session) = self.session.clone() else {
            return Task::none();
        };
        if self.pending.is_some() {
            return Task::none();
        }
        self.edited = id;
        self.error = "";
        self.pending = Some(write.clone());
        let epoch = self.epoch;
        let (task, handle) =
            Task::perform(write.send(session), move |r| Msg::Done(epoch, r)).abortable();
        self.active_write = Some(handle);
        task
    }
}
/// A size inside a sentence. In an Arabic one its two numbers would change places.
fn size(language: Language, size: String) -> String {
    match language {
        Language::Ar => format!("\u{2066}{size}\u{2069}"),
        Language::En => size,
    }
}
fn scroll(id: &'static str, y: f32) -> Task<Msg> {
    operation::scroll_to(id, scrollable::AbsoluteOffset { x: 0., y })
}
#[cfg(test)]
mod tests;
