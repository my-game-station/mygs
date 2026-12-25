//! The served page (sheet 3.1) through the reference adapter, with temp profiles only.
use mygs_host::feature::TrustedClient;
use mygs_host::host_library::{
    GameRequest, HostLibrary, InProcessLibrary, PageOf, PageWrite, Refusal, RunState, Viewer,
    valid_key,
};
use mygs_page::{Description, Item, Section, SourceKind, ValueFrom};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

mod support;
use support::library_fixture::*;

const OWNER: &str = "11111111-2222-4333-8444-555555555555";
const OWNER_VIEW: Viewer<'static> = Viewer {
    client: OWNER,
    paired: false,
};

fn item<'a>(p: &'a Description, id: &str) -> &'a Item {
    mygs_page::validate::find(p, id).unwrap().1
}
fn find<'a>(p: &'a Description, id: &str) -> Option<&'a Item> {
    mygs_page::validate::find(p, id).map(|(_, i)| i)
}

struct Env {
    f: Fixture,
    lib: InProcessLibrary,
    clients: PathBuf,
}

fn env_with(timeouts: mygs_extension::supervisor::Timeouts) -> Env {
    let f = fixture();
    let clients = f.base.join("profile/clients");
    fs::create_dir_all(&clients).unwrap();
    let lib = InProcessLibrary::new(HostLibrary::new(f.inputs.clone(), timeouts));
    Env { f, lib, clients }
}

fn env() -> Env {
    env_with(timeouts())
}

#[tokio::test]
async fn no_jobs_feature_keeps_m1_page_usable() {
    let f = fixture();
    let clients = f.base.join("profile/clients");
    let open = || InProcessLibrary::new(HostLibrary::new(f.inputs.clone(), timeouts()));
    let offered = |enabled| put(&f.data, "mode", if enabled { b"jobs" } else { b"off" });
    let of = PageOf::Extension("testemu");

    // Seed an M1 cache stripped of job items. Advertising jobs must refresh it.
    let lib = open();
    let page = lib.page(of, OWNER_VIEW, &clients).await.unwrap();
    assert!(find(&page, "tools.build").is_none());
    assert!(f.data.parent().unwrap().join(".page-cache.json").is_file());
    drop(lib);
    offered(true);
    let lib = open();
    let page = lib.page(of, OWNER_VIEW, &clients).await.unwrap();
    assert!(find(&page, "tools.build").is_some());
    let game = lib
        .page(PageOf::Game(PS5), OWNER_VIEW, &clients)
        .await
        .unwrap();
    assert!(find(&game, "cheats.progress").is_some());
    drop(lib);

    offered(false);
    let lib = open();
    let page = lib.page(of, OWNER_VIEW, &clients).await.unwrap();
    assert!(find(&page, "speed").is_some());
    assert!(find(&page, "tools.build").is_none());
    let game = lib
        .page(PageOf::Game(PS5), OWNER_VIEW, &clients)
        .await
        .unwrap();
    assert!(find(&game, "cheats.fetch").is_some());
    assert!(find(&game, "cheats.build").is_none());
    assert!(find(&game, "cheats.progress").is_none());
}

#[tokio::test]
async fn cached_action_checks_do_not_restart_the_idle_adapter() {
    let e = env();
    put(&e.f.data, "mode", b"jobs");
    let pages = [
        (PageOf::Extension("testemu"), "tools.build"),
        (PageOf::Game(PS5), "cheats.build"),
    ];
    for (of, id) in pages {
        let page = e.lib.page(of, OWNER_VIEW, &e.clients).await.unwrap();
        assert!(find(&page, id).is_some());
    }

    e.lib.reap_idle().await;
    let pid = e.f.data.join("pid");
    fs::remove_file(&pid).unwrap();

    // The launch check reads this page (`Shared::check_launch_action`).
    let launch = e.lib.launch_page(PageOf::Game(PS5)).await.unwrap();
    assert!(find(&launch, "launch.cheats").is_some());
    assert!(!pid.exists(), "the launch check restarted the adapter");
    let refusal = e
        .lib
        .page_run(
            PageOf::Extension("testemu"),
            OWNER_VIEW,
            &e.clients,
            "tools.build",
        )
        .await
        .unwrap_err();
    assert_eq!(refusal.code, "item-unknown");
    assert!(!pid.exists(), "the page action check restarted the adapter");
}

/// `clients/<OWNER>/<relative>` holding `settings`, as the profile store writes it.
fn profile(clients: &Path, relative: &str, settings: serde_json::Value) {
    put(
        &clients.join(OWNER),
        relative,
        json!({"version": 1, "settings": settings})
            .to_string()
            .as_bytes(),
    );
}

#[tokio::test]
async fn a_game_page_is_stamped_and_resolves_values_in_scope_order() {
    let e = env();
    profile(
        &e.clients,
        &format!("games/{PS5}.json"),
        json!({"speed": "3"}),
    );
    e.lib.ensure_loaded().await;
    e.lib
        .call_extension(
            "testemu",
            "values.set",
            json!({"scope": "game", "game": PS5, "values": {"region": "us"}}),
        )
        .await
        .unwrap();
    let page = e
        .lib
        .page(PageOf::Game(PS5), OWNER_VIEW, &e.clients)
        .await
        .unwrap();
    assert_eq!(page.game.as_deref(), Some(PS5));
    let source = page.source.as_ref().unwrap();
    assert_eq!(
        (source.kind, source.id.as_str()),
        (SourceKind::Extension, "testemu")
    );
    assert_eq!(source.roles, ["emulator"]);
    assert_eq!(page.revision.len(), 16);
    let speed = item(&page, "speed");
    assert_eq!(
        (speed.value.clone(), speed.from),
        (json!(3), Some(ValueFrom::GameOnDevice))
    );
    let region = item(&page, "region");
    assert_eq!(
        (region.value.clone(), region.from),
        (json!("us"), Some(ValueFrom::Game))
    );
    let cheats = item(&page, "cheats");
    assert_eq!(
        (cheats.value.clone(), cheats.from),
        (json!([]), Some(ValueFrom::Default))
    );
    let roms = item(&page, "roms");
    assert!(
        roms.value.is_null() && roms.from.is_none(),
        "no value, no default"
    );
    assert!(page.sections.iter().all(|s| s.revision.len() == 16));
    assert!(
        find(&page, "cheats.build").is_none(),
        "job buttons are dropped in milestone 1"
    );
    let fetch = item(&page, "launch.cheats");
    assert!(
        fetch.icon.as_deref().is_some_and(valid_key),
        "icons are keys, never paths"
    );
    let icon = e
        .lib
        .icon("testemu", fetch.icon.as_deref().unwrap())
        .await
        .unwrap();
    assert_eq!(icon.data, SVG);
}

#[tokio::test]
async fn stored_protocol_1_values_keep_applying_and_misfits_fall_through() {
    let e = env();
    profile(
        &e.clients,
        &format!("games/{PS5}.json"),
        json!({"speed": "9"}),
    );
    profile(&e.clients, "emulators/testemu.json", json!({"speed": 2}));
    let page = e
        .lib
        .page(PageOf::Game(PS5), OWNER_VIEW, &e.clients)
        .await
        .unwrap();
    assert_eq!(
        (
            item(&page, "speed").value.clone(),
            item(&page, "speed").from
        ),
        (json!(2), Some(ValueFrom::Device))
    );
}

#[tokio::test]
async fn a_viewer_without_a_device_reads_no_device_layers_and_a_paired_one_no_host_paths() {
    let e = env();
    profile(
        &e.clients,
        &format!("games/{PS5}.json"),
        json!({"speed": "3"}),
    );
    let pc = Viewer {
        client: "",
        paired: false,
    };
    let page = e.lib.page(PageOf::Game(PS5), pc, &e.clients).await.unwrap();
    assert_eq!(item(&page, "speed").from, Some(ValueFrom::Default));
    assert!(find(&page, "roms").is_some(), "the owner sees path items");
    let paired = Viewer {
        client: OWNER,
        paired: true,
    };
    let page = e
        .lib
        .page(PageOf::Game(PS5), paired, &e.clients)
        .await
        .unwrap();
    assert!(
        find(&page, "roms").is_none(),
        "no path item on a paired device"
    );
    let content = serde_json::to_value(item(&page, "content")).unwrap();
    assert!(
        content.get("folder").is_none(),
        "no rows folder on a paired device"
    );
    let page = e
        .lib
        .page(PageOf::Extension("testemu"), paired, &e.clients)
        .await
        .unwrap();
    assert!(
        find(&page, "folders").is_none(),
        "no list item on a paired device"
    );
    assert!(page.game.is_none());
}

#[tokio::test]
async fn a_hung_adapter_fails_the_page_not_the_library() {
    let mut t = timeouts();
    t.describe = Duration::from_millis(300);
    let e = env_with(t);
    e.lib.ensure_loaded().await;
    fs::write(e.f.data.join("mode"), "page-hang").unwrap();
    let err = e
        .lib
        .page(PageOf::Game(PS5), OWNER_VIEW, &e.clients)
        .await
        .unwrap_err();
    assert_eq!((err.status, err.code), (503, "extension-unavailable"));
    assert!(
        e.lib
            .0
            .lock()
            .await
            .games()
            .iter()
            .any(|g| g.source == "testemu")
    );
    fs::remove_file(e.f.data.join("mode")).unwrap();
    assert!(
        e.lib
            .page(PageOf::Game(PS5), OWNER_VIEW, &e.clients)
            .await
            .is_ok(),
        "a later call works"
    );
}

/// A page whose describe was under way when the extension's pages were dropped may be from
/// before the change: it is served, and the next request describes it again.
#[tokio::test]
async fn a_page_dropped_while_it_is_described_is_not_cached() {
    let e = env();
    e.lib.ensure_loaded().await;
    fs::write(e.f.data.join("mode"), "page-hang").unwrap();
    let page = || e.lib.page(PageOf::Game(PS5), OWNER_VIEW, &e.clients);
    let change = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        e.lib.0.lock().await.clear_page("testemu");
        fs::remove_file(e.f.data.join("mode")).unwrap();
    };
    let (first, ()) = tokio::join!(page(), change);
    first.unwrap();
    let described = e.f.data.join("last-describe-params.json");
    fs::remove_file(&described).unwrap();
    page().await.unwrap();
    assert!(described.is_file(), "the older page was cached");
    fs::remove_file(&described).unwrap();
    page().await.unwrap();
    assert!(!described.exists(), "a page nothing changed is cached");
}

#[tokio::test]
async fn an_invalid_extension_page_keeps_the_library() {
    let e = env();
    let dup = json!({"id": "dup", "surface": "panel", "title": "Dup", "items": [
        {"id": "a", "kind": "info", "label": "A", "text": "a"}]});
    fs::write(
        e.f.data.join("page.json"),
        json!({"sections": [dup, dup]}).to_string(),
    )
    .unwrap();
    e.lib.ensure_loaded().await;
    assert!(
        e.lib
            .0
            .lock()
            .await
            .games()
            .iter()
            .any(|g| g.source == "testemu")
    );
    let err = e
        .lib
        .page(PageOf::Extension("testemu"), OWNER_VIEW, &e.clients)
        .await
        .unwrap_err();
    assert_eq!((err.status, err.code), (503, "extension-unavailable"));
}

#[tokio::test]
async fn the_extension_page_is_served_for_a_disabled_extension() {
    let e = env();
    let ids = |p: &Description| p.sections.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
    let before = e
        .lib
        .page(PageOf::Extension("testemu"), OWNER_VIEW, &e.clients)
        .await
        .unwrap();
    assert_eq!(item(&before, "speed").from, Some(ValueFrom::Default));
    fixture_installer(
        e.f.inputs.extensions.clone(),
        e.f.base.join("fx-testemu/gh"),
    )
    .set_enabled("testemu", false)
    .unwrap();
    e.lib.reload().await;
    profile(&e.clients, "emulators/testemu.json", json!({"speed": 2}));
    let after = e
        .lib
        .page(PageOf::Extension("testemu"), OWNER_VIEW, &e.clients)
        .await
        .unwrap();
    assert_eq!(ids(&after), ids(&before));
    assert_eq!(item(&after, "speed").from, Some(ValueFrom::Device));
    let supervisor = e.lib.0.lock().await.supervisor("testemu").unwrap();
    assert!(!supervisor.running().await, "the adapter is stopped again");
    let err = e
        .lib
        .page(PageOf::Game(PS5), OWNER_VIEW, &e.clients)
        .await
        .unwrap_err();
    assert_eq!((err.status, err.code), (409, "extension-disabled"));
}

#[tokio::test]
async fn unknown_games_and_extensions_are_refused() {
    let e = env();
    let err = e
        .lib
        .page(PageOf::Game(&"cd".repeat(32)), OWNER_VIEW, &e.clients)
        .await
        .unwrap_err();
    assert_eq!((err.status, err.code), (404, "game-unknown"));
    let err = e
        .lib
        .page(PageOf::Extension("nothere"), OWNER_VIEW, &e.clients)
        .await
        .unwrap_err();
    assert_eq!((err.status, err.code), (404, "extension-unknown"));
}

#[tokio::test]
async fn hidden_locked_cards_lose_their_image() {
    let e = env();
    let t1 = e.f.data.join("t1.png");
    let t2 = e.f.data.join("t2.png");
    fs::write(&t1, PNG).unwrap();
    fs::write(&t2, PNG).unwrap();
    put(
        &e.f.data,
        &format!("trophies/{PS5}.json"),
        json!([
            {"id": "0-1", "label": "Secret", "hidden": true, "unlocked": false, "image": t1},
            {"id": "0-2", "label": "Open", "unlocked": true, "image": t2},
        ])
        .to_string()
        .as_bytes(),
    );
    let page = e
        .lib
        .page(PageOf::Game(PS5), OWNER_VIEW, &e.clients)
        .await
        .unwrap();
    let mygs_page::Kind::Cards { cards } = &item(&page, "trophies").kind else {
        panic!("trophies is a cards item");
    };
    assert!(
        cards[0].image.is_none(),
        "a hidden locked card has no image"
    );
    let key = cards[1].image.as_deref().unwrap();
    assert!(valid_key(key), "images are keys, never paths");
    let image = e.lib.icon("testemu", key).await.unwrap();
    assert_eq!(
        (image.data.as_slice(), image.content_type),
        (PNG, "image/png")
    );
}

#[tokio::test]
async fn the_extension_page_from_a_refresh_drops_job_buttons_and_keys_card_images() {
    let e = env();
    let art = e.f.data.join("art.png");
    fs::write(&art, PNG).unwrap();
    let extra = json!({"id": "test.extra", "surface": "panel", "title": "Extra", "items": [
        {"id": "extra.build", "kind": "button", "label": "Build", "job": true},
        {"id": "extra.cards", "kind": "cards", "label": "Cards",
         "cards": [{"id": "c", "label": "Card", "unlocked": true, "image": art}]}
    ]});
    fs::write(
        e.f.data.join("page.json"),
        json!({"sections": [extra]}).to_string(),
    )
    .unwrap();
    // The library refresh describes the extension page; page.get serves that copy.
    e.lib.ensure_loaded().await;
    let paired = Viewer {
        client: OWNER,
        paired: true,
    };
    let page = e
        .lib
        .page(PageOf::Extension("testemu"), paired, &e.clients)
        .await
        .unwrap();
    assert!(
        find(&page, "extra.build").is_none(),
        "job buttons are dropped"
    );
    let mygs_page::Kind::Cards { cards } = &item(&page, "extra.cards").kind else {
        panic!("extra.cards is a cards item");
    };
    let key = cards[0].image.as_deref().unwrap();
    assert!(valid_key(key), "images are keys, never paths");
    let image = e.lib.icon("testemu", key).await.unwrap();
    assert_eq!(image.data.as_slice(), PNG);
}

#[tokio::test]
async fn page_changed_without_a_game_drops_the_cached_extension_page() {
    let e = env();
    let page = e
        .lib
        .page(PageOf::Extension("testemu"), OWNER_VIEW, &e.clients)
        .await
        .unwrap();
    assert!(find(&page, "late").is_none());
    let late = json!({"id": "test.late", "surface": "panel", "title": "Late", "items": [
        {"id": "late", "kind": "info", "label": "Late", "text": "late"}]});
    fs::write(
        e.f.data.join("page.json"),
        json!({"sections": [late]}).to_string(),
    )
    .unwrap();
    e.lib
        .call_extension(
            "testemu",
            "emit",
            json!({"event": {"method": "page.changed", "params": {}}}),
        )
        .await
        .unwrap();
    // The event is sent before the reply; give the reader a moment to pass it on.
    tokio::time::sleep(Duration::from_millis(100)).await;
    e.lib.0.lock().await.take_events();
    let page = e
        .lib
        .page(PageOf::Extension("testemu"), OWNER_VIEW, &e.clients)
        .await
        .unwrap();
    assert!(find(&page, "late").is_some(), "the page is described again");
}

fn section<'a>(p: &'a Description, id: &str) -> &'a Section {
    p.sections.iter().find(|s| s.id == id).unwrap()
}

fn values(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

fn code(r: Result<Description, Refusal>) -> (u16, &'static str) {
    let (status, code, _) = refused(r);
    (status, code)
}

fn refused(r: Result<Description, Refusal>) -> (u16, &'static str, String) {
    let e = r.unwrap_err();
    (e.status, e.code, e.message)
}

impl Env {
    async fn set(
        &self,
        of: PageOf<'_>,
        viewer: Viewer<'_>,
        section: &str,
        revision: &str,
        pairs: &[(&str, Value)],
        running: Option<&str>,
    ) -> Result<Description, Refusal> {
        let write = PageWrite {
            section: section.into(),
            revision: revision.into(),
            values: values(pairs),
        };
        self.lib
            .page_set(of, viewer, &self.clients, write, running)
            .await
    }

    async fn revision(&self, of: PageOf<'_>, section_id: &str) -> String {
        let page = self.lib.page(of, OWNER_VIEW, &self.clients).await.unwrap();
        section(&page, section_id).revision.clone()
    }

    fn stored_game(&self) -> Value {
        let file = self.clients.join(format!("{OWNER}/games/{PS5}.json"));
        serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
    }
}

const GAME: PageOf<'static> = PageOf::Game(PS5);
const EXT: PageOf<'static> = PageOf::Extension("testemu");

#[tokio::test]
async fn a_write_lands_in_its_own_scope_and_returns_the_new_page() {
    let e = env();
    profile(
        &e.clients,
        &format!("games/{PS5}.json"),
        json!({"language": "en"}),
    );
    let rev = e.revision(GAME, "test.settings").await;
    let page = e
        .set(
            GAME,
            OWNER_VIEW,
            "test.settings",
            &rev,
            &[("speed", json!("4")), ("region", json!("us"))],
            None,
        )
        .await
        .unwrap();
    assert_eq!(item(&page, "speed").value, json!(4));
    assert_eq!(
        e.stored_game(),
        json!({"version": 1, "settings": {"language": "en", "speed": 4}}),
        "typed, other keys kept, and region went to the adapter"
    );
    let region = item(&page, "region");
    assert_eq!(
        (region.value.clone(), region.from),
        (json!("us"), Some(ValueFrom::Game))
    );
    assert_ne!(section(&page, "test.settings").revision, rev);
}

#[tokio::test]
async fn the_second_write_from_one_revision_is_stale() {
    let e = env();
    let rev = e.revision(GAME, "test.settings").await;
    e.set(
        GAME,
        OWNER_VIEW,
        "test.settings",
        &rev,
        &[("speed", json!(3))],
        None,
    )
    .await
    .unwrap();
    let second = e
        .set(
            GAME,
            OWNER_VIEW,
            "test.settings",
            &rev,
            &[("speed", json!(2))],
            None,
        )
        .await;
    assert_eq!(refused(second).1, "page-stale");
    assert_eq!(e.stored_game()["settings"]["speed"], json!(3));
}

#[tokio::test]
async fn writes_are_refused_while_running_for_unknown_items_and_bad_values() {
    let e = env();
    let rev = e.revision(GAME, "test.settings").await;
    let r = e
        .set(
            GAME,
            OWNER_VIEW,
            "test.settings",
            &rev,
            &[("speed", json!(2))],
            Some(PS5),
        )
        .await;
    assert_eq!(code(r), (409, "game-running"));
    let r = e
        .set(
            GAME,
            OWNER_VIEW,
            "test.settings",
            &rev,
            &[("trophies", json!(1))],
            None,
        )
        .await;
    assert_eq!(code(r), (404, "item-unknown"));
    let r = e
        .set(
            GAME,
            OWNER_VIEW,
            "test.settings",
            &rev,
            &[("cheats", json!([]))],
            None,
        )
        .await;
    assert_eq!(refused(r).1, "item-unknown", "an item of another section");
    let r = e
        .set(
            GAME,
            OWNER_VIEW,
            "test.settings",
            &rev,
            &[("speed", json!(9))],
            None,
        )
        .await;
    assert_eq!(code(r), (400, "value-invalid"));
    assert!(
        !e.clients.join(OWNER).join("games").exists(),
        "nothing stored"
    );
    let page = e
        .set(
            GAME,
            OWNER_VIEW,
            "test.settings",
            &rev,
            &[("speed", json!(4))],
            None,
        )
        .await
        .unwrap();
    let rev = section(&page, "test.settings").revision.clone();
    let page = e
        .set(
            GAME,
            OWNER_VIEW,
            "test.settings",
            &rev,
            &[("speed", Value::Null)],
            None,
        )
        .await
        .unwrap();
    assert_eq!(item(&page, "speed").from, Some(ValueFrom::Default));
    assert_eq!(e.stored_game(), json!({"version": 1, "settings": {}}));
}

#[tokio::test]
async fn paired_viewers_may_not_write_machine_or_host_path_items() {
    let e = env();
    fs::write(
        e.f.data.join("page.json"),
        json!({"sections": [{"id": "test.private", "surface": "panel", "title": "Private", "items": [
            {"id": "machine-speed", "kind": "number", "label": "Machine speed", "scope": "machine",
             "min": 1, "max": 4, "default": 1},
            {"id": "device-list", "kind": "list", "label": "List", "scope": "device"},
            {"id": "device-secret", "kind": "secret", "label": "Secret", "scope": "device"},
            {"id": "device-own", "kind": "switch", "label": "Own", "scope": "device", "reach": "host"},
            {"id": "device-mode", "kind": "choice", "label": "Mode", "scope": "device", "options": [
                {"value": "a", "label": "A"}, {"value": "b", "label": "B", "reach": "host"}]},
            {"id": "device-held", "kind": "choice", "label": "Held", "scope": "device", "default": "b",
             "options": [{"value": "a", "label": "A"}, {"value": "b", "label": "B", "reach": "host"}]}
        ]}]}).to_string(),
    )
    .unwrap();
    let paired = Viewer {
        client: OWNER,
        paired: true,
    };
    let page = e.lib.page(EXT, paired, &e.clients).await.unwrap();
    let rev = section(&page, "test.general").revision.clone();
    let r = e
        .set(
            EXT,
            paired,
            "test.general",
            &rev,
            &[("folders", json!(["/x"]))],
            None,
        )
        .await;
    assert_eq!(
        code(r),
        (403, "owner-only"),
        "hidden, so owner-only, not unknown"
    );
    let rev = &section(&page, "test.private").revision;
    let game = e.lib.page(GAME, paired, &e.clients).await.unwrap();
    let game_rev = &section(&game, "test.settings").revision;
    let owner_ext = e.lib.page(EXT, OWNER_VIEW, &e.clients).await.unwrap();
    let owner_game = e.lib.page(GAME, OWNER_VIEW, &e.clients).await.unwrap();
    for (of, section, revision, id, value) in [
        (EXT, "test.private", rev, "machine-speed", json!(3)),
        (EXT, "test.private", rev, "device-list", json!(["fixture"])),
        (EXT, "test.private", rev, "device-secret", json!("fixture")),
        (EXT, "test.private", rev, "device-own", json!(true)),
        (EXT, "test.private", rev, "device-mode", json!("b")),
        (EXT, "test.private", rev, "device-mode", Value::Null),
        (EXT, "test.private", rev, "device-held", json!("a")),
        (
            GAME,
            "test.settings",
            game_rev,
            "roms",
            json!("/fixture/roms"),
        ),
    ] {
        let r = e
            .set(of, paired, section, revision, &[(id, value)], None)
            .await;
        assert_eq!(code(r), (403, "owner-only"), "{id}");
    }
    assert_eq!(
        e.lib.page(EXT, OWNER_VIEW, &e.clients).await.unwrap(),
        owner_ext
    );
    assert_eq!(
        e.lib.page(GAME, OWNER_VIEW, &e.clients).await.unwrap(),
        owner_game
    );

    let rev = &section(&page, "test.general").revision;
    let page = e
        .set(
            EXT,
            paired,
            "test.general",
            rev,
            &[("speed", json!(2))],
            None,
        )
        .await
        .unwrap();
    assert_eq!(item(&page, "speed").from, Some(ValueFrom::Device));
    let stored: Value = serde_json::from_slice(
        &fs::read(e.clients.join(format!("{OWNER}/emulators/testemu.json"))).unwrap(),
    )
    .unwrap();
    assert_eq!(stored, json!({"version": 1, "settings": {"speed": 2}}));
}

#[tokio::test]
async fn a_button_runs_and_the_page_is_described_again() {
    let e = env();
    put(
        &e.f.data,
        &format!("remote/{PS5}.json"),
        json!([{"id": "inf_health", "label": "Infinite health"}])
            .to_string()
            .as_bytes(),
    );
    let before = e.lib.page(GAME, OWNER_VIEW, &e.clients).await.unwrap();
    let entries = |p: &Description| match &item(p, "cheats").kind {
        mygs_page::Kind::ToggleList { entries, .. } => entries.len(),
        _ => panic!("cheats is a toggle list"),
    };
    assert_eq!(entries(&before), 0);
    let (message, page) = e
        .lib
        .page_run(GAME, OWNER_VIEW, &e.clients, "cheats.fetch")
        .await
        .unwrap();
    assert_eq!(message.as_deref(), Some("Installed cheats."));
    assert_eq!(entries(&page), 1, "the cached page was dropped");
    let err = e
        .lib
        .page_run(GAME, OWNER_VIEW, &e.clients, "launch.cheats")
        .await
        .unwrap_err();
    assert_eq!((err.status, err.code), (404, "item-unknown"));
    let paired = Viewer {
        client: OWNER,
        paired: true,
    };
    let err = e
        .lib
        .page_run(GAME, paired, &e.clients, "cheats.fetch")
        .await
        .unwrap_err();
    assert_eq!((err.status, err.code), (403, "owner-only"));
    fs::remove_file(e.f.data.join(format!("remote/{PS5}.json"))).unwrap();
    let err = e
        .lib
        .page_run(GAME, OWNER_VIEW, &e.clients, "cheats.fetch")
        .await
        .unwrap_err();
    assert_eq!(
        (err.status, err.code, err.message.as_str()),
        (
            409,
            "action-failed",
            "No cheat file is available for this game."
        )
    );
}

#[tokio::test]
async fn an_adapter_refusal_saves_nothing() {
    let e = env();
    let rev = e.revision(EXT, "test.general").await;
    fs::write(e.f.data.join("settings-error"), "No.").unwrap();
    let r = e
        .set(
            EXT,
            OWNER_VIEW,
            "test.general",
            &rev,
            &[("speed", json!(4)), ("folders", json!(["/roms"]))],
            None,
        )
        .await;
    assert_eq!(refused(r), (400, "value-invalid", "No.".to_owned()));
    assert!(!e.clients.join(OWNER).join("emulators").exists());
    fs::remove_file(e.f.data.join("settings-error")).unwrap();
    let r = e
        .set(
            EXT,
            OWNER_VIEW,
            "test.general",
            &rev,
            &[("speed", json!(99))],
            None,
        )
        .await;
    assert_eq!(code(r), (400, "value-invalid"));
    let machine = e
        .lib
        .call_extension("testemu", "values.get", json!({"scope": "machine"}))
        .await
        .unwrap();
    assert_eq!(machine["values"], json!({}));
}

// Launch values, variants and `writable` (sheet 2.8, 3.4).

fn owner() -> mygs_host::feature::TrustedClient {
    mygs_host::feature::TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: OWNER.into(),
        name: "Owner".into(),
    }
}

impl Env {
    /// Resolve game `a` for the local owner, as the daemon's launch path does.
    async fn launch(
        &self,
        action: Option<&str>,
    ) -> anyhow::Result<mygs_host::resolver::ResolvedLaunch> {
        use mygs_host::resolver::{InProcessResolver, LaunchRequest, LaunchResolver};
        let r = InProcessResolver {
            library: self.lib.clone(),
            clients: self.clients.clone(),
            local_owner: Some(OWNER.into()),
        };
        let client = owner();
        let target = mygs_host::StreamTarget {
            quality: None,
            aspect: Some(mygs_host::AspectMode::Fit),
            fullscreen: None,
            hide_cursor: Some(true),
            refresh_rate: None,
            vrr: None,
            follow_game: false,
            screen: None,
            width: 1280,
            height: 720,
            fps: 60,
        };
        r.resolve(LaunchRequest {
            client: &client,
            game_id: &ext_id("a"),
            target: Some(target),
            local: true,
            capture: mygs_host::CaptureMethod::Streamscope,
            launch_action: action,
            runtime_runner_id: None,
        })
        .await
    }

    fn plan_params(&self) -> Option<Value> {
        let bytes = fs::read(self.f.data.join("last-plan-params.json")).ok()?;
        Some(serde_json::from_slice(&bytes).unwrap())
    }
}

#[tokio::test]
async fn launch_plan_gets_resolved_values_registry_keys_and_the_variant() {
    let e = env();
    profile(
        &e.clients,
        &format!("games/{}.json", ext_id("a")),
        json!({"speed": 3}),
    );
    e.lib.ensure_loaded().await;
    e.lib
        .call_extension(
            "testemu",
            "values.set",
            json!({"scope": "game", "game": "a", "values": {"region": "us"}}),
        )
        .await
        .unwrap();
    let resolved = e.launch(Some("launch.cheats")).await.unwrap();
    assert!(
        resolved
            .game
            .args
            .windows(2)
            .any(|w| w == ["--variant", "launch.cheats"]),
        "{:?}",
        resolved.game.args
    );
    let params = e.plan_params().unwrap();
    // volume is an extension page device item (sheet 2.14): device-wide, still sent
    assert_eq!(
        params["values"],
        json!({"speed": 3, "region": "us", "cheats": [], "volume": 50})
    );
    assert_eq!(params["variant"], "launch.cheats");
    for key in [
        "display.resolution",
        "display.fps",
        "display.hdr",
        "input.controller",
    ] {
        assert!(params["standard"].get(key).is_some(), "{key}");
    }
    assert!(params.get("player").is_none() && params.get("action").is_none());
}

#[tokio::test]
async fn confirmed_live_item_uses_the_next_launch_store() {
    use mss_capture::OutputMode;
    use mygs_host::live_settings::{LiveCapture, LiveContext, LiveResult};

    let e = env();
    let game = ext_id("a");
    fs::write(
        e.f.data.join("page.json"),
        json!({
            "remove": ["test.settings"],
            "sections": [{
                "id":"test.live", "surface":"panel", "tab":"source", "title":"Settings",
                "items":[{
                    "id":"speed","label":"Speed","kind":"number","min":1,"max":4,
                    "scope":"game_on_device","restart":"live","default":1
                }, {
                    "id":"held","label":"Held","kind":"choice","scope":"game_on_device",
                    "restart":"live","default":"b","options":[
                        {"value":"a","label":"A"}, {"value":"b","label":"B","reach":"host"}]
                }]
            }]
        })
        .to_string(),
    )
    .unwrap();
    let ctx = LiveContext {
        capture: LiveCapture::None,
        current: OutputMode {
            width: 1280,
            height: 720,
            fps: 60,
        },
        display: Some((1280, 720)),
        producer_version: Some(2),
    };
    let plan = e
        .lib
        .prepare_live(
            &game,
            OWNER_VIEW,
            &e.clients,
            &ctx,
            json!({"speed":2}).as_object().unwrap().clone(),
        )
        .await
        .unwrap();
    let paired = Viewer {
        client: OWNER,
        paired: true,
    };
    for (viewer, id, value, refused) in [
        (paired, "held", json!("a"), Some("owner-only")),
        (paired, "speed", json!(2), None),
        (OWNER_VIEW, "held", json!("a"), None),
    ] {
        let values = [(id.to_owned(), value)].into_iter().collect();
        let plan = e.lib.prepare_live(&game, viewer, &e.clients, &ctx, values);
        assert_eq!(
            plan.await.err().map(|f| f.code.to_string()).as_deref(),
            refused,
            "{id}"
        );
    }
    let path = e.clients.join(OWNER).join(format!("games/{game}.json"));
    assert!(!path.exists());
    let mut result = LiveResult {
        applied: Default::default(),
        values: json!({"speed":2,"extra":4}).as_object().unwrap().clone(),
        refused: BTreeMap::new(),
    };
    assert!(
        e.lib
            .save_live_items(&game, OWNER_VIEW, &e.clients, &plan, &result, || true)
            .await
            .is_err()
    );
    result.values.remove("extra");
    result.values.insert("speed".into(), json!("wrong type"));
    assert!(
        e.lib
            .save_live_items(&game, OWNER_VIEW, &e.clients, &plan, &result, || true)
            .await
            .is_err()
    );
    result.values.insert("speed".into(), json!(2));
    let error = e
        .lib
        .save_live_items(&game, OWNER_VIEW, &e.clients, &plan, &result, || false)
        .await
        .unwrap_err();
    assert_eq!(error.code, "not-playing");
    assert!(!path.exists());
    e.lib
        .save_live_items(&game, OWNER_VIEW, &e.clients, &plan, &result, || true)
        .await
        .unwrap();

    let stored: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(stored["settings"], json!({"speed":2}));
    e.launch(None).await.unwrap();
    assert_eq!(e.plan_params().unwrap()["values"]["speed"], 2);
}

#[tokio::test]
async fn an_unknown_variant_is_refused_before_launch_plan() {
    let e = env();
    for action in ["nope", "cheats.fetch", "speed"] {
        let err = e.launch(Some(action)).await.unwrap_err();
        assert!(
            matches!(
                err.downcast_ref::<mygs_host::resolver::ResolveError>(),
                Some(mygs_host::resolver::ResolveError::LaunchAction)
            ),
            "{action}: {err:#}"
        );
    }
    assert!(e.plan_params().is_none());
}

#[tokio::test]
async fn writable_folders_are_created_and_install_or_outside_paths_refused() {
    use std::os::unix::fs::PermissionsExt;
    let e = env();
    let saves = e.f.data.join("saves/a");
    fs::write(
        e.f.data.join("plan.json"),
        json!({"writable": [saves]}).to_string(),
    )
    .unwrap();
    let resolved = e.launch(None).await.unwrap();
    let mode = fs::metadata(&saves).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    let install = resolved.game.executable.parent().unwrap().parent().unwrap();
    for bad in [install.join("x"), e.f.base.join("outside/x")] {
        fs::write(
            e.f.data.join("plan.json"),
            json!({"writable": [bad]}).to_string(),
        )
        .unwrap();
        assert!(e.launch(None).await.is_err(), "{}", bad.display());
        assert!(!bad.exists(), "{}", bad.display());
    }
    assert!(!e.f.base.join("outside").exists());
}

#[tokio::test]
async fn bad_stored_values_fall_back_and_unreadable_profiles_fail_the_launch() {
    let e = env();
    let game_file = format!("games/{}.json", ext_id("a"));
    profile(
        &e.clients,
        &game_file,
        json!({"speed": "x", "language": "fr"}),
    );
    e.launch(None).await.unwrap();
    let params = e.plan_params().unwrap();
    assert_eq!(
        (&params["values"]["speed"], &params["standard"]["language"]),
        (&json!(1), &json!("fr"))
    );
    let path = e.clients.join(OWNER).join(&game_file);
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    let err = e.launch(None).await.unwrap_err();
    assert!(format!("{err:#}").contains("profile-unreadable"), "{err:#}");
}

#[tokio::test]
async fn a_page_that_cannot_be_described_fails_the_launch() {
    let e = env();
    let dup = json!({"id": "dup", "surface": "panel", "title": "Dup", "items": [
        {"id": "x", "kind": "info", "label": "X", "text": "x"}]});
    fs::write(
        e.f.data.join("page.json"),
        json!({"sections": [dup, dup]}).to_string(),
    )
    .unwrap();
    let err = e.launch(None).await.unwrap_err();
    assert!(
        format!("{err:#}").contains("extension-unavailable"),
        "{err:#}"
    );
    assert!(e.plan_params().is_none());
}

fn phone() -> TrustedClient {
    TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: "0f0e0d0c-0b0a-4908-8706-050403020100".into(),
        name: "Phone".into(),
    }
}

/// The object with `"id": id` anywhere in `v`.
fn find_json<'a>(v: &'a Value, id: &str) -> Option<&'a Value> {
    match v {
        Value::Object(o) if o.get("id").and_then(Value::as_str) == Some(id) => Some(v),
        Value::Object(o) => o.values().find_map(|c| find_json(c, id)),
        Value::Array(a) => a.iter().find_map(|c| find_json(c, id)),
        _ => None,
    }
}

async fn route(
    e: &Env,
    method: &str,
    path: &str,
    body: Option<Value>,
    inm: Option<&str>,
) -> mygs_host::host_library::Reply {
    let client = phone();
    let req = GameRequest {
        method,
        path,
        body: body.as_ref(),
        if_none_match: inm,
        client: Some(&client),
        run: &RunState::default(),
        clients: &e.clients,
    };
    e.lib.page_route(req).await.expect("a page route")
}

#[tokio::test]
async fn paired_game_actions_check_the_unfiltered_item_and_return_a_paired_page() {
    let e = env();
    fs::write(
        e.f.data.join("page.json"),
        json!({"remove": ["test.variants", "test.cheats"], "sections": [
            {"id": "test.cheats", "surface": "panel", "tab": "source", "title": "Cheats", "items": [
                {"id": "cheats.fetch", "kind": "button", "label": "Fetch cheats", "remote": true},
                {"id": "test.silent", "kind": "button", "label": "Refresh", "remote": true},
                {"id": "test.disabled", "kind": "button", "label": "Disabled", "remote": true,
                 "disabled_reason": "The download is unavailable."},
                {"id": "test.job", "kind": "button", "label": "Build", "remote": true, "job": true}
            ]},
            {"id": "test.variants", "surface": "menu", "items": [
                {"id": "test.launch", "kind": "button", "label": "Launch", "remote": true, "launch": true}
            ]},
            {"id": "test.owner", "surface": "panel", "tab": "source", "title": "Owner", "items": [
                {"id": "test.owner-button", "kind": "button", "label": "Owner"}
            ]}
        ]}).to_string(),
    )
    .unwrap();
    let remote = format!("remote/{PS5}.json");
    put(&e.f.data, &remote, b"[]");
    let calls_file = e.f.data.join("action-calls.jsonl");
    fs::write(&calls_file, "").unwrap();
    let calls = || {
        fs::read_to_string(&calls_file)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let path = |id| format!("/mygs/v1/games/{PS5}/actions/{id}");
    put(
        &e.clients.join(phone().id),
        &format!("games/{PS5}.json"),
        br#"{"version":1,"settings":{"speed":3}}"#,
    );

    let reply = route(&e, "POST", &path("cheats.fetch"), None, None).await;
    assert_eq!(reply.status, 200);
    let body: Value = serde_json::from_slice(&reply.body).unwrap();
    assert!(body.get("message").is_none());
    let mut page: Description = serde_json::from_value(body["page"].clone()).unwrap();
    assert_eq!(page.game.as_deref(), Some(PS5));
    assert_eq!(item(&page, "speed").value, json!(3));
    assert!(find(&page, "test.owner-button").is_none());
    assert!(page.sections.iter().all(|s| s.id != "test.owner"));
    assert!(find(&page, "roms").is_none());
    assert!(body["page"].as_object().is_some());
    assert!(
        find_json(&body["page"], "content")
            .unwrap()
            .get("folder")
            .is_none()
    );
    assert!(find(&page, "cheats.fetch").is_some());
    assert!(find(&page, "test.launch").is_some());
    mygs_page::revision::stamp(&mut page);
    assert_eq!(body["page"], serde_json::to_value(&page).unwrap());
    let first_call = json!({"game": PS5, "item": "cheats.fetch"});
    assert_eq!(calls(), std::slice::from_ref(&first_call));

    let action = path("cheats.fetch");
    for (method, path, body, status, error) in [
        ("POST", path("test.owner-button"), None, 403, "owner-only"),
        ("POST", path("missing"), None, 404, "item-unknown"),
        ("POST", path("test.launch"), None, 404, "item-unknown"),
        ("POST", path("test.job"), None, 404, "item-unknown"),
        (
            "POST",
            action.clone(),
            Some(json!({"extra": true})),
            400,
            "bad-body",
        ),
        ("POST", action.clone(), Some(json!([])), 400, "bad-body"),
        ("POST", action.clone(), Some(Value::Null), 400, "bad-body"),
        ("GET", action.clone(), None, 405, "method-not-allowed"),
    ] {
        let reply = route(&e, method, &path, body, None).await;
        assert_eq!(reply.status, status, "{method} {path}");
        assert_eq!(
            serde_json::from_slice::<Value>(&reply.body).unwrap()["error"],
            error
        );
    }
    let disabled = route(&e, "POST", &path("test.disabled"), None, None).await;
    assert_eq!(disabled.status, 502);
    assert_eq!(
        serde_json::from_slice::<Value>(&disabled.body).unwrap(),
        json!({"error": "action-failed"})
    );
    assert_eq!(
        calls(),
        std::slice::from_ref(&first_call),
        "refused requests never run"
    );

    let silent = route(&e, "POST", &path("test.silent"), Some(json!({})), None).await;
    assert_eq!(silent.status, 200);
    let body: Value = serde_json::from_slice(&silent.body).unwrap();
    assert_eq!(body, json!({"page": page}));
    let second_call = json!({"game": PS5, "item": "test.silent"});
    assert_eq!(calls(), [first_call.clone(), second_call.clone()]);

    fs::remove_file(e.f.data.join(remote)).unwrap();
    let refused = route(&e, "POST", &action, None, None).await;
    assert_eq!(refused.status, 502);
    assert_eq!(
        serde_json::from_slice::<Value>(&refused.body).unwrap(),
        json!({"error": "action-failed"})
    );
    assert_eq!(calls(), [first_call.clone(), second_call, first_call]);
}

#[tokio::test]
async fn paired_pages_carry_no_host_paths_and_refuse_machine_writes() {
    let e = env();
    let path = format!("/mygs/v1/games/{PS5}/page");
    let reply = route(&e, "GET", &path, None, None).await;
    assert_eq!(reply.status, 200);
    let page: Value = serde_json::from_slice(&reply.body).unwrap();
    assert!(
        find_json(&page, "roms").is_none(),
        "path items never leave the host"
    );
    assert!(find_json(&page, "content").unwrap().get("folder").is_none());
    assert_eq!(reply.etag.as_deref(), page["revision"].as_str());
    let again = route(&e, "GET", &path, None, reply.etag.as_deref()).await;
    assert_eq!(again.status, 304);
    assert!(again.body.is_empty());

    let ext = route(&e, "GET", "/mygs/v1/extensions/testemu/page", None, None).await;
    let ext_page: Value = serde_json::from_slice(&ext.body).unwrap();
    let section = find_json(&ext_page, "test.general").unwrap();
    let put = route(
        &e,
        "PUT",
        "/mygs/v1/extensions/testemu/values",
        Some(
            json!({"section": "test.general", "revision": section["revision"],
            "values": {"folders": ["/x"]}}),
        ),
        None,
    )
    .await;
    assert_eq!(put.status, 403, "{:?}", String::from_utf8_lossy(&put.body));
    assert!(String::from_utf8_lossy(&put.body).contains("owner-only"));

    let stale = route(
        &e,
        "PUT",
        &format!("/mygs/v1/games/{PS5}/values"),
        Some(
            json!({"section": "test.settings", "revision": "0000000000000000",
            "values": {"region": "us"}}),
        ),
        None,
    )
    .await;
    assert_eq!(stale.status, 409);
    assert!(String::from_utf8_lossy(&stale.body).contains("page-stale"));
    let reread = route(&e, "GET", &path, None, None).await;
    assert_eq!(reread.status, 200);
    assert_eq!(reread.etag, reply.etag);
    assert_eq!(serde_json::from_slice::<Value>(&reread.body).unwrap(), page);

    let big = route(
        &e,
        "PUT",
        &format!("/mygs/v1/games/{PS5}/values"),
        Some(json!({"section": "s", "revision": "r", "values": {"x": "a".repeat(17 * 1024)}})),
        None,
    )
    .await;
    assert_eq!(big.status, 413);
    assert!(String::from_utf8_lossy(&big.body).contains("body-too-large"));

    let unknown = route(
        &e,
        "GET",
        &format!("/mygs/v1/games/{}/page", "cd".repeat(32)),
        None,
        None,
    )
    .await;
    assert_eq!(unknown.status, 404);
    assert!(String::from_utf8_lossy(&unknown.body).contains("game-unknown"));
}

#[tokio::test]
async fn standard_paired_page_keeps_support_fields_for_tv_without_new_rows() {
    use mygs_host::CaptureMethod;
    use mygs_host::resolver::{InProcessResolver, LaunchRequest, LaunchResolver};

    let e = env();
    fs::write(e.f.data.join("mode"), "native-frames").unwrap();
    fs::write(e.f.data.join("plan.json"), r#"{"native_frames":true}"#).unwrap();
    e.f.standard_support(
        PS5,
        json!({
            "display.fps": {"level": "honoured", "live": "live", "values": [30, 60]},
            "display.hdr": {"level": "fixed", "values": [false]},
            "display.refresh_rate": {"level": "honoured"},
            "perf.frame_generation": {"level": "honoured", "requires": {"play": "local"}},
            "perf.upscaler": {"level": "unsupported"}
        }),
    );

    // m2's Page.kt and m5's PlayOverlay.kt consume this served fragment.
    let streamscope_fragment = json!({
        "standard": {
            "display.fps": {
                "level": "honoured", "live": "next_launch", "applier": "source", "values": [30, 60]
            },
            "display.hdr": {
                "level": "fixed", "live": "next_launch", "applier": "source", "values": [false]
            }
        }
    });
    let path = format!("/mygs/v1/games/{PS5}/page");
    let gamescope_reply = route(&e, "GET", &path, None, None).await;
    assert_eq!(gamescope_reply.status, 200);
    assert_eq!(gamescope_reply.content_type, "application/json");
    let gamescope: Value = serde_json::from_slice(&gamescope_reply.body).unwrap();
    assert_eq!(
        gamescope_reply.etag.as_deref(),
        gamescope["revision"].as_str()
    );
    let mut gamescope_fps = streamscope_fragment["standard"]["display.fps"].clone();
    gamescope_fps["live"] = json!("next_launch");
    assert_eq!(gamescope["standard"]["display.fps"], gamescope_fps);

    let resolver = InProcessResolver {
        library: e.lib.clone(),
        clients: e.clients.clone(),
        local_owner: Some(OWNER.into()),
    };
    let launch = resolver
        .resolve(LaunchRequest {
            client: &phone(),
            game_id: PS5,
            target: None,
            local: false,
            capture: CaptureMethod::Streamscope,
            launch_action: None,
            runtime_runner_id: None,
        })
        .await
        .unwrap();
    assert_eq!(
        launch.session.standard_capture(false),
        mygs_runners::standard::Capture::Gamescope
    );
    let after = route(&e, "GET", &path, None, gamescope_reply.etag.as_deref()).await;
    assert_eq!(after.status, 304);
    assert_eq!(after.etag, gamescope_reply.etag);
    assert!(after.body.is_empty());
    for (key, support) in streamscope_fragment["standard"].as_object().unwrap() {
        assert_eq!(gamescope["standard"][key], *support);
    }
    for key in [
        "display.refresh_rate",
        "perf.frame_generation",
        "perf.upscaler",
    ] {
        assert!(gamescope["standard"].get(key).is_none(), "{key}");
    }
    let source = e
        .lib
        .call_extension("testemu", "page.describe", json!({"game": PS5}))
        .await
        .unwrap();
    for page in [&source, &gamescope] {
        for key in mygs_page::standard::KEYS {
            assert!(find_json(&page["sections"], key).is_none(), "{key}");
        }
        assert!(
            page["sections"]
                .as_array()
                .unwrap()
                .iter()
                .all(|section| section["tab"] != "display")
        );
    }
}

#[tokio::test]
async fn standard_page_is_evaluated_for_the_viewer_and_capture() {
    use mygs_host::CaptureMethod;
    use mygs_host::resolver::{InProcessResolver, LaunchRequest, LaunchResolver};
    use mygs_page::Restart;

    let e = env();
    e.f.standard_support(
        "defaults",
        json!({
            "display.resolution": {"level": "honoured", "live": "live"},
            "display.fps": {"level": "honoured", "live": "live", "values": [30, 60, 120]},
            "display.hdr": {"level": "honoured", "live": "live"},
            "display.refresh_rate": {"level": "honoured"},
            // Not an upscaling row: those exist only with an upscaler.
            "perf.low_latency": {"level": "honoured", "requires": {"capture": "native"}}
        }),
    );
    e.f.standard_support(
        PS5,
        json!({
            "display.fps": {"level": "honoured", "live": "live", "values": [30, 60]},
            "perf.frame_generation": {"level": "unsupported"},
            "perf.upscaler": {"level": "bad-level"}
        }),
    );

    let local = e
        .lib
        .page(PageOf::Game(PS5), OWNER_VIEW, &e.clients)
        .await
        .unwrap();
    assert_eq!(local.standard["display.fps"].values, [json!(30), json!(60)]);
    assert_eq!(local.standard["display.fps"].live, Restart::Live);
    assert_eq!(local.standard["display.resolution"].live, Restart::Live);
    assert_eq!(local.standard["display.hdr"].live, Restart::NextLaunch);
    assert!(local.standard.contains_key("display.refresh_rate"));
    assert!(!local.standard.contains_key("perf.frame_generation"));
    assert!(!local.standard.contains_key("perf.upscaler"));
    assert!(find(&local, "speed").is_some());

    let other_game = ext_id("a");
    let fallback = e
        .lib
        .page(PageOf::Game(&other_game), OWNER_VIEW, &e.clients)
        .await
        .unwrap();
    assert_eq!(
        fallback.standard["display.fps"].values,
        [json!(30), json!(60), json!(120)]
    );
    assert_eq!(
        fallback.standard["perf.frame_generation"].method.as_deref(),
        Some("lsfg")
    );

    let phone = phone();
    let read = async |game: &str, run: &RunState| {
        let reply = e
            .lib
            .page_route(GameRequest {
                method: "GET",
                path: &format!("/mygs/v1/games/{game}/page"),
                body: None,
                if_none_match: None,
                client: Some(&phone),
                run,
                clients: &e.clients,
            })
            .await
            .unwrap();
        assert_eq!(reply.status, 200);
        serde_json::from_slice::<Description>(&reply.body).unwrap()
    };
    let idle = RunState::default();
    let initial = read(PS5, &idle).await;
    assert_eq!(initial.standard["display.fps"].live, Restart::NextLaunch);
    assert_eq!(
        initial.standard["display.resolution"].live,
        Restart::NextLaunch
    );
    assert!(!initial.standard.contains_key("display.refresh_rate"));
    assert!(!initial.standard.contains_key("perf.low_latency"));
    assert!(
        !read(other_game.as_str(), &idle)
            .await
            .standard
            .contains_key("perf.frame_generation")
    );

    let resolver = InProcessResolver {
        library: e.lib.clone(),
        clients: e.clients.clone(),
        local_owner: Some(OWNER.into()),
    };
    let mut request = LaunchRequest {
        client: &phone,
        game_id: PS5,
        target: None,
        local: true,
        capture: CaptureMethod::Streamscope,
        launch_action: None,
        runtime_runner_id: None,
    };
    assert!(resolver.resolve(request).await.is_err());
    assert_eq!(read(PS5, &idle).await.revision, initial.revision);
    request.local = false;
    let launch = resolver.resolve(request).await.unwrap();
    assert_eq!(
        launch.session.standard_capture(false),
        mygs_runners::standard::Capture::Gamescope
    );
    assert_eq!(read(PS5, &idle).await.revision, initial.revision);

    let active = RunState {
        game: Some(PS5.into()),
        owner: Some(phone.id.clone()),
        ..RunState::default()
    };
    let gamescope = read(PS5, &active).await;
    assert_eq!(gamescope.revision, initial.revision);
}

#[tokio::test]
async fn standard_page_preserves_m1_defaults() {
    use mygs_page::{
        Restart,
        standard::{ALWAYS_SENT, Applier, Level},
    };

    let e = env();
    let extension = e
        .lib
        .page(PageOf::Game(PS5), OWNER_VIEW, &e.clients)
        .await
        .unwrap();
    for key in ALWAYS_SENT {
        let row = &extension.standard[key];
        assert_eq!(
            (row.level, row.live, row.applier),
            (Level::Honoured, Restart::NextLaunch, Applier::Source)
        );
    }
    // Store and local pages are served by the daemon (page_store); their runner support is
    // covered in store_ops' page tests.
}

#[tokio::test]
async fn standard_launch_preserves_m1_keys_and_omits_automatic_refresh() {
    let e = env();
    e.lib.ensure_loaded().await;
    let source = e
        .lib
        .call_extension("testemu", "page.describe", json!({"game": "a"}))
        .await
        .unwrap();
    assert!(source.get("standard").is_none());
    profile(
        &e.clients,
        &format!("games/{}.json", ext_id("a")),
        json!({"language": "english", "player_name": "Player", "controller": "dualsense", "speed": 3}),
    );
    let resolved = e.launch(Some("launch.cheats")).await.unwrap();
    assert_eq!(
        resolved.session.standard_output.resolution.as_deref(),
        Some("256x240")
    );
    let params = e.plan_params().unwrap();
    assert_eq!(params["capture"], "gamescope");
    assert_eq!(params["play"], "local");
    assert_eq!(params["controllers"], json!(["dualsense"]));
    assert_eq!(params["values"]["speed"], 3);
    assert_eq!(
        params["standard"],
        json!({
            "display.resolution": "1280x720", "display.fps": 60, "display.hdr": false,
            "display.aspect": "fit", "display.hide_cursor": true, "fullscreen": true,
            "language": "english", "player_name": "Player", "input.controller": "dualsense"
        })
    );
}

#[tokio::test]
async fn owner_live_apply_requires_an_admitted_game() {
    let host = JobPageHost::start().await;
    let reply = host
        .op(json!({"type":"session.settings.apply","values":{"speed":2}}))
        .await;
    assert_eq!(reply["ok"], false);
    assert_eq!(reply["error"]["category"], "conflict");
    assert_eq!(reply["error"]["code"], "not-playing");
    assert!(reply.get("applied").is_none());
    host.shutdown().await;
}

struct JobPageHost {
    f: Fixture,
    control: PathBuf,
    task: tokio::task::JoinHandle<anyhow::Result<()>>,
}

impl JobPageHost {
    async fn start() -> Self {
        use mygs_host::host_daemon::{self, Options};

        let f = jobs_fixture();
        job_config(&f, json!({"worker": "complete-on-release"}));
        let profile = f.base.join("profile");
        let runtime = f.base.join("run");
        for dir in [&profile, &runtime] {
            fs::create_dir_all(dir).unwrap();
            chmod(dir, "700");
        }
        // Only fixture job workers may run. The hosting backend cannot start anything.
        let backend = f.base.join("backend");
        put(&f.base, "backend", b"#!/bin/sh\nexit 1\n");
        chmod(&backend, "700");
        let control = runtime
            .join(mygs_host::host_daemon::wire::directory_name().unwrap())
            .join("control.sock");
        let task = tokio::spawn(host_daemon::run(Options {
            profile,
            runtime,
            backend,
            autostart: false,
            library: f.inputs.clone(),
            extension_timeouts: timeouts(),
            extension_secrets: std::sync::Arc::new(
                mygs_host::host_daemon::extension_secrets::MemorySecrets::default(),
            ),
            installer: offline_installer(),
            source_keys: vec![],
            built_in_source: None,
            image_fetch: std::sync::Arc::new(
                mygs_host::host_daemon::extension_sources::CurlImages::default(),
            ),
            timing: Default::default(),
            legacy_process_prefix: Some("mygs-no-such-process".into()),
            steam_helper: Some(f.base.join("steam-helper.py")),
            network: false,
        }));
        eventually(|| async { control.exists() || task.is_finished() }).await;
        assert!(!task.is_finished());
        Self { f, control, task }
    }

    async fn op(&self, request: Value) -> Value {
        let (header, body) = mygs_host::host_daemon::wire::call(&self.control, &request)
            .await
            .unwrap();
        assert_eq!(header["status"], 200);
        serde_json::from_slice(&body).unwrap()
    }

    async fn game_page(&self) -> Description {
        let reply = self.op(json!({"type": "page.get", "game": PS5})).await;
        assert_eq!(reply["ok"], true, "{reply}");
        serde_json::from_value(reply["page"].clone()).unwrap()
    }

    async fn start_job(&self) -> Value {
        let reply = self
            .op(json!({
                "type": "page.job", "game": PS5, "item": "cheats.build"
            }))
            .await;
        assert_eq!(reply["ok"], true, "{reply}");
        reply
    }

    async fn wait_job(&self, id: &str, phase: &str) {
        eventually(|| async {
            let jobs = self.op(json!({"type": "jobs.list"})).await;
            jobs["jobs"].as_array().unwrap().iter().any(|job| {
                job["id"] == id && job["phase"]["state"] == phase && job["progress"]["done"] == 12
            })
        })
        .await;
    }

    async fn library_revision(&self) -> u64 {
        self.op(json!({"type": "library.changes"})).await["library"]
            .as_u64()
            .unwrap()
    }

    async fn completion_notice(&self, id: &str) -> Value {
        let reply = self.op(json!({"type": "notifications.list"})).await;
        reply["notifications"]
            .as_array()
            .unwrap()
            .iter()
            .find(|notice| notice["action"]["target"] == id)
            .cloned()
            .expect("the job's completion notice")
    }

    async fn shutdown(self) {
        assert_eq!(self.op(json!({"type": "shutdown"})).await["ok"], true);
        tokio::time::timeout(Duration::from_secs(15), self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

async fn eventually<F: Future<Output = bool>>(mut condition: impl FnMut() -> F) {
    tokio::time::timeout(Duration::from_secs(8), async {
        while !condition().await {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("the fixture did not reach the expected state");
}

#[tokio::test]
async fn a_write_made_while_a_job_runs_is_not_stale() {
    let host = JobPageHost::start().await;
    let before = host.game_page().await;
    let revision = &section(&before, "test.cheats").revision;
    let started = host.start_job().await;
    let id = started["job"]["id"].as_str().unwrap();
    host.wait_job(id, "running").await;
    let write = host
        .op(json!({
            "type": "page.set", "game": PS5, "section": "test.cheats",
            "revision": revision, "values": {"cheats": []}
        }))
        .await;
    let stopped = host.op(json!({"type": "jobs.cancel", "id": id})).await;
    host.shutdown().await;
    assert_eq!(stopped["ok"], true, "{stopped}");
    assert_eq!(write["ok"], true, "{write}");
    let page: Description = serde_json::from_value(write["page"].clone()).unwrap();
    assert_eq!(item(&page, "cheats.build").job_id.as_deref(), Some(id));
    assert_eq!(
        item(&page, "cheats.build").disabled_reason.as_deref(),
        Some("Writing")
    );
}

#[tokio::test]
async fn job_lifecycle_invalidates_the_page_without_progress_churn() {
    let host = JobPageHost::start().await;
    // After it the host's first load is over, and its step of the revision taken.
    host.op(json!({"type": "reload-library", "wait": true}))
        .await;
    let before = host.game_page().await;
    let baseline = host.library_revision().await;
    let started = host.start_job().await;
    let id = started["job"]["id"].as_str().unwrap();
    let started_page: Description = serde_json::from_value(started["page"].clone()).unwrap();
    host.wait_job(id, "running").await;
    eventually(|| async { host.library_revision().await > baseline }).await;
    let active = host.game_page().await;
    let active_revision = host.library_revision().await;
    assert_eq!(
        item(&started_page, "cheats.build").job_id.as_deref(),
        Some(id)
    );
    assert_eq!(item(&active, "cheats.progress").job_id.as_deref(), Some(id));
    assert_ne!(active.revision, before.revision);
    assert_eq!(active_revision, baseline + 1);

    put(&host.f.data, "worker-release", b"");
    host.wait_job(id, "completed").await;
    eventually(|| async { host.library_revision().await > active_revision }).await;
    let terminal = host.game_page().await;
    let terminal_revision = host.library_revision().await;
    assert_eq!(terminal_revision, active_revision + 1);
    assert_ne!(terminal.revision, active.revision);
    assert_eq!(item(&terminal, "cheats.build").disabled_reason, None);
    assert_eq!(
        item(&terminal, "cheats.progress").job_id.as_deref(),
        Some(id)
    );

    let notice = host.completion_notice(id).await;
    assert_eq!(notice["title"], "Build fixture finished");
    assert_eq!(notice["resolved"], false);

    let reply = host.op(json!({"type": "jobs.clear", "id": id})).await;
    assert_eq!(reply["ok"], true, "{reply}");
    eventually(|| async { host.library_revision().await > terminal_revision }).await;
    assert_eq!(host.library_revision().await, terminal_revision + 1);
    assert_eq!(host.completion_notice(id).await["resolved"], true);
    let cleared = host.game_page().await;
    assert_eq!(item(&cleared, "cheats.build").job_id, None);
    assert_eq!(item(&cleared, "cheats.progress").job_id, None);
    assert_eq!(cleared.revision, before.revision);
    host.shutdown().await;
}

#[tokio::test]
async fn a_page_request_with_a_locale_gets_the_hosts_labels_in_it_and_without_one_english() {
    let e = env();
    e.f.standard_support(
        PS5,
        json!({"perf.upscaler": {"level": "honoured", "values": ["fsr"]}}),
    );
    let path = format!("/mygs/v1/games/{PS5}/page");
    let labels = |reply: mygs_host::host_library::Reply| {
        assert_eq!(reply.status, 200);
        let page: Description = serde_json::from_slice(&reply.body).unwrap();
        page.standard["perf.render_scale"]
            .choices
            .iter()
            .filter_map(|c| c.label.clone())
            .collect::<Vec<_>>()
    };
    let english = labels(route(&e, "GET", &path, None, None).await);
    assert!(english.contains(&"Performance".to_string()), "{english:?}");
    let arabic = labels(route(&e, "GET", &path, Some(json!({"locale": "ar"})), None).await);
    assert!(arabic.contains(&"الأداء".to_string()), "{arabic:?}");
    assert!(!arabic.contains(&"Performance".to_string()));
    // An unknown language falls back to English; a locale that is not text is refused.
    let other = labels(route(&e, "GET", &path, Some(json!({"locale": "fr"})), None).await);
    assert_eq!(other, english);
    let bad = route(&e, "GET", &path, Some(json!({"locale": 7})), None).await;
    assert_eq!(bad.status, 400);
}
