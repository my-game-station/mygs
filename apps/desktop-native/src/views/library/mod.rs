//! `views/library/Library.svelte`: the Library and Favorites shelf as a grid or the Shelf
//! layout (one row of covers above the focused game's details), its header and filter
//! column, and the glue between the view model (`state/library.rs`) and the bridge: host
//! reads, covers and mark changes, with the same op names as the web app.
pub mod add;
pub mod ambient;
mod artwork;
pub(crate) use artwork::{decode, preflight};
mod changes;
pub mod context;
pub mod download;
pub mod edit;
pub(crate) mod fallback;
pub mod filters;
mod gallery;
mod glide;
mod grid;
pub(crate) mod logo;
pub use glide::{ShelfMotion, frame as glide_frame};
pub mod header;
mod keep;
use crate::i18n::{tr, tr_with};
use grid::{grid, placeholders, tile_view};
mod shelf;
pub(crate) mod steps;
pub use shelf::{embedded, keep_focus, navigate, sync_route, with_panel};

use crate::app::{App, Message, Section};
use crate::bridge;
use crate::focus::{Direction, GroupInfo, Item, Layout, Rect};
use crate::input::InputMode;
use crate::state::kept::Titles;
use crate::state::library::EmptyAction;
use crate::state::marks::{Effects, MarkPut};
use crate::state::titles::{self, Mark, Title};
use crate::tokens;
use crate::ui::cover::Art;
use crate::ui::tile::{self, TileEvents, TileView, TileWords};
use crate::ui::{self, empty};
use iced::widget::operation::{self, AbsoluteOffset};
use iced::widget::{Id, Space, column, container, row, scrollable, text};
use iced::{Element, Length, Task};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// Covers asked of hosts at once; the rest wait their turn.
const COVERS_AT_ONCE: usize = 4;

pub const SEARCH_ID: &str = "library-search";
const SHELF_ID: &str = "library-shelf";

#[derive(Clone, Debug)]
pub enum Msg {
    Ambient(ambient::Event),
    Logo(String, u64, logo::Reply),
    ChangesPoll,
    Changes(Result<Value, Value>),
    ChangedLibrary(u64, Result<Value, Value>),
    Download(String),
    Edit(crate::state::add_game::Mode),
    Context(String),
    LocalRecords(Result<Value, Value>),
    StartAdd,
    Refresh(String, Result<Value, Value>),
    Add(add::Event),
    Read(String, Result<Value, Value>),
    Kept(String, Result<Value, Value>),
    /// The group's now-playing snapshot (`play::watch`).
    NowPlaying(Value),
    CoverReady(String, bool, Result<Option<artwork::Picture>, Value>),
    FlightArt(iced::advanced::image::Id, Option<Art>),
    #[cfg(any(test, feature = "frame-benchmark"))]
    Cover(String, Result<Value, Value>),
    #[cfg(test)]
    Icon(String, Result<Value, Value>),
    Query(String),
    SearchFocus,
    CloseSearch,
    SearchSubmit,
    ToggleFilters,
    /// Only favourites, or every game again.
    Favorites,
    FilterStep(&'static str, isize),
    DefaultFilter(&'static str),
    OpenFilter(&'static str),
    PickFilter(Option<usize>),
    ResetFilters,
    Empty(EmptyAction),
    Open(String),
    Mark(String, Mark),
    MarkSent(MarkPut, Result<Value, Value>),
    Saved(Result<Value, Value>),
    Scrolled(f32, f32),
    Page(i8),
    Wheel(iced::mouse::ScrollDelta),
    DetailsOffset(f32),
    /// The Shelf's main action (Play or Download) on a title.
    Main(String),
    More(String),
    Select(String),
    Settled(u64, String),
}

/// Covers by game key, and the ones asked or found missing.
#[derive(Debug, Default)]
pub struct Covers {
    pub art: HashMap<String, Art>,
    /// The grey copy of `art` for games not playable now.
    pub grey: HashMap<String, Art>,
    pub ambient: ambient::Ambient,
    pub logos: logo::Logos,
    flights: artwork::Flights,
    changes: changes::Feed,
    renew: HashSet<String>,
    loading: HashSet<String>,
    /// Games whose `art` is their icon, as they have no cover.
    icons: HashSet<String>,
    offered: HashMap<String, Art>,
    asked: HashSet<String>,
    /// Asked without an answer (its host was away): asked again with the host's next read.
    failed: HashSet<String>,
    in_flight: usize,
}

impl Covers {
    /// The last change of this host's library that was heard of, once everything was read.
    pub fn settled(&self) -> Option<u64> {
        self.changes.settled()
    }
    /// Nothing is there, or only an icon in its place.
    fn lacks(&self, key: &str) -> bool {
        !self.art.contains_key(key) || self.icons.contains(key)
    }
    /// A cover of its own, not an icon in its place.
    pub fn has_cover(&self, game: &crate::state::titles::Game) -> bool {
        let key = game.key();
        let icon = self.icons.contains(&key) || game.text("icon").is_some();
        !icon && matches!(self.art.get(&key), Some(Art::Image(_)))
    }
    /// Its art was not answered yet.
    pub fn awaits(&self, game: &crate::state::titles::Game) -> bool {
        let key = game.key();
        game.online && (self.loading.contains(&key) || !self.asked.contains(&key))
    }
}

/// The focus key of a tile.
pub fn tile_key(title: &Title) -> String {
    format!("tile:{}", title.key)
}

fn favorites(app: &App) -> bool {
    app.library.filters.favorites
}

/// The shelf as the view draws it.
pub fn shelf(app: &App) -> Titles {
    app.library.shelf(favorites(app))
}

/// The reads at start and on Refresh: each host's kept list first (no host is asked), then
/// each host's live list; `kept` only at start.
pub fn read_hosts(app: &App, kept: bool) -> Task<Message> {
    let hosts = app.library.hosts();
    let mut tasks = Vec::new();
    for host in hosts {
        if kept {
            let id = host.clone();
            tasks.push(Task::perform(
                bridge::call("library", json!({"hostId": host, "cached": true})),
                move |result| Message::Library(Msg::Kept(id.clone(), result)),
            ));
        }
        let id = host.clone();
        tasks.push(Task::perform(
            bridge::call("library", json!({"hostId": host})),
            move |result| Message::Library(Msg::Read(id.clone(), result)),
        ));
    }
    Task::batch(tasks)
}

/// The group as `group.status` just told it: reads the members that came, went or are new.
pub fn follow_members(app: &mut App) -> Task<Message> {
    let group = app.devices.group.group.as_ref();
    let members = group.map_or(&[][..], |group| &group.members);
    let due = app.library.follow_members(members);
    Task::batch(due.into_iter().map(|host| {
        // `fresh`: a search that did not find it a moment ago does not count any more.
        let ask = json!({"hostId": host, "fresh": true});
        Task::perform(bridge::call("library", ask), move |result| {
            Message::Library(Msg::Read(host.clone(), result))
        })
    }))
}

/// The bridge calls a change asks for.
pub fn run_effects(tracker: &crate::state::settings::Saves, effects: Effects) -> Task<Message> {
    let saves = effects.saves.into_iter().map(|settings| {
        Task::perform(tracker.desktop(json!({"settings": settings})), |result| {
            Message::Library(Msg::Saved(result))
        })
    });
    let puts = effects.puts.into_iter().map(|put| {
        let (operation, payload) = put.call();
        Task::perform(bridge::call(operation, payload), move |result| {
            Message::Library(Msg::MarkSent(put.clone(), result))
        })
    });
    Task::batch(saves.chain(puts))
}

/// The cause of a failed call for the log; the view shows fixed words.
fn cause(error: &Value) -> String {
    error["message"]
        .as_str()
        .or(error.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| error.to_string())
}

/// How far the open section's list is scrolled.
fn scrolled(app: &App) -> (f32, f32) {
    let key = app.route.section.focus_key();
    app.shelf_scroll.get(&key).copied().unwrap_or_default()
}

/// Asks the covers of the shelf's tiles in shelf order, a few at a time. A picture the host
/// list already carries (`icon` or `artwork` as a data URL) is used as it is.
/// A missing cover falls back to the icon, drawn whole.
fn pump_covers(app: &mut App) -> Task<Message> {
    let mut tasks = Vec::new();
    if app.covers.in_flight >= COVERS_AT_ONCE {
        return Task::none();
    }
    let visible = shelf(app);
    let (x, y) = scrolled(app);
    let (cols, width, _) = grid_metrics(app);
    let start = if app.library.shelf_view {
        (x / (shelf::width(app) + tokens::SHELF_GAP)) as usize
    } else {
        (((y - grid_header(app) - tokens::GRID_TOP) / grid::pitch(width)) as usize)
            .saturating_mul(cols)
    };
    let start = start.min(visible.len());
    let order = visible[start..]
        .iter()
        .chain(&visible[..start])
        .map(|t| t.first)
        .chain(0..app.library.games.len());
    for at in order {
        if app.covers.in_flight >= COVERS_AT_ONCE {
            break;
        }
        let game = &app.library.games[at];
        let key = game.key();
        let renew = app.covers.renew.contains(&key);
        if (app.covers.asked.contains(&key) && !renew)
            || app.covers.loading.contains(&key)
            || !game.online
        {
            continue;
        }
        app.covers.asked.insert(key.clone());
        let existing = (!renew)
            .then(|| game.text("icon").or(game.text("artwork")))
            .flatten()
            .map(str::to_owned);
        app.covers.renew.remove(&key);
        app.covers.loading.insert(key.clone());
        app.covers.in_flight += 1;
        let payload = json!({
            "hostId": game.host_id,
            "method": "GET",
            "path": format!("/mygs/v1/art/{}/cover", game.id),
            "cache": if renew { "revalidate" } else { "first" },
        });
        tasks.push(artwork::cover(key, payload, false, existing, renew));
    }
    Task::batch(tasks)
}

/// After the games changed: focus stays on its title, or goes to the first tile when its
/// title left while a tile had focus (`settleFocus`); covers are asked.
fn settle(app: &mut App) -> Task<Message> {
    let shelf = shelf(app);
    if shelf.is_empty() {
        app.library.focused = None;
        if app.panel.is_none() {
            app.library.detail = None;
            app.library.live_detail = None;
        }
    }
    if let Some(at) = app.library.focused_in(&shelf) {
        let key = tile_key(&shelf[at]);
        app.library.focused = Some(shelf[at].key.clone());
        if app.library.shelf_view
            && app.panel.is_none()
            && !shelf.iter().any(|t| {
                t.variants
                    .iter()
                    .any(|&i| Some(app.library.games[i].key()) == app.library.detail)
            })
        {
            app.library.detail = Some(app.library.games[shelf[at].first].key());
            if app
                .focus
                .focused
                .as_deref()
                .is_some_and(|k| k.starts_with("shelf-"))
            {
                app.focus.focus(key.clone())
            }
        }
        let on_tile = app
            .focus
            .focused
            .as_deref()
            .is_some_and(|k| k.starts_with("tile:"));
        if on_tile && app.focus.focused.as_deref() != Some(key.as_str()) {
            let still = shelf
                .iter()
                .any(|t| Some(tile_key(t).as_str()) == app.focus.focused.as_deref());
            if !still {
                app.focus.focus(key);
            }
        }
    }
    Task::batch([logo::ask(app, false), pump_covers(app)])
}

fn result_line(app: &mut App, success: bool) {
    app.refreshing = false;
    app.library.loading = false;
    app.connection = Some((
        if success {
            crate::i18n::t(app.language, "library.updated")
        } else {
            crate::i18n::t(app.language, "library.updateFailed")
        },
        success,
        std::time::Instant::now() + std::time::Duration::from_secs(4),
    ));
}
/// `bootstrap` for a refresh, with the saves begun before it was asked.
pub fn read_boot(app: &App) -> Task<Message> {
    let begun = app.settings_page.saves.begun();
    Task::perform(bridge::call("bootstrap", json!({})), move |result| {
        Message::Refreshed(begun, result)
    })
}

/// This host answers again after a refresh found it down: one more refresh, which also starts
/// the live library updates again.
pub fn host_back(app: &mut App, message: &Message) -> Task<Message> {
    use crate::views::notifications::Msg::Activity;
    if !matches!(message, Message::Notifications(Activity(_, Some(_), _)))
        || app.refreshing
        || !std::mem::take(&mut app.library.host_down)
    {
        return Task::none();
    }
    app.refreshing = true;
    read_boot(app)
}

pub fn refresh(app: &mut App, begun: u64, result: Result<Value, Value>) -> Task<Message> {
    let Ok(reply) = result else {
        result_line(app, false);
        return Task::none();
    };
    if app.load == crate::app::Load::Ready && app.settings_page.saves.begun() != begun {
        // Something was changed since: what is in memory is newer than this reply's settings.
        app.library.apply_hosts(&reply);
    } else {
        app.apply_settings(&reply);
        app.library.apply_boot(&reply);
    }
    app.library.host_down = !app.library.local_available;
    app.load = crate::app::Load::Ready;
    let hosts = app.library.hosts();
    app.library.refresh_pending = hosts.len();
    app.library.refresh_failed = false;
    if hosts.is_empty() {
        result_line(app, true);
        return Task::none();
    }
    app.refreshing = true;
    app.library.loading = true;
    app.connection = Some((
        tr("Refreshing library").into(),
        true,
        std::time::Instant::now() + std::time::Duration::from_secs(3600),
    ));
    Task::batch(hosts.into_iter().map(|host| {
        Task::perform(bridge::call("library", json!({"hostId":host})), move |r| {
            Message::Library(Msg::Refresh(host.clone(), r))
        })
    }))
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Refresh(host, result) => {
            app.library.refresh_failed |= result.is_err();
            let task = update(app, Msg::Read(host, result));
            app.library.refresh_pending = app.library.refresh_pending.saturating_sub(1);
            if app.library.refresh_pending == 0 {
                result_line(app, !app.library.refresh_failed)
            } else {
                app.library.loading = true;
            }
            return task;
        }
        Msg::ChangesPoll => return changes::poll(app),
        Msg::Changes(result) => return changes::receive(app, result),
        Msg::ChangedLibrary(revision, result) => return changes::read(app, revision, result),
        Msg::Ambient(e) => return ambient::update(app, e),
        Msg::Logo(key, serial, reply) => return logo::received(app, key, serial, reply),
        Msg::Download(key) => return download::start(app, &key),
        Msg::Edit(mode) => return edit::open(app, mode),
        Msg::Context(key) => context::open(app, key),
        Msg::LocalRecords(Ok(data)) => {
            app.library.executables = data["games"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| {
                    Some((
                        v["gameId"].as_str()?.to_owned(),
                        v["game"]["executable"].as_str()?.to_owned(),
                    ))
                })
                .collect();
        }
        Msg::LocalRecords(Err(_)) => {}
        Msg::StartAdd => return add::open(app),
        Msg::Add(e) => return add::update(app, e),
        Msg::Read(host, Ok(data)) => {
            let before = app.library.connected.contains(&host);
            let effects = app.library.apply_host(&host, &data);
            if host == "local"
                && let Some(id) = app.library.add.reveal.take()
                && let Some(t) = app.library.titles().iter().find(|t| {
                    t.variants.iter().any(|&i| {
                        app.library.games[i].id == id && app.library.games[i].host_id == "local"
                    })
                })
            {
                open(app, &t.key);
                app.route.selected = Some(format!("local:{id}"));
            }
            let online = app.library.connected.contains(&host);
            if online {
                let own = format!("{host}:");
                for key in app.covers.failed.extract_if(|key| key.starts_with(&own)) {
                    app.covers.asked.remove(&key);
                }
            }
            if before != online {
                let name = app.library.host_name(&host);
                let words = if online {
                    tr_with("{name} is online", &[("name", &name)])
                } else {
                    tr_with("{name} went offline", &[("name", &name)])
                };
                app.connection = Some((
                    words,
                    online,
                    std::time::Instant::now() + std::time::Duration::from_secs(4),
                ));
            }
            app.library.loading = false;
            let local = if host == "local"
                && app
                    .library
                    .games
                    .iter()
                    .any(|g| g.host_id == "local" && g.source == "local")
            {
                Task::perform(bridge::call("local.list", json!({})), |v| {
                    Message::Library(Msg::LocalRecords(v))
                })
            } else {
                Task::none()
            };
            return Task::batch([
                local,
                run_effects(&app.settings_page.saves, effects),
                settle(app),
            ]);
        }
        Msg::Read(host, Err(error)) => {
            app.library.loading = false;
            mygs_library::log::line(
                "native",
                &format!("library read of {host} failed: {}", cause(&error)),
            );
        }
        Msg::Kept(host, Ok(data)) => {
            app.library.apply_kept(&host, &data);
            return settle(app);
        }
        Msg::Kept(..) => {}
        Msg::NowPlaying(snapshot) => {
            app.library.apply_now_playing(&snapshot);
            return settle(app);
        }
        #[cfg(any(test, feature = "frame-benchmark"))]
        Msg::Cover(key, reply) => {
            return artwork::received(
                app,
                key,
                false,
                reply.map(|r| artwork::with_grey(artwork::picture(r))),
            );
        }
        #[cfg(test)]
        Msg::Icon(key, reply) => {
            return artwork::received(
                app,
                key,
                true,
                reply.map(|r| artwork::with_grey(artwork::picture(r))),
            );
        }
        Msg::CoverReady(key, icon, reply) => return artwork::received(app, key, icon, reply),
        Msg::FlightArt(id, art) => app.covers.flights.ready(id, art),
        Msg::Query(query) => {
            app.route.query = query;
            app.route.search_expanded = true;
            app.library.query.set(app.route.query.clone());
            return settle(app);
        }
        Msg::SearchFocus => return open_search(app),
        Msg::CloseSearch => {
            app.route.query.clear();
            app.route.search_expanded = false;
            app.library.query.clear();
            restore_focus(app);
            return operation::focus(Id::new("none"));
        }
        Msg::SearchSubmit => {
            // Enter or Down in the field moves to the first tile (`LibraryHeader`).
            if let Some(first) = shelf(app).first() {
                app.focus.focus(tile_key(first));
                app.library.focused = Some(first.key.clone());
            }
            app.route.search_expanded = !app.route.query.is_empty();
            app.input.mode = InputMode::Keyboard;
            return operation::focus(Id::new("none"));
        }
        Msg::ToggleFilters => {
            app.route.filters_open = !app.route.filters_open;
            if app.route.filters_open {
                app.focus.focus("filter:sort");
            } else {
                restore_focus(app);
            }
        }
        Msg::Favorites => {
            app.library.filters.favorites ^= true;
            // The pad stays on the button; a tile that went gives its focus on.
            if app.focus.focused.as_deref() != Some(header::FAVORITES)
                || app.input.mode == InputMode::Mouse
            {
                restore_focus(app);
            }
            return settle(app);
        }
        Msg::FilterStep(key, by) => app.library.step_filter(key, by),
        Msg::DefaultFilter(key) => app.library.set_filter(key, &filters::default_of(key)),
        Msg::OpenFilter(key) => return filters::open(app, key),
        Msg::PickFilter(index) => return filters::finish(app, index),
        Msg::ResetFilters => {
            app.library.reset_filters();
            if app.route.filters_open {
                app.focus.focus("filters-reset")
            }
        }
        Msg::Empty(EmptyAction::StartAgain) => {
            app.load = crate::app::Load::Waiting;
            app.library.start_failed = false;
            app.library.host_down = false;
            app.library.loading = true;
            restore_focus(app);
            return App::start();
        }
        Msg::Empty(action) => match action {
            EmptyAction::StartAgain => {}
            EmptyAction::ShowVisible => app.library.set_filter("hidden", "visible"),
            EmptyAction::ClearFilters => {
                app.route.query.clear();
                app.library.clear_filters();
            }
            EmptyAction::BrowseLibrary => {
                app.library.filters.favorites = false;
                restore_focus(app);
                return settle(app);
            }
            EmptyAction::SignIn => {
                let task = crate::views::settings::accounts::show(app);
                app.route.focus_before = Some("library-empty".into());
                return task;
            }
            EmptyAction::Sync => return crate::views::settings::accounts::refresh(app),
            EmptyAction::PairDevice => app.go(Section::Devices),
        },
        Msg::Open(key) => open(app, &key),
        Msg::Mark(key, mark) => {
            if let Some(title) = shelf(app).into_iter().find(|t| t.key == key) {
                let effects = app.library.set_mark(&title, mark);
                return Task::batch([run_effects(&app.settings_page.saves, effects), settle(app)]);
            }
        }
        Msg::MarkSent(put, Ok(_)) => {
            return run_effects(&app.settings_page.saves, app.library.mark_confirmed(&put));
        }
        // The change waits in the pending list and goes again with the host's next read.
        Msg::MarkSent(put, Err(error)) => {
            mygs_library::log::line(
                "native",
                &format!(
                    "mark for {}:{} not sent: {}",
                    put.host_id,
                    put.game_id,
                    cause(&error)
                ),
            );
        }
        Msg::Saved(Ok(_)) => {}
        // shortcut: a failed save is logged, not undone on screen (marksSync.ts takes it back); undo it with the settings group's save queue.
        Msg::Saved(Err(error)) => mygs_library::log::line(
            "native",
            &format!("settings save failed: {}", cause(&error)),
        ),
        Msg::Scrolled(x, y) => {
            app.glide = None;
            app.shelf_motion.reset_wheel();
            app.shelf_scroll
                .insert(app.route.section.focus_key(), (x, y));
        }
        Msg::Main(key) => return shelf::press(app, &key, false),
        Msg::More(key) => return shelf::more(app, &key),
        Msg::Select(key) => {
            if app.panel.is_some() || !app.route.modal.is_empty() {
                return Task::none();
            }
            app.library.focus_epoch += 1;
            shelf::choose(app, &key);
            app.focus.focus(format!("tile:{key}"));
            return slide(app, &key, false);
        }
        Msg::Settled(epoch, key) => {
            if app.library.focus_epoch == epoch
                && app.route.on_shelf()
                && app.route.modal.is_empty()
                && app.library.shelf_view
                && app.library.focused.as_ref() == Some(&key)
            {
                shelf::choose(app, &key)
            }
        }
        Msg::DetailsOffset(y) => app.shelf_motion.scrolled(y),
        Msg::Wheel(delta) => return glide::strip(app, delta, false),
        Msg::Page(direction) => {
            let step = app.window_size.width * 0.8 * f32::from(direction);
            return glide::strip(
                app,
                iced::mouse::ScrollDelta::Pixels { x: -step, y: 0. },
                true,
            );
        }
    }
    Task::none()
}

/// The first games are still on their way: placeholders stand in their place.
pub fn waiting(app: &App) -> bool {
    let library = &app.library;
    library.games.is_empty()
        && (library.loading || library.starting || !app.accounts.stores.syncing.is_empty())
}

fn empty_state(app: &App) -> crate::state::library::EmptyState {
    use crate::views::settings::accounts;
    let sign_in = !accounts::known(app) || accounts::more(app);
    let state = app.library.empty_state(favorites(app), sign_in);
    // The library is only empty because it could not be read.
    if matches!(state.on, EmptyAction::SignIn | EmptyAction::PairDevice)
        && app.accounts.stores.first_sync_failed()
    {
        return crate::state::library::EmptyState {
            icon: "circle-alert",
            line: tr("Sync failed"),
            action: "common.retry",
            on: EmptyAction::Sync,
        };
    }
    state
}

/// Focus back on the shelf (`restoreFocus`): the focused game's tile, else the open section.
pub fn restore_focus(app: &mut App) {
    let shelf = shelf(app);
    match app.library.focused_in(&shelf) {
        Some(at) => app.focus.focus(tile_key(&shelf[at])),
        None if !waiting(app) => app.focus.focus("library-empty"),
        None => app.focus.focus(app.route.section.focus_key()),
    }
}

/// The search box, for the on-screen keyboard.
pub fn text_field(app: &App, key: &str) -> Option<crate::osk::Field> {
    if add::active(app) {
        return add::field(app, key);
    }
    (key == SEARCH_ID).then(|| crate::osk::Field {
        value: app.route.query.clone(),
        secure: false,
        lines: false,
        input: Box::new(|q| Message::Library(Msg::Query(q))),
        submit: Some(Message::Library(Msg::SearchSubmit)),
    })
}

pub fn open_search(app: &mut App) -> Task<Message> {
    app.route.search_expanded = true;
    app.focus.focus(SEARCH_ID);
    operation::focus(SEARCH_ID)
}

/// Opens a title's game page (`openGame`) with the variant its tile shows.
fn open(app: &mut App, key: &str) {
    app.library.embedded = false;
    // The palette opens any title, also one the shelf's filters leave out.
    let Some(title) = shelf(app)
        .into_iter()
        .find(|t| t.key == key)
        .or_else(|| app.library.titles().into_iter().find(|t| t.key == key))
    else {
        return;
    };
    app.route.filters_open = false;
    if app.library.shelf_view && !shelf(app).iter().any(|t| t.key == title.key) {
        app.screen_return = app.library.focused.as_ref().map(|k| format!("tile:{k}"));
    } else {
        app.library.focused = Some(title.key.clone());
        app.screen_return = Some(tile_key(&title));
    }
    app.route.selected = Some(app.library.games[title.first].key());
}

/// Confirm on a Library control; false when the key is not the Library's.
pub fn confirm(app: &mut App, key: &str) -> Option<Task<Message>> {
    if let Some(title) = key.strip_prefix("tile:") {
        let title = title.to_owned();
        // A and Enter play from the Shelf (`act`); in the grid and for the mouse they open the page.
        if app.library.shelf_view && app.input.mode != InputMode::Mouse {
            return Some(shelf::press(app, &title, true));
        }
        open(app, &title);
        return Some(Task::none());
    }
    if let Some(filter) = key.strip_prefix("filter:") {
        let filter = filters::KEYS.iter().find(|k| **k == filter)?;
        return Some(filters::open(app, filter));
    }
    let msg = match key {
        "library-add" => Msg::StartAdd,
        SEARCH_ID => Msg::SearchFocus,
        "library-filters" | "filters-close" => Msg::ToggleFilters,
        "filters-reset" => Msg::ResetFilters,
        "library-empty" => Msg::Empty(empty_state(app).on),
        "shelf-more" => Msg::More(app.library.focused.clone()?),
        "shelf-favorite" => Msg::Mark(app.library.focused.clone()?, Mark::Favorite),
        "shelf-main" => Msg::Main(app.library.focused.clone()?),
        _ => return None,
    };
    Some(update(app, msg))
}

/// Left and Right on a filter row step its value instead of moving focus
/// (`adjustFocusedControl`); true when it did.
pub fn step(app: &mut App, direction: Direction) -> bool {
    let Some(key) = app
        .focus
        .focused
        .as_deref()
        .and_then(|k| k.strip_prefix("filter:"))
    else {
        return false;
    };
    let Some(by) = crate::ui::steps(direction) else {
        return false;
    };
    let key = key.to_owned();
    app.library.step_filter(&key, by as isize);
    true
}

/// After focus moved: a tile focused by the keyboard or the pad becomes the focused game and
/// is scrolled into view (the Shelf slides it to the left slot); the mouse leaves the row
/// where it is.
pub fn focus_moved(app: &mut App) -> Task<Message> {
    focus_tile(app, false)
}

/// The first Shelf placement and focus() without preventScroll reveal
/// the control before starting the deferred detail selection.
pub(crate) fn focus_tile(app: &mut App, place: bool) -> Task<Message> {
    let Some(key) = app
        .focus
        .focused
        .as_deref()
        .and_then(|k| k.strip_prefix("tile:"))
    else {
        return Task::none();
    };
    let key = key.to_owned();
    if !shelf(app).iter().any(|t| t.key == key) {
        return Task::none();
    }
    let changed = app.library.focused.as_ref() != Some(&key);
    app.library.focused = Some(key.clone());
    if app.input.mode == InputMode::Mouse {
        return Task::none();
    }
    let scroll = slide(app, &key, place);
    if !app.library.shelf_view || !changed {
        return scroll;
    }
    app.library.focus_epoch += 1;
    let epoch = app.library.focus_epoch;
    Task::batch([
        scroll,
        Task::perform(
            async { tokio::time::sleep(tokens::MOTION_PEER).await },
            move |_| Message::Library(Msg::Settled(epoch, key.clone())),
        ),
    ])
}

fn grid_header(app: &App) -> f32 {
    if app.route.filters_open {
        0.
    } else {
        tokens::HEADER_HEIGHT
    }
}

fn slide(app: &mut App, key: &str, place: bool) -> Task<Message> {
    app.shelf_motion.reset_wheel();
    let titles = shelf(app);
    let Some(at) = titles.iter().position(|t| t.key == key) else {
        return Task::none();
    };
    let (x, y) = scrolled(app);
    let offset = if app.library.shelf_view {
        AbsoluteOffset {
            x: at as f32 * (shelf::width(app) + tokens::SHELF_GAP),
            y: 0.0,
        }
    } else {
        let row = at / columns(app);
        let (top, height) = grid::row_at(app, &titles, row);
        let top = grid_header(app) + tokens::GRID_TOP + top;
        // scrollIntoView includes the focus-visible grow, 24px card
        // margin and 20/64px scrolling padding. The web footer overlays main.
        let grow = height * (tokens::COVER_GROW - 1.) * 0.5;
        let extent = app.window_size.height
            - tokens::WINDOW_CHROME_HEIGHT
            - 2. * tokens::SPACE_8
            - tokens::HEADER_HEIGHT
            + grid_header(app);
        // In a small window the cover comes before the room around it.
        let most = ((extent - height) / 2.).max(0.);
        AbsoluteOffset {
            x: 0.0,
            y: crate::ui::scroll::nearest(
                y,
                extent,
                if row == 0 {
                    0.
                } else {
                    top - (tokens::SPACE_6 + tokens::SPACE_5 + grow).min(most)
                },
                top + height + (tokens::SPACE_6 + grow).min(most),
            ),
        }
    };
    let first_slot = app.library.shelf_view && (place || y > 0.);
    if first_slot || app.reduced_motion() {
        app.glide = None;
        return scroll_frame(app, offset);
    }
    app.glide = (x != offset.x || y != offset.y)
        .then(|| crate::ui::scroll::Scroll::library(AbsoluteOffset { x, y }, offset));
    Task::none()
}

pub fn scroll_frame(app: &mut App, offset: AbsoluteOffset) -> Task<Message> {
    app.scroll_told = true;
    app.shelf_scroll
        .insert(app.route.section.focus_key(), (offset.x, offset.y));
    operation::scroll_to(SHELF_ID, offset)
}

/// Back on the shelf: the row is where it was before the page opened.
pub fn restore_scroll(app: &mut App) -> Task<Message> {
    app.scroll_told = true;
    match app.shelf_scroll.get(&app.route.section.focus_key()) {
        Some(&(x, y)) => operation::scroll_to(SHELF_ID, AbsoluteOffset { x, y }),
        None => Task::none(),
    }
}

/// One sizing calculation for layout, focus and scroll.
fn grid_metrics(app: &App) -> (usize, f32, f32) {
    let (cols, w, inset) = tokens::grid(app.window_size.width);
    (
        if app.route.filters_open {
            cols.saturating_sub(2).max(2)
        } else {
            cols
        },
        w,
        inset,
    )
}
pub fn columns(app: &App) -> usize {
    grid_metrics(app).0
}

/// The Library's focusable controls, laid out as the view draws them.
pub fn items(app: &App, items: &mut Vec<Item>, groups: &mut HashMap<String, GroupInfo>) {
    let width = app.window_size.width;
    let top = tokens::WINDOW_CHROME_HEIGHT;
    let mut group = |name: &str, layout: Layout, order: i32| {
        groups.insert(name.to_owned(), GroupInfo { layout, order });
    };
    group("header", Layout::Row, 1);
    let button = tokens::SPACE_10;
    let right = width - tokens::grid(width).2 - tokens::GRID_SCROLLBAR;
    let field = if app.route.search_expanded || !app.route.query.is_empty() {
        tokens::SEARCH_WIDTH_OPEN
    } else {
        tokens::SEARCH_WIDTH
    };
    let size = tokens::BUTTON_HEIGHT + tokens::SEGMENT_GAP;
    let hearts = header::favorites_width(app);
    let mut x = right - field - hearts - tokens::UTILITY_GAP - 2. * (size + tokens::UTILITY_GAP);
    for (key, w) in [
        (header::FAVORITES, hearts),
        ("library-add", size),
        (SEARCH_ID, field),
        ("library-filters", size),
    ] {
        items.push(
            Item::new(
                key,
                Rect::new(
                    x,
                    top + tokens::SPACE_8 + (tokens::HEADER_HEIGHT - tokens::SPACE_8 - size) / 2.,
                    w,
                    size,
                ),
            )
            .in_group("header"),
        );
        x += w + tokens::UTILITY_GAP;
    }
    let body = top
        + tokens::HEADER_HEIGHT
        + if app.library.shelf_view {
            tokens::SPACE_6 / 4.
        } else {
            tokens::GRID_TOP
        };
    let shelf = shelf(app);
    // Entering the shelf lands on the focused game's tile.
    let focused = app.library.focused_in(&shelf);
    let entry = |item: Item, current: bool| if current { item.current() } else { item };
    if waiting(app) {
        // Placeholders take no press.
    } else if shelf.is_empty() {
        items.push(Item::new(
            "library-empty",
            Rect::new(width / 2.0, body + tokens::SPACE_12, button, button),
        ));
    } else if app.library.shelf_view {
        group("shelf", Layout::Row, 2);
        group("actions", Layout::Row, 3);
        shelf::items(app, &shelf, items, body);
    } else {
        group("shelf", Layout::Grid, 2);
        let columns = columns(app);
        let pitch = grid::pitch(grid_metrics(app).1);
        for (i, title) in shelf.iter().enumerate() {
            let x = grid_metrics(app).2
                + (i % columns) as f32 * (grid_metrics(app).1 + tokens::GRID_GAP_X);
            let y = body + (i / columns) as f32 * pitch;
            let item = Item::new(
                tile_key(title),
                Rect::new(
                    x,
                    y,
                    grid_metrics(app).1,
                    grid_metrics(app).1 / tokens::TILE_ASPECT,
                ),
            );
            items.push(entry(item.in_group("shelf"), Some(i) == focused));
        }
    }
    if app.route.filters_open {
        group("filters", Layout::List, 4);
        let sidebar = filters::width(app);
        let x = width - tokens::grid(width).2 - tokens::GRID_SCROLLBAR - sidebar;
        items.push(
            Item::new(
                "filters-close",
                Rect::new(x + sidebar - button, body, button, button),
            )
            .skipped(),
        );
        let keys = filters::KEYS
            .iter()
            .map(|k| format!("filter:{k}"))
            .chain(["filters-reset".to_owned()]);
        for (i, key) in keys.enumerate() {
            let y = body + tokens::SPACE_12 * (i + 1) as f32;
            items.push(
                Item::new(key, Rect::new(x, y, sidebar, tokens::SPACE_10)).in_group("filters"),
            );
        }
    }
}

/// Whether the keyboard or the pad shows focus on `key`.
pub fn lit(app: &App, key: &str) -> bool {
    app.input.mode.shows_focus() && app.focus.focused.as_deref() == Some(key)
}

pub fn view(app: &App) -> Element<'_, Message> {
    let body = content(app);
    if app.route.filters_open {
        let anchor = app.filter_choice.as_ref().map(|c| (c.row.key, &c.anchor));
        ui::motion::layer(body, ui::motion::Effect::ChoicePage(anchor))
    } else {
        body
    }
}

fn content(app: &App) -> Element<'_, Message> {
    let palette = tokens::DARK;
    let shelf = shelf(app);
    let body = if waiting(app) {
        instead(app, &shelf, placeholders(app))
    } else if shelf.is_empty() && !embedded(app) {
        let state = empty_state(app);
        let action = Message::Library(Msg::Empty(state.on.clone()));
        let top = tokens::GRID_TOP
            - 5.
            - if app.library.shelf_view {
                tokens::SPACE_6
            } else {
                0.
            };
        // A small window has less room for the card.
        let room = app.window_size.height
            - tokens::WINDOW_CHROME_HEIGHT
            - tokens::FOOTER_HEIGHT
            - tokens::HEADER_HEIGHT
            - top;
        let card = container(empty::card(
            state.icon,
            crate::i18n::t(app.language, state.line),
            Some((
                "library-empty",
                crate::i18n::t(app.language, state.action),
                action,
            )),
            lit(app, "library-empty"),
            palette,
            tokens::EMPTY_MIN.min(room),
        ))
        .padding(iced::Padding {
            top,
            left: tokens::grid(app.window_size.width).2,
            right: tokens::grid(app.window_size.width).2 + tokens::GRID_SCROLLBAR,
            bottom: 0.,
        });
        instead(app, &shelf, card.into())
    } else if app.library.shelf_view {
        shelf::view(app, &shelf)
    } else {
        grid(app, &shelf)
    };
    let layout =
        row![container(body).width(Length::Fill).height(Length::Fill)].spacing(filters::gap(app));
    if app.route.filters_open {
        let layout = layout.push(filters::view(app, shelf.len()));
        column![header::view(app, &shelf), layout].into()
    } else {
        layout.into()
    }
}

/// `body` where the games would be, on the same page as theirs. The search field keeps its caret
/// only while it stays at one place in the widget tree, whatever a letter finds.
fn instead<'a>(app: &'a App, shelf: &[Title], body: Element<'a, Message>) -> Element<'a, Message> {
    if app.route.filters_open {
        body
    } else if app.library.shelf_view {
        // The strip starts this much higher than the toolbar ends.
        let body = container(body).padding(iced::Padding::ZERO.top(tokens::SPACE_6 * 0.75));
        shelf::page(app, shelf, body, Space::new())
    } else {
        grid::page(app, shelf, body)
    }
}

#[cfg(test)]
mod journeys_tests;
#[cfg(test)]
mod kept_tests;
#[cfg(test)]
mod play_shots;
#[cfg(test)]
mod tests;
