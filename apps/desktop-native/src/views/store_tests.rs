//! The Store on the owner's two sources as they were on 22 December 2026
//! (`store_fixture.json`: MyGS Add-ons and RecompGS, 32 entries in the host's order).
use super::*;

fn entries() -> Vec<Value> {
    serde_json::from_str(include_str!("store_fixture.json")).unwrap()
}

/// An entry's place in the listing, by its extension id.
fn at(id: &str) -> usize {
    entries().iter().position(|e| e["id"] == id).unwrap()
}

fn key(id: &str) -> String {
    format!("{TILE}{}", string(&entries()[at(id)]["repository"]))
}

const LONGSHOT: &str = "git.magicbean.dev/magicbeandev/longshot";

fn send(app: &mut App, msg: Msg) {
    let _ = app.update(Message::Store(msg));
}

fn pad(app: &mut App, action: &'static str) {
    let _ = app.update(Message::Pad(action, "xbox"));
}

fn focused(app: &App) -> &str {
    app.focus.focused.as_deref().unwrap_or_default()
}

fn list(app: &mut App, reply: Value) {
    send(app, Msg::Reply(Then::Listed, Ok(reply)));
}

fn items(app: &mut App, items: Vec<Value>) {
    list(app, json!({"ok": true, "items": items}));
}

fn says(app: &App, words: &str) -> bool {
    crate::accessibility::tests::labels(app)
        .iter()
        .any(|w| w == words)
}

/// The Store as the pad reaches it: Settings, Extensions, Extension store.
fn entered() -> App {
    let mut app = App::default();
    app.window_size = Size::new(1280., 820.);
    let _ = app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"view": "grid", "favorites": [], "hidden": [], "language": "en"},
        "profiles": [], "localAvailable": true,
    }))));
    let _ = app.update(Message::Open(Section::Settings));
    let _ = settings_view::choose(&mut app, "Extensions");
    let _ = app.update(Message::Settings(settings_view::Msg::Reply(
        crate::state::settings::Then::Page(crate::state::settings_pages::Then::Loaded(
            "Extensions",
        )),
        Ok(json!({"ok": true, "extensions": []})),
    )));
    app.input.mode = InputMode::Controller;
    app.focus.focus("settings:page:ext:store");
    pad(&mut app, "confirm");
    app
}

/// The listing by recomp, on its first tile.
fn filled() -> App {
    let mut app = entered();
    items(&mut app, entries());
    recomps(&mut app);
    app
}

fn recomps(app: &mut App) {
    send(app, Msg::Press("extstore:mode:recomps".into()));
    app.input.mode = InputMode::Controller;
    app.focus.focus(body_keys(app)[0].clone());
}

/// Longshot's details, opened by the pad.
fn longshot() -> App {
    let mut app = filled();
    app.focus.focus(key("longshot"));
    pad(&mut app, "confirm");
    app
}

#[test]
fn it_opens_on_its_categories_and_b_goes_to_the_library() {
    let mut app = entered();
    assert!(app.store.open);
    assert_eq!(focused(&app), ALL, "while it loads");
    items(&mut app, entries());
    assert_eq!(focused(&app), ALL, "the first category");
    pad(&mut app, "down");
    let first = focused(&app).to_owned();
    assert!(first.starts_with(GAME) && says(&app, "Recommended"));
    pad(&mut app, "confirm");
    assert!(focused(&app).starts_with(RECOMP));
    pad(&mut app, "back");
    assert_eq!(focused(&app), first);
    pad(&mut app, "back");
    assert!(!app.store.open);
    assert_eq!(app.route.section, Section::Library, "as from every tab");
}

#[test]
fn a_category_opens_with_its_filter_and_b_goes_back_to_the_front() {
    let mut app = entered();
    let _ = app.update(Message::Open(Section::Library));
    assert!(!app.store.open);
    let _ = app.update(Message::Open(Section::Store));
    items(&mut app, entries());
    app.input.mode = InputMode::Controller;
    pad(&mut app, "filters");
    assert!(!app.store.filters, "the front has none");
    pad(&mut app, "right");
    pad(&mut app, "right");
    assert_eq!(focused(&app), "extstore:mode:emulators");
    pad(&mut app, "confirm");
    assert_eq!(body_keys(&app), [key("kytyps5")]);
    assert_eq!(focused(&app), key("kytyps5"));
    pad(&mut app, "filters");
    assert!(app.store.filters);
    pad(&mut app, "back");
    assert!(!app.store.filters);
    pad(&mut app, "back");
    assert_eq!(focused(&app), "extstore:mode:emulators");
    assert_eq!(app.store.state.choice().mode, Mode::Front);
    // Nothing there yet: the page says so.
    for (mode, words) in [("extensions", "No extensions yet"), ("mods", "Coming soon")] {
        send(&mut app, Msg::Press(format!("{MODE}{mode}")));
        assert!(says(&app, words) && body_keys(&app).is_empty());
        app.input.mode = InputMode::Controller;
        pad(&mut app, "back");
        assert_eq!(focused(&app), format!("{MODE}{mode}"));
    }
}

#[test]
fn a_late_listing_leaves_a_player_who_moved_alone() {
    let mut app = entered();
    pad(&mut app, "right");
    let moved = focused(&app).to_owned();
    assert_ne!(moved, ALL);
    items(&mut app, entries());
    assert_eq!(focused(&app), moved);
}

#[test]
fn the_pad_walks_every_row_in_view_and_never_lands_on_back() {
    let mut app = filled();
    let g = geometry(&app);
    let bottom = app.window_size.height - tokens::FOOTER_HEIGHT;
    let rows = entries().len().div_ceil(g.cols);
    for _ in 1..rows {
        pad(&mut app, "down");
        let at = focused(&app).to_owned();
        assert!(at.starts_with(TILE), "{at}");
        let (_, rect, _) = layout(&app).into_iter().find(|(k, ..)| *k == at).unwrap();
        let top = rect.top - app.store.scroll;
        assert!(top >= g.top && top + rect.height <= bottom, "{at} at {top}");
    }
    assert!(app.store.scroll > 0.);
    for _ in 0..rows + 4 {
        pad(&mut app, "up");
        assert_ne!(focused(&app), BACK);
    }
    assert_eq!(app.store.scroll, 0.);
    for _ in 0..9 {
        pad(&mut app, "left");
        assert_ne!(focused(&app), BACK);
    }
}

#[test]
fn the_search_opens_over_the_page_and_closes_to_it() {
    let mut app = entered();
    items(&mut app, entries());
    assert!(crate::osk::field(&app, SEARCH).is_none(), "closed at first");
    pad(&mut app, "search");
    assert_eq!(focused(&app), SEARCH);
    assert!(says(&app, "Recommended"), "the page stays until one types");
    send(&mut app, Msg::Query("ocarina".into()));
    let ocarina = "extstore:game:the legend of zelda: ocarina of time";
    let found = body_keys(&app);
    assert_eq!(found[0], ocarina);
    let recomps: std::collections::HashSet<_> = found[1..].iter().cloned().collect();
    let all = ["heylisten", "longshot", "rekarina"].map(key);
    assert_eq!(recomps, all.into_iter().collect());
    assert!(says(&app, "Games") && says(&app, "Recomps"));
    send(&mut app, Msg::Query("ocarnia".into()));
    assert_eq!(body_keys(&app)[0], ocarina, "with a typing mistake");
    send(&mut app, Msg::Submit);
    assert_eq!(focused(&app), ocarina);
    app.input.mode = InputMode::Controller;
    pad(&mut app, "filters");
    assert!(app.store.filters, "a search can be narrowed");
    pad(&mut app, "back");
    pad(&mut app, "back");
    assert!(!app.store.finding && app.store.state.choice().query.is_empty());
    assert_eq!(focused(&app), FIND);
    pad(&mut app, "search");
    send(&mut app, Msg::Query("nothing at all".into()));
    assert!(says(&app, "No matches"));
    // The on-screen keyboard types into the same search.
    assert_eq!(
        crate::osk::field(&app, SEARCH).unwrap().value,
        "nothing at all"
    );
}

#[test]
fn a_recomps_page_says_what_the_listing_and_its_project_say() {
    let mut app = longshot();
    for word in ["Longshot", "MagicBeanDev", "2"] {
        let all = crate::accessibility::tests::labels(&app);
        assert!(
            all.iter().any(|label| label.contains(word)),
            "{word}: {all:?}"
        );
    }
    assert!(!says(&app, "All versions"), "nothing told yet");
    let release = |tag: &str, test: bool, notes: &str| {
        json!({"tag": tag, "prerelease": test,
        "published_at": "2026-12-23T07:23:35Z", "notes": notes})
    };
    let told = json!({"ok": true, "stars": 201, "downloads": 4576, "readme": "# Hello\nThere",
        "releases": [release("nightly-2", true, "- night"), release("v4.3.1", false, "- **Fixes** the bar")]});
    let about = Then::About(LONGSHOT.into());
    send(&mut app, Msg::Reply(about, Ok(told)));
    for words in [
        "v4.3.1",
        "4,576",
        "201",
        "New in v4.3.1",
        "Fixes the bar",
        "What you need",
    ] {
        assert!(says(&app, words), "{words}");
    }
    assert!(
        !says(&app, "nightly-2"),
        "a test version is not the version"
    );
    pad(&mut app, "down");
    assert_eq!(focused(&app), "extstore:read:versions");
    pad(&mut app, "confirm");
    assert!(says(&app, "night") && !says(&app, "Install"));
    let shown = crate::accessibility::tests::labels(&app);
    assert!(
        shown
            .iter()
            .any(|l| l.contains("nightly-2") && l.contains("Test version"))
    );
    pad(&mut app, "down");
    pad(&mut app, "back");
    assert_eq!(focused(&app), "extstore:read:versions");
    pad(&mut app, "down");
    pad(&mut app, "confirm");
    assert!(says(&app, "Hello") && says(&app, "There"));
    pad(&mut app, "back");
    pad(&mut app, "back");
    assert_eq!(focused(&app), key("longshot"));
}

#[test]
fn a_picture_that_does_not_decode_is_none_and_the_type_icon_stays() {
    let size = Size::new(112., 112.);
    let bad = json!({"ok": true, "type": "image/png", "base64": "AAAA"});
    let refused = json!({"ok": false, "code": "image-unavailable"});
    assert!(picture(&bad, size).is_none());
    assert!(picture(&refused, size).is_none());
    let mut bytes = std::io::Cursor::new(Vec::new());
    ::image::RgbaImage::new(400, 200)
        .write_to(&mut bytes, ::image::ImageFormat::Png)
        .unwrap();
    let good = bytes.into_inner();
    assert!(picture(&reply(&good), size).is_some());
    let mut app = filled();
    let icon = image(&entries()[0], "icon");
    send(&mut app, Msg::Picture(icon.clone(), None));
    assert!(!app.store.art.contains_key(&icon));
}

#[test]
fn a_source_choice_and_the_install_go_to_the_host() {
    let mut both = entries();
    let mine = at("longshot");
    let own = "mygs-extensions";
    both[mine]["sources"] = json!([both[mine]["sources"][0], {"id": own, "name": "MyGS Add-ons"}]);
    let mut app = entered();
    items(&mut app, both.clone());
    recomps(&mut app);
    app.focus.focus(key("longshot"));
    pad(&mut app, "confirm");
    pad(&mut app, "down");
    pad(&mut app, "down");
    assert_eq!(focused(&app), format!("{SOURCE}{own}"));
    pad(&mut app, "confirm");
    assert_eq!(app.store.state.busy[LONGSHOT], Busy::Choosing);
    both[mine]["source"] = json!(own);
    let chose = Msg::Reply(Then::Chose(LONGSHOT.into()), Ok(json!({"ok": true})));
    send(&mut app, chose);
    items(&mut app, both.clone());
    assert_eq!(app.store.state.details().unwrap()["source"], own);

    pad(&mut app, "up");
    pad(&mut app, "up");
    pad(&mut app, "confirm");
    let reply = json!({"ok": true, "url": "https://git.magicbean.dev/MagicBeanDev/Longshot",
        "store": {"source": own, "repository": LONGSHOT},
        "releases": [{"tag": "v1", "version": "1", "channel": "stable", "installable": true}],
        "channels": [{"id": "stable", "name": "Stable"}],
        "summary": {"url": "https://git.magicbean.dev/MagicBeanDev/Longshot", "agreed": "abc",
                    "id": "longshot", "name": "Longshot", "version": "1.2.0",
                    "method": {"kind": "recomp", "programs": ["longshot", "setup"]}}});
    send(
        &mut app,
        Msg::Reply(Then::Inspected(LONGSHOT.into()), Ok(reply)),
    );
    assert_eq!(app.route.modal, "settings-dialog");
    assert!(says(&app, "Runs: longshot, setup"));
    assert!(says(&app, "1.2.0"), "a stable version is named too");
    // It opens on Cancel. The consent first, then Install.
    assert_eq!(focused(&app), "settings:dialog:cancel");
    app.focus.focus("settings:versions:consent");
    pad(&mut app, "confirm");
    app.focus.focus("settings:dialog:ok");
    pad(&mut app, "confirm");
    assert!(app.route.modal.is_empty());
    assert_eq!(focused(&app), INSTALL);
    assert_eq!(app.store.state.busy[LONGSHOT], Busy::Installing);
    // A button without a press cannot show the focus it has.
    assert!(crate::accessibility::tests::pressable(&app, "Installing"));
    pad(&mut app, "confirm");
    assert_eq!(app.store.state.busy[LONGSHOT], Busy::Installing);
    assert!(app.route.modal.is_empty(), "one job at a time");
    both[mine]["installed"] = json!(true);
    let done = Msg::Reply(Then::Installed(LONGSHOT.into()), Ok(json!({"ok": true})));
    send(&mut app, done);
    items(&mut app, both);
    pad(&mut app, "confirm");
    assert!(!app.store.open, "Open goes to its page");
    assert_eq!(
        app.settings_page.pages.detail.as_ref().unwrap().id,
        "longshot"
    );
}

/// The Store's Install sends the inspected release, also after the recomp question, and a
/// release that changed comes back as a new confirmation on Cancel.
#[test]
fn a_test_release_from_the_store_installs_as_shown_and_is_checked_again_when_it_changed() {
    const CONSENT: &str = "settings:versions:consent";
    const OK: &str = "settings:dialog:ok";
    const CANCEL: &str = "settings:dialog:cancel";
    let url = "https://git.magicbean.dev/MagicBeanDev/Longshot";
    let entry = json!({"source": "s", "repository": LONGSHOT});
    let inspected = |tag: &str| {
        json!({"ok": true, "url": url, "store": entry,
            "channels": [{"id": "testing", "name": "Testing"}],
            "releases": [{"tag": "old", "version": "old", "channel": "testing",
                "installable": true, "prerelease": true}],
            "summary": {"url": url, "agreed": tag, "tag": tag, "version": tag,
                "name": "Longshot", "prerelease": true, "method": {"kind": "release"}}})
    };
    let told = |app: &mut App, then: fn(String) -> Then, reply: Value| {
        send(app, Msg::Reply(then(LONGSHOT.into()), Ok(reply)));
    };
    let press = |app: &mut App, key: &str| {
        app.focus.focus(key);
        pad(app, "confirm");
    };
    let mut want = json!({"hostId": "local", "confirmRunsAsUser": true, "url": url,
        "agreed": "beta.2",
        "store": entry});
    let mut app = longshot();
    pad(&mut app, "confirm");
    told(&mut app, Then::Inspected, inspected("beta.2"));
    assert!(says(&app, "beta.2 · Test release"));
    press(&mut app, CONSENT);
    press(&mut app, OK);
    assert_eq!(app.store.state.sent_install(LONGSHOT), Some(&want));

    let changes = crate::state::recomp_changes::tests::reply();
    told(&mut app, Then::Installed, changes.clone());
    app.settings_page.recomp.as_mut().unwrap().since = None;
    press(&mut app, OK);
    want["accept_file"] = changes["changes"]["file"].clone();
    assert_eq!(app.store.state.sent_install(LONGSHOT), Some(&want));

    let changed = "This version has changed. Check it again.";
    let refused = json!({"ok": false, "message": "raw", "error": {"code": "release-changed"}});
    told(&mut app, Then::Installed, refused.clone());
    assert_eq!(app.store.state.busy[LONGSHOT], Busy::Checking);
    assert!(app.route.modal.is_empty() && says(&app, changed));
    told(&mut app, Then::Inspected, inspected("beta.3"));
    assert!(says(&app, changed) && says(&app, "beta.3 · Test release"));
    assert_eq!(focused(&app), CANCEL);
    assert_eq!(app.store.state.sent_install(LONGSHOT), None, "not again");
    pad(&mut app, "confirm");
    assert_eq!(focused(&app), INSTALL);
    assert!(!says(&app, changed) && app.store.state.busy.is_empty());

    // Nothing there any more: the details say so.
    pad(&mut app, "confirm");
    told(&mut app, Then::Inspected, inspected("beta.3"));
    assert!(!says(&app, changed), "a first look has no reason to give");
    press(&mut app, CONSENT);
    press(&mut app, OK);
    told(&mut app, Then::Installed, refused);
    let gone = json!({"ok": false, "error": {"code": "release-missing"}});
    told(&mut app, Then::Inspected, gone);
    assert!(says(&app, "No release found."));
    assert_eq!(focused(&app), INSTALL);
}

/// A refusal that comes late, while another project is being read, stays with its own project.
#[test]
fn a_late_changed_release_says_nothing_on_another_projects_confirmation() {
    let changed = "This version has changed. Check it again.";
    let inspected = |app: &mut App, repository: &str, name: &str| {
        let reply = json!({"ok": true, "store": {"source": "s", "repository": repository},
            "summary": {"url": "https://example.org/a/b", "agreed": "c", "tag": "v1",
                "version": "v1", "name": name, "prerelease": false}});
        send(
            app,
            Msg::Reply(Then::Inspected(repository.into()), Ok(reply)),
        );
    };
    let mut app = longshot();
    pad(&mut app, "confirm");
    inspected(&mut app, LONGSHOT, "Longshot");
    for control in ["settings:versions:consent", "settings:dialog:ok"] {
        app.focus.focus(control);
        pad(&mut app, "confirm");
    }
    assert_eq!(app.store.state.busy[LONGSHOT], Busy::Installing);
    pad(&mut app, "back");
    app.focus.focus(key("melee-unlocked"));
    pad(&mut app, "confirm");
    pad(&mut app, "confirm");
    let refused = json!({"ok": false, "error": {"code": "release-changed"}});
    send(
        &mut app,
        Msg::Reply(Then::Installed(LONGSHOT.into()), Ok(refused)),
    );
    let other = string(&entries()[at("melee-unlocked")]["repository"]);
    assert_eq!(app.store.state.busy[&other], Busy::Checking);
    inspected(&mut app, &other, "Melee");
    assert!(says(&app, "Install Melee?") && !says(&app, changed));
    pad(&mut app, "back");
    pad(&mut app, "back");
    app.focus.focus(key("longshot"));
    pad(&mut app, "confirm");
    assert!(says(&app, changed), "it waits on its own project");
}

#[test]
fn the_store_has_the_gutter_of_every_page_and_says_when_it_reads_the_sources() {
    let mut app = entered();
    list(
        &mut app,
        json!({"ok": true, "items": [], "refreshing": true}),
    );
    assert_eq!(app.status_line(), "Reading sources");
    items(&mut app, entries());
    assert_ne!(app.status_line(), "Reading sources");
    for width in [800., 1280., 1920.] {
        app.window_size.width = width;
        let edge = layout(&app).into_iter();
        let edge = edge.map(|(_, r, _)| r.left + r.width).fold(0., f32::max);
        assert!(
            (edge - (width - tokens::gutter(width))).abs() < 0.1,
            "{width}: {edge}"
        );
    }
}

#[test]
fn retry_shows_only_where_a_press_repeats_what_was_refused() {
    let refused = || Ok(json!({"ok": false, "code": "source-unreachable"}));
    let mut app = longshot();
    app.store.state.busy.insert(LONGSHOT.into(), Busy::Choosing);
    send(
        &mut app,
        Msg::Reply(Then::Chose(LONGSHOT.into()), refused()),
    );
    assert!(says(&app, "The source could not be reached"));
    assert!(says(&app, "Install") && !says(&app, "Retry"));
    pad(&mut app, "confirm");
    send(
        &mut app,
        Msg::Reply(Then::Inspected(LONGSHOT.into()), refused()),
    );
    assert!(says(&app, "Retry") && !says(&app, "Install"));
    pad(&mut app, "confirm");
    assert_eq!(app.store.state.busy[LONGSHOT], Busy::Checking);
}

#[test]
fn b_on_the_confirmation_returns_to_install() {
    let mut app = longshot();
    pad(&mut app, "confirm");
    let reply = json!({"ok": true, "store": {"source": "s", "repository": LONGSHOT},
        "summary": {"url": "https://example.org/a/b", "agreed": "abc", "name": "Longshot"}});
    send(
        &mut app,
        Msg::Reply(Then::Inspected(LONGSHOT.into()), Ok(reply)),
    );
    assert!(!app.route.modal.is_empty());
    pad(&mut app, "back");
    assert!(app.route.modal.is_empty() && app.store.state.entry.is_none());
    assert_eq!(focused(&app), INSTALL);
}

#[test]
fn a_refused_inspect_is_worded_in_both_languages_and_the_details_stay_usable() {
    for (code, en, ar) in [
        (
            "release-missing",
            "No release found.",
            "لم يُعثر على أي إصدار.",
        ),
        (
            "release-package-missing",
            "This release has no Linux package MyGS can install.",
            "لا يحتوي هذا الإصدار على حزمة Linux يمكن لـ MyGS تثبيتها.",
        ),
        (
            "extension-manifest-missing",
            "This project is not set up for MyGS yet.",
            "هذا المشروع غير مهيأ لـ MyGS بعد.",
        ),
        (
            "something-new",
            "Could not complete the request",
            "تعذّر إكمال الطلب",
        ),
        (
            "release-checksum-mismatch",
            "The downloaded file does not match its checksum. Nothing was installed.",
            "لا يطابق الملف الذي تم تنزيله مجموع التحقق الخاص به. لم يُثبَّت شيء.",
        ),
        (
            "release-archive-unsafe",
            "This release's archive is not safe to unpack. Nothing was installed.",
            "فك ضغط أرشيف هذا الإصدار غير آمن. لم يُثبَّت شيء.",
        ),
    ] {
        // `code` beside `ok`, a typed error, or the bridge's own failure.
        for reply in [
            Ok(json!({"ok": false, "code": code, "error": code})),
            Ok(json!({"ok": false, "message": "raw", "error": {"code": code, "message": "raw"}})),
            Err(json!({"message": "raw", "code": code, "category": "conflict"})),
        ] {
            let mut app = longshot();
            pad(&mut app, "confirm");
            send(
                &mut app,
                Msg::Reply(Then::Inspected(LONGSHOT.into()), reply),
            );
            for (language, line) in [(i18n::Language::En, en), (i18n::Language::Ar, ar)] {
                app.language = language;
                assert!(says(&app, line), "{code}");
                assert!(!says(&app, "raw"));
            }
            app.language = i18n::Language::En;
            assert_eq!(focused(&app), INSTALL);
            pad(&mut app, "confirm");
            assert_eq!(app.store.state.busy[LONGSHOT], Busy::Checking, "again");
            pad(&mut app, "back");
            assert_eq!(focused(&app), key("longshot"));
        }
    }
}

#[test]
fn a_first_run_loads_polls_and_stops() {
    let first = json!({"ok": true, "items": [], "refreshing": true});
    let mut app = entered();
    assert!(!polls(&app));
    list(&mut app, first.clone());
    assert!(polls(&app) && app.store.state.waiting());
    assert!(says(&app, "Loading"));
    assert!(!says(&app, "No add-ons"));
    list(
        &mut app,
        json!({"ok": true, "items": entries(), "refreshing": true}),
    );
    assert!(says(&app, "Recommended"), "entries show meanwhile");
    assert!(polls(&app));
    pad(&mut app, "back");
    assert!(!polls(&app), "closed");
    let mut app = entered();
    list(&mut app, first);
    items(&mut app, vec![]);
    assert!(!polls(&app) && !app.store.state.waiting());
}

#[test]
fn an_empty_store_says_what_to_do_and_a_opens_sources() {
    let mut app = entered();
    items(&mut app, vec![]);
    assert!(says(&app, "No add-ons"));
    assert_eq!(focused(&app), ACTION);
    pad(&mut app, "confirm");
    assert!(!app.store.open);
    assert_eq!(app.settings_page.category, Some("Extensions"));
}

#[test]
fn a_failed_listing_offers_another_try_and_leaving_settings_closes_the_store() {
    let mut app = entered();
    send(&mut app, Msg::Reply(Then::Listed, Err(json!("no host"))));
    assert_eq!(focused(&app), ACTION);
    pad(&mut app, "confirm");
    items(&mut app, entries());
    assert_eq!(focused(&app), ALL);
    pad(&mut app, "next-section");
    assert!(!app.store.open);
}

#[test]
fn a_listing_never_takes_focus_from_the_tabs_the_window_or_the_footer() {
    let mut app = filled();
    let outside = [
        "nav:Library",
        "chrome:notifications",
        "chrome:exit",
        "footer:shortcuts",
    ];
    for key in outside {
        app.focus.focus(key);
        items(&mut app, entries());
        assert_eq!(focused(&app), key);
    }
    app.focus.focused = None;
    items(&mut app, entries());
    assert_eq!(app.focus.focused, None, "Tab left the page");
    // The card's own entry went: the first card.
    app.focus.focus(key("witch-time"));
    items(&mut app, entries()[..3].to_vec());
    assert_eq!(focused(&app), body_keys(&app)[0]);
    // The focused source went from open details: Install.
    let mut app = longshot();
    app.focus.focus(format!("{SOURCE}gone"));
    items(&mut app, entries());
    assert_eq!(focused(&app), INSTALL);
}

#[test]
fn the_search_key_does_nothing_on_the_details() {
    let mut app = longshot();
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "search"));
    assert_eq!(focused(&app), INSTALL);
    assert!(app.store.state.details().is_some());
}

#[test]
fn the_palette_opens_a_settings_page_in_place_of_the_store() {
    let mut app = filled();
    let _ = app.update(Message::Navigate(InputMode::Keyboard, "palette"));
    let _ = app.update(Message::Palette(crate::palette::Msg::Query(
        "appearance".into(),
    )));
    let _ = app.update(Message::Palette(crate::palette::Msg::Submit));
    assert!(!app.store.open);
    assert_eq!(app.settings_page.category, Some("Appearance"));
}

#[test]
fn a_picture_with_a_very_long_side_is_refused_in_every_format() {
    use ::image::ImageFormat::{Jpeg, Png, WebP};
    let size = Size::new(112., 112.);
    for format in [Png, Jpeg, WebP] {
        for (side, shown) in [(PICTURE_SIDE, true), (PICTURE_SIDE + 1, false)] {
            for (w, h) in [(side, 1), (1, side)] {
                let mut bytes = std::io::Cursor::new(Vec::new());
                let image = ::image::DynamicImage::ImageRgb8(::image::RgbImage::new(w, h));
                image.write_to(&mut bytes, format).unwrap();
                let art = picture(&reply(&bytes.into_inner()), size);
                assert_eq!(art.is_some(), shown, "{format:?} {w}x{h}");
            }
        }
    }
}

/// `extensions.store.image`'s reply for these bytes.
fn reply(bytes: &[u8]) -> Value {
    let kind = match bytes {
        [0xff, 0xd8, ..] => "image/jpeg",
        [b'R', b'I', b'F', b'F', ..] => "image/webp",
        _ => "image/png",
    };
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    json!({"ok": true, "type": kind, "base64": data})
}

/// Made-up games as a newer host lists them: two entries for each of the first three.
fn rich(app: &mut App, games: usize) {
    let entry = |i: usize, own: &str| {
        let platform = ["Nintendo 64", "PSP", "Wii"][i % 3];
        json!({"repository": format!("h/{own}/{i}"), "id": format!("{own}-{i}"),
            "name": format!("{own} {i:02}"), "publisher": own, "type": "recomp",
            "game": format!("Game {i:02}"), "origin": platform, "source": "s1",
            "source_name": "One", "sources": [{"id": "s1", "name": "One"}], "installed": false,
            "cover": true, "hero": i == 1, "icon": true, "stars": 3000 - i,
            "added": "2020-01-01", "updated": "2020-01-01", "genre": "Racing"})
    };
    let mut all: Vec<Value> = (0..games).map(|i| entry(i, "ann")).collect();
    all.extend((0..3).map(|i| entry(i, "bob")));
    all.push(
        json!({"repository": "h/x/no", "id": "no", "name": "Blocked", "type": "recomp",
        "game": "Game 00", "installable": false, "installed": false}),
    );
    items(app, all);
}

#[test]
fn a_games_page_has_its_story_and_a_card_for_every_recomp() {
    let mut app = entered();
    rich(&mut app, 40);
    pad(&mut app, "down");
    assert_eq!(
        focused(&app),
        "extstore:game:game 00",
        "once, however many recomps"
    );
    pad(&mut app, "confirm");
    let shown = |app: &App| -> Vec<String> {
        let all = layout(app).into_iter().map(|(key, ..)| key);
        all.filter(|key| key.starts_with(RECOMP)).collect()
    };
    let both = ["extstore:recomp:h/ann/0", "extstore:recomp:h/bob/0"];
    assert_eq!(
        shown(&app),
        both,
        "without the one that cannot be installed"
    );
    let story = json!({"ok": true, "summary": "A long way home.", "source": "Wikipedia",
        "pictures": ["art-1"]});
    send(
        &mut app,
        Msg::Reply(Then::Story("game 00".into()), Ok(story)),
    );
    assert!(says(&app, "A long way home.") && says(&app, "Wikipedia"));
    let pictures = place::pictures(&app);
    assert!(
        pictures
            .iter()
            .any(|(art, which, _)| art == "art-1" && *which == STORY)
    );
    pad(&mut app, "right");
    pad(&mut app, "confirm");
    assert!(app.store.state.details().is_some() && focused(&app) == INSTALL);
    pad(&mut app, "confirm");
    assert_eq!(app.store.state.busy["h/bob/0"], Busy::Checking);
    let reply = json!({"ok": true, "store": {"source": "s1", "repository": "h/bob/0"},
        "summary": {"url": "https://example.org/a/b", "agreed": "abc", "name": "bob 00"}});
    let told = Msg::Reply(Then::Inspected("h/bob/0".into()), Ok(reply));
    pad(&mut app, "back");
    assert_eq!(focused(&app), both[1]);
    send(&mut app, told);
    assert!(app.route.modal.is_empty(), "no question over another page");
    // Under the cards is the way to the mods, and Back leads the whole way out.
    pad(&mut app, "down");
    pad(&mut app, "right");
    assert_eq!(focused(&app), "extstore:way:mods");
    pad(&mut app, "confirm");
    assert!(says(&app, "Coming soon") && app.store.state.game.is_none());
}

#[test]
fn a_filters_chip_chooses_and_the_same_again_takes_it_back() {
    let mut app = entered();
    rich(&mut app, 40);
    pad(&mut app, "confirm");
    assert_eq!(app.store.state.choice().mode, Mode::Games);
    pad(&mut app, "filters");
    assert_eq!(focused(&app), filter::FIRST);
    pad(&mut app, "down");
    pad(&mut app, "down");
    assert!(focused(&app).starts_with("extstore:filter:platform:"));
    let wii = "extstore:filter:platform:Wii";
    app.focus.focus(wii);
    let games = body_keys(&app).len();
    pad(&mut app, "confirm");
    assert_eq!(app.store.state.choice().platform.as_deref(), Some("Wii"));
    assert!(body_keys(&app).len() < games && focused(&app) == wii);
    pad(&mut app, "confirm");
    assert_eq!(app.store.state.choice().platform, None);
    pad(&mut app, "confirm");
    send(&mut app, Msg::Press("extstore:filter:sort:name".into()));
    send(&mut app, Msg::Press("extstore:filter:reset".into()));
    assert!(!app.store.state.choice().changed());
    app.input.mode = InputMode::Controller;
    pad(&mut app, "back");
    assert!(app.store.open && !app.store.filters);
    assert_eq!(focused(&app), FILTERS);
}

#[test]
fn only_the_covers_in_sight_and_the_next_ones_are_wanted_and_built() {
    let mut app = entered();
    rich(&mut app, 2000);
    let wanted = place::pictures(&app);
    assert_eq!(wanted[0].1, "cover");
    assert!(wanted.len() < 60, "{} at once", wanted.len());
    let built = |app: &App| {
        let all = crate::accessibility::tests::labels(app);
        all.iter().filter(|l| l.starts_with("Game ")).count()
    };
    assert!(built(&app) < 80, "{} built", built(&app));
    // Far down the list what is there comes first.
    app.focus.focus("extstore:game:game 1500");
    drop(focus_moved(&mut app));
    let wanted: Vec<String> = place::pictures(&app).into_iter().map(|key| key.0).collect();
    assert!(wanted.contains(&"h/ann/1500".to_owned()) && !wanted.contains(&"h/ann/3".to_owned()));
    assert!(built(&app) < 80);
}

#[test]
fn pictures_out_of_sight_are_let_go_and_read_again() {
    let mut app = entered();
    rich(&mut app, 400);
    let art = Art::Image(iced::widget::image::Handle::from_rgba(1, 1, vec![0; 4]));
    for i in 0..=KEPT {
        let key = (format!("h/ann/{}", 399 - i), "cover", "s1".to_owned());
        send(&mut app, Msg::Picture(key, Some(art.clone())));
    }
    assert!(app.store.art.len() < 60, "{} kept", app.store.art.len());
}

#[test]
fn a_source_without_games_still_fills_the_front() {
    let mut app = entered();
    let one = |id: &str, kind: &str| {
        json!({"repository": format!("h/a/{id}"), "id": id, "name": id, "type": kind,
            "game": null, "installed": false})
    };
    items(
        &mut app,
        vec![one("Quartz", "emulator"), one("Loose", "recomp")],
    );
    assert!(says(&app, "Quartz") && says(&app, "Loose"));
    pad(&mut app, "down");
    pad(&mut app, "confirm");
    assert_eq!(focused(&app), INSTALL);
}

#[test]
fn a_genre_reads_as_a_word() {
    let words = ["rpg", "adventure", "Action"].map(front::genre_word);
    assert_eq!(words, ["RPG", "Adventure", "Action"]);
}

/// The library as the host lists it once an extension is installed.
fn library(app: &mut App, games: Value) {
    use crate::views::library::Msg as Library;
    let read = json!({"online": true, "games": games});
    let _ = app.update(Message::Library(Library::Read("local".into(), Ok(read))));
}

fn waiting(state: &str) -> Value {
    json!([{"id": "ext:longshot:1", "title": "Star Quest", "source": "longshot",
        "extension": "longshot", "recomp": true,
        "installed": state == "built", "install_state": state,
        "needs": "Your game dump",
        "needs_input": {"id": "dump", "label": "Your game dump", "kind": "file"}}])
}

#[test]
fn an_installed_recomp_says_what_comes_next_and_leads_to_its_game() {
    let mut app = longshot();
    let mut all = entries();
    all[at("longshot")]["installed"] = json!(true);
    let done = Msg::Reply(Then::Installed(LONGSHOT.into()), Ok(json!({"ok": true})));
    send(&mut app, done);
    items(&mut app, all);
    for (state, words) in [
        ("needs_input", "Choose game file"),
        ("not_built", "Set up"),
        ("stale", "Rebuild"),
        ("built", "Play"),
    ] {
        library(&mut app, waiting(state));
        assert!(says(&app, words), "{state}");
    }
    assert!(app.banners.items.is_empty(), "the button says it here");
    library(&mut app, waiting("needs_input"));
    pad(&mut app, "confirm");
    assert_eq!(app.route.section, Section::Library);
    assert_eq!(app.route.selected.as_deref(), Some("local:ext:longshot:1"));
    // What it sends on to the page opens the picker there.
    let choose = crate::views::game::Msg::Press("game:choose".into());
    let _ = app.update(Message::Game(choose));
    assert!(app.game.choosing);
}

#[test]
fn a_recomp_installed_meanwhile_is_announced_once_with_the_way_to_its_game() {
    let mut app = longshot();
    let done = Msg::Reply(Then::Installed(LONGSHOT.into()), Ok(json!({"ok": true})));
    send(&mut app, done);
    let _ = app.update(Message::Open(Section::Downloads));
    assert!(app.banners.items.is_empty(), "the library has no game yet");
    library(&mut app, waiting("needs_input"));
    let told: Vec<_> = app
        .banners
        .items
        .iter()
        .map(|t| t.message.clone())
        .collect();
    assert_eq!(told, ["Longshot is installed"]);
    let game = crate::state::banners::Action::OpenGame("ext:longshot:1".into());
    assert_eq!(app.banners.items[0].action, Some(game));
    library(&mut app, waiting("not_built"));
    assert_eq!(app.banners.items.len(), 1);
}

#[test]
fn settings_lead_from_a_recomp_to_its_game_and_from_an_emulator_to_none() {
    let mut app = longshot();
    library(&mut app, waiting("not_built"));
    let _ = ext_sources::open_extension(&mut app, "longshot");
    let _ = app.update(Message::Input(InputMode::Controller));
    let next = |app: &App| {
        app.settings_page
            .pages
            .detail
            .as_ref()
            .unwrap()
            .game
            .clone()
    };
    assert_eq!(next(&app), Some(("Star Quest".into(), "Set up".into())));
    let mut two = waiting("built");
    let mut other = two[0].clone();
    other["id"] = json!("ext:longshot:2");
    two.as_array_mut().unwrap().push(other);
    library(&mut app, two);
    assert_eq!(next(&app), None, "many games: none is the one");
    // An emulator with a single game.
    let mut one = waiting("built");
    one[0]["recomp"] = Value::Null;
    library(&mut app, one);
    assert_eq!(next(&app), None);
}

/// The page of the add-on asks; the game's own copy leads there, the owner's other copy does not.
#[test]
fn a_recomps_copy_leads_to_the_removal_of_its_add_on() {
    let mut app = longshot();
    let mut games = waiting("built");
    let own = json!({"id": "local:1", "title": "Star Quest", "source": "local", "installed": true});
    games.as_array_mut().unwrap().push(own);
    library(&mut app, games);
    let of = |id: &str| {
        let game = app.library.games.iter().find(|g| g.id == id).unwrap();
        next::extension_of(&app, game)
    };
    assert_eq!(
        (of("ext:longshot:1"), of("local:1")),
        (Some("longshot"), None)
    );
    let list = json!({"ok": true, "extensions": [{"id": "longshot", "name": "Longshot",
        "version": "1", "roles": ["launcher"]}]});
    app.settings_page.pages.extensions = list["extensions"].as_array().cloned();
    let _ = ext_sources::open_removal(&mut app, "longshot");
    let _ = app.update(Message::Input(InputMode::Controller));
    assert_eq!(focused(&app), "settings:page:ext:rm:longshot");
    pad(&mut app, "confirm");
    assert_eq!(app.route.modal, "settings-dialog", "it asks first");
}
