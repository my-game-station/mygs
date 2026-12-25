//! Test releases: the install sends the release that was shown, each place marks
//! it, and a release that changed is checked again and never installed by itself.
use super::*;
use crate::accessibility::tests::labels;
use crate::state::downloads::{EXTENSION_INSTALL, Then as JobsThen};
use crate::state::settings_pages::Then as Page;
use crate::test_support::paint;
use crate::views::downloads;

const URL: &str = "https://github.com/o/port";
const CHANGED: &str = "This version has changed. Check it again.";
const REVIEW: &str = "job:local:j:review";

fn app() -> App {
    dialogs::SENT.with(|sent| sent.borrow_mut().clear());
    let mut app = App::default();
    app.window_size = iced::Size::new(1280., 820.);
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"language": "en"}, "profiles": [], "localAvailable": true,
    }))));
    let _ = app.update(Message::Open(Section::Settings));
    let _ = choose(&mut app, "Extensions");
    app
}

fn click(app: &mut App, key: &str) {
    let _ = app.update(Message::Settings(Msg::Press(key.into())));
}

fn says(app: &App, words: &str) -> bool {
    labels(app).iter().any(|w| w == words)
}

fn sent() -> Vec<(&'static str, Value)> {
    dialogs::SENT.with(|sent| sent.borrow().clone())
}

fn last() -> (&'static str, Value) {
    sent().pop().unwrap()
}

/// The host's answer to what the dialog sent last, and the owner had the time to read it.
fn answer(app: &mut App, reply: Value) {
    answer_now(app, reply);
    app.settings_page.offered = None;
}

fn answer_now(app: &mut App, reply: Value) {
    let (op, _) = last();
    let epoch = app.settings_page.dialog_epoch;
    let _ = app.update(Message::Settings(Msg::Dialog(epoch, op, Ok(reply))));
}

fn refused(code: &str) -> Value {
    json!({"ok": false, "message": "raw", "error": {"category": "conflict", "code": code,
        "message": "raw"}})
}

/// The host's word for a release; the app must not look into it.
fn agreed(tag: &str) -> Value {
    json!({"opaque": tag})
}

fn release(tag: &str, channel: &str, prerelease: bool) -> Value {
    json!({"tag": tag, "version": tag, "channel": channel, "installable": true,
        "prerelease": prerelease})
}

fn reply(tag: &str, prerelease: bool, channels: &[&str], releases: Vec<Value>) -> Value {
    let channels = channels.iter().enumerate();
    let channels: Vec<_> = channels
        .map(|(i, c)| json!({"id": c, "name": c.to_uppercase(), "default": i == 0}))
        .collect();
    json!({"ok": true, "channels": channels, "releases": releases,
        "summary": {"url": URL, "commit": format!("commit-{tag}"), "tag": tag, "id": "port",
            "name": "Port", "version": tag, "prerelease": prerelease,
            "method": {"kind": "release"}, "agreed": agreed(tag)}})
}

/// A project with nothing but test releases and no channels of its own: the host lists the
/// one shown without a channel.
fn only_tests() -> Value {
    let mut shown = release("1.0.0-beta.10", "", true);
    shown["channel"] = json!(null);
    reply("1.0.0-beta.10", true, &["stable"], vec![shown])
}

/// A pasted address, checked, with the host's reply on the confirmation.
fn checked(reply: Value) -> App {
    let mut app = app();
    click(&mut app, ADD);
    let typed = Msg::Secret(FIRST.into(), format!(" {URL} "));
    let _ = app.update(Message::Settings(typed));
    click(&mut app, OK);
    let inspect = json!({"hostId": "local", "url": URL, "testReleases": true});
    assert_eq!(last(), ("extensions.inspect", inspect));
    answer(&mut app, reply);
    app
}

fn install(app: &mut App) {
    click(app, CONSENT);
    click(app, OK);
}

fn shown(tag: &str) -> Value {
    json!({"hostId": "local", "confirmRunsAsUser": true, "url": URL, "agreed": agreed(tag)})
}

#[test]
fn a_project_with_only_test_releases_installs_the_one_shown_without_a_channel() {
    let mut app = checked(only_tests());
    assert!(says(&app, "1.0.0-beta.10 · Test release"));
    let rows = crate::views::window::keys(&app);
    assert_eq!(rows, [CONSENT, CANCEL], "no channel to choose");
    // Someone else's code: it opens on the way back, which is the filled answer.
    assert_eq!(app.focus.focused.as_deref(), Some(CANCEL));
    assert_eq!(app.settings_page.dialog_first, CANCEL);
    install(&mut app);
    assert_eq!(last(), ("extensions.install", shown("1.0.0-beta.10")));

    // Its own channels list an older one first: still the one shown.
    let listed = |tag| release(tag, "testing", true);
    let own = || {
        let releases = vec![listed("1.0.0-beta.9"), listed("1.0.0-beta.10")];
        reply("1.0.0-beta.10", true, &["stable", "testing"], releases)
    };
    let mut app = checked(own());
    let body = format!("{:?}", sheet(&app, ADD).unwrap().body);
    assert!(
        body.contains("List(\"STABLE\")"),
        "the default one is followed"
    );
    install(&mut app);
    assert_eq!(last(), ("extensions.install", shown("1.0.0-beta.10")));

    // A channel the owner chooses is kept.
    for tag in ["1.0.0-beta.9", "1.0.0-beta.10"] {
        let mut app = checked(own());
        click(&mut app, CHANNEL);
        click(&mut app, "settings:versions:choose:testing");
        click(&mut app, &format!("{TAG}{tag}"));
        assert!(says(&app, &format!("{tag} · Selected · Test release")));
        assert!(!says(&app, "1.0.0-beta.10 · Test release"), "said once");
        if tag == "1.0.0-beta.9" {
            answer(&mut app, reply(tag, true, &[], vec![]));
        }
        install(&mut app);
        let want = json!({"hostId": "local", "confirmRunsAsUser": true, "url": URL,
            "channel": "testing", "tag": tag, "agreed": agreed(tag)});
        assert_eq!(last(), ("extensions.install_release", want));
    }
}

#[test]
fn a_project_with_a_stable_release_installs_as_before() {
    let releases = || {
        vec![
            release("3-beta", "testing", true),
            release("v2", "stable", false),
            release("v1", "stable", false),
        ]
    };
    for tag in ["v2", "v1"] {
        let mut app = checked(reply("v2", false, &["stable", "testing"], releases()));
        assert!(!labels(&app).iter().any(|w| w.contains("Test release")));
        if tag == "v1" {
            click(&mut app, "settings:versions:tag:v1");
            answer(&mut app, reply("v1", false, &[], vec![]));
        }
        install(&mut app);
        let want = json!({"hostId": "local", "confirmRunsAsUser": true, "url": URL,
            "channel": "stable", "tag": tag, "agreed": agreed(tag)});
        assert_eq!(last(), ("extensions.install_release", want));
    }
}

/// Nothing installable in the default channel: what was inspected installs, on no channel. So
/// for a project built from source, a list that could not be read, and a stable release that
/// only builds from source beside a packaged beta.
#[test]
fn without_a_package_in_the_default_channel_the_inspected_release_installs() {
    let mut source_only = release("v2", "stable", false);
    source_only["installable"] = json!(false);
    let beta = release("3-beta", "testing", true);
    let both = ["stable", "testing"];
    let mut unreadable = reply("v2", false, &["stable"], vec![]);
    unreadable["error"] = json!("rate-limited");
    for mut reply in [
        reply("v2", false, &["stable"], vec![]),
        unreadable,
        reply("v2", false, &["stable"], vec![source_only.clone()]),
        reply("v2", false, &both, vec![beta, source_only.clone()]),
    ] {
        reply["summary"]["method"]["kind"] = json!("source");
        let mut app = checked(reply);
        install(&mut app);
        assert_eq!(last(), ("extensions.install", shown("v2")));
    }
}

#[test]
fn only_true_marks_the_confirmation() {
    for odd in [json!(false), json!(null), json!("true"), json!(1)] {
        let mut odd_one = only_tests();
        odd_one["summary"]["prerelease"] = odd.clone();
        let app = checked(odd_one);
        assert!(
            !labels(&app).iter().any(|w| w.contains("Test release")),
            "{odd}"
        );
    }
}

/// The page of an extension with an update waiting; its version list as the host sends it.
fn installed(prerelease: Value, listed: bool) -> App {
    let mut app = app();
    let told = |app: &mut App, then, value| {
        let _ = app.update(Message::Settings(Msg::Reply(Then::Page(then), Ok(value))));
    };
    let one = json!({"id": "port", "version": "1.0.0-beta.1", "name": "Port", "status": "ready",
        "roles": ["emulator"], "prerelease": prerelease});
    told(
        &mut app,
        Page::Loaded("Extensions"),
        json!({"extensions": [one]}),
    );
    click(&mut app, "settings:page:extension:port");
    let of = |tag: &str| {
        json!({"tag": tag, "version": tag, "channel": null, "installable": true,
            "prerelease": prerelease})
    };
    let releases = if listed {
        vec![of("1.0.0-beta.2"), of("1.0.0-beta.1")]
    } else {
        vec![]
    };
    let update = json!({"tag": "1.0.0-beta.2", "version": "1.0.0-beta.2", "channel": null,
        "prerelease": prerelease, "agreed": agreed("offer")});
    let reply = json!({"channel": "stable", "update": update, "releases": releases,
        "channels": [{"id": "stable", "name": "Stable", "default": true}],
        "installed": {"version": "1.0.0-beta.1"}});
    told(&mut app, Page::Detail("port".into(), true), reply);
    app
}

const NEXT: &str = "settings:versions:tag:1.0.0-beta.2";

#[test]
fn an_installed_test_release_its_update_and_its_versions_are_marked() {
    let mut app = installed(json!(true), true);
    assert!(says(&app, "1.0.0-beta.1 · Test release · Stable"));
    assert!(says(&app, "Test release"), "the update's own word");
    click(&mut app, INSTALLED);
    assert!(says(&app, "1.0.0-beta.2 · Test release"));
    assert!(says(&app, "1.0.0-beta.1 · Installed · Test release"));
    click(&mut app, NEXT);
    assert!(says(&app, "Install Port 1.0.0-beta.2?") && says(&app, "Test release"));
    answer(&mut app, reply("1.0.0-beta.2", true, &[], vec![]));
    click(&mut app, OK);
    let want = json!({"hostId": "local", "confirmRunsAsUser": true, "id": "port",
        "tag": "1.0.0-beta.2", "agreed": agreed("1.0.0-beta.2")});
    assert_eq!(last(), ("extensions.install_release", want));

    for odd in [json!(false), json!(null), json!("true"), json!(1)] {
        let mut app = installed(odd.clone(), true);
        let quiet = |app: &App| !labels(app).iter().any(|w| w.contains("Test release"));
        assert!(quiet(&app) && says(&app, "1.0.0-beta.1 · Stable"), "{odd}");
        click(&mut app, INSTALLED);
        assert!(quiet(&app) && says(&app, "1.0.0-beta.2"), "{odd}");
        click(&mut app, NEXT);
        assert!(quiet(&app), "{odd}");
    }
}

#[test]
fn an_update_without_a_channel_installs_and_one_that_cannot_shows_no_button() {
    let mut app = installed(json!(true), true);
    assert_eq!(app.focus.focused.as_deref(), Some(UPDATE));
    let calls = app.settings_page.pages.press("Extensions", "ext:update");
    let calls: Vec<_> = calls.into_iter().map(|r| (r.op, r.payload)).collect();
    let want = json!({"hostId": "local", "id": "port", "tag": "1.0.0-beta.2",
        "agreed": agreed("offer"), "confirmRunsAsUser": true});
    assert_eq!(calls, [("extensions.install_release", want)]);

    let mut app = installed(json!(true), false);
    assert_eq!(app.focus.focused.as_deref(), Some(INSTALLED));
    assert!(!layout(&app).iter().any(|(key, ..)| key == UPDATE));
    assert!(!says(&app, "Update to 1.0.0-beta.2"));
    let calls = app.settings_page.pages.press("Extensions", "ext:update");
    assert!(calls.is_empty());
}

/// The confirmation stands again on Cancel, with the reason, and asks for a new consent.
fn confirms_again(app: &App) {
    assert!(says(app, CHANGED));
    assert_eq!(app.focus.focused.as_deref(), Some(CANCEL));
    assert!(!app.settings_page.allow_code && app.settings_page.recomp.is_none());
}

fn installs() -> usize {
    let sent = sent().into_iter();
    sent.filter(|(op, _)| op.starts_with("extensions.install"))
        .count()
}

#[test]
fn a_changed_release_is_checked_again_and_waits_for_a_new_yes() {
    let mut app = checked(only_tests());
    install(&mut app);
    answer(&mut app, refused("release-changed"));
    let inspect = json!({"hostId": "local", "url": URL, "testReleases": true});
    assert_eq!(last(), ("extensions.inspect", inspect));
    confirms_again(&app);
    assert!(says(&app, "Install Port?"), "no empty window meanwhile");
    assert_eq!(crate::views::window::keys(&app), [CANCEL], "no dead switch");
    // Nothing answers while it is read.
    click(&mut app, CONSENT);
    assert!(!app.settings_page.allow_code);
    app.focus.focus(CANCEL);
    answer(&mut app, reply("1.0.0-beta.11", true, &["stable"], vec![]));
    confirms_again(&app);
    assert!(says(&app, "1.0.0-beta.11 · Test release"));
    assert_eq!(installs(), 1, "never by itself");
    install(&mut app);
    assert_eq!(last(), ("extensions.install", shown("1.0.0-beta.11")));
}

#[test]
fn a_new_check_that_fails_says_why_and_keeps_the_address() {
    for (code, words) in [
        ("release-missing", "No release found."),
        ("odd", "Could not complete the request."),
    ] {
        let mut app = checked(only_tests());
        install(&mut app);
        answer(&mut app, refused("release-changed"));
        answer(&mut app, refused(code));
        assert!(says(&app, words) && !says(&app, CHANGED));
        assert!(!labels(&app).iter().any(|w| w.contains("raw")));
        assert!(says(&app, URL) && says(&app, "Check"));
        assert_eq!(app.focus.focused.as_deref(), Some(CANCEL));
        click(&mut app, OK);
        assert_eq!(last().0, "extensions.inspect");
        assert_eq!(installs(), 1);
    }
}

#[test]
fn a_release_that_changes_under_the_recomp_question_is_checked_again() {
    let changes = crate::state::recomp_changes::tests::reply();
    let mut app = checked(only_tests());
    install(&mut app);
    answer(&mut app, changes.clone());
    app.settings_page.recomp.as_mut().unwrap().since = None;
    click(&mut app, OK);
    let mut accepted = shown("1.0.0-beta.10");
    accepted["accept_file"] = changes["changes"]["file"].clone();
    assert_eq!(
        last(),
        ("extensions.install", accepted),
        "no channel either"
    );
    answer(&mut app, refused("release-changed"));
    assert_eq!(last().0, "extensions.inspect");
    confirms_again(&app);
}

#[test]
fn a_changed_release_that_ends_after_its_dialog_closed_is_only_told() {
    let mut app = checked(only_tests());
    install(&mut app);
    let epoch = app.settings_page.dialog_epoch;
    assert!(super::super::back(&mut app));
    let late = Msg::Dialog(epoch, "extensions.install", Ok(refused("release-changed")));
    let _ = app.update(Message::Settings(late));
    assert!(app.route.modal.is_empty() && app.banners.items.len() == 1);
    assert_eq!(last().0, "extensions.install");
}

/// Downloads with a failed install of an extension; `id` for one that is installed.
fn failed(id: Value) -> App {
    let mut app = app();
    let _ = app.update(Message::Open(Section::Downloads));
    let job = json!({"id": "j", "kind": EXTENSION_INSTALL, "title": "port v2", "updated": 1,
        "order": 1, "phase": {"state": "failed"}, "status": "raw", "progress": {},
        "last_error": "conflict", "last_error_code": "release-changed",
        "payload": {"url": URL, "extension": {"id": id, "name": "Port", "version": "v2",
            "tag": "v2", "channel": "stable"}}});
    let then = JobsThen::Listed("local".into());
    let list = json!({"jobs": [job], "summary": {}});
    let _ = app.update(Message::Downloads(downloads::Msg::Reply(then, Ok(list))));
    app
}

#[test]
fn review_on_a_failed_first_install_confirms_the_new_release() {
    let mut app = failed(json!(null));
    let _ = app.update(Message::Downloads(downloads::Msg::Press(REVIEW.into())));
    assert_eq!(app.route.section, Section::Settings);
    let inspect = json!({"hostId": "local", "url": URL, "tag": "v2", "testReleases": true});
    assert_eq!(sent(), [("extensions.inspect", inspect)]);
    assert_eq!(app.settings_page.category, Some("Extensions"));
    assert!(!app.route.settings_home);
    confirms_again(&app);
    answer(
        &mut app,
        reply(
            "v3",
            false,
            &["stable"],
            vec![release("v3", "stable", false)],
        ),
    );
    confirms_again(&app);
    assert_eq!((installs(), app.downloads.acting), (0, 0));

    let mut app = failed(json!(null));
    let _ = app.update(Message::Downloads(downloads::Msg::Press(REVIEW.into())));
    answer(&mut app, refused("release-missing"));
    assert!(says(&app, "No release found.") && says(&app, URL));
}

#[test]
fn review_on_a_failed_update_opens_the_extension_and_installs_nothing() {
    let mut app = failed(json!("port"));
    let _ = app.update(Message::Downloads(downloads::Msg::Press(REVIEW.into())));
    assert_eq!(app.route.section, Section::Settings);
    assert_eq!(app.settings_page.category, Some("Extensions"));
    assert_eq!(app.settings_page.pages.detail.as_ref().unwrap().id, "port");
    assert!(app.route.modal.is_empty() && app.downloads.acting == 0);
    assert!(sent().is_empty());
}

/// In Arabic a version keeps its own order in every place, and is sent as it came.
#[test]
fn a_version_keeps_its_order_in_arabic_and_only_on_the_screen() {
    let has = |app: &App, words: &str| {
        let found = labels(app).iter().any(|w| w.contains(words));
        assert!(found, "{words}");
    };
    let mut app = checked(only_tests());
    app.language = Language::Ar;
    has(&app, "\u{2066}1.0.0-beta.10\u{2069} · إصدار تجريبي");
    install(&mut app);
    assert_eq!(last(), ("extensions.install", shown("1.0.0-beta.10")));

    let mut app = installed(json!(true), true);
    app.language = Language::Ar;
    has(&app, "\u{2066}1.0.0-beta.1\u{2069} · إصدار تجريبي · Stable");
    has(&app, "التحديث إلى \u{2066}1.0.0-beta.2\u{2069}");
    click(&mut app, INSTALLED);
    has(&app, "\u{2066}1.0.0-beta.2\u{2069} · إصدار تجريبي");
    click(&mut app, NEXT);
    has(&app, "تثبيت Port \u{2066}1.0.0-beta.2\u{2069}؟");
    answer(&mut app, reply("1.0.0-beta.2", true, &[], vec![]));
    click(&mut app, OK);
    let (op, payload) = last();
    assert_eq!(op, "extensions.install_release");
    assert_eq!(payload["tag"], "1.0.0-beta.2");

    let mut app = failed(json!("port"));
    let texts = |app: &App| crate::test_support::texts(downloads::view(app));
    assert!(texts(&app).iter().any(|w| w == "v2"));
    app.language = Language::Ar;
    assert!(texts(&app).iter().any(|w| w == "\u{2066}v2\u{2069}"));
}

/// The window selects what the host read, never the latest by date: a numbered test release in
/// a default channel that takes them, and a test release an address names beside a stable one.
#[test]
fn the_inspected_release_is_the_selected_one() {
    for (channels, releases) in [
        (
            vec!["testing"],
            vec![
                release("nightly", "testing", true),
                release("v0.9", "testing", true),
            ],
        ),
        (
            vec!["stable", "testing"],
            vec![
                release("v1.0", "stable", false),
                release("v0.9", "testing", true),
            ],
        ),
    ] {
        let mut app = checked(reply("v0.9", true, &channels, releases));
        assert!(says(&app, "v0.9 · Selected · Test release"));
        install(&mut app);
        assert_eq!(last().1["tag"], "v0.9");
    }
    // Not in the list any more: it is still the one that installs.
    let others = vec![release("v1.0", "stable", false)];
    let mut app = checked(reply("v0.9", true, &["stable"], others));
    install(&mut app);
    assert_eq!(last(), ("extensions.install", shown("v0.9")));
}

/// Choosing a channel takes the release the host names for it, not a later nightly; an older
/// host names none, and one that is not in that channel's list or cannot install is passed over.
#[test]
fn a_chosen_channel_takes_the_release_the_host_names() {
    let choose = |newest: Value, installable: bool| {
        let mut numbered = release("v1.0-beta.2", "beta", true);
        numbered["installable"] = json!(installable);
        let releases = vec![
            release("v1.0", "stable", false),
            release("nightly", "beta", true),
            numbered,
        ];
        let mut found = reply("v1.0", false, &["stable", "beta"], releases);
        found["channels"][1]["newest"] = newest;
        let mut app = checked(found);
        click(&mut app, CHANNEL);
        click(&mut app, "settings:versions:choose:beta");
        app.settings_page.tag.clone().unwrap()
    };
    let beta = json!({"tag": "v1.0-beta.2"});
    assert_eq!(choose(beta.clone(), true), "v1.0-beta.2");
    assert_eq!(choose(beta, false), "nightly");
    assert_eq!(choose(json!(null), true), "nightly");
    assert_eq!(choose(json!({"tag": "v1.0"}), true), "nightly");
}

/// A stable release that changed is named as well, or there is nothing to check.
#[test]
fn a_changed_stable_release_names_the_new_version() {
    let mut app = checked(reply("v2", false, &["stable"], vec![]));
    assert!(says(&app, "v2"));
    install(&mut app);
    answer(&mut app, refused("release-changed"));
    answer(&mut app, reply("v3", false, &["stable"], vec![]));
    assert!(says(&app, CHANGED) && says(&app, "v3") && !says(&app, "v2"));
}

/// The project made the installed test release a stable one, or the other way round: the check
/// says so before the list of extensions is read again.
#[test]
fn the_installed_mark_follows_the_check() {
    for (listed, checked, words) in [
        (true, json!(false), "1.0.0-beta.1 · Stable"),
        (false, json!(true), "1.0.0-beta.1 · Test release · Stable"),
        (true, json!(null), "1.0.0-beta.1 · Test release · Stable"),
        (false, json!("true"), "1.0.0-beta.1 · Stable"),
    ] {
        let mut app = installed(json!(listed), true);
        let detail = app.settings_page.pages.detail.as_mut().unwrap();
        detail.releases["installed"]["prerelease"] = checked;
        assert!(says(&app, words), "{listed} {words}");
    }
}

/// A check that failed names its reason at its own row and never reads as "Checked", also when
/// the host's stored answer comes after it. The list stays.
#[test]
fn a_failed_check_says_why_until_one_works() {
    let told = |app: &mut App, mut reply: Value, at: &str, error: Value| {
        reply["checked_at"] = json!(at);
        reply["error"] = error;
        let then = Then::Page(Page::Detail("port".into(), true));
        let _ = app.update(Message::Settings(Msg::Reply(then, Ok(reply))));
    };
    let row = |app: &App| {
        let blocks = app.settings_page.pages.visible_blocks("Extensions");
        let mut lines = blocks.into_iter().flat_map(|b| b.lines);
        let line = lines.find(|l| l.key == "ext:refresh").unwrap();
        (line.value, i18n::t(Language::En, &line.help))
    };
    let worked = ("Checked".to_owned(), String::new());
    let mut app = installed(json!(true), true);
    let detail = app.settings_page.pages.detail.clone().unwrap();
    let list = || detail.releases.clone();
    told(&mut app, list(), "first", json!(null));
    assert_eq!(row(&app), worked);
    for (code, words) in [
        ("rate-limited", "Too many requests. Try again later"),
        ("unreachable", "The project could not be reached"),
        ("odd", "The check did not work"),
    ] {
        told(&mut app, list(), "first", json!(code));
        assert_eq!(row(&app), (String::new(), words.to_owned()));
        assert!(says(&app, "Update to 1.0.0-beta.2"), "the list stays");
        told(&mut app, list(), "first", json!(null));
        assert_eq!(row(&app).1, words, "the stored answer checked nothing");
        told(&mut app, list(), "later", json!(null));
        assert_eq!(row(&app), worked, "a later check worked");
    }
}

/// Another version in the add window is read first: nothing of the first one stays on screen,
/// the consent is off, and only the answer for the last pick counts.
#[test]
fn a_picked_version_is_read_before_it_can_be_agreed_to() {
    let with = |tag: &str, program: &str| {
        let releases = ["v3", "v2", "v1"].map(|tag| release(tag, "stable", false));
        let mut found = reply(tag, false, &["stable"], releases.into());
        found["summary"]["method"]["programs"] = json!([program]);
        found
    };
    let mut app = checked(with("v3", "three"));
    assert!(says(&app, "Runs: three"));
    click(&mut app, CONSENT);
    click(&mut app, "settings:versions:tag:v2");
    let inspect = |tag: &str| {
        let payload = json!({"hostId": "local", "url": URL, "tag": tag, "testReleases": true});
        ("extensions.inspect", payload)
    };
    assert_eq!(last(), inspect("v2"));
    let waits = |app: &App| {
        let shown = crate::views::window::keys(app);
        assert!(!shown.iter().any(|k| k == CONSENT || k == OK), "{shown:?}");
        assert!(!labels(app).iter().any(|w| w.starts_with("Runs: ")));
        assert!(!app.settings_page.allow_code);
    };
    waits(&app);
    click(&mut app, OK);
    assert_eq!(installs(), 0);

    // Another pick while it is read: the first answer comes too late.
    let earlier = app.settings_page.dialog_epoch;
    click(&mut app, "settings:versions:tag:v1");
    assert_eq!(last(), inspect("v1"));
    let late = Msg::Dialog(earlier, "extensions.inspect", Ok(with("v2", "two")));
    let _ = app.update(Message::Settings(late));
    waits(&app);
    // A refusal keeps the list and says why; the first version is there without a new read.
    answer(&mut app, refused("release-package-missing"));
    let words = "This release has no Linux package MyGS can install.";
    assert!(says(&app, words));
    waits(&app);
    let read = sent().len();
    click(&mut app, "settings:versions:tag:v3");
    assert_eq!(sent().len(), read);
    assert!(says(&app, "Runs: three") && !says(&app, words));

    click(&mut app, "settings:versions:tag:v2");
    answer(&mut app, with("v2", "two"));
    assert!(says(&app, "Runs: two") && says(&app, "v2 · Selected"));
    assert!(!app.settings_page.allow_code);
    install(&mut app);
    let want = json!({"hostId": "local", "confirmRunsAsUser": true, "url": URL,
        "channel": "stable", "tag": "v2", "agreed": agreed("v2")});
    assert_eq!(last(), ("extensions.install_release", want));
}

/// The same for a version of an installed extension: only Cancel until it was read.
#[test]
fn a_picked_version_of_an_installed_extension_is_read_first() {
    let mut app = installed(json!(true), true);
    let only_cancel = |app: &App| {
        assert_eq!(crate::views::window::keys(app), [CANCEL]);
        assert_eq!(app.focus.focused.as_deref(), Some(CANCEL));
    };
    click(&mut app, INSTALLED);
    click(&mut app, NEXT);
    let inspect = json!({"hostId": "local", "id": "port", "tag": "1.0.0-beta.2",
        "testReleases": true});
    assert_eq!(last(), ("extensions.inspect", inspect));
    only_cancel(&app);
    // Back to the list: the answer is not wanted any more.
    let earlier = app.settings_page.dialog_epoch;
    click(&mut app, CANCEL);
    let late = reply("1.0.0-beta.2", true, &[], vec![]);
    let late = Msg::Dialog(earlier, "extensions.inspect", Ok(late));
    let _ = app.update(Message::Settings(late));
    assert!(app.settings_page.inspected.is_none() && says(&app, "Port versions"));

    click(&mut app, NEXT);
    answer(&mut app, refused("release-missing"));
    assert!(says(&app, "No release found."));
    only_cancel(&app);
    click(&mut app, CANCEL);
    assert!(!says(&app, "No release found."));
    click(&mut app, NEXT);
    let mut read = reply("1.0.0-beta.2", true, &[], vec![]);
    read["summary"]["method"]["programs"] = json!(["port", "setup"]);
    answer(&mut app, read);
    assert!(says(&app, "Runs: port, setup"));
    assert_eq!(app.focus.focused.as_deref(), Some(CANCEL));
    assert_eq!(crate::views::window::keys(&app), [CANCEL, OK]);
    assert_eq!(installs(), 0);
}

/// Without the host's word for what was read there is nothing to agree to.
#[test]
fn nothing_installs_without_agreed() {
    let without = |tag: &str, releases: Vec<Value>| {
        let mut found = reply(tag, false, &["stable"], releases);
        found["summary"]["agreed"] = json!(null);
        found
    };
    let releases = || {
        vec![
            release("v2", "stable", false),
            release("v1", "stable", false),
        ]
    };
    let mut app = checked(without("v2", releases()));
    assert!(app.settings_page.inspected.is_none());
    assert!(says(&app, "Could not read the add-on."));
    let mut other = checked(reply("v2", false, &["stable"], releases()));
    click(&mut other, "settings:versions:tag:v1");
    answer(&mut other, without("v1", vec![]));
    // An answer for another release than the one picked is none either.
    let mut third = checked(reply("v2", false, &["stable"], releases()));
    click(&mut third, "settings:versions:tag:v1");
    answer(&mut third, reply("v2", false, &[], vec![]));
    for app in [&mut app, &mut other, &mut third] {
        app.settings_page.allow_code = true;
        let shown = crate::views::window::keys(app);
        assert!(!shown.iter().any(|k| k == CONSENT), "{shown:?}");
        let before = installs();
        if app.settings_page.inspected.is_some() {
            click(app, OK);
        }
        assert_eq!(installs(), before);
    }
}

/// The host has no word for the offer: the update is read on its own row, once, and then asked
/// about. A read that fails says why there, and nothing installs.
#[test]
fn an_update_without_agreed_is_read_and_then_asked_about() {
    let mut app = installed(json!(true), true);
    let update = &mut app.settings_page.pages.detail.as_mut().unwrap().releases["update"];
    update["agreed"] = json!(null);
    let press = |app: &mut App| {
        let calls = app.settings_page.pages.press("Extensions", "ext:update");
        let calls = calls.into_iter().map(|r| (r.op, r.payload));
        calls.collect::<Vec<_>>()
    };
    let read = |app: &mut App, reply| {
        let then = Then::Page(Page::UpdateRead("port".into(), "1.0.0-beta.2".into()));
        let _ = app.update(Message::Settings(Msg::Reply(then, reply)));
    };
    let inspect = json!({"hostId": "local", "id": "port", "tag": "1.0.0-beta.2",
        "testReleases": true});
    assert_eq!(press(&mut app), [("extensions.inspect", inspect)]);
    assert!(says(&app, "Checking"));
    assert!(press(&mut app).is_empty(), "once");
    let typed = json!({"code": "release-package-missing", "message": "raw"});
    read(&mut app, Err(typed));
    let words = "This release has no Linux package MyGS can install.";
    let row = |app: &App| {
        let content = crate::test_support::texts(super::super::view(app));
        content.iter().any(|w| w == words)
    };
    assert!(row(&app) && !says(&app, "Checking") && app.route.modal.is_empty());

    assert_eq!(press(&mut app).len(), 1, "it can be tried again");
    let mut found = reply("1.0.0-beta.2", true, &[], vec![]);
    found["summary"]["method"]["programs"] = json!(["port"]);
    read(&mut app, Ok(found.clone()));
    assert!(says(&app, "Install Port 1.0.0-beta.2?") && says(&app, "Runs: port"));
    assert_eq!(app.focus.focused.as_deref(), Some(CANCEL));
    assert_eq!(installs(), 0);
    assert!(app.settings_page.offered.is_some());
    // It came by itself: a click meant for the page installs nothing.
    app.settings_page.offered = Some(std::time::Instant::now());
    click(&mut app, OK);
    assert_eq!(installs(), 0);
    assert_eq!(app.focus.focused.as_deref(), Some(CANCEL));
    later(&mut app);
    click(&mut app, OK);
    let want = json!({"hostId": "local", "confirmRunsAsUser": true, "id": "port",
        "tag": "1.0.0-beta.2", "agreed": agreed("1.0.0-beta.2")});
    assert_eq!(last(), ("extensions.install_release", want));

    // Cancel goes back to the page; an answer for a page that was left opens nothing.
    let mut app = installed(json!(true), true);
    let update = &mut app.settings_page.pages.detail.as_mut().unwrap().releases["update"];
    update["agreed"] = json!(null);
    press(&mut app);
    read(&mut app, Ok(found.clone()));
    click(&mut app, CANCEL);
    assert!(app.route.modal.is_empty());
    assert_eq!(app.focus.focused.as_deref(), Some(UPDATE));
    press(&mut app);
    let _ = app.update(Message::Open(Section::Downloads));
    read(&mut app, Ok(found));
    assert!(app.route.modal.is_empty());
}

/// Install came with the host's answer: it waits, and Cancel leads back at once.
#[test]
fn cancel_works_right_after_install_came() {
    let start = std::time::Instant::now();
    let at = |app: &mut App, message, after| {
        let at = start + std::time::Duration::from_millis(after);
        let _ = app.update_at(message, Some(at));
    };
    let mut app = installed(json!(true), true);
    click(&mut app, INSTALLED);
    click(&mut app, NEXT);
    let (op, _) = last();
    let read = Ok(reply("1.0.0-beta.2", true, &[], vec![]));
    let read = Msg::Dialog(app.settings_page.dialog_epoch, op, read);
    at(&mut app, Message::Settings(read), 1000);
    app.settings_page.offered = None;
    at(&mut app, Message::Window(OK.into()), 1100);
    assert_eq!(installs(), 0);
    assert!(app.settings_page.tag.is_some());
    at(&mut app, Message::Window(CANCEL.into()), 1200);
    assert!(app.settings_page.tag.is_none(), "the question is closed");
}

/// 400 ms after Install came by itself.
fn later(app: &mut App) {
    let offered = &mut app.settings_page.offered;
    *offered = offered.map(|at| at - std::time::Duration::from_millis(400));
}

#[test]
fn a_click_right_after_a_picked_version_was_read_installs_nothing() {
    let mut app = installed(json!(true), true);
    click(&mut app, INSTALLED);
    click(&mut app, NEXT);
    answer_now(&mut app, reply("1.0.0-beta.2", true, &[], vec![]));
    assert!(app.settings_page.offered.is_some());
    app.settings_page.offered = Some(std::time::Instant::now());
    click(&mut app, OK);
    assert_eq!(installs(), 0);
    assert_eq!(app.focus.focused.as_deref(), Some(CANCEL));
    later(&mut app);
    click(&mut app, OK);
    assert_eq!(installs(), 1);
}

/// The releases put the Update row where Version was: a click meant for Version installs nothing.
/// A row that was there before stays pressable when the releases are read again.
#[test]
fn a_click_right_after_the_update_row_came_installs_nothing() {
    let mut app = installed(json!(true), true);
    let releases = app.settings_page.pages.detail.clone().unwrap().releases;
    assert!(app.settings_page.update_since.is_some());
    app.settings_page.update_since = Some(std::time::Instant::now());
    calls();
    click(&mut app, UPDATE);
    assert!(!calls().contains(&INSTALLS));
    let since = &mut app.settings_page.update_since;
    *since = since.map(|at| at - std::time::Duration::from_millis(400));
    let then = Then::Page(Page::Detail("port".into(), true));
    let _ = app.update(Message::Settings(Msg::Reply(then, Ok(releases))));
    calls();
    click(&mut app, UPDATE);
    assert!(calls().contains(&INSTALLS));
}

/// Where the topmost control with this name is.
fn place(app: &App, name: &'static str) -> Option<accesskit::Rect> {
    use crate::accessibility::tests::collect_view;
    let view = collect_view(app.view_with_accessibility(true), app.window_size);
    let tree = view.snapshot("MyGS", "place", None, None, "", 1.).tree;
    let name = i18n::tr(name);
    let named = |n: &accesskit::Node| {
        let label = n.label().unwrap_or_default();
        label.trim_start_matches('\u{200f}') == name
    };
    // The upper window is drawn last.
    let found = tree.nodes.iter().rfind(|(_, n)| named(n));
    found.map(|(_, n)| n.bounds().unwrap())
}

/// The game's state comes after the question: Cancel stays where it was, and what came only now
/// takes no press for a moment.
#[test]
fn cancel_keeps_its_place_when_go_offline_comes() {
    let mut app = app();
    let _ = choose(&mut app, "Hosting");
    click(&mut app, "settings:row:stop-host");
    let keys = crate::views::window::keys;
    let before = place(&app, "Cancel").unwrap();
    assert_eq!(keys(&app), [CANCEL], "the pad does not stop at the room");
    let epoch = app.settings_page.dialog_epoch;
    let status = json!({"ok": true, "hosting_enabled": true});
    let _ = app.update(Message::Settings(Msg::Dialog(epoch, "control", Ok(status))));
    let after = place(&app, "Cancel").unwrap();
    assert!((after.x0 - before.x0).abs() < 0.5 && (after.x1 - before.x1).abs() < 0.5);
    assert_eq!(keys(&app), [CANCEL, OK]);
    let sent = || dialogs::SENT.with(|sent| sent.borrow().len());
    let asked = sent();
    app.settings_page.offered = Some(std::time::Instant::now());
    click(&mut app, OK);
    assert_eq!(sent(), asked);
    app.settings_page.offered = None;
    click(&mut app, OK);
    assert_eq!(sent(), asked + 1);
}

/// Install comes beside Cancel, in room that was kept for it: nothing under the pointer turns
/// into it.
#[test]
fn cancel_keeps_its_place_when_install_comes() {
    for language in [Language::En, Language::Ar] {
        for programs in [json!(null), json!(["port"])] {
            let mut picked = installed(json!(true), true);
            picked.language = language;
            click(&mut picked, INSTALLED);
            click(&mut picked, NEXT);
            let mut found = reply("1.0.0-beta.2", true, &[], vec![]);
            found["summary"]["method"]["programs"] = programs;
            let read: Box<dyn Fn(&mut App)> = Box::new(move |app| answer(app, found.clone()));
            let mut added = checked(only_tests());
            added.language = language;
            let agree: Box<dyn Fn(&mut App)> = Box::new(|app| click(app, CONSENT));
            // `picked` sent its read before `added` began a list of its own.
            dialogs::SENT.with(|sent| sent.borrow_mut().push(("extensions.inspect", json!({}))));
            for (mut app, comes) in [(picked, read), (added, agree)] {
                let before = place(&app, "Cancel").unwrap();
                assert!(place(&app, "Install").is_none());
                comes(&mut app);
                let after = place(&app, "Cancel").unwrap();
                let moved = [
                    after.x0 - before.x0,
                    after.x1 - before.x1,
                    after.y0 - before.y0,
                    after.y1 - before.y1,
                ];
                assert!(moved.iter().all(|by| by.abs() < 0.5), "{moved:?}");
                let install = place(&app, "Install").unwrap();
                assert!(install.x0 >= before.x1 || install.x1 <= before.x0);
            }
        }
    }
}

const INSTALLS: &str = "extensions.install_release";

/// The Store lies over Settings: an update's notification and Review close it, so that what a
/// press would install is on screen first.
#[test]
fn what_opens_an_extension_from_over_the_store_closes_it() {
    let mut app = installed(json!(true), true);
    let releases = app.settings_page.pages.detail.clone().unwrap().releases;
    app.input.mode = InputMode::Controller;
    app.store.open = true;
    let target = json!({"id": "port", "tag": "1.0.0-beta.2", "version": "1.0.0-beta.2"});
    let row = json!({"id": "x", "kind": "event", "title": "Update",
        "action": {"kind": "extension_update", "target": target}});
    let zero = std::time::Duration::ZERO;
    app.banners.add_host(&row, true, 1., zero, false);
    calls();
    let _ = app.update(Message::BannerOpen("host-x".into()));
    assert!(!app.store.open && on_page(&app));
    let _ = app.update(Message::Pad("confirm", "xbox"));
    assert!(!calls().contains(&INSTALLS) && installs() == 0);
    dialogs::close(&mut app);
    let then = Then::Page(Page::Detail("port".into(), true));
    let _ = app.update(Message::Settings(Msg::Reply(then, Ok(releases))));
    assert!(says(&app, "Update to 1.0.0-beta.2"));
    assert!(!calls().contains(&INSTALLS) && installs() == 0);

    for id in [json!("port"), json!(null)] {
        let mut app = failed(id);
        app.store.open = true;
        let _ = app.update(Message::Downloads(downloads::Msg::Press(REVIEW.into())));
        assert!(!app.store.open && on_page(&app));
    }
}

#[test]
fn an_update_under_the_store_takes_no_focus_and_no_press() {
    let mut app = installed(json!(true), true);
    let releases = app.settings_page.pages.detail.clone().unwrap().releases;
    app.input.mode = InputMode::Controller;
    let _ = app.update(Message::Open(crate::app::Section::Store));
    app.input.mode = InputMode::Controller;
    app.focus.focus(INSTALLED);
    let then = Then::Page(Page::Detail("port".into(), true));
    let _ = app.update(Message::Settings(Msg::Reply(then, Ok(releases))));
    assert_ne!(app.focus.focused.as_deref(), Some(UPDATE));
    calls();
    click(&mut app, UPDATE);
    app.focus.focus(UPDATE);
    let _ = app.update(Message::Pad("confirm", "xbox"));
    assert!(!calls().contains(&INSTALLS));
    assert!(app.settings_page.update_since.is_none(), "it is not shown");
}

/// The list can be older than the answer: once a version was read, the window names it as it was
/// read, for an installed extension and in the add window.
#[test]
fn the_window_names_what_was_read_and_not_the_older_list() {
    for listed in [true, false] {
        let read = |app: &mut App| {
            let mut found = reply("1.0.0-beta.2", !listed, &[], vec![]);
            found["summary"]["version"] = json!("1.0.0-new");
            answer(app, found);
        };
        let mut app = installed(json!(listed), true);
        click(&mut app, INSTALLED);
        click(&mut app, NEXT);
        assert!(
            says(&app, "Install Port 1.0.0-beta.2?"),
            "until then the list"
        );
        read(&mut app);
        assert!(says(&app, "Install Port 1.0.0-new?"));
        let words = labels(&app);
        let at = words.iter().position(|w| w == "Install Port 1.0.0-new?");
        let marked = words[at.unwrap()..].iter().any(|w| w == "Test release");
        assert_eq!(marked, !listed);

        let releases = ["v1", "1.0.0-beta.2"].map(|tag| release(tag, "stable", listed));
        let mut app = checked(reply("v1", listed, &["stable"], releases.into()));
        click(&mut app, NEXT);
        read(&mut app);
        let row = if listed {
            "1.0.0-new · Selected"
        } else {
            "1.0.0-new · Selected · Test release"
        };
        assert!(says(&app, row));
    }
}

/// The list is read again without the version the question is about: the question stays drawn as
/// it was read. Without the extension itself the window goes, and nothing can be pressed unseen.
#[test]
fn an_open_question_stays_drawn_when_the_list_changes() {
    let open = || {
        let mut app = installed(json!(true), true);
        click(&mut app, INSTALLED);
        click(&mut app, NEXT);
        answer(&mut app, reply("1.0.0-beta.2", true, &[], vec![]));
        app
    };
    let told = |app: &mut App, then, reply| {
        let _ = app.update(Message::Settings(Msg::Reply(Then::Page(then), Ok(reply))));
    };
    let mut app = open();
    let detail = app.settings_page.pages.detail.clone().unwrap();
    let mut list = detail.releases;
    list["releases"] = json!([]);
    told(&mut app, Page::Detail("port".into(), true), list);
    assert!(says(&app, "Install Port 1.0.0-beta.2?"));
    assert_eq!(crate::views::window::keys(&app), [CANCEL, OK]);
    click(&mut app, OK);
    assert_eq!(last().1["agreed"], agreed("1.0.0-beta.2"));

    let mut app = open();
    told(
        &mut app,
        Page::Loaded("Extensions"),
        json!({"extensions": []}),
    );
    assert!(app.route.modal.is_empty());
    assert!(!says(&app, "Install Port 1.0.0-beta.2?"));
    assert_eq!(installs(), 0);
}

/// Review on a changed test release goes all the way: also with nothing in the default channel,
/// and for one the list holds without a channel, the version that was picked installs by its tag.
#[test]
fn review_installs_the_version_it_asked_for() {
    let review = |channel: Value, found: Value| {
        let mut app = failed(json!(null));
        let job = &mut app.downloads.local.jobs[0];
        job.payload["extension"]["tag"] = json!("beta.9");
        job.payload["extension"]["channel"] = channel;
        let _ = app.update(Message::Downloads(downloads::Msg::Press(REVIEW.into())));
        answer(&mut app, found);
        confirms_again(&app);
        assert!(labels(&app).iter().any(|w| w.starts_with("beta.9 · ")));
        install(&mut app);
        last()
    };
    let want = json!({"hostId": "local", "confirmRunsAsUser": true, "url": URL,
        "tag": "beta.9", "agreed": agreed("beta.9")});
    let both = || {
        vec![
            release("beta.10", "testing", true),
            release("beta.9", "testing", true),
        ]
    };
    let own = || reply("beta.9", true, &["stable", "testing"], both());
    let mut on_testing = want.clone();
    on_testing["channel"] = json!("testing");
    for channel in [json!("testing"), json!(null), json!("gone")] {
        let sent = review(channel, own());
        assert_eq!(sent, ("extensions.install_release", on_testing.clone()));
    }
    let mut listed = release("beta.9", "", true);
    listed["channel"] = json!(null);
    let bare = reply("beta.9", true, &["stable"], vec![listed]);
    let sent = review(json!(null), bare);
    assert_eq!(sent, ("extensions.install_release", want));
}

/// A project that builds from source beside a packaged beta: after a look at the beta, also one
/// that cannot be read, Cancel leads back to the release the window opened with.
#[test]
fn cancel_leads_back_to_an_opening_release_without_a_row() {
    for read in [true, false] {
        let beta = vec![release("3-beta", "testing", true)];
        let mut app = checked(reply("v2", false, &["stable", "testing"], beta));
        click(&mut app, CONSENT);
        click(&mut app, CHANNEL);
        click(&mut app, "settings:versions:choose:testing");
        let earlier = app.settings_page.dialog_epoch;
        if read {
            answer(&mut app, reply("3-beta", true, &[], vec![]));
        } else {
            answer(&mut app, refused("release-package-missing"));
        }
        click(&mut app, CANCEL);
        assert_eq!(app.route.modal, dialogs::MODAL, "not closed yet");
        assert!(says(&app, "v2") && !app.settings_page.allow_code);
        assert!(app.settings_page.dialog_epoch > earlier);
        assert!(app.settings_page.dialog_error.is_none());
        install(&mut app);
        assert_eq!(last(), ("extensions.install", shown("v2")));
    }
    // One that has a row is picked there: Cancel closes as ever.
    let releases = ["v2", "v1"].map(|tag| release(tag, "stable", false));
    let mut app = checked(reply("v2", false, &["stable"], releases.into()));
    click(&mut app, "settings:versions:tag:v1");
    click(&mut app, CANCEL);
    assert!(app.route.modal.is_empty());
}

/// Reading a release can take long, and every window that waits for it says so.
#[test]
fn a_window_says_that_a_version_is_being_read() {
    let list = || {
        ["v2", "v1"]
            .map(|tag| release(tag, "stable", false))
            .to_vec()
    };
    let mut add = checked(reply("v2", false, &["stable"], list()));
    assert!(!says(&add, "Checking"));
    click(&mut add, "settings:versions:tag:v1");
    assert!(says(&add, "Checking"));
    answer(&mut add, reply("v1", false, &[], vec![]));
    assert!(!says(&add, "Checking"));
    install(&mut add);
    assert!(!says(&add, "Checking"), "that is an install");
    let mut again = checked(only_tests());
    install(&mut again);
    answer(&mut again, refused("release-changed"));
    assert!(says(&again, "Checking"));
    let mut own = installed(json!(true), true);
    click(&mut own, INSTALLED);
    click(&mut own, NEXT);
    assert!(says(&own, "Checking"));
    answer(&mut own, refused("release-missing"));
    assert!(!says(&own, "Checking"));
}

/// An open page reads itself again once its install ended, also one that was refused before the
/// app ever saw it run; other jobs and a second look at the same list read nothing.
#[test]
fn an_open_page_reads_again_when_its_install_ended() {
    let reads = |app: &mut App, id: &str, state: &str| {
        let job = json!({"id": "j", "kind": EXTENSION_INSTALL, "updated": 1, "order": 1,
            "phase": {"state": state}, "payload": {"extension": {"id": id}}});
        let listed = json!({"jobs": [job], "summary": {}});
        let then = JobsThen::Listed("local".into());
        calls();
        let _ = app.update(Message::Downloads(downloads::Msg::Reply(then, Ok(listed))));
        let calls = calls().into_iter();
        calls.filter(|op| *op == "extensions.list").count()
    };
    let mut app = installed(json!(true), true);
    assert_eq!(reads(&mut app, "other", "failed"), 0);
    assert_eq!(reads(&mut app, "port", "running"), 0);
    assert_eq!(reads(&mut app, "port", "failed"), 1);
    assert_eq!(reads(&mut app, "port", "failed"), 0);
    let mut app = installed(json!(true), true);
    assert_eq!(reads(&mut app, "port", "completed"), 1);
    app.settings_page.pages.detail = None;
    assert_eq!(reads(&mut app, "port", "completed"), 0);
}

/// The way back to a release that came from Review keeps what Review asked for.
#[test]
fn cancel_after_review_keeps_the_tag_and_channel_it_asked_for() {
    let mut app = failed(json!(null));
    let job = &mut app.downloads.local.jobs[0];
    job.payload["extension"]["tag"] = json!("beta.9");
    job.payload["extension"]["channel"] = json!("testing");
    let _ = app.update(Message::Downloads(downloads::Msg::Press(REVIEW.into())));
    let others = vec![release("beta.10", "testing", true)];
    answer(
        &mut app,
        reply("beta.9", true, &["stable", "testing"], others),
    );
    click(&mut app, "settings:versions:tag:beta.10");
    answer(&mut app, reply("beta.10", true, &[], vec![]));
    click(&mut app, CANCEL);
    assert!(says(&app, "beta.9 · Test release"));
    install(&mut app);
    let want = json!({"hostId": "local", "confirmRunsAsUser": true, "url": URL,
        "channel": "testing", "tag": "beta.9", "agreed": agreed("beta.9")});
    assert_eq!(last(), ("extensions.install_release", want));
}

fn calls() -> Vec<&'static str> {
    CALLS.with(|calls| std::mem::take(&mut *calls.borrow_mut()))
}

/// A page that comes while a field is edited can have that field elsewhere. What is typed goes to
/// the field it was typed for, and the newer page is read once the editor closed.
#[test]
fn a_page_read_again_does_not_move_the_field_that_is_edited() {
    use crate::state::settings_pages::editor::Action;
    let field = |id: &str| json!({"kind": "text", "id": id, "label": id, "value": "old"});
    let section = |items: Vec<Value>, revision: &str| {
        let section = json!({"id": "s", "title": "S", "revision": revision, "items": items});
        json!({"page": {"sections": [section]}})
    };
    let told = |app: &mut App, page: Value| {
        let then = Then::Page(Page::Detail("port".into(), false));
        let _ = app.update(Message::Settings(Msg::Reply(then, Ok(page))));
    };
    let mut app = installed(json!(false), true);
    told(&mut app, section(vec![field("mine")], "r1"));
    click(&mut app, "settings:page:extension-field:0:0");
    assert!(app.settings_page.pages.editor.is_some());
    calls();
    let newer = || section(vec![field("other"), field("mine")], "r2");
    told(&mut app, newer());
    assert!(calls().is_empty(), "not while it is edited");
    let edit = |app: &mut App, action| {
        let _ = app.update(Message::Settings(Msg::Edit(action)));
    };
    edit(&mut app, Action::Enter(0, "typed".into()));
    edit(&mut app, Action::Done);
    assert!(app.settings_page.pages.editor.is_none());
    let items = |app: &App| {
        let page = &app.settings_page.pages.detail.as_ref().unwrap().page;
        page["sections"][0]["items"].clone()
    };
    assert_eq!(items(&app)[0]["id"], "mine");
    assert_eq!(items(&app)[0]["value"], "typed");
    let sent = calls();
    assert!(sent.contains(&"page.get"), "{sent:?}");
    // The typed value waits a moment before it is sent; this was the first write.
    let save = app.settings_page.pages.writes.ready(1).remove(0);
    assert_eq!(save.op, "page.set");
    assert_eq!(save.payload["section"], "s");
    assert_eq!(save.payload["values"], json!({"mine": "typed"}));
    told(&mut app, newer());
    assert_eq!(items(&app)[0]["id"], "other", "nothing holds it back now");
}

/// The four places and the failed row, for the owner's review.
#[test]
#[ignore = "writes PNGs to MYGS_SNAPSHOTS"]
fn test_release_snapshots() {
    let dir = std::env::var("MYGS_SNAPSHOTS").expect("set MYGS_SNAPSHOTS");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, language) in [("dark", Language::En), ("arabic", Language::Ar)] {
        let shot = |app: &mut App, place: &str| {
            app.language = language;
            app.input.mode = InputMode::Controller;
            paint(app, &format!("{dir}/{place}-{name}.png"));
        };
        shot(&mut checked(only_tests()), "1-install-confirmation");
        let mut page = installed(json!(true), true);
        shot(&mut page, "2-extension-page-and-update");
        click(&mut page, INSTALLED);
        shot(&mut page, "3-version-list");
        click(&mut page, NEXT);
        shot(&mut page, "4a-reading-this-version");
        let mut read = reply("1.0.0-beta.2", true, &[], vec![]);
        read["summary"]["method"]["programs"] = json!(["port", "setup"]);
        answer(&mut page, read);
        shot(&mut page, "4-install-this-version");
        shot(&mut failed(json!("port")), "5-failed-row-in-downloads");
        let mut again = checked(only_tests());
        again.language = language;
        install(&mut again);
        answer(&mut again, refused("release-changed"));
        answer(&mut again, only_tests());
        shot(&mut again, "6-changed-confirmation");
    }
}
