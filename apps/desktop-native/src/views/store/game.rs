//! A game's page: its logo and story, every recomp for it from every source as cards, pictures,
//! and the ways to extensions and mods. A card opens that recomp's page.
use super::front::{card, first_of, genre};
use super::place::{game_picture, story_pictures};
use super::*;
use crate::ui::game_card;
use iced::widget::column;

const SCROLL: &str = "extstore-game";
/// Where the cards stand for the focus, under the logo and the story.
const HEAD: f32 = 260.;

fn entries(app: &App) -> Vec<&Value> {
    let state = &app.store.state;
    let entries = state.game_entries().iter();
    entries.map(|&i| state.at(i)).collect()
}

pub(super) fn key(item: &Value) -> String {
    format!("{RECOMP}{}", string(&item["repository"]))
}

/// Where a game's page opens: its first recomp.
pub(super) fn first(app: &App) -> String {
    let first = entries(app).first().map(|item| key(item));
    first.unwrap_or_else(|| ALL.into())
}

/// The categories a game's page leads to, their drawings and what they say.
fn ways() -> [(Mode, &'static str, [iced::Color; 2], &'static str); 2] {
    let [.., extensions, mods] = tokens::CATEGORIES;
    [
        (
            Mode::Extensions,
            "puzzle",
            extensions,
            "extstore.noExtensions",
        ),
        (Mode::Mods, "wrench", mods, "extstore.comingSoon"),
    ]
}

fn way_key(mode: Mode) -> String {
    format!("{WAY}{}", mode.id())
}

pub(super) fn layout(app: &App) -> Vec<(String, Rect, &'static str)> {
    let g = geometry(app);
    let mut y = tokens::WINDOW_CHROME_HEIGHT + HEAD;
    let mut out = Vec::new();
    for line in entries(app).chunks(g.cols) {
        for (i, item) in line.iter().enumerate() {
            let x = g.inset + i as f32 * (g.card + tokens::GRID_GAP_X);
            let rect = Rect::new(x, y, g.card, tokens::RECOMP_HEIGHT);
            out.push((key(item), rect, "extstore-recomps"));
        }
        y += tokens::RECOMP_HEIGHT + tokens::GRID_GAP_X;
    }
    let width = (g.width - tokens::GRID_GAP_X) / 2.;
    for (i, (mode, ..)) in ways().into_iter().enumerate() {
        let x = g.inset + i as f32 * (width + tokens::GRID_GAP_X);
        let rect = Rect::new(x, y, width, tokens::WAY_HEIGHT);
        out.push((way_key(mode), rect, "extstore-ways"));
    }
    out
}

/// The game's wide picture, darkened, over the whole page.
pub(super) fn backdrop<'a>(app: &'a App, game: &str) -> Option<Element<'a, Message>> {
    let art = app.store.art.get(&game_picture(app, game, "hero")?)?;
    Some(game_card::backdrop(art))
}

/// The story's pictures that came, side by side.
fn pictures<'a>(app: &'a App, game: &str) -> Option<Element<'a, Message>> {
    let art = story_pictures(app, game);
    let art: Vec<_> = art
        .iter()
        .filter_map(|key| app.store.art.get(key))
        .collect();
    let picture = |art| game_card::picture(art, tokens::STORE_PICTURE);
    let row = row(art.iter().copied().map(picture)).spacing(tokens::GRID_GAP_X);
    (!art.is_empty()).then(|| row.into())
}

pub(super) fn view<'a>(app: &'a App, game: &str, p: Palette) -> Element<'a, Message> {
    let t = |key: &str| i18n::t(app.language, key);
    let g = geometry(app);
    let name = first_of(app, game, "game").unwrap_or_default();
    let logo = game_picture(app, game, "logo").and_then(|art| app.store.art.get(&art));
    let story = app.store.state.story.get(game);
    let told = |field: &str| story.map(|s| string(&s[field])).filter(|s| !s.is_empty());
    let entries = entries(app);
    let facts = [
        first_of(app, game, "developer"),
        first_of(app, game, "year"),
        genre(app, game),
    ];
    let facts: Vec<String> = facts.into_iter().flatten().collect();
    let logo = game_card::logo(logo, name.clone(), tokens::STORE_LOGO, p);
    let logo = container(logo).height(tokens::STORE_LOGO.height);
    let logo = logo.align_y(iced::alignment::Vertical::Bottom);
    let logo = crate::accessibility::mark(logo.into(), || crate::accessibility::Spec {
        label: name.clone(),
        ..crate::accessibility::Spec::heading(1)
    });
    let words = |words: String, size, ink| {
        let side = ui::start(&words);
        text(ui::words(words))
            .size(size)
            .align_x(side)
            .shaping(text::Shaping::Advanced)
            .wrapping(text::Wrapping::WordOrGlyph)
            .color(ink)
    };
    let mut head = column![logo].spacing(tokens::SPACE_3);
    if !facts.is_empty() {
        head = head.push(words(facts.join(" · "), tokens::TYPE_14, p.muted));
    }
    if let Some(summary) = told("summary") {
        head = head
            .push(container(words(summary, tokens::TYPE_14, p.fg)).max_width(tokens::STORE_TEXT));
        head = head.push(words(
            told("source").unwrap_or_default(),
            tokens::TYPE_12,
            p.muted,
        ));
    }
    // The platforms it has recomps from, large.
    let mut platforms: Vec<&str> = Vec::new();
    for origin in entries.iter().filter_map(|item| item["origin"].as_str()) {
        if !platforms.contains(&origin) {
            platforms.push(origin);
        }
    }
    let size = if app.window_size.width > tokens::NAV_NARROW {
        tokens::PLATFORM_LARGE
    } else {
        tokens::PLATFORM_LARGE / 2.
    };
    let platforms = platforms.into_iter().take(3);
    let platforms = platforms.filter_map(|name| {
        // Lettering is as wide as three drawings: half as high, it stands beside them.
        let wide = crate::state::platforms::wide(name).is_some();
        game_card::platform_logo(name, if wide { size / 2. } else { size }, true)
    });
    let head = row![
        head.width(Length::Fill),
        row(platforms)
            .spacing(tokens::SPACE_5)
            .align_y(iced::Alignment::Center)
    ]
    .spacing(tokens::SPACE_8)
    .align_y(iced::Alignment::End);
    let heading = |key: &str| ui::page::section_header(t(key), None, None, p);
    let mut page = column![head, heading("extstore.kind.recomp")].spacing(tokens::SPACE_4);
    let mut cards = column![].spacing(tokens::GRID_GAP_X);
    for line in entries.chunks(g.cols) {
        cards = cards.push(
            row(line.iter().map(|&item| {
                let key = key(item);
                let card = ui::found(&key.clone(), card(app, item, key, p));
                container(card).width(g.card).into()
            }))
            .spacing(tokens::GRID_GAP_X),
        );
    }
    page = page.push(cards);
    if let Some(pictures) = pictures(app, game) {
        page = page.push(heading("extstore.pictures")).push(pictures);
    }
    let catalog = &app.store.state.catalog;
    let ways = ways().map(|(mode, icon, colours, state)| {
        let key = way_key(mode);
        let some = mode == Mode::Extensions && !catalog.extensions.is_empty();
        let state = if some { String::new() } else { t(state) };
        let lifted = lit(app, &key) || app.input.hovering(&key);
        let name = front::mode_label(app, mode);
        let way = game_card::way(icon, colours, (name, state), lifted, p, send(&key));
        ui::found(&key, hot(way, &key))
    });
    let page = page
        .push(row(ways).spacing(tokens::GRID_GAP_X))
        .padding(iced::Padding {
            left: g.inset,
            right: g.inset,
            top: tokens::SPACE_2,
            bottom: tokens::SPACE_8,
        });
    let page = scrollable(page)
        .id(SCROLL)
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::hidden(),
        ))
        .width(Length::Fill)
        .height(Length::Fill);
    let state = app.store.state.choice();
    let back = if app.store.finding {
        t("footer.search")
    } else {
        front::mode_label(app, state.mode)
    };
    let back = ui::button::back(back, p, send(BACK));
    column![
        container(hot(back, BACK))
            .padding([0., g.inset])
            .center_y(tokens::TOOL_SIZE),
        Space::new().height(tokens::SPACE_2),
        ui::motion::follow(page, app.shown_focus(), true),
    ]
    .into()
}
