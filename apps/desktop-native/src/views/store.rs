//! The Store's tab: the sources' merged listing (`state/ext_store.rs`) as a front with
//! categories and a recommended mix, a category's list, a search over all of it, a game's page
//! with every recomp for it, and the page of one recomp, emulator or extension with Install. Its
//! confirmation is the one Settings has for a pasted address.
use crate::app::{App, Message, Section};
use crate::bridge;
use crate::focus::{GroupInfo, Item, Layout, Rect};
use crate::i18n;
use crate::input::InputMode;
use crate::state::ext_store::{
    Busy, Image, KINDS, Next, POLL, RELEASE_CHANGED, Request, Store, Then, code_key,
};
use crate::state::ext_store::{image, text as string};
use crate::state::settings_pages::runtime::plain_date;
use crate::state::store_catalog::{Choice, Mode};
use crate::tokens::{self, Palette};
use crate::ui::cover::Art;
use crate::ui::{self, entry};
use crate::views::library::{decode, lit};
use crate::views::next;
use crate::views::settings::{self as settings_view, ext_sources, hot, recomp_changes};
use base64::Engine as _;
use iced::widget::scrollable::AbsoluteOffset;
use iced::widget::{Space, container, operation, row, scrollable, text};
use iced::{Element, Length, Size, Task};
use serde_json::{Value, json};
use std::collections::HashMap;

mod filter;
mod front;
mod game;
mod place;
mod recomp;
use place::geometry;

const PREFIX: &str = "extstore:";
const SEARCH: &str = "extstore:search";
const BACK: &str = "extstore:back";
/// Focus waits here until there is something else to do: the first category.
const ALL: &str = "extstore:mode:games";
const MODE: &str = "extstore:mode:";
/// Opens the search.
const FIND: &str = "extstore:find";
const FILTERS: &str = "extstore:filters";
const FILTER: &str = "extstore:filter:";
/// An entry of the listing, by its repository.
const TILE: &str = "extstore:item:";
/// A game, by its key in the catalogue.
const GAME: &str = "extstore:game:";
/// An entry on its game's page, by its repository.
const RECOMP: &str = "extstore:recomp:";
/// From a game's page to a category.
const WAY: &str = "extstore:way:";
/// The one thing to do on an empty or failed listing.
const ACTION: &str = "extstore:action";
pub const INSTALL: &str = "extstore:install";
const SOURCE: &str = "extstore:source:";
const GRID_ID: &str = "extstore-grid";
/// A picture of a game's story: its repository is the id of the host's art.
const STORY: &str = "story";
/// The longest side of a picture worth decoding.
const PICTURE_SIDE: u32 = 4096;
/// Pictures kept. A screenful is about twenty; the ones out of sight are read again.
const KEPT: usize = 160;

#[derive(Default)]
pub struct StorePage {
    pub open: bool,
    pub state: Store,
    art: HashMap<Image, Art>,
    scroll: f32,
    /// The recomp that was installed last, until the library has its game.
    pub fresh: Option<next::Fresh>,
    /// The search is open.
    finding: bool,
    /// The filter is open.
    filters: bool,
    /// What opened the game's page, focused again after it.
    from: Option<String>,
    /// Nothing was pressed since the Store opened: the listing may take focus.
    settling: bool,
}

#[derive(Clone, Debug)]
pub enum Msg {
    Press(String),
    Query(String),
    /// Enter in the search moves to the first tile.
    Submit,
    Reply(Then, Result<Value, Value>),
    Picture(Image, Option<Art>),
    CloseSearch,
    Scrolled(f32),
    Poll,
}

pub fn owns(key: &str) -> bool {
    key.starts_with(PREFIX)
}

fn run(request: Option<Request>) -> Task<Message> {
    request.map_or_else(Task::none, |r| {
        let then = r.then;
        Task::perform(bridge::call(r.op, r.payload), move |result| {
            Message::Store(Msg::Reply(then.clone(), result))
        })
    })
}

/// Asks for the next pictures, what is in sight first, and decodes them off the UI thread.
fn pump(app: &mut App) -> Task<Message> {
    let wants = if app.store.open {
        place::pictures(app)
    } else {
        Vec::new()
    };
    Task::batch(app.store.state.images(wants).into_iter().map(|key| {
        let size = match key.1 {
            "logo" => tokens::ENTRY_LOGO * 2.,
            "cover" => Size::new(tokens::TILE_WIDTH, tokens::TILE_COVER_HEIGHT) * 2.,
            "hero" | STORY => tokens::STORE_WIDE,
            _ => Size::new(tokens::ADD_ON_HEIGHT, tokens::ADD_ON_HEIGHT) * 2.,
        };
        let (op, payload) = if key.1 == STORY {
            let path = format!("/mygs/v1/art/{}/background", key.0);
            let payload = json!({"hostId": "local", "method": "GET", "path": path});
            ("feature", payload)
        } else {
            let payload = json!({"repository": key.0, "which": key.1});
            ("extensions.store.image", payload)
        };
        let icon = key.1 == "icon";
        Task::perform(
            async move {
                let reply = bridge::call(op, payload).await.ok()?;
                let read = move || {
                    let art = picture(&reply, size)?;
                    Some(if icon { mark(art) } else { art })
                };
                tokio::task::spawn_blocking(read).await.ok()?
            },
            move |art| Message::Store(Msg::Picture(key.clone(), art)),
        )
    }))
}

/// Lets the pictures go that no page shows, once there are many.
fn let_go(app: &mut App) {
    if app.store.art.len() <= KEPT {
        return;
    }
    let wanted = place::pictures(app);
    let page = &mut app.store;
    let named = &page.state.named;
    let items = page.state.items.iter().flatten();
    let named: Vec<Image> = items
        .filter(|i| named.iter().any(|id| i["id"] == *id))
        .map(|i| image(i, "icon"))
        .collect();
    let gone = |key: &Image| !wanted.contains(key) && !named.contains(key);
    let before: Vec<Image> = page.art.keys().filter(|k| gone(k)).cloned().collect();
    page.art.retain(|key, _| !gone(key));
    page.state.forget(|key| before.contains(key));
}

/// The icon of the extension `id`, once `read_icons` or the Store has brought it.
pub fn icon_of<'a>(app: &'a App, id: &str) -> Option<&'a Art> {
    let item = app
        .store
        .state
        .items
        .iter()
        .flatten()
        .find(|i| i["id"] == id)?;
    app.store.art.get(&image(item, "icon"))
}

/// Reads the icons of the extensions `ids` for a page beside the Store.
pub fn read_icons(app: &mut App, ids: Vec<String>) -> Task<Message> {
    if ids.is_empty() {
        return Task::none();
    }
    app.store.state.named = ids;
    if app.store.state.items.is_some() {
        return pump(app);
    }
    let request = app.store.state.list();
    run(request)
}

/// An image reply's picture; a refusal or bytes that do not decode are none. So is one whose
/// sides are too long: a small file can unpack to gigabytes, so it is refused by its header.
fn picture(reply: &Value, size: Size) -> Option<Art> {
    let (kind, data) = (reply["type"].as_str()?, reply["base64"].as_str()?);
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    let mut limits = ::image::Limits::default();
    limits.max_image_width = Some(PICTURE_SIDE);
    limits.max_image_height = Some(PICTURE_SIDE);
    let mut reader = ::image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    reader.limits(limits);
    reader.into_decoder().ok()?;
    let url = format!("data:{kind};base64,{data}");
    decode(&url, size.width as u32, size.height as u32)
}

/// An add-on's picture that cannot fill a square, as one with see-through corners, is an icon:
/// it stands whole on a ground.
fn mark(art: Art) -> Art {
    let Art::Image(iced::widget::image::Handle::Rgba {
        width: w,
        height: h,
        pixels,
        ..
    }) = &art
    else {
        return art;
    };
    let (w, h) = (*w as usize, *h as usize);
    let corners = [0, w - 1, w * (h - 1), w * h - 1];
    let whole = corners.iter().all(|i| pixels[i * 4 + 3] > 200);
    match art {
        Art::Image(handle) if w != h || !whole => Art::Icon(handle),
        art => art,
    }
}

/// Goes to the Store.
pub fn open(app: &mut App) -> Task<Message> {
    app.go(Section::Store);
    enter(app)
}

fn enter(app: &mut App) -> Task<Message> {
    let page = &mut app.store;
    page.open = true;
    page.settling = true;
    page.scroll = 0.;
    page.finding = false;
    page.filters = false;
    page.from = None;
    let art = &page.art;
    let request = page.state.enter(|key| art.contains_key(key));
    app.focus.focus(ALL);
    settle(app);
    Task::batch([run(request), pump(app)])
}

/// The open listing again, with what a new source adds.
pub fn reread(app: &mut App) -> Task<Message> {
    if !app.store.open {
        return Task::none();
    }
    let request = app.store.state.list();
    run(request)
}

/// Focus goes to the empty state's action, or stays on the first category, unless the player
/// moved.
fn settle(app: &mut App) {
    if !app.store.settling || app.focus.focused.as_deref() != Some(ALL) {
        return;
    }
    if let Some(key) = body_keys(app).into_iter().next() {
        app.store.settling = false;
        app.focus.focus(key);
    }
}

pub fn close(app: &mut App) {
    app.store.open = false;
    app.store.state.game = None;
    app.store.state.open = None;
    app.store.state.reading = None;
    app.store.state.entry = None;
}

/// The Store opens and closes with its tab.
pub fn sync(app: &mut App) -> Task<Message> {
    let here = app.route.section == Section::Store && app.route.selected.is_none();
    if here && !app.store.open {
        return enter(app);
    }
    if !here && app.store.open {
        close(app);
    }
    Task::none()
}

/// `/` and Y: the search, which only the lists have.
pub fn search(app: &mut App) -> Task<Message> {
    if !on_listing(app) {
        return Task::none();
    }
    app.store.settling = false;
    app.store.finding = true;
    app.focus.focus(SEARCH);
    operation::focus(SEARCH)
}

/// The search closes, and what was there before it is there again.
fn close_search(app: &mut App) -> Task<Message> {
    app.store.finding = false;
    app.store.filters &= app.store.state.choice().mode != Mode::Front;
    app.focus.focus(FIND);
    choose(app, |choice| choice.query.clear())
}

fn on_listing(app: &App) -> bool {
    app.store.state.details().is_none() && app.store.state.game.is_none()
}

/// The pad's other buttons: Y searches, X filters, and up and down read a long text.
pub fn navigate(app: &mut App, action: &str) -> Option<Task<Message>> {
    if app.store.state.reading.is_some() {
        let by = match action {
            "up" => -1.,
            "down" => 1.,
            _ => return None,
        };
        let y = by * tokens::READING_STEP;
        let by = AbsoluteOffset { x: 0., y };
        return Some(operation::scroll_by(recomp::READING, by));
    }
    if !on_listing(app) {
        return None;
    }
    match action {
        "search" | "menu" => Some(search(app)),
        "filters" if front::filtered(app) => Some(press(app, FILTERS)),
        "filters" => Some(Task::none()),
        _ => None,
    }
}

/// B: the text that is read, the entry's page, the game's page, the filter, the search, then the
/// category. `None`: the tab itself is left.
pub fn back(app: &mut App) -> Option<Task<Message>> {
    let page = &mut app.store;
    if let Some(reading) = page.state.reading.take() {
        app.focus.focus(recomp::reading_key(reading));
        return Some(Task::none());
    }
    if let Some(repository) = page.state.open.take() {
        if page.state.game.is_some() {
            app.focus.focus(format!("{RECOMP}{repository}"));
            return Some(more(app));
        }
        app.focus.focus(format!("{TILE}{repository}"));
        return Some(listing_again(app));
    }
    if page.state.game.take().is_some() {
        let from = page.from.take().unwrap_or_else(|| ALL.into());
        app.focus.focus(from);
        return Some(listing_again(app));
    }
    if page.filters {
        page.filters = false;
        app.focus.focus(FILTERS);
        return Some(pump(app));
    }
    if page.finding {
        return Some(close_search(app));
    }
    let mode = page.state.choice().mode;
    if mode != Mode::Front {
        app.focus.focus(format!("{MODE}{}", mode.id()));
        return Some(choose(app, |choice| *choice = Choice::default()));
    }
    None
}

/// The listing after a page over it, where it was.
fn listing_again(app: &mut App) -> Task<Message> {
    let y = app.store.scroll;
    Task::batch([
        operation::scroll_to(GRID_ID, AbsoluteOffset { x: 0., y }),
        focus_moved(app),
        pump(app),
    ])
}

/// What the page that shows still needs: its pictures and what is told of it.
fn more(app: &mut App) -> Task<Message> {
    let told = app.store.state.tell();
    Task::batch([run(told), pump(app)])
}

/// Another choice of what to see, from its top.
fn choose(app: &mut App, change: impl FnOnce(&mut Choice)) -> Task<Message> {
    app.store.state.show(change);
    app.store.scroll = 0.;
    Task::batch([
        operation::scroll_to(GRID_ID, AbsoluteOffset { x: 0., y: 0. }),
        pump(app),
    ])
}

fn details_of(app: &mut App, repository: &str) -> Task<Message> {
    app.store.state.open = Some(repository.to_owned());
    app.focus.focus(INSTALL);
    more(app)
}

/// A category, from its top and without what was searched or filtered before.
fn category(app: &mut App, mode: Mode) -> Task<Message> {
    app.store.finding = false;
    app.store.filters = false;
    app.store.state.game = None;
    let task = choose(app, |choice| {
        *choice = Choice {
            mode,
            ..Choice::default()
        };
    });
    let first = body_keys(app).into_iter().next();
    app.focus.focus(first.unwrap_or_else(|| FIND.into()));
    task
}

/// Install, or Open once it is installed, on this entry.
fn act(app: &mut App, repository: &str) -> Task<Message> {
    match app.store.state.item(repository) {
        None => Task::none(),
        Some(item) if item["installed"] == true => {
            let id = item["id"].clone();
            match next::of_entry(app, item) {
                Some(_) => next::follow(app, &string(&id)),
                None => installed(app, &id),
            }
        }
        Some(_) => {
            let request = app.store.state.inspect();
            run(request)
        }
    }
}

pub fn press(app: &mut App, key: &str) -> Task<Message> {
    app.store.settling = false;
    app.focus.focus(key);
    let task = match key {
        FIND | SEARCH => return search(app),
        BACK => return back(app).unwrap_or_else(Task::none),
        ACTION if app.store.state.failed.is_some() => {
            app.store.state.failed = None;
            app.store.settling = true;
            app.focus.focus(ALL);
            let request = app.store.state.list();
            run(request)
        }
        ACTION => {
            return settings_view::open_at(app, "Extensions");
        }
        INSTALL => {
            let open = app.store.state.open.clone().unwrap_or_default();
            act(app, &open)
        }
        FILTERS => {
            app.store.filters = !app.store.filters;
            if app.store.filters {
                app.focus.focus(filter::FIRST);
            }
            Task::none()
        }
        _ => {
            let named = |start| key.strip_prefix(start);
            if let Some(mode) = named(MODE).or(named(WAY)) {
                let mode = Mode::ALL.into_iter().find(|m| m.id() == mode);
                category(app, mode.unwrap_or_default())
            } else if key.starts_with(FILTER) {
                filter::press(app, key)
            } else if recomp::read(app, key) {
                // A long text has no control but the way back.
                app.focus.focus(BACK);
                operation::scroll_to(recomp::READING, AbsoluteOffset { x: 0., y: 0. })
            } else if let Some(source) = named(SOURCE) {
                let request = app.store.state.choose(source);
                run(request)
            } else if let Some(game) = named(GAME) {
                app.store.state.game = Some(game.to_owned());
                app.store.from = Some(key.to_owned());
                app.focus.focus(game::first(app));
                more(app)
            } else if let Some(repository) = named(RECOMP).or(named(TILE)) {
                if app.store.state.item(repository).is_none() {
                    return Task::none();
                }
                details_of(app, repository)
            } else {
                Task::none()
            }
        }
    };
    Task::batch([task, pump(app)])
}

fn installed(app: &mut App, id: &Value) -> Task<Message> {
    settings_view::enter(app);
    ext_sources::open_extension(app, &string(id))
}

/// Install on the confirmation: it closes, and the details' button shows the progress.
pub fn install(app: &mut App, payload: Value) -> Task<Message> {
    let request = app.store.state.install(payload);
    ext_sources::close_dialog(app);
    run(request)
}

/// The owner's yes to a changed recomp: the same install again.
pub fn install_again(app: &mut App, payload: Value) -> Task<Message> {
    let request = app.store.state.send_install(payload);
    ext_sources::close_dialog(app);
    run(request)
}

/// The control behind a window of the Store that closed.
pub fn opener() -> String {
    INSTALL.into()
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Press(key) => return press(app, &key),
        Msg::Query(query) => {
            app.store.settling = false;
            return choose(app, |choice| choice.query = query);
        }
        Msg::Submit => {
            if let Some(first) = body_keys(app).into_iter().next() {
                app.focus.focus(first);
                app.input.mode = InputMode::Keyboard;
            }
            return operation::focus("none");
        }
        Msg::Picture(key, art) => {
            app.store.state.image_done();
            if let Some(art) = art {
                app.store.art.insert(key, art);
                let_go(app);
            }
        }
        Msg::Scrolled(y) => app.store.scroll = y,
        Msg::CloseSearch => return close_search(app),
        Msg::Poll => {
            let request = app.store.state.list();
            return run(request);
        }
        Msg::Reply(then, result) => {
            if let Then::Installed(repository) = &then
                && crate::state::ext_store::refusal(&result).is_none()
                && let Some(item) = app.store.state.item(repository)
            {
                app.store.fresh = Some(next::Fresh {
                    id: string(&item["id"]),
                    name: string(&item["name"]),
                    repository: repository.clone(),
                });
            }
            let next = app.store.state.reply(then, result);
            let task = match next {
                Next::Send(request) => run(Some(request)),
                Next::Install(reply) => {
                    // The confirmation needs the pad: nothing else may have it.
                    let ready = app.store.open && app.route.modal.is_empty();
                    if ready {
                        // The line of a changed release goes with it onto the confirmation;
                        // another project's stays with that project.
                        let state = &mut app.store.state;
                        let over = state.open.clone();
                        let line = state.line.take_if(|(of, _)| Some(&*of) == over.as_ref());
                        let changed = line.is_some_and(|(_, code)| code == RELEASE_CHANGED);
                        if !ext_sources::confirm_install(app, &reply, changed)
                            && let Some(open) = over
                        {
                            app.store.state.line = Some((open, "other".into()));
                        }
                    }
                    Task::none()
                }
                Next::Ask(payload, changes) => {
                    let state = &app.store.state;
                    let item = state.open.as_ref().and_then(|over| state.item(over));
                    let name = item.map(|i| string(&i["name"]));
                    if app.store.open && app.route.modal.is_empty() {
                        recomp_changes::ask(app, payload, &name.unwrap_or_default(), &changes)
                    } else {
                        // Another dialog has the pad: Install starts over.
                        let line = app.store.state.open.clone();
                        app.store.state.line = line.map(|r| (r, "recomp-file-changed".into()));
                        Task::none()
                    }
                }
                Next::Nothing => Task::none(),
            };
            settle(app);
            // One of the Store's own controls went with the new listing. Focus on the tabs, the
            // window's buttons or the footer is not the Store's to move.
            let gone = app.focus.focused.as_deref().is_some_and(|key| {
                owns(key) && !layout(app).iter().any(|(shown, ..)| shown == key)
            });
            if app.store.open && app.route.modal.is_empty() && gone {
                if app.store.state.details().is_some() {
                    app.focus.focus(INSTALL);
                } else if app.store.state.game.is_some() {
                    app.focus.focus(game::first(app));
                } else {
                    app.focus.focus(ALL);
                    app.store.settling = true;
                    settle(app);
                }
            }
            return Task::batch([task, pump(app)]);
        }
    }
    pump(app)
}

pub fn subscription(app: &App) -> Option<iced::Subscription<Message>> {
    polls(app).then(|| iced::time::every(POLL).map(|_| Message::Store(Msg::Poll)))
}

fn polls(app: &App) -> bool {
    app.store.open && app.store.state.refreshing
}

pub fn text_field(app: &App, key: &str) -> Option<crate::osk::Field> {
    (key == SEARCH && app.store.open && app.store.finding).then(|| crate::osk::Field {
        value: app.store.state.choice().query.clone(),
        secure: false,
        lines: false,
        input: Box::new(|q| Message::Store(Msg::Query(q))),
        submit: Some(Message::Store(Msg::Submit)),
    })
}

/// The list's controls, or the one action of an empty or failed listing.
fn body_keys(app: &App) -> Vec<String> {
    let state = &app.store.state;
    if state.waiting() || place::nothing(app) {
        return Vec::new();
    }
    if state.failed.is_some() || state.items.as_ref().is_none_or(Vec::is_empty) {
        return vec![ACTION.into()];
    }
    let list = place::list(app, &geometry(app)).into_iter();
    list.map(|(key, ..)| key).collect()
}

fn source_ids(item: &Value) -> Vec<(String, String)> {
    let sources = item["sources"].as_array().map_or(&[][..], Vec::as_slice);
    if sources.len() < 2 {
        return Vec::new();
    }
    let pair = |s: &Value| (string(&s["id"]), string(&s["name"]));
    sources.iter().map(pair).collect()
}

fn layout(app: &App) -> Vec<(String, Rect, &'static str)> {
    let g = geometry(app);
    let mut out = Vec::new();
    let state = &app.store.state;
    let top = tokens::WINDOW_CHROME_HEIGHT + tokens::SPACE_6;
    let back = Rect::new(g.inset, top, tokens::TOOL_SIZE, tokens::TOOL_SIZE);
    if let Some(item) = state.details() {
        out.push((BACK.to_owned(), back, "extstore-bar"));
        if state.reading.is_some() {
            return out;
        }
        // One column in reading order.
        let keys = std::iter::once(INSTALL.to_owned()).chain(recomp::keys(app, item));
        let top = top + tokens::TOOL_SIZE + tokens::SPACE_4;
        for (i, key) in keys.enumerate() {
            let y = top + i as f32 * tokens::ROW_HEIGHT;
            let rect = Rect::new(g.inset, y, g.width, tokens::BUTTON_HEIGHT);
            out.push((key, rect, "extstore-details"));
        }
        return out;
    }
    if state.game.is_some() {
        out.push((BACK.to_owned(), back, "extstore-bar"));
        out.extend(game::layout(app));
        return out;
    }
    out.extend(front::layout(app));
    let keys = body_keys(app);
    if keys.first().is_some_and(|key| key == ACTION) {
        let rect = Rect::new(g.inset, g.top, g.width, tokens::BUTTON_HEIGHT);
        out.push((ACTION.into(), rect, "extstore-grid"));
    } else {
        out.extend(place::list(app, &g));
    }
    if app.store.filters {
        out.extend(filter::layout(app));
    }
    out
}

pub fn items(app: &App, items: &mut Vec<Item>, groups: &mut HashMap<String, GroupInfo>) {
    for (order, (name, layout)) in (1..).zip([
        ("extstore-bar", Layout::Row),
        ("extstore-categories", Layout::Row),
        ("extstore-grid", Layout::Grid),
        ("extstore-filters", Layout::Grid),
        ("extstore-recomps", Layout::Grid),
        ("extstore-ways", Layout::Row),
        ("extstore-details", Layout::List),
    ]) {
        groups.insert(name.into(), GroupInfo { layout, order });
    }
    items.extend(layout(app).into_iter().map(|(key, rect, group)| {
        if key == BACK {
            return ui::button::back_item(key, rect);
        }
        Item::new(key, rect).in_group(group)
    }));
}

/// The focused control of the list scrolls into view.
pub fn focus_moved(app: &mut App) -> Task<Message> {
    if !app.store.open {
        return Task::none();
    }
    let focused = app.focus.focused.clone().unwrap_or_default();
    if focused != ALL {
        app.store.settling = false;
    }
    app.help.clear();
    if app.input.mode == InputMode::Mouse || focused == SEARCH {
        return Task::none();
    }
    // Typing ends when focus leaves the search.
    let blur = operation::focus("none");
    // A game's page and an entry's follow their focus by themselves.
    if !on_listing(app) {
        return blur;
    }
    Task::batch([blur, place::reveal(app, &focused), pump(app)])
}

/// What the footer says the pad's other buttons do here.
pub fn hints(app: &App) -> Vec<(&'static [ui::hints::Control], &'static str)> {
    use ui::hints::Control::{More, Search};
    if !app.store.open || !app.route.modal.is_empty() || !on_listing(app) {
        return Vec::new();
    }
    let mut hints = vec![(&[Search][..], "footer.search")];
    if front::filtered(app) {
        hints.push((&[More], "footer.filters"));
    }
    hints
}

fn send(key: &str) -> Message {
    Message::Store(Msg::Press(key.to_owned()))
}

fn kind_icon(kind: &Value) -> &'static str {
    match kind.as_str() {
        Some("emulator") => "emulators",
        Some("launcher" | "recomp") => "recomps",
        _ => "puzzle",
    }
}

/// What runs on the item, or that it is installed.
/// `state_of` in words; an installed recomp that waits for its owner says what for.
fn state_words(app: &App, item: &Value) -> Option<String> {
    use next::Step::{Choose, Setup, Working};
    match next::of_entry(app, item) {
        Some(step @ (Choose | Setup(_) | Working)) => Some(step.words(app)),
        _ => state_of(app, item).map(|key| i18n::t(app.language, key)),
    }
}

fn state_of(app: &App, item: &Value) -> Option<&'static str> {
    match app.store.state.busy.get(&string(&item["repository"])) {
        Some(Busy::Installing) => Some("extstore.installing"),
        Some(Busy::Checking) => Some("extstore.checking"),
        _ => (item["installed"] == true).then_some("common.installed"),
    }
}

fn title<'a>(words: String, p: Palette) -> Element<'a, Message> {
    let (side, font) = (ui::start(&words), ui::display(&words));
    let words = text(ui::words(words))
        .size(tokens::TYPE_28)
        .align_x(side)
        .font(font)
        .shaping(text::Shaping::Advanced)
        .wrapping(text::Wrapping::WordOrGlyph)
        .color(p.fg);
    crate::accessibility::mark(words.into(), || crate::accessibility::Spec::heading(1))
}

pub fn view(app: &App) -> Element<'_, Message> {
    let p = tokens::DARK;
    let state = &app.store.state;
    let content = match (state.details(), &state.game) {
        (Some(item), _) => recomp::view(app, item, p),
        (None, Some(game)) => game::view(app, game, p),
        (None, None) => front::view(app, p),
    };
    let content = container(content)
        .padding(iced::Padding::default().top(tokens::SPACE_6))
        .width(Length::Fill)
        .height(Length::Fill);
    let depth = 1
        + i32::from(state.choice().mode != Mode::Front)
        + i32::from(state.game.is_some())
        + i32::from(state.details().is_some())
        + i32::from(state.reading.is_some());
    let page = ui::motion::layer(content, ui::motion::Effect::Drill(depth));
    // An entry's page lies on the picture of its game.
    let of = state
        .details()
        .map(|item| string(&item["game"]).trim().to_lowercase());
    match of
        .as_ref()
        .or(state.game.as_ref())
        .and_then(|g| game::backdrop(app, g))
    {
        Some(picture) => iced::widget::stack![picture, page].into(),
        None => page,
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
