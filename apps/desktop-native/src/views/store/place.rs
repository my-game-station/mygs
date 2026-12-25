//! Where everything of the Store's lists stands. The view, the focus, the scrolling and the
//! reading of pictures all go by these places, so only what is in sight is built and read.
use super::*;
use crate::state::ext_store::has;
use crate::state::store_catalog::Pick;
use crate::ui::game_card;
use iced::widget::scrollable::AbsoluteOffset;

const HEADING: f32 = tokens::SPACE_10;
/// Between two parts of the front.
const PART: f32 = tokens::SPACE_5;
pub(super) const COVER_GAP: f32 = tokens::SPACE_4;

pub(super) struct Geometry {
    pub inset: f32,
    /// The width of the list, beside the filter while that is open.
    pub width: f32,
    /// Covers beside each other, and how wide one is.
    pub covers: usize,
    pub cover: f32,
    /// The same of the recomps' cards.
    pub cols: usize,
    pub card: f32,
    /// Where the list begins, and how much of it is in sight.
    pub top: f32,
    pub extent: f32,
}

fn fit(width: f32, least: f32, gap: f32) -> (usize, f32) {
    let n = (((width + gap) / (least + gap)) as usize).max(1);
    (n, (width - gap * (n - 1) as f32) / n as f32)
}

/// How wide the filter is with the room before it.
pub(super) const PANEL: f32 = tokens::CONTEXT_PANE_WIDTH + tokens::SPACE_6;

pub(super) fn geometry(app: &App) -> Geometry {
    let inset = tokens::gutter(app.window_size.width);
    let content = ui::page::width(app.window_size.width);
    let width = if app.store.filters {
        content - PANEL
    } else {
        content
    };
    let (covers, cover) = fit(width, tokens::STORE_COVER, COVER_GAP);
    let (cols, card) = fit(width, tokens::ENTRY_WIDTH.min(width), tokens::GRID_GAP_X);
    let top = tokens::WINDOW_CHROME_HEIGHT + tokens::SPACE_6 + tokens::TOOL_SIZE + tokens::SPACE_3;
    Geometry {
        inset,
        width,
        covers,
        cover,
        cols,
        card,
        top,
        extent: (app.window_size.height - top - tokens::FOOTER_HEIGHT).max(0.),
    }
}

/// A part of the list, over its whole width.
pub(super) enum Part<'a> {
    Categories,
    Heading(String),
    /// One line of covers.
    Covers(Vec<Pick>),
    /// One line of recomps' cards.
    Cards(&'a [usize]),
}

pub(super) struct Block<'a> {
    pub y: f32,
    pub height: f32,
    pub part: Part<'a>,
}

pub(super) fn searching(app: &App) -> bool {
    app.store.state.choice().searching()
}

/// A category that has nothing says so in the middle of its page.
pub(super) fn nothing(app: &App) -> bool {
    let catalog = &app.store.state.catalog;
    !searching(app)
        && match app.store.state.choice().mode {
            Mode::Mods => true,
            Mode::Extensions => catalog.extensions.is_empty(),
            _ => false,
        }
}

fn covers<'a>(out: &mut Vec<(f32, Part<'a>)>, g: &Geometry, picks: impl Iterator<Item = Pick>) {
    let height = game_card::height(g.cover) + tokens::GRID_GAP_X;
    let picks: Vec<Pick> = picks.collect();
    let lines = picks.chunks(g.covers);
    out.extend(lines.map(|line| (height, Part::Covers(line.to_vec()))));
}

fn cards<'a>(out: &mut Vec<(f32, Part<'a>)>, g: &Geometry, items: &'a [usize]) {
    let height = tokens::RECOMP_HEIGHT + tokens::GRID_GAP_X;
    let lines = items.chunks(g.cols);
    out.extend(lines.map(|line| (height, Part::Cards(line))));
}

/// The list from top to bottom. Each part's height has the room under it.
pub(super) fn blocks<'a>(app: &'a App, g: &Geometry) -> Vec<Block<'a>> {
    let state = &app.store.state;
    let catalog = &state.catalog;
    let heading = |key: &str| (HEADING, Part::Heading(i18n::t(app.language, key)));
    let games = || (0..catalog.games.len()).map(Pick::Game);
    let entries = |items: &'a [usize]| items.iter().map(|&i| Pick::Entry(i));
    let mut out = Vec::new();
    if searching(app) {
        if !catalog.games.is_empty() {
            out.push(heading("extstore.kind.games"));
            covers(&mut out, g, games());
        }
        if !catalog.recomps.is_empty() {
            out.push(heading("extstore.kind.recomp"));
            cards(&mut out, g, &catalog.recomps);
        }
        for (words, items) in [
            ("extstore.kind.emulator", &catalog.emulators),
            ("extstore.kind.extension", &catalog.extensions),
        ] {
            if !items.is_empty() {
                out.push(heading(words));
                covers(&mut out, g, entries(items));
            }
        }
    } else {
        match state.choice().mode {
            Mode::Front => {
                out.push((tokens::STORE_CATEGORY + PART, Part::Categories));
                if !catalog.mix.is_empty() {
                    out.push(heading("extstore.recommended"));
                    covers(&mut out, g, catalog.mix.iter().copied());
                }
            }
            Mode::Games => covers(&mut out, g, games()),
            Mode::Recomps => cards(&mut out, g, &catalog.recomps),
            Mode::Emulators => covers(&mut out, g, entries(&catalog.emulators)),
            Mode::Extensions => covers(&mut out, g, entries(&catalog.extensions)),
            Mode::Mods => {}
        }
    }
    // The room at the top lets a lifted card grow and glow.
    let mut y = tokens::SPACE_2;
    out.into_iter()
        .map(|(height, part)| {
            let block = Block { y, height, part };
            y += height;
            block
        })
        .collect()
}

pub(super) fn entry_key(item: &Value) -> String {
    format!("{TILE}{}", string(&item["repository"]))
}

pub(super) fn pick_key(app: &App, pick: Pick) -> String {
    let state = &app.store.state;
    match pick {
        Pick::Game(i) => format!("{GAME}{}", state.catalog.games[i].key),
        Pick::Entry(i) => entry_key(state.at(i)),
    }
}

/// How wide one of the front's large buttons is.
pub(super) fn category_width(g: &Geometry) -> f32 {
    let n = Mode::ALL.len() as f32;
    (g.width - (n - 1.) * COVER_GAP) / n
}

/// What of the list takes focus: its keys, its places in the list, and its groups.
pub(super) fn list(app: &App, g: &Geometry) -> Vec<(String, Rect, &'static str)> {
    let state = &app.store.state;
    let mut out = Vec::new();
    for block in blocks(app, g) {
        let y = g.top + block.y;
        let at = |i: usize, width: f32, gap: f32, height: f32| {
            Rect::new(g.inset + i as f32 * (width + gap), y, width, height)
        };
        match block.part {
            Part::Heading(_) => {}
            Part::Categories => out.extend(Mode::ALL.into_iter().enumerate().map(|(i, mode)| {
                let rect = at(i, category_width(g), COVER_GAP, tokens::STORE_CATEGORY);
                (format!("{MODE}{}", mode.id()), rect, "extstore-categories")
            })),
            Part::Covers(picks) => out.extend(picks.into_iter().enumerate().map(|(i, pick)| {
                let rect = at(i, g.cover, COVER_GAP, game_card::height(g.cover));
                (pick_key(app, pick), rect, "extstore-grid")
            })),
            Part::Cards(items) => out.extend(items.iter().enumerate().map(|(i, &item)| {
                let rect = at(i, g.card, tokens::GRID_GAP_X, tokens::RECOMP_HEIGHT);
                (entry_key(state.at(item)), rect, "extstore-grid")
            })),
        }
    }
    out
}

/// The picture `which` for a game: of its most recommended entry that has one, on the chosen
/// platform before the others.
pub(super) fn game_picture(app: &App, game: &str, which: &'static str) -> Option<Image> {
    let state = &app.store.state;
    let items = || state.catalog.of(game).iter().map(|&i| state.at(i));
    let platform = state.choice().platform.as_ref();
    let here = |i: &&Value| platform.is_some_and(|p| i["origin"] == **p);
    let first = items().filter(here).chain(items());
    first
        .into_iter()
        .find(|i| has(i, which) && (which != "logo" || i[which] == true))
        .map(|i| image(i, which))
}

fn icon(item: &Value) -> Option<Image> {
    has(item, "icon").then(|| image(item, "icon"))
}

/// The pictures that a game's story names.
pub(super) fn story_pictures(app: &App, game: &str) -> Vec<Image> {
    let told = app.store.state.story.get(game);
    let pictures = told.and_then(|told| told["pictures"].as_array());
    let pictures = pictures.into_iter().flatten().filter_map(Value::as_str);
    pictures
        .map(|art| (art.to_owned(), STORY, String::new()))
        .collect()
}

/// The pictures of what shows, in the order they are wanted: what is in sight, then the next
/// screenful of the list.
pub(super) fn pictures(app: &App) -> Vec<Image> {
    let state = &app.store.state;
    if let Some(item) = state.details() {
        let wide = string(&item["game"]).trim().to_lowercase();
        let wide = game_picture(app, &wide, "hero");
        return icon(item).into_iter().chain(wide).collect();
    }
    if let Some(game) = &state.game {
        let own = ["logo", "hero"];
        let own = own.into_iter().filter_map(|w| game_picture(app, game, w));
        let entries = state.game_entries().iter();
        let recomps = entries.filter_map(|&i| icon(state.at(i)));
        let story = story_pictures(app, game);
        return own.chain(recomps).chain(story).collect();
    }
    let g = geometry(app);
    let mut out = Vec::new();
    for block in within(blocks(app, &g), app.store.scroll, 2. * g.extent) {
        match block.part {
            Part::Heading(_) | Part::Categories => {}
            Part::Covers(picks) => out.extend(picks.into_iter().filter_map(|pick| match pick {
                Pick::Game(i) => game_picture(app, &state.catalog.games[i].key, "cover"),
                Pick::Entry(i) => icon(state.at(i)),
            })),
            Part::Cards(items) => out.extend(items.iter().filter_map(|&i| icon(state.at(i)))),
        }
    }
    out
}

/// The parts between `from` and `from + extent`.
pub(super) fn within(
    blocks: Vec<Block<'_>>,
    from: f32,
    extent: f32,
) -> impl Iterator<Item = Block<'_>> {
    let near = move |b: &Block<'_>| b.y + b.height > from && b.y < from + extent;
    blocks.into_iter().filter(near)
}

/// The focused control of the list comes into sight.
pub(super) fn reveal(app: &mut App, key: &str) -> Task<Message> {
    let g = geometry(app);
    let Some((_, rect, _)) = list(app, &g).into_iter().find(|(k, ..)| k == key) else {
        return Task::none();
    };
    let start = rect.top - g.top;
    // A line comes with its heading, and the first of all with the top.
    let head = if start < 2. * HEADING { start } else { HEADING };
    let end = start + rect.height + tokens::SPACE_4;
    let head = head.min((g.extent - (end - start)).max(0.));
    let y = ui::scroll::nearest(app.store.scroll, g.extent, start - head, end);
    app.store.scroll = y;
    operation::scroll_to(GRID_ID, AbsoluteOffset { x: 0., y })
}
