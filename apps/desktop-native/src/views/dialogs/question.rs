//! The hosts' questions: their bridge calls, when one shows by itself, its window on
//! the shared dialog, and what an answer does. The rules are in `state/asks.rs`.
use super::app as dialogs;
use crate::app::{App, Message};
use crate::bridge;
use crate::focus::Direction;
use crate::i18n::t_with;
use crate::state::asks::{self, Card, Found, Held, Id, Next, Now, Request, Then, Want, Window};
use crate::state::banners::{Severity, wall_ms};
use crate::state::dialogs::Dialog;
use crate::state::game_page;
use crate::state::game_panel::fields;
use crate::views::window::{Part, Value as Shown};
use crate::views::{game as game_view, notifications as notifications_view};
use iced::Task;
use iced::widget::operation;
use serde_json::Value;
use std::time::Duration;

/// An item's row, after the dialogs' own prefix.
const ITEM: &str = "item:";

#[derive(Clone, Debug)]
pub enum Msg {
    Reply(Then, Result<Value, Value>),
    /// A text item's new text, by the item's place.
    Write(usize, String),
    /// `LAUNCH_LIMIT` is over for this press of Play.
    LaunchLimit(u64),
}

/// How long Play waits for its question; the host spends 5 s at most.
const LAUNCH_LIMIT: Duration = Duration::from_secs(6);

fn run(requests: Vec<Request>) -> Task<Message> {
    Task::batch(requests.into_iter().map(|r| {
        let then = r.then;
        Task::perform(bridge::call(r.op, r.payload), move |result| {
            Message::Asks(Msg::Reply(then.clone(), result))
        })
    }))
}

/// The open question window, if it is `id`'s.
fn window<'a>(app: &'a mut App, id: &Id) -> Option<&'a mut Window> {
    match &mut app.dialogs.open {
        Some(Dialog::Question(w)) if w.ask.id == *id => Some(w),
        _ => None,
    }
}

/// Reads what is due and shows what is new: a window when nothing else is open, else its
/// toast. Nothing shows while a game is played here.
pub fn sync(app: &mut App) -> Task<Message> {
    let language = app.language;
    let mut requests = app.asks.take_reads(language);
    if let Some((host, game)) = app.game.refused_launch() {
        requests.push(app.asks.list(&host, Some(Want::Refused(game)), language));
    }
    let now = app.now();
    if let Some(toasts) = app.asks.take_toasts() {
        app.banners.sync_asks(toasts, now, app.playing);
        follow(app);
    }
    if !app.playing {
        let free = app.route.modal.is_empty() && !app.asks.holds_play();
        let (window, toasts) = app.asks.take_shows(free);
        for id in toasts {
            // The open list shows it already.
            if !notifications_view::open(app) {
                app.banners.present(&asks::toast_id(&id), now, false);
            }
        }
        if let Some(id) = window {
            open(app, &id);
        }
    }
    let now = situation(&app.dialogs.open, app.playing, app.quitting, app.focused);
    match app.asks.take_start(&now) {
        Held::Waits => run(requests),
        Held::Starts(start) => Task::batch([run(requests), game_view::run(start)]),
        Held::Dropped => {
            mygs_library::log::line("native", "a held Play was dropped");
            game_view::drop_start(app);
            run(requests)
        }
    }
}

fn situation(open: &Option<Dialog>, playing: bool, quitting: bool, focused: bool) -> Now<'_> {
    use Dialog::{ExitMygs, UnsavedExit};
    let exit = matches!(open, Some(ExitMygs | UnsavedExit { .. }));
    Now {
        wall: wall_ms(),
        playing,
        leaving: quitting || exit,
        focused,
        shown: match open {
            Some(Dialog::Question(w)) => Some(&w.ask.id),
            _ => None,
        },
    }
}

/// Another game is started: it takes the held Play's place, and its question's window goes.
pub fn replace_play(app: &mut App, game: &str) {
    let Some((_, question)) = app.asks.held().filter(|(held, _)| *held != game) else {
        return;
    };
    let question = question.cloned();
    if question.is_some_and(|id| window(app, &id).is_some()) {
        close(app);
    }
    app.asks.abandon_play();
    app.asks.take_start(&Now::default());
    app.game.drop_start();
}

/// Asks the game's extension before this Play, which `sync` starts once the question is
/// answered, closed, missing or late.
pub fn before_play(
    app: &mut App,
    host: &str,
    game: &str,
    start: Vec<game_page::Request>,
) -> Task<Message> {
    let (press, request) = app
        .asks
        .before_play(host, game, start, app.language, wall_ms());
    let limit = Task::perform(
        async { tokio::time::sleep(LAUNCH_LIMIT).await },
        move |()| Message::Asks(Msg::LaunchLimit(press)),
    );
    Task::batch([run(vec![request]), limit])
}

/// The window follows its question: read again it shows what it says now, and it closes once
/// the question is over.
fn follow(app: &mut App) {
    let Some(Dialog::Question(w)) = &mut app.dialogs.open else {
        return;
    };
    if app.asks.answering(&w.ask.id) {
        return;
    }
    let Some(ask) = app.asks.get(&w.ask.id) else {
        app.asks.answered_elsewhere(&w.ask.id);
        close(app);
        return;
    };
    if *ask != w.ask && !w.reread(ask.clone()) {
        dialogs::focus_initial(app);
    }
}

fn close(app: &mut App) {
    settle(app);
    // Focus returns with it; the task only scrolls the page behind.
    let _ = dialogs::close(app);
}

fn settle(app: &mut App) {
    app.dialogs.busy = false;
    if let Some(Dialog::Question(w)) = &mut app.dialogs.open {
        w.sent = None;
    }
}

/// A window may open: nothing is played and only Notifications, which closes for it, is open.
fn room(app: &App) -> bool {
    !app.playing && (app.route.modal.is_empty() || notifications_view::open(app))
}

/// Opens a question's window.
pub fn open(app: &mut App, id: &Id) {
    let Some(ask) = app.asks.get(id).cloned() else {
        return;
    };
    let now = app.now();
    app.asks.seen(id);
    app.banners.hide(&asks::toast_id(id), now, app.playing);
    let host = app.library.host_name(&id.0);
    let window = Window::new(ask, app.language, host);
    dialogs::open(app, Dialog::Question(Box::new(window)));
    // Opened again while its answer is on the way.
    app.dialogs.busy = app.asks.answering(id);
}

/// After an uninstall this app started: its saves question, when the host has one.
pub fn after_uninstall(app: &App, game_key: &str) -> Task<Message> {
    let Some((host, game)) = game_key.split_once(':') else {
        return Task::none();
    };
    let want = Want::Uninstalled(game.to_owned());
    run(vec![app.asks.list(host, Some(want), app.language)])
}

/// An answer pressed on the toast or its card.
pub fn answer_card(app: &mut App, card: &Card, at: usize) -> Task<Message> {
    let Some((choice, _)) = card.answers.get(at) else {
        return Task::none();
    };
    let request = app.asks.answer(&card.id, choice, None, app.language);
    if request.is_some() {
        let now = app.now();
        let toast = asks::toast_id(&card.id);
        app.banners.hide(&toast, now, app.playing);
    }
    run(request.into_iter().collect())
}

/// An answer pressed in the window.
pub(super) fn answer(app: &mut App, at: usize) -> Task<Message> {
    let Some(Dialog::Question(w)) = &mut app.dialogs.open else {
        return Task::none();
    };
    let Some(choice) = w.choices().get(at) else {
        return Task::none();
    };
    let request = app
        .asks
        .answer(&w.ask.id, &choice.id, Some(&**w), app.language);
    if request.is_some() {
        w.sent = Some(at);
        app.dialogs.busy = true;
        app.dialogs.error = None;
    }
    run(request.into_iter().collect())
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Write(at, text) => {
            if let Some(Dialog::Question(w)) = &mut app.dialogs.open {
                w.write(at, &text);
            }
            Task::none()
        }
        Msg::Reply(Then::Listed { host, epoch, want }, result) => {
            let current = app.asks.listed(&host, epoch, &result, want.as_ref());
            let Some(want) = want else {
                return Task::none();
            };
            if !current {
                return run(vec![app.asks.list(&host, Some(want), app.language)]);
            }
            let mut found = app.asks.find(&host, &want, &result);
            if matches!(found, Found::Question(_)) && (app.playing || !app.route.modal.is_empty()) {
                found = Found::Nothing;
            }
            if matches!(want, Want::Refused(_)) {
                game_view::question_sought(app, found != Found::Nothing);
            }
            match found {
                Found::Question(id) => open(app, &id),
                Found::OnHost(on) => {
                    let words = t_with(app.language, "ask.continueOn", &[("host", &on)]);
                    app.notify(&words, Severity::Info, None);
                }
                Found::Nothing => {}
            }
            Task::none()
        }
        Msg::Reply(Then::Read(id), result) => {
            // Answered again meanwhile: that answer's reply says how it stands.
            if window(app, &id).is_some_and(|w| w.sent.is_some()) {
                return Task::none();
            }
            let open = app.asks.reread(&id, result).is_some();
            if window(app, &id).is_some() {
                settle(app);
                if open {
                    app.asks.seen(&id);
                } else {
                    close(app);
                }
            }
            Task::none()
        }
        Msg::Reply(Then::Answered(id), result) => answered(app, &id, result),
        Msg::Reply(Then::Launch(press), result) => {
            if let Some(id) = app.asks.launch_reply(press, &result, wall_ms()) {
                // With something else open it waits in the list: `sync` starts the game.
                if app.route.modal.is_empty() {
                    open(app, &id);
                } else {
                    app.asks.seen(&id);
                }
            }
            Task::none()
        }
        Msg::LaunchLimit(press) => {
            app.asks.launch_timeout(press);
            Task::none()
        }
    }
}

fn answered(app: &mut App, id: &Id, result: Result<Value, Value>) -> Task<Message> {
    let in_window = window(app, id).is_some();
    match app.asks.answered(id, result) {
        Next::Follows(ask) => {
            settle(app);
            if in_window || room(app) {
                open(app, &ask.id);
            }
            Task::none()
        }
        Next::Closed {
            kept,
            message,
            play,
        } => {
            if in_window {
                close(app);
            }
            if let Some(path) = kept.filter(|_| room(app)) {
                dialogs::open(app, Dialog::SavesKept { path });
            } else if let Some(message) = message {
                app.game.notice = Some((message, false));
            }
            // After B, or with a game played meanwhile, the answer presses nothing.
            let free = situation(&app.dialogs.open, app.playing, app.quitting, app.focused).free();
            play.filter(|_| in_window && free)
                .map_or_else(Task::none, |key| game_view::play_copy(app, key))
        }
        Next::Refused(code) => {
            let words = asks::refusal(app.language, &code);
            if in_window {
                app.dialogs.error = Some(words);
                if asks::not_taken(&code) {
                    app.asks.release(id);
                    settle(app);
                } else if let Some(w) = window(app, id) {
                    // Changed, failed or lost: only the question read again says which revision
                    // an answer needs, so the answers wait for it.
                    w.sent = None;
                }
                dialogs::focus_initial(app);
            } else {
                app.notify(&words, Severity::Warning, None);
            }
            run(vec![app.asks.read(id, app.language)])
        }
    }
}

// ---- The window's items and answers ----

fn item_key(at: usize) -> String {
    dialogs::key(&format!("{ITEM}{at}"))
}

/// The item a focus key names.
fn item_at(key: &str) -> Option<usize> {
    key.strip_prefix(dialogs::PREFIX)?
        .strip_prefix(ITEM)?
        .parse()
        .ok()
}

/// A or Enter on an item: the next value, or its text field.
pub(super) fn confirm(app: &mut App, key: &str) -> Option<Task<Message>> {
    let at = item_at(key)?;
    let Some(Dialog::Question(w)) = &mut app.dialogs.open else {
        return None;
    };
    if w.item(at)?["kind"] == "text" {
        return Some(operation::focus(key.to_owned()));
    }
    w.step(at, 1);
    Some(Task::none())
}

/// Left and Right step the focused item's value.
pub fn step(app: &mut App, direction: Direction) -> Option<Task<Message>> {
    let by = crate::ui::steps(direction)?;
    let at = item_at(app.focus.focused.as_deref()?)?;
    let Some(Dialog::Question(w)) = &mut app.dialogs.open else {
        return None;
    };
    w.step(at, by);
    Some(Task::none())
}

/// A text item, for the on-screen keyboard.
pub fn text_field(app: &App, key: &str) -> Option<crate::osk::Field> {
    let at = item_at(key)?;
    let Some(Dialog::Question(w)) = &app.dialogs.open else {
        return None;
    };
    let item = w.item(at).filter(|item| item["kind"] == "text")?;
    Some(crate::osk::Field {
        value: item["value"].as_str().unwrap_or_default().to_owned(),
        secure: false,
        lines: false,
        input: Box::new(move |text| Message::Asks(Msg::Write(at, text))),
        submit: None,
    })
}

pub(super) fn parts(window: &Window) -> Vec<Part> {
    let part = |(at, item): (usize, &Value)| {
        let label = item["label"].as_str().unwrap_or_default();
        if item["kind"] == "text" {
            let value = item["value"].as_str().unwrap_or_default();
            return Part::field(item_key(at), label, value);
        }
        let shown = fields::display(item);
        let value = match item["kind"].as_str() {
            Some("switch") => Shown::Switch(item["value"] == true),
            Some("choice" | "number" | "slider" | "colour") => Shown::Step(shown),
            _ => Shown::Plain(shown),
        };
        Part::row(item_key(at), label, value)
    };
    window.items().into_iter().map(part).collect()
}

#[cfg(test)]
#[path = "question_shots.rs"]
mod shots;
#[cfg(test)]
#[path = "question_tests.rs"]
mod tests;
