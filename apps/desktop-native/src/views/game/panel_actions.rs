use super::*;
/// Y or More: the game panel slides over the page, on its first tab.
pub fn open_panel(app: &mut App) -> Task<Message> {
    if app.game.variants_open && app.game.ask.is_none() {
        return variants::menu(app);
    }
    if app.panel.is_some() || app.game.picker.is_some() || app.game.variants_open {
        return Task::none();
    }
    let Some(game) = current(app).cloned() else {
        return Task::none();
    };
    let (mut panel, requests) = Panel::open(&game, &app.settings["receiver"]);
    panel.return_focus = app.focus.focused.clone();
    app.focus.focus(panel.tab.key());
    let instance = panel.instance;
    app.panel = Some(panel);
    app.game.leaving_panel = None;
    slide::start(app, true);
    run_panel(instance, requests)
}

pub(super) fn panel_press(app: &mut App, game: &Game, rest: &str) -> Task<Message> {
    if let Some(p) = &mut app.panel {
        if let Some(backup) = &p.restoring {
            if p.busy {
                return Task::none();
            }
            if rest == "restore" {
                p.busy = true;
                return run_panel(
                    p.instance,
                    vec![(
                        PanelThen::Restore,
                        "progress.backups.restore",
                        json!({"gameId":p.game_id,"backupId":backup["id"]}),
                    )],
                );
            }
            if rest == "cancel" {
                close_layer(app);
            }
            return Task::none();
        }
        if let Some(id) = rest.strip_prefix("backup:") {
            if p.progress["moving"] != true
                && let Some(b) = p.backups.iter().find(|b| b["id"] == id)
            {
                p.restoring = Some(b.clone());
                p.error = None;
                app.focus.focus("panel:cancel");
            }
            return Task::none();
        }
    }
    if rest == "shortcut" && game.host_id != "local" {
        return run(vec![Request {
            op: "shortcut.create",
            then: Then::Shortcut,
            payload: json!({"hostId":game.host_id,"gameId":game.id,"title":game.title,"source":game.source}),
        }]);
    }
    if rest == "close" {
        close_layer(app);
        return Task::none();
    }
    if let Some(tab) = rest.strip_prefix("tab:") {
        if let Some(panel) = &mut app.panel
            && let Some(tab) = panel
                .tabs()
                .into_iter()
                .find(|t| t.label().to_lowercase() == tab)
        {
            panel.offset = 0.;
            panel.reveal = None;
            panel.tab = tab;
            panel.initial = false;
            return scroll(0.);
        }
        return Task::none();
    }
    if let Some(key) = rest.strip_prefix("row:") {
        return panel_step(app, key, 1);
    }
    if let Some(key) = rest.strip_prefix("reset:")
        && !game_panel::live::panel_locked(game, key)
        && let Some(panel) = &app.panel
    {
        let request = panel.reset(key);
        // The arrow goes; its row stays.
        app.focus.focus(format!("panel:row:{key}"));
        return save(app, request);
    }
    if let Some(id) = rest.strip_prefix("act:") {
        return match id {
            "hide" | "show" => mark(app, game, Mark::Hidden),
            // Both ask first, over the panel (`manageInstallation`, `askRemoveLocal`).
            "uninstall" if app.game.uninstalling.contains(&game.key()) => Task::none(),
            "uninstall" => {
                let dialog = Dialog::Uninstall {
                    game: game.key(),
                    title: game.title.clone(),
                    size: game.raw["install_size"].as_f64(),
                };
                dialogs_view::open(app, dialog);
                Task::none()
            }
            "bring-saves" => bring_saves::pick(app, game),
            "remove-extension" => {
                let id = crate::views::next::extension_of(app, game).map(str::to_owned);
                id.map_or_else(Task::none, |id| {
                    crate::views::settings::ext_sources::open_removal(app, &id)
                })
            }
            "remove-local" => {
                let dialog = Dialog::RemoveLocal {
                    game: game.key(),
                    id: game.id.clone(),
                    name: game.title.clone(),
                };
                dialogs_view::open(app, dialog);
                Task::none()
            }
            "move" => run(app.game.pick_move_destination(game)),
            kind => run(app.game.maintain(game, kind)),
        };
    }
    Task::none()
}

pub(super) fn panel_step(app: &mut App, key: &str, by: i32) -> Task<Message> {
    if current(app).is_some_and(|game| game_panel::live::panel_locked(game, key)) {
        return Task::none();
    }
    let Some(panel) = &mut app.panel else {
        return Task::none();
    };
    let request = if let Some(id) = key.strip_prefix("source:") {
        panel.source_request(id, by)
    } else {
        panel.step(key, by)
    };
    save(app, request)
}

/// Sends a change of the panel, whose row counts as being saved until its value is read back.
pub(super) fn save(app: &mut App, request: Option<game_panel::fields::Call>) -> Task<Message> {
    let Some(panel) = &mut app.panel else {
        return Task::none();
    };
    panel.sent(request.as_ref());
    run_panel(panel.instance, request.into_iter().collect())
}

fn scroll(y: f32) -> Task<Message> {
    iced::widget::operation::scroll_to("game:panel", scrollable::AbsoluteOffset { x: 0., y })
}
pub(super) fn move_row(app: &mut App, d: Direction) -> Option<Task<Message>> {
    let reduced = app.reduced_motion();
    let panel = app.panel.as_mut()?;
    if !matches!(d, Direction::Up | Direction::Down)
        || panel.editor.is_some()
        || panel.restoring.is_some()
        || app.game.picker.is_some()
    {
        return None;
    }
    let key = app.focus.focused.as_deref()?.strip_prefix("panel:row:")?;
    let rows = panel.rows();
    let at = rows.iter().position(|r| r.key == key)?;
    let next = if d == Direction::Up {
        at.saturating_sub(1)
    } else {
        (at + 1).min(rows.len() - 1)
    };
    let mut y = tokens::SPACE_2;
    let mut last = "";
    for (i, item) in rows.iter().enumerate() {
        let section = panel::section_for(
            &item.key,
            panel.definitions.get(&item.key).unwrap_or(&Value::Null),
        );
        if section != last {
            if i > 0 {
                y += tokens::SPACE_4
            }
            y += tokens::SECTION_HEIGHT + tokens::SPACE_3;
            last = section
        }
        let h = tokens::ROW_HEIGHT
            + if panel.editors.contains_key(&item.key) {
                tokens::ROW_HEIGHT + tokens::SPACE_5 + tokens::LINE + tokens::SPACE_3
            } else {
                0.
            };
        if i == next {
            panel.initial = false;
            app.focus.focus(format!("panel:row:{}", item.key));
            let height = (app.window_size.height
                - tokens::WINDOW_CHROME_HEIGHT
                - tokens::SPACE_6
                - 2. * tokens::LINE
                - tokens::SPACE_12
                - tokens::SPACE_5)
                .max(h);
            let target = ui::scroll::nearest(
                panel.offset,
                height,
                y - tokens::SPACE_2,
                y + h + tokens::SPACE_2,
            );
            return Some(reveal(panel, target, reduced, iced::time::Instant::now()));
        }
        y += h + tokens::SPACE_2;
    }
    None
}

/// The panel, while no list, editor or question over it has the buttons.
fn free(app: &App) -> Option<&Panel> {
    let covered = |p: &Panel| {
        p.copy.is_some()
            || maintenance::active(p)
            || !app.route.modal.is_empty()
            || app.game.picker.is_some()
            || p.editor.is_some()
            || p.restoring.is_some()
            || native_saves::cancel_on_close(app)
            || p.field.is_some()
    };
    app.panel.as_ref().filter(|p| !covered(p))
}

/// The press of the Reset arrow of the focused row. X does it, and the footer says so, only
/// while there is one.
pub fn reset_key(app: &App) -> Option<String> {
    let panel = free(app).filter(|_| app.palette.is_none() && app.typing.is_none())?;
    let key = app.focus.focused.as_deref()?.strip_prefix("panel:row:")?;
    let locked = game_panel::live::panel_locked(current(app)?, key);
    (!locked && panel.can_reset(key)).then(|| format!("panel:reset:{key}"))
}

/// Shoulder buttons enter the next pane. Moving along the rail keeps focus there. X resets.
pub fn navigate_panel(app: &mut App, action: &str) -> Option<Task<Message>> {
    if action == "filters" {
        let key = reset_key(app)?;
        return Some(press(app, &key));
    }
    let p = free(app)?;
    let rail = app
        .focus
        .focused
        .as_deref()
        .is_some_and(|k| k.starts_with("panel:tab:"));
    let delta = match action {
        "next-section" | "next-settings" => 1,
        "previous-section" | "previous-settings" => -1,
        "up" if rail => -1,
        "down" if rail => 1,
        _ => return None,
    };
    let tabs = p.tabs();
    let index = tabs.iter().position(|v| *v == p.tab)?;
    let at = (index as isize + delta).rem_euclid(tabs.len() as isize) as usize;
    let next = tabs[at];
    let p = app.panel.as_mut()?;
    p.tab = next;
    p.initial = false;
    p.offset = 0.;
    p.reveal = None;
    let first = if matches!(action, "up" | "down") {
        None
    } else {
        panel_keys(app, app.panel.as_ref()?).into_iter().next()
    };
    app.focus.focus(first.unwrap_or_else(|| next.key()));
    Some(scroll(0.))
}

pub(super) fn reveal(
    panel: &mut Panel,
    y: f32,
    reduced: bool,
    now: iced::time::Instant,
) -> Task<Message> {
    panel.reveal = None;
    if reduced || (panel.offset - y).abs() < tokens::LINE {
        panel.offset = y;
        return scroll(y);
    }
    let point = |y| scrollable::AbsoluteOffset { x: 0., y };
    panel.reveal = Some(ui::scroll::Scroll::new(now, point(panel.offset), point(y)));
    Task::none()
}

pub(super) fn frame(panel: &mut Panel, now: iced::time::Instant) -> Task<Message> {
    let Some(motion) = &panel.reveal else {
        return Task::none();
    };
    let (position, done) = motion.sample(now);
    panel.offset = position.y;
    if done {
        panel.reveal = None;
    }
    scroll(position.y)
}
