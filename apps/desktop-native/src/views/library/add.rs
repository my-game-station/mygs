//! Add game dialog. Replies carry a serial so a closed or replaced form cannot
//! be advanced by an earlier file picker or search.
use super::*;
use crate::i18n::tr;
use crate::state::add_game::{Form, KINDS, Mode, failure, list};
use crate::state::dialogs::{Choice, answers, choice};
use crate::state::text as string;
use crate::views::window::{ask, draw_discard};
use iced::widget::{Space, column, text_editor};
use ui::dialog::{CLOSE, Hold, Kind, Window};

#[derive(Clone, Debug)]
pub enum Event {
    Picture(u64, String, Option<Art>),
    Click(String),
    Title(String),
    Args(text_editor::Action),
    /// All the arguments, from the on-screen keyboard.
    TypedArgs(String),
    Reply(u64, &'static str, Result<Value, Value>),
}
fn message(event: Event) -> Message {
    Message::Library(Msg::Add(event))
}
pub(super) fn click(key: &str) -> Message {
    message(Event::Click(key.into()))
}
pub const MODAL: &str = "add-game";
pub fn active(app: &App) -> bool {
    app.route.modal == MODAL
}
pub(super) fn request(f: &mut Form, op: &'static str, payload: Value) -> Task<Message> {
    f.serial += 1;
    f.busy = true;
    f.error = "";
    let serial = f.serial;
    Task::perform(bridge::call(op, payload), move |r| {
        message(Event::Reply(serial, op, r))
    })
}
pub(super) fn open(app: &mut App) -> Task<Message> {
    app.route.open_modal(MODAL, Some("library-add".into()));
    app.covers.offered.clear();
    app.focus.focus("add-path");
    let f = &mut app.library.add;
    *f = Form {
        serial: f.serial,
        ..Default::default()
    };
    request(f, "local.list", json!({}))
}
fn close(app: &mut App) {
    app.library.add.serial += 1;
    app.settings_page.saves.forget(MODAL);
    app.route.close_modal();
    app.focus.focus(app.library.add.mode.key());
}
fn initial(f: &Form) -> &'static str {
    match f.step {
        0 if f.blocked() => "add-fix",
        0 if !f.allowed() => "add-path",
        2 if !f.results.is_empty() => "result-0",
        _ => "add-next",
    }
}
pub(super) fn search(f: &mut Form) -> Task<Message> {
    let query = f.title.trim().to_owned();
    if query.is_empty() {
        return Task::none();
    }
    f.searched = Some(query.clone());
    let mut payload = json!({"query":query});
    if let Some(id) = &f.id {
        payload["gameId"] = json!(id)
    }
    request(f, "identity.search", payload)
}
fn pick(f: &mut Form, key: &str) -> Task<Message> {
    f.picker = key.into();
    request(
        f,
        "app.pick-file",
        json!({"mode":if key=="add-cwd"{"folder"}else{"open"}}),
    )
}
fn inspect(f: &mut Form) -> Task<Message> {
    request(f, "local.inspect", json!({"path":f.path}))
}

fn pictures(f: &Form) -> Task<Message> {
    let mut tasks = vec![];
    let serial = f.serial;
    let mut load = |kind: &str, id: &str| {
        let key = format!("{kind}:{id}");
        let payload =
            json!({"hostId":"local","method":"GET","path":format!("/mygs/v1/art/{id}/{kind}")});
        tasks.push(Task::perform(
            bridge::call("feature", payload),
            move |reply| {
                let art = reply
                    .ok()
                    .and_then(|r| r["dataUrl"].as_str().and_then(Art::from_data_url));
                message(Event::Picture(serial, key.clone(), art))
            },
        ));
    };
    if f.step == 2 {
        for c in &f.results {
            if let Some(id) = c["cover"].as_str() {
                load("cover", id)
            }
        }
    } else {
        for (kind, list) in KINDS.iter().zip(&f.art) {
            for id in list {
                load(kind, id)
            }
        }
    }
    Task::batch(tasks)
}

/// "Discard" was answered: the form goes, and the exit it held up goes on.
pub(crate) fn discarded(app: &mut App) -> Task<Message> {
    let exit = app.library.add.exit.take();
    close(app);
    exit.map_or_else(Task::none, |all| app.quit(all, true))
}

/// Leaving the app would lose what was typed: it is asked first, and Discard goes on with the
/// exit. For a save that runs the exit waits as for a setting (`Saves::flush`).
pub fn holds_exit(app: &mut App, exit_mygs: bool) -> Option<Task<Message>> {
    let f = &mut app.library.add;
    if app.route.modal != MODAL || f.saving || !f.changed() {
        return None;
    }
    f.exit = Some(exit_mygs);
    Some(ask(app))
}

pub(super) fn update(app: &mut App, event: Event) -> Task<Message> {
    // A save goes on below the question of an exit that did not wait for it: each of its requests
    // needs the reply to the last one.
    let below = !active(app);
    if below && !(app.library.add.saving && matches!(event, Event::Reply(..))) {
        return Task::none();
    }
    let f = &mut app.library.add;
    match event {
        Event::Picture(serial, key, art) => {
            if f.serial == serial
                && let Some(art) = art
            {
                app.covers.offered.insert(key, art);
            }
            return Task::none();
        }
        Event::Title(title) => {
            f.title = title;
            return Task::none();
        }
        Event::Args(args) => {
            let edit = args.is_edit();
            f.lines.perform(args);
            if edit {
                f.typed();
            }
            return Task::none();
        }
        Event::TypedArgs(text) => {
            f.lines = ui::field::typed(&text);
            f.typed();
            return Task::none();
        }
        Event::Click(key) => {
            let leaves = matches!(key.as_str(), "add-back" | "add-close");
            if f.busy && !leaves {
                return Task::none();
            }
            match key.as_str() {
                _ if leaves && f.saving => return Task::none(),
                // The X closes from any step; Back on the first one is the same.
                key if key == "add-close" || key == "add-back" && f.step == f.mode.first() => {
                    if f.changed() {
                        return ask(app);
                    }
                    close(app);
                    return Task::none();
                }
                "add-back" => {
                    f.serial += 1;
                    f.busy = false;
                    f.step -= 1;
                    f.error = "";
                }
                "add-path" | "add-cwd" | "file-0" | "file-1" | "file-2" => return pick(f, &key),
                "add-fix" => {
                    return request(
                        f,
                        "local.fix_executable",
                        json!({"path":f.inspection["executable"]}),
                    );
                }
                "add-reset" => {
                    f.resetting = true;
                    app.focus.focus("reset-cancel");
                    return Task::none();
                }
                "reset-cancel" => {
                    f.resetting = false;
                    app.focus.focus("add-reset");
                    return Task::none();
                }
                "reset-yes" if f.resetting => {
                    f.resetting = false;
                    f.saving = true;
                    app.settings_page.saves.begin();
                    app.focus.focus("add-reset");
                    return request(f, "identity.edit", json!({"gameId":f.id,"reset":true}));
                }
                "add-platform" => {
                    f.windows = !f.windows;
                    return Task::none();
                }
                "add-title" => return search(f),
                "add-args" => return operation::focus("add-args"),
                "add-next" if f.allowed() && f.step == f.mode.last() => {
                    let call = if f.mode.first() > 0 {
                        let Some(id) = &f.id else { return Task::none() };
                        f.identities(id).into_iter().next()
                    } else {
                        Some(f.run())
                    };
                    let Some((op, v)) = call else {
                        close(app);
                        return read_hosts(app, false);
                    };
                    f.saving = true;
                    app.settings_page.saves.begin();
                    return request(f, op, v);
                }
                "add-next" if f.allowed() && f.step != 2 => {
                    f.step += 1;
                    f.error = "";
                    if f.step == 2 && f.searched.is_none() {
                        app.focus.focus("add-next");
                        return search(f);
                    }
                }
                k if f.step == 2
                    && (k == "add-next" || k.starts_with("result-"))
                    && f.allowed() =>
                {
                    let c = k
                        .strip_prefix("result-")
                        .and_then(|n| n.parse::<usize>().ok())
                        .and_then(|i| f.results.get(i))
                        .cloned();
                    f.select(c);
                    f.step = 3;
                    f.error = "";
                    if f.candidate.is_some() || f.id.is_some() {
                        app.focus.focus("add-next");
                        return request(f, "identity.art", f.art_payload());
                    }
                }
                k if k.starts_with("art-") => {
                    if let Some((i, j)) = k[4..].split_once('-')
                        && let (Ok(i), Ok(j)) = (i.parse::<usize>(), j.parse::<usize>())
                        && i < 3
                    {
                        f.chosen[i] = f.art[i].get(j).cloned();
                        f.files[i].clear();
                    }
                    return Task::none();
                }
                _ => return Task::none(),
            }
        }
        Event::Reply(serial, op, result) => {
            if f.serial != serial {
                return Task::none();
            }
            f.busy = false;
            let v = match result {
                Ok(v) => v,
                Err(e) => {
                    if std::mem::take(&mut f.saving) {
                        app.settings_page.saves.finish(MODAL, &Err(Value::Null));
                    }
                    f.error = failure(e["code"].as_str().unwrap_or_default(), op);
                    if op == "identity.search" {
                        f.results.clear()
                    }
                    mygs_library::log::line(
                        "native",
                        &format!("{op} failed: {}", e["code"].as_str().unwrap_or("unknown")),
                    );
                    return Task::none();
                }
            };
            match op {
                "local.list" => {
                    let games = list(&v["games"]);
                    if f.mode == Mode::Edit {
                        f.edit_record(&games)
                    }
                }
                "app.pick-file" => {
                    let path = string(&v["path"]);
                    if path.is_empty() {
                        return Task::none();
                    }
                    match f.picker.as_str() {
                        "add-path" => {
                            f.path = path;
                            f.inspection = Value::Null;
                            return inspect(f);
                        }
                        "add-cwd" => f.cwd = path,
                        _ => {
                            if let Some(i) = f
                                .picker
                                .strip_prefix("file-")
                                .and_then(|s| s.parse::<usize>().ok())
                            {
                                // The picker returns focus to this row, not the footer.
                                f.files[i] = path;
                                app.focus.focus(f.picker.clone());
                                return Task::none();
                            }
                        }
                    }
                }
                "local.fix_executable" => return inspect(f),
                "local.inspect" => {
                    f.inspect(&v["inspection"]);
                    if f.allowed() && app.focus.focused.as_deref() == Some("add-path") {
                        return Task::none();
                    }
                }
                "identity.search" => {
                    f.found(&v);
                    if app.focus.focused.as_deref() != Some("add-title") {
                        app.focus.focus(initial(f))
                    }
                    return pictures(f);
                }
                "identity.art" => {
                    f.load_art(&v);
                    return pictures(f);
                }
                "local.add" | "local.update" | "identity.set" | "identity.edit" => {
                    if op == "local.add" {
                        f.id = v["gameId"].as_str().map(str::to_owned)
                    }
                    let Some(id) = &f.id else {
                        f.error = tr("Could not save");
                        f.saving = false;
                        app.settings_page.saves.finish(MODAL, &Err(Value::Null));
                        return Task::none();
                    };
                    let next = f
                        .identities(id)
                        .into_iter()
                        .find(|(name, _)| op != "identity.edit" && *name != op);
                    if let Some((op, payload)) = next {
                        return request(f, op, payload);
                    }
                    if f.mode == Mode::Add {
                        f.reveal = Some(id.clone())
                    } else {
                        app.covers.ambient = Default::default();
                        app.covers.art.remove(&format!("local:{id}"));
                        app.covers.grey.remove(&format!("local:{id}"));
                        app.covers.asked.remove(&format!("local:{id}"));
                    }
                    f.saving = false;
                    app.settings_page.saves.finish(MODAL, &Ok(Value::Null));
                    if below {
                        f.serial += 1;
                        crate::views::dialogs::app::nothing_below(app);
                    } else {
                        close(app);
                    }
                    return read_hosts(app, false);
                }
                _ => {}
            }
        }
    }
    app.focus.focus(initial(f));
    Task::none()
}

fn rows(f: &Form) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = vec![];
    match f.step {
        0 => {
            rows.push(vec!["add-path".into()]);
            if f.blocked() {
                rows.push(vec!["add-fix".into()])
            }
        }
        1 => {
            for key in ["add-platform", "add-args", "add-cwd"] {
                rows.push(vec![key.into()])
            }
        }
        2 => {
            rows.push(vec!["add-title".into()]);
            for i in 0..f.results.len() {
                rows.push(vec![format!("result-{i}")])
            }
        }
        3 => {
            for (i, choices) in f.art.iter().enumerate() {
                let mut line: Vec<_> = (0..choices.len()).map(|j| format!("art-{i}-{j}")).collect();
                if i == 2 {
                    line.insert(0, format!("art-2-{}", line.len()))
                }
                if !line.is_empty() {
                    rows.push(line)
                }
                rows.push(vec![format!("file-{i}")])
            }
        }
        _ => {}
    }
    rows
}

/// The form's answers.
fn choices(f: &Form) -> Vec<Choice> {
    let back = if f.step == f.mode.first() {
        tr("Cancel")
    } else {
        tr("Back")
    };
    let done = match f.step {
        2 => tr("Keep this title"),
        _ if f.step == f.mode.last() && f.mode == Mode::Add => tr("Add game"),
        _ if f.step == f.mode.last() => tr("Save"),
        _ => tr("Next"),
    };
    let mut choices = answers(
        choice("add-back", back),
        None,
        Some(choice("add-next", done)),
    );
    choices[1].locked = !f.allowed();
    if f.step == 2 && f.manual {
        let mut reset = choice("add-reset", tr("Reset to automatic"));
        reset.locked = !f.allowed();
        choices.insert(1, reset)
    }
    choices
}

/// The step in front, and what of it does something with one press (`Sheet::acts`).
pub(crate) fn acts(f: &Form) -> (String, Vec<crate::views::window::Act>) {
    let answers = if f.resetting {
        edit::resets()
    } else {
        choices(f)
    };
    let fix = f.step == 0 && f.blocked() && !f.resetting;
    let fix = fix.then(|| choice("add-fix", tr("Make executable")));
    let acts = answers.into_iter().skip(1).chain(fix);
    let acts = acts
        .map(|act| (act.key.to_owned(), act.label, act.danger))
        .collect();
    (
        format!("{} {} {}", f.mode.heading(), f.step, f.resetting),
        acts,
    )
}

pub fn items(app: &App) -> (Vec<Item>, HashMap<String, GroupInfo>) {
    let f = &app.library.add;
    let asks =
        |answers: &[Choice]| ui::dialog::layer(vec![], "", answers, Kind::Plain, app.window_size);
    if f.resetting {
        return asks(&edit::resets());
    }
    let mut answers = choices(f);
    if f.busy {
        // While it searches or saves, focus waits on the answer that comes back.
        answers.iter_mut().for_each(|answer| answer.locked = false);
    }
    let (mut items, groups) = ui::dialog::layer(rows(f), "", &answers, Kind::Wide, app.window_size);
    // On a later step it says Back, and directions never land on a Back button.
    if f.step > f.mode.first()
        && let Some(at) = items.iter().position(|i| i.key == "add-back")
    {
        let back = items.remove(at);
        items.insert(at, back.skipped())
    }
    (items, groups)
}
pub fn navigate(app: &mut App, mode: InputMode, action: &str) -> Option<Task<Message>> {
    if !active(app) {
        return edit::navigate(app, action);
    }
    let key = app.focus.focused.clone().unwrap_or_default();
    if app.library.add.resetting {
        match action {
            "confirm" if key != CLOSE => return Some(update(app, Event::Click(key))),
            "back" | "confirm" => {
                return Some(update(app, Event::Click("reset-cancel".into())));
            }
            "left" | "right" | "up" | "down" | "tab" | "reverse-tab" => return None,
            _ => return Some(Task::none()),
        }
    }
    if app.library.add.step == 2
        && app.library.add.manual
        && action == "down"
        && key == format!("result-{}", app.library.add.results.len().saturating_sub(1))
    {
        app.focus.focus("add-reset");
        return Some(Task::none());
    }
    if action == "confirm" && mode == InputMode::Controller && field(app, &key).is_some() {
        crate::osk::open(app, key);
        return Some(Task::none());
    }
    if app.library.add.step == 3
        && let Some(task) = gallery::navigate(app, &key, action)
    {
        return Some(task);
    }
    match action {
        "confirm" if key != CLOSE => Some(update(app, Event::Click(key))),
        "confirm" => Some(update(app, Event::Click("add-close".into()))),
        "back" => Some(update(app, Event::Click("add-back".into()))),
        "left" | "right" if key == "add-platform" => Some(update(app, Event::Click(key))),
        "left" | "right" | "up" | "down" | "tab" | "reverse-tab" => None,
        _ => Some(Task::none()),
    }
}

pub(super) fn field(app: &App, key: &str) -> Option<crate::osk::Field> {
    let f = &app.library.add;
    let title = key == "add-title";
    (active(app) && (title || key == "add-args")).then(|| crate::osk::Field {
        value: if title {
            f.title.clone()
        } else {
            f.lines.text()
        },
        secure: false,
        lines: !title,
        input: Box::new(move |s| {
            message(if title {
                Event::Title(s)
            } else {
                Event::TypedArgs(s)
            })
        }),
        submit: title.then(|| click("add-title")),
    })
}
pub fn view<'a>(app: &'a App, f: &'a Form, shown: bool) -> Element<'a, Message> {
    let p = tokens::DARK;
    let button = |key: &str, label: String| {
        ui::found(
            key,
            ui::button::plain(label, None, false, lit(app, key), p, click(key)),
        )
    };
    let mut body = column![].spacing(tokens::SPACE_3);
    match f.step {
        0 => {
            let kind = match f.inspection["kind"].as_str() {
                Some("elf") => tr("Linux program"),
                Some("appimage") => "AppImage",
                Some("script") => tr("Script"),
                Some("pe") => tr("Windows program"),
                Some("desktop") => tr("Shortcut"),
                _ => "",
            };
            let path = if f.path.is_empty() {
                tr("Choose a file")
            } else {
                &f.path
            };
            let detail = if kind.is_empty() {
                String::new()
            } else {
                format!(" · {kind}")
            };
            body = body.push(steps::setting(
                app,
                "add-path",
                tr("Game"),
                format!("{path}{detail}"),
            ));
            if let Some(note) = f.note() {
                body = body.push(ui::dialog::error(Some(tr(note)), p));
                if f.blocked() {
                    body = body.push(button("add-fix", tr("Make executable").into()))
                }
            }
        }
        1 => {
            let focused = lit(app, "add-args");
            // One line high, and as high as its lines up to the room there is.
            let args = ui::field::lines(&f.lines, focused, p)
                .id("add-args")
                .max_height(tokens::SPACE_10 * 3.)
                .on_action(|action| message(Event::Args(action)));
            let args = crate::accessibility::entry(
                args,
                tr("Arguments"),
                accesskit::Role::MultilineTextInput,
                crate::accessibility::enabled()
                    .then(|| f.lines.text())
                    .as_deref(),
                true,
            );
            body = body
                .push(steps::setting(
                    app,
                    "add-platform",
                    tr("Platform"),
                    if f.windows { "Windows" } else { "Linux" }.into(),
                ))
                .push(text(tr("Arguments")).size(tokens::TYPE_14))
                .push(
                    text(tr("One per line"))
                        .size(tokens::TYPE_12)
                        .color(p.muted),
                )
                .push(ui::found("add-args", args))
                .push(steps::setting(
                    app,
                    "add-cwd",
                    tr("Working folder"),
                    f.cwd.clone(),
                ));
        }
        2 => body = body.push(matches(app, f)),
        3 => body = body.push(gallery::view(app, f)),
        _ => {
            let picture = f.chosen[0]
                .as_ref()
                .and_then(|id| app.covers.offered.get(&format!("cover:{id}")));
            let w = tokens::SPACE_12 * 2.;
            let art = picture
                .map(|a| ambient::picture(a, w, w / tokens::TILE_ASPECT))
                .unwrap_or_else(|| empty::skeleton(w, w / tokens::TILE_ASPECT, p));
            body = body.push(
                row![
                    art,
                    column![
                        text(f.name()).size(tokens::TYPE_20).font(tokens::TITLE),
                        text(f.path.rsplit('/').next().unwrap_or_default())
                            .size(tokens::TYPE_12)
                            .color(p.muted)
                    ]
                    .spacing(tokens::SPACE_2)
                ]
                .spacing(tokens::SPACE_4)
                .align_y(iced::Alignment::Center),
            );
            if f.busy {
                body = body.push(text(tr("Saving")))
            }
        }
    }
    let body = container(body).height(match f.step {
        0 | 4 => Length::Fixed(tokens::SPACE_12 * 5.),
        1 => {
            let height = if f.windows { 427. } else { 357. };
            Length::Fixed(if f.mode == Mode::Edit {
                height - tokens::SPACE_1
            } else {
                height
            })
        }
        2 if f.results.len() <= 2 => Length::Fixed(if f.results.len() < 2 { 240. } else { 252. }),
        _ => Length::Shrink,
    });
    let mut answers = choices(f);
    // The main action of this step is to pick a match in the list: no answer is filled for the
    // mouse.
    for answer in &mut answers {
        answer.initial &= f.step != 2;
    }
    let dialog = Window {
        title: f.mode.heading().into(),
        icon: None,
        body: Some(
            column![
                steps::steps(&f.mode.steps(), f.step - f.mode.first(), p),
                body
            ]
            .spacing(tokens::SPACE_5)
            .into(),
        ),
        error: (!f.error.is_empty()).then(|| f.error.to_owned()),
        sent: None,
        load: None,
        answers,
        prefix: "",
        close: click("add-close"),
        focus: app.shown_focus().filter(|_| app.discarding.is_none()),
        hold: if f.saving {
            Hold::Runs
        } else if f.busy || f.changed() {
            Hold::Loses
        } else {
            Hold::Free
        },
        shown,
        kind: Kind::Wide,
        size: app.window_size,
    }
    .view(click);
    let mut layers =
        iced::widget::stack![dialog, draw_discard(app, shown && app.discarding.is_some())];
    if f.resetting {
        layers = layers.push(edit::reset_view(app))
    }
    layers.into()
}

fn matches<'a>(app: &'a App, f: &'a Form) -> Element<'a, Message> {
    let p = tokens::DARK;
    const FIELD: f32 = 340.;
    let focused = lit(app, "add-title");
    let title = ui::field::input(tr("Title"), &f.title, focused, p)
        .id("add-title")
        .on_input(|s| message(Event::Title(s)))
        .on_submit(click("add-title"))
        .width(FIELD)
        .padding(tokens::UTILITY_GAP);
    let input = container(
        row![
            text(tr("Title"))
                .size(tokens::TYPE_14)
                .font(tokens::face(650)),
            Space::new().width(Length::Fill),
            ui::found(
                "add-title",
                crate::accessibility::entry(
                    title,
                    tr("Title"),
                    accesskit::Role::TextInput,
                    Some(&f.title),
                    true
                )
            )
        ]
        .align_y(iced::Alignment::Center),
    )
    .padding([0., tokens::SPACE_5])
    .center_y(tokens::ROW_HEIGHT)
    .style(move |_| ui::row::plain(ui::row::Ground::Rest, p));
    let mut rows = column![].spacing(tokens::SPACE_1);
    if f.busy || (f.searched.is_some() && f.results.is_empty()) {
        rows = rows.push(
            text(if f.busy {
                tr("Searching")
            } else {
                tr("No results")
            })
            .size(tokens::TYPE_12)
            .color(p.muted),
        );
    }
    for (i, c) in f.results.iter().enumerate() {
        let mut facts = vec![];
        if let Some(y) = c["year"].as_u64() {
            facts.push(y.to_string())
        }
        facts.extend(list(&c["platforms"]).iter().map(string));
        let key = format!("result-{i}");
        let selected = f.candidate.as_ref() == Some(c);
        let focused = lit(app, &key);
        let w = tokens::SPACE_10;
        let corner = tokens::art_corner(w, w / tokens::TILE_ASPECT);
        let picture: Element<'_, Message> = match app
            .covers
            .offered
            .get(&format!("cover:{}", string(&c["cover"])))
        {
            Some(Art::Image(img)) => ui::motion::layer(
                iced::widget::image(img.clone())
                    .width(w)
                    .height(w / tokens::TILE_ASPECT)
                    .border_radius(corner)
                    .content_fit(iced::ContentFit::Cover),
                ui::motion::Effect::Artwork,
            ),
            _ => Space::new().width(w).height(w / tokens::TILE_ASPECT).into(),
        };
        let cover = container(picture).style(move |_| container::Style {
            background: Some(p.raised.into()),
            border: iced::Border {
                radius: corner.into(),
                ..Default::default()
            },
            ..Default::default()
        });
        let name = ui::words(string(&c["name"]));
        let side = ui::start(&name);
        let words = column![
            text(name)
                .font(tokens::face(750))
                .align_x(side)
                .size(tokens::TYPE_14),
            text(facts.join(" · ")).size(tokens::TYPE_12).color(p.muted)
        ]
        .spacing(tokens::SPACE_1);
        let row = ui::found(
            &key,
            crate::accessibility::button(
                row![cover, words]
                    .spacing(tokens::SPACE_3)
                    .align_y(iced::Alignment::Center),
            )
            .width(Length::Fill)
            .padding(tokens::SPACE_2)
            .on_press(click(&key))
            .style(move |_, s| iced::widget::button::Style {
                text_color: p.fg,
                background: if selected {
                    Some(p.accent_soft.into())
                } else if focused || s == iced::widget::button::Status::Hovered {
                    Some(tokens::FOCUS_TINT.into())
                } else {
                    None
                },
                border: iced::Border {
                    radius: tokens::RADIUS_CONTROL.into(),
                    ..Default::default()
                },
                ..Default::default()
            }),
        );
        rows = rows.push(row);
    }
    if !f.unavailable.is_empty() {
        rows = rows.push(
            text(f.unavailable.clone())
                .size(tokens::TYPE_12)
                .color(p.muted),
        )
    }
    column![input, rows]
        .spacing(tokens::SPACE_6 + tokens::SPACE_3)
        .into()
}
