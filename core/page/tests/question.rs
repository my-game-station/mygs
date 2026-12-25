use mygs_page::i18n::Locale;
use mygs_page::question::{self, Fault, Question, RemoteSwitch, Role, Switches};
use mygs_page::{Reach, VOCABULARY};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/asks-served.json");
const ON: Switches = Switches {
    install: true,
    uninstall: true,
};

fn read(v: Value) -> Question {
    serde_json::from_value(v).unwrap()
}

/// `v` as a source question, or why it was refused.
fn sane(v: Value) -> Result<Question, String> {
    question::sanitize(read(v)).map_err(|e| e.to_string())
}

/// A valid Yes/No question with `value` put at `path`.
fn with(path: &str, value: Value) -> Value {
    let mut v = json!({"id": "q", "title": "Go?", "choices": [
        {"id": "no", "label": "No", "role": "safe", "default": true},
        {"id": "yes", "label": "Yes"}]});
    let (parent, key) = path.rsplit_once('/').unwrap();
    v.pointer_mut(parent).unwrap()[key] = value;
    v
}

fn answer(q: &Question, choice: &str, values: Value) -> Result<Value, Fault> {
    let values = serde_json::from_value(values).unwrap();
    question::check(q, choice, &values).map(|v| json!(v))
}

#[test]
fn a_plain_question_is_accepted_and_settled() {
    let q = sane(with("/body", json!("a".repeat(240)))).unwrap();
    assert_eq!(q.reach, Reach::Anywhere);
    assert_eq!(
        [q.choices[0].role, q.choices[1].role],
        [Role::Safe, Role::Normal]
    );
    assert!(q.choices.iter().all(|c| c.reach == Some(Reach::Anywhere)));
    assert_eq!(VOCABULARY, 3);
}

#[test]
fn a_danger_default_is_refused() {
    assert!(sane(with("/choices/0/role", json!("danger"))).is_err());
    assert!(
        sane(with("/choices/0/default", json!(false))).is_err(),
        "none"
    );
    assert!(
        sane(with("/choices/1/default", json!(true))).is_err(),
        "two"
    );
}

#[test]
fn an_unknown_role_is_danger() {
    let q = read(with("/choices/1/role", json!("reckless")));
    assert_eq!(q.choices[1].role, Role::Danger);
    assert!(sane(with("/choices/0/role", json!("reckless"))).is_err());
}

#[test]
fn the_safe_answer_comes_first_and_the_others_keep_their_order() {
    let choice = |id: &str| json!({"id": id, "label": id, "default": id == "no"});
    let q = read(with(
        "/choices",
        json!(["yes", "later", "no", "more"].map(choice)),
    ));
    assert!(!q.safe_first());
    let q = question::sanitize(q).unwrap();
    let ids: Vec<_> = q.choices.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["no", "yes", "later", "more"]);
    assert!(q.safe_first());
}

#[test]
fn one_and_five_choices_are_refused() {
    for n in [1, 5] {
        let choices: Vec<Value> = (0..n)
            .map(|i| json!({"id": format!("c{i}"), "label": "C", "default": i == 0}))
            .collect();
        assert!(sane(with("/choices", json!(choices))).is_err(), "{n}");
    }
    assert!(sane(with("/choices/1/id", json!("no"))).is_err(), "same id");
}

#[test]
fn text_is_one_line_and_bounded() {
    for (path, bad) in [
        ("/title", json!("")),
        ("/title", json!("a".repeat(121))),
        ("/title", json!("a\nb")),
        ("/body", json!("a".repeat(241))),
        ("/body", json!("a\nb")),
        ("/choices/1/label", json!("a".repeat(65))),
        ("/id", json!("Bad Id")),
        ("/translations", json!({"ar": {"title": "a\nb"}})),
        (
            "/choices/1/translations",
            json!({"ar": {"label": "a".repeat(65)}}),
        ),
    ] {
        assert!(sane(with(path, bad)).is_err(), "{path}");
    }
    let long = json!({"ar": {"title": "a".repeat(120), "help": "a".repeat(240)}});
    assert!(sane(with("/translations", long)).is_ok());
}

#[test]
fn a_choice_that_starts_a_job_needs_remote_install() {
    let mut v = with("/choices/1/starts_job", json!(true));
    let yes = &sane(v.clone()).unwrap().choices[1];
    assert_eq!(yes.reach, Some(Reach::RemoteSwitch));
    assert_eq!(yes.switch, Some(RemoteSwitch::Install));
    for other in ["uninstall", "someday"] {
        v["choices"][1]["switch"] = json!(other);
        assert!(sane(v.clone()).is_err(), "{other}");
    }
}

#[test]
fn a_word_this_build_does_not_know_never_opens_a_choice() {
    let mut q = sane(with("/choices/1/switch", json!("delete_saves"))).unwrap();
    question::for_remote(&mut q, ON);
    assert!(q.choices[1].locked);
    let mut q = sane(with("/choices/1/reach", json!("someday"))).unwrap();
    question::for_remote(&mut q, ON);
    assert!(q.choices[1].locked);
    for (path, bad) in [
        ("/choices/1/switch", json!(["uninstall"])),
        ("/choices/1/reach", json!(["host"])),
        ("/reach", json!(5)),
    ] {
        assert!(serde_json::from_value::<Question>(with(path, bad)).is_err());
    }
}

#[test]
fn the_default_is_never_stricter_than_the_question() {
    assert!(sane(with("/choices/0/reach", json!("host"))).is_err());
}

#[test]
fn a_question_too_big_to_keep_is_refused() {
    let options: Vec<Value> = (0..256)
        .map(|i| json!({"value": format!("{i}{}", "v".repeat(250)), "label": "V"}))
        .collect();
    let item = json!({"id": "c", "label": "C", "kind": "choice", "options": options});
    assert!(sane(with("/items", json!([item]))).is_err());
}

#[test]
fn a_source_cannot_loosen_a_reach() {
    let mut v = with("/reach", json!("host"));
    v["choices"][1]["reach"] = json!("anywhere");
    let q = sane(v).unwrap();
    assert!(q.choices.iter().all(|c| c.reach == Some(Reach::Host)));
    // A choice behind a switch is never open to every device, and must name its switch.
    let q = sane(with("/choices/1/switch", json!("uninstall"))).unwrap();
    assert_eq!(q.choices[1].reach, Some(Reach::RemoteSwitch));
    assert!(sane(with("/choices/1/reach", json!("remote_switch"))).is_err());
    // An item or an option that is the host's own makes the whole question the host's.
    for item in [
        json!({"id": "a", "label": "A", "kind": "text", "format": "command"}),
        json!({"id": "a", "label": "A", "kind": "choice",
               "options": [{"value": "x", "label": "X", "reach": "host"}]}),
    ] {
        assert_eq!(
            sane(with("/items", json!([item]))).unwrap().reach,
            Reach::Host
        );
    }
}

#[test]
fn a_choice_is_locked_when_its_switch_is_off() {
    let mut v = with("/choices/1/switch", json!("uninstall"));
    v["choices"][0]["locked"] = json!(true);
    let q = sane(v).unwrap();
    assert!(q.choices.iter().all(|c| !c.locked), "a source cannot lock");
    let locked = |install, uninstall| {
        let mut q = q.clone();
        question::for_remote(&mut q, Switches { install, uninstall });
        [q.choices[0].locked, q.choices[1].locked]
    };
    assert_eq!(locked(true, false), [false, true]);
    assert_eq!(locked(false, true), [false, false]);
    let mut host = sane(with("/choices/1/reach", json!("host"))).unwrap();
    question::for_remote(&mut host, ON);
    assert!(host.choices[1].locked);
    assert_eq!(
        answer(&host, "yes", json!({})),
        Err(Fault::ChoiceNotOffered)
    );
}

#[test]
fn path_secret_and_list_items_are_refused() {
    let item = |i: Value| sane(with("/items", json!([i])));
    for bad in [
        json!({"id": "p", "label": "P", "kind": "path"}),
        json!({"id": "s", "label": "S", "kind": "secret"}),
        json!({"id": "l", "label": "L", "kind": "list"}),
        json!({"id": "i", "label": "I", "kind": "info", "text": "x"}),
        json!({"id": "b", "label": "B", "kind": "button"}),
        json!({"id": "u", "label": "U", "kind": "hologram"}),
        json!({"id": "n", "label": "N", "kind": "slider", "min": 5, "max": 1}),
        json!({"id": "client_id", "label": "C", "kind": "switch"}),
    ] {
        assert!(item(bad.clone()).is_err(), "{bad}");
    }
    let switch = |id: String| json!({"id": id, "label": "S", "kind": "switch"});
    assert!(item(switch("ok".into())).is_ok());
    let many: Vec<Value> = (0..5).map(|i| switch(format!("i{i}"))).collect();
    assert!(sane(with("/items", json!(many))).is_err());
    let twice = switch("a".into());
    assert!(sane(with("/items", json!([twice, twice]))).is_err());
}

#[test]
fn check_refuses_an_unoffered_choice_and_a_value_out_of_bounds() {
    let q = sane(with(
        "/items",
        json!([{"id": "n", "label": "N", "kind": "slider", "min": 1, "max": 9, "default": 3},
               {"id": "t", "label": "T", "kind": "text"}]),
    ))
    .unwrap();
    assert_eq!(answer(&q, "maybe", json!({})), Err(Fault::ChoiceNotOffered));
    let invalid = |id: &str| Err(Fault::ValueInvalid(id.into()));
    assert_eq!(answer(&q, "yes", json!({"n": 10})), invalid("n"));
    assert_eq!(answer(&q, "yes", json!({"other": 1})), invalid("other"));
    // An untouched item answers with its default; one without a default is left out.
    assert_eq!(answer(&q, "yes", json!({})), Ok(json!({"n": 3})));
    assert_eq!(
        answer(&q, "yes", json!({"n": "4", "t": "x"})),
        Ok(json!({"n": 4, "t": "x"}))
    );
}

#[test]
fn the_served_fixture_reads_back_the_same() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let asks = fixture["asks"].as_array().unwrap();
    assert_eq!(asks.len(), 4);
    for ask in asks {
        let served = read(ask["question"].clone());
        assert_eq!(serde_json::to_value(&served).unwrap(), ask["question"]);
        // The host would serve the same question from this source, locks aside.
        let mut again = question::sanitize(served.clone()).unwrap();
        for (choice, shown) in again.choices.iter_mut().zip(&served.choices) {
            choice.locked = shown.locked;
        }
        assert_eq!(again, served);
    }
}

#[test]
fn a_question_is_served_in_the_viewers_language() {
    let mut v = with("/body", json!("Body"));
    v["translations"] = json!({"ar-EG": {"title": "T", "help": "B"}, "fr": {"title": "F"}});
    v["choices"][1]["translations"] = json!({"ar": {"label": "Y"}});
    let mut q = sane(v).unwrap();
    let mut english = q.clone();
    question::localize(&mut english, Locale::English);
    assert_eq!(
        (english.title.as_str(), english.body.as_deref()),
        ("Go?", Some("Body"))
    );
    question::localize(&mut q, Locale::Arabic);
    assert_eq!((q.title.as_str(), q.body.as_deref()), ("T", Some("B")));
    assert_eq!([&q.choices[0].label, &q.choices[1].label], ["No", "Y"]);
    assert!(q.translations.is_empty() && q.choices[1].translations.is_empty());
}
