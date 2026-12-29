//! How the first open looks: one page in the middle of the window, the steps as dots under it.
use super::*;
use crate::i18n::later;
use crate::shell::{chrome::Chrome, footer, ground};
use crate::state::onboarding::MENU;
use crate::state::stores::AccountView;
use crate::tokens::{self, Palette};
use crate::ui::button::Look;
use crate::ui::row::{End, Row, note};
use crate::ui::{self, cover, hints::Control, loading, motion, tilt};
use crate::views::hot;
use iced::widget::{
    Space, column, container, image, mouse_area, row, scrollable, stack, svg, text,
};
use iced::{Alignment, Border, Color, Element, Font, Length, Size};
use std::sync::LazyLock;

/// Where MyGS is got: what the code under the picture opens, its name and its picture.
const GET: [(&str, &str, &str); 3] = [
    (
        "smartphone",
        later("Phone or tablet"),
        "get.mygamestation.app/phone",
    ),
    ("tv", later("TV"), "get.mygamestation.app/tv"),
    (
        "laptop",
        later("Another Linux device"),
        "get.mygamestation.app/linux",
    ),
];
static CODES: LazyLock<[Option<image::Handle>; 3]> =
    LazyLock::new(|| GET.map(|(_, _, at)| ui::qr::sign_in(&format!("https://{at}"))));

fn lit(app: &App, key: &str) -> bool {
    library::lit(app, key)
}

pub(super) struct Button {
    pub key: &'static str,
    label: String,
    icon: Option<&'static str>,
}

/// The page's two buttons, the way out first. Nothing is asked while it looks.
pub(super) fn buttons(app: &App) -> Vec<Button> {
    let o = &app.onboarding;
    let button = |key, label: &str| Button {
        key,
        label: label.to_owned(),
        icon: None,
    };
    let two = |other, main| vec![button(OTHER, other), button(MAIN, main)];
    match o.page() {
        None | Some(Page::Looking) => vec![],
        Some(Page::Install) => two(tr("Not now"), tr("Install")),
        Some(Page::Command(_)) => two(tr("Not now"), tr("Continue")),
        Some(Page::Games) => {
            let mut both = two(tr("Add a folder"), tr("Continue"));
            both[0].icon = Some("folder");
            both
        }
        Some(Page::Folder) => {
            let picked = o.folder.as_ref().map_or(0, |folder| folder.picked().len());
            let add = crate::i18n::count(picked, "Add 1 game", "Add {n} games");
            let add = if picked == 0 {
                tr("Continue").into()
            } else {
                add
            };
            two(tr("Cancel"), &add)
        }
        Some(Page::Covers) => two(tr("Skip"), tr("Connect")),
        Some(Page::Devices) => two(tr("Back"), tr("Done")),
        Some(Page::Stores | Page::Extras | Page::Firewall(_)) => two(tr("Back"), tr("Continue")),
    }
}

/// A store's card: its focus key while it takes a press.
pub(super) struct Store {
    pub key: Option<String>,
    view: AccountView,
}

/// The stores in the order everybody knows them.
pub(super) fn stores(app: &App) -> Vec<Store> {
    let mut views = accounts::views(app);
    let place = |v: &AccountView| {
        let known = ["steam", "epic", "gog", "amazon"];
        known
            .iter()
            .position(|id| *id == v.store)
            .unwrap_or(known.len())
    };
    views.sort_by_key(place);
    let open = |v: &AccountView| !v.signed_in && v.connect && !v.connect_disabled;
    let cards = views.into_iter().map(|view| Store {
        key: open(&view).then(|| format!("{}{}", accounts::PICK, view.store)),
        view,
    });
    cards.collect()
}

/// Words with no alignment of their own: iced draws an aligned Arabic line outside its box
/// (`ui::start`). The column centres them.
fn heading<'a>(words: impl Into<String>) -> Element<'a, Message> {
    let words = words.into();
    crate::accessibility::mark(
        text(ui::words(words.clone()))
            .size(tokens::TYPE_28)
            .font(ui::display(&words))
            .line_height(text::LineHeight::Relative(tokens::TITLE_HEIGHT))
            .shaping(text::Shaping::Advanced)
            .into(),
        || crate::accessibility::Spec::heading(1),
    )
}

fn words<'a>(words: impl Into<String>, size: f32, ink: Color) -> iced::widget::Text<'a> {
    text(ui::words(words))
        .size(size)
        .color(ink)
        .shaping(text::Shaping::Advanced)
}

fn box_<'a>(
    content: impl Into<Element<'a, Message>>,
    ink: Color,
    radius: f32,
) -> container::Container<'a, Message> {
    container(content).style(move |_| container::Style {
        background: Some(ink.into()),
        border: Border::default().rounded(radius),
        ..Default::default()
    })
}

/// The mark of a row that can be ticked.
fn check<'a>(on: bool, p: Palette) -> Element<'a, Message> {
    let mark: Element<'a, Message> = if on {
        ui::icon("check", tokens::CHROME_ICON, p.on_accent).into()
    } else {
        Space::new().into()
    };
    container(mark)
        .center(tokens::CHECK)
        .style(move |_| container::Style {
            background: on.then_some(p.accent.into()),
            border: Border {
                radius: tokens::CHECK_RADIUS.into(),
                width: if on { 0. } else { tokens::SEGMENT_GAP },
                color: p.key_line,
            },
            ..Default::default()
        })
        .into()
}

fn tick_row<'a>(
    app: &App,
    key: String,
    on: bool,
    row: Row<'a, Message>,
    p: Palette,
) -> Element<'a, Message> {
    let send = (!app.onboarding.busy).then(|| press(&key));
    let name = row.label.clone();
    let semantic = crate::accessibility::press(
        || crate::accessibility::Spec {
            role: accesskit::Role::CheckBox,
            checked: Some(on),
            ..crate::accessibility::Spec::button(&name, send.is_some())
        },
        &send,
    );
    let row = Row {
        busy: true,
        lit: lit(app, &key),
        ..row
    };
    hot(row.said(p, send, semantic), &key)
}

fn list<'a>(rows: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    column(rows)
        .spacing(tokens::SPACE_2)
        .width(tokens::SETUP_WIDTH)
        .into()
}

/// What to know before the RecompGS list is added.
const WARNINGS: [&str; 3] = [
    later("Made by other projects, not by MyGS"),
    later("Not tested by MyGS"),
    later("You need your own copy of each game"),
];

/// A row with a switch, and what to know before it is turned on.
#[allow(clippy::too_many_arguments)]
fn switch<'a>(
    app: &App,
    key: &str,
    on: bool,
    icon: &'static str,
    name: &str,
    about: &str,
    warnings: &[&'static str],
    p: Palette,
) -> Element<'a, Message> {
    let mut row = Row::new(name, End::fixed(ui::row::track(key, on, p)), false);
    row.lead = Some((ui::icon(icon, tokens::ICON, p.muted).into(), 0.));
    row.note = Some(note(about.to_owned(), p.muted));
    let send = (!app.onboarding.busy).then(|| press(key));
    let said: Vec<_> = warnings.iter().map(|line| tr(line)).collect();
    let semantic = crate::accessibility::press(
        || crate::accessibility::Spec {
            role: accesskit::Role::Switch,
            checked: Some(on),
            value: (!said.is_empty()).then(|| said.join(". ")),
            ..crate::accessibility::Spec::button(name, send.is_some())
        },
        &send,
    );
    let mut card = column![row.parts(p, p.fg, p.fg)];
    if !said.is_empty() {
        let lines = said.iter().map(|line| {
            row![
                ui::icon("info", tokens::TYPE_16, p.warn),
                words(*line, tokens::TYPE_14, p.fg)
            ]
            .spacing(tokens::SPACE_3)
            .align_y(Alignment::Center)
            .into()
        });
        // Under the name, not under the icon.
        let start = ui::row::PAD + tokens::ICON + tokens::SPACE_4;
        let lines = column(lines).spacing(tokens::SPACE_2);
        card = card.push(container(lines).padding(iced::Padding {
            top: 0.,
            right: ui::row::PAD,
            bottom: tokens::SPACE_4,
            left: start,
        }));
    }
    let ground = ui::row::row_button(card.into(), lit(app, key), false, p, send);
    hot(crate::accessibility::control(ground, semantic), key)
}

/// A page's title, the line under it, and what it is about.
struct Shown<'a> {
    top: Option<Element<'a, Message>>,
    title: String,
    line: Option<String>,
    body: Option<Element<'a, Message>>,
}

fn page_of<'a>(title: &str, line: Option<&str>, body: Element<'a, Message>) -> Shown<'a> {
    Shown {
        top: None,
        title: title.to_owned(),
        line: line.map(str::to_owned),
        body: Some(body),
    }
}

fn shown(app: &App, page: Page) -> Shown<'_> {
    let p = tokens::DARK;
    let o = &app.onboarding;
    match page {
        Page::Looking => Shown {
            top: Some(logo()),
            title: String::new(),
            line: None,
            body: Some(loading::spinner(tokens::SPACE_6, p.loading, 0.)),
        },
        Page::Install => {
            let items = o.to_install();
            let menu = items.iter().any(|(item, _)| item.id == MENU);
            let password = o.ticked().iter().any(|item| item.id != MENU);
            let rows = items.into_iter().map(|(item, on)| {
                let mut row = Row::new(item.title(), End::value(""), false);
                row.lead = Some((check(on, p), 0.));
                let from = o.leaves.as_ref().filter(|_| item.id == MENU);
                row.note = from.map(|folder| {
                    let words = crate::i18n::tr_with(
                        "Moves this file out of {folder}",
                        &[("folder", folder)],
                    );
                    note(words, p.muted)
                });
                tick_row(app, format!("{ITEM}{}", item.id), on, row, p)
            });
            let title = if menu {
                tr("Install MyGS")
            } else {
                tr("Finish the install")
            };
            let line = password.then(|| tr("Asks for your password once"));
            Shown {
                top: Some(logo()),
                ..page_of(title, line, list(rows.collect()))
            }
        }
        Page::Command(at) => page_of(
            o.items[at].title(),
            Some(tr("Run this in a terminal")),
            column![
                commands(app, at, p),
                loading::waiting(tr("Waiting for the command").into(), p)
            ]
            .spacing(tokens::SPACE_6)
            .align_x(Alignment::Center)
            .into(),
        ),
        Page::Firewall(at) => page_of(
            tr("Let your devices connect"),
            Some(tr("Only if your system has a firewall")),
            commands(app, at, p),
        ),
        Page::Games => games(app, p),
        Page::Folder => {
            let folder = o.folder.as_ref();
            let title = folder.map(|folder| folder.title()).unwrap_or_default();
            page_of(&title, None, found(app, p))
        }
        Page::Stores => page_of(tr("Sign in to your stores"), None, store_cards(app, p)),
        Page::Covers => page_of(
            tr("Get covers for all your games"),
            Some(tr(
                "Covers, backgrounds and descriptions come from IGDB. It is free and needs your own key.",
            )),
            key_panels(app, p),
        ),
        Page::Extras => {
            let list_row = o.offers_recompgs().then(|| {
                let about = tr("A list of classic games rebuilt to run on your device");
                let name = tr("Add RecompGS");
                switch(app, LIST, o.recompgs, "recomps", name, about, &WARNINGS, p)
            });
            let about = tr("Your other devices can always reach this one");
            let name = tr("Start at login");
            let login = switch(app, LOGIN, o.login, "power", name, about, &[], p);
            let rows = list_row.into_iter().chain([login]).collect();
            page_of(tr("Extras"), None, list(rows))
        }
        Page::Devices => page_of(tr("Connect your devices"), None, connect(app, p)),
    }
}

fn logo<'a>() -> Element<'a, Message> {
    svg(crate::icons::wordmark())
        .width(tokens::SETUP_LOGO)
        .height(tokens::SETUP_LOGO * tokens::BRAND_HEIGHT / tokens::BRAND_MARK)
        .into()
}

/// The commands of an item, each with a button that copies it.
fn commands(app: &App, at: usize, p: Palette) -> Element<'_, Message> {
    let commands = &app.onboarding.items[at].commands;
    let named = commands.iter().any(|(label, _)| !label.is_empty());
    let cards = commands.iter().enumerate().map(|(i, (label, command))| {
        let key = format!("{COPY}{i}");
        // One line for each part is easier to read, and does the same.
        let shown = if named {
            command.clone()
        } else {
            command.replace(" && ", "\n")
        };
        let code = text(shown)
            .size(tokens::TYPE_12)
            .font(Font::MONOSPACE)
            .color(p.typed)
            .line_height(iced::Pixels(tokens::SWATCH))
            .wrapping(text::Wrapping::WordOrGlyph);
        let code = box_(code, tokens::GROUND, tokens::RADIUS_CONTROL)
            .padding([tokens::SPACE_3, tokens::SPACE_4])
            .width(Length::Fill);
        let copied = app.onboarding.copied == Some(i);
        let icon = if copied { "check" } else { "copy" };
        let look = Look::Secondary;
        let send = Some(press(&key));
        let copy = ui::button::action(tr("Copy").into(), Some(icon), look, lit(app, &key), p, send);
        let label = named.then(|| {
            words(label.clone(), tokens::TYPE_14, p.fg)
                .font(tokens::FONT_BOLD)
                .width(tokens::SETUP_LABEL)
        });
        let line = row![]
            .extend(label.map(Element::from))
            .push(code)
            .push(hot(copy, &key))
            .spacing(tokens::SPACE_4)
            .align_y(Alignment::Center);
        box_(line, p.surface, tokens::RADIUS_CARD)
            .padding(tokens::SPACE_4)
            .into()
    });
    column(cards)
        .spacing(tokens::SPACE_2)
        .width(Length::Fill)
        .max_width(if named {
            tokens::SETUP_WIDE
        } else {
            tokens::DIALOG_WIDE
        })
        .into()
}

/// How many games are here, and which stores they came from.
pub(super) fn counted(app: &App) -> (usize, Vec<String>) {
    let o = &app.onboarding;
    let here = here(app).into_iter().map(|at| &app.library.games[at]);
    let here: Vec<_> = here.collect();
    let mut sources: Vec<String> = Vec::new();
    for game in &here {
        let name = game.source_name().to_owned();
        if !sources.contains(&name) {
            sources.push(name);
        }
    }
    let mut count = here.len();
    // Once signed in, the library lists them.
    let views = accounts::views(app);
    let signed_in = |store: &str| views.iter().any(|v| v.store == store && v.signed_in);
    for (store, games) in o.unnamed().filter(|(store, _)| !signed_in(store)) {
        count += games;
        let name = crate::state::titles::source_name(store).to_owned();
        if games > 0 && !sources.contains(&name) {
            sources.push(name);
        }
    }
    (count, sources)
}

/// The games of this device, and the drives with more.
fn games(app: &App, p: Palette) -> Shown<'_> {
    let o = &app.onboarding;
    let (count, sources) = match &o.adding {
        Some(before) => (before.count, before.sources.clone()),
        None => counted(app),
    };
    let wait = |words: String| (Some(loading::waiting(words, p)), String::new());
    let (body, title) = if let Some(folder) = &o.searching {
        wait(crate::i18n::tr_with(
            "Looking in {folder}",
            &[("folder", folder)],
        ))
    } else if count == 0 && o.adding.is_none() && (o.seeks || library::waiting(app)) {
        wait(tr("Looking for games").into())
    } else if count == 0 {
        let room = app.window_size.height - tokens::SETUP_AROUND;
        let body = drives(app, room, p).unwrap_or_else(|| Space::new().into());
        (Some(body), tr("No games yet").to_owned())
    } else {
        let title = crate::i18n::count(count, "We found 1 game", "We found {n} games");
        // The room stays while a cover may still come.
        let mut games = here(app).into_iter().map(|at| &app.library.games[at]);
        let cards = !o.cards.is_empty() || games.any(|game| app.covers.awaits(game));
        // The covers give way to the drives, down to half of their size.
        let room = app.window_size.height - tokens::SETUP_AROUND - tokens::SPACE_4;
        let (least, full) = (tokens::SETUP_FAN / 2., tokens::SETUP_FAN);
        let rows = drives_height(o.drives().len()).min(room - least);
        let high = if rows > 0. {
            (room - rows).min(full)
        } else {
            full
        };
        let under = drives(app, if cards { rows } else { room }, p);
        let body = match (cards, under) {
            (true, Some(rows)) => {
                let both = column![fan(app, high / full), rows].spacing(tokens::SPACE_4);
                Some(both.align_x(Alignment::Center).into())
            }
            (true, None) => Some(fan(app, 1.)),
            (false, rows) => rows,
        };
        (body, title)
    };
    Shown {
        top: None,
        title,
        line: (!sources.is_empty() && o.searching.is_none()).then(|| sources.join(", ")),
        body,
    }
}

fn drives_height(count: usize) -> f32 {
    (count as f32 * (tokens::ROW_HEIGHT + tokens::SPACE_2) - tokens::SPACE_2).max(0.)
}

/// The drives with games that are no game location yet, each with its button. More than fit in
/// `room` scroll.
fn drives(app: &App, room: f32, p: Palette) -> Option<Element<'_, Message>> {
    let o = &app.onboarding;
    let drives = o.drives();
    let count = drives.len();
    let rows = drives.into_iter().enumerate().map(|(i, drive)| {
        let key = format!("{DRIVE}{i}");
        let label = tr("Add").to_owned();
        let wide = ui::button::width(&label, false, Look::Secondary).ceil();
        let wide = Some(wide.max(tokens::SETUP_PAIR));
        let send = (!o.busy && o.adding.is_none()).then(|| press(&key));
        let look = Look::Secondary;
        let button = ui::button::sized(label, None, look, lit(app, &key), p, send, wide);
        let mut line = Row::new(drive.name(), End::fixed(hot(button, &key)), false);
        line.lead = Some((ui::icon("hard-drive", tokens::ICON, p.muted).into(), 0.));
        let games = crate::i18n::count(
            drive.games,
            "1 game on this drive",
            "{n} games on this drive",
        );
        line.note = Some(note(games, p.muted));
        box_(line.parts(p, p.fg, p.fg), p.surface, tokens::RADIUS_CONTROL)
            .center_y(tokens::ROW_HEIGHT)
            .width(Length::Fill)
            .into()
    });
    let rows = list(rows.collect());
    match count {
        0 => None,
        _ if drives_height(count) <= room => Some(rows),
        _ => Some(scrolling(app, rows, DRIVE, room)),
    }
}

/// One cover in front, and up to two that look out behind it.
fn fan(app: &App, scale: f32) -> Element<'_, Message> {
    let full = Size::new(tokens::SETUP_COVER, tokens::SETUP_COVER_HEIGHT) * scale;
    let room = Size::new(full.width + 2. * full.height, tokens::SETUP_FAN * scale);
    // A mirrored window swaps the places, not what is in the pictures.
    let turn = if ui::rtl() {
        -tokens::SETUP_BEHIND_TURN
    } else {
        tokens::SETUP_BEHIND_TURN
    };
    let place = |at: usize| {
        let side = [0., -1., 1.][at];
        let (behind, drop) = if at == 0 {
            (1., 0.)
        } else {
            (tokens::SETUP_BEHIND, tokens::SETUP_BEHIND_DROP * scale)
        };
        let key = app.onboarding.cards.get(at)?;
        let Some(cover::Art::Image(art)) = app.covers.art.get(key) else {
            return None;
        };
        let size = full * behind;
        let light = if at == 0 {
            1.
        } else {
            tokens::SETUP_BEHIND_LIGHT
        };
        let look = tilt::Look::stacked(side * turn, light);
        let card = tilt::cover(art, size.width, size.height, look)?;
        let left = (room.width - size.width) / 2. + side * tokens::SETUP_BEHIND_OUT * scale;
        let top = (full.height - size.height) / 2. + drop;
        let card = container(ui::spill(card, size, tilt::PAD));
        Some(card.padding(iced::Padding::ZERO.left(left).top(top)).into())
    };
    stack([1, 2, 0].into_iter().filter_map(place))
        .width(room.width)
        .height(room.height)
        .into()
}

/// The games of the folder. Many scroll, and the focused one stays in sight.
fn found(app: &App, p: Palette) -> Element<'_, Message> {
    let games = app
        .onboarding
        .folder
        .iter()
        .flat_map(|folder| &folder.games);
    let rows = games.enumerate().map(|(i, game)| {
        let end = if game.sure { "" } else { tr("Not sure") };
        let end = words(end, tokens::TYPE_12, p.muted);
        let mut row = Row::new(game.title.clone(), End::fixed(end), false);
        row.lead = Some((
            row![
                check(game.picked, p),
                ui::icon("package", tokens::ICON, p.muted)
            ]
            .spacing(tokens::SPACE_4)
            .align_y(Alignment::Center)
            .into(),
            0.,
        ));
        tick_row(app, format!("{GAME}{i}"), game.picked, row, p)
    });
    let rows: Vec<_> = rows.collect();
    let all = rows.len() as f32 * (tokens::ROW_HEIGHT + tokens::SPACE_2);
    let room = app.window_size.height - tokens::SETUP_AROUND;
    if all <= room {
        return list(rows);
    }
    scrolling(app, list(rows), GAME, room)
}

/// Rows whose keys start with `keys` in a box `room` high.
fn scrolling<'a>(
    app: &App,
    rows: Element<'a, Message>,
    keys: &str,
    room: f32,
) -> Element<'a, Message> {
    let shown = app.input.mode.shows_focus();
    let kept = app
        .focus
        .focused
        .clone()
        .filter(|key| shown && key.starts_with(keys));
    let area =
        scrollable(container(rows).padding(iced::Padding::ZERO.right(tokens::GRID_SCROLLBAR)));
    let area = ui::scroll::barred(area.height(Length::Fill));
    container(motion::follow(area, kept, shown))
        .height(room)
        .into()
}

fn store_cards(app: &App, p: Palette) -> Element<'_, Message> {
    let stores = stores(app);
    if stores.is_empty() {
        return loading::waiting(crate::i18n::t(app.language, "common.loading"), p);
    }
    let gaps = tokens::SPACE_4 * (stores.len() - 1) as f32;
    let room = app.window_size.width - 2. * tokens::SPACE_6 - gaps;
    let width = (room / stores.len() as f32).min(tokens::SETUP_STORE);
    let left = |store: &AccountView| app.onboarding.waits_for(&store.store);
    // The cards stay equally high, also after a sign-in.
    let any = stores.iter().any(|store| left(&store.view) > 0);
    let cards = stores.into_iter().map(|Store { key, view }| {
        let state: Element<'_, Message> = if view.signed_in {
            row![
                ui::icon("check", tokens::TYPE_16, p.ok),
                words(tr("Signed in"), tokens::TYPE_12, p.ok).font(tokens::FONT_BOLD)
            ]
            .spacing(tokens::SPACE_2)
            .align_y(Alignment::Center)
            .into()
        } else {
            let own = key.clone().unwrap_or_default();
            let send = key.as_deref().map(press);
            let label = tr("Sign in").to_owned();
            let look = Look::Secondary;
            let wide = ui::button::width(&label, false, look).ceil();
            let wide = Some(wide.max(tokens::SETUP_SMALL));
            let button = ui::button::sized(label, None, look, lit(app, &own), p, send, wide);
            match &key {
                Some(key) => hot(button, key),
                None => button,
            }
        };
        let name = words(view.store_name.clone(), tokens::TYPE_14, p.fg).font(tokens::FONT_BOLD);
        let mut name = column![name]
            .spacing(tokens::SPACE_1)
            .align_x(Alignment::Center);
        if any {
            let games = Some(left(&view)).filter(|n| *n > 0 && !view.signed_in);
            let line =
                games.map(|n| crate::i18n::count(n, "1 game on this PC", "{n} games on this PC"));
            // An empty line has no height of its own.
            let line = line.unwrap_or_else(|| "\u{a0}".into());
            name = name.push(words(line, tokens::TYPE_12, p.muted));
        }
        let card = column![
            cover::source_mark(&view.logo, tokens::SETUP_MARK),
            name,
            container(state).center_y(tokens::BUTTON_HEIGHT)
        ]
        .spacing(tokens::SPACE_4)
        .align_x(Alignment::Center);
        box_(card, p.surface, tokens::RADIUS_CARD)
            .center_x(width)
            .padding([tokens::SPACE_5, tokens::SPACE_3])
            .into()
    });
    row(cards).spacing(tokens::SPACE_4).into()
}

/// What is near: its picture, its name and the button that asks it.
fn near_rows<'a>(app: &'a App, p: Palette) -> Vec<Element<'a, Message>> {
    let rows = app.devices.group.nearby_rows().into_iter().map(|near| {
        let key = devices::near_key(near);
        let t = |key: &str| crate::i18n::t(app.language, key);
        let (icon, name, count, label) = match near {
            NearbyRow::Group { name, devices, .. } => {
                let vars: [(&str, &dyn std::fmt::Display); 1] = [("name", name)];
                let name = crate::i18n::tr_with("{name} group", &vars);
                let count = crate::i18n::count(*devices, "1 device", "{n} devices");
                ("devices", name, Some(count), t("join.askToJoin"))
            }
            NearbyRow::Device { name, kind, .. } => {
                let icon = crate::state::devices::device_type(kind).icon();
                (icon, name.clone(), None, t("join.pair"))
            }
        };
        let look = Look::Secondary;
        let wide = ui::button::width(&label, false, look).ceil();
        let button = devices::near_button(app, &key, label, look, wide.max(tokens::SETUP_PAIR), p);
        let mut line = Row::new(name, End::fixed(button), false);
        line.lead = Some((ui::icon(icon, tokens::ICON, p.fg).into(), 0.));
        line.note = count.map(|count| note(count, p.muted));
        // On a panel, between it and the button.
        let ground = p.raised.scale_alpha(tokens::DISABLED);
        box_(line.parts(p, p.fg, p.fg), ground, tokens::RADIUS_CONTROL)
            .center_y(tokens::ROW_HEIGHT)
            .width(Length::Fill)
            .into()
    });
    rows.collect()
}

/// What is near on one side, and where the other devices get MyGS on the other.
fn connect(app: &App, p: Palette) -> Element<'_, Message> {
    let low = app.window_size.height < tokens::SETUP_LOW;
    let (code, pad) = if low {
        (tokens::AVATAR, tokens::SPACE_3)
    } else {
        (tokens::SETUP_CODE, tokens::SPACE_5)
    };
    let head = |line: &'static str| words(line, tokens::TYPE_14, p.fg).font(tokens::FONT_BOLD);
    let gets = GET.iter().zip(&*CODES).map(|((icon, name, at), picture)| {
        let picture: Element<'_, Message> = match picture {
            Some(picture) => image(picture.clone())
                .width(code)
                .height(code)
                .border_radius(tokens::RADIUS_CONTROL)
                .into(),
            None => Space::new().width(code).height(code).into(),
        };
        let name = row![
            ui::icon(icon, tokens::ICON, p.fg),
            words(tr(name), tokens::TYPE_14, p.fg).font(tokens::FONT_BOLD)
        ]
        .spacing(tokens::SPACE_2)
        .align_y(Alignment::Center);
        let about = column![name, words(*at, tokens::TYPE_12, p.muted)].spacing(tokens::SPACE_1);
        row![picture, about]
            .spacing(tokens::SPACE_4)
            .align_y(Alignment::Center)
            .into()
    });
    let gets = column![head(tr("Get MyGS on another device"))]
        .extend(gets)
        .spacing(pad);
    let gets = box_(gets, p.surface, tokens::RADIUS_CARD).padding(pad);
    let looks = loading::waiting(crate::i18n::t(app.language, "join.searching"), p);
    let near = column(near_rows(app, p))
        .push(container(looks).padding([tokens::SPACE_2, tokens::SPACE_1]))
        .spacing(tokens::SPACE_2);
    let near = scrollable(near)
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::hidden(),
        ))
        .height(Length::Fill);
    let shown = app.input.mode.shows_focus();
    let kept = app
        .focus
        .focused
        .clone()
        .filter(|key| shown && devices::owns(key));
    let near =
        column![head(tr("Nearby")), motion::follow(near, kept, shown)].spacing(tokens::SPACE_3);
    // As high as the codes beside it.
    let high = 3. * code + tokens::FIELD_LINE + 5. * pad;
    let near = box_(near, p.surface, tokens::RADIUS_CARD).padding(pad);
    let panels = row![
        near.width(Length::FillPortion(1)).height(high),
        gets.width(Length::FillPortion(1)).height(high)
    ];
    container(panels.spacing(tokens::SPACE_5))
        .max_width(tokens::SETUP_PANELS)
        .into()
}

/// A step's words. `**` stands around the name of a button on the page they lead to. As wide as
/// its words: iced puts an Arabic line at the wrong side of a wider box.
fn marked<'a>(line: &'static str, p: Palette) -> Element<'a, Message> {
    let line = ui::words(line);
    let spans = line.split("**").enumerate().map(|(i, words)| {
        let font = if i % 2 == 1 {
            tokens::FONT_BOLD
        } else {
            tokens::FONT
        };
        iced::widget::span(words.to_owned()).font(font)
    });
    let spans: Vec<text::Span<'a>> = spans.collect();
    iced::widget::rich_text(spans)
        .size(tokens::TYPE_14)
        .color(p.fg)
        .into()
}

/// A field of that page, named as there, and what goes in it.
fn given<'a>(name: &'static str, value: &'static str, p: Palette) -> Element<'a, Message> {
    let value = words(value, tokens::TYPE_14, p.typed);
    let value = box_(value, tokens::GROUND, tokens::CHECK_RADIUS).padding([0., tokens::SPACE_2]);
    row![words(name, tokens::TYPE_14, p.fg), value]
        .spacing(tokens::SPACE_2)
        .into()
}

/// How the key is made on one side, and the boxes for it on the other.
fn key_panels(app: &App, p: Palette) -> Element<'_, Message> {
    let o = &app.onboarding;
    let igdb = o.igdb().map_or(&serde_json::Value::Null, |(_, igdb)| igdb);
    let low = app.window_size.height < tokens::SETUP_LOW;
    let pad = if low {
        tokens::SPACE_3
    } else {
        tokens::SPACE_5
    };
    let gap = if low {
        tokens::SPACE_2
    } else {
        tokens::SPACE_3
    };
    let head = |line: &'static str| words(line, tokens::TYPE_14, p.fg).font(tokens::FONT_BOLD);
    let link = igdb["link"].as_str().map(|link| {
        let link = link.trim_start_matches("https://");
        let label = crate::i18n::tr_with("Open {address}", &[("address", &link)]);
        let (look, send) = (Look::Secondary, (!o.busy).then(|| press(LINK)));
        let icon = Some("external-link");
        let button = ui::button::action(label, icon, look, lit(app, LINK), p, send);
        hot(button, LINK)
    });
    let step = |at: usize, lines: Vec<Element<'static, Message>>| {
        let number = words(at.to_string(), tokens::TYPE_12, p.info).font(tokens::FONT_BOLD);
        let number = container(number)
            .center(tokens::SPACE_6)
            .style(move |_| container::Style {
                background: Some(p.accent_soft.into()),
                border: Border::default().rounded(tokens::RADIUS_ROUND),
                ..Default::default()
            });
        let lines = column(lines).spacing(tokens::SEGMENT_GAP);
        let lines = container(lines).padding([tokens::SEGMENT_GAP, 0.]);
        row![number, lines].spacing(tokens::SPACE_3)
    };
    let start = tokens::SPACE_6 + tokens::SPACE_3;
    let get = column![
        head(tr("Get your key")),
        step(
            1,
            vec![marked(
                tr("Sign in to Twitch, which owns IGDB. Two-factor authentication must be on."),
                p
            )]
        )
    ]
    .extend(link.map(|link| {
        let link = container(link).padding(iced::Padding::ZERO.left(start));
        link.into()
    }))
    .push(step(
        2,
        vec![marked(
            tr("Press **Register Your Application** and give it any name."),
            p,
        )],
    ))
    .push(step(
        3,
        vec![
            given("OAuth Redirect URL:", "http://localhost", p),
            given("Client Type:", "Confidential", p),
        ],
    ))
    .push(step(
        4,
        vec![marked(
            tr("Open **Manage**, press **New Secret**, and copy both here."),
            p,
        )],
    ))
    .spacing(gap);
    let boxes = connect::fields(igdb).map(|field| {
        let key = field_key(field);
        let name = field["field"].as_str().unwrap_or_default();
        let live = text_field(app, &key).and_then(|field| Some((field.input, field.submit?)));
        let entry = ui::field::Entry {
            key: &key,
            label: field["label"].as_str().unwrap_or_default(),
            caption: true,
            value: o.typed.0.get(name).map_or("", String::as_str),
            hint: if field["set"] == true {
                tr("Set")
            } else {
                tr("Not set")
            },
            secret: true,
            focused: lit(app, &key),
            centred: false,
        };
        hot(entry.view(p, live), &key)
    });
    let paste = column![head(tr("Paste it here"))]
        .extend(boxes)
        .spacing(pad);
    let panel = |side, share| {
        box_(side, p.surface, tokens::RADIUS_CARD)
            .padding(pad)
            .width(Length::FillPortion(share))
    };
    let panels = row![panel(get, 17), panel(paste, 15).height(Length::Fill)];
    container(panels.spacing(tokens::SPACE_5).height(Length::Shrink))
        .max_width(tokens::SETUP_PANELS)
        .into()
}

fn button_row(app: &App, p: Palette) -> Element<'_, Message> {
    let o = &app.onboarding;
    let buttons = buttons(app).into_iter().map(|button| {
        let Button { key, label, icon } = button;
        let look = Look::main(key == MAIN);
        let wide = ui::button::width(&label, icon.is_some(), look).ceil();
        let wide = wide.max(tokens::SETUP_BUTTON);
        // The key can always be skipped, also while it is tried.
        let skips = key == OTHER && o.page() == Some(Page::Covers);
        let send = (!o.busy || skips).then(|| press(key));
        let button = ui::button::sized(label, icon, look, lit(app, key), p, send, Some(wide));
        hot(button, key)
    });
    row(buttons).spacing(tokens::SPACE_3).into()
}

/// How far it is: the step it is at is longer.
fn dots<'a>((count, at): (usize, usize), p: Palette) -> Element<'a, Message> {
    if count < 2 {
        return Space::new().height(tokens::DOT).into();
    }
    let dot = |i: usize| {
        let (wide, ink) = if i == at {
            (tokens::SPACE_6, p.accent)
        } else {
            (tokens::DOT, p.line)
        };
        box_(Space::new(), ink, tokens::RADIUS_ROUND)
            .width(wide)
            .height(tokens::DOT)
            .into()
    };
    let dots = row((0..count).map(dot)).spacing(tokens::SPACE_2);
    crate::accessibility::status(dots, || {
        let vars: [(&str, &dyn std::fmt::Display); 2] = [("at", &(at + 1)), ("count", &count)];
        crate::i18n::tr_with("Step {at} of {count}", &vars)
    })
}

/// The whole window, or none while the onboarding is not open.
pub fn view(app: &App) -> Option<Element<'_, Message>> {
    let p = tokens::DARK;
    let o = &app.onboarding;
    let at = o.page()?;
    let Shown {
        top,
        title,
        line,
        body,
    } = shown(app, at);
    let mut page = column![].align_x(Alignment::Center).width(Length::Fill);
    if let Some(top) = top {
        page = page.push(container(top).padding(iced::Padding::ZERO.bottom(tokens::SPACE_6)));
    }
    if !title.is_empty() {
        page = page.push(heading(title));
    }
    let said = o.note.clone();
    let line = said.or(line.map(|line| (line, true)));
    if let Some((line, good)) = line {
        let ink = if good { p.muted } else { p.danger };
        let said = line.clone();
        let line = words(line, tokens::TYPE_14, ink);
        page = page
            .push(Space::new().height(tokens::SPACE_2))
            .push(crate::accessibility::status(line, || said));
    }
    if let Some(body) = body {
        page = page.push(Space::new().height(tokens::SPACE_6)).push(body);
    }
    page = page
        .push(Space::new().height(tokens::SPACE_6))
        .push(button_row(app, p));
    let page = container(page)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .padding([0., tokens::SPACE_6]);
    // One page slides after the other, as the sections do.
    let page = motion::layer(
        page,
        motion::Effect::Page(motion::pages::Route {
            section: place(app, at),
            intent: None,
        }),
    );
    let drag = mouse_area(
        Space::new()
            .width(Length::Fill)
            .height(tokens::WINDOW_CHROME_HEIGHT),
    )
    .on_press(Message::Chrome(Chrome::Drag))
    .on_double_click(Message::Chrome(Chrome::ToggleMaximize));
    let close = ui::button::icon_maybe("x", false, lit(app, CLOSE), p, Some(press(CLOSE)));
    let close = container(hot(close, CLOSE))
        .align_right(Length::Fill)
        .padding(iced::Padding::new(tokens::SPACE_5));
    let mut hints: Vec<(&'static [Control], &'static str)> = vec![];
    if at != Page::Looking {
        hints.push((&[Control::Confirm], "footer.ok"));
    }
    if !o.first() || !app.route.modal.is_empty() {
        hints.push((&[Control::Back], "footer.back"));
    }
    let bottom = column![
        Space::new().height(Length::Fill),
        container(dots(o.progress(), p)).center_x(Length::Fill),
        Space::new().height(tokens::SPACE_4),
        stack![footer::veil(), footer::plain(app, hints)]
    ];
    Some(
        stack![
            ground::view(ground::picture(), false, Space::new().into(), 0.),
            container(page)
                .padding(iced::Padding::ZERO.bottom(tokens::FOOTER_HEIGHT + tokens::SPACE_6)),
            bottom,
            drag,
            close
        ]
        .into(),
    )
}

/// Its place among the pages, for the way it slides.
fn place(app: &App, page: Page) -> i32 {
    let (_, step) = app.onboarding.progress();
    let inner = match page {
        Page::Command(at) => 1 + at,
        Page::Folder | Page::Devices => 1,
        _ => 0,
    };
    let looking = page == Page::Looking;
    if looking {
        -1
    } else {
        (step * 10 + inner) as i32
    }
}
