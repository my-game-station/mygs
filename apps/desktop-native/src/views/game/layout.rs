use super::*;
use crate::i18n::tr;
/// The layer over the page has the pad: the dialog, else the panel, else the Variants sheet.
pub fn layer_items(app: &App) -> Option<(Vec<Item>, HashMap<String, GroupInfo>)> {
    if let Some(picker) = &app.game.picker {
        let choices = (0..picker.options.len())
            .map(|i| vec![format!("game:pick:{i}")])
            .collect::<Vec<_>>();
        return Some(ui::dialog::items(&choices, app.window_size));
    }
    let list = |keys: Vec<String>, x: f32, top: f32| {
        keys.into_iter()
            .enumerate()
            .map(|(i, key)| {
                let rect = Rect::new(
                    x,
                    top + i as f32 * tokens::ROW_HEIGHT,
                    tokens::DIALOG_WIDTH,
                    tokens::ROW_HEIGHT,
                );
                Item::new(key, rect)
            })
            .collect::<Vec<_>>()
    };
    let top = tokens::WINDOW_CHROME_HEIGHT;
    let x = app.window_size.width - tokens::GAME_PANEL_WIDTH;
    if let Some(panel) = &app.panel {
        let mut items: Vec<Item> = panel
            .tabs()
            .iter()
            .enumerate()
            .map(|(i, tab)| {
                let rect = Rect::new(
                    x,
                    top + i as f32 * tokens::SPACE_12,
                    tokens::SPACE_12,
                    tokens::SPACE_12,
                );
                let item = Item::new(tab.key(), rect).in_group("tabs");
                if *tab == panel.tab {
                    item.current()
                } else {
                    item
                }
            })
            .collect();
        let rows = panel_keys(app, panel);
        items.extend(
            list(rows, x + tokens::SPACE_12 + tokens::SPACE_4, top)
                .into_iter()
                .map(|i| i.in_group("rows")),
        );
        let groups = HashMap::from([
            (
                "tabs".to_owned(),
                GroupInfo {
                    layout: Layout::List,
                    order: 0,
                },
            ),
            (
                "rows".to_owned(),
                GroupInfo {
                    layout: Layout::List,
                    order: 1,
                },
            ),
        ]);
        return Some((items, groups));
    }
    if app.game.variants_open {
        let key = app.route.selected.as_deref().unwrap_or_default();
        let mut items = vec![];
        let mut groups = HashMap::new();
        for (i, keys) in variants::keys(app, key).into_iter().enumerate() {
            let group = format!("copy:{i}");
            groups.insert(
                group.clone(),
                GroupInfo {
                    layout: Layout::Row,
                    order: i as i32,
                },
            );
            for (j, k) in keys.into_iter().enumerate() {
                items.push(
                    Item::new(
                        k,
                        Rect::new(
                            x + j as f32 * tokens::SPACE_10,
                            top + i as f32 * tokens::SPACE_12,
                            tokens::SPACE_10,
                            tokens::SPACE_10,
                        ),
                    )
                    .in_group(group.clone()),
                )
            }
        }
        return Some((items, groups));
    }
    None
}

/// The page's own controls, laid out as the view draws them.
pub fn items(app: &App, items: &mut Vec<Item>, groups: &mut HashMap<String, GroupInfo>) {
    let Some(game) = current(app) else {
        return;
    };
    let top = tokens::WINDOW_CHROME_HEIGHT + tokens::SPACE_6;
    items.push(ui::button::back_item(
        "game:back",
        Rect::new(tokens::SPACE_6, top, tokens::SPACE_12, tokens::SPACE_6),
    ));
    groups.insert(
        "actions".into(),
        GroupInfo {
            layout: Layout::Wrap,
            order: 1,
        },
    );
    groups.insert(
        "record".into(),
        GroupInfo {
            layout: Layout::List,
            order: 4,
        },
    );
    let hero_y = top + tokens::SPACE_6 + tokens::SPACE_12 * 2.0;
    let count = variants(app, &game.key()).len();
    let pitch = tokens::TILE_WIDTH / 2.0 + tokens::SPACE_3;
    let heroes = super::download::heroes(app, game, count);
    let mut row = vec![];
    for hero in &heroes {
        if *hero == Hero::More {
            let saves = save_jobs::current_job(app, game).map(save_jobs::buttons);
            row.extend(saves.into_iter().flatten().map(|(key, _)| (key, true)));
            row.extend(hero::source_button(app, game).map(|_| ("game:source".into(), true)));
        }
        row.push((hero.key(), can_focus(app, game, hero)));
    }
    // As the page last drew them: in a small window they go on in a second line.
    let places = app.game.button_places.borrow();
    let place = |i: usize| {
        if places.len() == row.len() {
            places[i]
        } else {
            iced::Rectangle::new(
                iced::Point::new(i as f32 * pitch, 0.),
                iced::Size::new(tokens::TILE_WIDTH / 2., tokens::SPACE_10),
            )
        }
    };
    for (i, (key, _)) in row.iter().enumerate().filter(|(_, (_, works))| *works) {
        let at = place(i);
        let rect = Rect::new(
            tokens::SPACE_6 + at.x,
            hero_y + at.y,
            at.width,
            tokens::SPACE_10,
        );
        items.push(Item::new(key.clone(), rect).in_group("actions"));
    }
    let hero_y = hero_y + place(row.len() - 1).y;
    if !launches(app, game) && app.asks.about(&game.key()).is_some() {
        let y = hero_y + tokens::SPACE_10;
        let rect = Rect::new(tokens::SPACE_6, y, pitch, tokens::PLAY_STATUS_HEIGHT);
        items.push(Item::new(QUESTION, rect).in_group("question"));
        let layout = Layout::Row;
        groups.insert("question".into(), GroupInfo { layout, order: 2 });
    }
    if game.running()
        && let Some(r) = app.game.roster.get(&game.key())
    {
        groups.insert(
            "players".into(),
            GroupInfo {
                layout: Layout::Row,
                order: 3,
            },
        );
        for (i, key) in roster::keys(game, r).into_iter().enumerate() {
            items.push(
                Item::new(
                    key,
                    Rect::new(
                        tokens::SPACE_6 + i as f32 * pitch,
                        hero_y + tokens::TILE_WIDTH,
                        tokens::SPACE_12,
                        tokens::SPACE_12,
                    ),
                )
                .in_group("players"),
            )
        }
    }
    let record_y = hero_y + tokens::SPACE_10 + tokens::PLAY_STATUS_HEIGHT + tokens::SPACE_12;
    for (i, key) in record_keys(app, game).into_iter().enumerate() {
        let rect = Rect::new(
            tokens::SPACE_6,
            record_y + i as f32 * tokens::ROW_HEIGHT,
            tokens::SHELF_HERO_WIDTH,
            tokens::ROW_HEIGHT,
        );
        items.push(Item::new(key, rect).in_group("record"));
    }
}

pub(super) fn record_keys(app: &App, game: &Game) -> Vec<String> {
    if app
        .game
        .records
        .get(&game.key())
        .and_then(|v| v.record.as_ref())
        .is_none()
    {
        return Vec::new();
    }
    let mut keys = vec!["record:status".to_owned(), "record:rating".to_owned()];
    if game.host_id == "local" && game.running() {
        keys.push("record:screenshot".into());
    }
    keys
}

pub(super) fn panel_keys(app: &App, panel: &Panel) -> Vec<String> {
    let mut keys = Vec::new();
    if panel.tab == Tab::Compatibility
        && app
            .game
            .trial
            .as_ref()
            .is_some_and(|t| t.game == panel.game && t.launched)
    {
        keys.push("panel:keep-runtime".into())
    }
    match panel.tab {
        Tab::Display | Tab::Compatibility | Tab::Advanced => keys.extend(
            panel
                .rows()
                .into_iter()
                .filter(|r| panel.page["standard"][&r.key]["level"] != "fixed")
                .map(|r| format!("panel:row:{}", r.key)),
        ),
        Tab::Maintenance => {
            if let Some(game) = current(app) {
                // Uninstall is no button while it runs: the row only says so.
                let runs = app.game.uninstalling.contains(&game.key());
                let rows = maintenance_rows(app, game).into_iter();
                let rows = rows.filter(|r| !(runs && r.id == "uninstall"));
                keys.extend(rows.map(|r| format!("panel:act:{}", r.id)));
                if !game.running() && !panel.native {
                    keys.extend(maintenance::reset_key(panel).map(str::to_owned))
                }
            }
        }
        Tab::Mods | Tab::Source => {}
        Tab::Saves => {
            keys.push("panel:progress".into());
            if panel.progress["moving"] != true {
                keys.extend(
                    panel
                        .backups
                        .iter()
                        .filter_map(|b| Some(format!("panel:backup:{}", b["id"].as_str()?))),
                )
            }
            keys.extend(native_saves::keys(&panel.native_saves));
        }
        Tab::About => {
            if let Some(game) = current(app) {
                if game.host_id == "local" {
                    keys.extend(about::modes(game).iter().map(|mode| mode.key().to_owned()))
                } else {
                    keys.push("panel:shortcut".into())
                }
            }
        }
    }
    keys.extend(
        panel
            .sections(panel.tab)
            .flat_map(|s| s["items"].as_array().into_iter().flatten())
            .flat_map(|item| {
                if item["kind"] == "toggle_list" {
                    mods::entries(item).map(|r| r.0).collect()
                } else if panel::enabled(panel, item) {
                    vec![format!(
                        "panel:source:{}",
                        item["id"].as_str().unwrap_or_default()
                    )]
                } else {
                    vec![]
                }
            }),
    );
    keys
}

pub(super) fn maintenance_rows(app: &App, game: &Game) -> Vec<game_panel::ActionRow> {
    let hidden = title_of(app, &game.key()).is_some_and(|t| app.library.marked(&t, Mark::Hidden));
    let removable = game.host_id == "local" && game.source.eq_ignore_ascii_case("local");
    let mut actions = game_panel::maintenance(app.game.caps(game), hidden, removable);
    if copy::available(app, game) {
        actions.insert(
            actions.len() - 1,
            game_panel::ActionRow {
                id: "import",
                label: copy::label(),
            },
        );
    }
    if let Some(at) = actions.iter().position(|a| a.id == "remove-local") {
        let label = tr("Run installer or patch");
        actions.insert(at, game_panel::ActionRow { id: "patch", label });
    }
    // A recomp goes with its add-on; another copy of the same game does not.
    if crate::views::next::extension_of(app, game).is_some() {
        if bring_saves::available(app, game) {
            let label = tr("Bring saves");
            let row = game_panel::ActionRow {
                id: "bring-saves",
                label,
            };
            actions.insert(actions.len() - 1, row);
        }
        let label = tr("Remove add-on");
        let row = game_panel::ActionRow {
            id: "remove-extension",
            label,
        };
        actions.insert(actions.len() - 1, row);
    }
    actions
}
