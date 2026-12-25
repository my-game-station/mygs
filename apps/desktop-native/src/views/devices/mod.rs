//! The Devices section: this device's card with its gauges, the group and its members (or
//! Nearby while alone), a device's page (Details, Wake, Browse games, Remove from group), the
//! join dialogs and the controllers. The group's logic is `state/group.rs` and
//! `state/devices.rs`; this module runs their calls through the bridge, lays out the focus
//! items and draws.
mod arrival;
use crate::i18n::{Language, tr};
pub(crate) use arrival::invitation_banner;
mod controllers;
pub(crate) use controllers::{invitation_reply, screen::receiver};
mod dialog;
mod geometry;
mod info;
mod join;
mod page;
mod stream;
use crate::app::{App, Message, Section};
use crate::bridge;
use crate::components::device;
use crate::focus::{GroupInfo, Item, Layout, Rect};
use crate::input::InputMode;
use crate::state::banners::Action;
use crate::state::devices::{self, ActionId, Device, Kind, State};
use crate::state::group as group_state;
use crate::state::group::{Group, GroupOp};
use crate::state::wake::Wake;
use crate::tokens::{self, Palette};
use crate::ui::row::{End, Row, group};
use crate::ui::{self, button::Look};
use crate::views::hot;
use dialog::Dialog;
use iced::widget::{Space, container, mouse_area, operation, row, scrollable, text};
use iced::{Border, Element, Length, Subscription, Task};
use page::*;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// How often the open page reads this host's status and load.
const POLL: Duration = Duration::from_secs(5);
const BACK: &str = "devinfo:back";
const WAKE: &str = "devinfo:wake";
const BROWSE: &str = "devinfo:browse";
const REMOVE_ASK: &str = "devinfo:remove";
/// Takes a seat in the game that runs on the device, or leaves it.
const JOIN: &str = "devinfo:join";

fn lit(app: &App, key: &str) -> bool {
    crate::views::library::lit(app, key)
}

/// The page's own state besides the view models.
#[derive(Debug, Default)]
pub struct DevicesPage {
    invitation_banner: Option<String>,
    /// `group.status` and `group.nearby`.
    pub group: Group,
    /// This host's `status` and `metrics`.
    status: Value,
    metrics: Value,
    pub wake: Wake,
    stream: stream::Stream,
    controllers: controllers::Controllers,
    dialog: Option<Dialog>,
    /// The device whose menu is open.
    menu: Option<dialog::Offers>,
    /// The device page's device key, when open.
    detail: Option<String>,
    /// Nearby is being read.
    searching: bool,
    /// Requests closed with B: they wait for another member or their end.
    dismissed: HashSet<String>,
    /// The request whose Open was pressed, until its numbers show.
    wanted: Option<String>,
    /// The join notifications the last status read knew of.
    joins: Vec<String>,
    /// A host event asks for a status read.
    event: bool,
    /// The open page had nothing to focus yet, and the person has not moved since.
    waits: bool,
    scroll_y: f32,
    scroll_route: Option<String>,
    /// The page that was open at the last sync (opening one reads).
    open: bool,
}

#[derive(Clone, Debug)]
pub enum Msg {
    /// `group.status`.
    Status(Result<Value, Value>),
    /// `group.nearby`.
    Nearby(Result<Value, Value>),
    /// A group operation's reply.
    Done(GroupOp, Result<Value, Value>),
    /// This host's `status` and `metrics`.
    Host(Result<Value, Value>),
    Metrics(Result<Value, Value>),
    /// `session.close` or `host.preparation.recover`.
    Answered(Result<Value, Value>),
    /// A click on a control by its focus key.
    Press(String),
    /// A hover action icon on a card: the device key.
    Menu(String),
    /// The dialog's text field.
    Input(String),
    /// Enter in the new group's name: only the focus moves on.
    Named,
    Woke(String, Result<Value, Value>),
    Poll,
    /// The countdowns' second.
    Tick,
    Scrolled(f32),
    Controller(controllers::Event),
    StreamStep(String, i64),
    Stream(u64, stream::Op, Result<Value, Value>),
}

impl DevicesPage {
    /// What a request's toast and card say.
    pub(crate) fn join_words(&self, request: &str, language: Language) -> Option<String> {
        let request = self.group.incoming(request)?;
        let vars = [("device", &*request.name)];
        Some(match &request.group {
            Some(_) => self.group.incoming_title(language, request),
            None => crate::i18n::t_with(language, "join.wants", &vars),
        })
    }
}

/// The Devices page (list or a device's page) is the screen.
pub fn on_page(app: &App) -> bool {
    app.route.section == Section::Devices && app.route.selected.is_none()
}

/// The focus keys this page answers.
pub fn owns(key: &str) -> bool {
    key.starts_with("pad:")
        || key.starts_with("device:")
        || key.starts_with("devices:")
        || key.starts_with("devinfo:")
        || key.starts_with("join:")
}

fn card_key(device: &Device) -> String {
    format!("device:{}", device.key)
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

/// Every device as the page shows it.
fn list(app: &App) -> Vec<Device> {
    devices::device_list(&devices::ListInput {
        local_available: app.library.local_available,
        local_name: &app.library.local_name,
        group: &app.devices.group,
        game_counts: devices::host_game_counts(&app.library.games, app.library.filters.extras),
        session: controllers::now::title(app),
    })
}

/// The open device page's device.
fn opened(app: &App, all: &[Device]) -> Option<Device> {
    // The router's detail decides at once (Back clears it before the page catches up).
    app.route.device_detail.as_ref()?;
    let key = app.devices.detail.as_deref()?;
    all.iter().find(|d| d.key == key).cloned()
}

fn call(op: &'static str, payload: Value, then: fn(Result<Value, Value>) -> Msg) -> Task<Message> {
    Task::perform(bridge::call(op, payload), move |r| {
        Message::Devices(then(r))
    })
}

/// `group.status`: when the page opens, after each op and on host events; never on a timer.
fn read_group(app: &App) -> Task<Message> {
    if !app.library.local_available {
        return Task::none();
    }
    call("group.status", json!({}), Msg::Status)
}

fn read_host(app: &App) -> Task<Message> {
    if !app.library.local_available {
        return Task::none();
    }
    Task::batch([
        call("status", json!({"hostId": "local"}), Msg::Host),
        call("metrics", json!({"hostId": "local"}), Msg::Metrics),
    ])
}

fn search(app: &mut App) -> Task<Message> {
    if app.devices.searching || !app.library.local_available {
        return Task::none();
    }
    app.devices.searching = true;
    call("group.nearby", json!({}), Msg::Nearby)
}

/// Run a group op; its reply reads the group again.
fn run(op: GroupOp) -> Task<Message> {
    let (name, payload) = group_state::request(&op);
    Task::perform(bridge::call(name, payload), move |r| {
        Message::Devices(Msg::Done(op.clone(), r))
    })
}

pub use geometry::items;
use geometry::*;

/// A dialog has the pad to itself.
/// What its window shows.
pub(crate) fn window(app: &App) -> Option<crate::views::window::Sheet> {
    Some(app.devices.dialog.as_ref()?.sheet(app))
}

/// Where a device's page opens: on its main action if the first screenful shows it, else on the
/// first control there, so that the page stands at its top. None of them ends or removes
/// anything; a page with nothing else leaves focus on the tab.
fn initial_focus(app: &mut App) {
    let seated = opened(app, &list(app)).is_some_and(|d| controllers::seated(app, &d));
    let risks = |key: &str| {
        [BACK, REMOVE_ASK, controllers::now::CLOSE].contains(&key)
            || key.starts_with("devinfo:free:")
            || seated && key == JOIN
    };
    let mut controls = layout(app);
    controls.retain(|(key, ..)| !risks(key));
    let end = app.window_size.height - tokens::FOOTER_HEIGHT;
    let seen = |rect: &Rect| rect.top + rect.height <= end;
    let mut main = [JOIN, WAKE, BROWSE].into_iter();
    let main = main.find_map(|main| controls.iter().find(|(key, ..)| key == main));
    let pick = main
        .filter(|(_, rect, _)| seen(rect))
        .or_else(|| controls.iter().find(|(_, rect, _)| seen(rect)))
        .or(main)
        .or(controls.first())
        .map(|(key, ..)| key.clone());
    app.devices.waits = pick.is_none();
    app.focus
        .focus(pick.unwrap_or_else(|| Section::Devices.focus_key()));
}

fn open_info(app: &mut App, device: &Device) {
    app.devices.detail = Some(device.key.clone());
    app.route.device_detail = Some(card_key(device));
    if let Some(id) = &device.wake_profile {
        app.devices.wake.forget_failure(id);
    }
    initial_focus(app);
}

fn browse(app: &mut App, host_id: &str) {
    app.route.device_detail = None;
    app.devices.detail = None;
    app.library.filters.host = host_id.to_owned();
    app.go(Section::Library);
}

fn wake(app: &mut App, id: &str) -> Task<Message> {
    let Some((op, payload)) = app.devices.wake.begin(id) else {
        return Task::none();
    };
    let id = id.to_owned();
    Task::perform(bridge::call(op, payload), move |result| {
        Message::Devices(Msg::Woke(id.clone(), result))
    })
}

fn act(app: &mut App, device: &Device, action: ActionId) -> Task<Message> {
    match action {
        ActionId::Wake => match device.wake_profile.clone() {
            Some(id) => wake(app, &id),
            None => Task::none(),
        },
        ActionId::Browse => {
            let host = if device.kind == Kind::Local {
                "local".to_owned()
            } else {
                device.id.clone()
            };
            browse(app, &host);
            Task::none()
        }
        ActionId::Rename => dialog::open(app, Dialog::rename_device(app)),
        ActionId::Remove => dialog::open(app, Dialog::remove(device)),
    }
}

/// A or Enter, or a click, on one of the page's controls.
pub fn confirm(app: &mut App, key: &str) -> Option<Task<Message>> {
    if let Some(task) = dialog::confirm(app, key) {
        return Some(task);
    }
    if app.route.modal.is_empty()
        && let Some(task) = controllers::confirm(app, key)
    {
        return Some(task);
    }
    if app.route.modal.is_empty()
        && let Some(task) = app.devices.stream.confirm(key)
    {
        return Some(task);
    }
    let all = list(app);
    let open = opened(app, &all);
    Some(match key {
        MORE => {
            dialog::group_menu(app);
            Task::none()
        }
        RENAME_DEVICE => dialog::open(app, Dialog::rename_device(app)),
        ADD => {
            let task = search(app);
            Task::batch([task, dialog::open(app, Dialog::nearby())])
        }
        RENAME_GROUP => dialog::open(app, Dialog::rename_group(app)),
        LEAVE => dialog::open(app, Dialog::leave()),
        controllers::now::CLOSE if !controllers::now::title(app).is_empty() => {
            let close = crate::state::dialogs::Dialog::CloseSession("local".into());
            crate::views::dialogs::app::open(app, close);
            Task::none()
        }
        RECOVER => dialog::open(app, Dialog::recover()),
        BACK => {
            app.devices.detail = None;
            if let Some(card) = app.route.device_detail.take() {
                app.focus.focus(card);
            }
            Task::none()
        }
        "devinfo:hosting" => crate::views::settings::open_at(app, "Hosting"),
        WAKE | BROWSE | REMOVE_ASK => {
            let device = open?;
            let action = match key {
                WAKE => ActionId::Wake,
                BROWSE => ActionId::Browse,
                _ => ActionId::Remove,
            };
            act(app, &device, action)
        }
        _ if key.starts_with(NEAR) => nearby_pressed(app, key)?,
        _ => {
            let device = all.iter().find(|d| card_key(d) == key)?.clone();
            let task = app.devices.stream.start(&device);
            open_info(app, &device);
            task
        }
    })
}

/// A Nearby row's button, on the page or in Add device: ask while alone, invite as a member.
fn nearby_pressed(app: &mut App, key: &str) -> Option<Task<Message>> {
    let id = key.strip_prefix(NEAR)?;
    let g = &app.devices.group;
    let row = g.nearby_rows().into_iter().find(|row| row.id() == id)?;
    let op = g.nearby_op(row);
    dialog::close(app);
    Some(run(op))
}

/// After a read: focus stays on the page when its control went.
fn settle(app: &mut App) {
    if !on_page(app) || !app.route.modal.is_empty() {
        return;
    }
    let Some(focused) = app.focus.focused.clone().filter(|k| owns(k)) else {
        return;
    };
    let items = layout(app);
    if !items.iter().any(|(k, ..)| *k == focused) {
        if app.route.device_detail.is_some() {
            return initial_focus(app);
        }
        let first = items.into_iter().next().map(|(key, ..)| key);
        app.focus
            .focus(first.unwrap_or_else(|| app.route.section.focus_key()));
    }
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let language = app.language;
    match msg {
        Msg::Status(Ok(reply)) => {
            let was_member = app.devices.group.group.is_some();
            if let Err(error) = app.devices.group.read(&reply) {
                mygs_library::log::line("native", &format!("group status unreadable: {error}"));
                return Task::none();
            }
            after_read(app);
            if was_member != app.devices.group.group.is_some() {
                // The members are the library's hosts.
                return Task::done(Message::Chrome(crate::shell::chrome::Chrome::Refresh));
            }
            Task::none()
        }
        Msg::Status(Err(_)) => Task::none(),
        Msg::Nearby(result) => {
            app.devices.searching = false;
            if let Ok(reply) = result {
                app.devices.group.nearby = group_state::nearby(&reply);
            }
            after_read(app);
            Task::none()
        }
        Msg::Done(op, result) => {
            if let Some(words) = group_state::reply_refusal(language, Some(&op), &result) {
                if !dialog::refused(app, &words) {
                    let until = std::time::Instant::now() + Duration::from_secs(4);
                    app.connection = Some((words, false, until));
                }
            } else if matches!(op, GroupOp::Remove(_)) {
                app.devices.detail = None;
                app.route.device_detail = None;
                dialog::close(app);
            } else if !matches!(op, GroupOp::Ask(_) | GroupOp::Invite(_)) {
                dialog::close(app);
            }
            read_group(app)
        }
        Msg::Host(result) => {
            app.devices.status = result.unwrap_or_else(|_| json!({}));
            Task::none()
        }
        Msg::Metrics(result) => {
            app.devices.metrics = result.unwrap_or_else(|_| json!({}));
            Task::none()
        }
        Msg::Answered(result) => {
            match group_state::reply_refusal(language, None, &result) {
                Some(words) if dialog::refused(app, &words) => {}
                _ => dialog::close(app),
            }
            read_host(app)
        }
        Msg::Press(key) => {
            if let Some(origin) = app
                .devices
                .stream
                .origin()
                .filter(|_| key.starts_with("devinfo:option:") || key == "devinfo:choice-back")
            {
                app.focus.focus(origin)
            } else {
                app.focus.focus(key.clone())
            }
            confirm(app, &key).unwrap_or_else(Task::none)
        }
        Msg::Input(value) => {
            dialog::input(app, value);
            Task::none()
        }
        Msg::Named => {
            let dialog = app.devices.dialog.as_ref();
            if !dialog.is_some_and(|d| d.enabled(join::CONTINUE)) {
                return Task::none();
            }
            app.focus.focus(join::CONTINUE);
            operation::focus("none")
        }
        Msg::StreamStep(key, delta) => {
            app.focus.focus(key.clone());
            app.devices
                .stream
                .adjust(&key, delta)
                .unwrap_or_else(Task::none)
        }
        Msg::Stream(id, op, r) => {
            app.devices.stream.reply(id, op, r);
            // The settings came to a page that had nothing to focus.
            if matches!(op, stream::Op::Get)
                && app.devices.waits
                && app.focused_section() == Some(Section::Devices)
                && app.devices.detail.is_some()
            {
                initial_focus(app);
            }
            Task::none()
        }
        Msg::Controller(event) => controllers::update(app, event),
        Msg::Scrolled(y) => {
            app.devices.scroll_y = y;
            Task::none()
        }
        Msg::Menu(key) => dialog::menu(app, &key),
        Msg::Woke(id, result) => {
            if app.devices.wake.answered(&id, result) {
                read_group(app)
            } else {
                Task::none()
            }
        }
        Msg::Poll if !on_page(app) => Task::none(),
        Msg::Poll => Task::batch([read_host(app), controllers::poll(app)]),
        Msg::Tick => {
            app.devices.group.tick(Duration::from_secs(1));
            join::follow(app);
            Task::none()
        }
    }
}

/// After a status or Nearby read: the join dialogs follow the group, focus stays on the page.
fn after_read(app: &mut App) {
    join::follow(app);
    settle(app);
}

/// The action a notification click takes on Devices. While this device's own ask waits,
/// every notifications read is the host event that reads the group again.
pub(crate) fn destination(app: &mut App, message: &Message) -> Option<Action> {
    if let Message::Notifications(crate::views::notifications::Msg::Reply(
        crate::state::notices::Then::Listed,
        Ok(_),
    )) = message
    {
        app.devices.event |= app.devices.group.outgoing.is_some();
    }
    let key = match message {
        Message::BannerOpen(id) | Message::BannerAct(id, _) => return lookup(app, id),
        Message::Notifications(crate::views::notifications::Msg::Press(key)) => key,
        Message::Navigate(_, "confirm") | Message::Pad("confirm", _) => {
            app.focus.focused.as_ref()?
        }
        _ => return None,
    };
    let (id, col) = key.strip_prefix("notif:")?.rsplit_once(':')?;
    if !matches!(col, "0" | "1") {
        return None;
    }
    lookup(app, id)
}

fn lookup(app: &App, id: &str) -> Option<Action> {
    match app
        .banners
        .items
        .iter()
        .find(|item| item.id == id)?
        .action
        .as_ref()?
    {
        a @ Action::JoinControllers { .. } => Some(a.clone()),
        _ => None,
    }
}

/// A notification's action once Devices is open: join with a controller.
pub(crate) fn review(app: &mut App, action: Option<Action>) -> Task<Message> {
    if !on_page(app) || !app.route.modal.is_empty() {
        return Task::none();
    }
    match action {
        Some(Action::JoinControllers { host_id, .. }) => {
            app.devices.controllers.invitation(host_id);
            Task::none()
        }
        _ => Task::none(),
    }
}

/// The numbers of a request to join, over whatever page shows (B closed them before, or its
/// toast's Open); at once when the group is known, else after this read.
pub(crate) fn open_join(app: &mut App, request: String) -> Task<Message> {
    app.devices.dismissed.remove(&request);
    app.devices.wanted = Some(request);
    join::follow(app);
    read_group(app)
}

/// The join notifications on show; a new one reads the group.
fn join_notifications(app: &App) -> Vec<String> {
    app.banners
        .items
        .iter()
        .filter_map(|item| match &item.action {
            Some(Action::GroupJoin(request)) => Some(request.clone()),
            _ => None,
        })
        .collect()
}

/// Follows the route: opening the page reads at once; leaving closes the device page.
pub fn sync(app: &mut App) -> Task<Message> {
    let mut task = Task::none();
    let open = on_page(app);
    let left = app.devices.open && !open;
    let joins = join_notifications(app);
    if joins != app.devices.joins || std::mem::take(&mut app.devices.event) {
        app.devices.joins = joins;
        task = read_group(app);
    }
    if open || left {
        app.help = match app
            .focus
            .focused
            .as_deref()
            .filter(|_| open && app.route.modal.is_empty())
        {
            Some(k) if k.starts_with("devices:trigger:") => tr("Pull L2 and R2 to feel it"),
            Some(k) if k.starts_with("devinfo:player:") => {
                tr("Drag, or pick up and move, to change the player")
            }
            _ => "",
        }
        .into();
    }
    if app.route.device_detail != app.devices.scroll_route || left {
        app.devices.controllers.close_panel();
        app.devices
            .scroll_route
            .clone_from(&app.route.device_detail);
        app.devices.scroll_y = 0.;
    }
    if left {
        app.route.device_detail = None;
        app.devices.detail = None;
    }
    let testing = app.devices.controllers.testing();
    if testing && (left || !open || app.route.device_detail.is_none()) {
        task = Task::batch([task, controllers::close(app)]);
    }
    if open && !app.devices.open {
        if app.route.modal.is_empty() {
            // The first controller, or this device until it is known which there are.
            let first = controllers::first(app);
            app.devices.waits = first.is_none();
            app.focus
                .focus(first.unwrap_or_else(|| "device:local".into()));
        }
        task = Task::batch([
            task,
            read_group(app),
            read_host(app),
            search(app),
            controllers::poll(app),
        ]);
    }
    app.devices.open = open;
    if app.devices.controllers.testing() {
        return task;
    }
    // Back closed the device page through the router, or a removal closed it here.
    if app.route.device_detail.is_none() {
        app.devices.detail = None;
    } else if app.devices.detail.is_none() && app.route.modal.is_empty() {
        let card = app.route.device_detail.take();
        if let Some(card) = card {
            app.focus.focus(card);
        }
    }
    dialog::sync(app);
    task
}

/// The open page reads this host's load every 5 s; the countdowns tick while a request waits.
pub fn subscription(app: &App) -> Option<Subscription<Message>> {
    let mut subs = vec![];
    if on_page(app) {
        subs.push(iced::time::every(POLL).map(|_| Message::Devices(Msg::Poll)))
    }
    let g = &app.devices.group;
    if g.outgoing.is_some() || !g.incoming.is_empty() {
        subs.push(iced::time::every(Duration::from_secs(1)).map(|_| Message::Devices(Msg::Tick)))
    }
    subs.extend(controllers::subscription(app));
    Some(Subscription::batch(subs))
}

/// How much of a page shows at once.
fn pane_height(app: &App) -> f32 {
    app.window_size.height - tokens::WINDOW_CHROME_HEIGHT - tokens::FOOTER_HEIGHT
}

fn press(key: &str) -> Message {
    Message::Devices(Msg::Press(key.to_owned()))
}

fn line<'a>(words: String, ink: iced::Color) -> Element<'a, Message> {
    text(words).size(tokens::TYPE_14).color(ink).into()
}

pub fn view(app: &App) -> Element<'_, Message> {
    let palette = tokens::DARK;
    let all = list(app);
    let open = opened(app, &all);
    let drilled = open.is_some() || app.devices.controllers.testing();
    let content = match open {
        Some(device) => info::info_view(app, &device, palette),
        None => controllers::view(app, palette).unwrap_or_else(|| list_view(app, &all, palette)),
    };
    let controls = layout(app);
    let controls = controls.iter().filter(|(key, ..)| key != BACK);
    let controls = controls.map(|(key, rect, _)| (key.as_str(), *rect));
    // The mouse scrolls for itself.
    let shown = app.input.mode.shows_focus();
    let focused = app.focus.focused.as_deref().filter(|_| shown);
    let answer = focused
        .filter(|key| *key == stream::TEST)
        .and_then(|_| app.devices.stream.answer(pane_height(app)));
    let kept = answer.or_else(|| ui::page::kept(controls, focused, app.window_size));
    let page = scrollable(content)
        .on_scroll(|v| Message::Devices(Msg::Scrolled(v.absolute_offset().y)))
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::hidden(),
        ))
        .height(Length::Fill);
    let page = ui::motion::follow(page, kept, shown);
    if drilled {
        // A tree of its own, so that a page opens at its top and not where the list was.
        iced::widget::column![page].into()
    } else {
        page
    }
}

/// The box of a window's name, for the on-screen keyboard.
pub fn text_field(app: &App, key: &str) -> Option<crate::osk::Field> {
    dialog::text_field(app, key)
}

pub const MENU: &str = "device-menu";
pub fn action_menu(app: &App) -> Option<crate::state::menu::Menu> {
    app.devices
        .menu
        .as_ref()
        .map(|menu| dialog::action_menu(app, menu))
}

pub fn overlay(app: &App) -> Option<Element<'_, Message>> {
    stream::popup(app)
}

/// The pad on the page: a dialog takes it first, then the controllers and stream values.
pub fn navigate(app: &mut App, action: &str) -> Option<Task<Message>> {
    app.devices.waits = false;
    if let Some(task) = dialog::navigate(app, action) {
        return Some(task);
    }
    if let Some(task) = controllers::navigate(app, action) {
        return Some(task);
    }
    if on_page(app)
        && app.route.modal.is_empty()
        && app.route.device_detail.is_some()
        && let Some(task) = app.devices.stream.navigate(action)
    {
        return Some(task);
    }
    if on_page(app)
        && app.route.modal.is_empty()
        && app.route.device_detail.is_some()
        && let Some(by) = crate::state::navigation::direction(action).and_then(ui::steps)
        && let Some(k) = app.focus.focused.as_deref()
        && let Some(t) = app.devices.stream.adjust(k, by.into())
    {
        return Some(t);
    }
    None
}

#[cfg(test)]
mod snapshots;
#[cfg(test)]
pub(crate) mod tests;
