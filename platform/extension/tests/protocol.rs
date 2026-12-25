use mygs_extension::manifest::Manifest;
use mygs_extension::protocol::*;
use mygs_extension::protocol3::*;
use serde_json::json;
use std::fs;

fn roots() -> (tempfile::TempDir, Roots) {
    let t = tempfile::tempdir().unwrap();
    for d in ["install/bin", "data", "games"] {
        fs::create_dir_all(t.path().join(d)).unwrap();
    }
    fs::write(t.path().join("install/bin/emu"), b"#!/bin/sh\n").unwrap();
    fs::write(t.path().join("games/cover.png"), b"png").unwrap();
    let r = Roots {
        install: t.path().join("install"),
        data: t.path().join("data"),
        user: vec![t.path().join("games")],
        generated: Default::default(),
        builds: Vec::new(),
        games: Vec::new(),
    };
    (t, r)
}

fn manifest(roles: &str) -> Manifest {
    manifest_p(2, roles)
}

fn manifest_p(protocol: u32, roles: &str) -> Manifest {
    Manifest::parse(&format!("id = \"emu\"\nname = \"Emu\"\nversion = \"0.9.3\"\nlicense = \"MIT\"\nprotocol = {protocol}\nroles = {roles}\n\
        adapter = \"bin/a\"\n[assets]\nicon = \"i.png\"\nlogo = \"l.png\"\nbadge = \"b.svg\"\n[install.release]\nasset = \"e-{{version}}.tar.zst\"\nsha256_asset = \"{{asset}}.sha256\"\n")).unwrap()
}

#[test]
fn hello_is_checked_against_the_manifest() {
    let m = manifest("[\"emulator\"]");
    let ok = json!({"protocol": 2, "version": "0.9.3", "roles": ["emulator"], "features": ["library", "page", "values", "actions", "native_frames", "metrics"],
        "controllers": [{"kind": "dualsense", "features": ["gyro"]}, {"kind": "switch_pro", "features": ["gyro", "rumble"]}],
        "metrics": [{"key": "game_fps", "label": "Game FPS", "unit": "fps", "type": "number", "min_interval_ms": 250}]});
    let h: Hello = serde_json::from_value(ok.clone()).unwrap();
    assert_eq!(h.validate(&m).unwrap(), Vec::<String>::new());
    assert!(h.has("page") && !h.has("jobs"));
    let newer: Hello = serde_json::from_value(json!({"protocol": 2, "version": "0.9.3", "roles": ["emulator", "painter"], "features": ["library", "jobs", "future-feature"]})).unwrap();
    assert_eq!(
        newer.validate(&m).unwrap().len(),
        2,
        "an unknown role and an unknown feature are warnings"
    );
    for bad in [
        json!({"protocol": 1, "version": "0.9.3", "roles": ["emulator"]}),
        json!({"protocol": 2, "version": "0.9.4", "roles": ["emulator"]}),
        json!({"protocol": 2, "version": "0.9.3", "roles": ["launcher"]}),
        json!({"protocol": 2, "version": "0.9.3", "roles": ["emulator"], "controllers": [{"kind": "n64"}]}),
        json!({"protocol": 2, "version": "0.9.3", "roles": ["emulator"], "metrics": [{"key": "Bad Key", "label": "x", "type": "number", "min_interval_ms": 250}]}),
        json!({"protocol": 2, "version": "0.9.3", "roles": ["emulator"], "metrics": [{"key": "fps", "label": "x", "type": "number", "min_interval_ms": 10}]}),
    ] {
        let h: Hello = serde_json::from_value(bad.clone()).unwrap();
        assert!(h.validate(&m).is_err(), "accepted {bad}");
    }
    assert!(
        serde_json::from_value::<Hello>(json!({"protocol": 2, "version": "1"})).is_err(),
        "roles are required"
    );
}

#[test]
fn hello_params_advertise_protocol_3_and_the_known_roles() {
    let p = hello_params();
    assert_eq!(p["protocol"], json!(3));
    assert_eq!(p["roles_known"], json!(["emulator", "launcher", "store"]));
    assert_eq!(p["mygs"], json!(env!("CARGO_PKG_VERSION")));
    assert_eq!(p["features"], json!(FEATURES));
    assert_eq!(p["item_kinds"], json!(mygs_page::ITEM_KINDS));
    assert_eq!(p["surfaces"], json!(mygs_page::SURFACES));
}

#[test]
fn hello_advertises_jobs_and_keeps_old_adapters_valid() {
    let hello: Hello = serde_json::from_value(json!({
        "protocol": 2, "version": "0.9.3", "roles": ["emulator"],
        "features": ["library", "page", "values", "actions", "native_frames", "metrics"]
    }))
    .unwrap();
    assert!(
        hello
            .validate(&manifest("[\"emulator\"]"))
            .unwrap()
            .is_empty()
    );
    assert!(!hello.has(JOBS));
    assert!(
        hello_params()["features"]
            .as_array()
            .unwrap()
            .contains(&json!("jobs"))
    );
}

#[test]
fn events_parse_from_messages() {
    let e = |v: serde_json::Value| Event::from_message(&v);
    assert_eq!(
        e(json!({"method": "library.changed"})),
        Some(Event::LibraryChanged { games: None })
    );
    assert_eq!(
        e(json!({"method": "library.changed", "params": {"games": ["a", "b"]}})),
        Some(Event::LibraryChanged {
            games: Some(vec!["a".into(), "b".into()])
        })
    );
    assert_eq!(
        e(json!({"method": "library.changed", "params": {"games": ["a/b"]}})),
        Some(Event::LibraryChanged { games: None })
    );
    assert_eq!(
        e(json!({"method": "library.changed", "params": {"games": vec!["a"; 1025]}})),
        Some(Event::LibraryChanged { games: None })
    );
    assert_eq!(
        e(json!({"method": "page.changed", "params": {"game": "a"}})),
        Some(Event::PageChanged {
            game: Some("a".into())
        })
    );
    assert_eq!(
        e(
            json!({"method": "settings.changed", "params": {"scope": "game", "game": "a", "later": 1}})
        ),
        Some(Event::SettingsChanged {
            scope: mygs_page::Scope::Game,
            game: Some("a".into())
        })
    );
    for bad in [
        json!({"method": "settings.changed", "params": {"scope": "device"}}),
        json!({"method": "settings.changed"}),
        json!({"method": "teleport"}),
        json!({"method": "page.changed", "params": {"game": 3}}),
    ] {
        assert_eq!(e(bad.clone()), None, "{bad}");
    }
}

#[test]
fn method_params_have_the_sheet_shapes() {
    let set: ValuesSet = serde_json::from_value(
        json!({"scope": "machine", "values": {"folders": ["/g"], "old": null}}),
    )
    .unwrap();
    assert_eq!(
        (set.scope, set.game, set.values.len()),
        (mygs_page::Scope::Machine, None, 2)
    );
    let plan = LaunchParams {
        game: "a".into(),
        standard: Default::default(),
        values: Default::default(),
        capture: "native".into(),
        play: "stream".into(),
        controllers: vec![],
        variant: None,
    };
    assert!(
        serde_json::to_value(&plan)
            .unwrap()
            .get("variant")
            .is_none()
    );
    let ended = SessionEnded {
        game: "a".into(),
        session: "launch-1".into(),
        exit_code: None,
    };
    assert_eq!(
        serde_json::to_value(&ended).unwrap(),
        json!({"game": "a", "session": "launch-1"})
    );
    let r: ActionResult = serde_json::from_value(json!({})).unwrap();
    assert!(r.message.is_none());
}

#[test]
fn game_entries_stay_inside_roots() {
    let (t, r) = roots();
    let mut g: GameEntry = serde_json::from_value(json!({
        "id": "abc", "title": "Game", "platform": "ps5",
        "identity": {"scheme": "ps5-title", "value": "PPSA21567"},
        "cover": t.path().join("games/cover.png"), "installed": true
    }))
    .unwrap();
    g.validate(&r).unwrap();
    g.cover = Some("/etc/passwd".into());
    assert!(g.validate(&r).is_err());
    g.cover = None;
    g.id = "a/b".into();
    assert!(g.validate(&r).is_err());
}

#[test]
fn launch_plan_becomes_a_session_game() {
    let (t, r) = roots();
    let plan: LaunchPlan = serde_json::from_value(json!({
        "argv": [t.path().join("install/bin/emu"), "--game", "x"],
        "controllers": ["switch_pro"],
        "cwd": t.path().join("data"), "native_frames": true,
        "env": {"KYTY_FOO": "1"}, "writable": [t.path().join("data")]
    }))
    .unwrap();
    let game = plan.clone().into_game("kytyps5/abc", "Game", &r).unwrap();
    assert_eq!(game.args, vec!["--game", "x"]);
    assert_eq!(game.id, "kytyps5/abc");

    let mut outside = plan.clone();
    outside.argv[0] = "/bin/sh".into();
    assert!(outside.into_game("kytyps5/abc", "Game", &r).is_err());

    for key in ["MSS_SESSION_SOCKET", "WAYLAND_DISPLAY"] {
        let mut env = plan.clone();
        env.env.insert(key.into(), "x".into());
        assert!(
            env.into_game("kytyps5/abc", "Game", &r).is_err(),
            "accepted {key}"
        );
    }

    let mut writable = plan;
    writable.writable = vec![t.path().join("install")];
    assert!(writable.into_game("kytyps5/abc", "Game", &r).is_err());
}

#[test]
fn length_limits_count_characters() {
    let (_t, r) = roots();
    let entry = |title: String, platform: String| -> GameEntry {
        serde_json::from_value(
            json!({"id": "abc", "title": title, "platform": platform, "installed": true}),
        )
        .unwrap()
    };
    entry("é".repeat(200), "ps5".into()).validate(&r).unwrap();
    assert!(entry("é".repeat(201), "ps5".into()).validate(&r).is_err());
    entry("Game".into(), "é".repeat(32)).validate(&r).unwrap();
    assert!(entry("Game".into(), "é".repeat(33)).validate(&r).is_err());

    let hello = |label: String| -> Hello {
        serde_json::from_value(
            json!({"protocol": 2, "version": "0.9.3", "roles": ["emulator"], "metrics": [
                {"key": "fps", "label": label, "type": "number", "min_interval_ms": 250}
            ]}),
        )
        .unwrap()
    };
    hello("é".repeat(64))
        .validate(&manifest("[\"emulator\"]"))
        .unwrap();
    assert!(
        hello("é".repeat(65))
            .validate(&manifest("[\"emulator\"]"))
            .is_err()
    );
}

#[test]
fn writable_may_not_overlap_the_install_folder() {
    let (t, mut r) = roots();
    // A user root that contains the install folder.
    r.user = vec![t.path().to_path_buf()];
    let plan: LaunchPlan = serde_json::from_value(json!({
        "argv": [t.path().join("install/bin/emu")],
        "cwd": t.path().join("data"), "native_frames": false,
        "writable": [t.path()]
    }))
    .unwrap();
    let err = plan
        .clone()
        .into_game("kytyps5/abc", "Game", &r)
        .unwrap_err();
    assert!(err.to_string().contains("overlaps"), "wrong error: {err}");

    let mut inside = plan;
    inside.writable = vec![t.path().join("install/bin")];
    assert!(inside.into_game("kytyps5/abc", "Game", &r).is_err());
}

#[test]
fn artwork_must_be_a_regular_file() {
    let (t, r) = roots();
    fs::create_dir(t.path().join("games/dir.png")).unwrap();
    let entry = |cover: std::path::PathBuf| -> GameEntry {
        serde_json::from_value(json!({"id": "abc", "title": "G", "platform": "ps5", "cover": cover, "installed": true})).unwrap()
    };
    entry(t.path().join("games/cover.png"))
        .validate(&r)
        .unwrap();
    let e = entry(t.path().join("games/dir.png"))
        .validate(&r)
        .unwrap_err();
    assert!(e.to_string().contains("regular file"), "{e}");
}

#[test]
fn identity_value_length_counts_characters() {
    let (_t, r) = roots();
    let entry = |value: String| -> GameEntry {
        serde_json::from_value(json!({
            "id": "abc", "title": "G", "platform": "ps5", "installed": true,
            "identity": {"scheme": "rom-sha1", "value": value}
        }))
        .unwrap()
    };
    entry("é".repeat(128)).validate(&r).unwrap();
    assert!(entry("é".repeat(129)).validate(&r).is_err());
    assert!(entry(String::new()).validate(&r).is_err());
}

#[test]
fn game_version_is_optional_short_and_printable() {
    let (_t, r) = roots();
    let entry = |version: serde_json::Value| -> GameEntry {
        serde_json::from_value(json!({"id": "abc", "title": "G", "platform": "ps5", "installed": true, "version": version})).unwrap()
    };
    entry(json!("01.002.003")).validate(&r).unwrap();
    entry(json!("é".repeat(32))).validate(&r).unwrap();
    assert!(entry(json!("é".repeat(33))).validate(&r).is_err());
    assert!(entry(json!("1.0\n")).validate(&r).is_err());
    let none: GameEntry = serde_json::from_value(
        json!({"id": "abc", "title": "G", "platform": "ps5", "installed": true}),
    )
    .unwrap();
    assert!(none.version.is_none());
    none.validate(&r).unwrap();
}

#[test]
fn an_extension_may_group_with_a_steam_game() {
    let (_t, r) = roots();
    let entry: GameEntry = serde_json::from_value(json!({
        "id": "abc", "title": "G", "platform": "ps5", "installed": true,
        "identity": {"scheme": "steam-app", "value": "440"}
    }))
    .unwrap();
    assert!(entry.validate(&r).is_ok());
}

#[test]
fn ids_are_checked_and_merge_with_the_old_identity() {
    let (_t, r) = roots();
    let entry = |ids: serde_json::Value| -> GameEntry {
        serde_json::from_value(json!({
            "id": "abc", "title": "G", "platform": "PS5", "installed": true,
            "identity": {"scheme": "ps5-title", "value": "PPSA01325"}, "ids": ids
        }))
        .unwrap()
    };
    let id = |s: &str, v: &str| json!({"scheme": s, "value": v});
    let e = entry(json!([id("igdb", "1"), id("ps5-title", "PPSA01325")]));
    e.validate(&r).unwrap();
    let all: Vec<_> = e.all_ids().into_iter().map(|i| i.scheme).collect();
    assert_eq!(all, ["igdb", "ps5-title"]);
    assert!(
        entry(json!([id("igdb", "1"), id("igdb", "1")]))
            .validate(&r)
            .is_err()
    );
    assert!(entry(json!([id("Bad", "1")])).validate(&r).is_err());
    assert!(entry(json!([id("igdb", "")])).validate(&r).is_err());
    let many: Vec<_> = (0..17).map(|n| id("igdb", &n.to_string())).collect();
    assert!(entry(json!(many[..16])).validate(&r).is_ok());
    assert!(entry(json!(many)).validate(&r).is_err());
    // An unknown well-formed scheme is kept.
    entry(json!([id("some-new-store", "x")]))
        .validate(&r)
        .unwrap();
}

#[test]
fn read_icon_accepts_only_small_regular_png_or_svg_inside_the_folder() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    fs::create_dir_all(d.join("icons")).unwrap();
    fs::write(d.join("icons/a.svg"), b"<svg/>").unwrap();
    fs::write(d.join("icons/a.png"), b"\x89PNG\r\n\x1a\nrest").unwrap();
    fs::write(d.join("icons/fake.png"), b"nope").unwrap();
    fs::write(d.join("icons/fake.svg"), b"nope").unwrap();
    fs::write(d.join("icons/a.jpg"), b"\xff\xd8").unwrap();
    fs::write(
        d.join("icons/big.svg"),
        format!("<svg>{}</svg>", " ".repeat(300 * 1024)),
    )
    .unwrap();
    fs::write(
        d.join("icons/edge.svg"),
        format!("<svg>{}</svg>", " ".repeat(MAX_ICON as usize - 11)),
    )
    .unwrap();
    std::os::unix::fs::symlink(d.join("icons/a.svg"), d.join("icons/link.svg")).unwrap();
    std::os::unix::fs::symlink(d.join("icons"), d.join("dirlink")).unwrap();
    assert_eq!(
        read_icon(d, "icons/a.svg").unwrap().content_type,
        "image/svg+xml"
    );
    assert_eq!(
        read_icon(d, "icons/a.png").unwrap().content_type,
        "image/png"
    );
    assert!(
        read_icon(d, "icons/edge.svg").is_ok(),
        "exactly 256 KiB is allowed"
    );
    for bad in [
        "icons/missing.svg",
        "icons/fake.png",
        "icons/fake.svg",
        "icons/a.jpg",
        "icons/big.svg",
        "icons/link.svg",
        "dirlink/a.svg",
        "../a.svg",
        "/etc/passwd",
        "icons",
        "",
        "icons//a.svg",
    ] {
        assert!(read_icon(d, bad).is_err(), "accepted {bad:?}");
    }
}

#[test]
fn read_icon_refuses_active_svg_content() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let good = [
        r##"<svg><path d="M0 0"/><use href="#a"/><use xlink:href='#b'/><rect fill="url(#g)"/></svg>"##,
        r#"<svg version="1.1" fill="none" stroke-linejoin="round"><polygon points="0,0"/></svg>"#,
    ];
    let bad = [
        "<svg><script>alert(1)</script></svg>",
        "<svg><SCRIPT/></svg>",
        r#"<svg onload="x()"></svg>"#,
        r#"<svg><g onclick = "x()"/></svg>"#,
        "<svg><foreignObject/></svg>",
        r#"<svg><image href="https://x.test/a.png"/></svg>"#,
        r#"<svg><image xlink:href="a.png"/></svg>"#,
        r#"<!DOCTYPE svg><svg/>"#,
        r#"<!ENTITY a "b"><svg/>"#,
        r#"<svg xmlns:s="http://www.w3.org/2000/svg"><s:script>alert(1)</s:script></svg>"#,
        "<svg><s:foreignObject/></svg>",
        "<svg><style>@import url(https://x.test/a.css);</style></svg>",
        r#"<svg><s:style/></svg>"#,
        r#"<svg><path style="fill:\75rl(https://x.test/a)"/></svg>"#,
        r#"<svg><rect style="fill:url(https://x.test/a)"/></svg>"#,
        r#"<svg><rect filter="url( 'https://x.test/a')"/></svg>"#,
        r#"<svg><a><animate attributeName="&#104;ref" values="javascript:x"/></a></svg>"#,
        r#"<svg><set attributeName="onclick" to="x()"/></svg>"#,
        r#"<svg><animateTransform/></svg>"#,
        r#"<svg><iframe/></svg>"#,
        r#"<svg><object/></svg>"#,
        r#"<svg><embed/></svg>"#,
        r#"<svg><use s:href="https://x.test/a.svg#b"/></svg>"#,
        r#"<svg><rect s:onload="x()"/></svg>"#,
        r#"<svg><rect fill="&#117;rl(x)"/></svg>"#,
        "<svg><![CDATA[<x/>]]></svg>",
        r#"<?xml-stylesheet type="text/css" href="https://x.test/a.css"?><svg/>"#,
        r#"<h:img xmlns:h="http://www.w3.org/1999/xhtml" src="https://x.test/p.png"/>"#,
        r#"<svg><div xmlns="http://www.w3.org/1999/xhtml"><img src="https://x.test/p"/></div></svg>"#,
        r#"<svg><rect style="mask-image:image-set('https://x.test/a.png' 1x)"/></svg>"#,
        r##"<svg xml:base="https://x.test/"><use href="#a"/></svg>"##,
        r#"<svg><rect/onload="x()"/></svg>"#,
        "<svg><!--><script>alert(1)</script>--></svg>",
        "<svg>text</svg>",
        "<svg><rect fill=red/></svg>",
        r#"<svg xmlns="http://www.w3.org/1999/xhtml"/>"#,
        r##"<svg><use href="a.svg#b"/></svg>"##,
        r#"<svg><rect fill="javascript:x"/></svg>"#,
        r#"<svg><a/></svg>"#,
        "<svg><!-- a -- b --></svg>",
    ];
    for (i, svg) in good.iter().enumerate() {
        fs::write(d.join(format!("g{i}.svg")), svg).unwrap();
        assert!(read_icon(d, &format!("g{i}.svg")).is_ok(), "{svg}");
    }
    for (i, svg) in bad.iter().enumerate() {
        fs::write(d.join(format!("b{i}.svg")), svg).unwrap();
        assert!(read_icon(d, &format!("b{i}.svg")).is_err(), "{svg}");
    }
}

#[test]
fn read_icon_accepts_shipped_and_typical_svg_icons() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let mut all: Vec<String> = fs::read_dir("tests/fixtures/svg")
        .unwrap()
        .map(|e| fs::read_to_string(e.unwrap().path()).unwrap())
        .collect();
    assert!(all.len() >= 15);
    all.push(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<!-- lucide -->
<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="lucide lucide-x" aria-hidden="true">
  <title>x &gt; y</title>
  <defs><linearGradient id="g"><stop offset="0" stop-color="#fff"/></linearGradient></defs>
  <g clip-path="url(#c)"><path d="M18 6 6 18"/><path d="m6 6 12 12"/><circle cx="12" cy="12" r="10" fill="url(#g)"/><use xlink:href="#p"/></g>
</svg>"##
            .replace("&gt;", ">"),
    );
    for (i, svg) in all.iter().enumerate() {
        fs::write(d.join(format!("s{i}.svg")), svg).unwrap();
        assert!(read_icon(d, &format!("s{i}.svg")).is_ok(), "{svg}");
    }
}

#[test]
fn job_plan_reads_the_sheet_example_and_its_defaults() {
    let plan: JobPlan = serde_json::from_value(json!({
        "label": "Build game files",
        "steps": ["Checking the dump", "Relinking", "Writing"],
        "argv": ["/x/astroport/0.3.0/bin/astroport-build", "--game", "PPSA01234"],
        "env": {"RUST_LOG": "info"},
        "cwd": "/x/astroport/data",
        "writable": ["/x/astroport/data/generated"],
        "admission": {"blocks_launch": true, "pauses_while_playing": false,
                      "runs_while_playing": false, "counts_against_downloads": false},
        "notify": {"completed": true, "failed": true},
        "changes_software": true, "resumable": false, "cleanup": true}))
    .unwrap();
    assert_eq!(
        (plan.steps.len(), plan.env["RUST_LOG"].as_str()),
        (3, "info")
    );
    assert!(
        plan.admission.blocks_launch && plan.changes_software && plan.cleanup && !plan.resumable
    );

    let min: JobPlan = serde_json::from_value(json!({"label": "B", "steps": ["s"], "argv": ["/x"],
        "cwd": "/d", "admission": {}}))
    .unwrap();
    assert!(min.env.is_empty() && min.writable.is_empty());
    assert!(!min.changes_software && !min.resumable && !min.cleanup);
    assert_eq!(min.admission, JobAdmission::default());
    assert_eq!(
        min.notify,
        JobNotify {
            completed: true,
            failed: true
        }
    );
    assert_eq!(
        serde_json::to_value(min.admission).unwrap(),
        json!({"blocks_launch": false,
        "pauses_while_playing": false, "runs_while_playing": false, "counts_against_downloads": false})
    );
    assert!(
        serde_json::from_value::<JobPlan>(json!({"label": "B", "steps": ["s"], "argv": ["/x"],
        "cwd": "/d"}))
        .is_err(),
        "admission is required"
    );
}

#[test]
fn job_plan_params_serialise_as_the_sheet_shows() {
    let p = JobPlanParams {
        job: "build".into(),
        game: Some("PPSA01234".into()),
        params: Default::default(),
        cleanup: false,
        resume: None,
    };
    assert_eq!(
        serde_json::to_value(&p).unwrap(),
        json!({"job": "build", "game": "PPSA01234",
        "params": {}, "cleanup": false, "resume": null})
    );
    let back: JobPlanParams = serde_json::from_value(json!({"job": "build", "cleanup": true,
        "resume": {"step": 1, "done": 120, "total": null}}))
    .unwrap();
    assert!(back.cleanup && back.game.is_none() && back.params.is_empty());
    let r = back.resume.unwrap();
    assert_eq!((r.step, r.done, r.total), (1, Some(120), None));
    assert_eq!((JOBS, LIVE), ("jobs", "live"));
    assert!(FEATURES.contains(&LIVE), "m5 adds live");
}

fn installed_job(r: &Roots) -> JobPlan {
    JobPlan {
        label: "Build game files".into(),
        steps: vec!["Writing".into()],
        argv: vec![r.install.join("bin/emu").to_str().unwrap().into()],
        env: [("RUST_LOG".into(), "info".into())].into(),
        cwd: r.data.clone(),
        writable: vec![r.data.join("work")],
        admission: JobAdmission::default(),
        notify: JobNotify::default(),
        changes_software: false,
        resumable: false,
        cleanup: false,
        space: None,
        compat: None,
        progress: "frames".into(),
        done: Vec::new(),
    }
}

#[test]
fn job_plan_checks_install_program_and_declared_folders() {
    use std::os::unix::fs::symlink;

    let (t, mut r) = roots();
    let outside = t.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("program"), b"fixture").unwrap();
    fs::write(r.data.join("program"), b"fixture").unwrap();
    fs::create_dir(r.data.join("work")).unwrap();
    symlink(outside.join("program"), r.install.join("bin/link")).unwrap();
    symlink(&outside, r.data.join("link")).unwrap();

    let plan = installed_job(&r);
    plan.validate(&r).unwrap();
    let writable = |path| JobPlan {
        writable: vec![path],
        ..plan.clone()
    };
    let missing = r.data.join("work/new/cache");
    writable(missing.clone()).validate(&r).unwrap();
    assert!(!missing.exists());
    writable(r.user[0].join("work")).validate(&r).unwrap();

    let argv = |argv| JobPlan {
        argv,
        ..plan.clone()
    };
    let program = |path: &std::path::Path| argv(vec![path.to_str().unwrap().into()]);
    let env = |key: &str, value: &str| JobPlan {
        env: [(key.into(), value.into())].into(),
        ..plan.clone()
    };
    for (case, bad) in [
        ("empty argv", argv(vec![])),
        ("relative program", argv(vec!["bin/emu".into()])),
        ("outside program link", program(&r.install.join("bin/link"))),
        ("data program", program(&r.data.join("program"))),
        ("program directory", program(&r.install.join("bin"))),
        (
            "NUL argument",
            argv(vec![plan.argv[0].clone(), "a\0b".into()]),
        ),
        ("reserved environment", env("MYGS_JOB_ID", "id")),
        ("empty environment key", env("", "x")),
        ("equals in environment key", env("A=B", "x")),
        ("NUL in environment key", env("A\0B", "x")),
        ("NUL in environment value", env("A", "x\0y")),
        (
            "outside cwd",
            JobPlan {
                cwd: outside.clone(),
                ..plan.clone()
            },
        ),
        (
            "cwd file",
            JobPlan {
                cwd: r.data.join("program"),
                ..plan.clone()
            },
        ),
        ("inside install", writable(r.install.join("bin"))),
        ("missing inside install", writable(r.install.join("new"))),
        ("writable file", writable(r.data.join("program"))),
        (
            "writable below file",
            writable(r.data.join("program/subdir")),
        ),
        (
            "writable link escapes the roots",
            writable(r.data.join("link/subdir")),
        ),
        (
            "writable parent component",
            writable(r.data.join("work/../new")),
        ),
        ("writable relative path", writable("work".into())),
    ] {
        assert!(bad.validate(&r).is_err(), "accepted {case}");
    }

    r.user.push(t.path().to_path_buf());
    assert!(writable(t.path().to_path_buf()).validate(&r).is_err());
    assert!(writable(r.install.join("new")).validate(&r).is_err());
}

#[test]
fn job_plan_checks_words_steps_and_play_flags() {
    let (_t, r) = roots();
    let mut plan = installed_job(&r);
    plan.label = "é".repeat(80);
    plan.steps = vec!["é".repeat(40); 16];
    for admission in [
        JobAdmission {
            blocks_launch: true,
            ..Default::default()
        },
        JobAdmission {
            pauses_while_playing: true,
            ..Default::default()
        },
        JobAdmission {
            runs_while_playing: true,
            ..Default::default()
        },
        JobAdmission {
            counts_against_downloads: true,
            ..Default::default()
        },
    ] {
        JobPlan {
            admission,
            ..plan.clone()
        }
        .validate(&r)
        .unwrap();
    }

    for label in ["", "  ", "Build\nfiles", &"é".repeat(81)] {
        assert!(
            JobPlan {
                label: label.into(),
                ..plan.clone()
            }
            .validate(&r)
            .is_err()
        );
    }
    for steps in [
        vec![],
        vec!["".into()],
        vec!["  ".into()],
        vec!["One\nTwo".into()],
        vec!["é".repeat(41)],
        vec!["Write".into(); 17],
    ] {
        assert!(
            JobPlan {
                steps,
                ..plan.clone()
            }
            .validate(&r)
            .is_err()
        );
    }
    plan.admission.pauses_while_playing = true;
    plan.admission.runs_while_playing = true;
    assert_eq!(
        plan.validate(&r).unwrap_err().to_string(),
        "job admission has conflicting play flags"
    );
}

#[test]
fn standard_launch_wire_accepts_m1_and_rejects_wrong_known_types() {
    let reply = json!({"argv": ["/fixture"], "cwd": "/", "native_frames": true});
    let plan: LaunchPlan = serde_json::from_value(reply.clone()).unwrap();
    assert_eq!(serde_json::to_value(plan.applied).unwrap(), json!({}));
    let mut reply = reply;
    reply.as_object_mut().unwrap().remove("native_frames");
    assert!(
        !serde_json::from_value::<LaunchPlan>(reply.clone())
            .unwrap()
            .native_frames
    );
    reply["applied"] = json!({"display.fps": 60, "display.hdr": false, "source.debug": true});
    let plan: LaunchPlan = serde_json::from_value(reply.clone()).unwrap();
    assert_eq!(plan.applied.fps, Some(60));
    assert_eq!(plan.applied.hdr, Some(false));
    assert_eq!(
        serde_json::to_value(plan.applied).unwrap(),
        json!({"display.fps": 60, "display.hdr": false})
    );
    for fps in [json!("60"), json!(-1)] {
        reply["applied"]["display.fps"] = fps;
        assert!(serde_json::from_value::<LaunchPlan>(reply.clone()).is_err());
    }
    let params = json!({"game": "a", "standard": {}, "values": {},
        "capture": "native", "controllers": []});
    let plan: LaunchParams = serde_json::from_value(params.clone()).unwrap();
    assert_eq!(serde_json::to_value(plan).unwrap()["play"], "stream");
    for play in ["local", "stream"] {
        let mut params = params.clone();
        params["play"] = json!(play);
        let plan: LaunchParams = serde_json::from_value(params).unwrap();
        assert_eq!(serde_json::to_value(plan).unwrap()["play"], play);
    }
}

#[test]
fn a_generated_executable_must_match_its_record() {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;

    let (temp, mut roots) = roots();
    let installed = roots.install.join("bin/emu");
    fs::set_permissions(&installed, fs::Permissions::from_mode(0o700)).unwrap();
    let generated = roots.data.join("generated");
    let exe = generated.join("nested/emu");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    let bytes = b"test executable";
    fs::write(&exe, bytes).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();

    let launch = |path: &Path, roots: &Roots| {
        let plan: LaunchPlan = serde_json::from_value(
            json!({"argv": [path], "cwd": roots.data, "native_frames": false}),
        )
        .unwrap();
        plan.into_game("example", "Example", roots)
    };
    let refused = |path: &Path, roots: &Roots| {
        let error = launch(path, roots).unwrap_err();
        assert!(error.is::<GeneratedChanged>(), "{error}");
    };

    assert_eq!(launch(&installed, &roots).unwrap().executable, installed);
    refused(&exe, &roots);
    roots
        .generated
        .insert(exe.clone(), format!("{:x}", Sha256::digest(bytes)));
    assert_eq!(launch(&exe, &roots).unwrap().executable, exe);
    let mut worker = installed_job(&roots);
    worker.argv[0] = exe.to_str().unwrap().to_owned();
    assert!(worker.validate(&roots).is_err());

    fs::write(&exe, b"changed").unwrap();
    refused(&exe, &roots);
    fs::write(&exe, bytes).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o600)).unwrap();
    refused(&exe, &roots);
    fs::remove_file(&exe).unwrap();
    refused(&exe, &roots);

    symlink(&installed, &exe).unwrap();
    refused(&exe, &roots);
    refused(&generated.join("nested/../../generated/nested/emu"), &roots);
    fs::remove_file(&exe).unwrap();
    symlink(roots.install.join("bin"), generated.join("linked")).unwrap();
    refused(&generated.join("linked/emu"), &roots);
    fs::remove_dir_all(&generated).unwrap();
    symlink(roots.install.join("bin"), &generated).unwrap();
    refused(&generated.join("emu"), &roots);

    for outside in [
        temp.path().join("other/data/generated/emu"),
        roots.data.join("generated-other/emu"),
    ] {
        fs::create_dir_all(outside.parent().unwrap()).unwrap();
        fs::write(&outside, bytes).unwrap();
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o700)).unwrap();
        roots
            .generated
            .insert(outside.clone(), format!("{:x}", Sha256::digest(bytes)));
        assert!(launch(&outside, &roots).is_err(), "accepted {outside:?}");
    }
}

/// A build folder MyGS gives a game is a root: its writable folders and certified executables
/// are accepted; an uncertified program in it or a link out of it is refused.
#[test]
fn a_build_root_holds_writable_folders_and_certified_programs() {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::{PermissionsExt, symlink};

    let (temp, mut roots) = roots();
    let build = temp.path().join("games-location/emu/game/1.0-0a1b2c3d");
    fs::create_dir_all(build.join("bin")).unwrap();
    let exe = build.join("bin/game");
    fs::write(&exe, b"built").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let mut job = installed_job(&roots);
    job.writable = vec![build.join("out")];
    assert!(job.validate(&roots).is_err(), "outside every root");
    assert!(roots.inside(&exe, false).is_err());
    roots.builds.push(build.clone());
    job.validate(&roots).unwrap();
    assert_eq!(roots.inside(&exe, false).unwrap(), exe);

    let launch = |roots: &Roots| {
        let plan: LaunchPlan = serde_json::from_value(
            json!({"argv": [exe], "cwd": roots.data, "native_frames": false}),
        )
        .unwrap();
        plan.into_game("example", "Example", roots)
    };
    let error = launch(&roots).unwrap_err();
    assert!(error.is::<GeneratedChanged>(), "{error}");
    roots
        .generated
        .insert(exe.clone(), format!("{:x}", Sha256::digest(b"built")));
    assert_eq!(launch(&roots).unwrap().executable, exe);
    let linked = build.join("bin/linked");
    symlink(roots.install.join("bin/emu"), &linked).unwrap();
    let plan: LaunchPlan = serde_json::from_value(
        json!({"argv": [linked], "cwd": roots.data, "native_frames": false}),
    )
    .unwrap();
    assert!(plan.into_game("example", "Example", &roots).is_err());
}

#[test]
fn launch_plan_hdr_is_optional_and_defaults_to_sdr() {
    let reply = json!({"argv": ["/fixture"], "cwd": "/", "native_frames": false});
    let plan: LaunchPlan = serde_json::from_value(reply.clone()).unwrap();
    assert!(!plan.hdr);
    assert!(serde_json::to_value(&plan).unwrap().get("hdr").is_none());
    let mut asks = reply;
    asks["hdr"] = json!(true);
    let plan: LaunchPlan = serde_json::from_value(asks).unwrap();
    assert!(plan.hdr);
    assert_eq!(serde_json::to_value(&plan).unwrap()["hdr"], json!(true));
}

#[test]
fn hello_for_protocol_3_must_match_the_manifest() {
    let hello = |protocol: u32| -> Hello {
        serde_json::from_value(
            json!({"protocol": protocol, "version": "0.9.3", "roles": ["emulator"]}),
        )
        .unwrap()
    };
    let (p2, p3) = (manifest("[\"emulator\"]"), manifest_p(3, "[\"emulator\"]"));
    assert!(hello(3).validate(&p2).is_err(), "a 3 hello on a 2 manifest");
    assert!(hello(2).validate(&p3).is_err(), "a 2 hello on a 3 manifest");
    assert!(hello(3).validate(&p3).unwrap().is_empty());
    assert!(hello(2).validate(&p2).unwrap().is_empty());
    assert!(hello(4).validate(&p3).is_err());
    assert_eq!(SUPPORTED, [2, 3]);
    assert!(supported(2) && supported(3) && !supported(1) && !supported(4));
    assert_eq!(
        parse_role("store"),
        Some(mygs_extension::manifest::Role::Store)
    );
    assert_eq!(parse_role("painter"), None);
}

#[test]
fn a_store_hello_declaring_readiness_and_route_facts_has_no_warnings() {
    let h: Hello = serde_json::from_value(json!({"protocol": 3, "version": "0.9.3", "roles": ["store"],
        "features": [STORE_READINESS, STORE_ROUTE_FACTS], "store": {"name": "Shop", "capabilities": ["account"]}}))
    .unwrap();
    assert_eq!(
        h.validate(&manifest_p(3, "[\"store\"]")).unwrap(),
        Vec::<String>::new()
    );
    assert!(h.has("store.readiness") && h.has("store.route_facts"));
    assert!(FEATURES.contains(&STORE_READINESS) && FEATURES.contains(&STORE_ROUTE_FACTS));
}

#[test]
fn a_store_hello_needs_its_store_block() {
    let m = manifest_p(3, "[\"store\"]");
    let hello = |store: serde_json::Value| -> Hello {
        let mut v = json!({"protocol": 3, "version": "0.9.3", "roles": ["store"]});
        if !store.is_null() {
            v["store"] = store;
        }
        serde_json::from_value(v).unwrap()
    };
    assert!(hello(json!(null)).validate(&m).is_err(), "no store block");
    let ok = hello(json!({"name": "Shop", "capabilities": ["account", "download", "launch"]}));
    assert!(ok.validate(&m).unwrap().is_empty());
    assert_eq!(ok.store.as_ref().unwrap().name, "Shop");
    let newer = hello(json!({"name": "Shop", "capabilities": ["account", "teleport"]}));
    assert_eq!(
        newer.validate(&m).unwrap().len(),
        1,
        "an unknown capability is a warning"
    );
    assert!(
        hello(json!({"name": "", "capabilities": []}))
            .validate(&m)
            .is_err()
    );
    assert!(
        serde_json::from_value::<StoreHello>(json!({"capabilities": ["account"]})).is_err(),
        "the store name is required"
    );
}

#[test]
fn job_params_v3_round_trip() {
    let params: JobParamsV3 = serde_json::from_value(json!({
        "action": "build", "location": "/games/mygs", "version": "1.2.0", "channel": "nightly",
        "inputs": {"dump": "/games/dumps/PPSA1"},
        "profile": {"id": "default", "values": {"fps": 60}, "mods": [{"id": "a", "on": true}, {"id": "b", "on": false}]},
        "payload": {"anything": [1, 2]}
    }))
    .unwrap();
    params.validate().unwrap();
    let carried = JobPlanParams {
        job: "build".into(),
        game: Some("PPSA1".into()),
        params: serde_json::to_value(&params)
            .unwrap()
            .as_object()
            .unwrap()
            .clone(),
        cleanup: false,
        resume: None,
    };
    let wire = serde_json::to_value(&carried).unwrap();
    let back: JobPlanParams = serde_json::from_value(wire).unwrap();
    let again: JobParamsV3 = serde_json::from_value(back.params.into()).unwrap();
    assert_eq!(again, params);
    assert_eq!(
        again
            .profile
            .unwrap()
            .mods
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"],
        "mod order is kept"
    );

    let minimal: JobParamsV3 = serde_json::from_value(json!({"action": "clean"})).unwrap();
    minimal.validate().unwrap();
    let bad = |v: serde_json::Value| serde_json::from_value::<JobParamsV3>(v).unwrap().validate();
    assert!(bad(json!({"action": "teleport"})).is_err());
    assert!(bad(json!({"action": "build", "location": "games"})).is_err());
    assert!(bad(json!({"action": "build", "location": "/a/../b"})).is_err());
    assert!(bad(json!({"action": "build", "inputs": {"dump": "rel/x"}})).is_err());
    assert!(bad(json!({"action": "build", "inputs": {"Bad Id": "/x"}})).is_err());
    assert!(bad(json!({"action": "build", "profile": {"id": "p", "values": {}, "mods": [{"id": "a", "on": true}, {"id": "a", "on": false}]}})).is_err());
}

#[test]
fn launch_plan_compat_is_protocol_3_only() {
    let (t, _r) = roots();
    let plan = |compat: serde_json::Value| -> LaunchPlan {
        let mut v = json!({"argv": [t.path().join("install/bin/emu")], "cwd": t.path().join("data"), "native_frames": false});
        if !compat.is_null() {
            v["compat"] = compat;
        }
        serde_json::from_value(v).unwrap()
    };
    let proton = plan(json!({"kind": "proton"}));
    assert_eq!(proton.compat.as_ref().unwrap().kind, "proton");
    assert!(proton.validate_protocol(2).is_err());
    proton.validate_protocol(3).unwrap();
    assert!(plan(json!({"kind": "wine"})).validate_protocol(3).is_err());
    let native = plan(json!(null));
    native.validate_protocol(2).unwrap();
    native.validate_protocol(3).unwrap();
    assert!(
        !serde_json::to_value(&native)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("compat"),
        "a plan without compat keeps the protocol 2 shape"
    );
    let env = |key: &str| plan(json!({"kind": "proton", "environment": key}));
    env("connect").validate_protocol(3).unwrap();
    let long = "x".repeat(33);
    for bad in ["", "Connect", "1connect", "a/b", long.as_str()] {
        assert!(env(bad).validate_protocol(3).is_err(), "accepted {bad:?}");
    }
    assert!(
        !serde_json::to_string(&proton)
            .unwrap()
            .contains("environment")
    );
}

#[test]
fn job_plan_compat_is_protocol_3_only() {
    let job = |compat: serde_json::Value| -> JobPlan {
        let mut v = json!({"label": "Setup", "steps": ["Install"], "argv": ["/x"], "cwd": "/", "admission": {}});
        if !compat.is_null() {
            v["compat"] = compat;
        }
        serde_json::from_value(v).unwrap()
    };
    let with = job(json!({"kind": "proton", "environment": "connect"}));
    with.validate_protocol(3).unwrap();
    assert!(with.validate_protocol(2).is_err());
    assert!(
        job(json!({"kind": "proton", "environment": "Bad"}))
            .validate_protocol(3)
            .is_err()
    );
    job(json!(null)).validate_protocol(2).unwrap();
}

#[test]
fn job_progress_lines_and_done_files_are_protocol_3() {
    let (_t, r) = roots();
    let plan = installed_job(&r);
    assert_eq!(plan.progress, "frames");
    assert!(plan.done.is_empty());
    plan.validate(&r).unwrap();
    plan.validate_protocol(2).unwrap();

    let done = r.data.join("work/game.bin");
    let lines = JobPlan {
        progress: "lines".into(),
        done: vec![done.to_string_lossy().into_owned()],
        ..plan.clone()
    };
    lines.validate(&r).unwrap();
    lines.validate_protocol(3).unwrap();
    assert!(lines.validate_protocol(2).is_err());

    let min: JobPlan = serde_json::from_value(json!({"label": "B", "steps": ["s"],
        "argv": ["/x"], "cwd": "/d", "admission": {}}))
    .unwrap();
    assert_eq!(min.progress, "frames");
    assert!(min.done.is_empty());

    let bad = |progress: &str, done: Vec<String>| JobPlan {
        progress: progress.into(),
        done,
        ..plan.clone()
    };
    for case in [
        bad("bars", Vec::new()),
        bad("lines", vec!["relative/game.bin".into()]),
        bad(
            "lines",
            vec![r.data.join("elsewhere.bin").to_string_lossy().into_owned()],
        ),
        bad(
            "lines",
            vec![
                r.data
                    .join("work/../game.bin")
                    .to_string_lossy()
                    .into_owned(),
            ],
        ),
        bad(
            "lines",
            vec![r.data.join("work").to_string_lossy().into_owned()],
        ),
        bad(
            "lines",
            (0..17)
                .map(|i| {
                    r.data
                        .join(format!("work/{i}.bin"))
                        .to_string_lossy()
                        .into_owned()
                })
                .collect(),
        ),
    ] {
        assert!(case.validate(&r).is_err(), "accepted {case:?}");
    }
}

#[test]
fn setup_is_a_job_action() {
    assert_eq!(JOB_ACTIONS.last(), Some(&"setup"));
}

#[test]
fn launch_params_v3_carry_the_shared_features() {
    let p: LaunchParamsV3 = serde_json::from_value(json!({
        "game": "PPSA1", "standard": {}, "values": {}, "capture": "native", "play": "local", "controllers": [],
        "device": {"gpu_vendor": "nvidia", "gpu_name": "RTX 3090", "vram_mib": 24576, "cpu_vendor": "AuthenticAMD",
            "cpu_level": "x86_64_v3", "os": "CachyOS", "screen": [3840, 2160]},
        "inputs": {"dump": "/games/dumps/PPSA1"}, "build_dir": "/games/mygs/astro/PPSA1/1.0-abcdef12"
    }))
    .unwrap();
    p.validate().unwrap();
    assert_eq!(p.base.game, "PPSA1");
    assert_eq!(p.device.screen, Some((3840, 2160)));
    let mut bad = p.clone();
    bad.device.gpu_vendor = "voodoo".into();
    assert!(bad.validate().is_err());
    let mut bad = p.clone();
    bad.device.cpu_level = "x86_64_v4".into();
    assert!(bad.validate().is_err());
    let mut bad = p;
    bad.build_dir = Some("relative".into());
    assert!(bad.validate().is_err());
}

#[test]
fn game_entry_v3_reads_a_protocol_2_entry_and_checks_its_fields() {
    let (_t, r) = roots();
    let entry = |extra: serde_json::Value| -> GameEntryV3 {
        let mut v = json!({"id": "PPSA1", "title": "Game", "platform": "ps5", "installed": false});
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    };
    let plain = entry(json!({}));
    plain.validate(&r).unwrap();
    assert!(plain.inputs.is_empty() && plain.build.is_none() && !plain.mods);
    let full = entry(json!({
        "inputs": [{"id": "dump", "label": "your game dump", "kind": "folder"}],
        "build": {"state": "stale", "version": "1.2"},
        "channels": ["stable", "nightly"], "mods": true
    }));
    full.validate(&r).unwrap();
    assert_eq!(full.base.id, "PPSA1");
    for bad in [
        json!({"inputs": [{"id": "dump", "label": "Dump", "kind": "disc"}]}),
        json!({"inputs": [{"id": "dump", "label": "", "kind": "file"}]}),
        json!({"inputs": [{"id": "dump", "label": "A", "kind": "file"}, {"id": "dump", "label": "B", "kind": "file"}]}),
        json!({"build": {"state": "half"}}),
        json!({"channels": ["Night Ly"]}),
        json!({"channels": ["a", "a"]}),
        json!({"title": ""}),
    ] {
        assert!(entry(bad.clone()).validate(&r).is_err(), "accepted {bad}");
    }
}

#[test]
fn shared_feature_replies_are_checked() {
    let input = |v: serde_json::Value| serde_json::from_value::<InputState>(v).unwrap().validate();
    input(json!({"id": "dump", "state": "ok", "version": "1.0"})).unwrap();
    input(json!({"id": "dump", "state": "missing", "message": "Choose the dump folder"})).unwrap();
    assert!(input(json!({"id": "dump", "state": "great"})).is_err());
    assert!(input(json!({"id": "dump", "state": "ok", "message": "two\nlines"})).is_err());

    let version =
        |v: serde_json::Value| serde_json::from_value::<VersionInfo>(v).unwrap().validate();
    version(json!({"id": "1.2.0", "name": "1.2.0", "channel": "stable", "installed": true}))
        .unwrap();
    assert!(
        version(json!({"id": "../x", "name": "x", "channel": "stable", "installed": false}))
            .is_err()
    );
    assert!(
        version(json!({"id": "1", "name": "x", "channel": "Stable!", "installed": false})).is_err()
    );

    let module = |v: serde_json::Value| serde_json::from_value::<ModInfo>(v).unwrap().validate();
    module(json!({"id": "fps60", "title": "60 FPS", "source": "built in", "default_on": true}))
        .unwrap();
    assert!(
        module(json!({"id": "a b", "title": "x", "source": "s", "default_on": false})).is_err()
    );
    assert!(module(json!({"id": "a", "title": "", "source": "s", "default_on": false})).is_err());

    let facts: DeviceFacts = serde_json::from_value(
        json!({"gpu_vendor": "other", "gpu_name": "", "cpu_vendor": "GenuineIntel",
        "cpu_level": "x86_64", "os": "Fedora Linux 45"}),
    )
    .unwrap();
    facts.validate().unwrap();
    assert!(facts.vram_mib.is_none() && facts.screen.is_none());
}

/// A store game runs from the game folder MyGS installed it in, and only from there.
#[test]
fn a_store_game_runs_from_its_game_folder() {
    let (t, mut r) = roots();
    let folder = t.path().join("library/alpha");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("run.sh"), b"#!/bin/sh\n").unwrap();
    let plan: LaunchPlan = serde_json::from_value(json!({
        "argv": [folder.join("run.sh")], "cwd": folder, "native_frames": false
    }))
    .unwrap();
    assert!(plan.clone().into_game("store/alpha", "Alpha", &r).is_err());
    r.games.push(folder.clone());
    let game = plan.into_game("store/alpha", "Alpha", &r).unwrap();
    assert_eq!(
        game.executable,
        folder.join("run.sh").canonicalize().unwrap()
    );
}

#[test]
fn paths_outside_the_roots_are_refused() {
    let (t, r) = roots();
    let data = t.path().join("data");
    let saves = data.join("saves");
    fs::create_dir_all(&saves).unwrap();
    fs::write(saves.join("slot.sav"), b"save").unwrap();
    let plan = |saves: Vec<std::path::PathBuf>| -> LaunchPlan {
        serde_json::from_value(json!({
            "argv": [t.path().join("install/bin/emu")],
            "cwd": data,
            "native_frames": false,
            "writable": [data],
            "exit_codes": {"120": "The build is missing."},
            "saves": saves
        }))
        .unwrap()
    };
    let good = plan(vec![saves.join("*.sav")]);
    good.clone().validate_protocol(3).unwrap();
    good.into_game("kytyps5/abc", "Game", &r).unwrap();
    // A missing save path inside the data root is allowed and skipped at backup time.
    plan(vec![data.join("future/slot.sav")])
        .into_game("kytyps5/abc", "Game", &r)
        .unwrap();

    let outside = t.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.sav"), b"secret").unwrap();
    std::os::unix::fs::symlink(&outside, saves.join("escape")).unwrap();
    for bad in [
        t.path().join("install/bin/emu"),
        t.path().join("games/cover.png"),
        std::path::PathBuf::from("/etc/passwd"),
        t.path().join("install/*.sav"),
        saves.join("../slot.sav"),
        saves.join("escape/secret.sav"),
        saves.join("escape/*.sav"),
    ] {
        assert!(
            plan(vec![bad.clone()])
                .into_game("kytyps5/abc", "Game", &r)
                .is_err(),
            "accepted save outside the roots: {}",
            bad.display()
        );
    }
}

#[test]
fn exit_messages_and_saves_are_checked() {
    let (t, r) = roots();
    let data = t.path().join("data");
    fs::create_dir_all(data.join("saves")).unwrap();
    let plan = |exit_codes: serde_json::Value, saves: serde_json::Value| -> LaunchPlan {
        serde_json::from_value(json!({
            "argv": [t.path().join("install/bin/emu")],
            "cwd": data,
            "native_frames": false,
            "writable": [data],
            "exit_codes": exit_codes,
            "saves": saves
        }))
        .unwrap()
    };
    let listed = plan(json!({"120": "The build is missing."}), json!([]));
    assert!(listed.validate_protocol(2).is_err());
    listed.validate_protocol(3).unwrap();
    listed.into_game("kytyps5/abc", "Game", &r).unwrap();
    let ok = plan(json!({"120": "ok"}), json!([data.join("saves")]));
    assert!(ok.validate_protocol(2).is_err());
    ok.validate_protocol(3).unwrap();
    ok.into_game("kytyps5/abc", "Game", &r).unwrap();
    plan(json!({}), json!([])).validate_protocol(2).unwrap();

    let many_codes: serde_json::Map<String, serde_json::Value> =
        (0..33).map(|i| (i.to_string(), json!("message"))).collect();
    assert!(
        plan(serde_json::Value::Object(many_codes), json!([]))
            .validate_protocol(3)
            .is_err()
    );
    assert!(
        plan(json!({"1": "x".repeat(201)}), json!([]))
            .validate_protocol(3)
            .is_err()
    );
    assert!(
        plan(json!({"1": ""}), json!([]))
            .validate_protocol(3)
            .is_err()
    );
    let many_saves: Vec<_> = (0..17).map(|i| data.join(format!("saves/{i}"))).collect();
    assert!(
        plan(json!({}), json!(many_saves))
            .into_game("kytyps5/abc", "Game", &r)
            .is_err()
    );
    assert!(
        plan(json!({}), json!([data.join("*/slot.sav")]))
            .validate_protocol(3)
            .is_err()
    );
}
