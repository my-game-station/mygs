use super::*;
use crate::i18n::tr;
use game_panel::controller::{self as model, Editor, FAMILIES, Screen};

pub const KEY: &str = "panel:row:game.layout";
fn choices(p: &Panel, screen: Screen) -> Vec<(String, Value)> {
    let field = if screen == Screen::Saved {
        "layouts"
    } else {
        "templates"
    };
    let mut list = vec![(tr("Default").into(), Value::Null)];
    list.extend(
        p.layouts[field]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| Some((v["name"].as_str()?.into(), v["id"].clone()))),
    );
    list
}

pub fn entries(p: &Panel, e: &Editor) -> Vec<(String, String, String)> {
    let mut rows = vec![];
    let mut add = |key: &str, label: &str, value: String| {
        rows.push((format!("panel:editor:{key}"), label.into(), value))
    };
    match e.screen {
        Screen::Main => {
            for (i, (_, name)) in FAMILIES.iter().enumerate() {
                add(&format!("family:{i}"), tr(name), String::new())
            }
            add(
                "saved",
                tr("Layout"),
                model::active_name(&p.layouts, e.family),
            );
            add("template", tr("Start from"), String::new());
            for (i, (label, source)) in model::controls(e.family).into_iter().enumerate() {
                add(&format!("control:{i}"), &label, e.summary(&source))
            }
        }
        Screen::Binding => {
            for (key, label, value) in e.fields() {
                add(key, label, value)
            }
        }
        screen => {
            let choices = if screen == Screen::Action {
                e.choices()
            } else {
                choices(p, screen)
            };
            for (i, (name, _)) in choices.into_iter().enumerate() {
                add(&format!("pick:{i}"), &name, String::new())
            }
        }
    }
    rows
}
/// The place in the list of what the open control does.
fn chosen(e: &Editor) -> Option<usize> {
    let source = e.source();
    let action = e.binding(&source).map_or(&Value::Null, |b| &b["action"]);
    e.choices().iter().position(|(_, value)| value == action)
}
fn target(app: &mut App, key: &str) {
    app.focus.focus(format!("panel:editor:{key}"))
}
pub fn step(app: &mut App, d: Direction) -> Task<Message> {
    let Some(p) = &app.panel else {
        return Task::none();
    };
    let Some(e) = &p.editor else {
        return Task::none();
    };
    let rows = entries(p, e);
    let Some(at) = rows
        .iter()
        .position(|(k, _, _)| app.focus.focused.as_ref() == Some(k))
    else {
        return Task::none();
    };
    if e.screen == Screen::Binding
        && let Some(by) = ui::steps(d)
    {
        let field = rows[at].0.trim_start_matches("panel:editor:");
        let instance = p.instance;
        let req = app.panel.as_mut().unwrap().adjust_layout(field, by);
        return run_panel(instance, req);
    }
    let main = e.screen == Screen::Main;
    let rail = main && at < FAMILIES.len();
    let start = if main && !rail { FAMILIES.len() } else { 0 };
    let end = if rail { FAMILIES.len() } else { rows.len() };
    let next = match d {
        Direction::Right if rail => FAMILIES.len(),
        Direction::Left if main && !rail => e.family,
        Direction::Up => at.saturating_sub(1).max(start),
        Direction::Down => (at + 1).min(end - 1),
        _ => at,
    };
    let key = rows[next].0.clone();
    if rail && next != at && next < FAMILIES.len() {
        app.focus.focus(key.clone());
        return press(app, &key);
    }
    app.focus.focus(key);
    Task::none()
}

pub fn back(app: &mut App) {
    let Some(p) = &mut app.panel else { return };
    let Some(e) = &mut p.editor else { return };
    match e.screen {
        Screen::Main => {
            if e.busy {
                e.closing = true
            } else {
                p.editor = None;
                app.focus.focus(KEY)
            }
        }
        Screen::Binding => {
            if let Some(d) = e.direction.take() {
                e.layer = None;
                target(app, model::DIRECTIONS[d]);
                return;
            }
            let i = e.control;
            e.screen = Screen::Main;
            target(app, &format!("control:{i}"))
        }
        Screen::Action => {
            e.screen = Screen::Binding;
            target(app, "does")
        }
        screen => {
            e.screen = Screen::Main;
            target(
                app,
                if screen == Screen::Template {
                    "template"
                } else {
                    "saved"
                },
            )
        }
    }
}

pub fn press(app: &mut App, key: &str) -> Task<Message> {
    let Some(p) = &mut app.panel else {
        return Task::none();
    };
    let instance = p.instance;
    if key == KEY && p.editor.is_none() && p.layouts["layouts"].is_array() {
        let req = p.family(0);
        target(app, "family:0");
        return run_panel(instance, req);
    }
    let Some(e) = &mut p.editor else {
        return Task::none();
    };
    let Some(rest) = key.strip_prefix("panel:editor:") else {
        return Task::none();
    };
    if rest == "close" {
        // The X leaves from any page.
        e.screen = Screen::Main;
        back(app);
        return Task::none();
    }
    if e.busy {
        return Task::none();
    }
    let index = |prefix: &str| {
        rest.strip_prefix(prefix)
            .and_then(|id| id.parse::<usize>().ok())
    };
    if let Some(i) = index("family:").filter(|&i| i < FAMILIES.len()) {
        return run_panel(instance, p.family(i));
    }
    if let Some(i) = index("control:").filter(|&i| i < model::controls(e.family).len()) {
        e.control = i;
        e.direction = None;
        e.layer = None;
        e.screen = Screen::Binding;
        let key = e.fields()[0].0;
        target(app, key);
        return Task::none();
    }
    if e.screen == Screen::Binding && rest != "does" {
        if let Some(d) = model::DIRECTIONS.iter().position(|s| *s == rest) {
            e.direction = Some(d);
            e.layer = None;
            target(app, "does");
            return Task::none();
        }
        return run_panel(instance, p.adjust_layout(rest, 1));
    }
    if let Some(i) = index("pick:") {
        let screen = e.screen;
        let options = if screen == Screen::Action {
            e.choices()
        } else {
            choices(p, screen)
        };
        let Some((_, value)) = options.into_iter().nth(i) else {
            return Task::none();
        };
        let requests = match screen {
            Screen::Action => p.bind(value, None),
            Screen::Template => p.template(value),
            Screen::Saved => p.select_layout(value),
            _ => return Task::none(),
        };
        back(app);
        return run_panel(instance, requests);
    }
    e.screen = match rest {
        "does" => Screen::Action,
        "saved" => Screen::Saved,
        "template" => Screen::Template,
        _ => return Task::none(),
    };
    // The list of actions opens at the one the control has.
    let at = if e.screen == Screen::Action {
        chosen(e).unwrap_or_default()
    } else {
        0
    };
    target(app, &format!("pick:{at}"));
    Task::none()
}

/// The window at its page; the actions of a control are a list at its row.
pub(super) fn sheet(p: &Panel) -> Option<Sheet> {
    let e = p.editor.as_ref()?;
    let row = |(key, label, value): (String, String, String), opens| {
        let value = if opens {
            Shown::Opens(value)
        } else {
            Shown::Plain(value)
        };
        Part::row(key, label, value)
    };
    let body = match e.screen {
        Screen::Main => {
            let mut rows = entries(p, e);
            let rest = rows.split_off(FAMILIES.len());
            vec![Part::Beside(
                rows.into_iter().map(|r| row(r, false)).collect(),
                rest.into_iter().map(|r| row(r, true)).collect(),
            )]
        }
        Screen::Binding | Screen::Action => {
            let control = match e.direction {
                Some(i) => [tr("Up"), tr("Down"), tr("Left"), tr("Right")][i].to_owned(),
                None => model::controls(e.family)[e.control].0.clone(),
            };
            let fields = e.fields().into_iter().map(|(key, label, value)| {
                Part::row(format!("panel:editor:{key}"), label, Shown::Step(value))
            });
            std::iter::once(Part::Line(control)).chain(fields).collect()
        }
        _ => entries(p, e).into_iter().map(|r| row(r, false)).collect(),
    };
    let list = (e.screen == Screen::Action).then(|| List {
        of: "panel:editor:does",
        name: tr("Controller layout").into(),
        chosen: chosen(e).map_or_else(String::new, |i| format!("panel:editor:pick:{i}")),
        options: entries(p, e)
            .into_iter()
            .map(|(key, label, _)| (key, label, true))
            .collect(),
    });
    Some(Sheet {
        title: tr("Controller layout").into(),
        body,
        error: e.error.clone(),
        close: Some("panel:editor:close"),
        list,
        ..Default::default()
    })
}
