use mygs_page::validate::{PageKind, sanitize};
use mygs_page::*;
use serde_json::{Value, json};

/// The page sources frozen before reach: the served example and the
/// protocol 2 and 3 test adapters' pages, with the page kind each is sanitized as.
const OLD: [(&str, &str, PageKind); 5] = [
    (
        "served-example",
        include_str!("fixtures/served-example.json"),
        PageKind::Game,
    ),
    (
        "test-adapter-extension",
        include_str!("fixtures/pre-reach/test-adapter-extension.source.json"),
        PageKind::Extension,
    ),
    (
        "test-adapter-game",
        include_str!("fixtures/pre-reach/test-adapter-game.source.json"),
        PageKind::Game,
    ),
    (
        "test-store-extension",
        include_str!("fixtures/pre-reach/test-store-extension.source.json"),
        PageKind::Extension,
    ),
    (
        "test-store-extension-local",
        include_str!("fixtures/pre-reach/test-store-extension-local.source.json"),
        PageKind::Extension,
    ),
];

fn sanitized(source: &str, kind: PageKind) -> Value {
    let d: Description = serde_json::from_str(source).unwrap();
    let (d, warnings) = sanitize(d, kind).unwrap();
    json!({"page": d, "warnings": warnings})
}

fn strip_reach(v: &mut Value) {
    match v {
        Value::Object(m) => {
            m.remove("reach");
            m.values_mut().for_each(strip_reach);
        }
        Value::Array(a) => a.iter_mut().for_each(strip_reach),
        _ => {}
    }
}

#[test]
fn old_fixtures_sanitize_as_before() {
    let frozen: [&str; 5] = [
        include_str!("fixtures/pre-reach/served-example.json"),
        include_str!("fixtures/pre-reach/test-adapter-extension.json"),
        include_str!("fixtures/pre-reach/test-adapter-game.json"),
        include_str!("fixtures/pre-reach/test-store-extension.json"),
        include_str!("fixtures/pre-reach/test-store-extension-local.json"),
    ];
    for ((name, source, kind), frozen) in OLD.into_iter().zip(frozen) {
        let mut now = sanitized(source, kind);
        strip_reach(&mut now);
        let before: Value = serde_json::from_str(frozen).unwrap();
        assert_eq!(now, before, "{name}");
    }
}

fn item(v: Value) -> Item {
    serde_json::from_value(v).unwrap()
}

fn page(items: Value) -> Description {
    serde_json::from_value(
        json!({"sections": [{"id": "s", "surface": "panel", "title": "S", "items": items}]}),
    )
    .unwrap()
}

fn settled(items: Value) -> Description {
    let mut d = page(items);
    reach::settle(&mut d);
    d
}

#[test]
fn path_secret_list_and_command_text_are_always_host() {
    let d = settled(json!([
        {"id": "p", "kind": "path", "label": "P", "scope": "machine", "reach": "anywhere"},
        {"id": "k", "kind": "secret", "label": "K", "scope": "machine", "reach": "anywhere"},
        {"id": "l", "kind": "list", "label": "L", "scope": "machine", "reach": "anywhere"},
        {"id": "c", "kind": "text", "format": "command", "label": "C", "scope": "machine",
         "reach": "anywhere"},
        {"id": "r", "kind": "rows", "label": "R", "rows": [], "folder": "/x", "reach": "anywhere"},
        {"id": "t", "kind": "text", "label": "T", "scope": "machine"},
        {"id": "s", "kind": "switch", "label": "S", "scope": "device"},
    ]));
    let reaches: Vec<_> = d.sections[0].items.iter().map(|i| i.reach).collect();
    let h = Some(Reach::Host);
    let a = Some(Reach::Anywhere);
    assert_eq!(reaches, [h, h, h, h, h, a, a]);
}

#[test]
fn an_extension_may_lower_but_never_raise() {
    let lowered = item(
        json!({"id": "s", "kind": "switch", "label": "S", "scope": "device",
        "reach": "host"}),
    );
    assert_eq!(reach::effective(&lowered), Reach::Host);
    let switch = item(
        json!({"id": "s", "kind": "switch", "label": "S", "scope": "device",
        "reach": "remote_switch"}),
    );
    assert_eq!(reach::effective(&switch), Reach::RemoteSwitch);
    let raised = item(
        json!({"id": "p", "kind": "path", "label": "P", "scope": "machine",
        "reach": "anywhere"}),
    );
    assert_eq!(reach::ceiling(&raised), Reach::Host);
    assert_eq!(reach::effective(&raised), Reach::Host);
    let malformed = item(
        json!({"id": "s", "kind": "switch", "label": "S", "scope": "device",
        "reach": 7}),
    );
    assert_eq!(malformed.reach, None);
    assert_eq!(reach::effective(&malformed), Reach::Anywhere);
}

#[test]
fn unknown_reach_word_is_host() {
    let i = item(
        json!({"id": "s", "kind": "switch", "label": "S", "scope": "device",
        "reach": "everywhere"}),
    );
    assert_eq!(i.reach, Some(Reach::Host));
    let c: Choice =
        serde_json::from_value(json!({"value": "a", "label": "A", "reach": "galaxy"})).unwrap();
    assert_eq!(c.reach, Some(Reach::Host));
}

#[test]
fn button_remote_flag_maps_onto_reach() {
    let local = item(json!({"id": "b", "kind": "button", "label": "B"}));
    assert_eq!(reach::effective(&local), Reach::Host);
    let remote = item(json!({"id": "b", "kind": "button", "label": "B", "remote": true}));
    assert_eq!(reach::effective(&remote), Reach::Anywhere);
    // A declared host reach wins over remote: true, and the settled button is not remote.
    let mut d = settled(json!([
        {"id": "b", "kind": "button", "label": "B", "remote": true, "reach": "host"}]));
    let b = &mut d.sections[0].items[0];
    assert_eq!((b.reach, b.remote), (Some(Reach::Host), false));
}

#[test]
fn a_choice_is_never_looser_than_its_item() {
    let d = settled(
        json!([{"id": "c", "kind": "choice", "label": "C", "scope": "device",
        "reach": "host", "options": [
            {"value": "a", "label": "A", "reach": "anywhere"},
            {"value": "b", "label": "B"}]}]),
    );
    let Kind::Choice { options, .. } = &d.sections[0].items[0].kind else {
        panic!()
    };
    assert!(options.iter().all(|o| o.reach == Some(Reach::Host)));
}

#[test]
fn remote_viewer_gets_host_items_locked_without_value() {
    let mut d = settled(json!([
        {"id": "p", "kind": "path", "label": "Games folder", "help": "Where games go",
         "scope": "machine", "default": "/home/a/Games", "value": "/home/a/Games",
         "from": "machine", "translations": {"ar": {"label": "L", "help": "H"}}},
        {"id": "r", "kind": "rows", "label": "Content", "rows": [], "folder": "/home/a/x"},
        {"id": "s", "kind": "switch", "label": "S", "scope": "device", "default": true,
         "value": false, "from": "device", "help": "Kept"},
    ]));
    reach::for_remote(&mut d, &reach::RemoteViewer { host: "Den" });
    let [p, r, s] = &d.sections[0].items[..] else {
        panic!()
    };
    assert_eq!(p.locked.as_deref(), Some("Den"));
    assert_eq!(
        (p.label.as_str(), p.reach),
        ("Games folder", Some(Reach::Host))
    );
    assert!(p.value.is_null() && p.default.is_null() && p.from.is_none() && p.help.is_none());
    assert!(p.translations["ar"].help.is_none() && p.translations["ar"].label.is_some());
    assert!(matches!(p.kind, Kind::Path { .. }));
    assert!(matches!(&r.kind, Kind::Rows { folder: None, .. }));
    assert_eq!(r.locked.as_deref(), Some("Den"));
    assert!(s.locked.is_none() && s.value == json!(false) && s.help.is_some());
    let text = serde_json::to_string(&d).unwrap();
    assert!(!text.contains("/home/a"), "{text}");
}

#[test]
fn remote_viewer_gets_disallowed_choices_locked() {
    let mut d = settled(
        json!([{"id": "c", "kind": "choice", "label": "C", "scope": "device",
        "options": [
            {"value": "default", "label": "Use default"},
            {"value": "download", "label": "Download", "reach": "remote_switch"}]}]),
    );
    reach::for_remote(&mut d, &reach::RemoteViewer { host: "Den" });
    let i = &d.sections[0].items[0];
    assert!(i.locked.is_none());
    let Kind::Choice { options, .. } = &i.kind else {
        panic!()
    };
    assert_eq!(
        options.iter().map(|o| o.locked).collect::<Vec<_>>(),
        [false, true]
    );
    let v = serde_json::to_value(i).unwrap();
    assert!(v["options"][0].get("locked").is_none());
    assert_eq!(v["options"][1]["locked"], true);
}

#[test]
fn local_owner_sees_everything_unlocked() {
    for r in [Reach::Anywhere, Reach::RemoteSwitch, Reach::Host] {
        assert!(reach::allows(r, None));
    }
    let viewer = reach::RemoteViewer { host: "Den" };
    assert!(reach::allows(Reach::Anywhere, Some(&viewer)));
    assert!(!reach::allows(Reach::RemoteSwitch, Some(&viewer)));
    assert!(!reach::allows(Reach::Host, Some(&viewer)));
    assert!(Reach::Anywhere < Reach::RemoteSwitch && Reach::RemoteSwitch < Reach::Host);
}

#[test]
fn settings_pages_take_device_and_machine_scopes_only() {
    let d: Description = serde_json::from_value(json!({"sections": [
        {"id": "general", "surface": "panel", "title": "General", "items": [
            {"id": "a", "kind": "switch", "label": "A", "scope": "device", "default": true},
            {"id": "b", "kind": "switch", "label": "B", "scope": "machine", "default": true},
            {"id": "c", "kind": "switch", "label": "C", "scope": "game_on_device"},
            {"id": "d", "kind": "button", "label": "D", "launch": true}]},
        {"id": "tabbed", "surface": "panel", "tab": "display", "title": "T", "items": [
            {"id": "e", "kind": "switch", "label": "E", "scope": "device"}]},
        {"id": "menu", "surface": "menu", "items": [
            {"id": "f", "kind": "button", "label": "F", "launch": true}]}]}))
    .unwrap();
    let (d, warnings) = sanitize(d, PageKind::Settings).unwrap();
    let ids: Vec<_> = d
        .sections
        .iter()
        .flat_map(|s| s.items.iter().map(|i| i.id.as_str()))
        .collect();
    assert_eq!(ids, ["a", "b"], "{warnings:?}");
}

#[test]
fn sanitize_settles_reach_and_clears_locks() {
    let d = page(json!([
        {"id": "p", "kind": "path", "label": "P", "scope": "machine", "locked": "Den"},
        {"id": "c", "kind": "choice", "label": "C", "scope": "device",
         "options": [{"value": "a", "label": "A", "locked": true}]}]));
    let (d, _) = sanitize(d, PageKind::Extension).unwrap();
    let [p, c] = &d.sections[0].items[..] else {
        panic!()
    };
    assert_eq!((p.reach, p.locked.as_deref()), (Some(Reach::Host), None));
    let Kind::Choice { options, .. } = &c.kind else {
        panic!()
    };
    assert_eq!(
        (options[0].reach, options[0].locked),
        (Some(Reach::Anywhere), false)
    );
}

#[test]
fn a_locked_item_of_every_kind_keeps_only_its_label_and_kind() {
    let common = json!({"help": "SECRET-help", "disabled_reason": "SECRET-reason",
        "icon": "SECRET-icon", "reach": "host",
        "translations": {"ar": {"label": "Label-ar", "help": "SECRET-tr-help"}}});
    let items = json!([
        {"id": "a", "kind": "switch", "scope": "device", "default": true, "value": false},
        {"id": "b", "kind": "choice", "scope": "device", "default": "SECRET-x",
         "options": [{"value": "SECRET-x", "label": "SECRET-opt"}]},
        {"id": "c", "kind": "multi", "scope": "device",
         "options": [{"value": "SECRET-y", "label": "SECRET-opt2"}], "max_items": 1},
        {"id": "d", "kind": "slider", "scope": "device", "min": 7771, "max": 7779,
         "unit": "SECRET-unit", "stops": [{"value": 7775, "label": "SECRET-stop"}]},
        {"id": "e", "kind": "number", "scope": "device", "min": 7771, "max": 7779,
         "value": 7777},
        {"id": "f", "kind": "text", "scope": "device", "nullable": true,
         "null_label": "SECRET-null", "value": "SECRET-text"},
        {"id": "g", "kind": "secret", "scope": "device", "value": "SECRET-pass"},
        {"id": "h", "kind": "path", "scope": "machine", "nullable": true,
         "null_label": "SECRET-null2", "value": "/SECRET/path"},
        {"id": "i", "kind": "list", "entry": "path", "scope": "machine",
         "value": ["/SECRET/entry"]},
        {"id": "j", "kind": "colour", "scope": "device", "nullable": true,
         "null_label": "SECRET-null3", "palette": [{"value": "#123456", "label": "SECRET-pal"}]},
        {"id": "k", "kind": "range", "scope": "device", "min": 7771, "max": 7779,
         "value": [7772, 7778]},
        {"id": "l", "kind": "info", "text": "SECRET-info", "copy": true},
        {"id": "m", "kind": "button", "confirm": "SECRET-confirm", "danger": true},
        {"id": "n", "kind": "toggle_list", "scope": "game",
         "entries": [{"id": "SECRET-e", "label": "SECRET-entry", "description": "SECRET-d"}]},
        {"id": "o", "kind": "rows", "rows": [{"label": "SECRET-row", "value": "SECRET-v"}],
         "folder": "/SECRET/folder"},
        {"id": "p", "kind": "cards", "cards": [{"id": "SECRET-c", "label": "SECRET-card"}]},
        {"id": "q", "kind": "progress", "job": "SECRET-job"},
    ]);
    let items: Vec<Value> = items
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            let mut i = i.clone();
            i["label"] = json!(format!("Label-{}", i["id"].as_str().unwrap()));
            for (k, v) in common.as_object().unwrap() {
                i[k] = v.clone();
            }
            i
        })
        .collect();
    let mut d = page(json!(items));
    for i in d.sections.iter_mut().flat_map(|s| s.items.iter_mut()) {
        i.from = Some(ValueFrom::Device);
        i.job_id = Some("SECRET-jobid".into());
    }
    reach::settle(&mut d);
    reach::for_remote(&mut d, &reach::RemoteViewer { host: "Den" });
    let text = serde_json::to_string(&d).unwrap();
    for leak in ["SECRET", "777", "#123456", "device"] {
        assert!(!text.contains(leak), "{leak} in {text}");
    }
    for (i, source) in d.sections[0].items.iter().zip(&items) {
        assert_eq!(i.locked.as_deref(), Some("Den"));
        assert_eq!(i.label, source["label"].as_str().unwrap());
        assert_eq!(i.translations["ar"].label.as_deref(), Some("Label-ar"));
        assert_eq!(serde_json::to_value(i).unwrap()["kind"], source["kind"]);
    }
}

#[test]
fn an_unknown_word_reads_as_the_plain_one() {
    let d: Description = serde_json::from_value(json!({"sections": [
        {"id": "s", "surface": "panel", "title": "S", "tab": "source", "items": [
            {"id": "a", "kind": "choice", "label": "A", "scope": "game", "restart": "someday",
             "from": "elsewhere", "presentation": "carousel",
             "options": [{"value": "x", "label": "X"}]},
            {"id": "b", "kind": "text", "label": "B", "scope": "game", "format": "sealed"},
            {"id": "c", "kind": "switch", "label": "C", "scope": "galaxy"}
        ]}
    ]}))
    .expect("one new word never fails the whole page");
    let items = &d.sections[0].items;
    assert_eq!((items[0].restart, items[0].from), (None, None));
    let plain = |k: &Kind| {
        matches!(
            k,
            Kind::Choice {
                presentation: None,
                ..
            }
        )
    };
    assert!(plain(&items[0].kind));
    let malformed = json!({"id": "b", "kind": "text", "label": "B", "format": ["command"]});
    assert!(serde_json::from_value::<Item>(malformed).is_err());
    // A text format this build does not know may be a command: the host's own.
    assert_eq!(reach::effective(&items[1]), Reach::Host);
    let (d, warnings) = sanitize(d, PageKind::Game).unwrap();
    let ids: Vec<_> = d.sections[0].items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["a", "b"], "{warnings:?}");
}
