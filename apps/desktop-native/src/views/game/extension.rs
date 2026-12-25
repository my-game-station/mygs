//! An advertised launcher button starts the extension's launcher game.
use super::*;
use crate::i18n::tr;

fn advertised<'a>(app: &'a App, key: &str) -> Option<(String, Value, &'a Value)> {
    let name = key.strip_prefix("settings:page:")?;
    let detail = app.settings_page.pages.detail.as_ref()?;
    let item = detail.item(name)?;
    if item["kind"] != "button"
        || item["launch"] != true
        || item["remote"] == true
        || !item["disabled_reason"].is_null()
        || app.settings_page.category != Some("Extensions")
    {
        return None;
    }
    let id = detail.page["launcher_game"]
        .as_str()
        .filter(|id| !id.is_empty())?;
    let action = item["id"].as_str().filter(|id| !id.is_empty())?;
    Some((
        detail.id.clone(),
        json!({
            "hostId":"local", "gameId":id, "resume":false, "launchAction":action,
        }),
        item,
    ))
}

pub fn activate(app: &mut App, key: &str) -> Option<Task<Message>> {
    let (extension, payload, item) = advertised(app, key)?;
    if app.game.busy || !app.route.modal.is_empty() {
        return Some(Task::none());
    }
    let danger = item["danger"] == true;
    let detail = item["confirm"].as_str();
    if danger || detail.is_some() {
        let dialog = Dialog::ExtensionLauncher {
            key: key.into(),
            extension,
            payload,
            label: item["label"].as_str().unwrap_or(tr("Launch")).into(),
            detail: detail.unwrap_or_default().into(),
            danger,
        };
        app.focus.focus(key.to_owned());
        dialogs_view::open(app, dialog);
        return Some(Task::none());
    }
    app.focus.focus(key.to_owned());
    Some(launch(app, payload))
}

pub fn confirmed(app: &mut App, key: &str, extension: &str, payload: &Value) -> Task<Message> {
    if app.game.busy
        || !advertised(app, key)
            .is_some_and(|(id, current, _)| id == extension && &current == payload)
    {
        return Task::none();
    }
    launch(app, payload.clone())
}

fn launch(app: &mut App, payload: Value) -> Task<Message> {
    app.game.busy = true;
    run(vec![Request {
        then: Then::ExtensionLaunch,
        op: "receiver.start",
        payload,
    }])
}

#[test]
fn launcher_confirmation_checks_the_advertised_target_after_review() {
    use crate::state::settings_pages::Then as PageThen;
    let mut app = App::default();
    app.settings_page.category = Some("Extensions");
    app.settings_page
        .pages
        .press("Extensions", "extension:demo");
    let key = "settings:page:extension-field:0:0";
    let load = |app: &mut App, game| {
        app.settings_page.pages.reply(PageThen::Detail("demo".into(), false), Ok(json!({
            "launcher_game":game,"sections":[{"items":[
                {"kind":"button","id":"launch","label":"Open launcher","launch":true,"confirm":"Open now?"}
            ]}]
        })));
    };
    load(&mut app, "demo:launcher");
    let _ = activate(&mut app, key).expect("launcher");
    assert!(!app.game.busy);
    let Some(Dialog::ExtensionLauncher {
        extension, payload, ..
    }) = app.dialogs.open.clone()
    else {
        panic!("launcher confirmation expected");
    };
    load(&mut app, "demo:other");
    let _ = confirmed(&mut app, key, &extension, &payload);
    assert!(!app.game.busy);
    load(&mut app, "demo:launcher");
    let _ = confirmed(&mut app, key, &extension, &payload);
    assert!(app.game.busy);
}
