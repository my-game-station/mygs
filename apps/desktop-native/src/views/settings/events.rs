//! Settings events and bridge replies.
use super::*;
use crate::i18n::tr;
pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::FieldStep(key, delta) => {
            app.focus.focus(key);
            editor::adjust(app, delta).unwrap_or_else(Task::none)
        }
        Msg::Edit(a) => editor::update(app, a),
        Msg::StoreOrder(delta) => {
            use crate::state::settings_pages::editor::{Action, CONTROL};
            app.focus
                .focused
                .as_deref()
                .and_then(|key| key.strip_prefix(CONTROL))
                .and_then(|key| key.strip_prefix("option:"))
                .and_then(|i| i.parse().ok())
                .map_or_else(Task::none, |i| {
                    editor::update(app, Action::StepOption(i, delta))
                })
        }
        Msg::SectionReady(token) => run(app.settings_page.pages.writes.ready(token)),
        Msg::Reply(Then::Page(crate::state::settings_pages::Then::Section(key)), result) => {
            editor::edited(app, key, result)
        }
        Msg::Picked(extension, key, i, result) => {
            if !app
                .settings_page
                .pages
                .editor
                .as_ref()
                .is_some_and(|e| e.key == key)
                || app.settings_page.pages.detail.as_ref().map(|d| &d.id) != extension.as_ref()
            {
                return Task::none();
            }
            let task = match result {
                Ok(v) => v["path"].as_str().map_or_else(Task::none, |path| {
                    editor::update(
                        app,
                        crate::state::settings_pages::editor::Action::Enter(i, path.into()),
                    )
                }),
                Err(_) => {
                    app.settings_page.extension_error = Some(tr("Could not choose a path").into());
                    Task::none()
                }
            };
            if app
                .settings_page
                .pages
                .editor
                .as_ref()
                .is_some_and(|e| e.kind() == "path")
            {
                editor::close(app);
            }
            task
        }
        Msg::Source(g) => sources::update(app, g),
        Msg::RefreshPage => {
            if app.settings_page.category == Some("Game information") {
                return run(vec![Request {
                    op: "metadata.status",
                    payload: json!({"hostId":"local"}),
                    then: Then::Page(crate::state::settings_pages::Then::Loaded(
                        "Game information",
                    )),
                }]);
            }
            Task::batch([
                run(vec![crate::state::settings_pages::compat::jobs()]),
                store_panel::reload(app),
            ])
        }
        Msg::StorePage(id, result) => {
            app.settings_page.store_busy = false;
            if result.is_err() {
                return store_panel::reload(app);
            }
            accounts::update(
                app,
                accounts::Msg::Reply(crate::state::stores::Then::Page(id), result),
            )
        }
        Msg::Poll => run(app.settings_page.changes.poll().into_iter().collect()),
        Msg::Due(id) => {
            let page = &mut app.settings_page;
            let due = page.delayed.due(id);
            let due = due.and_then(|r| page.send(r, &app.settings));
            run(due.into_iter().collect())
        }
        Msg::Reply(Then::Stream(epoch, read), result) => {
            let page = &mut app.settings_page;
            run(page.streams.receive(epoch, read, result, &mut page.errors))
        }
        Msg::Reply(
            then @ (Then::Served(..) | Then::Set(..) | Then::Autostart | Then::Changes),
            result,
        ) => {
            let (cause, next) = app.settings_page.answer(then, result, &mut app.settings);
            if let Some(cause) = cause {
                mygs_library::log::line("native", &format!("settings page: {cause}"));
            }
            // A device value the host handed back is kept: the app follows it.
            if next.iter().any(|r| matches!(r.then, Then::Saved(_))) {
                let reply = json!({ "settings": app.settings.clone() });
                app.apply_settings(&reply);
            }
            run(next)
        }
        Msg::Dialog(epoch, op, r) => dialogs::reply(app, epoch, op, r),
        Msg::Reply(Then::Page(then), result) => {
            let releases = matches!(then, crate::state::settings_pages::Then::Detail(_, true));
            // DownloadsStorage keys Download to by the completed folder
            // pick, including cancellation. Its old control is detached.
            if matches!(&then,crate::state::settings_pages::Then::PickFolder(k) if k=="loc:choose")
                && app.focus.focused.as_deref() == Some("settings:page:loc:to")
            {
                app.focus.focused = None;
            }
            let focus = runtime::job_focus(app);
            let runners = app.settings_page.pages.runners.clone();
            let (cause, mut next) = app.settings_page.pages.reply(then, result);
            // The served Proton choices follow what is installed.
            if app.settings_page.category == Some("Compatibility")
                && runners.is_some()
                && runners != app.settings_page.pages.runners
            {
                next.push(app.settings_page.read("compatibility", &app.settings));
            }
            runtime::restore(app, focus);
            dialogs::close_gone_copy(app);
            if releases {
                versions::on_releases(app);
            }
            if let Some(cause) = cause {
                mygs_library::log::line("native", &format!("settings page: {cause}"));
            }
            run(next)
        }
        Msg::Reply(then, result) => {
            if let Some(cause) = app.settings_page.reply(then, result) {
                // The row shows a fixed word; the cause goes to the log (ENGINEERING.md).
                mygs_library::log::line("native", &format!("settings: {cause}"));
            }
            Task::none()
        }
        Msg::Press(key) => {
            app.settings_page.about_focus_visible = false;
            app.focus.focus(key.clone());
            confirm(app, &key).unwrap_or_else(Task::none)
        }
        Msg::Step(key, delta) => {
            app.focus.focus(row_key(&key));
            match app
                .settings_page
                .find(&key, &app.settings)
                .and_then(|r| r.stepped(delta))
            {
                Some(value) => change(app, &key, value),
                None => Task::none(),
            }
        }
        Msg::Slider(key, next) => {
            if app.settings_page.expanded.as_ref() == Some(&key)
                && app
                    .settings_page
                    .find(&key, &app.settings)
                    .is_some_and(|r| r.kind == Kind::Stepper && r.editable() && r.value != next)
            {
                return change(app, &key, json!(next));
            }
            Task::none()
        }
        Msg::ScrollFrame(now) => scroll_frame(app, now),
        Msg::PaneScroll(y) => {
            app.settings_page.glide = None;
            app.settings_page.pane_scroll = y;
            Task::none()
        }
        Msg::RailScroll(y) => {
            app.settings_page.rail_scroll = y;
            Task::none()
        }
        Msg::HomeScroll(y) => {
            app.settings_page.glide = None;
            app.settings_page.home_scroll = y;
            Task::none()
        }
        Msg::Query(query) => {
            let reads = if query.trim().is_empty() {
                vec![]
            } else {
                app.settings_page.read_all(&app.settings)
            };
            app.settings_page.query = query;
            run(reads)
        }
        Msg::FinishSecret(key) => {
            app.typing = None;
            app.focus.focus(key);
            operation::focus("settings:inactive")
        }
        Msg::Draft(key, value) => {
            if app.typing.as_ref().is_some_and(|t| t.key == row_key(&key)) {
                app.typing = None;
            }
            update(app, Msg::OskDraft(key, value))
        }
        Msg::OskDraft(key, mut value) => {
            if let Some(row) = app.settings_page.find(&key, &app.settings) {
                if row.kind == Kind::Port {
                    value.retain(|ch| ch.is_ascii_digit());
                }
                if row.kind == Kind::Text
                    && row.editable()
                    && let Some(request) =
                        app.settings_page.change(&key, json!(value), &app.settings)
                {
                    app.settings_page.drafts.remove(&key);
                    return write(app, request, true);
                }
            }
            app.settings_page.drafts.insert(key, value);
            Task::none()
        }
        Msg::Submit(key) => match app.settings_page.submit(&key, &app.settings) {
            Some(request) => write(app, request, false),
            None => Task::none(),
        },
        Msg::Secret(key, value) => {
            app.settings_page.connect_error = None;
            app.settings_page.pages.secrets.0.insert(key, value);
            Task::none()
        }
        Msg::SubmitSecret(key) => run(app.settings_page.pages.submit(&key)),
    }
}
