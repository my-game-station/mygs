use super::*;

fn game(raw: Value) -> Game {
    Game {
        id: "hades".into(),
        host_id: "local".into(),
        title: "Hades".into(),
        source: "steam".into(),
        online: true,
        raw,
    }
}

fn definitions() -> Value {
    json!({"definitions": [
        {"key": "display.aspect", "label": "Aspect ratio", "kind": "choice", "default": "fit",
         "scope": "game_on_device",
         "values": [{"value": "fit", "label": "Fit"}, {"value": "fill", "label": "Fill"},
                    {"value": "stretch", "label": "Stretch"}]},
        {"key": "display.hide_cursor", "label": "Hide cursor", "kind": "switch", "default": true,
         "scope": "game_on_device"},
        {"key": "input.virtual_pad", "label": "Virtual controller", "kind": "choice",
         "default": "auto", "scope": "game",
         "values": [{"value": "auto", "label": "Automatic"}, {"value": "xbox", "label": "Xbox"}]},
        {"key": "display.fps", "label": "Frame rate", "kind": "choice", "default": 60,
         "scope": "game_on_device"},
        {"key": "display.windowed", "label": "Window", "kind": "choice", "default": false,
         "scope": "game_on_device", "hidden": true,
         "values": [{"value": false, "label": "Fullscreen"}]},
    ]})
}

#[test]
fn the_panel_reads_the_definitions_and_the_games_values_with_this_devices_own() {
    let receiver = json!({"width": 1920, "height": 1080, "fps": 120, "hideCursor": false});
    let (panel, requests) = Panel::open(&game(json!({})), &receiver);
    assert_eq!(panel.tab, Tab::Display);
    let ops: Vec<_> = requests.iter().map(|r| r.1).collect();
    assert_eq!(
        ops,
        [
            "settings.definitions",
            "settings.resolve",
            "page.get",
            "layouts.list",
            "progress.get",
            "progress.backups.list",
            "compatibility.game.get",
            "compatibility.config.get",
            "compatibility.runners",
            "local.list",
            "store.library",
            "steam.cloud.pending"
        ]
    );
    let values = &requests[1].2;
    assert_eq!(values["gameId"], "hades");
    assert_eq!(values["deviceValues"]["display.resolution"], "1920x1080");
    assert_eq!(values["deviceValues"]["display.fps"], 120);
    assert_eq!(values["deviceValues"]["display.hide_cursor"], false);
    assert_eq!(values["deviceValues"]["display.aspect"], "fit");
    assert_eq!(device_values(&json!({}))["display.resolution"], "current");
}

#[test]
fn rows_say_default_or_changed_and_a_step_or_reset_writes_the_games_own_scope() {
    let receiver = json!({});
    let (mut panel, _) = Panel::open(&game(json!({})), &receiver);
    panel.reply(PanelThen::Definitions, Ok(definitions()), &receiver);
    panel.reply(
        PanelThen::Values,
        Ok(json!({"values": {
            "display.aspect": {"value": "fill", "source": "game_on_device"},
            "input.virtual_pad": {"value": "auto", "source": "default"},
        }})),
        &receiver,
    );
    let rows: Vec<_> = panel
        .rows()
        .into_iter()
        .filter(|row| stream::section(&row.key).is_none())
        .collect();
    let keys: Vec<_> = rows.iter().map(|r| r.key.as_str()).collect();
    // Registry order; a hidden definition and one outside the tab are left out.
    assert_eq!(
        keys,
        ["display.aspect", "display.hide_cursor", "input.virtual_pad"]
    );
    assert_eq!((rows[0].value.as_str(), rows[0].changed), ("Fill", true));
    assert_eq!((rows[1].value.as_str(), rows[1].changed), ("On", false));
    assert_eq!(rows[2].value, "Automatic");
    let (then, op, payload) = panel.step("display.aspect", 1).unwrap();
    assert_eq!(
        (op, then),
        ("settings.set", PanelThen::Set("display.aspect".into()))
    );
    assert_eq!(
        payload,
        json!({"key": "display.aspect", "scope": "game_on_device", "gameId": "hades", "value": "stretch"})
    );
    assert_eq!(panel.step("display.aspect", -1).unwrap().2["value"], "fit");
    assert_eq!(
        panel.step("display.hide_cursor", 1).unwrap().2["value"],
        false
    );
    assert_eq!(
        panel.step("input.virtual_pad", 1).unwrap().2["scope"],
        "game"
    );
    let (_, _, reset) = panel.reset("display.aspect").unwrap();
    assert_eq!(reset["value"], Value::Null);
    assert!(
        panel.reset("input.virtual_pad").is_none(),
        "nothing to reset"
    );
    // A write reads the values back; a refusal shows its words.
    let again = panel.reply(
        PanelThen::Set("display.aspect".into()),
        Ok(json!({"ok": true})),
        &receiver,
    );
    assert_eq!(again[0].1, "settings.resolve");
    panel.reply(
        PanelThen::Set("display.aspect".into()),
        Ok(json!({"ok": false, "error": "Not allowed"})),
        &receiver,
    );
    assert_eq!(panel.error.as_deref(), Some("Not allowed"));
}

#[test]
fn maintenance_offers_the_stores_actions_then_hide_or_show() {
    let caps = Caps {
        update: true,
        verify: true,
        repair: true,
        ..Caps::default()
    };
    let ids: Vec<_> = maintenance(caps, false, false)
        .iter()
        .map(|r| (r.id, r.label))
        .collect();
    assert_eq!(
        ids,
        [
            ("update", "Update"),
            ("verify", "Verify"),
            ("repair", "Repair"),
            ("hide", "Hide")
        ]
    );
    let only_verify = Caps {
        verify: true,
        ..Caps::default()
    };
    assert_eq!(
        maintenance(only_verify, true, false)[0].label,
        "Verify and repair"
    );
    assert_eq!(maintenance(Caps::default(), true, false)[0].id, "show");
    // Uninstall asks first (its dialog); a game the owner added can leave the library.
    let uninstall = Caps {
        uninstall: true,
        ..Caps::default()
    };
    let ids: Vec<_> = maintenance(uninstall, false, true)
        .iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ids, ["uninstall", "remove-local", "hide"]);
}

#[test]
fn about_lists_only_what_is_known() {
    let g = game(
        json!({"source_id": 1145360, "version": "1.38", "size": 15_032_385_536u64,
                            "info": {"year": 2020, "genres": ["Action", "Roguelike"]}}),
    );
    let about = about(&g, "This host");
    assert_eq!(about[0].title, "Game");
    assert_eq!(
        about[0].rows,
        [
            ("Store", "Steam".into()),
            ("Version", "1.38".into()),
            ("Released", "2020".into()),
            ("Genres", "Action, Roguelike".into()),
        ]
    );
    assert_eq!(
        about[1].rows,
        [
            ("Status", "Installed".into()),
            ("Size", "14.0 GB".into()),
            ("Host", "This host".into())
        ]
    );
    assert_eq!(format_bytes(512.0), "512 B");
    assert_eq!(format_bytes(1536.0), "1.5 KB");
}

#[test]
fn stale_source_write_reloads_and_old_replies_do_not_replace_a_newer_page() {
    let (mut p, _) = Panel::open(&game(json!({})), &Value::Null);
    let next_write = |p: &Panel| {
        p.source_epoch.set(p.source_epoch.get() + 1);
        PanelThen::SourceWrite(p.source_epoch.get())
    };
    let first = next_write(&p);
    let read = p.reply(
        first,
        Err(json!({"category":"conflict","code":"page-stale"})),
        &Value::Null,
    );
    assert_eq!(read[0].1, "page.get");
    assert_eq!(read[0].2, json!({"game":"hades","hostId":"local"}));
    assert_eq!(p.error.as_deref(), Some("Could not save"));
    let second = next_write(&p);
    let third = next_write(&p);
    let answer = |revision| Ok(json!({"page":{"revision":revision,"sections":[]}}));
    p.reply(third, answer(3), &Value::Null);
    p.reply(second, answer(2), &Value::Null);
    p.reply(read[0].0.clone(), answer(1), &Value::Null);
    assert_eq!(p.page["revision"], 3);
    assert!(p.error.is_none());
}

#[test]
fn a_refused_confirmed_button_stays_open_for_retry() {
    let (mut p, _) = Panel::open(&game(json!({})), &Value::Null);
    let button = json!({"kind":"button","id":"apply","label":"Apply","confirm":"Apply?"});
    p.page = json!({"sections":[{"surface":"panel","tab":"source","items":[button]}]});
    p.tab = Tab::Source;
    p.field = fields::Draft::new(&button);
    let (then, op, payload) = p.source_request("apply", 1).unwrap();
    assert_eq!(op, "page.run");
    assert_eq!(
        payload,
        json!({"hostId":"local","game":"hades","item":"apply"})
    );
    p.reply(then.clone(), Err(json!({"code":"busy"})), &Value::Null);
    let field = p.field.as_ref().unwrap();
    assert!(field.error.is_some() && !field.submitting);
    p.reply(then, Ok(json!({"message":"Changed."})), &Value::Null);
    assert!(p.field.is_none());
}

#[test]
fn source_status_uses_the_commands_sentence_or_a_queued_job() {
    let reply = json!({"message":"Installed cheats."});
    assert_eq!(
        source::action_message("Apply", false, &reply),
        "Installed cheats."
    );
    assert_eq!(
        source::action_message("Apply", false, &Value::Null),
        "Apply done"
    );
    assert_eq!(
        source::action_message("Apply", true, &reply),
        "Apply queued"
    );
    assert_eq!(
        source::action_message("Apply", false, &json!({"message":"x".repeat(500)})).len(),
        200
    );
}

#[test]
fn host_choices_filter_display_steps_and_reject_stale_writes() {
    let (mut panel, _) = Panel::open(&game(json!({})), &json!({}));
    let key = "display.fps";
    panel.definitions.insert(key.into(),json!({"key":key,"kind":"choice","values":[{"value":60,"label":"60"},{"value":90,"label":"90"},{"value":120,"label":"120"}]}));
    panel.page = json!({"standard":{"display.fps":{"level":"honoured","values":[120,60]}}});
    assert_eq!(
        panel.options(key, &panel.definitions[key]),
        vec![(json!(60), "60".into()), (json!(120), "120".into())]
    );
    assert!(panel.set(key, json!(90)).is_none());
    panel.page["standard"][key]["level"] = json!("fixed");
    assert!(panel.step(key, 1).is_none());
}

#[test]
fn the_pad_of_another_hosts_game_is_changed_only_when_it_is_not_automatic() {
    const PAD: &str = "input.virtual_pad";
    let (mut p, _) = Panel::open(&game(json!({})), &Value::Null);
    p.host = "den".into();
    p.reply(PanelThen::Definitions, Ok(definitions()), &Value::Null);
    for (pad, changed) in [("auto", false), ("xbox", true), ("auto", false)] {
        let reply = json!({"values": {(PAD): pad}});
        p.reply(PanelThen::RemotePad, Ok(reply), &Value::Null);
        let row = p.rows().into_iter().find(|r| r.key == PAD).unwrap();
        assert_eq!((row.changed, p.can_reset(PAD)), (changed, changed), "{pad}");
    }
}

/// The host sends the registry's English; an Arabic panel says it as Settings does.
#[test]
fn settings_and_their_values_are_named_in_the_apps_language() {
    use crate::i18n::{Language, open, setting_text};
    let label = json!("Aspect ratio");
    let def = json!({"key": "display.aspect", "kind": "choice", "label": label,
        "values": [{"value": "fit", "label": "Fit"}, {"value": null, "label": "Odd"}]});
    let see = || (named("display.aspect", None, &label), choices(&def));
    open(Language::Ar);
    let (name, values) = see();
    open(Language::En);
    let arabic = |id| setting_text(Language::Ar, id, "");
    assert_eq!(name, arabic("display.aspect"));
    assert_eq!(values[0], (json!("fit"), arabic("display.aspect=fit")));
    assert!(!name.is_empty() && values[1].1 == "Odd", "no word is lost");
    assert_eq!(see().0, "Aspect ratio");
}
