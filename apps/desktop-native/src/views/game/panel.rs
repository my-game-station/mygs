use super::local_date::backup_date;
use super::*;
use crate::i18n::{later, tr, tr_with};
use game_panel::fields as model;
use game_panel::source::{backup_label, progress_label};
use iced::widget::button;
use iced::widget::column;
use ui::field::Value as Field;

pub(super) fn enabled(panel: &Panel, item: &Value) -> bool {
    model::visible(&panel.page, item) && model::enabled(&panel.host, panel.running, item)
}
fn source<'a>(app: &App, panel: &Panel, section: &Value, p: Palette) -> Element<'a, Message> {
    let rows = section["items"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|item| {
            if !model::visible(&panel.page, item) {
                return vec![];
            }
            if item["kind"] == "cards" {
                return vec![cards(
                    app,
                    item,
                    tokens::GAME_PANEL_WIDTH - tokens::SPACE_12 * 2.,
                    p,
                )];
            }
            if item["kind"] == "progress" {
                return app
                    .downloads
                    .jobs()
                    .into_iter()
                    .find(|j| {
                        item["job_id"] == j.id
                            && j.host_id.as_deref().unwrap_or("local") == panel.host
                    })
                    .map(|j| {
                        vec![ui::progress::bar(
                            crate::state::downloads::progress_fraction(&j.progress),
                            ui::progress::Look::Job,
                            j.state != "running",
                            p,
                        )]
                    })
                    .unwrap_or_default();
            }
            if item["kind"] == "toggle_list" {
                return mods::rows(app, item, p);
            }
            if item["kind"] == "rows" {
                return item["rows"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|v| {
                        read(
                            v["label"].as_str().unwrap_or_default(),
                            v["value"].as_str().unwrap_or_default().into(),
                            p,
                        )
                    })
                    .collect();
            }
            let key = format!("panel:source:{}", item["id"].as_str().unwrap_or_default());
            let label = item["label"].as_str().unwrap_or_default();
            let value = &item["value"];
            let display = model::display(item);
            if !enabled(panel, item) {
                return vec![read(label, display, p)];
            }
            let tag = if item["kind"] == "button" {
                None
            } else if matches!(item["scope"].as_str(), Some("game" | "game_on_device"))
                && item["scope"] == item["from"]
            {
                Some(tr("Changed for this game"))
            } else {
                Some(tr("Default"))
            };
            let control = match item["kind"].as_str() {
                Some("choice" | "slider") => Field::Choice(&display),
                Some("number") => Field::Number(&display),
                Some("path") => Field::Path(&display),
                Some("text" | "secret") => Field::Text(&display),
                Some("multi") => Field::Multi(&display),
                Some("colour") => Field::Colour(&display),
                Some("switch") => Field::Switch(&key, value == true),
                _ => Field::List(&display),
            };
            let id = item["id"].as_str().unwrap_or_default();
            vec![icons::with_icon(
                app,
                &item["icon"],
                hot(
                    ui::field::interactive(
                        label,
                        ui::field::Beside {
                            tag,
                            ..Default::default()
                        },
                        control,
                        lit(app, &key),
                        p,
                        press_msg(&key),
                        Some(&|by| Message::Game(Msg::Adjust(format!("source:{id}"), by as i32))),
                    ),
                    &key,
                ),
            )]
        })
        .collect();
    icons::with_icon(
        app,
        &section["icon"],
        group(
            section["title"].as_str().unwrap_or_default().into(),
            rows,
            p,
        ),
    )
}

fn read<'a>(label: &str, value: String, p: Palette) -> Element<'a, Message> {
    Row::new(label, End::value(value), false).view(p, None)
}

fn settings<'a>(app: &'a App, panel: &'a Panel, p: Palette) -> Element<'a, Message> {
    let mut body = column![];
    let mut title = "";
    let mut rows = vec![];
    for item in panel.rows() {
        let def = panel.definitions.get(&item.key).unwrap_or(&Value::Null);
        let section = section_for(&item.key, def);
        if section != title {
            if !rows.is_empty() {
                body = body.push(group(tr(title).into(), std::mem::take(&mut rows), p))
            }
            title = section;
        }
        let key = format!("panel:row:{}", item.key);
        let support = &panel.page["standard"][&item.key];
        if support["level"] == "fixed" {
            let value = support["values"].get(0);
            let label = game_panel::choices(def)
                .into_iter()
                .find(|(v, _)| Some(v) == value)
                .map(|(_, s)| s)
                .unwrap_or(item.value);
            rows.push(read(&item.label, label, p));
            continue;
        }
        if key == controller::KEY {
            rows.push(hot(
                ui::field::field(
                    tr("Layout"),
                    Field::List(&item.value),
                    lit(app, &key),
                    p,
                    press_msg(&key),
                ),
                &key,
            ));
            continue;
        }

        if current(app).is_some_and(|g| game_panel::live::panel_locked(g, &item.key)) {
            rows.push(hot(
                ui::locked::row(&item.label, &item.value, lit(app, &key), p),
                &key,
            ));
            continue;
        }
        let (tag, reset) = if item.changed {
            let reset = press_msg(&format!("panel:reset:{}", item.key));
            let reset = ui::row::reset(false, p, reset);
            (tr("Changed for this game"), Some(reset))
        } else {
            (tr("Default"), None)
        };
        let lines = panel.editors.get(&item.key);
        let field = if lines.is_some() {
            Field::Plain(&item.value)
        } else if def["kind"] == "switch" {
            Field::Switch(&key, panel.current(&item.key, def) == true)
        } else {
            Field::Choice(&item.value)
        };
        let line = ui::field::interactive(
            &item.label,
            ui::field::Beside {
                tag: Some(tag),
                reset,
                ..Default::default()
            },
            field,
            lit(app, &key),
            p,
            press_msg(&key),
            Some(&|by| Message::Game(Msg::Adjust(item.key.clone(), by as i32))),
        );
        let line = if let Some(content) = lines {
            let id = item.key.clone();
            let hint = if id.ends_with("variables") {
                tr("KEY=VALUE, one per line")
            } else {
                tr("One argument per line")
            };
            let field = ui::field::lines(content, false, p)
                .id(key.clone())
                .placeholder(hint)
                .height(tokens::ROW_HEIGHT + tokens::SPACE_5 + tokens::LINE)
                .padding(tokens::SPACE_3)
                .on_action(move |a| Message::Game(Msg::Edit(id.clone(), a)));
            container(column![
                line,
                container(crate::accessibility::entry(
                    field,
                    hint,
                    accesskit::Role::MultilineTextInput,
                    crate::accessibility::enabled()
                        .then(|| content.text())
                        .as_deref(),
                    true
                ))
                .padding(iced::Padding {
                    left: tokens::SPACE_5,
                    right: tokens::SPACE_5,
                    bottom: tokens::SPACE_3,
                    ..Default::default()
                })
            ])
            .style(move |_| ui::row::plain(ui::row::Ground::Rest, p))
            .into()
        } else {
            line
        };
        rows.push(hot(line, &key));
        if item.key == "compatibility.runtime"
            && let Some(t) = app
                .game
                .trial
                .as_ref()
                .filter(|t| t.game == panel.game && t.launched)
        {
            let key = "panel:keep-runtime";
            rows.push(hot(
                ui::field::field(
                    &tr_with("Keep {name} for this game", &[("name", &t.label)]),
                    Field::List(""),
                    lit(app, key),
                    p,
                    press_msg(key),
                ),
                key,
            ))
        }
    }
    if !rows.is_empty() {
        body = body.push(group(tr(title).into(), rows, p))
    }
    body.into()
}

fn body<'a>(app: &'a App, game: &Game, panel: &'a Panel, p: Palette) -> Element<'a, Message> {
    let mut body = column![];
    if let Some(error) = &panel.error {
        body = body.push(crate::accessibility::alert(
            text(error.clone()).size(tokens::TYPE_12).color(p.danger),
            || error.clone(),
        ))
    }
    match panel.tab {
        Tab::Display | Tab::Compatibility | Tab::Advanced => {
            body = body.push(settings(app, panel, p))
        }
        Tab::Source | Tab::Mods => {
            for section in panel.sections(panel.tab) {
                body = body.push(source(app, panel, section, p))
            }
        }
        Tab::Saves => {
            let mut progress = vec![hot(
                ui::field::field(
                    tr("Progress location"),
                    Field::Plain(&progress_label(&panel.progress)),
                    lit(app, "panel:progress"),
                    p,
                    press_msg("panel:progress"),
                ),
                "panel:progress",
            )];
            if let Some(label) = panel.cloud.label() {
                progress.push(read(tr("Cloud"), label.into(), p));
            }
            body = body.push(group(tr("Progress").into(), progress, p));
            let mut rows = vec![];
            for b in &panel.backups {
                let Some(id) = b["id"].as_str() else { continue };
                let key = format!("panel:backup:{id}");
                let end = End::opens(backup_label(b));
                let busy = panel.progress["moving"] == true;
                let row = Row {
                    busy,
                    ..Row::new(backup_date(b), end, lit(app, &key))
                };
                let line = row.view(p, (!busy).then(|| press_msg(&key)));
                rows.push(hot(line, &key));
            }
            if rows.is_empty() && !panel.progress.is_null() {
                rows.push(read(tr("Backups"), tr("None").into(), p))
            }
            if !rows.is_empty() {
                body = body.push(group(tr("Backups").into(), rows, p))
            }
            if let Some(migration) = native_saves::rows(app, &panel.native_saves, p) {
                body = body.push(migration);
            }
        }
        Tab::Maintenance => {
            let mut installation = vec![];
            let mut library = vec![];
            for action in maintenance_rows(app, game) {
                let key = format!("panel:act:{}", action.id);
                if action.id == "uninstall" && app.game.uninstalling.contains(&game.key()) {
                    installation.push(
                        container(installation::progress(p))
                            .padding([0., tokens::SPACE_5])
                            .width(Length::Fill)
                            .center_y(tokens::ROW_HEIGHT)
                            .style(move |_| ui::row::plain(ui::row::Ground::Rest, p))
                            .into(),
                    );
                    continue;
                }
                let line = ui::field::field(
                    action.label,
                    Field::List(""),
                    lit(app, &key),
                    p,
                    press_msg(&key),
                );
                let rows = if matches!(action.id, "hide" | "show") {
                    &mut library
                } else {
                    &mut installation
                };
                rows.push(hot(line, &key))
            }
            if !installation.is_empty() {
                body = body.push(group(tr("Installation").into(), installation, p))
            }
            body = body.push(group(tr("Library").into(), library, p));
            if !panel.native && panel.maintenance.has_environment() {
                body = body.push(group(
                    tr("Windows setup").into(),
                    vec![maintenance::view(app, panel, p)],
                    p,
                ))
            }
        }
        Tab::About => body = body.push(about::view(app, game, panel, p)),
    }
    if !matches!(panel.tab, Tab::Source | Tab::Mods) {
        for section in panel.sections(panel.tab) {
            body = body.push(source(app, panel, section, p))
        }
    }
    if panel.tab == Tab::Advanced {
        let mut identifiers = vec![read(tr("Game id"), game.id.clone(), p)];
        if let Some(id) = game
            .text("source_id")
            .map(str::to_owned)
            .or_else(|| game.raw["source_id"].as_u64().map(|v| v.to_string()))
        {
            identifiers.push(read(tr("Store id"), id, p));
        }
        identifiers.push(read(tr("Host"), app.library.host_name(&game.host_id), p));
        body = body.push(group(tr("Identifiers").into(), identifiers, p));
    }
    body.width(Length::Fill)
        .padding(iced::Padding {
            top: tokens::SPACE_2,
            left: tokens::SPACE_5,
            right: tokens::SPACE_5,
            bottom: tokens::SPACE_6,
        })
        .into()
}

pub(super) fn view<'a>(
    app: &'a App,
    game: &'a Game,
    panel: &'a Panel,
    p: Palette,
) -> Element<'a, Message> {
    let mut hint = None;
    let mut tabs = column![].spacing(tokens::SPACE_1).padding(tokens::SPACE_2);
    for (index, tab) in panel.tabs().into_iter().enumerate() {
        let key = tab.key();
        let active = panel.tab == tab;
        let focused = lit(app, &key);
        let name = if tab == Tab::Source {
            panel.page["source"]["name"]
                .as_str()
                .unwrap_or(tr("Source"))
        } else {
            tr(tab.label())
        };
        let press = Some(press_msg(&key));
        let semantic = crate::accessibility::press(
            || crate::accessibility::Spec {
                role: accesskit::Role::Tab,
                selected: Some(active),
                ..crate::accessibility::Spec::button(name, true)
            },
            &press,
        );
        let control = button(
            container(ui::icon(
                tab.icon(),
                tokens::ICON,
                if active { p.fg } else { p.muted },
            ))
            .center(tokens::BUTTON_HEIGHT),
        )
        .padding(0)
        .on_press_maybe(press)
        .style(move |_, status| button::Style {
            background: if active {
                Some(p.accent_soft.into())
            } else {
                (focused || matches!(status, button::Status::Hovered | button::Status::Pressed))
                    .then_some(p.raised.into())
            },
            border: Border {
                radius: tokens::RADIUS_CONTROL.into(),
                ..Default::default()
            },
            ..Default::default()
        });
        let tip = container(
            text(name.to_owned())
                .size(tokens::TYPE_12)
                .font(tokens::FONT_BOLD)
                .color(p.fg),
        )
        .padding([tokens::SPACE_1, tokens::SPACE_2])
        .style(move |_| container::Style {
            background: Some(p.raised.into()),
            border: Border {
                radius: tokens::RADIUS_CONTROL.into(),
                ..Default::default()
            },
            ..Default::default()
        });
        // Under the pointer, or where the pad stands. A click leaves the focus here unseen.
        if app.input.hovering(&key) || focused {
            hint = Some((index, tip));
        }
        tabs = tabs.push(hot(
            crate::accessibility::control(crate::input::grow(control, focused), semantic),
            &key,
        ));
    }
    let heading = row![
        crate::accessibility::mark(
            text(ui::words(game.title.clone()))
                .font(tokens::DIALOG_FONT)
                .align_x(ui::start(&game.title))
                .size(tokens::TYPE_20)
                .color(p.fg)
                .into(),
            || crate::accessibility::Spec::heading(1),
        ),
        Space::new().width(Length::Fill),
        hot(
            ui::button::icon(
                "x",
                false,
                lit(app, "panel:close"),
                p,
                press_msg("panel:close")
            ),
            "panel:close"
        )
    ]
    .height(tokens::SPACE_12 + tokens::SPACE_5)
    .padding(iced::Padding {
        top: tokens::SPACE_4,
        bottom: tokens::SPACE_3,
        left: tokens::SPACE_5,
        right: tokens::SPACE_5,
    })
    .align_y(iced::Alignment::Center);
    let divider = container(Space::new())
        .height(Length::Fill)
        .width(tokens::LINE)
        .style(move |_| container::Style {
            background: Some(p.line.into()),
            ..Default::default()
        });
    let rows = scrollable(body(app, game, panel, p))
        .id("game:panel")
        .on_scroll(|view| Message::Game(Msg::Scrolled(view.absolute_offset().y)))
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::hidden(),
        ))
        .height(Length::Fill)
        .width(Length::Fill);
    // The settings rows glide into view by themselves (`panel_actions::move_row`).
    let focused = app.shown_focus();
    let focused = focused.filter(|key| !key.starts_with("panel:row:"));
    let sheet = container(column![
        heading,
        row![tabs, divider, ui::motion::follow(rows, focused, true)]
    ])
    .width(tokens::GAME_PANEL_WIDTH)
    .height(Length::Fill)
    .padding(tokens::LINE)
    .style(move |_| container::Style {
        background: Some(p.surface.into()),
        border: Border {
            radius: tokens::RADIUS_CARD.into(),
            color: p.fg.scale_alpha(tokens::PANEL_EDGE),
            width: tokens::LINE,
        },
        ..Default::default()
    });
    let sheet = ui::motion::layer(sheet, ui::motion::Effect::Sheet);
    // The name of a tab stands beside the panel, where it covers none of its rows.
    let beside: Element<'_, Message> = hint.map_or_else(
        || Space::new().into(),
        |(i, tip)| {
            let above = tokens::SPACE_12 + tokens::SPACE_5 + tokens::SWATCH;
            container(tip)
                .padding(iced::Padding {
                    top: above + i as f32 * tokens::SPACE_12,
                    right: tokens::SPACE_2,
                    ..Default::default()
                })
                .into()
        },
    );
    let beside = container(beside).align_right(Length::Fill);
    let layer = container(row![beside, iced::widget::opaque(sheet)])
        .align_right(Length::Fill)
        .padding(iced::Padding {
            top: tokens::WINDOW_CHROME_HEIGHT + tokens::SPACE_3,
            right: tokens::SPACE_3,
            bottom: tokens::SPACE_3,
            left: tokens::SPACE_3,
        });
    layer.into()
}

/// "Restore saves?" for the chosen backup.
pub(super) fn restoring(game: &Game, panel: &Panel) -> Option<Sheet> {
    let date = backup_date(panel.restoring.as_ref()?);
    let words = tr_with(
        "Replaces the saves of {game} with the backup from {date}. The current saves are backed up first.",
        &[("game", &game.title), ("date", &date)],
    );
    let restore = choice("restore", tr("Restore"));
    Some(Sheet {
        title: tr("Restore saves?").into(),
        body: vec![Part::Line(words)],
        error: panel.error.clone(),
        answers: answers(choice("cancel", tr("Cancel")), Some(restore), None),
        prefix: "panel:",
        hold: if panel.busy { Hold::Runs } else { Hold::Free },
        ..Default::default()
    })
}

/// The group a setting stands in, compared like `stream::section`.
pub(super) fn section_for(key: &str, def: &Value) -> &'static str {
    match key {
        "compatibility.environment_variables" => later("Environment"),
        "compatibility.runtime" | "compatibility.launch_arguments" => later("Compatibility"),
        "input.virtual_pad" | "game.layout" => later("Controls"),
        k if game_panel::stream::section(k).is_some() => {
            game_panel::stream::section(k).unwrap_or(later("Stream"))
        }
        k if k.starts_with("input.") => later("Controllers"),
        _ if def["group"] == "performance" => later("Performance"),
        _ => later("On this device"),
    }
}

pub(super) fn cards<'a>(app: &App, item: &Value, width: f32, p: Palette) -> Element<'a, Message> {
    let entries = item["cards"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|card| {
            use ui::cards::{Entry, Tier};
            Entry {
                name: card["label"].as_str().unwrap_or_default().into(),
                description: card["description"].as_str().unwrap_or_default().into(),
                tier: match card["tier"].as_str() {
                    Some("bronze") => Some(Tier::Bronze),
                    Some("silver") => Some(Tier::Silver),
                    Some("gold") => Some(Tier::Gold),
                    Some("platinum") => Some(Tier::Platinum),
                    _ => None,
                },
                hidden: card["hidden"] == true,
                unlocked: card["unlocked"] == true,
                date: None,
                art: icons::raster(app, &card["image"]),
            }
        })
        .collect::<Vec<_>>();
    ui::cards::cards(&entries, width, p)
}
