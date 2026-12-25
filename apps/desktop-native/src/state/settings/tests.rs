use super::testing::{Host, desktop, open, serve};
use super::*;

fn keys(rows: &[Row]) -> Vec<&str> {
    rows.iter().map(|r| r.key.as_str()).collect()
}

/// Sends `request` to the host; returns what the page sends next.
fn send(page: &mut SettingsPage, host: &mut Host, request: Request, d: &mut Value) -> Vec<Request> {
    serve(page, host, vec![request], d)
}

#[test]
fn categories_keep_the_web_order_and_game_information_needs_this_host() {
    assert_eq!(CATEGORIES[0].0, "Appearance");
    assert_eq!(CATEGORIES[9].0, "About");
    assert_eq!(
        shown_categories(true),
        [
            "Appearance",
            "Picture",
            "Compatibility",
            "Downloads",
            "Streaming",
            "Input",
            "Hosting",
            "Extensions",
            "Game information",
            "About"
        ]
    );
    assert!(!category_shown("Game information", false));
}

#[test]
fn bindings_follow_the_registry_store_locations() {
    let of = |key: &str| registry::find(key).and_then(binding);
    assert_eq!(
        of("app.language"),
        Some(Binding::Desktop("language".into()))
    );
    assert_eq!(of("display.fps"), Some(Binding::Receiver("fps".into())));
    assert_eq!(of("display.resolution"), Some(Binding::Resolution));
    assert_eq!(of("streaming.bitrate"), Some(Binding::Bitrate));
    assert_eq!(of("appearance.start_at_login"), Some(Binding::Autostart));
    assert_eq!(of("hosting.name"), Some(Binding::Host));
    assert_eq!(of("storage.default_location"), Some(Binding::Info));
    assert_eq!(of("input.touch_mode"), None, "Android only");
    assert_eq!(of("compatibility.components"), None);
    assert_eq!(of("steam.launch_mode"), None, "a store's own row");
}

#[test]
fn device_values_are_this_desktops_own_by_registry_key() {
    let values = device_values(&desktop(), Some(true));
    assert_eq!(values["app.language"], "en");
    assert_eq!(values["display.resolution"], "current");
    assert_eq!(values["streaming.bitrate"], 20);
    assert_eq!(values["appearance.start_at_login"], true);
    assert!(!values.contains_key("hosting.name"), "the host's own");
    assert!(
        !values.contains_key("appearance.reduced_motion"),
        "not stored"
    );
}

#[test]
fn appearance_groups_its_rows_in_served_order_and_hides_by_visible_if() {
    let (mut page, mut d, mut host) = open("Appearance");
    let sections = page.sections("Appearance", &d);
    let ids: Vec<&str> = sections.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["look", "sounds", "updates", "language"]);
    assert_eq!(
        keys(&sections[0].rows)[..2],
        ["app.language", "appearance.start_at_login"]
    );
    assert!(keys(&sections[2].rows).contains(&"app.update_channel"));
    d["updateCheck"] = json!(false);
    let read = page.read("appearance", &d);
    send(&mut page, &mut host, read, &mut d);
    let updates = &page.sections("Appearance", &d)[2];
    assert!(
        !keys(&updates.rows).contains(&"app.update_channel"),
        "the channel shows only while checking"
    );
}

#[test]
fn rows_show_the_served_values() {
    let (page, d, _) = open("Appearance");
    let row = |key| page.find(key, &d).unwrap();
    assert_eq!(row("app.language").display(), "English");
    assert_eq!(row("appearance.sound_volume").display(), "70%");
    assert_eq!(
        row("appearance.reduced_motion").value,
        json!(false),
        "an absent field shows the default"
    );
    assert!(row("language").read_only, "served read only");
    let (page, d, _) = open("Streaming");
    assert_eq!(page.find("streaming.bitrate", &d).unwrap().value, json!(20));
    let (page, d, _) = open("Picture");
    let size = page.find("display.resolution", &d).unwrap();
    assert_eq!(size.value, json!("current"));
    assert!(page.find("storage.default_location", &d).is_none());
}

#[test]
fn a_device_value_goes_to_the_host_and_is_kept_where_it_always_was() {
    let (mut page, mut d, mut host) = open("Appearance");
    let language = page.change("app.language", json!("ar"), &d).unwrap();
    assert_eq!(language.op, "settings.page.set");
    assert_eq!(language.payload["section"], "appearance-look");
    assert_eq!(language.payload["deviceValues"]["app.language"], "en");
    let next = send(&mut page, &mut host, language, &mut d);
    assert_eq!(
        (next[0].op, &next[0].payload),
        ("settings.save", &json!({"settings": {"language": "ar"}}))
    );
    assert_eq!(d["language"], "ar", "kept");
    assert_eq!(page.find("app.language", &d).unwrap().value, "ar");
    let login = page
        .change("appearance.start_at_login", json!(true), &d)
        .unwrap();
    let next = send(&mut page, &mut host, login, &mut d);
    assert_eq!(
        (next[0].op, &next[0].payload),
        ("app.autostart", &json!({"enabled": true}))
    );
    let (mut page, mut d, mut host) = open("Picture");
    let size = page
        .change("display.resolution", json!("1920x1080"), &d)
        .unwrap();
    let next = send(&mut page, &mut host, size, &mut d);
    assert_eq!(next[0].payload["settings"]["receiver"]["width"], 1920);
    assert_eq!(next[0].payload["settings"]["receiver"]["fps"], 60);
    let back = page
        .change("display.resolution", json!("current"), &d)
        .unwrap();
    send(&mut page, &mut host, back, &mut d);
    assert_eq!(d["receiver"]["width"], Value::Null);
    let (mut page, mut d, mut host) = open("Streaming");
    let rate = page.change("streaming.bitrate", json!(45), &d).unwrap();
    let next = send(&mut page, &mut host, rate, &mut d);
    assert_eq!(
        next[0].payload["settings"]["receiver"]["bitrateKbps"],
        45000
    );
}

#[test]
fn a_host_value_is_written_by_the_host_and_a_refusal_is_worded_from_its_code() {
    let (mut page, mut d, mut host) = open("Downloads");
    let set = page.change("downloads.parallel", json!(4), &d).unwrap();
    assert!(
        send(&mut page, &mut host, set, &mut d).is_empty(),
        "nothing kept here"
    );
    assert_eq!(host.values["downloads.parallel"], 4);
    assert_eq!(page.find("downloads.parallel", &d).unwrap().value, json!(4));
    let bad = page.change("downloads.parallel", json!(99), &d).unwrap();
    let next = send(&mut page, &mut host, bad, &mut d);
    assert!(next.is_empty(), "the page was read again: {next:?}");
    assert_eq!(page.errors["downloads.parallel"], does_not_fit());
    assert_eq!(
        page.find("downloads.parallel", &d).unwrap().value,
        json!(4),
        "the host's value, not the refused one"
    );
    assert!(
        page.change("storage.default_location", json!("/x"), &d)
            .is_none(),
        "not a served row"
    );
    // A refused device save marks its row; the next good one clears it.
    page.reply(
        Then::Saved("downloads.parallel".into()),
        Ok(json!({"ok": false, "error": "denied"})),
    );
    assert_eq!(page.errors["downloads.parallel"], save_failed());
    page.reply(
        Then::Saved("downloads.parallel".into()),
        Ok(json!({"ok": true})),
    );
    assert!(!page.errors.contains_key("downloads.parallel"));
    let owner = page.answer(
        Then::Set("downloads", "downloads.parallel".into()),
        Ok(json!({"ok": false, "error": "owner-only"})),
        &mut d,
    );
    assert_eq!(owner.0.as_deref(), Some("owner-only"));
    assert_eq!(page.errors["downloads.parallel"], "Do this on Den");
}

#[test]
fn stale_reply_rereads_the_page() {
    let (mut page, mut d, mut host) = open("Hosting");
    let mut set = page.change("hosting.name", json!("Attic"), &d).unwrap();
    set.payload["revision"] = json!("old");
    let reply = host.answer(&set);
    assert_eq!(reply["error"], "page-stale");
    let (_, next) = page.answer(set.then.clone(), Ok(reply), &mut d);
    assert_eq!(next.len(), 1);
    assert_eq!(
        (next[0].op, &next[0].payload["page"]),
        ("settings.page.get", &json!("hosting"))
    );
    assert!(page.errors.is_empty(), "no word for a changed page");
    serve(&mut page, &mut host, next, &mut d);
    assert_eq!(
        page.find("hosting.name", &d).unwrap().value,
        json!(""),
        "the row keeps no half state"
    );
    // A delayed write takes the revision it goes with.
    let mut late = page.change("hosting.name", json!("Den"), &d).unwrap();
    late.payload["revision"] = json!("old");
    let late = page.send(late, &d).unwrap();
    assert_eq!(host.answer(&late)["ok"], true);
}

#[test]
fn left_and_right_step_offered_choices_and_served_stops_and_a_flips_switches() {
    let (page, d, _) = open("Appearance");
    let language = page.find("app.language", &d).unwrap();
    let first = language.choices[0].0.clone();
    assert_eq!(language.stepped(-1).is_some(), language.value != first);
    let volume = page.find("appearance.sound_volume", &d).unwrap();
    assert_eq!(volume.stepped(1), Some(json!(75)), "the served step");
    let sounds = page.find("appearance.sounds", &d).unwrap();
    assert_eq!(sounds.pressed(), Some(json!(false)));
    assert_eq!(sounds.stepped(1), None);
    let last = language.choices.last().unwrap().0.clone();
    let mut at_end = language.clone();
    at_end.value = last;
    assert_eq!(at_end.stepped(1), None, "Right stops at the last choice");
    assert_eq!(at_end.pressed(), Some(first), "A wraps to the first choice");
    let (page, d, _) = open("Streaming");
    let rate = page.find("streaming.bitrate", &d).unwrap();
    assert_eq!(rate.stepped(1), Some(json!(30)), "the next served stop");
    assert_eq!(rate.stepped(-1), Some(json!(15)));
}

#[test]
fn advanced_rows_live_on_their_group_s_sub_page() {
    let (mut page, d, _) = open("Streaming");
    let main = page.shown("Streaming", &d);
    let video = main.iter().find(|s| s.id == "video").unwrap();
    assert!(!keys(&video.rows).contains(&"streaming.zero_copy"));
    assert!(page.has_advanced("Streaming", "video", &d));
    page.subpage = Some("video".into());
    let open = page.shown("Streaming", &d);
    assert_eq!(open.len(), 1);
    assert!(keys(&open[0].rows).contains(&"streaming.zero_copy"));
    assert!(open[0].rows.iter().all(|r| r.advanced));
}

#[test]
fn choosing_reads_the_page_and_back_walks_out_one_layer_at_a_time() {
    let mut page = SettingsPage::default();
    let requests = page.choose("Appearance", &desktop());
    assert_eq!(
        requests.iter().map(|r| r.op).collect::<Vec<_>>(),
        ["settings.page.get", "app.autostart"]
    );
    let read = &requests[0].payload;
    assert_eq!(
        (&read["hostId"], &read["page"], &read["form"]),
        (&json!("local"), &json!("appearance"), &json!("desktop"))
    );
    assert_eq!(read["deviceValues"]["app.language"], "en");
    assert!(page.choose("About", &desktop()).is_empty(), "no page");
    page.choose("Appearance", &desktop());
    page.subpage = Some("look".into());
    page.query = "language".into();
    assert!(page.back());
    assert!(page.query.is_empty());
    assert!(page.back());
    assert!(page.subpage.is_none());
    assert!(page.back());
    assert!(page.category.is_none());
    assert!(!page.back(), "Back at home leaves Settings");
}

#[test]
fn the_autostart_entry_reads_appearance_again() {
    let (mut page, mut d, mut host) = open("Appearance");
    let (_, next) = page.answer(Then::Autostart, Ok(json!({"enabled": true})), &mut d);
    assert_eq!(
        next[0].payload["deviceValues"]["appearance.start_at_login"],
        true
    );
    serve(&mut page, &mut host, next, &mut d);
    assert_eq!(
        page.find("appearance.start_at_login", &d).unwrap().value,
        true
    );
}

#[test]
fn host_down_shows_no_rows_not_old_ones() {
    let (mut page, mut d, _) = open("Hosting");
    assert!(page.find("hosting.name", &d).is_some());
    let read = page.read("hosting", &d);
    let (cause, _) = page.answer(read.then, Err(json!({"message": "no host"})), &mut d);
    assert_eq!(cause.as_deref(), Some("no host"));
    assert!(page.host_error && page.described.is_none());
    assert!(
        page.shown("Hosting", &d)
            .iter()
            .flat_map(|s| &s.rows)
            .all(|r| !r.key.contains('.')),
        "only the rows the app draws itself"
    );
}

#[test]
fn another_clients_change_reads_the_page_again() {
    let (mut page, mut d, _) = open("Hosting");
    page.changes.mounted = true;
    page.changes.poll();
    page.answer(Then::Changes, Ok(json!({"revision": 1})), &mut d);
    page.changes.poll();
    let change = json!({"revision": 2, "changes": [{"key":"hosting.name","scope":"host","revision":2,"value":"Den"}]});
    let (_, next) = page.answer(Then::Changes, Ok(change), &mut d);
    assert_eq!(next[0].payload["page"], "hosting");
}

#[test]
fn lt_and_rt_cycle_the_shown_categories_and_wrap() {
    let mut page = SettingsPage::default();
    let d = desktop();
    page.choose("Appearance", &d);
    page.cycle(-1, true, &d);
    assert_eq!(page.category, Some("About"));
    page.cycle(1, true, &d);
    assert_eq!(page.category, Some("Appearance"));
    page.choose("Game information", &d);
    page.cycle(1, true, &d);
    assert_eq!(page.category, Some("About"));
    page.choose("Hosting", &d);
    page.cycle(1, false, &d);
    assert_eq!(page.category, Some("Extensions"));
    page.cycle(1, false, &d);
    assert_eq!(
        page.category,
        Some("About"),
        "Game information needs this device's host"
    );
}

#[test]
fn search_finds_served_rows_by_label_group_and_terms_and_pages_by_name() {
    let mut page = SettingsPage::default();
    let mut d = desktop();
    let mut host = Host::default();
    let label = |g: &str| g.to_owned();
    assert!(
        page.search("bitrate", &d, true, label).is_empty(),
        "nothing served yet"
    );
    let reads = page.read_all(&d);
    assert_eq!(reads.len(), 7);
    assert!(page.read_all(&d).is_empty(), "asked once");
    serve(&mut page, &mut host, reads, &mut d);
    let hits = page.search("bitrate", &d, true, label);
    assert!(hits.iter().any(|h| h.key == "streaming.bitrate"));
    let hits = page.search("downloads", &d, true, label);
    assert_eq!(hits[0].key, "", "the page first");
    assert_eq!(hits[0].category, "Downloads");
    let hits = page.search("proton", &d, true, label);
    assert!(
        hits.iter()
            .any(|h| h.category == "Compatibility" && h.key.is_empty())
    );
    // Two settings of one name: the page and the group beside it tell them apart.
    let hits = page.search("adaptive sync", &d, true, label);
    let of = |key: &str| {
        let hit = hits.iter().find(|h| h.key == key);
        hit.map(|h| (h.label.clone(), h.category, h.group.clone()))
    };
    let stream = of("streaming.vrr").expect("found by its old name");
    assert_eq!(stream.0, "Variable refresh rate");
    assert!(of("display.vrr").is_none_or(|display| display.1 != stream.1));
    assert!(page.search("  ", &d, true, label).is_empty());
    let zero_copy = page
        .search("zero copy", &d, true, label)
        .into_iter()
        .find(|h| h.key == "streaming.zero_copy")
        .unwrap();
    page.open_hit(&zero_copy, &d);
    assert_eq!(page.category, Some("Streaming"));
    assert_eq!(page.subpage.as_deref(), Some("video"), "its Advanced page");
}

#[test]
fn typed_text_goes_to_the_host_on_enter() {
    let (mut page, mut d, mut host) = open("Hosting");
    page.drafts.insert("hosting.name".into(), "Den".into());
    let set = page.submit("hosting.name", &d).unwrap();
    assert_eq!(set.payload["value"], "Den");
    send(&mut page, &mut host, set, &mut d);
    page.drafts.insert("hosting.port".into(), "eighty".into());
    let set = page.submit("hosting.port", &d).unwrap();
    assert_eq!(set.payload["value"], "eighty", "the host checks it");
    send(&mut page, &mut host, set, &mut d);
    assert_eq!(page.errors["hosting.port"], does_not_fit());
    page.drafts.insert("hosting.port".into(), "48000".into());
    let set = page.submit("hosting.port", &d).unwrap();
    assert_eq!(set.payload["value"], 48000);
    send(&mut page, &mut host, set, &mut d);
    assert!(!page.errors.contains_key("hosting.port"));
    page.drafts.insert("hosting.port".into(), "99999".into());
    let set = page.submit("hosting.port", &d).unwrap();
    send(&mut page, &mut host, set, &mut d);
    assert_eq!(page.errors["hosting.port"], "Use 1024 to 65535");
}

#[test]
fn automatic_bitrate_and_manual_bitrate_have_complementary_rows() {
    let (mut page, d, _) = open("Streaming");
    for auto in [true, false] {
        let _ = page.change("auto-bitrate", json!(auto), &d).unwrap();
        let rows = page
            .shown("Streaming", &d)
            .into_iter()
            .flat_map(|s| s.rows)
            .collect::<Vec<_>>();
        assert_eq!(keys(&rows).contains(&"streaming.max_bitrate"), auto);
        assert_eq!(keys(&rows).contains(&"streaming.bitrate"), !auto);
        let at = keys(&rows)
            .iter()
            .position(|k| *k == "auto-bitrate")
            .unwrap();
        assert!(
            keys(&rows)[at + 1].ends_with("bitrate"),
            "{:?}",
            keys(&rows)
        );
        assert_eq!(page.find("auto-bitrate", &d).unwrap().value, auto);
    }
}

fn visible(category: &'static str) -> Vec<Row> {
    let (page, d, _) = open(category);
    page.shown(category, &d)
        .into_iter()
        .flat_map(|s| s.rows)
        .collect()
}

#[test]
fn picture_has_one_resolution_hdr_and_the_window_defaults() {
    let picture = visible("Picture");
    assert_eq!(
        picture
            .iter()
            .filter(|r| r.key == "display.resolution")
            .count(),
        1
    );
    for (key, expected) in [
        ("display.resolution", "Current screen"),
        ("display.fps", "60"),
        ("display.aspect", "Fit"),
        ("display.hide_cursor", "On"),
        ("display.hdr", "Off"),
    ] {
        assert_eq!(
            picture.iter().find(|r| r.key == key).unwrap().display(),
            expected,
            "{key}"
        );
    }
}

#[test]
fn streaming_keeps_expert_rows_in_their_own_advanced_group() {
    let (mut page, d, _) = open("Streaming");
    let rows: Vec<Row> = page
        .shown("Streaming", &d)
        .into_iter()
        .flat_map(|s| s.rows)
        .collect();
    assert_eq!(rows[0].display(), "Auto");
    assert_eq!(rows[1].display(), "Off", "Automatic bitrate");
    assert!(rows[0].choices.iter().any(|(v, _)| v == "av1"));
    for key in [
        "streaming.audio_codec",
        "streaming.fec",
        "streaming.wifi_guard",
        "streaming.zero_copy",
        "streaming.vsync",
        "streaming.vrr",
    ] {
        assert!(!keys(&rows).contains(&key));
    }
    for (group, key, value) in [
        ("audio", "streaming.audio_codec", "Opus"),
        ("delivery", "streaming.fec", "Adaptive"),
    ] {
        page.subpage = Some(group.into());
        let rows: Vec<Row> = page
            .shown("Streaming", &d)
            .into_iter()
            .flat_map(|s| s.rows)
            .collect();
        assert_eq!(rows.iter().find(|r| r.key == key).unwrap().display(), value);
    }
}

#[test]
fn game_language_lives_in_appearance_and_input_excludes_virtual_controller() {
    let rows = visible("Appearance");
    let language = rows.iter().find(|r| r.key == "language").unwrap();
    assert_eq!(language.label, "Game language");
    assert!(language.terms.contains("game") && language.terms.contains("language"));
    let input = visible("Input");
    assert!(keys(&input).contains(&"input.pad_substitutions"));
    assert!(keys(&input).contains(&"input.swap_face_buttons"));
    assert!(input.iter().all(|r| r.label != "Virtual controller"));
    let hosting = visible("Hosting");
    assert!(hosting.iter().any(|r| r.group == "host-hardware"));
    assert!(!hosting.iter().any(|r| matches!(
        r.label.as_str(),
        "Paired devices" | "Encoder" | "Host frame rate"
    )));
}

#[test]
fn bundled_registry_is_unique_and_settings_excludes_hidden_retired_and_game_only() {
    let mut seen = std::collections::HashSet::new();
    for d in registry::definitions() {
        assert!(seen.insert(&d.key));
        if d.hidden
            || d.retire.is_some()
            || (!d.stored_at(Scope::Host) && !d.stored_at(Scope::Device))
        {
            assert!(!in_settings(d));
        }
    }
}

#[test]
fn the_hosts_run_time_choices_are_the_rows_choices() {
    let mut page = SettingsPage::default();
    let mut d = desktop();
    let mut host = Host::default();
    host.options.insert(
        "compatibility.default_runtime".into(),
        vec![registry::Choice {
            value: json!("latest:ge-proton"),
            label: "Latest GE-Proton".into(),
        }],
    );
    let requests = page.choose("Compatibility", &d);
    serve(&mut page, &mut host, requests, &mut d);
    let row = page.find("compatibility.default_runtime", &d).unwrap();
    assert_eq!(row.label, "Proton version");
    assert!(
        row.choices
            .contains(&(json!("latest:ge-proton"), "Latest GE-Proton".into()))
    );
    assert!(
        page.shown("Compatibility", &d).is_empty(),
        "drawn by its page"
    );
}

/// Quick changes go one at a time: none is stale, none undoes another, the newest value of a
/// row wins and stays on screen all the while.
#[test]
fn quick_changes_wait_for_the_one_that_is_out() {
    for (category, a, b, first, second, other) in [
        (
            "Appearance",
            "app.language",
            "appearance.library_layout",
            json!("ar"),
            json!("en"),
            json!("shelf"),
        ),
        (
            "Hosting",
            "hosting.name",
            "hosting.port",
            json!("Den"),
            json!("Attic"),
            json!(48190),
        ),
    ] {
        let (mut page, mut d, mut host) = open(category);
        let one = page.change(a, first.clone(), &d).unwrap();
        let out = page.send(one, &d).unwrap();
        for (key, value) in [(b, &other), (a, &json!("unused")), (a, &second)] {
            let next = page.change(key, value.clone(), &d).unwrap();
            assert_eq!(page.send(next, &d), None, "waits");
        }
        assert_eq!(page.find(a, &d).unwrap().value, second);
        let reply = host.answer(&out);
        assert_eq!(reply["ok"], true, "{reply}");
        let (_, next) = page.answer(out.then, Ok(reply), &mut d);
        assert_eq!(
            page.find(a, &d).unwrap().value,
            second,
            "not the older value"
        );
        assert_eq!(page.find(b, &d).unwrap().value, other);
        serve(&mut page, &mut host, next, &mut d);
        assert!(page.errors.is_empty(), "{:?}", page.errors);
        assert_eq!(page.find(a, &d).unwrap().value, second);
        assert_eq!(page.find(b, &d).unwrap().value, other);
        let writes: Vec<_> = host
            .seen
            .iter()
            .filter(|r| r.op == "settings.page.set")
            .map(|r| r.payload["value"].clone())
            .collect();
        assert_eq!(writes, [first, other, second]);
    }
}

#[test]
fn a_read_that_predates_a_write_is_dropped() {
    let (mut page, mut d, mut host) = open("Downloads");
    let read = page.read("downloads", &d);
    let old = host.answer(&read);
    let set = page.change("downloads.parallel", json!(4), &d).unwrap();
    let set = page.send(set, &d).unwrap();
    let reply = host.answer(&set);
    page.answer(set.then, Ok(reply), &mut d);
    let (_, next) = page.answer(read.then, Ok(old), &mut d);
    assert_eq!(page.find("downloads.parallel", &d).unwrap().value, 4);
    assert!(next.is_empty());
}

#[test]
fn a_host_that_returns_fills_the_empty_page_and_refused_text_stays_to_correct() {
    let (mut page, mut d, mut host) = open("Hosting");
    page.changes.mounted = true;
    let read = page.read("hosting", &d);
    page.answer(read.then, Err(json!("down")), &mut d);
    let (_, next) = page.answer(Then::Changes, Ok(json!({"revision": 1})), &mut d);
    serve(&mut page, &mut host, next, &mut d);
    assert!(!page.host_error && page.find("hosting.name", &d).is_some());
    let long = "x".repeat(5000);
    let set = page.change("hosting.name", json!(long), &d).unwrap();
    send(&mut page, &mut host, set, &mut d);
    assert_eq!(page.errors["hosting.name"], does_not_fit());
    assert_eq!(page.drafts["hosting.name"], long);
}

/// Every step of a held Right is a change; the value it stopped at is the one kept.
#[test]
fn repeated_steps_end_on_the_last_value() {
    for (category, key) in [
        ("Appearance", "appearance.sound_volume"),
        ("Streaming", "streaming.bitrate"),
        ("Hosting", "hosting.stream_priority"),
        ("Downloads", "downloads.parallel"),
    ] {
        let (mut page, mut d, mut host) = open(category);
        let first = page.find(key, &d).unwrap().value;
        let mut out = vec![];
        for _ in 0..4 {
            let row = page.find(key, &d).unwrap();
            let Some(next) = row.stepped(1).or_else(|| row.stepped(-1)) else {
                panic!("{key} steps");
            };
            let request = page.change(key, next, &d).unwrap();
            out.extend(page.send(request, &d));
        }
        assert_eq!(out.len(), 1, "one write is out");
        let last = page.find(key, &d).unwrap().value;
        serve(&mut page, &mut host, out, &mut d);
        assert_eq!(page.find(key, &d).unwrap().value, last, "{key}");
        let read = page.read(page_id(category).unwrap(), &d);
        serve(&mut page, &mut host, vec![read], &mut d);
        assert_eq!(
            page.find(key, &d).unwrap().value,
            last,
            "{key} from {first}"
        );
        assert!(page.errors.is_empty());
    }
}

/// A change made elsewhere: the write on it is refused as stale once, never sent again, and
/// the waiting ones go on only where the owner still sees what they changed.
#[test]
fn a_change_from_elsewhere_is_shown_and_never_overwritten() {
    let (mut page, mut d, mut host) = open("Downloads");
    host.values.insert("downloads.parallel".into(), json!(2));
    let set = page.change("downloads.parallel", json!(5), &d).unwrap();
    let out = page.send(set, &d).unwrap();
    let again = page.change("downloads.parallel", json!(6), &d).unwrap();
    assert_eq!(page.send(again, &d), None);
    let other = page
        .change("downloads.pause_while_gaming", json!(false), &d)
        .unwrap();
    assert_eq!(page.send(other, &d), None);
    serve(&mut page, &mut host, vec![out], &mut d);
    assert_eq!(host.values["downloads.parallel"], 2);
    assert_eq!(page.find("downloads.parallel", &d).unwrap().value, 2);
    assert_eq!(
        host.values["downloads.pause_while_gaming"], false,
        "the other row lands"
    );
    let writes = host
        .seen
        .iter()
        .filter(|r| r.op == "settings.page.set")
        .count();
    assert_eq!(writes, 2, "one stale, one good");
    assert!(page.errors.is_empty() && page.shown.is_empty() && page.waiting.is_empty());
    // The page was read again while a slider's write still waited for its delay.
    let late = page.change("downloads.parallel", json!(7), &d).unwrap();
    host.values.insert("downloads.parallel".into(), json!(1));
    let read = page.read("downloads", &d);
    serve(&mut page, &mut host, vec![read], &mut d);
    assert_eq!(page.send(late, &d), None);
    assert_eq!(page.find("downloads.parallel", &d).unwrap().value, 1);
}

#[test]
fn a_change_keeps_every_cached_page_and_reads_them_again() {
    let mut page = SettingsPage::default();
    let mut d = desktop();
    let mut host = Host::default();
    let reads = page.read_all(&d);
    serve(&mut page, &mut host, reads, &mut d);
    let open = page.choose("Downloads", &d);
    serve(&mut page, &mut host, open, &mut d);
    page.changes.mounted = true;
    page.answer(Then::Changes, Ok(json!({"revision": 1})), &mut d);
    host.values.insert("hosting.name".into(), json!("Attic"));
    let change = json!({"revision": 2, "changes": [{"key": "hosting.name", "scope": "host"}]});
    let (_, next) = page.answer(Then::Changes, Ok(change), &mut d);
    assert_eq!(next.len(), 7);
    let hits = |page: &SettingsPage, d: &Value| page.search("host name", d, true, |g| g.to_owned());
    assert!(!hits(&page, &d).is_empty(), "found while the reads are out");
    serve(&mut page, &mut host, next, &mut d);
    assert_eq!(page.find("hosting.name", &d).unwrap().value, "Attic");
}

/// By the name on the row, however it is typed, by the English one and by the search words.
#[test]
fn an_arabic_window_finds_a_setting_in_both_languages() {
    use crate::i18n::{Language, open};
    let (mut page, mut d, mut host) = (SettingsPage::default(), desktop(), Host::default());
    let reads = page.read_all(&d);
    serve(&mut page, &mut host, reads, &mut d);
    let finds = |query: &str, key: &str| {
        let hits = page.search(query, &d, true, |g| g.to_owned());
        hits.iter().any(|h| h.key == key)
    };
    let names = [
        ("معدل تحديث متغير", "streaming.vrr"),
        ("احصاءات البث على الشاشه", "streaming.stats_overlay"),
        ("التنزيلات المتوازيه", "downloads.parallel"),
        ("أصْوات", "appearance.sounds"),
    ];
    let english = [
        ("variable refresh", "streaming.vrr"),
        ("adaptive sync", "streaming.vrr"),
        ("Stream stats overlay", "streaming.stats_overlay"),
    ];
    open(Language::Ar);
    for (query, key) in names.iter().chain(&english) {
        assert!(finds(query, key), "{query}");
    }
    let pages = page.search("التنزيلات", &d, true, |g| g.to_owned());
    assert_eq!((&*pages[0].key, pages[0].category), ("", "Downloads"));
    open(Language::En);
    for (query, key) in english {
        assert!(finds(query, key), "{query}");
    }
    assert!(!finds(names[0].0, names[0].1), "a name that is not shown");
}

/// A palette read, or a page left behind, failed while the host was away: a category with no
/// served page has no read of its own to clear the error.
#[test]
fn a_host_that_returns_clears_the_error_on_pages_the_app_draws() {
    for category in [None, Some("Extensions"), Some("Game information")] {
        let mut page = SettingsPage::default();
        let mut d = desktop();
        for read in page.read_all(&d) {
            page.answer(read.then, Err(json!("down")), &mut d);
        }
        if let Some(category) = category {
            page.choose(category, &d);
        }
        page.changes.mounted = true;
        page.answer(Then::Changes, Err(json!("down")), &mut d);
        assert!(page.host_error);
        page.answer(Then::Changes, Ok(json!({"revision": 1})), &mut d);
        assert!(!page.host_error, "{category:?}");
        assert_eq!(page.read_all(&d).len(), 7, "asked again");
    }
}

#[tokio::test]
async fn a_write_refused_for_another_row_goes_again_and_gives_up_in_words() {
    let stale = |page: &mut SettingsPage, out: Request, d: &mut Value| {
        let reply = json!({"ok": false, "error": "page-stale"});
        page.answer(out.then, Ok(reply), d).1
    };
    let (mut page, mut d, mut host) = open("Downloads");
    let key = "downloads.parallel";
    let set = page.change(key, json!(5), &d).unwrap();
    let out = page.send(set, &d).unwrap();
    // Another row of the section changed first: the same change is sent again and lands.
    host.values
        .insert("downloads.pause_while_gaming".into(), json!(false));
    serve(&mut page, &mut host, vec![out], &mut d);
    assert_eq!(host.values[key], 5);
    assert!(page.errors.is_empty() && page.shown.is_empty() && page.resent == 0);
    // Its own row changed too: that value shows and nothing is sent.
    let set = page.change(key, json!(6), &d).unwrap();
    let out = page.send(set, &d).unwrap();
    host.values.insert(key.into(), json!(2));
    page.expanded = Some(key.into());
    page.drafts.insert(key.into(), "6".into());
    let read = stale(&mut page, out, &mut d);
    serve(&mut page, &mut host, read, &mut d);
    assert_eq!(
        (page.find(key, &d).unwrap().value, page.resent),
        (json!(2), 0)
    );
    assert!(page.drafts.is_empty() && page.expanded.is_none());
    assert!(page.saves.flush().await, "nothing left to save");
    // A newer value takes the place of one sent again, with tries of its own.
    let set = page.change(key, json!(3), &d).unwrap();
    let out = page.send(set, &d).unwrap();
    let read = stale(&mut page, out, &mut d);
    assert_eq!(page.resent, 1);
    let newer = page.change(key, json!(4), &d).unwrap();
    assert_eq!((page.send(newer, &d), page.resent), (None, 0));
    serve(&mut page, &mut host, read, &mut d);
    assert_eq!(host.values[key], 4);
    host.values.insert(key.into(), json!(2));
    let read = vec![page.read("downloads", &d)];
    serve(&mut page, &mut host, read, &mut d);
    // A page that never settles: three more tries, then the row says so.
    let set = page.change(key, json!(7), &d).unwrap();
    let mut out = page.send(set, &d);
    let mut sent = 0;
    while let Some(write) = out.take() {
        sent += 1;
        for read in stale(&mut page, write, &mut d) {
            let reply = host.answer(&read);
            out = page.answer(read.then, Ok(reply), &mut d).1.pop();
        }
    }
    assert_eq!(sent, 4);
    assert_eq!(page.errors[key], save_failed());
    assert_eq!(page.find(key, &d).unwrap().value, 2, "no half state");
    assert!(!page.saves.flush().await, "exit asks");
}
