//! InstallationImport.svelte. The host owns the job. Only the open panel
//! retains the folder picker answers and a pending submission.
use super::*;
use crate::i18n::tr;

pub(super) fn label() -> &'static str {
    tr("Import a copy into MyGS")
}
const OPEN: &str = "panel:act:import";
const SOURCE: &str = "panel:copy:source";
const LOCATION: &str = "panel:copy:location";
const RESET: &str = "panel:copy:reset";
const SUBMIT: &str = "panel:copy:submit";
const CANCEL: &str = "panel:copy:cancel";

pub(super) fn available(app: &App, game: &Game) -> bool {
    game.host_id == "local"
        && !app.game.uninstalling.contains(&game.key())
        && app.library.local_available
        && app
            .game
            .store_of(game)
            .is_some_and(|s| crate::state::game_page::supports(s, "import"))
        && app.panel.as_ref().is_some_and(|p| {
            p.game == game.key()
                && p.page["source"]["kind"] == "store"
                && !p.page["sections"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(game_panel::fields::items)
                    .any(|item| item["id"] == "import.status")
        })
}

pub(super) fn close(app: &mut App) -> bool {
    let Some(panel) = &mut app.panel else {
        return false;
    };
    let Some(copy) = &panel.copy else {
        return false;
    };
    if !copy.busy {
        panel.copy = None;
        app.focus.focus(OPEN);
    }
    true
}

fn payload(app: &App) -> Option<Value> {
    let game = current(app)?;
    let copy = app.panel.as_ref()?.copy.as_ref()?;
    if copy.busy || copy.source.is_empty() || !available(app, game) {
        return None;
    }
    let store = app.game.store_of(game)?;
    let mut args = json!({"store":store["identity"]["id"].as_str()?,"game":crate::state::game_page::store_game_id(game)?,"source":copy.source});
    if !copy.location.is_empty() {
        args["location"] = json!(copy.location);
    }
    Some(args)
}

pub(super) fn press(app: &mut App, key: &str) -> Task<Message> {
    if key == OPEN
        && current(app).is_some_and(|g| available(app, g))
        && let Some(p) = &mut app.panel
        && p.copy.is_none()
        && p.tab == Tab::Maintenance
    {
        p.copy = Some(Default::default());
        app.focus.focus(SOURCE);
        return Task::none();
    }
    if key == CANCEL {
        close(app);
        return Task::none();
    }
    let request = match key {
        SOURCE | LOCATION => Some(("app.pick-file", json!({"mode":"folder"}))),
        SUBMIT => payload(app).map(|args| ("store.import", args)),
        _ => None,
    };
    let Some(panel) = &mut app.panel else {
        return Task::none();
    };
    let instance = panel.instance;
    let Some(copy) = &mut panel.copy else {
        return Task::none();
    };
    if copy.busy {
        return Task::none();
    }
    if key == RESET {
        copy.location.clear();
        app.focus.focus(LOCATION);
    }
    let Some((op, args)) = request else {
        return Task::none();
    };
    copy.busy = true;
    copy.error = None;
    let action = match key {
        SOURCE => SOURCE,
        LOCATION => LOCATION,
        _ => SUBMIT,
    };
    Task::perform(bridge::call(op, args), move |v| {
        Message::Game(Msg::CopyReply(instance, action, v))
    })
}

pub(super) fn reply(
    app: &mut App,
    instance: u64,
    key: &str,
    reply: Result<Value, Value>,
) -> Task<Message> {
    let Some(panel) = app.panel.as_mut().filter(|p| p.instance == instance) else {
        return Task::none();
    };
    let Some(copy) = panel.copy.as_mut().filter(|v| v.busy) else {
        return Task::none();
    };
    copy.busy = false;
    match reply {
        Ok(_) if key == SUBMIT => {
            let args = json!({"hostId":"local","game":panel.game_id});
            close(app);
            return run_panel(instance, vec![(PanelThen::Page, "page.get", args)]);
        }
        Ok(v) => {
            if let Some(path) = v["path"].as_str().filter(|s| !s.is_empty()) {
                if key == SOURCE {
                    copy.source = path.into()
                } else {
                    copy.location = path.into()
                }
            }
            app.focus.focus(key.to_owned());
        }
        Err(error) => {
            let code = error["code"]
                .as_str()
                .filter(|s| {
                    s.len() <= 80
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                })
                .unwrap_or("unclassified");
            mygs_library::log::line("native", &format!("installation import failed: {code}"));
            copy.error = Some(match code {
                "not-enough-space" => tr("Not enough space"),
                _ if key == SUBMIT => tr("Could not import this copy"),
                _ => tr("Could not choose a folder"),
            });
        }
    }
    Task::none()
}

pub(super) fn sheet(copy: &game_panel::CopyDraft) -> Sheet {
    let folder = |key: &str, label: &str, path: &str, empty: &str| {
        let last = path.rsplit('/').find(|v| !v.is_empty());
        let name = if path.is_empty() {
            empty
        } else {
            last.unwrap_or(tr("Root folder"))
        };
        let custom = key == LOCATION && !path.is_empty();
        Part::Row {
            key: key.into(),
            label: label.into(),
            value: Shown::Opens(name.into()),
            tag: custom.then_some(tr("Custom")),
            reset: custom.then_some(RESET),
        }
    };
    let mut submit = choice(SUBMIT, tr("Copy and verify"));
    submit.locked = copy.source.is_empty();
    let chosen = !copy.source.is_empty() || !copy.location.is_empty();
    let from = tr("Existing game folder");
    let to = tr("Destination library");
    Sheet {
        title: label().into(),
        body: vec![
            folder(SOURCE, from, &copy.source, tr("Choose folder")),
            folder(LOCATION, to, &copy.location, tr("Default library")),
        ],
        error: copy.error.map(str::to_owned),
        answers: answers(choice(CANCEL, tr("Cancel")), None, Some(submit)),
        hold: if copy.busy {
            Hold::Runs
        } else if chosen {
            Hold::Loses
        } else {
            Hold::Free
        },
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn import_requires_a_local_store_folder_and_current_panel() {
        let mut app = super::super::tests::app_with(
            json!([{"id":"one","title":"Game","source":"test","source_id":"42"}]),
        );
        let _ = app.update(Message::Library(crate::views::library::Msg::Open(
            "local:one".into(),
        )));
        let _ = open_panel(&mut app);
        let panel = app.panel.as_mut().unwrap();
        panel.tab = Tab::Maintenance;
        panel.page = json!({"source":{"kind":"store"},"sections":[]});
        let instance = panel.instance;
        assert!(!available(&app, current(&app).unwrap()));
        app.game.stores = vec![
            json!({"source":"test","identity":{"id":"fixture"},"capabilities":{"supported":["import"]}}),
        ];
        let _ = press(&mut app, OPEN);
        assert_eq!(app.focus.focused.as_deref(), Some(SOURCE));
        assert!(payload(&app).is_none());
        let _ = press(&mut app, SOURCE);
        let _ = reply(
            &mut app,
            instance + 1,
            SOURCE,
            Ok(json!({"path":"/fixture/stale"})),
        );
        assert!(payload(&app).is_none());
        let _ = reply(
            &mut app,
            instance,
            SOURCE,
            Ok(json!({"path":"/fixture/game"})),
        );
        assert_eq!(
            payload(&app),
            Some(json!({"store":"fixture","game":"42","source":"/fixture/game"}))
        );
        let _ = press(&mut app, SUBMIT);
        assert!(payload(&app).is_none());
        let _ = reply(&mut app, instance, SUBMIT, Ok(json!({})));
        assert!(app.panel.as_ref().unwrap().copy.is_none());
        assert_eq!(app.focus.focused.as_deref(), Some(OPEN));
        app.panel.as_mut().unwrap().page["sections"] = json!([{"items":[{"id":"import.status"}]}]);
        assert!(!available(&app, current(&app).unwrap()));
    }
}
