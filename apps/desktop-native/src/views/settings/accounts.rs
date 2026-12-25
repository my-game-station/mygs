//! The store accounts, which stand in the bar at the top (`shell::accounts`). A on an
//! avatar opens the account's menu: Sign in again when its session ran out, the store's own
//! alternatives, and Sign out, which is asked first. The plus, or Sign in while nobody is,
//! opens the list of the stores without an account; a store there opens its sign-in. The
//! logic is `state/stores.rs`; this module runs its requests and owns the windows' open state.
//! The sign-in window is `views/dialogs/sign_in.rs`.
mod support;
use crate::app::{App, Message};
use crate::bridge;
use crate::focus::{GroupInfo, Item};
use crate::i18n::{tr, tr_with};
use crate::state::dialogs::{answers, choice};
use crate::state::menu::{Item as Entry, Menu};
use crate::state::stores::{self, CardAction, Request, Stores, Then, View};
use crate::ui::cover::Art;
use crate::ui::dialog::{Hold, Kind};
use crate::views::dialogs::sign_in;
use crate::views::window::{Part, Picture, Sheet};
use iced::{Subscription, Task};
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

/// An avatar in the bar, by its store.
pub const CARD: &str = "accounts:card:";
/// The plus in the bar, or Sign in while nobody is.
pub const ADD: &str = "accounts:add";
/// A store in the list of the ones without an account, and what it offers instead.
pub const PICK: &str = "accounts:pick:";
const OTHER: &str = "accounts:other:";
/// The dialog names (`s.modal`).
pub const SIGN_IN: &str = "sign-in";
pub const MENU: &str = "account-menu";
pub const CHOOSE: &str = "account-add";
pub const SIGN_OUT: &str = "sign-out";
const MENU_ITEM: &str = "accounts:menu:";
const KEEP: &str = "accounts:keep";
const CONFIRM: &str = "accounts:sign-out";
const AGAIN: &str = "accounts:again";

pub const STEP_POLL: Duration = Duration::from_millis(1500);
pub const WEB_POLL: Duration = Duration::from_secs(1);
/// The accounts are always in the bar, so they are read again by themselves: soon while a
/// session connects, else now and then for a new name or picture.
const CONNECTING: Duration = Duration::from_secs(5);
const RENEW: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Field {
    User,
    Password,
    Code,
}

#[derive(Clone)]
pub enum Msg {
    Available(Result<Value, Value>),
    Support(u64, Result<Value, Value>),
    Reply(Then, Result<Value, Value>),
    Press(String),
    Typed(Field, String),
    Submit(Field),
    Poll,
    Renew,
    /// The pointer came to the accounts in the bar, or left them.
    Over(bool),
}

/// What the sign-in dialog's fields hold until they are sent. `Debug` never shows them.
#[derive(Clone, Default)]
pub struct Typed {
    pub user: String,
    pub password: String,
    pub code: String,
}

impl std::fmt::Debug for Typed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Typed")
    }
}

/// The accounts, and which of the page's dialogs is open.
#[derive(Default)]
pub struct AccountsPage {
    support: Option<support::Support>,
    available: Vec<Value>,
    pub stores: Stores,
    /// The store whose menu, sign-out question or sign-in is open.
    pub menu: Option<String>,
    pub confirm: Option<String>,
    pub signing_in: Option<String>,
    pub typed: Typed,
    /// The QR code drawn for the current QR step, by its payload.
    pub qr: Option<(String, iced::widget::image::Handle)>,
    /// What the sign-in dialog showed last; a new step moves focus to its first control.
    pub shown: Option<View>,
    /// The list of stores or an account's menu was open at the last sync (opening it reads the
    /// accounts again).
    pub open: bool,
    over: bool,
    /// The accounts' pictures, decoded once, by store and the words they came as.
    pictures: HashMap<String, (String, Option<Art>)>,
}

pub fn owns(key: &str) -> bool {
    key.starts_with("accounts:") || sign_in::owns(key)
}

pub(crate) fn run(requests: Vec<Request>) -> Task<Message> {
    Task::batch(requests.into_iter().map(|r| {
        let then = r.then;
        Task::perform(bridge::call(r.op, r.payload), move |result| {
            Message::Accounts(Msg::Reply(then.clone(), result))
        })
    }))
}

fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// The stores somebody is signed in to, in the host's order.
pub fn signed_in(app: &App) -> Vec<String> {
    let stores = &app.accounts.stores;
    let mut signed = stores.account_stores();
    signed.retain(|e| stores.accounts.get(&e.id).is_some_and(stores::is_signed_in));
    signed.into_iter().map(|e| e.id.clone()).collect()
}

/// Every store has said who is signed in, or why it can't.
pub fn known(app: &App) -> bool {
    let stores = &app.accounts.stores;
    let all = stores.account_stores();
    let answered = |id: &str| stores.accounts.contains_key(id) || !stores.error(id).is_empty();
    !all.is_empty() && all.iter().all(|e| answered(&e.id))
}

/// A store is left to sign in to.
pub fn more(app: &App) -> bool {
    signed_in(app).len() < app.accounts.stores.account_stores().len()
}

/// Three accounts and more lie on each other until somebody goes there.
pub fn stacked(count: usize) -> bool {
    count > 2
}

/// The pointer or the pad is on the accounts.
pub fn spread(app: &App) -> bool {
    let on = |key: String| key.starts_with(CARD) || key == ADD;
    let pointed = app.accounts.over && app.input.mode == crate::input::InputMode::Mouse;
    app.route.modal.is_empty() && (pointed || app.shown_focus().is_some_and(on))
}

/// The accounts as their stores and the support for them stand.
pub fn views(app: &App) -> Vec<stores::AccountView> {
    support::views(app)
}

/// An account's picture.
pub fn picture<'a>(app: &'a App, store: &str) -> Option<&'a Art> {
    app.accounts.pictures.get(store)?.1.as_ref()
}

fn keep_pictures(app: &mut App) {
    let page = &mut app.accounts;
    for entry in page.stores.account_stores() {
        let account = page.stores.accounts.get(&entry.id);
        let words = account.and_then(|a| a["avatar"].as_str());
        let words = words.unwrap_or_default();
        let known = page.pictures.get(&entry.id);
        if known.is_none_or(|(of, _)| of != words) {
            // Only a raster that the host sent along; an address is not asked.
            let art = Art::from_data_url(words).filter(|art| matches!(art, Art::Image(_)));
            page.pictures
                .insert(entry.id.clone(), (words.to_owned(), art));
        }
    }
}

/// The store list and accounts, read once at start (`stores.start`).
pub fn boot(app: &mut App) -> Task<Message> {
    run(app.accounts.stores.load())
}

/// The title bar's Refresh: every connected store syncs its library.
pub fn refresh(app: &mut App) -> Task<Message> {
    run(app.accounts.stores.sync_connected())
}

fn open_modal(app: &mut App, name: &str, focus: &str) {
    let back_to = app.focus.focused.clone();
    let back_to = if app.route.modal.is_empty() {
        back_to
    } else {
        // The menu and the list hand their place in the bar to the window they open.
        app.route.focus_before.take()
    };
    app.route.modal.clear();
    app.route.open_modal(name, back_to);
    app.focus.focus(focus);
}

fn close_modal(app: &mut App) {
    app.route.modal.clear();
    app.route.busy = false;
    if let Some(key) = app.route.focus_before.take() {
        app.focus.focus(key);
    }
}

/// The sign-in dialog of `store` (Connect).
fn begin(app: &mut App, store: &str) -> Task<Message> {
    let requests = app.accounts.stores.begin_sign_in(store);
    app.accounts.signing_in = Some(store.to_owned());
    app.accounts.typed = Typed::default();
    app.accounts.shown = None;
    open_modal(app, SIGN_IN, sign_in::CANCEL);
    run(requests)
}

fn open_menu(app: &mut App, store: &str) -> Task<Message> {
    let views = support::views(app);
    if views
        .iter()
        .find(|v| v.store == store)
        .is_none_or(|v| v.menu.is_empty())
    {
        return Task::none();
    }
    app.accounts.menu = Some(store.to_owned());
    let first = action_menu(app).and_then(|menu| Some(menu.items.first()?.key.clone()));
    open_modal(app, MENU, &first.unwrap_or_default());
    Task::none()
}

/// The list of the stores without an account; with an account everywhere, the first one's menu.
pub fn show(app: &mut App) -> Task<Message> {
    if known(app) && !more(app) {
        let first = signed_in(app).into_iter().next().unwrap_or_default();
        app.focus.focus(format!("{CARD}{first}"));
        return open_menu(app, &first);
    }
    app.focus.focus(ADD);
    let views = support::views(app);
    let first = views.iter().find(|v| !v.signed_in);
    let first = first.map_or_else(String::new, |v| format!("{PICK}{}", v.store));
    open_modal(app, CHOOSE, &first);
    Task::none()
}

/// Somewhere else asks for this store's account.
pub fn sign_in_to(app: &mut App, store: &str) -> Task<Message> {
    let views = support::views(app);
    match views
        .iter()
        .find(|v| v.store == store)
        .map(stores::card_action)
    {
        Some(CardAction::Connect) => begin(app, store),
        Some(CardAction::Menu) => open_menu(app, store),
        _ => Task::none(),
    }
}

fn choose(app: &mut App, at: usize) -> Task<Message> {
    let Some(store) = app.accounts.menu.take() else {
        return Task::none();
    };
    let views = support::views(app);
    let Some(item) = views
        .iter()
        .find(|v| v.store == store)
        .and_then(|v| v.menu.get(at).cloned())
    else {
        return Task::none();
    };
    if item.id == stores::SIGN_OUT {
        app.accounts.confirm = Some(store);
        open_modal(app, SIGN_OUT, KEEP);
        return Task::none();
    }
    close_modal(app);
    run(app.accounts.stores.run_action(&store, &item.id))
}

/// A or Enter, or a click, on one of the page's controls or its dialogs'.
pub fn confirm(app: &mut App, key: &str) -> Option<Task<Message>> {
    if key == support::DOWNLOAD {
        return Some(support::step(app, true));
    }
    if sign_in::owns(key) {
        return Some(sign_in::confirm(app, key));
    }
    if let Some(store) = key.strip_prefix(CARD) {
        return Some(open_menu(app, store));
    }
    if let Some(store) = key.strip_prefix(PICK) {
        return Some(sign_in_to(app, store));
    }
    if let Some(store) = key.strip_prefix(OTHER) {
        close_modal(app);
        return Some(run(app
            .accounts
            .stores
            .run_action(store, stores::ALTERNATIVE)));
    }
    if let Some(at) = key.strip_prefix(MENU_ITEM) {
        return Some(choose(app, at.parse().ok()?));
    }
    match key {
        ADD => Some(show(app)),
        AGAIN => {
            let store = app.accounts.menu.take()?;
            Some(begin(app, &store))
        }
        KEEP => {
            app.accounts.confirm = None;
            close_modal(app);
            Some(Task::none())
        }
        CONFIRM => {
            let store = app.accounts.confirm.clone()?;
            if app.accounts.stores.busy.contains(&store) {
                return Some(Task::none());
            }
            let requests = app.accounts.stores.sign_out(&store);
            // The question stays while the store signs out.
            app.route.busy = !requests.is_empty();
            Some(run(requests))
        }
        _ => None,
    }
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Available(result) => {
            if let Ok(v) = result {
                app.accounts.available = v["stores"].as_array().cloned().unwrap_or_default();
            }
            Task::none()
        }
        Msg::Support(rev, r) => support::reply(app, rev, r),
        Msg::Reply(then, result) => {
            if support::required(app, &then, &result) {
                return Task::none();
            }
            if matches!(then, Then::Action(..)) {
                app.settings_page.store_busy = false;
            }
            let signed_out = matches!(then, Then::SignedOut(_));
            if let Err(error) = &result {
                let code = error["code"]
                    .as_str()
                    .filter(|v| {
                        v.len() < 80
                            && v.bytes()
                                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
                    })
                    .unwrap_or("unknown");
                mygs_library::log::line("native", &format!("store request failed error={code}"));
            }
            let out = app.accounts.stores.reply(then, result, now_secs());
            if signed_out {
                app.accounts.confirm = None;
                if app.route.modal == SIGN_OUT {
                    close_modal(app);
                }
            }
            let mut tasks = vec![run(out.requests)];
            if out.refresh {
                tasks.push(crate::views::library::read_hosts(app, false));
            }
            if let Some(status) = out.status {
                app.accounts.stores.notice = status;
            }
            if out.show_window {
                // The sign-in window had the focus; the app's comes back as it was (`window.show`).
                tasks.push(app.window_task(iced::window::gain_focus));
            }
            tasks.push(sign_in::settle(app));
            Task::batch(tasks)
        }
        Msg::Over(over) => {
            app.accounts.over = over;
            Task::none()
        }
        Msg::Press(key) => {
            app.focus.focus(key.clone());
            confirm(app, &key).unwrap_or_else(Task::none)
        }
        Msg::Typed(field, value) => {
            let typed = &mut app.accounts.typed;
            match field {
                Field::User => typed.user = value,
                Field::Password => typed.password = value,
                Field::Code => typed.code = value,
            }
            Task::none()
        }
        Msg::Submit(field) => sign_in::submit(app, field),
        Msg::Renew => run(app.accounts.stores.reload_accounts()),
        Msg::Poll if app.accounts.support.is_some() => support::step(app, false),
        Msg::Poll if support::polling(app) && app.accounts.stores.poll_due().is_none() => {
            support::available()
        }
        Msg::Poll => {
            let requests = app.accounts.stores.poll();
            run(requests)
        }
    }
}

/// Follows the route: opening a menu or the list reads the accounts again; Back closes a window
/// (a sign-in stops on the store, as Cancel).
pub fn sync(app: &mut App) -> Task<Message> {
    let mut requests = Vec::new();
    keep_pictures(app);
    let open = matches!(app.route.modal.as_str(), CHOOSE | MENU);
    let opening = open && !app.accounts.open;
    if opening {
        requests = app.accounts.stores.reload_accounts();
    }
    app.accounts.open = open;
    let modal = app.route.modal.clone();
    if modal != SIGN_IN {
        app.accounts.support = None;
    }
    if app.accounts.signing_in.is_some() && modal != SIGN_IN {
        app.accounts.support = None;
        app.accounts.signing_in = None;
        app.accounts.typed = Typed::default();
        app.accounts.qr = None;
        requests.extend(app.accounts.stores.cancel_sign_in());
    }
    if app.accounts.menu.is_some() && modal != MENU {
        app.accounts.menu = None;
    }
    if app.accounts.confirm.is_some() && modal != SIGN_OUT {
        app.accounts.confirm = None;
    }
    settle(app);
    if opening {
        Task::batch([run(requests), support::available()])
    } else {
        run(requests)
    }
}

/// The focus stays on the accounts when its avatar or the plus has gone, and in the list when
/// its store has an account now.
fn settle(app: &mut App) {
    let focused = app.focus.focused.as_deref().unwrap_or_default();
    let signed = signed_in(app);
    let gone = if app.route.modal == CHOOSE {
        let store = focused
            .strip_prefix(PICK)
            .or_else(|| focused.strip_prefix(OTHER));
        store.is_some_and(|store| signed.iter().any(|s| s == store))
    } else if app.route.modal.is_empty() {
        let card = focused.strip_prefix(CARD);
        card.is_some_and(|card| !signed.iter().any(|s| s == card))
            || focused == ADD && known(app) && !more(app)
    } else {
        false
    };
    if !gone {
        return;
    }
    if app.route.modal == CHOOSE {
        let views = support::views(app);
        match views.iter().find(|v| !v.signed_in) {
            Some(view) => app.focus.focus(format!("{PICK}{}", view.store)),
            None => close_modal(app),
        }
        return;
    }
    let next = signed.last().map(|store| format!("{CARD}{store}"));
    app.focus.focus(next.unwrap_or_else(|| ADD.into()));
}

/// The sign-in waits on the store or its window: poll it.
pub fn subscription(app: &App) -> Option<Subscription<Message>> {
    if support::polling(app) {
        return Some(iced::time::every(STEP_POLL).map(|_| Message::Accounts(Msg::Poll)));
    }
    let every = match app.accounts.stores.poll_due() {
        Some(stores::Poll::Step) => STEP_POLL,
        Some(stores::Poll::Web) => WEB_POLL,
        None => {
            let connecting = app.accounts.stores.connecting();
            let every = if connecting { CONNECTING } else { RENEW };
            return Some(iced::time::every(every).map(|_| Message::Accounts(Msg::Renew)));
        }
    };
    Some(iced::time::every(every).map(|_| Message::Accounts(Msg::Poll)))
}

/// An open list has the pad to itself.
pub fn layer_items(app: &App) -> Option<(Vec<Item>, HashMap<String, GroupInfo>)> {
    super::dialogs::items(app)
}

pub(crate) fn press(key: &str) -> Message {
    Message::Accounts(Msg::Press(key.to_owned()))
}

fn now_ms() -> f64 {
    now_secs() * 1000.0
}

/// What an account's menu offers.
pub fn action_menu(app: &App) -> Option<Menu> {
    let store = app.accounts.menu.as_deref()?;
    let view = support::views(app).into_iter().find(|v| v.store == store)?;
    let again = (view.connect && !view.connect_disabled).then(|| Entry {
        key: AGAIN.into(),
        label: tr("Sign in").into(),
        icon: None,
        danger: false,
        opens: true,
    });
    let waiting = tr_with("Waiting for {name}", &[("name", &view.store_name)]);
    let note = [
        view.waiting.then_some(waiting),
        (view.status != stores::Status::Connected).then(|| view.status.label().to_owned()),
        Some(stores::captions(&view, now_ms())),
    ];
    let note: Vec<_> = note.into_iter().flatten().collect();
    let problem = [view.problem, view.problem_detail];
    let problem: Vec<_> = problem.into_iter().filter(|w| !w.is_empty()).collect();
    let items = view.menu.into_iter().enumerate().map(|(i, item)| Entry {
        key: format!("{MENU_ITEM}{i}"),
        label: item.label,
        icon: None,
        danger: item.danger,
        // Signing out is asked first; a store's own action runs at once.
        opens: item.id == stores::SIGN_OUT,
    });
    Some(Menu {
        title: format!("{} · {}", view.store_name, view.title),
        note: note.join(" · "),
        problem: problem.join(": "),
        items: again.into_iter().chain(items).collect(),
    })
}

/// The stores nobody is signed in to, each with how it stands, and what a store offers instead.
fn chooser(app: &App) -> Sheet {
    let mut body = Vec::new();
    for view in support::views(app).into_iter().filter(|v| !v.signed_in) {
        let store = &view.store;
        // An error is read in full under its store.
        let error = app.accounts.stores.error(store).to_owned();
        let state = if error.is_empty() {
            view.problem
        } else {
            String::new()
        };
        body.push(Part::Store {
            key: format!("{PICK}{store}"),
            name: view.store_name.clone(),
            logo: view.logo,
            state,
            open: view.connect && !view.connect_disabled,
        });
        if !error.is_empty() {
            body.push(Part::Warning(error));
        }
        body.extend(view.menu.into_iter().map(|item| {
            Part::Action(Entry {
                key: format!("{OTHER}{store}"),
                label: format!("{}: {}", view.store_name, item.label),
                icon: None,
                danger: false,
                opens: false,
            })
        }));
    }
    if body.is_empty() {
        body.push(Part::Waiting(crate::i18n::t(
            app.language,
            "common.loading",
        )));
    }
    Sheet {
        title: tr("Add account").into(),
        body,
        kind: Kind::Menu,
        ..Default::default()
    }
}

pub(crate) fn sheet(app: &App) -> Option<Sheet> {
    match app.route.modal.as_str() {
        CHOOSE => Some(chooser(app)),
        SIGN_IN => support::sheet(app).or_else(|| sign_in::sheet(app)),
        SIGN_OUT => {
            let store = app.accounts.confirm.as_deref()?;
            let stores = &app.accounts.stores;
            let name = stores.entry(store).map_or(store, |e| e.name.as_str());
            let t = |key| crate::i18n::t(app.language, key);
            let out = choice(CONFIRM, &t("accounts.signOut"));
            Some(Sheet {
                title: crate::i18n::t_with(app.language, "accounts.signOutOf", &[("name", name)]),
                answers: answers(choice(KEEP, &t("common.cancel")), Some(out), None),
                hold: if stores.busy.contains(store) {
                    Hold::Runs
                } else {
                    Hold::Free
                },
                ..Default::default()
            })
        }
        _ => None,
    }
}

/// The status line's word for the last account change (`stores.notice`).
pub fn notice(app: &App) -> Option<String> {
    let notice = &app.accounts.stores.notice;
    (!notice.is_empty()).then(|| notice.clone())
}

impl std::fmt::Debug for Msg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::mem::discriminant(self).fmt(f)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::input::InputMode;
    use crate::state::stores::tests::{list, menu_page};
    use serde_json::json;

    pub fn reply(app: &mut App, then: Then, value: Value) {
        let _ = app.update(Message::Accounts(Msg::Reply(then, Ok(value))));
    }

    /// Four stores, the first `count` of them signed in.
    pub fn sign_in(app: &mut App, count: usize) {
        let ids = ["a", "b", "c", "d"];
        let store = |id: &str| {
            json!({"identity": {"id": id, "name": format!("Store {id}"), "icon": ""},
                "capabilities": {"supported": ["account"], "cloud": "none"}, "source": id})
        };
        reply(app, Then::List, json!({"stores": ids.map(store)}));
        for (i, id) in ids.into_iter().enumerate() {
            let state = if i < count {
                json!({"state": "connected", "name": "Robin"})
            } else {
                json!({"state": "signed_out"})
            };
            reply(app, Then::Account(id.into()), state);
        }
    }

    /// Two stores with nobody signed in, and the plus has the focus.
    pub fn bar() -> App {
        let mut app = App::default();
        let _ = app.update(Message::Bootstrapped(Ok(json!({
            "settings": {"language": "en", "view": "grid",
                         "favorites": [], "hidden": []},
            "profiles": [],
            "localAvailable": true,
        }))));
        // The boot's store list and each store's reads.
        reply(&mut app, Then::List, list());
        for id in ["test", "web"] {
            reply(
                &mut app,
                Then::Account(id.into()),
                json!({"state": "signed_out"}),
            );
        }
        reply(&mut app, Then::Page("test".into()), menu_page());
        app.focus.focus(ADD);
        app.input.mode = InputMode::Controller;
        app
    }

    /// The list of the stores, on the first one.
    pub fn app() -> App {
        let mut app = bar();
        pad(&mut app, "confirm");
        assert_eq!(app.route.modal, CHOOSE);
        app
    }

    fn pad(app: &mut App, action: &'static str) {
        let _ = app.update(Message::Navigate(InputMode::Controller, action));
    }

    fn focused(app: &App) -> &str {
        app.focus.focused.as_deref().unwrap_or_default()
    }

    #[test]
    fn sign_in_lists_the_stores_and_b_leads_back_to_the_bar() {
        let mut app = bar();
        assert!(known(&app) && more(&app));
        pad(&mut app, "confirm");
        assert_eq!(app.route.modal, CHOOSE);
        assert_eq!(focused(&app), "accounts:pick:test");
        let words = crate::test_support::texts(app.view());
        for name in ["Add account", "Test Store", "Web Store"] {
            assert!(words.iter().any(|w| w == name), "{name}: {words:?}");
        }
        pad(&mut app, "confirm");
        assert_eq!(app.route.modal, SIGN_IN);
        assert_eq!(app.accounts.signing_in.as_deref(), Some("test"));
        pad(&mut app, "back");
        assert!(app.route.modal.is_empty());
        assert!(app.accounts.stores.sign_in.is_none(), "Back is Cancel");
        assert_eq!(focused(&app), ADD);
    }

    #[test]
    fn an_avatar_opens_its_menu_and_sign_out_is_asked_first() {
        let mut app = bar();
        let connected = json!({"state": "connected", "name": "Sam"});
        reply(&mut app, Then::Account("test".into()), connected);
        pad(&mut app, "left");
        assert_eq!(focused(&app), "accounts:card:test");
        pad(&mut app, "confirm");
        assert_eq!(app.route.modal, MENU);
        assert_eq!(focused(&app), "accounts:menu:0");
        assert_eq!(action_menu(&app).unwrap().title, "Test Store · Sam");
        pad(&mut app, "confirm");
        assert_eq!(app.route.modal, SIGN_OUT);
        assert_eq!(focused(&app), KEEP, "the safe choice first");
        pad(&mut app, "right");
        pad(&mut app, "confirm");
        assert!(app.accounts.stores.busy.contains("test"));
        assert!(app.route.busy, "the question stays while it signs out");
        let _ = app.update(press(CONFIRM));
        assert!(app.route.busy, "a second press does not unlock it");
        pad(&mut app, "back");
        assert_eq!(app.route.modal, SIGN_OUT);
        reply(&mut app, Then::SignedOut("test".into()), json!({}));
        reply(
            &mut app,
            Then::Account("test".into()),
            json!({"state": "signed_out"}),
        );
        assert!(app.route.modal.is_empty());
        assert_eq!(focused(&app), ADD, "its avatar went");
        assert_eq!(app.status_line(), "Test Store account disconnected");
    }

    #[test]
    fn a_session_that_ran_out_stays_in_the_bar_and_its_menu_signs_in_again() {
        let mut app = bar();
        let expired = json!({"state": "expired", "name": "Sam"});
        reply(&mut app, Then::Account("web".into()), expired);
        assert_eq!(signed_in(&app), ["web"]);
        let view = views(&app).into_iter().find(|v| v.store == "web").unwrap();
        let p = crate::tokens::DARK;
        assert_eq!(crate::components::avatar::needs(&view, p), Some(p.warn));
        let labels = crate::accessibility::tests::labels(&app);
        let said = "Web Store · Sam · Needs sign-in";
        assert!(labels.iter().any(|l| l == said), "{labels:?}");
        app.focus.focus("accounts:card:web");
        pad(&mut app, "confirm");
        let menu = action_menu(&app).unwrap();
        assert!(menu.note.starts_with("Needs sign-in"), "{}", menu.note);
        assert_eq!(menu.items[0].key, AGAIN);
        pad(&mut app, "confirm");
        assert_eq!(app.route.modal, SIGN_IN);
        assert_eq!(app.accounts.signing_in.as_deref(), Some("web"));
    }

    #[test]
    fn the_stores_alternative_runs_from_the_list() {
        let mut app = bar();
        pad(&mut app, "confirm");
        pad(&mut app, "down");
        assert_eq!(focused(&app), "accounts:other:test");
        pad(&mut app, "confirm");
        assert!(app.route.modal.is_empty(), "the list closes and it runs");
        assert_eq!(focused(&app), ADD);
    }

    #[test]
    fn a_stores_error_is_read_in_the_list_and_on_the_avatar() {
        let mut app = bar();
        let error = || Err(json!({"message": "The store did not answer", "code": "store-failed"}));
        let _ = app.update(Message::Accounts(Msg::Reply(
            Then::Account("web".into()),
            error(),
        )));
        let error = app.accounts.stores.error("web").to_owned();
        assert!(!error.is_empty());
        let _ = show(&mut app);
        let sheet = chooser(&app);
        let said = |part: &Part| matches!(part, Part::Warning(words) if *words == error);
        assert!(sheet.body.iter().any(said));
    }

    #[test]
    fn a_link_opens_the_list_or_with_an_account_everywhere_a_menu() {
        let mut app = bar();
        let _ = show(&mut app);
        assert_eq!(app.route.modal, CHOOSE);
        pad(&mut app, "back");
        sign_in(&mut app, 4);
        assert!(crate::shell::bar::accounts(&app).add.is_none());
        let _ = show(&mut app);
        assert_eq!(app.route.modal, MENU);
        assert_eq!(app.accounts.menu.as_deref(), Some("a"));
    }
}
