//! Reset Windows setup and the installer. Operations stay on the host.
use super::*;
use crate::i18n::{tr, tr_with};
use crate::state::dialogs::Choice;
use game_panel::installer;
use game_panel::maintenance::Review;
use iced::widget::column;

const PREFIX: &str = "panel:env:";
pub fn adjust(app: &mut App, key: &str, d: i32) -> Task<Message> {
    let Some(p) = &mut app.panel else {
        return Task::none();
    };
    let m = &mut p.maintenance;
    if m.busy || m.review.is_some() || m.installer.is_none() || !m.session.is_null() {
        return Task::none();
    }
    if let Some(disc) = key
        .strip_prefix("disc-file:")
        .and_then(|v| v.parse::<usize>().ok())
        .and_then(|i| m.discs.get(i))
    {
        let mut opts = vec![""];
        opts.extend(installer::disc_files(disc));
        let at = opts
            .iter()
            .position(|path| Some(*path) == m.installer.as_deref())
            .unwrap_or_default();
        m.installer = Some(opts[(at as i32 + d).rem_euclid(opts.len() as i32) as usize].into())
    }
    Task::none()
}
pub(crate) fn disc_label(m: &game_panel::maintenance::Maintenance, disc: &Value) -> String {
    installer::disc_files(disc)
        .into_iter()
        .find(|v| Some(*v) == m.installer.as_deref())
        .map(|file| {
            file.trim_start_matches(disc["mountPath"].as_str().unwrap_or_default())
                .trim_start_matches('/')
                .into()
        })
        .unwrap_or_else(|| tr("Choose installer").into())
}
/// The panel's row for a new Windows setup.
pub fn reset_key(p: &Panel) -> Option<&'static str> {
    let offered = !p.running && p.maintenance.has_environment();
    offered.then_some("panel:env:reset")
}
/// The form's text boxes by the end of their focus keys, without the arguments.
fn boxes(m: &game_panel::maintenance::Maintenance) -> Vec<(&'static str, &'static str, &str)> {
    let r = &m.registration;
    let mut boxes = vec![];
    if m.session.is_null() {
        let file = m.installer.as_deref().unwrap_or_default();
        boxes.push(("source", tr("Installer"), file));
    } else if editable(m) {
        boxes.push(("executable", tr("Game file"), &r.executable));
        boxes.push(("cwd", tr("Working folder"), &r.cwd));
    }
    boxes
}
/// The form takes typing: before the installer runs, and once it left a game to choose.
fn editable(m: &game_panel::maintenance::Maintenance) -> bool {
    m.session.is_null() || installer::awaiting(&m.session)
}
/// The installer's boxes, for the on-screen keyboard.
pub(super) fn text_field(app: &App, key: &str) -> Option<crate::osk::Field> {
    let m = &app.panel.as_ref()?.maintenance;
    let id = key.strip_prefix(PREFIX)?;
    if m.busy || m.installer.is_none() || m.review.is_some() {
        return None;
    }
    let lines = id == "args" && installer::awaiting(&m.session);
    let (id, value) = if lines {
        ("args", m.registration.arguments.text())
    } else {
        let (id, _, value) = boxes(m).into_iter().find(|entry| entry.0 == id)?;
        (id, value.to_owned())
    };
    Some(crate::osk::Field {
        value,
        secure: false,
        lines,
        input: Box::new(move |v| Message::Game(Msg::Installer(Edit::Input(id, v)))),
        submit: None,
    })
}
pub fn active(p: &Panel) -> bool {
    p.maintenance.review.is_some() || p.maintenance.installer.is_some()
}
pub fn back(app: &mut App) -> bool {
    let Some(p) = &mut app.panel else {
        return false;
    };
    if let Some(review) = p.maintenance.review.take() {
        let id = match review {
            Review::Reset => "reset",
            Review::Mount(_) | Review::Unmount(_) => "disc",
        };
        app.focus.focus(format!("panel:env:{id}"));
        return true;
    }
    if p.maintenance.installer.take().is_some() {
        p.maintenance.epoch = p.maintenance.epoch.wrapping_add(1);
        p.maintenance.session = Value::Null;
        p.maintenance.busy = false;
        app.focus.focus("panel:act:patch");
        return true;
    }
    false
}
pub fn action(app: &mut App, key: &str) -> Task<Message> {
    let Some(g) = current(app).cloned() else {
        return Task::none();
    };
    if key.starts_with("disc-file:") {
        return adjust(app, key, 1);
    }
    if key == "dismiss" {
        back(app);
        return Task::none();
    }
    let Some(p) = &mut app.panel else {
        return Task::none();
    };
    if p.tab != Tab::Maintenance || !p.own {
        return Task::none();
    }
    if ["source", "executable", "cwd", "args"].contains(&key) {
        return iced::widget::operation::focus(format!("panel:env:{key}"));
    }
    let m = &mut p.maintenance;
    if let Some(i) = key
        .strip_prefix("resume:")
        .and_then(|v| v.parse::<usize>().ok())
    {
        if m.installer.is_some()
            && m.session.is_null()
            && let Some(session) = m.registration.sessions.get(i)
        {
            m.session = session.clone();
            app.focus.focus(if m.session["state"] == "running" {
                "panel:env:media"
            } else {
                "panel:env:choose-executable"
            })
        }
        return Task::none();
    }
    if let Some(id) = key.strip_prefix("unmount:")
        && m.discs.as_array().is_some_and(|list| {
            list.iter()
                .any(|d| d["mountId"] == id && d["canUnmount"] == true)
        })
    {
        m.review = Some(Review::Unmount(id.into()));
        app.focus.focus("panel:env:confirm");
        return Task::none();
    }
    if key == "reset" {
        m.review(key);
        if m.review.is_some() {
            app.focus.focus("panel:env:dismiss")
        }
        return Task::none();
    }
    let calls = m.execute(key, &g);
    if !calls.is_empty() && matches!(key, "confirm" | "start-installer") {
        app.focus.focused = None
    }
    if key == "patch" && m.installer.is_some() {
        app.focus.focus("panel:env:disc")
    }
    run_panel(p.instance, calls)
}
pub fn view<'a>(app: &App, panel: &Panel, p: Palette) -> Element<'a, Message> {
    let m = &panel.maintenance;
    let mut out = column![];
    if let Some(err) = &m.error {
        out = out.push(crate::accessibility::alert(
            text(err.clone()).size(tokens::TYPE_12).color(p.danger),
            || err.clone(),
        ))
    }
    let Some(key) = reset_key(panel) else {
        return out.into();
    };
    let press = (!m.busy).then(|| press_msg(key));
    let words = tr("Reset Windows setup").to_owned();
    let look = Look::Secondary;
    let reset = ui::button::action(words, None, look, lit(app, key), p, press);
    out.push(hot(reset, key)).into()
}

pub(super) fn sheet(panel: &Panel) -> Option<Sheet> {
    let m = &panel.maintenance;
    let blocked = m.busy || panel.running;
    let act = |key, label: &str| Choice {
        waits: blocked,
        ..choice(key, label)
    };
    let Some(review) = &m.review else {
        m.installer.as_ref()?;
        return Some(installer_sheet(m, blocked, act));
    };
    let cancel = choice("dismiss", tr("Cancel"));
    let (title, answers) = match review {
        Review::Reset => (
            tr("Reset Windows setup?").into(),
            answers(cancel, Some(act("confirm", tr("Reset"))), None),
        ),
        Review::Mount(path) => (
            mount_question(path),
            answers(cancel, None, Some(act("confirm", tr("Open disc")))),
        ),
        Review::Unmount(_) => (
            tr("Close this disc?").into(),
            answers(cancel, None, Some(act("confirm", tr("Close disc")))),
        ),
    };
    let detail = tr("Saves are kept. Changes made inside the setup are lost.");
    let detail = Part::Status(detail.into());
    let resets = matches!(review, Review::Reset);
    Some(Sheet {
        title,
        body: resets.then_some(detail).into_iter().collect(),
        answers,
        prefix: PREFIX,
        ..Default::default()
    })
}

fn mount_question(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or_default();
    tr_with("Open {name} and choose its installer?", &[("name", &name)])
}

#[test]
fn mount_review_names_only_the_selected_image() {
    assert_eq!(
        mount_question("/fixture/folder/disc.iso"),
        "Open disc.iso and choose its installer?"
    );
}

/// What installs a game, from the choice of its file to the game it left.
fn installer_sheet(
    m: &game_panel::maintenance::Maintenance,
    blocked: bool,
    act: impl Fn(&'static str, &str) -> Choice,
) -> Sheet {
    let r = &m.registration;
    let button = |id: &str, label: &str| Part::Button {
        key: format!("{PREFIX}{id}"),
        label: label.into(),
        icon: None,
        look: Look::Secondary,
        press: Press::waits(blocked),
    };
    // It ends the setup that runs.
    let stop = |label: &str| Part::Button {
        key: format!("{PREFIX}stop-installer"),
        label: label.into(),
        icon: None,
        look: Look::Danger,
        press: Press::waits(blocked),
    };
    let waits = installer::awaiting(&m.session);
    let mut fields: Vec<_> = boxes(m)
        .into_iter()
        .map(|(id, label, value)| Part::field(format!("{PREFIX}{id}"), label, value))
        .collect();
    let mut body = vec![];
    let mut main = None;
    if m.session.is_null() {
        for (i, session) in r.sessions.iter().enumerate() {
            let source = session["source"].as_str().unwrap_or_default();
            let name = source.rsplit('/').next().unwrap_or_default();
            let label = tr_with("Resume {name}", &[("name", &name)]);
            body.push(button(&format!("resume:{i}"), &label));
        }
        for (index, disc) in m.discs.as_array().into_iter().flatten().enumerate() {
            if !installer::disc_files(disc).is_empty() {
                let name = disc_label(m, disc);
                let label = tr_with("Installer on disc: {name}", &[("name", &name)]);
                body.push(button(&format!("disc-file:{index}"), &label));
            }
            if disc["canUnmount"] == true
                && let Some(id) = disc["mountId"].as_str()
            {
                body.push(button(&format!("unmount:{id}"), tr("Close disc")));
            }
        }
        body.append(&mut fields);
        body.push(button("disc", tr("Open disc")));
        body.push(button("installer-file", tr("Choose file")));
        let ready = m.installer.as_deref().is_some_and(installer::installer);
        main = Some(("start-installer", tr("Run installer"), ready));
    } else {
        body.push(Part::Status(installer::session_label(&m.session).into()));
        let runner = m.session["runner"]["name"].as_str();
        body.extend(runner.map(|name| Part::Line(name.into())));
        if waits {
            body.append(&mut fields);
            body.push(Part::Lines {
                key: "panel:env:args",
                label: tr("Arguments").into(),
                text: r.arguments.clone(),
                high: tokens::ROW_HEIGHT,
                act: |a| Message::Game(Msg::Installer(Edit::Args(a))),
            });
            body.push(button("choose-executable", tr("Choose game file")));
            body.push(stop(tr("Cancel")));
            main = Some(("finish", tr("Save"), r.valid(&m.session)));
        } else if !r.drive.is_empty() {
            body.push(Part::Line(r.drive.clone()));
        }
        if m.session["state"] == "running" {
            body.push(button("media", tr("Choose disc or file")));
            body.push(stop(tr("Cancel installer")));
        }
    }
    let main = main.map(|(key, label, ready)| Choice {
        locked: !ready,
        ..act(key, label)
    });
    // What was chosen or typed is lost when the window closes; an installer that runs is not.
    let chosen = if m.session.is_null() {
        m.installer.as_ref().is_some_and(|file| !file.is_empty())
    } else {
        waits && !r.executable.is_empty()
    };
    Sheet {
        title: tr("Run installer").into(),
        body,
        error: m.error.clone(),
        answers: answers(choice("dismiss", tr("Back")), None, main),
        prefix: PREFIX,
        close: Some("panel:env:dismiss"),
        asks: chosen,
        hold: if chosen || !m.session.is_null() {
            Hold::Loses
        } else {
            Hold::Free
        },
        ..Default::default()
    }
}

#[derive(Clone)]
pub enum Edit {
    Input(&'static str, String),
    Args(iced::widget::text_editor::Action),
}
impl std::fmt::Debug for Edit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Installer edit")
    }
}
pub fn edit(app: &mut App, edit: Edit) {
    let Some(panel) = &mut app.panel else { return };
    let m = &mut panel.maintenance;
    if m.busy || m.installer.is_none() || m.review.is_some() {
        return;
    }
    let field = match edit {
        Edit::Input("source", path) if m.session.is_null() => {
            m.installer = Some(path);
            "source"
        }
        Edit::Input(id, v) if installer::awaiting(&m.session) => {
            match id {
                "executable" => m.registration.executable = v,
                "cwd" => m.registration.cwd = v,
                "args" => m.registration.arguments = ui::field::typed(&v),
                _ => return,
            }
            id
        }
        Edit::Args(action) if installer::awaiting(&m.session) => {
            m.registration.arguments.perform(action);
            "args"
        }
        _ => return,
    };
    app.focus.focus(format!("panel:env:{field}"))
}

#[test]
fn maintenance_offers_only_reset_once_the_game_has_a_windows_setup() {
    let game = Game {
        id: "g".into(),
        host_id: "local".into(),
        source: "local".into(),
        title: "G".into(),
        raw: json!({}),
        online: true,
    };
    let (mut panel, _) = Panel::open(&game, &json!({}));
    assert!(reset_key(&panel).is_none());
    let mut env = game_panel::environment::Environment::default();
    env.settings = json!({"environmentId":"a"});
    panel.maintenance.refresh(&env);
    assert_eq!(reset_key(&panel), Some("panel:env:reset"));
    panel.running = true;
    assert!(reset_key(&panel).is_none());
}
