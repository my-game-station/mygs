//! The variants sheet selects a copy without launching. Download operations
//! run on the card's copy and keep the sheet open.
use super::*;
use crate::i18n::{tr, tr_with};
use crate::state::{
    downloads as jobs,
    game_page::state_word,
    menu::{Item as Entry, Menu},
};
use iced::widget::{button, column};
pub(crate) const WIDTH: f32 = 468.;
const HEIGHT: f32 = 99.59375;
pub(crate) fn label(g: &Game) -> String {
    // A recomp is listed as its game; among the copies it goes by its own name.
    if let Some(own) = g.text("copy_name").filter(|name| !name.is_empty()) {
        return own.to_owned();
    }
    if g.text("variant_kind") == Some("demo") {
        return tr("Demo").into();
    }
    let title = g.title.trim_end();
    let mut words = g
        .text("edition")
        .map(str::to_owned)
        .into_iter()
        .collect::<Vec<_>>();
    for suffix in ["demo", "test server", "public test", "playtest", "beta"] {
        if let Some((start, end)) = title.split_at_checked(title.len().saturating_sub(suffix.len()))
            && end.eq_ignore_ascii_case(suffix)
            && (start.is_empty() || start.ends_with([' ', ':', '–', '-']))
        {
            words.push(end.into());
            break;
        }
    }
    if words.is_empty() {
        g.source_name().into()
    } else {
        words.join(" ")
    }
}
fn details(app: &App, g: &Game) -> String {
    let mut words = vec![
        g.source_name().to_owned(),
        app.library.host_name(&g.host_id),
    ];
    if let Some(platform) = g.text("platform") {
        words.push(
            match platform.to_lowercase().as_str() {
                "linux" => "Linux",
                "windows" => "Windows",
                "macos" => "macOS",
                _ => platform,
            }
            .into(),
        )
    }
    if let Some(v) = g.text("version") {
        words.push(v.into())
    } else if g.raw["version"].is_number() {
        words.push(g.raw["version"].to_string())
    }
    if let Some(n) = g.number("size").filter(|v| *v > 0.) {
        words.push(game_panel::format_bytes(n).replace(' ', "\u{a0}"))
    }
    if g.host_id == "local"
        && g.source == "local"
        && let Some(path) = app
            .game
            .local_games
            .get(&g.id)
            .and_then(|v| v["executable"].as_str())
    {
        words.push(hero::launcher_path(path))
    }
    words.join(" · ")
}
fn job(app: &App, g: &Game) -> Option<jobs::Job> {
    app.downloads
        .jobs()
        .into_iter()
        .filter(|j| {
            jobs::job_category(j) == "downloads"
                && (!g.installed() || !j.finished())
                && !matches!(j.state.as_str(), "completed" | "cancelled")
                && crate::views::downloads::game_of(app, j)
                    .is_some_and(|game| game.key() == g.key())
        })
        .max_by(|a, b| {
            (!a.finished())
                .cmp(&(!b.finished()))
                .then(a.updated.total_cmp(&b.updated))
        })
}
fn actions(app: &App, g: &Game, j: Option<&jobs::Job>) -> Vec<&'static str> {
    if !g.online {
        return vec![];
    }
    if let Some(j) = j {
        let a = jobs::job_actions(j);
        return a
            .toggle
            .into_iter()
            .chain(a.cancel.then_some("cancel"))
            .collect();
    }
    // The page of a copy that needs setup is where it is set up.
    if g.installed() || g.needs_setup() {
        vec!["select"]
    } else if app.game.caps(g).download {
        vec!["download"]
    } else {
        vec![]
    }
}
pub(crate) fn status(app: &App, g: &Game) -> String {
    if !g.online {
        return tr("Offline").into();
    }
    if let Some(j) = job(app, g) {
        let mut s = match j.state.as_str() {
            "running" => tr("Downloading"),
            "queued" => tr("Queued"),
            "paused_by_user" | "paused" => tr("Paused"),
            "failed" => tr("Failed"),
            "waiting_retry" => tr("Waiting to retry"),
            "needs_owner" => tr("Needs attention"),
            _ => tr("Waiting"),
        }
        .to_owned();
        if let Some(f) = jobs::progress_fraction(&j.progress) {
            s.push_str(&format!(" {:.0}%", f * 100.))
        }
        let eta = jobs::format_eta(j.progress.eta_seconds);
        if j.state == "running" && !eta.is_empty() {
            s.push_str(" · ");
            s.push_str(&eta)
        }
        return s;
    }
    let host = app.library.host_name(&g.host_id);
    if g.installed() && g.host_id != "local" {
        return tr_with("Installed on {host}", &[("host", &host)]);
    }
    state_word(g).unwrap_or_else(|| {
        if g.installed() {
            tr("Installed").into()
        } else if g.host_id == "local" {
            tr("Not installed").into()
        } else {
            tr_with("Not installed on {host}", &[("host", &host)])
        }
    })
}
pub(super) fn keys(app: &App, key: &str) -> Vec<Vec<String>> {
    variants(app, key)
        .iter()
        .map(|&i| {
            let game = &app.library.games[i];
            let j = job(app, game);
            actions(app, game, j.as_ref())
                .into_iter()
                .map(|a| format!("variant:{a}:{}", game.key()))
                .collect()
        })
        .filter(|v: &Vec<_>| !v.is_empty())
        .collect()
}
pub(super) fn navigate(app: &mut App, d: Direction) -> Option<Task<Message>> {
    if !app.game.variants_open || app.game.ask.is_some() || app.game.variant_menu.is_some() {
        return None;
    }
    let key = app.focus.focused.as_deref()?;
    let rows = keys(app, app.route.selected.as_deref()?);
    let (i, k) = rows
        .iter()
        .enumerate()
        .find_map(|(i, row)| row.iter().position(|v| v == key).map(|k| (i, k)))?;
    let (next, col) = match d {
        Direction::Up => (i.saturating_sub(1), 0),
        Direction::Down => ((i + 1).min(rows.len() - 1), 0),
        Direction::Left => (i, k.saturating_sub(1)),
        Direction::Right => (i, (k + 1).min(rows[i].len() - 1)),
    };
    app.focus.focus(rows[next][col].clone());
    let y = next.saturating_sub(3) as f32 * (HEIGHT + tokens::SPACE_3);
    Some(iced::widget::operation::scroll_to(
        "game:variants",
        scrollable::AbsoluteOffset { x: 0., y },
    ))
}
fn commit(app: &mut App, copy: &str) -> Task<Message> {
    let keys = variants(app, copy)
        .iter()
        .map(|&i| app.library.games[i].key())
        .collect::<Vec<_>>();
    let order = choose_plays_first(&app.library.play_first, &keys, copy);
    app.library.play_first.set(order.clone());
    Task::perform(
        app.settings_page
            .saves
            .desktop(json!({"settings":{"playFirst":order}})),
        |result| Message::Game(Msg::Reply(Then::Ignore, result)),
    )
}
pub(super) fn menu(app: &mut App) -> Task<Message> {
    let Some(copy) = app
        .focus
        .focused
        .as_deref()
        .and_then(|key| key.strip_prefix("variant:"))
        .and_then(|k| k.split_once(':'))
        .map(|(_, k)| k.to_owned())
    else {
        return Task::none();
    };
    app.game.variant_menu = Some(copy);
    app.route.open_modal(MENU, app.focus.focused.clone());
    app.focus.focus("variant-menu:play");
    Task::none()
}
pub(super) fn close_menu(app: &mut App) {
    app.game.variant_menu = None;
    if app.route.modal == MENU {
        app.route.modal.clear();
        app.focus.focused = app.route.focus_before.take()
    }
}
pub(super) fn act(app: &mut App, key: &str) -> Task<Message> {
    if !app.game.variants_open || app.game.busy {
        return Task::none();
    }
    if key == "variant:close" {
        close_layer(app);
        return Task::none();
    }
    let Some((action, id)) = key.strip_prefix("variant:").and_then(|s| s.split_once(':')) else {
        return Task::none();
    };
    let Some(g) = app.library.games.iter().find(|g| g.key() == id).cloned() else {
        return Task::none();
    };
    let j = job(app, &g);
    if !actions(app, &g, j.as_ref()).contains(&action) {
        return Task::none();
    }
    match action {
        "download" => run(app.game.download(&g, &app.library.host_name(&g.host_id))),
        "select" => {
            let changed = app.route.selected.as_deref() != Some(id);
            close_layer(app);
            if !changed {
                return Task::none();
            }
            let saved = commit(app, id);
            app.route.selected = Some(id.into());
            let reads = sync(app);
            app.focus.focus("game:variants");
            Task::batch([saved, reads])
        }
        _ => j
            .and_then(|j| {
                crate::views::downloads::confirm(app, &format!("job:{}:{action}", j.key()))
            })
            .unwrap_or_else(Task::none),
    }
}
pub(crate) const MENU: &str = "variant-menu";
pub(crate) fn action_menu(app: &App) -> Option<Menu> {
    let id = app.game.variant_menu.as_ref()?;
    let copy = app.library.games.iter().find(|g| g.key() == *id)?;
    let title = title_of(app, id);
    let marked = |mark| title.as_ref().is_some_and(|t| app.library.marked(t, mark));
    let favorite = if marked(Mark::Favorite) {
        tr("Remove favorite")
    } else {
        tr("Add favorite")
    };
    let hidden = if marked(Mark::Hidden) {
        tr("Show")
    } else {
        tr("Hide")
    };
    let items = [
        ("play", tr("Play"), "play", true),
        ("first", tr("Set as first"), "arrow-up", false),
        ("maintenance", tr("Maintenance"), "wrench", true),
        ("options", tr("Game settings"), "sliders-horizontal", true),
        ("favorite", favorite, "heart", false),
        ("hidden", hidden, "eye-off", false),
    ];
    Some(Menu {
        title: copy.title.clone(),
        items: items
            .into_iter()
            .map(|(key, label, icon, opens)| Entry {
                key: format!("{MENU}:{key}"),
                label: label.into(),
                icon: Some(icon),
                danger: false,
                opens,
            })
            .collect(),
        ..Default::default()
    })
}
pub(crate) fn menu_action(app: &mut App, key: &str) -> Task<Message> {
    let Some(id) = app.game.variant_menu.clone() else {
        return Task::none();
    };
    if matches!(key, "variant-menu:favorite" | "variant-menu:hidden") {
        let Some(game) = app.library.games.iter().find(|g| g.key() == id).cloned() else {
            return Task::none();
        };
        return mark(
            app,
            &game,
            if key.ends_with("hidden") {
                Mark::Hidden
            } else {
                Mark::Favorite
            },
        );
    }
    close_menu(app);
    if key == "variant-menu:first" {
        return commit(app, &id);
    }
    if !matches!(
        key,
        "variant-menu:play" | "variant-menu:maintenance" | "variant-menu:options"
    ) {
        return Task::none();
    }
    app.game.variants_open = false;
    if key != "variant-menu:play" {
        app.game.variant_return = app.route.selected.clone()
    }
    app.route.selected = Some(id);
    let reads = sync(app);
    let action = if key != "variant-menu:play" {
        open_panel(app)
    } else {
        play(app, None)
    };
    Task::batch([reads, action])
}

fn card<'a>(app: &App, g: &Game, selected: bool, p: Palette) -> Element<'a, Message> {
    let j = job(app, g);
    let offered = actions(app, g, j.as_ref());
    let selectable = offered.contains(&"select");
    let key = format!("variant:select:{}", g.key());
    let focused = lit(app, &key);
    let muted = if g.online {
        p.muted
    } else {
        p.muted.scale_alpha(0.55)
    };
    let icon = container(icons::mark(app, g, tokens::SECTION_HEIGHT))
        .center(tokens::FIELD_HEIGHT)
        .style(move |_| container::Style {
            background: Some(iced::Color::WHITE.scale_alpha(0.06).into()),
            border: Border {
                radius: tokens::RADIUS_CONTROL.into(),
                ..Default::default()
            },
            ..Default::default()
        });
    let mut heading = row![
        text(label(g))
            .font(tokens::face(780))
            .size(tokens::TYPE_16)
            .line_height(iced::Pixels(tokens::SECTION_HEIGHT))
            .color(p.fg)
    ]
    .spacing(tokens::SPACE_2)
    .align_y(iced::Alignment::Center);
    if selected {
        heading = heading.push(ui::badge::pill(
            tr("Selected"),
            ui::badge::Pill::Tag,
            p.info,
            p,
        ))
    }
    let caption = |word: String| {
        text(word)
            .size(tokens::TYPE_12)
            .line_height(iced::Pixels(tokens::TYPE_12 * 1.65))
    };
    let info = column![
        heading,
        caption(details(app, g)).color(muted),
        caption(status(app, g))
            .font(tokens::FONT_BOLD)
            .color(if selectable {
                p.ok
            } else if j.is_some() {
                p.info
            } else {
                muted
            })
    ]
    .width(Length::Fill)
    .spacing(tokens::SEGMENT_GAP);
    let mut controls = row![].spacing(tokens::SPACE_2);
    for action in offered {
        if action == "select" {
            let mark: Element<'a, Message> = if selected {
                ui::icon("check", tokens::SWATCH, p.accent).into()
            } else {
                Space::new().into()
            };
            controls = controls.push(container(mark).center(tokens::TEXT_ACTION_HEIGHT));
            continue;
        }
        let id = format!("variant:{action}:{}", g.key());
        let name = match action {
            "pause" => "pause",
            "resume" => "play",
            "retry" => "rotate-cw",
            "cancel" => "x",
            _ => "download",
        };
        let target = crate::accessibility::button(
            container(ui::icon(name, tokens::SWATCH, p.fg)).center(tokens::TEXT_ACTION_HEIGHT),
        )
        .name(|| {
            match action {
                "pause" => tr("Pause download"),
                "resume" => tr("Resume download"),
                "retry" => tr("Retry download"),
                "cancel" => tr("Cancel download"),
                _ => tr("Download"),
            }
            .into()
        })
        .padding(0)
        .on_press_maybe((!app.game.busy).then(|| press_msg(&id)))
        .style(move |_, _| button::Style {
            background: Some(p.raised.into()),
            border: Border {
                radius: tokens::RADIUS_CONTROL.into(),
                ..Default::default()
            },
            ..Default::default()
        });
        controls = controls.push(hot(crate::input::grow(target, lit(app, &id)), &id));
    }
    let mut inner = column![
        row![icon, info, controls]
            .spacing(tokens::SPACE_3)
            .align_y(iced::Alignment::Center)
    ]
    .spacing(tokens::SPACE_2);
    if let Some(j) = j {
        inner = inner.push(ui::progress::bar(
            jobs::progress_fraction(&j.progress),
            ui::progress::Look::Job,
            j.state != "running",
            p,
        ))
    }
    let style = move |hover| container::Style {
        background: Some(
            if hover {
                p.accent.scale_alpha(0.12)
            } else {
                iced::Color::WHITE.scale_alpha(0.04)
            }
            .into(),
        ),
        border: Border {
            width: tokens::LINE,
            radius: tokens::RADIUS_CARD.into(),
            color: if hover {
                p.accent.scale_alpha(0.7)
            } else if selected {
                p.accent.scale_alpha(0.45)
            } else {
                iced::Color::WHITE.scale_alpha(0.08)
            },
        },
        ..Default::default()
    };
    let body = container(inner)
        .padding(tokens::SPACE_4 + tokens::LINE)
        .width(Length::Fill);
    if !selectable {
        return body.style(move |_| style(false)).into();
    }
    let target = crate::accessibility::button(body)
        .state(|spec| spec.selected = Some(selected))
        .padding(0)
        .on_press_maybe((!app.game.busy).then(|| press_msg(&key)))
        .style(move |_, s| {
            let look =
                style(focused || matches!(s, button::Status::Hovered | button::Status::Pressed));
            button::Style {
                background: look.background,
                border: look.border,
                ..Default::default()
            }
        });
    let shape = ui::motion::Effect::Shaped(tokens::RADIUS_CARD, false);
    let target = ui::motion::animate(target, shape, focused, true, iced::Color::TRANSPARENT);
    hot(target, &key)
}

pub(super) fn view<'a>(app: &'a App, game: &Game, p: Palette) -> Element<'a, Message> {
    let ids = variants(app, &game.key());
    let title = title_of(app, &game.key())
        .map(|t| titles::title_name(&app.library.games, &t, t.first))
        .unwrap_or_else(|| game.title.clone());
    let header = row![
        column![
            row![
                ui::icon("layers", tokens::ICON, p.fg),
                text(tr("Variants"))
                    .font(tokens::DIALOG_FONT)
                    .size(tokens::TYPE_20)
                    .line_height(iced::Pixels(tokens::TYPE_28 - tokens::LINE))
                    .color(p.fg),
                text(ids.len().to_string())
                    .font(tokens::face(800))
                    .size(tokens::TYPE_11)
                    .color(p.muted)
            ]
            .spacing(tokens::SPACE_2)
            .align_y(iced::Alignment::Center),
            text(title)
                .size(tokens::TYPE_14)
                .line_height(iced::Pixels(tokens::TYPE_14 * 1.65))
                .color(p.muted)
        ]
        .spacing(tokens::SPACE_2),
        Space::new().width(Length::Fill),
        ui::button::icon("x", false, false, p, press_msg("variant:close"))
    ]
    .padding(iced::Padding {
        top: tokens::SPACE_5,
        left: tokens::SPACE_5,
        right: tokens::SPACE_5,
        bottom: tokens::SPACE_3,
    });
    let cards = column(ids.into_iter().map(|i| {
        card(
            app,
            &app.library.games[i],
            app.library.games[i].key() == game.key(),
            p,
        )
    }))
    .spacing(tokens::SPACE_3)
    .padding([tokens::SPACE_2, tokens::SPACE_5]);
    let sheet = container(column![
        header,
        ui::scroll::barred(scrollable(cards).id("game:variants").height(Length::Fill))
    ])
    .padding(tokens::LINE)
    .width(WIDTH)
    .height(Length::Fill)
    .style(move |_| container::Style {
        background: Some(p.surface.into()),
        border: Border {
            radius: tokens::RADIUS_CARD.into(),
            width: tokens::LINE,
            color: p.fg.scale_alpha(tokens::PANEL_EDGE),
        },
        ..Default::default()
    });
    let animation = &app.game.variants_motion;
    let sheet: Element<'a, Message> = if animation.moving {
        let dx = (1. - animation.sheet.value)
            * ui::ahead()
            * WIDTH.min((app.window_size.width - tokens::SPACE_6).max(0.));
        iced::widget::float(sheet)
            .translate(move |_, _| iced::Vector::new(dx, 0.))
            .into()
    } else {
        sheet.into()
    };
    column![
        Space::new().height(tokens::WINDOW_CHROME_HEIGHT),
        container(iced::widget::opaque(sheet))
            .align_right(Length::Fill)
            .padding(tokens::SPACE_3)
    ]
    .into()
}

// Preserve the focused card while it moves. If the selected game leaves the
// library, resolve via a surviving sibling before the page changes owners.
pub(super) fn replacing(app: &mut App) -> Option<String> {
    if !app.game.variants_open || app.route.selected.is_none() || current(app).is_some() {
        return None;
    }
    let sibling = app
        .game
        .variant_order
        .iter()
        .find_map(|key| title_of(app, key))?;
    let key = app.library.games[sibling.first].key();
    app.route.selected = Some(key.clone());
    let visible = keys(app, &key);
    visible
        .get(1)
        .or_else(|| visible.first())
        .and_then(|row| row.first())
        .cloned()
}
pub(super) fn reconcile(app: &mut App) {
    if !app.game.variants_open || !app.route.modal.is_empty() {
        return;
    }
    let Some(id) = app.route.selected.as_deref() else {
        return;
    };
    let rows = keys(app, id);
    let focus = app.focus.focused.as_deref().unwrap_or_default();
    let previous = focus
        .strip_prefix("variant:")
        .and_then(|v| v.split_once(':'))
        .map(|(_, id)| id);
    let slot = previous
        .and_then(|k| app.game.variant_order.iter().position(|v| v == k))
        .unwrap_or(0);
    app.game.variant_order = variants(app, id)
        .into_iter()
        .map(|i| app.library.games[i].key())
        .collect();
    if rows.iter().flatten().any(|k| k == focus) {
        return;
    }
    let matching = previous.and_then(|id| {
        rows.iter().find(|items| {
            items
                .first()
                .is_some_and(|k| k.ends_with(&format!(":{id}")))
        })
    });
    if let Some(key) = matching
        .or_else(|| rows.get(slot))
        .or_else(|| rows.last())
        .and_then(|row| row.first())
    {
        app.focus.focus(key.clone())
    }
}
