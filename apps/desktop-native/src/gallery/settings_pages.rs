//! Settings: the list, a scene for each category, their inner pages and their dialogs.
use super::*;
use crate::app::Section;
use crate::state::recomp_changes::tests::long_reply;
use crate::state::settings::{self, Then as Values};
use crate::state::settings_pages::Then;
use crate::state::stores::Then as Account;
use prefs::{Msg, accounts};

pub const SCENES: &[Scene] = &[
    Scene("settings/home", "*mzh", home),
    Scene("settings/home-no-host", "", |r| {
        home(r);
        r.app.library.local_available = false;
    }),
    Scene("settings/search", "asz", |r| {
        home(r);
        prefs::serve_all(&mut r.app);
        r.send(Message::Settings(Msg::Query("re".into())));
        r.focus("settings:hit:0");
    }),
    Scene("settings/search-same-name", "a", |r| {
        home(r);
        prefs::serve_all(&mut r.app);
        r.send(Message::Settings(Msg::Query("variable refresh".into())));
        r.focus("settings:hit:0");
    }),
    Scene("settings/search-none", "", |r| {
        home(r);
        r.focus("settings:search");
        r.send(Message::Settings(Msg::Query("zzz".into())));
    }),
    Scene("settings/search-focus", "h", |r| {
        home(r);
        r.focus("settings:search");
    }),
    Scene("settings/appearance", "*mzh", |r| open(r, "Appearance")),
    Scene("settings/appearance-list", "asz", |r| {
        open(r, "Appearance");
        r.focus("settings:row:app.language");
        r.pad("confirm");
    }),
    Scene("settings/appearance-slider", "a", |r| {
        open(r, "Appearance");
        r.focus("settings:row:appearance.sound_volume");
        r.pad("confirm");
    }),
    Scene("settings/rail-focus", "ah", |r| {
        open(r, "Appearance");
        r.focus("settings:cat:Appearance");
    }),
    Scene("settings/reading", "", |r| {
        home(r);
        let task = prefs::choose(&mut r.app, "Picture");
        r.keep(task);
    }),
    Scene("settings/picture", "*mz", |r| open(r, "Picture")),
    Scene("settings/picture-advanced", "z", |r| advanced(r, "Picture")),
    Scene("settings/compatibility", "*mz", compatibility),
    Scene("settings/compatibility-versions", "aszm", |r| {
        compatibility(r);
        press(r, "settings:page:versions:proton");
        releases(r);
    }),
    Scene("settings/compatibility-versions-reading", "", |r| {
        compatibility(r);
        press(r, "settings:page:versions:proton");
    }),
    Scene("settings/compatibility-older", "z", |r| {
        compatibility(r);
        press(r, "settings:page:versions:older");
    }),
    Scene("settings/compatibility-advanced", "aszm", |r| {
        compatibility(r);
        press(r, "settings:page:tools:advanced");
    }),
    Scene("settings/downloads", "*mz", storage),
    Scene("settings/downloads-folder-list", "as", |r| {
        storage(r);
        r.focus("settings:page:loc:to");
        r.pad("confirm");
    }),
    Scene("settings/downloads-row-failed", "", |r| {
        storage(r);
        let then = Then::Acted("loc:rm:/games/library".into(), "Downloads");
        let error = Err(json!({"message": "This location holds installed games"}));
        r.send(Message::Settings(Msg::Reply(Values::Page(then), error)));
        r.focus("settings:page:loc:rm:/games/library");
    }),
    Scene("settings/downloads-copies", "as", copies),
    Scene("settings/ask-delete-copy", "as", |r| {
        copies(r);
        press(r, "settings:page:copy:rm:ext-ea-app/one");
    }),
    Scene("settings/streaming", "*mz", |r| open(r, "Streaming")),
    Scene("settings/streaming-advanced", "z", |r| {
        advanced(r, "Streaming")
    }),
    Scene("settings/input", "*mz", |r| open(r, "Input")),
    Scene("settings/hosting", "*mz", hosting),
    Scene("settings/hosting-port", "a", |r| {
        hosting(r);
        press(r, "settings:adv:connection");
        r.focus("settings:row:hosting.port");
        r.pad("confirm");
        r.app.typing = None;
    }),
    Scene("settings/hosting-port-wrong", "", |r| {
        hosting(r);
        press(r, "settings:adv:connection");
        r.focus("settings:row:hosting.port");
        press(r, "settings:row:hosting.port");
        r.send(Message::Settings(Msg::Draft(
            "hosting.port".into(),
            "80".into(),
        )));
        r.send(Message::Settings(Msg::Submit("hosting.port".into())));
        settle(r);
    }),
    Scene("settings/hosting-off", "", |r| {
        hosting(r);
        let off = Ok(json!({"address": "", "hosting_enabled": false}));
        r.send(Message::Settings(Msg::Reply(Values::Status, off)));
    }),
    Scene("settings/extensions", "*mz", |r| {
        extensions(r, vec![fernport(), broken()])
    }),
    Scene("settings/extensions-none", "", |r| extensions(r, vec![])),
    Scene("settings/extension", "aszm", extension),
    Scene("settings/extension-about", "z", |r| {
        extension(r);
        press(r, "settings:page:extension-info");
    }),
    Scene("settings/extension-choice", "a", |r| edit(r, "0:0")),
    Scene("settings/extension-number", "", |r| edit(r, "0:2")),
    Scene("settings/extension-colour", "az", |r| edit(r, "1:0")),
    Scene("settings/extension-range", "a", |r| edit(r, "1:1")),
    Scene("settings/extension-list", "az", |r| edit(r, "1:2")),
    Scene("settings/extension-text", "", |r| edit(r, "1:3")),
    Scene("settings/sources", "*mzh", |r| sources(r, two())),
    Scene("settings/sources-states", "asz", |r| {
        let mut mixed = two();
        mixed[0]["enabled"] = json!(false);
        mixed[1]["failing"] = json!("source-unreachable");
        let mut odd = source(
            "b",
            "A Source With a Very Long Name That Reaches the Limit of Eighty",
        );
        odd["certified"] = json!(false);
        odd["publisher"] = json!("A Publisher With an Equally Long Name That Does Not Fit Either");
        odd["broken"] = json!("key-changed");
        mixed.push(odd);
        sources(r, mixed);
    }),
    Scene("settings/sources-reading", "", |r| {
        home(r);
        let task = prefs::choose(&mut r.app, "Extensions");
        r.keep(task);
    }),
    Scene("settings/game-information", "*mz", |r| {
        information(r, Value::Null)
    }),
    Scene("settings/game-information-moving", "", |r| {
        information(r, Value::Null);
        r.focus("settings:page:src:on:igdb");
        r.pad("menu");
        r.pad("down");
    }),
    Scene("settings/game-information-running", "a", |r| {
        information(r, json!({"running": true, "done": 12, "total": 60}));
    }),
    Scene("settings/game-information-keys", "z", |r| {
        information(r, Value::Null);
        press(r, "settings:page:src:advanced");
    }),
    Scene("settings/game-information-keyring", "", |r| {
        information(r, Value::Null);
        let mut locked = metadata(Value::Null);
        locked["keyring"] = json!("unavailable");
        said(r, Then::Loaded("Game information"), locked);
    }),
    Scene("settings/about", "*z", |r| {
        about(r);
        r.land();
    }),
    Scene("settings/about-update", "as", |r| {
        about(r);
        r.app_update(None);
        r.focus("settings:about:update");
    }),
    Scene("settings/about-up-to-date", "as", |r| {
        about(r);
        r.focus("settings:about:update");
        r.pad("confirm");
        r.send(Message::AppUpdate(crate::views::app_update::Msg::Checked(
            Ok(json!({})),
        )));
    }),
    // Dialogs of the pages.
    Scene("settings/ask-go-offline", "ash", |r| {
        hosting(r);
        press(r, "settings:row:stop-host");
        answer(r, "control", json!({"ok": true, "hosting_enabled": true}));
    }),
    Scene("settings/ask-go-offline-playing", "s", |r| {
        hosting(r);
        press(r, "settings:row:stop-host");
        answer(
            r,
            "control",
            json!({"ok": true, "local_game_running": true}),
        );
    }),
    Scene("settings/ask-go-offline-checking", "", |r| {
        hosting(r);
        press(r, "settings:row:stop-host");
    }),
    Scene("settings/ask-remove-folder", "", |r| {
        storage(r);
        press(r, "settings:page:loc:rm:/games/second");
    }),
    Scene("settings/ask-remove-tool", "a", |r| {
        compatibility(r);
        press(r, "settings:page:versions:proton");
        releases(r);
        press(r, "settings:page:tool:rm:proton-10-7");
    }),
    Scene("settings/ask-store-action", "", |r| {
        compatibility(r);
        press(r, "settings:page:tools:advanced");
        press(r, "settings:page:store:steam:steam.tool:runtime.reset");
    }),
    Scene("settings/ask-store-action-danger", "", |r| {
        compatibility(r);
        let page = r.app.accounts.stores.pages.get_mut("steam").unwrap();
        let sections = page["sections"].as_array_mut().unwrap().iter_mut();
        let items = sections.flat_map(|s| s["items"].as_array_mut().unwrap());
        for item in items.filter(|item| item["id"] == "runtime.reset") {
            item["danger"] = json!(true);
        }
        press(r, "settings:page:tools:advanced");
        press(r, "settings:page:store:steam:steam.tool:runtime.reset");
    }),
    Scene("settings/ask-connect-source", "ashz", |r| {
        information(r, Value::Null);
        press(r, "settings:page:src:on:igdb");
    }),
    Scene("settings/ask-connect-refused", "", |r| {
        information(r, Value::Null);
        press(r, "settings:page:src:on:steamgriddb");
        let key = "settings:connect:api_key".to_owned();
        r.send(Message::Settings(Msg::Secret(key, "made-up".into())));
        press(r, "settings:dialog:ok");
        let refused = json!({"result": {"ok": false, "message": "The key was refused"}});
        answer(r, "metadata.test", refused);
    }),
    Scene("settings/ask-clear-keys", "", |r| {
        information(r, Value::Null);
        let mut known = metadata(Value::Null);
        known["sources"][2]["keys"][0]["set"] = json!(true);
        said(r, Then::Loaded("Game information"), known);
        press(r, "settings:page:src:advanced");
        press(r, "settings:page:src:clear:steamgriddb");
    }),
    Scene("settings/ask-add-extension", "ash", |r| {
        extensions(r, vec![fernport()]);
        press(r, "settings:page:ext:add");
    }),
    Scene("settings/ask-add-extension-refused", "", |r| {
        extensions(r, vec![fernport()]);
        press(r, "settings:page:ext:add");
        press(r, "settings:dialog:ok");
        answer(
            r,
            "extensions.inspect",
            json!({"ok": false, "code": "extension-manifest-missing"}),
        );
    }),
    Scene("settings/ask-add-extension-read", "asz", inspected),
    Scene("settings/ask-add-extension-agreed", "", |r| {
        inspected(r);
        press(r, "settings:versions:consent");
        r.focus("settings:dialog:cancel");
    }),
    Scene("settings/ask-add-extension-channel", "as", |r| {
        inspected(r);
        press(r, "settings:versions:channel");
    }),
    Scene("settings/ask-recomp-changed", "ashz", |r| {
        refused(r, long_reply());
    }),
    Scene("settings/ask-recomp-changed-one", "a", |r| {
        let item = json!({"kind": "setup_option", "step": "setup", "label": "Faster shaders",
            "old": "note: \"Uses more memory\"", "new": "note: \"Uses 2 GB more memory\"",
            "cut": false, "setting": null, "option": 1});
        refused(r, differs(json!([item]), 0));
    }),
    Scene("settings/ask-recomp-changed-program", "as", |r| {
        program(r, 4, 3);
    }),
    Scene("settings/ask-recomp-changed-runs", "as", |r| {
        program(r, 3, 0);
    }),
    Scene("settings/ask-recomp-changed-program-open", "as", |r| {
        program(r, 4, 3);
        open_row(r, 0);
    }),
    Scene("settings/ask-extension-version", "asz", |r| {
        extension(r);
        press(r, "settings:page:ext:version");
    }),
    Scene("settings/ask-extension-channel", "as", |r| {
        extension(r);
        press(r, "settings:page:ext:version");
        press(r, "settings:versions:channel");
    }),
    Scene("settings/ask-extension-install", "as", |r| {
        extension(r);
        press(r, "settings:page:ext:version");
        press(r, "settings:versions:tag:v0.5.0");
        let read = json!({"agreed": "abc", "tag": "v0.5.0", "version": "0.5.0"});
        answer(r, "extensions.inspect", json!({ "summary": read }));
    }),
    Scene("settings/ask-extension-rollback", "a", |r| {
        extension(r);
        press(r, "settings:page:ext:rollback");
        assert!(!r.app.route.modal.is_empty());
    }),
    Scene("settings/ask-remove-extension", "ash", |r| {
        extension(r);
        press(r, "settings:page:ext:rm:fernport");
    }),
    Scene("settings/ask-remove-recomp", "as", |r| {
        let mut recomp = fernport();
        recomp["roles"] = json!(["launcher"]);
        recomp["method"] = json!("recomp");
        extensions(r, vec![recomp]);
        press(r, "settings:page:extension:fernport");
        press(r, "settings:page:ext:rm:fernport");
    }),
    Scene("settings/ask-remove-extension-data", "as", |r| {
        extension(r);
        press(r, "settings:page:ext:rm:fernport");
        press(r, "settings:dialog:data");
    }),
    Scene("settings/ask-add-source", "as", |r| {
        sources(r, two());
        press(r, "settings:page:xsrc:add");
    }),
    Scene("settings/ask-add-source-refused", "", |r| {
        sources(r, two());
        press(r, "settings:page:xsrc:add");
        press(r, "settings:dialog:ok");
        let refused = json!({"ok": false, "code": "source-url-invalid"});
        answer(r, "extensions.sources.add", refused);
    }),
    Scene("settings/ask-source-not-certified", "ash", |r| {
        added(r, false)
    }),
    Scene("settings/extensions-and-sources", "as", |r| {
        extensions(r, vec![fernport(), broken()]);
        said(
            r,
            Then::Loaded("Sources"),
            json!({"ok": true, "sources": two()}),
        );
    }),
    Scene("settings/ask-source-certified", "", |r| added(r, true)),
    Scene("settings/ask-remove-source", "az", |r| removing(r, 2)),
    Scene("settings/ask-remove-source-many", "sz", |r| removing(r, 20)),
    // Signing in to a store.
    Scene("settings/account-menu", "ash", |r| {
        stores(r, "mixed");
        r.focus("accounts:card:steam");
        r.pad("confirm");
    }),
    Scene("settings/account-sign-out", "ash", |r| {
        stores(r, "mixed");
        r.focus("accounts:card:steam");
        r.pads(&["confirm", "confirm"]);
        assert_eq!(r.app.route.modal, accounts::SIGN_OUT);
    }),
    Scene("settings/sign-in-loading", "", |r| begin(r, "steam", &[])),
    Scene("settings/sign-in-notice", "ash", |r| {
        begin(r, "steam", &[notice()])
    }),
    Scene("settings/sign-in-choose", "a", |r| {
        begin(
            r,
            "steam",
            &[json!({"step": "choose",
        "methods": ["qr", "password"]})],
        )
    }),
    Scene("settings/sign-in-qr", "ash", |r| {
        begin(
            r,
            "steam",
            &[json!({"step": "qr",
        "payload": "https://example.org/q/made-up", "expires_at": 4_102_444_800_i64})],
        )
    }),
    Scene("settings/sign-in-password", "asz", |r| {
        begin(r, "steam", &[json!({"step": "password", "username": null})]);
    }),
    Scene("settings/sign-in-password-wrong", "", |r| {
        begin(
            r,
            "steam",
            &[json!({"step": "password", "username": "robin"})],
        );
        let then = Account::Step("steam".into(), r.app.accounts.stores.revision());
        let error = Err(json!({"message": "The name or the password is wrong"}));
        r.send(Message::Accounts(accounts::Msg::Reply(then, error)));
    }),
    Scene("settings/sign-in-code", "a", |r| {
        begin(
            r,
            "steam",
            &[json!({"step": "code", "kind": "email", "hint": "r***@example.org"})],
        );
    }),
    Scene("settings/sign-in-waiting", "", |r| {
        begin(
            r,
            "steam",
            &[json!({"step": "waiting", "label": "Confirm in the app",
            "prompt": "Confirm the sign-in in the store's app."})],
        );
    }),
    Scene("settings/sign-in-web", "a", |r| {
        begin(r, "gog", &[json!({"step": "web_page"})])
    }),
    Scene("settings/sign-in-web-waiting", "", |r| {
        begin(r, "gog", &[json!({"step": "web_page"})]);
        r.send(Message::Accounts(accounts::Msg::Press(
            "signin:open".into(),
        )));
        let then = Account::WebStarted(r.app.accounts.stores.revision());
        let waiting = Ok(json!({"state": "waiting", "id": "w"}));
        r.send(Message::Accounts(accounts::Msg::Reply(then, waiting)));
    }),
    Scene("settings/sign-in-browser", "", |r| {
        begin(
            r,
            "epic",
            &[json!({"step": "browser_capture", "url": "https://example.org/sign-in"})],
        );
    }),
    Scene("settings/sign-in-support", "", |r| {
        begin(r, "steam", &[]);
        let then = Account::Step("steam".into(), r.app.accounts.stores.revision());
        let error = Err(json!({"code": "store-support-required", "message": "Needs support"}));
        r.send(Message::Accounts(accounts::Msg::Reply(then, error)));
    }),
];

fn about(r: &mut Room) {
    home(r);
    let task = prefs::choose(&mut r.app, "About");
    r.keep(task);
}

fn home(r: &mut Room) {
    r.shelf(5);
    r.send(Message::Open(Section::Settings));
    r.send(Message::Input(InputMode::Controller));
    r.land();
}

/// A category, served as the host serves it.
fn values() -> Value {
    json!({"values": {"hosting.name": {"value": HOST},
        "hosting.port": {"value": 48189}, "downloads.parallel": {"value": 3}}})
}
/// The host's answer to what the page asked or changed.
fn settle(r: &mut Room) {
    let mut host = crate::state::settings::testing::Host::from_resolved(&values());
    prefs::settle(&mut r.app, &mut host);
    r.land();
}

fn open(r: &mut Room, category: &'static str) {
    home(r);
    let task = prefs::choose(&mut r.app, category);
    r.keep(task);
    prefs::serve(&mut r.app, &values());
    let start = Msg::Reply(Values::Autostart, Ok(json!({"enabled": false})));
    r.send(Message::Settings(start));
    r.land();
}

fn advanced(r: &mut Room, category: &'static str) {
    open(r, category);
    let groups = r.app.settings_page.shown(category, &r.app.settings);
    let has = |g: &String| {
        let page = &r.app.settings_page;
        page.has_advanced(category, g, &r.app.settings)
    };
    let group = groups
        .into_iter()
        .map(|g| g.id)
        .find(has)
        .expect("an Advanced page");
    press(r, &format!("settings:adv:{group}"));
}

pub fn said(r: &mut Room, then: Then, value: Value) {
    r.send(Message::Settings(Msg::Reply(Values::Page(then), Ok(value))));
    r.land();
}

/// A click on a control, with the pad's focus on it.
pub fn press(r: &mut Room, key: &str) {
    r.app.focus.focus(key);
    r.send(Message::Settings(Msg::Press(key.into())));
    r.app.input.mode = InputMode::Controller;
    r.land();
}

/// The host's answer to the open dialog.
fn answer(r: &mut Room, op: &'static str, value: Value) {
    let epoch = r.app.settings_page.dialog_epoch;
    r.send(Message::Settings(Msg::Dialog(epoch, op, Ok(value))));
    r.land();
}

fn compatibility(r: &mut Room) {
    open(r, "Compatibility");
    let key = "compatibility.default_runtime";
    let newest = json!("latest:ge-proton");
    let mut host = settings::testing::Host::from_resolved(&json!({"values": {
        "compatibility.default_runtime": {"value": newest}}}));
    let newest = mygs_library::settings_registry::Choice {
        value: newest,
        label: "Latest GE-Proton".into(),
    };
    host.options.insert(key.into(), vec![newest]);
    let page = settings::page_id("Compatibility").unwrap();
    let request = r.app.settings_page.read(page, &r.app.settings);
    let reply = host.answer(&request);
    r.send(Message::Settings(Msg::Reply(request.then, Ok(reply))));
    let store = json!({"sections": [{"id": "steam.tool", "surface": "panel",
        "title": "Standalone Steam support", "revision": "0000000000000001", "items": [
            {"kind": "button", "id": "runtime.reset", "label": "Reset Steam support",
                "confirm": "Reset Steam support?"},
            {"kind": "switch", "id": "updates", "label": "Update by itself", "default": true}]}]});
    list_stores(r);
    let then = Account::Page("steam".into());
    r.send(Message::Accounts(accounts::Msg::Reply(then, Ok(store))));
    let runner = |v: &str| {
        json!({"kind": "proton", "family": "ge-proton", "name": format!("GE-Proton {v}"),
            "version": v, "path": format!("/runtimes/{v}/proton"), "managed": true,
            "ownership": "managed"})
    };
    said(
        r,
        Then::Loaded("Compatibility"),
        json!({"runners": [runner("10-8"), runner("10-7")]}),
    );
    said(
        r,
        Then::Compat("config"),
        json!({"version": "latest", "defaultRunner": "proton",
        "customRunnerPaths": ["/opt/wine-custom/bin/wine"]}),
    );
    let used = |v: &str, games: Value| {
        json!({"id": format!("proton-{v}"), "version": v, "bytes": 1_288_490_188,
            "games": games.as_array().unwrap().len(), "gameIds": games})
    };
    said(
        r,
        Then::Compat("jobs"),
        json!({
        "protonUse": [used("10-8", json!([])), used("10-7", json!(["g00"]))],
        "installed": [{"id": "umu-1", "kind": "umu", "version": "1.2.9"}],
        "olderTools": [{"id": "wine-8-26", "kind": "wine", "version": "8-26",
                "bytes": 734_003_200, "component": false, "gameIds": [], "defaultUses": false},
            {"id": "dxvk-2.4", "kind": "dxvk", "version": "2.4", "bytes": 9_437_184,
                "component": true, "gameIds": ["g00"], "defaultUses": false}],
        "jobs": [{"id": "job", "app_name": "proton 10-9", "kind": "runtime-install",
            "package_kind": "proton", "version": "10-9", "state": "running", "progress": 37}]}),
    );
}

fn releases(r: &mut Room) {
    let release = |v: &str, size: u64, day: &str| json!({"kind": "proton", "version": v, "size": size, "published": day});
    let list = json!({"releases": [release("10-10", 566_231_040, "2026-11-11"),
        release("10-9", 562_036_736, "2026-10-28"), release("10-8", 0, "2026-10-14"),
        release("10-6", 551_550_976, "2026-09-12"), release("10-5", 549_453_824, "")]});
    said(r, Then::Releases("proton".into(), false), list);
}

fn storage(r: &mut Room) {
    open(r, "Downloads");
    said(
        r,
        Then::Folders("load".into()),
        json!({"sources": [
        {"id": "steam", "name": "Steam", "folder": "/games/library/Steam", "custom": false},
        {"id": "fernport", "name": "Fernport", "custom": true,
            "folder": "/games/a folder/with a rather long path/for the files of one emulator"}]}),
    );
    said(
        r,
        Then::Loaded("Downloads"),
        json!({"locations": [
        {"path": "/games/library", "default": true, "free_space": 412_000_000_000_i64},
        {"path": "/games/second", "default": false, "free_space": 1_073_741_824}],
        "official": [{"path": "/games/steam-client", "free_space": 2_147_483_648_i64}]}),
    );
}

fn copies(r: &mut Room) {
    storage(r);
    let copy = |setup: &str, name: Value, bytes: Value| json!({"setup": setup, "copy": "one", "name": name, "bytes": bytes, "made": 1_766_300_000});
    said(
        r,
        Then::Copies("load".into()),
        json!({"ok": true, "copies": [
            copy("ext-ea-app", json!("EA app"), json!(827_000_000)),
            copy("import-1", json!("A Game With Quite A Long Name For Its Row"), json!(1_620_000_000)),
            copy("local-1", Value::Null, Value::Null)]}),
    );
    r.focus("settings:page:copy:rm:ext-ea-app/one");
}

fn hosting(r: &mut Room) {
    open(r, "Hosting");
    let on = Ok(json!({"address": "192.0.2.4:48189", "hosting_enabled": true}));
    r.send(Message::Settings(Msg::Reply(Values::Status, on)));
}

pub fn fernport() -> Value {
    json!({"id": "fernport", "name": "Fernport", "version": "0.6.0", "status": "ready",
        "method": "release", "previous_version": "0.5.0", "license": "MIT",
        "source_url": "https://example.org/made-up/fernport", "roles": ["emulator"],
        "update": {"version": "0.7.0", "tag": "v0.7.0", "channel": "stable", "agreed": "abc"}})
}
fn broken() -> Value {
    json!({"id": "odd", "name": "An Extension With Quite A Long Name For Its Row",
        "version": "2.0.0-testing.14", "status": "error", "error": "It did not start",
        "roles": ["emulator"], "method": "source"})
}

pub fn extensions(r: &mut Room, list: Vec<Value>) {
    open(r, "Extensions");
    said(
        r,
        Then::Loaded("Extensions"),
        json!({"ok": true, "extensions": list}),
    );
}

fn versions() -> Value {
    let release = |v: &str| {
        let channel = if v.contains("testing") {
            "testing"
        } else {
            "stable"
        };
        json!({"tag": format!("v{v}"), "version": v, "installable": true, "channel": channel})
    };
    let releases = ["0.8.0-testing.1", "0.7.0", "0.6.0", "0.5.0"].map(release);
    json!({"channel": "stable", "channels": [{"id": "stable", "name": "Stable", "default": true},
            {"id": "testing", "name": "Testing"}, {"id": "preview", "name": "Preview"}],
        "installed": {"version": "0.6.0", "tag": "v0.6.0", "channel": "stable"},
        "update": {"version": "0.7.0", "tag": "v0.7.0", "channel": "stable", "agreed": "abc"},
        "checked_at": "2026-12-20T08:00:00Z",
        "releases": releases})
}

/// An extension's own page: its versions and every kind of field.
fn extension(r: &mut Room) {
    extensions(r, vec![fernport(), broken()]);
    press(r, "settings:page:extension:fernport");
    let page = json!({"revision": "r0", "sections": [
        {"id": "graphics", "title": "Graphics", "revision": "0000000000000001", "surface": "panel",
            "items": [
                {"kind": "choice", "id": "renderer", "label": "Renderer", "default": "vulkan",
                    "options": [{"label": "Vulkan", "value": "vulkan"},
                        {"label": "Software", "value": "software"}]},
                {"kind": "switch", "id": "vsync", "label": "Vertical sync", "default": true},
                {"kind": "number", "id": "scale", "label": "Render scale", "default": 100,
                    "min": 50, "max": 200, "unit": "%"}]},
        {"id": "controller", "title": "Controller", "revision": "0000000000000001",
            "surface": "panel", "items": [
                {"id": "light", "kind": "colour", "label": "Light bar colour", "nullable": true,
                    "null_label": "Game default", "scope": "device", "value": "#3366ff",
                    "palette": [{"value": "#3366ff", "label": "Blue"},
                        {"value": "#ff3333", "label": "Red"}]},
                {"id": "dead", "kind": "range", "label": "Dead zone", "scope": "device",
                    "default": [5, 95], "min": 0, "max": 100, "unit": "%"},
                {"id": "map", "kind": "list", "entry": "binding", "label": "Input mapping",
                    "scope": "machine", "value": ["Cross=Space", "Circle=Escape", "Square=Tab"]},
                {"id": "name", "kind": "text", "label": "Player name", "value": "Robin"}]}]});
    said(
        r,
        Then::Detail("fernport".into(), false),
        json!({ "page": page }),
    );
    said(r, Then::Detail("fernport".into(), true), versions());
    assert!(r.app.settings_page.pages.detail.is_some());
}

fn edit(r: &mut Room, at: &str) {
    extension(r);
    r.focus(&format!("settings:page:extension-field:{at}"));
    r.pad("confirm");
}

fn inspected(r: &mut Room) {
    extensions(r, vec![fernport()]);
    press(r, "settings:page:ext:add");
    let mut reply = versions();
    reply["summary"] = json!({"url": "https://example.org/made-up/port", "agreed": "abc",
        "tag": "v0.7.0", "version": "0.7.0", "id": "port", "name": "Amber Tide Recompiled",
        "method": {"kind": "recomp", "programs": ["amber-tide", "setup"]}});
    answer(r, "extensions.inspect", reply);
}

fn source(id: &str, name: &str) -> Value {
    json!({"id": id, "url": "https://example.org/index.json", "name": name,
        "publisher": "Made Up Works", "fingerprint": "3f1c 88ab 09de 4471", "certified": true,
        "accepted": true, "broken": null, "refreshed_unix": 1, "count": 30})
}
fn two() -> Vec<Value> {
    let mut own = source("mygs-extensions", "MyGS Add-ons");
    own["built_in"] = json!(true);
    own["enabled"] = json!(true);
    vec![own, source("other", "Sample Source")]
}
fn sources(r: &mut Room, list: Vec<Value>) {
    open(r, "Extensions");
    said(
        r,
        Then::Loaded("Sources"),
        json!({"ok": true, "sources": list}),
    );
}
fn added(r: &mut Room, certified: bool) {
    sources(r, two());
    press(r, "settings:page:xsrc:add");
    let mut new = source("new", "Someone's list");
    new["certified"] = json!(certified);
    new["accepted"] = json!(certified);
    let mut reply = json!({"ok": true, "source": new});
    if !certified {
        reply["warning"] = json!("Not certified by MyGS. It could be risky.");
    }
    answer(r, "extensions.sources.add", reply);
}
fn removing(r: &mut Room, count: usize) {
    sources(r, two());
    press(r, "settings:page:xsrc:end:other");
    let one = |i: usize| json!({"id": format!("e{i}"), "name": title(i)["title"]});
    let installed: Vec<_> = (0..count).map(one).collect();
    said(
        r,
        Then::ExtSourceRemoved,
        json!({"ok": false, "code": "source-has-installed", "installed": installed}),
    );
}

fn list_stores(r: &mut Room) {
    let stores = json!({"stores": super::stores()});
    let list = accounts::Msg::Reply(Account::List, Ok(stores));
    r.send(Message::Accounts(list));
}
fn account_state(r: &mut Room, store: &str, value: Value) {
    let then = Account::Account(store.into());
    r.send(Message::Accounts(accounts::Msg::Reply(then, Ok(value))));
}
pub fn stores(r: &mut Room, how: &str) {
    r.shelf(20);
    list_stores(r);
    for store in ["steam", "epic", "gog", "amazon"] {
        let state = match store {
            _ if how == "out" => json!({"state": "signed_out"}),
            _ if how == "all" => json!({"state": "connected", "name": "Robin"}),
            "gog" if how == "two" => json!({"state": "signed_out"}),
            "epic" if how == "two" => json!({"state": "connected", "name": "Robin"}),
            "steam" => json!({"state": "connected", "name": "Robin"}),
            "epic" => {
                json!({"state": "expired", "name": "A player with quite a long account name"})
            }
            "gog" => json!({"state": "connected", "name": "Robin", "waiting": true}),
            _ => json!({"state": "signed_out"}),
        };
        account_state(r, store, state);
    }
    r.focus(&crate::app::Section::Library.focus_key());
}

fn notice() -> Value {
    json!({"step": "notice", "version": "1", "text": "This is not an official client of the \
        store. It signs in as you, on this device.",
        "link": {"label": "Subscriber agreement", "url": "https://example.org/agreement"}})
}

/// The sign-in of a store after these steps.
fn begin(r: &mut Room, store: &str, steps: &[Value]) {
    stores(r, "out");
    r.focus(accounts::ADD);
    r.pad("confirm");
    r.app.focus.focus(format!("{}{store}", accounts::PICK));
    r.pad("confirm");
    assert_eq!(r.app.route.modal, accounts::SIGN_IN);
    for step in steps {
        let then = Account::Step(store.into(), r.app.accounts.stores.revision());
        r.send(Message::Accounts(accounts::Msg::Reply(
            then,
            Ok(step.clone()),
        )));
    }
}

fn metadata(pass: Value) -> Value {
    let key =
        |field: &str, label: &str, set: bool| json!({"field": field, "label": label, "set": set});
    json!({"keyring": "ok", "pass": pass, "sources": [
        {"id": "steam-store", "name": "Steam store", "enabled": true},
        {"id": "igdb", "name": "IGDB", "link": "https://example.org/apps", "enabled": false,
            "needs_key": true, "help": ["Sign in at the address below.",
                "Register an application with any name.", "Enter the Client ID and secret here.",
                "Free for non-commercial use."],
            "keys": [key("client_id", "Client ID", false), key("client_secret", "Client secret", false)]},
        {"id": "steamgriddb", "name": "SteamGridDB", "link": "https://example.org/keys",
            "enabled": false, "needs_key": true, "help": ["Generate a key.", "Enter it here."],
            "keys": [key("api_key", "API key", false)]},
        {"id": "wikidata", "name": "Wikidata", "enabled": true}]})
}
pub fn information(r: &mut Room, pass: Value) {
    open(r, "Game information");
    said(r, Then::Loaded("Game information"), metadata(pass));
}

/// A pasted address without a list of versions, whose install the host answers with this: one
/// with a version picked goes to Downloads.
fn refused(r: &mut Room, reply: Value) {
    extensions(r, vec![fernport()]);
    press(r, "settings:page:ext:add");
    let summary = json!({"url": "https://example.org/made-up/port", "agreed": "abc", "id": "port",
        "name": "Amber Tide Recompiled",
        "method": {"kind": "recomp", "programs": ["amber-tide", "setup"]}});
    answer(r, "extensions.inspect", json!({"summary": summary}));
    press(r, "settings:versions:consent");
    press(r, "settings:dialog:ok");
    answer(r, "extensions.install", reply);
    assert!(r.app.settings_page.recomp.is_some(), "it asks");
}

/// A recomp's refused install with these changes and `more` that the host left out.
fn differs(items: Value, more: u64) -> Value {
    json!({"ok": false, "code": "recomp-file-changed", "changes": {"file": "a".repeat(64),
        "settings": 0, "more": more, "items": items}})
}

/// A release that starts another program: the first `count` of its changes.
fn program(r: &mut Room, count: usize, more: u64) {
    let mut items = json!([
        {"kind": "programs", "step": "start", "label": null, "old": "amber-tide",
            "new": "bin/launcher bin/amber-tide", "cut": false},
        {"kind": "arguments", "step": "start", "label": null, "old": "--fullscreen",
            "new": "--fullscreen --online", "cut": false},
        {"kind": "environment", "step": "start", "label": "LD_PRELOAD", "old": null,
            "new": "{install}/lib/overlay.so", "cut": false},
        {"kind": "required_file", "step": null, "label": "Your disc image (.iso)", "old": null,
            "new": "id: disc; formats: ((extensions: (iso); type: file))", "cut": false}
    ]);
    items.as_array_mut().unwrap().truncate(count);
    refused(r, differs(items, more));
}

/// The pad and an open list go by `layout`, so it says where each row is drawn, also in the
/// narrow pane of a small window.
#[test]
fn every_page_draws_its_rows_where_the_pad_looks() {
    super::shut_in(
        "gallery::settings_pages::every_page_draws_its_rows_where_the_pad_looks",
        || {
            // Some pages make a timer; none is ever waited for.
            let mut clock = tokio::runtime::Builder::new_current_thread();
            let runtime = clock.enable_time().build().unwrap();
            let _guard = runtime.enter();
            type Fill = fn(&mut Room);
            let pages: [(&str, Fill); 10] = [
                ("Appearance", |r| open(r, "Appearance")),
                ("Picture", |r| open(r, "Picture")),
                ("Compatibility", compatibility),
                ("Downloads", storage),
                ("Streaming", |r| open(r, "Streaming")),
                ("Hosting", hosting),
                ("Extensions", |r| extensions(r, vec![fernport(), broken()])),
                ("an extension", extension),
                ("Extensions", |r| sources(r, two())),
                ("Game information", |r| information(r, Value::Null)),
            ];
            let mut wrong = vec![];
            for size in [super::SMALL, super::MIDDLE] {
                for (name, fill) in pages {
                    let mut room = Room::new(&super::Look {
                        size,
                        ..super::PLAIN
                    });
                    fill(&mut room);
                    let mut stage = crate::test_support::Stage::new(size);
                    for (key, rect) in prefs::boxes(&room.app) {
                        let Some(drawn) = stage.find(room.app.view_with_accessibility(true), &key)
                        else {
                            wrong.push(format!("{name} {}: {key} is not drawn", size.width));
                            continue;
                        };
                        let near = |a: f32, b: f32| (a - b).abs() <= 1.5;
                        if !near(drawn.y, rect.top) || !near(drawn.height, rect.height) {
                            wrong.push(format!("{name} {}: {key} {drawn:?} {rect:?}", size.width));
                        }
                    }
                }
            }
            assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        },
    );
}
