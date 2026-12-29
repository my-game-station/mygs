//! The Store's lists: the front with its categories and the recommended mix, a category, and what
//! a search finds. Only the parts in sight are built.
use super::place::{Block, COVER_GAP, Geometry, Part, blocks, category_width, entry_key};
use super::place::{game_key, game_picture};
use super::*;
use crate::ui::game_card::{self, AddOn, GameCard, Recomp};
use crate::views::library::fallback;
use iced::widget::column;

pub(super) fn mode_label(app: &App, mode: Mode) -> String {
    let kind = match mode {
        Mode::Front => return i18n::t(app.language, "nav.store"),
        Mode::Games => "games",
        Mode::Recomps => "recomp",
        Mode::Emulators => "emulator",
        Mode::Extensions => "extension",
        Mode::Mods => "mods",
    };
    i18n::t(app.language, &format!("extstore.kind.{kind}"))
}

/// The filter is for a list: the front has none, nor has a category with nothing.
pub(super) fn filtered(app: &App) -> bool {
    let state = &app.store.state;
    let some = state.items.as_ref().is_some_and(|items| !items.is_empty());
    let list = place::searching(app) || state.choice().mode != Mode::Front;
    some && list && !place::nothing(app)
}

/// The controls of the first line, from its end.
pub(super) fn layout(app: &App) -> Vec<(String, Rect, &'static str)> {
    let g = geometry(app);
    let top = tokens::WINDOW_CHROME_HEIGHT + tokens::SPACE_6;
    let end = g.inset + ui::page::width(app.window_size.width);
    let size = tokens::TOOL_SIZE;
    let mut out = Vec::new();
    let mut tools = vec![];
    if app.store.finding {
        let width = search_width(app);
        let left = (app.window_size.width - width) / 2.;
        out.push((SEARCH, Rect::new(left, top, width, size)));
    } else {
        if app.store.state.choice().mode != Mode::Front {
            out.push((BACK, Rect::new(g.inset, top, size, size)));
        }
        tools.push(FIND);
    }
    if filtered(app) {
        tools.push(FILTERS);
    }
    let count = tools.len();
    for (i, key) in tools.into_iter().enumerate() {
        let left = end - (count - i) as f32 * (size + tokens::SPACE_3) + tokens::SPACE_3;
        out.push((key, Rect::new(left, top, size, size)));
    }
    let bar = |(key, rect): (&str, Rect)| (key.to_owned(), rect, "extstore-bar");
    out.into_iter().map(bar).collect()
}

/// In the middle of the window, with room for the filter's button at its end.
fn search_width(app: &App) -> f32 {
    let content = ui::page::width(app.window_size.width);
    let room = content - 2. * (tokens::TOOL_SIZE + tokens::SPACE_4);
    room.min(tokens::STORE_SEARCH)
}

fn header<'a>(app: &'a App, p: Palette) -> Element<'a, Message> {
    let choice = app.store.state.choice();
    let tool = |key: &str, icon, words: &str, on| {
        let words = i18n::t(app.language, words);
        let button = game_card::round(icon, words.clone(), on, lit(app, key), p, send(key));
        ui::button::tip(hot(button, key), words, p)
    };
    let on = app.store.filters || choice.changed();
    let filter = filtered(app).then(|| tool(FILTERS, "sliders-horizontal", "footer.filters", on));
    if app.store.finding {
        let words = i18n::t(app.language, "extstore.search");
        let input = ui::field::input(&words, &choice.query, false, p)
            .id(SEARCH)
            .on_input(|q| Message::Store(Msg::Query(q)))
            .on_submit(Message::Store(Msg::Submit));
        let close = Message::Store(Msg::CloseSearch);
        let said = i18n::t(app.language, "extstore.closeSearch");
        let bar = ui::search::float(input, &words, &choice.query, (said, close), p);
        let bar = hot(container(bar).width(search_width(app)).into(), SEARCH);
        let end = container(column![].push(filter))
            .width(Length::Fill)
            .align_x(iced::alignment::Horizontal::Right);
        return iced::widget::stack![container(bar).center_x(Length::Fill), end].into();
    }
    let title = mode_label(app, choice.mode);
    let back = (choice.mode != Mode::Front).then(|| {
        let back = ui::button::icon("arrow-left", false, false, p, send(BACK));
        hot(back, BACK)
    });
    row![]
        .push(back)
        .push(super::title(title, p))
        .push(Space::new().width(Length::Fill))
        .push(tool(FIND, "search", "footer.search", false))
        .push(filter)
        .spacing(tokens::SPACE_3)
        .height(tokens::TOOL_SIZE)
        .align_y(iced::Alignment::Center)
        .into()
}

fn categories<'a>(app: &'a App, g: &Geometry) -> Element<'a, Message> {
    let width = category_width(g);
    let icons = ["myinput", "recomps", "emulators", "puzzle", "wrench"];
    let all = Mode::ALL.into_iter().zip(icons).zip(tokens::CATEGORIES);
    row(all.map(|((mode, icon), colours)| {
        let key = format!("{MODE}{}", mode.id());
        let lifted = lit(app, &key) || app.input.hovering(&key);
        let label = mode_label(app, mode);
        hot(
            game_card::category(label, icon, colours, width, lifted, send(&key)),
            &key,
        )
    }))
    .spacing(COVER_GAP)
    .into()
}

/// The first value that an entry for the game has.
pub(super) fn first_of(app: &App, game: &str, field: &str) -> Option<String> {
    let state = &app.store.state;
    let entries = state.catalog.of(game).iter().map(|&i| state.at(i));
    let mut values = entries.map(|item| match &item[field] {
        Value::Number(n) => n.to_string(),
        value => string(value),
    });
    values.find(|value| !value.is_empty())
}

/// A genre as a word on the screen: the sources write them small.
pub(super) fn genre_word(genre: &str) -> String {
    // The short ones are abbreviations, such as RPG.
    if genre.len() <= 3 {
        return genre.to_uppercase();
    }
    let mut letters = genre.chars();
    let first = letters.next().map(char::to_uppercase);
    first.into_iter().flatten().chain(letters).collect()
}

/// A game's genre; "other" says nothing.
pub(super) fn genre(app: &App, game: &str) -> Option<String> {
    let genre = first_of(app, game, "genre");
    let known = genre.filter(|genre| !genre.eq_ignore_ascii_case("other"));
    known.map(|genre| genre_word(&genre))
}

/// The name on a cover that there is none for, at most three lines of it: the whole one stands
/// beside or under it.
fn stand_in<'a>(name: &str, width: f32) -> Element<'a, Message> {
    let line = 1.15;
    let room = width - 2. * tokens::SPACE_6;
    let fits = |words: &str| {
        let (font, size) = (tokens::TITLE, tokens::TYPE_20);
        ui::measure(words, font, size, line, room).height < 3.5 * line * size
    };
    fallback::caption(ui::shorten(name, fits), width, false)
}

fn cover<'a>(app: &'a App, g: &Geometry, i: usize, p: Palette) -> Element<'a, Message> {
    let state = &app.store.state;
    let key = game_key(app, i);
    let lit = lit(app, &key);
    let game = &state.catalog.games[i];
    let art = game_picture(app, &game.key, "cover");
    let art = art.and_then(|art| app.store.art.get(&art));
    // The chosen platform, else its most recommended entry's.
    let chosen = state.choice().platform.clone();
    let card = GameCard {
        art: Some(art.unwrap_or(fallback::ground(false))),
        mark: art.is_none().then(|| stand_in(&game.name, g.cover)),
        name: game.name.clone(),
        platform: chosen.or_else(|| first_of(app, &game.key, "origin")),
        width: g.cover,
        lit,
        lifted: lit || app.input.hovering(&key),
    };
    hot(game_card::game(card, p, send(&key)), &key)
}

/// An add-on's card in a list.
fn add_on<'a>(app: &'a App, item: &Value, p: Palette) -> Element<'a, Message> {
    let key = entry_key(item);
    let filled = |field: &str| Some(string(&item[field])).filter(|v| !v.is_empty());
    // A launcher stands among the recomps.
    let kind = match item["type"].as_str() {
        Some("emulator") => "emulator",
        Some("extension") => "extension",
        Some("store") => "store",
        _ => "recomp",
    };
    let does = || {
        let words = filled("description")?;
        Some(words.split(". ").next()?.trim_end_matches('.').to_owned())
    };
    let card = AddOn {
        art: app.store.art.get(&image(item, "icon")),
        icon: kind_icon(&item["type"]),
        name: string(&item["name"]),
        about: filled("game").or_else(does).unwrap_or_default(),
        platform: filled("origin"),
        kind: i18n::t(app.language, &format!("extstore.type.{kind}")),
        state: state_words(app, item),
        lifted: lit(app, &key) || app.input.hovering(&key),
        mirrored: i18n::direction(app.language) == i18n::Direction::Rtl,
    };
    hot(game_card::add_on(card, p, send(&key)), &key)
}

/// One recomp's card on its game's page.
pub(super) fn card<'a>(
    app: &'a App,
    item: &Value,
    key: String,
    p: Palette,
) -> Element<'a, Message> {
    let filled = |field: &str| Some(string(&item[field])).filter(|v| !v.is_empty());
    let updated = filled("updated").map(|date| plain_date(&date).unwrap_or(date));
    let size = item["size"].as_f64().filter(|size| *size > 0.);
    let facts = [
        ("star", item["stars"].as_u64().map(recomp::grouped)),
        ("clock", updated),
        (
            "hard-drive",
            size.map(crate::state::downloads::format_bytes),
        ),
    ];
    let by = filled("publisher");
    let by = by.map(|name| i18n::t_with(app.language, "extstore.by", &[("name", &name)]));
    let lit = lit(app, &key);
    let features = item["features"].as_array().into_iter().flatten();
    let card = game_card::recomp(
        Recomp {
            art: app.store.art.get(&image(item, "icon")),
            icon: kind_icon(&item["type"]),
            name: string(&item["name"]),
            by: by.unwrap_or_default(),
            platform: filled("origin"),
            facts: facts
                .into_iter()
                .filter_map(|(i, f)| Some((i, f?)))
                .collect(),
            state: state_words(app, item),
            features: features
                .filter_map(|f| f.as_str().map(str::to_owned))
                .collect(),
            lifted: lit || app.input.hovering(&key),
        },
        p,
        send(&key),
    );
    hot(card, &key)
}

fn part<'a>(app: &'a App, g: &Geometry, part: Part<'a>, p: Palette) -> Element<'a, Message> {
    match part {
        Part::Categories => categories(app, g),
        Part::Heading(words) => ui::page::section_header(words, None, None, p),
        Part::Covers(games) => row(games.map(|game| cover(app, g, game, p)))
            .spacing(COVER_GAP)
            .into(),
        Part::Cards(items) => row(items.iter().map(|&i| {
            container(add_on(app, app.store.state.at(i), p))
                .width(g.card)
                .into()
        }))
        .spacing(tokens::GRID_GAP_X)
        .into(),
    }
}

/// The parts in sight and a little around them; the others are only as high as they are.
fn list<'a>(app: &'a App, g: &Geometry, p: Palette) -> Element<'a, Message> {
    let all = blocks(app, g);
    let end = all.last().map_or(0., |b| b.y + b.height);
    let from = app.store.scroll - g.extent / 2.;
    let mut y = 0.;
    // By their place in the list, so that a part keeps its motion while others come and go.
    let mut lines = iced::widget::keyed_column([]);
    for Block {
        y: at,
        height,
        part: of,
    } in place::within(all, from, 2. * g.extent)
    {
        if y < at {
            lines = lines.push(-1, Space::new().height(at - y));
        }
        let line = container(part(app, g, of, p)).height(height);
        // iced's keyed column does not compare widget kinds: a part with state in the place of one
        // without would panic. Inside a row they are compared.
        lines = lines.push(at as i32, row![line]);
        y = at + height;
    }
    let lines = lines.push(-2, Space::new().height(end + tokens::SPACE_4 - y));
    let inset = iced::Padding::ZERO.left(g.inset).right(tokens::SPACE_4);
    scrollable(
        container(lines)
            .width(g.width + g.inset + tokens::SPACE_4)
            .padding(inset),
    )
    .id(GRID_ID)
    .on_scroll(|v| Message::Store(Msg::Scrolled(v.absolute_offset().y)))
    .direction(scrollable::Direction::Vertical(
        scrollable::Scrollbar::hidden(),
    ))
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

/// A category without anything in it: its drawing in its colours, and what comes here.
fn nothing<'a>(app: &'a App, p: Palette) -> Element<'a, Message> {
    let mods = app.store.state.choice().mode == Mode::Mods;
    let t = |key: &str| i18n::t(app.language, key);
    let (icon, colours, line, more) = if mods {
        (
            "wrench",
            tokens::CATEGORIES[4],
            "extstore.comingSoon",
            "extstore.modsWillShow",
        )
    } else {
        (
            "puzzle",
            tokens::CATEGORIES[3],
            "extstore.noExtensions",
            "extstore.extensionsWillShow",
        )
    };
    let words = |words: String, size, ink| {
        text(words)
            .size(size)
            .font(tokens::FONT_BOLD)
            .shaping(text::Shaping::Advanced)
            .color(ink)
    };
    let said = t(line);
    let page = column![
        game_card::emblem(icon, colours),
        words(t(line), tokens::TYPE_28, p.fg).font(ui::display(&said)),
        words(t(more), tokens::TYPE_14, p.muted),
    ]
    .spacing(tokens::SPACE_4)
    .align_x(iced::Alignment::Center);
    let page: Element<'a, Message> = container(page).center(Length::Fill).into();
    crate::accessibility::status(page, || said)
}

fn body<'a>(app: &'a App, g: &Geometry, p: Palette) -> Element<'a, Message> {
    let language = app.language;
    let state = &app.store.state;
    let room = |content: Element<'a, Message>| {
        let inset = [tokens::SPACE_2, g.inset];
        container(content).padding(inset).width(Length::Fill)
    };
    let empty = |icon, line: String, action: String| {
        let action = Some((ACTION, action, send(ACTION)));
        room(ui::empty::empty(icon, line, action, lit(app, ACTION), p)).into()
    };
    if place::nothing(app) {
        return nothing(app, p);
    }
    if state.waiting() {
        let cards = (0..g.cols).map(|_| ui::empty::skeleton(g.card, tokens::ADD_ON_HEIGHT, p));
        let words = i18n::t(language, "common.loading");
        let page = column![categories(app, g), row(cards).spacing(tokens::GRID_GAP_X)];
        let cards = room(page.spacing(tokens::SPACE_10).into());
        return crate::accessibility::status(cards, || words);
    }
    if let Some(code) = &state.failed {
        let words = if code == "other" {
            i18n::t(language, "extstore.failed")
        } else {
            i18n::t(language, &code_key(code))
        };
        return empty("circle-alert", words, i18n::t(language, "common.retry"));
    }
    if state.items.as_ref().is_none_or(Vec::is_empty) {
        let words = i18n::t(language, "ext.none");
        return empty("store", words, i18n::t(language, "extstore.checkSources"));
    }
    if blocks(app, g).is_empty() {
        let words = text(i18n::t(language, "search.none"))
            .size(tokens::TYPE_14)
            .shaping(text::Shaping::Advanced)
            .color(p.muted);
        return room(words.into()).into();
    }
    list(app, g, p)
}

pub(super) fn view(app: &App, p: Palette) -> Element<'_, Message> {
    let g = geometry(app);
    let page = column![
        container(header(app, p)).padding([0., g.inset]),
        Space::new().height(tokens::SPACE_3)
    ];
    let body = body(app, &g, p);
    if app.store.filters {
        page.push(row![body, filter::view(app, p)]).into()
    } else {
        page.push(body).into()
    }
}
