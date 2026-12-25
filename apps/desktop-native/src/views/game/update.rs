use super::*;
use crate::i18n::tr;
pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::CopyReply(instance, key, result) => return copy::reply(app, instance, key, result),
        Msg::Icon(key, url) => app.game.icons.accept(key, url),
        Msg::ToolPoll => return run(app.game.poll_tool()),
        Msg::Walk => {
            if let Some(launch) = &mut app.game.launch {
                launch.walk()
            }
        }
        Msg::RosterPoll => {
            if let Some(game) = current(app).filter(|g| g.running()) {
                return run(vec![roster::read(game)]);
            }
        }
        Msg::Seated(read, ok) => {
            app.game.seating = false;
            if !ok {
                app.game.notice = Some((tr("Could not change players").into(), true))
            }
            return run(vec![read]);
        }
        Msg::Frame(now) => {
            if app.game.variants_motion.moving {
                app.game.variants_motion.frame(now);
                ui::motion::frame_log::frame(tr("Variants"), now, app.motion_input);
            }
            if app.game.sliding {
                slide::frame(app, now)
            }
            if let Some(panel) = &mut app.panel {
                return panel_actions::frame(panel, now);
            }
        }
        Msg::Scrolled(y) => {
            if let Some(panel) = &mut app.panel
                && (panel.reveal.is_none() || app.input.mode == InputMode::Mouse)
            {
                panel.reveal = None;
                panel.offset = y;
            }
            return Task::none();
        }
        Msg::Field(e) => fields::update(app, e),
        Msg::Mod(event) => return mods::update(app, event),
        Msg::Setup(event) => return setup::update(app, event),
        Msg::Installer(edit) => maintenance::edit(app, edit),
        Msg::NativeSaveEdit(i, value) => {
            if let Some(panel) = app.panel.as_mut().filter(|p| p.tab == Tab::Saves) {
                panel.native_saves.edit(i, value);
            }
        }
        Msg::NativeSavePoll => {
            if let Some(panel) = &mut app.panel {
                return run_panel(
                    panel.instance,
                    panel.native_saves.poll().into_iter().collect(),
                );
            }
        }
        Msg::CloudPoll => {
            if let Some(panel) = app.panel.as_mut().filter(|p| p.tab == Tab::Saves) {
                return run_panel(panel.instance, panel.cloud.poll().into_iter().collect());
            }
        }
        Msg::MaintenancePoll => return maintenance::action(app, "poll"),

        Msg::Reply(Then::MoveInstallation(key), result) => {
            let game = app.library.games.iter().find(|g| g.key() == key);
            return run(app.game.move_destination(&key, game, result));
        }
        Msg::Reply(Then::SavesPicked(key), result) => {
            return bring_saves::picked(app, &key, result);
        }
        Msg::Reply(Then::SavesChecked(key, path), result) => {
            return bring_saves::checked(app, &key, path, result);
        }
        Msg::Reply(Then::Source(key), result) => {
            if app.route.selected.as_ref() != Some(&key) {
                return Task::none();
            }
            match result {
                Ok(v) if v["ok"] != false => {
                    let page = v.get("page").unwrap_or(&v);
                    if page["sections"].is_array() {
                        app.game.source = page.clone();
                        app.game.page_error = None;
                        return icons::load(app);
                    }
                }
                _ => app.game.page_error = Some(tr("Could not load game page").into()),
            }
        }

        Msg::Reply(then, result) => {
            if let Then::Check(id) = &then
                && current(app).is_none_or(|g| g.id != *id || g.host_id != "local")
            {
                return Task::none();
            }

            if let Err(error) = &result {
                let code = error["code"]
                    .as_str()
                    .filter(|s| {
                        s.len() <= 80
                            && s.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                    })
                    .unwrap_or("unclassified");
                mygs_library::log::line("native", &format!("game request failed: {code}"));
            }

            let old_choice = app.game.launch.as_ref().and_then(|l| l.choice.clone());
            let summary_of = match &then {
                Then::Record(key) | Then::Changed(key) => Some(key.clone()),
                _ => None,
            };
            if let (Then::Recent(list), Ok(_)) = (&then, &result) {
                app.library.recent.set(list.clone());
            }
            let before = app.game.launch.as_ref().map(|l| l.stage);
            let status = if matches!(then, Then::HostStatus) {
                result.as_ref().ok().cloned()
            } else {
                None
            };
            if let Some(v) = &status {
                app.library.apply_host_status(v)
            }
            let size = matches!(then, Then::EpicUpdateSize(_));
            let policy = matches!(then, Then::Policy(_));
            let suggested = matches!(then, Then::Suggestion(_));
            let installing = matches!(then, Then::InstallTool(_));
            // The reply is for the game it names, whichever page is open now.
            let chosen = match &then {
                Then::InputSet(id) if result.as_ref().is_ok_and(crate::state::game_page::kept) => {
                    Some(format!("local:{id}"))
                }
                _ => None,
            };
            if let Some(key) = &chosen
                && let Some(game) = app.library.games.iter().find(|g| g.key() == *key)
                && let Some(job) = download::listed(app, game)
                    .filter(|j| jobs::is_setup(j) && j.finished())
                    .map(|j| j.id.clone())
            {
                app.game.settled_jobs.insert(job);
            }
            let asked = matches!(then, Then::SetupAsked(_));
            let next = app.game.reply(then, result);
            if let Some(strip) = &app.game.launch
                && app.route.selected.as_ref() == Some(&strip.game)
                && !size
                && strip.choice != old_choice
                && app.panel.is_none()
                && app.route.modal.is_empty()
            {
                // During the saved fallback the pressed choice disappears and
                // Play is disabled. A pointer launch has no live focus target.
                if policy
                    && app.input.mode == InputMode::Mouse
                    && strip.choice.is_none()
                    && app.game.busy
                {
                    app.focus.focused = None
                } else {
                    focus_first(app)
                }
            }
            if app.route.modal == recovery::RUNTIME && app.game.recovery.suggestion.is_some() {
                if installing && app.game.recovery.job.is_some() {
                    app.focus.focus("runtime:details")
                } else if suggested && app.focus.focused.as_deref() == Some("runtime:find") {
                    app.focus.focus("runtime:download")
                }
            }

            let (writes, next): (Vec<_>, Vec<_>) =
                next.into_iter().partition(|r| r.op == "settings.save");
            let saves = Task::batch(writes.into_iter().map(|r| {
                Task::perform(app.settings_page.saves.desktop(r.payload), move |result| {
                    Message::Game(Msg::Reply(r.then.clone(), result))
                })
            }));
            let mut tasks = vec![saves, run(next), sync(app)];
            if let Some(key) = summary_of
                && let Some(record) = app.game.records.get(&key).and_then(|v| v.record.clone())
            {
                // The Library's sort and filter follow the record at once.
                for game in app.library.games.iter_mut().filter(|g| g.key() == key) {
                    for (field, value) in play_record::summary(&record) {
                        game.raw[field] = value;
                    }
                }
            }
            if asked {
                tasks.push(crate::views::downloads::read(app));
            }
            if chosen.is_some() || asked {
                // The host reloaded before it answered: the game's new state is ready to read.
                tasks.push(crate::views::library::read_hosts(app, false));
            }
            tasks.push(shown_playing(app, before));
            return Task::batch(tasks);
        }
        Msg::PanelReply(instance, then, result) => {
            if app.panel.as_ref().is_some_and(|p| p.instance == instance) {
                return update(app, Msg::Panel(then, result));
            }
            // Its panel is gone, so a setting that was not saved is told in a notice.
            if let PanelThen::Set(key) = then
                && !result.as_ref().is_ok_and(|v| v["ok"] != false)
            {
                let code = match &result {
                    Ok(e) | Err(e) => e["code"].as_str().unwrap_or("unclassified"),
                };
                mygs_library::log::line("native", &format!("{key} not saved: {code}"));
                app.notify(
                    crate::state::settings::save_failed(),
                    crate::state::banners::Severity::Warning,
                    None,
                );
            }
        }
        Msg::Panel(then, result) => {
            let receiver = app.settings["receiver"].clone();
            if let Some(panel) = &mut app.panel {
                let restoring = panel
                    .restoring
                    .as_ref()
                    .and_then(|b| b["id"].as_str())
                    .map(str::to_owned);
                let resolved = then == PanelThen::Values
                    && result.as_ref().is_ok_and(|v| v["values"].is_object());
                let reviewing = panel.maintenance.review.is_some();
                let saves_ready = panel.native_saves.ready();
                let saves_run = panel.native_saves.runs();
                let saves_done = panel.native_saves.job["state"] == "completed";
                let editing = panel.editor.is_some();
                let source = matches!(
                    then,
                    PanelThen::Page
                        | PanelThen::SourceWrite(_)
                        | PanelThen::SourceReload(_)
                        | PanelThen::SourceAction { .. }
                );
                let mut queued = false;
                if let PanelThen::SourceAction { item, label, job } = &then
                    && let Ok(v) = &result
                    && v["ok"] != false
                {
                    if panel.field.as_ref().is_some_and(|f| f.id == *item) {
                        app.focus.focus(format!("panel:source:{item}"))
                    }
                    app.game.notice =
                        Some((game_panel::source::action_message(label, *job, v), false));
                    queued = *job;
                }
                // The safe answer of a dangerous question that a refusal leaves open.
                let safe = match &then {
                    PanelThen::Restore => Some("panel:cancel"),
                    PanelThen::SourceAction { item, .. }
                        if panel.field.as_ref().is_some_and(|f| f.id == *item)
                            && panel
                                .source_field(item)
                                .is_some_and(|(_, i)| i["danger"] == true) =>
                    {
                        Some("panel:field:cancel")
                    }
                    _ => None,
                };
                let next = panel.reply(then, result, &receiver);
                let saves = &panel.native_saves;
                let prefix = game_panel::native_saves::PREFIX;
                let focused = app.focus.focused.as_deref();
                let on_saves = focused.is_some_and(|key| key.starts_with(prefix));
                if panel.tab == Tab::Saves
                    && (saves.ready() != saves_ready || on_saves && saves.runs() != saves_run)
                {
                    let to = if saves.runs() { "cancel" } else { "open" };
                    app.focus.focus(format!("{prefix}{to}"));
                }
                let refresh_saves = !saves_done && panel.native_saves.job["state"] == "completed";
                if source && !panel.page.is_null() {
                    app.game.source = panel.page.clone()
                }
                if !reviewing && panel.maintenance.review.is_some() {
                    app.focus.focus("panel:env:confirm")
                }
                if editing && panel.editor.is_none() {
                    app.focus.focus(controller::KEY)
                }

                if resolved {
                    let mut play = app.settings["gameOverrides"][&panel.game_id]["play"].clone();
                    if !play.is_object() {
                        play = json!({})
                    }
                    panel.apply_play(&mut play);
                    app.settings["gameOverrides"][&panel.game_id]["play"] = play;
                }
                if panel.initial
                    && panel.tab == Tab::Display
                    && !panel.page.is_null()
                    && let Some(row) = panel
                        .rows()
                        .into_iter()
                        .find(|r| panel.page["standard"][&r.key]["level"] != "fixed")
                {
                    panel.initial = false;
                    app.focus.focus(format!("panel:row:{}", row.key))
                }
                if let Some(id) = restoring
                    && panel.restoring.is_none()
                {
                    app.focus.focus(format!("panel:backup:{id}"))
                } else if let Some(safe) = safe
                    && app.route.modal.is_empty()
                    && (panel.restoring.is_some() || panel.field.is_some())
                {
                    app.focus.focus(safe)
                }
                let mut task = run_panel(panel.instance, next);
                if source {
                    task = Task::batch([task, icons::load(app)])
                }
                if refresh_saves {
                    task = Task::batch([task, crate::views::library::read_hosts(app, false)]);
                }
                if queued {
                    return Task::batch([task, crate::views::downloads::read(app)]);
                }
                return task;
            }
        }
        Msg::Press(key) => {
            app.input.switch(InputMode::Mouse, &mut app.focus);
            app.focus.focus(key.clone());
            return press(app, &key);
        }
        Msg::Edit(key, action) => {
            if let Some(p) = &mut app.panel
                && let Some(editor) = p.editors.get_mut(&key)
            {
                let edit = action.is_edit();
                editor.perform(action);
                if edit {
                    return save_lines(p, key);
                }
            }
        }
        Msg::Typed(key, text) => {
            if let Some(p) = &mut app.panel
                && let Some(editor) = p.editors.get_mut(&key)
            {
                *editor = ui::field::typed(&text);
                return save_lines(p, key);
            }
        }
        Msg::SaveLines(game, key, version) => {
            if let Some(p) = &mut app.panel
                && p.instance == game
                && p.dirty.get(&key) == Some(&version)
            {
                match p.typed(&key) {
                    Err(problem) => p.error = Some(problem.into()),
                    Ok(call) => {
                        p.dirty.remove(&key);
                        p.sent(call.as_ref());
                        return send_typed(&app.settings_page.saves, p.instance, call);
                    }
                }
            }
        }
        Msg::Adjust(key, by) => return panel_step(app, &key, by),
        Msg::Poll => {
            if let Some(request) = app.game.poll() {
                return run(vec![request]);
            }
        }
        Msg::ShownPlaying(key) => {
            app.game.shown_playing(&key);
        }
    }
    Task::none()
}

/// Typed lines are saved after a short pause.
fn save_lines(p: &mut Panel, key: String) -> Task<Message> {
    let version = p.dirty.entry(key.clone()).or_default();
    *version += 1;
    let msg = Msg::SaveLines(p.instance, key, *version);
    Task::perform(
        async { tokio::time::sleep(Duration::from_millis(350)).await },
        move |_| Message::Game(msg.clone()),
    )
}

/// The strip reached Playing: it shows a moment, then returns into the button.
fn shown_playing(app: &App, before: Option<&'static str>) -> Task<Message> {
    match &app.game.launch {
        Some(l) if l.stage == "playing" && before != Some("playing") => {
            let key = l.game.clone();
            Task::perform(
                async { tokio::time::sleep(PLAYING_SHOWN).await },
                move |_| Message::Game(Msg::ShownPlaying(key.clone())),
            )
        }
        _ => Task::none(),
    }
}
