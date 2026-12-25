//! Extension updates, adding one MyGS already has, and the licence dialog from About.
use super::*;
use crate::state::settings_pages::Then as Page;
use crate::state::stores;
use crate::views::dialogs::app as dialogs;

const UPDATE: &str = "settings:page:ext:update";
const SKIP: &str = "settings:page:ext:skip";
const VERSION: &str = "settings:page:ext:version";

fn told(app: &mut App, then: Page, value: Value) {
    let _ = app.update(Message::Settings(Msg::Reply(Then::Page(then), Ok(value))));
}
fn pad(app: &mut App, action: &'static str) -> String {
    let _ = app.update(Message::Navigate(InputMode::Controller, action));
    app.focus.focused.clone().unwrap_or_default()
}
fn click(app: &mut App, key: &str) {
    let _ = app.update(Message::Settings(Msg::Press(key.into())));
}
fn releases(update: Value) -> Value {
    json!({"channel": "stable", "channels": [{"id": "stable", "name": "Stable", "default": true}],
        "update": update, "releases": [
            {"tag": "v2", "version": "2", "channel": "stable", "installable": true},
            {"tag": "v1", "version": "1", "channel": "stable", "installable": true}]})
}
/// Settings › Extensions on the page of an extension that has version 2 waiting.
fn waiting() -> App {
    let mut app = app();
    let _ = choose(&mut app, "Extensions");
    let one = json!({"id": "one", "version": "1", "name": "One", "roles": ["emulator"]});
    told(
        &mut app,
        Page::Loaded("Extensions"),
        json!({"extensions": [one]}),
    );
    click(&mut app, "settings:page:extension:one");
    let update = json!({"tag": "v2", "version": "2", "channel": "stable",
        "agreed": {"for": "v2"}});
    told(&mut app, Page::Detail("one".into(), true), releases(update));
    app
}

#[test]
fn a_waiting_extension_update_has_focus_and_starts_that_release() {
    let mut app = waiting();
    assert_eq!(app.focus.focused.as_deref(), Some(UPDATE));
    // The clicks left the pointer in charge: the pad's first press only shows the focus.
    assert_eq!(pad(&mut app, "right"), UPDATE);
    assert_eq!(pad(&mut app, "right"), SKIP);
    assert_eq!(pad(&mut app, "left"), UPDATE);
    assert_eq!(pad(&mut app, "right"), SKIP);
    assert_eq!(pad(&mut app, "down"), VERSION);
    let calls = app.settings_page.pages.press("Extensions", "ext:update");
    let calls: Vec<_> = calls.into_iter().map(|r| (r.op, r.payload)).collect();
    let install = json!({"hostId": "local", "id": "one", "tag": "v2", "agreed": {"for": "v2"},
        "confirmRunsAsUser": true});
    assert_eq!(calls, [("extensions.install_release", install)]);
}

#[test]
fn skipping_an_extension_update_names_the_version_and_moves_focus_to_what_is_left() {
    let mut app = waiting();
    let calls = app.settings_page.pages.press("Extensions", "ext:skip");
    let calls: Vec<_> = calls.into_iter().map(|r| (r.op, r.payload)).collect();
    let skip = json!({"hostId": "local", "id": "one", "version": "2"});
    assert_eq!(calls, [("extensions.skip_update", skip)]);
    app.focus.focus(SKIP);
    told(
        &mut app,
        Page::Detail("one".into(), true),
        releases(Value::Null),
    );
    assert_eq!(app.focus.focused.as_deref(), Some(VERSION));
    let shown = keys(&app);
    assert!(!shown.iter().any(|k| k == UPDATE || k == SKIP), "{shown:?}");
}

#[test]
fn a_store_mygs_has_built_in_is_refused_as_an_extension() {
    let mut app = app();
    let gog = json!({"identity": {"id": "gog", "name": "GOG"}, "source": "gog",
        "capabilities": {"supported": ["account", "download"]}});
    let listed = accounts::Msg::Reply(stores::Then::List, Ok(json!({"stores": [gog]})));
    let _ = app.update(Message::Accounts(listed));
    let _ = choose(&mut app, "Extensions");
    told(
        &mut app,
        Page::Loaded("Extensions"),
        json!({"extensions": []}),
    );
    let inspect = |app: &mut App, id: &str, name: &str| {
        click(app, "settings:page:ext:add");
        let address = format!("https://example.org/{id}");
        let typed = Msg::Secret("settings:dialog:first".into(), address.clone());
        let _ = app.update(Message::Settings(typed));
        click(app, "settings:dialog:ok");
        let epoch = app.settings_page.dialog_epoch;
        let found = json!({"summary": {"id": id, "name": name, "url": address, "agreed": 1}});
        let reply = Msg::Dialog(epoch, "extensions.inspect", Ok(found));
        let _ = app.update(Message::Settings(reply));
    };
    inspect(&mut app, "gog", "Another GOG");
    let page = &app.settings_page;
    assert_eq!(
        page.connect_error.as_deref(),
        Some("GOG is built into MyGS")
    );
    assert!(page.inspected.is_none(), "there is nothing to install");
    assert!(back(&mut app));
    inspect(&mut app, "other", "Other");
    let page = &app.settings_page;
    assert!(page.connect_error.is_none() && page.inspected.is_some());
}

#[test]
fn a_licence_opens_from_its_credit_waits_for_its_own_text_and_gives_focus_back() {
    let mut app = app();
    let _ = choose(&mut app, "About");
    let credit = "settings:about:1";
    app.focus.focus(credit);
    let shows = |app: &App, words: &str| {
        crate::accessibility::tests::labels(app)
            .iter()
            .any(|label| label.contains(words))
    };
    let read = |app: &mut App, index| {
        let _ = app.update(Message::Dialogs(dialogs::Msg::LicenseRead(index)));
    };
    let _ = pad(&mut app, "confirm");
    assert_eq!(app.route.modal, "about-license");
    assert_eq!(app.focus.focused.as_deref(), Some("dialog:cancel"));
    assert!(shows(&app, "Nunito Sans license"));
    let text = "SIL Open Font License";
    assert!(!shows(&app, text));
    read(&mut app, 0);
    assert!(
        !shows(&app, text),
        "another credit's text is not this one's"
    );
    read(&mut app, 1);
    assert!(shows(&app, text));
    let _ = pad(&mut app, "back");
    assert!(app.route.modal.is_empty());
    assert_eq!(app.focus.focused.as_deref(), Some(credit));
}
