//! Shelf.svelte. Focus may run ahead of the details during a directional repeat.
use super::*;
use crate::i18n::tr;
use crate::views::game::{self as game_view, main_action};
use iced::widget::column;
use iced::widget::{Space, stack};
use ui::button::{Action, Look};

pub(super) fn width(app: &App) -> f32 {
    (app.window_size.height * 0.17).clamp(120., 260.)
}

pub(crate) fn detail_offset(app: &App) -> f32 {
    width(app) / tokens::TILE_ASPECT
        + tokens::SPACE_3
        + tokens::FIELD_LINE
        + tokens::SPACE_12
        + if app.route.filters_open {
            0.
        } else {
            tokens::HEADER_HEIGHT - tokens::SPACE_6 + tokens::SPACE_6 / 4.
        }
}

pub(super) fn target(app: &App, title: &Title) -> usize {
    title
        .variants
        .iter()
        .copied()
        .find(|&i| Some(app.library.games[i].key()) == app.library.detail)
        .unwrap_or(title.first)
}

fn selection<'a>(app: &App, titles: &'a [Title]) -> Option<&'a Title> {
    titles
        .iter()
        .find(|t| {
            t.variants
                .iter()
                .any(|&i| Some(app.library.games[i].key()) == app.library.detail)
        })
        .or_else(|| app.library.focused_in(titles).map(|i| &titles[i]))
        .or_else(|| titles.first())
}

pub(super) fn choose(app: &mut App, key: &str) {
    if app.panel.is_some() || !app.route.modal.is_empty() {
        return;
    }
    if let Some(t) = shelf(app).iter().find(|t| t.key == key) {
        if let Some(launch) = &app.game.launch
            && !t
                .variants
                .iter()
                .any(|&i| app.library.games[i].key() == launch.game)
        {
            return;
        }
        app.library.detail = Some(app.library.games[target(app, t)].key());
        app.library.focused = Some(key.into());
    }
}

pub(super) fn press(app: &mut App, key: &str, cover: bool) -> Task<Message> {
    if !app.route.on_shelf() || !app.route.modal.is_empty() {
        return Task::none();
    }
    choose(app, key);
    let Some(t) = shelf(app).into_iter().find(|t| t.key == key) else {
        return Task::none();
    };
    let game = &app.library.games[target(app, &t)];
    if cover && game_view::waits(app, game) {
        let id = game.key();
        open(app, key);
        app.route.selected = Some(id);
        return Task::none();
    }
    let main = main_action(app, game);
    if main.is_none() || (cover && (!game.installed() || game.running())) {
        app.focus.focus(if main.is_some() {
            "shelf-main"
        } else {
            "shelf-more"
        });
        return Task::none();
    }
    let id = game.key();
    if !game.installed() {
        return download::start(app, &id);
    }
    if !app.library.shelf_view {
        open(app, key);
        return game_view::act(app, &id);
    }
    if app.game.launch.is_some() {
        return Task::none();
    }
    // Retain the variant for the launch owner and any questions it opens.
    // The embedded route keeps the row visible and focus stays on the cover.
    app.library.embedded = true;
    app.route.selected = Some(id.clone());
    let focused = app.focus.focused.clone();
    let checks = game_view::sync(app);
    app.focus.focused = focused;
    Task::batch([checks, game_view::act(app, &id)])
}

pub fn navigate(app: &mut App, action: &str) -> Option<Task<Message>> {
    if embedded(app)
        && app.panel.is_none()
        && app.route.modal.is_empty()
        && app.game.launch.is_some()
        && matches!(action, "menu" | "confirm" | "back")
    {
        return Some(Task::none());
    }
    if embedded(app) && app.route.modal.is_empty() && action == "back" {
        return Some(return_to_row(app));
    }
    if app.route.on_shelf()
        && app.route.modal.is_empty()
        && action == "down"
        && app.focus.focused.as_deref() == Some(SEARCH_ID)
    {
        if !app.route.search_expanded && app.route.query.is_empty() {
            // The collapsed toolbar has no active search to submit. Return
            // to the remembered title, even when the grid has one row.
            restore_focus(app);
            return Some(app.apply(crate::state::navigation::Outcome::Nothing));
        }
        return Some(update(app, Msg::SearchSubmit));
    }
    if !app.library.shelf_view || !app.route.on_shelf() || !app.route.modal.is_empty() {
        return None;
    }
    if action == "menu" && shelf(app).is_empty() {
        return Some(Task::none());
    }
    let key = app.focus.focused.clone()?;
    if let Some(title) = key.strip_prefix("tile:") {
        if matches!(action, "down" | "menu") {
            if !shelf(app).iter().any(|t| t.key == title) {
                return Some(Task::none());
            }
            choose(app, title);
            if action == "menu" && app.game.launch.is_some() {
                return Some(Task::none());
            }
            if action == "menu" {
                return Some(more(app, title));
            }
            let game = app
                .library
                .games
                .iter()
                .find(|g| Some(g.key()) == app.library.detail)?;
            app.focus.focus(if main_action(app, game).is_some() {
                "shelf-main"
            } else {
                "shelf-more"
            });
            let id = game.key();
            if app.library.live_detail.as_ref() == Some(&id) {
                return Some(Task::none());
            }
            let mut requests = Vec::new();
            if let Some(old) = app.library.live_detail.replace(id)
                && let Some(previous) = app.library.games.iter().find(|g| g.key() == old)
            {
                requests.extend(app.game.leave(previous));
            }
            requests.extend(app.game.open(game));
            return Some(game_view::run(requests));
        }
    } else if key.starts_with("shelf-") && matches!(action, "up" | "back") {
        restore_focus(app);
        return Some(glide::details(app, 0.));
    } else if key.starts_with("shelf-") && action == "down" {
        return Some(glide::details(app, detail_offset(app)));
    }
    None
}

pub(super) fn more(app: &mut App, key: &str) -> Task<Message> {
    if app.game.launch.is_some() {
        return Task::none();
    }
    app.input.hovered = None;
    open(app, key);
    app.library.embedded = app.library.shelf_view;
    // Sync the selected game before opening its panel. A later route sync
    // would otherwise discard the newly opened panel as belonging to the old game.
    let load = game_view::sync(app);
    Task::batch([load, game_view::open_panel(app)])
}

pub(super) fn items(app: &App, titles: &[Title], items: &mut Vec<Item>, body: f32) {
    let w = width(app);
    for (i, t) in titles.iter().enumerate() {
        let x = tokens::grid(app.window_size.width).2 + i as f32 * (w + tokens::SHELF_GAP);
        let item = Item::new(tile_key(t), Rect::new(x, body, w, w / tokens::TILE_ASPECT))
            .in_group("shelf");
        items.push(if Some(&t.key) == app.library.focused.as_ref() {
            item.current()
        } else {
            item
        });
    }
    let Some(t) = selection(app, titles) else {
        return;
    };
    let game = &app.library.games[target(app, t)];
    let mut x = tokens::grid(app.window_size.width).2;
    for (key, size) in [
        ("shelf-main", 109.),
        ("shelf-more", 115.),
        ("shelf-favorite", 49.),
    ] {
        if key == "shelf-main" && main_action(app, game).is_none() {
            continue;
        }
        items.push(
            Item::new(
                key,
                Rect::new(x, body + w / tokens::TILE_ASPECT + 180., size, 49.),
            )
            .in_group("actions"),
        );
        x += size + tokens::SPACE_3;
    }
}

pub(super) fn view<'a>(app: &'a App, titles: &[Title]) -> Element<'a, Message> {
    let p = tokens::DARK;
    let lib = &app.library;
    // Hide updates the row immediately. The active panel retains its game
    // until Back, even if the title is no longer in the filtered list.
    let held = if embedded(app) {
        lib.titles().into_iter().find(|t| {
            t.variants
                .iter()
                .any(|&i| Some(lib.games[i].key()) == app.route.selected)
        })
    } else {
        None
    };
    let Some(title) = held.as_ref().or_else(|| selection(app, titles)) else {
        return Space::new().into();
    };
    let i = target(app, title);
    let game = &lib.games[i];
    let w = width(app);
    let inset = tokens::grid(app.window_size.width).2;
    // The chosen cover stays sharp under its game's panel.
    let pitch = w + tokens::SHELF_GAP;
    let length = inset + titles.len() as f32 * pitch + app.window_size.width - w;
    let reach = grid::Reach::new(app, scrolled(app).0, app.window_size.width, length);
    let ready = keep::ready((scrolled(app).0 / pitch) as usize, titles.len());
    let covers = titles.iter().enumerate().map(|(i, t)| {
        let chosen = t.key == title.key;
        if !chosen && !reach.holds(inset + i as f32 * pitch, w, std::slice::from_ref(t)) {
            let size = iced::Size::new(w, grid::tile_height(app, t, w));
            return keep::place(app, std::slice::from_ref(t), i, &ready, size);
        }
        let sharp = ui::motion::Effect::Sharp;
        ui::motion::animate(
            tile_view(app, t, w),
            sharp,
            chosen,
            false,
            iced::Color::TRANSPARENT,
        )
    });
    let covers = row(covers).spacing(tokens::SHELF_GAP);
    let covers = iced::widget::mouse_area(container(covers).padding(iced::Padding {
        top: tokens::SPACE_6,
        bottom: tokens::SPACE_6,
        left: inset,
        right: (app.window_size.width - w - inset).max(0.),
    }))
    .on_scroll(|d| Message::Library(Msg::Wheel(d)));
    // The row scrolls in a higher box than it takes, so that no halo or shadow is cut.
    let [above, below] = tokens::LIFT_ROOM;
    let room = iced::Padding::ZERO.top(above).bottom(below);
    let strip = scrollable(container(covers).padding(room))
        .id(SHELF_ID)
        .direction(scrollable::Direction::Horizontal(
            scrollable::Scrollbar::hidden(),
        ))
        // After the direction, which brings an anchor of its own.
        .anchor_x(if app.rtl() {
            scrollable::Anchor::End
        } else {
            scrollable::Anchor::Start
        })
        .on_scroll(|v| Message::Library(Msg::Scrolled(v.absolute_offset().x, 0.)))
        .width(Length::Fill);
    let room = iced::Padding::ZERO.top(-above).bottom(-below);
    let mut strip = stack![container(strip).padding(room)];
    {
        let mouse = app.input.mode == InputMode::Mouse && titles.len() > 1;
        let page = |icon, by| {
            // A see-through colour does not hide a picture: iced draws it black.
            crate::accessibility::button(
                ui::icon(icon, tokens::SPACE_6, p.fg).opacity(f32::from(mouse)),
            )
            .name(|| {
                if by < 0 {
                    tr("Previous games").into()
                } else {
                    tr("Next games").into()
                }
            })
            .state(|spec| spec.hidden = !mouse)
            .padding(tokens::UTILITY_GAP)
            .style(move |_, _| iced::widget::button::Style {
                background: mouse.then(|| p.bg.scale_alpha(0.8).into()),
                border: iced::Border {
                    radius: tokens::RADIUS_ROUND.into(),
                    ..Default::default()
                },
                ..Default::default()
            })
            .on_press_maybe(mouse.then_some(Message::Library(Msg::Page(by))))
        };
        strip = strip.push(
            container(row![
                page("chevron-left", -1),
                Space::new().width(Length::Fill),
                page("chevron-right", 1)
            ])
            .padding(iced::Padding {
                left: inset - tokens::SPACE_3,
                right: inset - tokens::SPACE_3,
                ..Default::default()
            })
            .center_y(w / tokens::TILE_ASPECT + tokens::SPACE_12),
        );
    }
    let meta = row![
        ui::cover::source_mark(game.source_icon(), tokens::BUTTON_ICON + tokens::LINE),
        text(game.source_name().to_owned())
            .size(tokens::TYPE_12)
            .font(tokens::face(650)),
        Space::new().width(tokens::UTILITY_GAP),
        container(
            Space::new()
                .width(tokens::STATUS_SIZE)
                .height(tokens::STATUS_SIZE)
        )
        .style(move |_| container::Style {
            background: Some(
                if game.online {
                    p.online
                } else {
                    tokens::OFFLINE
                }
                .into()
            ),
            border: iced::Border {
                radius: tokens::RADIUS_ROUND.into(),
                ..Default::default()
            },
            ..Default::default()
        }),
        text(lib.host_name(&game.host_id))
            .font(tokens::face(750))
            .size(tokens::TYPE_12)
            .color(p.muted)
    ]
    .align_y(iced::Alignment::Center)
    .spacing(tokens::SPACE_2);
    // A running download stands in for the status, as on the game's page.
    let status = match game_view::download::listed(app, game).filter(|_| !game.installed()) {
        Some(job) => Some(download::chip(job, p)),
        None => game_view::hero::status(app, game, p),
    };
    let mut facts = row![]
        .spacing(tokens::SPACE_4)
        .align_y(iced::Alignment::Center);
    if let Some(status) = status {
        facts = facts.push(status);
    }
    let mut actions = row![]
        .spacing(tokens::SPACE_3)
        .align_y(iced::Alignment::Center);
    let button = |key: &str, label: &str, icon: &str, look, msg| {
        ui::found(
            key,
            Action {
                look,
                width: None,
                large: true,
            }
            .view(
                label.into(),
                Some(icon),
                lit(app, key),
                p,
                (key != "shelf-more" || app.game.launch.is_none()).then_some(Message::Library(msg)),
            ),
        )
    };
    if let Some((label, icon)) = main_action(app, game) {
        actions = actions.push(button(
            "shelf-main",
            label,
            icon,
            Look::Primary,
            Msg::Main(title.key.clone()),
        ));
    }
    // Beside Play, whose own handler ignores a repeated press.
    if app
        .game
        .launch
        .as_ref()
        .is_some_and(|l| l.game == game.key())
        && app
            .game
            .hero(game, 1)
            .contains(&crate::state::game_page::Hero::Cancel)
    {
        actions = actions.push(game_view::hero::hero_button(
            app,
            &crate::state::game_page::Hero::Cancel,
            p,
        ));
    }
    actions = actions
        .push(button(
            "shelf-more",
            tr("More"),
            "ellipsis",
            Look::Secondary,
            Msg::More(title.key.clone()),
        ))
        .push(ui::found(
            "shelf-favorite",
            game_view::hero::favorite_button(
                lib.marked(title, Mark::Favorite),
                lit(app, "shelf-favorite"),
                p,
                Message::Library(Msg::Mark(title.key.clone(), Mark::Favorite)),
            ),
        ));
    let name = titles::title_name(&lib.games, title, i);
    let words = ui::words(name.clone());
    let side = ui::start(&words);
    let font = ui::display(&words);
    let words = text(words)
        .size(tokens::TYPE_28)
        .font(font)
        .align_x(side)
        .shaping(iced::widget::text::Shaping::Advanced)
        .line_height(iced::widget::text::LineHeight::Relative(1.15))
        .color(p.fg);
    let (width, height) = (tokens::HERO_LOGO_WIDTH, tokens::HERO_LOGO_HEIGHT);
    let heading = logo::heading(app, game, name, width, height, words);
    let heading = ui::motion::layer(heading, ui::motion::Effect::Sharp);
    let mut hero = column![
        meta,
        heading,
        // As high while a start leaves the status out.
        row![Space::new().height(tokens::SECTION_HEIGHT), facts].align_y(iced::Alignment::Center),
        container(actions).padding(iced::Padding {
            top: tokens::TYPE_11,
            ..Default::default()
        })
    ]
    .spacing(tokens::TYPE_14);
    if let Some(launch) = app.game.launch.as_ref().filter(|l| l.game == game.key()) {
        hero = hero.push(
            text(crate::state::launch::stage_label(if app.reduced_motion() {
                launch.stage
            } else {
                launch.shown
            }))
            .size(tokens::TYPE_12)
            .color(p.muted),
        )
    }
    let hero = container(column![
        hero,
        Space::new().height(tokens::SPACE_12 * 2.),
        detail_body(app, game)
    ])
    .padding([0., inset]);
    let hero = row![
        hero,
        Space::new().height(
            (app.window_size.height - tokens::WINDOW_CHROME_HEIGHT - tokens::FOOTER_HEIGHT).max(0.),
        )
    ];
    page(app, titles, strip, hero)
}

/// The scrolled page of the Shelf: the toolbar over `strip`, or over what stands in its place,
/// then `hero`.
pub(super) fn page<'a>(
    app: &'a App,
    titles: &[Title],
    strip: impl Into<Element<'a, Message>>,
    hero: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    let (strip, hero) = (strip.into(), hero.into());
    let content = if app.route.filters_open {
        column![strip, hero]
    } else {
        let top = stack![
            column![
                Space::new().height(tokens::HEADER_HEIGHT - tokens::SPACE_6 + tokens::SPACE_6 / 4.),
                strip
            ],
            header::view(app, titles)
        ];
        column![top, hero]
    };
    let page = scrollable(content)
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::hidden(),
        ))
        .id("library-details")
        .on_scroll(|v| Message::Library(Msg::DetailsOffset(v.absolute_offset().y)))
        .height(Length::Fill);
    // The strip moves the covers itself.
    let button = app.shown_focus().filter(|key| !key.starts_with("tile:"));
    ui::motion::follow(page, button, true)
}

/// The main button went with what it offered: focus goes to the one beside it, and back when
/// there is something to offer again.
pub fn keep_focus(app: &mut App) {
    let gone = match app.focus.focused.as_deref() {
        Some("shelf-main") => false,
        Some("shelf-more") if app.focus.stands_in => true,
        _ => return,
    };
    let mut games = app.library.games.iter();
    let game = games.find(|g| Some(g.key()) == app.library.detail);
    let Some(game) = game else {
        return;
    };
    // The app never goes to Close game by itself.
    let offers = main_action(app, game).is_some() && !(gone && game_view::closes(app, game));
    if offers == gone {
        app.focus
            .focus(if gone { "shelf-main" } else { "shelf-more" });
        app.focus.stands_in = !gone;
    }
}

/// A panel opened from a cover keeps the strip underneath it. A notification
/// for a filtered-out title still opens the standalone page.
pub fn embedded(app: &App) -> bool {
    app.library.embedded
        && app.library.shelf_view
        && app.route.selected.is_some()
        && app.route.section == Section::Library
}
pub fn sync_route(app: &mut App) {
    if !app.library.embedded {
        return;
    }
    if app.route.selected.is_none() {
        app.library.embedded = false;
        return;
    }
    if app.panel.is_none()
        && app.game.launch.is_none()
        && app.game.ask.is_none()
        && !app.game.variants_open
        && app.route.modal.is_empty()
    {
        app.library.embedded = false;
        app.route.selected = None;
        app.screen_return = None;
        if app
            .focus
            .focused
            .as_deref()
            .is_some_and(|k| k.starts_with("game:") || k.starts_with("panel:"))
        {
            restore_focus(app);
        }
    }
}
pub fn with_panel(app: &App) -> Element<'_, Message> {
    if app.panel.is_none() && !app.game.variants_open {
        return super::view(app);
    }
    let panel = container(game_view::view(app))
        .width(tokens::GAME_PANEL_WIDTH)
        .height(Length::Fill)
        .clip(true);
    stack![super::view(app), container(panel).align_right(Length::Fill)].into()
}

fn return_to_row(app: &mut App) -> Task<Message> {
    game_view::close_layer(app);
    app.route.selected = None;
    app.library.embedded = false;
    app.screen_return = None;
    let task = settle(app);
    restore_focus(app);
    task
}

fn detail_body<'a>(app: &App, game: &titles::Game) -> Element<'a, Message> {
    let p = tokens::DARK;
    let mut details = column![].spacing(tokens::SPACE_4);
    if let Some(summary) = game.raw["info"]["summary"].as_str() {
        details = details.push(text(summary.to_owned()).size(tokens::TYPE_14).color(p.fg))
    }
    // Game and Installation are panel About groups. Shelf embeds the
    // overview, whose details can be empty until metadata arrives.
    if let Some(record) = app
        .game
        .records
        .get(&game.key())
        .and_then(|r| r.record.as_ref())
    {
        let mut rows = vec![];
        for (key, name) in [
            ("status", tr("Play status")),
            ("rating", tr("Rating")),
            ("notes", tr("Notes")),
        ] {
            if let Some(value) = record.get(key).filter(|v| !v.is_null()) {
                let value = match key {
                    "status" => crate::state::play_record::status_name(value.as_str()).to_owned(),
                    "rating" => crate::state::play_record::rating_name(value.as_u64()),
                    _ => value.as_str().unwrap_or_default().to_owned(),
                };
                let end = ui::row::End::value(value);
                rows.push(ui::row::Row::new(name, end, false).view(p, None::<Message>));
            }
        }
        if !rows.is_empty() {
            details = details.push(ui::row::group(tr("Play record").into(), rows, p))
        }
    }
    details.into()
}

#[cfg(test)]
#[test]
fn the_row_starts_in_its_slot_in_both_directions() {
    use crate::test_support::Stage;
    let slot = |language: &str| {
        let mut app = App::default();
        let settings =
            json!({"view": "shelf", "language": language, "favorites": [], "hidden": []});
        let boot = json!({"settings": settings, "profiles": [], "localAvailable": true});
        drop(app.update(Message::Bootstrapped(Ok(boot))));
        let game =
            |i| json!({"id": format!("g{i}"), "title": format!("Game {i:02}"), "installed": true});
        let games: Vec<_> = (0..30).map(game).collect();
        let games = Ok(json!({"online": true, "games": games}));
        drop(app.update(Message::Library(Msg::Read("local".into(), games))));
        let first = tile_key(&shelf(&app)[0]);
        let mut stage = Stage::new(app.window_size);
        stage
            .find(app.view_with_accessibility(true), &first)
            .unwrap()
    };
    let (english, arabic) = (slot("en"), slot("ar"));
    let mirrored = crate::window::SIZE.width - english.x - english.width;
    assert!((arabic.x - mirrored).abs() < 1., "{arabic:?} {english:?}");
}
