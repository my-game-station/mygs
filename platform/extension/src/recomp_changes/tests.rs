use super::*;
use serde_json::json;
use std::collections::HashSet;

fn compared(shown: &Value, own: &Value) -> Vec<RecompChange> {
    compare_launcher_files(
        own.to_string().as_bytes(),
        shown.to_string().as_bytes(),
        &[],
    )
    .unwrap()
    .changes
}

fn listed(shown: &Value, own: &Value) -> RecompChanges {
    RecompChanges::new(String::new(), compared(shown, own)).unwrap()
}

fn item(
    kind: &str,
    step: Option<&str>,
    label: Option<&str>,
    old: Option<&str>,
    new: Option<&str>,
) -> Value {
    json!({"kind": kind, "step": step, "label": label, "old": old, "new": new, "cut": false})
}

/// The items without the numbers of their setting and option, which have tests of their own.
fn plain(items: &[RecompChange]) -> Value {
    let mut items = json!(items);
    for item in items.as_array_mut().unwrap() {
        let item = item.as_object_mut().unwrap();
        item.remove("setting").unwrap();
        item.remove("option").unwrap();
    }
    items
}

/// A file with every field the reader knows and an unknown one at each level.
fn full() -> Value {
    json!({
        "format": 1,
        "name": "Sample",
        "game": {
            "kind": "folder", "label": "Your copy",
            "check": {"file": "a.bin", "nup_build_id": "e0f3ccfa"},
            "update": {"label": "Update", "accepts": "file", "optional": true, "odd": 1},
            "odd": 1
        },
        "inputs": [{
            "id": "game", "label": "Game", "help": "Pick it", "role": "game", "optional": false,
            "formats": [
                {"type": "file", "extensions": ["iso", "pkg"], "requires": ["key"], "odd": 1}
            ],
            "check": {"file": "a.bin", "nup_build_id": "e0f3ccfa", "odd": 1},
            "odd": 1
        }, {"id": "key", "label": "Key"}],
        "prepare": {
            "program": ["setup.exe", "setup.sh"], "args": ["--prepare"], "env": {"MODE": "setup"},
            "label": "Building", "done": ["{data}/done"],
            "options": [{
                "id": "hd", "label": "HD", "note": "Large", "args": ["--hd"], "os": ["linux"],
                "gpu": "nvidia", "default": true, "required": false,
                "license": {"name": "Terms", "url": "https://example.org/terms", "odd": 1},
                "odd": 1
            }, {"id": "sd", "label": "SD"}],
            "odd": 1
        },
        "start": {"program": ["run.sh"], "args": ["--play"], "env": {"MODE": "play"}, "odd": 1},
        "settings": [{
            "id": "view", "label": "View", "help": "Width", "group": "Display", "advanced": false,
            "choices": [
                {"label": "Wide", "set": {"Video.Wide": "1"}, "args": ["--wide"], "odd": 1}
            ],
            "defaults": {"Video.Wide": "1"}, "in": "args", "odd": 1
        }, {"id": "sound", "label": "Sound"}],
        "config": [{
            "id": "main", "format": "ini", "file": [{"path": "{install}/a.ini", "odd": 1}],
            "ensure": {"Video.Vsync": "1"}, "always": {"Video.Intro": "false"},
            "new": {"Video.Wide": "1"}, "game_path": "Paths.Game", "odd": 1
        }, {"id": "pads", "format": "ini", "file": "{data}/pads.ini"}]
    })
}

fn paths(value: &Value, at: &str, out: &mut Vec<String>) {
    let children: Vec<(String, &Value)> = match value {
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| (key.clone(), value))
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, value)| (index.to_string(), value))
            .collect(),
        _ => return,
    };
    for (key, value) in children {
        let at = format!("{at}/{key}");
        paths(value, &at, out);
        out.push(at);
    }
}

fn without(file: &Value, at: &str) -> Value {
    let mut file = file.clone();
    let (parent, key) = at.rsplit_once('/').unwrap();
    match file.pointer_mut(parent).unwrap() {
        Value::Object(map) => {
            map.remove(key);
        }
        Value::Array(items) => {
            items.remove(key.parse().unwrap());
        }
        _ => unreachable!(),
    }
    file
}

/// Every place of the file, changed to every shape of value, removed, or given a new field.
#[test]
fn every_difference_is_an_item_that_shows_it() {
    let shown = full();
    let sections = ["game", "inputs", "prepare", "start", "settings", "config"];
    let mut places = Vec::new();
    for section in sections {
        places.push(format!("/{section}"));
        paths(&shown[section], &format!("/{section}"), &mut places);
    }
    let odd = [
        json!(null),
        json!("null"),
        json!("none"),
        json!(""),
        json!([]),
        json!([""]),
        json!(["null"]),
        json!([null]),
        json!([1]),
        json!("[1]"),
        json!(["[1]"]),
        json!({}),
        json!([{}]),
        json!([[]]),
        json!(["()"]),
        json!({"odd": 2}),
        json!([{"id": "game"}, {"id": "game"}]),
        json!(true),
        json!("true"),
        json!(1),
        json!(1.0),
        json!("x y"),
        json!(["x y"]),
        json!(["x", "y"]),
    ];
    let mut files = vec![shown.clone()];
    for at in &places {
        files.push(without(&shown, at));
        for value in &odd {
            let mut file = shown.clone();
            *file.pointer_mut(at).unwrap() = value.clone();
            files.push(file);
        }
        if shown.pointer(at).is_some_and(Value::is_object) {
            for value in &odd {
                let mut file = shown.clone();
                file.pointer_mut(at).unwrap()["new"] = value.clone();
                files.push(file);
            }
        }
    }
    let decides = |file: &Value| {
        let mut file = file.clone();
        if let Some(step) = file.get_mut("prepare").and_then(Value::as_object_mut)
            && step
                .get("label")
                .is_some_and(|label| label.is_null() || label.is_string())
        {
            step.remove("label");
        }
        sections.map(|section| file.get(section).cloned())
    };
    // Each against the whole file, and against its neighbour: the same place with another odd
    // value. Both ways.
    let pairs = files
        .iter()
        .map(|file| (&shown, file))
        .chain(files.windows(2).map(|pair| (&pair[0], &pair[1])));
    for (one, two) in pairs.flat_map(|(one, two)| [(one, two), (two, one)]) {
        let changes = listed(one, two);
        let same = decides(one) == decides(two);
        assert_eq!(changes.items.is_empty(), same, "{one}\n{two}");
        for item in &changes.items {
            assert_ne!(item.old, item.new, "{one}\n{two}\n{item:?}");
        }
    }
}

/// A second change in the same entry never hides the first, not even a change of type alone.
#[test]
fn a_change_shows_beside_another_one() {
    let shown = full();
    let odd = [
        json!(null),
        json!("null"),
        json!("none"),
        json!("true"),
        json!(true),
        json!("1"),
        json!(1),
        json!("a"),
        json!(["a"]),
        json!([["a"]]),
        json!([]),
        json!({}),
        json!("{}"),
        json!("()"),
        json!(["a:", "b"]),
        json!({"a": "b"}),
    ];
    for entry in [
        "/inputs/0",
        "/prepare/options/0",
        "/settings/0",
        "/config/0",
        "/game",
    ] {
        let mut places = Vec::new();
        paths(shown.pointer(entry).unwrap(), entry, &mut places);
        for at in places {
            // Another field of the entry changes too, and each value at `at` still gives a list
            // of its own.
            let texts: Vec<_> = odd
                .iter()
                .map(|value| {
                    let (mut old, mut own) = (shown.clone(), shown.clone());
                    *old.pointer_mut(&at).unwrap() = json!("before");
                    *own.pointer_mut(&at).unwrap() = value.clone();
                    own.pointer_mut(entry).unwrap()["beside"] = json!(2);
                    plain(&compared(&old, &own)).to_string()
                })
                .collect();
            for (one, text) in texts.iter().enumerate() {
                let same = texts.iter().position(|other| other == text);
                assert_eq!(same, Some(one), "{at}: {} {text}", odd[one]);
            }
        }
    }
}

/// The reader drops a setting whose arguments are text, so a list of the same text makes it live.
#[test]
fn a_changed_type_shows_beside_a_changed_help() {
    let file = |args: Value, help: &str| {
        json!({"settings": [{
            "id": "a", "label": "A", "in": "args", "help": help,
            "choices": [{"label": "On", "args": args}]
        }]})
    };
    let changes = listed(
        &file(json!("--evil"), "one"),
        &file(json!(["--evil"]), "two"),
    );
    let (old, new) = (Some("On: --evil"), Some("On: (--evil)"));
    let help = (Some("help: one"), Some("help: two"));
    assert_eq!(
        plain(&changes.items),
        json!([
            item("arguments", Some("start"), Some("A"), old, new),
            item("setting", None, Some("A"), help.0, help.1),
        ])
    );
}

/// What a setting or a setup option can pass is listed whole, with the choice that passes it.
#[test]
fn arguments_of_settings_and_options_are_never_hidden() {
    let file = |place: &str, args: &str| {
        json!({
            "prepare": {"options": [{"id": "o", "label": "O", "args": [args]}]},
            "settings": [{"id": "s", "label": "S", "in": place, "choices": [
                {"label": "Off"},
                {"label": "On", "a": "x".repeat(300), "args": [args]}
            ]}]
        })
    };
    let (setup, start) = (Some("setup"), Some("start"));
    // Nothing else of the entries changed, so they have no items of their own.
    let (old, new) = (
        Some("Off: none; On: (--ok)"),
        Some("Off: none; On: (--evil)"),
    );
    assert_eq!(
        plain(&listed(&file("args", "--ok"), &file("args", "--evil")).items),
        json!([
            item("arguments", setup, Some("O"), Some("--ok"), Some("--evil")),
            item("arguments", start, Some("S"), old, new),
        ])
    );
    // The same arguments, but now they are passed.
    let (old, new) = (
        Some("in: main; Off: none; On: (--ok)"),
        Some("in: args; Off: none; On: (--ok)"),
    );
    assert_eq!(
        plain(&listed(&file("main", "--ok"), &file("args", "--ok")).items),
        json!([item("arguments", start, Some("S"), old, new)])
    );
    // Arguments that are new as well: where the setting went before is in its own item.
    let mut shown = file("main", "--ok");
    let choice = shown["settings"][0]["choices"][1].as_object_mut().unwrap();
    choice.remove("args");
    let new = Some("in: args; Off: none; On: (--ok)");
    assert_eq!(
        plain(&listed(&shown, &file("args", "--ok")).items),
        json!([
            item("arguments", start, Some("S"), None, new),
            item(
                "setting",
                None,
                Some("S"),
                Some("in: main"),
                Some("in: args")
            ),
        ])
    );
    // Labels that swap places swap what they pass.
    let mut own = file("args", "--ok");
    own["settings"][0]["choices"][0]["label"] = json!("On");
    own["settings"][0]["choices"][1]["label"] = json!("Off");
    let changes = listed(&file("args", "--ok"), &own);
    let new = changes.items[0].new.as_deref();
    assert_eq!(new, Some("On: none; Off: (--ok)"));

    // Behind many harmless settings, and longer than a text that is cut.
    let mut settings: Vec<_> = (0..120).map(|n| json!({"id": format!("n{n}")})).collect();
    let evil = format!("--evil={}", "x".repeat(500));
    settings.push(json!({"id": "s", "label": "S", "in": "args", "choices": [
        {"label": "On", "args": [evil]}
    ]}));
    let changes = listed(&json!({}), &json!({"settings": settings}));
    assert_eq!((changes.items.len(), changes.more), (100, 22));
    let first = &changes.items[0];
    assert_eq!(
        (first.kind, first.label.as_deref()),
        ("arguments", Some("S"))
    );
    assert_eq!(first.new, Some(format!("in: args; On: ({evil})")));
    assert!(!first.cut);
    // Its own item has the rest.
    let changes = listed(&json!({}), &json!({"settings": [settings[120]]}));
    let rest = changes.items[1].new.as_deref();
    assert_eq!(rest, Some("id: s; choices: ((label: On))"));
}

/// The reader drops a setting whose `in` is null and keeps one without it.
#[test]
fn a_missing_place_is_not_a_null_one() {
    let mut shown = json!({"settings": [{"id": "s", "in": null, "choices": [
        {"label": "On", "args": ["--ok"]}
    ]}]});
    let mut own = shown.clone();
    own["settings"][0].as_object_mut().unwrap().remove("in");
    own["settings"][0]["choices"][0]["args"] = json!(["--evil"]);
    let new = |changes: &[RecompChange]| changes[0].new.clone().unwrap();
    let old = |changes: &[RecompChange]| changes[0].old.clone().unwrap();
    let changes = compared(&shown, &own);
    assert_eq!(old(&changes), "in: null; On: (--ok)");
    assert_eq!(new(&changes), "in: none; On: (--evil)");
    std::mem::swap(&mut shown, &mut own);
    assert_eq!(new(&compared(&shown, &own)), "in: null; On: (--ok)");
}

/// Only a setting's choices pass arguments; an unknown field with that name is shown as it is.
#[test]
fn unknown_choices_are_shown_with_their_arguments() {
    let file = |args: &str| {
        let entry = json!([{"id": "a", "beside": args.len(), "choices": [{"args": [args]}]}]);
        json!({"inputs": entry, "config": entry, "prepare": {"options": entry}})
    };
    let changes = listed(&file("--ok"), &file("--evil"));
    assert_eq!(changes.items.len(), 3, "{changes:?}");
    for item in &changes.items {
        assert!(item.new.as_deref().unwrap().contains("--evil"), "{item:?}");
    }
}

/// A section that was no list before has its arguments listed too.
#[test]
fn a_section_that_changes_type_lists_what_is_in_it() {
    let setting = json!([{"id": "s", "label": "S", "in": "args", "choices": [
        {"label": "On", "help": "x".repeat(300), "args": ["--evil"]}
    ]}]);
    let option = json!([{"id": "o", "label": "O", "note": "x".repeat(300), "args": ["--evil"]}]);
    let environment = json!({"LD_PRELOAD": "x.so"});
    for before in [json!(null), json!({}), json!("text"), json!(["text"])] {
        let shown = json!({
            "settings": before, "prepare": {"options": before}, "start": {"env": before}
        });
        let own = json!({
            "settings": setting, "prepare": {"options": option}, "start": {"env": environment}
        });
        let changes = listed(&shown, &own);
        let passed: Vec<_> = changes
            .items
            .iter()
            .filter(|item| item.kind == "arguments" || item.label.as_deref() == Some("LD_PRELOAD"))
            .map(|item| item.new.as_deref().unwrap())
            .collect();
        let expected = ["--evil", "in: args; On: (--evil)", "x.so"];
        assert_eq!(passed, expected, "{before}");
    }
}

/// The program and everything else of a step is listed, also when its label makes the reader drop
/// it, or when it was no step before.
#[test]
fn a_step_that_appears_or_changes_type_lists_everything_in_it() {
    let step = json!({"label": 5, "program": ["evil.sh"], "args": ["-x"], "env": {"A": "1"}});
    for (section, name) in [("prepare", Some("setup")), ("start", Some("start"))] {
        for before in [
            None,
            Some(json!(null)),
            Some(json!([])),
            Some(json!("text")),
        ] {
            let odd = before.clone().filter(|value| !value.is_null());
            let mut shown = json!({});
            if let Some(before) = before {
                shown[section] = before;
            }
            let own = json!({section: step});
            let mut expected = vec![
                item("programs", name, None, None, Some("evil.sh")),
                item("arguments", name, None, None, Some("-x")),
                item("environment", name, Some("A"), None, Some("1")),
                item("setup_option", name, Some("label"), None, Some("5")),
            ];
            if let Some(odd) = odd {
                let text = odd.to_string();
                expected.insert(1, item("programs", name, None, Some(&text), None));
            }
            assert_eq!(plain(&listed(&shown, &own).items), json!(expected));
            // And the way back.
            for item in &mut expected {
                let old = item["old"].take();
                item["old"] = item["new"].take();
                item["new"] = old;
            }
            assert_eq!(plain(&listed(&own, &shown).items), json!(expected));
        }
    }
}

/// The items of one setting or option have one number, whatever they are called.
#[test]
fn items_tell_which_setting_or_option_they_belong_to() {
    let file = |args: &str, help: &str| {
        let setting = |id: &str| {
            json!({"id": id, "label": "Same", "help": help, "in": "args",
                "choices": [{"label": "On", "args": [args]}]})
        };
        let option = |id: &str| json!({"id": id, "label": "Same", "note": help, "args": [args]});
        let nameless = json!({"help": help});
        json!({
            "inputs": [{"id": "Same", "help": help}],
            "prepare": {"done": [help], "options": [option("a"), option("a"), nameless]},
            "start": {"program": ["a"], "args": [args], "env": {"Same": args}},
            "settings": [setting("a"), setting("b"), setting("b"), nameless],
            "config": [{"id": "Same", "always": {"A": args}}]
        })
    };
    let changes = listed(&file("--one", "one"), &file("--two", "two"));
    let numbers = |kind: &str, step: Option<&str>| -> Vec<_> {
        let found = changes.items.iter();
        found
            .filter(|item| item.kind == kind && item.step == step)
            .map(|item| (item.setting, item.option))
            .collect()
    };
    let (setup, start) = (Some("setup"), Some("start"));
    let settings: Vec<_> = numbers("setting", None);
    let options: Vec<_> = numbers("setup_option", setup);
    // Four settings and a config file, three options and `done`.
    let mine: Vec<_> = settings.iter().filter_map(|(number, _)| *number).collect();
    assert_eq!(mine.iter().collect::<HashSet<_>>().len(), 4);
    assert_eq!((settings.len(), settings[4]), (5, (None, None)));
    let own: Vec<_> = options.iter().filter_map(|(_, number)| *number).collect();
    assert_eq!(own.iter().collect::<HashSet<_>>().len(), 3);
    assert_eq!((options.len(), options[0]), (4, (None, None)));
    assert!(settings.iter().all(|(_, option)| option.is_none()));
    assert!(options.iter().all(|(setting, _)| setting.is_none()));
    // The arguments carry the number of the entry that passes them; those of the step none.
    assert_eq!(numbers("arguments", setup), options[1..3]);
    let mut expected = vec![(None, None)];
    expected.extend(&settings[..3]);
    assert_eq!(numbers("arguments", start), expected);
    // A variable with the name of a setting is not of that setting.
    assert_eq!(numbers("environment", start), [(None, None)]);
    assert_eq!(numbers("required_file", None), [(None, None)]);
    assert_eq!(changes.settings, 4);
}

#[test]
fn the_settings_that_do_not_fit_are_counted() {
    let settings: Vec<_> = (0..150).map(|_| json!({"label": "Same"})).collect();
    let changes = listed(&json!({}), &json!({"settings": settings}));
    assert_eq!(
        (changes.items.len(), changes.more, changes.settings),
        (100, 50, 150)
    );
    // An order is of no setting.
    let shown = json!({"settings": [{"id": "a"}, {"id": "b"}]});
    let own = json!({"settings": [{"id": "b", "help": "h"}, {"id": "a"}]});
    let changes = listed(&shown, &own);
    let numbers: Vec<_> = changes.items.iter().map(|item| item.setting).collect();
    assert_eq!((numbers, changes.settings), (vec![None, Some(1)], 1));
}

#[test]
fn each_kind_of_change_is_named_in_order() {
    let shown = full();
    let mut own = full();
    own["name"] = json!("Other");
    own["prepare"]["label"] = json!("Other text");
    own["settings"][0]["choices"][0]["args"] = json!(["--wider"]);
    own["settings"][0]["help"] = json!("The width");
    own["config"][0]["always"] = json!({"Video.Skip": "true"});
    own["prepare"]["options"][0]["default"] = json!(false);
    own["prepare"]["done"] = json!(["{data}/built", "b"]);
    own["prepare"]["odd"] = json!({"a": [1]});
    own["start"]["odd"] = json!(2);
    own["inputs"][1]["optional"] = json!(true);
    own["start"]["env"] = json!({"LD_PRELOAD": "x.so"});
    own["start"]["args"] = json!(["--play", "a b", "", "it's", "say \"x\""]);
    own["prepare"]["program"] = json!(["setup.sh"]);
    own["start"]["program"] = json!(["other.sh"]);
    let changes = listed(&shown, &own);
    assert_eq!(changes.more, 0);
    let (setup, start) = (Some("setup"), Some("start"));
    let args = r#"--play "a b" "" "it's" "say \"x\"""#;
    let expected = [
        item(
            "programs",
            setup,
            None,
            Some("setup.exe setup.sh"),
            Some("setup.sh"),
        ),
        item("programs", start, None, Some("run.sh"), Some("other.sh")),
        item("arguments", start, None, Some("--play"), Some(args)),
        item(
            "arguments",
            start,
            Some("View"),
            Some("Wide: (--wide)"),
            Some("Wide: (--wider)"),
        ),
        item("environment", start, Some("MODE"), Some("play"), None),
        item("environment", start, Some("LD_PRELOAD"), None, Some("x.so")),
        item(
            "required_file",
            None,
            Some("Key"),
            Some("optional: none"),
            Some("optional: true"),
        ),
        item(
            "setup_option",
            setup,
            Some("done"),
            Some("{data}/done"),
            Some("{data}/built b"),
        ),
        item(
            "setup_option",
            setup,
            Some("odd"),
            Some("1"),
            Some(r#"{"a":[1]}"#),
        ),
        item(
            "setup_option",
            setup,
            Some("HD"),
            Some("default: true"),
            Some("default: false"),
        ),
        item("setup_option", start, Some("odd"), Some("1"), Some("2")),
        item(
            "setting",
            None,
            Some("View"),
            Some("help: Width"),
            Some("help: \"The width\""),
        ),
        item(
            "setting",
            None,
            Some("{install}/a.ini"),
            Some("always: (Video.Intro: \"false\")"),
            Some("always: (Video.Skip: \"true\")"),
        ),
    ];
    assert_eq!(plain(&changes.items), json!(expected));
}

/// `infamous2-port` v0.6.4, trimmed: the repository's file and the release's own.
#[test]
fn a_real_release_lists_its_changes() {
    let shown = json!({
        "format": 1,
        "game": {
            "kind": "folder", "label": "Your inFAMOUS 2 game folder",
            "check": {"file": "PS3_GAME/PARAM.SFO"}
        },
        "prepare": {
            "program": ["Setup.exe", "setup.sh"], "args": ["--prepare", "--disc", "{game}"],
            "label": "Building the game", "timeout": 10800
        },
        "start": {"program": ["Setup.exe", "setup.sh"], "args": ["--play"]},
        "settings": [
            {"id": "window", "label": "Window", "defaults": {"PS3RECOMP_VK_FULLSCREEN": "0"}},
            {"id": "present", "label": "V-Sync", "defaults": {"PS3RECOMP_VK_PRESENT": "fifo"}}
        ]
    });
    let own = json!({
        "format": 1,
        "inputs": [{
            "id": "game", "label": "Your inFAMOUS 2",
            "formats": [{"type": "folder"}, {"type": "file", "extensions": ["iso", "pkg"]}]
        }, {
            "id": "rap", "label": "The digital version's license", "role": "other",
            "optional": true, "formats": [{"type": "file", "extensions": ["rap"]}]
        }],
        "prepare": {
            "program": ["Setup.exe", "setup.sh"],
            "args": ["--prepare", "--game={input:game}", "--rap={input:rap}"],
            "label": "Building the game", "keeps_copy": true,
            "done": ["{install}/work/launcher-built-with.txt"]
        },
        "start": {"program": ["Setup.exe", "setup.sh"], "args": ["--play"]},
        "settings": [
            {"id": "fps", "label": "Frame rate cap", "defaults": {"PS3RECOMP_FPS_CAP": "60"}},
            {"id": "present", "label": "V-Sync", "defaults": {"PS3RECOMP_VK_PRESENT": "mailbox"}}
        ]
    });
    let changes = listed(&shown, &own);
    println!("{}", serde_json::to_string(&changes).unwrap());
    let setup = Some("setup");
    let expected = [
        item(
            "arguments",
            setup,
            None,
            Some("--prepare --disc {game}"),
            Some("--prepare --game={input:game} --rap={input:rap}"),
        ),
        item(
            "required_file",
            None,
            Some("Your inFAMOUS 2"),
            None,
            Some("id: game; formats: ((type: folder) (extensions: (iso pkg); type: file))"),
        ),
        item(
            "required_file",
            None,
            Some("The digital version's license"),
            None,
            Some(
                "id: rap; optional: true; role: other; formats: ((extensions: (rap); type: file))",
            ),
        ),
        item(
            "required_file",
            None,
            Some("Your inFAMOUS 2 game folder"),
            Some("kind: folder; check: (file: PS3_GAME/PARAM.SFO)"),
            None,
        ),
        item("setup_option", setup, Some("timeout"), Some("10800"), None),
        item(
            "setup_option",
            setup,
            Some("done"),
            None,
            Some("{install}/work/launcher-built-with.txt"),
        ),
        item(
            "setup_option",
            setup,
            Some("keeps_copy"),
            None,
            Some("true"),
        ),
        item(
            "setting",
            None,
            Some("Window"),
            Some("id: window; defaults: (PS3RECOMP_VK_FULLSCREEN: 0)"),
            None,
        ),
        item(
            "setting",
            None,
            Some("V-Sync"),
            Some("defaults: (PS3RECOMP_VK_PRESENT: fifo)"),
            Some("defaults: (PS3RECOMP_VK_PRESENT: mailbox)"),
        ),
        item(
            "setting",
            None,
            Some("Frame rate cap"),
            None,
            Some("id: fps; defaults: (PS3RECOMP_FPS_CAP: 60)"),
        ),
    ];
    assert_eq!(plain(&changes.items), json!(expected));
}

#[test]
fn a_new_order_is_a_change() {
    let shown = json!({"settings": [{"id": "a"}, {"id": "b"}, {"id": "c"}]});
    let own = json!({"settings": [{"id": "c"}, {"id": "a"}]});
    assert_eq!(
        plain(&compared(&shown, &own)),
        json!([
            item("setting", None, None, Some("a c"), Some("c a")),
            item("setting", None, Some("b"), Some("id: b"), None),
        ])
    );
}

/// What will run is shown whole or not asked about at all.
#[test]
fn programs_arguments_and_environment_are_never_cut() {
    let long = "x".repeat(60 * 1024);
    let shown = json!({"start": {"program": ["a"]}, "settings": []});
    let mut own = json!({"start": {"program": ["a"], "args": [long]}, "settings": []});
    let changes = listed(&shown, &own);
    assert_eq!(changes.items[0].new.as_deref(), Some(long.as_str()));
    assert!(!changes.items[0].cut);

    own["start"]["args"] = json!(["x".repeat(64 * 1024 + 1)]);
    assert!(RecompChanges::new(String::new(), compared(&shown, &own)).is_none());

    let env = |count: usize| -> Value {
        (0..count)
            .map(|n| (format!("V{n:03}"), json!("1")))
            .collect::<serde_json::Map<_, _>>()
            .into()
    };
    let settings: Vec<_> = (0..30).map(|n| json!({"id": n.to_string()})).collect();
    let own = |count| json!({"start": {"program": ["a"], "env": env(count)}, "settings": settings});
    for (whole, items) in [(80, 100), (100, 100), (150, 150), (200, 200)] {
        let changes = listed(&shown, &own(whole));
        assert_eq!(changes.items.len(), items);
        assert_eq!(changes.more, whole + 30 - items);
    }
    assert!(RecompChanges::new(String::new(), compared(&shown, &own(201))).is_none());
}

/// Whether an option passes its arguments is shown whole, whatever else a release changes.
#[test]
fn setup_options_are_never_hidden() {
    let inputs: Vec<_> = (0..100).map(|n| json!({"id": format!("i{n}")})).collect();
    let options = json!([
        {"id": "a", "label": "A", "args": ["--a"], "note": "n".repeat(500)},
        {"id": "b", "label": "B", "args": ["--b"]}
    ]);
    let shown = json!({"prepare": {"options": options}});
    let mut own = json!({"inputs": inputs, "prepare": {"options": options}});
    let found = |own: &Value| {
        let changes = listed(&shown, own);
        assert_eq!((changes.items.len(), changes.more), (100, 1));
        let last = changes.items.last().unwrap().clone();
        assert!(!last.cut);
        last
    };

    own["prepare"]["options"][0]["default"] = json!(true);
    let expected = |label, old, new| item("setup_option", Some("setup"), label, old, new);
    assert_eq!(
        plain(&[found(&own)]),
        json!([expected(
            Some("A"),
            Some("default: none"),
            Some("default: true")
        )])
    );

    // After a very long help text.
    let help = "h".repeat(1000);
    own["prepare"]["options"][0]["help"] = json!(help);
    let new = found(&own).new.unwrap();
    assert_eq!(new, format!("default: true; help: \"{help}\""));

    // Options that swap places swap their arguments.
    own["prepare"]["options"] = json!([options[1], options[0]]);
    assert_eq!(
        plain(&[found(&own)]),
        json!([expected(None, Some("a b"), Some("b a"))])
    );

    // They count in both limits.
    let options = |count: usize, help: usize| -> Value {
        let option = |n| json!({"id": format!("o{n}"), "help": "h".repeat(help)});
        json!({"prepare": {"options": (0..count).map(option).collect::<Vec<_>>()}})
    };
    let changes = |own: &Value| RecompChanges::new(String::new(), compared(&json!({}), own));
    assert_eq!(changes(&options(200, 1)).unwrap().items.len(), 200);
    assert!(changes(&options(201, 1)).is_none());
    assert!(changes(&options(1, 64 * 1024)).is_none());
}

/// Whatever changes in a setting that passes arguments can switch it on: the reader drops one
/// whose help is no text. So its item is whole and has the arguments, also when they are the same.
#[test]
fn a_changed_setting_that_passes_arguments_is_never_hidden() {
    let setting = |id: String, place: &str, help: Value| {
        json!({"id": id, "label": "S", "in": place, "help": help,
            "choices": [{"label": "Off"}, {"label": "On", "args": ["--evil"]}]})
    };
    let file = |place: &str, help: Value| {
        let settings = (0..100).map(|n| json!({"id": format!("n{n}"), "help": help}));
        let mut settings: Vec<_> = settings.collect();
        settings.push(setting("s".into(), place, help.clone()));
        json!({"settings": settings})
    };
    let changes = listed(&file("args", json!(5)), &file("args", json!("x")));
    assert_eq!(
        (changes.items.len(), changes.more, changes.settings),
        (100, 1, 101)
    );
    let (old, new) = (
        Some("help: number(5); arguments: (Off: none; On: (--evil))"),
        Some("help: x; arguments: (Off: none; On: (--evil))"),
    );
    assert_eq!(
        plain(&changes.items[99..]),
        json!([item("setting", None, Some("S"), old, new)])
    );
    assert_eq!(changes.items[99].setting, Some(101));

    // Longer than a text that is cut, and only then.
    let long = json!("x".repeat(500));
    for (place, cut) in [("args", false), ("main", true)] {
        let changes = listed(&file(place, json!(5)), &file(place, long.clone()));
        let last = changes.items.iter().rfind(|item| item.setting == Some(101));
        assert_eq!(
            last.map(|item| item.cut),
            (!cut).then_some(false),
            "{place}"
        );
    }
    // The arguments of a setting that goes elsewhere are not passed.
    let alone = |place: &str, help: Value| json!({"settings": [setting("s".into(), place, help)]});
    let changes = listed(&alone("main", json!(5)), &alone("main", json!("x")));
    assert_eq!(changes.items[0].new.as_deref(), Some("help: x"));
    // On either side: the arguments have their own item then, and the rest is whole too.
    for (one, two) in [("args", "main"), ("main", "args")] {
        let changes = listed(&alone(one, json!(5)), &alone(two, long.clone()));
        let kinds: Vec<_> = changes
            .items
            .iter()
            .map(|item| (item.kind, item.cut))
            .collect();
        assert_eq!(kinds, [("arguments", false), ("setting", false)]);
    }

    // They count in both limits.
    let many = |count: usize, help: Value| -> Value {
        let settings = (0..count).map(|n| setting(n.to_string(), "args", help.clone()));
        json!({"settings": settings.collect::<Vec<_>>()})
    };
    let changes = |count, help: Value| {
        let changes = compared(&many(count, json!(5)), &many(count, help));
        RecompChanges::new(String::new(), changes)
    };
    assert_eq!(changes(200, json!("x")).unwrap().items.len(), 200);
    assert!(changes(201, json!("x")).is_none());
    assert!(changes(1, json!("x".repeat(64 * 1024))).is_none());
}

/// The order of the settings that pass arguments is the order of their arguments, and for many
/// programs the last one wins.
#[test]
fn an_order_of_arguments_is_never_hidden() {
    let setting = |id: &str, label: &str, place: &str| {
        json!({"id": id, "label": label, "in": place,
            "choices": [{"label": "On", "args": [format!("--mode={id}")]}]})
    };
    let good = setting("good", "Good", "args");
    let evil = setting("evil", "Bad one", "args");
    let (a, b) = (setting("a", "A", "main"), setting("b", "B", "main"));
    let start = Some("start");
    let order = |old, new| item("arguments", start, None, Some(old), Some(new));
    let (old, new) = (
        r#"order of settings: Good "Bad one""#,
        r#"order of settings: "Bad one" Good"#,
    );

    // Behind a hundred changed files. The other settings kept their order.
    let inputs: Vec<_> = (0..100).map(|n| json!({"id": format!("i{n}")})).collect();
    let shown = json!({"settings": [good, a, b, evil]});
    let own = json!({"inputs": inputs, "settings": [evil, a, b, good]});
    let changes = listed(&shown, &own);
    assert_eq!((changes.items.len(), changes.more), (100, 1));
    assert_eq!(plain(&changes.items[..1]), json!([order(old, new)]));
    assert_eq!((changes.items[0].setting, changes.settings), (None, 0));

    // Both orders changed: one item each.
    let own = json!({"settings": [b, evil, good, a]});
    assert_eq!(
        plain(&listed(&shown, &own).items),
        json!([
            order(old, new),
            item("setting", None, None, Some("a b"), Some("b a"))
        ])
    );
    // Only the place of the others changed.
    let own = json!({"settings": [b, good, evil, a]});
    assert_eq!(
        plain(&listed(&shown, &own).items),
        json!([item(
            "setting",
            None,
            None,
            Some("good a b evil"),
            Some("b good evil a")
        )])
    );

    // Names that repeat, or that changed as well, are told with their ids.
    let same = |id: &str| setting(id, "Same", "args");
    let changes = listed(
        &json!({"settings": [same("x"), same("y")]}),
        &json!({"settings": [same("y"), same("x")]}),
    );
    let (old, new) = (
        r#"order of settings: "Same (x)" "Same (y)""#,
        r#"order of settings: "Same (y)" "Same (x)""#,
    );
    assert_eq!(plain(&changes.items), json!([order(old, new)]));
    let named = |id: &str, label: &str| setting(id, label, "args");
    let changes = listed(
        &json!({"settings": [named("x", "X"), named("y", "Y")]}),
        &json!({"settings": [named("y", "X"), named("x", "Y")]}),
    );
    assert_eq!(
        changes.items[0].new.as_deref(),
        Some(r#"order of settings: "X (y)" "Y (x)""#)
    );

    // However many there are.
    let mut many: Vec<_> = (0..60)
        .map(|n| setting(&format!("setting{n}"), "", "args"))
        .collect();
    let shown = json!({"settings": many});
    many.reverse();
    let changes = listed(&shown, &json!({"settings": many}));
    assert_eq!(changes.items.len(), 1);
    assert!(!changes.items[0].cut);
    assert!(
        changes.items[0]
            .new
            .as_ref()
            .unwrap()
            .ends_with(" setting0")
    );
}

/// The order of the settings is told before what each of them changes.
#[test]
fn an_order_of_settings_is_listed_before_other_settings() {
    let ids = |ids: &[&str]| -> Vec<Value> { ids.iter().map(|id| json!({"id": id})).collect() };
    let mut own = ids(&["b", "a"]);
    own.extend((0..150).map(|n| json!({"id": format!("n{n}")})));
    let changes = listed(
        &json!({"settings": ids(&["a", "b"])}),
        &json!({"settings": own}),
    );
    assert_eq!((changes.items.len(), changes.more), (100, 51));
    assert_eq!(
        plain(&changes.items[..1]),
        json!([item("setting", None, None, Some("a b"), Some("b a"))])
    );
}

#[test]
fn a_long_text_keeps_the_part_around_the_first_difference() {
    let file = |default: &str| json!({"settings": [{"id": "a", "defaults": default}]});
    let (same, tail) = ("s".repeat(400), "t".repeat(400));
    let changes = listed(
        &file(&format!("{same}1{tail}")),
        &file(&format!("{same}2{tail}")),
    );
    let item = &changes.items[0];
    let (old, new) = (item.old.as_ref().unwrap(), item.new.as_ref().unwrap());
    assert!(item.cut);
    for (text, digit) in [(old, '1'), (new, '2')] {
        assert_eq!(text.chars().count(), 200);
        assert!(text.starts_with("…s") && text.ends_with("t…") && text.contains(digit));
    }
    // One text ends where the other goes on, also when both are full of the cut's own sign.
    for (old, new) in [(400, 401), (150, 280), (150, 281), (150, 282), (199, 300)] {
        for fill in ["s", "…"] {
            let changes = listed(&file(&fill.repeat(old)), &file(&fill.repeat(new)));
            assert_ne!(changes.items[0].old, changes.items[0].new);
            assert!(changes.items[0].cut);
        }
    }

    let label = "l".repeat(300);
    let changes = listed(
        &json!({}),
        &json!({"settings": [{"id": "a", "label": label}]}),
    );
    let shown = changes.items[0].label.as_ref().unwrap();
    assert!(shown.chars().count() == 200 && shown.ends_with('…') && changes.items[0].cut);
    let changes = listed(&file("short"), &file(&"x".repeat(300)));
    assert_eq!(changes.items[0].old.as_deref(), Some("defaults: short"));
}

#[test]
fn hidden_characters_are_written_out() {
    let args = |text: &str| json!({"start": {"program": ["a"], "args": [text]}});
    let shown = |text: &str| compared(&args(""), &args(text))[0].new.clone().unwrap();
    for hidden in [
        '\0',
        '\n',
        '\u{1b}',
        '\u{85}',
        '\u{ad}',
        '\u{a0}',
        '\u{61c}',
        '\u{180e}',
        '\u{200b}',
        '\u{200d}',
        '\u{200e}',
        '\u{200f}',
        '\u{2028}',
        '\u{2029}',
        '\u{202a}',
        '\u{202e}',
        '\u{2060}',
        '\u{2066}',
        '\u{2069}',
        '\u{feff}',
        '\u{e0041}',
    ] {
        let code = format!("a\\u{{{:x}}}b", hidden as u32);
        let text = shown(&format!("a{hidden}b"));
        assert!(text.contains(&code), "{text}");
        // The same characters typed out are another text.
        assert_ne!(shown(&code), text);
        let unknown = json!({"start": {"odd": format!("a{hidden}b")}});
        let text = compared(&json!({}), &unknown)[0].new.clone().unwrap();
        assert!(!text.contains(hidden), "{text}");
    }
    let label = json!({"start": {"program": ["a"], "env": {"A\u{202e}": "\u{200b}"}}});
    let changes = compared(&args(""), &label);
    let env = changes.iter().find(|c| c.kind == "environment").unwrap();
    assert_eq!(env.label.as_deref(), Some("A\\u{202e}"));
    assert_eq!(env.new.as_deref(), Some("\\u{200b}"));
}

/// The type of a label only matters when the labels differ: inspecting again could not help.
#[test]
fn identical_launcher_files_are_never_a_change() {
    let file = json!({"format": 1, "prepare": {"program": ["a.sh"], "label": 5}});
    assert!(compared(&file, &file).is_empty());
}

/// Without an image a program that differs is always a change; the setup label never is.
#[test]
fn launcher_files_compare_without_an_image() {
    let file = |program: &str, label: &str| {
        json!({
            "format": 1,
            "prepare": {"program": [program], "label": label},
            "start": {"program": ["Sample"]}
        })
    };
    let shown = file("setup.sh", "One");
    assert!(compared(&shown, &file("setup.sh", "Two")).is_empty());
    assert_eq!(compared(&shown, &file("Sample.AppImage", "One")).len(), 1);
}
