//! Mods, profiles, versions and inputs of protocol 3 games, served as host page sections (plan
//! Task 6), through the reference adapter with temp profiles only.
use mygs_host::feature::TrustedClient;
use mygs_host::host_library::{
    GameRequest, HostLibrary, InProcessLibrary, PageOf, PageWrite, RunState, Viewer,
};
use mygs_page::{Description, Item, Kind, Section, Tab};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

mod support;
use support::library_fixture::*;

const OWNER: Viewer<'static> = Viewer {
    client: "11111111-2222-4333-8444-555555555555",
    paired: false,
};

struct Env {
    f: Fixture,
    lib: InProcessLibrary,
    clients: PathBuf,
    game: String,
}

/// Game `a` on protocol 3 with `entry` merged into its entry, and `mods.json` as its mods.
fn env(entry: Value) -> Env {
    let f = fixture();
    let manifest = f.inputs.extensions.join("testemu/1.0.0/myextension.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, text.replace("protocol = 2", "protocol = 3")).unwrap();
    put(&f.data, "protocol", b"3");
    let mut a = json!({"installed": true, "version": "1.0"});
    a.as_object_mut()
        .unwrap()
        .extend(entry.as_object().unwrap().clone());
    put(&f.data, "games/a.json", a.to_string().as_bytes());
    put(
        &f.data,
        "mods.json",
        json!([
            {"id": "hd", "title": "HD textures", "source": "Bundled", "default_on": true},
            {"id": "fps", "title": "60 FPS", "version": "2", "source": "Bundled", "default_on": false},
            {"id": "speed", "title": "Speedrun timer", "source": "Bundled", "default_on": true}
        ])
        .to_string()
        .as_bytes(),
    );
    let clients = f.base.join("profile/clients");
    fs::create_dir_all(&clients).unwrap();
    let lib = InProcessLibrary::new(HostLibrary::new(f.inputs.clone(), timeouts()));
    Env {
        f,
        lib,
        clients,
        game: ext_id("a"),
    }
}

impl Env {
    async fn page(&self) -> Description {
        self.lib
            .page(PageOf::Game(&self.game), OWNER, &self.clients)
            .await
            .unwrap()
    }

    async fn set(&self, section: &str, key: &str, value: Value) -> Result<Description, String> {
        let page = self.page().await;
        let revision = section_of(&page, section).revision.clone();
        let write = PageWrite {
            section: section.into(),
            revision,
            values: [(key.to_owned(), value)].into_iter().collect(),
        };
        self.lib
            .page_set(PageOf::Game(&self.game), OWNER, &self.clients, write, None)
            .await
            .map_err(|r| r.code.to_owned())
    }

    async fn run(&self, item: &str) -> Result<Description, String> {
        self.lib
            .page_run(PageOf::Game(&self.game), OWNER, &self.clients, item)
            .await
            .map(|(_, page)| page)
            .map_err(|r| r.code.to_owned())
    }

    fn profiles(&self) -> Value {
        let file = mygs_library::layout::data(&self.f.inputs.data_home).join("game-profiles.json");
        serde_json::from_slice::<Value>(&fs::read(file).unwrap()).unwrap()["games"][&self.game]
            .clone()
    }

    fn settings(&self) -> Value {
        fs::read(self.f.base.join("compatibility-games.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .map(|all| all[&self.game].clone())
            .unwrap_or(Value::Null)
    }
}

fn section_of<'a>(p: &'a Description, id: &str) -> &'a Section {
    p.sections
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("no section {id}"))
}

fn item<'a>(p: &'a Description, id: &str) -> &'a Item {
    mygs_page::validate::find(p, id)
        .unwrap_or_else(|| panic!("no item {id}"))
        .1
}

fn mod_entries(p: &Description) -> Vec<String> {
    match &item(p, "mygs.mods").kind {
        Kind::ToggleList { entries, orderable } => {
            assert!(orderable);
            entries.iter().map(|e| e.id.clone()).collect()
        }
        other => panic!("not a toggle list: {other:?}"),
    }
}

#[tokio::test]
async fn a_game_without_mods_has_no_mods_tab() {
    let e = env(json!({}));
    let page = e.page().await;
    assert!(
        page.sections.iter().all(|s| s.tab != Some(Tab::Mods)),
        "{:?}",
        page.sections
    );
    assert!(mygs_page::validate::find(&page, "mygs.profile").is_none());
    assert!(
        !mygs_library::layout::data(&e.f.inputs.data_home)
            .join("game-profiles.json")
            .exists()
    );

    let e = env(json!({"mods": true}));
    let page = e.page().await;
    let mods = section_of(&page, "mygs.mods");
    assert_eq!(
        (mods.surface, mods.tab, mods.title.as_deref()),
        (mygs_page::Surface::Panel, Some(Tab::Mods), Some("Mods"))
    );
    assert_eq!(mod_entries(&page), ["hd", "fps", "speed"]);
    assert_eq!(item(&page, "mygs.mods").value, json!(["hd", "speed"]));
    assert_eq!(item(&page, "mygs.profile").value, json!("default"));
    assert_eq!(item(&page, "mygs.profile.name").value, json!("Default"));
    // A protocol 2 game gets no host sections.
    let e2 = {
        let f = fixture();
        let clients = f.base.join("profile/clients");
        fs::create_dir_all(&clients).unwrap();
        let lib = InProcessLibrary::new(HostLibrary::new(f.inputs.clone(), timeouts()));
        let page = lib
            .page(PageOf::Game(&ext_id("a")), OWNER, &clients)
            .await
            .unwrap();
        page.sections.iter().any(|s| s.id.starts_with("mygs."))
    };
    assert!(!e2);
}

#[tokio::test]
async fn the_mods_tab_saves_order_switches_and_profiles() {
    let e = env(json!({"mods": true}));
    // The value is the mods that are on, in load order; the others follow, off.
    let page = e
        .set("mygs.mods", "mygs.mods", json!(["speed", "fps"]))
        .await
        .unwrap();
    assert_eq!(mod_entries(&page), ["speed", "fps", "hd"]);
    assert_eq!(item(&page, "mygs.mods").value, json!(["speed", "fps"]));
    assert_eq!(
        e.profiles()["profiles"][0]["mods"],
        json!([{"id": "speed", "on": true}, {"id": "fps", "on": true}, {"id": "hd", "on": false}])
    );
    assert_eq!(
        e.set("mygs.mods", "mygs.mods", json!(["nope"])).await,
        Err("value-invalid".into())
    );
    // New copies the active profile and selects it; the name item renames it.
    let page = e.run("mygs.profile.new").await.unwrap();
    assert_eq!(item(&page, "mygs.profile").value, json!("p2"));
    assert_eq!(item(&page, "mygs.profile.name").value, json!("Profile 2"));
    assert_eq!(mod_entries(&page), ["speed", "fps", "hd"]);
    let page = e
        .set("mygs.mods", "mygs.profile.name", json!("Speedrun"))
        .await
        .unwrap();
    match &item(&page, "mygs.profile").kind {
        Kind::Choice { options, .. } => assert_eq!(
            options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(),
            ["Default", "Speedrun"]
        ),
        other => panic!("{other:?}"),
    }
    e.set("mygs.mods", "mygs.mods", json!(["hd"]))
        .await
        .unwrap();
    let page = e
        .set("mygs.mods", "mygs.profile", json!("default"))
        .await
        .unwrap();
    assert_eq!(item(&page, "mygs.mods").value, json!(["speed", "fps"]));
    // Delete removes the active profile; the last one stays.
    let page = e.run("mygs.profile.delete").await.unwrap();
    assert_eq!(item(&page, "mygs.profile").value, json!("p2"));
    assert_eq!(item(&page, "mygs.mods").value, json!(["hd"]));
    assert!(item(&page, "mygs.profile.delete").disabled_reason.is_some());
    assert_eq!(
        e.run("mygs.profile.delete").await.map(|_| ()),
        Err("value-invalid".into())
    );
    assert_eq!(
        e.run("mygs.nothing").await.map(|_| ()),
        Err("item-unknown".into())
    );
}

#[tokio::test]
async fn a_paired_device_can_read_but_not_change_mods() {
    let e = env(json!({"mods": true}));
    let phone = TrustedClient {
        paired_at: None,
        last_seen: None,
        console: false,
        kind: None,
        method: None,
        approved_by: None,
        id: "0f0e0d0c-0b0a-4908-8706-050403020100".into(),
        name: "Phone".into(),
    };
    let route = |method: &'static str, path: String, body: Option<Value>| {
        let (lib, clients, phone) = (&e.lib, e.clients.clone(), phone.clone());
        async move {
            lib.page_route(GameRequest {
                method,
                path: &path,
                body: body.as_ref(),
                if_none_match: None,
                client: Some(&phone),
                run: &RunState::default(),
                clients: &clients,
            })
            .await
            .expect("a page route")
        }
    };
    let reply = route("GET", format!("/mygs/v1/games/{}/page", e.game), None).await;
    assert_eq!(reply.status, 200);
    let page: Description = serde_json::from_slice(&reply.body).unwrap();
    assert_eq!(item(&page, "mygs.mods").value, json!(["hd", "speed"]));
    assert!(mygs_page::validate::find(&page, "mygs.profile.new").is_none());
    let revision = section_of(&page, "mygs.mods").revision.clone();
    let reply = route(
        "PUT",
        format!("/mygs/v1/games/{}/values", e.game),
        Some(
            json!({"section": "mygs.mods", "revision": revision, "values": {"mygs.mods": ["fps"]}}),
        ),
    )
    .await;
    assert_eq!(
        reply.status,
        403,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    let reply = route(
        "POST",
        format!("/mygs/v1/games/{}/actions/mygs.profile.new", e.game),
        None,
    )
    .await;
    assert_eq!(reply.status, 403);
    assert_eq!(
        e.profiles()["profiles"][0]["mods"][1],
        json!({"id": "fps", "on": false})
    );
}

#[tokio::test]
async fn versions_builds_and_the_missing_input_are_page_sections() {
    let e = env(json!({
        "installed": false,
        "channels": ["stable", "nightly"],
        "inputs": [{"id": "dump", "label": "your game dump", "kind": "folder"}],
        "build": {"state": "built", "version": "1.1"}
    }));
    put(
        &e.f.data,
        "versions.json",
        json!([{"id": "1.0", "name": "1.0", "channel": "stable", "installed": false},
               {"id": "1.1", "name": "1.1", "channel": "stable", "installed": true}])
        .to_string()
        .as_bytes(),
    );
    put(
        &e.f.base,
        "compatibility-games.json",
        json!({e.game.clone(): {"builds": {"current": "1.1-aaaaaaaa", "previous": "1.0-bbbbbbbb",
            "worked": true}}})
        .to_string()
        .as_bytes(),
    );
    let page = e.page().await;
    // Hero: the first missing input, by its label.
    let hero = section_of(&page, "mygs.input");
    assert_eq!(hero.surface, mygs_page::Surface::Hero);
    let input = item(&page, "mygs.input");
    assert_eq!(input.label, "your game dump");
    assert!(matches!(
        input.kind,
        Kind::Path {
            pick: mygs_page::Pick::Folder,
            ..
        }
    ));
    // Maintenance: channel, version, roll back, rebuild and clean.
    let versions = section_of(&page, "mygs.versions");
    assert_eq!(versions.tab, Some(Tab::Maintenance));
    let ids: Vec<&str> = versions.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "mygs.channel",
            "mygs.version",
            "mygs.rollback",
            "rebuild",
            "clean"
        ]
    );
    assert_eq!(item(&page, "mygs.channel").value, json!("stable"));
    assert_eq!(item(&page, "mygs.version").value, json!(""));
    assert_eq!(item(&page, "mygs.rollback").label, "Roll back to 1.0");
    assert!(matches!(
        item(&page, "rebuild").kind,
        Kind::Button { job: true, .. }
    ));
    assert!(matches!(
        item(&page, "clean").kind,
        Kind::Button {
            job: true,
            danger: true,
            ..
        }
    ));
    // Writes land in the game's settings.
    e.set("mygs.versions", "mygs.channel", json!("nightly"))
        .await
        .unwrap();
    assert_eq!(e.settings()["channel"], "nightly");
    assert_eq!(
        e.set("mygs.versions", "mygs.channel", json!("beta"))
            .await
            .map(|_| ()),
        Err("value-invalid".into())
    );
    e.set("mygs.versions", "mygs.version", json!("1.0"))
        .await
        .unwrap();
    assert_eq!(e.settings()["pinned"], "1.0");
    let page = e
        .set("mygs.versions", "mygs.version", json!(""))
        .await
        .unwrap();
    assert!(e.settings().get("pinned").is_none_or(Value::is_null));
    assert_eq!(item(&page, "mygs.version").value, json!(""));
    // Roll back swaps the current and previous builds.
    let page = e.run("mygs.rollback").await.unwrap();
    assert_eq!(e.settings()["builds"]["current"], "1.0-bbbbbbbb");
    assert_eq!(e.settings()["builds"]["previous"], "1.1-aaaaaaaa");
    assert_eq!(item(&page, "mygs.rollback").label, "Roll back to 1.1");
    // The input goes through the extension's check and leaves the hero.
    let dump = e.f.base.join("dump");
    fs::create_dir_all(&dump).unwrap();
    let page = e
        .set("mygs.input", "mygs.input", json!(dump))
        .await
        .unwrap();
    assert_eq!(e.settings()["inputs"]["dump"], json!(dump));
    assert!(page.sections.iter().all(|s| s.id != "mygs.input"));

    let moved = e.f.base.join("moved");
    fs::rename(dump, &moved).unwrap();
    assert_eq!(item(&e.page().await, "mygs.input").label, "your game dump");
    let page = e
        .set("mygs.input", "mygs.input", json!(moved))
        .await
        .unwrap();
    assert_eq!(e.settings()["inputs"]["dump"], json!(moved));
    assert!(page.sections.iter().all(|s| s.id != "mygs.input"));
}

#[tokio::test]
async fn a_game_page_is_described_with_its_current_build_folder() {
    let e = env(json!({
        "installed": false,
        "inputs": [{"id": "dump", "label": "your game dump", "kind": "folder"}],
        "build": {"state": "missing", "version": "1.0"}
    }));
    let described = || {
        serde_json::from_slice::<Value>(
            &fs::read(e.f.data.join("last-describe-params.json")).unwrap(),
        )
        .unwrap()
    };
    e.page().await;
    assert_eq!(described(), json!({"game": "a"}));

    let folder = e.f.base.join("Games/testemu/a");
    fs::create_dir_all(folder.join("1.0-aaaaaaaa")).unwrap();
    put(
        &e.f.base,
        "compatibility-games.json",
        json!({e.game.clone(): {"inputs": {"dump": e.f.base}, "builds": {
            "folder": folder, "current": "1.0-aaaaaaaa"}}})
        .to_string()
        .as_bytes(),
    );
    e.lib.reload().await;
    e.page().await;
    assert_eq!(
        described(),
        json!({"game": "a", "build_dir": folder.join("1.0-aaaaaaaa")})
    );
}

/// The extension's own rows follow the build: after Roll back the page is described again with
/// the build the game runs now, not served from the cache.
#[tokio::test]
async fn roll_back_describes_the_page_again_with_the_earlier_build() {
    let e = env(json!({"build": {"state": "built", "version": "1.1"}}));
    let folder = e.f.base.join("Games/testemu/a");
    for build in ["1.0-bbbbbbbb", "1.1-aaaaaaaa"] {
        fs::create_dir_all(folder.join(build)).unwrap();
    }
    put(
        &e.f.base,
        "compatibility-games.json",
        json!({e.game.clone(): {"builds": {"folder": folder, "current": "1.1-aaaaaaaa",
            "previous": "1.0-bbbbbbbb", "worked": true}}})
        .to_string()
        .as_bytes(),
    );
    let described = || {
        let params = fs::read(e.f.data.join("last-describe-params.json")).unwrap();
        serde_json::from_slice::<Value>(&params).unwrap()["build_dir"].clone()
    };
    e.page().await;
    assert_eq!(described(), json!(folder.join("1.1-aaaaaaaa")));
    e.run("mygs.rollback").await.unwrap();
    assert_eq!(described(), json!(folder.join("1.0-bbbbbbbb")));
}
