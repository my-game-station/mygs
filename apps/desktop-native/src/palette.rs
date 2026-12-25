//! The command palette: one list of games, pages, settings and actions with
//! a fuzzy search. Select held half a second from a pad opens it
//! (`mygs_bridge::navigation::spawn_holding_select`); Escape, B or the same binding closes it.
//! By pad it types through the on-screen keyboard (`osk.rs`). An entry does what its screen
//! does: a game opens its page as its tile does, a setting lands on its row as a Settings
//! search hit does, an action sends the chrome's or the app menu's own message.
use crate::app::{App, Message};
use crate::focus::Direction;
use crate::i18n::{self, Language, tr};
use crate::input::InputMode;
use crate::osk::{self, Key, Osk};
use crate::shell::chrome::Chrome;
use crate::state::dialogs::Dialog;
use crate::state::navigation::{SECTIONS, Section};
use crate::state::settings::{self, Hit};
use crate::state::titles::Mark;
use crate::tokens;
use crate::ui;
use crate::views::{
    dialogs::app as dialogs_view, library as library_view, notifications as notifications_view,
    settings as settings_view,
};
use iced::widget::{column, container, mouse_area, operation, row, text_input};
use iced::{Background, Border, Element, Task};

const INPUT: &str = "palette:input";
/// Rows shown under the query, where there is room for them.
const SHOWN: usize = 6;
/// A row and the gap to the next.
const STEP: f32 = tokens::ROW_HEIGHT + tokens::SPACE_1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Game,
    Page,
    Setting,
    Action,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Refresh,
    Notifications,
    Fullscreen,
    Shortcuts,
    ExitMygs,
    Diagnostics,
    Accounts,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// A title by its key, as its tile opens it.
    Game(String),
    Section(Section),
    /// A Settings category.
    Category(&'static str),
    Setting(Hit),
    Action(Act),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub kind: Kind,
    pub label: String,
    /// What it is, or where it sits (a setting's category), shown after the label.
    pub detail: String,
    pub target: Target,
}

/// The open palette.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Palette {
    pub query: String,
    pub selected: usize,
    /// The keyboard, when a pad opened it.
    pub osk: Option<Osk>,
    /// The pad is on the keys rather than the list.
    pub on_keys: bool,
    focus_before: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Msg {
    Query(String),
    /// Enter in the query: the lit entry.
    Submit,
    /// A click on a row.
    Run(usize),
    Key(Key),
}

/// Word starts: the first letter and every letter after a space or a mark.
fn word_starts(label: &[char]) -> Vec<usize> {
    (0..label.len())
        .filter(|&i| label[i].is_alphanumeric() && (i == 0 || !label[i - 1].is_alphanumeric()))
        .collect()
}

/// The optimal string alignment distance (edits and swaps of neighbours).
fn distance(a: &[char], b: &[char]) -> usize {
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, line) in d.iter_mut().enumerate() {
        line[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

/// How well `query` names `label`, higher first: the label's start, a word's start, the
/// words' initials, anywhere, the letters in order, then one typo at a word's start
/// (three letters and more). `None` is no match.
pub fn score(query: &str, label: &str) -> Option<u32> {
    let q: Vec<char> = i18n::searched(query.trim()).chars().collect();
    if q.is_empty() {
        return Some(0);
    }
    let l: Vec<char> = i18n::searched(label).chars().collect();
    let starts = word_starts(&l);
    let at = |i: usize| l[i..].starts_with(&q);
    if at(0) {
        return Some(600);
    }
    if starts.iter().any(|&i| at(i)) {
        return Some(500);
    }
    let initials: Vec<char> = starts.iter().map(|&i| l[i]).collect();
    if q.len() > 1 && initials.starts_with(&q) {
        return Some(400);
    }
    if (0..l.len()).any(at) {
        return Some(300);
    }
    let mut letters = l.iter();
    if q.iter().all(|c| letters.any(|x| x == c)) {
        return Some(200);
    }
    let typo = q.len() >= 3
        && starts.iter().any(|&i| {
            (q.len() - 1..=q.len() + 1)
                .filter(|n| i + n <= l.len())
                .any(|n| distance(&q, &l[i..i + n]) <= 1)
        });
    typo.then_some(100)
}

/// The entries that match, best first: by score, then the shorter label, then the kind.
pub fn rank(query: &str, entries: Vec<Entry>) -> Vec<Entry> {
    let mut found: Vec<(u32, Entry)> = entries
        .into_iter()
        .filter_map(|e| score(query, &e.label).map(|s| (s, e)))
        .collect();
    found.sort_by(|(a, x), (b, y)| {
        b.cmp(a)
            .then(x.label.chars().count().cmp(&y.label.chars().count()))
            .then(x.kind.cmp(&y.kind))
            .then(x.label.cmp(&y.label))
    });
    found.into_iter().map(|(_, e)| e).collect()
}

fn action_label(language: Language, act: Act) -> String {
    match act {
        Act::Refresh => i18n::t(language, "window.refresh"),
        Act::Notifications => i18n::t(language, "window.notifications"),
        Act::Fullscreen => i18n::t(language, "window.enterFullscreen"),
        Act::Shortcuts => i18n::t(language, "footer.shortcuts"),
        Act::Diagnostics => tr("Diagnostics").into(),
        Act::Accounts => tr("Accounts").into(),
        Act::ExitMygs => i18n::t(language, "window.exit"),
    }
}

/// Every entry: the titles the shelf can show (not hidden ones), the sections and Settings
/// categories, each Settings row, and the app's actions.
pub fn entries(app: &App) -> Vec<Entry> {
    let language = app.language;
    let entry = |kind, label: String, detail: String, target| Entry {
        kind,
        label,
        detail,
        target,
    };
    let mut out: Vec<Entry> = app
        .library
        .titles()
        .into_iter()
        .filter(|t| !app.library.marked(t, Mark::Hidden))
        .map(|t| {
            let name = app.library.games[t.first].title.clone();
            let word = i18n::t(language, "notif.game");
            entry(Kind::Game, name, word, Target::Game(t.key))
        })
        .collect();
    out.extend(SECTIONS.iter().map(|s| {
        entry(
            Kind::Page,
            s.title(language),
            String::new(),
            Target::Section(*s),
        )
    }));
    for category in settings::shown_categories(app.library.local_available) {
        let place = settings_view::category_label(language, category);
        out.push(entry(
            Kind::Page,
            place.clone(),
            Section::Settings.title(language),
            Target::Category(category),
        ));
        for r in app.settings_page.found(category, &app.settings) {
            let label = i18n::setting_text(language, &r.key, &r.label);
            let hit = Hit {
                category,
                group: settings_view::group_label(language, &r.group),
                key: r.key,
                label: r.label,
                advanced: r.advanced,
            };
            out.push(entry(
                Kind::Setting,
                label,
                place.clone(),
                Target::Setting(hit),
            ));
        }
    }
    for act in [
        Act::Refresh,
        Act::Notifications,
        Act::Fullscreen,
        Act::Shortcuts,
        Act::ExitMygs,
        Act::Diagnostics,
        Act::Accounts,
    ] {
        out.push(entry(
            Kind::Action,
            action_label(language, act),
            i18n::t(language, "palette.action"),
            Target::Action(act),
        ));
    }
    out
}

/// How many rows leave the whole keyboard in the window.
fn shown(app: &App) -> usize {
    let card = 2. * tokens::DIALOG_PAD + tokens::SPACE_10 + 2. * tokens::SPACE_4 + osk::HEIGHT;
    let window = app.window_size.height - tokens::WINDOW_CHROME_HEIGHT - 2. * tokens::SPACE_3;
    let typing = app.palette.as_ref().is_some_and(|p| p.osk.is_some());
    if typing {
        (((window - card + tokens::SPACE_1) / STEP) as usize).clamp(1, SHOWN)
    } else {
        SHOWN
    }
}

/// What the query finds; with no query, the pages and the actions.
pub fn results(app: &App) -> Vec<Entry> {
    let Some(palette) = &app.palette else {
        return Vec::new();
    };
    let all = entries(app);
    let found = if palette.query.trim().is_empty() {
        all.into_iter()
            .filter(|e| matches!(e.kind, Kind::Page | Kind::Action))
            .collect()
    } else {
        rank(&palette.query, all)
    };
    found.into_iter().take(shown(app)).collect()
}

/// Opens the palette over the window; a pad's opening brings the keyboard.
pub fn open(app: &mut App, pad: bool) -> Task<Message> {
    app.palette = Some(Palette {
        osk: pad.then(Osk::default),
        on_keys: pad,
        focus_before: app.focus.focused.clone(),
        ..Palette::default()
    });
    app.focus.focus(INPUT);
    // Settings entries come from the pages the host serves.
    let reads = app.settings_page.read_all(&app.settings);
    Task::batch([operation::focus(INPUT), settings_view::read(reads)])
}

/// Closes it; focus returns to what had it.
pub fn close(app: &mut App) {
    if let Some(palette) = app.palette.take() {
        let back = palette
            .focus_before
            .unwrap_or_else(|| app.route.section.focus_key());
        app.focus.focus(back);
    }
}

/// While open the palette has every key and button; `palette` opens it when no dialog is up.
pub fn navigate(app: &mut App, mode: InputMode, action: &str) -> Option<Task<Message>> {
    if app.palette.is_none() {
        let free = app.route.modal.is_empty() && app.typing.is_none();
        return (action == "palette" && free).then(|| open(app, mode == InputMode::Controller));
    }
    let count = results(app).len();
    let palette = app.palette.as_mut()?;
    match action {
        "back" | "palette" => {
            close(app);
            return Some(Task::none());
        }
        "confirm" if !palette.on_keys => return Some(run_selected(app)),
        _ => {}
    }
    if let Some(direction) = crate::state::navigation::direction(action) {
        if palette.on_keys {
            let osk = palette.osk.as_mut()?;
            if !osk.step(direction) && direction == Direction::Up && count > 0 {
                palette.on_keys = false;
                palette.selected = count - 1;
            }
        } else {
            match direction {
                Direction::Up => palette.selected = palette.selected.saturating_sub(1),
                Direction::Down if palette.selected + 1 < count => palette.selected += 1,
                Direction::Down if palette.osk.is_some() => palette.on_keys = true,
                _ => {}
            }
        }
        return Some(Task::none());
    }
    let key = palette.osk.as_ref().and_then(|osk| osk.key_for(action));
    Some(key.map_or_else(Task::none, |key| type_key(app, key)))
}

fn type_key(app: &mut App, key: Key) -> Task<Message> {
    let Some(palette) = app.palette.as_mut() else {
        return Task::none();
    };
    let mut osk = palette.osk.clone().unwrap_or_default();
    let mut query = palette.query.clone();
    let done = osk.press(key, &mut query);
    palette.osk = Some(osk);
    if done {
        return run_selected(app);
    }
    set_query(app, query);
    Task::none()
}

fn set_query(app: &mut App, query: String) {
    if let Some(palette) = app.palette.as_mut() {
        palette.query = query;
        palette.selected = 0;
    }
}

fn run_selected(app: &mut App) -> Task<Message> {
    let at = app.palette.as_ref().map_or(0, |p| p.selected);
    run_at(app, at)
}

fn run_at(app: &mut App, at: usize) -> Task<Message> {
    let Some(entry) = results(app).into_iter().nth(at) else {
        return Task::none();
    };
    close(app);
    run(app, entry.target)
}

/// An entry's action, through the same messages its own screen sends.
pub fn run(app: &mut App, target: Target) -> Task<Message> {
    match target {
        Target::Game(key) => {
            app.go(Section::Library);
            library_view::update(app, library_view::Msg::Open(key))
        }
        Target::Section(section) => {
            app.go(section);
            Task::none()
        }
        Target::Category(category) => settings_view::open_at(app, category),
        Target::Setting(hit) => {
            settings_view::enter(app);
            settings_view::open_hit(app, &hit)
        }
        Target::Action(Act::Refresh) => app.chrome(Chrome::Refresh),
        Target::Action(Act::Fullscreen) => app.chrome(Chrome::Fullscreen),
        Target::Action(Act::Accounts) => settings_view::accounts::show(app),
        Target::Action(Act::Notifications) => {
            notifications_view::show(app);
            Task::none()
        }
        Target::Action(Act::Shortcuts) => {
            dialogs_view::open(app, Dialog::Shortcuts);
            Task::none()
        }
        Target::Action(Act::Diagnostics) => dialogs_view::diagnostics(app),
        Target::Action(Act::ExitMygs) => {
            dialogs_view::open(app, Dialog::ExitMygs);
            Task::none()
        }
    }
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Query(query) => set_query(app, query),
        Msg::Submit => return run_selected(app),
        Msg::Run(at) => return run_at(app, at),
        Msg::Key(key) => return type_key(app, key),
    }
    Task::none()
}

pub fn overlay(app: &App) -> Option<Element<'_, Message>> {
    let palette = app.palette.as_ref()?;
    let colours = tokens::DARK;
    let lit = app.input.mode.shows_focus();
    let hint = i18n::t(app.language, "palette.search");
    let input = ui::field::input(&hint, &palette.query, false, colours)
        .id(INPUT)
        .on_input(|q| Message::Palette(Msg::Query(q)))
        .on_submit(Message::Palette(Msg::Submit))
        .size(tokens::TYPE_16)
        .padding(0)
        .style(move |_, _| text_input::Style {
            background: Background::Color(iced::Color::TRANSPARENT),
            border: Border::default(),
            icon: colours.muted,
            placeholder: colours.muted,
            value: colours.fg,
            selection: colours.accent_soft,
        });
    let query = container(
        row![
            ui::icon("search", tokens::TYPE_16, colours.muted),
            crate::accessibility::keyed(
                || INPUT.into(),
                crate::accessibility::entry(
                    input,
                    &hint,
                    accesskit::Role::SearchInput,
                    Some(&palette.query),
                    true
                )
            )
        ]
        .spacing(tokens::SPACE_2)
        .align_y(iced::Alignment::Center),
    )
    .height(tokens::SPACE_10)
    .center_y(tokens::SPACE_10)
    .padding([0.0, tokens::SPACE_3])
    .style(move |_| container::Style {
        background: Some(Background::Color(colours.raised)),
        border: Border {
            radius: tokens::RADIUS_CONTROL.into(),
            ..Default::default()
        },
        ..Default::default()
    });
    let found = results(app);
    let none = found.is_empty() && !palette.query.trim().is_empty();
    let mut list = column![].spacing(tokens::SPACE_1);
    if none {
        list = list.push(ui::dialog::line(
            i18n::t(app.language, "palette.none"),
            colours,
        ));
    }
    for (i, entry) in found.into_iter().enumerate() {
        let lit = lit && !palette.on_keys && palette.selected == i;
        let row = ui::row::Row::new(entry.label, ui::row::End::value(entry.detail), lit);
        list = list.push(
            mouse_area(crate::accessibility::keyed(
                || format!("palette:result:{i}"),
                crate::accessibility::mark(
                    row.view(colours, Some(Message::Palette(Msg::Run(i)))),
                    || crate::accessibility::Spec {
                        selected: Some(palette.selected == i),
                        ..crate::accessibility::Spec::new(accesskit::Role::GenericContainer, "")
                    },
                ),
            ))
            .on_enter(Message::Input(InputMode::Mouse)),
        );
    }
    let mut list = container(list);
    if palette.osk.is_some() {
        // It keeps its height as results come and go, so the keyboard never moves.
        list = list.height(shown(app) as f32 * STEP - tokens::SPACE_1);
    }
    let mut parts = vec![query.into(), list.into()];
    if let Some(osk) = &palette.osk {
        parts.push(osk::keys(osk, lit && palette.on_keys, colours, |k| {
            Message::Palette(Msg::Key(k))
        }));
    }
    let parts = column(parts).spacing(tokens::SPACE_4);
    Some(ui::dialog::card(parts.into(), true, || Message::Escape))
}

pub(crate) fn accessibility_focus_key(app: &App) -> Option<String> {
    let palette = app.palette.as_ref()?;
    if palette.on_keys
        && let Some(osk) = &palette.osk
    {
        return Some(osk.accessibility_key());
    }
    Some(
        if !app.input.mode.shows_focus() || results(app).is_empty() {
            INPUT.into()
        } else {
            format!("palette:result:{}", palette.selected)
        },
    )
}

pub(crate) fn accessibility_focus(app: &mut App, key: &str) {
    if let Some(palette) = &mut app.palette
        && let Some(osk) = &mut palette.osk
        && osk.accessibility_focus(key)
    {
        palette.on_keys = true;
        return;
    }
    if let Some(palette) = &mut app.palette
        && let Some(index) = key
            .strip_prefix("palette:result:")
            .and_then(|i| i.parse().ok())
    {
        palette.selected = index;
        palette.on_keys = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::library::Msg as LibraryMsg;
    use serde_json::json;

    fn game(label: &str) -> Entry {
        Entry {
            kind: Kind::Game,
            label: label.into(),
            detail: String::new(),
            target: Target::Game(label.into()),
        }
    }

    fn labels(query: &str, names: &[&str]) -> Vec<String> {
        rank(query, names.iter().map(|n| game(n)).collect())
            .into_iter()
            .map(|e| e.label)
            .collect()
    }

    #[test]
    fn the_start_then_word_starts_rank_first_and_one_typo_is_forgiven() {
        assert_eq!(
            labels("port", &["Teleporter", "Spore Portal", "Portal 2"]),
            ["Portal 2", "Spore Portal", "Teleporter"]
        );
        assert_eq!(
            labels("life", &["Lifeless Planet", "Half-Life", "Afterlife"]),
            ["Lifeless Planet", "Half-Life", "Afterlife"]
        );
        assert_eq!(
            labels("hl", &["Hollow", "Half-Life"]),
            ["Half-Life", "Hollow"]
        );
        // One wrong, missing, extra or swapped letter still finds it; two do not.
        for typo in ["pirtal", "protal", "porrtal"] {
            assert_eq!(labels(typo, &["Portal 2", "Doom"]), ["Portal 2"], "{typo}");
        }
        assert!(labels("pirtak", &["Portal 2"]).is_empty());
        assert!(labels("xyz", &["Portal 2"]).is_empty());
        assert_eq!(score("", "Portal 2"), Some(0));
        assert_eq!(score("اصوات", "أصوات التنقل"), Some(600));
    }

    fn app() -> App {
        let mut app = App::default();
        let _ = app.update(Message::Bootstrapped(Ok(json!({
            "settings": {"language": "en", "view": "grid",
                         "favorites": [], "hidden": []},
            "profiles": [],
            "localAvailable": true,
        }))));
        let _ = app.update(Message::Library(LibraryMsg::Read(
            "local".into(),
            Ok(json!({"online": true, "games": [
                {"id": "steam:620", "title": "Portal 2", "source": "steam", "source_id": "620"},
                {"id": "local:7", "title": "Doom", "source": "local"},
            ]})),
        )));
        settings_view::serve_all(&mut app);
        app
    }

    fn nav(app: &mut App, mode: InputMode, action: &'static str) {
        let _ = app.update(Message::Navigate(mode, action));
    }

    #[test]
    fn entries_are_games_pages_settings_and_actions() {
        let app = app();
        let all = entries(&app);
        let has = |kind, label: &str| all.iter().any(|e| e.kind == kind && e.label == label);
        assert!(has(Kind::Game, "Portal 2") && has(Kind::Game, "Doom"));
        assert!(has(Kind::Page, "Downloads") && has(Kind::Page, "Appearance"));
        assert!(all.iter().any(|e| matches!(
            &e.target,
            Target::Setting(hit) if hit.key == "app.language"
        )));
        assert!(has(Kind::Action, "Refresh library") && has(Kind::Action, "Exit MyGS"));
    }

    #[test]
    fn ctrl_k_is_ignored_like_the_web_keyboard_handler() {
        for status in [iced::event::Status::Ignored, iced::event::Status::Captured] {
            for k in ["k", "K"] {
                assert!(
                    crate::app::key_message(
                        &iced::keyboard::Key::Character(k.into()),
                        iced::keyboard::Modifiers::CTRL,
                        status
                    )
                    .is_none()
                );
            }
        }
    }

    #[test]
    fn escape_and_b_close_and_focus_returns() {
        let mut app = app();
        nav(&mut app, InputMode::Keyboard, "palette");
        let opened = app.palette.as_ref().expect("open");
        assert!(opened.osk.is_none(), "the keyboard types itself");
        let _ = app.update(Message::Escape);
        assert!(app.palette.is_none());
        assert_eq!(app.focused_section(), Some(Section::Library));
        nav(&mut app, InputMode::Keyboard, "palette");
        nav(&mut app, InputMode::Controller, "back");
        assert!(app.palette.is_none());
        // A dialog keeps the pad: the palette waits until it closes.
        nav(&mut app, InputMode::Controller, "app-menu");
        nav(&mut app, InputMode::Controller, "palette");
        assert!(app.palette.is_none());
    }

    #[test]
    fn keyboard_query_ranks_and_enter_opens_the_game_as_its_tile_does() {
        let mut app = app();
        nav(&mut app, InputMode::Keyboard, "palette");
        let _ = app.update(Message::Palette(Msg::Query("prtal".into())));
        assert_eq!(results(&app)[0].label, "Portal 2");
        let _ = app.update(Message::Palette(Msg::Submit));
        assert!(app.palette.is_none());
        assert_eq!(app.route.selected.as_deref(), Some("local:steam:620"));
        // The Downloads tab, then the Downloads settings: Down then Enter takes the second.
        nav(&mut app, InputMode::Keyboard, "palette");
        let _ = app.update(Message::Palette(Msg::Query("downloads".into())));
        let found = results(&app);
        assert_eq!(found[0].target, Target::Section(Section::Downloads));
        assert_eq!(found[1].target, Target::Category("Downloads"));
        nav(&mut app, InputMode::Keyboard, "down");
        assert_eq!(app.palette.as_ref().unwrap().selected, 1);
        let _ = app.update(Message::Palette(Msg::Submit));
        assert_eq!(app.route.section, Section::Settings);
        assert_eq!(app.route.selected, None);
        assert_eq!(app.settings_page.category, Some("Downloads"));
    }

    #[test]
    fn a_setting_lands_on_its_row_as_a_settings_search_hit_does() {
        let mut app = app();
        nav(&mut app, InputMode::Keyboard, "palette");
        let _ = app.update(Message::Palette(Msg::Query("language".into())));
        let at = results(&app)
            .iter()
            .position(|e| matches!(&e.target, Target::Setting(h) if h.key == "app.language"))
            .expect("the Language row");
        let _ = app.update(Message::Palette(Msg::Run(at)));
        assert_eq!(app.route.section, Section::Settings);
        assert_eq!(app.settings_page.category, Some("Appearance"));
        assert_eq!(
            app.focus.focused.as_deref(),
            Some("settings:row:app.language")
        );
    }

    #[test]
    fn a_held_select_opens_it_with_the_keyboard_and_the_pad_types_and_runs() {
        let mut app = app();
        let pad = InputMode::Controller;
        nav(&mut app, pad, "palette");
        let opened = app.palette.as_ref().unwrap();
        assert!(opened.osk.is_some() && opened.on_keys);
        // d, o, o: down a row to q, right twice to e... walk to the letters by the grid.
        let type_char = |app: &mut App, c: char| {
            let rows = crate::osk::rows(false, false);
            let (r, col) = rows
                .iter()
                .enumerate()
                .find_map(|(r, keys)| keys.iter().position(|k| *k == Key::Char(c)).map(|i| (r, i)))
                .unwrap();
            let osk = app.palette.as_mut().unwrap().osk.as_mut().unwrap();
            osk.row = r;
            osk.col = col;
            nav(app, pad, "confirm");
        };
        for c in "doo".chars() {
            type_char(&mut app, c);
        }
        assert_eq!(app.palette.as_ref().unwrap().query, "doo");
        nav(&mut app, pad, "filters");
        assert_eq!(app.palette.as_ref().unwrap().query, "do", "X deletes");
        // Up from the top row moves into the list; A there runs the lit entry.
        let osk = app.palette.as_mut().unwrap().osk.as_mut().unwrap();
        osk.row = 0;
        nav(&mut app, pad, "up");
        assert!(!app.palette.as_ref().unwrap().on_keys);
        let lit = results(&app)[app.palette.as_ref().unwrap().selected]
            .label
            .clone();
        nav(&mut app, pad, "confirm");
        assert!(app.palette.is_none());
        assert!(!lit.is_empty());
        // Done on the keys runs the top entry.
        nav(&mut app, pad, "palette");
        type_char(&mut app, 'd');
        type_char(&mut app, 'o');
        type_char(&mut app, 'o');
        let osk = app.palette.as_mut().unwrap().osk.as_mut().unwrap();
        osk.row = 4;
        osk.col = 4;
        nav(&mut app, pad, "confirm");
        assert!(app.palette.is_none());
        assert_eq!(app.route.selected.as_deref(), Some("local:local:7"));
    }

    #[test]
    fn the_keyboard_types_into_a_text_field_by_pad() {
        let mut app = app();
        let pad = InputMode::Controller;
        let _ = app.update(Message::Open(Section::Settings));
        app.focus.focus("settings:search");
        nav(&mut app, pad, "confirm");
        let typing = app.typing.as_mut().expect("the keyboard is up");
        assert_eq!(typing.key, "settings:search");
        // Down to q, then t is five to the right.
        typing.osk.row = 1;
        typing.osk.col = 4;
        nav(&mut app, pad, "confirm");
        nav(&mut app, pad, "menu");
        assert_eq!(app.settings_page.query, "t ");
        nav(&mut app, pad, "filters");
        assert_eq!(app.settings_page.query, "t");
        nav(&mut app, pad, "back");
        assert!(app.typing.is_none());
        assert_eq!(app.settings_page.query, "t", "what was typed stays");
        // The mouse and the keyboard type for themselves.
        app.focus.focus("settings:search");
        nav(&mut app, InputMode::Keyboard, "confirm");
        assert!(app.typing.is_none());
        // The Library's search, too, with Done as its Enter.
        let _ = app.update(Message::Open(Section::Library));
        app.focus.focus(library_view::SEARCH_ID);
        nav(&mut app, pad, "confirm");
        let typing = app.typing.as_mut().expect("the keyboard is up");
        typing.osk.row = 2;
        typing.osk.col = 2;
        nav(&mut app, pad, "confirm");
        assert_eq!(app.route.query, "d");
        let typing = app.typing.as_mut().unwrap();
        typing.osk.row = 4;
        typing.osk.col = 4;
        nav(&mut app, pad, "confirm");
        assert!(app.typing.is_none());
    }

    #[test]
    fn the_palette_says_what_it_searches_and_names_games_and_actions_in_the_language() {
        use crate::test_support::texts;
        let mut app = app();
        app.language = Language::Ar;
        nav(&mut app, InputMode::Keyboard, "palette");
        let pages = texts(overlay(&app).unwrap());
        assert!(!pages.iter().any(|w| w == "Page"), "{pages:?}");
        let action = action_label(Language::Ar, Act::Diagnostics);
        for (query, word) in [("Portal", "لعبة"), (action.as_str(), "إجراء")] {
            let _ = app.update(Message::Palette(Msg::Query(query.into())));
            let found = texts(overlay(&app).unwrap());
            assert!(found.iter().any(|w| w.ends_with(word)), "{found:?}");
        }
        app.language = Language::En;
        let _ = app.update(Message::Palette(Msg::Query("zzzz".into())));
        let none = texts(overlay(&app).unwrap());
        assert_eq!(none.last().unwrap(), "Nothing found");
    }

    #[test]
    fn a_small_window_shows_every_key_under_the_list() {
        let mut app = app();
        app.window_size = iced::Size::new(800., 560.);
        nav(&mut app, InputMode::Controller, "palette");
        assert!(!results(&app).is_empty());
        let mut stage = crate::test_support::Stage::new(app.window_size);
        for key in ["osk:0:0", "osk:4:4"] {
            let place = stage.find(app.view_with_accessibility(true), key).unwrap();
            assert_eq!(place.height, tokens::SPACE_10, "{key}");
            assert!(place.y + place.height < app.window_size.height, "{key}");
        }
        // Up from the keys lands on a row that is drawn.
        nav(&mut app, InputMode::Controller, "up");
        let at = app.palette.as_ref().unwrap().selected;
        let row = format!("palette:result:{at}");
        assert!(
            stage
                .find(app.view_with_accessibility(true), &row)
                .is_some()
        );
    }

    #[test]
    fn switching_input_never_changes_the_palette_layout() {
        let mut app = app();
        nav(&mut app, InputMode::Controller, "palette");
        let boxes = |app: &App| crate::input::layout_boxes(overlay(app).unwrap());
        let pad = boxes(&app);
        let _ = app.update(Message::Input(InputMode::Mouse));
        assert_eq!(pad, boxes(&app));
        // No match: the card keeps its size, so the keyboard stays under the thumb.
        let _ = app.update(Message::Palette(Msg::Query("zzzz".into())));
        assert_eq!(pad[..3], boxes(&app)[..3]);
    }
}
