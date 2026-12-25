//! Grid layout, cover overlay and first-load tiles.
use super::*;
use crate::i18n::tr;
use iced::widget::column;
pub(super) fn tile_view<'a>(app: &'a App, title: &Title, width: f32) -> Element<'a, Message> {
    let palette = tokens::DARK;
    let library = &app.library;
    let game = &library.games[title.first];
    let marker = titles::title_marker(&library.games, title);
    let sources: Vec<&'static str> = marker
        .as_ref()
        .map_or_else(|| vec![game.source.clone()], |m| m.sources.clone())
        .iter()
        .map(|source| {
            // In colour as long as one of its copies is installed.
            let copies = title.variants.iter().map(|&i| &library.games[i]);
            let installed = copies
                .filter(|g| g.source == *source)
                .any(titles::Game::installed);
            let icon = titles::source_icon(source);
            if installed {
                icon
            } else {
                titles::plain_icon(icon)
            }
        })
        .collect();
    let key = tile_key(title);
    let favorite = library.marked(title, Mark::Favorite);
    let hidden = library.marked(title, Mark::Hidden);
    let art = app.covers.art.get(&game.key());
    // In colour as long as another copy plays, whichever copy the owner chose.
    let waits = library.title_needs_setup(title);
    let plays = playable(game) || (game.needs_setup() && game.online && !waits);
    let dimmed =
        !game.installed() && !plays && !waits && !library.downloading.contains(&game.key());
    let name = titles::title_name(&library.games, title, title.first);
    // The stand-in cover has no colour to sweep in (`.cover-color` needs the art).
    let progress = download::job_for(app, game).map(|job| {
        let progress = download::tile_progress(game, job);
        ui::tile::TileProgress {
            fraction: if art.is_some() { progress.fraction } else { 0. },
            ..progress
        }
    });
    let grey = !plays && grey_cover(game, progress.is_some_and(|p| p.clock) && art.is_some());
    let shown = if grey {
        app.covers.grey.get(&game.key()).or(art)
    } else {
        art
    };
    let fallback_name = art.is_none().then(|| name.clone());
    let tile = tile::tile(
        TileView {
            key: art.map(|_| ui::motion::depth::identity(&title.key)),
            name,
            subtitle: String::new(),
            note: String::new(),
            art: Some(shown.unwrap_or_else(|| fallback::ground(grey))),
            flight_art: art.and_then(|art| app.covers.flights.get(art)),
            width,
            selected: library.focused.as_ref() == Some(&title.key),
            lit: lit(app, &key) || app.input.hovering(&key),
            focused: lit(app, &key),
            dimmed,
            grey,
            favorite,
            hidden,
            offline: (game.installed() || game.needs_setup()) && !game.online,
            setup: waits && progress.is_none(),
            playing: game.running(),
            sources,
            more: marker.as_ref().map_or(0, |m| m.more),
            host: None,
            words: TileWords {
                hidden: tr("Hidden").into(),
                offline: tr("Offline").into(),
                playing: tr("Playing").into(),
            },
            progress,
        },
        palette,
        TileEvents {
            press: Message::Library(if library.shelf_view {
                Msg::Select(title.key.clone())
            } else {
                Msg::Open(title.key.clone())
            }),
            enter: Message::Hover(key.clone()),
            exit: Message::Unhover(key.clone()),
            actions: vec![],
            show_actions: false,
        },
    );
    let tile = if let Some(name) = fallback_name {
        iced::widget::stack![tile, fallback::caption(name, width, grey)].into()
    } else {
        tile
    };
    let tile = iced::widget::mouse_area(tile)
        .on_right_press(Message::Library(Msg::Context(title.key.clone())))
        .into();
    let tile = download::overlay(app, game, width, ui::bound(&key, tile));
    if crate::accessibility::enabled()
        && let Some(launch) = app.game.launch.as_ref().filter(|l| l.game == game.key())
    {
        let (status, _) = crate::state::launch::status_line(&launch.caught_up());
        return crate::accessibility::mark(tile, || crate::accessibility::Spec {
            key: Some(format!("{key}:launch")),
            ..crate::accessibility::Spec::live(
                accesskit::Role::Status,
                format!("{}: {status}", game.title),
                accesskit::Live::Polite,
            )
        });
    }
    tile
}

/// Installed on its host and the host is online (`.cover.offline`, Tile `dimmed`).
pub(super) fn playable(game: &titles::Game) -> bool {
    game.installed() && game.online
}

/// Grey copy and shade for a game not playable now; a downloading cover with art gets the
/// clock instead (`.cover.clock`), which greys and darkens it itself.
fn grey_cover(game: &titles::Game, sweeping: bool) -> bool {
    !playable(game) && !sweeping
}

pub(super) fn pitch(width: f32) -> f32 {
    width / tokens::TILE_ASPECT + tokens::SPACE_3 + tokens::FIELD_LINE + tokens::GRID_GAP_Y
}

/// Where a row starts under the grid's padding, and how high it is with its names.
pub(super) fn row_at(app: &App, shelf: &[Title], row: usize) -> (f32, f32) {
    let (columns, width, _) = grid_metrics(app);
    let games = &app.library.games;
    let height = |titles: &[Title]| {
        let name = |t: &Title| tile::name_height(&titles::title_name(games, t, t.first), width);
        let names = titles.iter().map(name).fold(tokens::FIELD_LINE, f32::max);
        width / tokens::TILE_ASPECT + tokens::SPACE_3 + names
    };
    let mut rows = shelf.chunks(columns).map(height);
    let above = rows.by_ref().take(row).map(|h| h + tokens::GRID_GAP_Y);
    (above.sum(), rows.next().unwrap_or_default())
}

pub(super) fn grid<'a>(app: &'a App, shelf: &[Title]) -> Element<'a, Message> {
    let (columns, tile_width, inset) = grid_metrics(app);
    let rows = shelf.chunks(columns).map(|chunk| {
        chunk
            .iter()
            .fold(row![].spacing(tokens::GRID_GAP_X), |line, title| {
                line.push(tile_view(app, title, tile_width))
            })
            .into()
    });
    // Beside the filters the grid scrolls in a wider box than it takes, so that no halo is cut.
    let room = if app.route.filters_open {
        filters::gap(app)
    } else {
        0.
    };
    let tiles = column(rows)
        .spacing(tokens::GRID_GAP_Y)
        .padding(iced::Padding {
            top: tokens::GRID_TOP,
            bottom: tokens::SPACE_12 + tokens::SPACE_1 + tokens::LINE,
            left: inset,
            right: inset + room,
        });
    // The standard grid scrolls its toolbar away with the first row.
    // Filters have their own column and keep the full-width toolbar.
    let content = if app.route.filters_open {
        column![tiles]
    } else {
        column![header::view(app, shelf), tiles]
    };
    let content = ui::motion::depth::mark(
        ui::motion::depth::Slot::Body {
            left: inset,
            right: inset + room + tokens::GRID_SCROLLBAR,
            bottom: tokens::SPACE_12,
        },
        content,
    );
    let grid = scrollable(content)
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::hidden(),
        ))
        .id(SHELF_ID)
        .on_scroll(|v| {
            let at = v.absolute_offset();
            Message::Library(Msg::Scrolled(at.x, at.y))
        })
        .height(Length::Fill);
    container(grid)
        .padding(iced::Padding::ZERO.right(-room))
        .into()
}

/// The initial six placeholders use the same wrapping and aspect as the covers.
pub(super) fn placeholders(app: &App) -> Element<'_, Message> {
    let p = tokens::DARK;
    let (cols, w, inset) = grid_metrics(app);
    let lines = (0..6).step_by(cols).map(|start| {
        row((start..(start + cols).min(6)).map(|_| {
            column![
                empty::skeleton(w, w / tokens::TILE_ASPECT, p),
                empty::skeleton(w * 0.8, tokens::TYPE_14, p),
                empty::skeleton(w * 0.45, tokens::TYPE_12, p),
            ]
            .spacing(tokens::SPACE_2)
            .into()
        }))
        .spacing(tokens::GRID_GAP_X)
        .into()
    });
    let page = scrollable(
        column(lines)
            .spacing(tokens::GRID_GAP_Y)
            .padding(iced::Padding {
                top: tokens::GRID_TOP,
                left: inset,
                right: inset,
                bottom: tokens::SPACE_12 + tokens::SPACE_1 + tokens::LINE,
            }),
    );
    ui::scroll::barred(page.height(Length::Fill))
}

#[test]
fn only_a_game_installed_on_an_online_host_is_in_colour() {
    let game = |installed: bool, online: bool| {
        titles::normalize_games(
            &serde_json::json!([{"id": "a", "installed": installed}]),
            "h",
            online,
        )
        .remove(0)
    };
    assert!(playable(&game(true, true)));
    assert!(!playable(&game(true, false)));
    assert!(!playable(&game(false, true)));
    assert!(!playable(&game(false, false)));
    assert!(grey_cover(&game(false, true), false));
    assert!(
        !grey_cover(&game(false, true), true),
        "the sweep alone darkens a download"
    );
    assert!(!grey_cover(&game(true, true), false));
}

#[test]
fn a_store_logo_has_its_colour_only_for_an_installed_game() {
    let games = titles::normalize_games(
        &serde_json::json!([
            {"id": "a", "source": "steam", "installed": true},
            {"id": "b", "source": "steam", "installed": false},
            {"id": "c", "source": "mine", "installed": false},
        ]),
        "h",
        true,
    );
    let icons: Vec<_> = games.iter().map(titles::Game::source_icon).collect();
    assert_eq!(icons, ["steam", "steam-plain", "other"]);
    for icon in [
        "steam",
        "epicgames",
        "gog",
        "amazon",
        "kytyps5",
        "astroport",
    ] {
        let plain = titles::plain_icon(icon);
        let drawing = |icon| ui::cover::source_logo(icon).id();
        assert!(plain != icon && drawing(plain) != drawing(icon), "{icon}");
        assert_ne!(drawing(plain), drawing("other"), "{icon}");
        for size in [24, 28] {
            let key = format!("source/{plain}/{size}");
            assert!(crate::icons::optical(&key).is_some(), "{key}");
        }
    }
}
