//! Source-specific controls use the same host target and revision as the section.
use super::*;
use crate::i18n::tr;
use crate::state::dialogs::Choice;
use game_panel::fields::{self as model, Draft};
use iced::widget::text_editor;
const INPUT: &str = "panel:field:input";

#[derive(Clone)]
pub enum Edit {
    Input(String),
    Lines(text_editor::Action),
    Picked(u64, String, Option<String>),
}
impl std::fmt::Debug for Edit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Source field edit")
    }
}
fn event(e: Edit) -> Message {
    Message::Game(Msg::Field(e))
}
pub fn update(app: &mut App, e: Edit) {
    let Some(p) = &mut app.panel else { return };
    let Some(field) = &mut p.field else { return };
    match e {
        Edit::Input(text) => {
            field.lines = ui::field::typed(&text);
            field.text = text;
        }
        Edit::Lines(action) => field.lines.perform(action),
        Edit::Picked(instance, id, Some(text)) if instance == p.instance && id == field.id => {
            field.text = text
        }
        _ => {}
    }
}
/// The box a source field is typed in, for the on-screen keyboard.
pub(super) fn text_field(app: &App, key: &str) -> Option<crate::osk::Field> {
    let panel = app.panel.as_ref().filter(|_| key == INPUT)?;
    let field = panel.field.as_ref()?;
    let (_, item) = panel.source_field(&field.id)?;
    let lines = item["kind"] == "list";
    (lines || typed(item)).then(|| crate::osk::Field {
        value: if lines {
            field.lines.text()
        } else {
            field.text.clone()
        },
        secure: item["kind"] == "secret",
        lines,
        input: Box::new(|text| event(Edit::Input(text))),
        submit: (!lines).then(|| press_msg("panel:field:save")),
    })
}
/// Typed on one line, not ticked, listed or only confirmed.
fn typed(item: &Value) -> bool {
    !matches!(
        item["kind"].as_str(),
        None | Some("button" | "multi" | "list")
    )
}
pub fn close(app: &mut App) -> bool {
    if let Some(p) = &mut app.panel
        && let Some(field) = p.field.take()
    {
        app.focus.focus(format!("panel:source:{}", field.id));
        return true;
    }
    false
}
fn pick(instance: u64, id: String, folder: bool) -> Task<Message> {
    Task::perform(
        bridge::call(
            "app.pick-file",
            json!({"mode":if folder{"folder"}else{"file"}}),
        ),
        move |reply| {
            let path = reply
                .ok()
                .and_then(|v| v["path"].as_str().map(str::to_string));
            event(Edit::Picked(instance, id.clone(), path))
        },
    )
}
pub fn press(app: &mut App, key: &str) -> Task<Message> {
    let Some(p) = &mut app.panel else {
        return Task::none();
    };
    let instance = p.instance;
    if let Some(id) = key.strip_prefix("panel:source:") {
        let Some((_, item)) = p.source_field(id) else {
            return Task::none();
        };
        if !model::enabled(&p.host, p.running, item) {
            return Task::none();
        }
        match item["kind"].as_str() {
            Some("info") => return iced::clipboard::write(model::display(item)),
            Some("choice") => {
                app.game.picker = Some(crate::state::game_page::Picker {
                    key: key.into(),
                    label: item["label"].as_str().unwrap_or_default().into(),
                    options: model::options(item),
                    current: model::value(item).clone(),
                });
                app.focus.focus(format!(
                    "game:pick:{}",
                    app.game
                        .picker
                        .as_ref()
                        .and_then(|p| p.selected())
                        .unwrap_or_default()
                ));
                return Task::none();
            }
            Some("button") if item["launch"] == true => return launch(app, id),
            Some("switch") => {
                return run_panel(instance, p.source_request(id, 1).into_iter().collect());
            }
            Some("button") if item["confirm"].is_null() && item["danger"] != true => {
                return run_panel(instance, p.source_request(id, 1).into_iter().collect());
            }
            _ => {}
        }
        let first = if item["kind"] == "multi" && !model::options(item).is_empty() {
            "option:0"
        } else if item["kind"] == "list" || typed(item) {
            "input"
        } else if item["danger"] == true {
            "cancel"
        } else {
            "save"
        };
        p.field = Draft::new(item);
        app.focus.focus(format!("panel:field:{first}"));
        return Task::none();
    }
    let Some(action) = key.strip_prefix("panel:field:") else {
        return Task::none();
    };
    let Some(field) = p.field.as_ref() else {
        return Task::none();
    };
    let id = field.id.clone();
    let Some((_, item)) = p.source_field(&id) else {
        close(app);
        return Task::none();
    };
    if action == "cancel" {
        close(app);
        return Task::none();
    }
    if action == "input" {
        return iced::widget::operation::focus(INPUT);
    }
    if action == "browse" {
        return pick(instance, id, item["pick"] == "folder");
    }
    if let Some(i) = action
        .strip_prefix("option:")
        .and_then(|v| v.parse::<usize>().ok())
    {
        let multiple = item["kind"] == "multi";
        if let Some((v, _)) = model::options(item).into_iter().nth(i)
            && let Some(f) = p.field.as_mut()
        {
            if multiple {
                if f.values.contains(&v) {
                    f.values.retain(|x| *x != v)
                } else {
                    f.values.push(v)
                }
            } else {
                f.text = v.as_str().unwrap_or_default().into()
            }
        }
        return Task::none();
    }
    if action != "save" {
        return Task::none();
    }
    if item["kind"] == "button" {
        if field.submitting {
            return Task::none();
        }
        if let Some(call) = p.source_request(&id, 1) {
            if let Some(f) = p.field.as_mut() {
                f.submitting = true;
                f.error = None
            }
            return run_panel(instance, vec![call]);
        }
        return Task::none();
    }
    let call = {
        match field.result(item) {
            Ok(value) => p.source_write(&id, value),
            Err(error) => {
                if let Some(f) = &mut p.field {
                    f.error = Some(error.into())
                }
                return Task::none();
            }
        }
    };
    close(app);
    run_panel(instance, call.into_iter().collect())
}
pub fn launch(app: &mut App, id: &str) -> Task<Message> {
    let Some(g) = current(app).cloned() else {
        return Task::none();
    };
    let launcher = app
        .panel
        .as_ref()
        .and_then(|p| p.page["launcher_game"].as_str())
        .unwrap_or(&g.id)
        .to_owned();
    let mut target = g.clone();
    target.id = launcher;
    let mut requests = app.game.play(
        &target,
        options(app, &target.id),
        &app.library.recent,
        None,
        app.display,
    );
    for r in &mut requests {
        r.payload["launchAction"] = json!(id)
    }
    // A button that starts the game itself is a Play too; the extension's launcher is not.
    if target.id == g.id {
        return start(app, &g, requests);
    }
    run(requests)
}
pub(super) fn sheet(panel: &Panel) -> Option<Sheet> {
    let field = panel.field.as_ref()?;
    let (_, item) = panel.source_field(&field.id)?;
    let named = item["label"].as_str();
    let label = named.unwrap_or(tr("Value")).to_owned();
    let asks = item["kind"] == "button";
    // A question is its own title.
    let title = item["confirm"].as_str().filter(|_| asks).or(named);
    let mut body = vec![];
    if item["kind"] == "list" {
        body.push(Part::Lines {
            key: INPUT,
            label,
            text: field.lines.clone(),
            high: tokens::TILE_WIDTH,
            act: |action| event(Edit::Lines(action)),
        });
    } else if typed(item) {
        body.push(Part::Field {
            key: INPUT.into(),
            label,
            value: Typed(field.text.clone()),
            hint: "",
            secret: item["kind"] == "secret",
        });
    }
    if item["kind"] == "path" && panel.host == "local" {
        body.push(Part::button("panel:field:browse", tr("Choose")));
    }
    let options = model::options(item).into_iter().enumerate();
    body.extend(options.map(|(i, (v, name))| {
        let on = field.values.contains(&v) || v == field.text;
        let key = format!("panel:field:option:{i}");
        Part::row(key, name, Shown::Switch(on))
    }));
    let word = if asks {
        named.unwrap_or(tr("OK"))
    } else {
        tr("Done")
    };
    let save = Choice {
        waits: field.submitting,
        ..choice("save", word)
    };
    let (danger, action) = if item["danger"] == true {
        (Some(save), None)
    } else {
        (None, Some(save))
    };
    let changed = Draft::new(item).is_some_and(|was| {
        was.text != field.text
            || was.values != field.values
            || was.lines.text() != field.lines.text()
    });
    Some(Sheet {
        title: title.unwrap_or_default().into(),
        body,
        error: field.error.clone(),
        answers: answers(choice("cancel", tr("Cancel")), danger, action),
        prefix: "panel:field:",
        hold: if changed { Hold::Loses } else { Hold::Free },
        ..Default::default()
    })
}
