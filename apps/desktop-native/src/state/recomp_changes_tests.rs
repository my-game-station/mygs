use super::*;
use crate::state::downloads::{Downloads, EXTENSION_INSTALL, RowAction, Then, job_actions};
use crate::state::ext_store;
use std::time::Duration;

/// The host's whole reply for infamous2-port 0.6.4: 90 changes, 81 of them settings.
pub(crate) fn long_reply() -> Value {
    serde_json::from_str(include_str!("recomp_changes_fixture.json")).unwrap()
}

/// The same with eight of its settings.
pub(crate) fn reply() -> Value {
    let mut reply = long_reply();
    let kept = [
        "Window",
        "Present mode",
        "Aspect ratio",
        "FPS counter",
        "Sharpening",
        "Vibration",
        "Corner",
        "CPU use",
    ];
    let items = reply["changes"]["items"].as_array_mut().unwrap();
    let kept = |i: &Value| i["setting"].is_null() || kept.iter().any(|name| i["label"] == *name);
    items.retain(kept);
    reply["changes"]["settings"] = json!(items.len() - 9);
    reply
}

fn question(reply: &Value) -> Question {
    let changes = Changes::read(&reply["changes"]).unwrap();
    Question::new(Ask::Job("local:j".into()), "Port", &changes, Language::En)
}

fn with(items: Value, settings: u64, more: u64) -> Value {
    json!({"changes": {"file": "a".repeat(64), "settings": settings, "more": more, "items": items}})
}

fn values(card: &Card) -> Vec<(&str, &str)> {
    card.lines
        .iter()
        .filter(|(_, v)| v.is_some())
        .map(|(c, v)| {
            (
                c.as_str(),
                v.as_deref().unwrap().trim_start_matches('\u{200e}'),
            )
        })
        .collect()
}

/// Each row's words, and whether it warns.
fn rows(q: &Question) -> Vec<(&str, bool)> {
    q.rows.iter().map(|r| (r.words.as_str(), r.warns)).collect()
}

#[test]
fn the_real_reply_says_what_changed_in_plain_words() {
    let said = [
        "Setup can run with other options",
        "Asks for 3 more files",
        "No longer asks for 1 file",
        "3 setup details changed",
        "81 settings changed",
        "The order of its settings changed",
    ];
    let q = question(&long_reply());
    let marked = said.map(|words| (words, words == said[0]));
    assert_eq!(rows(&q), marked);
    assert!(q.more.is_none() && q.rows.iter().all(|row| !row.open));
    let cards: Vec<_> = q.rows.iter().map(|row| row.cards.len()).collect();
    assert_eq!(cards, [1, 3, 1, 3, 81, 1]);
    assert_eq!(
        values(&q.rows[0].cards[0]),
        [
            ("Old", "--prepare --disc {game}"),
            (
                "New",
                "--prepare --game={input:game} --rap={input:rap} --disc-key={input:disckey}"
            )
        ]
    );
    let file = &q.rows[1].cards[1];
    assert_eq!(
        values(file)[0],
        ("Name", "The digital version's license (<CONTENT_ID>.rap)")
    );
    assert_eq!(values(file)[1].0, "Added");
    assert_eq!(
        file.lines.last(),
        Some(&("Shortened by the host".into(), None))
    );
    assert_eq!(values(&q.rows[3].cards[0])[1], ("Removed", "10800"));
}

#[test]
fn every_item_of_the_real_reply_stands_behind_its_row_as_the_host_sent_it() {
    for language in [Language::En, Language::Ar] {
        let reply = long_reply();
        let changes = Changes::read(&reply["changes"]).unwrap();
        let q = Question::new(Ask::Job("local:j".into()), "Port", &changes, language);
        let cards: Vec<&Card> = q.rows.iter().flat_map(|row| &row.cards).collect();
        let t = |key: &str| i18n::t(language, key);
        for item in reply["changes"]["items"].as_array().unwrap() {
            let captions = match (item["old"].is_null(), item["new"].is_null()) {
                (true, _) => ["", "recomp.added"],
                (_, true) => ["recomp.removed", ""],
                _ => ["recomp.old", "recomp.new"],
            };
            let captions = ["recomp.name", captions[0], captions[1]];
            let sent = ["label", "old", "new"].map(|field| item[field].as_str());
            let mut lines: Vec<Line> = captions
                .into_iter()
                .zip(sent)
                .filter_map(|(key, text)| Some((t(key), Some(plain(text?)))))
                .collect();
            if item["cut"] == true {
                lines.push((t("recomp.shortened"), None));
            }
            assert!(cards.iter().any(|card| card.lines == lines), "{item}");
        }
    }
}

#[test]
fn what_decides_what_runs_is_marked_and_first_then_the_rest_by_weight() {
    let order = |names: &str| format!("order of settings: {names}");
    let q = question(&with(
        json!([
            {"kind": "setting", "label": "Speed", "old": "1", "new": "2", "setting": 1},
            {"kind": "setting", "label": "Intro", "old": "p", "new": "q", "setting": 2, "cut": true},
            {"kind": "setting", "label": null, "old": "a b", "new": "b a"},
            {"kind": "setting", "label": "game.ini", "old": null, "new": "x"},
            {"kind": "setup_option", "step": "setup", "label": null, "old": "a b", "new": "b a"},
            {"kind": "setup_option", "step": "setup", "label": "timeout", "old": "1", "new": "2"},
            {"kind": "setup_option", "step": "setup", "label": "Fast", "old": null, "new": "id: f", "option": 1},
            {"kind": "setup_option", "step": "start", "label": "cwd", "old": null, "new": "x"},
            {"kind": "required_file", "label": null, "old": "a b", "new": "b a"},
            {"kind": "required_file", "label": "Disc", "old": "a", "new": "b"},
            {"kind": "required_file", "label": "Key", "old": "a", "new": null},
            {"kind": "required_file", "label": "Save", "old": null, "new": "b"},
            {"kind": "arguments", "step": "setup", "label": "Fast", "old": null, "new": "-f", "option": 1},
            {"kind": "arguments", "step": "start", "label": null, "old": order("A B"), "new": order("B A")},
            {"kind": "arguments", "step": "start", "label": "Intro", "old": "x", "new": "y", "setting": 2},
            {"kind": "environment", "step": "setup", "label": "May start another program", "old": "1", "new": null},
            {"kind": "environment", "step": "start", "label": "LD_PRELOAD", "old": null, "new": "x.so"},
            {"kind": "environment", "step": "start", "label": "PATH", "old": "a", "new": "b"},
            {"kind": "programs", "step": "setup", "old": null, "new": "c"},
            {"kind": "programs", "step": "start", "old": "a", "new": "b"}
        ]),
        2,
        0,
    ));
    let marked = [
        "May start another program",
        "Setup may now run a program",
        "Can start with other options",
        "Setup can run with other options",
        "Starts with 2 changed system variables",
        "Setup no longer runs with 1 system variable",
        "1 setup choice changed",
        "The order of the setup choices changed",
        "May change how it runs",
    ];
    let rest = [
        "Asks for 1 more file",
        "No longer asks for 1 file",
        "What it asks for changed for 1 file",
        "1 setup detail changed",
        "2 settings changed",
        "How it writes 1 settings file changed",
        "The order of its settings changed",
        "The order of the files it asks for changed",
    ];
    let marked = marked.iter().map(|words| (*words, true));
    let expected: Vec<_> = marked
        .chain(rest.iter().map(|words| (*words, false)))
        .collect();
    assert_eq!(rows(&q), expected);
    // A name the project chose never stands where the app says what kind of change it is.
    let odd = &q.rows[5].cards[0];
    assert_eq!(values(odd)[0], ("Name", "May start another program"));
    // What a setting passes stands with the options of the start, and with its setting.
    let start: Vec<_> = q.rows[2].cards.iter().map(|c| values(c)[0].1).collect();
    assert_eq!(start, [order("A B").as_str(), "Intro"]);
    let intro = &q.rows[13].cards[1];
    let captions: Vec<_> = intro.lines.iter().map(|(c, _)| c.as_str()).collect();
    let part = ["Old", "New", "Shortened by the host"];
    assert_eq!(captions[0], "Name");
    assert_eq!(captions[1..4], part);
    assert_eq!(
        captions[4..],
        ["Can start with other options", "Old", "New"]
    );
}

#[test]
fn a_program_that_goes_while_another_comes_is_another_program_in_one_row() {
    let gone = json!({"kind": "programs", "step": "start", "old": "a", "new": null});
    let came = json!({"kind": "programs", "step": "start", "old": null, "new": "b"});
    let said = |items: Value| {
        let q = question(&with(items, 0, 0));
        assert_eq!(q.rows.len(), 1);
        (q.rows[0].words.clone(), q.rows[0].warns)
    };
    let another = ("May start another program".to_owned(), true);
    assert_eq!(said(json!([gone, came])), another);
    assert_eq!(said(json!([came, gone])), another);
    assert_eq!(
        said(json!([came])),
        ("May now start a program".into(), true)
    );
    let no_more = ("No longer starts a program".into(), true);
    assert_eq!(said(json!([gone])), no_more);
}

/// Every kind and step the app reads, in every shape. A new kind stops here until someone
/// decides whether it changes what runs.
#[test]
fn nothing_that_decides_what_runs_is_shown_without_the_mark() {
    let mut shown = 0;
    for (name, kind) in NAMES {
        for step in [json!("start"), json!("setup"), Value::Null] {
            for label in [Value::Null, json!("cwd"), json!("done")] {
                for (setting, option) in [(None, None), (Some(1), None), (None, Some(1))] {
                    for (old, new) in [
                        (None, Some("a b")),
                        (Some("a b"), None),
                        (Some("a b"), Some("b a")),
                        (Some("a b"), Some("c")),
                    ] {
                        let item = json!({"kind": name, "step": step, "label": label,
                            "old": old, "new": new, "setting": setting, "option": option});
                        let reply = with(json!([item]), 0, 0);
                        let Some(changes) = Changes::read(&reply["changes"]) else {
                            continue;
                        };
                        let harmless = match kind {
                            Kind::Programs | Kind::Arguments | Kind::Environment => false,
                            Kind::RequiredFile | Kind::Setting => true,
                            // Only a field that is known not to run anything.
                            Kind::SetupOption => {
                                step == "setup" && option.is_none() && label == "done"
                            }
                        };
                        let q = Question::new(Ask::Job("j".into()), "P", &changes, Language::En);
                        assert_eq!(q.rows[0].warns, !harmless, "{item}");
                        shown += 1;
                    }
                }
            }
        }
    }
    assert!(shown > 300, "{shown}");
}

#[test]
fn a_setting_that_can_start_to_pass_options_is_marked_too() {
    let q = question(&with(
        json!([{"kind": "setting", "label": "Intro", "setting": 1, "old": "in: 1; arguments: (On: x)",
            "new": "in: args; arguments: (On: x)"}]),
        1,
        0,
    ));
    let said = [
        ("May change how it runs", true),
        ("1 setting changed", false),
    ];
    assert_eq!(rows(&q), said);
    assert_eq!(q.rows[0].cards, q.rows[1].cards);
}

#[test]
fn a_long_value_is_whole_in_its_pieces() {
    for long in [
        "--word=value ".repeat(300),
        "x".repeat(1000),
        "ش".repeat(251),
        "a b".into(),
    ] {
        let items = json!([{"kind": "arguments", "step": "start", "old": null, "new": long}]);
        let q = question(&with(items, 0, 0));
        let lines = &q.rows[0].cards[0].lines;
        assert_eq!(lines[0].0, "Added");
        assert!(lines[1..].iter().all(|(caption, _)| caption.is_empty()));
        let pieces: Vec<_> = lines.iter().map(|(_, v)| v.as_deref().unwrap()).collect();
        assert!(
            pieces
                .iter()
                .all(|p| p.starts_with('\u{200e}') && p.chars().count() <= 252)
        );
        assert_eq!(pieces.concat().replace('\u{200e}', ""), long);
    }
}

/// The number a row says is the number of items in it, open or not.
#[test]
fn a_row_counts_what_is_in_it() {
    for reply in [reply(), long_reply()] {
        let mut q = question(&reply);
        for open in [false, true] {
            q.rows.iter_mut().for_each(|row| row.open = open);
            for row in &q.rows {
                let number = row
                    .words
                    .split(' ')
                    .find_map(|word| word.parse::<usize>().ok());
                assert!(number.is_none_or(|n| n == row.cards.len()), "{}", row.words);
            }
        }
    }
}

#[test]
fn a_row_whose_items_are_all_gone_says_so() {
    let item = |kind: &str, step: Value, setting: Value, option: Value| {
        json!({"kind": kind, "step": step, "label": "A", "old": "a", "new": null,
            "setting": setting, "option": option})
    };
    let (setup, start, none) = (json!("setup"), json!("start"), Value::Null);
    let one = json!(1);
    for (item, settings, said) in [
        (
            item("arguments", start.clone(), none.clone(), none.clone()),
            0,
            "No longer starts with some options",
        ),
        (
            item("environment", start, none.clone(), none.clone()),
            0,
            "No longer starts with 1 system variable",
        ),
        (
            item("setup_option", setup, none.clone(), one.clone()),
            0,
            "No longer offers 1 setup choice",
        ),
        (
            item("setting", none.clone(), one.clone(), none.clone()),
            1,
            "No longer offers 1 setting",
        ),
        (
            item("setting", none.clone(), one, none.clone()),
            2,
            "2 settings changed",
        ),
        (
            item("setting", none.clone(), none.clone(), none),
            0,
            "No longer writes 1 settings file",
        ),
    ] {
        let mut came = item.clone();
        let gone = question(&with(json!([item]), settings, 0));
        assert_eq!(gone.rows[0].words, said);
        // Not when one of them is new.
        (came["old"], came["new"]) = (Value::Null, json!("b"));
        came["label"] = json!("B");
        let mixed = question(&with(json!([item, came]), settings, 0));
        assert!(
            !mixed.rows[0].words.starts_with("No longer"),
            "{}",
            mixed.rows[0].words
        );
    }
    // In both languages every kind has them, for any count.
    let gone = json!({"kind": "programs", "step": "start", "old": "a", "new": null});
    let gone = super::item(&gone).unwrap();
    for language in [Language::En, Language::Ar] {
        for (key, count) in KINDS
            .iter()
            .flat_map(|k| [1, 2, 3, 11, 100].map(|n| (k, n)))
        {
            // An order never goes, and what is added or changed has a new side.
            if key.starts_with("order.") || ["files.added", "files.changed"].contains(key) {
                continue;
            }
            let said = words(key, &[&gone], true, count, language);
            assert!(!said.starts_with("recomp."), "{said}");
        }
    }
}

#[test]
fn a_change_without_words_of_its_own_is_another_change_with_its_text() {
    let q = question(&with(
        json!([
            {"kind": "setting", "label": null, "old": "a b", "new": "b c"},
            {"kind": "required_file", "label": null, "old": null, "new": "[]"},
        ]),
        0,
        0,
    ));
    assert_eq!(rows(&q), [("2 other changes", false)]);
    let texts: Vec<_> = q.rows[0].cards.iter().map(values).collect();
    assert_eq!(texts[0], [("Old", "a b"), ("New", "b c")]);
    assert_eq!(texts[1], [("Added", "[]")]);
}

#[test]
fn what_the_host_left_out_is_counted() {
    let program = json!({"kind": "programs", "step": "start", "old": "a", "new": "b"});
    // Every setting left out: their row counts them and has nothing to open.
    let q = question(&with(json!([program]), 4, 5));
    assert_eq!(rows(&q)[1], ("4 settings changed", false));
    assert!(q.rows[1].cards.is_empty());
    let more = "5 changes aren't listed";
    assert_eq!(q.more.as_deref(), Some(more));
    assert_eq!(question(&with(json!([program]), 0, 0)).rows.len(), 1);
}

#[test]
fn counts_read_right_in_both_languages() {
    for (count, en, ar) in [
        (1, "1 setting changed", "تغيّر إعداد واحد"),
        (2, "2 settings changed", "تغيّر إعدادان"),
        (3, "3 settings changed", "تغيّرت 3 إعدادات"),
        (81, "81 settings changed", "تغيّر 81 إعدادًا"),
        (100, "100 settings changed", "تغيّر 100 إعداد"),
        (105, "105 settings changed", "تغيّرت 105 إعدادات"),
    ] {
        assert_eq!(counted("settings", count, Language::En), en);
        assert_eq!(counted("settings", count, Language::Ar), ar);
    }
    // Every kind has its words, for any count.
    let item = json!({"kind": "programs", "step": "start", "old": "a", "new": "b"});
    let item = super::item(&item).unwrap();
    for language in [Language::En, Language::Ar] {
        for count in [1, 2, 3, 11, 100] {
            for key in KINDS {
                let said = words(key, &[&item], true, count, language);
                assert!(!said.starts_with("recomp."), "{said}");
            }
            assert!(!counted("more", count, language).starts_with("recomp."));
        }
    }
}

#[test]
fn a_list_that_cannot_be_shown_whole_is_no_question() {
    let good = with(
        json!([{"kind": "programs", "step": "start", "old": "a", "new": "b"}]),
        0,
        0,
    );
    assert!(Changes::read(&good["changes"]).is_some());
    for (path, bad) in [
        ("/changes", Value::Null),
        ("/changes/file", json!("A".repeat(64))),
        ("/changes/file", json!("a")),
        ("/changes/items", json!([])),
        ("/changes/items/0", json!("text")),
        ("/changes/items/0/kind", json!("hook")),
        (
            "/changes/items/0",
            json!({"kind": "programs", "step": "start"}),
        ),
        ("/changes/items/0/step", Value::Null),
        ("/changes/settings", Value::Null),
        ("/changes/more", json!(-1)),
    ] {
        let mut reply = good.clone();
        *reply.pointer_mut(path).unwrap() = bad;
        assert!(Changes::read(&reply["changes"]).is_none(), "{path}");
    }
}

#[test]
fn a_press_right_after_it_came_up_is_early() {
    let mut q = question(&reply());
    let start = Instant::now();
    q.since = Some(start);
    assert!(q.unread(start) && q.unread(start + Duration::from_millis(399)));
    assert!(!q.unread(start + Duration::from_millis(400)));
}

#[test]
fn text_from_outside_reads_left_to_right_and_hides_nothing() {
    let odd = "a\u{202e}b\nc\u{200b}\u{2066}/שלום";
    let shown = plain(odd);
    assert_eq!(shown, "\u{200e}a\\u{202e}b\\u{a}c\\u{200b}\\u{2066}/שלום");
    for hidden in [
        '\u{ad}',
        '\u{a0}',
        '\u{2800}',
        '\u{3164}',
        '\u{fe0f}',
        '\u{e0041}',
    ] {
        let code = format!("\u{200e}a\\u{{{:x}}}b", hidden as u32);
        assert_eq!(plain(&format!("a{hidden}b")), code);
    }
}

fn row(state: &str, reply: &Value) -> Value {
    json!({"id": "j", "kind": EXTENSION_INSTALL, "title": "Port 2", "last_error_code": "recomp-file-changed",
           "phase": {"state": state}, "changes": reply["changes"],
           "payload": {"extension": {"id": "port", "name": "Port", "version": "2"}}})
}

fn listed(d: &mut Downloads, host: &str, row: Value) {
    let hosts = ["local".to_owned(), "peer".to_owned()];
    d.reply(
        Then::Listed(host.into()),
        Ok(json!({"jobs": [row]})),
        &hosts,
    );
}

#[test]
fn only_a_waiting_job_of_this_device_is_asked_about() {
    let mut d = Downloads::default();
    listed(&mut d, "local", row("needs_owner", &reply()));
    let (job, _) = d.changes("local:j").unwrap();
    assert_eq!(job_actions(&job).toggle, Some("review"));
    // The code stays on a finished job, and a waiting one may have no list.
    for state in ["completed", "failed", "cancelled", "running", "queued"] {
        listed(&mut d, "local", row(state, &reply()));
        assert!(d.changes("local:j").is_none(), "{state}");
        assert_ne!(job_actions(&d.jobs()[0]).toggle, Some("review"));
    }
    listed(&mut d, "local", row("needs_owner", &json!({})));
    assert!(d.changes("local:j").is_none());
    assert_eq!(job_actions(&d.jobs()[0]).toggle, None);
    listed(&mut d, "peer", row("needs_owner", &reply()));
    assert!(d.changes("peer:j").is_none(), "another device's");
}

/// What a job was compared with decides its row's words: only `installed` says that the update
/// itself is other than the installed version; anything else is the release that changed.
#[test]
fn a_waiting_row_says_what_was_compared() {
    use crate::state::downloads::{state_text, worded};
    let changed = ["The release changed", "تغيّر الإصدار"];
    let runs = ["May change how it runs", "قد تتغيّر طريقة تشغيله"];
    for (against, words) in [
        (json!("installed"), runs),
        (json!("shown"), changed),
        (json!(null), changed),
        (json!("other"), changed),
        (json!(true), changed),
    ] {
        let mut asks = reply();
        asks["changes"]["against"] = against.clone();
        let mut d = Downloads::default();
        listed(&mut d, "local", row("needs_owner", &asks));
        let (job, changes) = d.changes("local:j").unwrap();
        assert_eq!(changes.installed, words == runs, "{against}");
        for (language, words) in [Language::En, Language::Ar].into_iter().zip(words) {
            let shown = state_text(&worded(job.clone(), language), 0.);
            assert_eq!(shown, format!("Needs you: {words}"));
        }
    }
    assert!(
        !Changes::read(&reply()["changes"]).unwrap().installed,
        "an older host"
    );
}

#[test]
fn a_yes_resumes_the_job_once_with_the_file_shown() {
    let mut d = Downloads::default();
    let first = reply()["changes"]["file"].as_str().unwrap().to_owned();
    listed(&mut d, "local", row("needs_owner", &reply()));
    let sent = d.accept("local:j", &first);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].op, "jobs.resume");
    assert_eq!(sent[0].payload, json!({"id": "j", "accept_file": first}));
    assert!(d.accept("local:j", &first).is_empty(), "one request");
    // Before the next list the row asks nothing it was just told.
    d.reply(Then::Acted, Ok(json!({"ok": true})), &[]);
    assert!(d.changes("local:j").is_none());
    assert!(d.accept("local:j", &first).is_empty());
    let mut again = reply();
    let second = "b".repeat(64);
    again["changes"]["file"] = json!(second);
    listed(&mut d, "local", row("needs_owner", &again));
    assert!(d.accept("local:j", &first).is_empty(), "an old yes");
    let sent = d.accept("local:j", &second);
    assert_eq!(sent[0].payload["accept_file"], json!(second));
    let mut d = Downloads::default();
    listed(&mut d, "local", row("needs_owner", &reply()));
    let sent = d.act("local:j", RowAction::Cancel);
    assert_eq!(sent[0].op, "jobs.cancel");
    assert_eq!(sent[0].payload, json!({"id": "j", "keepData": false}));
}

#[test]
fn a_store_install_asks_again_with_the_same_request_and_the_file_shown() {
    let store = json!({"source": "s", "repository": "h/a/r"});
    let sent_first = json!({"url": "u", "commit": "c", "confirmRunsAsUser": true, "store": store});
    let mut s = ext_store::Store::default();
    s.open = Some("h/a/r".into());
    s.entry = Some(store);
    let sent = s
        .install(json!({"url": "u", "commit": "c", "confirmRunsAsUser": true}))
        .unwrap();
    assert_eq!(sent.payload, sent_first);
    let ext_store::Next::Ask(payload, changes) = s.reply(sent.then, Ok(reply())) else {
        panic!("asks");
    };
    assert!(s.line.is_none());
    let q = Question::new(Ask::Install(payload), "Port", &changes, Language::En);
    let sent = s.send_install(q.accepted().unwrap()).unwrap();
    let mut accepted = sent_first.clone();
    accepted["accept_file"] = reply()["changes"]["file"].clone();
    assert_eq!(sent.payload, accepted);
    assert!(s.send_install(accepted).is_none(), "one request");
    // Another file: the old yes is replaced, never sent along.
    let mut again = reply();
    again["changes"]["file"] = json!("b".repeat(64));
    let ext_store::Next::Ask(payload, changes) = s.reply(sent.then, Ok(again)) else {
        panic!("asks again");
    };
    let q = Question::new(Ask::Install(payload), "Port", &changes, Language::En);
    let next = q.accepted().unwrap();
    assert_eq!(next["accept_file"], json!("b".repeat(64)));
    // No list, or the owner left the details: the line on the item, as any refusal.
    for (open, reply) in [
        (
            Some("h/a/r"),
            json!({"ok": false, "code": "recomp-file-changed"}),
        ),
        (None, reply()),
    ] {
        let sent = s.send_install(next.clone()).unwrap();
        s.open = open.map(Into::into);
        assert_eq!(s.reply(sent.then, Ok(reply)), ext_store::Next::Nothing);
        assert_eq!(s.line.as_ref().unwrap().1, "recomp-file-changed");
    }
}

#[test]
fn a_value_that_is_no_text_makes_the_list_unreadable() {
    for field in ["old", "new", "label"] {
        for odd in [json!(1), json!(["x"]), json!({}), json!(false)] {
            let mut item = json!({"kind": "programs", "step": "start", "old": "a", "new": "b"});
            item[field] = odd;
            let reply = with(json!([item]), 0, 0);
            assert!(Changes::read(&reply["changes"]).is_none(), "{field}");
        }
    }
}
