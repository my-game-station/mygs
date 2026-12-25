//! The filter beside a list: everything at once, each choice a press.
use super::*;
use crate::state::store_catalog::Sort;
use crate::ui::game_card;
use iced::widget::column;

/// Where the filter opens.
pub(super) const FIRST: &str = "extstore:filter:sort:recommended";
const SORT: &str = "extstore:filter:sort:";
const PLATFORM: &str = "extstore:filter:platform:";
const SOURCE: &str = "extstore:filter:source:";
const INSTALLED: &str = "extstore:filter:installed";
const RESET: &str = "extstore:filter:reset";
const PANEL_ID: &str = "extstore-filters";
const HEADING: f32 = tokens::SPACE_6;

struct Chip {
    key: String,
    label: String,
    platform: Option<String>,
    on: bool,
}

/// The groups there is something to choose from.
fn groups(app: &App) -> Vec<(String, Vec<Chip>)> {
    let t = |key: &str| i18n::t(app.language, key);
    let state = &app.store.state;
    let (catalog, choice) = (&state.catalog, state.choice());
    let chip = |key: String, label: String, on: bool| Chip {
        key,
        label,
        platform: None,
        on,
    };
    let sorts = Sort::ALL.map(|sort| {
        let label = t(&format!("extstore.sort.{}", sort.id()));
        chip(format!("{SORT}{}", sort.id()), label, choice.sort == sort)
    });
    let platforms = catalog.platforms.iter().map(|name| Chip {
        platform: Some(name.clone()),
        ..chip(
            format!("{PLATFORM}{name}"),
            name.clone(),
            choice.platform.as_ref() == Some(name),
        )
    });
    let sources = catalog.sources.iter().map(|(id, name)| {
        let on = choice.source.as_ref() == Some(id);
        chip(format!("{SOURCE}{id}"), name.clone(), on)
    });
    let installed = chip(INSTALLED.into(), t("common.installed"), choice.installed);
    let all = [
        (t("extstore.sort"), sorts.into()),
        (t("extstore.origin"), platforms.collect()),
        (t("extstore.source"), sources.collect()),
        (t("extstore.show"), vec![installed]),
    ];
    all.into_iter()
        .filter(|(_, c): &(_, Vec<_>)| !c.is_empty())
        .collect()
}

/// The chips in lines that fit the filter.
fn lines(chips: Vec<Chip>) -> Vec<Vec<(Chip, f32)>> {
    let mut out: Vec<Vec<(Chip, f32)>> = vec![vec![]];
    let mut used = 0.;
    for chip in chips {
        let width = game_card::chip_width(&chip.label, chip.platform.as_deref());
        if used > 0. && used + width > tokens::CONTEXT_PANE_WIDTH {
            out.push(vec![]);
            used = 0.;
        }
        used += width + tokens::SPACE_2;
        if let Some(line) = out.last_mut() {
            line.push((chip, width));
        }
    }
    out
}

pub(super) fn press(app: &mut App, key: &str) -> Task<Message> {
    let named = |start: &str| key.strip_prefix(start).map(str::to_owned);
    // The chosen one again takes the choice back.
    let turn = |now: &mut Option<String>, to: String| {
        *now = Some(to).filter(|to| now.as_ref() != Some(to));
    };
    choose(app, |choice| {
        if let Some(id) = named(SORT) {
            choice.sort = Sort::ALL
                .into_iter()
                .find(|s| s.id() == id)
                .unwrap_or_default();
        } else if let Some(name) = named(PLATFORM) {
            turn(&mut choice.platform, name);
        } else if let Some(id) = named(SOURCE) {
            turn(&mut choice.source, id);
        } else if key == INSTALLED {
            choice.installed = !choice.installed;
        } else {
            choice.reset();
        }
    })
}

pub(super) fn layout(app: &App) -> Vec<(String, Rect, &'static str)> {
    let g = geometry(app);
    let left = g.inset + g.width + tokens::SPACE_6;
    let mut y = g.top + tokens::SPACE_2;
    let mut out = Vec::new();
    for (_, chips) in groups(app) {
        y += HEADING + tokens::SPACE_2;
        for line in lines(chips) {
            let mut x = left;
            for (chip, width) in line {
                let rect = Rect::new(x, y, width, tokens::CHIP_HEIGHT);
                out.push((chip.key, rect, "extstore-filters"));
                x += width + tokens::SPACE_2;
            }
            y += tokens::CHIP_HEIGHT + tokens::SPACE_2;
        }
        y += tokens::SPACE_3;
    }
    let rect = Rect::new(left, y, tokens::CONTEXT_PANE_WIDTH, tokens::BUTTON_HEIGHT);
    out.push((RESET.to_owned(), rect, "extstore-filters"));
    out
}

pub(super) fn view(app: &App, p: Palette) -> Element<'_, Message> {
    let groups = groups(app).into_iter().map(|(name, chips)| {
        let name = text(name)
            .size(tokens::TYPE_14)
            .font(tokens::FONT_BOLD)
            .shaping(text::Shaping::Advanced)
            .color(p.muted);
        let lines = lines(chips).into_iter().map(|line| {
            let chips = line.into_iter().map(|(chip, _)| {
                let (key, platform) = (chip.key, chip.platform);
                let on = lit(app, &key);
                let platform = platform.as_deref();
                let view = game_card::chip(chip.label, platform, chip.on, on, p, send(&key));
                ui::found(&key, hot(view, &key))
            });
            row(chips).spacing(tokens::SPACE_2).into()
        });
        column![
            container(name).height(HEADING),
            column(lines).spacing(tokens::SPACE_2)
        ]
        .spacing(tokens::SPACE_2)
        .into()
    });
    let reset = ui::button::action(
        i18n::t(app.language, "footer.reset"),
        None,
        ui::button::Look::Secondary,
        lit(app, RESET),
        p,
        Some(send(RESET)),
    );
    let lines = column(groups)
        .push(ui::found(RESET, hot(reset, RESET)))
        .spacing(tokens::SPACE_5)
        .padding(iced::Padding {
            left: tokens::SPACE_2,
            right: tokens::gutter(app.window_size.width),
            top: tokens::SPACE_2,
            bottom: tokens::SPACE_4,
        });
    let lines = scrollable(lines)
        .id(PANEL_ID)
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::hidden(),
        ))
        .height(Length::Fill);
    let width =
        tokens::CONTEXT_PANE_WIDTH + tokens::SPACE_2 + tokens::gutter(app.window_size.width);
    container(ui::motion::follow(lines, app.shown_focus(), true))
        .width(width)
        .into()
}
