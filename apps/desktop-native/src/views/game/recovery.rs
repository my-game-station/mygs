use super::*;
use crate::i18n::{tr, tr_with};
use crate::state::dialogs::Choice;

pub const RUNTIME: &str = "runtime-recovery";
/// Its main action, by key: it tries another version, downloads one or looks for one.
pub(crate) fn action(app: &App) -> Option<(&'static str, String)> {
    let r = &app.game.recovery;
    let choice = app.game.launch.as_ref().and_then(|l| l.choice.as_ref());
    if let Some(alt) = choice.and_then(|c| c.actions.iter().find(|a| a.id == "runtime-try")) {
        return Some(("try", alt.label.clone()));
    }
    if r.job.is_some() {
        return None;
    }
    let word = |of: &Value| of.as_str().unwrap_or_default().to_owned();
    Some(match &r.suggestion {
        Some(v) => (
            "download",
            tr_with(
                "Download {name} {version}",
                &[
                    ("name", &word(&v["name"])),
                    ("version", &word(&v["version"])),
                ],
            ),
        ),
        None if app.game.busy => ("find", tr("Checking releases…").into()),
        None => ("find", tr("Find another release").into()),
    })
}
pub(super) fn close(app: &mut App) {
    app.route.modal.clear();
    app.route.focus_before = None;
    if app.route.on_shelf() {
        crate::views::library::restore_focus(app);
    } else {
        app.focus.focus("game:choice:runtime-more");
    }
    app.game.recovery.details = false;
}

pub(super) fn handle(app: &mut App, key: &str) -> Task<Message> {
    if key == "runtime:back" {
        close(app);
        return Task::none();
    }
    if key == "runtime:details" {
        app.game.recovery.details = !app.game.recovery.details;
        return Task::none();
    }
    if app.game.busy {
        return Task::none();
    }
    let Some(id) = app.game.launch.as_ref().map(|l| l.game.clone()) else {
        return Task::none();
    };
    let r = &mut app.game.recovery;
    match key {
        "runtime:try" => {
            close(app);
            return choose(app, "runtime-try");
        }
        "runtime:find" => {
            app.game.busy = true;
            return run(vec![Request {
                op: "compatibility.runtime-suggestion",
                then: Then::Suggestion(id),
                payload: json!({"family":r.family,"failedVersion":r.version}),
            }]);
        }
        "runtime:download" => {
            if let Some(v) = &r.suggestion {
                app.game.busy = true;
                return run(vec![Request {
                    op: "compatibility.runtime-install",
                    then: Then::InstallTool(id),
                    payload: json!({"kind":v["kind"],"version":v["version"]}),
                }]);
            }
        }
        _ => {}
    }
    Task::none()
}
pub(super) fn choose(app: &mut App, id: &str) -> Task<Message> {
    if app.game.busy
        || !app.game.launch.as_ref().is_some_and(|l| {
            Some(&l.game) == app.route.selected.as_ref()
                && l.choice
                    .as_ref()
                    .is_some_and(|c| c.actions.iter().any(|a| a.id == id))
        })
    {
        return Task::none();
    }
    if id == "runtime-more" {
        app.route.open_modal(RUNTIME, app.focus.focused.clone());
        let first = action(app).map_or("back", |(key, _)| key);
        app.focus.focus(format!("runtime:{first}"));
        return Task::none();
    }
    if id == "resolve" {
        match app.game.recovery.requirement {
            Some("environment") => {
                app.game.launch = None;
                let task = open_panel(app);
                if let Some(panel) = &mut app.panel {
                    panel.initial = false;
                    panel.tab = Tab::Maintenance;
                    app.focus.focus(Tab::Maintenance.key())
                }
                return task;
            }
            Some("signin") => {
                app.game.launch = None;
                return crate::views::settings::accounts::show(app);
            }
            Some("runtime") => return run(app.game.choose(id, app.display)),
            _ => return Task::none(),
        }
    }
    let requests = app.game.choose(id, app.display);
    if !app.game.busy || app.game.launch.as_ref().is_some_and(|l| l.choice.is_none()) {
        focus_next(app)
    }
    run(requests)
}

pub(super) fn sheet(app: &App) -> Sheet {
    let r = &app.game.recovery;
    let choices = app.game.launch.as_ref().and_then(|l| l.choice.as_ref());
    let mut lines: Vec<String> = choices.map(|c| c.title.clone()).into_iter().collect();
    if r.details {
        lines.push(tr("Each try uses the selected version once.").into());
    }
    let action = action(app).map(|(key, label)| Choice {
        waits: app.game.busy,
        ..choice(key, &label)
    });
    if r.downloaded && action.as_ref().is_some_and(|a| a.key == "try") {
        lines.push(tr("Download complete. Choose Try to start a separate attempt.").into());
    }
    let mut body: Vec<_> = lines.into_iter().map(Part::Line).collect();
    if r.job.is_some() {
        let words = r.job_message.clone();
        let words = words.unwrap_or_else(|| tr("Download queued").into());
        body.push(Part::Status(words));
    }
    let mut answers = answers(choice("back", tr("Cancel")), None, action);
    answers.insert(1, choice("details", tr("Details")));
    Sheet {
        title: tr("Game needs attention").into(),
        body,
        error: r.error.clone(),
        answers,
        prefix: "runtime:",
        hold: if r.job.is_some() {
            Hold::Loses
        } else {
            Hold::Free
        },
        ..Default::default()
    }
}
