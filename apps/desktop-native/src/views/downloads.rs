//! The Downloads section (`views/downloads/DownloadsPage.svelte`): Active, Queued and
//! Finished for this host and the paired hosts, each row with its buttons, Clear on Finished
//! and the "Delete downloaded files?" question. The logic is in `state/downloads.rs`; this
//! module runs its requests through the bridge, polls, lays out the focus items and draws.
use crate::app::{App, Message, Section};
use crate::bridge;
use crate::components::job_row::{self, JobRowView};
use crate::focus::{GroupInfo, Item, Layout, Rect};
use crate::i18n::{tr, tr_with};
use crate::state::dialogs::{answers, choice};
use crate::state::downloads::{self, Job, Request, RowAction};
use crate::state::titles::Game;
use crate::tokens::{self, Palette};
use crate::ui::dialog::Hold;
use crate::ui::{self, button::Look};
use crate::views::settings::{ext_sources, recomp_changes};
use crate::views::window::{Part, Sheet};
use crate::views::{app_update, hot};
use iced::widget::{column, container, mouse_area, scrollable, text};
use iced::{Element, Length, Subscription, Task};
use std::collections::HashMap;
use std::time::Duration;

/// How often the open page reads the lists (`POLL_MS`).
const POLL: Duration = Duration::from_secs(2);
/// How often the lists are read elsewhere, for the tab's count and the Library's covers (the
/// web app's 5 s lifecycle tick).
const BACKGROUND_POLL: Duration = Duration::from_secs(5);
/// The dialog name of the Clear question (`s.modal`).
pub const ASK_CLEAR: &str = "clear-downloads";
const RETRY: &str = "downloads:retry-runtime";
const READ_AGAIN: &str = "downloads:read-again";
const CLEAR: &str = "downloads:clear";
const OPEN_LIBRARY: &str = "downloads:open-library";
const DELETE: &str = "downloads:delete";
const KEEP: &str = "downloads:keep";
const PREFIX: &str = "downloads:";

#[derive(Clone, Debug)]
pub enum Msg {
    Refreshed,
    Runtime(String, Result<serde_json::Value, serde_json::Value>),
    Reply(
        downloads::Then,
        Result<serde_json::Value, serde_json::Value>,
    ),
    /// A click on a control by its focus key.
    Press(String),
    Drag(String),
    Over(String),
    PointerY(f32),
    MotionFrame(std::time::Instant),
    Drop(bool),
    Poll,
}

/// The Downloads page is the screen.
pub fn on_page(app: &App) -> bool {
    app.route.section == Section::Downloads && app.route.selected.is_none()
}

pub(super) fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// This host, then the paired hosts that are online (`connectedHosts`).
fn hosts(app: &App) -> Vec<String> {
    std::iter::once("local".to_owned())
        .chain(
            app.library
                .connected
                .iter()
                .filter(|h| *h != "local")
                .cloned(),
        )
        .collect()
}

fn run(requests: Vec<Request>) -> Task<Message> {
    Task::batch(requests.into_iter().map(|r| {
        let then = r.then;
        Task::perform(bridge::call(r.op, r.payload), move |result| {
            Message::Downloads(Msg::Reply(then.clone(), result))
        })
    }))
}

/// The owner's answer to a waiting recomp: yes for the file shown, or no, which cancels it.
/// `None` while another action runs or when the row no longer waits with that file.
pub(super) fn answer(app: &mut App, row: &str, file: Option<&str>) -> Option<Task<Message>> {
    let requests = match file {
        Some(file) => app.downloads.accept(row, file),
        None => app.downloads.act(row, RowAction::Cancel),
    };
    (!requests.is_empty()).then(|| run(requests))
}

/// Reads every host's list (at start, on the page and on the poll).
pub fn read(app: &mut App) -> Task<Message> {
    let hosts = hosts(app);
    run(app.downloads.read(&hosts))
}

/// The store id a library game's jobs name (`installSource`).
fn store_id(app: &App) -> impl Fn(&Game) -> Option<String> + '_ {
    |game| {
        app.game
            .store_of(game)
            .and_then(|s| s["identity"]["id"].as_str().map(str::to_owned))
    }
}

/// The game a row belongs to, for its cover and title.
pub(crate) fn game_of<'a>(app: &'a App, job: &Job) -> Option<&'a Game> {
    downloads::game_for_job(job, &app.library.games, &store_id(app))
}

/// One row's buttons: action, label, icon and width, in order (`JobRow`'s actions).
fn row_buttons(job: &Job) -> Vec<(&'static str, &'static str, &'static str, f32)> {
    let actions = downloads::job_actions(job);
    let view = downloads::row_view(job, 0.0);
    let mut buttons = Vec::new();
    if let Some(toggle) = actions.toggle {
        buttons.push((
            toggle,
            view.toggle_label,
            view.toggle_icon,
            tokens::JOB_BUTTON_WIDTH,
        ));
    }
    if actions.clear && job.host_id.is_none() {
        buttons.push(("clear", "", "trash-2", tokens::JOB_ICON_BUTTON_WIDTH));
    }
    if actions.cancel {
        buttons.push(("cancel", tr("Cancel"), "x", tokens::JOB_BUTTON_WIDTH));
    }
    buttons
}

fn button_key(job: &Job, action: &str) -> String {
    format!("job:{}:{action}", job.key())
}

/// The row key and the action of a row button's focus key.
fn parse_key(key: &str) -> Option<(&str, &str)> {
    key.strip_prefix("job:")?.rsplit_once(':')
}

/// A part of the page. `clear`: Clear sits on its header; `queued`: its rows can change places.
struct Group {
    title: String,
    jobs: Vec<Job>,
    clear: bool,
    queued: bool,
}

fn sections(app: &App) -> Vec<Group> {
    let mut groups = app.downloads.groups();
    app.downloads.preview(&mut groups.queued);
    let local_finished = groups.finished.iter().any(|j| j.host_id.is_none());
    let mut list = Vec::new();
    let mut add = |title, jobs, clear, queued| {
        list.push(Group {
            title,
            jobs,
            clear,
            queued,
        })
    };
    if !groups.now.is_empty() {
        let active = crate::i18n::t(app.language, "downloads.active");
        add(active, groups.now, false, false);
    }
    if !groups.queued.is_empty() {
        add(tr("Queued").into(), groups.queued, false, true);
    }
    if !groups.finished.is_empty() {
        add(
            tr("Finished").into(),
            groups.finished,
            local_finished,
            false,
        );
    }
    list
}

fn retry_game(app: &App) -> Option<&Game> {
    let (key, true) = app.downloads.runtime.as_ref()? else {
        return None;
    };
    app.library.games.iter().find(|g| g.key() == *key)
}

fn empty(app: &App) -> bool {
    let d = &app.downloads;
    d.loaded && d.error.is_none() && sections(app).is_empty()
}

/// How high the card of an empty page is: what the window has left under the title, if that is
/// less than its full height.
fn empty_height(app: &App) -> f32 {
    let around = update_height(app)
        + tokens::WINDOW_CHROME_HEIGHT
        + tokens::HEADER_HEIGHT
        + tokens::SPACE_10
        + tokens::FOOTER_HEIGHT;
    let least = EMPTY_CONTENT + 2. * tokens::SPACE_8;
    (app.window_size.height - around).clamp(least, tokens::EMPTY_MIN)
}

/// The icon, the line and the button of that card.
const EMPTY_CONTENT: f32 =
    tokens::EMPTY_ICON + tokens::ITEM_NORMAL_LINE + tokens::BUTTON_HEIGHT + 2. * tokens::SPACE_5;

/// The room of the card about MyGS's own update, above everything.
fn update_height(app: &App) -> f32 {
    match app.update.found {
        Some(_) => app_update::HEIGHT + tokens::SPACE_8,
        None => 0.,
    }
}

/// How high the placeholders are that stand for the rows until this device's list is read.
const READING: f32 = 2. * tokens::JOB_ROW_HEIGHT + tokens::SPACE_2;

/// The page's controls with their boxes, laid out as the view draws them.
pub(super) fn layout(app: &App) -> Vec<(String, Rect)> {
    let mut out = Vec::new();
    let window = app.window_size.width;
    let end = window - tokens::gutter(window);
    let mut y = tokens::WINDOW_CHROME_HEIGHT + tokens::HEADER_HEIGHT;
    let button = |end: f32, y: f32| {
        Rect::new(
            end - tokens::JOB_BUTTON_WIDTH,
            y,
            tokens::JOB_BUTTON_WIDTH,
            tokens::BUTTON_HEIGHT,
        )
    };
    if app.update.found.is_some() {
        let left = tokens::gutter(window);
        let stops = app_update::stops(app, left, y, ui::page::width(window)).into_iter();
        out.extend(stops.map(|(key, rect)| (format!("{PREFIX}{key}"), rect)));
        y += update_height(app);
    }
    if !app.downloads.loaded {
        y += READING + tokens::SPACE_8;
    }
    if app.downloads.error.is_some() {
        let inset = (ui::empty::ERROR_HEIGHT - tokens::BUTTON_HEIGHT) / 2.;
        let rect = button(end - ui::empty::ERROR_PAD, y + inset);
        out.push((READ_AGAIN.to_owned(), rect));
        y += ui::empty::ERROR_HEIGHT + tokens::SPACE_8;
    }
    if app.downloads.action_error.is_some() {
        y += ui::empty::ERROR_HEIGHT + tokens::SPACE_8;
    }
    if retry_game(app).is_some() {
        out.push((RETRY.to_owned(), button(end, y)));
        y += tokens::BUTTON_HEIGHT + tokens::SPACE_8 + tokens::SPACE_6;
    }
    if empty(app) {
        let bottom = y + (empty_height(app) + EMPTY_CONTENT) / 2.;
        let (width, height) = (
            ui::button::width(tr("Open Library"), false, Look::Primary),
            tokens::BUTTON_HEIGHT,
        );
        let rect = Rect::new((window - width) / 2., bottom - height, width, height);
        out.push((OPEN_LIBRARY.to_owned(), rect));
        return out;
    }
    for Group { jobs, clear, .. } in sections(app) {
        if clear {
            out.push((CLEAR.to_owned(), button(end, y)));
        }
        y += tokens::BUTTON_HEIGHT + tokens::SPACE_3;
        for job in &jobs {
            let buttons = row_buttons(job);
            let mut x = end - tokens::LINE - tokens::SPACE_5 + tokens::SPACE_2
                - buttons.iter().map(|b| b.3 + tokens::SPACE_2).sum::<f32>();
            for (action, _, _, width) in buttons {
                let rect = Rect::new(
                    x,
                    y + (tokens::JOB_ROW_HEIGHT - tokens::BUTTON_HEIGHT) / 2.0,
                    width,
                    tokens::BUTTON_HEIGHT,
                );
                out.push((button_key(job, action), rect));
                x += width + tokens::SPACE_2;
            }
            y += tokens::JOB_ROW_HEIGHT + tokens::SPACE_2;
        }
        y += tokens::SPACE_8 - tokens::SPACE_2;
    }
    out
}

/// The page's focus items: one grid, so Clear, between the rows, lies on the way through them.
pub fn items(app: &App, items: &mut Vec<Item>, groups: &mut HashMap<String, GroupInfo>) {
    let group = GroupInfo {
        layout: Layout::Grid,
        order: 1,
    };
    groups.insert("downloads".into(), group);
    let controls = layout(app).into_iter();
    items.extend(controls.map(|(key, rect)| Item::new(key, rect).in_group("downloads")));
}

/// A or Enter, or a click, on one of the page's controls.
pub fn confirm(app: &mut App, key: &str) -> Option<Task<Message>> {
    let own = key.strip_prefix(PREFIX);
    if let Some(task) = own.and_then(|key| app_update::confirm(app, key)) {
        settle(app);
        return Some(task);
    }
    let requests = match key {
        READ_AGAIN => return Some(read(app)),
        RETRY => {
            let key = retry_game(app)?.key();
            let retry = app.game.retry_runtime(&key, app.display);
            if !retry.is_empty() {
                app.downloads.runtime = None;
                app.go(Section::Library);
                app.route.selected = Some(key);
            }
            return Some(crate::views::game::run(retry));
        }
        OPEN_LIBRARY => {
            app.go(Section::Library);
            return Some(Task::none());
        }
        CLEAR => app.downloads.clear_finished(),
        DELETE => app.downloads.confirm_clear(),
        KEEP => {
            app.downloads.close_clear();
            Vec::new()
        }
        _ => {
            let (row, action) = parse_key(key)?;
            if action == "review" {
                let jobs = app.downloads.jobs();
                if let Some(job) = jobs.iter().find(|j| j.key() == row)
                    && downloads::release_changed(job)
                {
                    return Some(ext_sources::check_release(app, job));
                }
                return Some(recomp_changes::review(app, row, key));
            }
            let action = match action {
                "cancel" => RowAction::Cancel,
                "clear" => RowAction::Clear,
                toggle => RowAction::of(toggle),
            };
            app.downloads.act(row, action)
        }
    };
    let task = run(requests);
    Some(Task::batch([task, sync(app)]))
}

/// LT or RT on a queued row of this host moves it one place (`handleAction`).
pub fn reorder(app: &mut App, action: &str) -> Option<Task<Message>> {
    let delta = match action {
        "previous-settings" => -1,
        "next-settings" => 1,
        _ => return None,
    };
    if !on_page(app) || !app.route.modal.is_empty() {
        return None;
    }
    let (row, _) = parse_key(app.focus.focused.as_deref()?)?;
    let row = row.to_owned();
    let at =
        (!app.reduced_motion()).then(|| app.motion_input.unwrap_or_else(std::time::Instant::now));
    Some(run(app.downloads.reorder(&row, delta, at)))
}

/// Whether LT and RT move the focused row.
pub fn queued(app: &App) -> bool {
    let row = app.focus.focused.as_deref().and_then(parse_key);
    on_page(app)
        && app.route.modal.is_empty()
        && row.is_some_and(|(row, _)| app.downloads.moves(row))
}

/// Focus stays on the page after the rows change: a row whose toggle changed keeps it on the new
/// one, and a row that left hands it to the page's first control. Neither is ever one that
/// cancels or removes.
pub(super) fn settle(app: &mut App) {
    if !on_page(app) || !app.route.modal.is_empty() {
        return;
    }
    let Some(focused) = app.focus.focused.clone() else {
        return;
    };
    if !(focused.starts_with("job:") || focused.starts_with("downloads:")) {
        return;
    }
    let items = layout(app);
    if items.iter().any(|(k, ..)| *k == focused) {
        return;
    }
    // Cancelling a download hands focus to the first control there is.
    let row = parse_key(&focused).filter(|(_, action)| *action != "cancel");
    let mut own = items
        .iter()
        .filter(|(key, _)| parse_key(key).map(|(id, _)| id) == row.map(|(id, _)| id))
        .peekable();
    let next = if row.is_some() && own.peek().is_some() {
        own.find(|(key, _)| harmless(key))
    } else {
        items.iter().find(|(key, _)| harmless(key))
    };
    focus_on(app, next.map(|(key, _)| key.clone()));
}

/// A control the app may focus by itself. Clear, a row's bin and Cancel wait for the person: the
/// next press may have been meant for what stood there before.
fn harmless(key: &str) -> bool {
    key != CLEAR && !matches!(parse_key(key), Some((_, "clear" | "cancel")))
}

/// Focus on `key`, or on the tab when the page has nothing to offer.
fn focus_on(app: &mut App, key: Option<String>) {
    app.focus
        .focus(key.unwrap_or_else(|| Section::Downloads.focus_key()));
}

fn first_control(app: &App) -> Option<String> {
    let mut keys = layout(app).into_iter().map(|(key, _)| key);
    keys.find(|key| harmless(key))
}

/// After a reply: the tab's count, the Library's downloading games and the page's focus.
fn changed(app: &mut App) {
    app.downloads_active = app.downloads.active();
    let jobs = app.downloads.jobs();
    let downloading = downloads::downloading_games(&jobs, &app.library.games, &store_id(app));
    app.library.downloading.set(downloading);
    recomp_changes::close_answered(app);
    settle(app);
}

fn finished(app: &mut App, host: &str) -> Task<Message> {
    use crate::state::banners::{About, Severity};
    let jobs = app.downloads.jobs();
    let fresh = app.downloads.finishes.observe(host, &jobs);
    if fresh.is_empty() {
        return Task::none();
    }
    let mut stores = std::collections::HashSet::new();
    for job in fresh {
        // The library still has the game installed until its next read.
        if job.kind == "uninstall"
            && job.state == "completed"
            && let Some(key) = game_of(app, &job).map(Game::key)
        {
            let copies = app.library.games.iter_mut();
            copies
                .filter(|game| game.key() == key)
                .for_each(|game| game.raw["installed"] = false.into());
        }
        if let Some((message, warning)) = downloads::finishes::notice(app.language, &job) {
            let severity = if warning {
                Severity::Warning
            } else {
                Severity::Info
            };
            let game = game_of(app, &job).map(Game::key).or(job.game_id.clone());
            app.notify(&message, severity, None);
            // The newest entry is this one.
            let entry = app.banners.items.first().map(|t| t.id.clone());
            if let (Some(game), Some(entry)) = (game, entry) {
                app.banners.about(&entry, About::Game(game));
            }
        }
        if host == "local"
            && app
                .game
                .stores
                .iter()
                .any(|s| s["identity"]["id"] == job.store)
        {
            stores.insert(job.store);
        }
    }
    if stores.is_empty() {
        return crate::views::library::read_hosts(app, false);
    }
    Task::perform(
        async move {
            for store in stores {
                for op in ["store.account", "store.library"] {
                    if bridge::call(op, serde_json::json!({"store":store}))
                        .await
                        .is_err()
                    {
                        mygs_library::log::line("native", "Store reload after job failed");
                    }
                }
            }
        },
        |()| Message::Downloads(Msg::Refreshed),
    )
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Refreshed => crate::views::library::read_hosts(app, false),
        Msg::Runtime(key, result) => {
            app.downloads.polling_runtime = false;
            if let Some((game, ready)) = &mut app.downloads.runtime
                && game == &key
                && let Ok(reply) = result
            {
                *ready = reply["state"] == "ready";
            }
            Task::none()
        }
        Msg::Drag(id) => {
            app.downloads.begin_drag(id.clone());
            if app.downloads.drag.is_some() {
                app.focus.focus(format!("drag:{id}"))
            }
            Task::none()
        }
        Msg::PointerY(y) => {
            app.downloads.reorder_motion.pointer(y);
            Task::none()
        }
        Msg::MotionFrame(at) => {
            app.downloads.reorder_motion.frame(at);
            if app.downloads.reorder_motion.moving() {
                ui::motion::frame_log::frame("queue reorder", at, app.motion_input);
            }
            Task::none()
        }
        Msg::Over(id) => preview_over(
            app,
            &id,
            app.motion_input.unwrap_or_else(std::time::Instant::now),
        ),
        Msg::Drop(cancel) => {
            let at = (!app.reduced_motion())
                .then(|| app.motion_input.unwrap_or_else(std::time::Instant::now));
            run(app.downloads.drop_drag_at(cancel, at))
        }
        Msg::Reply(then, result) => {
            let first =
                !app.downloads.loaded && matches!(&then,downloads::Then::Listed(id) if id=="local");
            let hosts = hosts(app);
            let read = match &then {
                downloads::Then::Listed(host) if result.is_ok() => Some(host.clone()),
                _ => None,
            };
            let ended = ext_sources::ended(app);
            let more = app.downloads.reply(then, result, &hosts);
            let reread = ext_sources::reread(app, &ended);
            let refresh = read.map_or_else(Task::none, |host| finished(app, &host));
            changed(app);
            if first
                && on_page(app)
                && app.route.modal.is_empty()
                && app.focused_section() == Some(Section::Downloads)
            {
                let first = first_control(app);
                focus_on(app, first);
            }
            Task::batch([run(more), sync(app), refresh, reread])
        }
        Msg::Press(key) => {
            app.focus.focus(key.clone());
            confirm(app, &key).unwrap_or_else(Task::none)
        }
        // The open page waits while an action runs or the question is up.
        Msg::Poll
            if on_page(app)
                && (app.downloads.drag.is_some()
                    || app.downloads.acting > 0
                    || app.downloads.clearing.is_some()) =>
        {
            Task::none()
        }
        Msg::Poll => {
            let jobs = read(app);
            if let Some((game, false)) = app.downloads.runtime.clone()
                && !app.downloads.polling_runtime
            {
                app.downloads.polling_runtime = true;
                return Task::batch([
                    jobs,
                    Task::perform(
                        bridge::call("steam.runtime.status", serde_json::json!({})),
                        move |r| Message::Downloads(Msg::Runtime(game.clone(), r)),
                    ),
                ]);
            }
            jobs
        }
    }
}

/// Follows the route: opening the page reads the lists at once; the Clear question opens
/// over it while rows wait for the owner and closes when they are cleared or Back is pressed.
fn preview_over(app: &mut App, id: &str, at: std::time::Instant) -> Task<Message> {
    let reduced = app.reduced_motion();
    app.downloads.drag_over_at(id, at, reduced);
    if app.downloads.drag.is_some()
        && app
            .focus
            .focused
            .as_deref()
            .is_some_and(|k| k.starts_with("drag:"))
    {
        app.focus.focused = None;
    }
    Task::none()
}

pub fn sync(app: &mut App) -> Task<Message> {
    let mut task = Task::none();
    if let Some(setup) = app.game.runtime_setup.take() {
        app.downloads.runtime = Some(setup);
        app.go(Section::Downloads);
    }
    let open = on_page(app);
    if open || app.downloads_open {
        let focused = app.focus.focused.as_deref().and_then(parse_key);
        let removes = open && matches!(focused, Some((_, "clear")));
        app.help = if removes {
            crate::i18n::t(app.language, "downloads.removeFromList")
        } else {
            String::new()
        };
    }
    if open && !app.downloads_open {
        task = read(app);
        if app.downloads.loaded && app.route.modal.is_empty() {
            let last = app.downloads.last_control.clone();
            let still = |key: &String| layout(app).iter().any(|(k, _)| k == key);
            let last = last.filter(|key| harmless(key) && still(key));
            let key = last.or_else(|| first_control(app));
            focus_on(app, key);
        }
    }
    if open
        && app.route.modal.is_empty()
        && let Some(key) = app.focus.focused.as_ref().filter(|k| k.starts_with("job:"))
    {
        app.downloads.last_control = Some(key.clone())
    }
    if !open || !app.route.modal.is_empty() {
        app.downloads.drag = None;
    }
    app.downloads_open = open;
    let ours = app.route.modal == ASK_CLEAR;
    let asking = app.downloads.clearing.is_some();
    if asking && !ours && app.downloads_asked {
        // Back closed the question; one whose files are being deleted comes back.
        app.downloads.close_clear();
        app.downloads_asked = false;
    }
    let asking = app.downloads.clearing.is_some();
    if asking && !ours && app.route.modal.is_empty() {
        let focused = app.focus.focused.clone();
        app.route.open_modal(ASK_CLEAR, focused);
        app.focus.focus(KEEP);
        app.downloads_asked = true;
    } else if !asking && ours {
        app.route.modal.clear();
        app.downloads_asked = false;
        if let Some(key) = app.route.focus_before.take() {
            app.focus.focus(key);
        }
        settle(app);
    }
    task
}

fn interval(app: &App) -> Duration {
    if !on_page(app) {
        BACKGROUND_POLL
    } else if app.downloads.jobs().iter().any(|j| j.state == "running") {
        tokens::MOTION_GLIDE
    } else {
        POLL
    }
}

pub fn subscription(app: &App) -> Subscription<Message> {
    let every = interval(app);
    let poll = iced::time::every(every).map(|_| Message::Downloads(Msg::Poll));
    if !on_page(app) {
        return poll;
    }
    let frames = if app.downloads.reorder_motion.moving() {
        iced::window::frames().map(|at| Message::Downloads(Msg::MotionFrame(at)))
    } else {
        Subscription::none()
    };
    Subscription::batch([
        poll,
        frames,
        iced::event::listen_with(|event, _, _| {
            use iced::{Event, keyboard, mouse, window};
            if let Event::Mouse(mouse::Event::CursorMoved { position }) = event {
                return Some(Message::Downloads(Msg::PointerY(position.y)));
            }
            let cancel = match event {
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => false,
                Event::Window(window::Event::Unfocused)
                | Event::Keyboard(keyboard::Event::KeyPressed {
                    key: keyboard::Key::Named(keyboard::key::Named::Escape),
                    ..
                }) => true,
                _ => return None,
            };
            Some(Message::Downloads(Msg::Drop(cancel)))
        }),
    ])
}

fn lit(app: &App, key: &str) -> bool {
    crate::views::library::lit(app, key)
}

fn press(key: &str) -> Message {
    Message::Downloads(Msg::Press(key.to_owned()))
}

fn job_view(app: &App, job: Job, now: f64, palette: Palette) -> Element<'_, Message> {
    let busy = app.downloads.acting > 0;
    let buttons = row_buttons(&job)
        .into_iter()
        .map(|(action, label, icon, width)| {
            let key = button_key(&job, action);
            let label = if action == "review" {
                crate::i18n::t(app.language, "recomp.review")
            } else {
                label.into()
            };
            let button = ui::button::sized(
                label,
                Some(icon),
                Look::Secondary,
                lit(app, &key),
                palette,
                (!busy).then(|| press(&key)),
                Some(width),
            );
            hot(button, &key)
        })
        .collect();
    job_row::job_row(row_of(app, job, now), buttons, palette)
}

fn row_of(app: &App, job: Job, now: f64) -> JobRowView<'_> {
    let game = game_of(app, &job);
    JobRowView {
        art: game.and_then(|g| app.covers.art.get(&g.key())),
        game_title: game.map(|g| g.title.clone()),
        job: downloads::worded(job, app.language),
        now,
        language: app.language,
        width: ui::page::width(app.window_size.width),
    }
}

pub fn view(app: &App) -> Element<'_, Message> {
    let palette = tokens::DARK;
    let d = &app.downloads;
    let now = now_secs();
    let status = if d.loaded && d.error.is_none() {
        downloads::status_line(&d.summary())
    } else {
        String::new()
    };
    let status = text(status).size(tokens::TYPE_12).color(palette.muted);
    let title = app.route.section.title(app.language);
    let mut parts: Vec<Element<'_, Message>> = vec![];
    parts.extend(app_update::card_view(
        app,
        PREFIX,
        |key| lit(app, key),
        press,
        palette,
    ));
    if let Some(error) = &d.error {
        let again = hot(
            ui::button::sized(
                crate::i18n::t(app.language, "common.retry"),
                Some("rotate-cw"),
                Look::Secondary,
                lit(app, READ_AGAIN),
                palette,
                Some(press(READ_AGAIN)),
                Some(tokens::JOB_BUTTON_WIDTH),
            ),
            READ_AGAIN,
        );
        let words = tr_with("Downloads unavailable: {error}", &[("error", &error)]);
        parts.push(ui::empty::error_line(words, Some(again)));
    }
    if let Some(error) = &d.action_error {
        parts.push(ui::empty::error_line(error.clone(), None));
    }
    if !d.loaded {
        let width = ui::page::width(app.window_size.width);
        let row = || ui::empty::skeleton(width, tokens::JOB_ROW_HEIGHT, palette);
        parts.push(column![row(), row()].spacing(tokens::SPACE_2).into());
    }
    if let Some(game) = retry_game(app) {
        parts.push(
            container(hot(
                ui::button::action(
                    tr_with("Retry {game}", &[("game", &game.title)]),
                    None,
                    Look::Primary,
                    lit(app, RETRY),
                    palette,
                    (!app.game.busy).then(|| press(RETRY)),
                ),
                RETRY,
            ))
            .align_right(Length::Fill)
            .padding(iced::Padding::ZERO.bottom(tokens::SPACE_6))
            .into(),
        );
    }
    if empty(app) {
        parts.push(ui::empty::card(
            "download",
            tr("No downloads").into(),
            Some((OPEN_LIBRARY, tr("Open Library").into(), press(OPEN_LIBRARY))),
            lit(app, OPEN_LIBRARY),
            palette,
            empty_height(app),
        ));
    }
    let busy = d.acting > 0;
    for part in sections(app) {
        let Group {
            title,
            jobs,
            clear,
            queued,
        } = part;
        let actions = clear.then(|| {
            hot(
                ui::button::sized(
                    tr("Clear").into(),
                    None,
                    Look::Secondary,
                    lit(app, CLEAR),
                    palette,
                    (!busy).then(|| press(CLEAR)),
                    Some(tokens::JOB_BUTTON_WIDTH),
                ),
                CLEAR,
            )
        });
        let drag = queued && jobs.iter().filter(|j| j.host_id.is_none()).count() > 1;
        let total = jobs.len();
        let rows = jobs
            .into_iter()
            .enumerate()
            .map(|(index, job)| {
                if !drag || job.host_id.is_some() {
                    return job_view(app, job, now, palette);
                }
                let id = job.id.clone();
                let mut colors = palette;
                let held = d.drag.as_ref().filter(|drag| drag.id == id);
                let pointer_shift = held.and_then(|_| d.reorder_motion.held_offset(index, total));
                let active = held.is_some_and(|drag| drag.moved)
                    || pointer_shift.is_some_and(|shift| shift.abs() > f32::EPSILON);
                if active {
                    colors.surface = palette.accent_soft;
                    colors.line = palette.accent;
                }
                let row = job_view(app, job, now, colors);
                let area = mouse_area(row).interaction(if active {
                    iced::mouse::Interaction::Grabbing
                } else {
                    iced::mouse::Interaction::Grab
                });
                let translation = if active {
                    pointer_shift.unwrap_or(0.)
                } else {
                    d.reorder_motion.shift(&id)
                };
                // Keep hit targets at their preview slots. Apply the
                // translation to paint only so a moving sibling cannot
                // trigger a second reorder by travelling under the pointer.
                let area = if d.drag.is_some() {
                    area.on_enter(Message::Downloads(Msg::Over(id)))
                } else {
                    area.on_press(Message::Downloads(Msg::Drag(id)))
                };
                ui::motion::layer(area, ui::motion::Effect::ReorderY(translation))
            })
            .fold(column![].spacing(tokens::SPACE_2), |c, r| c.push(r));
        parts.push(
            column![
                container(ui::page::section_header(
                    title,
                    Some(total),
                    actions,
                    palette
                ))
                .center_y(tokens::BUTTON_HEIGHT),
                rows
            ]
            .spacing(tokens::SPACE_3)
            .into(),
        );
    }
    let page = ui::page::body(
        ui::page::header(title, status.into()),
        parts,
        tokens::SPACE_8,
        app.window_size.width,
    );
    let controls = layout(app);
    let controls = controls.iter().map(|(key, rect)| (key.as_str(), *rect));
    // The mouse scrolls for itself.
    let shown = app.input.mode.shows_focus();
    let focused = app.focus.focused.as_deref().filter(|_| shown);
    let kept = ui::page::kept(controls, focused, app.window_size);
    let page = ui::scroll::barred(scrollable(page).height(Length::Fill));
    ui::motion::follow(page, kept, shown)
}

/// "Delete downloaded files?" while Clear waits for the owner.
pub(crate) fn sheet(app: &App) -> Option<Sheet> {
    if app.route.modal != ASK_CLEAR {
        return None;
    }
    let (jobs, bytes) = app.downloads.at_stake();
    let mut what = match jobs.as_slice() {
        [job] => job_row::title(&row_of(app, (*job).clone(), 0.)).0,
        jobs => crate::i18n::t_count(app.language, "downloads.count", jobs.len() as u64),
    };
    if bytes > 0. {
        what += &format!(" · {}", downloads::format_bytes(bytes));
    }
    let delete = choice(DELETE, tr("Delete files"));
    Some(Sheet {
        title: tr("Delete downloaded files?").into(),
        body: vec![Part::Line(what)],
        answers: answers(choice(KEEP, tr("Back")), Some(delete), None),
        hold: if app.downloads.acting > 0 {
            Hold::Runs
        } else {
            Hold::Free
        },
        ..Default::default()
    })
}

#[cfg(test)]
#[path = "downloads_tests.rs"]
mod tests;
