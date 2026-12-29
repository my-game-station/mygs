//! MyGS's own update on the screen: the card at the top of Downloads and the button in
//! Settings › About, and the calls behind both. The logic is in `state/app_update.rs`.
use crate::app::{App, Load, Message, Section};
use crate::bridge;
use crate::focus::Rect;
use crate::state::app_update::{Act, Call, Step};
use crate::state::banners::{Action, Severity, Toast};
use crate::tokens::{self, Palette};
use crate::ui::{self, button::Look, line::Line};
use crate::views::hot;
use iced::widget::{column, container, row, text};
use iced::{Element, Length, Subscription, Task};
use serde_json::{Value, json};
use std::time::Duration;

/// The first look, once the start is over, and how often one is due after it.
const FIRST: Duration = Duration::from_secs(5);
const LOOK: Duration = Duration::from_secs(60);
/// How often a running update tells how far it is.
const PROGRESS: Duration = Duration::from_millis(500);

/// The focus keys of the two buttons, behind a screen's own prefix.
pub const MAIN: &str = "update";
pub const PAGE: &str = "update-page";

#[derive(Clone, Debug)]
pub enum Msg {
    Due,
    Checked(Result<Value, Value>),
    Installed(Result<Value, Value>),
    Poll,
    Progress(Result<Value, Value>),
    Restarted(Result<Value, Value>),
    Opened,
}

fn call(
    call: Option<Call>,
    then: impl Fn(Result<Value, Value>) -> Msg + Send + 'static,
) -> Task<Message> {
    let Some((operation, payload)) = call else {
        return Task::none();
    };
    Task::perform(bridge::call(operation, payload), move |reply| {
        Message::AppUpdate(then(reply))
    })
}

fn code(error: Value) -> String {
    let words = error["message"].as_str().or(error.as_str());
    words.unwrap_or_default().to_owned()
}

/// A game is played here, by this device or by another one that streams it.
fn playing(app: &App) -> bool {
    let here = |g: &crate::state::titles::Game| g.host_id == "local" && g.running();
    app.playing || app.library.games.iter().any(here)
}

/// Tells of a find, and looks for one when that is due; `opened` is a start or a return.
fn look(app: &mut App, opened: bool) -> Task<Message> {
    if app.load != Load::Ready {
        return Task::none();
    }
    app.update_looked = true;
    let playing = playing(app);
    let now = super::downloads::now_secs();
    tell(app);
    let enabled = app.settings["updateCheck"].as_bool().unwrap_or(true);
    let due = app.update.due(now, opened, enabled, &channel(app), playing);
    call(due, Msg::Checked)
}

fn tell(app: &mut App) {
    let (now, playing) = (super::downloads::now_secs(), playing(app));
    let Some((words, action)) = app.update.notice(app.language, now, playing) else {
        return;
    };
    // It takes the place of what was said before: that it is there, or that it waits.
    let own = |t: &&Toast| matches!(t.action, Some(Action::AppUpdate(_) | Action::AppRestart));
    if action == Action::AppRestart
        && let Some(id) = app.banners.items.iter().find(own).map(|t| t.id.clone())
    {
        app.banners.dismiss(&id, app.now(), app.playing);
    }
    app.notify(&words, Severity::Info, Some(action));
    keep(app);
}

fn keep(app: &App) {
    if app.update_kept
        && let Some(kept) = app.update.kept()
    {
        mygs_bridge::update::keep(&kept);
    }
}

fn channel(app: &App) -> String {
    let channel = app.settings["updateChannel"].as_str();
    channel.unwrap_or("stable").to_owned()
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let task = match msg {
        Msg::Due => {
            let first = !app.update_looked;
            let new = look(app, first);
            // The system may have installed a new version since.
            if app.update_looked && app.update.replaceable() {
                Task::batch([new, waits()])
            } else {
                new
            }
        }
        Msg::Checked(reply) => {
            if app.update.checked(super::downloads::now_secs(), reply) {
                keep(app);
            }
            look(app, false)
        }
        Msg::Installed(result) => {
            let now = super::downloads::now_secs();
            app.update.installed(now, result.map_err(code));
            keep(app);
            Task::none()
        }
        Msg::Poll => waits(),
        Msg::Progress(reply) => {
            app.update
                .progress(&reply.unwrap_or_default(), env!("CARGO_PKG_VERSION"));
            super::downloads::status_came(app);
            if app.load == Load::Ready {
                tell(app);
            }
            Task::none()
        }
        Msg::Restarted(Err(error)) => {
            app.update.stayed(Some(code(error)));
            Task::none()
        }
        Msg::Restarted(Ok(_)) | Msg::Opened => Task::none(),
    };
    super::downloads::settle(app);
    task
}

/// Whether a new version is in place whose restart still waits.
pub fn waits() -> Task<Message> {
    call(Some(("app.update-status", json!({}))), Msg::Progress)
}

/// The window came to the front again.
pub fn returned(app: &mut App) -> Task<Message> {
    if app.update_looked {
        Task::batch([look(app, true), waits()])
    } else {
        Task::none()
    }
}

/// The notice's action: the update starts and Downloads shows it.
pub fn take(app: &mut App) -> Task<Message> {
    if app.update.found.as_ref().is_some_and(|f| f.in_place) {
        app.go(Section::Downloads);
    }
    act(app, Act::Update)
}

/// The notice's action once the new version is in place: Downloads shows what holds a restart up.
pub fn finish(app: &mut App) -> Task<Message> {
    app.go(Section::Downloads);
    act(app, Act::Restart)
}

fn act(app: &mut App, act: Act) -> Task<Message> {
    match act {
        Act::Check => {
            let channel = channel(app);
            call(app.update.ask(&channel), Msg::Checked)
        }
        Act::Update => {
            let start = app.update.start();
            if matches!(app.update.step, Step::Downloading(_)) {
                call(start, Msg::Installed)
            } else {
                call(start, |_| Msg::Opened)
            }
        }
        Act::Page => call(app.update.page(), |_| Msg::Opened),
        Act::Restart => {
            let playing = playing(app);
            call(app.update.restart(playing), Msg::Restarted)
        }
    }
}

/// A press on the button with this key, without the screen's prefix.
pub fn confirm(app: &mut App, key: &str) -> Option<Task<Message>> {
    let at = [MAIN, PAGE].iter().position(|k| *k == key)?;
    let pressed = app.update.acts().get(at).copied();
    let pressed = pressed.filter(|_| !app.update.waits());
    Some(pressed.map_or_else(Task::none, |pressed| act(app, pressed)))
}

pub fn subscription(app: &App) -> Subscription<Message> {
    let look = iced::time::every(if app.update_looked { LOOK } else { FIRST });
    let look = look.map(|_| Message::AppUpdate(Msg::Due));
    if matches!(app.update.step, Step::Downloading(_) | Step::Installing) {
        let poll = iced::time::every(PROGRESS).map(|_| Message::AppUpdate(Msg::Poll));
        return Subscription::batch([look, poll]);
    }
    look
}

/// The buttons there are: key, words and width, the main one first.
pub fn buttons(app: &App, about: bool) -> Vec<(&'static str, String, f32)> {
    let acts = app.update.acts().into_iter().zip([MAIN, PAGE]);
    acts.map(|(act, key)| {
        let words = app.update.label(app.language, act, about);
        let width = ui::button::width(&words, false, look_of(key));
        (key, words, width.ceil())
    })
    .collect()
}

fn look_of(key: &str) -> Look {
    Look::main(key == MAIN)
}

/// The buttons side by side; `prefix` is the screen's.
fn row_of<'a>(
    app: &App,
    about: bool,
    prefix: &str,
    lit: impl Fn(&str) -> bool,
    press: impl Fn(&str) -> Message,
    palette: Palette,
) -> Element<'a, Message> {
    let buttons = buttons(app, about).into_iter().map(|(key, words, width)| {
        let full = format!("{prefix}{key}");
        let press = (!app.update.waits()).then(|| press(&full));
        let button = ui::button::sized(
            words,
            None,
            look_of(key),
            lit(&full),
            palette,
            press,
            Some(width),
        );
        hot(button, &full)
    });
    row(buttons).spacing(tokens::SPACE_2).into()
}

fn state_line(app: &App, palette: Palette) -> Line {
    let (words, failed) = app.update.line(app.language);
    Line {
        ink: Some(if failed {
            palette.danger
        } else {
            palette.muted
        }),
        ..Line::new(words)
    }
}

/// The card on Downloads, while there is an update. It is the focus stop itself while there is
/// nothing to press on it, so the focus waits there for what comes next.
pub fn card_view<'a>(
    app: &App,
    prefix: &str,
    lit: impl Fn(&str) -> bool,
    press: impl Fn(&str) -> Message,
    palette: Palette,
) -> Option<Element<'a, Message>> {
    let card = app.update.card(app.language, env!("CARGO_PKG_VERSION"))?;
    let title = Line {
        size: tokens::TYPE_20,
        height: tokens::ITEM_NORMAL_LINE,
        font: tokens::TITLE,
        ink: Some(palette.fg),
        ..Line::new(card.title)
    };
    let line = Line {
        ink: Some(if card.failed {
            palette.danger
        } else {
            palette.muted
        }),
        ..Line::new(card.line)
    };
    let running = card.bar.is_some();
    let mut words = column![title].spacing(tokens::SPACE_1).width(Length::Fill);
    if !line.words.is_empty() {
        words = words.push(line);
    }
    if let Some(bar) = card.bar {
        let bar = ui::progress::bar(Some(bar), ui::progress::Look::Job, false, palette);
        words = words.push(container(bar).padding(iced::Padding::ZERO.top(tokens::SPACE_2)));
    }
    let own = format!("{prefix}{MAIN}");
    let held = running && lit(&own);
    let icon = ui::app_icon(tokens::UPDATE_ICON);
    let mut line = row![icon, words]
        .spacing(PAD)
        .align_y(iced::Alignment::Center);
    if !running {
        line = line.push(row_of(app, false, prefix, lit, press, palette));
    }
    let border = iced::Border::default().rounded(tokens::RADIUS_CARD);
    // From the icon's side, gone by the middle.
    let shine = iced::gradient::Linear::new(ui::slant(90.))
        .add_stop(0., palette.accent.scale_alpha(SHINE))
        .add_stop(0.5, palette.accent.scale_alpha(0.));
    let tint = held.then_some(tokens::FOCUS_TINT.into());
    let line = container(line)
        .padding([0., PAD])
        .center_y(Length::Fill)
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(shine.into()),
            border,
            ..Default::default()
        });
    let line = container(line).style(move |_| container::Style {
        background: tint,
        border,
        ..Default::default()
    });
    let glow = palette.accent.scale_alpha(tokens::LIFT_GLOW_ALPHA);
    let card = container(line)
        .height(HEIGHT)
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(palette.surface.into()),
            border,
            shadow: iced::Shadow {
                color: glow,
                offset: iced::Vector::ZERO,
                blur_radius: tokens::LIFT_GLOW_BLUR,
            },
            ..Default::default()
        });
    Some(if running {
        hot(card.into(), &own)
    } else {
        card.into()
    })
}

/// Where the card's focus stops are on a page that is `width` wide: the buttons at its end, or
/// the whole card while it has none.
pub fn stops(app: &App, left: f32, top: f32, width: f32) -> Vec<(&'static str, Rect)> {
    if matches!(app.update.step, Step::Downloading(_) | Step::Installing) {
        return vec![(MAIN, Rect::new(left, top, width, HEIGHT))];
    }
    let buttons = buttons(app, false);
    let gaps = buttons.len().saturating_sub(1) as f32 * tokens::SPACE_2;
    let mut x = left + width - PAD - gaps - buttons.iter().map(|b| b.2).sum::<f32>();
    let y = top + (HEIGHT - tokens::BUTTON_HEIGHT) / 2.;
    let stop = |(key, _, wide): (&'static str, String, f32)| {
        let rect = Rect::new(x, y, wide, tokens::BUTTON_HEIGHT);
        x += wide + tokens::SPACE_2;
        (key, rect)
    };
    buttons.into_iter().map(stop).collect()
}

pub const HEIGHT: f32 = tokens::UPDATE_HEIGHT;
const PAD: f32 = tokens::SPACE_5;
/// How strong the accent is at the icon's side.
const SHINE: f32 = 0.35;

/// The button in About, with one line under it for how it stands. The line keeps its place.
pub fn about_view<'a>(
    app: &App,
    prefix: &str,
    lit: impl Fn(&str) -> bool,
    press: impl Fn(&str) -> Message,
    palette: Palette,
) -> Element<'a, Message> {
    let line = state_line(app, palette);
    let button = !buttons(app, true).is_empty();
    let words = text(line.words)
        .size(line.size)
        .line_height(iced::Pixels(line.height))
        .shaping(text::Shaping::Advanced)
        .color_maybe(line.ink);
    let button = button.then(|| row_of(app, true, prefix, lit, press, palette));
    column![]
        .extend(button)
        .push(words)
        .spacing(tokens::SPACE_2)
        .align_x(iced::Alignment::Center)
        .into()
}

#[cfg(test)]
#[path = "app_update_tests.rs"]
mod tests;
