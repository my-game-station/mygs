//! The iced application (port of `App.svelte`): state, messages and the shell around the
//! screens. Routing and Back live in `state/navigation.rs`; the shell's parts in `shell/`.
use crate::focus::{Direction, Focus, GroupInfo, Item, Layout, Rect};
use crate::i18n::{self, Language};
use crate::input::{Input, InputMode};
use crate::shell::chrome::{Chrome, WindowState};
use crate::state::app_update::{self, AppUpdate};
use crate::state::banners::{Action, Banners, Severity};
use crate::state::dialogs;
use crate::state::downloads::Downloads;
use crate::state::exit::{self, ExitOutcome, ExitPorts};
use crate::state::game_page::GamePage;
use crate::state::game_panel::Panel;
use crate::state::library::Library;
use crate::state::navigation::{Outcome, Route, SECTIONS};
use crate::state::notices::Notices;
use crate::state::settings::SettingsPage;
use crate::views::devices as devices_view;
use crate::views::dialogs::app as dialogs_view;
use crate::views::dialogs::question;
use crate::views::downloads as downloads_view;
use crate::views::game as game_view;
use crate::views::library::{self as library_view, Covers};
use crate::views::notifications as notifications_view;
use crate::views::settings as settings_view;
use crate::views::settings::accounts;
use crate::views::store as store_view;
use crate::views::window as window_view;
use crate::{bridge, shell, tokens};
mod accessibility;
mod system_motion;
mod tab;
mod view;
mod windows;
use iced::widget::scrollable::AbsoluteOffset;
#[cfg(test)]
use iced::{Event, keyboard, mouse};
use iced::{Subscription, Task, Theme};
use iced::{event, window};
use mygs_bridge::cli::Command;
use mygs_bridge::exit_log;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub use crate::state::navigation::Section;

/// Dialogs the native app can show so far (`views/dialogs/`). A dialog without a view is not
/// opened, so the pad never lands in an empty modal.
const MODAL_VIEWS: &[&str] = &[notifications_view::MODAL];

/// How often the release check is looked at; it calls the host at most once a day.
const UPDATE_POLL: Duration = Duration::from_secs(60 * 60);

#[derive(Clone, Debug, PartialEq)]
pub enum Load {
    Waiting,
    Ready,
    Failed,
}

#[derive(Clone, Debug)]
pub enum Message {
    /// The picture under every page is there; the next view shows it.
    GroundDrawn,
    Accessibility(crate::accessibility::Event),
    Bootstrapped(Result<Value, Value>),
    /// A refresh's `bootstrap`, with the count of saves begun before it was asked.
    Refreshed(u64, Result<Value, Value>),
    Open(Section),
    /// A navigation action as the views name it (`up`, `confirm`, `next-section`, ...).
    Navigate(InputMode, &'static str),
    RestoreOpener,
    /// A pad's navigation action with the pad's glyph family.
    Pad(&'static str, &'static str),
    Input(InputMode),
    /// The pointer entered or left the item with this focus key.
    Hover(String),
    Unhover(String),
    Chrome(Chrome),
    Maximized(bool),
    Tick(Instant),
    BannerOpen(String),
    /// A banner's button: its action, or the question's answer at this place.
    BannerAct(String, usize),
    BannerDismiss(String),
    UpdateDue,
    UpdateChecked(Result<Value, Value>),
    UpdateRan(app_update::AppUpdateRef, Result<(), String>),
    Exited(Result<ExitOutcome, Value>),
    SystemReducedMotion(bool),
    Forwarded(Command),
    WindowOpened(window::Id),
    Moved(window::Id),
    Display(Option<crate::state::game_page::Display>, f32),
    CloseRequested,
    WindowFocused(bool),
    WindowSize(iced::Size),
    Library(library_view::Msg),
    Game(game_view::Msg),
    Downloads(downloads_view::Msg),
    Devices(devices_view::Msg),
    Notifications(notifications_view::Msg),
    Settings(settings_view::Msg),
    Accounts(accounts::Msg),
    Store(store_view::Msg),
    Dialogs(dialogs_view::Msg),
    Asks(question::Msg),
    /// A click on what has this focus key in a window.
    Window(String),
    /// A click on an arrow beside a value there: what Left and Right do.
    Step(String, Direction),
    Palette(crate::palette::Msg),
    /// A click on an on-screen keyboard key over a text field.
    Osk(crate::osk::Key),
    /// Escape that a text field took (it closes the palette and the keyboard over a field).
    Escape,
}

impl Message {
    /// A window's X, and a click outside it: what B does.
    pub const CLOSE: Message = Message::Navigate(InputMode::Mouse, "back");
}

pub struct App {
    pub(crate) accessibility: crate::accessibility::Session,
    pub language: Language,
    system_reduced_motion: bool,
    pub input: Input,
    pub focus: Focus,
    pub route: Route,
    pub load: Load,
    /// The last pad's glyph set (`s.controllerFamily`).
    pub family: String,
    pub banners: Banners,
    pub banner_slots: shell::banners::Slots,
    /// The names of the tabs and the stack of accounts on their way.
    pub(crate) bar: shell::bar::Motion,
    pub window_state: WindowState,
    pub refreshing: bool,
    pub connection: Option<(String, bool, Instant)>,
    pub glide: Option<crate::ui::scroll::Scroll>,
    pub shelf_motion: library_view::ShelfMotion,
    pub(crate) motion_input: Option<Instant>,
    pub(crate) outgoing: Option<(Section, Instant, i32)>,
    /// Unfinished download jobs, shown on the Downloads tab (set by the downloads screen).
    pub downloads_active: usize,
    /// Every host's jobs and the Downloads page's actions (`state/downloads.rs`).
    pub downloads: Downloads,
    /// The Downloads page was open at the last sync (opening it reads the lists).
    pub downloads_open: bool,
    /// The Clear question was opened over the page.
    pub downloads_asked: bool,
    /// The Devices page: the group, its members, Nearby and the join dialogs (`views/devices`).
    pub devices: devices_view::DevicesPage,
    /// Notifications that need the owner, shown on the bell (set by the notifications list).
    pub needs_you: usize,
    /// The host-notification poll (`state/notices.rs`).
    pub notices: Notices,
    /// The Notifications panel was open at the last sync (opening it reads the host's list).
    pub notifications_open: bool,
    /// The focused control's help line for the footer (set by the screens).
    pub help: String,
    /// A game tile has focus on the shelf (set by the library).
    pub focused_game: bool,
    /// A game runs on this host: nothing banners and the release check waits.
    pub playing: bool,
    /// Every host's games and the shelf's filters (`state/library.rs`).
    pub library: Library,
    pub filter_choice: Option<library_view::filters::Choice>,
    pub covers: Covers,
    pub window_size: iced::Size,
    /// The shelf's scroll position per section, kept while a game page is open.
    pub shelf_scroll: HashMap<String, (f32, f32)>,
    grid_focus: HashMap<String, String>,
    detached_search: bool,
    /// The tile a game page was opened from, focused again on Back.
    pub screen_return: Option<String>,
    /// Keyboard Escape detaches the dialog before the opener can receive focus.
    pub(crate) restoring_opener: Option<String>,
    /// The game page's launch, questions, record and store list (`state/game_page.rs`).
    pub game: GamePage,
    /// The game page whose reads were made (`views/game::sync` follows `route.selected`).
    pub game_open: Option<String>,
    /// The game panel over the page, when open.
    pub panel: Option<Panel>,
    /// The desktop settings as bootstrap read them (the receiver profile, per-game values).
    pub settings: Value,
    /// The Settings screen: open category, Advanced page, search and the host's values.
    pub settings_page: SettingsPage,
    /// Settings › Accounts: the stores, their accounts and the sign-in (`state/stores.rs`).
    pub accounts: accounts::AccountsPage,
    /// The extension Store over Settings (`state/ext_store.rs`).
    pub store: store_view::StorePage,
    /// The hosts' questions (`state/asks.rs`).
    pub asks: crate::state::asks::Asks,
    /// The app's own dialogs (`views/dialogs/app.rs`).
    pub dialogs: dialogs_view::Dialogs,
    /// The last window, while it fades out.
    pub(crate) leaving: Option<(windows::Shown, Instant)>,
    /// "Discard changes?" is asked over the window, and what had the focus before.
    pub(crate) discarding: Option<Option<String>>,
    /// The window that came last, for the presses right after it.
    pub(crate) fresh: Option<windows::Fresh>,
    /// The row that an open list of a window or of the game's panel belongs to.
    pub(crate) choice_anchor: crate::ui::choice::Anchor,
    /// The command palette, when open (`palette.rs`).
    pub palette: Option<crate::palette::Palette>,
    /// The on-screen keyboard over a text field, when up (`osk.rs`).
    pub typing: Option<crate::osk::Typing>,
    /// The running quit is Exit MyGS; kept through its question about unsaved changes.
    pub(crate) exit_mygs: bool,
    update: AppUpdate,
    update_check: bool,
    update_channel: String,
    started: Instant,
    pub(crate) window: Option<window::Id>,
    /// The focus the window system last told.
    pub(crate) focused: bool,
    pub display: Option<crate::state::game_page::Display>,
    pub(crate) notification: Option<String>,
    /// An `mygs://play` link waiting for its game in the library.
    pub(crate) play_link: Option<crate::state::play_link::Pending>,
    pub(crate) quitting: bool,
    /// The sounds `cue` played, for the tests.
    #[cfg(test)]
    pub played: Vec<&'static str>,
}

fn cue_name(cue: crate::state::navigation::Cue) -> &'static str {
    use crate::state::navigation::Cue;
    match cue {
        Cue::Confirm => "confirm",
        Cue::Back => "back",
        Cue::Page => "page",
    }
}

/// Whether the window has focus: pads drive the app only then (`navigation::spawn`).
static WINDOW_FOCUSED: AtomicBool = AtomicBool::new(true);

/// The window has the focus: behind another window, it does not.
pub(crate) fn window_focused() -> bool {
    WINDOW_FOCUSED.load(Ordering::SeqCst)
}

impl Default for App {
    fn default() -> Self {
        let mut focus = Focus::default();
        focus.focus(Section::Library.focus_key());
        let mut app = Self {
            accessibility: Default::default(),
            language: i18n::resolve_language("system", &i18n::system_locale()),
            system_reduced_motion: false,
            input: Input::default(),
            focus,
            route: Route::default(),
            load: Load::Waiting,
            family: "generic".into(),
            banners: Banners::default(),
            banner_slots: Default::default(),
            bar: Default::default(),
            window_state: WindowState::default(),
            refreshing: false,
            connection: None,
            glide: None,
            shelf_motion: Default::default(),
            motion_input: None,
            outgoing: None,
            downloads_active: 0,
            downloads: Downloads::default(),
            downloads_open: false,
            downloads_asked: false,
            devices: devices_view::DevicesPage::default(),
            needs_you: 0,
            notices: Notices::default(),
            notifications_open: false,
            help: String::new(),
            focused_game: false,
            playing: false,
            library: Library::loading(),
            filter_choice: None,
            covers: Covers::default(),
            window_size: crate::window::SIZE,
            shelf_scroll: HashMap::new(),
            grid_focus: HashMap::new(),
            detached_search: false,
            screen_return: None,
            restoring_opener: None,
            game: GamePage::default(),
            game_open: None,
            panel: None,
            settings: Value::Null,
            settings_page: SettingsPage::default(),
            accounts: accounts::AccountsPage::default(),
            store: store_view::StorePage::default(),
            asks: Default::default(),
            dialogs: dialogs_view::Dialogs::default(),
            leaving: None,
            discarding: None,
            fresh: None,
            choice_anchor: crate::ui::choice::Anchor::over_page(),
            palette: None,
            typing: None,
            exit_mygs: false,
            update: AppUpdate::default(),
            update_check: true,
            update_channel: "stable".into(),
            started: Instant::now(),
            window: None,
            focused: true,
            display: None,
            notification: None,
            play_link: None,
            quitting: false,
            #[cfg(test)]
            played: Vec::new(),
        };
        shell::bar::sync(&mut app, None);
        app
    }
}

impl App {
    pub fn boot() -> (Self, Task<Message>) {
        let mut app = Self::default();
        app.notices.restore(&mut app.banners);
        let ground =
            async { drop(tokio::task::spawn_blocking(crate::shell::ground::prepare).await) };
        let ground = Task::perform(ground, |()| Message::GroundDrawn);
        (app, Task::batch([Self::start(), ground]))
    }

    /// Reads what the app needs before anything else.
    pub(crate) fn start() -> Task<Message> {
        Task::perform(bridge::call("bootstrap", json!({})), Message::Bootstrapped)
    }

    pub fn reduced_motion(&self) -> bool {
        self.system_reduced_motion || self.settings["reducedMotion"] == true
    }

    pub fn theme(&self) -> Theme {
        tokens::theme()
    }

    /// Background work and recent results in the title bar.
    pub fn status_line(&self) -> String {
        match self.load {
            Load::Waiting => i18n::t(self.language, "common.loading"),
            // A routine result of the game page (`showStatus`).
            Load::Ready => self
                .game
                .notice
                .clone()
                .map(|(words, _)| words)
                .or_else(|| accounts::notice(self))
                .or_else(|| {
                    let reads = self.store.open && self.store.state.refreshing;
                    reads.then(|| i18n::t(self.language, "extstore.reading"))
                })
                .or_else(|| self.connection.as_ref().map(|(text, _, _)| text.clone()))
                .or_else(|| crate::state::downloads::activity(&self.downloads.local.jobs))
                .or_else(|| {
                    (!self.library.loading && self.library.connected.is_empty())
                        .then(|| "No device online".into())
                })
                .unwrap_or_default(),
            // The page says why.
            Load::Failed => String::new(),
        }
    }

    pub(crate) fn now(&self) -> Duration {
        self.started.elapsed()
    }

    /// A local event for the banners (`app.notify`).
    pub fn notify(&mut self, message: &str, severity: Severity, action: Option<Action>) {
        let now = self.now();
        self.banners
            .add(message, severity, action, now, self.playing);
    }

    /// The navigation's focusable items, in layout order.
    // shortcut: boxes by the layout's tokens until the screens report their laid-out bounds (C5 groups).
    pub(crate) fn items(&self) -> (Vec<Item>, HashMap<String, GroupInfo>) {
        // A dialog, the game panel or the Variants sheet has the pad to itself.
        if let Some(layer) = window_view::items(self) {
            return layer;
        }
        if library_view::add::active(self) {
            return library_view::add::items(self);
        }
        if notifications_view::open(self) {
            return (notifications_view::tab_items(self), HashMap::new());
        }
        if let Some(layer) = accounts::layer_items(self) {
            return layer;
        }
        if let Some(layer) = game_view::layer_items(self) {
            return layer;
        }
        // The accounts and the tabs are one row for the pad.
        let top = (tokens::WINDOW_CHROME_HEIGHT - tokens::BAR_AVATAR) / 2.;
        let bar = shell::bar::accounts(self);
        let avatars = bar.avatars.into_iter();
        let avatars = avatars.map(|(store, at)| (format!("{}{store}", accounts::CARD), at));
        // A closed stack has its plus as well: it opens as soon as the pad is on it.
        let add = accounts::known(self) && accounts::more(self);
        let add = add.then(|| (accounts::ADD.to_owned(), bar.add.unwrap_or(bar.bell)));
        let mut items: Vec<Item> = avatars
            .chain(add)
            .map(|(key, (x, wide))| {
                Item::new(key, Rect::new(x, top, wide, tokens::BAR_AVATAR)).in_group("nav")
            })
            .collect();
        let top = (tokens::WINDOW_CHROME_HEIGHT - tokens::CHROME_BUTTON) / 2.;
        let tabs = SECTIONS.iter().zip(shell::bar::tabs(self).spans);
        items.extend(tabs.map(|(s, (x, wide))| {
            let rect = Rect::new(x, top, wide, tokens::CHROME_BUTTON);
            let item = Item::new(s.focus_key(), rect).in_group("nav");
            if *s == self.route.section {
                item.current()
            } else {
                item
            }
        }));
        let mut groups = HashMap::from([(
            "nav".to_owned(),
            GroupInfo {
                layout: Layout::Row,
                order: 0,
            },
        )]);
        if (self.route.on_shelf() || library_view::embedded(self)) && self.route.modal.is_empty() {
            library_view::items(self, &mut items, &mut groups);
        }
        if self.route.selected.is_some()
            && !library_view::embedded(self)
            && self.route.modal.is_empty()
        {
            game_view::items(self, &mut items, &mut groups);
        }
        if downloads_view::on_page(self) && self.route.modal.is_empty() {
            downloads_view::items(self, &mut items, &mut groups);
        }
        if devices_view::on_page(self) && self.route.modal.is_empty() {
            devices_view::items(self, &mut items, &mut groups);
        }
        if settings_view::on_page(self) && self.route.modal.is_empty() {
            settings_view::items(self, &mut items, &mut groups);
        }
        if self.store.open && self.route.modal.is_empty() {
            store_view::items(self, &mut items, &mut groups);
        }
        (items, groups)
    }

    pub fn focused_section(&self) -> Option<Section> {
        let key = self.focus.focused.as_deref()?;
        SECTIONS.into_iter().find(|s| s.focus_key() == key)
    }

    /// The focused control's key, while focus is shown.
    pub fn shown_focus(&self) -> Option<String> {
        let focused = self.focus.focused.clone();
        focused.filter(|_| self.input.mode.shows_focus())
    }

    /// What a press on the control with this focus key does.
    pub(crate) fn press(&mut self, key: &str) -> Option<Task<Message>> {
        if crate::views::menu::active(self) {
            return Some(crate::views::menu::press(self, key));
        }
        if dialogs_view::owns(key) {
            return Some(dialogs_view::confirm(self, key).unwrap_or_else(Task::none));
        }
        if notifications_view::owns(key) {
            return Some(notifications_view::confirm(self, key).unwrap_or_else(Task::none));
        }
        if accounts::owns(key) {
            return Some(accounts::confirm(self, key).unwrap_or_else(Task::none));
        }
        if devices_view::owns(key) {
            return Some(devices_view::confirm(self, key).unwrap_or_else(Task::none));
        }
        if let Some(task) = game_view::extension::activate(self, key) {
            return Some(task);
        }
        if store_view::owns(key) {
            return Some(store_view::press(self, key));
        }
        if settings_view::owns(key) {
            return Some(settings_view::confirm(self, key).unwrap_or_else(Task::none));
        }
        if key.starts_with("job:") || key.starts_with("downloads:") {
            return Some(downloads_view::confirm(self, key).unwrap_or_else(Task::none));
        }
        game_view::confirm(self, key).or_else(|| library_view::confirm(self, key))
    }

    /// Applies what the router decided. Cues are the sounds (Task C6 plays them).
    pub(crate) fn apply(&mut self, outcome: Outcome) -> Task<Message> {
        // The route owns the search text (Back and `go` clear it); the shelf reads it.
        self.library.query.set(self.route.query.clone());
        let place = matches!(outcome, Outcome::Screen(_));
        match outcome {
            Outcome::Move(direction) => {
                if let Some(task) = notifications_view::step(self, direction) {
                    return task;
                }
                if let Some(task) = question::step(self, direction) {
                    return task;
                }
                if let Some(task) = game_view::step(self, direction) {
                    return task;
                }
                if let Some(task) = settings_view::step(self, direction) {
                    return task;
                }
                if !library_view::step(self, direction) {
                    let (items, groups) = self.items();
                    let moved = self.focus.move_focus(&items, &groups, direction);
                    let on = match direction {
                        Direction::Up => -1.,
                        Direction::Down => 1.,
                        _ => 0.,
                    };
                    if !moved && on != 0. && self.window_open() {
                        // Where no control is left the window's text moves on.
                        let offset = AbsoluteOffset {
                            x: 0.,
                            y: on * tokens::ROW_HEIGHT,
                        };
                        return iced::widget::operation::scroll_by(crate::ui::dialog::BODY, offset);
                    }
                    if !moved && direction == Direction::Down && game_view::on_page(self) {
                        // Who reads on stays there, whatever the main button does.
                        self.focus.stands_in = false;
                        return game_view::scroll_on(self);
                    }
                }
            }
            Outcome::Confirm
                if self.settings_page.recomp.is_some()
                    && self.focus.focused.as_deref() == Some(crate::ui::dialog::CLOSE) =>
            {
                return if self.settings_page.dialog_busy {
                    Task::none()
                } else {
                    self.navigate(self.input.mode, "back")
                };
            }
            Outcome::Confirm => {
                let focused = self.focus.focused.clone();
                let window = focused.and_then(|key| window_view::confirm(self, &key));
                if let Some(task) = window.or_else(|| self.confirm_shell()) {
                    return task;
                }
                if let Some(section) = self.focused_section() {
                    self.apply_go(section);
                } else if let Some(key) = self.focus.focused.clone()
                    && let Some(task) = self.press(&key)
                {
                    return task;
                }
            }
            // Back from a game page: focus returns to the tile it opened from.
            Outcome::Cue(_) if self.route.on_shelf() && self.screen_return.is_some() => {
                if let Some(key) = self.screen_return.take() {
                    self.focus.focus(key);
                }
                return library_view::restore_scroll(self);
            }
            Outcome::Restore(key, _) => {
                self.focus
                    .focus(key.unwrap_or_else(|| self.route.section.focus_key()));
            }
            // Y on a game page: the game panel.
            Outcome::Screen(action) if action == "menu" && self.route.selected.is_some() => {
                return game_view::open_panel(self);
            }
            // LT and RT move the focused queued download.
            Outcome::Screen(action) if downloads_view::on_page(self) => {
                if let Some(task) = downloads_view::reorder(self, &action) {
                    return task;
                }
            }
            // LT and RT walk the Settings categories.
            Outcome::Screen(action) if settings_view::on_page(self) => {
                if let Some(task) = settings_view::screen_action(self, &action) {
                    return task;
                }
            }
            Outcome::Cue(_) | Outcome::Nothing | Outcome::Screen(_) => {}
        }
        if self.route.modal.is_empty() && self.route.selected.is_none() {
            // On a section's own page focus follows the open section (its tab), unless it is
            // on one of the page's own controls.
            let (items, _) = self.items();
            let on_page = items
                .iter()
                .any(|i| Some(&i.key) == self.focus.focused.as_ref());
            if !on_page {
                if self.route.on_shelf() {
                    library_view::restore_focus(self);
                } else {
                    self.focus.focus(self.route.section.focus_key());
                }
            }
        }
        self.focused_game = self
            .focus
            .focused
            .as_deref()
            .is_some_and(|k| k.starts_with("tile:"));
        Task::batch([
            if place {
                library_view::focus_tile(self, true)
            } else {
                library_view::focus_moved(self)
            },
            settings_view::focus_moved(self),
            store_view::focus_moved(self),
        ])
    }

    pub fn go(&mut self, section: Section) {
        self.apply_go(section);
    }

    fn apply_go(&mut self, section: Section) {
        let old = self.route.section;
        self.route.go(section);
        if old != self.route.section
            && old == Section::Library
            && let Some(key) = self.library.focused.clone()
        {
            self.grid_focus.insert(old.focus_key(), key);
        }
        if old != self.route.section && self.route.on_shelf() && !self.library.shelf_view {
            self.library.focused = self.grid_focus.get(&section.focus_key()).cloned();
        }
        self.library.query.set(self.route.query.clone());
        if self.route.modal.is_empty() {
            self.focus.focus(self.route.section.focus_key());
        }
    }

    /// A dialog, or one the game panel draws itself, has the keys. The notifications list is a page of
    /// its own, and what is over the dialog (the palette, the keyboard) has them first.
    fn asks_something(&self) -> bool {
        self.typing.is_none()
            && self.palette.is_none()
            && !notifications_view::open(self)
            && (!self.route.modal.is_empty()
                || self.window_open()
                || game_view::asks_about_progress(self))
    }

    pub(crate) fn navigate(&mut self, mode: InputMode, action: &'static str) -> Task<Message> {
        // The focus boxes are laid out in reading order; a mirrored window swaps Left and
        // Right, for moving focus and for stepping a value alike. The keyboard is not mirrored.
        let mirrored = self.rtl() && !crate::osk::up(self);
        let action = match action {
            "left" if mirrored => "right",
            "right" if mirrored => "left",
            action => action,
        };
        if matches!(
            action,
            "tab" | "reverse-tab" | "left" | "right" | "up" | "down" | "back"
        ) {
            self.settings_page.waiting_for_focus = None;
        }
        if !matches!(action, "tab" | "reverse-tab") {
            self.detached_search = false;
        }
        let arrow = matches!(action, "up" | "down" | "left" | "right");
        // A dialog keeps its own focus: the pointer may rest on its dangerous button.
        let asks = self.asks_something();
        if asks && mode != InputMode::Mouse {
            self.input.hovered = None;
        }
        let landed = self.input.switch(mode, &mut self.focus);
        // The first press after the mouse only shows where focus is.
        if landed && !(mode == InputMode::Keyboard && settings_view::on_page(self)) && arrow {
            return Task::none();
        }
        // In a dialog so does any press but Back. Tab only moves, and may, unless something can be lost.
        let question = self.settings_page.recomp.is_some() || self.warns();
        let moves = arrow || matches!(action, "tab" | "reverse-tab");
        if landed
            && (asks && action != "back" && (question || !moves)
                || action == "confirm" && notifications_view::on_answer(self))
        {
            return Task::none();
        }
        // So does X: until now nothing said that it resets the row.
        if landed && action == "filters" && game_view::reset_key(self).is_some() {
            return Task::none();
        }
        if let Some(task) = library_view::filters::navigate(self, action) {
            return task;
        }
        // The palette and the keyboard over a field have every button while they are up.
        if let Some(task) = crate::palette::navigate(self, mode, action) {
            return task;
        }
        if let Some(task) = crate::osk::navigate(self, action) {
            return task;
        }
        if action == "back"
            && let Some(task) = window_view::back(self)
        {
            return task;
        }
        // The question over a window answers first.
        if self.discarding.is_some() && !moves {
            return if action == "confirm" {
                self.apply(Outcome::Confirm)
            } else {
                Task::none()
            };
        }
        if let Some(task) = library_view::context::navigate(self, action) {
            return task;
        }
        if let Some(task) = library_view::add::navigate(self, mode, action) {
            return task;
        }
        if let Some(task) = settings_view::navigate_store_order(self, action) {
            return task;
        }
        if matches!(action, "tab" | "reverse-tab") {
            let task = self.tab(action == "reverse-tab");
            // iced's own focus goes along. A text box left behind would still take Enter.
            let key = self.focus.focused.clone();
            let key = key.unwrap_or_else(|| "none".to_owned());
            return iced::widget::operation::focus(key).chain(task);
        }
        // A on a text field by pad brings the keyboard; the field takes focus as before.
        if action == "confirm"
            && mode == InputMode::Controller
            && let Some(key) = self.focus.focused.clone()
            && crate::osk::field(self, &key).is_some()
        {
            crate::osk::open(self, key);
        }
        if let Some(task) = game_view::navigate_panel(self, action) {
            return task;
        }
        if let Some(task) = library_view::navigate(self, action) {
            return task;
        }
        let opens = match action {
            "app-menu" => Some("shortcuts"),
            "notifications" if self.route.modal != "notifications" => Some("notifications"),
            _ => None,
        };
        if opens.is_some_and(|name| {
            !MODAL_VIEWS.contains(&name) && !dialogs_view::NAMES.contains(&name)
        }) {
            return Task::none();
        }
        if self.route.on_shelf() && self.route.modal.is_empty() {
            match action {
                "search" => return library_view::open_search(self),
                "back" if self.route.filters_open => {
                    // Close the sidebar before considering a game page's
                    // return target. Filtering can have removed that tile.
                    self.route.filters_open = false;
                    library_view::restore_focus(self);
                    self.cue("back");
                    return self.apply(Outcome::Nothing);
                }
                "filters" => return library_view::update(self, library_view::Msg::ToggleFilters),
                _ => {}
            }
        }
        // Back closes the game panel or the Variants sheet before the page.
        if action == "back"
            && self.route.modal.is_empty()
            && game_view::native_saves::cancel_on_close(self)
        {
            return game_view::native_saves::press(self, "cancel");
        }
        if action == "back" && !game_view::covered(self) && game_view::close_layer(self) {
            self.cue("back");
            return Task::none();
        }
        if self.store.open && self.route.modal.is_empty() {
            match action {
                "back" => {
                    if let Some(task) = store_view::back(self) {
                        self.cue("back");
                        return task;
                    }
                }
                _ => {
                    if let Some(task) = store_view::navigate(self, action) {
                        return task;
                    }
                }
            }
        }
        // Back walks out of Settings one layer at a time; search goes to its box.
        if action == "back" && settings_view::back(self) {
            self.cue("back");
            return settings_view::focus_moved(self);
        }
        if action == "search" && settings_view::on_page(self) && self.route.modal.is_empty() {
            return settings_view::open_search(self);
        }
        if let Some(task) = devices_view::navigate(self, action) {
            return task;
        }
        let before = self.route.section;
        let focused = self.focus.focused.clone();
        let outcome = self.route.navigate(action, focused.clone());
        if action == "back" && before == Section::Downloads && self.route.on_shelf() {
            library_view::restore_focus(self);
        } else if self.route.section != before {
            self.focus.focus(self.route.section.focus_key());
        }
        let cue = match &outcome {
            Outcome::Cue(cue) | Outcome::Restore(_, cue) => Some(cue_name(*cue)),
            Outcome::Move(_) => Some("navigate"),
            _ => None,
        };
        let task = self.apply(outcome);
        match cue {
            // Moving plays only when focus moved, and moving over games is silent (web app).
            Some("navigate") => {
                if self.focus.focused != focused
                    && !self
                        .focus
                        .focused
                        .as_deref()
                        .is_some_and(|k| k.starts_with("tile:"))
                {
                    self.cue("navigate");
                }
            }
            Some(cue) => self.cue(cue),
            None if self.route.section != before => self.cue("page"),
            None => {}
        }
        task
    }

    /// A navigation sound (`cue` in the web app): the controller only, when the Sounds setting is on, at its volume, through the shared mixer.
    fn cue(&mut self, kind: &'static str) {
        if self.input.mode != InputMode::Controller
            || !self.settings["sounds"].as_bool().unwrap_or(true)
        {
            return;
        }
        let volume = self.settings["soundVolume"].as_f64().unwrap_or(70.0);
        let Some(payload) = mygs_bridge::sound::cue_payload(kind, volume) else {
            return;
        };
        #[cfg(test)]
        {
            drop(payload);
            self.played.push(kind);
        }
        #[cfg(not(test))]
        if let Err(error) = mygs_bridge::sound::play(payload) {
            mygs_library::log::line("native", &format!("sound: {error}"));
        }
    }

    fn check_update(&mut self) -> Task<Message> {
        let now = self.now();
        match self
            .update
            .check(now, self.update_check, &self.update_channel, self.playing)
        {
            Some((operation, payload)) => {
                Task::perform(bridge::call(operation, payload), Message::UpdateChecked)
            }
            None => Task::none(),
        }
    }

    pub(crate) fn apply_settings(&mut self, reply: &Value) {
        let settings = &reply["settings"];
        self.settings = settings.clone();
        self.language = i18n::resolve_language(
            settings["language"].as_str().unwrap_or("system"),
            &i18n::system_locale(),
        );
        i18n::open(self.language);
        self.update_check = settings["updateCheck"].as_bool().unwrap_or(true);
        self.update_channel = settings["updateChannel"]
            .as_str()
            .unwrap_or("stable")
            .to_owned();
    }

    /// One message, then the game page catches up with the route (`views/game::sync`).
    pub fn update(&mut self, message: Message) -> Task<Message> {
        #[cfg(not(test))]
        let at = Some(Instant::now());
        #[cfg(test)]
        let at = None;
        if let Message::Accessibility(event) = message {
            return self.accessibility_event(event);
        }
        let active = self.accessibility.active;
        let refresh = active
            && !matches!(
                message,
                Message::Game(game_view::Msg::Frame(_))
                    | Message::Downloads(downloads_view::Msg::MotionFrame(_))
                    | Message::Settings(settings_view::Msg::ScrollFrame(_))
                    | Message::Library(library_view::Msg::Ambient(
                        library_view::ambient::Event::Frame(_)
                    ))
            );
        if active
            && matches!(
                message,
                Message::Navigate(..) | Message::Pad(..) | Message::Open(_)
            )
        {
            self.accessibility.focus = None;
        }
        let focus = active.then(|| self.focus.focused.clone()).flatten();
        let task = self.update_at(message, at);
        if active && focus != self.focus.focused {
            self.accessibility.focus = None;
        }
        if refresh {
            Task::batch([task, self.accessibility.schedule()])
        } else {
            task
        }
    }

    pub(crate) fn update_at(&mut self, message: Message, at: Option<Instant>) -> Task<Message> {
        i18n::open(self.language);
        // A quick second press must not answer what the app has just moved the focus to. The
        // keyboard over a field and the palette have a focus of their own.
        let confirms = matches!(
            message,
            Message::Pad("confirm", _)
                | Message::Navigate(InputMode::Controller | InputMode::Keyboard, "confirm")
        );
        if confirms
            && !crate::osk::up(self)
            && at.is_some_and(|at| crate::focus::unread(self.focus.displaced, at))
        {
            return Task::none();
        }
        // Nor may a double click act in a window nobody has read yet: only the way out works, and in
        // one that the person has just opened from the page all that loses nothing. The pad and
        // Enter keep their focus on the same button when one window follows another.
        let front = self.front();
        if let (Some(fresh), Some(front)) = (self.fresh, &front)
            && at.is_some_and(|at| crate::focus::unread(Some(fresh.since), at))
        {
            use library_view::{Msg::Add, add::Event::Click};
            let pad = confirms && fresh.follows && !crate::osk::up(self);
            let key = match &message {
                Message::Window(key) | Message::Library(Add(Click(key))) => Some(key),
                _ => self.focus.focused.as_ref().filter(|_| pad),
            };
            if key.is_some_and(|key| front.holds(key, fresh)) {
                return Task::none();
            }
        }
        let person = matches!(
            message,
            Message::Pad(..)
                | Message::Navigate(..)
                | Message::Open(_)
                | Message::Input(_)
                | Message::Hover(_)
                // Enter in the search box, and the second half of Back out of a window.
                | Message::Library(library_view::Msg::SearchSubmit)
                | Message::RestoreOpener
                | Message::Window(_)
                | Message::Step(..)
                | Message::Osk(_)
                | Message::Palette(_)
                | Message::Escape
        );
        let focused = self.focus.focused.clone();
        if let Some(at) = at
            && !matches!(
                message,
                Message::Tick(_)
                    | Message::Game(game_view::Msg::Frame(_))
                    | Message::Downloads(downloads_view::Msg::MotionFrame(_))
                    | Message::Settings(settings_view::Msg::ScrollFrame(_))
                    | Message::Library(library_view::Msg::Ambient(
                        library_view::ambient::Event::Frame(_)
                    ))
            )
        {
            self.motion_input = Some(at);
        }
        if matches!(message, Message::Exited(_)) {
            self.quitting = false;
        }
        notifications_view::play_status(self, &message);
        let tick = if let Message::Tick(at) = &message {
            Some(*at)
        } else {
            None
        };
        let intent = match &message {
            Message::Pad("next-section", _) | Message::Navigate(_, "next-section") => Some(1),
            Message::Pad("previous-section", _) | Message::Navigate(_, "previous-section") => {
                Some(-1)
            }
            _ => None,
        };
        let old = self.route.section;
        let modal = self.route.modal.clone();
        let receiver = devices_view::receiver(self, &message);
        let device_action = devices_view::destination(self, &message);
        let back = library_view::host_back(self, &message);
        let before = self.open_window();
        let pressed = windows::pressed(&message);
        let task = self.handle(message);
        // What opens after this line came by itself.
        let opened = pressed && self.window_open();
        library_view::sync_route(self);
        if old != self.route.section {
            self.input.hovered = None;
            let direction =
                intent.unwrap_or_else(|| (self.route.section as i32 - old as i32).signum());
            self.outgoing = (!self.reduced_motion()).then(|| (old, Instant::now(), direction));
        } else if let (Some(at), Some((_, start, _))) = (tick, self.outgoing)
            && at.saturating_duration_since(start) >= tokens::MOTION_PEER
        {
            self.outgoing = None;
        }
        if !self.route.on_shelf() && !library_view::embedded(self) {
            self.shelf_motion = Default::default();
            self.glide = None
        }
        if let Some(at) = tick
            && self
                .connection
                .as_ref()
                .is_some_and(|(_, _, until)| at >= *until)
        {
            self.connection = None;
        }
        if self.load == Load::Ready
            && self.notification.is_some()
            && !self.notifications_open
            && self.route.modal.is_empty()
        {
            notifications_view::show(self);
        }
        dialogs_view::sync(self);
        self.follow_window(before, tick);
        crate::views::next::sync(self);
        let task = Task::batch([
            task,
            back,
            library_view::ambient::sync(self),
            library_view::logo::sync(self),
            library_view::preflight(self),
            game_view::sync(self),
            downloads_view::sync(self),
            devices_view::sync(self),
            devices_view::review(self, device_action),
            game_view::follow_link(self),
            receiver,
            question::sync(self),
            notifications_view::sync(self),
            store_view::sync(self),
            settings_view::sync(self),
            accounts::sync(self),
        ]);
        let task = window_view::keep_question(self, focused.as_deref(), task);
        if let Some(now) = self.front().filter(|now| now.is_new(front.as_ref())) {
            let same = now.is_same(front.as_ref());
            self.fresh = at.map(|since| windows::Fresh {
                since,
                follows: front.is_some(),
                asked_for: opened && (front.is_none() || same),
            });
        }
        let chosen = self.focus.focused.clone();
        game_view::keep_focus(self);
        library_view::keep_focus(self);
        if chosen != self.focus.focused || !person && chosen != focused {
            self.focus.displaced = at;
        } else if chosen != focused {
            self.focus.displaced = None;
        }
        // After the questions: one that is over leaves like every other card.
        self.banner_slots.sync(
            self.banners.visible(),
            tick.unwrap_or_else(Instant::now),
            self.playing,
        );
        // What the pointer rested on is under the dialog now.
        if self.route.modal != modal && !self.route.modal.is_empty() {
            self.input.hovered = None;
            self.focus.forget_window();
        }
        shell::bar::sync(self, at);
        task
    }

    /// An app update's action: installed here for an AppImage, else its page.
    pub(crate) fn run_app_update(&self, target: app_update::AppUpdateRef) -> Task<Message> {
        let (operation, payload) = app_update::run(&target);
        Task::perform(bridge::call(operation, payload), move |result| {
            Message::UpdateRan(
                target.clone(),
                result.map(|_| ()).map_err(|error| {
                    error["message"]
                        .as_str()
                        .or(error.as_str())
                        .unwrap_or_default()
                        .to_owned()
                }),
            )
        })
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Accessibility(event) => return self.accessibility_event(event),
            Message::Bootstrapped(Ok(reply)) => {
                self.apply_settings(&reply);
                self.library.apply_boot(&reply);
                self.load = Load::Ready;
                // This host's MyGS is started once when it is not running yet.
                let start = if self.library.local_available {
                    Task::none()
                } else {
                    Task::perform(bridge::call("backend.start", json!({})), |_| {
                        Message::Chrome(Chrome::Refresh)
                    })
                };
                return Task::batch([
                    self.check_update(),
                    library_view::read_hosts(self, true),
                    game_view::boot(self),
                    downloads_view::read(self),
                    accounts::boot(self),
                    start,
                ]);
            }
            Message::Refreshed(begun, result) => {
                return library_view::refresh(self, begun, result);
            }
            Message::Bootstrapped(Err(error)) => {
                self.refreshing = false;
                // The view shows a fixed word; the cause goes to the log (ENGINEERING.md).
                let cause = error["message"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| error.to_string());
                mygs_library::log::line("native", &format!("bootstrap failed: {cause}"));
                self.load = Load::Failed;
                self.library.start_failed = true;
                self.library.loading = false;
                if self.route.on_shelf() {
                    library_view::restore_focus(self);
                }
            }
            Message::Open(section) => {
                self.input.switch(InputMode::Mouse, &mut self.focus);
                self.apply_go(section);
                if self.route.on_shelf() && self.route.modal.is_empty() {
                    library_view::restore_focus(self)
                }
            }
            Message::Navigate(InputMode::Keyboard, "back") if !self.route.modal.is_empty() => {
                // Dialog.svelte releases inert controls before createOpeners
                // restores them in a microtask. Never override a newer focus.
                let task = self.navigate(InputMode::Keyboard, "back");
                if self.focus.focused.as_deref().is_some_and(|k| {
                    k.starts_with(accounts::CARD) || k == accounts::ADD || k == "panel:env:disc"
                }) {
                    self.restoring_opener = self.focus.focused.take();
                    return Task::batch([task, Task::done(Message::RestoreOpener)]);
                }
                return task;
            }
            Message::GroundDrawn => {}
            Message::RestoreOpener => {
                if let Some(k) = self.restoring_opener.take()
                    && self.focus.focused.is_none()
                    && self.items().0.iter().any(|i| i.key == k)
                {
                    self.focus.focus(k)
                }
            }
            Message::Navigate(mode, action) => return self.navigate(mode, action),
            Message::Pad(action, family) => {
                family.clone_into(&mut self.family);
                return self.navigate(InputMode::Controller, action);
            }
            Message::Input(mode) => {
                self.input.switch(mode, &mut self.focus);
            }
            Message::Hover(key) => {
                // Hovering a tile selects its game (`hoverGame`).
                if let Some(title) = key.strip_prefix("tile:")
                    && !self.library.shelf_view
                    && self.route.modal.is_empty()
                {
                    if self
                        .focus
                        .focused
                        .as_deref()
                        .is_some_and(|f| f.starts_with("tile:"))
                    {
                        self.focus.focus(key.clone());
                    }
                    self.library.focused = Some(title.to_owned());
                }
                self.input.hover(key);
            }
            Message::Unhover(key) => self.input.unhover(&key),
            Message::Chrome(action) => return self.chrome(action),
            Message::Maximized(maximized) => self.window_state.maximized = maximized,
            Message::Tick(at) => {
                let now = at.saturating_duration_since(self.started);
                self.banners.tick(now, self.playing);
                return library_view::glide_frame(self, at);
            }
            // A banner with somewhere to go takes its action; one without shows the list.
            Message::BannerOpen(id) => {
                let action = self
                    .banners
                    .items
                    .iter()
                    .any(|t| t.id == id && t.action.is_some());
                if action {
                    return notifications_view::take(self, &id, None);
                }
                let now = self.now();
                self.banners.hide(&id, now, self.playing);
                notifications_view::show(self);
            }
            Message::BannerAct(id, at) => return notifications_view::act(self, &id, at),
            Message::BannerDismiss(id) => return notifications_view::dismiss(self, &id),
            Message::UpdateDue => return self.check_update(),
            Message::UpdateChecked(reply) => {
                if let Some(notice) = self.update.checked(self.language, reply) {
                    self.notify(
                        &notice.message,
                        Severity::Info,
                        notice.update.map(Action::AppUpdate),
                    );
                }
            }
            Message::UpdateRan(target, result) => {
                if let Some(notice) = app_update::ran(self.language, &target, result) {
                    let severity = if notice.warning {
                        Severity::Warning
                    } else {
                        Severity::Info
                    };
                    self.notify(&notice.message, severity, None);
                }
            }
            Message::Exited(result) => {
                return self.exited(result, crate::tray_process::request_exit);
            }
            Message::SystemReducedMotion(reduced) => self.system_reduced_motion = reduced,
            Message::WindowOpened(id) => {
                self.window = Some(id);
                return Task::batch([crate::window::refresh(id), self.accessibility_bounds()]);
            }
            Message::Moved(id) => {
                return Task::batch([crate::window::refresh(id), self.accessibility_bounds()]);
            }
            Message::Display(display, scale) => {
                self.display = display;
                crate::icons::set_scale(scale);
            }
            Message::WindowFocused(focused) => {
                self.focused = focused;
                WINDOW_FOCUSED.store(focused, Ordering::SeqCst);
                mygs_bridge::navigation::wake();
                self.accessibility.window_focus(focused);
            }
            Message::WindowSize(size) => {
                self.window_size = size;
                return self.window_task(|id| {
                    Task::batch([
                        window::is_maximized(id).map(Message::Maximized),
                        crate::window::refresh(id),
                        self.accessibility_bounds(),
                    ])
                });
            }
            Message::Library(msg) => return library_view::update(self, msg),
            Message::Game(msg) => return game_view::update(self, msg),
            Message::Downloads(msg) => return downloads_view::update(self, msg),
            Message::Devices(msg) => return devices_view::update(self, msg),
            Message::Notifications(notifications_view::Msg::Reply(
                crate::state::notices::Then::Joined,
                result,
            )) => return devices_view::invitation_reply(self, result),
            Message::Notifications(msg) => return notifications_view::update(self, msg),
            Message::Settings(msg) => {
                if let settings_view::Msg::Press(key) = &msg
                    && let Some(task) = game_view::extension::activate(self, key)
                {
                    return task;
                }
                return settings_view::update(self, msg);
            }
            Message::Accounts(msg) => return accounts::update(self, msg),
            Message::Store(msg) => return store_view::update(self, msg),
            Message::Dialogs(msg) => return dialogs_view::update(self, msg),
            Message::Asks(msg) => return question::update(self, msg),
            Message::Window(key) => {
                if key == crate::ui::dialog::CLOSE {
                    // The focus stays where it is, for the way back from a question.
                    return window_view::confirm(self, &key).unwrap_or_else(Task::none);
                }
                self.focus.focus(key);
                return self.apply(Outcome::Confirm);
            }
            Message::Step(key, to) => {
                self.focus.focus(key);
                return self.apply(Outcome::Move(to));
            }
            Message::Palette(msg) => return crate::palette::update(self, msg),
            Message::Osk(key) => return crate::osk::press(self, key),
            Message::Escape => {
                if self.palette.is_some() {
                    crate::palette::close(self);
                } else if self.typing.is_none() {
                    settings_view::close_row(self);
                } else {
                    self.typing = None;
                }
            }
            Message::CloseRequested => {
                return self.close_requested(crate::tray_process::visible());
            }
            Message::Forwarded(command) => return self.forwarded(command),
        }
        Task::none()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = vec![
            event::listen_with(on_event),
            Subscription::run(crate::accessibility::events),
            Subscription::run(pad_events),
            Subscription::run(crate::background::loan),
            Subscription::run(crate::background::activity),
            Subscription::run(crate::background::now_playing),
            Subscription::run(crate::forward::forwarded),
            window::open_events().map(Message::WindowOpened),
            window::close_requests().map(|_| Message::CloseRequested),
            window::resize_events().map(|(_, size)| Message::WindowSize(size)),
            Subscription::run(system_motion::preferences).map(Message::SystemReducedMotion),
            library_view::ambient::frames(self),
            iced::time::every(UPDATE_POLL).map(|_| Message::UpdateDue),
        ];
        // The banner clock runs only while a banner is up or waiting.
        if self.banners.active() || self.connection.is_some() {
            subscriptions.push(iced::time::every(tokens::MOTION_PEER).map(Message::Tick));
        }
        if self.outgoing.is_some()
            || self.leaving.is_some()
            || self.glide.is_some()
            || self.shelf_motion.moving()
            || self.banner_slots.animating()
            || self.bar.moving()
        {
            subscriptions.push(window::frames().map(Message::Tick));
        }
        if self.library.local_available {
            subscriptions.push(
                iced::time::every(Duration::from_secs(5))
                    .map(|_| Message::Library(library_view::Msg::ChangesPoll)),
            );
        }
        subscriptions.extend(game_view::subscription(self));
        subscriptions.push(downloads_view::subscription(self));
        subscriptions.extend(devices_view::subscription(self));
        subscriptions.push(notifications_view::subscription(self));
        subscriptions.extend(settings_view::subscription(self));
        subscriptions.extend(accounts::subscription(self));
        subscriptions.extend(store_view::subscription(self));
        Subscription::batch(subscriptions)
    }
}

mod keys;
use keys::on_event;
#[cfg(test)]
pub use keys::{key_action, key_message};

/// Pad navigation from the bridge's gilrs reader, which reads only while the window has focus.
fn pad_events() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(64, async |sender| {
        let sender = Mutex::new(sender);
        // Select held half a second opens the command palette.
        mygs_bridge::navigation::spawn_holding_select(
            || WINDOW_FOCUSED.load(Ordering::SeqCst),
            move |step| {
                if let Ok(mut sender) = sender.lock() {
                    let _ = sender.try_send(Message::Pad(step.action, step.family));
                }
            },
        );
        std::future::pending::<()>().await
    })
}

pub(crate) mod exit_policy;
mod lifecycle;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod window_tests;
mod x11;
