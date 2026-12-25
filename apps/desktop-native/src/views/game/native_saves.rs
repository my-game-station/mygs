use super::*;
use crate::i18n::{later, tr, tr_with};
use game_panel::native_saves::{Migration, PREFIX, ROOTS, backend, index};

pub fn keys(state: &Migration) -> Vec<String> {
    state
        .controls()
        .into_iter()
        .map(|id| format!("{PREFIX}{id}"))
        .collect()
}

pub fn cancel_on_close(app: &App) -> bool {
    app.panel.as_ref().is_some_and(|p| {
        p.tab == Tab::Saves
            && (p.native_saves.active() || p.native_saves.ready() || p.native_saves.busy)
    })
}

pub fn press(app: &mut App, id: &str) -> Task<Message> {
    let Some(panel) = app.panel.as_mut().filter(|p| p.tab == Tab::Saves) else {
        return Task::none();
    };
    if panel.native_saves.ready() && !matches!(id, "files" | "confirm" | "cancel") {
        return Task::none();
    }
    if index(id, "input:").is_some() && !panel.native_saves.busy {
        return iced::widget::operation::focus(format!("{PREFIX}{id}"));
    }
    let call = panel.native_saves.press(id);
    if id == "open" {
        app.focus.focus(format!("{PREFIX}inspect"));
    }
    if let Some(i) = index(id, "remove:") {
        app.focus
            .focus(if i < panel.native_saves.directories.len() {
                format!("{PREFIX}root:{i}")
            } else {
                format!("{PREFIX}add")
            });
    }
    run_panel(panel.instance, call.into_iter().collect())
}

pub fn field(app: &App, key: &str) -> Option<crate::osk::Field> {
    let i = index(key.strip_prefix(PREFIX)?, "input:")?;
    let migration = &app
        .panel
        .as_ref()
        .filter(|p| p.tab == Tab::Saves)?
        .native_saves;
    if migration.busy || migration.active() || migration.ready() {
        return None;
    }
    Some(crate::osk::Field {
        value: migration.directories.get(i)?["relative"].as_str()?.into(),
        secure: false,
        lines: false,
        input: Box::new(move |value| edit(i, value)),
        submit: None,
    })
}
fn edit(i: usize, value: String) -> Message {
    Message::Game(Msg::NativeSaveEdit(i, value))
}

fn button<'a>(
    app: &App,
    id: &str,
    label: &str,
    p: Palette,
    look: Look,
    enabled: bool,
) -> Element<'a, Message> {
    let key = format!("{PREFIX}{id}");
    hot(
        ui::button::action(
            label.into(),
            None,
            look,
            lit(app, &key),
            p,
            enabled.then(|| press_msg(&key)),
        ),
        &key,
    )
}

pub fn rows<'a>(app: &'a App, state: &'a Migration, p: Palette) -> Option<Element<'a, Message>> {
    state.app.as_ref()?;
    let enabled = !state.busy && !state.active() && !state.ready();
    let mut rows = vec![button(
        app,
        "open",
        tr("Move saves"),
        p,
        Look::Secondary,
        enabled,
    )];
    if !state.expanded {
        return Some(group(String::new(), rows, p));
    }
    rows.push(ui::dialog::error(state.error, p));
    rows.push(button(
        app,
        "inspect",
        tr("Check again"),
        p,
        Look::Secondary,
        enabled,
    ));
    if state.inspection["previous"].is_object() {
        rows.push(ui::dialog::line(
            tr_with(
                "Moves from: {place}",
                &[("place", &backend(&state.inspection["previous"]["backend"]))],
            ),
            p,
        ));
        rows.push(button(
            app,
            "target",
            &tr_with(
                "Moves to: {place}",
                &[("place", &backend(&json!(state.target)))],
            ),
            p,
            Look::Secondary,
            enabled,
        ));
        for (i, dir) in state.directories.iter().enumerate() {
            let root = ROOTS
                .iter()
                .find(|(id, _)| dir["root"] == *id)
                .map_or(tr("Data"), |(_, label)| tr(label));
            rows.push(button(
                app,
                &format!("root:{i}"),
                &tr_with("Folder {n}: {place}", &[("n", &(i + 1)), ("place", &root)]),
                p,
                Look::Secondary,
                enabled,
            ));
            let key = format!("{PREFIX}input:{i}");
            let relative = dir["relative"].as_str().unwrap_or_default();
            let input = ui::field::input("GameName/saves", relative, false, p)
                .id(key.clone())
                .on_input_maybe(enabled.then_some(move |value| edit(i, value)));
            rows.push(hot(
                ui::field::text_row(
                    tr_with("Folder path {n}", &[("n", &(i + 1))]),
                    input,
                    Some(relative),
                    "",
                    false,
                    lit(app, &key),
                    p,
                ),
                &key,
            ));
            rows.push(button(
                app,
                &format!("remove:{i}"),
                tr("Remove folder"),
                p,
                Look::Secondary,
                enabled,
            ));
        }
        rows.push(button(
            app,
            "add",
            tr("Add save folder"),
            p,
            Look::Secondary,
            enabled && state.directories.len() < 16,
        ));
        if state.inspection["clientRunning"] == true {
            rows.push(ui::dialog::line(
                tr("Close Steam, then check again.").into(),
                p,
            ));
        }
        rows.push(button(
            app,
            "review",
            tr("Review"),
            p,
            Look::Primary,
            state.can_review(),
        ));
    } else if !state.inspection.is_null() {
        rows.push(ui::dialog::line(tr("No saves found to move").into(), p));
    }
    let status = match state.job["state"].as_str() {
        Some("reviewing") => tr("Checking saves…"),
        Some("copying") => tr("Copying saves…"),
        Some("completed") => tr("Saves copied"),
        Some("cancelled") => tr("Move cancelled"),
        _ if state.job["mappingApplied"] == true => {
            tr("Saves moved. Choose how the game starts before playing.")
        }
        _ => "",
    };
    if !status.is_empty() {
        rows.push(crate::accessibility::status(
            ui::dialog::line(status.into(), p),
            || status.into(),
        ));
    }
    if state.active() {
        rows.push(button(
            app,
            "cancel",
            tr("Cancel"),
            p,
            Look::Secondary,
            !state.busy,
        ));
    }
    Some(group(String::new(), rows, p))
}

/// "Move saves?" once the host has listed what would be copied.
pub(super) fn sheet(state: &Migration) -> Option<Sheet> {
    if !state.ready() {
        return None;
    }
    let summary = &state.job["summary"];
    let target = backend(&summary["target"]["backend"]);
    let previous = backend(&summary["previous"]["backend"]);
    let size = |bytes: &Value| bytes.as_u64().unwrap_or_default().div_ceil(1048576);
    let mut lines = vec![
        tr_with(
            "From {previous} to {target}",
            &[("previous", &previous), ("target", &target)],
        ),
        tr_with(
            "{size} MB to copy",
            &[("size", &size(&summary["copyBytes"]))],
        ),
    ];
    for dir in summary["directories"].as_array().into_iter().flatten() {
        let mapping = &dir["mapping"];
        let root = ROOTS.iter().find(|(id, _)| mapping["root"] == *id);
        let root = root.map_or(tr("Data"), |(_, label)| tr(label));
        let relative = mapping["relative"].as_str().unwrap_or_default();
        let files = dir["files"].as_array().map(Vec::as_slice);
        let files = files.unwrap_or_default();
        let words = if dir["reuseExisting"] == true {
            later("{n} files · {size} MB · already copied")
        } else {
            later("{n} files · {size} MB")
        };
        lines.push(format!("{root} · {relative}"));
        lines.push(tr_with(
            words,
            &[("n", &files.len()), ("size", &size(&dir["bytes"]))],
        ));
        if state.show_files {
            lines.extend(files.iter().filter_map(Value::as_str).map(str::to_owned));
        }
    }
    lines.extend(summary["scope"].as_str().map(str::to_owned));
    let files = if state.show_files {
        tr("Hide files")
    } else {
        tr("Show files")
    };
    let files = Part::button(format!("{PREFIX}files"), files);
    let copy = tr_with("Copy and use {target}", &[("target", &target)]);
    let copy = choice("confirm", &copy);
    Some(Sheet {
        title: tr("Move saves?").into(),
        body: lines.into_iter().map(Part::Line).chain([files]).collect(),
        error: state.error.map(str::to_owned),
        answers: answers(choice("cancel", tr("Cancel")), None, Some(copy)),
        prefix: PREFIX,
        hold: if state.busy { Hold::Runs } else { Hold::Free },
        ..Default::default()
    })
}
