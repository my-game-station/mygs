use super::*;
use mygs_page::reach::for_remote;
use std::collections::BTreeSet;

fn no_options() -> BTreeMap<String, Vec<RegistryChoice>> {
    BTreeMap::new()
}

fn page(id: &str, form: Form, facts: &DeviceFacts, values: &Map<String, Value>) -> Description {
    describe(id, form, facts, values, &no_options()).unwrap_or_else(|| panic!("{id} on {form:?}"))
}

fn items(d: &Description) -> impl Iterator<Item = &Item> {
    d.sections.iter().flat_map(|s| &s.items)
}

fn find<'a>(d: &'a Description, id: &str) -> &'a Item {
    items(d)
        .find(|i| i.id == id)
        .unwrap_or_else(|| panic!("{id}"))
}

fn options(item: &Item) -> Vec<(String, String)> {
    match &item.kind {
        Kind::Choice { options, .. } => options
            .iter()
            .map(|o| (o.value.clone(), o.label.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

fn stored(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).into(), json!({"value": v, "source": "device"})))
        .collect()
}

/// A device that shows everything a form can offer: the facts `today.json` is frozen with.
fn tv_facts() -> DeviceFacts {
    DeviceFacts {
        max_fps: Some(120),
        screen: Some((1920, 1080)),
        codecs: vec!["h264".into(), "hevc".into()],
        chroma444: true,
        hdr: true,
        hdr_unavailable: None,
        refresh_rates: vec![60.0, 120.0],
        launcher: false,
        last_codec: Some("hevc".into()),
    }
}

fn all_pages(form: Form, facts: &DeviceFacts) -> Vec<(&'static str, Description)> {
    pages(form)
        .into_iter()
        .map(|p| (p, page(p, form, facts, &Map::new())))
        .collect()
}

/// Section ids and item ids per page, as each app draws its registry rows today.
fn layout_of(form: Form, facts: &DeviceFacts) -> Vec<(String, Vec<String>)> {
    all_pages(form, facts)
        .into_iter()
        .flat_map(|(_, d)| d.sections)
        .map(|s| (s.id, s.items.into_iter().map(|i| i.id).collect()))
        .collect()
}

fn expect(rows: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
    rows.iter()
        .map(|(s, ids)| ((*s).into(), ids.iter().map(|i| (*i).into()).collect()))
        .collect()
}

#[test]
fn every_shown_setting_is_on_exactly_one_desktop_page() {
    let shown = all_pages(Form::Desktop, &DeviceFacts::default());
    for def in registry::definitions() {
        let on = shown
            .iter()
            .filter(|(_, d)| items(d).any(|i| i.id == def.key))
            .count();
        let want = usize::from(def.forms.contains(&Form::Desktop));
        assert_eq!(on, want, "{}", def.key);
    }
    assert_eq!(
        layout_of(Form::Desktop, &DeviceFacts::default()),
        expect(&[
            (
                "appearance-look",
                &[
                    "app.language",
                    "appearance.start_at_login",
                    "appearance.reduced_motion",
                    "appearance.library_layout",
                ]
            ),
            (
                "appearance-sounds",
                &["appearance.sounds", "appearance.sound_volume"]
            ),
            (
                "appearance-updates",
                &["app.update_check", "app.update_channel"]
            ),
            ("appearance-language", &["language"]),
            (
                "display-display",
                &[
                    "display.resolution",
                    "display.fps",
                    "display.refresh_rate",
                    "display.vrr",
                    "display.hdr",
                    "display.aspect",
                ]
            ),
            (
                "display-performance",
                &[
                    "perf.upscaling",
                    "perf.upscaler",
                    "perf.render_scale",
                    "perf.low_latency",
                    "perf.frame_generation",
                ]
            ),
            (
                "display-window",
                &[
                    "display.windowed",
                    "display.hide_cursor",
                    "streaming.monitor",
                    "streaming.capture_system_keys",
                    "streaming.quit_shortcut",
                    "streaming.release_shortcut",
                ]
            ),
            ("compatibility-proton", &["compatibility.default_runtime"]),
            (
                "downloads-downloads",
                &[
                    "downloads.parallel",
                    "downloads.pause_while_gaming",
                    "downloads.automatic_updates",
                ]
            ),
            (
                "streaming-video",
                &[
                    "streaming.video_codec",
                    "streaming.zero_copy",
                    "streaming.vsync",
                    "streaming.vrr",
                    "streaming.bitrate",
                    "streaming.max_bitrate",
                    "streaming.chroma",
                ]
            ),
            (
                "streaming-audio",
                &[
                    "streaming.audio_codec",
                    "streaming.audio_channels",
                    "streaming.mute_unfocused",
                    "streaming.microphone",
                    "streaming.audio",
                    "streaming.audio_frame",
                ]
            ),
            (
                "streaming-delivery",
                &[
                    "streaming.latency",
                    "streaming.fec",
                    "streaming.stats_overlay",
                    "streaming.wifi_guard",
                ]
            ),
            (
                "streaming-host-output",
                &["streaming.show_on_host", "streaming.host_audio"]
            ),
            (
                "input-controller",
                &[
                    "input.pad_substitutions",
                    "input.pad_mouse_hold",
                    "input.swap_face_buttons",
                    "streaming.pad_leave",
                    "streaming.pad_stats",
                    "streaming.swap_mouse_buttons",
                    "streaming.reverse_scroll",
                ]
            ),
            (
                "hosting-connection",
                &[
                    "hosting.name",
                    "hosting.port",
                    "hosting.media_port",
                    "hosting.bind",
                    "streaming.qos",
                    "streaming.keyframe_pacing",
                    "hosting.udp_batching",
                    "hosting.internet_play",
                    "hosting.public_address",
                ]
            ),
            (
                "hosting-session",
                &[
                    "host.quiet_while_streaming",
                    "hosting.remote_install",
                    "hosting.remote_uninstall",
                    "hosting.keep_awake",
                    "hosting.stream_notices",
                    "hosting.log_level",
                ]
            ),
            (
                "hosting-host-hardware",
                &[
                    "hosting.adapter",
                    "hosting.local_audio_sink",
                    "hosting.stream_priority",
                    "hosting.encoder_probe",
                    "hosting.vbv_allowance",
                    "hosting.nvenc_spatial_aq",
                    "hosting.nvenc_multipass",
                    "hosting.nvenc_backend",
                    "hosting.nvenc_split_frame",
                    "hosting.max_bitrate",
                    "streaming.bitrate_meaning",
                    "hosting.max_resolution",
                    "hosting.min_frame_rate",
                ]
            ),
        ])
    );
}

#[test]
fn defaults_choices_and_scope_match_the_registry() {
    for (_, d) in all_pages(Form::Desktop, &DeviceFacts::default()) {
        for item in items(&d) {
            let def = registry::find(&item.id).unwrap();
            assert_eq!(
                item.default,
                shown(def, def.default_for("desktop")),
                "{}",
                def.key
            );
            assert_eq!(item.advanced, def.advanced, "{}", def.key);
            let scope = if def.stored_at(Scope::Device) {
                mygs_page::Scope::Device
            } else {
                mygs_page::Scope::Machine
            };
            assert_eq!(item.scope, Some(scope), "{}", def.key);
            if def.kind == RegistryKind::Choice && def.values_from.is_none() {
                let want: Vec<String> = def
                    .values_on(Form::Desktop)
                    .iter()
                    .map(|c| option_value(&c.value))
                    .collect();
                let got: Vec<String> = options(item).into_iter().map(|(v, _)| v).collect();
                assert_eq!(got, want, "{}", def.key);
            }
        }
    }
    // The desktop's own additions: Current screen first, a kept size, and the runners' list.
    let d = page(
        "display",
        Form::Desktop,
        &DeviceFacts::default(),
        &stored(&[("display.resolution", json!("1600x900"))]),
    );
    let resolution = options(find(&d, "display.resolution"));
    assert_eq!(resolution[0], ("current".into(), "Current screen".into()));
    assert_eq!(
        resolution.last().unwrap(),
        &("1600x900".into(), "1600 × 900".into())
    );
    assert!(matches!(
        find(&d, "display.windowed").kind,
        Kind::Choice {
            presentation: Some(mygs_page::Presentation::Segmented),
            ..
        }
    ));
    let runners = BTreeMap::from([(
        "compatibility.default_runtime".to_string(),
        vec![RegistryChoice {
            value: json!("latest:ge-proton"),
            label: "Latest GE-Proton".into(),
        }],
    )]);
    let d = describe(
        "compatibility",
        Form::Desktop,
        &DeviceFacts::default(),
        &Map::new(),
        &runners,
    )
    .unwrap();
    let runtime = find(&d, "compatibility.default_runtime");
    assert_eq!(runtime.label, "Proton version");
    assert_eq!(
        options(runtime),
        [("latest:ge-proton".into(), "Latest GE-Proton".into())]
    );
    // Read only on the desktop in stage 1, with its stored value as the one choice.
    let d = page(
        "appearance",
        Form::Desktop,
        &DeviceFacts::default(),
        &stored(&[("language", json!("german"))]),
    );
    let language = find(&d, "language");
    assert_eq!(language.disabled_reason.as_deref(), Some("Read only"));
    assert_eq!(options(language), [("german".into(), "german".into())]);
}

#[test]
fn host_scope_items_are_host_reach() {
    for (_, mut d) in all_pages(Form::Desktop, &DeviceFacts::default()) {
        for item in items(&d) {
            let host = item.scope == Some(mygs_page::Scope::Machine);
            let want = if host { Reach::Host } else { Reach::Anywhere };
            assert_eq!(item.reach, Some(want), "{}", item.id);
        }
        for_remote(&mut d, &RemoteViewer { host: "Den" });
        for item in items(&d) {
            let host = item.reach == Some(Reach::Host);
            assert_eq!(item.locked.is_some(), host, "{}", item.id);
            if host {
                assert_eq!(item.value, Value::Null, "{}", item.id);
            }
        }
    }
}

#[test]
fn android_forms_place_rows_as_today() {
    let facts = tv_facts();
    assert_eq!(
        pages(Form::Phone),
        ["app", "picture", "streaming", "input", "stats"]
    );
    assert_eq!(pages(Form::Tv), ["app", "picture", "streaming"]);
    let streaming: &[(&str, &[&str])] = &[
        (
            "streaming-video",
            &[
                "streaming.video_codec",
                "streaming.bitrate",
                "streaming.max_bitrate",
                "streaming.chroma",
            ],
        ),
        (
            "streaming-audio",
            &[
                "streaming.audio",
                "streaming.audio_channels",
                "streaming.microphone",
                "streaming.audio_codec",
                "streaming.system_audio_effects",
                "streaming.audio_frame",
            ],
        ),
        (
            "streaming-delivery",
            &["streaming.latency", "streaming.fec"],
        ),
    ];
    // The phone has no Library layout.
    let look: &[&str] = &[
        "appearance.library_layout",
        "appearance.reduced_motion",
        "app.language",
    ];
    let sounds: &[&str] = &["appearance.sounds", "appearance.sound_volume"];
    let mut phone = vec![
        ("app-look", &look[1..]),
        ("app-sounds", sounds),
        ("app-updates", &["updates.check_host"][..]),
        (
            "picture-display",
            &[
                "display.resolution",
                "display.fps",
                "display.hdr",
                "streaming.frame_pacing",
                "streaming.match_refresh",
                "display.avoid_cutout",
                "display.aspect",
            ][..],
        ),
    ];
    phone.extend_from_slice(streaming);
    phone.extend_from_slice(&[
        (
            "input-controller",
            &[
                "input.on_screen",
                "input.haptics",
                "input.haptic_strength",
                "input.swap_face_buttons",
                "streaming.swap_mouse_buttons",
                "streaming.reverse_scroll",
                "input.capture_mouse",
                "input.touch_mode",
                "input.touch_sensitivity",
                "input.deadzone",
            ][..],
        ),
        (
            "stats-playing",
            &[
                "streaming.stats_bar",
                "streaming.stats_position",
                "streaming.stats_overlay",
                "app.picture_in_picture",
            ][..],
        ),
    ]);
    assert_eq!(layout_of(Form::Phone, &facts), expect(&phone));
    let mut tv = vec![
        ("app-look", look),
        ("app-sounds", sounds),
        (
            "app-playing",
            &[
                "streaming.stats_bar",
                "streaming.stats_position",
                "streaming.stats_overlay",
            ][..],
        ),
        ("app-updates", &["updates.check_host"][..]),
        (
            "picture-display",
            &[
                "display.resolution",
                "display.fps",
                "display.hdr",
                "streaming.frame_pacing",
                "streaming.match_refresh",
            ][..],
        ),
    ];
    tv.extend_from_slice(streaming);
    assert_eq!(layout_of(Form::Tv, &facts), expect(&tv));
    // MyGS Launcher always shows the Shelf: no Library layout row.
    let launcher = DeviceFacts {
        launcher: true,
        ..facts.clone()
    };
    let app = page("app", Form::Tv, &launcher, &Map::new());
    assert!(items(&app).all(|i| i.id != "appearance.library_layout"));
    // Shown only while their row says so.
    let streaming = page("streaming", Form::Phone, &facts, &Map::new());
    let rule = |id: &str| find(&streaming, id).visible_if.clone().unwrap();
    assert_eq!(
        (
            rule("streaming.bitrate").equals,
            rule("streaming.bitrate").not
        ),
        (json!(0), true)
    );
    assert_eq!(
        (
            rule("streaming.max_bitrate").equals,
            rule("streaming.max_bitrate").not
        ),
        (json!(0), false)
    );
    let input = page("input", Form::Phone, &facts, &Map::new());
    let strength = find(&input, "input.haptic_strength")
        .visible_if
        .clone()
        .unwrap();
    assert_eq!(
        (strength.key.as_str(), strength.equals, strength.not),
        ("input.haptics", json!("off"), true)
    );
    let stats = page("stats", Form::Phone, &facts, &Map::new());
    let place = find(&stats, "streaming.stats_position")
        .visible_if
        .clone()
        .unwrap();
    assert_eq!(
        (place.key.as_str(), place.equals),
        ("streaming.stats_bar", json!(true))
    );
}

/// What each app shows today (`today.json`, frozen from `views/settings/help.rs`, the registry
/// labels and Android's `Pages.kt` and `ClientSettings.kt`): label, help, default and choices.
#[test]
fn labels_help_defaults_and_choices_are_todays() {
    let today: Value = serde_json::from_str(include_str!("today.json")).unwrap();
    // Decided changes (inventory findings): the phone's unset frame rate is Display refresh;
    // Auto names the last codec; the screen's size is its own choice.
    let not_a_label = ["display.resolution", "streaming.video_codec"];
    for form in [Form::Desktop, Form::Phone, Form::Tv] {
        let facts = if form == Form::Desktop {
            DeviceFacts::default()
        } else {
            tv_facts()
        };
        let name = form.platform();
        for (_, d) in all_pages(form, &facts) {
            for item in items(&d) {
                let want = &today[name][&item.id];
                assert!(want.is_object(), "{name} {} is not drawn today", item.id);
                assert_eq!(item.label, want["label"], "{name} {} label", item.id);
                assert_eq!(
                    item.help.as_deref(),
                    want["help"].as_str(),
                    "{name} {} help",
                    item.id
                );
                if let Some(list) = want["options"].as_array() {
                    let got: Vec<Value> = options(item)
                        .into_iter()
                        .map(|(v, l)| json!([v, l]))
                        .collect();
                    assert_eq!(&got, list, "{name} {} options", item.id);
                }
                let Some(default) = want["default"].as_str() else {
                    continue;
                };
                if not_a_label.contains(&item.id.as_str())
                    || (form == Form::Phone && item.id == "display.fps")
                {
                    continue;
                }
                let text = match (&item.kind, &item.default) {
                    (Kind::Choice { options, .. }, Value::String(v)) => options
                        .iter()
                        .find(|o| o.value == *v)
                        .unwrap()
                        .label
                        .clone(),
                    (_, Value::Bool(on)) => if *on { "On" } else { "Off" }.into(),
                    (Kind::Slider { unit, .. }, v) => {
                        format!("{v}{}", unit.as_deref().unwrap_or(""))
                    }
                    (_, v) => v.to_string(),
                };
                assert_eq!(text, default, "{name} {} default", item.id);
            }
        }
    }
    let phone = page("picture", Form::Phone, &tv_facts(), &Map::new());
    assert_eq!(
        find(&phone, "display.fps").default,
        json!("-1"),
        "Display refresh"
    );
    let tv = page("picture", Form::Tv, &tv_facts(), &Map::new());
    assert_eq!(find(&tv, "display.fps").default, json!("60"));
}

#[test]
fn device_facts_trim_choices() {
    let values = |d: &Description, id: &str| -> Vec<String> {
        options(find(d, id)).into_iter().map(|(v, _)| v).collect()
    };
    let small = DeviceFacts {
        max_fps: Some(60),
        screen: Some((1280, 800)),
        codecs: vec!["h264".into()],
        chroma444: false,
        ..DeviceFacts::default()
    };
    let tv = page("picture", Form::Tv, &small, &Map::new());
    assert_eq!(values(&tv, "display.fps"), ["-1", "30", "60"]);
    assert_eq!(values(&tv, "display.resolution"), ["1280x720", "current"]);
    assert_eq!(
        find(&tv, "display.resolution").facts,
        [Fact {
            label: "This TV".into(),
            value: "1280 × 800".into()
        }]
    );
    let streaming = page("streaming", Form::Tv, &small, &Map::new());
    assert_eq!(
        values(&streaming, "streaming.video_codec"),
        ["auto", "h264"]
    );
    assert!(items(&streaming).all(|i| i.id != "streaming.chroma"));
    let latency = find(&streaming, "streaming.latency");
    assert_eq!(latency.facts[0].value, "15 to 50 ms");
    assert_eq!(latency.facts[1].value, "40 ms");
    // The phone also needs a screen mode within 1 Hz of a rate.
    let phone = DeviceFacts {
        max_fps: Some(144),
        refresh_rates: vec![60.0, 90.0, 119.88],
        ..DeviceFacts::default()
    };
    let picture = page("picture", Form::Phone, &phone, &Map::new());
    assert_eq!(
        values(&picture, "display.fps"),
        ["-1", "30", "60", "90", "120"]
    );
    assert_eq!(find(&picture, "display.fps").facts[0].value, "Up to 120");
    // Unknown: every size and the current screen, every codec, and no fact lines.
    let unknown = page("picture", Form::Tv, &DeviceFacts::default(), &Map::new());
    let sizes = values(&unknown, "display.resolution");
    assert_eq!((sizes.len(), sizes[4].as_str()), (5, "current"));
    assert!(items(&unknown).all(|i| i.facts.is_empty()));
    // The desktop sends no facts and nothing is trimmed.
    let desktop = page(
        "streaming",
        Form::Desktop,
        &DeviceFacts::default(),
        &Map::new(),
    );
    assert!(items(&desktop).any(|i| i.id == "streaming.chroma"));
    assert_eq!(values(&desktop, "streaming.video_codec").len(), 4);
}

#[test]
fn integer_and_boolean_options_round_trip() {
    let d = page(
        "display",
        Form::Desktop,
        &DeviceFacts::default(),
        &Map::new(),
    );
    let write = |id: &str, value: Value| {
        let (section, _) = mygs_page::validate::find(&d, id).unwrap();
        checked_write(&d, &section.id, &section.revision, id, &value, None).map(|(_, v)| v)
    };
    assert_eq!(write("display.fps", json!("60")), Ok(json!(60)));
    assert_eq!(write("display.windowed", json!("false")), Ok(json!(false)));
    assert_eq!(
        write("display.refresh_rate", json!("null")),
        Ok(Value::Null)
    );
    assert_eq!(write("display.refresh_rate", json!("144")), Ok(json!(144)));
    assert_eq!(write("perf.render_scale", json!("67")), Ok(json!(67)));
    assert_eq!(write("display.vrr", json!(true)), Ok(json!(true)));
    // Display refresh is the phone's own choice, offered there only.
    let phone = page("picture", Form::Phone, &tv_facts(), &Map::new());
    let (section, _) = mygs_page::validate::find(&phone, "display.fps").unwrap();
    let fps = |page: &Description, s: &Section| {
        checked_write(page, &s.id, &s.revision, "display.fps", &json!("-1"), None).map(|(_, v)| v)
    };
    assert_eq!(fps(&phone, section), Ok(json!(-1)));
    let (section, _) = mygs_page::validate::find(&d, "display.fps").unwrap();
    assert_eq!(fps(&d, section), Err("value-invalid"));
}

#[test]
fn unfit_stored_value_serves_the_default() {
    let values = stored(&[
        ("streaming.fec", json!(true)),
        ("display.fps", json!(1000)),
        ("app.language", json!("purple")),
        ("streaming.latency", json!("quality")),
    ]);
    for form in [Form::Desktop, Form::Tv] {
        let d = page("streaming", form, &tv_facts(), &values);
        let fec = find(&d, "streaming.fec");
        assert_eq!(
            (&fec.value, fec.from),
            (&json!("adaptive"), Some(ValueFrom::Default))
        );
        let latency = find(&d, "streaming.latency");
        assert_eq!(
            (&latency.value, latency.from),
            (&json!("quality"), Some(ValueFrom::Device))
        );
    }
    let d = page("display", Form::Desktop, &DeviceFacts::default(), &values);
    assert_eq!(find(&d, "display.fps").value, json!("60"));
    let d = page(
        "appearance",
        Form::Desktop,
        &DeviceFacts::default(),
        &values,
    );
    assert_eq!(find(&d, "app.language").value, json!("system"));
    // A rate the TV does not list or reach reads as 60, one it reaches stays.
    let tv = |fps: Value| {
        let d = page(
            "picture",
            Form::Tv,
            &tv_facts(),
            &stored(&[("display.fps", fps)]),
        );
        let item = find(&d, "display.fps");
        (item.value.clone(), item.from, options(item).len())
    };
    assert_eq!(tv(json!(90)), (json!("60"), Some(ValueFrom::Default), 4));
    assert_eq!(tv(json!(100)), (json!("100"), Some(ValueFrom::Device), 5));
    assert_eq!(tv(json!(144)), (json!("60"), Some(ValueFrom::Default), 4));
    // A size the phone does not offer reads as its screen.
    let d = page(
        "picture",
        Form::Phone,
        &tv_facts(),
        &stored(&[("display.resolution", json!("3840x2160"))]),
    );
    assert_eq!(find(&d, "display.resolution").value, json!("current"));
}

#[test]
fn checked_write_refuses_stale_unknown_locked_and_invalid() {
    let d = page(
        "streaming",
        Form::Desktop,
        &DeviceFacts::default(),
        &Map::new(),
    );
    let (section, _) = mygs_page::validate::find(&d, "streaming.fec").unwrap();
    let (id, rev) = (section.id.as_str(), section.revision.as_str());
    let write = |page: &Description,
                 section: &str,
                 revision: &str,
                 item: &str,
                 value: Value,
                 viewer: Option<&RemoteViewer>| {
        checked_write(page, section, revision, item, &value, viewer).map(|(_, v)| v)
    };
    assert_eq!(
        write(&d, id, rev, "streaming.fec", json!("off"), None),
        Ok(json!("off"))
    );
    assert_eq!(
        write(&d, id, "0000", "streaming.fec", json!("off"), None),
        Err("page-stale")
    );
    assert_eq!(
        write(&d, "nope", rev, "streaming.fec", json!("off"), None),
        Err("item-unknown")
    );
    assert_eq!(
        write(&d, id, rev, "streaming.nope", json!("off"), None),
        Err("item-unknown")
    );
    assert_eq!(
        write(&d, id, rev, "streaming.audio", json!(false), None),
        Err("item-unknown"),
        "another section"
    );
    assert_eq!(
        write(&d, id, rev, "streaming.fec", json!("sometimes"), None),
        Err("value-invalid")
    );
    assert_eq!(
        write(&d, id, rev, "streaming.fec", json!(true), None),
        Err("value-invalid")
    );
    // Out of bounds.
    let video = &d.sections[0];
    assert_eq!(
        write(
            &d,
            &video.id,
            &video.revision,
            "streaming.bitrate",
            json!(361),
            None
        ),
        Err("value-invalid")
    );
    assert_eq!(
        write(
            &d,
            &video.id,
            &video.revision,
            "streaming.bitrate",
            json!(45),
            None
        ),
        Ok(json!(45))
    );
    // A locked choice for a remote viewer.
    let viewer = RemoteViewer { host: "Den" };
    let mut locked = d.clone();
    for item in locked.sections.iter_mut().flat_map(|s| s.items.iter_mut()) {
        if let Kind::Choice { options, .. } = &mut item.kind {
            options
                .iter_mut()
                .filter(|o| o.value == "off")
                .for_each(|o| o.reach = Some(Reach::Host));
        }
    }
    reach::for_remote(&mut locked, &viewer);
    assert_eq!(
        write(
            &locked,
            id,
            rev,
            "streaming.fec",
            json!("off"),
            Some(&viewer)
        ),
        Err("owner-only")
    );
    assert_eq!(
        write(
            &locked,
            id,
            rev,
            "streaming.fec",
            json!("on"),
            Some(&viewer)
        ),
        Ok(json!("on"))
    );
    // A host item for a remote viewer, locked by `for_remote`.
    let mut hosting = page(
        "hosting",
        Form::Desktop,
        &DeviceFacts::default(),
        &Map::new(),
    );
    reach::for_remote(&mut hosting, &viewer);
    let (s, _) = mygs_page::validate::find(&hosting, "hosting.name").unwrap();
    assert_eq!(
        write(
            &hosting,
            &s.id,
            &s.revision,
            "hosting.name",
            json!("x"),
            Some(&viewer)
        ),
        Err("owner-only")
    );
    // A desktop read-only row takes no write.
    let appearance = page(
        "appearance",
        Form::Desktop,
        &DeviceFacts::default(),
        &Map::new(),
    );
    let (s, _) = mygs_page::validate::find(&appearance, "language").unwrap();
    assert_eq!(
        write(
            &appearance,
            &s.id,
            &s.revision,
            "language",
            json!("english"),
            None
        ),
        Err("value-invalid")
    );
}

#[test]
fn checked_write_refuses_a_host_scope_key_from_a_remote_viewer() {
    let mut d = page(
        "hosting",
        Form::Desktop,
        &DeviceFacts::default(),
        &Map::new(),
    );
    // A page that says otherwise (served wrong or forged): the definition's scope still wins.
    for item in d.sections.iter_mut().flat_map(|s| s.items.iter_mut()) {
        item.reach = Some(Reach::Anywhere);
    }
    revision::stamp(&mut d);
    let viewer = RemoteViewer { host: "Den" };
    for id in ["hosting.port", "hosting.remote_install", "hosting.name"] {
        let (s, item) = mygs_page::validate::find(&d, id).unwrap();
        let value = if id == "hosting.name" {
            json!("x")
        } else {
            item.default.clone()
        };
        assert_eq!(
            checked_write(&d, &s.id, &s.revision, id, &value, Some(&viewer)).err(),
            Some("owner-only"),
            "{id}"
        );
        assert!(
            checked_write(&d, &s.id, &s.revision, id, &value, None).is_ok(),
            "{id}"
        );
    }
}

#[test]
fn game_values_never_appear_on_settings() {
    for form in [Form::Desktop, Form::Phone, Form::Tv] {
        for (_, d) in all_pages(form, &tv_facts()) {
            for item in items(&d) {
                let def = registry::find(&item.id).unwrap();
                for game in &def.game_values {
                    assert!(
                        options(item)
                            .iter()
                            .all(|(v, _)| *v != option_value(&game.value)),
                        "{}",
                        item.id
                    );
                }
            }
        }
    }
    let d = page(
        "display",
        Form::Desktop,
        &DeviceFacts::default(),
        &stored(&[("display.resolution", json!("auto"))]),
    );
    assert_eq!(find(&d, "display.resolution").value, json!("current"));
    let (s, _) = mygs_page::validate::find(&d, "display.resolution").unwrap();
    assert_eq!(
        checked_write(
            &d,
            &s.id,
            &s.revision,
            "display.resolution",
            &json!("auto"),
            None
        )
        .err(),
        Some("value-invalid")
    );
}

#[test]
fn pages_are_unique_and_titled() {
    for form in [Form::Desktop, Form::Phone, Form::Tv] {
        for (id, d) in all_pages(form, &tv_facts()) {
            assert!(
                text(Locale::English, &format!("page.{id}")).is_some(),
                "{id}"
            );
            let mut seen = BTreeSet::new();
            for s in &d.sections {
                assert!(
                    s.title.as_deref().is_some_and(|t| !t.starts_with("group.")),
                    "{}",
                    s.id
                );
                for id in std::iter::once(&s.id).chain(s.items.iter().map(|i| &i.id)) {
                    assert!(seen.insert(id.clone()), "duplicate {id}");
                    assert!(mygs_page::validate::valid_id(id), "{id}");
                }
            }
        }
    }
    assert!(
        describe(
            "accounts",
            Form::Desktop,
            &DeviceFacts::default(),
            &Map::new(),
            &no_options()
        )
        .is_none()
    );
    assert!(
        describe(
            "hosting",
            Form::Tv,
            &DeviceFacts::default(),
            &Map::new(),
            &no_options()
        )
        .is_none()
    );
}

#[test]
fn every_catalogue_label_is_the_registrys() {
    for def in registry::definitions() {
        if let Some(english) = text(Locale::English, &def.key) {
            assert_eq!(english, def.label, "{}", def.key);
        }
        for choice in def
            .values
            .iter()
            .chain(def.form_values.iter().flat_map(|f| &f.values))
        {
            let key = format!("{}={}", def.key, option_value(&choice.value));
            if let Some(english) = text(Locale::English, &key)
                && def.values.contains(choice)
            {
                assert_eq!(english, choice.label, "{key}");
            }
        }
    }
}

/// The served pages the renderers build against, written from this builder: the desktop's
/// Streaming page for the owner, and its Hosting page for a remote viewer.
#[test]
fn writes_the_settings_fixture() {
    let streaming = page(
        "streaming",
        Form::Desktop,
        &DeviceFacts::default(),
        &stored(&[("streaming.latency", json!("low"))]),
    );
    let mut hosting = page(
        "hosting",
        Form::Desktop,
        &DeviceFacts::default(),
        &Map::new(),
    );
    for_remote(&mut hosting, &RemoteViewer { host: "Den" });
    for (name, d) in [
        ("settings-built-streaming", streaming),
        ("settings-built-hosting-remote", hosting),
    ] {
        let path = format!(
            "{}/page/tests/fixtures/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = serde_json::to_string_pretty(&d).unwrap() + "\n";
        if std::env::var_os("MYGS_WRITE_SETTINGS_DEFINITIONS").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        let copy = std::fs::read_to_string(&path).unwrap_or_default();
        assert_eq!(
            copy, text,
            "{name}.json is stale: MYGS_WRITE_SETTINGS_DEFINITIONS=1"
        );
    }
}
