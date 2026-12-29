//! `views/library/LibraryHeader.svelte`: the focused game's name,
//! the search field (`/` opens it) and the filters button.
use super::{Msg, SEARCH_ID, lit};
use crate::app::{App, Message};
use crate::i18n::tr;
use crate::state::titles::{self, Title};
use crate::tokens;
use crate::ui;
use iced::widget::{Space, button, row};
use iced::{Element, Length};

/// Shows only favourites, and every game again.
pub const FAVORITES: &str = "library-favorites";

fn favorites_label(app: &App) -> (String, bool) {
    let wide = app.window_size.width > tokens::NAV_BREAK;
    (crate::i18n::t(app.language, "nav.favorites"), wide)
}

pub(super) fn favorites_width(app: &App) -> f32 {
    let (label, wide) = favorites_label(app);
    if wide {
        ui::button::width(&label, true, ui::button::Look::Secondary).ceil()
    } else {
        tokens::TOOL_SIZE
    }
}

fn favorites(app: &App) -> Element<'_, Message> {
    let (on, lit) = (app.library.filters.favorites, lit(app, FAVORITES));
    let press = Message::Library(Msg::Favorites);
    let label = favorites_label(app);
    let width = favorites_width(app);
    ui::button::toggle("heart", label, on, lit, tokens::DARK, width, press)
}

pub fn view<'a>(app: &'a App, shelf: &[Title]) -> Element<'a, Message> {
    let palette = tokens::DARK;
    let library = &app.library;
    let focused = library.focused_in(shelf);
    let name = match focused {
        Some(at) => titles::title_name(&library.games, &shelf[at], shelf[at].first),
        None if library.start_failed => app.route.section.title(app.language),
        // The placeholders or the message below say what there is.
        None => String::new(),
    };
    let open = app.route.search_expanded || !app.route.query.is_empty();
    let search = if open {
        tokens::SEARCH_WIDTH_OPEN
    } else {
        tokens::SEARCH_WIDTH
    };
    let (_, _, inset) = tokens::grid(app.window_size.width);
    let tools = search + favorites_width(app) + 2. * tokens::TOOL_SIZE + 5. * tokens::UTILITY_GAP;
    let room = app.window_size.width - 2. * inset - tokens::GRID_SCROLLBAR - tools;
    let search_lit = lit(app, SEARCH_ID) || lit(app, "library-search-close");
    let end = open.then(|| {
        let press = Some(Message::Library(Msg::CloseSearch));
        let semantic = crate::accessibility::press(
            || crate::accessibility::Spec::button(tr("Close search"), true),
            &press,
        );
        let button = button(ui::icon("x", tokens::TYPE_14 + tokens::LINE, palette.muted))
            .padding(tokens::SEGMENT_GAP)
            .on_press_maybe(press)
            .style(|_, _| button::Style::default())
            .into();
        crate::accessibility::mark(crate::accessibility::control(button, semantic), || {
            crate::accessibility::Spec {
                key: Some("library-search-close".into()),
                ..crate::accessibility::Spec::new(accesskit::Role::GenericContainer, "")
            }
        })
    });
    let label = crate::i18n::t(app.language, "search.games");
    let input = ui::field::input(&label, &app.route.query, false, palette)
        .id(SEARCH_ID)
        .on_input(|query| Message::Library(Msg::Query(query)))
        .on_submit(Message::Library(Msg::SearchSubmit));
    let field = ui::search::search(
        input,
        &label,
        &app.route.query,
        search,
        search_lit,
        end,
        palette,
    );
    let field: Element<'a, Message> = if open {
        iced::widget::stack![field].into()
    } else {
        iced::widget::stack![
            field,
            iced::widget::mouse_area(
                Space::new()
                    .width(tokens::SEARCH_WIDTH)
                    .height(tokens::TOOL_SIZE)
            )
            .on_press(Message::Library(Msg::SearchFocus))
            .interaction(iced::mouse::Interaction::Text)
        ]
        .into()
    };
    let narrowing = library.has_filters() || app.route.filters_open;
    row![
        if library.shelf_view && !shelf.is_empty() {
            Element::from(Space::new())
        } else {
            let font = ui::display(&name);
            let shown = ui::elide(&name, font, tokens::TYPE_28, room);
            let words = ui::cover::game_title(shown, font, tokens::TYPE_28, palette);
            match focused {
                Some(at) => {
                    let game = &library.games[shelf[at].first];
                    super::logo::heading(app, game, name, 420., 72., words)
                }
                None => crate::accessibility::mark(words, || crate::accessibility::Spec {
                    label: name,
                    ..crate::accessibility::Spec::heading(1)
                }),
            }
        },
        Space::new().width(Length::Fill),
        ui::found(FAVORITES, favorites(app)),
        ui::found(
            "library-add",
            ui::button::tool(
                "plus",
                lit(app, "library-add"),
                false,
                palette,
                Message::Library(Msg::StartAdd)
            )
        ),
        ui::found(SEARCH_ID, field),
        ui::found(
            "library-filters",
            ui::button::tool(
                "sliders-horizontal",
                lit(app, "library-filters"),
                narrowing,
                palette,
                Message::Library(Msg::ToggleFilters),
            )
        ),
    ]
    .spacing(tokens::UTILITY_GAP)
    .padding(iced::Padding {
        left: inset,
        right: inset + tokens::GRID_SCROLLBAR,
        top: tokens::SPACE_8,
        bottom: 0.,
    })
    .height(tokens::HEADER_HEIGHT)
    .align_y(iced::Alignment::Center)
    .into()
}
