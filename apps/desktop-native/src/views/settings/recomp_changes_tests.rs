use super::*;
use crate::accessibility::tests::{collect_view, labels};
use crate::components::change_card::PART;
use crate::state::downloads::{EXTENSION_INSTALL, Then as JobsThen};
use crate::state::ext_store::{Busy, Then as StoreThen};
use crate::state::recomp_changes::tests::{long_reply, reply};
use crate::test_support::Stage;
use crate::views::{downloads, store};
use iced::Size;

const REVIEW: &str = "job:local:j:review";
const REPOSITORY: &str = "github.com/o/port";

fn app() -> App {
    let mut app = App::default();
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"language": "en"}, "profiles": [], "localAvailable": true,
    }))));
    app.input.mode = InputMode::Controller;
    app
}

fn pad(app: &mut App, action: &'static str) {
    let _ = app.update(Message::Pad(action, "xbox"));
}

fn focused(app: &App) -> &str {
    app.focus.focused.as_deref().unwrap_or_default()
}

fn says(app: &App, words: &str) -> bool {
    labels(app).iter().any(|w| w == words)
}

fn answered(app: &mut App, reply: Value) {
    let epoch = app.settings_page.dialog_epoch;
    let msg = Msg::Dialog(epoch, "extensions.install", Ok(reply));
    let _ = app.update(Message::Settings(msg));
}

fn hash(reply: &Value) -> &Value {
    &reply["changes"]["file"]
}

fn other_file() -> Value {
    let mut other = reply();
    other["changes"]["file"] = json!("b".repeat(64));
    other
}

/// A pasted address inspected, confirmed and sent.
fn installing() -> App {
    let mut app = app();
    let _ = app.update(Message::Open(Section::Settings));
    let _ = choose(&mut app, "Extensions");
    dialogs::open(&mut app, versions::ADD, CANCEL);
    let summary = json!({"url": "https://github.com/o/port", "agreed": "c", "name": "Port"});
    versions::inspected(&mut app, &json!({"summary": summary}));
    app.settings_page.allow_code = true;
    app.input.mode = InputMode::Controller;
    app.focus.focus(OK);
    pad(&mut app, "confirm");
    assert!(app.settings_page.dialog_busy);
    app
}

fn asked(reply: Value) -> App {
    let mut app = installing();
    answered(&mut app, reply);
    read(&mut app);
    app
}

/// The owner had the time to read the question.
fn read(app: &mut App) {
    if let Some(question) = &mut app.settings_page.recomp {
        question.since = None;
    }
}

#[test]
fn a_late_difference_takes_no_newer_dialogs_place() {
    let mut app = installing();
    let epoch = app.settings_page.dialog_epoch;
    pad(&mut app, "back");
    dialogs::open(&mut app, versions::ADD, dialogs::FIRST);
    let late = Msg::Dialog(epoch, "extensions.install", Ok(reply()));
    let _ = app.update(Message::Settings(late));
    assert!(app.settings_page.recomp.is_none());
    assert_eq!(focused(&app), dialogs::FIRST);
    assert_eq!(app.banners.items.len(), 1, "it is told instead");
}

/// Review pressed, and the question read.
fn reviewed(app: &mut App) {
    app.focus.focus(REVIEW);
    pad(app, "confirm");
    read(app);
}

fn jobs(app: &mut App, state: &str, reply: &Value) {
    let job = json!({"id": "j", "kind": EXTENSION_INSTALL, "title": "Port 2", "updated": 1,
        "order": 1, "phase": {"state": state, "fix": "raw"}, "status": "", "progress": {},
        "last_error_code": "recomp-file-changed", "changes": reply["changes"],
        "payload": {"extension": {"id": "port", "name": "Port", "version": "2"}}});
    let list = json!({"jobs": [job], "summary": {}});
    let then = JobsThen::Listed("local".into());
    let _ = app.update(Message::Downloads(downloads::Msg::Reply(then, Ok(list))));
}

/// Downloads with a waiting job, its button focused.
pub(crate) fn waiting(reply: &Value) -> App {
    let mut app = app();
    let _ = app.update(Message::Open(Section::Downloads));
    jobs(&mut app, "needs_owner", reply);
    app.focus.focus(REVIEW);
    app
}

#[test]
fn an_install_asks_on_no_and_a_yes_sends_the_file_shown_once() {
    let mut app = asked(reply());
    assert!(says(&app, "Install the changed release?"));
    assert!(says(&app, "\u{200e}Port") && says(&app, "8 settings changed"));
    assert!(says(&app, "Cancel") && says(&app, "Install"));
    // The warning sign is heard too, and only where it stands.
    assert!(says(&app, "Warning: Setup can run with other options"));
    assert_eq!(focused(&app), CANCEL);
    pad(&mut app, "right");
    pad(&mut app, "confirm");
    let sent = |app: &App| app.settings_page.installing.clone().unwrap().1;
    let first = json!({"hostId": "local", "confirmRunsAsUser": true, "agreed": "c",
        "url": "https://github.com/o/port", "accept_file": hash(&reply())});
    assert_eq!(sent(&app), first);
    assert!(app.settings_page.dialog_busy && says(&app, "Working…"));
    // The second press finds the request running.
    app.settings_page.installing = None;
    pad(&mut app, "confirm");
    assert!(app.settings_page.installing.is_none());
    app.settings_page.installing = Some(("Port".into(), first));
    // No would stop nothing now.
    pad(&mut app, "left");
    pad(&mut app, "confirm");
    assert!(app.settings_page.dialog_busy && app.settings_page.recomp.is_some());

    // The next answer differs again: a new question, on No, with the new file only.
    answered(&mut app, other_file());
    assert_eq!(focused(&app), CANCEL);
    assert!(!app.settings_page.dialog_busy);
    read(&mut app);
    pad(&mut app, "right");
    pad(&mut app, "confirm");
    assert_eq!(&sent(&app)["accept_file"], hash(&other_file()));
    answered(&mut app, json!({"ok": true}));
    assert!(app.route.modal.is_empty() && app.settings_page.recomp.is_none());
}

#[test]
fn no_and_b_send_nothing_for_an_install() {
    for action in ["confirm", "back"] {
        let mut app = asked(reply());
        pad(&mut app, action);
        assert!(app.route.modal.is_empty() && app.settings_page.recomp.is_none());
        assert!(!app.settings_page.dialog_busy && app.settings_page.installing.is_none());
    }
}

/// The X and a click outside do what B does, and an answer that runs keeps them off.
#[test]
fn the_x_and_a_click_outside_only_close() {
    use crate::test_support::click;
    let size = crate::window::SIZE;
    let outside = iced::Point::new(40., 400.);
    for reply in [reply(), long_reply()] {
        for mut app in [asked(reply.clone()), {
            let mut app = waiting(&reply);
            reviewed(&mut app);
            app
        }] {
            app.window_size = size;
            let window = |app: &App| {
                let question = question(app).unwrap().clone();
                let sent = click(view(app, &question, true), size, outside);
                sent.len()
            };
            assert_eq!(window(&app), 1);
            app.focus.focus(ui::dialog::CLOSE);
            app.settings_page.dialog_busy = true;
            assert_eq!(window(&app), 0);
            pad(&mut app, "confirm");
            assert!(app.settings_page.recomp.is_some(), "an answer runs");
            app.settings_page.dialog_busy = false;
            let mut other = asked(reply.clone());
            for app in [&mut app, &mut other] {
                let _ = app.update(Message::Settings(Msg::Press(DISMISS.into())));
                assert!(app.route.modal.is_empty() && app.settings_page.recomp.is_none());
                assert!(app.settings_page.installing.is_none() && app.downloads.acting == 0);
            }
        }
    }
    let mut app = waiting(&reply());
    reviewed(&mut app);
    app.focus.focus(ui::dialog::CLOSE);
    pad(&mut app, "confirm");
    assert!(app.route.modal.is_empty() && app.downloads.acting == 0);
    assert_eq!(focused(&app), REVIEW);
}

#[test]
fn a_refusal_without_the_list_keeps_its_words() {
    let bare = json!({"ok": false, "code": "recomp-file-changed", "error": "recomp-file-changed"});
    let words = "The release changed. Install it again";
    let app = asked(bare.clone());
    assert!(says(&app, words) && app.settings_page.recomp.is_none());
    // Also after a yes: the question is over.
    let mut app = asked(reply());
    pad(&mut app, "right");
    pad(&mut app, "confirm");
    answered(&mut app, bare);
    assert!(says(&app, words) && app.settings_page.recomp.is_none());
}

#[test]
fn a_store_install_asks_over_its_details() {
    let refused = |app: &mut App, reply: Value| {
        let then = StoreThen::Installed(REPOSITORY.into());
        let _ = app.update(Message::Store(store::Msg::Reply(then, Ok(reply))));
    };
    let start = || {
        let mut app = app();
        let _ = app.update(Message::Open(Section::Settings));
        let _ = choose(&mut app, "Extensions");
        let _ = store::open(&mut app);
        let item = json!({"repository": REPOSITORY, "id": "port", "name": "Port",
            "type": "recomp", "source": "s", "sources": [], "installed": false});
        let list = Ok(json!({"ok": true, "items": [item]}));
        let _ = app.update(Message::Store(store::Msg::Reply(StoreThen::Listed, list)));
        app.store.state.open = Some(REPOSITORY.into());
        app.store.state.entry = Some(json!({"source": "s", "repository": REPOSITORY}));
        let _ = store::install(&mut app, json!({"url": "u", "commit": "c"}));
        app.input.mode = InputMode::Controller;
        app
    };
    let mut app = start();
    refused(&mut app, reply());
    assert_eq!(focused(&app), CANCEL);
    assert!(app.store.state.busy.is_empty());
    pad(&mut app, "back");
    assert_eq!(focused(&app), store::INSTALL);
    assert!(app.store.state.busy.is_empty(), "nothing sent");

    let mut app = start();
    refused(&mut app, reply());
    read(&mut app);
    pad(&mut app, "right");
    pad(&mut app, "confirm");
    assert!(app.route.modal.is_empty());
    assert_eq!(app.store.state.busy[REPOSITORY], Busy::Installing);
    // The second press lands on Install, which waits.
    pad(&mut app, "confirm");
    assert_eq!(app.store.state.busy[REPOSITORY], Busy::Installing);
    refused(&mut app, other_file());
    let question = app.settings_page.recomp.as_ref().unwrap();
    assert_eq!(json!(question.file), *hash(&other_file()));

    // Another dialog has the pad: the refusal waits on the item.
    let mut app = start();
    pad(&mut app, "app-menu");
    refused(&mut app, reply());
    assert_eq!(app.route.modal, "shortcuts");
    assert!(app.settings_page.recomp.is_none());
    assert!(app.store.state.line.is_some());
}

#[test]
fn a_waiting_job_opens_the_same_question_and_only_an_answer_decides() {
    let mut app = waiting(&reply());
    reviewed(&mut app);
    assert!(says(&app, "Install the changed release?"));
    assert!(says(&app, "\u{200e}Port"));
    assert!(says(&app, "Cancel download") && says(&app, "Install"));
    assert_eq!(focused(&app), CANCEL);
    // B, and a click beside the card, leave it waiting.
    pad(&mut app, "back");
    assert!(app.route.modal.is_empty() && app.downloads.acting == 0);
    assert_eq!(focused(&app), REVIEW);
    reviewed(&mut app);
    let _ = app.update(Message::Settings(Msg::Press(DISMISS.into())));
    assert!(app.route.modal.is_empty() && app.downloads.acting == 0);
    // Yes, twice.
    reviewed(&mut app);
    pad(&mut app, "right");
    pad(&mut app, "confirm");
    assert!(app.route.modal.is_empty() && app.downloads.acting == 1);
    pad(&mut app, "confirm");
    assert!(app.route.modal.is_empty() && app.downloads.acting == 1);
    // The download runs. A press meant for the question does not reach Cancel.
    let _ = app.update(Message::Downloads(downloads::Msg::Reply(
        JobsThen::Acted,
        Ok(json!({"ok": true})),
    )));
    jobs(&mut app, "running", &reply());
    assert!(!focused(&app).ends_with(":cancel"));

    let mut app = waiting(&reply());
    reviewed(&mut app);
    pad(&mut app, "confirm");
    assert!(
        app.route.modal.is_empty() && app.downloads.acting == 1,
        "Cancel download"
    );
}

#[test]
fn a_question_answered_elsewhere_closes_and_a_finished_job_has_none() {
    for (state, now) in [
        ("running", reply()),
        ("completed", reply()),
        ("needs_owner", other_file()),
        ("needs_owner", json!({})),
    ] {
        let mut app = waiting(&reply());
        reviewed(&mut app);
        jobs(&mut app, "needs_owner", &reply());
        assert_eq!(
            app.route.modal,
            dialogs::MODAL,
            "the same list changes nothing"
        );
        jobs(&mut app, state, &now);
        assert!(app.route.modal.is_empty(), "{state}");
        assert_eq!(app.downloads.acting, 0);
    }
    let app = waiting(&reply());
    assert!(says(&app, "Review"));
    let mut app = app;
    jobs(&mut app, "completed", &reply());
    assert!(!says(&app, "Review"));
}

#[test]
fn a_double_press_on_review_cancels_nothing() {
    use std::time::{Duration, Instant};
    let mut app = waiting(&reply());
    let start = Instant::now();
    let press = |app: &mut App, after| {
        let at = start + Duration::from_millis(after);
        let _ = app.update_at(Message::Pad("confirm", "xbox"), Some(at));
    };
    press(&mut app, 0);
    press(&mut app, 1);
    press(&mut app, 300);
    assert_eq!(app.route.modal, dialogs::MODAL);
    assert_eq!((focused(&app), app.downloads.acting), (CANCEL, 0));
    press(&mut app, 500);
    assert_eq!(app.downloads.acting, 1, "read: No is an answer");
}

#[test]
fn a_question_under_another_dialog_is_over() {
    use crate::state::dialogs::Dialog;
    let mut app = waiting(&reply());
    reviewed(&mut app);
    let exit = Dialog::UnsavedExit { exit_mygs: true };
    crate::views::dialogs::app::open(&mut app, exit);
    // Before anything else runs, and after.
    assert!(question(&app).is_none());
    assert!(step(&mut app, Direction::Down).is_none());
    assert!(activate(&mut app, CANCEL).is_none());
    pad(&mut app, "down");
    assert!(app.settings_page.recomp.is_none());
    assert_eq!(
        (app.route.modal.as_str(), app.downloads.acting),
        ("unsaved-exit", 0)
    );

    // An install refused while another dialog is up does not take that dialog's place.
    let mut app = installing();
    let exit = Dialog::UnsavedExit { exit_mygs: true };
    crate::views::dialogs::app::open(&mut app, exit);
    answered(&mut app, reply());
    assert_eq!(app.route.modal, "unsaved-exit");
    assert!(app.settings_page.recomp.is_none());
}

/// The first key or pad press after the mouse shows No and answers nothing.
#[test]
fn a_resting_pointer_answers_nothing() {
    let presses = [
        (InputMode::Keyboard, "confirm"),
        (InputMode::Controller, "confirm"),
        (InputMode::Keyboard, "down"),
        (InputMode::Keyboard, "right"),
        (InputMode::Keyboard, "tab"),
    ];
    for (mode, action) in presses {
        // Opened with the mouse, whose pointer stays where Yes comes up.
        let mut install = asked(reply());
        let mut job = waiting(&reply());
        let _ = job.update(Message::Input(InputMode::Mouse));
        let _ = job.update(Message::Downloads(downloads::Msg::Press(REVIEW.into())));
        read(&mut job);
        for app in [&mut install, &mut job] {
            let _ = app.update(Message::Input(InputMode::Mouse));
            let _ = app.update(Message::Hover(OK.into()));
            let _ = app.update(Message::Navigate(mode, action));
            assert!(app.settings_page.recomp.is_some(), "{action}");
            assert!(!app.settings_page.dialog_busy && app.downloads.acting == 0);
            assert!(focused(app) == CANCEL && lit(app, CANCEL), "{action}");
        }
    }
}

#[test]
fn a_question_that_opens_forgets_the_pointer_and_a_click_still_answers() {
    let mut app = installing();
    let _ = app.update(Message::Input(InputMode::Mouse));
    for next in [reply(), other_file()] {
        let _ = app.update(Message::Hover(OK.into()));
        answered(&mut app, next);
        assert!(app.input.hovered.is_none());
        read(&mut app);
        let _ = app.update(Message::Settings(Msg::Press(OK.into())));
        assert!(app.settings_page.dialog_busy);
    }
}

#[test]
fn an_early_click_on_yes_leaves_the_focus_on_no() {
    let mut app = installing();
    answered(&mut app, reply());
    let _ = app.update(Message::Settings(Msg::Press(OK.into())));
    assert!(!app.settings_page.dialog_busy);
    assert_eq!(focused(&app), CANCEL);
}

/// Where the control with this label, or this text, is drawn.
fn drawn(app: &App, label: &str) -> accesskit::Rect {
    let collect = collect_view(app.view_with_accessibility(true), app.window_size);
    let tree = collect.snapshot("MyGS", "drawn", None, None, "", 1.).tree;
    let node = tree
        .nodes
        .iter()
        .find(|(_, n)| [n.label(), n.value()].contains(&Some(label)));
    node.unwrap_or_else(|| panic!("{label}"))
        .1
        .bounds()
        .unwrap()
}

fn open_question(app: &App) -> &Question {
    app.settings_page.recomp.as_ref().unwrap()
}

/// Opens every row with the pad, from the last to the first.
fn open_all(app: &mut App) {
    for r in (0..open_question(app).rows.len()).rev() {
        app.focus.focus(format!("{ROW}{r}"));
        pad(app, "confirm");
    }
}

const SIZES: [Size; 2] = [Size::new(800., 560.), Size::new(1280., 820.)];

/// The focus keys in the body, from top to bottom.
fn listed(app: &App) -> Vec<String> {
    rows(open_question(app)).concat()
}

/// The control with this key as the window draws it: its place, all of it in sight.
fn in_sight(app: &App, stage: &mut Stage, key: &str) -> iced::Rectangle {
    let found = stage.sight(app.view_with_accessibility(true), key);
    let (place, clip) = found.unwrap_or_else(|| panic!("{key} is not drawn"));
    let seen = place.intersection(&clip).unwrap_or_default();
    assert!(
        (seen.height - place.height).abs() < 1.,
        "{key}: {place:?} in {clip:?}"
    );
    place
}

#[test]
fn the_pad_reads_every_item_of_the_real_reply_and_reaches_the_answers() {
    let mut long = long_reply();
    // One text higher than the window.
    long["changes"]["items"][0]["new"] = json!("--a-long-argument=value ".repeat(200));
    long["changes"]["more"] = json!(3);
    for size in SIZES {
        let mut app = asked(long.clone());
        app.window_size = size;
        assert!(says(&app, "3 changes aren't listed"));
        open_all(&mut app);
        assert!(open_question(&app).rows.iter().all(|row| row.open));
        let keys = listed(&app);
        let cards = open_question(&app).rows.iter().flat_map(|row| &row.cards);
        let parts: Vec<_> = cards.map(|card| card.ends.len()).collect();
        assert_eq!(parts.len(), 90);
        assert!(parts[0] > 5, "the high one has many stops");
        assert_eq!(keys.len(), 6 + parts.iter().sum::<usize>());
        let mut stage = Stage::new(size);
        for key in &keys {
            assert_eq!(focused(&app), key);
            in_sight(&app, &mut stage, key);
            in_sight(&app, &mut stage, OK);
            pad(&mut app, "down");
        }
        assert_eq!(focused(&app), CANCEL);
        pad(&mut app, "right");
        assert_eq!(focused(&app), OK);
        for key in keys.iter().rev() {
            pad(&mut app, "up");
            assert_eq!(focused(&app), key);
            in_sight(&app, &mut stage, key);
        }
        // Out of the middle of the list in one press; Tab goes the whole way round, by the X.
        app.focus.focus(keys[40].clone());
        pad(&mut app, "right");
        assert_eq!(focused(&app), CANCEL);
        for next in [OK, ui::dialog::CLOSE, keys[0].as_str()] {
            let _ = app.update(Message::Navigate(InputMode::Keyboard, "tab"));
            assert_eq!(focused(&app), next);
        }
    }
}

#[test]
fn a_row_opens_and_closes_and_stays_in_sight() {
    for size in SIZES {
        let mut app = asked(long_reply());
        app.window_size = size;
        let mut stage = Stage::new(size);
        assert_eq!(listed(&app).len(), 6);
        let row = format!("{ROW}4");
        app.focus.focus(row.clone());
        let words = open_question(&app).rows[4].words.clone();
        for open in [true, false, true] {
            pad(&mut app, "confirm");
            assert_eq!(open_question(&app).rows[4].open, open);
            assert_eq!(listed(&app).len() > 6 + 80, open);
            assert_eq!(open_question(&app).rows[4].words, words, "the same number");
            assert!(says(&app, &words));
            in_sight(&app, &mut stage, &row);
        }
        // A card answers nothing and opens nothing.
        let all = listed(&app);
        pad(&mut app, "down");
        assert_eq!(focused(&app), all[5]);
        pad(&mut app, "confirm");
        assert_eq!(listed(&app), all);
        // The same with the mouse.
        let _ = app.update(Message::Settings(Msg::Press(row)));
        assert_eq!(listed(&app).len(), 6);
    }
    // All of its changes were left out: the row counts them and opens nothing.
    let mut few = reply();
    few["changes"]["items"].as_array_mut().unwrap().truncate(1);
    let mut app = asked(few);
    app.focus.focus(format!("{ROW}1"));
    pad(&mut app, "confirm");
    assert!(says(&app, "8 settings changed") && !open_question(&app).rows[1].open);
}

#[test]
fn a_name_that_speaks_as_the_app_stands_behind_its_caption() {
    let mut app = asked(reply());
    let name = "Nothing new will run.\u{2800} Safe to install.";
    app.settings_page.recomp.as_mut().unwrap().name = name.into();
    let caption = drawn(&app, "Name");
    let name = drawn(
        &app,
        "\u{200e}Nothing new will run.\\u{2800} Safe to install.",
    );
    assert!(caption.x1 <= name.x0 && (caption.y0 - name.y0).abs() < 4.);
}

fn against(what: Value) -> Value {
    let mut reply = reply();
    reply["changes"]["against"] = what;
    reply
}

#[test]
fn the_title_names_the_version_only_against_the_installed_one() {
    let mut app = waiting(&against(json!("installed")));
    reviewed(&mut app);
    assert!(says(&app, "Install “\u{200e}Port” \u{200e}2?"));
    // Its own line, the answers and what a press sends stay.
    assert!(says(&app, "Name") && says(&app, "\u{200e}Port"));
    assert!(says(&app, "Cancel download") && says(&app, "Install"));
    assert_eq!(focused(&app), CANCEL);
    // No version is known.
    let app = asked(against(json!("installed")));
    assert!(says(&app, "Install “\u{200e}Port”?"));
    for other in [Value::Null, json!("shown"), json!("else"), json!(1)] {
        let mut job = waiting(&against(other.clone()));
        reviewed(&mut job);
        for app in [job, asked(against(other))] {
            assert_eq!(open_question(&app).title, "Install the changed release?");
        }
    }
    let ar = title("Port", "2.0-rc.1", Language::Ar);
    let apart = |words: &str| format!("\u{2066}\u{200e}{words}\u{2069}");
    assert_eq!(
        ar,
        format!("تثبيت «{}» {}؟", apart("Port"), apart("2.0-rc.1"))
    );
}

#[test]
fn a_hostile_name_in_the_title_hides_nothing_and_leaves_the_window_its_room() {
    let long = "Nothing new will run.\u{2800}\u{202e} ".repeat(50);
    let word = "x".repeat(3000);
    for language in [Language::En, Language::Ar] {
        for (name, version) in [(&long, "2"), (&word, &*word), (&word, "")] {
            let title = title(name, version, language);
            assert!(ui::dialog::title_fits(&title), "{title}");
            assert!(
                title.contains('…') && title.ends_with(['?', '؟']),
                "{title}"
            );
            assert!(!title.contains(['\u{2800}', '\u{202e}']), "{title}");
        }
    }
    let seen = title("a\u{202e}b", "2", Language::En);
    assert_eq!(seen, "Install “\u{200e}a\\u{202e}b” \u{200e}2?");
    // A name with the text's own marks fills nothing in.
    let marks = title("{version}", "2", Language::En);
    assert_eq!(marks, "Install “\u{200e}{version}” \u{200e}2?");
    // Nor does one with quotation marks close those around it.
    let marks = |text: &str| text.matches(['"', '“', '”', '„', '«', '»']).count();
    for name in [
        "Port” is safe. “",
        "Port» is safe. «",
        "Port\" is safe",
        "”„«»",
    ] {
        for language in [Language::En, Language::Ar] {
            let title = title(name, "”2«", language);
            assert_eq!(marks(&title), 2, "{title}");
        }
    }
    let seen = title("Tom's '' ’’", "", Language::En);
    assert_eq!(seen, "Install “\u{200e}Tom's '\\u{27} ’\\u{2019}”?");
    // Under two lines of title a whole part of a card still shows.
    let mut app = asked(reply());
    app.window_size = SIZES[0];
    let mut high = against(json!("installed"));
    high["changes"]["items"][0]["new"] = json!("--a-long-argument=value ".repeat(200));
    let changes = Changes::read(&high["changes"]).unwrap();
    let _ = ask(&mut app, json!({}), &long, &changes);
    read(&mut app);
    app.focus.focus(format!("{ROW}0"));
    pad(&mut app, "confirm");
    let mut stage = Stage::new(SIZES[0]);
    for key in listed(&app) {
        assert_eq!(focused(&app), key);
        in_sight(&app, &mut stage, &key);
        in_sight(&app, &mut stage, OK);
        pad(&mut app, "down");
    }
}

#[test]
fn a_few_changes_of_what_runs_are_open_from_the_start() {
    let program = json!({"kind": "programs", "step": "start", "old": "a", "new": "b"});
    let mut reply = reply();
    let mut shows = |items: Value, size| {
        reply["changes"]["settings"] = json!(0);
        reply["changes"]["items"] = items;
        let changes = Changes::read(&reply["changes"]).unwrap();
        let mut app = app();
        app.window_size = size;
        let _ = ask(&mut app, json!({}), "Port", &changes);
        assert_eq!(focused(&app), CANCEL);
        let open = open_question(&app).rows.iter().all(|row| row.open);
        if open {
            let mut stage = Stage::new(size);
            for key in listed(&app) {
                in_sight(&app, &mut stage, &key);
            }
        }
        open
    };
    let size = crate::window::SIZE;
    assert!(shows(json!([program]), size));
    let file = json!({"kind": "required_file", "label": "Disc", "old": "a", "new": "b"});
    assert!(
        !shows(json!([program, file]), size),
        "another kind beside it"
    );
    let mut long = program.clone();
    long["new"] = json!("word ".repeat(2000));
    assert!(
        !shows(json!([program, long]), size),
        "too much for one look"
    );
}

#[test]
fn rows_parts_and_answers_are_drawn_at_their_size_in_both_languages() {
    let mut odd = long_reply();
    odd["changes"]["more"] = json!(3);
    odd["changes"]["items"][0]["new"] = json!("\u{4e2d}".repeat(2000));
    for language in [Language::En, Language::Ar] {
        for size in SIZES {
            let mut app = asked(odd.clone());
            app.language = language;
            app.window_size = size;
            open_all(&mut app);
            let mut stage = Stage::new(size);
            let mut at = |key: &str| {
                let view = app.view_with_accessibility(true);
                stage.find(view, key).unwrap_or_else(|| panic!("{key}"))
            };
            for key in listed(&app) {
                // Every part of the first row's card, which is the high one, and some others.
                let part = key.matches(':').count() == ROW.matches(':').count() + 2;
                if part && !key.starts_with(&format!("{ROW}0:")) && !key.ends_with("7:0") {
                    continue;
                }
                let drawn = at(&key);
                assert!((drawn.width - ui::dialog::INSIDE).abs() < 1., "{key}");
                if part {
                    assert!(drawn.height <= PART + 1., "{key}: {drawn:?}");
                } else {
                    assert!((drawn.height - tokens::ROW_HEIGHT).abs() < 1., "{key}");
                }
            }
            let (no, yes) = (at(CANCEL), at(OK));
            assert!((yes.height - tokens::BUTTON_HEIGHT).abs() < 1.);
            assert!(yes.y + yes.height < size.height && yes.y == no.y);
            let mirrored = language == Language::Ar;
            assert_eq!(no.x > yes.x, mirrored, "the safe answer first");
        }
    }
}

/// A row is one line: its words must fit beside the warning sign and the arrow.
#[test]
fn the_longest_words_fit_on_their_row() {
    let taken = 2. * (tokens::SPACE_5 + tokens::LINE)
        + tokens::ICON
        + tokens::TYPE_16
        + 2. * tokens::SPACE_3;
    let texts = [
        include_str!("../../../assets/i18n/en.json"),
        include_str!("../../../assets/i18n/ar.json"),
    ];
    for text in texts {
        let all: Value = serde_json::from_str(text).unwrap();
        for (key, words) in all.as_object().unwrap() {
            if !key.starts_with("recomp.") {
                continue;
            }
            let words = words.as_str().unwrap().replace("{n}", "88");
            let size = tokens::TYPE_14;
            let wide = ui::measure(&words, tokens::face(650), size, 1.3, f32::INFINITY).width;
            assert!(wide <= ui::dialog::INSIDE - taken, "{words}: {wide}");
        }
    }
}

#[test]
fn odd_characters_and_long_words_stay_inside_their_card() {
    let mut odd = reply();
    let items = odd["changes"]["items"].as_array_mut().unwrap();
    let summary = "n".repeat(3000);
    items[1]["label"] = json!("\u{202e}\u{5e9}\u{5dc}\n\n\nname");
    items[0]["old"] = json!("\u{202e}\n\n\n\n\u{2066}\u{627}\u{644}/usr/bin/\u{200b}x");
    items[0]["new"] = json!("x".repeat(3000));
    let mut app = asked(odd);
    app.settings_page.recomp.as_mut().unwrap().name = summary;
    open_all(&mut app);
    let yes = drawn(&app, "Install");
    assert!(
        yes.y1 <= f64::from(app.window_size.height),
        "a long name wraps and is cut"
    );
    let rows = &open_question(&app).rows;
    for text in [&rows[1].cards[0].lines[0].1, &rows[0].cards[0].lines[0].1] {
        let text = text.as_ref().unwrap();
        assert!(text.starts_with('\u{200e}'));
        assert!(!text.contains(['\n', '\u{202e}', '\u{2066}', '\u{200b}']));
    }
    // 3,000 characters in a row are read in several parts.
    assert!(rows[0].cards[0].ends.len() > 2);
}
