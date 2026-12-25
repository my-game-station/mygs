//! Settings-owned modal controls share the app's modal focus and Back route.
use super::*;
use crate::i18n::{later, tr, tr_with};
use crate::state::banners::Severity;
use crate::state::dialogs::{Choice, answers};
use crate::ui::dialog::Hold;
use crate::views::window::{Part, Sheet};
pub(super) const REMOVE_EXT: &str = "settings:page:ext:rm:";
pub(super) const DISMISS: &str = "settings:dialog:close";
const REMOVE_LOCATION: &str = "settings:page:loc:rm:";
const DELETE_COPY: &str = "settings:page:copy:rm:";
const CLEAR_KEYS: &str = "settings:page:src:clear:";
const DOWNLOAD_TO: &str = "settings:page:loc:to";
pub(super) const MODAL: &str = "settings-dialog";
pub(super) const CANCEL: &str = "settings:dialog:cancel";
pub(super) const OK: &str = "settings:dialog:ok";
const KEEP: &str = "settings:dialog:keep";
/// Removes an extension with its data, which is asked once more.
const WITH_DATA: &str = "settings:dialog:data";
pub(super) const OPTION: &str = "settings:option:";
pub(super) const FIRST: &str = "settings:dialog:first";

fn release_question(app: &App, key: &str) -> Option<(String, &'static str)> {
    let id = key.strip_prefix(pages::PAGE)?;
    if id != "ext:rollback" {
        return None;
    }
    let pages = &app.settings_page.pages;
    let blocks = pages.visible_blocks("Extensions");
    let mut lines = blocks.iter().flat_map(|b| &b.lines);
    lines
        .any(|l| l.key == id && l.enabled)
        .then(|| (tr("Roll back this add-on?").into(), tr("Go back")))
}
pub(super) fn text_field(app: &App, key: &str) -> Option<crate::osk::Field> {
    source(app)?;
    let connect = key.starts_with(connect::FIELD);
    if !connect && key != FIRST {
        return None;
    }
    let field = key.to_owned();
    let secure = connect;
    let submit = if connect {
        Message::Settings(Msg::FinishSecret(key.into()))
    } else {
        press(OK)
    };
    Some(crate::osk::Field {
        value: app
            .settings_page
            .pages
            .secrets
            .0
            .get(key)
            .cloned()
            .unwrap_or_default(),
        secure,
        lines: false,
        input: Box::new(move |v| Message::Settings(Msg::Secret(field.clone(), v))),
        submit: Some(submit),
    })
}
fn source(app: &App) -> Option<&str> {
    (app.route.modal == MODAL).then_some(())?;
    app.route.focus_before.as_deref()
}
pub(super) fn choice(app: &App) -> Option<Row> {
    let k = source(app)?.strip_prefix(ROW)?;
    app.settings_page
        .find(k, &app.settings)
        .filter(|r| r.kind == Kind::Choice)
}
pub(super) fn open(app: &mut App, key: &str, focus: &str) {
    app.route.open_modal(MODAL, Some(key.to_owned()));
    focus_first(app, focus);
    app.input.hovered = None;
    app.settings_page.dialog_error = None;
    app.settings_page.inspected = None;
    app.settings_page.recomp = None;
    app.settings_page.confirm_extension_data = false;
    app.settings_page.allow_code = false;
    app.settings_page.tag = None;
    app.settings_page.choose_channel = false;
    app.settings_page.release_list = Value::Null;
    app.settings_page.dialog_epoch += 1;
}
/// The dialog, or its next step, opens on `key`.
pub(super) fn focus_first(app: &mut App, key: &str) {
    key.clone_into(&mut app.settings_page.dialog_first);
    app.focus.focus(key);
}
/// Its action failed: the focus goes from the action back to where the dialog opened, if that is
/// still there. It stays on anything else the person has moved to.
pub(super) fn failed(app: &mut App) {
    if !matches!(app.focus.focused.as_deref(), Some(OK | KEEP)) {
        return;
    }
    let first = app.settings_page.dialog_first.clone();
    let there = |sheet: Sheet| {
        sheet
            .items(app.window_size)
            .0
            .iter()
            .any(|i| i.key == first)
    };
    if sheet(app).is_some_and(there) {
        app.focus.focus(first);
    }
}
pub(super) fn close(app: &mut App) -> bool {
    if app.route.modal != MODAL {
        return false;
    }
    app.typing = None;
    app.route.modal.clear();
    app.settings_page.dialog_busy = false;
    app.settings_page.checking_host = false;
    if let Some(key) = app.route.focus_before.take() {
        app.focus.focus(key);
    }
    app.settings_page
        .pages
        .secrets
        .0
        .retain(|id, _| !id.starts_with(connect::FIELD));
    app.settings_page.connect_error = None;
    app.settings_page.recomp = None;
    app.settings_page.pages.secrets.0.remove(FIRST);
    app.settings_page.inspected = None;
    app.settings_page.allow_code = false;
    app.settings_page.tag = None;
    app.settings_page.choose_channel = false;
    app.settings_page.release_list = Value::Null;
    app.settings_page.dialog_error = None;
    app.settings_page.dialog_epoch += 1;
    ext_sources::closed(app);
    true
}
/// The copy the open question is about left the list: there is nothing to ask any more.
pub(super) fn close_gone_copy(app: &mut App) {
    let line = source(app)
        .filter(|id| id.starts_with(DELETE_COPY))
        .and_then(|id| id.strip_prefix(pages::PAGE));
    if line.is_some_and(|line| app.settings_page.pages.find("Downloads", line).is_none()) {
        close(app);
    }
}
pub(super) fn open_choice(app: &mut App, key: &str, row: &Row) {
    let at = row
        .choices
        .iter()
        .position(|(v, _)| v == &row.value)
        .unwrap_or_default();
    open(app, key, &format!("{OPTION}{at}"));
}
fn running(app: &App) -> bool {
    let status = &app.settings_page.hosting_status;
    status["local_game_running"] == true
        || status["running_game_id"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
        || status["running"] == true
}
/// The action of the question `id` loses what MyGS cannot get back by itself: Cancel is filled
/// and focused, the action is red.
fn loses(app: &App, id: &str) -> bool {
    id.starts_with(CLEAR_KEYS)
        || id.starts_with(DELETE_COPY)
        || id == "settings:row:stop-host" && running(app)
        || store_panel::question(app, id).is_some()
            && store_panel::find(app, id).is_some_and(|(_, _, i)| i["danger"] == true)
}
/// An open list has the pad to itself; so has the question about a recomp.
pub(super) fn items(app: &App) -> Option<(Vec<Item>, HashMap<String, GroupInfo>)> {
    if let Some(question) = recomp_changes::question(app) {
        let rows = recomp_changes::rows(question);
        let answers = recomp_changes::choices(app, question);
        let kind = Default::default();
        return Some(ui::dialog::layer(rows, "", &answers, kind, app.window_size));
    }
    let count = if source(app)? == DOWNLOAD_TO {
        app.settings_page.pages.paths().len() + 1
    } else {
        choice(app)?.choices.len()
    };
    let rows: Vec<_> = (0..count).map(|i| vec![format!("{OPTION}{i}")]).collect();
    Some(ui::dialog::items(&rows, app.window_size))
}
#[cfg(test)]
thread_local! {
    /// Test support: what the dialogs sent, in order.
    pub(crate) static SENT: std::cell::RefCell<Vec<(&'static str, Value)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}
pub(super) fn request(app: &mut App, op: &'static str, payload: Value) -> Task<Message> {
    if app.settings_page.dialog_busy {
        return Task::none();
    }
    app.settings_page.dialog_busy = true;
    #[cfg(test)]
    SENT.with(|sent| sent.borrow_mut().push((op, payload.clone())));
    let epoch = app.settings_page.dialog_epoch;
    Task::perform(bridge::call(op, payload), move |r| {
        Message::Settings(Msg::Dialog(epoch, op, r))
    })
}
pub(super) fn reply(app: &mut App, epoch: u64, op: &str, r: Result<Value, Value>) -> Task<Message> {
    if let Some(task) = ext_sources::reply(app, epoch, op, &r) {
        return task;
    }
    // Its dialog closed, and another may be open: only what the page shows is brought up to date.
    let late = epoch != app.settings_page.dialog_epoch;
    if late && matches!(op, "control" | "extensions.inspect") {
        return Task::none();
    }
    if !late {
        app.settings_page.dialog_busy = false;
        app.settings_page.checking_host = false;
    }
    let Some(reply) = r.as_ref().ok().filter(|r| r["ok"] != false) else {
        if !late
            && op == "extensions.install"
            && let Some(task) = versions::release_changed(app, &r)
        {
            return task;
        }
        if !late && op == "extensions.inspect" {
            versions::not_inspected(app);
        }
        if !late
            && op == "extensions.install"
            && let Some(task) = recomp_changes::refused(app, &r)
        {
            return task;
        }
        // A refusal the Store words reads the same here.
        let code = crate::state::ext_store::refusal(&r)
            .filter(|code| op.starts_with("extensions.") && crate::state::ext_store::known(code));
        let words = match code {
            Some(code) => {
                let key = crate::state::ext_store::code_key(&code);
                crate::i18n::t(app.language, &key)
            }
            None if op == "control" => crate::i18n::t(app.language, "notif.gameUnknown"),
            None => crate::i18n::t(app.language, "notif.requestFailed"),
        };
        mygs_library::log::line("native", &format!("settings {op} failed"));
        if late || app.route.modal != MODAL {
            app.notify(&words, Severity::Warning, None);
        } else {
            app.settings_page.dialog_error = Some(words.into());
            failed(app);
        }
        return Task::none();
    };
    match op {
        "metadata.test" if reply["result"]["ok"] != true => {
            let words = reply["result"]["message"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map_or_else(
                    || crate::i18n::t(app.language, "notif.sourceSilent"),
                    str::to_owned,
                );
            if late {
                app.notify(&words, Severity::Warning, None);
            } else {
                app.settings_page.connect_error = Some(words);
                failed(app);
            }
            return Task::none();
        }
        "control" => {
            app.settings_page.hosting_status = reply.clone();
            app.settings_page.offered = Some(recomp_changes::now(app));
            return Task::none();
        }
        "extensions.inspect" => {
            versions::inspected(app, reply);
            return Task::none();
        }
        _ => {}
    }
    if !late {
        close(app);
    }
    let page = match op {
        "metadata.test" => Some("Game information"),
        "compatibility.storage.remove" => Some("Compatibility"),
        "extensions.remove" | "extensions.install" | "extensions.install_release" => {
            Some("Extensions")
        }
        _ => None,
    };
    let Some(page) = page else {
        return run(vec![Request {
            op: "control",
            payload: json!({"type":"status"}),
            then: Then::Status,
        }]);
    };
    // Another page has its own errors and questions, and this one is read when it opens.
    if late && app.settings_page.category != Some(page) {
        return Task::none();
    }
    let pages = &mut app.settings_page.pages;
    // A load forgets typed keys; the ones of a newer dialog stay.
    let typed = late.then(|| pages.secrets.clone());
    let mut reads = pages.load(page);
    if page == "Compatibility" {
        reads.extend(crate::state::settings_pages::compat::advanced());
    }
    if let Some(typed) = typed {
        pages.secrets = typed;
    }
    run(reads)
}
pub(super) fn confirm(app: &mut App, key: &str) -> Option<Task<Message>> {
    if let Some(task) = recomp_changes::activate(app, key) {
        return Some(task);
    }
    if let Some(id) = source(app).map(str::to_owned) {
        if key == DISMISS {
            close(app);
            return Some(Task::none());
        }
        if matches!(key, OK | KEEP)
            && crate::focus::unread(app.settings_page.offered, recomp_changes::now(app))
        {
            // It came only now. A click has moved the focus to what it pressed.
            app.focus.focus(CANCEL);
            return Some(Task::none());
        }
        if let Some(extension) = id.strip_prefix(REMOVE_EXT) {
            let recomp = is_recomp(app, extension);
            let now = recomp_changes::now(app);
            let page = &mut app.settings_page;
            if page.dialog_busy {
                return Some(Task::none());
            }
            match key {
                CANCEL => {
                    close(app);
                }
                WITH_DATA if !recomp => {
                    // The answer that deletes can lie under this one: no double click.
                    page.confirm_extension_data = true;
                    page.offered = Some(now);
                    focus_first(app, CANCEL);
                }
                OK => {
                    let mut args = json!({"hostId":"local","id":extension});
                    if page.confirm_extension_data {
                        args["deleteData"] = json!(true);
                    }
                    return Some(request(app, "extensions.remove", args));
                }
                _ => {}
            }
            return Some(Task::none());
        }
        if let Some(task) = ext_sources::activate(app, &id, key) {
            return Some(task);
        }
        if let Some(task) = versions::activate(app, &id, key) {
            return Some(task);
        }
        if key == CANCEL {
            close(app);
            return Some(Task::none());
        }
        if (id.starts_with(REMOVE_LOCATION) || id.starts_with(DELETE_COPY)) && key == OK {
            let line = id.strip_prefix(pages::PAGE)?.to_owned();
            close(app);
            app.settings_page.pages.armed = Some(line.clone());
            return Some(run(app.settings_page.pages.press("Downloads", &line)));
        }
        if let Some(row) = runtime::removal(app, &id)
            && key == OK
        {
            close(app);
            app.settings_page.pages.armed = Some(row.key.clone());
            return Some(run(app
                .settings_page
                .pages
                .press("Compatibility", &row.key)));
        }
        if let Some(line) = id
            .strip_prefix(pages::PAGE)
            .filter(|l| l.starts_with("src:clear:"))
            && key == OK
        {
            close(app);
            app.settings_page.pages.armed = Some(line.into());
            return Some(run(app.settings_page.pages.press("Game information", line)));
        }
        if let Some(storage) = id.strip_prefix("settings:page:storage:")
            && key == OK
        {
            if app
                .settings_page
                .pages
                .compat
                .storage
                .iter()
                .any(|i| i["canRemove"] == true && i["id"] == storage)
            {
                return Some(request(
                    app,
                    "compatibility.storage.remove",
                    json!({"storageId":storage,"confirmed":true}),
                ));
            }
            return Some(Task::none());
        }
        if key == OK && release_question(app, &id).is_some() {
            let line = id.strip_prefix(pages::PAGE)?;
            close(app);
            let pages = &mut app.settings_page.pages;
            pages.armed = Some(line.into());
            return Some(run(pages.press("Extensions", line)));
        }
        if id.starts_with(store_panel::PREFIX) && key == OK {
            close(app);
            return store_panel::action(app, &id, 0, true);
        }
        if let Some(source) = app.settings_page.pages.connect_source(&id) {
            return Some(connect::activate(app, &source, key));
        }
        if key == FIRST {
            return Some(operation::focus(key.to_owned()));
        }
        if let Some(at) = key.strip_prefix(OPTION) {
            if id == DOWNLOAD_TO {
                let req = app.settings_page.pages.choose_path(at.parse().ok()?);
                close(app);
                return Some(run(req));
            }
            let row = choice(app)?;
            let value = row.choices.get(at.parse::<usize>().ok()?)?.0.clone();
            close(app);
            return Some(change(app, &row.key, value));
        }
        if !matches!(key, OK | KEEP) {
            return Some(Task::none());
        }
        let fields = &mut app.settings_page.pages.secrets.0;
        return Some(match id.as_str() {
            "settings:row:stop-host" => {
                request(app, "backend.stop", json!({"afterGame":key==KEEP}))
            }
            "settings:page:ext:add" => {
                let url = fields.get(FIRST).cloned().unwrap_or_default();
                versions::inspect(app, json!({"url": url.trim()}))
            }
            _ => Task::none(),
        });
    }
    if let Some(task) = ext_sources::start(app, key) {
        return Some(task);
    }
    if let Some(id) = key.strip_prefix(REMOVE_EXT)
        && app
            .settings_page
            .pages
            .extensions
            .as_ref()?
            .iter()
            .any(|e| e["id"] == id)
    {
        let first = if is_recomp(app, id) { OK } else { CANCEL };
        open(app, key, first);
        return Some(Task::none());
    }
    if key.starts_with(REMOVE_LOCATION)
        && app
            .settings_page
            .pages
            .find("Downloads", key.strip_prefix(pages::PAGE)?)
            .is_some_and(|l| l.enabled)
        || key
            .strip_prefix("settings:page:storage:")
            .is_some_and(|storage| {
                app.settings_page
                    .pages
                    .compat
                    .storage
                    .iter()
                    .any(|i| i["canRemove"] == true && i["id"] == storage)
            })
    {
        open(app, key, OK);
        return Some(Task::none());
    }
    if runtime::removal(app, key).is_some() {
        open(app, key, OK);
        return Some(Task::none());
    }
    if key.starts_with(CLEAR_KEYS) || key.starts_with(DELETE_COPY) {
        open(app, key, CANCEL);
        return Some(Task::none());
    }
    if let Some(source) = app.settings_page.pages.connect_source(key) {
        let first = connect::first(&source)?;
        open(app, key, &first);
        return Some(Task::none());
    }
    if release_question(app, key).is_some() {
        open(app, key, CANCEL);
        return Some(Task::none());
    }
    if store_panel::question(app, key).is_some() {
        open(app, key, if loses(app, key) { CANCEL } else { OK });
        return Some(Task::none());
    }
    if key == versions::INSTALLED {
        open(app, key, "settings:versions:channel");
        let first = sheet(app).and_then(|s| s.items(app.window_size).0.into_iter().next());
        if let Some(first) = first {
            app.focus.focus(first.key);
        }
        return Some(Task::none());
    }
    if key == DOWNLOAD_TO {
        let selected = app.settings_page.pages.find("Downloads", "loc:to")?.value;
        let i = app
            .settings_page
            .pages
            .paths()
            .iter()
            .position(|p| *p == selected)
            .unwrap_or_default();
        open(app, key, &format!("{OPTION}{i}"));
        return Some(Task::none());
    }
    match key {
        "settings:row:stop-host" => {
            if !app.library.local_available
                || app.settings_page.hosting_status["hosting_enabled"] == false
                || app.settings_page.hosting_status["stop_after_game"] == true
            {
                return Some(request(app, "backend.start", json!({})));
            }
            open(app, key, CANCEL);
            app.settings_page.checking_host = true;
            Some(request(app, "control", json!({"type":"status"})))
        }
        "settings:page:ext:add" => {
            open(app, key, FIRST);
            Some(operation::focus(FIRST))
        }
        "settings:row:sound-test" => {
            #[cfg(not(test))]
            if let Some(payload) = mygs_bridge::sound::cue_payload(
                "confirm",
                app.settings["soundVolume"].as_f64().unwrap_or(70.),
            ) && mygs_bridge::sound::play(payload).is_err()
            {
                mygs_library::log::line("native", "sound preview failed");
            }
            Some(Task::none())
        }
        _ => None,
    }
}
/// The open list of a row.
pub(crate) fn overlay(app: &App) -> Option<Element<'_, Message>> {
    let id = source(app)?;
    let page = &app.settings_page;
    if id == DOWNLOAD_TO {
        let paths = page.pages.paths();
        let row = page.pages.find("Downloads", "loc:to")?;
        let selected = paths.iter().position(|p| *p == row.value);
        let mut options = ui::choice::options(paths, selected);
        options.push(ui::choice::Choice {
            icon: Some("folder"),
            ..ui::choice::Choice::new(i18n::t(app.language, "downloads.chooseFolder"))
        });
        return list(app, id, &row.label, options, tokens::DARK);
    }
    let row = choice(app)?;
    let label = label_of(app.language, &row);
    let selected = row.choices.iter().position(|(v, _)| v == &row.value);
    let names = row.choices.into_iter().map(|(_, name)| name);
    let options = ui::choice::options(names, selected);
    list(app, id, &label, options, tokens::DARK)
}

/// What a settings window shows.
pub(crate) fn sheet(app: &App) -> Option<Sheet> {
    let id = source(app)?;
    if recomp_changes::question(app).is_some() || id == DOWNLOAD_TO || choice(app).is_some() {
        return None;
    }
    if let Some(ext) = id.strip_prefix(REMOVE_EXT) {
        return Some(removal(app, ext));
    }
    let own = ext_sources::sheet(app, id).or_else(|| versions::sheet(app, id));
    if own.is_some() {
        return own;
    }
    let page = &app.settings_page;
    let mut cancel = tr("Cancel");
    let mut keep = None;
    let mut body = vec![];
    let (title, submit): (String, &str) = if let Some(path) = id.strip_prefix(REMOVE_LOCATION) {
        let title = tr_with("Remove {name}?", &[("name", &path)]);
        (title, tr("Remove"))
    } else if let Some(line) = id
        .strip_prefix(pages::PAGE)
        .filter(|_| id.starts_with(DELETE_COPY))
    {
        let row = page.pages.find("Downloads", line)?;
        body.push(Part::Line(if row.value.is_empty() {
            row.label
        } else {
            format!("{} · {}", row.label, row.value)
        }));
        body.push(Part::Line(tr("It may hold saves.").into()));
        (tr("Delete this copy?").into(), tr("Delete"))
    } else if let Some(item) = runtime::removal(app, id) {
        cancel = tr("Keep");
        let pinned = runtime::pinned(app, &item.key);
        body.push(Part::Line(item.help));
        let title = if pinned.is_empty() {
            tr_with("Remove {name}?", &[("name", &item.label)])
        } else {
            let names = pinned.join(", ");
            tr_with("Pinned by {names}. Remove anyway?", &[("names", &names)])
        };
        (title, tr("Remove"))
    } else if let Some(source) = id.strip_prefix(CLEAR_KEYS) {
        let line = format!("src:on:{source}");
        let row = page.pages.find("Game information", &line)?;
        let title = tr_with("Remove {name} keys?", &[("name", &row.label)]);
        (title, tr("Remove"))
    } else if let Some((question, action)) = release_question(app, id) {
        body.push(Part::Line(tr("This add-on's code runs as you").into()));
        (question, action)
    } else if let Some(question) = store_panel::question(app, id) {
        (question.into(), tr("Continue"))
    } else if let Some(source) = page.pages.connect_source(id) {
        body = connect::parts(app, &source);
        let name = source["name"].as_str().unwrap_or_default();
        (tr_with("Connect {name}", &[("name", &name)]), tr("Connect"))
    } else if let Some(line) = id
        .strip_prefix(pages::PAGE)
        .filter(|l| l.starts_with("storage:"))
    {
        let entry = page.pages.find("Compatibility", line)?;
        cancel = tr("Keep");
        body.push(Part::Line(entry.value));
        let title = tr_with("Remove {name}?", &[("name", &entry.label)]);
        (title, tr("Remove"))
    } else if id == "settings:row:stop-host" {
        keep = running(app).then(|| tr("Keep game running"));
        let (words, submit) = if running(app) {
            (
                tr("End the game now, or keep it running and go offline when it ends."),
                tr("End game and go offline"),
            )
        } else {
            (
                tr(
                    "Other devices cannot connect until you go online. Library, downloads and local play keep working.",
                ),
                tr("Go offline"),
            )
        };
        let words = if page.checking_host {
            tr("Checking current game…")
        } else {
            words
        };
        body.push(Part::Status(words.into()));
        (tr("Go offline?").into(), submit)
    } else if id == versions::ADD {
        let mut address = typed(app, tr("Address"));
        if let Part::Field { hint, .. } = &mut address {
            *hint = "https://github.com/owner/project";
        }
        body.push(address);
        (tr("Install add-on").into(), tr("Check"))
    } else {
        return None;
    };
    // An address or a key that was typed is lost by a stray click.
    let entered = page.pages.secrets.0.iter();
    let entered = entered
        .filter(|(key, _)| *key == FIRST || key.starts_with(connect::FIELD))
        .any(|(_, value)| !value.is_empty());
    // An address and long keys are asked about before they go.
    let asks = entered && (id == versions::ADD || page.pages.connect_source(id).is_some());
    let error = page.connect_error.clone();
    let error = error.or_else(|| page.dialog_error.as_deref().map(str::to_owned));
    let mut answers = asked(app, id, cancel, submit);
    if let Some(keep) = keep {
        answers.insert(1, waiting(app, KEEP, keep));
    }
    for answer in &mut answers[1..] {
        answer.comes = page.checking_host;
    }
    Some(Sheet {
        title,
        body,
        error,
        answers,
        close: Some(CANCEL),
        asks,
        hold: if entered { Hold::Loses } else { Hold::Free },
        ..Default::default()
    })
}

/// An answer that takes no press while the host works.
fn waiting(app: &App, key: &'static str, label: &str) -> Choice {
    Choice {
        waits: app.settings_page.dialog_busy,
        ..crate::state::dialogs::choice(key, label)
    }
}

/// The answers of the question `id`. It opened on Cancel when the action loses something, lets
/// someone else's code run, or appears late.
pub(super) fn asked(app: &App, id: &str, cancel: &str, submit: &str) -> Vec<Choice> {
    let cancel = crate::state::dialogs::choice(CANCEL, cancel);
    let ok = waiting(app, OK, submit);
    if loses(app, id) {
        return answers(cancel, Some(ok), None);
    }
    if app.settings_page.dialog_first != CANCEL {
        return answers(cancel, None, Some(ok));
    }
    let mut answers = answers(cancel, None, None);
    answers.push(ok);
    answers
}

/// The box an address is typed in.
pub(super) fn typed(app: &App, label: impl Into<String>) -> Part {
    let value = app.settings_page.pages.secrets.0.get(FIRST);
    Part::field(FIRST, label, value.cloned().unwrap_or_default())
}

/// The open list of the row `key`.
fn list<'a>(
    app: &'a App,
    key: &str,
    label: &str,
    options: Vec<ui::choice::Choice>,
    palette: Palette,
) -> Option<Element<'a, Message>> {
    let (_, rect, _) = layout(app).into_iter().find(|(id, ..)| id == key)?;
    let options = ui::choice::Options {
        options,
        focused: crate::views::option_at(app, OPTION),
        fill: f32::from(app.input.mode.shows_focus()),
        palette,
    };
    Some(options.open(
        ui::choice::At::row(rect, app.settings_page.pane_scroll),
        label,
        OPTION,
        hot,
        |i| press(&format!("{OPTION}{i}")),
        press(CANCEL),
    ))
}

/// An installed extension, also while its source is being removed.
fn extension<'a>(app: &'a App, id: &str) -> Option<&'a Value> {
    let pages = &app.settings_page.pages;
    let removed = pages.ext_sources.removal.iter().map(|r| &r.installed);
    let mut all = pages.extensions.iter().chain(removed).flatten();
    all.find(|v| v["id"] == id)
}
/// Its game folder and saves stay on the disk whatever is chosen, so it never offers to delete
/// them.
fn is_recomp(app: &App, id: &str) -> bool {
    extension(app, id).is_some_and(|e| e["method"] == "recomp")
}
/// Removing an extension; what it saved is asked about once more, since nothing brings it back.
fn removal(app: &App, id: &str) -> Sheet {
    let page = &app.settings_page;
    let name = extension(app, id)
        .and_then(|e| e["name"].as_str())
        .unwrap_or("extension");
    let named = |words| tr_with(words, &[("name", &name)]);
    let cancel = crate::state::dialogs::choice(CANCEL, tr("Cancel"));
    let choice = |key, label| waiting(app, key, label);
    let (title, lines, answers) = if page.confirm_extension_data {
        (
            named(later("Delete {name} data?")),
            vec![
                tr("Its settings and saves are deleted. This cannot be undone.").into(),
                named(later("Removes {name} settings and saves.")),
            ],
            answers(cancel, Some(choice(OK, tr("Remove and delete data"))), None),
        )
    } else if is_recomp(app, id) {
        (
            named(later("Remove {name}?")),
            vec![
                tr("The game's files and saves stay on the disk. They are used when it is installed again.")
                    .into(),
            ],
            asked(app, id, tr("Cancel"), tr("Remove")),
        )
    } else {
        let data = choice(WITH_DATA, tr("Remove with data"));
        let mut answers = answers(cancel, Some(data), None);
        answers.insert(1, choice(OK, tr("Remove")));
        (
            named(later("Remove {name}?")),
            vec![
                tr("Removed from this device.").into(),
                named(later("Removes {name}.")),
            ],
            answers,
        )
    };
    Sheet {
        title,
        body: lines.into_iter().map(Part::Line).collect(),
        error: page.dialog_error.as_deref().map(str::to_owned),
        answers,
        ..Default::default()
    }
}
