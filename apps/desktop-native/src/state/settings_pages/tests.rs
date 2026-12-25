use super::*;

fn ops(requests: &[Request]) -> Vec<&str> {
    requests.iter().map(|r| r.op).collect()
}

fn then(request: &Request) -> Then {
    match &request.then {
        SettingsThen::Page(then) => then.clone(),
        other => panic!("{other:?}"),
    }
}

fn locations() -> Value {
    json!({
        "locations": [
            {"path": "/games", "default": true, "free_space": 2_000_000_000u64, "official": false},
            {"path": "/fast", "default": false, "free_space": null, "official": false}
        ],
        "official": [{"path": "/steam", "free_space": 1_000_000_000u64}]
    })
}

#[test]
fn each_page_reads_its_list_and_others_read_nothing() {
    let mut pages = Pages::default();
    for (category, op) in [
        ("Downloads", "locations.list"),
        ("Compatibility", "compatibility.runners"),
        ("Game information", "metadata.status"),
        ("Extensions", "extensions.list"),
    ] {
        let sent = pages.load(category);
        if category == "Compatibility" {
            assert_eq!(
                ops(&sent),
                [op, "compatibility.config.get", "compatibility.runtime-jobs"]
            );
        } else if category == "Downloads" {
            assert_eq!(ops(&sent), [op, "locations.copies"]);
        } else if category == "Extensions" {
            assert_eq!(ops(&sent), [op, "extensions.sources.list"]);
        } else {
            assert_eq!(ops(&sent), [op]);
        }
        assert_eq!(then(&sent[0]), Then::Loaded(category));
    }
    assert!(pages.load("Streaming").is_empty());
    let (cause, _) = pages.reply(Then::Loaded("Downloads"), Err(json!({"message": "down"})));
    assert_eq!(cause.as_deref(), Some("down"));
    assert_eq!(
        pages.blocks("Downloads")[0].lines[0].label,
        "Could not load"
    );
}

#[test]
fn locations_show_free_space_set_the_default_and_remove_on_a_second_press() {
    let mut pages = Pages::default();
    pages.reply(Then::Loaded("Downloads"), Ok(locations()));
    let block = &pages.blocks("Downloads")[0];
    let keys: Vec<&str> = block.lines.iter().map(|l| l.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "loc:to",
            "loc:rm:/games",
            "loc:rm:/fast",
            "loc:steam:/steam",
            "loc:add"
        ]
    );
    assert_eq!(block.lines[0].value, "/games");
    assert!(block.lines[1].value.ends_with(" free"));
    assert_eq!(block.lines[3].kind, Kind::Info);
    // Download to moves to the next location.
    let sent = pages.press("Downloads", "loc:to");
    assert_eq!(ops(&sent), ["locations.set-default"]);
    assert_eq!(sent[0].payload["path"], "/fast");
    // A remove waits for the second press, then sends; the reply is the new list.
    assert!(pages.press("Downloads", "loc:rm:/fast").is_empty());
    assert_eq!(
        pages.find("Downloads", "loc:rm:/fast").unwrap().value,
        "Press again to remove"
    );
    let sent = pages.press("Downloads", "loc:rm:/fast");
    assert_eq!(ops(&sent), ["locations.remove"]);
    let mut one = locations();
    one["locations"].as_array_mut().unwrap().pop();
    let (_, next) = pages.reply(then(&sent[0]), Ok(one));
    assert_eq!(ops(&next), ["locations.sources"]);
    let only = pages.find("Downloads", "loc:rm:/games").unwrap();
    assert!(!only.enabled, "the last location stays");
    assert!(pages.press("Downloads", "loc:rm:/games").is_empty());
    assert!(pages.press("Downloads", "loc:to").is_empty());
}

#[test]
fn a_refused_change_marks_its_line_and_reads_the_list_again() {
    let mut pages = Pages::default();
    pages.reply(
            Then::Loaded("Compatibility"),
            Ok(json!({"runners": [
                {"name": "GE-Proton10-1", "version": "10-1", "managed": true, "id": "ge-10-1",
                 "ownership": "managed", "path": "/x"},
                {"name": "Proton 9", "version": "9", "managed": false, "ownership": "steam", "path": "/y"}
            ]})),
        );
    pages.press("Compatibility", "versions:proton");
    let lines = &pages.blocks("Compatibility")[0].lines;
    assert_eq!(lines[0].key, "tool:rm:ge-10-1");
    assert_eq!(lines[0].value, "10-1 · Installed by MyGS");
    assert_eq!(lines[1].kind, Kind::Info, "Steam's own tools stay");
    assert!(!lines.iter().any(|l| l.value.contains('/')), "no paths");
    pages.press("Compatibility", "tool:rm:ge-10-1");
    let sent = pages.press("Compatibility", "tool:rm:ge-10-1");
    assert_eq!(sent[0].payload, json!({"id": "ge-10-1", "unpin": true}));
    let (cause, next) = pages.reply(then(&sent[0]), Err(json!({"message": "in use"})));
    assert_eq!(cause.as_deref(), Some("in use"));
    assert_eq!(
        ops(&next),
        [
            "compatibility.runners",
            "compatibility.config.get",
            "compatibility.runtime-jobs"
        ]
    );
    assert_eq!(
        pages.find("Compatibility", "tool:rm:ge-10-1").unwrap().help,
        "Could not change"
    );
}

fn status() -> Value {
    json!({"keyring": "ok", "sources": [
        {"id": "steam-store", "name": "Steam Store", "enabled": true, "needs_key": false,
         "keys": [], "help": [], "link": null},
        {"id": "igdb", "name": "IGDB", "enabled": false, "needs_key": true,
         "keys": [{"field": "client_id", "label": "Client ID", "set": false},
                  {"field": "secret", "label": "Client secret", "set": true}],
         "help": [], "link": null}
    ]})
}

#[test]
fn game_information_switches_orders_and_tests_sources() {
    let mut pages = Pages::default();
    pages.reply(Then::Loaded("Game information"), Ok(status()));
    let blocks = pages.blocks("Game information");
    let titles: Vec<&str> = blocks.iter().map(|b| b.title.as_str()).collect();
    assert_eq!(titles, ["Sources", "IGDB", "Order"]);
    assert_eq!(blocks[0].lines[0].kind, Kind::Switch(true));
    assert_eq!(blocks[0].lines[1].value, "info.needsKey");
    let sent = pages.press("Game information", "src:on:steam-store");
    assert_eq!(sent[0].payload["enabled"], false);
    assert_eq!(
        ops(&pages.press("Game information", "src:on:igdb")),
        Vec::<&str>::new()
    );
    assert!(
        pages.errors.contains_key("src:on:igdb"),
        "its key comes first"
    );
    let sent = pages.press("Game information", "src:up:igdb");
    assert_eq!(sent[0].payload["order"], json!(["igdb", "steam-store"]));
    assert_eq!(
        pages.blocks("Game information")[0].lines[0].key,
        "src:on:igdb",
        "moved at once"
    );
    let sent = pages.press("Game information", "src:test:igdb");
    assert_eq!(then(&sent[0]), Then::Tested("igdb".into()));
    pages.reply(
        Then::Tested("igdb".into()),
        Ok(json!({"result": {"ok": false, "message": "Wrong key"}})),
    );
    assert_eq!(
        pages
            .find("Game information", "src:test:igdb")
            .unwrap()
            .help,
        "Wrong key"
    );
    // Remove keys clears every stored key after the second press.
    pages.press("Game information", "src:clear:igdb");
    let sent = pages.press("Game information", "src:clear:igdb");
    assert_eq!(ops(&sent), ["metadata.clear_key"]);
    assert_eq!(sent[0].payload["field"], "secret");
}

#[test]
fn a_typed_key_is_sent_once_and_never_shown_or_logged() {
    let mut pages = Pages::default();
    pages.reply(Then::Loaded("Game information"), Ok(status()));
    let key = "src:key:igdb:client_id";
    let line = pages.find("Game information", key).unwrap();
    assert_eq!(
        (line.kind.clone(), line.value.as_str()),
        (Kind::Secret, "common.notSet")
    );
    pages.secrets.0.insert(key.into(), " hunter2 ".into());
    assert!(!format!("{pages:?}").contains("hunter2"));
    assert!(
        pages
            .blocks("Game information")
            .iter()
            .flat_map(|b| &b.lines)
            .all(|l| !l.value.contains("hunter2") && !l.help.contains("hunter2"))
    );
    let sent = pages.submit(key);
    assert_eq!(ops(&sent), ["metadata.set_key"]);
    assert_eq!(sent[0].payload["value"], "hunter2");
    assert!(pages.secrets.0.is_empty(), "dropped once sent");
    assert_eq!(
        ops(&pages.submit(key)),
        ["metadata.clear_key"],
        "empty removes the key"
    );
    let mut locked = status();
    locked["keyring"] = json!("unavailable");
    pages.reply(Then::Loaded("Game information"), Ok(locked));
    assert!(!pages.find("Game information", key).unwrap().enabled);
}

#[test]
fn extensions_group_by_role_switch_check_scan_and_remove() {
    let mut pages = Pages::default();
    pages.reply(
        Then::Loaded("Extensions"),
        Ok(json!({"extensions": [
            {"id": "ps5", "name": "KytyPS5", "version": "1.2", "status": "ready",
             "roles": ["emulator"], "update": {"available": true}},
            {"id": "old", "name": "Old", "version": "0.1", "status": "update-required"},
            {"id": "heroic", "name": "Launcher", "version": "2", "status": "ready",
             "roles": ["launcher"], "disabled": true}
        ]})),
    );
    let blocks = pages.blocks("Extensions");
    let titles: Vec<&str> = blocks.iter().map(|b| b.title.as_str()).collect();
    assert_eq!(titles, ["Emulators", "Launchers", "ext.manage"]);
    assert_eq!(blocks[0].lines[0].value, "1.2 · Update available");
    assert_eq!(
        blocks[0].lines[1].key, "ext:on:old",
        "no roles and an update: an emulator"
    );
    assert_eq!(blocks[1].lines[0].kind, Kind::Switch(false));
    let sent = pages.press("Extensions", "ext:on:heroic");
    assert_eq!(
        sent[0].payload,
        json!({"hostId": "local", "id": "heroic", "enabled": true})
    );
    assert_eq!(
        ops(&pages.press("Extensions", "ext:check")),
        ["extensions.check_updates"]
    );
    let scan = pages.press("Extensions", "ext:scan");
    assert_eq!(scan[0].payload, json!({"type": "reload-library"}));
    assert!(pages.press("Extensions", "ext:rm:ps5").is_empty());
    let sent = pages.press("Extensions", "ext:rm:ps5");
    assert_eq!(ops(&sent), ["extensions.remove"]);
    let (_, next) = pages.reply(then(&sent[0]), Ok(json!({"ok": true})));
    assert_eq!(ops(&next), ["extensions.list", "extensions.sources.list"]);
    pages.reply(Then::Loaded("Extensions"), Ok(json!({"extensions": []})));
    assert_eq!(pages.blocks("Extensions")[0].lines[0].label, "ext.none");
}

#[test]
fn refused_location_removal_preserves_the_list_and_shows_the_host_message() {
    let mut pages = Pages::default();
    pages.reply(Then::Loaded("Downloads"), Ok(locations()));
    let key = "loc:rm:/games";
    let (cause, next) = pages.reply(
        Then::Acted(key.into(), "Downloads"),
        Err(json!({"message":"This location holds installed games"})),
    );
    assert!(cause.is_some() && next.is_empty());
    assert_eq!(pages.paths(), ["/games", "/fast"]);
    assert_eq!(
        pages.find("Downloads", key).unwrap().help,
        "This location holds installed games"
    );
}

#[test]
fn copies_of_removed_setups_show_only_when_there_are_some_and_one_goes_by_its_own_ids() {
    let mut pages = Pages::default();
    pages.reply(Then::Loaded("Downloads"), Ok(locations()));
    let titles = |pages: &Pages| -> Vec<String> {
        let blocks = pages.blocks("Downloads").into_iter();
        blocks.map(|block| block.title).collect()
    };
    pages.reply(
        Then::Copies("load".into()),
        Ok(json!({"ok": true, "copies": []})),
    );
    assert_eq!(titles(&pages), ["downloads.locations"]);
    // Not read is not none, also when the locations answer after it.
    pages.reply(
        Then::Copies("load".into()),
        Err(json!({"message": "unreadable"})),
    );
    pages.reply(Then::Loaded("Downloads"), Ok(locations()));
    let unread = pages.find("Downloads", "copies:unread").unwrap();
    assert_eq!((&*unread.help, unread.kind), ("Could not load", Kind::Info));
    pages.reply(
        Then::Copies("load".into()),
        Ok(json!({"ok": true, "copies": [
            {"setup": "ext-ea-app", "copy": "launch-1-2", "name": "EA app",
             "bytes": 1_610_612_736_u64, "made": 951_782_400},
            {"setup": "local-1", "copy": "two", "name": null, "bytes": null, "made": null}
        ]})),
    );
    assert_eq!(
        titles(&pages),
        ["downloads.locations", "downloads.setupCopies"]
    );
    let key = "copy:rm:ext-ea-app/launch-1-2";
    let row = pages.find("Downloads", key).unwrap();
    assert_eq!(
        (&*row.label, &*row.value),
        ("EA app", "29 Feb 2000 · 1.5 GB")
    );
    let unknown = pages.find("Downloads", "copy:rm:local-1/two").unwrap();
    assert_eq!((&*unknown.label, &*unknown.value), ("Unknown game", ""));

    assert!(pages.press("Downloads", key).is_empty(), "asks first");
    let sent = pages.press("Downloads", key);
    assert_eq!(ops(&sent), ["locations.remove-copy"]);
    assert_eq!(
        sent[0].payload,
        json!({"setup": "ext-ea-app", "copy": "launch-1-2"})
    );
    // Refused: the row stays and says so.
    let refused = json!({"ok": false, "error": "The setup of this copy exists"});
    let (cause, next) = pages.reply(then(&sent[0]), Ok(refused));
    assert!(cause.is_some());
    assert_eq!(ops(&next), ["locations.copies"], "read again");
    assert_eq!(
        pages.find("Downloads", key).unwrap().help,
        "Could not delete"
    );
    pages.reply(then(&sent[0]), Ok(json!({"ok": true, "copies": []})));
    assert_eq!(titles(&pages), ["downloads.locations"]);
}
