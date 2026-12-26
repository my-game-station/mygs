//! The Settings section (`views/Settings.svelte` with `CategoryNav`, `Sections`, `SettingRow`,
//! `ContextPane`, `SearchBox` and `SearchResults`): the home list of categories, then a
//! category's page with the categories on one side, its groups of registry rows, and the
//! focused row's help beside them. About is its own page (`about.rs`). The logic is in
//! `state/settings.rs`; this module runs its requests, lays out the focus items and draws.
pub(crate) mod about;
mod connect;
mod context;
mod dialogs;
mod editor;
pub(crate) mod ext_sources;
mod field;
mod help;
mod home;
pub(crate) mod recomp_changes;
mod runtime;
pub(crate) mod sources;
mod store_panel;
mod versions;
mod workspace;
use crate::i18n::{self, Language, later, tr};
use field::setting_row;
pub mod accounts;
mod pages;

use crate::app::{App, Message, Section};
use crate::bridge;
use crate::focus::{Direction, GroupInfo, Item, Layout, Rect};
use crate::input::InputMode;
use crate::state::settings::{self, Hit, Request, Row, Then};
use crate::tokens::{self, Palette};
use crate::ui;
use iced::widget::{
    Space, container, mouse_area, operation, row, scrollable, scrollable::AbsoluteOffset, text,
};
use iced::{Border, Element, Length, Task};
use mygs_library::settings_registry::Kind;
use serde_json::{Value, json};
use std::collections::HashMap;
use ui::motion::journey::{self, Key, Piece};

const PANE_ID: &str = "settings-pane";
const SEARCH: &str = "settings:search";
/// No category: what a search for the accounts finds.
const ACCOUNTS: &str = "Accounts";
const SUBPAGE_BACK: &str = "settings:subpage-back";
const CATEGORY: &str = "settings:cat:";
const ROW: &str = "settings:row:";
const ADVANCED: &str = "settings:adv:";
const HIT: &str = "settings:hit:";

#[derive(Clone)]
pub enum Msg {
    Source(sources::Gesture),
    Edit(crate::state::settings_pages::editor::Action),
    FieldStep(String, i64),
    StoreOrder(isize),
    SectionReady(u64),
    Picked(Option<String>, String, usize, Result<Value, Value>),
    Due(u64),
    Poll,
    RefreshPage,
    StorePage(String, Result<Value, Value>),
    Dialog(u64, &'static str, Result<Value, Value>),
    Reply(Then, Result<Value, Value>),
    /// A click on a control by its focus key.
    Press(String),
    /// The mouse's step arrows on a row.
    Step(String, i64),
    Query(String),
    RailScroll(f32),
    HomeScroll(f32),
    PaneScroll(f32),
    ScrollFrame(std::time::Instant),
    Slider(String, i64),
    Draft(String, String),
    OskDraft(String, String),
    FinishSecret(String),
    Submit(String),
    /// A key typed into a page's key field, and Enter in it.
    Secret(String, String),
    SubmitSecret(String),
}

// Messages can include passwords, API keys and extension drafts.
impl std::fmt::Debug for Msg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::mem::discriminant(self).fmt(f)
    }
}

/// The Settings section is the screen.
pub fn on_page(app: &App) -> bool {
    app.route.section == Section::Settings && app.route.selected.is_none()
}

pub fn owns(key: &str) -> bool {
    key.starts_with("settings:")
}

#[cfg(test)]
thread_local! {
    /// Test support: the page reads and writes sent, for `settle` to answer.
    static SENT: std::cell::RefCell<Vec<Request>> = const { std::cell::RefCell::new(Vec::new()) };
    /// Test support: the name of every call this page sent.
    static CALLS: std::cell::RefCell<Vec<&'static str>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn run(requests: Vec<Request>) -> Task<Message> {
    #[cfg(test)]
    CALLS.with(|calls| calls.borrow_mut().extend(requests.iter().map(|r| r.op)));
    #[cfg(test)]
    SENT.with(|sent| {
        let pages = requests
            .iter()
            .filter(|r| r.op.starts_with("settings.page."));
        sent.borrow_mut().extend(pages.cloned());
    });
    Task::batch(requests.into_iter().map(|r| {
        let then = r.then;
        Task::perform(bridge::call(r.op, r.payload), move |result| {
            Message::Settings(Msg::Reply(then.clone(), result))
        })
    }))
}

/// Runs page reads made outside Settings (the palette's).
pub fn read(requests: Vec<Request>) -> Task<Message> {
    run(requests)
}

fn row_key(key: &str) -> String {
    format!("{ROW}{key}")
}

/// A group's name in the app language (`GROUP`), else its id.
pub fn group_label(language: Language, group: &str) -> String {
    let key = format!("group.{group}");
    let label = i18n::t(language, &key);
    if label == key {
        group.to_owned()
    } else {
        label
    }
}

pub fn category_label(language: Language, category: &str) -> String {
    settings::CATEGORIES
        .iter()
        .find(|(name, _)| *name == category)
        .map_or_else(
            || tr(ACCOUNTS).to_owned(),
            |(_, key)| i18n::t(language, key),
        )
}

fn category_icon(category: &str) -> &'static str {
    match category {
        "Appearance" => "palette",
        "Picture" => "monitor",
        "Compatibility" => "wrench",
        "Downloads" => "download",
        "Streaming" => "radio",
        "Input" => "gamepad-2",
        "Hosting" => "server",
        "Extensions" => "package",
        "Game information" => "library",
        _ => "info",
    }
}

/// A row's label and value in the app language (`settingText`).
fn label_of(language: Language, row: &Row) -> String {
    i18n::setting_text(language, &row.key, &row.label)
}

fn display_of(language: Language, row: &Row) -> String {
    match row.choices.iter().find(|(v, _)| *v == row.value) {
        Some((value, label)) => {
            let id = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned);
            i18n::setting_text(language, &format!("{}={id}", row.key), label)
        }
        None => row.display(),
    }
}

fn hits(app: &App) -> Vec<Hit> {
    let language = app.language;
    let mut results = app.settings_page.search(
        &app.settings_page.query,
        &app.settings,
        app.library.local_available,
        |g| group_label(language, g),
    );
    let query = i18n::searched(app.settings_page.query.trim());
    if !query.is_empty()
        && let Some(d) = &app.settings_page.pages.detail
    {
        let mut info = d.clone();
        info.info = true;
        let mut pages = app.settings_page.pages.clone();
        pages.detail = Some(info);
        for block in pages.visible_blocks("Extensions") {
            for line in block.lines {
                if i18n::searched(&line.label).contains(&query) {
                    results.push(Hit {
                        category: "Extensions",
                        key: line.key,
                        group: tr("About").into(),
                        label: line.label,
                        advanced: false,
                    });
                }
            }
        }
    }
    for (i, label) in [
        (about::OWN_LICENSE, later("MyGS license")),
        (0, later("Built with")),
        (0, later("Version")),
    ] {
        if !query.is_empty()
            && i18n::searched(&["About", label, tr("About"), tr(label)].join(" ")).contains(&query)
        {
            results.push(Hit {
                category: "About",
                group: tr("About MyGS").into(),
                key: format!("{}{i}", about::PREFIX),
                label: tr(label).into(),
                advanced: false,
            });
        }
    }
    // They stand in the bar at the top; who looks for them here is led there.
    if query.chars().count() >= 3
        && ["accounts", tr("Accounts"), tr("Sign in"), tr("Sign out")]
            .iter()
            .any(|name| i18n::searched(name).starts_with(&query))
    {
        results.push(Hit {
            category: ACCOUNTS,
            group: tr("Sign in").into(),
            key: String::new(),
            label: tr("Accounts").into(),
            advanced: false,
        });
    }
    if query.chars().count() >= 3
        && ["diagnostics", tr("Diagnostics")]
            .iter()
            .any(|name| i18n::searched(name).starts_with(&query))
    {
        results.push(Hit {
            category: "About",
            group: tr("About MyGS").into(),
            key: "about.diagnostics".into(),
            label: tr("Diagnostics").into(),
            advanced: false,
        });
    }
    results
}

fn searching(app: &App) -> bool {
    !app.settings_page.query.trim().is_empty()
}

mod layout;
pub use layout::items;
use layout::{layout, top};

/// The focus key of the rail's open entry: an extension, or a category.
fn rail_key(app: &App) -> Option<String> {
    let category = app.settings_page.category?;
    let detail = app.settings_page.pages.detail.as_ref();
    Some(match detail.filter(|_| category == "Extensions") {
        Some(extension) => format!("{}{}", workspace::EXTENSION, extension.id),
        None => format!("{CATEGORY}{category}"),
    })
}

/// The first control of the open page, else its entry on the rail.
fn focus_first(app: &mut App) {
    let keys = layout(app);
    let first = keys
        .iter()
        .find(|(k, ..)| {
            // About opens at its top: its only controls are the licences near the end.
            k.starts_with(ROW) || k.starts_with(ADVANCED) || k.starts_with(pages::PAGE)
        })
        .map(|(k, ..)| k.clone());
    // Nothing to land on yet: the open entry of the rail holds the focus until there is.
    app.settings_page.waiting_for_focus = app.settings_page.category.filter(|_| first.is_none());
    let first = first.or_else(|| rail_key(app));
    if let Some(key) = first {
        app.focus.focus(key);
    }
}

/// A search hit, or the palette's setting: its category and Advanced page, focus on its row.
pub fn open_hit(app: &mut App, hit: &settings::Hit) -> Task<Message> {
    if hit.key == "about.diagnostics" {
        return crate::views::dialogs::app::diagnostics(app);
    }
    if hit.category == ACCOUNTS {
        return accounts::show(app);
    }
    if hit.category == "Extensions"
        && hit.key.starts_with("meta:")
        && let Some(d) = &mut app.settings_page.pages.detail
    {
        app.settings_page.query.clear();
        d.info = true;
        app.focus.focus(pages::key(&hit.key));
        return Task::none();
    }
    let requests = app.settings_page.open_hit(hit, &app.settings);
    if hit.key.starts_with(about::PREFIX) {
        app.focus.focus(hit.key.clone());
    } else if hit.key == "storage.default_location" {
        app.focus.focus(pages::key("loc:to"));
    } else if hit.key == "compatibility.umu_executable" {
        app.focus.focus(pages::key("exec:umu"));
    } else if hit.key == "compatibility.custom_runtimes" {
        app.focus.focus(pages::key("exec:add"));
    } else if hit.key.is_empty() {
        focus_first(app);
    } else {
        app.focus.focus(row_key(&hit.key));
    }
    run(requests)
}

/// Settings past its home list, so that a category can open.
pub fn enter(app: &mut App) {
    app.go(Section::Settings);
    app.route.settings_home = false;
    app.settings_page.subpage = None;
    app.settings_page.query.clear();
}

/// Settings open at this category, from anywhere in the app.
pub fn open_at(app: &mut App, category: &'static str) -> Task<Message> {
    enter(app);
    choose(app, category)
}

pub fn choose(app: &mut App, category: &'static str) -> Task<Message> {
    let requests = app.settings_page.choose(category, &app.settings);
    focus_first(app);
    // screen.svelte.ts initially lands on the rail while these pages load.
    // A cached reply can have already supplied the first pane control.
    let rail = if matches!(
        category,
        "Hosting" | "Extensions" | "Compatibility" | "Downloads" | "Game information"
    ) {
        workspace::reveal_rail(app, &format!("{CATEGORY}{category}"))
    } else {
        Task::none()
    };
    Task::batch([run(requests), rail, focus_moved(app)])
}

/// A row's new value: shown at once and sent; the app follows once the host took it.
fn change(app: &mut App, key: &str, value: Value) -> Task<Message> {
    let Some(request) = app.settings_page.change(key, value, &app.settings) else {
        return Task::none();
    };
    let delay = app
        .settings_page
        .find(key, &app.settings)
        .is_some_and(|r| matches!(r.kind, Kind::Stepper | Kind::Text));
    write(app, request, delay)
}
fn write(app: &mut App, request: Request, delay: bool) -> Task<Message> {
    let page = &mut app.settings_page;
    match page.delayed.schedule(request, delay, &page.saves) {
        Ok(r) => run(page.send(r, &app.settings).into_iter().collect()),
        Err(id) => Task::perform(
            async { tokio::time::sleep(settings::DELAY).await },
            move |_| Message::Settings(Msg::Due(id)),
        ),
    }
}
pub fn navigate_store_order(app: &mut App, action: &str) -> Option<Task<Message>> {
    if !on_page(app) || !app.route.modal.is_empty() {
        return None;
    }
    editor::navigate_order(app, action)
}

pub fn subscription(app: &App) -> Option<iced::Subscription<Message>> {
    if !on_page(app) {
        return None;
    }
    let changes =
        iced::time::every(std::time::Duration::from_secs(3)).map(|_| Message::Settings(Msg::Poll));
    let page = &app.settings_page;
    let changes = if page.glide.is_some() {
        iced::Subscription::batch([
            changes,
            iced::window::frames().map(|now| Message::Settings(Msg::ScrollFrame(now))),
        ])
    } else {
        changes
    };
    let changes = if page.category == Some("Game information")
        && app.route.modal.is_empty()
        && !page.pages.advanced_sources
        && !searching(app)
    {
        iced::Subscription::batch([changes, sources::subscription()])
    } else {
        changes
    };
    let changes = if page
        .pages
        .editor
        .as_ref()
        .is_some_and(crate::state::settings_pages::editor::Editor::store_orderable)
    {
        iced::Subscription::batch([changes, iced::event::listen_with(editor::listen)])
    } else {
        changes
    };
    let interval = match page.category {
        Some("Compatibility") if page.pages.versions.as_deref() == Some("advanced") => 1500,
        Some("Compatibility") => 4000,
        Some("Game information")
            if page
                .pages
                .metadata
                .as_ref()
                .is_some_and(|m| m["pass"]["running"] == true) =>
        {
            2000
        }
        _ => return Some(changes),
    };
    Some(iced::Subscription::batch([
        changes,
        iced::time::every(std::time::Duration::from_millis(interval))
            .map(|_| Message::Settings(Msg::RefreshPage)),
    ]))
}

/// A or Enter, or a click, on one of the page's controls.
pub fn confirm(app: &mut App, key: &str) -> Option<Task<Message>> {
    if key.starts_with(about::PREFIX) {
        return about::confirm(app, key);
    }
    if app.settings_page.pages.order.picked.is_some() && key.starts_with("settings:page:src:on:") {
        return Some(run(app.settings_page.pages.drop_source(true)));
    }
    if key == "settings:page:src:advanced" {
        app.settings_page.pages.advanced_sources = true;
        focus_first(app);
        return Some(Task::none());
    }
    if let Some(k) = key.strip_prefix("settings:page:src:")
        && app
            .settings_page
            .pages
            .visible_blocks("Game information")
            .into_iter()
            .flat_map(|b| b.lines)
            .any(|r| r.key == format!("src:{k}") && !r.enabled)
    {
        return Some(Task::none());
    }
    if key == versions::UPDATE
        && (!on_page(app)
            || crate::focus::unread(app.settings_page.update_since, recomp_changes::now(app)))
    {
        // What it would install is not on screen, or came only now where Version was.
        return Some(Task::none());
    }
    if let Some(t) = dialogs::confirm(app, key) {
        return Some(t);
    }
    if let Some(task) = editor::enter(app, key) {
        return Some(task);
    }
    if key.starts_with(store_panel::PREFIX) {
        return store_panel::action(app, key, 0, false);
    }
    if key == SEARCH {
        return Some(operation::focus(SEARCH));
    }
    if key == SUBPAGE_BACK || key == workspace::RAIL_BACK {
        back(app);
        return Some(Task::none());
    }
    if let Some(id) = key.strip_prefix(workspace::EXTENSION) {
        if !workspace::extension_entries(app).any(|(other, _)| other == id) {
            return None;
        }
        let page = &mut app.settings_page;
        page.pages.editor = None;
        page.pane_scroll = 0.;
        page.query.clear();
        let requests = page.pages.extension_action(&format!("extension:{id}"), 0)?;
        focus_first(app);
        return Some(Task::batch([run(requests), focus_moved(app)]));
    }
    if let Some(name) = key.strip_prefix(CATEGORY) {
        let category = settings::CATEGORIES.iter().find(|(c, _)| *c == name)?.0;
        return Some(choose(app, category));
    }
    if let Some(group) = key.strip_prefix(ADVANCED) {
        app.settings_page.subpage = Some(group.to_owned());
        focus_first(app);
        return Some(Task::none());
    }
    if let Some(at) = key.strip_prefix(HIT) {
        let hit = hits(app).into_iter().nth(at.parse().ok()?)?;
        return Some(open_hit(app, &hit));
    }
    if let Some(line) = key.strip_prefix(pages::PAGE) {
        let category = app.settings_page.category?;
        let pages = &mut app.settings_page.pages;
        if pages
            .find(category, line)
            .is_some_and(|l| l.kind == crate::state::settings_pages::Kind::Secret)
        {
            return Some(operation::focus(key.to_owned()));
        }
        if line == "tools:advanced" {
            app.settings_page.pages.versions = Some("advanced".into());
            focus_first(app);
            return Some(run(crate::state::settings_pages::compat::advanced()));
        }
        let requests = pages.press(category, line);
        if line.starts_with("versions:") && pages.versions.is_some() {
            app.settings_page.versions_return = Some(app.settings_page.pane_scroll);
            app.settings_page.pane_scroll = 0.;
            app.settings_page.glide = None;
            focus_first(app);
            return Some(Task::batch([
                run(requests),
                operation::scroll_to(PANE_ID, offset(0.)),
            ]));
        }
        if line.starts_with("versions:") || line.starts_with("extension:") {
            focus_first(app);
        }
        return Some(run(requests));
    }
    let setting = key.strip_prefix(ROW)?;
    let row = app.settings_page.find(setting, &app.settings)?;
    if row.editable() && row.kind == Kind::Choice && !row.segmented() && !row.choices.is_empty() {
        dialogs::open_choice(app, key, &row);
        return Some(Task::none());
    }
    if row.editable() && matches!(row.kind, Kind::Stepper | Kind::Number | Kind::Port) {
        if app.settings_page.expanded.as_deref() == Some(setting) {
            if matches!(row.kind, Kind::Port | Kind::Number) {
                return Some(update(app, Msg::Submit(setting.to_owned())));
            }
            app.settings_page.expanded = None;
        } else {
            app.settings_page.expanded = Some(setting.to_owned());
            if matches!(row.kind, Kind::Port | Kind::Number) {
                app.settings_page
                    .drafts
                    .insert(setting.to_owned(), row.value.to_string());
                return Some(operation::focus(row_key(setting)));
            }
        }
        return Some(Task::none());
    }
    if row.typed() {
        return Some(operation::focus(row_key(setting)));
    }
    let value = row.pressed()?;
    Some(change(app, setting, value))
}

/// The window of Settings that is open.
pub(crate) fn window(app: &App) -> Option<crate::views::window::Sheet> {
    dialogs::sheet(app).or_else(|| accounts::sheet(app))
}
/// The open list of a row.
pub(crate) fn list(app: &App) -> Option<Element<'_, Message>> {
    dialogs::overlay(app)
}

/// The search box, a row's text field or a page's key field, for the on-screen keyboard.
pub fn text_field(app: &App, key: &str) -> Option<crate::osk::Field> {
    use crate::osk::Field;
    if let Some(field) = editor::field(app, key) {
        return Some(field);
    }
    if let Some(field) = dialogs::text_field(app, key) {
        return Some(field);
    }
    if key == SEARCH {
        return Some(Field {
            value: app.settings_page.query.clone(),
            secure: false,
            lines: false,
            input: Box::new(|q| Message::Settings(Msg::Query(q))),
            submit: None,
        });
    }
    if let Some(line) = key.strip_prefix(pages::PAGE) {
        let category = app.settings_page.category?;
        let found = app.settings_page.pages.find(category, line)?;
        if found.kind != crate::state::settings_pages::Kind::Secret || !found.enabled {
            return None;
        }
        let setting = line.to_owned();
        return Some(Field {
            value: app
                .settings_page
                .pages
                .secrets
                .0
                .get(line)
                .cloned()
                .unwrap_or_default(),
            secure: true,
            lines: false,
            input: Box::new(move |v| Message::Settings(Msg::Secret(setting.clone(), v))),
            submit: Some(Message::Settings(Msg::SubmitSecret(line.to_owned()))),
        });
    }
    let setting = key.strip_prefix(ROW)?;
    let row = app.settings_page.find(setting, &app.settings)?;
    if !row.typed() && !(row.kind == Kind::Number && row.editable()) {
        return None;
    }
    let value = app
        .settings_page
        .drafts
        .get(setting)
        .cloned()
        .unwrap_or_else(|| {
            if matches!(row.kind, Kind::Port | Kind::Number) {
                row.value.to_string()
            } else {
                row.display()
            }
        });
    if matches!(row.kind, Kind::Number | Kind::Port)
        && app.settings_page.expanded.as_deref() == Some(setting)
        && app.typing.is_none()
    {
        return None;
    }
    let draft = setting.to_owned();
    Some(Field {
        value,
        secure: false,
        lines: false,
        input: Box::new(move |v| Message::Settings(Msg::OskDraft(draft.clone(), v))),
        submit: Some(Message::Settings(Msg::Submit(setting.to_owned()))),
    })
}

/// Left and Right on a row that steps (`adjustFocusedControl`); otherwise focus moves.
pub fn step(app: &mut App, direction: Direction) -> Option<Task<Message>> {
    if let Some(task) = recomp_changes::step(app, direction) {
        return Some(task);
    }
    if !on_page(app) || !app.route.modal.is_empty() {
        return None;
    }
    if let Some(k) = app.focus.focused.as_deref()
        && let Some(next) = match (k, direction) {
            ("settings:page:ext:update", Direction::Right) => Some("ext:skip"),
            ("settings:page:ext:skip", Direction::Left) => Some("ext:update"),
            _ => None,
        }
    {
        app.focus.focus(pages::key(next));
        return Some(Task::none());
    }
    if let Some(key) = ext_sources::step(app, direction) {
        app.focus.focus(key);
        return Some(Task::none());
    }
    if let Some(task) = runtime::step(app, direction) {
        return Some(task);
    }
    if let Some(task) = editor::step(app, direction) {
        return Some(task);
    }
    if app.settings_page.pages.order.picked.is_some() {
        match direction {
            Direction::Up => app.settings_page.pages.move_source(-1),
            Direction::Down => app.settings_page.pages.move_source(1),
            _ => {}
        }
        return Some(Task::none());
    }
    let delta = i64::from(ui::steps(direction)?);
    if let Some(k) = app
        .focus
        .focused
        .as_deref()?
        .strip_prefix(pages::PAGE)
        .filter(|s| s.starts_with("extension-field:"))
    {
        return Some(run(app
            .settings_page
            .pages
            .extension_action(k, delta)
            .unwrap_or_default()));
    }
    if let Some(key) = app
        .focus
        .focused
        .clone()
        .filter(|k| k.starts_with(store_panel::PREFIX))
    {
        return store_panel::action(app, &key, delta, false);
    }
    let key = app.focus.focused.as_deref()?.strip_prefix(ROW)?.to_owned();
    let row = app.settings_page.find(&key, &app.settings)?;
    if row.kind == Kind::Switch && row.editable() {
        return Some(if row.value == (delta > 0) {
            Task::none()
        } else {
            change(app, &key, json!(delta > 0))
        });
    }
    if !matches!(row.kind, Kind::Choice | Kind::Stepper | Kind::Number) || !row.editable() {
        return None;
    }
    // A row that steps keeps Left and Right even at its ends.
    Some(
        row.stepped(delta)
            .map_or_else(Task::none, |v| change(app, &key, v)),
    )
}

pub fn close_row(app: &mut App) -> bool {
    if !on_page(app) || !app.route.modal.is_empty() {
        return false;
    }
    if let Some(key) = app.settings_page.expanded.take() {
        app.settings_page.errors.remove(&key);
        app.settings_page.drafts.remove(&key);
        return true;
    }
    false
}

/// Back inside Settings: search, then the Advanced page, then the category. Focus returns to
/// what opened the layer that closed. `false` at the home list.
pub fn back(app: &mut App) -> bool {
    if versions::back(app) || dialogs::close(app) {
        return true;
    }
    if !on_page(app) || !app.route.modal.is_empty() {
        return false;
    }
    if app.settings_page.pages.order.picked.is_some() {
        let req = app.settings_page.pages.drop_source(true);
        app.settings_page.pending_order = req;
        return true;
    }
    if editor::close(app) {
        return true;
    }
    if let Some(d) = &mut app.settings_page.pages.detail
        && d.info
        && app.settings_page.query.is_empty()
    {
        d.info = false;
        app.focus.focus(pages::key("extension-info"));
        return true;
    }
    if app.settings_page.query.is_empty()
        && let Some(d) = app.settings_page.pages.detail.take()
    {
        app.focus.focus(pages::key(&format!("extension:{}", d.id)));
        return true;
    }
    if app.settings_page.pages.advanced_sources {
        app.settings_page.pages.advanced_sources = false;
        app.focus.focus(pages::key("src:advanced"));
        return true;
    }
    if close_row(app) {
        return true;
    }
    let page = &app.settings_page;
    if page.category == Some("Compatibility")
        && let Some(kind) = app.settings_page.pages.versions.take()
    {
        if let Some(y) = app.settings_page.versions_return.take() {
            app.settings_page.glide = None;
            app.settings_page.pane_scroll = y;
        }
        let target = if kind == "advanced" {
            "tools:advanced".into()
        } else if kind == app.settings_page.pages.compat.automatic() {
            "versions:proton".into()
        } else {
            format!("versions:{kind}")
        };
        app.focus.focus(pages::key(&target));
        return true;
    }
    let page = &app.settings_page;
    let (subpage, category, query) = (page.subpage.clone(), page.category, !page.query.is_empty());
    if !app.settings_page.back() {
        return false;
    }
    let target = if query {
        Some(SEARCH.to_owned())
    } else if let Some(group) = subpage {
        Some(if category == Some("Compatibility") {
            pages::key("tools:advanced")
        } else {
            format!("{ADVANCED}{group}")
        })
    } else {
        category.map(|c| format!("{CATEGORY}{c}"))
    };
    if let Some(key) = target {
        app.focus.focus(key);
    }
    true
}

/// LT and RT walk the categories (`previous-settings`, `next-settings`).
pub fn screen_action(app: &mut App, action: &str) -> Option<Task<Message>> {
    if action == "menu" {
        if let Some(id) = app
            .focus
            .focused
            .as_deref()
            .and_then(|k| k.strip_prefix("settings:page:src:on:"))
            && app.route.modal.is_empty()
            && app.settings_page.pages.pick_source(id)
        {
            return Some(Task::none());
        }
        return None;
    }
    let delta = match action {
        "previous-settings" | "prev-settings" => -1,
        "next-settings" => 1,
        _ => return None,
    };
    if !on_page(app) || !app.route.modal.is_empty() {
        return None;
    }
    let requests = app
        .settings_page
        .cycle(delta, app.library.local_available, &app.settings);
    focus_first(app);
    Some(run(requests))
}

/// The search key (`/`, the pad's search) puts the cursor in the search box.
pub fn open_search(app: &mut App) -> Task<Message> {
    app.focus.focus(SEARCH);
    operation::focus(SEARCH)
}

/// Entering Settings from the nav opens its home list (`settingsHome`).
pub fn sync(app: &mut App) -> Task<Message> {
    keep_focus(app);
    about::sync_focus(app);
    recomp_changes::sync(app);
    ext_sources::sync(app);
    versions::sync(app);
    if app.route.modal != dialogs::MODAL {
        // Another window can take its place without closing it.
        let typed = &mut app.settings_page.pages.secrets.0;
        typed.retain(|key, _| !key.starts_with(connect::FIELD));
    }
    if !app.settings_page.pending_order.is_empty() {
        return run(std::mem::take(&mut app.settings_page.pending_order));
    }
    if app
        .settings_page
        .expanded
        .as_deref()
        .is_some_and(|k| !on_page(app) || app.focus.focused.as_deref() != Some(&row_key(k)))
        && app.route.modal.is_empty()
        && let Some(key) = app.settings_page.expanded.take()
    {
        if app
            .settings_page
            .find(&key, &app.settings)
            .is_some_and(|r| matches!(r.kind, Kind::Number | Kind::Port))
            && let Some(request) = app.settings_page.submit(&key, &app.settings)
        {
            return write(app, request, false);
        }
        app.settings_page.drafts.remove(&key);
    }
    if let Some(waiting) = app.settings_page.waiting_for_focus {
        if !on_page(app)
            || app.settings_page.category != Some(waiting)
            || app.focus.focused != rail_key(app)
            || !app.route.modal.is_empty()
        {
            app.settings_page.waiting_for_focus = None;
        } else if layout(app)
            .iter()
            .any(|(_, _, group)| *group == "settings-pane")
        {
            focus_first(app);
        }
    }
    if on_page(app) && app.route.settings_home {
        app.route.settings_home = false;
        app.settings_page.home_scroll = 0.;
        app.settings_page.rail_scroll = 0.;
        app.settings_page.glide = None;
        app.settings_page.category = None;
        app.settings_page.subpage = None;
        app.settings_page.query.clear();
        if let Some(first) = settings::shown_categories(app.library.local_available).first() {
            app.focus.focus(format!("{CATEGORY}{first}"));
        }
    }
    if on_page(app) != app.settings_page.changes.mounted {
        app.settings_page.changes.mounted = on_page(app);
        if on_page(app) {
            return update(app, Msg::Poll);
        }
    }
    Task::none()
}

/// Focus goes to what stands where its row was: a reply took the row away, or a window gives
/// focus back to one that went while it was open.
fn keep_focus(app: &mut App) {
    let focused = app.focus.focused.as_deref().unwrap_or_default();
    let line = focused.strip_prefix(pages::PAGE).unwrap_or_default();
    let next = if line == "download:proton" {
        // Once a Proton is there, its row chooses the version instead of downloading one.
        row_key("compatibility.default_runtime")
    } else if let Some(source) = line
        .strip_prefix("src:clear:")
        .or_else(|| line.strip_prefix("src:test:"))
    {
        pages::key(&format!("src:replace:{source}"))
    } else if line.starts_with("copy:rm:") {
        // A deleted copy: the first one left, else the row above the group.
        let mut rows = layout(app).into_iter().map(|(key, ..)| key);
        rows.find(|key| key.starts_with(&pages::key("copy:rm:")))
            .unwrap_or_else(|| pages::key("loc:add"))
    } else {
        return;
    };
    let shown = layout(app);
    let has = |key: &str| shown.iter().any(|(k, ..)| k == key);
    if app.route.modal.is_empty() && !has(focused) && has(&next) {
        app.focus.focus(next);
    }
}

mod events;
pub use events::update;

/// The footer's help line follows the focused row; the pane scrolls it into view.
pub fn focus_moved(app: &mut App) -> Task<Message> {
    if !on_page(app) {
        return Task::none();
    }
    let focused = app.focus.focused.clone().unwrap_or_default();
    // A served row's help sits in the context pane; the footer has a device stream row's.
    app.help = focused
        .strip_prefix(ROW)
        .filter(|k| k.starts_with("peer:"))
        .and_then(|k| app.settings_page.find(k, &app.settings))
        .and_then(|r| r.help)
        .or_else(|| runtime::help(app, &focused))
        .unwrap_or_default();
    if app.input.mode == InputMode::Mouse {
        return Task::none();
    }
    if app.settings_page.category.is_none()
        && focused.starts_with(CATEGORY)
        && let Some((_, rect, _)) = layout(app).into_iter().find(|(k, ..)| *k == focused)
    {
        // The glow of a card keeps its room above and below.
        let body_top = top() + tokens::TOOL_SIZE + tokens::HOME_SEARCH_GAP;
        let available = app.window_size.height - body_top - tokens::FOOTER_HEIGHT - tokens::SPACE_5;
        let start = rect.top - body_top;
        let current = app.settings_page.home_scroll;
        let end = start + rect.height;
        let count = settings::shown_categories(app.library.local_available).len();
        let extent = count as f32 * (tokens::CATEGORY_HEIGHT + tokens::CATEGORY_GAP)
            - tokens::CATEGORY_GAP
            + 2. * tokens::HOME_CARD_INSET;
        // Native browser focus centres a completely hidden Tab target.
        // Directional navigation uses nearest-edge travel even offscreen.
        let y = if app.input.mode == InputMode::Keyboard
            && (start >= current + available || end <= current)
        {
            ((start + end - available) / 2.).clamp(0., (extent - available).max(0.))
        } else {
            crate::ui::scroll::nearest(current, available, start, end)
        };
        return reveal(app, y);
    }
    if focused.starts_with(CATEGORY) || focused.starts_with(workspace::EXTENSION) {
        let rail = workspace::reveal_rail(app, &focused);
        if app.settings_page.category == Some("About") {
            // Back from its licences: its text is above them.
            return Task::batch([rail, operation::scroll_to(PANE_ID, offset(0.))]);
        }
        return rail;
    }
    if about::is_update(&focused) {
        return operation::scroll_to(PANE_ID, offset(0.));
    }
    if focused.starts_with(about::PREFIX) {
        return operation::snap_to_end(PANE_ID);
    }
    if !focused.starts_with(ROW)
        && !focused.starts_with("settings:edit:")
        && !focused.starts_with(ADVANCED)
        && !focused.starts_with(pages::PAGE)
    {
        return Task::none();
    }
    let available = app.window_size.height - top() - tokens::FOOTER_HEIGHT;
    let shown = layout(app);
    let Some((_, rect, _)) = shown.iter().find(|(k, ..)| *k == focused) else {
        return Task::none();
    };
    let mut rect = *rect;
    // An open editor comes into view as a whole where it has room.
    let mut controls = shown
        .iter()
        .filter(|(k, ..)| k.starts_with("settings:edit:"));
    if focused.starts_with("settings:edit:")
        && let (Some(first), Some(last)) = (controls.next(), controls.next_back())
    {
        let start = first.1.top - tokens::ROW_HEIGHT;
        let height = last.1.top + last.1.height + tokens::SPACE_8 - start;
        if height <= available {
            (rect.top, rect.height) = (start, height);
        }
    }
    let start = rect.top - top();
    let y = crate::ui::scroll::nearest(
        app.settings_page.pane_scroll,
        available,
        start - tokens::SPACE_2,
        start + rect.height + tokens::SPACE_2,
    );
    reveal(app, y)
}

fn offset(y: f32) -> AbsoluteOffset {
    AbsoluteOffset { x: 0., y }
}

fn reveal(app: &mut App, y: f32) -> Task<Message> {
    let now = std::time::Instant::now();
    let reduced = app.reduced_motion();
    let page = &mut app.settings_page;
    let home = page.category.is_none();
    let target = if home {
        &mut page.home_scroll
    } else {
        &mut page.pane_scroll
    };
    let mut from = *target;
    if let Some((start, old, was_home)) = page.glide
        && home == was_home
    {
        if y == *target && !reduced {
            return Task::none();
        }
        from = crate::ui::scroll::Scroll::new(start, offset(old), offset(*target))
            .sample(now)
            .0
            .y;
    }
    *target = y;
    if reduced || from == y {
        page.glide = None;
        operation::scroll_to(PANE_ID, offset(y))
    } else {
        page.glide = Some((now, from, home));
        Task::none()
    }
}

fn scroll_frame(app: &mut App, now: std::time::Instant) -> Task<Message> {
    let page = &mut app.settings_page;
    let Some((start, from, home)) = page.glide.take() else {
        return Task::none();
    };
    if home != page.category.is_none() {
        return Task::none();
    }
    let to = if home {
        page.home_scroll
    } else {
        page.pane_scroll
    };
    let (value, done) = crate::ui::scroll::Scroll::new(start, offset(from), offset(to)).sample(now);
    if !done {
        page.glide = Some((start, from, home));
    }
    operation::scroll_to(PANE_ID, value)
}

fn lit(app: &App, key: &str) -> bool {
    crate::views::library::lit(app, key)
}

/// A control the pointer can land focus on.
pub(crate) fn hot<'a>(content: Element<'a, Message>, key: &str) -> Element<'a, Message> {
    mouse_area(crate::ui::bound(key, content))
        .on_enter(Message::Hover(key.to_owned()))
        .on_exit(Message::Unhover(key.to_owned()))
        .into()
}

fn press(key: &str) -> Message {
    Message::Settings(Msg::Press(key.to_owned()))
}

fn search_box(app: &App, width: f32, palette: Palette) -> Element<'_, Message> {
    let language = app.language;
    let field = ui::field::input(
        &i18n::t(language, "search.placeholder"),
        &app.settings_page.query,
        false,
        palette,
    )
    .id(SEARCH)
    .on_input(|q| Message::Settings(Msg::Query(q)));
    hot(
        journey::part(
            Key::Search,
            palette.fg,
            ui::search::search(
                field,
                tr("Search settings"),
                &app.settings_page.query,
                width,
                lit(app, SEARCH),
                None,
                palette,
            ),
        ),
        SEARCH,
    )
}

/// Test support: where the pad looks for the rows of the open page. Two controls beside each
/// other share their row's box, so they are left out.
#[cfg(test)]
pub(crate) fn boxes(app: &App) -> Vec<(String, Rect)> {
    let rows = layout(app).into_iter();
    let rows = rows.filter(|(key, _, group)| {
        // "Skip this version" stands in the box of the update's row, as a source's two buttons
        // stand in theirs: the pad goes between them with Left and Right.
        let beside = key == "settings:page:ext:skip" || ext_sources::row_key(key).is_some();
        *group == "settings-pane" && key != SUBPAGE_BACK && !beside
    });
    rows.map(|(key, rect, _)| (key, rect)).collect()
}

/// Test support: the open category's page, served by a test host with `resolved`'s host
/// values (`{values: {key: {value}}}`) and this app's own values.
#[cfg(test)]
pub(crate) fn serve(app: &mut App, resolved: &Value) {
    let Some(page) = app.settings_page.category.and_then(settings::page_id) else {
        return;
    };
    let request = app.settings_page.read(page, &app.settings);
    let reply = settings::testing::Host::from_resolved(resolved).answer(&request);
    let _ = app.update(Message::Settings(Msg::Reply(request.then, Ok(reply))));
}

/// Test support: the page reads and writes sent since the last `settle`, left unanswered.
#[cfg(test)]
pub(crate) fn sent() -> Vec<Request> {
    SENT.with(|sent| sent.borrow().clone())
}

/// Test support: answers every page read and write sent so far with `host`, as the host would.
#[cfg(test)]
pub(crate) fn settle(app: &mut App, host: &mut settings::testing::Host) {
    settle_with(app, |r| Ok(host.answer(r)));
}

/// `settle` with replies from somewhere else, such as the real bridge.
#[cfg(test)]
fn settle_with(app: &mut App, mut answer: impl FnMut(&Request) -> Result<Value, Value>) {
    let due: Vec<Request> = app.settings_page.delayed.take_all();
    for r in due {
        let _ = run(app
            .settings_page
            .send(r, &app.settings)
            .into_iter()
            .collect());
    }
    while let Some(r) = SENT.with(|sent| {
        let mut sent = sent.borrow_mut();
        (!sent.is_empty()).then(|| sent.remove(0))
    }) {
        let reply = answer(&r);
        let _ = app.update(Message::Settings(Msg::Reply(r.then, reply)));
    }
}

/// Test support: every page served by a test host into the cache, as search reads them.
#[cfg(test)]
pub(crate) fn serve_all(app: &mut App) {
    SENT.with(|sent| sent.borrow_mut().clear());
    let mut host = settings::testing::Host::default();
    for r in app.settings_page.read_all(&app.settings) {
        let reply = host.answer(&r);
        let _ = app.update(Message::Settings(Msg::Reply(r.then, Ok(reply))));
    }
}

mod render;
use render::hit_rows;
pub use render::view;
#[cfg(test)]
pub(crate) mod bridge_tests;
#[cfg(test)]
mod tests;
