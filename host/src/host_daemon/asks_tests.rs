use super::*;
use serde_json::json;

const NOW: u64 = 1_000_000;

fn asks() -> (tempfile::TempDir, Asks) {
    let dir = tempfile::tempdir().unwrap();
    let asks = Asks::new(&dir.path().join("asks"));
    (dir, asks)
}

fn question(id: &str) -> Question {
    let q = serde_json::from_value(json!({"id": id, "title": "Go?",
        "items": [{"id": "n", "label": "N", "kind": "slider", "min": 1, "max": 9}],
        "choices": [{"id": "no", "label": "No", "default": true}, {"id": "yes", "label": "Yes"}]}));
    mygs_page::question::sanitize(q.unwrap()).unwrap()
}

fn saves(game: &str) -> Subject {
    Subject::UninstallSaves { game: game.into() }
}

fn extension(moment: Moment) -> Subject {
    Subject::Extension {
        ext: "sample".into(),
        game: "g".into(),
        moment,
        depth: 0,
    }
}

fn new(subject: Subject) -> NewRecord {
    NewRecord {
        subject,
        origin: None,
        approval: false,
        background: false,
        game: None,
        game_title: None,
        question: question("q"),
        expires: None,
    }
}

fn take(asks: &Asks, r: &Record) -> Result<Taken, AskRefusal> {
    asks.take(
        &r.id,
        r.revision,
        "yes",
        &BTreeMap::new(),
        "owner",
        None,
        NOW,
    )
}

fn code<T: std::fmt::Debug>(r: Result<T, AskRefusal>) -> &'static str {
    r.unwrap_err().code()
}

#[test]
fn two_answers_at_once_run_one_effect() {
    let (_dir, asks) = asks();
    for round in 0..20 {
        let r = asks.post(new(saves(&round.to_string())), NOW).unwrap();
        let start = std::sync::Barrier::new(2);
        let answer = || {
            start.wait();
            take(&asks, &r).map_or_else(|e| e.code(), |_| "ok")
        };
        let mut codes = std::thread::scope(|s| {
            let both = [s.spawn(answer), s.spawn(answer)];
            both.map(|t| t.join().unwrap())
        });
        codes.sort();
        assert_eq!(codes, ["ask-answered", "ok"]);
    }
}

#[test]
fn an_interrupted_answer_opens_again() {
    let (_dir, asks) = asks();
    let r = asks.post(new(saves("g")), NOW).unwrap();
    drop(take(&asks, &r).unwrap());
    assert!(asks.list(NOW).unwrap().is_empty());
    let opened = asks.reopen_interrupted(NOW).unwrap();
    assert_eq!(opened.len(), 1);
    assert_eq!(asks.list(NOW).unwrap(), opened);
    assert!(opened[0].revision > r.revision);
    drop(take(&asks, &opened[0]).unwrap());
}

#[test]
fn a_question_whose_subject_is_gone_closes() {
    let (_dir, asks) = asks();
    let gone = asks.post(new(saves("gone")), NOW).unwrap();
    let kept = asks.post(new(saves("kept")), NOW).unwrap();
    let busy = asks.post(new(saves("busy")), NOW).unwrap();
    drop(take(&asks, &busy).unwrap());
    let closed = asks
        .close_where(&|r| r.subject != saves("kept"), NOW)
        .unwrap();
    // The one being answered is its effect's to end.
    assert_eq!(closed.iter().map(|r| &r.id).collect::<Vec<_>>(), [&gone.id]);
    assert_eq!(asks.list(NOW).unwrap(), [kept]);
    assert_eq!(code(take(&asks, &gone)), "ask-answered");
}

#[test]
fn an_answer_to_an_older_revision_is_refused() {
    let (_dir, asks) = asks();
    let r = asks.post(new(saves("g")), NOW).unwrap();
    drop(take(&asks, &r).unwrap());
    asks.finish(&r.id, Finish::Again, NOW).unwrap();
    assert_eq!(code(take(&asks, &r)), "ask-changed");
}

#[test]
fn a_wrong_answer_leaves_the_question_open() {
    let (_dir, asks) = asks();
    let r = asks.post(new(saves("g")), NOW).unwrap();
    let answer = |id: &str, choice: &str, n: i64| {
        let values = BTreeMap::from([("n".to_owned(), json!(n))]);
        asks.take(id, 1, choice, &values, "owner", None, NOW)
    };
    assert_eq!(code(answer("other", "yes", 1)), "ask-unknown");
    assert_eq!(code(answer(&r.id, "maybe", 1)), "choice-not-offered");
    assert_eq!(code(answer(&r.id, "yes", 10)), "value-invalid");
    assert_eq!(asks.list(NOW).unwrap(), std::slice::from_ref(&r));
    assert_eq!(answer(&r.id, "yes", 4).unwrap().values["n"], 4);
}

#[test]
fn a_device_cannot_take_a_choice_behind_a_switch_that_is_off() {
    let (_dir, asks) = asks();
    let mut n = new(saves("g"));
    n.question = serde_json::from_value(json!({"id": "q", "title": "Go?", "choices": [
        {"id": "no", "label": "No", "default": true},
        {"id": "yes", "label": "Yes", "switch": "uninstall"}]}))
    .unwrap();
    n.question = mygs_page::question::sanitize(n.question).unwrap();
    let r = asks.post(n, NOW).unwrap();
    let from_phone = |uninstall| {
        let viewer = Some(Switches {
            install: true,
            uninstall,
        });
        asks.take(&r.id, 1, "yes", &BTreeMap::new(), "phone", viewer, NOW)
    };
    assert_eq!(code(from_phone(false)), "remote-uninstall-off");
    assert_eq!(asks.list(NOW).unwrap().len(), 1);
    drop(from_phone(true).unwrap());
}

#[test]
fn the_asker_cannot_approve_itself() {
    let (_dir, asks) = asks();
    let mut n = new(Subject::Usb { key: "k".into() });
    (n.origin, n.approval) = (Some("phone".into()), true);
    let r = asks.post(n, NOW).unwrap();
    let on = Switches {
        install: true,
        uninstall: true,
    };
    let by = |device| asks.take(&r.id, 1, "yes", &BTreeMap::new(), device, Some(on), NOW);
    assert_eq!(code(by("phone")), "own-request");
    assert_eq!(asks.list(NOW).unwrap(), std::slice::from_ref(&r));
    drop(by("tv").unwrap());
}

#[test]
fn again_keeps_the_question_open_with_a_new_revision() {
    let (_dir, asks) = asks();
    let r = asks.post(new(saves("g")), NOW).unwrap();
    drop(take(&asks, &r).unwrap());
    let again = asks.finish(&r.id, Finish::Again, NOW).unwrap().unwrap();
    assert!(again.revision > r.revision);
    assert_eq!(asks.list(NOW).unwrap(), [again]);
}

#[test]
fn done_closes_and_only_an_answer_can_finish() {
    let (_dir, asks) = asks();
    let r = asks.post(new(saves("g")), NOW).unwrap();
    assert!(asks.finish(&r.id, Finish::Done, NOW).unwrap().is_none());
    assert_eq!(asks.list(NOW).unwrap(), std::slice::from_ref(&r));
    drop(take(&asks, &r).unwrap());
    let done = asks.finish(&r.id, Finish::Done, NOW).unwrap().unwrap();
    assert_eq!(
        done.state,
        State::Closed {
            by: Some("owner".into()),
            choice: Some("yes".into()),
            at: NOW
        }
    );
    assert!(asks.list(NOW).unwrap().is_empty());
}

#[test]
fn next_replaces_the_question_under_the_same_id() {
    let (_dir, asks) = asks();
    let mut first = new(extension(Moment::AfterInstall));
    first.expires = Some(NOW + 100);
    let r = asks.post(first, NOW).unwrap();
    drop(take(&asks, &r).unwrap());
    let next = Finish::Next(Box::new(question("sure")));
    let next = asks.finish(&r.id, next, NOW + 50).unwrap().unwrap();
    assert_eq!((&next.id, next.question.id.as_str()), (&r.id, "sure"));
    assert_eq!(next.expires, Some(NOW + 150));
    assert!(matches!(next.subject, Subject::Extension { depth: 1, .. }));
    assert_eq!(asks.list(NOW).unwrap(), [next]);
}

#[test]
fn an_expired_question_closes_without_a_choice() {
    let (_dir, asks) = asks();
    let mut late = new(extension(Moment::AfterInstall));
    late.expires = Some(NOW);
    let late = asks.post(late, NOW - 1).unwrap();
    let kept = asks.post(new(saves("g")), NOW - 1).unwrap();
    assert_eq!(code(take(&asks, &late)), "ask-answered", "before the sweep");
    assert_eq!(
        asks.list(NOW).unwrap(),
        std::slice::from_ref(&kept),
        "before the sweep"
    );
    let mut again = new(extension(Moment::AfterInstall));
    again.expires = Some(NOW + 100);
    let again = asks.post(again, NOW).unwrap();
    assert_ne!(again.id, late.id, "an over question never blocks a new one");
    let closed = asks.expire(NOW).unwrap();
    assert_eq!(closed.len(), 1);
    assert!(matches!(
        &closed[0].state,
        State::Closed {
            by: None,
            choice: None,
            ..
        }
    ));
    assert_eq!(asks.list(NOW).unwrap(), [again, kept]);
    assert!(asks.get(&late.id).unwrap().is_some());
}

#[test]
fn the_same_subject_asks_once() {
    let (_dir, asks) = asks();
    let background = |id: &str| {
        let mut n = new(extension(Moment::AfterInstall));
        (n.background, n.question) = (true, question(id));
        asks.post(n, NOW).unwrap()
    };
    let first = background("q");
    assert_eq!(background("q"), first);
    // An extension has one open question about a game, whatever its id.
    assert_eq!(background("other"), first);
    let mut usb = new(Subject::Usb { key: "k".into() });
    let one = asks
        .post(new(Subject::Usb { key: "k".into() }), NOW)
        .unwrap();
    usb.question = question("other");
    assert_ne!(asks.post(usb, NOW).unwrap().id, one.id);
    drop(take(&asks, &first).unwrap());
    assert_eq!(background("q").id, first.id, "being answered");
    asks.finish(&first.id, Finish::Done, NOW).unwrap();
    assert_ne!(
        background("q").id,
        first.id,
        "a closed one may be asked again"
    );
}

#[test]
fn a_waiting_question_moves_to_whoever_needs_it_now() {
    let (_dir, asks) = asks();
    let mut waiting = new(extension(Moment::AfterInstall));
    waiting.background = true;
    let first = asks.post(waiting, NOW).unwrap();
    let play = || {
        let mut n = new(extension(Moment::BeforeLaunch));
        n.origin = Some("tv".into());
        asks.post(n, NOW).unwrap()
    };
    let moved = play();
    assert_eq!(
        (&moved.id, moved.origin.as_deref()),
        (&first.id, Some("tv"))
    );
    assert_eq!(moved.subject, extension(Moment::BeforeLaunch));
    assert!(!moved.background && moved.revision > first.revision);
    // Asked again unchanged, a device that has it open can still answer.
    assert_eq!(play().revision, moved.revision);
    // An approval keeps its asker: a second one could otherwise let the first approve itself.
    let usb = |origin: &str| {
        let mut n = new(Subject::Usb { key: "k".into() });
        (n.origin, n.approval) = (Some(origin.into()), true);
        asks.post(n, NOW).unwrap()
    };
    let asked = usb("phone");
    assert_eq!(usb("tv"), asked);
}

#[test]
fn a_saves_question_that_comes_back_during_its_answer_is_kept() {
    let (_dir, asks) = asks();
    let first = asks.post(new(saves("g")), NOW).unwrap();
    drop(take(&asks, &first).unwrap());
    let back = asks.post(new(saves("g")), NOW).unwrap();
    asks.finish(&first.id, Finish::Done, NOW).unwrap();
    assert_eq!(asks.list(NOW).unwrap(), [back]);
}

#[test]
fn extension_questions_leave_room_for_saves() {
    let (_dir, asks) = asks();
    let mut big = question("q");
    big.body = Some("x".repeat(FILE_MAX / 2));
    let ask = |subject| {
        let mut n = new(subject);
        n.question = big.clone();
        asks.post(n, NOW)
    };
    ask(extension(Moment::AfterInstall)).unwrap();
    assert_eq!(code(ask(Subject::Usb { key: "k".into() })), "ask-limit");
    asks.post(new(saves("g")), NOW).unwrap();
}

#[test]
fn one_kind_never_fills_anothers_limit_and_saves_have_none() {
    let (_dir, asks) = asks();
    let usb = |n: usize, origin: &str| {
        let mut new = new(Subject::Usb {
            key: format!("{origin}{n}"),
        });
        new.origin = Some(origin.into());
        asks.post(new, NOW)
    };
    for n in 0..OPEN_MAX {
        usb(n, "phone").unwrap();
    }
    assert_eq!(code(usb(OPEN_MAX, "phone")), "ask-limit");
    usb(0, "tv").unwrap();
    asks.post(new(extension(Moment::AfterInstall)), NOW)
        .unwrap();
    for n in 0..=OPEN_MAX {
        asks.post(new(saves(&n.to_string())), NOW).unwrap();
    }
}

#[test]
fn closed_questions_are_forgotten_after_a_day_and_past_fifty() {
    let (_dir, asks) = asks();
    let open = asks.post(new(saves("open")), NOW).unwrap();
    let old = asks.post(new(saves("old")), NOW).unwrap();
    let closed: Vec<Record> = (0..=CLOSED_MAX as u64)
        .map(|n| {
            let r = asks.post(new(saves(&n.to_string())), NOW).unwrap();
            let this = r.subject.clone();
            asks.close_where(&|r| r.subject == this, NOW + n).unwrap();
            r
        })
        .collect();
    let state = |r: &Record| code(take(&asks, r));
    assert_eq!(state(&closed[0]), "ask-unknown");
    assert_eq!(state(&closed[1]), "ask-answered");
    // An old question that closes last is the newest closed one.
    drop(take(&asks, &old).unwrap());
    asks.finish(&old.id, Finish::Done, NOW + 100).unwrap();
    assert_eq!(state(&old), "ask-answered");
    assert_eq!(state(&closed[1]), "ask-unknown");
    let late = NOW + 100 + CLOSED_FOR + 1;
    asks.close_where(&|_| false, late).unwrap();
    asks.post(new(saves("late")), late).unwrap();
    assert_eq!(state(&old), "ask-unknown");
    assert!(
        asks.list(late).unwrap().contains(&open),
        "an open one stays"
    );
}

#[test]
fn a_newer_journal_version_is_refused_and_kept() {
    let (dir, asks) = asks();
    asks.post(new(saves("g")), NOW).unwrap();
    let path = dir.path().join("asks/asks.json");
    let newer = r#"{"version":2,"asks":"another shape"}"#;
    std::fs::write(&path, newer).unwrap();
    assert!(asks.list(NOW).is_err());
    assert_eq!(code(asks.post(new(saves("h")), NOW)), "storage");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
}

#[test]
fn a_linked_journal_is_refused() {
    let (dir, asks) = asks();
    asks.post(new(saves("g")), NOW).unwrap();
    let path = dir.path().join("asks/asks.json");
    let real = dir.path().join("elsewhere.json");
    std::fs::rename(&path, &real).unwrap();
    std::os::unix::fs::symlink(&real, &path).unwrap();
    assert!(asks.list(NOW).is_err());
}

#[test]
fn records_survive_a_reopen() {
    let (dir, asks) = asks();
    let runtime = Subject::RuntimeMissing {
        game: "g".into(),
        tag: "GE-Proton9-1".into(),
        kind: Some("ge".into()),
    };
    let a = asks.post(new(runtime), NOW).unwrap();
    let b = asks
        .post(new(extension(Moment::BeforeLaunch)), NOW)
        .unwrap();
    let again = Asks::new(&dir.path().join("asks"));
    assert_eq!(again.list(NOW).unwrap(), [b, a], "newest first");
}

/// Every kind of question the host makes. A new `Subject` does not compile until it has an arm
/// below; it belongs in the loop's list as well.
#[test]
fn every_question_starts_with_its_one_harmless_default() {
    use crate::host_daemon::{extension_asks, runtime_ask, uninstall_saves, usb_forward};
    let runtime = Subject::RuntimeMissing {
        game: "g".into(),
        tag: "t".into(),
        kind: None,
    };
    let usb = Subject::Usb { key: "k".into() };
    for subject in [saves("g"), runtime, usb, extension(Moment::AfterInstall)] {
        let samples = match subject {
            Subject::UninstallSaves { .. } => uninstall_saves::samples(),
            Subject::RuntimeMissing { .. } => runtime_ask::samples(),
            Subject::Usb { .. } => usb_forward::samples(),
            Subject::Extension { .. } => extension_asks::samples(),
        };
        assert!(!samples.is_empty());
        for q in samples {
            assert!(q.safe_first(), "{q:?}");
        }
    }
}

#[test]
fn a_question_with_another_order_is_not_posted() {
    let (_dir, asks) = asks();
    let mut n = new(saves("g"));
    n.question.choices.reverse();
    assert_eq!(code(asks.post(n, NOW)), mygs_store_contract::codes::STORAGE);
    assert!(asks.list(NOW).unwrap().is_empty());
}

#[test]
fn a_question_an_older_host_kept_is_shown_in_todays_order() {
    let (_dir, asks) = asks();
    asks.post(new(saves("g")), NOW).unwrap();
    let mut file: serde_json::Value =
        serde_json::from_slice(&std::fs::read(asks.path()).unwrap()).unwrap();
    let choices = file["asks"][0]["question"]["choices"].as_array_mut();
    choices.unwrap().reverse();
    std::fs::write(asks.path(), file.to_string()).unwrap();
    assert!(asks.list(NOW).unwrap()[0].question.safe_first());
}
