//! The Notifications panel (`views/dialogs/Notifications.svelte` and
//! `views/notifications/NotificationList.svelte`): a column of cards on the left over the
//! dimmed page. Needs you first, then one section per day; neighbours about
//! the same game or kind stack into one card. The rules are in `state/notices.rs`.

use crate::app::{App, Message, Section};
use crate::bridge;
use crate::focus::Direction;
use crate::i18n::t;
use crate::input::InputMode;
use crate::state::asks::buttons;
use crate::state::banners::{About, Action, Kind, Severity, Toast};
use crate::state::devices::ago_ms;
use crate::state::downloads::{DOWNLOAD_CATEGORIES, job_category};
use crate::state::navigation::Outcome;
use crate::state::notices::{self, Open, Pos, Request, RowShape, Then};
use crate::state::titles::Game;
use crate::tokens::{self, Palette};
use crate::ui::notification::{self, CardParts, CardView};
use crate::ui::{self, button::Look};
use crate::views::dialogs::question;
use crate::views::downloads as downloads_view;
use crate::views::hot;
use iced::widget::{
    Space, column, container, mouse_area, opaque, operation, row, scrollable,
    scrollable::AbsoluteOffset, text,
};
use iced::{Border, Element, Length, Subscription, Task};
use serde_json::Value;
use std::time::Duration;

/// The dialog name (`s.modal`).
pub const MODAL: &str = "notifications";
/// How often the host's notifications are read (the web app's 5 s lifecycle tick).
const POLL: Duration = Duration::from_secs(5);
const PANEL_ID: &str = "notifications-panel";
const CLEAR: &str = "notif:clear";
/// Focus while the list is empty: nothing to land on, Back closes.
const NOWHERE: &str = "notif:none";

#[derive(Clone, Debug)]
pub enum Msg {
    Poll,
    Monitor,
    Activity(u64, Option<Value>, Option<bool>),
    Left(u64),
    Outside(bool),
    Reply(Then, Result<Value, Value>),
    /// A click on a part by its focus key.
    Press(String),
}

pub fn open(app: &App) -> bool {
    app.route.modal == MODAL
}

fn read_list(app: &mut App, mut requests: Vec<Request>) -> Task<Message> {
    if open(app) && app.notification.is_some() {
        requests.retain_mut(|request| {
            if request.then == Then::Listed {
                if app.notices.requested_list.is_some() {
                    return false;
                }
                let click = app.notices.request_generation;
                app.notices.requested_list = Some(click);
                request.then = Then::Requested(click);
            }
            true
        });
    }
    run(requests)
}

fn run(requests: Vec<Request>) -> Task<Message> {
    Task::batch(requests.into_iter().map(|r| {
        let then = r.then;
        Task::perform(bridge::call(r.op, r.payload), move |result| {
            Message::Notifications(Msg::Reply(then.clone(), result))
        })
    }))
}

/// The list in the panel's order: needs you, then the newest first (as the sections draw it).
pub fn rows(app: &App) -> Vec<&Toast> {
    notices::list_order(&app.banners.items)
}

pub fn has_clear(app: &App) -> bool {
    app.banners.items.iter().any(|t| t.kind != Kind::NeedsOwner)
}

fn key(item: &Toast, col: u8) -> String {
    format!("notif:{}:{col}", item.id)
}

/// The entry id and column of a part's focus key.
fn parse(key: &str) -> Option<(&str, u8)> {
    let (id, col) = key.strip_prefix("notif:")?.rsplit_once(':')?;
    Some((id, col.parse().ok()?))
}

fn shape(item: &Toast) -> RowShape {
    RowShape {
        action: item.action.is_some(),
        // A question's second answer sits where an event has Dismiss.
        dismiss: item.kind == Kind::Event
            || matches!(&item.action, Some(Action::Ask(card)) if card.answers.len() == 2),
    }
}

fn focus_notification(app: &mut App) {
    if let Some(id) = app.notification.as_ref()
        && let Some(target) = rows(app)
            .into_iter()
            .find(|t| t.host_id.as_ref() == Some(id))
            .map(|t| key(t, 0))
    {
        app.notification = None;
        app.focus.focus(target);
    }
}

fn focus_first(app: &mut App) {
    // A question starts on its safe answer.
    let first = rows(app)
        .first()
        .map(|t| key(t, notices::is_question(t).into()));
    let to = first.unwrap_or_else(|| if has_clear(app) { CLEAR } else { NOWHERE }.to_owned());
    app.focus.focus(to);
}

/// The library game a notification is about (`notificationGame`): its cover and title.
fn game_of<'a>(app: &'a App, item: &Toast) -> Option<&'a Game> {
    match &item.action {
        Some(Action::Ask(card)) => {
            let key = card.game.as_ref()?;
            app.library.games.iter().find(|g| g.key() == *key)
        }
        Some(Action::OpenGame(target)) => find_game(app, target),
        Some(Action::OpenJob(target)) => {
            let job = app.downloads.jobs().into_iter().find(|j| &j.id == target)?;
            downloads_view::game_of(app, &job)
        }
        _ => match &item.about {
            Some(About::Game(id)) => find_game(app, id),
            _ => None,
        },
    }
}

/// The extension it is about.
fn extension_of(item: &Toast) -> Option<&str> {
    match (&item.action, &item.about) {
        (Some(Action::ExtensionUpdate { id, .. }), _) | (_, Some(About::Extension(id))) => Some(id),
        _ => None,
    }
}

/// The game's cover or the extension's icon.
fn picture_of<'a>(app: &'a App, item: &Toast) -> Option<&'a ui::cover::Art> {
    if matches!(item.action, Some(Action::AppUpdate(_))) {
        return Some(ui::app_art());
    }
    match game_of(app, item) {
        Some(game) => app.covers.art.get(&game.key()),
        None => crate::views::store::icon_of(app, extension_of(item)?),
    }
}

/// This host's copy first, else any host's. The host names a game by its store's id
/// (`steam:620`), the library by one of its own.
fn find_game<'a>(app: &'a App, id: &str) -> Option<&'a Game> {
    let games = &app.library.games;
    let is = |g: &&Game| {
        let named = |source, own| id == format!("{source}:{own}");
        g.id == id
            || g.key() == id
            || (g.text("source").zip(g.text("source_id"))).is_some_and(|(s, own)| named(s, own))
    };
    let mut local = games.iter().filter(|g| g.host_id == "local");
    local.find(is).or_else(|| games.iter().find(is))
}

/// The stack a notification joins: by game, else by kind; needs-you never stacks.
fn stack_key(app: &App, item: &Toast) -> String {
    if item.kind == Kind::NeedsOwner {
        return String::new();
    }
    match game_of(app, item) {
        Some(game) => format!("game:{}", game.key()),
        None => format!("kind:{:?}", notices::category(item)),
    }
}

fn label(app: &App, item: &Toast) -> String {
    game_of(app, item).map_or_else(
        || notices::category_label(app.language, notices::category(item)),
        |g| g.title.clone(),
    )
}

/// Opens a game's page from Library (`openGame`).
fn open_game(app: &mut App, game_key: String) {
    app.go(Section::Library);
    app.route.selected = Some(game_key);
}

fn close(app: &mut App) {
    if let Outcome::Restore(to, _) = app.route.close_modal() {
        app.focus
            .focus(to.unwrap_or_else(|| app.route.section.focus_key()));
    }
}

/// The panel closes when it is open.
pub fn leave(app: &mut App) {
    if open(app) {
        close(app);
    }
}

/// Opens the panel (the bell, Select, a banner without an action).
pub fn show(app: &mut App) {
    if app.route.modal.is_empty() {
        let focused = app.focus.focused.clone();
        app.route.open_modal(MODAL, focused);
    }
}

/// An entry's action (`openNotificationAction`), from the list or a banner.
pub fn take(app: &mut App, id: &str, action: Option<Action>) -> Task<Message> {
    let now = app.now();
    let taken = notices::take_action(&mut app.banners, id, action, now, app.playing);
    let mut tasks = vec![run(taken.requests)];
    if taken.closes {
        leave(app);
        if !app.route.modal.is_empty() {
            return Task::batch(tasks);
        }
    }
    match taken.open {
        Open::Nothing => {}
        Open::Game(target) => {
            if let Some(game) = find_game(app, &target).map(Game::key) {
                open_game(app, game);
            }
        }
        Open::Job(target) => {
            // A save upload or move is not listed in Downloads; its game page has its actions.
            let job = app.downloads.jobs().into_iter().find(|j| j.id == target);
            // So has the end of a game's setup.
            let set_up = job
                .as_ref()
                .and_then(|j| j.extension.as_ref()?["game"].as_str());
            let set_up = set_up.and_then(|id| find_game(app, id)).map(Game::key);
            let owner = set_up.or(job
                .filter(|j| !DOWNLOAD_CATEGORIES.contains(&job_category(j)))
                .and_then(|j| downloads_view::game_of(app, &j).map(Game::key)));
            match owner {
                Some(game) => open_game(app, game),
                None => app.go(Section::Downloads),
            }
        }
        Open::Devices => app.go(Section::Devices),
        Open::Downloads => app.go(Section::Downloads),
        Open::Extension(id) => {
            tasks.push(crate::views::settings::ext_sources::check_extension(
                app, &id,
            ));
        }
        Open::AppUpdate => tasks.push(crate::views::app_update::take(app)),
        Open::Ask(id) => question::open(app, &id),
        Open::Join(request) => tasks.push(crate::views::devices::open_join(app, request)),
    }
    Task::batch(tasks)
}

/// A button of an entry: the question's answer at this place, else the entry's action.
pub fn act(app: &mut App, id: &str, at: usize) -> Task<Message> {
    let item = app.banners.items.iter().find(|t| t.id == id);
    match item.and_then(|t| t.action.clone()) {
        Some(Action::Ask(card)) if !card.answers.is_empty() => {
            question::answer_card(app, &card, at)
        }
        _ => take(app, id, None),
    }
}

/// Dismiss, with focus kept in the list: the next item, else the previous one.
pub fn dismiss(app: &mut App, id: &str) -> Task<Message> {
    let at = rows(app).iter().position(|t| t.id == id);
    let now = app.now();
    let request = notices::dismiss(&mut app.banners, id, now, app.playing);
    if open(app)
        && let Some(at) = at
    {
        let left = rows(app);
        match left
            .get(at)
            .or_else(|| at.checked_sub(1).and_then(|i| left.get(i)))
        {
            Some(next) => {
                let next = key(next, 0);
                app.focus.focus(next);
            }
            None => focus_first(app),
        }
    }
    run(request.into_iter().collect())
}

/// Tab order follows the DOM. Directional movement uses panel_move below.
pub fn tab_items(app: &App) -> Vec<crate::focus::Item> {
    use crate::focus::{Item, Rect};
    let mut keys = Vec::new();
    if has_clear(app) {
        keys.push(CLEAR.to_owned());
    }
    for item in rows(app) {
        keys.push(key(item, 0));
        let shape = shape(item);
        if shape.action {
            keys.push(key(item, 1));
        }
        if shape.dismiss {
            keys.push(key(item, 2));
        }
    }
    keys.into_iter()
        .map(|key| Item::new(key, Rect::new(0., 0., 0., 0.)))
        .collect()
}

/// A or Enter, or a click, on a part of the panel.
pub fn confirm(app: &mut App, key: &str) -> Option<Task<Message>> {
    if key == CLEAR {
        let now = app.now();
        app.banners.clear(now, app.playing);
        focus_first(app);
        return Some(Task::none());
    }
    let (id, col) = parse(key)?;
    let id = id.to_owned();
    let event = |t: &Toast| t.id == id && t.kind == Kind::Event;
    Some(match col {
        2 if app.banners.items.iter().any(event) => dismiss(app, &id),
        1 | 2 => act(app, &id, usize::from(col) - 1),
        _ => take(app, &id, None),
    })
}

pub fn owns(key: &str) -> bool {
    key.starts_with("notif:")
}

/// Focus is on a question's answer: a press there sends it.
pub fn on_answer(app: &App) -> bool {
    let at = app.focus.focused.as_deref().and_then(parse);
    open(app)
        && at.is_some_and(|(id, col)| {
            let mut items = app.banners.items.iter();
            col > 0 && items.any(|t| t.id == id && notices::is_question(t))
        })
}

/// Directions inside the open panel (`panelMove`); the page behind never takes focus.
pub fn step(app: &mut App, direction: Direction) -> Option<Task<Message>> {
    if !open(app) {
        return None;
    }
    let list = rows(app);
    let shapes: Vec<RowShape> = list.iter().map(|t| shape(t)).collect();
    let focused = app.focus.focused.as_deref().unwrap_or_default();
    let pos = if focused == CLEAR {
        Some(Pos { row: -1, col: 0 })
    } else {
        parse(focused).and_then(|(id, col)| {
            let row = list.iter().position(|t| t.id == id)?;
            Some(Pos {
                row: row as i32,
                col,
            })
        })
    };
    let next = match pos {
        Some(pos) => notices::panel_move(direction, pos, &shapes, has_clear(app)),
        None => (!list.is_empty()).then_some(Pos { row: 0, col: 0 }),
    };
    let Some(next) = next else {
        return Some(Task::none());
    };
    let target = if next.row < 0 {
        CLEAR.to_owned()
    } else {
        key(list[next.row as usize], next.col)
    };
    app.focus.focus(target);
    // The list follows its focus (`overlay`); at its start the heading shows too.
    Some(if next.row <= 0 && app.input.mode != InputMode::Mouse {
        operation::scroll_to(PANEL_ID, AbsoluteOffset { x: 0., y: 0. })
    } else {
        Task::none()
    })
}

fn activity(app: &mut App, local: Option<bool>, receiver: Option<bool>) {
    let state = &mut app.notices;
    if let Some(running) = local {
        state.local_running = running
    }
    if let Some(running) = receiver {
        state.receiver_running = running
    }
    state.activity_revision = state.activity_revision.wrapping_add(1);
    app.playing = state.local_running || state.receiver_running;
    if app.playing {
        app.banners.hide_all();
    }
}

/// Consume the fast launch status too. A delayed background read must never
/// overwrite a newer play or disconnect event.
pub fn play_status(app: &mut App, msg: &Message) {
    use crate::state::game_page::Then as Game;
    use crate::views::game::Msg::Reply;
    match msg {
        Message::Game(Reply(Game::HostStatus, Ok(v))) => {
            activity(app, v["local_game_running"].as_bool(), None)
        }
        Message::Game(Reply(Game::ReceiverStatus(attempt), Ok(v)))
            if app.game.accepts_receiver_status(*attempt) =>
        {
            activity(app, None, v["running"].as_bool())
        }
        _ => {}
    }
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Outside(down) => {
            let pressed = std::mem::replace(&mut app.notices.outside_pressed, down);
            if open(app) && !down && pressed {
                close(app)
            }
            Task::none()
        }
        Msg::Left(generation) => {
            if generation == app.notices.panel_generation {
                app.notices.leaving = false;
            }
            Task::none()
        }
        Msg::Monitor => {
            if app.notices.monitor.is_some() {
                return Task::none();
            }
            let revision = app.notices.activity_revision;
            app.notices.monitor = Some(revision);
            Task::perform(
                async {
                    let (host, receiver) = tokio::join!(
                        bridge::call("control", serde_json::json!({"type":"status"})),
                        bridge::call("receiver.status", serde_json::json!({}))
                    );
                    let running = receiver.ok().and_then(|r| r["running"].as_bool());
                    (host.ok(), running)
                },
                move |(local, receiver)| {
                    Message::Notifications(Msg::Activity(revision, local, receiver))
                },
            )
        }
        Msg::Activity(revision, host, receiver) => {
            app.notices.monitor = None;
            let local = host
                .as_ref()
                .and_then(|s| s["local_game_running"].as_bool());
            if revision == app.notices.activity_revision && (local.is_some() || receiver.is_some())
            {
                activity(app, local, receiver);
                // A game a device started shows Playing without the game page open.
                if let Some(status) = &host {
                    app.library.apply_host_status(status)
                }
            }
            update(app, Msg::Poll)
        }
        Msg::Poll => {
            let requests = app.notices.poll();
            read_list(app, requests)
        }
        Msg::Reply(Then::Acted, Err(error)) => {
            let line = error["message"]
                .as_str()
                .or(error.as_str())
                .unwrap_or_default()
                .to_owned();
            app.notify(&line, Severity::Warning, None);
            Task::none()
        }
        Msg::Reply(Then::Tried(id), result) => {
            let mut key = "notif.controllerFailed";
            if let Ok(reply) = result {
                if reply["ok"] != false {
                    return dismiss(app, &id);
                }
                if reply["error"] == "not-found" {
                    key = "notif.notInLibrary";
                }
            }
            app.notify(&t(app.language, key), Severity::Warning, None);
            Task::none()
        }
        Msg::Reply(Then::Joined, result) => {
            let refused = match &result {
                Ok(reply) => reply["ok"] == false,
                Err(_) => true,
            };
            if refused {
                let cause = match result {
                    Ok(reply) => reply["error"].to_string(),
                    Err(error) => error.to_string(),
                };
                mygs_library::log::line("native", &format!("controllers.join failed: {cause}"));
                let words = t(app.language, "notif.joinFailed");
                app.notify(&words, Severity::Warning, None);
            }
            Task::none()
        }
        Msg::Reply(then, result) => {
            let (now, wall, playing) = (app.now(), crate::state::banners::wall_ms(), app.playing);
            // The Tauri app's `desktopNotices`: away from the window and not playing.
            app.notices.desktop = !crate::app::window_focused() && !playing;
            if let (Then::Listed | Then::Requested(_), Ok(reply)) = (&then, &result) {
                app.asks.noticed(reply);
            }
            // Only a list requested after this click can establish absence.
            let then = match then {
                Then::Requested(generation) => {
                    if app.notices.requested_list != Some(generation) {
                        return Task::none();
                    }
                    app.notices.requested_list = None;
                    if !open(app) || app.notification.is_none() {
                        return Task::none();
                    }
                    if generation != app.notices.request_generation {
                        return read_list(app, vec![notices::list()]);
                    }
                    if let Some(id) = app.notification.as_deref()
                        && let Ok(reply) = &result
                        && let Some(rows) = reply["notifications"].as_array()
                    {
                        if let Some(row) = rows
                            .iter()
                            .find(|row| row["id"] == id && row["resolved"] != true)
                        {
                            app.banners.add_host(row, false, wall, now, playing);
                        } else {
                            app.notification = None;
                        }
                    }
                    Then::Listed
                }
                Then::Listed if app.notification.is_some() => return Task::none(),
                other => other,
            };
            let listed = matches!(then, Then::Listed);
            let tasks = run(app
                .notices
                .reply(then, result, &mut app.banners, wall, now, playing));
            if listed && open(app) {
                if let Some(taken) = clicked(app) {
                    return Task::batch([tasks, taken]);
                }
                focus_notification(app);
            }
            tasks
        }
        Msg::Press(key) => {
            app.focus.focus(key.clone());
            confirm(app, &key).unwrap_or_else(Task::none)
        }
    }
}

/// The entry of a clicked desktop notification takes its action once it is listed.
fn clicked(app: &mut App) -> Option<Task<Message>> {
    let id = app.notification.as_ref()?;
    let target = rows(app)
        .into_iter()
        .find(|t| t.host_id.as_ref() == Some(id) && t.action.is_some())
        .map(|t| t.id.clone())?;
    app.notification = None;
    Some(take(app, &target, None))
}

/// Follows the route: opening the panel hides the banners, reads the host's list and puts
/// focus on the first item. The bell's count follows the list.
pub fn sync(app: &mut App) -> Task<Message> {
    // A question is listed after the notification that names it.
    let asked = |t: &Toast| t.is_ask() && t.host_id == app.notification;
    let mut task = if open(app) && app.notification.is_some() && app.banners.items.iter().any(asked)
    {
        clicked(app).unwrap_or_else(Task::none)
    } else {
        Task::none()
    };
    for item in &mut app.banners.items {
        if let Some(Action::GroupJoin(request)) = &item.action
            && let Some(words) = app.devices.join_words(request, app.language)
        {
            item.message = words;
        }
    }
    let now_open = open(app);
    if now_open && !app.notifications_open {
        app.notices.panel_generation = app.notices.panel_generation.wrapping_add(1);
        app.notices.leaving = false;
        app.notices.outside_pressed = false;
        app.banners.hide_all();
        focus_first(app);
        let named = app.banners.items.iter().filter_map(extension_of);
        let named = named.map(str::to_owned).collect();
        let icons = crate::views::store::read_icons(app, named);
        task = Task::batch([read_list(app, vec![notices::list()]), icons]);
    }
    // An entry can leave while it has focus: its question was answered.
    if now_open
        && app.focus.focused.as_deref().is_none_or(|key| {
            !key.starts_with("chrome:") && tab_items(app).iter().all(|item| item.key != key)
        })
    {
        focus_first(app);
    }
    if let Some(history) = &mut app.notices.history
        && let Err(error) = history.sync(&app.banners.items)
    {
        mygs_library::log::line(
            "native",
            &format!("notification history write failed: {}", error.kind()),
        );
        app.notices.history = None;
    }
    if !now_open && app.notifications_open {
        app.notification = None;
        if !app.reduced_motion() && app.route.modal.is_empty() {
            app.notices.leaving = true;
            let generation = app.notices.panel_generation;
            task = Task::perform(
                async { tokio::time::sleep(tokens::MOTION_DRILL).await },
                move |_| Message::Notifications(Msg::Left(generation)),
            );
        }
    }
    app.notifications_open = now_open;
    app.needs_you = app.banners.needs_you();
    task
}

pub fn subscription(_app: &App) -> Subscription<Message> {
    iced::time::every(POLL).map(|_| Message::Notifications(Msg::Monitor))
}

fn lit(app: &App, key: &str) -> bool {
    crate::views::library::lit(app, key)
}

fn press(key: &str) -> Message {
    Message::Notifications(Msg::Press(key.to_owned()))
}

fn card<'a>(
    app: &'a App,
    item: &'a Toast,
    stacked: bool,
    now: f64,
    palette: Palette,
) -> Element<'a, Message> {
    let keys = [key(item, 0), key(item, 1), key(item, 2)];
    let lit = keys.clone().map(|k| lit(app, &k));
    let action = match buttons(item.action.as_ref(), app.language) {
        Some(labels) => Some(notification::answers(
            labels,
            notification::ROOM,
            [lit[1], lit[2]],
            palette,
            |i| press(&keys[i + 1]),
            |i, b| hot(b, &keys[i + 1]),
        )),
        None => notification::action_button(item, app.language, lit[1], palette, press(&keys[1]))
            .map(|b| hot(b, &keys[1])),
    };
    let dismiss = notification::dismiss_button(item, lit[2], palette, press(&keys[2]))
        .map(|b| hot(b, &keys[2]));
    let view = CardView {
        item,
        label: label(app, item),
        cover: picture_of(app, item),
        stacked,
        when: ago_ms(app.language, item.time, now, false),
        lit,
    };
    let card = hot(
        notification::card(
            view,
            CardParts {
                open: press(&keys[0]),
                action,
                dismiss,
            },
            palette,
        ),
        &keys[0],
    );
    // What a question offers can change too, under the same id.
    let answers = buttons(item.action.as_ref(), app.language);
    ui::motion::entry((&item.id, answers), card)
}

/// A stack: one card for a game or a kind, its notifications as lines.
fn stack<'a>(
    app: &'a App,
    items: Vec<&'a Toast>,
    now: f64,
    palette: Palette,
) -> Element<'a, Message> {
    let lead = items[0];
    let head = row![
        notification::thumb(lead, picture_of(app, lead), true, palette),
        text(label(app, lead))
            .size(tokens::TYPE_12)
            .font(tokens::FONT_BOLD)
            .color(palette.muted),
        ui::badge::badge(items.len(), ui::badge::Count::List, palette),
    ]
    .spacing(tokens::SPACE_3)
    .align_y(iced::Alignment::Center);
    let lines = items
        .into_iter()
        .fold(column![head].spacing(tokens::SPACE_1), |c, item| {
            c.push(card(app, item, true, now, palette))
        });
    // The lines hold their own Dismiss, nearer the corner than words.
    let pad = CARD.right(CARD.right - notification::CORNER);
    material(lines.into(), pad, palette)
}

/// The room inside a card.
const CARD: iced::Padding = iced::Padding {
    bottom: tokens::SPACE_1,
    top: tokens::TYPE_14,
    left: tokens::TYPE_14,
    right: tokens::TYPE_14,
};

/// The panel's material, on every card.
fn material<'a>(
    content: Element<'a, Message>,
    pad: iced::Padding,
    p: Palette,
) -> Element<'a, Message> {
    container(content)
        .padding(iced::Padding {
            top: pad.top + tokens::LINE,
            bottom: pad.bottom + tokens::LINE,
            left: pad.left + tokens::LINE,
            right: pad.right + tokens::LINE,
        })
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(p.surface.into()),
            border: Border {
                radius: tokens::RADIUS_CARD.into(),
                color: p.track,
                width: tokens::LINE,
            },
            ..Default::default()
        })
        .into()
}

/// The panel over the dimmed page while it is open.
pub fn overlay(app: &App) -> Option<Element<'_, Message>> {
    if !open(app) && !app.notices.leaving {
        return None;
    }
    let palette = tokens::DARK;
    let now = crate::state::banners::wall_ms();
    let total = app.banners.items.len();
    let mut actions = row![]
        .spacing(tokens::SPACE_2)
        .align_y(iced::Alignment::Center);
    if has_clear(app) {
        actions = actions.push(hot(
            ui::button::action(
                t(app.language, "notif.clearAll"),
                None,
                Look::Text,
                lit(app, CLEAR),
                palette,
                Some(press(CLEAR)),
            ),
            CLEAR,
        ));
    }
    let header = material(
        container(ui::page::section_header(
            t(app.language, "window.notifications"),
            (total > 0).then_some(total),
            Some(actions.into()),
            palette,
        ))
        .center_y(tokens::SPACE_10)
        .into(),
        // Clear all is bare words: as far from the edge as the heading.
        iced::Padding::new(tokens::SPACE_2).horizontal(tokens::SPACE_4),
        palette,
    );
    let header = if total == 0 {
        ui::bound(NOWHERE, header)
    } else {
        header
    };
    let mut list = column![].spacing(tokens::SPACE_2);
    if total == 0 {
        list = list.push(material(
            container(
                column![
                    ui::icon("bell", tokens::SPACE_8, palette.muted),
                    text(t(app.language, "notif.empty"))
                        .shaping(text::Shaping::Advanced)
                        .line_height(text::LineHeight::Relative(1.65))
                        .size(tokens::TYPE_14)
                        .color(palette.muted),
                ]
                .spacing(tokens::SPACE_3)
                .align_x(iced::Alignment::Center),
            )
            .center_x(Length::Fill)
            .padding(
                iced::Padding::ZERO
                    .top(tokens::SPACE_12 - tokens::TYPE_14)
                    .bottom(tokens::SPACE_12 - tokens::SPACE_1),
            )
            .into(),
            CARD,
            palette,
        ));
    }
    for (i, section) in notices::sections(&app.banners.items, now, app.language)
        .into_iter()
        .enumerate()
    {
        let label = section.label.to_uppercase();
        let font = ui::heading_font(&label, tokens::face(800));
        list =
            list.push(
                container(
                    text(label)
                        .shaping(text::Shaping::Advanced)
                        .size(tokens::TYPE_11)
                        .font(font)
                        .line_height(iced::Pixels(tokens::TYPE_14 + tokens::LINE))
                        // It is on the dimmed page, which is dark.
                        .color(tokens::DARK.fg),
                )
                .padding(iced::Padding::ZERO.left(tokens::SPACE_3 / 2.).top(
                    if i == 0 {
                        tokens::LINE * 2.
                    } else {
                        tokens::SPACE_3 / 2.
                    },
                )),
            );
        for bundle in notices::bundle(section.items, |item| stack_key(app, item)) {
            list = list.push(if bundle.len() == 1 {
                card(app, bundle[0], false, now, palette)
            } else {
                stack(app, bundle, now, palette)
            });
        }
    }
    // The scroll area is wider than the column by as much as a focused card's glow needs.
    let glow = iced::Padding::ZERO
        .left(tokens::SPACE_3)
        .right(tokens::SPACE_6);
    let list = scrollable(list.padding(glow.bottom(tokens::SPACE_6)))
        .id(PANEL_ID)
        .height(Length::Fill)
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::hidden(),
        ));
    let shown = app.input.mode.shows_focus();
    let list = ui::motion::follow(list, app.focus.focused.clone(), shown);
    let list = container(list).padding(iced::Padding::ZERO.left(-glow.left).right(-glow.right));
    let panel = column![header, list]
        .spacing(tokens::UTILITY_GAP)
        .width(tokens::NOTIFICATION_PANEL_WIDTH);
    // The panel keeps its own presses; only the frosted page around it closes.
    let panel = ui::slide_left::panel(opaque(panel), open(app), app.reduced_motion());
    let page = row![panel, Space::new().width(Length::Fill)].padding(iced::Padding {
        top: tokens::SPACE_3,
        left: tokens::SPACE_3,
        bottom: tokens::FOOTER_HEIGHT,
        ..iced::Padding::ZERO
    });
    // A press on the frosted page closes the panel; the window bar (the bell) stays live.
    let backdrop = mouse_area(container(page).width(Length::Fill).height(Length::Fill))
        .on_press(Message::Notifications(Msg::Outside(true)))
        .on_release(Message::Notifications(Msg::Outside(false)));
    Some(
        container(backdrop)
            .padding(iced::Padding {
                top: tokens::WINDOW_CHROME_HEIGHT,
                ..iced::Padding::ZERO
            })
            .into(),
    )
}

#[cfg(test)]
#[path = "notifications_tests.rs"]
mod tests;
