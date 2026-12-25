use mygs_page::*;
use serde_json::{Value, json};

const EXAMPLE: &str = include_str!("fixtures/served-example.json");

#[test]
fn the_served_example_round_trips() {
    let v: Value = serde_json::from_str(EXAMPLE).unwrap();
    let d: Description = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(serde_json::to_value(&d).unwrap(), v);
    assert_eq!(d.sections.len(), 6);
    assert_eq!(d.source.as_ref().unwrap().kind, SourceKind::Extension);
    let vsync = &d.sections[0].items[0];
    assert_eq!(
        (vsync.scope, vsync.restart, vsync.from),
        (
            Some(Scope::GameOnDevice),
            Some(Restart::Restart),
            Some(ValueFrom::GameOnDevice)
        )
    );
    assert!(matches!(
        d.sections[1].items[0].kind,
        Kind::ToggleList { .. }
    ));
    assert_eq!(d.sections[3].surface, Surface::Banner);
    assert!(matches!(
        d.sections[4].items[0].kind,
        Kind::Button { launch: true, .. }
    ));
}

#[test]
fn unknown_kinds_and_keys_parse() {
    let item: Item =
        serde_json::from_value(json!({"id": "x", "label": "X", "kind": "hologram", "beam": 3}))
            .unwrap();
    assert_eq!(item.kind, Kind::Unknown);
    let s: Section = serde_json::from_value(
        json!({"id": "s", "surface": "panel", "tab": "source", "title": "S", "future": true}),
    )
    .unwrap();
    assert!(s.items.is_empty() && s.revision.is_empty());
}

#[test]
fn the_source_form_has_no_host_fields() {
    assert_eq!(
        serde_json::to_value(Description::default()).unwrap(),
        json!({"sections": []})
    );
    let b: Item =
        serde_json::from_value(json!({"id": "b", "label": "B", "kind": "button"})).unwrap();
    assert_eq!(
        serde_json::to_value(&b).unwrap(),
        json!({"id": "b", "label": "B", "kind": "button"})
    );
}

#[test]
fn scopes_read_narrowest_first() {
    assert_eq!(
        ORDER,
        [
            Scope::GameOnDevice,
            Scope::Device,
            Scope::Game,
            Scope::Machine
        ]
    );
    assert_eq!(ITEM_KINDS.len(), 17);
    assert_eq!(SURFACES, ["hero", "panel", "menu", "banner", "overlay"]);
}

#[test]
fn standard_and_job_id_are_served_only_when_set() {
    let d: Description = serde_json::from_str(EXAMPLE).unwrap();
    assert!(d.standard.is_empty());
    assert!(
        d.sections
            .iter()
            .flat_map(|s| &s.items)
            .all(|i| i.job_id.is_none())
    );
    let text = serde_json::to_string(&d).unwrap();
    assert!(
        !text.contains("\"standard\"") && !text.contains("\"job_id\""),
        "{text}"
    );

    let job = "0b9c2f8e-2d5c-4a43-9d0e-6f1b2c3d4e5f";
    let d: Description = serde_json::from_value(json!({
        "sections": [{"id": "s", "surface": "hero", "items": [
            {"id": "build", "kind": "button", "label": "Build", "job": true, "job_id": job}]}],
        "standard": {"display.fps": {"level": "honoured", "values": [30, 60]}}}))
    .unwrap();
    assert_eq!(d.sections[0].items[0].job_id.as_deref(), Some(job));
    assert_eq!(d.standard["display.fps"].level, standard::Level::Honoured);
    let v = serde_json::to_value(&d).unwrap();
    assert_eq!(v["sections"][0]["items"][0]["job_id"], job);
    assert_eq!(
        v["standard"]["display.fps"],
        json!({"level": "honoured", "live": "next_launch", "applier": "source", "values": [30, 60]})
    );
}

/// KytyPS5's installed milestone 1 adapter still sends `alias` on items (the source form).
#[test]
fn an_item_with_an_alias_key_still_parses() {
    let d: Description = serde_json::from_value(json!({"sections": [{"id": "c",
        "surface": "panel", "title": "Cheats", "items": [{"id": "cheats", "kind": "toggle_list",
        "alias": "cheats", "label": "Cheats", "scope": "game", "default": [], "entries": []}]}]}))
    .unwrap();
    assert_eq!(d.sections[0].items[0].id, "cheats");
}

/// The Mods tab and an orderable toggle list (extension types); a list without the
/// key stays not orderable and serialises without it.
#[test]
fn an_orderable_toggle_list_round_trips() {
    let v = json!({"id": "s", "surface": "panel", "tab": "mods", "title": "Mods", "items": [
        {"id": "mods", "kind": "toggle_list", "label": "Mods", "scope": "game",
         "orderable": true, "entries": [{"id": "b", "label": "B"}, {"id": "a", "label": "A"}]}]});
    let s: Section = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(s.tab, Some(Tab::Mods));
    assert!(matches!(
        &s.items[0].kind,
        Kind::ToggleList { orderable: true, entries } if entries[0].id == "b"
    ));
    assert_eq!(serde_json::to_value(&s).unwrap(), v);
    let plain: Item = serde_json::from_value(
        json!({"id": "c", "kind": "toggle_list", "label": "C", "scope": "game", "entries": []}),
    )
    .unwrap();
    assert!(matches!(
        plain.kind,
        Kind::ToggleList {
            orderable: false,
            ..
        }
    ));
    assert!(
        serde_json::to_value(&plain)
            .unwrap()
            .get("orderable")
            .is_none()
    );
}

/// The served Settings page the desktop, phone and TV renderers build against.
#[test]
fn settings_fixture_round_trips() {
    let v: Value = serde_json::from_str(include_str!("fixtures/settings-served.json")).unwrap();
    let d: Description = serde_json::from_value(v.clone()).unwrap();
    let all = || d.sections.iter().flat_map(|s| &s.items);
    assert!(all().all(|i| i.reach.is_some()));
    // A newer host's kind parses as Unknown; everything else round-trips as written.
    let future = all().find(|i| i.kind == Kind::Unknown).unwrap();
    assert_eq!(future.id, "display.colour_profile");
    let mut expected = v.clone();
    expected["sections"][2]["items"][2] = json!({"id": "display.colour_profile",
        "kind": "unknown", "label": "Colour profile", "scope": "device", "reach": "anywhere"});
    assert_eq!(serde_json::to_value(&d).unwrap(), expected);

    let mut stamped = d.clone();
    revision::stamp(&mut stamped);
    assert_eq!(stamped, d, "revisions are revision::stamp's");
    let mut settled = d.clone();
    reach::settle(&mut settled);
    assert_eq!(settled, d, "reaches are reach::settle's");

    let path = all().find(|i| i.id == "storage.default_location").unwrap();
    assert_eq!(
        (path.locked.as_deref(), path.reach, &path.value),
        (Some("Den"), Some(Reach::Host), &Value::Null)
    );
    let Kind::Choice { options, .. } = &all().find(|i| i.id == "streaming.fec").unwrap().kind
    else {
        panic!()
    };
    assert!(options[2].locked && options[2].reach == Some(Reach::Host));
    for kind in [
        "switch", "choice", "slider", "number", "text", "path", "list", "colour", "info",
    ] {
        assert!(all().any(|i| v_kind(i) == kind), "{kind}");
    }

    let find = |id: &str| all().find(|i| i.id == id).unwrap();
    assert!(find("hosting.internet_play").advanced);
    assert!(
        find("hosting.public_address")
            .visible_if
            .as_ref()
            .unwrap()
            .not
    );
    assert_eq!(find("streaming.video_codec").facts.len(), 2);

    // Valid as a source too: sanitize drops only the unknown item.
    let (_, warnings) = validate::sanitize(d.clone(), validate::PageKind::Settings).unwrap();
    assert_eq!(
        warnings,
        ["dropped item \"display.colour_profile\": unknown kind"]
    );
}

fn v_kind(i: &Item) -> String {
    serde_json::to_value(i).unwrap()["kind"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn advanced_rows_negated_conditions_and_facts_round_trip() {
    let v = json!({"id": "a", "kind": "switch", "label": "A", "scope": "device",
        "advanced": true, "visible_if": {"key": "b", "equals": 0, "not": true},
        "facts": [{"label": "Host encoder", "value": "HEVC"}, {"label": "Device", "value": "H.264"}]});
    let i: Item = serde_json::from_value(v.clone()).unwrap();
    assert!(i.advanced && i.visible_if.as_ref().unwrap().not);
    assert_eq!(
        i.facts[1],
        Fact {
            label: "Device".into(),
            value: "H.264".into()
        }
    );
    assert_eq!(serde_json::to_value(&i).unwrap(), v);
    let plain: Item = serde_json::from_value(json!({"id": "a", "kind": "switch", "label": "A",
        "visible_if": {"key": "b", "equals": 0}}))
    .unwrap();
    let text = serde_json::to_string(&plain).unwrap();
    assert!(!plain.advanced && plain.facts.is_empty());
    assert!(
        !text.contains("advanced") && !text.contains("facts") && !text.contains("not"),
        "{text}"
    );
}

#[test]
fn negated_visible_if_takes_the_same_key_checks_and_facts_are_served_only() {
    let d: Description = serde_json::from_value(json!({"sections": [{"id": "s",
        "surface": "panel", "title": "S", "items": [
        {"id": "on", "kind": "switch", "label": "On", "scope": "device", "default": false,
         "facts": [{"label": "L", "value": "V"}]},
        {"id": "ok", "kind": "switch", "label": "Ok", "scope": "device",
         "visible_if": {"key": "on", "equals": false, "not": true}},
        {"id": "bad_value", "kind": "switch", "label": "Bad", "scope": "device",
         "visible_if": {"key": "on", "equals": 3, "not": true}},
        {"id": "bad_key", "kind": "switch", "label": "Bad", "scope": "device",
         "visible_if": {"key": "missing", "equals": false, "not": true}},
        {"id": "self", "kind": "switch", "label": "Bad", "scope": "device",
         "visible_if": {"key": "self", "equals": false, "not": true}}]}]}))
    .unwrap();
    let (d, warnings) = validate::sanitize(d, validate::PageKind::Settings).unwrap();
    let items = &d.sections[0].items;
    assert_eq!(
        items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
        ["on", "ok"],
        "{warnings:?}"
    );
    assert!(items[0].facts.is_empty());
    assert!(items[1].visible_if.as_ref().unwrap().not);
}

#[test]
fn a_locked_item_loses_its_facts_and_keeps_advanced() {
    let mut d: Description = serde_json::from_value(json!({"sections": [{"id": "s",
        "surface": "panel", "title": "S", "items": [
        {"id": "p", "kind": "path", "label": "P", "scope": "machine", "advanced": true,
         "facts": [{"label": "Free", "value": "SECRET 120 GB"}]}]}]}))
    .unwrap();
    reach::settle(&mut d);
    reach::for_remote(&mut d, &reach::RemoteViewer { host: "Den" });
    let p = &d.sections[0].items[0];
    assert!(p.facts.is_empty() && p.advanced && p.locked.is_some());
}
