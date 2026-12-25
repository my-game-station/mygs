use super::*;
use crate::state::settings_pages::Then as PageThen;
use crate::test_support::paint;

const WARNING: &str = "Not certified by MyGS. It could be risky.";
const RECOMPS: &str = "0123456789ab";

fn source(id: &str, name: &str) -> Value {
    json!({"id": id, "url": "https://example.org/index.json", "name": name, "publisher": "MyGS",
           "fingerprint": "3f1c 88ab 09de 4471", "certified": true, "accepted": true,
           "broken": null, "refreshed_unix": 1, "count": 30})
}

/// The shipped source and the owner's own, as the host lists them.
fn two() -> Vec<Value> {
    let mut own = source("mygs-extensions", "MyGS Add-ons");
    own["built_in"] = json!(true);
    own["enabled"] = json!(true);
    own["failing"] = json!(null);
    vec![own, source(RECOMPS, "RecompGS")]
}

fn page(app: &mut App, then: PageThen, reply: Value) {
    let msg = Msg::Reply(Then::Page(then), Ok(reply));
    let _ = app.update(Message::Settings(msg));
}

fn pad(app: &mut App, action: &'static str) {
    let _ = app.update(Message::Pad(action, "xbox"));
}

fn at(app: &App) -> &str {
    let key = app.focus.focused.as_deref().unwrap_or_default();
    key.strip_prefix(pages::PAGE).unwrap_or(key)
}

fn says(app: &App, words: &str) -> bool {
    crate::accessibility::tests::labels(app)
        .iter()
        .any(|w| w == words)
}

fn app(sources: Vec<Value>) -> App {
    let mut app = App::default();
    app.window_size = iced::Size::new(1280., 820.);
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"view": "grid", "favorites": [], "hidden": [], "language": "en"},
        "profiles": [], "localAvailable": true,
    }))));
    let _ = app.update(Message::Open(Section::Settings));
    app.input.mode = InputMode::Controller;
    let _ = choose(&mut app, "Extensions");
    let reply = json!({"ok": true, "sources": sources});
    page(&mut app, PageThen::Loaded("Sources"), reply);
    app
}

/// The add dialog after the host read the source.
fn added(certified: bool) -> App {
    let mut app = app(two());
    app.focus.focus(ADD);
    pad(&mut app, "confirm");
    let mut new = source("new", "Someone's list");
    new["certified"] = json!(certified);
    new["accepted"] = json!(certified);
    let mut reply = json!({"ok": true, "source": new});
    if !certified {
        reply["warning"] = json!(WARNING);
    }
    let epoch = app.settings_page.dialog_epoch;
    let msg = Msg::Dialog(epoch, "extensions.sources.add", Ok(reply));
    let _ = app.update(Message::Settings(msg));
    app
}

fn has_installed(app: &mut App) {
    app.focus.focus(pages::key(&format!("{END}{RECOMPS}")));
    pad(app, "confirm");
    page(
        app,
        PageThen::ExtSourceRemoved,
        json!({"ok": false, "code": "source-has-installed", "error": "source-has-installed",
               "installed": [{"id": "longshot", "name": "Longshot"},
                             {"id": "egg-of-time", "name": "Egg of Time"}]}),
    );
}

#[test]
fn the_page_lists_each_source_and_the_pad_reaches_both_controls() {
    let mut app = app(two());
    assert_eq!(at(&app), "xsrc:refresh:mygs-extensions");
    assert!(says(&app, "MyGS Add-ons") && says(&app, "RecompGS"));
    // The key's fingerprint is only in the window that adds a source.
    let who = "Certified by MyGS · MyGS";
    assert!(says(&app, who));
    assert!(says(&app, "Turn off") && says(&app, "Remove"));
    pad(&mut app, "right");
    assert_eq!(at(&app), "xsrc:end:mygs-extensions");
    pad(&mut app, "down");
    assert_eq!(at(&app), format!("{END}{RECOMPS}"), "the column stays");
    pad(&mut app, "left");
    pad(&mut app, "down");
    assert_eq!(at(&app), "xsrc:add");
    pad(&mut app, "up");
    assert_eq!(at(&app), format!("{REFRESH}{RECOMPS}"));
}

#[test]
fn the_built_in_source_turns_off_without_a_question_and_failing_is_quiet() {
    let mut sources = two();
    sources[0]["failing"] = json!("source-unreachable");
    let mut app = app(sources);
    assert!(says(&app, "Not updated"));
    assert!(!says(&app, "The source could not be reached"));
    pad(&mut app, "right");
    pad(&mut app, "confirm");
    assert!(app.route.modal.is_empty(), "no confirmation");
    let mut sources = two();
    sources[0]["enabled"] = json!(false);
    page(
        &mut app,
        PageThen::Loaded("Sources"),
        json!({"ok": true, "sources": sources}),
    );
    assert!(says(&app, "Turn on") && says(&app, "Off"));
    assert!(!says(&app, "Not accepted"));
    assert_eq!(at(&app), "xsrc:end:mygs-extensions", "focus stays");
}

/// Seven days unreachable is `broken`; the row says why, in both languages.
#[test]
fn a_source_broken_as_unreachable_keeps_its_words() {
    let mut sources = two();
    sources[1]["broken"] = json!("source-unreachable");
    let mut app = app(sources);
    assert!(says(&app, "The source could not be reached"));
    assert!(!says(&app, "Not updated"));
    app.language = Language::Ar;
    assert!(says(&app, "تعذّر الوصول إلى المصدر"));
}

/// Accept comes where Check stood: a second click on it accepts nothing, and Cancel works at once.
#[test]
fn a_quick_second_click_after_check_accepts_no_source() {
    let start = std::time::Instant::now();
    let send = |app: &mut App, message, after| {
        let at = start + std::time::Duration::from_millis(after);
        let _ = app.update_at(message, Some(at));
    };
    let click = |key: &str| Message::Window(key.into());
    let sent = |op| dialogs::SENT.with(|sent| sent.borrow().iter().any(|(sent, _)| *sent == op));
    for key in [OK, CANCEL] {
        dialogs::SENT.with(|sent| sent.borrow_mut().clear());
        let mut app = app(two());
        app.focus.focus(ADD);
        send(&mut app, Message::Pad("confirm", "xbox"), 0);
        send(&mut app, click(OK), 1000);
        assert!(sent("extensions.sources.add"));
        let mut new = source("new", "Someone's list");
        new["certified"] = json!(false);
        new["accepted"] = json!(false);
        let read = Ok(json!({"ok": true, "source": new, "warning": WARNING}));
        let epoch = app.settings_page.dialog_epoch;
        let read = Msg::Dialog(epoch, "extensions.sources.add", read);
        send(&mut app, Message::Settings(read), 1100);
        assert!(sources(&app).pending().is_some());
        // The window's own guard is off: this is the one all windows have.
        app.settings_page.offered = None;
        send(&mut app, click(key), 1200);
        assert!(!sent("extensions.sources.accept"), "{key}");
        assert_eq!(app.route.modal.is_empty(), key == CANCEL);
        if key == OK {
            send(&mut app, click(OK), 1500);
            assert!(sent("extensions.sources.accept"));
        }
    }
}

#[test]
fn an_uncertified_source_shows_the_warning_verbatim_and_cancel_removes_it() {
    let mut app = added(false);
    for words in [
        WARNING,
        "Fingerprint: 3f1c 88ab 09de 4471",
        "Publisher: MyGS",
    ] {
        assert!(says(&app, words), "{words}");
    }
    assert_eq!(at(&app), CANCEL, "the safe choice");
    assert_eq!(sources(&app).pending().as_deref(), Some("new"));
    assert!(dialogs::close(&mut app));
    let sent = &app.settings_page.pending_order;
    assert_eq!(sent[0].op, "extensions.sources.remove");
    assert_eq!(sent[0].payload, json!({"source": "new"}));

    let mut app = added(false);
    // A second click on Check accepts nothing; a click after a moment does.
    let _ = app.update(Message::Settings(Msg::Press(OK.into())));
    assert!(!app.settings_page.dialog_busy && at(&app) == CANCEL);
    let later = std::time::Duration::from_millis(400);
    app.settings_page.offered = app.settings_page.offered.map(|at| at - later);
    pad(&mut app, "right");
    pad(&mut app, "confirm");
    assert!(app.settings_page.dialog_busy);
    let epoch = app.settings_page.dialog_epoch;
    let accepted = Msg::Dialog(epoch, "extensions.sources.accept", Ok(json!({"ok": true})));
    let _ = update(&mut app, accepted);
    assert!(app.route.modal.is_empty() && sources(&app).added.is_none());
    assert!(
        app.settings_page.pending_order.is_empty(),
        "nothing removed"
    );
    // A certified one has nothing to accept.
    let app = added(true);
    assert!(!says(&app, WARNING) && !says(&app, "Accept") && says(&app, "Done"));
}

#[test]
fn a_refused_address_is_worded_and_the_field_stays() {
    let mut app = app(two());
    app.focus.focus(ADD);
    pad(&mut app, "confirm");
    assert_eq!(at(&app), FIRST);
    let epoch = app.settings_page.dialog_epoch;
    let refused = json!({"ok": false, "code": "source-url-invalid", "error": "source-url-invalid"});
    let msg = Msg::Dialog(epoch, "extensions.sources.add", Ok(refused));
    let _ = app.update(Message::Settings(msg));
    assert!(says(&app, "Enter an https address"));
    assert_eq!(crate::views::window::keys(&app)[0], FIRST);
}

#[test]
fn removing_a_source_lists_what_is_installed_and_removes_the_picks_first() {
    let mut app = app(two());
    has_installed(&mut app);
    assert!(says(&app, "Remove RecompGS?"));
    assert!(says(&app, "Longshot") && says(&app, "Egg of Time"));
    assert_eq!(at(&app), CANCEL, "it opened by itself");
    pad(&mut app, "up");
    pad(&mut app, "confirm");
    app.focus.focus(OK);
    pad(&mut app, "confirm");
    // The extension's own removal, with its saves question.
    assert!(says(&app, "Remove Egg of Time?") && says(&app, "Remove with data"));
    let epoch = app.settings_page.dialog_epoch;
    let gone = Msg::Dialog(epoch, "extensions.remove", Ok(json!({"ok": true})));
    let _ = app.update(Message::Settings(gone));
    assert!(app.route.modal.is_empty(), "the source goes next");
    assert!(sources(&app).removal.is_some());
    page(&mut app, PageThen::ExtSourceRemoved, json!({"ok": true}));
    page(
        &mut app,
        PageThen::Loaded("Sources"),
        json!({"ok": true, "sources": [two()[0]]}),
    );
    assert!(sources(&app).removal.is_none());
    assert_eq!(at(&app), "xsrc:add", "focus leaves the row that went");
    // Cancel keeps everything.
    let mut app = self::app(two());
    has_installed(&mut app);
    pad(&mut app, "back");
    assert!(app.route.modal.is_empty() && sources(&app).removal.is_none());
    assert_eq!(at(&app), format!("{END}{RECOMPS}"));
}

#[test]
fn a_second_press_on_remove_sends_nothing_and_no_window_stays_without_its_list() {
    let mut app = app(two());
    let end = format!("{END}{RECOMPS}");
    let pages = &mut app.settings_page.pages;
    assert_eq!(pages.press("Extensions", &end).len(), 1);
    assert!(pages.press("Extensions", &end).is_empty(), "one is asked");
    has_installed(&mut app);
    assert!(!app.route.modal.is_empty() && sheet(&app, &pages::key(&end)).is_some());
    app.settings_page.pages.ext_sources.removal = None;
    let _ = app.update(Message::RestoreOpener);
    assert!(app.route.modal.is_empty(), "nothing to show, nothing open");
}

#[test]
fn a_removal_ends_when_another_window_takes_the_place_of_its_list() {
    let mut app = app(two());
    has_installed(&mut app);
    assert!(sources(&app).removal.is_some());
    let unsaved = Ok(crate::state::exit::ExitOutcome::Unsaved);
    let _ = app.update(Message::Exited(unsaved));
    assert_eq!(app.route.modal, "unsaved-exit");
    let _ = app.update(Message::Window("dialog:stay".into()));
    assert!(app.route.modal.is_empty() && sources(&app).removal.is_none());
    let end = format!("{END}{RECOMPS}");
    let again = app.settings_page.pages.press("Extensions", &end);
    assert_eq!(again.len(), 1, "Remove works again");
    // While the host is asked, no window is up and the removal goes on.
    let _ = app.update(Message::RestoreOpener);
    assert!(sources(&app).removal.is_some());
}

#[test]
fn a_source_that_arrives_after_the_add_dialog_closed_is_removed() {
    let mut app = app(two());
    app.focus.focus(ADD);
    pad(&mut app, "confirm");
    let epoch = app.settings_page.dialog_epoch;
    pad(&mut app, "back");
    assert!(app.route.modal.is_empty());
    let mut new = source("new", "Someone's list");
    new["accepted"] = json!(false);
    let late = Ok(json!({"ok": true, "source": new, "warning": WARNING}));
    let _ = reply(&mut app, epoch, "extensions.sources.add", &late);
    let sent = &app.settings_page.pending_order;
    assert_eq!(sent[0].op, "extensions.sources.remove");
    assert_eq!(sent[0].payload, json!({"source": "new"}));
    assert!(sources(&app).added.is_none() && app.route.modal.is_empty());
}

#[test]
fn the_pad_reaches_every_pick_of_a_long_list() {
    let mut app = app(two());
    app.focus.focus(pages::key(&format!("{END}{RECOMPS}")));
    pad(&mut app, "confirm");
    let many: Vec<Value> = (0..20)
        .map(|i| json!({"id": format!("e{i}"), "name": format!("Extension {i}")}))
        .collect();
    let refused = json!({"ok": false, "code": "source-has-installed", "installed": many});
    page(&mut app, PageThen::ExtSourceRemoved, refused);
    for height in [560., 820.] {
        app.window_size.height = height;
        app.focus.focus(format!("{PICK}0"));
        for i in 0..20 {
            assert_eq!(at(&app), format!("{PICK}{i}"));
            pad(&mut app, "down");
        }
        assert_eq!(at(&app), CANCEL);
    }
}

/// Settings › Sources for the owner's review. Run with `MYGS_SNAPSHOTS=<dir>`.
#[test]
#[ignore = "writes PNGs to MYGS_SNAPSHOTS"]
fn sources_snapshots() {
    let dir = std::env::var("MYGS_SNAPSHOTS").expect("set MYGS_SNAPSHOTS");
    std::fs::create_dir_all(&dir).unwrap();
    let shot = |app: &App, name: &str| paint(app, &format!("{dir}/{name}.png"));
    shot(&app(two()), "sources-01-page");
    let mut mixed = two();
    mixed[0]["enabled"] = json!(false);
    mixed[1]["failing"] = json!("source-unreachable");
    let mut broken = source(
        "b",
        "A Source With a Very Long Name That Reaches the Limit of Eighty Characters Here",
    );
    broken["certified"] = json!(false);
    broken["publisher"] = json!("A Publisher With an Equally Long Name That Does Not Fit Either");
    broken["broken"] = json!("key-changed");
    mixed.push(broken);
    let mut states = app(mixed);
    pad(&mut states, "right");
    shot(&states, "sources-02-off-failing-broken");
    let mut form = app(two());
    form.focus.focus(ADD);
    pad(&mut form, "confirm");
    shot(&form, "sources-03-add");
    shot(&added(false), "sources-04-add-confirm-warning");
    shot(&added(true), "sources-05-add-confirm-certified");
    let mut removing = app(two());
    has_installed(&mut removing);
    shot(&removing, "sources-06-remove-installed");
    let mut long = app(two());
    long.focus.focus(pages::key(&format!("{END}{RECOMPS}")));
    pad(&mut long, "confirm");
    let many: Vec<Value> = (0..20)
        .map(|i| json!({"id": i.to_string(), "name": format!("Extension {i}")}))
        .collect();
    page(
        &mut long,
        PageThen::ExtSourceRemoved,
        json!({"ok": false, "code": "source-has-installed", "installed": many}),
    );
    shot(&long, "sources-09-remove-many");
    let _ = long.update(Message::Navigate(InputMode::Controller, "back"));
    let _ = long.update(Message::Open(Section::Downloads));
    let job = json!({"id": "a", "kind": "extension-install", "title": "Longshot 1.0", "updated": 1,
        "order": 1, "phase": {"state": "needs_owner", "category": "integrity", "fix": "raw"},
        "last_error": "integrity", "last_error_code": "release-checksum-mismatch",
        "status": "", "progress": {}, "payload": {"extension": {"id": "longshot", "name": "Longshot", "version": "1.0"}}});
    let _ = long.update(Message::Downloads(crate::views::downloads::Msg::Reply(
        crate::state::downloads::Then::Listed("local".into()),
        Ok(json!({"jobs": [job], "summary": {"bytes_per_second": 0, "active": 1, "free_space": null}})),
    )));
    shot(&long, "downloads-refused-package");
    let mut home = app(two());
    let _ = choose(&mut home, "Extensions");
    page(
        &mut home,
        PageThen::Loaded("Extensions"),
        json!({"ok": true, "extensions": [{"id": "kytyps5", "name": "KytyPS5", "version": "1.2",
               "roles": ["emulator"], "status": "ready"}]}),
    );
    shot(&home, "sources-07-extensions-page");
    let mut arabic = app(two());
    arabic.language = Language::Ar;
    shot(&arabic, "sources-08-arabic");
}
