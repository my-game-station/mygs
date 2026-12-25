use super::*;
use crate::input::InputMode;
pub(super) use crate::state::asks::testing::served;
use crate::state::asks::testing::{fixture, yes_no};
use crate::state::game_page::Then as Game;
use crate::views::game::Msg as GameMsg;
use crate::views::library::Msg as LibraryMsg;
use serde_json::json;

/// Enter in a text box, as `views::window` sends it.
const SUBMIT: Message = Message::Navigate(InputMode::Keyboard, "confirm");
/// The two games of `app`, one on this device and one on Den.
pub(super) const HADES: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

pub(super) fn app() -> App {
    let mut app = App::default();
    app.window_size = iced::Size::new(1280., 820.);
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"view": "grid", "favorites": [], "hidden": [], "language": "en"},
        "profiles": [{"id": "den", "name": "Den"}],
        "localAvailable": true,
        "localHostName": "GamingPc",
    }))));
    app.game.stores = vec![json!({
        "source": "epic", "identity": {"id": "epic", "name": "Epic"},
        "capabilities": {"supported": ["download", "uninstall"]},
    })];
    app.game.stores_loaded = true;
    for host in ["local", "den"] {
        let _ = app.update(Message::Library(LibraryMsg::Read(
            host.into(),
            Ok(json!({"online": true, "games": [
                {"id": HADES, "title": "Hades", "source": "epic", "store": "epic",
                 "source_id": "7", "installed": true, "install_capabilities": ["uninstall"]},
                {"id": "b".repeat(64), "title": "Tunic", "source": "epic", "installed": true},
            ]})),
        )));
    }
    // This device was looked at before: what comes now is new.
    app.asks.noticed(&json!({"notifications": []}));
    nav(&mut app, "down");
    app
}

fn nav(app: &mut App, action: &'static str) {
    let _ = app.update(Message::Navigate(InputMode::Controller, action));
}

fn press(app: &mut App, key: &str) {
    let _ = app.update(Message::Window(key.into()));
}

fn reply(app: &mut App, then: Then, result: Result<Value, Value>) {
    let _ = app.update(Message::Asks(Msg::Reply(then, result)));
}

fn answering(app: &App) -> bool {
    let ids = ["q", "a", "b"].map(|q| id("local", q));
    ids.iter().any(|id| app.asks.answering(id))
}

/// `ask` as one of the host's own questions.
fn named(mut ask: Value, question: &str) -> Value {
    ask["question"]["id"] = json!(question);
    ask
}

/// What a host lists now, as the read of `want` or the poll's.
pub(super) fn lists(app: &mut App, host: &str, want: Option<Want>, asks: Vec<Value>) {
    let Then::Listed { epoch, .. } = app.asks.list(host, None, app.language).then else {
        unreachable!()
    };
    let host = host.to_owned();
    let then = Then::Listed { host, epoch, want };
    reply(app, then, Ok(json!({ "asks": asks })));
}

fn id(host: &str, id: &str) -> Id {
    (host.into(), id.into())
}

fn answered(app: &mut App, host: &str, ask: &str, result: Result<Value, Value>) {
    reply(app, Then::Answered(id(host, ask)), result);
}

/// Opens this copy's page, as a notification about it does.
pub(super) fn open_page(app: &mut App, key: String) {
    app.go(crate::app::Section::Library);
    app.route.selected = Some(key);
    let _ = app.update(Message::Tick(std::time::Instant::now()));
}

fn focused(app: &App) -> &str {
    app.focus.focused.as_deref().unwrap_or_default()
}

fn title(app: &App) -> Option<&str> {
    match &app.dialogs.open {
        Some(Dialog::Question(w)) if app.route.modal == "question" => Some(&w.ask.question.title),
        _ => None,
    }
}

fn erase() -> Value {
    json!([{"id": "erase", "label": "Erase", "role": "danger"},
           {"id": "keep", "label": "Keep", "role": "safe", "default": true}])
}

#[test]
fn the_default_has_focus_and_danger_never_does() {
    let mut app = app();
    lists(
        &mut app,
        "local",
        None,
        vec![served("q", None, "window", erase())],
    );
    assert_eq!(title(&app), Some("Sample question"));
    assert_eq!(focused(&app), "dialog:answer1");
    let view = app.dialogs.open.as_ref().unwrap().view("xbox", false);
    assert!(view.choices[0].danger && !view.choices[0].initial);
    assert_eq!(view.icon, Some("alert-circle"));
}

#[test]
fn b_leaves_the_question_open_and_returns_focus() {
    let mut app = app();
    let before = focused(&app).to_owned();
    lists(
        &mut app,
        "local",
        None,
        vec![served("q", None, "window", yes_no())],
    );
    nav(&mut app, "back");
    assert!(app.route.modal.is_empty() && !answering(&app));
    assert_eq!(focused(&app), before);
    assert_eq!(app.needs_you, 1, "it waits in the list");
    lists(
        &mut app,
        "local",
        None,
        vec![served("q", None, "window", yes_no())],
    );
    assert_eq!(title(&app), None, "and shows by itself once");
}

#[test]
fn a_locked_choice_cannot_be_pressed() {
    let mut app = app();
    let mut asks = fixture()["asks"].as_array().unwrap().clone();
    asks[1]["present"] = json!("window");
    asks[1]["game"] = json!(HADES);
    let want = Want::Refused(HADES.into());
    lists(&mut app, "den", Some(want), vec![asks[1].clone()]);
    let labels = crate::accessibility::tests::labels(&app);
    assert!(
        labels.iter().any(|l| l == "Download Proton 9 · On Den"),
        "{labels:?}"
    );
    let keys: Vec<_> = app.items().0.into_iter().map(|i| i.key).collect();
    assert!(!keys.contains(&"dialog:answer1".to_owned()), "{keys:?}");
    press(&mut app, "dialog:answer1");
    assert!(!answering(&app) && !app.dialogs.busy);
}

#[test]
fn answered_elsewhere_closes_the_dialog_and_its_toast() {
    let mut app = app();
    lists(
        &mut app,
        "local",
        None,
        vec![
            served("q", None, "window", yes_no()),
            served("t", None, "toast", yes_no()),
        ],
    );
    assert!(title(&app).is_some());
    assert_eq!(app.banners.visible().len(), 1);
    lists(&mut app, "local", None, vec![]);
    assert!(app.route.modal.is_empty() && app.dialogs.open.is_none());
    assert!(app.banners.items.is_empty() && app.banners.visible().is_empty());
}

#[test]
fn ask_answered_closes_without_an_error() {
    for code in ["ask-answered", "ask-unknown"] {
        let mut app = app();
        lists(
            &mut app,
            "local",
            None,
            vec![served("q", None, "window", yes_no())],
        );
        press(&mut app, "dialog:answer1");
        assert!(app.dialogs.busy);
        answered(
            &mut app,
            "local",
            "q",
            Err(json!({"code": code, "message": "m"})),
        );
        assert!(
            app.route.modal.is_empty() && app.dialogs.error.is_none(),
            "{code}"
        );
        assert!(app.banners.items.is_empty(), "no error is said: {code}");
    }
}

#[test]
fn a_changed_question_is_read_again_and_shown() {
    let mut app = app();
    lists(
        &mut app,
        "local",
        None,
        vec![served("q", None, "window", yes_no())],
    );
    press(&mut app, "dialog:answer1");
    answered(&mut app, "local", "q", Err(json!({"code": "ask-changed"})));
    assert!(app.dialogs.busy, "nothing answers it before it is read");
    let mut changed = served("q", None, "window", erase());
    changed["revision"] = json!(2);
    changed["question"]["title"] = json!("Another question");
    reply(
        &mut app,
        Then::Read(id("local", "q")),
        Ok(json!({ "ask": changed })),
    );
    assert_eq!(title(&app), Some("Another question"));
    assert_eq!(focused(&app), "dialog:answer1");
    assert!(!app.dialogs.busy);
    let words = app.dialogs.error.clone().unwrap();
    assert_eq!(words, "This question changed. Choose again.");
    // From a toast the question's toast shows again, with the refusal beside it.
    let mut app = self::app();
    lists(
        &mut app,
        "local",
        None,
        vec![served("q", None, "toast", yes_no())],
    );
    let _ = app.update(Message::BannerAct("ask-local-q".into(), 0));
    assert!(app.banners.visible().is_empty());
    answered(&mut app, "local", "q", Err(json!({"code": "ask-changed"})));
    let mut changed = served("q", None, "toast", yes_no());
    changed["revision"] = json!(2);
    reply(
        &mut app,
        Then::Read(id("local", "q")),
        Ok(json!({ "ask": changed })),
    );
    let shown: Vec<_> = app.banners.visible().iter().map(|t| t.id.clone()).collect();
    assert_eq!(shown, ["ask-local-q", "local-1"]);
}

/// The answer that does not have the focus.
fn beside(first: &str) -> &'static str {
    let mut answers = ["dialog:answer0", "dialog:answer1"].into_iter();
    answers.find(|key| *key != first).unwrap()
}

fn working(app: &App) -> bool {
    let labels = crate::accessibility::tests::labels(app);
    labels.iter().any(|l| l.starts_with("Working"))
}

#[test]
fn a_failed_action_says_so_and_the_question_can_be_answered_again() {
    // The host took the answer and opened the question again: its revision rose twice.
    for (code, words) in [
        ("action-failed", "That did not work. Choose again."),
        ("ask-changed", "This question changed. Choose again."),
    ] {
        let mut app = app();
        lists(
            &mut app,
            "local",
            None,
            vec![served("q", None, "window", yes_no())],
        );
        let first = focused(&app).to_owned();
        let other = beside(&first);
        app.focus.focus(other);
        press(&mut app, other);
        assert!(working(&app), "{code}");
        answered(&mut app, "local", "q", Err(json!({"code": code})));
        assert_eq!(app.dialogs.error.as_deref(), Some(words));
        assert!(!working(&app) && focused(&app) == first, "{code}");
        assert!(app.dialogs.busy, "an old revision would only be refused");
        let mut again = served("q", None, "window", yes_no());
        again["revision"] = json!(3);
        reply(
            &mut app,
            Then::Read(id("local", "q")),
            Ok(json!({ "ask": again })),
        );
        assert!(!app.dialogs.busy && app.dialogs.error.is_some(), "{code}");
        let Some(Dialog::Question(w)) = &app.dialogs.open else {
            panic!("the question is open")
        };
        assert_eq!(w.ask.revision, 3, "what the next answer is sent with");
        press(&mut app, other);
        assert!(app.dialogs.busy && app.dialogs.error.is_none(), "{code}");
    }
}

#[test]
fn an_answer_the_host_did_not_take_can_be_given_again_at_once() {
    for code in [
        "value-invalid",
        "choice-not-offered",
        "own-request",
        "remote-install-off",
        "remote-uninstall-off",
    ] {
        let mut app = app();
        let ask = || served("q", None, "window", yes_no());
        lists(&mut app, "local", None, vec![ask()]);
        let first = focused(&app).to_owned();
        let other = beside(&first);
        app.focus.focus(other);
        press(&mut app, other);
        answered(&mut app, "local", "q", Err(json!({"code": code})));
        assert!(!app.dialogs.busy && !working(&app), "{code}");
        assert!(
            app.dialogs.error.is_some() && focused(&app) == first,
            "{code}"
        );
        // The question was not read again yet; that late read takes nothing back.
        press(&mut app, other);
        assert!(app.dialogs.busy && working(&app), "{code}");
        let late = Ok(json!({ "ask": ask() }));
        reply(&mut app, Then::Read(id("local", "q")), late);
        assert!(app.dialogs.busy && working(&app), "{code}");
    }
}

#[test]
fn a_lost_reply_says_so_without_working_and_waits_for_the_host() {
    let mut app = app();
    lists(
        &mut app,
        "local",
        None,
        vec![served("q", None, "window", yes_no())],
    );
    press(&mut app, "dialog:answer1");
    answered(&mut app, "local", "q", Err(json!({"message": "lost"})));
    assert!(!working(&app));
    assert!(app.dialogs.busy && app.dialogs.error.is_some());
    let again = served("q", None, "window", yes_no());
    reply(
        &mut app,
        Then::Read(id("local", "q")),
        Ok(json!({ "ask": again })),
    );
    assert!(!app.dialogs.busy);
}

#[test]
fn a_follow_up_replaces_the_question() {
    let mut app = app();
    lists(
        &mut app,
        "local",
        None,
        vec![served("q", None, "window", yes_no())],
    );
    press(&mut app, "dialog:answer0");
    let mut next = served("q", None, "window", erase());
    next["revision"] = json!(2);
    next["question"]["title"] = json!("Are you sure?");
    answered(
        &mut app,
        "local",
        "q",
        Ok(json!({"done": "asked", "next": next})),
    );
    assert_eq!(title(&app), Some("Are you sure?"));
    assert_eq!(focused(&app), "dialog:answer1");
    assert!(!app.dialogs.busy && !app.route.busy);
}

#[test]
fn nothing_shows_while_playing_and_it_shows_after() {
    let mut app = app();
    let status = |running| {
        let reply = Ok(json!({"local_game_running": running}));
        Message::Game(GameMsg::Reply(Game::HostStatus, reply))
    };
    let _ = app.update(status(true));
    let asks = vec![
        served("w", None, "window", yes_no()),
        served("t", None, "toast", yes_no()),
    ];
    lists(&mut app, "local", None, asks);
    assert!(title(&app).is_none() && app.banners.visible().is_empty());
    assert_eq!(app.needs_you, 2, "the list has them");
    let _ = app.update(status(false));
    assert!(title(&app).is_some());
    assert_eq!(app.banners.visible().len(), 1);
}

#[test]
fn a_toast_leaves_and_the_question_stays_and_neither_takes_focus() {
    let mut app = app();
    let before = focused(&app).to_owned();
    lists(
        &mut app,
        "local",
        None,
        vec![served("q", None, "toast", yes_no())],
    );
    assert_eq!(app.banners.visible().len(), 1);
    assert_eq!(focused(&app), before);
    let now = app.now();
    app.banners
        .tick(now + std::time::Duration::from_secs(9), false);
    assert_eq!(app.banners.visible().len(), 1, "10 s");
    app.banners
        .tick(now + std::time::Duration::from_secs(11), false);
    assert!(app.banners.visible().is_empty() && !answering(&app));
    assert_eq!(app.needs_you, 1);
    // X is not an answer either.
    let mut app = self::app();
    lists(
        &mut app,
        "local",
        None,
        vec![served("q", None, "toast", yes_no())],
    );
    let _ = app.update(Message::BannerDismiss("ask-local-q".into()));
    assert!(app.banners.visible().is_empty() && !answering(&app));
    assert_eq!(app.needs_you, 1);
}

#[test]
fn a_toasts_first_button_is_the_safe_answer() {
    let mut app = app();
    lists(
        &mut app,
        "local",
        None,
        vec![served("q", None, "toast", yes_no())],
    );
    let Some(crate::state::banners::Action::Ask(card)) = &app.banners.visible()[0].action else {
        panic!("a question");
    };
    assert_eq!(card.answers[0].0, "no");
    let _ = app.update(Message::BannerAct("ask-local-q".into(), 0));
    assert!(answering(&app) && app.banners.visible().is_empty());
    answered(&mut app, "local", "q", Ok(json!({"done": "denied"})));
    assert!(app.banners.items.is_empty() && app.route.modal.is_empty());
}

#[test]
fn opening_the_list_puts_the_toasts_away_and_focuses_the_safe_answer() {
    for open in ["pad", "key"] {
        let mut app = app();
        let before = focused(&app).to_owned();
        app.notify("Celeste is downloaded", Severity::Info, None);
        let mut old = served("old", None, "toast_open", erase());
        old["created"] = json!(1);
        let new = served("new", None, "toast", yes_no());
        lists(&mut app, "local", None, vec![old, new]);
        assert_eq!(app.banners.visible().len(), 3);
        if open == "pad" {
            nav(&mut app, "notifications");
        } else {
            let key = iced::keyboard::Key::Character("n".into());
            let none = iced::keyboard::Modifiers::empty();
            let ignored = iced::event::Status::Ignored;
            let _ = app.update(crate::app::key_message(&key, none, ignored).unwrap());
        }
        assert!(app.banners.visible().is_empty());
        assert_eq!(focused(&app), "notif:ask-local-new:1");
        nav(&mut app, "down");
        assert_eq!(focused(&app), "notif:ask-local-old:1", "its Open");
        nav(&mut app, "back");
        assert!(app.route.modal.is_empty());
        assert_eq!(focused(&app), before);
    }
}

#[test]
fn n_does_nothing_in_a_text_field_or_with_a_modifier() {
    use iced::keyboard::{Key, Modifiers};
    let key = Key::Character("n".into());
    let (ignored, captured) = (iced::event::Status::Ignored, iced::event::Status::Captured);
    assert!(crate::app::key_message(&key, Modifiers::empty(), captured).is_none());
    assert!(crate::app::key_message(&key, Modifiers::CTRL, ignored).is_none());
}

#[test]
fn a_answers_from_the_list_which_stays_open_on_the_next_entry() {
    let mut app = app();
    let asks = ["a", "b"].map(|q| served(q, None, "toast", yes_no()));
    lists(&mut app, "local", None, asks.to_vec());
    nav(&mut app, "notifications");
    assert_eq!(focused(&app), "notif:ask-local-a:1");
    nav(&mut app, "right");
    assert_eq!(focused(&app), "notif:ask-local-a:2");
    nav(&mut app, "confirm");
    assert!(answering(&app));
    answered(&mut app, "local", "a", Ok(json!({"done": "allowed"})));
    assert!(notifications_view::open(&app));
    assert_eq!(focused(&app), "notif:ask-local-b:1");
    // A refusal is said, and the question stays.
    nav(&mut app, "confirm");
    answered(&mut app, "local", "b", Err(json!({"code": "own-request"})));
    let said = |app: &App, words: &str| app.banners.items.iter().any(|t| t.message == words);
    assert!(said(&app, "Another device has to allow this."));
    assert!(app.banners.items.iter().any(|t| t.id == "ask-local-b"));
}

#[test]
fn the_games_page_opens_its_question() {
    let mut app = app();
    lists(
        &mut app,
        "local",
        None,
        vec![served("q", Some(HADES), "toast", yes_no())],
    );
    open_page(&mut app, format!("local:{HADES}"));
    assert_eq!(
        focused(&app),
        "game:play",
        "the page opens on its main action"
    );
    nav(&mut app, "down");
    assert_eq!(focused(&app), "game:question");
    let labels = crate::accessibility::tests::labels(&app);
    assert!(labels.iter().any(|l| l == "Answer"));
    nav(&mut app, "confirm");
    assert_eq!(title(&app), Some("Sample question"));
    nav(&mut app, "back");
    assert_eq!(focused(&app), "game:question");
    // A launch has the line for itself.
    let _ = app.update(Message::Game(GameMsg::Press("game:play".into())));
    let keys: Vec<_> = app.items().0.into_iter().map(|i| i.key).collect();
    assert!(!keys.contains(&"game:question".to_owned()));
    // Another copy's page has no question.
    let mut app = self::app();
    lists(
        &mut app,
        "local",
        None,
        vec![served("q", Some(HADES), "toast", yes_no())],
    );
    open_page(&mut app, format!("den:{HADES}"));
    assert!(app.items().0.iter().all(|i| i.key != "game:question"));
}

#[test]
fn another_devices_question_never_opens_a_window() {
    let mut app = app();
    lists(
        &mut app,
        "local",
        None,
        vec![served("q", None, "toast_open", erase())],
    );
    assert!(title(&app).is_none());
    assert_eq!(app.banners.visible().len(), 1);
    // Nor does one of another host, whatever it says, unless this app started it there.
    lists(
        &mut app,
        "den",
        None,
        vec![served("d", Some(HADES), "window", yes_no())],
    );
    assert!(title(&app).is_none());
    assert_eq!(app.banners.visible().len(), 2);
}

/// Uninstalls Hades on `host` from its page and returns once the host accepted it.
fn uninstall(app: &mut App, host: &str) {
    let key = format!("{host}:{HADES}");
    open_page(app, key.clone());
    let (game, title, size) = (key.clone(), "Hades".into(), None);
    dialogs::open(app, Dialog::Uninstall { game, title, size });
    press(app, "dialog:confirm");
    assert!(app.dialogs.busy);
    let done = dialogs::Msg::Uninstalled(key, Ok(json!({"id": "j1"})));
    let _ = app.update(Message::Dialogs(done));
    assert!(app.route.modal.is_empty());
}

#[test]
fn an_uninstall_opens_that_games_question_and_kept_shows_the_path() {
    let mut app = app();
    uninstall(&mut app, "local");
    let mut other = served("other", Some(&"b".repeat(64)), "window", yes_no());
    other["created"] = json!(1);
    let mine = named(
        served("mine", Some(HADES), "window", erase()),
        "saves-no-cloud",
    );
    // An older question of the same game is not this one.
    let same = served("same", Some(HADES), "toast", yes_no());
    let want = Some(Want::Uninstalled(HADES.into()));
    lists(&mut app, "local", want, vec![other, same, mine]);
    let Some(Dialog::Question(w)) = &app.dialogs.open else {
        panic!("the question opens");
    };
    assert_eq!(w.ask.id, id("local", "mine"));
    press(&mut app, "dialog:answer1");
    let kept = json!({"done": "kept", "kept": "/home/u/kept-saves/b", "message": "Saves kept"});
    answered(&mut app, "local", "mine", Ok(kept));
    assert_eq!(app.route.modal, "saves-kept");
    let view = app.dialogs.open.as_ref().unwrap().view("xbox", false);
    assert_eq!(view.lines, ["/home/u/kept-saves/b"]);
    press(&mut app, "dialog:cancel");
    assert!(app.route.modal != "saves-kept");
}

#[test]
fn a_failed_upload_shows_the_question_again() {
    let mut app = app();
    uninstall(&mut app, "local");
    let ask = |revision: u64| {
        let mut ask = served("q", Some(HADES), "window", erase());
        ask["revision"] = json!(revision);
        named(ask, "saves-not-uploaded")
    };
    let want = Some(Want::Uninstalled(HADES.into()));
    lists(&mut app, "local", want, vec![ask(1)]);
    press(&mut app, "dialog:answer1");
    answered(&mut app, "local", "q", Ok(json!({"done": "upload-failed"})));
    reply(
        &mut app,
        Then::Read(id("local", "q")),
        Ok(json!({ "ask": ask(3) })),
    );
    assert_eq!(title(&app), Some("Sample question"));
    let words = app.dialogs.error.as_deref();
    assert_eq!(words, Some("Upload failed. Try again or delete the saves."));
    let Some(Dialog::Question(w)) = &app.dialogs.open else {
        unreachable!()
    };
    assert_eq!(w.ask.revision, 3, "the next answer names the new revision");
    assert!(!app.dialogs.busy);
}

#[test]
fn a_game_on_another_host_asks_that_host() {
    let mut app = app();
    uninstall(&mut app, "den");
    let want = Want::Uninstalled(HADES.into());
    let request = app.asks.list("den", Some(want.clone()), app.language);
    assert_eq!(request.payload["hostId"], "den");
    let (_, before) = app.asks.before_play("den", HADES, vec![], app.language, 0.);
    assert_eq!(before.op, "feature");
    assert_eq!(
        before.payload,
        json!({"hostId": "den", "method": "POST", "path": "/mygs/v1/asks/launch",
               "body": {"game": HADES, "locale": "en"}})
    );
    app.asks = Default::default();
    // This app started it there, so it is a window.
    let ask = served("q", Some(HADES), "window", yes_no());
    lists(
        &mut app,
        "den",
        Some(want),
        vec![named(ask, "saves-no-cloud")],
    );
    assert_eq!(title(&app), Some("Sample question"));
    press(&mut app, "dialog:answer1");
    let kept = json!({"done": "kept", "message": "Saves kept on Den"});
    answered(&mut app, "den", "q", Ok(kept));
    assert!(app.route.modal.is_empty());
    assert_eq!(app.status_line(), "Saves kept on Den");
}

/// Plays Hades on `host`, which refuses it for its missing tool.
fn refused(app: &mut App, host: &str) {
    let key = format!("{host}:{HADES}");
    open_page(app, key.clone());
    let _ = app.update(Message::Game(GameMsg::Press("game:play".into())));
    let error = json!({"code": "runtime-required", "message": "Proton 9 is missing"});
    let refusal = GameMsg::Reply(Game::Launched(key), Err(error));
    let _ = app.update(Message::Game(refusal));
}

fn missing() -> Value {
    let mut ask = served(
        "q",
        Some(HADES),
        "window",
        json!([{"id": "default", "label": "Use default", "role": "safe", "default": true},
               {"id": "cancel", "label": "Cancel"}]),
    );
    ask["question"]["title"] = json!("Proton 9 is not installed");
    named(ask, "runtime-missing")
}

fn starts() -> usize {
    let starts =
        |calls: &Vec<(&str, Value)>| calls.iter().filter(|c| c.0 == "receiver.start").count();
    game_view::GAME_CALLS.with_borrow(starts)
}

#[test]
fn a_missing_proton_opens_its_question_and_play_goes_on_once() {
    for host in ["local", "den"] {
        let mut app = app();
        refused(&mut app, host);
        let strip = app.game.launch.as_ref().unwrap();
        assert!(strip.choice.is_none(), "the failure waits for the question");
        let want = Want::Refused(HADES.into());
        lists(&mut app, host, Some(want.clone()), vec![missing()]);
        assert_eq!(title(&app), Some("Proton 9 is not installed"));
        assert!(app.game.launch.is_none());
        let before = starts();
        press(&mut app, "dialog:answer0");
        let play = json!({"done": "default", "then": "play"});
        answered(&mut app, host, "q", Ok(play));
        assert_eq!(starts(), before + 1, "Play once");
        assert!(app.route.modal.is_empty());
        // Refused again, it asks again and presses nothing by itself.
        let key = format!("{host}:{HADES}");
        let error = json!({"code": "runtime-required", "message": "Proton 9 is missing"});
        let refusal = GameMsg::Reply(Game::Launched(key), Err(error));
        let _ = app.update(Message::Game(refusal));
        lists(&mut app, host, Some(want), vec![missing()]);
        assert!(title(&app).is_some());
        assert_eq!(starts(), before + 1, "{host}");
    }
}

#[test]
fn a_missing_proton_without_a_question_shows_the_plain_failure() {
    let mut app = app();
    refused(&mut app, "local");
    let want = Some(Want::Refused(HADES.into()));
    lists(&mut app, "local", want.clone(), vec![]);
    assert!(app.route.modal.is_empty());
    let choice = app.game.launch.as_ref().unwrap().choice.as_ref().unwrap();
    assert_eq!(choice.title, "Proton 9 is missing");
    assert_eq!(focused(&app), "game:choice:retry");
    // An older host, or one that is gone.
    for error in [json!({"code": "not-found"}), json!("host returned 400: {}")] {
        let mut app = self::app();
        refused(&mut app, "den");
        let (host, epoch) = ("den".into(), 0);
        let want = want.clone();
        reply(&mut app, Then::Listed { host, epoch, want }, Err(error));
        assert!(app.game.launch.as_ref().unwrap().choice.is_some());
    }
}

#[test]
fn a_question_only_its_host_shows_sends_the_person_there() {
    let mut app = app();
    refused(&mut app, "den");
    let record = json!({"id": "q", "revision": 1, "created": 1, "hold": false, "mine": true,
                        "game": HADES, "locked": "Den"});
    lists(
        &mut app,
        "den",
        Some(Want::Refused(HADES.into())),
        vec![record],
    );
    assert!(app.route.modal.is_empty() && app.game.launch.is_none());
    assert_eq!(app.banners.visible()[0].message, "Continue on Den");
    assert_eq!(app.needs_you, 0);
}

#[test]
fn the_items_are_reached_stepped_and_typed() {
    let mut app = app();
    let mut ask = served("q", None, "window", yes_no());
    ask["question"]["items"] = json!([
        {"id": "name", "label": "Name", "kind": "text", "default": "Home", "max_len": 32},
        {"id": "size", "label": "Size", "kind": "choice", "default": "s",
         "options": [{"value": "s", "label": "Small"}, {"value": "l", "label": "Large"}]},
    ]);
    lists(&mut app, "local", None, vec![ask]);
    assert_eq!(focused(&app), "dialog:answer1");
    nav(&mut app, "up");
    assert_eq!(focused(&app), "dialog:item:1");
    nav(&mut app, "right");
    nav(&mut app, "up");
    assert_eq!(focused(&app), "dialog:item:0");
    // A opens the keyboard over the text.
    nav(&mut app, "confirm");
    assert!(app.typing.is_some());
    let _ = app.update(Message::Osk(crate::osk::Key::Char('s')));
    nav(&mut app, "back");
    assert!(title(&app).is_some(), "B closed only the keyboard");
    let Some(Dialog::Question(w)) = &app.dialogs.open else {
        unreachable!()
    };
    let window = w.clone();
    let sent = app
        .asks
        .answer(&id("local", "q"), "yes", Some(&window), app.language);
    let values = &sent.unwrap().payload["values"];
    assert_eq!(*values, json!({"name": "Homes", "size": "l"}));
}

#[test]
fn a_clicked_desktop_notification_opens_its_question() {
    use crate::state::notices::Then as Notice;
    use crate::views::notifications::Msg as Notices;
    let mut app = app();
    let clicked = mygs_bridge::cli::Command::Notification("n1".into());
    let _ = app.update(Message::Forwarded(clicked));
    let list = json!({"notifications": [{"id": "n1", "key": "ask:q", "kind": "needs_owner",
        "title": "Sample question", "body": "", "resolved": false,
        "action": {"kind": "ask", "target": "q"}}]});
    let then = Notice::Requested(app.notices.request_generation);
    let _ = app.update(Message::Notifications(Notices::Reply(then, Ok(list))));
    lists(
        &mut app,
        "local",
        None,
        vec![served("q", None, "toast", yes_no())],
    );
    assert_eq!(title(&app), Some("Sample question"));
}

/// The other tests hand the app a reply; this one proves what the bridge gives it: a refusal
/// keeps its code on the control socket and on a host's routes.
#[test]
fn refusals_keep_their_code_through_the_real_bridge() {
    use crate::views::settings::bridge_tests::{host_socket, in_own_process};
    use std::sync::{Arc, Mutex};
    if !in_own_process() {
        return;
    }
    const ASK: &str = "0a1b2c3d-0000-4000-8000-000000000001";
    let next = Arc::new(Mutex::new((0_u16, Value::Null)));
    let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
    for socket in ["control.sock", "api.sock"] {
        let (next, seen) = (next.clone(), seen.clone());
        host_socket(socket, move |request| {
            seen.lock().unwrap().push(request);
            let (status, body) = next.lock().unwrap().clone();
            // The control socket answers 200 whatever it refuses.
            (
                if socket == "control.sock" {
                    200
                } else {
                    status
                },
                body,
            )
        });
    }
    let tokio = tokio::runtime::Runtime::new().unwrap();
    // A paired host's request goes to this process's own API socket instead.
    let call = |request: Request, status: u16, body: Value| {
        *next.lock().unwrap() = (status, body);
        let mut payload = request.payload;
        if request.op == "feature" {
            payload["hostId"] = json!("local");
        }
        tokio.block_on(bridge::call(request.op, payload))
    };
    for host in ["local", "den"] {
        for (status, code, category, closes) in [
            (409, "ask-answered", "conflict", true),
            (410, "ask-unknown", "internal", true),
            (409, "ask-changed", "conflict", false),
            (409, "action-failed", "conflict", false),
            (403, "own-request", "unsupported", false),
            (403, "remote-install-off", "unsupported", false),
            (403, "remote-uninstall-off", "unsupported", false),
            (409, "choice-not-offered", "internal", false),
            (409, "value-invalid", "internal", false),
            (500, "storage", "storage", false),
        ] {
            let mut app = app();
            let ask = named(
                served(ASK, Some(HADES), "window", yes_no()),
                "runtime-missing",
            );
            let body = json!({"ok": true, "asks": [ask]});
            let list = call(app.asks.list(host, None, app.language), 200, body);
            let (name, epoch, want) = (host.to_owned(), 0, Some(Want::Refused(HADES.into())));
            let host = name.clone();
            reply(&mut app, Then::Listed { host, epoch, want }, list);
            assert_eq!(title(&app), Some("Sample question"));
            let Some(Dialog::Question(w)) = &app.dialogs.open else {
                unreachable!()
            };
            let (ask, window) = (w.ask.id.clone(), w.clone());
            let request = app.asks.answer(&ask, "no", Some(&window), app.language);
            let refusal = json!({"ok": false, "message": "words nobody reads",
                "error": {"code": code, "category": category, "message": "words nobody reads"}});
            let refused = call(request.unwrap(), status, refusal);
            answered(&mut app, &name, ASK, refused);
            assert_eq!(app.route.modal.is_empty(), closes, "{name} {code}");
            let words = (!closes).then(|| asks::refusal(app.language, code));
            assert_eq!(app.dialogs.error, words, "{name} {code}");
        }
    }
    let sent = seen.lock().unwrap();
    let answer = sent.iter().find(|r| r["type"] == "ask.answer").unwrap();
    assert_eq!(
        (&answer["revision"], &answer["choice"]),
        (&json!(1), &json!("no"))
    );
    let answer = sent.iter().find(|r| r["method"] == "POST").unwrap();
    assert_eq!(answer["path"], format!("/mygs/v1/asks/{ASK}/answer"));
    drop(sent);
    // A host from before questions.
    for (status, body) in [
        (404, json!({"error": "not-found"})),
        (400, json!({"error": "bad-request"})),
    ] {
        let mut app = app();
        refused(&mut app, "den");
        let list = call(app.asks.list("den", None, app.language), status, body);
        assert!(list.is_err());
        let (host, epoch) = ("den".to_owned(), 0);
        let want = Some(Want::Refused(HADES.into()));
        reply(&mut app, Then::Listed { host, epoch, want }, list);
        let choice = app.game.launch.as_ref().unwrap().choice.as_ref().unwrap();
        assert_eq!(choice.title, "Proton 9 is missing");
    }
}

/// Hades' extension may ask before Play.
fn asking(app: &mut App) {
    for game in app.library.games.iter_mut().filter(|g| g.id == HADES) {
        game.raw["asks"] = json!(true);
    }
}

fn play(app: &mut App, host: &str) {
    open_page(app, format!("{host}:{HADES}"));
    let _ = app.update(Message::Game(GameMsg::Press("game:play".into())));
}

pub(super) fn before() -> Value {
    let mut ask = fixture()["asks"][0].clone();
    ask["game"] = json!(HADES);
    ask
}

#[test]
fn play_goes_on_after_b_and_after_a_failed_ask() {
    let mut app = app();
    asking(&mut app);
    let count = starts();
    play(&mut app, "local");
    assert_eq!(starts(), count, "it waits for the question");
    reply(&mut app, Then::Launch(1), Ok(json!({"ask": before()})));
    assert_eq!(title(&app), Some("Download extra files?"));
    assert_eq!(focused(&app), "dialog:answer0", "No");
    assert_eq!(starts(), count);
    nav(&mut app, "back");
    assert_eq!(starts(), count + 1);
    assert_eq!(app.needs_you, 1, "the question waits in the list");
    for result in [
        Ok(json!({})),
        Ok(json!({"ask": {"id": "broken"}})),
        Err(json!({"code": "storage"})),
    ] {
        let mut app = self::app();
        asking(&mut app);
        let count = starts();
        play(&mut app, "local");
        reply(&mut app, Then::Launch(1), result);
        assert_eq!(starts(), count + 1);
        assert!(app.route.modal.is_empty());
    }
}

#[test]
fn play_goes_on_after_the_answer_and_its_follow_up() {
    let mut app = app();
    asking(&mut app);
    let count = starts();
    play(&mut app, "local");
    reply(&mut app, Then::Launch(1), Ok(json!({"ask": before()})));
    let id = before()["id"].as_str().unwrap().to_owned();
    press(&mut app, "dialog:answer0");
    let mut next = before();
    next["revision"] = json!(2);
    next["question"]["title"] = json!("Are you sure?");
    answered(
        &mut app,
        "local",
        &id,
        Ok(json!({"done": "answered", "next": next})),
    );
    assert_eq!(title(&app), Some("Are you sure?"));
    assert_eq!(starts(), count);
    press(&mut app, "dialog:answer1");
    answered(
        &mut app,
        "local",
        &id,
        Ok(json!({"done": "job", "job": "j1"})),
    );
    assert!(app.route.modal.is_empty());
    assert_eq!(starts(), count + 1);
}

#[test]
fn play_starts_when_the_ask_takes_too_long_and_a_late_reply_changes_nothing() {
    let mut app = app();
    asking(&mut app);
    let count = starts();
    play(&mut app, "local");
    let _ = app.update(Message::Asks(Msg::LaunchLimit(1)));
    assert_eq!(starts(), count + 1);
    reply(&mut app, Then::Launch(1), Ok(json!({"ask": before()})));
    assert!(app.route.modal.is_empty() && app.banners.items.is_empty());
    // The host lists it: a toast when the game is over, never a window.
    lists(&mut app, "local", None, vec![before()]);
    assert_eq!(title(&app), None);
    assert_eq!(app.banners.visible().len(), 1);
    assert_eq!(starts(), count + 1);
    // The limit does not end a question on screen.
    let mut app = self::app();
    asking(&mut app);
    play(&mut app, "local");
    reply(&mut app, Then::Launch(1), Ok(json!({"ask": before()})));
    let count = starts();
    let _ = app.update(Message::Asks(Msg::LaunchLimit(1)));
    assert!(title(&app).is_some());
    assert_eq!(starts(), count);
}

#[test]
fn a_double_press_plays_once_with_what_was_pressed() {
    let mut app = app();
    asking(&mut app);
    game_view::GAME_CALLS.with_borrow_mut(Vec::clear);
    play(&mut app, "den");
    play(&mut app, "den");
    reply(&mut app, Then::Launch(2), Ok(json!({})));
    assert_eq!(starts(), 0, "there was one press");
    reply(&mut app, Then::Launch(1), Ok(json!({})));
    reply(&mut app, Then::Launch(1), Ok(json!({})));
    let _ = app.update(Message::Asks(Msg::LaunchLimit(1)));
    assert_eq!(starts(), 1);
    let sent = game_view::GAME_CALLS.with_borrow(|calls| calls.last().unwrap().1.clone());
    assert_eq!(
        (&sent["hostId"], &sent["gameId"]),
        (&json!("den"), &json!(HADES))
    );
}

#[test]
fn a_list_from_before_the_question_neither_closes_it_nor_starts_the_game() {
    let mut app = app();
    asking(&mut app);
    lists(
        &mut app,
        "local",
        None,
        vec![served("other", None, "toast", yes_no())],
    );
    let list = app.asks.list("local", None, app.language).then;
    play(&mut app, "local");
    let count = starts();
    // The poll that already has it waits for this Play's own reply.
    lists(&mut app, "local", None, vec![before()]);
    assert_eq!(title(&app), None);
    reply(&mut app, Then::Launch(1), Ok(json!({"ask": before()})));
    reply(&mut app, list, Ok(json!({"asks": []})));
    assert!(title(&app).is_some());
    assert_eq!(starts(), count);
}

#[test]
fn a_toast_before_play_does_not_hold_it() {
    for present in ["toast", "toast_open", "hologram"] {
        let mut app = app();
        asking(&mut app);
        let count = starts();
        play(&mut app, "local");
        let ask = served("q", Some(HADES), present, yes_no());
        reply(&mut app, Then::Launch(1), Ok(json!({ "ask": ask })));
        assert_eq!(starts(), count + 1, "{present}");
        assert_eq!((title(&app), app.needs_you), (None, 1));
    }
}

#[test]
fn only_a_start_of_a_game_that_may_ask_is_held() {
    // No `asks`: at once, as before.
    let mut app = app();
    let count = starts();
    play(&mut app, "local");
    assert!(!app.asks.holds_play());
    assert_eq!(starts(), count + 1);
    // Running on Den: Play resumes its stream.
    let mut app = self::app();
    asking(&mut app);
    for game in &mut app.library.games {
        game.raw["running"] = json!(true);
    }
    play(&mut app, "den");
    assert!(!app.asks.holds_play());
    assert_eq!(starts(), count + 2);
}

#[test]
fn every_way_to_play_asks_first() {
    type Way = fn(&mut App);
    let ways: [(&str, Way); 4] = [
        ("shelf and tile menu", |app| {
            let key = format!("local:{HADES}");
            app.route.selected = Some(key.clone());
            let _ = game_view::act(app, &key);
        }),
        ("play link and play again", |app| {
            let _ = game_view::play_copy(app, format!("local:{HADES}"));
        }),
        ("the panel's start button", |app| {
            open_page(app, format!("local:{HADES}"));
            nav(app, "menu");
            let panel = app.panel.as_mut().unwrap();
            panel.tab = crate::state::game_panel::Tab::Source;
            let tab = panel.tab.label().to_lowercase();
            panel.page = json!({"sections": [{"id": "s", "surface": "panel", "tab": tab,
                "items": [{"id": "windowed", "kind": "button", "launch": true}]}]});
            let _ = app.update(Message::Game(GameMsg::Press(
                "panel:source:windowed".into(),
            )));
        }),
        ("variant menu", |app| {
            open_page(app, format!("den:{HADES}"));
            app.game.variants_open = true;
            app.game.variant_menu = Some(format!("local:{HADES}"));
            let _ = app.update(Message::Game(GameMsg::Press("variant-menu:play".into())));
        }),
    ];
    for (name, way) in ways {
        let mut app = app();
        asking(&mut app);
        let count = starts();
        way(&mut app);
        assert!(app.asks.holds_play(), "{name}");
        assert_eq!(starts(), count, "{name}");
        let _ = app.update(Message::Asks(Msg::LaunchLimit(1)));
        assert_eq!(starts(), count + 1, "{name}");
        let sent = game_view::GAME_CALLS.with_borrow(|calls| calls.last().unwrap().1.clone());
        let variant = json!("windowed");
        assert_eq!(
            sent["launchAction"] == variant,
            name.contains("panel"),
            "{name}"
        );
    }
}

#[test]
fn an_unrelated_question_never_hides_a_refusal() {
    let mut app = app();
    refused(&mut app, "local");
    let other = served("q", Some(HADES), "toast_open", yes_no());
    lists(
        &mut app,
        "local",
        Some(Want::Refused(HADES.into())),
        vec![other],
    );
    assert_eq!(title(&app), None);
    let choice = app.game.launch.as_ref().unwrap().choice.as_ref().unwrap();
    assert_eq!(choice.title, "Proton 9 is missing");
}

#[test]
fn only_the_device_that_pressed_play_plays_after_the_answer() {
    use crate::state::asks::testing::elsewhere;
    let mut app = app();
    let ask = served("q", Some(HADES), "toast", yes_no());
    lists(
        &mut app,
        "local",
        None,
        vec![elsewhere(ask, "runtime-missing")],
    );
    let count = starts();
    let _ = app.update(Message::BannerAct("ask-local-q".into(), 0));
    let play = json!({"done": "default", "then": "play"});
    answered(&mut app, "local", "q", Ok(play));
    assert_eq!(starts(), count);
    assert!(app.route.selected.is_none() && app.banners.items.is_empty());
}

#[test]
fn a_long_answer_shows_it_works_and_b_leaves_it() {
    let mut app = app();
    lists(
        &mut app,
        "local",
        None,
        vec![served("q", None, "window", yes_no())],
    );
    press(&mut app, "dialog:answer1");
    let labels = crate::accessibility::tests::labels(&app);
    assert!(labels.iter().any(|l| l == "Working…"), "{labels:?}");
    nav(&mut app, "back");
    assert!(app.route.modal.is_empty() && answering(&app));
    // Another question is answered meanwhile.
    let asks = ["q", "a"].map(|q| served(q, None, "toast", yes_no()));
    lists(&mut app, "local", None, asks.to_vec());
    let _ = app.update(Message::BannerAct("ask-local-a".into(), 0));
    assert!(app.asks.answering(&id("local", "a")));
    // The answer comes with nothing of it on screen.
    answered(&mut app, "local", "q", Ok(json!({"done": "upload-failed"})));
    let said = "Upload failed. Try again or delete the saves.";
    assert!(app.banners.items.iter().any(|t| t.message == said));
}

#[test]
fn an_answer_that_was_lost_leaves_the_question_to_show_again() {
    let mut app = app();
    lists(
        &mut app,
        "local",
        None,
        vec![served("q", None, "window", yes_no())],
    );
    press(&mut app, "dialog:answer1");
    answered(
        &mut app,
        "local",
        "q",
        Err(json!("local service timed out")),
    );
    // The host is still busy with it.
    let busy = Err(json!({"code": "ask-answered"}));
    reply(&mut app, Then::Read(id("local", "q")), busy);
    assert!(app.route.modal.is_empty());
    // Its upload failed later: the same question is open again.
    let mut again = served("q", None, "window", yes_no());
    again["revision"] = json!(3);
    lists(&mut app, "local", None, vec![again]);
    assert_eq!(title(&app), None);
    assert_eq!(app.banners.visible().len(), 1);
}

#[test]
fn b_closes_the_layer_on_top_of_the_panel_first() {
    use crate::views::devices::Msg as Devices;
    let mut app = app();
    open_page(&mut app, format!("local:{HADES}"));
    nav(&mut app, "menu");
    assert!(app.panel.is_some());
    let before = focused(&app).to_owned();
    nav(&mut app, "notifications");
    assert!(notifications_view::open(&app));
    nav(&mut app, "back");
    assert!(app.route.modal.is_empty() && app.panel.is_some());
    assert_eq!(focused(&app), before);
    let status = json!({"me": {"id": "me", "name": "GamingPc"},
        "group": {"id": "g", "name": "Home", "members": []}, "outgoing": null,
        "incoming": [{"request": "r1", "name": "OPPO", "kind": "phone",
                      "choices": [17, 42, 88], "expires_in": 100}]});
    let _ = app.update(Message::Devices(Devices::Status(Ok(status))));
    let _ = crate::views::devices::open_join(&mut app, "r1".into());
    assert_eq!(app.route.modal, "join-request");
    nav(&mut app, "right");
    assert_eq!(focused(&app), "join:pick:1");
    nav(&mut app, "back");
    assert!(app.route.modal.is_empty() && app.panel.is_some());
    assert_eq!(focused(&app), before);
    nav(&mut app, "back");
    assert!(app.panel.is_none());
    // Over the Variants sheet too.
    app.game.variants_open = true;
    nav(&mut app, "notifications");
    nav(&mut app, "back");
    assert!(app.route.modal.is_empty() && app.game.variants_open);
}

#[test]
fn enter_answers_once_focus_left_the_text_field() {
    let mut app = app();
    let mut ask = served("q", None, "window", yes_no());
    ask["question"]["items"] =
        json!([{"id": "name", "label": "Name", "kind": "text", "default": "Home"}]);
    lists(&mut app, "local", None, vec![ask]);
    nav(&mut app, "up");
    assert_eq!(focused(&app), "dialog:item:0");
    let _ = app.update(SUBMIT);
    assert!(!answering(&app), "Enter in the field answers nothing");
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "down"));
    let on = focused(&app).to_owned();
    assert!(on.starts_with("dialog:answer"), "{on}");
    let _ = app.update(SUBMIT);
    assert!(answering(&app));
    assert_eq!(focused(&app), on);
}

#[test]
fn a_started_uninstall_asks_while_the_host_is_busy_but_not_while_this_app_plays() {
    let ask = || {
        let mut ask = served("q", Some(HADES), "window", erase());
        ask["hold"] = json!(true);
        named(ask, "saves-no-cloud")
    };
    let want = || Some(Want::Uninstalled(HADES.into()));
    let mut app = app();
    uninstall(&mut app, "local");
    lists(&mut app, "local", want(), vec![ask()]);
    assert!(title(&app).is_some());
    let mut app = self::app();
    uninstall(&mut app, "local");
    let playing = Ok(json!({"local_game_running": true}));
    let _ = app.update(Message::Game(GameMsg::Reply(Game::HostStatus, playing)));
    lists(&mut app, "local", want(), vec![ask()]);
    assert!(title(&app).is_none() && app.banners.visible().is_empty());
    assert_eq!(app.needs_you, 1);
}

/// Play on this device's Hades, held for its question.
fn held(question: bool) -> App {
    let mut app = app();
    asking(&mut app);
    game_view::GAME_CALLS.with_borrow_mut(Vec::clear);
    play(&mut app, "local");
    if question {
        reply(&mut app, Then::Launch(1), Ok(json!({"ask": before()})));
        assert!(title(&app).is_some());
    }
    assert!(app.asks.holds_play());
    app
}

fn limit(app: &mut App) {
    let _ = app.update(Message::Asks(Msg::LaunchLimit(1)));
}

/// The held Play is gone, nothing was sent and the page can play again.
fn dropped(app: &App) {
    assert_eq!(starts(), 0);
    assert!(!app.asks.holds_play() && !app.game.busy && app.game.launch.is_none());
}

fn playing(app: &mut App, on: bool) {
    let status = Ok(json!({"local_game_running": on}));
    let _ = app.update(Message::Game(GameMsg::Reply(Game::HostStatus, status)));
    assert_eq!(app.playing, on);
}

#[test]
fn a_held_play_never_starts_beside_a_game_that_is_played() {
    let mut app = held(false);
    playing(&mut app, true);
    limit(&mut app);
    dropped(&app);
    playing(&mut app, false);
    limit(&mut app);
    dropped(&app);
    // With its question on screen, which stays in the list.
    let mut app = held(true);
    playing(&mut app, true);
    nav(&mut app, "back");
    dropped(&app);
    assert_eq!(app.needs_you, 1);
}

#[test]
fn another_game_started_meanwhile_takes_the_held_plays_place() {
    for question in [false, true] {
        let mut app = held(question);
        let tunic = "b".repeat(64);
        let link = format!("mygs://play?host=local&source=epic&game={tunic}");
        let link = mygs_bridge::cli::Command::Play(link);
        let _ = app.update(Message::Forwarded(link));
        assert!(title(&app).is_none() && !app.asks.holds_play());
        limit(&mut app);
        nav(&mut app, "down");
        assert_eq!(starts(), 1, "question on screen: {question}");
        let sent = game_view::GAME_CALLS.with_borrow(|calls| calls.last().unwrap().1.clone());
        assert_eq!(sent["gameId"], tunic);
    }
}

#[test]
fn closing_the_app_drops_a_held_play_even_when_it_stays_open() {
    let mut app = held(false);
    let _ = app.update(Message::CloseRequested);
    // Something kept it open.
    let kept = Err(json!({"code": "management-active"}));
    let _ = app.update(Message::Exited(kept));
    limit(&mut app);
    dropped(&app);
}

#[test]
fn a_held_play_does_not_start_behind_the_question_to_exit() {
    let mut app = held(true);
    dialogs::open(&mut app, Dialog::ExitMygs);
    let _ = app.update(Message::Tick(std::time::Instant::now()));
    dropped(&app);
}

#[test]
fn a_page_opened_meanwhile_still_plays_once() {
    for page in [Some(format!("local:{}", "b".repeat(64))), None] {
        let mut app = held(false);
        match page {
            Some(page) => open_page(&mut app, page),
            None => nav(&mut app, "back"),
        }
        assert_ne!(app.route.selected, Some(format!("local:{HADES}")));
        limit(&mut app);
        limit(&mut app);
        assert_eq!(starts(), 1);
        let sent = game_view::GAME_CALLS.with_borrow(|calls| calls.last().unwrap().1.clone());
        assert_eq!(sent["gameId"], HADES);
    }
}

#[test]
fn a_question_answered_on_another_device_plays_only_in_front_of_the_person() {
    for focused in [true, false] {
        let mut app = held(true);
        app.focused = focused;
        lists(&mut app, "local", None, vec![]);
        assert!(app.route.modal.is_empty());
        if focused {
            lists(&mut app, "local", None, vec![]);
            assert_eq!(starts(), 1, "once");
        } else {
            dropped(&app);
        }
    }
}

#[test]
fn losing_focus_alone_drops_nothing() {
    let mut app = held(false);
    app.focused = false;
    limit(&mut app);
    assert_eq!(starts(), 1);
    let mut app = held(true);
    app.focused = false;
    nav(&mut app, "back");
    assert_eq!(starts(), 1);
}

#[test]
fn an_answer_presses_play_again_only_from_its_window() {
    for (meanwhile, plays) in [("a game is played", 0), ("B", 0), ("nothing", 1)] {
        let mut app = app();
        refused(&mut app, "local");
        let want = Some(Want::Refused(HADES.into()));
        lists(&mut app, "local", want, vec![missing()]);
        press(&mut app, "dialog:answer0");
        game_view::GAME_CALLS.with_borrow_mut(Vec::clear);
        match meanwhile {
            "a game is played" => playing(&mut app, true),
            "B" => nav(&mut app, "back"),
            _ => {}
        }
        let play = json!({"done": "default", "then": "play"});
        answered(&mut app, "local", "q", Ok(play));
        assert_eq!(starts(), plays, "{meanwhile}");
    }
}

/// The first key or pad press after the mouse shows the default and answers nothing.
#[test]
fn a_resting_pointer_answers_no_question() {
    for mode in [InputMode::Keyboard, InputMode::Controller] {
        for action in ["confirm", "down", "tab"] {
            let mut app = app();
            let _ = app.update(Message::Input(InputMode::Mouse));
            let ask = served("q", None, "window", erase());
            lists(&mut app, "local", None, vec![ask]);
            assert!(title(&app).is_some());
            let _ = app.update(Message::Hover("dialog:answer0".into()));
            let _ = app.update(Message::Navigate(mode, action));
            assert!(!answering(&app) && title(&app).is_some(), "{action}");
            assert_eq!(focused(&app), "dialog:answer1", "{action}");
            assert!(crate::views::library::lit(&app, "dialog:answer1"));
        }
    }
}

#[test]
fn a_question_that_opens_or_changes_forgets_the_pointer() {
    let mut app = app();
    let _ = app.update(Message::Input(InputMode::Mouse));
    let _ = app.update(Message::Hover("dialog:answer0".into()));
    let ask = served("q", None, "window", erase());
    lists(&mut app, "local", None, vec![ask]);
    assert!(app.input.hovered.is_none(), "opened");
    let _ = app.update(Message::Hover("dialog:answer0".into()));
    let other = json!([{"id": "wipe", "label": "Wipe", "role": "danger"},
                       {"id": "stay", "label": "Stay", "role": "safe", "default": true}]);
    let ask = served("q", None, "window", other);
    lists(&mut app, "local", None, vec![ask]);
    assert!(app.input.hovered.is_none(), "changed");
}

/// On its card in the list too: the press shows the answer it would give.
#[test]
fn a_resting_pointer_answers_no_card() {
    let mut app = app();
    let ask = served("q", None, "toast", yes_no());
    lists(&mut app, "local", None, vec![ask]);
    nav(&mut app, "notifications");
    let entry = focused(&app).to_owned();
    assert!(entry.starts_with("notif:"), "{entry}");
    let _ = app.update(Message::Input(InputMode::Mouse));
    let _ = app.update(Message::Hover(entry.clone()));
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "confirm"));
    assert!(!answering(&app));
    assert_eq!(focused(&app), entry);
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "confirm"));
    assert!(answering(&app));
}
